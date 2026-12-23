use crate::common::*;
use prism_core::lut::LutSpace;
use prism_core::tool::Blob;
use prism_core::{Engine, ParamValue, RenderScale, Size};

const LUT: &str = "bitmvk.lut";

fn colors_through_lut(
    eng: &Engine,
    samples: Blob,
    lut: ParamValue,
    colors: &[[f32; 3]],
) -> Vec<[f32; 3]> {
    let size = Size::new(colors.len() as u32, 1);
    let mut rec = wide_gamut_record(eng, "lut-colors", size, |x, _| colors[x as usize]);
    push(eng, &mut rec, LUT, |p| p.set("lut", lut));
    rec.edit(eng.registry(), |rec| rec.put_blob(samples));
    let (pixels, _, _) = working_pixels(eng, &rec, RenderScale::SOURCE);
    pixels.into_iter().map(|[r, g, b, _]| [r, g, b]).collect()
}

fn srgb_colors() -> Vec<[f32; 3]> {
    [
        [0.18, 0.18, 0.18],
        [0.02, 0.3, 0.11],
        [0.9, 0.05, 0.4],
        [0.61, 0.62, 0.03],
        [0.0, 0.0, 0.0],
        [1.0, 1.0, 1.0],
    ]
    .map(srgb_to_wide)
    .to_vec()
}

#[test]
fn a_lut_that_changes_nothing_gives_the_photo_back_in_every_space() {
    let eng = engine();
    let colors = srgb_colors();
    for space in LutSpace::ALL {
        let samples = cube_blob(33, |rgb| rgb);
        let lut = lut_between(&samples, space, space);
        let out = colors_through_lut(&eng, samples, lut, &colors);
        for (before, after) in colors.iter().zip(out) {
            for c in 0..3 {
                assert!(
                    (after[c] - before[c]).abs() < 0.004 * before[c].abs().max(0.3),
                    "{space:?}: {before:?} became {after:?}"
                );
            }
        }
    }
}

#[test]
fn a_lut_between_two_spaces_converts_from_the_one_and_to_the_other() {
    let eng = engine();
    let grey_code = LutSpace::SonySLog3Cine.curve().encode(0.18) as f32;
    let samples = cube_blob(33, |_| [grey_code; 3]);
    let lut = lut_between(&samples, LutSpace::Srgb, LutSpace::SonySLog3Cine);
    for out in colors_through_lut(&eng, samples, lut, &srgb_colors()) {
        assert_near(out, [0.18; 3], 0.005, "the grey every colour maps to");
    }
}

#[test]
fn light_past_the_range_of_a_lut_keeps_its_brightness_and_its_order() {
    let eng = engine();
    let lights = [0.9, 1.0, 1.1, 2.0, 8.0];
    let samples = cube_blob(17, |rgb| rgb.map(|v| v * v));
    let lut = srgb_lut(&samples);
    let out = colors_through_lut(&eng, samples, lut, &lights.map(|v| [v; 3]));
    for pair in out.windows(2) {
        assert!(pair[1][1] > pair[0][1], "{out:?}");
    }
    for (light, out) in lights.into_iter().zip(&out).skip(1) {
        assert_near(*out, [light; 3], 0.005, "white and brighter");
    }
}

#[test]
fn a_color_outside_the_input_space_moves_to_its_edge_and_keeps_its_hue() {
    let eng = engine();
    let samples = cube_blob(33, |rgb| rgb);
    let lut = srgb_lut(&samples);
    let wide_green = srgb_to_wide([-0.1, 0.5, 0.05]);
    let out = colors_through_lut(&eng, samples, lut, &[wide_green])[0];
    assert!(lowest(wide_to_srgb(out)) > -1e-3, "{:?}", wide_to_srgb(out));
    let turned = hue_difference(wide_oklch(out)[2], wide_oklch(wide_green)[2]);
    assert!(turned.abs() < 6.0, "turned by {turned} degrees");
}

#[test]
fn a_large_lut_is_read_at_every_one_of_its_points() {
    let eng = engine();
    const SIZE: usize = 65;
    let point_between_those_of_a_33_lut = 31.0 / (SIZE - 1) as f32;
    let spike = |v: f32| (v - point_between_those_of_a_33_lut).abs() < 1e-4;
    let samples = cube_blob(SIZE, |rgb| {
        if rgb.iter().all(|v| spike(*v)) {
            [1.0; 3]
        } else {
            [0.0; 3]
        }
    });
    let light = srgb_decode(point_between_those_of_a_33_lut);
    let lut = srgb_lut(&samples);
    let out = colors_through_lut(&eng, samples, lut, &[[light; 3]])[0];
    assert!(out[1] > 0.95, "{out:?}");
}

#[test]
fn two_luts_of_different_sizes_in_one_photo_both_apply() {
    let eng = engine();
    let (halves, inverted) = (
        cube_blob(5, |rgb| rgb.map(|v| v / 2.0)),
        cube_blob(33, |rgb| rgb.map(|v| 1.0 - v)),
    );
    let mut rec = wide_gamut_record(&eng, "two-luts", Size::new(4, 4), |_, _| [1.0; 3]);
    for samples in [&halves, &inverted] {
        push(&eng, &mut rec, LUT, |p| p.set("lut", srgb_lut(samples)));
    }
    rec.edit(eng.registry(), |rec| {
        rec.put_blob(halves);
        rec.put_blob(inverted);
    });
    let (pixels, _, _) = working_pixels(&eng, &rec, RenderScale::SOURCE);
    let [r, g, b, _] = pixels[0];
    assert_near(
        [r, g, b],
        [srgb_decode(0.5); 3],
        0.005,
        "half, then inverted",
    );
}
