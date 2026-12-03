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
const FULL: RenderRequest = RenderRequest {
    roi: None,
    scale: 1.0,
    proxy_scale: None,
    binned: false,
};

fn step_record(eng: &Engine, name: &str) -> EditRecord {
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, _)| {
            // 0.05 encodes to ~0.25, 0.4 to ~0.66: a hard cut through the mask's range.
            let v = if x < EDGE { 0.05 } else { 0.4 };
            [v, v * 0.9, v * 0.8, 1.0]
        })
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(data),
    ))
    .unwrap()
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
    let exp = inst(eng, rec, "builtin.basic", |p| {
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
    assert!(d < 1e-4, "frozen mask differs by {d}");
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
    let above = push(&eng, &mut rec, "builtin.basic", |p| {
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
