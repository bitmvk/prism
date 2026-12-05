//! Typing a number into a control: tapping a slider's value label (or a matrix cell) opens a
//! modal dialog with a numeric field. The text is checked as the user types, in the units the
//! label shows, against the control's range and the core's own validation
//! ([`ToolDef::check_param`]); OK (or Return) writes it through [`crate::set_param`], the same
//! path a drag takes, so linked values, `on_change` and pending-instance commit behave alike.

use crate::{Quality, Seg, State, current_value, set_at, set_param, split_path};
use prism_core::ParamError;
use prism_core::edit::InstanceId;
use prism_core::params::Unit;
use rune::tok::{self, TextStyle, type_};
use rune::{Color, El, InputMode, ScrollSpec, TextEdit, col, el, row, text, text_input};

/// Error ink, as the error toast's dot.
pub(crate) const DANGER: Color = Color {
    r: 0.90,
    g: 0.30,
    b: 0.28,
    a: 1.0,
};

/// How a control's number is shown: in `unit`, as the parameter value times `scale` (100 for
/// a 0..1 saturation the label shows as a percent), with `decimals` digits.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Units {
    pub unit: Unit,
    pub scale: f32,
    pub decimals: usize,
}

impl Units {
    /// The parameter's own units, at the precision [`crate::slider_text`] uses for the label.
    pub(crate) fn of_slider(unit: Unit, range: (f32, f32), step: f32) -> Self {
        let whole_step = step >= 1.0 && step.fract() == 0.0;
        let whole_range =
            (range.1 - range.0) >= 10.0 && range.0.fract() == 0.0 && range.1.fract() == 0.0;
        let decimals = match unit {
            Unit::Stops => 2,
            Unit::Kelvin | Unit::Percent => 0,
            Unit::Degrees | Unit::SourcePixels => 1,
            Unit::None if whole_step || whole_range => 0,
            Unit::None => 2,
        };
        Self {
            unit,
            scale: 1.0,
            decimals,
        }
    }

    /// A 0..1 value shown as a whole percent.
    pub(crate) const PERCENT_OF_ONE: Self = Self {
        unit: Unit::Percent,
        scale: 100.0,
        decimals: 0,
    };

    fn suffix(self) -> &'static str {
        match self.unit {
            Unit::Stops => " EV",
            Unit::Kelvin => " K",
            Unit::Degrees => "°",
            Unit::Percent => "%",
            Unit::SourcePixels => " px",
            Unit::None => "",
        }
    }

    /// `v` (in parameter units) as display text without the unit suffix, trailing zeros
    /// trimmed ("6500", "0.35", "-20").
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

/// One number a value dialog edits.
#[derive(Clone, Debug)]
pub(crate) struct ValueField {
    pub id: InstanceId,
    /// The control's path, with the component step for Wheel, Matrix… numbers.
    pub path: Vec<Seg>,
    pub label: String,
    /// Allowed values, in parameter units (the control's range).
    pub range: (f32, f32),
    pub units: Units,
    /// Whole numbers only (Int parameters).
    pub whole: bool,
}

/// Opens the dialog for `field` at clock time `now`, prefilled with its current value
/// (selected, so typing replaces it).
pub(crate) fn open(s: &mut State, field: ValueField, now: f64) {
    let Some(v) = crate::current_scalar(s, field.id, &field.path) else {
        return;
    };
    let mut edit = TextEdit::new(field.units.number(v));
    edit.anchor = 0;
    edit.focus = edit.text.len();
    s.value_text = edit;
    s.value_entry = Some(field);
    s.value_entry_opened = now;
}

pub(crate) fn close(s: &mut State) {
    s.value_entry = None;
    s.value_text = TextEdit::default();
}

/// Applies the typed value when it is valid, and closes the dialog; an invalid value keeps
/// it open (OK is disabled then; Return lands here too). The label's rounded value left as it
/// was writes nothing, so OK alone never rounds the stored value.
pub(crate) fn apply(s: &mut State) {
    let Some(field) = s.value_entry.clone() else {
        return;
    };
    let Ok(v) = check(s, &field, &s.value_text.text) else {
        return;
    };
    let current = crate::current_scalar(s, field.id, &field.path);
    if current.map(|c| field.units.number(c)).as_deref() != Some(s.value_text.text.trim()) {
        // What the write stores: `set_at` may normalise it (a hue of 360° is 0°).
        let (_, comps) = split_path(&field.path);
        let expected = current_value(s, field.id, &field.path)
            .filter(|_| !matches!(field.path[..], [Seg::Density]))
            .cloned()
            .and_then(|mut value| {
                set_at(&mut value, comps, v);
                crate::scalar_at(&value, comps)
            })
            .unwrap_or(v);
        set_param(s, field.id, &field.path, v, Quality::Final);
        let written = crate::current_scalar(s, field.id, &field.path)
            .is_some_and(|c| (c - expected).abs() <= 1e-4 * expected.abs().max(1.0));
        if !written {
            s.show_toast("That value couldn't be applied", crate::ToastKind::Error);
        }
    }
    close(s);
}

/// Parses `input` (display units, optionally followed by the field's own unit, `.` or `,`
/// decimals) and returns the value in parameter units, or the message to show under the
/// field. A comma in a whole-number field is refused: "6,500" would be ambiguous.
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
    // Compare in display units at display precision, so the shown bounds are accepted.
    let shown = |v: f32| {
        f.units
            .number(v)
            .parse::<f32>()
            .unwrap_or(v * f.units.scale)
    };
    if x < shown(f.range.0) || x > shown(f.range.1) {
        return Err(between(f.range.0, f.range.1));
    }
    let v = v.clamp(f.range.0, f.range.1);
    if matches!(f.path[..], [Seg::Density]) {
        return Ok(v);
    }
    // The core's check on the whole value the write would produce.
    let (schema, comps) = split_path(&f.path);
    let def = s
        .find_instance(f.id)
        .and_then(|i| s.engine.as_ref()?.registry().tool(&i.tool).cloned())
        .ok_or_else(|| "This tool is no longer open".to_string())?;
    let mut value = current_value(s, f.id, &f.path)
        .cloned()
        .ok_or_else(|| "This tool is no longer open".to_string())?;
    set_at(&mut value, comps, v);
    match def.check_param(&schema, &value) {
        Ok(()) => Ok(v),
        Err(ParamError::OutOfRange { min, max, .. }) => Err(between(min, max)),
        Err(ParamError::NotFinite { .. }) => Err("Enter a number".into()),
        Err(e) => Err(e.to_string()),
    }
}

/// A text button at the bottom of a dialog.
pub(crate) fn dialog_button(key: &str, label: &str, primary: bool) -> El {
    let t = tok::theme(true);
    el().key(key.to_string())
        .min_w(88.0)
        .h(48.0)
        .px(16.0)
        .radius(24.0)
        .center()
        .role("button")
        .label(label.to_string())
        .fill(if primary {
            tok::accent(0, true)
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.96)
        .child(
            text(label.to_string())
                .font(TextStyle::new(15.0, 600.0))
                .color(if primary { Color::WHITE } else { t.text })
                .a11y_hidden(),
        )
}

/// A dialog's single-line text field box around `input`.
pub(crate) fn dialog_field(input: El, valid: bool) -> El {
    let t = tok::theme(true);
    row()
        .w_full()
        .h(48.0)
        .px(12.0)
        .center_y()
        .radius(10.0)
        .fill(t.bg)
        .border(1.0, if valid { t.card_border } else { DANGER })
        .child(input)
}

/// The modal dialog over the whole window, when one is open: a scrim and a centred card with
/// the parameter name, its range, the field, an inline error, and Cancel / OK. `avoid` is what
/// covers the window's top and bottom (system bars, the on-screen keyboard), which the card
/// stays clear of.
pub(crate) fn dialog(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    let f = s.value_entry.as_ref()?;
    let t = tok::theme(true);
    let result = check(s, f, &s.value_text.text);
    let valid = result.is_ok();
    let range = format!(
        "{} to {}{}",
        f.units.number(f.range.0),
        f.units.number(f.range.1),
        f.units.suffix()
    );
    // Android's decimal keypad has no minus key; signed ranges get the text keyboard.
    let mode = if f.range.0 < 0.0 {
        InputMode::Text
    } else if f.whole {
        InputMode::Numeric
    } else {
        InputMode::Decimal
    };
    let input = text_input(&s.value_text, TextStyle::new(17.0, 500.0))
        .key("value-entry-field")
        .single_line()
        .input_mode(mode)
        .label(format!("{} value", f.label))
        .color(t.text)
        .w_full()
        .invalid(!valid)
        .on_edit(|s: &mut State| &mut s.value_text)
        .on_submit(|s: &mut State, _| apply(s));
    let field = dialog_field(input, valid);
    let error = match &result {
        Err(msg) => text(msg.clone())
            .key("value-entry-error")
            .font(type_::LABEL)
            .color(DANGER)
            .role("alert")
            .wrap(),
        Ok(_) => el().key("value-entry-error-space").h(16.0).a11y_hidden(),
    };
    let cancel = dialog_button("value-entry-cancel", "Cancel", false).on_press(close);
    let ok = dialog_button("value-entry-ok", "OK", true).default_button();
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
    let card = dialog_card(
        "value-entry-dialog",
        format!("Enter {}", f.label),
        &f.label,
        body,
        vec![cancel, ok],
    )
    // The second tap of a double-tap on the label lands on the scrim: don't dismiss then.
    .modal_tx(true, |s: &mut State, tx| {
        if tx.clock().max(s.clock) - s.value_entry_opened > crate::DOUBLE_TAP_WINDOW_SECS {
            close(s);
        }
    });
    Some(crate::modal_layers("value-entry", 0.55, card, avoid))
}

/// A dialog's card: `title`, `body` and a row of `buttons` at the bottom right. A tap on its
/// background stays on it. When the
/// window is too short for it (a landscape phone with the keyboard up), the card shrinks to the
/// space [`crate::modal_layers`] leaves and only its body scrolls, so the title and the
/// buttons stay in view.
pub(crate) fn dialog_card(
    key: &str,
    label: String,
    title: &str,
    body: Vec<El>,
    buttons: Vec<El>,
) -> El {
    let t = tok::theme(true);
    crate::takes_presses(col())
        .key(key.to_string())
        .role("dialog")
        .label(label)
        .w_full()
        .max_w(360.0)
        .shrink()
        .min_h(0.0)
        .px(20.0)
        .py(16.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .child(
            text(title.to_string())
                .key(format!("{key}-title"))
                .font(type_::TITLE)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn numbers_use_the_label_precision_and_scale() {
        let k = Units::of_slider(Unit::Kelvin, (2000.0, 12000.0), 0.0);
        assert_eq!(k.number(6500.4), "6500");
        let ev = Units::of_slider(Unit::Stops, (-5.0, 5.0), 0.0);
        assert_eq!(ev.number(0.35), "0.35");
        assert_eq!(ev.number(-0.001), "0");
        assert_eq!(Units::PERCENT_OF_ONE.number(0.42), "42");
        let plain = Units::of_slider(Unit::None, (-100.0, 100.0), 0.0);
        assert_eq!(plain.number(-20.0), "-20");
    }
}
