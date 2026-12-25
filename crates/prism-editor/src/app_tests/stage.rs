use super::*;
use crate::geometry::ImageSize;
use crate::geometry::StagePt;
use crate::geometry::StageRect;
use crate::session::view::CropSettle;
use prism_core::RenderScale;
use prism_core::param_path;
use prism_core::tool::Caller;

fn max_pan(s: &State) -> [f32; 2] {
    let stage = s.zoom().stage_size();
    let fit = s.zoom().fit_rect(stage, s.preview_aspect());
    [
        ((fit.size.width * s.zoom().zoom - stage.width) * 0.5).max(0.0),
        ((fit.size.height * s.zoom().zoom - stage.height) * 0.5).max(0.0),
    ]
}

#[test]
fn slider_single_tap_relative_drag_and_off_thumb_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    let path = param_path!("tone.exposure").clone();
    rt.update(|s, _| set_param(s, id, &path, 1.5, Progress::Completed));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);

    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    let off_x = cx - 80.0;
    let on_x = cx + 80.0;

    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.4).abs() < 1e-4,
        "left tap steps down one 0.1 EV notch"
    );
    rt.pointer_down(on_x, cy);
    rt.pointer_up(on_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.5).abs() < 1e-4,
        "right tap steps up one notch"
    );

    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_move(off_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    let mid = current_scalar(&rt.state, id, &path).expect("moved value");
    assert!(
        mid > 1.5,
        "dragging right from left of thumb moves relatively upward from +1.5, got {mid}"
    );
    rt.pointer_up(off_x + 40.0, cy);
    settle(&mut rt, "drag settled", idle);
    let after_drag = current_scalar(&rt.state, id, &path).expect("final drag value");
    assert!((after_drag - mid).abs() < 1e-4);

    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    let after_first = current_scalar(&rt.state, id, &path).expect("first tap value");
    assert!(
        (after_first - (after_drag - 0.1)).abs() < 1e-4,
        "first tap of an off-thumb double-tap nudges one notch: {after_first} vs {after_drag}"
    );
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    settle(&mut rt, "off-thumb double-tap steps", idle);
    let after_second = current_scalar(&rt.state, id, &path).expect("second tap value");
    assert!(
        (after_second - (after_drag - 0.2)).abs() < 1e-4,
        "second tap off-thumb nudges a second notch instead of resetting: {after_second} vs {after_drag}"
    );

    let slider_k = param_key(id, &path);
    let slider_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(slider_k.as_str()))
        .unwrap()
        .rect;
    let thumb_t = (after_second - (-5.0)) / 10.0;
    let thumb_x = slider_rect[0] + thumb_t * slider_rect[2];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, cy);
        rt.pointer_up(thumb_x, cy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "thumb double-tap reset", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "double-tap on thumb resets to schema default"
    );
}

#[test]
fn pinch_zoom_pan_double_tap_and_reset_button() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    let eng = rt.state.engine.cloned().unwrap();
    let initial_proxies = eng.debug_stats().proxy_builds;
    rt.frame(0.0);
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_none(),
        "reset-zoom button hidden at fit"
    );
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    let gen_before_pinch = rt.state.preview_asks.current().0;
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 75.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 75.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom().zoom > 1.8,
        "pinch zoomed in: {}",
        rt.state.zoom().zoom
    );
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before_pinch,
        "no engine/tile render scheduled mid-pinch"
    );
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_none(),
        "the reset-zoom button waits for the pinch to end: zooming past Fit mid-pinch rebuilds nothing"
    );
    rt.touch(2, TouchPhase::Ended, px + 75.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 75.0, py, 0.05);
    settle(&mut rt, "final pinch tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_some(),
        "reset-zoom button visible once the pinch zoomed in"
    );
    let vis_before = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis_before.is_empty(), "visible pyramid tiles rendered");
    let min_u_before = vis_before
        .iter()
        .map(|slot| rt.state.session.rendered.tiles.get(slot).unwrap().uv.u0)
        .fold(f32::INFINITY, f32::min);
    let max_u_before = vis_before
        .iter()
        .map(|slot| rt.state.session.rendered.tiles.get(slot).unwrap().uv.u1)
        .fold(0.0f32, f32::max);
    assert!(
        (max_u_before - min_u_before) < 0.85,
        "only the visible pyramid tiles were rendered: {min_u_before}..{max_u_before}"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        initial_proxies,
        "zoomed pyramid tile rendering must not rebuild the full-frame fit proxy"
    );

    let pan_before = rt.state.zoom().pan;
    let uv_before = rt.state.zoom().visible_uv(rt.state.preview_aspect());
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 60.0, py + 25.0);
    rt.pointer_up(px + 60.0, py + 25.0);
    settle(&mut rt, "pan tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        (rt.state.zoom().pan.x - pan_before.x).abs() > 10.0,
        "one-finger drag panned horizontally: {:?} -> {:?}",
        pan_before,
        rt.state.zoom().pan
    );
    let uv_after = rt.state.zoom().visible_uv(rt.state.preview_aspect());
    assert!(
        uv_after.u0 < uv_before.u0,
        "panning right shifted visible UV left: {:?} -> {:?}",
        uv_before,
        uv_after
    );

    tap(&mut rt, crate::stage::keys::RESET_ZOOM);
    settle(&mut rt, "reset zoom", idle);
    assert!(!rt.state.zoom().is_zoomed());
    rt.frame(0.0);
    assert!(rt.find(crate::stage::keys::RESET_ZOOM).is_none());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))),
        "no tile elements mounted at fit"
    );

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert!(rt.state.zoom().is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(
        !rt.state.zoom().is_zoomed(),
        "second double-tap returned to fit"
    );
}

#[test]
fn rotating_while_zoomed_rebuilds_the_tile_for_the_new_frame() {
    let mut rt = big_opened();
    let id = open_geometry_tab(&mut rt);
    let rotate90 = param_path!("crop.rotate90").clone();

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(3.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.session.shown.frame_px;

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rotate90,
            ParamValue::Enum("90".into()),
            Progress::Completed,
        )
    });
    settle(&mut rt, "rotated while zoomed", |s| {
        idle(s)
            && s.session.shown.frame_px != before
            && s.session.shown.base_frame_px == s.session.shown.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    assert_eq!(
        rt.state.session.shown.frame_px,
        ImageSize::new(before.height, before.width),
        "rotate 90° swaps the output frame"
    );
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis.is_empty());
    for slot in &vis {
        assert!(
            rt.state.session.rendered.tiles.get(slot).is_some(),
            "fresh rotated tile"
        );
        assert_eq!(slot.frame_px, rt.state.session.shown.frame_px);
    }
    let max = max_pan(&rt.state);
    assert!(
        rt.state.zoom().pan.x <= max[0] + 1e-3 && rt.state.zoom().pan.y <= max[1] + 1e-3,
        "pan re-clamped for the new aspect: {:?} within {max:?}",
        rt.state.zoom().pan
    );
}

#[test]
fn opening_geometry_while_zoomed_refreshes_the_base_and_tile() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("crop.straighten"),
            6.0,
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            param_path!("crop.rect"),
            ParamValue::Rect(Rect::new(Pt::new(0.3, 0.3), Pt::new(0.7, 0.7))),
            Progress::Completed,
        );
    });
    settle(&mut rt, "cropped", idle);
    close_panel(&mut rt);
    settle(&mut rt, "cropped preview", idle);
    let cropped_frame = rt.state.session.shown.frame_px;

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(3.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed crop", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "uncropped base and tiles", |s| {
        idle(s)
            && crop_view(s) == Some(CropView::Crop(id))
            && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
            && s.zoom().is_zoomed()
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let eng = rt.state.engine.cloned().unwrap();
    let mut uncropped = rt.state.session.doc.rec().cloned().unwrap();
    edit_behind_the_apps_back(&mut uncropped, |rec| {
        *rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry()) = rt
            .state
            .cropping_tool(id)
            .unwrap()
            .uncropped(
                Caller::Gesture,
                rt.state.find_instance(id).unwrap().params(),
            )
            .defined()
            .unwrap()
            .unwrap()
    });
    let want_frame = eng
        .render_size(
            Caller::Plan,
            &uncropped,
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap();
    assert_eq!(
        rt.state.session.shown.frame_px,
        ImageSize::new(want_frame.w, want_frame.h),
        "the uncropped frame replaced the cropped one"
    );
    assert_ne!(
        rt.state.session.shown.frame_px, cropped_frame,
        "the crop did change the frame"
    );
    let base_aspect = rt
        .state
        .preview
        .with_rgba(|w, h, _| w as f32 / h as f32)
        .unwrap();
    let frame_aspect = want_frame.w as f32 / want_frame.h as f32;
    assert!(
        (base_aspect - frame_aspect).abs() < 1e-2,
        "the fit base was refreshed for the uncropped frame: {base_aspect} vs {frame_aspect}"
    );
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis.is_empty());
    for slot in &vis {
        assert!(
            rt.state.session.rendered.tiles.get(slot).is_some(),
            "uncropped tile"
        );
        assert_eq!(slot.frame_px, rt.state.session.shown.frame_px);
    }
}

#[test]
fn panning_before_the_rotated_fit_lands_still_refreshes_the_base() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let rotate90 = param_path!("crop.rotate90").clone();
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(3.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.session.shown.frame_px;

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rotate90,
            ParamValue::Enum("90".into()),
            Progress::Completed,
        );
        assert!(
            s.session.jobs.rendered.in_flight(),
            "fit refresh started immediately"
        );
        assert_eq!(
            s.session.shown.frame_px, before,
            "frame_px waits for the new fit base"
        );
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(20.0, 10.0), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "base refreshed for the rotated frame", |s| {
        idle(s)
            && s.session.shown.frame_px == ImageSize::new(before.height, before.width)
            && s.session.shown.base_frame_px == s.session.shown.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        rt.state.session.shown.frame_px,
        ImageSize::new(before.height, before.width)
    );
    assert_eq!(
        rt.state.session.shown.base_frame_px,
        rt.state.session.shown.frame_px
    );
    let (w, h) = rt.state.preview.with_rgba(|w, h, _| (w, h)).unwrap();
    let want = before.height as f32 / before.width as f32;
    assert!(
        (w as f32 / h as f32 - want).abs() < 0.05,
        "the fit base has the rotated shape: {w}x{h}, want aspect {want}"
    );
}

#[test]
fn panning_before_the_crop_view_fit_lands_still_shows_the_overlay() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    close_panel(&mut rt);
    settle(&mut rt, "cropped preview", idle);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(3.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    rt.update(|s, _| {
        tap_tool(s, &ToolId::new("bitmvk.geometry"));
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(25.0, 10.0), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render_fit(Quality::Final);
        s.render(Quality::Final);
    });
    settle(
        &mut rt,
        "crop-view base lands despite the superseded fit",
        |s| {
            idle(s)
                && crop_view(s) == Some(CropView::Crop(id))
                && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
        },
    );
    rt.frame(0.0);
    assert!(
        rt.find(&crate::widgets::keys::on_canvas(id)).is_some(),
        "the crop overlay must appear after the pan won the race"
    );
}

#[test]
fn disabling_geometry_hides_its_crop_view_and_overlay() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    rt.frame(0.0);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert!(rt.find(&crate::widgets::keys::on_canvas(id)).is_some());

    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "geometry disabled", idle);
    assert_eq!(crop_view(&rt.state), None, "a disabled crop has no overlay");
    rt.frame(0.0);
    assert!(
        rt.find(&crate::widgets::keys::on_canvas(id)).is_none(),
        "the on-canvas box is hidden with the disabled tool"
    );
}

#[test]
fn reopening_an_unedited_pending_geometry_starts_on_crop_and_rotate() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.geometry")));
    rt.frame(0.0);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending geometry")
        .id();
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    assert_eq!(
        rt.state.session.picks.tab(id),
        Some(1),
        "Geometry tab is open"
    );

    close_panel(&mut rt);
    rt.frame(0.0);
    assert!(rt.state.session.doc.pending().is_none());
    assert!(
        rt.state.session.picks.tab(id).is_none(),
        "closing the unedited pending tool drops its tab choice"
    );

    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.geometry")));
    rt.frame(0.0);
    let reopened = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending geometry again")
        .id();
    assert_ne!(
        reopened, id,
        "a pending tool reserves a fresh id each time it opens"
    );
    let straighten = param_path!("crop.straighten").clone();
    let rotate = param_path!("geometry.rotate").clone();
    assert_eq!(rt.state.session.picks.tab(reopened).unwrap_or(0), 0);
    assert!(rt.find(&param_key(reopened, &straighten)).is_some());
    assert!(
        rt.find(&param_key(reopened, &rotate)).is_none(),
        "Crop & Rotate is the open tab again"
    );
}

#[test]
fn pan_stays_clamped_when_the_panel_toggles() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "panel open", idle);
    let open_stage = rt.state.zoom().stage_size();

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(6.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(0.0, 1e6), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed to the bottom", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let open_max = max_pan(&rt.state);
    assert!(
        open_max[1] > 1.0 && (rt.state.zoom().pan.y - open_max[1]).abs() < 1e-3,
        "pan reached the open-panel bottom limit: {:?} / {open_max:?}",
        rt.state.zoom().pan
    );

    close_panel(&mut rt);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let closed_stage = rt.state.zoom().stage_size();
    assert!(
        closed_stage.height > open_stage.height + 1.0,
        "closing the panel grew the stage: {open_stage:?} -> {closed_stage:?}"
    );
    let closed_max = max_pan(&rt.state);
    assert!(
        closed_max[1] < open_max[1] - 1.0,
        "the closed stage has a lower allowed pan: {open_max:?} -> {closed_max:?}"
    );
    assert!(
        (rt.state.zoom().pan.y - closed_max[1]).abs() < 1e-3,
        "pan re-clamped after the panel closed: {:?} / {closed_max:?}",
        rt.state.zoom().pan
    );
}

#[test]
fn on_canvas_handles_map_correctly_when_zoomed_and_panned() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let rect_path = param_path!("crop.rect").clone();
    let eng = rt.state.engine.cloned().unwrap();
    let frame = eng
        .tool_ctx(Caller::Plan, rt.state.session.doc.rec().unwrap(), id)
        .unwrap()
        .frame;
    let start_rect = Rect::new(
        Pt::new(frame.width() * 0.35, frame.height() * 0.35),
        Pt::new(frame.width() * 0.75, frame.height() * 0.75),
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(start_rect),
            Progress::Completed,
        )
    });
    settle(&mut rt, "initial crop", idle);
    rt.frame(0.0);

    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.session.shown.frame_px;
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(2.5, stage.centre(), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(20.0, -10.0), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", idle);
    rt.frame(0.0);

    let (pcx, pcy) = rt
        .find(crate::stage::keys::PREVIEW)
        .expect("preview centre");
    let crate::geometry::StageSize {
        width: ow,
        height: oh,
    } = rt.state.zoom().stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt
        .state
        .zoom()
        .image_rect(crate::geometry::StageSize::new(ow, oh), aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local.x, oy + handle_local.y);

    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.pointer_up(hx + 40.0, hy + 20.0);
    settle(&mut rt, "zoomed handle drag", idle);
    let Some(ParamValue::Rect(moved_rect)) = current_value(&rt.state, id, &rect_path).cloned()
    else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 40.0 / img.size.width * frame.width();
    let expected_y = start_rect.min.y + 20.0 / img.size.height * frame.height();
    assert!(
        (moved_rect.min.x - expected_x).abs() < 1e-3
            && (moved_rect.min.y - expected_y).abs() < 1e-3,
        "handle mapped accurately while zoomed+panned: got {:?}, expected ({expected_x}, {expected_y})",
        moved_rect.min
    );
}

#[test]
fn crop_handle_drag_updates_rect_and_output_size() {
    let mut rt = opened();
    let full_w = preview_width(&rt.state);
    let eng = rt.state.engine.cloned().unwrap();

    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.geometry")));
    rt.frame(0.0);
    rt.frame(1.0);
    rt.frame(0.0);
    settle(&mut rt, "uncropped base", idle);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending geometry")
        .id();
    let rect_path = param_path!("crop.rect").clone();
    let aspect_path = param_path!("crop.aspect").clone();
    let rot90_path = param_path!("crop.rotate90").clone();

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt
        .find(crate::stage::keys::PREVIEW)
        .expect("preview centre");
    let crate::geometry::StageSize {
        width: ow,
        height: oh,
    } = rt.state.zoom().stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ow, oh),
        rt.state.preview_aspect(),
    );

    let br = widgets::image_to_local(frame.max, frame, img);
    let (hx, hy) = (ox + br.x - 2.0, oy + br.y - 2.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx - 60.0, hy - 40.0);
    rt.pointer_up(hx - 60.0, hy - 40.0);
    settle(&mut rt, "br handle drag", idle);

    assert!(
        rt.state.session.doc.pending().is_none(),
        "drag promoted pending geometry"
    );
    assert_eq!(rt.state.open_committed_tool(), Some(id));
    let Some(ParamValue::Rect(r1)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after br drag");
    };
    assert!(
        r1.min.x.abs() < 1e-4 && r1.min.y.abs() < 1e-4,
        "dragging bottom-right corner keeps top-left anchor fixed: {r1:?}"
    );
    assert!(
        r1.max.x < frame.max.x - 0.05 && r1.max.x > 0.2,
        "bottom-right x moved inward without collapsing: {r1:?}"
    );
    assert!(
        r1.max.y < frame.max.y - 0.03 && r1.max.y > 0.1,
        "bottom-right y moved inward without collapsing: {r1:?}"
    );
    let out1 = eng
        .render_size(
            Caller::Plan,
            rt.state.session.doc.rec().unwrap(),
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap();
    assert!(
        out1.w < 320 && out1.h < 200 && out1.w > 60 && out1.h > 40,
        "rendered output size shrank to match crop: {out1:?}"
    );
    assert_eq!(
        preview_width(&rt.state),
        full_w,
        "Crop & Rotate keeps showing the uncropped photo under the box"
    );

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &aspect_path,
            ParamValue::Enum("1_1".into()),
            Progress::Completed,
        );
    });
    settle(&mut rt, "1:1 aspect", idle);
    rt.frame(0.0);

    let eff_tl = Pt::new((1.0 - frame.height()) * 0.5, 0.0);
    let img2 = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ow, oh),
        rt.state.preview_aspect(),
    );
    let tl = widgets::image_to_local(eff_tl, frame, img2);
    let (tx, ty) = (ox + tl.x, oy + tl.y);
    rt.frame(1.0);
    rt.pointer_down(tx, ty);
    rt.pointer_move(tx + 30.0, ty + 10.0);
    rt.pointer_up(tx + 30.0, ty + 10.0);
    settle(&mut rt, "1:1 tl drag", idle);

    let Some(ParamValue::Rect(r2)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after 1:1 drag");
    };
    assert!(
        (r2.width() - r2.height()).abs() < 1e-3,
        "1:1 aspect lock kept dragged crop square: {r2:?}"
    );
    let out2 = eng
        .render_size(
            Caller::Plan,
            rt.state.session.doc.rec().unwrap(),
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap();
    assert!(
        (out2.w as i32 - out2.h as i32).abs() <= 1 && out2.w < 200,
        "rendered output is square and smaller than 200px: {out2:?}"
    );

    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &aspect_path,
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &rot90_path,
            ParamValue::Enum("90".into()),
            Progress::Completed,
        );
    });
    settle(&mut rt, "rotate 90", idle);
    rt.frame(0.0);

    let pre_rot = Rect::new(Pt::new(0.0, 0.0), Pt::new(200.0 / 320.0, 1.0));
    let img3 = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ow, oh),
        rt.state.preview_aspect(),
    );
    let br3 = widgets::image_to_local(pre_rot.max, pre_rot, img3);
    let (bx, by) = (ox + br3.x - 2.0, oy + br3.y - 2.0);
    rt.frame(1.0);
    rt.pointer_down(bx, by);
    rt.pointer_move(bx - 30.0, by - 40.0);
    rt.pointer_up(bx - 30.0, by - 40.0);
    settle(&mut rt, "rotated br drag", idle);

    let Some(ParamValue::Rect(r3)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after rotated drag");
    };
    assert!(
        r3.max.x < pre_rot.max.x - 0.03 && r3.max.y < pre_rot.max.y - 0.05,
        "handle mapped in post-rotate pre_crop_frame: {r3:?}"
    );
    let out3 = eng
        .render_size(
            Caller::Plan,
            rt.state.session.doc.rec().unwrap(),
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap();
    assert!(
        out3.w < 200 && out3.h < 320,
        "rotated cropped output shrank below 200×320: {out3:?}"
    );
}

#[test]
fn dragging_straighten_updates_the_geometry_rotate_slider() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.geometry")));
    rt.frame(0.0);
    past_stage_motion(&mut rt);
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending geometry")
        .id();
    let straighten = param_path!("crop.straighten").clone();
    let rotate = param_path!("geometry.rotate").clone();
    let scale = param_path!("geometry.scale").clone();

    assert!(
        rt.find(&param_key(id, &rotate)).is_none(),
        "crop & Rotate is the first tab: its Straighten slider shows, Geometry's sliders don't"
    );
    let panel = element_rect(&rt, crate::chrome::keys::PANEL);
    let slider = element_rect(&rt, &param_key(id, &straighten));
    let (px, py) = (panel[0] + panel[2] * 0.5, panel[1] + panel[3] * 0.5);
    rt.wheel_xy(
        px,
        py,
        0.0,
        (panel[1] + panel[3]) - (slider[1] + slider[3]) - 16.0,
    );
    rt.frame(1.0);
    let (cx, cy) = rt
        .find(&param_key(id, &straighten))
        .expect("Straighten slider");
    assert!(
        cy < panel[1] + panel[3],
        "Straighten scrolled into view: {cy}"
    );
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 40.0, cy);
    rt.frame(1.0 / 60.0);
    let mid = current_scalar(&rt.state, id, &straighten).expect("dragged");
    assert!(mid > 0.0, "dragging right tilts clockwise: {mid}");
    assert_eq!(
        current_scalar(&rt.state, id, &rotate),
        Some(mid),
        "every drag step writes Geometry › Rotate too"
    );
    rt.pointer_up(cx + 40.0, cy);
    settle(&mut rt, "straighten released", idle);
    let angle = current_scalar(&rt.state, id, &straighten).unwrap();
    assert_eq!(current_scalar(&rt.state, id, &rotate), Some(angle));
    let zoom = current_scalar(&rt.state, id, &scale).unwrap();
    assert_eq!(zoom, 100.0, "Constrain crop waits for the Geometry tab");

    rt.wheel_xy(px, py, 0.0, 2000.0);
    rt.frame(1.0);
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    rt.frame(0.0);
    assert!(rt.find(&param_key(id, &straighten)).is_none());
    assert!(rt.find(&param_key(id, &rotate)).is_some(), "Rotate slider");
    settle(&mut rt, "left the crop view", idle);
    let constrain = param_path!("geometry.constrain").clone();
    assert_eq!(
        current_value(&rt.state, id, &constrain).cloned(),
        Some(ParamValue::Bool(false)),
        "leaving with the tilt's white corners in the box turns Constrain off"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for want in [
        crate::value_format::ValueFormat::of(ParamUnit::Degrees, (-45.0, 45.0), 0.0).label(angle),
        crate::value_format::ValueFormat::of(ParamUnit::Percent, (0.0, 100.0), 0.0).label(zoom),
    ] {
        assert!(
            texts.contains(&want),
            "Geometry tab shows {want}: {texts:?}"
        );
    }
}

#[test]
fn the_crop_box_maps_onto_the_uncropped_preview() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    rt.update(|s, _| {
        let path = |k: &str| param_path!("crop").clone().field(k);
        set_param(s, id, &path("straighten"), 10.0, Progress::Completed);
        set_param_value(
            s,
            id,
            &path("aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("rect"),
            ParamValue::Rect(crop),
            Progress::Completed,
        );
    });
    settle(&mut rt, "cropped", idle);
    rt.frame(0.0);
    settle(&mut rt, "crop view render", idle);
    let eng = rt.state.engine.cloned().unwrap();
    let cropped = eng
        .render_size(
            Caller::Plan,
            rt.state.session.doc.rec().unwrap(),
            RenderRequest::full(RenderScale::SOURCE),
        )
        .unwrap();
    assert_eq!(
        (cropped.w, cropped.h),
        (160, 128),
        "the edit itself is cropped"
    );

    assert_eq!(
        crop_view(&rt.state),
        Some(CropView::Crop(id)),
        "crop & Rotate open: the preview is the straightened photo without the crop"
    );
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let crate::geometry::StageSize {
        width: ow,
        height: oh,
    } = rt.state.zoom().stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ow, oh),
        rt.state.preview_aspect(),
    );

    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl.x, oy + tl.y);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 10.0, hy + 6.0);
    rt.update(|s, _| s.session.shown.frame_px = ImageSize::new(200, 320));
    rt.pointer_move(hx + 20.0, hy + 12.0);
    rt.pointer_up(hx + 20.0, hy + 12.0);
    settle(&mut rt, "corner drag", idle);
    let Some(ParamValue::Rect(r)) = current_value(&rt.state, id, param_path!("crop.rect")).cloned()
    else {
        panic!("crop rect");
    };
    let want = Pt::new(
        crop.min.x + 20.0 / img.size.width * frame.width(),
        crop.min.y + 12.0 / img.size.height * frame.height(),
    );
    assert!(
        (r.min.x - want.x).abs() < 1e-3 && (r.min.y - want.y).abs() < 1e-3,
        "the grabbed corner followed the pointer: {r:?} vs {want:?}"
    );
    assert_eq!(r.max, crop.max, "the opposite corner stayed");

    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    rt.frame(0.0);
    settle(&mut rt, "geometry tab render", idle);
    assert_eq!(crop_view(&rt.state), None);
    assert!(
        rt.state.session.shown.frame_px.width < 320,
        "{:?}",
        rt.state.session.shown.frame_px
    );
}

#[test]
fn edits_and_zoom_show_no_status_bar_or_spurious_toasts() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    assert!(rt.find("status").is_none(), "status bar removed");
    assert!(rt.state.toasts.shown().is_none());

    let check_clean = |rt: &Runtime<State>, ctx: &str| {
        assert!(
            rt.find("status").is_none(),
            "{ctx}: status bar must stay absent"
        );
        assert!(
            rt.state.toasts.shown().is_none(),
            "{ctx}: unexpected toast {:?}",
            rt.state.toasts.shown()
        );
    };

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    check_clean(&rt, "immediately after add_tool");
    settle_checking(&mut rt, "exposure added", idle, |rt, i| {
        check_clean(rt, &format!("add_tool frame {i}"));
    });
    let id = rt.state.open_committed_tool().expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            0.8,
            Progress::GestureStep,
        );
    });
    check_clean(&rt, "interactive edit requested");
    settle_checking(&mut rt, "interactive edit", is_drag_frame, |rt, i| {
        check_clean(rt, &format!("interactive frame {i}"))
    });
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.1,
            Progress::Completed,
        );
    });
    check_clean(&rt, "final edit requested");
    settle_checking(&mut rt, "final edit", idle, |rt, i| {
        check_clean(rt, &format!("final frame {i}"));
    });

    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 80.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 80.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    check_clean(&rt, "during pinch");
    rt.touch(2, TouchPhase::Ended, px + 80.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 80.0, py, 0.05);
    settle_checking(&mut rt, "pinch final", idle, |rt, i| {
        check_clean(rt, &format!("pinch frame {i}"));
    });

    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 40.0, py);
    rt.frame(1.0 / 60.0);
    check_clean(&rt, "during pan");
    rt.pointer_up(px + 40.0, py);
    settle_checking(&mut rt, "pan final", idle, |rt, i| {
        check_clean(rt, &format!("pan frame {i}"));
    });

    tap(&mut rt, crate::stage::keys::RESET_ZOOM);
    check_clean(&rt, "after reset-zoom");
    settle_checking(&mut rt, "reset-zoom final", idle, |rt, i| {
        check_clean(rt, &format!("reset-zoom frame {i}"));
    });
}

#[test]
fn press_and_hold_while_zoomed_shows_same_roi_with_only_geometry_enabled() {
    let mut rt = big_opened();
    rt.update(|s, _| {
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
    settle(&mut rt, "geometry + exposure", idle);
    close_panel(&mut rt);
    settle(&mut rt, "panel closed", idle);

    let eng = rt.state.engine.cloned().unwrap();
    let zrec =
        crate::session::original::original_zoomed_record(&eng, rt.state.session.doc.rec().unwrap());
    for entry in zrec.stack() {
        if let StackEntry::Tool(i) = entry {
            let is_geom = eng
                .registry()
                .tool(i.tool())
                .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)));
            assert_eq!(
                i.enabled(),
                is_geom,
                "tool {} enabled={}",
                i.tool(),
                i.enabled()
            );
        }
    }

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "zoomed tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let rec_before = rt.state.session.doc.rec().cloned();
    let gen_before = rt.state.preview_asks.current().0;
    let edited_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!edited_slots.is_empty());
    let edited_tile_bytes: Vec<Vec<u8>> = edited_slots
        .iter()
        .map(|slot| {
            rt.state
                .session
                .rendered
                .tiles
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap()
        })
        .collect();

    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "zoomed hold warmup");
    }
    assert!(rt.state.session.original.holding());
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_some());
    assert!(rt.state.toasts.shown().is_none());

    settle_checking(
        &mut rt,
        "zoomed original tiles",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("zoomed original settle {step}")),
    );
    let orig_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Original);
    assert_eq!(
        orig_slots.len(),
        edited_slots.len(),
        "zoomed original covers the exact same visible tiles"
    );
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    for (i, slot) in orig_slots.iter().enumerate() {
        let orig_tile = rt.state.session.rendered.tiles.get(slot).unwrap();
        assert_eq!(
            slot.frame_px, rt.state.session.shown.frame_px,
            "zoomed original keeps the geometry frame"
        );
        let orig_bytes = orig_tile.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap();
        assert_eq!(orig_bytes.len(), edited_tile_bytes[i].len());
        assert!(
            mean(&edited_tile_bytes[i]) > mean(&orig_bytes) + 30.0,
            "zoomed original tile {i} disables exposure ({} vs {})",
            mean(&orig_bytes),
            mean(&edited_tile_bytes[i])
        );
    }

    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert!(
        !rt.state
            .session
            .rendered
            .tiles
            .iter()
            .any(|(slot, _)| slot.namespace == tiles::TileNamespace::Original),
        "original zoomed tiles cleared on release"
    );
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    assert_photo_visible_this_frame(&rt, "immediately after zoomed hold release");
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before,
        "release must not trigger a new render"
    );
    assert!(!rt.state.session.jobs.rendered.is_pending());
    assert!(!rt.state.tile_worker.is_busy());
    for (i, slot) in edited_slots.iter().enumerate() {
        assert_eq!(
            rt.state
                .session
                .rendered
                .tiles
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap(),
            edited_tile_bytes[i]
        );
    }
    assert_eq!(rt.state.session.doc.rec().cloned(), rec_before);
}

#[test]
fn press_and_hold_on_crop_handle_is_a_drag_not_a_hold() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let rect_path = param_path!("crop.rect").clone();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(crop),
            Progress::Completed,
        );
    });
    settle(&mut rt, "crop set", idle);
    rt.frame(1.0 / 60.0);

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let crate::geometry::StageSize {
        width: ow,
        height: oh,
    } = rt.state.zoom().stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ow, oh),
        rt.state.preview_aspect(),
    );
    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl.x, oy + tl.y);

    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.session.original.holding(),
            "holding a crop handle must never trigger show-original"
        );
    }
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    rt.pointer_move(hx + 20.0, hy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    rt.pointer_up(hx + 20.0, hy + 10.0);
    settle(&mut rt, "crop handle drag", idle);
    let Some(ParamValue::Rect(after)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect");
    };
    assert!(
        after.min.x > crop.min.x + 0.01 && after.min.y > crop.min.y + 0.01,
        "handle drag moved the crop corner: {crop:?} -> {after:?}"
    );

    settle(&mut rt, "reframed", idle);
    let (pcx, pcy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(pcx, pcy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "hold on crop background");
    }
    assert!(
        !rt.state.session.original.holding(),
        "a hold in the crop view does nothing"
    );
    assert!(rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none());
    rt.pointer_up(pcx, pcy);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
}

#[test]
fn zoom_clamps_at_3200_percent_and_pill_shows_real_percentage() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.session.shown.frame_px;
    let stage = rt.state.zoom().stage_size();
    let centre = [stage.width * 0.5, stage.height * 0.5];

    rt.update(|s, _| {
        let z1600 = s.zoom().one_to_one_zoom(frame_px) * 16.0;
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z1600, StagePt::of_array(centre), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom().display_percent(frame_px), 1600);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("1600% · Fit")),
        "reset pill must show real 1600% zoom"
    );

    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for round in 0..4 {
        let t0 = 1.0 + round as f64;
        let id1 = (round * 2 + 1) as u64;
        let id2 = id1 + 1;
        rt.touch(id1, rune::TouchPhase::Started, px - 15.0, py, t0);
        rt.touch(id2, rune::TouchPhase::Started, px + 15.0, py, t0 + 0.01);
        rt.touch(id1, rune::TouchPhase::Moved, px - 150.0, py, t0 + 0.02);
        rt.touch(id2, rune::TouchPhase::Moved, px + 150.0, py, t0 + 0.03);
        rt.touch(id2, rune::TouchPhase::Ended, px + 150.0, py, t0 + 0.04);
        rt.touch(id1, rune::TouchPhase::Ended, px - 150.0, py, t0 + 0.05);
        rt.frame(1.0 / 60.0);
    }
    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(1e6, StagePt::of_array(centre), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "3200% tiles", idle);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom().display_percent(frame_px),
        3200,
        "zoom must clamp at 3200%"
    );
    assert!(
        (rt.state.zoom().pixel_scale(frame_px) - 32.0).abs() < 1e-3,
        "pixel_scale clamped at 32.0 (got {})",
        rt.state.zoom().pixel_scale(frame_px)
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("3200% · Fit")),
        "reset pill must show 3200% · Fit"
    );

    for [dx, dy] in [[1e7, 1e7], [-1e7, -1e7], [1e7, -1e7], [-1e7, 1e7]] {
        rt.update(|s, _| {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(dx, dy), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        });
        let max = max_pan(&rt.state);
        assert!(
            rt.state.zoom().pan.x.abs() <= max[0] + 1e-2
                && rt.state.zoom().pan.y.abs() <= max[1] + 1e-2,
            "pan clamped at 3200%: {:?} within {max:?}",
            rt.state.zoom().pan
        );
        let uv = rt.state.zoom().visible_uv(aspect);
        assert!(
            uv.u0 >= 0.0
                && uv.v0 >= 0.0
                && uv.u1 <= 1.0
                && uv.v1 <= 1.0
                && uv.u1 >= uv.u0
                && uv.v1 >= uv.v0,
            "visible_uv stays valid at 3200% corner: {uv:?}"
        );
    }

    tap(&mut rt, crate::stage::keys::RESET_ZOOM);
    settle(&mut rt, "reset from 3200%", idle);
    assert!(!rt.state.zoom().is_zoomed());
    assert_photo_visible_this_frame(&rt, "after reset from 3200%");

    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert_eq!(
        rt.state.zoom().display_percent(frame_px),
        100,
        "double-tap from fit still targets 100%"
    );
}

#[test]
fn above_100_percent_renders_nothing_new_and_uses_nearest_sampling() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.open_committed_tool().expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.2,
            Progress::Completed,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.session.shown.frame_px;
    let stage = rt.state.zoom().stage_size();
    let centre = [stage.width * 0.5, stage.height * 0.5];
    let pyramid = tiles::Pyramid::new(frame_px);

    let tile_nearest_flags = |rt: &Runtime<State>| -> Vec<bool> {
        let els = rt.elements();
        let preview_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW) && !e.exiting)
            .expect("preview element");
        let s = rt.window_scale();
        let pr = preview_el.rect.map(|v| v * s);
        let fit_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW_FIT) && !e.exiting)
            .expect("preview-fit element");
        let fr = fit_el.rect.map(|v| v * s);
        let frame = crate::gpu_image::FrameFacts::of(&rt.state);
        rt.effect_slots()
            .filter(|slot| {
                let Some(image) = crate::gpu_image::shown_image(&rt.state, &frame, slot.mark)
                else {
                    return false;
                };
                let r = image.place_in_device_px(slot.rect, slot.data[1] > 0.5);
                let is_fit = (r[0] - fr[0]).abs() < 2.0
                    && (r[1] - fr[1]).abs() < 2.0
                    && (r[2] - fr[2]).abs() < 2.0
                    && (r[3] - fr[3]).abs() < 2.0;
                if is_fit || r[2] < 40.0 * s || r[3] < 40.0 * s {
                    return false;
                }
                r[0] < pr[0] + pr[2]
                    && r[0] + r[2] > pr[0]
                    && r[1] < pr[1] + pr[3]
                    && r[1] + r[3] > pr[1]
            })
            .map(|slot| slot.data[0] > 0.5)
            .collect()
    };

    rt.update(|s, _| {
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(1.2, StagePt::of_array(centre), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0 / 60.0);
    let flags_below = tile_nearest_flags(&rt);
    assert!(
        !flags_below.is_empty(),
        "expected tile instances at level 0"
    );
    assert!(
        flags_below.iter().all(|&near| !near),
        "downscaled tiles below 100% use Linear sampling: {flags_below:?}"
    );

    rt.update(|s, _| {
        let z100 = s.zoom().one_to_one_zoom(frame_px);
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z100, StagePt::of_array(centre), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let jobs_at_100 = crate::test_seam::tile_batches_submitted();
    assert!(jobs_at_100 > 0);
    assert_eq!(
        crate::test_seam::highest_tile_level_submitted(),
        Some(pyramid.max_level)
    );

    for mult in [4.0f32, 16.0, 32.0] {
        rt.update(|s, _| {
            let z = s.zoom().one_to_one_zoom(frame_px) * mult;
            {
                let mut by_hand = s.zoom();
                by_hand.zoom_at(z, StagePt::of_array(centre), aspect, frame_px);
                s.set_view(by_hand.transform(), s.view_how_now());
            }
            s.render(Quality::Interactive);
            s.render(Quality::Final);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            crate::test_seam::tile_batches_submitted(),
            jobs_at_100,
            "zooming to {}% must render NOTHING new",
            (mult * 100.0) as u32
        );
        assert_photo_visible_this_frame(&rt, &format!("{}% nearest", (mult * 100.0) as u32));
        let flags = tile_nearest_flags(&rt);
        assert!(
            !flags.is_empty() && flags.iter().all(|&near| near),
            "tiles at {}% must use Nearest sampling: {flags:?}",
            (mult * 100.0) as u32
        );
    }

    rt.update(|s, _| {
        let z1600 = s.zoom().one_to_one_zoom(frame_px) * 16.0;
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(z1600, StagePt::of_array(centre), aspect, frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        {
            let mut by_hand = s.zoom();
            by_hand.pan_by(crate::geometry::StagePt::new(1e6, 1e6), aspect);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
        s.render(Quality::Final);
    });
    settle(&mut rt, "1600% far corner pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        crate::test_seam::highest_tile_level_submitted(),
        Some(pyramid.max_level),
        "tile requests must never exceed level 1:1"
    );

    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let jobs_before_hold = crate::test_seam::tile_batches_submitted();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.session.original.holding());
    settle(&mut rt, "1600% original hold", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original)
    });
    assert!(crate::test_seam::tile_batches_submitted() > jobs_before_hold);
    assert_eq!(
        crate::test_seam::highest_tile_level_submitted(),
        Some(pyramid.max_level),
        "original tiles at 1600% stay at level 1:1"
    );
    let jobs_after_hold = crate::test_seam::tile_batches_submitted();
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.session.original.holding());
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs_after_hold,
        "releasing hold at 1600% swaps straight back with zero new renders"
    );
}

#[test]
fn high_zoom_draws_no_pixel_grid() {
    use rune::render::KIND_RECT;

    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.session.shown.frame_px;
    let stage = rt.state.zoom().stage_size();
    let centre = [stage.width * 0.5, stage.height * 0.5];
    for mult in [6.0f32, 16.0, 32.0] {
        rt.update(|s, _| {
            let z = s.zoom().one_to_one_zoom(frame_px) * mult;
            {
                let mut by_hand = s.zoom();
                by_hand.zoom_at(z, StagePt::of_array(centre), aspect, frame_px);
                s.set_view(by_hand.transform(), s.view_how_now());
            }
            s.render(Quality::Final);
        });
        settle(&mut rt, "zoom settle", idle);
        rt.frame(1.0 / 60.0);
        let ws = rt.window_scale();
        let pr = element_rect(&rt, crate::stage::keys::PREVIEW).map(|v| v * ws);
        let lines = rt
            .instances
            .iter()
            .filter(|inst| {
                let r = inst.rect;
                inst.params[1] == KIND_RECT
                    && r[0] >= pr[0] - 1.0
                    && r[1] >= pr[1] - 1.0
                    && r[0] + r[2] <= pr[0] + pr[2] + 1.0
                    && r[1] + r[3] <= pr[1] + pr[3] + 1.0
                    && ((r[2] - 1.0).abs() < 0.01 || (r[3] - 1.0).abs() < 0.01)
            })
            .count();
        assert_eq!(
            lines,
            0,
            "no grid lines over the photo at {}%",
            mult * 100.0
        );
    }
}

#[test]
fn on_canvas_handles_hit_test_and_drag_accurately_at_1600_percent() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let rect_path = param_path!("crop.rect").clone();
    let eng = rt.state.engine.cloned().unwrap();
    let frame = eng
        .tool_ctx(Caller::Plan, rt.state.session.doc.rec().unwrap(), id)
        .unwrap()
        .frame;
    rt.frame(0.0);

    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.session.shown.frame_px;
    let stage = rt.state.zoom().stage_size();
    let z1600 = rt.state.zoom().one_to_one_zoom(frame_px) * 16.0;
    let fit = rt.state.zoom().fit_rect(stage, aspect);
    let inset = (stage.width - fit.size.width) * 0.5;
    let w = (stage.width - 2.0 * inset) / (fit.size.width * z1600) * frame.width();
    let h = w * 0.4;
    let c = frame.center();
    let start_rect = Rect::new(
        Pt::new(c.x - w * 0.5, c.y - h * 0.5),
        Pt::new(c.x + w * 0.5, c.y + h * 0.5),
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(start_rect),
            Progress::Completed,
        );
    });
    settle(&mut rt, "1600% crop view", idle);
    rt.frame(0.0);
    let pct = rt
        .state
        .zoom()
        .display_percent(rt.state.session.shown.frame_px);
    assert!((1590..=1610).contains(&pct), "framed at {pct}%");

    let (pcx, pcy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let crate::geometry::StageSize {
        width: ow,
        height: oh,
    } = rt.state.zoom().stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt
        .state
        .zoom()
        .image_rect(crate::geometry::StageSize::new(ow, oh), aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local.x, oy + handle_local.y);

    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 32.0, hy + 16.0);
    rt.pointer_up(hx + 32.0, hy + 16.0);
    settle(&mut rt, "handle drag at 1600%", idle);

    let Some(ParamValue::Rect(moved)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 32.0 / img.size.width * frame.width();
    let expected_y = start_rect.min.y + 16.0 / img.size.height * frame.height();
    let tol = 1e-3 * w;
    assert!(
        (moved.min.x - expected_x).abs() < tol && (moved.min.y - expected_y).abs() < tol,
        "handle drag at 1600% mapped accurately: got {:?}, expected ({expected_x}, {expected_y})",
        moved.min
    );
}

#[test]
fn double_tap_alternates_20_of_20_across_intervals_positions_pinches_and_pans() {
    use rune::TouchPhase;

    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "vignette added", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);

    let (pcx, pcy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let stage = rt.state.zoom().stage_size();
    let mut touch_id: u64 = 100;
    let mut touch_t: f64 = 1.0;

    let intervals_ms = [100u64, 140, 185, 230, 275, 315, 350, 120, 250, 340];
    let offsets: &[(f32, f32)] = &[
        (-80.0, -50.0),
        (75.0, -40.0),
        (-70.0, 55.0),
        (85.0, 45.0),
        (-90.0, 10.0),
        (60.0, -60.0),
        (-45.0, 70.0),
        (95.0, -25.0),
        (-65.0, -65.0),
        (55.0, 65.0),
    ];
    let drifts: &[(f32, f32)] = &[
        (14.0, -10.0),
        (-22.0, 16.0),
        (28.0, 12.0),
        (-18.0, -24.0),
        (30.0, -15.0),
    ];

    let mut expect_zoomed = false;
    assert!(!rt.state.zoom().is_zoomed());

    for round in 0..20usize {
        let interval = intervals_ms[round % intervals_ms.len()] as f64 / 1000.0;
        let (ox, oy) = offsets[round % offsets.len()];
        let (dx2, dy2) = drifts[round % drifts.len()];

        let x1 = (pcx + ox).clamp(pcx - stage.width * 0.4, pcx + stage.width * 0.4);
        let y1 = pcy + oy * 0.5;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        if round == 5 {
            assert!(
                rt.state.zoom().is_zoomed(),
                "round 5 starts zoomed: pan first, then double-tap MUST still return to fit"
            );
            rt.pointer_down(pcx, pcy);
            rt.pointer_move(pcx + 45.0, pcy - 25.0);
            rt.pointer_up(pcx + 45.0, pcy - 25.0);
            rt.frame(1.0 / 60.0);
        }
        if round == 8 {
            let aspect = rt.state.preview_aspect();
            rt.update(|s, _| {
                let mut by_hand = s.zoom();
                by_hand.zoom_at(1.005, stage.centre(), aspect, s.session.shown.frame_px);
                s.set_view(by_hand.transform(), s.view_how_now());
            });
            rt.frame(1.0 / 60.0);
        }
        if round == 11 {
            touch_id += 2;
            let (f1, f2) = (touch_id, touch_id + 1);
            rt.touch(f1, TouchPhase::Started, pcx - 40.0, pcy, touch_t);
            rt.touch(f2, TouchPhase::Started, pcx + 40.0, pcy, touch_t + 0.01);
            rt.touch(f1, TouchPhase::Moved, pcx - 55.0, pcy, touch_t + 0.02);
            rt.touch(f2, TouchPhase::Moved, pcx + 55.0, pcy, touch_t + 0.03);
            rt.touch(f2, TouchPhase::Ended, pcx + 55.0, pcy, touch_t + 0.04);
            rt.touch(f1, TouchPhase::Ended, pcx - 55.0, pcy, touch_t + 0.05);
            touch_t += 0.2;
            rt.frame(1.0 / 60.0);
            assert!(rt.state.zoom().zoom > 1.01);
        }

        if round != 15 {
            rt.frame(0.6);
        }

        let pan_before = rt.state.zoom().pan;

        if round % 2 == 0 {
            touch_id += 2;
            let (t1, t2) = (touch_id, touch_id + 1);
            rt.touch(t1, TouchPhase::Started, x1, y1, touch_t);
            rt.touch(t1, TouchPhase::Moved, x1 + 3.0, y1 - 2.5, touch_t + 0.01);
            rt.touch(t1, TouchPhase::Ended, x1 + 3.0, y1 - 2.5, touch_t + 0.02);
            rt.frame(1.0 / 60.0);
            if expect_zoomed {
                assert_eq!(
                    rt.state.zoom().pan,
                    pan_before,
                    "round {round}: tiny finger jitter during tap 1 must not pan"
                );
            }
            rt.frame(interval);
            touch_t += interval + 0.03;
            rt.touch(t2, TouchPhase::Started, x2, y2, touch_t);
            rt.frame(1.0 / 60.0);
            rt.touch(t2, TouchPhase::Ended, x2, y2, touch_t + 0.02);
            touch_t += 0.05;
            rt.frame(1.0 / 60.0);
        } else {
            rt.pointer_down(x1, y1);
            rt.pointer_up(x1, y1);
            rt.frame(1.0 / 60.0);
            rt.frame(interval);
            rt.pointer_down(x2, y2);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x2, y2);
            rt.frame(1.0 / 60.0);
        }

        expect_zoomed = !expect_zoomed;
        for _ in 0..25 {
            if rt.state.session.view.animation().is_none() {
                break;
            }
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.state.session.view.animation().is_none(),
            "round {round}: zoom animation finished cleanly"
        );
        assert_eq!(
            rt.state.zoom().is_zoomed(),
            expect_zoomed,
            "round {round} (interval={}ms, drift=({dx2},{dy2})): expected zoomed={expect_zoomed}, got zoom={}",
            (interval * 1000.0) as u64,
            rt.state.zoom().zoom
        );
        assert!(
            !rt.state.session.original.holding(),
            "round {round}: double-tap must never trigger press-and-hold Original"
        );
        assert!(
            rt.find(crate::stage::keys::ORIGINAL_BADGE).is_none(),
            "round {round}: original-badge must not appear on double-tap"
        );
        if expect_zoomed {
            let expected_100 = rt
                .state
                .zoom()
                .one_to_one_zoom(rt.state.session.shown.frame_px);
            assert!(
                (rt.state.zoom().zoom - expected_100).abs() < 1e-3,
                "round {round}: double-tap from fit targets 100% ({expected_100}), got {}",
                rt.state.zoom().zoom
            );
        } else {
            assert!(
                (rt.state.zoom().zoom - 1.0).abs() < 1e-4,
                "round {round}: double-tap from zoomed returns cleanly to fit, got {}",
                rt.state.zoom().zoom
            );
        }
    }
}

#[test]
fn zoom_animation_double_tap_and_reset_pill_reach_exact_target_without_per_frame_renders() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let prev_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW))
        .expect("preview")
        .rect;
    let px = prev_rect[0] + prev_rect[2] * 0.5;
    let py = prev_rect[1] + prev_rect[3] * 0.5;
    let anchor = [px + 35.0, py - 20.0];
    let anchor_local = [anchor[0] - prev_rect[0], anchor[1] - prev_rect[1]];
    let aspect = rt.state.preview_aspect();
    let expected_100 = rt
        .state
        .zoom()
        .one_to_one_zoom(rt.state.session.shown.frame_px);
    let (expected_z, expected_pan) = rt.state.zoom().compute_zoom_at(
        expected_100,
        StagePt::of_array(anchor_local),
        aspect,
        rt.state.session.shown.frame_px,
    );

    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.animation().is_some(),
        "double-tap starts smooth zoom animation"
    );
    let gen_after_start = rt.state.preview_asks.current().0;
    let jobs_after_start = crate::test_seam::tile_batches_submitted();

    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_z = rt.state.zoom().zoom;
    assert!(
        mid_z > 1.05 && mid_z < expected_z - 0.05,
        "mid-animation zoom {mid_z} should be smoothly between 1.0 and {expected_z}"
    );
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_after_start,
        "no per-frame render requests during zoom-in animation"
    );
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs_after_start,
        "tiles scheduled once for target view, never per animation frame"
    );

    settle(&mut rt, "double-tap 100% anim + tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!((rt.state.zoom().zoom - expected_z).abs() < 1e-3);
    assert!((rt.state.zoom().pan.x - expected_pan.x).abs() < 1e-2);
    assert!((rt.state.zoom().pan.y - expected_pan.y).abs() < 1e-2);

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.view.animation().is_some(),
        "return to fit animates"
    );
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_back = rt.state.zoom().zoom;
    assert!(
        mid_back > 1.05 && mid_back < expected_z - 0.05,
        "mid-return zoom {mid_back} should smoothly interpolate back to 1.0"
    );
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(!rt.state.zoom().is_zoomed());
    assert_eq!(rt.state.zoom().pan, StagePt::ORIGIN);

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "re-zoomed to 100%", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let (rx, ry) = rt
        .find(crate::stage::keys::RESET_ZOOM)
        .expect("reset-zoom pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.animation().is_some(),
        "reset-zoom pill triggers smooth ease-out animation"
    );
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_none(),
        "reset-zoom pill hides once animating back to fit"
    );
    settle(&mut rt, "reset-zoom anim done", idle);
    assert!(!rt.state.zoom().is_zoomed());
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn zoom_animation_rebakes_when_the_preview_aspect_changes() {
    let mut rt = big_opened();
    rt.frame(1.0);
    let pr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW))
        .expect("preview")
        .rect;
    let anchor = [pr[0] + pr[2] * 0.5 + 120.0, pr[1] + pr[3] * 0.5 - 80.0];
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.view.animation().is_some(),
        "double-tap starts the animation"
    );
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    rt.update(|s, _| {
        let crate::geometry::ImageSize {
            width: w,
            height: h,
        } = s.session.shown.frame_px;
        s.session.shown.frame_px = ImageSize::new(h, w);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.animation().is_some(),
        "animation is still running"
    );

    let stage = rt.state.zoom().stage_size();
    let aspect = rt.state.preview_aspect();
    let laid_out = rt.state.session.view.laid_out();
    let baked = rt.state.zoom().with_zoom_pan(laid_out.zoom, laid_out.pan);
    let br = baked.image_rect(stage, aspect);
    let k = rt.state.zoom_live_scale.get();
    let off = rt.state.zoom_live_offset.get();
    let mapped = [
        stage.width * 0.5 + (br.origin.x + br.size.width * 0.5 - stage.width * 0.5) * k + off[0],
        stage.height * 0.5 + (br.origin.y + br.size.height * 0.5 - stage.height * 0.5) * k + off[1],
    ];
    let want = rt.state.zoom().clamped_pan(aspect);
    assert!(
        (mapped[0] - (stage.width * 0.5 + want.x)).abs() < 0.05
            && (mapped[1] - (stage.height * 0.5 + want.y)).abs() < 0.05,
        "live transform does not match the re-baked baseline: {mapped:?} vs {:?}",
        [stage.width * 0.5 + want.x, stage.height * 0.5 + want.y]
    );
    settle(&mut rt, "aspect-change animation", idle);
}

#[test]
fn double_tap_drag_zooms_about_the_tap_point() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    let under = |rt: &Runtime<State>| {
        let img = rt.state.zoom().image_rect(
            crate::geometry::StageSize::new(stage[2], stage[3]),
            rt.state.preview_aspect(),
        );
        [
            (anchor[0] - stage[0] - img.origin.x) / img.size.width,
            (anchor[1] - stage[1] - img.origin.y) / img.size.height,
        ]
    };
    let at_fit = under(&rt);
    assert!(
        at_fit[1] > 0.0 && at_fit[1] < 0.45,
        "on the photo, above its centre: {at_fit:?}"
    );
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    let mut fixed = None;
    for step in 1..=16 {
        rt.pointer_move(anchor[0], anchor[1] + step as f32 * 22.0);
        rt.frame(0.03);
        if rt.state.zoom().zoom > 1.01 {
            let p = under(&rt);
            let f = *fixed.get_or_insert(p);
            assert!(
                (p[0] - f[0]).abs() < 1e-3 && (p[1] - f[1]).abs() < 1e-3,
                "step {step} (zoom {}): the tap point moved {f:?} -> {p:?}",
                rt.state.zoom().zoom
            );
        }
    }
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    assert!(
        img.size.height > stage[3] * 1.2,
        "zoomed past the stage's height: {img:?}"
    );
    assert!(
        img.origin.y > 0.0,
        "the photo's top edge left the stage's top: {img:?}"
    );

    rt.pointer_up(anchor[0], anchor[1] + 16.0 * 22.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.animation().is_some_and(|a| a.free),
        "the release eases back"
    );
    assert!(rt.state.zoom().geometry.free_pan);
    rt.frame(0.05);
    assert!(rt.state.session.view.animation().is_some(), "still easing");
    rt.pointer_down(px, py);
    rt.frame(0.0);
    assert!(
        !rt.state.zoom().geometry.free_pan,
        "the press ends the free pan: armed {}, anim {:?}, dtd {:?}",
        rt.state.session.original.armed(),
        rt.state.session.view.animation(),
        rt.state.session.drags.photo
    );
    let aspect = rt.state.preview_aspect();
    assert_eq!(
        rt.state
            .session
            .drags
            .photo
            .as_ref()
            .and_then(crate::photo_gesture::PhotoGesture::pans_from),
        Some(rt.state.zoom().clamped_pan(aspect)),
        "zoom {}, anim {:?}",
        rt.state.zoom().zoom,
        rt.state.session.view.animation()
    );
    rt.pointer_up(px, py);
    settle(&mut rt, "eased in bounds", idle);
    assert!(!rt.state.zoom().geometry.free_pan);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    assert!(img.origin.y <= 1e-3, "the top edge is back up: {img:?}");
    let aspect = rt.state.preview_aspect();
    let p = rt.state.zoom().pan;
    let c = rt.state.zoom().clamped_pan(aspect);
    assert!(
        (p.x - c.x).abs() < 0.5 && (p.y - c.y).abs() < 0.5,
        "in bounds: {p:?} vs {c:?}"
    );
}

#[test]
fn a_double_tap_zooms_about_the_tap_point_without_stopping_at_an_edge() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    let under = |rt: &Runtime<State>| {
        let img = rt.state.zoom().image_rect(
            crate::geometry::StageSize::new(stage[2], stage[3]),
            rt.state.preview_aspect(),
        );
        [
            (anchor[0] - stage[0] - img.origin.x) / img.size.width,
            (anchor[1] - stage[1] - img.origin.y) / img.size.height,
        ]
    };
    let start = under(&rt);
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    let anim = rt
        .state
        .session
        .view
        .animation()
        .expect("the double tap animates");
    assert!(anim.free && anim.anchor.is_some(), "{anim:?}");
    let (mut last_zoom, mut last_drift) = (rt.state.zoom().zoom, 0.0f32);
    let mut path = Vec::new();
    while rt.state.session.view.animation().is_some() {
        rt.frame(1.0 / 60.0);
        path.push((rt.state.zoom().zoom, under(&rt)));
    }
    let end = under(&rt);
    let total = (end[0] - start[0]).hypot(end[1] - start[1]);
    for (z, p) in path {
        assert!(
            z >= last_zoom - 1e-4,
            "the zoom went back: {last_zoom} -> {z}"
        );
        let drift = (p[0] - start[0]).hypot(p[1] - start[1]);
        assert!(
            drift + 1e-4 >= last_drift && drift <= total + 1e-3,
            "{drift} after {last_drift} of {total}"
        );
        (last_zoom, last_drift) = (z, drift);
    }
    assert!(rt.state.zoom().is_zoomed() && !rt.state.zoom().geometry.free_pan);
    let aspect = rt.state.preview_aspect();
    let (p, c) = (rt.state.zoom().pan, rt.state.zoom().clamped_pan(aspect));
    assert!(
        (p.x - c.x).abs() < 0.5 && (p.y - c.y).abs() < 0.5,
        "in bounds: {p:?} vs {c:?}"
    );
}

#[test]
fn a_double_tap_drag_below_fit_centres_the_photo_only_after_the_release() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    settle(&mut rt, "zoomed in", |s| {
        s.session.view.animation().is_none() && idle(s)
    });
    assert!(rt.state.zoom().is_zoomed());
    let at = [px - 60.0, py + 80.0];
    rt.frame(1.0);
    rt.pointer_down(at[0], at[1]);
    rt.pointer_up(at[0], at[1]);
    rt.frame(0.1);
    rt.pointer_down(at[0], at[1]);
    for step in 1..=20 {
        rt.pointer_move(at[0], at[1] - step as f32 * 30.0);
        rt.frame(0.03);
    }
    let dragged_to = rt.state.zoom().zoom;
    assert!(
        (crate::stage::MIN_ZOOM..0.9).contains(&dragged_to),
        "zoom {dragged_to}"
    );
    let fit = StagePt::ORIGIN;
    let p = rt.state.zoom().pan;
    assert!(
        (p.x - fit.x).hypot(p.y - fit.y) > 5.0,
        "held off-centre while the finger is down: {p:?} vs {fit:?}"
    );
    rt.pointer_up(at[0], at[1] - 600.0);
    rt.frame(1.0 / 60.0);
    let anim = rt
        .state
        .session
        .view
        .animation()
        .expect("the release eases it back");
    assert!(anim.free && !anim.to_fit, "{anim:?}");
    settle(&mut rt, "centred", |s| {
        s.session.view.animation().is_none() && idle(s)
    });
    assert_eq!(
        rt.state.zoom().zoom,
        dragged_to,
        "the release keeps the zoom"
    );
    assert!(!rt.state.zoom().geometry.free_pan);
    assert_eq!(rt.state.zoom().pan, StagePt::ORIGIN);
}

fn pinch_to_a_third(rt: &mut Runtime<State>, started_at: f64) {
    use rune::TouchPhase;
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let (left, right) = (901, 902);
    rt.touch(left, TouchPhase::Started, px - 90.0, py, started_at);
    rt.touch(right, TouchPhase::Started, px + 90.0, py, started_at + 0.01);
    for step in 1..=6u32 {
        let reach = 90.0 - step as f32 * 10.0;
        let at = started_at + 0.01 + step as f64 * 0.02;
        rt.touch(left, TouchPhase::Moved, px - reach, py, at);
        rt.touch(right, TouchPhase::Moved, px + reach, py, at + 0.01);
        rt.frame(1.0 / 60.0);
    }
    let lifted_at = started_at + 0.2;
    rt.touch(right, TouchPhase::Ended, px + 30.0, py, lifted_at);
    rt.touch(left, TouchPhase::Ended, px - 30.0, py, lifted_at + 0.01);
    rt.frame(1.0 / 60.0);
}

fn assert_the_drawn_photo_is_centred_at(rt: &Runtime<State>, zoom: f32) {
    let stage = element_rect(rt, crate::stage::keys::PREVIEW);
    let drawn = element_rect(rt, crate::stage::keys::PREVIEW_FIT);
    let aspect = rt.state.preview_aspect();
    let size = crate::geometry::StageSize::new(stage[2], stage[3]);
    let fit = rt.state.zoom().fit_rect(size, aspect).size;
    let near = |a: f32, b: f32| (a - b).abs() < 1.0;
    assert!(
        near(drawn[2], fit.width * zoom) && near(drawn[3], fit.height * zoom),
        "{drawn:?} is the Fit {fit:?} at {zoom}"
    );
    assert!(
        near(drawn[0] + drawn[2] * 0.5, stage[0] + stage[2] * 0.5)
            && near(drawn[1] + drawn[3] * 0.5, stage[1] + stage[3] * 0.5),
        "{drawn:?} is centred in {stage:?}"
    );
}

#[test]
fn pinching_out_shrinks_the_photo_below_fit_and_stops_at_the_minimum() {
    let mut rt = big_opened();
    rt.frame(1.0);
    let tile_jobs = crate::test_seam::tile_batches_submitted();
    assert!(rt.find(crate::stage::keys::RESET_ZOOM).is_none());

    pinch_to_a_third(&mut rt, 10.0);
    settle(&mut rt, "pinched below fit", idle);
    let third = rt.state.zoom().zoom;
    assert!((0.25..0.45).contains(&third), "zoom {third}");
    assert_eq!(rt.state.zoom().pan, StagePt::ORIGIN);
    assert_the_drawn_photo_is_centred_at(&rt, third);
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_some(),
        "a photo below Fit offers the way back to Fit"
    );

    pinch_to_a_third(&mut rt, 20.0);
    pinch_to_a_third(&mut rt, 30.0);
    settle(&mut rt, "pinched to the minimum", idle);
    assert_eq!(rt.state.zoom().zoom, crate::stage::MIN_ZOOM);
    assert_the_drawn_photo_is_centred_at(&rt, crate::stage::MIN_ZOOM);

    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        tile_jobs,
        "the Fit preview draws a photo below Fit, so no tile is asked for"
    );
    assert!(
        rt.elements()
            .iter()
            .all(|e| !e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))),
        "no tile is drawn below Fit"
    );
}

#[test]
fn below_fit_the_live_transform_follows_the_fingers_without_a_jump_at_the_release() {
    let mut rt = big_opened();
    rt.frame(1.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let pinch = |delta: f32, phase| MagnifyEvent::new(delta).at(px + 50.0, py).phase(phase);
    rt.magnify_event(pinch(0.0, GesturePhase::Began));
    rt.magnify_event(pinch(-0.5, GesturePhase::Moved));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.view.gesture_running());
    assert_eq!(rt.state.zoom().zoom, 0.5);
    assert_eq!(
        (
            rt.state.zoom_live_scale.get(),
            rt.state.zoom_live_offset.get()
        ),
        (0.5, [0.0, 0.0]),
        "the photo laid out at Fit is drawn at half its size, centred"
    );
    rt.magnify_event(pinch(0.0, GesturePhase::Ended));
    settle(&mut rt, "released", idle);
    assert_eq!(rt.state.zoom_live_scale.get(), 1.0);
    assert_the_drawn_photo_is_centred_at(&rt, 0.5);
}

#[test]
fn a_photo_below_fit_returns_to_fit_by_the_pill_and_by_a_double_tap() {
    let mut rt = big_opened();
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let animates_back_to_fit = |rt: &mut Runtime<State>, how: &str| {
        assert!(
            rt.state.session.view.animation().is_some_and(|a| a.to_fit),
            "{how} animates to Fit"
        );
        let mut grown = rt.state.zoom().zoom;
        while rt.state.session.view.animation().is_some() {
            rt.frame(1.0 / 60.0);
            let zoom = rt.state.zoom().zoom;
            assert!(zoom >= grown && zoom <= 1.0, "{how}: {grown} then {zoom}");
            grown = zoom;
        }
        settle(rt, "back at fit", idle);
        assert_eq!(
            rt.state.session.view.transform(),
            crate::session::view::ViewTransform::FIT,
            "{how} ends at Fit"
        );
        assert!(rt.find(crate::stage::keys::RESET_ZOOM).is_none());
    };

    rt.frame(1.0);
    pinch_to_a_third(&mut rt, 10.0);
    settle(&mut rt, "pinched below fit", idle);
    let (rx, ry) = rt
        .find(crate::stage::keys::RESET_ZOOM)
        .expect("the Fit pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    animates_back_to_fit(&mut rt, "the pill");

    rt.frame(1.0);
    for started_at in [20.0, 30.0, 40.0] {
        pinch_to_a_third(&mut rt, started_at);
    }
    settle(&mut rt, "pinched to the minimum", idle);
    rt.frame(1.0);
    let beside_the_shrunk_photo = px + 60.0;
    for _ in 0..2 {
        rt.pointer_down(beside_the_shrunk_photo, py);
        rt.pointer_up(beside_the_shrunk_photo, py);
        rt.frame(1.0 / 60.0);
    }
    animates_back_to_fit(&mut rt, "a double tap where the photo fits");
}

#[test]
fn dragging_a_photo_below_fit_does_not_move_it() {
    let mut rt = big_opened();
    rt.frame(1.0);
    pinch_to_a_third(&mut rt, 10.0);
    settle(&mut rt, "pinched below fit", idle);
    rt.frame(1.0);
    let below_fit = rt.state.session.view.transform();
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.pointer_down(px, py);
    for step in 1..=4 {
        rt.pointer_move(px + step as f32 * 20.0, py + step as f32 * 10.0);
        rt.frame(1.0 / 60.0);
        assert_eq!(rt.state.session.view.transform(), below_fit);
    }
    rt.pointer_up(px + 80.0, py + 40.0);
    settle(&mut rt, "released", idle);
    assert_eq!(rt.state.session.view.transform(), below_fit);
}

#[test]
fn opening_the_crop_below_fit_frames_the_whole_photo() {
    let mut rt = big_opened();
    rt.frame(1.0);
    pinch_to_a_third(&mut rt, 10.0);
    settle(&mut rt, "pinched below fit", idle);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "the crop opened", idle);
    assert!(matches!(
        crate::stage::crop_view(&rt.state),
        Some(CropView::Crop(_))
    ));
    assert!(rt.state.zoom().zoom >= 1.0, "{}", rt.state.zoom().zoom);
}

#[test]
fn double_tap_and_drag_zooms_continuously_and_does_not_conflict_with_other_gestures() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let anchor = [px + 25.0, py - 15.0];

    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    let gen0 = rt.state.preview_asks.current().0;
    let jobs0 = crate::test_seam::tile_batches_submitted();
    for step in 1..=10 {
        rt.pointer_move(anchor[0], anchor[1] + step as f32 * 22.0);
        rt.frame(0.05);
        assert!(
            !rt.state.session.original.holding(),
            "double-tap-drag must never activate Original hold"
        );
    }
    let zoomed_in = rt.state.zoom().zoom;
    assert!(
        zoomed_in > 2.2,
        "dragging down on second tap zoomed in continuously: {zoomed_in}"
    );
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen0,
        "zero mid-gesture renders during double-tap-drag"
    );
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs0,
        "zero mid-gesture tile jobs during double-tap-drag"
    );

    rt.pointer_move(anchor[0], anchor[1] + 50.0);
    rt.frame(1.0 / 60.0);
    let zoomed_mid = rt.state.zoom().zoom;
    assert!(
        zoomed_mid < zoomed_in && zoomed_mid > 1.05,
        "dragging up zoomed back out smoothly: {zoomed_in} -> {zoomed_mid}"
    );

    rt.pointer_up(anchor[0], anchor[1] + 50.0);
    settle(&mut rt, "double-tap-drag sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        crate::test_seam::tile_batches_submitted() > jobs0,
        "release scheduled sharp tiles"
    );
    assert!(
        (rt.state.zoom().zoom - zoomed_mid).abs() < 1e-3,
        "release keeps the exact final zoom level"
    );

    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "plain double-tap back to fit", idle);
    assert!(!rt.state.zoom().is_zoomed());

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry opened", idle);
    let gid = rt.state.open_committed_tool().unwrap();
    let crop_path = param_path!("crop.rect").clone();
    rt.update(|s, _| {
        set_param_value(
            s,
            gid,
            &crop_path,
            ParamValue::Rect(Rect::new(Pt::new(0.2, 0.2), Pt::new(0.8, 0.8))),
            Progress::Completed,
        )
    });
    settle(&mut rt, "custom crop set", idle);
    let ov_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&crate::widgets::keys::on_canvas(gid)))
        .unwrap()
        .rect;
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(ov_rect[2], ov_rect[3]),
        rt.state.preview_aspect(),
    );
    let eng = rt.state.engine.cloned().unwrap();
    let rec = rt.state.session.doc.rec().unwrap();
    let ctx = eng.tool_ctx(Caller::Plan, rec, gid).unwrap();
    let eff = match current_value(&rt.state, gid, &crop_path) {
        Some(ParamValue::Rect(r)) => *r,
        _ => unreachable!(),
    };
    let tl = widgets::image_to_local(eff.min, ctx.frame, img);
    let hx = ov_rect[0] + tl.x;
    let hy = ov_rect[1] + tl.y;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "handle double-tap", idle);
    assert!(
        rt.state.session.view.animation().is_none(),
        "double-tapping a crop handle must not trigger photo zoom"
    );
    assert_framed(&rt, gid, "the crop view stays framed on its box");
    assert_eq!(
        current_value(&rt.state, gid, &crop_path),
        Some(&ParamValue::Rect(eff)),
        "a double-tap on a handle does not reset the crop"
    );
}

#[test]
fn zoom_pinch_and_pan_coalesce_with_zero_mid_gesture_engine_renders_or_tile_scheduling() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    let gen0 = rt.state.preview_asks.current().0;
    let jobs0 = crate::test_seam::tile_batches_submitted();
    let live_before = rt.live_only_events();
    let mut t = 1.0f64;
    rt.touch(1, TouchPhase::Started, px - 25.0, py, t);
    rt.touch(2, TouchPhase::Started, px + 25.0, py, t + 0.004);
    for i in 1..=20 {
        t += 1.0 / 60.0;
        let spread = 25.0 * (6.0f32).powf(i as f32 / 20.0);
        rt.touch(1, TouchPhase::Moved, px - spread, py, t);
        rt.touch(2, TouchPhase::Moved, px + spread, py, t + 0.001);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen0,
        "pinch move events must not trigger engine renders"
    );
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs0,
        "pinch move events must not schedule tile jobs"
    );
    assert!(
        rt.live_only_events() > live_before + 10,
        "pinch moves must run on the GPU live-only fast path"
    );
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings during pinch: {:?}",
        rt.live_only_warnings()
    );
    rt.touch(2, TouchPhase::Ended, px + 150.0, py, t + 0.01);
    rt.touch(1, TouchPhase::Ended, px - 150.0, py, t + 0.012);
    rt.frame(1.0 / 60.0);
    assert!(
        crate::test_seam::tile_batches_submitted() > jobs0,
        "pinch end immediately schedules sharp tiles"
    );
    settle(&mut rt, "sharp tiles after pinch", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    let gen_pan = rt.state.preview_asks.current().0;
    let jobs_pan = crate::test_seam::tile_batches_submitted();
    let live_pan = rt.live_only_events();
    for i in 1..=15 {
        rt.pointer_move(px + i as f32 * 6.0, py + i as f32 * 3.0);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_pan,
        "pan move events must not trigger engine renders"
    );
    assert_eq!(
        crate::test_seam::tile_batches_submitted(),
        jobs_pan,
        "pan move events must not schedule tile jobs"
    );
    assert!(
        rt.live_only_events() > live_pan + 10,
        "pan moves must run on the GPU live-only fast path"
    );
    rt.pointer_up(px + 90.0, py + 45.0);
    settle(&mut rt, "sharp tiles after pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings after pan: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn two_gesture_ends_render_tiles_on_the_tile_worker_that_is_already_running() {
    let mut rt = big_opened_at(crate::geometry::ImageSize::new(3600, 2400));
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle_idle_and(&mut rt, "100% edited tiles", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0);
    let tile_workers = || {
        crate::test_seam::count(crate::test_seam::Seen::ThreadSpawned(
            tiles::TILE_WORKER_THREAD,
        ))
    };
    let workers_before = tile_workers();
    const PAST_THE_MARGIN_TILES_PT: f32 = 160.0;
    const STEPS: u8 = 6;
    let one_way_then_past_the_start_the_other_way = [1.0, -2.0];
    for way in one_way_then_past_the_start_the_other_way {
        let batches_before = crate::test_seam::tile_batches_submitted();
        rt.pointer_down(px, py);
        rt.frame(1.0 / 60.0);
        for step in 1..=STEPS {
            let along = way * PAST_THE_MARGIN_TILES_PT * f32::from(step) / f32::from(STEPS);
            rt.pointer_move(px - along, py - along);
            rt.frame(1.0 / 60.0);
        }
        let travelled = way * PAST_THE_MARGIN_TILES_PT;
        rt.pointer_up(px - travelled, py - travelled);
        settle_idle_and(&mut rt, "sharp tiles after pan", |s| {
            s.visible_tiles_fresh(tiles::TileNamespace::Edited)
        });
        assert!(
            crate::test_seam::tile_batches_submitted() > batches_before,
            "the pan going {way} schedules sharp tiles"
        );
    }
    assert_eq!(
        tile_workers(),
        workers_before,
        "a gesture end spawns no thread"
    );
}

#[test]
fn unphased_ctrl_wheel_and_notched_wheel_zoom_end_and_schedule_sharp_tiles() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let at = [px + 60.0, py + 40.0];

    let jobs0 = crate::test_seam::tile_batches_submitted();
    rt.magnify_event(MagnifyEvent::new(0.5).at(at[0], at[1]).wheel(true));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom().is_zoomed(), "ctrl+wheel zoomed in");
    assert!(
        !rt.state.session.view.gesture_running(),
        "ctrl+wheel must not leave an open-ended zoom gesture"
    );
    assert!(
        crate::test_seam::tile_batches_submitted() > jobs0,
        "ctrl+wheel zoom schedules sharp tiles immediately"
    );
    settle(&mut rt, "sharp tiles after ctrl+wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let gen1 = rt.state.preview_asks.current().0;
    let pan_before = rt.state.zoom().pan;
    rt.wheel_event(
        WheelEvent::new(240.0, 120.0)
            .at(at[0], at[1])
            .notch(true)
            .phase(GesturePhase::Moved),
    );
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.view.gesture_running(),
        "notched wheel must not leave an open-ended zoom gesture"
    );
    assert_ne!(
        rt.state.zoom().pan,
        pan_before,
        "notched wheel panned the view"
    );
    assert!(
        rt.state.preview_asks.current().0 > gen1,
        "notched wheel pan reaches the tile scheduler"
    );
    settle(&mut rt, "sharp tiles after notched wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

fn tile_clears_and_cancels() -> (usize, usize) {
    (
        crate::test_seam::count(crate::test_seam::Seen::TileNamespaceCleared),
        crate::test_seam::count(crate::test_seam::Seen::TileWorkCancelled),
    )
}

#[test]
fn a_touch_wheel_end_without_movement_during_an_animated_reset_still_reaches_fit() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    let double_tap = |rt: &mut Runtime<State>| {
        for _ in 0..2 {
            rt.pointer_down(px, py);
            rt.pointer_up(px, py);
            rt.frame(1.0 / 60.0);
        }
    };
    double_tap(&mut rt);
    settle(&mut rt, "zoomed in", |s| {
        idle(s) && s.session.view.animation().is_none()
    });
    assert!(rt.state.zoom().is_zoomed());
    rt.frame(1.0);
    double_tap(&mut rt);
    assert!(
        rt.state.session.view.animation().is_some_and(|a| a.to_fit),
        "the reset to fit animates"
    );
    let mut lifted = WheelEvent::new(0.0, 0.0)
        .at(px, py)
        .phase(GesturePhase::Ended);
    lifted.touch = true;
    lifted.precise = true;
    rt.wheel_event(lifted);
    settle(&mut rt, "the reset ends", |s| {
        idle(s) && s.session.view.animation().is_none()
    });
    assert_eq!(
        rt.state.session.view.transform(),
        crate::session::view::ViewTransform::FIT,
        "fingers lifting with no movement do not stop the reset"
    );
}

#[test]
fn touch_wheel_fingers_that_land_and_lift_without_moving_cancel_no_tile_work() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.view.animation().is_some_and(|a| !a.to_fit),
        "the double tap zooms in"
    );
    let (_, cancels) = tile_clears_and_cancels();
    for phase in [GesturePhase::Began, GesturePhase::Ended] {
        let mut still = WheelEvent::new(0.0, 0.0).at(px, py).phase(phase);
        still.touch = true;
        still.precise = true;
        rt.wheel_event(still);
    }
    assert_eq!(
        tile_clears_and_cancels().1,
        cancels,
        "a gesture that has not moved cancels nothing"
    );
    settle(&mut rt, "sharp tiles", |s| {
        idle(s)
            && s.session.view.animation().is_none()
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

#[test]
fn a_zoomed_pan_cancels_tile_work_once_and_clears_original_tiles_only_when_a_press_armed_a_hold() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% edited tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0);

    let trackpad = |dx: f32, phase: GesturePhase| {
        let mut e = WheelEvent::new(dx, 0.0).at(px, py).phase(phase);
        e.touch = true;
        e.precise = true;
        e
    };
    let before = tile_clears_and_cancels();
    rt.wheel_event(trackpad(0.0, GesturePhase::Began));
    for _ in 0..12 {
        rt.wheel_event(trackpad(6.0, GesturePhase::Moved));
        rt.frame(1.0 / 60.0);
    }
    let (clears, cancels) = tile_clears_and_cancels();
    assert_eq!(
        clears - before.0,
        0,
        "a trackpad pan holds nothing, so it clears no namespace"
    );
    assert_eq!(
        cancels - before.1,
        1,
        "a trackpad pan cancels tile work once, when it starts"
    );
    rt.wheel_event(trackpad(0.0, GesturePhase::Ended));
    settle(&mut rt, "sharp tiles after the trackpad pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0);

    let before = tile_clears_and_cancels();
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    for i in 1..=12 {
        rt.pointer_move(px + i as f32 * 6.0, py);
        rt.frame(1.0 / 60.0);
    }
    let (clears, cancels) = tile_clears_and_cancels();
    assert_eq!(
        clears - before.0,
        1,
        "the press armed a hold whose speculative original tiles go once"
    );
    assert_eq!(
        cancels - before.1,
        1,
        "a dragged pan cancels tile work once, when it starts"
    );
    rt.pointer_up(px + 72.0, py);
    settle(&mut rt, "sharp tiles after the dragged pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

#[test]
fn photo_stage_resize_animates_smoothly_without_per_frame_renders() {
    let mut rt = opened();
    rt.frame(0.5);
    let gen_before = rt.state.preview_asks.current().0;

    tap(&mut rt, "tool-bitmvk.tone");
    assert!(
        rt.state.session.stage.anim.is_some(),
        "opening panel starts stage resize animation"
    );
    let mut saw_live_transform = false;
    for step in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("open panel frame {step}"));
        if rt.state.session.stage.anim.is_some()
            && ((rt.state.zoom_live_scale.get() - 1.0).abs() > 0.01
                || rt.state.zoom_live_offset.get()[1].abs() > 1.0)
        {
            saw_live_transform = true;
        }
    }
    assert!(
        saw_live_transform,
        "photo layers animate via GPU live_scale/live_offset during panel resize"
    );
    assert!(
        rt.state.session.stage.anim.is_none(),
        "stage resize animation settled"
    );
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before,
        "opening a non-crop panel triggers zero per-frame preview re-renders"
    );
}

#[test]
fn a_touch_pan_over_the_sliders_scrolls_the_panel() {
    use rune::TouchPhase;
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    let id = rt.state.open_committed_tool().unwrap();
    let exposure = param_path!("tone.exposure").clone();
    settle(&mut rt, "tone", idle);
    rt.frame(0.5);
    let key = param_key(id, &exposure);
    let track = element_rect(&rt, &key);
    for (n, dy) in [20.0, 0.0].into_iter().enumerate() {
        let start = element_rect(&rt, &key)[1];
        let (x, y) = (track[0] + 30.0, start + 24.0 + dy);
        let t = n as f64 * 5.0;
        rt.touch(1, TouchPhase::Started, x, y, t);
        for step in 1..=6 {
            rt.touch(
                1,
                TouchPhase::Moved,
                x,
                y - 8.0 * step as f32,
                t + 0.02 * step as f64,
            );
            rt.frame(1.0 / 60.0);
        }
        rt.touch(1, TouchPhase::Ended, x, y - 48.0, t + 0.5);
        rt.frame(1.0 / 60.0);
        assert!(
            element_rect(&rt, &key)[1] < start - 20.0,
            "pan from {dy} off the track's centre scrolls the panel"
        );
        assert_eq!(current_scalar(&rt.state, id, &exposure), Some(0.0));
    }
}

#[test]
fn single_tap_hides_and_shows_the_controls_keeping_zoom_and_pan() {
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    let prev_rect = element_rect(&rt, crate::stage::keys::PREVIEW);
    let cx = prev_rect[0] + prev_rect[2] * 0.5;
    let cy = prev_rect[1] + prev_rect[3] * 0.5;
    let shown = |rt: &Runtime<State>, key: &str| rt.find(key).is_some();
    let tap_photo = |rt: &mut Runtime<State>| {
        rt.frame(1.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
    };

    tap_photo(&mut rt);
    assert!(
        rt.state.session.taps.chrome_toggle_asked(),
        "tap is pending"
    );
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "deferred until the window elapses"
    );
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        rt.state.session.stage.chrome_hidden,
        "the tap hid the controls"
    );
    settle(&mut rt, "controls hidden", idle);
    for key in [
        "library",
        crate::tool_row::keys::TOOLS,
        crate::tool_row::keys::TOOL_ROW,
        "undo",
    ] {
        assert!(!shown(&rt, key), "`{key}` hidden");
    }
    assert!(!rt.state.zoom().is_zoomed(), "hiding never zooms");
    let hidden_stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    assert!(
        hidden_stage[3] > prev_rect[3] + HEADER_H,
        "the photo takes the room: {hidden_stage:?} vs {prev_rect:?}"
    );

    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.05);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt, "double-tap zoom in", idle);
    assert!(rt.state.zoom().is_zoomed(), "double-tap zoomed in");
    assert!(
        rt.state.session.stage.chrome_hidden,
        "a double-tap is not a toggle"
    );
    assert!(
        !shown(&rt, crate::stage::keys::RESET_ZOOM),
        "no zoom pill while hidden"
    );

    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx - 40.0, cy);
    rt.pointer_up(cx - 40.0, cy);
    settle(&mut rt, "pan", idle);
    assert!(
        rt.state.session.stage.chrome_hidden,
        "a pan is not a toggle"
    );
    let (zoom, pan) = (rt.state.zoom().zoom, rt.state.zoom().pan);
    assert!(pan.x < -1.0, "panned left: {pan:?}");

    tap_photo(&mut rt);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "the tap showed the controls"
    );
    settle(&mut rt, "controls shown", idle);
    for key in ["library", crate::tool_row::keys::TOOLS, "undo"] {
        assert!(shown(&rt, key), "`{key}` shown");
    }
    assert_eq!(rt.state.zoom().zoom, zoom, "zoom kept");
    assert!(
        (rt.state.zoom().pan.x - pan.x).abs() < 1e-3,
        "horizontal pan kept: {:?} vs {pan:?}",
        rt.state.zoom().pan
    );
}

#[test]
fn single_tap_does_not_hide_the_controls_while_canvas_tools_or_eyedropper_take_taps() {
    let zoom_in = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            let aspect = s.preview_aspect();
            let stage = s.zoom().stage_size();
            {
                let mut by_hand = s.zoom();
                by_hand.zoom_at(2.5, stage.centre(), aspect, s.session.shown.frame_px);
                s.set_view(by_hand.transform(), s.view_how_now());
            }
        });
        rt.frame(1.0 / 60.0);
    };
    let preview_center = |rt: &Runtime<State>| {
        let r = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::stage::keys::PREVIEW))
            .expect("preview")
            .rect;
        (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
    };

    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry open", idle);
    let view = (rt.state.zoom().zoom, rt.state.zoom().pan);
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        !rt.state.session.stage.chrome_hidden
            && (rt.state.zoom().zoom, rt.state.zoom().pan) == view,
        "single tap must not hide the controls while Crop & Rotate handles are active"
    );

    rt.update(|s, _| {
        s.close_the_tool();
        add_tool(s, &ToolId::new("bitmvk.white_balance"));
    });
    settle(&mut rt, "wb open", idle);
    zoom_in(&mut rt);
    let wb_id = rt.state.open_committed_tool().expect("wb selected");
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(wb_id, crate::eyedropper::keys::HOOK_PICK),
    );
    rt.frame(1.0 / 60.0);
    assert!(eyedropper::any_armed(&rt.state), "eyedropper armed");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom().is_zoomed() && !rt.state.session.stage.chrome_hidden,
        "single tap must not hide the controls while eyedropper is armed"
    );

    rt.update(|s, _| {
        eyedropper::disarm(s);
    });
    crate::masks::tests::add(&mut rt, "bitmvk.mask.brush");
    zoom_in(&mut rt);
    assert!(rt.state.masks.layer_selected(), "brush layer selected");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom().is_zoomed() && !rt.state.session.stage.chrome_hidden,
        "single tap must not hide the controls while brush mask screen is active"
    );
}

#[test]
fn crop_handles_keep_half_their_touch_area_inside_the_photo_stage() {
    for size in [(390.0, 844.0), (1200.0, 800.0)] {
        let mut rt = opened_at(size);
        rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
        settle(&mut rt, "geometry added", idle);
        let id = rt.state.open_committed_tool().expect("geometry selected");
        rt.frame(0.0);
        settle(&mut rt, "crop view", |s| {
            idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
        });
        rt.frame(0.0);
        assert!(rt.find(&crate::widgets::keys::on_canvas(id)).is_some());
        let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
        let img = rt.state.zoom().image_rect(
            crate::geometry::StageSize::new(stage[2], stage[3]),
            rt.state.preview_aspect(),
        );
        let r = FIT_MARGIN - 0.01;
        for [x, y] in [
            [img.origin.x, img.origin.y],
            [img.origin.x + img.size.width, img.origin.y],
            [img.origin.x, img.origin.y + img.size.height],
            [
                img.origin.x + img.size.width,
                img.origin.y + img.size.height,
            ],
        ] {
            assert!(
                x - r >= 0.0 && y - r >= 0.0 && x + r <= stage[2] && y + r <= stage[3],
                "{size:?}: handle at {x},{y} must be inside the stage {stage:?}"
            );
        }
        let fit = element_rect(&rt, crate::stage::keys::PREVIEW_FIT);
        assert!(
            (fit[0] - (stage[0] + img.origin.x)).abs() < 0.5
                && (fit[2] - img.size.width).abs() < 0.5,
            "{size:?}: photo {fit:?} vs inset fit {img:?}"
        );
        tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
        rt.frame(0.0);
        let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
        let img = rt.state.zoom().image_rect(
            crate::geometry::StageSize::new(stage[2], stage[3]),
            rt.state.preview_aspect(),
        );
        assert!(
            (img.origin.x - FIT_MARGIN).abs() < 0.5 || (img.origin.y - FIT_MARGIN).abs() < 0.5,
            "{size:?}: the same margin outside the crop view: {img:?}"
        );
    }
}

fn crop_rect_of(rt: &Runtime<State>, id: InstanceId) -> Rect {
    match crate::crop_frame::shown_value(&rt.state, id, param_path!("crop.rect")) {
        Some(ParamValue::Rect(r)) => r,
        v => panic!("crop rect: {v:?}"),
    }
}

fn covers_the_frame(r: &Rect, frame: &Rect) -> bool {
    let tolerance = 1e-3;
    r.min.x <= frame.min.x + tolerance
        && r.min.y <= frame.min.y + tolerance
        && r.max.x >= frame.max.x - tolerance
        && r.max.y >= frame.max.y - tolerance
}

fn test_frame() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0))
}

fn crop_centre_on_screen(origin: [f32; 2], img: StageRect, r: Rect) -> (f32, f32) {
    let c = widgets::image_to_local(r.center(), test_frame(), img);
    (origin[0] + c.x, origin[1] + c.y)
}

fn assert_framed(rt: &Runtime<State>, id: InstanceId, what: &str) {
    let crate::session::view::ViewTransform { zoom: z, pan } =
        crate::crop_frame::framed_for(&rt.state, id).expect("a crop box");
    let zoom = rt.state.zoom();
    assert!(
        (zoom.zoom - z).abs() < 1e-3
            && (zoom.pan.x - pan.x).abs() < 0.5
            && (zoom.pan.y - pan.y).abs() < 0.5,
        "{what}: view {} {:?}, framed {z} {pan:?}",
        zoom.zoom,
        zoom.pan
    );
}

fn geometry_scale(rt: &Runtime<State>, id: InstanceId) -> f32 {
    current_scalar(&rt.state, id, param_path!("geometry.scale")).expect("geometry.scale")
}

#[test]
fn a_crop_tool_whose_cropping_hook_fails_leaves_the_crop_view_and_reports_the_failure() {
    let mut geometry = builtin_variant("bitmvk.geometry");
    geometry.callbacks.set_cropping(Arc::new(|_, _, _| {
        Err("no crop view for these settings".to_string().into())
    }));
    let mut rt = opened_with((390.0, 844.0), vec![geometry]);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "the geometry panel is open"
    );
    assert_eq!(
        crop_view(&rt.state),
        None,
        "the box is not drawn from the stored params at the wrong scale"
    );
    let def = rt
        .state
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let shown = rt
        .state
        .hook_failures
        .borrow()
        .latest_reason(
            &def.id,
            prism_core::tool::Hook::Cropping,
            prism_core::tool::HookFault::Errored,
        )
        .map(str::to_string);
    assert!(
        shown.is_some_and(|r| r.contains("no crop view for these settings")),
        "the failure is reported"
    );
}

const OUT_OF_RANGE_ROTATE: f32 = 90.0;

fn load_an_out_of_range_rotate(s: &mut State, id: InstanceId) {
    edit_behind_the_apps_back(s.session.doc.record_behind_the_apps_back(), |rec| {
        let inst = rec.find_mut(id).expect("the geometry");
        *inst = inst.with_saved_params(|p| match p.value_mut("geometry") {
            Some(ParamValue::Struct(geometry)) => {
                geometry.insert("rotate".into(), ParamValue::Float(OUT_OF_RANGE_ROTATE));
            }
            _ => panic!("the geometry tool holds a geometry struct"),
        });
    });
}

#[test]
fn a_geometry_holding_an_out_of_range_rotate_drags_its_other_sliders_and_draws_its_crop_view() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4)));
    rt.update(|s, _| load_an_out_of_range_rotate(s, id));
    const DRAG_STEPS: u8 = 3;
    for step in 1..=DRAG_STEPS {
        let progress = if step == DRAG_STEPS {
            Progress::Completed
        } else {
            Progress::GestureStep
        };
        rt.update(|s, _| {
            set_param_value(
                s,
                id,
                param_path!("geometry.vertical"),
                ParamValue::Float(f32::from(step)),
                progress,
            )
        });
    }
    settle(&mut rt, "the drag lands", idle);
    assert_eq!(
        current_scalar(&rt.state, id, param_path!("geometry.vertical")),
        Some(f32::from(DRAG_STEPS)),
        "the other slider moved"
    );
    assert_eq!(
        current_scalar(&rt.state, id, param_path!("geometry.rotate")),
        Some(OUT_OF_RANGE_ROTATE),
        "the held rotate stays as loaded"
    );
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert!(
        rt.state.view_record(Some(CropView::Crop(id))).is_some(),
        "the crop view has a record to preview"
    );
    assert!(
        rt.state.drawn_instance(id).is_some(),
        "the crop view has an instance to frame"
    );
}

#[test]
fn re_entering_the_crop_view_frames_the_box_at_once() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "left the crop view", |s| {
        idle(s) && s.session.shown.fit.crop_view().is_none()
    });
    assert!(!rt.state.zoom().is_zoomed());
    rt.update(|s, _| crate::editor::select_instance(s, id));
    rt.frame(0.0);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert_ne!(
        rt.state.session.shown.fit.crop_view(),
        Some(CropView::Crop(id)),
        "the uncropped photo is still rendering"
    );
    assert_framed(&rt, id, "the first frame back");
    assert!(
        !crate::gpu_image::preview_fills(&rt.state),
        "no white around the cropped photo mid-switch"
    );
    settle(&mut rt, "uncropped photo", |s| {
        idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
    });
    assert_framed(&rt, id, "once it lands");
}

#[test]
fn pinching_in_the_crop_view_runs_the_cropping_hook_only_when_the_crop_changes() {
    use rune::TouchPhase;
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    open_crop(&mut rt, crop);
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let runs_before = rt.state.session.view.cropping.hook_runs();
    let content_before = rt.state.session.doc.content_version();
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 20.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 20.01);
    for step in 1..=8 {
        let t = 20.01 + step as f64 / 60.0;
        let spread = 30.0 + 4.0 * step as f32;
        rt.touch(1, TouchPhase::Moved, px - spread, py + step as f32, t);
        rt.touch(2, TouchPhase::Moved, px + spread, py + step as f32, t);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.session.doc.content_version(),
        content_before,
        "a pinch leaves the crop as it is"
    );
    assert_eq!(
        rt.state.session.view.cropping.hook_runs(),
        runs_before,
        "no pinch move runs the cropping hook"
    );
}

#[test]
fn a_crop_handle_drag_runs_the_cropping_hook_once_when_it_commits_and_never_while_it_drafts() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.25), Pt::new(0.6, 0.375));
    let (id, _, _) = open_crop(&mut rt, crop);
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    let runs_before = rt.state.session.view.cropping.hook_runs();
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let d = -15.0 * step as f32;
        rt.pointer_move(x + d, y + d * 0.5);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.session.view.cropping.hook_runs(),
            runs_before,
            "move {step} drafts the crop"
        );
    }
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "grown", idle);
    assert!(
        crop_rect_of(&rt, id).width() > crop.width() + 0.01,
        "the drag committed"
    );
    assert_eq!(
        rt.state.session.view.cropping.hook_runs(),
        runs_before + 1,
        "the commit runs it once"
    );
}

#[test]
fn a_reloaded_engine_works_out_the_crop_view_and_its_record_again() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4)));
    let record_before = rt
        .state
        .preview_record()
        .expect("a record in the crop view");
    let runs_before = rt.state.session.view.cropping.hook_runs();
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert_eq!(
        rt.state.session.view.cropping.hook_runs(),
        runs_before,
        "an unchanged crop view is read, not worked out"
    );
    let eng = rt.state.engine.cloned().unwrap();
    rt.update(|s, _| s.set_engine(eng.with_registry(eng.registry().clone())));
    let record_after = rt
        .state
        .preview_record()
        .expect("a record in the crop view");
    assert!(
        !Arc::ptr_eq(&record_before, &record_after),
        "the record is built again by the reloaded engine's hooks"
    );
    assert_eq!(
        rt.state.session.view.cropping.hook_runs(),
        runs_before + 1,
        "the reloaded hook runs once"
    );
}

#[test]
fn a_second_tool_with_crop_controls_gets_the_crop_frame_and_its_drag_on_the_stage() {
    let mut second = builtin_variant("bitmvk.geometry");
    second.id = ToolId::new("aaa.second_geometry");
    let mut rt = opened_with((390.0, 844.0), vec![second]);
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop_of(&mut rt, "aaa.second_geometry", crop);
    assert_eq!(
        rt.state.find_instance(id).unwrap().tool(),
        &ToolId::new("aaa.second_geometry")
    );
    assert_eq!(
        crop_view(&rt.state),
        Some(CropView::Crop(id)),
        "the stage shows its crop frame"
    );
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 15.0, y + 5.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + 30.0, y + 10.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + 30.0, y + 10.0);
    settle(&mut rt, "crop moved", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        r.min.x < crop.min.x - 1e-3 && r.min.y < crop.min.y - 1e-3,
        "a drag on the stage moves its crop: {r:?}"
    );
}

#[test]
fn a_one_finger_drag_in_the_crop_view_moves_the_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom().is_zoomed(), "the box fills the stage");
    assert_framed(&rt, id, "on entry");
    let frame = test_frame();
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 15.0, y + 5.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + 30.0, y + 10.0);
    rt.frame(1.0 / 60.0);
    assert_framed(&rt, id, "mid-drag: the view follows the box");
    rt.pointer_up(x + 30.0, y + 10.0);
    settle(&mut rt, "crop moved", idle);
    let r = crop_rect_of(&rt, id);
    let first_move = StagePt::new(15.0, 5.0);
    let moved = StagePt::new(30.0, 10.0)
        - crate::photo_gesture::part_within_the_slop(first_move, RUNE_TOUCH_SLOP_PT);
    let (dx, dy) = (
        moved.x / img.size.width * frame.width(),
        moved.y / img.size.height * frame.height(),
    );
    assert!(
        (r.min.x - (crop.min.x - dx)).abs() < 1e-3 && (r.min.y - (crop.min.y - dy)).abs() < 1e-3,
        "the photo followed the finger, the crop went the other way: {r:?}"
    );
    assert!((r.width() - crop.width()).abs() < 1e-4 && (r.height() - crop.height()).abs() < 1e-4);
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo + 1,
        "one edit"
    );
    assert_framed(&rt, id, "after the move");

    rt.frame(0.0);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    let tl = widgets::image_to_local(r.min, frame, img);
    let br = widgets::image_to_local(r.max, frame, img);
    let below = (br.y + stage[3]) * 0.5;
    assert!(
        below - br.y > widgets::HIT_R * 2.0,
        "room below the box: {br:?} in {stage:?}"
    );
    let (x, y) = (stage[0] + tl.x + (br.x - tl.x) * 0.25, stage[1] + below);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 2000.0, y - 2000.0);
    rt.pointer_up(x - 2000.0, y - 2000.0);
    settle(&mut rt, "crop clamped", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        (r.max.x - frame.width()).abs() < 1e-4 && (r.max.y - frame.height()).abs() < 1e-4,
        "clamped to the frame: {r:?}"
    );
    assert!((r.width() - crop.width()).abs() < 1e-4);
    assert_framed(&rt, id, "after the clamped move");
}

#[test]
fn hold_and_double_tap_in_the_crop_view_do_nothing() {
    let mut rt = opened_at((260.0, 600.0));
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let view = (rt.state.zoom().zoom, rt.state.zoom().pan);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!((rt.state.zoom().zoom, rt.state.zoom().pan), view, "no zoom");

    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 1.0, y);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.session.original.holding(),
            "a hold shows no original"
        );
    }
    rt.pointer_up(x + 1.0, y);
    settle(&mut rt, "hold", idle);
    assert_eq!((rt.state.zoom().zoom, rt.state.zoom().pan), view);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop did not move");
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo,
        "no edit"
    );
}

#[test]
fn a_pinch_in_the_crop_view_resizes_the_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let view_before = (rt.state.zoom().zoom, rt.state.zoom().pan);
    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let pinch = |rt: &mut Runtime<State>, delta: f32| {
        rt.frame(1.0);
        rt.magnify_event(MagnifyEvent::new(delta).at(x, y).phase(GesturePhase::Began));
        rt.frame(1.0 / 60.0);
        rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
        settle(rt, "pinch", idle);
    };
    pinch(&mut rt, 0.25);
    let r = crop_rect_of(&rt, id);
    let tol = 1e-4;
    assert!(
        (r.width() - crop.width() / 1.25).abs() < tol
            && (r.height() - crop.height() / 1.25).abs() < tol,
        "spreading tightened the crop: {crop:?} -> {r:?}"
    );
    assert!(
        (r.center().x - crop.center().x).abs() < tol
            && (r.center().y - crop.center().y).abs() < tol,
        "about its centre"
    );
    assert_framed(&rt, id, "after the pinch");
    assert!(rt.state.zoom().zoom > view_before.0, "the photo is larger");

    pinch(&mut rt, -0.2);
    let back = crop_rect_of(&rt, id);
    assert!(
        (back.width() - crop.width()).abs() < tol && (back.height() - crop.height()).abs() < tol,
        "pinching in grows the crop back: {r:?} -> {back:?}"
    );
    assert_framed(&rt, id, "after the second pinch");
}

#[test]
fn a_crop_view_pinch_zooms_about_the_fingers() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let under = |rt: &Runtime<State>, x: f32, y: f32| {
        let img = rt.state.zoom().image_rect(
            crate::geometry::StageSize::new(stage[2], stage[3]),
            rt.state.preview_aspect(),
        );
        widgets::local_to_image(x - stage[0], y - stage[1], test_frame(), img)
    };
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    let at = widgets::image_to_local(Pt::new(0.35, 0.2), test_frame(), img);
    let (x, y) = (stage[0] + at.x, stage[1] + at.y);
    let f = under(&rt, x, y);
    rt.frame(1.0);
    rt.magnify_event(MagnifyEvent::new(0.5).at(x, y).phase(GesturePhase::Began));
    rt.frame(1.0 / 60.0);
    rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
    settle(&mut rt, "pinch", idle);
    let r = crop_rect_of(&rt, id);
    let tol = 1e-3;
    let rel = |r: Rect| ((f.x - r.min.x) / r.width(), (f.y - r.min.y) / r.height());
    let (a, b) = (rel(crop), rel(r));
    assert!(
        (a.0 - b.0).abs() < tol && (a.1 - b.1).abs() < tol,
        "the fingers' point keeps its place in the box: {crop:?} -> {r:?}"
    );
    assert!(
        (r.width() - crop.width() / 1.5).abs() < tol,
        "tightened: {r:?}"
    );
    assert_framed(&rt, id, "after the pinch");
    let g = under(&rt, x, y);
    assert!(
        (g.x - f.x).abs() < tol && (g.y - f.y).abs() < tol,
        "still under the fingers: {f:?} -> {g:?}"
    );
}

#[test]
fn a_pinch_out_at_the_full_frame_writes_and_renders_nothing() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, test_frame());
    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    let pinch = |rt: &mut Runtime<State>, deltas: &[f32]| -> bool {
        let mut rendered = false;
        rt.frame(1.0);
        rt.magnify_event(
            MagnifyEvent::new(deltas[0])
                .at(x, y)
                .phase(GesturePhase::Began),
        );
        for d in &deltas[1..] {
            rt.frame(1.0 / 60.0);
            rendered |= rt.state.the_fit_of_the_current_ask_is_rendering();
            rt.magnify_event(MagnifyEvent::new(*d).at(x, y).phase(GesturePhase::Moved));
        }
        rt.frame(1.0 / 60.0);
        rendered |= rt.state.the_fit_of_the_current_ask_is_rendering();
        rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
        for _ in 0..3000 {
            rt.frame(1.0 / 60.0);
            rendered |= rt.state.the_fit_of_the_current_ask_is_rendering();
            if idle(&rt.state) {
                break;
            }
        }
        rendered
    };
    let edits = |rt: &Runtime<State>| {
        (
            rt.state.session.doc.drawn_version(),
            crate::editor::history(&rt.state).done.len(),
        )
    };
    let before = edits(&rt);
    for _ in 0..3 {
        assert!(!pinch(&mut rt, &[-0.3, -0.3, -0.3]), "no render");
    }
    assert_eq!(edits(&rt), before, "nothing written");
    assert!(
        covers_the_frame(&crop_rect_of(&rt, id), &test_frame()),
        "the crop stays at the full frame"
    );

    assert!(!pinch(&mut rt, &[0.3, 0.3, -0.9]), "no render");
    assert_eq!(edits(&rt), before, "nothing written");
    assert!(
        covers_the_frame(&crop_rect_of(&rt, id), &test_frame()),
        "the crop stays at the full frame"
    );
}

#[test]
fn the_crop_view_ignores_constrain_and_keeps_the_picture_in_its_box() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, test_frame());
    let path = |a: &str, b: &str| ParamPath::key(a).field(b);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Progress::Completed,
        );
    });
    settle(&mut rt, "tilted", idle);
    rt.frame(0.0);
    assert!(
        geometry_scale(&rt, id) > 100.5,
        "Constrain zoomed in for the tilt"
    );
    let picture = |rt: &Runtime<State>, drawn: bool| {
        let s = &rt.state;
        let (eng, rec) = (s.engine.get().unwrap(), s.session.doc.rec().unwrap());
        let ctx = eng.tool_ctx(Caller::Plan, rec, id).unwrap();
        let p = if drawn {
            s.drawn_instance(id).unwrap().params().clone()
        } else {
            s.find_instance(id).unwrap().params().clone()
        };
        let def = eng
            .registry()
            .tool(s.find_instance(id).unwrap().tool())
            .unwrap();
        let out = def
            .callbacks
            .bounds(Caller::Gesture, &p, &ctx, ctx.frame)
            .defined()
            .unwrap()
            .unwrap();
        let (w, h) = (out.width(), out.height());
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)].map(|(x, y)| {
            def.callbacks
                .inverse(Caller::Gesture, &p, &ctx, Pt::new(x, y))
                .defined()
                .unwrap()
                .unwrap()
        })
    };
    let close = |a: [Pt; 4], b: [Pt; 4]| {
        a.iter()
            .zip(&b)
            .all(|(p, q)| (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3)
    };
    assert!(
        close(picture(&rt, true), picture(&rt, false)),
        "the view's box frames the edit's picture"
    );
    let constrain = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain"))
            .unwrap()
    };
    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.magnify_event(MagnifyEvent::new(0.3).at(x, y).phase(GesturePhase::Began));
    rt.frame(1.0 / 60.0);
    let pinched = picture(&rt, true);
    let view = (rt.state.zoom().zoom, rt.state.zoom().pan);
    rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
    settle(&mut rt, "released", idle);
    rt.frame(0.0);
    assert!(
        close(picture(&rt, false), pinched),
        "the release keeps the picture: {pinched:?} -> {:?}",
        picture(&rt, false)
    );
    assert!(
        (rt.state.zoom().zoom - view.0).abs() < 1e-3
            && (rt.state.zoom().pan.x - view.1.x).abs() < 0.5
            && (rt.state.zoom().pan.y - view.1.y).abs() < 0.5,
        "nor the view: {view:?} -> {:?}",
        (rt.state.zoom().zoom, rt.state.zoom().pan)
    );
    assert_eq!(
        geometry_scale(&rt, id),
        100.0,
        "the edit is at 100 %, like the view"
    );
    assert!(constrain(&rt));

    let geometry_tab = rt
        .state
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .params
        .iter()
        .position(|p| p.key == "geometry")
        .unwrap();
    let crop_tab = rt.state.session.picks.tab(id).unwrap_or(0);
    let switch_tab = |rt: &mut Runtime<State>, tab: usize| {
        rt.update(|s, _| {
            s.session.picks.open_tab(id, tab);
        });
        settle(rt, "tab", idle);
    };
    switch_tab(&mut rt, geometry_tab);
    assert!(constrain(&rt), "the box is covered: Constrain stays on");
    switch_tab(&mut rt, crop_tab);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));

    rt.frame(1.0);
    rt.magnify_event(MagnifyEvent::new(-0.9).at(x, y).phase(GesturePhase::Began));
    rt.frame(1.0 / 60.0);
    rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
    settle(&mut rt, "pinched out", idle);
    let r = crop_rect_of(&rt, id);
    let f = test_frame();
    assert!(
        covers_the_frame(&r, &f),
        "the box reaches the whole frame: {r:?}"
    );
    assert_eq!(geometry_scale(&rt, id), 100.0, "no zoom through Scale");
    assert!(constrain(&rt), "Constrain waits for the view to be left");
    switch_tab(&mut rt, geometry_tab);
    assert!(
        !constrain(&rt),
        "white in the box: leaving switches Constrain off"
    );
}

fn drawn_w(rt: &Runtime<State>, key: &str) -> f32 {
    rt.presented(key)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .0[2]
}

#[test]
fn on_photo_handles_and_lines_keep_their_size_during_a_pinch() {
    let size = 2.0 * (widgets::PHOTO_HANDLE_R + 1.0);
    let check = |rt: &mut Runtime<State>, handle: &str, lines: &str, at: (f32, f32), what: &str| {
        let stage = drawn_w(rt, lines);
        assert!((drawn_w(rt, handle) - size).abs() < 0.5, "{what}: at rest");
        let photo = drawn_w(rt, crate::stage::keys::PREVIEW_FIT);
        rt.frame(1.0);
        rt.magnify_event(
            MagnifyEvent::new(0.3)
                .at(at.0, at.1)
                .phase(GesturePhase::Began),
        );
        rt.frame(1.0 / 60.0);
        rt.magnify_event(
            MagnifyEvent::new(0.2)
                .at(at.0, at.1)
                .phase(GesturePhase::Moved),
        );
        rt.frame(1.0 / 60.0);
        let k = rt.state.zoom_live_scale.get();
        assert!(k > 1.2, "{what}: the photo scales live ({k})");
        assert!(
            drawn_w(rt, crate::stage::keys::PREVIEW_FIT) > photo * 1.2,
            "{what}: the drawn sizes include the live scale"
        );
        let w = drawn_w(rt, handle);
        assert!(
            (w - size).abs() < 0.5,
            "{what}: the handle is {w} wide mid-pinch, {size} at rest"
        );
        let lw = drawn_w(rt, lines);
        assert!(
            (lw - stage * k).abs() < 1.0,
            "{what}: the line layer is {lw} wide: the stage {stage} at the live scale {k}, \
             drawn unscaled"
        );
        rt.magnify_event(
            MagnifyEvent::new(0.0)
                .at(at.0, at.1)
                .phase(GesturePhase::Ended),
        );
        settle(rt, "pinch", idle);
        rt.frame(0.0);
        if let Some((r, _)) = rt.presented(handle) {
            assert!((r[2] - size).abs() < 0.5, "{what}: after");
        }
    };

    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    check(
        &mut rt,
        &format!("handle-{}-0", id.number()),
        &crate::widgets::keys::on_canvas_lines(id),
        at,
        "crop corner",
    );

    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 1, "the guide was drawn");
    let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    check(
        &mut rt,
        &crate::guided::keys::guide_handle(0),
        &crate::guided::keys::guide_lines(id),
        at,
        "guide endpoint",
    );
}

#[test]
fn the_crop_view_renders_sharp_tiles_once_the_user_is_done() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, origin, img) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let aspect = rt.state.preview_aspect();
    let pyramid = tiles::Pyramid::new(rt.state.session.shown.base_frame_px);
    assert!(
        pyramid.target_level(rt.state.zoom().displayed_width_px(aspect)) > 0,
        "zoomed past the coarsest tile level"
    );
    let (cx, cy) = crop_centre_on_screen(origin, img, crop);
    let wait = |rt: &mut Runtime<State>, secs: f64| {
        let mut t = 0.0;
        while t < secs {
            frame_and_let_jobs_land(rt, 1.0 / 60.0);
            t += 1.0 / 60.0;
        }
    };

    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.view.crop.settle,
        Some(CropSettle::Held),
        "held while touching"
    );
    rt.pointer_up(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state
            .session
            .view
            .crop
            .settle
            .is_some_and(|settle| matches!(settle, CropSettle::At(_))),
        "settling after the release"
    );
    wait(&mut rt, CROP_SETTLE_SECS * 0.6);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles before the pause ends"
    );

    let (cx, cy) = crop_centre_on_screen(origin, img, crop_rect_of(&rt, id));
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.view.crop.settle,
        Some(CropSettle::Held),
        "a touch holds again"
    );
    wait(&mut rt, CROP_SETTLE_SECS * 3.0);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles while touching"
    );
    rt.pointer_up(cx, cy);
    settle(&mut rt, "settled", idle);
    assert!(
        rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "sharp tiles once settled"
    );
}

#[test]
fn settling_crop_tiles_do_not_restart_the_sharp_render() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, origin, img) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let (cx, cy) = crop_centre_on_screen(origin, img, crop_rect_of(&rt, id));
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + 30.0, cy + 10.0);
    let log_from = crate::test_seam::tiles_applied().len();
    settle_checking(&mut rt, "settled", idle, |rt, step| {
        assert!(
            !rt.state.preview_asks.settle_is_pending(),
            "step {step}: the gesture-end fallback was requested"
        );
    });
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
    let log = &crate::test_seam::tiles_applied()[log_from..];
    assert!(
        log.iter().any(|(_, _, _, coarse)| *coarse),
        "coarse tiles showed while settling: {log:?}"
    );
}

#[test]
fn a_held_crop_panel_control_holds_the_sharp_tiles() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, _, _) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let key = param_key(id, param_path!("crop.straighten"));
    scroll_into_every_scroller_around(&mut rt, &key);
    let (cx, cy) = rt.find(&key).expect("Straighten");
    rt.frame(1.0);
    rt.pointer_down(cx - 60.0, cy);
    rt.pointer_move(cx - 30.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx - 20.0, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        history::gesture_live(&rt.state),
        "the Straighten drag is live"
    );
    for _ in 0..((CROP_SETTLE_SECS * 3.0 * 60.0) as usize) {
        frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert!(
        rt.state.session.view.crop.settle.is_some(),
        "still held while the finger is down"
    );
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles while the control is held"
    );
    assert_ne!(
        rt.next_wake(),
        Some(std::time::Duration::ZERO),
        "a control held still asks for no frame after frame"
    );
    rt.pointer_up(cx - 20.0, cy);
    settle(&mut rt, "released", idle);
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
}

#[test]
fn the_crop_view_reframes_the_box_after_a_resize() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom().zoom;
    let tl = widgets::image_to_local(crop.min, test_frame(), img);
    let (hx, hy) = (origin[0] + tl.x, origin[1] + tl.y);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom().zoom,
        zoom_before,
        "the view holds still while the handle drags"
    );
    rt.pointer_up(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.animation().is_some(),
        "the view animates to the resized box"
    );
    settle(&mut rt, "reframed", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() < crop.width() - 0.01, "the handle shrank the box");
    assert!(
        rt.state.zoom().zoom > zoom_before,
        "the smaller box fills the stage"
    );
    assert_framed(&rt, id, "after the resize");
}

#[test]
fn a_crop_move_under_constrain_holds_scale_and_writes_the_box_at_100() {
    let mut rt = opened();
    let frame = test_frame();
    let h = frame.height();
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.5 * h, m + 0.5 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| {
        let path = |a: &str, b: &str| ParamPath::key(a).field(b);
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Progress::Completed,
        );
    });
    settle(&mut rt, "constrained", idle);
    rt.frame(0.0);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");
    let before = crop_rect_of(&rt, id);

    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let d = -15.0 * step as f32;
        rt.pointer_move(x + d, y + 0.5 * d);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            geometry_scale(&rt, id),
            scale,
            "Scale holds during the move"
        );
    }
    let moving = crop_rect_of(&rt, id);
    assert!(
        moving.center().x > before.center().x + 0.01,
        "the crop moved toward the centre: {before:?} -> {moving:?}"
    );
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "released", idle);
    let after = geometry_scale(&rt, id);
    assert_eq!(
        after, 100.0,
        "the release writes the box at 100 %, as the view shows it"
    );
}

fn crop_point_on_screen(rt: &Runtime<State>, pt: Pt) -> [f32; 2] {
    let stage = element_rect(rt, crate::stage::keys::PREVIEW);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(stage[2], stage[3]),
        rt.state.preview_aspect(),
    );
    let l = widgets::image_to_local(pt, test_frame(), img);
    [stage[0] + l.x, stage[1] + l.y]
}

#[test]
fn a_second_finger_keeps_a_crop_move_and_pinches() {
    use rune::TouchPhase;
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.touch(1, TouchPhase::Started, x, y, 0.0);
    rt.touch(1, TouchPhase::Moved, x + 15.0, y + 5.0, 0.02);
    rt.touch(1, TouchPhase::Moved, x + 30.0, y + 10.0, 0.04);
    rt.frame(1.0 / 60.0);
    let moved = crop_rect_of(&rt, id);
    assert!(
        moved.min.x < crop.min.x - 0.01,
        "the first finger moved the crop: {moved:?}"
    );
    let done = |rt: &Runtime<State>| crate::editor::history(&rt.state).done.len();
    let before = done(&rt);
    rt.touch(2, TouchPhase::Started, x + 30.0, y + 70.0, 0.06);
    rt.frame(1.0 / 60.0);
    assert_eq!(done(&rt), before, "the second finger commits nothing yet");
    assert!(!rt.state.session.jobs.rendered.is_pending(), "nor renders");
    rt.touch(1, TouchPhase::Moved, x + 30.0, y - 20.0, 0.08);
    rt.touch(2, TouchPhase::Moved, x + 30.0, y + 100.0, 0.10);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, x + 30.0, y + 100.0, 0.12);
    rt.touch(1, TouchPhase::Ended, x + 30.0, y - 20.0, 0.14);
    settle(&mut rt, "pinched", idle);
    assert_eq!(done(&rt), before + 1, "the move and the pinch are one edit");
    let r = crop_rect_of(&rt, id);
    let e = 1e-4;
    assert!(
        r.min.x >= moved.min.x - e
            && r.min.y >= moved.min.y - e
            && r.max.x <= moved.max.x + e
            && r.max.y <= moved.max.y + e,
        "the move was kept: {moved:?} -> {r:?}"
    );
    assert!(
        r.width() < moved.width() - 0.01,
        "spreading tightened the crop: {moved:?} -> {r:?}"
    );
    assert!(
        (r.width() / r.height() - crop.width() / crop.height()).abs() < 1e-3,
        "the pinch kept the aspect"
    );
    assert_framed(&rt, id, "after the pinch");

    let resized_from = r;
    let [hx, hy] = crop_point_on_screen(&rt, r.min);
    rt.frame(1.0);
    rt.touch(3, TouchPhase::Started, hx, hy, 2.0);
    rt.touch(3, TouchPhase::Moved, hx + 20.0, hy + 10.0, 2.02);
    rt.touch(3, TouchPhase::Moved, hx + 40.0, hy + 20.0, 2.04);
    rt.frame(1.0 / 60.0);
    let resized = crop_rect_of(&rt, id);
    assert!(
        resized.min.x > resized_from.min.x + 0.005,
        "the handle moved the corner: {resized_from:?} -> {resized:?}"
    );
    let (cx, cy) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.touch(4, TouchPhase::Started, cx + 60.0, cy + 60.0, 2.06);
    rt.frame(1.0 / 60.0);
    rt.touch(3, TouchPhase::Moved, hx, hy, 2.08);
    rt.touch(4, TouchPhase::Moved, cx + 100.0, cy + 100.0, 2.10);
    rt.frame(1.0 / 60.0);
    rt.touch(4, TouchPhase::Ended, cx + 100.0, cy + 100.0, 2.12);
    rt.touch(3, TouchPhase::Ended, hx, hy, 2.14);
    settle(&mut rt, "pinched after resize", idle);
    let after = crop_rect_of(&rt, id);
    assert!(
        after.width() < resized.width() - 0.005,
        "the resize was kept and the pinch tightened it: {resized:?} -> {after:?}"
    );
}

#[test]
fn a_crop_moved_to_the_photo_edge_stays_centred() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.275, 0.16), Pt::new(0.725, 0.46));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let centre = [stage[0] + stage[2] * 0.5, stage[1] + stage[3] * 0.5];
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=10 {
        rt.pointer_move(x, y + 40.0 * step as f32);
        rt.frame(1.0 / 60.0);
        let c = crop_point_on_screen(&rt, crop_rect_of(&rt, id).center());
        assert!(
            (c[0] - centre[0]).abs() < 1.0 && (c[1] - centre[1]).abs() < 1.0,
            "step {step}: the box stays centred on screen: {c:?} vs {centre:?}"
        );
    }
    rt.pointer_up(x, y + 400.0);
    settle(&mut rt, "moved to the edge", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.min.y.abs() < 1e-4, "the crop reached the top edge: {r:?}");
    let c = crop_point_on_screen(&rt, r.center());
    assert!(
        (c[0] - centre[0]).abs() < 1.0 && (c[1] - centre[1]).abs() < 1.0,
        "framed centred at the edge: {c:?} vs {centre:?}"
    );
}

#[test]
fn the_crop_view_has_no_reset_zoom_and_its_bottom_right_corner_drags() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom().is_zoomed());
    assert!(
        rt.find(crate::stage::keys::RESET_ZOOM).is_none(),
        "no reset-zoom pill"
    );
    let [x, y] = crop_point_on_screen(&rt, crop.max);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 20.0, y - 10.0);
    rt.pointer_move(x - 40.0, y - 20.0);
    rt.pointer_up(x - 40.0, y - 20.0);
    settle(&mut rt, "corner drag", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        r.max.x < crop.max.x - 0.01 && r.min == crop.min,
        "the bottom-right corner moved: {r:?}"
    );
}

#[test]
fn entering_the_crop_view_frames_a_small_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    settle(&mut rt, "geometry tab", |s| {
        idle(s) && s.session.shown.fit.crop_view() == crop_view(s)
    });
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "crop"));
    settle(&mut rt, "crop view again", |s| {
        idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    assert_framed(&rt, id, "a small crop on entry");
    assert!(
        rt.state.zoom().zoom > 4.0,
        "zoomed to the box: {}",
        rt.state.zoom().zoom
    );
}

#[test]
fn double_tapping_a_crop_handle_does_nothing() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop was not reset");
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo,
        "no edit"
    );
}

#[test]
fn growing_the_crop_with_a_corner_keeps_the_handle_on_screen() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.25), Pt::new(0.6, 0.375));
    let (id, _, _) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom().zoom;
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let d = -15.0 * step as f32;
        rt.pointer_move(x + d, y + d * 0.5);
        rt.frame(1.0 / 60.0);
        let r = crop_rect_of(&rt, id);
        let h = crop_point_on_screen(&rt, r.min);
        assert!(
            h[0] >= stage[0] - 0.5 && h[1] >= stage[1] - 0.5,
            "step {step}: the handle {h:?} stays on the stage {stage:?}"
        );
    }
    assert!(
        rt.state.zoom().zoom < zoom_before - 0.05,
        "the view zoomed out live: {zoom_before} -> {}",
        rt.state.zoom().zoom
    );
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "grown", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() > crop.width() + 0.01, "the box grew: {r:?}");
    assert_framed(&rt, id, "after growing");
}

#[test]
fn dragging_a_full_frame_crop_box_writes_nothing() {
    let mut rt = opened();
    let full = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (id, origin, img) = open_crop(&mut rt, full);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    let (x, y) = crop_centre_on_screen(origin, img, full);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
    assert!(rt.state.canvas_drag.is_none());

    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    rt.frame(0.0);
    settle(&mut rt, "crop view", |s| {
        idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
}

#[test]
fn committing_a_crop_shows_the_cropped_preview_at_once() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert_eq!(rt.state.preview.size(), (320, 200), "crop view: uncropped");
    let geometry_tab = rt
        .state
        .engine
        .get()
        .unwrap()
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .params
        .iter()
        .position(|p| p.key == "geometry")
        .unwrap();
    rt.update(|s, _| {
        s.session.picks.open_tab(id, geometry_tab);
        assert_eq!(crop_view(s), None);
        assert!(s.show_rough_crop(id), "the rough crop applies");
        assert_eq!(s.session.shown.fit.crop_view(), None);
        assert_eq!(s.session.shown.frame_px, ImageSize::new(160, 128));
    });
    let (w, h, rough) = rt
        .state
        .preview
        .to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
        .unwrap();
    assert_eq!((w, h), (160, 128), "the crop box's share of the preview");
    rt.update(|s, _| s.session.shown.fit.ask_for(Some(CropView::Crop(id))));
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "cropped render", idle);
    let (fw, fh, real) = rt
        .state
        .preview
        .to_rgba(&crate::readback::OffTheUiThread::checked_by_a_test())
        .unwrap();
    assert_eq!((fw, fh), (160, 128));
    let diff = rough
        .iter()
        .zip(&real)
        .map(|(a, b)| a.abs_diff(*b) as u64)
        .sum::<u64>() as f64
        / rough.len() as f64;
    assert!(
        diff < 2.0,
        "the rough crop shows what the render does: {diff}"
    );

    rt.update(|s, _| assert!(!s.show_rough_crop(id)));
}

#[test]
fn zooming_out_after_a_tilted_constrained_crop_refit_whose_fit_render_was_deduped_and_outrun_by_a_zoom_shows_the_refit_crop_view()
 {
    let mut rt = opened();
    let h = test_frame().height();
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.5 * h, m + 0.5 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    let path = |a: &str, b: &str| ParamPath::key(a).field(b);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Progress::Completed,
        );
    });
    settle(&mut rt, "tilt", idle);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");

    let held = rt.state.engine.get().unwrap().hold_renders();
    let smaller = Rect::new(Pt::new(0.2, 0.05), Pt::new(0.2 + 0.5 * h, 0.05 + 0.5 * h));
    rt.update(|s, _| {
        s.clear_zoom();
        set_param_value(
            s,
            id,
            &path("crop", "rect"),
            ParamValue::Rect(smaller),
            Progress::Completed,
        );
    });
    assert_ne!(
        geometry_scale(&rt, id),
        scale,
        "the box is written at 100 %"
    );
    assert!(
        rt.state.session.jobs.rendered.is_pending(),
        "the fit render is in flight"
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &path("crop", "rect"),
            ParamValue::Rect(smaller),
            Progress::Completed,
        );
    });
    rt.update(|s, _| {
        let mut by_hand = s.zoom();
        by_hand.zoom = 3.0;
        s.set_view(
            by_hand.transform(),
            crate::session::view::How::ComesToRestAndRenders,
        );
    });
    drop(held);
    settle(&mut rt, "zoomed", idle);
    rt.update(|s, _| s.reset_zoom());
    settle(&mut rt, "zoomed out", idle);
    let s = &rt.state;
    assert_eq!(
        s.session.shown.fit.drawn(),
        s.session.doc.drawn_version(),
        "the fit layer is current"
    );
    assert_eq!(s.session.shown.fit.crop_view(), Some(CropView::Crop(id)));
    assert!(
        s.session.shown.fit.rec() == s.preview_record().as_ref(),
        "the fit base shows the refit crop view"
    );
}

#[test]
fn a_crop_gesture_edits_the_record_once_on_release() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let stored = |rt: &Runtime<State>| {
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(id)
            .unwrap()
            .params()
            .at(param_path!("crop.rect"))
            .cloned()
    };
    let (rev, before) = (rt.state.session.doc.drawn_version(), stored(&rt));
    let done_before = crate::editor::history(&rt.state).done.len();
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        rt.pointer_move(x + 10.0 * step as f32, y);
        rt.frame(1.0 / 60.0);
    }
    let moving = crop_rect_of(&rt, id);
    assert!(
        (moving.min.x - crop.min.x).abs() > 0.01,
        "the box moved: {moving:?}"
    );
    assert!(
        rt.state.session.view.crop.draft.is_some(),
        "the gesture holds a draft box"
    );
    assert_eq!(
        rt.state.session.doc.drawn_version(),
        rev,
        "nothing is edited while the finger is down"
    );
    assert_eq!(
        stored(&rt),
        before,
        "the record keeps its crop while dragging"
    );
    assert!(
        !rt.state.session.jobs.rendered.is_pending(),
        "nothing renders while dragging"
    );
    rt.pointer_up(x + 40.0, y);
    settle(&mut rt, "released", idle);
    assert!(rt.state.session.view.crop.draft.is_none());
    assert!(
        rt.state.session.doc.drawn_version() > rev,
        "the release edits"
    );
    assert_eq!(
        crate::editor::history(&rt.state).done.len(),
        done_before + 1,
        "as one undo step"
    );
    assert_eq!(stored(&rt), Some(ParamValue::Rect(crop_rect_of(&rt, id))));
}

#[test]
fn a_second_finger_that_never_pinches_still_commits_the_drag() {
    use rune::TouchPhase;
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let done = |rt: &Runtime<State>| crate::editor::history(&rt.state).done.len();
    let before = done(&rt);
    rt.touch(1, TouchPhase::Started, x, y, 0.0);
    rt.touch(1, TouchPhase::Moved, x + 15.0, y + 5.0, 0.02);
    rt.touch(1, TouchPhase::Moved, x + 30.0, y + 10.0, 0.04);
    rt.frame(1.0 / 60.0);
    let moved = crop_rect_of(&rt, id);
    rt.touch(2, TouchPhase::Started, x + 30.0, y + 70.0, 0.06);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, x + 30.0, y + 70.0, 0.08);
    rt.touch(1, TouchPhase::Ended, x + 30.0, y + 10.0, 0.10);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    settle(&mut rt, "committed", |s| {
        idle(s) && s.session.view.crop.draft.is_none()
    });
    assert_eq!(done(&rt), before + 1, "one edit");
    let stored = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .find(id)
        .unwrap()
        .params()
        .at(param_path!("crop.rect"))
        .cloned();
    assert_eq!(
        stored,
        Some(ParamValue::Rect(moved)),
        "the drag's box was kept"
    );
}

#[test]
fn a_crop_move_begun_where_a_second_finger_ended_the_last_one_keeps_its_draft_and_lets_the_app_rest()
 {
    use rune::TouchPhase;
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.touch(1, TouchPhase::Started, x, y, 0.0);
    rt.touch(1, TouchPhase::Moved, x + 15.0, y + 5.0, 0.02);
    rt.touch(1, TouchPhase::Moved, x + 30.0, y + 10.0, 0.04);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Started, x + 30.0, y + 70.0, 0.06);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, x + 30.0, y + 70.0, 0.08);
    rt.touch(1, TouchPhase::Ended, x + 30.0, y + 10.0, 0.10);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.view.crop.draft.is_some(),
        "the ended move left its draft"
    );

    let done = |rt: &Runtime<State>| crate::editor::history(&rt.state).done.len();
    let before = done(&rt);
    let [x, y] = crop_point_on_screen(&rt, crop_rect_of(&rt, id).center());
    rt.touch(3, TouchPhase::Started, x, y, 0.12);
    rt.touch(3, TouchPhase::Moved, x - 15.0, y, 0.14);
    rt.touch(3, TouchPhase::Moved, x - 30.0, y, 0.16);
    rt.frame(1.0 / 60.0);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.view.crop.draft.is_some(),
        "the new move holds the draft"
    );
    assert_eq!(done(&rt), before, "nothing is written while it holds");
    assert_ne!(
        rt.next_wake(),
        Some(std::time::Duration::ZERO),
        "a finger that holds still asks for no frame after frame"
    );
    rt.touch(3, TouchPhase::Ended, x - 30.0, y, 0.7);
    settle(&mut rt, "released", idle);
    assert_eq!(done(&rt), before + 1, "both moves are one edit");
}

#[test]
fn a_crop_tool_that_writes_several_params_on_leaving_adds_no_undo_steps_to_the_crop() {
    let mut geometry = builtin_variant("bitmvk.geometry");
    geometry.callbacks.set_cropped(Arc::new(|_, _, _| {
        Ok(prism_core::params::ParamWrites::new()
            .with(param_path!("geometry.constrain").clone(), false)
            .with(param_path!("crop.flip_h").clone(), true))
    }));
    let mut rt = opened_with((390.0, 844.0), vec![geometry]);
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let done = |rt: &Runtime<State>| crate::editor::history(&rt.state).done.len();
    let before = done(&rt);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y);
    rt.pointer_move(x + 40.0, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + 40.0, y);
    settle(&mut rt, "cropped", idle);
    assert_eq!(done(&rt), before + 1, "the crop is one step");
    tap(&mut rt, &crate::tool_panel::keys::tab(id, "geometry"));
    settle(&mut rt, "the crop left", idle);
    assert_eq!(crop_view(&rt.state), None);
    let holds = |rt: &Runtime<State>, path: &ParamPath| {
        (rt.state.find_instance(id).unwrap().params())
            .at_as::<bool>(path)
            .unwrap()
    };
    assert!(!holds(&rt, param_path!("geometry.constrain")));
    assert!(holds(&rt, param_path!("crop.flip_h")));
    assert_eq!(done(&rt), before + 1, "what leaving writes joins the crop");
}

#[test]
fn a_constrained_corner_drag_refits_scale_only_on_release() {
    let mut rt = opened();
    let h = test_frame().height();
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.4 * h, m + 0.4 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    let path = |a: &str, b: &str| ParamPath::key(a).field(b);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &path("crop", "rect"),
            ParamValue::Rect(crop),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Progress::Completed,
        );
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Progress::Completed,
        );
    });
    settle(&mut rt, "constrained", idle);
    rt.frame(0.0);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");
    let r = crop_rect_of(&rt, id);
    let [hx, hy] = crop_point_on_screen(&rt, r.min);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for step in 1..=5 {
        rt.pointer_move(hx + 10.0 * step as f32, hy + 6.0 * step as f32);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            geometry_scale(&rt, id),
            scale,
            "Scale holds during the drag"
        );
    }
    assert!(crop_rect_of(&rt, id).width() < r.width(), "the box shrank");
    rt.pointer_up(hx + 50.0, hy + 30.0);
    settle(&mut rt, "released", idle);
    let after = geometry_scale(&rt, id);
    assert_eq!(
        after, 100.0,
        "the release takes Scale to 100 % (was {scale})"
    );
}

#[test]
fn a_crop_view_with_a_lost_base_render_heals() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| {
        s.session
            .shown
            .fit
            .forget_the_crop_view_and_the_heal_for_a_test();
    });
    assert!(!rt.state.session.jobs.rendered.is_pending());
    let landed = crate::test_seam::fits_applied().len();
    settle(&mut rt, "healed", |s| {
        idle(s) && s.session.shown.fit.crop_view() == Some(CropView::Crop(id))
    });
    assert!(
        crate::test_seam::fits_applied().len() > landed,
        "poll re-rendered the fit"
    );
    assert_eq!(
        rt.state.session.shown.fit.healed_for(),
        Some((
            rt.state.session.doc.drawn_version(),
            Some(CropView::Crop(id))
        ))
    );
}

fn tilted_geometry_after_a_crop(rt: &mut Runtime<State>) -> (InstanceId, InstanceId) {
    let eng = rt.state.engine.cloned().unwrap();
    let geometry = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap()
        .clone();
    let ids = rt.state.apply(Change::COMPLETED, |rec| {
        let (upstream, tilted) = (rec.instance(&geometry), rec.instance(&geometry));
        let ids = (upstream.id(), tilted.id());
        rec.push(Place::Stack, StackEntry::Tool(upstream));
        rec.push(Place::Stack, StackEntry::Tool(tilted));
        ids
    });
    let ids = ids.expect("an open photo");
    rt.update(|s, _| {
        set_param_value(
            s,
            ids.0,
            &param_path!("crop").clone().field("aspect"),
            ParamValue::Enum("free".into()),
            Progress::Completed,
        );
        set_param_value(
            s,
            ids.1,
            &param_path!("geometry").clone().field("rotate"),
            ParamValue::Float(10.0),
            Progress::Completed,
        );
    });
    ids
}

fn crop_upstream_to_a_tall_strip(rt: &mut Runtime<State>, upstream: InstanceId) {
    let tall = Rect::new(Pt::new(0.4, 0.0), Pt::new(0.6, 0.75));
    rt.update(|s, _| {
        set_param_value(
            s,
            upstream,
            &param_path!("crop").clone().field("rect"),
            ParamValue::Rect(tall),
            Progress::Completed,
        )
    });
}

fn scale_of(rt: &Runtime<State>, id: InstanceId) -> f32 {
    rt.state
        .find_instance(id)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("geometry.scale"))
        .unwrap()
}

#[test]
fn a_constrained_geometry_refits_when_an_earlier_tool_changes_its_frame() {
    let mut rt = opened();
    let (upstream, tilted) = tilted_geometry_after_a_crop(&mut rt);
    let fitted_to_the_whole_frame = scale_of(&rt, tilted);
    crop_upstream_to_a_tall_strip(&mut rt, upstream);
    let eng = rt.state.engine.cloned().unwrap();
    let rec = rt.state.session.doc.rec().unwrap();
    let ctx = eng.tool_ctx(Caller::Plan, rec, tilted).unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    let refit = def
        .on_ctx_change(Caller::Plan, rec.find(tilted).unwrap().params(), &ctx)
        .defined()
        .unwrap()
        .unwrap();
    let fitted_to_the_strip = refit.at_as::<f32>(param_path!("geometry.scale")).unwrap();
    assert_ne!(
        fitted_to_the_strip, fitted_to_the_whole_frame,
        "the strip needs another zoom"
    );
    assert_eq!(
        scale_of(&rt, tilted),
        fitted_to_the_strip,
        "the edit that changed the frame refit the tool after it"
    );
}

#[test]
fn a_geometry_whose_context_hook_fails_keeps_its_params_and_the_failure_is_reported() {
    let mut geometry = builtin_variant("bitmvk.geometry");
    geometry.callbacks.set_on_ctx_change(Arc::new(|_, _, _| {
        Err("cannot follow this frame".to_string().into())
    }));
    let mut rt = opened_with((390.0, 844.0), vec![geometry]);
    let (upstream, tilted) = tilted_geometry_after_a_crop(&mut rt);
    let before = rt.state.find_instance(tilted).unwrap().params().clone();
    crop_upstream_to_a_tall_strip(&mut rt, upstream);
    assert_eq!(rt.state.find_instance(tilted).unwrap().params(), &before);
    let reason = rt
        .state
        .hook_failures
        .borrow()
        .latest_reason(
            &ToolId::new("bitmvk.geometry"),
            prism_core::tool::Hook::OnCtxChange,
            prism_core::tool::HookFault::Errored,
        )
        .map(str::to_string);
    assert!(
        reason.is_some_and(|r| r.contains("cannot follow this frame")),
        "the failure is reported"
    );
}

#[test]
fn every_route_that_ends_a_hold_leaves_no_hold_anywhere() {
    use crate::photo_gesture::PhotoGesture;
    type Route = fn(&mut Runtime<State>, (f32, f32));
    let routes: [(&str, Route); 8] = [
        ("release", |rt, (x, y)| rt.pointer_up(x, y)),
        ("pointer cancel", |rt, _| rt.cancel_pointer()),
        ("second finger", |rt, (x, y)| {
            rt.magnify_event(MagnifyEvent::new(0.5).at(x, y).wheel(true))
        }),
        ("two-finger wheel", |rt, (x, y)| {
            let mut pan = WheelEvent::new(0.0, 40.0)
                .at(x, y)
                .phase(GesturePhase::Moved);
            pan.touch = true;
            pan.precise = true;
            rt.wheel_event(pan);
        }),
        ("tool opened", |rt, _| {
            rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")))
        }),
        ("undo", |rt, _| {
            rt.update(|s, tx| crate::history::step(s, crate::history::Dir::Undo, tx))
        }),
        ("photo closed", |rt, _| rt.update(|s, _| s.end_session())),
        ("hold ended elsewhere", |rt, _| {
            rt.update(|s, _| s.end_original_hold())
        }),
    ];
    for (route, end) in routes {
        let mut rt = opened();
        rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
        settle(&mut rt, "a step to undo", idle);
        let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
        rt.frame(1.0);
        rt.pointer_down(at.0, at.1);
        for _ in 0..25 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.state.session.original.holding(),
            "{route}: the press became a hold"
        );
        end(&mut rt, at);
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.session.original.holding(),
            "{route}: the original is no longer held"
        );
        assert!(
            matches!(
                rt.state.session.drags.photo,
                None | Some(PhotoGesture::PressSpent)
                    | Some(PhotoGesture::Pinch)
                    | Some(PhotoGesture::Wheel)
            ),
            "{route}: the gesture slot is a spent press or the view gesture that ended the hold: {:?}",
            rt.state.session.drags.photo
        );
    }
}

#[test]
fn releasing_a_press_spent_by_a_pinch_before_the_pinch_ends_leaves_no_view_gesture_open() {
    let mut rt = opened();
    let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(at.0, at.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.original.holding(),
        "the press became a hold"
    );
    rt.magnify_event(
        MagnifyEvent::new(0.2)
            .at(at.0, at.1)
            .phase(GesturePhase::Began),
    );
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.original.holding(),
        "the pinch ended the hold"
    );
    assert!(
        rt.state
            .session
            .drags
            .photo
            .as_ref()
            .is_some_and(crate::photo_gesture::PhotoGesture::spent),
        "the press is spent"
    );
    assert!(
        rt.state.session.view.gesture_running(),
        "the pinch opened a view gesture"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.view.gesture_running(),
        "the release ends the view gesture like any release"
    );
}

#[test]
fn a_photo_gesture_ends_when_the_preview_it_acts_on_goes_away() {
    use crate::photo_gesture::PhotoGesture;
    let mut rt = opened();
    let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(at.0, at.1);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        let zooming = PhotoGesture::pressed_for_a_second_tap(
            crate::geometry::StagePt::new(at.0, at.1),
            1.0,
            crate::geometry::StagePt::ORIGIN,
        )
        .becomes_once_moved(StagePt::new(0.0, 100.0));
        assert!(zooming.as_ref().is_some_and(PhotoGesture::frees_the_pan));
        s.session.drags.photo = zooming;
        s.stop_showing_the_preview();
    });
    assert_eq!(
        rt.state.session.drags.photo, None,
        "no gesture is left on a photo that is not shown"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.drags.photo, None,
        "the release of a pointer the preview left ends nothing more"
    );
}

#[test]
fn a_hold_ended_by_selecting_a_tool_spends_the_rest_of_its_press() {
    let mut rt = opened();
    let at = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(at.0, at.1);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.session.original.holding(),
        "the press became a hold"
    );
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.original.holding(),
        "selecting the tool ended the hold"
    );
    let drawn = rt.state.session.doc.drawn_version();
    let view = rt.state.zoom().transform();
    let moved = (
        at.0 + 4.0 * RUNE_TOUCH_SLOP_PT,
        at.1 + 2.0 * RUNE_TOUCH_SLOP_PT,
    );
    rt.pointer_move(moved.0, moved.1);
    rt.frame(1.0 / 60.0);
    assert!(
        !crate::photo_adjust::active(&rt.state),
        "the move starts no adjust"
    );
    rt.pointer_up(moved.0, moved.1);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.doc.drawn_version(),
        drawn,
        "the photo was not edited"
    );
    assert_eq!(rt.state.zoom().transform(), view, "the view did not pan");
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "the release did not toggle the chrome"
    );
    assert!(
        rt.state.session.drags.photo.is_none(),
        "the release returned the slot to rest"
    );
}

fn presented_photo(rt: &Runtime<State>) -> [f32; 4] {
    rt.presented(crate::stage::keys::PREVIEW_FIT)
        .expect("the photo is drawn")
        .0
}

fn zoom_into_the_middle(rt: &mut Runtime<State>, zoom: f32) {
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let frame_px = s.session.shown.frame_px;
        let middle = s.zoom().stage_size().centre();
        s.change_view(crate::session::view::How::ComesToRestAndRenders, |z| {
            z.zoom_at(zoom, middle, aspect, frame_px)
        });
    });
    settle(rt, "zoomed tiles", idle);
}

fn panel_below(rt: &Runtime<State>) -> f32 {
    rt.state.session.stage.target.chrome.below
}

const PRESENCE: &str = "tool-bitmvk.presence";
const TONE_CURVE: &str = "tool-bitmvk.tone_curve";

#[test]
fn switching_tools_of_other_panel_heights_while_zoomed_leaves_the_photo_where_it_is() {
    for photo_size in [ImageSize::new(1800, 900), ImageSize::new(900, 1800)] {
        switch_tools_while_zoomed_on(photo_size);
    }
}

fn switch_tools_while_zoomed_on(photo_size: ImageSize) {
    let mut rt = big_opened_at(photo_size);
    tap(&mut rt, PRESENCE);
    settle(&mut rt, "presence", idle);
    zoom_into_the_middle(&mut rt, 6.0);
    for (to, way) in [
        (TONE_CURVE, "to Tone Curve"),
        (PRESENCE, "back to Presence"),
    ] {
        let what = format!("{photo_size:?} {way}");
        past_stage_motion(&mut rt);
        rt.frame(1.0 / 60.0);
        let (photo, below) = (presented_photo(&rt), panel_below(&rt));
        let percent = rt
            .state
            .zoom()
            .display_percent(rt.state.session.shown.frame_px);
        tap(&mut rt, to);
        assert!(
            (panel_below(&rt) - below).abs() > 1.0,
            "{what}: the panels differ in height"
        );
        assert!(
            rt.state.session.stage.anim.is_some(),
            "{what}: the panel animates"
        );
        for frame in 0..40 {
            let now = presented_photo(&rt);
            assert!(
                now.iter().zip(photo).all(|(a, b)| (a - b).abs() < 0.5),
                "{what}, frame {frame}: the photo moved from {photo:?} to {now:?}"
            );
            rt.frame(1.0 / 60.0);
        }
        assert!(stage_settled(&rt.state), "{what}: the panel settled");
        assert_eq!(
            rt.state
                .zoom()
                .display_percent(rt.state.session.shown.frame_px),
            percent,
            "{what}: the zoom keeps its pixel scale"
        );
    }
}

#[test]
fn a_zoomed_photo_slides_to_fill_the_stage_a_shorter_panel_uncovers() {
    let mut rt = big_opened();
    tap(&mut rt, PRESENCE);
    settle(&mut rt, "presence", idle);
    let presence_below = panel_below(&rt);
    tap(&mut rt, TONE_CURVE);
    past_stage_motion(&mut rt);
    let (taller, shorter) = match panel_below(&rt) > presence_below {
        true => (TONE_CURVE, PRESENCE),
        false => (PRESENCE, TONE_CURVE),
    };
    if taller == PRESENCE {
        tap(&mut rt, PRESENCE);
        past_stage_motion(&mut rt);
    }
    zoom_into_the_middle(&mut rt, 6.0);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.change_view(crate::session::view::How::ComesToRestAndRenders, |z| {
            z.set_pan(StagePt::new(0.0, -1e5), aspect)
        });
    });
    settle(&mut rt, "panned to the photo's bottom edge", idle);
    rt.frame(1.0 / 60.0);
    let photo = presented_photo(&rt);
    let stage_before = rt.state.zoom().stage_size();
    tap(&mut rt, shorter);
    let grew = rt.state.zoom().stage_size().height - stage_before.height;
    assert!(grew > 1.0, "the shorter panel uncovers more stage");
    let mut last = photo;
    for frame in 0..40 {
        let now = presented_photo(&rt);
        assert!(
            (now[2] - photo[2]).abs() < 0.5 && (now[3] - photo[3]).abs() < 0.5,
            "frame {frame}: the photo keeps its size, {photo:?} then {now:?}"
        );
        assert!(
            (now[1] - last[1]).abs() < grew * 0.5,
            "frame {frame}: the photo slides, it does not jump: {last:?} then {now:?}"
        );
        last = now;
        rt.frame(1.0 / 60.0);
    }
    assert!(
        (last[1] - photo[1] - grew).abs() < 0.5,
        "the photo's bottom edge follows the stage's down by {grew}: {photo:?} then {last:?}"
    );
    settle(&mut rt, "tiles for the uncovered strip", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

#[test]
fn a_photo_zoomed_just_past_fit_eases_to_the_fit_of_a_stage_a_shorter_panel_grows() {
    let mut rt = big_opened_at(ImageSize::new(900, 1800));
    tap(&mut rt, PRESENCE);
    settle(&mut rt, "presence", idle);
    let presence_below = panel_below(&rt);
    tap(&mut rt, TONE_CURVE);
    past_stage_motion(&mut rt);
    let (taller, shorter) = match panel_below(&rt) > presence_below {
        true => (TONE_CURVE, PRESENCE),
        false => (PRESENCE, TONE_CURVE),
    };
    if taller == PRESENCE {
        tap(&mut rt, PRESENCE);
        past_stage_motion(&mut rt);
    }
    zoom_into_the_middle(&mut rt, 1.02);
    assert!(rt.state.zoom().is_zoomed());
    rt.frame(1.0 / 60.0);
    let photo = presented_photo(&rt);
    tap(&mut rt, shorter);
    assert!(
        !rt.state.zoom().is_zoomed(),
        "held at its pixel scale the photo would be smaller than the new fit"
    );
    let mut last = photo;
    for frame in 0..40 {
        let now = presented_photo(&rt);
        assert!(
            (now[3] - last[3]).abs() < 10.0,
            "frame {frame}: the photo eases to the fit, it does not jump: {last:?} then {now:?}"
        );
        last = now;
        rt.frame(1.0 / 60.0);
    }
    assert!(stage_settled(&rt.state));
    assert!(
        last[3] > photo[3],
        "the photo grew to the taller stage's fit"
    );
}

#[test]
fn a_perspective_crop_corner_drags_alone_as_one_edit_and_undo_puts_it_back() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.aspect"),
            ParamValue::Enum("perspective".into()),
            Progress::Completed,
        );
    });
    settle(&mut rt, "perspective", idle);
    rt.frame(1.0);
    let corners = |rt: &Runtime<State>| {
        let s = &rt.state;
        let drawn = s.drawn_instance(id).expect("drawn");
        let def = s.cropping_tool(id).expect("geometry");
        let ctx = s.tool_ctx_cached(s.find_instance(id).unwrap()).unwrap();
        let handles = s.hook_value(
            def,
            def.callbacks.handles(Caller::Gesture, drawn.params(), &ctx),
        );
        crate::crop_frame::CropOutline::of_handles(&handles.expect("handles"))
            .expect("an outline")
            .corners
    };
    let before = corners(&rt);
    let undo = rt.state.session.doc.history().len(history::Dir::Undo);
    let [x, y] = crop_point_on_screen(&rt, before[0]);
    let target = Pt::new(before[0].x + 0.1, before[0].y + 0.02);
    let [tx, ty] = crop_point_on_screen(&rt, target);
    let near = |a: Pt, b: Pt| a.dist(b) < 2e-3;
    let moved_alone =
        |now: [Pt; 4]| near(now[0], target) && (1..4).all(|i| near(now[i], before[i]));
    rt.pointer_down(x, y);
    rt.pointer_move((x + tx) * 0.5, (y + ty) * 0.5);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(tx, ty);
    rt.frame(1.0 / 60.0);
    assert!(moved_alone(corners(&rt)), "mid-drag: {:?}", corners(&rt));
    rt.pointer_up(tx, ty);
    settle(&mut rt, "corner moved", idle);
    let after = corners(&rt);
    assert!(moved_alone(after), "{before:?} -> {after:?}");
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo + 1,
        "one edit"
    );
    assert_framed(&rt, id, "after the drag");

    let [x, y] = crop_point_on_screen(&rt, crop_rect_of(&rt, id).center());
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 15.0, y + 5.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + 30.0, y + 10.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + 30.0, y + 10.0);
    settle(&mut rt, "crop moved", idle);
    let moved = corners(&rt);
    let by = Pt::new(moved[0].x - after[0].x, moved[0].y - after[0].y);
    assert!(by.x < -1e-3, "the whole shape moves: {by:?}");
    assert!((0..4).all(|i| near(moved[i], Pt::new(after[i].x + by.x, after[i].y + by.y))));

    for _ in 0..2 {
        tap(&mut rt, "undo");
        settle(&mut rt, "undone", idle);
    }
    assert!((0..4).all(|i| near(corners(&rt)[i], before[i])), "undone");
}
