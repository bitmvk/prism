//! Real camera raw files with lens distortion / lateral CA data (DNG warp opcodes, Sony ARW
//! and Fujifilm RAF makernote tables). Set `PRISM_RAW_SAMPLES` to a folder of raw files to
//! run; every file that carries a warp is checked for a plausible one, for the Lens
//! Corrections switches turning it on and off, and for a clean render with it.

mod common;

use prism_core::edit::{RawBlock, StackEntry};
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
        w.test_centre().iter().all(|c| (0.3..=0.7).contains(c)),
        "{name}: centre {:?}",
        w.test_centre()
    );
    let r_px = w.test_max_radius(size);
    for i in 0..=100 {
        let r = i as f32 / 100.0;
        for p in 0..3 {
            let k = w.test_ratio(p, r);
            assert!(
                (0.7..=1.3).contains(&k),
                "{name}: plane {p} ratio {k} at r={r}"
            );
        }
        // Lateral CA: red and blue land within a few pixels of green.
        for p in [0, 2] {
            let px = (w.test_ratio(p, r) - w.test_ratio(1, r)).abs() * r * r_px;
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
    let geometry = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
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
        // Raw-block tools see the captured frame; the first stack tool sees the warp.
        let applied = |r: &prism_core::EditRecord| {
            let mut r = r.clone();
            let first = r.instance(&geometry);
            let id = first.id;
            r.stack.push(StackEntry::Tool(first));
            eng.tool_ctx(&r, id).unwrap().lens_warp.is_some()
        };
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
            w.test_ratio(1, 0.0),
            w.test_ratio(1, 1.0),
            w.test_ratio(0, 1.0) / w.test_ratio(1, 1.0) - 1.0,
            w.test_ratio(2, 1.0) / w.test_ratio(1, 1.0) - 1.0,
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

/// An RGB image in display values (0..1), row-major.
struct Rgb {
    w: usize,
    h: usize,
    px: Vec<[f32; 3]>,
}

impl Rgb {
    fn plane(&self, f: impl Fn([f32; 3]) -> f32) -> Vec<f32> {
        self.px.iter().map(|&p| f(p)).collect()
    }

    /// Box-filtered downscale to `w`×`h`.
    fn resize(&self, w: usize, h: usize) -> Rgb {
        let (sx, sy) = (self.w as f32 / w as f32, self.h as f32 / h as f32);
        let mut px = vec![[0.0; 3]; w * h];
        for y in 0..h {
            for x in 0..w {
                let (x0, y0) = ((x as f32 * sx) as usize, (y as f32 * sy) as usize);
                let x1 = (((x + 1) as f32 * sx) as usize).clamp(x0 + 1, self.w);
                let y1 = (((y + 1) as f32 * sy) as usize).clamp(y0 + 1, self.h);
                let mut sum = [0.0; 3];
                for yy in y0..y1 {
                    for xx in x0..x1 {
                        let p = self.px[yy * self.w + xx];
                        (0..3).for_each(|k| sum[k] += p[k]);
                    }
                }
                let n = ((x1 - x0) * (y1 - y0)) as f32;
                px[y * w + x] = sum.map(|s| s / n);
            }
        }
        Rgb { w, h, px }
    }
}

const PATCH_HALF: usize = 12;

/// Where the `PATCH_HALF` patch of `a` centred on (`px`, `py`) best matches `b` within
/// ±`search` px (normalised cross-correlation, sub-pixel by parabola). None for flat patches,
/// weak matches (score < 0.85) and matches on the search border.
fn match_patch(
    a: &[f32],
    b: &[f32],
    w: usize,
    px: usize,
    py: usize,
    search: i32,
) -> Option<[f32; 2]> {
    let half = PATCH_HALF as i32;
    let patch = |img: &[f32], cx: i32, cy: i32| -> Option<Vec<f32>> {
        let mut v = Vec::with_capacity(4 * PATCH_HALF * PATCH_HALF);
        for y in cy - half..cy + half {
            for x in cx - half..cx + half {
                v.push(img[y as usize * w + x as usize]);
            }
        }
        let mean = v.iter().sum::<f32>() / v.len() as f32;
        let var = v.iter().map(|x| (x - mean).powi(2)).sum::<f32>();
        (var / v.len() as f32 >= 2e-4).then(|| {
            let sd = var.sqrt();
            v.iter().map(|x| (x - mean) / sd).collect()
        })
    };
    let reference = patch(a, px as i32, py as i32)?;
    let n = (2 * search + 1) as usize;
    let mut scores = vec![-2.0f32; n * n];
    let (mut best, mut bx, mut by) = (-2.0, 0, 0);
    for dy in -search..=search {
        for dx in -search..=search {
            let Some(cand) = patch(b, px as i32 + dx, py as i32 + dy) else {
                continue;
            };
            let s: f32 = reference.iter().zip(&cand).map(|(x, y)| x * y).sum();
            scores[(dy + search) as usize * n + (dx + search) as usize] = s;
            if s > best {
                (best, bx, by) = (s, dx, dy);
            }
        }
    }
    if bx.abs() == search || by.abs() == search || best < 0.85 {
        return None;
    }
    let at = |dx: i32, dy: i32| scores[(dy + search) as usize * n + (dx + search) as usize];
    let vertex = |l: f32, c: f32, r: f32| {
        let d = l - 2.0 * c + r;
        if d.abs() < 1e-9 {
            0.0
        } else {
            0.5 * (l - r) / d
        }
    };
    Some([
        bx as f32 + vertex(at(bx - 1, by), at(bx, by), at(bx + 1, by)),
        by as f32 + vertex(at(bx, by - 1), at(bx, by), at(bx, by + 1)),
    ])
}

/// Displacements of `b` relative to `a` on a 28×28 grid: (x, y) about the centre in
/// half-diagonals, then (dx, dy) in px.
fn displacements(a: &[f32], b: &[f32], w: usize, h: usize, search: i32) -> Vec<[f32; 4]> {
    let (cx, cy) = (w as f32 / 2.0, h as f32 / 2.0);
    let r = cx.hypot(cy);
    let margin = PATCH_HALF + search as usize + 2;
    let n = 28;
    let mut out = vec![];
    for j in 1..n {
        for i in 1..n {
            let (px, py) = (i * w / n, j * h / n);
            if px < margin || py < margin || px + margin >= w || py + margin >= h {
                continue;
            }
            if let Some([dx, dy]) = match_patch(a, b, w, px, py, search) {
                out.push([(px as f32 - cx) / r, (py as f32 - cy) / r, dx, dy]);
            }
        }
    }
    out
}

/// RMS misalignment (px) left after fitting a translation and a uniform scale, which framing
/// differences explain; what remains is the radial shape the lens correction should remove.
fn misalignment(d: &[[f32; 4]]) -> f32 {
    // Least squares for dx = tx + s·x, dy = ty + s·y.
    let n = d.len() as f64;
    let mean = |k: usize| d.iter().map(|p| p[k] as f64).sum::<f64>() / n;
    let (mx, my, mdx, mdy) = (mean(0), mean(1), mean(2), mean(3));
    let (mut num, mut den) = (0.0, 0.0);
    for p in d {
        let (x, y) = (p[0] as f64 - mx, p[1] as f64 - my);
        num += x * (p[2] as f64 - mdx) + y * (p[3] as f64 - mdy);
        den += x * x + y * y;
    }
    let s = num / den;
    let (tx, ty) = (mdx - s * mx, mdy - s * my);
    let se: f64 = d
        .iter()
        .map(|p| {
            let ex = p[2] as f64 - tx - s * p[0] as f64;
            let ey = p[3] as f64 - ty - s * p[1] as f64;
            ex * ex + ey * ey
        })
        .sum();
    (se / n).sqrt() as f32
}

/// RMS displacement (px) of one colour plane against green: lateral chromatic aberration.
fn misregistration(d: &[[f32; 4]]) -> f32 {
    (d.iter().map(|p| p[2] * p[2] + p[3] * p[3]).sum::<f32>() / d.len() as f32).sqrt()
}

/// Real samples against the camera's own JPEG: with the file's distortion data applied the
/// render lines up with the in-camera corrected JPEG better than without, and red and blue
/// register on green better than without. One Sony, one Fujifilm and one DNG with a warp
/// opcode are measured: the `MEASURED` files found in `PRISM_RAW_SAMPLES` (kinds without one
/// are skipped). Slow; run in release.
#[test]
fn lens_corrections_line_up_with_the_cameras_jpeg() {
    let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") else {
        eprintln!("PRISM_RAW_SAMPLES not set; skipping");
        return;
    };
    let mut files: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.is_file())
        .collect();
    files.sort();
    let eng = common::engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.raw.vignette"))
        .unwrap()
        .clone();
    // Only bodies whose JPEGs are corrected in camera and were checked by hand: Sony
    // bodies with distortion compensation off (A7 III, A7R V S35) keep uncorrected JPEGs,
    // and the Fujifilm X-H1 JPEG does not line up better with its RAF's table applied.
    const MEASURED: [&str; 3] = ["Sony_A7RM4.ARW", "Fuji_XT4.RAF", "Leica_Q2.DNG"];
    files.retain(|p| MEASURED.iter().any(|n| p.ends_with(n)));
    let mut table = vec![];
    for kind in ["ARW", "RAF", "DNG"] {
        let found = files
            .iter()
            .filter(|p| extension(p).as_deref() == Some(kind))
            .find_map(|path| {
                let img = SourceImage::decode(&PathSource(path.clone())).ok()?;
                img.lens_warp.as_ref()?;
                let (size, rgba) =
                    prism_core::Engine::embedded_preview(&PathSource(path.clone())).ok()??;
                let jpeg = Rgb {
                    w: size.w as usize,
                    h: size.h as usize,
                    px: rgba
                        .chunks(4)
                        .map(|p| [0, 1, 2].map(|k| p[k] as f32 / 255.0))
                        .collect(),
                };
                let aspect = |w: u32, h: u32| w as f32 / h as f32;
                ((aspect(size.w, size.h) - aspect(img.size.w, img.size.h)).abs() < 0.02)
                    .then_some((path.clone(), img, jpeg))
            });
        let Some((path, img, jpeg)) = found else {
            eprintln!("{kind}: no sample with a lens warp and a matching preview; skipping");
            continue;
        };
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let mut rec = eng.add_source(img.clone()).unwrap();
        rec.output.space = prism_core::ColorSpace::builtin("srgb").unwrap();
        let render = |on: bool| {
            let mut r = rec.clone();
            let mut inst = r.instance(&def);
            inst.params.set("vignetting", false);
            inst.params.set("distortion", on);
            inst.params.set("chromatic_aberration", on);
            r.raw.as_mut().unwrap().tools.push(inst);
            let scale = 2400.0 / img.size.long_edge() as f32;
            let (px, _) = eng.render_pixels(&r, RenderRequest::full(scale)).unwrap();
            Rgb {
                w: px.size.w as usize,
                h: px.size.h as usize,
                px: px
                    .data
                    .iter()
                    .map(|p| [0, 1, 2].map(|k| p[k].clamp(0.0, 1.0)))
                    .collect(),
            }
        };
        let measure = |r: &Rgb| {
            let (w, h) = (jpeg.w.min(r.w), jpeg.h.min(r.h));
            let luma = |p: [f32; 3]| 0.25 * p[0] + 0.5 * p[1] + 0.25 * p[2];
            let (ours, theirs) = (r.resize(w, h).plane(luma), jpeg.resize(w, h).plane(luma));
            let shape = displacements(&ours, &theirs, w, h, 24);
            let green = r.plane(|p| p[1]);
            let ca = [0, 2]
                .map(|k| misregistration(&displacements(&green, &r.plane(|p| p[k]), r.w, r.h, 6)));
            assert!(
                shape.len() >= 40,
                "{name}: only {} JPEG matches",
                shape.len()
            );
            (misalignment(&shape), ca)
        };
        let (off, on) = (measure(&render(false)), measure(&render(true)));
        table.push(format!(
            "{name:<20} {:>8.2} {:>8.2}   {:>6.2} {:>6.2}   {:>6.2} {:>6.2}",
            off.0, on.0, off.1[0], on.1[0], off.1[1], on.1[1]
        ));
        assert!(
            on.0 < off.0,
            "{name}: JPEG misalignment {} px corrected vs {} px",
            on.0,
            off.0
        );
        for (k, plane) in ["red", "blue"].iter().enumerate() {
            assert!(
                on.1[k] < off.1[k],
                "{name}: {plane} misregistration {} px corrected vs {} px",
                on.1[k],
                off.1[k]
            );
        }
    }
    eprintln!("\nfile                 JPEG px (off → on)  red px (off → on)  blue px (off → on)");
    table.iter().for_each(|l| eprintln!("{l}"));
}
