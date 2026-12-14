mod glass;
mod optics;

use glass::{prism_body, prism_edges};
use optics::{
    GLASS_INDEX_WHITE, Point, Prism, SPECTRUM_SLICES, Tent, between, dispersed_color, distance,
    heading_at, layer, lerp, minus, normalized, offset, opposite, reflectance, reflected,
    refracted, refractive_index, slice_edge,
};
use rune::ShapeGradient as Gradient;
use rune::{Beat, Color, Curve, Easing, El, MotionBlur, Sequence, Shape, el};

const HEIGHT_PER_WIDTH: f32 = 0.84;

const SHOT_SECS: f64 = 1.95;
const PATHS: usize = 30;
const SPIN_SECS: f32 = 0.8;
const SPIN_ACCELERATING_THEN_DECELERATING: Easing = Easing::cubic(0.42, 0.0, 0.5, 1.0);
const SPIN_TURNS: (f32, f32) = (0.5, 1.5);
const SPIN_BLUR_SHUTTER_DEG: f32 = 360.0;
const LIGHT_TRAVEL_SECS: f32 = 0.38;
const MOMENTS_PER_SHOT: usize = 12;
static MOMENT_OPACITY_DARK_FLASH_LINGER_DARK: [Beat; 4] = [
    Beat::new(0.0).opacity(0.0),
    Beat::new(0.05).opacity(1.0).easing(Easing::LINEAR),
    Beat::new(0.4).opacity(1.0),
    Beat::new(0.7).opacity(0.0).easing(Easing::EASE_OUT),
];

const PRISM_CIRCUMRADIUS_PER_WIDTH: f32 = 0.22;
const AIM_RADIUS_IN_CIRCUMRADII: f32 = 0.42;
const SPIN_DICE_SALT: u64 = 0x5EED_0F5B_1A5E_D0C5;
const PRISM_BOX_IN_CIRCUMRADII: f32 = 2.4;
const BEAM_LENGTH_PER_WIDTH: f32 = 0.3;
const ESCAPE_LENGTH_PER_WIDTH: f32 = 0.3;
const BEAM_WIDTH_PER_WIDTH: f32 = 0.013;
const FAINTEST_TRACED_INTENSITY: f32 = 0.15;
const MOST_GENERATIONS: usize = 7;
const MOST_STRETCHES_IN_A_LEGIBLE_SHOT: usize = 4;
const LEGIBLE_FAN_SPREAD_RAD: std::ops::RangeInclusive<f32> = 0.14..=0.4;
const MOST_REDRAWS_FOR_A_LEGIBLE_SHOT: usize = 256;
const SHOWN_OPACITY_GAMMA: f32 = 0.55;
const PEAK_OPACITY: f32 = 0.95;
const SEPARATION_SHOWING_HALF_COLOR_IN_SLICE_SHARES: f32 = 1.0;

struct Dice(u64);

impl Dice {
    fn for_shot(run_seed: u64, shot: usize) -> Self {
        Self(
            run_seed.wrapping_mul(0x9E37_79B9_7F4A_7C15)
                ^ (shot as u64 + 1).wrapping_mul(0xD1B5_4A32_D192_ED03),
        )
    }

    fn unit(&mut self) -> f32 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut mixed = self.0;
        mixed = (mixed ^ (mixed >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        ((mixed ^ (mixed >> 31)) >> 40) as f32 / (1u64 << 24) as f32
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Medium {
    Air,
    Glass,
}

impl Medium {
    fn beyond_the_surface(self) -> Self {
        match self {
            Medium::Air => Medium::Glass,
            Medium::Glass => Medium::Air,
        }
    }

    fn slowness(self) -> f32 {
        match self {
            Medium::Air => 1.0,
            Medium::Glass => GLASS_INDEX_WHITE,
        }
    }
}

#[derive(Clone, Copy)]
struct Ray {
    origin: Point,
    heading: Point,
}

struct Bundle {
    first_slice_edge: usize,
    rays: Vec<Ray>,
    medium: Medium,
    intensity: f32,
    departs_at: f32,
    generation: usize,
}

#[derive(Clone, Copy, PartialEq)]
enum Fade {
    In,
    Steady,
    Out,
}

impl Fade {
    fn at(self, along: f32) -> f32 {
        match self {
            Fade::In => along.powf(1.5),
            Fade::Steady => 1.0,
            Fade::Out => (1.0 - along).powf(1.6),
        }
    }
}

struct Stretch {
    first_slice_edge: usize,
    from: Vec<Point>,
    to: Vec<Point>,
    departs_at: f32,
    arrives_at: f32,
    intensity: f32,
    fade: Fade,
}

fn middle<T: Copy>(of: &[T]) -> T {
    of[of.len() / 2]
}

fn index_ratio_leaving(medium: Medium, slice_edge_index: usize) -> f32 {
    let index = refractive_index(slice_edge(slice_edge_index));
    match medium {
        Medium::Air => 1.0 / index,
        Medium::Glass => index,
    }
}

fn after_meeting_surface(
    arriving: &Bundle,
    hits: &[Point],
    first_ray: usize,
    outward_normal: Point,
    arrives_at: f32,
) -> Vec<Bundle> {
    let normal_facing_ray = match arriving.medium {
        Medium::Air => outward_normal,
        Medium::Glass => opposite(outward_normal),
    };
    let first_slice_edge = arriving.first_slice_edge + first_ray;
    let arrived = &arriving.rays[first_ray..first_ray + hits.len()];
    let reflected_share = |ray: usize| {
        reflectance(
            arrived[ray].heading,
            normal_facing_ray,
            index_ratio_leaving(arriving.medium, first_slice_edge + ray),
        )
    };
    let passing: Vec<Ray> = (arrived.iter().zip(hits).enumerate())
        .map_while(|(ray, (arrived, &hit))| {
            let ratio = index_ratio_leaving(arriving.medium, first_slice_edge + ray);
            refracted(arrived.heading, normal_facing_ray, ratio).map(|heading| Ray {
                origin: hit,
                heading,
            })
        })
        .collect();
    let bouncing = Bundle {
        first_slice_edge,
        rays: (arrived.iter().zip(hits))
            .map(|(arrived, &hit)| Ray {
                origin: hit,
                heading: reflected(arrived.heading, outward_normal),
            })
            .collect(),
        medium: arriving.medium,
        intensity: arriving.intensity * reflected_share(hits.len() / 2),
        departs_at: arrives_at,
        generation: arriving.generation + 1,
    };
    let mut leaving = vec![bouncing];
    if passing.len() >= 2 {
        leaving.push(Bundle {
            first_slice_edge,
            intensity: arriving.intensity * (1.0 - reflected_share(passing.len() / 2)),
            rays: passing,
            medium: arriving.medium.beyond_the_surface(),
            departs_at: arrives_at,
            generation: arriving.generation + 1,
        });
    }
    leaving.retain(|bundle| {
        bundle.intensity >= FAINTEST_TRACED_INTENSITY && bundle.generation <= MOST_GENERATIONS
    });
    leaving
}

fn trace(prism: &Prism, incident: Ray, width: f32) -> Vec<Stretch> {
    let (entered_face, entry) = prism
        .first_face_hit(incident.origin, incident.heading)
        .expect("a ray aimed inside the prism meets one of its faces");
    let beam_length = width * BEAM_LENGTH_PER_WIDTH;
    let beam_start = offset(entry, incident.heading, -beam_length);
    let beam = Bundle {
        first_slice_edge: 0,
        rays: vec![
            Ray {
                origin: beam_start,
                heading: incident.heading
            };
            SPECTRUM_SLICES + 1
        ],
        medium: Medium::Air,
        intensity: 1.0,
        departs_at: 0.0,
        generation: 0,
    };
    let mut stretches = vec![Stretch {
        first_slice_edge: 0,
        from: vec![beam_start; SPECTRUM_SLICES + 1],
        to: vec![entry; SPECTRUM_SLICES + 1],
        departs_at: 0.0,
        arrives_at: beam_length,
        intensity: 1.0,
        fade: Fade::In,
    }];
    let faces = prism.clockwise_faces();
    let mut travelling = after_meeting_surface(
        &beam,
        &vec![entry; SPECTRUM_SLICES + 1],
        0,
        faces[entered_face].outward_normal(),
        beam_length,
    );
    while let Some(bundle) = travelling.pop() {
        let origins: Vec<Point> = bundle.rays.iter().map(|ray| ray.origin).collect();
        if bundle.medium == Medium::Air {
            let escape_length = width * ESCAPE_LENGTH_PER_WIDTH;
            stretches.push(Stretch {
                first_slice_edge: bundle.first_slice_edge,
                to: (bundle.rays.iter())
                    .map(|ray| offset(ray.origin, ray.heading, escape_length))
                    .collect(),
                from: origins,
                departs_at: bundle.departs_at,
                arrives_at: bundle.departs_at + escape_length,
                intensity: bundle.intensity,
                fade: Fade::Out,
            });
            continue;
        }
        let reaches_a_face: Option<Vec<(usize, Point)>> = (bundle.rays.iter())
            .map(|ray| prism.first_face_hit(ray.origin, ray.heading))
            .collect();
        let Some(hits) = reaches_a_face else {
            continue;
        };
        let mut first_ray = 0;
        for same_face in hits.chunk_by(|a, b| a.0 == b.0) {
            let rays = first_ray..first_ray + same_face.len();
            first_ray = rays.end;
            if same_face.len() < 2 {
                continue;
            }
            let reached: Vec<Point> = same_face.iter().map(|hit| hit.1).collect();
            let crossing = distance(middle(&origins[rays.clone()]), middle(&reached));
            let arrives_at = bundle.departs_at + crossing * bundle.medium.slowness();
            stretches.push(Stretch {
                first_slice_edge: bundle.first_slice_edge + rays.start,
                from: origins[rays.clone()].to_vec(),
                to: reached.clone(),
                departs_at: bundle.departs_at,
                arrives_at,
                intensity: bundle.intensity,
                fade: Fade::Steady,
            });
            travelling.extend(after_meeting_surface(
                &bundle,
                &reached,
                rays.start,
                faces[same_face[0].0].outward_normal(),
                arrives_at,
            ));
        }
    }
    stretches
}

impl Stretch {
    fn lit_between(
        &self,
        shape: Shape,
        lit: (f32, f32),
        glow: (f32, f32),
        beam_width: f32,
    ) -> Shape {
        let duration = (self.arrives_at - self.departs_at).max(f32::EPSILON);
        let along = |moment: f32| (moment - self.departs_at) / duration;
        let (near, far) = (along(lit.0), along(lit.1));
        let run = normalized(minus(middle(&self.to), middle(&self.from)));
        let across = [-run[1], run[0]];
        let slice_share = beam_width / SPECTRUM_SLICES as f32;
        let shown = |ray: usize, along: f32| {
            let lane = slice_edge(self.first_slice_edge + ray) - 0.5;
            offset(
                between(self.from[ray], self.to[ray], along),
                across,
                lane * beam_width,
            )
        };
        let opacity = |along: f32, glow: f32| {
            self.intensity.powf(SHOWN_OPACITY_GAMMA) * self.fade.at(along) * glow * PEAK_OPACITY
        };
        let undispersed = distance(self.to[0], self.to[self.to.len() - 1]) < slice_share;
        if undispersed {
            let last = self.from.len() - 1;
            return shape.fill_gradient(
                vec![
                    shown(0, near),
                    shown(last, near),
                    shown(last, far),
                    shown(0, far),
                ],
                Gradient::linear(
                    between(shown(0, near), shown(last, near), 0.5),
                    between(shown(0, far), shown(last, far), 0.5),
                    [
                        (0.0, Color::WHITE.alpha(opacity(near, glow.0))),
                        (1.0, Color::WHITE.alpha(opacity(far, glow.1))),
                    ],
                ),
            );
        }
        (0..self.from.len() - 1).fold(shape, |shape, ray| {
            let spectrum = (slice_edge(self.first_slice_edge + ray)
                + slice_edge(self.first_slice_edge + ray + 1))
                / 2.0;
            let color = |along: f32, glow: f32| {
                let apart = distance(
                    between(self.from[ray], self.to[ray], along),
                    between(self.from[ray + 1], self.to[ray + 1], along),
                );
                let half_color = slice_share * SEPARATION_SHOWING_HALF_COLOR_IN_SLICE_SHARES;
                dispersed_color(spectrum, apart / (apart + half_color)).alpha(opacity(along, glow))
            };
            shape.fill_gradient(
                vec![
                    shown(ray, near),
                    shown(ray + 1, near),
                    shown(ray + 1, far),
                    shown(ray, far),
                ],
                Gradient::linear(
                    between(shown(ray, near), shown(ray + 1, near), 0.5),
                    between(shown(ray, far), shown(ray + 1, far), 0.5),
                    [(0.0, color(near, glow.0)), (1.0, color(far, glow.1))],
                ),
            )
        })
    }
}

fn fan_spread(escaping: &Stretch) -> f32 {
    let heading = |ray: usize| {
        let run = minus(escaping.to[ray], escaping.from[ray]);
        run[1].atan2(run[0])
    };
    let turn = heading(escaping.from.len() - 1) - heading(0);
    turn.sin().atan2(turn.cos()).abs()
}

fn is_legible(stretches: &[Stretch]) -> bool {
    let mut escaping = stretches.iter().filter(|stretch| stretch.fade == Fade::Out);
    let (Some(fan), None) = (escaping.next(), escaping.next()) else {
        return false;
    };
    stretches.len() <= MOST_STRETCHES_IN_A_LEGIBLE_SHOT
        && fan.from.len() == SPECTRUM_SLICES + 1
        && LEGIBLE_FAN_SPREAD_RAD.contains(&fan_spread(fan))
}

fn legible_random_shot(
    prism: &Prism,
    center: Point,
    circumradius: f32,
    prism_angle: f32,
    width: f32,
    dice: &mut Dice,
) -> Vec<Stretch> {
    (0..MOST_REDRAWS_FOR_A_LEGIBLE_SHOT)
        .map(|_| {
            trace(
                prism,
                random_incident_ray(center, circumradius, prism_angle, dice),
                width,
            )
        })
        .find(|stretches| is_legible(stretches))
        .expect("random rays through a prism soon include a legible one")
}

fn light_at_moment(stretches: &[Stretch], tent: Tent, whole: f32, beam_width: f32) -> Shape {
    let (rise_from, peak, fall_to) = (
        tent.rise_from * whole,
        tent.peak * whole,
        tent.fall_to * whole,
    );
    let slopes = [
        ((rise_from, peak), (0.0, 1.0)),
        ((peak, fall_to), (1.0, 0.0)),
    ];
    stretches.iter().fold(Shape::new(), |shape, stretch| {
        slopes.iter().fold(shape, |shape, &(slope, glow)| {
            let lit = (
                slope.0.max(stretch.departs_at),
                slope.1.min(stretch.arrives_at),
            );
            if lit.1 <= lit.0 {
                return shape;
            }
            let glow_at = |moment: f32| lerp(glow, (moment - slope.0) / (slope.1 - slope.0));
            stretch.lit_between(shape, lit, (glow_at(lit.0), glow_at(lit.1)), beam_width)
        })
    })
}

fn flash_when_reached(travelled_share: f32) -> Sequence {
    Sequence::new(&MOMENT_OPACITY_DARK_FLASH_LINGER_DARK)
        .delay(f64::from(SPIN_SECS + LIGHT_TRAVEL_SECS * travelled_share))
}

fn spin_before(run_seed: u64, shot: usize) -> f32 {
    let mut dice = Dice::for_shot(run_seed ^ SPIN_DICE_SALT, shot);
    lerp(SPIN_TURNS, dice.unit()) * std::f32::consts::TAU
}

fn prism_angle_during(run_seed: u64, shot: usize) -> f32 {
    (0..=shot)
        .map(|earlier| spin_before(run_seed, earlier))
        .sum()
}

fn random_incident_ray(center: Point, circumradius: f32, prism_angle: f32, dice: &mut Dice) -> Ray {
    let aim = offset(
        center,
        heading_at(prism_angle + dice.unit() * std::f32::consts::TAU),
        dice.unit().sqrt() * circumradius * AIM_RADIUS_IN_CIRCUMRADII,
    );
    let heading = heading_at(prism_angle + dice.unit() * std::f32::consts::TAU);
    let far_outside = circumradius * 4.0;
    Ray {
        origin: offset(aim, heading, -far_outside),
        heading,
    }
}

fn spinning_prism(key: &str, center: Point, circumradius: f32, edge_width: f32, angle: f32) -> El {
    let half = circumradius * PRISM_BOX_IN_CIRCUMRADII / 2.0;
    let size = [half * 2.0, half * 2.0];
    let upright = Prism::turned([half, half], circumradius, 0.0);
    el().key(format!("{key}-prism"))
        .absolute(center[0] - half, center[1] - half)
        .size(size[0], size[1])
        .rotate(angle)
        .rotate_motion(Curve::tween(SPIN_SECS, SPIN_ACCELERATING_THEN_DECELERATING))
        .motion_blur(MotionBlur::auto().with_shutter_angle(SPIN_BLUR_SHUTTER_DEG))
        .child(layer(
            format!("{key}-prism-body"),
            size,
            prism_body(&upright, edge_width),
        ))
        .child(layer(
            format!("{key}-prism-edges"),
            size,
            prism_edges(&upright, edge_width),
        ))
}

pub(crate) fn shot_at(secs_into_run: f64) -> usize {
    (secs_into_run.max(0.0) / SHOT_SECS) as usize
}

pub(crate) fn secs_until_next_shot(secs_into_run: f64) -> f64 {
    (shot_at(secs_into_run) + 1) as f64 * SHOT_SECS - secs_into_run.max(0.0)
}

pub(crate) fn prism_spinner(key: &str, width: f32, run_seed: u64, shot: usize) -> El {
    let size = [width, width * HEIGHT_PER_WIDTH];
    let circumradius = width * PRISM_CIRCUMRADIUS_PER_WIDTH;
    let center = [width / 2.0, size[1] / 2.0];
    let angle = prism_angle_during(run_seed, shot);
    let prism = Prism::turned(center, circumradius, angle);
    let edge_width = (width * 0.007).max(1.0);
    let beam_width = (width * BEAM_WIDTH_PER_WIDTH).max(1.5);
    let mut dice = Dice::for_shot(run_seed, shot % PATHS);
    let stretches = legible_random_shot(&prism, center, circumradius, angle, width, &mut dice);
    let whole = (stretches.iter()).map(|s| s.arrives_at).fold(0.0, f32::max);
    let mut root = el()
        .key(key.to_string())
        .size(size[0], size[1])
        .a11y_hidden()
        .child(spinning_prism(key, center, circumradius, edge_width, angle));
    for moment in 0..MOMENTS_PER_SHOT {
        let tent = Tent::around(moment, MOMENTS_PER_SHOT);
        let light = layer(
            format!("{key}-shot-{shot}-moment-{moment}"),
            size,
            light_at_moment(&stretches, tent, whole, beam_width),
        );
        root = root.child(light.sequence(flash_when_reached(tent.peak)));
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shot_advances_once_every_shot_length_and_never_before_the_run_starts() {
        assert_eq!(shot_at(-1.0), 0);
        assert_eq!(shot_at(SHOT_SECS * 0.99), 0);
        assert_eq!(shot_at(SHOT_SECS * 3.5), 3);
    }

    #[test]
    fn the_wait_for_the_next_shot_ends_exactly_on_its_boundary() {
        let into_run = SHOT_SECS * 2.25;
        let wait = secs_until_next_shot(into_run);
        assert!((wait - SHOT_SECS * 0.75).abs() < 1e-9);
        assert_eq!(shot_at(into_run + wait + 1e-9), 3);
    }

    #[test]
    fn every_path_at_every_angle_the_prism_stops_at_finds_a_legible_shot() {
        for run_seed in 0..12 {
            for shot in 0..PATHS * 3 {
                let _ = prism_spinner("spinner", 152.0, run_seed, shot);
            }
        }
    }

    #[test]
    fn the_prism_turns_at_least_the_shortest_spin_before_every_shot() {
        let shortest = SPIN_TURNS.0 * std::f32::consts::TAU;
        for shot in 1..PATHS {
            let turned = prism_angle_during(7, shot) - prism_angle_during(7, shot - 1);
            assert!(
                turned >= shortest - 1e-3,
                "shot {shot} turned only {turned}"
            );
        }
    }
}
