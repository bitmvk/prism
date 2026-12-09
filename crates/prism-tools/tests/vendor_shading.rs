//! Real camera raw files with manufacturer lens-shading tables. Set `PRISM_RAW_SAMPLES` to a
//! folder of raw files to run; every supported raw that carries a vendor table is checked
//! for a plausible radial gain map and for the vignette tool choosing it as its source, and
//! every supported raw without one must not claim camera data. Coverage guard: for each
//! vendor with a table reader (ARW, RAF, ORF), a folder holding its files must yield at
//! least one table; single files may have none (an ORF without lens data, or an E-M1 II
//! ORF whose second 0x080a curve is skipped).

use prism_core::geom::Rect;
use prism_core::io::{PathSource, SourceImage};
use prism_core::{Size, tool::{Ctx, ProbeValue}};
use std::collections::BTreeMap;
use std::path::Path;

/// Lens Corrections' panel status, from its `status` hook, at its defaults.
fn status(ctx: &Ctx, probe: Option<&ProbeValue>) -> Option<String> {
    static DEF: std::sync::OnceLock<prism_core::ToolDef> = std::sync::OnceLock::new();
    let def = DEF.get_or_init(|| {
        (prism_tools::tools().into_iter())
            .find(|d| d.id.0 == "builtin.raw.vignette")
            .unwrap()
    });
    (def.callbacks.status.as_ref().unwrap())(&def.default_params(), ctx, probe)
}

fn ctx_for(img: &SourceImage) -> Ctx {
    let mut ctx = Ctx::new(
        1.0,
        img.size,
        Rect::from_size(1.0, img.size.h as f32 / img.size.w.max(1) as f32),
    );
    ctx.shading = img.shading.clone();
    ctx
}

fn extension(path: &Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
}

#[test]
fn vendor_shading_tables_are_plausible_and_used() {
    let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") else {
        eprintln!("PRISM_RAW_SAMPLES not set; skipping");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .filter(|p| matches!(extension(p).as_deref(), Some("ARW" | "RAF" | "ORF" | "RW2")))
        .collect();
    files.sort();
    assert!(!files.is_empty(), "no raw files in {dir}");
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut shaded: BTreeMap<String, usize> = BTreeMap::new();
    let mut found = 0usize;
    for path in files {
        let Some(ext) = extension(&path) else {
            continue;
        };
        *seen.entry(ext.clone()).or_default() += 1;
        let img = match SourceImage::decode(&PathSource(path.clone())) {
            Ok(img) => img,
            Err(e) => {
                eprintln!("{path:?}: skipping ({e})");
                continue;
            }
        };
        let name = path.file_name().unwrap().to_string_lossy();
        let Some(map) = &img.shading else {
            // Expected for some files: an ORF without a lens (no electronic contacts) writes
            // an all-zero curve, and an E-M1 II ORF with a second curve is skipped.
            eprintln!("{name}: no vendor shading table");
            let ctx = ctx_for(&img);
            assert_ne!(
                status(&ctx, None).as_deref(),
                Some("Camera data"),
                "{name}: no table, but the tool claims camera data"
            );
            continue;
        };
        let lens = img.lens.as_ref().map(|l| l.lens_model.trim()).unwrap_or("");
        if lens.is_empty() {
            eprintln!("{name}: a vendor table but no lens name");
        }
        found += 1;
        *shaded.entry(ext).or_default() += 1;
        let grid = map
            .grids
            .first()
            .unwrap_or_else(|| panic!("{name}: no gain grid"));
        let centre = grid.gain_at(0.5, 0.5);
        assert!((centre - 1.0).abs() < 0.02, "{name}: centre gain {centre}");
        // A radial correction leaves the centre flat and never darkens the corners. Some
        // lenses barely vignette (the RX100 VII's table peaks at 1.0014), so any rise counts.
        let corners = [
            grid.gain_at(0.0, 0.0),
            grid.gain_at(1.0, 0.0),
            grid.gain_at(0.0, 1.0),
            grid.gain_at(1.0, 1.0),
        ];
        assert!(
            corners.iter().all(|g| *g >= centre - 1e-3) && corners.iter().any(|g| *g > centre),
            "{name}: centre {centre}, corners {corners:?}"
        );
        let mut last = centre;
        for i in 0..=20 {
            let t = i as f32 / 20.0;
            let gain = grid.gain_at(0.5 + 0.49 * t, 0.5 + 0.49 * t);
            assert!(gain.is_finite() && gain > 0.0, "{name}: gain {gain}");
            assert!(
                gain >= last - 1e-3,
                "{name}: gain falls from {last} to {gain} at r={t}"
            );
            last = gain;
        }
        assert!(
            (0.25..=8.0).contains(&last),
            "{name}: corner gain {last} outside the tool's range"
        );
        let ctx = ctx_for(&img);
        assert_eq!(
            status(&ctx, None).as_deref(),
            Some("Camera data"),
            "{name}: the tool must use the file's table"
        );
        eprintln!(
            "{name}: {}×{}, centre {centre:.3}, corner {last:.3}",
            img.size.w, img.size.h
        );
    }
    assert!(
        found > 0,
        "expected at least one vendor shading table in {dir}"
    );
    // Coverage: if the folder has samples from a supported vendor, at least one of them
    // must have produced a table. RW2 is skipped by design (flag only).
    for ext in ["ARW", "RAF", "ORF"] {
        let n = seen.get(ext).copied().unwrap_or(0);
        let m = shaded.get(ext).copied().unwrap_or(0);
        if n > 0 {
            assert!(m > 0, "{ext}: {n} samples but no vendor shading table");
        }
    }
}

/// The tool's source for a file without a table falls back; this is a compile/API check.
#[test]
fn a_file_without_shading_is_not_reported_as_camera() {
    let mut ctx = Ctx::new(1.0, Size::new(6000, 4000), Rect::from_size(1.0, 2.0 / 3.0));
    ctx.shading = None;
    assert_ne!(status(&ctx, None).as_deref(), Some("Camera data"));
}
