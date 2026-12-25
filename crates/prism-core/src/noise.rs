use crate::geom::Size;
use crate::parallel::for_each_row_in_parallel;
use std::ops::Range;

const CHANNELS: usize = 3;
const BLOCK_SIDE: usize = 64;
const BASE_ISO: f32 = 100.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct NoiseModel {
    pub shot_gain: [f32; CHANNELS],
    pub read_variance: [f32; CHANNELS],
}

impl NoiseModel {
    const CLEANEST_MEASURABLE: NoiseModel = NoiseModel {
        shot_gain: [2e-5; CHANNELS],
        read_variance: [2.5e-7; CHANNELS],
    };
    const NOISIEST_BELIEVABLE: NoiseModel = NoiseModel {
        shot_gain: [2e-2; CHANNELS],
        read_variance: [1e-3; CHANNELS],
    };

    pub fn from_dng_noise_profile(values: &[f64]) -> Option<Self> {
        let usable = values
            .iter()
            .all(|v| v.is_finite() && *v >= 0.0 && *v < 1.0);
        let (pairs, trailing) = values.as_chunks::<2>();
        if !trailing.is_empty() {
            return None;
        }
        let of_channel: [[f64; 2]; CHANNELS] = match pairs {
            [all] => [*all; CHANNELS],
            [r, g, b] => [*r, *g, *b],
            [r, g1, g2, b] => [*r, std::array::from_fn(|i| (g1[i] + g2[i]) * 0.5), *b],
            _ => return None,
        };
        let any_noise = of_channel.iter().all(|[shot, read]| shot + read > 0.0);
        (usable && any_noise).then(|| Self {
            shot_gain: of_channel.map(|[shot, _]| shot as f32),
            read_variance: of_channel.map(|[_, read]| read as f32),
        })
    }

    pub fn of_a_typical_sensor_at_base_iso() -> Self {
        Self::typical_at_iso(BASE_ISO)
    }

    pub fn typical_at_iso(iso: f32) -> Self {
        const SHOT_GAIN_AT_BASE_ISO: f32 = 3e-5;
        const READ_VARIANCE_AT_BASE_ISO: f32 = 1e-7;
        const LARGEST_BELIEVABLE_PUSH: f32 = 1024.0;
        let push = (iso / BASE_ISO).clamp(1.0, LARGEST_BELIEVABLE_PUSH);
        Self {
            shot_gain: [SHOT_GAIN_AT_BASE_ISO * push; CHANNELS],
            read_variance: [READ_VARIANCE_AT_BASE_ISO * push.powf(1.5); CHANNELS],
        }
    }

    pub(crate) fn averaged_over(self, samples_per_channel: [f32; CHANNELS]) -> Self {
        assert!(
            samples_per_channel.iter().all(|n| *n >= 1.0),
            "an average holds at least one sample of each channel: {samples_per_channel:?}"
        );
        Self {
            shot_gain: std::array::from_fn(|c| self.shot_gain[c] / samples_per_channel[c]),
            read_variance: std::array::from_fn(|c| self.read_variance[c] / samples_per_channel[c]),
        }
    }

    pub(crate) fn no_noisier_than_an_iso_allows(self, iso: f32) -> Self {
        const NOISIEST_SENSOR_OVER_TYPICAL: f32 = 4.0;
        let typical = Self::typical_at_iso(iso);
        let capped =
            |measured: f32, typical: f32| measured.min(typical * NOISIEST_SENSOR_OVER_TYPICAL);
        Self {
            shot_gain: std::array::from_fn(|c| capped(self.shot_gain[c], typical.shot_gain[c])),
            read_variance: std::array::from_fn(|c| {
                capped(self.read_variance[c], typical.read_variance[c])
            }),
        }
    }

    fn kept_believable(self) -> Self {
        let (least, most) = (Self::CLEANEST_MEASURABLE, Self::NOISIEST_BELIEVABLE);
        Self {
            shot_gain: std::array::from_fn(|c| {
                self.shot_gain[c].clamp(least.shot_gain[c], most.shot_gain[c])
            }),
            read_variance: std::array::from_fn(|c| {
                self.read_variance[c].clamp(least.read_variance[c], most.read_variance[c])
            }),
        }
    }
}

pub(crate) struct MeasuredPixels<'a> {
    pub size: Size,
    pub same_colour_step: usize,
    pub block: &'a (dyn Fn(Range<usize>, Range<usize>) -> Vec<[f32; CHANNELS]> + Sync),
    pub channel_is_sampled: &'a (dyn Fn(usize, usize, usize) -> bool + Sync),
}

#[derive(Clone, Copy, Default)]
struct BlockChannel {
    mean: f32,
    variance: Option<f32>,
}

impl MeasuredPixels<'_> {
    pub(crate) fn noise(&self) -> Option<NoiseModel> {
        let blocks = self.measured_blocks();
        let fits: [Option<NoiseLine>; CHANNELS] = std::array::from_fn(|c| {
            NoiseLine::under(
                blocks
                    .iter()
                    .filter_map(|b| Some((b[c].mean, b[c].variance?)))
                    .collect(),
            )
        });
        let any = fits[1].or(fits[0]).or(fits[2])?;
        let lines = fits.map(|f| f.unwrap_or(any));
        Some(
            NoiseModel {
                shot_gain: lines.map(|l| l.slope),
                read_variance: lines.map(|l| l.intercept),
            }
            .kept_believable(),
        )
    }

    fn measured_blocks(&self) -> Vec<[BlockChannel; CHANNELS]> {
        const MOST_BLOCKS_PER_AXIS: usize = 32;
        let [w, h] = [self.size.w as usize, self.size.h as usize];
        let count = |len: usize| (len / BLOCK_SIDE).min(MOST_BLOCKS_PER_AXIS);
        let (across, down) = (count(w), count(h));
        let start = |i: usize, n: usize, len: usize| (len - BLOCK_SIDE) * i / (n - 1).max(1);
        let mut blocks = vec![[BlockChannel::default(); CHANNELS]; across * down];
        if blocks.is_empty() {
            return blocks;
        }
        let rows = blocks.chunks_mut(across).collect();
        for_each_row_in_parallel(
            rows,
            across * BLOCK_SIDE * BLOCK_SIDE,
            |row, out: &mut [_]| {
                let y = start(row, down, h);
                for (i, measured) in out.iter_mut().enumerate() {
                    *measured = self.measured_block(start(i, across, w), y);
                }
            },
        );
        blocks
    }

    fn measured_block(&self, x0: usize, y0: usize) -> [BlockChannel; CHANNELS] {
        const TOO_NEAR_CLIPPING: f32 = 0.9;
        const VARIANCE_GAIN_OF_A_THIRD_DIFFERENCE: f32 = 20.0;
        const FEWEST_SAMPLES: u32 = 128;
        let pixels = (self.block)(x0..x0 + BLOCK_SIDE, y0..y0 + BLOCK_SIDE);
        let step = self.same_colour_step;
        std::array::from_fn(|c| {
            let (mut sum, mut squares, mut n) = (0.0f32, 0.0f32, 0u32);
            for y in 0..BLOCK_SIDE {
                let row = &pixels[y * BLOCK_SIDE..][..BLOCK_SIDE];
                for x in 0..BLOCK_SIDE - 3 * step {
                    if !(self.channel_is_sampled)(x0 + x, y0 + y, c) {
                        continue;
                    }
                    let run: [f32; 4] = std::array::from_fn(|i| row[x + i * step][c]);
                    let largest = run.into_iter().fold(f32::MIN, f32::max);
                    if largest > TOO_NEAR_CLIPPING {
                        return BlockChannel::default();
                    }
                    sum += run.iter().sum::<f32>() / run.len() as f32;
                    squares += (run[3] - run[0] + 3.0 * (run[1] - run[2])).powi(2);
                    n += 1;
                }
            }
            let variance = squares / (n.max(1) as f32 * VARIANCE_GAIN_OF_A_THIRD_DIFFERENCE);
            BlockChannel {
                mean: sum / n.max(1) as f32,
                variance: (n >= FEWEST_SAMPLES && variance.is_finite()).then_some(variance),
            }
        })
    }
}

#[derive(Clone, Copy, Debug)]
struct NoiseLine {
    slope: f32,
    intercept: f32,
}

impl NoiseLine {
    fn under(mut blocks: Vec<(f32, f32)>) -> Option<Self> {
        const BLOCKS_PER_GROUP: usize = 32;
        const FEWEST_BLOCKS: usize = 4;
        const FLAT_BLOCK_RANK: f32 = 0.1;
        const LOW_RANK_UNDERESTIMATES_BY: f32 = 0.92;
        const SMALLEST_VARIANCE: f32 = 1e-12;
        if blocks.len() < FEWEST_BLOCKS {
            return None;
        }
        blocks.sort_by(|a, b| a.0.total_cmp(&b.0));
        let flattest: Vec<(f32, f32)> = blocks
            .chunks_mut(BLOCKS_PER_GROUP)
            .filter(|group| group.len() >= FEWEST_BLOCKS)
            .map(|group| {
                group.sort_by(|a, b| a.1.total_cmp(&b.1));
                let (mean, variance) = group[(group.len() as f32 * FLAT_BLOCK_RANK) as usize];
                let unbiased = variance / LOW_RANK_UNDERESTIMATES_BY;
                (mean.max(0.0), unbiased.max(SMALLEST_VARIANCE))
            })
            .collect();
        Some(Self::through_with_nonnegative_terms(&flattest))
    }

    fn through_with_nonnegative_terms(points: &[(f32, f32)]) -> Self {
        let (mut sw, mut swx, mut swy, mut swxx, mut swxy) = (0.0f64, 0.0, 0.0, 0.0, 0.0);
        for (x, y) in points {
            let (x, y) = (f64::from(*x), f64::from(*y));
            let weight_of_a_relative_error = 1.0 / (y * y);
            sw += weight_of_a_relative_error;
            swx += weight_of_a_relative_error * x;
            swy += weight_of_a_relative_error * y;
            swxx += weight_of_a_relative_error * x * x;
            swxy += weight_of_a_relative_error * x * y;
        }
        let flat = || Self {
            slope: 0.0,
            intercept: (swy / sw) as f32,
        };
        let through_origin = || Self {
            slope: (swxy / swxx) as f32,
            intercept: 0.0,
        };
        const SAME_BRIGHTNESS: f64 = 1e-6;
        let spread = sw * swxx - swx * swx;
        if spread <= sw * swxx * SAME_BRIGHTNESS {
            return if swxx > 0.0 { through_origin() } else { flat() };
        }
        let slope = (sw * swxy - swx * swy) / spread;
        let intercept = (swy - slope * swx) / sw;
        match (slope >= 0.0, intercept >= 0.0) {
            (true, true) => Self {
                slope: slope as f32,
                intercept: intercept as f32,
            },
            (false, _) => flat(),
            (true, false) => through_origin(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Gaussian;

    fn noisy_ramp(size: Size, noise: NoiseModel) -> Vec<[f32; 3]> {
        let mut random = Gaussian::seeded(11);
        (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, _)| {
                let light = 0.01 + 0.7 * x as f32 / size.w as f32;
                std::array::from_fn(|c| {
                    let variance = noise.shot_gain[c] * light + noise.read_variance[c];
                    light + random.draw() * variance.sqrt()
                })
            })
            .collect()
    }

    fn measured(size: Size, pixels: &[[f32; 3]]) -> Option<NoiseModel> {
        let w = size.w as usize;
        MeasuredPixels {
            size,
            same_colour_step: 1,
            block: &|xs, ys| {
                ys.flat_map(|y| pixels[y * w..][xs.clone()].to_vec())
                    .collect()
            },
            channel_is_sampled: &|_, _, _| true,
        }
        .noise()
    }

    #[test]
    fn a_noisy_ramp_is_measured_to_within_a_fifth() {
        let size = Size::new(1024, 768);
        for (shot, read) in [(4e-4, 4e-6), (4e-3, 1e-4)] {
            let truth = NoiseModel {
                shot_gain: [shot, shot * 0.5, shot * 2.0],
                read_variance: [read; 3],
            };
            let got = measured(size, &noisy_ramp(size, truth)).unwrap();
            for c in 0..3 {
                for light in [0.02f32, 0.2, 0.6] {
                    let std = |m: &NoiseModel| (m.shot_gain[c] * light + m.read_variance[c]).sqrt();
                    let ratio = std(&got) / std(&truth);
                    assert!(
                        (0.8..1.2).contains(&ratio),
                        "channel {c} at {light}: {ratio}"
                    );
                }
            }
        }
    }

    #[test]
    fn averaging_samples_divides_both_terms_of_each_channel() {
        let sensor = NoiseModel {
            shot_gain: [1e-3, 2e-3, 4e-3],
            read_variance: [1e-5, 2e-5, 4e-5],
        };
        let binned = sensor.averaged_over([1.0, 2.0, 4.0]);
        assert_eq!(binned.shot_gain, [1e-3; 3]);
        assert_eq!(binned.read_variance, [1e-5; 3]);
    }

    #[test]
    fn a_noiseless_picture_measures_as_the_cleanest_believable() {
        let size = Size::new(256, 256);
        let clean = vec![[0.3, 0.4, 0.5]; 256 * 256];
        let got = measured(size, &clean).unwrap();
        assert_eq!(
            got.read_variance,
            NoiseModel::CLEANEST_MEASURABLE.read_variance
        );
    }

    #[test]
    fn texture_mistaken_for_noise_is_bounded_by_the_iso() {
        let texture = NoiseModel {
            shot_gain: [1e-2, 1e-5, 1e-2],
            read_variance: [1e-4; 3],
        };
        let at_iso = |iso: f32| texture.no_noisier_than_an_iso_allows(iso);
        assert_eq!(at_iso(100.0).shot_gain, [1.2e-4, 1e-5, 1.2e-4]);
        assert_eq!(at_iso(1e5).shot_gain, texture.shot_gain);
    }

    #[test]
    fn a_picture_smaller_than_the_blocks_measures_nothing() {
        let size = Size::new(40, 40);
        assert!(measured(size, &vec![[0.5; 3]; 1600]).is_none());
    }

    #[test]
    fn dng_profiles_hold_one_pair_or_one_per_plane() {
        let one = NoiseModel::from_dng_noise_profile(&[2e-4, 1e-6]).unwrap();
        assert_eq!(one.shot_gain, [2e-4; 3]);
        let four =
            NoiseModel::from_dng_noise_profile(&[4e-4, 0.0, 1e-4, 2e-6, 3e-4, 4e-6, 5e-4, 1e-6])
                .unwrap();
        assert_eq!(four.shot_gain, [4e-4, 2e-4, 5e-4]);
        assert_eq!(four.read_variance, [0.0, 3e-6, 1e-6]);
        for unusable in [
            &[][..],
            &[1e-4],
            &[-1e-4, 0.0],
            &[f64::NAN, 0.0],
            &[0.0, 0.0],
        ] {
            assert!(
                NoiseModel::from_dng_noise_profile(unusable).is_none(),
                "{unusable:?}"
            );
        }
    }
}
