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

/// The proxy is not bounded by `max_tile` (its bytes are, by the cache budget): one wider
/// than a tile is developed in tiles, and equals the proxy developed in one piece.
#[test]
fn proxy_over_max_tile_is_developed_in_tiles() {
    let req = RenderRequest::full(0.5);
    let eng = engine();
    let rec = tiling_record(&eng, "proxy-tiled");
    let (whole, s1) = eng.render_pixels(&rec, req).unwrap();
    assert_eq!(s1.tiles, 1);

    let eng = engine();
    // The 160 × 120 proxy is wider than a tile and just fits the cache budget.
    eng.set_max_tile(64);
    eng.set_cache_budget(160 * 120 * 8);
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

/// The app's cache budget, which also caps the proxy's bytes.
const ANDROID_CACHE: u64 = 64 << 20;

/// A 60% crop previewed at 1600 px (density 0.326) needs a proxy on the next density
/// step, 2^-1.5 (0.354): about 2900 × 2172, wider than the app's tile bound and within its
/// 64 MB cache budget. It is built once and later renders develop nothing.
#[test]
fn cropped_50mp_preview_reuses_one_proxy() {
    let (eng, mut rec, scale) = android_50mp("proxy-50mp-60", 0.6);
    let req = RenderRequest::full(scale);
    eng.render_pixels(&rec, req).unwrap();
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1);
    assert!(
        d.proxy_bytes > 2896 * 2172 * 8 && d.proxy_bytes <= ANDROID_CACHE,
        "{} bytes",
        d.proxy_bytes
    );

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

/// A 30% crop previewed at 1600 px asks for a proxy over the byte cap (the cache budget):
/// an interactive
/// frame builds it at the largest scale that fits, and the final frame, finer than that,
/// develops directly and leaves the proxy in place.
#[test]
fn proxy_over_the_byte_cap_is_built_as_large_as_fits() {
    const CAP: u64 = ANDROID_CACHE;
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
    // Sampled up from 0.25 it is softer than the direct 0.4 develop, but shows the same
    // picture: close on average, and nowhere far off.
    let mean = mean_diff(&interactive, &direct);
    let worst = max_diff(&interactive, &direct);
    println!("upsampled interactive frame vs direct: mean {mean}, max {worst}");
    assert!(
        mean < 0.02 && worst < 0.08,
        "upsampled interactive frame vs direct: mean {mean}, max {worst}"
    );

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

/// Mean absolute difference over RGB.
fn mean_diff(a: &prism_core::engine::Pixels, b: &prism_core::engine::Pixels) -> f32 {
    assert_eq!(a.size, b.size);
    let sum: f64 = a
        .data
        .iter()
        .zip(&b.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs() as f64))
        .sum();
    (sum / (a.data.len() * 3) as f64) as f32
}

/// An RGB source of vertical stripes: `0.4 + 0.2 cos(2π f x)` (`f` in cycles per source
/// px), for measuring how much of a fine pattern a render keeps.
fn grating(eng: &Engine, name: &str, f: f32) -> EditRecord {
    const GW: u32 = 1536;
    const GH: u32 = 48;
    let data = (0..GH)
        .flat_map(|_| (0..GW))
        .map(|x| {
            let v = 0.4 + 0.2 * (std::f32::consts::TAU * f * (x as f32 + 0.5)).cos();
            [v, v, v, 1.0]
        })
        .collect();
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId(name.into()),
            prism_core::util::hash_bytes(name.as_bytes()),
            Size::new(GW, GH),
            Primaries::REC709,
            SourcePixels::Rgb(data),
        ))
        .unwrap();
    rec.output.bit_depth = BitDepth::F16;
    rec
}

/// The amplitude of the `f`-cycles-per-px component of the middle row's green channel
/// (least squares over the row, away from its ends).
fn amplitude(img: &prism_core::engine::Pixels, f: f32) -> f32 {
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let row = &img.data[(h / 2) * w..(h / 2 + 1) * w];
    let xs = 8..w - 8;
    let n = xs.len() as f32;
    let mean = xs.clone().map(|x| row[x][1]).sum::<f32>() / n;
    let (mut c, mut s) = (0.0f32, 0.0f32);
    for x in xs {
        let t = std::f32::consts::TAU * f * (x as f32 + 0.5);
        c += (row[x][1] - mean) * t.cos();
        s += (row[x][1] - mean) * t.sin();
    }
    2.0 * c.hypot(s) / n
}

/// A final frame sampled down from a proxy only slightly finer than it (stride ≈ 1.03) is
/// as sharp as two area averages in a row can be, and a coarser one (stride 1.4, or 3 for an
/// interactive frame) neither blurs a fine pattern nor aliases one past its Nyquist limit.
/// Measured on stripes at 0.3 and 0.45 cycles per output px (0.8 for the aliasing case)
/// against the direct develop's single area average of the source.
///
/// The proxy is itself an area average (1/stride output px wide), so even an ideal second
/// step keeps only `sinc(f / stride)` of the direct amplitude; the bound allows 20 % below
/// that. The previous 4-tap filter lost another `cos(π f / 2)` near stride 1 (about 30 % at
/// 0.45 c/px) and failed it.
#[test]
fn proxy_sampling_keeps_fine_detail_without_aliasing() {
    let sinc = |x: f32| {
        let x = std::f32::consts::PI * x;
        x.sin() / x
    };
    for (stride, f_out, interactive) in [
        (1.03f32, 0.3f32, false),
        (1.03, 0.45, false),
        (1.4, 0.3, false),
        (1.4, 0.45, false),
        (3.0, 0.3, true),
        (3.0, 0.8, true),
    ] {
        let eng = engine();
        let scale = 0.5 / stride;
        let rec = grating(&eng, &format!("grating-{stride}-{f_out}"), f_out * scale);
        eng.render_pixels(&rec, RenderRequest::full(0.5)).unwrap();
        let built = eng.debug_stats();
        let req = if interactive {
            RenderRequest::full(scale).develop_at(0.5)
        } else {
            RenderRequest::full(scale)
        };
        let (got, _) = eng.render_pixels(&rec, req).unwrap();
        let d = eng.debug_stats();
        assert_eq!(
            (d.proxy_builds, d.proxy_bytes),
            (built.proxy_builds, built.proxy_bytes),
            "stride {stride}: sampled from the 0.5 proxy"
        );
        eng.set_proxy_enabled(false);
        let (want, _) = eng.render_pixels(&rec, RenderRequest::full(scale)).unwrap();
        assert_eq!(got.size, want.size);
        let (a_got, a_want) = (amplitude(&got, f_out), amplitude(&want, f_out));
        println!(
            "stride {stride}, {f_out} c/px: amplitude {a_got:.4} vs direct {a_want:.4} ({:.3}; ideal {:.3}), max diff {:.4}",
            a_got / a_want,
            sinc(f_out / stride),
            max_diff(&got, &want)
        );
        if f_out < 0.5 {
            let floor = 0.8 * sinc(f_out / stride) * a_want;
            assert!(
                a_got >= floor && a_got <= 1.05 * a_want,
                "stride {stride}, {f_out} c/px: proxy keeps {a_got} vs direct {a_want} (floor {floor})"
            );
        } else {
            // Past Nyquist the area average leaves little; the proxy must not alias more.
            assert!(
                a_got <= a_want + 0.01,
                "stride {stride}: proxy aliases {a_got} vs direct {a_want}"
            );
        }
    }
}

/// A cached proxy more than one density step finer than a render needs is replaced by that
/// step, sampled down from it on the GPU: memory drops, nothing is developed, and the
/// frame matches one from a 0.25 proxy developed from the source (two aligned 2× area
/// averages are one 4× average).
#[test]
fn a_much_denser_proxy_is_sampled_down_and_replaced() {
    let eng = engine();
    let mut rec = mosaiced(&eng, "proxy-ratchet");
    stack(&eng, &mut rec);
    eng.render_pixels(&rec, RenderRequest::full(0.5)).unwrap();
    let big = eng.debug_stats();
    assert_eq!(big.proxy_builds, 1);

    // One step (0.354) is kept and sampled down.
    eng.render_pixels(&rec, RenderRequest::full(0.3)).unwrap();
    assert_eq!(
        eng.debug_stats().proxy_bytes,
        big.proxy_bytes,
        "one step: kept"
    );

    // Two steps (0.25): replaced by a 0.25 proxy derived from it.
    let (got, _) = eng.render_pixels(&rec, RenderRequest::full(0.2)).unwrap();
    let d = eng.debug_stats();
    assert_eq!(d.proxy_builds, 1, "derived, not developed");
    assert!(
        d.proxy_bytes * 3 < big.proxy_bytes,
        "the big proxy was dropped: {} -> {}",
        big.proxy_bytes,
        d.proxy_bytes
    );
    let fresh = engine();
    let mut other = mosaiced(&fresh, "proxy-ratchet");
    stack(&fresh, &mut other);
    let (want, _) = fresh
        .render_pixels(&other, RenderRequest::full(0.2))
        .unwrap();
    assert_eq!(
        fresh.debug_stats().proxy_bytes,
        d.proxy_bytes,
        "same 0.25 proxy"
    );
    let worst = max_diff(&got, &want);
    assert!(
        worst < 1.5 / 255.0,
        "derived vs developed 0.25 proxy: {worst}"
    );

    // The derived proxy now serves the 0.2 frame by itself.
    eng.render_pixels(&rec, RenderRequest::full(0.2)).unwrap();
    assert_eq!(eng.debug_stats().proxy_bytes, d.proxy_bytes);
    assert_eq!(eng.debug_stats().proxy_builds, 1);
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

/// Peak preview-proxy bytes on a 50 MP raw under the app's 64 MB cache budget: opening at
/// fit, zooming to 100 % (pyramid levels 0.39 and 0.78; 1:1 itself uses no proxy) and back,
/// and a 40 % crop
/// committed and then left (back to the uncropped Crop & Rotate view). Run with
/// `--ignored --nocapture`; prints the peak and final bytes of each.
#[test]
#[ignore]
fn proxy_peak_bytes_50mp() {
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let (eng, mut rec, fit) = android_50mp("proxy-peak", 1.0);
    let mut peak = 0u64;
    let run = |eng: &Engine, rec: &EditRecord, req: RenderRequest, peak: &mut u64| {
        eng.render_pixels_native(rec, req).unwrap();
        *peak = (*peak).max(eng.debug_stats().proxy_bytes);
    };
    run(&eng, &rec, RenderRequest::full(fit), &mut peak);
    println!(
        "open at fit ({fit:.3}): peak {:.1} MB, {} builds",
        mb(peak),
        eng.debug_stats().proxy_builds
    );
    // Full-scale (1:1) renders never use the proxy; the levels below it do.
    for s in [2.0 * fit, 4.0 * fit] {
        run(&eng, &rec, RenderRequest::full(s), &mut peak);
    }
    run(&eng, &rec, RenderRequest::full(fit), &mut peak);
    println!(
        "zoom to 100% and back: peak {:.1} MB, now {:.1} MB, {} builds",
        mb(peak),
        mb(eng.debug_stats().proxy_bytes),
        eng.debug_stats().proxy_builds
    );

    peak = 0;
    let geom = match &rec.stack[1] {
        StackEntry::Tool(i) => i.id,
        StackEntry::Masked(_) => unreachable!(),
    };
    let (w, h) = (8192.0f32, 6144.0f32);
    let keep = 0.4;
    let side = [1.0, h / w];
    let [x0, y0] = side.map(|v| v * (1.0 - keep) / 2.0);
    let [x1, y1] = side.map(|v| v * (1.0 + keep) / 2.0);
    let full_rect = rec
        .find(geom)
        .unwrap()
        .params
        .get_at_as::<Rect>("crop.rect")
        .unwrap();
    set_field(
        &mut rec.find_mut(geom).unwrap().params,
        "crop",
        "rect",
        Rect::new(Pt::new(x0, y0), Pt::new(x1, y1)),
    );
    let cropped = 1600.0
        / eng
            .render_size(&rec, RenderRequest::full(1.0))
            .unwrap()
            .long_edge() as f32;
    run(
        &eng,
        &rec,
        RenderRequest::full(cropped / 2.0).develop_at(cropped),
        &mut peak,
    );
    run(&eng, &rec, RenderRequest::full(cropped), &mut peak);
    set_field(
        &mut rec.find_mut(geom).unwrap().params,
        "crop",
        "rect",
        full_rect,
    );
    run(&eng, &rec, RenderRequest::full(fit), &mut peak);
    println!(
        "40% crop ({cropped:.3}) then leave: peak {:.1} MB, now {:.1} MB, {} builds",
        mb(peak),
        mb(eng.debug_stats().proxy_bytes),
        eng.debug_stats().proxy_builds
    );
}
