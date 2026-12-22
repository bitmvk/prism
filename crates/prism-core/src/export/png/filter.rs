const COST_CHUNK_LEN: usize = 128;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum RowFilter {
    Sub = 1,
    Up = 2,
    Average = 3,
    Paeth = 4,
}

const CANDIDATES_IN_TIE_BREAK_ORDER: [RowFilter; 4] = [
    RowFilter::Up,
    RowFilter::Sub,
    RowFilter::Average,
    RowFilter::Paeth,
];

pub(super) fn cheapest(
    bytes_per_pixel: usize,
    above: &[u8],
    row: &[u8],
    filtered: &mut [u8],
) -> RowFilter {
    let mut lowest_cost = u64::MAX;
    let mut choice = CANDIDATES_IN_TIE_BREAK_ORDER[0];
    for candidate in CANDIDATES_IN_TIE_BREAK_ORDER {
        candidate.apply(bytes_per_pixel, above, row, filtered);
        let cost = sum_of_signed_magnitudes(filtered);
        if cost <= lowest_cost {
            lowest_cost = cost;
            choice = candidate;
            if cost == 0 {
                return choice;
            }
        }
    }
    if choice != RowFilter::Paeth {
        choice.apply(bytes_per_pixel, above, row, filtered);
    }
    choice
}

impl RowFilter {
    fn apply(self, bytes_per_pixel: usize, above: &[u8], row: &[u8], filtered: &mut [u8]) {
        assert!(
            above.len() == row.len() && filtered.len() == row.len() && row.len() >= bytes_per_pixel,
            "a filtered row, the row and the row above are equally long"
        );
        let left = &row[..row.len() - bytes_per_pixel];
        let above_left = &above[..above.len() - bytes_per_pixel];
        let (first_out, out) = filtered.split_at_mut(bytes_per_pixel);
        let (first, rest) = row.split_at(bytes_per_pixel);
        let (first_above, rest_above) = above.split_at(bytes_per_pixel);
        match self {
            Self::Up => {
                for ((out, &x), &b) in filtered.iter_mut().zip(row).zip(above) {
                    *out = x.wrapping_sub(b);
                }
            }
            Self::Sub => {
                first_out.copy_from_slice(first);
                for ((out, &x), &a) in out.iter_mut().zip(rest).zip(left) {
                    *out = x.wrapping_sub(a);
                }
            }
            Self::Average => {
                for ((out, &x), &b) in first_out.iter_mut().zip(first).zip(first_above) {
                    *out = x.wrapping_sub(b / 2);
                }
                for (((out, &x), &a), &b) in out.iter_mut().zip(rest).zip(left).zip(rest_above) {
                    *out = x.wrapping_sub((a & b) + ((a ^ b) >> 1));
                }
            }
            Self::Paeth => {
                for ((out, &x), &b) in first_out.iter_mut().zip(first).zip(first_above) {
                    *out = x.wrapping_sub(paeth_predictor(0, b, 0));
                }
                for ((((out, &x), &a), &b), &c) in out
                    .iter_mut()
                    .zip(rest)
                    .zip(left)
                    .zip(rest_above)
                    .zip(above_left)
                {
                    *out = x.wrapping_sub(paeth_predictor(a, b, c));
                }
            }
        }
    }
}

fn paeth_predictor(a: u8, b: u8, c: u8) -> u8 {
    let distance_to_a = b.max(c) - c.min(b);
    let distance_to_b = a.max(c) - c.min(a);
    let distance_to_c = if (a < c) == (c < b) {
        distance_to_a.max(distance_to_b) - distance_to_a.min(distance_to_b)
    } else {
        u8::MAX
    };
    if distance_to_a <= distance_to_b && distance_to_a <= distance_to_c {
        a
    } else if distance_to_b <= distance_to_c {
        b
    } else {
        c
    }
}

fn sum_of_signed_magnitudes(filtered: &[u8]) -> u64 {
    filtered
        .chunks(COST_CHUNK_LEN)
        .map(|chunk| {
            let sum: u32 = chunk
                .iter()
                .map(|&byte| u32::from((byte as i8).unsigned_abs()))
                .sum();
            u64::from(sum)
        })
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_paeth_predictor_picks_the_neighbour_nearest_to_left_plus_above_minus_corner() {
        for a in 0..=u8::MAX {
            for b in 0..=u8::MAX {
                for c in 0..=u8::MAX {
                    let [wide_a, wide_b, wide_c] = [a, b, c].map(i16::from);
                    let estimate = wide_a + wide_b - wide_c;
                    let nearest = [a, b, c]
                        .into_iter()
                        .min_by_key(|&n| (estimate - i16::from(n)).abs())
                        .expect("three neighbours");
                    assert_eq!(paeth_predictor(a, b, c), nearest, "{a} {b} {c}");
                }
            }
        }
    }
}
