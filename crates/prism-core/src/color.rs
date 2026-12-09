//! Color spaces, transfer functions and the single output target.
//!
//! All tools operate in a linear working space. The only conversion out of it is the
//! output encode (`OutputTarget`): matrix → clip → transfer → quantize. The same encoded
//! pixels go to the screen and to exported files.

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

    /// XYZ with Y = 1.
    pub fn to_xyz(self) -> [f64; 3] {
        [self.x / self.y, 1.0, (1.0 - self.x - self.y) / self.y]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Primaries {
    pub r: Chromaticity,
    pub g: Chromaticity,
    pub b: Chromaticity,
    pub white: Chromaticity,
}

impl Primaries {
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

    /// Linear RGB → XYZ (relative to this space's own white).
    pub fn to_xyz(&self) -> Mat3 {
        let (r, g, b) = (self.r.to_xyz(), self.g.to_xyz(), self.b.to_xyz());
        let m = Mat3::from_cols(r, g, b);
        let s = m
            .inverse()
            .expect("degenerate primaries")
            .apply(self.white.to_xyz());
        Mat3::from_cols(
            [r[0] * s[0], r[1] * s[0], r[2] * s[0]],
            [g[0] * s[1], g[1] * s[1], g[2] * s[1]],
            [b[0] * s[2], b[1] * s[2], b[2] * s[2]],
        )
    }
}

/// ICC `parametricCurveType` (function types 0–4). Describes signal → linear.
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

/// Encoding curve: maps linear light to signal values (`encode`) and back (`decode`).
/// PQ works on absolute light normalized so 1.0 = 10 000 nits; HLG on scene light 0..1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TransferFn {
    Linear,
    Gamma(f64),
    Srgb,
    Pq,
    Hlg,
    Parametric(IccParametric),
    /// Sampled signal → linear curve over signal 0..1 (from ICC `curv` tables).
    Table(Arc<[f32]>),
}

const PQ_M1: f64 = 2610.0 / 16384.0;
const PQ_M2: f64 = 2523.0 / 4096.0 * 128.0;
const PQ_C1: f64 = 3424.0 / 4096.0;
const PQ_C2: f64 = 2413.0 / 4096.0 * 32.0;
const PQ_C3: f64 = 2392.0 / 4096.0 * 32.0;
const HLG_A: f64 = 0.178_832_77;
const HLG_B: f64 = 0.284_668_92;
const HLG_C: f64 = 0.559_910_73;

impl TransferFn {
    pub fn decode(&self, v: f64) -> f64 {
        match self {
            TransferFn::Linear => v,
            TransferFn::Gamma(g) => v.max(0.0).powf(*g),
            TransferFn::Srgb => {
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            }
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
            TransferFn::Table(t) => {
                let n = t.len() - 1;
                let x = v.clamp(0.0, 1.0) * n as f64;
                let i = (x.floor() as usize).min(n.saturating_sub(1));
                let f = x - i as f64;
                t[i] as f64 * (1.0 - f) + t[(i + 1).min(n)] as f64 * f
            }
        }
    }

    pub fn encode(&self, l: f64) -> f64 {
        match self {
            TransferFn::Linear => l,
            TransferFn::Gamma(g) => l.max(0.0).powf(1.0 / *g),
            TransferFn::Srgb => {
                if l <= 0.003_130_8 {
                    l * 12.92
                } else {
                    1.055 * l.powf(1.0 / 2.4) - 0.055
                }
            }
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
            // Monotone curves without a closed-form inverse: bisection on decode.
            TransferFn::Parametric(_) | TransferFn::Table(_) => {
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
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ColorSpace {
    pub name: String,
    pub primaries: Primaries,
    pub transfer: TransferFn,
}

/// Bradford chromatic adaptation between two whites.
pub fn bradford(from: Chromaticity, to: Chromaticity) -> Mat3 {
    let m = Mat3([
        [0.8951, 0.2664, -0.1614],
        [-0.7502, 1.7135, 0.0367],
        [0.0389, -0.0685, 1.0296],
    ]);
    let s = m.apply(from.to_xyz());
    let d = m.apply(to.to_xyz());
    let scale = Mat3::diag([d[0] / s[0], d[1] / s[1], d[2] / s[2]]);
    m.inverse().unwrap().mul(&scale).mul(&m)
}

/// Linear RGB in `from` → linear RGB in `to`, adapting whites with Bradford.
pub fn rgb_matrix(from: &Primaries, to: &Primaries) -> Mat3 {
    let adapt = if from.white == to.white {
        Mat3::IDENTITY
    } else {
        bradford(from.white, to.white)
    };
    to.to_xyz()
        .inverse()
        .unwrap()
        .mul(&adapt)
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

    /// Built-in spaces: srgb, linear-srgb, display-p3, rec2020, rec2020-linear,
    /// rec2020-pq, rec2020-hlg, prophoto, acescg, adobe-rgb.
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

    pub fn to_xyz(&self) -> Mat3 {
        self.primaries.to_xyz()
    }

    pub fn matrix_to(&self, other: &ColorSpace) -> Mat3 {
        rgb_matrix(&self.primaries, &other.primaries)
    }
}

/// The locus formula's temperature domain (kelvin). Kim et al.'s cubic fits hold to 25000 K;
/// past that the high-temperature fit is extrapolated in 1/T, which stays smooth and heads
/// for the locus' end (x ≈ 0.24 at infinite temperature), so 50000 K is still a sound white.
const LOCUS_KELVIN: (f64, f64) = (1667.0, 50000.0);

/// Correlated color temperature (+ tint) → CIE xy chromaticity on/near the Planckian locus.
/// `tint` here is the offset from the locus along its normal in units of 1e-4 Δuv (CIE 1960),
/// positive = below the locus (magenta). White Balance names whites in [`Cct`]'s Lightroom
/// units instead, which convert in [`Cct::xy`] (and in WGSL where the shader calls
/// `core_cct_to_xy` from `core/cct.wgsl`).
pub fn cct_to_xy(kelvin: f64, tint: f64) -> Chromaticity {
    // `t` is inside the domain, or one tangent step past its top.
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
    let kelvin = kelvin.clamp(LOCUS_KELVIN.0, LOCUS_KELVIN.1);
    let (u, v) = to_uv(planck(kelvin));
    // A relative step: at tens of thousands of kelvin a fixed one is lost in f32 (WGSL).
    let (u2, v2) = to_uv(planck(kelvin * 1.002));
    let (du, dv) = (u2 - u, v2 - v);
    let len = (du * du + dv * dv).sqrt().max(1e-12);
    // The tangent points toward higher temperatures (decreasing u, v), so this normal
    // points below the locus: the magenta side. Positive tint moves along it.
    let (nu, nv) = (-dv / len, du / len);
    let shift = tint * 1e-4;
    let (u, v) = (u + nu * shift, v + nv * shift);
    let d = 2.0 * u - 8.0 * v + 4.0;
    Chromaticity::new(3.0 * u / d, 2.0 * v / d)
}

/// A white named the way White Balance (and Lightroom, and DNG's temperature/tint) names it:
/// correlated color temperature in kelvin, and tint = 3000 × Δuv (CIE 1960) from the
/// Planckian locus, positive on the green side. D65 is about 6504 K, tint +10.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Cct {
    pub kelvin: f64,
    pub tint: f64,
}

/// [`cct_to_xy`]'s tint units (1e-4 Δuv toward magenta) per [`Cct`] tint unit.
const TINT_TO_LOCUS: f64 = -1.0 / 0.3;

impl Cct {
    /// White Balance's neutral default, 6500 K and no tint.
    pub const NEUTRAL: Cct = Cct {
        kelvin: 6500.0,
        tint: 0.0,
    };
    /// White Balance's Temp and Tint ranges (`builtin.white_balance`'s manifest must match):
    /// Lightroom's.
    pub const KELVIN_RANGE: (f64, f64) = (2000.0, 50000.0);
    pub const TINT_RANGE: (f64, f64) = (-150.0, 150.0);

    pub fn xy(self) -> Chromaticity {
        cct_to_xy(self.kelvin, self.tint * TINT_TO_LOCUS)
    }

    /// This white inside White Balance's ranges ([`Cct::KELVIN_RANGE`], [`Cct::TINT_RANGE`]).
    pub fn clamped(self) -> Cct {
        Cct {
            kelvin: self
                .kelvin
                .clamp(Self::KELVIN_RANGE.0, Self::KELVIN_RANGE.1),
            tint: self.tint.clamp(Self::TINT_RANGE.0, Self::TINT_RANGE.1),
        }
    }

    /// The inverse of [`Cct::xy`] over the locus formula's whole domain.
    pub fn from_xy(xy: Chromaticity) -> Option<Cct> {
        Self::from_xy_within(xy, LOCUS_KELVIN)
    }

    /// The inverse of [`Cct::xy`] with the temperature searched within `kelvin`: the
    /// temperature whose locus normal passes through `xy` (by bisection), and the offset
    /// along that normal. Past either end of `kelvin` the temperature stops there and the
    /// tint is measured at it. `None` for a chromaticity that is not finite.
    pub fn from_xy_within(xy: Chromaticity, kelvin: (f64, f64)) -> Option<Cct> {
        let uv = |c: Chromaticity| {
            let d = -2.0 * c.x + 12.0 * c.y + 3.0;
            [4.0 * c.x / d, 6.0 * c.y / d]
        };
        let target = uv(xy);
        if !target.iter().all(|v| v.is_finite()) {
            return None;
        }
        // Where `xy` lies from the locus at `t`: along it, and to its magenta side in
        // `cct_to_xy` tint units.
        let offset = |t: f64| {
            let (a, b) = (uv(cct_to_xy(t, 0.0)), uv(cct_to_xy(t, 1.0)));
            // One unit of tint is 1e-4 along the normal.
            let n = [(b[0] - a[0]) / 1e-4, (b[1] - a[1]) / 1e-4];
            let d = [target[0] - a[0], target[1] - a[1]];
            (
                d[0] * n[1] - d[1] * n[0],
                (d[0] * n[0] + d[1] * n[1]) / 1e-4,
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
            tint: offset(kelvin).1 / TINT_TO_LOCUS,
        })
    }
}

/// The space all tools operate in. Always linear.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WorkingSpace {
    pub primaries: Primaries,
}

impl Default for WorkingSpace {
    fn default() -> Self {
        Self {
            primaries: Primaries::REC2020,
        }
    }
}

impl WorkingSpace {
    pub fn to_xyz(&self) -> Mat3 {
        self.primaries.to_xyz()
    }

    /// Linear RGB in this space → CIE XYZ with a D65 white: adapted with Bradford when the
    /// space's own white differs (what a `pick` hook gets, `docs/formats/tool-luau.md`).
    pub fn to_xyz_d65(&self) -> Mat3 {
        let adapt = if self.primaries.white == Chromaticity::D65 {
            Mat3::IDENTITY
        } else {
            bradford(self.primaries.white, Chromaticity::D65)
        };
        adapt.mul(&self.to_xyz())
    }
    pub fn as_color_space(&self) -> ColorSpace {
        ColorSpace::new("working", self.primaries, TransferFn::Linear)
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
    /// Highest code value, or `None` for float output (no quantization).
    pub fn max_code(self) -> Option<u32> {
        match self {
            BitDepth::U8 => Some(255),
            BitDepth::U10 => Some(1023),
            BitDepth::U16 => Some(65535),
            BitDepth::F16 => None,
        }
    }
}

/// The single output path. Screen and export receive identical encoded pixels.
///
/// Working-space linear 1.0 is SDR reference white. For PQ targets it maps to
/// `SDR_WHITE_NITS`; for HLG, to the HLG reference level (signal 0.75).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OutputTarget {
    pub space: ColorSpace,
    pub bit_depth: BitDepth,
    pub dither: bool,
    pub peak_nits: Option<f32>,
}

/// BT.2408 reference white.
pub const SDR_WHITE_NITS: f64 = 203.0;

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
    /// Encodes one working-space linear pixel exactly like the GPU output pass
    /// (without dither). Used for CPU-side checks and probes.
    pub fn encode_pixel(&self, working: &WorkingSpace, rgb: [f64; 3]) -> [f64; 3] {
        let m = rgb_matrix(&working.primaries, &self.space.primaries);
        let t = m.apply(rgb);
        let peak = self.peak_nits.map(|p| p as f64);
        let enc = |v: f64| match self.space.transfer {
            TransferFn::Pq => {
                let nits = (v * SDR_WHITE_NITS).clamp(0.0, peak.unwrap_or(10000.0));
                TransferFn::Pq.encode(nits / 10000.0)
            }
            TransferFn::Hlg => TransferFn::Hlg.encode((v * 0.264_96).clamp(0.0, 1.0)),
            ref tf => tf.encode(v.clamp(0.0, 1.0)),
        };
        let q = |v: f64| match self.bit_depth.max_code() {
            Some(n) => (v * n as f64).round() / n as f64,
            None => v,
        };
        [q(enc(t[0])), q(enc(t[1])), q(enc(t[2]))]
    }
}
