use super::*;
use crate::fit_size::FitRoom;
use crate::geometry::ImageSize;
use crate::geometry::StagePt;
use crate::geometry::StageSize;
use crate::geometry::UvRect;
use prism_core::RenderScale;
use prism_core::render::{Encoded, Render};
use prism_core::tool::Caller;

#[test]
fn stale_render_answers_never_reach_the_preview() {
    let mut rt = opened();
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    let stale = rt.state.preview_asks.current().0;
    rt.update(|s, _| {
        s.preview_asks.supersede();
    });
    rt.update(|s, _| {
        s.session.jobs.rendered.request(move || {
            Ok(PreviewOut {
                generation: stale,
                quality: Quality::Final,
                frame_px: ImageSize::new(320, 200),
                crop_view: None,
                edit_rev: crate::document::DrawnVersion::default(),
                rec: None,
                session_id: crate::session::SessionId::default(),
                binned: false,
                fit_long_edge: 0,
                elapsed_ms: 0,
                stack_ms: 0,
                image: gpu_image(4, 4, &[255u8, 0, 0, 255].repeat(16)),

                readbacks: crate::readback::Readbacks::default(),
            })
        })
    });
    settle(&mut rt, "stale answer lands", |s| {
        !s.session.jobs.rendered.is_pending()
    });
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "a stale answer cannot overwrite the preview"
    );

    rt.update(|s, _| s.render(Quality::Final));
    rt.update(|s, _| {
        s.preview_asks.supersede();
    });
    for _ in 0..50 {
        frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "a superseded render cannot overwrite the preview"
    );
}

fn add_a_tone_to_drag(rt: &mut Runtime<State>) -> InstanceId {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(rt, "a tone to drag", idle);
    rt.state.open_committed_tool().expect("the added tone")
}

fn drag_the_exposure(s: &mut State, tone: InstanceId, to: f32) {
    let exposure = param_path!("tone.exposure");
    set_param(s, tone, exposure, to, Progress::GestureStep);
}

#[test]
fn interactive_frames_are_smaller_and_reuse_the_proxy() {
    let mut rt = big_opened();
    let tone = add_a_tone_to_drag(&mut rt);
    let eng = rt.state.engine.cloned().unwrap();
    let before = eng.debug_stats();
    assert!(before.proxy_builds >= 1, "the first preview built a proxy");
    assert!(before.proxy_bytes > 0);

    for i in 0..3 {
        rt.update(|s, _| {
            make_drags_coarse(s);
            drag_the_exposure(s, tone, 0.1 * (i + 1) as f32);
        });
        settle(&mut rt, "interactive frame", is_drag_frame);
        assert!(
            preview_long_edge(&rt.state) < fit_long_edge(&rt.state),
            "frame {i} is coarse"
        );
        let d = eng.debug_stats();
        assert_eq!(d.proxy_builds, before.proxy_builds, "no proxy rebuild");
        assert_eq!(d.proxy_bytes, before.proxy_bytes);
    }

    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |_| {});
    });
    settle(&mut rt, "final frame", idle);
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));
    assert_eq!(
        eng.debug_stats().proxy_builds,
        before.proxy_builds,
        "the final frame reused the proxy too"
    );
}

#[test]
fn a_late_interactive_frame_never_replaces_the_final() {
    let mut rt = big_opened();
    let tone = add_a_tone_to_drag(&mut rt);
    rt.update(|s, _| {
        make_drags_coarse(s);
        drag_the_exposure(s, tone, 0.1);
    });
    settle(&mut rt, "interactive frame", is_drag_frame);
    let interactive_gen = rt.state.preview_asks.current().0;

    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |_| {});
    });
    settle(&mut rt, "final frame", idle);
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));
    let final_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    assert!(
        interactive_gen < rt.state.preview_asks.current().0,
        "the superseded interactive answer lands late: it must not overwrite the final frame, nor start the settle fallback that would render the photo again"
    );
    rt.update(|s, _| {
        s.session.jobs.rendered.request(move || {
            Ok(PreviewOut {
                generation: interactive_gen,
                quality: Quality::Interactive,
                frame_px: ImageSize::new(1800, 900),
                crop_view: None,
                edit_rev: crate::document::DrawnVersion::default(),
                rec: None,
                session_id: crate::session::SessionId::default(),
                binned: false,
                fit_long_edge: 0,
                elapsed_ms: 0,
                stack_ms: 0,
                image: gpu_image(4, 4, &[255u8, 0, 0, 255].repeat(16)),

                readbacks: crate::readback::Readbacks::default(),
            })
        })
    });
    settle(&mut rt, "late interactive lands", |s| {
        !s.session.jobs.rendered.is_pending()
    });
    for _ in 0..10 {
        frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(
        preview_long_edge(&rt.state),
        fit_long_edge(&rt.state),
        "the final stays"
    );
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        final_pixels,
        "a late interactive answer cannot replace the final frame"
    );
    assert!(!rt.state.preview_asks.settle_is_pending());
}

#[test]
fn a_geometry_drag_reuses_the_proxy() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let eng = rt.state.engine.cloned().unwrap();
    let before = eng.debug_stats().proxy_builds;

    let path = param_path!("crop.straighten").clone();
    rt.update(|s, _| {
        hold_a_pointer_down(s);
    });
    for angle in [3.0f32, 7.0, 12.0] {
        rt.update(|s, _| {
            make_drags_coarse(s);
            set_param(s, id, &path, angle, Progress::GestureStep);
        });
        settle(
            &mut rt,
            "interactive straighten",
            idle_but(InFlight::CropSettle),
        );
        assert!(rt.state.session.drags.geometry.is_some());
        assert_eq!(
            eng.debug_stats().proxy_builds,
            before,
            "interactive straighten at {angle}° must not rebuild the proxy"
        );
    }

    rt.update(|s, _| {
        make_drags_coarse(s);
        let_the_pointer_go(s);
        set_param(s, id, &path, 12.0, Progress::Completed);
    });
    settle(&mut rt, "final straighten", idle);
    let expected = eng
        .render_size(
            Caller::Plan,
            rt.state.session.doc.rec().unwrap(),
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap()
        .long_edge()
        .min(fit_long_edge(&rt.state));
    assert_eq!(preview_long_edge(&rt.state), expected);
    assert!(expected as f32 > rt.state.drag_long_edge());
}

#[test]
fn a_final_render_after_a_burst_of_interactive_edits_always_lands() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let eng = rt.state.engine.cloned().unwrap();
    let before = eng.debug_stats().proxy_builds;

    rt.update(|s, _| {
        for v in [0.2f32, 0.5, 0.9, 1.3] {
            set_param(
                s,
                id,
                param_path!("tone.exposure"),
                v,
                Progress::GestureStep,
            );
        }
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.5,
            Progress::Completed,
        );
    });
    settle(&mut rt, "final after burst", idle);
    assert_eq!(
        preview_long_edge(&rt.state),
        fit_long_edge(&rt.state),
        "final frame landed"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        before,
        "burst + final reused the proxy"
    );
}

#[test]
fn a_slider_drag_renders_coarse_and_its_release_renders_final() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    rt.frame(0.0);
    let (x, y) = rt
        .find(&param_key(id, param_path!("tone.exposure")))
        .expect("exposure slider");
    rt.pointer_down(x, y);
    rt.pointer_move(x + 30.0, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "coarse during the drag", is_drag_frame);
    rt.pointer_up(x + 30.0, y);
    settle(&mut rt, "full after release", idle);
    assert_eq!(
        preview_long_edge(&rt.state),
        fit_long_edge(&rt.state),
        "release renders final"
    );
}

#[test]
fn a_panicking_worker_surfaces_an_error_instead_of_hanging() {
    let mut rt = opened();
    rt.update(|s, _| {
        s.session.jobs.rendered.request(move || {
            guard(
                || -> Result<PreviewOut, String> { panic!("worker exploded") },
                |e| e,
            )
        });
    });
    settle(&mut rt, "panic surfaces as an error", |s| {
        toast_text(s).contains("worker exploded")
    });
    assert!(
        toast_text(&rt.state).starts_with("Render failed"),
        "{:?}",
        rt.state.toasts.shown()
    );
    assert!(
        !rt.state.session.jobs.rendered.is_pending(),
        "the slot settled"
    );
}

#[test]
fn a_late_startup_engine_does_not_reset_an_open_photo() {
    let mut rt = opened();
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
    let late = make_engine(prism_core::testing::gpu()).expect("GPU");
    let before_the_late_engine = rt.state.engine.epoch();
    rt.update(|s, _| {
        s.startup.request(move || Ok(late));
    });
    settle(&mut rt, "late startup", |s| {
        s.engine.epoch() != before_the_late_engine && idle(s)
    });
    assert!(
        rt.state.toasts.shown().is_none(),
        "no unexpected toast on late startup: {:?}",
        rt.state.toasts.shown()
    );
    assert!(rt.state.session.doc.rec().is_some());
    assert!(rt.state.has_preview);
}

#[test]
fn an_roi_is_never_requested_from_a_stale_fit_base() {
    let mut s = State::new::<PhoneTest>();
    {
        let mut by_hand = s.zoom();
        by_hand.zoom = 2.0;
        s.set_view(by_hand.transform(), s.view_how_now());
    }
    s.session.shown.frame_px = ImageSize::new(400, 600);
    s.session.shown.base_frame_px = ImageSize::new(600, 400);
    assert!(
        !s.base_is_current(None),
        "a base with the old frame cannot anchor an ROI"
    );
    s.session.shown.base_frame_px = ImageSize::new(400, 600);
    assert!(s.base_is_current(None));
    let rec = s.session.shown.fit.rec().cloned();
    s.session
        .shown
        .fit
        .set_for_a_test(Some(CropView::Crop(InstanceId::for_test(1))), rec);
    assert!(!s.base_is_current(None), "a different crop view is stale");
    assert!(s.base_is_current(Some(CropView::Crop(InstanceId::for_test(1)))));
}

#[test]
fn zoom_roi_direct_vs_proxy_rebuild_preserves_fit_proxy() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use std::time::Instant;

    let eng = Arc::new(make_engine(prism_core::testing::gpu()).expect("GPU").engine);
    let (w, h) = (2400u32, 1600u32);
    let data: Vec<f32> = (0..(w * h) as usize)
        .map(|i| 0.15 + 0.5 * ((i % 257) as f32 / 256.0))
        .collect();
    let (_source, rec) = eng
        .add_source(SourceImage::new(
            SourceId("zoom-bench".into()),
            42,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.9, 1.0, 1.4],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();

    let t0 = Instant::now();
    let fit = render_preview(
        &eng,
        &Arc::new(rec.clone()),
        1,
        Quality::Final,
        None,
        crate::document::DrawnVersion::next(),
    )
    .unwrap();
    let fit_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(fit.image.size(), (1600, 1067));
    let after_fit = eng.debug_stats();
    assert_eq!(after_fit.proxy_builds, 1);

    let pyramid = tiles::Pyramid::new(ImageSize::new(w, h));
    let level = pyramid.max_level;
    let rec_arc = Arc::new(rec.clone());
    let mut direct_times_ms = Vec::new();
    for (tx, ty) in [(4u32, 3u32), (5, 3), (4, 4)] {
        let px_rect = pyramid.tile_px_rect(level, tx, ty).unwrap();
        let uv = pyramid.tile_uv(level, tx, ty).unwrap();
        let job = tiles::TileJob {
            eng: eng.clone(),
            at: tiles::VersionedTile {
                tile: tiles::TileGrid {
                    namespace: tiles::TileNamespace::Edited,
                    crop: None,
                    frame_px: ImageSize::new(w, h),
                    level,
                }
                .tile(tx, ty),
                version: crate::document::DrawnVersion::next(),
            },
            scale: RenderScale::new(pyramid.level_scale(level)),
            develop: pyramid.develop_scale(level, FitRoom::UNMEASURED),
            px_rect,
            uv,
            rec: rec_arc.clone(),
            session_id: crate::session::SessionId::default(),
            is_visible: true,
            quality: Quality::Final,
        };
        let t = Instant::now();
        let _ = tiles::render_tile(&eng, &job).unwrap();
        direct_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_direct = eng.debug_stats();
    assert_eq!(
        after_direct.proxy_builds, after_fit.proxy_builds,
        "direct pyramid tile strategy never rebuilds the full-frame fit proxy"
    );
    let t_unzoom = Instant::now();
    let _ = render_preview(
        &eng,
        &Arc::new(rec.clone()),
        10,
        Quality::Final,
        None,
        crate::document::DrawnVersion::next(),
    )
    .unwrap();
    let unzoom_direct_ms = t_unzoom.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        eng.debug_stats().proxy_builds,
        after_fit.proxy_builds,
        "returning to fit reuses the intact fit proxy"
    );

    let roi = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.7, 0.5));
    let mut rebuild_times_ms = Vec::new();
    for scale in [0.75f32, 0.85, 0.95] {
        let t = Instant::now();
        let _ = eng
            .render(
                &rec,
                &Render::preview(
                    RenderRequest::full(RenderScale::new(scale))
                        .develop_at(RenderScale::new(scale))
                        .region(eng.region_of(&rec, roi, RenderScale::new(scale)).unwrap()),
                    prism_core::render::NEVER_STALE,
                ),
                Encoded,
            )
            .unwrap();
        rebuild_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_rebuild = eng.debug_stats();
    assert_eq!(
        after_rebuild.proxy_builds,
        after_fit.proxy_builds + 1,
        "the 0.75 step builds a full-density proxy (density steps); 0.85 and 0.95 reuse it"
    );
    let t_unzoom2 = Instant::now();
    let _ = render_preview(
        &eng,
        &Arc::new(rec.clone()),
        20,
        Quality::Final,
        None,
        crate::document::DrawnVersion::next(),
    )
    .unwrap();
    let unzoom_rebuild_ms = t_unzoom2.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "ZOOM_BENCH 2400x1600 RAW: fit={fit_ms:.1}ms | direct_roi={direct_times_ms:?}ms (unzoom={unzoom_direct_ms:.1}ms, proxy_builds={}) | proxy_rebuild={rebuild_times_ms:?}ms (unzoom={unzoom_rebuild_ms:.1}ms, proxy_builds={})",
        after_direct.proxy_builds,
        eng.debug_stats().proxy_builds
    );
}

#[test]
fn zoom_unzoom_double_tap_and_reset_never_flash_black() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "initial fit");

    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "pinch started");
    for i in 1..=3 {
        let d = 30.0 + i as f32 * 20.0;
        rt.touch(1, TouchPhase::Moved, px - d, py, 0.01 + i as f64 * 0.01);
        rt.touch(2, TouchPhase::Moved, px + d, py, 0.015 + i as f64 * 0.01);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("pinch in step {i}"));
    }
    rt.touch(2, TouchPhase::Ended, px + 90.0, py, 0.06);
    rt.touch(1, TouchPhase::Ended, px - 90.0, py, 0.07);
    settle_checking(
        &mut rt,
        "final pinch in",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("pinch in settle {step}")),
    );
    let els = rt.elements();
    assert!(
        els.iter().any(
            |e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW_FIT)
                && !e.exiting
                && e.opacity >= 0.99
        ),
        "fit base stays visible under the pyramid tiles"
    );
    assert!(
        els.iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))
                && !e.exiting
                && e.opacity >= 0.99),
        "pyramid tiles are visible on top of fit base"
    );

    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "pan down");
    for i in 1..=3 {
        rt.pointer_move(px + i as f32 * 20.0, py + i as f32 * 8.0);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("pan move {i}"));
    }
    rt.pointer_up(px + 60.0, py + 24.0);
    settle_checking(&mut rt, "pan settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("pan settle {step}"));
    });

    rt.touch(3, TouchPhase::Started, px - 90.0, py, 1.0);
    rt.touch(4, TouchPhase::Started, px + 90.0, py, 1.01);
    rt.touch(3, TouchPhase::Moved, px - 15.0, py, 1.02);
    rt.touch(4, TouchPhase::Moved, px + 15.0, py, 1.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom().zoom < 0.9,
        "the pinch out went past fit: {}",
        rt.state.zoom().zoom
    );
    assert_photo_visible_this_frame(&rt, "immediately after pinch out past fit");
    rt.touch(4, TouchPhase::Ended, px + 15.0, py, 1.04);
    rt.touch(3, TouchPhase::Ended, px - 15.0, py, 1.05);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "after pinch out release");

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "double-tap from below fit");
    }
    settle_checking(&mut rt, "double-tap from below fit", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("growing back to fit {step}"));
    });
    assert!(rt.state.zoom().is_at_fit());

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "double-tap to 100%");
    }
    settle_checking(
        &mut rt,
        "double-tap 100% tile",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("double-tap 100% settle {step}")),
    );
    assert!(rt.state.zoom().is_zoomed());

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "double-tap back to fit");
    }
    settle_checking(&mut rt, "double-tap back to fit anim", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("double-tap fit anim {step}"))
    });
    assert!(!rt.state.zoom().is_zoomed());
    let fit_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW_FIT) && !e.exiting)
        .expect("fit base immediately present on unzoom");
    assert!(fit_el.opacity >= 0.99);

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "second double-tap to 100%");
    }
    settle_checking(
        &mut rt,
        "second 100% tile",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("second 100% settle {step}")),
    );
    assert!(rt.state.zoom().is_zoomed());

    let (rx, ry) = rt
        .find(crate::stage::keys::RESET_ZOOM)
        .expect("reset-zoom pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "immediately after reset-zoom pill");
    settle_checking(&mut rt, "reset-zoom settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("reset-zoom settle {step}"));
    });
    assert!(!rt.state.zoom().is_zoomed());
}

#[test]
fn slow_render_indicator_appears_only_for_slow_renders() {
    let mut rt = opened();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.shown.show_render_indicator);
    assert!(rt.find(crate::stage::keys::RENDER_INDICATOR).is_none());

    let fast_start = rt.clock();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle_checking(&mut rt, "fast render", idle, |rt, _| {
        if rt.clock() - fast_start < Duration::from_millis(SLOW_RENDER_MS).as_secs_f64() {
            assert!(
                !rt.state.session.shown.show_render_indicator,
                "render must not show the slow indicator before SLOW_RENDER_MS"
            );
        }
    });
    assert!(!rt.state.session.shown.show_render_indicator);
    assert!(rt.find(crate::stage::keys::RENDER_INDICATOR).is_none());

    let eng = rt.state.engine.cloned().unwrap();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let blocker = std::thread::spawn(move || {
        let _guard = eng.hold_renders();
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx.recv().unwrap();

    let id = rt.state.open_committed_tool().expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.2,
            Progress::Completed,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.shown.show_render_indicator,
        "indicator stays hidden before SLOW_RENDER_MS"
    );
    assert!(rt.find(crate::stage::keys::RENDER_INDICATOR).is_none());
    assert!(rt.state.toasts.shown().is_none());

    settle(&mut rt, "slow render indicator appears", |s| {
        s.session.shown.show_render_indicator
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(crate::stage::keys::RENDER_INDICATOR).is_some(),
        "corner indicator appears for slow renders"
    );
    assert!(
        rt.state.toasts.shown().is_none(),
        "no spurious toast during slow render"
    );

    let _ = release_tx.send(());
    blocker.join().unwrap();
    settle(&mut rt, "slow render completes", idle);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.shown.show_render_indicator);
    assert!(rt.find(crate::stage::keys::RENDER_INDICATOR).is_none());
}

#[test]
fn a_drag_whose_renders_keep_landing_never_shows_the_slow_render_indicator() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let path = param_path!("tone.exposure").clone();
    let (let_one_land, landing) = std::sync::mpsc::channel::<()>();
    let landing = std::sync::Mutex::new(landing);
    crate::test_seam::on(crate::test_seam::At::PreviewRendered, move || {
        let _ = (landing.lock().unwrap()).recv_timeout(Duration::from_secs(5));
    });
    let mut step = 0;
    let mut drag_to_the_next_step = |rt: &mut Runtime<State>| {
        step += 1;
        let ev = 0.01 * step as f32;
        rt.update(|s, _| set_param(s, id, &path, ev, Progress::GestureStep));
    };
    drag_to_the_next_step(&mut rt);
    let started = rt.clock();
    let longer_than_slow = 3.0 * Duration::from_millis(SLOW_RENDER_MS).as_secs_f64();
    while rt.clock() - started < longer_than_slow {
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.any_render_in_flight(),
            "a render of the drag is always in flight"
        );
        assert!(
            !rt.state.session.shown.show_render_indicator,
            "each landing restarts the slow render clock"
        );
        drag_to_the_next_step(&mut rt);
        let landed = crate::test_seam::fits_applied().len();
        let_one_land.send(()).unwrap();
        settle_still(&mut rt, "a drag step lands", |_| {
            crate::test_seam::fits_applied().len() > landed
        });
    }
    drop(let_one_land);
}

#[test]
fn a_slider_held_still_mid_drag_stays_interactive_until_it_is_let_go() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let path = param_path!("tone.exposure").clone();
    let (cx, cy) = rt
        .find(&param_key(id, &path))
        .expect("the panel shows the exposure slider");
    rt.pointer_down(cx, cy);
    for step in 1..=5 {
        rt.pointer_move(cx + 10.0 * step as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    assert!(history::gesture_live(&rt.state), "the slider is still held");
    let held_from = rt.clock();
    let well_past_the_settle = 4.0 * Duration::from_millis(SETTLE_MS).as_secs_f64();
    settle_checking(
        &mut rt,
        "held still",
        |s| s.clock - held_from > well_past_the_settle,
        |rt, step| {
            assert_ne!(
                rt.state.preview_asks.asked().map(|a| a.quality),
                Some(Quality::Final),
                "frame {step}: a held drag asks for no final"
            );
        },
    );
    rt.pointer_up(cx + 50.0, cy);
    settle(&mut rt, "let go", idle);
    assert_eq!(
        rt.state.preview_asks.asked().map(|a| a.quality),
        Some(Quality::Final),
        "letting go renders the final"
    );
    assert!(
        rt.state
            .preview_asks
            .shows_a_final_of(rt.state.engine.epoch())
    );
}

#[test]
fn press_and_hold_at_fit_shows_true_original_and_caches_per_photo() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();

    let cfa = Cfa::bayer("RGGB");
    let data = (0..120 * 80)
        .map(|i| 0.15 + 0.1 * ((i % 7) as f32 / 7.0))
        .collect();
    let (initial_source, initial_rec) = eng
        .add_source(SourceImage::new(
            SourceId("raw-orig".into()),
            42,
            prism_core::Size::new(120, 80),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa,
                data,
                wb: [2.0, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source: initial_source,
            rec: initial_rec,
            name: "raw.dng".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        });
    });
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));

    let bilinear = ToolId::new("bitmvk.demosaic.bilinear");
    rt.update(|s, _| {
        assert!(crate::raw_panel::set_demosaic(s, &bilinear));
        add_tool(s, &ToolId::new("bitmvk.geometry"));
        let geom_id = s.open_committed_tool().unwrap();
        set_param_value(
            s,
            geom_id,
            param_path!("crop.rotate90"),
            ParamValue::Enum("90".into()),
            Progress::Completed,
        );
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let exp_id = s.open_committed_tool().unwrap();
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            3.0,
            Progress::Completed,
        );
    });
    settle(&mut rt, "edited raw", idle);
    rt.frame(1.0 / 60.0);

    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .raw()
            .unwrap()
            .demosaic
            .tool(),
        &bilinear
    );

    let rec_before = rt.state.session.doc.rec().cloned();
    let edited_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let gen_before = rt.state.preview_asks.current().0;
    assert_eq!(
        rt.state.session.shown.frame_px,
        ImageSize::new(80, 120),
        "edited view is rotated 90°"
    );

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "during hold-at-fit warmup");
    }
    assert!(
        rt.state.session.original.holding(),
        "300ms hold activated original view"
    );
    assert!(
        rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some(),
        "Original label is visible"
    );
    assert!(rt.state.toasts.shown().is_none());
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        rec_before,
        "edit record not modified"
    );

    settle_checking(
        &mut rt,
        "original fit lands",
        |s| s.session.original.fit().is_some() && s.session.original.in_flight().is_none(),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("original fit settle {step}")),
    );
    let orig_fit = rt.state.session.original.fit().unwrap();
    assert_eq!(
        orig_fit.pixels.size(),
        (120, 80),
        "fit original undoes rotation/geometry back to unrotated frame"
    );
    assert!(
        !crate::gpu_image::original_fit_warped(&rt.state),
        "it shows as shot, not warped into the edit's rotation"
    );
    let orig_bytes = orig_fit.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&edited_pixels) > mean(&orig_bytes) + 30.0,
        "original fit is darker than +3 EV edited preview ({} vs {})",
        mean(&orig_bytes),
        mean(&edited_pixels)
    );
    let orig_gen_after_first = rt.state.session.original.generation();

    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    assert_photo_visible_this_frame(&rt, "immediately after release at fit");
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before,
        "release must not trigger a new render"
    );
    assert!(!rt.state.session.jobs.rendered.is_pending());
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        edited_pixels
    );
    assert_eq!(rt.state.session.doc.rec().cloned(), rec_before);

    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "second hold-at-fit");
    }
    assert!(rt.state.session.original.holding());
    assert!(!rt.state.session.jobs.original_rendered.is_pending());
    assert!(rt.state.session.original.in_flight().is_none());
    assert_eq!(
        rt.state.session.original.generation(),
        orig_gen_after_first,
        "second fit hold reuses cached original fit without re-rendering"
    );
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());

    let old_open_gen = rt.state.session.id();
    open_via(&mut rt, "other.png", photo_png());
    settle(&mut rt, "new photo opens", |s| s.has_preview && idle(s));
    let new_orig_fit = rt
        .state
        .session
        .original
        .fit()
        .expect("new photo pre-renders its own original fit in the background");
    assert_ne!(
        new_orig_fit.session_id, old_open_gen,
        "cached original fit belongs to the newly opened photo"
    );
    assert_eq!(
        new_orig_fit.pixels.size(),
        (320, 200),
        "cached original fit reflects the new 320x200 photo, not the previous 120x80 RAW"
    );
}

fn big_raw(eng: &Engine, id: &str) -> (prism_core::Source, EditRecord) {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let (w, h) = (2400u32, 1600u32);
    let data = (0..(w * h) as usize)
        .map(|i| 0.15 + 0.5 * ((i % 257) as f32 / 256.0))
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(id.into()),
        77,
        prism_core::Size::new(w, h),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.9, 1.0, 1.4],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    ))
    .unwrap()
}

#[test]
fn originals_keep_the_raw_block() {
    let eng = make_engine(prism_core::testing::gpu()).unwrap().engine;
    let (_source, mut rec) = big_raw(&eng, "raw-original-keeps-raw");
    let bilinear = ToolId::new("bitmvk.demosaic.bilinear");
    assert_ne!(rec.raw().unwrap().demosaic.tool(), &bilinear);
    eng.set_demosaic(&mut rec, &bilinear).unwrap();
    let vignette = ToolId::new(VIGNETTE_CORRECTION);
    let def = eng.registry().tool(&vignette).unwrap().clone();
    rec.edit(eng.registry(), |rec| {
        let inst = rec.instance(&def);
        rec.raw_mut().unwrap().tools.push(inst);
    });
    assert_eq!(original_zoomed_record(&eng, &rec).raw(), rec.raw());
}

#[test]
fn the_original_fit_shares_the_edits_preview_proxy() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let (source, rec) = big_raw(&eng, "raw-original-proxy");
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    rt.update(|s, _| {
        assert!(crate::raw_panel::set_demosaic(
            s,
            &ToolId::new("bitmvk.demosaic.bilinear")
        ));
    });
    settle(&mut rt, "edited raw and its original", |s| {
        idle(s) && s.original_fit_fresh()
    });
    let builds = eng.debug_stats().proxy_builds;
    assert_eq!(
        builds, 2,
        "the open's proxy and the edit's; none for the original"
    );
    let raw = rt.state.session.doc.rec().unwrap().raw().cloned();
    assert_eq!(rt.state.session.original.fit().unwrap().raw, raw);
    let direct_develops = eng.debug_stats().direct_develops;
    rt.update(|s, _| {
        s.session.original.forget();
        s.schedule_original_fit();
    });
    settle(&mut rt, "the original again", |s| {
        idle(s) && s.original_fit_fresh()
    });
    assert_eq!(
        eng.debug_stats().direct_develops,
        direct_develops,
        "the original reads the developed base the edit preview left, not the source"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds,
        "and builds no proxy of its own"
    );

    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, crate::raw_panel::keys::RAW_VIGNETTE);
    assert!(!rt.state.original_fit_fresh());
    settle(&mut rt, "new original", |s| {
        idle(s) && s.original_fit_fresh()
    });
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "only the edit's new proxy"
    );
}

#[test]
fn every_tile_shows_its_pixels_at_the_same_place_of_the_photo_on_every_level() {
    const F32_ROUNDING: f32 = 1e-5;
    for frame in [(1801, 907), (4496, 3003), (3000, 4001), (8704, 5801)] {
        let photo = ImageSize::of_pair(frame);
        let p = tiles::Pyramid::new(photo);
        for lvl in 0..=p.max_level {
            let level_px = photo.at_scale(p.level_scale(lvl));
            let (gx, gy) = p.grid_dims(lvl);
            for (tx, ty) in (0..gy).flat_map(|ty| (0..gx).map(move |tx| (tx, ty))) {
                let [x0, y0, w, h] = p.tile_px_rect(lvl, tx, ty).unwrap();
                let uv = p.tile_uv(lvl, tx, ty).unwrap();
                let covers = p.tile_covers(lvl, tx, ty).unwrap();
                let shown_at = [
                    uv.u0,
                    uv.v0,
                    uv.u0 + (uv.u1 - uv.u0) * covers.of_width,
                    uv.v0 + (uv.v1 - uv.v0) * covers.of_height,
                ];
                let rendered_from = [
                    x0 as f32 / level_px.width,
                    y0 as f32 / level_px.height,
                    (x0 + w) as f32 / level_px.width,
                    (y0 + h) as f32 / level_px.height,
                ];
                for (shown, rendered) in shown_at.iter().zip(rendered_from) {
                    assert!(
                        (shown - rendered).abs() < F32_ROUNDING,
                        "{frame:?} level {lvl} tile ({tx},{ty}): {shown_at:?} vs {rendered_from:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn pyramid_grid_alignment_is_exact_power_of_two_with_no_gaps_or_overlaps() {
    for frame in [
        (320, 200),
        (1600, 1067),
        (1800, 900),
        (2400, 1600),
        (6000, 4000),
        (8704, 5800),
    ] {
        let p = tiles::Pyramid::new(ImageSize::of_pair(frame));
        let long = frame.0.max(frame.1) as f32;
        let expected_fit = (PREVIEW_LONG_EDGE / long).min(1.0);
        assert!(
            (p.level0_scale - expected_fit).abs() < 1e-6,
            "frame {frame:?}: level0_scale={} expected={expected_fit}",
            p.level0_scale
        );
        assert!(
            (p.level_scale(p.max_level) - 1.0).abs() < 1e-6,
            "frame {frame:?}: max_level={} must reach 1.0",
            p.max_level
        );
        for lvl in 0..=p.max_level {
            if lvl > 0 {
                assert!(
                    p.level_scale(lvl) > p.level_scale(lvl - 1),
                    "frame {frame:?}: level {lvl} scale increases"
                );
                if lvl < p.max_level {
                    let ratio = p.level_scale(lvl) / p.level_scale(lvl - 1);
                    assert!(
                        (ratio - std::f32::consts::SQRT_2).abs() < 1e-4,
                        "frame {frame:?}: √2 step at lvl {lvl}: ratio={ratio}"
                    );
                }
            }
            let crate::geometry::ImageSize {
                width: lw,
                height: lh,
            } = p.level_dims(lvl);
            let (gx, gy) = p.grid_dims(lvl);
            for ty in 0..gy {
                let mut cur_x = 0u32;
                let mut prev_u1: Option<f32> = None;
                for tx in 0..gx {
                    let [x0, y0, w, h] = p.tile_px_rect(lvl, tx, ty).unwrap();
                    let uv = p.tile_uv(lvl, tx, ty).unwrap();
                    assert_eq!(
                        x0, cur_x,
                        "no horizontal gap/overlap at lvl {lvl} ({tx},{ty})"
                    );
                    assert!(w > 0 && w <= tiles::TILE_PX);
                    assert!(h > 0 && h <= tiles::TILE_PX);
                    if let Some(pu1) = prev_u1 {
                        assert_eq!(
                            uv.u0, pu1,
                            "adjacent horizontal tiles share exact f32 U edge"
                        );
                    }
                    if ty > 0 {
                        let above = p.tile_px_rect(lvl, tx, ty - 1).unwrap();
                        let above_uv = p.tile_uv(lvl, tx, ty - 1).unwrap();
                        assert_eq!(
                            y0,
                            above[1] + above[3],
                            "no vertical gap/overlap at lvl {lvl} ({tx},{ty})"
                        );
                        assert_eq!(
                            uv.v0, above_uv.v1,
                            "adjacent vertical tiles share exact f32 V edge"
                        );
                    }
                    cur_x = x0 + w;
                    prev_u1 = Some(uv.u1);
                }
                assert_eq!(cur_x, lw, "row {ty} at lvl {lvl} covers full width {lw}");
            }
            let last_y = p.tile_px_rect(lvl, 0, gy - 1).unwrap();
            assert_eq!(
                last_y[1] + last_y[3],
                lh,
                "last row covers full height {lh}"
            );
        }
        for frac in [0.15f32, 0.35, 0.6, 0.9, 1.0, 2.0] {
            let disp_w = frame.0 as f32 * frac;
            let lvl = p.target_level(disp_w);
            let screen_scale = frac.min(1.0);
            assert!(
                p.level_scale(lvl) >= screen_scale - 1e-4,
                "frame {frame:?} frac={frac}: level {lvl} scale {} < {screen_scale}",
                p.level_scale(lvl)
            );
            if lvl > 0 {
                assert!(
                    p.level_scale(lvl - 1) < screen_scale - 1e-4,
                    "frame {frame:?} frac={frac}: level {lvl} is not coarsest >= {screen_scale}"
                );
            }
        }
    }
}

#[test]
fn pyramid_adjacent_tiles_match_union_render_seamlessly() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};

    let eng = Arc::new(make_engine(prism_core::testing::gpu()).expect("GPU").engine);
    let (w, h) = (2400u32, 1600u32);
    let mut data = vec![0.0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32;
            let fy = y as f32;
            let v = 0.25
                + 0.20 * (fx * 0.031).sin() * (fy * 0.023).cos()
                + 0.15 * ((fx * 0.17 + fy * 0.11).sin())
                + 0.10 * (((x / 37 + y / 29) & 1) as f32);
            data[(y * w + x) as usize] = v.clamp(0.02, 0.95);
        }
    }
    let (_source, mut rec) = eng
        .add_source(SourceImage::new(
            SourceId("seam-test-raw".into()),
            7,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.85, 1.0, 1.45],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();

    for (tool_id, params) in [
        (
            "bitmvk.tone",
            vec![("tone.exposure", ParamValue::Float(0.4))],
        ),
        (
            "bitmvk.presence",
            vec![("presence.clarity", ParamValue::Float(45.0))],
        ),
        (
            "bitmvk.sharpen",
            vec![
                ("amount", ParamValue::Float(150.0)),
                ("radius", ParamValue::Float(2.0)),
            ],
        ),
        (
            "bitmvk.grain",
            vec![
                ("amount", ParamValue::Float(25.0)),
                ("size", ParamValue::Float(1.5)),
            ],
        ),
    ] {
        let tid = ToolId::new(tool_id);
        let def = eng.registry().tool(&tid).unwrap().clone();
        let idx = eng.insert_index(&rec, &tid);
        let inst = rec.instance(&def);
        let id = inst.id();
        rec.edit(eng.registry(), |rec| {
            rec.insert(Place::Stack, idx, StackEntry::Tool(inst))
        });
        for (path, val) in params {
            eng.set_param(
                Caller::Gesture,
                &mut rec,
                id,
                &ParamPath::parse(path).unwrap(),
                val,
            )
            .unwrap();
        }
    }

    let pyramid = tiles::Pyramid::new(ImageSize::new(w, h));
    let rec_arc = Arc::new(rec.clone());

    for level in [0u8, pyramid.max_level] {
        let scale = pyramid.level_scale(level);
        let proxy_scale = pyramid.develop_scale(level, FitRoom::UNMEASURED);
        let (tx, ty) = (1u32, 1u32);

        let make_job = |x: u32, y: u32| tiles::TileJob {
            eng: eng.clone(),
            at: tiles::VersionedTile {
                tile: tiles::TileGrid {
                    namespace: tiles::TileNamespace::Edited,
                    crop: None,
                    frame_px: ImageSize::new(w, h),
                    level,
                }
                .tile(x, y),
                version: crate::document::DrawnVersion::next(),
            },
            scale: RenderScale::new(scale),
            develop: proxy_scale,
            px_rect: pyramid.tile_px_rect(level, x, y).unwrap(),
            uv: pyramid.tile_uv(level, x, y).unwrap(),
            rec: rec_arc.clone(),
            session_id: crate::session::SessionId::default(),
            is_visible: true,
            quality: Quality::Final,
        };

        let tile_a = tiles::render_tile(&eng, &make_job(tx, ty)).unwrap();
        let tile_b = tiles::render_tile(&eng, &make_job(tx + 1, ty)).unwrap();
        let tile_c = tiles::render_tile(&eng, &make_job(tx, ty + 1)).unwrap();

        let ra = make_job(tx, ty).px_rect;
        let rb = make_job(tx + 1, ty).px_rect;
        let rc = make_job(tx, ty + 1).px_rect;
        assert_eq!(tile_a.image.size(), (ra[2], ra[3]));
        assert_eq!(tile_b.image.size(), (rb[2], rb[3]));
        assert_eq!(tile_c.image.size(), (rc[2], rc[3]));
        let rgba = |t: &tiles::TileResult| {
            t.image
                .to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
                .unwrap()
                .2
        };
        let (a_px, b_px, c_px) = (rgba(&tile_a), rgba(&tile_b), rgba(&tile_c));

        let render_union = |ux0: u32, uy0: u32, uw: u32, uh: u32| -> Vec<u8> {
            let region = prism_core::Region::new(ux0 as i32, uy0 as i32, uw as i32, uh as i32);
            let req = RenderRequest::full(RenderScale::new(scale))
                .develop_at(proxy_scale)
                .region(region);
            let (out, _) = eng
                .render(
                    &rec,
                    &Render::preview(req, prism_core::render::NEVER_STALE),
                    Encoded,
                )
                .unwrap();
            assert_eq!((out.size.w, out.size.h), (uw, uh));
            out.data
                .iter()
                .flatten()
                .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                .collect()
        };

        let union_ab = render_union(ra[0], ra[1], ra[2] + rb[2], ra[3]);
        let mut max_diff_h = 0u8;
        for y in 0..ra[3] {
            for x in 0..ra[2] {
                let ti = ((y * ra[2] + x) * 4) as usize;
                let ui = ((y * (ra[2] + rb[2]) + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_h = max_diff_h.max(a_px[ti + ch].abs_diff(union_ab[ui + ch]));
                }
            }
            for x in 0..rb[2] {
                let ti = ((y * rb[2] + x) * 4) as usize;
                let ui = ((y * (ra[2] + rb[2]) + ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_h = max_diff_h.max(b_px[ti + ch].abs_diff(union_ab[ui + ch]));
                }
            }
        }
        assert!(
            max_diff_h <= 1,
            "level {level} horizontal neighbours A+B must match union A∪B within 1 code (got max_diff={max_diff_h})"
        );

        let union_ac = render_union(ra[0], ra[1], ra[2], ra[3] + rc[3]);
        let mut max_diff_v = 0u8;
        for y in 0..ra[3] {
            for x in 0..ra[2] {
                let ti = ((y * ra[2] + x) * 4) as usize;
                let ui = ((y * ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_v = max_diff_v.max(a_px[ti + ch].abs_diff(union_ac[ui + ch]));
                }
            }
        }
        for y in 0..rc[3] {
            for x in 0..rc[2] {
                let ti = ((y * rc[2] + x) * 4) as usize;
                let ui = (((ra[3] + y) * ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_v = max_diff_v.max(c_px[ti + ch].abs_diff(union_ac[ui + ch]));
                }
            }
        }
        assert!(
            max_diff_v <= 1,
            "level {level} vertical neighbours A+C must match union A∪C within 1 code (got max_diff={max_diff_v})"
        );
        eprintln!(
            "SEAM_CHECK level={level} scale={scale:.3} proxy={:.3}: max_diff_h={max_diff_h} max_diff_v={max_diff_v}",
            proxy_scale.get()
        );
    }
}

#[test]
fn margin_rings_are_asked_for_only_once_the_visible_tiles_of_their_level_landed() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "the visible 100% tiles", |s| {
        let visible_landed = s.visible_tiles_fresh(tiles::TileNamespace::Edited);
        assert!(
            visible_landed || !s.tile_worker.has_off_screen_work(),
            "no margin ring renders while a visible tile is still missing"
        );
        visible_landed
    });
    settle(&mut rt, "the margin rings", idle);
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let level = visible[0].level;
    let (gx, _) = tiles::Pyramid::new(rt.state.session.shown.base_frame_px).grid_dims(level);
    let right = visible.iter().map(|t| t.tx).max().expect("a visible tile");
    let left = visible.iter().map(|t| t.tx).min().expect("a visible tile");
    let beside = match right + 1 < gx {
        true => right + 1,
        false => left
            .checked_sub(1)
            .expect("the view leaves a column to prefetch"),
    };
    let neighbour = tiles::TileRef {
        tx: beside,
        ..visible[0]
    };
    assert!(
        rt.state
            .session
            .rendered
            .tiles
            .has_fresh(&neighbour, rt.state.session.doc.drawn_version()),
        "the margin ring beside the view is prefetched once the visible tiles are in"
    );
}

#[test]
fn pyramid_pan_by_half_tile_shows_ready_tiles_immediately_with_no_blank_frames() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "initial 100% tiles + margin", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let half_tile_pt = 0.5 * tiles::TILE_PX as f32 / rt.window_scale();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + half_tile_pt, py + half_tile_pt * 0.5);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "panning by half a tile must hit pre-rendered margin tiles immediately"
    );
    assert_photo_visible_this_frame(&rt, "first frame after half-tile pan");
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let els = rt.elements();
    for slot in &vis {
        let key = crate::stage::keys::tile(slot);
        assert!(
            els.iter()
                .any(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting && e.opacity >= 0.99),
            "visible tile `{key}` must be mounted at full opacity immediately after half-tile pan"
        );
    }
    rt.pointer_up(px + half_tile_pt, py + half_tile_pt * 0.5);
    settle_checking(&mut rt, "half-tile pan settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("half-tile pan settle {step}"));
    });
}

#[test]
fn pyramid_shows_coarser_level_placeholders_while_finer_level_loads() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    let pyramid = tiles::Pyramid::new(rt.state.session.shown.frame_px);
    assert_eq!(pyramid.max_level, 1);

    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(1.2, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        pyramid.target_level(rt.state.zoom().displayed_width_px(aspect)),
        0
    );

    let held = rt.state.engine.get().unwrap().hold_renders();
    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z100, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        pyramid.target_level(rt.state.zoom().displayed_width_px(aspect)),
        1
    );
    assert_photo_visible_this_frame(&rt, "waiting for level 1 with level 0 placeholder");
    let els_waiting = rt.elements();
    assert!(
        els_waiting.iter().any(
            |e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-0-"))
                && !e.exiting
                && e.opacity >= 0.99
        ),
        "level 0 tiles must display as placeholders while level 1 tiles are missing"
    );

    drop(held);
    settle_checking(
        &mut rt,
        "level 1 tiles replace placeholders",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("level 1 settle {step}")),
    );
    let els_done = rt.elements();
    assert!(
        els_done.iter().any(
            |e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-1-"))
                && !e.exiting
                && e.opacity >= 0.99
        ),
        "level 1 tiles are displayed once ready"
    );
    assert!(
        !els_done
            .iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-0-"))),
        "coarser level 0 placeholders are removed once all visible level 1 tiles are ready"
    );
}

#[test]
fn pyramid_edits_while_zoomed_keep_old_tiles_until_new_ones_land() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    let exp_path = param_path!("tone.exposure").clone();
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% tiles ready", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let old_rev = rt.state.session.doc.drawn_version();
    let fit_rev_before = rt.state.session.shown.fit.drawn();
    let vis_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis_slots.is_empty());
    let old_mean: f64 = {
        let bytes = rt
            .state
            .session
            .rendered
            .tiles
            .get(&vis_slots[0])
            .unwrap()
            .pixels
            .with_rgba(|_, _, b| b.to_vec())
            .unwrap();
        bytes.iter().map(|&v| v as f64).sum::<f64>() / bytes.len() as f64
    };

    let held = rt.state.engine.get().unwrap().hold_renders();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 1.8, Progress::Completed));
    assert!(rt.state.session.doc.drawn_version() > old_rev);
    let new_rev = rt.state.session.doc.drawn_version();

    for step in 0..5 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("zoomed edit blocked frame {step}"));
        let els = rt.elements();
        for slot in &vis_slots {
            let cached = rt
                .state
                .session
                .rendered
                .tiles
                .get(slot)
                .expect("old tile retained");
            assert_eq!(cached.edit_rev, old_rev, "old tile stays until new lands");
            let key = crate::stage::keys::tile(slot);
            assert!(
                els.iter().any(|e| e.key.as_deref() == Some(key.as_str())
                    && !e.exiting
                    && e.opacity >= 0.99),
                "old tile `{key}` remains displayed while edit renders"
            );
        }
    }
    assert_eq!(
        rt.state.session.shown.fit.drawn(),
        fit_rev_before,
        "editing while zoomed does not re-render fit base"
    );

    drop(held);
    settle_checking(
        &mut rt,
        "zoomed edit tiles land",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("zoomed edit settle {step}")),
    );
    for slot in &vis_slots {
        let cached = rt
            .state
            .session
            .rendered
            .tiles
            .get(slot)
            .expect("updated tile");
        assert_eq!(cached.edit_rev, new_rev);
    }
    let new_mean: f64 = {
        let bytes = rt
            .state
            .session
            .rendered
            .tiles
            .get(&vis_slots[0])
            .unwrap()
            .pixels
            .with_rgba(|_, _, b| b.to_vec())
            .unwrap();
        bytes.iter().map(|&v| v as f64).sum::<f64>() / bytes.len() as f64
    };
    assert!(
        new_mean > old_mean + 25.0,
        "updated zoomed tile reflects +1.8 EV exposure ({old_mean:.1} -> {new_mean:.1})"
    );
}

#[test]
fn pyramid_tile_cache_enforces_lru_byte_budget() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let budget = tile_bytes * 4;
    let mut cache = tiles::TileCache::with_budget(budget);

    let make_slot = |tx: u32, ty: u32| tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx,
        ty,
    };

    let protected: HashSet<tiles::TileRef> =
        [make_slot(0, 0), make_slot(1, 0)].into_iter().collect();

    let (older, newer) = (
        crate::document::DrawnVersion::next(),
        crate::document::DrawnVersion::next(),
    );
    for i in 0..12u32 {
        let slot = make_slot(i, 0);
        let rev = if i < 6 { older } else { newer };
        cache.insert(
            slot,
            rev,
            gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
            UvRect::new(0.0, 0.0, 0.1, 0.1),
            &on_screen(protected.clone(), newer),
        );
        assert!(
            cache.total_bytes() <= cache.budget_bytes(),
            "insert {i}: total_bytes={} exceeded budget={}",
            cache.total_bytes(),
            cache.budget_bytes()
        );
    }
    assert!(cache.len() <= 4);
    assert!(
        cache.get(&make_slot(0, 0)).is_some(),
        "protected tile (0,0) kept"
    );
    assert!(
        cache.get(&make_slot(1, 0)).is_some(),
        "protected tile (1,0) kept"
    );
    assert!(
        cache.get(&make_slot(2, 0)).is_none(),
        "stale unprotected tile (2,0) evicted"
    );

    cache.set_budget(tile_bytes * 2);
    assert!(cache.total_bytes() <= tile_bytes * 2);
    assert!(cache.len() <= 2);
}

fn on_screen(
    protected: HashSet<tiles::TileRef>,
    drawn: crate::document::DrawnVersion,
) -> tiles::OnScreen {
    tiles::OnScreen {
        protected,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        drawn,
        visible_uv: Some(UvRect::WHOLE),
    }
}

#[test]
fn eviction_takes_stale_tiles_oldest_first_then_current_ones_oldest_first() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 4);
    let slot = |tx: u32| tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx,
        ty: 0,
    };
    let (stale, current) = (
        crate::document::DrawnVersion::next(),
        crate::document::DrawnVersion::next(),
    );
    let kept = |cache: &tiles::TileCache| {
        (0..8)
            .filter(|&tx| cache.get(&slot(tx)).is_some())
            .collect::<Vec<u32>>()
    };
    let mut put = |tx: u32, rev| {
        cache.insert(
            slot(tx),
            rev,
            gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
            UvRect::new(0.0, 0.0, 0.1, 0.1),
            &on_screen(HashSet::new(), current),
        );
        kept(&cache)
    };
    for (tx, rev) in [(0, current), (1, stale), (2, current), (3, stale)] {
        put(tx, rev);
    }
    assert_eq!(
        put(4, current),
        [0, 2, 3, 4],
        "the oldest stale tile goes first"
    );
    assert_eq!(put(5, current), [0, 2, 4, 5], "then the next stale one");
    assert_eq!(
        put(6, current),
        [2, 4, 5, 6],
        "with none stale, the oldest current tile goes"
    );
}

#[test]
fn trimming_the_tile_cache_keeps_only_the_protected_tiles() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 8);
    let slot = |tx: u32| tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx,
        ty: 0,
    };
    let drawn = crate::document::DrawnVersion::next();
    for tx in 0..4 {
        let image = gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]);
        cache.insert(
            slot(tx),
            drawn,
            image,
            UvRect::new(0.0, 0.0, 0.1, 0.1),
            &on_screen(HashSet::new(), drawn),
        );
    }
    drop(cache.take_the_unprotected(&[slot(1), slot(3)].into()));
    let kept: Vec<u32> = (0..4)
        .filter(|&tx| cache.get(&slot(tx)).is_some())
        .collect();
    assert_eq!(kept, [1, 3]);
    assert_eq!(
        cache.total_bytes(),
        2 * tile_bytes,
        "the dropped tiles' bytes are given back"
    );
}

#[test]
fn a_tile_fades_in_only_where_no_other_level_of_its_view_covers_it() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 64);
    let frame_px = ImageSize::new(4000, 3000);
    let pyramid = tiles::Pyramid::new(frame_px);
    let coarse = pyramid.max_level - 1;
    let grid = |level| tiles::TileGrid {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px,
        level,
    };
    let version = crate::document::DrawnVersion::next();
    let put = |cache: &mut tiles::TileCache, tile: tiles::TileRef| {
        let uv = pyramid
            .tile_uv(tile.level, tile.tx, tile.ty)
            .expect("a tile of the pyramid");
        cache.insert(
            tile,
            version,
            gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
            uv,
            &on_screen(HashSet::from([tile]), version),
        );
        cache.get(&tile).unwrap().arrival.fades_in()
    };
    assert!(
        put(&mut cache, grid(coarse).tile(0, 0)),
        "the first coverage fades in"
    );
    assert!(
        !put(&mut cache, grid(pyramid.max_level).tile(0, 0)),
        "a finer tile under a coarse one swaps in"
    );
    let (gx, _) = pyramid.grid_dims(pyramid.max_level);
    assert!(
        put(&mut cache, grid(pyramid.max_level).tile(gx - 1, 0)),
        "a finer tile where nothing is cached fades in"
    );
}

#[test]
fn a_tile_batch_copies_its_tiles_in_one_submit() {
    let rt = opened();
    let eng = rt.state.engine.cloned().expect("an engine");
    let frame_px = rt.state.session.shown.frame_px;
    let pyramid = tiles::Pyramid::new(frame_px);
    let level = pyramid.max_level;
    let (gx, gy) = pyramid.grid_dims(level);
    assert!(gx * gy > 1, "the batch holds several tiles");
    let session = crate::session::Session::none(&crate::jobs::AppWake::default());
    let job = tiles::TileBatchJob {
        eng: eng.clone(),
        grid: tiles::TileGrid {
            namespace: tiles::TileNamespace::Edited,
            crop: None,
            frame_px,
            level,
        },
        version: rt.state.session.doc.drawn_version(),
        generation: 0,
        tx0: 0,
        tx1: gx - 1,
        ty0: 0,
        ty1: gy - 1,
        scale: RenderScale::new(pyramid.level_scale(level)),
        develop: pyramid.develop_scale(level, FitRoom::UNMEASURED),
        binned: false,
        rec: rt.state.preview_record().expect("an open photo"),
        session_id: session.id(),
        life: session.life(),
        is_visible: true,
        is_coarse_pass: false,
        quality: Quality::Final,
        live: None,
    };
    let submits = crate::test_seam::count(crate::test_seam::Seen::CropsSubmitted);
    let batch = tiles::render_tile_batch(&eng, &job).expect("the batch renders");
    assert_eq!(batch.tiles.len(), (gx * gy) as usize);
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::CropsSubmitted) - submits,
        1,
        "one submit copies every tile of the batch"
    );
}

#[test]
fn pyramid_50mp_synthetic_raw_1_to_1_screen_fill_benchmark() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use std::time::Instant;

    let eng = Arc::new(make_engine(prism_core::testing::gpu()).expect("GPU").engine);
    let (w, h) = (8704u32, 5800u32);
    let mut data = vec![0.0f32; (w * h) as usize];
    for (i, px) in data.iter_mut().enumerate() {
        *px = 0.12 + 0.55 * (((i * 17) & 255) as f32 / 255.0);
    }
    let (_source, rec) = eng
        .add_source(SourceImage::new(
            SourceId("bench-50mp-raw".into()),
            99,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.9, 1.0, 1.45],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();

    let t_fit = Instant::now();
    let fit = render_preview(
        &eng,
        &Arc::new(rec.clone()),
        1,
        Quality::Final,
        None,
        crate::document::DrawnVersion::next(),
    )
    .unwrap();
    let fit_ms = t_fit.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(fit.frame_px, ImageSize::new(w, h));
    let proxies_after_fit = eng.debug_stats().proxy_builds;
    assert_eq!(proxies_after_fit, 1);

    let mut geometry = crate::stage::StageGeometry::default();
    geometry.sync_layout(StageSize::new(390.0, 680.0), 2.0);
    let mut zoom = ZoomView::of(geometry, crate::session::view::ViewTransform::FIT);
    let aspect = crate::geometry::Aspect::of_frame(ImageSize::new(w, h));
    let z100 = zoom.one_to_one_zoom(ImageSize::new(w, h));
    zoom.zoom_at(
        z100,
        StagePt::new(195.0, 340.0),
        aspect,
        ImageSize::new(w, h),
    );
    let visible_uv = zoom.visible_uv(aspect);
    let pyramid = tiles::Pyramid::new(ImageSize::new(w, h));
    let level = pyramid.target_level(zoom.displayed_width_px(aspect));
    assert_eq!(
        level, pyramid.max_level,
        "1:1 zoom selects max pyramid level"
    );
    assert!((pyramid.level_scale(level) - 1.0).abs() < 1e-6);

    let visible = pyramid.prioritized_tiles(level, visible_uv, 0);
    let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
    let scale = pyramid.level_scale(level);
    let proxy_scale = pyramid.develop_scale(level, FitRoom::UNMEASURED);

    let run_per_tile = |rec_arc: &Arc<EditRecord>,
                        edit_rev: crate::document::DrawnVersion|
     -> (f64, Vec<tiles::TileResult>) {
        let t = Instant::now();
        let mut results = Vec::with_capacity(visible.len());
        for &(tx, ty, _) in &visible {
            let px_rect = pyramid.tile_px_rect(level, tx, ty).unwrap();
            let uv = pyramid.tile_uv(level, tx, ty).unwrap();
            let job = tiles::TileJob {
                eng: eng.clone(),
                at: tiles::VersionedTile {
                    tile: tiles::TileGrid {
                        namespace: tiles::TileNamespace::Edited,
                        crop: None,
                        frame_px: ImageSize::new(w, h),
                        level,
                    }
                    .tile(tx, ty),
                    version: edit_rev,
                },
                scale: RenderScale::new(scale),
                develop: proxy_scale,
                px_rect,
                uv,
                rec: rec_arc.clone(),
                session_id: crate::session::SessionId::default(),
                is_visible: true,
                quality: Quality::Final,
            };
            let res = tiles::render_tile(&eng, &job).unwrap();
            assert_eq!(res.image.size(), (px_rect[2], px_rect[3]));
            results.push(res);
        }
        (t.elapsed().as_secs_f64() * 1000.0, results)
    };

    let run_batched = |rec_arc: &Arc<EditRecord>,
                       edit_rev: crate::document::DrawnVersion|
     -> (f64, tiles::TileBatchResult) {
        let t = Instant::now();
        let batch_job = tiles::TileBatchJob {
            eng: eng.clone(),
            grid: tiles::TileGrid {
                namespace: tiles::TileNamespace::Edited,
                crop: None,
                frame_px: ImageSize::new(w, h),
                level,
            },
            version: edit_rev,
            generation: 0,
            tx0,
            tx1,
            ty0,
            ty1,
            scale: RenderScale::new(scale),
            develop: proxy_scale,
            binned: false,
            rec: rec_arc.clone(),
            session_id: crate::session::SessionId::default(),
            life: crate::session::Session::none(&crate::jobs::AppWake::default()).life(),
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
            live: None,
        };
        let batch = tiles::render_tile_batch(&eng, &batch_job).unwrap();
        (t.elapsed().as_secs_f64() * 1000.0, batch)
    };

    let rec_arc = Arc::new(rec.clone());
    let (per_tile_ms, per_tile_res) = run_per_tile(&rec_arc, crate::document::DrawnVersion::next());
    let (batched_ms, batched_res) = run_batched(&rec_arc, crate::document::DrawnVersion::next());
    assert_eq!(batched_res.tiles.len(), visible.len());
    let mut total_px = 0usize;
    let mut max_diff = 0u8;
    for bt in &batched_res.tiles {
        let pt = per_tile_res
            .iter()
            .find(|r| r.at.tile.tx == bt.at.tile.tx && r.at.tile.ty == bt.at.tile.ty)
            .expect("matching tile");
        assert_eq!(bt.image.size(), pt.image.size());
        let (bw, bh) = bt.image.size();
        total_px += (bw as usize) * (bh as usize);
        let (b_px, p_px) = (
            bt.image
                .to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
                .unwrap()
                .2,
            pt.image
                .to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
                .unwrap()
                .2,
        );
        for (&a, &b) in b_px.iter().zip(&p_px) {
            max_diff = max_diff.max(a.abs_diff(b));
        }
    }
    assert!(
        max_diff <= 1,
        "batched ROI slices must match per-tile renders seamlessly (max_diff={max_diff})"
    );

    let mut edited_rec = rec;
    let exp_tid = ToolId::new("bitmvk.tone");
    let exp_def = eng.registry().tool(&exp_tid).unwrap().clone();
    let idx = eng.insert_index(&edited_rec, &exp_tid);
    let exp_inst = edited_rec.instance(&exp_def);
    let exp_id = exp_inst.id();
    edited_rec.edit(eng.registry(), |rec| {
        rec.insert(Place::Stack, idx, StackEntry::Tool(exp_inst))
    });
    eng.set_param(
        Caller::Gesture,
        &mut edited_rec,
        exp_id,
        param_path!("tone.exposure"),
        ParamValue::Float(0.85),
    )
    .unwrap();
    let edited_arc = Arc::new(edited_rec);
    let (edit_per_tile_ms, _) = run_per_tile(&edited_arc, crate::document::DrawnVersion::next());
    let (edit_batched_ms, edit_batch) =
        run_batched(&edited_arc, crate::document::DrawnVersion::next());
    assert_eq!(edit_batch.tiles.len(), visible.len());

    assert_eq!(
        eng.debug_stats().proxy_builds,
        proxies_after_fit,
        "1:1 tiles must never rebuild the fit proxy"
    );
    eprintln!(
        "PYRAMID_50MP_BENCH {}x{} ({:.2} MP): TILE_PX={} | fit={fit_ms:.1}ms | 1:1 initial ({} tiles, {:.2} MP): per_tile={per_tile_ms:.1}ms batched={batched_ms:.1}ms ({:.2}x) | after slider edit: per_tile={edit_per_tile_ms:.1}ms batched={edit_batched_ms:.1}ms ({:.2}x) | max_diff={max_diff}",
        w,
        h,
        (w as f64 * h as f64) / 1e6,
        tiles::TILE_PX,
        visible.len(),
        total_px as f64 / 1e6,
        per_tile_ms / batched_ms.max(0.001),
        edit_per_tile_ms / edit_batched_ms.max(0.001),
    );
}

#[test]
fn during_edit_at_zoom_no_frame_shows_mixed_tile_revs() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    let exp_path = param_path!("tone.exposure").clone();
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "initial 100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(
        vis_slots.len() >= 2,
        "test needs >= 2 visible tiles to detect mixed revs (got {})",
        vis_slots.len()
    );
    let old_rev = rt.state.session.doc.drawn_version();

    let staged_rev = crate::document::DrawnVersion::next();
    let half = vis_slots.len() / 2;
    let level = vis_slots[0].level;
    let frame_px = rt.state.session.shown.base_frame_px;
    let crop_v = rt.state.session.shown.fit.crop_view();
    for slot in &vis_slots[..half] {
        let cur = rt.state.session.rendered.tiles.get(slot).unwrap();
        let (tw, th) = cur.pixels.size();
        rt.state.session.rendered.tiles.stage(
            *slot,
            tiles::StagedTile {
                edit_rev: staged_rev,
                image: gpu_image(tw, th, &vec![240u8; (tw * th * 4) as usize]),
                uv: cur.uv,
                from_a_final_pass: true,
            },
        );
    }
    assert!(
        !rt.state.session.rendered.visible_set_settled(
            &vis_slots,
            staged_rev,
            rt.state.engine.epoch()
        ),
        "partial staged set must not be marked ready"
    );
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "partial staged rev must keep old rev uniformly");
    for slot in &vis_slots {
        assert_eq!(
            rt.state.session.rendered.tiles.get(slot).unwrap().edit_rev,
            old_rev,
            "visible slot {slot:?} must remain at old_rev while new rev is incomplete"
        );
    }

    for slot in &vis_slots[half..] {
        let cur = rt.state.session.rendered.tiles.get(slot).unwrap();
        let (tw, th) = cur.pixels.size();
        rt.state.session.rendered.tiles.stage(
            *slot,
            tiles::StagedTile {
                edit_rev: staged_rev,
                image: gpu_image(tw, th, &vec![240u8; (tw * th * 4) as usize]),
                uv: cur.uv,
                from_a_final_pass: true,
            },
        );
    }
    assert!(rt.state.session.rendered.visible_set_settled(
        &vis_slots,
        staged_rev,
        rt.state.engine.epoch()
    ));
    let on_screen = tiles::OnScreen {
        drawn: staged_rev,
        ..rt.state.on_screen_tiles(tiles::TileNamespace::Edited)
    };
    let grid = tiles::TileGrid {
        namespace: tiles::TileNamespace::Edited,
        crop: crop_v,
        frame_px,
        level,
    };
    let committed = rt
        .state
        .session
        .rendered
        .tiles
        .commit_level_rev(grid, staged_rev, &on_screen);
    assert_eq!(committed.tiles, vis_slots.len());
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "after atomic commit of staged rev");
    for slot in &vis_slots {
        assert_eq!(
            rt.state.session.rendered.tiles.get(slot).unwrap().edit_rev,
            staged_rev,
            "all visible slots swapped together in one frame"
        );
    }

    let check_uniform = |rt: &Runtime<State>, ctx: &str| {
        assert_photo_visible_this_frame(rt, ctx);
        let slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
        let revs: HashSet<crate::document::DrawnVersion> = slots
            .iter()
            .filter_map(|slot| {
                rt.state
                    .session
                    .rendered
                    .tiles
                    .get(slot)
                    .map(|t| t.edit_rev)
            })
            .collect();
        assert!(
            revs.len() <= 1,
            "{ctx}: visible tiles showed a mix of edit revs {revs:?}!"
        );
    };

    for (step, ev) in [(0, 0.4f32), (1, 0.9), (2, 1.5)] {
        rt.update(|s, _| set_param(s, exp_id, &exp_path, ev, Progress::GestureStep));
        settle_checking(
            &mut rt,
            &format!("interactive slider step {step}"),
            |s| s.visible_tiles_fresh(tiles::TileNamespace::Edited),
            |rt, f| check_uniform(rt, &format!("interactive step {step} frame {f}")),
        );
    }
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 2.0, Progress::Completed));
    settle_checking(
        &mut rt,
        "final slider release",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, f| check_uniform(rt, &format!("final release frame {f}")),
    );
    let final_rev = rt.state.session.doc.drawn_version();
    for slot in &vis_slots {
        assert_eq!(
            rt.state.session.rendered.tiles.get(slot).unwrap().edit_rev,
            final_rev
        );
    }
}

#[test]
fn visible_set_is_rendered_with_one_engine_call_per_level_per_rev() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    let exp_path = param_path!("tone.exposure").clone();
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    let centre = [stage.width * 0.5, stage.height * 0.5];

    let calls0 = crate::test_seam::visible_tile_batches_rendered();
    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                1.2,
                StagePt::of_array(centre),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 initial", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_l0 = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(vis_l0.len() >= 2, "level 0 covers multiple tiles");
    assert_eq!(
        crate::test_seam::visible_tile_batches_rendered() - calls0,
        1,
        "level 0 visible set ({} tiles) must render in exactly 1 engine call",
        vis_l0.len()
    );

    let calls1 = crate::test_seam::visible_tile_batches_rendered();
    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                z100,
                StagePt::of_array(centre),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 1 initial", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_l1 = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(vis_l1.len() >= 2, "level 1 covers multiple tiles");
    assert_eq!(
        crate::test_seam::visible_tile_batches_rendered() - calls1,
        1,
        "level 1 visible set ({} tiles) must render in exactly 1 engine call",
        vis_l1.len()
    );

    let calls2 = crate::test_seam::visible_tile_batches_rendered();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 0.75, Progress::GestureStep));
    let rev2 = rt.state.session.doc.drawn_version();
    settle(&mut rt, "interactive edit", |_| {
        crate::test_seam::tiles_applied()
            .iter()
            .any(|&(rev, _, q, _)| rev == rev2 && q == Quality::Interactive)
    });
    assert_eq!(
        crate::test_seam::visible_tile_batches_rendered() - calls2,
        1,
        "interactive edit visible set must render in exactly 1 engine call"
    );
    settle(&mut rt, "gesture-end fallback", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let expected3 = if rt.state.session.rendered.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS {
        2
    } else {
        1
    };
    let calls3 = crate::test_seam::visible_tile_batches_rendered();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 1.5, Progress::Completed));
    settle(&mut rt, "final edit", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        crate::test_seam::visible_tile_batches_rendered() - calls3,
        expected3,
        "final edit visible set must render in exactly 1 engine call per level"
    );
    assert!(
        crate::test_seam::tile_batches_rendered()
            >= crate::test_seam::visible_tile_batches_rendered()
    );
}

#[test]
fn fit_layer_and_tiles_stay_consistent() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    let exp_path = param_path!("tone.exposure").clone();
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let old_rev = rt.state.session.doc.drawn_version();
    assert_eq!(rt.state.session.shown.fit.drawn(), old_rev);
    let old_fit_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    let fake_gen = rt.state.preview_asks.supersede().0;
    let frame_px = rt.state.session.shown.base_frame_px;
    let crop_v = rt.state.session.shown.fit.crop_view();
    rt.update(|s, _| {
        s.session.shown.render_in_flight = Some(fake_gen);
        s.session.jobs.rendered.request(move || {
            Ok(PreviewOut {
                generation: fake_gen,
                quality: Quality::Final,
                frame_px,
                crop_view: crop_v,
                edit_rev: crate::document::DrawnVersion::next(),
                rec: None,
                session_id: crate::session::SessionId::default(),
                binned: false,
                fit_long_edge: 0,
                elapsed_ms: 0,
                stack_ms: 0,
                image: gpu_image(8, 4, &[255u8, 0, 255, 255].repeat(32)),

                readbacks: crate::readback::Readbacks::default(),
            })
        });
    });
    settle(&mut rt, "ahead-of-tiles fit drained", |s| {
        !s.session.jobs.rendered.is_pending()
    });
    assert_eq!(
        rt.state.session.shown.fit.drawn(),
        old_rev,
        "fit layer must never advance to a newer rev than the tiles above it"
    );
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        old_fit_pixels,
        "fit pixels must stay unchanged while tiles are still at old_rev"
    );

    rt.update(|s, _| set_param(s, exp_id, &exp_path, 2.0, Progress::Completed));
    let new_rev = rt.state.session.doc.drawn_version();
    settle_checking(
        &mut rt,
        "zoomed final edit + background fit sync",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| {
            assert_photo_visible_this_frame(rt, &format!("fit consistency frame {step}"));
            if let Some(tile_rev) = rt.state.displayed_edited_tile_rev() {
                assert!(
                    rt.state.session.shown.fit.drawn() <= tile_rev,
                    "frame {step}: fit_preview_rev ({:?}) exceeded displayed tile rev ({tile_rev:?})",
                    rt.state.session.shown.fit.drawn()
                );
            }
        },
    );
    assert_eq!(
        rt.state.session.shown.fit.drawn(),
        new_rev,
        "after zoomed Final edit settles, fit layer catches up to match tiles"
    );
    assert_eq!(rt.state.displayed_edited_tile_rev(), Some(new_rev));
    assert!(
        rt.state
            .session
            .rendered
            .tiles
            .iter()
            .filter(|(slot, _)| slot.namespace == tiles::TileNamespace::Edited)
            .all(|(_, tile)| tile.edit_rev == new_rev),
        "older-rev Edited tiles are purged once new rev commits"
    );
}

#[test]
fn fit_hold_shows_prerendered_original_on_same_frame_as_pill() {
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            3.0,
            Progress::Completed,
        );
    });
    settle(&mut rt, "edited photo + background original fit", idle);
    rt.frame(1.0 / 60.0);

    assert!(
        rt.state.session.original.fit().is_some(),
        "original fit must be pre-rendered right after opening a photo"
    );
    let orig_gen_before = rt.state.session.original.generation();
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    rt.frame(1.0);
    rt.pointer_down(px, py);
    let mut activated_frame = None;
    for step in 0..30 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("fit hold step {step}"));
        if rt.state.session.original.holding() {
            activated_frame = Some(step);
            assert!(
                rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some(),
                "Original pill appears on the activation frame"
            );
            assert!(
                rt.find(crate::stage::keys::ORIGINAL_BADGE_LOADING)
                    .is_none(),
                "Original pill must NOT be in loading state when pre-rendered fit is ready"
            );
            assert_eq!(
                rt.state.session.original.generation(),
                orig_gen_before,
                "holding at fit uses the pre-rendered cache with zero new render"
            );
            assert!(rt.state.session.original.in_flight().is_none());
            break;
        }
    }
    assert!(
        activated_frame.is_some(),
        "hold threshold must fire within 30 frames (500ms)"
    );

    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
}

#[test]
fn zoomed_original_renders_once_the_press_has_stayed_still_and_is_ready_by_hold_threshold() {
    let mut rt = big_opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            3.0,
            Progress::Completed,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle_idle_and(&mut rt, "100% edited tiles", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let jobs_before = crate::test_seam::tile_batches_submitted();
    let vis_calls_before = crate::test_seam::visible_tile_batches_rendered();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.original.holding(),
        "Original is not displayed yet at 16 ms after press-down"
    );
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs_before,
        "press-down alone renders nothing: it may be a tap or the start of a pan"
    );
    for _ in 0..frames_until_a_still_press_renders_the_original() {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.session.original.holding());
    assert_eq!(
        crate::test_seam::tile_batches_submitted() - jobs_before,
        1,
        "a press that stayed still queues 1 batched speculative Original ROI job"
    );

    let mut ready_on_threshold_frame = false;
    for step in 1..30 {
        std::thread::sleep(std::time::Duration::from_millis(16));
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("zoomed speculative hold step {step}"));
        if rt.state.session.original.holding() {
            assert!(
                rt.state.visible_tiles_fresh(tiles::TileNamespace::Original),
                "speculative Original visible tiles must already be ready on the hold-threshold frame"
            );
            assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some());
            assert!(
                rt.find(crate::stage::keys::ORIGINAL_BADGE_LOADING)
                    .is_none(),
                "pill must be in ready state (not loading) when speculative tiles landed in time"
            );
            assert_eq!(
                crate::test_seam::visible_tile_batches_rendered() - vis_calls_before,
                1,
                "zoomed Original visible set renders in 1 batched engine call"
            );
            ready_on_threshold_frame = true;
            break;
        }
    }
    assert!(
        ready_on_threshold_frame,
        "hold threshold must fire with speculative Original ready"
    );

    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());

    let held = rt.state.engine.get().unwrap().hold_renders();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..22 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.session.original.holding());
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Original),
        "Original tiles are still waiting for the held render turn"
    );
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some());
    assert!(
        rt.find(crate::stage::keys::ORIGINAL_BADGE_LOADING)
            .is_some(),
        "pill shows subtle loading state while Original tiles are still rendering"
    );

    drop(held);
    settle_checking(
        &mut rt,
        "blocked zoomed Original lands",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original),
        |rt, f| assert_photo_visible_this_frame(rt, &format!("blocked original settle {f}")),
    );
    rt.frame(1.0 / 60.0);
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some());
    assert!(
        rt.find(crate::stage::keys::ORIGINAL_BADGE_LOADING)
            .is_none(),
        "loading state clears on the frame Original tiles swap in"
    );
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
}

#[test]
fn pan_and_pinch_cancel_speculative_original_without_showing_original() {
    use rune::TouchPhase;

    let mut rt = big_opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            2.5,
            Progress::Completed,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle_idle_and(&mut rt, "100% tiles", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let jobs_before_pan = crate::test_seam::tile_batches_submitted();
    let pan_before = rt.state.zoom().pan;
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..frames_until_a_still_press_renders_the_original() {
        rt.frame(1.0 / 60.0);
    }
    assert!(crate::test_seam::tile_batches_submitted() > jobs_before_pan);
    assert!(!rt.state.session.original.holding());
    rt.pointer_move(px + 50.0, py + 20.0);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.session.original.holding(),
            "panning must never activate Original"
        );
        assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    }
    rt.pointer_up(px + 50.0, py + 20.0);
    settle_idle_and(&mut rt, "pan settled", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!((rt.state.zoom().pan.x - pan_before.x).abs() > 10.0);
    assert!(
        !rt.state
            .session
            .rendered
            .tiles
            .iter()
            .any(|(slot, _)| slot.namespace == tiles::TileNamespace::Original),
        "speculative Original tiles cleared when gesture turned into a pan"
    );

    let jobs_before_pinch = crate::test_seam::tile_batches_submitted();
    let zoom_before_pinch = rt.state.zoom().zoom;
    rt.frame(1.0);
    rt.touch(10, TouchPhase::Started, px - 30.0, py, 10.0);
    for _ in 0..frames_until_a_still_press_renders_the_original() {
        rt.frame(1.0 / 60.0);
    }
    assert!(crate::test_seam::tile_batches_submitted() > jobs_before_pinch);
    assert!(!rt.state.session.original.holding());
    rt.touch(11, TouchPhase::Started, px + 30.0, py, 10.02);
    rt.touch(10, TouchPhase::Moved, px - 60.0, py, 10.04);
    rt.touch(11, TouchPhase::Moved, px + 60.0, py, 10.05);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.session.original.holding(),
            "pinching must never activate Original"
        );
        assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    }
    rt.touch(11, TouchPhase::Ended, px + 60.0, py, 10.5);
    rt.touch(10, TouchPhase::Ended, px - 60.0, py, 10.52);
    settle_idle_and(&mut rt, "pinch settled", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.state.zoom().zoom > zoom_before_pinch,
        "pinch zoomed in cleanly"
    );
    assert!(
        !rt.state
            .session
            .rendered
            .tiles
            .iter()
            .any(|(slot, _)| slot.namespace == tiles::TileNamespace::Original),
        "speculative Original tiles cleared when gesture turned into a pinch"
    );
}

fn synthetic_dng_with_preview(w: u32, h: u32, orientation: u16, embed_preview: bool) -> Vec<u8> {
    let short = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
    let long = |v: u32| v.to_le_bytes().to_vec();
    let mut raw_pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / w.max(1) as f32;
            let v = 0.15 + 0.55 * fx * (0.7 + 0.3 * fy);
            raw_pixels.push(64 + (v * (65535.0 - 64.0)).round() as u16);
        }
    }
    let preview: Option<(u32, u32, Vec<u8>)> = embed_preview.then(|| {
        let pw = (w / 4).max(64);
        let ph = (h / 4).max(64);
        let img = image::RgbImage::from_fn(pw, ph, |x, y| {
            let fx = x as f32 / pw as f32;
            let fy = y as f32 / ph as f32;
            let v = ((0.15 + 0.55 * fx * (0.7 + 0.3 * fy)).powf(1.0 / 2.2) * 255.0) as u8;
            image::Rgb([v, v, v])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&img)
            .unwrap();
        (pw, ph, jpeg)
    });

    let mut root_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (254, 4, 1, long(0)),
        (256, 4, 1, long(w)),
        (257, 4, 1, long(h)),
        (258, 3, 1, short(&[16])),
        (259, 3, 1, short(&[1])),
        (262, 3, 1, short(&[32803])),
        (273, 4, 1, long(0)),
        (274, 3, 1, short(&[orientation])),
        (277, 3, 1, short(&[1])),
        (278, 4, 1, long(h)),
        (279, 4, 1, long(w * h * 2)),
        (284, 3, 1, short(&[1])),
        (33421, 3, 2, short(&[2, 2])),
        (33422, 1, 4, vec![0, 1, 1, 2]),
        (50706, 1, 4, vec![1, 4, 0, 0]),
        (50714, 3, 1, short(&[64])),
        (50717, 4, 1, long(65535)),
    ];
    if preview.is_some() {
        root_tags.push((330, 4, 1, long(0)));
    }
    root_tags.sort_by_key(|t| t.0);
    let root_ifd_len = 2 + root_tags.len() * 12 + 4;
    let root_extra_at = 8 + root_ifd_len;
    let root_extra_len: usize = root_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
    let raw_data_at = root_extra_at + root_extra_len;
    let after_raw = raw_data_at + raw_pixels.len() * 2;
    root_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(raw_data_at as u32);
    if preview.is_some() {
        root_tags.iter_mut().find(|t| t.0 == 330).unwrap().3 = long(after_raw as u32);
    }

    let write_ifd = |out: &mut Vec<u8>, tags: Vec<(u16, u16, u32, Vec<u8>)>, extra_base: usize| {
        let mut extra = Vec::new();
        out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, ty, count, mut val) in tags {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if val.len() > 4 {
                out.extend_from_slice(&((extra_base + extra.len()) as u32).to_le_bytes());
                extra.append(&mut val);
            } else {
                val.resize(4, 0);
                out.extend_from_slice(&val);
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.append(&mut extra);
    };

    let mut out = Vec::with_capacity(after_raw + preview.as_ref().map_or(0, |p| p.2.len() + 256));
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    write_ifd(&mut out, root_tags, root_extra_at);
    for p in raw_pixels {
        out.extend_from_slice(&p.to_le_bytes());
    }
    if let Some((pw, ph, jpeg)) = preview {
        let mut sub_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
            (254, 4, 1, long(1)),
            (256, 4, 1, long(pw)),
            (257, 4, 1, long(ph)),
            (258, 3, 3, short(&[8, 8, 8])),
            (259, 3, 1, short(&[7])),
            (262, 3, 1, short(&[6])),
            (273, 4, 1, long(0)),
            (277, 3, 1, short(&[3])),
            (278, 4, 1, long(ph)),
            (279, 4, 1, long(jpeg.len() as u32)),
            (284, 3, 1, short(&[1])),
        ];
        sub_tags.sort_by_key(|t| t.0);
        let sub_ifd_len = 2 + sub_tags.len() * 12 + 4;
        let sub_extra_at = after_raw + sub_ifd_len;
        let sub_extra_len: usize = sub_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
        let jpeg_at = sub_extra_at + sub_extra_len;
        sub_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(jpeg_at as u32);
        write_ifd(&mut out, sub_tags, sub_extra_at);
        out.extend_from_slice(&jpeg);
    }
    out
}

#[test]
fn slow_fit_edit_renders_quick_low_res_then_final_in_order() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    let eng = rt.state.engine.cloned().unwrap();
    let proxy_builds_before = eng.debug_stats().proxy_builds;

    rt.update(|s, _| {
        s.session.rendered.last_fit_final_ms = PROGRESSIVE_THRESHOLD_MS + 120;
        crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::FitApplied { .. }));
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.6,
            Progress::Completed,
        );
    });
    let expected_gen = rt.state.preview_asks.current().0;

    let mut saw_quick_on_screen = false;
    settle_checking(&mut rt, "quick then final", idle, |rt, frame| {
        assert_photo_visible_this_frame(rt, &format!("slow fit edit frame {frame}"));
        if preview_long_edge(&rt.state) == QUICK_LONG_EDGE as u32 {
            saw_quick_on_screen = true;
        }
    });
    assert!(
        saw_quick_on_screen,
        "400 px quick frame must be shown before Final"
    );
    assert_eq!(
        crate::test_seam::fits_applied(),
        vec![
            (expected_gen, Quality::Quick, QUICK_LONG_EDGE as u32),
            (expected_gen, Quality::Final, fit_long_edge(&rt.state)),
        ],
        "slow fit edit must apply Quick (~400 px) then the Final that fits the stage in order"
    );
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));
    assert_eq!(
        eng.debug_stats().proxy_builds,
        proxy_builds_before,
        "quick + final must both reuse the existing proxy"
    );
}

#[test]
fn crop_nudge_during_an_in_flight_final_keeps_the_final() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let gid = rt.state.open_committed_tool().expect("geometry selected");
    let path = param_path!("crop.rect").clone();
    rt.update(|s, _| {
        set_param_value(
            s,
            gid,
            param_path!("crop.aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            gid,
            &path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0))),
            Progress::Completed,
        )
    });
    settle(&mut rt, "crop set", idle);
    assert!(
        !rt.state.zoom().is_zoomed(),
        "A Free full-frame box keeps the crop view at fit, where previews render whole frames; the nudge below keeps the full width, so the box stays framed at fit"
    );

    let mut final_gen = 0;
    rt.update(|s, _| {
        s.preview_asks.forget_the_ask();
        crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::FitApplied { .. }));
        s.render(Quality::Final);
        final_gen = s.preview_asks.current().0;
        set_param_value(
            s,
            gid,
            &path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.01), Pt::new(1.0, 1.0))),
            Progress::GestureStep,
        );
        assert_eq!(
            s.preview_asks.current().0,
            final_gen,
            "a preview-neutral nudge must not supersede the in-flight Final"
        );
    });
    settle(&mut rt, "final after crop nudge", idle);
    assert!(
        crate::test_seam::fits_applied()
            .iter()
            .any(|&(generation, quality, _)| {
                generation == final_gen && quality == Quality::Final
            }),
        "in-flight Final was cancelled instead of landing: {:?}",
        crate::test_seam::fits_applied()
    );
    assert_eq!(
        rt.state.session.shown.fit.drawn(),
        rt.state.session.doc.drawn_version(),
        "a deduped nudge must leave the fit layer marked current"
    );
}

#[test]
fn a_final_that_finished_but_has_not_landed_yet_is_not_rendered_again() {
    let mut rt = big_opened();
    rt.update(|s, _| {
        s.preview_asks.forget_the_ask();
        s.render(Quality::Final);
        let asked = s.preview_asks.current();
        let asked_at = std::time::Instant::now();
        while s.session.jobs.rendered.is_pending() {
            assert!(asked_at.elapsed() < std::time::Duration::from_secs(30));
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert!(
            s.session.jobs.rendered.in_flight(),
            "its answer waits for the next poll"
        );
        s.render(Quality::Final);
        assert_eq!(s.preview_asks.current(), asked);
    });
}

#[test]
fn fast_photo_skips_quick_low_res_pass_at_fit_and_zoom() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");

    rt.update(|s, _| {
        s.session.rendered.last_fit_final_ms = 20;
        crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::FitApplied { .. }));
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.1,
            Progress::Completed,
        );
    });
    let expected_gen = rt.state.preview_asks.current().0;
    settle(&mut rt, "fast fit edit", idle);
    assert_eq!(
        crate::test_seam::fits_applied(),
        vec![(expected_gen, Quality::Final, fit_long_edge(&rt.state))],
        "fast fit photo must skip the 400 px quick pass"
    );

    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z100, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.update(|s, _| {
        s.session.rendered.last_zoom_final_ms = 20;
        crate::test_seam::forget(|seen| {
            matches!(seen, crate::test_seam::Seen::TilesApplied { .. })
        });
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.8,
            Progress::Completed,
        );
    });
    settle(&mut rt, "fast zoomed edit", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        !crate::test_seam::tiles_applied()
            .iter()
            .any(|&(_, _, _, coarse)| coarse),
        "fast zoomed photo must skip the coarser-level quick pass: {:?}",
        crate::test_seam::tiles_applied()
    );
}

#[test]
fn late_quick_low_res_never_overwrites_final_at_fit_or_zoom() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");

    rt.update(|s, _| {
        s.session.rendered.last_fit_final_ms = 15;
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            0.9,
            Progress::Completed,
        );
    });
    settle(&mut rt, "final landed", idle);
    let current_gen = rt.state.preview_asks.current().0;
    let final_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));

    for stale_gen in [current_gen, current_gen.saturating_sub(1)] {
        rt.update(|s, _| {
            let rev = s.session.doc.drawn_version();
            s.session.jobs.rendered.request(move || {
                Ok(PreviewOut {
                    generation: stale_gen,
                    quality: Quality::Quick,
                    frame_px: ImageSize::new(1800, 900),
                    crop_view: None,
                    edit_rev: rev,
                    rec: None,
                    session_id: crate::session::SessionId::default(),
                    binned: false,
                    fit_long_edge: 0,
                    elapsed_ms: 5,
                    stack_ms: 5,
                    image: gpu_image(400, 200, &[255u8, 0, 0, 255].repeat(400 * 200)),

                    readbacks: crate::readback::Readbacks::default(),
                })
            });
        });
        settle(&mut rt, "late quick drained", |s| {
            !s.session.jobs.rendered.is_pending()
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            preview_long_edge(&rt.state),
            fit_long_edge(&rt.state),
            "late Quick (gen={stale_gen}) must not replace Final (gen={current_gen})"
        );
        assert_eq!(
            rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
            final_pixels
        );
    }

    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z100, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed level 1", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let pyramid = tiles::Pyramid::new(rt.state.session.shown.base_frame_px);
    let visible_uv = rt.state.zoom().visible_uv(aspect);
    let target_lvl = pyramid.target_level(rt.state.zoom().displayed_width_px(aspect));
    assert!(target_lvl >= 1);
    assert_eq!(
        rt.state
            .best_uniform_edited_level(&pyramid, visible_uv, target_lvl),
        Some((target_lvl, rt.state.session.doc.drawn_version())),
        "target level stays displayed over any coarser level of the same rev"
    );
}

#[test]
fn slow_zoomed_edit_renders_coarser_level_then_target_level_atomically() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z100, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let pyramid = tiles::Pyramid::new(rt.state.session.shown.base_frame_px);
    let target_lvl = pyramid.target_level(rt.state.zoom().displayed_width_px(aspect));
    assert!(
        target_lvl >= 1,
        "must be above level 0 to have a coarser level"
    );

    rt.update(|s, _| {
        s.session.rendered.last_zoom_final_ms = PROGRESSIVE_THRESHOLD_MS + 150;
        crate::test_seam::forget(|seen| {
            matches!(seen, crate::test_seam::Seen::TilesApplied { .. })
        });
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.4,
            Progress::Completed,
        );
    });
    let edit_rev_final = rt.state.session.doc.drawn_version();
    settle_checking(
        &mut rt,
        "slow zoomed final edit",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("slow zoomed final frame {frame}"));
        },
    );
    let visible_commits: Vec<(crate::document::DrawnVersion, u8, Quality, bool)> =
        crate::test_seam::tiles_applied()
            .iter()
            .copied()
            .filter(|&(rev, _, _, _)| rev == edit_rev_final)
            .collect();
    assert!(
        visible_commits.len() >= 2,
        "expected coarse pass then target pass: {visible_commits:?}"
    );
    assert_eq!(
        visible_commits[0],
        (edit_rev_final, target_lvl - 1, Quality::Quick, true),
        "first atomic swap must be the next-coarser pyramid level"
    );
    assert_eq!(
        visible_commits[1],
        (edit_rev_final, target_lvl, Quality::Final, false),
        "second atomic swap must be the target pyramid level"
    );

    rt.update(|s, _| {
        s.session.rendered.drag_detail = Default::default();
        s.session.rendered.last_zoom_final_ms = PROGRESSIVE_THRESHOLD_MS + 150;
        crate::test_seam::forget(|seen| {
            matches!(seen, crate::test_seam::Seen::TilesApplied { .. })
        });
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            2.1,
            Progress::GestureStep,
        );
    });
    let edit_rev_inter = rt.state.session.doc.drawn_version();
    settle_checking(
        &mut rt,
        "slow zoomed interactive edit",
        |_| {
            crate::test_seam::tiles_applied()
                .iter()
                .any(|&(rev, ..)| rev == edit_rev_inter)
        },
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("slow zoomed inter frame {frame}"));
        },
    );
    let inter_commits: Vec<(crate::document::DrawnVersion, u8, Quality, bool)> =
        crate::test_seam::tiles_applied()
            .iter()
            .copied()
            .filter(|&(rev, _, _, _)| rev == edit_rev_inter)
            .collect();
    assert_eq!(
        inter_commits[0],
        (edit_rev_inter, target_lvl, Quality::Interactive, false),
        "a zoomed drag renders its tiles at the drag level"
    );
}

const PREVIEW_THREAD_PATIENCE: std::time::Duration = std::time::Duration::from_secs(30);

fn signal_when_reached(at: crate::test_seam::At) -> Mutex<std::sync::mpsc::Receiver<()>> {
    let (reached, signal) = std::sync::mpsc::channel();
    crate::test_seam::on(at, move || {
        let _ = reached.send(());
    });
    Mutex::new(signal)
}

fn hold_the_full_decode_until_the_preview_finishes() {
    let finished = signal_when_reached(crate::test_seam::At::EmbeddedPreviewFinished);
    crate::test_seam::on(crate::test_seam::At::FullOpenDecodeStarting, move || {
        finished
            .lock()
            .unwrap()
            .recv_timeout(PREVIEW_THREAD_PATIENCE)
            .expect("the preview finishes beside the decode");
    });
}

struct NothingSaved;

impl EditStore for NothingSaved {
    fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

fn open_a_raw_with_a_preview_into(slot: &crate::open::EmbeddedSlot) {
    let eng = make_engine(prism_core::testing::gpu()).expect("GPU").engine;
    let wake = crate::jobs::AppWake::default();
    let session = crate::session::Session::none(&wake);
    crate::open::open_photo_with(
        &eng,
        &crate::open::OpenRun::new(session.life(), &Arc::default(), slot, &wake),
        &NothingSaved,
        &crate::open::DEFAULT_RAW_TOOLS,
        None,
        crate::release::EarlierReleases::default(),
        rune::FileHandle::from_bytes("a.dng", synthetic_dng_with_preview(640, 480, 1, true)),
    )
    .expect("open");
}

fn wait_for(signal: &Mutex<std::sync::mpsc::Receiver<()>>, what: &str) {
    signal
        .lock()
        .unwrap()
        .recv_timeout(PREVIEW_THREAD_PATIENCE)
        .expect(what);
}

fn open_the_raw_with_a_preview() -> Runtime<State> {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let bytes = synthetic_dng_with_preview(3600, 2400, 6, true);
    open_via(&mut rt, "portrait.dng", bytes);
    settle(&mut rt, "the open", |s| {
        s.session.shown.open_stage == OpenStage::Full && idle(s)
    });
    rt
}

#[test]
fn an_embedded_preview_that_outlasts_the_decode_is_shown_until_the_first_render() {
    let finished = signal_when_reached(crate::test_seam::At::EmbeddedPreviewFinished);
    let (rendered, first_render) = std::sync::mpsc::channel();
    let first_render = Mutex::new(first_render);
    crate::test_seam::on(crate::test_seam::At::EmbeddedPreviewStarted, move || {
        wait_for(&first_render, "the decode does not wait for the preview");
    });
    let before_the_first_render_lands = Mutex::new(Some(rendered));
    crate::test_seam::on(crate::test_seam::At::PreviewRendered, move || {
        if let Some(rendered) = before_the_first_render_lands.lock().unwrap().take() {
            rendered.send(()).expect("the preview thread is waiting");
            wait_for(&finished, "the preview finishes");
        }
    });
    open_the_raw_with_a_preview();
    assert_eq!(
        crate::test_seam::open_stages(),
        [OpenStage::Embedded, OpenStage::Binned, OpenStage::Full]
    );
}

#[test]
fn an_embedded_preview_never_replaces_a_render_of_the_photo() {
    let finished = signal_when_reached(crate::test_seam::At::EmbeddedPreviewFinished);
    let (release, held) = std::sync::mpsc::channel();
    let held = Mutex::new(held);
    crate::test_seam::on(crate::test_seam::At::EmbeddedPreviewStarted, move || {
        wait_for(&held, "the photo opens without its preview");
    });
    let mut rt = open_the_raw_with_a_preview();
    release.send(()).expect("the preview thread is waiting");
    wait_for(&finished, "the preview finishes");
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.session.shown.open_stage, OpenStage::Full);
    assert_eq!(
        crate::test_seam::open_stages(),
        [OpenStage::Binned, OpenStage::Full]
    );
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::EmbeddedPreviewDecoded),
        0,
        "nobody waits for it once the photo's own render landed"
    );
}

#[test]
fn an_embedded_preview_decoded_before_the_full_photo_is_published() {
    hold_the_full_decode_until_the_preview_finishes();
    let slot = crate::open::EmbeddedSlot::default();
    open_a_raw_with_a_preview_into(&slot);
    assert!(slot.take().is_some());
    assert!(slot.take().is_none(), "a preview is taken once");
}

#[test]
fn three_stage_open_order_no_black_frames_and_clean_status() {
    hold_the_full_decode_until_the_preview_finishes();
    let bytes = synthetic_dng_with_preview(3600, 2400, 6, true);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "portrait.dng", bytes);

    let mut ever_visible = false;
    settle_checking(
        &mut rt,
        "3-stage open",
        |s| s.session.shown.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            assert!(
                rt.find("status").is_none(),
                "no status bar and no spurious toasts during normal 3-stage open"
            );
            assert!(rt.state.toasts.shown().is_none());
            if rt.state.has_preview {
                ever_visible = true;
            }
            if ever_visible {
                assert_photo_visible_this_frame(rt, &format!("3-stage open frame {frame}"));
                let (pw, ph) = rt.state.preview.size();
                assert!(
                    ph > pw,
                    "frame {frame} ({:?}): orientation 6 must be portrait, got {pw}x{ph}",
                    rt.state.session.shown.open_stage
                );
            }
        },
    );
    assert!(ever_visible);
    assert_eq!(
        crate::test_seam::open_stages(),
        vec![OpenStage::Embedded, OpenStage::Binned, OpenStage::Full],
        "open must progress Embedded -> Binned -> Full in order"
    );
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(2400, 3600));
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));
}

const COMPRESSION_TAG: u16 = 259;
const COMPRESSION_NO_DECODER_KNOWS: u16 = 65_000;
const FIRST_IFD_AT: usize = 8;
const IFD_ENTRY_BYTES: usize = 12;

fn raw_with_a_preview_that_cannot_be_developed(w: u32, h: u32) -> Vec<u8> {
    let mut dng = synthetic_dng_with_preview(w, h, 1, true);
    let entries = u16::from_le_bytes([dng[FIRST_IFD_AT], dng[FIRST_IFD_AT + 1]]) as usize;
    let compression = (0..entries)
        .map(|i| FIRST_IFD_AT + 2 + i * IFD_ENTRY_BYTES)
        .find(|at| dng[*at..at + 2] == COMPRESSION_TAG.to_le_bytes())
        .expect("a compression tag");
    dng[compression + 8..compression + 10]
        .copy_from_slice(&COMPRESSION_NO_DECODER_KNOWS.to_le_bytes());
    dng
}

fn picture_on_stage_size(s: &State) -> Option<(u32, u32)> {
    s.picture_on_stage().map(|picture| picture.size())
}

fn failed_to_open(s: &State) -> bool {
    toast_text(s).starts_with("Could not open") && idle(s)
}

#[test]
fn the_early_picture_of_a_failed_open_leaves_the_stage_with_it() {
    hold_the_full_decode_until_the_preview_finishes();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let unreadable = raw_with_a_preview_that_cannot_be_developed(3600, 2400);
    open_via(&mut rt, "damaged.dng", unreadable);
    settle(&mut rt, "the failed open", failed_to_open);
    assert_eq!(picture_on_stage_size(&rt.state), None);
    assert!(rt.find(crate::stage::keys::PREVIEW_FIT).is_none());
    assert!(texts(&rt).iter().any(|t| t == "No photo yet"));

    open_via(
        &mut rt,
        "portrait.dng",
        synthetic_dng_with_preview(3600, 2400, 6, true),
    );
    settle_checking(
        &mut rt,
        "the next open",
        |s| s.session.shown.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            if let Some((w, h)) = picture_on_stage_size(&rt.state) {
                assert!(h > w, "frame {frame} shows the failed photo: {w}x{h}");
            }
        },
    );
    assert_eq!(
        crate::test_seam::open_stages(),
        [OpenStage::Embedded, OpenStage::Binned, OpenStage::Full],
        "the next photo shows its own preview"
    );
}

const PAST_THE_FADE_OF_A_PHOTO_THAT_LANDS_AS_THE_LOADER_STEPS: f64 = 1.0;
const ONE_FRAME: f64 = 1.0 / 60.0;
const HALF_OF_JUST_SHORT_OF_A_LOADER_STEP: f64 = (0.3 - ONE_FRAME * 1.5) / 2.0;

#[test]
fn a_failed_open_never_puts_its_picture_over_the_open_photo() {
    let (preview_finished, finished) = std::sync::mpsc::channel::<()>();
    let finished = Mutex::new(finished);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    crate::test_seam::on(crate::test_seam::At::PreviewRendered, move || {
        let _ = finished
            .lock()
            .unwrap()
            .recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    open_via(&mut rt, "kept.png", photo_png());
    settle(&mut rt, "the photo lands", |s| {
        s.session.doc.rec().is_some()
    });
    assert!(!rt.state.has_preview, "its first render is still running");
    let kept = rt.state.session.id();

    hold_the_full_decode_until_the_preview_finishes();
    let unreadable = raw_with_a_preview_that_cannot_be_developed(3600, 2400);
    open_via(&mut rt, "damaged.dng", unreadable);
    settle(&mut rt, "the failed open", |s| {
        toast_text(s).starts_with("Could not open")
    });
    assert_eq!(rt.state.session.id(), kept);
    assert_eq!(rt.state.session.shown.open_stage, OpenStage::None);
    assert_eq!(picture_on_stage_size(&rt.state), None);

    drop(preview_finished);
    settle(&mut rt, "the kept photo is back", |s| {
        s.has_preview && idle(s)
    });
    rt.frame(PAST_THE_FADE_OF_A_PHOTO_THAT_LANDS_AS_THE_LOADER_STEPS);
    assert_photo_visible_this_frame(&rt, "the kept photo");
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
}

#[test]
fn a_failed_open_over_a_shown_photo_leaves_its_picture_as_it_was() {
    let mut rt = opened();
    let shown = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    hold_the_full_decode_until_the_preview_finishes();
    let unreadable = raw_with_a_preview_that_cannot_be_developed(3600, 2400);
    open_via(&mut rt, "damaged.dng", unreadable);
    settle_checking(&mut rt, "the failed open", failed_to_open, |rt, frame| {
        assert_photo_visible_this_frame(rt, &format!("frame {frame}"));
        assert_eq!(picture_on_stage_size(&rt.state), Some((320, 200)));
    });
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        shown
    );
}

#[test]
fn an_open_that_replaces_another_shows_its_own_early_picture() {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    crate::test_seam::on(crate::test_seam::At::FullOpenDecodeStarting, move || {
        let _ = held.lock().unwrap().recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(
        &mut rt,
        "landscape.dng",
        synthetic_dng_with_preview(3600, 2400, 1, true),
    );
    settle(&mut rt, "the first early picture", |s| {
        picture_on_stage_size(s).is_some_and(|(w, h)| w > h)
    });
    assert!(rt.find(crate::stage::keys::PREVIEW_FIT).is_some());

    open_via(
        &mut rt,
        "portrait.dng",
        synthetic_dng_with_preview(3600, 2400, 6, true),
    );
    assert_eq!(
        picture_on_stage_size(&rt.state),
        None,
        "the replaced photo is gone at once"
    );
    settle(&mut rt, "the second early picture", |s| {
        picture_on_stage_size(s).is_some_and(|(w, h)| h > w)
    });
    assert!(rt.state.open_in_flight());
    drop(release);
    settle(&mut rt, "the second open", |s| {
        s.session.shown.open_stage == OpenStage::Full && idle(s)
    });
    assert_eq!(rt.state.session.photo.name, "portrait.dng");
}

#[test]
fn quick_opens_hold_only_the_newest_file_beside_the_one_being_decoded() {
    const DECODED_AND_NEWEST: usize = 2;
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    crate::test_seam::on(crate::test_seam::At::FullOpenDecodeStarting, move || {
        let _ = held.lock().unwrap().recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    for n in 0..6 {
        open_via(
            &mut rt,
            &format!("{n}.dng"),
            synthetic_dng_with_preview(640 + 2 * n, 480, 1, true),
        );
        settle(&mut rt, "its early picture", |s| {
            picture_on_stage_size(s).is_some()
        });
        settle(
            &mut rt,
            "the opens it replaced let go of their files",
            |_| crate::test_seam::files_in_memory() <= DECODED_AND_NEWEST,
        );
    }
    drop(release);
    settle(&mut rt, "the last open", |s| {
        s.session.photo.name == "5.dng" && s.has_preview && idle(s)
    });
    assert_eq!(crate::test_seam::files_in_memory(), 0);
}

#[test]
fn a_superseded_open_does_not_decode_its_embedded_preview() {
    let (started, first_started) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let first_waits = Mutex::new(Some((started, held)));
    crate::test_seam::on(crate::test_seam::At::EmbeddedPreviewStarted, move || {
        let Some((started, held)) = first_waits.lock().unwrap().take() else {
            return;
        };
        started.send(()).expect("the test is waiting");
        let _ = held.recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    let finished = signal_when_reached(crate::test_seam::At::EmbeddedPreviewFinished);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let raw = |orientation| synthetic_dng_with_preview(3600, 2400, orientation, true);
    open_via(&mut rt, "replaced.dng", raw(1));
    wait_for(&Mutex::new(first_started), "the first preview thread runs");
    open_via(&mut rt, "portrait.dng", raw(6));
    drop(release);
    wait_for(&finished, "one preview thread ends");
    wait_for(&finished, "the other preview thread ends");
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::EmbeddedPreviewDecoded),
        1
    );
}

#[test]
fn a_file_that_cannot_be_a_raw_starts_no_preview_thread() {
    let _rt = opened();
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::ThreadSpawned("embedded preview")),
        0
    );
}

#[test]
fn the_early_picture_of_the_next_photo_waits_for_its_open_and_takes_over_without_a_blank() {
    let mut rt = opened();
    crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::OpenStage(_)));
    let left = rt.state.session.id();
    hold_the_full_decode_until_the_preview_finishes();
    open_via(
        &mut rt,
        "portrait.dng",
        synthetic_dng_with_preview(3600, 2400, 6, true),
    );
    settle_checking(
        &mut rt,
        "the next open",
        |s| s.session.shown.open_stage == OpenStage::Full && idle(s) && s.session.id() != left,
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("frame {frame}"));
            let (w, h) = picture_on_stage_size(&rt.state).expect("a picture on every frame");
            assert_eq!(
                h > w,
                rt.state.session.id() != left,
                "frame {frame}: the picture belongs to the photo the editor shows"
            );
        },
    );
    assert_eq!(
        crate::test_seam::open_stages(),
        [OpenStage::Embedded, OpenStage::Binned, OpenStage::Full]
    );
}

#[test]
fn a_large_photo_without_a_mosaic_opens_in_one_full_render() {
    const SIZE: [u32; 2] = [3600, 2400];
    let mut png = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_fn(SIZE[0], SIZE[1], |x, y| {
        image::Rgb([(x / 16) as u8, (y / 16) as u8, 90])
    })
    .write_to(&mut png, image::ImageFormat::Png)
    .unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "large.png", png.into_inner());
    settle(&mut rt, "the open", |s| {
        s.session.shown.open_stage == OpenStage::Full && idle(s)
    });
    let stages = crate::test_seam::open_stages();
    assert_eq!(stages.last(), Some(&OpenStage::Full));
    assert!(
        !stages.contains(&OpenStage::Binned),
        "nothing is rendered from a binned copy first: {stages:?}"
    );
    let eng = rt.state.engine.get().unwrap();
    assert_eq!(eng.debug_stats().source_bins, 0);
    assert_eq!(preview_long_edge(&rt.state), fit_long_edge(&rt.state));
}

#[test]
fn edits_made_during_stage_2_apply_and_survive_stage_3_swap() {
    let bytes = synthetic_dng_with_preview(3600, 2400, 1, true);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    crate::test_seam::hold(crate::test_seam::Hold::TheFullProxyUpgrade, true);
    open_via(&mut rt, "stage2_edit.dng", bytes);
    settle(&mut rt, "stage 2 landed", |s| {
        s.session.shown.open_stage == OpenStage::Binned
            && !s.session.jobs.rendered.is_pending()
            && s.session.shown.render_in_flight.is_none()
    });
    let mean_luma = |s: &State| -> f64 {
        s.preview
            .with_rgba(|_, _, b| {
                let sum: u64 = b
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
                    .sum();
                sum as f64 / (b.len() as f64 / 4.0 * 3.0)
            })
            .unwrap()
    };
    let stage2_unedited = mean_luma(&rt.state);

    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let id = s.open_committed_tool().unwrap();
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            2.0,
            Progress::Completed,
        );
    });
    settle(&mut rt, "stage 2 edit rendered", |s| {
        !s.session.jobs.rendered.is_pending() && s.session.shown.render_in_flight.is_none()
    });
    assert_eq!(rt.state.session.shown.open_stage, OpenStage::Binned);
    let stage2_edited = mean_luma(&rt.state);
    assert!(
        stage2_edited > stage2_unedited + 30.0,
        "edit during Stage 2 must apply immediately ({stage2_unedited:.1} -> {stage2_edited:.1})"
    );

    rt.update(|s, _| {
        crate::test_seam::hold(crate::test_seam::Hold::TheFullProxyUpgrade, false);
        s.schedule_full_proxy_upgrade();
    });
    settle_checking(
        &mut rt,
        "stage 3 swap with edit",
        |s| s.session.shown.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("stage 3 swap frame {frame}"));
        },
    );
    let stage3_edited = mean_luma(&rt.state);
    assert!(
        (stage3_edited - stage2_edited).abs() < 15.0 && stage3_edited > stage2_unedited + 30.0,
        "Stage-2 edit must survive Stage-3 swap: unedited={stage2_unedited:.1}, stage2={stage2_edited:.1}, stage3={stage3_edited:.1}"
    );
    let exp_id = rt.state.open_committed_tool().unwrap();
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(exp_id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("tone.exposure")),
        Some(2.0)
    );
}

#[test]
fn a_failed_upgrade_of_the_binned_preview_is_followed_by_a_full_render() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    crate::test_seam::hold(crate::test_seam::Hold::TheFullProxyUpgrade, true);
    open_via(
        &mut rt,
        "upgrade_fails.dng",
        synthetic_dng_with_preview(3600, 2400, 1, true),
    );
    settle(&mut rt, "the binned preview", |s| {
        s.session.shown.open_stage == OpenStage::Binned && !s.session.jobs.rendered.in_flight()
    });
    let eng = rt.state.engine.cloned().unwrap();
    eng.fail_next_run_with_a_gpu_error();
    rt.update(|s, _| {
        crate::test_seam::hold(crate::test_seam::Hold::TheFullProxyUpgrade, false);
        s.schedule_full_proxy_upgrade();
    });
    settle(&mut rt, "the photo at rest", idle);
    assert!(
        toast_text(&rt.state).starts_with("Render failed"),
        "the upgrade failed"
    );
    assert_eq!(rt.state.session.shown.open_stage, OpenStage::Full);
}

#[test]
fn raw_without_embedded_preview_and_saved_edits_both_skip_stage_1_cleanly() {
    let bytes_no_prev = synthetic_dng_with_preview(3600, 2400, 1, false);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "no_preview.dng", bytes_no_prev);
    let mut ever_visible = false;
    settle_checking(
        &mut rt,
        "open without embedded preview",
        |s| s.session.shown.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            if rt.state.has_preview {
                ever_visible = true;
            }
            if ever_visible {
                assert_photo_visible_this_frame(rt, &format!("no-preview frame {frame}"));
            }
        },
    );
    assert_eq!(
        crate::test_seam::open_stages(),
        vec![OpenStage::Binned, OpenStage::Full],
        "RAW without embedded preview must skip Stage 1 cleanly"
    );

    struct SavedStore(EditRecord);
    impl EditStore for SavedStore {
        fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
            Ok(Some(prism_core::edit::SavedRecord::current(self.0.clone())))
        }
        fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
            Ok(())
        }
    }
    let bytes_with_prev = synthetic_dng_with_preview(3600, 2400, 1, true);
    let hash = hash_bytes(&bytes_with_prev);
    let src_id = content_key(&bytes_with_prev);
    let eng = rt.state.engine.cloned().unwrap();
    let mut saved_rec = EditRecord::new(SourceRef {
        id: src_id,
        content_hash: hash,
    });
    let cfa = prism_core::io::Cfa::bayer("RGGB");
    let dm_def = eng.demosaic_tools(&cfa)[0].clone();
    let dm = saved_rec.instance(&dm_def);
    saved_rec.edit(eng.registry(), |rec| {
        rec.set_raw(Some(RawBlock {
            demosaic: dm,
            tools: Vec::new(),
        }))
    });
    let exp_def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.tone"))
        .unwrap()
        .clone();
    let exp_inst = saved_rec.instance(&exp_def);
    let exp_id = exp_inst.id();
    saved_rec.edit(eng.registry(), |rec| {
        rec.push(Place::Stack, StackEntry::Tool(exp_inst))
    });
    eng.set_param(
        Caller::Gesture,
        &mut saved_rec,
        exp_id,
        param_path!("tone.exposure"),
        ParamValue::Float(1.5),
    )
    .unwrap();

    rt.update(|s, _| {
        crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::OpenStage(_)));
        s.open_photo(
            FileHandle::from_bytes("saved_edits.dng", bytes_with_prev),
            crate::Persistence::kept_by(Arc::new(SavedStore(saved_rec))),
        );
    });
    settle(&mut rt, "open with saved edits", |s| {
        s.session.shown.open_stage == OpenStage::Full && idle(s)
    });
    assert!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .raw()
            .as_ref()
            .unwrap()
            .tools
            .is_empty(),
        "a saved record keeps its raw block: no default raw tools are added"
    );
    assert_eq!(
        crate::test_seam::open_stages(),
        vec![OpenStage::Binned, OpenStage::Full],
        "photo with saved edits must skip unedited Stage-1 embedded JPEG"
    );
}

#[test]
fn measure_zoom_and_geometry_latency() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use rune::TouchPhase;
    use std::time::Instant;

    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();

    let (w, h) = (8192u32, 6144u32);
    let data: Vec<f32> = (0..(w as usize * h as usize))
        .map(|i| {
            let x = i % w as usize;
            let y = i / w as usize;
            0.05 + 0.7 * ((x as f32 / w as f32) * 0.6 + (y as f32 / h as f32) * 0.4)
        })
        .collect();
    let src = SourceImage::new(
        SourceId("bench-50mp-zoom".into()),
        prism_core::util::hash_bytes(b"bench-50mp-zoom-8192x6144"),
        prism_core::Size::new(w, h),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
        }),
    );
    let (source, rec) = eng.add_source(src).unwrap();
    rt.update(|s, _| {
        s.session.photo.source = Some(source);
        s.session.doc.open(rec);
        s.session.photo.name = "bench_50mp.dng".into();
        s.session.doc.redraw();
        s.render(Quality::Final);
    });
    settle(&mut rt, "50mp initial fit", |s| s.has_preview && idle(s));
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    let stats_ms = |mut v: Vec<f64>| -> (f64, f64, f64) {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        let p95 = v[((v.len() as f64 * 0.95) as usize).min(v.len().saturating_sub(1))];
        let max = *v.last().unwrap_or(&0.0);
        (mean, p95, max)
    };

    let mut t = 1.0f64;
    let gen0 = rt.state.preview_asks.current().0;
    let mut pinch1_event = Vec::new();
    let mut pinch1_frame = Vec::new();
    rt.touch(1, TouchPhase::Started, px - 20.0, py, t);
    rt.touch(2, TouchPhase::Started, px + 20.0, py, t + 0.004);
    for i in 1..=30 {
        t += 1.0 / 60.0;
        let spread = 20.0 * (25.0f32).powf(i as f32 / 30.0);
        let t0 = Instant::now();
        rt.touch(1, TouchPhase::Moved, px - spread, py, t);
        rt.touch(2, TouchPhase::Moved, px + spread, py, t + 0.001);
        pinch1_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pinch1_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pinch1 = rt.state.preview_asks.current().0 - gen0;
    let end_t0 = Instant::now();
    rt.touch(2, TouchPhase::Ended, px + 500.0, py, t + 0.01);
    rt.touch(1, TouchPhase::Ended, px - 500.0, py, t + 0.012);
    settle(&mut rt, "sharp tiles at ~400%", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp1_ms = end_t0.elapsed().as_secs_f64() * 1000.0;
    let pct1 = rt
        .state
        .zoom()
        .display_percent(rt.state.session.shown.frame_px);
    settle(&mut rt, "margin idle after pinch1", idle);

    let mut pan1_event = Vec::new();
    let mut pan1_frame = Vec::new();
    let gen_pan0 = rt.state.preview_asks.current().0;
    rt.pointer_down(px, py);
    for i in 1..=24 {
        let t0 = Instant::now();
        rt.pointer_move(px + i as f32 * 5.0, py + i as f32 * 2.5);
        pan1_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pan1_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pan1 = rt.state.preview_asks.current().0 - gen_pan0;
    let pan_end_t0 = Instant::now();
    rt.pointer_up(px + 120.0, py + 60.0);
    settle(&mut rt, "sharp tiles after pan1", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp_pan1_ms = pan_end_t0.elapsed().as_secs_f64() * 1000.0;
    settle(&mut rt, "margin idle after pan1", idle);

    let mut pinch2_event = Vec::new();
    let mut pinch2_frame = Vec::new();
    let gen_p2 = rt.state.preview_asks.current().0;
    t += 0.5;
    rt.touch(3, TouchPhase::Started, px - 25.0, py, t);
    rt.touch(4, TouchPhase::Started, px + 25.0, py, t + 0.004);
    for i in 1..=24 {
        t += 1.0 / 60.0;
        let spread = 25.0 * (12.0f32).powf(i as f32 / 24.0);
        let t0 = Instant::now();
        rt.touch(3, TouchPhase::Moved, px - spread, py, t);
        rt.touch(4, TouchPhase::Moved, px + spread, py, t + 0.001);
        pinch2_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pinch2_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pinch2 = rt.state.preview_asks.current().0 - gen_p2;
    let p2_end_t0 = Instant::now();
    rt.touch(4, TouchPhase::Ended, px + 300.0, py, t + 0.01);
    rt.touch(3, TouchPhase::Ended, px - 300.0, py, t + 0.012);
    settle(&mut rt, "sharp tiles at 3200%", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp2_ms = p2_end_t0.elapsed().as_secs_f64() * 1000.0;
    let pct2 = rt
        .state
        .zoom()
        .display_percent(rt.state.session.shown.frame_px);

    let (e1m, e1p, e1x) = stats_ms(pinch1_event);
    let (f1m, f1p, f1x) = stats_ms(pinch1_frame);
    let (pe1m, pe1p, pe1x) = stats_ms(pan1_event);
    let (pf1m, pf1p, pf1x) = stats_ms(pan1_frame);
    let (e2m, e2p, e2x) = stats_ms(pinch2_event);
    let (f2m, f2p, f2x) = stats_ms(pinch2_frame);
    eprintln!(
        "ZOOM_BENCH_50MP:\n  pinch fit->{pct1}%: event mean={e1m:.2}ms p95={e1p:.2}ms max={e1x:.2}ms | frame mean={f1m:.2}ms p95={f1p:.2}ms max={f1x:.2}ms | gens_mid={gens_during_pinch1} | sharp={sharp1_ms:.1}ms\n  pan @{pct1}%: event mean={pe1m:.2}ms p95={pe1p:.2}ms max={pe1x:.2}ms | frame mean={pf1m:.2}ms p95={pf1p:.2}ms max={pf1x:.2}ms | gens_mid={gens_during_pan1} | sharp={sharp_pan1_ms:.1}ms\n  pinch {pct1}%->{pct2}%: event mean={e2m:.2}ms p95={e2p:.2}ms max={e2x:.2}ms | frame mean={f2m:.2}ms p95={f2p:.2}ms max={f2x:.2}ms | gens_mid={gens_during_pinch2} | sharp={sharp2_ms:.1}ms"
    );

    rt.update(|s, _| s.reset_zoom());
    settle(&mut rt, "back to fit", idle);
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        let bid = s.open_committed_tool().unwrap();
        set_param(
            s,
            bid,
            param_path!("tone.exposure"),
            0.35,
            Progress::Completed,
        );
        add_tool(s, &ToolId::new("bitmvk.presence"));
        let bid = s.open_committed_tool().unwrap();
        set_param(
            s,
            bid,
            param_path!("presence.clarity"),
            20.0,
            Progress::Completed,
        );
        add_tool(s, &ToolId::new("bitmvk.geometry"));
    });
    settle(&mut rt, "geometry added", idle);
    let gid = rt.state.open_committed_tool().unwrap();
    let proxies_before_geom = eng.debug_stats().proxy_builds;
    let mut ui_ticks = Vec::new();
    let mut render_latencies = Vec::new();
    let straight_path = param_path!("crop.straighten").clone();
    for i in 1..=15 {
        let angle = i as f32 * 0.8;
        let t0 = Instant::now();
        rt.update(|s, _| set_param(s, gid, &straight_path, angle, Progress::GestureStep));
        rt.frame(1.0 / 60.0);
        ui_ticks.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tr = Instant::now();
        settle(&mut rt, "geom interactive frame", |s| {
            !s.session.jobs.rendered.is_pending()
        });
        render_latencies.push(tr.elapsed().as_secs_f64() * 1000.0);
    }
    let proxies_after_geom = eng.debug_stats().proxy_builds;
    let (um, up, ux) = stats_ms(ui_ticks);
    let (rm, rp, rx) = stats_ms(render_latencies);
    assert_eq!(gens_during_pinch1, 0, "zero mid-pinch renders (fit->400%)");
    assert_eq!(gens_during_pan1, 0, "zero mid-pan renders (@400%)");
    assert_eq!(
        gens_during_pinch2, 0,
        "zero mid-pinch renders (400%->3200%)"
    );
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only self-check warnings: {:?}",
        rt.live_only_warnings()
    );
    eprintln!(
        "GEOM_BENCH_50MP:\n  straighten drag: ui_tick mean={um:.2}ms p95={up:.2}ms max={ux:.2}ms | interactive_render mean={rm:.1}ms p95={rp:.1}ms max={rx:.1}ms | proxy_builds={}\n  live_only_events={} warnings={}",
        proxies_after_geom - proxies_before_geom,
        rt.live_only_events(),
        rt.live_only_warnings().len(),
    );
}

#[test]
fn the_curve_histogram_counts_values_beyond_zero_and_one_in_its_end_bins_whatever_their_alpha() {
    let working = prism_core::WorkingSpace {
        primaries: prism_core::color::Primaries::REC709,
    };
    const HIGHLIGHT: [f32; 4] = [2.5, 3.0, 1.5, 7.0];
    const BELOW_BLACK: [f32; 4] = [-0.2, -0.1, -0.3, -1.0];
    const HIGHLIGHTS: usize = 3;
    const BELOW_BLACKS: usize = 5;
    let data = [vec![HIGHLIGHT; HIGHLIGHTS], vec![BELOW_BLACK; BELOW_BLACKS]].concat();
    let linear = prism_core::render::Pixels {
        size: prism_core::Size::new(8, 1),
        data,
        space: prism_core::render::LinearIn(working),
    };
    let h = widgets::compute_curve_histogram(&linear, None);
    let top = widgets::CURVE_HIST_BINS - 1;
    for (name, bins) in [
        ("r", &h.r),
        ("g", &h.g),
        ("b", &h.b),
        ("luma", &h.luma),
        ("oklab_l", &h.oklab_l),
    ] {
        let peak_normalised = |count: usize| count as f32 / BELOW_BLACKS as f32;
        assert_eq!(
            bins[top],
            peak_normalised(HIGHLIGHTS),
            "{name}: the highlights land in the top bin"
        );
        assert_eq!(
            bins[0],
            peak_normalised(BELOW_BLACKS),
            "{name}: the values below black land in the bottom bin"
        );
    }
}

#[test]
fn curve_histogram_matches_synthetic_image_and_refreshes_only_on_upstream_edits() {
    use prism_core::WorkingSpace;

    let working = WorkingSpace {
        primaries: prism_core::color::Primaries::REC709,
    };
    let red_px = vec![[0.5f32, 0.0, 0.0, 1.0]; 64];
    let linear = |data: Vec<[f32; 4]>| prism_core::render::Pixels {
        size: prism_core::Size::new(8, 8),
        data,
        space: prism_core::render::LinearIn(working),
    };
    let h_red = widgets::compute_curve_histogram(&linear(red_px), None);
    let peak_idx = |bins: &[f32]| {
        bins.iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap()
    };
    let expected_r_bin = ((1.055 * 0.5f32.powf(1.0 / 2.4) - 0.055)
        * (widgets::CURVE_HIST_BINS - 1) as f32)
        .round() as usize;
    assert_eq!(peak_idx(&h_red.r), expected_r_bin, "red channel bin");
    assert_eq!(peak_idx(&h_red.g), 0, "green channel bin is 0 for pure red");
    assert_eq!(peak_idx(&h_red.b), 0, "blue channel bin is 0 for pure red");
    let hue_bin = peak_idx(&h_red.hue);
    let hue_deg = (hue_bin as f32 + 0.5) / widgets::CURVE_HIST_BINS as f32 * 360.0;
    assert!(
        (hue_deg - 29.2).abs() < 4.5,
        "sRGB red OKLCH hue sits near ~29°, got {hue_deg}° (bin {hue_bin})"
    );
    let oklab_peak = peak_idx(&h_red.oklab_l);
    assert!(
        oklab_peak > 30 && oklab_peak < 90,
        "OKLab L peak for red: {oklab_peak}"
    );

    let grey_px = vec![[0.25f32, 0.25, 0.25, 1.0]; 64];
    let h_grey = widgets::compute_curve_histogram(&linear(grey_px), None);
    assert!(
        h_grey.hue.iter().all(|&v| v == 0.0),
        "neutral image has zero chroma-weighted hue histogram"
    );
    let expected_ok_l = (0.25f32.cbrt() * (widgets::CURVE_HIST_BINS - 1) as f32).round() as usize;
    assert!(
        (peak_idx(&h_grey.oklab_l) as isize - expected_ok_l as isize).abs() <= 1,
        "neutral OKLab L matches L = Y^(1/3)"
    );

    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        add_tool(s, &ToolId::new("bitmvk.tone_curve"));
        let curve = s.open_committed_tool().expect("the curve is open");
        add_tool(s, &ToolId::new("bitmvk.vignette"));
        s.open_the_committed_tool(curve);
    });
    settle(&mut rt, "curve histogram computed", |s| {
        idle(s) && crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered) == 1
    });
    let curve_id = rt.state.open_committed_tool().expect("tone curve selected");
    let tone_id = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .find_map(|e| match e {
            StackEntry::Tool(i) if i.tool().0 == "bitmvk.tone" => Some(i.id()),
            _ => None,
        })
        .expect("tone id");
    let vig_id = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .find_map(|e| match e {
            StackEntry::Tool(i) if i.tool().0 == "bitmvk.vignette" => Some(i.id()),
            _ => None,
        })
        .expect("vignette id");
    let hist_before = rt
        .state
        .curve_histogram_for(curve_id)
        .expect("histogram cached")
        .clone();
    let luma_centroid = |h: &widgets::CurveHistogram| -> f32 {
        let mut sum = 0.0f32;
        let mut wsum = 0.0f32;
        for (i, &w) in h.luma.iter().enumerate() {
            sum += i as f32 * w;
            wsum += w;
        }
        if wsum > 0.0 { sum / wsum } else { 0.0 }
    };
    let c_before = luma_centroid(&hist_before);

    rt.update(|s, _| {
        set_param_value(
            s,
            curve_id,
            param_path!("master"),
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.75), Pt::new(1.0, 1.0)],
            }),
            Progress::Completed,
        );
    });
    settle(&mut rt, "curve self edit", idle);
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRequested),
        1,
        "editing the curve itself must not re-render its upstream histogram"
    );

    rt.update(|s, _| {
        set_param(s, vig_id, param_path!("amount"), -50.0, Progress::Completed);
    });
    settle(&mut rt, "downstream vignette edit", idle);
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRequested),
        1,
        "editing a tool above Tone Curve must not re-render its histogram"
    );

    rt.update(|s, _| {
        set_param(
            s,
            tone_id,
            param_path!("tone.exposure"),
            2.0,
            Progress::Completed,
        );
    });
    settle(&mut rt, "upstream tone edit refreshes histogram", |s| {
        idle(s) && crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered) == 2
    });
    let hist_after = rt
        .state
        .curve_histogram_for(curve_id)
        .expect("refreshed histogram");
    let c_after = luma_centroid(hist_after);
    assert!(
        c_after > c_before + 10.0,
        "brightening Tone below Tone Curve shifts histogram brighter: {c_before:.1} -> {c_after:.1}"
    );
}

#[test]
fn a_failing_curve_histogram_render_is_requested_once() {
    let mut rt = opened();
    rt.state.session.photo.source = None;
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    settle(&mut rt, "first histogram request", |_| {
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRequested) == 1
    });
    settle(&mut rt, "first histogram answer", |s| {
        !s.session.jobs.curve_histograms.in_flight()
    });
    for _ in 0..60 {
        frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRequested),
        1,
        "a failed prefix render is not retried while nothing below the curve changed"
    );
    assert_eq!(
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered),
        0,
        "no histogram landed"
    );
}

#[test]
fn rough_crop_declines_with_a_mask_or_frame_tool_above() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let eng = rt.state.engine.cloned().unwrap();
    let vignette = eng
        .registry()
        .tool(&ToolId::new("bitmvk.vignette"))
        .unwrap()
        .clone();
    let exposure = eng
        .registry()
        .tool(&ToolId::new("bitmvk.tone"))
        .unwrap()
        .clone();
    let curve = eng
        .registry()
        .tool(&ToolId::new("bitmvk.tone_curve"))
        .unwrap()
        .clone();
    let depends_on_frame = |def: &ToolDef| eng.registry().output_depends_on_frame(&def.id).unwrap();
    assert!(depends_on_frame(&vignette) && !depends_on_frame(&curve));
    let current = |s: &mut State| {
        let rec = s.view_record(Some(CropView::Crop(id)));
        let crop_view = s.session.shown.fit.crop_view();
        s.session.shown.fit.set_for_a_test(crop_view, rec);
    };
    let pop = |rec: &mut RecordEdit<'_>| drop(rec.remove(Place::Stack, rec.stack().len() - 1));
    rt.update(|s, _| {
        let registry = eng.registry();
        let rec = s.session.doc.record_behind_the_apps_back();
        rec.edit(registry, |rec| {
            let inst = rec.instance(&vignette);
            rec.push(Place::Stack, StackEntry::Tool(inst))
        });
        current(s);
        assert!(!s.show_rough_crop(id), "a vignette above reads the frame");
        let rec = s.session.doc.record_behind_the_apps_back();
        rec.edit(registry, |rec| {
            pop(rec);
            let inside = rec.instance(&exposure);
            let m = rec
                .mask_stack("Mask", prism_core::Mask::default())
                .with_entries(vec![StackEntry::Tool(inside)]);
            rec.push(Place::Stack, StackEntry::Masked(m))
        });
        current(s);
        assert!(!s.show_rough_crop(id), "a masked entry above");
        let rec = s.session.doc.record_behind_the_apps_back();
        rec.edit(registry, |rec| {
            pop(rec);
            let inst = rec.instance(&curve);
            rec.push(Place::Stack, StackEntry::Tool(inst))
        });
        current(s);
        assert!(
            s.show_rough_crop(id),
            "a tone tool above keeps the rough crop"
        );
    });
}

#[test]
fn leaving_a_zoomed_crop_view_shows_the_rough_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(
        rt.state.zoom().is_zoomed(),
        "the crop view is zoomed on its box"
    );
    assert_eq!(rt.state.preview.size(), (320, 200), "crop view: uncropped");
    rt.update(|s, _| s.close_panels());
    rt.frame(1.0 / 60.0);
    assert_eq!(crop_view(&rt.state), None);
    assert!(!rt.state.zoom().is_zoomed(), "back to fit");
    assert_eq!(
        rt.state.preview.size(),
        (160, 128),
        "the rough crop shows at once"
    );
    settle(&mut rt, "cropped render", idle);
    assert_eq!(rt.state.preview.size(), (160, 128));
    assert!(rt.state.find_instance(id).is_some());
}

#[test]
fn no_rough_crop_from_a_stale_base() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom().is_zoomed());
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.straighten"),
            ParamValue::Float(5.0),
            Progress::Completed,
        );
        assert!(!s.show_rough_crop(id), "the base predates the Straighten");
        s.close_panels();
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(crop_view(&rt.state), None);
    assert_eq!(
        rt.state.session.shown.fit.crop_view(),
        Some(CropView::Crop(id)),
        "the uncropped base stays until the real render lands"
    );
    settle(&mut rt, "cropped render", idle);
    assert_eq!(rt.state.session.shown.fit.crop_view(), None);
}

#[test]
fn geometry_edit_warps_the_shown_preview_until_its_render_lands() {
    use crate::gpu_image::{WARP_CELLS, preview_warp};
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    assert!((rt.state.preview_aspect().ratio() - 1.6).abs() < 1e-3);
    assert!(preview_warp(&rt.state).is_none(), "nothing moved yet");

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.rotate90"),
            ParamValue::Enum("90".into()),
            Progress::Completed,
        );
    });
    let s = &rt.state;
    assert!(
        s.session.shown.frame_px == ImageSize::new(320, 200),
        "the rotated render has not landed yet: {:?}",
        s.session.shown.frame_px
    );
    assert!(
        (s.preview_aspect().ratio() - 0.625).abs() < 1e-3,
        "{:?}",
        s.preview_aspect()
    );
    let warp = preview_warp(s).expect("the old preview is warped");
    let close = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).abs() < 1e-3 && (a[1] - b[1]).abs() < 1e-3;
    assert!(
        close(warp.point(0, 0), [0.0, 1.0]),
        "{:?}",
        warp.point(0, 0)
    );
    let n = WARP_CELLS;
    assert!(
        close(warp.point(n, n), [1.0, 0.0]),
        "{:?}",
        warp.point(n, n)
    );

    settle(&mut rt, "rotated render", idle);
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(200, 320));
    assert!(
        preview_warp(&rt.state).is_none(),
        "the landed render needs no warp"
    );
}

#[test]
fn a_warped_fit_layer_fills_its_whole_frame() {
    use crate::gpu_image::{WARP_CELLS, Warp};
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let eng = rt.state.engine.cloned().unwrap();
    let before = rt.state.session.doc.rec().cloned().unwrap();
    let mut after = before.clone();
    for (path, v) in [
        ("geometry.constrain", ParamValue::Bool(false)),
        ("geometry.rotate", ParamValue::Float(20.0)),
    ] {
        eng.set_param(
            Caller::Gesture,
            &mut after,
            id,
            &ParamPath::parse(path).unwrap(),
            v,
        )
        .unwrap();
    }
    let map = eng
        .output_map(Caller::Plan, &before, &after)
        .unwrap()
        .expect("a geometry map");
    let warp = Warp::new(&map).expect("the tilt moves pixels");
    let all = WARP_CELLS * WARP_CELLS * 6;
    let dropped = warp.mesh_in_its_frame(UvRect::WHOLE, false).len();
    assert!(
        dropped < all,
        "the tilted corners miss the old image: {dropped} of {all}"
    );
    assert_eq!(
        warp.mesh_in_its_frame(UvRect::WHOLE, true).len(),
        all,
        "filled: every cell"
    );
}

#[test]
fn a_geometry_drag_base_is_not_read_back() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let rotate = param_path!("geometry.rotate").clone();
    let looks = || crate::test_seam::count(crate::test_seam::Seen::PreviewLookPublished);
    let (looks_before, readbacks_before) = (looks(), crate::test_seam::readbacks().len());
    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &rotate, 1.0, Progress::GestureStep);
    });
    assert!(rt.state.session.drags.geometry.is_some());
    settle(&mut rt, "drag base", idle_but(InFlight::CropSettle));
    assert_eq!(
        looks(),
        looks_before,
        "the drag base is not the edit, so its look is not published"
    );
    assert_eq!(
        crate::test_seam::readbacks().len(),
        readbacks_before,
        "the drag base is not read back"
    );
}

#[test]
fn a_geometry_drag_renders_once_and_its_release_renders_the_edit() {
    use crate::gpu_image::preview_warp;
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let rotate = param_path!("geometry.rotate").clone();
    let generation = |s: &State| s.preview_asks.current().0;

    let before = generation(&rt.state);
    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &rotate, 1.0, Progress::GestureStep);
    });
    let started = generation(&rt.state);
    assert_eq!(started, before + 1, "the drag's start renders");
    let base = rt
        .state
        .session
        .drags
        .geometry
        .clone()
        .expect("a geometry drag")
        .rec;
    let geometry_default = rt
        .state
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .default_params();
    assert_eq!(
        base.find(id).unwrap().params(),
        &geometry_default,
        "rendered at identity"
    );

    for step in [2, 0, 3, 4, 5, 6, 7] {
        rt.update(|s, _| set_param(s, id, &rotate, step as f32, Progress::GestureStep));
        assert_eq!(
            generation(&rt.state),
            started,
            "step {step} renders nothing"
        );
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "drag base", idle_but(InFlight::CropSettle));
    assert_eq!(rt.state.session.shown.fit.rec(), Some(&base));
    assert!(
        preview_warp(&rt.state).is_some(),
        "the base is warped to the drag"
    );

    rt.update(|s, _| {
        let_the_pointer_go(s);
        set_param(s, id, &rotate, 8.0, Progress::Completed);
    });
    assert!(rt.state.session.drags.geometry.is_none());
    assert!(generation(&rt.state) > started, "the release renders");
    settle(&mut rt, "release", idle);
    assert_eq!(
        rt.state.session.shown.fit.rec(),
        rt.state.preview_record().as_ref()
    );
    assert!(preview_warp(&rt.state).is_none());

    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &rotate, 9.0, Progress::GestureStep);
    });
    assert!(rt.state.session.drags.geometry.is_some());
    rt.update(|s, _| {
        let_the_pointer_go(s);
    });
    settle(&mut rt, "a drag ended without a Final", |s| {
        s.session.drags.geometry.is_none() && idle(s)
    });
    assert_eq!(
        rt.state.session.shown.fit.rec(),
        rt.state.preview_record().as_ref()
    );
}

#[test]
fn a_change_of_the_engines_output_mid_geometry_drag_renders_the_drag_base_again_and_keeps_the_drag()
{
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let rotate = param_path!("geometry.rotate").clone();
    let generation = |s: &State| s.preview_asks.current().0;
    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &rotate, 1.0, Progress::GestureStep);
    });
    settle(&mut rt, "drag base", idle_but(InFlight::CropSettle));
    let base = rt
        .state
        .session
        .drags
        .geometry
        .clone()
        .expect("a geometry drag");
    let asked = generation(&rt.state);

    rt.update(|s, _| s.the_engines_output_changed(|_| {}));
    let rebased = rt
        .state
        .session
        .drags
        .geometry
        .clone()
        .expect("the drag keeps its base");
    assert_eq!(rebased.rec, base.rec, "the drag base is the same record");
    assert_ne!(
        rebased.engine_epoch, base.engine_epoch,
        "the drag base is asked at the new engine epoch"
    );
    assert_eq!(
        generation(&rt.state),
        asked + 1,
        "only the drag base renders again"
    );
    assert!(
        rt.state.session.doc.gesture_running(),
        "the drag is still live"
    );
}

#[test]
fn a_new_tile_fades_in_from_the_first_frame_that_draws_it() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 8);
    let slot = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx: 0,
        ty: 0,
    };
    let version = crate::document::DrawnVersion::next();
    cache.insert(
        slot,
        version,
        gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
        UvRect::new(0.0, 0.0, 0.1, 0.1),
        &on_screen(HashSet::from([slot]), version),
    );
    let arrival = &cache.get(&slot).unwrap().arrival;
    assert!(arrival.fades_in());
    assert_eq!(
        arrival.fade_started(),
        None,
        "committing a tile does not start its fade"
    );
    let first_drawn = std::time::Instant::now() + std::time::Duration::from_millis(400);
    assert_eq!(arrival.fade_start_drawn_at(first_drawn), Some(first_drawn));
    let later = first_drawn + std::time::Duration::from_millis(50);
    assert_eq!(
        arrival.fade_start_drawn_at(later),
        Some(first_drawn),
        "later frames keep the first one's start"
    );
    assert_eq!(arrival.fade_started(), Some(first_drawn));
}

#[test]
fn a_tile_committed_off_screen_swaps_in_when_panned_into_view() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 8);
    let slot = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx: 0,
        ty: 0,
    };
    let elsewhere = tiles::TileRef { tx: 3, ..slot };
    let version = crate::document::DrawnVersion::next();
    cache.insert(
        slot,
        version,
        gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
        UvRect::new(0.0, 0.0, 0.1, 0.1),
        &tiles::OnScreen {
            visible_uv: Some(UvRect::new(0.5, 0.5, 1.0, 1.0)),
            ..on_screen(HashSet::from([elsewhere]), version)
        },
    );
    assert!(
        !cache.get(&slot).unwrap().arrival.fades_in(),
        "a prefetched tile is already there when it comes into view"
    );
}

#[test]
fn a_tile_of_a_level_no_visible_slot_names_fades_in_where_its_area_is_on_screen() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 8);
    let fallback = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 1,
        tx: 0,
        ty: 0,
    };
    let target_level_slot = tiles::TileRef {
        level: 3,
        ..fallback
    };
    let version = crate::document::DrawnVersion::next();
    cache.insert(
        fallback,
        version,
        gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
        UvRect::new(0.0, 0.0, 0.5, 0.5),
        &tiles::OnScreen {
            visible_uv: Some(UvRect::new(0.1, 0.1, 0.2, 0.2)),
            ..on_screen(HashSet::from([target_level_slot]), version)
        },
    );
    assert!(
        cache.get(&fallback).unwrap().arrival.fades_in(),
        "a fallback level drawn over the visible area fades in"
    );
}

#[test]
fn only_new_tile_coverage_fades_in() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let mut cache = tiles::TileCache::with_budget(tile_bytes * 8);
    let slot = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx: 0,
        ty: 0,
    };
    let put = |cache: &mut tiles::TileCache, slot: tiles::TileRef, rev| {
        cache.insert(
            slot,
            rev,
            gpu_image(tiles::TILE_PX, tiles::TILE_PX, &vec![128u8; tile_bytes]),
            UvRect::new(0.0, 0.0, 0.1, 0.1),
            &on_screen(HashSet::from([slot]), rev),
        );
    };
    let (first, second) = (
        crate::document::DrawnVersion::next(),
        crate::document::DrawnVersion::next(),
    );
    put(&mut cache, slot, first);
    assert!(
        cache.get(&slot).unwrap().arrival.fades_in(),
        "new coverage fades in"
    );
    put(&mut cache, slot, second);
    assert!(
        !cache.get(&slot).unwrap().arrival.fades_in(),
        "a replacement swaps in at once"
    );
    let finer = tiles::TileRef { level: 3, ..slot };
    put(&mut cache, finer, second);
    assert!(
        !cache.get(&finer).unwrap().arrival.fades_in(),
        "another level already covers it"
    );
    let original = tiles::TileRef {
        namespace: tiles::TileNamespace::Original,
        tx: 5,
        ..slot
    };
    put(&mut cache, original, second);
    assert!(
        !cache.get(&original).unwrap().arrival.fades_in(),
        "the held original swaps in"
    );
}

#[test]
#[ignore]
fn perf_slider_drag_ui_time() {
    use std::time::Instant;
    let tone_path = param_path!("tone.exposure").clone();
    let above: [(&str, &[&str], f32); 7] = [
        ("bitmvk.presence", &["presence", "texture"], 30.0),
        ("bitmvk.vignette", &["amount"], -30.0),
        ("bitmvk.grain", &["amount"], 20.0),
        ("bitmvk.sharpen", &["amount"], 80.0),
        ("bitmvk.presence", &["presence", "texture"], -20.0),
        ("bitmvk.vignette", &["amount"], 20.0),
        ("bitmvk.sharpen", &["amount"], 50.0),
    ];
    for case in [0, 1, 2] {
        let big = case > 0;
        for zoomed in [false, true] {
            let mut rt = phone_sized_opened();
            let below = if case == 2 { &above[..3] } else { &above[..0] };
            let over = if case == 2 {
                &above[3..]
            } else if big {
                &above[..]
            } else {
                &above[..0]
            };
            for (tool, path, v) in below {
                rt.update(|s, _| {
                    add_tool(s, &ToolId::new(tool));
                    let id = s.open_committed_tool().unwrap();
                    let p = ParamPath::parse(&path.join(".")).unwrap();
                    set_param(s, id, &p, *v, Progress::Completed);
                });
                settle(&mut rt, "added below", idle);
            }
            rt.update(|s, _| {
                add_tool(s, &ToolId::new("bitmvk.tone"));
            });
            settle(&mut rt, "tone", idle);
            let tone = rt.state.open_committed_tool().unwrap();
            if big {
                for (tool, path, v) in over {
                    rt.update(|s, _| {
                        add_tool(s, &ToolId::new(tool));
                        let id = s.open_committed_tool().unwrap();
                        let p = ParamPath::parse(&path.join(".")).unwrap();
                        set_param(s, id, &p, *v, Progress::Completed);
                    });
                    settle(&mut rt, "added", idle);
                }
                rt.update(|s, _| s.open_the_committed_tool(tone));
                settle(&mut rt, "tone selected", idle);
            }
            if zoomed {
                rt.update(|s, _| {
                    let aspect = s.preview_aspect();
                    let st = s.zoom().stage_size();
                    {
                        let mut by_hand = s.zoom();
                        by_hand.zoom_at(
                            3.0,
                            StagePt::new(st.width * 0.5, st.height * 0.4),
                            aspect,
                            s.session.shown.frame_px,
                        );
                        s.set_view(
                            by_hand.transform(),
                            crate::session::view::How::ComesToRestAndRenders,
                        );
                    }
                });
                settle(&mut rt, "zoomed", idle);
            }
            rt.frame(1.0);
            let (cx, cy) = rt
                .find(&param_key(tone, &tone_path))
                .expect("exposure slider");
            let mut steps = Vec::new();
            let mut queue = Vec::new();
            let gen0 = rt.state.preview_asks.current().0;
            let jobs0 = crate::test_seam::tile_batches_submitted();
            rt.pointer_down(cx, cy);
            rt.frame(1.0 / 60.0);
            for i in 1..=30 {
                let t0 = Instant::now();
                rt.pointer_move(cx + i as f32 * 3.0, cy);
                rt.frame(1.0 / 60.0);
                steps.push(t0.elapsed().as_secs_f64() * 1e3);
                let gpu = rt.state.engine.get().unwrap().gpu();
                let t1 = Instant::now();
                gpu.queue.submit([]);
                gpu.wait().unwrap();
                queue.push(t1.elapsed().as_secs_f64() * 1e3);
                std::thread::sleep(std::time::Duration::from_millis(16));
            }
            let gens = rt.state.preview_asks.current().0 - gen0;
            let jobs = crate::test_seam::tile_batches_submitted() - jobs0;
            rt.pointer_up(cx + 90.0, cy);
            let t0 = Instant::now();
            let shown_ms = std::cell::Cell::new(None);
            settle(&mut rt, "settled", |s| {
                let shown = if s.zoom().is_zoomed() {
                    s.visible_tiles_fresh(tiles::TileNamespace::Edited)
                } else {
                    !s.session.jobs.rendered.is_pending()
                        && s.session.shown.render_in_flight.is_none()
                };
                if shown && shown_ms.get().is_none() {
                    shown_ms.set(Some(t0.elapsed().as_secs_f64() * 1e3));
                }
                idle(s)
            });
            let settle_ms = t0.elapsed().as_secs_f64() * 1e3;
            println!(
                "PERF   sharp on screen after {:7.1} ms",
                shown_ms.get().unwrap_or(f64::NAN)
            );
            let n = rt.state.session.doc.rec().unwrap().stack().len();
            steps.sort_by(|a, b| a.partial_cmp(b).unwrap());
            queue.sort_by(|a, b| a.partial_cmp(b).unwrap());
            println!(
                "PERF case {case} stack={n:2} zoomed={zoomed:5}: GPU queue wait per step mean {:6.1} ms, p50 {:6.1}, max {:6.1}",
                queue.iter().sum::<f64>() / queue.len() as f64,
                queue[queue.len() / 2],
                queue[queue.len() - 1]
            );
            let mean = steps.iter().sum::<f64>() / steps.len() as f64;
            println!(
                "PERF case {case} stack={n:2} zoomed={zoomed:5}: step mean {mean:6.1} ms, p50 {:6.1}, max {:6.1}; settle {settle_ms:7.1} ms; in 30 steps: {gens} generations, {jobs} tile jobs",
                steps[steps.len() / 2],
                steps[steps.len() - 1]
            );
        }
    }
}

fn phone_sized_opened() -> Runtime<State> {
    let (w, h) = (6000u32, 4000u32);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 256) as u8, (y % 256) as u8, ((x ^ y) % 256) as u8])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "phone.png", png.into_inner());
    settle(&mut rt, "phone photo", |s| s.has_preview && idle(s));
    rt
}

#[test]
fn hiding_a_nested_mask_disables_what_follows_it_at_every_enclosing_level() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let id = InstanceId::for_test;
    let tool = |n: u64| StackEntry::Tool(Instance::for_test(id(n), ToolId::new("bitmvk.tone")));
    let geometry = StackEntry::Tool(Instance::for_test(id(9), ToolId::new("bitmvk.geometry")));
    let masked = |n: u64, entries: Vec<StackEntry>| {
        StackEntry::Masked(MaskStack::for_test(
            id(n),
            prism_core::edit::Mask::default(),
            entries,
        ))
    };
    let rec = EditRecord::assembled_for_test(
        SourceRef {
            id: SourceId("nested-masks".into()),
            content_hash: 0,
        },
        None,
        vec![
            tool(1),
            masked(2, vec![tool(3), masked(4, vec![tool(5)]), tool(6)]),
            tool(7),
            geometry,
        ],
    );
    let hidden = without_mask(&eng, rec, id(4));
    let mut enabled = Vec::new();
    prism_core::edit::walk_entries(hidden.stack(), |e, _| {
        let (id, on) = match e {
            prism_core::edit::Node::Instance(i, _) => (i.id(), i.enabled()),
            prism_core::edit::Node::Mask(m) => (m.id(), m.enabled),
        };
        if on {
            enabled.push(id);
        }
        std::ops::ControlFlow::<()>::Continue(())
    });
    assert_eq!(enabled, vec![id(1), id(2), id(3), id(5), id(9)]);
}

fn a_whole_level_batch(
    rt: &Runtime<State>,
    session: &crate::session::Session,
) -> tiles::TileBatchJob {
    let eng = rt.state.engine.cloned().expect("an engine");
    let rec = rt.state.preview_record().expect("an open photo");
    let frame_px = rt.state.session.shown.frame_px;
    let pyramid = tiles::Pyramid::new(frame_px);
    let level = pyramid.max_level;
    let (gx, gy) = pyramid.grid_dims(level);
    tiles::TileBatchJob {
        eng,
        grid: tiles::TileGrid {
            namespace: tiles::TileNamespace::Edited,
            crop: None,
            frame_px,
            level,
        },
        version: rt.state.session.doc.drawn_version(),
        generation: 0,
        tx0: 0,
        tx1: gx - 1,
        ty0: 0,
        ty1: gy - 1,
        scale: RenderScale::new(pyramid.level_scale(level)),
        develop: pyramid.develop_scale(level, FitRoom::UNMEASURED),
        binned: false,
        rec,
        session_id: session.id(),
        life: session.life(),
        is_visible: true,
        is_coarse_pass: false,
        quality: Quality::Final,
        live: None,
    }
}

fn batches_landed_on(
    worker: &tiles::TileWorker,
) -> Vec<Result<tiles::TileBatchResult, tiles::FailedTileBatch>> {
    const WAITS_FOR_THE_WORKER: usize = 20_000;
    let mut landed = Vec::new();
    for _ in 0..WAITS_FOR_THE_WORKER {
        landed.extend(worker.drain_completed());
        if !worker.is_busy() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    landed
}

fn the_view_of(rt: &Runtime<State>, job: &tiles::TileBatchJob) -> tiles::TilesInView {
    tiles::TilesInView {
        grid: job.grid,
        range: (job.tx0, job.tx1, job.ty0, job.ty1),
        drawn: job.version,
        epoch: rt.state.engine.epoch(),
    }
}

fn of_the_original(job: tiles::TileBatchJob) -> tiles::TileBatchJob {
    tiles::TileBatchJob {
        grid: tiles::TileGrid {
            namespace: tiles::TileNamespace::Original,
            ..job.grid
        },
        ..job
    }
}

fn off_screen(job: tiles::TileBatchJob) -> tiles::TileBatchJob {
    tiles::TileBatchJob {
        is_visible: false,
        ..job
    }
}

fn namespaces_rendered_after_asking_for_both(
    edited_batches_on_screen_waiting: usize,
    original_view_of: impl Fn(tiles::TilesInView) -> tiles::TilesInView,
) -> Vec<(tiles::TileNamespace, bool)> {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let worker = tiles::TileWorker::new(&crate::jobs::AppWake::default());
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    let (reached, started) = std::sync::mpsc::channel();
    let started = Mutex::new(started);
    crate::test_seam::on(crate::test_seam::At::TileBatchStarted, move || {
        let _ = reached.send(());
        let _ = held.lock().unwrap().recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    let edited = a_whole_level_batch(&rt, &photo);
    let edited_view = the_view_of(&rt, &edited);
    let prefetch = tiles::TileBatchJob {
        tx1: 0,
        ty1: 0,
        ..off_screen(a_whole_level_batch(&rt, &photo))
    };
    let mut edited_jobs = vec![edited, prefetch];
    edited_jobs
        .extend((0..edited_batches_on_screen_waiting).map(|_| a_whole_level_batch(&rt, &photo)));
    worker.set_jobs(edited_view, edited_jobs);
    wait_for(&started, "the visible batch starts");
    let original = of_the_original(a_whole_level_batch(&rt, &photo));
    let original_view = original_view_of(the_view_of(&rt, &original));
    worker.set_jobs(original_view, vec![original]);
    drop(release);
    batches_landed_on(&worker)
        .into_iter()
        .map(|r| {
            let Ok(batch) = r else {
                panic!("a rendered batch");
            };
            (batch.asked.grid.namespace, batch.asked.is_visible)
        })
        .collect()
}

#[test]
fn asking_for_the_original_of_the_same_view_keeps_the_edited_work_and_renders_it_after_what_shows()
{
    use tiles::TileNamespace::{Edited, Original};
    assert_eq!(
        namespaces_rendered_after_asking_for_both(0, |view| view),
        [(Edited, true), (Original, true), (Edited, false)]
    );
}

#[test]
fn asking_for_the_original_of_another_view_drops_the_edited_work() {
    use tiles::TileNamespace::Original;
    let panned = |view: tiles::TilesInView| tiles::TilesInView {
        range: (view.range.0, view.range.1, view.range.2, view.range.3 + 1),
        ..view
    };
    assert_eq!(
        namespaces_rendered_after_asking_for_both(0, panned),
        [(Original, true)]
    );
}

#[test]
fn asking_for_the_original_of_a_newer_version_drops_the_edited_work() {
    use tiles::TileNamespace::Original;
    let newer = |view: tiles::TilesInView| tiles::TilesInView {
        drawn: crate::document::DrawnVersion::next(),
        ..view
    };
    assert_eq!(
        namespaces_rendered_after_asking_for_both(0, newer),
        [(Original, true)]
    );
}

#[test]
fn what_was_asked_for_last_goes_ahead_of_other_waiting_work_on_screen() {
    use tiles::TileNamespace::{Edited, Original};
    assert_eq!(
        namespaces_rendered_after_asking_for_both(1, |view| view),
        [
            (Edited, true),
            (Original, true),
            (Edited, true),
            (Edited, false)
        ]
    );
}

#[test]
fn a_tile_batch_abandoned_and_then_kept_is_rendered_again() {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let worker = Arc::new(tiles::TileWorker::new(&crate::jobs::AppWake::default()));
    let first_start = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let view = the_view_of(&rt, &a_whole_level_batch(&rt, &photo));
    let cancel_it = worker.clone();
    crate::test_seam::on(crate::test_seam::At::TileBatchStarted, move || {
        if first_start.swap(false, Ordering::SeqCst) {
            cancel_it.set_jobs(view, Vec::new());
        }
    });
    let kept = Arc::new(std::sync::Mutex::new(Some(a_whole_level_batch(
        &rt, &photo,
    ))));
    let keep_it = (worker.clone(), kept.clone());
    crate::test_seam::on(crate::test_seam::At::TileBatchAbandoned, move || {
        if let Some(again) = keep_it.1.lock().unwrap().take() {
            keep_it.0.set_jobs(view, vec![again]);
        }
    });
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
    let landed = batches_landed_on(&worker);
    assert!(
        kept.lock().unwrap().is_none(),
        "the batch was abandoned and then kept"
    );
    assert!(
        landed.iter().any(Result::is_ok),
        "the kept batch is put back on the queue and rendered"
    );
}

#[test]
fn a_tile_batch_that_finished_but_was_not_drained_is_not_rendered_again() {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let worker = tiles::TileWorker::new(&crate::jobs::AppWake::default());
    let view = the_view_of(&rt, &a_whole_level_batch(&rt, &photo));
    let rendered_before = crate::test_seam::visible_tile_batches_rendered();
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
    wait_until_a_finished_batch_waits_to_be_drained(&worker);
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
    let landed = batches_landed_on(&worker);
    assert_eq!(
        crate::test_seam::visible_tile_batches_rendered() - rendered_before,
        1,
        "asking again for a batch whose result waits to be drained renders nothing more"
    );
    assert_eq!(
        landed.iter().filter(|r| r.is_ok()).count(),
        1,
        "the finished batch still lands"
    );
}

fn wait_until_a_finished_batch_waits_to_be_drained(worker: &tiles::TileWorker) {
    const WAITS_FOR_THE_WORKER: usize = 20_000;
    let finished = (0..WAITS_FOR_THE_WORKER).any(|_| {
        std::thread::sleep(std::time::Duration::from_millis(1));
        worker.holds_a_finished_batch()
    });
    assert!(finished, "the worker finishes the batch");
}

fn landed_a_final_visible_batch(
    landed: &[Result<tiles::TileBatchResult, tiles::FailedTileBatch>],
) -> bool {
    landed.iter().any(|r| {
        matches!(r, Ok(batch) if batch.asked.quality == Quality::Final && batch.asked.is_visible)
    })
}

type WeakerBatch = fn(tiles::TileBatchJob) -> tiles::TileBatchJob;

const BATCHES_WEAKER_THAN_FINAL_AND_VISIBLE: [(&str, WeakerBatch); 5] = [
    ("interactive", |job| tiles::TileBatchJob {
        quality: Quality::Interactive,
        ..job
    }),
    ("off-screen", |job| tiles::TileBatchJob {
        is_visible: false,
        ..job
    }),
    ("coarse", |job| tiles::TileBatchJob {
        is_coarse_pass: true,
        ..job
    }),
    ("developed coarser", |job| tiles::TileBatchJob {
        develop: RenderScale::new(job.develop.get() / 2.0),
        ..job
    }),
    ("binned", |job| tiles::TileBatchJob {
        binned: true,
        ..job
    }),
];

#[test]
fn a_finished_batch_weaker_than_final_and_visible_does_not_swallow_a_final_visible_request() {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let view = the_view_of(&rt, &a_whole_level_batch(&rt, &photo));
    for (weaker_how, weaker) in BATCHES_WEAKER_THAN_FINAL_AND_VISIBLE {
        let worker = tiles::TileWorker::new(&crate::jobs::AppWake::default());
        let rendered_before = crate::test_seam::tile_batches_rendered();
        worker.set_jobs(view, vec![weaker(a_whole_level_batch(&rt, &photo))]);
        wait_until_a_finished_batch_waits_to_be_drained(&worker);
        worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
        let landed = batches_landed_on(&worker);
        assert!(
            landed_a_final_visible_batch(&landed),
            "the final visible batch is rendered after an undrained {weaker_how} one"
        );
        assert_eq!(
            crate::test_seam::tile_batches_rendered() - rendered_before,
            2,
            "the {weaker_how} batch and the final visible one each render once"
        );
    }
}

#[test]
fn a_running_interactive_batch_does_not_swallow_a_final_request_for_the_same_tiles() {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let worker = Arc::new(tiles::TileWorker::new(&crate::jobs::AppWake::default()));
    let view = the_view_of(&rt, &a_whole_level_batch(&rt, &photo));
    let asked_while_running = Arc::new(std::sync::Mutex::new(Some(a_whole_level_batch(
        &rt, &photo,
    ))));
    let ask_it = (worker.clone(), asked_while_running.clone());
    crate::test_seam::on(crate::test_seam::At::TileBatchStarted, move || {
        if let Some(final_batch) = ask_it.1.lock().unwrap().take() {
            ask_it.0.set_jobs(view, vec![final_batch]);
        }
    });
    worker.set_jobs(
        view,
        vec![tiles::TileBatchJob {
            quality: Quality::Interactive,
            ..a_whole_level_batch(&rt, &photo)
        }],
    );
    let landed = batches_landed_on(&worker);
    assert!(
        asked_while_running.lock().unwrap().is_none(),
        "the final batch was asked for while the interactive one ran"
    );
    assert!(
        landed_a_final_visible_batch(&landed),
        "the final batch is rendered, not answered by the running interactive one"
    );
}

#[test]
fn margin_rings_the_tile_cache_has_no_room_for_are_rendered_once_and_then_let_be() {
    const FRAMES_A_LOOP_WOULD_SHOW_IN: usize = 30;
    let off_screen_batches_rendered = || {
        crate::test_seam::tile_batches_rendered()
            - crate::test_seam::visible_tile_batches_rendered()
    };
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let rings = rt.state.margin_ring_slots();
    assert!(
        !rings.is_empty(),
        "the zoomed view leaves rings to prefetch"
    );
    rt.update(|s, _| {
        let room_for_the_visible_tiles_only = visible
            .iter()
            .map(|slot| {
                let tile = s.session.rendered.tiles.get(slot);
                tile.expect("a settled view holds its visible tiles").bytes
            })
            .sum();
        s.session
            .rendered
            .tiles
            .set_budget(room_for_the_visible_tiles_only);
        s.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Edited);
        s.session.rendered.margin_rings_landed = tiles::MarginRingsLanded::default();
    });
    let before = off_screen_batches_rendered();
    settle(&mut rt, "the tiles the tight cache dropped", idle);
    let rendered_once = off_screen_batches_rendered() - before;
    assert!(
        rendered_once > 0,
        "the margin rings are still prefetched once"
    );
    let drawn = rt.state.session.doc.drawn_version();
    assert!(
        rings
            .iter()
            .any(|slot| !rt.state.session.rendered.tiles.has_fresh(slot, drawn)),
        "the cache had no room to keep every margin ring"
    );
    for _ in 0..FRAMES_A_LOOP_WOULD_SHOW_IN {
        rt.frame(1.0 / 60.0);
        assert!(idle(&rt.state), "nothing asks for the evicted rings again");
    }
    assert_eq!(
        off_screen_batches_rendered() - before,
        rendered_once,
        "the evicted margin rings are not rendered over and over"
    );
}

#[test]
fn every_kind_of_job_wakes_the_app_when_it_lands() {
    use crate::jobs::AppWake;
    const LANDS_WITHIN: std::time::Duration = std::time::Duration::from_secs(30);
    type Running = Box<dyn std::any::Any>;
    type StartsAJob<'a> = &'a dyn Fn(&AppWake) -> Running;
    let rt = opened();
    let photo = crate::session::Session::none(&AppWake::default());
    let background = |wake: &AppWake| -> Running {
        let job = wake.background::<u32>();
        job.request(|| 1);
        Box::new(job)
    };
    let pool = |wake: &AppWake| -> Running {
        let pool = wake.pool::<&str, u32>("prism-test-pool", 1);
        pool.push_back("one", Box::new(|| Ok(1)));
        Box::new(pool)
    };
    let tile_batch = |wake: &AppWake| -> Running {
        let worker = tiles::TileWorker::new(wake);
        let batch = a_whole_level_batch(&rt, &photo);
        worker.set_jobs(the_view_of(&rt, &batch), vec![batch]);
        Box::new(worker)
    };
    let kinds: [(&str, StartsAJob); 3] = [
        ("a background job", &background),
        ("a pool job", &pool),
        ("a tile batch", &tile_batch),
    ];
    for (kind, start) in kinds {
        let woken = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let wake = AppWake::default();
        let signal = woken.clone();
        wake.attach(Arc::new(move || {
            *signal.0.lock().unwrap() = true;
            signal.1.notify_all();
        }));
        let _running = start(&wake);
        let (flag, landed) = &*woken;
        let (woke, _) = landed
            .wait_timeout_while(flag.lock().unwrap(), LANDS_WITHIN, |woke| !*woke)
            .unwrap();
        assert!(*woke, "{kind} wakes the app when it lands");
    }
}

#[test]
fn the_tile_worker_survives_a_panicking_waker() {
    let rt = opened();
    let photo = crate::session::Session::none(&crate::jobs::AppWake::default());
    let wake = crate::jobs::AppWake::default();
    wake.attach(Arc::new(|| panic!("a waker that panics")));
    let view = the_view_of(&rt, &a_whole_level_batch(&rt, &photo));
    let worker = tiles::TileWorker::new(&wake);
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
    assert!(batches_landed_on(&worker).iter().any(Result::is_ok));
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo)]);
    assert!(
        batches_landed_on(&worker).iter().any(Result::is_ok),
        "the worker still renders after its waker panicked"
    );
}

#[test]
fn tile_jobs_queued_for_another_photo_while_the_worker_runs_a_batch_are_rendered() {
    let rt = opened();
    let worker = tiles::TileWorker::new(&crate::jobs::AppWake::default());
    let photo_a = crate::session::Session::none(&crate::jobs::AppWake::default());
    let first = a_whole_level_batch(&rt, &photo_a);
    let view = the_view_of(&rt, &first);
    worker.set_jobs(view, vec![first]);
    drop(photo_a);
    let photo_b = crate::session::Session::none(&crate::jobs::AppWake::default());
    worker.set_jobs(view, vec![a_whole_level_batch(&rt, &photo_b)]);
    let landed = batches_landed_on(&worker);
    assert!(
        landed
            .iter()
            .any(|r| matches!(r, Ok(batch) if batch.asked.session_id == photo_b.id())),
        "photo B's batch is rendered although the worker started under photo A"
    );
}

#[test]
fn the_crop_view_record_is_built_once_per_drawn_version_and_crop_view() {
    let mut rt = opened();
    let same = |s: &State| Arc::ptr_eq(&s.preview_record().unwrap(), &s.preview_record().unwrap());
    assert!(same(&rt.state), "the record of one drawn version is shared");
    let fit = rt.state.preview_record().unwrap();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    assert!(
        crate::stage::crop_view(&rt.state).is_some(),
        "the crop shows its whole frame"
    );
    let cropping = rt.state.preview_record().unwrap();
    assert!(
        !Arc::ptr_eq(&fit, &cropping),
        "a new version and crop view, a new record"
    );
    assert!(
        same(&rt.state),
        "the crop view's record is made once and shared by every ask"
    );
}

fn failed_batch(
    version: crate::document::DrawnVersion,
    tiles: Vec<tiles::TileRef>,
    cause: &str,
) -> tiles::FailedTileBatch {
    let grid = tiles.first().map_or(
        tiles::TileGrid {
            namespace: tiles::TileNamespace::Edited,
            crop: None,
            frame_px: ImageSize::EMPTY,
            level: 0,
        },
        |t| tiles::TileGrid {
            namespace: t.namespace,
            crop: t.crop,
            frame_px: t.frame_px,
            level: t.level,
        },
    );
    tiles::FailedTileBatch {
        grid,
        version,
        tiles,
        cause: cause.into(),
    }
}

#[test]
fn a_failed_tile_is_given_up_for_its_drawn_version_and_engine_epoch_and_its_cause_told_once() {
    let slot = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx: 0,
        ty: 0,
    };
    let (drawn, later) = (
        crate::document::DrawnVersion::next(),
        crate::document::DrawnVersion::next(),
    );
    let mut engine = crate::state::EngineSlot::default();
    let epoch = engine.epoch();
    let mut given_up = tiles::GivenUpTiles::default();
    assert_eq!(
        given_up.give_up(
            failed_batch(drawn, vec![slot], "out of memory"),
            drawn,
            epoch
        ),
        tiles::TellTheCause::FirstTime
    );
    assert!(given_up.has_given_up(&slot, drawn, epoch));
    assert_eq!(
        given_up.give_up(
            failed_batch(drawn, vec![slot], "out of memory"),
            drawn,
            epoch
        ),
        tiles::TellTheCause::AlreadyTold,
        "one toast per cause"
    );
    assert_eq!(
        given_up.give_up(failed_batch(drawn, vec![], "device lost"), drawn, epoch),
        tiles::TellTheCause::FirstTime,
        "another cause is told"
    );
    assert!(
        !given_up.has_given_up(&slot, later, epoch),
        "a new drawn version asks the tile again"
    );
    engine.lose();
    assert!(
        !given_up.has_given_up(&slot, drawn, engine.epoch()),
        "a new engine epoch asks the tile again"
    );
    assert_eq!(
        given_up.give_up(
            failed_batch(drawn, vec![slot], "out of memory"),
            later,
            epoch
        ),
        tiles::TellTheCause::ItIsOfAnotherDrawnVersion,
        "a batch that failed for an older version tells nothing"
    );
    assert!(
        !given_up.has_given_up(&slot, later, epoch),
        "a batch that failed for an older version gives up nothing"
    );
}

#[test]
fn a_batch_that_failed_for_an_older_version_leaves_what_the_drawn_one_gave_up_and_told() {
    let slot = tiles::TileRef {
        namespace: tiles::TileNamespace::Edited,
        crop: None,
        frame_px: ImageSize::new(4000, 3000),
        level: 2,
        tx: 0,
        ty: 0,
    };
    let (older, drawn) = (
        crate::document::DrawnVersion::next(),
        crate::document::DrawnVersion::next(),
    );
    let epoch = crate::state::EngineSlot::default().epoch();
    let mut given_up = tiles::GivenUpTiles::default();
    given_up.give_up(
        failed_batch(older, vec![slot], "out of memory"),
        drawn,
        epoch,
    );
    assert_eq!(
        given_up.give_up(
            failed_batch(drawn, vec![slot], "out of memory"),
            drawn,
            epoch
        ),
        tiles::TellTheCause::FirstTime,
        "the older version's failure did not use up the toast of the drawn one"
    );
    given_up.give_up(failed_batch(older, vec![], "device lost"), drawn, epoch);
    assert!(given_up.has_given_up(&slot, drawn, epoch));
}

#[test]
fn tiles_the_zoomed_view_asks_for_that_were_given_up_are_not_stale_work_in_flight() {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        let z200 = 2.0 * s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        let mut zoomed = s.zoom();
        zoomed.zoom_at(z200, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(
            zoomed.transform(),
            crate::session::view::How::SettledWithoutRendering,
        );
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed in", idle);
    rt.update(|s, _| {
        s.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Edited);
        assert!(
            s.in_flight().any(|f| f == InFlight::StaleZoomTiles),
            "missing visible tiles are owed"
        );
        let (drawn, epoch) = (s.session.doc.drawn_version(), s.engine.epoch());
        let asked_for = s
            .on_screen_tiles(tiles::TileNamespace::Edited)
            .protected
            .into_iter()
            .chain(s.margin_ring_slots())
            .collect();
        let _ = s.session.rendered.given_up_tiles.give_up(
            failed_batch(drawn, asked_for, "out of memory"),
            drawn,
            epoch,
        );
        assert!(
            !s.in_flight().any(|f| f == InFlight::StaleZoomTiles),
            "given-up tiles are not asked again for this version"
        );
    });
}

#[test]
fn a_given_up_tile_leaves_the_rest_of_its_level_to_commit_and_settle() {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        let z200 = 2.0 * s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        let mut zoomed = s.zoom();
        zoomed.zoom_at(z200, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(
            zoomed.transform(),
            crate::session::view::How::SettledWithoutRendering,
        );
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed in", idle);
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let last_column = visible.iter().map(|t| t.tx).max().expect("visible tiles");
    assert!(
        visible.iter().any(|t| t.tx != last_column),
        "the test needs two visible columns"
    );
    let given_up: Vec<tiles::TileRef> = visible
        .iter()
        .filter(|t| t.tx == last_column)
        .copied()
        .collect();
    rt.update(|s, _| {
        s.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Edited);
        s.session.rendered.last_settled_tiles = crate::document::DrawnVersion::default();
        let (drawn, epoch) = (s.session.doc.drawn_version(), s.engine.epoch());
        let _ = s.session.rendered.given_up_tiles.give_up(
            failed_batch(drawn, given_up.clone(), "out of memory"),
            drawn,
            epoch,
        );
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
    });
    settle(&mut rt, "the rest of the level rendered", idle);
    let s = &rt.state;
    let drawn = s.session.doc.drawn_version();
    assert_eq!(
        s.session.rendered.last_settled_tiles, drawn,
        "the level settles without its given-up column"
    );
    let pyramid = tiles::Pyramid::new(s.session.shown.base_frame_px);
    let uv = s.zoom().visible_uv(s.preview_aspect());
    let level = visible[0].level;
    assert_eq!(
        s.best_uniform_edited_level(&pyramid, uv, level),
        Some((level, drawn)),
        "the target level is the one drawn"
    );
    for slot in &given_up {
        assert!(
            s.session.rendered.tiles.get(slot).is_none(),
            "the given-up slot {slot:?} draws no tile"
        );
    }
}

fn zoomed_to_200_and_settled() -> Runtime<State> {
    let mut rt = crate::app_tests::big_opened();
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        let z200 = 2.0 * s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        let mut zoomed = s.zoom();
        zoomed.zoom_at(z200, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(
            zoomed.transform(),
            crate::session::view::How::SettledWithoutRendering,
        );
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed in", idle);
    rt
}

fn stage_a_final_tile(s: &mut State, slot: tiles::TileRef) {
    let pyramid = tiles::Pyramid::new(slot.frame_px);
    let uv = pyramid
        .tile_uv(slot.level, slot.tx, slot.ty)
        .expect("the slot is on its level");
    let edit_rev = s.session.doc.drawn_version();
    s.session.rendered.tiles.stage(
        slot,
        tiles::StagedTile {
            edit_rev,
            image: gpu_image(4, 4, &[200u8; 64]),
            uv,
            from_a_final_pass: true,
        },
    );
}

#[test]
fn staged_neighbours_of_a_batch_that_fails_commit_and_settle_their_level() {
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let last_column = visible.iter().map(|t| t.tx).max().expect("visible tiles");
    let (failing, staged): (Vec<tiles::TileRef>, Vec<tiles::TileRef>) =
        visible.iter().partition(|t| t.tx == last_column);
    assert!(!staged.is_empty(), "the test needs two visible columns");
    rt.update(|s, _| {
        s.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Edited);
        s.session.rendered.last_settled_tiles = crate::document::DrawnVersion::default();
        for slot in &staged {
            stage_a_final_tile(s, *slot);
        }
        let drawn = s.session.doc.drawn_version();
        s.tile_worker.finish_as_the_worker_would(Err(failed_batch(
            drawn,
            failing.clone(),
            "out of memory",
        )));
        crate::render::land_tiles(s);
        assert_eq!(
            s.session.rendered.last_settled_tiles, drawn,
            "the failed batch's level settles"
        );
        for slot in &staged {
            assert!(
                s.session.rendered.tiles.has_fresh(slot, drawn),
                "the staged slot {slot:?} is committed"
            );
        }
        assert!(
            s.visible_tiles_fresh(tiles::TileNamespace::Edited),
            "committed and given-up slots are fresh"
        );
    });
}

#[test]
fn a_view_moved_onto_staged_tiles_commits_and_draws_them() {
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let level = visible[0].level;
    let frame_px = rt.state.session.shown.base_frame_px;
    let (gx, gy) = tiles::Pyramid::new(frame_px).grid_dims(level);
    let grid = tiles::TileGrid {
        namespace: tiles::TileNamespace::Edited,
        crop: rt.state.session.shown.fit.crop_view(),
        frame_px,
        level,
    };
    rt.update(|s, _| {
        for ty in 0..gy {
            for tx in 0..gx {
                let slot = grid.tile(tx, ty);
                if !visible.contains(&slot) {
                    stage_a_final_tile(s, slot);
                }
            }
        }
        assert!(!s.tile_worker.is_busy(), "nothing is in flight");
        let aspect = s.preview_aspect();
        let far_corner = StagePt::new(-1e6, -1e6);
        s.change_view(crate::session::view::How::SettledWithoutRendering, |z| {
            z.set_pan(far_corner, aspect)
        });
    });
    let moved_onto = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(
        moved_onto.iter().any(|t| !visible.contains(t)),
        "the view moved onto staged tiles"
    );
    rt.update(|s, _| {
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        let drawn = s.session.doc.drawn_version();
        for slot in &moved_onto {
            assert!(
                s.session.rendered.tiles.has_fresh(slot, drawn),
                "the slot {slot:?} the view moved onto is committed"
            );
        }
        assert!(s.visible_tiles_fresh(tiles::TileNamespace::Edited));
    });
    rt.frame(1.0 / 60.0);
    let pyramid = tiles::Pyramid::new(frame_px);
    let uv = rt.state.zoom().visible_uv(rt.state.preview_aspect());
    assert_eq!(
        rt.state.best_uniform_edited_level(&pyramid, uv, level),
        Some((level, rt.state.session.doc.drawn_version())),
        "the committed level is the one drawn"
    );
}

#[test]
fn a_staged_but_uncommitted_visible_set_is_not_fresh() {
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    rt.update(|s, _| {
        s.session
            .rendered
            .tiles
            .clear_namespace(tiles::TileNamespace::Edited);
        for slot in &visible {
            stage_a_final_tile(s, *slot);
        }
        let drawn = s.session.doc.drawn_version();
        assert!(
            s.session
                .rendered
                .visible_set_settled(&visible, drawn, s.engine.epoch()),
            "the staged set may commit"
        );
        assert!(
            !s.visible_tiles_fresh(tiles::TileNamespace::Edited),
            "what is drawn is not yet that set"
        );
    });
}

#[test]
fn a_view_moved_onto_staged_final_tiles_is_not_idle_until_the_fit_refresh_has_been_asked_for() {
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let level = visible[0].level;
    let frame_px = rt.state.session.shown.base_frame_px;
    let (gx, gy) = tiles::Pyramid::new(frame_px).grid_dims(level);
    let grid = tiles::TileGrid {
        namespace: tiles::TileNamespace::Edited,
        crop: rt.state.session.shown.fit.crop_view(),
        frame_px,
        level,
    };
    rt.update(|s, _| {
        for ty in 0..gy {
            for tx in 0..gx {
                let slot = grid.tile(tx, ty);
                if !visible.contains(&slot) {
                    stage_a_final_tile(s, slot);
                }
            }
        }
        let aspect = s.preview_aspect();
        s.change_view(crate::session::view::How::SettledWithoutRendering, |z| {
            z.set_pan(StagePt::new(-1e6, -1e6), aspect)
        });
        s.session.rendered.last_committed_tile = Default::default();
        s.session.shown.fit.forget_what_it_drew_for_a_test();
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        assert!(s.session.rendered.a_commit_wants_the_fit_refreshed);
        assert!(
            s.in_flight()
                .any(|owner| owner == InFlight::FitRefreshACommitAskedFor),
            "the asked-for refresh is owed work: {:?}",
            s.in_flight().collect::<Vec<_>>()
        );
        crate::render::land_tiles(s);
        assert!(!s.session.rendered.a_commit_wants_the_fit_refreshed);
        assert!(
            s.in_flight()
                .all(|owner| owner != InFlight::FitRefreshACommitAskedFor)
        );
    });
}

#[test]
fn a_view_moved_onto_staged_final_tiles_asks_for_the_fit_refresh_and_drops_a_later_coarse_batch_of_its_version()
 {
    let mut rt = zoomed_to_200_and_settled();
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let level = visible[0].level;
    let frame_px = rt.state.session.shown.base_frame_px;
    let (gx, gy) = tiles::Pyramid::new(frame_px).grid_dims(level);
    let grid = tiles::TileGrid {
        namespace: tiles::TileNamespace::Edited,
        crop: rt.state.session.shown.fit.crop_view(),
        frame_px,
        level,
    };
    rt.update(|s, _| {
        for ty in 0..gy {
            for tx in 0..gx {
                let slot = grid.tile(tx, ty);
                if !visible.contains(&slot) {
                    stage_a_final_tile(s, slot);
                }
            }
        }
        let aspect = s.preview_aspect();
        s.change_view(crate::session::view::How::SettledWithoutRendering, |z| {
            z.set_pan(StagePt::new(-1e6, -1e6), aspect)
        });
        s.session.rendered.last_committed_tile = Default::default();
        s.session.shown.fit.forget_what_it_drew_for_a_test();
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        assert!(
            s.session.rendered.a_commit_wants_the_fit_refreshed,
            "the commit asks for the background fit refresh"
        );
        let drawn = s.session.doc.drawn_version();
        assert_eq!(
            s.session.rendered.last_committed_tile.0, drawn,
            "the commit is the last committed tile"
        );
        crate::test_seam::forget(|seen| {
            matches!(seen, crate::test_seam::Seen::TilesApplied { .. })
        });
        let coarse_tiles = current_visible_tiles(s, tiles::TileNamespace::Edited)
            .into_iter()
            .map(|slot| tiles::TileResult {
                at: tiles::VersionedTile {
                    tile: slot,
                    version: drawn,
                },
                uv: tiles::Pyramid::new(slot.frame_px)
                    .tile_uv(slot.level, slot.tx, slot.ty)
                    .expect("the slot is on its level"),
                image: gpu_image(4, 4, &[90u8; 64]),
            })
            .collect();
        s.tile_worker
            .finish_as_the_worker_would(Ok(tiles::TileBatchResult {
                asked: tiles::BatchAsk {
                    grid,
                    version: drawn,
                    session_id: s.session.id(),
                    scale: RenderScale::SOURCE,
                    develop: RenderScale::SOURCE,
                    binned: false,
                    live: None,
                    quality: Quality::Interactive,
                    is_visible: true,
                    is_coarse_pass: true,
                },
                generation: s.preview_asks.current().0,
                elapsed_ms: 1,
                tiles: coarse_tiles,
            }));
        crate::render::land_tiles(s);
        assert!(
            crate::test_seam::tiles_applied()
                .iter()
                .all(|&(_, _, _, coarse)| !coarse),
            "the coarse batch of the committed version is dropped"
        );
    });
}

#[test]
fn a_change_outside_undo_renders_only_when_it_changed_what_is_drawn() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    settle(&mut rt, "the tool is in", idle);
    rt.update(|s, _| {
        s.apply_outside_undo_rendering_only_what_it_redrew(|_| {});
    });
    assert!(
        !rt.state.session.jobs.rendered.in_flight(),
        "nothing drawn changed, nothing renders"
    );
    rt.update(|s, _| {
        s.apply_outside_undo_rendering_only_what_it_redrew(|rec| {
            rec.find_mut(id).unwrap().set_opacity(0.5)
        });
    });
    assert!(
        rt.state.session.jobs.rendered.in_flight(),
        "the changed photo renders"
    );
    settle(&mut rt, "rendered", idle);
}

fn geometry_opened_pending_on_its_geometry_tab(rt: &mut Runtime<State>) -> InstanceId {
    tap(rt, "tool-bitmvk.geometry");
    settle(rt, "geometry opened", idle);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("the tool row opens Geometry pending")
        .id();
    tap(rt, &crate::tool_panel::keys::tab(id, "geometry"));
    settle(rt, "geometry tab preview", |s| {
        idle(s) && s.session.shown.fit.crop_view() == crop_view(s)
    });
    id
}

fn committed_geometry_with_distortion(rt: &mut Runtime<State>, distortion: f32) -> InstanceId {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("geometry.distortion"),
            distortion,
            Progress::Completed,
        )
    });
    settle(rt, "distorted render", idle);
    id
}

#[test]
fn dragging_a_pending_geometry_slider_warps_the_shown_preview_instead_of_rendering_a_base() {
    use crate::gpu_image::preview_warp;
    let mut rt = opened();
    let id = geometry_opened_pending_on_its_geometry_tab(&mut rt);
    let generation = |s: &State| s.preview_asks.current().0;
    let before = generation(&rt.state);
    let shown_before = rt.state.preview.mark();
    let distortion = param_path!("geometry.distortion").clone();

    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &distortion, 69.0, Progress::GestureStep);
    });
    assert!(
        rt.state.session.doc.pending().is_none(),
        "the drag commits the tool"
    );
    assert!(
        rt.state.session.drags.geometry.is_some(),
        "the drag has a base"
    );
    for step in [50.0, 20.0, 69.0] {
        rt.frame(1.0 / 60.0);
        rt.update(|s, _| set_param(s, id, &distortion, step, Progress::GestureStep));
        assert_eq!(
            generation(&rt.state),
            before,
            "step {step}: the shown preview already draws the base, so nothing renders"
        );
    }
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.preview.mark(),
        shown_before,
        "no interactive render replaced the preview"
    );
    assert!(
        preview_warp(&rt.state).is_some(),
        "the shown preview is warped to the drag"
    );
    assert!(
        crate::gpu_image::preview_paints_white_beyond_its_frame(&rt.state),
        "the undistorted preview holds the whole photo, so beyond it is beyond the photo"
    );
}

#[test]
fn dragging_distortion_back_holds_the_stale_distorted_preview_unwarped_until_the_base_lands() {
    let mut rt = opened();
    let id = committed_geometry_with_distortion(&mut rt, 69.0);
    let distortion = param_path!("geometry.distortion").clone();
    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &distortion, 0.0, Progress::GestureStep);
    });
    let base = rt
        .state
        .session
        .drags
        .geometry
        .clone()
        .expect("the drag base renders")
        .rec;
    assert_ne!(
        rt.state.session.shown.fit.rec(),
        Some(&base),
        "the distorted preview shows until the base lands"
    );
    assert!(
        crate::gpu_image::preview_warp(&rt.state).is_none(),
        "a stale distorted preview missing the photo border is held unwarped instead of flashing a border"
    );
    assert!(
        !crate::gpu_image::preview_paints_white_beyond_its_frame(&rt.state),
        "no white border while holding the stale preview"
    );
    rt.update(|s, _| set_param(s, id, &distortion, 30.0, Progress::GestureStep));
    settle(&mut rt, "drag base", idle_but(InFlight::CropSettle));
    assert!(
        crate::gpu_image::preview_warp(&rt.state).is_some(),
        "once the undistorted base lands, the drag warps it"
    );
    assert!(
        crate::gpu_image::preview_paints_white_beyond_its_frame(&rt.state),
        "the landed undistorted base holds the whole photo"
    );
}

#[test]
fn resetting_distortion_holds_the_distorted_preview_unwarped_until_the_reset_lands() {
    let mut rt = opened();
    let id = committed_geometry_with_distortion(&mut rt, 69.0);
    let distortion = param_path!("geometry.distortion").clone();
    rt.update(|s, _| set_param(s, id, &distortion, 0.0, Progress::Completed));
    assert!(
        crate::gpu_image::preview_warp(&rt.state).is_none(),
        "resetting from a distorted preview holds it full-frame until the undistorted render lands"
    );
    settle(&mut rt, "reset settled", idle);
    assert!(
        crate::gpu_image::preview_warp(&rt.state).is_none(),
        "the landed reset preview matches the record directly"
    );
}

#[test]
fn releasing_a_slow_geometry_drag_goes_from_the_warped_preview_straight_to_the_final() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let distortion = param_path!("geometry.distortion").clone();
    rt.update(|s, _| {
        hold_a_pointer_down(s);
        set_param(s, id, &distortion, 20.0, Progress::GestureStep);
    });
    settle(&mut rt, "drag base", idle_but(InFlight::CropSettle));
    rt.update(|s, _| {
        s.session.rendered.last_fit_final_ms = PROGRESSIVE_THRESHOLD_MS + 120;
        crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::FitApplied { .. }));
        let_the_pointer_go(s);
        set_param(s, id, &distortion, 30.0, Progress::Completed);
    });
    let released = rt.state.preview_asks.current().0;
    settle(&mut rt, "release", idle);
    assert_eq!(
        crate::test_seam::fits_applied(),
        vec![(released, Quality::Final, fit_long_edge(&rt.state))],
        "the release shows no 400 px quick render over the warped preview"
    );
}

fn big_desk() -> Runtime<State> {
    let mut rt = big_opened();
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1440.0, 900.0), 1.0);
    rt.frame(1.0);
    settle(&mut rt, "the desktop layout", idle);
    rt
}

fn on_screen_fit_long_edge(s: &State) -> f32 {
    s.zoom().fit_long_edge_px(s.preview_aspect())
}

fn the_fit_fills_its_physical_pixels(s: &State) -> bool {
    preview_long_edge(s) == (on_screen_fit_long_edge(s) - 0.01).ceil() as u32
}

#[test]
fn the_fit_renders_at_the_stages_physical_pixels_and_follows_the_stage_when_it_resizes() {
    const DISPLAY_SCALE: f32 = 2.0;
    const STAGE_LONG_EDGE_PT: f32 = 1200.0;
    let mut rt = big_opened_at(ImageSize::new(3000, 1500));
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1440.0, 900.0), DISPLAY_SCALE);
    rt.frame(1.0);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "the HiDPI layout", idle);
    let beside_the_stage = 1440.0 - on_screen_fit_long_edge(&rt.state) / DISPLAY_SCALE;

    rt.set_viewport(
        (STAGE_LONG_EDGE_PT + beside_the_stage, 1100.0),
        DISPLAY_SCALE,
    );
    rt.frame(1.0);
    let physical = STAGE_LONG_EDGE_PT * DISPLAY_SCALE;
    settle(&mut rt, "a 2400 px wide fit", |s| {
        (on_screen_fit_long_edge(s) - physical).abs() <= 1.0 && idle(s)
    });
    assert!(
        the_fit_fills_its_physical_pixels(&rt.state),
        "the settled fit is {} px on a {physical} px stage",
        preview_long_edge(&rt.state)
    );
    assert_eq!(
        rt.state.drag_long_edge(),
        preview_long_edge(&rt.state) as f32,
        "a drag at full detail is as sharp as the fit it settles to"
    );

    let renders = crate::test_seam::fits_applied().len();
    rt.set_viewport((1000.0, 900.0), 1.0);
    rt.frame(1.0);
    settle(&mut rt, "a small window", |s| {
        on_screen_fit_long_edge(s) < PREVIEW_LONG_EDGE && idle(s)
    });
    assert!(preview_long_edge(&rt.state) < PREVIEW_LONG_EDGE as u32);
    assert!(the_fit_fills_its_physical_pixels(&rt.state));
    assert_eq!(
        crate::test_seam::fits_applied().len(),
        renders + 1,
        "one resize renders the fit once"
    );
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        crate::test_seam::fits_applied().len(),
        renders + 1,
        "a stage at rest renders nothing"
    );
}

fn a_slow_interactive_render() -> u64 {
    crate::drag_detail::DRAG_SLOW_MS as u64 + 30
}

#[test]
fn a_desktop_drag_renders_the_fit_at_its_full_on_screen_size() {
    let mut rt = big_desk();
    let tone = add_a_tone_to_drag(&mut rt);
    let on_screen = on_screen_fit_long_edge(&rt.state);
    assert!(
        on_screen > PREVIEW_LONG_EDGE * DRAG_SCREEN_SHARE && on_screen < PREVIEW_LONG_EDGE,
        "the window shows the photo between a phone's drag size and the preview's: {on_screen}"
    );
    assert_eq!(rt.state.drag_long_edge(), on_screen);
    rt.update(|s, _| {
        drag_the_exposure(s, tone, 0.1);
    });
    settle(&mut rt, "a full-size interactive frame", |s| {
        (preview_long_edge(s) as f32 - on_screen).abs() <= 1.0
    });
}

#[test]
fn a_phone_drag_starts_at_its_full_on_screen_size_and_gets_lighter_only_when_slow() {
    let mut rt = big_opened();
    rt.update(|s, _| s.session.rendered.drag_detail = Default::default());
    let full = on_screen_fit_long_edge(&rt.state).min(PREVIEW_LONG_EDGE);
    assert_eq!(rt.state.drag_long_edge(), full);
    rt.update(|s, _| {
        s.an_interactive_render_took(a_slow_interactive_render());
        s.an_interactive_render_took(a_slow_interactive_render());
    });
    assert!(rt.state.drag_long_edge() < full);
    assert_eq!(
        rt.state.drag_detail(),
        crate::drag_detail::DragDetail::THIRD
    );
}

#[test]
fn a_slow_desktop_drag_steps_down_its_detail_and_fast_ones_bring_it_back() {
    let mut rt = big_desk();
    let on_screen = on_screen_fit_long_edge(&rt.state);
    assert_eq!(rt.state.drag_detail().level_drop, 0);
    rt.update(|s, _| s.an_interactive_render_took(a_slow_interactive_render()));
    assert_eq!(rt.state.drag_long_edge(), on_screen * 0.5);
    assert_eq!(rt.state.drag_detail().level_drop, 2);
    rt.update(|s, _| s.an_interactive_render_took(1));
    assert_eq!(rt.state.drag_long_edge(), on_screen);
    assert_eq!(rt.state.drag_detail().level_drop, 0);
}

#[test]
fn a_new_photo_on_the_desktop_starts_dragging_at_full_detail() {
    let mut rt = big_desk();
    rt.update(|s, _| s.an_interactive_render_took(a_slow_interactive_render()));
    assert_eq!(rt.state.drag_detail(), crate::drag_detail::DragDetail::HALF);
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "the next photo", |s| s.has_preview && idle(s));
    assert_eq!(rt.state.drag_detail(), crate::drag_detail::DragDetail::FULL);
}

fn first_interactive_tile_level(rt: &mut Runtime<State>, exposure: InstanceId, value: f32) -> u8 {
    rt.update(|s, _| {
        crate::test_seam::forget(|seen| {
            matches!(seen, crate::test_seam::Seen::TilesApplied { .. })
        });
        set_param(
            s,
            exposure,
            param_path!("tone.exposure"),
            value,
            Progress::GestureStep,
        );
    });
    let drawn = rt.state.session.doc.drawn_version();
    let interactive = move || {
        crate::test_seam::tiles_applied()
            .into_iter()
            .find(|&(rev, _, q, coarse)| rev == drawn && q == Quality::Interactive && !coarse)
    };
    settle(rt, "interactive tiles", |_| interactive().is_some());
    interactive().map(|(_, level, ..)| level).unwrap()
}

#[test]
fn a_zoomed_desktop_drag_renders_its_tiles_at_the_target_level_until_it_is_slow() {
    let mut rt = big_desk();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure", idle);
    let exposure = rt.state.open_committed_tool().expect("exposure selected");
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        let one_to_one = s.zoom().one_to_one_zoom(s.session.shown.frame_px);
        let mut by_hand = s.zoom();
        by_hand.zoom_at(one_to_one, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(by_hand.transform(), s.view_how_now());
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let pyramid = tiles::Pyramid::new(rt.state.session.shown.base_frame_px);
    let target = pyramid.target_level(rt.state.zoom().displayed_width_px(aspect));
    assert!(target >= 1, "a coarser level exists to step down to");

    rt.update(|s, _| s.session.rendered.drag_detail = Default::default());
    assert_eq!(
        first_interactive_tile_level(&mut rt, exposure, 0.8),
        target,
        "a fast desktop drags at the tiles it settles on"
    );
    settle(&mut rt, "the drag's tiles", idle);

    rt.update(|s, _| {
        s.session.rendered.drag_detail = Default::default();
        s.an_interactive_render_took(a_slow_interactive_render());
    });
    assert_eq!(
        first_interactive_tile_level(&mut rt, exposure, 1.2),
        target.saturating_sub(crate::drag_detail::DragDetail::HALF.level_drop),
        "a slow one drops to coarser tiles"
    );
    settle(&mut rt, "the drag's tiles", idle);
}

fn covered_by(rectangles: &[tiles::TileRange], (tx, ty): (u32, u32)) -> usize {
    rectangles
        .iter()
        .filter(|(x0, x1, y0, y1)| (*x0..=*x1).contains(&tx) && (*y0..=*y1).contains(&ty))
        .count()
}

#[test]
fn a_diagonal_pan_asks_for_the_two_bands_it_uncovered_rather_than_the_whole_view() {
    let (columns, rows) = (6u32, 10u32);
    let uncovered: Vec<(u32, u32)> = (0..rows)
        .flat_map(|ty| (0..columns).map(move |tx| (tx, ty)))
        .filter(|&(tx, ty)| tx == columns - 1 || ty == rows - 1)
        .collect();
    let asked = tiles::rectangles_covering(&uncovered);
    assert_eq!(asked.len(), 2);
    for ty in 0..rows {
        for tx in 0..columns {
            let wanted = usize::from(uncovered.contains(&(tx, ty)));
            assert_eq!(covered_by(&asked, (tx, ty)), wanted, "tile {tx},{ty}");
        }
    }
}

#[test]
fn every_missing_tile_is_asked_for_once_and_never_over_more_than_the_box_around_them() {
    const SIDE: u32 = 4;
    let grid: Vec<(u32, u32)> = (0..SIDE)
        .flat_map(|ty| (0..SIDE).map(move |tx| (tx, ty)))
        .collect();
    for set in 0u32..1 << grid.len() {
        let missing: Vec<(u32, u32)> = grid
            .iter()
            .enumerate()
            .filter(|(at, _)| set >> at & 1 == 1)
            .map(|(_, &tile)| tile)
            .collect();
        let asked = tiles::rectangles_covering(&missing);
        assert!(asked.len() <= 2, "{set:#x}: {asked:?}");
        assert!(
            missing.iter().all(|&tile| covered_by(&asked, tile) == 1),
            "{set:#x}: {asked:?}"
        );
        assert!(
            grid.iter().all(|&tile| covered_by(&asked, tile) <= 1),
            "{set:#x} asks for a tile twice: {asked:?}"
        );
        let area: usize = grid.iter().map(|&tile| covered_by(&asked, tile)).sum();
        let around = |pick: fn(&(u32, u32)) -> u32| {
            let along = missing.iter().map(pick);
            along
                .clone()
                .max()
                .map_or(0, |max| max + 1 - along.min().unwrap_or(0))
        };
        assert!(
            area <= (around(|t| t.0) * around(|t| t.1)) as usize,
            "{set:#x}: {asked:?}"
        );
    }
}

fn frames_until_a_still_press_renders_the_original() -> u32 {
    const THE_FRAME_THAT_TAKES_THE_PRESS: u32 = 1;
    let held = crate::stage::RENDER_ORIGINAL_AFTER_HOLDING_MS as f64 / 1000.0;
    THE_FRAME_THAT_TAKES_THE_PRESS + (held * 60.0).ceil() as u32
}

fn pressed_on_a_zoomed_photo_with_fresh_tiles() -> (Runtime<State>, (f32, f32), u64) {
    let mut rt = big_opened();
    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle_idle_and(&mut rt, "100% edited tiles", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0);
    let jobs_before_the_press = crate::test_seam::tile_batches_submitted();
    rt.pointer_down(px, py);
    (rt, (px, py), jobs_before_the_press)
}

#[test]
fn a_quick_tap_while_zoomed_renders_no_original() {
    let (mut rt, (px, py), jobs_before) = pressed_on_a_zoomed_photo_with_fresh_tiles();
    for _ in 0..frames_until_a_still_press_renders_the_original() - 2 {
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(px, py);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    }
    assert_eq!(crate::test_seam::tile_batches_submitted(), jobs_before);
}

#[test]
fn a_press_that_starts_a_pan_before_the_delay_never_renders_or_shows_the_original() {
    let (mut rt, (px, py), jobs_before) = pressed_on_a_zoomed_photo_with_fresh_tiles();
    rt.frame(1.0 / 60.0);
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs_before,
        "nothing is rendered for the press before it moves"
    );
    rt.pointer_move(px - 3.0 * crate::stage::RUNE_TOUCH_SLOP_PT, py);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.session.original.holding());
        assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    }
    settle(&mut rt, "the panned view", idle);
    assert!(!rt.state.visible_tiles_fresh(tiles::TileNamespace::Original));
    rt.pointer_up(px, py);
}

fn hold_at(at: crate::test_seam::At) -> std::sync::mpsc::Sender<()> {
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = Mutex::new(held);
    crate::test_seam::on(at, move || {
        let _ = held.lock().unwrap().recv_timeout(PREVIEW_THREAD_PATIENCE);
    });
    release
}

fn wait_just_short_of_the_first_loader_step(rt: &mut Runtime<State>) {
    rt.frame(HALF_OF_JUST_SHORT_OF_A_LOADER_STEP);
    rt.frame(HALF_OF_JUST_SHORT_OF_A_LOADER_STEP);
    assert!(rt.find(crate::photo_loader::keys::DIALOG).is_some());
}

#[test]
fn an_early_picture_that_lands_as_the_loader_steps_shows_whole_at_once() {
    let release_preview = hold_at(crate::test_seam::At::EmbeddedPreviewStarted);
    let _release_decode = hold_at(crate::test_seam::At::FullOpenDecodeStarting);
    let preview_finished = signal_when_reached(crate::test_seam::At::EmbeddedPreviewFinished);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(
        &mut rt,
        "portrait.dng",
        synthetic_dng_with_preview(3600, 2400, 6, true),
    );
    rt.frame(ONE_FRAME);
    wait_just_short_of_the_first_loader_step(&mut rt);
    assert_eq!(picture_on_stage_size(&rt.state), None);

    drop(release_preview);
    wait_for(&preview_finished, "the early picture is decoded");
    rt.frame(ONE_FRAME);

    assert!(picture_on_stage_size(&rt.state).is_some() && !rt.state.has_preview);
    let faded: Vec<(Option<String>, f32)> = rt
        .elements()
        .into_iter()
        .filter(|e| {
            let key = e.key.as_deref().unwrap_or_default();
            key.starts_with(crate::stage::keys::PREVIEW) && !e.exiting && e.opacity < 0.99
        })
        .map(|e| (e.key, e.opacity))
        .collect();
    assert_eq!(faded, [], "the early picture appears at once");
}

#[test]
fn a_first_render_that_lands_as_the_loader_steps_shows_whole_at_once() {
    let release_render = hold_at(crate::test_seam::At::PreviewRendered);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "kept.png", photo_png());
    rt.frame(ONE_FRAME);
    wait_just_short_of_the_first_loader_step(&mut rt);
    let patience = std::time::Instant::now();
    while !rt.state.session.jobs.rendered.is_pending() {
        assert!(patience.elapsed() < PREVIEW_THREAD_PATIENCE);
        std::thread::sleep(Duration::from_millis(1));
        rt.frame(0.0);
    }
    assert!(!rt.state.has_preview);

    drop(release_render);
    let patience = std::time::Instant::now();
    while rt.state.session.jobs.rendered.is_pending() {
        assert!(patience.elapsed() < PREVIEW_THREAD_PATIENCE);
        std::thread::sleep(Duration::from_millis(1));
    }
    rt.frame(ONE_FRAME);

    assert!(rt.state.has_preview);
    assert_photo_visible_this_frame(&rt, "the frame the first render lands");
}

fn holding_the_original_while_zoomed() -> (Runtime<State>, (f32, f32)) {
    let mut rt = zoomed_to_200_and_settled();
    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.pointer_down(px, py);
    settle_idle_and(&mut rt, "the held original", |s| {
        s.session.original.holding() && s.visible_tiles_fresh(tiles::TileNamespace::Original)
    });
    (rt, (px, py))
}

#[test]
fn edited_tiles_that_land_while_the_original_is_held_do_not_evict_it() {
    let (mut rt, _) = holding_the_original_while_zoomed();
    let on_screen: HashSet<tiles::TileRef> =
        [tiles::TileNamespace::Edited, tiles::TileNamespace::Original]
            .into_iter()
            .flat_map(|ns| current_visible_tiles(&rt.state, ns))
            .collect();
    let margin_tile = rt.state.margin_ring_slots()[0];
    rt.update(|s, _| {
        let room_for_what_is_on_screen = on_screen
            .iter()
            .map(|slot| {
                let tile = s.session.rendered.tiles.get(slot);
                tile.expect("a held view keeps both sets").bytes
            })
            .sum();
        drop(s.session.rendered.tiles.take_the_unprotected(&on_screen));
        s.session
            .rendered
            .tiles
            .set_budget(room_for_what_is_on_screen);
        stage_a_final_tile(s, margin_tile);
        let grid = tiles::TileGrid {
            namespace: margin_tile.namespace,
            crop: margin_tile.crop,
            frame_px: margin_tile.frame_px,
            level: margin_tile.level,
        };
        let drawn = s.session.doc.drawn_version();
        s.commit_a_settled_level(grid, drawn, crate::render::CommitBy::TilesStagedEarlier);
    });
    assert!(
        rt.state.visible_tiles_fresh(tiles::TileNamespace::Original),
        "the original on screen outlives a margin tile that does not fit"
    );
}

#[test]
fn a_fit_refresh_asked_for_while_the_original_is_held_runs_after_the_release() {
    let (mut rt, (px, py)) = holding_the_original_while_zoomed();
    let fits_before = crate::test_seam::fits_applied().len();
    rt.state.session.rendered.a_commit_wants_the_fit_refreshed = true;
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "held with the refresh waiting", idle);
    assert_eq!(crate::test_seam::fits_applied().len(), fits_before);
    rt.pointer_up(px, py);
    settle_idle_and(&mut rt, "the refreshed fit", |_| {
        crate::test_seam::fits_applied().len() > fits_before
    });
}

#[test]
fn a_two_tile_diagonal_pan_asks_for_the_fifteen_tiles_it_uncovered() {
    const TILES_PANNED: f32 = 2.0;
    const PHONE_DEVICE_PX_PER_PT: f32 = 3.0;
    let mut rt = big_opened_at(ImageSize::new(4000, 4000));
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let frame_px = s.session.shown.frame_px;
        let one_to_one = s.zoom().one_to_one_zoom(frame_px);
        let mut zoomed = s.zoom();
        zoomed.zoom_at(one_to_one, zoomed.stage_size().centre(), aspect, frame_px);
        s.set_view(
            zoomed.transform(),
            crate::session::view::How::SettledWithoutRendering,
        );
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed to 1:1 with its margins", idle);
    let visible = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let columns: HashSet<u32> = visible.iter().map(|t| t.tx).collect();
    let rows: HashSet<u32> = visible.iter().map(|t| t.ty).collect();
    assert_eq!((columns.len(), rows.len()), (6, 10));
    let level = visible[0].level;
    crate::test_seam::forget(|seen| {
        matches!(seen, crate::test_seam::Seen::TileBatchSubmitted { .. })
    });
    rt.update(|s, _| {
        let tile_pt = tiles::TILE_PX as f32 / PHONE_DEVICE_PX_PER_PT;
        let aspect = s.preview_aspect();
        let across = TILES_PANNED * tile_pt;
        s.change_view(crate::session::view::How::SettledWithoutRendering, |z| {
            z.set_pan(StagePt::new(across, across), aspect)
        });
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
    });
    assert_eq!(crate::test_seam::tiles_on_screen_submitted_at(level), 15);
}
