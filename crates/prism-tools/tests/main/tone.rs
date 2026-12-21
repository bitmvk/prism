use crate::common::*;
use prism_core::{Engine, InstanceId, RenderScale, Size};

fn push_tone(eng: &Engine, rec: &mut Photo, sliders: &[(&str, f32)]) -> InstanceId {
    push(eng, rec, "bitmvk.tone", |p| {
        for &(slider, value) in sliders {
            let group = if slider.ends_with("_point") {
                "levels"
            } else {
                "tone"
            };
            set_field(p, group, slider, value);
        }
    })
}

fn toned(
    eng: &Engine,
    size: Size,
    sliders: &[(&str, f32)],
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut rec = wide_gamut_record(eng, "tone-scene", size, scene);
    push_tone(eng, &mut rec, sliders);
    working_pixels(eng, &rec, RenderScale::SOURCE).0
}

fn toned_flat(eng: &Engine, rgb: [f32; 3], sliders: &[(&str, f32)]) -> [f32; 4] {
    toned(eng, Size::new(32, 32), sliders, |_, _| rgb)[16 * 32 + 16]
}

#[test]
fn no_slider_combination_makes_a_brighter_tone_darker_than_a_darker_one() {
    const RAMP: Size = Size { w: 1024, h: 8 };
    const DARKEST_EV: f32 = -14.0;
    const BRIGHTEST_EV: f32 = 6.0;
    const EXTREMES: [f32; 2] = [-100.0, 100.0];
    let eng = engine();
    let ramp = |x: u32, _: u32| {
        let along = x as f32 / (RAMP.w - 1) as f32;
        [light_at_ev(DARKEST_EV + (BRIGHTEST_EV - DARKEST_EV) * along); 3]
    };
    let tones = ["highlights", "shadows", "whites", "blacks", "contrast"];
    for combination in 0..1 << tones.len() {
        for (exposure, black, white) in [(0.0, 0.0, 100.0), (2.5, 15.0, 70.0), (-5.0, 0.0, 30.0)] {
            let mut sliders: Vec<(&str, f32)> = (tones.iter().enumerate())
                .map(|(bit, tone)| (*tone, EXTREMES[combination >> bit & 1]))
                .collect();
            sliders.extend([
                ("exposure", exposure),
                ("black_point", black),
                ("white_point", white),
            ]);
            let out = toned(&eng, RAMP, &sliders, ramp);
            for (x, pair) in out[..RAMP.w as usize].windows(2).enumerate() {
                let (darker, brighter) = (pair[0][1], pair[1][1]);
                assert!(darker.is_finite() && brighter.is_finite(), "{sliders:?}");
                assert!(
                    brighter >= darker * (1.0 - 1e-4),
                    "{sliders:?} turns {darker} into {brighter} at x {x}"
                );
            }
        }
    }
}

#[test]
fn opening_shadows_and_pulling_highlights_keeps_texture_beside_a_bright_edge() {
    const SCENE: Size = Size { w: 384, h: 64 };
    const SHADOW_EV: f32 = -3.0;
    const EDGE_EV: f32 = 3.0;
    const TEXTURE_EV: f32 = 0.15;
    const TEXTURE_PERIOD: f32 = 12.0;
    let eng = engine();
    let scene = |x: u32, _: u32| {
        let side = if x < SCENE.w / 2 { 0.0 } else { EDGE_EV };
        let texture = TEXTURE_EV * (x as f32 * std::f32::consts::TAU / TEXTURE_PERIOD).sin();
        [light_at_ev(SHADOW_EV + side + texture); 3]
    };
    let sliders = [("highlights", -100.0), ("shadows", 100.0)];
    let out = toned(&eng, SCENE, &sliders, scene);
    let row = &out[(SCENE.w * SCENE.h / 2) as usize..][..SCENE.w as usize];
    let swing = |from: u32| {
        let evs = || row[from as usize..][..24].iter().map(|px| ev_of(*px));
        (evs().fold(f32::MIN, f32::max) - evs().fold(f32::MAX, f32::min)) / (2.0 * TEXTURE_EV)
    };
    const LEAST_KEPT_AWAY_FROM_THE_EDGE: f32 = 0.95;
    const LEAST_KEPT_AT_THE_EDGE: f32 = 0.75;
    for (from, least) in [
        (40, LEAST_KEPT_AWAY_FROM_THE_EDGE),
        (100, LEAST_KEPT_AWAY_FROM_THE_EDGE),
        (150, LEAST_KEPT_AT_THE_EDGE),
        (210, LEAST_KEPT_AT_THE_EDGE),
        (260, LEAST_KEPT_AWAY_FROM_THE_EDGE),
        (320, LEAST_KEPT_AWAY_FROM_THE_EDGE),
    ] {
        let kept = swing(from);
        assert!(
            (least..1.1).contains(&kept),
            "texture at x {from} keeps {kept} of its contrast"
        );
    }
    let mean = |from: u32| {
        row[from as usize..][..24]
            .iter()
            .map(|px| ev_of(*px))
            .sum::<f32>()
            / 24.0
    };
    assert!(
        mean(260) - mean(100) < EDGE_EV * 0.75,
        "the range between both sides is compressed"
    );
}

#[test]
fn pulling_highlights_leaves_no_visible_halo_along_a_bright_edge() {
    const SCENE: Size = Size { w: 384, h: 64 };
    let eng = engine();
    let scene = |x: u32, _: u32| [light_at_ev(if x < SCENE.w / 2 { -1.0 } else { 2.0 }); 3];
    let sliders = [("highlights", -100.0), ("shadows", 100.0)];
    let out = toned(&eng, SCENE, &sliders, scene);
    let row: Vec<f32> = out[..SCENE.w as usize]
        .iter()
        .map(|px| ev_of(*px))
        .collect();
    let (dark, bright) = (row[8], row[SCENE.w as usize - 8]);
    for (x, ev) in row.iter().enumerate() {
        let settled = if x < SCENE.w as usize / 2 {
            dark
        } else {
            bright
        };
        assert!(
            (ev - settled).abs() < 0.2,
            "{:+.2} EV halo at x {x}",
            ev - settled
        );
    }
}

#[test]
fn a_bright_saturated_colour_is_a_highlight_and_not_a_shadow() {
    const BRIGHT: f32 = 2.0;
    let eng = engine();
    let grey = toned_flat(&eng, [BRIGHT; 3], &[("highlights", -100.0)])[0] / BRIGHT;
    assert!(grey < 0.5, "a bright grey is pulled down by {grey}");
    for (colour, rgb) in [
        ("red", [BRIGHT, 0.0, 0.0]),
        ("green", [0.0, BRIGHT, 0.0]),
        ("blue", [0.0, 0.0, BRIGHT]),
    ] {
        let peak = |px: [f32; 4]| px[0].max(px[1]).max(px[2]) / BRIGHT;
        let highlights = peak(toned_flat(&eng, rgb, &[("highlights", -100.0)]));
        assert!(
            (highlights - grey).abs() < 1e-3,
            "{colour}: Highlights scale it by {highlights}, grey by {grey}"
        );
        for shadow_slider in ["shadows", "blacks"] {
            let shadows = peak(toned_flat(&eng, rgb, &[(shadow_slider, 100.0)]));
            assert!(
                (shadows - 1.0).abs() < 1e-3,
                "{colour}: {shadow_slider} scale it by {shadows}"
            );
        }
    }
}

#[test]
fn levels_place_black_and_white_where_the_eye_sees_those_percentages() {
    let eng = engine();
    let at_perceived = |percent: f32| [srgb_decode(percent / 100.0); 3];
    let levels = [("black_point", 20.0), ("white_point", 60.0)];
    for (perceived, want) in [(20.0, 0.0), (40.0, 50.0), (60.0, 100.0), (10.0, 0.0)] {
        let got = toned_flat(&eng, at_perceived(perceived), &levels)[1];
        assert!(
            (srgb_encode(got) * 100.0 - want).abs() < 0.05,
            "{perceived} % becomes {} %, not {want} %",
            srgb_encode(got) * 100.0
        );
    }
    let [r, g, b, _] = toned_flat(&eng, [0.4, 0.2, 0.1], &levels);
    assert!(
        (r / g - 2.0).abs() < 1e-3 && (g / b - 2.0).abs() < 1e-3,
        "levels keep the ratios between channels: {r} {g} {b}"
    );
}

#[test]
fn highlights_judge_a_tone_after_exposure_moved_it() {
    let eng = engine();
    let both = toned_flat(&eng, [0.1; 3], &[("exposure", 4.0), ("highlights", -100.0)]);
    let already_exposed = toned_flat(&eng, [1.6; 3], &[("highlights", -100.0)]);
    assert!(
        (both[1] / already_exposed[1] - 1.0).abs() < 1e-3,
        "{both:?} vs {already_exposed:?}"
    );
}

fn bumpy_scene(size: Size) -> impl Fn(u32, u32) -> [f32; 3] {
    let scene = crate::picture_quality::detailed_scene(size);
    move |x, y| scene(x, y).map(|v| v * (x as f32 / size.w as f32 * 6.0 - 4.0).exp2() * 4.0)
}

#[test]
fn edge_aware_tone_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 640, h: 400 };
    for (tile, scale) in [(256, 1.0), (192, 0.5)] {
        assert_tiles_render_like_the_whole(SIZE, tile, RenderScale::new(scale), |eng| {
            let mut rec = wide_gamut_record(eng, "tone-tiles", SIZE, bumpy_scene(SIZE));
            push_tone(
                eng,
                &mut rec,
                &[
                    ("exposure", 0.5),
                    ("highlights", -80.0),
                    ("shadows", 70.0),
                    ("contrast", 25.0),
                ],
            );
            rec
        });
    }
}

#[test]
fn a_half_size_preview_shows_the_tones_of_the_full_render() {
    const SIZE: Size = Size { w: 640, h: 400 };
    let eng = engine();
    eng.set_proxy_enabled(false);
    let mut rec = wide_gamut_record(&eng, "tone-preview", SIZE, |x, _| {
        [light_at_ev(if x % 160 < 80 { -4.0 } else { 2.0 }); 3]
    });
    push_tone(
        &eng,
        &mut rec,
        &[("highlights", -100.0), ("shadows", 100.0)],
    );
    let (full, _, _) = working_pixels(&eng, &rec, RenderScale::SOURCE);
    let (half, half_size, _) = working_pixels(&eng, &rec, RenderScale::new(0.5));
    let y = 200;
    for x in (8..half_size.w - 8).filter(|x| (x % 40).abs_diff(20) < 16) {
        let preview = ev_of(half[(y / 2 * half_size.w + x) as usize]);
        let export = ev_of(full[(y * SIZE.w + 2 * x) as usize]);
        assert!(
            (preview - export).abs() < 0.08,
            "x {x}: preview {preview} EV, full {export} EV"
        );
    }
}
