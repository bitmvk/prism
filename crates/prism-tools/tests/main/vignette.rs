use crate::common::*;
use crate::picture_quality::detailed_scene;
use prism_core::{Engine, RenderScale, Size};

const VIGNETTE: &str = "bitmvk.vignette";
const GREY: f32 = 0.18;
const STOPS_AT_FULL_AMOUNT: f32 = 2.0;

fn vignetted(
    eng: &Engine,
    params: &[(&str, f32)],
    size: Size,
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 3]> {
    wide_pixels_through(eng, VIGNETTE, size, scene, |p| {
        for &(key, value) in params {
            p.set(key, value);
        }
    })
}

fn stops_at(px: &[[f32; 3]], size: Size, x: u32, y: u32) -> f32 {
    (px[(y * size.w + x) as usize][1] / GREY).log2()
}

#[test]
fn every_corner_gets_exactly_the_amount_whatever_the_shape() {
    const CORNER_PIXELS_SIT_HALF_A_PIXEL_INSIDE: f32 = 0.03;
    let eng = engine();
    let frames = [
        Size::new(400, 400),
        Size::new(600, 400),
        Size::new(400, 711),
        Size::new(900, 300),
    ];
    for size in frames {
        for midpoint in [0.0, 50.0, 100.0] {
            for roundness in [-100.0, -40.0, 0.0, 50.0, 100.0] {
                for feather in [20.0, 50.0, 100.0] {
                    for amount in [-100.0, 60.0] {
                        let params = [
                            ("amount", amount),
                            ("midpoint", midpoint),
                            ("roundness", roundness),
                            ("feather", feather),
                        ];
                        let px = vignetted(&eng, &params, size, |_, _| [GREY; 3]);
                        let wanted = amount / 100.0 * STOPS_AT_FULL_AMOUNT;
                        for (x, y) in [
                            (0, 0),
                            (size.w - 1, 0),
                            (0, size.h - 1),
                            (size.w - 1, size.h - 1),
                        ] {
                            let got = stops_at(&px, size, x, y);
                            assert!(
                                (got - wanted).abs()
                                    < CORNER_PIXELS_SIT_HALF_A_PIXEL_INSIDE * wanted.abs(),
                                "{size:?} {params:?}: {got} stops in a corner, not {wanted}"
                            );
                        }
                        let centre = stops_at(&px, size, size.w / 2, size.h / 2);
                        assert!(
                            centre.abs() < 1e-5,
                            "{size:?} {params:?}: {centre} stops in the centre"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn the_centre_of_a_tiny_frame_is_untouched() {
    let eng = engine();
    for size in [
        Size::new(1, 1),
        Size::new(3, 3),
        Size::new(5, 3),
        Size::new(9, 1),
    ] {
        for feather in [0.0, 50.0, 100.0] {
            let params = [("amount", -100.0), ("midpoint", 0.0), ("feather", feather)];
            let px = vignetted(&eng, &params, size, |_, _| [GREY; 3]);
            assert_eq!(stops_at(&px, size, size.w / 2, size.h / 2), 0.0, "{size:?}");
            assert!(px.iter().flatten().all(|v| v.is_finite()));
        }
    }
}

fn stops_at_the_middle_of_each_side(eng: &Engine, roundness: f32) -> (f32, f32) {
    const SIZE: Size = Size { w: 600, h: 300 };
    let params = [
        ("amount", -100.0),
        ("roundness", roundness),
        ("feather", 60.0),
    ];
    let px = vignetted(eng, &params, SIZE, |_, _| [GREY; 3]);
    (
        stops_at(&px, SIZE, 0, SIZE.h / 2),
        stops_at(&px, SIZE, SIZE.w / 2, 0),
    )
}

#[test]
fn roundness_goes_from_a_rectangle_over_an_ellipse_to_a_circle() {
    let eng = engine();
    let (ellipse_side, ellipse_top) = stops_at_the_middle_of_each_side(&eng, 0.0);
    assert!(
        (ellipse_side - ellipse_top).abs() < 0.02,
        "an ellipse fills the frame evenly"
    );

    let (box_side, box_top) = stops_at_the_middle_of_each_side(&eng, -100.0);
    assert!(
        (box_side - box_top).abs() < 0.02,
        "a rectangle fills the frame evenly"
    );
    assert!(
        box_side < ellipse_side - 0.3,
        "{box_side} against {ellipse_side}"
    );
    assert!(
        box_side < -1.4,
        "a rectangle darkens whole borders: {box_side}"
    );

    let (circle_side, circle_top) = stops_at_the_middle_of_each_side(&eng, 100.0);
    assert!(
        circle_side < -1.0 && circle_top > -0.1,
        "{circle_side} {circle_top}"
    );
}

#[test]
fn roundness_passes_zero_without_a_jump() {
    let eng = engine();
    let sides = [-0.5, 0.0, 0.5].map(|r| stops_at_the_middle_of_each_side(&eng, r).0);
    assert!((sides[0] - sides[1]).abs() < 0.02 && (sides[2] - sides[1]).abs() < 0.02);
}

fn corner_lights(eng: &Engine, amount: f32, highlights: f32) -> Vec<(f32, f32)> {
    const LIGHTS: usize = 64;
    const SIZE: Size = Size { w: 64, h: 64 };
    (0..LIGHTS)
        .map(|at| light_at_ev(-6.0 + at as f32 * 12.0 / LIGHTS as f32))
        .map(|light| {
            let params = [("amount", amount), ("highlights", highlights)];
            (
                light,
                vignetted(eng, &params, SIZE, |_, _| [light; 3])[0][1],
            )
        })
        .collect()
}

#[test]
fn keeping_highlights_never_puts_a_brighter_light_below_a_darker_one() {
    let eng = engine();
    for amount in [-100.0, -50.0, 50.0, 100.0] {
        for highlights in [50.0, 100.0] {
            for pair in corner_lights(&eng, amount, highlights).windows(2) {
                assert!(
                    pair[1].1 > pair[0].1,
                    "amount {amount}, highlights {highlights}: {pair:?}"
                );
            }
        }
    }
}

#[test]
fn full_highlights_keep_white_white_and_grey_darkens_as_before() {
    let eng = engine();
    for amount in [-100.0, 100.0] {
        for (light, got) in corner_lights(&eng, amount, 100.0) {
            if light >= 1.0 {
                assert!(
                    (got / light - 1.0).abs() < 1e-4,
                    "{amount}: {light} becomes {got}"
                );
            }
        }
    }
    let darkened = |highlights: f32| corner_lights(&eng, -100.0, highlights);
    for ((light, kept), (_, plain)) in darkened(100.0).into_iter().zip(darkened(0.0)) {
        if light <= GREY {
            assert!(
                (kept / plain - 1.0).abs() < 1e-5,
                "{light}: {kept}, not {plain}"
            );
        }
    }
}

#[test]
fn a_vignette_keeps_the_color_of_the_light() {
    let eng = engine();
    let color = [0.9, 0.4, 0.1];
    for (amount, highlights) in [(-100.0, 0.0), (-100.0, 100.0), (100.0, 100.0)] {
        let params = [("amount", amount), ("highlights", highlights)];
        for px in vignetted(&eng, &params, Size::new(96, 64), |_, _| color) {
            let gain = px[0] / color[0];
            assert!((px[1] / color[1] / gain - 1.0).abs() < 1e-5);
            assert!((px[2] / color[2] / gain - 1.0).abs() < 1e-5);
        }
    }
}

#[test]
fn a_vignette_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 517, h: 303 };
    for (roundness, scale) in [(-70.0, 1.0), (0.0, 1.0), (80.0, 0.5)] {
        assert_tiles_render_like_the_whole(SIZE, 96, RenderScale::new(scale), |eng| {
            let mut rec = wide_gamut_record(eng, "vignette-tiles", SIZE, detailed_scene(SIZE));
            push(eng, &mut rec, VIGNETTE, |p| {
                p.set("amount", -80.0f32);
                p.set("roundness", roundness as f32);
                p.set("highlights", 60.0f32);
            });
            rec
        });
    }
}
