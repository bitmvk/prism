use super::*;
use crate::app_tests::{
    element_rect, idle, opened_then_switched_to, settle, tap, texts, toast_text,
};
use crate::history::Dir;
use crate::params::Field;
use crate::snapshots_ui::keys;
use crate::variations::Variation;
use crate::{Layout, PanelView, Progress, panel_view, presets_ui};
use prism_core::ParamPath;
use prism_core::edit::InstanceId;
use prism_core::tool::ToolId;
use rune::Runtime;

const TONE: &str = "bitmvk.tone";

fn app(layout: Layout) -> Runtime<State> {
    opened_then_switched_to(layout.window_size(), layout)
}

fn at_rest(rt: &mut Runtime<State>) {
    settle(rt, "the app at rest", idle);
}

fn exposure() -> Field {
    Field::param(ParamPath::key("tone").field("exposure"))
}

fn add_tone(rt: &mut Runtime<State>, ev: f32) -> InstanceId {
    rt.update(|s, _| crate::add_tool(s, &ToolId::new(TONE)));
    let id = rt.state.open_tool_id().expect("the added tool is open");
    set_exposure(rt, id, ev);
    rt.update(|s, _| s.close_panels());
    at_rest(rt);
    id
}

fn set_exposure(rt: &mut Runtime<State>, id: InstanceId, ev: f32) {
    rt.update(|s, _| crate::set_param(s, id, exposure(), ev, Progress::Completed));
    at_rest(rt);
}

fn exposure_of(rt: &Runtime<State>, id: InstanceId) -> Option<f32> {
    crate::current_scalar(&rt.state, id, exposure())
}

fn undo_steps(rt: &Runtime<State>) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn rec(rt: &Runtime<State>) -> &EditRecord {
    rt.state.session.doc.rec().expect("a photo is open")
}

fn names(rt: &Runtime<State>) -> Vec<&str> {
    rec(rt).snapshots().iter().map(|s| s.name()).collect()
}

fn save(rt: &mut Runtime<State>) -> SnapshotId {
    tap(rt, crate::save_menu::keys::BUTTON);
    tap(rt, keys::SAVE);
    rec(rt).snapshots().last().expect("it was saved").id()
}

fn show_the_snapshots(rt: &mut Runtime<State>) {
    if rt.state.layout == Layout::Phone {
        rt.update(|s, _| crate::chrome::tap_stack(s));
        at_rest(rt);
        tap(rt, &keys::tab(StackTab::Snapshots));
    }
    at_rest(rt);
}

#[test]
fn saving_names_the_snapshot_and_neither_redraws_the_photo_nor_adds_an_undo_step() {
    let mut rt = app(Layout::Phone);
    add_tone(&mut rt, 1.0);
    let (drawn, steps) = (rt.state.session.doc.drawn_version(), undo_steps(&rt));
    save(&mut rt);
    assert_eq!(toast_text(&rt.state), "Snapshot 1 saved");
    let second = save(&mut rt);
    assert_eq!(names(&rt), ["Snapshot 1", "Snapshot 2"]);
    assert_eq!(rt.state.session.doc.drawn_version(), drawn);
    assert_eq!(undo_steps(&rt), steps);

    rt.update(|s, _| rename(s, second, "Snapshot 7".into()));
    save(&mut rt);
    assert_eq!(names(&rt), ["Snapshot 1", "Snapshot 7", "Snapshot 8"]);
}

fn going_back_is_one_undo_step_and_every_snapshot_stays(layout: Layout) {
    let mut rt = app(layout);
    let id = add_tone(&mut rt, 1.0);
    let first = save(&mut rt);
    set_exposure(&mut rt, id, -2.0);
    save(&mut rt);
    show_the_snapshots(&mut rt);
    let steps = undo_steps(&rt);

    tap(&mut rt, &keys::snapshot(first));
    at_rest(&mut rt);
    assert_eq!(exposure_of(&rt, id), Some(1.0));
    assert_eq!(undo_steps(&rt), steps + 1);
    let labels = crate::history::labels(&rt.state).done.clone();
    assert!(
        labels.iter().any(|l| l == "Restore Snapshot 1"),
        "{labels:?}"
    );

    tap(&mut rt, &keys::snapshot(first));
    at_rest(&mut rt);
    assert_eq!(undo_steps(&rt), steps + 1, "it is already what is shown");

    save(&mut rt);
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    at_rest(&mut rt);
    assert_eq!(exposure_of(&rt, id), Some(-2.0));
    assert_eq!(names(&rt), ["Snapshot 1", "Snapshot 2", "Snapshot 3"]);
    rt.update(|s, tx| crate::history::step(s, Dir::Redo, tx));
    at_rest(&mut rt);
    assert_eq!(exposure_of(&rt, id), Some(1.0));
}

#[test]
fn going_back_on_the_phone() {
    going_back_is_one_undo_step_and_every_snapshot_stays(Layout::Phone);
}

#[test]
fn going_back_on_the_desktop() {
    going_back_is_one_undo_step_and_every_snapshot_stays(Layout::Desktop);
}

#[test]
fn the_menu_renames_and_deletes_and_deleting_asks_first() {
    let mut rt = app(Layout::Phone);
    add_tone(&mut rt, 1.0);
    let id = save(&mut rt);
    show_the_snapshots(&mut rt);

    tap(&mut rt, &keys::more(id));
    at_rest(&mut rt);
    tap(&mut rt, keys::RENAME);
    rt.update(|s, _| s.lib.settings.field = rune::TextEdit::new("Before the crop"));
    tap(&mut rt, crate::shelf_ui::keys::OK);
    at_rest(&mut rt);
    assert_eq!(names(&rt), ["Before the crop"]);
    assert_eq!(rt.state.snapshots.asked_about, None);

    tap(&mut rt, &keys::more(id));
    at_rest(&mut rt);
    tap(&mut rt, keys::DELETE);
    at_rest(&mut rt);
    assert_eq!(names(&rt), ["Before the crop"], "it asks first");
    tap(&mut rt, keys::DELETE_OK);
    at_rest(&mut rt);
    assert!(names(&rt).is_empty());
    let shown = texts(&rt);
    assert!(
        shown.iter().any(|t| t.starts_with("No snapshots yet.")),
        "{shown:?}"
    );
}

#[test]
fn a_snapshots_picture_shows_the_edit_it_was_saved_with() {
    let mut rt = app(Layout::Phone);
    let id = add_tone(&mut rt, 2.0);
    let bright = save(&mut rt);
    set_exposure(&mut rt, id, -3.0);
    let dark = save(&mut rt);
    show_the_snapshots(&mut rt);
    let brightness = |rt: &Runtime<State>, id| {
        let picture = rt.state.picture_of(Variation::Snapshot(id));
        picture.with_rgba(|_, _, rgba| rgba.iter().map(|v| u64::from(*v)).sum::<u64>())
    };
    crate::app_tests::settle_until(&mut rt, "both pictures", |rt| {
        brightness(rt, bright).is_some() && brightness(rt, dark).is_some()
    });
    assert!(brightness(&rt, bright) > brightness(&rt, dark));
}

#[test]
fn opening_the_stack_starts_on_the_stack_tab() {
    let mut rt = app(Layout::Phone);
    show_the_snapshots(&mut rt);
    assert_eq!(rt.state.snapshots.tab, StackTab::Snapshots);
    rt.update(|s, _| s.close_panels());
    rt.update(|s, _| crate::chrome::tap_stack(s));
    assert_eq!(rt.state.snapshots.tab, StackTab::Stack);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
}

#[test]
fn resetting_the_stack_from_the_menu_is_one_undo_step_that_keeps_the_snapshots() {
    use crate::save_menu::keys::{BUTTON, RESET_STACK};
    for layout in [Layout::Phone, Layout::Desktop] {
        let mut rt = app(layout);
        let tapped = |rt: &mut Runtime<State>| {
            tap(rt, BUTTON);
            at_rest(rt);
            tap(rt, RESET_STACK);
            at_rest(rt);
        };
        let untouched = undo_steps(&rt);
        tapped(&mut rt);
        assert_eq!(undo_steps(&rt), untouched, "{layout:?}: nothing to reset");
        rt.key(rune::KeyEvent::from(rune::Key::Escape));

        let id = add_tone(&mut rt, 1.0);
        save(&mut rt);
        rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.vignette")));
        at_rest(&mut rt);
        let steps = undo_steps(&rt);
        tapped(&mut rt);
        assert!(rec(&rt).stack().is_empty(), "{layout:?}");
        assert_eq!(names(&rt), ["Snapshot 1"]);
        assert_eq!(undo_steps(&rt), steps + 1);
        let labels = crate::history::labels(&rt.state).done.clone();
        assert_eq!(labels.last().map(String::as_str), Some("Reset stack"));

        rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
        at_rest(&mut rt);
        assert_eq!(rec(&rt).stack().len(), 2, "{layout:?}");
        assert_eq!(exposure_of(&rt, id), Some(1.0));
    }
}

#[test]
fn both_saves_are_in_one_menu_that_is_not_offered_while_masks_are_open() {
    for layout in [Layout::Phone, Layout::Desktop] {
        let mut rt = app(layout);
        let saves = [keys::SAVE, presets_ui::keys::SAVE_AS_PRESET];
        let shown = |rt: &Runtime<State>| {
            saves.map(|key| {
                let shown = rt.elements();
                (shown.iter()).any(|e| e.key.as_deref() == Some(key) && !e.exiting)
            })
        };
        assert_eq!(shown(&rt), [false, false], "{layout:?}");
        tap(&mut rt, crate::save_menu::keys::BUTTON);
        at_rest(&mut rt);
        assert_eq!(shown(&rt), [true, true], "{layout:?}");
        let button = element_rect(&rt, crate::save_menu::keys::BUTTON);
        let menu = element_rect(&rt, crate::save_menu::keys::MENU);
        let gap = menu[1] - (button[1] + button[3]);
        assert!(
            (0.0..=8.0).contains(&gap),
            "{layout:?}: it hangs {gap} below"
        );
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        at_rest(&mut rt);
        assert_eq!(shown(&rt), [false, false], "{layout:?}");
        rt.update(|s, _| crate::masks::enter(s, None));
        at_rest(&mut rt);
        assert!(!crate::save_menu::is_offered(&rt.state), "{layout:?}");
    }
}
