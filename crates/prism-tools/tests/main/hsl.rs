use crate::common;
use common::*;
use prism_core::render::{Coverage, NEVER_STALE, Render};
use prism_core::testing::Gaussian;
use prism_core::{
    Combine, Engine, ParamValue, Params, RenderRequest, RenderScale, Size, StackEntry,
};

const TOOL: &str = "bitmvk.hsl";
const BAND_HUES: [f32; 8] = [25.0, 55.0, 100.0, 140.0, 195.0, 255.0, 295.0, 340.0];
const ORANGE: usize = 1;
const GREEN: usize = 3;
const BLUE: usize = 5;

#[derive(Clone, Copy, Default)]
struct Band {
    hue: f32,
    sat: f32,
    lum: f32,
}

type Bands = [Band; 8];

fn set_bands(p: &mut Params, bands: Bands) {
    let items = bands.map(|band| {
        let fields = [("hue", band.hue), ("sat", band.sat), ("lum", band.lum)];
        ParamValue::Struct(
            fields
                .map(|(key, v)| (key.to_string(), ParamValue::Float(v)))
                .into(),
        )
    });
    p.set("bands", ParamValue::List(items.into()));
}

fn only(band: usize, adjusted: Band) -> Bands {
    let mut bands = Bands::default();
    bands[band] = adjusted;
    bands
}

fn darkened(band: usize) -> Bands {
    only(
        band,
        Band {
            lum: -100.0,
            ..Band::default()
        },
    )
}

const PATCH: Size = Size { w: 64, h: 64 };

fn flat_patch(eng: &Engine, color: [f32; 3], bands: Bands) -> [f32; 3] {
    let pixels = wide_pixels_through(eng, TOOL, PATCH, |_, _| color, |p| set_bands(p, bands));
    pixels[(PATCH.w * PATCH.h / 2 + PATCH.w / 2) as usize]
}

fn from_srgb_code(code: [u8; 3]) -> [f32; 3] {
    srgb_to_wide(code.map(|v| srgb_decode(f32::from(v) / 255.0)))
}

fn relative_luminance_noise(pixels: &[[f32; 3]]) -> f32 {
    let light: Vec<f64> = pixels
        .iter()
        .map(|&p| f64::from(wide_luminance(p)))
        .collect();
    let mean = light.iter().sum::<f64>() / light.len() as f64;
    let variance = light.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / light.len() as f64;
    (variance.sqrt() / mean) as f32
}

#[test]
fn darkening_a_sky_or_a_face_does_not_turn_color_noise_into_luminance_noise() {
    const NOISE_PER_LIGHT: f32 = 0.05;
    const MOST_AMPLIFICATION: f32 = 1.15;
    let eng = engine();
    let patches = [
        ("blue sky", [92, 148, 210], BLUE),
        ("pale sky", [150, 185, 220], BLUE),
        ("medium skin", [198, 134, 102], ORANGE),
        ("light skin", [235, 195, 170], ORANGE),
    ];
    for (name, code, band) in patches {
        let color = from_srgb_code(code);
        let mut random = Gaussian::seeded(9);
        let noisy: Vec<[f32; 3]> = (0..PATCH.w * PATCH.h)
            .map(|_| color.map(|v| v * (1.0 + NOISE_PER_LIGHT * random.draw())))
            .collect();
        let scene = |x, y| noisy[(y * PATCH.w + x) as usize];
        let out = wide_pixels_through(&eng, TOOL, PATCH, scene, |p| set_bands(p, darkened(band)));
        let amplified = relative_luminance_noise(&out) / relative_luminance_noise(&noisy);
        assert!(
            amplified < MOST_AMPLIFICATION,
            "{name}: noise grew {amplified} times"
        );
        let darkened_by = (wide_luminance(out[0]) / wide_luminance(noisy[0])).log2();
        assert!(darkened_by < -0.4, "{name}: only {darkened_by} stops");
    }
}

#[test]
fn an_edit_does_the_same_to_a_surface_at_any_exposure() {
    let eng = engine();
    let bands = [Band {
        hue: 40.0,
        sat: 30.0,
        lum: -60.0,
    }; 8];
    for code in [[198, 134, 102], [92, 148, 210], [135, 128, 120]] {
        let color = from_srgb_code(code);
        let as_lit = flat_patch(&eng, color, bands);
        for exposure in [0.002f32, 0.05, 0.4, 8.0] {
            let out = flat_patch(&eng, color.map(|v| v * exposure), bands);
            let brought_back = out.map(|v| v / exposure);
            assert_near(
                brought_back,
                as_lit,
                2e-3,
                &format!("{code:?} at {exposure}"),
            );
        }
    }
}

#[test]
fn neutrals_stay_put_and_a_faint_cast_is_hardly_boosted() {
    let eng = engine();
    let everything_up = [Band {
        hue: 100.0,
        sat: 100.0,
        lum: 100.0,
    }; 8];
    for light in [0.001f32, 0.18, 1.0, 4.0] {
        let out = flat_patch(&eng, [light; 3], everything_up);
        assert_near(out, [light; 3], 1e-3, "a grey");
    }
    let faint_cast = wide_from_oklch([0.6, 0.006, 70.0]);
    let boosted = wide_oklch(flat_patch(&eng, faint_cast, everything_up));
    assert!(boosted[1] / boosted[0] < 1.2 * 0.01, "{boosted:?}");
}

const HUE_STEPS_PER_DEGREE: u32 = 2;
const HUE_SWEEP: Size = Size {
    w: 360 * HUE_STEPS_PER_DEGREE,
    h: 8,
};

fn hue_sweep(eng: &Engine, bands: Bands) -> Vec<f32> {
    let scene = |x: u32, _| {
        let hue = x as f32 / HUE_STEPS_PER_DEGREE as f32;
        wide_from_oklch([0.6, 0.09, hue])
    };
    let pixels = wide_pixels_through(eng, TOOL, HUE_SWEEP, scene, |p| set_bands(p, bands));
    pixels[..HUE_SWEEP.w as usize]
        .iter()
        .map(|&rgb| wide_oklch(rgb)[2])
        .collect()
}

#[test]
fn opposed_hue_sliders_never_swap_two_hues() {
    let eng = engine();
    let turned = |hue: f32| Band {
        hue,
        ..Band::default()
    };
    let mut edits: Vec<(String, Bands)> = (0..8)
        .flat_map(|i| [(i, 100.0f32), (i, -100.0)])
        .map(|(i, hue)| {
            let mut bands = only(i, turned(hue));
            bands[(i + 1) % 8] = turned(-hue);
            (format!("band {i} at {hue}"), bands)
        })
        .collect();
    edits.push((
        "alternating".into(),
        std::array::from_fn(|i| turned(if i % 2 == 0 { 100.0 } else { -100.0 })),
    ));
    const SEAM_PX: usize = 24;
    for (name, bands) in edits {
        let hues = hue_sweep(&eng, bands);
        let inside = SEAM_PX..hues.len() - SEAM_PX;
        for (i, pair) in hues[inside].windows(2).enumerate() {
            let ahead = hue_difference(pair[1], pair[0]);
            assert!(
                ahead > 0.0,
                "{name}: hue runs back by {ahead} at {} degrees",
                (i + SEAM_PX) as f32 / HUE_STEPS_PER_DEGREE as f32
            );
        }
    }
}

#[test]
fn a_hue_slider_moves_its_band_most_of_the_way_to_the_middle_of_the_gap() {
    const REACH: f32 = 0.45;
    const GATE: f32 = 0.15 * 0.15 / (0.15 * 0.15 + 0.03 * 0.03);
    let eng = engine();
    for (band, hue) in BAND_HUES.into_iter().enumerate() {
        let color = wide_from_oklch([0.6, 0.09, hue]);
        for (slider, neighbour) in [(100.0, (band + 1) % 8), (-100.0, (band + 7) % 8)] {
            let edit = only(
                band,
                Band {
                    hue: slider,
                    ..Band::default()
                },
            );
            let moved = hue_difference(wide_oklch(flat_patch(&eng, color, edit))[2], hue);
            let wanted = REACH * GATE * hue_difference(BAND_HUES[neighbour], hue);
            assert!(
                (moved - wanted).abs() < 0.2,
                "band {band} at {slider}: {moved}, not {wanted}"
            );
        }
    }
}

#[test]
fn a_band_leaves_far_hues_exactly_as_they_were() {
    let eng = engine();
    let everything = Band {
        hue: 100.0,
        sat: 100.0,
        lum: -100.0,
    };
    let wide_blue = [-0.02, 0.05, 0.6];
    let edit = only(ORANGE, everything);
    assert_eq!(flat_patch(&eng, wide_blue, edit), wide_blue);
}

#[test]
fn a_thin_line_is_selected_by_its_own_color() {
    const LINE: std::ops::Range<u32> = 31..33;
    let eng = engine();
    let red = wide_from_oklch([0.6, 0.12, 25.0]);
    let green = wide_from_oklch([0.6, 0.12, 140.0]);
    let scene = |x: u32, _| if LINE.contains(&x) { red } else { green };
    let out = wide_pixels_through(&eng, TOOL, PATCH, scene, |p| set_bands(p, darkened(GREEN)));
    let row = (PATCH.w * PATCH.h / 2) as usize;
    for x in LINE {
        assert_near(out[row + x as usize], red, 0.05, "a red line on green");
    }
    let beside = wide_luminance(out[row + 8]) / wide_luminance(green);
    assert!(beside < 0.5, "the green itself darkens, to {beside}");
}

#[test]
fn boosted_colors_gain_no_negative_channel_and_wide_ones_are_not_pulled_in() {
    let eng = engine();
    let boosted = [Band {
        hue: 100.0,
        sat: 100.0,
        lum: 0.0,
    }; 8];
    for color in random_wide_colors(3, 40) {
        let out = wide_to_rec2020(flat_patch(&eng, rec2020_to_wide(color), boosted));
        let rounding = 1e-4 * rec2020_luminance(out).max(0.1);
        assert!(lowest(out) >= -rounding, "{color:?} became {out:?}");
    }
    let wide_green = rec2020_to_wide([-0.05, 0.3, 0.02]);
    let slight = [Band {
        sat: 0.5,
        ..Band::default()
    }; 8];
    let out = flat_patch(&eng, wide_green, slight);
    assert_near(out, wide_green, 5e-3, "an out-of-gamut green");
}

#[test]
fn noise_around_black_stays_finite_and_around_black() {
    const READ_NOISE: f32 = 1e-4;
    const FULL_LUMINANCE_GAIN: f32 = 4.0;
    const MOST_SPREAD_BY_A_HUE_TURN: f32 = 3.0;
    let eng = engine();
    let mut random = Gaussian::seeded(21);
    let mut noisy: Vec<[f32; 3]> = (0..PATCH.w * PATCH.h)
        .map(|_| [(); 3].map(|_| random.draw() * READ_NOISE))
        .collect();
    noisy[0] = [0.0; 3];
    let everything_up = [Band {
        hue: 100.0,
        sat: 100.0,
        lum: 100.0,
    }; 8];
    let scene = |x, y| noisy[(y * PATCH.w + x) as usize];
    let out = wide_pixels_through(&eng, TOOL, PATCH, scene, |p| set_bands(p, everything_up));
    assert_eq!(out[0], [0.0; 3], "black stays black");
    let loudest = |pixels: &[[f32; 3]]| {
        let channels = pixels.iter().flatten();
        channels.fold(0.0f32, |loudest, v| loudest.max(v.abs()))
    };
    let amplified = loudest(&out) / loudest(&noisy);
    assert!(
        amplified <= FULL_LUMINANCE_GAIN * MOST_SPREAD_BY_A_HUE_TURN,
        "noise grew {amplified} times"
    );
}

#[test]
fn adjusted_tiles_match_the_whole() {
    for scale in [RenderScale::SOURCE, RenderScale::new(0.5)] {
        assert_tiles_render_like_the_whole(Size::new(256, 192), 64, scale, |eng| {
            let size = Size::new(256, 192);
            let scene = crate::picture_quality::detailed_scene(size);
            let mut rec = wide_gamut_record(eng, "hsl-tiles", size, scene);
            push(eng, &mut rec, TOOL, |p| {
                set_bands(
                    p,
                    std::array::from_fn(|i| Band {
                        hue: 80.0 - 20.0 * i as f32,
                        sat: 15.0 * i as f32 - 40.0,
                        lum: 60.0 - 18.0 * i as f32,
                    }),
                )
            });
            rec
        });
    }
}

const TEAL_HUE: f32 = 195.0;
const TEAL: [f32; 3] = [0.6, 0.09, TEAL_HUE];

#[derive(Clone, Copy)]
struct Picked {
    color: [f32; 3],
    tolerance: f32,
    change: Band,
}

const DARKER: Band = Band {
    hue: 0.0,
    sat: 0.0,
    lum: -50.0,
};

fn picked_teal(tolerance: f32, change: Band) -> Picked {
    Picked {
        color: wide_from_oklch(TEAL),
        tolerance,
        change,
    }
}

fn set_picked(p: &mut Params, picked: &[Picked]) {
    let items = picked.iter().map(|picked| {
        let Band { hue, sat, lum } = picked.change;
        let floats = [
            ("tolerance", picked.tolerance),
            ("hue", hue),
            ("sat", sat),
            ("lum", lum),
        ];
        ParamValue::Struct(
            floats
                .map(|(key, v)| (key.to_string(), ParamValue::Float(v)))
                .into_iter()
                .chain([("color".to_string(), ParamValue::Color(picked.color))])
                .collect(),
        )
    });
    p.set("picked", ParamValue::List(items.collect()));
}

fn with_picked(eng: &Engine, color: [f32; 3], picked: &[Picked]) -> [f32; 3] {
    let pixels = wide_pixels_through(eng, TOOL, PATCH, |_, _| color, |p| set_picked(p, picked));
    pixels[(PATCH.w * PATCH.h / 2 + PATCH.w / 2) as usize]
}

#[test]
fn a_picked_color_changes_at_any_exposure_and_other_colors_stay_exactly() {
    let eng = engine();
    let teal = wide_from_oklch(TEAL);
    let change = Band {
        hue: 100.0,
        sat: -50.0,
        lum: -50.0,
    };
    let picked = [picked_teal(25.0, change)];
    for exposure in [0.05f32, 1.0, 4.0] {
        let lit = teal.map(|v| v * exposure);
        let out = with_picked(&eng, lit, &picked).map(|v| v / exposure);
        let stops = (wide_luminance(out) / wide_luminance(teal)).log2();
        let [_, chroma, hue] = wide_oklch(out);
        assert!(stops < -0.8, "at {exposure}: only {stops} stops darker");
        assert!(chroma < 0.6 * TEAL[1], "at {exposure}: chroma is {chroma}");
        let moved = hue_difference(hue, TEAL_HUE);
        assert!((40.0..46.0).contains(&moved), "at {exposure}: {moved}");
    }
    for other in [[0.6, 0.09, 25.0], [0.6, 0.0, 0.0], [0.6, 0.09, 260.0]] {
        let color = wide_from_oklch(other);
        assert_eq!(with_picked(&eng, color, &picked), color, "{other:?}");
    }
}

#[test]
fn every_picked_color_keeps_its_own_change() {
    let eng = engine();
    let orange = wide_from_oklch([0.6, 0.09, 55.0]);
    let brighter = Band {
        lum: 50.0,
        ..Band::default()
    };
    let picked = [
        picked_teal(25.0, DARKER),
        Picked {
            color: orange,
            tolerance: 25.0,
            change: brighter,
        },
    ];
    let teal = wide_from_oklch(TEAL);
    assert_near(
        with_picked(&eng, teal, &picked),
        teal.map(|v| v * 0.5),
        1e-3,
        "teal, a stop darker",
    );
    assert_near(
        with_picked(&eng, orange, &picked),
        orange.map(|v| v * 2.0),
        1e-3,
        "orange, a stop brighter",
    );
}

#[test]
fn tolerance_takes_in_more_hues_but_never_a_grey() {
    let eng = engine();
    let darkened_by = |lch: [f32; 3], tolerance: f32| {
        let color = wide_from_oklch(lch);
        let out = with_picked(&eng, color, &[picked_teal(tolerance, DARKER)]);
        -(wide_luminance(out) / wide_luminance(color)).log2()
    };
    let near = [0.6, 0.09, TEAL_HUE + 20.0];
    assert!(darkened_by(near, 15.0) < 1e-3);
    assert!((0.05..0.95).contains(&darkened_by(near, 30.0)));
    assert!(darkened_by(near, 60.0) > 0.99);
    assert!(darkened_by([0.6, 0.005, TEAL_HUE], 100.0) < 1e-3, "a grey");
    assert!(
        darkened_by([0.6, 0.05, TEAL_HUE], 25.0) > 0.99,
        "a pale teal"
    );
}

#[test]
fn a_faint_picked_color_changes_as_much_as_a_strong_one() {
    let eng = engine();
    let pale_sky = from_srgb_code([215, 225, 232]);
    let change = Band {
        sat: 100.0,
        lum: -50.0,
        ..Band::default()
    };
    let picked = [Picked {
        color: pale_sky,
        tolerance: 25.0,
        change,
    }];
    let out = with_picked(&eng, pale_sky, &picked);
    let [_, chroma, _] = wide_oklch(pale_sky);
    let a_stop_darker = 0.5f32.cbrt();
    let gain = wide_oklch(out)[1] / (chroma * a_stop_darker);
    assert!((gain - 2.0).abs() < 0.05, "{gain}");
    let grey = [0.4; 3];
    assert_near(with_picked(&eng, grey, &picked), grey, 1e-3, "a grey");
}

#[test]
fn the_picked_color_mask_covers_exactly_what_a_picked_color_changes() {
    const SWEEP: Size = Size { w: 180, h: 8 };
    let eng = engine();
    let scene = |x: u32, _| wide_from_oklch([0.6, 0.09, x as f32 * 2.0]);
    let picked = picked_teal(40.0, DARKER);
    let out = wide_pixels_through(&eng, TOOL, SWEEP, scene, |p| set_picked(p, &[picked]));
    let mut rec = wide_gamut_record(&eng, "sweep", SWEEP, scene);
    let area = inst(&eng, &mut rec, "bitmvk.mask.picked_color", |p| {
        p.set("color", picked.color);
        p.set("tolerance", picked.tolerance);
    });
    let mask = masked(&mut rec, "", vec![layer(area, Combine::Add)], vec![]);
    let id = mask.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(mask))
    });
    let request = Render::preview(RenderRequest::full(RenderScale::SOURCE), NEVER_STALE);
    let ((_, covered), _) = eng.render(&rec, &request, Coverage(id)).unwrap();
    let mut whole = 0;
    for x in 0..SWEEP.w as usize {
        let lit = wide_luminance(scene(x as u32, 0));
        let changed = -(wide_luminance(out[x]) / lit).log2();
        whole += usize::from(changed > 0.99);
        assert!(
            (changed - covered[x]).abs() < 0.01,
            "at {} degrees: changed {changed}, covered {}",
            x * 2,
            covered[x]
        );
    }
    assert!((10..40).contains(&whole), "{whole} columns change whole");
}
