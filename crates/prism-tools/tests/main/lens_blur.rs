use crate::common::*;
use crate::picture_quality::detailed_scene;
use prism_core::edit::StackEntry;
use prism_core::{Engine, RenderScale, Size};

const LENS_BLUR: &str = "bitmvk.lens_blur";
const SCENE: Size = Size { w: 320, h: 256 };
const LAMP: (u32, u32) = (161, 126);
const LAMP_LIGHT: f32 = 1000.0;
const RADII_OF_EVERY_WORKING_SIZE: [f32; 6] = [3.0, 5.0, 12.0, 24.0, 48.0, 90.0];

fn lamp(x: u32, y: u32) -> [f32; 3] {
    [if (x, y) == LAMP { LAMP_LIGHT } else { 0.0 }; 3]
}

fn blurred(
    eng: &Engine,
    (radius, highlights): (f32, f32),
    size: Size,
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut rec = wide_gamut_record(eng, "lens-blur", size, scene);
    push(eng, &mut rec, LENS_BLUR, |p| {
        p.set("radius", radius);
        p.set("highlights", highlights);
    });
    working_pixels(eng, &rec, RenderScale::SOURCE).0
}

struct Ring {
    mean: f32,
    lowest: f32,
    highest: f32,
    spread: f32,
}

fn ring(px: &[[f32; 4]], from: f32, to: f32) -> Ring {
    let lit: Vec<f32> = (px.iter().enumerate())
        .filter(|(at, _)| {
            let (x, y) = (*at as u32 % SCENE.w, *at as u32 / SCENE.w);
            let away = (x as f32 - LAMP.0 as f32).hypot(y as f32 - LAMP.1 as f32);
            (from..to).contains(&away)
        })
        .map(|(_, px)| px[1])
        .collect();
    let mean = lit.iter().sum::<f32>() / lit.len() as f32;
    Ring {
        mean,
        lowest: lit.iter().copied().fold(f32::MAX, f32::min),
        highest: lit.iter().copied().fold(f32::MIN, f32::max),
        spread: (lit.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / lit.len() as f32).sqrt(),
    }
}

#[test]
fn a_point_of_light_becomes_a_flat_disc_of_the_radius() {
    let eng = engine();
    for radius in [12.0f32, 24.0, 48.0, 90.0] {
        let px = blurred(&eng, (radius, 0.0), SCENE, lamp);
        let height = LAMP_LIGHT / (std::f32::consts::PI * radius * radius);
        let inside = ring(&px, 0.0, radius * 0.8);
        assert!(
            (inside.mean / height - 1.0).abs() < 0.06,
            "radius {radius}: ×{} of a flat disc",
            inside.mean / height
        );
        let unevenness = inside.spread / inside.mean;
        assert!(unevenness < 0.035, "radius {radius}: {unevenness}");
        let rim = ring(&px, radius - 0.5, radius + 0.5).mean / height;
        assert!((0.35..0.65).contains(&rim), "radius {radius}: rim ×{rim}");
        let beyond = ring(&px, radius * 1.25 + 8.0, radius * 1.3 + 12.0);
        assert!(
            beyond.highest < 0.01 * height && beyond.lowest >= 0.0,
            "radius {radius}: {}..{} beyond the disc",
            beyond.lowest,
            beyond.highest
        );
    }
}

#[test]
fn a_point_of_light_keeps_its_light_and_its_place() {
    let eng = engine();
    for radius in [3.0, 5.0, 12.0, 24.0, 48.0] {
        let spread = LightSpread::of(&blurred(&eng, (radius, 0.0), SCENE, lamp), SCENE);
        let light_kept = spread.total / LAMP_LIGHT;
        assert!(
            (light_kept - 1.0).abs() < 0.02,
            "radius {radius}: ×{light_kept} of the light"
        );
        for (axis, lit) in [LAMP.0, LAMP.1].into_iter().enumerate() {
            let moved = spread.centre[axis] - (lit as f32 + 0.5);
            assert!(moved.abs() < 0.25, "radius {radius}: moved {moved} px");
        }
    }
}

#[test]
fn highlights_brighten_discs_of_small_lights_and_leave_broad_areas_alone() {
    let eng = engine();
    let lamp_on_grey = |x: u32, y: u32| {
        let on_lamp = x.abs_diff(LAMP.0) <= 1 && y.abs_diff(LAMP.1) <= 1;
        [if on_lamp { 4.0 } else { 0.1 }; 3]
    };
    let disc = |highlights: f32| {
        let px = blurred(&eng, (24.0, highlights), SCENE, lamp_on_grey);
        ring(&px, 0.0, 12.0).mean - 0.1
    };
    let (none, half, full) = (disc(0.0), disc(50.0), disc(100.0));
    assert!(half > none * 3.0, "{half} after {none}");
    assert!(full > half * 3.0, "{full} after {half}");

    let bright_sky = |_: u32, _: u32| [1.5; 3];
    for px in blurred(&eng, (24.0, 100.0), SCENE, bright_sky) {
        assert!((px[1] - 1.5).abs() < 1e-4, "{}", px[1]);
    }
}

#[test]
fn no_radius_is_the_photo_whatever_the_highlights_say() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let scene = detailed_scene(SCENE);
    let plain = {
        let rec = wide_gamut_record(&eng, "lens-blur-none", SCENE, &scene);
        working_pixels(&eng, &rec, RenderScale::SOURCE).0
    };
    for highlights in [0.0, 100.0] {
        assert!(blurred(&eng, (0.0, highlights), SCENE, &scene) == plain);
    }
}

#[test]
fn a_flat_photo_stays_flat_up_to_its_borders() {
    let eng = engine();
    for radius in RADII_OF_EVERY_WORKING_SIZE {
        for px in blurred(&eng, (radius, 60.0), Size::new(157, 117), |_, _| [0.4; 3]) {
            assert!((px[1] - 0.4).abs() < 2e-5, "radius {radius}: {}", px[1]);
        }
    }
}

#[test]
fn a_masked_background_never_drags_in_the_subject() {
    let eng = engine();
    let bright_subject = |x: u32, _: u32| [if x < SCENE.w / 2 { 8.0 } else { 0.2 }; 3];
    for radius in RADII_OF_EVERY_WORKING_SIZE {
        let mut rec = wide_gamut_record(&eng, "lens-no-bleed", SCENE, bright_subject);
        let background = everything_right_of(&eng, &mut rec, 0.5);
        let blur = inst(&eng, &mut rec, LENS_BLUR, |p| {
            p.set("radius", radius);
            p.set("highlights", 50.0f32);
        });
        push_inside_a_mask(&eng, &mut rec, background, vec![StackEntry::Tool(blur)]);
        let out = working_pixels(&eng, &rec, RenderScale::SOURCE).0;
        for (at, px) in out.iter().enumerate() {
            let wanted = bright_subject(at as u32 % SCENE.w, 0)[1];
            assert!(
                (px[1] / wanted - 1.0).abs() < 2e-3,
                "radius {radius}: {wanted} becomes {} at pixel {at}",
                px[1]
            );
        }
    }
}

#[test]
fn every_radius_costs_at_most_a_few_hundred_samples_per_pixel() {
    const ENOUGH_FOR_EVERY_RADIUS: u32 = 480;
    let frugal = engine_allowing_loop_iterations(LENS_BLUR, ENOUGH_FOR_EVERY_RADIUS);
    let free = engine_whose_renders_repeat_bit_for_bit();
    for radius in [5.0, 5.1, 16.0, 16.1, 32.0, 32.1, 200.0] {
        let [cheap, dear] =
            [&frugal, &free].map(|eng| blurred(eng, (radius, 50.0), SCENE, detailed_scene(SCENE)));
        assert!(
            cheap == dear,
            "radius {radius} needs more than {ENOUGH_FOR_EVERY_RADIUS} loop iterations"
        );
    }
}

#[test]
fn lens_blur_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 701, h: 403 };
    for (radius, scale) in [
        (4.0, 1.0),
        (12.0, 1.0),
        (24.0, 1.0),
        (40.0, 1.0),
        (60.0, 0.5),
    ] {
        assert_tiles_render_like_the_whole(SIZE, 340, RenderScale::new(scale), |eng| {
            let mut rec = wide_gamut_record(eng, "lens-tiles", SIZE, detailed_scene(SIZE));
            push(eng, &mut rec, LENS_BLUR, |p| {
                p.set("radius", radius as f32);
                p.set("highlights", 70.0f32);
            });
            rec
        });
    }
}
