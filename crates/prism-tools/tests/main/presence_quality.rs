use crate::common::*;
use prism_core::{Engine, InstanceId, RenderScale, Size};

fn push_presence(eng: &Engine, rec: &mut Photo, slider: &str, value: f32) -> InstanceId {
    push(eng, rec, "bitmvk.presence", |p| {
        set_field(p, "presence", slider, value)
    })
}

fn with_presence(
    eng: &Engine,
    size: Size,
    (slider, value): (&str, f32),
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut rec = wide_gamut_record(eng, "presence-scene", size, scene);
    push_presence(eng, &mut rec, slider, value);
    working_pixels(eng, &rec, RenderScale::SOURCE).0
}

fn one_pixel(eng: &Engine, rgb: [f32; 3], slider: (&str, f32)) -> [f32; 3] {
    let [r, g, b, _] = with_presence(eng, Size::new(32, 32), slider, |_, _| rgb)[16 * 32 + 16];
    [r, g, b]
}

#[test]
fn clarity_leaves_no_wide_halo_and_never_reverses_an_edge() {
    const SCENE: Size = Size { w: 384, h: 64 };
    const LARGEST_HALO_EV: f32 = 0.2;
    let eng = engine();
    for (dark, bright) in [(-1.0, 1.0), (-2.0, 2.0), (-0.5, 0.5)] {
        let scene = |x: u32, _: u32| [light_at_ev(if x < SCENE.w / 2 { dark } else { bright }); 3];
        let out = with_presence(&eng, SCENE, ("clarity", 100.0), scene);
        for (x, px) in out[..SCENE.w as usize].iter().enumerate() {
            let settled = if x < SCENE.w as usize / 2 {
                dark
            } else {
                bright
            };
            let halo = ev_of(*px) - settled;
            assert!(
                halo.abs() < LARGEST_HALO_EV,
                "{halo:+.2} EV halo at x {x} of {dark}..{bright} EV"
            );
        }
    }

    for softness in [8.0, 40.0, 160.0] {
        let ramp = |x: u32, _: u32| {
            let along = (x as f32 - SCENE.w as f32 / 2.0) / softness;
            [light_at_ev(2.0 * along.clamp(-1.0, 1.0)); 3]
        };
        let out = with_presence(&eng, SCENE, ("clarity", 100.0), ramp);
        let largest_step_back = (out[..SCENE.w as usize].windows(2))
            .filter(|pair| pair[0][1] > light_at_ev(-1.9) && pair[1][1] < light_at_ev(1.9))
            .map(|pair| ev_of(pair[0]) - ev_of(pair[1]))
            .fold(0.0, f32::max);
        assert!(
            largest_step_back < 0.01,
            "an edge {softness} px soft steps back by {largest_step_back} EV"
        );
    }
}

#[test]
fn clarity_still_lifts_midtone_structure() {
    const SCENE: Size = Size { w: 384, h: 64 };
    let eng = engine();
    let scene =
        |x: u32, _: u32| [light_at_ev(0.3 * (x as f32 * std::f32::consts::TAU / 24.0).sin()); 3];
    let swing = |clarity: f32| {
        let out = with_presence(&eng, SCENE, ("clarity", clarity), scene);
        let evs = || out[96..288].iter().map(|px| ev_of(*px));
        evs().fold(f32::MIN, f32::max) - evs().fold(f32::MAX, f32::min)
    };
    let plain = 0.6;
    assert!(swing(100.0) > plain * 1.4, "{}", swing(100.0) / plain);
    assert!(swing(-100.0) < plain * 0.6, "{}", swing(-100.0) / plain);
}

const HAZY: Size = Size { w: 480, h: 320 };
const AIR: [f32; 3] = [0.75, 0.80, 0.9];
const RIDGE_FROM_Y: u32 = 160;
const RIDGE: f32 = 0.06;

fn hazy_sky_over_a_dark_ridge(_: u32, y: u32) -> [f32; 3] {
    if y >= RIDGE_FROM_Y {
        return [RIDGE, RIDGE * 1.1, RIDGE * 0.9];
    }
    let haze = 0.95 - 0.25 * (y as f32 / RIDGE_FROM_Y as f32);
    AIR.map(|air| air * haze + 0.1 * (1.0 - haze))
}

fn luma([r, g, b, _]: [f32; 4]) -> f32 {
    0.2627 * r + 0.678 * g + 0.0593 * b
}

#[test]
fn dehaze_draws_no_hazy_rim_where_the_sky_meets_a_dark_ridge() {
    let eng = engine();
    let out = with_presence(&eng, HAZY, ("dehaze", 80.0), hazy_sky_over_a_dark_ridge);
    let darkened = |y: u32| {
        let [r, g, b] = hazy_sky_over_a_dark_ridge(240, y);
        luma(out[(y * HAZY.w + 240) as usize]) / luma([r, g, b, 1.0])
    };
    let at_the_ridge = darkened(RIDGE_FROM_Y - 3);
    let away_from_it = darkened(RIDGE_FROM_Y - 24);
    assert!(
        at_the_ridge < away_from_it + 0.05,
        "the sky keeps {at_the_ridge} of its light at the ridge and {away_from_it} away from it"
    );
}

#[test]
fn dehaze_clears_a_hazy_sky_over_a_dark_foreground() {
    let eng = engine();
    let out = with_presence(&eng, HAZY, ("dehaze", 80.0), hazy_sky_over_a_dark_ridge);
    let (before, after) = (
        hazy_sky_over_a_dark_ridge(240, 130),
        out[(130 * HAZY.w + 240) as usize],
    );
    let after = after[0].min(after[1]).min(after[2]);
    let before = before[0].min(before[1]).min(before[2]);
    assert!(after < before * 0.75, "dark channel {before} → {after}");
}

#[test]
fn dehaze_never_makes_a_channel_negative() {
    const SCENE: Size = Size { w: 256, h: 192 };
    let eng = engine();
    let mut random = Rng(9);
    let colours: Vec<[f32; 3]> = (0..SCENE.w * SCENE.h / 64)
        .map(|_| std::array::from_fn(|_| random.uniform(0.0, 1.0).powi(2) * 1.5))
        .collect();
    let patches = |x: u32, y: u32| colours[(y / 8 * (SCENE.w / 8) + x / 8) as usize];
    let out = with_presence(&eng, SCENE, ("dehaze", 100.0), patches);
    for (at, px) in out.iter().enumerate() {
        assert!(
            px.iter().all(|v| v.is_finite() && *v >= 0.0),
            "{at}: {px:?}"
        );
    }
}

#[test]
fn dehaze_amplifies_grain_in_pure_haze_at_most_four_times() {
    const SCENE: Size = Size { w: 256, h: 192 };
    const GRAIN: f32 = 0.005;
    const LARGEST_GAIN: f32 = 4.0;
    const GAIN_FROM_GRAIN_IN_THE_GUIDE: f32 = 0.1;
    let eng = engine();
    let grain = |x: u32, y: u32| {
        if (x + y).is_multiple_of(2) {
            GRAIN
        } else {
            -GRAIN
        }
    };
    let scene = |x: u32, y: u32| AIR.map(|air| air * 0.9 + grain(x, y));
    let out = with_presence(&eng, SCENE, ("dehaze", 100.0), scene);
    let middle = (SCENE.h / 2 * SCENE.w + SCENE.w / 2) as usize;
    let gain = (out[middle][1] - out[middle + 1][1]).abs() / (2.0 * GRAIN);
    assert!(
        gain > 1.5 && gain <= LARGEST_GAIN + GAIN_FROM_GRAIN_IN_THE_GUIDE,
        "×{gain}"
    );
}

#[test]
fn dehaze_of_a_preview_looks_like_dehaze_of_the_full_photo() {
    const SIZE: Size = Size { w: 1024, h: 640 };
    let eng = engine();
    eng.set_proxy_enabled(false);
    let scene = |x: u32, y: u32| {
        let clear = if (x / 32 + y / 32).is_multiple_of(2) {
            0.5
        } else {
            0.08
        };
        let haze = 0.2 + 0.6 * (1.0 - y as f32 / SIZE.h as f32);
        AIR.map(|air| air * haze + clear * (1.0 - haze))
    };
    let mut rec = wide_gamut_record(&eng, "dehaze-preview", SIZE, scene);
    push_presence(&eng, &mut rec, "dehaze", 70.0);
    let (full, _, _) = working_pixels(&eng, &rec, RenderScale::SOURCE);
    let (preview, size, _) = working_pixels(&eng, &rec, RenderScale::new(0.25));
    for y in (4..size.h).step_by(8) {
        for x in (4..size.w).step_by(8) {
            let small = preview[(y * size.w + x) as usize][1];
            let large = full[((4 * y + 2) * SIZE.w + 4 * x + 2) as usize][1];
            assert!(
                (small / large).log2().abs() < 0.12,
                "{x},{y}: preview {small}, full {large}"
            );
        }
    }
}

fn wide_oklch(rgb: [f32; 3]) -> [f32; 3] {
    oklch(wide_to_srgb(rgb))
}

fn wide_from_oklch(lch: [f32; 3]) -> [f32; 3] {
    srgb_to_wide(from_oklch(lch))
}

fn vibrance_gain(eng: &Engine, lch: [f32; 3], vibrance: f32) -> f32 {
    let before = wide_from_oklch(lch);
    let after = one_pixel(eng, before, ("vibrance", vibrance));
    wide_oklch(after)[1] / wide_oklch(before)[1]
}

#[test]
fn vibrance_protects_skin_and_lifts_an_equally_muted_sky() {
    const SKIN_HUES: [f32; 3] = [44.0, 48.0, 52.0];
    const SKY_HUE: f32 = 245.0;
    let eng = engine();
    for (lightness, chroma) in [(0.75, 0.06), (0.55, 0.07), (0.38, 0.05)] {
        let sky = vibrance_gain(&eng, [lightness, chroma, SKY_HUE], 100.0);
        for hue in SKIN_HUES {
            let skin = vibrance_gain(&eng, [lightness, chroma, hue], 100.0);
            assert!(
                skin - 1.0 < 0.5 * (sky - 1.0),
                "L {lightness}, hue {hue}: skin ×{skin}, sky ×{sky}"
            );
            assert!(skin > 1.0, "skin still gains a little: ×{skin}");
        }
    }
    let (skin, sky) = (
        vibrance_gain(&eng, [0.6, 0.06, 48.0], -100.0),
        vibrance_gain(&eng, [0.6, 0.06, SKY_HUE], -100.0),
    );
    assert!(
        (skin - sky).abs() < 0.02,
        "taking vibrance away treats every hue alike: skin ×{skin}, sky ×{sky}"
    );
}

#[test]
fn vibrance_gives_a_colour_the_same_boost_at_every_exposure() {
    let eng = engine();
    let foliage = wide_from_oklch([0.55, 0.07, 130.0]);
    let gain_at = |stops: f32| {
        let before = foliage.map(|v| v * stops.exp2());
        let after = one_pixel(&eng, before, ("vibrance", 80.0));
        wide_oklch(after)[1] / wide_oklch(before)[1]
    };
    let reference = gain_at(0.0);
    assert!(reference > 1.2, "×{reference}");
    for stops in [-5.0, -2.0, 1.0, 3.0] {
        let gain = gain_at(stops);
        assert!(
            (gain - reference).abs() < 0.01,
            "{stops} EV: ×{gain}, not ×{reference}"
        );
    }
}

#[test]
fn every_presence_slider_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 640, h: 400 };
    for (slider, value) in [
        ("clarity", 80.0),
        ("clarity", -60.0),
        ("dehaze", 70.0),
        ("dehaze", -50.0),
        ("vibrance", 60.0),
    ] {
        for (tile, scale) in [(256, 1.0), (192, 0.5)] {
            assert_tiles_render_like_the_whole(SIZE, tile, RenderScale::new(scale), |eng| {
                let scene = crate::picture_quality::detailed_scene(SIZE);
                let mut rec = wide_gamut_record(eng, "presence-tiles", SIZE, scene);
                push_presence(eng, &mut rec, slider, value);
                rec
            });
        }
    }
}
