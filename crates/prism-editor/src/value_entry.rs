use crate::document::{Progress};
use crate::{Field, Look, State, current_value, set_at, set_param};
use prism_core::ParamError;
use prism_core::edit::InstanceId;
use prism_core::params::ParamUnit;
use rune::tok::{self, TextStyle, type_};
use rune::{
    Align, Color, El, InputMode, Key, KeyEvent, ScrollSpec, Side, TextEdit, col, el, row, text,
    text_input,
};

const INLINE_W: f32 = 76.0;
const INLINE_H: f32 = 22.0;

pub(crate) const DANGER: Color = Color {
    r: 0.90,
    g: 0.30,
    b: 0.28,
    a: 1.0,
};

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Units {
    pub unit: ParamUnit,
    pub scale: f32,
    pub decimals: usize,
}

impl Units {
    pub(crate) fn of_slider(unit: ParamUnit, range: (f32, f32), step: f32) -> Self {
        let whole_step = step >= 1.0 && step.fract() == 0.0;
        let whole_range =
            (range.1 - range.0) >= 10.0 && range.0.fract() == 0.0 && range.1.fract() == 0.0;
        let decimals = match unit {
            ParamUnit::Stops => 2,
            ParamUnit::Kelvin | ParamUnit::Percent => 0,
            ParamUnit::Degrees | ParamUnit::SourcePixels => 1,
            u if u.shown_as_a_plain_number() && (whole_step || whole_range) => 0,
            _ => 2,
        };
        Self {
            unit,
            scale: 1.0,
            decimals,
        }
    }

    pub(crate) const PERCENT_OF_ONE: Self = Self {
        unit: ParamUnit::Percent,
        scale: 100.0,
        decimals: 0,
    };

    fn suffix(self) -> &'static str {
        match self.unit {
            ParamUnit::Stops => " EV",
            ParamUnit::Kelvin => " K",
            ParamUnit::Degrees => "°",
            ParamUnit::Percent => "%",
            ParamUnit::SourcePixels => " px",
            _ => "",
        }
    }

    fn number(self, v: f32) -> String {
        let s = format!("{:.*}", self.decimals, v * self.scale);
        let s = if s.contains('.') {
            s.trim_end_matches('0').trim_end_matches('.').to_string()
        } else {
            s
        };
        if s == "-0" { "0".into() } else { s }
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ValueField {
    pub id: InstanceId,
    pub path: Field,
    pub label: String,
    pub range: (f32, f32),
    pub units: Units,
    pub whole: bool,
}

pub(crate) fn open(s: &mut State, field: ValueField, now: f64) {
    let Some(v) = crate::current_scalar(s, field.id, &field.path) else {
        return;
    };
    let mut edit = TextEdit::new(field.units.number(v));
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
    set_param(s, f.id, &f.path, next, Progress::Completed);
    let shown = crate::current_scalar(s, f.id, &f.path).unwrap_or(next);
    let mut edit = TextEdit::new(f.units.number(shown));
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
    let f = s.value_entry.field.as_ref().filter(|_| s.value_entry.inline.is_some())?;
    let t = tok::theme(true);
    let result = check(s, f, &s.value_entry.text.text);
    let valid = result.is_ok();
    let input = text_input(&s.value_entry.text, TextStyle::new(12.5, 500.0))
        .key("value-entry-field")
        .single_line()
        .input_mode(keyboard_for(f))
        .label(format!("{} value", f.label))
        .color(t.text)
        .w_full()
        .invalid(!valid)
        .on_edit(|s: &mut State| &mut s.value_entry.text)
        .on_submit(|s: &mut State, _| apply(s))
        .on_input_key(|s: &mut State, ev: &KeyEvent, _: &mut rune::Tx| inline_key(s, ev));
    let anchor = format!("{}-value", crate::param_key(f.id, &f.path));
    let help = match result {
        Ok(_) => format!(
            "{} to {}{} · ↑/↓ to step, Shift for ×10",
            f.units.number(f.range.0),
            f.units.number(f.range.1),
            f.units.suffix()
        ),
        Err(msg) => msg,
    };
    Some(
        row()
            .key("value-entry-inline")
            .role("dialog")
            .label(format!("Enter {}", f.label))
            .w(INLINE_W)
            .h(INLINE_H)
            .px(6.0)
            .center_y()
            .radius(4.0)
            .fill(t.bg)
            .border(
                1.0,
                if valid { tok::accent(0, true) } else { DANGER },
            )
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
    let text_is_the_unedited_label = current.map(|c| field.units.number(c)).as_deref() == Some(s.value_entry.text.text.trim());
    if !text_is_the_unedited_label {
        let comps = field.path.component();
        let normalised_by_set_at = (field.path.path())
            .and_then(|path| current_value(s, field.id, path))
            .cloned()
            .and_then(|mut value| {
                set_at(&mut value, comps, v);
                crate::scalar_at(&value, comps)
            })
            .unwrap_or(v);
        set_param(s, field.id, &field.path, v, Progress::Completed);
        let written = crate::current_scalar(s, field.id, &field.path)
            .is_some_and(|c| (c - normalised_by_set_at).abs() <= 1e-4 * normalised_by_set_at.abs().max(1.0));
        if !written {
            s.show_toast("That value couldn't be applied", crate::ToastKind::Error);
        }
    }
    close(s);
}

pub(crate) fn check(s: &State, f: &ValueField, input: &str) -> Result<f32, String> {
    let t = input.trim().to_lowercase().replace('\u{2212}', "-");
    let suffix = f.units.suffix().trim().to_lowercase();
    let t = t.strip_suffix(suffix.as_str()).unwrap_or(&t).trim();
    let t = if f.units.decimals > 0 && !t.contains('.') {
        t.replacen(',', ".", 1)
    } else {
        t.to_string()
    };
    let x: f32 = t
        .parse()
        .ok()
        .filter(|x: &f32| x.is_finite())
        .ok_or_else(|| "Enter a number".to_string())?;
    if f.whole && x.fract() != 0.0 {
        return Err("Enter a whole number".into());
    }
    let v = x / f.units.scale;
    let between = |lo: f32, hi: f32| {
        format!(
            "Must be between {} and {}{}",
            f.units.number(lo),
            f.units.number(hi),
            f.units.suffix()
        )
    };
    let at_display_precision = |v: f32| {
        f.units
            .number(v)
            .parse::<f32>()
            .unwrap_or(v * f.units.scale)
    };
    if x < at_display_precision(f.range.0) || x > at_display_precision(f.range.1) {
        return Err(between(f.range.0, f.range.1));
    }
    let v = v.clamp(f.range.0, f.range.1);
    let Field::Param { path: schema, comp: comps } = &f.path else {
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
        Err(ParamError::OutOfRange { min, max, .. }) => Err(between(min, max)),
        Err(ParamError::NotFinite { .. }) => Err("Enter a number".into()),
        Err(e) => Err(e.to_string()),
    }
}

pub(crate) fn dialog_button(look: Look, key: &str, label: &str, primary: bool) -> El {
    let t = tok::theme(true);
    let (h, radius, min_w, font) = if look.pointer() {
        (30.0, 6.0, 80.0, TextStyle::new(13.0, 600.0))
    } else {
        (48.0, 24.0, 88.0, TextStyle::new(15.0, 600.0))
    };
    el().key(key.to_string())
        .min_w(min_w)
        .h(h)
        .px(if look.pointer() { 14.0 } else { 16.0 })
        .radius(radius)
        .center()
        .role("button")
        .label(label.to_string())
        .fill(if primary {
            tok::accent(0, true)
        } else if look.pointer() {
            Color::WHITE.alpha(0.08)
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(if look.pointer() { 1.0 } else { 0.96 })
        .child(
            text(label.to_string())
                .font(font)
                .color(if primary { Color::WHITE } else { t.text })
                .a11y_hidden(),
        )
}

pub(crate) fn dialog_field(look: Look, input: El, valid: bool) -> El {
    let t = tok::theme(true);
    let (h, radius) = if look.pointer() { (32.0, 6.0) } else { (48.0, 10.0) };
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
    let range = format!(
        "{} to {}{}",
        f.units.number(f.range.0),
        f.units.number(f.range.1),
        f.units.suffix()
    );
    let input = text_input(&s.value_entry.text, TextStyle::new(17.0, 500.0))
        .key("value-entry-field")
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
            .key("value-entry-error")
            .font(type_::LABEL)
            .color(DANGER)
            .role("alert")
            .wrap(),
        Ok(_) => el().key("value-entry-error-space").h(16.0).a11y_hidden(),
    };
    let cancel = dialog_button(crate::Look::of(s), "value-entry-cancel", "Cancel", false).on_press(close);
    let ok = dialog_button(crate::Look::of(s), "value-entry-ok", "OK", true).default_button();
    let ok = if valid {
        ok.on_press(apply)
    } else {
        ok.disabled(true).opacity(0.38)
    };
    let body = vec![
        text(range)
            .key("value-entry-range")
            .font(type_::LABEL)
            .color(t.text_secondary),
        field,
        error,
    ];
    let card = dialog_card(crate::Look::of(s),
        "value-entry-dialog",
        format!("Enter {}", f.label),
        &f.label,
        body,
        vec![cancel, ok],
    )
    .modal_tx(true, |s: &mut State, tx| {
        close_unless_within_opening_double_tap(s, tx.clock())
    });
    Some(crate::modal_layers(crate::Look::of(s), "value-entry", crate::Scrim::Dialog, card, avoid))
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
        .child(
            text(title.to_string())
                .key(format!("{key}-title"))
                .font(if pointer {
                    TextStyle::new(15.0, 600.0)
                } else {
                    type_::TITLE
                })
                .color(t.text)
                .nowrap(),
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

pub(crate) fn open_a_single_tap_whose_window_passed(s: &mut State, clock: f64) -> crate::needs::Needs {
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
    fn numbers_use_the_label_precision_and_scale() {
        let k = Units::of_slider(ParamUnit::Kelvin, (2000.0, 12000.0), 0.0);
        assert_eq!(k.number(6500.4), "6500");
        let ev = Units::of_slider(ParamUnit::Stops, (-5.0, 5.0), 0.0);
        assert_eq!(ev.number(0.35), "0.35");
        assert_eq!(ev.number(-0.001), "0");
        assert_eq!(Units::PERCENT_OF_ONE.number(0.42), "42");
        let plain = Units::of_slider(ParamUnit::Plain, (-100.0, 100.0), 0.0);
        assert_eq!(plain.number(-20.0), "-20");
    }

    #[test]
    fn signed_ranges_get_the_text_keyboard_because_the_decimal_keypad_has_no_minus() {
        let field = |range, whole| ValueField {
            id: InstanceId::for_test(0),
            path: Field::Density,
            label: String::new(),
            range,
            units: Units::PERCENT_OF_ONE,
            whole,
        };
        assert_eq!(keyboard_for(&field((-1.0, 1.0), false)), InputMode::Text);
        assert_eq!(keyboard_for(&field((-100.0, 100.0), true)), InputMode::Text);
        assert_eq!(keyboard_for(&field((0.0, 1.0), false)), InputMode::Decimal);
        assert_eq!(keyboard_for(&field((0.0, 100.0), true)), InputMode::Numeric);
    }
}
