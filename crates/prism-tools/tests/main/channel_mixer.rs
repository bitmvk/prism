use crate::common;
use common::*;
use prism_core::geom::Mat3;
use prism_core::testing::Gaussian;
use prism_core::{Engine, ParamValue, RenderScale, Size};

const TOOL: &str = "bitmvk.channel_mixer";

#[derive(Clone, Copy)]
struct Options {
    keep_neutrals: bool,
    preserve_luminance: bool,
    limit_to_gamut: bool,
}

const DEFAULTS: Options = Options {
    keep_neutrals: true,
    preserve_luminance: false,
    limit_to_gamut: true,
};
const PLAIN_MATRIX: Options = Options {
    keep_neutrals: false,
    preserve_luminance: false,
    limit_to_gamut: false,
};

const SWAP_RED_AND_BLUE: Mat3 = Mat3([[0.0, 0.0, 1.0], [0.0, 1.0, 0.0], [1.0, 0.0, 0.0]]);
const SATURATING: Mat3 = Mat3([[1.4, -0.2, -0.2], [-0.2, 1.4, -0.2], [-0.2, -0.2, 1.4]]);

fn mixed(eng: &Engine, colors: &[[f32; 3]], matrix: Mat3, options: Options) -> Vec<[f32; 3]> {
    rec2020_colors_through(eng, TOOL, colors, |p| {
        p.set("matrix", ParamValue::Matrix3(matrix));
        p.set("keep_neutrals", options.keep_neutrals);
        p.set("preserve_luminance", options.preserve_luminance);
        p.set("limit_to_gamut", options.limit_to_gamut);
    })
}

fn peak([r, g, b]: [f32; 3]) -> f32 {
    r.max(g).max(b)
}

fn random_matrices(count: usize) -> Vec<Mat3> {
    let mut random = Gaussian::seeded(17);
    (0..count)
        .map(|_| Mat3([(); 3].map(|_| [(); 3].map(|_| f64::from(random.draw().clamp(-2.0, 2.0))))))
        .collect()
}

#[test]
fn each_row_of_the_matrix_builds_the_output_channel_it_is_labelled_with() {
    let eng = engine();
    let matrix = Mat3([[0.9, 0.2, -0.1], [0.05, 0.7, 0.3], [0.4, -0.3, 1.1]]);
    let color = [0.3, 0.5, 0.2];
    let out = mixed(&eng, &[color], matrix, PLAIN_MATRIX);
    let wanted = matrix.apply(color.map(f64::from)).map(|v| v as f32);
    assert_near(out[0], wanted, 1e-5, "the plain matrix");
}

#[test]
fn keeping_neutrals_leaves_every_grey_unchanged_for_any_matrix() {
    let eng = engine();
    let greys = [0.0, 0.001, 0.18, 1.0, 6.0].map(|light| [light; 3]);
    let mut matrices = random_matrices(40);
    matrices.push(Mat3([[0.0; 3]; 3]));
    for matrix in matrices {
        for preserve_luminance in [false, true] {
            let options = Options {
                preserve_luminance,
                ..DEFAULTS
            };
            let out = mixed(&eng, &greys, matrix, options);
            for (grey, out) in greys.into_iter().zip(out) {
                assert_near(out, grey, 1e-4, &format!("{matrix:?}"));
            }
        }
    }
}

#[test]
fn every_cell_still_acts_while_neutrals_are_kept() {
    let eng = engine();
    let color = [0.4, 0.2, 0.1];
    for cell in 0..9 {
        let mut matrix = Mat3::IDENTITY;
        matrix.0[cell / 3][cell % 3] += 0.3;
        let out = mixed(&eng, &[color], matrix, DEFAULTS)[0];
        let moved = (out[cell / 3] - color[cell / 3]).abs();
        assert!(moved > 1e-3, "cell {cell} moved its channel by {moved}");
    }
}

#[test]
fn preserving_luminance_leaves_luminance_unchanged_for_any_matrix() {
    let eng = engine();
    let colors = random_wide_colors(5, 200);
    for matrix in random_matrices(20).into_iter().chain([SWAP_RED_AND_BLUE]) {
        for limit_to_gamut in [false, true] {
            let options = Options {
                preserve_luminance: true,
                limit_to_gamut,
                ..DEFAULTS
            };
            let out = mixed(&eng, &colors, matrix, options);
            for (before, after) in colors.iter().zip(out) {
                let (wanted, got) = (rec2020_luminance(*before), rec2020_luminance(after));
                assert!(
                    (got - wanted).abs() <= 1e-3 * wanted.max(1e-2),
                    "{before:?} became {after:?}: {got}, not {wanted}"
                );
            }
        }
    }
}

#[test]
fn a_limited_mix_never_goes_further_outside_the_gamut_than_its_input() {
    let eng = engine();
    let mut colors = random_wide_colors(8, 200);
    colors.extend([
        [0.02, 0.03, 0.9],
        [-0.02, 0.1, 0.3],
        [-0.001, -0.002, 0.0005],
        [-0.01, -0.01, -0.02],
        [0.0; 3],
    ]);
    let mut matrices = random_matrices(40);
    matrices.extend([
        SATURATING,
        Mat3([[-1.0, 0.0, 0.0], [0.0, -1.0, 0.0], [0.0, 0.0, -1.0]]),
    ]);
    for matrix in matrices {
        for preserve_luminance in [false, true] {
            for keep_neutrals in [false, true] {
                let options = Options {
                    preserve_luminance,
                    keep_neutrals,
                    limit_to_gamut: true,
                };
                let out = mixed(&eng, &colors, matrix, options);
                for (before, after) in colors.iter().zip(out) {
                    let most_below_zero = if peak(*before) > 0.0 {
                        lowest(*before).min(0.0) * peak(after).max(0.0) / peak(*before)
                    } else {
                        f32::NEG_INFINITY
                    };
                    assert!(
                        lowest(after) >= most_below_zero - 1e-5,
                        "{before:?} became {after:?}"
                    );
                    assert!(
                        after.iter().all(|v| v.abs() < 20.0),
                        "{before:?} blew up to {after:?}"
                    );
                }
            }
        }
    }
}

#[test]
fn the_gamut_limit_acts_only_while_it_is_on() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let led = [0.061, 0.039, 0.809];
    let unlimited = Options {
        limit_to_gamut: false,
        ..DEFAULTS
    };
    assert!(lowest(mixed(&eng, &[led], SATURATING, unlimited)[0]) < -0.05);
    let limited = mixed(&eng, &[led], SATURATING, DEFAULTS)[0];
    assert!(lowest(limited) >= 0.0, "{limited:?}");
    assert!(limited[2] > 10.0 * limited[0], "still blue: {limited:?}");

    let muted = [0.3, 0.25, 0.2];
    assert_eq!(
        mixed(&eng, &[muted], SATURATING, DEFAULTS),
        mixed(&eng, &[muted], SATURATING, unlimited),
        "a colour well inside the gamut is mixed the same either way"
    );
}

#[test]
fn a_barely_moved_matrix_barely_moves_saturated_colors() {
    let eng = engine();
    let mut matrix = Mat3::IDENTITY;
    matrix.0[0][1] = 0.002;
    let colors = [
        [0.7, 0.001, 0.0],
        [0.0, 0.5, 0.002],
        [-0.03, 0.02, 0.9],
        [-0.001, 0.0004, -0.0002],
    ];
    for (before, after) in colors.iter().zip(mixed(&eng, &colors, matrix, DEFAULTS)) {
        for c in 0..3 {
            assert!(
                (after[c] - before[c]).abs() < 3e-3,
                "{before:?} became {after:?}"
            );
        }
    }
}

#[test]
fn mixed_tiles_match_the_whole() {
    assert_tiles_render_like_the_whole(Size::new(96, 64), 32, RenderScale::SOURCE, |eng| {
        let size = Size::new(96, 64);
        let mut rec = wide_gamut_record(eng, "mixer-tiles", size, uv_ramp(size));
        push(eng, &mut rec, TOOL, |p| {
            p.set("matrix", ParamValue::Matrix3(SATURATING));
            p.set("preserve_luminance", true);
        });
        rec
    });
}
