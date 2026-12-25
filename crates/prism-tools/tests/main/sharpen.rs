use crate::common::*;
use prism_core::testing::Gaussian;
use prism_core::{Engine, RenderScale, Size};

const SCENE: Size = Size { w: 128, h: 96 };

fn sharpened(
    eng: &Engine,
    params: &[(&str, f32)],
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut rec = wide_gamut_record(eng, "sharpen-scene", SCENE, scene);
    push(eng, &mut rec, "bitmvk.sharpen", |p| {
        for &(key, value) in params {
            p.set(key, value);
        }
    });
    working_pixels(eng, &rec, RenderScale::SOURCE).0
}

fn texel(px: &[[f32; 4]], x: u32, y: u32) -> [f32; 4] {
    px[(y * SCENE.w + x) as usize]
}

fn spread(px: &[[f32; 4]]) -> f32 {
    let inside =
        || (12..SCENE.h - 12).flat_map(|y| (12..SCENE.w - 12).map(move |x| texel(px, x, y)[1]));
    let count = inside().count() as f32;
    let mean = inside().sum::<f32>() / count;
    (inside().map(|v| (v - mean).powi(2)).sum::<f32>() / count).sqrt()
}

#[test]
fn sharpening_does_not_amplify_the_noise_of_flat_areas() {
    const NOISE_AT_MIDDLE_GREY: f32 = 0.004;
    let eng = engine();
    for light in [0.02f32, 0.18, 0.7] {
        let mut random = Gaussian::seeded(7);
        let shot_noise = NOISE_AT_MIDDLE_GREY * (light / 0.18).sqrt();
        let noisy: Vec<f32> = (0..SCENE.w * SCENE.h)
            .map(|_| light + shot_noise * random.draw())
            .collect();
        let scene = |x: u32, y: u32| [noisy[(y * SCENE.w + x) as usize]; 3];
        let plain: Vec<[f32; 4]> = noisy.iter().map(|v| [*v; 4]).collect();
        let out = sharpened(&eng, &[("amount", 150.0)], scene);
        let gain = spread(&out) / spread(&plain);
        assert!(
            (gain - 1.0).abs() < 0.05,
            "noise at {light} grows ×{gain:.2}"
        );
    }
}

#[test]
fn sharpening_raises_the_contrast_of_texture_above_the_noise() {
    let eng = engine();
    let texture = |x: u32, _: u32| [light_at_ev(0.3 * (x as f32 * 1.6).sin()); 3];
    let plain: Vec<[f32; 4]> = (0..SCENE.w * SCENE.h)
        .map(|at| [texture(at % SCENE.w, 0)[0]; 4])
        .collect();
    let gain =
        |amount: f32| spread(&sharpened(&eng, &[("amount", amount)], texture)) / spread(&plain);
    let (some, more) = (gain(80.0), gain(200.0));
    assert!(some > 1.2, "×{some}");
    assert!(more > some, "×{more} after ×{some}");
}

#[test]
fn a_strong_dark_edge_keeps_its_shadow_detail() {
    const DARK: f32 = 0.05;
    const BRIGHT: f32 = 0.8;
    let eng = engine();
    let edge = |x: u32, _: u32| [if x < SCENE.w / 2 { DARK } else { BRIGHT }; 3];
    for radius in [0.5, 1.0, 3.0] {
        let strong = [("amount", 300.0), ("radius", radius)];
        let out = sharpened(&eng, &strong, edge);
        for x in 0..SCENE.w {
            let got = texel(&out, x, 48)[1];
            let settled = edge(x, 48)[0];
            let halo = (got / settled).log2().abs();
            assert!(
                halo <= 0.25,
                "radius {radius}: {settled} becomes {got} at x {x}, {halo} EV away"
            );
        }
    }
}

#[test]
fn a_smaller_halo_setting_keeps_edges_closer_to_their_sides() {
    let eng = engine();
    let edge = |x: u32, _: u32| [if x < SCENE.w / 2 { 0.1 } else { 0.5 }; 3];
    let overshoot = |halo: f32| {
        let out = sharpened(&eng, &[("amount", 200.0), ("halo", halo)], edge);
        (0..SCENE.w)
            .map(|x| (texel(&out, x, 48)[1] / edge(x, 48)[0]).log2().abs())
            .fold(0.0, f32::max)
    };
    assert!(overshoot(0.0) < 1e-3, "{}", overshoot(0.0));
    assert!(overshoot(30.0) > 0.05);
    assert!(overshoot(100.0) > overshoot(30.0) * 1.3);
}

#[test]
fn a_hot_or_dead_pixel_is_not_sharpened() {
    let eng = engine();
    for (defect, light) in [("hot", 0.9), ("dead", 0.01), ("black", 0.0)] {
        for radius in [0.5, 1.0, 3.0] {
            let scene = |x: u32, y: u32| [if (x, y) == (64, 48) { light } else { 0.18 }; 3];
            let strong = [("amount", 300.0), ("radius", radius)];
            let got = texel(&sharpened(&eng, &strong, scene), 64, 48)[1];
            assert!(
                (got - light).abs() <= 1e-3 * light,
                "a {defect} pixel of {light} becomes {got} at radius {radius}"
            );
        }
    }
}

#[test]
fn light_below_zero_is_never_pushed_further_or_flipped() {
    let eng = engine();
    let mut random = Rng(4);
    let values: Vec<[f32; 3]> = (0..SCENE.w * SCENE.h)
        .map(|_| std::array::from_fn(|_| random.uniform(-0.1, 0.4)))
        .collect();
    let scene = |x: u32, y: u32| values[(y * SCENE.w + x) as usize];
    let out = sharpened(&eng, &[("amount", 300.0), ("noise", 0.0)], scene);
    for (before, after) in values.iter().zip(&out) {
        for channel in 0..3 {
            assert!(after[channel].is_finite());
            assert!(
                before[channel] * after[channel] >= 0.0,
                "{before:?} becomes {after:?}"
            );
        }
    }
}

#[test]
fn no_amount_changes_nothing_whatever_the_other_sliders_say() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let scene = crate::picture_quality::detailed_scene(SCENE);
    let untouched = {
        let rec = wide_gamut_record(&eng, "sharpen-none", SCENE, &scene);
        working_pixels(&eng, &rec, RenderScale::SOURCE).0
    };
    let idle = [("radius", 2.0), ("noise", 70.0), ("halo", 5.0)];
    assert!(sharpened(&eng, &idle, &scene) == untouched);
}

#[test]
fn sharpening_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 320, h: 200 };
    for (radius, scale) in [(0.5, 1.0), (1.0, 1.0), (3.0, 1.0), (3.0, 0.5)] {
        assert_tiles_render_like_the_whole(SIZE, 96, RenderScale::new(scale), |eng| {
            let scene = crate::picture_quality::detailed_scene(SIZE);
            let mut rec = wide_gamut_record(eng, "sharpen-tiles", SIZE, scene);
            push(eng, &mut rec, "bitmvk.sharpen", |p| {
                p.set("amount", 200.0f32);
                p.set("radius", radius as f32);
            });
            rec
        });
    }
}

#[test]
fn sharpening_reaches_at_most_twelve_pixels() {
    let def = builtin_variant("bitmvk.sharpen");
    let params = def
        .default_params()
        .with("amount", 100.0f32)
        .with("radius", 3.0f32);
    let reach = def
        .reach(prism_core::tool::Caller::Plan, &params, &hook_ctx(1.0))
        .unwrap();
    assert!(reach.x <= 12 && reach.y <= 12, "{reach:?}");
}
