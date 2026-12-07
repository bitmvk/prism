//! Guided geometry: drawing, applying and leaving guides.

use super::*;

/// The params, Ctx, output frame and displayed image rect the guide overlay maps through
/// (the instance's own params: the guides are drawn over the cropped result).
fn guide_mapping(rt: &Runtime<State>, id: InstanceId) -> (Params, Ctx, Rect, [f32; 4]) {
    let eng = rt.state.engine.as_ref().unwrap();
    let rec = rt.state.rec.as_ref().unwrap();
    let inst = rec.find(id).unwrap();
    let def = eng.registry().tool(&inst.tool).unwrap();
    let ctx = eng.tool_ctx(rec, id).unwrap();
    let params = inst.params.clone();
    let crop = def.callbacks.bounds.as_ref().unwrap()(&params, &ctx, ctx.frame);
    let out_frame = Rect::from_size(crop.width(), crop.height());
    let preview = element_rect(rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(preview[2], preview[3], rt.state.preview_aspect());
    (params, ctx, out_frame, img)
}

/// The centre of handle element `key` on screen.
fn handle_centre(rt: &Runtime<State>, key: &str) -> [f32; 2] {
    let r = element_rect(rt, key);
    [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
}

/// Guide 0's screen endpoints, mapped through the current transform like the overlay.
fn first_guide_segment(rt: &Runtime<State>, id: InstanceId) -> ([f32; 2], [f32; 2]) {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let eng = rt.state.engine.as_ref().unwrap();
    let inst = rt.state.find_instance(id).unwrap();
    let def = eng.registry().tool(&inst.tool).unwrap();
    let forward = def.callbacks.forward.as_ref().unwrap();
    let segments = guide_screen_segments(
        &instance_guides(inst),
        &params,
        &ctx,
        out_frame,
        img,
        forward,
    );
    let (a, b) = segments[0].expect("guide 0 is shown");
    let preview = element_rect(rt, "preview");
    (
        [preview[0] + a[0], preview[1] + a[1]],
        [preview[0] + b[0], preview[1] + b[1]],
    )
}

/// The first guide whose middle lies well inside the photo on screen, as
/// [`first_guide_segment`] maps it.
fn guide_segment_on_photo(rt: &Runtime<State>, id: InstanceId) -> ([f32; 2], [f32; 2]) {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let eng = rt.state.engine.as_ref().unwrap();
    let inst = rt.state.find_instance(id).unwrap();
    let def = eng.registry().tool(&inst.tool).unwrap();
    let forward = def.callbacks.forward.as_ref().unwrap();
    let preview = element_rect(rt, "preview");
    let segments = guide_screen_segments(
        &instance_guides(inst),
        &params,
        &ctx,
        out_frame,
        img,
        forward,
    );
    let (a, b) = segments
        .into_iter()
        .flatten()
        .find(|(a, b)| {
            let m = [(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5];
            m[0] > img[0] + 8.0
                && m[0] < img[0] + img[2] - 8.0
                && m[1] > img[1] + 8.0
                && m[1] < img[1] + img[3] - 8.0
        })
        .expect("a guide on the photo");
    (
        [preview[0] + a[0], preview[1] + a[1]],
        [preview[0] + b[0], preview[1] + b[1]],
    )
}

#[test]
fn guided_upright_ui_arms_draws_four_deletes_and_clears() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    assert!(
        rt.find(&param_key(
            id,
            &[
                Seg::Key("geometry".into()),
                Seg::Key("guide_vertical".into())
            ]
        ))
        .is_none(),
        "the solved guide fields are hidden"
    );
    assert!(
        rt.find(&param_key(
            id,
            &[Seg::Key("geometry".into()), Seg::Key("vertical".into())]
        ))
        .is_some(),
        "the manual slider is shown"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(rt.state.guided_open, Some(id), "Guided panel open");
    assert!(
        rt.find(&format!("guide-canvas-{}", id.0)).is_some(),
        "the guide input layer mounts while armed"
    );

    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing guide {}", n + 1);
    }
    // The sliders read `current_scalar`: they show the manual values (0) while the hidden
    // solved offsets do the correction.
    for key in ["vertical", "horizontal", "rotate"] {
        let path = [Seg::Key("geometry".into()), Seg::Key(key.into())];
        assert_eq!(
            current_scalar(&rt.state, id, &path),
            Some(0.0),
            "{key} slider"
        );
    }
    assert!(
        rt.state.find_instance(id).is_some_and(|i| {
            ["guide_vertical", "guide_horizontal", "guide_rotate"]
                .iter()
                .any(|k| {
                    i.params
                        .get_at_as::<f32>(&format!("geometry.{k}"))
                        .is_some_and(|v| v != 0.0)
                })
        }),
        "the hidden solved offsets render the correction"
    );

    // A fifth drag pans instead of replacing a guide.
    draw_guide(&mut rt, id, 4);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX, "at most four guides");

    // Dragging an endpoint handle moves it under the pointer through the transform at Down,
    // not through a mid-drag re-solve. Constrain crop is on (its default).
    assert!(
        rt.state
            .find_instance(id)
            .and_then(|i| i.params.get_at_as::<bool>("geometry.constrain"))
            == Some(true),
        "Constrain crop is on"
    );
    settle(&mut rt, "guided panel", idle);
    let before = rt.state.find_instance(id).map(instance_guides).unwrap();
    let (params_before, ctx, out_frame, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, "preview");
    // The start's handle: where it is, or where its guide leaves the cropped view.
    let a = handle_centre(&rt, "guide-handle-0");
    let target = [a[0] + 16.0, a[1] + 10.0];
    let local = [target[0] - preview[0], target[1] - preview[1]];
    let out = screen_to_output(local[0], local[1], img, out_frame).unwrap();
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.clone().unwrap();
    let def = eng
        .registry()
        .tool(&rec.find(id).unwrap().tool)
        .unwrap()
        .clone();
    let expected = clamp_to_frame(
        def.callbacks.inverse.as_ref().unwrap()(&params_before, &ctx, out),
        ctx.frame,
    );
    rt.frame(1.0);
    rt.pointer_down(a[0], a[1]);
    rt.pointer_move(target[0], target[1]);
    rt.pointer_up(target[0], target[1]);
    rt.frame(1.0 / 60.0);
    press_done(&mut rt, id);
    let after = rt.state.find_instance(id).map(instance_guides).unwrap();
    assert_eq!(after.len(), GUIDE_MAX, "endpoint drag keeps the guide");
    // `guide-handle-0` is the first handle on screen: guide 0's start, or the next guide's
    // when the constrained crop leaves guide 0 out of view.
    let k = (0..GUIDE_MAX)
        .find(|&i| after[i] != before[i])
        .expect("the drag moved a guide");
    assert!(
        (after[k].start.x - expected.x).abs() < 1e-3
            && (after[k].start.y - expected.y).abs() < 1e-3,
        "endpoint {after:?} should end at {expected:?} under the pointer"
    );
    assert_eq!(after[k].end, before[k].end, "the other endpoint stays put");
    for i in (0..GUIDE_MAX).filter(|&i| i != k) {
        assert_eq!(after[i], before[i], "guide {i} stays put");
    }

    // A fresh solve of the same final guide list is the solution the drag produced.
    let solved_before = rt
        .state
        .find_instance(id)
        .unwrap()
        .params
        .get_at_as::<f32>("geometry.guide_rotate")
        .unwrap();
    rt.update(|s, _| write_guides(s, id, &after, Quality::Final));
    let solved_after = rt
        .state
        .find_instance(id)
        .unwrap()
        .params
        .get_at_as::<f32>("geometry.guide_rotate")
        .unwrap();
    // The solve runs at the current Scale, which Constrain refits after each solve, so a
    // second solve of the same list lands a few hundredths of a degree away; a mid-drag
    // solve would be far off.
    assert!(
        (solved_before - solved_after).abs() < 0.05,
        "drag solution {solved_before} vs fresh solve {solved_after}"
    );

    // Double-tapping a guide removes it, where it is once the panel and the photo are where
    // the state asks for.
    past_stage_motion(&mut rt);
    // The guides are drawn as shares of the stage, and the solve with Constrain on can leave
    // one at the photo's edge, part off the stage: press the middle of one well on the photo.
    let (a, b) = guide_segment_on_photo(&rt, id);
    let (mx, my) = ((a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5);
    rt.frame(1.0);
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.05);
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(1.0 / 60.0);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX - 1, "double-tap deletes");

    for n in (0..GUIDE_MAX - 1).rev() {
        tap(&mut rt, "guide-delete-0");
        rt.frame(0.0);
        assert_eq!(guide_count(&rt, id), n, "the list's delete removes a guide");
    }
    assert!(
        rt.state
            .find_instance(id)
            .is_some_and(|i| i.params.get_at_as::<f32>("geometry.guide_rotate") == Some(0.0)),
        "deleting every guide resets the solved offsets"
    );
}

#[test]
fn first_guide_zeroing_and_the_guide_are_one_undo_step() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("geometry".into()), Seg::Key("vertical".into())],
            20.0,
            Quality::Final,
        )
    });
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(20.0)
    );

    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(0.0),
        "the first guide takes over the manual correction"
    );

    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true),
        "Constrain crop stays as it was (on, its default): a guide never changes it"
    );

    // One undo restores the guide list and the manual correction.
    tap(&mut rt, "undo");
    settle(&mut rt, "undo first guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(20.0),
        "undo restores the manual correction zeroed by the first guide"
    );
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true),
        "and leaves Constrain crop as it was"
    );
}

#[test]
fn geometry_scale_reset_refits_in_the_same_edit() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        let rotate = [Seg::Key("geometry".into()), Seg::Key("rotate".into())];
        set_param(s, id, &rotate, 10.0, Quality::Final);
        let fit = current_scalar(
            s,
            id,
            &[Seg::Key("geometry".into()), Seg::Key("scale".into())],
        )
        .unwrap();
        assert!(fit > 100.0, "Rotate auto-fits: {fit}");
        let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];
        set_param(s, id, &scale, fit + 30.0, Quality::Final);
        // The double-tap reset path calls set_param with the Scale default.
        set_param(s, id, &scale, 100.0, Quality::Final);
        assert!(
            current_scalar(s, id, &scale).unwrap() > 100.0,
            "a Scale reset refits immediately"
        );
    });
}

#[test]
fn guided_upright_armed_blocks_the_tap_toggle() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
    });
    rt.frame(1.0 / 60.0);
    assert!(
        can_toggle_chrome(&rt.state),
        "the Geometry tab alone allows the tap toggle"
    );

    open_guided_panel(&mut rt, id);
    assert!(
        !can_toggle_chrome(&rt.state),
        "the tap toggle is suppressed while guide drawing is armed"
    );

    let preview = element_rect(&rt, "preview");
    let (cx, cy) = (preview[0] + preview[2] * 0.5, preview[1] + preview[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "a tap while armed must not hide the controls"
    );
    assert_eq!(guide_count(&rt, id), 0, "a tap leaves no guide behind");

    // With guides drawn but the Guided panel closed (Back), a tap off the guides toggles
    // the controls again.
    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    tap(&mut rt, &format!("guided-back-{}", id.0));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None);
    assert!(
        can_toggle_chrome(&rt.state),
        "existing guides alone do not block the tap toggle"
    );
}

#[test]
fn guided_upright_armed_still_pinches_with_two_fingers() {
    use rune::TouchPhase;
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    let (px, py) = rt.find("preview").expect("preview");

    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 80.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 80.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom.zoom > 1.8,
        "two fingers still pinch while guide drawing is armed: {}",
        rt.state.zoom.zoom
    );
    rt.touch(2, TouchPhase::Ended, px + 80.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 80.0, py, 0.05);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        guide_count(&rt, id),
        0,
        "a pinch must not leave a guide behind"
    );
    assert!(
        rt.state.guide_armed,
        "Add guide stays armed through a pinch"
    );
}

/// The hidden solved Guided Upright offsets (vertical, horizontal, rotate).
fn solved(rt: &Runtime<State>, id: InstanceId) -> [f32; 3] {
    let p = &rt.state.find_instance(id).unwrap().params;
    ["guide_vertical", "guide_horizontal", "guide_rotate"]
        .map(|k| p.get_at_as::<f32>(&format!("geometry.{k}")).unwrap())
}

fn solution_diff(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

#[test]
fn guided_panel_adds_selects_hides_and_deletes_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.frame(0.0);
    // The entry is a full-width row of the Geometry panel.
    let entry = element_rect(&rt, &format!("guides-open-{}", id.0));
    let panel = element_rect(&rt, &format!("panel-tool-{}", id.0));
    assert!(
        (entry[0] - panel[0]).abs() < 0.5 && (entry[2] - panel[2]).abs() < 0.5,
        "Guided row {entry:?} spans the panel {panel:?}"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(rt.state.guided_open, Some(id));
    assert!(rt.find(&format!("guided-back-{}", id.0)).is_some());
    assert!(
        rt.find(&format!("guides-open-{}", id.0)).is_none(),
        "the Guided panel replaces the Geometry controls"
    );
    let add = element_rect(&rt, &format!("guide-add-{}", id.0));
    assert!((add[2] - panel[2]).abs() < 0.5, "Add guide is full width");

    // Add guide arms drawing and adds nothing; a second press puts it away again.
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed, "Add guide arms drawing");
    assert!(
        guides_of(&rt, id).is_empty(),
        "no guide is dropped on the photo"
    );
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(!rt.state.guide_armed, "a second press disarms");
    // Unarmed, a drag on the photo draws nothing.
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.5, r[1] + r[3] * 0.2);
    rt.pointer_move(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.pointer_up(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.frame(1.0 / 60.0);
    assert!(guides_of(&rt, id).is_empty(), "drawing needs Add guide");

    // Armed, press-drag-release draws one selected guide and puts drawing away; Constrain
    // crop goes on with the first guide.
    draw_guide(&mut rt, id, 0);
    assert!(!rt.state.guide_armed, "drawing a guide disarms Add guide");
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(rt.state.guide_selected, Some(0));
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true)
    );
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.guide_flash_until, 0.0, "the flash ends");
    let alone = solved(&rt, id);

    // A second guide, tilted the other way, is selected; picking a row in the list selects
    // and flashes it.
    draw_guide_from(&mut rt, id, 0.8, 0.76);
    assert_eq!(guides_of(&rt, id).len(), 2);
    assert_eq!(rt.state.guide_selected, Some(1));
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.guide_selected, Some(0));
    assert!(rt.state.guide_flash_until > rt.state.clock);
    rt.frame(1.0);

    // Hiding the tilted guide leaves it out of the solve; showing it brings it back.
    let with_both = solved(&rt, id);
    assert!(
        solution_diff(with_both, alone) > 1e-3,
        "the tilted guide changes the solve: {alone:?} -> {with_both:?}"
    );
    tap(&mut rt, "guide-toggle-1");
    rt.frame(0.0);
    assert!(!guides_of(&rt, id)[1].enabled, "hidden");
    assert!(
        solution_diff(solved(&rt, id), alone) < 1e-4,
        "a hidden guide is not in the solve"
    );
    tap(&mut rt, "guide-toggle-1");
    rt.frame(0.0);
    assert!(guides_of(&rt, id)[1].enabled, "shown again");
    assert!(solution_diff(solved(&rt, id), with_both) < 1e-4);

    // Delete keeps the selection on the same guide.
    tap(&mut rt, "guide-name-1");
    tap(&mut rt, "guide-delete-0");
    rt.frame(0.0);
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(
        rt.state.guide_selected,
        Some(0),
        "the selection follows its guide"
    );

    // Back returns to the Geometry controls.
    tap(&mut rt, &format!("guided-back-{}", id.0));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None);
    assert!(rt.find(&format!("guides-open-{}", id.0)).is_some());
}

#[test]
fn guide_extensions_reach_the_image_edges() {
    let img = [10.0, 20.0, 100.0, 50.0];
    let ext = guide_extensions([60.0, 40.0], [60.0, 50.0], img);
    assert_eq!(
        ext,
        vec![([60.0, 20.0], [60.0, 40.0]), ([60.0, 50.0], [60.0, 70.0])]
    );
    // A diagonal through the rect: both ends on its border.
    let ext = guide_extensions([50.0, 40.0], [55.0, 45.0], img);
    assert_eq!(ext.len(), 2);
    assert_eq!(ext[0].0, [30.0, 20.0]);
    assert_eq!(ext[1].1, [80.0, 70.0]);
    // Off the image: nothing to draw.
    assert!(guide_extensions([0.0, 0.0], [5.0, 0.0], img).is_empty());
    // A segment outside the image whose line crosses it: the extension is the line's part
    // inside the image, not the gap between the segment and the image.
    assert_eq!(
        guide_extensions([0.0, 40.0], [5.0, 40.0], img),
        vec![([10.0, 40.0], [110.0, 40.0])]
    );
    assert_eq!(
        guide_extensions([60.0, 90.0], [60.0, 80.0], img),
        vec![([60.0, 70.0], [60.0, 20.0])]
    );
    assert_eq!(dashes([0.0, 0.0], [20.0, 0.0], 6.0, 5.0).len(), 2);
}

/// The guide selection and flash never outlive their guide list or the Guided panel: undo
/// of an added guide clears them, and Escape (Android Back) or closing the tool panel closes
/// it with its state.
#[test]
fn guided_selection_clears_on_undo_back_and_tab_change() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(rt.state.guide_selected, Some(0));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo add", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(rt.state.guide_selected, None, "undo cleared the selection");
    assert_eq!(rt.state.guide_flash_until, 0.0);

    // Escape (Android Back) first puts Add guide away, then returns to the Geometry
    // controls.
    draw_guide(&mut rt, id, 0);
    assert!(rt.state.guide_selected.is_some());
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.guide_armed, "Back disarmed Add guide");
    assert_eq!(
        rt.state.guided_open,
        Some(id),
        "and stayed in the Guided panel"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None, "Back left the Guided panel");
    assert_eq!(rt.state.guide_selected, None);
    assert_eq!(rt.state.guide_flash_until, 0.0);
    assert!(rt.find(&format!("guides-open-{}", id.0)).is_some());

    // Closing the whole tool panel clears it too.
    open_guided_panel(&mut rt, id);
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.guide_selected, Some(0));
    rt.update(|s, _| close_panels(s));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None, "closing left the Guided panel");
    assert_eq!(rt.state.guide_selected, None);
    assert_eq!(rt.state.guide_flash_until, 0.0);
}

/// With four guides after a redo while Add guide is on, the hint shows the count, not the
/// drawing prompt, and a drag draws nothing.
#[test]
fn add_guide_hint_at_four_guides_after_redo() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
    }
    assert!(!rt.state.guide_armed, "each guide puts Add guide away");
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX - 1);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    tap(&mut rt, "redo");
    settle(&mut rt, "redo", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX);
    let t = texts(&rt);
    assert!(
        t.iter().any(|t| t == &format!("{GUIDE_MAX}/{GUIDE_MAX}"))
            && !t.iter().any(|t| t == "Drag on the photo along an edge"),
        "{t:?}"
    );
}

/// The Guided panel ends with the Geometry tab's Constrain crop switch, the same setting:
/// on by default, switchable before any guide, and a guide never changes it. Guided Upright
/// honours it: on, Scale fits so no corners are empty; off, Scale is 100 %. The panel shows
/// the edit itself, cropped.
#[test]
fn guided_panel_constrain_crop_toggle() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert_eq!(crop_view(&rt.state), None, "the Guided panel shows the cropped edit");
    let path = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    let toggle = param_key(id, &path);
    let get = |rt: &Runtime<State>| {
        let p = &rt.state.find_instance(id).unwrap().params;
        (
            p.get_at_as::<bool>("geometry.constrain").unwrap_or(false),
            p.get_at_as::<f32>("geometry.scale").unwrap_or(100.0),
        )
    };
    // On by default, and switchable before the first guide.
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off before a guide", idle);
    assert!(!switch_on(&mut rt, &toggle) && guide_count(&rt, id) == 0);

    // A strongly tilted guide: correcting it leaves empty corners at 100 %, and the guide
    // leaves the switch off.
    draw_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "guide", idle);
    rt.frame(0.0);
    // Last in the panel, under the guide rows.
    let t = element_rect(&rt, &toggle);
    let last_row = element_rect(&rt, "guide-row-0");
    assert!(t[1] > last_row[1], "the switch {t:?} follows the guides {last_row:?}");
    let panel = element_rect(&rt, &format!("panel-guided-{}", id.0));
    assert!(
        (t[1] + t[3] - (panel[1] + panel[3])).abs() < 1.0,
        "the switch {t:?} ends the panel {panel:?}"
    );
    assert_eq!(get(&rt), (false, 100.0), "off: 100 %, empty corners allowed");
    assert!(!switch_on(&mut rt, &toggle), "the guide did not turn it on");

    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain on", idle);
    let (on, fit) = get(&rt);
    assert!(on && fit > 100.5, "on: Scale fits {fit}");
    assert!(switch_on(&mut rt, &toggle));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off", idle);
    assert_eq!(get(&rt), (false, 100.0), "off again: 100 %");
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain on again", idle);
    assert_eq!(get(&rt), (true, fit), "on again: the same fit");

    // The Geometry tab's switch is the same setting.
    tap(&mut rt, &format!("guided-back-{}", id.0));
    settle(&mut rt, "geometry tab", idle);
    assert!(switch_on(&mut rt, &toggle));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off from the tab", idle);
    assert_eq!(get(&rt), (false, 100.0));
}

/// In the Guided panel (the cropped result) a guide's handles sit on its true endpoints, and
/// an endpoint off the stage has none: it never slides along its guide to stay in view, and
/// pressing where the guide leaves the view grabs nothing. Here a Scale raised by hand
/// pushes the start of a long guide off the stage.
#[test]
fn guide_handles_stay_on_their_endpoints() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    // Nearly the photo's full height, tilted.
    let (_, _, _, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, "preview");
    let (x0, x1) = (img[0] + img[2] * 0.3, img[0] + img[2] * 0.38);
    let (y0, y1) = (img[1] + 1.0, img[1] + img[3] - 1.0);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(preview[0] + x0, preview[1] + y0);
    rt.pointer_move(preview[0] + x1, preview[1] + y1);
    rt.pointer_up(preview[0] + x1, preview[1] + y1);
    rt.frame(1.0 / 60.0);
    press_done(&mut rt, id);
    settle(&mut rt, "guide", idle);
    assert_eq!(guide_count(&rt, id), 1);
    let handles = |rt: &Runtime<State>| -> Vec<[f32; 2]> {
        (0..4)
            .filter(|i| {
                let key = format!("guide-handle-{i}");
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            })
            .map(|i| handle_centre(rt, &format!("guide-handle-{i}")))
            .collect()
    };
    let near = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.5;
    rt.frame(0.0);
    let (a, b) = first_guide_segment(&rt, id);
    let shown = handles(&rt);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(near(shown[0], a) && near(shown[1], b), "{shown:?} on {a:?} {b:?}");

    rt.update(|s, _| {
        let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];
        set_param(s, id, &scale, 400.0, Quality::Final);
    });
    settle(&mut rt, "scaled", idle);
    rt.frame(0.0);
    let (a, b) = first_guide_segment(&rt, id);
    let on_stage = |p: [f32; 2]| {
        p[0] >= preview[0]
            && p[0] <= preview[0] + preview[2]
            && p[1] >= preview[1]
            && p[1] <= preview[1] + preview[3]
    };
    assert!(!on_stage(a), "the start {a:?} is off the stage {preview:?}");
    let shown = handles(&rt);
    let expect: Vec<_> = [a, b].into_iter().filter(|p| on_stage(*p)).collect();
    assert_eq!(shown.len(), expect.len(), "{shown:?} vs {expect:?}");
    for (h, p) in shown.iter().zip(&expect) {
        assert!(near(*h, *p), "handle {h:?} is on its endpoint {p:?}");
    }
    // Where the guide leaves the top of the stage, nothing is grabbed.
    let t = (preview[1] + 2.0 - a[1]) / (b[1] - a[1]);
    let edge = [a[0] + (b[0] - a[0]) * t, preview[1] + 2.0];
    let before = guides_of(&rt, id);
    rt.frame(1.0);
    rt.pointer_down(edge[0], edge[1]);
    rt.pointer_move(edge[0] + 6.0, edge[1] + 20.0);
    rt.pointer_up(edge[0] + 6.0, edge[1] + 20.0);
    press_done(&mut rt, id);
    settle(&mut rt, "drag", idle);
    assert_eq!(guides_of(&rt, id), before, "no handle at the edge");
}

/// Add guide arms one guide: drawing it disarms, a further drag draws nothing until Add
/// guide is tapped again, and each tap then draws exactly one more.
#[test]
fn add_guide_arms_one_guide_per_tap() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let add = format!("guide-add-{}", id.0);
    let drag = |rt: &mut Runtime<State>, x: f32| {
        let r = element_rect(rt, &format!("guide-canvas-{}", id.0));
        rt.frame(1.0);
        rt.pointer_down(r[0] + r[2] * x, r[1] + r[3] * 0.2);
        rt.pointer_move(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.pointer_up(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.frame(1.0 / 60.0);
        press_done(rt, id);
    };
    for n in 0..2 {
        tap(&mut rt, &add);
        assert!(rt.state.guide_armed, "tap {n} arms drawing");
        drag(&mut rt, 0.2 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "one guide per tap");
        assert!(!rt.state.guide_armed, "guide {n} puts drawing away");
        // Without another tap, a drag off the guides draws nothing.
        drag(&mut rt, 0.35 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing needs another tap");
    }
}

// ── Guided Upright: Done applies (G3) ───────────────────────────────

/// The input-frame point under screen point `at`, through the applied transform.
fn input_under(rt: &Runtime<State>, id: InstanceId, at: [f32; 2]) -> Pt {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let preview = element_rect(rt, "preview");
    let out = screen_to_output(at[0] - preview[0], at[1] - preview[1], img, out_frame).unwrap();
    let eng = rt.state.engine.clone().unwrap();
    let def = eng
        .registry()
        .tool(&rt.state.find_instance(id).unwrap().tool)
        .unwrap()
        .clone();
    clamp_to_frame(def.callbacks.inverse.as_ref().unwrap()(&params, &ctx, out), ctx.frame)
}

/// The guides the Guided panel shows (unapplied ones included).
fn shown_guides(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    pending_guides::shown(&rt.state, rt.state.find_instance(id).unwrap())
}

/// The Geometry tab's Guided Upright row carries a blue dot while the instance has guides.
#[test]
fn guided_upright_row_shows_a_dot_while_there_are_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let dot = format!("guides-dot-{}", id.0);
    assert!(rt.find(&dot).is_none(), "no guides: no dot");
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide", idle);
    tap(&mut rt, &format!("guided-back-{}", id.0));
    settle(&mut rt, "geometry tab", idle);
    rt.frame(0.0);
    let d = element_rect(&rt, &dot);
    let row = element_rect(&rt, &format!("guides-open-{}", id.0));
    assert!(
        d[2] > 0.0 && d[1] >= row[1] && d[1] + d[3] <= row[1] + row[3],
        "the dot {d:?} sits in the row {row:?}"
    );
}

/// Adding or moving a guide waits for Done: the record and the photo's alignment stay as
/// they were, a Done button shows pinned at the panel's bottom, and Done applies everything
/// as one undo step. New guides drawn over the still-unaligned photo map through the
/// transform it shows.
#[test]
fn added_and_moved_guides_wait_for_done() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert!(rt.find(&done_key(id)).is_none(), "nothing to apply yet");

    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 0, "the record keeps the applied (no) guides");
    assert_eq!(solved(&rt, id), [0.0; 3], "the photo is not aligned yet");
    assert_eq!(shown_guides(&rt, id).len(), 1, "the panel shows the new guide");
    assert!(rt.find("guide-row-0").is_some());
    let done = element_rect(&rt, &done_key(id));
    let shell = element_rect(&rt, "panel-shell");
    let rows = element_rect(&rt, &format!("panel-guided-{}", id.0));
    assert!(
        done[2] > shell[2] * 0.8 && done[1] + done[3] <= shell[1] + shell[3] + 0.5,
        "Done {done:?} is full width inside the panel {shell:?}"
    );
    assert!(
        shell[1] + shell[3] - (done[1] + done[3]) < 24.0 && done[1] >= rows[1],
        "Done {done:?} is pinned at the panel's bottom, under the rows {rows:?}"
    );

    let undo_steps = rt.state.history.len(history::Dir::Undo);
    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 1, "Done writes the guide");
    let aligned = solved(&rt, id);
    assert_ne!(aligned, [0.0; 3], "and aligns the photo");
    assert!(rt.find(&done_key(id)).is_none(), "then Done goes away");
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo_steps + 1,
        "Done is one undo step"
    );

    // A second guide drawn on the aligned photo lands where the finger was, through the
    // transform on screen; the alignment does not change until Done.
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    let down = [r[0] + r[2] * 0.6, r[1] + r[3] * 0.2];
    let up = [r[0] + r[2] * 0.66, r[1] + r[3] * 0.8];
    let (want_a, want_b) = (input_under(&rt, id, down), input_under(&rt, id, up));
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "second sketched", idle);
    let shown = shown_guides(&rt, id);
    assert_eq!(shown.len(), 2);
    let near = |p: Pt, q: Pt| (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3;
    assert!(
        near(shown[1].start, want_a) && near(shown[1].end, want_b),
        "the new guide {:?} maps through the applied transform: {want_a:?} → {want_b:?}",
        shown[1]
    );
    assert_eq!(solved(&rt, id), aligned, "still the last applied alignment");

    // Moving an endpoint also waits.
    let before = guides_of(&rt, id);
    let h = handle_centre(&rt, "guide-handle-0");
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    settle(&mut rt, "moved", idle);
    assert_eq!(guides_of(&rt, id), before, "the move is not applied yet");
    assert_ne!(shown_guides(&rt, id)[0].start, before[0].start, "but it shows");

    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done again", idle);
    assert_eq!(guides_of(&rt, id), shown_guides(&rt, id));
    assert_eq!(guide_count(&rt, id), 2);
    assert_ne!(solved(&rt, id), aligned, "both changes aligned together");

    // One undo takes back the whole Done.
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guides_of(&rt, id), before);
    assert_eq!(solved(&rt, id), aligned);
}

/// While guides are unapplied, Undo drops them (the record is untouched) and Redo waits.
#[test]
fn undo_drops_unapplied_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "first", idle);
    let applied = guides_of(&rt, id);
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "sketched", idle);
    let redo_disabled = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("redo"))
            .is_some_and(|e| !e.focusable)
    };
    assert!(redo_disabled(&rt), "Redo waits while guides are unapplied");
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert!(rt.state.guides_pending.is_none());
    assert_eq!(guides_of(&rt, id), applied, "the applied guide stays");
    assert_eq!(shown_guides(&rt, id), applied);
}

/// Leaving with unapplied guides asks Apply, Discard or Cancel, from every way out: Cancel
/// stays with the guides pending, Discard restores the guides of the last Done, Apply
/// aligns, and both then leave.
#[test]
fn leaving_with_unapplied_guides_asks() {
    for how in [
        Leave::Back,
        Leave::SystemBack,
        Leave::ToolRow,
        Leave::Swipe,
        Leave::Export,
        Leave::Library,
    ] {
        let mut rt = opened();
        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        draw_guide(&mut rt, id, 0);
        settle(&mut rt, "first", idle);
        let applied = guides_of(&rt, id);
        sketch_guide_from(&mut rt, id, 0.6, 0.66);
        settle(&mut rt, "sketched", idle);

        leave(&mut rt, id, how);
        rt.frame(0.0);
        assert!(rt.find("guides-leave-dialog").is_some(), "{how:?} asks");
        assert_eq!(rt.state.guided_open, Some(id), "{how:?}: still in the panel");
        assert!(rt.state.export_panel.is_none(), "{how:?}: nothing else opened");
        tap(&mut rt, "guides-leave-cancel");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("guides-leave-dialog").is_none());
        assert_eq!(rt.state.guided_open, Some(id), "{how:?}: Cancel stays");
        assert_eq!(shown_guides(&rt, id).len(), 2, "{how:?}: still pending");
        if matches!(how, Leave::Swipe) {
            // The swiped panel sprang back.
            let shell = element_rect(&rt, "panel-shell");
            let frame = element_rect(&rt, "panel-frame");
            assert!((frame[1] - shell[1]).abs() < 0.5, "{frame:?} back in {shell:?}");
        }

        leave(&mut rt, id, how);
        tap(&mut rt, "guides-leave-discard");
        settle(&mut rt, "discarded", |s| idle(s) || s.rec.is_none());
        assert!(left(&rt.state, how), "{how:?}: Discard leaves");
        assert!(rt.state.guides_pending.is_none());
        if !matches!(how, Leave::Library) {
            assert_eq!(guides_of(&rt, id), applied, "{how:?}: back to the last Done");
        }
    }

    // Apply aligns before leaving.
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    leave(&mut rt, id, Leave::Export);
    tap(&mut rt, "guides-leave-apply");
    settle(&mut rt, "applied", idle);
    assert!(rt.state.export_panel.is_some(), "Apply goes on to the export panel");
    assert_eq!(guide_count(&rt, id), 1, "which exports the applied guides");
    assert_ne!(solved(&rt, id), [0.0; 3]);
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "without Remember the setting stays Ask"
    );
}

/// "Remember my choice" makes the answer the setting: the dialog stops showing and the
/// next leave does the same on its own.
#[test]
fn remember_my_choice_sets_the_setting() {
    for (answer, want) in [
        ("guides-leave-apply", settings::UnappliedGuides::Apply),
        ("guides-leave-discard", settings::UnappliedGuides::Discard),
    ] {
        let mut rt = opened();
        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        sketch_guide_from(&mut rt, id, 0.2, 0.32);
        settle(&mut rt, "sketched", idle);
        leave(&mut rt, id, Leave::Back);
        tap(&mut rt, "guides-leave-remember");
        tap(&mut rt, answer);
        settle(&mut rt, "answered", idle);
        assert_eq!(rt.state.settings.unapplied_guides, want);
        assert_eq!(rt.state.app_data.settings().unapplied_guides, want, "kept");

        open_guided_panel(&mut rt, id);
        let before = guide_count(&rt, id);
        sketch_guide_from(&mut rt, id, 0.6, 0.66);
        settle(&mut rt, "sketched again", idle);
        leave(&mut rt, id, Leave::Back);
        settle(&mut rt, "left", idle);
        rt.frame(0.0);
        assert!(rt.find("guides-leave-dialog").is_none(), "{want:?}: no dialog");
        assert!(rt.state.guided_open.is_none());
        let after = guide_count(&rt, id);
        match want {
            settings::UnappliedGuides::Apply => assert_eq!(after, before + 1),
            _ => assert_eq!(after, before),
        }
    }
}

/// Each "Unapplied guides when leaving" value (set on the Settings screen:
/// `library_tests::settings_change_and_are_kept`) decides what leaving does: Ask shows the
/// dialog, Apply applies, Discard discards, with no dialog.
#[test]
fn unapplied_guides_setting_decides_leaving() {
    for want in settings::UnappliedGuides::ALL {
        let mut rt = opened();
        rt.state.settings.unapplied_guides = want;

        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        sketch_guide_from(&mut rt, id, 0.2, 0.32);
        settle(&mut rt, "sketched", idle);
        leave(&mut rt, id, Leave::ToolRow);
        rt.frame(0.0);
        let asked = rt.find("guides-leave-dialog").is_some();
        assert_eq!(asked, want == settings::UnappliedGuides::Ask, "{want:?}");
        if asked {
            tap(&mut rt, "guides-leave-cancel");
            continue;
        }
        settle(&mut rt, "left", idle);
        assert!(rt.state.guided_open.is_none());
        let applied = want == settings::UnappliedGuides::Apply;
        assert_eq!(guide_count(&rt, id), usize::from(applied), "{want:?}");
    }
}

/// A tap on the photo never closes the Guided panel (its taps pick and draw guides), so
/// unapplied guides stay and nothing asks.
#[test]
fn a_photo_tap_keeps_the_guided_panel_and_its_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    rt.pointer_up(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.guided_open, Some(id));
    assert!(rt.find("guides-leave-dialog").is_none());
    assert_eq!(shown_guides(&rt, id).len(), 1, "still pending");
}

/// Another edit while guides are unapplied (the Guided panel's Constrain switch) applies
/// them first, as their own undo step: they stay the newest change, so Undo takes back
/// Constrain, then the guides.
#[test]
fn another_edit_applies_unapplied_guides_first() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let toggle = param_key(id, &constrain_path());
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off", idle);
    let constrain = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain")
    };
    assert_eq!(constrain(&rt), Some(false));
    assert_eq!(guide_count(&rt, id), 1, "the guide was applied first");
    assert!(rt.state.guides_pending.is_none());
    tap(&mut rt, "undo");
    settle(&mut rt, "undo constrain", idle);
    assert_eq!((constrain(&rt), guide_count(&rt, id)), (Some(true), 1));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
}

/// Undo during a guide drag ends the drag first, so its release cannot bring the dropped
/// guides back.
#[test]
fn undo_during_a_guide_drag_keeps_the_guides_dropped() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let h = handle_centre(&rt, "guide-handle-0");
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.guide_drag.is_some());
    rt.update(|s, tx| history::step(s, history::Dir::Undo, tx));
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.guides_pending.is_none(), "the release staged nothing");
    assert!(shown_guides(&rt, id).is_empty());
}

/// In landscape the Done footer comes on top of the panel's height cap, so the guide rows
/// keep their room.
#[test]
fn the_done_footer_leaves_the_guided_rows_their_room_in_landscape() {
    let mut rt = opened_at((844.0, 390.0));
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let rows = element_rect(&rt, "panel");
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find(&done_key(id)).is_some());
    let with_done = element_rect(&rt, "panel");
    assert!(
        (with_done[3] - rows[3]).abs() < 1.0,
        "the rows keep {rows:?}, not {with_done:?}"
    );
}

/// With guides on the Geometry tab, a one-finger drag that misses every guide handle
/// adjusts the tab's sliders (the Snapseed-style photo drag), as on any other tab. Only
/// a drag while Add guide is armed draws a guide.
#[test]
fn a_drag_off_the_guides_adjusts_the_sliders() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide applied", idle);
    assert_eq!(guide_count(&rt, id), 1);
    assert!(!rt.state.guide_armed, "drawing disarms Add guide");
    let before = rt.state.find_instance(id).unwrap().params.clone();

    // A sideways drag on the right of the photo, far from the guide on the left.
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    let (x, y) = (r[0] + r[2] * 0.6, r[1] + r[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for step in 1..=6 {
        rt.pointer_move(x + 12.0 * step as f32, y);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x + 72.0, y);
    settle(&mut rt, "adjusted", idle);
    assert_eq!(guide_count(&rt, id), 1, "no guide drawn or moved");
    assert_ne!(
        rt.state.find_instance(id).unwrap().params,
        before,
        "the drag adjusted a slider"
    );
}
