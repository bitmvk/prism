use super::wheel_disc::lettered_point;
use super::*;
use crate::tool_panel::ParamItem;

const COLOR_GRADING: &str = "bitmvk.color_grading";
const BALANCE: &str = "balance";
const BLENDING: &str = "blending";

pub(super) const TONES: usize = 3;
pub(super) const TONE_FILLS: [Color; TONES] = [
    Color {
        r: 0.012,
        g: 0.012,
        b: 0.012,
        a: 1.0,
    },
    Color {
        r: 0.22,
        g: 0.22,
        b: 0.22,
        a: 1.0,
    },
    Color::WHITE,
];

const STOPS_FROM_BLACK_TO_WHITE: f32 = 9.0;
const ZONE_EDGE_STOPS_FROM_MIDDLE_GREY: f32 = 1.5;
const ZONE_SOFTNESS_STOPS_AT_HALF_BLENDING: f32 = 0.8;
const BALANCE_STOPS_PER_UNIT: f32 = 0.02;
const BALANCE_RANGE: (f32, f32) = (-100.0, 100.0);

pub(super) const STRIP_H: f32 = 34.0;
const TOUCH_H: f32 = 48.0;
const STRIP_TOP_IN_TOUCH_AREA: f32 = (TOUCH_H - STRIP_H) * 0.5;
const STRIP_RADIUS: f32 = 10.0;
const STRIP_ROWS_PX: u32 = 4;
const POINT_D: f32 = 21.0;
const PICKED_POINT_D: f32 = 27.0;
const BORDER_LINE_INSET: f32 = 9.0;
const BAND_INSET: f32 = 5.0;
const BAND_SOFTNESSES_WIDE: f32 = 1.45;
const GRIP_D: f32 = 20.0;

pub(super) struct ToneRanges<'a> {
    pub(super) balance: &'a ParamItem<'a>,
    pub(super) blending: &'a ParamItem<'a>,
}

impl<'a> ToneRanges<'a> {
    pub(super) fn of(ctl: &Ctl, items: &'a [ParamItem<'a>]) -> Option<Self> {
        if ctl.state.find_instance(ctl.id)?.tool().0 != COLOR_GRADING {
            return None;
        }
        let named = |key: &str| items.iter().find(|i| i.path == ParamPath::key(key));
        Some(Self {
            balance: named(BALANCE)?,
            blending: named(BLENDING)?,
        })
    }

    fn zones(&self) -> Zones {
        let value = |item: &ParamItem| match item.value.as_ref() {
            ParamValue::Float(x) => *x,
            other => panic!("{} of Color Grading is a number, not {other:?}", item.path),
        };
        Zones {
            balance: value(self.balance),
            blending: value(self.blending),
        }
    }
}

#[derive(Clone, Copy)]
struct Zones {
    balance: f32,
    blending: f32,
}

impl Zones {
    fn borders(self) -> [f32; 2] {
        [-1.0, 1.0].map(|side| {
            let stops =
                side * ZONE_EDGE_STOPS_FROM_MIDDLE_GREY - self.balance * BALANCE_STOPS_PER_UNIT;
            0.5 + stops / STOPS_FROM_BLACK_TO_WHITE
        })
    }

    fn softness(self) -> f32 {
        let stops = ZONE_SOFTNESS_STOPS_AT_HALF_BLENDING * ((self.blending - 50.0) / 50.0).exp2();
        stops / STOPS_FROM_BLACK_TO_WHITE
    }

    fn spans(self) -> [[f32; 2]; TONES] {
        let [dark, light] = self.borders();
        [[0.0, dark], [dark, light], [light, 1.0]]
    }

    fn shares(self, x: f32) -> [f32; TONES] {
        let [dark, light] = self.borders();
        let above = |border: f32| 1.0 / (1.0 + ((border - x) / self.softness()).exp());
        let (not_shadows, highlights) = (above(dark), above(light));
        [1.0 - not_shadows, not_shadows - highlights, highlights]
    }
}

fn balance_dragged_by(start: f32, dx: f32, strip_w: f32) -> f32 {
    let stops = dx / strip_w * STOPS_FROM_BLACK_TO_WHITE;
    let (lo, hi) = BALANCE_RANGE;
    let balance = (start - stops / BALANCE_STOPS_PER_UNIT).clamp(lo, hi);
    ValueFormat::of(ParamUnit::Strength, BALANCE_RANGE, 0.0)
        .as_a_drag_sets_it(balance, BALANCE_RANGE)
}

fn graded(tones: [WheelVal; TONES], zones: Zones, x: f32) -> Color {
    const DARKEST: f32 = 0.05;
    const LIGHTEST: f32 = 0.93;
    const TINT: f32 = 0.75;
    const LIGHT: f32 = 0.15;
    const TINT_FADES_IN_AFTER_BLACK_OVER: f32 = 1.0 / 7.0;
    const TINT_FADES_OUT_BEFORE_WHITE_OVER: f32 = 1.0 / 9.0;
    let fade = (x / TINT_FADES_IN_AFTER_BLACK_OVER).min(1.0)
        * ((1.0 - x) / TINT_FADES_OUT_BEFORE_WHITE_OVER).min(1.0);
    let mut out = [DARKEST + (LIGHTEST - DARKEST) * x; 3];
    for (tone, share) in tones.into_iter().zip(zones.shares(x)) {
        let [r, g, b] = hue_srgb(tone.hue);
        let luma = 0.3 * r + 0.59 * g + 0.11 * b;
        for (channel, hue) in out.iter_mut().zip([r, g, b]) {
            *channel += ((hue - luma) * tone.sat * TINT * fade + tone.lum * LIGHT) * share;
        }
    }
    color_from_srgb(out)
}

pub(super) struct ToneStrip<'a> {
    pub(super) ranges: &'a ToneRanges<'a>,
    pub(super) tones: [&'a WheelEntry<'a>; TONES],
    pub(super) keys: [String; TONES],
    pub(super) group: String,
    pub(super) picked: Option<usize>,
    pub(super) borders: BordersOnTheStrip,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum BordersOnTheStrip {
    Still,
    Movable,
    MovableWithGripsUnderThePointer,
}

pub(super) fn tone_strip(ctl: &Ctl, strip: ToneStrip, width: f32) -> El {
    let t = tok::theme(true);
    let zones = strip.ranges.zones();
    let tones = strip.tones.map(|w| w.value);
    let pixels = bake_horizontal_gradient((width * ctl.scale) as u32, STRIP_ROWS_PX, |x| {
        graded(tones, zones, x)
    });
    let moving = strip.borders == BordersOnTheStrip::Movable;
    let mut out = el()
        .key(super::keys::tone_strip(ctl.id))
        .size(width, TOUCH_H)
        .hover_group()
        .child(
            el().absolute(0.0, STRIP_TOP_IN_TOUCH_AREA)
                .size(width, STRIP_H)
                .radius(STRIP_RADIUS)
                .pixels(&pixels)
                .border(
                    if moving { 2.0 } else { 1.0 },
                    if moving {
                        tok::accent(0, true)
                    } else {
                        t.card_border
                    },
                )
                .a11y_hidden(),
        );
    for border in zones.borders() {
        let x = border * width;
        let line = el()
            .absolute(x - 0.75, STRIP_TOP_IN_TOUCH_AREA + BORDER_LINE_INSET)
            .size(1.5, STRIP_H - 2.0 * BORDER_LINE_INSET)
            .fill(Color::WHITE.alpha(0.55))
            .a11y_hidden();
        let band_w = zones.softness() * BAND_SOFTNESSES_WIDE * width;
        let grip_in_its_band = el()
            .absolute(x - band_w * 0.5, STRIP_TOP_IN_TOUCH_AREA + BAND_INSET)
            .size(band_w, STRIP_H - 2.0 * BAND_INSET)
            .radius(7.0)
            .center()
            .fill(Color::WHITE.alpha(0.26))
            .a11y_hidden()
            .child(grip());
        out = match strip.borders {
            BordersOnTheStrip::Still => out.child(line),
            BordersOnTheStrip::Movable => out.child(grip_in_its_band),
            BordersOnTheStrip::MovableWithGripsUnderThePointer => out
                .child(line.group_opacity(1.0, 0.0))
                .child(grip_in_its_band.group_opacity(0.0, 1.0)),
        };
    }
    let spans = zones.spans();
    for (i, ([from, to], key)) in spans.into_iter().zip(strip.keys).enumerate() {
        let wheel = strip.tones[i];
        let picked = strip.picked == Some(i);
        let d = if picked { PICKED_POINT_D } else { POINT_D };
        let letter = wheel.letter();
        let (id, group) = (ctl.id, strip.group.clone());
        let mut span = el()
            .absolute(from * width, 0.0)
            .size((to - from) * width, TOUCH_H)
            .center()
            .into_button(
                key,
                format!("Select the {} wheel", wheel.label),
                ButtonFeel::Plain,
            )
            .el()
            .click_slop(DRAG_SLOP)
            .on_press(move |s: &mut State| s.session.picks.select_wheel(id, &group, i))
            .child(lettered_point(letter, TONE_FILLS[i], d, picked));
        if strip.borders != BordersOnTheStrip::Still {
            span = moves_the_borders(span, id, strip.ranges.balance.path.clone(), width);
        }
        out = out.child(span);
    }
    out
}

fn moves_the_borders(span: El, id: InstanceId, balance: ParamPath, strip_w: f32) -> El {
    let drag_key = super::keys::tone_strip(id);
    let balance = Field::param(balance);
    span.touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                d.data = current_scalar(s, id, &balance).unwrap_or(0.0);
                s.drag_moved.remove(&drag_key);
            }
            Phase::Move => {
                if d.dx.abs() >= DRAG_SLOP {
                    s.drag_moved.insert(drag_key.clone());
                }
                if s.drag_moved.contains(&drag_key) {
                    tx.instant();
                    let next = balance_dragged_by(d.data, d.dx, strip_w);
                    set_param(s, id, &balance, next, Progress::GestureStep);
                }
            }
            Phase::Up => {
                if !s.drag_moved.remove(&drag_key) && d.dx.abs() < DRAG_SLOP {
                    return;
                }
                let to = match d.cancelled() {
                    true => d.data,
                    false => balance_dragged_by(d.data, d.dx, strip_w),
                };
                set_param(s, id, &balance, to, Progress::Completed);
            }
        })
}

fn grip() -> El {
    const INK: Color = Color {
        r: 0.02,
        g: 0.02,
        b: 0.02,
        a: 1.0,
    };
    el().size(GRIP_D, GRIP_D)
        .radius(GRIP_D * 0.5)
        .fill(Color::WHITE)
        .box_shadow(Shadow {
            blur: 5.0,
            y: 1.0,
            color: Color::BLACK.alpha(0.45),
            ..Shadow::default()
        })
        .shape_with(|[w, h], _| {
            let (x, y) = (w * 0.5, h * 0.5);
            let arrow = |side: f32| {
                vec![
                    [x + side * 3.0, y - 3.5],
                    [x + side * 6.5, y],
                    [x + side * 3.0, y + 3.5],
                ]
            };
            Shape::new()
                .stroke(arrow(-1.0), 1.7, INK)
                .stroke(arrow(1.0), 1.7, INK)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_strip_splits_the_tones_where_the_shader_does() {
        let shader = include_str!("../../../../prism-tools/tools/color_grading/shader.wgsl");
        for (name, value) in [
            (
                "ZONE_EDGE_STOPS_FROM_MIDDLE_GREY",
                ZONE_EDGE_STOPS_FROM_MIDDLE_GREY,
            ),
            (
                "ZONE_SOFTNESS_STOPS_AT_HALF_BLENDING",
                ZONE_SOFTNESS_STOPS_AT_HALF_BLENDING,
            ),
            ("BALANCE_STOPS_PER_UNIT", BALANCE_STOPS_PER_UNIT),
        ] {
            let line = format!("const {name} = {value:?};");
            assert!(shader.contains(&line), "the shader has no `{line}`");
        }
    }

    #[test]
    fn every_tone_keeps_a_place_on_the_strip_and_the_shares_add_up() {
        for balance in [-100.0, 0.0, 100.0] {
            for blending in [0.0, 50.0, 100.0] {
                let zones = Zones { balance, blending };
                for [from, to] in zones.spans() {
                    assert!(to - from > 0.1, "{balance}: {from}..{to}");
                }
                for x in [0.0, 0.3, 0.6, 1.0] {
                    let shares = zones.shares(x);
                    assert!((shares.iter().sum::<f32>() - 1.0).abs() < 1e-5);
                    assert!(shares.iter().all(|s| *s >= 0.0), "{shares:?}");
                }
            }
        }
    }

    #[test]
    fn a_border_follows_the_finger_that_drags_it() {
        let (width, dx) = (300.0, 24.0);
        let border = |balance: f32| {
            let zones = Zones {
                balance,
                blending: 50.0,
            };
            zones.borders()[0] * width
        };
        let dragged = balance_dragged_by(10.0, dx, width);
        assert!(
            (border(dragged) - border(10.0) - dx).abs() < 0.5,
            "{dragged}"
        );
    }
}
