use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, InstanceId, MaskLayer, StackEntry};
use prism_core::param_path;
use prism_core::params::RangeVal;
use prism_core::render::{Coverage, Encoded, Render, Rgb8};
use prism_core::{Combine, Engine, RenderRequest, Size};

const W: u32 = 2560;
const H: u32 = 1920;
const EDGE: u32 = 1000;
const U8_STEP: f32 = 0.5 / 255.0 + 1e-4;
const FULL: RenderRequest = RenderRequest::full(RenderScale::SOURCE);

fn record_with(eng: &Engine, name: &str, size: Size, f: impl Fn(u32, u32) -> [f32; 3]) -> Photo {
    add_photo(eng, rgb_source(name, size, f))
}

fn step_record(eng: &Engine, name: &str) -> Photo {
    record_with(eng, name, Size::new(W, H), |x, _| {
        let v = if x < EDGE { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn unaligned_record(eng: &Engine, name: &str) -> Photo {
    record_with(eng, name, Size::new(W, H), |x, _| {
        let v = if x < 1001 { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn diagonal_record(eng: &Engine, name: &str) -> Photo {
    record_with(eng, name, Size::new(W, H), |x, y| {
        let v = if x + y / 2 < 1300 { 0.05 } else { 0.4 };
        [v, v * 0.9, v * 0.8]
    })
}

fn noisy_record(eng: &Engine, name: &str) -> Photo {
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

fn color_record(eng: &Engine, name: &str) -> Photo {
    record_with(eng, name, Size::new(W, H), |x, _| {
        if x < EDGE {
            [0.8, 0.0, 0.0]
        } else {
            [0.0, 0.8 * 0.2126 / 0.7152, 0.0]
        }
    })
}

fn range_layer(eng: &Engine, rec: &mut EditRecord, lo: f32, hi: f32) -> MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.luminance", |p| {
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
    let exp = inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let ms = masked(rec, "range", layers, vec![StackEntry::Tool(exp)]);
    let id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    id
}

fn mask(
    eng: &Engine,
    rec: &EditRecord,
    id: InstanceId,
    req: RenderRequest,
) -> (u32, u32, Vec<f32>) {
    let ((size, data), _) = eng
        .render(
            rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Coverage(id),
        )
        .unwrap();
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

    let (pw, ph, preview) = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(0.5)));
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

    let (aw, ah, analysis) = mask(
        &eng,
        &rec,
        id,
        RenderRequest::full(RenderScale::new(analysis_scale())),
    );
    let (_, _, export) = mask(&eng, &rec, id, FULL);
    let plain = bilinear(&analysis, aw, ah, W, H);
    let partial = |m: &[f32]| m.iter().filter(|v| **v > 0.02 && **v < 0.98).count();
    let (guided_soft, plain_soft) = (partial(&export), partial(&plain));
    assert!(
        guided_soft * 4 < plain_soft,
        "guided: {guided_soft} partial px, bilinear: {plain_soft}"
    );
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
        push(&eng, &mut rec, "bitmvk.tone", |p| {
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
    let first_id = first.source.id();
    let second = range_layer(&eng, &mut rec, 0.0, 1.0);
    let id = push_range(&eng, &mut rec, vec![first, second]);
    let above = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });

    let render = |rec: &EditRecord| {
        eng.render(
            rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
        let d = eng.debug_stats();
        (d.range_inputs, d.range_masks)
    };
    assert_eq!(render(&rec), (1, 2), "first render analyzes once");

    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(above)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            0.7f32,
        )
    });
    assert_eq!(render(&rec), (1, 2), "edit above");

    rec.edit(eng.registry(), |rec| {
        rec.find_mut(first_id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set(
                "range",
                RangeVal {
                    lo: 0.25,
                    hi: 0.75,
                    feather: 0.0,
                },
            )
    });
    assert_eq!(render(&rec), (1, 3), "one layer changed");

    rec.edit(eng.registry(), |rec| {
        rec.find_mask_stack_mut(id).unwrap().mask.layers[0].density = 0.5
    });
    rec.edit(eng.registry(), |rec| {
        rec.find_mask_stack_mut(id).unwrap().mask.layers[0].invert = true
    });
    assert_eq!(render(&rec), (1, 3), "density/invert");
}

fn color_layer(eng: &Engine, rec: &mut EditRecord, color: [f32; 3]) -> MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.color", |p| {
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
    let (pw, ph, preview) = mask(eng, rec, id, RenderRequest::full(RenderScale::new(0.5)));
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
        ("unaligned", unaligned_record as fn(&Engine, &str) -> Photo),
        ("diagonal", diagonal_record),
        ("noisy", noisy_record),
    ] {
        let eng = engine();
        let mut rec = build(&eng, name);
        let l = range_layer(&eng, &mut rec, 0.3, 0.7);
        let id = push_range(&eng, &mut rec, vec![l]);
        let (mean, flips, pw, ph, _, export) = agreement(&eng, &rec, id);
        assert!(mean < 3e-2, "{name}: mean abs error {mean}");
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
    let color_id = l.source.id();
    let id = push_range(&eng, &mut rec, vec![l]);
    let pick = sample_working(
        &eng,
        &rec,
        common::Stage::Before(id),
        prism_core::Pt::new(0.1, 0.5),
    )
    .unwrap();
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(color_id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("color", [pick[0], pick[1], pick[2]])
    });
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
            let (_, _, m) = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(scale)));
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
        let (_, _, m) = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(scale)));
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
        let feather = inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
            p.set("radius", 9.0f32)
        });
        rec.edit(eng.registry(), |rec| {
            rec.find_mask_stack_mut(id)
                .unwrap()
                .mask
                .modifiers
                .push(feather)
        });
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
fn a_range_input_tiled_under_a_halo_tool_equals_the_single_tile_one() {
    let build = |tile: Option<u32>| {
        let eng = engine_whose_renders_repeat_bit_for_bit();
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = noisy_record(&eng, "halo-range-input");
        push(&eng, &mut rec, "bitmvk.sharpen", |p| {
            p.set("amount", 300.0f32);
            p.set("radius", 3.0f32);
        });
        let l = range_layer(&eng, &mut rec, 0.2, 0.4);
        let id = push_range(&eng, &mut rec, vec![l]);
        mask(&eng, &rec, id, FULL)
    };
    let (w, h, whole) = build(None);
    let (tw, th, tiled) = build(Some(512));
    assert_eq!((w, h), (tw, th));
    let differing = whole.iter().zip(&tiled).filter(|(a, b)| a != b).count();
    assert_eq!(
        differing, 0,
        "pixels where the range input stitched from tiles differs from the single-tile one"
    );
}

#[test]
fn nested_mask_prefix_includes_outer_entries_before_it() {
    let eng = engine();
    let mut rec = step_record(&eng, "nested-range");
    let bright = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let inner_layer = range_layer(&eng, &mut rec, 0.3, 0.7);
    let inner = masked(&mut rec, "inner", vec![inner_layer], vec![]);
    let inner_id = inner.id();
    let outer = masked(
        &mut rec,
        "outer",
        vec![],
        vec![StackEntry::Tool(bright), StackEntry::Masked(inner)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(outer))
    });
    let m = mask(&eng, &rec, inner_id, FULL).2;
    assert!(
        m[(100 * W + 100) as usize] > 0.9,
        "the left side is 0.05 linear (0.25 encoded) before the +2 EV entry, 0.2 (0.48) after it, \
         so the range selects it"
    );
    let mut plain = rec.clone();
    plain.edit(eng.registry(), |plain| plain.set_stack(Vec::new()));
    let l = range_layer(&eng, &mut plain, 0.3, 0.7);
    let inner = masked(&mut plain, "inner", vec![l], vec![]);
    let plain_id = inner.id();
    plain.edit(eng.registry(), |plain| {
        plain.push(prism_core::Place::Stack, StackEntry::Masked(inner))
    });
    let m2 = mask(&eng, &plain, plain_id, FULL).2;
    assert!(m2[(100 * W + 100) as usize] < 0.1);
}

#[test]
fn editing_below_invalidates_the_analysis_and_changes_the_mask() {
    let eng = engine();
    let mut rec = step_record(&eng, "below");
    let below = push(&eng, &mut rec, "bitmvk.tone", |_| {});
    let l = range_layer(&eng, &mut rec, 0.6, 0.75);
    let id = push_range(&eng, &mut rec, vec![l]);
    let before = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(0.5))).2;
    assert!(before.iter().any(|v| *v > 0.9), "bright side selected");
    assert_eq!(eng.debug_stats().range_inputs, 1);

    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(below)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            1.0f32,
        )
    });
    let after = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(0.5))).2;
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
    const BW: u32 = 3600;
    const BH: u32 = 2700;
    let eng = engine();
    let halves = |x: u32, _| if x < BW / 2 { 0.05 } else { 0.4 };
    let mut rec = add_photo(
        &eng,
        mosaic_source(
            "binned-range",
            Size::new(BW, BH),
            prism_core::io::Cfa::bayer("RGGB"),
            halves,
        ),
    );
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let (w, h, preview) = mask(
        &eng,
        &rec,
        id,
        RenderRequest::full(RenderScale::SOURCE).binned(),
    );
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

fn bitmap_layer(
    eng: &Engine,
    rec: &mut EditRecord,
    stride: u8,
) -> (MaskLayer, prism_core::tool::Blob) {
    const SIDE: u32 = 64;
    let bitmap = prism_core::tool::Blob {
        width: SIDE,
        height: SIDE,
        channels: 1,
        data: prism_core::tool::BlobData::U8(
            (0..SIDE * SIDE)
                .map(|i| (i as u8).wrapping_mul(stride))
                .collect(),
        ),
    };
    let src = inst(eng, rec, prism_core::registry::BITMAP_MASK, |p| {
        p.set(
            "bitmap",
            prism_core::ParamValue::Blob(Some(bitmap.content_ref())),
        )
    });
    (layer(src, Combine::Add), bitmap)
}

#[test]
fn within_one_render_nothing_is_built_twice_however_small_the_budget() {
    let eng = engine();
    eng.set_cache_budget(1 << 10);
    eng.set_max_tile(256);
    let mut rec = step_record(&eng, "held-for-the-render");
    let ranges = vec![
        range_layer(&eng, &mut rec, 0.0, 0.3),
        range_layer(&eng, &mut rec, 0.3, 0.7),
        range_layer(&eng, &mut rec, 0.7, 1.0),
    ];
    push_range(&eng, &mut rec, ranges);
    let (bitmaps, pixels): (Vec<_>, Vec<_>) = [
        bitmap_layer(&eng, &mut rec, 3),
        bitmap_layer(&eng, &mut rec, 7),
    ]
    .into_iter()
    .unzip();
    push_range(&eng, &mut rec, bitmaps);
    rec.edit(eng.registry(), |rec| {
        pixels.into_iter().for_each(|b| drop(rec.put_blob(b)))
    });
    let (_, stats) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::new(0.5)),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(stats.tiles > 1, "the render spans several tiles: {stats:?}");
    let d = eng.debug_stats();
    assert_eq!(
        (d.range_inputs, d.range_masks, d.blob_uploads),
        (1, 3, 2),
        "one range input, three range masks and two blobs, each built once: {d:?}"
    );
    assert!(
        d.upload_bytes <= d.upload_share,
        "tile uploads are not pinned for the render, so the uploads share holds: {d:?}"
    );
}

#[test]
fn at_the_phone_budget_a_drag_above_three_range_layers_rebuilds_no_range_mask_or_input() {
    const RANGE_ANALYSIS_LONG_EDGE: u32 = 2048;
    assert!(
        W.max(H) > RANGE_ANALYSIS_LONG_EDGE,
        "the source is analysed at the full analysis long edge"
    );
    let eng = engine();
    eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    let mut rec = step_record(&eng, "phone-drag");
    let ranges = vec![
        range_layer(&eng, &mut rec, 0.0, 0.3),
        range_layer(&eng, &mut rec, 0.3, 0.7),
        range_layer(&eng, &mut rec, 0.7, 1.0),
    ];
    push_range(&eng, &mut rec, ranges);
    let above = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });
    let preview = Render::preview(
        RenderRequest::full(RenderScale::new(0.5)),
        prism_core::render::NEVER_STALE,
    );
    eng.render(&rec, &preview, Encoded).unwrap();
    let before = eng.debug_stats();
    assert_eq!((before.range_inputs, before.range_masks), (1, 3));
    for exposure in [0.3f32, 0.4, 0.5] {
        rec.edit(eng.registry(), |rec| {
            set_field(
                &mut rec
                    .find_mut(above)
                    .unwrap()
                    .params_checked_on_drop(eng.registry()),
                "tone",
                "exposure",
                exposure,
            )
        });
        eng.render(&rec, &preview, Encoded).unwrap();
    }
    let after = eng.debug_stats();
    assert_eq!(
        (after.range_inputs, after.range_masks),
        (1, 3),
        "drag steps above the mask reuse every range input and mask"
    );
}

#[test]
fn a_drag_below_two_range_masks_shows_what_a_cold_render_shows() {
    let (warm, cold) = (
        engine_whose_renders_repeat_bit_for_bit(),
        engine_whose_renders_repeat_bit_for_bit(),
    );
    for eng in [&warm, &cold] {
        eng.set_cache_budget(prism_core::engine::PHONE_CACHE_TOTAL);
    }
    let mut rec = noisy_record(&warm, "dragged-below");
    let _the_same_photo = noisy_record(&cold, "dragged-below");
    let below = push(&warm, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "clarity", 40.0f32)
    });
    let dragged = push(&warm, &mut rec, "bitmvk.tone", |_| {});
    let above = push(&warm, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "texture", 30.0f32)
    });
    for (lo, hi) in [(0.3, 0.6), (0.5, 0.9)] {
        let range = range_layer(&warm, &mut rec, lo, hi);
        push_range(&warm, &mut rec, vec![range]);
    }

    let fit = RenderRequest::full(RenderScale::new(0.4));
    let zoomed = RenderRequest::full(RenderScale::SOURCE)
        .region(prism_core::Region::new(900, 300, 512, 384));
    let edits: [(InstanceId, &str, &str, f32); 9] = [
        (dragged, "tone", "exposure", 0.2),
        (dragged, "tone", "exposure", 0.5),
        (dragged, "tone", "shadows", 20.0),
        (dragged, "tone", "shadows", 35.0),
        (dragged, "tone", "shadows", 0.0),
        (below, "presence", "clarity", 10.0),
        (dragged, "tone", "exposure", 0.7),
        (above, "presence", "texture", 60.0),
        (dragged, "tone", "exposure", 0.4),
    ];
    for (view, req) in [("fit", fit), ("zoomed", zoomed)] {
        warm.clear_caches();
        for (id, group, key, value) in edits {
            rec.edit(warm.registry(), |rec| {
                let inst = rec.find_mut(id).unwrap();
                let mut params = inst.params_checked_on_drop(warm.registry());
                set_field(&mut params, group, key, value)
            });
            let never_stale = prism_core::render::NEVER_STALE;
            let live = Render::live_preview(req, dragged, never_stale);
            let (shown, _) = warm.render(&rec, &live, Encoded).unwrap();
            cold.clear_caches();
            let (expected, _) = cold
                .render(&rec, &Render::preview(req, never_stale), Encoded)
                .unwrap();
            assert!(
                shown.data == expected.data,
                "{view}, {key} {value}: differs by {}",
                max_diff(&shown, &expected)
            );
        }
    }
}

#[test]
fn full_resolution_keys_are_counted_cached_and_skip_the_analysis_mask() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = step_record(&eng, "full-resolution-cache");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    let mask = |rec: &EditRecord| mask(&eng, rec, id, FULL).2;
    let a = mask(&rec);
    let d = eng.debug_stats();
    assert_eq!(d.range_full_resolution_keys, 1, "{d:?}");
    assert_eq!((d.range_inputs, d.range_masks), (1, 0));
    let b = mask(&rec);
    let d = eng.debug_stats();
    assert_eq!(
        d.range_full_resolution_keys, 1,
        "full resolution key reused"
    );
    assert_eq!((d.range_inputs, d.range_masks), (1, 0));
    assert_eq!(a, b);
}

#[test]
fn exports_do_not_fill_the_range_caches() {
    let eng = engine();
    let mut rec = record_with(&eng, "export-cache", Size::new(512, 384), |_, _| [0.25; 3]);
    let l = range_layer(&eng, &mut rec, 0.0, 1.0);
    push_range(&eng, &mut rec, vec![l]);
    for expected in [1, 2] {
        eng.render(&rec, &Render::final_render(FULL), Rgb8).unwrap();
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
    let ms = rec.find_mask_stack(id).unwrap();
    assert_eq!(ms.mask.layers[0].source.tool().0, BITMAP_MASK);
    let after = mask(&eng, &rec, id, FULL).2;
    let d = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < U8_STEP, "frozen mask differs by {d}");
}

#[test]
fn freeze_mask_ignores_geometry_above_the_stack() {
    use prism_core::geom::{Pt, Rect};
    let eng = engine();
    eng.set_max_tile(512);
    let mut rec = diagonal_record(&eng, "freeze-crop");
    let l = range_layer(&eng, &mut rec, 0.3, 0.7);
    let id = push_range(&eng, &mut rec, vec![l]);
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        let r = Rect::new(Pt::new(0.3, 0.1), Pt::new(0.8, 0.6));
        set_field(p, "crop", "rect", r);
    });
    let (w, h, before) = mask(&eng, &rec, id, FULL);
    assert!(w < W && h < H, "cropped");
    eng.freeze_mask(&mut rec, id).unwrap();
    let ms = rec.find_mask_stack(id).unwrap();
    let bitmap = ms.mask.layers[0].source.params().clone();
    let Some(prism_core::ParamValue::Blob(Some(r))) = bitmap.at(param_path!("bitmap")) else {
        panic!("no bitmap");
    };
    let blob = rec.blobs().get(r).unwrap();
    assert_eq!((blob.width, blob.height), (W, H), "whole input frame");
    let (_, _, after) = mask(&eng, &rec, id, FULL);
    let d = before
        .iter()
        .zip(&after)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-3 + U8_STEP, "frozen mask differs by {d}");
}

const LUMINANCE_SLIDER_TOP: f32 = 2.218_784;
const SKY: f32 = 0.5;
const TWIG_LUMINANCES: [f32; 3] = [0.02, 0.06, 0.12];
const TWIG_WIDTH_PX: u32 = 3;
const TWIG_SPACING_PX: u32 = 256;
const TWIG_W: u32 = 4096;
const TWIG_H: u32 = 512;

fn twig_at(x: u32) -> Option<f32> {
    let slot = x / TWIG_SPACING_PX;
    let within = x % TWIG_SPACING_PX;
    (slot >= 1 && within < TWIG_WIDTH_PX)
        .then(|| TWIG_LUMINANCES[(slot as usize - 1) % TWIG_LUMINANCES.len()])
}

fn twigs_on_a_sky(eng: &Engine, name: &str) -> Photo {
    record_with(eng, name, Size::new(TWIG_W, TWIG_H), |x, y| {
        let grain = 0.02 * (x as f32 * 0.91).sin() * (y as f32 * 0.57).cos();
        let v = twig_at(x).unwrap_or(SKY * (1.0 + grain));
        [v; 3]
    })
}

fn luminance_layer(
    eng: &Engine,
    rec: &mut EditRecord,
    lo: f32,
    hi: f32,
    feather: f32,
) -> MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.luminance", |p| {
        p.set("range", RangeVal { lo, hi, feather })
    });
    layer(src, Combine::Add)
}

#[test]
fn thin_dark_twigs_stay_out_of_a_sky_mask_at_twice_the_analysis_size() {
    let render = |tile: Option<u32>| {
        let eng = engine();
        if let Some(t) = tile {
            eng.set_max_tile(t);
        }
        let mut rec = twigs_on_a_sky(&eng, "twigs");
        let l = luminance_layer(&eng, &mut rec, 0.65, LUMINANCE_SLIDER_TOP, 0.05);
        let id = push_range(&eng, &mut rec, vec![l]);
        mask(&eng, &rec, id, FULL)
    };
    let (w, h, m) = render(None);
    assert_eq!((w, h), (TWIG_W, TWIG_H));
    let mut worst_twig = 0.0f32;
    let mut weakest_sky = 1.0f32;
    for y in 0..h {
        for x in TWIG_SPACING_PX..w {
            let v = m[(y * w + x) as usize];
            match twig_at(x) {
                Some(_) => worst_twig = worst_twig.max(v),
                None if x % TWIG_SPACING_PX > TWIG_SPACING_PX / 4 => {
                    weakest_sky = weakest_sky.min(v)
                }
                None => {}
            }
        }
    }
    assert!(
        worst_twig < 0.05,
        "the sky mask bleeds {worst_twig} onto a twig"
    );
    assert!(
        weakest_sky > 0.95,
        "open sky is selected only {weakest_sky}"
    );
    let (_, _, tiled) = render(Some(512));
    let d = m
        .iter()
        .zip(&tiled)
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(d < 1e-6, "tiled differs from untiled by {d}");
}

const HIGHLIGHT_COLUMNS: [f32; 4] = [0.5, 2.0, 8.0, 100.0];

fn highlight_columns(eng: &Engine, name: &str) -> Photo {
    let w = 1024;
    record_with(eng, name, Size::new(w, 256), move |x, _| {
        [HIGHLIGHT_COLUMNS[(x * HIGHLIGHT_COLUMNS.len() as u32 / w) as usize]; 3]
    })
}

fn column_centres(w: u32, m: &[f32]) -> Vec<f32> {
    let n = HIGHLIGHT_COLUMNS.len() as u32;
    (0..n)
        .map(|c| m[(128 * w + (2 * c + 1) * w / (2 * n)) as usize])
        .collect()
}

#[test]
fn a_luminance_range_above_white_tells_two_stops_from_eight() {
    let eng = engine();
    let mut rec = highlight_columns(&eng, "highlights");
    let index_of_8 = 1.0 + 0.304_696 * 3.0;
    let l = luminance_layer(&eng, &mut rec, index_of_8 - 0.1, index_of_8 + 0.1, 0.05);
    let id = push_range(&eng, &mut rec, vec![l]);
    let (w, _, m) = mask(&eng, &rec, id, FULL);
    let at = column_centres(w, &m);
    assert!(at[2] > 0.99, "Y = 8 is selected: {at:?}");
    for (c, v) in at.iter().enumerate().filter(|(c, _)| *c != 2) {
        assert!(*v < 0.01, "Y = {} stays out: {at:?}", HIGHLIGHT_COLUMNS[c]);
    }
}

#[test]
fn a_range_reaching_the_top_of_the_slider_selects_every_brighter_highlight() {
    let eng = engine();
    let mut rec = highlight_columns(&eng, "open-top");
    let l = luminance_layer(&eng, &mut rec, 1.2, LUMINANCE_SLIDER_TOP, 0.05);
    let id = push_range(&eng, &mut rec, vec![l]);
    let (w, _, m) = mask(&eng, &rec, id, FULL);
    let at = column_centres(w, &m);
    assert!(at[0] < 0.01, "Y = 0.5 stays out: {at:?}");
    assert!(
        at[1..].iter().all(|v| *v > 0.99),
        "2, 8 and 100 are in: {at:?}"
    );
    let top = eng
        .registry()
        .tool(&prism_core::ToolId("bitmvk.mask.luminance".into()))
        .and_then(|t| t.params.kind_at(param_path!("range")).cloned());
    assert!(
        matches!(top, Some(prism_core::ParamKind::Range { max, .. }) if max == LUMINANCE_SLIDER_TOP),
        "the slider top is where the shader's index stops: {top:?}"
    );
}

const SKIN: [f32; 3] = [0.45, 0.3, 0.22];
const SKY_BLUE: [f32; 3] = [0.1, 0.2, 0.5];
const STOPS_AROUND_THE_PICK: [f32; 5] = [-2.0, -1.0, 0.0, 1.0, 2.0];

#[test]
fn a_picked_color_stays_selected_two_stops_either_side_and_leaves_other_hues() {
    let eng = engine();
    let columns = STOPS_AROUND_THE_PICK.len() as u32 + 1;
    let w = 1200;
    let mut rec = record_with(&eng, "exposures", Size::new(w, 200), move |x, _| {
        let c = (x * columns / w) as usize;
        match STOPS_AROUND_THE_PICK.get(c) {
            Some(stops) => SKIN.map(|v| v * stops.exp2()),
            None => SKY_BLUE,
        }
    });
    let l = color_layer(&eng, &mut rec, SKIN);
    let id = push_range(&eng, &mut rec, vec![l]);
    let (w, _, m) = mask(&eng, &rec, id, FULL);
    let at: Vec<f32> = (0..columns)
        .map(|c| m[(100 * w + (2 * c + 1) * w / (2 * columns)) as usize])
        .collect();
    for (i, stops) in STOPS_AROUND_THE_PICK.iter().enumerate() {
        assert!(at[i] > 0.9, "skin at {stops:+} EV is selected: {at:?}");
    }
    assert!(
        at[columns as usize - 1] < 0.05,
        "blue sky stays out: {at:?}"
    );
}

#[test]
fn the_feather_of_a_color_range_softens_its_border_from_hard_to_wide() {
    let eng = engine();
    let w = 180;
    let sweep = move |x: u32, _| wide_from_oklch([0.6, 0.09, x as f32 * 2.0]);
    let partly_covered = |feather: f32| {
        let mut rec = wide_gamut_record(&eng, "sweep", Size::new(w, 8), sweep);
        let color_range = inst(&eng, &mut rec, "bitmvk.mask.color", |p| {
            p.set("color", sweep(90, 0));
            p.set("feather", feather);
        });
        let id = push_range(&eng, &mut rec, vec![layer(color_range, Combine::Add)]);
        let (_, _, covered) = mask(&eng, &rec, id, FULL);
        let row = &covered[..w as usize];
        assert!(row[90] > 0.99, "the color itself is covered");
        row.iter().filter(|c| (0.01..0.99).contains(*c)).count()
    };
    let [hard, half, whole] = [0.0, 50.0, 100.0].map(partly_covered);
    assert!(
        hard <= 2 && hard < half && half < whole,
        "{hard} {half} {whole}"
    );
}
