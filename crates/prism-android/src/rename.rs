//! Renaming a stack entry or a mask layer. A renamable name shows a small pencil beside it;
//! tapping either opens a dialog with a text field. OK (or Return) writes the name as one undo
//! step. An empty name goes back to the default: the tool's name for an instance (a stack tool
//! or a layer's source, [`Instance::name`] unset), a fresh "Mask N" for a mask.
//!
//! Masks and instances share the record's id allocator, so an [`InstanceId`] alone says what is
//! being renamed.

use crate::value_entry::{dialog_button, dialog_field};
use crate::{Quality, State, icon, instance_name, masks};
use prism_core::edit::{Instance, InstanceId};
use rune::tok::{self, TextStyle, type_};
use rune::{El, TextEdit, col, row, text, text_input};

/// What the dialog is renaming, with the name the field starts from and the default it shows
/// when empty.
struct Target {
    /// The name as shown in the lists.
    shown: String,
    /// The user's own name, if any: the field's starting text.
    custom: Option<String>,
    is_mask: bool,
}

fn target(s: &State, id: InstanceId) -> Option<Target> {
    let rec = s.rec.as_ref()?;
    if let Some(m) = masks::find_stack(&rec.stack, id) {
        return Some(Target {
            shown: m.name.clone(),
            custom: Some(m.name.clone()),
            is_mask: true,
        });
    }
    let inst = rec.find(id)?;
    Some(Target {
        shown: instance_name(s.engine.as_ref()?, rec, inst),
        custom: inst.name.clone(),
        is_mask: false,
    })
}

/// An instance's name with its custom name left out: what an empty field resets it to.
fn default_name(s: &State, id: InstanceId) -> Option<String> {
    let rec = s.rec.as_ref()?;
    let inst = Instance {
        name: None,
        ..rec.find(id)?.clone()
    };
    Some(instance_name(s.engine.as_ref()?, rec, &inst))
}

/// Opens the dialog on `id` (a mask or an instance), its current custom name selected.
pub(crate) fn open(s: &mut State, id: InstanceId) {
    let Some(t) = target(s, id) else { return };
    let mut edit = TextEdit::new(t.custom.unwrap_or_default());
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.rename_text = edit;
    s.rename = Some(id);
}

pub(crate) fn close(s: &mut State) {
    s.rename = None;
    s.rename_text = TextEdit::default();
}

/// Writes the typed name (or the default, when empty) and closes the dialog. An unchanged name
/// writes nothing, so it adds no undo step.
pub(crate) fn apply(s: &mut State) {
    let Some(id) = s.rename else { return };
    let typed = s.rename_text.text.trim().to_string();
    close(s);
    let Some(t) = target(s, id) else { return };
    let name = (!typed.is_empty()).then_some(typed);
    if t.is_mask {
        if name.as_ref() == Some(&t.shown) {
            return;
        }
        s.edit(Quality::Final, |rec| {
            let name = name.unwrap_or_else(|| masks::fresh_mask_name(rec, id));
            if let Some(m) = rec.find_mask_stack_mut(id) {
                m.name = name;
            }
        });
    } else if name != t.custom {
        s.edit(Quality::Final, |rec| {
            if let Some(inst) = rec.find_mut(id) {
                inst.name = name;
            }
        });
    }
}

/// A renamable name: the text and a small pencil, one button opening the dialog on `id`. It is
/// as wide as its content, shrinking (and truncating the name) in a narrow row; callers set its
/// height and whether it grows.
pub(crate) fn name_button(s: &State, id: InstanceId, name: String, enabled: bool) -> El {
    let t = tok::theme(true);
    row()
        .key(format!("rename-{}", id.0))
        .shrink()
        .min_w(0.0)
        .gap(6.0)
        .px(4.0)
        .center_y()
        .radius(8.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Rename {name}"))
        .child(
            text(name)
                .font(type_::BODY)
                .color(if enabled { t.text } else { t.text_secondary })
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(icon(s, "ui:edit", 14.0).opacity(0.6).a11y_hidden())
        .on_press(move |s: &mut State| open(s, id))
}

/// The modal dialog, while one is open: the field (showing the default name when empty) and
/// Cancel / OK. `keyboard` is the on-screen keyboard's height, which the dialog stays above.
pub(crate) fn dialog(s: &State, keyboard: f32) -> Option<[El; 2]> {
    let id = s.rename?;
    let tg = target(s, id)?;
    let t = tok::theme(true);
    let placeholder = if tg.is_mask {
        "Mask".to_string()
    } else {
        default_name(s, id).unwrap_or_default()
    };
    let title = if tg.is_mask { "Rename mask" } else { "Rename" };
    let input = text_input(&s.rename_text, TextStyle::new(17.0, 500.0))
        .key("rename-field")
        .single_line()
        .label("Name")
        .placeholder(placeholder, t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.rename_text)
        .on_submit(|s: &mut State, _| apply(s));
    let card = col()
        .key("rename-dialog")
        .role("dialog")
        .label(format!("{title}: {}", tg.shown))
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
        .child(text(title).font(type_::TITLE).color(t.text).nowrap())
        .child(dialog_field(input, true))
        .child(
            text("Leave empty to use the default name.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(dialog_button("rename-cancel", "Cancel", false).on_press(close))
                .child(
                    dialog_button("rename-ok", "OK", true)
                        .default_button()
                        .on_press(apply),
                ),
        );
    Some(crate::modal_layers("rename", 0.55, card, keyboard))
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;
