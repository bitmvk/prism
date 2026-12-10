use super::{SliderTrack, snap_slider};
use crate::value_entry::{self, Units, ValueField};
use crate::{Quality, Seg, State, current_scalar, param_key, set_param};
use prism_core::edit::InstanceId;
use rune::{
    Color, Cursor, Drag, El, Phase, Pixels, TextStyle, Tx, WheelEvent, col, el, row, text, tok,
};
use std::time::Duration;

const LABEL_H: f32 = 18.0;
const TRACK_H: f32 = 18.0;
pub(crate) const ROW_H: f32 = LABEL_H + TRACK_H;
const VALUE_MIN_W: f32 = 36.0;
const PICK_W: f32 = 26.0;
const GAP: f32 = 8.0;
const KNOB_D: f32 = 11.0;
const BAR_H: f32 = 2.5;
const GRADIENT_BAR_H: f32 = 5.0;
const DEFAULT_TICK_H: f32 = 8.0;
const FONT: TextStyle = TextStyle::new(12.5, 400.0);
const VALUE_FONT: TextStyle = TextStyle::new(12.5, 500.0);
const NOTCHES_PER_RANGE: f32 = 100.0;
pub(crate) const NUDGE_SETTLE: Duration = Duration::from_millis(350);

pub(crate) struct Slider<'a> {
    pub(crate) id: InstanceId,
    pub(crate) path: &'a [Seg],
    pub(crate) label: &'a str,
    pub(crate) value: f32,
    pub(crate) default: f32,
    pub(crate) range: (f32, f32),
    pub(crate) step: f32,
    pub(crate) value_text: String,
    pub(crate) units: Units,
    pub(crate) width: f32,
    pub(crate) track: SliderTrack,
    pub(crate) pick: Option<El>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Scale {
    lo: f32,
    hi: f32,
    step: f32,
}

impl Scale {
    fn new((lo, hi): (f32, f32), step: f32) -> Self {
        let hi = if hi > lo { hi } else { lo + 1.0 };
        Self { lo, hi, step }
    }

    fn span(self) -> f32 {
        self.hi - self.lo
    }

    fn frac(self, v: f32) -> f32 {
        ((v - self.lo) / self.span()).clamp(0.0, 1.0)
    }

    fn knob_centre(self, v: f32, track_w: f32) -> f32 {
        KNOB_D * 0.5 + self.frac(v) * travel(track_w)
    }

    fn value_at(self, x: f32, track_w: f32) -> f32 {
        let frac = (x - KNOB_D * 0.5) / travel(track_w);
        snap_slider(self.lo + frac * self.span(), self.lo, self.hi, self.step)
    }

    fn nudge_step(self) -> f32 {
        if self.step > 0.0 && self.step.is_finite() {
            self.step
        } else {
            self.span() / NOTCHES_PER_RANGE
        }
    }

    fn nudged(self, v: f32, e: &WheelEvent, track_w: f32) -> f32 {
        let along = if e.dx.abs() > e.dy.abs() { e.dx } else { e.dy };
        let delta = if e.precise {
            along / travel(track_w) * self.span()
        } else {
            along.signum() * self.nudge_step()
        };
        snap_slider(v + delta, self.lo, self.hi, self.step)
    }
}

fn travel(track_w: f32) -> f32 {
    (track_w - KNOB_D).max(1.0)
}

pub(crate) struct Nudge {
    id: InstanceId,
    path: Vec<Seg>,
    last_clock: f64,
}

pub(crate) fn settle_nudge(s: &mut State, tx: &mut Tx) -> bool {
    let Some(n) = &s.pointer_nudge else {
        return false;
    };
    let quiet = s.clock - n.last_clock;
    if quiet < NUDGE_SETTLE.as_secs_f64() {
        tx.wake_after(NUDGE_SETTLE.saturating_sub(Duration::from_secs_f64(quiet)));
        return false;
    }
    let Some(n) = s.pointer_nudge.take() else {
        return false;
    };
    if let Some(v) = current_scalar(s, n.id, &n.path) {
        set_param(s, n.id, &n.path, v, Quality::Final);
    }
    true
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
        value_text,
        units,
        width,
        track,
        pick,
    } = sl;
    let scale = Scale::new(range, step);
    let shown = value.clamp(scale.lo, scale.hi);
    let default = default.clamp(scale.lo, scale.hi);
    let modified = (shown - default).abs() > scale.span() * 1e-4;
    let bipolar =
        default > scale.lo + scale.span() * 1e-4 && default < scale.hi - scale.span() * 1e-4;
    let track_w = width.max(KNOB_D * 4.0);
    let key = param_key(id, path);

    let label_el = text(label.to_string())
        .font(FONT)
        .color(if modified { t.text } else { t.text_secondary })
        .truncate()
        .a11y_hidden();
    let reset_path = path.to_vec();
    let label_cell = row()
        .key(format!("{key}-label"))
        .grow(1.0)
        .min_w(0.0)
        .h(LABEL_H)
        .center_y()
        .help(format!("Double-click to reset {label}"))
        .child(label_el)
        .on_double_press(move |s: &mut State| {
            set_param(s, id, &reset_path, default, Quality::Final)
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
        .range_step(f64::from(scale.nudge_step()))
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

    let drag_path = path.to_vec();
    let wheel_path = path.to_vec();
    let double_path = path.to_vec();
    let step_path = path.to_vec();
    let set_path = path.to_vec();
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
                    set_param(s, id, &drag_path, at, Quality::Interactive);
                }
                Phase::Move => {
                    tx.instant();
                    set_param(s, id, &drag_path, at, Quality::Interactive);
                }
                Phase::Up => {
                    s.drag_moved.remove(&drag_key);
                    let to = if d.cancelled() { d.data } else { at };
                    set_param(s, id, &drag_path, to, Quality::Final);
                }
            }
        })
        .on_double_press(move |s: &mut State| {
            set_param(s, id, &double_path, default, Quality::Final)
        })
        .on_wheel(move |s: &mut State, e: WheelEvent, tx: &mut Tx| {
            let now = current_scalar(s, id, &wheel_path).unwrap_or(shown);
            let next = scale.nudged(now, &e, track_w);
            if next != now {
                tx.instant();
                set_param(s, id, &wheel_path, next, Quality::Interactive);
            }
            s.pointer_nudge = Some(Nudge {
                id,
                path: wheel_path.clone(),
                last_clock: tx.clock(),
            });
            tx.wake_after(NUDGE_SETTLE);
            true
        })
        .on_step(move |s: &mut State, delta: i32, _tx| {
            let now = current_scalar(s, id, &step_path).unwrap_or(shown);
            let next = snap_slider(
                now + delta as f32 * scale.nudge_step(),
                scale.lo,
                scale.hi,
                scale.step,
            );
            set_param(s, id, &step_path, next, Quality::Final);
        })
        .on_set_value(move |s: &mut State, target: f64, _tx| {
            if target.is_finite() {
                let next = snap_slider(target as f32, scale.lo, scale.hi, scale.step);
                set_param(s, id, &set_path, next, Quality::Final);
            }
        });

    let field = ValueField {
        id,
        path: path.to_vec(),
        label: label.to_string(),
        range: (scale.lo, scale.hi),
        units,
        whole: step >= 1.0 && step.fract() == 0.0,
    };
    let value_cell = row()
        .key(format!("{key}-value"))
        .min_w(VALUE_MIN_W)
        .h(LABEL_H)
        .px(4.0)
        .radius(4.0)
        .justify_end()
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .cursor(Cursor::Text)
        .role("button")
        .label(format!("{label} {value_text}, enter a value"))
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
            value_entry::open_inline(s, field.clone(), scale.nudge_step(), now);
        });

    let top = row()
        .w_full()
        .h(LABEL_H)
        .gap(GAP)
        .center_y()
        .child(label_cell)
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

    #[test]
    fn a_press_on_the_track_lands_on_the_value_under_the_pointer() {
        let sc = Scale::new((-100.0, 100.0), 1.0);
        let w = 200.0;
        assert_eq!(sc.value_at(KNOB_D * 0.5, w), -100.0);
        assert_eq!(sc.value_at(w - KNOB_D * 0.5, w), 100.0);
        assert_eq!(sc.value_at(w * 0.5, w), 0.0);
        assert_eq!(sc.value_at(-50.0, w), -100.0, "clamped below");
    }

    #[test]
    fn a_wheel_notch_moves_one_step_and_a_trackpad_moves_by_distance() {
        let sc = Scale::new((0.0, 100.0), 1.0);
        let notch = |dy: f32, precise: bool| WheelEvent::new(0.0, dy).precise(precise);
        assert_eq!(sc.nudged(50.0, &notch(40.0, false), 200.0), 51.0);
        assert_eq!(sc.nudged(50.0, &notch(-40.0, false), 200.0), 49.0);
        let moved = sc.nudged(50.0, &notch(travel(200.0) * 0.1, true), 200.0);
        assert_eq!(moved, 60.0, "a tenth of the track is a tenth of the range");
    }

    #[test]
    fn a_continuous_range_nudges_by_a_hundredth() {
        let sc = Scale::new((-5.0, 5.0), 0.0);
        assert!((sc.nudge_step() - 0.1).abs() < 1e-6);
    }
}
