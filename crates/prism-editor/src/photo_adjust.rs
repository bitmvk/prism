//! Drag on the photo to adjust the open tool, like Snapseed. While a tool panel with float
//! sliders is open, a one-finger drag that goes vertical picks the active slider (a list of
//! the tool's sliders shows over the photo, the active one highlighted), and one that goes
//! horizontal changes the active slider's value (shown centred over the photo); two fingers
//! still pan and zoom. Picking and changing are separate drags (lift in between), and the
//! direction is decided after [`AXIS_TRAVEL`] points, not from the first jittery sample. Each
//! value drag is one undo step, ended when the finger lifts. A second finger is ignored until
//! both lift (the photo drops its two-finger handlers while adjusting); a drag cancelled any
//! other way keeps the value reached, and undo mid-drag discards it.
//! [`PhotoDrag::AdjustWhenNotZoomed`] keeps one-finger pans once zoomed in.
//!
//! Every float slider takes part unless its schema says `gesture = false` (or its tool does).
//! Curves, wheels, points, lists, rects, crop, guides, masks and the eyedropper never do, and
//! the gesture is off while an on-canvas interaction owns the photo (drawing a new guide, a
//! crop box) or the controls are hidden. With guides shown, a drag off their handles adjusts.
//! A vertical drag picks like a scroll: the finger going up moves the pick down the list.

use crate::settings::PhotoDrag;
use crate::{
    PanelView, Quality, Seg, State, active_tab, crop_view, current_scalar, eyedropper,
    has_canvas_targets, panel_view, seg_path, set_param, slider_text,
    visible_specs,
};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamSpec, Unit};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, Direction, Drag, El, Phase, Shadow, Tx, col, el, row, text};

/// Vertical travel (points) that moves the pick one slider.
pub(crate) const PICK_STEP: f32 = 28.0;
/// The most sliders the pick list shows at once, around the active one.
const PICK_ROWS: usize = 9;
/// Travel (points) after which a drag's direction is decided.
pub(crate) const AXIS_TRAVEL: f32 = 20.0;
/// How much more vertical than horizontal a drag must be to pick rather than change.
const PICK_DOMINANCE: f32 = 1.5;

/// One slider the drag can adjust.
#[derive(Clone, Debug)]
struct Slider {
    path: Vec<Seg>,
    label: String,
    range: (f32, f32),
    unit: Unit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    /// Picking the active slider.
    Pick,
    /// Changing the active slider's value.
    Value,
}

/// A drag under way.
#[derive(Clone, Debug)]
struct Gesture {
    id: InstanceId,
    sliders: Vec<Slider>,
    /// The active slider when the drag started, and now.
    start: usize,
    active: usize,
    /// `None` until the drag has travelled [`AXIS_TRAVEL`].
    axis: Option<Axis>,
    /// Pointer travel `(dx, dy)` when the axis was decided: a pick counts rows from there.
    origin: [f32; 2],
    /// The active slider's value when the drag started.
    start_value: f32,
}

/// The photo drag's state: the drag under way, and the slider each tool last picked.
#[derive(Default)]
pub(crate) struct PhotoAdjust {
    gesture: Option<Gesture>,
    /// The last picked slider (its dotted path) of the last tool adjusted.
    pick: Option<(InstanceId, String)>,
}

impl PhotoAdjust {
    /// A drag is adjusting the photo's tool.
    pub(crate) fn active(&self) -> bool {
        self.gesture.is_some()
    }

    /// Forgets the drag under way (its edits stay).
    pub(crate) fn clear(&mut self) {
        self.gesture = None;
    }

    /// Forgets the drag and the remembered pick (a new photo).
    pub(crate) fn reset(&mut self) {
        *self = Self::default();
    }
}

/// The sliders of `specs` that take part, in panel order: floats, also inside structs
/// (Tone's sections, a tab's fields), never inside lists.
fn collect(specs: &[ParamSpec], base: &[Seg], out: &mut Vec<Slider>) {
    for spec in specs.iter().filter(|p| !p.hidden && p.gesture) {
        let mut path = base.to_vec();
        path.push(Seg::Key(spec.key.clone()));
        match &spec.kind {
            ParamKind::Float { min, max, unit, .. } => out.push(Slider {
                path,
                label: spec.label.clone(),
                range: (*min, *max),
                unit: *unit,
            }),
            ParamKind::Struct { fields } => collect(fields, &path, out),
            _ => {}
        }
    }
}

/// The open tool and its sliders when a one-finger drag on the photo adjusts it now.
fn target(s: &State) -> Option<(InstanceId, Vec<Slider>)> {
    if s.chrome_hidden
        || s.masks.layer_selected()
        || eyedropper::any_armed(s)
        || crop_view(s).is_some()
        || (s.settings.photo_drag == PhotoDrag::AdjustWhenNotZoomed && s.zoom.is_zoomed())
    {
        return None;
    }
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let inst = s.find_instance(id)?;
    let def = s.engine.as_ref()?.registry().tool(&inst.tool)?;
    let specs = visible_specs(s, id, def);
    // Guided Upright keeps the Geometry tab's drags only while Add guide is armed (a drag
    // draws a guide); otherwise a drag that misses every guide handle reaches here through
    // the guide canvas's photo drag and adjusts.
    let drawing_guide = active_tab(s, id, def).is_some_and(|t| t.key == "geometry")
        && s.guided_open == Some(id)
        && s.guide_armed;
    if !def.gesture || has_canvas_targets(specs) || drawing_guide {
        return None;
    }
    let mut sliders = Vec::new();
    collect(specs, &[], &mut sliders);
    (!sliders.is_empty()).then_some((id, sliders))
}

/// Starts adjusting when a one-finger drag on the photo crossed the touch slop and the open
/// tool takes part, in the phone layout; true when it did (the drag no longer pans). Its
/// direction is decided later.
pub(crate) fn start(s: &mut State) -> bool {
    if !s.phone() {
        return false;
    }
    let Some((id, sliders)) = target(s) else {
        return false;
    };
    let picked = s
        .photo_adjust
        .pick
        .as_ref()
        .filter(|(pid, _)| *pid == id)
        .and_then(|(_, p)| sliders.iter().position(|x| seg_path(&x.path) == *p))
        .unwrap_or(0);
    let start_value = current_value(s, id, &sliders[picked]);
    s.photo_adjust.gesture = Some(Gesture {
        id,
        sliders,
        start: picked,
        active: picked,
        axis: None,
        origin: [0.0, 0.0],
        start_value,
    });
    true
}

fn current_value(s: &State, id: InstanceId, slider: &Slider) -> f32 {
    current_scalar(s, id, &slider.path).unwrap_or(slider.range.0)
}

/// The value `dx` points of travel across a `width` point wide stage give: the whole range
/// over the stage's width.
fn value_at(g: &Gesture, dx: f32, width: f32) -> f32 {
    let (lo, hi) = g.sliders[g.active].range;
    (g.start_value + dx / width.max(1.0) * (hi - lo)).clamp(lo, hi)
}

/// Horizontal travel in the reading direction: right-to-left layouts flip it, as sliders do.
fn forward_dx(d: &Drag) -> f32 {
    if d.direction() == Direction::Rtl {
        -d.dx
    } else {
        d.dx
    }
}

/// Follows the adjusting drag `d` on the photo.
pub(crate) fn drag(s: &mut State, d: &Drag, tx: &mut Tx) {
    let Some(mut g) = s.photo_adjust.gesture.take() else {
        return;
    };
    let dx = forward_dx(d);
    match d.phase {
        Phase::Down => {}
        Phase::Move => {
            if g.axis.is_none() && dx.hypot(d.dy) >= AXIS_TRAVEL {
                g.axis = Some(if d.dy.abs() > PICK_DOMINANCE * dx.abs() {
                    Axis::Pick
                } else {
                    Axis::Value
                });
                // Travel counts from the decision point, a fixed distance from the start
                // whatever the input's sample spacing.
                g.origin = [
                    dx.clamp(-AXIS_TRAVEL, AXIS_TRAVEL),
                    d.dy.clamp(-AXIS_TRAVEL, AXIS_TRAVEL),
                ];
                tx.instant();
            }
            match g.axis {
                None => {}
                Some(Axis::Pick) => {
                    let n = g.sliders.len() as isize;
                    // Inverted like a scroll: the finger going up moves the pick down the
                    // list (the list scrolls up under it).
                    let rows = ((g.origin[1] - d.dy) / PICK_STEP).trunc() as isize;
                    let to = (g.start as isize + rows).clamp(0, n - 1) as usize;
                    if to != g.active {
                        g.active = to;
                        g.start_value = current_value(s, g.id, &g.sliders[to]);
                        tx.instant();
                    }
                }
                Some(Axis::Value) => {
                    let next = value_at(&g, dx - g.origin[0], d.w);
                    if (next - current_value(s, g.id, &g.sliders[g.active])).abs() > 1e-6 {
                        tx.instant();
                        set_param(
                            s,
                            g.id,
                            &g.sliders[g.active].path,
                            next,
                            Quality::Interactive,
                        );
                    }
                }
            }
            s.photo_adjust.gesture = Some(g);
        }
        Phase::Up => {
            tx.instant();
            // A cancelled drag (focus loss, a modal) keeps the value it reached.
            let next = if d.cancelled() {
                None
            } else {
                Some(value_at(&g, dx - g.origin[0], d.w))
            };
            finish(s, g, next);
        }
    }
}

/// Ends a drag under way, keeping the value it reached (a desktop zoom or pan that arrived
/// before the photo dropped its two-finger handlers).
pub(crate) fn end(s: &mut State) {
    if let Some(g) = s.photo_adjust.gesture.take() {
        finish(s, g, None);
    }
}

/// Ends drag `g` at `value` (`None`: where it is now), remembering its slider. A value drag
/// always sends a final edit, even back where it started, so its undo step closes at once.
fn finish(s: &mut State, g: Gesture, value: Option<f32>) {
    let slider = &g.sliders[g.active];
    s.photo_adjust.pick = Some((g.id, seg_path(&slider.path)));
    if g.axis == Some(Axis::Value) {
        let v = value.unwrap_or_else(|| current_value(s, g.id, slider));
        set_param(s, g.id, &slider.path, v, Quality::Final);
    }
}

/// What shows over the photo while adjusting: the list of sliders while picking, the active
/// slider's value while changing it.
pub(crate) fn overlay(s: &State) -> Option<El> {
    let g = s.photo_adjust.gesture.as_ref()?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let value_text = |i: usize| {
        let sl = &g.sliders[i];
        slider_text(current_value(s, g.id, sl), sl.unit, sl.range, 0.0)
    };
    let card = |key: &str| {
        col()
            .key(key.to_string())
            .px(14.0)
            .py(8.0)
            .radius(14.0)
            .fill(t.card.alpha(0.88))
            .border(1.0, t.card_border)
            .box_shadow(Shadow {
                blur: 10.0,
                y: 3.0,
                color: Color::BLACK.alpha(0.4),
                ..Shadow::default()
            })
    };
    let content = match g.axis? {
        Axis::Pick => {
            let n = g.sliders.len();
            let first = g
                .active
                .saturating_sub(PICK_ROWS / 2)
                .min(n.saturating_sub(PICK_ROWS));
            let mut list = card("adjust-pick").gap(2.0);
            for i in first..(first + PICK_ROWS).min(n) {
                let on = i == g.active;
                list = list.child(
                    row()
                        .key(format!("adjust-pick-{i}"))
                        .w(220.0)
                        .h(26.0)
                        .px(8.0)
                        .radius(8.0)
                        .center_y()
                        .fill(if on { accent } else { Color::TRANSPARENT })
                        .child(
                            text(g.sliders[i].label.clone())
                                .font(if on {
                                    TextStyle::new(13.0, 600.0)
                                } else {
                                    type_::LABEL
                                })
                                .color(if on { Color::WHITE } else { t.text_secondary })
                                .grow(1.0)
                                .truncate(),
                        )
                        .child(
                            text(value_text(i))
                                .font(type_::LABEL)
                                .color(if on { Color::WHITE } else { t.text_secondary })
                                .nowrap(),
                        ),
                );
            }
            list
        }
        Axis::Value => card("adjust-value").items_center().gap(2.0).child(
            row()
                .gap(10.0)
                .center_y()
                .child(
                    text(g.sliders[g.active].label.clone())
                        .font(TextStyle::new(14.0, 500.0))
                        .color(t.text_secondary)
                        .nowrap(),
                )
                .child(
                    text(value_text(g.active))
                        .key("adjust-value-text")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(t.text)
                        .nowrap(),
                ),
        ),
    };
    Some(
        el().key("adjust-overlay")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .center()
            .paint_order(20)
            .a11y_hidden()
            .child(content),
    )
}

#[cfg(test)]
#[path = "photo_adjust_tests.rs"]
mod tests;
