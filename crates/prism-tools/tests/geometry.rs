//! Tests for `builtin.geometry` (crop, aspect + orientation, level linking through
//! `Engine::set_param`, Constrain crop, rotate90, flip, distortion, perspective, extreme
//! values, composition, tiling, migration) and post-geometry coordinates (vignette, masks).

mod common;
use common::*;
use prism_core::edit::StackEntry;
use prism_core::{Combine, ParamPath, ParamValue, Pt, Rect, RenderRequest, Size, ToolId};

#[test]
fn geometry_identity_at_defaults() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "geom-id"));
    let mut rec = pattern_record(&eng, "geom-id");
    push(&eng, &mut rec, "builtin.geometry", |_| {});
    let (out, stats) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(stats.resamples, 0);
    assert_eq!(out.size, base.size);
    assert_eq!(out.data, base.data);
}

#[test]
fn crop_and_aspect_change_output_frame_size_exactly() {
    let eng = engine();
    // Free crop: 16..48 × 8..40 -> exact 32×32 px.
    let mut rec = pattern_record(&eng, "geom-crop");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 1usize); // Free
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.25, 0.125), Pt::new(0.75, 0.625)),
        );
    });
    let out = render(&eng, &rec);
    assert_eq!(out.size, Size::new(32, 32));

    // (aspect, orientation) on a 64×48 photo. Presets are orientation-free: Landscape is
    // max(r, 1/r), Portrait min(r, 1/r), Auto follows the photo.
    for (aspect, orientation, want) in [
        (2usize, 0usize, Size::new(48, 48)), // 1:1
        (7, 0, Size::new(64, 36)),           // 9:16, Auto on a landscape photo -> 16:9
        (7, 1, Size::new(64, 36)),           // 9:16 Landscape
        (7, 2, Size::new(27, 48)),           // 9:16 Portrait
        (3, 1, Size::new(60, 48)),           // 4:5 Landscape -> 5:4
        (3, 2, Size::new(38, 48)),           // 4:5 Portrait
        (0, 2, Size::new(36, 48)),           // Original Portrait -> 3:4
        (0, 1, Size::new(64, 48)),           // Original Landscape = the photo
    ] {
        let mut rec = pattern_record(&eng, "geom-aspect");
        push(&eng, &mut rec, "builtin.geometry", |p| {
            set_field(p, "crop", "aspect", aspect);
            set_field(p, "crop", "orientation", orientation);
        });
        assert_eq!(
            eng.render_size(&rec, RenderRequest::full(1.0)).unwrap(),
            want,
            "aspect {aspect} orientation {orientation}"
        );
    }

    // Auto follows a rotate 90°: 4:5 on the turned (portrait) frame is portrait.
    let mut rec = pattern_record(&eng, "geom-auto90");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 3usize);
        set_field(p, "crop", "rotate90", 1usize);
    });
    assert_eq!(
        eng.render_size(&rec, RenderRequest::full(1.0)).unwrap(),
        Size::new(48, 60)
    );
}

/// The geometry instance's value at `path` as f32.
fn geom_f(rec: &prism_core::EditRecord, id: prism_core::InstanceId, path: &str) -> f32 {
    rec.find(id).unwrap().params.get_at_as(path).unwrap()
}

#[test]
fn level_one_edits_write_level_two_values_through_set_param() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-link");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap()
    };

    // Straighten is geometry.rotate. Constrain (on by default) belongs to the Geometry tab:
    // Straighten (Crop & Rotate) leaves Scale alone, the same tilt through Rotate zooms to
    // cover the frame.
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

    // And back: the Geometry tab's Rotate shows up as Straighten.
    set(&mut rec, "geometry.rotate", ParamValue::Float(-20.0));
    assert_eq!(geom_f(&rec, id, "crop.straighten"), -20.0);
    assert!(
        geom_f(&rec, id, "geometry.scale") > fit10,
        "a bigger tilt zooms more"
    );

    // With `geometry.constrain` switched off, perspective leaves the frame unzoomed, and
    // zooms to cover once it is turned back on.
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

    // Lowering Scale below the fit by hand switches Constrain off, so the toggle is honest.
    set(&mut rec, "geometry.scale", ParamValue::Float(fit_v - 5.0));
    let p = &rec.find(id).unwrap().params;
    assert_eq!(p.get_at_as::<bool>("geometry.constrain"), Some(false));
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        fit_v - 5.0,
        "never rewritten"
    );

    // Constrain on fits again; off returns to 100 % (tilt without zoom while Geometry is touched).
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

    // Rotate 90° starts a fresh crop (the old rect was in the other orientation).
    set(
        &mut rec,
        "crop.rect",
        ParamValue::Rect(Rect::new(Pt::new(0.1, 0.1), Pt::new(0.5, 0.4))),
    );
    set(&mut rec, "crop.rotate90", ParamValue::Enum(1));
    let r: Rect = rec.find(id).unwrap().params.get_at_as("crop.rect").unwrap();
    assert_eq!(r, Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0)));

    // set_param validates: out of range and unknown paths fail and change nothing.
    let before = rec.clone();
    assert!(
        eng.set_param(
            &mut rec,
            id,
            &"crop.straighten".into(),
            ParamValue::Float(60.0)
        )
        .is_err()
    );
    assert!(
        eng.set_param(
            &mut rec,
            id,
            &"crop.portrait".into(),
            ParamValue::Bool(true)
        )
        .is_err()
    );
    assert_eq!(
        rec.find(id).unwrap().params,
        before.find(id).unwrap().params
    );
}

#[test]
fn constrain_on_straighten_15_leaves_no_empty_pixels() {
    let eng = engine();
    let grey = px(&render(&eng, &flat_record(&eng, "geom-str", 0.5)), 0, 0);
    for angle in [-35.0f32, -15.0, 7.5, 15.0, 35.0, 45.0] {
        let mut rec = flat_record(&eng, "geom-str", 0.5);
        let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
        // The tilt through the Geometry tab's Rotate (the same value as Straighten), which
        // Constrain fits.
        eng.set_param(
            &mut rec,
            id,
            &"geometry.rotate".into(),
            ParamValue::Float(angle),
        )
        .unwrap();
        let out = render(&eng, &rec);
        assert_eq!(
            out.size,
            Size::new(W, H),
            "{angle}°: the frame keeps its size"
        );
        // No white (uncovered) pixel anywhere, corners included: every pixel is the grey.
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

#[test]
fn constrain_off_keeps_the_frame_with_white_corners_and_a_fixed_centre() {
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "geom-off"));
    let mut rec = pattern_record(&eng, "geom-off");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    // Switch `geometry.constrain` off so the tilt stays unconstrained.
    eng.set_param(
        &mut rec,
        id,
        &"geometry.constrain".into(),
        ParamValue::Bool(false),
    )
    .unwrap();
    eng.set_param(
        &mut rec,
        id,
        &"crop.straighten".into(),
        ParamValue::Float(15.0),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
    let out = render(&eng, &rec);
    assert_eq!(out.size, base.size, "tilt without zoom keeps the frame");
    for (x, y) in [(0, 0), (W - 1, 0), (0, H - 1), (W - 1, H - 1)] {
        assert_eq!(px(&out, x, y), [1.0; 4], "corner ({x},{y}) is opaque white");
    }
    // The rotation is about the frame centre: the pixels around it barely move.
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
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "geom-dist"));
    let mut rec = pattern_record(&eng, "geom-dist");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "distortion", 0.0f32);
    });
    let (out, stats) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(stats.resamples, 0);
    assert_eq!(out.data, base.data);

    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let (fwd, inv) = (
        def.callbacks.forward.clone().unwrap(),
        def.callbacks.inverse.clone().unwrap(),
    );
    for d in [-100.0f32, -40.0, 40.0, 100.0] {
        let mut rec = pattern_record(&eng, "geom-dist");
        let id = push(&eng, &mut rec, "builtin.geometry", |p| {
            set_field(p, "geometry", "distortion", d);
        });
        let ctx = eng.tool_ctx(&rec, id).unwrap();
        let p = &rec.find(id).unwrap().params;
        // Every output position, corners included, reads a finite input position that maps
        // forward to where it came from.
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
        // The centre never moves.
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
    // Tilt the full frame (Rotate, which Constrain fits): the reference fit.
    let mut full = flat_record(&eng, "geom-fit-full", 0.5);
    let full_id = push(&eng, &mut full, "builtin.geometry", |_| {});
    eng.set_param(
        &mut full,
        full_id,
        &"geometry.rotate".into(),
        ParamValue::Float(10.0),
    )
    .unwrap();
    let fit_full = geom_f(&full, full_id, "geometry.scale");

    // The same tilt on a central-quarter crop needs less zoom to cover only that crop. The
    // box is set first (crop changes never refit), then the tilt fits it.
    let mut rec = flat_record(&eng, "geom-fit-crop", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let frame = eng.tool_ctx(&rec, id).unwrap().frame;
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
    eng.set_param(&mut rec, id, &"crop.rect".into(), ParamValue::Rect(crop))
        .unwrap();
    eng.set_param(
        &mut rec,
        id,
        &"geometry.rotate".into(),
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
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let frame = eng.tool_ctx(&rec, id).unwrap().frame;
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
    eng.set_param(&mut rec, id, &"crop.rect".into(), ParamValue::Rect(r))
        .unwrap();
    let before = render(&eng, &rec);
    eng.set_param(&mut rec, id, &"crop.flip_h".into(), ParamValue::Bool(true))
        .unwrap();
    let mirrored: Rect = rec.find(id).unwrap().params.get_at_as("crop.rect").unwrap();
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
    let eng = engine();
    let base = render(&eng, &pattern_record(&eng, "geom-perm"));

    // 90° clockwise: (x, y) in H×W reads (y, H - 1 - x) from W×H.
    let mut rec = pattern_record(&eng, "geom-r90");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "rotate90", 1usize);
    });
    let r90 = render(&eng, &rec);
    assert_eq!(r90.size, Size::new(H, W));
    for y in 0..r90.size.h {
        for x in 0..r90.size.w {
            assert_eq!(px(&r90, x, y), px(&base, y, H - 1 - x), "90° ({x},{y})");
        }
    }

    // 180°: (x, y) reads (W - 1 - x, H - 1 - y).
    let mut rec = pattern_record(&eng, "geom-r180");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "rotate90", 2usize);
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

    // 270° clockwise (90° CCW): (x, y) in H×W reads (W - 1 - y, x).
    let mut rec = pattern_record(&eng, "geom-r270");
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "rotate90", 3usize);
    });
    let r270 = render(&eng, &rec);
    assert_eq!(r270.size, Size::new(H, W));
    for y in 0..r270.size.h {
        for x in 0..r270.size.w {
            assert_eq!(px(&r270, x, y), px(&base, W - 1 - y, x), "270° ({x},{y})");
        }
    }

    // Horizontal + vertical flip: exact pixel permutation.
    let mut rec = pattern_record(&eng, "geom-flips");
    push(&eng, &mut rec, "builtin.geometry", |p| {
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
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let fwd = def.callbacks.forward.as_ref().unwrap();
    let inv = def.callbacks.inverse.as_ref().unwrap();

    // Test forward/inverse exact roundtrip across all perspective params combined.
    let mut rec = pattern_record(&eng, "geom-persp");
    let id = push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "vertical", 50.0f32);
        set_field(p, "geometry", "horizontal", -40.0f32);
        set_field(p, "geometry", "rotate", 4.0f32);
        set_field(p, "geometry", "aspect", 30.0f32);
        set_field(p, "geometry", "scale", 115.0f32);
        set_field(p, "geometry", "offset_x", 10.0f32);
        set_field(p, "geometry", "offset_y", -15.0f32);
    });
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let p = &rec.find(id).unwrap().params;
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

    // Pure vertical keystone (+100): center stays fixed; top edge widens, bottom edge narrows.
    let mut rec = pattern_record(&eng, "geom-vkey");
    let id = push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "vertical", 100.0f32);
    });
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let p = &rec.find(id).unwrap().params;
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

    // Verify GPU shader agrees with CPU inverse at a known interior pixel.
    let base = render(&eng, &pattern_record(&eng, "geom-vkey-base"));
    let warped = render(&eng, &rec);
    // Pixel (32, 24) is near center; check pixel (44, 16) maps through CPU inverse.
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
    let eng = engine();
    let build = |eng: &prism_core::Engine, name: &str| {
        let mut rec = pattern_record(eng, name);
        push(eng, &mut rec, "builtin.geometry", |p| {
            set_field(p, "geometry", "vertical", 30.0f32);
            set_field(p, "geometry", "horizontal", -20.0f32);
            set_field(p, "geometry", "scale", 110.0f32);
            set_field(p, "geometry", "rotate", 8.0f32);
            set_field(p, "crop", "rotate90", 1usize);
            set_field(p, "crop", "flip_h", true);
        });
        push(eng, &mut rec, "builtin.geometry", |p| {
            set_field(p, "crop", "aspect", 1usize);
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
    let (whole, s) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
    assert_eq!(
        s.resamples, 1,
        "two consecutive geometry tools compose into one resample"
    );

    let eng_tiled = engine();
    eng_tiled.set_max_tile(48);
    let rec_tiled = build(&eng_tiled, "geom-comp");
    let (tiled, st) = eng_tiled
        .render_pixels(&rec_tiled, RenderRequest::full(1.0))
        .unwrap();
    assert!(st.tiles > 1, "must tile at max_tile 48");
    assert_eq!(whole.size, tiled.size);
    assert!(
        max_diff(&whole, &tiled) < 1e-6,
        "tiled must equal untiled: diff {}",
        max_diff(&whole, &tiled)
    );
}

#[test]
fn vignette_after_straighten_is_centered_and_axis_aligned_on_output_frame() {
    // Regression test for Bug 2: straighten 15°, then vignette.
    // The vignette's darkest pixels must be the output frame's corners, and on a flat grey
    // image the result must be symmetric about BOTH output frame axes (not rotated 15°).
    let eng = engine();
    let (sw, sh) = (256u32, 192u32);
    let mut rec = eng
        .add_source(prism_core::io::SourceImage::new(
            prism_core::edit::SourceId("vig-after-straighten".into()),
            prism_core::util::hash_bytes(b"vig-after-straighten"),
            Size::new(sw, sh),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.5, 0.5, 0.5, 1.0]; (sw * sh) as usize]),
        ))
        .unwrap();
    rec.output.dither = false;

    let g_idx = eng.insert_index(&rec, &ToolId::new("builtin.geometry"));
    let g = inst(&eng, &mut rec, "builtin.geometry", |_| {});
    let g_id = g.id;
    rec.stack.insert(g_idx, StackEntry::Tool(g));
    // Through set_param on Rotate (the same value as Straighten), so Constrain crop zooms
    // the tilt to cover the frame.
    eng.set_param(
        &mut rec,
        g_id,
        &"geometry.rotate".into(),
        ParamValue::Float(15.0),
    )
    .unwrap();

    let v_idx = eng.insert_index(&rec, &ToolId::new("builtin.vignette"));
    assert_eq!(v_idx, 1, "vignette must insert after geometry");
    let v = inst(&eng, &mut rec, "builtin.vignette", |p| {
        p.set("amount", -100.0f32);
        p.set("midpoint", 50.0f32);
        p.set("feather", 50.0f32);
    });
    rec.stack.insert(v_idx, StackEntry::Tool(v));

    let out = render(&eng, &rec);
    let (w, h) = (out.size.w, out.size.h);
    let center = px(&out, w / 2, h / 2)[0];
    let corners = [
        px(&out, 0, 0)[0],
        px(&out, w - 1, 0)[0],
        px(&out, 0, h - 1)[0],
        px(&out, w - 1, h - 1)[0],
    ];
    // Corners must be opaque (no transparent/black straighten wedges) and visibly darkened.
    for &(cx, cy) in &[(0, 0), (w - 1, 0), (0, h - 1), (w - 1, h - 1)] {
        assert!(px(&out, cx, cy)[3] > 0.99, "corner ({cx},{cy}) opaque");
    }
    for &c in &corners {
        assert!(
            c < center - 0.15,
            "corner ({c}) must be much darker than center ({center})"
        );
    }
    // All 4 corners must be darker than the midpoints of all 4 edges.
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
    // Axis symmetry about BOTH horizontal and vertical axes of the output frame.
    // (Bicubic resampling of the zoomed tilt leaves at most ~0.01 of asymmetry.)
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
    let g = push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 2usize); // 1:1 square
    });
    // A tilt Constrain fits (Rotate; Straighten would leave Scale at 100 %).
    eng.set_param(
        &mut rec,
        g,
        &"geometry.rotate".into(),
        ParamValue::Float(12.0),
    )
    .unwrap();
    let out_sz = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    let side_pt = out_sz.w as f32 / W as f32;
    let center = Pt::new(side_pt * 0.5, side_pt * 0.5);
    let src = inst(&eng, &mut rec, "builtin.mask.radial", |p| {
        p.set("center", center);
        p.set("radius_x", side_pt * 0.25);
        p.set("radius_y", side_pt * 0.25);
        p.set("feather", 20.0f32);
    });
    let exp = inst(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 2.0f32)
    });
    let ms = masked(
        &mut rec,
        "post-geom",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(exp)],
    );
    rec.stack.push(StackEntry::Masked(ms));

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

/// Review fix: `Exec::geometry_back` overflowed i32 when extreme perspective sent the
/// sampled positions past the horizon. Every slider at an end, in mixes that zoom in (400 %)
/// and out (50 %) with the horizon in view, must render finite pixels without panicking,
/// and tiled exactly like untiled wherever tiling is possible.
#[test]
fn all_extreme_sliders_render_finite_and_tile_exactly() {
    // A smooth 256×192 gradient: big enough that 50 % zoom-outs can still tile in 128 px.
    let (sw, sh) = (256u32, 192u32);
    let source = |eng: &prism_core::Engine, name: &str| {
        let data = (0..sh)
            .flat_map(|y| {
                (0..sw).map(move |x| [x as f32 / sw as f32, y as f32 / sh as f32, 0.3, 1.0])
            })
            .collect();
        eng.add_source(prism_core::io::SourceImage::new(
            prism_core::edit::SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(sw, sh),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(data),
        ))
        .unwrap()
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
            push(eng, &mut rec, "builtin.geometry", |p| {
                for (k, v) in keys.iter().zip(vals) {
                    set_field(p, "geometry", k, v);
                }
                set_field(p, "crop", "rotate90", 3usize);
                set_field(p, "crop", "flip_h", true);
            });
            rec
        };
        let whole = render(&eng, &build(&eng));
        assert!(
            whole.data.iter().flatten().all(|v| v.is_finite()),
            "combo {n}"
        );
        let tiled = eng_tiled.render_pixels(&build(&eng_tiled), RenderRequest::full(1.0));
        let (tiled, st) = match tiled {
            Ok(t) => t,
            // With the horizon in view (only when zoomed out with Constrain off) the
            // positions near it are unbounded, so every tile reads the whole input: the
            // render refuses to tile, cleanly, rather than overflowing.
            Err(e) if vals[5] < 100.0 && e.to_string().contains("cannot tile") => {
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
    let id = push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "crop", "aspect", 2usize);
        set_field(p, "crop", "rotate90", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.1, 0.1), Pt::new(0.4, 0.5)),
        );
    });
    eng.set_param(
        &mut rec,
        id,
        &"crop.straighten".into(),
        ParamValue::Float(8.0),
    )
    .unwrap();
    let cropped = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(cropped.w < H && cropped.h < W, "{cropped:?}");
    let full = prism_tools::geometry_uncropped(&rec.find(id).unwrap().params).unwrap();
    assert_eq!(
        full.get_at("geometry"),
        rec.find(id).unwrap().params.get_at("geometry")
    );
    rec.find_mut(id).unwrap().params = full;
    // The whole turned frame (rotate 90° kept), no crop.
    assert_eq!(
        eng.render_size(&rec, RenderRequest::full(1.0)).unwrap(),
        Size::new(H, W)
    );
}

#[test]
fn constrain_only_zooms_in_and_returns_to_100_after_the_tilt_is_removed() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-fit-up", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let frame = eng.tool_ctx(&rec, id).unwrap().frame;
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
    eng.set_param(&mut rec, id, &"crop.rect".into(), ParamValue::Rect(crop))
        .unwrap();
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "a small crop starts at 100%"
    );

    // 1° on the central half needs no extra cover, and no fit may drop below 100%.
    for angle in [-30.0f32, -1.0, 1.0, 30.0] {
        eng.set_param(
            &mut rec,
            id,
            &"crop.straighten".into(),
            ParamValue::Float(angle),
        )
        .unwrap();
        let fit = geom_f(&rec, id, "geometry.scale");
        assert!(fit >= 100.0, "{angle}° fit zoomed out to {fit}%");
        eng.set_param(
            &mut rec,
            id,
            &"crop.straighten".into(),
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
    let img = prism_core::io::SourceImage::new(
        prism_core::edit::SourceId("geom-bowed".into()),
        prism_core::util::hash_bytes(b"geom-bowed"),
        Size::new(sw, sh),
        prism_core::Primaries::REC709,
        prism_core::io::SourcePixels::Rgb(vec![[0.5, 0.5, 0.5, 1.0]; (sw * sh) as usize]),
    );
    let mut rec = eng.add_source(img).unwrap();
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    eng.set_param(
        &mut rec,
        id,
        &"geometry.constrain".into(),
        ParamValue::Bool(true),
    )
    .unwrap();
    for (key, value) in [
        ("distortion", 100.0f32),
        ("offset_x", 12.5),
        ("offset_y", 40.0),
    ] {
        eng.set_param(
            &mut rec,
            id,
            &ParamPath::parse(&format!("geometry.{key}")),
            ParamValue::Float(value),
        )
        .unwrap();
    }
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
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
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let sentinel = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    for (key, flip) in [
        ("crop.flip_h", "crop.flip_v"),
        ("crop.flip_v", "crop.flip_h"),
    ] {
        eng.set_param(&mut rec, id, &key.into(), ParamValue::Bool(true))
            .unwrap();
        let r: Rect = rec.find(id).unwrap().params.get_at_as("crop.rect").unwrap();
        assert_eq!(r, sentinel, "{key} must not move a full-frame crop");
        // Reset so the other axis is also uncropped when it flips.
        eng.set_param(&mut rec, id, &flip.into(), ParamValue::Bool(false))
            .unwrap();
    }
}

#[test]
fn whole_struct_writes_keep_straighten_and_rotate_in_sync() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-whole");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let map =
        |rec: &prism_core::EditRecord, key: &str| match rec.find(id).unwrap().params.get_at(key) {
            Some(ParamValue::Struct(m)) => m.clone(),
            _ => panic!("missing struct {key}"),
        };

    // A whole `crop` write carries Straighten: Geometry › Rotate must follow. It is a
    // Crop & Rotate change, so Constrain leaves Scale alone.
    let mut crop = map(&rec, "crop");
    crop.insert("straighten".into(), ParamValue::Float(7.0));
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("crop"),
        ParamValue::Struct(crop),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.rotate"), 7.0);
    assert_eq!(
        geom_f(&rec, id, "geometry.scale"),
        100.0,
        "a whole crop write never refits"
    );

    // And a whole `geometry` write carries Rotate: Crop & Rotate › Straighten must follow.
    // The whole-struct write is restored after `on_change`, so its submitted `scale` and
    // `constrain` stay as written.
    let mut geometry = map(&rec, "geometry");
    geometry.insert("rotate".into(), ParamValue::Float(-12.0));
    geometry.insert("scale".into(), ParamValue::Float(100.0));
    geometry.insert("constrain".into(), ParamValue::Bool(false));
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("geometry"),
        ParamValue::Struct(geometry),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "crop.straighten"), -12.0);
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(false),
    );
}

#[test]
fn a_nan_crop_rect_through_set_param_is_rejected() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-nan-set");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let before = rec.find(id).unwrap().params.clone();
    let err = eng
        .set_param(
            &mut rec,
            id,
            &"crop.rect".into(),
            ParamValue::Rect(Rect::new(Pt::new(f32::NAN, 0.0), Pt::new(1.0, 1.0))),
        )
        .unwrap_err();
    assert!(
        matches!(
            err,
            prism_core::engine::EngineError::Param(prism_core::ParamError::NotFinite { .. })
        ),
        "{err:?}"
    );
    assert_eq!(
        rec.find(id).unwrap().params,
        before,
        "a refused write changes nothing"
    );
}

#[test]
fn a_hand_built_nan_crop_rect_does_not_panic() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-nan");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    if let Some(ParamValue::Struct(m)) = rec.find_mut(id).unwrap().params.0.get_mut("crop") {
        m.insert(
            "rect".to_string(),
            ParamValue::Rect(Rect::new(Pt::new(f32::NAN, 0.0), Pt::new(1.0, 1.0))),
        );
    }
    // `effective_crop` clamps this rect in the bounds callback; it must sanitize, not panic.
    let size = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    assert!(size.w > 0 && size.h > 0);
    let out = render(&eng, &rec);
    assert!(out.data.iter().flatten().all(|v| v.is_finite()));
}

#[test]
fn constrain_is_only_available_when_400_percent_covers() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-can");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let can = |rec: &prism_core::EditRecord| {
        let p = &rec.find(id).unwrap().params;
        prism_tools::geometry_can_constrain(p, &ctx)
    };
    assert!(can(&rec), "an untransformed photo can always fill the crop");
    // Turn Constrain on first so we verify on_change turns it back off once settings
    // become uncoverable at 400%.
    eng.set_param(
        &mut rec,
        id,
        &"geometry.constrain".into(),
        ParamValue::Bool(true),
    )
    .unwrap();
    // Distortion, both keystones and the offsets all at their heights: even 400 % cannot
    // reach the far corners.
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
            &mut rec,
            id,
            &ParamPath::parse(&format!("geometry.{key}")),
            ParamValue::Float(value),
        )
        .unwrap();
    }
    assert!(
        !can(&rec),
        "these settings leave white even at 400%: the app must disable Constrain"
    );
    eng.set_param(
        &mut rec,
        id,
        &"geometry.scale".into(),
        ParamValue::Float(400.0),
    )
    .unwrap();
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 400.0);
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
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
                ("aspect", V::Enum(7)),
                ("portrait", V::Bool(true)),
            ],
        ),
        (
            "rotate",
            &[
                ("straighten", V::Float(6.0)),
                ("rotate90", V::Enum(2)),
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
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    {
        let i = rec.find_mut(id).unwrap();
        i.tool_version = 1;
        i.params = old;
    }
    eng.upgrade(&mut rec);
    let i = rec.find(id).unwrap();
    assert_eq!(i.tool_version, 6);
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap();
    assert!(
        def.params
            .iter()
            .all(|s| s.kind.accepts(i.params.value(&s.key).unwrap())),
        "migrated params match the current schema: {:?}",
        i.params
    );
    let p = &i.params;
    assert_eq!(p.get_at_as::<usize>("crop.aspect"), Some(7));
    assert_eq!(
        p.get_at_as::<usize>("crop.orientation"),
        Some(2),
        "portrait"
    );
    assert_eq!(
        p.get_at_as::<f32>("geometry.rotate"),
        Some(8.0),
        "straighten + rotate"
    );
    assert_eq!(p.get_at_as::<f32>("crop.straighten"), Some(8.0));
    assert_eq!(p.get_at_as::<usize>("crop.rotate90"), Some(2));
    assert_eq!(p.get_at_as::<bool>("crop.flip_h"), Some(true));
    assert_eq!(p.get_at_as::<f32>("geometry.vertical"), Some(20.0));
    assert_eq!(p.get_at_as::<f32>("geometry.scale"), Some(110.0));
    assert_eq!(p.get_at_as::<f32>("geometry.offset_y"), Some(-5.0));
    assert!(p.get_at("crop.constrain").is_none());
    assert_eq!(
        p.get_at_as::<bool>("geometry.constrain"),
        Some(true),
        "migrated v1 transforms start with Constrain on (v1 auto-cropped)"
    );
    assert!(eng.render_size(&rec, RenderRequest::full(1.0)).is_ok());
}

#[test]
fn v2_params_migrate_constrain_to_geometry_v3() {
    use prism_core::params::ParamValue as V;
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap();
    for old_constrain in [None, Some(false), Some(true)] {
        let mut rec = pattern_record(&eng, "geom-v2-mig");
        let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
        let inst = rec.find_mut(id).unwrap();
        inst.tool_version = 2;
        if let Some(V::Struct(m)) = inst.params.0.get_mut("geometry") {
            m.remove("constrain");
        }
        if let Some(v) = old_constrain
            && let Some(V::Struct(m)) = inst.params.0.get_mut("crop")
        {
            m.insert("constrain".into(), V::Bool(v));
        }
        eng.upgrade(&mut rec);
        let i = rec.find(id).unwrap();
        assert_eq!(i.tool_version, 6);
        assert!(
            def.params
                .iter()
                .all(|s| s.kind.accepts(i.params.value(&s.key).unwrap())),
            "v2 -> current matches schema for {old_constrain:?}: {:?}",
            i.params
        );
        assert!(i.params.get_at("crop.constrain").is_none());
        // Geometry is untouched here, which v2-v5 always constrained: v6 says so explicitly.
        assert_eq!(
            i.params.get_at_as::<bool>("geometry.constrain"),
            Some(true)
        );
        assert_eq!(
            i.params.get_at_as::<bool>("geometry.scale_manual"),
            Some(false)
        );
        assert_eq!(
            i.params.get_at_as::<Vec<ParamValue>>("geometry.guides"),
            Some(Vec::new())
        );
        for key in ["guide_vertical", "guide_horizontal", "guide_rotate"] {
            assert_eq!(
                i.params.get_at_as::<f32>(&format!("geometry.{key}")),
                Some(0.0)
            );
        }
    }
}

/// `geometry.constrain` alone decides whether Scale auto-fits a Geometry change: on by
/// default, and once switched off, a tilt leaves empty corners even with the other Geometry
/// sliders untouched. Crop & Rotate (Straighten) never refits.
#[test]
fn constrain_switch_is_the_only_rule() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-constrain-switch", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    let constrain = |rec: &prism_core::EditRecord| {
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain")
    };

    // 1. On by default: Rotate auto-zooms to cover, across ticks; the same tilt through
    //    Straighten does not.
    assert_eq!(constrain(&rec), Some(true));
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
    assert!(fit15 > fit10, "second tick keeps constraining: {fit15} > {fit10}");

    // 2. A Geometry edit keeps it on and refits.
    set(&mut rec, "geometry.vertical", ParamValue::Float(30.0));
    assert_eq!(constrain(&rec), Some(true));
    let fit_both = geom_f(&rec, id, "geometry.scale");
    assert!(fit_both > fit15, "vertical + rotate fits: {fit_both}");

    // 3. Off without touching a slider: back to 100 %, and Rotate stays unconstrained even
    //    after the other Geometry sliders are back at their defaults.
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

    // 4. On again fits the current settings.
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    assert!(geom_f(&rec, id, "geometry.scale") > fit_both);
}

/// A Scale set by hand with Constrain off survives crop and straighten changes; with
/// Constrain on, a reset to 100 refits at once (the app re-runs the Constrain switch) and
/// later Geometry changes keep fitting.
#[test]
fn hand_set_scale_survives_crop_changes_while_off_and_reset_refits_while_on() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-scale-manual", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params.clone();

    // Rotate with Constrain on (the default) -> auto-fit raises Scale above 100,
    // scale_manual stays false.
    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    let fit10 = geom_f(&rec, id, "geometry.scale");
    assert!(fit10 > 100.0);
    assert_eq!(
        params(&rec).get_at_as::<bool>("geometry.scale_manual"),
        Some(false)
    );

    // Constrain off, then Scale by hand -> marks scale_manual = true.
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
    let manual = fit10 + 40.0;
    set(&mut rec, "geometry.scale", ParamValue::Float(manual));
    assert_eq!(
        params(&rec).get_at_as::<bool>("geometry.scale_manual"),
        Some(true)
    );

    // A later crop rect change and straighten change must NOT overwrite the hand-set Scale.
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

    // Constrain on, Scale by hand above the fit, then reset to 100: scale_manual clears and
    // the fit is written in the same edit.
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    set(&mut rec, "geometry.scale", ParamValue::Float(manual + 20.0));
    set(&mut rec, "geometry.scale", ParamValue::Float(100.0));
    assert_eq!(
        params(&rec).get_at_as::<bool>("geometry.scale_manual"),
        Some(false)
    );
    // The app re-runs the Constrain switch (still on) after a Scale reset because the core
    // restores the changed scale; that lets Constrain write the fit in the same app edit.
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let fit15 = geom_f(&rec, id, "geometry.scale");
    assert!(
        fit15 > 100.0,
        "resetting Scale re-fits for the current tilt at once"
    );

    // A crop change leaves the fit alone; the next Geometry change auto-fits again.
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

/// `geometry.guides` as a `List<Struct { start, end, enabled }>` of shown input-frame
/// guides.
fn guides_value(guides: &[(Pt, Pt)]) -> ParamValue {
    let shown: Vec<_> = guides.iter().map(|&(a, b)| (a, b, true)).collect();
    guides_value_shown(&shown)
}

/// `geometry.guides` with each guide's `enabled` flag.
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

/// A hidden guide (`enabled` false) stays in the list but is left out of the solve: the
/// result equals solving the shown guides alone, and hiding every guide clears the offsets.
#[test]
fn hidden_guides_are_left_out_of_the_solve() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided-hidden", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    // Constrain off keeps Scale at 100 %: the solve depends slightly on Scale, which a fit
    // would change with every guide set.
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("geometry.constrain"),
        ParamValue::Bool(false),
    )
    .unwrap();
    let set = |rec: &mut prism_core::EditRecord, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse("geometry.guides"), v)
            .unwrap();
    };
    let solved = |rec: &prism_core::EditRecord| {
        ["guide_vertical", "guide_horizontal", "guide_rotate"].map(|k| {
            rec.find(id)
                .unwrap()
                .params
                .get_at_as::<f32>(&format!("geometry.{k}"))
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

/// v4 guides (no `enabled`) migrate to shown guides and keep their solve.
#[test]
fn v4_guides_migrate_to_shown_v5_guides() {
    use std::collections::BTreeMap;
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-v4-guides", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let guide = (Pt::new(0.20, 0.15), Pt::new(0.24, 0.60));
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("geometry.guides"),
        guides_value(&[guide]),
    )
    .unwrap();
    let want = rec.find(id).unwrap().params.clone();
    let inst = rec.find_mut(id).unwrap();
    inst.tool_version = 4;
    if let Some(ParamValue::Struct(g)) = inst.params.0.get_mut("geometry") {
        g.insert(
            "guides".into(),
            ParamValue::List(vec![ParamValue::Struct(BTreeMap::from([
                ("start".to_string(), ParamValue::Point(guide.0)),
                ("end".to_string(), ParamValue::Point(guide.1)),
            ]))]),
        );
    }
    eng.upgrade(&mut rec);
    let i = rec.find(id).unwrap();
    assert_eq!(i.tool_version, 6);
    assert_eq!(i.params, want, "the v4 guide migrates to a shown v5 guide");
    assert!(eng.validate(&rec).is_empty(), "{:?}", eng.validate(&rec));
}

/// Dragging the crop box (`rect` handle) moves it whole, keeping its size, clamped inside
/// the pre-crop frame.
#[test]
fn crop_rect_drag_moves_the_box_inside_the_frame() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-crop-move");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let pre = [ctx.frame.width(), ctx.frame.height()];
    let start = Rect::new(
        Pt::new(pre[0] * 0.2, pre[1] * 0.2),
        Pt::new(pre[0] * 0.6, pre[1] * 0.5),
    );
    let mut p = rec.find(id).unwrap().params.clone();
    if let Some(ParamValue::Struct(c)) = p.0.get_mut("crop") {
        c.insert("rect".into(), ParamValue::Rect(start));
        // Free: the stored rect is the effective one.
        c.insert("aspect".into(), ParamValue::Enum(1));
    }
    let drag = def.callbacks.drag.as_ref().unwrap();
    let rect = |p: &prism_core::Params| p.get_at_as::<Rect>("crop.rect").unwrap();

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

    // Past the corner: the box stops at the frame edges.
    drag(&mut p, &ctx, "rect", Pt::new(pre[0] * 2.0, -pre[1]));
    let r = rect(&p);
    assert!(
        (r.max.x - pre[0]).abs() < 1e-5 && r.min.y.abs() < 1e-5,
        "{r:?}"
    );
    assert!((r.width() - start.width()).abs() < 1e-5);
}

/// Constrain crop belongs to the Geometry tab, so under it, with a tilted image, the drag
/// callback moves the crop box anywhere in the frame (only the frame stops it), keeping
/// Scale and size (the app writes the moving box without `on_change`, so the photo never
/// zooms under the finger). A box moved off the covered photo is reported uncovered
/// ([`prism_tools::geometry_crop_covered`]). Committing the move (`set_param`, as on
/// release) takes Scale back to 100 %: the box is set over the photo at 100 %.
/// `setup` is applied (through `set_param`, so linking runs) before the box is set to a
/// square near the top-left corner (any aspect preset keeps it); a Rotate write then fits
/// Scale to that box.
fn constrained_move_reaches_the_frame(name: &str, setup: &[(&str, ParamValue)]) {
    let eng = engine();
    let mut base = pattern_record(&eng, name);
    let id = push(&eng, &mut base, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    for (path, v) in setup {
        set(&mut base, path, v.clone());
    }
    set(&mut base, "geometry.constrain", ParamValue::Bool(true));
    let ctx = eng.tool_ctx(&base, id).unwrap();
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params.clone();
    let pre = prism_tools::geometry_pre_crop_frame(&params(&base), ctx.frame);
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
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let cb = &def.callbacks;
    let before = params(&base).get_at_as::<Rect>("crop.rect").unwrap();
    assert!(
        prism_tools::geometry_crop_covered(&params(&base), &ctx),
        "{name}: covered before the move"
    );
    let centre = Pt::new(pre[0] * 0.5, pre[1] * 0.5);
    let tol = 1e-3 * pre[0].max(pre[1]);
    for target in [centre, Pt::new(pre[0], pre[1])] {
        let mut rec = base.clone();
        let mut p = params(&rec);
        cb.drag.as_ref().unwrap()(&mut p, &ctx, "rect", target);
        let moved = p.get_at_as::<Rect>("crop.rect").unwrap();
        assert_eq!(
            p.get_at_as::<f32>("geometry.scale"),
            Some(scale),
            "{name}: a move keeps Scale under the finger"
        );
        assert!(
            (moved.width() - before.width()).abs() < 1e-4
                && (moved.height() - before.height()).abs() < 1e-4,
            "{name}: a move keeps the size"
        );
        if target == centre {
            // Unclamped: the centre lands on the target.
            assert!(
                (moved.center().x - centre.x).abs() < tol
                    && (moved.center().y - centre.y).abs() < tol,
                "{name}: the box reached the centre: {moved:?}"
            );
        } else {
            // Past the covered photo, up to the frame corner: the tilt leaves white there.
            assert!(
                (moved.max.x - pre[0]).abs() < tol && (moved.max.y - pre[1]).abs() < tol,
                "{name}: the box reached the frame corner: {moved:?}"
            );
            assert!(
                !prism_tools::geometry_crop_covered(&p, &ctx),
                "{name}: the box at the frame corner is off the covered photo"
            );
        }
        // Release: the commit takes Scale back to 100 %.
        set(&mut rec, "crop.rect", ParamValue::Rect(moved));
        assert_eq!(
            geom_f(&rec, id, "geometry.scale"),
            100.0,
            "{name}: the release goes back to 100 %"
        );
        assert_eq!(
            params(&rec).get_at_as::<bool>("geometry.scale_manual"),
            Some(false),
            "{name}"
        );
    }
}

/// Constrain crop fits the box it finds on a Geometry change: a larger box needs more zoom
/// and a smaller one less. Crop box writes alone never refit (under Constrain they take
/// Scale back to 100 %).
#[test]
fn constrain_fit_follows_the_box_size() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-shrink-refit");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    set(&mut rec, "crop.aspect", ParamValue::Enum(1));
    set(&mut rec, "geometry.rotate", ParamValue::Float(10.0));
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let pre = prism_tools::geometry_pre_crop_frame(&rec.find(id).unwrap().params, ctx.frame);
    let c = Pt::new(pre[0] * 0.5, pre[1] * 0.5);
    let square = |half: f32| {
        ParamValue::Rect(Rect::new(
            Pt::new(c.x - half, c.y - half),
            Pt::new(c.x + half, c.y + half),
        ))
    };
    let side = pre[0].min(pre[1]);
    // Sets the box (Scale back to 100 %), then fits it with a Rotate write.
    let fit_for = |rec: &mut prism_core::EditRecord, half: f32| {
        set(rec, "crop.rect", square(half * side));
        assert_eq!(geom_f(rec, id, "geometry.scale"), 100.0, "a box write never fits");
        set(rec, "geometry.rotate", ParamValue::Float(10.0));
        geom_f(rec, id, "geometry.scale")
    };
    let small = fit_for(&mut rec, 0.1);
    let large = fit_for(&mut rec, 0.45);
    assert!(large > small + 0.5, "a larger box zooms in: {small} -> {large}");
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
            ("crop.aspect", ParamValue::Enum(1)),
            ("geometry.rotate", ParamValue::Float(10.0)),
        ],
    );
}

#[test]
fn crop_move_under_constrain_with_aspect_and_rotate90_reaches_the_frame() {
    // 1:1 on the turned frame, plus a tilt so Constrain has to zoom.
    constrained_move_reaches_the_frame(
        "geom-move-rot90",
        &[
            ("crop.aspect", ParamValue::Enum(2)),
            ("crop.rotate90", ParamValue::Enum(1)),
            ("geometry.rotate", ParamValue::Float(-8.0)),
        ],
    );
}

#[test]
fn guided_upright_solves_hidden_offsets_and_respects_constrain() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params.clone();
    set(&mut rec, "geometry.constrain", ParamValue::Bool(false));

    // One tilted near-vertical guide: Guided Upright solves rotation only. The visible
    // sliders stay at the manual values (0), the hidden solved value does the work.
    set(
        &mut rec,
        "geometry.guides",
        guides_value(&[(Pt::new(0.20, 0.15), Pt::new(0.24, 0.60))]),
    );
    let p = params(&rec);
    assert_eq!(p.get_at_as::<f32>("geometry.rotate"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("crop.straighten"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.guide_vertical"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.guide_horizontal"), Some(0.0));
    let solved = p.get_at_as::<f32>("geometry.guide_rotate").unwrap();
    assert!(
        (2.0..7.0).contains(&solved),
        "a tilted guide solves rotation: {solved}"
    );
    assert_eq!(
        (p.get_at_as::<bool>("geometry.constrain"), geom_f(&rec, id, "geometry.scale")),
        (Some(false), 100.0),
        "a guide leaves Constrain off: it follows its switch"
    );
    // Non-empty guides also exercise the hidden list/uniform serialization and the shader's
    // manual + solved sums.
    assert_eq!(
        render(&eng, &rec).size,
        Size::new(W, H),
        "a guided render keeps the source frame"
    );

    // Constrain on fits Scale for the solved transform, without touching the sliders.
    set(&mut rec, "geometry.constrain", ParamValue::Bool(true));
    let p = params(&rec);
    assert!(geom_f(&rec, id, "geometry.scale") > 100.0);
    assert_eq!(p.get_at_as::<f32>("geometry.rotate"), Some(0.0));
    assert_eq!(p.get_at_as::<bool>("geometry.scale_manual"), Some(false));

    // Clearing the guides removes the solved transform; untouched Geometry returns.
    set(&mut rec, "geometry.guides", guides_value(&[]));
    let p = params(&rec);
    assert_eq!(p.get_at_as::<f32>("geometry.guide_rotate"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.guide_vertical"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.guide_horizontal"), Some(0.0));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
}

#[test]
fn guided_upright_four_guides_solve_keystone_and_re_solve_on_move() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided4", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params.clone();

    let guides = [
        (Pt::new(0.22, 0.15), Pt::new(0.25, 0.62)),
        (Pt::new(0.72, 0.15), Pt::new(0.75, 0.62)),
        (Pt::new(0.15, 0.32), Pt::new(0.85, 0.28)),
        (Pt::new(0.15, 0.68), Pt::new(0.85, 0.64)),
    ];
    set(&mut rec, "geometry.guides", guides_value(&guides));
    let p = params(&rec);
    assert_eq!(p.get_at_as::<f32>("geometry.vertical"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.horizontal"), Some(0.0));
    assert_eq!(p.get_at_as::<f32>("geometry.rotate"), Some(0.0));
    assert_ne!(p.get_at_as::<f32>("geometry.guide_vertical"), Some(0.0));
    assert_ne!(p.get_at_as::<f32>("geometry.guide_horizontal"), Some(0.0));

    // Moving a guide re-solves from the new geometry.
    let mut moved = guides;
    moved[0].1.x = 0.30;
    set(&mut rec, "geometry.guides", guides_value(&moved));
    let moved_solution = params(&rec)
        .get_at_as::<f32>("geometry.guide_vertical")
        .unwrap();
    assert_ne!(
        moved_solution,
        p.get_at_as::<f32>("geometry.guide_vertical").unwrap()
    );
}

fn full_frame_50mm() -> prism_core::io::LensInfo {
    prism_core::io::LensInfo {
        focal_length: Some(50.0),
        crop_factor: Some(1.0),
        ..Default::default()
    }
}

/// The keystone uses the photo's lens focal (read at render time, never saved): the same
/// Vertical renders differently with and without lens metadata, and the params stay equal.
#[test]
fn keystone_uses_the_lens_focal_without_saving_it() {
    let eng = engine();
    let mut with_lens = pattern_record_with_lens(&eng, "geom-focal-a", Some(full_frame_50mm()));
    let mut without = pattern_record(&eng, "geom-focal-b");
    let a = push(&eng, &mut with_lens, "builtin.geometry", |_| {});
    let b = push(&eng, &mut without, "builtin.geometry", |_| {});
    for (rec, id) in [(&mut with_lens, a), (&mut without, b)] {
        for (path, v) in [
            ("geometry.constrain", ParamValue::Bool(false)),
            ("geometry.vertical", ParamValue::Float(30.0)),
        ] {
            eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
        }
    }
    assert_eq!(
        with_lens.find(a).unwrap().params,
        without.find(b).unwrap().params,
        "nothing photo-derived is saved"
    );
    let (ra, rb) = (render(&eng, &with_lens), render(&eng, &without));
    assert!(
        max_diff(&ra, &rb) > 0.05,
        "the lens focal changes the keystone"
    );

    // The CPU maps use the same focal as the shader: a point mapped forward then sampled
    // lands where the render put it (checked through the inverse callback round trip).
    let ctx = eng.tool_ctx(&with_lens, a).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap();
    let p = &with_lens.find(a).unwrap().params;
    let (fwd, inv) = (
        def.callbacks.forward.clone().unwrap(),
        def.callbacks.inverse.clone().unwrap(),
    );
    let q = Pt::new(0.3, 0.2);
    let back = inv(p, &ctx, fwd(p, &ctx, q));
    assert!((back.x - q.x).abs() < 1e-4 && (back.y - q.y).abs() < 1e-4);
}

/// Solved keystone offsets render exactly like the same manual values on a photo with a
/// known lens focal.
#[test]
fn guided_keystone_renders_like_manual_keystone_with_a_lens_focal() {
    let eng = engine();
    let record = |name: &str, fields: [(&str, f32); 2]| {
        let mut rec = pattern_record_with_lens(&eng, name, Some(full_frame_50mm()));
        push(&eng, &mut rec, "builtin.geometry", |p| {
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

/// Clearing the guides and zeroing the sliders returns the instance to exact defaults, so
/// the engine skips it again.
#[test]
fn clearing_guides_and_zeroing_sliders_returns_to_identity() {
    let eng = engine();
    let mut rec = pattern_record_with_lens(&eng, "geom-guided-identity", Some(full_frame_50mm()));
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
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
    assert!(!rec.find(id).unwrap().is_identity(&def));
    set(&mut rec, "geometry.guides", guides_value(&[]));
    set(&mut rec, "geometry.vertical", ParamValue::Float(0.0));
    let inst = rec.find(id).unwrap();
    assert!(inst.is_identity(&def), "{:?}", inst.params);
}

/// Crop rotate 90° and flips turn the corrected image after the transform: they never
/// re-solve or change the guide offsets.
#[test]
fn crop_orientation_keeps_the_guided_solution() {
    let eng = engine();
    let mut rec = flat_record(&eng, "geom-guided-orient", 0.5);
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    let offsets = |rec: &prism_core::EditRecord| {
        let p = &rec.find(id).unwrap().params;
        ["guide_vertical", "guide_horizontal", "guide_rotate"]
            .map(|k| p.get_at_as::<f32>(&format!("geometry.{k}")).unwrap())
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
    set(&mut rec, "crop.rotate90", ParamValue::Enum(1));
    set(&mut rec, "crop.flip_h", ParamValue::Bool(true));
    assert_eq!(offsets(&rec), before);
}

#[test]
fn guided_offsets_add_to_the_manual_values_for_rendering() {
    let eng = engine();
    let mut manual = pattern_record(&eng, "geom-guided-render-a");
    push(&eng, &mut manual, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 10.0f32);
        set_field(p, "geometry", "scale_manual", true);
    });
    let mut guided = pattern_record(&eng, "geom-guided-render-b");
    push(&eng, &mut guided, "builtin.geometry", |p| {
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

/// A geometry slider drag on a whole-frame preview keeps everything below the resample
/// cached: the upstream region is the whole input frame, not a crop region that moves with
/// the transform, so a drag costs one resample instead of rerunning the stack.
#[test]
fn whole_frame_geometry_drags_reuse_the_cached_stack_below() {
    let eng = engine();
    let mut rec = eng
        .add_source(prism_core::io::SourceImage::new(
            prism_core::edit::SourceId("geom-drag-cache".into()),
            prism_core::util::hash_bytes(b"geom-drag-cache"),
            Size::new(256, 192),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.3, 0.2, 0.12, 1.0]; 256 * 192]),
        ))
        .unwrap();
    push(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    let geom = push(&eng, &mut rec, "builtin.geometry", |p| {
        // A 40 % crop: the inverse-mapped input region inside geometry moves with the
        // rotation, so only the whole-input expansion keeps the upstream prefixes cached.
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.3, 0.26), Pt::new(0.7, 0.49)),
        );
        set_field(p, "geometry", "constrain", false);
        set_field(p, "geometry", "rotate", 5.0f32)
    });
    let preview = || RenderRequest::full(0.5).develop_at(0.5);
    let (_, first) = eng.render_pixels(&rec, preview()).unwrap();
    assert!(first.dispatches >= 2, "base + resample: {first:?}");

    // Straighten one tick: the pixel stage below geometry must stay cached.
    eng.set_param(
        &mut rec,
        geom,
        &ParamPath::parse("crop.straighten"),
        ParamValue::Float(20.0),
    )
    .unwrap();
    let (_, second) = eng.render_pixels(&rec, preview()).unwrap();
    assert_eq!(
        (second.cache_hits, second.pixel_units, second.resamples),
        (1, 0, 1),
        "a whole-frame geometry change must only rerun the resample: {second:?}"
    );

    // And the next tick too (steady state, not a one-off from the first render).
    eng.set_param(
        &mut rec,
        geom,
        &ParamPath::parse("crop.straighten"),
        ParamValue::Float(38.0),
    )
    .unwrap();
    let (_, third) = eng.render_pixels(&rec, preview()).unwrap();
    assert_eq!(
        (third.cache_hits, third.pixel_units, third.resamples),
        (1, 0, 1),
        "{third:?}"
    );

    // A zoomed ROI (smaller than the whole frame) still maps its own region: correctness
    // first, no whole-frame expansion.
    let roi = Rect::new(Pt::new(0.2, 0.2), Pt::new(0.6, 0.6));
    let (_, roi_stats) = eng
        .render_pixels(
            &rec,
            RenderRequest {
                roi: Some(roi),
                ..preview()
            },
        )
        .unwrap();
    assert!(roi_stats.dispatches >= 1, "{roi_stats:?}");
}

/// v5 → v6: `geometry.constrain` becomes the only rule (default true). The records are
/// written as v5 saved them: v5 constrained an untouched Geometry whatever the switch said
/// (so its Scale is fitted), and a touched one (a warp, a guide, shown or hidden, or a Scale
/// set by hand) only with the switch on. Untouched records get true; touched ones keep their
/// stored value (missing was v5's default, false). Only `constrain` is rewritten, and no
/// render reads it, so each renders as before; the next Rotate change fits exactly when
/// v5's would have (later edits follow v6's single rule; crop changes no longer refit).
#[test]
fn v5_constrain_migrates_to_v6_and_behaves_as_before() {
    use prism_core::params::ParamValue as V;
    let eng = engine();
    let mut fitted = flat_record(&eng, "geom-v5-fit", 0.5);
    let fid = push(&eng, &mut fitted, "builtin.geometry", |_| {});
    eng.set_param(&mut fitted, fid, &ParamPath::parse("geometry.rotate"), V::Float(10.0))
        .unwrap();
    let fit = geom_f(&fitted, fid, "geometry.scale");
    assert!(fit > 100.0);
    let hidden = guides_value_shown(&[(Pt::new(0.2, 0.15), Pt::new(0.24, 0.6), false)]);
    // (case, geometry fields as v5 saved them besides Straighten 10, stored constrain, want)
    type Case<'a> = (&'a str, Vec<(&'a str, V)>, Option<bool>, bool);
    let cases: Vec<Case> = vec![
        ("untouched", vec![("scale", V::Float(fit))], None, true),
        ("untouched, off", vec![("scale", V::Float(fit))], Some(false), true),
        ("untouched, on", vec![("scale", V::Float(fit))], Some(true), true),
        ("vertical", vec![("vertical", V::Float(20.0))], None, false),
        ("vertical, off", vec![("vertical", V::Float(20.0))], Some(false), false),
        ("hidden guide", vec![("guides", hidden.clone())], None, false),
        (
            "hand scale",
            vec![("scale", V::Float(150.0)), ("scale_manual", V::Bool(true))],
            Some(false),
            false,
        ),
    ];
    for (case, fields, stored, want) in cases {
        let mut rec = flat_record(&eng, "geom-v5-constrain", 0.5);
        let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
        let inst = rec.find_mut(id).unwrap();
        inst.tool_version = 5;
        if let Some(V::Struct(c)) = inst.params.0.get_mut("crop") {
            c.insert("straighten".into(), V::Float(10.0));
        }
        if let Some(V::Struct(g)) = inst.params.0.get_mut("geometry") {
            g.insert("rotate".into(), V::Float(10.0));
            for (k, v) in fields {
                g.insert(k.into(), v);
            }
            match stored {
                Some(b) => g.insert("constrain".into(), V::Bool(b)),
                None => g.remove("constrain"),
            };
        }
        let before = inst.params.clone();

        eng.upgrade(&mut rec);
        let i = rec.find(id).unwrap();
        assert_eq!(i.tool_version, 6);
        assert_eq!(
            i.params.get_at_as::<bool>("geometry.constrain"),
            Some(want),
            "{case}"
        );
        let mut rest = i.params.clone();
        let mut old = before.clone();
        for p in [&mut rest, &mut old] {
            if let Some(V::Struct(g)) = p.0.get_mut("geometry") {
                g.remove("constrain");
            }
        }
        assert_eq!(rest, old, "only constrain is rewritten: {case}");
        assert!(eng.validate(&rec).is_empty(), "{case}");

        // A Rotate write (a Geometry change) fits exactly when v5 would have: an untouched
        // record keeps its fit, a touched one with the switch off keeps its Scale.
        let scale = geom_f(&rec, id, "geometry.scale");
        eng.set_param(&mut rec, id, &ParamPath::parse("geometry.rotate"), V::Float(10.0))
            .unwrap();
        let after = geom_f(&rec, id, "geometry.scale");
        if want {
            assert!((after - fit).abs() <= 0.011, "{case}: refit {after} vs {fit}");
        } else {
            assert_eq!(after, scale, "{case}: no refit");
        }
    }
}

/// The Crop & Rotate view under Constrain crop (`geometry_crop_view`): the photo at Scale
/// 100 % and a box that frames the same picture as the edit. Committing that box (as a crop
/// gesture's release does) takes Scale back to 100 % and keeps the picture: every output corner
/// maps to the same input point as before. Holds with Offset (Scale's pivot moves), rotate
/// 90° and flips (the pivot is carried into the pre-crop frame).
#[test]
fn committing_the_crop_views_box_keeps_the_picture() {
    let cases: &[(&str, &[(&str, ParamValue)])] = &[
        (
            "geom-view-tilt",
            &[
                ("crop.aspect", ParamValue::Enum(1)),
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
                ("crop.aspect", ParamValue::Enum(2)),
                ("crop.rotate90", ParamValue::Enum(1)),
                ("crop.flip_h", ParamValue::Bool(true)),
                ("crop.flip_v", ParamValue::Bool(true)),
                ("geometry.rotate", ParamValue::Float(-7.0)),
                ("geometry.offset_x", ParamValue::Float(10.0)),
            ],
        ),
    ];
    let eng = engine();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let cb = &def.callbacks;
    for (name, setup) in cases {
        let mut rec = pattern_record(&eng, name);
        let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
        let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
            eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
        };
        for (path, v) in *setup {
            set(&mut rec, path, v.clone());
        }
        let ctx = eng.tool_ctx(&rec, id).unwrap();
        let params = |rec: &prism_core::EditRecord| rec.find(id).unwrap().params.clone();
        // An off-centre box, so the pivot matters.
        let pre = prism_tools::geometry_pre_crop_frame(&params(&rec), ctx.frame);
        set(
            &mut rec,
            "crop.rect",
            ParamValue::Rect(Rect::new(
                Pt::new(pre[0] * 0.04, pre[1] * 0.06),
                Pt::new(pre[0] * 0.9, pre[1] * 0.85),
            )),
        );
        // A box write never fits; a Geometry change (Rotate, rewritten as it is) fits it.
        let rotate = geom_f(&rec, id, "geometry.rotate");
        set(&mut rec, "geometry.rotate", ParamValue::Float(rotate));
        let scale = geom_f(&rec, id, "geometry.scale");
        assert!(scale > 100.5, "{name}: Constrain zoomed in: {scale}");
        // Output corners → input points.
        let corners = |p: &prism_core::Params| {
            let out = cb.bounds.as_ref().unwrap()(p, &ctx, ctx.frame);
            let (w, h) = (out.width(), out.height());
            [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
                .map(|(x, y)| cb.inverse.as_ref().unwrap()(p, &ctx, Pt::new(x, y)))
        };
        let before = corners(&params(&rec));

        let tol = 1e-3 * ctx.frame.width().max(ctx.frame.height());
        let same = |a: [Pt; 4], b: [Pt; 4]| {
            a.iter()
                .zip(&b)
                .all(|(p, q)| (p.x - q.x).abs() < tol && (p.y - q.y).abs() < tol)
        };
        let view = prism_tools::geometry_crop_view(&params(&rec), ctx.frame).unwrap();
        assert_eq!(view.get_at_as::<f32>("geometry.scale"), Some(100.0), "{name}");
        assert!(
            same(corners(&view), before),
            "{name}: the view's box frames the edit's picture"
        );
        set(
            &mut rec,
            "crop.rect",
            view.get_at("crop.rect").unwrap().clone(),
        );
        assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0, "{name}: back to 100 %");
        let after = corners(&params(&rec));
        assert!(
            same(after, before),
            "{name}: the committed box keeps the picture: {before:?} -> {after:?}"
        );
        // Off Constrain, the view is the edit as it is.
        set(&mut rec, "geometry.constrain", ParamValue::Bool(false));
        set(&mut rec, "geometry.scale", ParamValue::Float(130.0));
        let off = params(&rec);
        assert_eq!(prism_tools::geometry_crop_view(&off, ctx.frame).unwrap(), off);
    }

    // An Offset large enough to put Scale's pivot below the frame: the view's box is kept
    // inside the frame anyway.
    let mut rec = pattern_record(&eng, "geom-view-offset");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("geometry.offset_y"),
        ParamValue::Float(100.0),
    )
    .unwrap();
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let p = rec.find(id).unwrap().params.clone();
    assert!(geom_f(&rec, id, "geometry.scale") > 150.0);
    let view = prism_tools::geometry_crop_view(&p, ctx.frame).unwrap();
    let r = view.get_at_as::<Rect>("crop.rect").unwrap();
    let pre = prism_tools::geometry_pre_crop_frame(&view, ctx.frame);
    let eps = 1e-5;
    assert!(
        r.min.x >= -eps && r.min.y >= -eps && r.max.x <= pre[0] + eps && r.max.y <= pre[1] + eps,
        "{r:?} inside {pre:?}"
    );
}

/// Constrain crop belongs to the Geometry tab, so a corner drag in the crop view (the photo
/// at 100 %, [`prism_tools::geometry_crop_view`]) reaches anywhere in the frame, past the
/// covered photo: `geometry_crop_covered` tells the two apart. The release commits at 100 %.
#[test]
fn a_constrained_corner_drag_reaches_the_frame_corner() {
    let eng = engine();
    let mut rec = pattern_record(&eng, "geom-corner-covered");
    let id = push(&eng, &mut rec, "builtin.geometry", |_| {});
    let set = |rec: &mut prism_core::EditRecord, path: &str, v: ParamValue| {
        eng.set_param(rec, id, &ParamPath::parse(path), v).unwrap();
    };
    set(&mut rec, "crop.aspect", ParamValue::Enum(1));
    set(&mut rec, "geometry.rotate", ParamValue::Float(12.0));
    assert!(geom_f(&rec, id, "geometry.scale") > 100.0);
    let ctx = eng.tool_ctx(&rec, id).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let view = prism_tools::geometry_crop_view(&rec.find(id).unwrap().params, ctx.frame).unwrap();
    let start = view.get_at_as::<Rect>("crop.rect").unwrap();
    assert!(
        prism_tools::geometry_crop_covered(&view, &ctx),
        "the view's box frames the covered picture"
    );
    let pre = prism_tools::geometry_pre_crop_frame(&view, ctx.frame);
    let corner = Pt::new(pre[0], pre[1]);
    let mut p = view.clone();
    def.callbacks.drag.as_ref().unwrap()(&mut p, &ctx, "br", corner);
    let r = p.get_at_as::<Rect>("crop.rect").unwrap();
    assert_eq!(r.min, start.min, "the opposite corner stays");
    assert!(
        (r.max.x - corner.x).abs() < 1e-3 && (r.max.y - corner.y).abs() < 1e-3,
        "the drag lands on the frame corner: {start:?} -> {r:?}"
    );
    assert!(
        !prism_tools::geometry_crop_covered(&p, &ctx),
        "the tilt leaves white in the grown box"
    );
    // Shrinking stays free.
    let mut q = view.clone();
    let mid = Pt::new(start.center().x, start.center().y);
    def.callbacks.drag.as_ref().unwrap()(&mut q, &ctx, "br", mid);
    let small = q.get_at_as::<Rect>("crop.rect").unwrap();
    assert!((small.max.x - mid.x).abs() < 1e-3 && (small.max.y - mid.y).abs() < 1e-3);
    assert!(prism_tools::geometry_crop_covered(&q, &ctx));
    // The release commits the grown box at 100 %.
    set(&mut rec, "crop.rect", ParamValue::Rect(r));
    assert_eq!(geom_f(&rec, id, "geometry.scale"), 100.0);
}
