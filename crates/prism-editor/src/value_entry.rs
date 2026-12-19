use crate::DialogTone;
use crate::UiIcon;
use crate::Unavailable;
use crate::document::Progress;
use crate::value_format::ValueFormat;
use crate::{Button, ButtonStyle};
use crate::{DANGER, Field, Look, State, current_value, set_at, set_param};
use prism_core::ParamError;
use prism_core::edit::InstanceId;
use rune::tok::{self, TextStyle, type_};
use rune::{
    Align, Color, El, InputMode, Key, KeyEvent, ScrollSpec, Shadow, Side, TextEdit, col, el, row,
    text, text_input,
};

const INLINE_W: f32 = 76.0;
const INLINE_H: f32 = 22.0;

#[derive(Clone, Debug)]
pub(crate) struct ValueField {
    pub id: InstanceId,
    pub path: Field,
    pub label: String,
    pub range: (f32, f32),
    pub format: ValueFormat,
    pub whole: bool,
}

impl ValueField {
    fn entry(&self, stored: f32) -> String {
        match self.whole {
            true => self.format.entry(stored),
            false => self.format.exact_entry(stored),
        }
    }
}

struct TypedValue {
    id: InstanceId,
    path: Field,
    stored: f32,
}

#[derive(Default)]
pub(crate) struct TypedValues(Vec<TypedValue>);

impl TypedValues {
    fn was_typed(&self, id: InstanceId, path: &Field, stored: f32) -> bool {
        (self.0.iter()).any(|t| t.id == id && t.path == *path && t.stored == stored)
    }

    fn remember(&mut self, id: InstanceId, path: &Field, stored: f32) {
        if !self.was_typed(id, path, stored) {
            self.0.push(TypedValue {
                id,
                path: path.clone(),
                stored,
            });
        }
    }

    pub(crate) fn label(
        &self,
        id: InstanceId,
        path: &Field,
        format: ValueFormat,
        stored: f32,
    ) -> String {
        match self.was_typed(id, path, stored) {
            true => format.typed_label(stored),
            false => format.label(stored),
        }
    }
}

fn set_typed(s: &mut State, field: &ValueField, value: f32) -> Option<f32> {
    set_param(s, field.id, &field.path, value, Progress::Completed);
    let stored = crate::current_scalar(s, field.id, &field.path)?;
    s.session.typed.remember(field.id, &field.path, stored);
    Some(stored)
}

pub(crate) fn open(s: &mut State, field: ValueField, now: f64) {
    let Some(v) = crate::current_scalar(s, field.id, &field.path) else {
        return;
    };
    let mut edit = TextEdit::new(field.entry(v));
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.value_entry.text = edit;
    s.value_entry.field = Some(field);
    s.value_entry.opened_secs = now;
    s.value_entry.inline = None;
}

#[derive(Default)]
pub(crate) struct ValueEntry {
    field: Option<ValueField>,
    inline: Option<Inline>,
    text: TextEdit,
    opened_secs: f64,
}

impl ValueEntry {
    #[cfg(test)]
    pub(crate) fn field(&self) -> Option<&ValueField> {
        self.field.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn is_open(&self) -> bool {
        self.field.is_some()
    }

    pub(crate) fn is_inline(&self) -> bool {
        self.inline.is_some()
    }

    #[cfg(test)]
    pub(crate) fn typed(&self) -> &str {
        &self.text.text
    }

    #[cfg(test)]
    pub(crate) fn type_text(&mut self, text: &str) {
        self.text = TextEdit::new(text);
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Inline {
    was: f32,
    step: f32,
}

pub(crate) fn open_inline(s: &mut State, field: ValueField, step: f32, now: f64) {
    let was = crate::current_scalar(s, field.id, &field.path);
    open(s, field, now);
    s.value_entry.inline = was.map(|was| Inline { was, step });
}

fn revert_and_close(s: &mut State) {
    if let (Some(f), Some(Inline { was, .. })) = (s.value_entry.field.clone(), s.value_entry.inline)
        && crate::current_scalar(s, f.id, &f.path) != Some(was)
    {
        set_param(s, f.id, &f.path, was, Progress::Completed);
    }
    close(s);
}

fn apply_or_close(s: &mut State) {
    let valid = s
        .value_entry
        .field
        .as_ref()
        .is_some_and(|f| check(s, f, &s.value_entry.text.text).is_ok());
    if valid {
        apply(s);
    } else {
        close(s);
    }
}

fn step(s: &mut State, notches: f32) {
    let (Some(f), Some(inline)) = (s.value_entry.field.clone(), s.value_entry.inline) else {
        return;
    };
    let Some(now) = check(s, &f, &s.value_entry.text.text)
        .ok()
        .or_else(|| crate::current_scalar(s, f.id, &f.path))
    else {
        return;
    };
    let next = (now + notches * inline.step).clamp(f.range.0, f.range.1);
    let shown = set_typed(s, &f, next).unwrap_or(next);
    let mut edit = TextEdit::new(f.entry(shown));
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.value_entry.text = edit;
}

fn inline_key(s: &mut State, ev: &KeyEvent) -> bool {
    if s.value_entry.field.is_none() {
        return false;
    }
    let times = if ev.mods.shift { 10.0 } else { 1.0 };
    match ev.key {
        Key::Up => step(s, times),
        Key::Down => step(s, -times),
        Key::Escape => revert_and_close(s),
        _ => return false,
    }
    true
}

pub(crate) fn layer(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    match s.value_entry.is_inline() {
        true => inline(s).map(|e| [e, el().a11y_hidden()]),
        false => dialog(s, avoid),
    }
}

pub(crate) fn cancel(s: &mut State) -> bool {
    if s.value_entry.field.is_none() {
        return false;
    }
    revert_and_close(s);
    true
}

fn inline(s: &State) -> Option<El> {
    let f = s
        .value_entry
        .field
        .as_ref()
        .filter(|_| s.value_entry.inline.is_some())?;
    let t = tok::theme(true);
    let result = check(s, f, &s.value_entry.text.text);
    let valid = result.is_ok();
    let input = text_input(&s.value_entry.text, TextStyle::new(12.5, 500.0))
        .key(crate::value_entry::keys::VALUE_ENTRY_FIELD)
        .single_line()
        .input_mode(keyboard_for(f))
        .label(format!("{} value", f.label))
        .color(t.text)
        .w_full()
        .invalid(!valid)
        .on_edit(|s: &mut State| &mut s.value_entry.text)
        .on_submit(|s: &mut State, _| apply(s))
        .on_input_key(|s: &mut State, ev: &KeyEvent, _: &mut rune::Tx| inline_key(s, ev));
    let anchor = crate::widgets::keys::value(&crate::param_key(f.id, &f.path));
    let help = match result {
        Ok(_) => format!(
            "{} · ↑/↓ to step, Shift for ×10",
            f.format.range_text(f.range)
        ),
        Err(msg) => msg,
    };
    Some(
        row()
            .key(crate::value_entry::keys::VALUE_ENTRY_INLINE)
            .role("dialog")
            .label(format!("Enter {}", f.label))
            .w(INLINE_W)
            .h(INLINE_H)
            .px(6.0)
            .center_y()
            .radius(4.0)
            .fill(t.bg)
            .border(1.0, if valid { tok::accent(0, true) } else { DANGER })
            .help(help)
            .child(input)
            .anchored(anchor, Side::Bottom, Align::End, -INLINE_H + 1.0)
            .modal_tx(true, |s: &mut State, _tx| apply_or_close(s)),
    )
}

pub(crate) fn close(s: &mut State) {
    s.value_entry.field = None;
    s.value_entry.inline = None;
    s.value_entry.text = TextEdit::default();
}

pub(crate) fn apply(s: &mut State) {
    let Some(field) = s.value_entry.field.clone() else {
        return;
    };
    let Ok(v) = check(s, &field, &s.value_entry.text.text) else {
        return;
    };
    let current = crate::current_scalar(s, field.id, &field.path);
    let text_is_the_unedited_entry =
        current.map(|c| field.entry(c)).as_deref() == Some(s.value_entry.text.text.trim());
    if !text_is_the_unedited_entry {
        let comps = field.path.component();
        let normalised_by_set_at = (field.path.path())
            .and_then(|path| current_value(s, field.id, path))
            .cloned()
            .and_then(|mut value| {
                set_at(&mut value, comps, v);
                crate::scalar_at(&value, comps)
            })
            .unwrap_or(v);
        let written = set_typed(s, &field, v).is_some_and(|c| {
            (c - normalised_by_set_at).abs() <= 1e-4 * normalised_by_set_at.abs().max(1.0)
        });
        if !written {
            s.toast_what_happened("That value couldn't be applied", crate::ToastKind::Error);
        }
    }
    close(s);
}

pub(crate) fn check(s: &State, f: &ValueField, input: &str) -> Result<f32, String> {
    let x = f
        .format
        .parse(input)
        .map(ValueFormat::to_typed_precision)
        .ok_or_else(|| "Enter a number".to_string())?;
    if f.whole && x.fract() != 0.0 {
        return Err("Enter a whole number".into());
    }
    if x < f.format.shown(f.range.0) || x > f.format.shown(f.range.1) {
        return Err(f.format.between_text(f.range.0, f.range.1));
    }
    let v = f.format.stored(x);
    let v = v.clamp(f.range.0, f.range.1);
    let Field::Param {
        path: schema,
        comp: comps,
    } = &f.path
    else {
        return Ok(v);
    };
    let comps = *comps;
    let def = s
        .find_instance(f.id)
        .and_then(|i| s.engine.get()?.registry().tool(i.tool()).cloned())
        .ok_or_else(|| "This tool is no longer open".to_string())?;
    let mut value = current_value(s, f.id, schema)
        .cloned()
        .ok_or_else(|| "This tool is no longer open".to_string())?;
    set_at(&mut value, comps, v);
    match def.check_param(schema, &value) {
        Ok(()) => Ok(v),
        Err(ParamError::OutOfRange { min, max, .. }) => Err(f.format.between_text(min, max)),
        Err(ParamError::NotFinite { .. }) => Err("Enter a number".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn dialog_button(look: Look, key: &str, label: &str, tone: DialogTone) -> El {
    Button::new(key, label, ButtonStyle::Dialog { look, tone }).el()
}

const POINTER_FIELD_TEXT: TextStyle = TextStyle::new(13.5, 500.0);
const TOUCH_FIELD_TEXT: TextStyle = TextStyle::new(16.0, 500.0);

pub(crate) fn dialog_field_text(look: Look) -> TextStyle {
    match look {
        Look::Pointer => POINTER_FIELD_TEXT,
        Look::Touch => TOUCH_FIELD_TEXT,
    }
}

pub(crate) fn dialog_field(look: Look, input: El, valid: bool) -> El {
    let t = tok::theme(true);
    let (h, radius) = if look.pointer() {
        (32.0, 6.0)
    } else {
        (48.0, 10.0)
    };
    row()
        .w_full()
        .h(h)
        .px(if look.pointer() { 10.0 } else { 12.0 })
        .center_y()
        .radius(radius)
        .fill(t.bg)
        .border(1.0, if valid { t.card_border } else { DANGER })
        .child(input)
}

fn dialog(s: &State, avoid: crate::layers::Avoid) -> Option<[El; 2]> {
    let f = s.value_entry.field.as_ref()?;
    let t = tok::theme(true);
    let result = check(s, f, &s.value_entry.text.text);
    let valid = result.is_ok();
    let range = f.format.range_text(f.range);
    let input = text_input(&s.value_entry.text, dialog_field_text(Look::of(s)))
        .key(crate::value_entry::keys::VALUE_ENTRY_FIELD)
        .single_line()
        .input_mode(keyboard_for(f))
        .label(format!("{} value", f.label))
        .color(t.text)
        .w_full()
        .invalid(!valid)
        .on_edit(|s: &mut State| &mut s.value_entry.text)
        .on_submit(|s: &mut State, _| apply(s));
    let field = dialog_field(crate::Look::of(s), input, valid);
    let error = match &result {
        Err(msg) => text(msg.clone())
            .key(crate::value_entry::keys::VALUE_ENTRY_ERROR)
            .font(type_::LABEL)
            .color(DANGER)
            .role("alert")
            .wrap(),
        Ok(_) => el().key("value-entry-error-space").h(16.0).a11y_hidden(),
    };
    let cancel = dialog_button(
        crate::Look::of(s),
        "value-entry-cancel",
        "Cancel",
        DialogTone::Secondary,
    )
    .on_press(close);
    let ok = dialog_button(
        crate::Look::of(s),
        "value-entry-ok",
        "OK",
        DialogTone::Primary,
    )
    .default_button();
    let ok = if valid {
        ok.on_press(apply)
    } else {
        ok.unavailable()
    };
    let body = vec![
        text(range)
            .key(crate::value_entry::keys::VALUE_ENTRY_RANGE)
            .font(type_::LABEL)
            .color(t.text_secondary),
        field,
        error,
    ];
    let card = dialog_card(
        crate::Look::of(s),
        "value-entry-dialog",
        format!("Enter {}", f.label),
        &f.label,
        body,
        vec![cancel, ok],
    )
    .modal_tx(true, |s: &mut State, tx| {
        close_unless_within_opening_double_tap(s, tx.clock())
    });
    Some(crate::modal_layers(
        crate::Look::of(s),
        "value-entry",
        crate::Scrim::Dialog,
        card,
        avoid,
    ))
}

fn keyboard_for(f: &ValueField) -> InputMode {
    if f.range.0 < 0.0 {
        InputMode::Text
    } else if f.whole {
        InputMode::Numeric
    } else {
        InputMode::Decimal
    }
}

fn close_unless_within_opening_double_tap(s: &mut State, now: f64) {
    if now.max(s.clock) - s.value_entry.opened_secs > crate::DOUBLE_TAP_WINDOW_SECS {
        close(s);
    }
}

const POINTER_TITLE_TEXT: TextStyle = TextStyle::new(15.0, 600.0);

pub(crate) fn dialog_title_text(look: Look) -> TextStyle {
    match look {
        Look::Pointer => POINTER_TITLE_TEXT,
        Look::Touch => type_::TITLE,
    }
}

pub(crate) fn dialog_shadow(look: Look) -> Shadow {
    let (blur, y, darkness) = match look {
        Look::Pointer => (24.0, 8.0, 0.5),
        Look::Touch => (32.0, 10.0, 0.35),
    };
    Shadow {
        blur,
        y,
        color: Color::BLACK.alpha(darkness),
        ..Shadow::default()
    }
}

pub(crate) fn dialog_card(
    look: Look,
    key: &str,
    label: String,
    title: &str,
    body: Vec<El>,
    buttons: Vec<El>,
) -> El {
    let t = tok::theme(true);
    let pointer = look.pointer();
    crate::takes_presses(col())
        .key(key.to_string())
        .role("dialog")
        .label(label)
        .w_full()
        .max_w(if pointer { 440.0 } else { 360.0 })
        .shrink()
        .min_h(0.0)
        .px(20.0)
        .py(if pointer { 18.0 } else { 16.0 })
        .gap(if pointer { 14.0 } else { 12.0 })
        .radius(if pointer { 10.0 } else { 20.0 })
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(dialog_shadow(look))
        .child(
            text(title.to_string())
                .key(format!("{key}-title"))
                .font(dialog_title_text(look))
                .color(t.text)
                .role("heading")
                .wrap(),
        )
        .child(
            col()
                .key(format!("{key}-body"))
                .w_full()
                .shrink()
                .min_h(0.0)
                .gap(12.0)
                .children(body)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        )
        .child(row().w_full().gap(8.0).justify_end().children(buttons))
}

struct PopupLook {
    radius: f32,
    padding: f32,
    header_h: f32,
    title: TextStyle,
    close: f32,
    close_radius: f32,
    close_icon: f32,
}

const POINTER_POPUP: PopupLook = PopupLook {
    radius: 10.0,
    padding: 8.0,
    header_h: 32.0,
    title: POINTER_TITLE_TEXT,
    close: 24.0,
    close_radius: 6.0,
    close_icon: 14.0,
};

const TOUCH_POPUP: PopupLook = PopupLook {
    radius: 20.0,
    padding: 12.0,
    header_h: 48.0,
    title: type_::TITLE,
    close: 44.0,
    close_radius: 12.0,
    close_icon: 20.0,
};

const POPUP_MAX_W: f32 = 420.0;
const POPUP_MAX_H: f32 = 480.0;

impl PopupLook {
    fn of(look: Look) -> &'static Self {
        match look {
            Look::Pointer => &POINTER_POPUP,
            Look::Touch => &TOUCH_POPUP,
        }
    }
}

pub(crate) fn popup_card(
    s: &State,
    key: &str,
    label: String,
    title: String,
    on_close: fn(&mut State),
    body: El,
) -> El {
    let t = tok::theme(true);
    let look = Look::of(s);
    let p = PopupLook::of(look);
    let close = Button::new(
        format!("{key}-close"),
        "Close",
        ButtonStyle::DeskIcon {
            size: p.close,
            radius: p.close_radius,
            icon: p.close_icon,
        },
    )
    .icon(s, UiIcon::Close)
    .el()
    .opacity(CLOSE_ICON_OPACITY)
    .on_press(on_close);
    let header = row()
        .key(format!("{key}-header"))
        .w_full()
        .h(p.header_h)
        .pl(4.0)
        .gap(8.0)
        .center_y()
        .child(
            text(title)
                .key(format!("{key}-title"))
                .font(p.title)
                .color(t.text)
                .role("heading")
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        )
        .child(close);
    crate::takes_presses(col())
        .key(key.to_string())
        .role("dialog")
        .label(label)
        .w_full()
        .max_w(POPUP_MAX_W)
        .max_h(POPUP_MAX_H)
        .padding(p.padding)
        .gap(p.padding)
        .radius(p.radius)
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(dialog_shadow(look))
        .modal(true, on_close)
        .child(header)
        .child(crate::settings_ui::hairline())
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(body)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        )
}

const CLOSE_ICON_OPACITY: f32 = 0.75;

struct CheckboxLook {
    h: f32,
    gap: f32,
    radius: f32,
    box_: f32,
    box_radius: f32,
    box_border: f32,
    check: f32,
    label: TextStyle,
}

const POINTER_CHECKBOX: CheckboxLook = CheckboxLook {
    h: 30.0,
    gap: 8.0,
    radius: 6.0,
    box_: 16.0,
    box_radius: 4.0,
    box_border: 1.5,
    check: 12.0,
    label: TextStyle::new(13.0, 500.0),
};

const TOUCH_CHECKBOX: CheckboxLook = CheckboxLook {
    h: 48.0,
    gap: 12.0,
    radius: 12.0,
    box_: 22.0,
    box_radius: 6.0,
    box_border: 2.0,
    check: 16.0,
    label: type_::BODY,
};

impl CheckboxLook {
    fn of(look: Look) -> &'static Self {
        match look {
            Look::Pointer => &POINTER_CHECKBOX,
            Look::Touch => &TOUCH_CHECKBOX,
        }
    }
}

pub(crate) fn dialog_checkbox(s: &State, key: &str, label: &str, checked: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let c = CheckboxLook::of(Look::of(s));
    let box_ = el()
        .size(c.box_, c.box_)
        .radius(c.box_radius)
        .center()
        .fill(if checked { accent } else { Color::TRANSPARENT })
        .border(
            c.box_border,
            if checked { accent } else { t.text_secondary },
        )
        .children(checked.then(|| crate::icon(s, UiIcon::Check, c.check)))
        .a11y_hidden();
    row()
        .key(key.to_string())
        .h(c.h)
        .px(4.0)
        .gap(c.gap)
        .center_y()
        .radius(c.radius)
        .hover(t.hover)
        .press(t.press)
        .role("checkbox")
        .checked(checked)
        .label(label)
        .child(box_)
        .child(
            text(label.to_string())
                .font(c.label)
                .color(t.text)
                .a11y_hidden(),
        )
}

pub(crate) fn open_a_single_tap_whose_window_passed(
    s: &mut State,
    clock: f64,
) -> crate::needs::Needs {
    match s.matrix_taps.take_a_single_tap_whose_window_passed(clock) {
        Some(field) => {
            open(s, field, clock);
            crate::needs::Needs::REBUILD
        }
        None => crate::needs::Needs::NOTHING,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_ranges_get_the_text_keyboard_because_the_decimal_keypad_has_no_minus() {
        let field = |range, whole| ValueField {
            id: InstanceId::for_test(0),
            path: Field::Density,
            label: String::new(),
            range,
            format: ValueFormat::WHOLE_PERCENT_OF_ONE,
            whole,
        };
        assert_eq!(keyboard_for(&field((-1.0, 1.0), false)), InputMode::Text);
        assert_eq!(keyboard_for(&field((-100.0, 100.0), true)), InputMode::Text);
        assert_eq!(keyboard_for(&field((0.0, 1.0), false)), InputMode::Decimal);
        assert_eq!(keyboard_for(&field((0.0, 100.0), true)), InputMode::Numeric);
    }
}

pub(crate) mod keys {
    pub(crate) const VALUE_ENTRY_ERROR: &str = "value-entry-error";
    pub(crate) const VALUE_ENTRY_FIELD: &str = "value-entry-field";
    pub(crate) const VALUE_ENTRY_INLINE: &str = "value-entry-inline";
    pub(crate) const VALUE_ENTRY_RANGE: &str = "value-entry-range";
}
