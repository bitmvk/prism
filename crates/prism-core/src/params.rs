use crate::color::WorkingSpace;
use crate::cost::{Cost, pay};
use crate::geom::{Mat3, Pt, Rect};
use crate::lut::Lut3d;
use crate::perceptual_ramp::PerceptualRamp;
use crate::shared::Shared;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamUnit {
    Plain,
    Strength,
    Stops,
    Kelvin,
    Degrees,
    Percent,
    SourcePixels,
    LongEdgeFraction,
    FrameFraction,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    pub kind: ParamKind,
    #[serde(default)]
    pub hidden: bool,
    #[serde(default = "yes")]
    pub gesture: bool,
}

fn yes() -> bool {
    true
}

pub const RANGE_TOP_AT_DIFFUSE_WHITE: f32 = 1.0;

fn diffuse_white() -> f32 {
    RANGE_TOP_AT_DIFFUSE_WHITE
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RangeVal {
    pub lo: f32,
    pub hi: f32,
    pub feather: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WheelVal {
    pub hue: f32,
    pub sat: f32,
    pub lum: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HueZonesShape {
    Monochromatic,
    Analogous,
    RightAngle,
    #[default]
    Complementary,
    Half,
    Split,
    DoubleSplit,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HueZone {
    pub center_degrees: f32,
    pub width_degrees: f32,
}

impl HueZone {
    const fn of(center_degrees: f32, width_degrees: f32) -> Self {
        Self {
            center_degrees,
            width_degrees,
        }
    }
}

impl HueZonesShape {
    pub const MOST_ZONES: usize = 2;
    pub const ALL: [Self; 7] = [
        Self::Monochromatic,
        Self::Analogous,
        Self::RightAngle,
        Self::Complementary,
        Self::Half,
        Self::Split,
        Self::DoubleSplit,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Self::Monochromatic => "monochromatic",
            Self::Analogous => "analogous",
            Self::RightAngle => "right_angle",
            Self::Complementary => "complementary",
            Self::Half => "half",
            Self::Split => "split",
            Self::DoubleSplit => "double_split",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|shape| shape.key() == key)
    }

    fn matsuda_zones_at_angle_zero(self) -> &'static [HueZone] {
        const NARROW: f32 = 18.0;
        const QUARTER: f32 = 93.6;
        const SIDE: f32 = 79.2;
        const HALF: f32 = 180.0;
        match self {
            Self::Monochromatic => const { &[HueZone::of(0.0, NARROW)] },
            Self::Analogous => const { &[HueZone::of(0.0, QUARTER)] },
            Self::RightAngle => const { &[HueZone::of(0.0, NARROW), HueZone::of(90.0, SIDE)] },
            Self::Complementary => {
                const { &[HueZone::of(0.0, NARROW), HueZone::of(180.0, NARROW)] }
            }
            Self::Half => const { &[HueZone::of(0.0, HALF)] },
            Self::Split => const { &[HueZone::of(0.0, QUARTER), HueZone::of(180.0, NARROW)] },
            Self::DoubleSplit => {
                const { &[HueZone::of(0.0, QUARTER), HueZone::of(180.0, QUARTER)] }
            }
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HueZones {
    pub shape: HueZonesShape,
    pub angle: f32,
}

impl HueZones {
    pub fn zones(self) -> impl Iterator<Item = HueZone> {
        let at_angle_zero = self.shape.matsuda_zones_at_angle_zero();
        at_angle_zero.iter().map(move |zone| HueZone {
            center_degrees: (zone.center_degrees + self.angle).rem_euclid(360.0),
            ..*zone
        })
    }
}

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

    pub fn eval(&self, x: f32, periodic: bool) -> f32 {
        self.evaluator(periodic).eval(x)
    }

    pub fn evaluator(&self, periodic: bool) -> CurveEvaluator {
        let mut knots = self.points.clone();
        knots.sort_by(|a, b| a.x.total_cmp(&b.x));
        if periodic && !knots.is_empty() {
            merge_seam_knots(&mut knots);
            let (first, last) = (knots[0], knots[knots.len() - 1]);
            knots.insert(0, Pt::new(last.x - 1.0, last.y));
            knots.push(Pt::new(first.x + 1.0, first.y));
        }
        CurveEvaluator {
            periodic,
            spline: Spline::monotone(knots),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct StraightCurve {
    pub(crate) offset: f32,
    pub(crate) slope: f32,
}

#[derive(Clone, Debug)]
pub(crate) struct Spline {
    knots: Vec<Pt>,
    tangents: Vec<f32>,
}

impl Spline {
    pub(crate) fn new(knots: Vec<Pt>, tangents: Vec<f32>) -> Self {
        assert_eq!(knots.len(), tangents.len(), "a tangent for every knot");
        Self { knots, tangents }
    }

    pub(crate) fn monotone(knots: Vec<Pt>) -> Self {
        let tangents = fritsch_carlson_tangents(&knots);
        Self::new(knots, tangents)
    }

    pub(crate) fn eval(&self, x: f32) -> Option<f32> {
        let (first, last) = (self.knots.first()?, self.knots.last()?);
        Some(if self.knots.len() == 1 || x <= first.x {
            first.y
        } else if x >= last.x {
            last.y
        } else {
            cubic_hermite_between_knots(&self.knots, &self.tangents, x)
        })
    }
}

#[derive(Clone, Debug)]
pub struct CurveEvaluator {
    periodic: bool,
    spline: Spline,
}

impl CurveEvaluator {
    pub fn eval(&self, x: f32) -> f32 {
        let within = if self.periodic { x.rem_euclid(1.0) } else { x };
        self.spline.eval(within).unwrap_or(x)
    }

    pub(crate) fn straight(&self) -> Option<StraightCurve> {
        let knots = &self.spline.knots;
        let Some(first) = knots.first() else {
            return Some(StraightCurve {
                offset: 0.0,
                slope: 1.0,
            });
        };
        if knots.iter().all(|knot| knot.y == first.y) {
            return Some(StraightCurve {
                offset: first.y,
                slope: 0.0,
            });
        }
        match knots[..] {
            [start, end] if !self.periodic && start.x == 0.0 && end.x == 1.0 => {
                Some(StraightCurve {
                    offset: start.y,
                    slope: end.y - start.y,
                })
            }
            _ => None,
        }
    }
}

fn merge_seam_knots(pts: &mut Vec<Pt>) {
    let (first, last) = (pts[0], pts[pts.len() - 1]);
    if first.x.abs() <= 1e-5 && (last.x - 1.0).abs() <= 1e-5 {
        pts.pop();
    }
}

fn fritsch_carlson_tangents(pts: &[Pt]) -> Vec<f32> {
    let n = pts.len();
    if n < 2 {
        return vec![0.0; n];
    }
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
    m
}

fn cubic_hermite_between_knots(pts: &[Pt], m: &[f32], x: f32) -> f32 {
    let n = pts.len();
    let knots_at_or_before_x = pts[1..].partition_point(|p| p.x <= x);
    let i = knots_at_or_before_x.min(n - 2);
    let h = pts[i + 1].x - pts[i].x;
    let t = (x - pts[i].x) / h;
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * pts[i].y
        + (t3 - 2.0 * t2 + t) * h * m[i]
        + (-2.0 * t3 + 3.0 * t2) * pts[i + 1].y
        + (t3 - t2) * h * m[i + 1]
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct RampStop {
    pub pos: f32,
    pub color: [f32; 3],
}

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RampInterpolation {
    #[default]
    Linear,
    Perceptual,
}

pub(crate) const COINCIDENT_STOPS_APART: f32 = 1e-6;

impl ColorRamp {
    pub fn eval(
        &self,
        t: f32,
        interpolation: RampInterpolation,
        working: &WorkingSpace,
    ) -> [f32; 3] {
        self.evaluator(interpolation, working).eval(t)
    }

    pub fn evaluator(
        &self,
        interpolation: RampInterpolation,
        working: &WorkingSpace,
    ) -> ColorRampEvaluator {
        let mut stops = self.stops.clone();
        stops.sort_by(|a, b| a.pos.total_cmp(&b.pos));
        ColorRampEvaluator(match interpolation {
            RampInterpolation::Linear => Interpolator::Linear(stops),
            RampInterpolation::Perceptual => {
                Interpolator::Perceptual(PerceptualRamp::through(&stops, &working.primaries))
            }
        })
    }
}

#[derive(Clone, Debug)]
pub struct ColorRampEvaluator(Interpolator);

#[derive(Clone, Debug)]
enum Interpolator {
    Linear(Vec<RampStop>),
    Perceptual(PerceptualRamp),
}

impl ColorRampEvaluator {
    pub fn eval(&self, t: f32) -> [f32; 3] {
        match &self.0 {
            Interpolator::Linear(stops) => linear_between_stops(stops, t),
            Interpolator::Perceptual(ramp) => ramp.eval(t),
        }
    }
}

fn linear_between_stops(stops: &[RampStop], t: f32) -> [f32; 3] {
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        return [t; 3];
    };
    if t <= first.pos {
        return first.color;
    }
    let Some(pair) = stops.windows(2).find(|pair| t <= pair[1].pos) else {
        return last.color;
    };
    let f = (t - pair[0].pos) / (pair[1].pos - pair[0].pos).max(COINCIDENT_STOPS_APART);
    std::array::from_fn(|c| pair[0].color[c] * (1.0 - f) + pair[1].color[c] * f)
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct StrokePoint {
    pub at: Pt,
    pub pressure: f32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Stroke {
    pub points: Vec<StrokePoint>,
    pub radius: f32,
    pub hardness: f32,
    pub flow: f32,
    pub erase: bool,
}

impl PartialEq for Stroke {
    fn eq(&self, other: &Self) -> bool {
        pay(Cost::StrokeContentCompared);
        let Stroke {
            points,
            radius,
            hardness,
            flow,
            erase,
        } = self;
        (points, radius, hardness, flow, erase)
            == (
                &other.points,
                &other.radius,
                &other.hardness,
                &other.flow,
                &other.erase,
            )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BlobRef(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct OptionKey(String);

impl OptionKey {
    pub fn new(key: &str) -> Self {
        Self(key.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl From<&str> for OptionKey {
    fn from(key: &str) -> Self {
        Self::new(key)
    }
}

impl PartialEq<str> for OptionKey {
    fn eq(&self, other: &str) -> bool {
        self.0 == other
    }
}

impl std::fmt::Display for OptionKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnumOption {
    pub key: OptionKey,
    pub label: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub one_wheel: Vec<String>,
}

impl EnumOption {
    pub fn new(key: &str, label: &str) -> Self {
        Self {
            key: OptionKey::new(key),
            label: label.to_string(),
            one_wheel: Vec::new(),
        }
    }
}

fn is_as_admitted(kind: &ParamKind, v: &ParamValue) -> bool {
    match (kind, v) {
        (ParamKind::Enum { options, .. }, ParamValue::UnresolvedEnumIndex(index)) => {
            options.get(*index as usize).is_none()
        }
        (ParamKind::Struct { fields }, ParamValue::Struct(values)) => (fields.iter())
            .all(|f| (values.get(&f.key)).is_some_and(|v| is_as_admitted(&f.kind, v))),
        (ParamKind::List { item, .. }, ParamValue::List(items)) => {
            items.iter().all(|v| is_as_admitted(item, v))
        }
        _ => true,
    }
}

fn admit_value(kind: &ParamKind, v: &mut ParamValue) {
    match (kind, &mut *v) {
        (ParamKind::Enum { options, .. }, ParamValue::UnresolvedEnumIndex(index)) => {
            if let Some(option) = options.get(*index as usize) {
                *v = ParamValue::Enum(option.key.clone());
            }
        }
        (ParamKind::Struct { fields }, ParamValue::Struct(values)) => {
            for f in fields {
                match values.get_mut(&f.key) {
                    Some(v) => admit_value(&f.kind, v),
                    None => drop(values.insert(f.key.clone(), f.kind.default_value())),
                }
            }
        }
        (ParamKind::List { item, .. }, ParamValue::List(items)) => {
            items.iter_mut().for_each(|v| admit_value(item, v));
        }
        _ => {}
    }
}

pub fn option_index(options: &[EnumOption], key: &OptionKey) -> Option<usize> {
    options.iter().position(|o| o.key == *key)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamKind {
    Float {
        default: f32,
        min: f32,
        max: f32,
        unit: ParamUnit,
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
        default: OptionKey,
        options: Vec<EnumOption>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        icons: Vec<String>,
    },
    Range {
        default: RangeVal,
        #[serde(default)]
        picker: bool,
        #[serde(default = "diffuse_white")]
        max: f32,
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
    HueZones {
        #[serde(default)]
        default: HueZones,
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
        #[serde(default)]
        interpolation: RampInterpolation,
    },
    Matrix3 {
        #[serde(default)]
        default: Mat3,
    },
    Point {
        default: Pt,
        unit: ParamUnit,
    },
    Rect {
        default: Rect,
        unit: ParamUnit,
    },
    Strokes,
    Lut3d,
    Blob,
    Text {
        #[serde(default)]
        default: String,
    },
    Struct {
        fields: Vec<ParamSpec>,
    },
    List {
        item: Box<ParamKind>,
        #[serde(default)]
        default_len: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max_len: Option<usize>,
    },
}

#[derive(Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamValue {
    Float(f32),
    Int(i32),
    Bool(bool),
    Enum(OptionKey),
    UnresolvedEnumIndex(u32),
    Range(RangeVal),
    Color([f32; 3]),
    Wheel(WheelVal),
    HueZones(HueZones),
    Curve(Curve),
    Gradient(ColorRamp),
    Matrix3(Mat3),
    Point(Pt),
    Rect(Rect),
    Strokes(Vec<Shared<Stroke>>),
    Blob(Option<BlobRef>),
    Lut3d(Option<Lut3d>),
    Text(String),
    Struct(BTreeMap<String, ParamValue>),
    List(Vec<ParamValue>),
}

impl Clone for ParamValue {
    fn clone(&self) -> Self {
        use ParamValue as V;
        pay(Cost::ParamValueCopied);
        match self {
            V::Float(x) => V::Float(*x),
            V::Int(x) => V::Int(*x),
            V::Bool(x) => V::Bool(*x),
            V::Enum(x) => V::Enum(x.clone()),
            V::UnresolvedEnumIndex(x) => V::UnresolvedEnumIndex(*x),
            V::Range(x) => V::Range(*x),
            V::Color(x) => V::Color(*x),
            V::Wheel(x) => V::Wheel(*x),
            V::HueZones(x) => V::HueZones(*x),
            V::Curve(x) => V::Curve(x.clone()),
            V::Gradient(x) => V::Gradient(x.clone()),
            V::Matrix3(x) => V::Matrix3(*x),
            V::Point(x) => V::Point(*x),
            V::Rect(x) => V::Rect(*x),
            V::Strokes(x) => V::Strokes(x.clone()),
            V::Blob(x) => V::Blob(x.clone()),
            V::Lut3d(x) => V::Lut3d(x.clone()),
            V::Text(x) => V::Text(x.clone()),
            V::Struct(x) => V::Struct(x.clone()),
            V::List(x) => V::List(x.clone()),
        }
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
            K::Enum { default, .. } => V::Enum(default.clone()),
            K::Range { default, .. } => V::Range(*default),
            K::Color { default, .. } => V::Color(*default),
            K::Wheel { default } => V::Wheel(*default),
            K::HueZones { default } => V::HueZones(*default),
            K::Curve { default, .. } => V::Curve(default.clone()),
            K::Gradient { default, .. } => V::Gradient(default.clone()),
            K::Matrix3 { default } => V::Matrix3(*default),
            K::Point { default, .. } => V::Point(*default),
            K::Rect { default, .. } => V::Rect(*default),
            K::Strokes => V::Strokes(Vec::new()),
            K::Lut3d => V::Lut3d(None),
            K::Blob => V::Blob(None),
            K::Text { default } => V::Text(default.clone()),
            K::Struct { fields } => V::Struct(
                fields
                    .iter()
                    .map(|f| (f.key.clone(), f.kind.default_value()))
                    .collect(),
            ),
            K::List {
                item, default_len, ..
            } => V::List(vec![item.default_value(); *default_len]),
        }
    }

    pub fn accepts(&self, v: &ParamValue) -> bool {
        use ParamKind as K;
        use ParamValue as V;
        match (self, v) {
            (K::Float { .. }, V::Float(_))
            | (K::Int { .. }, V::Int(_))
            | (K::Bool { .. }, V::Bool(_))
            | (K::Range { .. }, V::Range(_))
            | (K::Color { .. }, V::Color(_))
            | (K::Wheel { .. }, V::Wheel(_))
            | (K::HueZones { .. }, V::HueZones(_))
            | (K::Curve { .. }, V::Curve(_))
            | (K::Gradient { .. }, V::Gradient(_))
            | (K::Matrix3 { .. }, V::Matrix3(_))
            | (K::Point { .. }, V::Point(_))
            | (K::Rect { .. }, V::Rect(_))
            | (K::Strokes, V::Strokes(_))
            | (K::Blob, V::Blob(_))
            | (K::Lut3d, V::Lut3d(_))
            | (K::Text { .. }, V::Text(_)) => true,
            (K::Enum { options, .. }, V::Enum(key)) => option_index(options, key).is_some(),
            (K::Struct { fields }, V::Struct(m)) => fields
                .iter()
                .all(|f| m.get(&f.key).is_some_and(|v| f.kind.accepts(v))),
            (K::List { item, max_len, .. }, V::List(items)) => {
                max_len.is_none_or(|max| items.len() <= max)
                    && items.iter().all(|v| item.accepts(v))
            }
            _ => false,
        }
    }
}

pub enum StrokeEdit<'a> {
    Begin(Stroke),
    AddPoint(StrokePoint),
    ReplaceAfter {
        keep: usize,
        with: &'a [Shared<Stroke>],
    },
}

fn point_is_finite(p: &StrokePoint) -> bool {
    p.at.x.is_finite() && p.at.y.is_finite() && p.pressure.is_finite()
}

fn stroke_is_finite(s: &Stroke) -> bool {
    pay(Cost::StrokeChecked);
    s.radius.is_finite()
        && s.hardness.is_finite()
        && s.flow.is_finite()
        && s.points.iter().all(point_is_finite)
}

fn stroke_mut(stroke: &mut Shared<Stroke>) -> &mut Stroke {
    stroke.make_mut(Cost::StrokeCopiedOnWrite)
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Params(SharedValues);

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(transparent)]
struct SharedValues(Shared<BTreeMap<String, ParamValue>>);

impl std::ops::Deref for SharedValues {
    type Target = BTreeMap<String, ParamValue>;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl std::ops::DerefMut for SharedValues {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.make_mut(Cost::ParamsCopiedOnWrite)
    }
}

impl FromIterator<(String, ParamValue)> for SharedValues {
    fn from_iter<I: IntoIterator<Item = (String, ParamValue)>>(iter: I) -> Self {
        Self(Shared::new(iter.into_iter().collect()))
    }
}

impl Params {
    fn defaults(specs: &[ParamSpec]) -> Self {
        Self(
            specs
                .iter()
                .map(|s| (s.key.clone(), s.kind.default_value()))
                .collect(),
        )
    }
    pub(crate) fn insert(&mut self, key: &str, v: ParamValue) {
        self.0.insert(key.to_string(), v);
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn set(&mut self, key: &str, v: impl Into<ParamValue>) {
        self.insert(key, v.into());
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn with(mut self, key: &str, v: impl Into<ParamValue>) -> Self {
        self.set(key, v);
        self
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn value_mut(&mut self, key: &str) -> Option<&mut ParamValue> {
        self.0.get_mut(key)
    }
    #[cfg(any(test, feature = "test-util"))]
    pub fn remove(&mut self, path: &ParamPath) -> Option<ParamValue> {
        assert!(
            path.segments().len() == 1,
            "{path}: only a top-level param is removed"
        );
        self.0.remove(path.top_key())
    }
    pub fn iter(&self) -> impl Iterator<Item = (&str, &ParamValue)> {
        self.0.iter().map(|(k, v)| (k.as_str(), v))
    }
    pub fn values(&self) -> impl Iterator<Item = &ParamValue> {
        self.0.values()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamSchema {
    specs: Vec<ParamSpec>,
    defaults: Params,
}

impl ParamSchema {
    pub(crate) fn are_admitted(&self, params: &Params) -> bool {
        (self.specs.iter())
            .all(|spec| (params.0.get(&spec.key)).is_some_and(|v| is_as_admitted(&spec.kind, v)))
    }

    pub(crate) fn admit(&self, params: &mut Params) {
        for spec in &self.specs {
            match params.0.get(&spec.key) {
                Some(v) if is_as_admitted(&spec.kind, v) => {}
                Some(_) => {
                    if let Some(v) = params.0.get_mut(&spec.key) {
                        admit_value(&spec.kind, v);
                    }
                }
                None => params.insert(&spec.key, spec.kind.default_value()),
            }
        }
    }

    pub fn new(specs: Vec<ParamSpec>) -> Self {
        let defaults = Params::defaults(&specs);
        Self { specs, defaults }
    }

    pub fn defaults(&self) -> &Params {
        &self.defaults
    }

    #[cfg(feature = "test-util")]
    pub fn into_specs(self) -> Vec<ParamSpec> {
        self.specs
    }

    pub fn write_computed_value(
        &self,
        params: &mut Params,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        self.check(path, &value)?;
        Self::replace_at(params, path, value)
    }

    pub fn edit_strokes(
        &self,
        params: &mut Params,
        key: &str,
        edit: StrokeEdit,
    ) -> Result<(), ParamError> {
        let path = ParamPath::key(key);
        match self.kind_at(&path) {
            Some(ParamKind::Strokes) => {}
            Some(_) => return Err(ParamError::WrongKind { path: key.into() }),
            None => return Err(ParamError::UnknownPath(key.into())),
        }
        let added_are_finite = match &edit {
            StrokeEdit::Begin(stroke) => stroke_is_finite(stroke),
            StrokeEdit::AddPoint(point) => point_is_finite(point),
            StrokeEdit::ReplaceAfter { .. } => true,
        };
        if !added_are_finite {
            return Err(ParamError::NotFinite { path: key.into() });
        }
        let Some(ParamValue::Strokes(strokes)) = params.0.get_mut(key) else {
            return Err(ParamError::WrongKind { path: key.into() });
        };
        match edit {
            StrokeEdit::Begin(stroke) => strokes.push(Shared::new(stroke)),
            StrokeEdit::AddPoint(point) => {
                if let Some(last) = strokes.last_mut() {
                    stroke_mut(last).points.push(point);
                }
            }
            StrokeEdit::ReplaceAfter { keep, with } => {
                strokes.truncate(keep);
                strokes.extend_from_slice(with);
            }
        }
        Ok(())
    }

    pub fn migrated_params_from(
        &self,
        values: impl IntoIterator<Item = (String, ParamValue)>,
    ) -> Result<Params, ParamError> {
        let mut out = Params(values.into_iter().collect());
        self.admit(&mut out);
        for (key, value) in out.iter() {
            self.check(&ParamPath::key(key), value)?;
        }
        Ok(out)
    }

    pub fn kind_at(&self, path: &ParamPath) -> Option<&ParamKind> {
        kind_at(&self.specs, path)
    }

    pub(crate) fn check_changed(&self, before: &Params, after: &Params) -> Result<(), ParamError> {
        if Shared::same(&before.0.0, &after.0.0) {
            return Ok(());
        }
        let dropped = (self.specs.iter())
            .find(|s| before.0.contains_key(&s.key) && !after.0.contains_key(&s.key));
        if let Some(spec) = dropped {
            return Err(ParamError::MissingField {
                path: spec.key.clone(),
            });
        }
        after.iter().try_for_each(|(key, value)| {
            let Some(held) = before.0.get(key) else {
                return self.check(&ParamPath::key(key), value);
            };
            if is_untouched(held, value) {
                return Ok(());
            }
            match self.specs.iter().find(|s| s.key == key) {
                Some(spec) => check_changed_value(&spec.kind, held, value, key),
                None if held == value => Ok(()),
                None => Err(ParamError::UnknownPath(key.to_string())),
            }
        })
    }

    pub(crate) fn check(&self, path: &ParamPath, value: &ParamValue) -> Result<(), ParamError> {
        let kind =
            kind_at(&self.specs, path).ok_or_else(|| ParamError::UnknownPath(path.to_string()))?;
        check_value(kind, value, &path.to_string())
    }

    fn replace_at(
        params: &mut Params,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        let slot =
            (params.at_mut(path)).ok_or_else(|| ParamError::UnknownPath(path.to_string()))?;
        *slot = value;
        Ok(())
    }

    pub fn apply_writes(
        &self,
        params: &mut Params,
        writes: &ParamWrites,
    ) -> Result<(), ParamError> {
        if writes.is_empty() {
            return Ok(());
        }
        let mut next = params.clone();
        self.apply_writes_to_scratch(&mut next, writes)?;
        *params = next;
        Ok(())
    }

    pub(crate) fn apply_writes_to_scratch(
        &self,
        scratch: &mut Params,
        writes: &ParamWrites,
    ) -> Result<(), ParamError> {
        writes.refuse_overlaps()?;
        for (path, value) in writes.iter() {
            self.write_computed_value(scratch, path, value.clone())?;
        }
        Ok(())
    }

    pub fn all_default(&self, params: &Params) -> bool {
        self.specs.iter().all(|spec| {
            let default = &self.defaults.0[&spec.key];
            params
                .0
                .get(&spec.key)
                .is_some_and(|v| v.matches_default(default))
        })
    }

    pub fn list_item_default(&self, list: &ParamPath) -> Option<std::borrow::Cow<'_, ParamValue>> {
        let ParamValue::List(stored) = self.defaults.at(list)? else {
            return None;
        };
        match stored.first() {
            Some(item) => Some(std::borrow::Cow::Borrowed(item)),
            None => match kind_at(&self.specs, list)? {
                ParamKind::List { item, .. } => Some(std::borrow::Cow::Owned(item.default_value())),
                _ => None,
            },
        }
    }

    pub fn is_default_at(&self, params: &Params, path: &ParamPath) -> bool {
        let Some(value) = params.at(path) else {
            return true;
        };
        match self.defaults.at(path) {
            Some(default) => value.matches_default(default),
            None => {
                kind_at(&self.specs, path).is_none_or(|k| value.matches_default(&k.default_value()))
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobBinding {
    Data,
    Lut3d,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ParamWrites(Vec<(ParamPath, ParamValue)>);

impl ParamWrites {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with(mut self, path: ParamPath, value: impl Into<ParamValue>) -> Self {
        self.push(path, value);
        self
    }

    pub fn push(&mut self, path: ParamPath, value: impl Into<ParamValue>) {
        self.0.push((path, value.into()));
    }

    pub fn iter(&self) -> impl Iterator<Item = (&ParamPath, &ParamValue)> {
        self.0.iter().map(|(p, v)| (p, v))
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    fn refuse_overlaps(&self) -> Result<(), ParamError> {
        for (i, (a, _)) in self.0.iter().enumerate() {
            if let Some((b, _)) = self.0[i + 1..]
                .iter()
                .find(|(b, _)| a.is_under(b) || b.is_under(a))
            {
                return Err(ParamError::OverlappingWrites {
                    first: a.to_string(),
                    second: b.to_string(),
                });
            }
        }
        Ok(())
    }
}

impl FromIterator<(ParamPath, ParamValue)> for ParamWrites {
    fn from_iter<I: IntoIterator<Item = (ParamPath, ParamValue)>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

impl IntoIterator for ParamWrites {
    type Item = (ParamPath, ParamValue);
    type IntoIter = std::vec::IntoIter<(ParamPath, ParamValue)>;

    fn into_iter(self) -> Self::IntoIter {
        self.0.into_iter()
    }
}

impl From<Vec<ParamSpec>> for ParamSchema {
    fn from(specs: Vec<ParamSpec>) -> Self {
        Self::new(specs)
    }
}

impl std::ops::Deref for ParamSchema {
    type Target = [ParamSpec];

    fn deref(&self) -> &[ParamSpec] {
        &self.specs
    }
}

impl<'a> IntoIterator for &'a ParamSchema {
    type Item = &'a ParamSpec;
    type IntoIter = std::slice::Iter<'a, ParamSpec>;

    fn into_iter(self) -> Self::IntoIter {
        self.specs.iter()
    }
}

impl ParamValue {
    pub fn for_each_blob<'a>(&'a self, f: &mut impl FnMut(&'a BlobRef, BlobBinding)) {
        match self {
            ParamValue::Blob(Some(r)) => f(r, BlobBinding::Data),
            ParamValue::Lut3d(Some(lut)) => f(&lut.samples, BlobBinding::Lut3d),
            ParamValue::Struct(fields) => fields.values().for_each(|v| v.for_each_blob(f)),
            ParamValue::List(items) => items.iter().for_each(|v| v.for_each_blob(f)),
            _ => {}
        }
    }

    pub fn for_each_blob_ref<'a>(&'a self, f: &mut impl FnMut(&'a BlobRef)) {
        self.for_each_blob(&mut |r, _| f(r));
    }

    pub fn matches_default(&self, default: &ParamValue) -> bool {
        match (self, default) {
            (ParamValue::Struct(fields), ParamValue::Struct(defaults)) => defaults
                .iter()
                .all(|(k, d)| fields.get(k).is_some_and(|v| v.matches_default(d))),
            _ => self == default,
        }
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
param_conv!(OptionKey, Enum => Enum);
param_conv!(RangeVal, Range => Range);
param_conv!([f32; 3], Color => Color);
param_conv!(WheelVal, Wheel => Wheel);
param_conv!(HueZones, HueZones => HueZones);
param_conv!(Curve, Curve => Curve);
param_conv!(ColorRamp, Gradient => Gradient);
param_conv!(Mat3, Matrix3 => Matrix3);
param_conv!(Pt, Point => Point);
param_conv!(Rect, Rect => Rect);
param_conv!(Vec<Shared<Stroke>>, Strokes => Strokes);

impl From<Vec<Stroke>> for ParamValue {
    fn from(strokes: Vec<Stroke>) -> Self {
        ParamValue::Strokes(strokes.into_iter().map(Shared::new).collect())
    }
}
param_conv!(Option<BlobRef>, Blob => Blob);
param_conv!(Option<Lut3d>, Lut3d => Lut3d);
param_conv!(Vec<ParamValue>, List => List);
param_conv!(BTreeMap<String, ParamValue>, Struct => Struct);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PathSeg {
    Key(String),
    Index(usize),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Deserialize)]
#[serde(try_from = "String")]
pub struct ParamPath(Vec<PathSeg>);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PathError {
    #[error("a param path may not be empty")]
    Empty,
    #[error("`{0}` has an empty segment")]
    EmptySegment(String),
}

impl ParamPath {
    pub fn key(key: &str) -> Self {
        assert!(!key.is_empty(), "a param key is never empty");
        Self(vec![PathSeg::Key(key.to_string())])
    }

    pub fn parse(dotted: &str) -> Result<Self, PathError> {
        if dotted.is_empty() {
            return Err(PathError::Empty);
        }
        dotted
            .split('.')
            .enumerate()
            .map(|(i, s)| match s.parse::<usize>() {
                _ if s.is_empty() => Err(PathError::EmptySegment(dotted.to_string())),
                Ok(n) if i > 0 => Ok(PathSeg::Index(n)),
                _ => Ok(PathSeg::Key(s.to_string())),
            })
            .collect::<Result<_, _>>()
            .map(Self)
    }

    pub fn field(mut self, key: &str) -> Self {
        assert!(!key.is_empty(), "a field key is never empty");
        self.0.push(PathSeg::Key(key.to_string()));
        self
    }

    pub fn index(mut self, i: usize) -> Self {
        self.0.push(PathSeg::Index(i));
        self
    }

    pub fn segments(&self) -> &[PathSeg] {
        &self.0
    }

    pub fn top_key(&self) -> &str {
        match self.0.first() {
            Some(PathSeg::Key(k)) => k,
            _ => unreachable!("a param path starts at a top-level key"),
        }
    }

    pub fn is_top_level(&self) -> bool {
        self.0.len() == 1
    }

    pub fn names_a_field(&self) -> bool {
        self.0.iter().all(|s| matches!(s, PathSeg::Key(_)))
    }

    pub fn is_under(&self, prefix: &ParamPath) -> bool {
        self.0.starts_with(&prefix.0)
    }
}

pub const fn is_well_formed_path(dotted: &str) -> bool {
    let bytes = dotted.as_bytes();
    if bytes.is_empty() || bytes[0] == b'.' || bytes[bytes.len() - 1] == b'.' {
        return false;
    }
    let mut i = 1;
    while i < bytes.len() {
        if bytes[i] == b'.' && bytes[i - 1] == b'.' {
            return false;
        }
        i += 1;
    }
    true
}

#[macro_export]
macro_rules! param_path {
    ($dotted:literal) => {{
        const _: () = assert!(
            $crate::params::is_well_formed_path($dotted),
            concat!("`", $dotted, "` is a well-formed param path")
        );
        static PATH: std::sync::LazyLock<$crate::params::ParamPath> =
            std::sync::LazyLock::new(|| {
                $crate::params::ParamPath::parse($dotted)
                    .expect("the path was checked when it compiled")
            });
        &*PATH
    }};
}

impl TryFrom<String> for ParamPath {
    type Error = PathError;

    fn try_from(dotted: String) -> Result<Self, PathError> {
        Self::parse(&dotted)
    }
}

impl std::fmt::Display for ParamPath {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for (i, s) in self.0.iter().enumerate() {
            if i > 0 {
                f.write_str(".")?;
            }
            match s {
                PathSeg::Key(k) => f.write_str(k)?,
                PathSeg::Index(n) => write!(f, "{n}")?,
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ParamError {
    #[error("no parameter at `{0}`")]
    UnknownPath(String),
    #[error("`{path}`: value does not match the parameter's kind")]
    WrongKind { path: String },
    #[error("`{path}`: value is missing a field the parameter's kind declares")]
    MissingField { path: String },
    #[error("`{path}`: {value} is outside {min}..={max}")]
    OutOfRange {
        path: String,
        value: f32,
        min: f32,
        max: f32,
    },
    #[error("`{path}`: value is not finite")]
    NotFinite { path: String },
    #[error("`{path}`: {len} items is more than the {max_len} the list holds")]
    TooLong {
        path: String,
        len: usize,
        max_len: usize,
    },
    #[error("`{first}` and `{second}` are written together, but one holds the other")]
    OverlappingWrites { first: String, second: String },
    #[error("`{path}`: the tool's on_change failed: {reason}")]
    HookFailed { path: String, reason: String },
    #[error("`{path}`: the tool's on_change wrote a bad value: {write}")]
    OnChangeWrote {
        path: String,
        write: Box<ParamError>,
    },
}

pub(crate) fn kind_at<'a>(specs: &'a [ParamSpec], path: &ParamPath) -> Option<&'a ParamKind> {
    let mut kind = &specs.iter().find(|s| s.key == path.top_key())?.kind;
    for seg in &path.0[1..] {
        kind = match (kind, seg) {
            (ParamKind::Struct { fields }, PathSeg::Key(k)) => {
                &fields.iter().find(|f| &f.key == k)?.kind
            }
            (ParamKind::List { item, .. }, PathSeg::Index(_)) => item,
            _ => return None,
        };
    }
    Some(kind)
}

fn floats_are_finite(v: &ParamValue) -> bool {
    use ParamValue as V;
    match v {
        V::Range(r) => r.lo.is_finite() && r.hi.is_finite() && r.feather.is_finite(),
        V::Color(c) => c.iter().all(|x| x.is_finite()),
        V::Wheel(w) => w.hue.is_finite() && w.sat.is_finite() && w.lum.is_finite(),
        V::HueZones(z) => z.angle.is_finite(),
        V::Curve(c) => c.points.iter().all(|p| p.x.is_finite() && p.y.is_finite()),
        V::Gradient(g) => g
            .stops
            .iter()
            .all(|s| s.pos.is_finite() && s.color.iter().all(|x| x.is_finite())),
        V::Matrix3(m) => m.0.iter().flatten().all(|x| x.is_finite()),
        V::Point(p) => p.x.is_finite() && p.y.is_finite(),
        V::Rect(r) => {
            r.min.x.is_finite() && r.min.y.is_finite() && r.max.x.is_finite() && r.max.y.is_finite()
        }
        V::Strokes(strokes) => strokes.iter().all(|s| stroke_is_finite(s)),
        V::Lut3d(lut) => (lut.as_ref()).is_none_or(|l| l.domain.is_finite_and_ascending()),
        V::Float(_)
        | V::Int(_)
        | V::UnresolvedEnumIndex(_)
        | V::Bool(_)
        | V::Enum(_)
        | V::Blob(_)
        | V::Text(_)
        | V::Struct(_)
        | V::List(_) => true,
    }
}

fn check_changed_value(
    kind: &ParamKind,
    held: &ParamValue,
    changed: &ParamValue,
    path: &str,
) -> Result<(), ParamError> {
    use ParamKind as K;
    use ParamValue as V;
    if is_untouched(held, changed) {
        return Ok(());
    }
    match (kind, held, changed) {
        (K::Struct { fields }, V::Struct(held), V::Struct(changed)) => {
            fields.iter().try_for_each(|f| {
                let field_path = format!("{path}.{}", f.key);
                match (held.get(&f.key), changed.get(&f.key)) {
                    (Some(h), Some(c)) => check_changed_value(&f.kind, h, c, &field_path),
                    (None, Some(c)) => check_value(&f.kind, c, &field_path),
                    (None, None) => Ok(()),
                    (Some(_), None) => Err(ParamError::MissingField { path: field_path }),
                }
            })
        }
        (K::List { item, max_len, .. }, V::List(held), V::List(changed)) => {
            if changed.len() > held.len() {
                check_list_len(*max_len, changed, path)?;
            }
            changed.iter().enumerate().try_for_each(|(i, c)| {
                let item_path = format!("{path}.{i}");
                match held.get(i) {
                    Some(h) => check_changed_value(item, h, c, &item_path),
                    None => check_value(item, c, &item_path),
                }
            })
        }
        (K::Strokes, V::Strokes(held), V::Strokes(changed)) => {
            let is_new_or_changed = |(i, stroke): &(usize, &Shared<Stroke>)| {
                held.get(*i).is_none_or(|h| !Shared::same(h, stroke))
            };
            match changed
                .iter()
                .enumerate()
                .filter(is_new_or_changed)
                .all(|(_, stroke)| stroke_is_finite(stroke))
            {
                true => Ok(()),
                false => Err(ParamError::NotFinite { path: path.into() }),
            }
        }
        _ if held == changed => Ok(()),
        _ => check_value(kind, changed, path),
    }
}

fn is_untouched(held: &ParamValue, changed: &ParamValue) -> bool {
    use ParamValue as V;
    match (held, changed) {
        (V::Strokes(held), V::Strokes(changed)) => {
            held.len() == changed.len() && held.iter().zip(changed).all(|(h, c)| Shared::same(h, c))
        }
        (V::Struct(held), V::Struct(changed)) => {
            held.len() == changed.len()
                && held
                    .iter()
                    .zip(changed)
                    .all(|((hk, hv), (ck, cv))| hk == ck && is_untouched(hv, cv))
        }
        (V::List(held), V::List(changed)) => {
            held.len() == changed.len() && held.iter().zip(changed).all(|(h, c)| is_untouched(h, c))
        }
        _ => held == changed,
    }
}

fn check_list_len(
    max_len: Option<usize>,
    items: &[ParamValue],
    path: &str,
) -> Result<(), ParamError> {
    match max_len {
        Some(max_len) if items.len() > max_len => Err(ParamError::TooLong {
            path: path.into(),
            len: items.len(),
            max_len,
        }),
        _ => Ok(()),
    }
}

pub(crate) fn check_value(kind: &ParamKind, v: &ParamValue, path: &str) -> Result<(), ParamError> {
    use ParamKind as K;
    use ParamValue as V;
    match (kind, v) {
        (K::Struct { fields }, V::Struct(m)) => {
            return fields.iter().try_for_each(|f| {
                let v = m.get(&f.key).ok_or_else(|| ParamError::MissingField {
                    path: format!("{path}.{}", f.key),
                })?;
                check_value(&f.kind, v, &format!("{path}.{}", f.key))
            });
        }
        (K::List { item, max_len, .. }, V::List(items)) => {
            check_list_len(*max_len, items, path)?;
            return items
                .iter()
                .enumerate()
                .try_for_each(|(i, iv)| check_value(item, iv, &format!("{path}.{i}")));
        }
        _ => {}
    }
    if !kind.accepts(v) {
        return Err(ParamError::WrongKind { path: path.into() });
    }
    if !floats_are_finite(v) {
        return Err(ParamError::NotFinite { path: path.into() });
    }
    let range = |x: f32, min: f32, max: f32| {
        if !x.is_finite() {
            Err(ParamError::NotFinite { path: path.into() })
        } else if x < min || x > max {
            Err(ParamError::OutOfRange {
                path: path.into(),
                value: x,
                min,
                max,
            })
        } else {
            Ok(())
        }
    };
    match (kind, v) {
        (K::Float { min, max, .. }, V::Float(x)) => range(*x, *min, *max),
        (K::Int { min, max, .. }, V::Int(x)) => {
            if *x < *min || *x > *max {
                Err(ParamError::OutOfRange {
                    path: path.into(),
                    value: *x as f32,
                    min: *min as f32,
                    max: *max as f32,
                })
            } else {
                Ok(())
            }
        }
        _ => Ok(()),
    }
}

impl Params {
    pub fn at(&self, path: &ParamPath) -> Option<&ParamValue> {
        let mut cur = self.0.get(path.top_key())?;
        for seg in &path.0[1..] {
            cur = match (cur, seg) {
                (ParamValue::Struct(m), PathSeg::Key(k)) => m.get(k)?,
                (ParamValue::List(items), PathSeg::Index(i)) => items.get(*i)?,
                _ => return None,
            };
        }
        Some(cur)
    }

    pub fn at_as<T: FromParam>(&self, path: &ParamPath) -> Option<T> {
        self.at(path).and_then(T::from_param)
    }

    pub(crate) fn at_mut(&mut self, path: &ParamPath) -> Option<&mut ParamValue> {
        let mut cur = self.0.get_mut(path.top_key())?;
        for seg in &path.0[1..] {
            cur = match (cur, seg) {
                (ParamValue::Struct(m), PathSeg::Key(k)) => m.get_mut(k)?,
                (ParamValue::List(items), PathSeg::Index(i)) => items.get_mut(*i)?,
                _ => return None,
            };
        }
        Some(cur)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_names_every_blob_it_holds_however_deep() {
        let blob = |name: &str| BlobRef(name.into());
        let lut = ParamValue::Lut3d(Some(Lut3d {
            samples: blob("lut"),
            domain: Default::default(),
            input: crate::lut::LutSpace::Srgb,
            output: crate::lut::LutSpace::Srgb,
        }));
        let nested = ParamValue::Struct(BTreeMap::from([
            ("a".into(), ParamValue::Blob(Some(blob("data")))),
            ("b".into(), ParamValue::List(vec![lut])),
            ("c".into(), ParamValue::Blob(None)),
        ]));
        let mut found = Vec::new();
        nested.for_each_blob(&mut |r, binding| found.push((r.clone(), binding)));
        assert_eq!(
            found,
            [
                (blob("data"), BlobBinding::Data),
                (blob("lut"), BlobBinding::Lut3d)
            ]
        );
    }

    fn stroke_schema() -> ParamSchema {
        let spec = |key: &str, kind| ParamSpec {
            key: key.into(),
            label: key.into(),
            kind,
            hidden: false,
            gesture: true,
        };
        ParamSchema::new(vec![
            spec("strokes", ParamKind::Strokes),
            spec("size", ParamKind::Bool { default: false }),
        ])
    }

    fn stroke(x: f32) -> Stroke {
        Stroke {
            points: vec![StrokePoint {
                at: Pt::new(x, 0.0),
                pressure: 1.0,
            }],
            radius: 1.0,
            hardness: 1.0,
            flow: 1.0,
            erase: false,
        }
    }

    #[test]
    fn hue_zones_turn_together_and_never_overlap() {
        for shape in HueZonesShape::ALL {
            let zones: Vec<HueZone> = HueZones {
                shape,
                angle: 300.0,
            }
            .zones()
            .collect();
            assert!((1..=HueZonesShape::MOST_ZONES).contains(&zones.len()));
            assert_eq!(zones[0].center_degrees, 300.0, "{shape:?}");
            assert_eq!(HueZonesShape::from_key(shape.key()), Some(shape));
            if let [a, b] = zones[..] {
                let apart = (b.center_degrees - a.center_degrees).rem_euclid(360.0);
                let apart = apart.min(360.0 - apart);
                assert!(
                    apart > (a.width_degrees + b.width_degrees) * 0.5,
                    "{shape:?}"
                );
            }
        }
    }

    #[test]
    fn a_list_item_default_comes_from_the_stored_defaults_even_for_an_empty_default_list() {
        let band = ParamKind::Struct {
            fields: vec![ParamSpec {
                key: "hue".into(),
                label: "Hue".into(),
                kind: ParamKind::Float {
                    default: 3.0,
                    min: 0.0,
                    max: 10.0,
                    unit: ParamUnit::Plain,
                },
                hidden: false,
                gesture: true,
            }],
        };
        let list = |key: &str, default_len| ParamSpec {
            key: key.into(),
            label: key.into(),
            kind: ParamKind::List {
                item: Box::new(band.clone()),
                default_len,
                max_len: None,
            },
            hidden: false,
            gesture: true,
        };
        let schema = ParamSchema::new(vec![list("bands", 2), list("none", 0)]);
        let hue = |v: Option<std::borrow::Cow<'_, ParamValue>>| match v.as_deref() {
            Some(ParamValue::Struct(m)) => m.get("hue").cloned(),
            _ => None,
        };
        let stored = schema.list_item_default(&ParamPath::key("bands"));
        assert!(
            matches!(stored, Some(std::borrow::Cow::Borrowed(_))),
            "a stored default item is borrowed"
        );
        assert_eq!(hue(stored), Some(ParamValue::Float(3.0)));
        assert_eq!(
            hue(schema.list_item_default(&ParamPath::key("none"))),
            Some(ParamValue::Float(3.0))
        );
        assert!(
            schema
                .list_item_default(&ParamPath::key("missing"))
                .is_none()
        );
    }

    #[test]
    fn a_list_longer_than_its_max_len_is_refused_only_when_it_grows() {
        const MAX_LEN: usize = 2;
        let schema = ParamSchema::new(vec![ParamSpec {
            key: "picks".into(),
            label: "Picks".into(),
            kind: ParamKind::List {
                item: Box::new(ParamKind::Float {
                    default: 0.0,
                    min: 0.0,
                    max: 1.0,
                    unit: ParamUnit::Plain,
                }),
                default_len: 0,
                max_len: Some(MAX_LEN),
            },
            hidden: false,
            gesture: true,
        }]);
        let picks = |n: usize| {
            let mut p = Params::default();
            p.set("picks", ParamValue::List(vec![ParamValue::Float(0.5); n]));
            p
        };
        let too_long = |r: Result<(), ParamError>| {
            matches!(
                r,
                Err(ParamError::TooLong {
                    len: 3,
                    max_len: MAX_LEN,
                    ..
                })
            )
        };
        assert!(too_long(schema.check(
            &ParamPath::key("picks"),
            &ParamValue::List(vec![ParamValue::Float(0.5); 3])
        )));
        assert_eq!(
            schema.check_changed(&picks(MAX_LEN), &picks(MAX_LEN - 1)),
            Ok(())
        );
        assert!(
            too_long(schema.check_changed(&picks(MAX_LEN), &picks(MAX_LEN + 1))),
            "growing past max_len is a change"
        );
        let mut held_too_long = picks(MAX_LEN + 1);
        let same_length = held_too_long.clone();
        held_too_long.set(
            "picks",
            ParamValue::List(vec![ParamValue::Float(0.25); MAX_LEN + 1]),
        );
        assert_eq!(
            schema.check_changed(&same_length, &held_too_long),
            Ok(()),
            "a held length stays as loaded"
        );
        let held_five = picks(MAX_LEN + 3);
        assert_eq!(
            schema.check_changed(&held_five, &picks(MAX_LEN + 2)),
            Ok(()),
            "a list held over its limit can lose an item"
        );
        assert!(
            matches!(
                schema.check_changed(&picks(MAX_LEN + 2), &held_five),
                Err(ParamError::TooLong { .. })
            ),
            "a list over its limit cannot grow"
        );
    }

    #[test]
    fn stroke_edits_append_in_place_and_refuse_what_the_schema_does_not_hold() {
        let schema = stroke_schema();
        let mut p = schema.defaults().clone();
        schema
            .edit_strokes(&mut p, "strokes", StrokeEdit::Begin(stroke(1.0)))
            .unwrap();
        let point = StrokePoint {
            at: Pt::new(2.0, 0.0),
            pressure: 0.5,
        };
        schema
            .edit_strokes(&mut p, "strokes", StrokeEdit::AddPoint(point))
            .unwrap();
        let strokes = |p: &Params| match p.at(&ParamPath::key("strokes")) {
            Some(ParamValue::Strokes(strokes)) => strokes.clone(),
            _ => Vec::new(),
        };
        assert_eq!(
            strokes(&p)[0].points.len(),
            2,
            "the point joins the last stroke"
        );
        let nan = StrokePoint {
            at: Pt::new(f32::NAN, 0.0),
            pressure: 1.0,
        };
        let before = p.clone();
        assert!(matches!(
            schema.edit_strokes(&mut p, "strokes", StrokeEdit::AddPoint(nan)),
            Err(ParamError::NotFinite { .. })
        ));
        assert!(matches!(
            schema.edit_strokes(&mut p, "size", StrokeEdit::Begin(stroke(0.0))),
            Err(ParamError::WrongKind { .. })
        ));
        assert_eq!(p, before, "a refused stroke edit changes nothing");
        let kept = [Shared::new(stroke(3.0))];
        schema
            .edit_strokes(
                &mut p,
                "strokes",
                StrokeEdit::ReplaceAfter {
                    keep: 0,
                    with: &kept,
                },
            )
            .unwrap();
        assert_eq!(strokes(&p), kept);
    }

    fn curve(points: &[(f32, f32)]) -> Curve {
        Curve {
            points: points.iter().map(|&(x, y)| Pt::new(x, y)).collect(),
        }
    }

    #[test]
    fn periodic_curve_has_a_smooth_nonzero_tangent_at_the_seam() {
        let c = curve(&[(0.0, 0.5), (0.25, 0.7), (0.75, 0.3), (1.0, 0.5)]);
        let e = 1e-4;
        let left = (c.eval(1.0, true) - c.eval(1.0 - e, true)) / e;
        let right = (c.eval(e, true) - c.eval(0.0, true)) / e;
        assert!(
            (left - right).abs() < 5e-3,
            "tangent jumps across the seam: {left} vs {right}"
        );
        assert!(
            left > 0.5,
            "seam tangent is pinched flat by duplicate 0/1 knots: {left}"
        );
        assert!((c.eval(0.0, true) - c.eval(1.0, true)).abs() < 1e-6);
    }

    #[test]
    fn a_curve_known_to_be_straight_evaluates_to_that_line() {
        let curves = [
            (Curve::identity(), false, true),
            (Curve { points: Vec::new() }, false, true),
            (curve(&[(1.0, 0.9), (0.0, 0.1)]), false, true),
            (Curve::flat(0.5), true, true),
            (curve(&[(0.2, 0.7)]), false, true),
            (curve(&[(0.0, 0.2), (1.0, 0.8)]), true, true),
            (curve(&[(0.1, 0.0), (1.0, 1.0)]), false, false),
            (curve(&[(0.0, 0.0), (0.5, 0.6), (1.0, 1.0)]), false, false),
            (curve(&[(0.0, 0.2), (0.5, 0.8)]), true, false),
        ];
        for (curve, periodic, is_straight) in curves {
            let evaluator = curve.evaluator(periodic);
            let line = evaluator.straight();
            assert_eq!(line.is_some(), is_straight, "{curve:?}");
            let Some(StraightCurve { offset, slope }) = line else {
                continue;
            };
            for x in [0.0, 0.25, 0.6, 1.0] {
                let on_the_line = offset + slope * x;
                assert!(
                    (evaluator.eval(x) - on_the_line).abs() < 1e-6,
                    "{curve:?} at {x}: {} on the curve, {on_the_line} on the line",
                    evaluator.eval(x)
                );
            }
        }
    }

    #[test]
    fn periodic_flat_curve_with_seam_knots_stays_flat() {
        let c = Curve::flat(0.5);
        for x in [0.0, 0.001, 0.25, 0.5, 0.75, 0.999, 1.0] {
            assert_eq!(c.eval(x, true), 0.5, "x = {x}");
        }
    }
}
