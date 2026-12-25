mod glass;
mod optics;

use glass::{prism_body, prism_edges};
use optics::{
    GLASS_INDEX_WHITE, Point, Prism, SPECTRUM_SLICES, Tent, between, dispersed_color, distance,
    dot, heading_at, layer, lerp, minus, normalized, offset, opposite, reflectance, reflected,
    refracted, refractive_index, slice_edge,
};
use rune::ShapeGradient as Gradient;
use rune::{
    Anim, Beat, Color, Curve, Easing, El, LineCap, MotionBlur, Sequence, Shape, Transition, el,
};

const HEIGHT_PER_WIDTH: f32 = 0.84;
pub(crate) const SMOOTH_STOP_SECS: f32 = 0.15;
const STEPPED_TICK_SECS: f64 = 0.3;
const MARQUEE_PHASES: usize = 3;
const MARQUEE_LAUNCH_DOTS_PER_TICK: usize = 3;
const MARQUEE_LAUNCH_TICKS_CAP: usize = 12;
const MARQUEE_PHASE_ALPHAS: [f32; MARQUEE_PHASES] = [1.0, 0.1, 0.34];
const MARQUEE_DOT_GAP_PER_WIDTH: f32 = 0.052;
const MARQUEE_DOT_RADIUS_PER_WIDTH: f32 = 0.0075;
const MARQUEE_ACTIVE_RADIUS_BOOST: f32 = 1.3;
const MARQUEE_INSIDE_RADIUS_SCALE: f32 = 0.85;
const MARQUEE_INSIDE_ALPHA_SCALE: f32 = 0.72;
const MARQUEE_OUTSIDE_ALPHA_SCALE: f32 = 0.95;
const MARQUEE_GLOW_RADIUS_MULT: f32 = 1.6;
const MARQUEE_GLOW_ALPHA: f32 = 0.18;
const MARQUEE_MIN_DOT_GAP_PX: f32 = 5.5;
const MARQUEE_MIN_DOT_RADIUS_PX: f32 = 1.0;
const MARQUEE_FAN_RAYS: usize = 5;
const MARQUEE_DOT_STUB_PX: f32 = 0.01;
const MARQUEE_MIN_FAN_SEPARATION_MULT: f32 = 2.6;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum SpinnerMode {
    #[default]
    Smooth,
    Stepped,
}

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
    fn across_in_slice_order(&self) -> Point {
        let run = normalized(minus(middle(&self.to), middle(&self.from)));
        let left_of_run = [-run[1], run[0]];
        let last = self.from.len() - 1;
        let red_to_violet_spread = [
            self.from[last][0] - self.from[0][0] + self.to[last][0] - self.to[0][0],
            self.from[last][1] - self.from[0][1] + self.to[last][1] - self.to[0][1],
        ];
        if dot(red_to_violet_spread, left_of_run) < 0.0 {
            opposite(left_of_run)
        } else {
            left_of_run
        }
    }

    fn shown_slice_edge(&self, ray: usize, along: f32, beam_width: f32) -> Point {
        let lane = slice_edge(self.first_slice_edge + ray) - 0.5;
        offset(
            between(self.from[ray], self.to[ray], along),
            self.across_in_slice_order(),
            lane * beam_width,
        )
    }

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
        let slice_share = beam_width / SPECTRUM_SLICES as f32;
        let shown = |ray: usize, along: f32| self.shown_slice_edge(ray, along, beam_width);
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

fn glass_prism_node(
    key: &str,
    center: Point,
    circumradius: f32,
    edge_width: f32,
    angle: f32,
    spinning: bool,
) -> El {
    let half = circumradius * PRISM_BOX_IN_CIRCUMRADII / 2.0;
    let size = [half * 2.0, half * 2.0];
    let upright = Prism::turned([half, half], circumradius, 0.0);
    let mut node = el()
        .key(format!("{key}-prism"))
        .absolute(center[0] - half, center[1] - half)
        .size(size[0], size[1])
        .rotate(angle);
    if spinning {
        node = node
            .rotate_motion(Curve::tween(SPIN_SECS, SPIN_ACCELERATING_THEN_DECELERATING))
            .motion_blur(MotionBlur::auto().with_shutter_angle(SPIN_BLUR_SHUTTER_DEG));
    } else {
        node = node.rotate_motion(Anim::INSTANT);
    }
    node.child(layer(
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

pub(crate) fn step_at(mode: SpinnerMode, secs_into_run: f64) -> usize {
    match mode {
        SpinnerMode::Smooth => shot_at(secs_into_run),
        SpinnerMode::Stepped => (secs_into_run.max(0.0) / STEPPED_TICK_SECS) as usize,
    }
}

impl SpinnerMode {
    pub(crate) fn while_the_gpu_is(gpu_in_use: bool) -> Self {
        match gpu_in_use {
            true => Self::Stepped,
            false => Self::Smooth,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Pace {
    mode: SpinnerMode,
    smooth_shot: usize,
    step: usize,
    stepped_started_step: Option<usize>,
}

impl Pace {
    pub(crate) fn stepped() -> Self {
        Self {
            mode: SpinnerMode::Stepped,
            smooth_shot: 0,
            step: 0,
            stepped_started_step: Some(0),
        }
    }

    pub(crate) fn advance(
        &mut self,
        gpu_in_use: bool,
        secs_into_run: f64,
        tx: &mut rune::Tx,
    ) -> bool {
        let advanced = self.follow(SpinnerMode::while_the_gpu_is(gpu_in_use), secs_into_run);
        tx.wake_after(std::time::Duration::from_secs_f64(secs_until_next_step(
            self.mode,
            secs_into_run,
        )));
        if advanced {
            tx.animated();
        }
        advanced
    }

    fn follow(&mut self, mode: SpinnerMode, secs_into_run: f64) -> bool {
        let mode = match (self.mode, mode) {
            (SpinnerMode::Stepped, _) => SpinnerMode::Stepped,
            (_, next) => next,
        };
        let mode_changed = self.mode != mode;
        self.mode = mode;
        let step = step_at(mode, secs_into_run);
        if mode == SpinnerMode::Smooth {
            self.smooth_shot = step;
        } else if mode_changed {
            self.stepped_started_step = Some(step);
        }
        let advanced = step != self.step || mode_changed;
        self.step = step;
        advanced
    }

    fn stepped_ticks_elapsed(&self) -> usize {
        self.step
            .saturating_sub(self.stepped_started_step.unwrap_or(self.step))
    }

    #[cfg(test)]
    pub(crate) fn mode(&self) -> SpinnerMode {
        self.mode
    }

    #[cfg(test)]
    pub(crate) fn smooth_shot(&self) -> usize {
        self.smooth_shot
    }

    #[cfg(test)]
    pub(crate) fn step(&self) -> usize {
        self.step
    }

    pub(crate) fn spinner(&self, key: &str, width: f32, run_seed: u64) -> El {
        prism_spinner_for(
            self.mode,
            key,
            width,
            run_seed,
            self.smooth_shot,
            self.step,
            self.stepped_ticks_elapsed(),
        )
    }
}

pub(crate) fn secs_until_next_step(mode: SpinnerMode, secs_into_run: f64) -> f64 {
    match mode {
        SpinnerMode::Smooth => secs_until_next_shot(secs_into_run),
        SpinnerMode::Stepped => {
            (step_at(mode, secs_into_run) + 1) as f64 * STEPPED_TICK_SECS - secs_into_run.max(0.0)
        }
    }
}

fn draw_marquee_dot(shape: Shape, at: Point, radius: f32, color: Color, lit: bool) -> Shape {
    let end = [at[0] + MARQUEE_DOT_STUB_PX, at[1]];
    let shape = if lit {
        shape.line(
            at,
            end,
            radius * 2.0 * MARQUEE_GLOW_RADIUS_MULT,
            LineCap::Round,
            color.alpha(color.a * MARQUEE_GLOW_ALPHA),
        )
    } else {
        shape
    };
    shape.line(at, end, radius * 2.0, LineCap::Round, color)
}

fn marquee_dots_along_segment(
    mut shape: Shape,
    from: Point,
    to: Point,
    gap: f32,
    start_idx: usize,
    start_carry: f32,
    base_radius: f32,
    fade: Fade,
    color: Color,
    phase_offset: usize,
    min_distance_from_start: f32,
    max_visible_dots: usize,
) -> (Shape, usize, f32) {
    let length = distance(from, to);
    if length <= 1e-3 || gap <= 1e-3 {
        return (shape, start_idx, start_carry);
    }
    let inside_scale = match fade {
        Fade::Steady => MARQUEE_INSIDE_RADIUS_SCALE,
        Fade::In | Fade::Out => 1.0,
    };
    let medium_alpha = match fade {
        Fade::Steady => MARQUEE_INSIDE_ALPHA_SCALE,
        Fade::In | Fade::Out => MARQUEE_OUTSIDE_ALPHA_SCALE,
    };
    let mut d = start_carry;
    let mut idx = start_idx;
    while d <= length {
        if d >= min_distance_from_start && idx < max_visible_dots {
            let along = (d / length).clamp(0.0, 1.0);
            let at = between(from, to, along);
            let phase = (idx + MARQUEE_PHASES - (phase_offset % MARQUEE_PHASES)) % MARQUEE_PHASES;
            let lit = phase == 0;
            let grow = match fade {
                Fade::Out => 1.0 + 0.35 * along,
                Fade::In | Fade::Steady => 1.0,
            };
            let radius = base_radius
                * inside_scale
                * grow
                * if lit {
                    MARQUEE_ACTIVE_RADIUS_BOOST
                } else {
                    1.0
                };
            let fade_strength = match fade {
                Fade::Steady => 1.0,
                Fade::In => 0.25 + 0.75 * fade.at(along),
                Fade::Out => 0.2 + 0.8 * fade.at(along),
            };
            let alpha =
                (MARQUEE_PHASE_ALPHAS[phase] * medium_alpha * fade_strength).clamp(0.0, 1.0);
            if alpha > 0.02 {
                shape = draw_marquee_dot(shape, at, radius, color.alpha(alpha), lit);
            }
        }
        d += gap;
        idx += 1;
    }
    (shape, idx, d - length)
}

fn primary_stretch_of(stretches: &[Stretch], fade: Fade) -> Option<&Stretch> {
    stretches
        .iter()
        .filter(|s| s.fade == fade && !s.from.is_empty() && !s.to.is_empty())
        .max_by(|a, b| a.intensity.total_cmp(&b.intensity))
}

fn photon_marquee_shape(
    stretches: &[Stretch],
    width: f32,
    step: usize,
    launch_ticks: usize,
) -> Shape {
    let max_visible_dots = launch_ticks.saturating_mul(MARQUEE_LAUNCH_DOTS_PER_TICK);
    if max_visible_dots == 0 {
        return Shape::new();
    }
    let gap = (width * MARQUEE_DOT_GAP_PER_WIDTH).max(MARQUEE_MIN_DOT_GAP_PX);
    let base_radius = (width * MARQUEE_DOT_RADIUS_PER_WIDTH).max(MARQUEE_MIN_DOT_RADIUS_PX);
    let phase_offset = step % MARQUEE_PHASES;
    let mut shape = Shape::new();
    let mut idx = 0usize;
    let mut carry = 0.0f32;
    if let Some(incoming) = primary_stretch_of(stretches, Fade::In) {
        (shape, idx, carry) = marquee_dots_along_segment(
            shape,
            middle(&incoming.from),
            middle(&incoming.to),
            gap,
            idx,
            carry,
            base_radius,
            Fade::In,
            Color::WHITE,
            phase_offset,
            0.0,
            max_visible_dots,
        );
    }
    if let Some(inside) = primary_stretch_of(stretches, Fade::Steady) {
        (shape, idx, carry) = marquee_dots_along_segment(
            shape,
            middle(&inside.from),
            middle(&inside.to),
            gap,
            idx,
            carry,
            base_radius,
            Fade::Steady,
            Color::WHITE,
            phase_offset,
            0.0,
            max_visible_dots,
        );
    }
    if let Some(exiting) = primary_stretch_of(stretches, Fade::Out) {
        let rays = exiting.from.len().min(MARQUEE_FAN_RAYS);
        let fan_start_min_sep =
            base_radius * MARQUEE_ACTIVE_RADIUS_BOOST * MARQUEE_MIN_FAN_SEPARATION_MULT;
        let end_spread = if rays >= 2 {
            distance(exiting.to[0], *exiting.to.last().expect("non-empty"))
        } else {
            0.0
        };
        let step_sep_at_end = if rays >= 2 {
            end_spread / (rays - 1) as f32
        } else {
            fan_start_min_sep
        };
        let ray_len = distance(middle(&exiting.from), middle(&exiting.to));
        let min_d = if step_sep_at_end > 1e-3 && rays >= 2 {
            (ray_len * (fan_start_min_sep / step_sep_at_end)).min(ray_len * 0.45)
        } else {
            0.0
        };
        for k in 0..rays {
            let ray_idx = if rays <= 1 {
                0
            } else {
                k * (exiting.from.len() - 1) / (rays - 1)
            };
            let slice_t = slice_edge(exiting.first_slice_edge + ray_idx);
            let color = dispersed_color(slice_t, 1.0);
            (shape, _, _) = marquee_dots_along_segment(
                shape,
                exiting.from[ray_idx],
                exiting.to[ray_idx],
                gap,
                idx,
                carry,
                base_radius,
                Fade::Out,
                color,
                phase_offset,
                min_d,
                max_visible_dots,
            );
        }
    }
    shape
}

pub(crate) fn prism_spinner_for(
    mode: SpinnerMode,
    key: &str,
    width: f32,
    run_seed: u64,
    smooth_shot: usize,
    step: usize,
    launch_ticks: usize,
) -> El {
    let size = [width, width * HEIGHT_PER_WIDTH];
    let circumradius = width * PRISM_CIRCUMRADIUS_PER_WIDTH;
    let center = [width / 2.0, size[1] / 2.0];
    let edge_width = (width * 0.007).max(1.0);
    let beam_width = (width * BEAM_WIDTH_PER_WIDTH).max(1.5);
    let smooth_angle = prism_angle_during(run_seed, smooth_shot);
    let prism = Prism::turned(center, circumradius, smooth_angle);
    let mut dice = Dice::for_shot(run_seed, smooth_shot % PATHS);
    let stretches =
        legible_random_shot(&prism, center, circumradius, smooth_angle, width, &mut dice);
    let mut root = el()
        .key(key.to_string())
        .size(size[0], size[1])
        .a11y_hidden();
    match mode {
        SpinnerMode::Smooth => {
            let whole = (stretches.iter()).map(|s| s.arrives_at).fold(0.0, f32::max);
            let mut light_group = el()
                .key(format!("{key}-smooth-light"))
                .absolute(0.0, 0.0)
                .size(size[0], size[1])
                .transition(Transition::asymmetric(
                    Transition::none(),
                    Transition::opacity(),
                ))
                .transition_motion(
                    Curve::tween(0.01, Easing::LINEAR),
                    Curve::tween(SMOOTH_STOP_SECS, Easing::EASE_IN),
                );
            for moment in 0..MOMENTS_PER_SHOT {
                let tent = Tent::around(moment, MOMENTS_PER_SHOT);
                let light = layer(
                    format!("{key}-shot-{smooth_shot}-moment-{moment}"),
                    size,
                    light_at_moment(&stretches, tent, whole, beam_width),
                );
                light_group = light_group.child(light.sequence(flash_when_reached(tent.peak)));
            }
            root = root
                .child(glass_prism_node(
                    key,
                    center,
                    circumradius,
                    edge_width,
                    smooth_angle,
                    true,
                ))
                .child(light_group);
        }
        SpinnerMode::Stepped => {
            let phase = step % MARQUEE_PHASES;
            let launch_key = launch_ticks.min(MARQUEE_LAUNCH_TICKS_CAP);
            let marquee_group = el()
                .key(format!("{key}-stepped-marquee"))
                .absolute(0.0, 0.0)
                .size(size[0], size[1])
                .transition(Transition::none())
                .child(layer(
                    format!("{key}-marquee-{smooth_shot}-{phase}-{launch_key}"),
                    size,
                    photon_marquee_shape(&stretches, width, step, launch_ticks),
                ));
            root = root
                .child(glass_prism_node(
                    key,
                    center,
                    circumradius,
                    edge_width,
                    smooth_angle,
                    false,
                ))
                .child(marquee_group);
        }
    }
    root
}

#[cfg(test)]
pub(crate) fn prism_spinner(key: &str, width: f32, run_seed: u64, shot: usize) -> El {
    prism_spinner_for(SpinnerMode::Smooth, key, width, run_seed, shot, shot, 0)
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

    fn lateral_order_is_kept_along(stretch: &Stretch, beam_width: f32) -> bool {
        let across = stretch.across_in_slice_order();
        let lateral_gap = |ray: usize, along: f32| {
            dot(
                minus(
                    stretch.shown_slice_edge(ray + 1, along, beam_width),
                    stretch.shown_slice_edge(ray, along, beam_width),
                ),
                across,
            )
        };
        (0..stretch.from.len() - 1).all(|ray| lateral_gap(ray, 0.0) * lateral_gap(ray, 1.0) > 0.0)
    }

    #[test]
    fn dispersed_slices_never_cross_each_other_inside_the_prism() {
        let width = 152.0;
        let circumradius = width * PRISM_CIRCUMRADIUS_PER_WIDTH;
        let center = [width / 2.0, width * HEIGHT_PER_WIDTH / 2.0];
        let beam_width = (width * BEAM_WIDTH_PER_WIDTH).max(1.5);
        for run_seed in 0..12 {
            for shot in 0..PATHS * 3 {
                let angle = prism_angle_during(run_seed, shot);
                let prism = Prism::turned(center, circumradius, angle);
                let mut dice = Dice::for_shot(run_seed, shot % PATHS);
                for _ in 0..MOST_REDRAWS_FOR_A_LEGIBLE_SHOT {
                    let incident = random_incident_ray(center, circumradius, angle, &mut dice);
                    for inside in trace(&prism, incident, width)
                        .iter()
                        .filter(|stretch| stretch.fade == Fade::Steady)
                    {
                        assert!(
                            lateral_order_is_kept_along(inside, beam_width),
                            "slices cross inside the prism for seed {run_seed}, shot {shot}"
                        );
                    }
                }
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

    #[test]
    fn the_pace_follows_the_gpu_and_keeps_the_prism_where_the_smooth_light_left_it() {
        let mut pace = Pace::default();
        assert!(
            !pace.follow(SpinnerMode::Smooth, 0.0),
            "the run starts on shot 0"
        );
        assert!(pace.follow(SpinnerMode::Smooth, SHOT_SECS * 2.5));
        assert_eq!(
            (pace.mode(), pace.smooth_shot(), pace.step()),
            (SpinnerMode::Smooth, 2, 2)
        );

        let into_the_gpu_stage = SHOT_SECS * 2.6;
        assert!(
            pace.follow(SpinnerMode::Stepped, into_the_gpu_stage),
            "switching modes redraws"
        );
        assert_eq!(pace.mode(), SpinnerMode::Stepped);
        assert_eq!(
            pace.smooth_shot(),
            2,
            "the prism morphs from the angle the light left"
        );
        assert_eq!(
            pace.step(),
            step_at(SpinnerMode::Stepped, into_the_gpu_stage)
        );
        assert!(!pace.follow(SpinnerMode::Stepped, into_the_gpu_stage + 0.001));
        assert!(pace.follow(SpinnerMode::Stepped, into_the_gpu_stage + STEPPED_TICK_SECS));
        assert_eq!(pace.smooth_shot(), 2, "ticks never turn the prism");

        let back_off_the_gpu = SHOT_SECS * 4.1;
        assert!(pace.follow(SpinnerMode::Smooth, back_off_the_gpu));
        assert_eq!(
            (pace.mode(), pace.smooth_shot(), pace.step()),
            (
                SpinnerMode::Stepped,
                2,
                step_at(SpinnerMode::Stepped, back_off_the_gpu)
            ),
            "once stepped, the run stays stepped without spinning again"
        );
    }

    #[test]
    fn the_stepped_spinner_advances_once_per_tick_and_renders_every_tick() {
        assert_eq!(step_at(SpinnerMode::Stepped, -0.5), 0);
        assert_eq!(step_at(SpinnerMode::Stepped, 0.0), 0);
        assert_eq!(step_at(SpinnerMode::Stepped, STEPPED_TICK_SECS - 0.001), 0);
        assert_eq!(step_at(SpinnerMode::Stepped, STEPPED_TICK_SECS), 1);
        let wait = secs_until_next_step(SpinnerMode::Stepped, STEPPED_TICK_SECS * 2.25);
        assert!((wait - STEPPED_TICK_SECS * 0.75).abs() < 1e-9);
        for smooth_shot in 0..4 {
            for step in 0..MARQUEE_PHASES * 2 {
                let _ = prism_spinner_for(
                    SpinnerMode::Stepped,
                    "spinner",
                    152.0,
                    0,
                    smooth_shot,
                    step,
                    step,
                );
            }
        }
    }
}
