use crate::common;
use common::*;
use prism_core::EngineError;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, Instance, InstanceId, MaskLayer, StackEntry};
use prism_core::engine::RenderStats;
use prism_core::geom::rotate;
use prism_core::param_path;
use prism_core::params::{Stroke, StrokePoint};
use prism_core::render::{Coverage, Encoded, Render, Rgb8};
use prism_core::tool::Caller;
use prism_core::tool::{Handle, HandleShape};
use prism_core::{
    BitDepth, ColorSpace, Combine, Engine, OutputTarget, ParamValue, Params, Pt, Rect,
    RenderRequest, Size, ToolId,
};

const FULL: RenderRequest = RenderRequest::full(RenderScale::SOURCE);

fn gray(eng: &Engine, name: &str, size: Size, v: f32) -> Photo {
    let mut rec = add_photo(eng, flat_source(name, size, [v; 3]));
    rec.edit(eng.registry(), |rec| {
        rec.set_output(OutputTarget {
            space: ColorSpace::builtin("linear-srgb").unwrap(),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: None,
        })
    });
    rec
}

fn exposure(eng: &Engine, rec: &mut EditRecord) -> StackEntry {
    StackEntry::Tool(inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    }))
}

fn push_masked(eng: &Engine, rec: &mut EditRecord, layers: Vec<MaskLayer>) -> InstanceId {
    let exp = exposure(eng, rec);
    let ms = masked(rec, "m", layers, vec![exp]);
    let id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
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
    let ((size, data), stats) = eng
        .render(
            rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Coverage(id),
        )
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(size, eng.render_size(Caller::Plan, rec, req).unwrap());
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

fn ellipse(eng: &Engine, rec: &mut EditRecord) -> MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.36, 0.3));
        p.set("radius_x", 0.3f32);
        p.set("radius_y", 0.17f32);
        p.set("angle", 25.0f32);
        p.set("feather", 70.0f32);
    });
    layer(src, Combine::Add)
}

fn edit_stack(
    eng: &Engine,
    rec: &mut EditRecord,
    id: InstanceId,
    change: impl FnOnce(&mut prism_core::MaskStack),
) {
    rec.edit(eng.registry(), |rec| {
        change(rec.find_mask_stack_mut(id).unwrap())
    });
}

fn tilt(p: &mut Params) {
    set_field(p, "geometry", "rotate", 9.0f32);
    set_field(p, "geometry", "vertical", 30.0f32);
    set_field(p, "geometry", "scale", 70.0f32);
}

fn crop(p: &mut Params) {
    set_field(
        p,
        "crop",
        "aspect",
        prism_core::params::OptionKey::new("free"),
    );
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
                set_field(
                    p,
                    "crop",
                    "rotate90",
                    prism_core::params::OptionKey::new("90"),
                );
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
                push(&eng, &mut rec, "bitmvk.geometry", t);
            }
            let mut req = RenderRequest::full(RenderScale::new(scale));
            if let Some(roi) = roi {
                req = req.region(eng.region_of(&rec, roi, req.scale).unwrap());
            }
            let what = format!("{name}, roi {}, scale {scale}", roi.is_some());
            for invert in [false, true] {
                edit_stack(&eng, &mut rec, id, |m| m.mask.invert = invert);
                let before = rec.clone();
                let m = mask(&eng, &rec, id, req);
                assert_eq!(rec.rec, before.rec);
                let shown = eng
                    .render(
                        &rec,
                        &Render::preview(req, prism_core::render::NEVER_STALE),
                        Encoded,
                    )
                    .unwrap()
                    .0;
                let mut uncovered = 0;
                for (i, p) in shown.data.iter().enumerate() {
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
    let feather = inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", 12.0f32)
    });
    edit_stack(&eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
    push(&eng, &mut rec, "bitmvk.geometry", tilt);
    let (fresh, _fresh_photo) = engine_with(&rec);
    let roi = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.5));
    for req in [
        FULL,
        FULL.region(eng.region_of(&rec, roi, FULL.scale).unwrap()),
    ] {
        let want = mask(&eng, &rec, id, req);
        assert!(want.iter().any(|v| *v > 0.5));
        let same = |what: &str, f: &dyn Fn(&mut prism_core::RecordEdit<'_>)| {
            let mut r = rec.clone();
            r.edit(eng.registry(), f);
            fresh.clear_caches();
            for eng in [&eng, &fresh] {
                let d = diff(&mask(eng, &r, id, req), &want);
                assert!(d < 1e-6, "{what}: differs by {d}");
            }
        };
        same("disabled", &|r| {
            r.find_mask_stack_mut(id).unwrap().enabled = false
        });
        same("no entries", &|r| {
            assert!(r.set_entries(prism_core::Place::Mask(id), Vec::new()))
        });
        same("opacity", &|r| {
            r.find_mask_stack_mut(id).unwrap().opacity = 0.2
        });
        same("no-op entries", &|r| {
            let first = r.find_mask_stack(id).unwrap().entries()[0].id();
            r.find_mut(first)
                .expect("the first entry is a tool")
                .set_enabled(false);
        });
    }
    let unknown = rec.clone().alloc_id();
    assert!(matches!(
        eng.render(&rec, &Render::preview(FULL, prism_core::render::NEVER_STALE), Coverage(unknown)),
        Err(EngineError::UnknownInstance(i)) if i == unknown
    ));
}

fn engine_with(rec: &EditRecord) -> (Engine, Photo) {
    let eng = engine();
    let name = rec.source().id.0.clone();
    let photo = gray(&eng, &name, Size::new(256, 192), 0.25);
    (eng, photo)
}

#[test]
fn nested_masks_render_their_own_mask_on_the_stack_input() {
    let eng = engine();
    let mut rec = gray(&eng, "nested", Size::new(256, 192), 0.25);
    let range = |lo: f32, hi: f32| prism_core::params::RangeVal {
        lo,
        hi,
        feather: 0.01,
    };
    let bright = inst(&eng, &mut rec, "bitmvk.mask.luminance", |p| {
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
    let inner_id = inner.id();
    let half = inst(&eng, &mut rec, "bitmvk.mask.linear", |p| {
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
    let outer_id = outer.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(outer))
    });
    push(&eng, &mut rec, "bitmvk.geometry", crop);

    let m = mask(&eng, &rec, inner_id, FULL);
    let mut alone = rec.clone();
    let StackEntry::Masked(o) = &alone.stack()[0] else {
        panic!()
    };
    let StackEntry::Masked(i) = &o.entries()[1] else {
        panic!()
    };
    let mut i = i.clone();
    i.mask.layers.truncate(1);
    alone.edit(eng.registry(), |alone| {
        alone.remove(prism_core::Place::Stack, 0);
        alone.insert(prism_core::Place::Stack, 0, StackEntry::Masked(i));
    });
    let d = diff(&m, &mask(&eng, &alone, inner_id, FULL));
    assert!(d < 1e-6, "inner mask differs by {d}");
    assert!(m.iter().any(|v| *v > 0.5));

    edit_stack(&eng, &mut rec, outer_id, |m| m.enabled = false);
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
    push(&eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("radius", 2.0f32)
    });
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    for tool in [
        "bitmvk.sharpen",
        "bitmvk.grain",
        "bitmvk.geometry",
        "bitmvk.sharpen",
    ] {
        push(&eng, &mut rec, tool, |p| match tool {
            "bitmvk.geometry" => tilt(p),
            "bitmvk.grain" => p.set("amount", 20.0f32),
            _ => p.set("radius", 3.0f32),
        });
    }
    for req in [
        RenderRequest::full(RenderScale::SOURCE),
        RenderRequest::full(RenderScale::new(0.5)),
    ] {
        eng.render(
            &rec,
            &Render::preview(req, prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
        let (m, s) = mask_stats(&eng, &rec, id, req);
        assert_eq!(s.cache_hits, 1, "{s:?}");
        assert_eq!(s.base_micros, 0, "{s:?}");
        assert_eq!(
            (s.dispatches, s.resamples),
            (3, 1),
            "the layer is cached: combine, warp, finish: {s:?}"
        );
        let (fresh, _fresh_photo) = engine_with(&rec);
        let (a, _) = eng
            .render(
                &rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        let (b, _) = fresh
            .render(
                &rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        assert!(max_diff(&a, &b) < 1e-6);
        assert!(diff(&m, &mask(&fresh, &rec, id, req)) < 1e-6);
    }
}

#[test]
fn render_mask_tiles_equal_untiled() {
    let build = |eng: &Engine| {
        let mut rec = gray(eng, "tiles", Size::new(256, 192), 0.25);
        let l = ellipse(eng, &mut rec);
        let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |p| {
            p.set(
                "strokes",
                vec![wave(0, false), wave(1, false), wave(2, true)],
            )
        });
        let id = push_masked(eng, &mut rec, vec![l, layer(brush, Combine::Subtract)]);
        let feather = inst(eng, &mut rec, "bitmvk.mask.feather", |p| {
            p.set("radius", 5.0f32)
        });
        edit_stack(eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
        push(eng, &mut rec, "bitmvk.geometry", crop);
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

fn all(eng: &Engine, rec: &mut EditRecord, combine: Combine, density: f32) -> MaskLayer {
    let src = inst(eng, rec, "bitmvk.mask.luminance", |p| {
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
        rec.edit(eng.registry(), |rec| rec.set_stack(Vec::new()));
        let id = push_masked(&eng, &mut rec, vec![l]);
        let what = format!("{combine:?}, density {density}, invert {invert}");
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
        edit_stack(&eng, &mut rec, id, |m| m.mask.invert = true);
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - 1.0 + want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
        edit_stack(&eng, &mut rec, id, |m| m.mask.invert = false);
        let mut off = all(&eng, &mut rec, Combine::Add, 1.0);
        off.source.set_enabled(false);
        edit_stack(&eng, &mut rec, id, |m| m.mask.layers.insert(0, off));
        let m = mask(&eng, &rec, id, FULL);
        assert!(
            m.iter().all(|v| (v - want).abs() < 1e-6),
            "{what}: {}",
            m[0]
        );
    }
    rec.edit(eng.registry(), |rec| rec.set_stack(Vec::new()));
    let id = push_masked(&eng, &mut rec, vec![]);
    assert!(mask(&eng, &rec, id, FULL).iter().all(|v| *v == 0.0));
    edit_stack(&eng, &mut rec, id, |m| m.mask.invert = true);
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
            edit_stack(&eng, &mut rec, id, |m| {
                m.mask.layers = vec![base.clone(), second]
            });
            let want: Vec<f32> = m
                .iter()
                .map(|s| {
                    let b = if invert { 1.0 - s } else { *s };
                    let dense = 0.5 * b;
                    match combine {
                        Combine::Add => 0.8 + dense - 0.8 * dense,
                        Combine::Subtract => 0.8 * (1.0 - dense),
                        Combine::Intersect => 0.8 * (0.5 + 0.5 * b),
                    }
                })
                .collect();
            let d = diff(&mask(&eng, &rec, id, FULL), &want);
            assert!(d < 1e-6, "{combine:?}, invert {invert}: differs by {d}");
        }
    }
}

#[test]
fn intersect_at_zero_density_changes_nothing_and_add_is_a_soft_union() {
    let eng = engine();
    let mut rec = gray(&eng, "combine", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l.clone()]);
    let alone = mask(&eng, &rec, id, FULL);
    assert!(
        alone.iter().any(|v| *v > 0.1 && *v < 0.9),
        "the ellipse has a soft edge"
    );
    let half = all(&eng, &mut rec, Combine::Intersect, 0.0);
    edit_stack(&eng, &mut rec, id, |m| {
        m.mask.layers = vec![l.clone(), half]
    });
    let d = diff(&mask(&eng, &rec, id, FULL), &alone);
    assert!(d < 1e-6, "intersecting at density 0 moved the mask by {d}");
    let again = ellipse(&eng, &mut rec);
    edit_stack(&eng, &mut rec, id, |m| {
        m.mask.layers = vec![l.clone(), again]
    });
    let twice = mask(&eng, &rec, id, FULL);
    for (a, t) in alone.iter().zip(&twice) {
        assert!(
            (t - (2.0 * a - a * a)).abs() < 1e-5,
            "{a} added to itself gives {t}"
        );
    }
}

#[test]
fn a_layer_saved_before_invert_loads_unchanged() {
    let eng = engine();
    let mut rec = gray(&eng, "old", Size::new(W, H), 0.25);
    let l = ellipse(&eng, &mut rec);
    push_masked(&eng, &mut rec, vec![l]);
    let mut old = serde_json::to_value(&rec.rec).unwrap();
    let layer = &mut old["stack"][0]["Masked"]["mask"]["layers"][0];
    assert_eq!(
        layer.as_object_mut().unwrap().remove("invert"),
        Some(serde_json::Value::Bool(false))
    );
    let loaded = eng
        .admit(prism_core::edit::SavedRecord::from_value(old))
        .unwrap();
    assert_eq!(loaded, rec.rec);
}

#[test]
fn a_mask_saved_before_the_tool_api_cleanup_loads_and_renders_the_same() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = gray(&eng, "pre-cleanup", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    let feather = inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", 12.0f32)
    });
    edit_stack(&eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
    let old = r#"{"float":25.0}"#;
    let json = serde_json::to_string(&rec.rec).unwrap();
    assert!(json.contains(&format!(r#""angle":{old}"#)), "{json}");
    let loaded = reopen(&eng, &rec);
    assert!(
        eng.validate(&loaded).is_empty(),
        "{:?}",
        eng.validate(&loaded)
    );
    let want = mask(&eng, &rec, id, FULL);
    assert!(want.iter().any(|v| *v > 0.5) && want.iter().any(|v| *v < 0.01));
    assert_eq!(mask(&eng, &loaded, id, FULL), want);
}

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

const BRUSH_RECORD_PX_PER_PT: f32 = 256.0;

struct BrushFalloff {
    inner: f32,
    outer: f32,
    flow: f32,
}

impl BrushFalloff {
    fn of(radius: f32, hardness: f32, flow: f32, px_per_pt: f32) -> Self {
        const NARROWEST_EDGE_RENDER_PX: f32 = 1.0;
        const MOST_FLOW_WITH_A_FINITE_DEPTH: f32 = 0.99999;
        let hardness = hardness.clamp(0.0, 1.0);
        let middle = 0.5 * (1.0 + hardness);
        let half_width =
            0.5 * (1.0 - hardness).max(NARROWEST_EDGE_RENDER_PX / (radius * px_per_pt).max(1e-6));
        Self {
            inner: middle - half_width,
            outer: middle + half_width,
            flow: flow.clamp(0.0, MOST_FLOW_WITH_A_FINITE_DEPTH),
        }
    }

    fn coverage(&self, radii_from_the_stroke: f32) -> f32 {
        let t = (radii_from_the_stroke - self.inner) / (self.outer - self.inner);
        self.flow * (1.0 - smootherstep(t))
    }

    fn depth(&self, radii_from_the_stroke: f32) -> f32 {
        -(1.0 - self.coverage(radii_from_the_stroke)).ln()
    }

    fn depth_past_the_end(&self, along_past_end: f32, across: f32) -> f32 {
        if along_past_end <= 0.0 {
            return 0.0;
        }
        self.depth(along_past_end.hypot(across)) - self.depth(across)
    }
}

fn fold(strokes: &[prism_core::shared::Shared<Stroke>], pos: Pt, px_per_pt: f32) -> f32 {
    let mut c = 0.0f32;
    for d in prism_core::wgsl::stroke_dabs(strokes.iter().map(|s| &**s))
        .as_chunks::<{ prism_core::wgsl::DAB_LEN }>()
        .0
    {
        let f = BrushFalloff::of(d[2], d[3], d[4], px_per_pt);
        let r = d[2].max(1e-6);
        let (gx, gy) = ((d[0] - d[6]) / r, (d[1] - d[7]) / r);
        let grown_by = gx.hypot(gy);
        let (tx, ty) = ((pos.x - d[0]) / r, (pos.y - d[1]) / r);
        let depth = if grown_by == 0.0 {
            f.depth(tx.hypot(ty))
        } else {
            let (ax, ay) = (gx / grown_by, gy / grown_by);
            let along = tx * ax + ty * ay;
            let across = (ax * ty - ay * tx).abs();
            f.depth_past_the_end(along, across) - f.depth_past_the_end(along + grown_by, across)
        };
        let transmitted = (-depth).exp();
        c = if d[5] > 0.5 {
            c * transmitted
        } else {
            1.0 - (1.0 - c) * transmitted
        };
    }
    c.clamp(0.0, 1.0)
}

fn brush_record(eng: &Engine) -> (Photo, InstanceId, InstanceId) {
    let mut rec = gray(eng, "brush", Size::new(256, 192), 0.25);
    push(eng, &mut rec, "bitmvk.geometry", crop);
    let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |_| {});
    let brush_id = brush.id();
    let l = ellipse(eng, &mut rec);
    let id = push_masked(eng, &mut rec, vec![layer(brush, Combine::Add)]);
    push_masked(eng, &mut rec, vec![l]);
    (rec, id, brush_id)
}

fn set_strokes(eng: &Engine, rec: &mut EditRecord, brush: InstanceId, s: &[Stroke]) {
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(brush)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("strokes", s.to_vec())
    });
}

#[test]
fn a_brush_saved_by_v1_opens_and_masks_the_same() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let (mut rec, id, brush) = brush_record(&eng);
    set_strokes(
        &eng,
        &mut rec,
        brush,
        &[wave(0, false), wave(1, true), wave(2, false)],
    );
    rec.edit(eng.registry(), |rec| {
        let p = &mut rec
            .find_mut(brush)
            .unwrap()
            .params_checked_on_drop(eng.registry());
        p.set("mode", ParamValue::Enum("erase".into()));
        p.set("feather", 20.0f32);
    });
    let mut old = serde_json::to_value(&rec.rec).unwrap();
    let source = &mut old["stack"][1]["Masked"]["mask"]["layers"][0]["source"];
    assert_eq!(source["tool"], "bitmvk.mask.brush");
    source["tool_version"] = 1.into();
    let params = source["params"].as_object_mut().unwrap();
    assert_eq!(
        params.remove("mode"),
        Some(serde_json::json!({ "enum": "erase" }))
    );
    assert_eq!(
        params.remove("feather"),
        Some(serde_json::json!({ "float": 20.0 }))
    );
    params.insert("erase".into(), serde_json::json!({ "bool": true }));
    params.insert("hardness".into(), serde_json::json!({ "float": 80.0 }));
    let loaded = eng
        .admit(prism_core::edit::SavedRecord::from_value(old))
        .unwrap();
    let upgraded = loaded.find(brush).unwrap();
    assert_eq!(upgraded.tool_version(), 2);
    assert_eq!(upgraded.params(), rec.find(brush).unwrap().params());
    assert_eq!(mask(&eng, &loaded, id, FULL), mask(&eng, &rec, id, FULL));
}

#[test]
fn incremental_brush_equals_a_full_rebuild() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    let (fresh, _fresh_photo) = engine_with(&rec);
    let check = |rec: &EditRecord, req: RenderRequest, what: &str| -> RenderStats {
        let (m, s) = mask_stats(&eng, rec, id, req);
        fresh.clear_caches();
        let d = diff(&m, &mask(&fresh, rec, id, req));
        assert!(d < 1e-6, "{what}: cached differs from rebuilt by {d}");
        if req == FULL {
            let Some(ParamValue::Strokes(strokes)) =
                rec.find(brush).unwrap().params().at(param_path!("strokes"))
            else {
                panic!()
            };
            let w = eng.render_size(Caller::Plan, rec, req).unwrap().w as usize;
            for (i, v) in m.iter().enumerate().step_by(7) {
                let pos = [i % w, i / w].map(|v| (v as f32 + 0.5) / 256.0);
                let want = fold(strokes, Pt::new(pos[0], pos[1]), BRUSH_RECORD_PX_PER_PT);
                assert!((v - want).abs() < 1e-4, "{what}: px {i}: {v} vs {want}");
            }
        }
        let (a, _) = eng
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        let (b, _) = fresh
            .render(
                rec,
                &Render::preview(req, prism_core::render::NEVER_STALE),
                Encoded,
            )
            .unwrap();
        assert!(max_diff(&a, &b) < 1e-6, "{what}: the render differs");
        s
    };
    let dabs = |s: RenderStats| s.dispatches - 2;

    check(&rec, FULL, "no strokes yet");
    let mut strokes = vec![wave(0, false), wave(1, false), wave(2, false)];
    set_strokes(&eng, &mut rec, brush, &strokes);
    let cold = dabs(check(&rec, FULL, "first strokes"));
    assert!(cold >= 3, "{cold}");
    assert_eq!(dabs(check(&rec, FULL, "unchanged")), 0);

    let last = wave(3, false);
    strokes.push(Stroke {
        points: last.points[..4].to_vec(),
        ..last.clone()
    });
    set_strokes(&eng, &mut rec, brush, &strokes);
    assert!((1..=2).contains(&dabs(check(&rec, FULL, "append"))));
    for n in 5..=last.points.len() {
        strokes[3].points = last.points[..n].to_vec();
        set_strokes(&eng, &mut rec, brush, &strokes);
        assert!(
            dabs(check(&rec, FULL, "extend")) <= 2,
            "none once the stroke has left the frame"
        );
    }
    strokes.push(wave(1, true));
    set_strokes(&eng, &mut rec, brush, &strokes);
    assert!(dabs(check(&rec, FULL, "erase stroke")) <= 5);

    let undone = strokes[..4].to_vec();
    set_strokes(&eng, &mut rec, brush, &undone);
    assert!(dabs(check(&rec, FULL, "undo")) > cold);
    let mut edited = undone.clone();
    edited[0].flow = 0.9;
    set_strokes(&eng, &mut rec, brush, &edited);
    assert!(dabs(check(&rec, FULL, "earlier stroke edited")) > cold);
    edited.remove(1);
    set_strokes(&eng, &mut rec, brush, &edited);
    check(&rec, FULL, "earlier stroke removed");
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(brush)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("size", 0.1f32)
    });
    assert_eq!(
        dabs(check(&rec, FULL, "size of the next stroke")),
        0,
        "the dabs already painted do not read the size"
    );
    let first = rec.stack()[0].clone();
    let tone = exposure(&eng, &mut rec);
    rec.edit(eng.registry(), |rec| {
        rec.insert(prism_core::Place::Stack, 1, tone)
    });
    let s = check(&rec, FULL, "image below edited");
    assert!(s.dispatches <= 5, "{s:?}");
    rec.edit(eng.registry(), |rec| {
        rec.remove(prism_core::Place::Stack, 1)
    });

    let half = RenderRequest::full(RenderScale::new(0.5));
    assert!(dabs(check(&rec, half, "scale")) >= 4);
    let roi = Rect::new(Pt::new(0.1, 0.1), Pt::new(0.4, 0.3));
    let roi = FULL.region(eng.region_of(&rec, roi, FULL.scale).unwrap());
    check(&rec, roi, "roi");
    edited.push(wave(4, false));
    set_strokes(&eng, &mut rec, brush, &edited);
    check(&rec, roi, "append in a roi");
    rec.edit(eng.registry(), |rec| {
        rec.remove(prism_core::Place::Stack, 0)
    });
    check(&rec, FULL, "uncropped input frame");
    rec.edit(eng.registry(), |rec| {
        rec.insert(prism_core::Place::Stack, 0, first)
    });
    check(&rec, FULL, "cropped input frame");

    eng.clear_caches();
    let n = dabs(mask_stats(&eng, &rec, id, FULL).1);
    assert!(n > 5, "{n}: base, resample and every chunk again");
    set_strokes(&eng, &mut rec, brush, &[]);
    assert_eq!(dabs(check(&rec, FULL, "no strokes")), 0);
}

#[test]
fn brush_dabs_outside_the_request_are_skipped() {
    let eng = engine();
    let (mut rec, id, brush) = brush_record(&eng);
    set_strokes(&eng, &mut rec, brush, &[wave(0, false)]);
    let roi = Rect::new(Pt::new(0.4, 0.45), Pt::new(0.6, 0.5));
    let req = FULL.region(eng.region_of(&rec, roi, FULL.scale).unwrap());
    let (m, s) = mask_stats(&eng, &rec, id, req);
    assert!(
        s.dispatches <= 4,
        "only combine and finish; the crop's base and resample come on top: {s:?}"
    );
    assert!(m.iter().all(|v| *v == 0.0));
}

#[test]
fn export_does_not_use_or_fill_the_layer_cache() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let (mut rec, id, brush) = brush_record(&eng);
    let mut strokes = vec![wave(0, false), wave(1, false)];
    set_strokes(&eng, &mut rec, brush, &strokes);
    let ((_, fresh), cold) = eng.render(&rec, &Render::final_render(FULL), Rgb8).unwrap();
    let ((_, _), again) = eng.render(&rec, &Render::final_render(FULL), Rgb8).unwrap();
    assert_eq!(cold.dispatches, again.dispatches);
    mask(&eng, &rec, id, FULL);
    strokes.push(wave(2, true));
    set_strokes(&eng, &mut rec, brush, &strokes);
    mask(&eng, &rec, id, FULL);
    let ((_, painted), _) = eng.render(&rec, &Render::final_render(FULL), Rgb8).unwrap();
    assert_ne!(fresh, painted);
    let other = engine_whose_renders_repeat_bit_for_bit();
    let _other_photo = gray(&other, &rec.source().id.0, Size::new(256, 192), 0.25);
    assert_eq!(
        painted,
        other
            .render(&rec, &Render::final_render(FULL), Rgb8)
            .unwrap()
            .0
            .1
    );
}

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
            let edge = inst(eng, &mut rec, "bitmvk.mask.linear", |p| {
                p.set("start", at(0.0));
                p.set("end", at(1e-5));
            });
            let id = push_masked(eng, &mut rec, vec![layer(edge, Combine::Add)]);
            let feather = inst(eng, &mut rec, "bitmvk.mask.feather", |p| {
                p.set("radius", radius)
            });
            edit_stack(eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
            (rec, id)
        };
        for vertical in [false, true] {
            let eng = engine();
            let (rec, id) = build(&eng, vertical);
            for scale in [1.0f32, 0.25] {
                let m = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(scale)));
                let w = (size.w as f32 * scale) as usize;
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
    let eng = engine();
    let mut rec = gray(&eng, "feather", size, 0.25);
    let disc = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.45, 0.4));
        p.set("feather", 0.0f32);
    });
    let id = push_masked(&eng, &mut rec, vec![layer(disc, Combine::Add)]);
    let feather = inst(&eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", 200.0f32)
    });
    edit_stack(&eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
    let full = mask(&eng, &rec, id, FULL);
    let small = mask(&eng, &rec, id, RenderRequest::full(RenderScale::new(0.25)));
    for (i, v) in small.iter().enumerate() {
        let (x, y) = (i % 400 * 4, i / 400 * 4);
        let sum: f32 = (0..16).map(|k| full[(y + k / 4) * 1600 + x + k % 4]).sum();
        assert!(
            (v - sum / 16.0).abs() < 0.01,
            "px {i}: {v} vs {}",
            sum / 16.0
        );
    }
    let tiled = engine();
    tiled.set_max_tile(1024);
    let _tiled_photo = gray(&tiled, "feather", size, 0.25);
    let (m, s) = mask_stats(&tiled, &rec, id, FULL);
    assert!(s.tiles > 1);
    assert!(diff(&m, &full) < 1e-6);
}

struct Canvas<'a> {
    eng: &'a Engine,
    rec: Photo,
    id: InstanceId,
}

impl<'a> Canvas<'a> {
    fn new(eng: &'a Engine, tool: &str, f: impl FnOnce(&mut Params)) -> Self {
        Self::sized(eng, Size::new(W, H), tool, f)
    }

    fn sized(eng: &'a Engine, size: Size, tool: &str, f: impl FnOnce(&mut Params)) -> Self {
        let mut rec = gray(eng, "handles", size, 0.25);
        let source: Instance = inst(eng, &mut rec, tool, f);
        let id = source.id();
        push_masked(eng, &mut rec, vec![layer(source, Combine::Add)]);
        Self { eng, rec, id }
    }

    fn handles(&self) -> Vec<Handle> {
        let i = self.rec.find(self.id).unwrap();
        let def = self.eng.registry().tool(i.tool()).unwrap();
        let ctx = self.eng.tool_ctx(Caller::Plan, &self.rec, self.id).unwrap();
        value(def.callbacks.handles(Caller::Plan, i.params(), &ctx))
    }

    fn at(&self, id: &str) -> Pt {
        self.handles().iter().find(|h| h.id == id).unwrap().at
    }

    fn drag(&mut self, id: &str, pos: Pt) {
        let tool = self.rec.find(self.id).unwrap().tool().clone();
        let def: &prism_core::ToolDef = self.eng.registry().tool(&ToolId(tool.0)).unwrap();
        let ctx = self.eng.tool_ctx(Caller::Plan, &self.rec, self.id).unwrap();
        self.rec.edit(self.eng.registry(), |rec| {
            value(
                def.drag(
                    Caller::Plan,
                    &mut rec
                        .find_mut(self.id)
                        .unwrap()
                        .params_checked_on_drop(self.eng.registry()),
                    &ctx,
                    id,
                    pos,
                ),
            )
        });
    }

    fn get(&self, key: &str) -> f32 {
        self.rec
            .find(self.id)
            .unwrap()
            .params()
            .at_as(&prism_core::ParamPath::key(key))
            .unwrap()
    }

    fn pt(&self, key: &str) -> Pt {
        self.rec
            .find(self.id)
            .unwrap()
            .params()
            .at_as(&prism_core::ParamPath::key(key))
            .unwrap()
    }
}

fn near(a: Pt, b: Pt) -> bool {
    a.dist(b) < 1e-5
}

#[test]
fn radial_handles_sit_on_the_rotated_ellipse_and_drag_it() {
    let eng = engine();
    let center = Pt::new(0.45, 0.35);
    let mut c = Canvas::new(&eng, "bitmvk.mask.radial", |p| {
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
    let place =
        |angle: f32, x: f32, y: f32| rotate(Pt::new(center.x + x, center.y + y), angle, center);
    assert!(near(c.at("width"), place(30.0, 0.2, 0.0)));
    assert!(near(c.at("height"), place(30.0, 0.0, 0.1)));
    assert!(near(c.at("feather"), place(30.0, -0.12, 0.0)));
    assert!(near(c.at("rotation"), place(30.0, 0.0, -0.14)));

    let m = mask(&eng, &c.rec, c.rec.stack()[0].id(), FULL);
    let value = |p: Pt| {
        let (x, y) = ((p.x * W as f32) as u32, (p.y * W as f32) as u32);
        m[(y * W + x) as usize]
    };
    assert!((value(place(30.0, 0.16, 0.0)) - 0.5).abs() < 0.2);
    assert!((value(place(30.0, -0.16, 0.0)) - 0.5).abs() < 0.2);
    assert_eq!(value(place(30.0, 0.22, 0.0)), 0.0);
    assert_eq!(value(place(30.0, 0.0, 0.12)), 0.0);
    assert!(value(place(30.0, 0.1, 0.0)) > 0.99);

    for id in &ids {
        let (pos, before) = (c.at(id), c.handles());
        c.drag(id, pos);
        for (a, b) in c.handles().iter().zip(&before) {
            assert!(near(a.at, b.at), "{id} moved {}", a.id);
        }
    }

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

fn rendered_mask_at(eng: &Engine, rec: &EditRecord, size: Size) -> impl Fn(Pt) -> f32 {
    let m = mask(eng, rec, rec.stack()[0].id(), FULL);
    let long_edge = size.w.max(size.h) as f32;
    move |p: Pt| {
        let (x, y) = ((p.x * long_edge) as u32, (p.y * long_edge) as u32);
        m[(y * size.w + x) as usize]
    }
}

#[test]
fn a_radial_gradients_handles_mark_the_edge_and_the_fade_of_the_mask_it_renders() {
    const JUST_INSIDE: f32 = 0.97;
    const JUST_OUTSIDE: f32 = 1.03;
    let eng = engine();
    let size = Size::new(512, 384);
    let center = Pt::new(0.5, 0.37);
    for (angle, rx, ry, feather, turned_to) in [
        (0.0f32, 0.2f32, 0.12f32, 40.0f32, 75.0f32),
        (30.0, 0.15, 0.25, 80.0, -40.0),
        (117.0, 0.3, 0.1, 60.0, 170.0),
    ] {
        let mut c = Canvas::sized(&eng, size, "bitmvk.mask.radial", |p| {
            p.set("center", center);
            p.set("radius_x", rx);
            p.set("radius_y", ry);
            p.set("angle", angle);
            p.set("feather", feather);
        });
        for turn in [false, true] {
            if turn {
                c.drag(
                    "rotation",
                    rotate(Pt::new(center.x, center.y - 0.3), turned_to, center),
                );
            }
            let value = rendered_mask_at(&eng, &c.rec, size);
            let at_fraction = |id: &str, of: f32| {
                let h = c.at(id);
                Pt::new(
                    center.x + (h.x - center.x) * of,
                    center.y + (h.y - center.y) * of,
                )
            };
            let case = format!("angle {}, turned {turn}", c.get("angle"));
            for id in ["width", "height"] {
                assert_eq!(
                    value(at_fraction(id, JUST_OUTSIDE)),
                    0.0,
                    "{case}: past the {id} handle the mask is off"
                );
                assert!(
                    value(at_fraction(id, JUST_INSIDE)) > 0.0,
                    "{case}: inside the {id} handle the mask is on"
                );
            }
            assert_eq!(
                value(at_fraction("feather", JUST_INSIDE)),
                1.0,
                "{case}: inside the feather handle the mask is full"
            );
            assert!(
                value(at_fraction("feather", JUST_OUTSIDE)) < 1.0,
                "{case}: past the feather handle the mask fades"
            );
        }
    }
}

#[test]
fn linear_handles_move_the_ends_or_the_whole_gradient() {
    let eng = engine();
    let mut c = Canvas::new(&eng, "bitmvk.mask.linear", |p| {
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

#[test]
fn probing_before_the_stack_gives_the_color_the_range_masks_see() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "eyedropper");
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.7f32)
    });
    let pick = Pt::new(20.5 / W as f32, 30.5 / W as f32);
    let color = inst(&eng, &mut rec, "bitmvk.mask.color", |p| {
        p.set("tolerance", 2.0f32)
    });
    let color_id = color.id();
    let id = push_masked(&eng, &mut rec, vec![layer(color, Combine::Add)]);
    let at = (30 * W + 20) as usize;
    let s = sample_working(&eng, &rec, Stage::Before(id), pick).unwrap();
    let set = |rec: &mut EditRecord, c: [f32; 3]| {
        rec.edit(eng.registry(), |rec| {
            rec.find_mut(color_id)
                .unwrap()
                .params_checked_on_drop(eng.registry())
                .set("color", c)
        });
    };
    set(&mut rec, [s[0], s[1], s[2]]);
    let m = mask(&eng, &rec, id, FULL);
    assert_eq!(m[at], 1.0);
    assert_eq!(m[(5 * W + 50) as usize], 0.0, "another color");
    let other_stages = [Stage::After(id), Stage::Before(rec.stack()[0].id())];
    for other in other_stages {
        let o = sample_working(&eng, &rec, other, pick).unwrap();
        set(&mut rec, [o[0], o[1], o[2]]);
        assert_eq!(
            mask(&eng, &rec, id, FULL)[at],
            1.0,
            "{other:?} differs only in exposure, which the colour key ignores"
        );
    }

    let y = rec.working().to_xyz().0[1];
    let index_of = |rgb: [f32; 4]| {
        let l = ((0..3).map(|c| y[c] * rgb[c] as f64).sum::<f64>()).clamp(0.0, 1.0) as f32;
        srgb_encode(l)
    };
    let narrow_around = |l: f32| prism_core::params::RangeVal {
        lo: l - 0.005,
        hi: l + 0.005,
        feather: 0.001,
    };
    let range = inst(&eng, &mut rec, "bitmvk.mask.luminance", |p| {
        p.set("range", narrow_around(index_of(s)))
    });
    let range_id = range.id();
    edit_stack(&eng, &mut rec, id, |m| {
        m.mask.layers = vec![layer(range, Combine::Add)]
    });
    let m = mask(&eng, &rec, id, FULL);
    assert_eq!(m[at], 1.0);
    assert_eq!(m[(45 * W + 60) as usize], 0.0, "another luminance");
    for other in other_stages {
        let o = sample_working(&eng, &rec, other, pick).unwrap();
        rec.edit(eng.registry(), |rec| {
            rec.find_mut(range_id)
                .unwrap()
                .params_checked_on_drop(eng.registry())
                .set("range", narrow_around(index_of(o)))
        });
        assert_eq!(mask(&eng, &rec, id, FULL)[at], 0.0, "{other:?}");
    }
}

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
    const DAB_LEN: usize = prism_core::wgsl::DAB_LEN;
    assert!(far.len() / DAB_LEN > 40, "the line is dabbed");
    assert!(far.len().abs_diff(close.len()) <= DAB_LEN);
    for (a, b) in far
        .as_chunks::<DAB_LEN>()
        .0
        .iter()
        .zip(close.as_chunks::<DAB_LEN>().0)
    {
        assert!((a[0] - b[0]).abs() < 1e-4, "{a:?} vs {b:?}");
    }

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

#[test]
fn an_8_bit_bitmap_reads_back_from_the_gpu_as_exactly_code_over_255() {
    let eng = engine();
    const SIDE: u32 = 16;
    let codes: Vec<u8> = (0..SIDE * SIDE).map(|i| i as u8).collect();
    let mut rec = gray(&eng, "bitmap-codes", Size::new(SIDE, SIDE), 0.5);
    let bitmap = prism_core::tool::Blob {
        width: SIDE,
        height: SIDE,
        channels: 1,
        data: prism_core::tool::BlobData::U8(codes.clone()),
    };
    let src = inst(&eng, &mut rec, prism_core::registry::BITMAP_MASK, |p| {
        p.set("bitmap", ParamValue::Blob(Some(bitmap.content_ref())))
    });
    let ms = masked(&mut rec, "bitmap", vec![layer(src, Combine::Add)], vec![]);
    let id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms));
        rec.put_blob(bitmap);
    });
    let ((size, coverage), _) = eng
        .render(&rec, &Render::final_render(FULL), Coverage(id))
        .unwrap();
    assert_eq!(size, Size::new(SIDE, SIDE));
    let on_cpu: Vec<f32> = codes.iter().map(|&c| c as f32 / u8::MAX as f32).collect();
    assert_eq!(
        coverage, on_cpu,
        "each texel of an 8-bit blob reads back as its code / 255"
    );
}

#[test]
fn a_raw_slider_drag_reuses_the_rasterized_brush_strokes() {
    let eng = engine_with_mosaic_ceiling();
    let size = Size::new(128, 96);
    let ramp = |x: u32, _| 0.1 + 0.5 * x as f32 / size.w as f32;
    let mut rec = add_photo(
        &eng,
        mosaic_source("raw-brush", size, prism_core::io::Cfa::bayer("RGGB"), ramp),
    );
    let ceiling = inst(&eng, &mut rec, MOSAIC_CEILING, |p| p.set("level", 0.9f32));
    let ceiling_id = ceiling.id();
    rec.edit(eng.registry(), |rec| {
        rec.raw_mut().unwrap().tools.push(ceiling)
    });
    let brush = inst(&eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", vec![wave(0, false), wave(1, false)])
    });
    push_masked(&eng, &mut rec, vec![layer(brush, Combine::Add)]);
    let preview = Render::preview(FULL, prism_core::render::NEVER_STALE);
    let (_, cold) = eng.render(&rec, &preview, Encoded).unwrap();
    rec.edit(eng.registry(), |rec| {
        rec.find_mut(ceiling_id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("level", 0.8f32)
    });
    let (_, drag) = eng.render(&rec, &preview, Encoded).unwrap();
    assert!(
        drag.dispatches < cold.dispatches,
        "the drag redevelops and reruns everything but the dab rasterization: {drag:?} vs {cold:?}"
    );
}

#[test]
fn a_mask_overlay_is_its_coverage_coloured_on_the_gpu_at_any_tiling() {
    const COLOR: [u8; 3] = [235, 40, 40];
    const OPACITY: f32 = 0.5;
    let eng = engine();
    let mut rec = gray(&eng, "overlay", Size::new(256, 192), 0.25);
    let l = ellipse(&eng, &mut rec);
    let id = push_masked(&eng, &mut rec, vec![l]);
    let overlay = || prism_core::render::MaskOverlay {
        mask: id,
        color: COLOR,
        opacity: OPACITY,
    };
    for max_tile in [4096, 64] {
        eng.set_max_tile(max_tile);
        let (coverage, _) = mask_stats(&eng, &rec, id, FULL);
        let (tex, stats) = eng
            .render(
                &rec,
                &Render::preview(FULL, prism_core::render::NEVER_STALE),
                overlay(),
            )
            .unwrap();
        assert_eq!(stats.tiles > 1, max_tile == 64, "{stats:?}");
        let size = eng.render_size(Caller::Plan, &rec, FULL).unwrap();
        assert_eq!((tex.width(), tex.height()), (size.w, size.h));
        let rgba = prism_core::gpu::read_texture_raw(eng.gpu(), &tex).unwrap();
        const ONE_CODE_GPUS_LOSE_EXPORTING_FRAGMENTS_AS_F16: u8 = 1;
        for (i, (px, c)) in rgba.as_chunks::<4>().0.iter().zip(&coverage).enumerate() {
            let alpha = (c.clamp(0.0, 1.0) * OPACITY * u8::MAX as f32).round() as u8;
            assert_eq!(px[..3], COLOR, "px {i} for coverage {c}");
            assert!(
                px[3].abs_diff(alpha) <= ONE_CODE_GPUS_LOSE_EXPORTING_FRAGMENTS_AS_F16,
                "px {i} for coverage {c}: alpha {} for {alpha}",
                px[3]
            );
        }
        assert!(coverage.iter().any(|c| *c > 0.5) && coverage.iter().any(|c| *c < 0.01));
    }
}

fn smootherstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * t * (t * (6.0 * t - 15.0) + 10.0)
}

fn smoothstep(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[test]
fn linear_and_radial_gradients_meet_full_and_none_without_a_curvature_corner() {
    let eng = engine();
    let (w, h) = (1000u32, 200u32);
    let mut rec = gray(&eng, "quintic", Size::new(w, h), 0.25);
    let ramp = inst(&eng, &mut rec, "bitmvk.mask.linear", |p| {
        p.set("start", Pt::new(0.2, 0.1));
        p.set("end", Pt::new(0.8, 0.1));
    });
    let id = push_masked(&eng, &mut rec, vec![layer(ramp, Combine::Add)]);
    let m = mask(&eng, &rec, id, FULL);
    let t_of = |x: u32| ((x as f32 + 0.5) / w as f32 - 0.2) / 0.6;
    for x in 0..w {
        let got = m[(h / 2 * w + x) as usize];
        let want = 1.0 - smootherstep(t_of(x));
        assert!(
            (got - want).abs() < 1e-4,
            "linear at x {x}: {got} vs {want}"
        );
    }
    let near_the_start = 1.0 - m[(h / 2 * w + 230) as usize];
    assert!(
        near_the_start < 0.2 * smoothstep(t_of(230)),
        "the fade starts flat: {near_the_start} gone at t {}",
        t_of(230)
    );

    let disc = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.1));
        p.set("radius_x", 0.3f32);
        p.set("radius_y", 0.3f32);
        p.set("feather", 100.0f32);
    });
    edit_stack(&eng, &mut rec, id, |m| {
        m.mask.layers = vec![layer(disc, Combine::Add)]
    });
    let m = mask(&eng, &rec, id, FULL);
    for x in 0..w {
        let r = ((x as f32 + 0.5) / w as f32 - 0.5).abs() / 0.3;
        let got = m[(h / 2 * w + x) as usize];
        let want = 1.0 - smootherstep(r);
        assert!(
            (got - want).abs() < 1e-3,
            "radial at x {x}: {got} vs {want}"
        );
    }
}

fn partial_run_lengths(row: &[f32]) -> Vec<usize> {
    let mut runs = Vec::new();
    let mut run = 0;
    for v in row {
        if *v > 0.02 && *v < 0.98 {
            run += 1;
        } else if run > 0 {
            runs.push(run);
            run = 0;
        }
    }
    runs
}

#[test]
fn feather_zero_edges_are_antialiased_at_any_scale() {
    let eng = engine();
    let (w, h) = (1600u32, 400u32);
    let mut rec = gray(&eng, "hard-edges", Size::new(w, h), 0.25);
    let between_pixels = 1.5 / w as f32;
    let disc = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set(
            "center",
            Pt::new(0.5 + between_pixels, 0.125 + between_pixels),
        );
        p.set("radius_x", 0.2f32);
        p.set("radius_y", 0.05f32);
        p.set("feather", 0.0f32);
    });
    let id = push_masked(&eng, &mut rec, vec![layer(disc, Combine::Add)]);
    let step = inst(&eng, &mut rec, "bitmvk.mask.linear", |p| {
        p.set("start", Pt::new(0.4, 0.1 + between_pixels));
        p.set("end", Pt::new(0.4, 0.1 + between_pixels));
    });
    for scale in [1.0f32, 0.25] {
        let req = RenderRequest::full(RenderScale::new(scale));
        let (rw, rh) = ((w as f32 * scale) as usize, (h as f32 * scale) as usize);
        let m = mask(&eng, &rec, id, req);
        let middle = &m[rh / 2 * rw..(rh / 2 + 1) * rw];
        let runs = partial_run_lengths(middle);
        assert_eq!(
            runs.len(),
            2,
            "scale {scale}: one soft run at each edge: {runs:?}"
        );
        assert!(
            runs.iter().all(|r| (1..=3).contains(r)),
            "scale {scale}: {runs:?}"
        );
        let column: Vec<f32> = (0..rh).map(|y| m[y * rw + rw / 2]).collect();
        let runs = partial_run_lengths(&column);
        assert!(
            runs.iter().all(|r| (1..=3).contains(r)),
            "scale {scale}, thin axis: {runs:?}"
        );
    }
    edit_stack(&eng, &mut rec, id, |m| {
        m.mask.layers = vec![layer(step, Combine::Add)]
    });
    for scale in [1.0f32, 0.25] {
        let req = RenderRequest::full(RenderScale::new(scale));
        let rw = (w as f32 * scale) as usize;
        let m = mask(&eng, &rec, id, req);
        assert!(m.iter().all(|v| v.is_finite() && (0.0..=1.0).contains(v)));
        let column: Vec<f32> = (0..(h as f32 * scale) as usize)
            .map(|y| m[y * rw + 10])
            .collect();
        let runs = partial_run_lengths(&column);
        assert_eq!(
            runs.len(),
            1,
            "scale {scale}: a collapsed gradient is one soft step: {runs:?}"
        );
        assert!((1..=3).contains(&runs[0]), "scale {scale}: {runs:?}");
    }
}

fn step_under_a_feather(
    eng: &Engine,
    size: Size,
    radius: f32,
    edge_aware: bool,
) -> (Photo, InstanceId) {
    let mut rec = gray(eng, "feather-step", size, 0.25);
    let edge = inst(eng, &mut rec, "bitmvk.mask.linear", |p| {
        p.set("start", Pt::new(0.4, 0.3));
        p.set("end", Pt::new(0.4 + 1e-5, 0.3));
    });
    let id = push_masked(eng, &mut rec, vec![layer(edge, Combine::Add)]);
    let feather = inst(eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", radius);
        p.set("edge_aware", edge_aware);
    });
    edit_stack(eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
    (rec, id)
}

#[test]
fn a_wide_feather_curves_as_smoothly_as_the_exact_blur() {
    let size = Size::new(1600, 400);
    for radius in [24.0f32, 60.0, 200.0] {
        let eng = engine();
        let (rec, id) = step_under_a_feather(&eng, size, radius, false);
        let m = mask(&eng, &rec, id, FULL);
        let sigma = radius * 0.5;
        let row = &m[(200 * size.w) as usize..(201 * size.w) as usize];
        let edge_px = 0.4 * 1600.0;
        let mut worst = 0.0f32;
        let mut peak = 0.0f32;
        for x in (edge_px - 2.0 * sigma) as usize..(edge_px + 2.0 * sigma) as usize {
            let d = (x as f32 + 0.5 - edge_px) / sigma;
            let exact =
                d * (-0.5 * d * d).exp() / (2.0 * std::f32::consts::PI).sqrt() / (sigma * sigma);
            let rendered = row[x - 1] - 2.0 * row[x] + row[x + 1];
            worst = worst.max((rendered - exact).abs());
            peak = peak.max(exact.abs());
        }
        assert!(
            worst < 0.15 * peak,
            "radius {radius}: curvature off by {worst} against a peak of {peak}"
        );
    }
}

fn photo_with_an_edge(eng: &Engine, size: Size, edge_x: u32) -> Photo {
    add_photo(
        eng,
        rgb_source("guided-edge", size, move |x, _| {
            if x < edge_x { [0.05; 3] } else { [0.6; 3] }
        }),
    )
}

#[test]
fn an_edge_aware_feather_moves_an_overshooting_mask_edge_onto_the_photo_edge_and_tiles_exactly() {
    let size = Size::new(1600, 400);
    let (photo_edge, painted_edge) = (800u32, 786u32);
    let build = |eng: &Engine, edge_aware: bool| {
        let mut rec = photo_with_an_edge(eng, size, photo_edge);
        let at = painted_edge as f32 / size.w as f32;
        let bright_side = inst(eng, &mut rec, "bitmvk.mask.linear", |p| {
            p.set("start", Pt::new(at + 1e-5, 0.1));
            p.set("end", Pt::new(at, 0.1));
        });
        let id = push_masked(eng, &mut rec, vec![layer(bright_side, Combine::Add)]);
        let feather = inst(eng, &mut rec, "bitmvk.mask.feather", |p| {
            p.set("radius", 40.0f32);
            p.set("edge_aware", edge_aware);
        });
        edit_stack(eng, &mut rec, id, |m| m.mask.modifiers.push(feather));
        (rec, id)
    };
    let eng = engine();
    let (rec, id) = build(&eng, true);
    let guided = mask(&eng, &rec, id, FULL);
    let (plain_rec, plain_id) = build(&eng, false);
    let plain = mask(&eng, &plain_rec, plain_id, FULL);
    let at = |m: &[f32], x: u32| m[(200 * size.w + x) as usize];
    let jump = |m: &[f32]| at(m, photo_edge + 3) - at(m, photo_edge - 4);
    assert!(
        jump(&guided) > 0.3 && jump(&guided) > 3.0 * jump(&plain),
        "across the photo edge the guided mask jumps {} and the plain one {}",
        jump(&guided),
        jump(&plain)
    );
    let bright = (photo_edge + 3..photo_edge + 120)
        .map(|x| at(&guided, x))
        .fold(1.0, f32::min);
    assert!(bright > 0.9, "the bright side stays selected: {bright}");
    let far_dark = (0..photo_edge - 120)
        .map(|x| at(&guided, x))
        .fold(0.0, f32::max);
    assert!(
        far_dark < 0.02,
        "the dark side away from the edge stays out: {far_dark}"
    );
    let tiled = engine();
    tiled.set_max_tile(512);
    let (tiled_rec, tiled_id) = build(&tiled, true);
    let (t, stats) = mask_stats(&tiled, &tiled_rec, tiled_id, FULL);
    assert!(stats.tiles > 1, "{stats:?}");
    assert!(
        diff(&t, &guided) < 1e-6,
        "tiled differs by {}",
        diff(&t, &guided)
    );
}

const PAINTED_SIZE: Size = Size::new(512, 256);

fn painted(eng: &Engine, strokes: &[Stroke]) -> Vec<f32> {
    let mut rec = gray(eng, "painted", PAINTED_SIZE, 0.25);
    let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", strokes.to_vec())
    });
    let id = push_masked(eng, &mut rec, vec![layer(brush, Combine::Add)]);
    mask(eng, &rec, id, FULL)
}

fn line_stroke(points: &[Pt], radius: f32, feather: f32, flow: f32) -> Stroke {
    Stroke {
        points: points
            .iter()
            .map(|&at| StrokePoint { at, pressure: 1.0 })
            .collect(),
        radius,
        hardness: 1.0 - feather / 100.0,
        flow,
        erase: false,
    }
}

fn dab_centres(stroke: &Stroke) -> Vec<Pt> {
    prism_core::wgsl::stroke_dabs([stroke])
        .as_chunks::<{ prism_core::wgsl::DAB_LEN }>()
        .0
        .iter()
        .map(|d| Pt::new(d[0], d[1]))
        .collect()
}

fn distance_to_polyline(p: Pt, line: &[Pt]) -> f32 {
    let to_segment = |a: Pt, b: Pt| {
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len2 = dx * dx + dy * dy;
        let t = if len2 > 0.0 {
            (((p.x - a.x) * dx + (p.y - a.y) * dy) / len2).clamp(0.0, 1.0)
        } else {
            0.0
        };
        p.dist(Pt::new(a.x + dx * t, a.y + dy * t))
    };
    line.windows(2)
        .map(|w| to_segment(w[0], w[1]))
        .fold(to_segment(line[0], line[0]), f32::min)
}

fn worst_miss_of_the_falloff_of_the_distance(
    eng: &Engine,
    stroke: &Stroke,
    distance_slack_px: f32,
) -> (f32, Pt) {
    let px_per_pt = PAINTED_SIZE.w as f32;
    let falloff = BrushFalloff::of(stroke.radius, stroke.hardness, stroke.flow, px_per_pt);
    let centres = dab_centres(stroke);
    let m = painted(eng, std::slice::from_ref(stroke));
    let w = PAINTED_SIZE.w as usize;
    m.iter()
        .enumerate()
        .map(|(i, v)| {
            let p = Pt::new(
                ((i % w) as f32 + 0.5) / px_per_pt,
                ((i / w) as f32 + 0.5) / px_per_pt,
            );
            let distance = distance_to_polyline(p, &centres);
            let slack = distance_slack_px / px_per_pt;
            let least = falloff.coverage((distance + slack) / stroke.radius);
            let most = falloff.coverage((distance - slack).max(0.0) / stroke.radius);
            ((least - v).max(v - most).max(0.0), p)
        })
        .fold(
            (0.0, Pt::new(0.0, 0.0)),
            |a, b| if b.0 > a.0 { b } else { a },
        )
}

#[test]
fn a_straight_stroke_paints_the_falloff_of_the_distance_to_it_with_round_ends_at_any_feather_and_flow()
 {
    const MOST_OFF_THE_FALLOFF: f32 = 0.004;
    let eng = engine();
    let line = [Pt::new(0.12, 0.21), Pt::new(0.83, 0.3)];
    for feather in [0.0, 10.0, 50.0, 100.0] {
        for flow in [1.0, 0.5, 0.1] {
            for points in [&line[..], &line[..1]] {
                let stroke = line_stroke(points, 0.09, feather, flow);
                let (miss, at) = worst_miss_of_the_falloff_of_the_distance(&eng, &stroke, 0.0);
                assert!(
                    miss < MOST_OFF_THE_FALLOFF,
                    "feather {feather} flow {flow} over {} points: {miss} off at {at:?}",
                    points.len()
                );
            }
        }
    }
}

#[test]
fn a_curving_stroke_paints_the_falloff_of_the_distance_to_it_within_a_quarter_of_a_pixel() {
    const MOST_OFF_THE_FALLOFF_WHERE_SEGMENTS_OVERLAP_INSIDE_THE_CURVE: f32 = 0.008;
    const EDGE_SHIFT_PX_ON_A_CURVE_TWO_AND_A_HALF_RADII_TIGHT: f32 = 0.25;
    let eng = engine();
    let arc: Vec<Pt> = (0..=40)
        .map(|i| {
            let angle = std::f32::consts::PI * i as f32 / 40.0;
            Pt::new(0.5 + 0.2 * angle.cos(), 0.08 + 0.2 * angle.sin())
        })
        .collect();
    for feather in [0.0, 10.0, 50.0, 100.0] {
        let stroke = line_stroke(&arc, 0.08, feather, 0.7);
        let (miss, at) = worst_miss_of_the_falloff_of_the_distance(
            &eng,
            &stroke,
            EDGE_SHIFT_PX_ON_A_CURVE_TWO_AND_A_HALF_RADII_TIGHT,
        );
        assert!(
            miss < MOST_OFF_THE_FALLOFF_WHERE_SEGMENTS_OVERLAP_INSIDE_THE_CURVE,
            "feather {feather}: {miss} off at {at:?}"
        );
    }
}

#[test]
fn a_feather_zero_brush_edge_is_antialiased_over_a_pixel_or_two() {
    let eng = engine();
    let stroke = line_stroke(&[Pt::new(0.1, 0.25), Pt::new(0.9, 0.25)], 0.1, 0.0, 1.0);
    let m = painted(&eng, &[stroke]);
    let w = PAINTED_SIZE.w as usize;
    let column: Vec<f32> = (0..PAINTED_SIZE.h as usize)
        .map(|y| m[y * w + w / 2])
        .collect();
    let partly = column.iter().filter(|v| (0.05..0.95).contains(*v)).count();
    assert!(
        (2..=6).contains(&partly),
        "{partly} partly painted rows in {column:?}"
    );
    assert!(column.iter().any(|v| *v > 0.999) && column.contains(&0.0));
}

fn stroke_beside_the_edge() -> Stroke {
    line_stroke(&[Pt::new(0.53, 0.1), Pt::new(0.53, 0.4)], 0.06, 50.0, 1.0)
}

fn auto_masked_stroke(eng: &Engine, auto_mask: bool) -> (Photo, InstanceId) {
    const AUTO_MASK_SIZE: Size = Size::new(640, 320);
    let mut rec = photo_with_an_edge(eng, AUTO_MASK_SIZE, AUTO_MASK_SIZE.w / 2);
    let brush = inst(eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("strokes", vec![stroke_beside_the_edge()]);
        p.set("auto_mask", auto_mask);
    });
    let id = push_masked(eng, &mut rec, vec![layer(brush, Combine::Add)]);
    (rec, id)
}

#[test]
fn an_auto_mask_brush_paints_only_what_looks_like_the_image_under_its_centre_and_tiles_exactly() {
    let eng = engine();
    let at = |m: &[f32], x: f32| m[160 * 640 + (x * 640.0) as usize];
    let (plain, plain_id) = auto_masked_stroke(&eng, false);
    let painted_over_the_edge = mask(&eng, &plain, plain_id, FULL);
    let (rec, id) = auto_masked_stroke(&eng, true);
    let followed = mask(&eng, &rec, id, FULL);
    assert!(at(&painted_over_the_edge, 0.49) > 0.5);
    assert!(at(&followed, 0.49) < 0.02, "{}", at(&followed, 0.49));
    assert!(at(&followed, 0.51) > 0.9, "{}", at(&followed, 0.51));
    assert!(
        (at(&followed, 0.53) - at(&painted_over_the_edge, 0.53)).abs() < 1e-4,
        "the side like the seed is painted as without auto mask"
    );

    let tiled = engine();
    tiled.set_max_tile(256);
    let (rec_tiled, id_tiled) = auto_masked_stroke(&tiled, true);
    let (in_tiles, stats) = mask_stats(&tiled, &rec_tiled, id_tiled, FULL);
    assert!(stats.tiles > 1, "{stats:?}");
    let d = diff(&in_tiles, &followed);
    assert!(d < 1e-6, "tiles differ by {d}");
}

#[test]
fn an_auto_mask_brush_spends_one_loop_iteration_on_each_dab_over_a_pixel() {
    let dabs = dab_centres(&stroke_beside_the_edge()).len() as u32;
    let frugal = engine_allowing_loop_iterations("bitmvk.mask.brush", dabs);
    let (rec_frugal, id_frugal) = auto_masked_stroke(&frugal, true);
    let free = engine_whose_renders_repeat_bit_for_bit();
    let (rec, id) = auto_masked_stroke(&free, true);
    assert!(
        mask(&frugal, &rec_frugal, id_frugal, FULL) == mask(&free, &rec, id, FULL),
        "following the image needs more than a loop iteration for each of the {dabs} dabs"
    );
}

#[test]
fn an_auto_mask_brush_rasterizes_again_when_the_image_under_it_changes() {
    let dispatches_after_editing_below = |auto_mask: bool| {
        let eng = engine();
        let (mut rec, id) = auto_masked_stroke(&eng, auto_mask);
        mask(&eng, &rec, id, FULL);
        let tone = exposure(&eng, &mut rec);
        rec.edit(eng.registry(), |rec| {
            rec.insert(prism_core::Place::Stack, 0, tone)
        });
        let (cached, s) = mask_stats(&eng, &rec, id, FULL);
        eng.clear_caches();
        let d = diff(&cached, &mask(&eng, &rec, id, FULL));
        assert!(
            d < 1e-6,
            "auto mask {auto_mask}: cached differs from rebuilt by {d}"
        );
        s.dispatches
    };
    let reused = dispatches_after_editing_below(false);
    let rasterized = dispatches_after_editing_below(true);
    assert!(rasterized > reused, "{rasterized} vs {reused}");
}
