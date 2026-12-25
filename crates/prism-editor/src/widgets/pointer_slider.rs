use super::{Slider, SliderFit, SliderScale, SliderTrack};
use crate::document::Progress;
use crate::value_entry::{self, ValueField};
use crate::value_format::is_whole_step;
use crate::{ButtonFeel, IntoButton};
use crate::{Field, State, current_scalar, param_key, set_param};
use prism_core::edit::InstanceId;
use rune::{
    Color, Cursor, Drag, El, Phase, Pixels, TextStyle, Tx, WheelEvent, col, el, row, text, tok,
};
use std::time::Duration;

const LABEL_H: f32 = 18.0;
const TRACK_H: f32 = 18.0;
const ROW_H: f32 = LABEL_H + TRACK_H;
const VALUE_MIN_W: f32 = 36.0;
const PICK_W: f32 = 26.0;
const GAP: f32 = 8.0;
const KNOB_D: f32 = 11.0;
const BAR_H: f32 = 2.5;
const GRADIENT_BAR_H: f32 = 5.0;
const DEFAULT_TICK_H: f32 = 8.0;
const FONT: TextStyle = TextStyle::new(12.5, 400.0);
const VALUE_FONT: TextStyle = TextStyle::new(12.5, 500.0);
pub(crate) const NUDGE_SETTLE: Duration = Duration::from_millis(350);

impl SliderScale {
    fn knob_centre(self, v: f32, track_w: f32) -> f32 {
        KNOB_D * 0.5 + self.frac(v) * travel(track_w)
    }

    fn value_at(self, x: f32, track_w: f32) -> f32 {
        let frac = (x - KNOB_D * 0.5) / travel(track_w);
        self.snap(self.moved_along_the_track(self.lo, frac))
    }

    fn notch_size_at(self, v: f32) -> f32 {
        (self.notched(v, 1.0) - v).max(v - self.notched(v, -1.0))
    }

    fn nudged(self, v: f32, e: &WheelEvent, track_w: f32) -> f32 {
        let along = if e.dx.abs() > e.dy.abs() { e.dx } else { e.dy };
        if e.precise {
            self.moved_along_the_track(v, along / travel(track_w))
        } else {
            self.notched(v, along.signum())
        }
    }
}

fn travel(track_w: f32) -> f32 {
    (track_w - KNOB_D).max(1.0)
}

pub(crate) struct Nudge {
    id: InstanceId,
    path: Field,
    scale: SliderScale,
    wrote: f32,
    last_clock: f64,
}

pub(crate) fn settle_nudge(s: &mut State, tx: &mut Tx) -> crate::needs::Needs {
    use crate::needs::Needs;
    let Some(n) = &s.desk.pointer_nudge else {
        return Needs::NOTHING;
    };
    let quiet = s.clock - n.last_clock;
    if quiet < NUDGE_SETTLE.as_secs_f64() {
        tx.wake_after(NUDGE_SETTLE.saturating_sub(Duration::from_secs_f64(quiet)));
        return Needs::NOTHING;
    }
    let Some(n) = s.desk.pointer_nudge.take() else {
        return Needs::NOTHING;
    };
    if current_scalar(s, n.id, &n.path) == Some(n.wrote) {
        let settled = n.scale.snap(n.wrote);
        set_param(s, n.id, &n.path, settled, Progress::Completed);
    }
    Needs::REBUILD
}

pub(crate) fn slider(sl: Slider) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let Slider {
        id,
        path,
        label,
        value,
        default,
        range,
        step,
        format,
        width,
        track,
        lock,
        pick,
        fit,
    } = sl;
    assert_eq!(
        fit,
        SliderFit::Pointer,
        "a touch slider is drawn by widgets::slider"
    );
    let value_text = format.label(value);
    let scale = SliderScale::new(range, step, format);
    let modified = scale.differs(value, default);
    let bipolar = scale.is_bipolar(default);
    let shown = scale.clamp(value);
    let default = scale.clamp(default);
    let track_w = width.max(KNOB_D * 4.0);
    let key = param_key(id, path);

    let label_el = text(label.to_string())
        .font(FONT)
        .color(if modified { t.text } else { t.text_secondary })
        .a11y_hidden();
    let label_el = match lock {
        Some(_) => label_el.nowrap(),
        None => label_el.truncate(),
    };
    let reset_path = path.clone();
    let label_cell = row()
        .key(crate::widgets::keys::label(&key))
        .h(LABEL_H)
        .center_y()
        .help(format!("Double-click to reset {label}"))
        .child(label_el)
        .on_double_press(move |s: &mut State| {
            set_param(s, id, &reset_path, default, Progress::Completed)
        });

    let knob_x = scale.knob_centre(shown, track_w);
    let def_x = scale.knob_centre(default, track_w);
    let bar = |h: f32| {
        el().w(track_w)
            .h(h)
            .absolute(0.0, (TRACK_H - h) * 0.5)
            .radius(h * 0.5)
    };
    let mut control = el()
        .key(key.clone())
        .role("slider")
        .label(label.to_string())
        .range_value(f64::from(shown), f64::from(scale.lo), f64::from(scale.hi))
        .range_step(f64::from(scale.notch_size_at(shown)))
        .a11y_value(value_text.clone())
        .focusable(true)
        .size(track_w, TRACK_H)
        .cursor(Cursor::Pointer)
        .hover_group();
    control = match track {
        SliderTrack::Standard => {
            let (fill_x, fill_w) = if bipolar {
                (knob_x.min(def_x), (knob_x - def_x).abs())
            } else {
                (0.0, knob_x)
            };
            control
                .child(bar(BAR_H).key("track").fill(t.control_off).a11y_hidden())
                .child(
                    el().key("fill")
                        .size(fill_w, BAR_H)
                        .absolute(fill_x, (TRACK_H - BAR_H) * 0.5)
                        .radius(BAR_H * 0.5)
                        .fill(if modified {
                            accent
                        } else {
                            t.text_secondary.alpha(0.5)
                        })
                        .a11y_hidden(),
                )
        }
        SliderTrack::Gradient(px) => control.child(gradient_bar(&px, track_w)),
    };
    if bipolar {
        control = control.child(
            el().key("default-tick")
                .size(1.5, DEFAULT_TICK_H)
                .absolute(def_x - 0.75, (TRACK_H - DEFAULT_TICK_H) * 0.5)
                .fill(t.text_secondary.alpha(0.6))
                .a11y_hidden(),
        );
    }
    let knob = el()
        .key("knob")
        .size(KNOB_D, KNOB_D)
        .absolute(knob_x - KNOB_D * 0.5, (TRACK_H - KNOB_D) * 0.5)
        .radius(KNOB_D * 0.5)
        .fill(Color::WHITE)
        .group_opacity(0.8, 1.0)
        .border(1.0, Color::BLACK.alpha(0.35))
        .a11y_hidden();

    let drag_path = path.clone();
    let wheel_path = path.clone();
    let double_path = path.clone();
    let step_path = path.clone();
    let set_path = path.clone();
    let drag_key = key.clone();
    control = control
        .child(knob)
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let at = scale.value_at(d.x, d.w);
            match d.phase {
                Phase::Down => {
                    d.data = current_scalar(s, id, &drag_path).unwrap_or(shown);
                    s.drag_moved.insert(drag_key.clone());
                    tx.instant();
                    set_param(s, id, &drag_path, at, Progress::GestureStep);
                }
                Phase::Move => {
                    tx.instant();
                    set_param(s, id, &drag_path, at, Progress::GestureStep);
                }
                Phase::Up => {
                    s.drag_moved.remove(&drag_key);
                    let to = if d.cancelled() { d.data } else { at };
                    set_param(s, id, &drag_path, to, Progress::Completed);
                }
            }
        })
        .on_double_press(move |s: &mut State| {
            set_param(s, id, &double_path, default, Progress::Completed)
        })
        .on_wheel(move |s: &mut State, e: WheelEvent, tx: &mut Tx| {
            let now = current_scalar(s, id, &wheel_path).unwrap_or(shown);
            let next = scale.nudged(now, &e, track_w);
            if next != now {
                tx.instant();
                set_param(s, id, &wheel_path, next, Progress::GestureStep);
            }
            s.desk.pointer_nudge = Some(Nudge {
                id,
                path: wheel_path.clone(),
                scale,
                wrote: current_scalar(s, id, &wheel_path).unwrap_or(next),
                last_clock: tx.clock(),
            });
            tx.wake_after(NUDGE_SETTLE);
            true
        })
        .on_step(move |s: &mut State, delta: i32, _tx| {
            let now = current_scalar(s, id, &step_path).unwrap_or(shown);
            let next = scale.snap(scale.notched(now, delta as f32));
            set_param(s, id, &step_path, next, Progress::Completed);
        })
        .on_set_value(move |s: &mut State, target: f64, _tx| {
            if target.is_finite() {
                let next = scale.snap(target as f32);
                set_param(s, id, &set_path, next, Progress::Completed);
            }
        });

    let field = ValueField {
        id,
        path: path.clone(),
        label: label.to_string(),
        range: (scale.lo, scale.hi),
        format,
        whole: is_whole_step(step),
    };
    let value_cell = row()
        .min_w(VALUE_MIN_W)
        .h(LABEL_H)
        .px(4.0)
        .radius(4.0)
        .justify_end()
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .cursor(Cursor::Text)
        .into_button(
            crate::widgets::keys::value(&key),
            format!("{label} {value_text}, enter a value"),
            ButtonFeel::Plain,
        )
        .el()
        .help("Click to type a value")
        .child(
            text(value_text)
                .font(VALUE_FONT)
                .color(if modified { accent } else { t.text })
                .nowrap()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let now = tx.clock().max(s.clock);
            value_entry::open_inline(s, field.clone(), scale, now);
        });

    let name_cell = match lock {
        Some(lock) => row()
            .grow(1.0)
            .min_w(0.0)
            .gap(GAP)
            .center_y()
            .child(label_cell)
            .child(lock),
        None => label_cell.grow(1.0).min_w(0.0),
    };
    let top = row()
        .w_full()
        .h(LABEL_H)
        .gap(GAP)
        .center_y()
        .child(name_cell)
        .child(value_cell)
        .children(pick.map(|p| row().w(PICK_W).justify_center().child(p)));
    col()
        .key(format!("{key}-row"))
        .w_full()
        .h(ROW_H)
        .child(top)
        .child(control)
}

fn gradient_bar(px: &Pixels, track_w: f32) -> El {
    el().key("track-gradient")
        .size(track_w, GRADIENT_BAR_H)
        .absolute(0.0, (TRACK_H - GRADIENT_BAR_H) * 0.5)
        .radius(GRADIENT_BAR_H * 0.5)
        .pixels(px)
        .border(0.75, Color::WHITE.alpha(0.14))
        .a11y_hidden()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::value_format::ValueFormat;
    use prism_core::params::ParamUnit;

    const WHOLE: ValueFormat = ValueFormat::WHOLE_DEGREES;

    #[test]
    fn a_press_on_the_track_lands_on_the_value_under_the_pointer() {
        let sc = SliderScale::new((-100.0, 100.0), 1.0, WHOLE);
        let w = 200.0;
        assert_eq!(sc.value_at(KNOB_D * 0.5, w), -100.0);
        assert_eq!(sc.value_at(w - KNOB_D * 0.5, w), 100.0);
        assert_eq!(sc.value_at(w * 0.5, w), 0.0);
        assert_eq!(sc.value_at(-50.0, w), -100.0, "clamped below");
    }

    #[test]
    fn a_wheel_notch_moves_one_step_and_a_trackpad_moves_by_distance() {
        let sc = SliderScale::new((0.0, 100.0), 1.0, WHOLE);
        let notch = |dy: f32, precise: bool| WheelEvent::new(0.0, dy).precise(precise);
        assert_eq!(sc.nudged(50.0, &notch(40.0, false), 200.0), 51.0);
        assert_eq!(sc.nudged(50.0, &notch(-40.0, false), 200.0), 49.0);
        let moved = sc.nudged(50.0, &notch(travel(200.0) * 0.1, true), 200.0);
        assert_eq!(moved, 60.0, "a tenth of the track is a tenth of the range");
    }

    fn temperature() -> SliderScale {
        let range = (2000.0, 50000.0);
        SliderScale::new(range, 0.0, ValueFormat::of(ParamUnit::Kelvin, range, 0.0))
    }

    fn inverse_root(kelvin: f32) -> f32 {
        kelvin.sqrt().recip()
    }

    const WARMEST_AND_COOLEST: (f32, f32) = (2000.0, 50000.0);

    fn inverse_root_span() -> f32 {
        inverse_root(WARMEST_AND_COOLEST.0) - inverse_root(WARMEST_AND_COOLEST.1)
    }

    #[test]
    fn a_temperature_track_moves_evenly_in_inverse_root_kelvin_and_centres_daylight() {
        let sc = temperature();
        let w = 400.0;
        let at = |fraction: f32| sc.value_at(KNOB_D * 0.5 + fraction * travel(w), w);
        assert_eq!((at(0.0), at(1.0)), WARMEST_AND_COOLEST);
        for fraction in [0.2, 0.4, 0.6, 0.8] {
            let expected = inverse_root(WARMEST_AND_COOLEST.0) - fraction * inverse_root_span();
            assert!(
                (inverse_root(at(fraction)) - expected).abs() < inverse_root_span() * 5e-4,
                "{fraction}"
            );
            assert!((sc.frac(at(fraction)) - fraction).abs() < 1e-3);
        }
        let daylight = sc.frac(6500.0);
        assert!((0.5..0.6).contains(&daylight), "{daylight}");
    }

    #[test]
    fn a_temperature_notch_is_a_small_step_at_tungsten_and_a_large_one_in_shade() {
        let sc = temperature();
        let a_hundredth = inverse_root_span() / 100.0;
        let mut kelvin_moved = Vec::new();
        for kelvin in [2850.0, 5500.0, 10000.0] {
            let notched = sc.notched(kelvin, 1.0);
            let moved = inverse_root(kelvin) - inverse_root(notched);
            assert!(
                (moved / a_hundredth - 1.0).abs() < 0.02,
                "{kelvin} K moved {moved}"
            );
            kelvin_moved.push(notched - kelvin);
        }
        assert!(
            kelvin_moved.is_sorted(),
            "a notch moves more kelvin the cooler the light: {kelvin_moved:?}"
        );
        assert_eq!(sc.notched(50000.0, 1.0), 50000.0);
        assert_eq!(sc.notched(2000.0, -1.0), 2000.0);
    }

    #[test]
    fn a_continuous_range_nudges_by_a_hundredth() {
        let sc = SliderScale::new((-5.0, 5.0), 0.0, WHOLE);
        assert!((sc.notch_size_at(0.0) - 0.1).abs() < 1e-6);
    }
}
