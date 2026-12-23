use super::{
    Changes, ColorBands, ColorDragging, HslTrackKind, Shift, Touched, TouchedColor, keys,
    shift_the_touched_color, turn_off, turn_on,
};
use crate::document::Progress;
use crate::ramp_bakes::Ramp;
use crate::tool_panel::Ctl;
use crate::widgets::{self, BAND_CELL_H, BAND_DISC_D, DRAG_SLOP};
use crate::{ButtonFeel, IntoButton, State, UiIcon, icon, type_};
use prism_core::Params;
use prism_core::edit::InstanceId;
use rune::{Color, Drag, El, Phase, Pixels, Shape, TextStyle, Tx, col, el, row, text, tok};

const GAP: f32 = 12.0;
const ABOVE: f32 = 6.0;
const FIELD_MAX_W: f32 = 174.0;
const FIELD_MIN_W: f32 = 110.0;
const FIELD_MAX_H: f32 = 146.0;
const FIELD_MIN_H: f32 = 96.0;
const STRIP_W: f32 = 26.0;
const VALUES_MIN_W: f32 = 140.0;
const RADIUS: f32 = 12.0;
const HANDLE_R: f32 = 11.0;
const HANDLE_FROM_THE_EDGE: f32 = 13.0;
const VALUE_W: f32 = 38.0;
const VALUE_ROW_H: f32 = 21.0;
const SMALL: TextStyle = TextStyle::new(12.0, 500.0);

pub(crate) fn button(ctl: &Ctl) -> El {
    const LABEL: &str = "Change colors by dragging on the photo";
    let (s, id) = (ctl.state, ctl.id);
    let t = tok::theme(true);
    let on = s.session.picks.color_dragging(id).is_some();
    let accent = tok::accent(0, true);
    let face = el()
        .size(BAND_DISC_D + 4.0, BAND_DISC_D)
        .radius(8.0)
        .center()
        .fill(if on { accent } else { t.control_off })
        .border(1.0, if on { accent } else { t.card_border })
        .a11y_hidden()
        .child(icon(s, UiIcon::DragColor, 18.0));
    row()
        .h(BAND_CELL_H)
        .center()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .into_button(keys::button(id), LABEL, ButtonFeel::Plain)
        .help(LABEL)
        .selected(on)
        .el()
        .child(face)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            if !turn_off(s) {
                turn_on(s, id);
            }
        })
}

struct Shown<'a> {
    bands: &'a ColorBands,
    params: &'a Params,
    color: &'a TouchedColor,
}

impl Shown<'_> {
    fn share_of_the_range(&self, part: HslTrackKind) -> f32 {
        let (_, most) = self.bands.part(part).range;
        self.bands.value_of_the_color(self.params, self.color, part) / most
    }
}

pub(crate) fn rows(ctl: &Ctl, bands: &ColorBands, dragging: &ColorDragging) -> El {
    let (s, id) = (ctl.state, ctl.id);
    let shown = (dragging.color())
        .zip(s.find_instance(id))
        .map(|(color, inst)| Shown {
            bands,
            params: inst.params(),
            color,
        });
    let field_h = (crate::panel_room(s) - BAND_CELL_H - ABOVE).clamp(FIELD_MIN_H, FIELD_MAX_H);
    let beside_the_field = STRIP_W + VALUES_MIN_W + 2.0 * GAP;
    let is_wide = ctl.width >= FIELD_MIN_W + beside_the_field;
    let field_w = match is_wide {
        true => (ctl.width - beside_the_field).min(FIELD_MAX_W),
        false => ctl.width - STRIP_W - GAP,
    };
    let field = match &shown {
        Some(shown) => field(ctl, shown, [field_w, field_h]),
        None => nothing_touched_yet(dragging, [field_w, field_h]),
    };
    let color = row()
        .gap(GAP)
        .child(field)
        .child(luminance_strip(ctl, shown.as_ref(), field_h));
    let values = col()
        .grow(1.0)
        .min_w(0.0)
        .child(what_dragging_changes(id, dragging.changes))
        .children(values(bands, shown.as_ref()));
    let both = match is_wide {
        true => row().gap(GAP),
        false => col().gap(ABOVE),
    };
    both.w_full().pt(ABOVE).child(color).child(values)
}

fn nothing_touched_yet(dragging: &ColorDragging, [w, h]: [f32; 2]) -> El {
    let t = tok::theme(true);
    let message = match dragging.touched {
        Some(Touched::Grey) => ["No color here", "Drag on another spot"],
        _ => ["Drag on a color", "in the photo"],
    };
    let line = |line: &'static str| text(line).font(type_::LABEL).color(t.text).nowrap();
    el().size(w, h)
        .radius(RADIUS)
        .center()
        .fill(t.control_off)
        .child(col().items_center().children(message.map(line)))
}

fn hue_ends(shown: &Shown) -> [f32; 3] {
    [-1.0, 0.0, 1.0].map(|share| shown.bands.hue_moved_by(shown.color, share))
}

fn field_pixels(ctl: &Ctl, shown: &Shown, size: [f32; 2]) -> Pixels {
    let [low, middle, high] = hue_ends(shown).map(f32::round);
    let ramp = Ramp::HueAndSaturation {
        hues: [low, middle, high].map(|hue| hue as i32),
    };
    ctl.state.ramps.get(ramp, px(ctl, size), |w, h| {
        widgets::bake_area(w, h, |x, y| {
            let end = if x < 0.5 { low } else { high };
            let turned = (x * 2.0 - 1.0).abs() * widgets::hue_delta(middle, end);
            let vivid = widgets::oklch_vivid(middle + turned);
            widgets::grey_of(vivid).mix(vivid, 1.0 - y)
        })
    })
}

fn strip_pixels(ctl: &Ctl, shown: &Shown, size: [f32; 2]) -> Pixels {
    let hue = shown.color.hue.round();
    let ramp = Ramp::LuminanceStrip { hue: hue as i32 };
    ctl.state.ramps.get(ramp, px(ctl, size), |w, h| {
        widgets::bake_area(w, h, |_, y| widgets::darker_or_lighter(hue, 1.0 - y))
    })
}

fn px(ctl: &Ctl, size: [f32; 2]) -> [u32; 2] {
    size.map(|pt| (pt * ctl.scale.clamp(0.5, 4.0)).round() as u32)
}

fn field(ctl: &Ctl, shown: &Shown, size: [f32; 2]) -> El {
    let [w, h] = size;
    let id = ctl.id;
    let from = [w * 0.5, h * 0.5];
    let reach = from.map(|half| half - HANDLE_FROM_THE_EDGE);
    let hue = shown.share_of_the_range(HslTrackKind::Hue);
    let saturation = shown.share_of_the_range(HslTrackKind::Sat);
    let at = [from[0] + hue * reach[0], from[1] - saturation * reach[1]];
    let moved_hue = shown.bands.hue_moved_by(shown.color, hue);
    let fill = widgets::oklch_vivid(moved_hue);
    let face = widgets::grey_of(fill).mix(fill, (saturation + 1.0) * 0.5);
    let face_of_the_field = el()
        .size(w, h)
        .radius(RADIUS)
        .pixels(&field_pixels(ctl, shown, size))
        .border(1.0, Color::WHITE.alpha(0.14))
        .a11y_hidden();
    let handle = el()
        .absolute(0.0, 0.0)
        .size(w, h)
        .a11y_hidden()
        .shape_with(move |_, _| {
            let mut ring = widgets::circle(from, 4.0);
            ring.push(ring[0]);
            Shape::new()
                .stroke(vec![from, at], 1.5, Color::WHITE.alpha(0.75))
                .stroke(ring, 1.5, Color::WHITE)
                .fill(widgets::circle(at, HANDLE_R + 1.0), Color::BLACK.alpha(0.3))
                .fill(widgets::circle(at, HANDLE_R), Color::WHITE)
                .fill(widgets::circle(at, HANDLE_R - 3.0), face)
        });
    let field = el()
        .key(keys::field(id))
        .size(w, h)
        .role("slider")
        .label("Hue and saturation of the touched color")
        .child(face_of_the_field)
        .child(handle);
    let parts = &[HslTrackKind::Hue, HslTrackKind::Sat];
    dragged(field, id, keys::field(id), parts, move |[dx, dy]| Shift {
        hue: dx / reach[0] * 100.0,
        saturation: -dy / reach[1] * 100.0,
        luminance: 0.0,
    })
}

fn luminance_strip(ctl: &Ctl, shown: Option<&Shown>, h: f32) -> El {
    let t = tok::theme(true);
    let id = ctl.id;
    let size = [STRIP_W, h];
    let strip = el().size(STRIP_W, h).radius(STRIP_W * 0.5);
    let Some(shown) = shown else {
        return strip.fill(t.control_off).a11y_hidden();
    };
    let reach = h * 0.5 - HANDLE_FROM_THE_EDGE;
    let at = h * 0.5 - shown.share_of_the_range(HslTrackKind::Lum) * reach;
    let face = strip
        .pixels(&strip_pixels(ctl, shown, size))
        .border(1.0, Color::WHITE.alpha(0.14))
        .a11y_hidden();
    let handle = el()
        .absolute(0.0, 0.0)
        .size(STRIP_W, h)
        .a11y_hidden()
        .shape_with(move |[w, h], _| {
            let middle = vec![[3.0, h * 0.5], [w - 3.0, h * 0.5]];
            let at = [w * 0.5, at];
            Shape::new()
                .stroke(middle, 1.0, Color::WHITE.alpha(0.6))
                .fill(widgets::circle(at, HANDLE_R), Color::BLACK.alpha(0.4))
                .fill(widgets::circle(at, HANDLE_R - 1.0), Color::WHITE)
        });
    let strip = el()
        .key(keys::strip(id))
        .size(STRIP_W, h)
        .role("slider")
        .label("Luminance of the touched color")
        .child(face)
        .child(handle);
    let parts = &[HslTrackKind::Lum];
    dragged(strip, id, keys::strip(id), parts, move |[_, dy]| Shift {
        luminance: -dy / reach * 100.0,
        ..Shift::default()
    })
}

fn dragged(
    control: El,
    id: InstanceId,
    key: String,
    parts: &'static [HslTrackKind],
    shift_by: impl Fn([f32; 2]) -> Shift + 'static,
) -> El {
    control
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.drag_moved.remove(&key);
                crate::history::gesture_settled(s);
                if d.clicks >= 2 {
                    put_back(s, id, parts);
                }
            }
            Phase::Move => {
                if d.dx.hypot(d.dy) >= DRAG_SLOP {
                    widgets::note_the_drag_moved(s, &key);
                }
                if s.drag_moved.contains(&key) {
                    tx.instant();
                    let by = shift_by([d.dx, d.dy]);
                    shift_the_touched_color(s, id, by, Progress::GestureStep);
                }
            }
            Phase::Up if d.cancelled() => widgets::take_back_a_drag(s, &key),
            Phase::Up => {
                if s.drag_moved.remove(&key) {
                    let by = shift_by([d.dx, d.dy]);
                    shift_the_touched_color(s, id, by, Progress::Completed);
                }
            }
        })
}

fn put_back(s: &mut State, id: InstanceId, parts: &[HslTrackKind]) {
    let dragging = s.session.picks.color_dragging(id);
    let (Some(bands), Some(color)) = (
        ColorBands::of_the_tool(s, id),
        dragging.and_then(ColorDragging::color),
    ) else {
        return;
    };
    let choices = (color.belongs_to.iter())
        .flat_map(|b| parts.iter().map(|part| bands.path_of(b.band, *part)))
        .map(|path| (path, prism_core::params::ParamValue::Float(0.0)))
        .collect();
    crate::choose(s, id, choices, Progress::Completed);
}

fn what_dragging_changes(id: InstanceId, chosen: Changes) -> El {
    const H: f32 = 32.0;
    const HIT_H: f32 = 48.0;
    let t = tok::theme(true);
    let side = |changes: Changes, label: &'static str| {
        let on = changes == chosen;
        let face = el()
            .w_full()
            .h(H - 6.0)
            .radius(7.0)
            .center()
            .fill(if on {
                t.control_off
            } else {
                Color::TRANSPARENT
            })
            .child(
                text(label)
                    .font(SMALL)
                    .color(if on { t.text } else { t.text_secondary })
                    .nowrap(),
            );
        row()
            .grow(1.0)
            .h(HIT_H)
            .center_y()
            .into_button(keys::changes(id, changes), label, ButtonFeel::Plain)
            .selected(on)
            .el()
            .child(face)
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.session.picks.drag_colors_to_change(id, changes);
            })
    };
    let trough = el()
        .absolute(0.0, (HIT_H - H) * 0.5)
        .w_full()
        .h(H)
        .radius(9.0)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .a11y_hidden();
    let caption = text("Dragging changes")
        .font(SMALL)
        .color(t.text_secondary)
        .nowrap();
    col()
        .w_full()
        .child(row().h(18.0).center_y().child(caption))
        .child(
            el().w_full()
                .h(HIT_H)
                .my((H - HIT_H) * 0.5)
                .child(trough)
                .child(
                    row()
                        .w_full()
                        .h(HIT_H)
                        .px(3.0)
                        .child(side(Changes::Color, "Color"))
                        .child(side(Changes::Luminance, "Luminance")),
                ),
        )
}

fn values(bands: &ColorBands, shown: Option<&Shown>) -> Vec<El> {
    let t = tok::theme(true);
    let columns: &[_] = shown.map_or(&[], |shown| &shown.color.belongs_to);
    let dots = columns.iter().map(|b| {
        let dot = el()
            .size(9.0, 9.0)
            .radius(4.5)
            .fill(widgets::oklch_vivid(bands.hues[b.band]));
        row().w(VALUE_W).justify_end().child(dot)
    });
    let heads = row()
        .w_full()
        .h(17.0)
        .center_y()
        .justify_end()
        .a11y_hidden()
        .children(dots);
    let value_row = |part: HslTrackKind| {
        let value = |label: String| {
            let value = text(label).font(SMALL).color(tok::accent(0, true)).nowrap();
            row().w(VALUE_W).justify_end().child(value)
        };
        let format = bands.part(part).format;
        let values: Vec<El> = match shown {
            Some(shown) => (columns.iter())
                .map(|b| bands.value(Some(shown.params), b.band, part))
                .map(|v| value(format.label(v)))
                .collect(),
            None => vec![value("–".to_string())],
        };
        row()
            .w_full()
            .h(VALUE_ROW_H)
            .center_y()
            .child(
                text(part.name())
                    .font(SMALL)
                    .color(t.text)
                    .grow(1.0)
                    .nowrap(),
            )
            .children(values)
    };
    std::iter::once(heads)
        .chain(HslTrackKind::ALL.map(value_row))
        .collect()
}
