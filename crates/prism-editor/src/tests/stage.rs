//! The photo stage: zoom, pan, pinch, holds, taps and the crop view.

use super::*;

/// The furthest pan the current stage, zoom and aspect allow on each axis.
fn max_pan(s: &State) -> [f32; 2] {
    let stage = s.zoom.stage_size();
    let fit = s.zoom.fit_rect(stage[0], stage[1], s.preview_aspect());
    [
        ((fit[2] * s.zoom.zoom - stage[0]) * 0.5).max(0.0),
        ((fit[3] * s.zoom.zoom - stage[1]) * 0.5).max(0.0),
    ]
}

#[test]
fn slider_single_tap_relative_drag_and_off_thumb_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.update(|s, _| set_param(s, id, &path, 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);

    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    // 80 pt left of centre is well off the thumb (which sits right of centre at +1.5 EV).
    let off_x = cx - 80.0;
    let on_x = cx + 80.0;

    // 1. A single tap off-thumb steps one notch: left of the thumb decreases by 1% of range.
    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.4).abs() < 1e-4,
        "left tap steps down one 0.1 EV notch"
    );
    // Right of the thumb steps back up by the same notch.
    rt.pointer_down(on_x, cy);
    rt.pointer_up(on_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.5).abs() < 1e-4,
        "right tap steps up one notch"
    );

    // 2. Dragging starting off-thumb moves the value RELATIVELY by the drag delta.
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

    // 3. Double-tap off-thumb: acts as two step-taps (never resets to default).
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

    // 4. Double-tap ON the thumb: resets cleanly to the schema default (0.0).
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
    let eng = rt.state.engine.clone().unwrap();
    let initial_proxies = eng.debug_stats().proxy_builds;
    rt.frame(0.0);
    assert!(
        rt.find("reset-zoom").is_none(),
        "reset-zoom button hidden at fit"
    );
    let (px, py) = rt.find("preview").expect("preview");

    // 1. Two-finger touch pinch zooms about the pinch centre via GPU frame transform (deferring
    //    tile rendering until gesture end), shows reset-zoom, and renders sharp ROI on release
    //    without rebuilding the full-frame fit proxy.
    let gen_before_pinch = rt.state.generation.load(Ordering::SeqCst);
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 75.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 75.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom.zoom > 1.8,
        "pinch zoomed in: {}",
        rt.state.zoom.zoom
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before_pinch,
        "no engine/tile render scheduled mid-pinch"
    );
    assert!(
        rt.find("reset-zoom").is_some(),
        "reset-zoom button visible while zoomed"
    );
    // Release both fingers -> Final sharp tiles (+ margin ring) land immediately.
    rt.touch(2, TouchPhase::Ended, px + 75.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 75.0, py, 0.05);
    settle(&mut rt, "final pinch tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_before = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis_before.is_empty(), "visible pyramid tiles rendered");
    let min_u_before = vis_before
        .iter()
        .map(|slot| rt.state.tile_cache.get(slot).unwrap().uv[0])
        .fold(f32::INFINITY, f32::min);
    let max_u_before = vis_before
        .iter()
        .map(|slot| rt.state.tile_cache.get(slot).unwrap().uv[2])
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

    // 2. One-finger drag pans while zoomed and shifts the visible tiles.
    let pan_before = rt.state.zoom.pan;
    let uv_before = rt.state.zoom.visible_uv(rt.state.preview_aspect());
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 60.0, py + 25.0);
    rt.pointer_up(px + 60.0, py + 25.0);
    settle(&mut rt, "pan tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        (rt.state.zoom.pan[0] - pan_before[0]).abs() > 10.0,
        "one-finger drag panned horizontally: {:?} -> {:?}",
        pan_before,
        rt.state.zoom.pan
    );
    let uv_after = rt.state.zoom.visible_uv(rt.state.preview_aspect());
    assert!(
        uv_after[0] < uv_before[0],
        "panning right shifted visible UV left: {:?} -> {:?}",
        uv_before,
        uv_after
    );

    // 3. Tapping reset-zoom returns to fit and hides the button.
    tap(&mut rt, "reset-zoom");
    settle(&mut rt, "reset zoom", idle);
    assert!(!rt.state.zoom.is_zoomed());
    rt.frame(0.0);
    assert!(rt.find("reset-zoom").is_none());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))),
        "no tile elements mounted at fit"
    );

    // 4. Double-tap on photo toggles fit <-> 100%.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(
        !rt.state.zoom.is_zoomed(),
        "second double-tap returned to fit"
    );
}

#[test]
fn rotating_while_zoomed_rebuilds_the_tile_for_the_new_frame() {
    let mut rt = big_opened();
    // The Geometry tab: the Crop & Rotate view frames its box and has no free view zoom.
    let id = open_geometry_tab(&mut rt);
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.frame_px;

    rt.update(|s, _| set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final));
    settle(&mut rt, "rotated while zoomed", |s| {
        idle(s)
            && s.frame_px != before
            && s.base_frame_px == s.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    assert_eq!(
        rt.state.frame_px,
        (before.1, before.0),
        "rotate 90° swaps the output frame"
    );
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis.is_empty());
    for slot in &vis {
        let tile = rt.state.tile_cache.get(slot).expect("fresh rotated tile");
        assert_eq!(tile.frame_px, rt.state.frame_px);
    }
    let max = max_pan(&rt.state);
    assert!(
        rt.state.zoom.pan[0] <= max[0] + 1e-3 && rt.state.zoom.pan[1] <= max[1] + 1e-3,
        "pan re-clamped for the new aspect: {:?} within {max:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn opening_geometry_while_zoomed_refreshes_the_base_and_tile() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("straighten".into())],
            6.0,
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("rect".into())],
            ParamValue::Rect(Rect::new(Pt::new(0.3, 0.3), Pt::new(0.7, 0.7))),
            Quality::Final,
        );
    });
    settle(&mut rt, "cropped", idle);
    // Close Crop & Rotate: the preview becomes the cropped output.
    close_panel(&mut rt);
    settle(&mut rt, "cropped preview", idle);
    let cropped_frame = rt.state.frame_px;

    // Zoom while the cropped preview is the base.
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed crop", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // Re-open Geometry: the panel shows Crop & Rotate, so the preview must become the
    // uncropped frame; the base and the pyramid tiles both have to follow it.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "uncropped base and tiles", |s| {
        idle(s)
            && crop_view(s) == Some(CropView::Crop(id))
            && s.base_crop_view == Some(CropView::Crop(id))
            && s.zoom.is_zoomed()
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let eng = rt.state.engine.clone().unwrap();
    let mut uncropped = rt.state.rec.clone().unwrap();
    uncropped.find_mut(id).unwrap().params =
        prism_tools::geometry_uncropped(&rt.state.find_instance(id).unwrap().params).unwrap();
    let want_frame = eng
        .render_size(&uncropped, RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(
        rt.state.frame_px,
        (want_frame.w, want_frame.h),
        "the uncropped frame replaced the cropped one"
    );
    assert_ne!(
        rt.state.frame_px, cropped_frame,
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
        let tile = rt.state.tile_cache.get(slot).expect("uncropped tile");
        assert_eq!(tile.frame_px, rt.state.frame_px);
    }
}

#[test]
fn panning_before_the_rotated_fit_lands_still_refreshes_the_base() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.frame_px;

    // Rotation changes the output frame: `render_inner` sees the new `render_size` differs
    // from `base_frame_px` and starts a fit refresh directly. Pan before it lands.
    rt.update(|s, _| {
        set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final);
        assert!(s.rendered.is_pending(), "fit refresh started immediately");
        assert_eq!(s.frame_px, before, "frame_px waits for the new fit base");
        let aspect = s.preview_aspect();
        s.zoom.pan_by(20.0, 10.0, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "base refreshed for the rotated frame", |s| {
        idle(s)
            && s.frame_px == (before.1, before.0)
            && s.base_frame_px == s.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(rt.state.frame_px, (before.1, before.0));
    assert_eq!(rt.state.base_frame_px, rt.state.frame_px);
    let (w, h) = rt.state.preview.with_rgba(|w, h, _| (w, h)).unwrap();
    let want = before.1 as f32 / before.0 as f32;
    assert!(
        (w as f32 / h as f32 - want).abs() < 0.05,
        "the fit base has the rotated shape: {w}x{h}, want aspect {want}"
    );
}

#[test]
fn panning_before_the_crop_view_fit_lands_still_shows_the_overlay() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    // Close the panel and zoom in on the cropped output.
    close_panel(&mut rt);
    settle(&mut rt, "cropped preview", idle);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // Re-open Geometry, pan, and supersede its fit with a render in the same turn:
    // `base_crop_view` mismatches `crop_view(s)`, so `render` still forces the fit base.
    rt.update(|s, _| {
        tap_tool(s, &ToolId::new("builtin.geometry"));
        let aspect = s.preview_aspect();
        s.zoom.pan_by(25.0, 10.0, aspect);
        s.render_fit(Quality::Final);
        s.render(Quality::Final);
    });
    settle(
        &mut rt,
        "crop-view base lands despite the superseded fit",
        |s| {
            idle(s)
                && crop_view(s) == Some(CropView::Crop(id))
                && s.base_crop_view == Some(CropView::Crop(id))
        },
    );
    rt.frame(0.0);
    assert!(
        rt.find(&format!("on-canvas-{}", id.0)).is_some(),
        "the crop overlay must appear after the pan won the race"
    );
}

#[test]
fn disabling_geometry_hides_its_crop_view_and_overlay() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.frame(0.0);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert!(rt.find(&format!("on-canvas-{}", id.0)).is_some());

    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "geometry disabled", idle);
    assert_eq!(crop_view(&rt.state), None, "a disabled crop has no overlay");
    rt.frame(0.0);
    assert!(
        rt.find(&format!("on-canvas-{}", id.0)).is_none(),
        "the on-canvas box is hidden with the disabled tool"
    );
}

#[test]
fn reopening_an_unedited_pending_geometry_starts_on_crop_and_rotate() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    assert_eq!(rt.state.tabs.get(&id), Some(&1), "Geometry tab is open");

    close_panel(&mut rt);
    rt.frame(0.0);
    assert!(rt.state.pending.is_none());
    assert!(
        !rt.state.tabs.contains_key(&id),
        "closing the unedited pending tool drops its tab choice"
    );

    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    let reopened = rt
        .state
        .pending
        .as_ref()
        .expect("pending geometry again")
        .id;
    assert_eq!(
        reopened, id,
        "the next id is reused until the tool is edited"
    );
    let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    let rotate = [Seg::Key("geometry".into()), Seg::Key("rotate".into())];
    assert_eq!(rt.state.tabs.get(&reopened).copied().unwrap_or(0), 0);
    assert!(rt.find(&param_key(reopened, &straighten)).is_some());
    assert!(
        rt.find(&param_key(reopened, &rotate)).is_none(),
        "Crop & Rotate is the open tab again"
    );
}

#[test]
fn pan_stays_clamped_when_the_panel_toggles() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "panel open", idle);
    let open_stage = rt.state.zoom.stage_size();

    // Zoom far enough that the image is taller than the stage, then pin the pan to its
    // bottom limit while the panel is open.
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(6.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.zoom.pan_by(0.0, 1e6, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed to the bottom", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let open_max = max_pan(&rt.state);
    assert!(
        open_max[1] > 1.0 && (rt.state.zoom.pan[1] - open_max[1]).abs() < 1e-3,
        "pan reached the open-panel bottom limit: {:?} / {open_max:?}",
        rt.state.zoom.pan
    );

    close_panel(&mut rt);
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let closed_stage = rt.state.zoom.stage_size();
    assert!(
        closed_stage[1] > open_stage[1] + 1.0,
        "closing the panel grew the stage: {open_stage:?} -> {closed_stage:?}"
    );
    let closed_max = max_pan(&rt.state);
    assert!(
        closed_max[1] < open_max[1] - 1.0,
        "the closed stage has a lower allowed pan: {open_max:?} -> {closed_max:?}"
    );
    assert!(
        (rt.state.zoom.pan[1] - closed_max[1]).abs() < 1e-3,
        "pan re-clamped after the panel closed: {:?} / {closed_max:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn on_canvas_handles_map_correctly_when_zoomed_and_panned() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let eng = rt.state.engine.clone().unwrap();
    let frame = eng
        .tool_ctx(rt.state.rec.as_ref().unwrap(), id)
        .unwrap()
        .frame;
    // Place the crop rect inside the middle of the frame so its top-left corner stays inside
    // the zoomed viewport after zooming & panning.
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
            Quality::Final,
        )
    });
    settle(&mut rt, "initial crop", idle);
    rt.frame(0.0);

    // Zoom in 2.5× about the centre and pan slightly.
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        s.zoom
            .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, frame_px);
        s.zoom.pan_by(20.0, -10.0, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", idle);
    rt.frame(0.0);

    let (pcx, pcy) = rt.find("preview").expect("preview centre");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local[0], oy + handle_local[1]);

    // Drag the top-left crop corner handle by (+40, +20) screen points; image-space delta
    // must match 40/img_w * frame_w and 20/img_h * frame_h.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.pointer_up(hx + 40.0, hy + 20.0);
    settle(&mut rt, "zoomed handle drag", idle);
    let Some(ParamValue::Rect(moved_rect)) = current_value(&rt.state, id, &rect_path).cloned()
    else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 40.0 / img[2] * frame.width();
    let expected_y = start_rect.min.y + 20.0 / img[3] * frame.height();
    assert!(
        (moved_rect.min.x - expected_x).abs() < 1e-3
            && (moved_rect.min.y - expected_y).abs() < 1e-3,
        "handle mapped accurately while zoomed+panned: got {:?}, expected ({expected_x}, {expected_y})",
        moved_rect.min
    );
}

#[test]
fn crop_handle_drag_updates_rect_and_output_size() {
    let mut rt = opened(); // 320×200 photo
    let full_w = preview_width(&rt.state);
    let eng = rt.state.engine.clone().unwrap();

    // Open Geometry through the normal toolbar tap flow (starts pending at default 0..100 rect).
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    rt.frame(1.0);
    rt.frame(0.0);
    // The crop handles mount once the uncropped base render lands.
    settle(&mut rt, "uncropped base", idle);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let aspect_path = [Seg::Key("crop".into()), Seg::Key("aspect".into())];
    let rot90_path = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview centre");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());

    // 1. Grab the bottom-right corner handle (comp = 2) and drag inward by (-60, -40) pt.
    // Nudge 2 pt inward so the press lands strictly inside the preview bounds (well within HIT_R).
    let br = widgets::image_to_local(frame.max, frame, img);
    let (hx, hy) = (ox + br[0] - 2.0, oy + br[1] - 2.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx - 60.0, hy - 40.0);
    rt.pointer_up(hx - 60.0, hy - 40.0);
    settle(&mut rt, "br handle drag", idle);

    assert!(rt.state.pending.is_none(), "drag promoted pending geometry");
    assert_eq!(rt.state.selected, Some(id));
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
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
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

    // 2. Switch aspect to 1:1 (Enum(2)), reset rect to full, drag top-left inward -> stays square.
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Quality::Final,
        );
        set_param_value(s, id, &aspect_path, ParamValue::Enum(2), Quality::Final);
    });
    settle(&mut rt, "1:1 aspect", idle);
    rt.frame(0.0);

    // Effective 1:1 rect centered inside 1.0 × 0.625 is [0.1875..0.8125, 0..0.625].
    let eff_tl = Pt::new((1.0 - frame.height()) * 0.5, 0.0);
    let img2 = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let tl = widgets::image_to_local(eff_tl, frame, img2);
    let (tx, ty) = (ox + tl[0], oy + tl[1]);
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
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert!(
        (out2.w as i32 - out2.h as i32).abs() <= 1 && out2.w < 200,
        "rendered output is square and smaller than 200px: {out2:?}"
    );

    // 3. Rotate 90° CW (portrait pre_crop_frame 0.625 × 1.0) with Free aspect, drag bottom-right.
    rt.update(|s, _| {
        set_param_value(s, id, &aspect_path, ParamValue::Enum(1), Quality::Final);
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Quality::Final,
        );
        set_param_value(s, id, &rot90_path, ParamValue::Enum(1), Quality::Final);
    });
    settle(&mut rt, "rotate 90", idle);
    rt.frame(0.0);

    let pre_rot = Rect::new(Pt::new(0.0, 0.0), Pt::new(200.0 / 320.0, 1.0));
    let img3 = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let br3 = widgets::image_to_local(pre_rot.max, pre_rot, img3);
    let (bx, by) = (ox + br3[0] - 2.0, oy + br3[1] - 2.0);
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
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert!(
        out3.w < 200 && out3.h < 320,
        "rotated cropped output shrank below 200×320: {out3:?}"
    );
}

#[test]
fn dragging_straighten_updates_the_geometry_rotate_slider() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    past_stage_motion(&mut rt);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    let rotate = [Seg::Key("geometry".into()), Seg::Key("rotate".into())];
    let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];

    // Crop & Rotate is the first tab: its Straighten slider shows, Geometry's sliders don't.
    assert!(rt.find(&param_key(id, &rotate)).is_none());
    // The aspect picker sits above Straighten: scroll the panel until the slider shows.
    let panel = element_rect(&rt, "panel");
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

    // The Geometry tab's sliders show the real state (scroll back up to the tabs first).
    rt.wheel_xy(px, py, 0.0, 2000.0);
    rt.frame(1.0);
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    rt.frame(0.0);
    assert!(rt.find(&param_key(id, &straighten)).is_none());
    assert!(rt.find(&param_key(id, &rotate)).is_some(), "Rotate slider");
    settle(&mut rt, "left the crop view", idle);
    let constrain = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    assert_eq!(
        current_value(&rt.state, id, &constrain).cloned(),
        Some(ParamValue::Bool(false)),
        "leaving with the tilt's white corners in the box turns Constrain off"
    );
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for want in [
        unit_text(angle, Unit::Degrees),
        unit_text(zoom, Unit::Percent),
    ] {
        assert!(
            texts.contains(&want),
            "Geometry tab shows {want}: {texts:?}"
        );
    }
}

#[test]
fn the_crop_box_maps_onto_the_uncropped_preview() {
    let mut rt = opened(); // 320×200 photo
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    rt.update(|s, _| {
        let path = |k: &str| [Seg::Key("crop".into()), Seg::Key(k.into())];
        set_param(s, id, &path("straighten"), 10.0, Quality::Final);
        set_param_value(s, id, &path("aspect"), ParamValue::Enum(1), Quality::Final);
        set_param_value(s, id, &path("rect"), ParamValue::Rect(crop), Quality::Final);
    });
    settle(&mut rt, "cropped", idle);
    rt.frame(0.0);
    settle(&mut rt, "crop view render", idle);
    let eng = rt.state.engine.clone().unwrap();
    let cropped = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(
        (cropped.w, cropped.h),
        (160, 128),
        "the edit itself is cropped"
    );

    // Crop & Rotate open: the preview is the straightened photo without the crop.
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert_eq!(rt.state.frame_px, (320, 200));
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());

    // The top-left handle sits where the crop's corner is on that preview: grabbing it there
    // and dragging moves exactly that corner. Mid-drag a preview of another shape lands; the
    // drag keeps mapping through the image rect it started with.
    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl[0], oy + tl[1]);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 10.0, hy + 6.0);
    rt.update(|s, _| s.frame_px = (200, 320));
    rt.pointer_move(hx + 20.0, hy + 12.0);
    rt.pointer_up(hx + 20.0, hy + 12.0);
    settle(&mut rt, "corner drag", idle);
    let Some(ParamValue::Rect(r)) = current_value(
        &rt.state,
        id,
        &[Seg::Key("crop".into()), Seg::Key("rect".into())],
    )
    .cloned() else {
        panic!("crop rect");
    };
    let want = Pt::new(
        crop.min.x + 20.0 / img[2] * frame.width(),
        crop.min.y + 12.0 / img[3] * frame.height(),
    );
    assert!(
        (r.min.x - want.x).abs() < 1e-3 && (r.min.y - want.y).abs() < 1e-3,
        "the grabbed corner followed the pointer: {r:?} vs {want:?}"
    );
    assert_eq!(r.max, crop.max, "the opposite corner stayed");

    // The Geometry tab shows the cropped result again.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    rt.frame(0.0);
    settle(&mut rt, "geometry tab render", idle);
    assert_eq!(crop_view(&rt.state), None);
    assert!(rt.state.frame_px.0 < 320, "{:?}", rt.state.frame_px);
}

#[test]
fn edits_and_zoom_show_no_status_bar_or_spurious_toasts() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    assert!(rt.find("status").is_none(), "status bar removed");
    assert!(rt.state.toast.is_none());

    let check_clean = |rt: &Runtime<State>, ctx: &str| {
        assert!(
            rt.find("status").is_none(),
            "{ctx}: status bar must stay absent"
        );
        assert!(
            rt.state.toast.is_none(),
            "{ctx}: unexpected toast {:?}",
            rt.state.toast
        );
    };

    // Edits (interactive + final) never raise a toast or status line.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    check_clean(&rt, "immediately after add_tool");
    settle_checking(&mut rt, "exposure added", idle, |rt, i| {
        check_clean(rt, &format!("add_tool frame {i}"));
    });
    let id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            0.8,
            Quality::Interactive,
        );
    });
    check_clean(&rt, "interactive edit requested");
    settle_checking(
        &mut rt,
        "interactive edit",
        is_drag_frame,
        |rt, i| check_clean(rt, &format!("interactive frame {i}")),
    );
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.1,
            Quality::Final,
        );
    });
    check_clean(&rt, "final edit requested");
    settle_checking(&mut rt, "final edit", idle, |rt, i| {
        check_clean(rt, &format!("final frame {i}"));
    });

    // Zoom (pinch, pan, double-tap, reset) never shows a status bar or toast.
    let (px, py) = rt.find("preview").expect("preview");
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

    tap(&mut rt, "reset-zoom");
    check_clean(&rt, "after reset-zoom");
    settle_checking(&mut rt, "reset-zoom final", idle, |rt, i| {
        check_clean(rt, &format!("reset-zoom frame {i}"));
    });
}

#[test]
fn press_and_hold_while_zoomed_shows_same_roi_with_only_geometry_enabled() {
    let mut rt = big_opened();
    // Add geometry (rotate 90°) + exposure (+3 EV), then close panel and zoom in.
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let geom_id = s.selected.unwrap();
        set_param_value(
            s,
            geom_id,
            &[Seg::Key("crop".into()), Seg::Key("rotate90".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        add_tool(s, &ToolId::new("builtin.tone"));
        let exp_id = s.selected.unwrap();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            3.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "geometry + exposure", idle);
    close_panel(&mut rt);
    settle(&mut rt, "panel closed", idle);

    // Verify `original_zoomed_record` keeps geometry enabled and disables exposure.
    let eng = rt.state.engine.clone().unwrap();
    let zrec = original_zoomed_record(&eng, rt.state.rec.as_ref().unwrap());
    for entry in &zrec.stack {
        if let StackEntry::Tool(i) = entry {
            let is_geom = eng
                .registry()
                .tool(&i.tool)
                .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)));
            assert_eq!(i.enabled, is_geom, "tool {} enabled={}", i.tool, i.enabled);
        }
    }

    // Double-tap to zoom in to 100%.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "zoomed tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let rec_before = rt.state.rec.clone();
    let gen_before = rt.state.generation.load(Ordering::SeqCst);
    let edited_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!edited_slots.is_empty());
    let edited_tile_bytes: Vec<Vec<u8>> = edited_slots
        .iter()
        .map(|slot| {
            rt.state
                .tile_cache
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap()
        })
        .collect();

    // Press and hold while zoomed.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "zoomed hold warmup");
    }
    assert!(rt.state.holding_original);
    assert!(rt.find("original-badge").is_some());
    assert!(rt.state.toast.is_none());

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
        let orig_tile = rt.state.tile_cache.get(slot).unwrap();
        assert_eq!(
            orig_tile.frame_px, rt.state.frame_px,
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

    // Release: restores edited tiles immediately with NO new render.
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert!(
        !rt.state
            .tile_cache
            .iter()
            .any(|(slot, _)| slot.ns == tiles::TileNamespace::Original),
        "original zoomed tiles cleared on release"
    );
    assert!(rt.find("original-badge").is_none());
    assert_photo_visible_this_frame(&rt, "immediately after zoomed hold release");
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "release must not trigger a new render"
    );
    assert!(!rt.state.rendered.is_pending());
    assert!(!rt.state.tile_worker.is_busy());
    for (i, slot) in edited_slots.iter().enumerate() {
        assert_eq!(
            rt.state
                .tile_cache
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap(),
            edited_tile_bytes[i]
        );
    }
    assert_eq!(rt.state.rec, rec_before);
}

#[test]
fn press_and_hold_on_crop_handle_is_a_drag_not_a_hold() {
    let mut rt = opened(); // 320×200 photo
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("aspect".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        set_param_value(s, id, &rect_path, ParamValue::Rect(crop), Quality::Final);
    });
    settle(&mut rt, "crop set", idle);
    rt.frame(1.0 / 60.0);

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl[0], oy + tl[1]);

    // Press right on the top-left crop handle, wait > 350ms, then drag it.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.holding_original,
            "holding a crop handle must never trigger show-original"
        );
    }
    assert!(rt.find("original-badge").is_none());
    rt.pointer_move(hx + 20.0, hy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    rt.pointer_up(hx + 20.0, hy + 10.0);
    settle(&mut rt, "crop handle drag", idle);
    let Some(ParamValue::Rect(after)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect");
    };
    assert!(
        after.min.x > crop.min.x + 0.01 && after.min.y > crop.min.y + 0.01,
        "handle drag moved the crop corner: {crop:?} -> {after:?}"
    );

    // Holding away from all handles does nothing in the crop view.
    settle(&mut rt, "reframed", idle);
    let (pcx, pcy) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.pointer_down(pcx, pcy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "hold on crop background");
    }
    assert!(
        !rt.state.holding_original,
        "a hold in the crop view does nothing"
    );
    assert!(rt.find("original-badge").is_none());
    rt.pointer_up(pcx, pcy);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
}

#[test]
fn zoom_clamps_at_3200_percent_and_pill_shows_real_percentage() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];

    // 1. Zooming to 1600% displays "1600% · Fit" on the reset pill.
    rt.update(|s, _| {
        let z1600 = s.zoom.one_to_one_zoom(frame_px) * 16.0;
        s.zoom.zoom_at(z1600, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom.display_percent(frame_px), 1600);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("1600% · Fit")),
        "reset pill must show real 1600% zoom"
    );

    // 2. Repeated two-finger pinch-in gestures and extreme zoom_at clamp strictly at 3200%.
    let (px, py) = rt.find("preview").expect("preview");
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
        s.zoom.zoom_at(1e6, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "3200% tiles", idle);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom.display_percent(frame_px),
        3200,
        "zoom must clamp at 3200%"
    );
    assert!(
        (rt.state.zoom.pixel_scale(frame_px) - 32.0).abs() < 1e-3,
        "pixel_scale clamped at 32.0 (got {})",
        rt.state.zoom.pixel_scale(frame_px)
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("3200% · Fit")),
        "reset pill must show 3200% · Fit"
    );

    // 3. Pan clamping stays valid even at the extreme corners of 3200% zoom.
    for [dx, dy] in [[1e7, 1e7], [-1e7, -1e7], [1e7, -1e7], [-1e7, 1e7]] {
        rt.update(|s, _| s.zoom.pan_by(dx, dy, aspect));
        let max = max_pan(&rt.state);
        assert!(
            rt.state.zoom.pan[0].abs() <= max[0] + 1e-2
                && rt.state.zoom.pan[1].abs() <= max[1] + 1e-2,
            "pan clamped at 3200%: {:?} within {max:?}",
            rt.state.zoom.pan
        );
        let uv = rt.state.zoom.visible_uv(aspect);
        assert!(
            uv[0] >= 0.0
                && uv[1] >= 0.0
                && uv[2] <= 1.0
                && uv[3] <= 1.0
                && uv[2] >= uv[0]
                && uv[3] >= uv[1],
            "visible_uv stays valid at 3200% corner: {uv:?}"
        );
    }

    // 4. Reset pill returns to fit cleanly, and double-tap still toggles fit <-> 100%.
    tap(&mut rt, "reset-zoom");
    settle(&mut rt, "reset from 3200%", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert_photo_visible_this_frame(&rt, "after reset from 3200%");

    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert_eq!(
        rt.state.zoom.display_percent(frame_px),
        100,
        "double-tap from fit still targets 100%"
    );
}

#[test]
fn above_100_percent_renders_nothing_new_and_uses_nearest_sampling() {

    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];
    let pyramid = tiles::Pyramid::new(frame_px);

    // Helper: the nearest flag of every photo tile slot inside the preview.
    let tile_nearest_flags = |rt: &Runtime<State>| -> Vec<bool> {
        let els = rt.elements();
        let preview_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some("preview") && !e.exiting)
            .expect("preview element");
        let s = rt.window_scale();
        let pr = preview_el.rect.map(|v| v * s);
        let fit_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some("preview-fit") && !e.exiting)
            .expect("preview-fit element");
        let fr = fit_el.rect.map(|v| v * s);
        let shown = crate::gpu_image::shown_images(&rt.state);
        rt.effect_slots()
            .filter(|slot| {
                if !shown.contains_key(&slot.mark) {
                    return false;
                }
                let r = slot.rect;
                // Exclude small UI icons and the full `preview-fit` base rect.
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
            // `GpuImage::paint`'s nearest flag.
            .map(|slot| slot.data[0] > 0.5)
            .collect()
    };

    // 1. Below 100% (downscaled level 0): tiles use Linear sampling.
    rt.update(|s, _| {
        s.zoom.zoom_at(1.2, centre, aspect, frame_px);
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

    // 2. Zoom to 100% and settle (renders 1:1 visible tiles + 1-tile margin ring).
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(frame_px);
        s.zoom.zoom_at(z100, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let jobs_at_100 = rt.state.tile_worker.jobs_submitted();
    assert!(jobs_at_100 > 0);
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level)
    );

    // 3. Zoom further past 100% -> 400% -> 1600% -> 3200%: ZERO new tile renders, and
    //    every displayed tile uses Nearest sampling!
    for mult in [4.0f32, 16.0, 32.0] {
        rt.update(|s, _| {
            let z = s.zoom.one_to_one_zoom(frame_px) * mult;
            s.zoom.zoom_at(z, centre, aspect, frame_px);
            s.render(Quality::Interactive);
            s.render(Quality::Final);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.tile_worker.jobs_submitted(),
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

    // 4. Pan far across the image at 1600% into uncached regions: only 1:1 tiles are requested,
    //    never any level past `pyramid.max_level`.
    rt.update(|s, _| {
        let z1600 = s.zoom.one_to_one_zoom(frame_px) * 16.0;
        s.zoom.zoom_at(z1600, centre, aspect, frame_px);
        s.zoom.pan_by(1e6, 1e6, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "1600% far corner pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level),
        "tile requests must never exceed level 1:1"
    );

    // 5. Press-and-hold Original at 1600% uses 1:1 original tiles and restores edited on release.
    let (px, py) = rt.find("preview").expect("preview");
    let jobs_before_hold = rt.state.tile_worker.jobs_submitted();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.holding_original);
    settle(&mut rt, "1600% original hold", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original)
    });
    assert!(rt.state.tile_worker.jobs_submitted() > jobs_before_hold);
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level),
        "original tiles at 1600% stay at level 1:1"
    );
    let jobs_after_hold = rt.state.tile_worker.jobs_submitted();
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs_after_hold,
        "releasing hold at 1600% swaps straight back with zero new renders"
    );
}

/// Zoomed far in, the photo shows its magnified pixels and nothing over them: no pixel grid
/// (no 1-physical-px lines over the photo) at 600 %, 1600 % or 3200 %.
#[test]
fn high_zoom_draws_no_pixel_grid() {
    use rune::render::KIND_RECT;

    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];
    for mult in [6.0f32, 16.0, 32.0] {
        rt.update(|s, _| {
            let z = s.zoom.one_to_one_zoom(frame_px) * mult;
            s.zoom.zoom_at(z, centre, aspect, frame_px);
            s.render(Quality::Final);
        });
        settle(&mut rt, "zoom settle", idle);
        rt.frame(1.0 / 60.0);
        let ws = rt.window_scale();
        let pr = element_rect(&rt, "preview").map(|v| v * ws);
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
        assert_eq!(lines, 0, "no grid lines over the photo at {}%", mult * 100.0);
    }
}

#[test]
fn on_canvas_handles_hit_test_and_drag_accurately_at_1600_percent() {
    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let eng = rt.state.engine.clone().unwrap();
    let frame = eng
        .tool_ctx(rt.state.rec.as_ref().unwrap(), id)
        .unwrap()
        .frame;
    rt.frame(0.0);

    // The crop view frames its box: a box 1/16 of the fit's 1:1 width (and wider than tall,
    // so its width sets the zoom) is framed at 1600 %.
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let z1600 = rt.state.zoom.one_to_one_zoom(frame_px) * 16.0;
    let fit = rt.state.zoom.fit_rect(stage[0], stage[1], aspect);
    let inset = (stage[0] - fit[2]) * 0.5;
    let w = (stage[0] - 2.0 * inset) / (fit[2] * z1600) * frame.width();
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
            &[Seg::Key("crop".into()), Seg::Key("aspect".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(start_rect),
            Quality::Final,
        );
    });
    settle(&mut rt, "1600% crop view", idle);
    rt.frame(0.0);
    let pct = rt.state.zoom.display_percent(rt.state.frame_px);
    assert!((1590..=1610).contains(&pct), "framed at {pct}%");

    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local[0], oy + handle_local[1]);

    // Grab the top-left handle and drag it inward by (+32, +16) pt: it maps through the
    // 1600 % view.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 32.0, hy + 16.0);
    rt.pointer_up(hx + 32.0, hy + 16.0);
    settle(&mut rt, "handle drag at 1600%", idle);

    let Some(ParamValue::Rect(moved)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 32.0 / img[2] * frame.width();
    let expected_y = start_rect.min.y + 16.0 / img[3] * frame.height();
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

    let mut rt = big_opened(); // 1800×900
    // Vignette in the stack, its panel closed: with a panel open a tap on the photo closes it
    // instead (`tap_closes_panel`).
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "vignette added", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);

    let (pcx, pcy) = rt.find("preview").expect("preview");
    let stage = rt.state.zoom.stage_size();
    let mut touch_id: u64 = 100;
    let mut touch_t: f64 = 1.0;

    // Varied intervals between 100 ms and 350 ms, varied positions & thumb drift between taps.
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
    // Realistic phone finger drift (12–34 pt) between tap 1 and tap 2 — far larger than 4 pt!
    let drifts: &[(f32, f32)] = &[
        (14.0, -10.0),
        (-22.0, 16.0),
        (28.0, 12.0),
        (-18.0, -24.0),
        (30.0, -15.0),
    ];

    let mut expect_zoomed = false;
    assert!(!rt.state.zoom.is_zoomed());

    for round in 0..20usize {
        let interval = intervals_ms[round % intervals_ms.len()] as f64 / 1000.0;
        let (ox, oy) = offsets[round % offsets.len()];
        let (dx2, dy2) = drifts[round % drifts.len()];

        // Exercise transitions right before selected rounds:
        let x1 = (pcx + ox).clamp(pcx - stage[0] * 0.4, pcx + stage[0] * 0.4);
        // Both taps land on the 2:1 photo (taps off it neither zoom nor hide the controls),
        // which at fit is half the stage's width tall.
        let y1 = pcy + oy * 0.5;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        if round == 5 {
            // Round 5 starts zoomed: pan first, then double-tap MUST still return to fit.
            assert!(rt.state.zoom.is_zoomed());
            rt.pointer_down(pcx, pcy);
            rt.pointer_move(pcx + 45.0, pcy - 25.0);
            rt.pointer_up(pcx + 45.0, pcy - 25.0);
            rt.frame(1.0 / 60.0);
        }
        if round == 8 {
            // Round 8 starts at fit: pinch-out leaving tiny 0.5% residual (`zoom = 1.005 <= 1.01`).
            // Under the 1% rule, double-tap MUST zoom to 100% (not silently stay at fit!).
            let aspect = rt.state.preview_aspect();
            rt.update(|s, _| {
                s.zoom
                    .zoom_at(1.005, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px)
            });
            rt.frame(1.0 / 60.0);
        }
        if round == 11 {
            // Round 11 starts zoomed: two-finger pinch to intermediate zoom (1.35x, > 1% from fit).
            // Double-tap after pinch MUST return to fit cleanly.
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
            assert!(rt.state.zoom.zoom > 1.01);
        }

        // Pause cleanly between separate double-taps except on rounds 14-15 (back-to-back test!).
        if round != 15 {
            rt.frame(0.6);
        }

        let pan_before = rt.state.zoom.pan;

        // Alternate between touch double-taps (with slight finger jitter on tap 1) and pointer taps.
        if round % 2 == 0 {
            touch_id += 2;
            let (t1, t2) = (touch_id, touch_id + 1);
            rt.touch(t1, TouchPhase::Started, x1, y1, touch_t);
            // Tiny 4 pt finger roll during tap 1 (within 8 pt touch slop) must NOT start a pan!
            rt.touch(t1, TouchPhase::Moved, x1 + 3.0, y1 - 2.5, touch_t + 0.01);
            rt.touch(t1, TouchPhase::Ended, x1 + 3.0, y1 - 2.5, touch_t + 0.02);
            rt.frame(1.0 / 60.0);
            if expect_zoomed {
                assert_eq!(
                    rt.state.zoom.pan, pan_before,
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
        // Double-tap animates smoothly over ZOOM_ANIM_SECS (~220 ms); step through completion.
        for _ in 0..25 {
            if rt.state.zoom_anim.is_none() {
                break;
            }
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.state.zoom_anim.is_none(),
            "round {round}: zoom animation finished cleanly"
        );
        assert_eq!(
            rt.state.zoom.is_zoomed(),
            expect_zoomed,
            "round {round} (interval={}ms, drift=({dx2},{dy2})): expected zoomed={expect_zoomed}, got zoom={}",
            (interval * 1000.0) as u64,
            rt.state.zoom.zoom
        );
        assert!(
            !rt.state.holding_original,
            "round {round}: double-tap must never trigger press-and-hold Original"
        );
        assert!(
            rt.find("original-badge").is_none(),
            "round {round}: original-badge must not appear on double-tap"
        );
        if expect_zoomed {
            let expected_100 = rt.state.zoom.one_to_one_zoom(rt.state.frame_px);
            assert!(
                (rt.state.zoom.zoom - expected_100).abs() < 1e-3,
                "round {round}: double-tap from fit targets 100% ({expected_100}), got {}",
                rt.state.zoom.zoom
            );
        } else {
            assert!(
                (rt.state.zoom.zoom - 1.0).abs() < 1e-4,
                "round {round}: double-tap from zoomed returns cleanly to fit, got {}",
                rt.state.zoom.zoom
            );
        }
    }
}

#[test]
fn zoom_animation_double_tap_and_reset_pill_reach_exact_target_without_per_frame_renders() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let prev_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("preview"))
        .expect("preview")
        .rect;
    let px = prev_rect[0] + prev_rect[2] * 0.5;
    let py = prev_rect[1] + prev_rect[3] * 0.5;
    let anchor = [px + 35.0, py - 20.0];
    let anchor_local = [anchor[0] - prev_rect[0], anchor[1] - prev_rect[1]];
    let aspect = rt.state.preview_aspect();
    let expected_100 = rt.state.zoom.one_to_one_zoom(rt.state.frame_px);
    let (expected_z, expected_pan) =
        rt.state
            .zoom
            .compute_zoom_at(expected_100, anchor_local, aspect, rt.state.frame_px);

    // 1. Double-tap from fit -> 100%: animates smoothly over ~220 ms, requests tiles ONCE for
    //    the target view, and issues zero intermediate renders per animation frame.
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "double-tap starts smooth zoom animation"
    );
    let gen_after_start = rt.state.generation.load(Ordering::SeqCst);
    let jobs_after_start = rt.state.tile_worker.jobs_submitted();

    // Mid-animation (~80 ms in): zoom is strictly between 1.0 and target, with zero extra renders.
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_z = rt.state.zoom.zoom;
    assert!(
        mid_z > 1.05 && mid_z < expected_z - 0.05,
        "mid-animation zoom {mid_z} should be smoothly between 1.0 and {expected_z}"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_after_start,
        "no per-frame render requests during zoom-in animation"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs_after_start,
        "tiles scheduled once for target view, never per animation frame"
    );

    // Finish animation and settle sharp tiles.
    settle(&mut rt, "double-tap 100% anim + tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!((rt.state.zoom.zoom - expected_z).abs() < 1e-3);
    assert!((rt.state.zoom.pan[0] - expected_pan[0]).abs() < 1e-2);
    assert!((rt.state.zoom.pan[1] - expected_pan[1]).abs() < 1e-2);

    // 2. Double-tap back to fit animates smoothly to 1.0 and [0, 0].
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.zoom_anim.is_some(), "return to fit animates");
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_back = rt.state.zoom.zoom;
    assert!(
        mid_back > 1.05 && mid_back < expected_z - 0.05,
        "mid-return zoom {mid_back} should smoothly interpolate back to 1.0"
    );
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert_eq!(rt.state.zoom.pan, [0.0, 0.0]);

    // 3. Double-tap to 100% again, then tap reset-zoom pill -> animates back to fit the same way.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "re-zoomed to 100%", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let (rx, ry) = rt.find("reset-zoom").expect("reset-zoom pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "reset-zoom pill triggers smooth ease-out animation"
    );
    assert!(
        rt.find("reset-zoom").is_none(),
        "reset-zoom pill hides once animating back to fit"
    );
    settle(&mut rt, "reset-zoom anim done", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn zoom_animation_rebakes_when_the_preview_aspect_changes() {
    let mut rt = big_opened(); // 1800×900, aspect 2:1
    rt.frame(1.0);
    let pr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("preview"))
        .expect("preview")
        .rect;
    let anchor = [pr[0] + pr[2] * 0.5 + 120.0, pr[1] + pr[3] * 0.5 - 80.0];
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.zoom_anim.is_some(),
        "double-tap starts the animation"
    );
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    // Rotate the output frame mid-animation: the baked baseline must be re-clamped for the
    // new aspect, and the live transform must use it, or the photo jumps.
    rt.update(|s, _| {
        let (w, h) = s.frame_px;
        s.frame_px = (h, w);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom_anim.is_some(), "animation is still running");

    let stage = rt.state.zoom.stage_size();
    let aspect = rt.state.preview_aspect();
    let (bz, bp) = rt.state.zoom_baked.get();
    let baked = rt.state.zoom.with_zoom_pan(bz, bp);
    let br = baked.image_rect(stage[0], stage[1], aspect);
    let k = rt.state.zoom_live_scale.get();
    let off = rt.state.zoom_live_offset.get();
    let mapped = [
        stage[0] * 0.5 + (br[0] + br[2] * 0.5 - stage[0] * 0.5) * k + off[0],
        stage[1] * 0.5 + (br[1] + br[3] * 0.5 - stage[1] * 0.5) * k + off[1],
    ];
    let want = rt.state.zoom.clamped_pan(aspect);
    assert!(
        (mapped[0] - (stage[0] * 0.5 + want[0])).abs() < 0.05
            && (mapped[1] - (stage[1] * 0.5 + want[1])).abs() < 0.05,
        "live transform does not match the re-baked baseline: {mapped:?} vs {:?}",
        [stage[0] * 0.5 + want[0], stage[1] * 0.5 + want[1]]
    );
    settle(&mut rt, "aspect-change animation", idle);
}

/// A double-tap drag zooms about the tap point the whole way: the photo point under it
/// stays put, even once an edge of the photo would pass the stage's edge (the pan used to
/// clamp each step, so that edge stuck and the point drifted). The release eases the pan
/// back in bounds.
#[test]
fn double_tap_drag_zooms_about_the_tap_point() {
    let mut rt = big_opened(); // 1800×900: wide photo on a tall stage
    rt.frame(1.0 / 60.0);
    let stage = element_rect(&rt, "preview");
    let (px, py) = rt.find("preview").expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    let under = |rt: &Runtime<State>| {
        let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
        [
            (anchor[0] - stage[0] - img[0]) / img[2],
            (anchor[1] - stage[1] - img[1]) / img[3],
        ]
    };
    let at_fit = under(&rt);
    assert!(at_fit[1] > 0.0 && at_fit[1] < 0.45, "on the photo, above its centre: {at_fit:?}");
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    let mut fixed = None;
    for step in 1..=16 {
        rt.pointer_move(anchor[0], anchor[1] + step as f32 * 22.0);
        rt.frame(0.03);
        if rt.state.zoom.zoom > 1.01 {
            let p = under(&rt);
            let f = *fixed.get_or_insert(p);
            assert!(
                (p[0] - f[0]).abs() < 1e-3 && (p[1] - f[1]).abs() < 1e-3,
                "step {step} (zoom {}): the tap point moved {f:?} -> {p:?}",
                rt.state.zoom.zoom
            );
        }
    }
    let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
    assert!(img[3] > stage[3] * 1.2, "zoomed past the stage's height: {img:?}");
    assert!(img[1] > 0.0, "the photo's top edge left the stage's top: {img:?}");

    rt.pointer_up(anchor[0], anchor[1] + 16.0 * 22.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom_anim.is_some_and(|a| a.free), "the release eases back");
    assert!(rt.state.zoom.free_pan.get());
    // A press mid-ease stops it in bounds: a pan from there moves the photo at once.
    rt.frame(0.05);
    assert!(rt.state.zoom_anim.is_some(), "still easing");
    rt.pointer_down(px, py);
    rt.frame(0.0);
    assert!(
        !rt.state.zoom.free_pan.get(),
        "the press ends the free pan: armed {}, anim {:?}, dtd {:?}",
        rt.state.hold_armed,
        rt.state.zoom_anim,
        rt.state.double_tap_drag
    );
    let aspect = rt.state.preview_aspect();
    assert_eq!(
        rt.state.zoom.drag_start_pan,
        Some(rt.state.zoom.clamped_pan(aspect)),
        "zoom {}, anim {:?}",
        rt.state.zoom.zoom,
        rt.state.zoom_anim
    );
    rt.pointer_up(px, py);
    settle(&mut rt, "eased in bounds", idle);
    assert!(!rt.state.zoom.free_pan.get());
    let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
    assert!(img[1] <= 1e-3, "the top edge is back up: {img:?}");
    let aspect = rt.state.preview_aspect();
    let p = rt.state.zoom.pan;
    let c = rt.state.zoom.clamped_pan(aspect);
    assert!((p[0] - c[0]).abs() < 0.5 && (p[1] - c[1]).abs() < 0.5, "in bounds: {p:?} vs {c:?}");
}

#[test]
fn a_double_tap_zooms_about_the_tap_point_without_stopping_at_an_edge() {
    let mut rt = big_opened(); // 1800×900: wide photo on a tall stage
    rt.frame(1.0 / 60.0);
    let stage = element_rect(&rt, "preview");
    let (px, py) = rt.find("preview").expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    let under = |rt: &Runtime<State>| {
        let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
        [
            (anchor[0] - stage[0] - img[0]) / img[2],
            (anchor[1] - stage[1] - img[1]) / img[3],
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
    let anim = rt.state.zoom_anim.expect("the double tap animates");
    assert!(anim.free && anim.anchor.is_some(), "{anim:?}");
    // Through the animation the zoom only grows and the point under the tap drifts
    // steadily to where it ends, with no part held at an edge.
    let (mut last_zoom, mut last_drift) = (rt.state.zoom.zoom, 0.0f32);
    let mut path = Vec::new();
    while rt.state.zoom_anim.is_some() {
        rt.frame(1.0 / 60.0);
        path.push((rt.state.zoom.zoom, under(&rt)));
    }
    let end = under(&rt);
    let total = (end[0] - start[0]).hypot(end[1] - start[1]);
    for (z, p) in path {
        assert!(z >= last_zoom - 1e-4, "the zoom went back: {last_zoom} -> {z}");
        let drift = (p[0] - start[0]).hypot(p[1] - start[1]);
        assert!(drift + 1e-4 >= last_drift && drift <= total + 1e-3, "{drift} after {last_drift} of {total}");
        (last_zoom, last_drift) = (z, drift);
    }
    assert!(rt.state.zoom.is_zoomed() && !rt.state.zoom.free_pan.get());
    let aspect = rt.state.preview_aspect();
    let (p, c) = (rt.state.zoom.pan, rt.state.zoom.clamped_pan(aspect));
    assert!((p[0] - c[0]).abs() < 0.5 && (p[1] - c[1]).abs() < 0.5, "in bounds: {p:?} vs {c:?}");
}

#[test]
fn a_double_tap_drag_back_to_fit_centres_the_photo_only_after_the_release() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");
    let anchor = [px + 40.0, py - 50.0];
    // Zoomed in by a double tap first, so the drag starts off-centre.
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    settle(&mut rt, "zoomed in", |s| s.zoom_anim.is_none() && idle(s));
    assert!(rt.state.zoom.is_zoomed());
    // A second tap held, dragged up past fit.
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
    assert!(!rt.state.zoom.is_zoomed(), "zoom {}", rt.state.zoom.zoom);
    let fit = rt.state.zoom.fit_pan();
    let p = rt.state.zoom.pan;
    assert!(
        (p[0] - fit[0]).hypot(p[1] - fit[1]) > 5.0,
        "held off-centre while the finger is down: {p:?} vs {fit:?}"
    );
    rt.pointer_up(at[0], at[1] - 600.0);
    rt.frame(1.0 / 60.0);
    let anim = rt.state.zoom_anim.expect("the release eases it back");
    assert!(anim.free && anim.to_fit, "{anim:?}");
    settle(&mut rt, "centred", |s| s.zoom_anim.is_none() && idle(s));
    assert!(!rt.state.zoom.is_zoomed() && !rt.state.zoom.free_pan.get());
    assert_eq!(rt.state.zoom.pan, [0.0, 0.0]);
}

#[test]
fn double_tap_and_drag_zooms_continuously_and_does_not_conflict_with_other_gestures() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");
    let anchor = [px + 25.0, py - 15.0];

    // 1. Second tap held down + drag down -> zooms in continuously, never triggers Original hold,
    //    never triggers 1-finger pan, and defers tile scheduling until release.
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    let gen0 = rt.state.generation.load(Ordering::SeqCst);
    let jobs0 = rt.state.tile_worker.jobs_submitted();
    for step in 1..=10 {
        rt.pointer_move(anchor[0], anchor[1] + step as f32 * 22.0);
        rt.frame(0.05); // 500 ms total > HOLD_ORIGINAL_MS (300 ms)
        assert!(
            !rt.state.holding_original,
            "double-tap-drag must never activate Original hold"
        );
    }
    let zoomed_in = rt.state.zoom.zoom;
    assert!(
        zoomed_in > 2.2,
        "dragging down on second tap zoomed in continuously: {zoomed_in}"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen0,
        "zero mid-gesture renders during double-tap-drag"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs0,
        "zero mid-gesture tile jobs during double-tap-drag"
    );

    // Dragging back up zooms out continuously.
    rt.pointer_move(anchor[0], anchor[1] + 50.0);
    rt.frame(1.0 / 60.0);
    let zoomed_mid = rt.state.zoom.zoom;
    assert!(
        zoomed_mid < zoomed_in && zoomed_mid > 1.05,
        "dragging up zoomed back out smoothly: {zoomed_in} -> {zoomed_mid}"
    );

    // Release ends the gesture and immediately schedules sharp tiles once.
    rt.pointer_up(anchor[0], anchor[1] + 50.0);
    settle(&mut rt, "double-tap-drag sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "release scheduled sharp tiles"
    );
    assert!(
        (rt.state.zoom.zoom - zoomed_mid).abs() < 1e-3,
        "release keeps the exact final zoom level"
    );

    // 2. Does not conflict with plain double-tap: double-tap without drag returns cleanly to fit.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "plain double-tap back to fit", idle);
    assert!(!rt.state.zoom.is_zoomed());

    // 3. Does not conflict with on-canvas crop handle drags or double-tap handle reset.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry opened", idle);
    let gid = rt.state.selected.unwrap();
    let crop_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            gid,
            &crop_path,
            ParamValue::Rect(Rect::new(Pt::new(0.2, 0.2), Pt::new(0.8, 0.8))),
            Quality::Final,
        )
    });
    settle(&mut rt, "custom crop set", idle);
    let ov_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&format!("on-canvas-{}", gid.0)))
        .unwrap()
        .rect;
    let img = rt
        .state
        .zoom
        .image_rect(ov_rect[2], ov_rect[3], rt.state.preview_aspect());
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.as_ref().unwrap();
    let ctx = eng.tool_ctx(rec, gid).unwrap();
    let eff = match current_value(&rt.state, gid, &crop_path) {
        Some(ParamValue::Rect(r)) => *r,
        _ => unreachable!(),
    };
    let tl = widgets::image_to_local(eff.min, ctx.frame, img);
    let hx = ov_rect[0] + tl[0];
    let hy = ov_rect[1] + tl[1];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "handle double-tap", idle);
    assert!(
        rt.state.zoom_anim.is_none(),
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
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");

    // 1. Multi-step two-finger pinch from fit -> ~400%: ZERO engine/tile scheduling during move.
    let gen0 = rt.state.generation.load(Ordering::SeqCst);
    let jobs0 = rt.state.tile_worker.jobs_submitted();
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
        rt.state.generation.load(Ordering::SeqCst),
        gen0,
        "pinch move events must not trigger engine renders"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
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
    // Gesture end schedules sharp tiles immediately.
    rt.touch(2, TouchPhase::Ended, px + 150.0, py, t + 0.01);
    rt.touch(1, TouchPhase::Ended, px - 150.0, py, t + 0.012);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "pinch end immediately schedules sharp tiles"
    );
    settle(&mut rt, "sharp tiles after pinch", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // 2. Multi-step one-finger pan: ZERO engine/tile scheduling during move, immediate on release.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    // Record counters after pointer_down has been processed (which may speculatively queue Original).
    let gen_pan = rt.state.generation.load(Ordering::SeqCst);
    let jobs_pan = rt.state.tile_worker.jobs_submitted();
    let live_pan = rt.live_only_events();
    for i in 1..=15 {
        rt.pointer_move(px + i as f32 * 6.0, py + i as f32 * 3.0);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_pan,
        "pan move events must not trigger engine renders"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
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
fn unphased_ctrl_wheel_and_notched_wheel_zoom_end_and_schedule_sharp_tiles() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");
    let at = [px + 60.0, py + 40.0];

    // Ctrl+wheel arrives as unphased `Moved` ticks and never sends `Ended`.
    let jobs0 = rt.state.tile_worker.jobs_submitted();
    rt.magnify_event(MagnifyEvent::new(0.5).at(at[0], at[1]).wheel(true));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom.is_zoomed(), "ctrl+wheel zoomed in");
    assert!(
        !rt.state.zoom_gesture_active,
        "ctrl+wheel must not leave an open-ended zoom gesture"
    );
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "ctrl+wheel zoom schedules sharp tiles immediately"
    );
    settle(&mut rt, "sharp tiles after ctrl+wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // A notched wheel pan while zoomed is also unphased (no `Ended`).
    let gen1 = rt.state.generation.load(Ordering::SeqCst);
    let pan_before = rt.state.zoom.pan;
    rt.wheel_event(
        WheelEvent::new(240.0, 120.0)
            .at(at[0], at[1])
            .notch(true)
            .phase(GesturePhase::Moved),
    );
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.zoom_gesture_active,
        "notched wheel must not leave an open-ended zoom gesture"
    );
    assert_ne!(
        rt.state.zoom.pan, pan_before,
        "notched wheel panned the view"
    );
    assert!(
        rt.state.generation.load(Ordering::SeqCst) > gen1,
        "notched wheel pan reaches the tile scheduler"
    );
    settle(&mut rt, "sharp tiles after notched wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

#[test]
fn photo_stage_resize_animates_smoothly_without_per_frame_renders() {
    let mut rt = opened();
    rt.frame(0.5);
    let gen_before = rt.state.generation.load(Ordering::SeqCst);

    // Open Tone (0 -> PANEL_H panel): stage animates smoothly over ~220ms with zero renders.
    tap(&mut rt, "tool-builtin.tone");
    assert!(
        rt.state.stage_anim.is_some(),
        "opening panel starts stage resize animation"
    );
    let mut saw_live_transform = false;
    for step in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("open panel frame {step}"));
        if rt.state.stage_anim.is_some()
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
        rt.state.stage_anim.is_none(),
        "stage resize animation settled"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "opening a non-crop panel triggers zero per-frame preview re-renders"
    );
}

#[test]
fn a_touch_pan_over_the_sliders_scrolls_the_panel() {
    use rune::TouchPhase;
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    let id = rt.state.selected.unwrap();
    let exposure = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    settle(&mut rt, "tone", idle);
    rt.frame(0.5);
    let key = param_key(id, &exposure);
    let track = element_rect(&rt, &key);
    // From the overhang over the next name line and from the track zone.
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
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let prev_rect = element_rect(&rt, "preview");
    let cx = prev_rect[0] + prev_rect[2] * 0.5;
    let cy = prev_rect[1] + prev_rect[3] * 0.5;
    let shown = |rt: &Runtime<State>, key: &str| rt.find(key).is_some();
    let tap_photo = |rt: &mut Runtime<State>| {
        rt.frame(1.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
    };

    // 1. A tap waits out the double-tap window, then hides everything but the photo.
    tap_photo(&mut rt);
    assert!(rt.state.pending_chrome_toggle.is_some(), "tap is pending");
    assert!(!rt.state.chrome_hidden, "deferred until the window elapses");
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(rt.state.chrome_hidden, "the tap hid the controls");
    settle(&mut rt, "controls hidden", idle);
    for key in ["library", "tools", "tool-row", "undo"] {
        assert!(!shown(&rt, key), "`{key}` hidden");
    }
    assert!(!rt.state.zoom.is_zoomed(), "hiding never zooms");
    let hidden_stage = element_rect(&rt, "preview");
    assert!(
        hidden_stage[3] > prev_rect[3] + HEADER_H,
        "the photo takes the room: {hidden_stage:?} vs {prev_rect:?}"
    );

    // 2. Double-tap still zooms while hidden, and toggles nothing.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.05);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt, "double-tap zoom in", idle);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.chrome_hidden, "a double-tap is not a toggle");
    assert!(!shown(&rt, "reset-zoom"), "no zoom pill while hidden");

    // 3. One finger pans while hidden.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx - 40.0, cy);
    rt.pointer_up(cx - 40.0, cy);
    settle(&mut rt, "pan", idle);
    assert!(rt.state.chrome_hidden, "a pan is not a toggle");
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);
    assert!(pan[0] < -1.0, "panned left: {pan:?}");

    // 4. Another tap shows the controls again, keeping zoom and pan.
    tap_photo(&mut rt);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.chrome_hidden, "the tap showed the controls");
    settle(&mut rt, "controls shown", idle);
    for key in ["library", "tools", "undo"] {
        assert!(shown(&rt, key), "`{key}` shown");
    }
    assert_eq!(rt.state.zoom.zoom, zoom, "zoom kept");
    assert!(
        (rt.state.zoom.pan[0] - pan[0]).abs() < 1e-3,
        "horizontal pan kept: {:?} vs {pan:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn single_tap_does_not_hide_the_controls_while_canvas_tools_or_eyedropper_take_taps() {
    let zoom_in = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            let aspect = s.preview_aspect();
            let stage = s.zoom.stage_size();
            s.zoom
                .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        });
        rt.frame(1.0 / 60.0);
    };
    let preview_center = |rt: &Runtime<State>| {
        let r = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("preview"))
            .expect("preview")
            .rect;
        (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
    };

    // 1. Crop & Rotate (tool canvas with handles) open: a single tap does NOT hide anything
    //    (the view stays framed on the box: it has no free zoom).
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry open", idle);
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        !rt.state.chrome_hidden && (rt.state.zoom.zoom, rt.state.zoom.pan) == view,
        "single tap must not hide the controls while Crop & Rotate handles are active"
    );

    // 2. Armed eyedropper: single tap samples and does NOT hide anything.
    rt.update(|s, _| {
        s.selected = None;
        add_tool(s, &ToolId::new("builtin.white_balance"));
    });
    settle(&mut rt, "wb open", idle);
    // Leaving the crop view returned to fit; zoom in for this part.
    zoom_in(&mut rt);
    let wb_id = rt.state.selected.expect("wb selected");
    tap(&mut rt, &format!("eyedropper-{}-neutral", wb_id.0));
    rt.frame(1.0 / 60.0);
    assert!(eyedropper::any_armed(&rt.state), "eyedropper armed");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "single tap must not hide the controls while eyedropper is armed"
    );

    // 3. Brush mask screen active: single tap paints and does NOT hide anything.
    rt.update(|s, _| {
        eyedropper::disarm(s);
    });
    crate::masks::tests::add(&mut rt, "builtin.mask.brush");
    zoom_in(&mut rt);
    assert!(rt.state.masks.layer_selected(), "brush layer selected");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "single tap must not hide the controls while brush mask screen is active"
    );
}

/// The crop box's corner handles (and so its edges), with their touch areas, are fully
/// inside the photo stage:
/// the fit leaves room around the photo while a crop is edited.
#[test]
fn crop_handles_keep_half_their_touch_area_inside_the_photo_stage() {
    for size in [(390.0, 844.0), (1200.0, 800.0)] {
        let mut rt = opened_at(size);
        rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
        settle(&mut rt, "geometry added", idle);
        let id = rt.state.selected.expect("geometry selected");
        rt.frame(0.0);
        settle(&mut rt, "crop view", |s| {
            idle(s) && s.base_crop_view == Some(CropView::Crop(id))
        });
        rt.frame(0.0);
        assert!(rt.find(&format!("on-canvas-{}", id.0)).is_some());
        let stage = element_rect(&rt, "preview");
        let img = rt
            .state
            .zoom
            .image_rect(stage[2], stage[3], rt.state.preview_aspect());
        // At least half the touch area of each corner, not only the drawn handle.
        let r = FIT_MARGIN - 0.01;
        for [x, y] in [
            [img[0], img[1]],
            [img[0] + img[2], img[1]],
            [img[0], img[1] + img[3]],
            [img[0] + img[2], img[1] + img[3]],
        ] {
            assert!(
                x - r >= 0.0 && y - r >= 0.0 && x + r <= stage[2] && y + r <= stage[3],
                "{size:?}: handle at {x},{y} must be inside the stage {stage:?}"
            );
        }
        // The photo itself is drawn in that inset rect.
        let fit = element_rect(&rt, "preview-fit");
        assert!(
            (fit[0] - (stage[0] + img[0])).abs() < 0.5 && (fit[2] - img[2]).abs() < 0.5,
            "{size:?}: photo {fit:?} vs inset fit {img:?}"
        );
        // Outside the crop view the photo keeps the same margin.
        tap(&mut rt, &format!("tab-{}-geometry", id.0));
        rt.frame(0.0);
        let stage = element_rect(&rt, "preview");
        let img = rt
            .state
            .zoom
            .image_rect(stage[2], stage[3], rt.state.preview_aspect());
        assert!(
            (img[0] - FIT_MARGIN).abs() < 0.5 || (img[1] - FIT_MARGIN).abs() < 0.5,
            "{size:?}: the same margin outside the crop view: {img:?}"
        );
    }
}

/// The crop box as the crop view shows it (in the view's params, see
/// `State::crop_view_params`).
fn crop_rect_of(rt: &Runtime<State>, id: InstanceId) -> Rect {
    match crate::crop_frame::shown_value(
        &rt.state,
        id,
        &[Seg::Key("crop".into()), Seg::Key("rect".into())],
    ) {
        Some(ParamValue::Rect(r)) => r,
        v => panic!("crop rect: {v:?}"),
    }
}

/// The 320×200 test photo's frame in geometry units.
fn test_frame() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0))
}

/// The stage point at the centre of crop box `r` (frame units).
fn crop_centre_on_screen(origin: [f32; 2], img: [f32; 4], r: Rect) -> (f32, f32) {
    let c = widgets::image_to_local(r.center(), test_frame(), img);
    (origin[0] + c[0], origin[1] + c[1])
}

/// The view shows crop box `id` framed: it fills the stage less the fit inset.
fn assert_framed(rt: &Runtime<State>, id: InstanceId, what: &str) {
    let (z, pan) = crate::crop_frame::framed_for(&rt.state, id).expect("a crop box");
    let zoom = &rt.state.zoom;
    assert!(
        (zoom.zoom - z).abs() < 1e-3
            && (zoom.pan[0] - pan[0]).abs() < 0.5
            && (zoom.pan[1] - pan[1]).abs() < 0.5,
        "{what}: view {} {:?}, framed {z} {pan:?}",
        zoom.zoom,
        zoom.pan
    );
}

fn geometry_scale(rt: &Runtime<State>, id: InstanceId) -> f32 {
    current_scalar(
        &rt.state,
        id,
        &[Seg::Key("geometry".into()), Seg::Key("scale".into())],
    )
    .expect("geometry.scale")
}

/// Coming back to the crop view frames the box on the first frame, before the uncropped
/// photo has rendered: the cropped photo on screen already sits in the box, and the frame
/// around it stays the stage's background (not white) until the render lands.
#[test]
fn re_entering_the_crop_view_frames_the_box_at_once() {
    let mut rt = opened(); // 320×200
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "left the crop view", |s| idle(s) && s.base_crop_view.is_none());
    assert!(!rt.state.zoom.is_zoomed());
    rt.update(|s, _| crate::editor::select_instance(s, id));
    rt.frame(0.0);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
    assert_ne!(
        rt.state.base_crop_view,
        Some(CropView::Crop(id)),
        "the uncropped photo is still rendering"
    );
    assert_framed(&rt, id, "the first frame back");
    assert!(
        !crate::gpu_image::preview_fills(&rt.state),
        "no white around the cropped photo mid-switch"
    );
    settle(&mut rt, "uncropped photo", |s| idle(s) && s.base_crop_view == Some(CropView::Crop(id)));
    assert_framed(&rt, id, "once it lands");
}

/// In the crop view the box fills the stage, and a one-finger drag anywhere moves the crop:
/// the photo slides under the box with the finger (so the crop moves the other way) while
/// the box stays framed. The crop keeps its size, stops at the photo's edges, and each move
/// is one edit.
#[test]
fn a_one_finger_drag_in_the_crop_view_moves_the_crop() {
    let mut rt = opened(); // 320×200: frame 1 × 0.625
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom.is_zoomed(), "the box fills the stage");
    assert_framed(&rt, id, "on entry");
    let frame = test_frame();
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let undo = rt.state.history.len(history::Dir::Undo);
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
    let (dx, dy) = (
        30.0 / img[2] * frame.width(),
        10.0 / img[3] * frame.height(),
    );
    assert!(
        (r.min.x - (crop.min.x - dx)).abs() < 1e-3 && (r.min.y - (crop.min.y - dy)).abs() < 1e-3,
        "the photo followed the finger, the crop went the other way: {r:?}"
    );
    assert!((r.width() - crop.width()).abs() < 1e-4 && (r.height() - crop.height()).abs() < 1e-4);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo + 1,
        "one edit"
    );
    assert_framed(&rt, id, "after the move");

    // Anywhere: a press outside the box (below it, clear of the handles) moves it too, and
    // far enough it stops at the photo's edges.
    rt.frame(0.0);
    let stage = element_rect(&rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(stage[2], stage[3], rt.state.preview_aspect());
    let tl = widgets::image_to_local(r.min, frame, img);
    let br = widgets::image_to_local(r.max, frame, img);
    let below = (br[1] + stage[3]) * 0.5;
    assert!(
        below - br[1] > widgets::HIT_R * 2.0,
        "room below the box: {br:?} in {stage:?}"
    );
    let (x, y) = (stage[0] + tl[0] + (br[0] - tl[0]) * 0.25, stage[1] + below);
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

/// In the crop view a hold or a double-tap does nothing: no original, no zoom, no edit.
#[test]
fn hold_and_double_tap_in_the_crop_view_do_nothing() {
    // A stage narrower than the 320 px photo, so a double-tap zoom would be a real zoom.
    let mut rt = opened_at((260.0, 600.0));
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let undo = rt.state.history.len(history::Dir::Undo);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), view, "no zoom");

    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 1.0, y);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.holding_original, "a hold shows no original");
    }
    rt.pointer_up(x + 1.0, y);
    settle(&mut rt, "hold", idle);
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), view);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop did not move");
    assert_eq!(rt.state.history.len(history::Dir::Undo), undo, "no edit");
}

/// A pinch in the crop view resizes the crop about the point under the fingers (here the
/// box centre), keeping its aspect:
/// spreading the fingers zooms the photo in under the box (a tighter crop), pinching
/// zooms back out. The box stays framed.
#[test]
fn a_pinch_in_the_crop_view_resizes_the_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let view_before = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let (x, y) = rt.find("preview").expect("preview");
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
    assert!(rt.state.zoom.zoom > view_before.0, "the photo is larger");

    pinch(&mut rt, -0.2);
    let back = crop_rect_of(&rt, id);
    assert!(
        (back.width() - crop.width()).abs() < tol && (back.height() - crop.height()).abs() < tol,
        "pinching in grows the crop back: {r:?} -> {back:?}"
    );
    assert_framed(&rt, id, "after the second pinch");
}

/// An off-centre pinch in the crop view zooms toward the fingers: the photo point under them
/// keeps its place in the box, so it stays put on screen once the box is framed again.
#[test]
fn a_crop_view_pinch_zooms_about_the_fingers() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let stage = element_rect(&rt, "preview");
    let under = |rt: &Runtime<State>, x: f32, y: f32| {
        let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
        widgets::local_to_image(x - stage[0], y - stage[1], test_frame(), img)
    };
    // Up and left of the box centre, inside the box.
    let img = rt.state.zoom.image_rect(stage[2], stage[3], rt.state.preview_aspect());
    let at = widgets::image_to_local(Pt::new(0.35, 0.2), test_frame(), img);
    let (x, y) = (stage[0] + at[0], stage[1] + at[1]);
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
    assert!((r.width() - crop.width() / 1.5).abs() < tol, "tightened: {r:?}");
    assert_framed(&rt, id, "after the pinch");
    let g = under(&rt, x, y);
    assert!(
        (g.x - f.x).abs() < tol && (g.y - f.y).abs() < tol,
        "still under the fingers: {f:?} -> {g:?}"
    );
}

/// Pinching out with the crop already at the full frame changes nothing, so it writes no
/// edit and starts no render (each used to re-render the whole photo, on top of any tile
/// batch still running). Neither does a pinch that tightens the crop and then opens it
/// back to the full frame: the box ends where the edit has it.
#[test]
fn a_pinch_out_at_the_full_frame_writes_and_renders_nothing() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, test_frame());
    let (x, y) = rt.find("preview").expect("preview");
    // Whether a preview render was requested on any frame of the pinch.
    let pinch = |rt: &mut Runtime<State>, deltas: &[f32]| -> bool {
        let mut rendered = false;
        rt.frame(1.0);
        rt.magnify_event(MagnifyEvent::new(deltas[0]).at(x, y).phase(GesturePhase::Began));
        for d in &deltas[1..] {
            rt.frame(1.0 / 60.0);
            rendered |= rt.state.render_in_flight.is_some();
            rt.magnify_event(MagnifyEvent::new(*d).at(x, y).phase(GesturePhase::Moved));
        }
        rt.frame(1.0 / 60.0);
        rendered |= rt.state.render_in_flight.is_some();
        rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
        for _ in 0..3000 {
            rt.frame(1.0 / 60.0);
            rendered |= rt.state.render_in_flight.is_some();
            if idle(&rt.state) {
                break;
            }
        }
        rendered
    };
    let edits = |rt: &Runtime<State>| {
        (
            rt.state.edit_rev,
            crate::editor::history(&rt.state).done.len(),
        )
    };
    let before = edits(&rt);
    for _ in 0..3 {
        assert!(!pinch(&mut rt, &[-0.3, -0.3, -0.3]), "no render");
    }
    assert_eq!(edits(&rt), before, "nothing written");
    assert_eq!(crop_rect_of(&rt, id), test_frame());

    // In and back out: nothing to commit at the end.
    assert!(!pinch(&mut rt, &[0.3, 0.3, -0.9]), "no render");
    assert_eq!(edits(&rt), before, "nothing written");
    assert_eq!(crop_rect_of(&rt, id), test_frame());
}

/// Crop & Rotate ignores Constrain crop (it belongs to the Geometry tab). With a Geometry
/// tilt that Constrain zoomed in for, the crop view shows the photo at 100 % and the box
/// framing the edit's picture; a pinch keeps exactly what is inside its box when the
/// fingers lift (no zoom, no view jump), and a pinch out reaches the whole frame, white
/// corners included. Leaving the view keeps Constrain on while the box is covered, and
/// switches it off when the box holds white.
#[test]
fn the_crop_view_ignores_constrain_and_keeps_the_picture_in_its_box() {
    let mut rt = opened();
    let (id, _, _) = open_crop(&mut rt, test_frame());
    let path = |a: &str, b: &str| [Seg::Key(a.into()), Seg::Key(b.into())];
    // The Geometry tab's Rotate: a change Constrain fits.
    rt.update(|s, _| {
        set_param_value(s, id, &path("geometry", "rotate"), ParamValue::Float(10.0), Quality::Final);
    });
    settle(&mut rt, "tilted", idle);
    rt.frame(0.0);
    assert!(geometry_scale(&rt, id) > 100.5, "Constrain zoomed in for the tilt");
    // The output's corners, mapped to the photo, of the edit or of the box the view draws.
    let picture = |rt: &Runtime<State>, drawn: bool| {
        let s = &rt.state;
        let (eng, rec) = (s.engine.as_ref().unwrap(), s.rec.as_ref().unwrap());
        let ctx = eng.tool_ctx(rec, id).unwrap();
        let p = if drawn {
            s.drawn_instance(id).unwrap().params.clone()
        } else {
            s.find_instance(id).unwrap().params.clone()
        };
        let def = eng.registry().tool(&s.find_instance(id).unwrap().tool).unwrap();
        let out = def.callbacks.bounds.as_ref().unwrap()(&p, &ctx, ctx.frame);
        let (w, h) = (out.width(), out.height());
        [(0.0, 0.0), (w, 0.0), (w, h), (0.0, h)]
            .map(|(x, y)| def.callbacks.inverse.as_ref().unwrap()(&p, &ctx, Pt::new(x, y)))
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
        prism_tools::geometry_constrain(&rt.state.find_instance(id).unwrap().params)
    };
    let (x, y) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.magnify_event(MagnifyEvent::new(0.3).at(x, y).phase(GesturePhase::Began));
    rt.frame(1.0 / 60.0);
    let pinched = picture(&rt, true);
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
    settle(&mut rt, "released", idle);
    rt.frame(0.0);
    assert!(
        close(picture(&rt, false), pinched),
        "the release keeps the picture: {pinched:?} -> {:?}",
        picture(&rt, false)
    );
    assert!(
        (rt.state.zoom.zoom - view.0).abs() < 1e-3
            && (rt.state.zoom.pan[0] - view.1[0]).abs() < 0.5
            && (rt.state.zoom.pan[1] - view.1[1]).abs() < 0.5,
        "nor the view: {view:?} -> {:?}",
        (rt.state.zoom.zoom, rt.state.zoom.pan)
    );
    assert_eq!(geometry_scale(&rt, id), 100.0, "the edit is at 100 %, like the view");
    assert!(constrain(&rt));

    let geometry_tab = rt
        .state
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .params
        .iter()
        .position(|p| p.key == "geometry")
        .unwrap();
    let crop_tab = rt.state.tabs.get(&id).copied().unwrap_or(0);
    let switch_tab = |rt: &mut Runtime<State>, tab: usize| {
        rt.update(|s, _| {
            s.tabs.insert(id, tab);
        });
        settle(rt, "tab", idle);
    };
    // A covered box: Constrain stays on.
    switch_tab(&mut rt, geometry_tab);
    assert!(constrain(&rt), "the box is covered: Constrain stays on");
    switch_tab(&mut rt, crop_tab);
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));

    // Pinching far out reaches the whole frame, white corners included.
    rt.frame(1.0);
    rt.magnify_event(MagnifyEvent::new(-0.9).at(x, y).phase(GesturePhase::Began));
    rt.frame(1.0 / 60.0);
    rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
    settle(&mut rt, "pinched out", idle);
    let r = crop_rect_of(&rt, id);
    let f = test_frame();
    assert!(
        (r.width() - f.width()).abs() < 1e-3 && (r.height() - f.height()).abs() < 1e-3,
        "the box reaches the whole frame: {r:?}"
    );
    assert_eq!(geometry_scale(&rt, id), 100.0, "no zoom through Scale");
    assert!(constrain(&rt), "Constrain waits for the view to be left");
    switch_tab(&mut rt, geometry_tab);
    assert!(!constrain(&rt), "white in the box: leaving switches Constrain off");
}

/// The drawn size of element `key` (its width; handles are round).
fn drawn_w(rt: &Runtime<State>, key: &str) -> f32 {
    rt.presented(key)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .0[2]
}

/// On-photo handles and lines keep their size on screen while a pinch scales the photo
/// under them: the crop view's corner handles and outline, and Guided Upright's guide
/// endpoints and lines. A line layer is drawn at the scaled photo's size (so it follows the
/// photo) without being scaled itself (so its strokes keep their width).
#[test]
fn on_photo_handles_and_lines_keep_their_size_during_a_pinch() {
    let size = 2.0 * (widgets::PHOTO_HANDLE_R + 1.0);
    let check = |rt: &mut Runtime<State>, handle: &str, lines: &str, at: (f32, f32), what: &str| {
        let stage = drawn_w(rt, lines);
        assert!((drawn_w(rt, handle) - size).abs() < 0.5, "{what}: at rest");
        let photo = drawn_w(rt, "preview-fit");
        rt.frame(1.0);
        rt.magnify_event(MagnifyEvent::new(0.3).at(at.0, at.1).phase(GesturePhase::Began));
        rt.frame(1.0 / 60.0);
        rt.magnify_event(MagnifyEvent::new(0.2).at(at.0, at.1).phase(GesturePhase::Moved));
        rt.frame(1.0 / 60.0);
        let k = rt.state.zoom_live_scale.get();
        assert!(k > 1.2, "{what}: the photo scales live ({k})");
        assert!(
            drawn_w(rt, "preview-fit") > photo * 1.2,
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
        rt.magnify_event(MagnifyEvent::new(0.0).at(at.0, at.1).phase(GesturePhase::Ended));
        settle(rt, "pinch", idle);
        rt.frame(0.0);
        // The zoomed view may leave the handle off screen (a guide's then has none).
        if let Some((r, _)) = rt.presented(handle) {
            assert!((r[2] - size).abs() < 0.5, "{what}: after");
        }
    };

    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let at = rt.find("preview").expect("preview");
    check(
        &mut rt,
        &format!("handle-{}-0", id.0),
        &format!("on-canvas-lines-{}", id.0),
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
    let at = rt.find("preview").expect("preview");
    check(
        &mut rt,
        "guide-handle-0",
        &format!("guide-lines-{}", id.0),
        at,
        "guide endpoint",
    );
}

/// Zoomed in the crop view, the sharp (target-level) tiles render only once the user is
/// done: after a crop move ends plus a short pause, and not while a new touch holds the
/// view. Coarser tiles show in the meantime.
#[test]
fn the_crop_view_renders_sharp_tiles_once_the_user_is_done() {
    let mut rt = big_opened(); // 1800×900: frame 1 × 0.5
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, origin, img) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let aspect = rt.state.preview_aspect();
    let pyramid = tiles::Pyramid::new(rt.state.base_frame_px);
    assert!(
        pyramid.target_level(rt.state.zoom.displayed_width_px(aspect)) > 0,
        "zoomed past the coarsest tile level"
    );
    let (cx, cy) = crop_centre_on_screen(origin, img, crop);
    let wait = |rt: &mut Runtime<State>, secs: f64| {
        let mut t = 0.0;
        while t < secs {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(std::time::Duration::from_millis(10));
            t += 1.0 / 60.0;
        }
    };

    // A crop move: once it ends, only coarser tiles render until the view has settled.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.crop_settle, Some(f64::INFINITY), "held while touching");
    rt.pointer_up(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.crop_settle.is_some_and(f64::is_finite),
        "settling after the release"
    );
    wait(&mut rt, CROP_SETTLE_SECS * 0.6);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles before the pause ends"
    );

    // Touching again before then holds them back for as long as the finger stays down.
    let (cx, cy) = crop_centre_on_screen(origin, img, crop_rect_of(&rt, id));
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.crop_settle, Some(f64::INFINITY), "a touch holds again");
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

/// The coarse tiles shown while the crop view settles never set off the gesture-end
/// fallback render, which would cancel and restart the sharp batch.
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
    let log_from = rt.state.applied_tile_log.len();
    settle_checking(&mut rt, "settled", idle, |rt, step| {
        assert!(
            !rt.state.settle.is_pending(),
            "step {step}: the gesture-end fallback was requested"
        );
    });
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
    let log = &rt.state.applied_tile_log[log_from..];
    assert!(
        log.iter().any(|(_, _, _, coarse)| *coarse),
        "coarse tiles showed while settling: {log:?}"
    );
}

/// A panel control held still in the zoomed crop view (a Straighten drag paused, the finger
/// still down) keeps the sharp tiles back until it is released.
#[test]
fn a_held_crop_panel_control_holds_the_sharp_tiles() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, _, _) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let key = param_key(id, &[Seg::Key("crop".into()), Seg::Key("straighten".into())]);
    reveal_in_panel(&mut rt, &key);
    let (cx, cy) = rt.find(&key).expect("Straighten");
    rt.frame(1.0);
    rt.pointer_down(cx - 60.0, cy);
    rt.pointer_move(cx - 30.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx - 20.0, cy);
    rt.frame(1.0 / 60.0);
    assert!(history::gesture_live(&rt.state), "the Straighten drag is live");
    for _ in 0..((CROP_SETTLE_SECS * 3.0 * 60.0) as usize) {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(rt.state.crop_settle.is_some(), "still held while the finger is down");
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles while the control is held"
    );
    rt.pointer_up(cx - 20.0, cy);
    settle(&mut rt, "released", idle);
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
}

/// After a corner drag resizes the box, the view animates so the box fills the stage again.
#[test]
fn the_crop_view_reframes_the_box_after_a_resize() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom.zoom;
    let tl = widgets::image_to_local(crop.min, test_frame(), img);
    let (hx, hy) = (origin[0] + tl[0], origin[1] + tl[1]);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom.zoom, zoom_before,
        "the view holds still while the handle drags"
    );
    rt.pointer_up(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "the view animates to the resized box"
    );
    settle(&mut rt, "reframed", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() < crop.width() - 0.01, "the handle shrank the box");
    assert!(
        rt.state.zoom.zoom > zoom_before,
        "the smaller box fills the stage"
    );
    assert_framed(&rt, id, "after the resize");
}

/// With a Geometry tilt under Constrain crop, Scale stays put while the crop moves (no zoom
/// under the finger), and the release writes the box at 100 %, as the crop view shows it.
#[test]
fn a_crop_move_under_constrain_holds_scale_and_writes_the_box_at_100() {
    let mut rt = opened();
    let frame = test_frame();
    let h = frame.height();
    // A square near the top-left corner needs more zoom under the tilt than a centred one.
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.5 * h, m + 0.5 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| {
        let path = |a: &str, b: &str| [Seg::Key(a.into()), Seg::Key(b.into())];
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Quality::Final,
        );
        // The Geometry tab's Rotate: Constrain fits it for the box.
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Quality::Final,
        );
    });
    settle(&mut rt, "constrained", idle);
    rt.frame(0.0);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");
    let before = crop_rect_of(&rt, id);

    // Move the crop toward the centre (the finger goes up-left): Scale holds through the
    // drag.
    let (x, y) = rt.find("preview").expect("preview");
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
    assert_eq!(after, 100.0, "the release writes the box at 100 %, as the view shows it");
}

/// The screen position (window points) of frame point `pt` in the current view.
fn crop_point_on_screen(rt: &Runtime<State>, pt: Pt) -> [f32; 2] {
    let stage = element_rect(rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(stage[2], stage[3], rt.state.preview_aspect());
    let l = widgets::image_to_local(pt, test_frame(), img);
    [stage[0] + l[0], stage[1] + l[1]]
}

/// A real two-finger pinch that starts while one finger moves the crop keeps the move (the
/// second finger cancels the drag, whose draft the pinch takes over) and then resizes the
/// crop toward the fingers, all as one edit written when the pinch ends.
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
    assert!(!rt.state.rendered.is_pending(), "nor renders");
    rt.touch(1, TouchPhase::Moved, x + 30.0, y - 20.0, 0.08);
    rt.touch(2, TouchPhase::Moved, x + 30.0, y + 100.0, 0.10);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, x + 30.0, y + 100.0, 0.12);
    rt.touch(1, TouchPhase::Ended, x + 30.0, y - 20.0, 0.14);
    settle(&mut rt, "pinched", idle);
    assert_eq!(done(&rt), before + 1, "the move and the pinch are one edit");
    let r = crop_rect_of(&rt, id);
    // The pinch shrinks the moved box toward the fingers, so it stays inside it.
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

    // The same from a corner handle: the resize is kept, then the pinch.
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
    let (cx, cy) = rt.find("preview").expect("preview");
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

/// Near the photo's top edge a 3:2 box on a tall stage stays centred on screen: the view
/// pans as far as needed, so the photo slides under the box instead of the box moving.
#[test]
fn a_crop_moved_to_the_photo_edge_stays_centred() {
    let mut rt = opened(); // tall stage
    let crop = Rect::new(Pt::new(0.275, 0.16), Pt::new(0.725, 0.46));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let stage = element_rect(&rt, "preview");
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

/// The crop view shows no reset-zoom pill (it would cover the bottom-right handle), and a
/// press on that corner drags it.
#[test]
fn the_crop_view_has_no_reset_zoom_and_its_bottom_right_corner_drags() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom.is_zoomed());
    assert!(rt.find("reset-zoom").is_none(), "no reset-zoom pill");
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

/// Entering the crop view on a small crop frames it fully once the uncropped base lands
/// (the zoom limit comes from the uncropped frame, not the cropped one shown before).
#[test]
fn entering_the_crop_view_frames_a_small_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    settle(&mut rt, "geometry tab", |s| {
        idle(s) && s.base_crop_view == crop_view(s)
    });
    tap(&mut rt, &format!("tab-{}-crop", id.0));
    settle(&mut rt, "crop view again", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    assert_framed(&rt, id, "a small crop on entry");
    assert!(
        rt.state.zoom.zoom > 4.0,
        "zoomed to the box: {}",
        rt.state.zoom.zoom
    );
}

/// A double-tap on a crop handle does nothing in the crop view.
#[test]
fn double_tapping_a_crop_handle_does_nothing() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let undo = rt.state.history.len(history::Dir::Undo);
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop was not reset");
    assert_eq!(rt.state.history.len(history::Dir::Undo), undo, "no edit");
}

/// Growing the box with a corner handle zooms the view out live, so the dragged handle
/// stays on the stage; the release frames the box again.
#[test]
fn growing_the_crop_with_a_corner_keeps_the_handle_on_screen() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.25), Pt::new(0.6, 0.375));
    let (id, _, _) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom.zoom;
    let stage = element_rect(&rt, "preview");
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
        rt.state.zoom.zoom < zoom_before - 0.05,
        "the view zoomed out live: {zoom_before} -> {}",
        rt.state.zoom.zoom
    );
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "grown", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() > crop.width() + 0.01, "the box grew: {r:?}");
    assert_framed(&rt, id, "after growing");
}

/// A box that cannot move (it fills the frame) never starts a move or writes an edit.
#[test]
fn dragging_a_full_frame_crop_box_writes_nothing() {
    let mut rt = opened();
    let full = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (id, origin, img) = open_crop(&mut rt, full);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.history.len(history::Dir::Undo);
    let (x, y) = crop_centre_on_screen(origin, img, full);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
    assert!(rt.state.canvas_drag.is_none());

    // The same for an untouched crop (its stored rect is the full-frame default).
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.frame(0.0);
    settle(&mut rt, "crop view", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.history.len(history::Dir::Undo);
    let (x, y) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
}

/// Leaving the crop view shows the crop at once from the uncropped preview on screen,
/// before the cropped frame renders; the render then replaces it with matching pixels.
#[test]
fn committing_a_crop_shows_the_cropped_preview_at_once() {
    let mut rt = opened(); // 320×200 at full resolution
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert_eq!(rt.state.preview.size(), (320, 200), "crop view: uncropped");
    let geometry_tab = rt
        .state
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .params
        .iter()
        .position(|p| p.key == "geometry")
        .unwrap();
    rt.update(|s, _| {
        s.tabs.insert(id, geometry_tab);
        assert_eq!(crop_view(s), None);
        assert!(s.show_rough_crop(id), "the rough crop applies");
        assert_eq!(s.base_crop_view, None);
        assert_eq!(s.frame_px, (160, 128));
    });
    let (w, h, rough) = rt.state.preview.to_rgba().unwrap();
    assert_eq!((w, h), (160, 128), "the crop box's share of the preview");
    // Committing for real (the next poll) renders the cropped frame.
    rt.update(|s, _| s.shown_crop_view = Some(CropView::Crop(id)));
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "cropped render", idle);
    let (fw, fh, real) = rt.state.preview.to_rgba().unwrap();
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

    // A crop that is not the last frame change (here: not shown uncropped) is not guessed.
    rt.update(|s, _| assert!(!s.show_rough_crop(id)));
}

/// The stuck/stale crop zoom (`docs/research/crop-zoom-render-path.md` §4b). In the crop
/// view with Constrain and a tilt, a crop change renders a new fit base. A
/// preview-neutral edit dedups against that render while it is in flight, and a zoom-in
/// framing bumps the generation before it lands. Zooming back out must still show the
/// fit base for the current record, not the one from before the refit.
#[test]
fn zooming_out_after_a_dropped_fit_render_shows_the_current_crop_view() {
    let mut rt = opened();
    // A box near the corner needs Constrain to zoom in under the tilt.
    let h = test_frame().height();
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.5 * h, m + 0.5 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    let path = |a: &str, b: &str| [Seg::Key(a.into()), Seg::Key(b.into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Quality::Final,
        );
        // The Geometry tab's Rotate: Constrain fits it for the box.
        set_param_value(
            s,
            id,
            &path("geometry", "rotate"),
            ParamValue::Float(10.0),
            Quality::Final,
        );
    });
    settle(&mut rt, "tilt", idle);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");

    // Hold the GPU so the fit render for the new crop stays in flight.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    // The same box moved toward the centre: Constrain needs less zoom there.
    let smaller = Rect::new(Pt::new(0.2, 0.05), Pt::new(0.2 + 0.5 * h, 0.05 + 0.5 * h));
    // The release happens at fit (the box fills the stage), so the edit renders the fit.
    rt.update(|s, _| {
        s.clear_zoom();
        set_param_value(s, id, &path("crop", "rect"), ParamValue::Rect(smaller), Quality::Final);
    });
    assert_ne!(geometry_scale(&rt, id), scale, "the box is written at 100 %");
    assert!(rt.state.rendered.is_pending(), "the fit render is in flight");
    // The same box again changes nothing the preview shows: deduped against that render.
    rt.update(|s, _| {
        set_param_value(s, id, &path("crop", "rect"), ParamValue::Rect(smaller), Quality::Final);
    });
    // A zoom-in framing before the fit lands bumps the generation.
    rt.update(|s, _| {
        s.zoom.zoom = 3.0;
        s.sync_zoom_live();
        s.schedule_zoom_tiles(Quality::Final);
    });
    drop(held);
    settle(&mut rt, "zoomed", idle);
    rt.update(|s, _| s.reset_zoom());
    settle(&mut rt, "zoomed out", idle);
    let s = &rt.state;
    assert_eq!(s.fit_preview_rev, s.edit_rev, "the fit layer is current");
    assert_eq!(s.base_crop_view, Some(CropView::Crop(id)));
    assert!(
        s.base_rec == s.preview_record(),
        "the fit base shows the refit crop view"
    );
}

/// darktable-style crop: a crop gesture moves only the draft box and the view. The edit
/// (record, revision, undo) changes once, when the finger lifts.
#[test]
fn a_crop_gesture_edits_the_record_once_on_release() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let stored = |rt: &Runtime<State>| {
        rt.state.rec.as_ref().unwrap().find(id).unwrap().params.get_at("crop.rect").cloned()
    };
    let (rev, before) = (rt.state.edit_rev, stored(&rt));
    let done_before = crate::editor::history(&rt.state).done.len();
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        rt.pointer_move(x + 10.0 * step as f32, y);
        rt.frame(1.0 / 60.0);
    }
    let moving = crop_rect_of(&rt, id);
    assert!((moving.min.x - crop.min.x).abs() > 0.01, "the box moved: {moving:?}");
    assert!(rt.state.crop_draft.is_some(), "the gesture holds a draft box");
    assert_eq!(rt.state.edit_rev, rev, "nothing is edited while the finger is down");
    assert_eq!(stored(&rt), before, "the record keeps its crop while dragging");
    assert!(!rt.state.rendered.is_pending(), "nothing renders while dragging");
    rt.pointer_up(x + 40.0, y);
    settle(&mut rt, "released", idle);
    assert!(rt.state.crop_draft.is_none());
    assert!(rt.state.edit_rev > rev, "the release edits");
    assert_eq!(
        crate::editor::history(&rt.state).done.len(),
        done_before + 1,
        "as one undo step"
    );
    assert_eq!(stored(&rt), Some(ParamValue::Rect(crop_rect_of(&rt, id))));
}

/// A second finger that lands and lifts without moving cancels the crop drag but starts
/// no pinch: the drag's box is still committed, once, a moment later.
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
    settle(&mut rt, "committed", |s| idle(s) && s.crop_draft.is_none());
    assert_eq!(done(&rt), before + 1, "one edit");
    let stored = rt.state.rec.as_ref().unwrap().find(id).unwrap().params.get_at("crop.rect").cloned();
    assert_eq!(stored, Some(ParamValue::Rect(moved)), "the drag's box was kept");
}

/// Under Constrain, a corner drag leaves Scale (and so the photo under the box) as it is
/// while the finger is down; the release writes the box at 100 %, as the crop view shows it.
#[test]
fn a_constrained_corner_drag_refits_scale_only_on_release() {
    let mut rt = opened();
    let h = test_frame().height();
    // Near the top-left corner, so the tilt needs zoom to cover it.
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.4 * h, m + 0.4 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    let path = |a: &str, b: &str| [Seg::Key(a.into()), Seg::Key(b.into())];
    rt.update(|s, _| {
        set_param_value(s, id, &path("crop", "rect"), ParamValue::Rect(crop), Quality::Final);
        set_param_value(s, id, &path("geometry", "constrain"), ParamValue::Bool(true), Quality::Final);
        // The Geometry tab's Rotate: Constrain fits it (Crop & Rotate's changes never do).
        set_param_value(s, id, &path("geometry", "rotate"), ParamValue::Float(10.0), Quality::Final);
    });
    settle(&mut rt, "constrained", idle);
    rt.frame(0.0);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");
    let r = crop_rect_of(&rt, id);
    // Drag the top-left corner inward, off the photo's corner: the box needs less zoom.
    let [hx, hy] = crop_point_on_screen(&rt, r.min);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for step in 1..=5 {
        rt.pointer_move(hx + 10.0 * step as f32, hy + 6.0 * step as f32);
        rt.frame(1.0 / 60.0);
        assert_eq!(geometry_scale(&rt, id), scale, "Scale holds during the drag");
    }
    assert!(crop_rect_of(&rt, id).width() < r.width(), "the box shrank");
    rt.pointer_up(hx + 50.0, hy + 30.0);
    settle(&mut rt, "released", idle);
    let after = geometry_scale(&rt, id);
    assert_eq!(after, 100.0, "the release takes Scale to 100 % (was {scale})");
}

/// A crop view whose fit base was rendered for another view (its render was lost) heals
/// itself: `poll` renders the fit again, so the handles and framing come back without an
/// edit, and only once for the same revision and view.
#[test]
fn a_crop_view_with_a_lost_base_render_heals() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    // Lose the base: it now claims the cropped view, with nothing rendering.
    rt.update(|s, _| {
        s.base_crop_view = None;
        s.fit_heal_rev = None;
    });
    assert!(!rt.state.rendered.is_pending());
    let landed = rt.state.applied_fit_log.len();
    settle(&mut rt, "healed", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    assert!(rt.state.applied_fit_log.len() > landed, "poll re-rendered the fit");
    assert_eq!(
        rt.state.fit_heal_rev,
        Some((rt.state.edit_rev, Some(CropView::Crop(id))))
    );
}
