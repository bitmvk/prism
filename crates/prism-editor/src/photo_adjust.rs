use crate::document::{Progress};
use crate::photo_gesture::PhotoGesture;
use crate::settings::PhotoDrag;
use crate::{
    PanelView, Field, State, child, guides_tab_open, crop_view, current_scalar, eyedropper,
    has_canvas_targets, panel_view, set_param, slider_text,
    visible_specs,
};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamUnit};
use rune::tok::{self, TextStyle, type_};
use rune::{Color, Direction, Drag, El, Phase, Shadow, Tx, col, el, row, text};

pub(crate) const PICK_STEP_PT: f32 = 28.0;
const PICK_ROWS: usize = 9;
pub(crate) const AXIS_TRAVEL_PT: f32 = 20.0;
const PICK_DOMINANCE: f32 = 1.5;

#[derive(Clone, Debug, PartialEq)]
struct Slider {
    path: Field,
    label: String,
    range: (f32, f32),
    unit: ParamUnit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis {
    Pick,
    Value,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct AdjustDrag {
    id: InstanceId,
    sliders: Vec<Slider>,
    start_slider: usize,
    active: usize,
    axis: Option<Axis>,
    travel_at_axis_decision: [f32; 2],
    start_value: f32,
}

#[derive(Default)]
pub(crate) struct PhotoAdjust {
    pick: Option<(InstanceId, String)>,
}

pub(crate) fn active(s: &State) -> bool {
    adjust_drag(s).is_some()
}

fn adjust_drag(s: &State) -> Option<&AdjustDrag> {
    match &s.session.drags.photo {
        Some(PhotoGesture::Adjust(g)) => Some(g),
        _ => None,
    }
}

fn take_the_adjust_drag(s: &mut State) -> Option<AdjustDrag> {
    match s.session.drags.photo.take() {
        Some(PhotoGesture::Adjust(g)) => {
            s.session.drags.photo = Some(PhotoGesture::Tap { pans_from: None });
            Some(g)
        }
        other => {
            s.session.drags.photo = other;
            None
        }
    }
}

pub(crate) fn clear(s: &mut State) {
    take_the_adjust_drag(s);
}

pub(crate) fn reset(s: &mut State) {
    clear(s);
    s.photo_adjust = PhotoAdjust::default();
}

fn collect(specs: &[ParamSpec], base: Option<&ParamPath>, out: &mut Vec<Slider>) {
    for spec in specs.iter().filter(|p| !p.hidden && p.gesture) {
        let path = child(base, &spec.key);
        match &spec.kind {
            ParamKind::Float { min, max, unit, .. } => out.push(Slider {
                path: Field::param(path),
                label: spec.label.clone(),
                range: (*min, *max),
                unit: *unit,
            }),
            ParamKind::Struct { fields } => collect(fields, Some(&path), out),
            _ => {}
        }
    }
}

fn target(s: &State) -> Option<(InstanceId, Vec<Slider>)> {
    if s.session.stage.chrome_hidden
        || s.masks.layer_selected()
        || eyedropper::any_armed(s)
        || crop_view(s).is_some()
        || (s.settings.photo_drag == PhotoDrag::AdjustWhenNotZoomed && s.zoom().is_zoomed())
    {
        return None;
    }
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let inst = s.find_instance(id)?;
    let def = s.engine.get()?.registry().tool(inst.tool())?;
    let specs = visible_specs(s, id, def);
    let drawing_guide = guides_tab_open(s, id, def)
        && s.session.guides.open_instance() == Some(id)
        && s.session.guides.armed();
    if !def.gesture || has_canvas_targets(specs) || drawing_guide {
        return None;
    }
    let mut sliders = Vec::new();
    collect(specs, None, &mut sliders);
    (!sliders.is_empty()).then_some((id, sliders))
}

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
        .and_then(|(_, p)| sliders.iter().position(|x| x.path.to_string() == *p))
        .unwrap_or(0);
    let start_value = current_value(s, id, &sliders[picked]);
    s.session.drags.photo = Some(PhotoGesture::Adjust(AdjustDrag {
        id,
        sliders,
        start_slider: picked,
        active: picked,
        axis: None,
        travel_at_axis_decision: [0.0, 0.0],
        start_value,
    }));
    true
}

fn current_value(s: &State, id: InstanceId, slider: &Slider) -> f32 {
    current_scalar(s, id, &slider.path).unwrap_or(slider.range.0)
}

fn value_at(g: &AdjustDrag, dx: f32, width: f32) -> f32 {
    let (lo, hi) = g.sliders[g.active].range;
    (g.start_value + dx / width.max(1.0) * (hi - lo)).clamp(lo, hi)
}

fn forward_dx(d: &Drag) -> f32 {
    if d.direction() == Direction::Rtl {
        -d.dx
    } else {
        d.dx
    }
}

pub(crate) fn drag(s: &mut State, d: &Drag, tx: &mut Tx) {
    let Some(mut g) = take_the_adjust_drag(s) else {
        return;
    };
    let dx = forward_dx(d);
    match d.phase {
        Phase::Down => {}
        Phase::Move => {
            if g.axis.is_none() && dx.hypot(d.dy) >= AXIS_TRAVEL_PT {
                g.axis = Some(if d.dy.abs() > PICK_DOMINANCE * dx.abs() {
                    Axis::Pick
                } else {
                    Axis::Value
                });
                g.travel_at_axis_decision = [
                    dx.clamp(-AXIS_TRAVEL_PT, AXIS_TRAVEL_PT),
                    d.dy.clamp(-AXIS_TRAVEL_PT, AXIS_TRAVEL_PT),
                ];
                tx.instant();
            }
            match g.axis {
                None => {}
                Some(Axis::Pick) => {
                    let n = g.sliders.len() as isize;
                    let rows = ((g.travel_at_axis_decision[1] - d.dy) / PICK_STEP_PT).trunc() as isize;
                    let to = (g.start_slider as isize + rows).clamp(0, n - 1) as usize;
                    if to != g.active {
                        g.active = to;
                        g.start_value = current_value(s, g.id, &g.sliders[to]);
                        tx.instant();
                    }
                }
                Some(Axis::Value) => {
                    let next = value_at(&g, dx - g.travel_at_axis_decision[0], d.w);
                    if (next - current_value(s, g.id, &g.sliders[g.active])).abs() > 1e-6 {
                        tx.instant();
                        set_param(
                            s,
                            g.id,
                            &g.sliders[g.active].path,
                            next,
                            Progress::GestureStep,
                        );
                    }
                }
            }
            s.session.drags.photo = Some(PhotoGesture::Adjust(g));
        }
        Phase::Up => {
            tx.instant();
            let next = if d.cancelled() {
                None
            } else {
                Some(value_at(&g, dx - g.travel_at_axis_decision[0], d.w))
            };
            finish(s, g, next);
        }
    }
}

pub(crate) fn end(s: &mut State) {
    if let Some(g) = take_the_adjust_drag(s) {
        finish(s, g, None);
    }
}

fn finish(s: &mut State, g: AdjustDrag, value: Option<f32>) {
    let slider = &g.sliders[g.active];
    s.photo_adjust.pick = Some((g.id, slider.path.to_string()));
    if g.axis == Some(Axis::Value) {
        let v = value.unwrap_or_else(|| current_value(s, g.id, slider));
        set_param(s, g.id, &slider.path, v, Progress::Completed);
    }
}

pub(crate) fn overlay(s: &State) -> Option<El> {
    let g = adjust_drag(s)?;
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
