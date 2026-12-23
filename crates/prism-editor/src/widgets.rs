use crate::document::Progress;
use crate::ramp_bakes::{Ramp, RampBakes};
use crate::value_entry::{self, ValueField};
use crate::value_format::{TrackSpacing, ValueFormat, is_whole_step};
use crate::{ButtonFeel, IntoButton};
use crate::{
    CanvasDrag, Ctl, DOUBLE_TAP_WINDOW_SECS, Field, State, current_bool, current_scalar,
    current_value, param_key, set_param, set_param_value,
};
use prism_core::Params;
use prism_core::edit::{Instance, InstanceId};
use prism_core::geom::{Mat3, Pt, Rect, Size};
use prism_core::params::{
    Curve, EnumOption, OptionKey, ParamKind, ParamPath, ParamSpec, ParamUnit, ParamValue, PathSeg,
    RangeVal, WheelVal,
};
use prism_core::tool::Caller;
use prism_core::tool::{Ctx, Hook, ToolDef};
use rune::{
    Color, Curve as MotionCurve, Direction, Drag, Easing, El, LineCap, Live, Phase, Pixels, Shadow,
    Shape, Spring, TextStyle, Tx, canvas_with, col, el, row, text, tok, tok::type_,
};
use rune_kit::{ColorPicker, Hsv};
use std::f32::consts::TAU;
use std::sync::Arc;
use std::sync::OnceLock;

mod canvas;
mod curve_histogram;
pub(crate) mod pointer_slider;
pub(crate) mod wheel_hold;

pub(crate) use canvas::*;
pub(crate) use curve_histogram::*;
use wheel_hold::{Hold, WheelHold, WheelPart, lock_button};

pub(crate) const HANDLE_R: f32 = 9.0;
pub(crate) const PHOTO_HANDLE_R: f32 = 5.0;
pub(crate) const HIT_R: f32 = 24.0;
const PUCK_ROOM_INSIDE_DISC_RIM_PT: f32 = 13.0;
pub(crate) const DRAG_SLOP: f32 = 2.0;

const SIDEWAYS_IS_CERTAIN_PT: f32 = 12.0;
const PAN_IS_CERTAIN_PT: f32 = crate::RUNE_TOUCH_SLOP_PT;

pub(crate) const THUMB_TAP_SLOP: f32 = 6.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AxisLock {
    Undecided,
    Value,
    Pan { from: f32, dy0: f32 },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AxisMove {
    SetsTheValue { dx: f32 },
    TurnsIntoAPan,
    LeavesTheValue,
}

pub(crate) fn axis_down(s: &mut State, key: &str) {
    s.axis_lock.insert(key.to_string(), AxisLock::Undecided);
    s.panel_fling.stop();
}

pub(crate) fn axis_move(s: &mut State, key: &str, d: &Drag, tx: &mut rune::Tx) -> AxisMove {
    let was = s.axis_lock.get(key).copied().unwrap_or(AxisLock::Undecided);
    let sideways = d.dx.abs() >= d.dy.abs();
    let lock = match was {
        AxisLock::Undecided if !s.phone() => AxisLock::Value,
        AxisLock::Undecided if !sideways && d.dy.abs() >= PAN_IS_CERTAIN_PT => {
            s.panel_fling.stop();
            AxisLock::Pan {
                from: s.panel_scroll.get().offset,
                dy0: d.dy,
            }
        }
        AxisLock::Undecided if sideways && d.dx.abs() >= SIDEWAYS_IS_CERTAIN_PT => AxisLock::Value,
        l => l,
    };
    match s.axis_lock.get_mut(key) {
        Some(held) => *held = lock,
        None => {
            s.axis_lock.insert(key.to_string(), lock);
        }
    }
    match lock {
        AxisLock::Value => return AxisMove::SetsTheValue { dx: d.dx },
        AxisLock::Undecided if sideways && d.dx.abs() >= DRAG_SLOP => {
            return AxisMove::SetsTheValue { dx: d.dx };
        }
        AxisLock::Pan { from, dy0 } => {
            let max = s.panel_scroll.get().max;
            let to = (from - (d.dy - dy0)).clamp(0.0, max);
            tx.scroll_to_y(crate::chrome::keys::PANEL, to);
            s.panel_fling.track(tx.clock(), to);
            if was == AxisLock::Undecided {
                return AxisMove::TurnsIntoAPan;
            }
        }
        AxisLock::Undecided => {}
    }
    tx.live_only();
    AxisMove::LeavesTheValue
}

fn note_the_drag_moved(s: &mut State, key: &str) {
    if !s.drag_moved.contains(key) {
        s.drag_moved.insert(key.to_string());
    }
}

fn take_back_a_drag(s: &mut State, key: &str) {
    if s.drag_moved.remove(key) {
        s.take_back_the_gesture();
    }
}

pub(crate) fn axis_up(s: &mut State, key: &str, d: &Drag, tx: &mut rune::Tx) -> Option<f32> {
    match s.axis_lock.remove(key).unwrap_or(AxisLock::Undecided) {
        AxisLock::Value => Some(d.dx),
        AxisLock::Pan { from, dy0 } => {
            if !d.cancelled() {
                let max = s.panel_scroll.get().max;
                let to = (from - (d.dy - dy0)).clamp(0.0, max);
                let of = crate::panel_view(s);
                s.panel_fling.release(tx.clock(), to, max, of);
                if s.panel_fling.running() {
                    tx.wake_after(std::time::Duration::ZERO);
                }
            }
            None
        }
        AxisLock::Undecided if d.dy.abs() > d.dx.abs() && d.dy.abs() >= DRAG_SLOP => None,
        AxisLock::Undecided => Some(d.dx),
    }
}

const FLING_SPEED_WINDOW_SECS: f64 = 0.1;
const FLING_DECAY_TAU_SECS: f64 = 0.325;
const FLING_MIN_PT_PER_SEC: f32 = 40.0;

#[derive(Clone, Copy, Debug)]
struct FlingRun {
    offset: f32,
    speed_pt_per_sec_down: f32,
    last_step_clock: f64,
    scroll_max: f32,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct PanelFling {
    clock_and_offset: Vec<(f64, f32)>,
    run: Option<FlingRun>,
    panel: Option<crate::PanelView>,
}

impl PanelFling {
    pub(crate) fn track(&mut self, t: f64, at: f32) {
        self.clock_and_offset.push((t, at));
        while self.clock_and_offset.len() > 2
            && self.clock_and_offset[1].0 < t - FLING_SPEED_WINDOW_SECS
        {
            self.clock_and_offset.remove(0);
        }
    }

    pub(crate) fn release(&mut self, t: f64, at: f32, max: f32, of: crate::PanelView) {
        self.track(t, at);
        let samples = std::mem::take(&mut self.clock_and_offset);
        self.run = None;
        self.panel = Some(of);
        let Some(&(t0, p0)) = samples
            .iter()
            .find(|(st, _)| *st >= t - FLING_SPEED_WINDOW_SECS - 1e-9)
        else {
            return;
        };
        let dt = (t - t0) as f32;
        if dt <= 1e-4 {
            return;
        }
        let v = (at - p0) / dt;
        if v.abs() >= FLING_MIN_PT_PER_SEC {
            self.run = Some(FlingRun {
                offset: at,
                speed_pt_per_sec_down: v,
                last_step_clock: t,
                scroll_max: max,
            });
        }
    }

    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
    }

    pub(crate) fn stop(&mut self) {
        self.run = None;
        self.clock_and_offset.clear();
    }

    pub(crate) fn step(&mut self, t: f64, now: crate::PanelView) -> Option<f32> {
        let FlingRun {
            offset: at,
            speed_pt_per_sec_down: v,
            last_step_clock: t0,
            scroll_max: max,
        } = self.run?;
        if self.panel != Some(now) {
            self.stop();
            return None;
        }
        let dt = (t - t0).max(0.0);
        let k = (-dt / FLING_DECAY_TAU_SECS).exp();
        let distance_of_exponential_decay_over_dt = v * (FLING_DECAY_TAU_SECS * (1.0 - k)) as f32;
        let next = (at + distance_of_exponential_decay_over_dt).clamp(0.0, max);
        let v = v * k as f32;
        let ended = v.abs() < FLING_MIN_PT_PER_SEC || next <= 0.0 || next >= max;
        self.run = (!ended).then_some(FlingRun {
            offset: next,
            speed_pt_per_sec_down: v,
            last_step_clock: t,
            scroll_max: max,
        });
        Some(next)
    }
}

pub(crate) const CONTROL_LABEL_H: f32 = 20.0;
pub(crate) const SLIDER_TRACK_H: f32 = 32.0;
pub(crate) const SLIDER_ROW_H: f32 = CONTROL_LABEL_H + SLIDER_TRACK_H;
pub(crate) const SLIDER_HIT_H: f32 = 48.0;
const SLIDER_HIT_OVERHANG: f32 = (SLIDER_HIT_H - SLIDER_TRACK_H) * 0.5;
pub(crate) const SWITCH_ROW_H: f32 = 48.0;
pub(crate) const SLIDER_TRACK_MIN: f32 = 16.0;
pub(crate) const SLIDER_KNOB_D: f32 = 20.0;
pub(crate) const SLIDER_THUMB_HIT_R: f32 = 24.0;
const SLIDER_BAR_H: f32 = 4.5;
const GRADIENT_BAR_H: f32 = 6.0;
pub(crate) const VALUE_HIT_H: f32 = 24.0;

const RANGE_HANDLE_R: f32 = SLIDER_KNOB_D * 0.5;
pub(crate) const RANGE_HANDLE_HIT_R: f32 = 24.0;

pub(crate) const PUCK_HIT_R: f32 = 24.0;

pub(crate) fn grip_shape([w, h]: [f32; 2], color: Color) -> Shape {
    let mut s = Shape::new();
    let cx = w * 0.5;
    let cy = h * 0.5;
    for dx in [-3.0f32, 3.0] {
        for dy in [-5.0f32, 0.0, 5.0] {
            s = s.fill(disc([cx + dx, cy + dy], 1.5), color);
        }
    }
    s
}

const SLIDER_SAME_VALUE_FRACTION: f32 = 1e-4;
const NOTCHES_PER_RANGE: f32 = 100.0;
const COARSE_STEP_NOTCHES: f32 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SliderScale {
    pub(crate) lo: f32,
    pub(crate) hi: f32,
    pub(crate) step: f32,
    pub(crate) format: ValueFormat,
}

impl SliderScale {
    pub(crate) fn new((lo, hi): (f32, f32), step: f32, format: ValueFormat) -> Self {
        let hi = if hi > lo { hi } else { lo + 1.0 };
        Self {
            lo,
            hi,
            step,
            format,
        }
    }

    fn spacing(self) -> TrackSpacing {
        self.format.track_spacing((self.lo, self.hi))
    }

    fn track_span(self) -> f32 {
        let spacing = self.spacing();
        spacing.position_of(self.hi) - spacing.position_of(self.lo)
    }

    fn has_a_step(self) -> bool {
        self.step > 0.0 && self.step.is_finite()
    }

    pub(crate) fn clamp(self, v: f32) -> f32 {
        v.clamp(self.lo, self.hi)
    }

    pub(crate) fn frac(self, v: f32) -> f32 {
        let spacing = self.spacing();
        let from_lo = spacing.position_of(self.clamp(v)) - spacing.position_of(self.lo);
        (from_lo / self.track_span()).clamp(0.0, 1.0)
    }

    pub(crate) fn moved_along_the_track(self, v: f32, fraction: f32) -> f32 {
        let spacing = self.spacing();
        let position = spacing.position_of(self.clamp(v)) + fraction * self.track_span();
        let within = position.clamp(spacing.position_of(self.lo), spacing.position_of(self.hi));
        self.clamp(spacing.value_at(within))
    }

    pub(crate) fn notched(self, v: f32, notches: f32) -> f32 {
        if self.has_a_step() {
            return self.clamp(v + notches * self.step);
        }
        let next = self.moved_along_the_track(v, notches / NOTCHES_PER_RANGE);
        match self.spacing() {
            TrackSpacing::Even => next,
            TrackSpacing::InverseSquareRoot => self.snap(next),
        }
    }

    fn coarsely_stepped(self, v: f32, steps: f32) -> f32 {
        let notches = if self.has_a_step() {
            steps
        } else {
            steps * COARSE_STEP_NOTCHES
        };
        self.snap(self.notched(v, notches))
    }

    pub(crate) fn snap(self, target: f32) -> f32 {
        let clamped = self.clamp(target);
        if self.has_a_step() {
            let n = ((clamped - self.lo) / self.step).round();
            self.clamp(self.lo + n * self.step)
        } else {
            self.format.as_a_drag_sets_it(clamped, (self.lo, self.hi))
        }
    }

    pub(crate) fn differs(self, a: f32, b: f32) -> bool {
        (self.frac(a) - self.frac(b)).abs() > SLIDER_SAME_VALUE_FRACTION
    }

    pub(crate) fn is_bipolar(self, default: f32) -> bool {
        let default = self.frac(default);
        default > SLIDER_SAME_VALUE_FRACTION && default < 1.0 - SLIDER_SAME_VALUE_FRACTION
    }
}

pub(crate) fn is_on_slider_thumb(x: f32, thumb_x: f32) -> bool {
    (x - thumb_x).abs() <= SLIDER_THUMB_HIT_R
}

#[derive(Default)]
pub(crate) struct MatrixCellTaps {
    single_tap: Option<MatrixTap>,
}

struct MatrixTap {
    cell_key: String,
    at_secs: f64,
    field: ValueField,
}

impl MatrixCellTaps {
    fn is_a_double_tap(&self, cell_key: &str, now: f64) -> bool {
        self.single_tap.as_ref().is_some_and(|t| {
            t.cell_key == cell_key && (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&(now - t.at_secs))
        })
    }

    fn tapped(&mut self, cell_key: &str, now: f64, field: ValueField) {
        self.single_tap = Some(MatrixTap {
            cell_key: cell_key.to_string(),
            at_secs: now,
            field,
        });
    }

    pub(crate) fn take_a_single_tap_whose_window_passed(
        &mut self,
        clock: f64,
    ) -> Option<ValueField> {
        let passed = self
            .single_tap
            .as_ref()
            .is_some_and(|t| clock - t.at_secs > DOUBLE_TAP_WINDOW_SECS);
        passed
            .then(|| self.single_tap.take())
            .flatten()
            .map(|t| t.field)
    }

    pub(crate) fn forget(&mut self) {
        self.single_tap = None;
    }

    pub(crate) fn waits_out_a_single_tap(&self) -> bool {
        self.single_tap.is_some()
    }
}

#[derive(Default)]
pub(crate) struct SliderThumbTaps {
    pressed_secs: f64,
    released: Option<ThumbTap>,
}

struct ThumbTap {
    slider_key: String,
    released_secs: f64,
    x_pt: f32,
}

impl SliderThumbTaps {
    fn press_is_a_double_tap(&mut self, key: &str, now: f64, x: f32) -> bool {
        self.released.take().is_some_and(|t| {
            t.slider_key == key
                && (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&(now - t.released_secs))
                && (x - t.x_pt).abs() <= SLIDER_THUMB_HIT_R
        })
    }

    fn pressed(&mut self, now: f64) {
        self.pressed_secs = now;
    }

    fn the_press_is_short(&self, now: f64) -> bool {
        now - self.pressed_secs <= DOUBLE_TAP_WINDOW_SECS
    }

    fn released_on_the_thumb(&mut self, key: &str, now: f64, x: f32) {
        self.released = Some(ThumbTap {
            slider_key: key.to_string(),
            released_secs: now,
            x_pt: x,
        });
    }

    pub(crate) fn forget(&mut self) {
        self.released = None;
    }
}

pub(crate) fn in_track_zone(y: f32, track_h: f32) -> bool {
    (y - SLIDER_HIT_H * 0.5).abs() <= track_h * 0.5
}

pub(crate) fn slider_tap_value(
    scale: SliderScale,
    value: f32,
    x: f32,
    thumb_x: f32,
) -> Option<f32> {
    if is_on_slider_thumb(x, thumb_x) {
        return None;
    }
    let notch = if x < thumb_x { -1.0 } else { 1.0 };
    Some(scale.notched(value, notch))
}

pub(crate) enum SliderTrack {
    Standard,
    Gradient(Pixels),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum SliderFit {
    Touch { track_h: f32 },
    Pointer,
}

impl SliderFit {
    fn shares_the_panel_with_its_scroll(self, control: El) -> El {
        match self {
            Self::Touch { .. } => control.touch_drags_at_once(),
            Self::Pointer => control.touch_drag_axis(true),
        }
    }

    pub(crate) const TOUCH: Self = Self::Touch {
        track_h: SLIDER_TRACK_H,
    };

    pub(crate) fn unpacked(self) -> Self {
        match self {
            SliderFit::Touch { .. } => SliderFit::TOUCH,
            SliderFit::Pointer => SliderFit::Pointer,
        }
    }

    pub(crate) fn row_h(self) -> f32 {
        match self {
            Self::Touch { track_h } => CONTROL_LABEL_H + track_h,
            Self::Pointer => pointer_slider::ROW_H,
        }
    }
}

pub(crate) struct Slider<'a> {
    pub(crate) id: InstanceId,
    pub(crate) path: &'a Field,
    pub(crate) label: &'a str,
    pub(crate) value: f32,
    pub(crate) default: f32,
    pub(crate) range: (f32, f32),
    pub(crate) step: f32,
    pub(crate) format: ValueFormat,
    pub(crate) width: f32,
    pub(crate) track: SliderTrack,
    pub(crate) lock: Option<El>,
    pub(crate) pick: Option<El>,
    pub(crate) fit: SliderFit,
}

pub(crate) fn slider(sl: Slider) -> El {
    let SliderFit::Touch { track_h } = sl.fit else {
        return pointer_slider::slider(sl);
    };
    let track_h = track_h.clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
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
        track: track_style,
        lock,
        pick,
        fit: sl_fit,
    } = sl;
    let overhang = (SLIDER_HIT_H - track_h) * 0.5;
    let value_text = format.label(value);
    let scale = SliderScale::new(range, step, format);
    let (lo, hi) = (scale.lo, scale.hi);
    let clamped = scale.clamp(value);
    let frac = scale.frac(value);
    let default_frac = scale.frac(default);
    let w = if width.is_finite() {
        width.max(SLIDER_KNOB_D)
    } else {
        200.0
    };
    let travel = (w - SLIDER_KNOB_D).max(0.0);
    let knob_x = frac * travel;
    let knob_cx = knob_x + SLIDER_KNOB_D * 0.5;
    let def_cx = default_frac * travel + SLIDER_KNOB_D * 0.5;
    let bipolar = scale.is_bipolar(default);
    let modified = scale.differs(value, default);
    let (fill_x, fill_w) = if bipolar {
        (knob_cx.min(def_cx), (knob_cx - def_cx).abs())
    } else {
        (0.0, knob_cx.min(w))
    };

    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let knob = el()
        .key("knob")
        .size(SLIDER_KNOB_D, SLIDER_KNOB_D)
        .absolute(knob_x, (SLIDER_HIT_H - SLIDER_KNOB_D) * 0.5)
        .radius(SLIDER_KNOB_D * 0.5)
        .fill(Color::WHITE)
        .border(
            1.5,
            if modified {
                accent.alpha(0.65)
            } else {
                Color::BLACK.alpha(0.32)
            },
        )
        .box_shadow(Shadow {
            blur: 5.0,
            y: 1.5,
            color: Color::BLACK.alpha(0.45),
            ..Shadow::default()
        })
        .a11y_hidden();

    let key = param_key(id, path);
    let drag_path = path.clone();
    let step_path = path.clone();
    let limit_path = path.clone();
    let set_path = path.clone();
    let kbd_step = (scale.coarsely_stepped(clamped, 1.0) - clamped)
        .max(clamped - scale.coarsely_stepped(clamped, -1.0));

    let mut control = el()
        .key(key.clone())
        .role("slider")
        .label(label.to_string())
        .range_value(f64::from(clamped), f64::from(lo), f64::from(hi))
        .range_step(f64::from(kbd_step))
        .a11y_value(value_text.clone())
        .focusable(true)
        .size(w, SLIDER_HIT_H)
        .mt(-overhang)
        .mb(-overhang);
    control = sl_fit.shares_the_panel_with_its_scroll(control);

    match track_style {
        SliderTrack::Standard => {
            let bar_y = (SLIDER_HIT_H - SLIDER_BAR_H) * 0.5;
            let track = el()
                .key("track")
                .size(w, SLIDER_BAR_H)
                .absolute(0.0, bar_y)
                .radius(SLIDER_BAR_H * 0.5)
                .fill(t.control_off)
                .a11y_hidden();
            let fill = el()
                .key("fill")
                .size(fill_w.max(0.0), SLIDER_BAR_H)
                .absolute(fill_x, bar_y)
                .radius(SLIDER_BAR_H * 0.5)
                .fill(accent)
                .a11y_hidden();
            control = control.child(track).child(fill);
        }
        SliderTrack::Gradient(px) => {
            let bar_y = (SLIDER_HIT_H - GRADIENT_BAR_H) * 0.5;
            let grad = el()
                .key("track-gradient")
                .size(w, GRADIENT_BAR_H)
                .absolute(0.0, bar_y)
                .radius(GRADIENT_BAR_H * 0.5)
                .pixels(&px)
                .border(0.75, Color::WHITE.alpha(0.14))
                .a11y_hidden();
            control = control.child(grad);
        }
    }
    if bipolar {
        control = control.child(
            el().key("default-tick")
                .size(2.0, 12.0)
                .absolute(def_cx - 1.0, (SLIDER_HIT_H - 12.0) * 0.5)
                .radius(1.0)
                .fill(t.text_secondary.alpha(0.55))
                .a11y_hidden(),
        );
    }
    control = control
        .child(knob)
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let live_val = |s: &State| {
                current_scalar(s, id, &drag_path)
                    .unwrap_or(clamped)
                    .clamp(lo, hi)
            };
            let thumb_x_for = |val: f32, ctrl_w: f32| {
                let tr = (ctrl_w - SLIDER_KNOB_D).max(0.0);
                scale.frac(val) * tr + SLIDER_KNOB_D * 0.5
            };
            match d.phase {
                Phase::Down => {
                    axis_down(s, &key);
                    s.drag_moved.remove(&key);
                    let cur = live_val(s);
                    let thumb_x = thumb_x_for(cur, d.w);
                    let on_thumb = is_on_slider_thumb(d.x, thumb_x);
                    let now = tx.clock().max(s.clock);
                    let double_tap = s.slider_taps.press_is_a_double_tap(&key, now, d.x);
                    if on_thumb && double_tap {
                        set_param(s, id, &drag_path, default, Progress::Completed);
                        d.data = f32::NAN;
                        return;
                    }
                    if !on_thumb && !in_track_zone(d.y, track_h) {
                        d.data = f32::NAN;
                        return;
                    }
                    d.data = cur;
                    s.slider_taps.pressed(now);
                }
                Phase::Move => {
                    let dx = match axis_move(s, &key, d, tx) {
                        AxisMove::SetsTheValue { .. } if d.data.is_nan() => return,
                        AxisMove::SetsTheValue { dx } => dx,
                        AxisMove::TurnsIntoAPan => return take_back_a_drag(s, &key),
                        AxisMove::LeavesTheValue => return,
                    };
                    note_the_drag_moved(s, &key);
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl {
                        -dx
                    } else {
                        dx
                    };
                    let next = scale.snap(scale.moved_along_the_track(d.data, dx / travel));
                    tx.instant();
                    set_param(s, id, &drag_path, next, Progress::GestureStep);
                }
                Phase::Up => {
                    let travel = axis_up(s, &key, d, tx);
                    if d.data.is_nan() {
                        return;
                    }
                    let start = d.data;
                    let press_x = d.x - d.dx;
                    let on_thumb = is_on_slider_thumb(press_x, thumb_x_for(start, d.w));
                    let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                        return take_back_a_drag(s, &key);
                    };
                    let now = tx.clock().max(s.clock);
                    if on_thumb
                        && dx.abs() < THUMB_TAP_SLOP
                        && s.slider_taps.the_press_is_short(now)
                    {
                        take_back_a_drag(s, &key);
                        s.slider_taps.released_on_the_thumb(&key, now, press_x);
                        return;
                    }
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    if !dragged {
                        let cur = live_val(s);
                        let thumb_x = thumb_x_for(cur, d.w);
                        if let Some(next) = slider_tap_value(scale, cur, d.x, thumb_x) {
                            set_param(s, id, &drag_path, next, Progress::Completed);
                        }
                        return;
                    }
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl {
                        -dx
                    } else {
                        dx
                    };
                    let next = scale.snap(scale.moved_along_the_track(start, dx / travel));
                    set_param(s, id, &drag_path, next, Progress::Completed);
                }
            }
        })
        .on_step(move |s: &mut State, delta: i32, _tx| {
            let cur = current_scalar(s, id, &step_path).unwrap_or(clamped);
            let next = scale.coarsely_stepped(cur, delta as f32);
            set_param(s, id, &step_path, next, Progress::Completed);
        })
        .on_step_limit(move |s: &mut State, to_max: bool, _tx| {
            let next = if to_max { hi } else { lo };
            set_param(s, id, &limit_path, next, Progress::Completed);
        })
        .on_set_value(move |s: &mut State, target: f64, _tx| {
            if target.is_finite() {
                let next = scale.snap(target as f32);
                set_param(s, id, &set_path, next, Progress::Completed);
            }
        });

    col()
        .w_full()
        .child(
            control_head(
                row()
                    .gap(4.0)
                    .center_y()
                    .child(
                        text(label.to_string())
                            .font(type_::BODY)
                            .color(t.text)
                            .nowrap(),
                    )
                    .children(lock),
                beside_value(
                    value_label(
                        ValueField {
                            id,
                            path: path.clone(),
                            label: label.to_string(),
                            range: (lo, hi),
                            format,
                            whole: is_whole_step(step),
                        },
                        &value_text,
                        if modified { accent } else { t.text_secondary },
                    ),
                    pick,
                ),
            )
            .paint_order(1),
        )
        .child(control)
}

fn beside_value(value: El, pick: Option<El>) -> El {
    match pick {
        Some(pick) => row().gap(14.0).center_y().child(value).child(pick),
        None => value,
    }
}

fn control_head(name: El, value: El) -> El {
    row()
        .w_full()
        .h(CONTROL_LABEL_H)
        .gap(8.0)
        .justify_between()
        .center_y()
        .child(name.nowrap())
        .child(value.nowrap())
}

fn value_label(field: ValueField, value_text: &str, color: Color) -> El {
    let t = tok::theme(true);
    row()
        .min_w(48.0)
        .h(VALUE_HIT_H)
        .mt((CONTROL_LABEL_H - VALUE_HIT_H) * 0.5)
        .mb((CONTROL_LABEL_H - VALUE_HIT_H) * 0.5)
        .mr(-6.0)
        .px(6.0)
        .justify_end()
        .center_y()
        .radius(8.0)
        .hover(t.hover)
        .press(t.press)
        .into_button(
            keys::value(&param_key(field.id, &field.path)),
            format!("{} {value_text}, enter a value", field.label),
            ButtonFeel::Plain,
        )
        .el()
        .child(
            text(value_text.to_string())
                .font(TextStyle::new(type_::BODY.size, type_::LABEL.weight))
                .color(color)
                .nowrap()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            let now = tx.clock().max(s.clock);
            value_entry::open(s, field.clone(), now);
        })
}

pub(crate) fn toggle(
    id: InstanceId,
    path: &ParamPath,
    label: &str,
    checked: bool,
    disabled: bool,
    description: Option<&str>,
) -> El {
    let r = switch_row(param_key(id, path), label, checked, disabled, description);
    if disabled {
        return r;
    }
    let toggle_path = path.clone();
    r.on_press(move |s: &mut State| {
        let next = if current_bool(s, id, &toggle_path) {
            0.0
        } else {
            1.0
        };
        set_param(
            s,
            id,
            Field::param(toggle_path.clone()),
            next,
            Progress::Completed,
        );
    })
}

pub(crate) fn switch_track(key: &str, checked: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let track_w = 50.0f32;
    let track_h = 28.0f32;
    let knob_d = 22.0f32;
    let inset = 3.0f32;
    let knob_x = if checked {
        track_w - inset - knob_d
    } else {
        inset
    };
    let knob = el()
        .key(keys::knob(key))
        .size(knob_d, knob_d)
        .absolute(knob_x, inset)
        .radius(knob_d * 0.5)
        .fill(if checked {
            Color::WHITE
        } else {
            Color::WHITE.alpha(0.84)
        })
        .box_shadow(Shadow {
            blur: 4.0,
            y: 1.5,
            color: Color::BLACK.alpha(0.42),
            ..Shadow::default()
        })
        .frame_motion(MotionCurve::tween(0.18, Easing::EASE_OUT))
        .a11y_hidden();
    el().key(keys::track(key))
        .size(track_w, track_h)
        .radius(track_h * 0.5)
        .fill(if checked { accent } else { t.control_off })
        .border(1.0, if checked { accent } else { t.card_border })
        .motion(Spring::new(0.18, 0.0))
        .child(knob)
        .a11y_hidden()
}

pub(crate) fn switch_row(
    key: String,
    label: &str,
    checked: bool,
    disabled: bool,
    description: Option<&str>,
) -> El {
    switch_row_with_button(key, label, checked, disabled, description, None)
}

pub(crate) fn switch_row_with_button(
    key: String,
    label: &str,
    checked: bool,
    disabled: bool,
    description: Option<&str>,
    button_before_switch: Option<El>,
) -> El {
    let t = tok::theme(true);
    let track = switch_track(&key, checked);

    let mut label_col = col().grow(1.0).min_w(0.0).gap(2.0).child(
        text(label.to_string())
            .font(type_::BODY)
            .color(if disabled { t.text_secondary } else { t.text }),
    );
    if let Some(desc) = description {
        label_col = label_col.child(
            text(desc.to_string())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap(),
        );
    }

    let mut r = row()
        .key(key)
        .w_full()
        .min_h(SWITCH_ROW_H)
        .py(6.0)
        .gap(12.0)
        .radius(10.0)
        .center_y()
        .justify_between()
        .role("switch")
        .label(label.to_string())
        .checked(checked)
        .disabled(disabled)
        .focusable(!disabled)
        .opacity(if disabled { 0.48 } else { 1.0 })
        .child(label_col)
        .children(button_before_switch)
        .child(track);
    if let Some(desc) = description {
        r = r.description(desc.to_string());
    }
    if !disabled {
        r = r.hover(t.hover).press(t.press);
    }
    r
}

const WHEEL_DISC_MAX_PT: f32 = 156.0;
const WHEEL_DISC_MIN_PT: f32 = 88.0;
const WHEEL_TABS_H: f32 = 50.0;
const WHEEL_SIDE_GAP: f32 = 12.0;

const WHEEL_SAT_FOURIER_COEF: [f32; 13] = [
    0.945_664, 0.010_727, 0.022_740, -0.005_443, 0.010_252, -0.041_647, -0.000_276, -0.000_340,
    0.005_366, 0.001_681, 0.001_298, -0.035_863, -0.001_573,
];
const WHEEL_VAL_FOURIER_COEF: [f32; 13] = [
    0.046_257, -0.000_179, -0.000_148, 0.000_189, 0.001_218, -0.053_511, 0.000_304, -0.000_110,
    0.000_118, -0.000_932, 0.000_007, 0.016_647, 0.000_636,
];
const WHEEL_SAT_POWER: f32 = 0.88;
const WHEEL_VAL_RADIUS: f32 = 0.57;
const WHEEL_VAL_POWER: f32 = 0.70;
const WHEEL_TABLE_STEPS: usize = 1024;

#[derive(Clone, Copy)]
pub(crate) struct WheelEntry<'a> {
    pub label: &'a str,
    pub value: WheelVal,
    pub default: WheelVal,
    pub path: &'a ParamPath,
}

impl WheelEntry<'_> {
    fn is_global(&self) -> bool {
        self.label.eq_ignore_ascii_case("global")
            || matches!(self.path.segments().last(), Some(PathSeg::Key(k)) if k.eq_ignore_ascii_case("global"))
    }
}

pub(crate) fn order_wheels(wheels: &mut [WheelEntry]) {
    wheels.sort_by_key(WheelEntry::is_global);
}

pub(crate) struct Param<'a, V> {
    pub(crate) path: &'a ParamPath,
    pub(crate) label: &'a str,
    pub(crate) value: V,
    pub(crate) default: V,
}

pub(crate) fn wheel(ctl: &Ctl, p: Param<WheelVal>) -> El {
    let (width, fit) = (ctl.width, ctl.fit);
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let t = tok::theme(true);
    let size = wheel_size(width);
    let entry = WheelEntry {
        label,
        value,
        default,
        path,
    };
    let hold = WheelHold::of(ctl.state, ctl.id, path, value);
    col()
        .w_full()
        .child(control_head(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary),
            text(wheel_readout(&value))
                .font(type_::LABEL)
                .color(t.text_secondary),
        ))
        .child(row().w_full().py(4.0).justify_center().child(wheel_disc(
            ctl,
            &entry,
            hold,
            Vec::new(),
            size,
        )))
        .children(wheel_sliders(ctl, &entry, hold, width, fit))
}

pub(crate) fn wheel_group(ctl: &Ctl, parent: Option<&ParamPath>, wheels: &[WheelEntry]) -> El {
    let (state, id, width) = (ctl.state, ctl.id, ctl.width);
    let room = crate::panel_room(state);
    let t = tok::theme(true);
    let group = group_key(parent);
    let pick = state.session.picks.wheel_pick(id, &group, wheels.len());
    let mut selector = row().w_full().gap(6.0).center_y().justify_center();
    for (i, entry) in wheels.iter().enumerate() {
        let selected = i == pick;
        let el_key = wheel_swatch_key(id, parent, i);
        let group_key = group.clone();
        let swatch = wheel_color(entry.value.hue, entry.value.sat);
        let mut disc_el = el()
            .size(26.0, 26.0)
            .radius(13.0)
            .center()
            .fill(swatch)
            .border(
                if selected { 2.5 } else { 1.0 },
                if selected {
                    tok::accent(0, true)
                } else {
                    t.card_border
                },
            )
            .a11y_hidden();
        if selected {
            let dot = if swatch.luminance() > 0.5 {
                Color::BLACK.alpha(0.7)
            } else {
                Color::WHITE.alpha(0.9)
            };
            disc_el = disc_el.child(el().size(6.0, 6.0).radius(3.0).fill(dot));
        }
        let tab = col()
            .grow(1.0)
            .min_w(48.0)
            .h(WHEEL_TABS_H)
            .py(3.0)
            .gap(3.0)
            .radius(10.0)
            .items_center()
            .justify_center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.96)
            .into_button(
                el_key,
                format!("Select the {} wheel", entry.label),
                ButtonFeel::Plain,
            )
            .el()
            .on_press(move |s: &mut State| s.session.picks.select_wheel(id, &group_key, i))
            .child(disc_el)
            .child(
                text(entry.label)
                    .font(type_::LABEL)
                    .color(if selected { t.text } else { t.text_secondary })
                    .nowrap()
                    .a11y_hidden(),
            );
        selector = selector.child(tab);
    }
    let entry = &wheels[pick];
    let hold = WheelHold::of(state, id, entry.path, entry.value);
    let other_tints: Vec<WheelVal> = wheels
        .iter()
        .enumerate()
        .filter(|(i, w)| *i != pick && !w.is_global() && w.value.sat > 0.0)
        .map(|(_, w)| w.value)
        .collect();
    let sliders = |width: f32, fit: SliderFit| wheel_sliders(ctl, entry, hold, width, fit);
    let disc = |size: f32| wheel_disc(ctl, entry, hold, other_tints.clone(), size);
    let group = col().w_full().child(selector);
    let fit = ctl.fit.unpacked();
    let stacked = WHEEL_TABS_H + 8.0 + wheel_size(width) + 3.0 * fit.row_h();
    if stacked <= room {
        return group
            .child(
                row()
                    .w_full()
                    .py(4.0)
                    .justify_center()
                    .child(disc(wheel_size(width))),
            )
            .children(sliders(width, fit));
    }
    let rows_room = room - WHEEL_TABS_H;
    let track_h = (rows_room / 3.0 - CONTROL_LABEL_H).clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
    let rows_h = 3.0 * (CONTROL_LABEL_H + track_h);
    let size = rows_h
        .min(width * 0.42)
        .clamp(WHEEL_DISC_MIN_PT, WHEEL_DISC_MAX_PT);
    let slider_w = (width - size - WHEEL_SIDE_GAP).max(SLIDER_KNOB_D);
    group.child(
        row()
            .w_full()
            .gap(WHEEL_SIDE_GAP)
            .center_y()
            .child(disc(size))
            .child(
                col()
                    .w(slider_w)
                    .children(sliders(slider_w, SliderFit::Touch { track_h })),
            ),
    )
}

const HUE_RANGE: (f32, f32) = (0.0, 360.0);
const LUMINANCE_RANGE: (f32, f32) = (-1.0, 1.0);

fn wheel_sliders(
    ctl: &Ctl,
    wheel: &WheelEntry,
    hold: WheelHold,
    width: f32,
    fit: SliderFit,
) -> [El; 3] {
    let (ramps, id, scale) = (&ctl.state.ramps, ctl.id, ctl.scale);
    let WheelEntry {
        label,
        value,
        default,
        path,
    } = *wheel;
    let lock = |part, hold| Some(lock_button(ctl.state, id, path, label, part, hold));
    let hue_dim = if value.sat == 0.0 || hold.hue == Hold::SetByTheTool {
        HUE_IDLE_OPACITY
    } else {
        1.0
    };
    [
        slider(Slider {
            id,
            path: &Field::param(path.clone()).comp(0),
            label: "Hue",
            value: value.hue,
            default: default.hue,
            range: HUE_RANGE,
            step: 0.0,
            format: ValueFormat::of(ParamUnit::Degrees, HUE_RANGE, 0.0),
            width,
            track: SliderTrack::Gradient(wheel_hue_track(ramps, width, scale)),
            lock: lock(WheelPart::Hue, hold.hue),
            pick: None,
            fit,
        })
        .opacity(hue_dim),
        slider(Slider {
            id,
            path: &Field::param(path.clone()).comp(1),
            label: "Saturation",
            value: value.sat,
            default: default.sat,
            range: (0.0, 1.0),
            step: 0.0,
            format: ValueFormat::WHOLE_PERCENT_OF_ONE,
            width,
            track: SliderTrack::Standard,
            lock: lock(WheelPart::Saturation, hold.saturation),
            pick: None,
            fit,
        }),
        slider(Slider {
            id,
            path: &Field::param(path.clone()).comp(2),
            label: "Luminance",
            value: value.lum,
            default: default.lum,
            range: LUMINANCE_RANGE,
            step: 0.0,
            format: ValueFormat::of(ParamUnit::Plain, LUMINANCE_RANGE, 0.0),
            width,
            track: SliderTrack::Standard,
            lock: None,
            pick: None,
            fit,
        }),
    ]
}

pub(crate) const HUE_IDLE_OPACITY: f32 = 0.5;

fn wheel_hue_track(ramps: &RampBakes, width: f32, scale: f32) -> Pixels {
    let scale = scale.clamp(0.5, 4.0);
    let size = [
        ((width * scale).round() as u32).clamp(32, 2048),
        ((GRADIENT_BAR_H * scale).round() as u32).clamp(4, 48),
    ];
    ramps.get(Ramp::WheelHueTrack, size, |w, h| {
        bake_horizontal_gradient(w, h, |t| wheel_color(t * 360.0, 1.0))
    })
}

fn wheel_readout(value: &WheelVal) -> String {
    format!(
        "{} · {}",
        ValueFormat::WHOLE_DEGREES.short_label(value.hue),
        ValueFormat::WHOLE_PERCENT_OF_ONE.short_label(value.sat)
    )
}

pub(crate) fn wheel_swatch_key(id: InstanceId, parent: Option<&ParamPath>, index: usize) -> String {
    let group = group_key(parent);
    format!("wheel-{}-{group}-{index}", id.number())
}

fn wheel_size(width: f32) -> f32 {
    width.clamp(120.0, WHEEL_DISC_MAX_PT)
}

fn wheel_disc(
    ctl: &Ctl,
    wheel: &WheelEntry,
    hold: WheelHold,
    other_tints: Vec<WheelVal>,
    size: f32,
) -> El {
    let WheelEntry {
        label,
        value,
        default,
        path,
    } = *wheel;
    let (ramps, id, scale) = (&ctl.state.ramps, ctl.id, ctl.scale);
    let key = param_key(id, path);
    let disc_path = path.clone();
    let px = (size * scale.clamp(0.5, 6.0)).round().max(16.0) as u32;
    let puck = el()
        .absolute(0.0, 0.0)
        .size(size, size)
        .a11y_hidden()
        .shape_with(move |[w, h], _| wheel_marks(value, hold, &other_tints, [w, h]));
    el().key(keys::disc(&key))
        .size(size, size)
        .radius(size * 0.5)
        .pixels(&wheel_pixels(ramps, px))
        .role("slider")
        .label(format!("{label} hue and saturation"))
        .child(puck)
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let live_wheel = |s: &State| match current_value(s, id, &disc_path) {
                Some(ParamValue::Wheel(w)) => Some(*w),
                _ => None,
            };
            match d.phase {
                Phase::Down => {
                    let cur = live_wheel(s);
                    if d.clicks >= 2
                        && let Some(w) = cur
                    {
                        let c = [d.w * 0.5, d.h * 0.5];
                        let r = wheel_radius(d.w.min(d.h));
                        let puck_at = wheel_point(w.hue, w.sat, c, r);
                        if (d.x - puck_at[0]).hypot(d.y - puck_at[1]) <= PUCK_HIT_R {
                            s.wheel_drag = None;
                            set_param_value(
                                s,
                                id,
                                &disc_path,
                                ParamValue::Wheel(default),
                                Progress::Completed,
                            );
                            d.data = -1.0;
                            return;
                        }
                    }
                    s.wheel_drag = cur;
                    d.data = 1.0;
                }
                Phase::Move => {
                    if d.data <= 0.0 {
                        return;
                    }
                    let Some(start) = s.wheel_drag else { return };
                    let moved = live_wheel(s).is_some_and(|cur| cur != start);
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let c = [d.w * 0.5, d.h * 0.5];
                    let r = wheel_radius(d.w.min(d.h));
                    let p0 = wheel_point(start.hue, start.sat, c, r);
                    let to = [p0[0] + d.dx, p0[1] + d.dy];
                    let next = wheel_dragged_to(live_wheel(s).unwrap_or(start), hold, to, c, r);
                    tx.instant();
                    set_param_value(
                        s,
                        id,
                        &disc_path,
                        ParamValue::Wheel(next),
                        Progress::GestureStep,
                    );
                }
                Phase::Up => {
                    if d.data <= 0.0 {
                        d.data = 0.0;
                        return;
                    }
                    d.data = 0.0;
                    let Some(start) = s.wheel_drag.take() else {
                        return;
                    };
                    let moved = live_wheel(s).is_some_and(|cur| cur != start);
                    if d.cancelled() {
                        if moved {
                            set_param_value(
                                s,
                                id,
                                &disc_path,
                                ParamValue::Wheel(start),
                                Progress::Completed,
                            );
                        }
                        return;
                    }
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let c = [d.w * 0.5, d.h * 0.5];
                    let r = wheel_radius(d.w.min(d.h));
                    let p0 = wheel_point(start.hue, start.sat, c, r);
                    let to = [p0[0] + d.dx, p0[1] + d.dy];
                    let next = wheel_dragged_to(live_wheel(s).unwrap_or(start), hold, to, c, r);
                    set_param_value(
                        s,
                        id,
                        &disc_path,
                        ParamValue::Wheel(next),
                        Progress::Completed,
                    );
                }
            }
        })
}

pub(crate) fn wheel_dragged_to(
    from: WheelVal,
    hold: WheelHold,
    [x, y]: [f32; 2],
    center: [f32; 2],
    radius: f32,
) -> WheelVal {
    let (mut hue, mut sat) = wheel_from_point(x, y, center, radius);
    if hold.hue.holds() {
        let turned_away = (hue - from.hue).to_radians();
        (hue, sat) = (from.hue, (sat * turned_away.cos()).max(0.0));
    }
    if hold.saturation.holds() {
        sat = from.sat;
    }
    let degrees = ValueFormat::of(ParamUnit::Degrees, HUE_RANGE, 0.0);
    WheelVal {
        hue: match hold.hue {
            Hold::Loose => degrees.as_a_drag_sets_it(hue, HUE_RANGE),
            Hold::LockedByHand | Hold::SetByTheTool => hue,
        },
        sat: match hold.saturation {
            Hold::Loose => ValueFormat::WHOLE_PERCENT_OF_ONE.as_a_drag_sets_it(sat, (0.0, 1.0)),
            Hold::LockedByHand | Hold::SetByTheTool => sat,
        },
        lum: from.lum,
    }
}

pub(crate) fn wheel_from_point(x: f32, y: f32, center: [f32; 2], radius: f32) -> (f32, f32) {
    let (dx, dy) = (x - center[0], y - center[1]);
    let hue = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
    let sat = if radius > 0.0 {
        ((dx * dx + dy * dy).sqrt() / radius).clamp(0.0, 1.0)
    } else {
        0.0
    };
    (hue, sat)
}

pub(crate) fn wheel_point(hue: f32, sat: f32, center: [f32; 2], radius: f32) -> [f32; 2] {
    let angle = hue.to_radians();
    [
        center[0] + angle.cos() * sat.clamp(0.0, 1.0) * radius,
        center[1] - angle.sin() * sat.clamp(0.0, 1.0) * radius,
    ]
}

pub(crate) fn wheel_radius(size: f32) -> f32 {
    (size * 0.5 - PUCK_ROOM_INSIDE_DISC_RIM_PT).max(1.0)
}

const PUCK_RING: Color = Color {
    r: 0.376,
    g: 0.376,
    b: 0.376,
    a: 1.0,
};
const PUCK_DOT: Color = Color {
    r: 0.140,
    g: 0.140,
    b: 0.140,
    a: 1.0,
};

const PUCK_OUTER_R_PT: f32 = 11.9;
const PUCK_FACE_R_PT: f32 = 9.2;
const PUCK_DOT_R_PT: f32 = 2.65;

const OTHER_TINT_OUTER_R_PT: f32 = 5.6;
const OTHER_TINT_FACE_R_PT: f32 = 4.2;
const HELD_ANGLE_W_PT: f32 = 1.5;
const HELD_ANGLE_COLOR: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.75,
};

fn wheel_marks(
    w: WheelVal,
    hold: WheelHold,
    other_tints: &[WheelVal],
    [width, height]: [f32; 2],
) -> Shape {
    let c = [width * 0.5, height * 0.5];
    let radius = wheel_radius(width.min(height));
    let mut marks = Shape::new();
    if hold.hue.holds() {
        let rim = wheel_point(w.hue, 1.0, c, radius);
        marks = marks.stroke(vec![c, rim], HELD_ANGLE_W_PT, HELD_ANGLE_COLOR);
    }
    for other in other_tints {
        let at = wheel_point(other.hue, other.sat, c, radius);
        marks = marks
            .fill(circle(at, OTHER_TINT_OUTER_R_PT), PUCK_RING)
            .fill(circle(at, OTHER_TINT_FACE_R_PT), Color::WHITE);
    }
    wheel_puck(marks, wheel_point(w.hue, w.sat, c, radius))
}

fn wheel_puck(under: Shape, at: [f32; 2]) -> Shape {
    let shadow = [at[0] + 0.6, at[1] + 1.8];
    under
        .fill(
            circle(shadow, PUCK_OUTER_R_PT + 0.8),
            Color::BLACK.alpha(0.05),
        )
        .fill(
            circle(shadow, PUCK_OUTER_R_PT + 0.2),
            Color::BLACK.alpha(0.07),
        )
        .fill(circle(at, PUCK_OUTER_R_PT), PUCK_RING)
        .fill(circle(at, PUCK_FACE_R_PT), Color::WHITE)
        .fill(circle(at, PUCK_DOT_R_PT), PUCK_DOT)
}

fn wheel_pixels(ramps: &RampBakes, size_px: u32) -> Pixels {
    ramps.get(Ramp::Wheel, [size_px, size_px], |side, _| bake_wheel(side))
}

pub(crate) fn bake_wheel(n: u32) -> Pixels {
    let r = n as f32 * 0.5;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            let dist = (dx * dx + dy * dy).sqrt();
            let edge = (r - dist + 0.5).clamp(0.0, 1.0);
            if edge <= 0.0 {
                rgba.extend_from_slice(&[0, 0, 0, 0]);
                continue;
            }
            let hue = (-dy).atan2(dx).to_degrees().rem_euclid(360.0);
            let sat = (dist / r).clamp(0.0, 1.0);
            let [red, green, blue] = wheel_bytes(hue, sat, x, y);
            rgba.extend_from_slice(&[red, green, blue, (edge * 255.0).round() as u8]);
        }
    }
    let p = Pixels::new();
    p.set(n, n, rgba);
    p
}

pub(crate) fn wheel_srgb(hue: f32, radius: f32) -> [f32; 3] {
    let tables = wheel_tables();
    let r = radius.clamp(0.0, 1.0);
    let sat = (table_lookup(&tables.sat, hue) * r.powf(WHEEL_SAT_POWER)).clamp(0.0, 1.0);
    let u = (r / WHEEL_VAL_RADIUS).min(1.0).powf(WHEEL_VAL_POWER);
    let val = (1.0 - table_lookup(&tables.val, hue) * u).clamp(0.0, 1.0);
    hue_srgb(hue).map(|c| val * (1.0 - sat + sat * c))
}

pub(crate) fn wheel_color(hue: f32, radius: f32) -> Color {
    color_from_srgb(wheel_srgb(hue, radius))
}

pub(crate) fn hue_srgb(hue: f32) -> [f32; 3] {
    [0.0, 120.0, 240.0].map(|peak| {
        let away = ((hue - peak + 180.0).rem_euclid(360.0) - 180.0).abs() / 60.0;
        let near = |corner: f32| (1.0 - (away - corner).abs() * 4.0).max(0.0).powi(3);
        (2.0 - away).clamp(0.0, 1.0) + (near(2.0) - near(1.0)) / 24.0
    })
}

fn color_from_srgb([r, g, b]: [f32; 3]) -> Color {
    Color {
        r: rune::color::srgb_decode(r.clamp(0.0, 1.0)),
        g: rune::color::srgb_decode(g.clamp(0.0, 1.0)),
        b: rune::color::srgb_decode(b.clamp(0.0, 1.0)),
        a: 1.0,
    }
}

fn fourier(coef: &[f32; 13], hue: f32) -> f32 {
    let x = hue.to_radians();
    let mut value = coef[0];
    for k in 1..=6 {
        let a = k as f32 * x;
        value += coef[2 * k - 1] * a.cos() + coef[2 * k] * a.sin();
    }
    value
}

fn table_lookup(table: &[f32], hue: f32) -> f32 {
    let n = table.len();
    let x = hue.rem_euclid(360.0) * n as f32 / 360.0;
    let i = (x.floor() as usize) % n;
    let t = x - x.floor();
    let a = table[i];
    let b = table[(i + 1) % n];
    a + (b - a) * t
}

struct WheelTables {
    sat: Vec<f32>,
    val: Vec<f32>,
}

fn wheel_tables() -> &'static WheelTables {
    static TABLES: OnceLock<WheelTables> = OnceLock::new();
    TABLES.get_or_init(|| {
        let sample = |coef: &[f32; 13]| -> Vec<f32> {
            (0..WHEEL_TABLE_STEPS)
                .map(|i| fourier(coef, i as f32 * 360.0 / WHEEL_TABLE_STEPS as f32))
                .collect()
        };
        WheelTables {
            sat: sample(&WHEEL_SAT_FOURIER_COEF),
            val: sample(&WHEEL_VAL_FOURIER_COEF)
                .iter()
                .map(|v| v.max(0.0))
                .collect(),
        }
    })
}

fn wheel_bytes(hue: f32, sat: f32, x: u32, y: u32) -> [u8; 3] {
    let d = dither(x, y);
    wheel_srgb(hue, sat).map(|v| (v.clamp(0.0, 1.0) * 255.0 + d).clamp(0.0, 255.0) as u8)
}

fn dither(x: u32, y: u32) -> f32 {
    const BAYER: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    (BAYER[(y & 7) as usize][(x & 7) as usize] as f32 + 0.5) / 64.0 - 0.5
}

pub(crate) fn circle(center: [f32; 2], radius: f32) -> Vec<[f32; 2]> {
    (0..96)
        .map(|i| {
            let a = i as f32 / 96.0 * TAU;
            [center[0] + a.cos() * radius, center[1] + a.sin() * radius]
        })
        .collect()
}

fn disc(center: [f32; 2], radius: f32) -> Vec<[f32; 2]> {
    (0..32)
        .map(|i| {
            let a = i as f32 / 32.0 * TAU;
            [center[0] + a.cos() * radius, center[1] + a.sin() * radius]
        })
        .collect()
}

const OKLCH_VIVID_STEPS_PER_DEGREE: usize = 4;

pub(crate) fn oklch_vivid(h: f32) -> Color {
    static TABLE: OnceLock<Vec<Color>> = OnceLock::new();
    let table = TABLE.get_or_init(|| {
        let steps = 360 * OKLCH_VIVID_STEPS_PER_DEGREE;
        (0..steps)
            .map(|i| oklch_vivid_searched(i as f32 / OKLCH_VIVID_STEPS_PER_DEGREE as f32))
            .collect()
    });
    let x = h.rem_euclid(360.0) * OKLCH_VIVID_STEPS_PER_DEGREE as f32;
    let i = x.floor() as usize % table.len();
    table[i].mix(table[(i + 1) % table.len()], x - x.floor())
}

fn oklch_vivid_searched(h: f32) -> Color {
    let rad = h.to_radians();
    let l = 0.67 + 0.14 * (rad - 1.85).cos();
    let (mut lo, mut hi) = (0.0f32, 0.34f32);
    for _ in 0..10 {
        let mid = (lo + hi) * 0.5;
        let c = rune::color::oklch_wide(l, mid, h);
        if c.r >= 0.0 && c.r <= 1.0 && c.g >= 0.0 && c.g <= 1.0 && c.b >= 0.0 && c.b <= 1.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    rune::color::oklch(l, lo, h)
}

fn color_to_srgb_bytes(c: Color, x: u32, y: u32) -> [u8; 4] {
    let d = dither(x, y);
    let enc = |v: f32| {
        let s = rune::color::srgb_encode(v.clamp(0.0, 1.0));
        (s * 255.0 + d).clamp(0.0, 255.0) as u8
    };
    [enc(c.r), enc(c.g), enc(c.b), 255]
}

fn bake_horizontal_gradient(w: u32, h: u32, sample: impl Fn(f32) -> Color) -> Pixels {
    let w = w.max(2);
    let h = h.max(2);
    let cols: Vec<Color> = (0..w).map(|x| sample(x as f32 / (w - 1) as f32)).collect();
    let mut rgba = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for (x, &col) in cols.iter().enumerate() {
            rgba.extend_from_slice(&color_to_srgb_bytes(col, x as u32, y));
        }
    }
    let px = Pixels::new();
    px.set(w, h, rgba);
    px
}

fn hue_strip_pixels(ramps: &RampBakes, w_px: u32, h_px: u32) -> Pixels {
    let size = [w_px.clamp(32, 2048), h_px.clamp(4, 64)];
    ramps.get(Ramp::HueStrip, size, |w, h| {
        bake_horizontal_gradient(w, h, |t| oklch_vivid(t * 360.0))
    })
}

pub(crate) fn hue_delta(a: f32, b: f32) -> f32 {
    (b - a + 180.0).rem_euclid(360.0) - 180.0
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HslTrackKind {
    Hue,
    Sat,
    Lum,
}

fn hsl_track_pixels(
    ramps: &RampBakes,
    kind: HslTrackKind,
    [prev_hue, cur_hue, next_hue]: [f32; 3],
    w_px: u32,
    h_px: u32,
) -> Pixels {
    let ramp = Ramp::HslTrack {
        kind: kind as u8,
        prev_hue: prev_hue.round() as i32,
        cur_hue: cur_hue.round() as i32,
        next_hue: next_hue.round() as i32,
    };
    ramps.get(ramp, [w_px.clamp(32, 2048), h_px.clamp(4, 48)], |w, h| {
        bake_hsl_track(kind, [prev_hue, cur_hue, next_hue], w, h)
    })
}

const HUE_REACH_TOWARD_THE_NEXT_BAND: f32 = 0.45;

pub(crate) fn band_hue_moved_to([prev, hue, next]: [f32; 3], slider: f32) -> f32 {
    let toward = if slider < 0.0 { prev } else { next };
    let gap = hue_delta(hue, toward);
    (hue + slider.abs() * HUE_REACH_TOWARD_THE_NEXT_BAND * gap).rem_euclid(360.0)
}

fn bake_hsl_track(
    kind: HslTrackKind,
    [prev_hue, cur_hue, next_hue]: [f32; 3],
    w: u32,
    h: u32,
) -> Pixels {
    let band = oklch_vivid(cur_hue);
    match kind {
        HslTrackKind::Hue => {
            let hues = [prev_hue, cur_hue, next_hue];
            bake_horizontal_gradient(w, h, |t| {
                oklch_vivid(band_hue_moved_to(hues, t * 2.0 - 1.0))
            })
        }
        HslTrackKind::Sat => {
            let [l, _, _, _] = band.to_oklab();
            let grey = rune::color::oklch(l.clamp(0.45, 0.65), 0.0, 0.0);
            bake_horizontal_gradient(w, h, |t| grey.mix(band, t))
        }
        HslTrackKind::Lum => {
            let dark = rune::color::oklch(0.16, 0.03, cur_hue);
            let light = rune::color::oklch(0.95, 0.03, cur_hue);
            bake_horizontal_gradient(w, h, |t| {
                if t < 0.5 {
                    dark.mix(band, t * 2.0)
                } else {
                    band.mix(light, (t - 0.5) * 2.0)
                }
            })
        }
    }
}

pub(crate) fn band_hue_deg(name: &str, index: usize, count: usize) -> f32 {
    match name.to_ascii_lowercase().as_str() {
        "red" => 25.0,
        "orange" => 55.0,
        "yellow" => 100.0,
        "green" => 140.0,
        "aqua" | "cyan" => 195.0,
        "blue" => 255.0,
        "purple" | "violet" => 295.0,
        "magenta" | "pink" => 340.0,
        _ => (index as f32 / count.max(1) as f32 * 360.0 + 25.0).rem_euclid(360.0),
    }
}

pub(crate) fn band_swatch_key(id: InstanceId, parent: &ParamPath, index: usize) -> String {
    let group = parent.to_string();
    format!("band-{}-{group}-{index}", id.number())
}

fn hsl_field_kind(key: &str, label: &str) -> Option<HslTrackKind> {
    let k = key.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    if k == "hue" || l == "hue" {
        Some(HslTrackKind::Hue)
    } else if k == "sat" || k == "saturation" || l == "saturation" {
        Some(HslTrackKind::Sat)
    } else if k == "lum" || k == "luminance" || l == "luminance" {
        Some(HslTrackKind::Lum)
    } else {
        None
    }
}

pub(crate) struct Bands<'a> {
    pub(crate) path: &'a ParamPath,
    pub(crate) names: &'a [String],
    pub(crate) fields: &'a [ParamSpec],
    pub(crate) items: &'a [ParamValue],
}

pub(crate) fn band_group(ctl: &Ctl, bands: Bands) -> El {
    let (state, id, width, scale) = (ctl.state, ctl.id, ctl.width, ctl.scale);
    let Bands {
        path: parent,
        names,
        fields,
        items,
    } = bands;
    assert_eq!(
        names.len(),
        items.len(),
        "band_group names every band it shows"
    );
    let fit = ctl.fit.unpacked();
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let n = items.len();
    if n == 0 {
        return col();
    }
    let group = parent.to_string();
    let pick = state.session.picks.band_pick(id, &group, n);
    let hues: Vec<f32> = (0..n)
        .map(|i| {
            let name = names[i].as_str();
            band_hue_deg(name, i, n)
        })
        .collect();

    let def = state
        .engine
        .get()
        .zip(state.find_instance(id))
        .and_then(|(eng, i)| eng.registry().tool(i.tool()));
    let item_default = def.and_then(|d| d.params.list_item_default(parent));
    let field_default = |key: &str| match item_default.as_deref() {
        Some(ParamValue::Struct(defaults)) => defaults.get(key),
        _ => None,
    };
    let mut selector = row().w_full().center_y();
    if n > 8 {
        selector = selector.gap(4.0);
    }
    for (i, item) in items.iter().enumerate() {
        let selected = i == pick;
        let name = &names[i];
        let swatch = oklch_vivid(hues[i]);
        let modified = match item {
            ParamValue::Struct(map) => (fields.iter().filter(|f| !f.hidden)).any(|f| {
                map.get(&f.key)
                    .zip(field_default(&f.key))
                    .is_some_and(|(v, default)| !v.matches_default(default))
            }),
            _ => false,
        };
        let mut disc_el = el()
            .size(28.0, 28.0)
            .radius(14.0)
            .center()
            .fill(swatch)
            .border(
                if selected { 2.5 } else { 1.5 },
                if selected {
                    accent
                } else {
                    Color::WHITE.alpha(0.18)
                },
            )
            .a11y_hidden();
        if selected {
            let dot = if swatch.luminance() > 0.45 {
                Color::BLACK.alpha(0.75)
            } else {
                Color::WHITE.alpha(0.92)
            };
            disc_el = disc_el.child(el().size(7.0, 7.0).radius(3.5).fill(dot));
        }
        let group_key = group.clone();
        let mut cell = col()
            .h(48.0)
            .radius(12.0)
            .gap(3.0)
            .items_center()
            .justify_center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.94)
            .into_button(
                band_swatch_key(id, parent, i),
                format!("Select {name} band"),
                ButtonFeel::Plain,
            )
            .el()
            .on_press(move |s: &mut State| s.session.picks.select_band(id, &group_key, i))
            .child(disc_el);
        cell = if n <= 8 {
            cell.grow(1.0).min_w(0.0)
        } else {
            cell.w(48.0)
        };
        if modified && !selected {
            cell = cell.child(el().size(4.0, 4.0).radius(2.0).fill(accent).a11y_hidden());
        }
        selector = selector.child(cell);
    }
    let selector = if n > 8 { selector.scroll_x() } else { selector };

    let cur_name = names[pick].as_str();
    let cur_hue = hues[pick];
    let prev_hue = hues[(pick + n - 1) % n];
    let next_hue = hues[(pick + 1) % n];
    let band_swatch = oklch_vivid(cur_hue);
    let track_w_px = (width * scale.clamp(0.5, 4.0)).round() as u32;
    let track_h_px = (GRADIENT_BAR_H * scale.clamp(0.5, 4.0)).round() as u32;

    let mut body = col().w_full().child(selector).child(
        row()
            .w_full()
            .h(CONTROL_LABEL_H)
            .gap(8.0)
            .center_y()
            .child(
                el().size(10.0, 10.0)
                    .radius(5.0)
                    .fill(band_swatch)
                    .a11y_hidden(),
            )
            .child(
                text(cur_name)
                    .key(format!("band-name-{}-{group}", id.number()))
                    .font(type_::TITLE)
                    .color(t.text),
            ),
    );

    let map = match items.get(pick) {
        Some(ParamValue::Struct(m)) => Some(m),
        _ => None,
    };
    for f in fields.iter().filter(|f| !f.hidden) {
        let field_path = Field::param(parent.clone().index(pick).field(&f.key));
        let Some(fv) = map
            .and_then(|m| m.get(&f.key))
            .or_else(|| field_default(&f.key))
        else {
            continue;
        };
        if let (
            ParamKind::Float {
                default,
                min,
                max,
                unit,
                ..
            },
            ParamValue::Float(x),
        ) = (&f.kind, fv)
        {
            let track = match hsl_field_kind(&f.key, &f.label) {
                Some(kind) => SliderTrack::Gradient(hsl_track_pixels(
                    &state.ramps,
                    kind,
                    [prev_hue, cur_hue, next_hue],
                    track_w_px,
                    track_h_px,
                )),
                None => SliderTrack::Standard,
            };
            body = body.child(slider(Slider {
                id,
                path: &field_path,
                label: &f.label,
                value: *x,
                default: *default,
                range: (*min, *max),
                step: 0.0,
                format: ValueFormat::of(*unit, (*min, *max), 0.0),
                width,
                track,
                lock: None,
                pick: None,
                fit,
            }));
        }
    }
    body
}

const CURVE_GRAPH_MAX_H: f32 = 180.0;
const CURVE_GRAPH_MIN_H: f32 = 80.0;
const CURVE_GROUP_CHROME: f32 = 48.0 + 4.0 + 4.0 + CURVE_HUE_STRIP_H + 4.0;
const CURVE_HUE_STRIP_H: f32 = 12.0;
const POINTER_CURVE_CHIP_H: f32 = 26.0;
const POINTER_CURVE_CHIP_MIN_W: f32 = 56.0;
const POINTER_CURVE_CHIP_GAP: f32 = 4.0;
const POINTER_CURVE_CHIP_FONT: TextStyle = TextStyle::new(12.5, 500.0);

fn curve_graph_h(width: f32) -> f32 {
    (width * 0.5).clamp(150.0, CURVE_GRAPH_MAX_H)
}

pub(crate) const CURVE_HIST_BINS: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CurveHistKind {
    Rgb,
    Red,
    Green,
    Blue,
    OklabL,
    OklchHue,
}

pub(crate) fn curve_hist_kind(key: &str, label: &str, periodic: bool) -> CurveHistKind {
    if periodic {
        return CurveHistKind::OklchHue;
    }
    let k = key.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    match (k.as_str(), l.as_str()) {
        ("red", _) | (_, "red") => CurveHistKind::Red,
        ("green", _) | (_, "green") => CurveHistKind::Green,
        ("blue", _) | (_, "blue") => CurveHistKind::Blue,
        ("luminance", _)
        | ("lum", _)
        | ("lum_sat", _)
        | ("lum_vs_sat", _)
        | (_, "luminance")
        | (_, "lum vs sat") => CurveHistKind::OklabL,
        _ => CurveHistKind::Rgb,
    }
}

pub(crate) fn encode_srgb_channel(v: f32) -> f32 {
    let v = v.clamp(0.0, 1.0);
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

#[derive(Clone, Copy)]
pub(crate) struct CurveEntry<'a> {
    pub key: &'a str,
    pub label: &'a str,
    pub value: &'a Curve,
    pub default: &'a Curve,
    pub periodic: bool,
    pub path: &'a ParamPath,
}

#[derive(Clone, Copy)]
enum CurveStyle {
    Neutral,
    Channel(Color),
    Luma,
    Hue,
}

pub(crate) fn curve_short_label(key: &str, label: &str) -> String {
    let k = key.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    match (k.as_str(), l.as_str()) {
        ("master", _) | (_, "rgb") => "RGB".into(),
        ("red", _) | (_, "red") => "R".into(),
        ("green", _) | (_, "green") => "G".into(),
        ("blue", _) | (_, "blue") => "B".into(),
        ("luminance", _) | ("lum", _) | (_, "luminance") => "Lum".into(),
        ("lum_sat", _) | ("lum_vs_sat", _) | (_, "lum vs sat") => "L/S".into(),
        ("hue_hue", _) | ("hue_vs_hue", _) | (_, "hue vs hue") => "H/H".into(),
        ("hue_sat", _) | ("hue_vs_sat", _) | (_, "hue vs sat") => "H/S".into(),
        ("hue_lum", _) | ("hue_vs_lum", _) | (_, "hue vs lum") => "H/L".into(),
        _ => {
            if let Some((a, b)) = label.split_once(" vs ") {
                let ca = a.chars().next().unwrap_or('?');
                let cb = b.chars().next().unwrap_or('?');
                format!("{ca}/{cb}")
            } else if label.chars().count() <= 5 {
                label.to_string()
            } else {
                label.chars().take(4).collect()
            }
        }
    }
}

fn curve_style(key: &str, label: &str, periodic: bool) -> CurveStyle {
    if periodic {
        return CurveStyle::Hue;
    }
    let k = key.to_ascii_lowercase();
    let l = label.to_ascii_lowercase();
    match (k.as_str(), l.as_str()) {
        ("red", _) | (_, "red") => CurveStyle::Channel(oklch_vivid(25.0)),
        ("green", _) | (_, "green") => CurveStyle::Channel(oklch_vivid(142.0)),
        ("blue", _) | (_, "blue") => CurveStyle::Channel(oklch_vivid(255.0)),
        ("luminance", _) | ("lum", _) | (_, "luminance") => CurveStyle::Luma,
        _ => CurveStyle::Neutral,
    }
}

pub(crate) fn curve_tab_key(id: InstanceId, parent: Option<&ParamPath>, index: usize) -> String {
    let group = group_key(parent);
    format!("curve-{}-{group}-{index}", id.number())
}

pub(crate) fn curve_modified_key(
    id: InstanceId,
    parent: Option<&ParamPath>,
    index: usize,
) -> String {
    let group = group_key(parent);
    format!("curve-modified-{}-{group}-{index}", id.number())
}

pub(crate) fn curve_group(ctl: &Ctl, parent: Option<&ParamPath>, curves: &[CurveEntry]) -> El {
    let (state, id, width) = (ctl.state, ctl.id, ctl.width);
    let room = crate::panel_room(state);
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let group = group_key(parent);
    let pick = state.session.picks.curve_pick(id, &group, curves.len());

    let look = crate::Look::of(state);
    let mut chips = Vec::with_capacity(curves.len());
    for (i, entry) in curves.iter().enumerate() {
        let selected = i == pick;
        let short = curve_short_label(entry.key, entry.label);
        let style = curve_style(entry.key, entry.label, entry.periodic);
        let modified = entry.value != entry.default;
        let group_key = group.clone();

        let badge = match style {
            CurveStyle::Channel(c) => el().size(10.0, 10.0).radius(5.0).fill(c).a11y_hidden(),
            CurveStyle::Neutral => el()
                .size(10.0, 10.0)
                .radius(5.0)
                .fill(Color::WHITE.alpha(0.9))
                .a11y_hidden(),
            CurveStyle::Luma => el()
                .size(10.0, 10.0)
                .radius(5.0)
                .fill(t.text_secondary)
                .border(1.5, Color::WHITE.alpha(0.85))
                .a11y_hidden(),
            CurveStyle::Hue => el()
                .size(12.0, 12.0)
                .radius(6.0)
                .pixels(&hue_strip_pixels(&state.ramps, 48, 48))
                .a11y_hidden(),
        };

        let visual = row()
            .gap(5.0)
            .center_y()
            .fill(if selected { t.control_off } else { t.bg })
            .border(
                if selected { 1.5 } else { 1.0 },
                if selected { accent } else { t.card_border },
            )
            .child(badge);
        let name = text(short)
            .color(if selected { t.text } else { t.text_secondary })
            .a11y_hidden();
        let chip = match look {
            crate::Look::Touch => el().min_w(48.0).h(48.0).py(7.0).center().child(
                visual
                    .h(34.0)
                    .px(10.0)
                    .radius(10.0)
                    .child(name.font(type_::LABEL).nowrap()),
            ),
            crate::Look::Pointer => visual
                .w_full()
                .h(POINTER_CURVE_CHIP_H)
                .px(5.0)
                .radius(6.0)
                .justify_center()
                .help(entry.label)
                .child(name.font(POINTER_CURVE_CHIP_FONT).min_w(0.0).truncate()),
        };
        let mut tab = chip
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.95)
            .into_button(
                curve_tab_key(id, parent, i),
                format!("Select {} curve", entry.label),
                ButtonFeel::Plain,
            )
            .el()
            .on_press(move |s: &mut State| s.session.picks.select_curve(id, &group_key, i));
        if modified {
            let dot_inset = if look.pointer() { 3.0 } else { 5.0 };
            tab = tab.child(
                el().key(curve_modified_key(id, parent, i))
                    .size(5.0, 5.0)
                    .radius(2.5)
                    .pin(None, Some(dot_inset), Some(dot_inset), None)
                    .fill(accent)
                    .a11y_hidden(),
            );
        }
        chips.push(tab);
    }
    let selector = match look {
        crate::Look::Touch => row()
            .w_full()
            .gap(6.0)
            .center_y()
            .children(chips)
            .scroll_x(),
        crate::Look::Pointer => el()
            .w_full()
            .auto_fill_columns(POINTER_CURVE_CHIP_MIN_W)
            .gap(POINTER_CURVE_CHIP_GAP)
            .children(chips),
    };

    let entry = &curves[pick];
    let stroke = match curve_style(entry.key, entry.label, entry.periodic) {
        CurveStyle::Channel(c) => c,
        _ => t.text,
    };
    let hist_kind = curve_hist_kind(entry.key, entry.label, entry.periodic);
    let hist = state.curve_histogram_for(id);
    let graph_h = curve_graph_h(width)
        .min(room - CURVE_GROUP_CHROME)
        .max(CURVE_GRAPH_MIN_H);
    col()
        .w_full()
        .gap(4.0)
        .child(selector)
        .child(curve_with_style(
            ctl,
            Param {
                path: entry.path,
                label: entry.label,
                value: entry.value,
                default: entry.default,
            },
            entry.periodic,
            CurveLook {
                stroke,
                histogram: hist,
                hist_kind,
                frame: CurveFrame {
                    height: graph_h,
                    heading: false,
                },
            },
        ))
}

struct CurveFrame {
    height: f32,
    heading: bool,
}

struct CurveLook<'a> {
    stroke: Color,
    histogram: Option<&'a Arc<CurveHistogram>>,
    hist_kind: CurveHistKind,
    frame: CurveFrame,
}

pub(crate) fn flat_neutral_y(default: &Curve) -> Option<f32> {
    let first = default.points.first()?;
    if default.points.iter().all(|p| (p.y - first.y).abs() < 1e-4) {
        Some(first.y)
    } else {
        None
    }
}

pub(crate) fn is_curve_endpoint(c: &Curve, idx: usize, periodic: bool) -> bool {
    if c.points.len() <= 2 {
        return true;
    }
    if periodic {
        return false;
    }
    let (min_i, max_i) = curve_ends(c);
    min_i == Some(idx) || max_i == Some(idx)
}

fn curve_ends(c: &Curve) -> (Option<usize>, Option<usize>) {
    let min_i = c
        .points
        .iter()
        .enumerate()
        .min_by(|a, b| a.1.x.total_cmp(&b.1.x))
        .map(|(i, _)| i);
    let max_i = c
        .points
        .iter()
        .enumerate()
        .rev()
        .max_by(|a, b| a.1.x.total_cmp(&b.1.x))
        .map(|(i, _)| i);
    (min_i, max_i)
}

pub(crate) fn default_point(c: &Curve, default: &Curve, i: usize) -> Option<Pt> {
    let p = *default.points.get(i)?;
    let (dl, dr) = curve_ends(default);
    let (cl, cr) = curve_ends(c);
    let holds = |d: Option<usize>, c: Option<usize>| d != Some(i) || c == Some(i);
    (holds(dl, cl) && holds(dr, cr)).then_some(p)
}

pub(crate) fn curve(ctl: &Ctl, p: Param<&Curve>, periodic: bool) -> El {
    let (state, id, width) = (ctl.state, ctl.id, ctl.width);
    let (path, label) = (p.path, p.label);
    let t = tok::theme(true);
    let key_name = match path.segments().last() {
        Some(PathSeg::Key(k)) => k.as_str(),
        _ => label,
    };
    let hist_kind = curve_hist_kind(key_name, label, periodic);
    let hist = state.curve_histogram_for(id);
    curve_with_style(
        ctl,
        p,
        periodic,
        CurveLook {
            stroke: t.text,
            histogram: hist,
            hist_kind,
            frame: CurveFrame {
                height: curve_graph_h(width),
                heading: true,
            },
        },
    )
}

fn curve_with_style(ctl: &Ctl, p: Param<&Curve>, periodic: bool, look: CurveLook) -> El {
    let (id, width, scale) = (ctl.id, ctl.width, ctl.scale);
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let CurveLook {
        stroke,
        histogram,
        hist_kind,
        frame,
    } = look;
    let t = tok::theme(true);
    let height = frame.height;
    let path = path.clone();
    let default = default.clone();
    let neutral_y = flat_neutral_y(&default);
    let key = param_key(id, &path);
    let draw_curve = value.clone();
    let draw_hist = histogram.cloned();
    let canvas = canvas_with(move |[w, h], _| {
        curve_shape(
            &draw_curve,
            periodic,
            neutral_y,
            stroke,
            draw_hist.as_deref(),
            hist_kind,
            [w, h],
        )
    })
    .key(keys::graph(&key))
    .size(width, height)
    .role("application")
    .label(format!("{label} curve"))
    .touch_drags_at_once()
    .on_drag(move |s: &mut State, d: &mut Drag, tx| {
        let Some(mut c) = current_curve(s, id, &path) else {
            return;
        };
        let rect = curve_graph_rect(d.w, d.h);
        match d.phase {
            Phase::Down => {
                if d.clicks >= 2 {
                    s.curve_drag = None;
                    let hit = nearest_curve_point(&c, d.x, d.y, rect, HIT_R);
                    if let Some(i) = hit {
                        if let Some(p) = default_point(&c, &default, i) {
                            place_curve_point(&mut c, i, p.x, p.y, periodic);
                            set_param_value(
                                s,
                                id,
                                &path,
                                ParamValue::Curve(c),
                                Progress::Completed,
                            );
                        } else if !is_curve_endpoint(&c, i, periodic) {
                            c.points.remove(i);
                            set_param_value(
                                s,
                                id,
                                &path,
                                ParamValue::Curve(c),
                                Progress::Completed,
                            );
                        }
                    } else {
                        set_param_value(
                            s,
                            id,
                            &path,
                            ParamValue::Curve(default.clone()),
                            Progress::Completed,
                        );
                    }
                    d.data = -2.0;
                    return;
                }
                let start = c.clone();
                d.data = match nearest_curve_point(&c, d.x, d.y, rect, HIT_R) {
                    Some(i) => i as f32,
                    None => match curve_line_hit(&c, periodic, d.x, d.y, rect, HIT_R) {
                        Some(x) => {
                            c.points
                                .push(Pt::new(x, c.eval(x, periodic).clamp(0.0, 1.0)));
                            tx.instant();
                            set_param_value(
                                s,
                                id,
                                &path,
                                ParamValue::Curve(c.clone()),
                                Progress::GestureStep,
                            );
                            (c.points.len() - 1) as f32
                        }
                        None => -1.0,
                    },
                };
                let grabbed = (d.data >= 0.0)
                    .then(|| c.points[d.data as usize])
                    .map(|p| curve_value_local(p.x, p.y, rect));
                s.curve_drag = Some(CurveDrag {
                    start,
                    point_from_finger: grabbed.map_or([0.0, 0.0], |[x, y]| [x - d.x, y - d.y]),
                });
            }
            Phase::Move => {
                if d.data == -2.0 {
                    return;
                }
                let drag = s.curve_drag.as_ref();
                let start = drag.map(|drag| &drag.start);
                let [x, y] = drag.map_or([d.x, d.y], |drag| drag.point_at(d));
                let moved = start != Some(&c);
                let added = start.is_some_and(|o| o.points.len() < c.points.len());
                if d.dx.hypot(d.dy) < DRAG_SLOP && (!moved || added) {
                    return;
                }
                if d.data == -1.0 {
                    if d.dx.hypot(d.dy) < s.slop_of_a_press_that_may_be_a_tap() {
                        return;
                    }
                    let (x, y) = curve_local_value_for(d.x, d.y, rect, periodic);
                    c.points.push(Pt::new(x, y));
                    d.data = (c.points.len() - 1) as f32;
                    tx.instant();
                    set_param_value(s, id, &path, ParamValue::Curve(c), Progress::GestureStep);
                } else if d.data >= 0.0 {
                    tx.instant();
                    let mut edit = CurveEdit {
                        state: s,
                        id,
                        path: &path,
                        rect,
                        periodic,
                        progress: Progress::GestureStep,
                    };
                    set_curve_point(&mut edit, &mut c, d.data as usize, x, y);
                }
            }
            Phase::Up => {
                if d.data == -2.0 {
                    d.data = 0.0;
                    return;
                }
                let drag = s.curve_drag.take();
                let [x, y] = (drag.as_ref()).map_or([d.x, d.y], |drag| drag.point_at(d));
                let start = drag.map(|drag| drag.start);
                let moved = start.as_ref() != Some(&c);
                if d.cancelled() {
                    if let Some(orig) = start
                        && orig != c
                    {
                        set_param_value(s, id, &path, ParamValue::Curve(orig), Progress::Completed);
                    }
                    d.data = 0.0;
                    return;
                }
                if d.data >= 0.0 {
                    let added = start
                        .as_ref()
                        .is_some_and(|o| o.points.len() < c.points.len());
                    if d.dx.hypot(d.dy) < DRAG_SLOP && (!moved || added) {
                        if added {
                            set_param_value(
                                s,
                                id,
                                &path,
                                ParamValue::Curve(c),
                                Progress::Completed,
                            );
                        }
                        d.data = 0.0;
                        return;
                    }
                    let i = d.data as usize;
                    let mut edit = CurveEdit {
                        state: s,
                        id,
                        path: &path,
                        rect,
                        periodic,
                        progress: Progress::Completed,
                    };
                    set_curve_point(&mut edit, &mut c, i, x, y);
                }
                d.data = 0.0;
            }
        }
    });

    let mut out = col().w_full().gap(4.0);
    if frame.heading {
        out = out.child(control_head(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary),
            text(format!("{} points", value.points.len()))
                .font(type_::LABEL)
                .color(t.text_secondary),
        ));
    }
    out = out.child(canvas);

    if periodic {
        let pad = 14.0;
        let strip_w = (width - pad * 2.0).max(1.0);
        let strip_h = CURVE_HUE_STRIP_H;
        let px_w = (strip_w * scale.clamp(0.5, 4.0)).round() as u32;
        let px_h = (strip_h * scale.clamp(0.5, 4.0)).round() as u32;
        out = out.child(
            row().w_full().px(pad).child(
                el().key(keys::hue_strip(&key))
                    .size(strip_w, strip_h)
                    .radius(6.0)
                    .pixels(&hue_strip_pixels(&ctl.state.ramps, px_w, px_h))
                    .border(0.75, Color::WHITE.alpha(0.16))
                    .a11y_hidden(),
            ),
        );
    }
    out
}

fn current_curve(s: &State, id: InstanceId, path: &ParamPath) -> Option<Curve> {
    match current_value(s, id, path) {
        Some(ParamValue::Curve(c)) => Some(c.clone()),
        _ => None,
    }
}

#[derive(Clone, Debug)]
pub(crate) struct CurveDrag {
    start: Curve,
    point_from_finger: [f32; 2],
}

impl CurveDrag {
    fn point_at(&self, d: &Drag) -> [f32; 2] {
        [
            d.x + self.point_from_finger[0],
            d.y + self.point_from_finger[1],
        ]
    }
}

struct CurveEdit<'a> {
    state: &'a mut State,
    id: InstanceId,
    path: &'a ParamPath,
    rect: [f32; 4],
    periodic: bool,
    progress: Progress,
}

fn place_curve_point(c: &mut Curve, i: usize, vx: f32, vy: f32, periodic: bool) {
    let Some(p) = c.points.get_mut(i) else { return };
    p.x = vx;
    p.y = vy;
    if periodic && (vx <= 1e-4 || vx >= 1.0 - 1e-4) {
        for (j, other) in c.points.iter_mut().enumerate() {
            if j != i && (other.x <= 1e-4 || other.x >= 1.0 - 1e-4) {
                other.y = vy;
            }
        }
    }
}

fn set_curve_point(edit: &mut CurveEdit<'_>, c: &mut Curve, i: usize, x: f32, y: f32) {
    if i < c.points.len() {
        let (vx, vy) = curve_local_value_for(x, y, edit.rect, edit.periodic);
        place_curve_point(c, i, vx, vy, edit.periodic);
        set_param_value(
            edit.state,
            edit.id,
            edit.path,
            ParamValue::Curve(c.clone()),
            edit.progress,
        );
    }
}

pub(crate) fn curve_graph_rect(w: f32, h: f32) -> [f32; 4] {
    let pad = 14.0;
    [pad, pad, (w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0)]
}

#[cfg(test)]
pub(crate) fn curve_local_value(x: f32, y: f32, rect: [f32; 4]) -> (f32, f32) {
    curve_local_value_for(x, y, rect, false)
}

pub(crate) fn curve_local_value_for(x: f32, y: f32, rect: [f32; 4], periodic: bool) -> (f32, f32) {
    let raw_x = (x - rect[0]) / rect[2];
    let vx = if periodic {
        if (raw_x - 1.0).abs() <= 1e-4 {
            1.0
        } else {
            raw_x.rem_euclid(1.0)
        }
    } else {
        raw_x.clamp(0.0, 1.0)
    };
    let vy = (1.0 - (y - rect[1]) / rect[3]).clamp(0.0, 1.0);
    (vx, vy)
}

pub(crate) fn curve_value_local(x: f32, y: f32, rect: [f32; 4]) -> [f32; 2] {
    [rect[0] + x * rect[2], rect[1] + (1.0 - y) * rect[3]]
}

pub(crate) fn nearest_curve_point(
    c: &Curve,
    x: f32,
    y: f32,
    rect: [f32; 4],
    threshold: f32,
) -> Option<usize> {
    c.points
        .iter()
        .enumerate()
        .filter_map(|(i, p)| {
            let [px, py] = curve_value_local(p.x, p.y, rect);
            let d = ((px - x).powi(2) + (py - y).powi(2)).sqrt();
            (d <= threshold).then_some((i, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

fn curve_line(c: &Curve, periodic: bool, rect: [f32; 4]) -> Vec<[f32; 2]> {
    (0..=128)
        .map(|i| {
            let x = i as f32 / 128.0;
            let y = c.eval(x, periodic).clamp(0.0, 1.0);
            curve_value_local(x, y, rect)
        })
        .collect()
}

pub(crate) fn curve_line_hit(
    c: &Curve,
    periodic: bool,
    x: f32,
    y: f32,
    rect: [f32; 4],
    threshold: f32,
) -> Option<f32> {
    curve_line(c, periodic, rect)
        .windows(2)
        .map(|w| {
            let ([ax, ay], [bx, by]) = (w[0], w[1]);
            let (ux, uy) = (bx - ax, by - ay);
            let len2 = ux * ux + uy * uy;
            let t = if len2 > 0.0 {
                (((x - ax) * ux + (y - ay) * uy) / len2).clamp(0.0, 1.0)
            } else {
                0.0
            };
            let (px, py) = (ax + t * ux, ay + t * uy);
            (px, (px - x).hypot(py - y))
        })
        .filter(|&(_, d)| d <= threshold)
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(px, _)| ((px - rect[0]) / rect[2]).clamp(0.0, 1.0))
}

fn draw_histogram_area(
    s: Shape,
    bins: &[f32],
    rect: [f32; 4],
    height_scale: f32,
    fill: Color,
    outline: Color,
) -> Shape {
    let n = bins.len();
    if n < 2 {
        return s;
    }
    let inset_x = 2.0f32.min(rect[2] * 0.05);
    let x0 = rect[0] + inset_x;
    let w = (rect[2] - inset_x * 2.0).max(1.0);
    let bottom = rect[1] + rect[3] - 1.0;
    let max_h = (rect[3] - 4.0).max(1.0) * height_scale;

    let mut top = Vec::with_capacity(n);
    for (i, &v) in bins.iter().enumerate() {
        let fx = i as f32 / (n - 1) as f32;
        let px = x0 + fx * w;
        let py = bottom - v.clamp(0.0, 1.0) * max_h;
        top.push([px, py]);
    }
    let mut poly = Vec::with_capacity(n + 2);
    poly.push([x0, bottom]);
    poly.extend_from_slice(&top);
    poly.push([x0 + w, bottom]);
    let s = s.fill(poly, fill);
    if outline.a > 0.0 {
        s.stroke(top, 1.0, outline)
    } else {
        s
    }
}

fn draw_hue_histogram(s: Shape, bins: &[f32], rect: [f32; 4], outline: Color) -> Shape {
    let n = bins.len();
    if n < 2 {
        return s;
    }
    let inset_x = 2.0f32.min(rect[2] * 0.05);
    let x0 = rect[0] + inset_x;
    let w = (rect[2] - inset_x * 2.0).max(1.0);
    let bottom = rect[1] + rect[3] - 1.0;
    let max_h = (rect[3] - 4.0).max(1.0) * 0.82;
    let bar_w = w / n as f32;

    let mut s = s;
    let mut top = Vec::with_capacity(n);
    for (i, &v) in bins.iter().enumerate() {
        let clamped = v.clamp(0.0, 1.0);
        let h = clamped * max_h;
        let bx = x0 + i as f32 * bar_w;
        top.push([bx + bar_w * 0.5, bottom - h]);
        if h > 0.5 {
            let hue_deg = (i as f32 + 0.5) / n as f32 * 360.0;
            let c = oklch_vivid(hue_deg).alpha(0.32);
            s = s.rect([bx, bottom - h, (bar_w + 0.35).min(x0 + w - bx), h], c);
        }
    }
    if outline.a > 0.0 {
        s = s.stroke(top, 1.0, outline);
    }
    s
}

fn curve_shape(
    c: &Curve,
    periodic: bool,
    neutral_y: Option<f32>,
    stroke: Color,
    histogram: Option<&CurveHistogram>,
    hist_kind: CurveHistKind,
    [w, h]: [f32; 2],
) -> Shape {
    let t = tok::theme(true);
    let rect = curve_graph_rect(w, h);
    let mut s = Shape::new().rounded_rect(rect, 10.0, t.bg);
    if let Some(hist) = histogram {
        let r_col = oklch_vivid(25.0);
        let g_col = oklch_vivid(142.0);
        let b_col = oklch_vivid(255.0);
        match hist_kind {
            CurveHistKind::Rgb => {
                s = draw_histogram_area(
                    s,
                    &hist.r,
                    rect,
                    0.78,
                    r_col.alpha(0.09),
                    r_col.alpha(0.24),
                );
                s = draw_histogram_area(
                    s,
                    &hist.g,
                    rect,
                    0.78,
                    g_col.alpha(0.09),
                    g_col.alpha(0.24),
                );
                s = draw_histogram_area(
                    s,
                    &hist.b,
                    rect,
                    0.78,
                    b_col.alpha(0.09),
                    b_col.alpha(0.24),
                );
                s = draw_histogram_area(
                    s,
                    &hist.luma,
                    rect,
                    0.84,
                    t.text.alpha(0.15),
                    t.text_secondary.alpha(0.45),
                );
            }
            CurveHistKind::Red => {
                s = draw_histogram_area(
                    s,
                    &hist.r,
                    rect,
                    0.84,
                    r_col.alpha(0.20),
                    r_col.alpha(0.50),
                );
            }
            CurveHistKind::Green => {
                s = draw_histogram_area(
                    s,
                    &hist.g,
                    rect,
                    0.84,
                    g_col.alpha(0.20),
                    g_col.alpha(0.50),
                );
            }
            CurveHistKind::Blue => {
                s = draw_histogram_area(
                    s,
                    &hist.b,
                    rect,
                    0.84,
                    b_col.alpha(0.20),
                    b_col.alpha(0.50),
                );
            }
            CurveHistKind::OklabL => {
                s = draw_histogram_area(
                    s,
                    &hist.oklab_l,
                    rect,
                    0.84,
                    t.text.alpha(0.16),
                    t.text_secondary.alpha(0.45),
                );
            }
            CurveHistKind::OklchHue => {
                s = draw_hue_histogram(s, &hist.hue, rect, t.text_secondary.alpha(0.35));
            }
        }
    }
    for k in 1..4 {
        let f = k as f32 / 4.0;
        let gx = rect[0] + f * rect[2];
        let gy = rect[1] + f * rect[3];
        s = s
            .line(
                [gx, rect[1]],
                [gx, rect[1] + rect[3]],
                1.0,
                LineCap::Butt,
                t.separator,
            )
            .line(
                [rect[0], gy],
                [rect[0] + rect[2], gy],
                1.0,
                LineCap::Butt,
                t.separator,
            );
    }
    if let Some(ny) = neutral_y {
        let y = rect[1] + (1.0 - ny.clamp(0.0, 1.0)) * rect[3];
        s = s.line(
            [rect[0], y],
            [rect[0] + rect[2], y],
            1.5,
            LineCap::Butt,
            t.text_secondary.alpha(0.45),
        );
    } else {
        s = s.line(
            [rect[0], rect[1] + rect[3]],
            [rect[0] + rect[2], rect[1]],
            1.0,
            LineCap::Butt,
            t.separator,
        );
    }
    s = s.stroke(curve_line(c, periodic, rect), 2.5, stroke);
    for p in &c.points {
        let at = curve_value_local(p.x, p.y, rect);
        s = s
            .fill(disc(at, HANDLE_R + 1.5), Color::BLACK.alpha(0.5))
            .fill(disc(at, HANDLE_R), Color::WHITE)
            .fill(disc(at, HANDLE_R - 3.0), t.bg);
    }
    s
}

pub(crate) const RANGE_H: f32 = SLIDER_ROW_H * 2.0;

pub(crate) fn range(ctl: &Ctl, p: Param<RangeVal>, top: f32, pick: Option<El>) -> El {
    let (id, width, fit) = (ctl.id, ctl.width, ctl.fit);
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let t = tok::theme(true);
    let key = param_key(id, path);
    let bar_path = path.clone();
    let bar = el()
        .key(keys::bar(&key))
        .size(width, SLIDER_HIT_H)
        .mt(-SLIDER_HIT_OVERHANG)
        .mb(-SLIDER_HIT_OVERHANG)
        .role("slider")
        .label(format!("{label} range"))
        .shape_with(move |[w, _], _| range_shape(value, RangeTrack::of(w, top), SLIDER_HIT_H))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let Some(ParamValue::Range(mut r)) = current_value(s, id, &bar_path).cloned() else {
                return;
            };
            let track = RangeTrack::of(d.w, top);
            match d.phase {
                Phase::Down => {
                    axis_down(s, &key);
                    s.drag_moved.remove(&key);
                    let on_handle = (d.x - track.x_of(r.lo)).abs() <= RANGE_HANDLE_HIT_R
                        || (d.x - track.x_of(r.hi)).abs() <= RANGE_HANDLE_HIT_R;
                    if d.clicks >= 2 && on_handle {
                        set_param_value(
                            s,
                            id,
                            &bar_path,
                            ParamValue::Range(default),
                            Progress::Completed,
                        );
                        d.data = f32::NAN;
                        return;
                    }
                    if !on_handle && !in_track_zone(d.y, SLIDER_TRACK_H) {
                        d.data = f32::NAN;
                        return;
                    }
                    let h = track.nearest_handle(r, d.x);
                    d.data = if h == 0 {
                        RangeHandleDrag::Lo { start: r.lo }
                    } else {
                        RangeHandleDrag::Hi { start: r.hi }
                    }
                    .to_drag_data();
                }
                Phase::Move => {
                    let dx = match axis_move(s, &key, d, tx) {
                        AxisMove::SetsTheValue { dx } => dx,
                        AxisMove::TurnsIntoAPan => return take_back_a_drag(s, &key),
                        AxisMove::LeavesTheValue => return,
                    };
                    let Some(handle) = RangeHandleDrag::from_drag_data(d.data) else {
                        return;
                    };
                    let (is_lo, start) = handle.is_lo_and_start();
                    note_the_drag_moved(s, &key);
                    let v = track.clamp(start + dx * track.value_per_px());
                    if is_lo {
                        r.lo = v.min(r.hi);
                    } else {
                        r.hi = v.max(r.lo);
                    }
                    tx.instant();
                    set_param_value(
                        s,
                        id,
                        &bar_path,
                        ParamValue::Range(r),
                        Progress::GestureStep,
                    );
                }
                Phase::Up => {
                    let travel = axis_up(s, &key, d, tx);
                    let Some(handle) = RangeHandleDrag::from_drag_data(d.data) else {
                        return;
                    };
                    let (is_lo, start) = handle.is_lo_and_start();
                    let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                        return take_back_a_drag(s, &key);
                    };
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    if !dragged {
                        let handle_x = track.x_of(start);
                        if (d.x - handle_x).abs() <= RANGE_HANDLE_HIT_R {
                            return;
                        }
                        let dir = if d.x < handle_x { -1.0 } else { 1.0 };
                        let v = track.clamp(start + dir * track.tap_step());
                        if is_lo {
                            r.lo = v.min(r.hi);
                        } else {
                            r.hi = v.max(r.lo);
                        }
                        set_param_value(
                            s,
                            id,
                            &bar_path,
                            ParamValue::Range(r),
                            Progress::Completed,
                        );
                        return;
                    }
                    let v = track.clamp(start + dx * track.value_per_px());
                    if is_lo {
                        r.lo = v.min(r.hi);
                    } else {
                        r.hi = v.max(r.lo);
                    }
                    set_param_value(s, id, &bar_path, ParamValue::Range(r), Progress::Completed);
                }
            }
        });
    let bar = fit.shares_the_panel_with_its_scroll(bar);
    let feather_path = Field::param(path.clone()).comp(2);
    col()
        .w_full()
        .child(
            control_head(
                text(label.to_string())
                    .font(type_::SECTION)
                    .color(t.text_secondary),
                beside_value(
                    text(format!("{:.2} – {:.2}", value.lo, value.hi))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                    pick,
                ),
            )
            .paint_order(1),
        )
        .child(bar)
        .child(slider(Slider {
            id,
            path: &feather_path,
            label: "Feather",
            value: value.feather,
            default: default.feather,
            range: FEATHER_RANGE,
            step: 0.0,
            format: ValueFormat::of(ParamUnit::Plain, FEATHER_RANGE, 0.0),
            width,
            track: SliderTrack::Standard,
            lock: None,
            pick: None,
            fit,
        }))
}

const FEATHER_RANGE: (f32, f32) = (0.0, 0.5);

#[derive(Clone, Copy, Debug, PartialEq)]
enum RangeHandleDrag {
    Lo { start: f32 },
    Hi { start: f32 },
}

impl RangeHandleDrag {
    fn to_drag_data(self) -> f32 {
        match self {
            Self::Lo { start } => start + 1.0,
            Self::Hi { start } => -(start + 1.0),
        }
    }

    fn from_drag_data(data: f32) -> Option<Self> {
        if data.is_nan() || data == 0.0 {
            None
        } else if data > 0.0 {
            Some(Self::Lo { start: data - 1.0 })
        } else {
            Some(Self::Hi { start: -data - 1.0 })
        }
    }

    fn is_lo_and_start(self) -> (bool, f32) {
        match self {
            Self::Lo { start } => (true, start),
            Self::Hi { start } => (false, start),
        }
    }
}

const TAP_STEP_SHARE_OF_THE_TRACK: f32 = 0.01;
const FEATHER_RAMP_OPACITY: f32 = 0.45;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct RangeTrack {
    left_px: f32,
    right_px: f32,
    top: f32,
}

impl RangeTrack {
    pub(crate) fn of(w: f32, top: f32) -> Self {
        assert!(
            top > 0.0,
            "a range track runs from 0 up to a positive top, not {top}"
        );
        Self {
            left_px: RANGE_HANDLE_R,
            right_px: (w - RANGE_HANDLE_R).max(RANGE_HANDLE_R + 1.0),
            top,
        }
    }

    fn span_px(self) -> f32 {
        (self.right_px - self.left_px).max(1.0)
    }

    pub(crate) fn x_of(self, v: f32) -> f32 {
        self.left_px + v / self.top * self.span_px()
    }

    #[cfg(test)]
    pub(crate) fn value_at(self, x: f32) -> f32 {
        self.clamp((x - self.left_px) * self.value_per_px())
    }

    fn value_per_px(self) -> f32 {
        self.top / self.span_px()
    }

    fn tap_step(self) -> f32 {
        self.top * TAP_STEP_SHARE_OF_THE_TRACK
    }

    fn clamp(self, v: f32) -> f32 {
        v.clamp(0.0, self.top)
    }

    pub(crate) fn nearest_handle(self, v: RangeVal, x: f32) -> usize {
        if (x - self.x_of(v.lo)).abs() <= (x - self.x_of(v.hi)).abs() {
            0
        } else {
            1
        }
    }

    pub(crate) fn feather_ramps_px(self, v: RangeVal) -> [[f32; 2]; 2] {
        let lo = self.x_of(v.lo);
        let hi = self.x_of(v.hi);
        let feather = self.x_of(v.feather.max(0.0)) - self.left_px;
        [
            [(lo - feather).max(self.left_px), lo],
            [hi, (hi + feather).min(self.right_px)],
        ]
    }
}

fn range_shape(v: RangeVal, track: RangeTrack, h: f32) -> Shape {
    let t = tok::theme(true);
    let w = track.right_px + RANGE_HANDLE_R;
    let mid = h * 0.5;
    let bar = SLIDER_BAR_H;
    let lo = track.x_of(v.lo);
    let hi = track.x_of(v.hi);
    let mut s = Shape::new()
        .rounded_rect([0.0, mid - bar * 0.5, w, bar], bar * 0.5, t.control_track)
        .rounded_rect(
            [lo, mid - bar * 0.5, (hi - lo).max(0.0), bar],
            bar * 0.5,
            t.text,
        );
    for [from, to] in track.feather_ramps_px(v) {
        if to > from {
            s = s.rounded_rect(
                [from, mid - bar * 0.5, to - from, bar],
                bar * 0.5,
                t.text.alpha(FEATHER_RAMP_OPACITY),
            );
        }
    }
    for at in [lo, hi] {
        s = s
            .fill(
                disc([at, mid], RANGE_HANDLE_R + 1.5),
                Color::BLACK.alpha(0.45),
            )
            .fill(disc([at, mid], RANGE_HANDLE_R), Color::WHITE);
    }
    s
}

pub(crate) fn color_height(width: f32) -> f32 {
    48.0 + 8.0 + color_picker_height(width)
}

fn color_picker_height(width: f32) -> f32 {
    (width * 0.55).clamp(120.0, 180.0)
}

pub(crate) fn color(ctl: &Ctl, p: Param<[f32; 3]>, pick: Option<El>) -> El {
    let (k, id, width) = (ctl.k, ctl.id, ctl.width);
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let t = tok::theme(true);
    let linear = Color {
        r: value[0],
        g: value[1],
        b: value[2],
        a: 1.0,
    };
    let hsv = Hsv::from_color(linear);
    let change_path = path.clone();
    let picker = ColorPicker::new(hsv)
        .size(width, color_picker_height(width))
        .on_change(move |s: &mut State, next: Hsv, _tx| {
            let c = next.to_color();
            set_param_value(
                s,
                id,
                &change_path,
                ParamValue::Color([c.r, c.g, c.b]),
                Progress::GestureStep,
            );
        })
        .build(k);
    let reset_path = path.clone();
    col()
        .w_full()
        .gap(8.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .center_y()
                .child(
                    el().size(26.0, 26.0)
                        .radius(6.0)
                        .fill(linear)
                        .border(1.0, t.card_border),
                )
                .child(
                    text(hsv.hex())
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .grow(1.0),
                )
                .child(
                    text(label.to_string())
                        .font(type_::SECTION)
                        .color(t.text_secondary),
                )
                .children(pick)
                .child(
                    el().min_w(64.0)
                        .h(48.0)
                        .px(16.0)
                        .radius(12.0)
                        .center()
                        .fill(t.control_off)
                        .border(1.0, t.card_border)
                        .hover(t.hover)
                        .press(t.press)
                        .press_scale(0.96)
                        .into_button(
                            keys::reset(&param_key(id, path)),
                            format!("Reset {label}"),
                            ButtonFeel::Plain,
                        )
                        .el()
                        .child(text("Reset").font(type_::LABEL).color(t.text))
                        .on_press(move |s: &mut State| {
                            set_param_value(
                                s,
                                id,
                                &reset_path,
                                ParamValue::Color(default),
                                Progress::Completed,
                            )
                        }),
                ),
        )
        .child(picker)
}

const MATRIX_RANGE: (f32, f32) = (-2.0, 2.0);

fn matrix_format() -> ValueFormat {
    ValueFormat::of(ParamUnit::Plain, MATRIX_RANGE, 0.0)
}

const MATRIX_CELL_H: f32 = 48.0;
const MATRIX_GAP: f32 = 6.0;
const MATRIX_ROW_LABEL_W: f32 = 14.0;
pub(crate) const MATRIX_H: f32 = CONTROL_LABEL_H + (MATRIX_GAP + MATRIX_CELL_H) * 3.0;

pub(crate) fn matrix3(ctl: &Ctl, p: Param<Mat3>) -> El {
    let (id, width) = (ctl.id, ctl.width);
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let gap = MATRIX_GAP;
    let cell_w = ((width - MATRIX_ROW_LABEL_W - gap * 3.0) / 3.0).max(40.0);
    let mut grid = col().gap(gap);
    for row_i in 0..3 {
        let mut r = row().gap(gap).center_y().child(
            text(["R", "G", "B"][row_i])
                .font(type_::LABEL)
                .color(t.text_secondary)
                .w(MATRIX_ROW_LABEL_W),
        );
        for col_i in 0..3 {
            let v = value.0[row_i][col_i] as f32;
            let def_v = default.0[row_i][col_i];
            let modified = (value.0[row_i][col_i] - def_v).abs() > 1e-4;
            let comp = row_i * 3 + col_i;
            let cell_path = path.clone();
            let cell_key = format!("{}-{comp}", param_key(id, path));
            let name = format!(
                "{} from {}",
                ["Red", "Green", "Blue"][row_i],
                ["red", "green", "blue"][col_i]
            );
            let cell = el()
                .key(cell_key.clone())
                .size(cell_w, MATRIX_CELL_H)
                .radius(10.0)
                .center()
                .fill(t.bg)
                .border(1.0, t.card_border)
                .hover(t.hover)
                .press(t.press)
                .role("slider")
                .label(name.clone())
                .child(
                    text(matrix_format().always_signed().label(v as f32))
                        .font(type_::LABEL)
                        .color(if modified { accent } else { t.text })
                        .a11y_hidden(),
                )
                .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                    let Some(ParamValue::Matrix3(mut m)) =
                        current_value(s, id, &cell_path).cloned()
                    else {
                        return;
                    };
                    let now = tx.clock().max(s.clock);
                    match d.phase {
                        Phase::Down => {
                            axis_down(s, &cell_key);
                            s.drag_moved.remove(&cell_key);
                            let is_double =
                                d.clicks >= 2 || s.matrix_taps.is_a_double_tap(&cell_key, now);
                            if is_double {
                                s.matrix_taps.forget();
                                m.0[row_i][col_i] = def_v;
                                set_param_value(
                                    s,
                                    id,
                                    &cell_path,
                                    ParamValue::Matrix3(m),
                                    Progress::Completed,
                                );
                                d.data = f32::NAN;
                                return;
                            }
                            s.matrix_taps.forget();
                            d.data = m.0[row_i][col_i] as f32;
                        }
                        Phase::Move => {
                            let dx = match axis_move(s, &cell_key, d, tx) {
                                AxisMove::SetsTheValue { .. } if d.data.is_nan() => return,
                                AxisMove::SetsTheValue { dx } => dx,
                                AxisMove::TurnsIntoAPan => return take_back_a_drag(s, &cell_key),
                                AxisMove::LeavesTheValue => return,
                            };
                            note_the_drag_moved(s, &cell_key);
                            s.matrix_taps.forget();
                            let next =
                                matrix_format().as_a_drag_sets_it(d.data + dx * 0.01, MATRIX_RANGE);
                            m.0[row_i][col_i] = next as f64;
                            tx.instant();
                            set_param_value(
                                s,
                                id,
                                &cell_path,
                                ParamValue::Matrix3(m),
                                Progress::GestureStep,
                            );
                        }
                        Phase::Up => {
                            let travel = axis_up(s, &cell_key, d, tx);
                            if d.data.is_nan() {
                                return;
                            }
                            let cur = m.0[row_i][col_i] as f32;
                            let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                                s.matrix_taps.forget();
                                return take_back_a_drag(s, &cell_key);
                            };
                            let dragged = s.drag_moved.remove(&cell_key) || d.dx.abs() >= DRAG_SLOP;
                            let moved = (cur - d.data).abs() > 1e-6;
                            if !dragged && !moved {
                                let cell = Field::param(cell_path.clone()).comp(comp);
                                let field = ValueField {
                                    id,
                                    path: cell,
                                    label: name.clone(),
                                    range: MATRIX_RANGE,
                                    format: matrix_format(),
                                    whole: false,
                                };
                                s.matrix_taps.tapped(&cell_key, now, field);
                                tx.wake_after(std::time::Duration::from_secs_f64(
                                    DOUBLE_TAP_WINDOW_SECS + 0.02,
                                ));
                                return;
                            }
                            s.matrix_taps.forget();
                            let next =
                                matrix_format().as_a_drag_sets_it(d.data + dx * 0.01, MATRIX_RANGE);
                            m.0[row_i][col_i] = next as f64;
                            set_param_value(
                                s,
                                id,
                                &cell_path,
                                ParamValue::Matrix3(m),
                                Progress::Completed,
                            );
                        }
                    }
                });
            r = r.child(ctl.fit.shares_the_panel_with_its_scroll(cell));
        }
        grid = grid.child(r);
    }
    col()
        .w_full()
        .gap(gap)
        .child(control_head(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary),
            text("drag · tap to type · double-tap resets")
                .font(type_::LABEL)
                .color(t.text_secondary),
        ))
        .child(grid)
}

pub(crate) fn aspect_box_dims(ar: Option<f32>, landscape_free: bool, max_side: f32) -> (f32, f32) {
    match ar {
        Some(r) if r.is_finite() && r > 0.0 => {
            let r = r.clamp(0.3, 3.33);
            if r >= 1.0 {
                (max_side, (max_side / r).max(6.0))
            } else {
                ((max_side * r).max(6.0), max_side)
            }
        }
        _ => {
            if landscape_free {
                (max_side * 0.9, max_side * 0.68)
            } else {
                (max_side * 0.68, max_side * 0.9)
            }
        }
    }
}

fn aspect_box_shape(
    [cw, ch]: [f32; 2],
    ar: Option<f32>,
    landscape_free: bool,
    color: Color,
) -> Shape {
    let (bw, bh) = aspect_box_dims(ar, landscape_free, 20.0);
    let x0 = (cw - bw) * 0.5;
    let y0 = (ch - bh) * 0.5;
    let x1 = x0 + bw;
    let y1 = y0 + bh;
    let mut s = Shape::new();
    if ar.is_some() {
        let pts = vec![[x0, y0], [x1, y0], [x1, y1], [x0, y1], [x0, y0]];
        s = s.stroke(pts, 1.6, color);
    } else {
        let dash_edge = |mut shape: Shape, a: [f32; 2], b: [f32; 2]| -> Shape {
            for i in 0..3 {
                let t0 = i as f32 / 3.0;
                let t1 = t0 + 0.22;
                let p0 = [a[0] + (b[0] - a[0]) * t0, a[1] + (b[1] - a[1]) * t0];
                let p1 = [a[0] + (b[0] - a[0]) * t1, a[1] + (b[1] - a[1]) * t1];
                shape = shape.stroke(vec![p0, p1], 1.6, color);
            }
            shape
        };
        s = dash_edge(s, [x0, y0], [x1, y0]);
        s = dash_edge(s, [x1, y0], [x1, y1]);
        s = dash_edge(s, [x1, y1], [x0, y1]);
        s = dash_edge(s, [x0, y1], [x0, y0]);
    }
    s
}

fn perspective_box_shape([cw, ch]: [f32; 2], color: Color) -> Shape {
    const WIDTH: f32 = 20.0;
    const HEIGHT: f32 = 14.0;
    const TOP_INSET: f32 = 4.5;
    const CORNER_R: f32 = 2.2;
    let (x0, y0) = ((cw - WIDTH) * 0.5, (ch - HEIGHT) * 0.5);
    let corners = [
        [x0 + TOP_INSET, y0],
        [x0 + WIDTH - TOP_INSET, y0],
        [x0 + WIDTH, y0 + HEIGHT],
        [x0, y0 + HEIGHT],
    ];
    let closed = true;
    let outline = Shape::new().stroke_with(corners, closed, 1.6, LineCap::Round, color);
    corners
        .into_iter()
        .fold(outline, |shape, at| shape.fill(disc(at, CORNER_R), color))
}

const ASPECTS_PER_ROW: usize = 3;

pub(crate) struct KnownOptions<'a> {
    pub(crate) path: &'a ParamPath,
    pub(crate) options: &'a [EnumOption],
    pub(crate) chosen: &'a OptionKey,
}

pub(crate) fn aspect_picker(
    state: &State,
    id: InstanceId,
    aspects: &KnownOptions,
    orientations: &KnownOptions,
    perspective: Option<&OptionKey>,
) -> El {
    let (aspect_path, orient_path) = (aspects.path, orientations.path);
    let t = tok::theme(true);
    let accent = tok::accent(0, true);

    let framings_of_the_tool = || {
        let inst = state.find_instance(id)?;
        let def = state.cropping_tool(id)?;
        let ctx = state.tool_ctx_cached(inst)?;
        state.hook_value(
            def,
            def.callbacks.framings(Caller::Gesture, inst.params(), &ctx),
        )
    };
    let framings = framings_of_the_tool().unwrap_or_default();
    let framing = |key: &OptionKey| framings.get(key.as_str()).copied();

    let orient_buttons = orientations
        .options
        .iter()
        .enumerate()
        .map(|(n, o)| {
            let selected = *orientations.chosen == o.key;
            let p = orient_path.clone();
            let key = format!("{}-{n}", param_key(id, orient_path));
            let option = ParamValue::Enum(o.key.clone());
            crate::segment_button(key, &o.label, selected)
                .role("radio")
                .checked(selected)
                .label(format!("Orientation {}", o.label))
                .on_press(move |s: &mut State| {
                    set_param_value(s, id, &p, option.clone(), Progress::Completed)
                })
        })
        .collect();
    let orient_bar = crate::segmented_control(orient_buttons)
        .key(keys::group(&param_key(id, orient_path)))
        .role("radiogroup")
        .label("Orientation");

    let mut grid = col()
        .key(keys::grid(&param_key(id, aspect_path)))
        .w_full()
        .gap(6.0)
        .role("radiogroup")
        .label("Aspect");

    let mut perspective_first: Vec<_> = aspects.options.iter().enumerate().collect();
    perspective_first.sort_by_key(|(_, opt)| Some(&opt.key) != perspective);
    for shown_together in perspective_first.chunks(ASPECTS_PER_ROW) {
        let mut r = row().w_full().gap(6.0);
        for &(idx, opt) in shown_together {
            let is_perspective = Some(&opt.key) == perspective;
            let selected = *aspects.chosen == opt.key;
            let shown = framing(&opt.key);
            let ar = shown.and_then(|f| f.width_over_height);
            let landscape_free = shown.is_none_or(|f| f.landscape);
            let stroke = if selected {
                Color::WHITE
            } else {
                t.text_secondary
            };
            let icon = canvas_with(move |size, _| match is_perspective {
                true => perspective_box_shape(size, stroke),
                false => aspect_box_shape(size, ar, landscape_free, stroke),
            })
            .size(24.0, 24.0)
            .a11y_hidden();

            let label_el = text(opt.label.clone())
                .font(if selected {
                    TextStyle::new(11.0, 600.0)
                } else {
                    TextStyle::new(11.0, 500.0)
                })
                .color(if selected {
                    Color::WHITE
                } else {
                    t.text_secondary
                })
                .nowrap()
                .a11y_hidden();

            let p = aspect_path.clone();
            let key = format!("{}-{idx}", param_key(id, aspect_path));
            let cell = col()
                .key(key)
                .grow(1.0)
                .min_w(0.0)
                .h(56.0)
                .py(6.0)
                .px(4.0)
                .gap(3.0)
                .center()
                .radius(10.0)
                .fill(if selected { accent.alpha(0.22) } else { t.bg })
                .border(
                    if selected { 1.5 } else { 1.0 },
                    if selected { accent } else { t.card_border },
                )
                .hover(if selected {
                    Color::TRANSPARENT
                } else {
                    t.hover
                })
                .press(t.press)
                .press_scale(0.97)
                .role("radio")
                .checked(selected)
                .label(format!("Aspect {}", opt.label))
                .child(icon)
                .child(label_el)
                .on_press({
                    let option = ParamValue::Enum(opt.key.clone());
                    move |s: &mut State| {
                        set_param_value(s, id, &p, option.clone(), Progress::Completed)
                    }
                });
            r = r.child(cell);
        }
        grid = grid.child(r);
    }

    col()
        .w_full()
        .gap(4.0)
        .child(
            text("Aspect")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .h(crate::SECTION_H),
        )
        .child(orient_bar)
        .child(grid)
}

fn group_key(parent: Option<&ParamPath>) -> String {
    parent.map(ToString::to_string).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_vivid_hue_table_matches_the_gamut_search_it_was_built_from() {
        for tenth in 0..3600 {
            let h = tenth as f32 / 10.0;
            let (looked_up, searched) = (oklch_vivid(h), oklch_vivid_searched(h));
            for (a, b) in [
                (looked_up.r, searched.r),
                (looked_up.g, searched.g),
                (looked_up.b, searched.b),
            ] {
                assert!((a - b).abs() < 0.01, "hue {h}: {a} vs {b}");
            }
        }
    }

    #[test]
    fn the_wheel_readout_shows_whole_degrees_and_a_whole_percent() {
        let value = WheelVal {
            hue: 212.4,
            sat: 0.256,
            ..WheelVal::default()
        };
        assert_eq!(wheel_readout(&value), "212° · 26%");
    }

    #[test]
    fn a_sideways_start_can_still_turn_into_a_pan_for_longer_than_a_pan_takes_to_show() {
        const { assert!(SIDEWAYS_IS_CERTAIN_PT > PAN_IS_CERTAIN_PT) };
    }

    #[test]
    fn range_handle_drag_survives_the_f32_drag_data_round_trip_at_both_ends() {
        for start in [0.0, 0.25, 1.0] {
            for handle in [RangeHandleDrag::Lo { start }, RangeHandleDrag::Hi { start }] {
                assert_eq!(
                    RangeHandleDrag::from_drag_data(handle.to_drag_data()),
                    Some(handle)
                );
            }
        }
        assert_eq!(
            RangeHandleDrag::from_drag_data(f32::NAN),
            None,
            "NaN marks a touch on a neighbouring label line"
        );
    }
}

pub(crate) mod keys {
    use prism_core::edit::InstanceId;

    pub(crate) const VALUE_SUFFIX: &str = "-value";
    pub(crate) const GRAPH_SUFFIX: &str = "-graph";

    pub(crate) fn value(key: &str) -> String {
        format!("{key}{VALUE_SUFFIX}")
    }

    pub(crate) fn graph(key: &str) -> String {
        format!("{key}{GRAPH_SUFFIX}")
    }

    pub(crate) fn disc(key: &str) -> String {
        format!("{key}-disc")
    }

    pub(crate) fn bar(key: &str) -> String {
        format!("{key}-bar")
    }

    pub(crate) fn reset(key: &str) -> String {
        format!("{key}-reset")
    }

    pub(crate) fn grid(key: &str) -> String {
        format!("{key}-grid")
    }

    pub(crate) fn group(key: &str) -> String {
        format!("{key}-group")
    }

    pub(crate) fn hue_strip(key: &str) -> String {
        format!("{key}-hue-strip")
    }

    pub(crate) fn knob(key: &str) -> String {
        format!("{key}-knob")
    }

    pub(crate) fn label(key: &str) -> String {
        format!("{key}-label")
    }

    pub(crate) fn track(key: &str) -> String {
        format!("{key}-track")
    }

    pub(crate) fn on_canvas(id: InstanceId) -> String {
        format!("on-canvas-{}", id.number())
    }

    pub(crate) fn on_canvas_lines(id: InstanceId) -> String {
        format!("on-canvas-lines-{}", id.number())
    }
}
