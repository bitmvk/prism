//! Headless tests of renaming, driving the real app as `crate::tests` does.

use super::*;
use crate::history::{self, Dir};
use crate::masks::tests::{add, masks_panel, new_mask, settled};
use crate::tests::{element_rect, idle, opened, settle, tap};
use crate::{Seg, add_tool, value_entry};
use prism_core::edit::EditRecord;
use prism_core::tool::ToolId;
use rune::Runtime;

type Rt = Runtime<State>;

fn rec(rt: &Rt) -> &EditRecord {
    rt.state.rec.as_ref().unwrap()
}

fn name_of(rt: &Rt, id: InstanceId) -> Option<String> {
    rec(rt).find(id).and_then(|i| i.name.clone())
}

/// The text shown by element `key`'s first text descendant (its own text, if it has one).
fn shown_text(rt: &Rt, key: &str) -> Option<String> {
    let rect = element_rect(rt, key);
    rt.elements().into_iter().find_map(|e| {
        let r = e.rect;
        let inside = r[0] >= rect[0]
            && r[1] >= rect[1]
            && r[0] + r[2] <= rect[0] + rect[2] + 0.5
            && r[1] + r[3] <= rect[1] + rect[3] + 0.5;
        (inside && !e.exiting).then_some(e.text).flatten()
    })
}

/// Types `name` into the open rename dialog and presses OK.
fn rename_to(rt: &mut Rt, name: &str) {
    assert!(
        rt.find("rename-dialog").is_some(),
        "the rename dialog is open"
    );
    let name = name.to_string();
    rt.update(move |s, _| s.rename_text = TextEdit::new(name));
    tap(rt, "rename-ok");
    assert!(rt.state.rename.is_none(), "OK closes the dialog");
}

#[test]
fn a_stack_tool_renames_from_its_name_and_keeps_it_through_undo_and_save() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack[0].id();
    tap(&mut rt, "stack");
    assert_eq!(
        shown_text(&rt, &format!("rename-{}", id.0)).as_deref(),
        Some("Basic")
    );

    // Tapping the name opens the dialog, empty (the default shows as its placeholder).
    tap(&mut rt, &format!("rename-{}", id.0));
    assert_eq!(rt.state.rename, Some(id));
    assert_eq!(rt.state.rename_text.text, "");
    let steps = rt.state.history.len(Dir::Undo);
    rename_to(&mut rt, "  Warm look ");
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"), "trimmed");
    assert_eq!(rt.state.history.len(Dir::Undo), steps + 1, "one undo step");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        shown_text(&rt, &format!("rename-{}", id.0)).as_deref(),
        Some("Warm look")
    );

    // Saved only when set, and read back.
    let json = serde_json::to_string(rec(&rt)).unwrap();
    assert!(json.contains("\"name\":\"Warm look\""), "{json}");
    let back: EditRecord = serde_json::from_str(&json).unwrap();
    assert_eq!(back.find(id).unwrap().name.as_deref(), Some("Warm look"));

    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    assert_eq!(name_of(&rt, id), None, "undo takes the name back");
    rt.update(|s, tx| history::step(s, Dir::Redo, tx));
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"), "redo");

    // The dialog starts from the custom name; OK without a change adds no step.
    tap(&mut rt, &format!("rename-{}", id.0));
    assert_eq!(rt.state.rename_text.text, "Warm look");
    let steps = rt.state.history.len(Dir::Undo);
    tap(&mut rt, "rename-ok");
    assert_eq!(rt.state.history.len(Dir::Undo), steps);

    // Cancel writes nothing; an empty name goes back to the default.
    tap(&mut rt, &format!("rename-{}", id.0));
    rt.update(|s, _| s.rename_text = TextEdit::new("Other"));
    tap(&mut rt, "rename-cancel");
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"));
    tap(&mut rt, &format!("rename-{}", id.0));
    rename_to(&mut rt, "   ");
    assert_eq!(name_of(&rt, id), None);
    let json = serde_json::to_value(rec(&rt).find(id).unwrap()).unwrap();
    assert!(
        json.get("name").is_none(),
        "an unset name is not saved: {json}"
    );
}

#[test]
fn a_record_without_names_still_reads() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "render", idle);
    // A version 1 record: no `name` fields anywhere.
    let mut json: serde_json::Value = serde_json::to_value(rec(&rt)).unwrap();
    json["format_version"] = 1.into();
    let back: EditRecord = serde_json::from_value(json).unwrap();
    assert!(back.instances().iter().all(|i| i.name.is_none()));
    assert_eq!(rec(&rt).format_version, prism_core::edit::FORMAT_VERSION);
}

#[test]
fn a_mask_layer_renames_from_its_name_and_the_rest_of_the_row_opens_it() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| crate::masks::add_layer(s, &ToolId::new("builtin.mask.radial")));
    settled(&mut rt);
    let second = *crate::masks::tests::layer_ids(&rt.state).last().unwrap();
    assert_ne!(first, second);
    tap(&mut rt, "mask-layers");
    settled(&mut rt);
    assert!(rt.find(&format!("layer-open-{}", first.0)).is_some());

    // The name, inside the row's open button, renames.
    tap(&mut rt, &format!("rename-{}", first.0));
    assert_eq!(
        rt.state.rename,
        Some(first),
        "the name's own button took the tap"
    );
    rename_to(&mut rt, "Face");
    settled(&mut rt);
    assert_eq!(name_of(&rt, first).as_deref(), Some("Face"));
    assert_eq!(name_of(&rt, second), None);
    let other = shown_text(&rt, &format!("rename-{}", second.0)).unwrap_or_default();
    assert!(other.starts_with("Radial Gradient"), "{other}");

    // Off the name (its second line), the row still opens the layer.
    crate::masks::tests::tap_off_name(&mut rt, &format!("layer-open-{}", second.0));
    settled(&mut rt);
    assert_eq!(
        crate::panel_view(&rt.state),
        crate::PanelView::Layer(second)
    );
    assert_eq!(
        crate::instance_name(
            rt.state.engine.as_ref().unwrap(),
            rec(&rt),
            rec(&rt).find(first).unwrap()
        ),
        "Face",
        "the layer's panel header shows the name too"
    );
}

#[test]
fn a_mask_renames_from_the_masks_panel_and_an_empty_name_numbers_it_again() {
    let mut rt = opened();
    let a = new_mask(&mut rt);
    let b = new_mask(&mut rt);
    let mask_name = |rt: &Rt, id| {
        crate::masks::find_stack(&rec(rt).stack, id)
            .unwrap()
            .name
            .clone()
    };
    assert_eq!(mask_name(&rt, a), "Mask 1");
    assert_eq!(mask_name(&rt, b), "Mask 2");
    tap(&mut rt, &format!("rename-{}", a.0));
    assert_eq!(
        rt.state.rename_text.text, "Mask 1",
        "a mask starts from its name"
    );
    rename_to(&mut rt, "Sky");
    settled(&mut rt);
    assert_eq!(mask_name(&rt, a), "Sky");
    assert_eq!(
        shown_text(&rt, &format!("rename-{}", a.0)).as_deref(),
        Some("Sky")
    );

    // Empty: the first free number, which "Mask 1" is again.
    tap(&mut rt, &format!("rename-{}", a.0));
    rename_to(&mut rt, "");
    assert_eq!(mask_name(&rt, a), "Mask 1");

    // The mask screen's More menu opens the same dialog.
    tap(&mut rt, &format!("mask-edit-{}", b.0));
    settled(&mut rt);
    tap(&mut rt, "mask-more");
    tap(&mut rt, "mask-rename");
    assert_eq!(rt.state.rename, Some(b));
    rename_to(&mut rt, "Ground");
    assert_eq!(mask_name(&rt, b), "Ground");
    masks_panel(&mut rt);
}

#[test]
fn dialogs_with_a_text_field_stay_above_the_keyboard() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack[0].id();
    let window_h = 844.0;
    let keyboard = 330.0;
    rt.set_keyboard_inset(keyboard);

    rt.update(|s, _| {
        let field = value_entry::ValueField {
            id,
            path: vec![Seg::Key("tone".into()), Seg::Key("exposure".into())],
            label: "Exposure".into(),
            range: (-5.0, 5.0),
            units: value_entry::Units::of_slider(prism_core::params::Unit::Stops, (-5.0, 5.0), 0.0),
            whole: false,
        };
        value_entry::open(s, field, s.clock);
    });
    rt.frame(1.0 / 60.0);
    for key in ["value-entry-dialog", "value-entry-field", "value-entry-ok"] {
        let r = element_rect(&rt, key);
        assert!(
            r[1] + r[3] <= window_h - keyboard,
            "{key} is above the keyboard: {r:?}"
        );
        assert!(r[1] >= 0.0, "{key} is on screen: {r:?}");
    }
    tap(&mut rt, "value-entry-cancel");

    tap(&mut rt, "stack");
    tap(&mut rt, &format!("rename-{}", id.0));
    for key in ["rename-dialog", "rename-field", "rename-ok"] {
        let r = element_rect(&rt, key);
        assert!(
            r[1] + r[3] <= window_h - keyboard,
            "{key} is above the keyboard: {r:?}"
        );
    }

    // Without a keyboard the dialog is centred in the window again.
    rt.set_keyboard_inset(0.0);
    rt.frame(1.0 / 60.0);
    let r = element_rect(&rt, "rename-dialog");
    let mid = r[1] + r[3] * 0.5;
    assert!((mid - window_h * 0.5).abs() < 40.0, "centred: {r:?}");
}
