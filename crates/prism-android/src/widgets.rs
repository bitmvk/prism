//! Schema controls that look like the inputs photo editors use, instead of one slider per
//! number: a hue/saturation wheel, a tone-curve editor, a two-handle range bar, an HSV colour
//! picker and matrix cells. Position parameters (Point/Rect) are dragged on the preview image
//! instead, built here as an overlay.
//!
//! These widgets are stateless: every handler reads the current value from the edit record and
//! writes it back through [`crate::set_param`] / [`crate::set_param_value`], so the view stays a
//! pure function of `State`. Double-tapping any control writes the tool schema's default back.
//! Tapping a slider's value label, or a matrix cell, opens the value dialog
//! ([`crate::value_entry`]) to type the number instead.

use crate::value_entry::{self, Units, ValueField};
use crate::{
    CanvasDrag, DOUBLE_TAP_WINDOW_SECS, Quality, Seg, State, current_bool,
    current_scalar, current_value, param_key, set_param, set_param_value, slider_text,
};
use prism_core::edit::{Instance, InstanceId};
use prism_core::geom::{Mat3, Pt, Rect, Size};
use prism_core::params::{Curve, ParamKind, ParamSpec, ParamValue, RangeVal, Unit, WheelVal};
use prism_core::tool::{Ctx, DragFn, HandleShape, ToolDef};
use prism_core::{Params, WorkingSpace};
use rune::{
    Color, Curve as MotionCurve, Direction, Drag, Easing, El, LineCap, Phase, Pixels, Shadow,
    Live, Shape, Spring, TextStyle, canvas_with, col, el, row, text, tok, tok::type_,
};
use rune_kit::{ColorPicker, Hsv, Kit};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};

pub(crate) const HANDLE_R: f32 = 9.0;
pub(crate) const HIT_R: f32 = 24.0;
/// Room between the disc rim and the puck's outer edge at full saturation.
const WHEEL_RING: f32 = 13.0;
/// Minimum pointer travel (points) before a drag starts changing a value, so a slightly
/// wobbly tap or the first tap of a double-tap never writes an intermediate value.
pub(crate) const DRAG_SLOP: f32 = 2.0;

/// How far a finger on a horizontal control ([`axis_move`]) travels along one axis before the
/// control decides between changing its value and scrolling the panel. It is past Rune's 8 pt
/// touch slop on purpose: Rune hands over only fingers whose first 8 points went mostly
/// sideways, so deciding there would always pick the value, even for a thumb swiping up.
const AXIS_DECIDE: f32 = 12.0;

/// What a drag on a horizontal control (a slider, range bar or matrix cell) is: not decided
/// yet, changing the value (by all the sideways travel since the press, so once it latches the
/// value sits under the finger with no lag), or scrolling the bottom panel (from its scroll
/// offset `from` and the vertical travel `dy0` at the decision). A decision holds until the
/// finger lifts.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum AxisLock {
    Undecided,
    Value,
    Pan { from: f32, dy0: f32 },
}

/// Starts a drag on the horizontal control `key` ([`axis_move`]). Each control keeps its own
/// lock, so a second finger on another control leaves this one's alone. A fling of the panel
/// still running stops, as a finger on a scrolling list stops it.
pub(crate) fn axis_down(s: &mut State, key: &str) {
    s.axis_lock.insert(key.to_string(), AxisLock::Undecided);
    s.panel_fling.stop();
}

/// Decides what a move of a drag on the horizontal control `key` does, and returns the
/// sideways travel to apply to the value: `Some` once the drag changes the value (all the
/// travel since the press, so the value tracks the finger), `None` while undecided or
/// scrolling.
///
/// Rune hands such a control (`touch_drag_axis(true)`) every finger whose first 8 points went
/// mostly sideways, which a thumb swiping up often does; its later sideways drift would then
/// change the value. So the control only changes its value once the finger has gone
/// [`AXIS_DECIDE`] points mostly sideways; a finger that goes that far mostly up or down
/// scrolls the panel instead ([`PanelFling`] carries it on after the lift). Either decision
/// holds for the rest of the drag.
pub(crate) fn axis_move(s: &mut State, key: &str, d: &Drag, tx: &mut rune::Tx) -> Option<f32> {
    let lock = s.axis_lock.get(key).copied().unwrap_or(AxisLock::Undecided);
    let lock = match lock {
        AxisLock::Undecided if d.dy.abs() > d.dx.abs() && d.dy.abs() >= AXIS_DECIDE => {
            s.panel_fling.stop();
            AxisLock::Pan {
                from: s.panel_scroll.get().offset,
                dy0: d.dy,
            }
        }
        AxisLock::Undecided if d.dx.abs() >= d.dy.abs() && d.dx.abs() >= AXIS_DECIDE => {
            AxisLock::Value
        }
        l => l,
    };
    s.axis_lock.insert(key.to_string(), lock);
    match lock {
        AxisLock::Value => return Some(d.dx),
        AxisLock::Pan { from, dy0 } => {
            let max = s.panel_scroll.get().max;
            let to = (from - (d.dy - dy0)).clamp(0.0, max);
            tx.scroll_to_y("panel", to);
            s.panel_fling.track(tx.clock(), to);
        }
        AxisLock::Undecided => {}
    }
    // Nothing the view reads changes until the drag changes the value.
    tx.live_only();
    None
}

/// Ends a drag on the horizontal control `key`, and returns the sideways travel the release
/// applies to the value, as [`axis_move`] does: `None` when the drag scrolled the panel (which
/// flings on at the finger's speed, [`PanelFling`]) or, still undecided, went more up or down
/// than sideways (past [`DRAG_SLOP`]). A short drag that never decided applies all its travel;
/// a tap's wobble keeps it a tap.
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

/// How far back from the lift a fling measures the finger's speed, in seconds.
const FLING_WINDOW: f64 = 0.1;
/// A fling's speed decays by `e` every this many seconds.
const FLING_DECAY: f64 = 0.325;
/// Below this speed (points per second) a fling stops, and a release this slow doesn't start
/// one.
const FLING_MIN_SPEED: f32 = 40.0;

/// The bottom panel's scroll carried on after a finger that scrolled it through a horizontal
/// control lifts ([`axis_up`]): it starts at the finger's speed over the last
/// [`FLING_WINDOW`] and slows exponentially, a step per frame ([`PanelFling::step`], from
/// `poll`), until it stops or reaches an end. Rune scrolls the panel itself under a finger
/// that lands off the controls, with its own fling.
#[derive(Clone, Debug, Default)]
pub(crate) struct PanelFling {
    /// The scroll offsets the drag reached and when, newest last, back to [`FLING_WINDOW`].
    samples: Vec<(f64, f32)>,
    /// The running fling: offset, speed (points per second, positive scrolls down), the
    /// clock it was last stepped at, and the panel's scroll range.
    run: Option<(f32, f32, f64, f32)>,
    /// The panel it scrolls: once another shows, or none, the fling stops.
    of: Option<crate::PanelView>,
}

impl PanelFling {
    /// Records the drag's scroll offset `at` clock `t`.
    pub(crate) fn track(&mut self, t: f64, at: f32) {
        self.samples.push((t, at));
        // Keep one sample older than the window, so the speed spans all of it.
        while self.samples.len() > 2 && self.samples[1].0 < t - FLING_WINDOW {
            self.samples.remove(0);
        }
    }

    /// The finger lifted at clock `t` with panel `of` at `at` (of `0..=max`): starts a fling
    /// at its speed over the last [`FLING_WINDOW`], if it was moving.
    pub(crate) fn release(&mut self, t: f64, at: f32, max: f32, of: crate::PanelView) {
        self.track(t, at);
        let samples = std::mem::take(&mut self.samples);
        self.run = None;
        self.of = Some(of);
        let Some(&(t0, p0)) = samples.iter().find(|(st, _)| *st >= t - FLING_WINDOW - 1e-9)
        else {
            return;
        };
        let dt = (t - t0) as f32;
        if dt <= 1e-4 {
            return;
        }
        let v = (at - p0) / dt;
        if v.abs() >= FLING_MIN_SPEED {
            self.run = Some((at, v, t, max));
        }
    }

    pub(crate) fn running(&self) -> bool {
        self.run.is_some()
    }

    /// Stops a running fling and forgets the drag's samples.
    pub(crate) fn stop(&mut self) {
        self.run = None;
        self.samples.clear();
    }

    /// Advances a running fling to clock `t`, with panel `now` showing: the offset to scroll
    /// the panel to, or `None` when no fling runs. The fling ends at an end of the range, once
    /// slow, or once its panel has changed or closed, whatever changed it.
    pub(crate) fn step(&mut self, t: f64, now: crate::PanelView) -> Option<f32> {
        let (at, v, t0, max) = self.run?;
        if self.of != Some(now) {
            self.stop();
            return None;
        }
        let dt = (t - t0).max(0.0);
        // Exact for speed `v·e^(−t/τ)`: the distance it covers over `dt`.
        let k = (-dt / FLING_DECAY).exp();
        let next = (at + v * (FLING_DECAY * (1.0 - k)) as f32).clamp(0.0, max);
        let v = v * k as f32;
        let ended = v.abs() < FLING_MIN_SPEED || next <= 0.0 || next >= max;
        self.run = (!ended).then_some((next, v, t, max));
        Some(next)
    }
}

/// A compact slider row in points: the name and value on a [`CONTROL_LABEL_H`] line, then a
/// [`SLIDER_TRACK_H`] track zone with a [`SLIDER_KNOB_D`] thumb. The control itself is
/// [`SLIDER_HIT_H`] tall and reaches [`SLIDER_HIT_OVERHANG`] past the track zone on both sides
/// (through negative margins), so the thumb keeps a 48 dp touch area. A row packed into a short
/// panel has a shorter zone (down to [`SLIDER_TRACK_MIN`]) and reaches `(48 − track) / 2` past
/// it, at most 16: still inside its own label line above, and below over the next row (which
/// paints above it, so wins) or, under the last row, over the room the panel keeps for it.
///
/// The overhang lies over this row's label line and the next row's. Who gets a touch there:
/// 1. a value label ([`VALUE_HIT_H`] tall) always wins: its line paints above its own slider,
///    and the next row paints above this one;
/// 2. otherwise the slider gets it, but acts only when it lands on the thumb. Off the thumb,
///    only the track zone steps or drags ([`in_track_zone`]).
pub(crate) const CONTROL_LABEL_H: f32 = 20.0;
pub(crate) const SLIDER_TRACK_H: f32 = 32.0;
pub(crate) const SLIDER_ROW_H: f32 = CONTROL_LABEL_H + SLIDER_TRACK_H;
pub(crate) const SLIDER_HIT_H: f32 = 48.0;
const SLIDER_HIT_OVERHANG: f32 = (SLIDER_HIT_H - SLIDER_TRACK_H) * 0.5;
/// A [`switch_row`]'s height without a description.
pub(crate) const SWITCH_ROW_H: f32 = 48.0;
/// The shortest track zone of a [`slider`] packed into a short panel (its hit area stays
/// [`SLIDER_HIT_H`]).
pub(crate) const SLIDER_TRACK_MIN: f32 = 16.0;
pub(crate) const SLIDER_KNOB_D: f32 = 20.0;
pub(crate) const SLIDER_THUMB_HIT_R: f32 = 24.0;
const SLIDER_BAR_H: f32 = 4.5;
const GRADIENT_BAR_H: f32 = 6.0;
/// A value label's tap height: its line plus 2 dp on each side, half of the empty space
/// between the text and the nearest thumbs, so neither covers the other's visible part.
pub(crate) const VALUE_HIT_H: f32 = 24.0;

/// Range bar geometry: the slider's zones, handles and thickness.
const RANGE_HANDLE_R: f32 = SLIDER_KNOB_D * 0.5;
pub(crate) const RANGE_HANDLE_HIT_R: f32 = 24.0;

/// Wheel puck hit radius (48 dp hit circle around the ~24 dp visual puck).
pub(crate) const PUCK_HIT_R: f32 = 24.0;

/// 6-dot vertical grip icon for draggable stack rows.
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

/// Snaps `target` to `step` (if positive and finite) and clamps to `[lo, hi]`.
fn snap_slider(target: f32, lo: f32, hi: f32, step: f32) -> f32 {
    let clamped = target.clamp(lo, hi);
    if step > 0.0 && step.is_finite() {
        let n = ((clamped - lo) / step).round();
        (lo + n * step).clamp(lo, hi)
    } else {
        clamped
    }
}

/// True when a pointer X position (local points) lands inside the slider thumb's hit radius.
pub(crate) fn is_on_slider_thumb(x: f32, thumb_x: f32) -> bool {
    (x - thumb_x).abs() <= SLIDER_THUMB_HIT_R
}

/// True when a touch at `y` in a [`SLIDER_HIT_H`] control is in its track zone rather than in
/// the overhang over a neighbouring label line.
pub(crate) fn in_track_zone(y: f32, track_h: f32) -> bool {
    (y - SLIDER_HIT_H * 0.5).abs() <= track_h * 0.5
}

/// The value a single tap on a slider produces: one step up when the tap is right of the
/// thumb, one step down when left of it, `None` when it lands inside the thumb's hit area.
/// `thumb_x` is the thumb's centre in the control's local points.
pub(crate) fn slider_tap_value(
    value: f32,
    x: f32,
    thumb_x: f32,
    range: (f32, f32),
    step: f32,
) -> Option<f32> {
    if is_on_slider_thumb(x, thumb_x) {
        return None;
    }
    let (lo, hi) = range;
    let span = (hi - lo).max(1e-6);
    let step = if step > 0.0 && step.is_finite() {
        step
    } else {
        span * 0.01
    };
    let dir = if x < thumb_x { -1.0 } else { 1.0 };
    Some((value + dir * step).clamp(lo, hi))
}

// ── shared scalar slider ────────────────────────────────────────────

/// Optional custom track appearance for a slider.
pub(crate) enum SliderTrack {
    /// Standard dark track with an accent fill bar from the default (or left edge) to the thumb.
    Standard,
    /// Full-width gradient pixels (e.g. HSL Hue / Saturation / Luminance tracks).
    Gradient(Pixels),
}

/// A labelled phone-friendly Lightroom-style relative scalar slider:
/// - A [`SLIDER_ROW_H`] row whose 20 dp thumb has a 48 dp invisible hit area (the sizes and
///   the overlap rule are at [`CONTROL_LABEL_H`]), 4.5 dp track. A shorter `track_h` (down to
///   [`SLIDER_TRACK_MIN`]) packs the row into a short panel; the hit area stays [`SLIDER_HIT_H`].
/// - A single tap left of the thumb steps the value down, right of it steps it up; a tap
///   inside the thumb hit area does nothing. The step is `step` when the schema declares one,
///   else 1 % of the range (Int sliders pass step 1).
/// - Dragging anywhere on the track moves the value relatively by the drag delta.
/// - Double-tapping restores `default` ONLY when the double-tap lands on the thumb (within
///   [`SLIDER_THUMB_HIT_R`]); double-tapping elsewhere on the track produces two step-taps.
/// - `step` of zero means continuous dragging.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: f32,
    default: f32,
    range: (f32, f32),
    step: f32,
    unit: Unit,
    width: f32,
    track_h: f32,
) -> El {
    slider_picking(
        id, path, label, value, default, range, step, unit, width, None, track_h,
    )
}

/// A [`slider`] with `pick` (an eyedropper button) beside its value.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_picking(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: f32,
    default: f32,
    range: (f32, f32),
    step: f32,
    unit: Unit,
    width: f32,
    pick: Option<El>,
    track_h: f32,
) -> El {
    slider_with_track(
        id,
        path,
        label,
        value,
        default,
        range,
        step,
        slider_text(value, unit, range, step),
        Units::of_slider(unit, range, step),
        width,
        SliderTrack::Standard,
        pick,
        track_h,
    )
}

/// A 0..1 slider whose label shows a whole percent (a wheel's Saturation).
pub(crate) fn percent_slider(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: f32,
    default: f32,
    width: f32,
    track_h: f32,
) -> El {
    slider_with_track(
        id,
        path,
        label,
        value,
        default,
        (0.0, 1.0),
        0.0,
        format!("{:.0}%", value * 100.0),
        Units::PERCENT_OF_ONE,
        width,
        SliderTrack::Standard,
        None,
        track_h,
    )
}

/// The [`slider`] every variant builds: its value shown as `value_text`, typed in `units`, on
/// a `track_style` track zone `track_h` tall (clamped to [`SLIDER_TRACK_MIN`]..[`SLIDER_TRACK_H`]).
/// The control keeps its [`SLIDER_HIT_H`] hit area, reaching further past a shorter zone.
#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_with_track(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: f32,
    default: f32,
    range: (f32, f32),
    step: f32,
    value_text: String,
    units: Units,
    width: f32,
    track_style: SliderTrack,
    pick: Option<El>,
    track_h: f32,
) -> El {
    let track_h = track_h.clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
    let overhang = (SLIDER_HIT_H - track_h) * 0.5;
    let (lo, hi) = if range.1 > range.0 {
        range
    } else {
        (range.0, range.0 + 1.0)
    };
    let span = hi - lo;
    let clamped = value.clamp(lo, hi);
    let default_clamped = default.clamp(lo, hi);
    let frac = ((clamped - lo) / span).clamp(0.0, 1.0);
    let default_frac = ((default_clamped - lo) / span).clamp(0.0, 1.0);
    let w = if width.is_finite() {
        width.max(SLIDER_KNOB_D)
    } else {
        200.0
    };
    let travel = (w - SLIDER_KNOB_D).max(0.0);
    let knob_x = frac * travel;
    let knob_cx = knob_x + SLIDER_KNOB_D * 0.5;
    let def_cx = default_frac * travel + SLIDER_KNOB_D * 0.5;
    let bipolar = default_clamped > lo + span * 1e-4 && default_clamped < hi - span * 1e-4;
    let modified = (clamped - default_clamped).abs() > span * 1e-4;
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
    let drag_path = path.to_vec();
    let step_path = path.to_vec();
    let limit_path = path.to_vec();
    let set_path = path.to_vec();
    let kbd_step = if step > 0.0 && step.is_finite() {
        step
    } else {
        span / 20.0
    };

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
        .mb(-overhang)
        .touch_drag_axis(true);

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
                let f = ((val - lo) / span).clamp(0.0, 1.0);
                f * tr + SLIDER_KNOB_D * 0.5
            };
            match d.phase {
                Phase::Down => {
                    s.drag_moved.remove(&key);
                    let cur = live_val(s);
                    let thumb_x = thumb_x_for(cur, d.w);
                    let on_thumb = is_on_slider_thumb(d.x, thumb_x);
                    if d.clicks >= 2 && on_thumb && s.slider_thumb_tap.contains(&key) {
                        // Double-tap resets ONLY when both taps landed on the thumb. A
                        // first tap just off it may step and move the thumb under the
                        // pointer; that second tap must step again, not reset.
                        set_param(s, id, &drag_path, default, Quality::Final);
                        s.slider_thumb_tap.remove(&key);
                        d.data = f32::NAN;
                        return;
                    }
                    if !on_thumb && !in_track_zone(d.y, track_h) {
                        // Over a neighbouring label line: not this track's touch.
                        s.slider_thumb_tap.remove(&key);
                        d.data = f32::NAN;
                        return;
                    }
                    if on_thumb {
                        s.slider_thumb_tap.insert(key.clone());
                    } else {
                        s.slider_thumb_tap.remove(&key);
                    }
                    // Save the starting value; Up decides between a tap and a drag.
                    // A double-tap off the thumb falls through as a second step-tap.
                    d.data = cur;
                    axis_down(s, &key);
                }
                Phase::Move => {
                    if d.data.is_nan() {
                        return;
                    }
                    let Some(dx) = axis_move(s, &key, d, tx) else {
                        return;
                    };
                    // A value drag stays one even if the pointer comes back to where it
                    // started, so the release is not mistaken for a tap.
                    s.drag_moved.insert(key.clone());
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl { -dx } else { dx };
                    let next = snap_slider(d.data + (dx / travel) * span, lo, hi, step);
                    tx.instant();
                    set_param(s, id, &drag_path, next, Quality::Interactive);
                }
                Phase::Up => {
                    if d.data.is_nan() {
                        return;
                    }
                    let start = d.data;
                    let travel = axis_up(s, &key, d, tx);
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    let moved = (live_val(s) - start).abs() > 1e-6;
                    let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                        if moved {
                            set_param(s, id, &drag_path, start, Quality::Final);
                        }
                        return;
                    };
                    if !dragged {
                        // A single tap steps one notch: left of the thumb down, right up.
                        let cur = live_val(s);
                        let thumb_x = thumb_x_for(cur, d.w);
                        if let Some(next) = slider_tap_value(cur, d.x, thumb_x, (lo, hi), step) {
                            set_param(s, id, &drag_path, next, Quality::Final);
                        }
                        return;
                    }
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl { -dx } else { dx };
                    let next = snap_slider(start + (dx / travel) * span, lo, hi, step);
                    set_param(s, id, &drag_path, next, Quality::Final);
                }
            }
        })
        .on_step(move |s: &mut State, delta: i32, _tx| {
            let cur = current_scalar(s, id, &step_path).unwrap_or(clamped);
            let next = snap_slider(cur + delta as f32 * kbd_step, lo, hi, step);
            set_param(s, id, &step_path, next, Quality::Final);
        })
        .on_step_limit(move |s: &mut State, to_max: bool, _tx| {
            let next = if to_max { hi } else { lo };
            set_param(s, id, &limit_path, next, Quality::Final);
        })
        .on_set_value(move |s: &mut State, target: f64, _tx| {
            if target.is_finite() {
                let next = snap_slider(target as f32, lo, hi, step);
                set_param(s, id, &set_path, next, Quality::Final);
            }
        });

    col()
        .w_full()
        .child(
            control_head(
                text(label.to_string()).font(type_::BODY).color(t.text),
                beside_value(
                    value_label(
                        ValueField {
                            id,
                            path: path.to_vec(),
                            label: label.to_string(),
                            range: (lo, hi),
                            units,
                            whole: step >= 1.0 && step.fract() == 0.0,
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

/// A control's value with `pick` (an eyedropper button) after it, for [`control_head`]. The gap
/// keeps the eyedropper's touch area, which reaches past its face, off the value's.
fn beside_value(value: El, pick: Option<El>) -> El {
    match pick {
        Some(pick) => row().gap(14.0).center_y().child(value).child(pick),
        None => value,
    }
}

/// The line above a control: its name flush with the track's left end and its value flush with
/// the right end, on one centre line.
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

/// A slider's value label, which opens the value dialog on tap. Its text ends at the track's
/// right end and shares the name's font size, so both sit on one baseline; its tap area
/// ([`VALUE_HIT_H`]) reaches past the label line through negative margins.
fn value_label(field: ValueField, value_text: &str, color: Color) -> El {
    let t = tok::theme(true);
    row()
        .key(format!("{}-value", param_key(field.id, &field.path)))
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
        .role("button")
        .label(format!("{} {value_text}, enter a value", field.label))
        .child(
            text(value_text.to_string())
                .font(TextStyle::new(type_::BODY.size, type_::LABEL.weight))
                .color(color)
                .nowrap()
                .a11y_hidden(),
        )
        .on_press_tx(move |s: &mut State, tx| {
            let now = tx.clock().max(s.clock);
            value_entry::open(s, field.clone(), now);
        })
}

// ── themed boolean toggle ───────────────────────────────────────────

/// Custom mobile-friendly boolean toggle switch matching Prism's dark theme:
/// ≥ 48 dp interactive hit row, clear accent on/off state, and smooth knob slide animation.
pub(crate) fn toggle(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    checked: bool,
    disabled: bool,
    description: Option<&str>,
) -> El {
    let r = switch_row(param_key(id, path), label, checked, disabled, description);
    if disabled {
        return r;
    }
    let toggle_path = path.to_vec();
    r.on_press(move |s: &mut State| {
        let next = if current_bool(s, id, &toggle_path) {
            0.0
        } else {
            1.0
        };
        set_param(s, id, &toggle_path, next, Quality::Final);
    })
}

/// A switch's track and knob, keyed under `key`: the accent with the knob at the end while
/// `checked`. Not pressable itself; the element holding it is the switch.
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
        .key(format!("{key}-knob"))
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
    el().key(format!("{key}-track"))
        .size(track_w, track_h)
        .radius(track_h * 0.5)
        .fill(if checked { accent } else { t.control_off })
        .border(1.0, if checked { accent } else { t.card_border })
        .motion(Spring::new(0.18, 0.0))
        .child(knob)
        .a11y_hidden()
}

/// The toggle switch row without an action: the caller adds `on_press` when enabled.
pub(crate) fn switch_row(
    key: String,
    label: &str,
    checked: bool,
    disabled: bool,
    description: Option<&str>,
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
        .child(track);
    if let Some(desc) = description {
        r = r.description(desc.to_string());
    }
    if !disabled {
        r = r.hover(t.hover).press(t.press);
    }
    r
}

// ── colour wheel ────────────────────────────────────────────────────

/// Largest wheel disc in points. Sized so a 4-swatch selector, the disc, and the Hue,
/// Saturation and Luminance sliders all fit in [`crate::WHEEL_PANEL_H`].
const WHEEL_MAX: f32 = 156.0;
/// Smallest disc when a wheel group packs into a short panel.
const WHEEL_MIN: f32 = 88.0;
/// A wheel group's selector row.
const WHEEL_TABS_H: f32 = 50.0;
/// Between the disc and the sliders beside it.
const WHEEL_SIDE_GAP: f32 = 12.0;

// The reference wheel is HSV-like: the hue is the angle, the value is near 1 at the primaries
// and dips at the secondaries, and the saturation rises with radius. A 6-harmonic Fourier
// series in the reference hue fits each of the two hue-dependent terms to the 144 measured
// samples (15° steps). Over the rounded hue ramp of `hue_srgb` the result is within mean ΔE
// 0.8, max 3.0 (OKLab×100) / mean 1.1, max 4.1 (CIEDE2000) of them.
// `WHEEL_SAT_COEF` is A(h) in S = A(h)·r^0.88; `WHEEL_VAL_COEF` is B(h) in
// V = 1 − B(h)·min(r/0.57, 1)^0.70.
const WHEEL_SAT_COEF: [f32; 13] = [
    0.945_664, 0.010_727, 0.022_740, -0.005_443, 0.010_252, -0.041_647, -0.000_276, -0.000_340,
    0.005_366, 0.001_681, 0.001_298, -0.035_863, -0.001_573,
];
const WHEEL_VAL_COEF: [f32; 13] = [
    0.046_257, -0.000_179, -0.000_148, 0.000_189, 0.001_218, -0.053_511, 0.000_304, -0.000_110,
    0.000_118, -0.000_932, 0.000_007, 0.016_647, 0.000_636,
];
const WHEEL_SAT_POWER: f32 = 0.88;
const WHEEL_VAL_RADIUS: f32 = 0.57;
const WHEEL_VAL_POWER: f32 = 0.70;
/// Resolution of the per-hue saturation and value lookup tables.
const WHEEL_TABLE_STEPS: usize = 1024;

/// One wheel in a multi-wheel group.
#[derive(Clone)]
pub(crate) struct WheelEntry {
    pub label: String,
    pub value: WheelVal,
    pub default: WheelVal,
    pub path: Vec<Seg>,
}

/// Keeps non-Global wheels in schema order and places any Global wheel last, matching
/// Lightroom's 4-tab colour-grading layout (Shadows / Midtones / Highlights / Global).
pub(crate) fn order_wheels(wheels: &mut [WheelEntry]) {
    let mut non_global = Vec::with_capacity(wheels.len());
    let mut global = Vec::new();
    for w in wheels.iter().cloned() {
        let is_global = w.label.eq_ignore_ascii_case("global")
            || matches!(w.path.last(), Some(Seg::Key(k)) if k.eq_ignore_ascii_case("global"));
        if is_global {
            global.push(w);
        } else {
            non_global.push(w);
        }
    }
    for (slot, item) in wheels.iter_mut().zip(non_global.into_iter().chain(global)) {
        *slot = item;
    }
}

/// A hue/saturation wheel with Hue, Saturation and Luminance sliders under it. Hue is the angle
/// (0° right, growing counter-clockwise) and saturation the distance from the centre, matching
/// the disc drawn by [`wheel_pixels`]. Dragging moves the puck relatively; double-tapping the
/// disc restores the schema default.
///
/// `scale` is the window's device pixels per point: the disc is baked at its physical size so a
/// phone's 2.6× density gets a crisp image instead of a stretched 256 px one.
#[allow(clippy::too_many_arguments)]
pub(crate) fn wheel(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: WheelVal,
    default: WheelVal,
    width: f32,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let size = wheel_size(width);
    let mut hue_path = path.to_vec();
    hue_path.push(Seg::Comp(0));
    let mut sat_path = path.to_vec();
    sat_path.push(Seg::Comp(1));
    let mut lum_path = path.to_vec();
    lum_path.push(Seg::Comp(2));
    col()
        .w_full()
        .child(control_head(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary),
            text(format!("{:.0}° · {:.0}%", value.hue, value.sat * 100.0))
                .font(type_::LABEL)
                .color(t.text_secondary),
        ))
        .child(
            row()
                .w_full()
                .py(4.0)
                .justify_center()
                .child(wheel_disc(id, path, label, value, default, size, scale)),
        )
        .child(hue_slider(
            id,
            &hue_path,
            value,
            default.hue,
            width,
            scale,
            SLIDER_TRACK_H,
        ))
        .child(percent_slider(
            id,
            &sat_path,
            "Saturation",
            value.sat,
            default.sat,
            width,
            SLIDER_TRACK_H,
        ))
        .child(slider(
            id,
            &lum_path,
            "Luminance",
            value.lum,
            default.lum,
            (-1.0, 1.0),
            0.0,
            Unit::None,
            width,
            SLIDER_TRACK_H,
        ))
}

/// Several wheels in one group, shown one at a time. A row of labelled round swatches picks
/// the wheel (each tinted with that wheel's current colour, laid out cleanly for 3 or 4 wheels
/// with Global last as in Lightroom); the selected wheel and its Hue, Saturation and Luminance
/// sliders follow. Kept in [`State`] per tool instance and group path.
///
/// The group fits in `room` points of height: when the disc over the sliders is taller, the
/// disc goes beside them, both sized from the height left under the selector (slider rows
/// tighten down to [`SLIDER_TRACK_MIN`] track zones; every hit area stays 48).
#[allow(clippy::too_many_arguments)]
pub(crate) fn wheel_group(
    state: &State,
    id: InstanceId,
    parent: &[Seg],
    wheels: &[WheelEntry],
    width: f32,
    scale: f32,
    room: f32,
) -> El {
    let t = tok::theme(true);
    let group = crate::seg_path(parent);
    let pick = state.wheel_pick(id, &group, wheels.len());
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
            // A contrast dot keeps the selection readable even when the accent ring sits on a
            // swatch of a similar blue.
            let dot = if swatch.luminance() > 0.5 {
                Color::BLACK.alpha(0.7)
            } else {
                Color::WHITE.alpha(0.9)
            };
            disc_el = disc_el.child(el().size(6.0, 6.0).radius(3.0).fill(dot));
        }
        let tab = col()
            .key(el_key)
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
            .role("button")
            .label(format!("Select the {} wheel", entry.label))
            .on_press(move |s: &mut State| s.select_wheel(id, &group_key, i))
            .child(disc_el)
            .child(
                text(entry.label.clone())
                    .font(type_::LABEL)
                    .color(if selected { t.text } else { t.text_secondary })
                    .nowrap()
                    .a11y_hidden(),
            );
        selector = selector.child(tab);
    }
    let entry = &wheels[pick];
    let mut hue_path = entry.path.clone();
    hue_path.push(Seg::Comp(0));
    let mut sat_path = entry.path.clone();
    sat_path.push(Seg::Comp(1));
    let mut lum_path = entry.path.clone();
    lum_path.push(Seg::Comp(2));
    let sliders = |width: f32, track_h: f32| {
        [
            hue_slider(
                id,
                &hue_path,
                entry.value,
                entry.default.hue,
                width,
                scale,
                track_h,
            ),
            slider_with_track(
                id,
                &sat_path,
                "Saturation",
                entry.value.sat,
                entry.default.sat,
                (0.0, 1.0),
                0.0,
                format!("{:.0}%", entry.value.sat * 100.0),
                Units::PERCENT_OF_ONE,
                width,
                SliderTrack::Standard,
                None,
                track_h,
            ),
            slider_with_track(
                id,
                &lum_path,
                "Luminance",
                entry.value.lum,
                entry.default.lum,
                (-1.0, 1.0),
                0.0,
                slider_text(entry.value.lum, Unit::None, (-1.0, 1.0), 0.0),
                Units::of_slider(Unit::None, (-1.0, 1.0), 0.0),
                width,
                SliderTrack::Standard,
                None,
                track_h,
            ),
        ]
    };
    let disc = |size: f32| {
        wheel_disc(
            id,
            &entry.path,
            &entry.label,
            entry.value,
            entry.default,
            size,
            scale,
        )
    };
    let group = col().w_full().child(selector);
    let stacked = WHEEL_TABS_H + 8.0 + wheel_size(width) + 3.0 * SLIDER_ROW_H;
    if stacked <= room {
        return group
            .child(
                row()
                    .w_full()
                    .py(4.0)
                    .justify_center()
                    .child(disc(wheel_size(width))),
            )
            .children(sliders(width, SLIDER_TRACK_H));
    }
    // Side by side: three slider rows share the height under the selector with the disc.
    let rows_room = room - WHEEL_TABS_H;
    let track_h = (rows_room / 3.0 - CONTROL_LABEL_H).clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
    let rows_h = 3.0 * (CONTROL_LABEL_H + track_h);
    let size = rows_h.min(width * 0.42).clamp(WHEEL_MIN, WHEEL_MAX);
    let slider_w = (width - size - WHEEL_SIDE_GAP).max(SLIDER_KNOB_D);
    group.child(
        row()
            .w_full()
            .gap(WHEEL_SIDE_GAP)
            .center_y()
            .child(disc(size))
            .child(col().w(slider_w).children(sliders(slider_w, track_h))),
    )
}

/// A wheel's Hue slider, in degrees over a track of the wheel's rim colours, so the hue can be
/// set exactly. It writes the same wheel value the disc does (360° wraps to 0°). Dimmed while
/// the wheel's saturation is 0, where the hue has no effect.
fn hue_slider(
    id: InstanceId,
    path: &[Seg],
    value: WheelVal,
    default: f32,
    width: f32,
    scale: f32,
    track_h: f32,
) -> El {
    let range = (0.0, 360.0);
    let hue = value.hue;
    let dim = if value.sat == 0.0 {
        HUE_IDLE_OPACITY
    } else {
        1.0
    };
    slider_with_track(
        id,
        path,
        "Hue",
        hue,
        default,
        range,
        0.0,
        slider_text(hue, Unit::Degrees, range, 0.0),
        Units::of_slider(Unit::Degrees, range, 0.0),
        width,
        SliderTrack::Gradient(wheel_hue_track(width, scale)),
        None,
        track_h,
    )
    .opacity(dim)
}

/// The Hue slider's opacity while it has no effect (saturation 0). It stays usable: setting the
/// hue first, then the saturation, is a normal way to work.
pub(crate) const HUE_IDLE_OPACITY: f32 = 0.5;

/// The Hue slider's track: the wheel's rim colour from 0° to 360°, baked at the track's
/// physical size and cached per size.
fn wheel_hue_track(width: f32, scale: f32) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<(u32, u32), Pixels>>> = OnceLock::new();
    let scale = scale.clamp(0.5, 4.0);
    let key = (
        ((width * scale).round() as u32).clamp(32, 2048),
        ((GRADIENT_BAR_H * scale).round() as u32).clamp(4, 48),
    );
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    cache
        .entry(key)
        .or_insert_with(|| bake_horizontal_gradient(key.0, key.1, |t| wheel_color(t * 360.0, 1.0)))
        .clone()
}

/// The element key of one wheel's swatch in a group, also used by tests.
pub(crate) fn wheel_swatch_key(id: InstanceId, parent: &[Seg], index: usize) -> String {
    let group = crate::seg_path(parent);
    format!("wheel-{}-{group}-{index}", id.0)
}

fn wheel_size(width: f32) -> f32 {
    width.clamp(120.0, WHEEL_MAX)
}

fn wheel_disc(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: WheelVal,
    default: WheelVal,
    size: f32,
    scale: f32,
) -> El {
    let key = param_key(id, path);
    let disc_path = path.to_vec();
    let px = (size * scale.clamp(0.5, 6.0)).round().max(16.0) as u32;
    // `pixels` paints over the element's own shape, so the puck is a child overlay instead:
    // it stays hollow and legible on every part of the disc, including the white centre.
    let puck = el()
        .absolute(0.0, 0.0)
        .size(size, size)
        .a11y_hidden()
        .shape_with(move |[w, h], _| wheel_puck(value, [w, h]));
    el().key(format!("{key}-disc"))
        .size(size, size)
        .radius(size * 0.5)
        .pixels(&wheel_pixels(px))
        .role("slider")
        .label(format!("{label} hue and saturation"))
        .child(puck)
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
                            // Double-tap resets ONLY when landing on the puck's hit area.
                            s.wheel_drag = None;
                            set_param_value(
                                s,
                                id,
                                &disc_path,
                                ParamValue::Wheel(default),
                                Quality::Final,
                            );
                            d.data = -1.0;
                            return;
                        }
                    }
                    // Save starting puck state without jumping: a plain tap (or off-puck
                    // double-tap) leaves the wheel untouched.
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
                    let (hue, sat) = wheel_from_point(p0[0] + d.dx, p0[1] + d.dy, c, r);
                    let mut next = live_wheel(s).unwrap_or(start);
                    next.hue = hue;
                    next.sat = sat;
                    tx.instant();
                    set_param_value(
                        s,
                        id,
                        &disc_path,
                        ParamValue::Wheel(next),
                        Quality::Interactive,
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
                                Quality::Final,
                            );
                        }
                        return;
                    }
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        // Single tap leaves the wheel untouched.
                        return;
                    }
                    let c = [d.w * 0.5, d.h * 0.5];
                    let r = wheel_radius(d.w.min(d.h));
                    let p0 = wheel_point(start.hue, start.sat, c, r);
                    let (hue, sat) = wheel_from_point(p0[0] + d.dx, p0[1] + d.dy, c, r);
                    let mut next = live_wheel(s).unwrap_or(start);
                    next.hue = hue;
                    next.sat = sat;
                    set_param_value(s, id, &disc_path, ParamValue::Wheel(next), Quality::Final);
                }
            }
        })
}

/// The wheel's mapping: hue around the centre, saturation by radius. The angle is the HSV hue
/// the tool stores (0° red at the right, 120° green, 240° blue, counter-clockwise); the
/// colour-grading shader tints toward the OKLab hue of [`hue_srgb`] at that angle.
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

/// Inverse of [`wheel_from_point`], for drawing the puck.
pub(crate) fn wheel_point(hue: f32, sat: f32, center: [f32; 2], radius: f32) -> [f32; 2] {
    let angle = hue.to_radians();
    [
        center[0] + angle.cos() * sat.clamp(0.0, 1.0) * radius,
        center[1] - angle.sin() * sat.clamp(0.0, 1.0) * radius,
    ]
}

pub(crate) fn wheel_radius(size: f32) -> f32 {
    (size * 0.5 - WHEEL_RING).max(1.0)
}

/// The puck's grey outline (~#A5A5A5) and dark centre dot (~#6A6A6A), in linear sRGB.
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

/// The puck's radii in points, from the reference wheel: a 23.8 pt disc with a 2.7 pt grey
/// ring and a 5.3 pt dark centre dot.
const PUCK_OUTER: f32 = 11.9;
const PUCK_FACE: f32 = 9.2;
const PUCK_DOT_R: f32 = 2.65;

/// The puck at the current hue/saturation, like the reference wheel's: a white disc with a
/// thick grey ring and a small dark centre dot, over a soft shadow. The white face reads on
/// saturated colours, the dark dot on the near-white centre.
///
/// The ring is two filled discs rather than a stroked circle: a round-capped stroke on a
/// polygon shows its segment joins as a beaded edge at this size, while the fills stay smooth.
fn wheel_puck(w: WheelVal, [width, height]: [f32; 2]) -> Shape {
    let c = [width * 0.5, height * 0.5];
    let at = wheel_point(w.hue, w.sat, c, wheel_radius(width.min(height)));
    let shadow = [at[0] + 0.6, at[1] + 1.8];
    Shape::new()
        .fill(circle(shadow, PUCK_OUTER + 0.8), Color::BLACK.alpha(0.05))
        .fill(circle(shadow, PUCK_OUTER + 0.2), Color::BLACK.alpha(0.07))
        .fill(circle(at, PUCK_OUTER), PUCK_RING)
        .fill(circle(at, PUCK_FACE), Color::WHITE)
        .fill(circle(at, PUCK_DOT_R), PUCK_DOT)
}

/// The disc of [`wheel_srgb`] colours, with the HSV hue as the angle. Baked at `size_px` physical pixels and cached per size, so its
/// one-pixel rim stays crisp at the window's scale factor.
fn wheel_pixels(size_px: u32) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<u32, Pixels>>> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(p) = cache.get(&size_px) {
        return p.clone();
    }
    let p = bake_wheel(size_px);
    cache.insert(size_px, p.clone());
    p
}

pub(crate) fn bake_wheel(n: u32) -> Pixels {
    let r = n as f32 * 0.5;
    let mut rgba = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
            let dist = (dx * dx + dy * dy).sqrt();
            // A one-physical-pixel antialiased rim.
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

/// The wheel's colour at an HSV hue and radius fraction (0 at the white centre, 1 at the rim),
/// in encoded sRGB (0..1). It is the fitted reference wheel: [`hue_srgb`] under a hue-shaped
/// saturation and a value dip at the secondaries. The luminous centre comes from saturation
/// falling to zero as the radius does.
pub(crate) fn wheel_srgb(hue: f32, radius: f32) -> [f32; 3] {
    let tables = wheel_tables();
    let r = radius.clamp(0.0, 1.0);
    let sat = (table_lookup(&tables.sat, hue) * r.powf(WHEEL_SAT_POWER)).clamp(0.0, 1.0);
    let u = (r / WHEEL_VAL_RADIUS).min(1.0).powf(WHEEL_VAL_POWER);
    let val = (1.0 - table_lookup(&tables.val, hue) * u).clamp(0.0, 1.0);
    hue_srgb(hue).map(|c| val * (1.0 - sat + sat * c))
}

/// The same colour as a linear-sRGB [`Color`], for the swatch and the OKLab tests.
pub(crate) fn wheel_color(hue: f32, radius: f32) -> Color {
    color_from_srgb(wheel_srgb(hue, radius))
}

/// The wheel's fully saturated colour at a hue in degrees, in encoded sRGB: the HSV ramp (red at
/// 0°, yellow at 60°, green at 120°, evenly spaced) with its corner every 60° rounded, because
/// sharp corners show on the disc as spokes. It is the ramp's triangular average over ±15°, which
/// keeps the HSV hue within 0.07° of the angle. The colour-grading tool tints toward this same
/// colour (`hue_srgb` in its `shader.wgsl`), so the two must change together.
pub(crate) fn hue_srgb(hue: f32) -> [f32; 3] {
    // Red, green and blue peak at 0°, 120° and 240°.
    [0.0, 120.0, 240.0].map(|peak| {
        // Distance from the channel's peak in 60° sectors, 0..3. The plain ramp turns at 1 and 2.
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

/// One hue-dependent term of the fitted wheel: a 6-harmonic Fourier series in degrees.
fn fourier(coef: &[f32; 13], hue: f32) -> f32 {
    let x = hue.to_radians();
    let mut value = coef[0];
    for k in 1..=6 {
        let a = k as f32 * x;
        value += coef[2 * k - 1] * a.cos() + coef[2 * k] * a.sin();
    }
    value
}

/// Periodic table lookup: `hue` selects a slot and the neighbouring slots are blended.
fn table_lookup(table: &[f32], hue: f32) -> f32 {
    let n = table.len();
    let x = hue.rem_euclid(360.0) * n as f32 / 360.0;
    let i = (x.floor() as usize) % n;
    let t = x - x.floor();
    let a = table[i];
    let b = table[(i + 1) % n];
    a + (b - a) * t
}

/// The two hue-dependent terms of the fitted wheel, sampled once from their coefficients so
/// baking a disc does not evaluate a Fourier series per pixel.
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
            sat: sample(&WHEEL_SAT_COEF),
            val: sample(&WHEEL_VAL_COEF).iter().map(|v| v.max(0.0)).collect(),
        }
    })
}

/// Encoded sRGB bytes with a sub-LSB ordered dither, so the 8-bit disc has no visible banding.
fn wheel_bytes(hue: f32, sat: f32, x: u32, y: u32) -> [u8; 3] {
    let d = dither(x, y);
    wheel_srgb(hue, sat).map(|v| (v.clamp(0.0, 1.0) * 255.0 + d).clamp(0.0, 255.0) as u8)
}

/// 8×8 Bayer threshold in `-0.5..0.5`, to break 8-bit gradient steps.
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

// ── OKLCH vivid colour & gradient tracks ────────────────────────────

/// Vivid in-gamut linear-sRGB colour at OKLCH hue `h` (degrees), preserving exact OKLCH hue
/// without clipping distortion. Matches the OKLCH hue convention of `builtin.tone_curve` and
/// `builtin.hsl`.
pub(crate) fn oklch_vivid(h: f32) -> Color {
    let rad = h.to_radians();
    // Brighter lightness near yellow/green (~106°), richer near blue/purple (~286°).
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

/// Cached full-spectrum OKLCH hue strip (`0°..360°`) drawn under periodic hue curves.
fn hue_strip_pixels(w_px: u32, h_px: u32) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<(u32, u32), Pixels>>> = OnceLock::new();
    let key = (w_px.clamp(32, 2048), h_px.clamp(4, 64));
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(p) = cache.get(&key) {
        return p.clone();
    }
    let p = bake_horizontal_gradient(key.0, key.1, |t| oklch_vivid(t * 360.0));
    cache.insert(key, p.clone());
    p
}

/// Shortest signed angular delta in degrees from `a` to `b` (`-180..=180`).
fn hue_delta(a: f32, b: f32) -> f32 {
    (b - a + 180.0).rem_euclid(360.0) - 180.0
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum HslTrackKind {
    Hue,
    Sat,
    Lum,
}

type HslTrackCacheKey = (HslTrackKind, i32, i32, i32, u32, u32);

/// Cached horizontal gradient track for an HSL band slider (Hue: prev→cur→next hue;
/// Saturation: grey→vivid colour; Luminance: dark→colour→light).
fn hsl_track_pixels(
    kind: HslTrackKind,
    prev_hue: f32,
    cur_hue: f32,
    next_hue: f32,
    w_px: u32,
    h_px: u32,
) -> Pixels {
    static CACHE: OnceLock<Mutex<HashMap<HslTrackCacheKey, Pixels>>> = OnceLock::new();
    let key = (
        kind,
        prev_hue.round() as i32,
        cur_hue.round() as i32,
        next_hue.round() as i32,
        w_px.clamp(32, 2048),
        h_px.clamp(4, 48),
    );
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    if let Some(p) = cache.get(&key) {
        return p.clone();
    }
    let band = oklch_vivid(cur_hue);
    let p = match kind {
        HslTrackKind::Hue => {
            let d_prev = hue_delta(cur_hue, prev_hue);
            let d_next = hue_delta(cur_hue, next_hue);
            bake_horizontal_gradient(key.4, key.5, |t| {
                let h = if t < 0.5 {
                    cur_hue + d_prev * (1.0 - t * 2.0)
                } else {
                    cur_hue + d_next * ((t - 0.5) * 2.0)
                };
                oklch_vivid(h.rem_euclid(360.0))
            })
        }
        HslTrackKind::Sat => {
            let [l, _, _, _] = band.to_oklab();
            let grey = rune::color::oklch(l.clamp(0.45, 0.65), 0.0, 0.0);
            bake_horizontal_gradient(key.4, key.5, |t| grey.mix(band, t))
        }
        HslTrackKind::Lum => {
            let dark = rune::color::oklch(0.16, 0.03, cur_hue);
            let light = rune::color::oklch(0.95, 0.03, cur_hue);
            bake_horizontal_gradient(key.4, key.5, |t| {
                if t < 0.5 {
                    dark.mix(band, t * 2.0)
                } else {
                    band.mix(light, (t - 0.5) * 2.0)
                }
            })
        }
    };
    cache.insert(key, p.clone());
    p
}

// ── HSL / colour-band group ─────────────────────────────────────────

/// OKLCH hue center (degrees) for a colour band, derived from its name or index. Matches
/// `builtin.hsl`'s `CENTERS` so swatches and slider gradients match the shader.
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

/// Element key of one colour band's swatch button in a band group (used by tests too).
pub(crate) fn band_swatch_key(id: InstanceId, parent: &[Seg], index: usize) -> String {
    let group = crate::seg_path(parent);
    format!("band-{}-{group}-{index}", id.0)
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

/// Renders a `List<Struct>` of colour bands (e.g. `builtin.hsl`) like the colour-grading page:
/// a row of round colour swatches with an accent ring on the active band, the band's name, and
/// phone-friendly gradient-track sliders for Hue / Saturation / Luminance. One band is shown
/// at a time and remembered per tool instance and group path.
#[allow(clippy::too_many_arguments)]
pub(crate) fn band_group(
    state: &State,
    id: InstanceId,
    parent: &[Seg],
    names: &[String],
    fields: &[ParamSpec],
    items: &[ParamValue],
    width: f32,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let n = items.len();
    if n == 0 {
        return col();
    }
    let group = crate::seg_path(parent);
    let pick = state.band_pick(id, &group, n);
    let hues: Vec<f32> = (0..n)
        .map(|i| {
            let name = names.get(i).map(String::as_str).unwrap_or("");
            band_hue_deg(name, i, n)
        })
        .collect();

    let mut selector = row().w_full().center_y();
    if n > 8 {
        selector = selector.gap(4.0);
    }
    for (i, item) in items.iter().enumerate() {
        let selected = i == pick;
        let name = names
            .get(i)
            .cloned()
            .unwrap_or_else(|| format!("Band {}", i + 1));
        let swatch = oklch_vivid(hues[i]);
        let modified = match item {
            ParamValue::Struct(map) => fields.iter().filter(|f| !f.hidden).any(|f| {
                map.get(&f.key)
                    .is_some_and(|v| v != &f.kind.default_value())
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
            .key(band_swatch_key(id, parent, i))
            .h(48.0)
            .radius(12.0)
            .gap(3.0)
            .items_center()
            .justify_center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.94)
            .role("button")
            .label(format!("Select {name} band"))
            .on_press(move |s: &mut State| s.select_band(id, &group_key, i))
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

    let cur_name = names
        .get(pick)
        .cloned()
        .unwrap_or_else(|| format!("Band {}", pick + 1));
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
                    .key(format!("band-name-{}-{group}", id.0))
                    .font(type_::TITLE)
                    .color(t.text),
            ),
    );

    let map = match items.get(pick) {
        Some(ParamValue::Struct(m)) => Some(m),
        _ => None,
    };
    for f in fields.iter().filter(|f| !f.hidden) {
        let mut field_path = parent.to_vec();
        field_path.push(Seg::Index(pick));
        field_path.push(Seg::Key(f.key.clone()));
        let fv = map
            .and_then(|m| m.get(&f.key))
            .cloned()
            .unwrap_or_else(|| f.kind.default_value());
        if let (
            ParamKind::Float {
                default,
                min,
                max,
                unit,
                ..
            },
            ParamValue::Float(x),
        ) = (&f.kind, &fv)
        {
            let track = match hsl_field_kind(&f.key, &f.label) {
                Some(kind) => SliderTrack::Gradient(hsl_track_pixels(
                    kind, prev_hue, cur_hue, next_hue, track_w_px, track_h_px,
                )),
                None => SliderTrack::Standard,
            };
            body = body.child(slider_with_track(
                id,
                &field_path,
                &f.label,
                *x,
                *default,
                (*min, *max),
                0.0,
                slider_text(*x, *unit, (*min, *max), 0.0),
                Units::of_slider(*unit, (*min, *max), 0.0),
                width,
                track,
                None,
                SLIDER_TRACK_H,
            ));
        }
    }
    body
}

// ── curve editor ────────────────────────────────────────────────────

/// Tallest curve graph in points. Sized so the tab strip, graph and hue strip all fit in
/// [`crate::CURVE_PANEL_H`].
const CURVE_GRAPH_MAX_H: f32 = 180.0;
/// Shortest curve graph when a curve group packs into a short panel.
const CURVE_GRAPH_MIN_H: f32 = 80.0;
/// A curve group's height besides its graph: the tab strip and gap, and room for a hue strip
/// and its gap (kept for every curve so the graph does not jump between tabs).
const CURVE_GROUP_CHROME: f32 = 48.0 + 4.0 + 4.0 + CURVE_HUE_STRIP_H + 4.0;
const CURVE_HUE_STRIP_H: f32 = 12.0;

/// A lone curve graph's height for `width`.
fn curve_graph_h(width: f32) -> f32 {
    (width * 0.5).clamp(150.0, CURVE_GRAPH_MAX_H)
}

/// Number of horizontal bins in a curve background histogram.
pub(crate) const CURVE_HIST_BINS: usize = 128;

/// Precomputed normalized histograms (`0..=1`) of the image entering a curve tool instance.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct CurveHistogram {
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    pub luma: Vec<f32>,
    pub oklab_l: Vec<f32>,
    /// Chroma-weighted OKLCH hue histogram over 0°..360°.
    pub hue: Vec<f32>,
}

/// Which histogram projection matches a curve parameter.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum CurveHistKind {
    /// RGB master curve: combined luminance with faint R/G/B overlays.
    Rgb,
    Red,
    Green,
    Blue,
    /// OKLab L (Luminance and Lum vs Sat curves).
    OklabL,
    /// Chroma-weighted OKLCH hue over 0°..360° (Hue vs Hue/Sat/Lum).
    OklchHue,
}

/// Picks the histogram for a curve param from its key and label (tone_curve's names). Known
/// limitation: the schema has no histogram hint, so a renamed param or a new curve tool with
/// other names silently gets the RGB histogram.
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

/// Computes all curve histograms in one pass over linear working-space RGBA pixels, each
/// counting `weights[i]` (0..1; a mask's value) for pixel `i`, or 1 without weights.
/// Matches `tone_curve/shader.wgsl` and `prelude.wgsl` (`core_encode_srgb` and `core_to_oklch`).
pub(crate) fn compute_curve_histogram(
    pixels: &[[f32; 4]],
    weights: Option<&[f32]>,
    working: &WorkingSpace,
) -> CurveHistogram {
    let mut r_bins = vec![0.0f32; CURVE_HIST_BINS];
    let mut g_bins = vec![0.0f32; CURVE_HIST_BINS];
    let mut b_bins = vec![0.0f32; CURVE_HIST_BINS];
    let mut luma_bins = vec![0.0f32; CURVE_HIST_BINS];
    let mut oklab_l_bins = vec![0.0f32; CURVE_HIST_BINS];
    let mut hue_bins = vec![0.0f32; CURVE_HIST_BINS];

    let m = working.to_xyz().0;
    let last = (CURVE_HIST_BINS - 1) as f32;
    let bin01 = |v: f32| (v.clamp(0.0, 1.0) * last).round() as usize;

    for (i, px) in pixels.iter().enumerate() {
        let w = weights.map_or(1.0, |ws| ws.get(i).copied().unwrap_or(0.0));
        let r = px[0];
        let g = px[1];
        let b = px[2];
        // `!(w > 0.0)` also drops a NaN weight.
        if !(w > 0.0 && w.is_finite()) || !(r.is_finite() && g.is_finite() && b.is_finite()) {
            continue;
        }
        let w = w.min(1.0);
        r_bins[bin01(encode_srgb_channel(r))] += w;
        g_bins[bin01(encode_srgb_channel(g))] += w;
        b_bins[bin01(encode_srgb_channel(b))] += w;

        let rd = r as f64;
        let gd = g as f64;
        let bd = b as f64;
        let x = m[0][0] * rd + m[0][1] * gd + m[0][2] * bd;
        let y = m[1][0] * rd + m[1][1] * gd + m[1][2] * bd;
        let z = m[2][0] * rd + m[2][1] * gd + m[2][2] * bd;

        luma_bins[bin01(encode_srgb_channel(y as f32))] += w;

        let lms_x = 0.818_933_010_1 * x + 0.361_866_742_4 * y - 0.128_859_713_7 * z;
        let lms_y = 0.032_984_543_6 * x + 0.929_311_871_5 * y + 0.036_145_638_7 * z;
        let lms_z = 0.048_200_301_8 * x + 0.264_366_269_1 * y + 0.633_851_707_0 * z;
        let lx = lms_x.cbrt();
        let ly = lms_y.cbrt();
        let lz = lms_z.cbrt();
        let ok_l = (0.210_454_255_3 * lx + 0.793_617_785_0 * ly - 0.004_072_046_8 * lz) as f32;
        let ok_a = 1.977_998_495_1 * lx - 2.428_592_205_0 * ly + 0.450_593_709_9 * lz;
        let ok_b = 0.025_904_037_1 * lx + 0.782_771_766_2 * ly - 0.808_675_766_0 * lz;
        oklab_l_bins[bin01(ok_l)] += w;

        let ok_c = (ok_a * ok_a + ok_b * ok_b).sqrt();
        if ok_c > 1e-4 {
            let h_deg = ok_b.atan2(ok_a).to_degrees().rem_euclid(360.0) as f32;
            let h_bin = ((h_deg / 360.0) * CURVE_HIST_BINS as f32)
                .floor()
                .rem_euclid(CURVE_HIST_BINS as f32) as usize;
            hue_bins[h_bin] += ok_c as f32 * w;
        }
    }

    let normalize = |bins: &mut [f32]| {
        let max = bins.iter().copied().fold(0.0f32, f32::max);
        if max > 0.0 {
            for v in bins.iter_mut() {
                *v /= max;
            }
        }
    };
    normalize(&mut r_bins);
    normalize(&mut g_bins);
    normalize(&mut b_bins);
    normalize(&mut luma_bins);
    normalize(&mut oklab_l_bins);
    normalize(&mut hue_bins);

    CurveHistogram {
        r: r_bins,
        g: g_bins,
        b: b_bins,
        luma: luma_bins,
        oklab_l: oklab_l_bins,
        hue: hue_bins,
    }
}

/// One curve in a multi-curve group.
#[derive(Clone)]
pub(crate) struct CurveEntry {
    pub key: String,
    pub label: String,
    pub value: Curve,
    pub default: Curve,
    pub periodic: bool,
    pub path: Vec<Seg>,
}

/// Visual accent for a curve tab and its graph stroke.
#[derive(Clone, Copy)]
enum CurveStyle {
    Neutral,
    Channel(Color),
    Luma,
    Hue,
}

/// Short tab label and visual accent derived from a curve's schema key/label and periodicity.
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

/// Element key of one curve's tab button in a curve group (used by tests too).
pub(crate) fn curve_tab_key(id: InstanceId, parent: &[Seg], index: usize) -> String {
    let group = crate::seg_path(parent);
    format!("curve-{}-{group}-{index}", id.0)
}

/// Element key of one curve tab's "modified" dot (used by tests too).
pub(crate) fn curve_modified_key(id: InstanceId, parent: &[Seg], index: usize) -> String {
    let group = crate::seg_path(parent);
    format!("curve-modified-{}-{group}-{index}", id.0)
}

/// Several curves in one group, shown one at a time via a horizontal tab strip of short
/// labels and colour swatches (like the colour-grading wheel selector). Selection is
/// remembered per tool instance and group path in [`State`].
///
/// The group fits in `room` points of height: the graph shrinks (down to
/// [`CURVE_GRAPH_MIN_H`]) and the tab already names the curve, so no heading repeats it.
pub(crate) fn curve_group(
    state: &State,
    id: InstanceId,
    parent: &[Seg],
    curves: &[CurveEntry],
    width: f32,
    scale: f32,
    room: f32,
) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let group = crate::seg_path(parent);
    let pick = state.curve_pick(id, &group, curves.len());

    let mut selector = row().w_full().gap(6.0).center_y();
    for (i, entry) in curves.iter().enumerate() {
        let selected = i == pick;
        let short = curve_short_label(&entry.key, &entry.label);
        let style = curve_style(&entry.key, &entry.label, entry.periodic);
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
                .pixels(&hue_strip_pixels(48, 48))
                .a11y_hidden(),
        };

        let visual = row()
            .h(34.0)
            .px(10.0)
            .gap(5.0)
            .radius(10.0)
            .center_y()
            .fill(if selected { t.control_off } else { t.bg })
            .border(
                if selected { 1.5 } else { 1.0 },
                if selected { accent } else { t.card_border },
            )
            .child(badge)
            .child(
                text(short)
                    .font(type_::LABEL)
                    .color(if selected { t.text } else { t.text_secondary })
                    .nowrap()
                    .a11y_hidden(),
            );
        let mut tab = el()
            .key(curve_tab_key(id, parent, i))
            .min_w(48.0)
            .h(48.0)
            .py(7.0)
            .center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.95)
            .role("button")
            .label(format!("Select {} curve", entry.label))
            .on_press(move |s: &mut State| s.select_curve(id, &group_key, i))
            .child(visual);
        if modified {
            tab = tab.child(
                el().key(curve_modified_key(id, parent, i))
                    .size(5.0, 5.0)
                    .radius(2.5)
                    .pin(None, Some(5.0), Some(5.0), None)
                    .fill(accent)
                    .a11y_hidden(),
            );
        }
        selector = selector.child(tab);
    }

    let entry = &curves[pick];
    let stroke = match curve_style(&entry.key, &entry.label, entry.periodic) {
        CurveStyle::Channel(c) => c,
        _ => t.text,
    };
    let hist_kind = curve_hist_kind(&entry.key, &entry.label, entry.periodic);
    let hist = state.curve_histogram_for(id);
    let graph_h = curve_graph_h(width)
        .min(room - CURVE_GROUP_CHROME)
        .max(CURVE_GRAPH_MIN_H);
    col()
        .w_full()
        .gap(4.0)
        .child(selector.scroll_x())
        .child(curve_with_style(
            id,
            &entry.path,
            &entry.label,
            &entry.value,
            &entry.default,
            entry.periodic,
            width,
            scale,
            stroke,
            hist,
            hist_kind,
            CurveFrame {
                height: graph_h,
                heading: false,
            },
        ))
}

/// How a curve graph is framed: its height, and whether a heading line (name and point count)
/// sits above it.
struct CurveFrame {
    height: f32,
    heading: bool,
}

/// If `default` is a flat horizontal curve (e.g. "vs" curves flat at 0.5), returns its neutral Y.
pub(crate) fn flat_neutral_y(default: &Curve) -> Option<f32> {
    let first = default.points.first()?;
    if default.points.iter().all(|p| (p.y - first.y).abs() < 1e-4) {
        Some(first.y)
    } else {
        None
    }
}

/// True when control point `idx` is a protected endpoint that double-tap must not delete.
/// On non-periodic curves, the leftmost and rightmost points (min X / max X) are endpoints.
/// Periodic curves wrap around and have no fixed endpoints, but always keep at least 2 points.
pub(crate) fn is_curve_endpoint(c: &Curve, idx: usize, periodic: bool) -> bool {
    if c.points.len() <= 2 {
        return true;
    }
    if periodic {
        return false;
    }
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
    min_i == Some(idx) || max_i == Some(idx)
}

/// An interactive tone curve:
/// - Drag existing points (clamped to graph bounds, or wrapping X on periodic hue curves;
///   dragging off the graph never removes a point).
/// - Drag empty graph space to add and position a point.
/// - Double-tap an interior control point to remove it (endpoints are never removed).
/// - Double-tap empty graph space to reset the curve to its schema default.
/// - A single tap without dragging never mutates the curve.
#[allow(clippy::too_many_arguments)] // private widget plumbing: schema, value, geometry, scale
pub(crate) fn curve(
    state: &State,
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: &Curve,
    default: &Curve,
    periodic: bool,
    width: f32,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let key_name = match path.last() {
        Some(Seg::Key(k)) => k.as_str(),
        _ => label,
    };
    let hist_kind = curve_hist_kind(key_name, label, periodic);
    let hist = state.curve_histogram_for(id);
    curve_with_style(
        id,
        path,
        label,
        value,
        default,
        periodic,
        width,
        scale,
        t.text,
        hist,
        hist_kind,
        CurveFrame {
            height: curve_graph_h(width),
            heading: true,
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn curve_with_style(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: &Curve,
    default: &Curve,
    periodic: bool,
    width: f32,
    scale: f32,
    stroke: Color,
    histogram: Option<&CurveHistogram>,
    hist_kind: CurveHistKind,
    frame: CurveFrame,
) -> El {
    let t = tok::theme(true);
    let height = frame.height;
    let path = path.to_vec();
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
            draw_hist.as_ref(),
            hist_kind,
            [w, h],
        )
    })
    .key(format!("{key}-graph"))
    .size(width, height)
    .role("application")
    .label(format!("{label} curve"))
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
                        if !is_curve_endpoint(&c, i, periodic) {
                            c.points.remove(i);
                            set_param_value(s, id, &path, ParamValue::Curve(c), Quality::Final);
                        }
                    } else {
                        set_param_value(
                            s,
                            id,
                            &path,
                            ParamValue::Curve(default.clone()),
                            Quality::Final,
                        );
                    }
                    d.data = -2.0;
                    return;
                }
                // Save original curve without mutating: a plain tap does nothing.
                s.curve_drag = Some(c.clone());
                d.data = nearest_curve_point(&c, d.x, d.y, rect, HIT_R).map_or(-1.0, |i| i as f32);
            }
            Phase::Move => {
                if d.data == -2.0 {
                    return;
                }
                let moved = s.curve_drag.as_ref() != Some(&c);
                if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                    return;
                }
                if d.data == -1.0 {
                    let (x, y) = curve_local_value_for(d.x, d.y, rect, periodic);
                    c.points.push(Pt::new(x, y));
                    d.data = (c.points.len() - 1) as f32;
                    tx.instant();
                    set_param_value(s, id, &path, ParamValue::Curve(c), Quality::Interactive);
                } else if d.data >= 0.0 {
                    tx.instant();
                    let mut edit = CurveEdit {
                        state: s,
                        id,
                        path: &path,
                        rect,
                        periodic,
                        quality: Quality::Interactive,
                    };
                    set_curve_point(&mut edit, &mut c, d.data as usize, d.x, d.y);
                }
            }
            Phase::Up => {
                if d.data == -2.0 {
                    d.data = 0.0;
                    return;
                }
                let start = s.curve_drag.take();
                let moved = start.as_ref() != Some(&c);
                if d.cancelled() {
                    if let Some(orig) = start
                        && orig != c
                    {
                        set_param_value(s, id, &path, ParamValue::Curve(orig), Quality::Final);
                    }
                    d.data = 0.0;
                    return;
                }
                if d.data >= 0.0 {
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        // Plain single tap on a point does nothing.
                        d.data = 0.0;
                        return;
                    }
                    // Dragging clamps (or wraps X for periodic) and NEVER removes the point.
                    let i = d.data as usize;
                    let mut edit = CurveEdit {
                        state: s,
                        id,
                        path: &path,
                        rect,
                        periodic,
                        quality: Quality::Final,
                    };
                    set_curve_point(&mut edit, &mut c, i, d.x, d.y);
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
        // Align the OKLCH hue gradient strip directly beneath the graph's inner box.
        let pad = 14.0;
        let strip_w = (width - pad * 2.0).max(1.0);
        let strip_h = CURVE_HUE_STRIP_H;
        let px_w = (strip_w * scale.clamp(0.5, 4.0)).round() as u32;
        let px_h = (strip_h * scale.clamp(0.5, 4.0)).round() as u32;
        out = out.child(
            row().w_full().px(pad).child(
                el().key(format!("{key}-hue-strip"))
                    .size(strip_w, strip_h)
                    .radius(6.0)
                    .pixels(&hue_strip_pixels(px_w, px_h))
                    .border(0.75, Color::WHITE.alpha(0.16))
                    .a11y_hidden(),
            ),
        );
    }
    out
}

fn current_curve(s: &State, id: InstanceId, path: &[Seg]) -> Option<Curve> {
    match current_value(s, id, path) {
        Some(ParamValue::Curve(c)) => Some(c.clone()),
        _ => None,
    }
}

/// One curve editor's write target during a drag.
struct CurveEdit<'a> {
    state: &'a mut State,
    id: InstanceId,
    path: &'a [Seg],
    rect: [f32; 4],
    periodic: bool,
    /// Interactive while a point is dragged; Final for the release.
    quality: Quality,
}

fn set_curve_point(edit: &mut CurveEdit<'_>, c: &mut Curve, i: usize, x: f32, y: f32) {
    if let Some(p) = c.points.get_mut(i) {
        let (vx, vy) = curve_local_value_for(x, y, edit.rect, edit.periodic);
        p.x = vx;
        p.y = vy;
        // On a periodic hue curve, if both 0.0 and 1.0 seam points exist and one is edited at
        // the seam, keep its opposite seam twin at the same Y so the periodic wrap stays smooth.
        if edit.periodic && (vx <= 1e-4 || vx >= 1.0 - 1e-4) {
            for (j, other) in c.points.iter_mut().enumerate() {
                if j != i && (other.x <= 1e-4 || other.x >= 1.0 - 1e-4) {
                    other.y = vy;
                }
            }
        }
        set_param_value(
            edit.state,
            edit.id,
            edit.path,
            ParamValue::Curve(c.clone()),
            edit.quality,
        );
    }
}

/// The graph's drawable box `[x, y, w, h]` inside an editor of `w × h`.
pub(crate) fn curve_graph_rect(w: f32, h: f32) -> [f32; 4] {
    let pad = 14.0;
    [pad, pad, (w - pad * 2.0).max(1.0), (h - pad * 2.0).max(1.0)]
}

/// Local pointer position to curve space (x right, y up, both 0..1, clamped).
#[cfg(test)]
pub(crate) fn curve_local_value(x: f32, y: f32, rect: [f32; 4]) -> (f32, f32) {
    curve_local_value_for(x, y, rect, false)
}

/// Local pointer position to curve space; wraps X in `0..1` for periodic hue curves while
/// clamping Y to `0..1`.
pub(crate) fn curve_local_value_for(x: f32, y: f32, rect: [f32; 4], periodic: bool) -> (f32, f32) {
    let raw_x = (x - rect[0]) / rect[2];
    let vx = if periodic {
        // Keep a right-seam handle at x = 1.0 instead of folding it onto its left twin at
        // 0.0: a purely vertical drag must not make the right handle disappear.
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

/// Curve space to local points.
pub(crate) fn curve_value_local(x: f32, y: f32, rect: [f32; 4]) -> [f32; 2] {
    [rect[0] + x * rect[2], rect[1] + (1.0 - y) * rect[3]]
}

/// Index of the control point within `threshold` points of `(x, y)`, nearest first.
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
        // Horizontal neutral reference line for flat "vs" curves.
        let y = rect[1] + (1.0 - ny.clamp(0.0, 1.0)) * rect[3];
        s = s.line(
            [rect[0], y],
            [rect[0] + rect[2], y],
            1.5,
            LineCap::Butt,
            t.text_secondary.alpha(0.45),
        );
    } else {
        // Identity diagonal guide for tonal curves.
        s = s.line(
            [rect[0], rect[1] + rect[3]],
            [rect[0] + rect[2], rect[1]],
            1.0,
            LineCap::Butt,
            t.separator,
        );
    }
    let samples: Vec<[f32; 2]> = (0..=128)
        .map(|i| {
            let x = i as f32 / 128.0;
            let y = c.eval(x, periodic).clamp(0.0, 1.0);
            curve_value_local(x, y, rect)
        })
        .collect();
    s = s.stroke(samples, 2.5, stroke);
    for p in &c.points {
        let at = curve_value_local(p.x, p.y, rect);
        s = s
            .fill(disc(at, HANDLE_R + 1.5), Color::BLACK.alpha(0.5))
            .fill(disc(at, HANDLE_R), Color::WHITE)
            .fill(disc(at, HANDLE_R - 3.0), t.bg);
    }
    s
}

// ── range ───────────────────────────────────────────────────────────

/// Height of a [`range`]: its label line and bar, then its Feather slider row.
pub(crate) const RANGE_H: f32 = SLIDER_ROW_H * 2.0;

/// One bar with low and high handles plus a feather slider, instead of three unrelated sliders.
/// Dragging anywhere moves the nearest handle relatively; a single tap steps the nearest
/// handle by 1 % of the bar (left of it down, right up; a tap inside a handle's hit area does
/// nothing); double-tapping restores the range's schema default ONLY when it lands on a handle
/// (within [`RANGE_HANDLE_HIT_R`]), while double-tapping elsewhere steps twice.
pub(crate) fn range(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: RangeVal,
    default: RangeVal,
    width: f32,
    pick: Option<El>,
) -> El {
    let t = tok::theme(true);
    let key = param_key(id, path);
    let bar_path = path.to_vec();
    let bar = el()
        .key(format!("{key}-bar"))
        .size(width, SLIDER_HIT_H)
        .mt(-SLIDER_HIT_OVERHANG)
        .mb(-SLIDER_HIT_OVERHANG)
        .role("slider")
        .label(format!("{label} range"))
        .touch_drag_axis(true)
        .shape_with(move |[w, _], _| range_shape(value, [w, SLIDER_HIT_H]))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let Some(ParamValue::Range(mut r)) = current_value(s, id, &bar_path).cloned() else {
                return;
            };
            let track = range_track(d.w);
            let span = (track.1 - track.0).max(1.0);
            match d.phase {
                Phase::Down => {
                    s.drag_moved.remove(&key);
                    let lo_x = track.0 + r.lo * span;
                    let hi_x = track.0 + r.hi * span;
                    let on_handle = (d.x - lo_x).abs() <= RANGE_HANDLE_HIT_R
                        || (d.x - hi_x).abs() <= RANGE_HANDLE_HIT_R;
                    if d.clicks >= 2 && on_handle {
                        set_param_value(
                            s,
                            id,
                            &bar_path,
                            ParamValue::Range(default),
                            Quality::Final,
                        );
                        d.data = f32::NAN;
                        return;
                    }
                    if !on_handle && !in_track_zone(d.y, SLIDER_TRACK_H) {
                        // Over a neighbouring label line: not this track's touch.
                        d.data = f32::NAN;
                        return;
                    }
                    // Encode handle index in sign and starting value + 1.0 in magnitude:
                    // lo -> +(lo + 1.0), hi -> -(hi + 1.0). Never mutates on Down.
                    let h = nearest_range_handle(r, d.x, track);
                    d.data = if h == 0 { r.lo + 1.0 } else { -(r.hi + 1.0) };
                    axis_down(s, &key);
                }
                Phase::Move => {
                    if d.data.is_nan() || d.data == 0.0 {
                        return;
                    }
                    let Some(dx) = axis_move(s, &key, d, tx) else {
                        return;
                    };
                    let is_lo = d.data > 0.0;
                    let start = d.data.abs() - 1.0;
                    s.drag_moved.insert(key.clone());
                    let v = (start + dx / span).clamp(0.0, 1.0);
                    if is_lo {
                        r.lo = v.min(r.hi);
                    } else {
                        r.hi = v.max(r.lo);
                    }
                    tx.instant();
                    set_param_value(s, id, &bar_path, ParamValue::Range(r), Quality::Interactive);
                }
                Phase::Up => {
                    if d.data.is_nan() || d.data == 0.0 {
                        return;
                    }
                    let is_lo = d.data > 0.0;
                    let start = d.data.abs() - 1.0;
                    let cur = if is_lo { r.lo } else { r.hi };
                    let travel = axis_up(s, &key, d, tx);
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    let moved = (cur - start).abs() > 1e-6;
                    let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                        if moved {
                            if is_lo {
                                r.lo = start.min(r.hi);
                            } else {
                                r.hi = start.max(r.lo);
                            }
                            set_param_value(s, id, &bar_path, ParamValue::Range(r), Quality::Final);
                        }
                        return;
                    };
                    if !dragged {
                        // A single tap steps the nearest handle; inside its hit area, nothing.
                        let handle_x = track.0 + start * span;
                        if (d.x - handle_x).abs() <= RANGE_HANDLE_HIT_R {
                            return;
                        }
                        let dir = if d.x < handle_x { -1.0 } else { 1.0 };
                        let v = (start + dir * 0.01).clamp(0.0, 1.0);
                        if is_lo {
                            r.lo = v.min(r.hi);
                        } else {
                            r.hi = v.max(r.lo);
                        }
                        set_param_value(s, id, &bar_path, ParamValue::Range(r), Quality::Final);
                        return;
                    }
                    let v = (start + dx / span).clamp(0.0, 1.0);
                    if is_lo {
                        r.lo = v.min(r.hi);
                    } else {
                        r.hi = v.max(r.lo);
                    }
                    set_param_value(s, id, &bar_path, ParamValue::Range(r), Quality::Final);
                }
            }
        });
    let mut feather_path = path.to_vec();
    feather_path.push(Seg::Comp(2));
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
            // Over the bar's touch overhang, as a slider's label line is: its eyedropper wins.
            .paint_order(1),
        )
        .child(bar)
        .child(slider(
            id,
            &feather_path,
            "Feather",
            value.feather,
            default.feather,
            (0.0, 0.5),
            0.0,
            Unit::None,
            width,
            SLIDER_TRACK_H,
        ))
}

/// The handles' travel inside a range bar of width `w`, inset like a slider's thumb.
pub(crate) fn range_track(w: f32) -> (f32, f32) {
    (
        RANGE_HANDLE_R,
        (w - RANGE_HANDLE_R).max(RANGE_HANDLE_R + 1.0),
    )
}

#[cfg(test)]
pub(crate) fn range_value_at(x: f32, track: (f32, f32)) -> f32 {
    ((x - track.0) / (track.1 - track.0)).clamp(0.0, 1.0)
}

pub(crate) fn nearest_range_handle(v: RangeVal, x: f32, track: (f32, f32)) -> usize {
    let lo = track.0 + v.lo * (track.1 - track.0);
    let hi = track.0 + v.hi * (track.1 - track.0);
    if (x - lo).abs() <= (x - hi).abs() {
        0
    } else {
        1
    }
}

fn range_shape(v: RangeVal, [w, h]: [f32; 2]) -> Shape {
    let t = tok::theme(true);
    let (x0, x1) = range_track(w);
    let span = (x1 - x0).max(1.0);
    let mid = h * 0.5;
    let bar = SLIDER_BAR_H;
    let lo = x0 + v.lo * span;
    let hi = x0 + v.hi * span;
    let feather = (v.feather.clamp(0.0, 0.5) * span).min((hi - lo) * 0.5);
    let mut s = Shape::new()
        .rounded_rect([0.0, mid - bar * 0.5, w, bar], bar * 0.5, t.control_track)
        .rounded_rect(
            [lo, mid - bar * 0.5, (hi - lo).max(0.0), bar],
            bar * 0.5,
            t.text,
        );
    if feather > 0.0 {
        s = s
            .rounded_rect(
                [lo, mid - bar * 0.5, feather, bar],
                bar * 0.5,
                Color::BLACK.alpha(0.25),
            )
            .rounded_rect(
                [hi - feather, mid - bar * 0.5, feather, bar],
                bar * 0.5,
                Color::BLACK.alpha(0.25),
            );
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

// ── colour ──────────────────────────────────────────────────────────

/// Height of a [`color`] control `width` wide: its head row, the gap and the picker.
pub(crate) fn color_height(width: f32) -> f32 {
    48.0 + 8.0 + color_picker_height(width)
}

fn color_picker_height(width: f32) -> f32 {
    (width * 0.55).clamp(120.0, 180.0)
}

/// A swatch, hex code, the eyedropper (`pick`) and HSV square: the colour control a photo editor
/// uses, replacing three channel sliders. Values are working-space linear RGB, converted for the sRGB picker.
#[allow(clippy::too_many_arguments)]
pub(crate) fn color(
    k: &Kit,
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: [f32; 3],
    default: [f32; 3],
    width: f32,
    pick: Option<El>,
) -> El {
    let t = tok::theme(true);
    let linear = Color {
        r: value[0],
        g: value[1],
        b: value[2],
        a: 1.0,
    };
    let hsv = Hsv::from_color(linear);
    let change_path = path.to_vec();
    let picker = ColorPicker::new(hsv)
        .size(width, color_picker_height(width))
        .on_change(move |s: &mut State, next: Hsv, _tx| {
            let c = next.to_color();
            // The colour picker reports no drag phase, so its live changes stay coarse
            // until the settle fallback in `poll` renders the final frame.
            set_param_value(
                s,
                id,
                &change_path,
                ParamValue::Color([c.r, c.g, c.b]),
                Quality::Interactive,
            );
        })
        .build(k);
    let reset_path = path.to_vec();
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
                    el().key(format!("{}-reset", param_key(id, path)))
                        .min_w(64.0)
                        .h(48.0)
                        .px(16.0)
                        .radius(12.0)
                        .center()
                        .fill(t.control_off)
                        .border(1.0, t.card_border)
                        .hover(t.hover)
                        .press(t.press)
                        .press_scale(0.96)
                        .role("button")
                        .label(format!("Reset {label}"))
                        .child(text("Reset").font(type_::LABEL).color(t.text))
                        .on_press(move |s: &mut State| {
                            set_param_value(
                                s,
                                id,
                                &reset_path,
                                ParamValue::Color(default),
                                Quality::Final,
                            )
                        }),
                ),
        )
        .child(picker)
}

// ── matrix ──────────────────────────────────────────────────────────

/// The coefficient range matrix cells drag (and type) within.
const MATRIX_RANGE: (f32, f32) = (-2.0, 2.0);

const MATRIX_CELL_H: f32 = 48.0;
const MATRIX_GAP: f32 = 6.0;
const MATRIX_ROW_LABEL_W: f32 = 14.0;
/// Height of the whole matrix control: its head line and three rows of cells.
pub(crate) const MATRIX_H: f32 = CONTROL_LABEL_H + (MATRIX_GAP + MATRIX_CELL_H) * 3.0;

/// A 3×3 matrix of drag cells: drag horizontally to change a coefficient, double-tap a cell to
/// reset that cell to its schema default. Each cell is labelled by its output and input channel.
pub(crate) fn matrix3(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: Mat3,
    default: Mat3,
    width: f32,
) -> El {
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
            let cell_path = path.to_vec();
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
                .touch_drag_axis(true)
                .role("slider")
                .label(name.clone())
                .child(
                    text(format!("{v:+.2}"))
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
                            s.drag_moved.remove(&cell_key);
                            let is_double = d.clicks >= 2
                                || s.matrix_last_tap.as_ref().is_some_and(|(k, t0, _)| {
                                    k == &cell_key
                                        && (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&(now - *t0))
                                });
                            if is_double {
                                s.matrix_last_tap = None;
                                m.0[row_i][col_i] = def_v;
                                set_param_value(
                                    s,
                                    id,
                                    &cell_path,
                                    ParamValue::Matrix3(m),
                                    Quality::Final,
                                );
                                d.data = f32::NAN;
                                return;
                            }
                            // A press on another cell cancels the first cell's pending dialog.
                            s.matrix_last_tap = None;
                            d.data = m.0[row_i][col_i] as f32;
                            axis_down(s, &cell_key);
                        }
                        Phase::Move => {
                            if d.data.is_nan() {
                                return;
                            }
                            let Some(dx) = axis_move(s, &cell_key, d, tx) else {
                                return;
                            };
                            s.drag_moved.insert(cell_key.clone());
                            s.matrix_last_tap = None;
                            let next = (d.data + dx * 0.01).clamp(MATRIX_RANGE.0, MATRIX_RANGE.1);
                            m.0[row_i][col_i] = next as f64;
                            tx.instant();
                            set_param_value(
                                s,
                                id,
                                &cell_path,
                                ParamValue::Matrix3(m),
                                Quality::Interactive,
                            );
                        }
                        Phase::Up => {
                            if d.data.is_nan() {
                                return;
                            }
                            let cur = m.0[row_i][col_i] as f32;
                            let travel = axis_up(s, &cell_key, d, tx);
                            let dragged = s.drag_moved.remove(&cell_key) || d.dx.abs() >= DRAG_SLOP;
                            let moved = (cur - d.data).abs() > 1e-6;
                            let Some(dx) = travel.filter(|_| !d.cancelled()) else {
                                s.matrix_last_tap = None;
                                if moved {
                                    m.0[row_i][col_i] = d.data as f64;
                                    set_param_value(
                                        s,
                                        id,
                                        &cell_path,
                                        ParamValue::Matrix3(m),
                                        Quality::Final,
                                    );
                                }
                                return;
                            };
                            if !dragged && !moved {
                                // Clean single tap: arm per-cell double-tap without mutating.
                                // Unless a second tap resets the cell in time, `poll` then
                                // opens the value dialog for it.
                                let mut cell = cell_path.clone();
                                cell.push(Seg::Comp(comp));
                                let field = ValueField {
                                    id,
                                    path: cell,
                                    label: name.clone(),
                                    range: MATRIX_RANGE,
                                    units: Units::of_slider(Unit::None, MATRIX_RANGE, 0.0),
                                    whole: false,
                                };
                                s.matrix_last_tap = Some((cell_key.clone(), now, field));
                                tx.wake_after(std::time::Duration::from_secs_f64(
                                    DOUBLE_TAP_WINDOW_SECS + 0.02,
                                ));
                                return;
                            }
                            s.matrix_last_tap = None;
                            let next = (d.data + dx * 0.01).clamp(MATRIX_RANGE.0, MATRIX_RANGE.1);
                            m.0[row_i][col_i] = next as f64;
                            set_param_value(
                                s,
                                id,
                                &cell_path,
                                ParamValue::Matrix3(m),
                                Quality::Final,
                            );
                        }
                    }
                });
            r = r.child(cell);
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

// ── on-canvas handles ───────────────────────────────────────────────

/// Dragged position parameters of the selected tool, drawn over the preview image. Point
/// params get one handle; Rect params get an outline and four corner handles.
#[derive(Clone)]
struct Target {
    path: Vec<Seg>,
    kind: TargetKind,
    default: ParamValue,
    value: ParamValue,
}

#[derive(Clone, Copy)]
enum TargetKind {
    Point,
    Rect,
}

impl Target {
    fn handles(&self, frame: Rect, img: [f32; 4]) -> Vec<(usize, Pt)> {
        match (&self.kind, &self.value) {
            (TargetKind::Point, ParamValue::Point(p)) => vec![(0, clamp_point(*p, frame))],
            (TargetKind::Rect, ParamValue::Rect(r)) => {
                let r = clamp_rect(*r, frame);
                vec![
                    (0, r.min),
                    (1, Pt::new(r.max.x, r.min.y)),
                    (2, r.max),
                    (3, Pt::new(r.min.x, r.max.y)),
                ]
            }
            _ => Vec::new(),
        }
        .into_iter()
        .filter(|(_, p)| {
            frame.width() > 0.0
                && frame.height() > 0.0
                && img[2] > 0.0
                && img[3] > 0.0
                && p.x.is_finite()
                && p.y.is_finite()
        })
        .collect()
    }
}

fn collect_targets(specs: &[ParamSpec], params: &Params, base: &[Seg], out: &mut Vec<Target>) {
    for spec in specs {
        if spec.hidden {
            continue;
        }
        let Some(v) = params.value(&spec.key) else {
            continue;
        };
        let mut path = base.to_vec();
        path.push(Seg::Key(spec.key.clone()));
        collect_kind(&spec.kind, v, &path, out);
    }
}

fn collect_kind(kind: &ParamKind, value: &ParamValue, path: &[Seg], out: &mut Vec<Target>) {
    match (kind, value) {
        (ParamKind::Point { .. }, ParamValue::Point(_)) => out.push(Target {
            path: path.to_vec(),
            kind: TargetKind::Point,
            default: kind.default_value(),
            value: value.clone(),
        }),
        (ParamKind::Rect { .. }, ParamValue::Rect(_)) => out.push(Target {
            path: path.to_vec(),
            kind: TargetKind::Rect,
            default: kind.default_value(),
            value: value.clone(),
        }),
        (ParamKind::Struct { fields }, ParamValue::Struct(map)) => {
            for field in fields {
                if field.hidden {
                    continue;
                }
                if let Some(fv) = map.get(&field.key) {
                    let mut p = path.to_vec();
                    p.push(Seg::Key(field.key.clone()));
                    collect_kind(&field.kind, fv, &p, out);
                }
            }
        }
        (ParamKind::List { item, .. }, ParamValue::List(items)) => {
            for (i, iv) in items.iter().enumerate() {
                let mut p = path.to_vec();
                p.push(Seg::Index(i));
                collect_kind(item, iv, &p, out);
            }
        }
        _ => {}
    }
}

/// Returns `(visual_overlay, input_overlay)` for draggable Point/Rect handles over the preview
/// image. `visual_overlay` mounts inside `preview-scale` so handles and crop dimming follow the
/// single GPU parent transform during zoom/pan gestures and animations with zero `Shape` rebuilds;
/// `input_overlay` stays unscaled on the preview stage for exact stage-space hit-testing.
/// The outlines are [`photo_lines`] and the handles [`handle_el`]s, laid out by `lines`, so
/// neither grows while the photo scales live. Presses that miss all handles delegate to
/// photo zoom/pan gestures. `specs` are the parameters the panel shows (the open tab), so
/// only their handles appear.
pub(crate) fn on_canvas(
    inst: &Instance,
    def: &ToolDef,
    specs: &[ParamSpec],
    frame: Rect,
    aspect: f32,
    lines: &LineLayer,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let id = inst.id;
    let mut targets = Vec::new();
    collect_targets(specs, &inst.params, &[], &mut targets);
    if targets.is_empty() {
        return None;
    }
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    let tool_ctx = Ctx::new(1.0, Size::new(1, 1), frame);
    // A frame-changing tool's crop is edited over its uncropped output (the preview shows
    // the same, see `crate::crop_view`): handles live in the pre-crop frame, the box is the
    // effective crop the tool's `handles` report (aspect applied), and outside it is dimmed.
    let uncropped = def
        .changes_frame()
        .then(|| prism_tools::geometry_uncropped(&inst.params))
        .flatten();
    let is_geom_crop =
        uncropped.is_some() && targets.iter().any(|t| matches!(t.kind, TargetKind::Rect));
    let display_frame = match (&uncropped, &def.callbacks.bounds) {
        (Some(p), Some(bounds_cb)) if is_geom_crop => bounds_cb(p, &tool_ctx, frame),
        _ => frame,
    };
    if is_geom_crop
        && let Some(handles_cb) = &def.callbacks.handles
        && let Some(eff_r) = handles_cb(&inst.params, &tool_ctx)
            .into_iter()
            .find_map(|h| match h.shape {
                HandleShape::Rect(r) => Some(r),
                _ => None,
            })
        && let Some(t) = targets
            .iter_mut()
            .find(|t| matches!(t.kind, TargetKind::Rect))
    {
        t.value = ParamValue::Rect(eff_r);
    }
    let drag_cb = if is_geom_crop {
        def.callbacks.drag.clone()
    } else {
        None
    };
    let draw = targets.clone();
    let drag_targets = targets;
    let mut visuals = el()
        .key(format!("on-canvas-vis-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(rune::Transition::none())
        .a11y_hidden();
    if !hide_visuals {
        let handles = target_handle_points(&draw, lines.img, display_frame);
        visuals = visuals.child(photo_lines(
            format!("on-canvas-lines-{}", id.0),
            lines,
            move |img, _, _| targets_shape(&draw, img, display_frame, is_geom_crop),
        ));
        for (i, at) in handles.into_iter().enumerate() {
            visuals = visuals.child(handle_el(
                format!("handle-{}-{i}", id.0),
                at,
                &lines.counter,
            ));
        }
    }
    let input = el()
        .key(format!("on-canvas-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let img = s.zoom.image_rect(d.w, d.h, aspect);
            match d.phase {
                Phase::Down => {
                    let hits = handle_hits(&drag_targets, display_frame, img);
                    let Some(hit_idx) = nearest_hit(&hits, d.x, d.y) else {
                        if !is_geom_crop {
                            // Missed all handles: delegate to photo pan / double-tap / hold.
                            crate::handle_photo_drag(s, d, aspect, tx);
                            d.data = -1.0;
                            return;
                        }
                        // The crop view (Lightroom-mobile style): any other press moves the
                        // crop once it passes DRAG_SLOP (`CROP_MOVE`), the photo sliding
                        // under the box with the finger. It never pans or zooms the view,
                        // and a hold or double-tap does nothing.
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        s.hold_crop_tiles();
                        d.data = 0.0;
                        if let Some(hit) = crop_move_grab(&drag_targets, display_frame, d.x, d.y)
                            && let Some(start_val) =
                                current_value(s, id, &drag_targets[hit.target].path).cloned()
                        {
                            s.canvas_drag = Some(CanvasDrag {
                                instance: id,
                                target: hit.target,
                                comp: hit.comp,
                                start_val,
                                start_pt: hit.pt,
                                img,
                            });
                            d.data = PENDING_MOVE;
                        }
                        return;
                    };
                    // Pressing a handle breaks any pending photo double-tap / Original hold.
                    s.clear_photo_tap();
                    s.cancel_original_speculation();
                    if is_geom_crop {
                        s.hold_crop_tiles();
                    }
                    let hit = &hits[hit_idx];
                    let Some(target) = drag_targets.get(hit.target) else {
                        d.data = 0.0;
                        return;
                    };
                    // A double-tap on a handle resets it; in the crop view a double-tap does
                    // nothing (the press is an ordinary handle drag).
                    if d.clicks >= 2 && !is_geom_crop {
                        s.canvas_drag = None;
                        set_param_value(
                            s,
                            id,
                            &target.path,
                            target.default.clone(),
                            Quality::Final,
                        );
                        d.data = -2.0;
                        return;
                    }
                    // Save start value and start handle coordinate without jumping.
                    let Some(start_val) = current_value(s, id, &target.path).cloned() else {
                        d.data = 0.0;
                        return;
                    };
                    s.canvas_drag = Some(CanvasDrag {
                        instance: id,
                        target: hit.target,
                        comp: hit.comp,
                        start_val,
                        start_pt: hit.pt,
                        img,
                    });
                    d.data = (hit_idx + 1) as f32;
                }
                Phase::Move => {
                    if d.data == -2.0 {
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        // Past DRAG_SLOP the press becomes a crop move, once the crop can
                        // move that way at all (a full-frame crop never does).
                        let starts_move = !tx.drag_repeat()
                            && d.dx.hypot(d.dy) >= DRAG_SLOP
                            && s.canvas_drag.as_ref().is_some_and(|cd| {
                                let at = |p: Option<Pt>| {
                                    p.zip(drag_cb.as_ref()).and_then(|(p, cb)| {
                                        apply_geometry_crop_drag(s, id, cd, p, cb, &tool_ctx)
                                    })
                                };
                                let new =
                                    at(crop_drag_point(cd, d.dx, d.dy, display_frame, cd.img));
                                new.is_some() && new != at(Some(cd.start_pt))
                            });
                        if !starts_move {
                            return;
                        }
                        d.data = 1.0;
                    }
                    if d.data == -1.0 {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    }
                    if d.data <= 0.0 {
                        return;
                    }
                    let Some(cd) = s.canvas_drag.clone() else {
                        return;
                    };
                    if cd.instance != id {
                        s.canvas_drag = None;
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        s.canvas_drag = None;
                        return;
                    };
                    let moved = current_value(s, id, &target.path) != Some(&cd.start_val);
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        return;
                    }
                    let new = if matches!(target.kind, TargetKind::Rect)
                        && let Some(cb) = &drag_cb
                    {
                        crop_drag_point(&cd, d.dx, d.dy, display_frame, cd.img)
                            .and_then(|p| apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx))
                    } else {
                        apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img)
                    };
                    if let Some(new) = new
                        && current_value(s, id, &target.path) != Some(&new)
                    {
                        tx.instant();
                        if cd.comp == CROP_MOVE {
                            // Scale stays as it was under the finger; the view pans with
                            // the crop so the box stays put.
                            crate::crop_frame::write_moving_rect(s, id, new);
                            crate::crop_frame::follow(s, id);
                        } else {
                            set_param_value(s, id, &target.path, new, Quality::Interactive);
                            if is_geom_crop {
                                crate::crop_frame::keep_on_stage(s, id);
                            }
                        }
                    }
                }
                Phase::Up => {
                    if is_geom_crop {
                        // Sharp tiles wait a moment after the crop view's last touch.
                        s.release_crop_tiles();
                    }
                    if d.data == -2.0 {
                        d.data = 0.0;
                        return;
                    }
                    if d.data == PENDING_MOVE {
                        // Never moved: a tap or hold in the crop view does nothing.
                        s.canvas_drag = None;
                        d.data = 0.0;
                        return;
                    }
                    if d.data == -1.0 {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        d.data = 0.0;
                        return;
                    }
                    if d.data <= 0.0 {
                        d.data = 0.0;
                        return;
                    }
                    d.data = 0.0;
                    let Some(cd) = s.canvas_drag.take() else {
                        return;
                    };
                    if is_geom_crop && s.zoom_gesture_active {
                        // A crop move's live view pan (or a growing resize's zoom-out) ends;
                        // sharp tiles follow (`poll`).
                        s.zoom_gesture_active = false;
                        tx.instant();
                    }
                    if cd.instance != id {
                        return;
                    }
                    let Some(target) = drag_targets.get(cd.target) else {
                        return;
                    };
                    let moved = current_value(s, id, &target.path) != Some(&cd.start_val);
                    if d.cancelled() {
                        // A second finger (a pinch) cancels the drag: keep what it did as one
                        // edit (a crop move's commit refits Constrain's Scale) rather than
                        // snapping back.
                        if moved && let Some(now) = current_value(s, id, &target.path).cloned() {
                            set_param_value(s, id, &target.path, now, Quality::Final);
                        }
                        return;
                    }
                    if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                        // Single tap on a handle leaves it untouched.
                        return;
                    }
                    // `rest`: the value a drag back to the start writes (for a crop box, its
                    // effective rect, which may differ from the stored one).
                    let (new, rest) = if matches!(target.kind, TargetKind::Rect)
                        && let Some(cb) = &drag_cb
                    {
                        let at = |p: Pt| apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx);
                        (
                            crop_drag_point(&cd, d.dx, d.dy, display_frame, cd.img).and_then(at),
                            at(cd.start_pt),
                        )
                    } else {
                        (
                            apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img),
                            Some(cd.start_val.clone()),
                        )
                    };
                    // A drag that ends where it started (a box clamped in place) is no edit.
                    if let Some(new) = new
                        && (moved || Some(&new) != rest.as_ref())
                    {
                        set_param_value(s, id, &target.path, new, Quality::Final);
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}

/// The handle point a geometry crop drag moves to: a corner follows the finger; a crop move
/// (`CROP_MOVE`) goes the other way, since the photo slides under the box with the finger.
fn crop_drag_point(cd: &CanvasDrag, dx: f32, dy: f32, frame: Rect, img: [f32; 4]) -> Option<Pt> {
    if cd.comp == CROP_MOVE {
        drag_point(cd, -dx, -dy, frame, img)
    } else {
        drag_point(cd, dx, dy, frame, img)
    }
}

fn drag_point(cd: &CanvasDrag, dx: f32, dy: f32, frame: Rect, img: [f32; 4]) -> Option<Pt> {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return None;
    }
    Some(clamp_point(
        Pt::new(
            cd.start_pt.x + dx / img[2] * frame.width(),
            cd.start_pt.y + dy / img[3] * frame.height(),
        ),
        frame,
    ))
}

fn apply_geometry_crop_drag(
    s: &State,
    id: InstanceId,
    cd: &CanvasDrag,
    p: Pt,
    drag_cb: &DragFn,
    tool_ctx: &Ctx,
) -> Option<ParamValue> {
    let mut params = s.find_instance(id)?.params.clone();
    // The real context (lens focal length for the keystone maps) when the engine has it, so
    // a Constrain-clamped move tests coverage like the render does.
    let real_ctx = s
        .engine
        .as_ref()
        .zip(s.rec.as_ref())
        .and_then(|(eng, rec)| eng.tool_ctx(rec, id).ok());
    let tool_ctx = real_ctx.as_ref().unwrap_or(tool_ctx);
    // The geometry tool's crop lives in its `crop` struct; the core keeps nested mutable
    // traversal private, so replace the one field through the public `Params` map.
    let Some(ParamValue::Struct(crop)) = params.0.get_mut("crop") else {
        return None;
    };
    crop.insert("rect".into(), cd.start_val.clone());
    let handle_id = match cd.comp {
        0 => "tl",
        1 => "tr",
        2 => "br",
        CROP_MOVE => "rect",
        _ => "bl",
    };
    drag_cb(&mut params, tool_ctx, handle_id, p);
    params.get_at("crop.rect").cloned()
}

/// Applies a relative screen drag `(dx, dy)` to the grabbed Point or Rect corner.
fn apply_handle_drag(
    kind: TargetKind,
    cd: &CanvasDrag,
    dx: f32,
    dy: f32,
    frame: Rect,
    img: [f32; 4],
) -> Option<ParamValue> {
    let p = drag_point(cd, dx, dy, frame, img)?;
    match (kind, cd.start_val.clone()) {
        (TargetKind::Point, ParamValue::Point(_)) => Some(ParamValue::Point(p)),
        (TargetKind::Rect, ParamValue::Rect(mut r)) => {
            r = clamp_rect(r, frame);
            let (xc, yc) = match cd.comp {
                0 => (0, 1),
                1 => (2, 1),
                2 => (2, 3),
                _ => (0, 3),
            };
            set_rect_comp(&mut r, xc, p.x);
            set_rect_comp(&mut r, yc, p.y);
            if r.min.x > r.max.x {
                std::mem::swap(&mut r.min.x, &mut r.max.x);
            }
            if r.min.y > r.max.y {
                std::mem::swap(&mut r.min.y, &mut r.max.y);
            }
            Some(ParamValue::Rect(r))
        }
        _ => None,
    }
}

fn set_rect_comp(r: &mut Rect, comp: usize, v: f32) {
    match comp {
        0 => r.min.x = v,
        1 => r.min.y = v,
        2 => r.max.x = v,
        _ => r.max.y = v,
    }
}

struct Hit {
    target: usize,
    comp: usize,
    pt: Pt,
    at: [f32; 2],
}

/// The `comp` of a crop box drag that moves the whole box (corners are 0..=3).
const CROP_MOVE: usize = 4;

/// `Drag::data` for a press in the crop view that has not moved yet: it becomes a crop move
/// once it passes DRAG_SLOP (see `on_canvas`).
const PENDING_MOVE: f32 = -3.0;

/// A crop move of the first Rect target's box, grabbed at its centre (the geometry tool's
/// `rect` handle), whatever was pressed (`at` records the press).
fn crop_move_grab(targets: &[Target], frame: Rect, x: f32, y: f32) -> Option<Hit> {
    targets.iter().enumerate().find_map(|(i, t)| {
        let (TargetKind::Rect, ParamValue::Rect(r)) = (&t.kind, &t.value) else {
            return None;
        };
        Some(Hit {
            target: i,
            comp: CROP_MOVE,
            pt: clamp_rect(*r, frame).center(),
            at: [x, y],
        })
    })
}

fn handle_hits(targets: &[Target], frame: Rect, img: [f32; 4]) -> Vec<Hit> {
    let mut hits = Vec::new();
    for (i, target) in targets.iter().enumerate() {
        for (comp, p) in target.handles(frame, img) {
            hits.push(Hit {
                target: i,
                comp,
                pt: p,
                at: image_to_local(p, frame, img),
            });
        }
    }
    hits
}

fn nearest_hit(hits: &[Hit], x: f32, y: f32) -> Option<usize> {
    hits.iter()
        .enumerate()
        .filter_map(|(idx, h)| {
            let d = ((h.at[0] - x).powi(2) + (h.at[1] - y).powi(2)).sqrt();
            (d <= HIT_R).then_some((idx, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(idx, _)| idx)
}

/// Draws the Rect outlines for the photo at `img` (the handles are separate elements, see
/// [`handle_el`]); with
/// `dim_outside` (a crop box), the image outside each Rect is darkened so the kept part
/// stands out.
fn targets_shape(targets: &[Target], img: [f32; 4], frame: Rect, dim_outside: bool) -> Shape {
    let mut s = Shape::new();
    for target in targets {
        if let (TargetKind::Rect, ParamValue::Rect(r)) = (&target.kind, &target.value) {
            let r = clamp_rect(*r, frame);
            if dim_outside {
                let [a, b] = [
                    image_to_local(r.min, frame, img),
                    image_to_local(r.max, frame, img),
                ];
                let (x0, y0, x1, y1) = (img[0], img[1], img[0] + img[2], img[1] + img[3]);
                let quad = |l: f32, t: f32, r: f32, b: f32| vec![[l, t], [r, t], [r, b], [l, b]];
                let shade = Color::BLACK.alpha(0.55);
                s = s
                    .fill(quad(x0, y0, x1, a[1]), shade)
                    .fill(quad(x0, b[1], x1, y1), shade)
                    .fill(quad(x0, a[1], a[0], b[1]), shade)
                    .fill(quad(b[0], a[1], x1, b[1]), shade);
            }
            let tl = image_to_local(r.min, frame, img);
            let corners = [
                tl,
                image_to_local(Pt::new(r.max.x, r.min.y), frame, img),
                image_to_local(r.max, frame, img),
                image_to_local(Pt::new(r.min.x, r.max.y), frame, img),
                tl,
            ];
            s = s.stroke(corners.to_vec(), 2.0, Color::WHITE);
        }
    }
    s
}

/// Where [`targets_shape`]'s handles go, in overlay points for the photo at `img`
/// ([`handle_el`] draws them).
fn target_handle_points(targets: &[Target], img: [f32; 4], frame: Rect) -> Vec<[f32; 2]> {
    targets
        .iter()
        .flat_map(|t| t.handles(frame, img))
        .map(|(_, p)| image_to_local(p, frame, img))
        .collect()
}

/// Draws one round on-canvas handle.
fn handle_dot(s: Shape, at: [f32; 2]) -> Shape {
    s.fill(disc(at, HANDLE_R + 1.0), Color::BLACK.alpha(0.5))
        .fill(disc(at, HANDLE_R), Color::WHITE)
        .fill(disc(at, HANDLE_R - 3.0), tok::accent(0, true))
}

/// Where the photo stage's overlays draw: the stage they are laid out in, the photo's rect
/// there, and the live values that follow a pinch or zoom animation
/// (`State::overlay_live_rect` and `State::handle_live_scale`). Made by `State::line_layer`.
#[derive(Clone)]
pub(crate) struct LineLayer {
    pub stage: [f32; 2],
    /// The displayed photo `[x, y, w, h]` in `stage` at the baked zoom.
    pub img: [f32; 4],
    pub rect: Live<[f32; 4]>,
    pub counter: Live<f32>,
}

impl LineLayer {
    /// A layer that never scales live, for overlays outside the photo stage (tests).
    #[cfg(test)]
    pub(crate) fn at_rest(stage: [f32; 2], img: [f32; 4]) -> Self {
        Self {
            stage,
            img,
            rect: Live::new([0.0, 0.0, stage[0], stage[1]]),
            counter: Live::new(1.0),
        }
    }
}

/// On-photo lines (outlines, guides, gradient shapes, the pixel grid) for an overlay mounted
/// inside `preview-scale`, keeping their width on screen while the photo scales live. The
/// layer is bound to `lines.rect` (the stage scaled by the photo's live scale about its
/// centre) and counter-scaled by `lines.counter`, so it sits where the scaled photo is but
/// is not itself scaled: Rune rebuilds its shape at the scaled size, and `build` draws
/// at nominal stroke widths. `build` gets the photo's rect in the layer, the layer's size
/// and the device scale. Strokes in a shape scaled with the photo would thicken with it.
pub(crate) fn photo_lines(
    key: String,
    lines: &LineLayer,
    build: impl Fn([f32; 4], [f32; 2], f32) -> Shape + 'static,
) -> El {
    let (stage, img) = (lines.stage, lines.img);
    el().key(key)
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .live_rect(&lines.rect)
        .live_scale(&lines.counter)
        .shape_with(move |[w, h], dpr| {
            let f = if stage[0] > 0.0 { w / stage[0] } else { 1.0 };
            build(img.map(|v| v * f), [w, h], dpr)
        })
        .transition(rune::Transition::none())
        .a11y_hidden()
}

/// One round on-photo handle centred on `at` (overlay points), for overlays mounted inside
/// `preview-scale`. Every such handle (crop corners, tool points, guide endpoints, mask
/// gradient handles) is its own element scaled by `counter` (`State::handle_live_scale`,
/// the inverse of the photo's live scale) about its centre: the centre rides the photo's
/// pinch or zoom animation while the dot keeps its size on screen. Drawn into the overlay's
/// own shape, a handle would grow and shrink with the photo until the gesture ended.
pub(crate) fn handle_el(key: String, at: [f32; 2], counter: &Live<f32>) -> El {
    let r = HANDLE_R + 1.0;
    el().key(key)
        .absolute(at[0] - r, at[1] - r)
        .size(r * 2.0, r * 2.0)
        .live_scale(counter)
        .shape_with(move |_, _| handle_dot(Shape::new(), [r, r]))
        .transition(rune::Transition::none())
        .a11y_hidden()
}

fn clamp_point(p: Pt, frame: Rect) -> Pt {
    Pt::new(
        p.x.clamp(frame.min.x, frame.max.x),
        p.y.clamp(frame.min.y, frame.max.y),
    )
}

/// A rect with its corners inside the frame, as the tool's callbacks clamp it (crop defaults
/// to a 100×100 rect and relies on that clamp, so the raw param can sit outside the frame).
fn clamp_rect(r: Rect, frame: Rect) -> Rect {
    let a = clamp_point(r.min, frame);
    let b = clamp_point(r.max, frame);
    Rect::new(
        Pt::new(a.x.min(b.x), a.y.min(b.y)),
        Pt::new(a.x.max(b.x), a.y.max(b.y)),
    )
}

/// The displayed image rect `[x, y, w, h]` when an image of `aspect` is fit inside `w × h`.
pub(crate) fn image_fit_rect(w: f32, h: f32, aspect: f32) -> [f32; 4] {
    let aspect = if aspect.is_finite() && aspect > 0.0 {
        aspect
    } else {
        1.0
    };
    if w <= 0.0 || h <= 0.0 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    if w / h > aspect {
        let iw = h * aspect;
        [(w - iw) * 0.5, 0.0, iw, h]
    } else {
        let ih = w / aspect;
        [0.0, (h - ih) * 0.5, w, ih]
    }
}

/// Image (Pt) coordinates to points inside the overlay.
pub(crate) fn image_to_local(p: Pt, frame: Rect, img: [f32; 4]) -> [f32; 2] {
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return [img[0], img[1]];
    }
    [
        img[0] + (p.x - frame.min.x) / frame.width() * img[2],
        img[1] + (p.y - frame.min.y) / frame.height() * img[3],
    ]
}

/// Points inside the overlay to image (Pt) coordinates, clamped to the tool's frame.
#[cfg(test)]
pub(crate) fn local_to_image(x: f32, y: f32, frame: Rect, img: [f32; 4]) -> Pt {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return frame.min;
    }
    Pt::new(
        (frame.min.x + (x - img[0]) / img[2] * frame.width()).clamp(frame.min.x, frame.max.x),
        (frame.min.y + (y - img[1]) / img[3] * frame.height()).clamp(frame.min.y, frame.max.y),
    )
}

// ── crop aspect + orientation picker ────────────────────────────────

/// Dimensions `(w, h)` of the outline box drawn inside an aspect cell for `ar` (`None` = Free),
/// fit inside `max_side × max_side` dp.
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
        // Dashed outline for Free aspect: 3 dashes per edge.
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

/// Compact Aspect + Orientation picker for Crop & Rotate:
/// a 3-way `Auto / Landscape / Portrait` segmented control above a 4×2 grid of tappable
/// ratio cells, each drawing an outline box in the chosen orientation. Fits 320 dp panels
/// without horizontal scrolling.
#[allow(clippy::too_many_arguments)]
pub(crate) fn aspect_picker(
    state: &State,
    id: InstanceId,
    aspect_path: &[Seg],
    aspect_options: &[String],
    aspect_idx: usize,
    orient_path: &[Seg],
    orient_options: &[String],
    orient_idx: usize,
) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);

    // Current pre-crop frame (accounts for crop.rotate90) so "Original" and "Auto"
    // follow the photo's live orientation.
    let pre_frame = state
        .engine
        .as_ref()
        .zip(state.rec.as_ref())
        .and_then(|(eng, rec)| {
            let inst = state.find_instance(id)?;
            let pending = state.pending_place(id);
            let ctx = state.tool_ctx_cached(eng, rec, inst, pending)?;
            Some(prism_tools::geometry_pre_crop_frame(
                &inst.params,
                ctx.frame,
            ))
        })
        .unwrap_or_else(|| {
            let (w, h) = state.frame_px;
            let raw = if w > 0 && h > 0 {
                [w as f32, h as f32]
            } else {
                [3.0, 2.0]
            };
            let rot90 = state
                .find_instance(id)
                .and_then(|i| i.params.get_at_as::<usize>("crop.rotate90"))
                .unwrap_or(0);
            if (rot90 & 1) != 0 {
                [raw[1], raw[0]]
            } else {
                raw
            }
        });

    let landscape_free = match orient_idx {
        1 => true,
        2 => false,
        _ => pre_frame[0] >= pre_frame[1],
    };

    // Compact 3-way orientation segmented control (Auto / Landscape / Portrait).
    let orient_buttons = orient_options
        .iter()
        .enumerate()
        .map(|(n, o)| {
            let selected = n == orient_idx;
            let p = orient_path.to_vec();
            let key = format!("{}-{n}", param_key(id, orient_path));
            crate::segment_button(key, o, selected)
                .role("radio")
                .checked(selected)
                .label(format!("Orientation {o}"))
                .on_press(move |s: &mut State| set_param(s, id, &p, n as f32, Quality::Final))
        })
        .collect();
    let orient_bar = crate::segmented_control(orient_buttons)
        .key(format!("{}-group", param_key(id, orient_path)))
        .role("radiogroup")
        .label("Orientation");

    // 4×2 grid of aspect ratio cells.
    let mut grid = col()
        .key(format!("{}-grid", param_key(id, aspect_path)))
        .w_full()
        .gap(6.0)
        .role("radiogroup")
        .label("Aspect");

    for chunk_start in (0..aspect_options.len()).step_by(4) {
        let end = (chunk_start + 4).min(aspect_options.len());
        let mut r = row().w_full().gap(6.0);
        for (idx, opt) in aspect_options[chunk_start..end].iter().enumerate() {
            let idx = chunk_start + idx;
            let selected = idx == aspect_idx;
            let ar = prism_tools::geometry_target_aspect(idx, orient_idx, pre_frame);
            let stroke = if selected {
                Color::WHITE
            } else {
                t.text_secondary
            };
            let icon =
                canvas_with(move |size, _| aspect_box_shape(size, ar, landscape_free, stroke))
                    .size(24.0, 24.0)
                    .a11y_hidden();

            let label_el = text(opt.clone())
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

            let p = aspect_path.to_vec();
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
                .label(format!("Aspect {opt}"))
                .child(icon)
                .child(label_el)
                .on_press(move |s: &mut State| set_param(s, id, &p, idx as f32, Quality::Final));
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
