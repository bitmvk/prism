use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::color::Cct;
use prism_core::engine::ExportFormat;
use prism_core::io::{CatalogStore, PathSource, SourcePixels};
use prism_core::param_path;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::{Pt, RenderRequest};

#[test]
fn decodes_and_renders_real_raw_files() {
    let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") else {
        eprintln!("PRISM_RAW_SAMPLES not set; skipping");
        return;
    };
    let out_dir = std::env::var("PRISM_RAW_OUT").ok();
    let store = CatalogStore {
        dir: std::env::temp_dir().join(format!("prism-raw-{}", std::process::id())),
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no files in {dir}");
    for path in files {
        let eng = engine();
        let t = std::time::Instant::now();
        let (img, rec) = eng
            .open(&PathSource(path.clone()), &store)
            .unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let decode = t.elapsed();
        assert!(
            matches!(img.image().pixels, SourcePixels::Mosaic(_)),
            "{path:?} should be a Bayer mosaic"
        );
        assert!(rec.raw().is_some());
        let (px, stats) = eng
            .render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::new(0.125)),
                    prism_core::render::NEVER_STALE,
                ),
                Encoded,
            )
            .unwrap();
        let n = px.data.len() as f32;
        let mean: Vec<f32> = (0..3)
            .map(|c| px.data.iter().map(|p| p[c]).sum::<f32>() / n)
            .collect();
        eprintln!(
            "{:?}: {}×{} decoded in {decode:?}, preview {}×{}, mean encoded rgb {mean:?}, {stats:?}",
            path.file_name().unwrap(),
            img.image().size.w,
            img.image().size.h,
            px.size.w,
            px.size.h
        );
        assert!(
            mean.iter().all(|m| *m > 0.03 && *m < 0.97),
            "{path:?}: implausible brightness {mean:?}"
        );
        let (lo, hi) = (
            mean.iter().cloned().fold(1.0, f32::min),
            mean.iter().cloned().fold(0.0, f32::max),
        );
        assert!(hi / lo < 2.5, "{path:?}: strong color cast {mean:?}");
        let tiled_eng = engine();
        tiled_eng.set_max_tile(1024);
        let (_tiled_source, trec) = tiled_eng.open(&PathSource(path.clone()), &store).unwrap();
        let t2 = std::time::Instant::now();
        let (tiled, tstats) = tiled_eng
            .render(
                &trec,
                &Render::preview(
                    RenderRequest::full(RenderScale::new(0.125)),
                    prism_core::render::NEVER_STALE,
                ),
                Encoded,
            )
            .unwrap();
        assert!(
            tstats.tiles > 1,
            "{path:?}: expected tiling at max_tile 1024"
        );
        let d = max_diff(&px, &tiled);
        eprintln!(
            "  tiled: {} tiles in {:?}, max diff {d}",
            tstats.tiles,
            t2.elapsed()
        );
        assert!(d < 1e-6, "{path:?}: tiled differs by {d}");
        let demosaic = rec.raw().unwrap().demosaic.tool();
        eprintln!(
            "  demosaic: {demosaic}, cfa {}×{}",
            match &img.image().pixels {
                SourcePixels::Mosaic(m) => m.cfa.width,
                _ => 0,
            },
            match &img.image().pixels {
                SourcePixels::Mosaic(m) => m.cfa.height,
                _ => 0,
            }
        );
        let s = sample_encoded(&eng, &rec, Pt::new(0.5, 0.3)).unwrap();
        assert!(s.iter().all(|v| v.is_finite()));
        if let Some(out) = &out_dir {
            std::fs::create_dir_all(out).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            export_file(
                &eng,
                &rec,
                &std::path::Path::new(out).join(format!("{name}.jpg")),
                ExportFormat::Jpeg { quality: 85 },
            );
        }
    }
}

#[test]
fn real_raw_files_have_a_plausible_as_shot_white() {
    let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") else {
        eprintln!("PRISM_RAW_SAMPLES not set; skipping");
        return;
    };
    let store = CatalogStore {
        dir: std::env::temp_dir().join(format!("prism-raw-wb-{}", std::process::id())),
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    let in_range = |v: f64, (lo, hi): (f64, f64)| (lo..=hi).contains(&v);
    let mut bad = Vec::new();
    eprintln!("{:<32} {:>8} {:>7}", "file", "temp", "tint");
    for path in files {
        let eng = engine();
        let (img, mut rec) = eng
            .open(&PathSource(path.clone()), &store)
            .unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Some(c) = img.image().as_shot else {
            bad.push(format!("{name}: no as-shot white"));
            continue;
        };
        eprintln!("{name:<32} {:>6.0} K {:>+7.1}", c.kelvin, c.tint);
        if !in_range(c.kelvin, Cct::KELVIN_RANGE) || !in_range(c.tint, Cct::TINT_RANGE) {
            bad.push(format!("{name}: outside the sliders {c:?}"));
        }
        if !(3500.0..8000.0).contains(&c.kelvin) || !(-30.0..60.0).contains(&c.tint) {
            bad.push(format!("{name}: implausible for daylight {c:?}"));
        }
        let req = RenderRequest::full(RenderScale::new(0.125));
        let (base, _) = eng
            .render(
                &rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        let def = eng
            .registry()
            .tool(&prism_core::ToolId::new("builtin.white_balance"))
            .unwrap()
            .clone();
        let inst = rec.instance(&def);
        let id = inst.id();
        rec.edit(eng.registry(), |rec| {
            rec.push(
                prism_core::Place::Stack,
                prism_core::edit::StackEntry::Tool(inst),
            )
        });
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("mode"),
            prism_core::params::ParamValue::Enum("custom".into()),
        )
        .unwrap();
        let (custom, _) = eng
            .render(
                &rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        if custom.data != base.data {
            bad.push(format!(
                "{name}: Custom at the as-shot white changed pixels"
            ));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
