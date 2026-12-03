//! Renaming a stack entry, a mask or a mask layer. A renamable name shows a small pencil
//! beside it; tapping either opens a dialog with a text field, which starts from the user's own
//! name and shows the default as its placeholder. OK (or Return) writes the name as one undo
//! step. An empty name, or the default typed out, clears the user's name: the instance then
//! shows its tool's name ([`prism_core::edit::Instance::name`] unset), the mask its "Mask N".
//!
//! Masks and instances share the record's id allocator, so an [`InstanceId`] alone says what is
//! being renamed.

use crate::value_entry::{dialog_button, dialog_card, dialog_field};
use crate::{Quality, State, default_instance_name, icon, masks};
use prism_core::edit::InstanceId;
use rune::tok::{self, TextStyle, type_};
use rune::{El, TextEdit, row, text, text_input};

/// The longest name kept, in characters.
pub(crate) const MAX_NAME_CHARS: usize = 64;

/// The open rename dialog: what it renames, with the names worked out when it opened.
#[derive(Clone, Debug)]
pub(crate) struct Rename {
    pub id: InstanceId,
    is_mask: bool,
    /// The user's own name when it opened (the field's starting text).
    custom: Option<String>,
    /// What clearing the name shows: the placeholder.
    default: String,
    /// Clock time it opened, for the double-tap guard.
    opened: f64,
}

#[cfg(test)]
impl Rename {
    pub(crate) fn default_name(&self) -> &str {
        &self.default
    }
}

/// A name the user set: trimmed, and absent when blank.
fn own_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

/// Opens the dialog on `id` (a mask or an instance) at clock time `now`, its own name selected.
pub(crate) fn open(s: &mut State, id: InstanceId, now: f64) {
    let Some(rec) = s.rec.as_ref() else { return };
    let r = if let Some(m) = masks::find_stack(&rec.stack, id) {
        Rename {
            id,
            is_mask: true,
            custom: own_name(m.name.as_deref()),
            default: masks::default_mask_name(rec, id),
            opened: now,
        }
    } else {
        let (Some(inst), Some(eng)) = (rec.find(id), s.engine.as_ref()) else {
            return;
        };
        Rename {
            id,
            is_mask: false,
            custom: own_name(inst.name.as_deref()),
            default: default_instance_name(eng, rec, inst),
            opened: now,
        }
    };
    let mut edit = TextEdit::new(r.custom.clone().unwrap_or_default());
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.rename_text = edit;
    s.rename = Some(r);
}

pub(crate) fn close(s: &mut State) {
    s.rename = None;
    s.rename_text = TextEdit::default();
}

/// Writes the typed name (cut to [`MAX_NAME_CHARS`]) and closes the dialog. Blank, or the
/// default typed out, clears the user's name. A name that doesn't change writes nothing, so it
/// adds no undo step.
pub(crate) fn apply(s: &mut State) {
    let Some(r) = s.rename.take() else { return };
    let typed: String = s
        .rename_text
        .text
        .trim()
        .chars()
        .take(MAX_NAME_CHARS)
        .collect();
    close(s);
    let name = own_name(Some(&typed)).filter(|n| *n != r.default);
    if name == r.custom {
        return;
    }
    let id = r.id;
    s.edit(Quality::Final, |rec| {
        if r.is_mask {
            if let Some(m) = rec.find_mask_stack_mut(id) {
                m.name = name;
            }
        } else if let Some(inst) = rec.find_mut(id) {
            inst.name = name;
        }
    });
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
        .on_press_tx(move |s: &mut State, tx| {
            let now = tx.clock().max(s.clock);
            open(s, id, now);
        })
}

/// The modal dialog, while one is open: the field (the default name as its placeholder) and
/// Cancel / OK. `avoid` is what covers the window's top and bottom (system bars, the
/// on-screen keyboard), which the dialog stays clear of.
pub(crate) fn dialog(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    let r = s.rename.as_ref()?;
    let t = tok::theme(true);
    let title = if r.is_mask { "Rename mask" } else { "Rename" };
    let input = text_input(&s.rename_text, TextStyle::new(17.0, 500.0))
        .key("rename-field")
        .single_line()
        .label("Name")
        .placeholder(r.default.clone(), t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.rename_text)
        .on_submit(|s: &mut State, _| apply(s));
    let body = vec![
        dialog_field(input, true),
        text("Leave empty to use the default name.")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
    ];
    let buttons = vec![
        dialog_button("rename-cancel", "Cancel", false).on_press(close),
        dialog_button("rename-ok", "OK", true)
            .default_button()
            .on_press(apply),
    ];
    let opened = r.opened;
    let label = format!("{title}: {}", r.custom.as_deref().unwrap_or(&r.default));
    let card = dialog_card("rename-dialog", label, title, body, buttons)
        // The second tap of a double-tap on the name lands on the scrim: don't dismiss then.
        .modal_tx(true, move |s: &mut State, tx| {
            if tx.clock().max(s.clock) - opened > crate::DOUBLE_TAP_WINDOW_SECS {
                close(s);
            }
        });
    Some(crate::modal_layers("rename", 0.55, card, avoid))
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;
