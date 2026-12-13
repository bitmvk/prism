use super::{AXIS_TRAVEL_PT, PICK_STEP_PT, collect, start};
use crate::Progress;
use crate::app_tests::{close_panel, element_rect, opened, tap};
use crate::history::{self, Dir};
use crate::masks::tests::{Rt, drag as drag_on, settled};
use crate::settings::PhotoDrag;
use crate::{
    DOUBLE_TAP_WINDOW_SECS, PanelView, crop_view, current_scalar, eyedropper, panel_view, set_param,
};

use prism_core::ParamPath;
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamSpec, ParamUnit};

fn tone(key: &str) -> ParamPath {
    param_path!("tone").clone().field(key)
}

fn open_id(rt: &Rt) -> InstanceId {
    match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("no tool panel open: {v:?}"),
    }
}

fn value(rt: &Rt, path: &ParamPath) -> f32 {
    current_scalar(&rt.state, open_id(rt), path).unwrap_or(0.0)
}

fn undo_steps(rt: &Rt) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn stage(rt: &Rt) -> ((f32, f32), f32) {
    let [x, y, w, h] = element_rect(rt, crate::stage::keys::PREVIEW);
    ((x + w * 0.5, y + h * 0.5), w)
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

#[test]
fn a_horizontal_drag_changes_the_first_slider_in_one_undo_step() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    let (zoom, pan) = (rt.state.zoom().zoom, rt.state.zoom().pan);

    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + w * 0.1, cy);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "adjust-value"), "the value shows while adjusting");
    assert!(!has(&rt, "adjust-pick"));
    rt.pointer_move(cx + w * 0.25 + AXIS_TRAVEL_PT, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + w * 0.25 + AXIS_TRAVEL_PT, cy);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);

    let exposure = value(&rt, &tone("exposure"));
    assert!((exposure - 2.5).abs() < 0.05, "exposure {exposure}");
    assert_eq!(undo_steps(&rt), 1, "one drag, one undo step");
    assert!(
        !has(&rt, "adjust-value"),
        "the overlay leaves with the finger"
    );
    assert_eq!(
        (rt.state.zoom().zoom, rt.state.zoom().pan),
        (zoom, pan),
        "no pan"
    );
    assert!(
        !rt.state.session.stage.chrome_hidden && !rt.state.session.taps.chrome_toggle_asked(),
        "a drag is not a tap"
    );

    drag_on(&mut rt, (cx, cy), (cx - w * 0.5 - AXIS_TRAVEL_PT, cy));
    settled(&mut rt);
    let exposure = value(&rt, &tone("exposure"));
    assert!((exposure + 2.5).abs() < 0.05, "exposure {exposure}");
    assert_eq!(undo_steps(&rt), 2);
}

#[test]
fn a_vertical_drag_picks_the_slider_the_next_drag_changes() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);

    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx, cy - AXIS_TRAVEL_PT - 1.0);
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, "adjust-pick"),
        "the slider list shows while picking"
    );
    rt.pointer_move(cx, cy - AXIS_TRAVEL_PT - 2.0 * PICK_STEP_PT - 4.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx, cy - AXIS_TRAVEL_PT - 2.0 * PICK_STEP_PT - 4.0);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, "adjust-pick"));
    assert_eq!(undo_steps(&rt), 0, "picking edits nothing");
    assert!(
        rt.state.session.doc.rec().unwrap().stack().is_empty(),
        "picking leaves a pending tool pending"
    );

    drag_on(&mut rt, (cx, cy), (cx + w * 0.1 + AXIS_TRAVEL_PT, cy));
    settled(&mut rt);
    let highlights = value(&rt, &tone("highlights"));
    assert!((highlights - 20.0).abs() < 0.5, "highlights {highlights}");
    assert_eq!(value(&rt, &tone("exposure")), 0.0);
    assert_eq!(value(&rt, &tone("contrast")), 0.0);
    assert_eq!(undo_steps(&rt), 1);
}

#[test]
fn zoomed_drags_adjust_or_pan_by_the_setting() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(3.0, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(by_hand.transform(), s.view_how_now());
        }
    });
    settled(&mut rt);
    let ((cx, cy), w) = stage(&rt);
    let pan = rt.state.zoom().pan;

    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert!(value(&rt, &tone("exposure")) > 0.5);
    assert_eq!(rt.state.zoom().pan, pan, "no pan");

    rt.update(|s, _| {
        s.lib.show(crate::library_ui::Screen::Settings);
        s.lib.settings.page = Some("general");
    });
    rt.frame(1.0 / 60.0);
    tap(&mut rt, crate::settings_ui::keys::SETTING_GESTURE);
    tap(&mut rt, "setting-gesture-1");
    assert_eq!(rt.state.settings.photo_drag, PhotoDrag::AdjustWhenNotZoomed);
    rt.update(|s, _| s.lib.show(crate::library_ui::Screen::Editor));
    settled(&mut rt);
    let before = value(&rt, &tone("exposure"));
    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert_eq!(value(&rt, &tone("exposure")), before, "no adjustment");
    assert!(rt.state.zoom().pan.x > pan.x + 1.0, "panned");
}

#[test]
fn no_adjustment_without_a_slider_panel_or_while_the_photo_takes_input() {
    let mut rt = opened();
    let ((cx, cy), w) = stage(&rt);

    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());

    tap(&mut rt, "tool-builtin.geometry");
    settled(&mut rt);
    assert!(crop_view(&rt.state).is_some());
    assert!(!start(&mut rt.state));

    close_panel_and_open_tone(&mut rt);
    rt.state.session.stage.chrome_hidden = true;
    assert!(!start(&mut rt.state));
    rt.state.session.stage.chrome_hidden = false;

    tap(&mut rt, "tool-builtin.white_balance");
    let id = open_id(&rt);
    tap(
        &mut rt,
        &crate::eyedropper::keys::button(id, crate::eyedropper::keys::HOOK_PICK),
    );
    assert!(eyedropper::any_armed(&rt.state));
    assert!(!start(&mut rt.state));
}

fn close_panel_and_open_tone(rt: &mut Rt) {
    close_panel(rt);
    tap(rt, "tool-builtin.tone");
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
}

#[test]
fn undo_mid_drag_puts_the_value_back() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert!(value(&rt, &tone("exposure")) > 0.5);
    assert_eq!(undo_steps(&rt), 1);

    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + w * 0.3, cy);
    rt.frame(1.0 / 60.0);
    assert!(crate::photo_adjust::active(&rt.state));
    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(cx + w * 0.3, cy);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!crate::photo_adjust::active(&rt.state));
    assert_eq!(
        value(&rt, &tone("exposure")),
        0.0,
        "the drag was cancelled, then the step before it undone"
    );
    assert_eq!(undo_steps(&rt), 0);
    assert_eq!(rt.state.session.doc.history().len(Dir::Redo), 1);
}

#[test]
fn a_second_finger_is_ignored_while_adjusting() {
    use rune::TouchPhase;
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    let (zoom, pan) = (rt.state.zoom().zoom, rt.state.zoom().pan);
    rt.frame(0.0);
    rt.touch(1, TouchPhase::Started, cx, cy, 0.0);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL_PT + 1.0, cy, 0.02);
    rt.frame(1.0 / 60.0);
    rt.touch(
        1,
        TouchPhase::Moved,
        cx + AXIS_TRAVEL_PT + w * 0.1,
        cy,
        0.04,
    );
    rt.frame(1.0 / 60.0);
    assert!(crate::photo_adjust::active(&rt.state));

    rt.touch(2, TouchPhase::Started, cx - 60.0, cy + 40.0, 0.06);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Moved, cx - 140.0, cy + 90.0, 0.08);
    rt.touch(
        1,
        TouchPhase::Moved,
        cx + AXIS_TRAVEL_PT + w * 0.2,
        cy,
        0.09,
    );
    rt.frame(1.0 / 60.0);
    assert!(crate::photo_adjust::active(&rt.state), "still adjusting");
    let exposure = value(&rt, &tone("exposure"));
    assert!(
        (exposure - 2.0).abs() < 0.05,
        "follows finger 1: {exposure}"
    );
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL_PT + w * 0.3, cy, 0.1);
    rt.frame(1.0 / 60.0);
    rt.touch(
        1,
        TouchPhase::Ended,
        cx + AXIS_TRAVEL_PT + w * 0.3,
        cy,
        0.12,
    );
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Moved, cx - 40.0, cy, 0.14);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, cx - 40.0, cy, 0.16);
    settled(&mut rt);
    let exposure = value(&rt, &tone("exposure"));
    assert!((exposure - 3.0).abs() < 0.05, "exposure {exposure}");
    assert_eq!(
        (rt.state.zoom().zoom, rt.state.zoom().pan),
        (zoom, pan),
        "no zoom or pan"
    );
    assert_eq!(undo_steps(&rt), 1);
    assert!(!rt.state.session.doc.history().in_gesture());
}

#[test]
fn a_drag_back_to_its_start_still_closes_its_undo_step() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + AXIS_TRAVEL_PT + 1.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + AXIS_TRAVEL_PT + w * 0.2, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + AXIS_TRAVEL_PT, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + AXIS_TRAVEL_PT, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.session.doc.history().in_gesture(),
        "the drag's step is closed"
    );
    assert!(value(&rt, &tone("exposure")).abs() < 1e-4);

    let before = undo_steps(&rt);
    let id = open_id(&rt);
    rt.update(|s, _| set_param(s, id, &tone("contrast"), 30.0, Progress::Completed));
    rt.frame(0.05);
    assert_eq!(undo_steps(&rt), before + 1);
    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert_eq!(value(&rt, &tone("contrast")), 0.0);
    assert!(value(&rt, &tone("exposure")).abs() < 1e-4);
}

#[test]
fn a_slightly_diagonal_horizontal_drag_changes_the_value() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + 8.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + 40.0, cy + 16.0);
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "adjust-pick"));
    assert!(has(&rt, "adjust-value"));
    rt.pointer_move(cx + 40.0 + w * 0.2, cy + 24.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + 40.0 + w * 0.2, cy + 24.0);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(value(&rt, &tone("exposure")) > 1.5);
    assert_eq!(value(&rt, &tone("contrast")), 0.0);
}

#[test]
fn a_tool_that_opts_out_is_not_adjusted_from_the_photo() {
    let mut rt = opened();
    let mut def = crate::app_tests::test_tool("test.no_drag", vec![float_spec("amount")]);
    def.gesture = false;
    let tool = def.id.clone();
    rt.state
        .engine
        .put(crate::app_tests::keyed_engine_with(vec![def]));
    rt.update(|s, _| crate::tap_tool(s, &tool));
    settled(&mut rt);
    open_id(&rt);
    let ((cx, cy), w) = stage(&rt);
    drag_on(&mut rt, (cx, cy), (cx + w * 0.3, cy));
    settled(&mut rt);
    assert!(!has(&rt, "adjust-value"));
    assert_eq!(undo_steps(&rt), 0);
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
}

fn float_spec(key: &str) -> ParamSpec {
    ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    }
}

#[test]
fn only_float_sliders_that_did_not_opt_out_take_part() {
    let float = float_spec;
    let mut hidden = float("hidden");
    hidden.hidden = true;
    let mut out_opt = float("opted_out");
    out_opt.gesture = false;
    let group = ParamSpec {
        key: "group".into(),
        label: "Group".into(),
        kind: ParamKind::Struct {
            fields: vec![float("inner"), out_opt.clone()],
        },
        hidden: false,
        gesture: true,
    };
    let list = ParamSpec {
        key: "bands".into(),
        label: "Bands".into(),
        kind: ParamKind::List {
            item: Box::new(ParamKind::Struct {
                fields: vec![float("in_list")],
            }),
            default_len: 2,
            max_len: None,
        },
        hidden: false,
        gesture: true,
    };
    let wheel = ParamSpec {
        key: "wheel".into(),
        label: "Wheel".into(),
        kind: ParamKind::Wheel {
            default: Default::default(),
        },
        hidden: false,
        gesture: true,
    };
    let specs = [float("a"), hidden, out_opt, group, list, wheel];
    let mut found = Vec::new();
    collect(&specs, None, &mut found);
    let paths: Vec<String> = found.iter().map(|s| s.path.to_string()).collect();
    assert_eq!(paths, ["a", "group.inner"]);
}
