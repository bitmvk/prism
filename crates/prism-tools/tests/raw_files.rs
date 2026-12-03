//! Real camera raw files. Set PRISM_RAW_SAMPLES to a folder of raw files to run;
//! set PRISM_RAW_OUT to also write a JPEG preview of each for visual inspection.

mod common;
use common::*;
use prism_core::engine::{ExportFormat, ProbePoint};
use prism_core::io::{CatalogStore, PathSource, SourcePixels};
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
            matches!(img.pixels, SourcePixels::Mosaic(_)),
            "{path:?} should be a Bayer mosaic"
        );
        assert!(rec.raw.is_some());
        let (px, stats) = eng.render_pixels(&rec, RenderRequest::full(0.125)).unwrap();
        let n = px.data.len() as f32;
        let mean: Vec<f32> = (0..3)
            .map(|c| px.data.iter().map(|p| p[c]).sum::<f32>() / n)
            .collect();
        eprintln!(
            "{:?}: {}×{} decoded in {decode:?}, preview {}×{}, mean encoded rgb {mean:?}, {stats:?}",
            path.file_name().unwrap(),
            img.size.w,
            img.size.h,
            px.size.w,
            px.size.h
        );
        assert!(
            mean.iter().all(|m| *m > 0.03 && *m < 0.97),
            "{path:?}: implausible brightness {mean:?}"
        );
        // Neutral-ish overall: no channel more than 2.5× another (catches swapped CFA / missing WB).
        let (lo, hi) = (
            mean.iter().cloned().fold(1.0, f32::min),
            mean.iter().cloned().fold(0.0, f32::max),
        );
        assert!(hi / lo < 2.5, "{path:?}: strong color cast {mean:?}");
        // Tiling is invisible on real data too: force small tiles and compare.
        let tiled_eng = engine();
        tiled_eng.set_max_tile(1024);
        let (_, trec) = tiled_eng.open(&PathSource(path.clone()), &store).unwrap();
        let t2 = std::time::Instant::now();
        let (tiled, tstats) = tiled_eng
            .render_pixels(&trec, RenderRequest::full(0.125))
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
        let demosaic = &rec.raw.as_ref().unwrap().demosaic.tool;
        eprintln!(
            "  demosaic: {demosaic}, cfa {}×{}",
            match &img.pixels {
                SourcePixels::Mosaic(m) => m.cfa.width,
                _ => 0,
            },
            match &img.pixels {
                SourcePixels::Mosaic(m) => m.cfa.height,
                _ => 0,
            }
        );
        // Probing works at full resolution on the demosaiced image.
        let s = eng
            .probe(&rec, ProbePoint::Final, Pt::new(0.5, 0.3))
            .unwrap();
        assert!(s.rgba.iter().all(|v| v.is_finite()));
        if let Some(out) = &out_dir {
            std::fs::create_dir_all(out).unwrap();
            let name = path.file_stem().unwrap().to_string_lossy().to_string();
            eng.export(
                &rec,
                &std::path::Path::new(out).join(format!("{name}.jpg")),
                ExportFormat::Jpeg { quality: 85 },
            )
            .unwrap();
        }
    }
}

/// White Balance's As Shot values for each real file: a plausible (daylight-ish) temperature,
/// not the 6500 K / 0 fallback of files without one. Tint is printed, not checked: it is
/// measured from the Planckian locus, so daylight reads green of 0 (D65 ≈ -32), and some
/// camera matrices put it further out.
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
        .collect();
    files.sort();
    let mut bad = Vec::new();
    for path in files {
        let (img, _) = engine()
            .open(&PathSource(path.clone()), &store)
            .unwrap_or_else(|e| panic!("{path:?}: {e}"));
        let as_shot = img
            .as_shot
            .unwrap_or_else(|| panic!("{path:?}: no as-shot white"));
        eprintln!(
            "{:?}: as shot {:.0} K, tint {:+.1}",
            path.file_name().unwrap(),
            as_shot.kelvin,
            as_shot.tint
        );
        if !(3500.0..8000.0).contains(&as_shot.kelvin) || !as_shot.tint.is_finite() {
            bad.push(format!("{path:?}: implausible as-shot white {as_shot:?}"));
        }
    }
    assert!(bad.is_empty(), "{bad:#?}");
}
