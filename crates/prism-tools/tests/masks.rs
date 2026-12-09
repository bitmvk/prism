//! Masks: `Engine::render_mask`, layer semantics, the incremental brush, the feather
//! modifier, on-canvas handles and the range masks' eyedropper.

mod common;
use common::*;
use prism_core::edit::{EditRecord, Instance, InstanceId, MaskLayer, SourceId, StackEntry};
use prism_core::engine::{EngineError, ProbePoint, RenderStats};
use prism_core::geom::rotate;
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::params::{Stroke, StrokePoint};
use prism_core::tool::{Handle, HandleShape};
use prism_core::{
    BitDepth, ColorSpace, Combine, Engine, OutputTarget, ParamValue, Params, Primaries, Pt, Rect,
    RenderRequest, Size, ToolId,
};

const FULL: RenderRequest = RenderRequest {
    roi: None,
    scale: 1.0,
    proxy_scale: None,
    binned: false,
};

/// Uniform gray `v`, rendered to linear float output so pixel values stay proportional.
fn gray(eng: &Engine, name: &str, size: Size, v: f32) -> EditRecord {
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(format!("{name}{v}").as_bytes()),
            size,
            Primaries::REC709,
            SourcePixels::Rgb(vec![[v, v, v, 1.0]; (size.w * size.h) as usize]),
        ))
        .unwrap();
    rec.output = OutputTarget {
        space: ColorSpace::builtin("linear-srgb").unwrap(),
        bit_depth: BitDepth::F16,
        dither: false,
        peak_nits: None,
    };
    rec
}

fn exposure(eng: &Engine, rec: &mut EditRecord) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    }))
}

/// Pushes a mask stack with one-stop exposure in it and returns its id.
fn push_masked(eng: &Engine, rec: &mut EditRecord, layers: Vec<MaskLayer>) -> InstanceId {
    let exp = exposure(eng, rec);
    let ms = masked(rec, "m", layers, vec![exp]);
    let id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));
    id
}

fn mask(eng: &Engine, rec: &EditRecord, id: InstanceId, req: RenderRequest) -> Vec<f32> {
    mask_stats(eng, rec, id, req).0
}

fn mask_stats(
    eng: &Engine,
    rec: &EditRecord,
    id: InstanceId,
    req: RenderRequest,
) -> (Vec<f32>, RenderStats) {
    let (size, data, stats) = eng
        .render_mask(rec, id, req)
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(size, eng.render_size(rec, req).unwrap());
    assert_eq!(data.len(), (size.w * size.h) as usize);
    (data, stats)
}

fn diff(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    a.iter()
        .zip(b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

/// An off-center soft ellipse, so a flipped or shifted mask cannot match by symmetry.
fn ellipse(eng: &Engine, rec: &mut EditRecord) -> MaskLayer {
    let src = inst(eng, rec, "builtin.mask.radial", |p| {
        p.set("center", Pt::new(0.36, 0.3));
        p.set("radius_x", 0.3f32);
        p.set("radius_y", 0.17f32);
        p.set("angle", 25.0f32);
        p.set("feather", 70.0f32);
    });
    layer(src, Combine::Add)
}

fn stack_mut(rec: &mut EditRecord, id: InstanceId) -> &mut prism_core::MaskStack {
    rec.find_mask_stack_mut(id).unwrap()
}

// ── render_mask ─────────────────────────────────────────────────────

fn tilt(p: &mut Params) {
    set_field(p, "geometry", "rotate", 9.0f32);
    set_field(p, "geometry", "vertical", 30.0f32);
    // Zoomed out: parts of the output have no input and are filled white.
    set_field(p, "geometry", "scale", 70.0f32);
}

fn crop(p: &mut Params) {
    set_field(p, "crop", "aspect", 1usize);
    let rect = Rect::new(Pt::new(0.1, 0.05), Pt::new(0.8, 0.6));
    set_field(p, "crop", "rect", rect);
}

#[test]
fn render_mask_lies_where_the_render_shows_the_mask() {
    type Setup = fn(&mut Params);
    let geometries: [(&str, &[Setup]); 5] = [
        ("none", &[]),
        ("crop", &[crop]),
        (
            "turn",
            &[|p| {
                set_field(p, "crop", "rotate90", 1usize);
                set_field(p, "crop", "flip_h", true);
            }],
        ),
        ("tilt", &[tilt]),
        ("tilt then crop", &[tilt, crop]),
    ];
    let roi = Rect::new(Pt::new(0.13, 0.09), Pt::new(0.49, 0.41));
    for (name, tools) in geometries {
        for (roi, scale) in [(None, 1.0), (None, 0.5), (Some(roi), 1.0), (Some(roi), 0.5)] {
            let eng = engine();
            let mut rec = gray(&eng, "align", Size::new(256, 192), 0.25);
            let l = ellipse(&eng, &mut rec);
            let id = push_masked(&eng, &mut rec, vec![l]);
            for t in tools {
                push(&eng, &mut rec, "builtin.geometry", t);
            }
            let req = RenderRequest { roi, scale, ..FULL };
            let what = format!("{name}, roi {}, scale {scale}", roi.is_some());
            for invert in [false, true] {
                stack_mut(&mut rec, id).mask.invert = invert;
                let before = rec.clone();
                let m = mask(&eng, &rec, id, req);
                assert_eq!(rec, before);
                let shown = eng.render_pixels(&rec, req).unwrap().0;
                let mut uncovered = 0;
                for (i, p) in shown.data.iter().enumerate() {
                    // Masked gray reaches 0.5, bicubic overshoot included; the fill is 1.
                    if p[0] > 0.9 {
                        uncovered += 1;
                        assert_eq!(m[i], 0.0, "{what}: uncovered px {i}");
                        continue;
                    }
                    let want = (p[0] - 0.25) / 0.25;
                    assert!(
                        (m[i] - want).abs() < 4e-3,
                        "{what}, invert {invert}: px {i}: mask {} but the render shows {want}",
                        m[i]
                    );
                }
                if name == "tilt" && roi.is_none() {
                    assert!(uncovered > 100, "{what}: nothing uncovered");
                }
            }
        }
    }
}

#[test]
fn render_mask_ignores_enabled_entries_and_opacity() {
    let eng = engine();
    let mut rec = gray(&eng, "off", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    let feather = inst(&eng, &mut rec, "builtin.mask.feather", |p| {
        p.set("radius", 12.0f32)
    });
    stack_mut(&mut rec, id).mask.modifiers.push(feather);
    push(&eng, &mut rec, "builtin.geometry", tilt);
    let fresh = engine_with(&rec);
    let roi = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.5));
    for req in [
        FULL,
        RenderRequest {
            roi: Some(roi),
            ..FULL
        },
    ] {
        let want = mask(&eng, &rec, id, req);
        assert!(want.iter().any(|v| *v > 0.5));
        let same = |what: &str, f: &dyn Fn(&mut prism_core::MaskStack)| {
            let mut r = rec.clone();
            f(stack_mut(&mut r, id));
            fresh.clear_caches();
            for eng in [&eng, &fresh] {
                let d = diff(&mask(eng, &r, id, req), &want);
                assert!(d < 1e-6, "{what}: differs by {d}");
            }
        };
        same("disabled", &|m| m.enabled = false);
        same("no entries", &|m| m.entries.clear());
        same("opacity", &|m| m.opacity = 0.2);
        same("no-op entries", &|m| {
            let StackEntry::Tool(t) = &mut m.entries[0] else {
                panic!()
            };
            t.enabled = false;
        });
    }
    let unknown = InstanceId(9999);
    assert!(matches!(
        eng.render_mask(&rec, unknown, FULL),
        Err(EngineError::UnknownInstance(i)) if i == unknown
    ));
}

/// A fresh engine holding the same source as `rec` (nothing cached).
fn engine_with(rec: &EditRecord) -> Engine {
    let eng = engine();
    let name = rec.source.id.0.clone();
    gray(&eng, &name, Size::new(256, 192), 0.25);
    eng
}

#[test]
fn nested_masks_render_their_own_mask_on_the_stack_input() {
    let eng = engine();
    let mut rec = gray(&eng, "nested", Size::new(256, 192), 0.25);
    // The inner mask is a luminance range: it selects what the outer stack's first entry
    // brightened, so it only matches when that entry ran (unmasked) before it.
    let range = |lo: f32, hi: f32| prism_core::params::RangeVal {
        lo,
        hi,
        feather: 0.01,
    };
    let bright = inst(&eng, &mut rec, "builtin.mask.luminance", |p| {
        p.set("range", range(0.7, 1.0))
    });
    let inner = {
        let exp = exposure(&eng, &mut rec);
        let disc = ellipse(&eng, &mut rec);
        masked(
            &mut rec,
            "inner",
            vec![disc, layer(bright, Combine::Intersect)],
            vec![exp],
        )
    };
    let inner_id = inner.id;
    let half = inst(&eng, &mut rec, "builtin.mask.linear", |p| {
        p.set("start", Pt::new(0.3, 0.3));
        p.set("end", Pt::new(0.5, 0.3));
    });
    let first = exposure(&eng, &mut rec);
    let outer = masked(
        &mut rec,
        "outer",
        vec![layer(half, Combine::Add)],
        vec![first, StackEntry::Masked(inner)],
    );
    let outer_id = outer.id;
    rec.stack.push(StackEntry::Masked(outer));
    push(&eng, &mut rec, "builtin.geometry", crop);

    let m = mask(&eng, &rec, inner_id, FULL);
    // 0.25 encodes to 0.54, 0.5 to 0.74: in range only after the first entry.
    let mut alone = rec.clone();
    let StackEntry::Masked(o) = &alone.stack[0] else {
        panic!()
    };
    let StackEntry::Masked(i) = &o.entries[1] else {
        panic!()
    };
    let mut i = i.clone();
    i.mask.layers.truncate(1);
    alone.stack[0] = StackEntry::Masked(i);
    let d = diff(&m, &mask(&eng, &alone, inner_id, FULL));
    assert!(d < 1e-6, "inner mask differs by {d}");
    assert!(m.iter().any(|v| *v > 0.5));

    // A disabled stack around it changes nothing, and the outer mask is its own.
    stack_mut(&mut rec, outer_id).enabled = false;
    assert!(diff(&m, &mask(&eng, &rec, inner_id, FULL)) < 1e-6);
    let o = mask(&eng, &rec, outer_id, FULL);
    assert!(
        o[0] > 0.99 && o[o.len() - 1] < 0.01,
        "{} {}",
        o[0],
        o[o.len() - 1]
    );
}

#[test]
fn render_mask_reuses_the_render_and_runs_nothing_above_but_geometry() {
    let eng = engine();
    let mut rec = gray(&eng, "reuse", Size::new(256, 192), 0.25);
    push(&eng, &mut rec, "builtin.sharpen", |p| {
        p.set("radius", 2.0f32)
    });
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    for tool in [
        "builtin.sharpen",
        "builtin.grain",
        "builtin.geometry",
        "builtin.sharpen",
    ] {
        push(&eng, &mut rec, tool, |p| match tool {
            "builtin.geometry" => tilt(p),
            "builtin.grain" => p.set("amount", 20.0f32),
            _ => p.set("radius", 3.0f32),
        });
    }
    for req in [RenderRequest::full(1.0), RenderRequest::full(0.5)] {
        eng.render_pixels(&rec, req).unwrap();
        let (m, s) = mask_stats(&eng, &rec, id, req);
        assert_eq!(s.cache_hits, 1, "{s:?}");
        assert_eq!(s.base_micros, 0, "{s:?}");
        // The layer is cached: combine, warp, finish.
        assert_eq!((s.dispatches, s.resamples), (3, 1), "{s:?}");
        // And a render after a mask call is the render of a fresh engine.
        let fresh = engine_with(&rec);
        let (a, _) = eng.render_pixels(&rec, req).unwrap();
        let (b, _) = fresh.render_pixels(&rec, req).unwrap();
        assert!(max_diff(&a, &b) < 1e-6);
        assert!(diff(&m, &mask(&fresh, &rec, id, req)) < 1e-6);
    }
}

#[test]
fn render_mask_tiles_equal_untiled() {
    let build = |eng: &Engine| {
        let mut rec = gray(eng, "tiles", Size::new(256, 192), 0.25);
        let l = ellipse(eng, &mut rec);
        let brush = inst(eng, &mut rec, "builtin.mask.brush", |p| {
            p.set(
                "strokes",
                vec![wave(0, false), wave(1, false), wave(2, true)],
            )
        });
        let id = push_masked(eng, &mut rec, vec![l, layer(brush, Combine::Subtract)]);
        let feather = inst(eng, &mut rec, "builtin.mask.feather", |p| {
            p.set("radius", 5.0f32)
        });
        stack_mut(&mut rec, id).mask.modifiers.push(feather);
        push(eng, &mut rec, "builtin.geometry", crop);
        (rec, id)
    };
    let eng = engine();
    let (rec, id) = build(&eng);
    let (whole, s) = mask_stats(&eng, &rec, id, FULL);
    assert_eq!(s.tiles, 1);
    let eng = engine();
    eng.set_max_tile(128);
    let (rec, id) = build(&eng);
    let (tiled, s) = mask_stats(&eng, &rec, id, FULL);
    assert!(s.tiles > 1);
    assert!(diff(&whole, &tiled) < 1e-6);
}

// ── layers ──────────────────────────────────────────────────────────

/// Constant masks: a gray range selects all (or none) of a flat image, density scales it.
fn all(eng: &Engine, rec: &mut EditRecord, combine: Combine, density: f32) -> MaskLayer {
    let src = inst(eng, rec, "builtin.mask.luminance", |p| {
        p.set(
            "range",
            prism_core::params::RangeVal {
                lo: 0.0,
                hi: 1.0,
                feather: 0.0,
            },
        )
    });
    MaskLayer {
        density,
        ..layer(src, combine)
    }
}

#[test]
fn the_first_layer_combines_with_an_empty_mask() {
    let eng = engine();
    let mut rec = gray(&eng, "first", Size::new(W, H), 0.25);
    for (combine, density, invert, want) in [
        (Combine::Add, 1.0, false, 1.0),
        (Combine::Add, 0.4, false, 0.4),
        (Combine::Add, 1.0, true, 0.0),
        (Combine::Add, 0.4, true, 0.0),
        (Combine::Subtract, 1.0, false, 0.0),
        (Combine::Subtract, 0.4, false, 0.0),
        (Combine::Subtract, 1.0, true, 0.0),
        (Combine::Subtract, 0.4, true, 0.0),
        (Combine::Intersect, 1.0, false, 0.0),
        (Combine::Intersect, 0.4, false, 0.0),
        (Combine::Intersect, 1.0, true, 0.0),
        (Combine::Intersect, 0.4, true, 0.0),
    ] {
        let mut l = all(&eng, &mut rec, combine, density);
        l.invert = invert;
        rec.stack.clear();
        let id = push_masked(&eng, &mut rec, vec![l]);
        let what = format!("{combine:?}, density {density}, invert {invert}");
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
        // The whole-mask invert comes last.
        stack_mut(&mut rec, id).mask.invert = true;
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - 1.0 + want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
        // A disabled layer before it does not make it a later one.
        stack_mut(&mut rec, id).mask.invert = false;
        let mut off = all(&eng, &mut rec, Combine::Add, 1.0);
        off.source.enabled = false;
        stack_mut(&mut rec, id).mask.layers.insert(0, off);
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
    }
    // No layers at all: empty, so the whole-mask invert selects everything.
    rec.stack.clear();
    let id = push_masked(&eng, &mut rec, vec![]);
    assert!(mask(&eng, &rec, id, FULL).iter().all(|v| *v == 0.0));
    stack_mut(&mut rec, id).mask.invert = true;
    assert!(mask(&eng, &rec, id, FULL).iter().all(|v| *v == 1.0));
}

#[test]
fn layer_invert_comes_before_density_and_combine() {
    let eng = engine();
    let mut rec = gray(&eng, "invert", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l.clone()]);
    let m = mask(&eng, &rec, id, FULL);
    let base = all(&eng, &mut rec, Combine::Add, 0.8);
    for combine in [Combine::Add, Combine::Subtract, Combine::Intersect] {
        for invert in [false, true] {
            let second = MaskLayer {
                combine,
                density: 0.5,
                invert,
                ..l.clone()
            };
            stack_mut(&mut rec, id).mask.layers = vec![base.clone(), second];
            let want: Vec<f32> = m
                .iter()
                .map(|s| {
                    let b = 0.5 * if invert { 1.0 - s } else { *s };
                    match combine {
                        Combine::Add => b.max(0.8),
                        Combine::Subtract => 0.8 * (1.0 - b),
                        Combine::Intersect => 0.8 * b,
                    }
                })
                .collect();
            let d = diff(&mask(&eng, &rec, id, FULL), &want);
            assert!(d < 1e-6, "{combine:?}, invert {invert}: differs by {d}");
        }
    }
}

#[test]
fn a_layer_saved_before_invert_loads_unchanged() {
    let eng = engine();
    let mut rec = gray(&eng, "old", Size::new(W, H), 0.25);
    let l = ellipse(&eng, &mut rec);
    push_masked(&eng, &mut rec, vec![l]);
    let mut old = serde_json::to_value(&rec).unwrap();
    let layer = &mut old["stack"][0]["Masked"]["mask"]["layers"][0];
    assert_eq!(
        layer.as_object_mut().unwrap().remove("invert"),
        Some(serde_json::Value::Bool(false))
    );
    let loaded: EditRecord = serde_json::from_value(old).unwrap();
    assert_eq!(loaded, rec);
}

/// The tool API cleanup made Radial's `angle` a Float param (it was an Angle, saved as a
/// float all along) and Feather an `input = "mask"` filter (it was a `mask_modifier`). A mask
/// saved before, in its exact JSON form, still validates and renders the same.
#[test]
fn a_mask_saved_before_the_tool_api_cleanup_loads_and_renders_the_same() {
    let eng = engine();
    let mut rec = gray(&eng, "pre-cleanup", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    let feather = inst(&eng, &mut rec, "builtin.mask.feather", |p| {
        p.set("radius", 12.0f32)
    });
    stack_mut(&mut rec, id).mask.modifiers.push(feather);
    let old = r#"{"float":25.0}"#;
    let json = serde_json::to_string(&rec).unwrap();
    assert!(json.contains(&format!(r#""angle":{old}"#)), "{json}");
    let loaded: EditRecord = serde_json::from_str(&json).unwrap();
    assert!(eng.validate(&loaded).is_empty(), "{:?}", eng.validate(&loaded));
    let want = mask(&eng, &rec, id, FULL);
    assert!(want.iter().any(|v| *v > 0.5) && want.iter().any(|v| *v < 0.01));
    assert_eq!(mask(&eng, &loaded, id, FULL), want);
}

// ── brush ───────────────────────────────────────────────────────────

/// A zigzag stroke, different for every `i`.
fn wave(i: usize, erase: bool) -> Stroke {
    let y = 0.1 + 0.13 * i as f32;
    Stroke {
        points: (0..9)
            .map(|k| StrokePoint {
                at: Pt::new(
                    0.08 + 0.09 * k as f32 + 0.02 * i as f32,
                    y + if k % 2 == 0 { 0.0 } else { 0.09 },
                ),
                pressure: 1.0 - 0.07 * k as f32,
            })
            .collect(),
        radius: 0.05 - 0.004 * i as f32,
        hardness: 0.2 * i as f32,
        flow: 0.4 + 0.1 * i as f32,
        erase,
    }
}

/// The brush, dab by dab on the CPU.
fn fold(strokes: &[Stroke], pos: Pt) -> f32 {
    let mut c = 0.0f32;
    for d in prism_core::wgsl::stroke_dabs(strokes).as_chunks::<6>().0 {
        let t = pos.dist(Pt::new(d[0], d[1])) / d[2].max(1e-6);
        if t >= 1.0 {
            continue;
        }
        let s = ((t - d[3]) / (1.0 - d[3])).clamp(0.0, 1.0);
        let w = d[4].clamp(0.0, 1.0) * (1.0 - s * s * (3.0 - 2.0 * s));
        c = if d[5] > 0.5 {
            c * (1.0 - w)
        } else {
            c + (1.0 - c) * w
        };
    }
    c
}

fn brush_record(eng: &Engine) -> (EditRecord, InstanceId, InstanceId) {
    let mut rec = gray(eng, "brush", Size::new(256, 192), 0.25);
    push(eng, &mut rec, "builtin.geometry", crop);
    let brush = inst(eng, &mut rec, "builtin.mask.brush", |_| {});
    let brush_id = brush.id;
    let l = ellipse(eng, &mut rec);
    let id = push_masked(eng, &mut rec, vec![layer(brush, Combine::Add)]);
    // A second stack, so the brush is not the only cached layer.
    push_masked(eng, &mut rec, vec![l]);
    (rec, id, brush_id)
}

fn set_strokes(rec: &mut EditRecord, brush: InstanceId, s: &[Stroke]) {
    rec.find_mut(brush)
        .unwrap()
        .params
        .set("strokes", s.to_vec());
}

/// A brush layer saved by Brush v1 (`erase` and `hardness`, before `mode` and `feather`),
/// in its exact JSON form, opens as the v2 brush it upgrades to and masks the same.
#[test]
fn a_brush_saved_by_v1_opens_and_masks_the_same() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    set_strokes(&mut rec, brush, &[wave(0, false), wave(1, true), wave(2, false)]);
    let p = &mut rec.find_mut(brush).unwrap().params;
    p.set("mode", ParamValue::Enum(1));
    p.set("feather", 20.0f32);
    let mut old = serde_json::to_value(&rec).unwrap();
    let source = &mut old["stack"][1]["Masked"]["mask"]["layers"][0]["source"];
    assert_eq!(source["tool"], "builtin.mask.brush");
    source["tool_version"] = 1.into();
    let params = source["params"].as_object_mut().unwrap();
    assert_eq!(params.remove("mode"), Some(serde_json::json!({ "enum": 1 })));
    assert_eq!(params.remove("feather"), Some(serde_json::json!({ "float": 20.0 })));
    params.insert("erase".into(), serde_json::json!({ "bool": true }));
    params.insert("hardness".into(), serde_json::json!({ "float": 80.0 }));
    let mut loaded: EditRecord = serde_json::from_value(old).unwrap();
    eng.upgrade(&mut loaded);
    let upgraded = loaded.find(brush).unwrap();
    assert_eq!(upgraded.tool_version, 2);
    assert_eq!(upgraded.params, rec.find(brush).unwrap().params);
    assert_eq!(mask(&eng, &loaded, id, FULL), mask(&eng, &rec, id, FULL));
}

#[test]
fn incremental_brush_equals_a_full_rebuild() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    let fresh = engine_with(&rec);
    let check = |rec: &EditRecord, req: RenderRequest, what: &str| -> RenderStats {
        let (m, s) = mask_stats(&eng, rec, id, req);
        fresh.clear_caches();
        let d = diff(&m, &mask(&fresh, rec, id, req));
        assert!(d < 1e-6, "{what}: cached differs from rebuilt by {d}");
        if req == FULL {
            let Some(ParamValue::Strokes(strokes)) =
                rec.find(brush).unwrap().params.value("strokes")
            else {
                panic!()
            };
            let w = eng.render_size(rec, req).unwrap().w as usize;
            for (i, v) in m.iter().enumerate().step_by(7) {
                let pos = [i % w, i / w].map(|v| (v as f32 + 0.5) / 256.0);
                let want = fold(strokes, Pt::new(pos[0], pos[1]));
                assert!((v - want).abs() < 1e-4, "{what}: px {i}: {v} vs {want}");
            }
        }
        let (a, _) = eng.render_pixels(rec, req).unwrap();
        let (b, _) = fresh.render_pixels(rec, req).unwrap();
        assert!(max_diff(&a, &b) < 1e-6, "{what}: the render differs");
        s
    };
    // Combine and finish; the rest are dab chunks.
    let dabs = |s: RenderStats| s.dispatches - 2;

    // Caches what runs below the mask, so the counts are the mask's alone.
    check(&rec, FULL, "no strokes yet");
    let mut strokes = vec![wave(0, false), wave(1, false), wave(2, false)];
    set_strokes(&mut rec, brush, &strokes);
    let cold = dabs(check(&rec, FULL, "first strokes"));
    assert!(cold >= 3, "{cold}");
    assert_eq!(dabs(check(&rec, FULL, "unchanged")), 0);

    // A whole stroke, then the same stroke growing (its dabs so far are kept).
    let last = wave(3, false);
    strokes.push(Stroke {
        points: last.points[..4].to_vec(),
        ..last.clone()
    });
    set_strokes(&mut rec, brush, &strokes);
    assert!((1..=2).contains(&dabs(check(&rec, FULL, "append"))));
    for n in 5..=last.points.len() {
        strokes[3].points = last.points[..n].to_vec();
        set_strokes(&mut rec, brush, &strokes);
        // None once the stroke has left the frame.
        assert!(dabs(check(&rec, FULL, "extend")) <= 2);
    }
    strokes.push(wave(1, true));
    set_strokes(&mut rec, brush, &strokes);
    assert!(dabs(check(&rec, FULL, "erase stroke")) <= 5);

    // Only appending is incremental: anything else starts over.
    let undone = strokes[..4].to_vec();
    set_strokes(&mut rec, brush, &undone);
    assert!(dabs(check(&rec, FULL, "undo")) > cold);
    let mut edited = undone.clone();
    edited[0].flow = 0.9;
    set_strokes(&mut rec, brush, &edited);
    assert!(dabs(check(&rec, FULL, "earlier stroke edited")) > cold);
    edited.remove(1);
    set_strokes(&mut rec, brush, &edited);
    check(&rec, FULL, "earlier stroke removed");
    rec.find_mut(brush).unwrap().params.set("size", 0.1f32);
    assert!(dabs(check(&rec, FULL, "parameter change")) >= 3);
    // The brush ignores the image, so edits to it below the mask keep the raster.
    let first = rec.stack[0].clone();
    let tone = exposure(&eng, &mut rec);
    rec.stack.insert(1, tone);
    let s = check(&rec, FULL, "image below edited");
    assert!(s.dispatches <= 5, "{s:?}");
    rec.stack.remove(1);

    let half = RenderRequest::full(0.5);
    assert!(dabs(check(&rec, half, "scale")) >= 4);
    let roi = Rect::new(Pt::new(0.1, 0.1), Pt::new(0.4, 0.3));
    let roi = RenderRequest {
        roi: Some(roi),
        ..FULL
    };
    check(&rec, roi, "roi");
    edited.push(wave(4, false));
    set_strokes(&mut rec, brush, &edited);
    check(&rec, roi, "append in a roi");
    rec.stack.remove(0);
    check(&rec, FULL, "uncropped input frame");
    rec.stack.insert(0, first);
    check(&rec, FULL, "cropped input frame");

    eng.clear_caches();
    let n = dabs(mask_stats(&eng, &rec, id, FULL).1);
    assert!(n > 5, "{n}: base, resample and every chunk again");
    set_strokes(&mut rec, brush, &[]);
    assert_eq!(dabs(check(&rec, FULL, "no strokes")), 0);
}

#[test]
fn brush_dabs_outside_the_request_are_skipped() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    set_strokes(&mut rec, brush, &[wave(0, false)]);
    let roi = Rect::new(Pt::new(0.4, 0.45), Pt::new(0.6, 0.5));
    let req = RenderRequest {
        roi: Some(roi),
        ..FULL
    };
    let (m, s) = mask_stats(&eng, &rec, id, req);
    // Only combine and finish; the crop's base and resample come on top.
    assert!(s.dispatches <= 4, "{s:?}");
    assert!(m.iter().all(|v| *v == 0.0));
}

#[test]
fn export_does_not_use_or_fill_the_layer_cache() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    let mut strokes = vec![wave(0, false), wave(1, false)];
    set_strokes(&mut rec, brush, &strokes);
    let (_, fresh, cold) = eng.render_rgb8(&rec, FULL).unwrap();
    let (_, _, again) = eng.render_rgb8(&rec, FULL).unwrap();
    assert_eq!(cold.dispatches, again.dispatches);
    // Exporting after incremental painting gives the same bytes as a fresh engine.
    mask(&eng, &rec, id, FULL);
    strokes.push(wave(2, true));
    set_strokes(&mut rec, brush, &strokes);
    mask(&eng, &rec, id, FULL);
    let (_, painted, _) = eng.render_rgb8(&rec, FULL).unwrap();
    assert_ne!(fresh, painted);
    assert_eq!(
        painted,
        engine_with(&rec).render_rgb8(&rec, FULL).unwrap().1
    );
}

// ── feather ─────────────────────────────────────────────────────────

/// A step blurred by the modifier's Gaussian (cut off at 3 sigma), `d` px past the edge.
fn blurred_step(d: f32, sigma: f32) -> f32 {
    let w = |x: f32| (-x * x / (2.0 * sigma * sigma)).exp();
    let (mut inside, mut sum) = (0.0, 0.0);
    let n = 3000;
    for i in -n..=n {
        let x = i as f32 / n as f32 * 3.0 * sigma;
        sum += w(x);
        if d + x < 0.0 {
            inside += w(x);
        }
    }
    inside / sum
}

#[test]
fn feather_agrees_across_scales_at_any_radius() {
    let size = Size::new(1600, 1200);
    let long = 1600.0;
    // 42 and 43 sit on either side of the switch to the 1/8 size path.
    for radius in [30.0f32, 42.0, 43.0, 60.0, 200.0] {
        let build = |eng: &Engine, vertical: bool| {
            let mut rec = gray(eng, "feather", size, 0.25);
            let at = |d: f32| {
                if vertical {
                    Pt::new(0.3, 0.4 + d)
                } else {
                    Pt::new(0.4 + d, 0.3)
                }
            };
            let edge = inst(eng, &mut rec, "builtin.mask.linear", |p| {
                p.set("start", at(0.0));
                p.set("end", at(1e-5));
            });
            let id = push_masked(eng, &mut rec, vec![layer(edge, Combine::Add)]);
            let feather = inst(eng, &mut rec, "builtin.mask.feather", |p| {
                p.set("radius", radius)
            });
            stack_mut(&mut rec, id).mask.modifiers.push(feather);
            (rec, id)
        };
        for vertical in [false, true] {
            let eng = engine();
            let (rec, id) = build(&eng, vertical);
            for scale in [1.0f32, 0.25] {
                let m = mask(&eng, &rec, id, RenderRequest::full(scale));
                let w = (size.w as f32 * scale) as usize;
                // Along the gradient, away from the frame edges the blur would see.
                for d in [-120, -40, 0, 40, 120] {
                    let along = ((640 + d) as f32 * scale) as usize;
                    let i = if vertical {
                        along * w + w / 2
                    } else {
                        w * (w / 4) + along
                    };
                    let px = (along as f32 + 0.5) / scale - 0.4 * long;
                    let want = blurred_step(px, radius * 0.5);
                    assert!(
                        (m[i] - want).abs() < 0.015,
                        "radius {radius}, scale {scale}, {d} px from the edge: {} vs {want}",
                        m[i]
                    );
                }
            }
        }
    }
    // Two-dimensional: every preview px equals the export's average under it.
    let eng = engine();
    let mut rec = gray(&eng, "feather", size, 0.25);
    let disc = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
        p.set("center", Pt::new(0.45, 0.4));
        p.set("feather", 0.0f32);
    });
    let id = push_masked(&eng, &mut rec, vec![layer(disc, Combine::Add)]);
    let feather = inst(&eng, &mut rec, "builtin.mask.feather", |p| {
        p.set("radius", 200.0f32)
    });
    stack_mut(&mut rec, id).mask.modifiers.push(feather);
    let full = mask(&eng, &rec, id, FULL);
    let small = mask(&eng, &rec, id, RenderRequest::full(0.25));
    for (i, v) in small.iter().enumerate() {
        let (x, y) = (i % 400 * 4, i / 400 * 4);
        let sum: f32 = (0..16).map(|k| full[(y + k / 4) * 1600 + x + k % 4]).sum();
        assert!(
            (v - sum / 16.0).abs() < 0.01,
            "px {i}: {v} vs {}",
            sum / 16.0
        );
    }
    // And tiles see enough of their surroundings.
    let tiled = engine();
    tiled.set_max_tile(1024);
    gray(&tiled, "feather", size, 0.25);
    let (m, s) = mask_stats(&tiled, &rec, id, FULL);
    assert!(s.tiles > 1);
    assert!(diff(&m, &full) < 1e-6);
}

// ── handles ─────────────────────────────────────────────────────────

struct Canvas<'a> {
    eng: &'a Engine,
    rec: EditRecord,
    id: InstanceId,
}

impl<'a> Canvas<'a> {
    fn new(eng: &'a Engine, tool: &str, f: impl FnOnce(&mut Params)) -> Self {
        let mut rec = gray(eng, "handles", Size::new(W, H), 0.25);
        let source: Instance = inst(eng, &mut rec, tool, f);
        let id = source.id;
        push_masked(eng, &mut rec, vec![layer(source, Combine::Add)]);
        Self { eng, rec, id }
    }

    fn handles(&self) -> Vec<Handle> {
        let i = self.rec.find(self.id).unwrap();
        let def = self.eng.registry().tool(&i.tool).unwrap();
        let ctx = self.eng.tool_ctx(&self.rec, self.id).unwrap();
        def.callbacks.handles.as_ref().unwrap()(&i.params, &ctx)
    }

    fn at(&self, id: &str) -> Pt {
        self.handles().iter().find(|h| h.id == id).unwrap().at
    }

    fn drag(&mut self, id: &str, pos: Pt) {
        let tool = self.rec.find(self.id).unwrap().tool.clone();
        let def: &prism_core::ToolDef = self.eng.registry().tool(&ToolId(tool.0)).unwrap();
        let ctx = self.eng.tool_ctx(&self.rec, self.id).unwrap();
        let drag = def.callbacks.drag.clone().unwrap();
        drag(
            &mut self.rec.find_mut(self.id).unwrap().params,
            &ctx,
            id,
            pos,
        );
    }

    fn get(&self, key: &str) -> f32 {
        self.rec.find(self.id).unwrap().params.get(key).unwrap()
    }

    fn pt(&self, key: &str) -> Pt {
        self.rec.find(self.id).unwrap().params.get(key).unwrap()
    }
}

fn near(a: Pt, b: Pt) -> bool {
    a.dist(b) < 1e-5
}

#[test]
fn radial_handles_sit_on_the_rotated_ellipse_and_drag_it() {
    let eng = engine();
    let center = Pt::new(0.45, 0.35);
    let mut c = Canvas::new(&eng, "builtin.mask.radial", |p| {
        p.set("center", center);
        p.set("radius_x", 0.2f32);
        p.set("radius_y", 0.1f32);
        p.set("angle", 30.0f32);
        p.set("feather", 40.0f32);
    });
    let ids: Vec<String> = c.handles().into_iter().map(|h| h.id).collect();
    assert_eq!(ids, ["center", "width", "height", "rotation", "feather"]);
    assert_eq!(
        c.handles()[0].shape,
        HandleShape::Ellipse {
            rx: 0.2,
            ry: 0.1,
            angle: 30.0
        }
    );
    // Local offset from the center, turned with the ellipse.
    let place =
        |angle: f32, x: f32, y: f32| rotate(Pt::new(center.x + x, center.y + y), angle, center);
    assert!(near(c.at("width"), place(30.0, 0.2, 0.0)));
    assert!(near(c.at("height"), place(30.0, 0.0, 0.1)));
    assert!(near(c.at("feather"), place(30.0, -0.12, 0.0)));
    assert!(near(c.at("rotation"), place(30.0, 0.0, -0.14)));

    // The mask agrees with the handles: 0.5 halfway through the feather, 0 past the edge.
    let m = mask(&eng, &c.rec, c.rec.stack[0].id(), FULL);
    let value = |p: Pt| {
        let (x, y) = ((p.x * W as f32) as u32, (p.y * W as f32) as u32);
        m[(y * W + x) as usize]
    };
    assert!((value(place(30.0, 0.16, 0.0)) - 0.5).abs() < 0.2);
    assert!((value(place(30.0, -0.16, 0.0)) - 0.5).abs() < 0.2);
    assert_eq!(value(place(30.0, 0.22, 0.0)), 0.0);
    assert_eq!(value(place(30.0, 0.0, 0.12)), 0.0);
    assert!(value(place(30.0, 0.1, 0.0)) > 0.99);

    // Dragging any handle to where it is changes nothing.
    for id in &ids {
        let (pos, before) = (c.at(id), c.handles());
        c.drag(id, pos);
        for (a, b) in c.handles().iter().zip(&before) {
            assert!(near(a.at, b.at), "{id} moved {}", a.id);
        }
    }

    // Sideways offsets do not matter for the radii; crossing the center mirrors.
    c.drag("width", place(30.0, 0.27, 0.05));
    assert!((c.get("radius_x") - 0.27).abs() < 1e-5);
    c.drag("height", place(30.0, -0.03, -0.18));
    assert!((c.get("radius_y") - 0.18).abs() < 1e-5);
    assert!((c.get("radius_x") - 0.27).abs() < 1e-5);
    assert!((c.get("angle") - 30.0).abs() < 1e-4);
    c.drag("width", center);
    assert!(c.get("radius_x") > 0.0);
    c.drag("width", place(30.0, 9.0, 0.0));
    assert_eq!(c.get("radius_x"), 2.0);
    c.drag("width", place(30.0, 0.2, 0.0));

    for angle in [0.0f32, 45.0, 120.0, -90.0] {
        c.drag("rotation", place(angle, 0.0, -0.3));
        let d = (c.get("angle") - angle).rem_euclid(360.0);
        assert!(d.min(360.0 - d) < 1e-3, "{angle}: {}", c.get("angle"));
        assert!(near(c.at("width"), place(angle, 0.2, 0.0)));
    }
    let before = c.get("angle");
    c.drag("rotation", center);
    assert_eq!(c.get("angle"), before);

    // Feather from any direction: the share of the radius outside the full effect.
    c.drag("feather", place(-90.0, 0.0, 0.18 * 0.75));
    assert!((c.get("feather") - 25.0).abs() < 1e-3);
    c.drag("feather", place(-90.0, -0.2 * 0.1, 0.0));
    assert!((c.get("feather") - 90.0).abs() < 1e-3);
    c.drag("feather", place(-90.0, 5.0, 0.0));
    assert_eq!(c.get("feather"), 0.0);
    c.drag("feather", center);
    assert_eq!(c.get("feather"), 100.0);
    assert!(near(c.at("feather"), center));

    c.drag("center", Pt::new(0.7, 0.2));
    assert!(near(c.pt("center"), Pt::new(0.7, 0.2)));
    assert!((c.get("radius_x") - 0.2).abs() < 1e-5);
    c.drag("nothing", Pt::new(0.0, 0.0));
    assert!(near(c.pt("center"), Pt::new(0.7, 0.2)));
}

#[test]
fn linear_handles_move_the_ends_or_the_whole_gradient() {
    let eng = engine();
    let mut c = Canvas::new(&eng, "builtin.mask.linear", |p| {
        p.set("start", Pt::new(0.2, 0.1));
        p.set("end", Pt::new(0.4, 0.5));
    });
    let ids: Vec<String> = c.handles().into_iter().map(|h| h.id).collect();
    assert_eq!(ids, ["start", "end", "move"]);
    assert_eq!(c.handles()[0].shape, HandleShape::Line(Pt::new(0.4, 0.5)));
    assert!(near(c.at("move"), Pt::new(0.3, 0.3)));
    c.drag("move", Pt::new(0.35, 0.2));
    assert!(near(c.pt("start"), Pt::new(0.25, 0.0)));
    assert!(near(c.pt("end"), Pt::new(0.45, 0.4)));
    c.drag("start", Pt::new(0.1, 0.6));
    assert!(near(c.pt("start"), Pt::new(0.1, 0.6)));
    assert!(near(c.pt("end"), Pt::new(0.45, 0.4)));
    c.drag("end", Pt::new(0.9, 0.7));
    assert!(near(c.pt("end"), Pt::new(0.9, 0.7)));
    assert!(near(c.at("move"), Pt::new(0.5, 0.65)));
}

// ── eyedropper ──────────────────────────────────────────────────────

#[test]
fn probing_before_the_stack_gives_the_color_the_range_masks_see() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "eyedropper");
    // The picked color must be the one after this, before the mask's own exposure.
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.7f32)
    });
    let pick = Pt::new(20.5 / W as f32, 30.5 / W as f32);
    let color = inst(&eng, &mut rec, "builtin.mask.color", |p| {
        p.set("tolerance", 2.0f32)
    });
    let color_id = color.id;
    let id = push_masked(&eng, &mut rec, vec![layer(color, Combine::Add)]);
    let at = (30 * W + 20) as usize;
    let s = eng.probe(&rec, ProbePoint::Before(id), pick).unwrap().rgba;
    let set =
        |rec: &mut EditRecord, c: [f32; 3]| rec.find_mut(color_id).unwrap().params.set("color", c);
    set(&mut rec, [s[0], s[1], s[2]]);
    let m = mask(&eng, &rec, id, FULL);
    assert_eq!(m[at], 1.0);
    assert_eq!(m[(5 * W + 50) as usize], 0.0, "another color");
    // Colors from other points of the stack would miss.
    for other in [ProbePoint::After(id), ProbePoint::Before(rec.stack[0].id())] {
        let o = eng.probe(&rec, other, pick).unwrap().rgba;
        set(&mut rec, [o[0], o[1], o[2]]);
        assert_eq!(mask(&eng, &rec, id, FULL)[at], 0.0, "{other:?}");
    }

    // Luminance: the probed color's encoded luminance lies in a tight range around it.
    let y = rec.working.to_xyz().0[1];
    let lum: f64 = (0..3).map(|c| y[c] * s[c] as f64).sum();
    let l = {
        let l = lum.clamp(0.0, 1.0) as f32;
        if l <= 0.003_130_8 {
            l * 12.92
        } else {
            1.055 * l.powf(1.0 / 2.4) - 0.055
        }
    };
    let range = inst(&eng, &mut rec, "builtin.mask.luminance", |p| {
        p.set(
            "range",
            prism_core::params::RangeVal {
                lo: l - 0.005,
                hi: l + 0.005,
                feather: 0.001,
            },
        )
    });
    stack_mut(&mut rec, id).mask.layers = vec![layer(range, Combine::Add)];
    let m = mask(&eng, &rec, id, FULL);
    assert_eq!(m[at], 1.0);
    assert_eq!(m[(45 * W + 60) as usize], 0.0, "another luminance");
}

/// Points closer than the dab spacing (a slow drag) must paint the same line as two far ones.
#[test]
fn slow_strokes_keep_the_dab_spacing() {
    let stroke = |n: usize| Stroke {
        points: (0..=n)
            .map(|i| StrokePoint {
                at: Pt::new(0.1 + 0.5 * i as f32 / n as f32, 0.3),
                pressure: 1.0,
            })
            .collect(),
        radius: 0.04,
        hardness: 0.5,
        flow: 1.0,
        erase: false,
    };
    let far = prism_core::wgsl::stroke_dabs(&[stroke(1)]);
    let close = prism_core::wgsl::stroke_dabs(&[stroke(333)]);
    assert!(far.len() / 6 > 40, "the line is dabbed");
    assert!(far.len().abs_diff(close.len()) <= 6);
    for (a, b) in far.as_chunks::<6>().0.iter().zip(close.as_chunks::<6>().0) {
        assert!((a[0] - b[0]).abs() < 1e-4, "{a:?} vs {b:?}");
    }

    // A finger at rest repeats points; that adds no dab. The second length is one whose
    // carried rest rounds up to the whole spacing.
    for (radius, len) in [(0.04f32, 0.5f32), (0.036_197_17, 0.524_858_95)] {
        let points = [0.0, len, len, len].map(|x| StrokePoint {
            at: Pt::new(x, 0.0),
            pressure: 1.0,
        });
        let dabs = |n: usize| {
            prism_core::wgsl::stroke_dabs(&[Stroke {
                points: points[..n].to_vec(),
                radius,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            }])
        };
        assert!(dabs(4).iter().all(|v| v.is_finite()));
        assert_eq!(dabs(2), dabs(4));
    }
}
