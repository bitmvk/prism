use crate::DialogTone;
use crate::UiIcon;
use crate::document::Change;
use crate::value_entry::{dialog_button, dialog_card, dialog_field, dialog_field_text};
use crate::{ButtonFeel, IntoButton};
use crate::{State, default_instance_name, icon, masks};
use prism_core::edit::InstanceId;
use rune::tok::{self, TextStyle, type_};
use rune::{Align, El, Key, KeyEvent, Side, TextEdit, Tx, row, text, text_input};

pub(crate) const MAX_NAME_CHARS: usize = 64;

#[derive(Clone, Debug)]
struct Rename {
    id: InstanceId,
    is_mask: bool,
    custom_at_open: Option<String>,
    default_placeholder: String,
    opened_at_clock: f64,
    inline: Option<InlineAt>,
}

pub(crate) const INLINE_KEY: &str = "rename-inline-field";
const INLINE_H: f32 = 22.0;

#[derive(Default)]
pub(crate) struct Renaming {
    open: Option<Rename>,
    text: TextEdit,
}

impl Renaming {
    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.open.is_some()
    }

    #[cfg(test)]
    pub(crate) fn of(&self) -> Option<InstanceId> {
        self.open.as_ref().map(|r| r.id)
    }

    #[cfg(test)]
    pub(crate) fn default_name(&self) -> Option<&str> {
        self.open.as_ref().map(|r| r.default_placeholder.as_str())
    }

    #[cfg(test)]
    pub(crate) fn typed(&self) -> &str {
        &self.text.text
    }

    #[cfg(test)]
    pub(crate) fn type_name(&mut self, name: &str) {
        self.text = TextEdit::new(name);
    }
}

fn own_name(name: Option<&str>) -> Option<String> {
    name.map(str::trim)
        .filter(|n| !n.is_empty())
        .map(str::to_string)
}

pub(crate) fn open(s: &mut State, id: InstanceId, now: f64) {
    let Some(rec) = s.session.doc.rec() else {
        return;
    };
    let r = if let Some(m) = rec.find_mask_stack(id) {
        Rename {
            id,
            is_mask: true,
            custom_at_open: own_name(m.name.as_deref()),
            default_placeholder: masks::MaskNames::default_for(rec, id),
            opened_at_clock: now,
            inline: None,
        }
    } else {
        let (Some(inst), Some(eng)) = (s.session.doc.find_committed(id), s.engine.get()) else {
            return;
        };
        Rename {
            id,
            is_mask: false,
            custom_at_open: own_name(inst.name()),
            default_placeholder: default_instance_name(eng, rec, inst),
            opened_at_clock: now,
            inline: None,
        }
    };
    let mut edit = TextEdit::new(r.custom_at_open.clone().unwrap_or_default());
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.rename = Renaming {
        open: Some(r),
        text: edit,
    };
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct InlineAt {
    pub anchor: String,
    pub rect: [f32; 4],
}

impl InlineAt {
    pub(crate) fn over(s: &State, id: InstanceId, anchor: String) -> Option<Self> {
        Some(Self {
            anchor,
            rect: s.session.name_rects.of(id)?,
        })
    }
}

#[derive(Default)]
pub(crate) struct NameRects(std::collections::HashMap<InstanceId, [f32; 4]>);

impl NameRects {
    fn of(&self, id: InstanceId) -> Option<[f32; 4]> {
        self.0.get(&id).copied()
    }

    pub(crate) fn keep_only_the_rows_of(&mut self, rec: &prism_core::EditRecord) {
        self.0
            .retain(|id, _| rec.find(*id).is_some() || rec.find_mask_stack(*id).is_some());
    }
}

pub(crate) fn reports_its_name_rect(name: El, id: InstanceId) -> El {
    name.on_layout_tx(move |s: &mut State, rect, tx| {
        s.session.name_rects.0.insert(id, rect);
        tx.live_only();
    })
}

pub(crate) fn open_inline(s: &mut State, id: InstanceId, at: InlineAt, tx: &mut Tx) {
    let now = tx.clock().max(s.clock);
    open(s, id, now);
    if let Some(r) = &mut s.rename.open {
        r.inline = Some(at);
    }
}

pub(crate) fn layer(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let r = s.rename.open.as_ref()?;
    match &r.inline {
        Some(_) => inline(s, crate::desktop::ROW_FONT).map(|e| [e, rune::el().a11y_hidden()]),
        None => dialog(s, avoid),
    }
}

pub(crate) fn cancel(s: &mut State) -> bool {
    let open = s.rename.open.is_some();
    close(s);
    open
}

fn inline(s: &State, font: TextStyle) -> Option<El> {
    let r = s.rename.open.as_ref()?;
    let at = r.inline.as_ref()?;
    let t = tok::theme(true);
    let input = text_input(&s.rename.text, font)
        .key(INLINE_KEY)
        .single_line()
        .label("Name")
        .placeholder(r.default_placeholder.clone(), t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.rename.text)
        .on_submit(|s: &mut State, _| apply(s))
        .on_input_key(|s: &mut State, ev: &KeyEvent, _: &mut Tx| {
            if ev.key != Key::Escape {
                return false;
            }
            close(s);
            true
        });
    Some(
        row()
            .key(crate::rename::keys::RENAME_INLINE)
            .role("dialog")
            .label("Rename")
            .w(at.rect[2])
            .h(INLINE_H)
            .px(4.0)
            .center_y()
            .radius(4.0)
            .fill(t.bg)
            .border(1.0, tok::accent(0, true))
            .help("Enter saves, Esc cancels. Leave empty for the default name.")
            .child(input)
            .anchored(
                at.anchor.clone(),
                Side::Bottom,
                Align::Start,
                -(at.rect[3] + INLINE_H) * 0.5,
            )
            .modal(true, apply),
    )
}

pub(crate) fn close(s: &mut State) {
    s.rename = Renaming::default();
}

pub(crate) fn apply(s: &mut State) {
    let Some(r) = s.rename.open.take() else {
        return;
    };
    let typed: String = s
        .rename
        .text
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
    s.apply(Change::COMPLETED, |rec| {
        if r.is_mask {
            if let Some(m) = rec.find_mask_stack_mut(id) {
                m.name = name;
            }
        } else if let Some(inst) = rec.find_mut(id) {
            inst.set_name(name);
        }
    });
}

pub(crate) fn name_button(s: &State, id: InstanceId, name: String, enabled: bool) -> El {
    let t = tok::theme(true);
    row()
        .shrink()
        .min_w(0.0)
        .gap(6.0)
        .px(4.0)
        .center_y()
        .radius(8.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            crate::rename::keys::rename(id),
            format!("Rename {name}"),
            ButtonFeel::Plain,
        )
        .el()
        .child(
            text(name)
                .font(type_::BODY)
                .color(if enabled { t.text } else { t.text_secondary })
                .shrink()
                .min_w(0.0)
                .truncate()
                .a11y_hidden(),
        )
        .child(icon(s, UiIcon::Edit, 14.0).opacity(0.6).a11y_hidden())
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let now = tx.clock().max(s.clock);
            open(s, id, now);
        })
}

fn dialog(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let r = s.rename.open.as_ref()?;
    let t = tok::theme(true);
    let title = if r.is_mask { "Rename mask" } else { "Rename" };
    let input = text_input(&s.rename.text, dialog_field_text(crate::Look::of(s)))
        .key(crate::rename::keys::RENAME_FIELD)
        .single_line()
        .label("Name")
        .placeholder(r.default_placeholder.clone(), t.text_secondary)
        .color(t.text)
        .w_full()
        .on_edit(|s: &mut State| &mut s.rename.text)
        .on_submit(|s: &mut State, _| apply(s));
    let body = vec![
        dialog_field(crate::Look::of(s), input, true),
        text("Leave empty to use the default name.")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
    ];
    let buttons = vec![
        dialog_button(
            crate::Look::of(s),
            "rename-cancel",
            "Cancel",
            DialogTone::Secondary,
        )
        .on_press(close),
        dialog_button(crate::Look::of(s), "rename-ok", "OK", DialogTone::Primary)
            .default_button()
            .on_press(apply),
    ];
    let opened = r.opened_at_clock;
    let label = format!(
        "{title}: {}",
        r.custom_at_open
            .as_deref()
            .unwrap_or(&r.default_placeholder)
    );
    let card = dialog_card(
        crate::Look::of(s),
        "rename-dialog",
        label,
        title,
        body,
        buttons,
    )
    .modal_tx(true, move |s: &mut State, tx| {
        let past_double_tap = tx.clock().max(s.clock) - opened > crate::DOUBLE_TAP_WINDOW_SECS;
        if past_double_tap {
            close(s);
        }
    });
    Some(crate::modal_layers(
        crate::Look::of(s),
        "rename",
        crate::Scrim::Dialog,
        card,
        avoid,
    ))
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const RENAME_FIELD: &str = "rename-field";
    pub(crate) const RENAME_INLINE: &str = "rename-inline";

    pub(crate) fn rename(id: InstanceId) -> String {
        format!("rename-{}", id.number())
    }
}
