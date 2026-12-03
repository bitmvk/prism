//! The developed preview proxy (scale < 1) must match the per-tile develop within f16
//! rounding, full-scale renders must be unaffected, and the native-bit-depth readback
//! must match the f32 path.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId, StackEntry};
use prism_core::engine::RenderedPixels;
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::{BitDepth, Engine, Primaries, Pt, Rect, RenderRequest, Size};

const TW: u32 = 320;
const TH: u32 = 240;

/// A synthetic raw mosaic with smooth gradients and fine detail.
fn mosaiced(eng: &Engine, name: &str) -> EditRecord {
    let data = (0..TH)
        .flat_map(|y| (0..TW).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / TW as f32;
            (0.25 + 0.6 * fx) * (0.8 + 0.2 * (y as f32 * 0.35).sin())
        })
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        Size::new(TW, TH),
        Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0; 3],
            cam_to_xyz: Primaries::REC709.to_xyz(),
        }),
    ))
    .unwrap()
}

/// A stack with a pixel tool, a filter with a halo, and a filter with a pyramid.
fn stack(eng: &Engine, rec: &mut EditRecord) {
    push(eng, rec, "builtin.basic", |p| {
        set_field(p, "tone", "exposure", 0.4f32);
        set_field(p, "tone", "contrast", 15.0f32);
    });
    push(eng, rec, "builtin.sharpen", |p| {
        p.set("amount", 80.0f32);
        p.set("radius", 1.5f32);
    });
    push(eng, rec, "builtin.basic", |p| {
        set_field(p, "presence", "clarity", 40.0f32)
    });
}

/// The proxy stores the developed base as f16, so a scale < 1 preview differs from the
/// direct f32 develop only by f16 rounding of the base (≈ 4.9e-4 relative): at most one
/// code on the U8 output (a value next to a rounding boundary), and within a tight
/// tolerance on the unquantized F16 output.
#[test]
fn preview_proxy_matches_direct_develop_within_f16() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-f16");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(0.25);

    // U8 (the app's target).
    let (with_proxy, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(false);
    let (direct, stats) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(true);
    assert!(
        stats.dispatches > 0 && stats.cache_hits == 0,
        "the direct develop must not reuse proxy results: {stats:?}"
    );
    assert_eq!(with_proxy.size, direct.size);
    let worst = max_diff(&with_proxy, &direct);
    assert!(
        worst < 1.5 / 255.0,
        "U8 output differs by more than a code: {worst}"
    );

    // F16 output (no quantization): the base f16 rounding shows through.
    rec.output.bit_depth = prism_core::BitDepth::F16;
    let (with_proxy, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(true);
    assert_eq!(with_proxy.size, direct.size);
    let worst = with_proxy
        .data
        .iter()
        .zip(&direct.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs()))
        .fold(0.0f32, f32::max);
    // f16 has 11 bits of mantissa (≈ 4.9e-4 relative); a couple of thousandths covers
    // that plus a little stack amplification.
    assert!(
        worst < 4e-3,
        "proxy differs from direct develop by {worst} (>4e-3)"
    );
}

/// An interactive frame renders the stack at a smaller scale sampled from a finer proxy.
/// It must match a direct develop at that scale, and the second frame must reuse the proxy.
#[test]
fn interactive_frame_from_finer_proxy_matches_direct_and_reuses_it() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-interactive");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(0.25);

    // Reference: no proxy at all, the original per-tile develop at the small scale.
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(true);

    let builds = eng.debug_stats().proxy_builds;
    let (size, native, _) = eng.render_pixels_native(&rec, req.develop_at(0.5)).unwrap();
    let RenderedPixels::Rgba8(bytes) = native else {
        panic!("expected Rgba8 for the default U8 output target");
    };
    assert_eq!(size, direct.size);
    // The proxy holds a 0.5-scale f16 develop; the interactive base is a bilinear sample
    // of it, while the reference box-filters the full source. Both average the same
    // footprint, so the difference is only filter kernel and f16 rounding.
    let worst = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .zip(&direct.data)
        .map(|(got, want)| {
            [0, 1, 2]
                .into_iter()
                .map(|c| (got[c] as f32 / 255.0 - want[c]).abs())
                .fold(0.0f32, f32::max)
        })
        .fold(0.0f32, f32::max);
    assert!(
        worst < 0.01,
        "interactive frame differs from the direct render by {worst} (>0.01)"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "the finer proxy was developed once"
    );

    // A second interactive frame reuses that proxy: no new develop, identical pixels.
    let (_, again, _) = eng.render_pixels_native(&rec, req.develop_at(0.5)).unwrap();
    let RenderedPixels::Rgba8(again) = again else {
        panic!("expected Rgba8 for the default U8 output target");
    };
    assert_eq!(eng.debug_stats().proxy_builds, builds + 1);
    assert_eq!(again, bytes);
}

/// Full-scale renders never use the proxy, so they are bit-identical with it on or off.
#[test]
fn full_scale_is_identical_with_or_without_proxy() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-full");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(1.0);

    let (with_proxy, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(true);

    assert_eq!(with_proxy.size, direct.size);
    assert_eq!(
        with_proxy.data, direct.data,
        "scale 1.0 must ignore the proxy"
    );
}

/// The native U8 readback is byte-identical to the f32 path converted to u8 on the CPU.
#[test]
fn native_u8_readback_matches_f32_path() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "readback-u8");
    stack(&eng, &mut rec);
    let req = RenderRequest::full(0.5);

    let (f32px, _) = eng.render_pixels(&rec, req).unwrap();
    let (size, native, _) = eng.render_pixels_native(&rec, req).unwrap();
    let RenderedPixels::Rgba8(bytes) = native else {
        panic!("expected Rgba8 for the default U8 output target");
    };
    assert_eq!(size, f32px.size);
    let converted: Vec<u8> = f32px
        .data
        .iter()
        .flatten()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    assert_eq!(bytes, converted, "native readback must equal the f32 path");
}

/// A stack with a halo, for the tiling tests.
fn tiling_record(eng: &Engine, name: &str) -> EditRecord {
    let mut rec = mosaiced(eng, name);
    push(eng, &mut rec, "builtin.basic", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(eng, &mut rec, "builtin.sharpen", |p| {
        p.set("amount", 60.0f32);
        p.set("radius", 1.0f32);
    });
    rec
}

/// The proxy is bounded by neither `max_tile` nor the cache budget: one wider than a tile
/// is developed in tiles, and equals the proxy developed in one piece.
#[test]
fn proxy_over_max_tile_is_developed_in_tiles() {
    let req = RenderRequest::full(0.5);
    let eng = engine();
    let rec = tiling_record(&eng, "proxy-tiled");
    let (whole, s1) = eng.render_pixels(&rec, req).unwrap();
    assert_eq!(s1.tiles, 1);

    let eng = engine();
    // The 160 × 120 proxy is wider than a tile and larger than the cache budget.
    eng.set_max_tile(64);
    eng.set_cache_budget(1 << 10);
    let rec = tiling_record(&eng, "proxy-tiled");
    let (tiled, s2) = eng.render_pixels(&rec, req).unwrap();
    let d = eng.debug_stats();
    assert_eq!(
        (d.proxy_builds, d.proxy_bytes),
        (1, 160 * 120 * 8),
        "the proxy is used"
    );
    assert!(
        s2.tiles > 1 && s2.dispatches > s1.dispatches,
        "max_tile 64 should tile ({s2:?} vs {s1:?})"
    );
    assert!(
        max_diff(&whole, &tiled) < 1e-6,
        "tiled proxy differs from untiled"
    );
}

/// A 50 MP raw (8192 × 6144) with a centered crop keeping `keep` of each side, under the
/// Android app's tile bound and budgets. Returns the scale of a 1600 px render.
fn android_50mp(name: &str, keep: f32) -> (Engine, EditRecord, f32) {
    const W: u32 = 8192;
    const H: u32 = 6144;
    let eng = engine();
    eng.set_max_tile(2048);
    eng.set_cache_budget(64 << 20);
    eng.set_upload_budget(48 << 20);
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| 0.05 + 0.5 * x as f32 / W as f32 + 0.3 * y as f32 / H as f32)
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.0; 3],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    push(&eng, &mut rec, "builtin.basic", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(&eng, &mut rec, "builtin.geometry", |p| {
        let side = [1.0, H as f32 / W as f32];
        let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
        let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
        );
    });
    let frame = eng.render_size(&rec, RenderRequest::full(1.0)).unwrap();
    (eng, rec, 1600.0 / frame.long_edge() as f32)
}

/// A 40% crop previewed at 1600 px (density 0.488) needs a proxy on the next density
/// step, 0.5: 4096 × 3072, wider than the app's tile bound and larger than its cache
/// budget. It is built once and later renders develop nothing.
#[test]
fn cropped_50mp_preview_reuses_one_proxy() {
    let (eng, mut rec, scale) = android_50mp("proxy-50mp-40", 0.4);
    let req = RenderRequest::full(scale);
    eng.render_pixels(&rec, req).unwrap();
    let d = eng.debug_stats();
    assert_eq!((d.proxy_builds, d.proxy_bytes), (1, 4096 * 3072 * 8));

    let exposure = match &rec.stack[0] {
        StackEntry::Tool(i) => i.id,
        StackEntry::Masked(_) => unreachable!(),
    };
    set_field(
        &mut rec.find_mut(exposure).unwrap().params,
        "tone",
        "exposure",
        0.6f32,
    );
    // Without cached results or uploads, any develop would have to upload source pixels.
    eng.clear_caches();
    eng.clear_uploads();
    let (out, _) = eng.render_pixels(&rec, req).unwrap();
    assert_eq!(out.size.long_edge(), 1600);
    let d = eng.debug_stats();
    assert_eq!((d.proxy_builds, d.upload_entries), (1, 0));

    // The stitched proxy shows what the direct develop does.
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, req).unwrap();
    let worst = max_diff(&out, &direct);
    assert!(worst < 1.5 / 255.0, "proxy differs from direct by {worst}");
}

/// A 30% crop previewed at 1600 px asks for a proxy over the byte cap: an interactive
/// frame builds it at the largest scale that fits, and the final frame, finer than that,
/// develops directly and leaves the proxy in place.
#[test]
fn proxy_over_the_byte_cap_is_built_as_large_as_fits() {
    const CAP: u64 = 128 << 20;
    let (eng, rec, scale) = android_50mp("proxy-50mp-30", 0.3);
    let interactive = RenderRequest::full(scale / 2.0).develop_at(scale);
    eng.render_pixels(&rec, interactive).unwrap();
    let built = eng.debug_stats();
    assert_eq!(built.proxy_builds, 1);
    assert!(
        built.proxy_bytes <= CAP && built.proxy_bytes > CAP / 100 * 99,
        "proxy of {} bytes",
        built.proxy_bytes
    );

    eng.clear_uploads();
    eng.render_pixels(&rec, RenderRequest::full(scale)).unwrap();
    let d = eng.debug_stats();
    assert_eq!(
        (d.proxy_builds, d.proxy_bytes),
        (1, built.proxy_bytes),
        "the final frame is finer than any proxy that fits"
    );
    assert!(d.upload_entries > 0, "the final frame develops the source");
}

/// A cached proxy serves an interactive frame down to half the frame's density (sampled
/// up), so the first frame after a crop shows at once; a coarser one, or any coarser one
/// for a final frame, is developed again. A finer proxy serves any frame, sampled down.
#[test]
fn proxy_reuse_across_densities() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-coarse");
    stack(&eng, &mut rec);

    eng.render_pixels(&rec, RenderRequest::full(0.25)).unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, 1);

    // A 0.4 interactive frame samples up the 0.25 proxy instead of developing again.
    let frame = RenderRequest::full(0.4);
    let (interactive, _) = eng.render_pixels(&rec, frame.develop_at(0.5)).unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        1,
        "the 0.25 proxy is sampled up"
    );
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, frame).unwrap();
    eng.set_proxy_enabled(true);
    assert_eq!(interactive.size, direct.size);

    // A final 0.4 frame is never sampled up: it builds the 0.5 step.
    let (fin, _) = eng.render_pixels(&rec, frame).unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        2,
        "a final frame is not upsampled"
    );
    let worst = max_diff(&fin, &direct);
    assert!(worst < 0.02, "final frame differs from direct by {worst}");

    // Coarser frames, final or not, sample the 0.5 proxy down.
    eng.render_pixels(&rec, RenderRequest::full(0.3)).unwrap();
    eng.render_pixels(&rec, RenderRequest::full(0.2).develop_at(0.3))
        .unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, 2, "the 0.5 proxy is reused");

    // Back at the 0.25 proxy's density only: a 0.6 interactive frame is more than twice
    // as fine as a fresh 0.25 proxy and develops again.
    eng.clear_caches();
    let mut other = mosaiced(&eng, "proxy-coarse-2");
    stack(&eng, &mut other);
    eng.render_pixels(&other, RenderRequest::full(0.25))
        .unwrap();
    let builds = eng.debug_stats().proxy_builds;
    eng.render_pixels(&other, RenderRequest::full(0.6).develop_at(0.7))
        .unwrap();
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "too coarse to sample up"
    );
}

/// The native readback matches the f32 path quantized to the target's depth, tiled or not,
/// for the depths wider than 8 bits.
#[test]
fn native_wide_readback_matches_f32_path() {
    let eng = engine();
    let mut rec = tiling_record(&eng, "readback-wide");
    let req = RenderRequest::full(0.5);
    let code = |v: f32, max: f32| (v.clamp(0.0, 1.0) * max).round() as u32;

    for max_tile in [4096, 96] {
        eng.set_max_tile(max_tile);

        rec.output.bit_depth = BitDepth::U16;
        let (want, _) = eng.render_pixels(&rec, req).unwrap();
        let (size, native, stats) = eng.render_pixels_native(&rec, req).unwrap();
        assert_eq!(size, want.size);
        assert_eq!(max_tile == 96, stats.tiles > 1, "{stats:?}");
        assert_eq!(native.bytes_per_pixel(), 8);
        let RenderedPixels::Rgba16(bytes) = native else {
            panic!("expected Rgba16 for a U16 target");
        };
        let got: Vec<u32> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|b| u16::from_ne_bytes(*b) as u32)
            .collect();
        let expected: Vec<u32> = want
            .data
            .iter()
            .flatten()
            .map(|&v| code(v, 65535.0))
            .collect();
        assert!(
            got == expected,
            "U16 readback differs at max_tile {max_tile}"
        );

        rec.output.bit_depth = BitDepth::U10;
        let (want, _) = eng.render_pixels(&rec, req).unwrap();
        let (_, native, _) = eng.render_pixels_native(&rec, req).unwrap();
        let RenderedPixels::Rgb10a2(bytes) = native else {
            panic!("expected Rgb10a2 for a U10 target");
        };
        assert_eq!(bytes.len(), want.data.len() * 4);
        for (b, p) in bytes.as_chunks::<4>().0.iter().zip(&want.data) {
            let v = u32::from_le_bytes(*b);
            let got = [v & 1023, (v >> 10) & 1023, (v >> 20) & 1023, v >> 30];
            let expected = [
                code(p[0], 1023.0),
                code(p[1], 1023.0),
                code(p[2], 1023.0),
                code(p[3], 3.0),
            ];
            assert_eq!(got, expected, "U10 at max_tile {max_tile}");
        }

        rec.output.bit_depth = BitDepth::F16;
        let (want, _) = eng.render_pixels(&rec, req).unwrap();
        let (_, native, _) = eng.render_pixels_native(&rec, req).unwrap();
        let RenderedPixels::Rgba16Float(bytes) = native else {
            panic!("expected Rgba16Float for an F16 target");
        };
        assert_eq!(bytes.len(), want.data.len() * 8);
        for (b, v) in bytes
            .as_chunks::<2>()
            .0
            .iter()
            .zip(want.data.iter().flatten())
        {
            let got = half::f16::from_ne_bytes(*b).to_f32();
            // One f16 step: the driver may round the f32 → f16 store either way.
            assert!(
                (got - v).abs() <= v.abs() / 1024.0 + 1e-7,
                "F16 {got} vs {v} at max_tile {max_tile}"
            );
        }
    }
}

/// The proxy base is the whole source frame, so geometry tools (crop/rotate) map it the
/// same way they map the direct develop; the two stay within f16 rounding.
#[test]
fn proxy_matches_direct_with_geometry() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-geom");
    push(&eng, &mut rec, "builtin.basic", |p| {
        set_field(p, "tone", "exposure", 0.2f32)
    });
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 9.0f32);
        set_field(p, "crop", "aspect", 1usize);
        set_field(
            p,
            "crop",
            "rect",
            Rect::new(Pt::new(0.05, 0.04), Pt::new(0.9, 0.7)),
        );
    });
    let req = RenderRequest::full(0.5);

    let (with_proxy, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(false);
    let (direct, _) = eng.render_pixels(&rec, req).unwrap();
    eng.set_proxy_enabled(true);

    assert_eq!(with_proxy.size, direct.size);
    assert!(max_diff(&with_proxy, &direct) < 6.0 / 255.0);
}

/// `RenderRequest::binned` develops from an internal CFA-aware binned source variant for
/// large sensors, keeping output dimensions and `Unit::SourcePixels` detail sizes/halos
/// aligned with the full-resolution path, and keeping its proxy cache separate from the
/// full-quality proxy.
#[test]
fn binned_quick_develop_matches_full_and_scales_source_pixel_units() {
    const W: u32 = 4096;
    const H: u32 = 3072;
    let eng = engine();
    eng.set_max_tile(2048);
    let data = (0..H)
        .flat_map(|y| (0..W).map(move |x| (x, y)))
        .map(|(x, y)| {
            let fx = x as f32 / W as f32;
            let fy = y as f32 / H as f32;
            (0.2 + 0.6 * fx) * (0.85 + 0.15 * (fy * 12.0).sin())
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("binned-4k".into()),
            prism_core::util::hash_bytes(b"binned-4k"),
            Size::new(W, H),
            Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.0; 3],
                cam_to_xyz: Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    push(&eng, &mut rec, "builtin.basic", |p| {
        set_field(p, "tone", "exposure", 0.35f32)
    });
    push(&eng, &mut rec, "builtin.sharpen", |p| {
        p.set("amount", 80.0f32);
        p.set("radius", 2.0f32);
    });
    push(&eng, &mut rec, "builtin.basic", |p| {
        set_field(p, "presence", "clarity", 35.0f32)
    });

    let scale = 1600.0 / W as f32;
    let req_binned = RenderRequest::full(scale).develop_at(scale).binned();
    let req_full = RenderRequest::full(scale).develop_at(scale);

    // Stage 2: binned quick develop builds one binned proxy and reuses it on edits.
    let (binned_px, _) = eng.render_pixels(&rec, req_binned).unwrap();
    assert_eq!(binned_px.size, Size::new(1600, 1200));
    let after_binned = eng.debug_stats().proxy_builds;
    assert_eq!(after_binned, 1);

    // Re-render binned with a new exposure -> reuses cached binned proxy (no rebuild).
    let exp_id = match &rec.stack[0] {
        StackEntry::Tool(i) => i.id,
        StackEntry::Masked(_) => unreachable!(),
    };
    set_field(
        &mut rec.find_mut(exp_id).unwrap().params,
        "tone",
        "exposure",
        0.6f32,
    );
    let (binned_edited, _) = eng.render_pixels(&rec, req_binned).unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, after_binned);

    // Stage 3: full-quality develop matches output size and visual result closely,
    // building the full proxy cleanly without colliding with binned cache entries.
    let (full_edited, _) = eng.render_pixels(&rec, req_full).unwrap();
    assert_eq!(binned_edited.size, full_edited.size);
    assert_eq!(eng.debug_stats().proxy_builds, after_binned + 1);
    let worst = max_diff(&binned_edited, &full_edited);
    assert!(
        worst < 0.08,
        "binned quick develop with SourcePixels sharpen/clarity differs from full by {worst}"
    );
}

/// The proxy key ignores instance ids: a raw block rebuilt with the same demosaic (the
/// press-and-hold original, a demosaic picked again) reuses the proxy instead of
/// developing the RAW again and evicting the edit's proxy.
#[test]
fn rebuilt_raw_block_with_the_same_values_reuses_the_proxy() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-raw-ids");
    let demosaic = rec.raw.as_ref().unwrap().demosaic.tool.clone();
    let req = RenderRequest::full(0.5);
    eng.render_pixels(&rec, req).unwrap();
    let builds = eng.debug_stats().proxy_builds;

    let before = rec.raw.as_ref().unwrap().demosaic.id;
    eng.set_demosaic(&mut rec, &demosaic).unwrap();
    assert_ne!(
        rec.raw.as_ref().unwrap().demosaic.id,
        before,
        "a fresh instance"
    );
    eng.render_pixels(&rec, req).unwrap();
    assert_eq!(eng.debug_stats().proxy_builds, builds, "no second develop");
}

/// Times "commit a crop" on a 50 MP raw the way the app previews it: the uncropped Crop &
/// Rotate view at 1600 px, then the cropped frame at 1600 px (and the 800 px progressive
/// pass before it). Run with `--ignored --nocapture`; prints timings and proxy builds.
#[test]
#[ignore]
fn crop_commit_timing_50mp() {
    for keep in [0.9f32, 0.7, 0.5, 0.3] {
        let (eng, mut rec, _) = android_50mp(&format!("proxy-commit-{keep}"), 1.0);
        let fit = |eng: &Engine, rec: &EditRecord, long: f32| {
            let frame = eng.render_size(rec, RenderRequest::full(1.0)).unwrap();
            let f = (1600.0 / frame.long_edge() as f32).min(1.0);
            (
                RenderRequest::full((long / frame.long_edge() as f32).min(1.0)).develop_at(f),
                f,
            )
        };
        // Crop view: the uncropped photo, rendered twice (open + a crop-box drag).
        let (req, _) = fit(&eng, &rec, 1600.0);
        let t = std::time::Instant::now();
        eng.render_pixels_native(&rec, req).unwrap();
        let open_ms = t.elapsed().as_secs_f64() * 1e3;
        eng.render_pixels_native(&rec, req).unwrap();
        let before = eng.debug_stats().proxy_builds;
        let geom = match &rec.stack[1] {
            StackEntry::Tool(i) => i.id,
            StackEntry::Masked(_) => unreachable!(),
        };
        let (w, h) = (8192.0f32, 6144.0f32);
        let side = [1.0, h / w];
        let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
        let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
        set_field(
            &mut rec.find_mut(geom).unwrap().params,
            "crop",
            "rect",
            Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
        );
        let (progressive, _) = fit(&eng, &rec, 800.0);
        let t = std::time::Instant::now();
        eng.render_pixels_native(&rec, progressive).unwrap();
        let progressive_ms = t.elapsed().as_secs_f64() * 1e3;
        let mid = eng.debug_stats().proxy_builds;
        let (fin, f) = fit(&eng, &rec, 1600.0);
        let t = std::time::Instant::now();
        eng.render_pixels_native(&rec, fin).unwrap();
        let final_ms = t.elapsed().as_secs_f64() * 1e3;
        let d = eng.debug_stats();
        println!(
            "crop keep {keep}: uncropped view {open_ms:.0} ms; fit scale {f:.4}; 800 px pass {progressive_ms:.0} ms ({} proxy builds), \
             1600 px final {final_ms:.0} ms ({} proxy builds), proxy {} MB",
            mid - before,
            d.proxy_builds - mid,
            d.proxy_bytes >> 20
        );
    }
}
