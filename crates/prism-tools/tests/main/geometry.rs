use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::StackEntry;
use prism_core::param_path;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;
use prism_core::tool::Ctx;
use prism_core::{Combine, ParamPath, ParamValue, Pt, Rect, RenderRequest, Size, ToolId};

#[test]
fn geometry_identity_at_defaults() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let base = render(&eng, &pattern_record(&eng, "geom-id"));
    let mut rec = pattern_record(&eng, "geom-id");
    push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let (out, stats) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(stats.resamples, 0);
    assert_eq!(out.size, base.size);
    assert_eq!(out.data, base.data);
}

#[test]
fn crop_and_aspect_change_output_frame_size_exactly() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-crop");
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
    let out = render(&eng, &rec);
    assert_eq!(out.size, Size::new(32, 32));

    for (aspect, orientation, want) in [
        ("1_1", "auto", Size::new(48, 48)),
        ("9_16", "auto", Size::new(64, 36)),
        ("9_16", "landscape", Size::new(64, 36)),
        ("9_16", "portrait", Size::new(27, 48)),
        ("4_5", "landscape", Size::new(60, 48)),
        ("4_5", "portrait", Size::new(38, 48)),
        ("original", "portrait", Size::new(36, 48)),
        ("original", "landscape", Size::new(64, 48)),
    ] {
        let mut rec = pattern_record(&eng, "geom-aspect");
        push(&eng, &mut rec, "bitmvk.geometry", |p| {
            set_field(
                p,
                "crop",
                "aspect",
                prism_core::params::OptionKey::new(aspect),
            );
            set_field(
                p,
                "crop",
                "orientation",
                prism_core::params::OptionKey::new(orientation),
            );
        });
        assert_eq!(
            eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
                .unwrap(),
            want,
            "aspect {aspect} orientation {orientation}"
        );
    }

    let mut rec = pattern_record(&eng, "geom-auto90");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("4_5"),
        );
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        );
    });
    assert_eq!(
        eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
            .unwrap(),
        Size::new(48, 60)
    );
}

fn geom_f(rec: &prism_core::EditRecord, id: prism_core::InstanceId, path: &str) -> f32 {
    rec.find(id)
        .unwrap()
        .params()
        .at_as(&prism_core::ParamPath::parse(path).unwrap())
        .unwrap()
}

#[test]
fn level_one_edits_write_level_two_values_through_set_param() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-link");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap()
    };

    set(&mut rec, "crop.straighten", ParamValue::Float(10.0));
    assert_eq!(geom_f(&rec, id, "geometry.rotate"), 10.0);
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "Straighten never refits"
    );
    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    let fit10 = geom_f(&rec, id, "geometry.scale");
    assert!(fit10 > 110.0 && fit10 < 140.0, "fit scale {fit10}");

    set(&mut rec, "geometry.rotate", ParamValue::Float(-20.0));
    assert_eq!(geom_f(&rec, id, "crop.straighten"), -20.0);
    assert!(
        geom_f(&rec, id, "geometry.scale") > fit10,
        "a bigger tilt zooms more"
    );

    set(&mut rec, "geometry.rotate", ParamValue::Float(0.0));
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
    set(&mut rec, "geometry.vertical", ParamValue::Float(60.0));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "switched off: no auto-zoom"
    );
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let fit_v = geom_f(&rec, id, "geometry.scale");
    assert!(fit_v > 100.0, "keystone needs a zoom: {fit_v}");

    set(&mut rec, "geometry.scale", ParamValue::Float(fit_v - 5.0));
    let p = rec.find(id).unwrap().params();
    assert_eq!(
        p.at_as::<bool>(param_path!("geometry.constrain")),
        Some(false)
    );
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        fit_v - 5.0,
        "never rewritten"
    );

    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), fit_v);
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
    set(&mut rec, "crop.straighten", ParamValue::Float(15.0));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "off with Geometry touched: no auto-zoom"
    );

    set(
        &mut rec,
        "crop.rect",
        ParamValue::Rect(Rect::new(Pt::new(0.1, 0.1), Pt::new(0.5, 0.4))),
    );
    set(&mut rec, "crop.rotate90", ParamValue::Enum("90".into()));
    let r: Rect = rec
        .find(id)
        .unwrap()
        .params()
        .at_as(param_path!("crop.rect"))
        .unwrap();
    assert_eq!(
        r,
        Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)),
        "back at the full-frame default"
    );

    let before = rec.clone();
    assert!(
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("crop.straighten"),
            ParamValue::Float(60.0)
        )
        .is_err()
    );
    assert!(
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("crop.portrait"),
            ParamValue::Bool(true)
        )
        .is_err()
    );
    assert_eq!(
        rec.find(id).unwrap().params(),
        before.find(id).unwrap().params()
    );
}

#[test]
fn constrain_on_straighten_15_leaves_no_empty_pixels() {
    let eng = engine();
    let grey = px(&render(&eng, &flat_record(&eng, "geom-str", 0.5)), 0, 0);
    for angle in [-35.0f32, -15.0, 7.5, 15.0, 35.0, 45.0] {
        let mut rec = flat_record(&eng, "geom-str", 0.5);
        let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("geometry.rotate"),
            ParamValue::Float(angle),
        )
        .unwrap();
        let out = render(&eng, &rec);
        assert_eq!(
            out.size,
            Size::new(W, H),
            "{angle}°: the frame keeps its size"
        );
        for y in 0..out.size.h {
            for x in 0..out.size.w {
                let p = px(&out, x, y);
                assert!(
                    p[3] > 0.99 && (0..3).all(|c| (p[c] - grey[c]).abs() < 0.01),
                    "{angle}° pixel ({x},{y}) is not covered: {p:?}"
                );
            }
        }
    }
}

const WHITE_IN_8_BITS: f32 = 255.0;

#[test]
fn constrain_off_keeps_the_frame_with_white_corners_and_a_fixed_centre() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "geom-off"));
    let mut rec = pattern_record(&eng, "geom-off");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        ParamValue::Bool(false),
    )
    .unwrap();
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.straighten"),
        ParamValue::Float(15.0),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
    let out = render(&eng, &rec);
    assert_eq!(out.size, base.size, "tilt without zoom keeps the frame");
    for (x, y) in [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1)] {
        let corner = px(&out, x, y).map(|c| (c * WHITE_IN_8_BITS).round());
        assert_eq!(
            corner, [WHITE_IN_8_BITS; 4],
            "corner ({x},{y}) is opaque white"
        );
    }
    for (x, y) in [(31, 23), (32, 24)] {
        let (a, b) = (px(&out, x, y), px(&base, x, y));
        assert!(
            (0..3).all(|c| (a[c] - b[c]).abs() < 0.03),
            "centre ({x},{y}) {a:?} vs {b:?}"
        );
    }
}

#[test]
fn distortion_zero_is_identity_and_extremes_round_trip() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let base = render(&eng, &pattern_record(&eng, "geom-dist"));
    let mut rec = pattern_record(&eng, "geom-dist");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "distortion", 0.0f32);
    });
    let (out, stats) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(stats.resamples, 0);
    assert_eq!(out.data, base.data);

    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let fwd = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.forward(Caller::Plan, p, c, at))
    };
    let inv = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.inverse(Caller::Plan, p, c, at))
    };
    for d in [-100.0f32, -40.0, 40.0, 100.0] {
        let mut rec = pattern_record(&eng, "geom-dist");
        let id = push(&eng, &mut rec, "bitmvk.geometry", |p| {
            set_field(p, "geometry", "distortion", d);
        });
        let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
        let p = rec.find(id).unwrap().params();
        for (x, y) in [
            (0.5, 0.375),
            (0.1, 0.1),
            (0.9, 0.05),
            (0.02, 0.7),
            (0.0, 0.0),
            (1.0, 0.75),
        ] {
            let q = Pt::new(x, y);
            let src = inv(p, &ctx, q);
            assert!(
                src.x.is_finite() && src.y.is_finite() && src.x > -1.0,
                "{d}: {src:?}"
            );
            let back = fwd(p, &ctx, src);
            assert!(
                (back.x - q.x).abs() < 1e-4 && (back.y - q.y).abs() < 1e-4,
                "distortion {d}: {q:?} -> {src:?} -> {back:?}"
            );
        }
        let out = render(&eng, &rec);
        assert!(out.data.iter().flatten().all(|v| v.is_finite()), "{d}");
        let c = px(&out, W / 2, H / 2);
        let b = px(&base, W / 2, H / 2);
        assert!(
            (0..3).all(|i| (c[i] - b[i]).abs() < 0.02),
            "{d}: {c:?} vs {b:?}"
        );
    }
}

#[test]
fn constrain_fits_the_crop_not_the_whole_frame() {
    let eng = engine();
    let mut full = flat_record(&eng, "geom-fit-full", 0.5);
    let full_id = push(&eng, &mut full, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut full,
        full_id,
        param_path!("geometry.rotate"),
        ParamValue::Float(10.0),
    )
    .unwrap();
    let fit_full = geom_f(&full, full_id, "geometry.scale");

    let mut rec = flat_record(&eng, "geom-fit-crop", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let frame = eng.tool_ctx(Caller::Plan, &rec, id).unwrap().frame;
    let crop = Rect::new(
        Pt::new(
            frame.min.x + frame.width() * 0.25,
            frame.min.y + frame.height() * 0.25,
        ),
        Pt::new(
            frame.min.x + frame.width() * 0.75,
            frame.min.y + frame.height() * 0.75,
        ),
    );
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.rect"),
        ParamValue::Rect(crop),
    )
    .unwrap();
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.rotate"),
        ParamValue::Float(10.0),
    )
    .unwrap();
    let fit_crop = geom_f(&rec, id, "geometry.scale");
    assert!(
        fit_crop < fit_full,
        "the central crop needs less cover than the full frame: {fit_crop} vs {fit_full}"
    );

    let out = render(&eng, &rec);
    let grey = px(
        &render(&eng, &flat_record(&eng, "geom-fit-grey", 0.5)),
        0,
        0,
    );
    for y in 0..out.size.h {
        for x in 0..out.size.w {
            let p = px(&out, x, y);
            assert!(
                p[3] > 0.99 && (0..3).all(|c| (p[c] - grey[c]).abs() < 0.02),
                "cropped output pixel ({x},{y}) is not covered: {p:?}"
            );
        }
    }
}

#[test]
fn flips_mirror_the_crop_rect_so_the_content_stays_framed() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-flip-crop");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let frame = eng.tool_ctx(Caller::Plan, &rec, id).unwrap().frame;
    let r = Rect::new(
        Pt::new(
            frame.min.x + frame.width() * 0.2,
            frame.min.y + frame.height() * 0.15,
        ),
        Pt::new(
            frame.min.x + frame.width() * 0.55,
            frame.min.y + frame.height() * 0.6,
        ),
    );
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.rect"),
        ParamValue::Rect(r),
    )
    .unwrap();
    let before = render(&eng, &rec);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.flip_h"),
        ParamValue::Bool(true),
    )
    .unwrap();
    let mirrored: Rect = rec
        .find(id)
        .unwrap()
        .params()
        .at_as(param_path!("crop.rect"))
        .unwrap();
    let want = Rect::new(
        Pt::new(frame.max.x - r.max.x, r.min.y),
        Pt::new(frame.max.x - r.min.x, r.max.y),
    );
    assert_eq!(
        mirrored, want,
        "the rect mirrors about the pre-crop frame's vertical axis"
    );
    let after = render(&eng, &rec);
    assert_eq!(after.size, before.size);
    for y in 0..after.size.h {
        for x in 0..after.size.w {
            let a = px(&after, x, y);
            let b = px(&before, before.size.w - 1 - x, y);
            assert!(
                (0..4).all(|c| (a[c] - b[c]).abs() < 0.01),
                "flip + mirrored crop is the horizontal mirror of the original crop ({x},{y}): {a:?} vs {b:?}"
            );
        }
    }
}

#[test]
fn rotate90_and_flips_are_exact_pixel_permutations() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let base = render(&eng, &pattern_record(&eng, "geom-perm"));

    let mut rec = pattern_record(&eng, "geom-r90");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        );
    });
    let r90 = render(&eng, &rec);
    assert_eq!(r90.size, Size::new(H, W));
    for y in 0..r90.size.h {
        for x in 0..r90.size.w {
            assert_eq!(px(&r90, x, y), px(&base, y, H - 1 - x), "90° ({x},{y})");
        }
    }

    let mut rec = pattern_record(&eng, "geom-r180");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("180"),
        );
    });
    let r180 = render(&eng, &rec);
    assert_eq!(r180.size, Size::new(W, H));
    for y in 0..H {
        for x in 0..W {
            assert_eq!(
                px(&r180, x, y),
                px(&base, W - 1 - x, H - 1 - y),
                "180° ({x},{y})"
            );
        }
    }

    let mut rec = pattern_record(&eng, "geom-r270");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("270"),
        );
    });
    let r270 = render(&eng, &rec);
    assert_eq!(r270.size, Size::new(H, W));
    for y in 0..r270.size.h {
        for x in 0..r270.size.w {
            assert_eq!(px(&r270, x, y), px(&base, W - 1 - y, x), "270° ({x},{y})");
        }
    }

    let mut rec = pattern_record(&eng, "geom-flips");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "crop", "flip_h", true);
        set_field(p, "crop", "flip_v", true);
    });
    let fv = render(&eng, &rec);
    assert_eq!(fv.size, Size::new(W, H));
    for y in 0..H {
        for x in 0..W {
            assert_eq!(
                px(&fv, x, y),
                px(&base, W - 1 - x, H - 1 - y),
                "flip_hv ({x},{y})"
            );
        }
    }
}

#[test]
fn perspective_keystone_maps_known_points_correctly() {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let fwd = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.forward(Caller::Plan, p, c, at))
    };
    let inv = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.inverse(Caller::Plan, p, c, at))
    };

    let mut rec = pattern_record(&eng, "geom-persp");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "vertical", 50.0f32);
        set_field(p, "geometry", "horizontal", -40.0f32);
        set_field(p, "geometry", "rotate", 4.0f32);
        set_field(p, "geometry", "aspect", 30.0f32);
        set_field(p, "geometry", "scale", 115.0f32);
        set_field(p, "geometry", "offset_x", 10.0f32);
        set_field(p, "geometry", "offset_y", -15.0f32);
    });
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let p = rec.find(id).unwrap().params();
    for &(x, y) in &[
        (0.5, 0.375),
        (0.2, 0.15),
        (0.8, 0.15),
        (0.2, 0.6),
        (0.8, 0.6),
    ] {
        let q = Pt::new(x, y);
        let mapped = fwd(p, &ctx, q);
        let back = inv(p, &ctx, mapped);
        assert!(
            (back.x - q.x).abs() < 1e-4 && (back.y - q.y).abs() < 1e-4,
            "{q:?} -> {mapped:?} -> {back:?}"
        );
    }

    let mut rec = pattern_record(&eng, "geom-vkey");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "vertical", 100.0f32);
    });
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let p = rec.find(id).unwrap().params();
    let center = fwd(p, &ctx, Pt::new(0.5, 0.375));
    assert!((center.x - 0.5).abs() < 1e-5 && (center.y - 0.375).abs() < 1e-5);
    let top_left = fwd(p, &ctx, Pt::new(0.25, 0.125));
    let top_right = fwd(p, &ctx, Pt::new(0.75, 0.125));
    let bot_left = fwd(p, &ctx, Pt::new(0.25, 0.625));
    let bot_right = fwd(p, &ctx, Pt::new(0.75, 0.625));
    let top_w = top_right.x - top_left.x;
    let bot_w = bot_right.x - bot_left.x;
    assert!(
        top_w > 0.52 && bot_w < 0.48 && top_w > bot_w,
        "positive vertical keystone must widen top ({top_w}) vs bottom ({bot_w})"
    );

    let base = render(&eng, &pattern_record(&eng, "geom-vkey-base"));
    let warped = render(&eng, &rec);
    let out_pos = Pt::new(44.5 / W as f32, 16.5 / W as f32);
    let src_pos = inv(p, &ctx, out_pos);
    let sx = (src_pos.x * W as f32 - 0.5).round() as u32;
    let sy = (src_pos.y * W as f32 - 0.5).round() as u32;
    let got = px(&warped, 44, 16);
    let want = px(&base, sx, sy);
    for c in 0..3 {
        assert!(
            (got[c] - want[c]).abs() < 0.05,
            "channel {c}: GPU {got:?} vs CPU-mapped {want:?}"
        );
    }
}

#[test]
fn geometry_composition_resamples_once_and_tiled_equals_untiled() {
    const SIZE: Size = Size { w: 192, h: 144 };
    const TILE: u32 = 96;
    let eng = engine();
    let build = |eng: &prism_core::Engine, name: &str| {
        let mut rec = add_photo(eng, rgb_source(name, SIZE, uv_ramp(SIZE)));
        push(eng, &mut rec, "bitmvk.geometry", |p| {
            set_field(p, "geometry", "vertical", 30.0f32);
            set_field(p, "geometry", "horizontal", -20.0f32);
            set_field(p, "geometry", "scale", 110.0f32);
            set_field(p, "geometry", "rotate", 8.0f32);
            set_field(
                p,
                "crop",
                "rotate90",
                prism_core::params::OptionKey::new("90"),
            );
            set_field(p, "crop", "flip_h", true);
        });
        push(eng, &mut rec, "bitmvk.geometry", |p| {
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
                Rect::new(Pt::new(0.05, 0.05), Pt::new(0.55, 0.7)),
            );
        });
        rec
    };
    let rec = build(&eng, "geom-comp");
    let (whole, s) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        s.resamples, 1,
        "two consecutive geometry tools compose into one resample"
    );

    let eng_tiled = engine();
    eng_tiled.set_max_tile(TILE);
    let rec_tiled = build(&eng_tiled, "geom-comp");
    let (tiled, st) = eng_tiled
        .render(
            &rec_tiled,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(st.tiles > 1, "must tile at max_tile {TILE}");
    assert_eq!(whole.size, tiled.size);
    assert!(
        max_diff(&whole, &tiled) < 1e-6,
        "tiled must equal untiled: diff {}",
        max_diff(&whole, &tiled)
    );
}

#[test]
fn vignette_after_straighten_is_centered_and_axis_aligned_on_output_frame() {
    let eng = engine();
    let (sw, sh) = (256u32, 192u32);
    let mut rec = add_photo(
        &eng,
        flat_source("vig-after-straighten", Size::new(sw, sh), [0.5; 3]),
    );
    let output = prism_core::OutputTarget {
        dither: false,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));

    let g_idx = eng.insert_index(&rec, &ToolId::new("bitmvk.geometry"));
    let g = inst(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let g_id = g.id();
    rec.edit(eng.registry(), |rec| {
        rec.insert(prism_core::Place::Stack, g_idx, StackEntry::Tool(g))
    });
    eng.set_param(
        Caller::Plan,
        &mut rec,
        g_id,
        param_path!("geometry.rotate"),
        ParamValue::Float(15.0),
    )
    .unwrap();

    let v_idx = eng.insert_index(&rec, &ToolId::new("bitmvk.vignette"));
    assert_eq!(v_idx, 1, "vignette must insert after geometry");
    let v = inst(&eng, &mut rec, "bitmvk.vignette", |p| {
        p.set("amount", -100.0f32);
        p.set("midpoint", 50.0f32);
        p.set("feather", 50.0f32);
    });
    rec.edit(eng.registry(), |rec| {
        rec.insert(prism_core::Place::Stack, v_idx, StackEntry::Tool(v))
    });

    let out = render(&eng, &rec);
    let (w, h) = (out.size.w, out.size.h);
    let center = px(&out, w / 2, h / 2)[0];
    let corners = [
        px(&out, 0, 0)[0],
        px(&out, w - 1, 0)[0],
        px(&out, 0, h - 1)[0],
        px(&out, w - 1, h - 1)[0],
    ];
    for &(cx, cy) in &[(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        assert!(px(&out, cx, cy)[3] > 0.99, "corner ({cx},{cy}) opaque");
    }
    for &c in &corners {
        assert!(
            c < center - 0.15,
            "corner ({c}) must be much darker than center ({center})"
        );
    }
    let edge_mids = [
        px(&out, w / 2, 0)[0],
        px(&out, w / 2, h - 1)[0],
        px(&out, 0, h / 2)[0],
        px(&out, w - 1, h / 2)[0],
    ];
    let max_corner = corners.into_iter().fold(0.0f32, f32::max);
    let min_edge = edge_mids.into_iter().fold(1.0f32, f32::min);
    assert!(
        max_corner < min_edge - 0.05,
        "corners ({max_corner}) must be darker than edge midpoints ({min_edge})"
    );
    let mut worst_sym = 0.0f32;
    for y in 0..h {
        for x in 0..w {
            let a = px(&out, x, y)[0];
            let bx = px(&out, w - 1 - x, y)[0];
            let by = px(&out, x, h - 1 - y)[0];
            worst_sym = worst_sym.max((a - bx).abs()).max((a - by).abs());
        }
    }
    assert!(
        worst_sym <= 0.01,
        "vignette after straighten must be symmetric about output axes (diff {worst_sym})"
    );
}

#[test]
fn radial_mask_after_geometry_uses_post_geometry_frame() {
    let eng = engine();
    let mut rec = flat_record(&eng, "mask-after-geom", 0.18);
    let g = push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("1_1"),
        );
    });
    eng.set_param(
        Caller::Plan,
        &mut rec,
        g,
        param_path!("geometry.rotate"),
        ParamValue::Float(12.0),
    )
    .unwrap();
    let out_sz = eng
        .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    let side_pt = out_sz.w as f32 / W as f32;
    let center = Pt::new(side_pt * 0.5, side_pt * 0.5);
    let src = inst(&eng, &mut rec, "bitmvk.mask.radial", |p| {
        p.set("center", center);
        p.set("radius_x", side_pt * 0.25);
        p.set("radius_y", side_pt * 0.25);
        p.set("feather", 20.0f32);
    });
    let exp = inst(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "post-geom",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });

    let out = render(&eng, &rec);
    let (w, h) = (out.size.w, out.size.h);
    assert_eq!(w, h);
    let mid = px(&out, w / 2, h / 2)[0];
    let corner = px(&out, 0, 0)[0];
    assert!(
        mid > corner + 0.2,
        "radial mask brightened post-geometry center"
    );
    for y in 0..h {
        for x in 0..w {
            let a = px(&out, x, y)[0];
            let bx = px(&out, w - 1 - x, y)[0];
            let by = px(&out, x, h - 1 - y)[0];
            assert!(
                (a - bx).abs() <= 1.0 / 255.0 + 1e-5 && (a - by).abs() <= 1.0 / 255.0 + 1e-5,
                "radial mask after geometry must be symmetric in output frame at ({x},{y})"
            );
        }
    }
}

#[test]
fn all_extreme_sliders_render_finite_and_tile_exactly() {
    let (sw, sh) = (256u32, 192u32);
    let source = |eng: &prism_core::Engine, name: &str| {
        let ramp = |x: u32, y: u32| [x as f32 / sw as f32, y as f32 / sh as f32, 0.3];
        add_photo(eng, rgb_source(name, Size::new(sw, sh), ramp))
    };
    let keys = [
        "distortion",
        "vertical",
        "horizontal",
        "rotate",
        "aspect",
        "scale",
        "offset_x",
        "offset_y",
    ];
    let combos: [[f32; 8]; 6] = [
        [100.0, 100.0, 100.0, 45.0, 100.0, 50.0, 100.0, 100.0],
        [-100.0, -100.0, -100.0, -45.0, -100.0, 50.0, -100.0, -100.0],
        [100.0, -100.0, 100.0, -45.0, -100.0, 50.0, -100.0, 100.0],
        [-100.0, 100.0, -100.0, 45.0, 100.0, 50.0, 100.0, -100.0],
        [100.0, 100.0, -100.0, 45.0, -100.0, 400.0, -100.0, 100.0],
        [-100.0, -100.0, 100.0, -45.0, 100.0, 400.0, 100.0, -100.0],
    ];
    let (eng, eng_tiled) = (engine(), engine());
    eng_tiled.set_max_tile(128);
    let mut horizon = 0;
    for (n, vals) in combos.into_iter().enumerate() {
        let build = |eng: &prism_core::Engine| {
            let mut rec = source(eng, &format!("geom-extreme-{n}"));
            push(eng, &mut rec, "bitmvk.geometry", |p| {
                for (k, v) in keys.iter().zip(vals) {
                    set_field(p, "geometry", k, v);
                }
                set_field(
                    p,
                    "crop",
                    "rotate90",
                    prism_core::params::OptionKey::new("270"),
                );
                set_field(p, "crop", "flip_h", true);
            });
            rec
        };
        let whole = render(&eng, &build(&eng));
        assert!(
            whole.data.iter().flatten().all(|v| v.is_finite()),
            "combo {n}"
        );
        let tiled = eng_tiled.render(
            &build(&eng_tiled),
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        );
        let (tiled, st) = match tiled {
            Ok(t) => t,
            Err(prism_core::EngineError::TooLargeToTile(_)) if vals[5] < 100.0 => {
                horizon += 1;
                continue;
            }
            Err(e) => panic!("combo {n} {vals:?}: {e}"),
        };
        assert!(st.tiles > 1, "combo {n} must tile");
        assert_eq!(whole.size, tiled.size);
        assert!(
            max_diff(&whole, &tiled) < 1e-6,
            "combo {n}: tiled differs by {}",
            max_diff(&whole, &tiled)
        );
    }
    assert!(
        horizon < 4,
        "the zoom-ins and some zoom-outs must tile: {horizon} did not"
    );
}

#[test]
fn uncropped_params_keep_the_transform_and_drop_the_crop() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-uncrop");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "aspect",
            prism_core::params::OptionKey::new("1_1"),
        );
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        );
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.4, 0.5)),
        );
    });
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.straighten"),
        ParamValue::Float(8.0),
    )
    .unwrap();
    let cropped = eng
        .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    assert!(cropped.w < H && cropped.h < W, "{cropped:?}");
    let full = geometry(&eng)
        .uncropped(rec.find(id).unwrap().params())
        .unwrap();
    assert_eq!(
        full.at(param_path!("geometry")),
        rec.find(id).unwrap().params().at(param_path!("geometry"))
    );
    rec.edit(eng.registry(), |rec| {
        *rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry()) = full
    });
    assert_eq!(
        eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
            .unwrap(),
        Size::new(H, W)
    );
}

#[test]
fn constrain_only_zooms_in_and_returns_to_100_after_the_tilt_is_removed() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-fit-up", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let frame = eng.tool_ctx(Caller::Plan, &rec, id).unwrap().frame;
    let crop = Rect::new(
        Pt::new(
            frame.min.x + frame.width() * 0.25,
            frame.min.y + frame.height() * 0.25,
        ),
        Pt::new(
            frame.min.x + frame.width() * 0.75,
            frame.min.y + frame.height() * 0.75,
        ),
    );
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop.rect"),
        ParamValue::Rect(crop),
    )
    .unwrap();
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "a small crop starts at 100%"
    );

    for angle in [-30.0f32, -1.0, 1.0, 30.0] {
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("crop.straighten"),
            ParamValue::Float(angle),
        )
        .unwrap();
        let fit = geom_f(&rec, id, "geometry.scale");
        assert!(fit >= 100.0, "{angle}° fit zoomed out to {fit}%");
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("crop.straighten"),
            ParamValue::Float(0.0),
        )
        .unwrap();
        assert_eq!(
            geom_f(&rec, id, "geometry.scale"),
            100.0,
            "removing {angle}° must return to 100%, not stick below it"
        );
    }
}

#[test]
fn constrain_covers_a_bowed_edge_under_distortion_and_offset() {
    let eng = engine();
    let (sw, sh) = (1024u32, 1024u32);
    let mut rec = add_photo(&eng, flat_source("geom-bowed", Size::new(sw, sh), [0.5; 3]));
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        ParamValue::Bool(true),
    )
    .unwrap();
    for (key, value) in [
        ("distortion", 100.0f32),
        ("offset_x", 12.5),
        ("offset_y", 40.0),
    ] {
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            &ParamPath::parse(&format!("geometry.{key}")).unwrap(),
            ParamValue::Float(value),
        )
        .unwrap();
    }
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(true),
        "these settings are coverable at 400%"
    );
    let fit = geom_f(&rec, id, "geometry.scale");
    assert!(fit > 100.0 && fit < 400.0, "fit scale {fit}");
    let out = render(&eng, &rec);
    for y in 0..out.size.h {
        for x in 0..out.size.w {
            let p = px(&out, x, y);
            assert!(
                p[3] > 0.99 && (0..3).all(|c| p[c] < 0.99),
                "uncovered pixel ({x},{y}) with fit {fit}: {p:?}"
            );
        }
    }
}

#[test]
fn flipping_an_uncropped_photo_leaves_the_crop_rect_untouched() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-flip-sentinel");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let sentinel = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0));
    for (key, flip) in [
        (param_path!("crop.flip_h"), param_path!("crop.flip_v")),
        (param_path!("crop.flip_v"), param_path!("crop.flip_h")),
    ] {
        eng.set_param(Caller::Plan, &mut rec, id, key, ParamValue::Bool(true))
            .unwrap();
        let r: Rect = rec
            .find(id)
            .unwrap()
            .params()
            .at_as(param_path!("crop.rect"))
            .unwrap();
        assert_eq!(r, sentinel, "{key} must not move a full-frame crop");
        eng.set_param(Caller::Plan, &mut rec, id, flip, ParamValue::Bool(false))
            .unwrap();
    }
}

#[test]
fn whole_struct_writes_keep_straighten_and_rotate_in_sync() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-whole");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let map = |rec: &prism_core::EditRecord, key: &str| match rec
        .find(id)
        .unwrap()
        .params()
        .at(&prism_core::ParamPath::parse(key).unwrap())
    {
        Some(ParamValue::Struct(m)) => m.clone(),
        _ => panic!("missing struct {key}"),
    };

    let mut crop = map(&rec, "crop");
    crop.insert("straighten".into(), ParamValue::Float(7.0));
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("crop"),
        ParamValue::Struct(crop),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.rotate"), 7.0);
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "a whole crop write never refits"
    );

    let mut geometry = map(&rec, "geometry");
    geometry.insert("rotate".into(), ParamValue::Float(-12.0));
    geometry.insert("scale".into(), ParamValue::Float(100.0));
    geometry.insert("constrain".into(), ParamValue::Bool(false));
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry"),
        ParamValue::Struct(geometry),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "crop.straighten"), -12.0);
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(false),
    );
}

#[test]
fn a_nan_crop_rect_through_set_param_is_rejected() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-nan-set");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let before = rec.find(id).unwrap().params().clone();
    let err = eng
        .set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("crop.rect"),
            ParamValue::Rect(Rect::new(Pt::new(f32::NAN, 0.0), Pt::new(1.0, 1.0))),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            prism_core::EngineError::Param(prism_core::ParamError::NotFinite { .. })
        ),
        "{err:?}"
    );
    assert_eq!(
        rec.find(id).unwrap().params(),
        &before,
        "a refused write changes nothing"
    );
}

#[test]
fn a_hand_built_nan_crop_rect_does_not_panic() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-nan");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    rec.edit_as_an_older_app_saved_it(|rec| {
        let inst = rec.find_mut(id).unwrap();
        *inst = inst.with_saved_params(|params| {
            if let Some(ParamValue::Struct(m)) = params.value_mut("crop") {
                m.insert(
                    "rect".to_string(),
                    ParamValue::Rect(Rect::new(Pt::new(f32::NAN, 0.0), Pt::new(1.0, 1.0))),
                );
            }
        });
    });
    let size = eng
        .render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
        .unwrap();
    assert!(size.w > 0 && size.h > 0);
    let out = render(&eng, &rec);
    assert!(out.data.iter().flatten().all(|v| v.is_finite()));
}

#[test]
fn constrain_is_only_available_when_400_percent_covers() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-can");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let can = |rec: &prism_core::EditRecord| {
        let p = rec.find(id).unwrap().params();
        geometry(&eng).can_constrain(p, &ctx)
    };
    assert!(can(&rec), "an untransformed photo can always fill the crop");
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        ParamValue::Bool(true),
    )
    .unwrap();
    for (key, value) in [
        ("distortion", -100.0),
        ("vertical", -100.0),
        ("horizontal", -100.0),
        ("rotate", -45.0),
        ("aspect", -100.0),
        ("offset_x", 100.0),
        ("offset_y", -100.0),
    ] {
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            &ParamPath::parse(&format!("geometry.{key}")).unwrap(),
            ParamValue::Float(value),
        )
        .unwrap();
    }
    assert!(
        !can(&rec),
        "these settings leave white even at 400%: the app must disable Constrain"
    );
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.scale"),
        ParamValue::Float(400.0),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 400.0);
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(false),
        "the existing on_change still turns Constrain off when another param makes it impossible"
    );
}

#[test]
fn v1_params_migrate_to_the_two_level_schema() {
    use prism_core::params::ParamValue as V;
    let eng = engine();
    let v1 = |pairs: &[(&str, &[(&str, V)])]| {
        let mut p = prism_core::Params::default();
        for (group, fields) in pairs {
            p.set(
                group,
                V::Struct(
                    fields
                        .iter()
                        .map(|(k, v)| (k.to_string(), v.clone()))
                        .collect(),
                ),
            );
        }
        p
    };
    let old = v1(&[
        (
            "crop",
            &[
                (
                    "rect",
                    V::Rect(Rect::new(Pt::new(0.1, 0.1), Pt::new(0.6, 0.5))),
                ),
                ("aspect", V::Enum("9_16".into())),
                ("portrait", V::Bool(true)),
            ],
        ),
        (
            "rotate",
            &[
                ("straighten", V::Float(6.0)),
                ("rotate90", V::UnresolvedEnumIndex(2)),
                ("flip_h", V::Bool(true)),
                ("flip_v", V::Bool(false)),
            ],
        ),
        (
            "perspective",
            &[
                ("vertical", V::Float(20.0)),
                ("horizontal", V::Float(0.0)),
                ("rotate", V::Float(2.0)),
                ("aspect", V::Float(0.0)),
                ("scale", V::Float(110.0)),
                ("offset_x", V::Float(0.0)),
                ("offset_y", V::Float(-5.0)),
            ],
        ),
    ]);
    let mut rec = pattern_record(&eng, "geom-migrate");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    rec.edit_as_an_older_app_saved_it(|rec| {
        let i = rec.find_mut(id).unwrap();
        *i = i.as_saved_at_version(1, |params| {
            *params = old;
        });
    });
    rec.rec = reopen(&eng, &rec);
    let i = rec.find(id).unwrap();
    assert_eq!(i.tool_version(), current_geometry_version(&eng));
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    assert!(
        def.params.iter().all(|s| s
            .kind
            .accepts(i.params().at(&prism_core::ParamPath::key(&s.key)).unwrap())),
        "migrated params match the current schema: {:?}",
        i.params()
    );
    let p = i.params();
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("crop.aspect")),
        Some("9_16".into())
    );
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("crop.orientation")),
        Some("portrait".into()),
        "portrait"
    );
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.rotate")),
        Some(8.0),
        "straighten + rotate"
    );
    assert_eq!(p.at_as::<f32>(param_path!("crop.straighten")), Some(8.0));
    assert_eq!(
        p.at_as::<prism_core::params::OptionKey>(param_path!("crop.rotate90")),
        Some("180".into())
    );
    assert_eq!(p.at_as::<bool>(param_path!("crop.flip_h")), Some(true));
    assert_eq!(p.at_as::<f32>(param_path!("geometry.vertical")), Some(20.0));
    assert_eq!(p.at_as::<f32>(param_path!("geometry.scale")), Some(110.0));
    assert_eq!(p.at_as::<f32>(param_path!("geometry.offset_y")), Some(-5.0));
    assert!(p.at(param_path!("crop.constrain")).is_none());
    assert_eq!(
        p.at_as::<bool>(param_path!("geometry.constrain")),
        Some(true),
        "migrated v1 transforms start with Constrain on (v1 auto-cropped)"
    );
    assert!(
        eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
            .is_ok()
    );
}

#[test]
fn v2_params_migrate_constrain_to_geometry_v3() {
    use prism_core::params::ParamValue as V;
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    for old_constrain in [None, Some(false), Some(true)] {
        let mut rec = pattern_record(&eng, "geom-v2-mig");
        let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
        rec.edit_as_an_older_app_saved_it(|rec| {
            let inst = rec.find_mut(id).unwrap();
            *inst = inst.as_saved_at_version(2, |params| {
                if let Some(V::Struct(m)) = params.value_mut("geometry") {
                    m.remove("constrain");
                }
                if let Some(v) = old_constrain
                    && let Some(V::Struct(m)) = params.value_mut("crop")
                {
                    m.insert("constrain".into(), V::Bool(v));
                }
            });
        });
        rec.rec = reopen(&eng, &rec);
        let i = rec.find(id).unwrap();
        assert_eq!(i.tool_version(), current_geometry_version(&eng));
        assert!(
            def.params.iter().all(|s| s
                .kind
                .accepts(i.params().at(&prism_core::ParamPath::key(&s.key)).unwrap())),
            "v2 -> current matches schema for {old_constrain:?}: {:?}",
            i.params()
        );
        assert!(i.params().at(param_path!("crop.constrain")).is_none());
        assert_eq!(
            i.params().at_as::<bool>(param_path!("geometry.constrain")),
            Some(true)
        );
        assert_eq!(
            i.params()
                .at_as::<bool>(param_path!("geometry.scale_manual")),
            Some(false)
        );
        assert_eq!(
            i.params()
                .at_as::<Vec<ParamValue>>(param_path!("geometry.guides")),
            Some(Vec::new())
        );
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            assert_eq!(
                i.params().at_as::<f32>(
                    &prism_core::ParamPath::parse(&format!("geometry.{key}")).unwrap()
                ),
                Some(0.0)
            );
        }
    }
}

#[test]
fn constrain_switch_alone_decides_autofit_and_straighten_never_refits() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-constrain-switch", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    let constrain = |rec: &prism_core::EditRecord| {
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain"))
    };

    assert_eq!(
        constrain(&rec),
        Some(true),
        "1. On by default: Rotate auto-zooms to cover, across ticks; the same tilt through \
         Straighten does not"
    );
    set(&mut rec, "crop.straighten", ParamValue::Float(10.0));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "Straighten leaves Scale alone"
    );
    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    let fit10 = geom_f(&rec, id, "geometry.scale");
    assert!(fit10 > 100.0, "rotate zooms: {fit10}");
    set(&mut rec, "geometry.rotate", ParamValue::Float(15.0));
    let fit15 = geom_f(&rec, id, "geometry.scale");
    assert!(
        fit15 > fit10,
        "second tick keeps constraining: {fit15} > {fit10}"
    );

    set(&mut rec, "geometry.vertical", ParamValue::Float(30.0));
    assert_eq!(constrain(&rec), Some(true));
    let fit_both = geom_f(&rec, id, "geometry.scale");
    assert!(fit_both > fit15, "vertical + rotate fits: {fit_both}");

    set(&mut rec, "geometry.vertical", ParamValue::Float(0.0));
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
    set(&mut rec, "geometry.rotate", ParamValue::Float(20.0));
    assert_eq!(constrain(&rec), Some(false));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "switched off, rotate leaves empty corners"
    );
    set(&mut rec, "geometry.vertical", ParamValue::Float(30.0));
    assert_eq!(constrain(&rec), Some(false), "nothing turns it back on");

    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    assert!(geom_f(&rec, id, "geometry.scale") > fit_both);
}

#[test]
fn hand_set_scale_survives_crop_changes_while_off_and_reset_refits_while_on() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-scale-manual", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params().clone();

    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    let fit10 = geom_f(&rec, id, "geometry.scale");
    assert!(fit10 > 100.0);
    assert_eq!(
        params(&rec).at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(false)
    );

    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
    let manual = fit10 + 40.0;
    set(&mut rec, "geometry.scale", ParamValue::Float(manual));
    assert_eq!(
        params(&rec).at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(true)
    );

    set(
        &mut rec,
        "crop.rect",
        ParamValue::Rect(Rect::new(Pt::new(0.1, 0.1), Pt::new(0.9, 0.7))),
    );
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        manual,
        "hand-set Scale must survive a crop rect change"
    );
    set(&mut rec, "crop.straighten", ParamValue::Float(15.0));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        manual,
        "hand-set Scale must survive a straighten change"
    );

    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    set(&mut rec, "geometry.scale", ParamValue::Float(manual + 20.0));
    set(&mut rec, "geometry.scale", ParamValue::Float(100.0));
    assert_eq!(
        params(&rec).at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(false)
    );
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let fit15 = geom_f(&rec, id, "geometry.scale");
    assert!(
        fit15 > 100.0,
        "resetting Scale re-fits for the current tilt at once"
    );

    set(&mut rec, "crop.straighten", ParamValue::Float(12.0));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        fit15,
        "Straighten never refits"
    );
    set(&mut rec, "geometry.rotate", ParamValue::Float(12.0));
    let fit12 = geom_f(&rec, id, "geometry.scale");
    assert!(
        fit12 > 100.0 && fit12 < fit15,
        "resetting Scale re-enables auto-fit on the next Rotate: {fit12}"
    );
}

fn guides_value(guides: &[(Pt, Pt)]) -> ParamValue {
    let shown: Vec<_> = guides.iter().map(|&(a, b)| (a, b, true)).collect();
    guides_value_shown(&shown)
}

fn guides_value_shown(guides: &[(Pt, Pt, bool)]) -> ParamValue {
    use std::collections::BTreeMap;
    ParamValue::List(
        guides
            .iter()
            .map(|(start, end, enabled)| {
                ParamValue::Struct(BTreeMap::from([
                    ("start".to_string(), ParamValue::Point(*start)),
                    ("end".to_string(), ParamValue::Point(*end)),
                    ("enabled".to_string(), ParamValue::Bool(*enabled)),
                ]))
            })
            .collect(),
    )
}

#[test]
fn hidden_guides_are_left_out_of_the_solve() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided-hidden", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.constrain"),
        ParamValue::Bool(false),
    )
    .unwrap();
    let set = |rec: &mut prism_core::EditRecord, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, param_path!("geometry.guides"), v)
            .unwrap();
    };
    let solved = |rec: &prism_core::EditRecord| {
        ["guide_vertical", "guide_horizontal", "guide_rotate"].map(|k| {
            rec.find(id)
                .unwrap()
                .params()
                .at_as::<f32>(&prism_core::ParamPath::parse(&format!("geometry.{k}")).unwrap())
                .unwrap()
        })
    };
    let a = (Pt::new(0.20, 0.15), Pt::new(0.24, 0.60));
    let b = (Pt::new(0.72, 0.15), Pt::new(0.68, 0.62));
    set(&mut rec, guides_value(&[a]));
    let only_a = solved(&rec);
    set(&mut rec, guides_value(&[a, b]));
    assert_ne!(solved(&rec), only_a, "the second guide changes the solve");
    set(
        &mut rec,
        guides_value_shown(&[(a.0, a.1, true), (b.0, b.1, false)]),
    );
    assert_eq!(solved(&rec), only_a, "a hidden guide does not count");
    set(
        &mut rec,
        guides_value_shown(&[(a.0, a.1, false), (b.0, b.1, false)]),
    );
    assert_eq!(solved(&rec), [0.0; 3], "all hidden: no correction");
}

#[test]
fn v4_guides_migrate_to_shown_v5_guides() {
    use std::collections::BTreeMap;
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-v4-guides", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let guide = (Pt::new(0.20, 0.15), Pt::new(0.24, 0.60));
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.guides"),
        guides_value(&[guide]),
    )
    .unwrap();
    let want = rec.find(id).unwrap().params().clone();
    rec.edit_as_an_older_app_saved_it(|rec| {
        let inst = rec.find_mut(id).unwrap();
        *inst = inst.as_saved_at_version(4, |params| {
            if let Some(ParamValue::Struct(g)) = params.value_mut("geometry") {
                g.insert(
                    "guides".into(),
                    ParamValue::List(vec![ParamValue::Struct(BTreeMap::from([
                        ("start".to_string(), ParamValue::Point(guide.0)),
                        ("end".to_string(), ParamValue::Point(guide.1)),
                    ]))]),
                );
            }
        });
    });
    rec.rec = reopen(&eng, &rec);
    let i = rec.find(id).unwrap();
    assert_eq!(i.tool_version(), current_geometry_version(&eng));
    assert_eq!(
        i.params(),
        &want,
        "the v4 guide migrates to a shown v5 guide"
    );
    assert!(eng.validate(&rec).is_empty(), "{:?}", eng.validate(&rec));
}

#[test]
fn crop_rect_drag_moves_the_box_inside_the_frame() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-crop-move");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let pre = [ctx.frame.width(), ctx.frame.height()];
    let start = Rect::new(
        Pt::new(pre[0] * 0.2, pre[1] * 0.2),
        Pt::new(pre[0] * 0.6, pre[1] * 0.5),
    );
    let mut p = rec.find(id).unwrap().params().clone();
    if let Some(ParamValue::Struct(c)) = p.value_mut("crop") {
        c.insert("rect".into(), ParamValue::Rect(start));
        c.insert("aspect".into(), ParamValue::Enum("free".into()));
    }
    let drag = |p: &mut prism_core::Params, c: &Ctx, id: &str, at: Pt| {
        value(def.drag(Caller::Plan, p, c, id, at))
    };
    let rect = |p: &prism_core::Params| p.at_as::<Rect>(param_path!("crop.rect")).unwrap();

    let mut moved = p.clone();
    drag(
        &mut moved,
        &ctx,
        "rect",
        Pt::new(pre[0] * 0.5, pre[1] * 0.6),
    );
    let r = rect(&moved);
    assert!((r.width() - start.width()).abs() < 1e-5 && (r.height() - start.height()).abs() < 1e-5);
    assert!(
        (r.center().x - pre[0] * 0.5).abs() < 1e-5 && (r.center().y - pre[1] * 0.6).abs() < 1e-5
    );

    drag(&mut p, &ctx, "rect", Pt::new(pre[0] * 2.0, -pre[1]));
    let r = rect(&p);
    assert!(
        (r.max.x - pre[0]).abs() < 1e-5 && r.min.y.abs() < 1e-5,
        "{r:?}"
    );
    assert!((r.width() - start.width()).abs() < 1e-5);
}

fn constrained_move_reaches_the_frame(name: &str, setup: &[(&str, ParamValue)]) {
    let eng = engine();
    let mut base = pattern_record(&eng, name);
    let id = push(&eng, &mut base, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    for (path, v) in setup {
        set(&mut base, path, v.clone());
    }
    set(&mut base, "geometry.constrain", ParamValue::Bool(true));
    let ctx = eng.tool_ctx(Caller::Plan, &base, id).unwrap();
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params().clone();
    let pre = geometry(&eng).pre_crop_frame(&params(&base), ctx.frame);
    let half = 0.25 * pre[0].min(pre[1]);
    let margin = 0.02 * pre[0].min(pre[1]);
    let start = Rect::new(
        Pt::new(margin, margin),
        Pt::new(margin + 2.0 * half, margin + 2.0 * half),
    );
    set(&mut base, "crop.rect", ParamValue::Rect(start));
    let rotate = geom_f(&base, id, "geometry.rotate");
    set(&mut base, "geometry.rotate", ParamValue::Float(rotate));
    let scale = geom_f(&base, id, "geometry.scale");
    assert!(
        scale > 100.0,
        "{name}: Constrain zoomed in for the off-centre box: {scale}"
    );
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let before = params(&base)
        .at_as::<Rect>(param_path!("crop.rect"))
        .unwrap();
    assert!(
        geometry(&eng).crop_covered(&params(&base), &ctx),
        "{name}: covered before the move"
    );
    let centre = Pt::new(pre[0] * 0.5, pre[1] * 0.5);
    let tol = 1e-3 * pre[0].max(pre[1]);
    for target in [centre, Pt::new(pre[0], pre[1])] {
        let mut rec = base.clone();
        let mut p = params(&rec);
        value(def.drag(Caller::Plan, &mut p, &ctx, "rect", target));
        let moved = p.at_as::<Rect>(param_path!("crop.rect")).unwrap();
        assert_eq!(
            p.at_as::<f32>(param_path!("geometry.scale")),
            Some(scale),
            "{name}: a move keeps Scale under the finger"
        );
        assert!(
            (moved.width() - before.width()).abs() < 1e-4
                && (moved.height() - before.height()).abs() < 1e-4,
            "{name}: a move keeps the size"
        );
        if target == centre {
            assert!(
                (moved.center().x - centre.x).abs() < tol
                    && (moved.center().y - centre.y).abs() < tol,
                "unclamped: the centre lands on the target: {name}: the box reached the centre: \
                 {moved:?}"
            );
        } else {
            assert!(
                (moved.max.x - pre[0]).abs() < tol && (moved.max.y - pre[1]).abs() < tol,
                "past the covered photo, up to the frame corner: the tilt leaves white there: \
                 {name}: the box reached the frame corner: {moved:?}"
            );
            assert!(
                !geometry(&eng).crop_covered(&p, &ctx),
                "{name}: the box at the frame corner is off the covered photo"
            );
        }
        set(&mut rec, "crop.rect", ParamValue::Rect(moved));
        assert_eq!(
            geom_f(&rec, id, "geometry.scale"),
            100.0,
            "{name}: the release goes back to 100 %"
        );
        assert_eq!(
            params(&rec).at_as::<bool>(param_path!("geometry.scale_manual")),
            Some(false),
            "{name}"
        );
    }
}

#[test]
fn constrain_fit_follows_the_box_size() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-shrink-refit");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    set(&mut rec, "crop.aspect", ParamValue::Enum("free".into()));
    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let pre = geometry(&eng).pre_crop_frame(rec.find(id).unwrap().params(), ctx.frame);
    let c = Pt::new(pre[0] * 0.5, pre[1] * 0.5);
    let square = |half: f32| {
        ParamValue::Rect(Rect::new(
            Pt::new(c.x - half, c.y - half),
            Pt::new(c.x + half, c.y + half),
        ))
    };
    let side = pre[0].min(pre[1]);
    let fit_for = |rec: &mut prism_core::EditRecord, half: f32| {
        set(rec, "crop.rect", square(half * side));
        assert_eq!(
            geom_f(rec, id, "geometry.scale"),
            100.0,
            "a box write never fits"
        );
        set(rec, "geometry.rotate", ParamValue::Float(10.0));
        geom_f(rec, id, "geometry.scale")
    };
    let small = fit_for(&mut rec, 0.1);
    let large = fit_for(&mut rec, 0.45);
    assert!(
        large > small + 0.5,
        "a larger box zooms in: {small} -> {large}"
    );
    let back = fit_for(&mut rec, 0.1);
    assert!(
        (back - small).abs() < 1e-2,
        "a smaller box zooms back out: {large} -> {back} (want {small})"
    );
}

#[test]
fn crop_move_under_constrain_with_a_tilt_reaches_the_frame() {
    constrained_move_reaches_the_frame(
        "geom-move-straighten",
        &[
            ("crop.aspect", ParamValue::Enum("free".into())),
            ("geometry.rotate", ParamValue::Float(10.0)),
        ],
    );
}

#[test]
fn crop_move_under_constrain_with_aspect_and_rotate90_reaches_the_frame() {
    constrained_move_reaches_the_frame(
        "geom-move-rot90",
        &[
            ("crop.aspect", ParamValue::Enum("1_1".into())),
            ("crop.rotate90", ParamValue::Enum("90".into())),
            ("geometry.rotate", ParamValue::Float(-8.0)),
        ],
    );
}

#[test]
fn guided_upright_solves_hidden_offsets_and_respects_constrain() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params().clone();
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));

    set(
        &mut rec,
        "geometry.guides",
        guides_value(&[(Pt::new(0.20, 0.15), Pt::new(0.24, 0.60))]),
    );
    let p = params(&rec);
    assert_eq!(p.at_as::<f32>(param_path!("geometry.rotate")), Some(0.0));
    assert_eq!(p.at_as::<f32>(param_path!("crop.straighten")), Some(0.0));
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.guide_vertical")),
        Some(0.0)
    );
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.guide_horizontal")),
        Some(0.0)
    );
    let solved = p
        .at_as::<f32>(param_path!("geometry.guide_rotate"))
        .unwrap();
    assert!(
        (2.0..7.0).contains(&solved),
        "a tilted guide solves rotation: {solved}"
    );
    assert_eq!(
        (
            p.at_as::<bool>(param_path!("geometry.constrain")),
            geom_f(&rec, id, "geometry.scale")
        ),
        (Some(false), 100.0),
        "a guide leaves Constrain off: it follows its switch"
    );
    assert_eq!(
        render(&eng, &rec).size,
        Size::new(W, H),
        "non-empty guides also exercise the hidden list/uniform serialization and the shader's \
         manual + solved sums: a guided render keeps the source frame"
    );

    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let p = params(&rec);
    assert!(geom_f(&rec, id, "geometry.scale") > 100.0);
    assert_eq!(p.at_as::<f32>(param_path!("geometry.rotate")), Some(0.0));
    assert_eq!(
        p.at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(false)
    );

    set(&mut rec, "geometry.guides", guides_value(&[]));
    let p = params(&rec);
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.guide_rotate")),
        Some(0.0)
    );
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.guide_vertical")),
        Some(0.0)
    );
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.guide_horizontal")),
        Some(0.0)
    );
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
}

#[test]
fn guided_upright_four_guides_solve_keystone_and_re_solve_on_move() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided4", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params().clone();

    let guides = [
        (Pt::new(0.22, 0.15), Pt::new(0.25, 0.62)),
        (Pt::new(0.72, 0.15), Pt::new(0.75, 0.62)),
        (Pt::new(0.15, 0.32), Pt::new(0.85, 0.28)),
        (Pt::new(0.15, 0.68), Pt::new(0.85, 0.64)),
    ];
    set(&mut rec, "geometry.guides", guides_value(&guides));
    let p = params(&rec);
    assert_eq!(p.at_as::<f32>(param_path!("geometry.vertical")), Some(0.0));
    assert_eq!(
        p.at_as::<f32>(param_path!("geometry.horizontal")),
        Some(0.0)
    );
    assert_eq!(p.at_as::<f32>(param_path!("geometry.rotate")), Some(0.0));
    assert_ne!(
        p.at_as::<f32>(param_path!("geometry.guide_vertical")),
        Some(0.0)
    );
    assert_ne!(
        p.at_as::<f32>(param_path!("geometry.guide_horizontal")),
        Some(0.0)
    );

    let mut moved = guides;
    moved[0].1.x = 0.30;
    set(&mut rec, "geometry.guides", guides_value(&moved));
    let moved_solution = params(&rec)
        .at_as::<f32>(param_path!("geometry.guide_vertical"))
        .unwrap();
    assert_ne!(
        moved_solution,
        p.at_as::<f32>(param_path!("geometry.guide_vertical"))
            .unwrap()
    );
}

fn full_frame_50mm() -> prism_core::io::LensInfo {
    prism_core::io::LensInfo {
        focal_length: Some(50.0),
        crop_factor: Some(1.0),
        ..Default::default()
    }
}

#[test]
fn keystone_uses_the_lens_focal_without_saving_it() {
    let eng = engine();
    let mut with_lens = pattern_record_with_lens(&eng, "geom-focal-a", Some(full_frame_50mm()));
    let mut without = pattern_record(&eng, "geom-focal-b");
    let a = push(&eng, &mut with_lens, "bitmvk.geometry", |_| {});
    let b = push(&eng, &mut without, "bitmvk.geometry", |_| {});
    for (rec, id) in [(&mut with_lens, a), (&mut without, b)] {
        for (path, v) in [
            ("geometry.constrain", ParamValue::Bool(false)),
            ("geometry.vertical", ParamValue::Float(30.0)),
        ] {
            eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
                .unwrap();
        }
    }
    assert_eq!(
        with_lens.find(a).unwrap().params(),
        without.find(b).unwrap().params(),
        "nothing photo-derived is saved"
    );
    let (ra, rb) = (render(&eng, &with_lens), render(&eng, &without));
    assert!(
        max_diff(&ra, &rb) > 0.05,
        "the lens focal changes the keystone"
    );

    let ctx = eng.tool_ctx(Caller::Plan, &with_lens, a).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let p = with_lens.find(a).unwrap().params();
    let fwd = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.forward(Caller::Plan, p, c, at))
    };
    let inv = |p: &prism_core::Params, c: &Ctx, at: Pt| {
        value(def.callbacks.inverse(Caller::Plan, p, c, at))
    };
    let q = Pt::new(0.3, 0.2);
    let back = inv(p, &ctx, fwd(p, &ctx, q));
    assert!((back.x - q.x).abs() < 1e-4 && (back.y - q.y).abs() < 1e-4);
}

#[test]
fn guided_keystone_renders_like_manual_keystone_with_a_lens_focal() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let record = |name: &str, fields: [(&str, f32); 2]| {
        let mut rec = pattern_record_with_lens(&eng, name, Some(full_frame_50mm()));
        push(&eng, &mut rec, "bitmvk.geometry", |p| {
            for (k, v) in fields {
                set_field(p, "geometry", k, v);
            }
            set_field(p, "geometry", "scale_manual", true);
        });
        rec
    };
    let manual = record("geom-gk-a", [("vertical", 24.0), ("horizontal", -18.0)]);
    let guided = record(
        "geom-gk-b",
        [("guide_vertical", 24.0), ("guide_horizontal", -18.0)],
    );
    let (a, b) = (render(&eng, &manual), render(&eng, &guided));
    assert_eq!(a.size, b.size);
    assert_eq!(max_diff(&a, &b), 0.0);
}

#[test]
fn clearing_guides_and_zeroing_sliders_returns_to_identity() {
    let eng = engine();
    let mut rec = pattern_record_with_lens(&eng, "geom-guided-identity", Some(full_frame_50mm()));
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    set(&mut rec, "geometry.vertical", ParamValue::Float(12.0));
    set(
        &mut rec,
        "geometry.guides",
        guides_value(&[
            (Pt::new(0.22, 0.15), Pt::new(0.25, 0.62)),
            (Pt::new(0.72, 0.15), Pt::new(0.75, 0.62)),
        ]),
    );
    assert!(!rec.find(id).unwrap().is_identity(&def).unwrap());
    set(&mut rec, "geometry.guides", guides_value(&[]));
    set(&mut rec, "geometry.vertical", ParamValue::Float(0.0));
    let inst = rec.find(id).unwrap();
    assert!(inst.is_identity(&def).unwrap(), "{:?}", inst.params());
}

#[test]
fn crop_turns_after_the_transform_keep_the_guided_solution() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided-orient", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    let offsets = |rec: &prism_core::EditRecord| {
        let p = rec.find(id).unwrap().params();
        ["guide_vertical", "guide_horizontal", "guide_rotate"].map(|k| {
            p.at_as::<f32>(&prism_core::ParamPath::parse(&format!("geometry.{k}")).unwrap())
                .unwrap()
        })
    };
    set(
        &mut rec,
        "geometry.guides",
        guides_value(&[
            (Pt::new(0.22, 0.15), Pt::new(0.25, 0.62)),
            (Pt::new(0.15, 0.32), Pt::new(0.85, 0.28)),
        ]),
    );
    let before = offsets(&rec);
    set(&mut rec, "crop.rotate90", ParamValue::Enum("90".into()));
    set(&mut rec, "crop.flip_h", ParamValue::Bool(true));
    assert_eq!(offsets(&rec), before);
}

#[test]
fn guided_offsets_add_to_the_manual_values_for_rendering() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut manual = pattern_record(&eng, "geom-guided-render-a");
    push(&eng, &mut manual, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 10.0f32);
        set_field(p, "geometry", "scale_manual", true);
    });
    let mut guided = pattern_record(&eng, "geom-guided-render-b");
    push(&eng, &mut guided, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "guide_rotate", 10.0f32);
        set_field(p, "geometry", "scale_manual", true);
    });
    let a = render(&eng, &manual);
    let b = render(&eng, &guided);
    assert_eq!(a.size, b.size);
    assert_eq!(
        max_diff(&a, &b),
        0.0,
        "a solved offset renders exactly like the same manual value"
    );
}

#[test]
fn whole_frame_geometry_drags_reuse_the_cached_stack_below() {
    let eng = engine();
    let mut rec = add_photo(
        &eng,
        flat_source("geom-drag-cache", Size::new(256, 192), [0.3, 0.2, 0.12]),
    );
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    let geom = push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.3, 0.26), Pt::new(0.7, 0.49)),
        );
        set_field(p, "geometry", "constrain", false);
        set_field(p, "geometry", "rotate", 5.0f32)
    });
    let preview = || RenderRequest::full(RenderScale::new(0.5)).develop_at(RenderScale::new(0.5));
    let (_, first) = eng
        .render(
            &rec,
            &Render::preview(preview(), prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert!(first.dispatches >= 2, "base + resample: {first:?}");

    eng.set_param(
        Caller::Plan,
        &mut rec,
        geom,
        param_path!("crop.straighten"),
        ParamValue::Float(20.0),
    )
    .unwrap();
    let (_, second) = eng
        .render(
            &rec,
            &Render::preview(preview(), prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        (second.cache_hits, second.pixel_units, second.resamples),
        (1, 0, 1),
        "a whole-frame geometry change must only rerun the resample: {second:?}"
    );

    eng.set_param(
        Caller::Plan,
        &mut rec,
        geom,
        param_path!("crop.straighten"),
        ParamValue::Float(38.0),
    )
    .unwrap();
    let (_, third) = eng
        .render(
            &rec,
            &Render::preview(preview(), prism_core::render::NEVER_STALE),
            Encoded,
        )
        .unwrap();
    assert_eq!(
        (third.cache_hits, third.pixel_units, third.resamples),
        (1, 0, 1),
        "{third:?}"
    );

    let roi = Rect::new(Pt::new(0.2, 0.2), Pt::new(0.6, 0.6));
    let (_, roi_stats) = eng
        .render(
            &rec,
            &Render::preview(
                preview().region(eng.region_of(&rec, roi, preview().scale).unwrap()),
                prism_core::render::NEVER_STALE,
            ),
            Encoded,
        )
        .unwrap();
    assert!(roi_stats.dispatches >= 1, "{roi_stats:?}");
}

#[test]
fn v5_constrain_migrates_to_v6_and_behaves_as_before() {
    use prism_core::params::ParamValue as V;
    let eng = engine();
    let mut fitted = flat_record(&eng, "geom-v5-fit", 0.5);
    let fid = push(&eng, &mut fitted, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut fitted,
        fid,
        param_path!("geometry.rotate"),
        V::Float(10.0),
    )
    .unwrap();
    let fit = geom_f(&fitted, fid, "geometry.scale");
    assert!(fit > 100.0);
    let hidden = guides_value_shown(&[(Pt::new(0.2, 0.15), Pt::new(0.24, 0.6), false)]);
    type Case<'a> = (&'a str, Vec<(&'a str, V)>, Option<bool>, bool);
    let cases: Vec<Case> = vec![
        ("untouched", vec![("scale", V::Float(fit))], None, true),
        (
            "untouched, off",
            vec![("scale", V::Float(fit))],
            Some(false),
            true,
        ),
        (
            "untouched, on",
            vec![("scale", V::Float(fit))],
            Some(true),
            true,
        ),
        ("vertical", vec![("vertical", V::Float(20.0))], None, false),
        (
            "vertical, off",
            vec![("vertical", V::Float(20.0))],
            Some(false),
            false,
        ),
        (
            "hidden guide",
            vec![("guides", hidden.clone())],
            None,
            false,
        ),
        (
            "hand scale",
            vec![("scale", V::Float(150.0)), ("scale_manual", V::Bool(true))],
            Some(false),
            false,
        ),
    ];
    for (case, fields, stored, want) in cases {
        let mut rec = flat_record(&eng, "geom-v5-constrain", 0.5);
        let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
        rec.edit_as_an_older_app_saved_it(|rec| {
            let inst = rec.find_mut(id).unwrap();
            *inst = inst.as_saved_at_version(5, |params| {
                if let Some(V::Struct(c)) = params.value_mut("crop") {
                    c.insert("straighten".into(), V::Float(10.0));
                }
                if let Some(V::Struct(g)) = params.value_mut("geometry") {
                    g.insert("rotate".into(), V::Float(10.0));
                    for (k, v) in fields {
                        g.insert(k.into(), v);
                    }
                    match stored {
                        Some(b) => g.insert("constrain".into(), V::Bool(b)),
                        None => g.remove("constrain"),
                    };
                }
            });
        });
        let before = rec.find(id).unwrap().params().clone();

        rec.rec = reopen(&eng, &rec);
        let i = rec.find(id).unwrap();
        assert_eq!(i.tool_version(), current_geometry_version(&eng));
        assert_eq!(
            i.params().at_as::<bool>(param_path!("geometry.constrain")),
            Some(want),
            "{case}"
        );
        let mut rest = i.params().clone();
        let mut old = before.clone();
        for p in [&mut rest, &mut old] {
            if let Some(V::Struct(g)) = p.value_mut("geometry") {
                g.remove("constrain");
            }
        }
        assert_eq!(rest, old, "only constrain is rewritten: {case}");
        assert!(eng.validate(&rec).is_empty(), "{case}");

        let scale = geom_f(&rec, id, "geometry.scale");
        eng.set_param(
            Caller::Plan,
            &mut rec,
            id,
            param_path!("geometry.rotate"),
            V::Float(10.0),
        )
        .unwrap();
        let after = geom_f(&rec, id, "geometry.scale");
        if want {
            assert!(
                (after - fit).abs() <= 0.011,
                "{case}: refit {after} vs {fit}"
            );
        } else {
            assert_eq!(after, scale, "{case}: no refit");
        }
    }
}

#[test]
fn committing_the_crop_views_box_keeps_the_picture() {
    let cases: &[(&str, &[(&str, ParamValue)])] = &[
        (
            "geom-view-tilt",
            &[
                ("crop.aspect", ParamValue::Enum("free".into())),
                ("geometry.rotate", ParamValue::Float(10.0)),
            ],
        ),
        (
            "geom-view-keystone",
            &[
                ("geometry.vertical", ParamValue::Float(40.0)),
                ("geometry.offset_x", ParamValue::Float(12.0)),
                ("geometry.offset_y", ParamValue::Float(-8.0)),
            ],
        ),
        (
            "geom-view-turned",
            &[
                ("crop.aspect", ParamValue::Enum("1_1".into())),
                ("crop.rotate90", ParamValue::Enum("90".into())),
                ("crop.flip_h", ParamValue::Bool(true)),
                ("crop.flip_v", ParamValue::Bool(true)),
                ("geometry.rotate", ParamValue::Float(-7.0)),
                ("geometry.offset_x", ParamValue::Float(10.0)),
            ],
        ),
        (
            "geom-view-perspective",
            &[
                ("crop.aspect", ParamValue::Enum("perspective".into())),
                ("crop.corners", corners_within_the_crop(SKEWED_CORNERS)),
                ("geometry.rotate", ParamValue::Float(25.0)),
            ],
        ),
    ];
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let cb = &def.callbacks;
    for (name, setup) in cases {
        let mut rec = pattern_record(&eng, name);
        let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
        let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
            eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
                .unwrap();
        };
        for (path, v) in *setup {
            set(&mut rec, path, v.clone());
        }
        let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
        let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params().clone();
        let pre = geometry(&eng).pre_crop_frame(&params(&rec), ctx.frame);
        set(
            &mut rec,
            "crop.rect",
            ParamValue::Rect(Rect::new(
                Pt::new(pre[0] * 0.04, pre[1] * 0.06),
                Pt::new(pre[0] * 0.9, pre[1] * 0.85),
            )),
        );
        let rotate = geom_f(&rec, id, "geometry.rotate");
        set(&mut rec, "geometry.rotate", ParamValue::Float(rotate));
        let scale = geom_f(&rec, id, "geometry.scale");
        assert!(scale > 100.5, "{name}: Constrain zoomed in: {scale}");
        let corners = |p: &prism_core::Params| {
            let out = value(cb.bounds(Caller::Plan, p, &ctx, ctx.frame));
            let (w, h) = (out.width(), out.height());
            [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
                .map(|(x, y)| value(cb.inverse(Caller::Plan, p, &ctx, Pt::new(x, y))))
        };
        let before = corners(&params(&rec));

        let tol = 1e-3 * ctx.frame.width().max(ctx.frame.height());
        let same = |a: [Pt; 4], b: [Pt; 4]| {
            a.iter()
                .zip(&b)
                .all(|(p, q)| (p.x - q.x).abs() < tol && (p.y - q.y).abs() < tol)
        };
        let view = geometry(&eng).crop_view(&params(&rec), ctx.frame).unwrap();
        assert_eq!(
            view.at_as::<f32>(param_path!("geometry.scale")),
            Some(100.0),
            "{name}"
        );
        assert!(
            same(corners(&view), before),
            "{name}: the view's box frames the edit's picture"
        );
        set(
            &mut rec,
            "crop.rect",
            view.at(param_path!("crop.rect")).unwrap().clone(),
        );
        assert_eq!(
            geom_f(&rec, id, "geometry.scale"),
            100.0,
            "{name}: back to 100 %"
        );
        let after = corners(&params(&rec));
        assert!(
            same(after, before),
            "{name}: the committed box keeps the picture: {before:?} -> {after:?}"
        );
        set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
        set(&mut rec, "geometry.scale", ParamValue::Float(130.0));
        let off = params(&rec);
        assert_eq!(geometry(&eng).crop_view(&off, ctx.frame).unwrap(), off);
    }

    let mut rec = pattern_record(&eng, "geom-view-offset");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.offset_y"),
        ParamValue::Float(100.0),
    )
    .unwrap();
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let p = rec.find(id).unwrap().params().clone();
    assert!(geom_f(&rec, id, "geometry.scale") > 150.0);
    let view = geometry(&eng).crop_view(&p, ctx.frame).unwrap();
    let r = view.at_as::<Rect>(param_path!("crop.rect")).unwrap();
    let pre = geometry(&eng).pre_crop_frame(&view, ctx.frame);
    let eps = 1e-5;
    assert!(
        r.min.x >= -eps && r.min.y >= -eps && r.max.x <= pre[0] + eps && r.max.y <= pre[1] + eps,
        "{r:?} inside {pre:?}"
    );
}

#[test]
fn a_constrained_corner_drag_reaches_the_frame_corner() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-corner-covered");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(Caller::Plan, rec, id, &ParamPath::parse(path).unwrap(), v)
            .unwrap();
    };
    set(&mut rec, "crop.aspect", ParamValue::Enum("free".into()));
    set(&mut rec, "geometry.rotate", ParamValue::Float(12.0));
    assert!(geom_f(&rec, id, "geometry.scale") > 100.0);
    let ctx = eng.tool_ctx(Caller::Plan, &rec, id).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let view = geometry(&eng)
        .crop_view(rec.find(id).unwrap().params(), ctx.frame)
        .unwrap();
    let start = view.at_as::<Rect>(param_path!("crop.rect")).unwrap();
    assert!(
        geometry(&eng).crop_covered(&view, &ctx),
        "the view's box frames the covered picture"
    );
    let pre = geometry(&eng).pre_crop_frame(&view, ctx.frame);
    let corner = Pt::new(pre[0], pre[1]);
    let mut p = view.clone();
    value(def.drag(Caller::Plan, &mut p, &ctx, "br", corner));
    let r = p.at_as::<Rect>(param_path!("crop.rect")).unwrap();
    assert_eq!(r.min, start.min, "the opposite corner stays");
    assert!(
        (r.max.x - corner.x).abs() < 1e-3 && (r.max.y - corner.y).abs() < 1e-3,
        "the drag lands on the frame corner: {start:?} -> {r:?}"
    );
    assert!(
        !geometry(&eng).crop_covered(&p, &ctx),
        "the tilt leaves white in the grown box"
    );
    let mut q = view.clone();
    let mid = Pt::new(start.center().x, start.center().y);
    value(def.drag(Caller::Plan, &mut q, &ctx, "br", mid));
    let small = q.at_as::<Rect>(param_path!("crop.rect")).unwrap();
    assert!((small.max.x - mid.x).abs() < 1e-3 && (small.max.y - mid.y).abs() < 1e-3);
    assert!(geometry(&eng).crop_covered(&q, &ctx));
    set(&mut rec, "crop.rect", ParamValue::Rect(r));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
}

struct WhatTheCropViewAsks<'a> {
    def: &'a prism_core::tool::ToolDef,
}

impl WhatTheCropViewAsks<'_> {
    fn ctx_of(frame: Rect) -> Ctx {
        Ctx::new(1.0, Size::new(1, 1), frame)
    }

    fn uncropped(&self, p: &prism_core::Params) -> Option<prism_core::Params> {
        Some(value(self.def.uncropped(Caller::Plan, p)))
    }

    fn crop_view(&self, p: &prism_core::Params, frame: Rect) -> Option<prism_core::Params> {
        Some(value(self.def.cropping(
            Caller::Plan,
            p,
            &Self::ctx_of(frame),
        )))
    }

    fn pre_crop_frame(&self, p: &prism_core::Params, frame: Rect) -> [f32; 2] {
        let whole = value(self.def.callbacks.bounds(
            Caller::Plan,
            &value(self.def.uncropped(Caller::Plan, p)),
            &Self::ctx_of(frame),
            frame,
        ));
        [whole.width(), whole.height()]
    }

    fn crop_covered(&self, p: &prism_core::Params, ctx: &Ctx) -> bool {
        let mut constrained = p.clone();
        set_field(&mut constrained, "geometry", "constrain", true);
        value(self.def.cropped(Caller::Plan, &constrained, ctx)).is_empty()
    }

    fn can_constrain(&self, p: &prism_core::Params, ctx: &Ctx) -> bool {
        let mut free = p.clone();
        set_field(&mut free, "geometry", "constrain", false);
        value(self.def.callbacks.fill_blocked(Caller::Plan, &free, ctx)).is_none()
    }
}

fn geometry(eng: &prism_core::Engine) -> WhatTheCropViewAsks<'_> {
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    assert!(
        def.crop_controls().is_some(),
        "geometry declares a crop view"
    );
    WhatTheCropViewAsks { def }
}

#[test]
fn reading_before_a_tool_returns_its_whole_input_frame_whatever_geometry_follows() {
    use prism_core::render::{Stage, Working, WorkingAt};
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let half_crop = |p: &mut prism_core::Params| {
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
            Rect::new(Pt::new(0.25, 0.1), Pt::new(0.75, 0.4)),
        );
    };
    let quarter_turn = |p: &mut prism_core::Params| {
        set_field(
            p,
            "crop",
            "rotate90",
            prism_core::params::OptionKey::new("90"),
        )
    };
    let analysis = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    for (name, geometry) in [
        ("crop", &half_crop as &dyn Fn(&mut prism_core::Params)),
        ("rotate", &quarter_turn),
    ] {
        let mut rec = pattern_record(&eng, name);
        let tone = push(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", 0.5f32)
        });
        push(&eng, &mut rec, "bitmvk.geometry", geometry);
        assert_ne!(
            eng.render_size(Caller::Plan, &rec, RenderRequest::full(RenderScale::SOURCE))
                .unwrap(),
            Size::new(W, H),
            "{name} changes the output size"
        );
        let (before, _) = eng
            .render(&rec, &analysis, WorkingAt(Stage::Before(tone)))
            .unwrap();
        let (source, _) = eng
            .render(&rec, &analysis, prism_core::render::Developed(Working))
            .unwrap();
        assert_eq!(
            before.size,
            Size::new(W, H),
            "{name}: the frame tone reads is the whole source"
        );
        assert_eq!(before.data, source.data, "{name}");
    }
}

#[test]
fn a_render_stopped_after_two_adjacent_geometry_tools_equals_the_final_render_of_that_prefix() {
    use prism_core::render::{Stage, Working, WorkingAt};
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = pattern_record(&eng, "geom-stop-fused");
    push(&eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 8.0f32);
        set_field(p, "geometry", "vertical", 20.0f32);
    });
    let second = push(&eng, &mut rec, "bitmvk.geometry", |p| {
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
            Rect::new(Pt::new(0.05, 0.05), Pt::new(0.55, 0.7)),
        );
    });
    let prefix = rec.clone();
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.5f32)
    });
    let render = Render::final_render(RenderRequest::full(RenderScale::SOURCE));
    let (stopped, stats) = eng
        .render(&rec, &render, WorkingAt(Stage::After(second)))
        .unwrap();
    let (whole, _) = eng.render(&prefix, &render, Working).unwrap();
    assert_eq!(
        stats.resamples, 1,
        "the stopped render fuses the two geometry tools into one resample"
    );
    assert_eq!(stopped.size, whole.size);
    assert_eq!(
        stopped.data, whole.data,
        "stopping after the geometry tools reads what the final render of them gives"
    );
}

#[test]
fn the_first_guide_takes_over_the_manual_corrections_and_later_guides_do_not() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-first-guide", 0.5);
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let manual = ["vertical", "horizontal", "rotate"]
        .map(|k| ParamPath::parse(&format!("geometry.{k}")).unwrap());
    let set_manual = |rec: &mut prism_core::EditRecord| {
        for (path, v) in manual.iter().zip([20.0f32, -10.0, 5.0]) {
            eng.set_param(Caller::Plan, rec, id, path, ParamValue::Float(v))
                .unwrap();
        }
    };
    let manual_values = |rec: &prism_core::EditRecord| {
        manual
            .clone()
            .map(|p| rec.find(id).unwrap().params().at_as::<f32>(&p).unwrap())
    };
    let straighten = |rec: &prism_core::EditRecord| {
        rec.find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("crop.straighten"))
            .unwrap()
    };
    let first = (Pt::new(0.20, 0.15), Pt::new(0.24, 0.60));
    let second = (Pt::new(0.70, 0.15), Pt::new(0.66, 0.60));

    set_manual(&mut rec);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.guides"),
        guides_value(&[first]),
    )
    .unwrap();
    assert_eq!(
        manual_values(&rec),
        [0.0; 3],
        "the first guide zeroes the manual sliders in the same write"
    );
    assert_eq!(
        straighten(&rec),
        0.0,
        "Straighten is the rotate slider shown in Crop"
    );

    set_manual(&mut rec);
    eng.set_param(
        Caller::Plan,
        &mut rec,
        id,
        param_path!("geometry.guides"),
        guides_value(&[first, second]),
    )
    .unwrap();
    assert_eq!(
        manual_values(&rec),
        [20.0, -10.0, 5.0],
        "a second guide leaves them"
    );
}

#[test]
fn a_crop_dragged_back_to_the_full_frame_is_at_its_default_and_does_not_dispatch() {
    let eng = engine();
    let preview = Render::preview(
        RenderRequest::full(RenderScale::SOURCE),
        prism_core::render::NEVER_STALE,
    );
    let dispatches =
        |rec: &prism_core::EditRecord| eng.render(rec, &preview, Encoded).unwrap().1.dispatches;
    let empty = dispatches(&pattern_record(&eng, "geom-full-frame-empty"));
    let mut rec = pattern_record(&eng, "geom-full-frame");
    let id = push(&eng, &mut rec, "bitmvk.geometry", |_| {});
    let set_rect = |rec: &mut prism_core::EditRecord, r: Rect| {
        eng.set_param(
            Caller::Plan,
            rec,
            id,
            param_path!("crop.rect"),
            ParamValue::Rect(r),
        )
        .unwrap();
    };
    set_rect(&mut rec, Rect::new(Pt::new(0.2, 0.1), Pt::new(0.6, 0.5)));
    assert!(dispatches(&rec) > empty, "a crop resamples");
    let full_frame_in_long_edges = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, H as f32 / W as f32));
    set_rect(&mut rec, full_frame_in_long_edges);
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    assert_eq!(
        rec.find(id).unwrap().params(),
        &def.default_params(),
        "the crop is back at its default"
    );
    assert_eq!(dispatches(&rec), empty, "a full-frame crop runs nothing");
}

#[test]
fn a_saved_rect_covering_every_frame_migrates_to_the_full_frame_default() {
    let def = engine()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let mut saved = def.default_params();
    let old_sentinel = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    let cropped = Rect::new(Pt::new(0.1, 0.0), Pt::new(1.0, 0.5));
    for (rect, migrated) in [
        (
            old_sentinel,
            Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)),
        ),
        (cropped, cropped),
    ] {
        if let Some(ParamValue::Struct(crop)) = saved.value_mut("crop") {
            crop.insert("rect".into(), ParamValue::Rect(rect));
        }
        let prism_core::tool::HookOutcome::Value(p) = def.callbacks.migrate(6, saved.clone())
        else {
            panic!("the v6 migration must succeed for {rect:?}");
        };
        assert_eq!(
            p.at_as::<Rect>(param_path!("crop.rect")),
            Some(migrated),
            "{rect:?}"
        );
    }
}

#[test]
fn a_saved_crop_rect_without_corners_migrates_to_the_full_frame_default() {
    let def = engine()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let mut saved = def.default_params();
    if let Some(ParamValue::Struct(crop)) = saved.value_mut("crop") {
        crop.insert("rect".into(), ParamValue::Struct(Default::default()));
    }
    let prism_core::tool::HookOutcome::Value(p) = def.callbacks.migrate(6, saved) else {
        panic!("the v6 migration tolerates a rect without min and max");
    };
    assert_eq!(
        p.at_as::<Rect>(param_path!("crop.rect")),
        Some(Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)))
    );
}

fn current_geometry_version(eng: &prism_core::Engine) -> u32 {
    eng.registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .version
}

#[test]
fn framings_give_each_aspect_choice_its_ratio_in_the_chosen_orientation() {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let landscape_frame = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
    let framings =
        |p: &prism_core::Params| value(def.callbacks.framings(Caller::Plan, p, &landscape_frame));
    let close = |a: Option<f32>, b: f32| a.is_some_and(|a| (a - b).abs() < 1e-5);
    let mut p = def.default_params();
    let auto = framings(&p);
    assert!(close(auto["1_1"].width_over_height, 1.0));
    assert!(
        close(auto["4_5"].width_over_height, 1.25),
        "auto on a landscape frame lies the preset down"
    );
    assert!(close(auto["original"].width_over_height, 1.0 / 0.75));
    assert_eq!(
        (auto["free"].width_over_height, auto["free"].landscape),
        (None, true),
        "free has no ratio"
    );
    set_field(
        &mut p,
        "crop",
        "orientation",
        prism_core::params::OptionKey::new("portrait"),
    );
    let portrait = framings(&p);
    assert!(close(portrait["4_5"].width_over_height, 0.8));
    assert!(close(portrait["original"].width_over_height, 0.75));
    assert!(!portrait["free"].landscape);
    set_field(
        &mut p,
        "crop",
        "orientation",
        prism_core::params::OptionKey::new("auto"),
    );
    set_field(
        &mut p,
        "crop",
        "rotate90",
        prism_core::params::OptionKey::new("90"),
    );
    assert!(
        close(framings(&p)["original"].width_over_height, 0.75),
        "a quarter turn stands the frame up"
    );
}

#[test]
fn a_constrained_crop_refits_to_a_new_context_and_keeps_a_larger_hand_set_scale() {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
    let mut p = def.default_params();
    set_field(&mut p, "geometry", "rotate", 10.0f32);
    let refit = value(def.on_ctx_change(Caller::Plan, &p, &ctx));
    let fit = refit.at_as::<f32>(param_path!("geometry.scale")).unwrap();
    assert!(fit > 100.0, "a tilt needs a zoom to fill the crop: {fit}");
    assert_eq!(
        refit.at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(false)
    );
    set_field(&mut p, "geometry", "scale", 300.0f32);
    set_field(&mut p, "geometry", "scale_manual", true);
    let kept = value(def.on_ctx_change(Caller::Plan, &p, &ctx));
    assert_eq!(
        kept.at_as::<f32>(param_path!("geometry.scale")),
        Some(300.0)
    );
    assert_eq!(
        kept.at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(true)
    );
    set_field(&mut p, "geometry", "constrain", false);
    assert_eq!(
        value(def.on_ctx_change(Caller::Plan, &p, &ctx)),
        p,
        "an unconstrained crop is left alone"
    );
}

#[test]
fn a_constrained_crop_that_no_scale_can_cover_in_a_new_context_zooms_to_the_most_and_lets_constrain_go()
 {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
    let scale_max = match def.params.kind_at(param_path!("geometry.scale")) {
        Some(prism_core::params::ParamKind::Float { max, .. }) => *max,
        other => panic!("geometry.scale: {other:?}"),
    };
    let mut p = def.default_params();
    for (key, v) in [
        ("distortion", -100.0f32),
        ("vertical", -100.0),
        ("horizontal", -100.0),
        ("rotate", -45.0),
        ("aspect", -100.0),
        ("offset_x", 100.0),
        ("offset_y", -100.0),
    ] {
        set_field(&mut p, "geometry", key, v);
    }
    let let_go = value(def.on_ctx_change(Caller::Plan, &p, &ctx));
    assert_eq!(
        let_go.at_as::<f32>(param_path!("geometry.scale")),
        Some(scale_max)
    );
    assert_eq!(
        let_go.at_as::<bool>(param_path!("geometry.scale_manual")),
        Some(false)
    );
    assert_eq!(
        let_go.at_as::<bool>(param_path!("geometry.constrain")),
        Some(false),
        "a crop no zoom covers is no longer constrained"
    );
}

#[test]
fn leaving_the_crop_view_keeps_constrain_for_every_covered_crop_and_lets_it_go_for_every_uncovered_one()
 {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
    let let_go = [("geometry.constrain".to_string(), ParamValue::Bool(false))];
    let wrote = |p: &prism_core::Params| -> Vec<(String, ParamValue)> {
        value(def.cropped(Caller::Plan, p, &ctx))
            .iter()
            .map(|(path, v)| (path.to_string(), v.clone()))
            .collect()
    };
    type ChangeFromTheDefaults = fn(&mut prism_core::Params);
    let changes: [(&str, ChangeFromTheDefaults); 4] = [
        ("a tilt", |p| set_field(p, "geometry", "rotate", 10.0f32)),
        ("a keystone", |p| {
            set_field(p, "geometry", "vertical", 60.0f32)
        }),
        ("a sideways keystone and a tilt", |p| {
            set_field(p, "geometry", "horizontal", -40.0f32);
            set_field(p, "geometry", "rotate", -5.0f32);
        }),
        ("a crop moved to a corner and tilted", |p| {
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
                Rect::new(Pt::new(0.0, 0.0), Pt::new(0.4, 0.3)),
            );
            set_field(p, "geometry", "rotate", 20.0f32);
        }),
    ];
    for (what, change) in changes {
        let mut p = def.default_params();
        change(&mut p);
        assert_eq!(wrote(&p), let_go, "{what} at 100% uncovers the crop");
        let fitted = value(def.on_ctx_change(Caller::Plan, &p, &ctx));
        assert_eq!(
            fitted.at_as::<bool>(param_path!("geometry.constrain")),
            Some(true),
            "{what} has a covering zoom"
        );
        assert!(
            wrote(&fitted).is_empty(),
            "{what} at its covering zoom keeps constrain"
        );
        set_field(&mut p, "geometry", "constrain", false);
        assert!(
            wrote(&p).is_empty(),
            "{what} with constrain already off writes nothing"
        );
    }
}

#[test]
fn leaving_the_crop_view_lets_constrain_go_only_when_the_crop_is_uncovered() {
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let ctx = Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75));
    let mut p = def.default_params();
    assert!(
        value(def.cropped(Caller::Plan, &p, &ctx)).is_empty(),
        "an untouched photo covers its crop"
    );
    set_field(&mut p, "geometry", "rotate", 10.0f32);
    let writes = value(def.cropped(Caller::Plan, &p, &ctx));
    let wrote: Vec<_> = writes
        .iter()
        .map(|(path, v)| (path.to_string(), v.clone()))
        .collect();
    assert_eq!(
        wrote,
        [("geometry.constrain".to_string(), ParamValue::Bool(false))],
        "a tilt at 100% uncovers the corners"
    );
}

struct PerspectiveCropOfATool {
    def: prism_core::tool::ToolDef,
    ctx: Ctx,
    params: prism_core::Params,
}

impl PerspectiveCropOfATool {
    fn of(rect: Rect, corners: [Pt; 4]) -> Self {
        let def = engine()
            .registry()
            .tool(&ToolId::new("bitmvk.geometry"))
            .unwrap()
            .clone();
        let mut params = def.default_params();
        let perspective = prism_core::params::OptionKey::new("perspective");
        set_field(&mut params, "crop", "aspect", perspective);
        set_field(&mut params, "crop", "rect", rect);
        let corners = corners_within_the_crop(corners);
        set_field(&mut params, "crop", "corners", corners);
        Self {
            def,
            ctx: Ctx::new(1.0, Size::new(1, 1), Rect::from_size(1.0, 0.75)),
            params,
        }
    }

    fn corners(&self) -> [Pt; 4] {
        let handles = value(
            self.def
                .callbacks
                .handles(Caller::Plan, &self.params, &self.ctx),
        );
        ["tl", "tr", "br", "bl"].map(|id| handles.iter().find(|h| h.id == id).unwrap().at)
    }

    fn drag(&mut self, handle: &str, to: Pt) {
        value(
            self.def
                .drag(Caller::Plan, &mut self.params, &self.ctx, handle, to),
        );
    }

    fn change(&mut self, path: &str, v: ParamValue) {
        self.def
            .apply_param_with(
                Caller::Plan,
                &mut self.params,
                &ParamPath::parse(path).unwrap(),
                v,
                || self.ctx.clone(),
            )
            .unwrap();
    }

    fn output_size(&self) -> [f32; 2] {
        let out = value(self.def.callbacks.bounds(
            Caller::Plan,
            &self.params,
            &self.ctx,
            self.ctx.frame,
        ));
        [out.width(), out.height()]
    }

    fn photo_at(&self, share_of_the_output: [f32; 2]) -> Pt {
        let size = self.output_size();
        let [x, y] = [0, 1].map(|i| share_of_the_output[i] * size[i]);
        value(
            self.def
                .callbacks
                .inverse(Caller::Plan, &self.params, &self.ctx, Pt::new(x, y)),
        )
    }
}

const OUTPUT_CORNERS: [[f32; 2]; 4] = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];

#[track_caller]
fn assert_same_points(got: [Pt; 4], want: [Pt; 4], what: &str) {
    assert!(
        got.iter().zip(&want).all(|(g, w)| g.dist(*w) < 1e-4),
        "{what}: {got:?}, expected {want:?}"
    );
}

fn inner_rect() -> Rect {
    Rect::new(Pt::new(0.2, 0.15), Pt::new(0.8, 0.6))
}

const RECT_CORNERS: [Pt; 4] = [
    Pt { x: 0.0, y: 0.0 },
    Pt { x: 1.0, y: 0.0 },
    Pt { x: 1.0, y: 1.0 },
    Pt { x: 0.0, y: 1.0 },
];

#[test]
fn a_perspective_crop_drags_each_corner_in_any_direction_and_leaves_the_others() {
    for (i, handle) in ["tl", "tr", "br", "bl"].into_iter().enumerate() {
        for (dx, dy) in [(0.1, 0.0), (0.0, 0.08), (-0.1, 0.05), (0.07, -0.1)] {
            let mut crop = PerspectiveCropOfATool::of(inner_rect(), RECT_CORNERS);
            let mut want = crop.corners();
            want[i] = Pt::new(want[i].x + dx, want[i].y + dy);
            crop.drag(handle, want[i]);
            assert_same_points(crop.corners(), want, handle);
        }
    }
    let mut crop = PerspectiveCropOfATool::of(inner_rect(), RECT_CORNERS);
    let mut want = crop.corners();
    crop.drag("tl", Pt::new(-3.0, 0.3));
    want[0] = Pt::new(0.0, 0.3);
    assert_same_points(crop.corners(), want, "held inside the frame");
}

#[test]
fn a_perspective_corner_stops_before_the_crop_turns_concave() {
    for (i, handle) in ["tl", "tr", "br", "bl"].into_iter().enumerate() {
        let mut crop = PerspectiveCropOfATool::of(inner_rect(), RECT_CORNERS);
        let before = crop.corners();
        let opposite = before[(i + 2) % 4];
        crop.drag(handle, opposite);
        let after = crop.corners();
        for n in 0..4 {
            let [a, b, c] = [0, 1, 2].map(|step| after[(n + step) % 4]);
            let turn = (b.x - a.x) * (c.y - b.y) - (b.y - a.y) * (c.x - b.x);
            assert!(turn > 0.0, "{handle} past the diagonal: {after:?}");
        }
        assert!(
            after[i].dist(before[i]) > 0.2,
            "{handle} follows until then"
        );
        crop.drag(handle, before[i]);
        assert_same_points(crop.corners(), before, "and comes back");
    }
}

#[test]
fn a_perspective_crop_is_straightened_into_the_whole_output() {
    let crop = PerspectiveCropOfATool::of(inner_rect(), SKEWED_CORNERS);
    let corners = crop.corners();
    assert_same_points(
        OUTPUT_CORNERS.map(|at| crop.photo_at(at)),
        corners,
        "output corners",
    );
    let longer = |a: [usize; 2], b: [usize; 2]| {
        [a, b]
            .map(|[from, to]| corners[from].dist(corners[to]))
            .into_iter()
            .fold(0.0, f32::max)
    };
    let [w, h] = crop.output_size();
    assert!((w - longer([0, 1], [3, 2])).abs() < 1e-5 && (h - longer([1, 2], [0, 3])).abs() < 1e-5);
    let centre = crop.photo_at([0.5, 0.5]);
    let back = value(
        crop.def
            .callbacks
            .forward(Caller::Plan, &crop.params, &crop.ctx, centre),
    );
    assert!(back.dist(Pt::new(w * 0.5, h * 0.5)) < 1e-4, "{back:?}");
    let on_both_diagonals = |a: Pt, b: Pt| {
        ((b.x - a.x) * (centre.y - a.y) - (b.y - a.y) * (centre.x - a.x)).abs() < 1e-4
    };
    assert!(
        on_both_diagonals(corners[0], corners[2]) && on_both_diagonals(corners[1], corners[3]),
        "straight lines stay straight"
    );
}

#[test]
fn a_perspective_crop_with_the_corners_of_its_rect_is_the_free_crop() {
    let mut crop = PerspectiveCropOfATool::of(inner_rect(), RECT_CORNERS);
    let perspective = (crop.output_size(), crop.photo_at([0.3, 0.7]));
    crop.change("crop.aspect", ParamValue::Enum("free".into()));
    assert_eq!((crop.output_size(), crop.photo_at([0.3, 0.7])), perspective);
}

#[test]
fn saved_corners_that_are_not_convex_crop_to_the_rect() {
    let mut folded = RECT_CORNERS;
    folded.swap(0, 2);
    let crop = PerspectiveCropOfATool::of(inner_rect(), folded);
    let rect = PerspectiveCropOfATool::of(inner_rect(), RECT_CORNERS);
    assert_same_points(crop.corners(), rect.corners(), "folded corners");
    assert_eq!(crop.output_size(), rect.output_size());
}

#[test]
fn flips_mirror_the_perspective_corners_and_a_quarter_turn_resets_them() {
    for (path, seen_before_at) in [
        (
            "crop.flip_h",
            (|[u, v]| [1.0 - u, v]) as fn([f32; 2]) -> [f32; 2],
        ),
        ("crop.flip_v", |[u, v]| [u, 1.0 - v]),
    ] {
        let mut crop = PerspectiveCropOfATool::of(inner_rect(), SKEWED_CORNERS);
        let outputs = [[0.0, 0.0], [0.9, 0.2], [0.4, 0.7], [0.1, 1.0]];
        let want = outputs.map(|at| crop.photo_at(seen_before_at(at)));
        crop.change(path, ParamValue::Bool(true));
        assert_same_points(outputs.map(|at| crop.photo_at(at)), want, path);
    }
    let mut crop = PerspectiveCropOfATool::of(inner_rect(), SKEWED_CORNERS);
    crop.change("crop.rotate90", ParamValue::Enum("90".into()));
    let whole = Rect::from_size(0.75, 1.0);
    assert_same_points(
        crop.corners(),
        [
            whole.min,
            Pt::new(whole.max.x, 0.0),
            whole.max,
            Pt::new(0.0, whole.max.y),
        ],
        "turned",
    );
}

#[test]
fn constrain_fits_the_perspective_corners_and_not_their_rect() {
    let whole = Rect::from_size(1.0, 0.75);
    let diamond = [(0.5, 0.0), (1.0, 0.5), (0.5, 1.0), (0.0, 0.5)].map(|(x, y)| Pt::new(x, y));
    let scale_after_a_tilt = |corners: [Pt; 4]| {
        let mut crop = PerspectiveCropOfATool::of(whole, corners);
        crop.change("geometry.rotate", ParamValue::Float(-8.0));
        let scale = crop.params.at_as::<f32>(param_path!("geometry.scale"));
        assert!(
            value(crop.def.cropped(Caller::Plan, &crop.params, &crop.ctx)).is_empty(),
            "constrain holds: the corners are covered"
        );
        scale.unwrap()
    };
    let rect = scale_after_a_tilt(RECT_CORNERS);
    let skewed = scale_after_a_tilt(SKEWED_CORNERS);
    assert_eq!(
        scale_after_a_tilt(diamond),
        100.0,
        "corners at the middle of each side stay covered"
    );
    assert!(
        skewed > 100.0 && skewed < rect,
        "skewed corners zoom in, by less than their rect: {skewed} against {rect}"
    );
    let mut uncovered = PerspectiveCropOfATool::of(whole, SKEWED_CORNERS);
    set_field(&mut uncovered.params, "geometry", "rotate", 20.0f32);
    assert!(
        !value(
            uncovered
                .def
                .cropped(Caller::Plan, &uncovered.params, &uncovered.ctx)
        )
        .is_empty(),
        "corners left uncovered let constrain go"
    );
}

#[test]
fn v7_crops_migrate_to_the_corners_of_their_rect() {
    let def = engine()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let mut saved = def.default_params();
    if let Some(ParamValue::Struct(crop)) = saved.value_mut("crop") {
        crop.remove("corners");
    }
    assert_eq!(
        value(def.callbacks.migrate(7, saved)),
        def.default_params(),
        "an untouched v7 crop is still at its defaults"
    );
}
