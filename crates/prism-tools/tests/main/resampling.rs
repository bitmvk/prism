use crate::common::*;
use prism_core::{Engine, Params, RenderScale, Size};

const SCENE: Size = Size { w: 160, h: 120 };
const DARK: f32 = 0.05;
const BRIGHT: f32 = 20.0;
const PX_CLEAR_OF_THE_BORDER: u32 = 6;

fn hdr_edge(x: u32, _: u32) -> [f32; 3] {
    [if x < SCENE.w / 2 { DARK } else { BRIGHT }; 3]
}

fn stripes(period_px: f32) -> impl Fn(u32, u32) -> [f32; 3] {
    move |x, _| [0.3 + 0.2 * (x as f32 * std::f32::consts::TAU / period_px).sin(); 3]
}

fn through_geometry(
    eng: &Engine,
    scene: impl Fn(u32, u32) -> [f32; 3],
    transform: &[(&str, f32)],
) -> (Vec<[f32; 4]>, Size) {
    let mut rec = wide_gamut_record(eng, "resampling", SCENE, scene);
    push(eng, &mut rec, "bitmvk.geometry", |p| set_all(p, transform));
    let (px, size, _) = working_pixels(eng, &rec, RenderScale::SOURCE);
    (px, size)
}

fn set_all(p: &mut Params, transform: &[(&str, f32)]) {
    for &(key, value) in transform {
        set_field(p, "geometry", key, value);
    }
}

fn green_inside(
    px: &[[f32; 4]],
    size: Size,
    columns: std::ops::Range<u32>,
    rows: std::ops::Range<u32>,
) -> Vec<f32> {
    rows.flat_map(|y| (columns.clone()).map(move |x| px[(y * size.w + x) as usize][1]))
        .collect()
}

fn spread(values: &[f32]) -> f32 {
    let mean = values.iter().sum::<f32>() / values.len() as f32;
    (values.iter().map(|v| (v - mean).powi(2)).sum::<f32>() / values.len() as f32).sqrt()
}

#[test]
fn a_bright_edge_never_rings_below_or_above_its_sides() {
    let eng = engine();
    for transform in [
        vec![("rotate", 3.0)],
        vec![("rotate", 7.0), ("scale", 130.0)],
        vec![("vertical", 30.0), ("horizontal", 20.0), ("scale", 140.0)],
        vec![("rotate", 4.0), ("scale", 80.0)],
    ] {
        let (px, size) = through_geometry(&eng, hdr_edge, &transform);
        let centre = green_inside(
            &px,
            size,
            size.w / 3..size.w * 2 / 3,
            size.h / 3..size.h * 2 / 3,
        );
        let lowest = centre.iter().copied().fold(f32::MAX, f32::min);
        let highest = centre.iter().copied().fold(f32::MIN, f32::max);
        assert!(
            lowest >= DARK * 0.9999 && highest <= BRIGHT * 1.0001,
            "{transform:?}: {lowest}..{highest}"
        );
        assert!(lowest < DARK * 1.01 && highest > BRIGHT * 0.99);
    }
}

#[test]
fn a_small_rotation_keeps_the_contrast_of_fine_detail() {
    const SHARE_A_LINEAR_FILTER_KEEPS: f32 = 0.86;
    let eng = engine();
    let (px, size) = through_geometry(&eng, stripes(4.0), &[("rotate", 2.0)]);
    let inside = PX_CLEAR_OF_THE_BORDER..size.w - PX_CLEAR_OF_THE_BORDER;
    let rows = PX_CLEAR_OF_THE_BORDER..size.h - PX_CLEAR_OF_THE_BORDER;
    let kept = spread(&green_inside(&px, size, inside, rows)) / (0.2 / 2f32.sqrt());
    assert!(kept > SHARE_A_LINEAR_FILTER_KEEPS + 0.05, "kept ×{kept}");
}

#[test]
fn detail_too_fine_for_a_shrunk_frame_averages_out_instead_of_aliasing() {
    let eng = engine();
    for period_px in [2.2, 2.6, 3.0] {
        let (px, size) = through_geometry(&eng, stripes(period_px), &[("scale", 50.0)]);
        let centre = green_inside(
            &px,
            size,
            size.w * 3 / 8..size.w * 5 / 8,
            size.h * 3 / 8..size.h * 5 / 8,
        );
        let aliased = spread(&centre) / (0.2 / 2f32.sqrt());
        assert!(aliased < 0.2, "period {period_px}: ×{aliased} is left");
        let mean = centre.iter().sum::<f32>() / centre.len() as f32;
        assert!((mean - 0.3).abs() < 0.01, "period {period_px}: mean {mean}");
    }
}

#[test]
fn the_far_side_of_a_strong_keystone_does_not_alias() {
    let eng = engine();
    let transform = [("vertical", 100.0), ("scale", 60.0)];
    let (px, size) = through_geometry(&eng, stripes(2.3), &transform);
    let (marks, _) = through_geometry(&eng, |_, _| [0.3; 3], &transform);
    let row_spread = |y: u32| {
        let row: Vec<f32> = (size.w * 2 / 5..size.w * 3 / 5)
            .map(|x| (y * size.w + x) as usize)
            .filter(|&at| (marks[at][1] - 0.3).abs() < 1e-3)
            .map(|at| px[at][1])
            .collect();
        (row.len() > 16).then(|| spread(&row))
    };
    let spreads: Vec<f32> = (0..size.h).filter_map(row_spread).collect();
    assert!(spreads.len() > 20, "{} rows show the photo", spreads.len());
    let worst = spreads.iter().copied().fold(0.0, f32::max) / (0.2 / 2f32.sqrt());
    assert!(
        worst < 0.3,
        "×{worst} is left of stripes nobody can resolve"
    );
}

#[test]
fn a_flat_field_stays_flat_through_every_filter_width() {
    let eng = engine();
    for scale in [200.0, 95.0, 85.0, 75.0, 50.0] {
        let transform = [("scale", scale), ("rotate", 3.0), ("vertical", 20.0)];
        let (px, size) = through_geometry(&eng, |_, _| [0.3; 3], &transform);
        let centre = green_inside(
            &px,
            size,
            size.w * 3 / 8..size.w * 5 / 8,
            size.h * 3 / 8..size.h * 5 / 8,
        );
        assert!(
            centre.iter().all(|v| (v - 0.3).abs() < 1e-6),
            "scale {scale}"
        );
    }
}

#[test]
fn resampled_tiles_render_exactly_like_the_whole() {
    const SIZE: Size = Size { w: 320, h: 240 };
    for transform in [
        [("rotate", 5.0), ("vertical", 0.0), ("scale", 100.0)],
        [("rotate", 3.0), ("vertical", 40.0), ("scale", 85.0)],
        [("rotate", -8.0), ("vertical", -60.0), ("scale", 50.0)],
    ] {
        assert_tiles_render_like_the_whole(SIZE, 160, RenderScale::SOURCE, |eng| {
            let scene = crate::picture_quality::detailed_scene(SIZE);
            let mut rec = wide_gamut_record(eng, "resampling-tiles", SIZE, scene);
            push(eng, &mut rec, "bitmvk.geometry", |p| set_all(p, &transform));
            rec
        });
    }
}
