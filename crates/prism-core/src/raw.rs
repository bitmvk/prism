//! Camera raw decoding (via `rawler`) into the core's source representation.
//!
//! Color-filter-array sensors (Bayer, X-Trans) become a `Mosaic`: black-subtracted, normalized so white = 1.0, cropped
//! to the camera's recommended area and rotated by the file's orientation. Demosaic,
//! white balance and the camera matrix then run in the core's raw block on the GPU;
//! the demosaic algorithm is a user-selectable tool.
//! Linear (already demosaiced) DNGs and monochrome sensors become RGB sources.
//!
//! Images larger than the engine's megapixel limit are still opened, but as a *proxy*. The
//! limit applies to the decoded frame (after the recommended crop). An over-cap sensor is
//! binned straight from its samples — a CFA sensor per color into a valid (smaller) mosaic,
//! linear and monochrome sensors by box average — and never developed to a full-resolution
//! `f32` image. The original file is kept with the source (`OriginalRaw`), so export can
//! re-decode it (`FullRes`) and develop it tile by tile.
//!
//! ## Binning rule
//!
//! The bin factor is always a multiple of the CFA period (`lcm(pattern w, h)`), so every
//! output photosite averages only photosites of its own color and the proxy is a true mosaic
//! of the same pattern; the normal raw block (white balance, demosaic tool) then applies
//! unchanged.
//!
//! * Bayer (2×2) at 200 MP with a 64 MP cap → bin 2 (50 MP), the smallest factor that fits.
//! * X-Trans (6×6) is *not* binnable by an arbitrary factor: binning by 2 leaves a 3×3 pattern
//!   whose 2×2 blocks need not contain the block's own color (some blocks would come out
//!   black), and binning by 3 samples the all-green diagonal of the 6×6 cell (an all-G
//!   "mosaic" with no red or blue). So its smallest valid bin is the full period, 6: the
//!   proxy is a genuine 6×6 X-Trans mosaic sampled 36:1 (5.6 MP at 200 MP, coarser than the
//!   2× needed for the cap) which the any-pattern bilinear demosaic on the raw block handles.
//!   Keeping a real mosaic matters more than proxy resolution: only the proxy is reduced, the
//!   export is still developed from the full-resolution original.

use crate::color::{Cct, Chromaticity, Primaries};
use crate::dng::{Layout, Stage};
use crate::edit::SourceId;
use crate::geom::{Mat3, Size};
use crate::io::{Cfa, GainMap, IoError, LensInfo, LensWarp, Mosaic, SourceImage, SourcePixels};
use rawler::RawImage;
use rawler::decoders::{Orientation, RawDecodeParams, WellKnownIFD};
use rawler::formats::tiff::Value;
use rawler::imgop::xyz::Illuminant;
use rawler::rawimage::{RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, ExifTag};
use std::ops::Range;
use std::sync::Arc;

/// What an over-cap or quick-preview raw's `SourceImage` carries besides its public fields.
#[derive(Clone, Debug)]
pub(crate) enum Original {
    /// `pixels` is a binned proxy for editing; the file is kept for full-res export.
    Proxy(OriginalRaw),
    /// `pixels` is a smaller CFA-aware binned copy of an already-opened source, used only
    /// for quick Stage-2 previews. `bin` is the total bin factor relative to full-res.
    QuickProxy { bin: u32 },
    /// The export's re-decode: the full-resolution sensor samples. The source's `pixels`
    /// holds no data (a mosaic still carries the CFA, white balance and matrix).
    FullRes(Box<FullRes>),
}

/// Why a `SourceImage` is smaller than the file it came from: an over-cap raw was decoded
/// and bin-averaged into a proxy for editing, and its original kept for full-res export.
#[derive(Clone, Debug)]
pub(crate) struct OriginalRaw {
    /// Full-resolution frame size (after crop and orientation).
    pub(crate) size: Size,
    /// Binning factor used to build the proxy (proxy px ≈ full-res px / `bin`, per axis).
    pub(crate) bin: u32,
    /// The raw file bytes, kept so export can re-decode at full resolution. Held as an owned
    /// `Arc<Vec<u8>>` so the re-decode borrows them without copying.
    pub(crate) bytes: Arc<Vec<u8>>,
}

/// A full-resolution sensor kept as decoded samples (`u16` for most files), never developed
/// to `f32` in full: the export path develops each tile on upload.
#[derive(Clone, Debug)]
pub(crate) struct FullRes {
    dev: Develop,
    /// Whole-sensor samples (uncropped, unoriented).
    data: RawImageData,
}

impl FullRes {
    /// RGBA texels of the rectangle `xs × ys` of the cropped, oriented frame, row-major; a
    /// mosaic carries its value in R. Bit-identical to an uncapped decode of the file.
    pub(crate) fn texels(&self, xs: Range<usize>, ys: Range<usize>) -> Vec<[f32; 4]> {
        self.dev.texels((&self.data).into(), xs, ys).collect()
    }
}

/// Black-subtracted sensor value scaled so `white` maps to 1.0, clamped at 0.
fn normalize(v: f32, black: f32, white: f32) -> f32 {
    ((v - black) / (white - black).max(1.0)).max(0.0)
}

/// Sensor orientation, mirroring rawler's. Values are applied to source coordinates
/// within the recommended crop; see [`Orient::map`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Orient {
    Normal,
    HorizontalFlip,
    Rotate180,
    VerticalFlip,
    Transpose,
    Rotate90,
    Transverse,
    Rotate270,
}

impl Orient {
    /// Whether this orientation swaps the two axes (the output size is `h × w`).
    pub(crate) fn transposes(&self) -> bool {
        matches!(
            self,
            Orient::Transpose | Orient::Rotate90 | Orient::Transverse | Orient::Rotate270
        )
    }

    /// Maps an oriented output pixel `(x, y)` (of a `w × h` source) back to its source
    /// pixel. `w, h` are the source (cropped) dimensions.
    pub(crate) fn map(&self, x: usize, y: usize, w: usize, h: usize) -> (usize, usize) {
        match self {
            Orient::Normal => (x, y),
            Orient::HorizontalFlip => (w - 1 - x, y),
            Orient::Rotate180 => (w - 1 - x, h - 1 - y),
            Orient::VerticalFlip => (x, h - 1 - y),
            Orient::Transpose => (y, x),
            Orient::Rotate90 => (y, h - 1 - x),
            Orient::Transverse => (w - 1 - y, h - 1 - x),
            Orient::Rotate270 => (w - 1 - y, x),
        }
    }

    /// [`Orient::map`] on fractions of the frame: `(swap, flip_x, flip_y)` such that the
    /// source fraction is `(p, q) = if swap { (v, u) } else { (u, v) }` of the oriented
    /// fraction `(u, v)`, then `1 - p` when `flip_x` and `1 - q` when `flip_y`.
    pub(crate) fn fractional(&self) -> (bool, bool, bool) {
        match self {
            Orient::Normal => (false, false, false),
            Orient::HorizontalFlip => (false, true, false),
            Orient::Rotate180 => (false, true, true),
            Orient::VerticalFlip => (false, false, true),
            Orient::Transpose => (true, false, false),
            Orient::Rotate90 => (true, false, true),
            Orient::Transverse => (true, true, true),
            Orient::Rotate270 => (true, true, false),
        }
    }
}

/// Extracts the largest embedded preview/thumbnail image from `bytes` (if it is a camera
/// raw file `rawler` knows), applies the raw's orientation ([`file_orientation`]), and
/// returns RGBA8 pixels. Returns `Ok(None)` when `bytes` is not a raw file or has no
/// embedded preview.
pub(crate) fn embedded_preview(bytes: Arc<Vec<u8>>) -> Result<Option<(Size, Vec<u8>)>, IoError> {
    embedded_preview_at_least(bytes, u32::MAX)
}

/// The smallest embedded image of `bytes` (a raw file) whose long edge is at least `min_px`,
/// else the largest, turned by the raw's orientation, as RGBA8. In order:
///
/// 1. The JPEGs the file embeds are ranked by their frame headers ([`embedded_jpegs`]), and
///    the smallest one at least `min_px` is decoded at the smallest JPEG (DCT) scale that keeps
///    it at least `min_px` ([`decode_jpeg_at_least`]): a 512 px thumbnail of a raw with a
///    6000 px preview decodes it at 1/8 scale.
/// 2. Else rawler's thumbnail and preview (which may be uncompressed), smallest kind first.
/// 3. Else, if rawler's best is smaller than `min_px`, the largest JPEG whose header beats it
///    (a raw whose decoder extracts none, like rawler's ORF: Olympus keeps its preview in its
///    maker note). Nothing is decoded that can't win, so `min_px = u32::MAX` (the editor's
///    [`embedded_preview`]) decodes one image.
///
/// `Ok(None)` when `bytes` is not a raw rawler takes or embeds no image. A body rawler doesn't
/// list (a camera newer than it) is skipped even if it embeds a JPEG: its orientation is not
/// known, and it can't be developed either.
pub(crate) fn embedded_preview_at_least(
    bytes: Arc<Vec<u8>>,
    min_px: u32,
) -> Result<Option<(Size, Vec<u8>)>, IoError> {
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let src = RawSource::new_from_shared_vec(bytes.clone());
        let Ok(decoder) = rawler::get_decoder(&src) else {
            return Ok(None);
        };
        let long = |img: &image::DynamicImage| img.width().max(img.height());
        let jpegs = embedded_jpegs(&bytes);
        // 1. The smallest JPEG big enough (if one fails to decode, the next).
        let mut best = jpegs
            .iter()
            .filter(|j| j.long >= min_px)
            .find_map(|j| decode_jpeg_at_least(&bytes[j.start..], min_px));
        // 2. rawler's, smallest kind first; stop at the first big enough.
        if best.is_none() {
            let params = RawDecodeParams::default();
            for kind in 0..3 {
                let img = match kind {
                    0 => decoder.thumbnail_image(&src, &params),
                    1 => decoder.preview_image(&src, &params),
                    _ => decoder.full_image(&src, &params),
                };
                let Ok(Some(img)) = img else {
                    continue;
                };
                if img.width() == 0 || img.height() == 0 {
                    continue;
                }
                if long(&img) >= min_px {
                    // Kinds are not always ordered by size: keep the smaller big-enough one.
                    if best
                        .as_ref()
                        .is_none_or(|b| long(b) < min_px || long(&img) < long(b))
                    {
                        best = Some(img);
                    }
                    break;
                }
                if best.as_ref().is_none_or(|b| long(&img) > long(b)) {
                    best = Some(img);
                }
            }
        }
        // 3. A larger JPEG than rawler's best, when that is too small.
        let best_long = best.as_ref().map_or(0, long);
        if best_long < min_px
            && let Some(img) = jpegs
                .iter()
                .rev()
                .filter(|j| j.long > best_long)
                .find_map(|j| decode_jpeg_at_least(&bytes[j.start..], min_px))
        {
            best = Some(img);
        }
        let Some(mut img) = best else {
            return Ok(None);
        };
        if let Some(ori) = file_orientation(decoder.as_ref(), &src, None)
            && let Some(ori) = image::metadata::Orientation::from_exif(ori.to_u16() as u8)
        {
            img.apply_orientation(ori);
        }
        let rgba = img.to_rgba8();
        let size = Size::new(rgba.width(), rgba.height());
        Ok(Some((size, rgba.into_raw())))
    }));
    match extracted {
        Ok(res) => res,
        Err(_) => Err(IoError::Decode(
            "raw embedded preview decoder panicked on this file".into(),
        )),
    }
}

/// A JPEG embedded in a raw file: where it starts and its long edge (from its header).
struct EmbeddedJpeg {
    start: usize,
    long: u32,
}

/// The JPEGs embedded anywhere in `bytes`, smallest first, found by their start markers and
/// sized by their frame headers ([`jpeg_size`]) without decoding any. A size seen three times
/// or more is a tiling (a lossy DNG stores its sensor data as JPEG tiles), not a picture.
fn embedded_jpegs(bytes: &[u8]) -> Vec<EmbeddedJpeg> {
    let mut found: Vec<(usize, (u32, u32))> = memchr::memmem::find_iter(bytes, b"\xFF\xD8\xFF")
        .filter_map(|start| Some((start, jpeg_size(&bytes[start..])?)))
        .collect();
    let mut seen = std::collections::HashMap::<(u32, u32), usize>::new();
    for (_, size) in &found {
        *seen.entry(*size).or_default() += 1;
    }
    found.retain(|(_, size)| seen[size] < 3);
    let mut jpegs: Vec<EmbeddedJpeg> = found
        .into_iter()
        .map(|(start, (w, h))| EmbeddedJpeg {
            start,
            long: w.max(h),
        })
        .collect();
    jpegs.sort_by_key(|j| j.long);
    jpegs
}

#[cfg(test)]
thread_local! {
    /// How many embedded JPEGs this thread decoded (tests check nothing is decoded twice).
    static JPEG_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Decodes the JPEG at the start of `b` at the smallest DCT scale (1, 1/2, 1/4 or 1/8) whose
/// long edge is still at least `min_px`, so a large preview costs a fraction of a full decode.
/// Only colour JPEGs come here ([`jpeg_size`]); one the scaling decoder fails on is decoded in
/// full by the image crate. Unturned; `None` if it doesn't decode.
fn decode_jpeg_at_least(b: &[u8], min_px: u32) -> Option<image::DynamicImage> {
    #[cfg(test)]
    JPEG_DECODES.with(|n| n.set(n.get() + 1));
    let scaled = || {
        let mut d = jpeg_decoder::Decoder::new(b);
        // As the image crate's default limit: a false header can't ask for gigabytes.
        d.set_max_decoding_buffer_size(512 << 20);
        d.read_info().ok()?;
        let info = d.info()?;
        let (w, h) = (info.width as u32, info.height as u32);
        // The requested size keeps the aspect; the decoder picks the smallest scale at least it.
        let fit = |v: u32| (v as u64 * min_px as u64).div_ceil(w.max(h) as u64) as u32;
        let (rw, rh) = (fit(w).clamp(1, w), fit(h).clamp(1, h));
        let (w, h) = d.scale(rw as u16, rh as u16).ok()?;
        let px = d.decode().ok()?;
        let (w, h) = (w as u32, h as u32);
        match info.pixel_format {
            jpeg_decoder::PixelFormat::RGB24 => {
                image::RgbImage::from_raw(w, h, px).map(image::DynamicImage::ImageRgb8)
            }
            jpeg_decoder::PixelFormat::L8 => {
                image::GrayImage::from_raw(w, h, px).map(image::DynamicImage::ImageLuma8)
            }
            _ => None,
        }
    };
    scaled().or_else(|| image::load_from_memory_with_format(b, image::ImageFormat::Jpeg).ok())
}

/// The size (width, height) of the JPEG at the start of `b`, from its frame header, without
/// decoding it. `None` unless its markers lead to a baseline, extended or progressive colour
/// frame (three components): a lossless JPEG (how raws store sensor data) or a greyscale one
/// (an iPhone ProRAW's semantic maps) is not a picture to show, and random bytes that happen to
/// start like a JPEG rarely chain valid segments that far.
fn jpeg_size(b: &[u8]) -> Option<(u32, u32)> {
    let be16 = |at: usize| Some(u16::from_be_bytes([*b.get(at)?, *b.get(at + 1)?]));
    if b.get(..2)? != [0xFF, 0xD8] {
        return None;
    }
    let mut at = 2;
    loop {
        if *b.get(at)? != 0xFF {
            return None;
        }
        // Fill bytes may precede a marker.
        while *b.get(at + 1)? == 0xFF {
            at += 1;
        }
        let marker = *b.get(at + 1)?;
        let len = be16(at + 2)? as usize;
        match marker {
            0xC0..=0xC2 => {
                let (h, w, components) = (be16(at + 5)?, be16(at + 7)?, *b.get(at + 9)?);
                return (w > 0 && h > 0 && components == 3).then_some((w as u32, h as u32));
            }
            // Other frames (lossless, arithmetic), a scan, an end, a second start or a marker
            // without a length before any frame: nothing to show. (DHT, JPG and DAC, 0xC4,
            // 0xC8 and 0xCC, are ordinary segments.)
            0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF | 0xD0..=0xDA | 0x00 | 0x01 => {
                return None;
            }
            _ if len < 2 => return None,
            _ => at += 2 + len,
        }
    }
}

/// The orientation a raw file is meant to be seen in. rawler reports one in the decoded
/// image only for DNG (its other decoders leave it Normal), so when `decoded` (the decoded
/// image's, if known) says nothing, the file's EXIF orientation (which rawler reads from the
/// format's own metadata) decides. `None` when neither says.
fn file_orientation(
    decoder: &dyn rawler::decoders::Decoder,
    src: &RawSource,
    decoded: Option<Orientation>,
) -> Option<Orientation> {
    let exif = || {
        decoder
            .raw_metadata(src, &RawDecodeParams::default())
            .ok()
            .and_then(|m| m.exif.orientation)
    };
    resolve_orientation(decoded, exif)
}

/// [`file_orientation`]'s rule: a decoded orientation other than Normal/Unknown wins, else
/// the EXIF code `exif` gives.
fn resolve_orientation(
    decoded: Option<Orientation>,
    exif: impl FnOnce() -> Option<u16>,
) -> Option<Orientation> {
    match decoded {
        Some(o) if !matches!(o, Orientation::Normal | Orientation::Unknown) => Some(o),
        _ => exif()
            .map(Orientation::from_u16)
            .filter(|o| *o != Orientation::Unknown)
            .or(decoded),
    }
}

/// Target long edge (px) for the Stage-2 quick-develop binned source (~2× the 1600 px
/// preview), so a 50 MP RAW bins 4× to ~2048 px (16× fewer pixels) and a 24 MP RAW bins
/// 2× to ~3000 px (4× fewer pixels).
pub(crate) const QUICK_BIN_TARGET_LONG: u32 = 3200;

/// Chooses the CFA-valid bin factor (`>= 2`, multiple of `period`) for a quick Stage-2
/// develop of a `size` source, or `None` when the source is already small enough that
/// binning is not worthwhile.
pub(crate) fn quick_bin_factor(size: Size, period: u32) -> Option<u32> {
    const MIN_LONG: u32 = 1600;
    let period = period.max(1);
    let long = size.long_edge();
    if long < QUICK_BIN_TARGET_LONG {
        return None;
    }
    let mut n = period.max(2);
    if !n.is_multiple_of(period) {
        n = n.div_ceil(period) * period;
    }
    while long.div_ceil(n + period) >= MIN_LONG && long.div_ceil(n) > QUICK_BIN_TARGET_LONG {
        n += period;
    }
    // Larger CFA periods (X-Trans = 6) may land below 1600 px on 24–50 MP sensors; still
    // allow them down to 800 px so X-Trans RAWs get a fast Stage-2 preview.
    let min_ok = if period > 2 { 800 } else { MIN_LONG };
    if long.div_ceil(n) < min_ok {
        return None;
    }
    Some(n)
}

/// Builds a smaller CFA-aware binned copy of `src` for fast Stage-2 previews, preserving
/// CFA pattern alignment and scaling `SourceImage::bin()` by `bin` so `Unit::SourcePixels`
/// detail sizes and halos stay accurate in full-resolution coordinates.
pub(crate) fn bin_source_image(src: &SourceImage, bin: u32) -> SourceImage {
    let bin_u = bin.max(1) as usize;
    let sw = src.size.w as usize;
    let sh = src.size.h as usize;
    let bw = sw.div_ceil(bin_u);
    let bh = sh.div_ceil(bin_u);
    let pixels = match &src.pixels {
        SourcePixels::Mosaic(m) => {
            let cfa = &m.cfa;
            let pw = cfa.width as usize;
            let ph = cfa.height as usize;
            let data = &m.data;
            let mut out = vec![0.0f32; bw * bh];
            // Precompute per-color (dx, dy) offsets inside one CFA period for the fast
            // interior path (where `bin` is an exact multiple of `pw` and `ph`).
            let mut offsets: [Vec<(usize, usize)>; 3] = Default::default();
            for dy in 0..ph {
                for dx in 0..pw {
                    let c = cfa.color_at(dx as u32, dy as u32).min(2) as usize;
                    offsets[c].push((dx, dy));
                }
            }
            let cells_x = bin_u / pw;
            let cells_y = bin_u / ph;
            let fast_aligned = bin_u.is_multiple_of(pw) && bin_u.is_multiple_of(ph);
            for by in 0..bh {
                let y_in_bounds = fast_aligned && (by + 1) * bin_u <= sh;
                let ys = cfa_window(by, bin_u, sh);
                let row_off = by * bw;
                for bx in 0..bw {
                    let target = cfa.color_at(bx as u32, by as u32).min(2);
                    if y_in_bounds && (bx + 1) * bin_u <= sw {
                        let x0 = bx * bin_u;
                        let y0 = by * bin_u;
                        let pts = &offsets[target as usize];
                        let mut sum = 0.0f32;
                        let cnt = (cells_y * cells_x * pts.len()) as f32;
                        for cy in 0..cells_y {
                            let base_y = y0 + cy * ph;
                            for &(dx, dy) in pts {
                                let row = (base_y + dy) * sw + x0 + dx;
                                for cx in 0..cells_x {
                                    sum += data[row + cx * pw];
                                }
                            }
                        }
                        out[row_off + bx] = if cnt > 0.0 { sum / cnt } else { 0.0 };
                    } else {
                        let xs = cfa_window(bx, bin_u, sw);
                        let mut sum = 0.0f32;
                        let mut cnt = 0u32;
                        for y in ys.clone() {
                            let row = y * sw;
                            for x in xs.clone() {
                                if cfa.color_at(x as u32, y as u32) == target {
                                    sum += data[row + x];
                                    cnt += 1;
                                }
                            }
                        }
                        out[row_off + bx] = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
                    }
                }
            }
            SourcePixels::Mosaic(Mosaic {
                cfa: m.cfa.clone(),
                data: out,
                wb: m.wb,
                cam_to_xyz: m.cam_to_xyz,
            })
        }
        SourcePixels::Rgb(d) => {
            let mut out = vec![[0.0f32; 4]; bw * bh];
            for by in 0..bh {
                let y0 = by * bin_u;
                let y1 = (y0 + bin_u).min(sh);
                for bx in 0..bw {
                    let x0 = bx * bin_u;
                    let x1 = (x0 + bin_u).min(sw);
                    let mut acc = [0.0f32; 4];
                    let mut cnt = 0u32;
                    for y in y0..y1 {
                        let row = y * sw;
                        for x in x0..x1 {
                            let p = d[row + x];
                            acc[0] += p[0];
                            acc[1] += p[1];
                            acc[2] += p[2];
                            acc[3] += p[3];
                            cnt += 1;
                        }
                    }
                    let inv = if cnt > 0 { 1.0 / cnt as f32 } else { 0.0 };
                    out[by * bw + bx] = [acc[0] * inv, acc[1] * inv, acc[2] * inv, acc[3] * inv];
                }
            }
            SourcePixels::Rgb(out)
        }
    };
    let mut img = SourceImage::new(
        src.id.clone(),
        src.content_hash,
        Size::new(bw as u32, bh as u32),
        src.primaries,
        pixels,
    );
    img.lens = src.lens.clone();
    img.as_shot = src.as_shot;
    img.shading = match (&src.shading, &src.pixels) {
        (Some(g), SourcePixels::Mosaic(m)) if binnable(g, &m.cfa) => Some(g.clone()),
        _ => None,
    };
    // Warps are in frame fractions, so a binned copy uses them unchanged.
    img.lens_warp = src.lens_warp.clone();
    img.original = Some(Original::QuickProxy {
        bin: src.proxy_bin_factor().saturating_mul(bin.max(1)),
    });
    img
}

/// Decodes `bytes` as a camera raw file. `Ok(None)` means "not a raw file rawler knows".
pub fn decode(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
) -> Result<Option<SourceImage>, IoError> {
    decode_with_limit(id, content_hash, bytes, SourceImage::DEFAULT_MAX_MEGAPIXELS)
}

/// `decode` with an explicit megapixel limit (`0` disables it). Decoder panics on
/// malformed files become `Err` instead of unwinding through the engine. Images over the
/// limit become a downscaled proxy (see module docs).
pub fn decode_with_limit(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    decode_source(
        RawSource::new_from_shared_vec(bytes.clone()),
        id,
        content_hash,
        bytes,
        max_megapixels,
    )
}

/// Full-resolution re-decode for export: the sensor samples are kept as decoded
/// (`Original::FullRes`) and developed per tile on upload, so no full-resolution `f32`
/// image exists for any sensor layout.
pub(crate) fn decode_full(
    id: SourceId,
    content_hash: u64,
    bytes: &Arc<Vec<u8>>,
) -> Result<SourceImage, IoError> {
    let src = RawSource::new_from_shared_vec(bytes.clone());
    let raw = decode_real(&src)?;
    let Some(raw) = raw else {
        return Err(IoError::Decode("not a raw file".into()));
    };
    let dev = Develop::new(&raw)?;
    let pixels = match dev.kind {
        DevKind::Cfa => SourcePixels::Mosaic(dev.mosaic(Vec::new())),
        DevKind::LinearRgb | DevKind::Mono => SourcePixels::Rgb(Vec::new()),
    };
    let mut img = SourceImage::new(id, content_hash, dev.size(), dev.primaries(), pixels);
    attach_metadata(&mut img, &src, bytes.as_slice(), &raw, &dev, false);
    img.original = Some(Original::FullRes(Box::new(FullRes {
        dev,
        data: raw.data,
    })));
    Ok(img)
}

fn decode_source(
    src: RawSource,
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    let Some(raw) = decode_real(&src)? else {
        return Ok(None);
    };
    let dev = Develop::new(&raw)?;
    let full_size = dev.size();
    // The decoded, cropped frame decides: it is what would be developed to full `f32`.
    if !over_cap(full_size.w, full_size.h, max_megapixels) {
        let mut img = dev.source((&raw.data).into(), id, content_hash)?;
        attach_metadata(&mut img, &src, bytes.as_slice(), &raw, &dev, false);
        return Ok(Some(img));
    }
    let bin = bin_factor(full_size.w, full_size.h, dev.period(), max_megapixels);
    let (pixels, primaries, size) = dev.binned((&raw.data).into(), bin)?;
    let mut img = SourceImage::new(id, content_hash, size, primaries, pixels);
    attach_metadata(&mut img, &src, bytes.as_slice(), &raw, &dev, true);
    img.original = Some(Original::Proxy(OriginalRaw {
        size: full_size,
        bin,
        bytes,
    }));
    Ok(Some(img))
}

/// Fills `img.as_shot` from the develop, and `img.lens` and `img.shading` from the file.
/// Metadata is optional: a decoder error or panic leaves lens and shading unset instead of
/// failing the decode.
/// `binned` drops shading a binned proxy cannot use (see [`binnable`]).
fn attach_metadata(
    img: &mut SourceImage,
    src: &RawSource,
    bytes: &[u8],
    raw: &RawImage,
    dev: &Develop,
    binned: bool,
) {
    img.as_shot = dev.as_shot;
    let meta = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let decoder = rawler::get_decoder(src).ok()?;
        let ifd = |wk| decoder.ifd(wk).ok().flatten();
        let exif_ifd = ifd(WellKnownIFD::Exif);
        let root_ifd = ifd(WellKnownIFD::Root);
        let dng_ifd = ifd(WellKnownIFD::VirtualDngRawTags);
        let meta = decoder.raw_metadata(src, &RawDecodeParams::default()).ok();
        let lens = meta.map(|m| {
            let exif = &m.exif;
            // Prefer the file's EXIF lens name; without one, rawler's lens database name.
            let (lens_make, lens_model) = match (&exif.lens_model, &m.lens) {
                (Some(model), _) if !model.trim().is_empty() => {
                    (exif.lens_make.clone().unwrap_or_default(), model.clone())
                }
                (_, Some(l)) => (l.lens_make.clone(), l.lens_model.clone()),
                _ => (exif.lens_make.clone().unwrap_or_default(), String::new()),
            };
            let ratio = |r: &rawler::formats::tiff::Rational| {
                (r.d != 0)
                    .then(|| r.n as f32 / r.d as f32)
                    .filter(|v| *v > 0.0)
            };
            let focal_length = exif.focal_length.as_ref().and_then(ratio);
            let f_number = exif.fnumber.as_ref().and_then(ratio).or_else(|| {
                // APEX aperture value: N = 2^(Av / 2).
                exif.aperture_value
                    .as_ref()
                    .and_then(ratio)
                    .map(|av| 2f32.powf(av / 2.0))
            });
            // EXIF tags live in the Exif IFD, but some DNGs keep them in the root IFD.
            let f35 = [&exif_ifd, &root_ifd]
                .into_iter()
                .flatten()
                .find_map(|i| i.get_entry(ExifTag::FocalLengthIn35mmFormat))
                .map(|e| e.value.force_usize(0) as f32)
                .filter(|v| *v > 0.0);
            LensInfo {
                camera_make: m.make,
                camera_model: m.model,
                lens_make,
                lens_model,
                focal_length,
                f_number,
                crop_factor: f35.zip(focal_length).map(|(e, f)| e / f),
            }
        });
        // OpcodeList1 runs on raw values before linearization and black subtraction, so
        // its gains do not mean the same on our normalized mosaic: only lists 2 and 3.
        let lists = [DngTag::OpcodeList2, DngTag::OpcodeList3].map(|t| {
            dng_ifd
                .as_ref()
                .and_then(|i| i.get_entry(t))
                .and_then(|e| match &e.value {
                    Value::Undefined(b) | Value::Byte(b) => Some(b.clone()),
                    _ => None,
                })
        });
        // Maker-note tables describe native raws; DNGs carry their own opcodes and may still
        // hold a copied maker note that is not in its original place. Vendor tables are
        // radial over the decoded frame; only mosaic raws use them.
        let is_dng =
            dng_ifd.is_some() || decoder.format_hint() == rawler::decoders::FormatHint::DNG;
        let vendor_frame = (!is_dng && dev.cfa.is_some()).then_some(crate::makernote::Frame {
            sensor: [raw.width as u32, raw.height as u32],
            crop_origin: [dev.x0 as u32, dev.y0 as u32],
            crop: [dev.w as u32, dev.h as u32],
            orientation: dev.orientation,
        });
        let warp = dng_lens_warp(raw, dev, lists[1].as_deref())
            .or_else(|| crate::vendor_warp::lens_warp(bytes, vendor_frame.as_ref()?));
        let shading = shading(raw, dev, &lists)
            .or_else(|| crate::makernote::shading(bytes, vendor_frame.as_ref()?))
            .filter(|g| !binned || binnable(g, dev.cfa()));
        Some((lens, shading, warp))
    }))
    .ok()
    .flatten();
    let Some((lens, shading, warp)) = meta else {
        return;
    };
    img.lens = lens.map(Arc::new);
    img.shading = shading.map(Arc::new);
    img.lens_warp = warp.map(Arc::new);
}

/// Where the decoded frame sits in the active area, which OpcodeList2 and 3 apply to.
/// `None` when the crop is not inside it.
fn stage_frame(raw: &RawImage, dev: &Develop) -> Option<crate::dng::StageFrame> {
    let [sx, sy, sw, sh] = raw
        .active_area
        .map(|r| [r.p.x, r.p.y, r.d.w, r.d.h])
        .unwrap_or([0, 0, raw.width, raw.height]);
    let inside =
        dev.x0 >= sx && dev.y0 >= sy && dev.x0 + dev.w <= sx + sw && dev.y0 + dev.h <= sy + sh;
    inside.then(|| crate::dng::StageFrame {
        stage: [sw as u32, sh as u32],
        crop_origin: [(dev.x0 - sx) as u32, (dev.y0 - sy) as u32],
        crop: [dev.w as u32, dev.h as u32],
        orientation: dev.orientation,
    })
}

/// The lens warp of a DNG's OpcodeList3 (`list3`) over its decoded frame.
fn dng_lens_warp(raw: &RawImage, dev: &Develop, list3: Option<&[u8]>) -> Option<LensWarp> {
    let warps = crate::dng::parse_warps(list3?);
    if warps.is_empty() {
        return None;
    }
    crate::dng::to_lens_warp(&warps, &stage_frame(raw, dev)?)
}

/// Whether a binned copy of a mosaic may keep `g`: a binned photosite averages full-res
/// photosites of its colour, so `g` must pick its grid by colour alone, i.e. its period
/// divides the CFA period. (Otherwise the binned preview gets no file shading and falls
/// back like a file without any, while the full-resolution export applies it.)
pub(crate) fn binnable(g: &GainMap, cfa: &Cfa) -> bool {
    cfa.width.is_multiple_of(g.period[0].max(1)) && cfa.height.is_multiple_of(g.period[1].max(1))
}

/// The GainMaps of a CFA raw's opcode lists, in its decoded frame. Other layouts (linear
/// DNGs) get none: the mosaic-stage correction tool cannot apply them.
fn shading(raw: &RawImage, dev: &Develop, lists: &[Option<Vec<u8>>; 2]) -> Option<GainMap> {
    let (_, flat, pw, ph) = dev.cfa.as_ref()?;
    let color = |x: u32, y: u32| {
        flat[((dev.y0 + y as usize) % ph) * pw + (dev.x0 + x as usize) % pw].min(2)
    };
    // Lists 2 and 3 apply to the active area.
    let active = raw
        .active_area
        .map(|r| [r.p.x, r.p.y, r.d.w, r.d.h])
        .unwrap_or([0, 0, raw.width, raw.height]);
    let layouts: Vec<(Stage, Layout, Vec<crate::dng::OpcodeGainMap>)> = lists
        .iter()
        .zip([(Stage::Cfa, active), (Stage::Rgb, active)])
        .filter_map(|(list, (stage, [sx, sy, sw, sh]))| {
            let maps = crate::dng::parse_gain_maps(list.as_deref()?);
            let inside = dev.x0 >= sx
                && dev.y0 >= sy
                && dev.x0 + dev.w <= sx + sw
                && dev.y0 + dev.h <= sy + sh;
            (!maps.is_empty() && inside).then(|| {
                let layout = Layout {
                    stage: [sw as u32, sh as u32],
                    crop_origin: [(dev.x0 - sx) as u32, (dev.y0 - sy) as u32],
                    crop: [dev.w as u32, dev.h as u32],
                    orientation: dev.orientation,
                    color: &color,
                    cfa_period: [*pw as u32, *ph as u32],
                };
                (stage, layout, maps)
            })
        })
        .collect();
    let maps = crate::dng::to_gain_map(&layouts);
    // FixVignetteRadial (lists 2 and 3) is one gain for every photosite.
    let frame = stage_frame(raw, dev);
    let vignettes: Vec<_> = lists
        .iter()
        .flat_map(|l| crate::dng::parse_vignettes(l.as_deref().unwrap_or_default()))
        .filter_map(|v| Some((v, frame?)))
        .collect();
    match crate::dng::vignette_grid(&vignettes) {
        Some(radial) => Some(crate::dng::with_radial(maps, radial)),
        None => maps,
    }
}

/// Whether a frame of `w × h` photosites is over the limit (`0` disables the limit).
fn over_cap(w: u32, h: u32, max_megapixels: u32) -> bool {
    max_megapixels > 0 && w as u64 * h as u64 > max_megapixels as u64 * 1_000_000
}

/// Full decompress; `Ok(None)` means "not a raw file rawler knows".
fn decode_real(src: &RawSource) -> Result<Option<RawImage>, IoError> {
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let mut raw = rawler::decode(src, &RawDecodeParams::default())?;
        // rawler sets the orientation for DNG only: other raws take their EXIF one.
        if let Ok(decoder) = rawler::get_decoder(src)
            && let Some(o) = file_orientation(decoder.as_ref(), src, Some(raw.orientation))
        {
            raw.orientation = o;
        }
        Ok::<_, rawler::RawlerError>(raw)
    }));
    match decoded {
        Ok(Ok(r)) => Ok(Some(r)),
        Ok(Err(_)) => Ok(None),
        Err(_) => Err(IoError::Decode("raw decoder panicked on this file".into())),
    }
}

/// The smallest bin factor that brings an over-cap image under the limit, as a multiple of
/// the CFA period (so binning keeps a valid mosaic).
fn bin_factor(w: u32, h: u32, period: u32, max_megapixels: u32) -> u32 {
    let period = period.max(1);
    let mut n = period;
    while (w.div_ceil(n) as u64) * (h.div_ceil(n) as u64) > max_megapixels as u64 * 1_000_000 {
        n += period;
    }
    n
}

pub(crate) fn lcm(a: u32, b: u32) -> u32 {
    a / gcd(a, b) * b
}
fn gcd(a: u32, b: u32) -> u32 {
    if b == 0 { a } else { gcd(b, a % b) }
}

/// Linear sRGB (D65) → XYZ.
fn srgb_to_xyz() -> Mat3 {
    Primaries::REC709.to_xyz()
}

/// White-balanced camera RGB → XYZ (D65), dcraw-style: the camera matrix is normalized
/// so a neutral (white-balanced) camera value maps to the D65 white.
fn cam_to_xyz(raw: &RawImage) -> Mat3 {
    let Some(xyz_to_cam) = xyz_to_cam(raw) else {
        return srgb_to_xyz();
    };
    let mut srgb_to_cam = xyz_to_cam.mul(&srgb_to_xyz());
    for row in srgb_to_cam.0.iter_mut() {
        let s: f64 = row.iter().sum();
        if s.abs() > 1e-9 {
            row.iter_mut().for_each(|v| *v /= s);
        }
    }
    match srgb_to_cam.inverse() {
        Some(cam_to_srgb) => srgb_to_xyz().mul(&cam_to_srgb),
        None => srgb_to_xyz(),
    }
}

/// The camera's XYZ → camera-native RGB matrix (the DNG `ColorMatrix` convention), preferring
/// a daylight calibration.
fn xyz_to_cam(raw: &RawImage) -> Option<Mat3> {
    let m = raw
        .color_matrix_find_first([
            Illuminant::D65,
            Illuminant::Daylight,
            Illuminant::D55,
            Illuminant::D50,
        ])
        .map(|(_, m)| m)
        .or_else(|| raw.color_matrix.values().next().cloned())
        .filter(|m| m.len() >= 9)?;
    Some(Mat3(
        [0, 1, 2].map(|r| [0, 1, 2].map(|c| m[r * 3 + c] as f64)),
    ))
}

/// The as-shot white: the light whose camera response the develop's multipliers `wb` make
/// neutral (DNG's `AsShotNeutral`, `1 / multiplier`), taken to XYZ through the camera's
/// calibration matrices and named by CCT and tint, clamped to White Balance's ranges
/// ([`Cct::clamped`]) so shaders, tools and the app all see the same value. With two
/// calibrations (a DNG's own `ColorMatrix1/2`, or rawler's camera data) the matrix is
/// interpolated for the white's own temperature as the DNG specification describes:
/// weighted by inverse temperature between the two illuminants, iterated until the
/// temperature settles. `None` without a camera matrix.
fn as_shot(raw: &RawImage, wb: [f32; 3]) -> Option<Cct> {
    let mut cals: Vec<(f64, Mat3)> = raw
        .color_matrix
        .iter()
        .filter(|(_, m)| m.len() >= 9)
        .filter_map(|(i, m)| {
            let m = Mat3([0, 1, 2].map(|r| [0, 1, 2].map(|c| m[r * 3 + c] as f64)));
            Some((illuminant_kelvin(*i)?, m))
        })
        .collect();
    cals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let ((t1, m1), (t2, m2)) = match cals.as_slice() {
        [] => return None,
        [only] => (*only, *only),
        [lo, .., hi] => (*lo, *hi),
    };
    let neutral = [0, 1, 2].map(|c| f64::from(wb[1] / wb[c]));
    let white = |kelvin: f64| -> Option<Chromaticity> {
        let g = if t2 > t1 {
            ((1.0 / kelvin - 1.0 / t2) / (1.0 / t1 - 1.0 / t2)).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let m = Mat3(std::array::from_fn(|r| {
            std::array::from_fn(|c| g * m1.0[r][c] + (1.0 - g) * m2.0[r][c])
        }));
        let xyz = m.inverse()?.apply(neutral);
        let sum: f64 = xyz.iter().sum();
        (sum.is_finite() && sum > 0.0 && xyz.iter().all(|v| *v > 0.0))
            .then(|| Chromaticity::new(xyz[0] / sum, xyz[1] / sum))
    };
    let mut kelvin = 5000.0;
    let mut xy = white(kelvin)?;
    for _ in 0..30 {
        let next = Cct::from_xy(xy)?.kelvin;
        let settled = (next - kelvin).abs() < 0.5;
        kelvin = next;
        xy = white(kelvin)?;
        if settled {
            break;
        }
    }
    Some(Cct::from_xy(xy)?.clamped())
}

/// A calibration illuminant's nominal correlated color temperature (CIE illuminants, and
/// the EXIF light sources' usual values); `None` for an unknown one.
fn illuminant_kelvin(i: Illuminant) -> Option<f64> {
    use Illuminant as I;
    Some(match i {
        I::A | I::Tungsten => 2856.0,
        I::IsoStudioTungsten => 3200.0,
        I::WhiteFluorescent => 3450.0,
        I::Fluorescent | I::CoolWhiteFluorescent => 4150.0,
        I::B => 4874.0,
        I::D50 | I::DaylightWhiteFluorescent => 5003.0,
        I::D55 | I::Daylight | I::FineWeather | I::Flash => 5503.0,
        I::DaylightFluorescent => 6430.0,
        I::D65 | I::CloudyWeather => 6504.0,
        I::C => 6774.0,
        I::D75 | I::Shade => 7504.0,
        I::Unknown => return None,
    })
}

/// As-shot white balance, normalized to green = 1. Falls back to neutral.
fn white_balance(raw: &RawImage) -> [f32; 3] {
    let wb = raw.wb_coeffs;
    if wb[..3].iter().any(|v| !v.is_finite() || *v <= 0.0) {
        return [1.0; 3];
    }
    [wb[0] / wb[1], 1.0, wb[2] / wb[1]]
}

fn orient_from_rawler(o: Orientation) -> Orient {
    match o {
        Orientation::Normal | Orientation::Unknown => Orient::Normal,
        Orientation::HorizontalFlip => Orient::HorizontalFlip,
        Orientation::Rotate180 => Orient::Rotate180,
        Orientation::VerticalFlip => Orient::VerticalFlip,
        Orientation::Transpose => Orient::Transpose,
        Orientation::Rotate90 => Orient::Rotate90,
        Orientation::Transverse => Orient::Transverse,
        Orientation::Rotate270 => Orient::Rotate270,
    }
}

/// Borrowed sensor samples (u16 or float), indexed by flat source offset.
#[derive(Clone, Copy)]
enum DevData<'a> {
    U16(&'a [u16]),
    F32(&'a [f32]),
}

impl<'a> From<&'a RawImageData> for DevData<'a> {
    fn from(data: &'a RawImageData) -> Self {
        match data {
            RawImageData::Integer(d) => DevData::U16(d),
            RawImageData::Float(d) => DevData::F32(d),
        }
    }
}

impl DevData<'_> {
    fn get(&self, i: usize) -> f32 {
        match self {
            DevData::U16(d) => d[i] as f32,
            DevData::F32(d) => d[i],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DevKind {
    Cfa,
    LinearRgb,
    Mono,
}

/// Everything needed to develop a raw except its pixel data (which is passed separately so
/// the export path can move the samples into `FullRes` without copying). Fully owned;
/// computed once from the decoded `RawImage`.
#[derive(Clone, Debug)]
struct Develop {
    fw: usize,
    x0: usize,
    y0: usize,
    w: usize,
    h: usize,
    orientation: Orient,
    ow: usize,
    oh: usize,
    wb: [f32; 3],
    cam: Mat3,
    /// The white `wb` makes neutral ([`as_shot`]); `None` for monochrome sensors.
    as_shot: Option<Cct>,
    /// Mosaic only: (oriented CFA, source flat pattern, source pattern width, height).
    cfa: Option<(Cfa, Vec<u8>, usize, usize)>,
    cpp: usize,
    kind: DevKind,
    blacklevel: Vec<f32>,
    bl_w: usize,
    bl_h: usize,
    bl_cpp: usize,
    whitelevel: [f32; 3],
}

impl Develop {
    fn new(raw: &RawImage) -> Result<Self, IoError> {
        let fail = |m: String| IoError::Decode(m);
        let (fw, cpp) = (raw.width, raw.cpp);
        // Recommended crop, else the active (non-masked) area, else everything.
        let (x0, y0, w, h) = match raw.crop_area.or(raw.active_area) {
            Some(r) => (r.p.x, r.p.y, r.d.w, r.d.h),
            None => (0, 0, raw.width, raw.height),
        };
        if x0 + w > raw.width || y0 + h > raw.height || w == 0 || h == 0 {
            return Err(fail(format!(
                "raw crop {x0},{y0} {w}×{h} outside the {}×{} sensor",
                raw.width, raw.height
            )));
        }
        let orientation = orient_from_rawler(raw.orientation);
        let (ow, oh) = if orientation.transposes() {
            (h, w)
        } else {
            (w, h)
        };
        let wb = white_balance(raw);
        let cam = cam_to_xyz(raw);

        // Black level (source space), flattened to a small periodic table.
        let bl = &raw.blacklevel;
        let (blacklevel, bl_w, bl_h, bl_cpp) = if bl.levels.len() <= 1 {
            (
                vec![bl.levels.first().map(|r| r.as_f32()).unwrap_or(0.0)],
                1usize,
                1usize,
                1usize,
            )
        } else {
            let bw = bl.width.max(1);
            let bh = bl.height.max(1);
            let bc = bl.cpp.max(1);
            (bl.levels.iter().map(|r| r.as_f32()).collect(), bw, bh, bc)
        };
        let whitelevel = [
            white_level(raw, 0),
            white_level(raw, 1),
            white_level(raw, 2),
        ];

        let (kind, cfa) = match &raw.photometric {
            RawPhotometricInterpretation::Cfa(cfg) if cpp == 1 => {
                let c = &cfg.cfa;
                let max = Cfa::MAX as usize;
                if c.width > max || c.height > max || !c.is_rgb() {
                    return Err(fail(format!(
                        "unsupported CFA pattern `{}` ({}×{}); RGB patterns up to {max}×{max} are supported",
                        c.name, c.width, c.height
                    )));
                }
                let color = |sx: usize, sy: usize| c.color_at(y0 + sy, x0 + sx).min(2);
                let (pw, ph) = if orientation.transposes() {
                    (c.height, c.width)
                } else {
                    (c.width, c.height)
                };
                let mut colors = Vec::with_capacity(pw * ph);
                for r in 0..ph {
                    for cc in 0..pw {
                        let (sx, sy) = orientation.map(cc, r, w, h);
                        colors.push(color(sx, sy) as u8);
                    }
                }
                let flat: Vec<u8> = (0..c.height)
                    .flat_map(|r| (0..c.width).map(move |cc| c.color_at(r, cc) as u8))
                    .collect();
                (
                    DevKind::Cfa,
                    Some((
                        Cfa::new(pw as u32, ph as u32, colors),
                        flat,
                        c.width,
                        c.height,
                    )),
                )
            }
            RawPhotometricInterpretation::LinearRaw if cpp >= 3 => (DevKind::LinearRgb, None),
            RawPhotometricInterpretation::BlackIsZero if cpp == 1 => (DevKind::Mono, None),
            other => {
                return Err(fail(format!(
                    "unsupported raw layout {other:?} with {cpp} components"
                )));
            }
        };

        Ok(Develop {
            fw,
            x0,
            y0,
            w,
            h,
            orientation,
            ow,
            oh,
            wb,
            cam,
            as_shot: (!matches!(kind, DevKind::Mono))
                .then(|| as_shot(raw, wb))
                .flatten(),
            cfa,
            cpp,
            kind,
            blacklevel,
            bl_w,
            bl_h,
            bl_cpp,
            whitelevel,
        })
    }

    fn size(&self) -> Size {
        Size::new(self.ow as u32, self.oh as u32)
    }

    fn cfa(&self) -> &Cfa {
        &self.cfa.as_ref().expect("mosaic source has a CFA").0
    }

    /// Source-space CFA color at source pixel `(sx, sy)` (0..3), clamped to RGB.
    fn color(&self, sx: usize, sy: usize) -> u8 {
        match &self.cfa {
            Some((_, flat, w, h)) => flat[((self.y0 + sy) % *h) * *w + (self.x0 + sx) % *w].min(2),
            None => 0,
        }
    }

    /// Maps an oriented output pixel to its source pixel.
    fn map(&self, x: usize, y: usize) -> (usize, usize) {
        self.orientation.map(x, y, self.w, self.h)
    }

    fn black(&self, ax: usize, ay: usize, k: usize) -> f32 {
        if self.blacklevel.len() == 1 {
            return self.blacklevel[0];
        }
        let i = ((ay % self.bl_h) * self.bl_w + (ax % self.bl_w)) * self.bl_cpp
            + k.min(self.bl_cpp - 1);
        self.blacklevel.get(i).copied().unwrap_or(0.0)
    }

    /// Normalized value at source pixel `(sx, sy)` (single-component mosaic/mono).
    fn sample(&self, data: DevData, sx: usize, sy: usize, c: usize) -> f32 {
        let (ax, ay) = (self.x0 + sx, self.y0 + sy);
        normalize(
            data.get(ay * self.fw + ax),
            self.black(ax, ay, 0),
            self.whitelevel[c.min(2)],
        )
    }

    /// The full-resolution developed source (f32).
    fn source(
        &self,
        data: DevData,
        id: SourceId,
        content_hash: u64,
    ) -> Result<SourceImage, IoError> {
        let (pixels, primaries) = self.pixels(data)?;
        Ok(SourceImage::new(
            id,
            content_hash,
            self.size(),
            primaries,
            pixels,
        ))
    }

    /// A CFA source's `Mosaic` around already normalized `data`.
    fn mosaic(&self, data: Vec<f32>) -> Mosaic {
        Mosaic {
            cfa: self.cfa().clone(),
            data,
            wb: self.wb,
            cam_to_xyz: self.cam,
        }
    }

    /// The CFA period that must divide a valid bin factor (`1` for non-mosaic sources).
    fn period(&self) -> u32 {
        self.cfa
            .as_ref()
            .map_or(1, |(c, _, _, _)| lcm(c.width, c.height))
    }

    /// The primaries of the developed pixels (unused for mosaics).
    fn primaries(&self) -> Primaries {
        match self.kind {
            DevKind::LinearRgb => Primaries::REC2020,
            DevKind::Cfa | DevKind::Mono => Primaries::REC709,
        }
    }

    /// White-balanced camera RGB → linear Rec.2020 (linear sensors).
    fn cam_to_rec2020(&self) -> Mat3 {
        Primaries::REC2020
            .to_xyz()
            .inverse()
            .unwrap()
            .mul(&self.cam)
    }

    /// Normalized, white-balanced camera RGB at source pixel `(sx, sy)` of a linear sensor.
    fn camera_rgb(&self, data: DevData, sx: usize, sy: usize) -> [f64; 3] {
        let (ax, ay) = (self.x0 + sx, self.y0 + sy);
        let i = (ay * self.fw + ax) * self.cpp;
        std::array::from_fn(|k| {
            (normalize(data.get(i + k), self.black(ax, ay, k), self.whitelevel[k]) * self.wb[k])
                as f64
        })
    }

    /// Develops the rectangle `xs × ys` of the cropped, oriented frame to RGBA texels,
    /// row-major. A mosaic carries its value in R. The uncapped decode and the export's
    /// per-tile upload both go through here.
    fn texels<'a>(
        &'a self,
        data: DevData<'a>,
        xs: Range<usize>,
        ys: Range<usize>,
    ) -> impl Iterator<Item = [f32; 4]> + 'a {
        let matrix = self.cam_to_rec2020();
        ys.flat_map(move |y| xs.clone().map(move |x| (x, y)))
            .map(move |(x, y)| {
                let (sx, sy) = self.map(x, y);
                match self.kind {
                    DevKind::Cfa => {
                        let c = self.color(sx, sy);
                        [self.sample(data, sx, sy, c as usize), 0.0, 0.0, 1.0]
                    }
                    DevKind::LinearRgb => {
                        let v = matrix.apply(self.camera_rgb(data, sx, sy));
                        [v[0] as f32, v[1] as f32, v[2] as f32, 1.0]
                    }
                    DevKind::Mono => {
                        let v = self.sample(data, sx, sy, 0);
                        [v, v, v, 1.0]
                    }
                }
            })
    }

    /// Full-resolution `SourcePixels` + primaries.
    fn pixels(&self, data: DevData) -> Result<(SourcePixels, Primaries), IoError> {
        let len = self.ow * self.oh;
        let texels = self.texels(data, 0..self.ow, 0..self.oh);
        // `flat_map` hides the length: reserve once so a full frame is not over-allocated.
        let pixels = match self.kind {
            DevKind::Cfa => {
                let mut out = Vec::with_capacity(len);
                out.extend(texels.map(|t| t[0]));
                SourcePixels::Mosaic(self.mosaic(out))
            }
            DevKind::LinearRgb | DevKind::Mono => {
                let mut out = Vec::with_capacity(len);
                out.extend(texels);
                SourcePixels::Rgb(out)
            }
        };
        Ok((pixels, self.primaries()))
    }

    /// The binned (proxy) source. Returns `(pixels, primaries, size)`.
    fn binned(&self, data: DevData, bin: u32) -> Result<(SourcePixels, Primaries, Size), IoError> {
        let bin = bin.max(1) as usize;
        let bw = self.ow.div_ceil(bin);
        let bh = self.oh.div_ceil(bin);
        match self.kind {
            DevKind::Cfa => {
                let cfa = self.cfa();
                let mut out = vec![0.0f32; bw * bh];
                for by in 0..bh {
                    let ys = cfa_window(by, bin, self.oh);
                    for bx in 0..bw {
                        // The proxy is a mosaic of the same pattern: each photosite averages
                        // the block's photosites of the color the pattern has *there*.
                        let target = cfa.color_at(bx as u32, by as u32);
                        let mut sum = 0.0f32;
                        let mut cnt = 0u32;
                        for y in ys.clone() {
                            for x in cfa_window(bx, bin, self.ow) {
                                let (sx, sy) = self.map(x, y);
                                let c = self.color(sx, sy);
                                if c == target {
                                    sum += self.sample(data, sx, sy, c as usize);
                                    cnt += 1;
                                }
                            }
                        }
                        out[by * bw + bx] = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
                    }
                }
                Ok((
                    SourcePixels::Mosaic(self.mosaic(out)),
                    Primaries::REC709,
                    Size::new(bw as u32, bh as u32),
                ))
            }
            DevKind::LinearRgb => {
                let to_2020 = self.cam_to_rec2020();
                let mut out = vec![[0.0f32; 4]; bw * bh];
                for by in 0..bh {
                    let y0 = by * bin;
                    let y1 = (y0 + bin).min(self.oh);
                    for bx in 0..bw {
                        let x0 = bx * bin;
                        let x1 = (x0 + bin).min(self.ow);
                        let mut acc = [0.0f64; 3];
                        let mut cnt = 0u32;
                        for y in y0..y1 {
                            for x in x0..x1 {
                                let (sx, sy) = self.map(x, y);
                                let rgb = self.camera_rgb(data, sx, sy);
                                acc.iter_mut().zip(rgb).for_each(|(a, v)| *a += v);
                                cnt += 1;
                            }
                        }
                        let c = if cnt > 0 {
                            std::array::from_fn(|k| acc[k] / cnt as f64)
                        } else {
                            [0.0; 3]
                        };
                        let v = to_2020.apply(c);
                        out[by * bw + bx] = [v[0] as f32, v[1] as f32, v[2] as f32, 1.0];
                    }
                }
                Ok((
                    SourcePixels::Rgb(out),
                    Primaries::REC2020,
                    Size::new(bw as u32, bh as u32),
                ))
            }
            DevKind::Mono => {
                let mut out = vec![[0.0f32; 4]; bw * bh];
                for by in 0..bh {
                    let y0 = by * bin;
                    let y1 = (y0 + bin).min(self.oh);
                    for bx in 0..bw {
                        let x0 = bx * bin;
                        let x1 = (x0 + bin).min(self.ow);
                        let mut sum = 0.0f32;
                        let mut cnt = 0u32;
                        for y in y0..y1 {
                            for x in x0..x1 {
                                let (sx, sy) = self.map(x, y);
                                sum += self.sample(data, sx, sy, 0);
                                cnt += 1;
                            }
                        }
                        let v = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
                        out[by * bw + bx] = [v, v, v, 1.0];
                    }
                }
                Ok((
                    SourcePixels::Rgb(out),
                    Primaries::REC709,
                    Size::new(bw as u32, bh as u32),
                ))
            }
        }
    }
}

/// The photosites proxy pixel `i` averages along one axis of a CFA sensor `len` long. The
/// last window slides back when the frame ends mid-block, so it still spans a whole CFA
/// period (`bin` is a multiple of it) and holds every color.
fn cfa_window(i: usize, bin: usize, len: usize) -> Range<usize> {
    let start = (i * bin).min(len.saturating_sub(bin));
    start..(start + bin).min(len)
}

fn white_level(raw: &RawImage, c: usize) -> f32 {
    let wl = &raw.whitelevel.0;
    *wl.get(c).or(wl.first()).unwrap_or(&65535) as f32
}

/// Synthetic raw files for tests here and in other crates (the `test-util` feature).
#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub mod test_files {
    /// A minimal ORF rawler takes (a supported Olympus body with an Olympus maker note) in
    /// `orientation`, whose maker note holds `jpegs`, as Olympus bodies keep their thumbnail
    /// and preview. rawler's ORF decoder extracts no embedded image.
    pub fn orf(orientation: u16, jpegs: &[&[u8]]) -> Vec<u8> {
        let mut note = b"OLYMPUS\0II\x03\0".to_vec();
        // An empty maker note IFD (rawler reads it), then the images.
        note.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        for j in jpegs {
            note.extend_from_slice(j);
        }
        let make = b"OLYMPUS CORPORATION\0".to_vec();
        let model = b"E-M10MarkII\0".to_vec();
        // IFD0 at 8 (4 entries), then its values, the Exif IFD (1 entry), the maker note.
        let ifd0_len = 2 + 4 * 12 + 4;
        let make_at = 8 + ifd0_len;
        let model_at = make_at + make.len();
        let exif_at = model_at + model.len();
        let note_at = exif_at + 2 + 12 + 4;
        let mut f = b"IIRO".to_vec();
        f.extend_from_slice(&8u32.to_le_bytes());
        let entry = |f: &mut Vec<u8>, tag: u16, typ: u16, count: u32, value: [u8; 4]| {
            f.extend_from_slice(&tag.to_le_bytes());
            f.extend_from_slice(&typ.to_le_bytes());
            f.extend_from_slice(&count.to_le_bytes());
            f.extend_from_slice(&value);
        };
        let at = |v: usize| (v as u32).to_le_bytes();
        f.extend_from_slice(&4u16.to_le_bytes());
        entry(&mut f, 0x010F, 2, make.len() as u32, at(make_at));
        entry(&mut f, 0x0110, 2, model.len() as u32, at(model_at));
        let o = orientation.to_le_bytes();
        entry(&mut f, 0x0112, 3, 1, [o[0], o[1], 0, 0]);
        entry(&mut f, 0x8769, 4, 1, at(exif_at));
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&make);
        f.extend_from_slice(&model);
        assert_eq!(f.len(), exif_at);
        f.extend_from_slice(&1u16.to_le_bytes());
        entry(&mut f, 0x927C, 7, note.len() as u32, at(note_at));
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(f.len(), note_at);
        f.extend_from_slice(&note);
        f
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bin_factor_keeps_the_proxy_under_the_cap_at_a_valid_cfa_period() {
        // 200 MP Bayer (2×2), 64 MP cap → n = 2 (200 / 4 = 50 ≤ 64).
        assert_eq!(bin_factor(16000, 12500, 2, 64), 2);
        // 500 MP, 64 MP cap → n = 4 (500 / 16 = 31.25).
        assert_eq!(bin_factor(25000, 20000, 2, 64), 4);
        // X-Trans (6×6) at 200 MP: the smallest valid bin is a multiple of 6, so n = 6
        // (a 2×2 bin would misalign the pattern; see the module docs).
        assert_eq!(bin_factor(16000, 12500, 6, 64), 6);
        // A multiple-of-2 bin that already fits stays at the period (no over-reduction).
        assert_eq!(bin_factor(4000, 3000, 2, 64), 2);
        // Non-mosaic period 1: any integer n is valid.
        assert_eq!(bin_factor(16000, 12500, 1, 64), 2);
    }

    #[test]
    fn lcm_of_the_pattern_dims() {
        assert_eq!(lcm(2, 2), 2);
        assert_eq!(lcm(6, 6), 6);
        assert_eq!(lcm(2, 3), 6);
    }

    const ORIENTATIONS: [Orient; 8] = [
        Orient::Normal,
        Orient::HorizontalFlip,
        Orient::Rotate180,
        Orient::VerticalFlip,
        Orient::Transpose,
        Orient::Rotate90,
        Orient::Transverse,
        Orient::Rotate270,
    ];

    /// The Bayer RGGB and Fuji X-Trans patterns as `(width, colors)`.
    fn patterns() -> [(usize, Vec<u8>); 2] {
        let xtrans = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"
            .chars()
            .map(|c| "RGB".find(c).unwrap() as u8)
            .collect();
        [(2, vec![0, 1, 1, 2]), (6, xtrans)]
    }

    /// A develop of the crop `(x0, y0, w, h)` of an `fw`-wide sensor, with an identity
    /// white balance. `cfa` is the square sensor pattern (`None` for linear and mono).
    fn develop(
        kind: DevKind,
        cfa: Option<(usize, &[u8])>,
        fw: usize,
        (x0, y0, w, h): (usize, usize, usize, usize),
        orientation: Orient,
    ) -> Develop {
        let (ow, oh) = if orientation.transposes() {
            (h, w)
        } else {
            (w, h)
        };
        let cfa = cfa.map(|(n, flat)| {
            // The oriented pattern, built as `Develop::new` does.
            let colors = (0..n * n)
                .map(|i| {
                    let (sx, sy) = orientation.map(i % n, i / n, w, h);
                    flat[((y0 + sy) % n) * n + (x0 + sx) % n]
                })
                .collect();
            (Cfa::new(n as u32, n as u32, colors), flat.to_vec(), n, n)
        });
        Develop {
            fw,
            x0,
            y0,
            w,
            h,
            orientation,
            ow,
            oh,
            wb: [1.0; 3],
            cam: srgb_to_xyz(),
            as_shot: None,
            cfa,
            cpp: if kind == DevKind::LinearRgb { 3 } else { 1 },
            kind,
            blacklevel: vec![0.0],
            bl_w: 1,
            bl_h: 1,
            bl_cpp: 1,
            whitelevel: [1000.0; 3],
        }
    }

    /// Every proxy photosite averages photosites of the color its own pattern position has:
    /// a sensor with one value per color bins to a mosaic with those same values, for any
    /// orientation, crop phase and frame size that ends mid-block.
    #[test]
    fn binned_mosaic_keeps_each_color_plane() {
        const VALUE: [u16; 3] = [800, 400, 100];
        let (fw, fh) = (32usize, 28usize);
        for (n, flat) in patterns() {
            let data: Vec<u16> = (0..fw * fh)
                .map(|i| VALUE[flat[(i / fw % n) * n + i % fw % n] as usize])
                .collect();
            for orientation in ORIENTATIONS {
                // Odd origin; 27 × 21 is not a multiple of either bin.
                let dev = develop(
                    DevKind::Cfa,
                    Some((n, &flat)),
                    fw,
                    (3, 1, 27, 21),
                    orientation,
                );
                for bin in [n, 2 * n] {
                    let (SourcePixels::Mosaic(m), _, size) =
                        dev.binned(DevData::U16(&data), bin as u32).unwrap()
                    else {
                        panic!("a CFA sensor bins to a mosaic");
                    };
                    assert_eq!(m.cfa, *dev.cfa());
                    for y in 0..size.h {
                        for x in 0..size.w {
                            let c = m.cfa.color_at(x, y) as usize;
                            let got = m.data[(y * size.w + x) as usize];
                            assert!(
                                (got - VALUE[c] as f32 / 1000.0).abs() < 1e-6,
                                "{n}×{n} {orientation:?} bin {bin} at {x},{y} (color {c}): {got}"
                            );
                        }
                    }
                }
            }
        }
    }

    /// The export's per-tile development is bit-identical to the uncapped decode, for every
    /// layout and orientation, with an odd crop and a black level pattern.
    #[test]
    fn full_res_tiles_equal_the_developed_source() {
        let (fw, fh) = (9usize, 7usize);
        let data: Vec<u16> = (0..fw * fh * 3)
            .map(|i| (i * 1013 % 65536) as u16)
            .collect();
        for (kind, cfa) in [
            (DevKind::Cfa, Some((2, [0, 1, 1, 2].as_slice()))),
            (DevKind::LinearRgb, None),
            (DevKind::Mono, None),
        ] {
            for orientation in ORIENTATIONS {
                let mut dev = develop(kind, cfa, fw, (1, 1, 6, 4), orientation);
                dev.blacklevel = [64.0, 80.0, 96.0, 112.0]
                    .iter()
                    .flat_map(|&v| [v, v + 1.0, v + 2.0])
                    .collect();
                (dev.bl_w, dev.bl_h, dev.bl_cpp) = (2, 2, 3);
                dev.wb = [2.0, 1.0, 1.5];
                dev.whitelevel = [60000.0, 62000.0, 64000.0];
                let want: Vec<[f32; 4]> = match dev.pixels(DevData::U16(&data)).unwrap().0 {
                    SourcePixels::Mosaic(m) => m.data.iter().map(|&v| [v, 0.0, 0.0, 1.0]).collect(),
                    SourcePixels::Rgb(d) => d,
                };
                let (ow, oh) = (dev.ow, dev.oh);
                let full = FullRes {
                    dev,
                    data: RawImageData::Integer(data.clone()),
                };
                // A tile that starts inside the frame.
                let tile = full.texels(1..ow, 2..oh);
                let expected: Vec<[f32; 4]> = (2..oh)
                    .flat_map(|y| want[y * ow + 1..(y + 1) * ow].iter().copied())
                    .collect();
                assert_eq!(tile, expected, "{kind:?} {orientation:?}");
            }
        }
    }

    #[test]
    fn over_cap_is_a_strict_limit_that_zero_disables() {
        assert!(!over_cap(8000, 8000, 64));
        assert!(over_cap(8001, 8000, 64));
        assert!(!over_cap(u32::MAX, u32::MAX, 0));
    }

    #[test]
    fn quick_bin_factor_picks_valid_cfa_multiples() {
        // 50 MP Bayer (period 2) -> bin 4 (2048×1536, 16× fewer pixels).
        assert_eq!(quick_bin_factor(Size::new(8192, 6144), 2), Some(4));
        // 24 MP Bayer -> bin 2 (3000×2000).
        assert_eq!(quick_bin_factor(Size::new(6000, 4000), 2), Some(2));
        // 12 MP Bayer -> bin 2 (2000×1500).
        assert_eq!(quick_bin_factor(Size::new(4000, 3000), 2), Some(2));
        // Small photo -> skipped.
        assert_eq!(quick_bin_factor(Size::new(1800, 900), 2), None);
        // 50 MP X-Trans (period 6) -> bin 6 (1366×1024).
        assert_eq!(quick_bin_factor(Size::new(8192, 6144), 6), Some(6));
    }

    #[test]
    fn bin_source_image_matches_develop_binned_on_cfa_and_rgb() {
        for (n, flat) in patterns() {
            // Non-multiple dimensions to exercise both the fast interior path and the
            // sliding border `cfa_window`.
            let (w, h) = (n * 5 + 1, n * 4 + 1);
            let dev = develop(
                DevKind::Cfa,
                Some((n, &flat)),
                w,
                (0, 0, w, h),
                Orient::Normal,
            );
            let raw: Vec<u16> = (0..w * h)
                .map(|i| ((i * 257 + 100) % 65535) as u16)
                .collect();
            let bin = (n as u32) * 2;
            let (want_px, _, want_sz) = dev.binned(DevData::U16(&raw), bin).unwrap();
            let full = dev
                .source(DevData::U16(&raw), SourceId("s".into()), 1)
                .unwrap();
            let got = bin_source_image(&full, bin);
            assert_eq!(got.size, want_sz);
            assert_eq!(got.proxy_bin_factor(), bin);
            let (SourcePixels::Mosaic(gm), SourcePixels::Mosaic(wm)) = (&got.pixels, &want_px)
            else {
                panic!("expected mosaic");
            };
            assert_eq!(gm.data.len(), wm.data.len());
            for (i, (a, b)) in gm.data.iter().zip(&wm.data).enumerate() {
                assert!((a - b).abs() < 1e-5, "{n}×{n} idx {i}: {a} vs {b}");
            }
        }
        // RGB source: box-averaged and bin factor preserved.
        let rgb: Vec<[f32; 4]> = (0..12 * 8)
            .map(|i| [i as f32 / 96.0, 0.5, 0.25, 1.0])
            .collect();
        let src = SourceImage::new(
            SourceId("rgb".into()),
            42,
            Size::new(12, 8),
            Primaries::REC709,
            SourcePixels::Rgb(rgb),
        );
        let binned = bin_source_image(&src, 2);
        assert_eq!(binned.size, Size::new(6, 4));
        assert_eq!(binned.proxy_bin_factor(), 2);
    }

    /// Builds a minimal DNG with an optional embedded JPEG preview SubIFD (NewSubFileType=1).
    fn synthetic_dng(
        w: u32,
        h: u32,
        orientation: u16,
        preview: Option<(u32, u32, &[u8])>,
    ) -> Vec<u8> {
        synthetic_dng_with(w, h, orientation, preview, Vec::new())
    }

    /// [`synthetic_dng`] with extra root IFD tags `(tag, type, count, little-endian value)`.
    fn synthetic_dng_with(
        w: u32,
        h: u32,
        orientation: u16,
        preview: Option<(u32, u32, &[u8])>,
        extra: Vec<(u16, u16, u32, Vec<u8>)>,
    ) -> Vec<u8> {
        let short = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
        let long = |v: u32| v.to_le_bytes().to_vec();
        let raw_pixels = vec![30000u16; (w * h) as usize];

        let mut root_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
            (254, 4, 1, long(0)), // NewSubFileType: full-res raw
            (256, 4, 1, long(w)),
            (257, 4, 1, long(h)),
            (258, 3, 1, short(&[16])),
            (259, 3, 1, short(&[1])),     // Compression: none
            (262, 3, 1, short(&[32803])), // CFA
            (273, 4, 1, long(0)),         // StripOffsets (patched)
            (274, 3, 1, short(&[orientation])),
            (277, 3, 1, short(&[1])),
            (278, 4, 1, long(h)),
            (279, 4, 1, long(w * h * 2)),
            (284, 3, 1, short(&[1])),
            (33421, 3, 2, short(&[2, 2])),
            (33422, 1, 4, vec![0, 1, 1, 2]),
            (50706, 1, 4, vec![1, 4, 0, 0]),
            (50714, 3, 1, short(&[64])),
            (50717, 4, 1, long(65535)),
        ];
        if preview.is_some() {
            root_tags.push((330, 4, 1, long(0))); // SubIFDs (patched)
        }
        root_tags.extend(extra);
        root_tags.sort_by_key(|t| t.0);

        let root_ifd_len = 2 + root_tags.len() * 12 + 4;
        let root_extra_at = 8 + root_ifd_len;
        let root_extra_len: usize = root_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
        let raw_data_at = root_extra_at + root_extra_len;
        let after_raw = raw_data_at + raw_pixels.len() * 2;
        root_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(raw_data_at as u32);
        if preview.is_some() {
            root_tags.iter_mut().find(|t| t.0 == 330).unwrap().3 = long(after_raw as u32);
        }

        let mut out = Vec::new();
        out.extend_from_slice(b"II");
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        let write_ifd =
            |out: &mut Vec<u8>, tags: Vec<(u16, u16, u32, Vec<u8>)>, extra_base: usize| {
                let mut extra = Vec::new();
                out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
                for (tag, ty, count, mut val) in tags {
                    out.extend_from_slice(&tag.to_le_bytes());
                    out.extend_from_slice(&ty.to_le_bytes());
                    out.extend_from_slice(&count.to_le_bytes());
                    if val.len() > 4 {
                        out.extend_from_slice(&((extra_base + extra.len()) as u32).to_le_bytes());
                        extra.append(&mut val);
                    } else {
                        val.resize(4, 0);
                        out.extend_from_slice(&val);
                    }
                }
                out.extend_from_slice(&0u32.to_le_bytes());
                out.append(&mut extra);
            };
        write_ifd(&mut out, root_tags, root_extra_at);
        assert_eq!(out.len(), raw_data_at);
        for p in raw_pixels {
            out.extend_from_slice(&p.to_le_bytes());
        }
        if let Some((pw, ph, jpeg)) = preview {
            let mut sub_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
                (254, 4, 1, long(1)), // NewSubFileType: reduced-res preview
                (256, 4, 1, long(pw)),
                (257, 4, 1, long(ph)),
                (258, 3, 3, short(&[8, 8, 8])),
                (259, 3, 1, short(&[7])), // Compression: JPEG
                (262, 3, 1, short(&[6])), // YCbCr
                (273, 4, 1, long(0)),     // StripOffsets (patched)
                (277, 3, 1, short(&[3])),
                (278, 4, 1, long(ph)),
                (279, 4, 1, long(jpeg.len() as u32)),
                (284, 3, 1, short(&[1])),
            ];
            sub_tags.sort_by_key(|t| t.0);
            let sub_ifd_len = 2 + sub_tags.len() * 12 + 4;
            let sub_extra_at = after_raw + sub_ifd_len;
            let sub_extra_len: usize = sub_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
            let jpeg_at = sub_extra_at + sub_extra_len;
            sub_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(jpeg_at as u32);
            write_ifd(&mut out, sub_tags, sub_extra_at);
            assert_eq!(out.len(), jpeg_at);
            out.extend_from_slice(jpeg);
        }
        out
    }

    /// Non-DNG raws: rawler leaves the decoded orientation Normal (or Unknown), so the EXIF
    /// orientation decides; a decoded one other than Normal (DNG) wins.
    #[test]
    fn a_raw_takes_its_exif_orientation_when_the_decoder_has_none() {
        use Orientation::*;
        for (code, want) in [(1, Normal), (3, Rotate180), (6, Rotate90), (8, Rotate270)] {
            assert_eq!(resolve_orientation(Some(Normal), || Some(code)), Some(want));
            assert_eq!(
                resolve_orientation(Some(Unknown), || Some(code)),
                Some(want)
            );
            assert_eq!(resolve_orientation(None, || Some(code)), Some(want));
        }
        assert_eq!(
            resolve_orientation(Some(Rotate90), || Some(1)),
            Some(Rotate90)
        );
        assert_eq!(resolve_orientation(Some(Normal), || None), Some(Normal));
        assert_eq!(resolve_orientation(Some(Normal), || Some(0)), Some(Normal));
        assert_eq!(resolve_orientation(None, || None), None);
    }

    /// The smallest-sufficient preview is turned like the largest, in every orientation,
    /// and falls back to the largest when none is big enough.
    #[test]
    fn embedded_preview_at_least_is_upright_and_falls_back_to_the_largest() {
        let img = image::RgbImage::from_fn(64, 32, |x, y| {
            if x < 32 && y < 16 {
                image::Rgb([240, 20, 20])
            } else {
                image::Rgb([20, 40, 220])
            }
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&img)
            .unwrap();
        // Where the red top-left quadrant lands: (right, bottom).
        for (o, red_at) in [
            (1u16, (false, false)),
            (3, (true, true)),
            (6, (true, false)),
            (8, (false, true)),
        ] {
            let dng = Arc::new(synthetic_dng(64, 32, o, Some((64, 32, &jpeg))));
            // 32 decodes the 64 px preview at half scale.
            for (min_px, long) in [(32, 32), (64, 64), (100_000, 64)] {
                let (size, rgba) = embedded_preview_at_least(dng.clone(), min_px)
                    .unwrap()
                    .expect("a preview");
                let (w, h) = (size.w, size.h);
                assert_eq!(
                    (w, h),
                    if matches!(o, 6 | 8) {
                        (long / 2, long)
                    } else {
                        (long, long / 2)
                    }
                );
                let px = |x: u32, y: u32| &rgba[((y * w + x) * 4) as usize..][..3];
                let x = if red_at.0 { w - 4 } else { 3 };
                let y = if red_at.1 { h - 4 } else { 3 };
                assert!(px(x, y)[0] > 180 && px(x, y)[2] < 80, "o {o}, min {min_px}");
            }
        }
        assert!(
            embedded_preview_at_least(Arc::new(b"not a raw".to_vec()), 1)
                .unwrap()
                .is_none()
        );
    }

    /// A JPEG of `w × h` whose top-left quadrant is red and the rest blue.
    fn quadrant_jpeg(w: u32, h: u32) -> Vec<u8> {
        let img = image::RgbImage::from_fn(w, h, |x, y| {
            if x < w / 2 && y < h / 2 {
                image::Rgb([240, 20, 20])
            } else {
                image::Rgb([20, 40, 220])
            }
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&img)
            .unwrap();
        jpeg
    }

    /// A raw whose decoder extracts no embedded image (rawler's ORF decoder) still gives the
    /// JPEGs it embeds: the smallest big enough, else the largest, turned by its orientation.
    #[test]
    fn embedded_jpegs_rawler_does_not_extract_are_found_and_turned() {
        let thumb = quadrant_jpeg(16, 12);
        let preview = quadrant_jpeg(64, 32);
        for (o, red_at) in [
            (1u16, (false, false)),
            (3, (true, true)),
            (6, (true, false)),
            (8, (false, true)),
        ] {
            let orf = Arc::new(test_files::orf(o, &[&thumb, &preview]));
            assert!(
                rawler::get_decoder(&RawSource::new_from_shared_vec(orf.clone())).is_ok(),
                "rawler takes the synthetic ORF"
            );
            // The smallest big enough, at the smallest DCT scale still big enough (64 at 1/2
            // for 17..=32), else the largest.
            for (min_px, long) in [(16, 16), (17, 32), (33, 64), (100_000, 64)] {
                let (size, rgba) = embedded_preview_at_least(orf.clone(), min_px)
                    .unwrap()
                    .unwrap_or_else(|| panic!("o {o}, min {min_px}: no preview"));
                let (w, h) = (size.w, size.h);
                assert_eq!(w.max(h), long, "o {o}, min {min_px}");
                assert_eq!(w > h, !matches!(o, 6 | 8), "o {o}, min {min_px}: turned");
                let px = |x: u32, y: u32| &rgba[((y * w + x) * 4) as usize..][..3];
                let x = if red_at.0 { w - 2 } else { 1 };
                let y = if red_at.1 { h - 2 } else { 1 };
                assert!(px(x, y)[0] > 150 && px(x, y)[2] < 100, "o {o}, min {min_px}");
            }
        }
        // Nothing embedded: still none.
        let bare = Arc::new(test_files::orf(1, &[]));
        assert!(embedded_preview_at_least(bare, 1).unwrap().is_none());
    }

    /// A minimal DNG whose IFD0 is a `w × h` uncompressed RGB thumbnail of `rgb` (what rawler's
    /// DNG decoder extracts), followed by `jpegs` (which only the JPEG scan finds).
    fn dng_with_thumbnail(w: u32, h: u32, rgb: [u8; 3], jpegs: &[&[u8]]) -> Vec<u8> {
        let n = 12u16;
        let px_at = 8 + 2 + n as usize * 12 + 4;
        let px_len = (w * h * 3) as usize;
        let mut f = b"II*\0".to_vec();
        f.extend_from_slice(&8u32.to_le_bytes());
        f.extend_from_slice(&n.to_le_bytes());
        let mut entry = |tag: u16, typ: u16, value: u32| {
            f.extend_from_slice(&tag.to_le_bytes());
            f.extend_from_slice(&typ.to_le_bytes());
            let count = if tag == 50706 { 4u32 } else { 1 };
            f.extend_from_slice(&count.to_le_bytes());
            f.extend_from_slice(&value.to_le_bytes());
        };
        let (short, long) = (3, 4);
        entry(254, long, 1); // NewSubFileType: a reduced image
        entry(256, long, w);
        entry(257, long, h);
        entry(258, short, 8);
        entry(259, short, 1);
        entry(262, short, 2);
        entry(273, long, px_at as u32);
        entry(274, short, 1);
        entry(277, short, 3);
        entry(278, long, h);
        entry(279, long, px_len as u32);
        entry(50706, 1, u32::from_le_bytes([1, 4, 0, 0])); // DNGVersion
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(f.len(), px_at);
        f.extend(std::iter::repeat_n(rgb, (w * h) as usize).flatten());
        for j in jpegs {
            f.extend_from_slice(j);
        }
        f
    }

    /// Only an embedded JPEG that can win is decoded, and once (review finding 1): the editor's
    /// `u32::MAX` takes rawler's image without decoding an equal JPEG, a larger JPEG is decoded
    /// once, and a thumbnail decodes only the smallest JPEG big enough, scaled down.
    #[test]
    fn only_an_embedded_jpeg_that_wins_is_decoded() {
        let green = [20, 200, 20];
        let decodes = |bytes: &Arc<Vec<u8>>, min_px: u32| {
            JPEG_DECODES.with(|n| n.set(0));
            let (size, rgba) = embedded_preview_at_least(bytes.clone(), min_px)
                .unwrap()
                .expect("a preview");
            let red = rgba[(size.w as usize + 1) * 4] > 150;
            (JPEG_DECODES.with(|n| n.get()), size.w, size.h, red)
        };
        let same = Arc::new(dng_with_thumbnail(40, 20, green, &[&quadrant_jpeg(40, 20)]));
        assert!(rawler::get_decoder(&RawSource::new_from_shared_vec(same.clone())).is_ok());
        assert_eq!(decodes(&same, u32::MAX), (0, 40, 20, false), "rawler's, no decode");
        let more = Arc::new(dng_with_thumbnail(
            40,
            20,
            green,
            &[&quadrant_jpeg(16, 8), &quadrant_jpeg(80, 40)],
        ));
        assert_eq!(decodes(&more, u32::MAX), (1, 80, 40, true), "the larger JPEG");
        assert_eq!(decodes(&more, 10), (1, 16, 8, true), "the smallest big enough");
        assert_eq!(decodes(&more, 30), (1, 40, 20, true), "80 at 1/2 scale");
    }

    /// The embedded image the previous version picked (rawler's kinds, smallest first, the
    /// first big enough), for comparison: its size, unturned.
    fn rawler_preview_at_least(bytes: &Arc<Vec<u8>>, min_px: u32) -> Option<(u32, u32)> {
        let src = RawSource::new_from_shared_vec(bytes.clone());
        let decoder = rawler::get_decoder(&src).ok()?;
        let params = RawDecodeParams::default();
        let mut best: Option<(u32, u32)> = None;
        for kind in 0..3 {
            let img = match kind {
                0 => decoder.thumbnail_image(&src, &params),
                1 => decoder.preview_image(&src, &params),
                _ => decoder.full_image(&src, &params),
            };
            let Ok(Some(img)) = img else { continue };
            let size = (img.width(), img.height());
            if best.is_none_or(|b| size.0.max(size.1) > b.0.max(b.1)) {
                best = Some(size);
            }
            if size.0.max(size.1) >= min_px {
                return Some(size);
            }
        }
        best
    }

    /// Real DNGs (from raw.pixls.us, kept outside the repository in
    /// `~/.cache/prism-samples/dng-r6`; skipped without them): a thumbnail of each decodes one
    /// embedded image, the smallest big enough at a reduced DCT scale (else the largest), and
    /// none when the file embeds none (Samsung's, OnePlus's: the app develops those). Prints
    /// the previous version's pick and this one's, with times (`--nocapture`).
    #[test]
    fn sample_dngs_decode_the_smallest_preview_big_enough() {
        let Some(home) = std::env::var_os("HOME") else {
            return;
        };
        let dir = std::path::Path::new(&home).join(".cache/prism-samples/dng-r6");
        let Ok(entries) = std::fs::read_dir(&dir) else {
            eprintln!("no sample DNGs in {}: skipped", dir.display());
            return;
        };
        let mut files: Vec<_> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "dng"))
            .collect();
        files.sort();
        for path in files {
            let name = path.file_name().unwrap().to_string_lossy().into_owned();
            let bytes = Arc::new(std::fs::read(&path).unwrap());
            let jpegs = embedded_jpegs(&bytes);
            for min_px in [512, 1024, 2048] {
                let t = std::time::Instant::now();
                let before = rawler_preview_at_least(&bytes, min_px);
                let before_t = t.elapsed();
                JPEG_DECODES.with(|n| n.set(0));
                let t = std::time::Instant::now();
                let after = embedded_preview_at_least(bytes.clone(), min_px).unwrap();
                let after_t = t.elapsed();
                let decodes = JPEG_DECODES.with(|n| n.get());
                let mb = |(w, h): (u32, u32)| (w * h * 4) as f32 / 1e6;
                let (size, rgba) = match after {
                    Some((s, px)) => ((s.w, s.h), px),
                    None => {
                        eprintln!("{name} @{min_px}: none (before {before:?})");
                        assert!(before.is_none(), "{name}: rawler extracts one");
                        assert!(jpegs.is_empty(), "{name}: a JPEG not taken");
                        continue;
                    }
                };
                let mean = rgba.chunks(4).map(|p| p[1] as u64).sum::<u64>() / (rgba.len() / 4) as u64;
                eprintln!(
                    "{name} @{min_px}: before {before:?} {before_t:.0?} {:.1} MB; \
                     after {size:?} {after_t:.0?} {:.1} MB, {decodes} JPEG decode(s), mean G {mean}",
                    before.map_or(0.0, mb),
                    mb(size),
                );
                assert!(decodes <= 1, "{name}: one decode at most");
                assert!(mean > 40, "{name}: a picture, not sensor data or a mask");
                let long = size.0.max(size.1);
                let biggest = jpegs.last().map_or(0, |j| j.long);
                let rawler_long = before.map_or(0, |b| b.0.max(b.1));
                assert!(
                    long >= min_px || long >= biggest.max(rawler_long),
                    "{name} @{min_px}: big enough, else the largest ({long})"
                );
            }
        }
    }

    /// The JPEG walk reads frame sizes from headers and skips what isn't a JPEG to show.
    #[test]
    fn jpeg_size_reads_the_frame_header_and_rejects_the_rest() {
        let j = quadrant_jpeg(40, 24);
        assert_eq!(jpeg_size(&j), Some((40, 24)));
        assert_eq!(jpeg_size(&j[..20]), None, "cut off before its frame");
        assert_eq!(jpeg_size(b"\xFF\xD8\xFF\xE0\x00"), None);
        assert_eq!(jpeg_size(b"not a jpeg"), None);
        // A lossless JPEG (SOF3, as raws store sensor data) is not an image to show.
        let lossless = [0xFF, 0xD8, 0xFF, 0xC3, 0, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0];
        assert_eq!(jpeg_size(&lossless), None);
        // Nor a greyscale one (an iPhone ProRAW's semantic maps).
        let mut grey = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut grey)
            .encode_image(&image::GrayImage::new(40, 24))
            .unwrap();
        assert_eq!(jpeg_size(&grey), None);
    }

    #[test]
    fn embedded_preview_extracts_with_orientation_and_handles_missing() {
        // Build a 64×32 JPEG whose top-left quadrant is bright red and bottom-right is blue,
        // embedded in a DNG with Orientation = 6 (Rotate90 CW -> 32×64, red moves to top-right).
        let img = image::RgbImage::from_fn(64, 32, |x, y| {
            if x < 32 && y < 16 {
                image::Rgb([240, 20, 20])
            } else {
                image::Rgb([20, 40, 220])
            }
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 95)
            .encode_image(&img)
            .unwrap();

        let dng_with_prev = Arc::new(synthetic_dng(64, 32, 6, Some((64, 32, &jpeg))));
        let (size, rgba) = embedded_preview(dng_with_prev)
            .unwrap()
            .expect("embedded preview extracted");
        // Orientation 6 swaps 64×32 -> 32×64.
        assert_eq!(size, Size::new(32, 64));
        assert_eq!(rgba.len(), (32 * 64 * 4) as usize);
        // After 90° CW rotation, top-left (x=4, y=4) of source moves to top-right (x=27, y=4).
        let tr = ((4 * 32 + 27) * 4) as usize;
        assert!(
            rgba[tr] > 180 && rgba[tr + 2] < 80,
            "top-right should be red after Rotate90: {:?}",
            &rgba[tr..tr + 4]
        );
        // Bottom-left was unrotated bottom-left -> now top-left (x=4, y=4), which should be blue.
        let tl = ((4 * 32 + 4) * 4) as usize;
        assert!(
            rgba[tl + 2] > 150 && rgba[tl] < 80,
            "top-left should be blue after Rotate90: {:?}",
            &rgba[tl..tl + 4]
        );

        // DNG without embedded preview -> clean Ok(None).
        let dng_no_prev = Arc::new(synthetic_dng(64, 32, 1, None));
        assert!(embedded_preview(dng_no_prev).unwrap().is_none());

        // Non-RAW bytes -> clean Ok(None).
        assert!(
            embedded_preview(Arc::new(b"not a raw".to_vec()))
                .unwrap()
                .is_none()
        );

        // Optional real RAW sample check when PRISM_RAW_SAMPLES is set.
        if let Ok(dir) = std::env::var("PRISM_RAW_SAMPLES") {
            let mut found = 0usize;
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                let bytes = Arc::new(std::fs::read(&path).unwrap());
                if let Ok(Some((sz, px))) = embedded_preview(bytes) {
                    assert!(sz.w > 0 && sz.h > 0 && px.len() == (sz.w * sz.h * 4) as usize);
                    found += 1;
                }
            }
            assert!(found > 0, "expected at least one embedded preview in {dir}");
        }
    }

    /// A DNG's camera/lens tags and OpcodeList2 GainMaps reach the decoded source (with
    /// the frame rotated by the file's orientation), and its quick binned copy keeps them.
    #[test]
    fn dng_lens_info_and_gain_maps_are_decoded() {
        let ascii = |s: &str| {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            (b.len() as u32, b)
        };
        let rational = |n: u32, d: u32| [n.to_le_bytes(), d.to_le_bytes()].concat();
        // One map per Bayer site; site (x, y) has the constant gain 1 + site / 10, and the
        // R site (0, 0) also ramps from 1 at the left edge to 2 at the right.
        let mut ops = Vec::new();
        for site in 0..4u32 {
            let g = 1.0 + site as f32 / 10.0;
            let gains = if site == 0 { [1.0f32, 2.0] } else { [g, g] };
            ops.push((
                crate::dng::GAIN_MAP_ID,
                crate::dng::tests::gain_map_params(
                    [site / 2, site % 2, 16, 24],
                    [0, 1],
                    [2, 2],
                    [1, 2],
                    [1.0, 1.0 - 1.0 / 24.0],
                    [0.5, 0.5 / 24.0],
                    1,
                    &gains,
                ),
            ));
        }
        let list = crate::dng::tests::opcode_list(&ops);
        let (make_n, make) = ascii("Google");
        let (model_n, model) = ascii("Pixel 9");
        let (lens_n, lens) = ascii("Pixel 9 back camera 6.9mm f/1.68");
        let bytes = synthetic_dng_with(
            24,
            16,
            6, // Rotate90: the frame is 16 × 24
            None,
            vec![
                (271, 2, make_n, make),
                (272, 2, model_n, model),
                (33437, 5, 1, rational(168, 100)),
                (37386, 5, 1, rational(690, 100)),
                (41989, 3, 1, 24u16.to_le_bytes().to_vec()), // 35 mm equivalent focal
                (42036, 2, lens_n, lens),
                (51009, 7, list.len() as u32, list),
            ],
        );
        let img = decode(SourceId("dng".into()), 1, Arc::new(bytes))
            .unwrap()
            .unwrap();
        assert_eq!(img.size, Size::new(16, 24));
        let lens = img.lens.as_ref().expect("lens info");
        assert_eq!(lens.camera_make, "Google");
        assert!(
            lens.camera_model.contains("Pixel 9"),
            "{}",
            lens.camera_model
        );
        assert_eq!(lens.lens_model, "Pixel 9 back camera 6.9mm f/1.68");
        assert!((lens.focal_length.unwrap() - 6.9).abs() < 1e-4);
        assert!((lens.f_number.unwrap() - 1.68).abs() < 1e-4);
        assert!((lens.crop_factor.unwrap() - 24.0 / 6.9).abs() < 1e-4);

        let gm = img.shading.as_ref().expect("gain map");
        assert_eq!(gm.period, [2, 2]);
        let SourcePixels::Mosaic(m) = &img.pixels else {
            panic!("CFA source")
        };
        // Rotate90 maps frame (x, y) to sensor (y, h - 1 - x): the sensor's left-to-right R
        // ramp runs top to bottom in the frame, and every other site keeps its constant.
        for y in 0..24 {
            for x in 0..16 {
                let (sx, sy) = Orient::Rotate90.map(x, y, 24, 16);
                let site = (sy % 2) * 2 + sx % 2;
                let want = if site == 0 {
                    1.0 + (sx as f32 + 0.5 - 0.5) / 23.0
                } else {
                    1.0 + site as f32 / 10.0
                };
                let got = gm.gain_at(x as u32, y as u32, img.size);
                assert!((got - want).abs() < 1e-4, "({x},{y}): {got} vs {want}");
                // The R site of the frame's CFA is the one carrying the ramp.
                assert_eq!(m.cfa.color_at(x as u32, y as u32) == 0, site == 0);
            }
        }
        let binned = bin_source_image(&img, 2);
        assert_eq!(binned.lens, img.lens);
        assert_eq!(binned.shading, img.shading);
    }

    /// A pincushion-correcting DNG warp (which reaches past the captured frame as written)
    /// is normalised to fill the frame: no edge pixel of the default view is blank.
    #[test]
    fn dng_pincushion_warps_leave_no_blank_edges() {
        let warp =
            crate::dng::tests::rectilinear_params(&[[1.0, 0.08, 0.0, 0.0, 0.0, 0.0]], [0.5, 0.5]);
        let list = crate::dng::tests::opcode_list(&[(crate::dng::WARP_RECTILINEAR_ID, warp)]);
        let bytes = synthetic_dng_with(24, 16, 6, None, vec![(51022, 7, list.len() as u32, list)]);
        let img = decode(SourceId("dng-pincushion".into()), 2, Arc::new(bytes))
            .unwrap()
            .unwrap();
        let w = img.lens_warp.as_ref().expect("lens warp");
        let size = [img.size.w as f32, img.size.h as f32];
        assert!(w.ratio(1, 1.0) > w.ratio(1, 0.0), "pincushion correction");
        for x in 0..img.size.w {
            for y in [0, img.size.h - 1] {
                assert!(
                    w.covers(size, [x as f32 + 0.5, y as f32 + 0.5]),
                    "({x}, {y})"
                );
            }
        }
        for y in 0..img.size.h {
            for x in [0, img.size.w - 1] {
                assert!(
                    w.covers(size, [x as f32 + 0.5, y as f32 + 0.5]),
                    "({x}, {y})"
                );
            }
        }
    }

    /// A DNG's OpcodeList3 warp becomes the source's lens warp over the oriented frame, and
    /// its FixVignetteRadial joins the shading gains.
    #[test]
    fn dng_warp_and_radial_vignetting_are_decoded() {
        let warp = crate::dng::tests::rectilinear_params(
            &[
                [0.97, 0.03, 0.0, 0.0, 0.0, 0.0],
                [0.96, 0.03, 0.0, 0.0, 0.0, 0.0],
                [0.95, 0.03, 0.0, 0.0, 0.0, 0.0],
            ],
            [0.5, 0.5],
        );
        let vignette: Vec<u8> = [0.5f64, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let list = crate::dng::tests::opcode_list(&[
            (crate::dng::WARP_RECTILINEAR_ID, warp),
            (crate::dng::FIX_VIGNETTE_RADIAL_ID, vignette),
        ]);
        let bytes = synthetic_dng_with(24, 16, 6, None, vec![(51022, 7, list.len() as u32, list)]);
        let img = decode(SourceId("dng-warp".into()), 2, Arc::new(bytes))
            .unwrap()
            .unwrap();
        let w = img.lens_warp.as_ref().expect("lens warp");
        assert!((w.centre[0] - 0.5).abs() < 1e-6 && (w.centre[1] - 0.5).abs() < 1e-6);
        // Our radius 1 is the frame corner (12, 8 from the centre), the spec's the corner
        // pixel's centre (11.5, 7.5).
        let r2 = (12f32.powi(2) + 8f32.powi(2)) / (11.5f32.powi(2) + 7.5f32.powi(2));
        let want = 0.96 + 0.03 * r2;
        // Normalised to fill the frame: green relative to its centre ratio (0.96) follows
        // the spec, and the largest ratio on the edge (red, at the corner) is 1.
        let rel = w.ratio(1, 1.0) / w.ratio(1, 0.0);
        assert!((rel - want / 0.96).abs() < 1e-4, "{rel}");
        assert!(w.ratio(0, 1.0) > w.ratio(2, 1.0));
        assert!((w.ratio(0, 1.0) - 1.0).abs() < 1e-4, "{}", w.ratio(0, 1.0));
        let gm = img.shading.as_ref().expect("radial gains");
        assert_eq!(gm.period, [1, 1]);
        assert!(gm.gain_at(0, 0, img.size) > 1.3);
        let binned = bin_source_image(&img, 2);
        assert_eq!(binned.lens_warp, img.lens_warp);
    }

    /// A binned copy keeps file shading only when the map picks its grid by colour alone.
    #[test]
    fn binned_sources_keep_only_shading_whose_period_divides_the_cfa() {
        use crate::io::GainGrid;
        let grid = GainGrid {
            points: [1, 1],
            origin: [0.5, 0.5],
            spacing: [1.0, 1.0],
            gains: vec![1.5],
        };
        let map = |period: [u32; 2]| GainMap {
            period,
            grids: vec![grid.clone(); (period[0] * period[1]) as usize],
        };
        let source = |g: GainMap| {
            let mut img = SourceImage::new(
                SourceId("bin".into()),
                1,
                Size::new(16, 16),
                Primaries::REC709,
                SourcePixels::Mosaic(Mosaic {
                    cfa: Cfa::bayer("RGGB"),
                    data: vec![0.5; 256],
                    wb: [1.0; 3],
                    cam_to_xyz: Primaries::REC709.to_xyz(),
                }),
            );
            img.shading = Some(Arc::new(g));
            img
        };
        for (period, kept) in [
            ([1, 1], true),
            ([2, 2], true),
            ([3, 1], false),
            ([4, 4], false),
        ] {
            let binned = bin_source_image(&source(map(period)), 2);
            assert_eq!(binned.shading.is_some(), kept, "period {period:?}");
        }
    }
}
