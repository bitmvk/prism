use crate::common;
use common::*;
use prism_core::{Engine, RenderScale, Size};

const TOOL: &str = "bitmvk.monochrome";
const STOPS_OF_A_FULL_WEIGHT: f32 = 2.0;
const PURE_HUES: [(&str, [f32; 3]); 6] = [
    ("red", [0.5, 0.0, 0.0]),
    ("yellow", [0.5, 0.5, 0.0]),
    ("green", [0.0, 0.5, 0.0]),
    ("cyan", [0.0, 0.5, 0.5]),
    ("blue", [0.0, 0.0, 0.5]),
    ("magenta", [0.5, 0.0, 0.5]),
];

fn monochrome(eng: &Engine, colors: &[[f32; 3]], weights: &[(&str, f32)]) -> Vec<[f32; 3]> {
    rec2020_colors_through(eng, TOOL, colors, |p| {
        for &(hue, weight) in weights {
            p.set(hue, weight);
        }
    })
}

#[test]
fn unweighted_colors_become_greys_of_their_own_luminance() {
    let eng = engine();
    let colors = random_wide_colors(2, 200);
    for (color, grey) in colors.iter().zip(monochrome(&eng, &colors, &[])) {
        assert_near(grey, [rec2020_luminance(*color); 3], 1e-4, "unweighted");
    }
}

#[test]
fn every_output_is_neutral_and_no_weight_takes_a_color_below_black() {
    let eng = engine();
    let colors = random_wide_colors(4, 200);
    for sign in [100.0, -100.0] {
        let weights = PURE_HUES.map(|(hue, _)| (hue, sign));
        for [r, g, b] in monochrome(&eng, &colors, &weights) {
            assert_near([r, g, b], [r; 3], 1e-5, "a neutral");
            assert!(r >= 0.0 && r.is_finite(), "{r}");
        }
    }
}

#[test]
fn weights_leave_greys_alone() {
    let eng = engine();
    let greys = [0.0, 0.001, 0.18, 1.0, 5.0].map(|light| [light; 3]);
    let weights = PURE_HUES.map(|(hue, _)| (hue, 100.0));
    for (grey, out) in greys.into_iter().zip(monochrome(&eng, &greys, &weights)) {
        assert_near(out, grey, 1e-5, "a grey");
    }
}

#[test]
fn a_weight_exposes_its_own_hue_by_equal_stops_both_ways_and_no_other() {
    let eng = engine();
    let colors = PURE_HUES.map(|(_, color)| color);
    for (weighted, _) in PURE_HUES {
        for weight in [100.0f32, 50.0, -100.0] {
            let out = monochrome(&eng, &colors, &[(weighted, weight)]);
            for ((hue, color), grey) in PURE_HUES.iter().zip(out) {
                let stops = (grey[0] / rec2020_luminance(*color)).log2();
                let wanted = if *hue == weighted {
                    STOPS_OF_A_FULL_WEIGHT * weight / 100.0
                } else {
                    0.0
                };
                assert!(
                    (stops - wanted).abs() < 1e-3,
                    "{weighted} at {weight} moved {hue} by {stops}, not {wanted}"
                );
            }
        }
    }
}

#[test]
fn a_muted_color_is_weighted_less_and_the_same_at_any_exposure() {
    let eng = engine();
    let sky = [0.15f32, 0.28, 0.6];
    let colors = [sky, sky.map(|v| v * 0.01), sky.map(|v| v * 10.0)];
    let stops: Vec<f32> = monochrome(&eng, &colors, &[("blue", -100.0)])
        .iter()
        .zip(&colors)
        .map(|(grey, color)| (grey[0] / rec2020_luminance(*color)).log2())
        .collect();
    assert!(
        stops[0] < -0.5 && stops[0] > -STOPS_OF_A_FULL_WEIGHT,
        "{stops:?}"
    );
    assert!(
        stops.iter().all(|s| (s - stops[0]).abs() < 1e-3),
        "{stops:?}"
    );
}

#[test]
fn monochrome_tiles_match_the_whole() {
    assert_tiles_render_like_the_whole(Size::new(96, 64), 32, RenderScale::SOURCE, |eng| {
        let size = Size::new(96, 64);
        let mut rec = wide_gamut_record(eng, "mono-tiles", size, uv_ramp(size));
        push(eng, &mut rec, TOOL, |p| {
            p.set("red", 80.0f32);
            p.set("cyan", -60.0f32);
        });
        rec
    });
}
