use super::wheel_disc::{WheelFrame, turning_dial, wheel_face, whole_hue};
use super::*;
use crate::tool_panel::ParamItem;
use prism_core::params::{HueZones, HueZonesShape};

const POINTER_WHEEL_MAX_PT: f32 = 224.0;
const BESIDE_WHEEL_MIN_PT: f32 = 120.0;
const BESIDE_WHEEL_MAX_PT: f32 = 200.0;
const BESIDE_GAP: f32 = 12.0;
const COLUMN_MIN_W: f32 = 162.0;
const PILL_ROW_H: f32 = crate::option_dropdown::PILL_H + 4.0;
const OUTSIDE_THE_ZONES: Color = Color {
    r: 0.0,
    g: 0.0,
    b: 0.0,
    a: 0.68,
};
const ZONE_EDGE_W_PT: f32 = 1.5;
const DEGREES_PER_ARC_STEP: f32 = 3.0;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PhotoHues([f32; PhotoHues::STEPS]);

impl PhotoHues {
    const STEPS: usize = 90;
    const DEGREES_PER_STEP: f32 = 360.0 / Self::STEPS as f32;
    const PULL_TOWARDS_THE_ZONE_CENTERS_PER_DEGREE: f32 = 2e-4;

    pub(crate) fn of(histogram: &CurveHistogram) -> Option<Self> {
        let turns_at = |step: usize| {
            let degrees = step as f32 * Self::DEGREES_PER_STEP;
            prism_core::oklab_radians_of_wheel_hue(degrees) / TAU
        };
        let up_to = |turns: f32| {
            let bins = turns * histogram.hue.len() as f32;
            let whole = (bins as usize).min(histogram.hue.len());
            let part = histogram.hue.get(whole).copied().unwrap_or(0.0) * bins.fract();
            histogram.hue[..whole].iter().sum::<f32>() + part
        };
        let all: f32 = histogram.hue.iter().sum();
        let steps: [f32; Self::STEPS] = std::array::from_fn(|step| {
            let (from, to) = (turns_at(step), turns_at((step + 1) % Self::STEPS));
            let past_the_seam = if to < from { all } else { 0.0 };
            (up_to(to) + past_the_seam - up_to(from)).max(0.0)
        });
        let most = steps.iter().copied().fold(0.0, f32::max);
        (most > 0.0).then(|| Self(steps.map(|share| share / most)))
    }

    fn degrees_of(step: usize) -> f32 {
        (step as f32 + 0.5) * Self::DEGREES_PER_STEP
    }

    fn distance_from(&self, zones: HueZones) -> f32 {
        (self.0.iter().enumerate())
            .map(|(step, share)| {
                let hue = Self::degrees_of(step);
                let nearest = (zones.zones())
                    .map(|zone| {
                        let from_center = degrees_apart(hue, zone.center_degrees);
                        let outside = (from_center - zone.width_degrees * 0.5).max(0.0);
                        outside
                            + from_center
                                * from_center
                                * Self::PULL_TOWARDS_THE_ZONE_CENTERS_PER_DEGREE
                    })
                    .fold(f32::INFINITY, f32::min);
                share * nearest
            })
            .sum()
    }

    pub(crate) fn best_angle_for(&self, shape: HueZonesShape) -> f32 {
        (0..360)
            .map(|angle| angle as f32)
            .map(|angle| (angle, self.distance_from(HueZones { shape, angle })))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0.0, |(angle, _)| angle)
    }
}

fn degrees_apart(a: f32, b: f32) -> f32 {
    ((a - b + 180.0).rem_euclid(360.0) - 180.0).abs()
}

pub(crate) fn shape_name(shape: HueZonesShape) -> &'static str {
    match shape {
        HueZonesShape::Monochromatic => "Monochromatic",
        HueZonesShape::Analogous => "Analogous",
        HueZonesShape::RightAngle => "Right angle",
        HueZonesShape::Complementary => "Complementary",
        HueZonesShape::Half => "Half",
        HueZonesShape::Split => "Split",
        HueZonesShape::DoubleSplit => "Double split",
    }
}

fn photo_hues(ctl: &Ctl) -> Option<PhotoHues> {
    PhotoHues::of(ctl.state.curve_histogram_for(ctl.id)?)
}

pub(crate) struct HueZonesWheel<'a> {
    ctl: &'a Ctl<'a>,
    path: &'a ParamPath,
    label: &'a str,
    zones: HueZones,
}

impl<'a> HueZonesWheel<'a> {
    pub(crate) fn of(ctl: &'a Ctl<'a>, items: &'a [ParamItem<'a>]) -> Option<Self> {
        items.iter().find_map(|item| match item.value.as_ref() {
            ParamValue::HueZones(zones) => Some(Self {
                ctl,
                path: &item.path,
                label: &item.label,
                zones: *zones,
            }),
            _ => None,
        })
    }

    pub(crate) fn with_rows(&self, rows: impl FnOnce(&Ctl) -> Vec<El>) -> Vec<El> {
        let width = self.ctl.width;
        let room = crate::panel_room(self.ctl.state);
        if !room.is_finite() {
            let wheel = row()
                .w_full()
                .py(4.0)
                .justify_center()
                .child(self.wheel(width.min(POINTER_WHEEL_MAX_PT)));
            return std::iter::once(wheel).chain(rows(self.ctl)).collect();
        }
        let size = (room.min(BESIDE_WHEEL_MAX_PT))
            .min(width - COLUMN_MIN_W - BESIDE_GAP)
            .max(BESIDE_WHEEL_MIN_PT);
        let column = self.ctl.sized(width - size - BESIDE_GAP, self.ctl.fit);
        vec![
            row()
                .w_full()
                .gap(BESIDE_GAP)
                .child(self.wheel(size))
                .child(col().w(column.width).children(rows(&column))),
        ]
    }

    fn wheel(&self, size: f32) -> El {
        let frame = WheelFrame::with_a_dial(size);
        let (id, path) = (self.ctl.id, self.path.clone());
        let (zones, hues) = (self.zones, photo_hues(self.ctl));
        let key = keys::disc(&param_key(id, self.path));
        let drag_key = key.clone();
        let angle_field = Field::param(path).comp(0);
        let turned_by = move |d: &Drag| {
            let (from, _) = frame.hue_and_sat_at([d.x - d.dx, d.y - d.dy]);
            let (to, _) = frame.hue_and_sat_at([d.x, d.y]);
            to - from
        };
        el().key(key)
            .size(size, size)
            .role("slider")
            .label(format!("{}, turn the zones", self.label))
            .range_value(f64::from(zones.angle), 0.0, 360.0)
            .child(wheel_face(self.ctl, frame))
            .child(
                el().absolute(0.0, 0.0)
                    .size(size, size)
                    .a11y_hidden()
                    .shape_with(move |_, _| zones_and_photo_hues(frame, zones, hues.as_ref())),
            )
            .touch_drags_at_once()
            .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
                Phase::Down => {
                    d.data = current_scalar(s, id, &angle_field).unwrap_or(zones.angle);
                }
                Phase::Move => {
                    if d.dx.hypot(d.dy) >= DRAG_SLOP {
                        note_the_drag_moved(s, &drag_key);
                    }
                    if s.drag_moved.contains(&drag_key) {
                        tx.instant();
                        let angle = whole_hue((d.data + turned_by(d)).rem_euclid(360.0));
                        set_param(s, id, &angle_field, angle, Progress::GestureStep);
                    }
                }
                Phase::Up if d.cancelled() => take_back_a_drag(s, &drag_key),
                Phase::Up => {
                    if s.drag_moved.remove(&drag_key) {
                        let angle = whole_hue((d.data + turned_by(d)).rem_euclid(360.0));
                        set_param(s, id, &angle_field, angle, Progress::Completed);
                    }
                }
            })
    }
}

fn arc(frame: WheelFrame, from: f32, to: f32) -> Vec<[f32; 2]> {
    let steps = ((to - from) / DEGREES_PER_ARC_STEP).ceil().max(1.0) as usize;
    (0..=steps)
        .map(|n| frame.rim(from + (to - from) * n as f32 / steps as f32))
        .collect()
}

fn wedge(frame: WheelFrame, from: f32, to: f32) -> Vec<[f32; 2]> {
    let mut points = arc(frame, from, to);
    points.push(frame.center());
    points
}

fn zones_and_photo_hues(frame: WheelFrame, zones: HueZones, hues: Option<&PhotoHues>) -> Shape {
    let mut edges: Vec<(f32, f32)> = (zones.zones())
        .map(|zone| {
            let from = zone.center_degrees - zone.width_degrees * 0.5;
            (from, from + zone.width_degrees)
        })
        .collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0));
    let starts_after = |i: usize| match edges.get(i + 1) {
        Some((from, _)) => *from,
        None => edges[0].0 + 360.0,
    };
    let mut shape = Shape::new();
    for (i, (_, to)) in edges.iter().enumerate() {
        shape = shape.fill(wedge(frame, *to, starts_after(i)), OUTSIDE_THE_ZONES);
    }
    if let Some(hues) = hues {
        shape = photo_hues_on_the_wheel(shape, frame, hues);
    }
    for (from, to) in &edges {
        let mut outline = wedge(frame, *from, *to);
        outline.push(outline[0]);
        shape = shape.stroke(outline, ZONE_EDGE_W_PT, Color::WHITE);
    }
    turning_dial(shape, frame, zones.angle)
}

fn photo_hues_on_the_wheel(shape: Shape, frame: WheelFrame, hues: &PhotoHues) -> Shape {
    const QUIETEST_SHOWN: f32 = 0.01;
    const BAR_SHARE_OF_STEP: f32 = 0.36;
    let half = PhotoHues::DEGREES_PER_STEP * BAR_SHARE_OF_STEP;
    let center = frame.center();
    (hues.0.iter().enumerate())
        .filter(|(_, share)| **share > QUIETEST_SHOWN)
        .fold(shape, |shape, (step, share)| {
            let hue = PhotoHues::degrees_of(step);
            let reach = frame.rim_radius() * share.sqrt();
            let bar = vec![
                center,
                wheel_point(hue - half, 1.0, center, reach),
                wheel_point(hue + half, 1.0, center, reach),
            ];
            shape.fill(bar, Color::WHITE.alpha(0.8))
        })
}

pub(crate) fn hue_zones_rows_height() -> crate::tool_panel::Rows {
    crate::tool_panel::Rows::fixed(PILL_ROW_H) + crate::tool_panel::Rows::sliders(1)
}

pub(crate) fn hue_zones_rows(ctl: &Ctl, p: Param<HueZones>) -> El {
    let Param {
        path,
        label,
        value,
        default,
    } = p;
    let pill = crate::option_dropdown::pill(
        ctl.state,
        ctl.id,
        path,
        label,
        shape_name(value.shape),
        zones_glyph(value),
    )
    .w(ctl.width)
    .h(PILL_ROW_H);
    let angle = slider(Slider {
        id: ctl.id,
        path: &Field::param(path.clone()).comp(0),
        label: "Angle",
        value: value.angle,
        default: default.angle,
        range: HUE_RANGE,
        step: 0.0,
        format: ValueFormat::of(ParamUnit::Degrees, HUE_RANGE, 0.0),
        width: ctl.width,
        track: SliderTrack::Gradient(wheel_hue_track(&ctl.state.ramps, ctl.width, ctl.scale)),
        lock: Some(best_fit_button(ctl, path, value)),
        pick: None,
        fit: ctl.fit,
    });
    col().w_full().child(pill).child(angle)
}

fn best_fit_button(ctl: &Ctl, path: &ParamPath, zones: HueZones) -> El {
    const SHOWN_H: f32 = 18.0;
    const TOUCH_H: f32 = 34.0;
    const WHY: &str = "Turn the zones to where the photo has most of its color";
    let t = tok::theme(true);
    let hues = photo_hues(ctl);
    let touch_h = match ctl.fit {
        SliderFit::Touch { .. } => TOUCH_H,
        SliderFit::Pointer => SHOWN_H,
    };
    let (id, path) = (ctl.id, path.clone());
    row()
        .h(touch_h)
        .my((SHOWN_H - touch_h) * 0.5)
        .center_y()
        .into_button(
            keys::best_fit(&param_key(id, &path)),
            "Best fit",
            ButtonFeel::Plain,
        )
        .help(WHY)
        .el()
        .child(
            row()
                .h(SHOWN_H)
                .px(7.0)
                .center_y()
                .radius(SHOWN_H * 0.5)
                .fill(t.control_off)
                .border(1.0, t.card_border)
                .a11y_hidden()
                .child(
                    text("Best fit")
                        .font(TextStyle::new(11.0, 600.0))
                        .color(t.text)
                        .nowrap(),
                ),
        )
        .disabled(hues.is_none())
        .on_press(move |s: &mut State| {
            let Some(hues) = &hues else { return };
            let angle = hues.best_angle_for(zones.shape);
            let fitted = ParamValue::HueZones(HueZones { angle, ..zones });
            set_param_value(s, id, &path, fitted, Progress::Completed);
        })
}

fn zones_glyph(zones: HueZones) -> El {
    const SIZE: f32 = 20.0;
    const LINE_W: f32 = 1.2;
    el().size(SIZE, SIZE).a11y_hidden().shape_with(move |_, _| {
        let frame = WheelFrame::bare(SIZE - 2.0);
        let inset = |points: Vec<[f32; 2]>| -> Vec<[f32; 2]> {
            points
                .into_iter()
                .map(|[x, y]| [x + 1.0, y + 1.0])
                .collect()
        };
        let ring = inset(arc(frame, 0.0, 360.0));
        let shape = Shape::new().stroke(ring, LINE_W, Color::WHITE.alpha(0.5));
        zones.zones().fold(shape, |shape, zone| {
            let half = zone.width_degrees * 0.5;
            let (from, to) = (zone.center_degrees - half, zone.center_degrees + half);
            shape.fill(inset(wedge(frame, from, to)), Color::WHITE)
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hues_around(centers: &[f32]) -> PhotoHues {
        PhotoHues(std::array::from_fn(|step| {
            let hue = PhotoHues::degrees_of(step);
            let near = |center: &f32| degrees_apart(hue, *center) < 8.0;
            f32::from(u8::from(centers.iter().any(near)))
        }))
    }

    #[test]
    fn the_best_fit_puts_the_zones_over_the_photos_hues() {
        for (shape, centers, expected) in [
            (HueZonesShape::Monochromatic, &[40.0][..], 40.0),
            (HueZonesShape::Analogous, &[190.0, 230.0], 210.0),
            (HueZonesShape::RightAngle, &[350.0, 80.0], 350.0),
        ] {
            let angle = hues_around(centers).best_angle_for(shape);
            assert!(degrees_apart(angle, expected) <= 6.0, "{shape:?}: {angle}");
        }
    }

    #[test]
    fn a_histogram_hue_lands_on_the_wheel_where_its_colour_is() {
        for wheel_degrees in [10.0f32, 62.0, 130.0, 200.0, 250.0, 318.0] {
            let turns = prism_core::oklab_radians_of_wheel_hue(wheel_degrees) / TAU;
            let mut hue = vec![0.0; CURVE_HIST_BINS];
            hue[(turns * CURVE_HIST_BINS as f32) as usize] = 1.0;
            let empty = vec![0.0; CURVE_HIST_BINS];
            let histogram = CurveHistogram {
                r: empty.clone(),
                g: empty.clone(),
                b: empty.clone(),
                luma: empty.clone(),
                oklab_l: empty,
                hue,
            };
            let hues = PhotoHues::of(&histogram).unwrap();
            let strongest = (hues.0.iter().enumerate())
                .max_by(|a, b| a.1.total_cmp(b.1))
                .map(|(step, _)| PhotoHues::degrees_of(step))
                .unwrap();
            let shown_turns = prism_core::oklab_radians_of_wheel_hue(strongest) / TAU;
            let bins_apart = (shown_turns - turns).abs() * CURVE_HIST_BINS as f32;
            assert!(
                bins_apart <= 2.0,
                "{wheel_degrees} shows at {strongest}, {bins_apart} bins away"
            );
        }
    }

    #[test]
    fn a_grey_photo_has_no_hues_to_fit() {
        let empty = vec![0.0; CURVE_HIST_BINS];
        let grey = CurveHistogram {
            r: empty.clone(),
            g: empty.clone(),
            b: empty.clone(),
            luma: empty.clone(),
            oklab_l: empty.clone(),
            hue: empty,
        };
        assert_eq!(PhotoHues::of(&grey), None);
    }
}
