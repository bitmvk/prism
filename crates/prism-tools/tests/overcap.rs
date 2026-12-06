//! Over-cap raw proxies. An over-cap raw opens as a CFA-binned proxy (a valid, smaller
//! mosaic, so the normal raw block still applies), and its full-resolution original is kept
//! for export. These tests open synthetic DNGs under a 1 MP cap and check that:
//!
//! 1. the proxy's export (tiled, from `u16` samples) is byte-identical to an uncapped render;
//! 2. a binned proxy develops to roughly the full-res source downscaled;
//! 3. source-pixel detail sizes (and their halos) scale by the proxy bin factor;
//! 4. binning keeps each color plane, and the limit applies to the cropped frame.

mod common;
use common::*;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::engine::ExportFormat;
use prism_core::io::{CatalogStore, MemorySource};
use prism_core::{BitDepth, ColorSpace, Engine, OutputTarget, RenderRequest, Size};
use std::sync::Arc;

/// Size of the sensors opened as proxies: just over the 1 MP cap, so they bin 2×.
const W: u32 = 1200;
const H: u32 = 1000;

/// What a synthetic DNG's samples are.
#[derive(Clone, Copy, Debug)]
enum Layout {
    /// A square CFA `(pattern, period)`, colors 0 = R, 1 = G, 2 = B.
    Cfa(&'static [u8], u32),
    /// Demosaiced RGB, three samples per pixel.
    Linear,
    Mono,
}

impl Layout {
    fn samples_per_pixel(self) -> u32 {
        match self {
            Layout::Linear => 3,
            Layout::Cfa(..) | Layout::Mono => 1,
        }
    }
}

const RGGB: Layout = Layout::Cfa(&[0, 1, 1, 2], 2);
#[rustfmt::skip]
const XTRANS: Layout = Layout::Cfa(&[
    1, 1, 0, 1, 1, 2,
    1, 1, 2, 1, 1, 0,
    2, 0, 1, 0, 2, 1,
    1, 1, 2, 1, 1, 0,
    1, 1, 0, 1, 1, 2,
    0, 2, 1, 2, 0, 1,
], 6);

/// Linear-light factor per color, so that the synthetic sensors see color: binning or
/// developing that mixes color planes up changes the picture.
const TINT: [f32; 3] = [0.9, 0.6, 0.3];
const NEUTRAL: [f32; 3] = [1.0; 3];

/// `w × h` pixels of `layout` showing the luminance `f` (0..1) tinted by `tint`.
fn samples(
    layout: Layout,
    w: u32,
    h: u32,
    tint: [f32; 3],
    f: impl Fn(u32, u32) -> f32,
) -> Vec<u16> {
    // Sample values sit on a black level of 64 (see `dng`).
    let level = |v: f32| 64 + (v * (65535.0 - 64.0)).round() as u16;
    let mut out = Vec::new();
    for y in 0..h {
        for x in 0..w {
            match layout {
                Layout::Cfa(pattern, n) => {
                    let c = pattern[((y % n) * n + x % n) as usize];
                    out.push(level(f(x, y) * tint[c as usize]));
                }
                Layout::Linear => out.extend(tint.map(|t| level(f(x, y) * t))),
                Layout::Mono => out.push(level(f(x, y))),
            }
        }
    }
    out
}

/// A smooth luminance ramp over a `w × h` sensor.
fn smooth(w: u32) -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let fx = x as f32 / w as f32;
        0.2 + 0.6 * fx * (0.7 + 0.3 * (y as f32 * 0.35).sin())
    }
}

/// A ramp with fine luminance detail over a `w × h` sensor.
fn detailed(w: u32, h: u32) -> impl Fn(u32, u32) -> f32 {
    move |x, y| {
        let (fx, fy) = (x as f32 / w as f32, y as f32 / h as f32);
        let detail = 0.75 + 0.25 * (x as f32 * 0.7).sin() * (y as f32 * 0.5).cos();
        (0.15 + 0.7 * fx * (0.6 + 0.4 * fy)) * detail
    }
}

/// A minimal little-endian DNG: the whole sensor as one uncompressed 16-bit strip in IFD0
/// (black 64, white 65535), with a TIFF orientation and a recommended crop. Values too
/// long for their tag follow the IFD; the pixels follow those.
fn dng(
    layout: Layout,
    w: u32,
    h: u32,
    orientation: u16,
    crop: (u32, u32, u32, u32),
    pixels: &[u16],
) -> Vec<u8> {
    let short = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|v| v.to_le_bytes()).collect() };
    let long = |v: u32| v.to_le_bytes().to_vec();
    let spp = layout.samples_per_pixel();
    let (cx, cy, cw, ch) = crop;
    let photometric = match layout {
        Layout::Cfa(..) => 32803,
        Layout::Linear => 34892,
        Layout::Mono => 1,
    };
    // rawler wants a CFA pattern on every non-linear DNG, and ignores it for monochrome.
    let cfa: Option<(&[u8], u16)> = match layout {
        Layout::Cfa(pattern, n) => Some((pattern, n as u16)),
        Layout::Mono => Some((&[0, 1, 1, 2], 2)),
        Layout::Linear => None,
    };
    let each = |v: u16| short(&vec![v; spp as usize]);
    let mut tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (256, 4, 1, long(w)),                          // ImageWidth
        (257, 4, 1, long(h)),                          // ImageLength
        (258, 3, spp, each(16)),                       // BitsPerSample
        (259, 3, 1, short(&[1])),                      // Compression: none
        (262, 3, 1, short(&[photometric])),            // PhotometricInterpretation
        (273, 4, 1, long(0)),                          // StripOffsets, patched below
        (274, 3, 1, short(&[orientation])),            // Orientation
        (277, 3, 1, short(&[spp as u16])),             // SamplesPerPixel
        (278, 4, 1, long(h)),                          // RowsPerStrip
        (279, 4, 1, long(w * h * spp * 2)),            // StripByteCounts
        (284, 3, 1, short(&[1])),                      // PlanarConfiguration: chunky
        (50706, 1, 4, vec![1, 4, 0, 0]),               // DNGVersion 1.4.0.0
        (50714, 3, spp, each(64)),                     // BlackLevel
        (50717, 4, 1, long(65535)),                    // WhiteLevel
        (50719, 3, 2, short(&[cx as u16, cy as u16])), // DefaultCropOrigin
        (50720, 3, 2, short(&[cw as u16, ch as u16])), // DefaultCropSize
    ];
    if let Some((pattern, n)) = cfa {
        tags.push((33421, 3, 2, short(&[n, n]))); // CFARepeatPatternDim
        tags.push((33422, 1, pattern.len() as u32, pattern.to_vec())); // CFAPattern
    }
    tags.sort_by_key(|t| t.0);
    let extra_at = 8 + 2 + tags.len() * 12 + 4;
    let extra_len: usize = tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
    let data_at = extra_at + extra_len;
    tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(data_at as u32);
    let mut out = Vec::with_capacity(data_at + pixels.len() * 2);
    let mut extra = Vec::with_capacity(extra_len);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
    for (tag, ty, count, mut value) in tags {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        if value.len() > 4 {
            out.extend_from_slice(&((extra_at + extra.len()) as u32).to_le_bytes());
            extra.append(&mut value);
        } else {
            value.resize(4, 0);
            out.extend_from_slice(&value);
        }
    }
    out.extend_from_slice(&0u32.to_le_bytes()); // no next IFD
    out.append(&mut extra);
    assert_eq!(out.len(), data_at);
    for p in pixels {
        out.extend_from_slice(&p.to_le_bytes());
    }
    out
}

fn store(tag: &str) -> CatalogStore {
    CatalogStore {
        dir: std::env::temp_dir().join(format!("prism-overcap-{tag}-{}", std::process::id())),
    }
}

/// `(width, height)` from a PNG's IHDR chunk.
fn png_size(png: &[u8]) -> (u32, u32) {
    assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "not a PNG");
    let u32_at = |at: usize| u32::from_be_bytes(png[at..at + 4].try_into().unwrap());
    (u32_at(16), u32_at(20))
}

/// Opens `bytes` with the engine's cap at `max_megapixels`.
fn open_dng(tag: &str, max_megapixels: u32, bytes: Arc<Vec<u8>>) -> (Engine, EditRecord) {
    let eng = engine();
    eng.set_max_megapixels(max_megapixels);
    let src = MemorySource {
        id: SourceId(tag.into()),
        bytes,
    };
    let (_, rec) = eng.open(&src, &store(tag)).unwrap();
    (eng, rec)
}

/// Opens the whole `W × H` Bayer sensor with the engine's cap at `max_megapixels`: 1 gives
/// the 2× binned proxy, 64 the full-resolution mosaic.
fn open_capped(tag: &str, max_megapixels: u32, sensor: &[u16]) -> (Engine, EditRecord) {
    let bytes = Arc::new(dng(RGGB, W, H, 1, (0, 0, W, H), sensor));
    let (eng, rec) = open_dng(tag, max_megapixels, bytes);
    let bin = if max_megapixels == 1 { 2 } else { 1 };
    assert_eq!(eng.source_size(&rec).unwrap(), Size::new(W / bin, H / bin));
    assert_eq!(eng.source_original_size(&rec).unwrap(), Size::new(W, H));
    (eng, rec)
}

/// A proxy photosite averages photosites of its own color, for Bayer and X-Trans alike: a
/// sensor seeing one flat color develops to that color from the proxy, as from the full
/// frame.
#[test]
fn binned_proxy_keeps_the_sensor_color() {
    const COLOR: [f32; 3] = [0.8, 0.4, 0.1];
    let encode = |v: f32| 1.055 * v.powf(1.0 / 2.4) - 0.055;
    for (name, layout, proxy_size) in [
        ("bayer", RGGB, Size::new(600, 500)),
        // X-Trans bins by its 6 px period; 1000 rows end mid-block.
        ("xtrans", XTRANS, Size::new(200, 167)),
    ] {
        let sensor = samples(layout, W, H, COLOR, |_, _| 1.0);
        let bytes = Arc::new(dng(layout, W, H, 1, (0, 0, W, H), &sensor));
        for (cap, size) in [(1, proxy_size), (64, Size::new(W, H))] {
            let tag = format!("oc-color-{name}-{cap}");
            let (eng, mut rec) = open_dng(&tag, cap, bytes.clone());
            assert_eq!(eng.source_size(&rec).unwrap(), size, "{tag}");
            rec.output = OutputTarget {
                space: ColorSpace::builtin("srgb").unwrap(),
                bit_depth: BitDepth::U8,
                dither: false,
                peak_nits: None,
            };
            let out = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap().0;
            // Away from the borders, where demosaic taps clamp.
            for y in 8..out.size.h - 8 {
                for x in 8..out.size.w - 8 {
                    let got = px(&out, x, y);
                    for c in 0..3 {
                        assert!(
                            (got[c] - encode(COLOR[c])).abs() < 0.01,
                            "{tag} at {x},{y}: {got:?}, want {:?}",
                            COLOR.map(encode)
                        );
                    }
                }
            }
        }
    }
}

/// The limit applies to the decoded frame: a sensor over the cap whose recommended crop
/// fits opens at full resolution.
#[test]
fn the_cropped_frame_decides_whether_a_raw_is_over_the_cap() {
    let sensor = samples(RGGB, W, H, TINT, smooth(W));
    // 1.2 MP of sensor, 0.999 MP after the crop.
    let bytes = Arc::new(dng(RGGB, W, H, 1, (2, 0, 1000, 999), &sensor));
    let (eng, rec) = open_dng("oc-crop-fits", 1, bytes);
    assert_eq!(eng.source_size(&rec).unwrap(), Size::new(1000, 999));
    assert_eq!(
        eng.source_original_size(&rec).unwrap(),
        Size::new(1000, 999)
    );
}

/// A binned proxy develops to approximately the full-res source downscaled: same frame
/// size, same colors, same raw block, within a small tolerance (binning is a box average,
/// the resample is not, so they differ slightly around fine detail).
#[test]
fn proxy_mosaic_matches_full_res_downscaled() {
    let sensor = samples(RGGB, W, H, TINT, smooth(W));
    let (full_eng, full) = open_capped("oc-full", 64, &sensor);
    let (proxy_eng, proxy) = open_capped("oc-proxy", 1, &sensor);

    // Full rendered at half scale == proxy rendered at full scale (both W/2 × H/2).
    let a = full_eng
        .render_pixels(&full, RenderRequest::full(0.5))
        .unwrap()
        .0;
    let b = proxy_eng
        .render_pixels(&proxy, RenderRequest::full(1.0))
        .unwrap()
        .0;
    assert_eq!(a.size, b.size);
    // Away from the borders, where demosaic taps clamp.
    let mut worst = 0.0f32;
    for y in 2..a.size.h - 2 {
        for x in 2..a.size.w - 2 {
            let (p, q) = (px(&a, x, y), px(&b, x, y));
            worst = (0..3).fold(worst, |w, c| w.max((p[c] - q[c]).abs()));
        }
    }
    assert!(
        worst < 0.06,
        "proxy differs from downscaled full by {worst}"
    );
}

/// An over-cap DNG opens as a proxy of the cropped, rotated frame, and its export is a
/// full-resolution develop of the same file: byte-identical to rendering the same file
/// when it is under the cap, even though the export is tiled and the editing source is not.
/// Holds for CFA, linear and monochrome sensors.
#[test]
fn over_cap_dng_exports_at_full_resolution_like_the_uncapped_render() {
    let (w, h) = (1204u32, 1004u32);
    let crop = (3u32, 1u32, 1200u32, 1000u32); // odd origin: shifts the CFA phase
    for (name, layout, proxy_size) in [
        ("bayer", RGGB, Size::new(500, 600)),
        ("xtrans", XTRANS, Size::new(167, 200)),
        ("linear", Layout::Linear, Size::new(500, 600)),
        ("mono", Layout::Mono, Size::new(500, 600)),
    ] {
        let sensor = samples(layout, w, h, TINT, detailed(w, h));
        let bytes = Arc::new(dng(layout, w, h, 6, crop, &sensor));
        let sharpen = |eng: &Engine, rec: &mut EditRecord| {
            push(eng, rec, "builtin.sharpen", |p| {
                p.set("amount", 120.0f32);
                p.set("radius", 3.0f32);
            });
        };

        // Capped: opens as a proxy instead of failing.
        let (proxy, mut rec) = open_dng(&format!("oc-dng-{name}"), 1, bytes.clone());
        let full_size = proxy.source_original_size(&rec).unwrap();
        assert_eq!(
            full_size,
            Size::new(1000, 1200),
            "{name}: crop, then rotate"
        );
        assert_eq!(
            proxy.source_size(&rec).unwrap(),
            proxy_size,
            "{name}: binned"
        );
        sharpen(&proxy, &mut rec);
        // Tile both the proxy render and the export so the full-resolution path is
        // exercised tile by tile and proven not to pick up cached proxy source uploads.
        proxy.set_max_tile(256);
        let _ = proxy.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
        let mut png = Vec::new();
        proxy
            .export_to(&rec, &mut png, ExportFormat::Png16)
            .unwrap();
        assert_eq!(
            png_size(&png),
            (1000, 1200),
            "{name}: full-resolution export"
        );

        // Reference: the same file under the cap is decoded straight to a full-res source.
        let (full, mut frec) = open_dng(&format!("oc-dng-{name}-full"), 64, bytes);
        let size = full.source_size(&frec).unwrap();
        assert_eq!(size, Size::new(1000, 1200), "{name}: no cap, same frame");
        assert_eq!(full.source_original_size(&frec).unwrap(), size);
        sharpen(&full, &mut frec);
        let mut reference = Vec::new();
        full.export_to(&frec, &mut reference, ExportFormat::Png16)
            .unwrap();
        assert!(
            png == reference,
            "{name}: the tiled full-resolution export of the proxy differs from the uncapped render"
        );
    }
}

/// A source-pixel halo (clarity's radius, in full-resolution pixels) is scaled by the proxy
/// bin factor, so tiling the proxy reads the right number of proxy pixels per tile and the
/// proxy's develop lines up with the full-resolution one at half scale.
#[test]
fn halos_scale_with_the_proxy_bin() {
    // Neutral: on tinted fine detail, demosaic false color would swamp the comparison.
    let sensor = samples(RGGB, W, H, NEUTRAL, detailed(W, H));
    let (full_eng, mut full) = open_capped("oc-halo-full", 64, &sensor);
    let (proxy_eng, mut proxy) = open_capped("oc-halo-proxy", 1, &sensor);
    for (eng, rec) in [(&full_eng, &mut full), (&proxy_eng, &mut proxy)] {
        push(eng, rec, "builtin.presence", |p| {
            set_field(p, "presence", "clarity", 60.0f32)
        });
    }
    // Float output: the tiling comparison below must not be quantized, or float noise on a
    // rounding boundary reads as a whole 8-bit step.
    proxy.output.bit_depth = BitDepth::F16;

    let whole = proxy_eng
        .render_pixels(&proxy, RenderRequest::full(1.0))
        .unwrap()
        .0;
    let reference = full_eng
        .render_pixels(&full, RenderRequest::full(0.5))
        .unwrap()
        .0;
    // Clarity is a local-contrast tool: it amplifies the (small) difference between a box
    // binned mosaic and a resampled full-res one, so this bound is looser than the sharpen
    // radius test below and only checks that the proxy is the same picture.
    let worst = max_diff(&reference, &whole);
    assert!(worst < 0.12, "proxy clarity differs from full by {worst}");

    // Tiling must be invisible: the halo is expressed in source pixels, so on the proxy it
    // shrinks by the bin factor. An under-scaled halo reads too few proxy pixels per tile
    // and leaves seams, which this equality catches (detail sizes themselves are covered by
    // `detail_sizes_scale_with_the_proxy_bin`).
    proxy_eng.set_max_tile(120);
    let (tiled, stats) = proxy_eng
        .render_pixels(&proxy, RenderRequest::full(1.0))
        .unwrap();
    assert!(stats.tiles > 1, "should tile: {stats:?}");
    let d = max_diff(&whole, &tiled);
    assert!(d < DRIVER_TOL, "tiled proxy differs from untiled by {d}");
}

/// A source-pixel detail size (a sharpen radius) is expressed in full-res pixels, so on a
/// `bin`-proxied source it scales down by the bin factor and matches the full-res path.
#[test]
fn detail_sizes_scale_with_the_proxy_bin() {
    let sensor = samples(RGGB, W, H, NEUTRAL, smooth(W));
    let (full_eng, mut full) = open_capped("oc-detail-full", 64, &sensor);
    let (proxy_eng, mut proxy) = open_capped("oc-detail-proxy", 1, &sensor);
    for (eng, rec) in [(&full_eng, &mut full), (&proxy_eng, &mut proxy)] {
        push(eng, rec, "builtin.sharpen", |p| {
            p.set("amount", 90.0f32);
            p.set("radius", 1.0f32);
        });
    }

    // Same stack, same source-pixel radius; the proxy runs the sharpen at half the render
    // scale of its (half-size) source, so the effect lines up with the full-res path.
    let a = full_eng
        .render_pixels(&full, RenderRequest::full(0.5))
        .unwrap()
        .0;
    let b = proxy_eng
        .render_pixels(&proxy, RenderRequest::full(1.0))
        .unwrap()
        .0;
    assert_eq!(a.size, b.size);
    let worst = max_diff(&a, &b);
    assert!(worst < 0.08, "proxy sharpen differs from full by {worst}");
}

/// Range masks analyze the stored source (the over-cap proxy) for preview and export alike,
/// so the full-resolution export (re-decoded from the original) selects the same regions as
/// the proxy preview. The export's selection is read back from its pixels: the mask stack
/// mixes linearly between the plain export and one darkened everywhere.
#[test]
fn range_mask_export_matches_the_proxy_preview() {
    use prism_core::Combine;
    use prism_core::edit::StackEntry;
    use prism_core::params::RangeVal;

    let sensor = samples(RGGB, W, H, NEUTRAL, smooth(W));
    let (eng, mut rec) = open_capped("oc-range", 1, &sensor);
    let src = inst(&eng, &mut rec, "builtin.mask.luminance", |p| {
        let range = RangeVal {
            lo: 0.0,
            hi: 0.75,
            feather: 0.01,
        };
        p.set("range", range)
    });
    let darken = inst(&eng, &mut rec, "builtin.tone", |p| {
        set_field(p, "tone", "exposure", -2.0f32)
    });
    let base = rec.clone();
    let mut everywhere = rec.clone();
    everywhere.stack.push(StackEntry::Tool(darken.clone()));
    let ms = masked(
        &mut rec,
        "range",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(darken)],
    );
    let ms_id = ms.id;
    rec.stack.push(StackEntry::Masked(ms));

    let (size, preview, _) = eng
        .render_mask(&rec, ms_id, RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(size, Size::new(W / 2, H / 2));

    let export = |rec: &EditRecord| {
        let mut png = Vec::new();
        eng.export_to(rec, &mut png, ExportFormat::Png16).unwrap();
        let img = image::load_from_memory(&png).unwrap().into_rgb16();
        assert_eq!(img.dimensions(), (W, H));
        img
    };
    let (out, plain, dark) = (export(&rec), export(&base), export(&everywhere));
    let lin = |img: &image::ImageBuffer<image::Rgb<u16>, Vec<u16>>, x, y| {
        srgb_decode(img.get_pixel(x, y)[1] as f32 / 65535.0)
    };

    // The export's selection, averaged over each 2×2 block of a preview pixel. Edges may
    // move by a pixel (the export's follow the full-resolution photo), so a region flip is
    // a disagreement where the whole 3×3 preview neighbourhood is on one side.
    let at = |x: i64, y: i64| {
        let (x, y) = (x.clamp(0, size.w as i64 - 1), y.clamp(0, size.h as i64 - 1));
        preview[(y as u32 * size.w + x as u32) as usize]
    };
    let (mut sum, mut n, mut flips, mut selected) = (0.0f64, 0usize, 0usize, 0usize);
    for y in 0..size.h {
        'px: for x in 0..size.w {
            let p = preview[(y * size.w + x) as usize];
            let (xi, yi) = (x as i64, y as i64);
            let interior = (-1..=1)
                .flat_map(|dy| (-1..=1).map(move |dx| (dx, dy)))
                .all(|(dx, dy)| (at(xi + dx, yi + dy) > 0.5) == (p > 0.5));
            if !interior {
                continue;
            }
            let mut m = 0.0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let (sx, sy) = (2 * x + dx, 2 * y + dy);
                let (o, r, d) = (lin(&out, sx, sy), lin(&plain, sx, sy), lin(&dark, sx, sy));
                if r - d < 0.01 {
                    continue 'px;
                }
                m += ((r - o) / (r - d)).clamp(0.0, 1.0) / 4.0;
            }
            sum += (p - m).abs() as f64;
            n += 1;
            flips += ((p > 0.5) != (m > 0.5)) as usize;
            selected += (p > 0.5) as usize;
        }
    }
    let mean = sum / n as f64;
    assert!(n > 100_000, "{n} interior pixels");
    assert!(
        selected > n / 10 && selected < n * 9 / 10,
        "{selected} of {n}"
    );
    assert_eq!(flips, 0, "region flips (mean abs difference {mean})");
    assert!(mean < 0.02, "mean abs difference {mean}");
}
