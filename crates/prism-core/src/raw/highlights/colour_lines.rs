use super::inward_fill::{Anchor, Anchors, Field};
use super::{COLOURS, Cells, LocalLight, share_of_clipped_light};
use crate::parallel::fill_rows_in_parallel;

const SQUARES: usize = COLOURS;
const PRODUCTS_OF_OTHERS: usize = 2 * COLOURS;
const MOMENTS: usize = 3 * COLOURS;
const PARTS_OF_A_LINE: usize = 3;
const PARTS_OF_ALL_LINES: usize = PARTS_OF_A_LINE * COLOURS;

fn next(colour: usize) -> usize {
    (colour + 1) % COLOURS
}

fn after_next(colour: usize) -> usize {
    (colour + 2) % COLOURS
}

#[derive(Clone, Debug)]
pub(super) struct ColourLines {
    cell_side: usize,
    lines: Field<PARTS_OF_ALL_LINES>,
}

impl ColourLines {
    pub(super) fn fitted_around_the_clipped(cells: &Cells) -> Self {
        const MOST_LINE_CELLS: usize = 150_000;
        let anchor = |seen: &LocalLight| match seen.clipped_colours() {
            0 => Anchor {
                values: moments_of(seen.light),
                weight: weight_in_a_line(share_of_clipped_light(seen.light, &cells.largest_light)),
            },
            _ => Anchor::NONE,
        };
        let mut anchors = Anchors {
            across: cells.across,
            down: cells.down,
            cells: cells.seen.iter().map(anchor).collect(),
        };
        let mut cell_side = cells.side;
        while anchors.cells.len() > MOST_LINE_CELLS {
            anchors = anchors.halved();
            cell_side *= 2;
        }
        let moments = anchors.filled_inward(moments_of([1.0; COLOURS]));
        let mut lines = vec![[0.0; PARTS_OF_ALL_LINES]; moments.values.len()];
        fill_rows_in_parallel(&mut lines, moments.across, |y, row| {
            let moments = &moments.values[y * moments.across..][..row.len()];
            for (lines, moments) in row.iter_mut().zip(moments) {
                let (each_colour, _) = lines.as_chunks_mut::<PARTS_OF_A_LINE>();
                for (c, line) in each_colour.iter_mut().enumerate() {
                    *line = line_through(moments, c);
                }
            }
        });
        Self {
            cell_side,
            lines: Field {
                across: moments.across,
                down: moments.down,
                values: lines,
            },
        }
    }

    pub(super) fn light(&self, at: [f32; 2], colour: usize, seen: &LocalLight) -> f32 {
        let cell = at.map(|v| v / self.cell_side as f32 - 0.5);
        let line: [f32; PARTS_OF_A_LINE] = self.lines.part_at(cell, colour * PARTS_OF_A_LINE);
        line[0] * seen.light[next(colour)] + line[1] * seen.light[after_next(colour)] + line[2]
    }
}

fn weight_in_a_line(share_of_clipped_light: f32) -> f32 {
    const FULL_WEIGHT_FROM: f32 = 0.5;
    (share_of_clipped_light / FULL_WEIGHT_FROM).min(1.0).powi(2)
}

fn moments_of(light: [f32; COLOURS]) -> [f32; MOMENTS] {
    std::array::from_fn(|i| {
        let c = i % COLOURS;
        match i {
            0..SQUARES => light[c],
            SQUARES..PRODUCTS_OF_OTHERS => light[c] * light[c],
            _ => light[next(c)] * light[after_next(c)],
        }
    })
}

fn line_through(moments: &[f32; MOMENTS], colour: usize) -> [f32; PARTS_OF_A_LINE] {
    const TRUST_IN_THE_PLAIN_RATIO: f32 = 0.01;
    const DARKEST_MEAN: f32 = 1e-6;
    let mean = |c: usize| moments[c].max(DARKEST_MEAN);
    let variance = |c: usize| (moments[SQUARES + c] - moments[c] * moments[c]).max(0.0);
    let covariance_of_others =
        |c: usize| moments[PRODUCTS_OF_OTHERS + c] - moments[next(c)] * moments[after_next(c)];
    let (u, w) = (next(colour), after_next(colour));
    let prior = |guide: usize| TRUST_IN_THE_PLAIN_RATIO * mean(guide) * mean(guide);
    let ratio = |guide: usize| 0.5 * mean(colour) / mean(guide);
    let (uu, ww) = (variance(u) + prior(u), variance(w) + prior(w));
    let uw = covariance_of_others(colour);
    let u_colour = covariance_of_others(w) + prior(u) * ratio(u);
    let w_colour = covariance_of_others(u) + prior(w) * ratio(w);
    let determinant = uu * ww - uw * uw;
    let (slope_u, slope_w) = match determinant > 0.0 {
        true => (
            (u_colour * ww - w_colour * uw) / determinant,
            (w_colour * uu - u_colour * uw) / determinant,
        ),
        false => (ratio(u), ratio(w)),
    };
    let offset = mean(colour) - slope_u * mean(u) - slope_w * mean(w);
    [slope_u, slope_w, offset]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line_of(lights: &[[f32; COLOURS]], colour: usize) -> [f32; PARTS_OF_A_LINE] {
        let mut mean = [0.0; MOMENTS];
        for light in lights {
            for (m, v) in mean.iter_mut().zip(moments_of(*light)) {
                *m += v / lights.len() as f32;
            }
        }
        line_through(&mean, colour)
    }

    fn on_the_line(line: [f32; PARTS_OF_A_LINE], colour: usize, light: [f32; COLOURS]) -> f32 {
        line[0] * light[next(colour)] + line[1] * light[after_next(colour)] + line[2]
    }

    #[test]
    fn an_evenly_lit_rim_carries_its_plain_ratio_inward() {
        let rim = [0.6, 0.9, 0.3];
        for colour in 0..COLOURS {
            let line = line_of(&[rim; 4], colour);
            let brighter = rim.map(|v| v * 2.0);
            let got = on_the_line(line, colour, brighter);
            assert!(
                (got / brighter[colour] - 1.0).abs() < 1e-3,
                "{colour}: {got}"
            );
        }
    }

    #[test]
    fn a_rim_that_changes_colour_as_it_brightens_is_followed_past_its_brightest() {
        let light_at = |t: f32| [0.2 + t, 0.4 + 0.5 * t, 0.5 + 0.2 * t];
        let rim: Vec<_> = (0..=20).map(|i| light_at(i as f32 * 0.05)).collect();
        let inside = light_at(1.5);
        for colour in 0..COLOURS {
            let got = on_the_line(line_of(&rim, colour), colour, inside);
            let mean: [f32; COLOURS] = light_at(0.5);
            let opposed = |l: [f32; COLOURS]| l[next(colour)] + l[after_next(colour)];
            let by_ratio = mean[colour] / opposed(mean) * opposed(inside);
            let error = |v: f32| (v - inside[colour]).abs();
            assert!(
                error(got) < error(by_ratio) * 0.5,
                "{colour}: {got} vs {by_ratio}"
            );
        }
    }
}
