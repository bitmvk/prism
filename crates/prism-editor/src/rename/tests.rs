use super::*;
use crate::app_tests::{element_rect, idle, opened, opened_at, settle, tap, toggle_stack};
use crate::history::{self, Dir};
use crate::masks::MaskNames;
use crate::masks::tests::{add, adjust, done, new_mask, settled, tap_off_name};
use crate::{Field, PanelView, add_tool, value_entry};
use prism_core::edit::{EditRecord, Mask, StackEntry};
use prism_core::tool::ToolId;
use rune::Runtime;

type Rt = Runtime<State>;

fn rec(rt: &Rt) -> &EditRecord {
    rt.state.session.doc.rec().unwrap()
}

fn name_of(rt: &Rt, id: InstanceId) -> Option<String> {
    rec(rt).find(id).and_then(|i| i.name().map(str::to_string))
}

fn mask_name(rt: &Rt, id: InstanceId) -> Option<String> {
    rec(rt).find_mask_stack(id).unwrap().name.clone()
}

fn renaming(rt: &Rt) -> Option<InstanceId> {
    rt.state.rename.of()
}

fn steps(rt: &Rt) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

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

fn open_rename(rt: &mut Rt, id: InstanceId) {
    rt.frame(1.0);
    tap(rt, &crate::rename::keys::rename(id));
    assert_eq!(renaming(rt), Some(id));
}

fn rename_to(rt: &mut Rt, name: &str) {
    assert!(
        rt.find("rename-dialog").is_some(),
        "the rename dialog is open"
    );
    let name = name.to_string();
    rt.update(move |s, _| s.rename.type_name(&name));
    tap(rt, "rename-ok");
    assert!(!rt.state.rename.is_open(), "OK closes the dialog");
}

#[test]
fn a_stack_tool_renames_from_its_name_and_keeps_it_through_undo_and_save() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack()[0].id();
    toggle_stack(&mut rt);
    assert_eq!(
        shown_text(&rt, &crate::rename::keys::rename(id)).as_deref(),
        Some("Tone")
    );

    open_rename(&mut rt, id);
    assert_eq!(rt.state.rename.typed(), "");
    assert_eq!(rt.state.rename.default_name().unwrap(), "Tone");
    let before = steps(&rt);
    rename_to(&mut rt, "  Warm look ");
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"), "trimmed");
    assert_eq!(steps(&rt), before + 1, "one undo step");
    rt.frame(1.0 / 60.0);
    assert_eq!(
        shown_text(&rt, &crate::rename::keys::rename(id)).as_deref(),
        Some("Warm look")
    );

    let json = serde_json::to_string(rec(&rt)).unwrap();
    assert!(json.contains("\"name\":\"Warm look\""), "{json}");
    let saved = prism_core::edit::SavedRecord::from_json(json.as_bytes()).unwrap();
    let back = rt.state.engine.get().unwrap().admit(saved).unwrap();
    assert_eq!(back.find(id).unwrap().name(), Some("Warm look"));

    rt.update(|s, tx| history::step(s, Dir::Undo, tx));
    assert_eq!(name_of(&rt, id), None, "undo takes the name back");
    rt.update(|s, tx| history::step(s, Dir::Redo, tx));
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"), "redo");

    open_rename(&mut rt, id);
    assert_eq!(rt.state.rename.typed(), "Warm look");
    let before = steps(&rt);
    tap(&mut rt, "rename-ok");
    assert_eq!(steps(&rt), before);

    open_rename(&mut rt, id);
    rt.update(|s, _| s.rename.type_name("Other"));
    tap(&mut rt, "rename-cancel");
    assert_eq!(name_of(&rt, id).as_deref(), Some("Warm look"));
    open_rename(&mut rt, id);
    rename_to(&mut rt, "   ");
    assert_eq!(name_of(&rt, id), None);
    let json = serde_json::to_value(rec(&rt).find(id).unwrap()).unwrap();
    assert!(
        json.get("name").is_none(),
        "an unset name is not saved: {json}"
    );

    let before = steps(&rt);
    open_rename(&mut rt, id);
    rename_to(&mut rt, "");
    open_rename(&mut rt, id);
    rename_to(&mut rt, "Tone");
    assert_eq!(name_of(&rt, id), None);
    assert_eq!(steps(&rt), before, "no undo steps");

    open_rename(&mut rt, id);
    rename_to(&mut rt, "Warm");
    open_rename(&mut rt, id);
    rename_to(&mut rt, "Tone");
    assert_eq!(name_of(&rt, id), None);

    open_rename(&mut rt, id);
    rename_to(&mut rt, &"é".repeat(100));
    let long = name_of(&rt, id).unwrap();
    assert_eq!(long.chars().count(), MAX_NAME_CHARS);
}

#[test]
fn the_blank_part_of_a_stack_row_opens_the_tool() {
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.tone"));
        add_tool(s, &ToolId::new("builtin.vignette"));
        s.close_the_tool();
    });
    settle(&mut rt, "render", idle);
    let tone = rec(&rt).stack()[0].id();
    toggle_stack(&mut rt);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let name = element_rect(&rt, &crate::rename::keys::rename(tone));
    let blank = element_rect(&rt, &crate::stack_panel::keys::entry_open(tone));
    assert!(blank[0] >= name[0] + name[2] - 0.5, "{name:?} {blank:?}");
    assert!(blank[2] > 48.0, "the rest of the row: {blank:?}");
    tap(&mut rt, &crate::stack_panel::keys::entry_open(tone));
    assert_eq!(renaming(&rt), None);
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(tone),
        "it opened the tool"
    );
}

#[test]
fn a_double_tap_on_a_name_leaves_the_dialog_open() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack()[0].id();
    toggle_stack(&mut rt);
    rt.frame(1.0);
    let (x, y) = rt.find(&crate::rename::keys::rename(id)).unwrap();
    for _ in 0..2 {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        renaming(&rt),
        Some(id),
        "the second tap, on the scrim, is ignored"
    );
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(renaming(&rt), None);
}

#[test]
fn a_format_1_record_without_names_opens() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    let mask = new_mask(&mut rt);
    settle(&mut rt, "render", idle);
    let mut json: serde_json::Value = serde_json::to_value(rec(&rt)).unwrap();
    json["format_version"] = 1.into();
    for e in json["stack"].as_array_mut().unwrap() {
        if let Some(m) = e.get_mut("Masked") {
            m["name"] = "Sky".into();
        }
    }
    let saved = prism_core::edit::SavedRecord::from_value(json);
    let back = rt.state.engine.get().unwrap().admit(saved).unwrap();
    assert!(back.instances().iter().all(|i| i.name().is_none()));
    assert_eq!(
        back.find_mask_stack(mask).unwrap().name.as_deref(),
        Some("Sky"),
        "a string name still loads"
    );
}

#[test]
fn a_mask_layer_renames_from_its_name_and_the_rest_of_the_row_opens_it() {
    let mut rt = opened();
    let first = add(&mut rt, "builtin.mask.radial");
    rt.update(|s, _| {
        crate::masks::add_layer(
            s,
            &ToolId::new("builtin.mask.radial"),
            prism_core::edit::Combine::Add,
        )
    });
    settled(&mut rt);
    let second = *crate::masks::tests::layer_ids(&rt.state).last().unwrap();
    assert_ne!(first, second);
    tap(&mut rt, crate::masks::CURRENT);
    settled(&mut rt);
    rt.frame(1.0);
    assert!(
        rt.find(&crate::masks::keys::mask_layer_open(first))
            .is_some()
    );

    open_rename(&mut rt, first);
    rename_to(&mut rt, "Face");
    settled(&mut rt);
    assert_eq!(name_of(&rt, first).as_deref(), Some("Face"));
    assert_eq!(name_of(&rt, second), None);
    let other = shown_text(&rt, &crate::rename::keys::rename(second)).unwrap_or_default();
    assert!(other.starts_with("Radial Gradient"), "{other}");

    tap_off_name(&mut rt, &crate::masks::keys::mask_layer_open(second));
    settled(&mut rt);
    assert_eq!(crate::panel_view(&rt.state), PanelView::Layer(second));
    assert_eq!(
        crate::instance_name(
            rt.state.engine.get().unwrap(),
            rec(&rt),
            rec(&rt).find(first).unwrap()
        ),
        "Face",
        "the layer's panel header shows the name too"
    );
}

#[test]
fn an_adjustment_inside_a_mask_renames_from_the_stack() {
    let mut rt = opened();
    add(&mut rt, "builtin.mask.radial");
    let mask = adjust(&mut rt);
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.tone"));
        s.close_the_tool();
    });
    settled(&mut rt);
    let inner = rec(&rt).find_mask_stack(mask).unwrap().entries()[0].id();
    done(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);
    open_rename(&mut rt, inner);
    rename_to(&mut rt, "Brighter sky");
    settled(&mut rt);
    assert_eq!(name_of(&rt, inner).as_deref(), Some("Brighter sky"));
    assert_eq!(
        shown_text(&rt, &crate::rename::keys::rename(inner)).as_deref(),
        Some("Brighter sky")
    );
}

#[test]
fn a_mask_renames_from_the_stack_and_shows_its_default_when_unnamed() {
    let mut rt = opened();
    let a = new_mask(&mut rt);
    let b = new_mask(&mut rt);
    done(&mut rt);
    toggle_stack(&mut rt);
    settled(&mut rt);
    assert_eq!((mask_name(&rt, a), mask_name(&rt, b)), (None, None));
    assert_eq!(rt.state.mask_names().title(a), "Mask 1");
    assert_eq!(rt.state.mask_names().title(b), "Mask 2");
    open_rename(&mut rt, a);
    assert_eq!(rt.state.rename.typed(), "", "an unnamed mask starts empty");
    assert_eq!(rt.state.rename.default_name().unwrap(), "Mask 1");
    rename_to(&mut rt, "Sky");
    settled(&mut rt);
    assert_eq!(mask_name(&rt, a).as_deref(), Some("Sky"));
    assert_eq!(
        shown_text(&rt, &crate::rename::keys::rename(a)).as_deref(),
        Some("Sky")
    );
    assert_eq!(
        rt.state.mask_names().title(b),
        "Mask 2",
        "the other keeps its own"
    );

    open_rename(&mut rt, a);
    rename_to(&mut rt, "");
    assert_eq!(mask_name(&rt, a), None);
    assert_eq!(rt.state.mask_names().title(a), "Mask 1");
    let before = steps(&rt);
    open_rename(&mut rt, a);
    rename_to(&mut rt, "");
    open_rename(&mut rt, a);
    rename_to(&mut rt, "Mask 1");
    assert_eq!(mask_name(&rt, a), None, "its default typed out");
    assert_eq!(steps(&rt), before);

    tap(&mut rt, &crate::stack_panel::keys::stack_edit(b));
    settled(&mut rt);
    tap(&mut rt, "mask-actions");
    tap(&mut rt, "mask-rename");
    assert_eq!(renaming(&rt), Some(b));
    rename_to(&mut rt, "Ground");
    assert_eq!(mask_name(&rt, b).as_deref(), Some("Ground"));
    done(&mut rt);
}

#[test]
fn default_mask_names_are_unique_across_nested_masks() {
    let mut rec = EditRecord::new(prism_core::edit::SourceRef {
        id: prism_core::edit::SourceId("t".into()),
        content_hash: 0,
    });
    let outer = rec.mask_stack("", Mask::default());
    let inner = rec.mask_stack("", Mask::default());
    let named = rec.mask_stack("Mask 2", Mask::default());
    let after = rec.mask_stack("", Mask::default());
    let ids = (outer.id(), inner.id(), named.id(), after.id());
    let outer = outer.with_entries(vec![StackEntry::Masked(inner)]);
    crate::app_tests::edit_behind_the_apps_back(&mut rec, |rec| {
        rec.set_stack([outer, named, after].map(StackEntry::Masked).to_vec())
    });
    let titles = [ids.0, ids.1, ids.2, ids.3].map(|id| MaskNames::of(&rec).title(id).to_string());
    assert_eq!(titles, ["Mask 1", "Mask 3", "Mask 2", "Mask 4"]);
}

fn assert_clear_of(rt: &Rt, keys: &[&str], last_layout_window_h: f32, inset: f32) {
    for key in keys {
        let r = element_rect(rt, key);
        assert!(
            r[1] + r[3] <= last_layout_window_h - inset + 0.5,
            "{key} is above the keyboard: {r:?}"
        );
        assert!(r[1] >= -0.5, "{key} is on screen: {r:?}");
    }
}

#[test]
fn dialogs_with_a_text_field_stay_above_the_keyboard() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack()[0].id();
    let last_layout_window_h = 844.0;
    let keyboard = 330.0;
    rt.set_keyboard_inset(keyboard);

    rt.update(|s, _| {
        let field = value_entry::ValueField {
            id,
            path: Field::from(param_path!("tone.exposure")),
            label: "Exposure".into(),
            range: (-5.0, 5.0),
            format: crate::value_format::ValueFormat::of(
                prism_core::params::ParamUnit::Stops,
                (-5.0, 5.0),
                0.0,
            ),
            whole: false,
        };
        value_entry::open(s, field, s.clock);
    });
    rt.frame(1.0 / 60.0);
    assert_clear_of(
        &rt,
        &[
            "value-entry-dialog",
            crate::value_entry::keys::VALUE_ENTRY_FIELD,
            "value-entry-ok",
        ],
        last_layout_window_h,
        keyboard,
    );
    tap(&mut rt, "value-entry-cancel");

    toggle_stack(&mut rt);
    open_rename(&mut rt, id);
    assert_clear_of(
        &rt,
        &[
            "rename-dialog",
            crate::rename::keys::RENAME_FIELD,
            "rename-ok",
        ],
        last_layout_window_h,
        keyboard,
    );

    rt.set_keyboard_inset(0.0);
    rt.frame(1.0 / 60.0);
    let r = element_rect(&rt, "rename-dialog");
    let mid = r[1] + r[3] * 0.5;
    assert!(
        (mid - last_layout_window_h * 0.5).abs() < 40.0,
        "centred: {r:?}"
    );
}

#[test]
fn a_short_landscape_window_keeps_the_buttons_and_title_in_view() {
    let (w, h) = (640.0, 360.0);
    let mut rt = opened_at((w, h));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "render", idle);
    let id = rec(&rt).stack()[0].id();
    let keyboard = 200.0;
    rt.set_keyboard_inset(keyboard);
    rt.update(|s, _| open(s, id, s.clock));
    rt.frame(1.0 / 60.0);
    assert_clear_of(
        &rt,
        &["rename-dialog", "rename-ok", "rename-cancel"],
        h,
        keyboard,
    );
    let title = element_rect(&rt, "rename-dialog-title");
    let body = element_rect(&rt, "rename-dialog-body");
    assert!(title[1] >= 0.0, "{title:?}");
    assert!(title[1] + title[3] <= body[1] + 0.5, "{title:?} {body:?}");

    rt.update(|s, _| close(s));
    rt.update(|s, _| {
        let field = value_entry::ValueField {
            id,
            path: Field::from(param_path!("tone.exposure")),
            label: "Exposure".into(),
            range: (-5.0, 5.0),
            format: crate::value_format::ValueFormat::of(
                prism_core::params::ParamUnit::Stops,
                (-5.0, 5.0),
                0.0,
            ),
            whole: false,
        };
        value_entry::open(s, field, s.clock);
    });
    rt.frame(1.0 / 60.0);
    assert_clear_of(
        &rt,
        &[
            "value-entry-dialog",
            "value-entry-dialog-title",
            "value-entry-ok",
            "value-entry-cancel",
        ],
        h,
        keyboard,
    );
}
