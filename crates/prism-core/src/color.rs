use crate::geom::Mat3;
use serde::{Deserialize, Serialize};
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Chromaticity {
    pub x: f64,
    pub y: f64,
}

impl Chromaticity {
    pub const fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }
    pub const D65: Chromaticity = Chromaticity::new(0.3127, 0.3290);
    pub const D50: Chromaticity = Chromaticity::new(0.3457, 0.3585);

    pub fn to_xyz(self) -> [f64; 3] {
        [self.x / self.y, 1.0, (1.0 - self.x - self.y) / self.y]
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum ColorError {
    #[error("primaries {0:?} do not span a colour space")]
    DegeneratePrimaries([Chromaticity; 4]),
    #[error(
        "a transfer table interpolates between at least {MIN_TRANSFER_TABLE_SAMPLES} samples, not {0}"
    )]
    TransferTableTooShort(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "PrimariesFields")]
pub struct Primaries {
    r: Chromaticity,
    g: Chromaticity,
    b: Chromaticity,
    white: Chromaticity,
}

#[derive(Deserialize)]
struct PrimariesFields {
    r: Chromaticity,
    g: Chromaticity,
    b: Chromaticity,
    white: Chromaticity,
}

impl TryFrom<PrimariesFields> for Primaries {
    type Error = ColorError;
    fn try_from(f: PrimariesFields) -> Result<Primaries, ColorError> {
        Primaries::new(f.r, f.g, f.b, f.white)
    }
}

impl Primaries {
    pub fn new(
        r: Chromaticity,
        g: Chromaticity,
        b: Chromaticity,
        white: Chromaticity,
    ) -> Result<Primaries, ColorError> {
        let p = Primaries { r, g, b, white };
        match p.checked_to_xyz() {
            Some(_) => Ok(p),
            None => Err(ColorError::DegeneratePrimaries([r, g, b, white])),
        }
    }

    pub fn r(&self) -> Chromaticity {
        self.r
    }

    pub fn g(&self) -> Chromaticity {
        self.g
    }

    pub fn b(&self) -> Chromaticity {
        self.b
    }

    pub fn white(&self) -> Chromaticity {
        self.white
    }

    pub const REC709: Primaries = Primaries {
        r: Chromaticity::new(0.64, 0.33),
        g: Chromaticity::new(0.30, 0.60),
        b: Chromaticity::new(0.15, 0.06),
        white: Chromaticity::D65,
    };
    pub const DISPLAY_P3: Primaries = Primaries {
        r: Chromaticity::new(0.680, 0.320),
        g: Chromaticity::new(0.265, 0.690),
        b: Chromaticity::new(0.150, 0.060),
        white: Chromaticity::D65,
    };
    pub const REC2020: Primaries = Primaries {
        r: Chromaticity::new(0.708, 0.292),
        g: Chromaticity::new(0.170, 0.797),
        b: Chromaticity::new(0.131, 0.046),
        white: Chromaticity::D65,
    };
    pub const DAVINCI_WIDE_GAMUT: Primaries = Primaries {
        r: Chromaticity::new(0.8000, 0.3130),
        g: Chromaticity::new(0.1682, 0.9877),
        b: Chromaticity::new(0.0790, -0.1155),
        white: Chromaticity::D65,
    };
    pub const PROPHOTO: Primaries = Primaries {
        r: Chromaticity::new(0.7347, 0.2653),
        g: Chromaticity::new(0.1596, 0.8404),
        b: Chromaticity::new(0.0366, 0.0001),
        white: Chromaticity::D50,
    };
    pub const ACES_AP1: Primaries = Primaries {
        r: Chromaticity::new(0.713, 0.293),
        g: Chromaticity::new(0.165, 0.830),
        b: Chromaticity::new(0.128, 0.044),
        white: Chromaticity::new(0.32168, 0.33767),
    };
    pub const ADOBE_RGB: Primaries = Primaries {
        r: Chromaticity::new(0.64, 0.33),
        g: Chromaticity::new(0.21, 0.71),
        b: Chromaticity::new(0.15, 0.06),
        white: Chromaticity::D65,
    };

    pub fn to_xyz(&self) -> Mat3 {
        self.checked_to_xyz()
            .expect("Primaries::new refuses primaries that span no colour space")
    }

    pub fn to_xyz_d65(&self) -> Mat3 {
        adaptation(self.white, Chromaticity::D65).mul(&self.to_xyz())
    }

    fn checked_to_xyz(&self) -> Option<Mat3> {
        let (r, g, b) = (self.r.to_xyz(), self.g.to_xyz(), self.b.to_xyz());
        let s = Mat3::from_cols(r, g, b)
            .inverse()?
            .apply(self.white.to_xyz());
        let m = Mat3::from_cols(
            [r[0] * s[0], r[1] * s[0], r[2] * s[0]],
            [g[0] * s[1], g[1] * s[1], g[2] * s[1]],
            [b[0] * s[2], b[1] * s[2], b[2] * s[2]],
        );
        let finite = m.0.iter().flatten().all(|v| v.is_finite());
        (finite && m.inverse().is_some()).then_some(m)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct IccParametric {
    pub function: u8,
    pub g: f64,
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
    pub e: f64,
    pub f: f64,
}

impl IccParametric {
    pub fn decode(&self, x: f64) -> f64 {
        let Self {
            g,
            a,
            b,
            c,
            d,
            e,
            f,
            ..
        } = *self;
        let pw = |v: f64| if v > 0.0 { v.powf(g) } else { 0.0 };
        match self.function {
            0 => pw(x),
            1 => {
                if x >= -b / a {
                    pw(a * x + b)
                } else {
                    0.0
                }
            }
            2 => {
                if x >= -b / a {
                    pw(a * x + b) + c
                } else {
                    c
                }
            }
            3 => {
                if x >= d {
                    pw(a * x + b)
                } else {
                    c * x
                }
            }
            _ => {
                if x >= d {
                    pw(a * x + b) + e
                } else {
                    c * x + f
                }
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TransferFn {
    Linear,
    Gamma(f64),
    Srgb,
    Pq,
    Hlg,
    Parametric(IccParametric),
    Table(TransferTable),
}

const MIN_TRANSFER_TABLE_SAMPLES: usize = 2;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(try_from = "Arc<[f32]>", into = "Arc<[f32]>")]
pub struct TransferTable(Arc<[f32]>);

impl TransferTable {
    pub fn new(samples: impl Into<Arc<[f32]>>) -> Result<TransferTable, ColorError> {
        let samples = samples.into();
        if samples.len() < MIN_TRANSFER_TABLE_SAMPLES {
            return Err(ColorError::TransferTableTooShort(samples.len()));
        }
        Ok(TransferTable(samples))
    }

    fn decode(&self, v: f64) -> f64 {
        let t = &self.0;
        let last = t.len() - 1;
        let x = v.clamp(0.0, 1.0) * last as f64;
        let i = (x.floor() as usize).min(last - 1);
        let f = x - i as f64;
        t[i] as f64 * (1.0 - f) + t[i + 1] as f64 * f
    }
}

impl TryFrom<Arc<[f32]>> for TransferTable {
    type Error = ColorError;
    fn try_from(samples: Arc<[f32]>) -> Result<TransferTable, ColorError> {
        TransferTable::new(samples)
    }
}

impl From<TransferTable> for Arc<[f32]> {
    fn from(t: TransferTable) -> Arc<[f32]> {
        t.0
    }
}

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;
pub(crate) const PQ_SIGNAL_ONE_NITS: f64 = 10000.0;
pub(crate) const HLG_REFERENCE_SCREEN_NITS: f64 = 1000.0;
const HLG_REFERENCE_SCREEN_GAMMA: f64 = 1.2;
const REC2020_LUMINANCE: [f64; 3] = [0.2627, 0.6780, 0.0593];

pub fn hlg_scene_light_of(shown_on_the_reference_screen: [f64; 3]) -> [f64; 3] {
    let shown = shown_on_the_reference_screen;
    let luminance: f64 = (0..3).map(|c| REC2020_LUMINANCE[c] * shown[c]).sum();
    if luminance <= 0.0 {
        return [0.0; 3];
    }
    let scene_per_shown = luminance.powf(1.0 / HLG_REFERENCE_SCREEN_GAMMA - 1.0);
    shown.map(|v| v * scene_per_shown)
}
const HLG_A: f64 = 0.178_832_77;
const HLG_B: f64 = 0.284_668_92;
const HLG_C: f64 = 0.559_910_73;

macro_rules! srgb_curve_computed_in {
    ($float:ty, $visibility:vis fn $encode:ident, $decode:ident) => {
        $visibility fn $encode(light: $float) -> $float {
            if light <= 0.003_130_8 {
                light * 12.92
            } else {
                1.055 * light.powf(1.0 / 2.4) - 0.055
            }
        }

        $visibility fn $decode(encoded: $float) -> $float {
            if encoded <= 0.04045 {
                encoded / 12.92
            } else {
                ((encoded + 0.055) / 1.055).powf(2.4)
            }
        }
    };
}

srgb_curve_computed_in!(f32, pub fn srgb_encode, srgb_decode);
srgb_curve_computed_in!(f64, fn srgb_encode_f64, srgb_decode_f64);

impl TransferFn {
    pub fn decode(&self, v: f64) -> f64 {
        match self {
            TransferFn::Linear => v,
            TransferFn::Gamma(g) => v.max(0.0).powf(*g),
            TransferFn::Srgb => srgb_decode_f64(v),
            TransferFn::Pq => {
                let p = v.max(0.0).powf(1.0 / PQ_M2);
                ((p - PQ_C1).max(0.0) / (PQ_C2 - PQ_C3 * p)).powf(1.0 / PQ_M1)
            }
            TransferFn::Hlg => {
                if v <= 0.5 {
                    v * v / 3.0
                } else {
                    (((v - HLG_C) / HLG_A).exp() + HLG_B) / 12.0
                }
            }
            TransferFn::Parametric(p) => p.decode(v),
            TransferFn::Table(t) => t.decode(v),
        }
    }

    pub fn encode(&self, l: f64) -> f64 {
        match self {
            TransferFn::Linear => l,
            TransferFn::Gamma(g) => l.max(0.0).powf(1.0 / *g),
            TransferFn::Srgb => srgb_encode_f64(l),
            TransferFn::Pq => {
                let p = l.max(0.0).powf(PQ_M1);
                ((PQ_C1 + PQ_C2 * p) / (1.0 + PQ_C3 * p)).powf(PQ_M2)
            }
            TransferFn::Hlg => {
                let l = l.max(0.0);
                if l <= 1.0 / 12.0 {
                    (3.0 * l).sqrt()
                } else {
                    HLG_A * (12.0 * l - HLG_B).ln() + HLG_C
                }
            }
            TransferFn::Parametric(_) | TransferFn::Table(_) => self.encode_by_bisecting_decode(l),
        }
    }

    fn encode_by_bisecting_decode(&self, l: f64) -> f64 {
        let (mut lo, mut hi) = (0.0f64, 1.0f64);
        if l <= self.decode(0.0) {
            return 0.0;
        }
        if l >= self.decode(1.0) {
            return 1.0;
        }
        for _ in 0..48 {
            let mid = 0.5 * (lo + hi);
            if self.decode(mid) < l {
                lo = mid
            } else {
                hi = mid
            }
        }
        0.5 * (lo + hi)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorSpace {
    pub name: String,
    pub primaries: Primaries,
    pub transfer: TransferFn,
}

pub(crate) const XYZ_TO_BRADFORD_CONES: Mat3 = Mat3([
    [0.8951, 0.2664, -0.1614],
    [-0.7502, 1.7135, 0.0367],
    [0.0389, -0.0685, 1.0296],
]);

pub fn bradford(from: Chromaticity, to: Chromaticity) -> Mat3 {
    let m = XYZ_TO_BRADFORD_CONES;
    let s = m.apply(from.to_xyz());
    let d = m.apply(to.to_xyz());
    let scale = Mat3::diag([d[0] / s[0], d[1] / s[1], d[2] / s[2]]);
    m.inverse().unwrap().mul(&scale).mul(&m)
}

fn adaptation(from: Chromaticity, to: Chromaticity) -> Mat3 {
    if from == to {
        Mat3::IDENTITY
    } else {
        bradford(from, to)
    }
}

pub fn rgb_matrix(from: &Primaries, to: &Primaries) -> Mat3 {
    to.to_xyz()
        .inverse()
        .expect("Primaries::new keeps only invertible XYZ matrices")
        .mul(&adaptation(from.white, to.white))
        .mul(&from.to_xyz())
}

impl ColorSpace {
    pub fn new(name: &str, primaries: Primaries, transfer: TransferFn) -> Self {
        Self {
            name: name.to_string(),
            primaries,
            transfer,
        }
    }

    pub fn builtin(name: &str) -> Option<ColorSpace> {
        use TransferFn as T;
        let (p, t) = match name {
            "srgb" => (Primaries::REC709, T::Srgb),
            "linear-srgb" => (Primaries::REC709, T::Linear),
            "display-p3" => (Primaries::DISPLAY_P3, T::Srgb),
            "rec2020" => (Primaries::REC2020, T::Gamma(2.4)),
            "rec2020-linear" => (Primaries::REC2020, T::Linear),
            "rec2020-pq" => (Primaries::REC2020, T::Pq),
            "rec2020-hlg" => (Primaries::REC2020, T::Hlg),
            "prophoto" => (Primaries::PROPHOTO, T::Gamma(1.8)),
            "acescg" => (Primaries::ACES_AP1, T::Linear),
            "adobe-rgb" => (Primaries::ADOBE_RGB, T::Gamma(563.0 / 256.0)),
            _ => return None,
        };
        Some(ColorSpace::new(name, p, t))
    }

    pub fn from_icc(bytes: &[u8]) -> Result<ColorSpace, crate::icc::IccError> {
        crate::icc::parse(bytes)
    }
}

const LOCUS_KELVIN_DOMAIN: (f64, f64) = (1667.0, 50000.0);

pub fn cct_to_xy(kelvin: f64, tint_1e4_duv_toward_magenta: f64) -> Chromaticity {
    let planck = |t: f64| {
        let x = if t <= 4000.0 {
            -0.266_123_9e9 / t.powi(3) - 0.234_358_9e6 / t.powi(2) + 0.877_695_6e3 / t + 0.179_910
        } else {
            -3.025_846_9e9 / t.powi(3) + 2.107_037_9e6 / t.powi(2) + 0.222_634_7e3 / t + 0.240_390
        };
        let y = if t <= 2222.0 {
            -1.106_381_4 * x.powi(3) - 1.348_110_20 * x.powi(2) + 2.185_558_32 * x - 0.202_196_83
        } else if t <= 4000.0 {
            -0.954_947_6 * x.powi(3) - 1.374_185_93 * x.powi(2) + 2.091_370_15 * x - 0.167_488_67
        } else {
            3.081_758_0 * x.powi(3) - 5.873_386_70 * x.powi(2) + 3.751_129_97 * x - 0.370_014_83
        };
        (x, y)
    };
    let to_uv = |(x, y): (f64, f64)| {
        let d = -2.0 * x + 12.0 * y + 3.0;
        (4.0 * x / d, 6.0 * y / d)
    };
    let kelvin = kelvin.clamp(LOCUS_KELVIN_DOMAIN.0, LOCUS_KELVIN_DOMAIN.1);
    let (u, v) = to_uv(planck(kelvin));
    let (u2, v2) = to_uv(planck(kelvin * TANGENT_STEP_KELVIN_RATIO));
    let (du, dv) = (u2 - u, v2 - v);
    let len = (du * du + dv * dv).sqrt().max(1e-12);
    let (nu, nv) = (-dv / len, du / len);
    let shift = tint_1e4_duv_toward_magenta * LOCUS_TINT_UNIT_DUV;
    let (u, v) = (u + nu * shift, v + nv * shift);
    let d = 2.0 * u - 8.0 * v + 4.0;
    Chromaticity::new(3.0 * u / d, 2.0 * v / d)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cct {
    pub kelvin: f64,
    pub tint: f64,
}

const LOCUS_TINT_UNITS_PER_LIGHTROOM_TINT: f64 = -1.0 / 0.3;
const LOCUS_TINT_UNIT_DUV: f64 = 1e-4;
const TANGENT_STEP_KELVIN_RATIO: f64 = 1.002;

impl Cct {
    pub const NEUTRAL: Cct = Cct {
        kelvin: 6500.0,
        tint: 0.0,
    };
    pub const KELVIN_RANGE: (f64, f64) = (2000.0, 50000.0);
    pub const TINT_RANGE: (f64, f64) = (-150.0, 150.0);

    pub fn xy(self) -> Chromaticity {
        cct_to_xy(self.kelvin, self.tint * LOCUS_TINT_UNITS_PER_LIGHTROOM_TINT)
    }

    pub fn clamped(self) -> Cct {
        Cct {
            kelvin: self
                .kelvin
                .clamp(Self::KELVIN_RANGE.0, Self::KELVIN_RANGE.1),
            tint: self.tint.clamp(Self::TINT_RANGE.0, Self::TINT_RANGE.1),
        }
    }

    pub fn from_xy(xy: Chromaticity) -> Option<Cct> {
        Self::from_xy_within(xy, LOCUS_KELVIN_DOMAIN)
    }

    pub fn from_xy_within(xy: Chromaticity, kelvin: (f64, f64)) -> Option<Cct> {
        let uv = |c: Chromaticity| {
            let d = -2.0 * c.x + 12.0 * c.y + 3.0;
            [4.0 * c.x / d, 6.0 * c.y / d]
        };
        let target = uv(xy);
        if !target.iter().all(|v| v.is_finite()) {
            return None;
        }
        let offset = |t: f64| {
            let (a, b) = (uv(cct_to_xy(t, 0.0)), uv(cct_to_xy(t, 1.0)));
            let n = [
                (b[0] - a[0]) / LOCUS_TINT_UNIT_DUV,
                (b[1] - a[1]) / LOCUS_TINT_UNIT_DUV,
            ];
            let d = [target[0] - a[0], target[1] - a[1]];
            (
                d[0] * n[1] - d[1] * n[0],
                (d[0] * n[0] + d[1] * n[1]) / LOCUS_TINT_UNIT_DUV,
            )
        };
        let (mut lo, mut hi) = kelvin;
        for _ in 0..60 {
            let mid = (lo + hi) * 0.5;
            if offset(mid).0 > 0.0 {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        let kelvin = (lo + hi) * 0.5;
        Some(Cct {
            kelvin,
            tint: offset(kelvin).1 / LOCUS_TINT_UNITS_PER_LIGHTROOM_TINT,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkingSpace {
    pub primaries: Primaries,
}

impl Default for WorkingSpace {
    fn default() -> Self {
        Self {
            primaries: Primaries::DAVINCI_WIDE_GAMUT,
        }
    }
}

impl WorkingSpace {
    pub fn to_xyz(&self) -> Mat3 {
        self.primaries.to_xyz()
    }

    pub fn to_xyz_d65(&self) -> Mat3 {
        self.primaries.to_xyz_d65()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum BitDepth {
    U8,
    U10,
    U16,
    F16,
}

impl BitDepth {
    pub fn max_code(self) -> Option<u32> {
        match self {
            BitDepth::U8 => Some(255),
            BitDepth::U10 => Some(1023),
            BitDepth::U16 => Some(65535),
            BitDepth::F16 => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputTarget {
    pub space: ColorSpace,
    pub bit_depth: BitDepth,
    pub dither: bool,
    pub peak_nits: Option<f32>,
}

pub const SDR_WHITE_NITS: f64 = 203.0;
pub const HDR_PEAK_NITS: f64 = 1000.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DynamicRange {
    #[default]
    Sdr,
    Hdr,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TimesSdrWhite(f32);

impl TimesSdrWhite {
    pub const IN_AN_HDR_FILE: Self = Self((HDR_PEAK_NITS / SDR_WHITE_NITS) as f32);

    pub fn new(times: f32) -> Self {
        assert!(
            times.is_finite() && times >= 1.0,
            "an HDR screen shows at least SDR white, not {times} of it"
        );
        Self(times)
    }

    pub fn get(self) -> f32 {
        self.0
    }
}

impl Default for OutputTarget {
    fn default() -> Self {
        Self {
            space: ColorSpace::builtin("srgb").unwrap(),
            bit_depth: BitDepth::U8,
            dither: false,
            peak_nits: None,
        }
    }
}

impl OutputTarget {
    pub fn of_an_hdr_screen(brightest: TimesSdrWhite) -> Self {
        Self {
            space: ColorSpace::builtin("linear-srgb").expect("built in"),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: Some(brightest.0 * SDR_WHITE_NITS as f32),
        }
    }

    pub fn hdr_peak(&self) -> Option<TimesSdrWhite> {
        let times = self
            .peak_nits
            .filter(|_| self.dynamic_range() == DynamicRange::Hdr)?
            / SDR_WHITE_NITS as f32;
        (times.is_finite() && times > 1.0).then(|| TimesSdrWhite::new(times))
    }

    pub fn dynamic_range(&self) -> DynamicRange {
        let brighter_than_white = (self.peak_nits).is_some_and(|n| f64::from(n) > SDR_WHITE_NITS);
        match self.space.transfer {
            TransferFn::Pq | TransferFn::Hlg => DynamicRange::Hdr,
            TransferFn::Linear if brighter_than_white => DynamicRange::Hdr,
            _ => DynamicRange::Sdr,
        }
    }

    #[cfg(feature = "test-util")]
    pub fn encode_clipping_each_channel(&self, working: &WorkingSpace, rgb: [f64; 3]) -> [f64; 3] {
        let m = rgb_matrix(&working.primaries, &self.space.primaries);
        let t = m.apply(rgb);
        if self.space.transfer == TransferFn::Hlg {
            let brightest = HLG_REFERENCE_SCREEN_NITS / SDR_WHITE_NITS;
            let shown = t.map(|v| v.clamp(0.0, brightest) / brightest);
            return hlg_scene_light_of(shown).map(|v| TransferFn::Hlg.encode(v.min(1.0)));
        }
        let peak = self.peak_nits.map(|p| p as f64);
        let enc = |v: f64| match self.space.transfer {
            TransferFn::Pq => {
                let nits = (v * SDR_WHITE_NITS).clamp(0.0, peak.unwrap_or(PQ_SIGNAL_ONE_NITS));
                TransferFn::Pq.encode(nits / PQ_SIGNAL_ONE_NITS)
            }
            ref tf => tf.encode(v.clamp(0.0, 1.0)),
        };
        let q = |v: f64| match self.bit_depth.max_code() {
            Some(n) => (v * n as f64).round() / n as f64,
            None => v,
        };
        [q(enc(t[0])), q(enc(t[1])), q(enc(t[2]))]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_target_brighter_than_sdr_white_has_an_hdr_peak() {
        let peak_of = |space: &str, peak_nits| {
            let target = OutputTarget {
                space: ColorSpace::builtin(space).unwrap(),
                peak_nits,
                ..Default::default()
            };
            target.hdr_peak()
        };
        for space in ["rec2020-pq", "rec2020-hlg", "linear-srgb"] {
            for no_brighter in [None, Some(100.0), Some(SDR_WHITE_NITS as f32)] {
                assert_eq!(peak_of(space, no_brighter), None, "{space} {no_brighter:?}");
            }
            assert_eq!(
                peak_of(space, Some(HDR_PEAK_NITS as f32)),
                Some(TimesSdrWhite::IN_AN_HDR_FILE),
                "{space}"
            );
        }
        assert_eq!(peak_of("srgb", Some(HDR_PEAK_NITS as f32)), None);
    }

    #[test]
    fn the_srgb_curve_is_the_same_in_single_and_double_precision() {
        const ONE_STEP_OF_A_16_BIT_CODE: f64 = 1.0 / 65535.0;
        let codes = (0..=u8::MAX).map(|code| f32::from(code) / 255.0);
        let samples = (0..=4096).map(|i| i as f32 / 4096.0);
        for v in codes.chain(samples) {
            let encoded = f64::from(srgb_encode(v)) - TransferFn::Srgb.encode(f64::from(v));
            let decoded = f64::from(srgb_decode(v)) - TransferFn::Srgb.decode(f64::from(v));
            assert!(
                encoded.abs() < ONE_STEP_OF_A_16_BIT_CODE / 32.0,
                "{v}: {encoded}"
            );
            assert!(
                decoded.abs() < ONE_STEP_OF_A_16_BIT_CODE / 32.0,
                "{v}: {decoded}"
            );
        }
    }

    #[test]
    fn every_8_bit_srgb_code_comes_back_from_linear_light() {
        for code in 0..=u8::MAX {
            let light = srgb_decode(f32::from(code) / 255.0);
            assert_eq!((srgb_encode(light) * 255.0).round() as u8, code);
        }
    }

    #[test]
    fn working_linear_one_is_sdr_white_at_the_pq_and_hlg_reference_levels() {
        let pq = TransferFn::Pq.encode(SDR_WHITE_NITS / PQ_SIGNAL_ONE_NITS);
        let white = hlg_scene_light_of([SDR_WHITE_NITS / HLG_REFERENCE_SCREEN_NITS; 3]);
        let hlg = TransferFn::Hlg.encode(white[0]);
        assert!(
            (hlg - 0.75).abs() < 2e-4,
            "HLG reference white is signal 0.75: {hlg}"
        );
        assert!(
            (pq - 0.58).abs() < 1e-2,
            "BT.2408 203 nits is PQ signal 0.58: {pq}"
        );
    }

    #[test]
    fn every_colour_a_screen_or_file_can_show_is_positive_in_the_working_space() {
        for shown in [Primaries::REC709, Primaries::DISPLAY_P3, Primaries::REC2020] {
            let to_working = rgb_matrix(&shown, &WorkingSpace::default().primaries);
            let coldest = to_working
                .0
                .iter()
                .flatten()
                .fold(f64::MAX, |a, v| a.min(*v));
            assert!(coldest > 0.0, "{shown:?}: {coldest}");
        }
    }

    #[test]
    fn every_named_primaries_pass_the_checked_constructor() {
        for p in [
            Primaries::REC709,
            Primaries::DISPLAY_P3,
            Primaries::REC2020,
            Primaries::DAVINCI_WIDE_GAMUT,
            Primaries::PROPHOTO,
            Primaries::ACES_AP1,
            Primaries::ADOBE_RGB,
        ] {
            assert_eq!(Primaries::new(p.r, p.g, p.b, p.white), Ok(p));
        }
    }

    #[test]
    fn collinear_primaries_and_one_sample_transfer_tables_do_not_load() {
        let srgb = serde_json::to_value(OutputTarget::default()).unwrap();
        let mut collinear = srgb.clone();
        collinear["space"]["primaries"]["b"] = serde_json::json!({ "x": 0.47, "y": 0.465 });
        let err = serde_json::from_value::<OutputTarget>(collinear).unwrap_err();
        assert!(
            err.to_string().contains("do not span a colour space"),
            "{err}"
        );
        let mut short = srgb.clone();
        short["space"]["transfer"] = serde_json::json!({ "Table": [0.5] });
        let err = serde_json::from_value::<OutputTarget>(short).unwrap_err();
        assert!(
            err.to_string().contains("at least 2 samples, not 1"),
            "{err}"
        );
        assert_eq!(
            serde_json::from_value::<OutputTarget>(srgb).unwrap(),
            OutputTarget::default()
        );
        assert_eq!(
            TransferTable::new(Vec::new()),
            Err(ColorError::TransferTableTooShort(0))
        );
    }
}
