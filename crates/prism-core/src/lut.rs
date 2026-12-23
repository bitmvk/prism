use crate::color::{Chromaticity, Primaries, WorkingSpace, rgb_matrix};
use crate::geom::Mat3;
use crate::params::BlobRef;
use crate::tool::{Blob, BlobData};
use serde::{Deserialize, Serialize};
use std::f64::consts::{LN_2, LOG10_2};

pub const LARGEST_LUT_SIZE: usize = 65;
const SMALLEST_LUT_SIZE: usize = 2;
const LARGEST_CUBE_FILE_SIZE: usize = 256;
const LUT_CHANNELS: u8 = 3;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Lut3d {
    pub samples: BlobRef,
    pub domain: LutDomain,
    pub input: LutSpace,
    pub output: LutSpace,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct LutDomain {
    pub min: [f32; 3],
    pub max: [f32; 3],
}

impl Default for LutDomain {
    fn default() -> Self {
        Self {
            min: [0.0; 3],
            max: [1.0; 3],
        }
    }
}

impl LutDomain {
    pub fn is_finite_and_ascending(&self) -> bool {
        (0..3).all(|c| {
            let (min, max) = (self.min[c], self.max[c]);
            min.is_finite() && max.is_finite() && min < max
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LutSpace {
    Srgb,
    Rec709Gamma24,
    Rec709Gamma22,
    DisplayP3,
    Rec2020Gamma24,
    LinearRec709,
    AcesCct,
    DavinciIntermediate,
    SonySLog3Cine,
    SonySLog3,
    PanasonicVLog,
    ArriLogC3,
    ArriLogC4,
    CanonLog3,
    FujifilmFLog,
    FujifilmFLog2,
    NikonNLog,
}

impl LutSpace {
    pub const ALL: [LutSpace; 17] = [
        Self::Srgb,
        Self::Rec709Gamma24,
        Self::Rec709Gamma22,
        Self::DisplayP3,
        Self::Rec2020Gamma24,
        Self::LinearRec709,
        Self::AcesCct,
        Self::DavinciIntermediate,
        Self::SonySLog3Cine,
        Self::SonySLog3,
        Self::PanasonicVLog,
        Self::ArriLogC3,
        Self::ArriLogC4,
        Self::CanonLog3,
        Self::FujifilmFLog,
        Self::FujifilmFLog2,
        Self::NikonNLog,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Srgb => "sRGB",
            Self::Rec709Gamma24 => "Rec. 709 gamma 2.4",
            Self::Rec709Gamma22 => "Rec. 709 gamma 2.2",
            Self::DisplayP3 => "Display P3",
            Self::Rec2020Gamma24 => "Rec. 2020 gamma 2.4",
            Self::LinearRec709 => "Linear Rec. 709",
            Self::AcesCct => "ACEScct",
            Self::DavinciIntermediate => "DaVinci WG / Intermediate",
            Self::SonySLog3Cine => "S-Log3 / S-Gamut3.Cine",
            Self::SonySLog3 => "S-Log3 / S-Gamut3",
            Self::PanasonicVLog => "V-Log / V-Gamut",
            Self::ArriLogC3 => "LogC3 / ARRI WG3",
            Self::ArriLogC4 => "LogC4 / ARRI WG4",
            Self::CanonLog3 => "C-Log3 / Cinema Gamut",
            Self::FujifilmFLog => "F-Log / F-Gamut",
            Self::FujifilmFLog2 => "F-Log2 / F-Gamut",
            Self::NikonNLog => "N-Log / N-Gamut",
        }
    }

    pub fn primaries(self) -> Primaries {
        match self {
            Self::Srgb | Self::Rec709Gamma24 | Self::Rec709Gamma22 | Self::LinearRec709 => {
                Primaries::REC709
            }
            Self::DisplayP3 => Primaries::DISPLAY_P3,
            Self::Rec2020Gamma24 | Self::FujifilmFLog | Self::FujifilmFLog2 | Self::NikonNLog => {
                Primaries::REC2020
            }
            Self::AcesCct => Primaries::ACES_AP1,
            Self::DavinciIntermediate => Primaries::DAVINCI_WIDE_GAMUT,
            Self::SonySLog3Cine => d65([(0.766, 0.275), (0.225, 0.800), (0.089, -0.087)]),
            Self::SonySLog3 => d65([(0.730, 0.280), (0.140, 0.855), (0.100, -0.050)]),
            Self::PanasonicVLog => d65([(0.730, 0.280), (0.165, 0.840), (0.100, -0.030)]),
            Self::ArriLogC3 => d65([(0.6840, 0.3130), (0.2210, 0.8480), (0.0861, -0.1020)]),
            Self::ArriLogC4 => d65([(0.7347, 0.2653), (0.1424, 0.8576), (0.0991, -0.0308)]),
            Self::CanonLog3 => d65([(0.740, 0.270), (0.170, 1.140), (0.080, -0.100)]),
        }
    }

    pub fn curve(self) -> LutCurve {
        const TEN_BIT_CODES: f64 = 1023.0;
        match self {
            Self::Srgb | Self::DisplayP3 => LutCurve::Srgb,
            Self::Rec709Gamma24 | Self::Rec2020Gamma24 => LutCurve::Gamma(2.4),
            Self::Rec709Gamma22 => LutCurve::Gamma(2.2),
            Self::LinearRec709 => LutCurve::Linear,
            Self::AcesCct => LutCurve::Log(LogCurve {
                toe_below: 0.0078125,
                light_gain: 1.0,
                light_lift: 0.0,
                per_stop: 1.0 / 17.52,
                code_lift: 9.72 / 17.52,
                toe_slope: 10.540_237_741_654_5,
                toe_lift: 0.072_905_534_195_835_5,
            }),
            Self::DavinciIntermediate => LutCurve::Log(LogCurve {
                toe_below: 0.002_624_09,
                light_gain: 1.0,
                light_lift: 0.0075,
                per_stop: 0.073_292_48,
                code_lift: 7.0 * 0.073_292_48,
                toe_slope: 10.444_268_55,
                toe_lift: 0.0,
            }),
            Self::SonySLog3Cine | Self::SonySLog3 => {
                let toe_below = 0.01125;
                LutCurve::Log(LogCurve {
                    toe_below,
                    light_gain: 1.0 / 0.19,
                    light_lift: 0.01 / 0.19,
                    per_stop: 261.5 / TEN_BIT_CODES * LOG10_2,
                    code_lift: 420.0 / TEN_BIT_CODES,
                    toe_slope: (171.210_294_692_9 - 95.0) / toe_below / TEN_BIT_CODES,
                    toe_lift: 95.0 / TEN_BIT_CODES,
                })
            }
            Self::PanasonicVLog => LutCurve::Log(LogCurve {
                toe_below: 0.01,
                light_gain: 1.0,
                light_lift: 0.00873,
                per_stop: 0.241_514 * LOG10_2,
                code_lift: 0.598_206,
                toe_slope: 5.6,
                toe_lift: 0.125,
            }),
            Self::ArriLogC3 => LutCurve::Log(LogCurve {
                toe_below: 0.010_591,
                light_gain: 5.555_556,
                light_lift: 0.052_272,
                per_stop: 0.247_190 * LOG10_2,
                code_lift: 0.385_537,
                toe_slope: 5.367_655,
                toe_lift: 0.092_809,
            }),
            Self::ArriLogC4 => LutCurve::Log(arri_logc4()),
            Self::CanonLog3 => {
                const LIGHT_OF_CODE_ONE_HUNDRED_IRE_REFLECTANCE: f64 = 0.9;
                let reflectance = 1.0 / LIGHT_OF_CODE_ONE_HUNDRED_IRE_REFLECTANCE;
                LutCurve::Log(LogCurve {
                    toe_below: 0.014 / reflectance,
                    light_gain: 14.98325 * reflectance,
                    light_lift: 1.0,
                    per_stop: 0.367_268_45 * LOG10_2,
                    code_lift: 0.122_405_37,
                    toe_slope: 1.975_479_8 * reflectance,
                    toe_lift: 0.125_122_19,
                })
            }
            Self::FujifilmFLog => LutCurve::Log(LogCurve {
                toe_below: 0.00089,
                light_gain: 0.555_556,
                light_lift: 0.009_468,
                per_stop: 0.344_676 * LOG10_2,
                code_lift: 0.790_453,
                toe_slope: 8.735_631,
                toe_lift: 0.092_864,
            }),
            Self::FujifilmFLog2 => LutCurve::Log(LogCurve {
                toe_below: 0.000_889,
                light_gain: 5.555_556,
                light_lift: 0.064_829,
                per_stop: 0.245_281 * LOG10_2,
                code_lift: 0.384_316,
                toe_slope: 8.799_461,
                toe_lift: 0.092_864,
            }),
            Self::NikonNLog => LutCurve::LogWithCubeRootToe {
                log: LogCurve {
                    toe_below: 0.328,
                    light_gain: 1.0,
                    light_lift: 0.0,
                    per_stop: 150.0 / TEN_BIT_CODES * LN_2,
                    code_lift: 619.0 / TEN_BIT_CODES,
                    toe_slope: 650.0 / TEN_BIT_CODES,
                    toe_lift: 0.0075,
                },
            },
        }
    }
}

fn d65([r, g, b]: [(f64, f64); 3]) -> Primaries {
    let at = |(x, y)| Chromaticity::new(x, y);
    Primaries::new(at(r), at(g), at(b), Chromaticity::D65)
        .expect("a camera maker's primaries span a colour space")
}

fn arri_logc4() -> LogCurve {
    let light_gain = (2f64.powi(18) - 16.0) / 117.45;
    let code_span = (1023.0 - 95.0) / 1023.0;
    let black_code = 95.0 / 1023.0;
    let stops = 14.0;
    let stops_below_light_one = 6.0;
    let light_per_code_in_the_toe =
        (7.0 * LN_2 * 2f64.powf(7.0 - stops * black_code / code_span)) / (light_gain * code_span);
    let toe_below =
        (2f64.powf(stops * (-black_code / code_span) + stops_below_light_one) - 64.0) / light_gain;
    LogCurve {
        toe_below,
        light_gain,
        light_lift: 64.0,
        per_stop: code_span / stops,
        code_lift: black_code - stops_below_light_one * code_span / stops,
        toe_slope: 1.0 / light_per_code_in_the_toe,
        toe_lift: -toe_below / light_per_code_in_the_toe,
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LogCurve {
    pub toe_below: f64,
    pub light_gain: f64,
    pub light_lift: f64,
    pub per_stop: f64,
    pub code_lift: f64,
    pub toe_slope: f64,
    pub toe_lift: f64,
}

impl LogCurve {
    fn encode_above_the_toe(&self, light: f64) -> f64 {
        self.per_stop * (self.light_gain * light + self.light_lift).log2() + self.code_lift
    }

    fn decode_above_the_toe(&self, code: f64) -> f64 {
        (((code - self.code_lift) / self.per_stop).exp2() - self.light_lift) / self.light_gain
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LutCurve {
    Linear,
    Gamma(f64),
    Srgb,
    Log(LogCurve),
    LogWithCubeRootToe { log: LogCurve },
}

impl LutCurve {
    pub fn encode(&self, light: f64) -> f64 {
        use crate::color::TransferFn as T;
        match self {
            Self::Linear => light,
            Self::Gamma(g) => T::Gamma(*g).encode(light),
            Self::Srgb => T::Srgb.encode(light),
            Self::Log(log) if light < log.toe_below => log.toe_slope * light + log.toe_lift,
            Self::LogWithCubeRootToe { log } if light < log.toe_below => {
                log.toe_slope * (light + log.toe_lift).cbrt()
            }
            Self::Log(log) | Self::LogWithCubeRootToe { log } => log.encode_above_the_toe(light),
        }
    }

    pub fn decode(&self, code: f64) -> f64 {
        use crate::color::TransferFn as T;
        match self {
            Self::Linear => code,
            Self::Gamma(g) => T::Gamma(*g).decode(code),
            Self::Srgb => T::Srgb.decode(code),
            Self::Log(log) if code < self.encode(log.toe_below) => {
                (code - log.toe_lift) / log.toe_slope
            }
            Self::LogWithCubeRootToe { log } if code < self.encode(log.toe_below) => {
                (code / log.toe_slope).powi(3) - log.toe_lift
            }
            Self::Log(log) | Self::LogWithCubeRootToe { log } => log.decode_above_the_toe(code),
        }
    }
}

pub(crate) struct LutMatrices {
    pub(crate) working_to_input: Mat3,
    pub(crate) output_to_working: Mat3,
}

impl Lut3d {
    pub(crate) fn matrices(&self, working: &WorkingSpace) -> LutMatrices {
        LutMatrices {
            working_to_input: rgb_matrix(&working.primaries, &self.input.primaries()),
            output_to_working: rgb_matrix(&self.output.primaries(), &working.primaries),
        }
    }

    pub(crate) fn light_of_the_domain(&self) -> [[f32; 3]; 2] {
        let curve = self.input.curve();
        [self.domain.min, self.domain.max]
            .map(|codes| codes.map(|code| curve.decode(f64::from(code)) as f32))
    }
}

pub(crate) fn size_of_lut(samples: &Blob) -> Option<usize> {
    let size = samples.width as usize;
    let is_a_cube = samples.height as usize == size * size && samples.channels == LUT_CHANNELS;
    (is_a_cube && (SMALLEST_LUT_SIZE..=LARGEST_LUT_SIZE).contains(&size)).then_some(size)
}

#[derive(Clone, Debug)]
pub struct CubeFile {
    pub title: Option<String>,
    pub samples: Blob,
    pub domain: LutDomain,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CubeError {
    #[error("it is a 1D LUT, and Prism reads 3D LUTs")]
    OneDimensional,
    #[error("it does not say how large the LUT is")]
    NoSize,
    #[error("line {0} can't be read")]
    UnreadableLine(usize),
    #[error("a LUT of size {0} can't be read")]
    SizeOutOfRange(usize),
    #[error("it holds {got} colors where its size calls for {wanted}")]
    WrongNumberOfColors { got: usize, wanted: usize },
    #[error("its input range is empty")]
    EmptyDomain,
}

pub fn parse_cube(text: &str) -> Result<CubeFile, CubeError> {
    let mut title = None;
    let mut size = None;
    let mut domain = LutDomain::default();
    let mut values: Vec<f32> = Vec::new();
    for (index, line) in text.trim_start_matches('\u{feff}').lines().enumerate() {
        let line = line.trim();
        let unreadable = || CubeError::UnreadableLine(index + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let (word, rest) = line.split_once(char::is_whitespace).unwrap_or((line, ""));
        match word {
            "TITLE" => title = Some(rest.trim().trim_matches('"').trim().to_string()),
            "LUT_1D_SIZE" => return Err(CubeError::OneDimensional),
            "LUT_3D_SIZE" => size = Some(rest.trim().parse::<usize>().map_err(|_| unreadable())?),
            "DOMAIN_MIN" => domain.min = numbers(rest).ok_or_else(unreadable)?,
            "DOMAIN_MAX" => domain.max = numbers(rest).ok_or_else(unreadable)?,
            "LUT_3D_INPUT_RANGE" => {
                let [min, max] = numbers(rest).ok_or_else(unreadable)?;
                domain = LutDomain {
                    min: [min; 3],
                    max: [max; 3],
                };
            }
            word if word.starts_with(|c: char| c.is_ascii_alphabetic()) => {}
            _ => values.extend(numbers::<3>(line).ok_or_else(unreadable)?),
        }
    }
    let size = size.ok_or(CubeError::NoSize)?;
    if !(SMALLEST_LUT_SIZE..=LARGEST_CUBE_FILE_SIZE).contains(&size) {
        return Err(CubeError::SizeOutOfRange(size));
    }
    let (got, wanted) = (values.len() / 3, size.pow(3));
    if got != wanted {
        return Err(CubeError::WrongNumberOfColors { got, wanted });
    }
    if !domain.is_finite_and_ascending() {
        return Err(CubeError::EmptyDomain);
    }
    let kept = size.min(LARGEST_LUT_SIZE);
    if kept < size {
        values = resampled(&values, size, kept);
    }
    Ok(CubeFile {
        title: title.filter(|t| !t.is_empty()),
        samples: Blob {
            width: kept as u32,
            height: (kept * kept) as u32,
            channels: LUT_CHANNELS,
            data: BlobData::F32(values),
        },
        domain,
    })
}

fn numbers<const N: usize>(text: &str) -> Option<[f32; N]> {
    let mut words = text.split_whitespace();
    let mut out = [0.0; N];
    for slot in &mut out {
        *slot = words.next()?.parse().ok().filter(|v: &f32| v.is_finite())?;
    }
    words.next().is_none().then_some(out)
}

fn resampled(values: &[f32], from: usize, to: usize) -> Vec<f32> {
    let at = |[r, g, b]: [usize; 3], c: usize| values[(r + g * from + b * from * from) * 3 + c];
    let place = |i: usize| {
        let p = i as f32 / (to - 1) as f32 * (from - 1) as f32;
        let below = (p.floor() as usize).min(from - 2);
        (below, p - below as f32)
    };
    let mut out = Vec::with_capacity(to.pow(3) * 3);
    for b in 0..to {
        for g in 0..to {
            for r in 0..to {
                let places = [r, g, b].map(place);
                for c in 0..3 {
                    out.push(
                        (0..8usize)
                            .map(|corner| {
                                let above = [corner & 1, corner >> 1 & 1, corner >> 2 & 1];
                                let texel = std::array::from_fn(|a| places[a].0 + above[a]);
                                let weight: f32 = (0..3)
                                    .map(|a| match above[a] {
                                        1 => places[a].1,
                                        _ => 1.0 - places[a].1,
                                    })
                                    .product();
                                at(texel, c) * weight
                            })
                            .sum(),
                    );
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn identity(size: usize) -> String {
        let mut text = format!("LUT_3D_SIZE {size}\n");
        let last = (size - 1) as f32;
        for b in 0..size {
            for g in 0..size {
                for r in 0..size {
                    let [r, g, b] = [r, g, b].map(|v| v as f32 / last);
                    text += &format!("{r} {g} {b}\n");
                }
            }
        }
        text
    }

    fn samples_of(file: &CubeFile) -> &[f32] {
        match &file.samples.data {
            BlobData::F32(values) => values,
            BlobData::U8(_) => panic!("a cube file holds floats"),
        }
    }

    #[test]
    fn middle_grey_lands_on_the_code_each_maker_publishes() {
        for (space, code) in [
            (LutSpace::SonySLog3Cine, 0.4106),
            (LutSpace::PanasonicVLog, 0.4233),
            (LutSpace::ArriLogC3, 0.3910),
            (LutSpace::ArriLogC4, 0.2784),
            (LutSpace::CanonLog3, 0.3434),
            (LutSpace::FujifilmFLog, 0.4593),
            (LutSpace::FujifilmFLog2, 0.3910),
            (LutSpace::NikonNLog, 0.3637),
            (LutSpace::AcesCct, 0.4135),
            (LutSpace::DavinciIntermediate, 0.3360),
        ] {
            let got = space.curve().encode(0.18);
            assert!((got - code).abs() < 2e-4, "{space:?}: {got}, not {code}");
        }
    }

    #[test]
    fn every_curve_rises_without_a_step_and_decodes_what_it_encodes() {
        for space in LutSpace::ALL {
            let curve = space.curve();
            let mut before = curve.encode(0.0);
            for i in 1..=4000 {
                let light = (f64::from(i) / 4000.0).powi(3) * 8.0;
                let code = curve.encode(light);
                assert!(code >= before - 1e-4, "{space:?} falls at {light}");
                assert!(code - before < 0.02, "{space:?} steps at {light}");
                let back = curve.decode(code);
                assert!(
                    (back - light).abs() < 2e-4 * light.max(1.0),
                    "{space:?}: {light} comes back as {back}"
                );
                before = code;
            }
        }
    }

    #[test]
    fn a_cube_file_keeps_its_title_domain_and_colors() {
        let text = format!(
            "\u{feff}# made by hand\r\nTITLE \"Teal  & orange\"\r\nDOMAIN_MIN 0 0 0\r\nDOMAIN_MAX 2.0 2.0 2.0\r\n{}",
            identity(3).replace('\n', "\r\n")
        );
        let file = parse_cube(&text).unwrap();
        assert_eq!(file.title.as_deref(), Some("Teal  & orange"));
        assert_eq!(file.domain.max, [2.0; 3]);
        assert_eq!(size_of_lut(&file.samples), Some(3));
        assert_eq!(samples_of(&file)[3..6], [0.5, 0.0, 0.0], "red moves first");
    }

    #[test]
    fn a_file_prism_cannot_use_says_why() {
        let refused = |text: &str| parse_cube(text).unwrap_err();
        assert_eq!(
            refused("LUT_1D_SIZE 2\n0 0 0\n1 1 1"),
            CubeError::OneDimensional
        );
        assert_eq!(refused("0 0 0\n"), CubeError::NoSize);
        assert_eq!(
            refused("LUT_3D_SIZE 1\n0 0 0"),
            CubeError::SizeOutOfRange(1)
        );
        assert_eq!(
            refused("LUT_3D_SIZE 2\n0 0 0\n"),
            CubeError::WrongNumberOfColors { got: 1, wanted: 8 }
        );
        assert_eq!(
            refused("LUT_3D_SIZE 2\n0 0\n"),
            CubeError::UnreadableLine(2)
        );
        assert_eq!(
            refused("LUT_3D_SIZE 2\n0 0 nan\n"),
            CubeError::UnreadableLine(2)
        );
        assert_eq!(
            refused(&format!("DOMAIN_MAX 0 1 1\n{}", identity(2))),
            CubeError::EmptyDomain
        );
    }

    #[test]
    fn a_cube_larger_than_the_gpu_keeps_is_resampled_to_the_largest_kept() {
        let file = parse_cube(&identity(72)).unwrap();
        assert_eq!(size_of_lut(&file.samples), Some(LARGEST_LUT_SIZE));
        let last = (LARGEST_LUT_SIZE - 1) as f32;
        for (i, rgb) in samples_of(&file).chunks(3).enumerate().step_by(977) {
            let n = LARGEST_LUT_SIZE;
            let wanted = [i % n, i / n % n, i / (n * n)].map(|v| v as f32 / last);
            for c in 0..3 {
                assert!((rgb[c] - wanted[c]).abs() < 1e-5, "{rgb:?}, not {wanted:?}");
            }
        }
    }
}
