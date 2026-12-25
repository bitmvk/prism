use crate::parallel::fill_rows_in_parallel;

#[derive(Clone, Copy)]
pub(super) struct Anchor<const N: usize> {
    pub values: [f32; N],
    pub weight: f32,
}

impl<const N: usize> Anchor<N> {
    pub(super) const NONE: Self = Self {
        values: [0.0; N],
        weight: 0.0,
    };
}

#[derive(Clone, Debug)]
pub(super) struct Field<const N: usize> {
    pub across: usize,
    pub down: usize,
    pub values: Vec<[f32; N]>,
}

impl<const N: usize> Field<N> {
    pub(super) fn at(&self, at: [f32; 2]) -> [f32; N] {
        bilinear(at, [self.across, self.down], |i| self.values[i])
    }

    pub(super) fn part_at<const PART: usize>(&self, at: [f32; 2], first: usize) -> [f32; PART] {
        assert!(
            first + PART <= N,
            "the part lies within the values of a cell"
        );
        bilinear(at, [self.across, self.down], |i| {
            let values = &self.values[i];
            std::array::from_fn(|k| values[first + k])
        })
    }
}

pub(super) struct Anchors<const N: usize> {
    pub across: usize,
    pub down: usize,
    pub cells: Vec<Anchor<N>>,
}

impl<const N: usize> Anchors<N> {
    pub(super) fn halved(&self) -> Self {
        let (across, down) = (self.across.div_ceil(2), self.down.div_ceil(2));
        let mut cells = vec![Anchor::NONE; across * down];
        fill_rows_in_parallel(&mut cells, across, |y, sums: &mut [Anchor<N>]| {
            let finer_rows = (2 * y..(2 * y + 2).min(self.down))
                .map(|fine_y| &self.cells[fine_y * self.across..][..self.across]);
            for finer_row in finer_rows {
                for (sum, pair) in sums.iter_mut().zip(finer_row.chunks(2)) {
                    for cell in pair {
                        sum.weight += cell.weight;
                        for (s, value) in sum.values.iter_mut().zip(cell.values) {
                            *s += value * cell.weight;
                        }
                    }
                }
            }
            for cell in sums.iter_mut().filter(|cell| cell.weight > 0.0) {
                cell.values = cell.values.map(|s| s / cell.weight);
                cell.weight = cell.weight.min(1.0);
            }
        });
        Self {
            across,
            down,
            cells,
        }
    }

    pub(super) fn filled_inward(self, without_any_anchor: [f32; N]) -> Field<N> {
        let mut levels = vec![self];
        while levels.last().is_some_and(|l| l.cells.len() > 1) {
            let halved = levels[levels.len() - 1].halved();
            levels.push(halved);
        }
        let mut coarser = levels.pop().expect("the finest level is always there");
        for cell in &mut coarser.cells {
            if cell.weight <= 0.0 {
                cell.values = without_any_anchor;
            }
        }
        while let Some(mut level) = levels.pop() {
            level.fill_from(&coarser);
            coarser = level;
        }
        Field {
            across: coarser.across,
            down: coarser.down,
            values: coarser.cells.into_iter().map(|c| c.values).collect(),
        }
    }

    fn fill_from(&mut self, coarser: &Self) {
        let at = |v: usize| (v as f32 + 0.5) * 0.5 - 0.5;
        fill_rows_in_parallel(&mut self.cells, self.across, |y, row| {
            for (x, cell) in row.iter_mut().enumerate() {
                if cell.weight >= 1.0 {
                    continue;
                }
                let coarse = bilinear([at(x), at(y)], [coarser.across, coarser.down], |j| {
                    coarser.cells[j].values
                });
                for (value, filled) in cell.values.iter_mut().zip(coarse) {
                    *value = filled + (*value - filled) * cell.weight;
                }
            }
        });
    }
}

fn bilinear<const N: usize>(
    at: [f32; 2],
    [across, down]: [usize; 2],
    value: impl Fn(usize) -> [f32; N],
) -> [f32; N] {
    let axis = |v: f32, len: usize| {
        let v = v.clamp(0.0, (len - 1) as f32);
        let low = v as usize;
        (low, (low + 1).min(len - 1), v - low as f32)
    };
    let (x0, x1, fx) = axis(at[0], across);
    let (y0, y1, fy) = axis(at[1], down);
    let mixed = |a: [f32; N], b: [f32; N], t: f32| -> [f32; N] {
        std::array::from_fn(|c| a[c] + (b[c] - a[c]) * t)
    };
    let row = |y: usize| mixed(value(y * across + x0), value(y * across + x1), fx);
    mixed(row(y0), row(y1), fy)
}
