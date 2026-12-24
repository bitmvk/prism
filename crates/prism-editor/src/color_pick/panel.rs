use super::{
    AreaIs, Change, Oklch, Part, PickedColor, PickedList, Showing, Shown, change_the_selected,
    colors_in, keys, press_a_place, press_the_button, put_back_the_selected, remove_the_selected,
};
use crate::document::Progress;
use crate::haptics::Feel;
use crate::ramp_bakes::Ramp;
use crate::tool_panel::{Ctl, ParamSlider};
use crate::value_entry::ValueField;
use crate::value_format::ValueFormat;
use crate::widgets::{self, BAND_CELL_H, BAND_DISC_D, BANDS_IN_A_ROW, CONTROL_LABEL_H, DRAG_SLOP};
use crate::{ButtonFeel, Field, IntoButton, State, UNAVAILABLE_OPACITY, UiIcon, icon, type_};
use prism_core::edit::InstanceId;
use prism_core::params::{ParamKind, ParamUnit};
use rune::{Color, Drag, El, Phase, Pixels, Shape, TextStyle, Tx, col, el, row, text, tok};
use std::f32::consts::TAU;

const GAP: f32 = 12.0;
const ABOVE: f32 = 6.0;
const FIELD_MAX_W: f32 = 174.0;
const FIELD_MIN_W: f32 = 130.0;
const FIELD_H: f32 = 146.0;
pub(crate) const PANEL_ROWS_H: f32 = 2.0 * BAND_CELL_H + FIELD_H;
const STRIP_W: f32 = 26.0;
const BESIDE_MIN_W: f32 = 140.0;
const RADIUS: f32 = 12.0;
const HANDLE_R: f32 = 11.0;
const HANDLE_FROM_THE_EDGE: f32 = 13.0;
const VALUE_ROW_H: f32 = 21.0;
const TOLERANCE_TRACK_H: f32 = 22.0;
const ACTION_H: f32 = 30.0;
const ACTION_TOUCH_H: f32 = 44.0;
const REMOVE_W: f32 = 34.0;
const SMALL: TextStyle = TextStyle::new(12.0, 500.0);
const FIELD_BAKE_PX: [u32; 2] = [32, 32];
const STRIP_BAKE_PX: [u32; 2] = [32, 64];
const FIXED_COLORS_AND_THE_BUTTON: usize = BANDS_IN_A_ROW + 1;
const DASHES_AROUND_A_FREE_PLACE: usize = 10;

pub(crate) fn button(ctl: &Ctl) -> Option<El> {
    const LABEL: &str = "Picked colors";
    let (s, id) = (ctl.state, ctl.id);
    PickedList::of_the_tool(s, id)?;
    let t = tok::theme(true);
    let showing = Showing::of(s, id);
    let accent = tok::accent(0, true);
    let changes_the_photo_unseen = showing == Showing::FixedColors
        && (s.find_instance(id)).is_some_and(|i| {
            colors_in(i.params())
                .iter()
                .any(PickedColor::changes_the_photo)
        });
    let mark = changes_the_photo_unseen.then(|| {
        el().size(8.0, 8.0)
            .absolute(BAND_DISC_D + 4.0 - 5.0, -3.0)
            .radius(4.0)
            .fill(accent)
            .border(1.5, t.bg)
            .a11y_hidden()
    });
    let is_open = showing != Showing::FixedColors;
    let face = el()
        .size(BAND_DISC_D + 4.0, BAND_DISC_D)
        .radius(8.0)
        .center()
        .fill(if is_open { accent } else { t.control_off })
        .border(1.0, if is_open { accent } else { t.card_border })
        .a11y_hidden()
        .child(icon(s, UiIcon::PickedColors, 18.0))
        .children(mark);
    let button = row()
        .h(BAND_CELL_H)
        .center()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .into_button(keys::button(id), LABEL, ButtonFeel::Plain)
        .help(LABEL)
        .selected(is_open)
        .el()
        .child(face)
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            press_the_button(s, id);
        });
    Some(button.grow(1.0).min_w(0.0))
}

pub(crate) fn panel(ctl: &Ctl) -> Option<El> {
    let (s, id) = (ctl.state, ctl.id);
    let showing = Showing::of(s, id);
    if showing == Showing::FixedColors {
        return None;
    }
    let shown = Shown::now(s, id)?;
    let selected = shown.picks.selected();
    let is_wide = ctl.width >= FIELD_MIN_W + STRIP_W + BESIDE_MIN_W + 2.0 * GAP;
    let field_w = match is_wide {
        true => (ctl.width - STRIP_W - BESIDE_MIN_W - 2.0 * GAP).min(FIELD_MAX_W),
        false => ctl.width - STRIP_W - GAP,
    };
    let field = match selected {
        Some(color) => field(ctl, &shown, color, field_w),
        None => nothing_picked(showing, field_w),
    };
    let color = row()
        .gap(GAP)
        .child(field)
        .child(luminance_strip(ctl, selected));
    let beside_w = match is_wide {
        true => ctl.width - field_w - STRIP_W - 2.0 * GAP,
        false => ctl.width,
    };
    let values = Part::ALL.map(|part| {
        value(
            id,
            part,
            shown.picks.selected_index().zip(selected),
            is_wide,
        )
    });
    let values = match is_wide {
        true => col().w_full().children(values),
        false => row().w_full().justify_between().children(values),
    };
    let settings = col()
        .w(beside_w)
        .gap(4.0)
        .child(values)
        .child(tolerance(ctl, &shown, beside_w))
        .child(actions(ctl, selected.is_some()));
    let both = match is_wide {
        true => row().gap(GAP),
        false => col().gap(ABOVE).pt(ABOVE),
    };
    let swatches = swatches(ctl, &shown, showing);
    let rows = both.w_full().child(color).child(settings);
    Some(col().w_full().child(swatches).child(rows))
}

fn swatches(ctl: &Ctl, shown: &Shown, showing: Showing) -> El {
    const SELECTED_RING: f32 = 2.5;
    const EYEDROPPER_SIZE: f32 = 15.0;
    const SHADE_UNDER_THE_EYEDROPPER_R: f32 = 11.0;
    let id = ctl.id;
    let accent = tok::accent(0, true);
    let center = [BAND_DISC_D * 0.5; 2];
    let selected = shown.picks.selected_index();
    let has_the_eyedropper = showing == Showing::PickedColorsWithTheEyedropper;
    let disc = |ring: f32, color: Color| {
        el().size(BAND_DISC_D, BAND_DISC_D)
            .radius(BAND_DISC_D * 0.5)
            .center()
            .border(ring, color)
            .a11y_hidden()
    };
    let pipette = || icon(ctl.state, UiIcon::Pipette, EYEDROPPER_SIZE);
    let picking = || disc(0.0, accent).fill(accent).child(pipette());
    let eyedropper_label = match has_the_eyedropper {
        true => "Stop picking",
        false => "Pick this color from the photo",
    };
    let picked = shown.picks.colors.iter().enumerate().map(|(i, color)| {
        let colors = shown.before_and_after(color);
        let is_selected = Some(i) == selected;
        let (ring, ring_color) = match is_selected {
            true => (SELECTED_RING, accent),
            false => (1.0, Color::WHITE.alpha(0.18)),
        };
        let fill = move |_, _| {
            let shape = colors.fill_a_disc(Shape::new(), center, center[0] - ring);
            let shade = widgets::circle(center, SHADE_UNDER_THE_EYEDROPPER_R);
            match is_selected {
                true => shape.fill(shade, Color::BLACK.alpha(0.35)),
                false => shape,
            }
        };
        let (label, disc) = match (is_selected, has_the_eyedropper) {
            (true, true) => (eyedropper_label.to_string(), picking()),
            (true, false) => {
                let disc = disc(ring, ring_color).shape_with(fill).child(pipette());
                (eyedropper_label.to_string(), disc)
            }
            (false, _) => {
                let label = format!("Select picked color {}", i + 1);
                (label, disc(ring, ring_color).shape_with(fill))
            }
        };
        widgets::band_cell(keys::swatch(id, i), label, disc, false)
            .on_press(move |s: &mut State| press_a_place(s, id, Some(i)))
    });
    let one_more = shown.picks.has_room(&shown.list).then(|| {
        let (label, disc) = match (selected, has_the_eyedropper) {
            (None, true) => (eyedropper_label, picking()),
            (None, false) => (
                eyedropper_label,
                disc(SELECTED_RING, accent).child(pipette()),
            ),
            (Some(_), _) => (
                "Pick one more color",
                disc(0.0, accent)
                    .shape_with(move |_, _| dashed_circle(center))
                    .child(icon(ctl.state, UiIcon::Add, 14.0)),
            ),
        };
        widgets::band_cell(keys::one_more(id), label.to_string(), disc, false)
            .on_press(move |s: &mut State| press_a_place(s, id, None))
    });
    let cells: Vec<El> = picked.chain(one_more).collect();
    let free = FIXED_COLORS_AND_THE_BUTTON.saturating_sub(cells.len());
    let free = (0..free).map(|_| el().h(BAND_CELL_H).a11y_hidden());
    row().w_full().center_y().children(
        cells
            .into_iter()
            .chain(free)
            .map(|c| c.grow(1.0).min_w(0.0)),
    )
}

fn dashed_circle([x, y]: [f32; 2]) -> Shape {
    let t = tok::theme(true);
    let r = BAND_DISC_D * 0.5 - 1.0;
    let step = TAU / DASHES_AROUND_A_FREE_PLACE as f32;
    let on_the_circle = |angle: f32| [x + r * angle.cos(), y + r * angle.sin()];
    (0..DASHES_AROUND_A_FREE_PLACE).fold(Shape::new(), |shape, i| {
        let from = i as f32 * step;
        let dash = [0.0, 0.3, 0.6].map(|share| on_the_circle(from + share * step));
        shape.stroke(dash.to_vec(), 1.5, t.text_secondary)
    })
}

fn nothing_picked(showing: Showing, w: f32) -> El {
    let t = tok::theme(true);
    let line = |line: &'static str| text(line).font(type_::LABEL).color(t.text).nowrap();
    let lines = match showing {
        Showing::PickedColorsWithTheEyedropper => ["Touch a color", "in the photo"],
        Showing::PickedColors | Showing::FixedColors => ["Press the eyedropper", "to pick a color"],
    };
    el().size(w, FIELD_H)
        .radius(RADIUS)
        .center()
        .fill(t.control_off)
        .child(col().items_center().children(lines.map(line)))
}

struct HuesAround {
    lightness_percent: i32,
    chroma_percent: i32,
    hue: i32,
}

impl HuesAround {
    fn of(shown: &Shown, color: &PickedColor) -> Self {
        let color = Oklch::of(&shown.working, color.color);
        let percent = |v: f32| (v * 100.0).round() as i32;
        Self {
            lightness_percent: percent(color.lightness.clamp(0.5, 0.75)),
            chroma_percent: percent(color.chroma.clamp(0.1, 0.2)),
            hue: color.hue.round() as i32,
        }
    }

    fn color(&self, turn: f32, saturation: f32) -> Color {
        rune::color::oklch(
            self.lightness_percent as f32 / 100.0,
            self.chroma_percent as f32 / 100.0 * (1.0 + saturation),
            self.hue as f32 + turn * super::FURTHEST_TURN_DEGREES,
        )
    }
}

fn field_pixels(ctl: &Ctl, around: &HuesAround) -> Pixels {
    let ramp = Ramp::HueAndSaturation {
        lightness_percent: around.lightness_percent,
        chroma_percent: around.chroma_percent,
        hue: around.hue,
    };
    ctl.state.ramps.get(ramp, FIELD_BAKE_PX, |w, h| {
        widgets::bake_area(w, h, |x, y| around.color(x * 2.0 - 1.0, 1.0 - y * 2.0))
    })
}

fn strip_pixels(ctl: &Ctl, hue: f32) -> Pixels {
    let hue = hue.round();
    let ramp = Ramp::LuminanceStrip { hue: hue as i32 };
    ctl.state.ramps.get(ramp, STRIP_BAKE_PX, |w, h| {
        widgets::bake_area(w, h, |_, y| widgets::darker_or_lighter(hue, 1.0 - y))
    })
}

fn field(ctl: &Ctl, shown: &Shown, color: &PickedColor, w: f32) -> El {
    let (id, h) = (ctl.id, FIELD_H);
    let from = [w * 0.5, h * 0.5];
    let reach = from.map(|half| half - HANDLE_FROM_THE_EDGE);
    let at = [
        from[0] + color.change.share(Part::Hue) * reach[0],
        from[1] - color.change.share(Part::Saturation) * reach[1],
    ];
    let after = shown.before_and_after(color).after;
    let around = HuesAround::of(shown, color);
    let face_of_the_field = el()
        .size(w, h)
        .radius(RADIUS)
        .pixels(&field_pixels(ctl, &around))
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
                .fill(widgets::circle(at, HANDLE_R - 3.0), after)
        });
    let field = el()
        .key(keys::field(id))
        .size(w, h)
        .role("slider")
        .label("Hue and saturation of the picked color")
        .child(face_of_the_field)
        .child(handle);
    let parts = &[Part::Hue, Part::Saturation];
    dragged(field, id, keys::field(id), parts, move |[dx, dy]| {
        Change([dx / reach[0], -dy / reach[1], 0.0].map(|share| share * super::FULL_CHANGE))
    })
}

fn luminance_strip(ctl: &Ctl, color: Option<&PickedColor>) -> El {
    let t = tok::theme(true);
    let (id, h) = (ctl.id, FIELD_H);
    let strip = el().size(STRIP_W, h).radius(STRIP_W * 0.5);
    let working = ctl.state.session.doc.rec().map(|rec| rec.working());
    let Some((color, working)) = color.zip(working) else {
        return strip.fill(t.control_off).a11y_hidden();
    };
    let reach = h * 0.5 - HANDLE_FROM_THE_EDGE;
    let at = h * 0.5 - color.change.share(Part::Luminance) * reach;
    let face = strip
        .pixels(&strip_pixels(ctl, Oklch::of(&working, color.color).hue))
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
        .label("Luminance of the picked color")
        .child(face)
        .child(handle);
    let parts = &[Part::Luminance];
    dragged(strip, id, keys::strip(id), parts, move |[_, dy]| {
        Change([0.0, 0.0, -dy / reach * super::FULL_CHANGE])
    })
}

fn dragged(
    control: El,
    id: InstanceId,
    key: String,
    parts: &'static [Part],
    change_by: impl Fn([f32; 2]) -> Change + 'static,
) -> El {
    control
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.drag_moved.remove(&key);
                crate::history::gesture_settled(s);
                if d.clicks >= 2 {
                    put_back_the_selected(s, id, parts);
                }
            }
            Phase::Move => {
                if d.dx.hypot(d.dy) >= DRAG_SLOP {
                    widgets::note_the_drag_moved(s, &key);
                }
                if s.drag_moved.contains(&key) {
                    tx.instant();
                    let by = change_by([d.dx, d.dy]);
                    change_the_selected(s, id, parts, by, Progress::GestureStep);
                }
            }
            Phase::Up if d.cancelled() => widgets::take_back_a_drag(s, &key),
            Phase::Up => {
                if s.drag_moved.remove(&key) {
                    let by = change_by([d.dx, d.dy]);
                    change_the_selected(s, id, parts, by, Progress::Completed);
                }
            }
        })
}

fn value(id: InstanceId, part: Part, selected: Option<(usize, &PickedColor)>, is_wide: bool) -> El {
    let t = tok::theme(true);
    let range = (-super::FULL_CHANGE, super::FULL_CHANGE);
    let format = ValueFormat::of(ParamUnit::Strength, range, 0.0);
    let name = text(part.name()).font(SMALL).color(t.text).nowrap();
    let line = row().h(VALUE_ROW_H).gap(6.0).center_y();
    let line = match is_wide {
        true => line.w_full().child(name.grow(1.0)),
        false => line.child(name),
    };
    let Some((index, color)) = selected else {
        return line.child(text("–").font(SMALL).color(t.text_secondary).nowrap());
    };
    let value = color.change.of(part);
    let color = match value == 0.0 {
        true => t.text_secondary,
        false => tok::accent(0, true),
    };
    let field = ValueField {
        id,
        path: Field::param(PickedList::path_of(index, part.key())),
        label: part.name().to_string(),
        range,
        format,
        whole: false,
    };
    line.child(widgets::value_label(field, &format.label(value), color))
}

fn tolerance(ctl: &Ctl, shown: &Shown, w: f32) -> El {
    const LABEL: &str = "Tolerance";
    let path = |index: usize| PickedList::path_of(index, super::TOLERANCE);
    let def = (ctl.state.engine.get().zip(ctl.state.find_instance(ctl.id)))
        .and_then(|(eng, i)| eng.registry().tool(i.tool()));
    let kind = def.and_then(|def| def.params.kind_at(&path(0)));
    let selected = shown.picks.selected_index().zip(shown.picks.selected());
    let fit = match ctl.fit {
        widgets::SliderFit::Touch { .. } => widgets::SliderFit::Touch {
            track_h: TOLERANCE_TRACK_H,
        },
        widgets::SliderFit::Pointer => widgets::SliderFit::Pointer,
    };
    match (selected, kind) {
        (
            Some((index, color)),
            Some(ParamKind::Float {
                default,
                min,
                max,
                unit,
                ..
            }),
        ) => ctl.sized(w, fit).slider(ParamSlider {
            path: &Field::param(path(index)),
            label: LABEL,
            value: color.tolerance,
            default: *default,
            range: (*min, *max),
            step: 0.0,
            format: ValueFormat::of(*unit, (*min, *max), 0.0),
            pick: None,
        }),
        _ => no_tolerance_yet(LABEL),
    }
}

fn no_tolerance_yet(label: &'static str) -> El {
    let t = tok::theme(true);
    let line = |line: &'static str| text(line).font(type_::BODY).color(t.text).nowrap();
    let track = el().w_full().h(4.5).radius(2.25).fill(t.control_off);
    col()
        .w_full()
        .a11y_hidden()
        .opacity(UNAVAILABLE_OPACITY)
        .child(
            row()
                .w_full()
                .h(CONTROL_LABEL_H)
                .center_y()
                .child(line(label).grow(1.0))
                .child(line("–")),
        )
        .child(row().w_full().h(TOLERANCE_TRACK_H).center_y().child(track))
}

fn actions(ctl: &Ctl, any_selected: bool) -> El {
    let (s, id) = (ctl.state, ctl.id);
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let area_is = match any_selected {
        true => s.color_pick.area_is,
        false => AreaIs::Hidden,
    };
    let face = || {
        row()
            .h(ACTION_H)
            .radius(9.0)
            .gap(6.0)
            .center()
            .fill(t.control_off)
            .border(1.0, t.card_border)
            .a11y_hidden()
    };
    let area = face()
        .w_full()
        .child(icon(s, UiIcon::MaskOverlay, 16.0))
        .child(text("Show area").font(SMALL).color(t.text).nowrap());
    let area = match area_is {
        AreaIs::Hidden => area,
        AreaIs::ShownForAWhileOnceDrawn | AreaIs::ShownUntil(_) => area.border(1.5, accent),
        AreaIs::KeptOn => area.fill(accent).border(1.0, accent),
    };
    let bin = face().w(REMOVE_W).child(icon(s, UiIcon::Remove, 16.0));
    let button = |face: El, key: String, label: &'static str, selected: bool| {
        let overhang = (ACTION_H - ACTION_TOUCH_H) * 0.5;
        row()
            .h(ACTION_TOUCH_H)
            .my(overhang)
            .center_y()
            .press_scale(0.96)
            .into_button(key, label, ButtonFeel::Plain)
            .help(label)
            .selected(selected)
            .el()
            .disabled(!any_selected)
            .child(face)
    };
    let is_shown = area_is != AreaIs::Hidden;
    let mut area = button(area, keys::show_area(id), "Show area", is_shown)
        .grow(1.0)
        .min_w(0.0);
    let mut bin = button(bin, keys::remove(id), "Remove this color", false);
    if any_selected {
        area = area.on_press(|s: &mut State| {
            s.feel(Feel::Choice);
            s.color_pick.area_is = s.color_pick.area_is.after_its_button();
        });
        bin = bin.on_press(move |s: &mut State| remove_the_selected(s, id));
    }
    let both = row().w_full().gap(GAP).child(area).child(bin);
    both.opacity(if any_selected {
        1.0
    } else {
        UNAVAILABLE_OPACITY
    })
}
