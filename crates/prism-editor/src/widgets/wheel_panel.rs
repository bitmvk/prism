use super::tone_strip::{BordersOnTheStrip, STRIP_H, TONE_FILLS, TONES, ToneRanges, ToneStrip};
use super::wheel_disc::{Disc, DiscPoint, PointFace, WheelFrame, disc, lettered_point};
use super::wheel_hold::{Hold, WheelHold, WheelPart, lock_button};
use super::*;
use crate::tool_panel::ParamItem;

const LONE_DISC_MAX_PT: f32 = 156.0;
const LONE_DISC_MIN_PT: f32 = 120.0;
const POINTER_WHEEL_MAX_PT: f32 = 224.0;
const SIDE_WHEEL_MIN_PT: f32 = 120.0;
const TABS_H: f32 = 50.0;
const PICKER_H: f32 = 42.0;
const PICKER_GAP: f32 = 8.0;
const TOUCH_TARGET: f32 = 48.0;
const CHIP_W: f32 = 40.0;
const CHIP_RADIUS: f32 = 10.0;
const SIDE_GAP: f32 = 12.0;
const SIDE_COLUMN_MIN_W: f32 = 162.0;
const PILL_ROW_H: f32 = crate::option_dropdown::PILL_H + 4.0;
const HEADING_H: f32 = 22.0;
const HEADING_FONT: TextStyle = TextStyle::new(12.5, 600.0);
const HINT_FONT: TextStyle = TextStyle::new(11.0, 400.0);
const ROWS_PER_WHEEL: f32 = 3.0;
const UNPACKED_BODY_H: f32 = PILL_ROW_H + HEADING_H + ROWS_PER_WHEEL * SLIDER_ROW_H;
const PACKED_BODY_H: f32 =
    PILL_ROW_H + HEADING_H + ROWS_PER_WHEEL * (CONTROL_LABEL_H + SLIDER_TRACK_MIN);
pub(crate) const WHEEL_PANEL_ROWS_H: f32 = PICKER_H + UNPACKED_BODY_H;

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
            },
        )))
        .children(rows.map(|(row, lock)| wheel_slider(ctl, &entry, row, lock)))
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

fn lock(ctl: &Ctl, wheel: &WheelEntry, part: WheelPart, hold: Hold) -> El {
    lock_button(ctl.state, ctl.id, wheel.path, wheel.label, part, hold)
}

fn wheel_slider(ctl: &Ctl, wheel: &WheelEntry, row: WheelRow, lock: Option<El>) -> El {
    let (ramps, width, scale) = (&ctl.state.ramps, ctl.width, ctl.scale);
    let (value, default) = (wheel.value, wheel.default);
    let (label, comp) = match row {
        WheelRow::Angle => ("Angle", 0),
        WheelRow::Hue => ("Hue", 0),
        WheelRow::Saturation => ("Saturation", 1),
        WheelRow::Luminance => ("Luminance", 2),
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
        let ranges = self.ranges.as_ref().map(|r| [r.balance, r.blending]);
        self.wheels.iter().any(|w| w.path == path)
            || (harmony.into_iter())
                .chain(ranges.into_iter().flatten())
                .any(|item| item.path == *path)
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

    pub(crate) fn view(&self) -> El {
        let width = self.ctl.width;
        let (picker, picker_h) = match &self.ranges {
            Some(ranges) => (self.tone_picker(ranges), PICKER_H),
            None => (self.tabs(), TABS_H),
        };
        let panel = col().w_full().child(picker);
        if !self.beside_the_wheel() {
            let size = width.min(POINTER_WHEEL_MAX_PT);
            let rows = self.rows(&self.ctl.sized(width, self.ctl.fit.unpacked()));
            return panel
                .child(
                    row()
                        .w_full()
                        .py(4.0)
                        .justify_center()
                        .child(self.wheel(size)),
                )
                .children(rows);
        }
        let room = crate::panel_room(self.ctl.state) - picker_h;
        let body_h = room.clamp(PACKED_BODY_H, UNPACKED_BODY_H);
        let above_the_rows = match self.harmony {
            Some(_) => PILL_ROW_H + HEADING_H,
            None => HEADING_H,
        };
        let track_h = ((body_h - above_the_rows) / ROWS_PER_WHEEL - CONTROL_LABEL_H)
            .clamp(SLIDER_TRACK_MIN, SLIDER_TRACK_H);
        let size = (body_h.min(room))
            .min(width - SIDE_COLUMN_MIN_W - SIDE_GAP)
            .max(SIDE_WHEEL_MIN_PT);
        let column = (self.ctl).sized(width - size - SIDE_GAP, SliderFit::Touch { track_h });
        panel.child(
            row()
                .w_full()
                .gap(SIDE_GAP)
                .child(self.wheel(size))
                .child(col().w(column.width).children(self.rows(&column))),
        )
    }

    fn rows(&self, ctl: &Ctl) -> Vec<El> {
        let mut out = Vec::new();
        out.extend(
            self.harmony
                .as_ref()
                .map(|h| self.harmony_pill(h, ctl.width)),
        );
        if let Some(ranges) = self.ranges.as_ref().filter(|_| self.ranges_are_open()) {
            out.extend(range_rows(ctl, ranges));
            out.push(ranges_hint());
            return out;
        }
        let wheel = self.picked();
        let heading = heading(wheel.label, Some(self.point_of(self.pick, 17.0, false)));
        match self
            .turns_the_others()
            .filter(|_| self.picked_turns_with_others())
        {
            Some(leader) => {
                let tinted = |i: &usize| self.wheels[*i].value.sat > 0.0;
                let angle = wheel_slider(ctl, leader, WheelRow::Angle, None);
                out.push(dim_unless(self.on_one_wheel.iter().any(tinted), angle));
                out.push(heading);
                out.push(wheel_slider(ctl, wheel, WheelRow::Saturation, None));
            }
            None => {
                let hold = self.holds[self.pick];
                let loose = wheel.value.sat > 0.0 && hold.hue != Hold::SetByTheTool;
                let locked = |row, part, hold| {
                    wheel_slider(ctl, wheel, row, Some(lock(ctl, wheel, part, hold)))
                };
                let hue = locked(WheelRow::Hue, WheelPart::Hue, hold.hue);
                out.push(heading);
                out.push(dim_unless(loose, hue));
                out.push(locked(
                    WheelRow::Saturation,
                    WheelPart::Saturation,
                    hold.saturation,
                ));
            }
        }
        out.push(wheel_slider(ctl, wheel, WheelRow::Luminance, None));
        if let Some(ranges) = self.ranges.as_ref().filter(|_| !self.beside_the_wheel()) {
            out.extend(range_rows(ctl, ranges));
        }
        out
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
        let tied = self.picked_turns_with_others();
        let points: Vec<DiscPoint> = (0..self.wheels.len())
            .filter(|i| self.wheels[*i].is_global() == picked.is_global())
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
                turned_together_by: (self.turns_the_others())
                    .filter(|_| tied)
                    .map(|leader| leader.path.clone()),
                group: group_key(self.parent),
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
            picked,
            borders: match (open, self.beside_the_wheel()) {
                (true, _) => BordersOnTheStrip::Movable,
                (false, true) => BordersOnTheStrip::Still,
                (false, false) => BordersOnTheStrip::MovableWithGripsUnderThePointer,
            },
        };
        let strip_w = ctl.width - chips * (CHIP_W + PICKER_GAP);
        let ranges_chip = self.beside_the_wheel().then(|| ranges_chip(ctl.id, open));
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
        chip(
            wheel_swatch_key(id, self.parent, TONES),
            &format!("Select the {} wheel", global.label),
            on,
            face,
        )
        .on_press(move |s: &mut State| s.session.picks.select_wheel(id, &group, TONES))
    }

    fn harmony_pill(&self, harmony: &Harmony, width: f32) -> El {
        let glyph = self.harmony_glyph();
        crate::option_dropdown::pill(
            self.ctl.state,
            self.ctl.id,
            &harmony.item.path,
            &harmony.item.label,
            harmony.chosen_option().map_or("", |o| &o.label),
            glyph,
        )
        .w(width)
        .h(PILL_ROW_H)
    }

    fn harmony_glyph(&self) -> El {
        const SIZE: f32 = 20.0;
        const LINE_W: f32 = 1.2;
        const DOT_R: f32 = 2.0;
        const TIED_REACH: f32 = 0.72;
        const LOOSE_DOTS: [(f32, f32); 3] = [(205.0, 0.55), (330.0, 0.45), (75.0, 0.7)];
        let held = self.holds.iter().any(|h| h.hue == Hold::SetByTheTool);
        let hues: Vec<f32> = match (self.on_one_wheel.is_empty(), held) {
            (false, _) => self
                .on_one_wheel
                .iter()
                .map(|i| self.wheels[*i].value.hue)
                .collect(),
            (true, true) => (self.wheels.iter().filter(|w| !w.is_global()))
                .map(|w| w.value.hue)
                .collect(),
            (true, false) => Vec::new(),
        };
        el().size(SIZE, SIZE).a11y_hidden().shape_with(move |_, _| {
            let c = [SIZE * 0.5; 2];
            let r = SIZE * 0.5 - 1.0;
            let mut ring = circle(c, r);
            ring.push(ring[0]);
            let mut shape = Shape::new().stroke(ring, LINE_W, Color::WHITE.alpha(0.5));
            for hue in &hues {
                let at = wheel_point(*hue, TIED_REACH, c, r);
                shape = shape
                    .stroke(vec![c, at], LINE_W, Color::WHITE)
                    .fill(circle(at, DOT_R), Color::WHITE);
            }
            if hues.is_empty() {
                for (hue, reach) in LOOSE_DOTS {
                    let at = wheel_point(hue, reach, c, r);
                    shape = shape.fill(circle(at, DOT_R), Color::WHITE);
                }
            }
            shape
        })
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
                .on_press(move |s: &mut State| s.session.picks.select_wheel(id, &group, i))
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

fn dim_unless(lit: bool, slider: El) -> El {
    slider.opacity(if lit { 1.0 } else { HUE_IDLE_OPACITY })
}

fn overhang(shown_h: f32) -> f32 {
    (shown_h - TOUCH_TARGET) * 0.5
}

fn heading(name: &str, mark: Option<El>) -> El {
    let t = tok::theme(true);
    row()
        .w_full()
        .h(HEADING_H)
        .gap(6.0)
        .center_y()
        .children(mark)
        .child(
            text(name.to_string())
                .font(HEADING_FONT)
                .color(t.text)
                .nowrap(),
        )
        .child(el().grow(1.0).h(1.0).fill(t.separator).a11y_hidden())
}

fn range_rows(ctl: &Ctl, ranges: &ToneRanges) -> [El; 3] {
    [
        heading("Tone ranges", None),
        ctl.value(ranges.balance),
        ctl.value(ranges.blending),
    ]
}

fn ranges_hint() -> El {
    let t = tok::theme(true);
    let line = |words: &str| {
        text(words.to_string())
            .font(HINT_FONT)
            .color(t.text_secondary)
            .nowrap()
    };
    col()
        .w_full()
        .py(6.0)
        .child(line("Drag the strip to set Balance."))
        .child(line("The bands show the Blending."))
}

fn ranges_chip(id: InstanceId, on: bool) -> El {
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
    chip(super::keys::tone_ranges(id), "Tone ranges", on, face)
        .on_press(move |s: &mut State| s.session.picks.toggle_tone_ranges(id))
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
