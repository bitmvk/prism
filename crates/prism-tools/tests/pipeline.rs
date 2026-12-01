//! End-to-end GPU tests of the core with the built-in tools.

mod common;
use common::*;
use prism_core::edit::StackEntry;
use prism_core::engine::ProbePoint;
use prism_core::{Combine, Pt, Rect, RenderRequest};

#[test]
fn empty_stack_roundtrips_8bit_srgb_exactly() {
    let eng = engine();
    let rec = pattern_record(&eng, "rt");
    let out = render(&eng, &rec);
    let src = pattern_u8();
    for (i, p) in out.data.iter().enumerate() {
        for c in 0..4 {
            assert_eq!(
                (p[c] * 255.0).round() as u8,
                src[i][c],
                "pixel {i} channel {c}"
            );
        }
    }
}

#[test]
fn exposure_plus_one_doubles_linear_light() {
    let eng = engine();
    let mut rec = flat_record(&eng, "exp", 0.18);
    let id = push(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 1.0f32)
    });
    let before = eng
        .probe(&rec, ProbePoint::Before(id), Pt::new(0.5, 0.3))
        .unwrap()
        .rgba;
    let after = eng
        .probe(&rec, ProbePoint::After(id), Pt::new(0.5, 0.3))
        .unwrap()
        .rgba;
    for c in 0..3 {
        assert!(
            (after[c] / before[c] - 2.0).abs() < 2e-3,
            "{before:?} → {after:?}"
        );
    }
}

#[test]
fn default_params_are_identity() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "id-base"));
    let not_identity = ["builtin.tonemap", "builtin.gradient_map"];
    let tools: Vec<String> = eng
        .registry()
        .tools()
        .filter(|d| {
            d.output == prism_core::tool::ToolOutput::Image
                && d.input == prism_core::tool::InputKind::Rgb
        })
        .map(|d| d.id.0.clone())
        .filter(|id| !not_identity.contains(&id.as_str()))
        .collect();
    assert!(tools.len() >= 14, "{tools:?}");
    for t in tools {
        let mut rec = pattern_record(&eng, "id-base");
        push(&eng, &mut rec, &t, |_| {});
        let d = max_diff(&base, &render(&eng, &rec));
        assert!(
            d <= 1.0 / 255.0 + 1e-6,
            "{t}: default params changed the image by {d}"
        );
    }
}

#[test]
fn consecutive_pixel_tools_fuse_into_one_pass() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "fuse");
    push(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 0.5f32)
    });
    push(&eng, &mut rec, "builtin.tone", |p| {
        p.set("contrast", 30.0f32)
    });
    push(&eng, &mut rec, "builtin.presence", |p| {
        p.set("saturation", 20.0f32)
    });
    let (_, s) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(s.pixel_units, 1);

    // The fused result equals running the tools one by one (probe after each).
    let mut split = pattern_record(&eng, "fuse");
    push(&eng, &mut split, "builtin.exposure", |p| {
        p.set("exposure", 0.5f32)
    });
    // Sharpen at amount 0 is identity but not skipped (its radius is changed), so it
    // breaks fusion without changing pixels.
    push(&eng, &mut split, "builtin.sharpen", |p| {
        p.set("radius", 2.0f32)
    });
    push(&eng, &mut split, "builtin.tone", |p| {
        p.set("contrast", 30.0f32)
    });
    push(&eng, &mut split, "builtin.presence", |p| {
        p.set("saturation", 20.0f32)
    });
    let (b, s2) = eng.render_pixels(&split, RenderRequest::full(1.0)).unwrap();
    assert_eq!(s2.pixel_units, 2);
    let (a, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(max_diff(&a, &b) <= 1.0 / 255.0 + 1e-6);
}

#[test]
fn consecutive_geometry_resamples_once() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geo");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.6, 0.4)),
        );
    });
    let (out, s) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(s.resamples, 1);
    assert_eq!((out.size.w, out.size.h), (32, 19));

    let mut split = pattern_record(&eng, "geo");
    push(&eng, &mut split, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut split, "builtin.exposure", |p| {
        p.set("exposure", 0.5f32)
    });
    push(&eng, &mut split, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.6, 0.4)),
        );
    });
    let (_, s2) = eng.render_pixels(&split, RenderRequest::full(1.0)).unwrap();
    assert_eq!(s2.resamples, 2);
}

#[test]
fn crop_and_flip_move_pixels_correctly() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "cf"));
    let mut rec = pattern_record(&eng, "cf");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "flip_h", true);
    });
    let flipped = render(&eng, &rec);
    for y in [0, 10, 47] {
        for x in [0, 5, 63] {
            assert_eq!(px(&flipped, x, y), px(&base, W - 1 - x, y), "({x},{y})");
        }
    }
    let mut rec = pattern_record(&eng, "cf");
    // Crop to source pixels 16..48 × 8..40 (Pt = px / 64).
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.25, 0.125), Pt::new(0.75, 0.625)),
        );
    });
    let cropped = render(&eng, &rec);
    assert_eq!((cropped.size.w, cropped.size.h), (32, 32));
    assert_eq!(px(&cropped, 0, 0), px(&base, 16, 8));
    assert_eq!(px(&cropped, 31, 31), px(&base, 47, 39));
}

#[test]
fn radial_ministack_only_changes_inside_the_mask() {
    let eng = engine();
    let mut rec = flat_record(&eng, "radial", 0.18);
    let base = render(&eng, &rec);
    let src = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.375));
        p.set("radius_x", 0.1f32);
        p.set("radius_y", 0.1f32);
        p.set("feather", 10.0f32);
    });
    let exp = inst(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "spot",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.stack.push(StackEntry::Masked(ms));
    let out = render(&eng, &rec);
    assert!(
        px(&out, 32, 24)[0] > px(&base, 32, 24)[0] + 0.2,
        "center brightened"
    );
    assert_eq!(px(&out, 2, 2), px(&base, 2, 2), "corner untouched");
}

#[test]
fn nested_ministacks_intersect() {
    let eng = engine();
    let mut rec = flat_record(&eng, "nest", 0.18);
    let base = render(&eng, &rec);
    // Outer: left half (linear gradient fading around x = 0.5). Inner: a disc on the
    // left-right boundary. Only the overlap (left part of the disc) changes.
    let outer_src = inst(&eng, &mut rec, "builtin.mask.linear", |p| {
        p.set("start", Pt::new(0.49, 0.3));
        p.set("end", Pt::new(0.51, 0.3));
    });
    let inner_src = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.375));
        p.set("radius_x", 0.2f32);
        p.set("radius_y", 0.2f32);
        p.set("feather", 1.0f32);
    });
    let exp = inst(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 2.0f32)
    });
    let inner = masked(
        &mut rec,
        "inner",
        vec![layer(inner_src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    let outer = masked(
        &mut rec,
        "outer",
        vec![layer(outer_src, Combine::Add)],
        vec![StackEntry::Masked(inner)],
    );
    rec.stack.push(StackEntry::Masked(outer));
    let out = render(&eng, &rec);
    assert!(
        px(&out, 26, 24)[0] > px(&base, 26, 24)[0] + 0.2,
        "left of center, inside disc: changed"
    );
    assert_eq!(
        px(&out, 38, 24),
        px(&base, 38, 24),
        "right of center, inside disc: unchanged"
    );
    assert_eq!(
        px(&out, 2, 24),
        px(&base, 2, 24),
        "left, outside disc: unchanged"
    );
}

#[test]
fn mask_combine_is_photoshop_style() {
    let eng = engine();
    let mut rec = flat_record(&eng, "sub", 0.18);
    let base = render(&eng, &rec);
    // Soft disc: full inside, ~0.5 coverage around 10 px from the center.
    let disc = |eng: &prism_core::Engine, rec: &mut prism_core::EditRecord| {
        inst(eng, rec, "builtin.mask.radial", |p| {
            p.set("center", Pt::new(0.5, 0.375));
            p.set("feather", 50.0f32);
        })
    };
    let run = |rec: &mut prism_core::EditRecord, combine: Combine, invert: bool| {
        let (a, b) = (disc(&eng, rec), disc(&eng, rec));
        let exp = inst(&eng, rec, "builtin.exposure", |p| p.set("exposure", 2.0f32));
        let mut ms = masked(
            rec,
            "m",
            vec![layer(a, Combine::Add), layer(b, combine)],
            vec![StackEntry::Tool(exp)],
        );
        ms.mask.invert = invert;
        rec.stack = vec![StackEntry::Masked(ms)];
        render(&eng, rec)
    };
    let gain = |out: &prism_core::engine::Pixels, x| px(out, x, 24)[0] - px(&base, x, 24)[0];

    // A − A = a·(1 − a): nothing where a = 1, a soft residual on the feathered edge.
    let sub = run(&mut rec, Combine::Subtract, false);
    assert_eq!(
        px(&sub, 32, 24),
        px(&base, 32, 24),
        "fully selected center is removed"
    );
    assert!(
        gain(&sub, 42) > 0.02,
        "feathered edge keeps a residual: {}",
        gain(&sub, 42)
    );

    // A ∩ A = a²: same center, weaker edge than A alone (A + A = max = A).
    let add = run(&mut rec, Combine::Add, false);
    let int = run(&mut rec, Combine::Intersect, false);
    assert!((gain(&int, 32) - gain(&add, 32)).abs() < 1e-6);
    assert!(
        gain(&int, 42) < gain(&add, 42) - 0.02,
        "{} vs {}",
        gain(&int, 42),
        gain(&add, 42)
    );

    // Inverting A − A selects the center fully.
    let inv = run(&mut rec, Combine::Subtract, true);
    assert!(gain(&inv, 32) > 0.2);
}

#[test]
fn luminance_range_mask_follows_the_image_below_it() {
    let eng = engine();
    // 0.05 linear ≈ 0.25 encoded: just at the range's lower edge (0.3..0.7 with feather 0.02).
    let mut rec = flat_record(&eng, "lum", 0.05);
    let exp_below = push(&eng, &mut rec, "builtin.exposure", |_| {});
    let src = inst(&eng, &mut rec, "builtin.mask.luminance", |p| {
        p.set(
            "range",
            prism_core::params::RangeVal {
                lo: 0.3,
                hi: 0.7,
                feather: 0.02,
            },
        )
    });
    let sat = inst(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 1.0f32)
    });
    let ms = masked(
        &mut rec,
        "mids",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(sat)],
    );
    let ms_id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));
    let probe = |rec: &prism_core::EditRecord| {
        let b = eng
            .probe(rec, ProbePoint::Before(ms_id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba[1];
        let a = eng
            .probe(rec, ProbePoint::After(ms_id), Pt::new(0.5, 0.3))
            .unwrap()
            .rgba[1];
        a / b
    };
    assert!(
        (probe(&rec) - 1.0).abs() < 1e-3,
        "dark image: outside the range"
    );
    // Brighten the image below the mask: now it is midtone, so the mask selects it.
    rec.find_mut(exp_below)
        .unwrap()
        .params
        .set("exposure", 2.0f32);
    assert!(
        (probe(&rec) - 2.0).abs() < 1e-2,
        "brightened image: inside the range"
    );
}

#[test]
fn brush_strokes_from_the_stroke_callback() {
    use prism_core::tool::{Phase, PointerKind, StrokeEvent};
    let eng = engine();
    let mut rec = flat_record(&eng, "brush", 0.18);
    let base = render(&eng, &rec);
    let mut src = inst(&eng, &mut rec, "builtin.mask.brush", |p| {
        p.set("size", 0.05f32);
        p.set("hardness", 80.0f32);
    });
    let def = eng.registry().tool(&src.tool).unwrap().clone();
    let stroke = def.callbacks.stroke.clone().unwrap();
    let ctx = prism_core::tool::Ctx {
        scale: 1.0,
        source_size: prism_core::Size::new(W, H),
        frame: Rect::from_size(1.0, 0.75),
    };
    for (phase, x) in [(Phase::Begin, 0.2), (Phase::Move, 0.5), (Phase::End, 0.5)] {
        let ev = StrokeEvent {
            phase,
            at: Pt::new(x, 0.375),
            pressure: 1.0,
            tilt: None,
            pointer: PointerKind::Stylus,
        };
        stroke(&mut src.params, &ctx, ev);
    }
    let exp = inst(&eng, &mut rec, "builtin.exposure", |p| {
        p.set("exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "brush",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.stack.push(StackEntry::Masked(ms));
    let out = render(&eng, &rec);
    assert!(
        px(&out, 22, 24)[0] > px(&base, 22, 24)[0] + 0.2,
        "on the stroke"
    );
    assert_eq!(px(&out, 50, 24), px(&base, 50, 24), "past the stroke end");
    assert_eq!(px(&out, 22, 2), px(&base, 22, 2), "above the stroke");
}
