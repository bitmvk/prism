use crate::geom::Size;
use crate::io::{Cfa, GainMap, GainRows};
use crate::util::{fill_rows_in_parallel, for_each_row_in_parallel};
use std::sync::Arc;

const COLOURS: usize = 3;
const SAMPLES_SKIPPED_TOGETHER: usize = 64;
const NEUTRAL_SHARES: [f32; COLOURS] = [1.0 / COLOURS as f32; COLOURS];

#[derive(Clone, Debug)]
pub(super) enum SiteLayout {
    Mosaic(Cfa),
    ThreePlanes,
}

impl SiteLayout {
    fn samples_per_pixel(&self) -> usize {
        match self {
            SiteLayout::Mosaic(_) => 1,
            SiteLayout::ThreePlanes => COLOURS,
        }
    }

    fn colour(&self, x: usize, y: usize, plane: usize) -> usize {
        match self {
            SiteLayout::Mosaic(cfa) => cfa.color_at(x as u32, y as u32).min(2) as usize,
            SiteLayout::ThreePlanes => plane,
        }
    }

    fn colours_of_one_period_along_row(&self, y: usize) -> Vec<usize> {
        match self {
            SiteLayout::Mosaic(cfa) => (0..cfa.width as usize)
                .map(|x| self.colour(x, y, 0))
                .collect(),
            SiteLayout::ThreePlanes => (0..COLOURS).collect(),
        }
    }

    fn period(&self) -> usize {
        match self {
            SiteLayout::Mosaic(cfa) => super::lcm(cfa.width, cfa.height) as usize,
            SiteLayout::ThreePlanes => 1,
        }
    }

    fn radius_reaching_every_colour(&self) -> usize {
        match self.period() {
            1 => 0,
            2 => 1,
            _ => 2,
        }
    }
}

#[derive(Clone, Debug)]
pub(super) struct SensorFrame {
    pub size: Size,
    pub layout: SiteLayout,
    pub balance: [f32; COLOURS],
    pub shading: [Option<Arc<GainMap>>; COLOURS],
}

impl SensorFrame {
    fn light_per_level(&self, x: usize, y: usize, colour: usize) -> f32 {
        let gain = self.shading[colour]
            .as_ref()
            .map_or(1.0, |map| map.gain_at(x as u32, y as u32, self.size));
        gain * self.balance[colour]
    }

    fn samples_per_row(&self) -> usize {
        self.size.w as usize * self.layout.samples_per_pixel()
    }

    fn light_rows(&self) -> LightRows<'_> {
        let mut maps: Vec<&Arc<GainMap>> = Vec::new();
        let map_of_colour = std::array::from_fn(|c| {
            let map = self.shading[c].as_ref()?;
            let known = maps.iter().position(|known| Arc::ptr_eq(known, map));
            Some(known.unwrap_or_else(|| {
                maps.push(map);
                maps.len() - 1
            }))
        });
        let rows_of = |map: &&Arc<GainMap>| GainRows::of(Arc::clone(map), self.size);
        LightRows {
            frame: self,
            gains: maps.iter().map(rows_of).collect(),
            map_of_colour,
        }
    }
}

struct LightRows<'a> {
    frame: &'a SensorFrame,
    gains: Vec<GainRows>,
    map_of_colour: [Option<usize>; COLOURS],
}

impl LightRows<'_> {
    fn scratch(&self) -> Vec<f32> {
        vec![0.0; self.gains.len() * self.frame.size.w as usize]
    }

    fn fill(&self, y: usize, colours: &[usize], scratch: &mut [f32], light_per_level: &mut [f32]) {
        let width = self.frame.size.w as usize;
        for (map, gains) in self.gains.iter().zip(scratch.chunks_mut(width)) {
            map.fill(0, y, gains);
        }
        let per_pixel = self.frame.layout.samples_per_pixel();
        let samples = light_per_level.iter_mut().zip(colours.iter().cycle());
        for (i, (light, &colour)) in samples.enumerate() {
            let gain =
                self.map_of_colour[colour].map_or(1.0, |map| scratch[map * width + i / per_pixel]);
            *light = gain * self.frame.balance[colour];
        }
    }

    fn repeated_down_an_unshaded_frame(&self, colour_rows: &[Vec<usize>]) -> Option<Vec<Vec<f32>>> {
        self.gains.is_empty().then(|| {
            let mut rows = vec![vec![0.0; self.frame.samples_per_row()]; colour_rows.len()];
            for (y, (row, colours)) in rows.iter_mut().zip(colour_rows).enumerate() {
                self.fill(y, colours, &mut [], row);
            }
            rows
        })
    }
}

type ReadRow<'a> = &'a (dyn Fn(usize, &mut [f32]) + Sync);

#[derive(Clone, Debug)]
pub(super) struct Highlights {
    frame: SensorFrame,
    clipped_from: [f32; COLOURS],
    opposed_ratio: [f32; COLOURS],
    shares: Option<ColourShares>,
}

#[derive(Clone, Copy, Debug, Default)]
struct LocalLight {
    light: [f32; COLOURS],
    clipped: [bool; COLOURS],
}

impl LocalLight {
    fn clipped_colours(&self) -> usize {
        self.clipped.iter().filter(|c| **c).count()
    }

    fn opposed_mean(&self, colour: usize) -> f32 {
        (self.light[(colour + 1) % COLOURS] + self.light[(colour + 2) % COLOURS]) * 0.5
    }
}

impl Highlights {
    pub(super) fn found_in(frame: SensorFrame, read_row: ReadRow) -> Option<Self> {
        let clipped_from = LevelHistogram::of(&frame, read_row).clipped_from()?;
        let cells = Cells::measured(&frame, read_row, clipped_from);
        let opposed_ratio = cells.opposed_ratios();
        let two_colours_may_clip_at_one_sample = match frame.layout {
            SiteLayout::Mosaic(_) => cells.two_colours_clip_in_neighbouring_cells(),
            SiteLayout::ThreePlanes => true,
        };
        let shares = two_colours_may_clip_at_one_sample
            .then(|| ColourShares::filled_inward(&cells, opposed_ratio));
        Some(Self {
            frame,
            clipped_from,
            opposed_ratio,
            shares,
        })
    }

    pub(super) fn rebuild_mosaic_row(
        &self,
        first_x: usize,
        y: usize,
        levels: &mut [f32],
        level_at: impl Fn(usize, usize) -> f32,
    ) {
        let lowest_clip = self
            .clipped_from
            .iter()
            .copied()
            .fold(f32::INFINITY, f32::min);
        for (block, samples) in levels.chunks_mut(SAMPLES_SKIPPED_TOGETHER).enumerate() {
            let reaches_a_clip = samples
                .iter()
                .fold(false, |any, level| any | (*level >= lowest_clip));
            if !reaches_a_clip {
                continue;
            }
            let block_x = first_x + block * SAMPLES_SKIPPED_TOGETHER;
            for (i, level) in samples.iter_mut().enumerate() {
                let x = block_x + i;
                let colour = self.frame.layout.colour(x, y, 0);
                if *level >= self.clipped_from[colour] {
                    let seen = self.light_around(x, y, colour, *level, &level_at);
                    *level = self.rebuilt(x, y, colour, &seen)
                        / self.frame.light_per_level(x, y, colour);
                }
            }
        }
    }

    pub(super) fn rebuild_pixel(
        &self,
        x: usize,
        y: usize,
        balanced: [f32; COLOURS],
        light_per_level: [f32; COLOURS],
    ) -> [f32; 3] {
        let clipped =
            std::array::from_fn(|c| balanced[c] >= self.clipped_from[c] * light_per_level[c]);
        let seen = LocalLight {
            light: balanced,
            clipped,
        };
        std::array::from_fn(|c| match clipped[c] {
            true => self.rebuilt(x, y, c, &seen),
            false => balanced[c],
        })
    }

    fn light_around(
        &self,
        x: usize,
        y: usize,
        own_colour: usize,
        own_level: f32,
        level_at: &impl Fn(usize, usize) -> f32,
    ) -> LocalLight {
        let reach = self.frame.layout.radius_reaching_every_colour();
        let span =
            |at: usize, len: u32| at.saturating_sub(reach)..(at + reach + 1).min(len as usize);
        let mut seen = LocalLight::default();
        let mut counts = [0u32; COLOURS];
        for ny in span(y, self.frame.size.h) {
            for nx in span(x, self.frame.size.w) {
                let colour = self.frame.layout.colour(nx, ny, 0);
                if colour == own_colour {
                    continue;
                }
                let level = level_at(nx, ny);
                seen.light[colour] += level * self.frame.light_per_level(nx, ny, colour);
                seen.clipped[colour] |= level >= self.clipped_from[colour];
                counts[colour] += 1;
            }
        }
        for (light, count) in seen.light.iter_mut().zip(counts) {
            *light /= count.max(1) as f32;
        }
        seen.light[own_colour] = own_level * self.frame.light_per_level(x, y, own_colour);
        seen.clipped[own_colour] = true;
        seen
    }

    fn rebuilt(&self, x: usize, y: usize, colour: usize, seen: &LocalLight) -> f32 {
        const LARGEST_RECOVERY: f32 = 4.0;
        let at_least = seen.light[colour];
        let estimate = match seen.clipped_colours() {
            1 => seen.opposed_mean(colour) * self.opposed_ratio[colour],
            _ => {
                let shares = (self.shares.as_ref())
                    .expect("two clipped colours meet only where the shares were filled")
                    .at(x, y);
                brightest_consistent_light(shares, seen.light)[colour]
            }
        };
        estimate.clamp(at_least, at_least * LARGEST_RECOVERY)
    }
}

fn brightest_consistent_light(shares: [f32; COLOURS], at_least: [f32; COLOURS]) -> [f32; COLOURS] {
    const HEADROOM_OVER_NEUTRAL: f32 = 1.25;
    let brightest = at_least.iter().copied().fold(0.0, f32::max);
    let largest_total = brightest * COLOURS as f32 * HEADROOM_OVER_NEUTRAL;
    if largest_total <= 0.0 {
        return at_least;
    }
    let toward_neutral = (0..COLOURS)
        .map(|c| {
            let least_share = at_least[c] / largest_total;
            let missing = least_share - shares[c];
            if missing <= 0.0 {
                0.0
            } else {
                (missing / (NEUTRAL_SHARES[c] - shares[c])).clamp(0.0, 1.0)
            }
        })
        .fold(0.0, f32::max);
    let kept: [f32; COLOURS] =
        std::array::from_fn(|c| shares[c] + (NEUTRAL_SHARES[c] - shares[c]) * toward_neutral);
    let total = (0..COLOURS)
        .filter(|c| kept[*c] > 0.0)
        .map(|c| at_least[c] / kept[c])
        .fold(0.0, f32::max)
        .min(largest_total);
    kept.map(|share| share * total)
}

#[derive(Clone)]
struct LevelHistogram {
    samples: u64,
    counts: Vec<[u32; COLOURS]>,
}

impl LevelHistogram {
    const LOWEST: f32 = 0.9;
    const HIGHEST: f32 = 2.0;
    const BINS_PER_UNIT: f32 = 512.0;
    const BINS: usize = ((Self::HIGHEST - Self::LOWEST) * Self::BINS_PER_UNIT) as usize + 1;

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

    fn clipped_from(&self) -> Option<[f32; COLOURS]> {
        const CLIPPED_SHARE_OF_WHITE: f32 = 0.985;
        let white: [Saturation; COLOURS] = std::array::from_fn(|c| self.saturation(c));
        white
            .iter()
            .any(|w| matches!(w, Saturation::ReachedAt(_)))
            .then(|| {
                white.map(|w| match w {
                    Saturation::ReachedAt(level) => level * CLIPPED_SHARE_OF_WHITE,
                    Saturation::NeverReached => f32::INFINITY,
                })
            })
    }

    fn saturation(&self, colour: usize) -> Saturation {
        const NOMINAL_WHITE: f32 = 1.0;
        const STILL_NOMINAL_UP_TO: f32 = 1.02;
        const NEARLY_WHITE: f32 = 0.985;
        const HOT_PIXEL_SHARE: u64 = 1_000_000;
        const PLATEAU_BINS: usize = 3;
        const BINS_COMPARED_BELOW: usize = 16;
        const PLATEAU_OVER_BELOW: u64 = 4;
        let count = |bin: usize| u64::from(self.counts[bin][colour]);
        let hot_pixels = self.samples / HOT_PIXEL_SHARE;
        let mut above = 0;
        let top = (0..Self::BINS).rev().find(|bin| {
            above += count(*bin);
            above > hot_pixels
        });
        let Some(top) = top else {
            return Saturation::NeverReached;
        };
        let plateau_from = (top + 1).saturating_sub(PLATEAU_BINS);
        let plateau: u64 = (plateau_from..=top).map(count).sum();
        let below = plateau_from.saturating_sub(BINS_COMPARED_BELOW)..plateau_from;
        let mean_plateau_below =
            below.clone().map(count).sum::<u64>() * PLATEAU_BINS as u64 / below.len().max(1) as u64;
        let is_plateau = plateau > mean_plateau_below * PLATEAU_OVER_BELOW;
        let level = Self::level_of(top);
        match (is_plateau, level) {
            (_, level) if top == Self::BINS - 1 && level > STILL_NOMINAL_UP_TO => {
                Saturation::NeverReached
            }
            (true, level) => Saturation::ReachedAt(level.min(Self::HIGHEST)),
            (false, level) if level > STILL_NOMINAL_UP_TO => Saturation::NeverReached,
            (false, level) if level >= NEARLY_WHITE => Saturation::ReachedAt(NOMINAL_WHITE),
            (false, _) => Saturation::NeverReached,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum Saturation {
    ReachedAt(f32),
    NeverReached,
}

struct SensorRow<'r> {
    levels: &'r [f32],
    light_per_level: &'r [f32],
    colours: &'r [usize],
}

impl SensorRow<'_> {
    #[inline(never)]
    fn add_to(
        &self,
        cells: &mut [LocalLight],
        counts: &mut [[u32; COLOURS]],
        samples_per_cell: usize,
        clipped_from: [f32; COLOURS],
    ) {
        let levels = self.levels.chunks(samples_per_cell);
        let light = self.light_per_level.chunks(samples_per_cell);
        for ((seen, counts), (levels, light)) in cells.iter_mut().zip(counts).zip(levels.zip(light))
        {
            for ((level, light_per_level), &colour) in
                levels.iter().zip(light).zip(self.colours.iter().cycle())
            {
                seen.light[colour] += level * light_per_level;
                seen.clipped[colour] |= *level >= clipped_from[colour];
                counts[colour] += 1;
            }
        }
    }
}

struct Cells {
    side: usize,
    across: usize,
    down: usize,
    seen: Vec<LocalLight>,
    largest_light: [f32; COLOURS],
}

impl Cells {
    fn side_for(frame: &SensorFrame) -> usize {
        const SMALLEST_SIDE: usize = 4;
        const MOST_CELLS: usize = 2_000_000;
        let period = frame.layout.period();
        let mut side = SMALLEST_SIDE.next_multiple_of(period);
        let count = |side: usize| {
            (frame.size.w as usize).div_ceil(side) * (frame.size.h as usize).div_ceil(side)
        };
        while count(side) > MOST_CELLS {
            side += period;
        }
        side
    }

    fn measured(frame: &SensorFrame, read_row: ReadRow, clipped_from: [f32; COLOURS]) -> Self {
        let side = Self::side_for(frame);
        let (w, h) = (frame.size.w as usize, frame.size.h as usize);
        let (across, down) = (w.div_ceil(side), h.div_ceil(side));
        let per_pixel = frame.layout.samples_per_pixel();
        let samples_per_cell = side * per_pixel;
        let samples_per_row = frame.samples_per_row();
        let colour_rows: Vec<Vec<usize>> = (0..frame.layout.period())
            .map(|y| frame.layout.colours_of_one_period_along_row(y))
            .collect();
        assert!(
            colour_rows
                .iter()
                .all(|colours| samples_per_cell.is_multiple_of(colours.len())),
            "a cell of {side} px holds whole periods of colours"
        );
        let light_rows = frame.light_rows();
        let repeated = light_rows.repeated_down_an_unshaded_frame(&colour_rows);
        let mut seen = vec![LocalLight::default(); across * down];
        fill_rows_in_parallel(&mut seen, across, |cell_y, cells| {
            let mut levels = vec![0.0; samples_per_row];
            let mut counts = vec![[0u32; COLOURS]; across];
            let mut shaded_light = vec![0.0; samples_per_row];
            let mut gains = light_rows.scratch();
            for y in cell_y * side..((cell_y + 1) * side).min(h) {
                read_row(y, &mut levels);
                let colours = &colour_rows[y % colour_rows.len()];
                let light_per_level = match &repeated {
                    Some(rows) => &rows[y % colour_rows.len()],
                    None => {
                        light_rows.fill(y, colours, &mut gains, &mut shaded_light);
                        &shaded_light
                    }
                };
                SensorRow {
                    levels: &levels,
                    light_per_level,
                    colours,
                }
                .add_to(cells, &mut counts, samples_per_cell, clipped_from);
            }
            for (cell, counts) in cells.iter_mut().zip(counts) {
                for (light, count) in cell.light.iter_mut().zip(counts) {
                    *light /= count.max(1) as f32;
                }
            }
        });
        let largest_light = std::array::from_fn(|c| {
            let finite_level = if clipped_from[c].is_finite() {
                clipped_from[c]
            } else {
                1.0
            };
            finite_level * frame.balance[c]
        });
        Self {
            side,
            across,
            down,
            seen,
            largest_light,
        }
    }

    fn two_colours_clip_in_neighbouring_cells(&self) -> bool {
        let clipped_near = |x: usize, y: usize| {
            let mut near = [false; COLOURS];
            for ny in y.saturating_sub(1)..(y + 2).min(self.down) {
                for nx in x.saturating_sub(1)..(x + 2).min(self.across) {
                    let clipped = self.seen[ny * self.across + nx].clipped;
                    near.iter_mut().zip(clipped).for_each(|(n, c)| *n |= c);
                }
            }
            near.iter().filter(|clipped| **clipped).count()
        };
        (self.seen.iter().enumerate())
            .filter(|(_, seen)| seen.clipped_colours() > 0)
            .any(|(i, _)| clipped_near(i % self.across, i / self.across) > 1)
    }

    fn opposed_ratios(&self) -> [f32; COLOURS] {
        std::array::from_fn(|c| {
            let near_the_clipped = self.unclipped_near(c);
            self.median_opposed_ratio(c, |i| near_the_clipped[i])
                .or_else(|| self.median_opposed_ratio(c, |_| true))
                .unwrap_or(1.0)
        })
    }

    fn unclipped_near(&self, colour: usize) -> Vec<bool> {
        const RING_CELLS: usize = 3;
        let mut near = vec![false; self.seen.len()];
        let clipped = |i: usize| self.seen[i].clipped[colour];
        for y in 0..self.down {
            for x in (0..self.across).filter(|x| clipped(y * self.across + x)) {
                for ny in y.saturating_sub(RING_CELLS)..(y + RING_CELLS + 1).min(self.down) {
                    let row = ny * self.across;
                    let xs = x.saturating_sub(RING_CELLS)..(x + RING_CELLS + 1).min(self.across);
                    near[row + xs.start..row + xs.end].fill(true);
                }
            }
        }
        near
    }

    fn median_opposed_ratio(&self, colour: usize, wanted: impl Fn(usize) -> bool) -> Option<f32> {
        const BRIGHT_SHARE_OF_CLIPPED: f32 = 0.2;
        const FEWEST_CELLS: usize = 8;
        const LARGEST_RATIO: f32 = 4.0;
        let bright = self.largest_light[colour] * BRIGHT_SHARE_OF_CLIPPED;
        let mut logs: Vec<f32> = self
            .seen
            .iter()
            .enumerate()
            .filter(|(i, seen)| wanted(*i) && seen.clipped_colours() == 0)
            .filter(|(_, seen)| seen.light[colour] > bright && seen.opposed_mean(colour) > 0.0)
            .map(|(_, seen)| (seen.light[colour] / seen.opposed_mean(colour)).ln())
            .collect();
        if logs.len() < FEWEST_CELLS {
            return None;
        }
        let middle = logs.len() / 2;
        let (_, median, _) = logs.select_nth_unstable_by(middle, f32::total_cmp);
        Some(median.exp().clamp(1.0 / LARGEST_RATIO, LARGEST_RATIO))
    }
}

#[derive(Clone, Debug)]
struct ColourShares {
    cell_side: usize,
    across: usize,
    down: usize,
    shares: Vec<[f32; COLOURS]>,
}

#[derive(Clone, Copy, Default)]
struct WeightedShares {
    shares: [f32; COLOURS],
    weight: f32,
}

struct SharesLevel {
    across: usize,
    down: usize,
    cells: Vec<WeightedShares>,
}

impl SharesLevel {
    fn halved(&self) -> Self {
        let (across, down) = (self.across.div_ceil(2), self.down.div_ceil(2));
        let mut cells = vec![WeightedShares::default(); across * down];
        fill_rows_in_parallel(&mut cells, across, |y, sums| {
            let finer_rows = (2 * y..(2 * y + 2).min(self.down))
                .map(|fine_y| &self.cells[fine_y * self.across..][..self.across]);
            for finer_row in finer_rows {
                for (sum, pair) in sums.iter_mut().zip(finer_row.chunks(2)) {
                    for cell in pair {
                        sum.weight += cell.weight;
                        for (s, share) in sum.shares.iter_mut().zip(cell.shares) {
                            *s += share * cell.weight;
                        }
                    }
                }
            }
            for cell in sums.iter_mut().filter(|cell| cell.weight > 0.0) {
                cell.shares = cell.shares.map(|s| s / cell.weight);
                cell.weight = cell.weight.min(1.0);
            }
        });
        Self {
            across,
            down,
            cells,
        }
    }

    fn filled_from(&mut self, coarser: &SharesLevel) {
        let at = |v: usize| (v as f32 + 0.5) * 0.5 - 0.5;
        fill_rows_in_parallel(&mut self.cells, self.across, |y, row| {
            for (x, cell) in row.iter_mut().enumerate() {
                if cell.weight >= 1.0 {
                    continue;
                }
                let coarse = bilinear([at(x), at(y)], [coarser.across, coarser.down], |j| {
                    coarser.cells[j].shares
                });
                for (share, filled) in cell.shares.iter_mut().zip(coarse) {
                    *share = filled + (*share - filled) * cell.weight;
                }
            }
        });
    }
}

fn bilinear(
    at: [f32; 2],
    [across, down]: [usize; 2],
    value: impl Fn(usize) -> [f32; COLOURS],
) -> [f32; COLOURS] {
    let axis = |v: f32, len: usize| {
        let v = v.clamp(0.0, (len - 1) as f32);
        let low = v as usize;
        (low, (low + 1).min(len - 1), v - low as f32)
    };
    let (x0, x1, fx) = axis(at[0], across);
    let (y0, y1, fy) = axis(at[1], down);
    let mixed = |a: [f32; COLOURS], b: [f32; COLOURS], t: f32| -> [f32; COLOURS] {
        std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t)
    };
    let row = |y: usize| mixed(value(y * across + x0), value(y * across + x1), fx);
    mixed(row(y0), row(y1), fy)
}

impl ColourShares {
    fn filled_inward(cells: &Cells, opposed_ratio: [f32; COLOURS]) -> Self {
        let anchors = cells
            .seen
            .iter()
            .map(|seen| Self::anchor(seen, &cells.largest_light, opposed_ratio))
            .collect();
        let mut levels = vec![SharesLevel {
            across: cells.across,
            down: cells.down,
            cells: anchors,
        }];
        while levels.last().is_some_and(|l| l.cells.len() > 1) {
            let halved = levels[levels.len() - 1].halved();
            levels.push(halved);
        }
        let mut coarser = levels.pop().expect("the finest level is always there");
        for cell in &mut coarser.cells {
            if cell.weight <= 0.0 {
                cell.shares = NEUTRAL_SHARES;
            }
        }
        while let Some(mut level) = levels.pop() {
            level.filled_from(&coarser);
            coarser = level;
        }
        Self {
            cell_side: cells.side,
            across: cells.across,
            down: cells.down,
            shares: coarser.cells.into_iter().map(|c| c.shares).collect(),
        }
    }

    fn anchor(
        seen: &LocalLight,
        largest_light: &[f32; COLOURS],
        opposed_ratio: [f32; COLOURS],
    ) -> WeightedShares {
        const FULL_WEIGHT_FROM_SHARE_OF_CLIPPED: f32 = 0.5;
        if seen.clipped_colours() > 1 {
            return WeightedShares::default();
        }
        let light: [f32; COLOURS] = std::array::from_fn(|c| {
            let rebuilt = match seen.clipped[c] {
                true => seen.light[c].max(seen.opposed_mean(c) * opposed_ratio[c]),
                false => seen.light[c],
            };
            rebuilt.max(0.0)
        });
        let total: f32 = light.iter().sum();
        if !(total.is_finite() && total > 0.0) {
            return WeightedShares::default();
        }
        let of_clipped = total / largest_light.iter().sum::<f32>();
        WeightedShares {
            shares: light.map(|l| l / total),
            weight: (of_clipped / FULL_WEIGHT_FROM_SHARE_OF_CLIPPED)
                .min(1.0)
                .powi(2),
        }
    }

    fn at(&self, x: usize, y: usize) -> [f32; COLOURS] {
        let cell = |v: usize| (v as f32 + 0.5) / self.cell_side as f32 - 0.5;
        bilinear([cell(x), cell(y)], [self.across, self.down], |i| {
            self.shares[i]
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::io::GainGrid;

    const BALANCE: [f32; 3] = [2.0, 1.0, 1.5];
    const SIDE: usize = 96;

    fn glow(x: usize, y: usize) -> f32 {
        let d = |v: usize| (v as f32 - SIDE as f32 / 2.0) / (SIDE as f32 / 4.0);
        1.8 * (-(d(x).powi(2) + d(y).powi(2))).exp() + 0.05
    }

    fn light(tint: [f32; 3], x: usize, y: usize) -> [f32; 3] {
        tint.map(|t| t * glow(x, y))
    }

    fn rebuilt_mosaic(cfa: Cfa, tint: [f32; 3]) -> Vec<(usize, f32, f32)> {
        let colour = |x: usize, y: usize| cfa.color_at(x as u32, y as u32) as usize;
        let level = |x: usize, y: usize| {
            let c = colour(x, y);
            (light(tint, x, y)[c] / BALANCE[c]).min(1.0)
        };
        let frame = SensorFrame {
            size: Size::new(SIDE as u32, SIDE as u32),
            layout: SiteLayout::Mosaic(cfa.clone()),
            balance: BALANCE,
            shading: [None, None, None],
        };
        let read_row = |y: usize, out: &mut [f32]| {
            out.iter_mut()
                .enumerate()
                .for_each(|(x, v)| *v = level(x, y))
        };
        let found = Highlights::found_in(frame, &read_row).expect("the glow clips");
        (0..SIDE)
            .flat_map(|y| {
                let mut row = vec![0.0; SIDE];
                read_row(y, &mut row);
                found.rebuild_mosaic_row(0, y, &mut row, level);
                row.into_iter().enumerate().map(move |(x, v)| (x, y, v))
            })
            .map(|(x, y, v)| {
                let c = colour(x, y);
                (c, v * BALANCE[c], light(tint, x, y)[c])
            })
            .collect()
    }

    #[test]
    fn cells_under_a_map_of_unit_gains_are_the_cells_of_an_unshaded_frame() {
        let read_row = |y: usize, out: &mut [f32]| {
            out.iter_mut()
                .enumerate()
                .for_each(|(x, v)| *v = glow(x, y))
        };
        let unit_gain = GainGrid::new([1, 1], [0.5; 2], [1.0; 2], vec![1.0]).unwrap();
        let unit_gains = Arc::new(GainMap::new([1, 1], vec![unit_gain]).unwrap());
        for layout in [SiteLayout::Mosaic(xtrans()), SiteLayout::ThreePlanes] {
            let unshaded = SensorFrame {
                size: Size::new(SIDE as u32, SIDE as u32),
                layout,
                balance: BALANCE,
                shading: [None, None, None],
            };
            let mut shaded = unshaded.clone();
            shaded.shading = std::array::from_fn(|_| Some(unit_gains.clone()));
            let repeats = |frame: &SensorFrame| {
                let colours = vec![frame.layout.colours_of_one_period_along_row(0)];
                (frame.light_rows().repeated_down_an_unshaded_frame(&colours)).is_some()
            };
            assert!(repeats(&unshaded), "its light is worked out once");
            assert!(!repeats(&shaded));
            let cells = |frame| Cells::measured(frame, &read_row, [0.9; COLOURS]).seen;
            for (a, b) in cells(&unshaded).iter().zip(cells(&shaded)) {
                assert_eq!((a.light, a.clipped), (b.light, b.clipped));
            }
        }
    }

    fn xtrans() -> Cfa {
        let colours = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"
            .chars()
            .map(|c| "RGB".find(c).unwrap() as u8)
            .collect();
        Cfa::new(6, 6, colours)
    }

    #[test]
    fn one_clipped_colour_is_rebuilt_from_the_other_two() {
        for cfa in [Cfa::bayer("RGGB"), xtrans()] {
            let tint = [0.5, 0.8, 0.5];
            for (c, got, truth) in rebuilt_mosaic(cfa, tint) {
                let error = (got - truth).abs() / truth;
                assert!(error < 0.08, "colour {c}: {got} vs {truth}");
            }
        }
    }

    #[test]
    fn unclipped_samples_stay_bit_identical() {
        let tint = [0.5, 0.8, 0.5];
        for (c, got, truth) in rebuilt_mosaic(Cfa::bayer("RGGB"), tint) {
            if truth / BALANCE[c] < 0.98 {
                assert_eq!(got, truth / BALANCE[c] * BALANCE[c]);
            }
        }
    }

    #[test]
    fn a_blown_out_neutral_light_stays_neutral() {
        let pixels = rebuilt_mosaic(Cfa::bayer("RGGB"), [1.4; 3]);
        let centre = (SIDE / 2) * SIDE + SIDE / 2;
        let block: Vec<f32> = [0, 1, SIDE, SIDE + 1]
            .iter()
            .map(|d| pixels[centre + d].1)
            .collect();
        let (least, most) = (
            block.iter().copied().fold(f32::INFINITY, f32::min),
            block.iter().copied().fold(0.0, f32::max),
        );
        assert!(least >= 1.95, "{block:?}");
        assert!(most / least < 1.1, "no magenta core: {block:?}");
    }

    #[test]
    fn a_rebuilt_sample_never_falls_below_the_level_it_clipped_at() {
        for tint in [[2.0, 0.6, 0.1], [0.2, 0.8, 2.5], [3.0, 3.0, 0.0]] {
            for (c, got, truth) in rebuilt_mosaic(Cfa::bayer("GRBG"), tint) {
                let clipped = truth.min(BALANCE[c]);
                assert!(
                    got >= clipped * 0.999 && got.is_finite(),
                    "{got} vs {clipped}"
                );
            }
        }
    }

    #[test]
    fn zero_and_negative_shares_make_no_infinite_light() {
        for shares in [[1.0, 0.0, 0.0], [0.0, 0.0, 1.0], NEUTRAL_SHARES] {
            for at_least in [[2.0, 1.0, 1.5], [2.0, 1.0, -0.01], [2.0, 0.0, 0.0]] {
                let light = brightest_consistent_light(shares, at_least);
                assert!(
                    light
                        .iter()
                        .all(|l| l.is_finite() && (0.0..10.0).contains(l)),
                    "{shares:?} {at_least:?}: {light:?}"
                );
            }
        }
    }

    #[test]
    fn a_frame_below_white_needs_no_rebuilding() {
        let frame = SensorFrame {
            size: Size::new(64, 64),
            layout: SiteLayout::ThreePlanes,
            balance: BALANCE,
            shading: [None, None, None],
        };
        assert!(Highlights::found_in(frame, &|_, row| row.fill(0.5)).is_none());
    }

    #[test]
    fn float_samples_running_past_nominal_white_are_not_clipped() {
        let frame = SensorFrame {
            size: Size::new(256, 64),
            layout: SiteLayout::ThreePlanes,
            balance: BALANCE,
            shading: [None, None, None],
        };
        let ramp = |_: usize, row: &mut [f32]| {
            let last = row.len() as f32;
            row.iter_mut()
                .enumerate()
                .for_each(|(i, v)| *v = 1.6 * i as f32 / last);
        };
        assert!(Highlights::found_in(frame, &ramp).is_none());
    }

    const WIDE: usize = 200;
    const TALL: usize = 64;

    fn bayer_frame() -> SensorFrame {
        SensorFrame {
            size: Size::new(WIDE as u32, TALL as u32),
            layout: SiteLayout::Mosaic(Cfa::bayer("RGGB")),
            balance: BALANCE,
            shading: [None, None, None],
        }
    }

    fn found_with_clipped(sites: &[(usize, usize)]) -> Highlights {
        let level = |x: usize, y: usize| if sites.contains(&(x, y)) { 1.0 } else { 0.5 };
        let read_row = |y: usize, row: &mut [f32]| {
            row.iter_mut()
                .enumerate()
                .for_each(|(x, v)| *v = level(x, y))
        };
        Highlights::found_in(bayer_frame(), &read_row).expect("a clipped site")
    }

    #[test]
    fn colour_shares_are_filled_only_where_two_colours_can_clip_at_one_sample() {
        let one_colour = [(0, 0), (2, 0), (100, 30)];
        assert!(found_with_clipped(&one_colour).shares.is_none());
        let two_colours_far_apart = [(0, 0), (101, 30)];
        assert!(found_with_clipped(&two_colours_far_apart).shares.is_none());
        let two_colours_across_a_cell_edge = [(2, 0), (5, 0)];
        assert!(
            found_with_clipped(&two_colours_across_a_cell_edge)
                .shares
                .is_some()
        );
        let two_colours_side_by_side = [(100, 30), (101, 30)];
        assert!(
            found_with_clipped(&two_colours_side_by_side)
                .shares
                .is_some()
        );
    }

    #[test]
    fn rebuilding_a_row_equals_rebuilding_its_samples_one_by_one() {
        let level = |x: usize, y: usize| {
            let spot = [0, 63, 64, 127, WIDE - 1].contains(&x);
            if spot && y.is_multiple_of(2) {
                1.0
            } else {
                0.3
            }
        };
        let read_row = |y: usize, row: &mut [f32]| {
            row.iter_mut()
                .enumerate()
                .for_each(|(x, v)| *v = level(x, y))
        };
        let found = Highlights::found_in(bayer_frame(), &read_row).expect("the spots clip");
        for first_x in [0, 1, 63] {
            for y in 0..4 {
                let row: Vec<f32> = (first_x..WIDE).map(|x| level(x, y)).collect();
                let mut together = row.clone();
                found.rebuild_mosaic_row(first_x, y, &mut together, level);
                let mut one_by_one = row;
                for (i, sample) in one_by_one.iter_mut().enumerate() {
                    let alone = std::slice::from_mut(sample);
                    found.rebuild_mosaic_row(first_x + i, y, alone, level);
                }
                assert_eq!(together, one_by_one, "row {y} from {first_x}");
            }
        }
    }
}
