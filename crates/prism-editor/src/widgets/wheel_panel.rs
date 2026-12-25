use super::tone_strip::{BordersOnTheStrip, STRIP_H, TONE_FILLS, TONES, ToneRanges, ToneStrip};
use super::wheel_disc::{Disc, DiscPoint, PointFace, WheelFrame, disc, lettered_point};
use super::wheel_hold::{Hold, WheelHold, WheelPart, lock_button};
use super::*;
use crate::option_dropdown::PILL_ROW_H;
use crate::tool_panel::ParamItem;

const LONE_DISC_MAX_PT: f32 = 156.0;
const LONE_DISC_MIN_PT: f32 = 120.0;
pub(super) const POINTER_WHEEL_MAX_PT: f32 = 224.0;
const SLIDERS_SHRINK_BELOW_A_WHEEL_OF_PT: f32 = 120.0;
const TABS_H: f32 = 50.0;
const PICKER_H: f32 = 40.0;
const PICKER_GAP: f32 = 8.0;
const TOUCH_TARGET: f32 = 48.0;
const CHIP_W: f32 = 40.0;
const CHIP_RADIUS: f32 = 10.0;
pub(super) const SIDE_GAP: f32 = 12.0;
pub(super) const SIDE_COLUMN_MIN_W: f32 = 162.0;
const HEADING_H: f32 = 16.0;
const HEADING_FONT: TextStyle = TextStyle::new(12.5, 600.0);
const UNDER_THE_WHEEL_GAP: f32 = 4.0;
const SMALLEST_WHEEL_PT: f32 = 96.0;
const COLUMN_GAP: f32 = 12.0;
const SLIDERS_OF_A_WHEEL: u8 = 3;
const SLIDERS_OF_THE_TONE_RANGES: u8 = 4;
const PACKED_SLIDER_ROW_H: f32 = CONTROL_LABEL_H + SLIDER_TRACK_MIN;
pub(crate) const WHEEL_PANEL_ROWS_H: f32 =
    PILL_ROW_H + PICKER_H + SLIDERS_OF_THE_TONE_RANGES as f32 * SLIDER_ROW_H;

const WHEEL_ROW_IN_EVERY_LAYOUT: &str = "wheel-row";
const PICKER_IN_EVERY_LAYOUT: &str = "wheel-picker";
const SLIDERS_UNDER_THE_WHEEL: &str = "sliders-under-the-wheel";
const ABOVE_A_WHEEL_IT_PASSES: i16 = 1;

const LUMINANCE_RANGE: (f32, f32) = (-1.0, 1.0);
pub(crate) const HUE_IDLE_OPACITY: f32 = 0.5;

#[derive(Clone, Copy)]
pub(crate) struct WheelEntry<'a> {
    pub label: &'a str,
    pub value: WheelVal,
    pub default: WheelVal,
    pub path: &'a ParamPath,
}

impl WheelEntry<'_> {
    fn is_global(&self) -> bool {
        self.label.eq_ignore_ascii_case("global") || self.is_named("global")
    }

    fn is_named(&self, key: &str) -> bool {
        matches!(self.path.segments().last(), Some(PathSeg::Key(k)) if k.eq_ignore_ascii_case(key))
    }

    pub(super) fn letter(&self) -> char {
        self.label.chars().next().unwrap_or(' ')
    }
}

pub(crate) fn order_wheels(wheels: &mut [WheelEntry]) {
    wheels.sort_by_key(WheelEntry::is_global);
}

pub(crate) fn wheel(ctl: &Ctl, p: Param<WheelVal>) -> El {
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let t = tok::theme(true);
    let size = ctl.width.clamp(LONE_DISC_MIN_PT, LONE_DISC_MAX_PT);
    let entry = WheelEntry {
        label,
        value,
        default,
        path,
    };
    let hold = WheelHold::of(ctl.state, ctl.id, path, value);
    let point = DiscPoint {
        path: path.clone(),
        wheel: 0,
        value,
        default,
        hold,
        face: PointFace::Puck,
    };
    let rows = [
        (
            WheelRow::Hue,
            Some(lock(ctl, &entry, WheelPart::Hue, hold.hue)),
        ),
        (
            WheelRow::Saturation,
            Some(lock(ctl, &entry, WheelPart::Saturation, hold.saturation)),
        ),
        (WheelRow::Luminance, None),
    ];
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
        .child(row().w_full().py(4.0).justify_center().child(disc(
            ctl,
            Disc {
                key: super::keys::disc(&param_key(ctl.id, path)),
                label: format!("{label} hue and saturation"),
                frame: WheelFrame::bare(size),
                points: vec![point],
                picked: Some(0),
                turned_together_by: None,
                group: path.to_string(),
                a_tap_scrolls_to_the_picked: false,
            },
        )))
        .children(rows.map(|(row, lock)| wheel_slider(ctl, &entry, row, row.name(), lock)))
}

pub(super) fn wheel_readout(value: &WheelVal) -> String {
    format!(
        "{} · {}",
        ValueFormat::WHOLE_DEGREES.short_label(value.hue),
        ValueFormat::WHOLE_PERCENT_OF_ONE.short_label(value.sat)
    )
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WheelRow {
    Angle,
    Hue,
    Saturation,
    Luminance,
}

impl WheelRow {
    fn name(self) -> &'static str {
        match self {
            WheelRow::Angle => "Angle",
            WheelRow::Hue => "Hue",
            WheelRow::Saturation => "Saturation",
            WheelRow::Luminance => "Luminance",
        }
    }

    fn short_name(self) -> &'static str {
        match self {
            WheelRow::Angle | WheelRow::Hue => self.name(),
            WheelRow::Saturation => "Sat",
            WheelRow::Luminance => "Lum",
        }
    }
}

fn lock(ctl: &Ctl, wheel: &WheelEntry, part: WheelPart, hold: Hold) -> El {
    lock_button(ctl.state, ctl.id, wheel.path, wheel.label, part, hold)
}

fn wheel_slider(ctl: &Ctl, wheel: &WheelEntry, row: WheelRow, label: &str, lock: Option<El>) -> El {
    let (ramps, width, scale) = (&ctl.state.ramps, ctl.width, ctl.scale);
    let (value, default) = (wheel.value, wheel.default);
    let comp = match row {
        WheelRow::Angle | WheelRow::Hue => 0,
        WheelRow::Saturation => 1,
        WheelRow::Luminance => 2,
    };
    let (value, default, range, format, track) = match row {
        WheelRow::Angle | WheelRow::Hue => (
            value.hue,
            default.hue,
            HUE_RANGE,
            ValueFormat::of(ParamUnit::Degrees, HUE_RANGE, 0.0),
            SliderTrack::Gradient(wheel_hue_track(ramps, width, scale)),
        ),
        WheelRow::Saturation => (
            value.sat,
            default.sat,
            (0.0, 1.0),
            ValueFormat::WHOLE_PERCENT_OF_ONE,
            SliderTrack::Standard,
        ),
        WheelRow::Luminance => (
            value.lum,
            default.lum,
            LUMINANCE_RANGE,
            ValueFormat::of(ParamUnit::Plain, LUMINANCE_RANGE, 0.0),
            SliderTrack::Gradient(light_track(ramps, width, scale)),
        ),
    };
    slider(Slider {
        id: ctl.id,
        path: &Field::param(wheel.path.clone()).comp(comp),
        label,
        value,
        default,
        range,
        step: 0.0,
        format,
        width,
        track,
        lock,
        pick: None,
        fit: ctl.fit,
    })
}

struct Harmony<'a> {
    item: &'a ParamItem<'a>,
    options: &'a [EnumOption],
    chosen: &'a OptionKey,
}

impl<'a> Harmony<'a> {
    fn of(items: &'a [ParamItem<'a>]) -> Option<Self> {
        items.iter().find_map(|item| {
            let (ParamKind::Enum { options, .. }, ParamValue::Enum(chosen)) =
                (item.kind, item.value.as_ref())
            else {
                return None;
            };
            let ties_wheels = options.iter().any(|o| !o.one_wheel.is_empty());
            ties_wheels.then_some(Self {
                item,
                options,
                chosen,
            })
        })
    }

    fn chosen_option(&self) -> Option<&'a EnumOption> {
        self.options.iter().find(|o| o.key == *self.chosen)
    }

    fn one_wheel(&self) -> &'a [String] {
        self.chosen_option().map_or(&[], |o| &o.one_wheel)
    }
}

pub(crate) struct WheelPanel<'a> {
    ctl: &'a Ctl<'a>,
    parent: Option<&'a ParamPath>,
    wheels: &'a [WheelEntry<'a>],
    holds: Vec<WheelHold>,
    pick: usize,
    harmony: Option<Harmony<'a>>,
    on_one_wheel: Vec<usize>,
    ranges: Option<ToneRanges<'a>>,
}

impl<'a> WheelPanel<'a> {
    pub(crate) fn of(
        ctl: &'a Ctl<'a>,
        parent: Option<&'a ParamPath>,
        wheels: &'a [WheelEntry<'a>],
        items: &'a [ParamItem<'a>],
    ) -> Self {
        let (state, id) = (ctl.state, ctl.id);
        let harmony = Harmony::of(items);
        let tied = harmony.as_ref().map_or(&[][..], Harmony::one_wheel);
        let on_one_wheel = (0..wheels.len())
            .filter(|i| tied.iter().any(|key| wheels[*i].is_named(key)))
            .collect();
        Self {
            ctl,
            parent,
            wheels,
            holds: (wheels.iter())
                .map(|w| WheelHold::of(state, id, w.path, w.value))
                .collect(),
            pick: (state.session.picks).wheel_pick(id, &group_key(parent), wheels.len()),
            harmony,
            on_one_wheel,
            ranges: ToneRanges::of(ctl, items).filter(|_| wheels.len() == TONES + 1),
        }
    }

    pub(crate) fn shows(&self, path: &ParamPath) -> bool {
        let harmony = self.harmony.as_ref().map(|h| h.item);
        let ranges = self.ranges.iter().flat_map(ToneRanges::items);
        self.wheels.iter().any(|w| w.path == path)
            || (harmony.into_iter().chain(ranges)).any(|item| item.path == *path)
    }

    fn picked(&self) -> &WheelEntry<'a> {
        &self.wheels[self.pick]
    }

    fn picked_turns_with_others(&self) -> bool {
        self.on_one_wheel.contains(&self.pick)
    }

    fn turns_the_others(&self) -> Option<&WheelEntry<'a>> {
        let free = (self.on_one_wheel.iter())
            .find(|i| self.holds[**i].hue != Hold::SetByTheTool)
            .or(self.on_one_wheel.first())?;
        Some(&self.wheels[*free])
    }

    fn beside_the_wheel(&self) -> bool {
        crate::panel_room(self.ctl.state).is_finite()
    }

    fn ranges_are_open(&self) -> bool {
        self.beside_the_wheel()
            && self.ranges.is_some()
            && self
                .ctl
                .state
                .session
                .picks
                .tone_ranges_are_open(self.ctl.id)
    }

    fn scrolls_to_the_picked_tone(&self) -> bool {
        self.beside_the_wheel() && !self.on_one_wheel.is_empty()
    }

    pub(crate) fn view(&self) -> El {
        let choice = (self.harmony.as_ref()).map(|h| self.harmony_pill(h, self.ctl.width));
        let rows = match (self.turns_the_others(), self.beside_the_wheel()) {
            (Some(leader), true) => self.a_harmony_beside_its_wheel(leader),
            (Some(leader), false) => self.a_harmony_under_its_wheel(leader),
            (None, true) => self.loose_wheels_beside_their_sliders(),
            (None, false) => self.loose_wheels_over_their_sliders(),
        };
        col().w_full().children(choice).children(rows)
    }

    fn a_harmony_beside_its_wheel(&self, leader: &WheelEntry) -> Vec<El> {
        let ctl = self.ctl;
        let slider_h = self.slider_h_under_a_harmony();
        let fit = SliderFit::Touch {
            track_h: slider_h - CONTROL_LABEL_H,
        };
        let size = self.harmony_wheel_size();
        let side = ctl.sized(self.sliders_beside_a_wheel_w(), fit);
        let (beside, below) = match self.open_ranges() {
            Some(ranges) => {
                let half = ctl.sized(column_w(ctl.width, 2), fit);
                let blending = (ranges.borders())
                    .map(|border| self.range_slider_that_flies(&side, border.blending));
                let balance = (ranges.borders())
                    .map(|border| self.range_slider_that_flies(&half, border.balance));
                (blending.to_vec(), balance.to_vec())
            }
            None => {
                let whole = self.sliders_of_the_harmony(&side, leader);
                (whole, self.sliders_side_by_side(fit))
            }
        };
        vec![
            self.wheel_row(size, side.width, beside),
            self.picker().mt(UNDER_THE_WHEEL_GAP),
            row()
                .key(SLIDERS_UNDER_THE_WHEEL)
                .transition(rune::Transition::none())
                .w_full()
                .gap(COLUMN_GAP)
                .children(below),
        ]
    }

    fn a_harmony_under_its_wheel(&self, leader: &WheelEntry) -> Vec<El> {
        let ctl = self.unpacked_ctl();
        let mut rows = vec![self.wheel_in_the_middle()];
        rows.extend(self.sliders_of_the_harmony(&ctl, leader));
        rows.push(self.picker());
        rows.extend(self.sliders_of_the_picked(&ctl, |row| self.full_name(row)));
        rows.extend(self.ranges.iter().flat_map(|r| range_rows(&ctl, r)));
        rows
    }

    fn loose_wheels_beside_their_sliders(&self) -> Vec<El> {
        let ctl = self.ctl;
        let room = self.room_for_loose_wheels();
        let (heading_h, sliders) = match self.open_ranges() {
            Some(_) => (0.0, SLIDERS_OF_THE_TONE_RANGES),
            None => (HEADING_H, SLIDERS_OF_A_WHEEL),
        };
        let track_h = ((room - heading_h) / f32::from(sliders) - CONTROL_LABEL_H)
            .clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
        let size = self.loose_wheel_size();
        let side = ctl.sized(
            self.sliders_beside_a_wheel_w(),
            SliderFit::Touch { track_h },
        );
        let beside: Vec<El> = match self.open_ranges() {
            Some(ranges) => (ranges.items())
                .map(|item| self.range_slider_that_flies(&side, item))
                .collect(),
            None => {
                let sliders = self.sliders_of_the_picked(&side, |row| row.name().to_string());
                let heading = heading(self.picked().label);
                std::iter::once(heading).chain(sliders).collect()
            }
        };
        vec![self.picker(), self.wheel_row(size, side.width, beside)]
    }

    fn loose_wheels_over_their_sliders(&self) -> Vec<El> {
        let ctl = self.unpacked_ctl();
        let mut rows = vec![self.picker(), self.wheel_in_the_middle()];
        rows.extend(self.sliders_of_the_picked(&ctl, |row| self.full_name(row)));
        rows.extend(self.ranges.iter().flat_map(|r| range_rows(&ctl, r)));
        rows
    }

    fn unpacked_ctl(&self) -> Ctl<'a> {
        self.ctl.sized(self.ctl.width, self.ctl.fit.unpacked())
    }

    fn room_for_a_harmony(&self) -> f32 {
        crate::panel_room(self.ctl.state) - self.picker_h() - UNDER_THE_WHEEL_GAP
    }

    fn slider_h_under_a_harmony(&self) -> f32 {
        (self.room_for_a_harmony() - SLIDERS_SHRINK_BELOW_A_WHEEL_OF_PT)
            .clamp(PACKED_SLIDER_ROW_H, SLIDER_ROW_H)
    }

    fn harmony_wheel_size(&self) -> f32 {
        self.wheel_that_fits(self.room_for_a_harmony() - self.slider_h_under_a_harmony())
    }

    fn room_for_loose_wheels(&self) -> f32 {
        let choice = self.harmony.as_ref().map_or(0.0, |_| PILL_ROW_H);
        crate::panel_room(self.ctl.state) - self.picker_h() - choice
    }

    fn loose_wheel_size(&self) -> f32 {
        self.wheel_that_fits(self.room_for_loose_wheels())
    }

    fn wheel_that_fits(&self, h: f32) -> f32 {
        h.min(self.ctl.width - SIDE_COLUMN_MIN_W - SIDE_GAP)
            .max(SMALLEST_WHEEL_PT)
    }

    fn widest_wheel_of_any_layout(&self) -> f32 {
        match self.harmony {
            Some(_) => self.loose_wheel_size().max(self.harmony_wheel_size()),
            None => self.loose_wheel_size(),
        }
    }

    fn sliders_beside_a_wheel_w(&self) -> f32 {
        self.ctl.width - self.widest_wheel_of_any_layout() - SIDE_GAP
    }

    fn wheel_row(&self, wheel: f32, sliders_w: f32, sliders: Vec<El>) -> El {
        row()
            .key(WHEEL_ROW_IN_EVERY_LAYOUT)
            .w_full()
            .gap(SIDE_GAP)
            .center_y()
            .child(
                row()
                    .w(self.widest_wheel_of_any_layout())
                    .justify_center()
                    .child(self.wheel(wheel)),
            )
            .child(col().w(sliders_w).children(sliders))
    }

    fn wheel_in_the_middle(&self) -> El {
        let size = self.ctl.width.min(POINTER_WHEEL_MAX_PT);
        row()
            .key(WHEEL_ROW_IN_EVERY_LAYOUT)
            .w_full()
            .py(4.0)
            .justify_center()
            .child(self.wheel(size))
    }

    fn picker_h(&self) -> f32 {
        match self.ranges {
            Some(_) => PICKER_H,
            None => TABS_H,
        }
    }

    fn picker(&self) -> El {
        let picker = match &self.ranges {
            Some(ranges) => self.tone_picker(ranges),
            None => self.tabs(),
        };
        picker
            .key(PICKER_IN_EVERY_LAYOUT)
            .paint_order(ABOVE_A_WHEEL_IT_PASSES)
    }

    fn flies_between_layouts(&self, row: WheelRow, w: f32, slider: El) -> El {
        let part = match row {
            WheelRow::Angle if self.picked_turns_with_others() => WheelRow::Hue,
            row => row,
        };
        let id = format!("wheel-{}-{}", self.ctl.id.number(), part.name());
        flies_as(id, w, slider)
    }

    fn range_slider_that_flies(&self, ctl: &Ctl, item: &ParamItem) -> El {
        let id = format!("range-{}", param_key(self.ctl.id, &item.path));
        flies_as(id, ctl.width, ctl.value(item))
    }

    fn open_ranges(&self) -> Option<&ToneRanges<'a>> {
        self.ranges.as_ref().filter(|_| self.ranges_are_open())
    }

    fn sliders_of_the_harmony(&self, ctl: &Ctl, leader: &WheelEntry) -> Vec<El> {
        let tinted = |i: &usize| self.wheels[*i].value.sat > 0.0;
        let row = WheelRow::Angle;
        let angle = wheel_slider(ctl, leader, row, row.name(), None);
        vec![
            self.flies_between_layouts(
                row,
                ctl.width,
                dim_unless(self.on_one_wheel.iter().any(tinted), angle),
            ),
            self.saturation_of_every_tone(ctl),
        ]
    }

    fn rows_of_the_picked(&self) -> &'static [WheelRow] {
        match self.picked_turns_with_others() {
            true => &[WheelRow::Saturation, WheelRow::Luminance],
            false => &[WheelRow::Hue, WheelRow::Saturation, WheelRow::Luminance],
        }
    }

    fn sliders_side_by_side(&self, fit: SliderFit) -> Vec<El> {
        let wheel = self.picked();
        let rows = self.rows_of_the_picked();
        let ctl = (self.ctl).sized(column_w(self.ctl.width, rows.len()), fit);
        let full_names_fit = rows.len() <= 2;
        (rows.iter())
            .map(|row| {
                let label = match full_names_fit {
                    true => self.full_name(*row),
                    false => row.short_name().to_string(),
                };
                let slider = wheel_slider(&ctl, wheel, *row, &label, None);
                let slider = self.dim_an_idle_hue(*row, slider);
                self.flies_between_layouts(*row, ctl.width, slider)
            })
            .collect()
    }

    fn full_name(&self, row: WheelRow) -> String {
        named_after(self.picked().label, row.name())
    }

    fn sliders_of_the_picked(&self, ctl: &Ctl, name: impl Fn(WheelRow) -> String) -> Vec<El> {
        let (wheel, hold) = (self.picked(), self.holds[self.pick]);
        (self.rows_of_the_picked().iter())
            .map(|row| {
                let locked = |part, hold| Some(lock(ctl, wheel, part, hold));
                let lock = match row {
                    _ if self.picked_turns_with_others() => None,
                    WheelRow::Hue => locked(WheelPart::Hue, hold.hue),
                    WheelRow::Saturation => locked(WheelPart::Saturation, hold.saturation),
                    WheelRow::Angle | WheelRow::Luminance => None,
                };
                let slider = wheel_slider(ctl, wheel, *row, &name(*row), lock);
                self.flies_between_layouts(*row, ctl.width, self.dim_an_idle_hue(*row, slider))
            })
            .collect()
    }

    fn dim_an_idle_hue(&self, row: WheelRow, slider: El) -> El {
        let tints = self.picked().value.sat > 0.0;
        let is_loose = self.holds[self.pick].hue != Hold::SetByTheTool;
        dim_unless(row != WheelRow::Hue || (tints && is_loose), slider)
    }

    fn saturation_of_every_tone(&self, ctl: &Ctl) -> El {
        let on_the_wheel = || self.on_one_wheel.iter().map(|i| &self.wheels[*i]);
        let tones = on_the_wheel().map(|w| w.path.clone()).collect();
        slider(Slider {
            id: ctl.id,
            path: &Field::SaturationOfEveryTone(tones),
            label: "All saturation",
            value: on_the_wheel().map(|w| w.value.sat).fold(0.0, f32::max),
            default: 0.0,
            range: (0.0, 1.0),
            step: 0.0,
            format: ValueFormat::WHOLE_PERCENT_OF_ONE,
            width: ctl.width,
            track: SliderTrack::Standard,
            lock: None,
            pick: None,
            fit: ctl.fit,
        })
    }

    fn face_of(&self, i: usize) -> (char, Color) {
        let fill = match self.ranges {
            Some(_) => TONE_FILLS.get(i).copied().unwrap_or(Color::WHITE),
            None => Color::WHITE,
        };
        (self.wheels[i].letter(), fill)
    }

    fn point_of(&self, i: usize, d: f32, picked: bool) -> El {
        let (letter, fill) = self.face_of(i);
        lettered_point(letter, fill, d, picked)
    }

    fn wheel(&self, size: f32) -> El {
        let picked = self.picked();
        let points: Vec<DiscPoint> = (0..self.wheels.len())
            .filter(|i| {
                self.wheels[*i].is_global() == picked.is_global() || self.on_one_wheel.contains(i)
            })
            .map(|i| {
                let (letter, fill) = self.face_of(i);
                let wheel = &self.wheels[i];
                DiscPoint {
                    path: wheel.path.clone(),
                    wheel: i,
                    value: wheel.value,
                    default: wheel.default,
                    hold: match self.on_one_wheel.contains(&i) {
                        true => WheelHold {
                            hue: Hold::SetByTheTool,
                            saturation: Hold::Loose,
                        },
                        false => self.holds[i],
                    },
                    face: PointFace::Letter { letter, fill },
                }
            })
            .collect();
        let picked_point = points.iter().position(|p| p.wheel == self.pick);
        disc(
            self.ctl,
            Disc {
                key: wheel_group_disc_key(self.ctl.id, self.parent),
                label: format!("{} hue and saturation", picked.label),
                frame: WheelFrame::with_a_dial(size),
                points,
                picked: picked_point.filter(|_| !self.ranges_are_open()),
                turned_together_by: (self.turns_the_others()).map(|leader| leader.path.clone()),
                group: group_key(self.parent),
                a_tap_scrolls_to_the_picked: self.scrolls_to_the_picked_tone(),
            },
        )
    }

    fn tone_picker(&self, ranges: &ToneRanges) -> El {
        let ctl = self.ctl;
        let open = self.ranges_are_open();
        let on = |i: usize| i == self.pick && !open;
        let picked = Some(self.pick).filter(|i| on(*i) && *i < TONES);
        let chips = if self.beside_the_wheel() { 2.0 } else { 1.0 };
        let strip = ToneStrip {
            ranges,
            tones: [0, 1, 2].map(|i| &self.wheels[i]),
            keys: [0, 1, 2].map(|i| wheel_swatch_key(ctl.id, self.parent, i)),
            group: group_key(self.parent),
            a_tap_scrolls_to_the_picked: self.scrolls_to_the_picked_tone(),
            picked,
            borders: match (open, self.beside_the_wheel()) {
                (true, _) => BordersOnTheStrip::Movable,
                (false, true) => BordersOnTheStrip::Still,
                (false, false) => BordersOnTheStrip::MovableWithGripsUnderThePointer,
            },
        };
        let strip_w = ctl.width - chips * (CHIP_W + PICKER_GAP);
        let scrolls = self.scrolls_to_the_picked_tone();
        let ranges_chip = (self.beside_the_wheel()).then(|| ranges_chip(ctl.id, open, scrolls));
        row()
            .w_full()
            .h(PICKER_H)
            .center_y()
            .child(tone_strip::tone_strip(ctl, strip, strip_w).my(overhang(PICKER_H)))
            .child(self.global_chip(on(TONES)))
            .children(ranges_chip)
    }

    fn global_chip(&self, on: bool) -> El {
        const UNTINTED: Color = Color {
            r: 0.35,
            g: 0.35,
            b: 0.35,
            a: 1.0,
        };
        const TINT_ADDED_SO_IT_SHOWS: f32 = 0.35;
        let global = &self.wheels[TONES];
        let tint = match global.value.sat > 0.0 {
            true => wheel_color(
                global.value.hue,
                (TINT_ADDED_SO_IT_SHOWS + global.value.sat).min(1.0),
            ),
            false => UNTINTED,
        };
        let face = el()
            .size(27.0, 27.0)
            .radius(13.5)
            .center()
            .fill(tint)
            .child(self.point_of(TONES, 20.0, false));
        let (id, group) = (self.ctl.id, group_key(self.parent));
        let scrolls = self.scrolls_to_the_picked_tone();
        chip(
            wheel_swatch_key(id, self.parent, TONES),
            &format!("Select the {} wheel", global.label),
            on,
            face,
        )
        .on_press(move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.session.picks.select_wheel(id, &group, TONES);
            if scrolls {
                scroll_to_the_picked_tone(s, tx);
            }
        })
    }

    fn harmony_pill(&self, harmony: &Harmony, width: f32) -> El {
        let ParamItem { path, label, .. } = harmony.item;
        crate::option_dropdown::pill(self.ctl.state, self.ctl.id, path, label).w(width)
    }

    fn tabs(&self) -> El {
        let t = tok::theme(true);
        let id = self.ctl.id;
        let mut tabs = row().w_full().gap(6.0).center_y().justify_center();
        for (i, entry) in self.wheels.iter().enumerate() {
            let selected = i == self.pick;
            let group = group_key(self.parent);
            let swatch = el()
                .size(26.0, 26.0)
                .radius(13.0)
                .fill(wheel_color(entry.value.hue, entry.value.sat))
                .border(
                    if selected { 2.5 } else { 1.0 },
                    if selected {
                        tok::accent(0, true)
                    } else {
                        t.card_border
                    },
                )
                .a11y_hidden();
            let tab = col()
                .grow(1.0)
                .min_w(TOUCH_TARGET)
                .h(TABS_H)
                .py(3.0)
                .gap(3.0)
                .radius(10.0)
                .items_center()
                .justify_center()
                .hover(t.hover)
                .press(t.press)
                .press_scale(0.96)
                .into_button(
                    wheel_swatch_key(id, self.parent, i),
                    format!("Select the {} wheel", entry.label),
                    ButtonFeel::Plain,
                )
                .el()
                .on_press(move |s: &mut State, tx: &mut Tx| {
                    tx.instant();
                    s.session.picks.select_wheel(id, &group, i);
                })
                .child(swatch)
                .child(
                    text(entry.label)
                        .font(type_::LABEL)
                        .color(if selected { t.text } else { t.text_secondary })
                        .nowrap()
                        .a11y_hidden(),
                );
            tabs = tabs.child(tab);
        }
        tabs
    }
}

pub(super) fn scroll_to_the_picked_tone(s: &State, tx: &mut Tx) {
    let end = s.panel_scroll.get().max;
    tx.scroll_to(crate::chrome::keys::PANEL, 0.0, end);
}

fn flies_as(id: String, w: f32, slider: El) -> El {
    el().key(id.clone())
        .w(w)
        .child(slider)
        .matched(id)
        .matched_in_place()
        .matched_crop()
}

fn column_w(width: f32, columns: usize) -> f32 {
    let columns = columns as f32;
    (width - COLUMN_GAP * (columns - 1.0)) / columns
}

fn dim_unless(lit: bool, slider: El) -> El {
    slider.opacity(if lit { 1.0 } else { HUE_IDLE_OPACITY })
}

fn overhang(shown_h: f32) -> f32 {
    (shown_h - TOUCH_TARGET) * 0.5
}

fn heading(name: &str) -> El {
    let t = tok::theme(true);
    row()
        .key(format!("wheel-heading-{name}"))
        .w_full()
        .h(HEADING_H)
        .gap(6.0)
        .center_y()
        .child(
            text(name.to_string())
                .font(HEADING_FONT)
                .color(t.text)
                .nowrap(),
        )
        .child(el().grow(1.0).h(1.0).fill(t.separator).a11y_hidden())
}

fn range_rows(ctl: &Ctl, ranges: &ToneRanges) -> Vec<El> {
    std::iter::once(heading("Tone ranges"))
        .chain(ranges.items().map(|item| ctl.value(item)))
        .collect()
}

fn ranges_chip(id: InstanceId, on: bool, scrolls: bool) -> El {
    const BELL_WIDTH: f32 = 0.035;
    let face = el().size(22.0, 16.0).shape_with(|[w, h], _| {
        let bell = |center: f32| -> Vec<[f32; 2]> {
            (0..=24)
                .map(|n| {
                    let x = n as f32 / 24.0;
                    let y = (-(x - center) * (x - center) / BELL_WIDTH).exp();
                    [x * w, h - 1.0 - y * (h - 2.0)]
                })
                .collect()
        };
        Shape::new()
            .stroke(bell(0.3), 1.6, Color::WHITE.alpha(0.9))
            .stroke(bell(0.7), 1.6, Color::WHITE.alpha(0.9))
    });
    chip(super::keys::tone_ranges(id), "Tone ranges", on, face).on_press(
        move |s: &mut State, tx: &mut Tx| {
            tx.instant();
            s.session.picks.toggle_tone_ranges(id);
            if scrolls {
                scroll_to_the_picked_tone(s, tx);
            }
        },
    )
}

fn chip(key: String, label: &str, on: bool, face: El) -> El {
    let t = tok::theme(true);
    let shown = el()
        .size(CHIP_W, STRIP_H)
        .center()
        .radius(CHIP_RADIUS)
        .fill(t.control_off)
        .border(
            if on { 2.0 } else { 1.0 },
            if on {
                tok::accent(0, true)
            } else {
                t.card_border
            },
        )
        .a11y_hidden()
        .child(face);
    row()
        .size(CHIP_W + PICKER_GAP, TOUCH_TARGET)
        .my(overhang(PICKER_H))
        .center_y()
        .justify_end()
        .press_scale(0.96)
        .into_button(key, label, ButtonFeel::Plain)
        .help(label)
        .el()
        .child(shown)
}

pub(crate) fn wheel_swatch_key(id: InstanceId, parent: Option<&ParamPath>, index: usize) -> String {
    let group = group_key(parent);
    format!("wheel-{}-{group}-{index}", id.number())
}

pub(crate) fn wheel_group_disc_key(id: InstanceId, parent: Option<&ParamPath>) -> String {
    super::keys::disc(&format!("wheels-{}-{}", id.number(), group_key(parent)))
}
