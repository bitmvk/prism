use super::wheel_disc::lettered_point;
use super::*;
use crate::tool_panel::ParamItem;

const COLOR_GRADING: &str = "bitmvk.color_grading";
const BORDERS: usize = 2;
const BORDER_KEYS: [BorderKeys; BORDERS] = [
    BorderKeys {
        name: "Shadows to midtones",
        balance: "shadow_balance",
        blending: "shadow_blending",
    },
    BorderKeys {
        name: "Midtones to highlights",
        balance: "highlight_balance",
        blending: "highlight_blending",
    },
];

struct BorderKeys {
    name: &'static str,
    balance: &'static str,
    blending: &'static str,
}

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
const BALANCE_STOPS_PER_UNIT: f32 = 0.01;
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
const BORDER_HANDLE_W: f32 = 40.0;

pub(super) struct BorderRange<'a> {
    pub(super) balance: &'a ParamItem<'a>,
    pub(super) blending: &'a ParamItem<'a>,
}

pub(super) struct ToneRanges<'a>(pub(super) [BorderRange<'a>; BORDERS]);

impl<'a> ToneRanges<'a> {
    pub(super) fn of(ctl: &Ctl, items: &'a [ParamItem<'a>]) -> Option<Self> {
        if ctl.state.find_instance(ctl.id)?.tool().0 != COLOR_GRADING {
            return None;
        }
        let named = |key: &str| items.iter().find(|i| i.path == ParamPath::key(key));
        let range = |keys: &BorderKeys| {
            Some(BorderRange {
                balance: named(keys.balance)?,
                blending: named(keys.blending)?,
            })
        };
        let [dark, light] = &BORDER_KEYS;
        Some(Self([range(dark)?, range(light)?]))
    }

    pub(super) fn borders(&self) -> [&BorderRange<'a>; BORDERS] {
        self.0.each_ref()
    }

    pub(super) fn items(&self) -> impl Iterator<Item = &'a ParamItem<'a>> {
        self.0.iter().flat_map(|r| [r.balance, r.blending])
    }

    fn zones(&self) -> Zones {
        let value = |item: &ParamItem| match item.value.as_ref() {
            ParamValue::Float(x) => *x,
            other => panic!("{} of Color Grading is a number, not {other:?}", item.path),
        };
        Zones([0, 1].map(|i| Border {
            side: [-1.0, 1.0][i],
            balance: value(self.0[i].balance),
            blending: value(self.0[i].blending),
        }))
    }
}

#[derive(Clone, Copy)]
struct Border {
    side: f32,
    balance: f32,
    blending: f32,
}

impl Border {
    fn place(self) -> f32 {
        let stops =
            self.side * ZONE_EDGE_STOPS_FROM_MIDDLE_GREY + self.balance * BALANCE_STOPS_PER_UNIT;
        0.5 + stops / STOPS_FROM_BLACK_TO_WHITE
    }

    fn softness(self) -> f32 {
        let stops = ZONE_SOFTNESS_STOPS_AT_HALF_BLENDING * ((self.blending - 50.0) / 50.0).exp2();
        stops / STOPS_FROM_BLACK_TO_WHITE
    }

    fn share_above(self, x: f32) -> f32 {
        1.0 / (1.0 + ((self.place() - x) / self.softness()).exp())
    }
}

#[derive(Clone, Copy)]
struct Zones([Border; BORDERS]);

impl Zones {
    fn spans(self) -> [[f32; 2]; TONES] {
        let [dark, light] = self.0.map(Border::place);
        [[0.0, dark], [dark, light], [light, 1.0]]
    }

    fn shares(self, x: f32) -> [f32; TONES] {
        let [not_shadows, above_light] = self.0.map(|border| border.share_above(x));
        let highlights = above_light.min(not_shadows);
        [1.0 - not_shadows, not_shadows - highlights, highlights]
    }
}

fn balance_dragged_by(start: f32, dx: f32, strip_w: f32) -> f32 {
    let stops = dx / strip_w * STOPS_FROM_BLACK_TO_WHITE;
    let (lo, hi) = BALANCE_RANGE;
    let balance = (start + stops / BALANCE_STOPS_PER_UNIT).clamp(lo, hi);
    ValueFormat::of(ParamUnit::Strength, BALANCE_RANGE, 0.0)
        .as_a_drag_sets_it(balance, BALANCE_RANGE)
}

#[derive(Clone, Copy)]
struct ToneColor {
    tint: [f32; 3],
    light: f32,
}

impl ToneColor {
    fn of(tone: WheelVal) -> Self {
        const TINT: f32 = 0.75;
        const LIGHT: f32 = 0.15;
        let [r, g, b] = prism_core::saturated_srgb_at_wheel_hue(tone.hue);
        let luma = 0.3 * r + 0.59 * g + 0.11 * b;
        Self {
            tint: [r, g, b].map(|hue| (hue - luma) * tone.sat * TINT),
            light: tone.lum * LIGHT,
        }
    }
}

fn graded(tones: [ToneColor; TONES], zones: Zones, x: f32) -> Color {
    const DARKEST: f32 = 0.05;
    const LIGHTEST: f32 = 0.93;
    const TINT_FADES_IN_AFTER_BLACK_OVER: f32 = 1.0 / 7.0;
    const TINT_FADES_OUT_BEFORE_WHITE_OVER: f32 = 1.0 / 9.0;
    let fade = (x / TINT_FADES_IN_AFTER_BLACK_OVER).min(1.0)
        * ((1.0 - x) / TINT_FADES_OUT_BEFORE_WHITE_OVER).min(1.0);
    let mut out = [DARKEST + (LIGHTEST - DARKEST) * x; 3];
    for (ToneColor { tint, light }, share) in tones.into_iter().zip(zones.shares(x)) {
        for (channel, tint) in out.iter_mut().zip(tint) {
            *channel += (tint * fade + light) * share;
        }
    }
    color_from_srgb(out)
}

pub(super) struct ToneStrip<'a> {
    pub(super) ranges: &'a ToneRanges<'a>,
    pub(super) tones: [&'a WheelEntry<'a>; TONES],
    pub(super) keys: [String; TONES],
    pub(super) group: String,
    pub(super) a_tap_scrolls_to_the_picked: bool,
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
    let tones = strip.tones.map(|w| ToneColor::of(w.value));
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
    let spans = zones.spans();
    for (i, ([from, to], key)) in spans.into_iter().zip(strip.keys).enumerate() {
        let wheel = strip.tones[i];
        let picked = strip.picked == Some(i);
        let d = if picked { PICKED_POINT_D } else { POINT_D };
        let letter = wheel.letter();
        let scrolls = strip.a_tap_scrolls_to_the_picked;
        let (id, group) = (ctl.id, strip.group.clone());
        let span = el()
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
            .on_press(move |s: &mut State, tx: &mut Tx| {
                tx.instant();
                s.session.picks.select_wheel(id, &group, i);
                if scrolls {
                    wheel_panel::scroll_to_the_picked_tone(s, tx);
                }
            })
            .child(lettered_point(letter, TONE_FILLS[i], d, picked));
        out = out.child(span);
    }
    let handles = (zones.0.into_iter())
        .zip(&strip.ranges.0)
        .zip(&BORDER_KEYS)
        .map(|((border, range), keys)| {
            border_handle(ctl.id, border, range, keys, strip.borders, width)
        });
    out.children(handles)
}

fn border_handle(
    id: InstanceId,
    border: Border,
    range: &BorderRange,
    keys: &BorderKeys,
    shown: BordersOnTheStrip,
    strip_w: f32,
) -> El {
    let handle = el()
        .absolute(border.place() * strip_w - BORDER_HANDLE_W * 0.5, 0.0)
        .size(BORDER_HANDLE_W, TOUCH_H);
    let line = el()
        .absolute(
            BORDER_HANDLE_W * 0.5 - 0.75,
            STRIP_TOP_IN_TOUCH_AREA + BORDER_LINE_INSET,
        )
        .size(1.5, STRIP_H - 2.0 * BORDER_LINE_INSET)
        .fill(Color::WHITE.alpha(0.55))
        .a11y_hidden();
    let band_w = border.softness() * BAND_SOFTNESSES_WIDE * strip_w;
    let grip_in_its_band = el()
        .absolute(
            (BORDER_HANDLE_W - band_w) * 0.5,
            STRIP_TOP_IN_TOUCH_AREA + BAND_INSET,
        )
        .size(band_w, STRIP_H - 2.0 * BAND_INSET)
        .radius(7.0)
        .center()
        .fill(Color::WHITE.alpha(0.26))
        .a11y_hidden()
        .child(grip());
    let handle = match shown {
        BordersOnTheStrip::Still => return handle.child(line),
        BordersOnTheStrip::Movable => handle.child(grip_in_its_band),
        BordersOnTheStrip::MovableWithGripsUnderThePointer => handle
            .child(line.group_opacity(1.0, 0.0))
            .child(grip_in_its_band.group_opacity(0.0, 1.0)),
    };
    let handle = handle
        .key(super::keys::tone_border(id, keys.balance))
        .role("slider")
        .label(format!("{} border", keys.name));
    moves_the_border(handle, id, range.balance, strip_w)
}

fn moves_the_border(handle: El, id: InstanceId, balance: &ParamItem, strip_w: f32) -> El {
    let drag_key = param_key(id, &balance.path);
    let ParamKind::Float { default, .. } = *balance.kind else {
        panic!("{} of Color Grading is a number", balance.path);
    };
    let balance = Field::param(balance.path.clone());
    handle
        .touch_drags_at_once()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.drag_moved.remove(&drag_key);
                if d.clicks >= 2 {
                    set_param(s, id, &balance, default, Progress::Completed);
                }
                d.data = current_scalar(s, id, &balance).unwrap_or(default);
            }
            Phase::Move => {
                if d.dx.abs() >= DRAG_SLOP {
                    note_the_drag_moved(s, &drag_key);
                }
                if s.drag_moved.contains(&drag_key) {
                    tx.instant();
                    let next = balance_dragged_by(d.data, d.dx, strip_w);
                    set_param(s, id, &balance, next, Progress::GestureStep);
                }
            }
            Phase::Up if d.cancelled() => take_back_a_drag(s, &drag_key),
            Phase::Up => {
                if s.drag_moved.remove(&drag_key) {
                    let to = balance_dragged_by(d.data, d.dx, strip_w);
                    set_param(s, id, &balance, to, Progress::Completed);
                }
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

    fn zones(balances: [f32; BORDERS], blendings: [f32; BORDERS]) -> Zones {
        Zones([0, 1].map(|i| Border {
            side: [-1.0, 1.0][i],
            balance: balances[i],
            blending: blendings[i],
        }))
    }

    #[test]
    fn every_tone_keeps_a_place_on_the_strip_and_the_shares_add_up() {
        const ENDS: [f32; 3] = [-100.0, 0.0, 100.0];
        for balances in ENDS.into_iter().flat_map(|a| ENDS.map(|b| [a, b])) {
            for blendings in [[0.0, 0.0], [50.0, 50.0], [0.0, 100.0], [100.0, 0.0]] {
                let zones = zones(balances, blendings);
                for [from, to] in zones.spans() {
                    assert!(to - from > 0.1, "{balances:?}: {from}..{to}");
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
        for i in 0..BORDERS {
            let place = |balance: f32| zones([balance; 2], [50.0; 2]).0[i].place() * width;
            let dragged = balance_dragged_by(-10.0, dx, width);
            assert!(
                (place(dragged) - place(-10.0) - dx).abs() < 0.5,
                "{dragged}"
            );
        }
    }
}
