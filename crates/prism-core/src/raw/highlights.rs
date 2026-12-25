use crate::geom::Size;
use crate::io::{Cfa, GainMap, GainRows};
use crate::parallel::fill_rows_in_parallel;
use clip_limits::ClipLimits;
use colour_lines::ColourLines;
use inward_fill::{Anchor, Anchors, Field};
use std::ops::Range;
use std::sync::Arc;

mod clip_limits;
mod colour_lines;
mod inward_fill;
#[cfg(test)]
mod real_raws;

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
    pub converter_ceiling: Option<f32>,
}

impl SensorFrame {
    fn samples_per_row(&self) -> usize {
        self.size.w as usize * self.layout.samples_per_pixel()
    }

    fn light_rows(self) -> LightRows {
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
        let gains = maps.iter().map(rows_of).collect();
        LightRows {
            frame: self,
            gains,
            map_of_colour,
        }
    }
}

#[derive(Clone, Debug)]
struct LightRows {
    frame: SensorFrame,
    gains: Vec<GainRows>,
    map_of_colour: [Option<usize>; COLOURS],
}

impl LightRows {
    fn scratch(&self, pixels: usize) -> Vec<f32> {
        vec![0.0; self.gains.len() * pixels]
    }

    fn fill(
        &self,
        first_x: usize,
        y: usize,
        colours: &[usize],
        scratch: &mut [f32],
        light_per_level: &mut [f32],
    ) {
        let per_pixel = self.frame.layout.samples_per_pixel();
        let pixels = light_per_level.len() / per_pixel;
        for (map, gains) in self.gains.iter().zip(scratch.chunks_mut(pixels)) {
            map.fill(first_x, y, gains);
        }
        let colours = colours
            .iter()
            .cycle()
            .skip(first_x * per_pixel % colours.len());
        for (i, (light, &colour)) in light_per_level.iter_mut().zip(colours).enumerate() {
            let gain =
                self.map_of_colour[colour].map_or(1.0, |map| scratch[map * pixels + i / per_pixel]);
            *light = gain * self.frame.balance[colour];
        }
    }

    fn repeated_down_an_unshaded_frame(&self, colour_rows: &[Vec<usize>]) -> Option<Vec<Vec<f32>>> {
        self.gains.is_empty().then(|| {
            let mut rows = vec![vec![0.0; self.frame.samples_per_row()]; colour_rows.len()];
            for (y, (row, colours)) in rows.iter_mut().zip(colour_rows).enumerate() {
                self.fill(0, y, colours, &mut [], row);
            }
            rows
        })
    }
}

type ReadRow<'a> = &'a (dyn Fn(usize, &mut [f32]) + Sync);

#[derive(Clone, Debug)]
pub(super) struct Highlights {
    light_rows: LightRows,
    clipped_from: [f32; COLOURS],
    lines: ColourLines,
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

#[derive(Clone, Copy)]
struct SeenSample {
    light: f32,
    colour: usize,
    clipped: bool,
}

struct SamplesAround {
    reach: usize,
    xs: Range<usize>,
    ys: Range<usize>,
    samples: Vec<SeenSample>,
}

impl SamplesAround {
    fn row(&self, xs: Range<usize>, y: usize) -> &[SeenSample] {
        let first = (y - self.ys.start) * self.xs.len();
        &self.samples[first + xs.start - self.xs.start..first + xs.end - self.xs.start]
    }

    fn at(&self, x: usize, y: usize) -> SeenSample {
        self.row(x..x + 1, y)[0]
    }

    fn light_at(&self, x: usize, y: usize) -> LocalLight {
        let mut seen = LocalLight::default();
        let mut counts = [0u32; COLOURS];
        let xs =
            x.saturating_sub(self.reach).max(self.xs.start)..(x + self.reach + 1).min(self.xs.end);
        for y in self.ys.clone() {
            for sample in self.row(xs.clone(), y) {
                seen.light[sample.colour] += sample.light;
                seen.clipped[sample.colour] |= sample.clipped;
                counts[sample.colour] += 1;
            }
        }
        for (light, count) in seen.light.iter_mut().zip(counts) {
            *light /= count.max(1) as f32;
        }
        let own = self.at(x, y);
        seen.light[own.colour] = own.light;
        seen.clipped[own.colour] = own.clipped;
        seen
    }
}

impl Highlights {
    pub(super) fn found_in(frame: SensorFrame, read_row: ReadRow) -> Option<Self> {
        let limits = ClipLimits::found_in(&frame, read_row);
        if !limits.any() {
            return None;
        }
        let light_rows = frame.light_rows();
        let (limits, cells) = Cells::measured_with_proven_limits(&light_rows, read_row, limits);
        if !limits.any() {
            return None;
        }
        let clipped_from = limits.clipped_from();
        let lines = ColourLines::fitted_around_the_clipped(&cells);
        let two_colours_may_clip_at_one_sample = match light_rows.frame.layout {
            SiteLayout::Mosaic(_) => cells.two_colours_clip_in_neighbouring_cells(),
            SiteLayout::ThreePlanes => true,
        };
        let shares =
            two_colours_may_clip_at_one_sample.then(|| ColourShares::filled_inward(&cells, &lines));
        Some(Self {
            light_rows,
            clipped_from,
            lines,
            shares,
        })
    }

    pub(super) fn rebuild_mosaic_row(
        &self,
        first_x: usize,
        y: usize,
        levels: &mut [f32],
        read_from: impl Fn(usize, usize, &mut [f32]),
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
            let around = self.samples_around(block_x..block_x + samples.len(), y, &read_from);
            for (i, level) in samples.iter_mut().enumerate() {
                let x = block_x + i;
                let own = around.at(x, y);
                if own.clipped {
                    let seen = around.light_at(x, y);
                    *level *= self.rebuilt(x, y, own.colour, &seen) / own.light;
                }
            }
        }
    }

    fn samples_around(
        &self,
        xs: Range<usize>,
        y: usize,
        read_from: impl Fn(usize, usize, &mut [f32]),
    ) -> SamplesAround {
        let SensorFrame { size, layout, .. } = &self.light_rows.frame;
        let reach = layout.radius_reaching_every_colour();
        let widened = |span: Range<usize>, len: u32| {
            span.start.saturating_sub(reach)..(span.end + reach).min(len as usize)
        };
        let (xs, ys) = (widened(xs, size.w), widened(y..y + 1, size.h));
        let mut samples = Vec::with_capacity(xs.len() * ys.len());
        let mut levels = vec![0.0; xs.len()];
        let mut light_per_level = vec![0.0; xs.len()];
        let mut gains = self.light_rows.scratch(xs.len());
        for y in ys.clone() {
            read_from(xs.start, y, &mut levels);
            let colours = layout.colours_of_one_period_along_row(y);
            (self.light_rows).fill(xs.start, y, &colours, &mut gains, &mut light_per_level);
            let colours = colours.iter().cycle().skip(xs.start % colours.len());
            let row = levels.iter().zip(&light_per_level).zip(colours);
            samples.extend(row.map(|((level, light_per_level), &colour)| SeenSample {
                light: level * light_per_level,
                colour,
                clipped: *level >= self.clipped_from[colour],
            }));
        }
        SamplesAround {
            reach,
            xs,
            ys,
            samples,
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

    fn rebuilt(&self, x: usize, y: usize, colour: usize, seen: &LocalLight) -> f32 {
        const LARGEST_RECOVERY: f32 = 4.0;
        let at_least = seen.light[colour];
        let estimate = match seen.clipped_colours() {
            1 => self.lines.light(centre_of_sample(x, y), colour, seen),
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

    fn measured(light_rows: &LightRows, read_row: ReadRow, clipped_from: [f32; COLOURS]) -> Self {
        let frame = &light_rows.frame;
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
        let repeated = light_rows.repeated_down_an_unshaded_frame(&colour_rows);
        let mut seen = vec![LocalLight::default(); across * down];
        fill_rows_in_parallel(&mut seen, across, |cell_y, cells| {
            let mut levels = vec![0.0; samples_per_row];
            let mut counts = vec![[0u32; COLOURS]; across];
            let mut shaded_light = vec![0.0; samples_per_row];
            let mut gains = light_rows.scratch(w);
            for y in cell_y * side..((cell_y + 1) * side).min(h) {
                read_row(y, &mut levels);
                let colours = &colour_rows[y % colour_rows.len()];
                let light_per_level = match &repeated {
                    Some(rows) => &rows[y % colour_rows.len()],
                    None => {
                        light_rows.fill(0, y, colours, &mut gains, &mut shaded_light);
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

    fn measured_with_proven_limits(
        light_rows: &LightRows,
        read_row: ReadRow,
        found: ClipLimits,
    ) -> (ClipLimits, Self) {
        let cells = Self::measured(light_rows, read_row, found.clipped_from());
        let proven = (0..COLOURS)
            .filter(|c| found.needs_proof_from_other_colours(*c))
            .filter(|c| !cells.others_keep_changing_where_one_is_stuck(*c))
            .fold(found, ClipLimits::without);
        if proven == found {
            return (found, cells);
        }
        let cells = Self::measured(light_rows, read_row, proven.clipped_from());
        (proven, cells)
    }

    fn others_keep_changing_where_one_is_stuck(&self, colour: usize) -> bool {
        const FEWEST_CELLS: usize = 16;
        const LEAST_CHANGE: f32 = 1.1;
        let mut others: Vec<f32> = self
            .seen
            .iter()
            .filter(|seen| seen.clipped[colour] && seen.clipped_colours() == 1)
            .map(|seen| seen.opposed_mean(colour))
            .collect();
        if others.len() < FEWEST_CELLS {
            return false;
        }
        others.sort_unstable_by(f32::total_cmp);
        let at = |tenths: usize| others[(others.len() - 1) * tenths / 10];
        at(9) > at(1) * LEAST_CHANGE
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
}

fn centre_of_sample(x: usize, y: usize) -> [f32; 2] {
    [x as f32 + 0.5, y as f32 + 0.5]
}

fn share_of_clipped_light(light: [f32; COLOURS], largest_light: &[f32; COLOURS]) -> f32 {
    (light.iter().sum::<f32>() / largest_light.iter().sum::<f32>()).clamp(0.0, 1.0)
}

#[derive(Clone, Debug)]
struct ColourShares {
    cell_side: usize,
    shares: Field<COLOURS>,
}

impl ColourShares {
    fn filled_inward(cells: &Cells, lines: &ColourLines) -> Self {
        let centre = |cell: usize| (cell as f32 + 0.5) * cells.side as f32;
        let anchor = |(i, seen): (usize, &LocalLight)| {
            let at = [centre(i % cells.across), centre(i / cells.across)];
            Self::anchor(seen, &cells.largest_light, |c| lines.light(at, c, seen))
        };
        let anchors = Anchors {
            across: cells.across,
            down: cells.down,
            cells: cells.seen.iter().enumerate().map(anchor).collect(),
        };
        Self {
            cell_side: cells.side,
            shares: anchors.filled_inward(NEUTRAL_SHARES),
        }
    }

    fn anchor(
        seen: &LocalLight,
        largest_light: &[f32; COLOURS],
        rebuilt: impl Fn(usize) -> f32,
    ) -> Anchor<COLOURS> {
        const FAVOUR_LIGHT_AS_BRIGHT_AS_THE_CLIPPED: i32 = 12;
        if seen.clipped_colours() > 1 {
            return Anchor::NONE;
        }
        let light: [f32; COLOURS] = std::array::from_fn(|c| {
            let light = match seen.clipped[c] {
                true => rebuilt(c).max(seen.light[c]),
                false => seen.light[c],
            };
            light.max(0.0)
        });
        let total: f32 = light.iter().sum();
        if !(total.is_finite() && total > 0.0) {
            return Anchor::NONE;
        }
        Anchor {
            values: light.map(|l| l / total),
            weight: share_of_clipped_light(light, largest_light)
                .powi(FAVOUR_LIGHT_AS_BRIGHT_AS_THE_CLIPPED),
        }
    }

    fn at(&self, x: usize, y: usize) -> [f32; COLOURS] {
        let cell = centre_of_sample(x, y).map(|v| v / self.cell_side as f32 - 0.5);
        self.shares.at(cell)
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

    fn read_from(level: impl Fn(usize, usize) -> f32) -> impl Fn(usize, usize, &mut [f32]) {
        move |first_x, y, out| {
            for (x, v) in (first_x..).zip(out) {
                *v = level(x, y);
            }
        }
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
            converter_ceiling: None,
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
                found.rebuild_mosaic_row(0, y, &mut row, read_from(level));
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
                converter_ceiling: None,
            };
            let mut shaded = unshaded.clone();
            shaded.shading = std::array::from_fn(|_| Some(unit_gains.clone()));
            let repeats = |frame: &SensorFrame| {
                let colours = vec![frame.layout.colours_of_one_period_along_row(0)];
                (frame
                    .clone()
                    .light_rows()
                    .repeated_down_an_unshaded_frame(&colours))
                .is_some()
            };
            assert!(repeats(&unshaded), "its light is worked out once");
            assert!(!repeats(&shaded));
            let cells = |frame: &SensorFrame| {
                Cells::measured(&frame.clone().light_rows(), &read_row, [0.9; COLOURS]).seen
            };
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
        let brightest_clip = BALANCE.into_iter().fold(0.0, f32::max);
        assert!(least >= brightest_clip * 0.95, "{block:?}");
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
    fn a_dim_object_in_front_of_a_blown_sky_does_not_tint_it() {
        let (sky, green_post) = ([0.9, 0.95, 1.0], [0.1, 0.5, 0.1]);
        let anchor = |light: [f32; COLOURS]| {
            let seen = LocalLight {
                light,
                clipped: [false; COLOURS],
            };
            ColourShares::anchor(&seen, &[1.0; COLOURS], |_| unreachable!("nothing clips"))
        };
        assert!(anchor(green_post).weight < anchor(sky).weight * 0.001);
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
            converter_ceiling: None,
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
            converter_ceiling: None,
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
            converter_ceiling: None,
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
                found.rebuild_mosaic_row(first_x, y, &mut together, read_from(level));
                let mut one_by_one = row;
                for (i, sample) in one_by_one.iter_mut().enumerate() {
                    let alone = std::slice::from_mut(sample);
                    found.rebuild_mosaic_row(first_x + i, y, alone, read_from(level));
                }
                assert_eq!(together, one_by_one, "row {y} from {first_x}");
            }
        }
    }
}
