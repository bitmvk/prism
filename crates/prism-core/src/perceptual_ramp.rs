use crate::color::{Primaries, TransferFn};
use crate::geom::Pt;
use crate::oklab::OklabLms;
use crate::params::{
    COINCIDENT_STOPS_APART, RampStop, cubic_hermite_between_knots, fritsch_carlson_tangents,
};

const MONOTONE_TANGENT_RADIUS: f32 = 3.0;
const CHROMA_BISECTION_STEPS: usize = 24;
const ROUNDING_BELOW_ZERO: f64 = -1e-9;

type Chroma = [f32; 2];

#[derive(Clone, Debug)]
pub(crate) struct PerceptualRamp {
    smooth_runs: Vec<SmoothRun>,
    oklab: OklabLms,
}

#[derive(Clone, Debug)]
struct Spline {
    knots: Vec<Pt>,
    tangents: Vec<f32>,
}

impl Spline {
    fn eval(&self, t: f32) -> f32 {
        let (first, last) = (self.knots[0], self.knots[self.knots.len() - 1]);
        if t <= first.x {
            return first.y;
        }
        if t >= last.x {
            return last.y;
        }
        cubic_hermite_between_knots(&self.knots, &self.tangents, t)
    }
}

#[derive(Clone, Debug)]
struct SmoothRun {
    end: f32,
    grey_code: Spline,
    chroma: [Spline; 2],
}

impl PerceptualRamp {
    pub(crate) fn through(stops_in_order: &[RampStop], primaries: &Primaries) -> Self {
        let oklab = OklabLms::of(primaries);
        let smooth_runs = stops_in_order
            .chunk_by(|a, b| b.pos - a.pos > COINCIDENT_STOPS_APART)
            .map(|run| SmoothRun::through(run, &oklab))
            .collect();
        Self { smooth_runs, oklab }
    }

    pub(crate) fn eval(&self, t: f32) -> [f32; 3] {
        let (grey_code, chroma) = self.grey_code_and_chroma(t);
        let neutral = TransferFn::Srgb.decode(f64::from(grey_code)).max(0.0);
        self.most_colourful_without_a_negative_channel(neutral, chroma.map(f64::from))
            .map(|v| v as f32)
    }

    fn grey_code_and_chroma(&self, t: f32) -> (f32, Chroma) {
        let run = (self.smooth_runs.iter())
            .find(|run| t <= run.end)
            .or(self.smooth_runs.last());
        run.map_or((t, [0.0; 2]), |run| run.eval(t))
    }

    fn most_colourful_without_a_negative_channel(
        &self,
        neutral: f64,
        [a, b]: [f64; 2],
    ) -> [f64; 3] {
        let lightness = neutral.cbrt();
        let keeping = |share: f64| self.oklab.rgb_of([lightness, a * share, b * share]);
        let has_no_negative_channel =
            |rgb: &[f64; 3]| rgb.iter().all(|&v| v >= ROUNDING_BELOW_ZERO);
        let every_bit = keeping(1.0);
        if has_no_negative_channel(&every_bit) {
            return every_bit.map(|v| v.max(0.0));
        }
        let (mut kept, mut too_much) = (0.0, 1.0);
        for _ in 0..CHROMA_BISECTION_STEPS {
            let middle = (kept + too_much) / 2.0;
            if has_no_negative_channel(&keeping(middle)) {
                kept = middle;
            } else {
                too_much = middle;
            }
        }
        keeping(kept).map(|v| v.max(0.0))
    }
}

impl SmoothRun {
    fn through(stops: &[RampStop], oklab: &OklabLms) -> Self {
        let positions: Vec<f32> = stops.iter().map(|stop| stop.pos).collect();
        let (grey_codes, chromas): (Vec<f32>, Vec<Chroma>) = stops
            .iter()
            .map(|stop| grey_code_and_chroma_of(stop, oklab))
            .unzip();
        let knots_at = |values: &mut dyn Iterator<Item = f32>| -> Vec<Pt> {
            positions
                .iter()
                .zip(values)
                .map(|(&x, y)| Pt::new(x, y))
                .collect()
        };
        let grey_code_knots = knots_at(&mut grey_codes.into_iter());
        let grey_code_tangents = match grey_code_knots.len() {
            1 => vec![0.0],
            _ => fritsch_carlson_tangents(&grey_code_knots),
        };
        let chroma_tangents = chroma_tangents(&positions, &chromas);
        Self {
            end: positions[positions.len() - 1],
            grey_code: Spline {
                knots: grey_code_knots,
                tangents: grey_code_tangents,
            },
            chroma: [0, 1].map(|axis| Spline {
                knots: knots_at(&mut chromas.iter().map(|chroma| chroma[axis])),
                tangents: chroma_tangents.iter().map(|m| m[axis]).collect(),
            }),
        }
    }

    fn eval(&self, t: f32) -> (f32, Chroma) {
        let [a, b] = &self.chroma;
        (self.grey_code.eval(t), [a.eval(t), b.eval(t)])
    }
}

fn grey_code_and_chroma_of(stop: &RampStop, oklab: &OklabLms) -> (f32, Chroma) {
    let [lightness, a, b] = oklab.oklab_of(stop.color.map(f64::from));
    if lightness <= 0.0 {
        return (0.0, [0.0; 2]);
    }
    let grey_code = TransferFn::Srgb.encode(lightness.powi(3));
    (grey_code as f32, [a as f32, b as f32])
}

fn dot(a: Chroma, b: Chroma) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn scaled(a: Chroma, by: f32) -> Chroma {
    a.map(|v| v * by)
}

fn chroma_tangents(positions: &[f32], chromas: &[Chroma]) -> Vec<Chroma> {
    if chromas.len() == 1 {
        return vec![[0.0; 2]];
    }
    let widths: Vec<f32> = positions.windows(2).map(|x| x[1] - x[0]).collect();
    let secants: Vec<Chroma> = (chromas.windows(2).zip(&widths))
        .map(|(q, width)| [0, 1].map(|axis| (q[1][axis] - q[0][axis]) / width))
        .collect();
    let mut tangents = tangents_turning_with_the_secants(&widths, &secants);
    for (i, &width) in widths.iter().enumerate() {
        keep_control_points_no_more_colourful_than_the_stops(
            width,
            [chromas[i], chromas[i + 1]],
            &mut tangents[i..i + 2],
        );
    }
    for (i, &secant) in secants.iter().enumerate() {
        limit_the_pair_jointly(secant, &mut tangents[i..i + 2]);
    }
    tangents
}

fn tangents_turning_with_the_secants(widths: &[f32], secants: &[Chroma]) -> Vec<Chroma> {
    let between = secants.windows(2).zip(widths.windows(2)).map(|(d, h)| {
        if dot(d[0], d[1]) <= 0.0 {
            return [0.0; 2];
        }
        [0, 1].map(|axis| (h[1] * d[0][axis] + h[0] * d[1][axis]) / (h[0] + h[1]))
    });
    std::iter::once(secants[0])
        .chain(between)
        .chain([secants[secants.len() - 1]])
        .collect()
}

fn keep_control_points_no_more_colourful_than_the_stops(
    width: f32,
    [from, to]: [Chroma; 2],
    tangents: &mut [Chroma],
) {
    const BEZIER_CONTROL_POINT_PER_TANGENT: f32 = 1.0 / 3.0;
    let reach = width * BEZIER_CONTROL_POINT_PER_TANGENT;
    let most_colourful_squared = dot(from, from).max(dot(to, to));
    for (stop, tangent, toward) in [(from, 0, reach), (to, 1, -reach)] {
        let share = share_of_a_step_within(
            most_colourful_squared,
            stop,
            scaled(tangents[tangent], toward),
        );
        tangents[tangent] = scaled(tangents[tangent], share);
    }
}

fn share_of_a_step_within(radius_squared: f32, from: Chroma, step: Chroma) -> f32 {
    let step_squared = dot(step, step);
    if step_squared == 0.0 {
        return 1.0;
    }
    let outward = dot(from, step);
    let room = (radius_squared - dot(from, from)).max(0.0);
    let reached = (outward * outward + step_squared * room).sqrt() - outward;
    (reached / step_squared).clamp(0.0, 1.0)
}

fn limit_the_pair_jointly(secant: Chroma, tangents: &mut [Chroma]) {
    let secant_squared = dot(secant, secant);
    if secant_squared == 0.0 {
        tangents.fill([0.0; 2]);
        return;
    }
    let alpha_squared = dot(tangents[0], tangents[0]) / secant_squared;
    let beta_squared = dot(tangents[1], tangents[1]) / secant_squared;
    let radius = (alpha_squared + beta_squared).sqrt();
    if radius > MONOTONE_TANGENT_RADIUS {
        for tangent in tangents {
            *tangent = scaled(*tangent, MONOTONE_TANGENT_RADIUS / radius);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::params::ColorRamp;

    const SAMPLES: usize = 2000;

    fn ramp(stops: &[(f32, [f32; 3])]) -> PerceptualRamp {
        let stops: Vec<RampStop> = (stops.iter())
            .map(|&(pos, color)| RampStop { pos, color })
            .collect();
        PerceptualRamp::through(&stops, &Primaries::REC2020)
    }

    fn positions() -> impl Iterator<Item = f32> {
        (0..=SAMPLES).map(|i| i as f32 / SAMPLES as f32)
    }

    fn chroma_at(ramp: &PerceptualRamp, t: f32) -> Chroma {
        ramp.grey_code_and_chroma(t).1
    }

    fn length(c: Chroma) -> f32 {
        dot(c, c).sqrt()
    }

    struct Draws(u64);

    impl Draws {
        fn unit(&mut self) -> f32 {
            self.0 = crate::util::mix(self.0, 1);
            (self.0 >> 40) as f32 / (1u64 << 24) as f32
        }

        fn stops(&mut self) -> Vec<(f32, [f32; 3])> {
            const LEAST_GAP: f32 = 0.02;
            let mut pos = 0.0;
            let mut stops = Vec::new();
            for _ in 0..5 {
                let color = [(); 3].map(|_| self.unit().powi(2));
                stops.push((pos, color));
                pos += LEAST_GAP + 0.22 * self.unit().powi(2);
            }
            stops
        }
    }

    #[test]
    fn a_black_to_white_ramp_gives_back_the_light_each_code_stands_for() {
        let black_to_white =
            PerceptualRamp::through(&ColorRamp::default().stops, &Primaries::REC2020);
        for t in positions() {
            let light = TransferFn::Srgb.decode(f64::from(t)) as f32;
            for v in black_to_white.eval(t) {
                assert!((v - light).abs() <= 2e-6, "{v} at {t}, not {light}");
            }
        }
    }

    #[test]
    fn neither_chroma_nor_lightness_overshoots_the_stops_around_it() {
        let mut draws = Draws(7);
        for _ in 0..300 {
            let stops = draws.stops();
            let ramp = ramp(&stops);
            for pair in stops.windows(2) {
                let ends = [pair[0].0, pair[1].0].map(|t| ramp.grey_code_and_chroma(t));
                let most_colourful = length(ends[0].1).max(length(ends[1].1));
                let (darkest, lightest) = (ends[0].0.min(ends[1].0), ends[0].0.max(ends[1].0));
                for step in 0..=64 {
                    let t = pair[0].0 + (pair[1].0 - pair[0].0) * step as f32 / 64.0;
                    let (grey_code, chroma) = ramp.grey_code_and_chroma(t);
                    assert!(
                        length(chroma) <= most_colourful + 1e-5,
                        "chroma {} beyond {most_colourful} at {t} of {stops:?}",
                        length(chroma)
                    );
                    assert!(
                        (darkest - 1e-5..=lightest + 1e-5).contains(&grey_code),
                        "lightness {grey_code} beyond {darkest}..{lightest} at {t} of {stops:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn a_small_chroma_step_beside_a_large_one_does_not_bulge() {
        let positions = [0.0, 0.5, 1.0];
        let chromas = [[0.0, 0.0], [0.01, 0.0], [0.2, 0.05]];
        let tangents = chroma_tangents(&positions, &chromas);
        for (i, q) in chromas.windows(2).enumerate() {
            let secant = [0, 1].map(|axis| (q[1][axis] - q[0][axis]) / 0.5);
            let pair = length(tangents[i]).hypot(length(tangents[i + 1]));
            assert!(
                pair <= MONOTONE_TANGENT_RADIUS * length(secant) * 1.0001,
                "segment {i}: {pair} against a secant of {}",
                length(secant)
            );
        }
    }

    #[test]
    fn turning_every_chroma_turns_the_tangents_alike() {
        let positions = [0.0, 0.2, 0.7, 1.0];
        let chromas = [[0.0, 0.02], [0.08, 0.01], [0.1, -0.12], [-0.05, -0.1]];
        let (sin, cos) = 0.7f32.sin_cos();
        let turn = |[a, b]: Chroma| [a * cos - b * sin, a * sin + b * cos];
        let turned_first = chroma_tangents(&positions, &chromas.map(turn));
        let turned_last = chroma_tangents(&positions, &chromas).into_iter().map(turn);
        for (a, b) in turned_first.into_iter().zip(turned_last) {
            let apart = length([a[0] - b[0], a[1] - b[1]]);
            assert!(apart < 1e-5, "{a:?} against {b:?}");
        }
    }

    #[test]
    fn the_ramp_has_no_slope_jump_at_an_interior_stop() {
        const STEP: f32 = 1e-3;
        let ramp = ramp(&[
            (0.0, [0.002, 0.02, 0.03]),
            (0.5, [0.45, 0.16, 0.04]),
            (1.0, [0.95, 0.85, 0.65]),
        ]);
        let slopes = |from: f32| {
            let (a, b) = (
                ramp.grey_code_and_chroma(from),
                ramp.grey_code_and_chroma(from + STEP),
            );
            [b.0 - a.0, b.1[0] - a.1[0], b.1[1] - a.1[1]].map(|d| d / STEP)
        };
        for (before, after) in slopes(0.5 - STEP).into_iter().zip(slopes(0.5)) {
            assert!((before - after).abs() < 0.02, "{before} then {after}");
        }
    }

    #[test]
    fn coincident_stops_keep_a_hard_edge_and_the_first_holds_the_shared_position() {
        let (red, green, blue) = ([0.5, 0.02, 0.02], [0.02, 0.5, 0.02], [0.02, 0.02, 0.5]);
        let ramp = ramp(&[
            (0.0, red),
            (0.5, red),
            (0.5, green),
            (0.5, blue),
            (1.0, blue),
        ]);
        let near = |t: f32, wanted: [f32; 3]| {
            let got = ramp.eval(t);
            for c in 0..3 {
                assert!((got[c] - wanted[c]).abs() < 1e-3, "{got:?} at {t}");
            }
        };
        near(0.5, red);
        near(0.5001, blue);
        near(0.25, red);
        near(0.75, blue);
    }

    #[test]
    fn stops_darker_than_black_become_black_and_no_color_has_a_negative_channel() {
        let ramp = ramp(&[
            (0.0, [-0.2, -0.1, -0.3]),
            (0.4, [1.0, -0.4, -0.2]),
            (1.0, [0.0, 0.0, 1.0]),
        ]);
        assert_eq!(ramp.eval(0.0), [0.0; 3]);
        for t in positions() {
            let rgb = ramp.eval(t);
            assert!(rgb.iter().all(|v| v.is_finite() && *v >= 0.0), "{rgb:?}");
        }
    }

    #[test]
    fn opposite_hues_meet_at_a_muted_colour_rather_than_a_light_grey() {
        let wide = crate::color::rgb_matrix(&Primaries::REC709, &Primaries::REC2020);
        let stop = |rgb: [f64; 3]| wide.apply(rgb).map(|v| v as f32);
        let ramp = ramp(&[(0.0, stop([1.0, 0.0, 0.0])), (1.0, stop([0.0, 1.0, 1.0]))]);
        assert!(length(chroma_at(&ramp, 0.5)) > 0.04);
    }
}
