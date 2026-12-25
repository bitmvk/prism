use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::export::ExportPixels;
use prism_core::io::{Cfa, SourceImage};
use prism_core::params::RangeVal;
use prism_core::render::{Display, NEVER_STALE, Render};
use prism_core::{Combine, Engine, ExportDepth, ExportSize, RenderRequest, Size};
use std::sync::LazyLock;

const PHOTO: Size = Size::new(4096, 3072);
const FIT_SCALE: f32 = 0.5;
const ZOOMED_SCALE: f32 = std::f32::consts::FRAC_1_SQRT_2;

fn hazy_light(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / PHOTO.w as f32, y as f32 / PHOTO.h as f32);
    let haze = 0.25 + 0.45 * (1.0 - v);
    let detail = (x as f32 * 1.9).sin() * (y as f32 * 2.3).cos() * (0.02 + 0.2 * v);
    let glint = if x % 97 < 3 && y % 89 < 3 { 2.5 } else { 0.0 };
    let light = (haze + detail * (0.5 + u) + glint).max(0.002);
    [light, light * 0.96, light * (0.85 + 0.2 * u)]
}

static HAZY_JPEG_LIKE: LazyLock<SourceImage> =
    LazyLock::new(|| rgb_source("hazy", PHOTO, hazy_light));

static HAZY_RAW: LazyLock<SourceImage> = LazyLock::new(|| {
    let texels = (0..PHOTO.h)
        .flat_map(|y| (0..PHOTO.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let [r, g, b] = hazy_light(x, y);
            match (x % 2, y % 2) {
                (0, 0) => r.min(1.0),
                (1, 1) => b.min(1.0),
                _ => g.min(1.0),
            }
        })
        .collect();
    mosaic_texels_source("hazy-raw", PHOTO, Cfa::bayer("RGGB"), texels)
});

fn dehazed_after_a_tone(eng: &Engine, rec: &mut EditRecord) {
    push(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.4f32)
    });
    push(eng, rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "dehaze", 70.0f32)
    });
}

fn brightened_in_a_luminance_range(eng: &Engine, rec: &mut EditRecord) {
    let range = inst(eng, rec, "bitmvk.mask.luminance", |p| {
        let (lo, hi, feather) = (0.35, 0.6, 0.05);
        p.set("range", RangeVal { lo, hi, feather })
    });
    let brighter = inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let layers = vec![layer(range, Combine::Add)];
    let masked = masked(rec, "range", layers, vec![StackEntry::Tool(brighter)]);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(masked))
    });
}

fn viewed_at(eng: &Engine, rec: &EditRecord, scale: f32) {
    let view = RenderRequest::full(RenderScale::new(scale));
    eng.render(rec, &Render::preview(view, NEVER_STALE), Display)
        .unwrap();
}

fn exported(eng: &Engine, rec: &EditRecord) -> Vec<u8> {
    exported_at(eng, rec, ExportSize::Original)
}

fn exported_at(eng: &Engine, rec: &EditRecord, size: ExportSize) -> Vec<u8> {
    let image = eng
        .export_image(rec, ExportDepth::Eight, size, None)
        .unwrap();
    match image.pixels {
        ExportPixels::Rgb8(codes) => codes,
        ExportPixels::Rgb16(_) => unreachable!("an 8-bit PNG is exported from 8-bit codes"),
    }
}

fn difference(got: &[u8], wanted: &[u8], what: &str) -> Option<String> {
    if got == wanted {
        return None;
    }
    assert_eq!(got.len(), wanted.len(), "{what}");
    let differences = got.iter().zip(wanted).map(|(g, w)| g.abs_diff(*w));
    let worst = differences.clone().max().unwrap_or(0);
    let differing = differences.filter(|&d| d > 0).count();
    let codes = got.len();
    Some(format!(
        "{what}: {differing} of {codes} codes differ, the worst by {worst}"
    ))
}

fn assert_no_differences(differences: Vec<String>) {
    assert!(differences.is_empty(), "{}", differences.join("\n"));
}

fn assert_exports_ignore_earlier_views(
    photo: &SourceImage,
    edit: impl Fn(&Engine, &mut EditRecord),
) {
    let mut differences = Vec::new();
    let mut exported_after = |views: &[f32], viewed_before_the_edit: bool| {
        let eng = engine_whose_renders_repeat_bit_for_bit();
        let mut rec = add_photo(&eng, photo.clone());
        if viewed_before_the_edit {
            views.iter().for_each(|&scale| viewed_at(&eng, &rec, scale));
        }
        edit(&eng, &mut rec);
        views.iter().for_each(|&scale| viewed_at(&eng, &rec, scale));
        let first = exported(&eng, &rec);
        let what = format!("the second export after views at {views:?}");
        differences.extend(difference(&exported(&eng, &rec), &first, &what));
        first
    };
    let cold = exported_after(&[], false);
    let mut differ_from_cold = Vec::new();
    for (what, views) in [
        ("a fit view", &[FIT_SCALE][..]),
        ("a zoomed view", &[ZOOMED_SCALE]),
        ("a fit and a zoomed view", &[FIT_SCALE, ZOOMED_SCALE]),
    ] {
        for viewed_before_the_edit in [false, true] {
            let what =
                format!("exported after {what}, viewed before the edit: {viewed_before_the_edit}");
            let after_views = exported_after(views, viewed_before_the_edit);
            differ_from_cold.extend(difference(&after_views, &cold, &what));
        }
    }
    differences.extend(differ_from_cold);
    assert_no_differences(differences);
}

#[test]
fn a_dehaze_export_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(&HAZY_JPEG_LIKE, dehazed_after_a_tone);
}

#[test]
fn a_dehaze_export_of_a_raw_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(&HAZY_RAW, dehazed_after_a_tone);
}

#[test]
fn a_range_mask_export_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(&HAZY_JPEG_LIKE, brightened_in_a_luminance_range);
}

#[test]
fn a_dehaze_above_a_range_mask_exports_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(&HAZY_JPEG_LIKE, |eng, rec| {
        brightened_in_a_luminance_range(eng, rec);
        dehazed_after_a_tone(eng, rec);
    });
}

#[test]
fn a_scaled_export_neither_reads_nor_replaces_the_proxy_of_a_view() {
    const VIEWS_THAT_BUILD_A_PROXY: [f32; 2] = [0.35, FIT_SCALE];
    const LONG_EDGES: [u32; 2] = [1024, 1800];
    type Edit = fn(&Engine, &mut EditRecord);
    let edits: [(&str, Edit); 2] = [
        ("Dehaze", dehazed_after_a_tone),
        ("a range mask", brightened_in_a_luminance_range),
    ];
    let photos = [("a JPEG", &*HAZY_JPEG_LIKE), ("a raw", &*HAZY_RAW)];
    let mut differences = Vec::new();
    for ((edited_with, edit), (kind, photo)) in edits.into_iter().zip(photos) {
        let opened = || {
            let eng = engine_whose_renders_repeat_bit_for_bit();
            let mut rec = add_photo(&eng, photo.clone());
            edit(&eng, &mut rec);
            (eng, rec)
        };
        let sizes = LONG_EDGES.map(ExportSize::LongEdge);
        let cold = sizes.map(|size| {
            let (eng, rec) = opened();
            let codes = exported_at(&eng, &rec, size);
            assert_eq!(eng.debug_stats().proxy_bytes, 0, "an export keeps no proxy");
            codes
        });
        for view in VIEWS_THAT_BUILD_A_PROXY {
            let (eng, rec) = opened();
            viewed_at(&eng, &rec, view);
            let built_by_the_view = eng.debug_stats();
            assert!(built_by_the_view.proxy_builds > 0, "a view builds a proxy");
            for (size, cold) in sizes.into_iter().zip(&cold) {
                let what = format!("{kind} with {edited_with} at {size:?} after a view at {view}");
                differences.extend(difference(&exported_at(&eng, &rec, size), cold, &what));
            }
            let now = eng.debug_stats();
            assert_eq!(
                (now.proxy_builds, now.proxy_bytes),
                (
                    built_by_the_view.proxy_builds,
                    built_by_the_view.proxy_bytes
                ),
                "the view's proxy stays"
            );
        }
    }
    assert_no_differences(differences);
}

#[test]
fn an_export_probes_the_photo_once_and_only_for_a_tool_that_reads_it() {
    let eng = engine_whose_renders_repeat_bit_for_bit();
    let mut rec = add_photo(&eng, HAZY_JPEG_LIKE.clone());
    push(&eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.4f32)
    });
    viewed_at(&eng, &rec, FIT_SCALE);
    let analyses = || {
        let d = eng.debug_stats();
        (d.probe_inputs, d.range_inputs)
    };
    exported(&eng, &rec);
    assert_eq!(analyses(), (0, 0), "a tone reads no probe");
    push(&eng, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "dehaze", 70.0f32)
    });
    exported(&eng, &rec);
    exported(&eng, &rec);
    assert_eq!(analyses(), (1, 0), "a second export reuses the probe");
}

fn shown_at(eng: &Engine, rec: &EditRecord, scale: f32) -> Vec<u8> {
    let view = RenderRequest::full(RenderScale::new(scale));
    let (shown, _) = eng
        .render(rec, &Render::preview(view, NEVER_STALE), Display)
        .unwrap();
    prism_core::gpu::read_texture_raw(eng.gpu(), &shown).unwrap()
}

#[test]
fn a_view_is_the_same_whether_or_not_the_photo_was_exported_before_it() {
    type Edit = fn(&Engine, &mut EditRecord);
    let edits: [(&str, Edit); 2] = [
        ("Dehaze", dehazed_after_a_tone),
        ("a range mask", brightened_in_a_luminance_range),
    ];
    let mut differences = Vec::new();
    for (edited_with, edit) in edits {
        for scale in [FIT_SCALE, ZOOMED_SCALE] {
            let view_after_the_edit = |exported_before_it: bool| {
                let eng = engine_whose_renders_repeat_bit_for_bit();
                let mut rec = add_photo(&eng, HAZY_JPEG_LIKE.clone());
                viewed_at(&eng, &rec, scale);
                edit(&eng, &mut rec);
                if exported_before_it {
                    exported(&eng, &rec);
                }
                shown_at(&eng, &rec, scale)
            };
            differences.extend(difference(
                &view_after_the_edit(true),
                &view_after_the_edit(false),
                &format!("a view at {scale} after an export with {edited_with}"),
            ));
        }
    }
    assert_no_differences(differences);
}
