use super::{BLOCK_LEN, BLOCK_SIDE, Block};

const CONSTANT_BITS: u32 = 13;
const ROW_PASS_EXTRA_BITS: u32 = 2;
const ROW_SHIFT: u32 = CONSTANT_BITS - ROW_PASS_EXTRA_BITS;
const COLUMN_SHIFT: u32 = CONSTANT_BITS + ROW_PASS_EXTRA_BITS;
const ROW_ROUNDING: i32 = 1 << (ROW_SHIFT - 1);
const COLUMN_EVEN_ROUNDING: i32 = 1 << (COLUMN_SHIFT - 1);
const COLUMN_ODD_ROUNDING_IS_THE_ROW_ONE: i32 = ROW_ROUNDING;
const LEVEL_SHIFT_OF_A_ROW: i32 = 8 * 128;

const FIX_0_298631336: i32 = 2446;
const FIX_0_390180644: i32 = 3196;
const FIX_0_541196100: i32 = 4433;
const FIX_0_765366865: i32 = 6270;
const FIX_0_899976223: i32 = 7373;
const FIX_1_175875602: i32 = 9633;
const FIX_1_501321110: i32 = 12_299;
const FIX_1_847759065: i32 = 15_137;
const FIX_1_961570560: i32 = 16_069;
const FIX_2_053119869: i32 = 16_819;
const FIX_2_562915447: i32 = 20_995;
const FIX_3_072711026: i32 = 25_172;

type Lines = [[i32; BLOCK_SIDE]; BLOCK_SIDE];

struct Butterfly {
    sums: [i32; 4],
    differences: [i32; 4],
}

#[inline(always)]
fn butterfly([a, b, c, d, e, f, g, h]: [i32; BLOCK_SIDE]) -> Butterfly {
    Butterfly {
        sums: [a + h, b + g, c + f, d + e],
        differences: [a - h, b - g, c - f, d - e],
    }
}

#[inline(always)]
fn rotated_even_pair(t12: i32, t13: i32, rounding: i32, shift: u32) -> [i32; 2] {
    let z1 = (t12 + t13) * FIX_0_541196100 + rounding;
    [
        (z1 + t12 * FIX_0_765366865) >> shift,
        (z1 - t13 * FIX_1_847759065) >> shift,
    ]
}

#[inline(always)]
fn odd_outputs([t0, t1, t2, t3]: [i32; 4], rounding: i32, shift: u32) -> [i32; 4] {
    let (t12, t13) = (t0 + t2, t1 + t3);
    let z1 = (t12 + t13) * FIX_1_175875602 + rounding;
    let t12 = t12 * -FIX_0_390180644 + z1;
    let t13 = t13 * -FIX_1_961570560 + z1;

    let z1 = (t0 + t3) * -FIX_0_899976223;
    let first = t0 * FIX_1_501321110 + z1 + t12;
    let seventh = t3 * FIX_0_298631336 + z1 + t13;

    let z1 = (t1 + t2) * -FIX_2_562915447;
    let third = t1 * FIX_3_072711026 + z1 + t13;
    let fifth = t2 * FIX_2_053119869 + z1 + t12;

    [
        first >> shift,
        third >> shift,
        fifth >> shift,
        seventh >> shift,
    ]
}

#[inline(always)]
fn row_pass(line: [i32; BLOCK_SIDE]) -> [i32; BLOCK_SIDE] {
    let Butterfly {
        sums: [s0, s1, s2, s3],
        differences,
    } = butterfly(line);
    let (t10, t12, t11, t13) = (s0 + s3, s0 - s3, s1 + s2, s1 - s2);
    let [second, sixth] = rotated_even_pair(t12, t13, ROW_ROUNDING, ROW_SHIFT);
    let [first, third, fifth, seventh] = odd_outputs(differences, ROW_ROUNDING, ROW_SHIFT);
    [
        (t10 + t11 - LEVEL_SHIFT_OF_A_ROW) << ROW_PASS_EXTRA_BITS,
        first,
        second,
        third,
        (t10 - t11) << ROW_PASS_EXTRA_BITS,
        fifth,
        sixth,
        seventh,
    ]
}

#[inline(always)]
fn column_pass(line: [i32; BLOCK_SIDE]) -> [i32; BLOCK_SIDE] {
    let Butterfly {
        sums: [s0, s1, s2, s3],
        differences,
    } = butterfly(line);
    let t10 = s0 + s3 + (1 << (ROW_PASS_EXTRA_BITS - 1));
    let (t12, t11, t13) = (s0 - s3, s1 + s2, s1 - s2);
    let [second, sixth] = rotated_even_pair(t12, t13, COLUMN_EVEN_ROUNDING, COLUMN_SHIFT);
    let [first, third, fifth, seventh] = odd_outputs(
        differences,
        COLUMN_ODD_ROUNDING_IS_THE_ROW_ONE,
        COLUMN_SHIFT,
    );
    [
        (t10 + t11) >> ROW_PASS_EXTRA_BITS,
        first,
        second,
        third,
        (t10 - t11) >> ROW_PASS_EXTRA_BITS,
        fifth,
        sixth,
        seventh,
    ]
}

#[inline(always)]
fn side_by_side(lines: &Lines, pass: impl Fn([i32; BLOCK_SIDE]) -> [i32; BLOCK_SIDE]) -> Lines {
    let mut out = [[0; BLOCK_SIDE]; BLOCK_SIDE];
    for lane in 0..BLOCK_SIDE {
        let line = pass([
            lines[0][lane],
            lines[1][lane],
            lines[2][lane],
            lines[3][lane],
            lines[4][lane],
            lines[5][lane],
            lines[6][lane],
            lines[7][lane],
        ]);
        for (position, value) in line.into_iter().enumerate() {
            out[position][lane] = value;
        }
    }
    out
}

fn transposed(lines: &Lines) -> Lines {
    std::array::from_fn(|y| std::array::from_fn(|x| lines[x][y]))
}

pub(super) fn forward(samples: &[u8; BLOCK_LEN]) -> Block {
    let sample_columns: Lines =
        std::array::from_fn(|x| std::array::from_fn(|y| i32::from(samples[y * BLOCK_SIDE + x])));
    let rows_transformed = transposed(&side_by_side(&sample_columns, row_pass));
    let transformed = side_by_side(&rows_transformed, column_pass);
    let mut block = [0; BLOCK_LEN];
    block.copy_from_slice(transformed.as_flattened());
    block
}
