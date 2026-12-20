use super::{CURVE_HIST_BINS, encode_srgb_channel};
use prism_core::render::{LinearIn, Pixels};
use std::sync::OnceLock;

const LANES: usize = 64;
const CHROMA_TOO_GREY_FOR_A_HUE: f32 = 1e-4;

const LMS_OF_XYZ: [[f64; 3]; 3] = [
    [0.818_933_010_1, 0.361_866_742_4, -0.128_859_713_7],
    [0.032_984_543_6, 0.929_311_871_5, 0.036_145_638_7],
    [0.048_200_301_8, 0.264_366_269_1, 0.633_851_707_0],
];
const OKLAB_OF_LMS_CBRT: [[f32; 3]; 3] = [
    [0.210_454_26, 0.793_617_8, -0.004_072_047],
    [1.977_998_5, -2.428_592_2, 0.450_593_7],
    [0.025_904_037, 0.782_771_8, -0.808_675_77],
];

#[derive(Debug, PartialEq)]
pub(crate) struct CurveHistogram {
    pub r: Vec<f32>,
    pub g: Vec<f32>,
    pub b: Vec<f32>,
    pub luma: Vec<f32>,
    pub oklab_l: Vec<f32>,
    pub hue: Vec<f32>,
}

type Bins = [f32; CURVE_HIST_BINS];
type Lanes = [f32; LANES];

fn bin_with_out_of_range_in_end_bins(v: f32) -> usize {
    let last = (CURVE_HIST_BINS - 1) as f32;
    (v.clamp(0.0, 1.0) * last).round() as usize
}

struct SrgbBins {
    first_of_cell: [u8; Self::CELLS],
    next_bin_from: Bins,
}

impl SrgbBins {
    const OCTAVES_BELOW_ONE: u32 = 13;
    const CELLS_PER_OCTAVE: u32 = 64;
    const CELLS: usize = (Self::OCTAVES_BELOW_ONE * Self::CELLS_PER_OCTAVE) as usize + 1;
    const BITS_PER_CELL: u32 = f32::MANTISSA_DIGITS - 1 - Self::CELLS_PER_OCTAVE.ilog2();
    const LOWEST_CELL: f32 = 1.0 / (1u32 << Self::OCTAVES_BELOW_ONE) as f32;

    fn shared() -> &'static Self {
        static BUILT: OnceLock<SrgbBins> = OnceLock::new();
        BUILT.get_or_init(Self::build)
    }

    fn build() -> Self {
        let bin_of = |linear: f32| bin_with_out_of_range_in_end_bins(encode_srgb_channel(linear));
        Self {
            first_of_cell: std::array::from_fn(|cell| {
                let start = Self::LOWEST_CELL.to_bits() + ((cell as u32) << Self::BITS_PER_CELL);
                u8::try_from(bin_of(f32::from_bits(start))).expect("a bin index fits a byte")
            }),
            next_bin_from: std::array::from_fn(|bin| {
                if bin == CURVE_HIST_BINS - 1 {
                    return f32::INFINITY;
                }
                let (mut within, mut past) = (0.0f32.to_bits(), 1.0f32.to_bits());
                while past - within > 1 {
                    let middle = within + (past - within) / 2;
                    if bin_of(f32::from_bits(middle)) > bin {
                        past = middle;
                    } else {
                        within = middle;
                    }
                }
                f32::from_bits(past)
            }),
        }
    }

    fn bin(&self, linear: f32) -> usize {
        let v = linear.clamp(Self::LOWEST_CELL, 1.0);
        let cell = (v.to_bits() - Self::LOWEST_CELL.to_bits()) >> Self::BITS_PER_CELL;
        let mut bin = usize::from(self.first_of_cell[cell as usize]);
        while v >= self.next_bin_from[bin] {
            bin += 1;
        }
        bin
    }
}

fn fast_cbrt(v: f32) -> f32 {
    const THIRD_OF_THE_EXPONENT_BIAS_BITS: u32 = 709_958_130;
    const SMALLEST_WITHOUT_DENORMAL_CUBES: f32 = 1e-12;
    let magnitude = v.abs().max(SMALLEST_WITHOUT_DENORMAL_CUBES);
    let halley = |root: f32| {
        let cube = root * root * root;
        root * (magnitude + magnitude + cube) / (magnitude + cube + cube)
    };
    let guess = f32::from_bits(magnitude.to_bits() / 3 + THIRD_OF_THE_EXPONENT_BIAS_BITS);
    halley(halley(guess)).copysign(v)
}

fn fast_turns(y: f32, x: f32) -> f32 {
    const ATAN_ODD_POWERS: [f32; 5] = [0.999_866, -0.330_299_5, 0.180_141, -0.085_133, 0.020_835_1];
    let (long, short) = (x.abs().max(y.abs()), x.abs().min(y.abs()));
    let slope = short / long.max(f32::MIN_POSITIVE);
    let squared = slope * slope;
    let [a1, a3, a5, a7, a9] = ATAN_ODD_POWERS;
    let angle = slope * (a1 + squared * (a3 + squared * (a5 + squared * (a7 + squared * a9))));
    let from_the_x_axis = angle / std::f32::consts::TAU;
    let first_quadrant = if y.abs() > x.abs() {
        0.25 - from_the_x_axis
    } else {
        from_the_x_axis
    };
    let upper_half = if x < 0.0 {
        0.5 - first_quadrant
    } else {
        first_quadrant
    };
    if y < 0.0 {
        1.0 - upper_half
    } else {
        upper_half
    }
}

fn hue_bin(turns: f32) -> usize {
    (turns * CURVE_HIST_BINS as f32) as usize % CURVE_HIST_BINS
}

fn weighted_sum(weights: [f32; 3], of: [&Lanes; 3]) -> Lanes {
    std::array::from_fn(|i| weights[0] * of[0][i] + weights[1] * of[1][i] + weights[2] * of[2][i])
}

fn lms_of_linear(xyz_of_linear: [[f64; 3]; 3]) -> [[f32; 3]; 3] {
    LMS_OF_XYZ.map(|row| {
        std::array::from_fn(|c| (0..3).map(|k| row[k] * xyz_of_linear[k][c]).sum::<f64>() as f32)
    })
}

struct PixelLanes {
    rgb: [Lanes; 3],
    weight: Lanes,
}

impl PixelLanes {
    const WEIGHING_NOTHING: Self = Self {
        rgb: [[0.0; LANES]; 3],
        weight: [0.0; LANES],
    };

    fn counting_only_finite_pixels(pixels: &[[f32; 4]], weight_of: impl Fn(usize) -> f32) -> Self {
        let mut lanes = Self::WEIGHING_NOTHING;
        for (lane, &[r, g, b, _]) in pixels.iter().enumerate() {
            let weight = weight_of(lane);
            if weight > 0.0 && weight.is_finite() && r.is_finite() && g.is_finite() && b.is_finite()
            {
                lanes.rgb[0][lane] = r;
                lanes.rgb[1][lane] = g;
                lanes.rgb[2][lane] = b;
                lanes.weight[lane] = weight.min(1.0);
            }
        }
        lanes
    }
}

struct Tally {
    rgb: [Bins; 3],
    luma: Bins,
    oklab_l: Bins,
    hue: Bins,
}

impl Tally {
    fn count(&mut self, lanes: &PixelLanes, luma_of_linear: [f32; 3], lms: &[[f32; 3]; 3]) {
        let srgb = SrgbBins::shared();
        let linear = lanes.rgb.each_ref();
        let weight = &lanes.weight;
        let luma = weighted_sum(luma_of_linear, linear);
        let roots = lms.map(|row| weighted_sum(row, linear).map(fast_cbrt));
        let [l, a, b] = OKLAB_OF_LMS_CBRT.map(|row| weighted_sum(row, roots.each_ref()));
        let chroma: Lanes = std::array::from_fn(|i| (a[i] * a[i] + b[i] * b[i]).sqrt());
        let turns: Lanes = std::array::from_fn(|i| fast_turns(b[i], a[i]));
        for i in 0..LANES {
            for (bins, channel) in self.rgb.iter_mut().zip(linear) {
                bins[srgb.bin(channel[i])] += weight[i];
            }
            self.luma[srgb.bin(luma[i])] += weight[i];
            self.oklab_l[bin_with_out_of_range_in_end_bins(l[i])] += weight[i];
            if chroma[i] > CHROMA_TOO_GREY_FOR_A_HUE {
                self.hue[hue_bin(turns[i])] += chroma[i] * weight[i];
            }
        }
    }
}

fn scaled_to_its_tallest_bin(bins: Bins) -> Vec<f32> {
    let tallest = bins.iter().copied().fold(0.0f32, f32::max);
    if tallest > 0.0 {
        bins.map(|v| v / tallest).to_vec()
    } else {
        bins.to_vec()
    }
}

pub(crate) fn compute_curve_histogram(
    linear: &Pixels<LinearIn>,
    weights: Option<&[f32]>,
) -> CurveHistogram {
    let xyz_of_linear = linear.space.0.to_xyz().0;
    let luma_of_linear = xyz_of_linear[1].map(|w| w as f32);
    let lms = lms_of_linear(xyz_of_linear);
    let empty: Bins = [0.0; CURVE_HIST_BINS];
    let mut tally = Tally {
        rgb: [empty; 3],
        luma: empty,
        oklab_l: empty,
        hue: empty,
    };
    for (chunk, pixels) in linear.data.chunks(LANES).enumerate() {
        let weight_of = |lane: usize| {
            weights.map_or(1.0, |of_pixel| {
                of_pixel.get(chunk * LANES + lane).copied().unwrap_or(0.0)
            })
        };
        let lanes = PixelLanes::counting_only_finite_pixels(pixels, weight_of);
        tally.count(&lanes, luma_of_linear, &lms);
    }
    let [r, g, b] = tally.rgb.map(scaled_to_its_tallest_bin);
    CurveHistogram {
        r,
        g,
        b,
        luma: scaled_to_its_tallest_bin(tally.luma),
        oklab_l: scaled_to_its_tallest_bin(tally.oklab_l),
        hue: scaled_to_its_tallest_bin(tally.hue),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BRIGHTEST_TESTED: f32 = 1.5;

    #[test]
    fn every_linear_value_lands_in_the_bin_its_srgb_encoding_rounds_to() {
        const STEPS: u32 = 200_000;
        let bins = SrgbBins::shared();
        for step in 0..=STEPS {
            let v = step as f32 / STEPS as f32 * BRIGHTEST_TESTED - 0.1;
            let expected = bin_with_out_of_range_in_end_bins(encode_srgb_channel(v));
            assert_eq!(bins.bin(v), expected, "linear {v}");
        }
    }

    #[test]
    fn the_fast_cube_root_is_within_a_millionth_of_the_exact_one() {
        for step in -4000..4000 {
            let v = step as f32 / 2000.0;
            let exact = v.cbrt();
            let off = (fast_cbrt(v) - exact).abs();
            assert!(
                off <= 1e-6 * exact.abs() + 1.1e-4 * f32::from(v == 0.0),
                "{v}"
            );
        }
    }

    #[test]
    fn the_fast_hue_is_within_a_hundredth_of_a_bin_of_the_exact_one() {
        const ANGLES: u32 = 7200;
        for step in 0..ANGLES {
            let exact = step as f32 / ANGLES as f32;
            let (sin, cos) = (exact * std::f32::consts::TAU).sin_cos();
            let off = (fast_turns(sin * 0.2, cos * 0.2) - exact).abs();
            let around = off.min(1.0 - off);
            assert!(around * CURVE_HIST_BINS as f32 <= 0.01, "{exact} turns");
        }
    }

    #[test]
    fn pixels_weighing_nothing_or_not_finite_count_nowhere() {
        let space = LinearIn(prism_core::WorkingSpace {
            primaries: prism_core::Primaries::REC709,
        });
        let pixels = Pixels {
            size: prism_core::Size::new(3, 1),
            data: vec![
                [0.5, 0.5, 0.5, 1.0],
                [1.0, 0.0, 0.0, 1.0],
                [f32::NAN, 0.2, 0.2, 1.0],
            ],
            space,
        };
        let counted = compute_curve_histogram(&pixels, Some(&[1.0, 0.0, 1.0]));
        let grey = bin_with_out_of_range_in_end_bins(encode_srgb_channel(0.5));
        for (bin, &height) in counted.r.iter().enumerate() {
            assert_eq!(height, f32::from(bin == grey), "bin {bin}");
        }
        assert!(counted.hue.iter().all(|&v| v == 0.0), "grey has no hue");
    }
}
