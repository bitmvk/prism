use crate::common::*;
use crate::picture_quality::detailed_scene;
use prism_core::edit::StackEntry;
use prism_core::{Engine, RenderScale, Size};

const BLUR: &str = "bitmvk.blur";
const SCENE: Size = Size { w: 256, h: 192 };
const LAMP: (u32, u32) = (131, 94);
const LAMP_LIGHT: f32 = 1000.0;
const RADII_WHERE_THE_WORKING_SIZE_CHANGES: [f32; 3] = [16.0 / 3.0, 32.0 / 3.0, 64.0 / 3.0];

fn lamp(x: u32, y: u32) -> [f32; 3] {
    [if (x, y) == LAMP { LAMP_LIGHT } else { 0.0 }; 3]
}

fn blurred(
    eng: &Engine,
    radius: f32,
    size: Size,
    scene: impl Fn(u32, u32) -> [f32; 3],
) -> Vec<[f32; 4]> {
    let mut rec = wide_gamut_record(eng, "blur", size, scene);
    push(eng, &mut rec, BLUR, |p| p.set("radius", radius));
    working_pixels(eng, &rec, RenderScale::SOURCE).0
}

#[test]
fn a_point_of_light_spreads_by_the_radius_without_moving_or_losing_light() {
    let eng = engine();
    for radius in [1.0, 2.5, 5.0, 6.0, 10.0, 12.0, 20.0, 24.0] {
        let spread = LightSpread::of(&blurred(&eng, radius, SCENE, lamp), SCENE);
        let light_kept = spread.total / LAMP_LIGHT;
        assert!(
            (light_kept - 1.0).abs() < 0.005,
            "radius {radius}: ×{light_kept} of the light"
        );
        for (axis, lit) in [LAMP.0, LAMP.1].into_iter().enumerate() {
            let moved = spread.centre[axis] - (lit as f32 + 0.5);
            assert!(moved.abs() < 0.05, "radius {radius}: moved {moved} px");
            let measured = spread.variance[axis].sqrt();
            assert!(
                (measured / radius - 1.0).abs() < 0.02,
                "radius {radius} spreads {measured} px"
            );
        }
    }
}

#[test]
fn nothing_jumps_where_the_blur_changes_its_working_size() {
    let eng = engine();
    for radius in RADII_WHERE_THE_WORKING_SIZE_CHANGES {
        let either_side =
            [0.999, 1.001].map(|by| blurred(&eng, radius * by, SCENE, detailed_scene(SCENE)));
        let worst = (either_side[0].iter().zip(&either_side[1]))
            .map(|(a, b)| (a[1] - b[1]).abs())
            .fold(0.0, f32::max);
        assert!(worst < 0.01, "radius {radius}: a jump of {worst}");
    }
}

#[test]
fn a_tiny_radius_is_almost_the_photo_and_no_radius_is_the_photo() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let scene = detailed_scene(SCENE);
    let plain = {
        let rec = wide_gamut_record(&eng, "blur-none", SCENE, &scene);
        working_pixels(&eng, &rec, RenderScale::SOURCE).0
    };
    assert!(blurred(&eng, 0.0, SCENE, &scene) == plain);
    let tiny = blurred(&eng, 0.34, SCENE, &scene);
    let worst = (tiny.iter().zip(&plain))
        .map(|(a, b)| (a[1] - b[1]).abs())
        .fold(0.0, f32::max);
    assert!(worst < 0.01, "{worst}");
}

#[test]
fn every_radius_costs_at_most_a_few_hundred_samples_per_pixel() {
    const ENOUGH_FOR_EVERY_RADIUS: u32 = 300;
    let frugal = engine_allowing_loop_iterations(BLUR, ENOUGH_FOR_EVERY_RADIUS);
    let free = engine_whose_renders_repeat_bit_for_bit();
    for radius in [5.3, 5.4, 10.6, 10.7, 21.3, 21.4, 64.0, 200.0] {
        let scene = detailed_scene(SCENE);
        assert!(
            blurred(&frugal, radius, SCENE, &scene) == blurred(&free, radius, SCENE, &scene),
            "radius {radius} needs more than {ENOUGH_FOR_EVERY_RADIUS} loop iterations"
        );
    }
}

const SUBJECT_LIGHT: f32 = 8.0;
const BACKGROUND_LIGHT: f32 = 0.2;

fn bright_subject_on_the_left(x: u32, _: u32) -> [f32; 3] {
    [if x < SCENE.w / 2 {
        SUBJECT_LIGHT
    } else {
        BACKGROUND_LIGHT
    }; 3]
}

#[test]
fn blurring_a_masked_background_never_drags_in_the_subject() {
    let eng = engine();
    for radius in [3.0, 8.0, 15.0, 60.0] {
        let mut rec = wide_gamut_record(&eng, "no-bleed", SCENE, bright_subject_on_the_left);
        let background = everything_right_of(&eng, &mut rec, 0.5);
        let blur = inst(&eng, &mut rec, BLUR, |p| p.set("radius", radius));
        push_inside_a_mask(&eng, &mut rec, background, vec![StackEntry::Tool(blur)]);
        let out = working_pixels(&eng, &rec, RenderScale::SOURCE).0;
        for (at, px) in out.iter().enumerate() {
            let wanted = bright_subject_on_the_left(at as u32 % SCENE.w, 0)[1];
            assert!(
                (px[1] / wanted - 1.0).abs() < 1e-3,
                "radius {radius}: {wanted} becomes {} at pixel {at}",
                px[1]
            );
        }
    }
}

#[test]
fn a_blur_under_two_masks_gathers_only_what_both_cover() {
    let eng = engine();
    let thirds = |x: u32, _: u32| {
        let left_of_both = x < SCENE.w / 4;
        let left_of_one = x < SCENE.w / 2;
        [if left_of_both {
            8.0
        } else if left_of_one {
            4.0
        } else {
            BACKGROUND_LIGHT
        }; 3]
    };
    let mut rec = wide_gamut_record(&eng, "nested-bleed", SCENE, thirds);
    let blur = inst(&eng, &mut rec, BLUR, |p| p.set("radius", 12.0f32));
    let narrow = everything_right_of(&eng, &mut rec, 0.25);
    let inner = masked(
        &mut rec,
        "inner",
        vec![narrow],
        vec![StackEntry::Tool(blur)],
    );
    let wide = everything_right_of(&eng, &mut rec, 0.5);
    push_inside_a_mask(&eng, &mut rec, wide, vec![StackEntry::Masked(inner)]);
    let out = working_pixels(&eng, &rec, RenderScale::SOURCE).0;
    for (at, px) in out.iter().enumerate() {
        let wanted = thirds(at as u32 % SCENE.w, 0)[1];
        assert!((px[1] / wanted - 1.0).abs() < 1e-3, "pixel {at}: {}", px[1]);
    }
}

#[test]
fn an_inverted_mask_covers_what_it_leaves_out() {
    let eng = engine();
    let mut rec = wide_gamut_record(&eng, "inverted-bleed", SCENE, bright_subject_on_the_left);
    let background = everything_right_of(&eng, &mut rec, 0.5);
    let blur = inst(&eng, &mut rec, BLUR, |p| p.set("radius", 12.0f32));
    let mut mask = masked(
        &mut rec,
        "inverted",
        vec![background],
        vec![StackEntry::Tool(blur)],
    );
    mask.mask.invert = true;
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(mask))
    });
    let out = working_pixels(&eng, &rec, RenderScale::SOURCE).0;
    for (at, px) in out.iter().enumerate() {
        let wanted = bright_subject_on_the_left(at as u32 % SCENE.w, 0)[1];
        assert!((px[1] / wanted - 1.0).abs() < 1e-3, "pixel {at}: {}", px[1]);
    }
}

#[test]
fn a_flat_photo_stays_flat_up_to_its_borders() {
    let eng = engine();
    for radius in [2.0, 8.0, 18.0, 80.0] {
        for px in blurred(&eng, radius, Size::new(157, 117), |_, _| [0.4; 3]) {
            assert!((px[1] - 0.4).abs() < 1e-5, "radius {radius}: {}", px[1]);
        }
    }
}

#[test]
fn blurring_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 701, h: 403 };
    for (radius, scale) in [
        (4.0, 1.0),
        (9.0, 1.0),
        (18.0, 1.0),
        (40.0, 1.0),
        (40.0, 0.5),
    ]
    .into_iter()
    .chain(RADII_WHERE_THE_WORKING_SIZE_CHANGES.map(|r| (r, 1.0)))
    .chain(RADII_WHERE_THE_WORKING_SIZE_CHANGES.map(|r| (r + 0.01, 1.0)))
    {
        assert_tiles_render_like_the_whole(SIZE, 320, RenderScale::new(scale), |eng| {
            let mut rec = wide_gamut_record(eng, "blur-tiles", SIZE, detailed_scene(SIZE));
            push(eng, &mut rec, BLUR, |p| p.set("radius", radius));
            rec
        });
    }
}

fn reach_along_each_axis(radius: f32, scale: f32) -> u32 {
    let def = builtin_variant(BLUR);
    let params = def.default_params().with("radius", radius);
    let prism_core::tool::ReachPx { x, y } = def
        .reach(prism_core::tool::Caller::Plan, &params, &hook_ctx(scale))
        .unwrap();
    assert_eq!(x, y, "a blur reaches as far across as down");
    x
}

#[test]
fn a_blur_reaches_its_farthest_tap_and_once_it_works_smaller_its_round_trip_through_the_smaller_size()
 {
    for (radius, scale, reach) in [
        (0.0, 1.0, 0),
        (1.0, 1.0, 3),
        (4.0, 1.0, 12),
        (9.0, 1.0, 31),
        (18.0, 1.0, 63),
        (40.0, 1.0, 135),
        (40.0, 0.5, 67),
        (200.0, 1.0, 615),
    ] {
        assert_eq!(
            reach_along_each_axis(radius, scale),
            reach,
            "radius {radius} at {scale}"
        );
    }
}

#[test]
fn a_blur_that_changes_nothing_reaches_nothing() {
    let def = builtin_variant(BLUR);
    let params = def
        .default_params()
        .with("radius", 40.0f32)
        .with("amount", 0.0f32);
    assert_eq!(
        def.reach(prism_core::tool::Caller::Plan, &params, &hook_ctx(1.0))
            .unwrap(),
        prism_core::tool::ReachPx::NONE
    );
}

#[test]
fn a_masked_blur_renders_the_same_in_tiles_as_whole() {
    const SIZE: Size = Size { w: 701, h: 403 };
    for radius in [4.0f32, 18.0, 40.0] {
        assert_tiles_render_like_the_whole(SIZE, 320, RenderScale::SOURCE, |eng| {
            let mut rec = wide_gamut_record(eng, "masked-tiles", SIZE, detailed_scene(SIZE));
            let background = everything_right_of(eng, &mut rec, 0.47);
            let blur = inst(eng, &mut rec, BLUR, |p| p.set("radius", radius));
            push_inside_a_mask(eng, &mut rec, background, vec![StackEntry::Tool(blur)]);
            rec
        });
    }
}
