//! Real camera raw files with lens distortion / lateral CA data (DNG warp opcodes, Sony ARW
//! and Fujifilm RAF makernote tables). Set `PRISM_RAW_SAMPLES` to a folder of raw files to
//! run; every file that carries a warp is checked for a plausible one, for the Lens
//! Corrections switches turning it on and off, and for a clean render with it.

mod common;

use prism_core::edit::RawBlock;
use prism_core::io::{LensWarp, PathSource, SourceImage};
use prism_core::{RenderRequest, ToolId};
use std::collections::BTreeMap;
use std::path::Path;

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
}

/// Corrected radius → captured radius must stay increasing, and the planes close together.
fn check_warp(name: &str, w: &LensWarp, size: [f32; 2], vendor: bool) {
    assert!(
        w.centre.iter().all(|c| (0.3..=0.7).contains(c)),
        "{name}: centre {:?}",
        w.centre
    );
    let r_px = w.max_radius(size);
    for i in 0..=100 {
        let r = i as f32 / 100.0;
        for p in 0..3 {
            let k = w.ratio(p, r);
            assert!(
                (0.7..=1.3).contains(&k),
                "{name}: plane {p} ratio {k} at r={r}"
            );
        }
        // Lateral CA: red and blue land within a few pixels of green.
        for p in [0, 2] {
            let px = (w.ratio(p, r) - w.ratio(1, r)).abs() * r * r_px;
            assert!(
                px < 12.0,
                "{name}: plane {p} is {px} px from green at r={r}"
            );
        }
    }
    if vendor {
        // Sony and Fujifilm warps are normalised to fill the frame: no blank edges.
        let [fw, fh] = size;
        for i in 0..=64 {
            let t = i as f32 / 64.0;
            for p in [[t * fw, 0.0], [t * fw, fh], [0.0, t * fh], [fw, t * fh]] {
                assert!(w.covers(size, p), "{name}: edge point {p:?} is blank");
            }
        }
    }
}

#[test]
fn vendor_lens_warps_are_plausible_and_switchable() {
    let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") else {
        eprintln!("PRISM_RAW_SAMPLES not set; skipping");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .filter(|p| matches!(extension(p).as_deref(), Some("ARW" | "RAF" | "DNG")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no raw files in {dir}");
    let eng = common::engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.raw.vignette"))
        .unwrap()
        .clone();
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut warped: BTreeMap<String, usize> = BTreeMap::new();
    for path in files {
        let ext = extension(&path).unwrap();
        *seen.entry(ext.clone()).or_default() += 1;
        let img = match SourceImage::decode(&PathSource(path.clone())) {
            Ok(img) => img,
            Err(e) => {
                eprintln!("{path:?}: skipping ({e})");
                continue;
            }
        };
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let Some(w) = img.lens_warp.clone() else {
            eprintln!("{name}: no lens warp");
            continue;
        };
        *warped.entry(ext.clone()).or_default() += 1;
        let size = [img.size.w as f32, img.size.h as f32];
        check_warp(&name, &w, size, ext != "DNG");
        // The switches decide whether the develop applies it.
        let rec = eng.add_source(img.clone()).unwrap();
        let demosaic = rec.raw.as_ref().unwrap().demosaic.clone();
        let with = |distortion: bool, ca: bool| {
            let mut r = rec.clone();
            let mut inst = r.instance(&def);
            inst.params.set("vignetting", false);
            inst.params.set("distortion", distortion);
            inst.params.set("chromatic_aberration", ca);
            r.raw = Some(RawBlock {
                demosaic: demosaic.clone(),
                tools: vec![inst],
            });
            r
        };
        let applied =
            |r: &prism_core::EditRecord| eng.tool_ctx(r, demosaic.id).unwrap().lens_warp.is_some();
        assert!(applied(&with(true, true)), "{name}: switches on, no warp");
        assert!(
            !applied(&with(false, false)),
            "{name}: switches off, still warped"
        );
        // A small render with the warp is finite.
        let scale = 480.0 / img.size.long_edge() as f32;
        let (px, _) = eng
            .render_pixels(&with(true, true), RenderRequest::full(scale))
            .unwrap();
        assert!(
            px.data.iter().all(|p| p.iter().all(|v| v.is_finite())),
            "{name}: non-finite pixels"
        );
        eprintln!(
            "{name}: green ratio centre {:.4} corner {:.4}, red/blue at corner {:+.5}/{:+.5}",
            w.ratio(1, 0.0),
            w.ratio(1, 1.0),
            w.ratio(0, 1.0) / w.ratio(1, 1.0) - 1.0,
            w.ratio(2, 1.0) / w.ratio(1, 1.0) - 1.0,
        );
    }
    // Coverage: Sony and Fujifilm bodies write the tables on every sample seen so far, so
    // a folder with either must produce at least one warp.
    for ext in ["ARW", "RAF"] {
        let n = seen.get(ext).copied().unwrap_or(0);
        if n > 0 {
            let m = warped.get(ext).copied().unwrap_or(0);
            assert!(m > 0, "{ext}: {n} samples but no lens warp");
        }
    }
}
