//! Range masks are evaluated once at a fixed analysis resolution, then sampled or
//! guided-upsampled at render scale: preview and export must select the same regions.

mod common;
use common::*;
use prism_core::edit::{EditRecord, InstanceId, MaskLayer, SourceId, StackEntry};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::params::RangeVal;
use prism_core::{Combine, Engine, Primaries, RenderRequest, Size};

const W: u32 = 2560;
const H: u32 = 1920;
/// Hard luminance step. The analysis grid is 0.8 px per source px, so this lands exactly
/// on an analysis texel boundary; the full-resolution guide then puts the edge back on the
/// source pixel boundary.
const EDGE: u32 = 1000;
/// Most a frozen mask may differ from the live one: it is stored as u8, rounded to the
/// nearest 1/255.
const U8_STEP: f32 = 0.5 / 255.0 + 1e-4;
const FULL: RenderRequest = RenderRequest {
    roi: None,
    scale: 1.0,
    proxy_scale: None,
    binned: false,
};

fn record_with(
    eng: &Engine,
    name: &str,
    size: Size,
    f: impl Fn(u32, u32) -> [f32; 3],
) -> EditRecord {
    let data = (0..size.h)
        .flat_map(|y| (0..size.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let c = f(x, y);
            [c[0], c[1], c[2], 1.0]
        })
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        size,
        Primaries::REC709,
        SourcePixels::Rgb(data),
    ))
    .unwrap()
}

fn step_record(eng: &Engine, name: &str) -> EditRecord {
    record_with(eng, name, Size::new(W, H), |x, _| {
        // 0.05 encodes to ~0.25, 0.4 to ~0.66: a hard cut through the mask's range.
        let v = if x < EDGE { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn unaligned_record(eng: &Engine, name: &str) -> EditRecord {
    record_with(eng, name, Size::new(W, H), |x, _| {
        let v = if x < 1001 { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn diagonal_record(eng: &Engine, name: &str) -> EditRecord {
    record_with(eng, name, Size::new(W, H), |x, y| {
        let v = if x + y / 2 < 1300 { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn noisy_record(eng: &Engine, name: &str) -> EditRecord {
    record_with(eng, name, Size::new(W, H), |x, y| {
        let n = 0.16
            * (x as f32 * 0.71).sin()
            * (y as f32 * 0.43).cos()
            * (x as f32 * 0.13 + y as f32 * 0.17).sin();
        let edge = if x + y / 3 < 1400 { -0.08 } else { 0.08 };
        let v = (0.22 + edge + n).clamp(0.005, 0.9);
        [v, v * 0.9, v * 0.8]
    })
}

fn color_record(eng: &Engine, name: &str) -> EditRecord {
    // Equal Rec.709 luminance on both sides: only chroma separates red from green.
    record_with(eng, name, Size::new(W, H), |x, _| {
        if x < EDGE {
            [0.8, 0.0, 0.0]
        } else {
            [0.0, 0.8 * 0.2126 / 0.7152, 0.0]
        }
    })
}

fn range_layer(eng: &Engine, rec: &mut EditRecord, lo: f32, hi: f32) -> MaskLayer {
    let src = inst(eng, rec, "builtin.mask.luminance", |p| {
        p.set(
            "range",
            RangeVal {
                lo,
                hi,
                feather: 0.0,
            },
        )
    });
    layer(src, Combine::Add)
}

fn push_range(eng: &Engine, rec: &mut EditRecord, layers: Vec<MaskLayer>) -> InstanceId {
    let exp = inst(eng, rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let ms = masked(rec, "range", layers, vec![StackEntry::Tool(exp)]);
    let id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));
    id
}

fn mask(
    eng: &Engine,
    rec: &EditRecord,
    id: InstanceId,
    req: RenderRequest,
) -> (u32, u32, Vec<f32>) {
    let (size, data, _) = eng.render_mask(rec, id, req).unwrap();
    (size.w, size.h, data)
}

fn analysis_scale() -> f32 {
    (2048.0f32 / W as f32).min(1.0)
}

fn bilinear(src: &[f32], sw: u32, sh: u32, dw: u32, dh: u32) -> Vec<f32> {
    let at = |x: i32, y: i32| {
        let x = x.clamp(0, sw as i32 - 1) as usize;
        let y = y.clamp(0, sh as i32 - 1) as usize;
        src[y * sw as usize + x]
    };
    let mut out = Vec::with_capacity((dw * dh) as usize);
    for y in 0..dh {
        let sy = (y as f32 + 0.5) * sh as f32 / dh as f32 - 0.5;
        let y0 = sy.floor() as i32;
        let fy = sy - y0 as f32;
        for x in 0..dw {
            let sx = (x as f32 + 0.5) * sw as f32 / dw as f32 - 0.5;
            let x0 = sx.floor() as i32;
            let fx = sx - x0 as f32;
            let a = at(x0, y0) + (at(x0 + 1, y0) - at(x0, y0)) * fx;
            let b = at(x0, y0 + 1) + (at(x0 + 1, y0 + 1) - at(x0, y0 + 1)) * fx;
            out.push(a + (b - a) * fy);
        }
    }
    out
}

#[test]
fn preview_and_export_select_the_same_regions() {
    let eng = engine();
    let mut rec = step_record(&eng, "agree");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);

    // The real preview scale is below the analysis grid; export is above it.
    let (pw, ph, preview) = mask(&eng, &rec, id, RenderRequest::full(0.5));
    let (ew, eh, export) = mask(&eng, &rec, id, FULL);
    assert_eq!((ew, eh), (W, H));
    assert_eq!((pw, ph), (W / 2, H / 2));

    let mut err = 0.0f64;
    let mut flips = 0;
    for y in 0..ph as usize {
        for x in 0..pw as usize {
            let sum: f32 = (0..2)
                .flat_map(|dy| (0..2).map(move |dx| (x * 2 + dx, y * 2 + dy)))
                .map(|(x, y)| export[y * ew as usize + x])
                .sum();
            let down = sum / 4.0;
            let p = preview[y * pw as usize + x];
            err += (down - p).abs() as f64;
            if (down > 0.5) != (p > 0.5) {
                flips += 1;
            }
        }
    }
    let mean = err / (pw * ph) as f64;
    assert_eq!(flips, 0, "{flips} region flips, mean abs error {mean}");
    assert!(mean < 2e-3, "mean abs error {mean}");

    // Freezing keeps the full-resolution result.
    let before = export.clone();
    eng.freeze_mask(&mut rec, id).unwrap();
    let (_, _, frozen) = mask(&eng, &rec, id, FULL);
    let d = before
        .iter()
        .zip(&frozen)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < U8_STEP, "frozen mask differs by {d}");
}

#[test]
fn export_edges_are_sharper_than_bilinear_upsampling() {
    let eng = engine();
    let mut rec = step_record(&eng, "sharp");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);

    let (aw, ah, analysis) = mask(&eng, &rec, id, RenderRequest::full(analysis_scale()));
    let (_, _, export) = mask(&eng, &rec, id, FULL);
    let plain = bilinear(&analysis, aw, ah, W, H);
    let partial = |m: &[f32]| m.iter().filter(|v| **v > 0.02 && **v < 0.98).count();
    let (guided_soft, plain_soft) = (partial(&export), partial(&plain));
    assert!(
        guided_soft * 4 < plain_soft,
        "guided: {guided_soft} partial px, bilinear: {plain_soft}"
    );
    // Both must select the same side of the hard luminance step.
    for y in 0..H as usize {
        for x in (EDGE as usize - 8)..(EDGE as usize + 8) {
            let i = y * W as usize + x;
            assert_eq!(
                export[i] > 0.5,
                plain[i] > 0.5,
                "px ({x}, {y}): guided {} bilinear {}",
                export[i],
                plain[i]
            );
        }
    }
}

#[test]
fn tiled_and_untiled_exports_are_identical() {
    let build = |tile: Option<u32>| {
        let eng = engine();
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = step_record(&eng, "tiles");
        push(&eng, &mut rec, "builtin.tone", |p| {
            set_field(p, "tone", "exposure", 0.2f32)
        });
        let l = range_layer(&eng, &mut rec, 0.3, 0.7);
        let id = push_range(&eng, &mut rec, vec![l]);
        let (w, h, m) = mask(&eng, &rec, id, FULL);
        (w, h, m)
    };
    let (w, h, whole) = build(None);
    let (tw, th, tiled) = build(Some(512));
    assert_eq!((w, h), (tw, th));
    let d = whole
        .iter()
        .zip(&tiled)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-6, "tiled differs from untiled by {d}");
}

#[test]
fn unrelated_edits_reuse_the_analysis_and_only_the_edited_layer_reruns() {
    let eng = engine();
    let mut rec = step_record(&eng, "cache");
    let first = range_layer(&eng, &mut rec, 0.3, 0.7);
    let first_id = first.source.id;
    let second = range_layer(&eng, &mut rec, 0.0, 1.0);
    let id = push_range(&eng, &mut rec, vec![first, second]);
    let above = push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });

    let render = |rec: &EditRecord| {
        eng.render_pixels(rec, RenderRequest::full(0.5)).unwrap();
        let d = eng.debug_stats();
        (d.range_inputs, d.range_masks)
    };
    assert_eq!(render(&rec), (1, 2), "first render analyzes once");

    // A tool above the mask changes neither the stack below nor the mask.
    set_field(
        &mut rec.find_mut(above).unwrap().params,
        "tone",
        "exposure",
        0.7f32,
    );
    assert_eq!(render(&rec), (1, 2), "edit above");

    // Changing one range layer reruns that layer only, not the analysis input or the
    // other layer.
    rec.find_mut(first_id).unwrap().params.set(
        "range",
        RangeVal {
            lo: 0.25,
            hi: 0.75,
            feather: 0.0,
        },
    );
    assert_eq!(render(&rec), (1, 3), "one layer changed");

    // Density and invert are combine-time, so they reuse the layer's analysis mask too.
    rec.find_mask_stack_mut(id).unwrap().mask.layers[0].density = 0.5;
    rec.find_mask_stack_mut(id).unwrap().mask.layers[0].invert = true;
    assert_eq!(render(&rec), (1, 3), "density/invert");
}

fn color_layer(eng: &Engine, rec: &mut EditRecord, color: [f32; 3]) -> MaskLayer {
    let src = inst(eng, rec, "builtin.mask.color", |p| {
        p.set("color", color);
        p.set("tolerance", 30.0f32);
    });
    layer(src, Combine::Add)
}

fn agreement(
    eng: &Engine,
    rec: &EditRecord,
    id: InstanceId,
) -> (f64, usize, u32, u32, Vec<f32>, Vec<f32>) {
    let (pw, ph, preview) = mask(eng, rec, id, RenderRequest::full(0.5));
    let (ew, _eh, export) = mask(eng, rec, id, FULL);
    let mut err = 0.0f64;
    let mut flips = 0;
    for y in 0..ph as usize {
        for x in 0..pw as usize {
            let sum: f32 = (0..2)
                .flat_map(|dy| (0..2).map(move |dx| (x * 2 + dx, y * 2 + dy)))
                .map(|(x, y)| export[y * ew as usize + x])
                .sum();
            let down = sum / 4.0;
            let p = preview[y * pw as usize + x];
            err += (down - p).abs() as f64;
            if (down > 0.5) != (p > 0.5) {
                flips += 1;
            }
        }
    }
    (err / (pw * ph) as f64, flips, pw, ph, preview, export)
}

#[test]
fn unaligned_diagonal_and_noisy_edges_still_agree() {
    for (name, build) in [
        (
            "unaligned",
            unaligned_record as fn(&Engine, &str) -> EditRecord,
        ),
        ("diagonal", diagonal_record),
        ("noisy", noisy_record),
    ] {
        let eng = engine();
        let mut rec = build(&eng, name);
        let l = range_layer(&eng, &mut rec, 0.3, 0.7);
        let id = push_range(&eng, &mut rec, vec![l]);
        let (mean, flips, pw, ph, _, export) = agreement(&eng, &rec, id);
        assert!(mean < 3e-2, "{name}: mean abs error {mean}");
        // A guide whose own threshold sits in noise legitimately shifts boundary pixels;
        // the smooth/un-aligned cases must not.
        let bound = if name == "noisy" { 40 } else { 200 };
        assert!(
            flips * bound < (pw * ph) as usize,
            "{name}: {flips} region flips of {}",
            pw * ph
        );
        assert!(
            export.iter().all(|v| v.is_finite()),
            "{name}: non-finite mask value"
        );
    }
}

#[test]
fn color_range_snaps_to_an_equal_luminance_color_edge() {
    let eng = engine();
    let mut rec = color_record(&eng, "color-edge");
    let l = color_layer(&eng, &mut rec, [0.0, 0.0, 0.0]);
    let color_id = l.source.id;
    let id = push_range(&eng, &mut rec, vec![l]);
    let pick = eng
        .probe(
            &rec,
            prism_core::engine::ProbePoint::Before(id),
            prism_core::Pt::new(0.1, 0.5),
        )
        .unwrap()
        .rgba;
    rec.find_mut(color_id)
        .unwrap()
        .params
        .set("color", [pick[0], pick[1], pick[2]]);
    let (_, _, export) = mask(&eng, &rec, id, FULL);
    let partial = export.iter().filter(|v| **v > 0.02 && **v < 0.98).count();
    assert!(partial * 20 < (W * H) as usize, "{partial} partial px");
    for y in (0..H).step_by(97) {
        assert!(
            export[(y * W + EDGE - 40) as usize] > 0.98,
            "red side {}",
            export[(y * W + EDGE - 40) as usize]
        );
        assert!(
            export[(y * W + EDGE + 40) as usize] < 0.02,
            "green side {}",
            export[(y * W + EDGE + 40) as usize]
        );
    }
}

#[test]
fn flat_all_none_and_nan_guides_are_finite() {
    let eng = engine();
    let flat = |v: f32| record_with(&eng, "flat", Size::new(256, 192), move |_, _| [v, v, v]);
    for (lo, hi, want) in [(0.0f32, 1.0f32, 1.0f32), (0.9, 1.0, 0.0)] {
        let mut rec = flat(0.25);
        let l = range_layer(&eng, &mut rec, lo, hi);
        let id = push_range(&eng, &mut rec, vec![l]);
        for scale in [0.5, 1.0] {
            let (_, _, m) = mask(&eng, &rec, id, RenderRequest::full(scale));
            assert!(
                m.iter().all(|v| (v - want).abs() < 2e-3),
                "lo {lo}: {}",
                m[0]
            );
        }
    }

    let rec = record_with(&eng, "nan", Size::new(256, 192), |x, y| {
        if (40..60).contains(&x) && (30..50).contains(&y) {
            [f32::NAN, f32::NAN, f32::NAN]
        } else {
            [0.25, 0.25, 0.25]
        }
    });
    let mut rec = rec;
    let l = range_layer(&eng, &mut rec, 0.0, 0.6);
    let id = push_range(&eng, &mut rec, vec![l]);
    for scale in [0.5, 1.0] {
        let (_, _, m) = mask(&eng, &rec, id, RenderRequest::full(scale));
        assert!(m.iter().all(|v| v.is_finite()), "NaN mask at scale {scale}");
    }
}

#[test]
fn range_mask_with_feather_tiles_equally() {
    let build = |tile: Option<u32>| {
        let eng = engine();
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = diagonal_record(&eng, "feather-range");
        let l = range_layer(&eng, &mut rec, 0.3, 0.7);
        let id = push_range(&eng, &mut rec, vec![l]);
        let feather = inst(&eng, &mut rec, "builtin.mask.feather", |p| {
            p.set("radius", 9.0f32)
        });
        rec.find_mask_stack_mut(id)
            .unwrap()
            .mask
            .modifiers
            .push(feather);
        let (_, _, m) = mask(&eng, &rec, id, FULL);
        m
    };
    let whole = build(None);
    let tiled = build(Some(512));
    let d = whole
        .iter()
        .zip(&tiled)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-6, "tiled differs by {d}");
}

#[test]
fn nested_mask_prefix_includes_outer_entries_before_it() {
    let eng = engine();
    let mut rec = step_record(&eng, "nested-range");
    // The outer entry brightens the dark side into the range before the inner mask runs.
    let bright = inst(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let inner_layer = range_layer(&eng, &mut rec, 0.3, 0.7);
    let inner = masked(&mut rec, "inner", vec![inner_layer], vec![]);
    let inner_id = inner.id;
    let outer = masked(
        &mut rec,
        "outer",
        vec![],
        vec![StackEntry::Tool(bright), StackEntry::Masked(inner)],
    );
    rec.stack.push(StackEntry::Masked(outer));
    let m = mask(&eng, &rec, inner_id, FULL).2;
    // The left side is 0.05 linear (0.25 encoded) before the +2 EV entry, 0.2 (0.48)
    // after it, so the range selects it.
    assert!(m[(100 * W + 100) as usize] > 0.9);
    // Without the preceding entry it is outside the range.
    let mut plain = rec.clone();
    plain.stack.clear();
    let l = range_layer(&eng, &mut plain, 0.3, 0.7);
    let inner = masked(&mut plain, "inner", vec![l], vec![]);
    let plain_id = inner.id;
    plain.stack.push(StackEntry::Masked(inner));
    let m2 = mask(&eng, &plain, plain_id, FULL).2;
    assert!(m2[(100 * W + 100) as usize] < 0.1);
}

#[test]
fn editing_below_invalidates_the_analysis_and_changes_the_mask() {
    let eng = engine();
    let mut rec = step_record(&eng, "below");
    let below = push(&eng, &mut rec, "builtin.tone", |_| {});
    let l = range_layer(&eng, &mut rec, 0.6, 0.75);
    let id = push_range(&eng, &mut rec, vec![l]);
    let before = mask(&eng, &rec, id, RenderRequest::full(0.5)).2;
    assert!(before.iter().any(|v| *v > 0.9), "bright side selected");
    assert_eq!(eng.debug_stats().range_inputs, 1);

    set_field(
        &mut rec.find_mut(below).unwrap().params,
        "tone",
        "exposure",
        1.0f32,
    );
    let after = mask(&eng, &rec, id, RenderRequest::full(0.5)).2;
    assert_eq!(eng.debug_stats().range_inputs, 2, "analysis rebuilt");
    assert!(eng.debug_stats().range_masks >= 2, "mask re-evaluated");
    let d = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d > 0.5, "the mask followed the edit below it: {d}");
    assert!(after.iter().all(|v| *v < 0.1), "bright side left the range");
}

#[test]
fn binned_preview_and_export_select_the_same_regions() {
    use prism_core::io::{Cfa, Mosaic};

    const BW: u32 = 3600;
    const BH: u32 = 2700;
    let eng = engine();
    let data: Vec<f32> = (0..BH)
        .flat_map(|y| (0..BW).map(move |x| (x, y)))
        .map(|(x, _)| if x < 1800 { 0.05 } else { 0.4 })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("binned-range".into()),
            prism_core::util::hash_bytes(b"binned-range"),
            Size::new(BW, BH),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.0; 3],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let (w, h, preview) = mask(&eng, &rec, id, RenderRequest::full(1.0).binned());
    let (ew, eh, export) = mask(&eng, &rec, id, FULL);
    assert_eq!((w, h), (ew, eh), "binned render keeps full output size");
    let mean = preview
        .iter()
        .zip(&export)
        .map(|(a, b)| (a - b).abs() as f64)
        .sum::<f64>()
        / preview.len() as f64;
    let flips = preview
        .iter()
        .zip(&export)
        .filter(|(a, b)| (**a > 0.5) != (**b > 0.5))
        .count();
    assert!(mean < 1e-3, "mean {mean}");
    assert!(
        flips * 1000 < preview.len(),
        "{flips} region flips of {}",
        preview.len()
    );
}

#[test]
fn small_result_cache_budget_does_not_thrash_the_analysis() {
    let eng = engine();
    eng.set_cache_budget(1 << 10); // far below an analysis input + its masks
    let mut rec = step_record(&eng, "small-budget");
    let first = range_layer(&eng, &mut rec, 0.3, 0.7);
    let second = range_layer(&eng, &mut rec, 0.0, 1.0);
    push_range(&eng, &mut rec, vec![first, second]);
    let above = push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });
    eng.render_pixels(&rec, RenderRequest::full(0.5)).unwrap();
    let before = eng.debug_stats();
    assert_eq!((before.range_inputs, before.range_masks), (1, 2));
    set_field(
        &mut rec.find_mut(above).unwrap().params,
        "tone",
        "exposure",
        0.6f32,
    );
    eng.render_pixels(&rec, RenderRequest::full(0.5)).unwrap();
    let after = eng.debug_stats();
    assert_eq!((after.range_inputs, after.range_masks), (1, 2));
}

#[test]
fn guided_runs_are_counted_and_cached() {
    let eng = engine();
    let mut rec = step_record(&eng, "guided-cache");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let mask = |rec: &EditRecord| mask(&eng, rec, id, FULL).2;
    let a = mask(&rec);
    let d = eng.debug_stats();
    assert_eq!(d.range_guided, 1, "{d:?}");
    assert_eq!((d.range_inputs, d.range_masks), (1, 1));
    let b = mask(&rec);
    let d = eng.debug_stats();
    assert_eq!(d.range_guided, 1, "guided result reused");
    assert_eq!((d.range_inputs, d.range_masks), (1, 1));
    assert_eq!(a, b);
}

#[test]
fn exports_do_not_fill_the_range_caches() {
    let eng = engine();
    let mut rec = record_with(&eng, "export-cache", Size::new(512, 384), |_, _| [0.25; 3]);
    let l = range_layer(&eng, &mut rec, 0.0, 1.0);
    push_range(&eng, &mut rec, vec![l]);
    for expected in [1, 2] {
        eng.render_rgb8(&rec, FULL).unwrap();
        let d = eng.debug_stats();
        assert_eq!(
            (d.range_inputs, d.range_masks),
            (expected, expected),
            "{d:?}"
        );
    }
}

#[test]
fn freeze_mask_uses_the_tiled_full_resolution_path() {
    let eng = engine();
    eng.set_max_tile(256);
    let mut rec = step_record(&eng, "freeze-tiled");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let before = mask(&eng, &rec, id, FULL).2;
    eng.freeze_mask(&mut rec, id).unwrap();
    use prism_core::registry::BITMAP_MASK;
    let ms = rec.find_mask_stack_mut(id).unwrap();
    assert_eq!(ms.mask.layers[0].source.tool.0, BITMAP_MASK);
    let after = mask(&eng, &rec, id, FULL).2;
    let d = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < U8_STEP, "frozen mask differs by {d}");
}

/// The bitmap mask is a package: without it registered, freezing fails and leaves the mask
/// as it was.
#[test]
fn freeze_mask_needs_the_bitmap_mask_package() {
    use prism_core::registry::{BITMAP_MASK, DeviceLimits, Registry};
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    for t in prism_tools::tools().into_iter().filter(|t| t.id.0 != BITMAP_MASK) {
        reg.add_tool(t).unwrap();
    }
    let eng = Engine::new(gpu(), reg);
    let mut rec = step_record(&eng, "freeze-unregistered");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let before = rec.clone();
    match eng.freeze_mask(&mut rec, id) {
        Err(prism_core::engine::EngineError::UnknownTool(t)) => assert_eq!(t, BITMAP_MASK),
        other => panic!("expected an unknown tool, got {other:?}"),
    }
    assert_eq!(format!("{rec:?}"), format!("{before:?}"));
}

/// A crop above the mask does not change what `freeze_mask` stores: the bitmap covers the
/// stack's whole (uncropped) input frame, and the cropped mask renders the same after it.
#[test]
fn freeze_mask_ignores_geometry_above_the_stack() {
    use prism_core::geom::{Pt, Rect};
    let eng = engine();
    eng.set_max_tile(512);
    let mut rec = diagonal_record(&eng, "freeze-crop");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 1usize); // Free
        let r = Rect::new(Pt::new(0.3, 0.1), Pt::new(0.8, 0.6));
        set_field(p, "crop", "rect", r);
    });
    let (w, h, before) = mask(&eng, &rec, id, FULL);
    assert!(w < W && h < H, "cropped");
    eng.freeze_mask(&mut rec, id).unwrap();
    let ms = rec.find_mask_stack_mut(id).unwrap();
    let bitmap = ms.mask.layers[0].source.params.clone();
    let Some(prism_core::ParamValue::Blob(Some(r))) = bitmap.0.get("bitmap") else {
        panic!("no bitmap");
    };
    let blob = &rec.blobs[r];
    assert_eq!((blob.width, blob.height), (W, H), "whole input frame");
    let (_, _, after) = mask(&eng, &rec, id, FULL);
    let d = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-3 + U8_STEP, "frozen mask differs by {d}");
}
