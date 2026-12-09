//! Schema-driven tool parameters.
//!
//! A tool declares `ParamSpec`s; the schema drives the generated UI, the sidecar format,
//! the WGSL `Params` struct and the Luau hooks' tables (`prism-luau`). Values live in `Params`.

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

/// One parameter of a tool's schema (`[[params]]` in `tool.toml`; unknown keys are refused).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ParamSpec {
    pub key: String,
    pub label: String,
    pub kind: ParamKind,
    /// Hidden from generic UI controls; still saved, validated, migrated and available to
    /// `on_change` and shaders like any other parameter.
    #[serde(default)]
    pub hidden: bool,
    /// A float slider takes part in the app's drag-on-the-photo adjustment unless this is
    /// false (or its tool opts out with `ToolDef::gesture`). False on a struct opts out all of
    /// its fields. Ignored for other kinds.
    #[serde(default = "yes")]
    pub gesture: bool,
}

fn yes() -> bool {
    true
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
            // x = 0 and x = 1 are the same angle. Keeping both as real knots would add
            // zero-length ghost segments when wrapping, which forces the Fritsch–Carlson
            // tangents at the seam to zero and pinches the spline. Treat them as one knot
            // so the wrap joins the actual neighbours on either side.
            let (first, last) = (pts[0], pts[pts.len() - 1]);
            if first.x.abs() <= 1e-5 && (last.x - 1.0).abs() <= 1e-5 {
                pts.pop();
            }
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

/// One option of an enum param: `"As Shot"` or `{ key = "as_shot", label = "As Shot" }` in
/// `tool.toml`. The key is the option's stable id (what Luau hooks see), so the label can be
/// reworded without breaking scripts; it defaults to the label in snake_case
/// ([`EnumOption::key_of`]). Saved edits store the option's index, not its key.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "OptionManifest")]
pub struct EnumOption {
    pub key: String,
    pub label: String,
}

#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
enum OptionManifest {
    Label(String),
    Keyed {
        #[serde(default)]
        key: Option<String>,
        label: String,
    },
}

impl From<OptionManifest> for EnumOption {
    fn from(m: OptionManifest) -> Self {
        match m {
            OptionManifest::Label(label) | OptionManifest::Keyed { key: None, label } => {
                Self::new(&label)
            }
            OptionManifest::Keyed {
                key: Some(key),
                label,
            } => Self { key, label },
        }
    }
}

impl EnumOption {
    /// An option keyed by its label in snake_case.
    pub fn new(label: &str) -> Self {
        Self {
            key: Self::key_of(label),
            label: label.to_string(),
        }
    }

    /// `label` in snake_case: ASCII letters and digits lowercased, every other run of
    /// characters one `_`, none at either end (`"As Shot"` → `as_shot`, `"4:5"` → `4_5`,
    /// `"90°"` → `90`). Empty when the label has no ASCII letter or digit.
    pub fn key_of(label: &str) -> String {
        let mut key = String::with_capacity(label.len());
        for c in label.chars() {
            if c.is_ascii_alphanumeric() {
                key.push(c.to_ascii_lowercase());
            } else if !key.is_empty() && !key.ends_with('_') {
                key.push('_');
            }
        }
        while key.ends_with('_') {
            key.pop();
        }
        key
    }
}

impl From<&str> for EnumOption {
    fn from(label: &str) -> Self {
        Self::new(label)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum ParamKind {
    Float {
        default: f32,
        min: f32,
        max: f32,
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
        /// Index of the default option.
        default: usize,
        options: Vec<EnumOption>,
        /// Optional icon files of the tool package, one per option (`icons = ["a.svg", …]`).
        /// An enum with icons is shown as icons only, and can name the tool's icon
        /// ([`crate::tool::ToolDef::icon_from`]). The package loader resolves them into
        /// [`crate::tool::ToolDef::option_icons`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        icons: Vec<String>,
    },
    Range {
        default: RangeVal,
        /// Offer the eyedropper: picking a spot on the photo centres the range on its
        /// perceptual luminance.
        #[serde(default)]
        picker: bool,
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
    Strokes,
    Lut3d,
    Blob,
    /// A string, such as an id naming a model. Shaders see only whether it is non-empty
    /// (a `u32`), and the editor shows no slider for it.
    Text {
        #[serde(default)]
        default: String,
    },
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
    Strokes(Vec<Stroke>),
    Lut3d(Option<BlobRef>),
    Blob(Option<BlobRef>),
    Text(String),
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
            K::Range { default, .. } => V::Range(*default),
            K::Color { default, .. } => V::Color(*default),
            K::Wheel { default } => V::Wheel(*default),
            K::Curve { default, .. } => V::Curve(default.clone()),
            K::Gradient { default } => V::Gradient(default.clone()),
            K::Matrix3 { default } => V::Matrix3(*default),
            K::Point { default } => V::Point(*default),
            K::Rect { default } => V::Rect(*default),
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
            K::List { item, default_len } => V::List(vec![item.default_value(); *default_len]),
        }
    }

    /// Whether `v` has the right shape for this kind.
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
            | (K::Curve { .. }, V::Curve(_))
            | (K::Gradient { .. }, V::Gradient(_))
            | (K::Matrix3 { .. }, V::Matrix3(_))
            | (K::Point { .. }, V::Point(_))
            | (K::Rect { .. }, V::Rect(_))
            | (K::Strokes, V::Strokes(_))
            | (K::Lut3d, V::Lut3d(_))
            | (K::Blob, V::Blob(_))
            | (K::Text { .. }, V::Text(_)) => true,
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
        // The common top-level case does not need a parsed path (or its allocation).
        if !path.contains('.') {
            return self.0.get(path);
        }
        self.at(&ParamPath::parse(path))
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
param_conv!(Vec<Stroke>, Strokes => Strokes);
param_conv!(Option<BlobRef>, Blob | Lut3d => Blob);
param_conv!(Vec<ParamValue>, List => List);
param_conv!(BTreeMap<String, ParamValue>, Struct => Struct);

// ── addressing and validating one value ─────────────────────────────

/// One step of a [`ParamPath`]: a top-level or struct field key, or a list index.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PathSeg {
    Key(String),
    Index(usize),
}

/// Address of one value inside a tool's `Params`: a top-level key, then struct fields and
/// list indices. Written and parsed as the dotted form `Params::get_at` walks
/// (`"crop.straighten"`, `"bands.0.sat"`); a numeric segment after the first is an index.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct ParamPath(pub Vec<PathSeg>);

impl ParamPath {
    pub fn parse(dotted: &str) -> Self {
        Self(
            dotted
                .split('.')
                .enumerate()
                .map(|(i, s)| match s.parse::<usize>() {
                    Ok(n) if i > 0 => PathSeg::Index(n),
                    _ => PathSeg::Key(s.to_string()),
                })
                .collect(),
        )
    }

    /// Whether this path is exactly `dotted` (`changed.is("crop.straighten")`).
    pub fn is(&self, dotted: &str) -> bool {
        *self == Self::parse(dotted)
    }

    /// Whether this path is `dotted` or lies inside it (`"crop.rect"` is under `"crop"`).
    pub fn is_under(&self, dotted: &str) -> bool {
        let prefix = Self::parse(dotted);
        self.0.starts_with(&prefix.0)
    }
}

impl From<&str> for ParamPath {
    fn from(dotted: &str) -> Self {
        Self::parse(dotted)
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

/// Why a single-value write was refused.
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
    #[error("`{path}`: the tool's on_change left an invalid value at `{at}`")]
    Callback { path: String, at: String },
}

/// The schema kind at `path`, walking struct fields and list items.
pub(crate) fn kind_at<'a>(specs: &'a [ParamSpec], path: &ParamPath) -> Option<&'a ParamKind> {
    let [PathSeg::Key(head), rest @ ..] = path.0.as_slice() else {
        return None;
    };
    let mut kind = &specs.iter().find(|s| &s.key == head)?.kind;
    for seg in rest {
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

/// Whether every float (or matrix element) inside a leaf `ParamValue` is finite.
fn floats_are_finite(v: &ParamValue) -> bool {
    use ParamValue as V;
    match v {
        V::Range(r) => r.lo.is_finite() && r.hi.is_finite() && r.feather.is_finite(),
        V::Color(c) => c.iter().all(|x| x.is_finite()),
        V::Wheel(w) => w.hue.is_finite() && w.sat.is_finite() && w.lum.is_finite(),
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
        V::Strokes(strokes) => strokes.iter().all(|s| {
            s.radius.is_finite()
                && s.hardness.is_finite()
                && s.flow.is_finite()
                && s.points
                    .iter()
                    .all(|p| p.at.x.is_finite() && p.at.y.is_finite() && p.pressure.is_finite())
        }),
        // Structs and lists are traversed by `check_value`, which checks each field and item.
        V::Float(_)
        | V::Int(_)
        | V::Bool(_)
        | V::Enum(_)
        | V::Lut3d(_)
        | V::Blob(_)
        | V::Text(_)
        | V::Struct(_)
        | V::List(_) => true,
    }
}

/// Checks `v` against `kind`: the shape (`ParamKind::accepts`), finite floats, and the
/// declared `min..=max` of Float and Int values, recursively through structs and lists.
/// `path` names the value in errors.
pub(crate) fn check_value(kind: &ParamKind, v: &ParamValue, path: &str) -> Result<(), ParamError> {
    use ParamKind as K;
    use ParamValue as V;
    // Structs and lists are traversed here rather than through `accepts`, which is
    // all-or-nothing and would hide which field is missing or wrong.
    match (kind, v) {
        (K::Struct { fields }, V::Struct(m)) => {
            return fields.iter().try_for_each(|f| {
                let v = m.get(&f.key).ok_or_else(|| ParamError::MissingField {
                    path: format!("{path}.{}", f.key),
                })?;
                check_value(&f.kind, v, &format!("{path}.{}", f.key))
            });
        }
        (K::List { item, .. }, V::List(items)) => {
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
        // Compare integers as integers: casting to f32 would let values above 2^24 slip past
        // a bound they exceed by less than one float ulp.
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
    /// The value at `path` (struct fields and list items).
    pub(crate) fn at(&self, path: &ParamPath) -> Option<&ParamValue> {
        let [PathSeg::Key(head), rest @ ..] = path.0.as_slice() else {
            return None;
        };
        let mut cur = self.0.get(head)?;
        for seg in rest {
            cur = match (cur, seg) {
                (ParamValue::Struct(m), PathSeg::Key(k)) => m.get(k)?,
                (ParamValue::List(items), PathSeg::Index(i)) => items.get(*i)?,
                _ => return None,
            };
        }
        Some(cur)
    }

    /// Mutable [`Params::at`].
    pub(crate) fn at_mut(&mut self, path: &ParamPath) -> Option<&mut ParamValue> {
        let [PathSeg::Key(head), rest @ ..] = path.0.as_slice() else {
            return None;
        };
        let mut cur = self.0.get_mut(head)?;
        for seg in rest {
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

    fn curve(points: &[(f32, f32)]) -> Curve {
        Curve {
            points: points.iter().map(|&(x, y)| Pt::new(x, y)).collect(),
        }
    }

    /// Both seam knots describe the same angle: the spline must join through the real
    /// neighbours with one continuous, non-zero tangent instead of flattening at 0/1.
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

    /// A plain flat seam (the schema default for hue curves) stays flat everywhere.
    #[test]
    fn periodic_flat_curve_with_seam_knots_stays_flat() {
        let c = Curve::flat(0.5);
        for x in [0.0, 0.001, 0.25, 0.5, 0.75, 0.999, 1.0] {
            assert_eq!(c.eval(x, true), 0.5, "x = {x}");
        }
    }
}
