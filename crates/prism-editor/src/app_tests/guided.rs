use crate::geometry::StagePt;
use crate::geometry::StageRect;
use prism_core::param_path;
use prism_core::tool::Caller;
const GUIDE_MAX: usize = 4;
use super::*;

fn guide_mapping(rt: &Runtime<State>, id: InstanceId) -> (Params, Ctx, Rect, StageRect) {
    let eng = rt.state.engine.get().unwrap();
    let rec = rt.state.session.doc.rec().unwrap();
    let inst = rec.find(id).unwrap();
    let def = eng.registry().tool(inst.tool()).unwrap();
    let ctx = eng.tool_ctx(Caller::Plan, rec, id).unwrap();
    let params = inst.params().clone();
    let crop = def
        .callbacks
        .bounds(Caller::Gesture, &params, &ctx, ctx.frame)
        .defined()
        .unwrap()
        .unwrap();
    let out_frame = Rect::from_size(crop.width(), crop.height());
    let preview = element_rect(rt, crate::stage::keys::PREVIEW);
    let img = rt.state.zoom().image_rect(
        crate::geometry::StageSize::new(preview[2], preview[3]),
        rt.state.preview_aspect(),
    );
    (params, ctx, out_frame, img)
}

fn handle_centre(rt: &Runtime<State>, key: &str) -> [f32; 2] {
    let r = element_rect(rt, key);
    [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
}

fn first_guide_segment(rt: &Runtime<State>, id: InstanceId) -> ([f32; 2], [f32; 2]) {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let eng = rt.state.engine.get().unwrap();
    let inst = rt.state.find_instance(id).unwrap();
    let def = eng.registry().tool(inst.tool()).unwrap();
    let segments = guide_screen_segments(&instance_guides(&rt.state, inst), out_frame, img, |at| {
        def.callbacks
            .forward(Caller::Gesture, &params, &ctx, at)
            .defined()
            .unwrap()
    });
    let (a, b) = segments[0].expect("guide 0 is shown");
    let preview = element_rect(rt, crate::stage::keys::PREVIEW);
    (
        [preview[0] + a.x, preview[1] + a.y],
        [preview[0] + b.x, preview[1] + b.y],
    )
}

fn guide_segment_on_photo(rt: &Runtime<State>, id: InstanceId) -> ([f32; 2], [f32; 2]) {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let eng = rt.state.engine.get().unwrap();
    let inst = rt.state.find_instance(id).unwrap();
    let def = eng.registry().tool(inst.tool()).unwrap();
    let preview = element_rect(rt, crate::stage::keys::PREVIEW);
    let segments = guide_screen_segments(&instance_guides(&rt.state, inst), out_frame, img, |at| {
        def.callbacks
            .forward(Caller::Gesture, &params, &ctx, at)
            .defined()
            .unwrap()
    });
    let (a, b) = segments
        .into_iter()
        .flatten()
        .find(|(a, b)| {
            let m = [(a.x + b.x) * 0.5, (a.y + b.y) * 0.5];
            m[0] > img.origin.x + 8.0
                && m[0] < img.origin.x + img.size.width - 8.0
                && m[1] > img.origin.y + 8.0
                && m[1] < img.origin.y + img.size.height - 8.0
        })
        .expect("a guide on the photo");
    (
        [preview[0] + a.x, preview[1] + a.y],
        [preview[0] + b.x, preview[1] + b.y],
    )
}

#[test]
fn guided_upright_ui_arms_draws_four_deletes_and_clears() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    assert!(
        rt.find(&param_key(id, param_path!("geometry.guide_vertical")))
            .is_none(),
        "the solved guide fields are hidden"
    );
    assert!(
        rt.find(&param_key(id, param_path!("geometry.vertical")))
            .is_some(),
        "the manual slider is shown"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(
        rt.state.session.guides.open_instance(),
        Some(id),
        "Guided panel open"
    );
    assert!(
        rt.find(&crate::guided::keys::guide_canvas(id)).is_some(),
        "the guide input layer mounts while armed"
    );

    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing guide {}", n + 1);
    }
    for key in ["vertical", "horizontal", "rotate"] {
        let path = param_path!("geometry").clone().field(key);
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
                    i.params()
                        .at_as::<f32>(
                            &prism_core::ParamPath::parse(&format!("geometry.{k}")).unwrap(),
                        )
                        .is_some_and(|v| v != 0.0)
                })
        }),
        "the hidden solved offsets render the correction"
    );

    draw_guide(&mut rt, id, 4);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX, "at most four guides");

    assert!(
        rt.state
            .find_instance(id)
            .and_then(|i| i.params().at_as::<bool>(param_path!("geometry.constrain")))
            == Some(true),
        "Constrain crop is on"
    );
    settle(&mut rt, "guided panel", idle);
    let before = rt
        .state
        .find_instance(id)
        .map(|i| instance_guides(&rt.state, i))
        .unwrap();
    let (params_before, ctx, out_frame, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, crate::stage::keys::PREVIEW);
    let a = handle_centre(&rt, &crate::guided::keys::guide_handle(0));
    let target = [a[0] + 16.0, a[1] + 10.0];
    let local = [target[0] - preview[0], target[1] - preview[1]];
    let out = screen_to_output(local[0], local[1], img, out_frame).unwrap();
    let eng = rt.state.engine.cloned().unwrap();
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    let def = eng
        .registry()
        .tool(rec.find(id).unwrap().tool())
        .unwrap()
        .clone();
    let expected = clamp_to_frame(
        def.callbacks
            .inverse(Caller::Gesture, &params_before, &ctx, out)
            .defined()
            .unwrap()
            .unwrap(),
        ctx.frame,
    );
    rt.frame(1.0);
    rt.pointer_down(a[0], a[1]);
    rt.pointer_move(target[0], target[1]);
    rt.pointer_up(target[0], target[1]);
    rt.frame(1.0 / 60.0);
    press_done(&mut rt, id);
    let after = rt
        .state
        .find_instance(id)
        .map(|i| instance_guides(&rt.state, i))
        .unwrap();
    assert_eq!(after.len(), GUIDE_MAX, "endpoint drag keeps the guide");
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

    let solved_before = rt
        .state
        .find_instance(id)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("geometry.guide_rotate"))
        .unwrap();
    rt.update(|s, _| write_guides(s, id, &after, Progress::Completed));
    let solved_after = rt
        .state
        .find_instance(id)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("geometry.guide_rotate"))
        .unwrap();
    assert!(
        (solved_before - solved_after).abs() < 0.05,
        "drag solution {solved_before} vs fresh solve {solved_after}"
    );

    past_stage_motion(&mut rt);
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
        rt.state.find_instance(id).is_some_and(|i| i
            .params()
            .at_as::<f32>(param_path!("geometry.guide_rotate"))
            == Some(0.0)),
        "deleting every guide resets the solved offsets"
    );
}

#[test]
fn a_photo_drag_beside_the_guides_works_when_the_tools_inverse_hook_fails() {
    let mut geometry = builtin_variant("bitmvk.geometry");
    let inverse = geometry.callbacks.clone();
    geometry
        .callbacks
        .set_inverse(Arc::new(move |caller, params, ctx| {
            if matches!(caller, Caller::Gesture) {
                return Err("no way back".to_string().into());
            }
            let map = inverse
                .inverse_map(caller, params, ctx)
                .defined()
                .expect("the built-in tool maps back");
            Ok(map.expect("the built-in tool defines the hook"))
        }));
    let mut rt = opened_with((390.0, 844.0), vec![geometry]);
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert!(!rt.state.session.guides.armed(), "no guide is being drawn");
    rt.update(|s, _| {
        s.settings.photo_drag = crate::settings::PhotoDrag::AdjustWhenNotZoomed;
        let (aspect, stage) = (s.preview_aspect(), s.zoom().stage_size());
        let mut by_hand = s.zoom();
        by_hand.zoom_at(2.5, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(by_hand.transform(), s.view_how_now());
    });
    settle(&mut rt, "zoomed", idle);
    let pan_before = rt.state.zoom().pan;
    let (x, y) = rt.find(crate::stage::keys::PREVIEW).expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        rt.pointer_move(x + 12.0 * step as f32, y);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x + 48.0, y);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom().pan.x > pan_before.x + 10.0,
        "the drag pans the zoomed photo: {pan_before:?} -> {:?}",
        rt.state.zoom().pan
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
            param_path!("geometry.vertical"),
            20.0,
            Progress::Completed,
        )
    });
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.vertical")),
        Some(20.0)
    );

    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.vertical")),
        Some(0.0),
        "the first guide takes over the manual correction"
    );

    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(true),
        "Constrain crop stays as it was (on, its default): a guide never changes it"
    );

    tap(&mut rt, "undo");
    settle(&mut rt, "undo first guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.vertical")),
        Some(20.0),
        "undo restores the manual correction zeroed by the first guide"
    );
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(true),
        "and leaves Constrain crop as it was"
    );
}

#[test]
fn geometry_scale_reset_refits_in_the_same_edit() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        let rotate = param_path!("geometry.rotate").clone();
        set_param(s, id, &rotate, 10.0, Progress::Completed);
        let fit = current_scalar(s, id, param_path!("geometry.scale")).unwrap();
        assert!(fit > 100.0, "Rotate auto-fits: {fit}");
        let scale = param_path!("geometry.scale").clone();
        set_param(s, id, &scale, fit + 30.0, Progress::Completed);
        set_param(s, id, &scale, 100.0, Progress::Completed);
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
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(2.5, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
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

    let preview = element_rect(&rt, crate::stage::keys::PREVIEW);
    let (cx, cy) = (preview[0] + preview[2] * 0.5, preview[1] + preview[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom().is_zoomed() && !rt.state.session.stage.chrome_hidden,
        "a tap while armed must not hide the controls"
    );
    assert_eq!(guide_count(&rt, id), 0, "a tap leaves no guide behind");

    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    tap(&mut rt, &crate::guided::keys::guided_back(id));
    rt.frame(0.0);
    assert_eq!(rt.state.session.guides.open_instance(), None);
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
    tap(&mut rt, &crate::guided::keys::guide_add(id));
    assert!(rt.state.session.guides.armed());
    let (px, py) = rt.find(crate::stage::keys::PREVIEW).expect("preview");

    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 80.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 80.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom().zoom > 1.8,
        "two fingers still pinch while guide drawing is armed: {}",
        rt.state.zoom().zoom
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
        rt.state.session.guides.armed(),
        "Add guide stays armed through a pinch"
    );
}

fn solved(rt: &Runtime<State>, id: InstanceId) -> [f32; 3] {
    let p = rt.state.find_instance(id).unwrap().params();
    ["guide_vertical", "guide_horizontal", "guide_rotate"].map(|k| {
        p.at_as::<f32>(&prism_core::ParamPath::parse(&format!("geometry.{k}")).unwrap())
            .unwrap()
    })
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
    let entry = element_rect(&rt, &crate::tool_panel::keys::guides_open(id));
    let panel = element_rect(&rt, &crate::tool_panel::keys::panel_tool(id));
    assert!(
        (entry[0] - panel[0]).abs() < 0.5 && (entry[2] - panel[2]).abs() < 0.5,
        "Guided row {entry:?} spans the panel {panel:?}"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(rt.state.session.guides.open_instance(), Some(id));
    assert!(rt.find(&crate::guided::keys::guided_back(id)).is_some());
    assert!(
        rt.find(&crate::tool_panel::keys::guides_open(id)).is_none(),
        "the Guided panel replaces the Geometry controls"
    );
    let add = element_rect(&rt, &crate::guided::keys::guide_add(id));
    assert!((add[2] - panel[2]).abs() < 0.5, "Add guide is full width");

    tap(&mut rt, &crate::guided::keys::guide_add(id));
    assert!(rt.state.session.guides.armed(), "Add guide arms drawing");
    assert!(
        guides_of(&rt, id).is_empty(),
        "no guide is dropped on the photo"
    );
    tap(&mut rt, &crate::guided::keys::guide_add(id));
    assert!(!rt.state.session.guides.armed(), "a second press disarms");
    let r = element_rect(&rt, &crate::guided::keys::guide_canvas(id));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.5, r[1] + r[3] * 0.2);
    rt.pointer_move(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.pointer_up(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.frame(1.0 / 60.0);
    assert!(guides_of(&rt, id).is_empty(), "drawing needs Add guide");

    draw_guide(&mut rt, id, 0);
    assert!(
        !rt.state.session.guides.armed(),
        "drawing a guide disarms Add guide"
    );
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(rt.state.session.guides.selected(), Some(0));
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain")),
        Some(true)
    );
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.guides.flash_until_secs(),
        0.0,
        "the flash ends"
    );
    let alone = solved(&rt, id);

    draw_guide_from(&mut rt, id, 0.8, 0.76);
    assert_eq!(guides_of(&rt, id).len(), 2);
    assert_eq!(rt.state.session.guides.selected(), Some(1));
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.session.guides.selected(), Some(0));
    assert!(rt.state.session.guides.flash_until_secs() > rt.state.clock);
    rt.frame(1.0);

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

    tap(&mut rt, "guide-name-1");
    tap(&mut rt, "guide-delete-0");
    rt.frame(0.0);
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(
        rt.state.session.guides.selected(),
        Some(0),
        "the selection follows its guide"
    );

    tap(&mut rt, &crate::guided::keys::guided_back(id));
    rt.frame(0.0);
    assert_eq!(rt.state.session.guides.open_instance(), None);
    assert!(rt.find(&crate::tool_panel::keys::guides_open(id)).is_some());
}

#[test]
fn guide_extensions_reach_the_image_edges() {
    let pt = StagePt::new;
    let img = StageRect::of_xywh([10.0, 20.0, 100.0, 50.0]);
    let ext = guide_extensions(pt(60.0, 40.0), pt(60.0, 50.0), img);
    assert_eq!(
        ext,
        vec![
            (pt(60.0, 20.0), pt(60.0, 40.0)),
            (pt(60.0, 50.0), pt(60.0, 70.0))
        ]
    );
    let ext = guide_extensions(pt(50.0, 40.0), pt(55.0, 45.0), img);
    assert_eq!(ext.len(), 2);
    assert_eq!(ext[0].0, StagePt::new(30.0, 20.0));
    assert_eq!(ext[1].1, StagePt::new(80.0, 70.0));
    assert!(
        guide_extensions(pt(0.0, 0.0), pt(5.0, 0.0), img).is_empty(),
        "off the image: nothing to draw"
    );
    assert_eq!(
        guide_extensions(pt(0.0, 40.0), pt(5.0, 40.0), img),
        vec![(pt(10.0, 40.0), pt(110.0, 40.0))]
    );
    assert_eq!(
        guide_extensions(pt(60.0, 90.0), pt(60.0, 80.0), img),
        vec![(pt(60.0, 70.0), pt(60.0, 20.0))]
    );
    assert_eq!(dashes(pt(0.0, 0.0), pt(20.0, 0.0), 6.0, 5.0).len(), 2);
}

#[test]
fn guided_selection_clears_on_undo_back_and_tab_change() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(rt.state.session.guides.selected(), Some(0));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo add", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(
        rt.state.session.guides.selected(),
        None,
        "undo cleared the selection"
    );
    assert_eq!(rt.state.session.guides.flash_until_secs(), 0.0);

    draw_guide(&mut rt, id, 0);
    assert!(rt.state.session.guides.selected().is_some());
    tap(&mut rt, &crate::guided::keys::guide_add(id));
    assert!(rt.state.session.guides.armed());
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.session.guides.armed(), "Back disarmed Add guide");
    assert_eq!(
        rt.state.session.guides.open_instance(),
        Some(id),
        "and stayed in the Guided panel"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert_eq!(
        rt.state.session.guides.open_instance(),
        None,
        "Back left the Guided panel"
    );
    assert_eq!(rt.state.session.guides.selected(), None);
    assert_eq!(rt.state.session.guides.flash_until_secs(), 0.0);
    assert!(rt.find(&crate::tool_panel::keys::guides_open(id)).is_some());

    open_guided_panel(&mut rt, id);
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.session.guides.selected(), Some(0));
    rt.update(|s, _| s.close_panels());
    rt.frame(0.0);
    assert_eq!(
        rt.state.session.guides.open_instance(),
        None,
        "closing left the Guided panel"
    );
    assert_eq!(rt.state.session.guides.selected(), None);
    assert_eq!(rt.state.session.guides.flash_until_secs(), 0.0);
}

#[test]
fn add_guide_hint_at_four_guides_after_redo() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
    }
    assert!(
        !rt.state.session.guides.armed(),
        "each guide puts Add guide away"
    );
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX - 1);
    tap(&mut rt, &crate::guided::keys::guide_add(id));
    assert!(rt.state.session.guides.armed());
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

#[test]
fn guided_panel_constrain_crop_toggle() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert_eq!(
        crop_view(&rt.state),
        None,
        "the Guided panel shows the cropped edit"
    );
    let path = param_path!("geometry.constrain").clone();
    let toggle = param_key(id, &path);
    let get = |rt: &Runtime<State>| {
        let p = rt.state.find_instance(id).unwrap().params();
        (
            p.at_as::<bool>(param_path!("geometry.constrain"))
                .unwrap_or(false),
            p.at_as::<f32>(param_path!("geometry.scale"))
                .unwrap_or(100.0),
        )
    };
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off before a guide", idle);
    assert!(!switch_on(&mut rt, &toggle) && guide_count(&rt, id) == 0);

    draw_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "guide", idle);
    rt.frame(0.0);
    let t = element_rect(&rt, &toggle);
    let last_row = element_rect(&rt, "guide-row-0");
    assert!(
        t[1] > last_row[1],
        "the switch {t:?} follows the guides {last_row:?}"
    );
    let panel = element_rect(&rt, &crate::guided::keys::panel_guided(id));
    assert!(
        (t[1] + t[3] - (panel[1] + panel[3])).abs() < 1.0,
        "the switch {t:?} ends the panel {panel:?}"
    );
    assert_eq!(
        get(&rt),
        (false, 100.0),
        "off: 100 %, empty corners allowed"
    );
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

    tap(&mut rt, &crate::guided::keys::guided_back(id));
    settle(&mut rt, "geometry tab", idle);
    assert!(switch_on(&mut rt, &toggle));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off from the tab", idle);
    assert_eq!(get(&rt), (false, 100.0));
}

#[test]
fn guide_handles_stay_on_their_endpoints() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let (_, _, _, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, crate::stage::keys::PREVIEW);
    let (x0, x1) = (
        img.origin.x + img.size.width * 0.3,
        img.origin.x + img.size.width * 0.38,
    );
    let (y0, y1) = (img.origin.y + 1.0, img.origin.y + img.size.height - 1.0);
    tap(&mut rt, &crate::guided::keys::guide_add(id));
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
                let key = crate::guided::keys::guide_handle(*i);
                rt.elements()
                    .iter()
                    .any(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            })
            .map(|i| handle_centre(rt, &crate::guided::keys::guide_handle(i)))
            .collect()
    };
    let near = |p: [f32; 2], q: [f32; 2]| (p[0] - q[0]).hypot(p[1] - q[1]) < 0.5;
    rt.frame(0.0);
    let (a, b) = first_guide_segment(&rt, id);
    let shown = handles(&rt);
    assert_eq!(shown.len(), 2, "{shown:?}");
    assert!(
        near(shown[0], a) && near(shown[1], b),
        "{shown:?} on {a:?} {b:?}"
    );

    rt.update(|s, _| {
        let scale = param_path!("geometry.scale").clone();
        set_param(s, id, &scale, 400.0, Progress::Completed);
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

#[test]
fn add_guide_arms_one_guide_per_tap() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let add = crate::guided::keys::guide_add(id);
    let drag = |rt: &mut Runtime<State>, x: f32| {
        let r = element_rect(rt, &crate::guided::keys::guide_canvas(id));
        rt.frame(1.0);
        rt.pointer_down(r[0] + r[2] * x, r[1] + r[3] * 0.2);
        rt.pointer_move(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.pointer_up(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.frame(1.0 / 60.0);
        press_done(rt, id);
    };
    for n in 0..2 {
        tap(&mut rt, &add);
        assert!(rt.state.session.guides.armed(), "tap {n} arms drawing");
        drag(&mut rt, 0.2 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "one guide per tap");
        assert!(
            !rt.state.session.guides.armed(),
            "guide {n} puts drawing away"
        );
        drag(&mut rt, 0.35 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing needs another tap");
    }
}

fn input_under(rt: &Runtime<State>, id: InstanceId, at: [f32; 2]) -> Pt {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let preview = element_rect(rt, crate::stage::keys::PREVIEW);
    let out = screen_to_output(at[0] - preview[0], at[1] - preview[1], img, out_frame).unwrap();
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng
        .registry()
        .tool(rt.state.find_instance(id).unwrap().tool())
        .unwrap()
        .clone();
    clamp_to_frame(
        def.callbacks
            .inverse(Caller::Gesture, &params, &ctx, out)
            .defined()
            .unwrap()
            .unwrap(),
        ctx.frame,
    )
}

fn shown_guides(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    pending_guides::shown(&rt.state, rt.state.find_instance(id).unwrap())
}

#[test]
fn guided_upright_row_shows_a_dot_while_there_are_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let dot = crate::tool_panel::keys::guides_dot(id);
    assert!(rt.find(&dot).is_none(), "no guides: no dot");
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide", idle);
    tap(&mut rt, &crate::guided::keys::guided_back(id));
    settle(&mut rt, "geometry tab", idle);
    rt.frame(0.0);
    let d = element_rect(&rt, &dot);
    let row = element_rect(&rt, &crate::tool_panel::keys::guides_open(id));
    assert!(
        d[2] > 0.0 && d[1] >= row[1] && d[1] + d[3] <= row[1] + row[3],
        "the dot {d:?} sits in the row {row:?}"
    );
}

#[test]
fn added_and_moved_guides_wait_for_done() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert!(rt.find(&done_key(id)).is_none(), "nothing to apply yet");

    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    rt.frame(0.0);
    assert_eq!(
        guide_count(&rt, id),
        0,
        "the record keeps the applied (no) guides"
    );
    assert_eq!(solved(&rt, id), [0.0; 3], "the photo is not aligned yet");
    assert_eq!(
        shown_guides(&rt, id).len(),
        1,
        "the panel shows the new guide"
    );
    assert!(rt.find("guide-row-0").is_some());
    let done = element_rect(&rt, &done_key(id));
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    let rows = element_rect(&rt, &crate::guided::keys::panel_guided(id));
    assert!(
        done[2] > shell[2] * 0.8 && done[1] + done[3] <= shell[1] + shell[3] + 0.5,
        "Done {done:?} is full width inside the panel {shell:?}"
    );
    assert!(
        shell[1] + shell[3] - (done[1] + done[3]) < 24.0 && done[1] >= rows[1],
        "Done {done:?} is pinned at the panel's bottom, under the rows {rows:?}"
    );

    let undo_steps = rt.state.session.doc.history().len(history::Dir::Undo);
    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 1, "Done writes the guide");
    let aligned = solved(&rt, id);
    assert_ne!(aligned, [0.0; 3], "and aligns the photo");
    assert!(rt.find(&done_key(id)).is_none(), "then Done goes away");
    assert_eq!(
        rt.state.session.doc.history().len(history::Dir::Undo),
        undo_steps + 1,
        "Done is one undo step"
    );

    let r = element_rect(&rt, &crate::guided::keys::guide_canvas(id));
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

    let before = guides_of(&rt, id);
    let h = handle_centre(&rt, &crate::guided::keys::guide_handle(0));
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    settle(&mut rt, "moved", idle);
    assert_eq!(guides_of(&rt, id), before, "the move is not applied yet");
    assert_ne!(
        shown_guides(&rt, id)[0].start,
        before[0].start,
        "but it shows"
    );

    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done again", idle);
    assert_eq!(guides_of(&rt, id), shown_guides(&rt, id));
    assert_eq!(guide_count(&rt, id), 2);
    assert_ne!(solved(&rt, id), aligned, "both changes aligned together");

    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guides_of(&rt, id), before);
    assert_eq!(solved(&rt, id), aligned);
}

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
    assert!(rt.state.session.guides.edits.pending().is_none());
    assert_eq!(guides_of(&rt, id), applied, "the applied guide stays");
    assert_eq!(shown_guides(&rt, id), applied);
}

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
        assert!(
            rt.find(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
                .is_some(),
            "{how:?} asks"
        );
        assert_eq!(
            rt.state.session.guides.open_instance(),
            Some(id),
            "{how:?}: still in the panel"
        );
        assert!(
            !rt.state.export_form.is_open(),
            "{how:?}: nothing else opened"
        );
        tap(&mut rt, "guides-leave-cancel");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.find(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
                .is_none()
        );
        assert_eq!(
            rt.state.session.guides.open_instance(),
            Some(id),
            "{how:?}: Cancel stays"
        );
        assert_eq!(shown_guides(&rt, id).len(), 2, "{how:?}: still pending");
        if matches!(how, Leave::Swipe) {
            let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
            let frame = element_rect(&rt, crate::chrome::keys::PANEL_FRAME);
            assert!(
                (frame[1] - shell[1]).abs() < 0.5,
                "{frame:?} back in {shell:?}"
            );
        }

        leave(&mut rt, id, how);
        tap(&mut rt, "guides-leave-discard");
        settle(&mut rt, "discarded", |s| {
            idle(s) || s.session.doc.rec().is_none()
        });
        assert!(left(&rt.state, how), "{how:?}: Discard leaves");
        assert!(rt.state.session.guides.edits.pending().is_none());
        if !matches!(how, Leave::Library) {
            assert_eq!(
                guides_of(&rt, id),
                applied,
                "{how:?}: back to the last Done"
            );
        }
    }

    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    leave(&mut rt, id, Leave::Export);
    tap(&mut rt, "guides-leave-apply");
    settle(&mut rt, "applied", idle);
    assert!(
        rt.state.export_form.is_open(),
        "Apply goes on to the export panel"
    );
    assert_eq!(guide_count(&rt, id), 1, "which exports the applied guides");
    assert_ne!(solved(&rt, id), [0.0; 3]);
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "without Remember the setting stays Ask"
    );
}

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
        tap(&mut rt, crate::pending_guides::keys::GUIDES_LEAVE_REMEMBER);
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
        assert!(
            rt.find(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
                .is_none(),
            "{want:?}: no dialog"
        );
        assert!(rt.state.session.guides.open_instance().is_none());
        let after = guide_count(&rt, id);
        match want {
            settings::UnappliedGuides::Apply => assert_eq!(after, before + 1),
            _ => assert_eq!(after, before),
        }
    }
}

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
        let asked = rt
            .find(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
            .is_some();
        assert_eq!(asked, want == settings::UnappliedGuides::Ask, "{want:?}");
        if asked {
            tap(&mut rt, "guides-leave-cancel");
            continue;
        }
        settle(&mut rt, "left", idle);
        assert!(rt.state.session.guides.open_instance().is_none());
        let applied = want == settings::UnappliedGuides::Apply;
        assert_eq!(guide_count(&rt, id), usize::from(applied), "{want:?}");
    }
}

#[test]
fn a_photo_tap_keeps_the_guided_panel_and_its_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let r = element_rect(&rt, &crate::guided::keys::guide_canvas(id));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    rt.pointer_up(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.session.guides.open_instance(), Some(id));
    assert!(
        rt.find(crate::pending_guides::keys::GUIDES_LEAVE_DIALOG)
            .is_none()
    );
    assert_eq!(shown_guides(&rt, id).len(), 1, "still pending");
}

#[test]
fn another_edit_applies_unapplied_guides_first() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let toggle = param_key(id, param_path!("geometry.constrain"));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off", idle);
    let constrain = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<bool>(param_path!("geometry.constrain"))
    };
    assert_eq!(constrain(&rt), Some(false));
    assert_eq!(guide_count(&rt, id), 1, "the guide was applied first");
    assert!(rt.state.session.guides.edits.pending().is_none());
    tap(&mut rt, "undo");
    settle(&mut rt, "undo constrain", idle);
    assert_eq!((constrain(&rt), guide_count(&rt, id)), (Some(true), 1));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
}

#[test]
fn undo_during_a_guide_drag_keeps_the_guides_dropped() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let h = handle_centre(&rt, &crate::guided::keys::guide_handle(0));
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.guides.drag().is_some());
    rt.update(|s, tx| history::step(s, history::Dir::Undo, tx));
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.guides.edits.pending().is_none(),
        "the release staged nothing"
    );
    assert!(shown_guides(&rt, id).is_empty());
}

#[test]
fn the_done_footer_leaves_the_guided_rows_their_room_in_landscape() {
    let mut rt = opened_at((844.0, 390.0));
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let rows = element_rect(&rt, crate::chrome::keys::PANEL);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find(&done_key(id)).is_some());
    let with_done = element_rect(&rt, crate::chrome::keys::PANEL);
    assert!(
        (with_done[3] - rows[3]).abs() < 1.0,
        "the rows keep {rows:?}, not {with_done:?}"
    );
}

#[test]
fn a_drag_off_the_guides_adjusts_the_sliders() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide applied", idle);
    assert_eq!(guide_count(&rt, id), 1);
    assert!(
        !rt.state.session.guides.armed(),
        "drawing disarms Add guide"
    );
    let before = rt.state.find_instance(id).unwrap().params().clone();

    let r = element_rect(&rt, &crate::guided::keys::guide_canvas(id));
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
        rt.state.find_instance(id).unwrap().params(),
        &before,
        "the drag adjusted a slider"
    );
}

#[test]
fn scale_written_as_exactly_100_with_constrain_on_refits_even_mid_drag() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let scale = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("geometry.scale"))
            .unwrap()
    };
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("geometry.vertical"),
            30.0,
            Progress::Completed,
        )
    });
    let fit = scale(&rt);
    assert!(
        fit > 100.0,
        "Constrain crop is on by default and Vertical uncovers the crop: {fit}"
    );
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("geometry.scale"),
            100.0,
            Progress::GestureStep,
        )
    });
    assert_eq!(
        scale(&rt),
        fit,
        "a drag through exactly 100 refits to the fit"
    );
    let manual = rt
        .state
        .find_instance(id)
        .unwrap()
        .params()
        .at_as::<bool>(param_path!("geometry.scale_manual"));
    assert_eq!(manual, Some(false));
}

#[test]
fn losing_the_window_focus_mid_guide_drag_leaves_no_unsettled_pending_guide_and_no_half_gesture() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.3);
    settle(&mut rt, "a guide sketched and pending", idle);
    assert!(
        rt.state.session.guides.edits.pending().is_some(),
        "the sketched guide waits for Done"
    );
    tap(&mut rt, &crate::guided::keys::guide_add(id));
    rt.frame(0.0);
    let r = element_rect(&rt, &crate::guided::keys::guide_canvas(id));
    rt.pointer_down(r[0] + r[2] * 0.6, r[1] + r[3] * 0.4);
    rt.pointer_move(r[0] + r[2] * 0.7, r[1] + r[3] * 0.6);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.guides.drag().is_some(),
        "a second guide is being drawn"
    );
    rt.window_focus(false);
    rt.frame(0.0);
    assert!(
        rt.state.session.guides.edits.pending().is_none(),
        "no pending guide is left unsettled"
    );
    assert!(
        rt.state.session.guides.drag().is_none(),
        "no half guide drag is left"
    );
    assert!(
        !rt.state.session.doc.gesture_running(),
        "no half gesture is left"
    );
    assert_eq!(
        guide_count(&rt, id),
        1,
        "the sketched guide was applied and the half drawn one dropped"
    );
}
