use super::{COLOURS, ReadRow, SensorFrame};
use crate::parallel::for_each_row_in_parallel;

const CLIPPED_SHARE_OF_LIMIT: f32 = 0.985;
const NOMINAL_WHITE: f32 = 1.0;
const NEARLY_WHITE: f32 = 0.985;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct ClipLimits([Option<f32>; COLOURS]);

impl ClipLimits {
    pub(super) fn found_in(frame: &SensorFrame, read_row: ReadRow) -> Self {
        LevelHistogram::of(frame, read_row).limits(frame.converter_ceiling)
    }

    pub(super) fn any(&self) -> bool {
        self.0.iter().any(Option::is_some)
    }

    pub(super) fn clipped_from(&self) -> [f32; COLOURS] {
        self.0
            .map(|limit| limit.map_or(f32::INFINITY, |level| level * CLIPPED_SHARE_OF_LIMIT))
    }

    pub(super) fn needs_proof_from_other_colours(&self, colour: usize) -> bool {
        let below_white = |limit: &f32| *limit < NEARLY_WHITE;
        let Some(limit) = self.0[colour].filter(below_white) else {
            return false;
        };
        let agreeing = self.0.iter().flatten();
        agreeing.filter(|other| same_limit(limit, **other)).count() < 2
    }

    pub(super) fn without(mut self, colour: usize) -> Self {
        self.0[colour] = None;
        self
    }
}

fn same_limit(a: f32, b: f32) -> bool {
    const LARGEST_DIFFERENCE: f32 = 0.01;
    (a - b).abs() <= LARGEST_DIFFERENCE * a.max(b)
}

#[derive(Clone)]
struct LevelHistogram {
    samples: u64,
    counts: Vec<[u32; COLOURS]>,
}

impl LevelHistogram {
    const LOWEST: f32 = 0.5;
    const HIGHEST: f32 = 2.0;
    const BINS_PER_UNIT: f32 = 512.0;
    const BINS: usize = ((Self::HIGHEST - Self::LOWEST) * Self::BINS_PER_UNIT) as usize + 1;
    const BIN_OF_ALL_HIGHER_LEVELS: usize = Self::BINS - 1;

    const EVERY_ROW_UP_TO_SAMPLES: usize = 8_000_000;
    const ONE_ROW_BAND_IN: usize = 4;

    fn reads_row(frame: &SensorFrame, y: usize) -> bool {
        let samples = frame.samples_per_row() * frame.size.h as usize;
        samples <= Self::EVERY_ROW_UP_TO_SAMPLES
            || (y / frame.layout.period()).is_multiple_of(Self::ONE_ROW_BAND_IN)
    }

    fn of(frame: &SensorFrame, read_row: ReadRow) -> Self {
        const ROWS_PER_BAND: usize = 64;
        let empty = Self {
            samples: 0,
            counts: vec![[0; COLOURS]; Self::BINS],
        };
        let rows = frame.size.h as usize;
        let mut bands = vec![empty.clone(); rows.div_ceil(ROWS_PER_BAND)];
        let per_pixel = frame.layout.samples_per_pixel();
        let samples_per_row = frame.samples_per_row();
        for_each_row_in_parallel(
            bands.iter_mut().collect(),
            samples_per_row * ROWS_PER_BAND,
            |band, histogram: &mut Self| {
                let mut levels = vec![0.0; samples_per_row];
                let first = band * ROWS_PER_BAND;
                let band_rows = first..(first + ROWS_PER_BAND).min(rows);
                for y in band_rows.filter(|y| Self::reads_row(frame, *y)) {
                    read_row(y, &mut levels);
                    histogram.samples += samples_per_row as u64;
                    for (i, level) in levels.iter().enumerate() {
                        if *level >= Self::LOWEST {
                            let (x, plane) = (i / per_pixel, i % per_pixel);
                            histogram.count(*level, frame.layout.colour(x, y, plane));
                        }
                    }
                }
            },
        );
        bands.into_iter().fold(empty, |mut total, band| {
            total.samples += band.samples;
            for (sum, part) in total.counts.iter_mut().zip(band.counts) {
                sum.iter_mut().zip(part).for_each(|(s, n)| *s += n);
            }
            total
        })
    }

    fn count(&mut self, level: f32, colour: usize) {
        let bin = ((level - Self::LOWEST) * Self::BINS_PER_UNIT) as usize;
        self.counts[bin.min(Self::BINS - 1)][colour] += 1;
    }

    fn level_of(bin: usize) -> f32 {
        Self::LOWEST + bin as f32 / Self::BINS_PER_UNIT
    }

    fn count_in(&self, bin: usize, colour: usize) -> u64 {
        u64::from(self.counts[bin][colour])
    }

    fn most_strays(&self) -> u64 {
        const STRAY_SHARE: u64 = 1_000_000;
        self.samples / STRAY_SHARE
    }

    fn limits(&self, converter_ceiling: Option<f32>) -> ClipLimits {
        let piles: [Option<f32>; COLOURS] = std::array::from_fn(|c| self.pile_up(c));
        let shared = piles.iter().flatten().copied().reduce(f32::min);
        ClipLimits(std::array::from_fn(|c| {
            piles[c].or_else(|| {
                let brightest = self.brightest(c)?;
                shared
                    .filter(|limit| brightest <= *limit || same_limit(brightest, *limit))
                    .or_else(|| limit_reached_without_a_pile(brightest, converter_ceiling))
            })
        }))
    }

    fn brightest(&self, colour: usize) -> Option<f32> {
        let mut above = 0;
        (0..Self::BINS)
            .rev()
            .find(|bin| {
                above += self.count_in(*bin, colour);
                above > self.most_strays()
            })
            .map(Self::level_of)
    }

    fn pile_up(&self, colour: usize) -> Option<f32> {
        const LOWEST_READOUT_SHARE: f32 = 0.97;
        const SMALLEST_READOUT_SHARE: u64 = 10;
        const FEWEST_SAMPLES_OF_A_READOUT: u64 = 64;
        let (top, samples) = self.highest_pile(colour)?;
        let lowest = Self::level_of(top) * LOWEST_READOUT_SHARE;
        let fewest = FEWEST_SAMPLES_OF_A_READOUT.max(samples / SMALLEST_READOUT_SHARE);
        (0..=top)
            .rev()
            .take_while(|bin| Self::level_of(*bin) >= lowest)
            .filter(|bin| {
                self.pile_ending_at(*bin, colour)
                    .is_some_and(|pile| pile >= fewest)
            })
            .last()
            .or(Some(top))
            .map(Self::level_of)
    }

    fn highest_pile(&self, colour: usize) -> Option<(usize, u64)> {
        const PILE_OVER_STRAYS: u64 = 100;
        const FEWEST_SAMPLES_BELOW_WHITE: u64 = 64;
        const FEWEST_OVER_STRAYS_BELOW_WHITE: u64 = 16;
        const FEWEST_OVER_STRAYS: u64 = 4;
        let most_strays = self.most_strays();
        let fewest_in_a_pile = |level: f32| match level < NEARLY_WHITE {
            true => FEWEST_SAMPLES_BELOW_WHITE.max(most_strays * FEWEST_OVER_STRAYS_BELOW_WHITE),
            false => most_strays * FEWEST_OVER_STRAYS,
        };
        let mut strays = self.count_in(Self::BIN_OF_ALL_HIGHER_LEVELS, colour);
        for top in (0..Self::BIN_OF_ALL_HIGHER_LEVELS).rev() {
            let count = self.count_in(top, colour);
            let top_is_no_stray = strays + count > most_strays;
            let pile = self
                .pile_ending_at(top, colour)
                .filter(|pile| top_is_no_stray && *pile >= fewest_in_a_pile(Self::level_of(top)))
                .filter(|pile| strays <= most_strays.max(pile / PILE_OVER_STRAYS));
            if let Some(pile) = pile {
                return Some((top, pile));
            }
            strays += count;
        }
        None
    }

    fn pile_ending_at(&self, top: usize, colour: usize) -> Option<u64> {
        const PILE_BINS: usize = 3;
        const BINS_COMPARED_BELOW: usize = 16;
        const PILE_OVER_BELOW: u64 = 4;
        let from = (top + 1).checked_sub(PILE_BINS)?;
        let below = from.checked_sub(BINS_COMPARED_BELOW)?..from;
        let samples_in =
            |bins: std::ops::Range<usize>| bins.map(|bin| self.count_in(bin, colour)).sum::<u64>();
        let as_many_bins_below = samples_in(below) * PILE_BINS as u64 / BINS_COMPARED_BELOW as u64;
        let pile = samples_in(from..top + 1);
        (pile > as_many_bins_below * PILE_OVER_BELOW).then_some(pile)
    }
}

fn limit_reached_without_a_pile(brightest: f32, converter_ceiling: Option<f32>) -> Option<f32> {
    const STILL_NOMINAL_UP_TO: f32 = 1.02;
    if (NEARLY_WHITE..=STILL_NOMINAL_UP_TO).contains(&brightest) {
        return Some(NOMINAL_WHITE);
    }
    converter_ceiling.filter(|ceiling| {
        *ceiling >= NOMINAL_WHITE && brightest >= *ceiling * CLIPPED_SHARE_OF_LIMIT
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Cells, SiteLayout};
    use super::*;
    use crate::geom::Size;

    const PIXELS: usize = 512;
    const ROWS: usize = 64;

    fn frame(converter_ceiling: Option<f32>) -> SensorFrame {
        SensorFrame {
            size: Size::new(PIXELS as u32, ROWS as u32),
            layout: SiteLayout::ThreePlanes,
            balance: [1.0; COLOURS],
            shading: [None, None, None],
            converter_ceiling,
        }
    }

    fn proven(
        ceiling: Option<f32>,
        light: impl Fn(usize, usize, usize) -> f32 + Sync,
    ) -> ClipLimits {
        let frame = frame(ceiling);
        let read_row = |y: usize, row: &mut [f32]| {
            for (i, v) in row.iter_mut().enumerate() {
                *v = light(i / COLOURS, y, i % COLOURS);
            }
        };
        let found = ClipLimits::found_in(&frame, &read_row);
        Cells::measured_with_proven_limits(&frame.light_rows(), &read_row, found).0
    }

    fn brightening(x: usize, up_to: f32) -> f32 {
        up_to * x as f32 / PIXELS as f32
    }

    #[track_caller]
    fn assert_limit(found: Option<f32>, expected: f32) {
        let level = found.unwrap_or_else(|| panic!("no limit, expected {expected}"));
        assert!(
            (level / expected - 1.0).abs() < 0.01,
            "{level} vs {expected}"
        );
    }

    #[test]
    fn stray_samples_above_a_limit_do_not_hide_it() {
        let limits = proven(None, |x, y, _| {
            let stray = x == PIXELS - 1 && y.is_multiple_of(8);
            if stray {
                1.085
            } else {
                brightening(x, 2.0).min(1.068)
            }
        });
        limits
            .0
            .iter()
            .for_each(|limit| assert_limit(*limit, 1.068));
    }

    #[test]
    fn a_limit_far_below_or_above_the_declared_white_is_found() {
        for clips_at in [0.76, 0.88, 1.395] {
            let limits = proven(None, |x, _, _| brightening(x, 1.8).min(clips_at));
            limits
                .0
                .iter()
                .for_each(|limit| assert_limit(*limit, clips_at));
        }
    }

    #[test]
    fn the_lower_of_two_readouts_that_clip_apart_sets_the_limit() {
        let limits = proven(None, |x, y, _| {
            let clips_at = if y.is_multiple_of(2) { 0.932 } else { 0.91 };
            brightening(x, 1.8).min(clips_at)
        });
        limits.0.iter().for_each(|limit| assert_limit(*limit, 0.91));
    }

    #[test]
    fn one_colour_stuck_below_white_is_clipped_when_the_others_keep_changing() {
        let limits = proven(None, |x, _, colour| match colour {
            1 => brightening(x, 1.6).min(0.8),
            _ => brightening(x, 0.7),
        });
        assert_limit(limits.0[1], 0.8);
    }

    #[test]
    fn an_even_wall_below_white_is_not_clipped() {
        let limits = proven(None, |x, _, colour| match x < PIXELS / 2 {
            true => brightening(x, 0.6),
            false => [0.6, 0.8, 0.7][colour],
        });
        assert_eq!(limits, ClipLimits([None; COLOURS]));
    }

    #[test]
    fn a_colour_without_a_pile_of_its_own_shares_the_limit_of_another() {
        let limits = proven(None, |x, _, colour| match colour {
            1 => brightening(x, 2.0).min(1.068),
            _ => brightening(x, 1.05),
        });
        limits
            .0
            .iter()
            .for_each(|limit| assert_limit(*limit, 1.068));
    }

    #[test]
    fn a_few_samples_at_the_ceiling_of_the_converter_are_clipped() {
        let light = |x: usize, _: usize, _: usize| brightening(x, 1.07);
        let limits = proven(Some(1.069), light);
        limits
            .0
            .iter()
            .for_each(|limit| assert_limit(*limit, 1.069));
        assert!(!proven(None, light).any(), "floats have no ceiling");
        assert!(!proven(Some(1.3), light).any(), "far from the ceiling");
    }
}
