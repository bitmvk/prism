//! Schema-driven tool parameters.
//!
//! A tool declares `ParamSpec`s; the schema drives the generated UI, the sidecar format,
//! the WGSL `Params` struct and (later) the Luau bindings. Values live in `Params`.

use crate::geom::{Mat3, Pt, Rect};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    None,
    Stops,
    Kelvin,
    Degrees,
    Percent,
    /// Detail size in pixels of the full-resolution source. The core scales it to render
    /// pixels before the shader sees it, so previews match the export.
    SourcePixels,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub group: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RangeVal {
    pub lo: f32,
    pub hi: f32,
    pub feather: f32,
}

/// Color wheel value: hue in degrees, saturation 0..1, luminance offset -1..1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WheelVal {
    pub hue: f32,
    pub sat: f32,
    pub lum: f32,
}

/// Monotone cubic curve through control points in 0..1 × 0..1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Curve {
    pub points: Vec<Pt>,
}

impl Default for Curve {
    fn default() -> Self {
        Self::identity()
    }
}

impl Curve {
    pub fn identity() -> Self {
        Self {
            points: vec![Pt::new(0.0, 0.0), Pt::new(1.0, 1.0)],
        }
    }
    pub fn flat(y: f32) -> Self {
        Self {
            points: vec![Pt::new(0.0, y), Pt::new(1.0, y)],
        }
    }

    /// Evaluates the curve. `periodic` curves wrap x (hue curves).
    pub fn eval(&self, x: f32, periodic: bool) -> f32 {
        let mut pts = self.points.clone();
        pts.sort_by(|a, b| a.x.total_cmp(&b.x));
        if pts.is_empty() {
            return x;
        }
        let x = if periodic { x.rem_euclid(1.0) } else { x };
        if periodic {
            let (first, last) = (pts[0], pts[pts.len() - 1]);
            pts.insert(0, Pt::new(last.x - 1.0, last.y));
            pts.push(Pt::new(first.x + 1.0, first.y));
        }
        if pts.len() == 1 {
            return pts[0].y;
        }
        if x <= pts[0].x {
            return pts[0].y;
        }
        if x >= pts[pts.len() - 1].x {
            return pts[pts.len() - 1].y;
        }
        // Fritsch–Carlson monotone cubic Hermite.
        let n = pts.len();
        let d: Vec<f32> = (0..n - 1)
            .map(|i| (pts[i + 1].y - pts[i].y) / (pts[i + 1].x - pts[i].x).max(1e-6))
            .collect();
        let mut m = vec![0.0f32; n];
        m[0] = d[0];
        m[n - 1] = d[n - 2];
        for i in 1..n - 1 {
            m[i] = if d[i - 1] * d[i] <= 0.0 {
                0.0
            } else {
                (d[i - 1] + d[i]) * 0.5
            };
        }
        for i in 0..n - 1 {
            if d[i] == 0.0 {
                m[i] = 0.0;
                m[i + 1] = 0.0;
            } else {
                let (a, b) = (m[i] / d[i], m[i + 1] / d[i]);
                let s = a * a + b * b;
                if s > 9.0 {
                    let t = 3.0 / s.sqrt();
                    m[i] = t * a * d[i];
                    m[i + 1] = t * b * d[i];
                }
            }
        }
        let i = (0..n - 1).find(|&i| x < pts[i + 1].x).unwrap_or(n - 2);
        let h = pts[i + 1].x - pts[i].x;
        let t = (x - pts[i].x) / h;
        let (t2, t3) = (t * t, t * t * t);
        (2.0 * t3 - 3.0 * t2 + 1.0) * pts[i].y
            + (t3 - 2.0 * t2 + t) * h * m[i]
            + (-2.0 * t3 + 3.0 * t2) * pts[i + 1].y
            + (t3 - t2) * h * m[i + 1]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RampStop {
    pub pos: f32,
    pub color: [f32; 3],
}

/// Color ramp (gradient map, split toning). Colors are working-space linear.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorRamp {
    pub stops: Vec<RampStop>,
}

impl Default for ColorRamp {
    fn default() -> Self {
        Self {
            stops: vec![
                RampStop {
                    pos: 0.0,
                    color: [0.0; 3],
                },
                RampStop {
                    pos: 1.0,
                    color: [1.0; 3],
                },
            ],
        }
    }
}

impl ColorRamp {
    pub fn eval(&self, t: f32) -> [f32; 3] {
        let mut s = self.stops.clone();
        s.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        match s.len() {
            0 => [t; 3],
            1 => s[0].color,
            _ => {
                if t <= s[0].pos {
                    return s[0].color;
                }
                for w in s.windows(2) {
                    if t <= w[1].pos {
                        let f = (t - w[0].pos) / (w[1].pos - w[0].pos).max(1e-6);
                        return std::array::from_fn(|c| {
                            w[0].color[c] * (1.0 - f) + w[1].color[c] * f
                        });
                    }
                }
                s[s.len() - 1].color
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PathPoint {
    pub at: Pt,
    /// Bezier handles, relative to `at`.
    pub handle_in: Pt,
    pub handle_out: Pt,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BezierPath {
    pub closed: bool,
    pub points: Vec<PathPoint>,
}

impl BezierPath {
    /// Flattens to a polyline (16 segments per curve).
    pub fn flatten(&self) -> Vec<Pt> {
        let n = self.points.len();
        let segs = if self.closed { n } else { n.saturating_sub(1) };
        let mut out = Vec::new();
        for i in 0..segs {
            let (a, b) = (self.points[i], self.points[(i + 1) % n]);
            let p1 = Pt::new(a.at.x + a.handle_out.x, a.at.y + a.handle_out.y);
            let p2 = Pt::new(b.at.x + b.handle_in.x, b.at.y + b.handle_in.y);
            for k in 0..16 {
                let t = k as f32 / 16.0;
                let u = 1.0 - t;
                let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
                out.push(Pt::new(
                    w[0] * a.at.x + w[1] * p1.x + w[2] * p2.x + w[3] * b.at.x,
                    w[0] * a.at.y + w[1] * p1.y + w[2] * p2.y + w[3] * b.at.y,
                ));
            }
        }
        if !self.closed
            && let Some(last) = self.points.last()
        {
            out.push(last.at);
        }
        out
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub at: Pt,
    pub pressure: f32,
}

/// A brush stroke. Radius is a position-like size (Pt units), so it stays attached to
/// image content regardless of render scale.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Stroke {
    pub points: Vec<StrokePoint>,
    pub radius: f32,
    pub hardness: f32,
    pub flow: f32,
    pub erase: bool,
}

/// Reference to a blob stored in `EditRecord::blobs`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlobRef(pub String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamKind {
    Float {
        default: f32,
        min: f32,
        max: f32,
        #[serde(default)]
        soft: Option<(f32, f32)>,
        #[serde(default)]
        unit: Unit,
    },
    Int {
        default: i32,
        min: i32,
        max: i32,
    },
    Bool {
        default: bool,
    },
    Enum {
        default: usize,
        options: Vec<String>,
    },
    /// Degrees.
    Angle {
        default: f32,
    },
    Range {
        default: RangeVal,
    },
    Color {
        default: [f32; 3],
        #[serde(default)]
        picker: bool,
    },
    Wheel {
        #[serde(default)]
        default: WheelVal,
    },
    Curve {
        #[serde(default)]
        default: Curve,
        #[serde(default)]
        periodic: bool,
    },
    Gradient {
        #[serde(default)]
        default: ColorRamp,
    },
    Matrix3 {
        #[serde(default)]
        default: Mat3,
    },
    Point {
        default: Pt,
    },
    Rect {
        default: Rect,
    },
    Path,
    Strokes,
    Lut3d,
    Blob,
    Struct {
        fields: Vec<ParamSpec>,
    },
    /// A list whose items all have the same kind; starts with `default_len` default items.
    List {
        item: Box<ParamKind>,
        #[serde(default)]
        default_len: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamValue {
    Float(f32),
    Int(i32),
    Bool(bool),
    Enum(usize),
    Range(RangeVal),
    Color([f32; 3]),
    Wheel(WheelVal),
    Curve(Curve),
    Gradient(ColorRamp),
    Matrix3(Mat3),
    Point(Pt),
    Rect(Rect),
    Path(BezierPath),
    Strokes(Vec<Stroke>),
    Lut3d(Option<BlobRef>),
    Blob(Option<BlobRef>),
    Struct(BTreeMap<String, ParamValue>),
    List(Vec<ParamValue>),
}

impl ParamValue {
    /// Traverses nested `Struct` fields and `List` indices (`"bands.0.sat"`).
    /// A leading numeric segment indexes this value when it is a `List`.
    pub fn get_at(&self, path: &str) -> Option<&ParamValue> {
        if path.is_empty() {
            return Some(self);
        }
        let mut cur = self;
        for seg in path.split('.') {
            cur = match cur {
                ParamValue::Struct(m) => m.get(seg)?,
                ParamValue::List(items) => items.get(seg.parse::<usize>().ok()?)?,
                _ => return None,
            };
        }
        Some(cur)
    }
}

impl ParamKind {
    pub fn default_value(&self) -> ParamValue {
        use ParamKind as K;
        use ParamValue as V;
        match self {
            K::Float { default, .. } => V::Float(*default),
            K::Int { default, .. } => V::Int(*default),
            K::Bool { default } => V::Bool(*default),
            K::Enum { default, .. } => V::Enum(*default),
            K::Angle { default } => V::Float(*default),
            K::Range { default } => V::Range(*default),
            K::Color { default, .. } => V::Color(*default),
            K::Wheel { default } => V::Wheel(*default),
            K::Curve { default, .. } => V::Curve(default.clone()),
            K::Gradient { default } => V::Gradient(default.clone()),
            K::Matrix3 { default } => V::Matrix3(*default),
            K::Point { default } => V::Point(*default),
            K::Rect { default } => V::Rect(*default),
            K::Path => V::Path(BezierPath::default()),
            K::Strokes => V::Strokes(Vec::new()),
            K::Lut3d => V::Lut3d(None),
            K::Blob => V::Blob(None),
            K::Struct { fields } => V::Struct(
                fields
                    .iter()
                    .map(|f| (f.key.clone(), f.kind.default_value()))
                    .collect(),
            ),
            K::List { item, default_len } => V::List(vec![item.default_value(); *default_len]),
        }
    }

    /// Whether `v` has the right shape for this kind.
    pub fn accepts(&self, v: &ParamValue) -> bool {
        use ParamKind as K;
        use ParamValue as V;
        match (self, v) {
            (K::Float { .. } | K::Angle { .. }, V::Float(_))
            | (K::Int { .. }, V::Int(_))
            | (K::Bool { .. }, V::Bool(_))
            | (K::Range { .. }, V::Range(_))
            | (K::Color { .. }, V::Color(_))
            | (K::Wheel { .. }, V::Wheel(_))
            | (K::Curve { .. }, V::Curve(_))
            | (K::Gradient { .. }, V::Gradient(_))
            | (K::Matrix3 { .. }, V::Matrix3(_))
            | (K::Point { .. }, V::Point(_))
            | (K::Rect { .. }, V::Rect(_))
            | (K::Path, V::Path(_))
            | (K::Strokes, V::Strokes(_))
            | (K::Lut3d, V::Lut3d(_))
            | (K::Blob, V::Blob(_)) => true,
            (K::Enum { options, .. }, V::Enum(i)) => *i < options.len(),
            (K::Struct { fields }, V::Struct(m)) => fields
                .iter()
                .all(|f| m.get(&f.key).is_some_and(|v| f.kind.accepts(v))),
            (K::List { item, .. }, V::List(items)) => items.iter().all(|v| item.accepts(v)),
            _ => false,
        }
    }
}

/// Parameter values of one tool instance, keyed by `ParamSpec::key`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Params(pub BTreeMap<String, ParamValue>);

impl Params {
    pub fn defaults(specs: &[ParamSpec]) -> Self {
        Self(
            specs
                .iter()
                .map(|s| (s.key.clone(), s.kind.default_value()))
                .collect(),
        )
    }
    pub fn get<T: FromParam>(&self, key: &str) -> Option<T> {
        self.0.get(key).and_then(T::from_param)
    }
    pub fn set(&mut self, key: &str, v: impl Into<ParamValue>) {
        self.0.insert(key.to_string(), v.into());
    }
    pub fn with(mut self, key: &str, v: impl Into<ParamValue>) -> Self {
        self.set(key, v);
        self
    }
    pub fn value(&self, key: &str) -> Option<&ParamValue> {
        self.0.get(key)
    }
    /// Looks up a nested path: `"bands.0.sat"` reads list item 0's `sat` field.
    pub fn get_at(&self, path: &str) -> Option<&ParamValue> {
        let (head, rest) = path.split_once('.').unwrap_or((path, ""));
        let first = self.0.get(head)?;
        if rest.is_empty() {
            Some(first)
        } else {
            first.get_at(rest)
        }
    }
    /// `get_at` converted with `FromParam` (e.g. `get_at_as::<bool>("bands.0.enabled")`).
    pub fn get_at_as<T: FromParam>(&self, path: &str) -> Option<T> {
        self.get_at(path).and_then(T::from_param)
    }
}

pub trait FromParam: Sized {
    fn from_param(v: &ParamValue) -> Option<Self>;
}

macro_rules! param_conv {
    ($t:ty, $($pat:ident)|+ => $out:ident) => {
        impl FromParam for $t {
            fn from_param(v: &ParamValue) -> Option<Self> {
                match v {
                    $(ParamValue::$pat(x) => Some(x.clone()),)+
                    _ => None,
                }
            }
        }
        impl From<$t> for ParamValue {
            fn from(v: $t) -> Self {
                ParamValue::$out(v)
            }
        }
    };
}

param_conv!(f32, Float => Float);
param_conv!(i32, Int => Int);
param_conv!(bool, Bool => Bool);
param_conv!(usize, Enum => Enum);
param_conv!(RangeVal, Range => Range);
param_conv!([f32; 3], Color => Color);
param_conv!(WheelVal, Wheel => Wheel);
param_conv!(Curve, Curve => Curve);
param_conv!(ColorRamp, Gradient => Gradient);
param_conv!(Mat3, Matrix3 => Matrix3);
param_conv!(Pt, Point => Point);
param_conv!(Rect, Rect => Rect);
param_conv!(BezierPath, Path => Path);
param_conv!(Vec<Stroke>, Strokes => Strokes);
param_conv!(Option<BlobRef>, Blob | Lut3d => Blob);
param_conv!(Vec<ParamValue>, List => List);
param_conv!(BTreeMap<String, ParamValue>, Struct => Struct);
