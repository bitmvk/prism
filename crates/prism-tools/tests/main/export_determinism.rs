use crate::common;
use common::*;
use prism_core::RenderScale;
use prism_core::edit::{EditRecord, StackEntry};
use prism_core::export::ExportPixels;
use prism_core::io::Cfa;
use prism_core::params::RangeVal;
use prism_core::render::{Display, NEVER_STALE, Render};
use prism_core::{Combine, Engine, ExportEncoder, ExportFormat, ExportSize, RenderRequest, Size};

const PHOTO: Size = Size::new(3072, 2304);
const FIT_SCALE: f32 = 0.75;
const ZOOMED_SCALE: f32 = 0.95;

fn hazy_light(x: u32, y: u32) -> [f32; 3] {
    let (u, v) = (x as f32 / PHOTO.w as f32, y as f32 / PHOTO.h as f32);
    let haze = 0.25 + 0.45 * (1.0 - v);
    let detail = (x as f32 * 1.9).sin() * (y as f32 * 2.3).cos() * (0.02 + 0.2 * v);
    let glint = if x % 97 < 3 && y % 89 < 3 { 2.5 } else { 0.0 };
    let light = (haze + detail * (0.5 + u) + glint).max(0.002);
    [light, light * 0.96, light * (0.85 + 0.2 * u)]
}

fn hazy_jpeg_like_photo(eng: &Engine) -> Photo {
    add_photo(eng, rgb_source("hazy", PHOTO, hazy_light))
}

fn hazy_raw(eng: &Engine) -> Photo {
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
    let mosaic = mosaic_texels_source("hazy-raw", PHOTO, Cfa::bayer("RGGB"), texels);
    add_photo(eng, mosaic)
}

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
    let encoder = ExportEncoder::Format(ExportFormat::Png8);
    let image = eng
        .export_image(rec, encoder, ExportSize::Original, None)
        .unwrap();
    match image.pixels {
        ExportPixels::Rgb8(codes) => codes,
        ExportPixels::Rgb16(_) => unreachable!("an 8-bit PNG is exported from 8-bit codes"),
    }
}

fn assert_same_codes(got: &[u8], wanted: &[u8], what: &str) {
    assert_eq!(got.len(), wanted.len(), "{what}");
    let differences = got.iter().zip(wanted).map(|(g, w)| g.abs_diff(*w));
    let worst = differences.clone().max().unwrap_or(0);
    let differing = differences.filter(|&d| d > 0).count();
    assert_eq!(
        (worst, differing),
        (0, 0),
        "{what}: {differing} of {} codes differ, the worst by {worst}",
        got.len()
    );
}

fn assert_exports_ignore_earlier_views(
    photo: impl Fn(&Engine) -> Photo,
    edit: impl Fn(&Engine, &mut EditRecord),
) {
    let exported_after = |views: &[f32], viewed_before_the_edit: bool| {
        let eng = engine();
        let mut rec = photo(&eng);
        if viewed_before_the_edit {
            views.iter().for_each(|&scale| viewed_at(&eng, &rec, scale));
        }
        edit(&eng, &mut rec);
        views.iter().for_each(|&scale| viewed_at(&eng, &rec, scale));
        let first = exported(&eng, &rec);
        assert_same_codes(
            &exported(&eng, &rec),
            &first,
            &format!("the second export after views at {views:?}"),
        );
        first
    };
    let cold = exported_after(&[], false);
    for (what, views) in [
        ("a fit view", &[FIT_SCALE][..]),
        ("a zoomed view", &[ZOOMED_SCALE]),
        ("a fit and a zoomed view", &[FIT_SCALE, ZOOMED_SCALE]),
    ] {
        for viewed_before_the_edit in [false, true] {
            assert_same_codes(
                &exported_after(views, viewed_before_the_edit),
                &cold,
                &format!("exported after {what}, viewed before the edit: {viewed_before_the_edit}"),
            );
        }
    }
}

#[test]
fn a_dehaze_export_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(hazy_jpeg_like_photo, dehazed_after_a_tone);
}

#[test]
fn a_dehaze_export_of_a_raw_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(hazy_raw, dehazed_after_a_tone);
}

#[test]
fn a_range_mask_export_is_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(hazy_jpeg_like_photo, brightened_in_a_luminance_range);
}

#[test]
fn a_dehaze_above_a_range_mask_exports_the_same_whatever_was_viewed_before() {
    assert_exports_ignore_earlier_views(hazy_jpeg_like_photo, |eng, rec| {
        brightened_in_a_luminance_range(eng, rec);
        dehazed_after_a_tone(eng, rec);
    });
}

#[test]
fn an_export_probes_the_photo_once_and_only_for_a_tool_that_reads_it() {
    let eng = engine();
    let mut rec = hazy_jpeg_like_photo(&eng);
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
    let edits: [fn(&Engine, &mut EditRecord); 2] =
        [dehazed_after_a_tone, brightened_in_a_luminance_range];
    for edit in edits {
        let view_after_the_edit = |exported_before_it: bool| {
            let eng = engine();
            let mut rec = hazy_jpeg_like_photo(&eng);
            viewed_at(&eng, &rec, FIT_SCALE);
            edit(&eng, &mut rec);
            if exported_before_it {
                exported(&eng, &rec);
            }
            shown_at(&eng, &rec, FIT_SCALE)
        };
        assert_same_codes(
            &view_after_the_edit(true),
            &view_after_the_edit(false),
            "a view after an export",
        );
    }
}
