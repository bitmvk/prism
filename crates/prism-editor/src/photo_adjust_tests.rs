//! Headless tests of dragging on the photo to adjust the open tool.

use super::{AXIS_TRAVEL, PICK_STEP, collect, start};
use crate::history::{self, Dir};
use crate::masks::tests::{Rt, drag as drag_on, settled};
use crate::settings::PhotoDrag;
use crate::tests::{close_panel, element_rect, opened, tap};
use crate::{
    DOUBLE_TAP_WINDOW_SECS, PanelView, Quality, Seg, crop_view, current_scalar, eyedropper,
    panel_view, seg_path, set_param,
};

use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamSpec, Unit};

fn tone(key: &str) -> [Seg; 2] {
    [Seg::Key("tone".into()), Seg::Key(key.into())]
}

/// The instance the open panel edits.
fn open_id(rt: &Rt) -> InstanceId {
    match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("no tool panel open: {v:?}"),
    }
}

fn value(rt: &Rt, path: &[Seg]) -> f32 {
    current_scalar(&rt.state, open_id(rt), path).unwrap_or(0.0)
}

fn undo_steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
}

/// The preview's centre and width.
fn stage(rt: &Rt) -> ((f32, f32), f32) {
    let [x, y, w, h] = element_rect(rt, "preview");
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
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);

    // Mid-drag: the value shows over the photo.
    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + w * 0.1, cy);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "adjust-value"), "the value shows while adjusting");
    assert!(!has(&rt, "adjust-pick"));
    rt.pointer_move(cx + w * 0.25 + AXIS_TRAVEL, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + w * 0.25 + AXIS_TRAVEL, cy);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);

    // A quarter of the stage's width past the axis decision is a quarter of Exposure's -5..5
    // range.
    let exposure = value(&rt, &tone("exposure"));
    assert!((exposure - 2.5).abs() < 0.05, "exposure {exposure}");
    assert_eq!(undo_steps(&rt), 1, "one drag, one undo step");
    assert!(
        !has(&rt, "adjust-value"),
        "the overlay leaves with the finger"
    );
    assert_eq!(
        (rt.state.zoom.zoom, rt.state.zoom.pan),
        (zoom, pan),
        "no pan"
    );
    assert!(
        !rt.state.chrome_hidden && rt.state.pending_chrome_toggle.is_none(),
        "a drag is not a tap"
    );

    // Dragging left lowers it again, as its own step.
    drag_on(&mut rt, (cx, cy), (cx - w * 0.5 - AXIS_TRAVEL, cy));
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

    // Two slider rows down, finger going up (a scroll): Exposure → Contrast → Highlights.
    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx, cy - AXIS_TRAVEL - 1.0);
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, "adjust-pick"),
        "the slider list shows while picking"
    );
    rt.pointer_move(cx, cy - AXIS_TRAVEL - 2.0 * PICK_STEP - 4.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx, cy - AXIS_TRAVEL - 2.0 * PICK_STEP - 4.0);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!has(&rt, "adjust-pick"));
    assert_eq!(undo_steps(&rt), 0, "picking edits nothing");
    assert!(
        rt.state.rec.as_ref().unwrap().stack.is_empty(),
        "picking leaves a pending tool pending"
    );

    drag_on(&mut rt, (cx, cy), (cx + w * 0.1 + AXIS_TRAVEL, cy));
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
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
    });
    settled(&mut rt);
    let ((cx, cy), w) = stage(&rt);
    let pan = rt.state.zoom.pan;

    // Default: one finger adjusts even when zoomed (two fingers pan).
    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert!(value(&rt, &tone("exposure")) > 0.5);
    assert_eq!(rt.state.zoom.pan, pan, "no pan");

    // "Adjust only when not zoomed", chosen on the Settings screen: one finger pans once
    // zoomed.
    rt.update(|s, _| {
        s.lib.screen = crate::library_ui::Screen::Settings;
        s.lib.settings.page = Some("general");
    });
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "setting-gesture");
    tap(&mut rt, "setting-gesture-1");
    assert_eq!(rt.state.settings.photo_drag, PhotoDrag::AdjustWhenNotZoomed);
    rt.update(|s, _| s.lib.screen = crate::library_ui::Screen::Editor);
    settled(&mut rt);
    let before = value(&rt, &tone("exposure"));
    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert_eq!(value(&rt, &tone("exposure")), before, "no adjustment");
    assert!(rt.state.zoom.pan[0] > pan[0] + 1.0, "panned");
}

#[test]
fn no_adjustment_without_a_slider_panel_or_while_the_photo_takes_input() {
    let mut rt = opened();
    let ((cx, cy), w) = stage(&rt);

    // No panel: nothing to adjust.
    drag_on(&mut rt, (cx, cy), (cx + w * 0.2, cy));
    settled(&mut rt);
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());

    // Crop & Rotate owns the photo's drags.
    tap(&mut rt, "tool-builtin.geometry");
    settled(&mut rt);
    assert!(crop_view(&rt.state).is_some());
    assert!(!start(&mut rt.state));

    // Hidden controls: one finger pans and zooms only.
    close_panel_and_open_tone(&mut rt);
    rt.state.chrome_hidden = true;
    assert!(!start(&mut rt.state));
    rt.state.chrome_hidden = false;

    // An armed eyedropper takes the photo's input.
    tap(&mut rt, "tool-builtin.white_balance");
    let id = open_id(&rt);
    tap(&mut rt, &format!("eyedropper-{}-neutral", id.0));
    assert!(eyedropper::any_armed(&rt.state));
    assert!(!start(&mut rt.state));
}

fn close_panel_and_open_tone(rt: &mut Rt) {
    close_panel(rt);
    tap(rt, "tool-builtin.tone");
    // Let any pending tap toggle run out.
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
    assert!(rt.state.photo_adjust.active());
    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    for _ in 0..6 {
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(cx + w * 0.3, cy);
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert!(!rt.state.photo_adjust.active());
    // The drag was cancelled, then the step before it undone.
    assert_eq!(value(&rt, &tone("exposure")), 0.0);
    assert_eq!(undo_steps(&rt), 0);
    assert_eq!(rt.state.history.len(Dir::Redo), 1);
}

#[test]
fn a_second_finger_is_ignored_while_adjusting() {
    use rune::TouchPhase;
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);
    rt.frame(0.0);
    rt.touch(1, TouchPhase::Started, cx, cy, 0.0);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL + 1.0, cy, 0.02);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL + w * 0.1, cy, 0.04);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.photo_adjust.active());

    // A second finger lands and spreads as for a pinch; the first keeps adjusting.
    rt.touch(2, TouchPhase::Started, cx - 60.0, cy + 40.0, 0.06);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Moved, cx - 140.0, cy + 90.0, 0.08);
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL + w * 0.2, cy, 0.09);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.photo_adjust.active(), "still adjusting");
    let exposure = value(&rt, &tone("exposure"));
    assert!(
        (exposure - 2.0).abs() < 0.05,
        "follows finger 1: {exposure}"
    );
    rt.touch(1, TouchPhase::Moved, cx + AXIS_TRAVEL + w * 0.3, cy, 0.1);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Ended, cx + AXIS_TRAVEL + w * 0.3, cy, 0.12);
    rt.frame(1.0 / 60.0);
    // The second finger moving on alone pans nothing either.
    rt.touch(2, TouchPhase::Moved, cx - 40.0, cy, 0.14);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, cx - 40.0, cy, 0.16);
    settled(&mut rt);
    let exposure = value(&rt, &tone("exposure"));
    assert!((exposure - 3.0).abs() < 0.05, "exposure {exposure}");
    assert_eq!(
        (rt.state.zoom.zoom, rt.state.zoom.pan),
        (zoom, pan),
        "no zoom or pan"
    );
    assert_eq!(undo_steps(&rt), 1);
    assert!(!rt.state.history.in_gesture());
}

#[test]
fn a_drag_back_to_its_start_still_closes_its_undo_step() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let ((cx, cy), w) = stage(&rt);
    rt.frame(0.0);
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + AXIS_TRAVEL + 1.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx + AXIS_TRAVEL + w * 0.2, cy);
    rt.frame(1.0 / 60.0);
    // Back to where the value started.
    rt.pointer_move(cx + AXIS_TRAVEL, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + AXIS_TRAVEL, cy);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.history.in_gesture(), "the drag's step is closed");
    assert!(value(&rt, &tone("exposure")).abs() < 1e-4);

    // An edit right after is a step of its own.
    let before = undo_steps(&rt);
    let id = open_id(&rt);
    rt.update(|s, _| set_param(s, id, &tone("contrast"), 30.0, Quality::Final));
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
    // A steep first sample, short of deciding the axis.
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
    let mut def = crate::tests::test_tool("test.no_drag", vec![float_spec("amount")]);
    def.gesture = false;
    let tool = def.id.clone();
    rt.state.engine = Some(crate::tests::engine_with(vec![def]));
    rt.update(|s, _| crate::tap_tool(s, &tool));
    settled(&mut rt);
    open_id(&rt);
    let ((cx, cy), w) = stage(&rt);
    drag_on(&mut rt, (cx, cy), (cx + w * 0.3, cy));
    settled(&mut rt);
    assert!(!has(&rt, "adjust-value"));
    assert_eq!(undo_steps(&rt), 0);
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
}

fn float_spec(key: &str) -> ParamSpec {
    ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            soft: None,
            unit: Unit::None,
        },
        group: None,
        hidden: false,
        gesture: true,
    }
}

/// Which sliders take part: floats (also in structs), not hidden ones, not ones that opt out,
/// never list items or other kinds.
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
        group: None,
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
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let wheel = ParamSpec {
        key: "wheel".into(),
        label: "Wheel".into(),
        kind: ParamKind::Wheel {
            default: Default::default(),
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let specs = [float("a"), hidden, out_opt, group, list, wheel];
    let mut found = Vec::new();
    collect(&specs, &[], &mut found);
    let paths: Vec<String> = found.iter().map(|s| seg_path(&s.path)).collect();
    assert_eq!(paths, ["a", "group.inner"]);
}
