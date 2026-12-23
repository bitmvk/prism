use super::tone_saturation::ideal_share_of;
use super::wheel_hold::{Hold, WheelHold};
use super::*;

const PUCK_ROOM_INSIDE_DISC_RIM_PT: f32 = 13.0;
const DIAL_ROOM_AROUND_DISC_PT: f32 = 13.0;
const DIAL_FROM_EDGE_PT: f32 = 6.0;
const DIAL_W_PT: f32 = 2.5;
const DIAL_COLOR: Color = Color {
    r: 0.045,
    g: 0.045,
    b: 0.045,
    a: 1.0,
};
const KNOB_FROM_EDGE_PT: f32 = 9.5;
const KNOB_OUTER_R_PT: f32 = 9.0;
const KNOB_FACE_R_PT: f32 = 6.0;
const POINT_D_PT: f32 = 18.0;
const PICKED_POINT_D_PT: f32 = 25.0;
const POINTS_COVER_EACH_OTHER_WITHIN_PT: f32 = 12.0;
const HELD_ANGLE_W_PT: f32 = 1.5;
const HELD_ANGLE_COLOR: Color = Color {
    r: 1.0,
    g: 1.0,
    b: 1.0,
    a: 0.75,
};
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
const PUCK_OUTER_R_PT: f32 = 11.9;
const PUCK_FACE_R_PT: f32 = 9.2;
const PUCK_DOT_R_PT: f32 = 2.65;

#[derive(Clone, Copy)]
pub(crate) struct WheelFrame {
    size: f32,
    room_around_disc: f32,
}

impl WheelFrame {
    pub(crate) fn bare(size: f32) -> Self {
        Self {
            size,
            room_around_disc: 0.0,
        }
    }

    pub(crate) fn with_a_dial(size: f32) -> Self {
        Self {
            size,
            room_around_disc: DIAL_ROOM_AROUND_DISC_PT,
        }
    }

    pub(crate) fn center(self) -> [f32; 2] {
        [self.size * 0.5; 2]
    }

    pub(crate) fn reach(self) -> f32 {
        (self.size * 0.5 - self.room_around_disc - PUCK_ROOM_INSIDE_DISC_RIM_PT).max(1.0)
    }

    pub(crate) fn point(self, value: WheelVal) -> [f32; 2] {
        wheel_point(value.hue, value.sat, self.center(), self.reach())
    }

    pub(crate) fn knob(self, hue: f32) -> [f32; 2] {
        wheel_point(hue, 1.0, self.center(), self.size * 0.5 - KNOB_FROM_EDGE_PT)
    }

    pub(crate) fn rim_radius(self) -> f32 {
        self.size * 0.5 - self.room_around_disc
    }

    pub(crate) fn rim(self, hue: f32) -> [f32; 2] {
        wheel_point(hue, 1.0, self.center(), self.rim_radius())
    }

    pub(crate) fn hue_and_sat_at(self, [x, y]: [f32; 2]) -> (f32, f32) {
        wheel_from_point(x, y, self.center(), self.reach())
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum PointFace {
    Puck,
    Letter { letter: char, fill: Color },
}

#[derive(Clone)]
pub(crate) struct DiscPoint {
    pub(crate) path: ParamPath,
    pub(crate) wheel: usize,
    pub(crate) value: WheelVal,
    pub(crate) default: WheelVal,
    pub(crate) hold: WheelHold,
    pub(crate) face: PointFace,
}

impl DiscPoint {
    fn is_tied(&self) -> bool {
        self.hold.hue == Hold::SetByTheTool
    }
}

pub(crate) struct Disc {
    pub(crate) key: String,
    pub(crate) label: String,
    pub(crate) frame: WheelFrame,
    pub(crate) points: Vec<DiscPoint>,
    pub(crate) picked: Option<usize>,
    pub(crate) turned_together_by: Option<ParamPath>,
    pub(crate) group: String,
    pub(crate) a_tap_scrolls_to_the_picked: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct WheelGrab {
    held: Held,
    from: Vec<(ParamPath, WheelVal)>,
    on_a_point: bool,
    moved: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Held {
    Point(WheelHold),
    EveryPointAtOnce { under_the_finger: usize },
    Rim,
}

impl Disc {
    fn turning(&self) -> Option<&DiscPoint> {
        let leader = self.turned_together_by.as_ref()?;
        self.points.iter().find(|p| p.path == *leader)
    }

    fn is_picked(&self, i: usize) -> bool {
        self.picked == Some(i)
    }

    fn grab_at(
        &self,
        at: [f32; 2],
        live: impl Fn(&ParamPath) -> Option<WheelVal>,
    ) -> Option<Grabbed> {
        let place_of = |p: &DiscPoint| self.frame.point(p.value);
        let nearest = (self.points.iter().enumerate())
            .min_by(|a, b| distance(place_of(a.1), at).total_cmp(&distance(place_of(b.1), at)))
            .map(|(i, nearest)| {
                let covers = |picked: &usize| {
                    let picked = place_of(&self.points[*picked]);
                    distance(picked, place_of(nearest)) < POINTS_COVER_EACH_OTHER_WITHIN_PT
                };
                self.picked.filter(covers).unwrap_or(i)
            })
            .map(|i| (i, distance(place_of(&self.points[i]), at)))
            .filter(|(_, away)| *away <= PUCK_HIT_R);
        if let Some(leader) = self.turning() {
            let away = distance(self.frame.knob(leader.value.hue), at);
            if away <= PUCK_HIT_R && nearest.is_none_or(|(_, point_away)| away < point_away) {
                return Some(Grabbed {
                    point: None,
                    grab: WheelGrab {
                        held: Held::Rim,
                        from: vec![(leader.path.clone(), live(&leader.path)?)],
                        on_a_point: false,
                        moved: false,
                    },
                });
            }
        }
        let i = nearest.map(|(i, _)| i).or(self.picked)?;
        let point = &self.points[i];
        let on_a_point = nearest.is_some();
        let tied = || self.points.iter().filter(|p| p.is_tied());
        let everything_is_untinted = tied().all(|p| p.value.sat == 0.0);
        let grab = match self.turning() {
            Some(leader) if point.is_tied() && everything_is_untinted => {
                let others = tied().filter(|p| p.path != leader.path);
                let from: Option<Vec<_>> = std::iter::once(leader)
                    .chain(others)
                    .map(|p| Some((p.path.clone(), live(&p.path)?)))
                    .collect();
                let from = from?;
                let under_the_finger = from.iter().position(|(path, _)| *path == point.path)?;
                WheelGrab {
                    held: Held::EveryPointAtOnce { under_the_finger },
                    from,
                    on_a_point,
                    moved: false,
                }
            }
            _ => WheelGrab {
                held: Held::Point(point.hold),
                from: vec![(point.path.clone(), live(&point.path)?)],
                on_a_point,
                moved: false,
            },
        };
        Some(Grabbed {
            point: Some(GrabbedPoint {
                index: i,
                under_the_press: on_a_point,
            }),
            grab,
        })
    }

    fn reset_of(&self, i: usize, live: WheelVal) -> WheelVal {
        let point = &self.points[i];
        match point.is_tied() {
            true => WheelVal {
                hue: live.hue,
                ..point.default
            },
            false => point.default,
        }
    }
}

struct Grabbed {
    point: Option<GrabbedPoint>,
    grab: WheelGrab,
}

struct GrabbedPoint {
    index: usize,
    under_the_press: bool,
}

impl WheelGrab {
    fn dragged_by(
        &self,
        [dx, dy]: [f32; 2],
        frame: WheelFrame,
        live: impl Fn(&ParamPath) -> Option<WheelVal>,
    ) -> Vec<(ParamPath, WheelVal)> {
        let (path, start) = &self.from[0];
        let now = live(path).unwrap_or(*start);
        let moved_from = |[x, y]: [f32; 2]| [x + dx, y + dy];
        match self.held {
            Held::Point(hold) => {
                let to = moved_from(frame.point(*start));
                vec![(path.clone(), wheel_dragged_to(now, hold, to, frame))]
            }
            Held::Rim => {
                let (hue, _) = frame.hue_and_sat_at(moved_from(frame.knob(start.hue)));
                vec![(
                    path.clone(),
                    WheelVal {
                        hue: whole_hue(hue),
                        ..now
                    },
                )]
            }
            Held::EveryPointAtOnce { under_the_finger } => {
                let (held_path, held) = &self.from[under_the_finger];
                let at = wheel_dragged_to(
                    *held,
                    WheelHold::default(),
                    moved_from(frame.center()),
                    frame,
                );
                let turned = at.hue - held.hue;
                let per_share = at.sat / ideal_share_of(held_path);
                (self.from.iter())
                    .map(|(path, start)| {
                        let turned_and_tinted = WheelVal {
                            hue: (start.hue + turned).rem_euclid(360.0),
                            sat: (per_share * ideal_share_of(path)).min(1.0),
                            lum: start.lum,
                        };
                        (path.clone(), turned_and_tinted)
                    })
                    .collect()
            }
        }
    }
}

fn distance(a: [f32; 2], b: [f32; 2]) -> f32 {
    (a[0] - b[0]).hypot(a[1] - b[1])
}

pub(crate) fn whole_hue(hue: f32) -> f32 {
    ValueFormat::of(ParamUnit::Degrees, HUE_RANGE, 0.0).as_a_drag_sets_it(hue, HUE_RANGE)
}

pub(crate) fn wheel_dragged_to(
    from: WheelVal,
    hold: WheelHold,
    to: [f32; 2],
    frame: WheelFrame,
) -> WheelVal {
    let (mut hue, mut sat) = frame.hue_and_sat_at(to);
    if hold.hue.holds() {
        let turned_away = (hue - from.hue).to_radians();
        (hue, sat) = (from.hue, (sat * turned_away.cos()).max(0.0));
    }
    if hold.saturation.holds() {
        sat = from.sat;
    }
    WheelVal {
        hue: match hold.hue {
            Hold::Loose => whole_hue(hue),
            Hold::LockedByHand | Hold::SetByTheTool => hue,
        },
        sat: match hold.saturation {
            Hold::Loose => ValueFormat::WHOLE_PERCENT_OF_ONE.as_a_drag_sets_it(sat, (0.0, 1.0)),
            Hold::LockedByHand | Hold::SetByTheTool => sat,
        },
        lum: from.lum,
    }
}

fn choose_wheels(
    s: &mut State,
    id: InstanceId,
    wheels: Vec<(ParamPath, WheelVal)>,
    progress: Progress,
) {
    let choices = (wheels.into_iter())
        .map(|(path, value)| (path, ParamValue::Wheel(value)))
        .collect();
    crate::choose(s, id, choices, progress);
}

pub(crate) fn wheel_face(ctl: &Ctl, frame: WheelFrame) -> El {
    let disc_d = 2.0 * frame.rim_radius();
    let px = (disc_d * ctl.scale.clamp(0.5, 6.0)).round().max(16.0) as u32;
    el().absolute(frame.room_around_disc, frame.room_around_disc)
        .size(disc_d, disc_d)
        .key("wheel-face")
        .radius(disc_d * 0.5)
        .pixels(&wheel_pixels(&ctl.state.ramps, px))
        .a11y_hidden()
}

pub(crate) fn turning_dial(shape: Shape, frame: WheelFrame, hue: f32) -> Shape {
    let mut dial = circle(frame.center(), frame.size * 0.5 - DIAL_FROM_EDGE_PT);
    dial.push(dial[0]);
    let knob = frame.knob(hue);
    shape
        .stroke(dial, DIAL_W_PT, DIAL_COLOR)
        .stroke(
            vec![frame.rim(hue), knob],
            HELD_ANGLE_W_PT,
            HELD_ANGLE_COLOR,
        )
        .fill(circle(knob, KNOB_OUTER_R_PT), Color::WHITE)
        .fill(circle(knob, KNOB_FACE_R_PT), wheel_color(hue, 1.0))
}

pub(crate) fn disc(ctl: &Ctl, disc: Disc) -> El {
    let (id, frame) = (ctl.id, disc.frame);
    let size = frame.size;
    let mut out = el()
        .key(disc.key.clone())
        .size(size, size)
        .role("slider")
        .label(disc.label.clone())
        .child(wheel_face(ctl, frame))
        .child(lines_under_the_points(&disc))
        .touch_drags_at_once();
    for i in points_with_the_picked_one_on_top(&disc) {
        out = out.child(point_el(&disc, i));
    }
    out.on_drag(move |s: &mut State, d: &mut Drag, tx| {
        let live = |s: &State, path: &ParamPath| match current_value(s, id, path) {
            Some(ParamValue::Wheel(w)) => Some(*w),
            _ => None,
        };
        match d.phase {
            Phase::Down => {
                s.wheel_drag = None;
                let Some(Grabbed { point, grab }) = disc.grab_at([d.x, d.y], |path| live(s, path))
                else {
                    return;
                };
                if let Some(GrabbedPoint {
                    index,
                    under_the_press: true,
                }) = point
                {
                    tx.instant();
                    let point = &disc.points[index];
                    s.session.picks.select_wheel(id, &disc.group, point.wheel);
                    if d.clicks >= 2 {
                        let now = live(s, &point.path).unwrap_or(point.value);
                        let reset = vec![(point.path.clone(), disc.reset_of(index, now))];
                        return choose_wheels(s, id, reset, Progress::Completed);
                    }
                }
                s.wheel_drag = Some(grab);
            }
            Phase::Move => {
                let Some(mut grab) = s.wheel_drag.take() else {
                    return;
                };
                grab.moved |= d.dx.hypot(d.dy) >= DRAG_SLOP;
                if grab.moved {
                    tx.instant();
                    let next = grab.dragged_by([d.dx, d.dy], frame, |path| live(s, path));
                    choose_wheels(s, id, next, Progress::GestureStep);
                }
                s.wheel_drag = Some(grab);
            }
            Phase::Up => {
                let Some(mut grab) = s.wheel_drag.take() else {
                    return;
                };
                if d.cancelled() {
                    if grab.moved {
                        choose_wheels(s, id, grab.from, Progress::Completed);
                    }
                    return;
                }
                grab.moved |= d.dx.hypot(d.dy) >= DRAG_SLOP;
                if grab.moved {
                    let next = grab.dragged_by([d.dx, d.dy], frame, |path| live(s, path));
                    choose_wheels(s, id, next, Progress::Completed);
                } else if grab.on_a_point && disc.a_tap_scrolls_to_the_picked {
                    wheel_panel::scroll_to_the_picked_tone(s, tx);
                }
            }
        }
    })
}

fn lines_under_the_points(disc: &Disc) -> El {
    let frame = disc.frame;
    let knob_hue = disc.turning().map(|leader| leader.value.hue);
    let held_hues: Vec<f32> = (disc.points.iter().enumerate())
        .filter(|(i, p)| {
            (knob_hue.is_some() && p.is_tied()) || (disc.picked == Some(*i) && p.hold.hue.holds())
        })
        .map(|(_, p)| p.value.hue)
        .collect();
    el().key(if knob_hue.is_some() {
        "dial-and-lines"
    } else {
        "lines"
    })
    .absolute(0.0, 0.0)
    .size(frame.size, frame.size)
    .a11y_hidden()
    .shape_with(move |_, _| {
        let c = frame.center();
        let mut shape = Shape::new();
        for hue in &held_hues {
            shape = shape.stroke(vec![c, frame.rim(*hue)], HELD_ANGLE_W_PT, HELD_ANGLE_COLOR);
        }
        match knob_hue {
            Some(hue) => turning_dial(shape, frame, hue),
            None => shape,
        }
    })
}

fn points_with_the_picked_one_on_top(disc: &Disc) -> Vec<usize> {
    let mut points: Vec<usize> = (0..disc.points.len()).collect();
    points.sort_by_key(|i| disc.is_picked(*i));
    points
}

fn point_el(disc: &Disc, i: usize) -> El {
    let picked = disc.is_picked(i);
    let point = &disc.points[i];
    let [x, y] = disc.frame.point(point.value);
    let shown = match point.face {
        PointFace::Puck => el()
            .absolute(0.0, 0.0)
            .size(disc.frame.size, disc.frame.size)
            .a11y_hidden()
            .shape_with(move |_, _| puck([x, y])),
        PointFace::Letter { letter, fill } => {
            let d = if picked {
                PICKED_POINT_D_PT
            } else {
                POINT_D_PT
            };
            lettered_point(letter, fill, d, picked).absolute(x - d * 0.5, y - d * 0.5)
        }
    };
    shown.key(super::keys::disc_point(&disc.key, &point.path))
}

pub(crate) fn lettered_point(letter: char, fill: Color, d: f32, picked: bool) -> El {
    const LETTER_SHARE_OF_POINT: f32 = 0.46;
    let ink = if fill.luminance() > 0.5 {
        Color::BLACK
    } else {
        Color::WHITE
    };
    el().size(d, d)
        .radius(d * 0.5)
        .center()
        .fill(fill)
        .border(
            if picked { 2.5 } else { 1.5 },
            if picked {
                tok::accent(0, true)
            } else {
                Color::WHITE.alpha(0.9)
            },
        )
        .box_shadow(Shadow {
            blur: 5.0,
            y: 1.0,
            color: Color::BLACK.alpha(0.4),
            ..Shadow::default()
        })
        .a11y_hidden()
        .child(
            text(letter.to_string())
                .font(TextStyle::new(d * LETTER_SHARE_OF_POINT, 700.0))
                .color(ink),
        )
}

fn puck(at: [f32; 2]) -> Shape {
    let shadow = [at[0] + 0.6, at[1] + 1.8];
    Shape::new()
        .fill(
            circle(shadow, PUCK_OUTER_R_PT + 0.8),
            Color::BLACK.alpha(0.05),
        )
        .fill(
            circle(shadow, PUCK_OUTER_R_PT + 0.2),
            Color::BLACK.alpha(0.07),
        )
        .fill(circle(at, PUCK_OUTER_R_PT), PUCK_RING)
        .fill(circle(at, PUCK_FACE_R_PT), Color::WHITE)
        .fill(circle(at, PUCK_DOT_R_PT), PUCK_DOT)
}
