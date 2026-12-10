use crate::value_entry::{dialog_button, dialog_card, dialog_field};
use crate::{Quality, State, default_instance_name, icon, masks};
use prism_core::edit::InstanceId;
use rune::tok::{self, TextStyle, type_};
use rune::{El, TextEdit, row, text, text_input};

pub(crate) const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Debug)]
pub(crate) struct Rename {
    pub id: InstanceId,
    is_mask: bool,
    custom_at_open: Option<String>,
    default_placeholder: String,
    opened_at_clock: f64,
}

#[cfg(test)]
impl Rename {
    pub(crate) fn default_name(&self) -> &str {
        &self.default_placeholder
    }
}

fn own_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

pub(crate) fn open(s: &mut State, id: InstanceId, now: f64) {
    let Some(rec) = s.rec.as_ref() else { return };
    let r = if let Some(m) = masks::find_stack(&rec.stack, id) {
        Rename {
            id,
            is_mask: true,
            custom_at_open: own_name(m.name.as_deref()),
            default_placeholder: masks::default_mask_name(rec, id),
            opened_at_clock: now,
        }
    } else {
        let (Some(inst), Some(eng)) = (rec.find(id), s.engine.as_ref()) else {
            return;
        };
        Rename {
            id,
            is_mask: false,
            custom_at_open: own_name(inst.name.as_deref()),
            default_placeholder: default_instance_name(eng, rec, inst),
            opened_at_clock: now,
        }
    };
    let mut edit = TextEdit::new(r.custom_at_open.clone().unwrap_or_default());
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.rename_text = edit;
    s.rename = Some(r);
}

pub(crate) fn close(s: &mut State) {
    s.rename = None;
    s.rename_text = TextEdit::default();
}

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
    let name = own_name(Some(&typed)).filter(|n| *n != r.default_placeholder);
    if name == r.custom_at_open {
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

pub(crate) fn dialog(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    let r = s.rename.as_ref()?;
    let t = tok::theme(true);
    let title = if r.is_mask { "Rename mask" } else { "Rename" };
    let input = text_input(&s.rename_text, TextStyle::new(17.0, 500.0))
        .key("rename-field")
        .single_line()
        .label("Name")
        .placeholder(r.default_placeholder.clone(), t.text_secondary)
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
    let opened = r.opened_at_clock;
    let label = format!("{title}: {}", r.custom_at_open.as_deref().unwrap_or(&r.default_placeholder));
    let card = dialog_card("rename-dialog", label, title, body, buttons)
        .modal_tx(true, move |s: &mut State, tx| {
            let past_double_tap = tx.clock().max(s.clock) - opened > crate::DOUBLE_TAP_WINDOW_SECS;
            if past_double_tap {
                close(s);
            }
        });
    Some(crate::modal_layers("rename", 0.55, card, avoid))
}

#[cfg(test)]
#[path = "rename_tests.rs"]
mod tests;
