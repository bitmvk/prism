//! Schema controls that look like the inputs photo editors use, instead of one slider per
//! number: a hue/saturation wheel, a tone-curve editor, a two-handle range bar, an HSV colour
//! picker and matrix cells. Position parameters (Point/Rect) are dragged on the preview image
//! instead, built here as an overlay.
//!
//! These widgets are stateless: every handler reads the current value from the edit record and
//! writes it back through [`crate::set_param`] / [`crate::set_param_value`], so the view stays a
//! pure function of `State`. Double-tapping any control writes the tool schema's default back.

use crate::{
    CanvasDrag, Quality, Seg, State, ZoomView, current_scalar, current_value, param_key, set_param,
    set_param_value, slider_text,
};
use prism_core::Params;
use prism_core::edit::{Instance, InstanceId};
use prism_core::geom::{Mat3, Pt, Rect, Size};
use prism_core::params::{Curve, ParamKind, ParamSpec, ParamValue, RangeVal, Unit, WheelVal};
use prism_core::tool::{Ctx, DragFn, HandleShape, ToolDef};
use rune::{
    Color, Direction, Drag, El, LineCap, Phase, Pixels, Shadow, Shape, canvas_with, col, el, row,
    text, tok, tok::type_,
};
use rune_kit::{ColorPicker, Hsv, Kit};
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::sync::{Mutex, OnceLock};

const HANDLE_R: f32 = 9.0;
const HIT_R: f32 = 24.0;
const TRACK_PAD: f32 = 14.0;
/// Room between the disc rim and the puck's outer edge at full saturation.
const WHEEL_RING: f32 = 13.0;
/// Minimum pointer travel (points) before a drag starts changing a value, so a slightly
/// wobbly tap or the first tap of a double-tap never writes an intermediate value.
const DRAG_SLOP: f32 = 2.0;

/// Slider track geometry in points.
const SLIDER_HIT_H: f32 = 30.0;
const SLIDER_KNOB_D: f32 = 18.0;
const SLIDER_BAR_H: f32 = 4.0;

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

/// The value a single tap on a slider produces: one step up when the tap is right of the
/// thumb, one step down when left of it, `None` when it lands on the thumb or outside the
/// range. `thumb_x` is the thumb's centre in the control's local points.
pub(crate) fn slider_tap_value(
    value: f32,
    x: f32,
    thumb_x: f32,
    range: (f32, f32),
    step: f32,
) -> Option<f32> {
    if (x - thumb_x).abs() <= SLIDER_KNOB_D * 0.5 {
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

/// A labelled Lightroom-style relative scalar slider:
/// - A single tap left of the thumb steps the value down, right of it steps it up; a tap
///   on the thumb does nothing. The step is `step` when the schema declares one, else 1 %
///   of the range (Int sliders pass step 1).
/// - Dragging anywhere on the track moves the value relatively by the drag delta.
/// - Double-tapping anywhere on the track restores `default` (the schema default).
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
) -> El {
    slider_with_text(
        id,
        path,
        label,
        value,
        default,
        range,
        step,
        slider_text(value, unit, range, step),
        width,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn slider_with_text(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: f32,
    default: f32,
    range: (f32, f32),
    step: f32,
    value_text: String,
    width: f32,
) -> El {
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
    let (fill_x, fill_w) = if bipolar {
        (knob_cx.min(def_cx), (knob_cx - def_cx).abs())
    } else {
        (0.0, knob_cx.min(w))
    };

    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let bar_y = (SLIDER_HIT_H - SLIDER_BAR_H) * 0.5;
    let track = el()
        .key("track")
        .size(w, SLIDER_BAR_H)
        .absolute(0.0, bar_y)
        .radius(SLIDER_BAR_H * 0.5)
        .fill(t.control_track)
        .a11y_hidden();
    let fill = el()
        .key("fill")
        .size(fill_w.max(0.0), SLIDER_BAR_H)
        .absolute(fill_x, bar_y)
        .radius(SLIDER_BAR_H * 0.5)
        .fill(accent)
        .a11y_hidden();
    let knob = el()
        .key("knob")
        .size(SLIDER_KNOB_D, SLIDER_KNOB_D)
        .absolute(knob_x, (SLIDER_HIT_H - SLIDER_KNOB_D) * 0.5)
        .radius(SLIDER_KNOB_D * 0.5)
        .fill(Color::WHITE)
        .border(1.0, Color::BLACK.alpha(0.28))
        .box_shadow(Shadow {
            blur: 3.0,
            y: 1.0,
            color: Color::BLACK.alpha(0.35),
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
        .touch_drag_axis(true)
        .child(track)
        .child(fill);
    if bipolar {
        control = control.child(
            el().key("default-tick")
                .size(2.0, 10.0)
                .absolute(def_cx - 1.0, (SLIDER_HIT_H - 10.0) * 0.5)
                .radius(1.0)
                .fill(t.text_secondary.alpha(0.45))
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
            match d.phase {
                Phase::Down => {
                    s.drag_moved.remove(&key);
                    if d.clicks >= 2 {
                        // Double-tap anywhere on the track restores the schema default.
                        set_param(s, id, &drag_path, default, Quality::Final);
                        d.data = f32::NAN;
                        return;
                    }
                    // Save the starting value; Up decides between a tap and a drag.
                    d.data = live_val(s);
                }
                Phase::Move => {
                    if d.data.is_nan() {
                        return;
                    }
                    // `moved` covers a write from elsewhere; the set covers a pointer that
                    // crossed the slop and then came back to where it started.
                    let moved = s.drag_moved.contains(&key) || (live_val(s) - d.data).abs() > 1e-6;
                    if d.dx.abs() < DRAG_SLOP && !moved {
                        return;
                    }
                    if d.dx.abs() >= DRAG_SLOP {
                        s.drag_moved.insert(key.clone());
                    }
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl {
                        -d.dx
                    } else {
                        d.dx
                    };
                    let next = snap_slider(d.data + (dx / travel) * span, lo, hi, step);
                    tx.instant();
                    set_param(s, id, &drag_path, next, Quality::Interactive);
                }
                Phase::Up => {
                    if d.data.is_nan() {
                        return;
                    }
                    let start = d.data;
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    let moved = (live_val(s) - start).abs() > 1e-6;
                    if d.cancelled() {
                        if moved {
                            set_param(s, id, &drag_path, start, Quality::Final);
                        }
                        return;
                    }
                    if !dragged {
                        // A single tap steps one notch: left of the thumb down, right up.
                        let cur = live_val(s);
                        let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                        let frac = ((cur - lo) / span).clamp(0.0, 1.0);
                        let thumb_x = frac * travel + SLIDER_KNOB_D * 0.5;
                        if let Some(next) = slider_tap_value(cur, d.x, thumb_x, (lo, hi), step) {
                            set_param(s, id, &drag_path, next, Quality::Final);
                        }
                        return;
                    }
                    let travel = (d.w - SLIDER_KNOB_D).max(1.0);
                    let dx = if d.direction() == Direction::Rtl {
                        -d.dx
                    } else {
                        d.dx
                    };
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
        .gap(2.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(text(label.to_string()).font(type_::LABEL).color(t.text))
                .child(text(value_text).font(type_::LABEL).color(t.text_secondary)),
        )
        .child(control)
}

// ── colour wheel ────────────────────────────────────────────────────

/// Largest wheel disc in points. Sized so a 4-swatch selector, the disc, the readout,
/// Saturation slider and Luminance slider all fit cleanly in the colour-grading panel.
const WHEEL_MAX: f32 = 184.0;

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

/// A hue/saturation wheel with Saturation and Luminance sliders under it. Hue is the angle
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
    let mut sat_path = path.to_vec();
    sat_path.push(Seg::Comp(1));
    let mut lum_path = path.to_vec();
    lum_path.push(Seg::Comp(2));
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    text(label.to_string())
                        .font(type_::SECTION)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!("{:.0}° · {:.0}%", value.hue, value.sat * 100.0))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                ),
        )
        .child(
            row()
                .w_full()
                .justify_center()
                .child(wheel_disc(id, path, label, value, default, size, scale)),
        )
        .child(slider_with_text(
            id,
            &sat_path,
            "Saturation",
            value.sat,
            default.sat,
            (0.0, 1.0),
            0.0,
            format!("{:.0}%", value.sat * 100.0),
            width,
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
        ))
}

/// Several wheels in one group, shown one at a time. A row of labelled round swatches picks
/// the wheel (each tinted with that wheel's current colour, laid out cleanly for 3 or 4 wheels
/// with Global last as in Lightroom); the selected wheel, its readout, Saturation slider and
/// Luminance slider follow. Kept in [`State`] per tool instance and group path.
pub(crate) fn wheel_group(
    state: &State,
    id: InstanceId,
    parent: &[Seg],
    wheels: &[WheelEntry],
    width: f32,
    scale: f32,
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
            .size(30.0, 30.0)
            .radius(15.0)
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
            disc_el = disc_el.child(el().size(7.0, 7.0).radius(3.5).fill(dot));
        }
        let tab = col()
            .key(el_key)
            .grow(1.0)
            .min_w(0.0)
            .py(2.0)
            .gap(3.0)
            .items_center()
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
    let mut sat_path = entry.path.clone();
    sat_path.push(Seg::Comp(1));
    let mut lum_path = entry.path.clone();
    lum_path.push(Seg::Comp(2));
    col()
        .w_full()
        .gap(6.0)
        .child(selector)
        .child(row().w_full().justify_center().child(wheel_disc(
            id,
            &entry.path,
            &entry.label,
            entry.value,
            entry.default,
            wheel_size(width),
            scale,
        )))
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    text(entry.label.clone())
                        .font(type_::SECTION)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!(
                        "Hue {:.0}° · Sat {:.0}%",
                        entry.value.hue,
                        entry.value.sat * 100.0
                    ))
                    .font(type_::LABEL)
                    .color(t.text_secondary),
                ),
        )
        .child(slider_with_text(
            id,
            &sat_path,
            "Saturation",
            entry.value.sat,
            entry.default.sat,
            (0.0, 1.0),
            0.0,
            format!("{:.0}%", entry.value.sat * 100.0),
            width,
        ))
        .child(slider(
            id,
            &lum_path,
            "Luminance",
            entry.value.lum,
            entry.default.lum,
            (-1.0, 1.0),
            0.0,
            Unit::None,
            width,
        ))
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
                    if d.clicks >= 2 {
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
                    // Save starting puck state without jumping: a plain tap does nothing.
                    s.wheel_drag = live_wheel(s);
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

fn circle(center: [f32; 2], radius: f32) -> Vec<[f32; 2]> {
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

// ── curve editor ────────────────────────────────────────────────────

/// An interactive tone curve: drag existing points, drag empty graph space to add and position
/// a point, drag a point off the graph or double-tap an added point to remove it, and
/// double-tap empty graph space (or a 2-point curve) to reset to the schema default. A single
/// tap without dragging never mutates the curve, so double-tap leaves no intermediate value.
pub(crate) fn curve(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: &Curve,
    default: &Curve,
    periodic: bool,
    width: f32,
) -> El {
    let t = tok::theme(true);
    let height = (width * 0.7).clamp(150.0, 230.0);
    let path = path.to_vec();
    let default = default.clone();
    let key = param_key(id, &path);
    let draw_curve = value.clone();
    let canvas = canvas_with(move |[w, h], _| curve_shape(&draw_curve, periodic, [w, h]))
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
                        if let Some(i) = hit
                            && c.points.len() > 2
                        {
                            c.points.remove(i);
                            set_param_value(s, id, &path, ParamValue::Curve(c), Quality::Final);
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
                    d.data =
                        nearest_curve_point(&c, d.x, d.y, rect, HIT_R).map_or(-1.0, |i| i as f32);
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
                        let (x, y) = curve_local_value(d.x, d.y, rect);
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
                        let i = d.data as usize;
                        if d.x < rect[0] - 4.0
                            || d.y < rect[1] - 4.0
                            || d.x > rect[0] + rect[2] + 4.0
                            || d.y > rect[1] + rect[3] + 4.0
                        {
                            if c.points.len() > 2 && i < c.points.len() {
                                c.points.remove(i);
                                set_param_value(s, id, &path, ParamValue::Curve(c), Quality::Final);
                            } else {
                                s.render(Quality::Final);
                            }
                        } else {
                            let mut edit = CurveEdit {
                                state: s,
                                id,
                                path: &path,
                                rect,
                                quality: Quality::Final,
                            };
                            set_curve_point(&mut edit, &mut c, i, d.x, d.y);
                        }
                    }
                    d.data = 0.0;
                }
            }
        });
    col()
        .w_full()
        .gap(6.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    text(label.to_string())
                        .font(type_::SECTION)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!("{} points", value.points.len()))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                ),
        )
        .child(canvas)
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
    /// Interactive while a point is dragged; Final for the release.
    quality: Quality,
}

fn set_curve_point(edit: &mut CurveEdit<'_>, c: &mut Curve, i: usize, x: f32, y: f32) {
    if let Some(p) = c.points.get_mut(i) {
        let (vx, vy) = curve_local_value(x, y, edit.rect);
        p.x = vx;
        p.y = vy;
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
pub(crate) fn curve_local_value(x: f32, y: f32, rect: [f32; 4]) -> (f32, f32) {
    let vx = ((x - rect[0]) / rect[2]).clamp(0.0, 1.0);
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

fn curve_shape(c: &Curve, periodic: bool, [w, h]: [f32; 2]) -> Shape {
    let t = tok::theme(true);
    let rect = curve_graph_rect(w, h);
    let mut s = Shape::new().rounded_rect(rect, 8.0, t.bg);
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
    // Identity guide.
    s = s.line(
        [rect[0], rect[1] + rect[3]],
        [rect[0] + rect[2], rect[1]],
        1.0,
        LineCap::Butt,
        t.separator,
    );
    let samples: Vec<[f32; 2]> = (0..=128)
        .map(|i| {
            let x = i as f32 / 128.0;
            let y = c.eval(x, periodic).clamp(0.0, 1.0);
            curve_value_local(x, y, rect)
        })
        .collect();
    s = s.stroke(samples, 2.0, t.text);
    for p in &c.points {
        let at = curve_value_local(p.x, p.y, rect);
        s = s
            .fill(disc(at, HANDLE_R + 1.0), Color::BLACK.alpha(0.45))
            .fill(disc(at, HANDLE_R), Color::WHITE)
            .fill(disc(at, HANDLE_R - 3.0), t.bg);
    }
    s
}

// ── range ───────────────────────────────────────────────────────────

/// One bar with low and high handles plus a feather slider, instead of three unrelated sliders.
/// Dragging anywhere moves the nearest handle relatively; a single tap steps the nearest
/// handle by 1 % of the bar (left of it down, right up; a tap on the handle does nothing);
/// double-tapping anywhere restores the range's schema default (lo, hi and feather).
pub(crate) fn range(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: RangeVal,
    default: RangeVal,
    width: f32,
) -> El {
    let t = tok::theme(true);
    let key = param_key(id, path);
    let bar_path = path.to_vec();
    let bar = el()
        .key(format!("{key}-bar"))
        .size(width, 44.0)
        .role("slider")
        .label(format!("{label} range"))
        .touch_drag_axis(true)
        .shape_with(move |[w, _], _| range_shape(value, [w, 44.0]))
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let Some(ParamValue::Range(mut r)) = current_value(s, id, &bar_path).cloned() else {
                return;
            };
            let track = range_track(d.w);
            let span = (track.1 - track.0).max(1.0);
            match d.phase {
                Phase::Down => {
                    s.drag_moved.remove(&key);
                    if d.clicks >= 2 {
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
                    // Encode handle index in sign and starting value + 1.0 in magnitude:
                    // lo -> +(lo + 1.0), hi -> -(hi + 1.0). Never mutates on Down.
                    let h = nearest_range_handle(r, d.x, track);
                    d.data = if h == 0 { r.lo + 1.0 } else { -(r.hi + 1.0) };
                }
                Phase::Move => {
                    if d.data.is_nan() || d.data == 0.0 {
                        return;
                    }
                    let is_lo = d.data > 0.0;
                    let start = d.data.abs() - 1.0;
                    let cur = if is_lo { r.lo } else { r.hi };
                    let moved = s.drag_moved.contains(&key) || (cur - start).abs() > 1e-6;
                    if d.dx.abs() < DRAG_SLOP && !moved {
                        return;
                    }
                    if d.dx.abs() >= DRAG_SLOP {
                        s.drag_moved.insert(key.clone());
                    }
                    let v = (start + d.dx / span).clamp(0.0, 1.0);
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
                    let dragged = s.drag_moved.remove(&key) || d.dx.abs() >= DRAG_SLOP;
                    let moved = (cur - start).abs() > 1e-6;
                    if d.cancelled() {
                        if moved {
                            if is_lo {
                                r.lo = start.min(r.hi);
                            } else {
                                r.hi = start.max(r.lo);
                            }
                            set_param_value(s, id, &bar_path, ParamValue::Range(r), Quality::Final);
                        }
                        return;
                    }
                    if !dragged {
                        // A single tap steps the nearest handle; on its handle, nothing.
                        let handle_x = track.0 + start * span;
                        if (d.x - handle_x).abs() <= HANDLE_R {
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
                    let v = (start + d.dx / span).clamp(0.0, 1.0);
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
        .gap(6.0)
        .child(
            row()
                .w_full()
                .justify_between()
                .child(
                    text(label.to_string())
                        .font(type_::SECTION)
                        .color(t.text_secondary),
                )
                .child(
                    text(format!("{:.2} – {:.2}", value.lo, value.hi))
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                ),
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
        ))
}

/// The usable track inside a range bar of width `w`.
pub(crate) fn range_track(w: f32) -> (f32, f32) {
    (TRACK_PAD, (w - TRACK_PAD).max(TRACK_PAD + 1.0))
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
    let bar = 8.0;
    let lo = x0 + v.lo * span;
    let hi = x0 + v.hi * span;
    let feather = (v.feather.clamp(0.0, 0.5) * span).min((hi - lo) * 0.5);
    let mut s = Shape::new()
        .rounded_rect([x0, mid - bar * 0.5, span, bar], bar * 0.5, t.control_track)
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
            .fill(disc([at, mid], HANDLE_R + 1.0), Color::BLACK.alpha(0.45))
            .fill(disc([at, mid], HANDLE_R), Color::WHITE);
    }
    s
}

// ── colour ──────────────────────────────────────────────────────────

/// A swatch, hex code and HSV square: the colour control a photo editor uses, replacing three
/// channel sliders. Values are working-space linear RGB, converted for the sRGB picker.
pub(crate) fn color(
    k: &Kit,
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: [f32; 3],
    default: [f32; 3],
    width: f32,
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
        .size(width, (width * 0.55).clamp(120.0, 180.0))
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
                .child(
                    el().key(format!("{}-reset", param_key(id, path)))
                        .size(52.0, 30.0)
                        .radius(8.0)
                        .center()
                        .fill(t.control_off)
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

/// A 3×3 matrix of drag cells: drag horizontally to change a coefficient, double-tap to reset
/// the whole matrix. Each cell is labelled by its output and input channel.
pub(crate) fn matrix3(
    id: InstanceId,
    path: &[Seg],
    label: &str,
    value: Mat3,
    default: Mat3,
    width: f32,
) -> El {
    let t = tok::theme(true);
    let gap = 6.0;
    let cell_w = ((width - gap * 3.0) / 3.0).max(40.0);
    let mut grid = col().gap(gap);
    for row_i in 0..3 {
        let mut r = row().gap(gap).center_y().child(
            text(["R", "G", "B"][row_i])
                .font(type_::LABEL)
                .color(t.text_secondary)
                .w(14.0),
        );
        for col_i in 0..3 {
            let v = value.0[row_i][col_i] as f32;
            let comp = row_i * 3 + col_i;
            let cell_path = path.to_vec();
            let name = format!(
                "{} from {}",
                ["Red", "Green", "Blue"][row_i],
                ["red", "green", "blue"][col_i]
            );
            let cell = el()
                .key(format!("{}-{comp}", param_key(id, path)))
                .size(cell_w, 34.0)
                .radius(7.0)
                .center()
                .fill(t.control_off)
                .role("slider")
                .label(name)
                .child(text(format!("{v:+.2}")).font(type_::LABEL).color(t.text))
                .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                    let Some(ParamValue::Matrix3(mut m)) =
                        current_value(s, id, &cell_path).cloned()
                    else {
                        return;
                    };
                    match d.phase {
                        Phase::Down => {
                            if d.clicks >= 2 {
                                set_param_value(
                                    s,
                                    id,
                                    &cell_path,
                                    ParamValue::Matrix3(default),
                                    Quality::Final,
                                );
                                d.data = f32::NAN;
                                return;
                            }
                            d.data = m.0[row_i][col_i] as f32;
                        }
                        Phase::Move => {
                            if d.data.is_nan() {
                                return;
                            }
                            let cur = m.0[row_i][col_i] as f32;
                            let moved = (cur - d.data).abs() > 1e-6;
                            if d.dx.abs() < DRAG_SLOP && !moved {
                                return;
                            }
                            let next = (d.data + d.dx * 0.01).clamp(-2.0, 2.0);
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
                            let moved = (cur - d.data).abs() > 1e-6;
                            if d.cancelled() {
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
                            }
                            if d.dx.abs() < DRAG_SLOP && !moved {
                                // Single tap leaves the matrix untouched.
                                return;
                            }
                            let next = (d.data + d.dx * 0.01).clamp(-2.0, 2.0);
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
    let mut c = col().w_full().gap(8.0);
    c = c.child(
        row()
            .w_full()
            .justify_between()
            .child(
                text(label.to_string())
                    .font(type_::SECTION)
                    .color(t.text_secondary),
            )
            .child(
                text("drag · double-tap resets")
                    .font(type_::LABEL)
                    .color(t.text_secondary),
            ),
    );
    c.child(grid)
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

/// A transparent overlay over the preview image with draggable Point/Rect handles.
/// Handles map through `zoom`'s displayed image rectangle so they stay aligned when zoomed
/// or panned. Presses that miss all handles delegate to photo zoom/pan gestures.
/// `specs` are the parameters the panel shows (the open tab), so only their handles appear.
pub(crate) fn on_canvas(
    inst: &Instance,
    def: &ToolDef,
    specs: &[ParamSpec],
    frame: Rect,
    aspect: f32,
    zoom: ZoomView,
    hide_visuals: bool,
) -> Option<El> {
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
    let tool_ctx = Ctx {
        scale: 1.0,
        source_size: Size::new(1, 1),
        frame,
    };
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
    Some(
        el().key(format!("on-canvas-{}", id.0))
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .shape_with(move |[w, h], _| {
                if hide_visuals {
                    Shape::new()
                } else {
                    targets_shape(&draw, [w, h], aspect, display_frame, &zoom, is_geom_crop)
                }
            })
            .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                let img = s.zoom.image_rect(d.w, d.h, aspect);
                match d.phase {
                    Phase::Down => {
                        let hits = handle_hits(&drag_targets, display_frame, img);
                        let Some(hit_idx) = nearest_hit(&hits, d.x, d.y) else {
                            // Missed all handles: delegate to photo pan / double-tap / hold.
                            d.data = -1.0;
                            crate::handle_photo_drag(s, d, aspect, tx);
                            return;
                        };
                        // Pressing a handle breaks any pending photo double-tap / Original hold.
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        let hit = &hits[hit_idx];
                        let Some(target) = drag_targets.get(hit.target) else {
                            d.data = 0.0;
                            return;
                        };
                        if d.clicks >= 2 {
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
                            drag_point(&cd, d.dx, d.dy, display_frame, cd.img).and_then(|p| {
                                apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx)
                            })
                        } else {
                            apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img)
                        };
                        if let Some(new) = new {
                            tx.instant();
                            set_param_value(s, id, &target.path, new, Quality::Interactive);
                        }
                    }
                    Phase::Up => {
                        if d.data == -2.0 {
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
                        if cd.instance != id {
                            return;
                        }
                        let Some(target) = drag_targets.get(cd.target) else {
                            return;
                        };
                        let moved = current_value(s, id, &target.path) != Some(&cd.start_val);
                        if d.cancelled() {
                            if moved {
                                set_param_value(s, id, &target.path, cd.start_val, Quality::Final);
                            }
                            return;
                        }
                        if d.dx.hypot(d.dy) < DRAG_SLOP && !moved {
                            // Single tap on a handle leaves it untouched.
                            return;
                        }
                        let new = if matches!(target.kind, TargetKind::Rect)
                            && let Some(cb) = &drag_cb
                        {
                            drag_point(&cd, d.dx, d.dy, display_frame, cd.img).and_then(|p| {
                                apply_geometry_crop_drag(s, id, &cd, p, cb, &tool_ctx)
                            })
                        } else {
                            apply_handle_drag(target.kind, &cd, d.dx, d.dy, display_frame, cd.img)
                        };
                        if let Some(new) = new {
                            set_param_value(s, id, &target.path, new, Quality::Final);
                        }
                    }
                }
            })
            .a11y_hidden(),
    )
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

/// Draws the handles; with `dim_outside` (a crop box), the image outside each Rect is
/// darkened so the kept part stands out.
fn targets_shape(
    targets: &[Target],
    [w, h]: [f32; 2],
    aspect: f32,
    frame: Rect,
    zoom: &ZoomView,
    dim_outside: bool,
) -> Shape {
    let img = zoom.image_rect(w, h, aspect);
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
        for (_, p) in target.handles(frame, img) {
            let at = image_to_local(p, frame, img);
            s = s
                .fill(disc(at, HANDLE_R + 1.0), Color::BLACK.alpha(0.5))
                .fill(disc(at, HANDLE_R), Color::WHITE)
                .fill(disc(at, HANDLE_R - 3.0), tok::accent(0, true));
        }
    }
    s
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
