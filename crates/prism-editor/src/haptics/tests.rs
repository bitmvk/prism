use super::*;
use crate::app_tests::{idle, open_via, opened, photo_png2, settle, tap};
use crate::masks::tests::Rt;
use crate::params::{param_key, set_param};
use crate::{Progress, ToastKind, widgets};
use prism_core::params::ParamPath;
use prism_core::tool::ToolId;

const TAP: Haptic = Haptic::Impact(ImpactStrength::Light);
const TICK: Haptic = Haptic::Selection;

fn opened_with_tool(tool: &str) -> (Rt, InstanceId) {
    let mut rt = opened();
    rt.update(|s, _| crate::add_tool(s, &ToolId::new(tool)));
    settle(&mut rt, "the tool", idle);
    rt.frame(1.0);
    rt.take_haptics();
    let id = rt.state.open_committed_tool().unwrap();
    (rt, id)
}

fn felt_after_a_tap(rt: &mut Rt, key: &str) -> Vec<Haptic> {
    tap(rt, key);
    settle(rt, "the tap", idle);
    rt.take_haptics()
}

#[test]
fn a_choice_an_undo_and_a_toggle_are_each_felt_once() {
    let (mut rt, id) = opened_with_tool("bitmvk.hsl");
    let green = widgets::band_swatch_key(id, &ParamPath::key("bands"), 3);
    assert_eq!(felt_after_a_tap(&mut rt, &green), [TAP]);
    assert_eq!(felt_after_a_tap(&mut rt, &green), [], "already chosen");
    rt.update(|s, _| crate::toggle_entry(s, id));
    settle(&mut rt, "turned off", idle);
    assert_eq!(rt.take_haptics(), [TAP]);
    assert_eq!(felt_after_a_tap(&mut rt, "undo"), [TAP]);
}

#[test]
fn a_slider_ticks_only_where_it_passes_its_default_or_reaches_an_end() {
    let (mut rt, id) = opened_with_tool("bitmvk.tone");
    let exposure = ParamPath::parse("tone.exposure").unwrap();
    rt.update(|s, _| set_param(s, id, &exposure, 1.0, Progress::Completed));
    settle(&mut rt, "the exposure", idle);
    rt.take_haptics();
    let felt_dragged_to = |rt: &mut Rt, to: f32| {
        rt.update(|s, _| {
            s.drag_moved.insert("test".into());
            set_param(s, id, &exposure, to, Progress::GestureStep);
        });
        rt.frame(0.05);
        rt.take_haptics()
    };
    assert_eq!(felt_dragged_to(&mut rt, 0.5), []);
    assert_eq!(felt_dragged_to(&mut rt, -0.1), [TICK], "past the default");
    assert_eq!(felt_dragged_to(&mut rt, -0.6), []);
    assert_eq!(felt_dragged_to(&mut rt, -5.0), [TICK], "at the end");
    rt.update(|s, _| {
        s.drag_moved.clear();
        set_param(s, id, &exposure, -4.0, Progress::Completed);
    });
    settle(&mut rt, "let go", idle);
    assert_eq!(rt.take_haptics(), [], "letting go");
    assert!(rt.find(&param_key(id, &exposure)).is_some());
}

#[test]
fn an_error_is_felt_as_one_and_opening_a_photo_is_not_felt() {
    let mut rt = opened();
    rt.take_haptics();
    open_via(&mut rt, "two.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        idle(s) && s.session.photo.name == "two.png"
    });
    assert_eq!(rt.take_haptics(), []);
    rt.update(|s, _| s.toast_what_happened("It broke", ToastKind::Error));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.take_haptics(), [Haptic::Notify(HapticOutcome::Error)]);
}

#[test]
fn a_landmark_is_passed_once_and_left_quietly() {
    let ends = [-1.0, 0.0, 1.0];
    assert!(moved_past_one(0.2, -0.2, &ends));
    assert!(moved_past_one(0.2, 0.0, &ends));
    assert!(!moved_past_one(0.0, -0.2, &ends));
    assert!(!moved_past_one(0.2, 0.4, &ends));
    assert!(moved_past_one(0.4, 1.0, &ends));
    assert!(!moved_past_one(1.0, 1.0, &ends));
}

#[test]
fn a_carried_row_is_felt_when_picked_up_at_each_slot_and_when_dropped() {
    let (mut rt, _) = opened_with_tool("bitmvk.tone");
    for _ in 0..2 {
        rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.vignette")));
    }
    settle(&mut rt, "three tools", idle);
    crate::app_tests::toggle_stack(&mut rt);
    settle(&mut rt, "the stack", idle);
    rt.frame(1.0);
    rt.take_haptics();
    let top = rt.state.session.doc.rec().unwrap().stack().last().unwrap();
    let (x, y) = (rt.find(&crate::stack_panel::keys::drag(top.id()))).unwrap();
    rt.pointer_down(x, y);
    for step in 1..=20 {
        rt.pointer_move(x, y + step as f32 * 4.0);
        rt.frame(0.05);
    }
    let picked_up = Haptic::Impact(ImpactStrength::Heavy);
    let felt = rt.take_haptics();
    assert_eq!(felt[0], picked_up);
    assert!(
        felt.len() > 1 && felt[1..].iter().all(|f| *f == TICK),
        "{felt:?}"
    );
    rt.pointer_up(x, y + 80.0);
    settle(&mut rt, "the drop", idle);
    assert_eq!(rt.take_haptics(), [TAP]);
}
