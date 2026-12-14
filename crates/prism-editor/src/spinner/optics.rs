use rune::ShapeGradient as Gradient;
use rune::color::oklch;
use rune::{Color, El, Shape, canvas};

pub(crate) type Point = [f32; 2];

const GLASS_INDEX_RED_TO_VIOLET: (f32, f32) = (1.42, 1.62);
pub(crate) const GLASS_INDEX_WHITE: f32 = 1.52;
const SPECTRUM_HUES_OKLCH_DEG: (f32, f32) = (25.0, 300.0);
pub(crate) const SPECTRUM_SLICES: usize = 8;
const NEAREST_HIT_DISTANCE: f32 = 0.01;

pub(crate) fn lerp(range: (f32, f32), at: f32) -> f32 {
    range.0 + (range.1 - range.0) * at
}

pub(crate) fn between(a: Point, b: Point, at: f32) -> Point {
    [lerp((a[0], b[0]), at), lerp((a[1], b[1]), at)]
}

pub(crate) fn offset(from: Point, heading: Point, distance: f32) -> Point {
    [
        from[0] + heading[0] * distance,
        from[1] + heading[1] * distance,
    ]
}

pub(crate) fn minus(a: Point, b: Point) -> Point {
    [a[0] - b[0], a[1] - b[1]]
}

pub(crate) fn distance(a: Point, b: Point) -> f32 {
    let d = minus(b, a);
    d[0].hypot(d[1])
}

pub(crate) fn heading_at(angle: f32) -> Point {
    [angle.cos(), angle.sin()]
}

pub(crate) fn opposite(heading: Point) -> Point {
    [-heading[0], -heading[1]]
}

pub(crate) fn dot(a: Point, b: Point) -> f32 {
    a[0] * b[0] + a[1] * b[1]
}

fn cross(a: Point, b: Point) -> f32 {
    a[0] * b[1] - a[1] * b[0]
}

pub(crate) fn normalized(v: Point) -> Point {
    let length = v[0].hypot(v[1]);
    [v[0] / length, v[1] / length]
}

pub(crate) fn refracted(
    heading: Point,
    normal_facing_ray: Point,
    index_ratio: f32,
) -> Option<Point> {
    let cos_incidence = -dot(heading, normal_facing_ray);
    let sin2_refraction = index_ratio * index_ratio * (1.0 - cos_incidence * cos_incidence);
    (sin2_refraction <= 1.0).then(|| {
        let along_normal = index_ratio * cos_incidence - (1.0 - sin2_refraction).sqrt();
        normalized(offset(
            [heading[0] * index_ratio, heading[1] * index_ratio],
            normal_facing_ray,
            along_normal,
        ))
    })
}

pub(crate) fn reflected(heading: Point, normal: Point) -> Point {
    offset(heading, normal, -2.0 * dot(heading, normal))
}

pub(crate) fn refractive_index(spectrum: f32) -> f32 {
    lerp(GLASS_INDEX_RED_TO_VIOLET, spectrum)
}

pub(crate) fn dispersed_color(spectrum: f32, separation: f32) -> Color {
    oklch(
        lerp((0.98, 0.82), separation),
        0.2 * separation,
        lerp(SPECTRUM_HUES_OKLCH_DEG, spectrum),
    )
}

pub(crate) fn reflectance(heading: Point, normal_facing_ray: Point, index_ratio: f32) -> f32 {
    let cos_incidence = -dot(heading, normal_facing_ray);
    let sin2_refraction = index_ratio * index_ratio * (1.0 - cos_incidence * cos_incidence);
    if sin2_refraction >= 1.0 {
        return 1.0;
    }
    let cos_refraction = (1.0 - sin2_refraction).sqrt();
    let amplitude = |a: f32, b: f32| ((a - b) / (a + b)).powi(2);
    let across_plane = amplitude(index_ratio * cos_incidence, cos_refraction);
    let in_plane = amplitude(index_ratio * cos_refraction, cos_incidence);
    (across_plane + in_plane) / 2.0
}

pub(crate) fn slice_edge(edge: usize) -> f32 {
    edge as f32 / SPECTRUM_SLICES as f32
}

#[derive(Clone, Copy)]
pub(crate) struct Face {
    pub(crate) from: Point,
    pub(crate) to: Point,
}

impl Face {
    pub(crate) fn at(&self, along: f32) -> Point {
        between(self.from, self.to, along)
    }

    pub(crate) fn outward_normal(&self) -> Point {
        let run = minus(self.to, self.from);
        normalized([run[1], -run[0]])
    }

    pub(crate) fn hit_by(&self, origin: Point, heading: Point) -> Option<Point> {
        let run = minus(self.to, self.from);
        let facing = cross(heading, run);
        let to_face = minus(self.from, origin);
        let travelled = cross(to_face, run) / facing;
        let along = cross(to_face, heading) / facing;
        (travelled > NEAREST_HIT_DISTANCE && (0.0..=1.0).contains(&along))
            .then(|| offset(origin, heading, travelled))
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Prism {
    pub(crate) apex: Point,
    pub(crate) base_right: Point,
    pub(crate) base_left: Point,
}

impl Prism {
    pub(crate) fn turned(center: Point, circumradius: f32, clockwise_rad: f32) -> Self {
        let corner = |turns: f32| {
            offset(
                center,
                heading_at(turns * std::f32::consts::TAU + clockwise_rad),
                circumradius,
            )
        };
        Self {
            apex: corner(-0.25),
            base_right: corner(1.0 / 12.0),
            base_left: corner(5.0 / 12.0),
        }
    }

    pub(crate) fn left_face(&self) -> Face {
        Face {
            from: self.base_left,
            to: self.apex,
        }
    }

    pub(crate) fn right_face(&self) -> Face {
        Face {
            from: self.apex,
            to: self.base_right,
        }
    }

    pub(crate) fn base_face(&self) -> Face {
        Face {
            from: self.base_right,
            to: self.base_left,
        }
    }

    pub(crate) fn clockwise_faces(&self) -> [Face; 3] {
        [self.right_face(), self.base_face(), self.left_face()]
    }

    pub(crate) fn first_face_hit(&self, origin: Point, heading: Point) -> Option<(usize, Point)> {
        self.clockwise_faces()
            .into_iter()
            .enumerate()
            .filter_map(|(face, edge)| edge.hit_by(origin, heading).map(|hit| (face, hit)))
            .min_by(|a, b| distance(origin, a.1).total_cmp(&distance(origin, b.1)))
    }

    pub(crate) fn outline(&self) -> Vec<Point> {
        vec![self.apex, self.base_right, self.base_left]
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Tent {
    pub(crate) rise_from: f32,
    pub(crate) peak: f32,
    pub(crate) fall_to: f32,
}

impl Tent {
    pub(crate) fn around(node: usize, nodes: usize) -> Self {
        let spacing = 1.0 / (nodes - 1) as f32;
        let peak = node as f32 * spacing;
        Self {
            rise_from: (peak - spacing).max(0.0),
            peak,
            fall_to: (peak + spacing).min(1.0),
        }
    }
}

fn ribbon(from: Point, to: Point, half_width: f32) -> Vec<Point> {
    let run = normalized(minus(to, from));
    let across = [-run[1], run[0]];
    vec![
        offset(from, across, -half_width),
        offset(to, across, -half_width),
        offset(to, across, half_width),
        offset(from, across, half_width),
    ]
}

pub(crate) fn fading_ribbon(
    shape: Shape,
    from: Point,
    to: Point,
    half_width: f32,
    stops: &[(f32, Color)],
) -> Shape {
    shape.fill_gradient(
        ribbon(from, to, half_width),
        Gradient::linear(from, to, stops),
    )
}

pub(crate) fn layer(key: String, size: [f32; 2], shape: Shape) -> El {
    canvas(shape)
        .key(key)
        .absolute(0.0, 0.0)
        .size(size[0], size[1])
}
