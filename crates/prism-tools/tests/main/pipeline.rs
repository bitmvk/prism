use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::StackEntry;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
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
    let id = push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let before = sample_working(&eng, &rec, Stage::Before(id), Pt::new(0.5, 0.3)).unwrap();
    let after = sample_working(&eng, &rec, Stage::After(id), Pt::new(0.5, 0.3)).unwrap();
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
    let not_identity = ["bitmvk.gradient_map", "bitmvk.monochrome"];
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
    assert!(tools.len() >= 10, "{tools:?}");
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
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -20.0f32)
    });
    let (_, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s.pixel_units, 1);

    let mut split = pattern_record(&eng, "fuse");
    push(&eng, &mut split, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut split, "bitmvk.sharpen", |p| {
        p.set("radius", 2.0f32)
    });
    push(&eng, &mut split, "bitmvk.vignette", |p| {
        p.set("amount", -20.0f32)
    });
    let (b, s2) = eng
        .render(
            &split,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s2.pixel_units, 2);
    let (a, _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(max_diff(&a, &b) <= 1.0 / 255.0 + 1e-6);
}

#[test]
fn consecutive_geometry_resamples_once() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geo");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.6, 0.4)),
        );
    });
    let (out, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s.resamples, 1);
    assert_eq!((out.size.w, out.size.h), (32, 19));

    let mut split = pattern_record(&eng, "geo");
    push(&eng, &mut split, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 5.0f32);
    });
    push(&eng, &mut split, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    push(&eng, &mut split, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.6, 0.4)),
        );
    });
    let (_, s2) = eng
        .render(
            &split,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(s2.resamples, 2);
}

#[test]
fn crop_and_flip_move_pixels_correctly() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let base = render(&eng, &pattern_record(&eng, "cf"));
    let mut rec = pattern_record(&eng, "cf");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "crop", "flip_h", true);
    });
    let flipped = render(&eng, &rec);
    for y in [0, 10, 47] {
        for x in [0, 5, 63] {
            assert_eq!(px(&flipped, x, y), px(&base, W - 1 - x, y), "({x},{y})");
        }
    }
    let mut rec = pattern_record(&eng, "cf");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("free"),
        );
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
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = flat_record(&eng, "radial", 0.18);
    let base = render(&eng, &rec);
    let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.375));
        p.set("radius_x", 0.1f32);
        p.set("radius_y", 0.1f32);
        p.set("feather", 10.0f32);
    });
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "spot",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let out = render(&eng, &rec);
    assert!(
        px(&out, 32, 24)[0] > px(&base, 32, 24)[0] + 0.2,
        "center brightened"
    );
    assert_eq!(px(&out, 2, 2), px(&base, 2, 2), "corner untouched");
}

#[test]
fn nested_ministacks_intersect() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = flat_record(&eng, "nest", 0.18);
    let base = render(&eng, &rec);
    let outer_src = inst(&eng, &mut rec, "bitmvk.mask.linear", |p| {
        p.set("start", Pt::new(0.49, 0.3));
        p.set("end", Pt::new(0.51, 0.3));
    });
    let inner_src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", Pt::new(0.5, 0.375));
        p.set("radius_x", 0.2f32);
        p.set("radius_y", 0.2f32);
        p.set("feather", 1.0f32);
    });
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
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
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(outer))
    });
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
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = flat_record(&eng, "sub", 0.18);
    let base = render(&eng, &rec);
    let disc = |eng: &prism_core::Engine, rec: &mut prism_core::EditRecord| {
        inst(eng, rec, "bitmvk.mask.radial", |p| {
            p.set("center", Pt::new(0.5, 0.375));
            p.set("feather", 50.0f32);
        })
    };
    let run = |rec: &mut prism_core::EditRecord, combine: Combine, invert: bool| {
        let (a, b) = (disc(&eng, rec), disc(&eng, rec));
        let exp = inst(&eng, rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", 2.0f32)
        });
        let mut ms = masked(
            rec,
            "m",
            vec![layer(a, Combine::Add), layer(b, combine)],
            vec![StackEntry::Tool(exp)],
        );
        ms.mask.invert = invert;
        rec.edit(eng.registry(), |rec| {
            rec.set_stack(vec![StackEntry::Masked(ms)])
        });
        render(&eng, rec)
    };
    let gain = |out: &prism_core::render::Pixels<prism_core::render::EncodedIn>, x| {
        px(out, x, 24)[0] - px(&base, x, 24)[0]
    };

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

    let add = run(&mut rec, Combine::Add, false);
    let int = run(&mut rec, Combine::Intersect, false);
    assert!((gain(&int, 32) - gain(&add, 32)).abs() < 1e-6);
    assert!(
        gain(&int, 42) < gain(&add, 42) - 0.02,
        "{} vs {}",
        gain(&int, 42),
        gain(&add, 42)
    );

    let inv = run(&mut rec, Combine::Subtract, true);
    assert!(gain(&inv, 32) > 0.2);
}

#[test]
fn luminance_range_mask_follows_the_image_below_it() {
    let eng = engine();
    let mut rec = flat_record(&eng, "lum", 0.05);
    let exp_below = push(&eng, &mut rec, "bitmvk.tone", |_| {});
    let src = inst(&eng, &mut rec, "bitmvk.mask.luminance", |p| {
        p.set(
            "range",
            prism_core::params::RangeVal {
                lo: 0.3,
                hi: 0.7,
                feather: 0.02,
            },
        )
    });
    let sat = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let ms = masked(
        &mut rec,
        "mids",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(sat)],
    );
    let ms_id = ms.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let probe = |rec: &prism_core::EditRecord| {
        let b = sample_working(&eng, rec, Stage::Before(ms_id), Pt::new(0.5, 0.3)).unwrap()[1];
        let a = sample_working(&eng, rec, Stage::After(ms_id), Pt::new(0.5, 0.3)).unwrap()[1];
        a / b
    };
    assert!(
        (probe(&rec) - 1.0).abs() < 1e-3,
        "dark image: outside the range"
    );
    rec.edit(eng.registry(), |rec| {
        set_field(
            &mut rec
                .find_mut(exp_below)
                .unwrap()
                .params_checked_on_drop(eng.registry()),
            "tone",
            "exposure",
            2.0f32,
        )
    });
    assert!(
        (probe(&rec) - 2.0).abs() < 1e-2,
        "brightened image: inside the range"
    );
}

#[test]
fn brush_strokes_from_the_stroke_callback() {
    use prism_core::tool::{Phase, StrokeEvent};
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = flat_record(&eng, "brush", 0.18);
    let base = render(&eng, &rec);
    let mut src = inst(&eng, &mut rec, "bitmvk.mask.brush", |p| {
        p.set("size", 0.05f32);
        p.set("feather", 20.0f32);
    });
    let def = eng.registry().tool(src.tool()).unwrap().clone();
    let ctx =
        prism_core::tool::Ctx::new(1.0, prism_core::Size::new(W, H), Rect::from_size(1.0, 0.75));
    for (phase, x) in [(Phase::Begin, 0.2), (Phase::Move, 0.5), (Phase::End, 0.5)] {
        let ev = StrokeEvent {
            phase,
            at: Pt::new(x, 0.375),
            pressure: 1.0,
        };
        value(def.callbacks.stroke(
            Caller::Plan,
            &mut src.params_checked_on_drop(eng.registry()),
            &ctx,
            ev,
        ));
    }
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "brush",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let out = render(&eng, &rec);
    assert!(
        px(&out, 22, 24)[0] > px(&base, 22, 24)[0] + 0.2,
        "on the stroke"
    );
    assert_eq!(px(&out, 50, 24), px(&base, 50, 24), "past the stroke end");
    assert_eq!(px(&out, 22, 2), px(&base, 22, 2), "above the stroke");
}
