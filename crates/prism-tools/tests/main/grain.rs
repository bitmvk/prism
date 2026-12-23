use crate::common::*;
use crate::picture_quality::detailed_scene;
use prism_core::edit::StackEntry;
use prism_core::{Engine, RenderScale, Size};

const GRAIN: &str = "bitmvk.grain";
const FIELD: Size = Size { w: 512, h: 384 };
const MIDTONE: f32 = 0.1;

fn grained(
    eng: &Engine,
    params: &[(&str, f32)],
    size: Size,
    scale: RenderScale,
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    eng.set_proxy_enabled(false);
    let mut rec = wide_gamut_record(eng, "grain", size, |x, y| rec2020_to_wide(scene(x, y)));
    push(eng, &mut rec, GRAIN, |p| {
        for &(key, value) in params {
            p.set(key, value);
        }
    });
    rec2020_pixels(eng, &rec, scale)
}

fn grained_grey(eng: &Engine, params: &[(&str, f32)], light: f32) -> Vec<[f32; 4]> {
    grained(eng, params, FIELD, RenderScale::SOURCE, |_, _| [light; 3])
}

fn channel(px: &[[f32; 4]], channel: usize) -> Vec<f32> {
    px.iter().map(|px| px[channel]).collect()
}

fn mean(values: &[f32]) -> f32 {
    (values.iter().map(|&v| f64::from(v)).sum::<f64>() / values.len() as f64) as f32
}

fn relative_spread(values: &[f32]) -> f32 {
    let mean = mean(values);
    let squares = values.iter().map(|v| f64::from(v / mean - 1.0).powi(2));
    (squares.sum::<f64>() / values.len() as f64).sqrt() as f32
}

fn correlation(a: &[f32], b: &[f32]) -> f32 {
    let (mean_a, mean_b) = (mean(a), mean(b));
    let together =
        (a.iter().zip(b)).map(|(a, b)| f64::from((a / mean_a - 1.0) * (b / mean_b - 1.0)));
    let covariance = (together.sum::<f64>() / a.len() as f64) as f32;
    covariance / (relative_spread(a) * relative_spread(b))
}

fn shrunk(values: &[f32], size: Size, times: u32) -> Vec<f32> {
    let small = Size::new(size.w / times, size.h / times);
    (0..small.h)
        .flat_map(|y| (0..small.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let block = (0..times * times)
                .map(|at| (x * times + at % times, y * times + at / times))
                .map(|(x, y)| values[(y * size.w + x) as usize]);
            block.sum::<f32>() / (times * times) as f32
        })
        .collect()
}

#[test]
fn a_smaller_render_shows_the_same_grain_as_the_shrunk_photo() {
    let eng = engine();
    for (size, times, least_alike) in [(1.5, 2, 0.75), (3.0, 2, 0.9), (3.0, 4, 0.75), (8.0, 4, 0.9)]
    {
        let params = [("amount", 60.0), ("size", size)];
        let full = channel(&grained_grey(&eng, &params, MIDTONE), 1);
        let reduced = RenderScale::new(1.0 / times as f32);
        let small = channel(
            &grained(&eng, &params, FIELD, reduced, |_, _| [MIDTONE; 3]),
            1,
        );
        let expected = shrunk(&full, FIELD, times);
        let strength = relative_spread(&small) / relative_spread(&expected);
        assert!(
            (strength - 1.0).abs() < 0.12,
            "size {size} at 1/{times}: ×{strength} as strong"
        );
        let alike = correlation(&small, &expected);
        assert!(alike > least_alike, "size {size} at 1/{times}: {alike}");
    }
}

#[test]
fn zooming_in_shows_the_same_crystals_larger() {
    let eng = engine();
    let params = [("amount", 60.0), ("size", 3.0)];
    let full = channel(&grained_grey(&eng, &params, MIDTONE), 1);
    let doubled = RenderScale::new(2.0);
    let large = channel(
        &grained(&eng, &params, FIELD, doubled, |_, _| [MIDTONE; 3]),
        1,
    );
    let seen_again = shrunk(&large, Size::new(FIELD.w * 2, FIELD.h * 2), 2);
    assert!(correlation(&full, &seen_again) > 0.97);
    let strength = relative_spread(&seen_again) / relative_spread(&full);
    assert!((strength - 1.0).abs() < 0.1, "×{strength}");
}

#[test]
fn grain_is_strongest_in_upper_shadows_and_fades_towards_black_and_white() {
    let eng = engine();
    let strength =
        |light: f32| relative_spread(&channel(&grained_grey(&eng, &[("amount", 50.0)], light), 1));
    let at: Vec<(u32, f32)> = (0..=255)
        .step_by(15)
        .skip(1)
        .map(|code| (code, strength(srgb_decode(code as f32 / 255.0))))
        .collect();
    let (strongest_code, peak) =
        at.iter().copied().fold(
            (0, 0.0),
            |best, next| if next.1 > best.1 { next } else { best },
        );
    assert!(
        (90..=135).contains(&strongest_code),
        "peaks at {strongest_code}: {at:?}"
    );
    for pair in at.windows(2) {
        let rises = pair[1].1 > pair[0].1;
        assert!(rises == (pair[1].0 <= strongest_code), "{at:?}");
    }
    assert!(strength(0.0005) < 0.03 * peak, "deep black");
    assert!(strength(4.0) < 0.08 * peak, "blown highlight");
}

#[test]
fn every_part_of_the_amount_slider_adds_grain() {
    let eng = engine();
    let strength = |amount: f32| {
        relative_spread(&channel(
            &grained_grey(&eng, &[("amount", amount)], MIDTONE),
            1,
        ))
    };
    let full = strength(100.0);
    assert!((0.2..0.4).contains(&full), "{full} at full amount");
    for amount in [10.0, 25.0, 50.0, 75.0] {
        let share = strength(amount) / full / (amount / 100.0);
        assert!(
            (share - 1.0).abs() < 0.08,
            "amount {amount}: ×{share} of its share"
        );
    }
}

#[test]
fn grain_has_no_grid() {
    let eng = engine();
    for size in [0.5, 1.5, 2.0] {
        let field = channel(
            &grained_grey(&eng, &[("amount", 100.0), ("size", size)], MIDTONE),
            1,
        );
        let overall = relative_spread(&field);
        let mean = mean(&field);
        for period in 2..=9u32 {
            for phase in 0..period {
                let columns: Vec<f32> = (field.iter().enumerate())
                    .filter(|(at, _)| *at as u32 % FIELD.w % period == phase)
                    .map(|(_, v)| v / mean - 1.0)
                    .collect();
                let squares = columns.iter().map(|v| f64::from(v * v)).sum::<f64>();
                let spread = (squares / columns.len() as f64).sqrt() as f32;
                assert!(
                    (spread / overall - 1.0).abs() < 0.06,
                    "size {size}: every {period}th column from {phase} is ×{} as grainy",
                    spread / overall
                );
            }
        }
    }
}

#[test]
fn grain_keeps_the_light_of_a_flat_area_at_every_color_setting() {
    let eng = engine();
    let scene = [0.12, 0.08, 0.2];
    for color in [0.0, 20.0, 50.0, 80.0, 100.0] {
        let params = [("amount", 100.0), ("size", 0.5), ("color", color)];
        let px = grained(
            &eng,
            &params,
            Size::new(1024, 1024),
            RenderScale::SOURCE,
            |_, _| scene,
        );
        for (c, light) in scene.into_iter().enumerate() {
            let kept = mean(&channel(&px, c)) / light;
            assert!(
                (kept - 1.0).abs() < 0.002,
                "color {color}, channel {c}: ×{kept}"
            );
        }
    }
}

#[test]
fn color_moves_the_channels_apart_without_changing_how_strong_the_grain_is() {
    let eng = engine();
    let look = |color: f32| {
        let px = grained_grey(&eng, &[("amount", 60.0), ("color", color)], MIDTONE);
        let (red, green) = (channel(&px, 0), channel(&px, 1));
        (correlation(&red, &green), relative_spread(&green))
    };
    let (grey_grain, strength) = look(0.0);
    assert!(grey_grain > 0.9999, "{grey_grain}");
    let mut alike_before = grey_grain;
    for color in [20.0, 50.0, 80.0, 100.0] {
        let (alike, strength_here) = look(color);
        let shared: f32 = 1.0 - color / 100.0;
        let expected = shared.powi(2) / (shared.powi(2) + (color / 100.0).powi(2));
        assert!(
            (alike - expected).abs() < 0.06,
            "color {color}: {alike}, not {expected}"
        );
        assert!(alike < alike_before);
        assert!(
            (strength_here / strength - 1.0).abs() < 0.05,
            "color {color}"
        );
        alike_before = alike;
    }
}

#[test]
fn grain_softens_detail_finer_than_its_crystals_and_keeps_larger_detail() {
    let eng = engine();
    let lost = |period_px: f32| {
        let wave = |x: u32| (x as f32 * std::f32::consts::TAU / period_px).cos();
        let px = grained(
            &eng,
            &[("amount", 100.0), ("size", 2.0)],
            FIELD,
            RenderScale::SOURCE,
            |x, _| [4.0 + 2.0 * wave(x); 3],
        );
        let green = channel(&px, 1);
        let along: f32 = (green.iter().enumerate())
            .map(|(at, v)| v * wave(at as u32 % FIELD.w))
            .sum();
        along * 2.0 / green.len() as f32 / 2.0
    };
    let (fine, broad) = (lost(4.0), lost(64.0));
    assert!((0.2..0.7).contains(&fine), "fine detail keeps ×{fine}");
    assert!(broad > 0.98, "broad detail keeps ×{broad}");
}

#[test]
fn no_amount_is_the_photo_whatever_the_other_sliders_say() {
    let eng = engine();
    let scene = detailed_scene(FIELD);
    let plain = {
        let rec = wide_gamut_record(&eng, "grain-none", FIELD, |x, y| {
            rec2020_to_wide(scene(x, y))
        });
        rec2020_pixels(&eng, &rec, RenderScale::SOURCE)
    };
    let idle = [("size", 6.0), ("color", 70.0)];
    assert!(grained(&eng, &idle, FIELD, RenderScale::SOURCE, &scene) == plain);
}

#[test]
fn grain_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 517, h: 303 };
    for (size, color, scale) in [(1.5, 0.0, 1.0), (10.0, 40.0, 1.0), (3.0, 100.0, 0.5)] {
        assert_tiles_render_like_the_whole(SIZE, 160, RenderScale::new(scale), |eng| {
            let mut rec = wide_gamut_record(eng, "grain-tiles", SIZE, detailed_scene(SIZE));
            let background = everything_right_of(eng, &mut rec, 0.4);
            let set = |p: &mut prism_core::Params| {
                p.set("amount", 80.0f32);
                p.set("size", size as f32);
                p.set("color", color as f32);
            };
            let masked_grain = inst(eng, &mut rec, GRAIN, set);
            push(eng, &mut rec, GRAIN, set);
            push_inside_a_mask(
                eng,
                &mut rec,
                background,
                vec![StackEntry::Tool(masked_grain)],
            );
            rec
        });
    }
}
