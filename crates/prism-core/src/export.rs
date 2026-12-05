//! Export files: what an export renders ([`ExportSize`], [`ExportSpace`], [`Sharpening`]) and
//! how its pixels become a file ([`encode`]).
//!
//! An export is two steps. [`crate::Engine::export_image`] renders the edit at the export's size
//! and colour space (the record's [`crate::OutputTarget`]) and sharpens it for its medium; then
//! [`encode`] writes the pixels in an [`ExportFormat`] with the colour space's ICC profile (or
//! CICP / an enum encoding where the format uses one) and, when given, the photo's EXIF. Between
//! the two the caller knows the final pixel size, which the EXIF it passes should state.
//!
//! The encoders: JPEG and PNG (the `image` crate), WebP (libwebp), TIFF (the `tiff` crate),
//! JPEG XL (Prism's own libjxl binding, `prism-jxl`) and AVIF (rav1e). HEIC is not here: on
//! Android the platform's HEVC encoder writes it from [`ExportImage`]'s 8-bit pixels.

use crate::color::{ColorSpace, IccParametric, Primaries, TransferFn};
use crate::engine::{EngineError, Result};
use crate::geom::Size;
use std::borrow::Cow;

/// The file format of an export.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Png8,
    Png16,
    /// Baseline JPEG, quality 1–100.
    Jpeg { quality: u8 },
    /// WebP (always 8-bit): lossy at quality 0–100, or lossless (`None`).
    WebP { quality: Option<u8> },
    Tiff8,
    /// 16-bit TIFF, Deflate-compressed like the 8-bit one.
    Tiff16,
    /// JPEG XL: lossy at quality 0–100, or lossless (`None`); 8- or 16-bit samples.
    Jxl { quality: Option<u8>, sixteen_bit: bool },
    /// AVIF (lossy, 4:4:4) at quality 0–100, 10-bit when `ten_bit`, else 8-bit.
    Avif { quality: u8, ten_bit: bool },
}

impl ExportFormat {
    /// The sample depth [`crate::Engine::export_image`] should render for this format.
    pub fn depth(self) -> ExportDepth {
        match self {
            Self::Png16 | Self::Tiff16 => ExportDepth::Sixteen,
            Self::Jxl { sixteen_bit, .. } if sixteen_bit => ExportDepth::Sixteen,
            Self::Avif { ten_bit, .. } if ten_bit => ExportDepth::Sixteen,
            _ => ExportDepth::Eight,
        }
    }

    /// The file name extension, without the dot.
    pub fn extension(self) -> &'static str {
        match self {
            Self::Png8 | Self::Png16 => "png",
            Self::Jpeg { .. } => "jpg",
            Self::WebP { .. } => "webp",
            Self::Tiff8 | Self::Tiff16 => "tif",
            Self::Jxl { .. } => "jxl",
            Self::Avif { .. } => "avif",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Png8 | Self::Png16 => "image/png",
            Self::Jpeg { .. } => "image/jpeg",
            Self::WebP { .. } => "image/webp",
            Self::Tiff8 | Self::Tiff16 => "image/tiff",
            Self::Jxl { .. } => "image/jxl",
            Self::Avif { .. } => "image/avif",
        }
    }
}

/// Samples per channel of an [`ExportImage`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportDepth {
    Eight,
    Sixteen,
}

/// How large an export is. Never larger than the edit at full resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportSize {
    Original,
    /// The long edge in pixels; a smaller photo keeps its own size.
    LongEdge(u32),
}

/// The colour spaces an export offers, each an [`crate::OutputTarget`] space.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportSpace {
    Srgb,
    DisplayP3,
    /// ITU-R BT.2020 primaries with the BT.2020 (= BT.709) transfer curve, the curve the
    /// format's CICP code (and the ICC registry's BT.2020 profile) describe.
    Rec2020,
}

impl ExportSpace {
    pub fn color_space(self) -> ColorSpace {
        match self {
            Self::Srgb => ColorSpace::builtin("srgb").expect("built in"),
            Self::DisplayP3 => ColorSpace::builtin("display-p3").expect("built in"),
            Self::Rec2020 => ColorSpace::new(
                "Rec. 2020",
                Primaries::REC2020,
                TransferFn::Parametric(BT709_CURVE),
            ),
        }
    }
}

/// BT.709 / BT.2020's curve as an ICC type-3 parametric curve (signal → linear):
/// `((x + 0.099) / 1.099)^(1/0.45)` above 0.081, else `x / 4.5`.
pub const BT709_CURVE: IccParametric = IccParametric {
    function: 3,
    g: 1.0 / 0.45,
    a: 1.0 / 1.099,
    b: 0.099 / 1.099,
    c: 1.0 / 4.5,
    d: 0.081,
    e: 0.0,
    f: 0.0,
};

/// Output sharpening (as Lightroom's): for a medium, at an amount. Applied after resizing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sharpening {
    pub medium: SharpenMedium,
    pub amount: SharpenAmount,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharpenMedium {
    Screen,
    MattePaper,
    GlossyPaper,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharpenAmount {
    Low,
    Standard,
    High,
}

impl Sharpening {
    /// The unsharp mask: Gaussian sigma in output pixels and the amount (1.0 adds the full
    /// difference from the blur). Matte paper soaks up ink and needs the most; a screen shows
    /// every pixel and needs the least and finest.
    pub fn unsharp_mask(self) -> (f32, f32) {
        let (sigma, base) = match self.medium {
            SharpenMedium::Screen => (0.6, 0.5),
            SharpenMedium::GlossyPaper => (0.9, 0.6),
            SharpenMedium::MattePaper => (1.1, 0.9),
        };
        let k = match self.amount {
            SharpenAmount::Low => 0.6,
            SharpenAmount::Standard => 1.0,
            SharpenAmount::High => 1.5,
        };
        (sigma, base * k)
    }
}

/// Rendered export pixels: interleaved RGB, row by row.
#[derive(Clone, Debug, PartialEq)]
pub enum ExportPixels {
    Rgb8(Vec<u8>),
    Rgb16(Vec<u16>),
}

/// An export render ([`crate::Engine::export_image`]), encoded in `space`.
#[derive(Clone, Debug)]
pub struct ExportImage {
    pub size: Size,
    pub pixels: ExportPixels,
    pub space: ColorSpace,
}

impl ExportImage {
    /// The pixels at 8 bits: borrowed when they are 8-bit, else a copy (16-bit samples
    /// rounded).
    pub fn to_rgb8(&self) -> Cow<'_, [u8]> {
        match &self.pixels {
            ExportPixels::Rgb8(p) => Cow::Borrowed(p),
            ExportPixels::Rgb16(p) => p.iter().map(|&v| u16_to_u8(v)).collect(),
        }
    }

    /// The pixels at 16 bits: borrowed when they are 16-bit, else a copy (8-bit samples scaled
    /// by 257).
    pub fn to_rgb16(&self) -> Cow<'_, [u16]> {
        match &self.pixels {
            ExportPixels::Rgb8(p) => p.iter().map(|&v| v as u16 * 257).collect(),
            ExportPixels::Rgb16(p) => Cow::Borrowed(p),
        }
    }

    /// Drops the last column and/or row so both sides are even (what 4:2:0 encoders need).
    pub fn crop_even(&mut self) {
        let (w, h) = (self.size.w & !1, self.size.h & !1);
        if (w, h) == (self.size.w, self.size.h) {
            return;
        }
        fn crop<T: Copy>(p: &[T], sw: u32, w: u32, h: u32) -> Vec<T> {
            (0..h as usize)
                .flat_map(|y| {
                    let at = y * sw as usize * 3;
                    p[at..at + w as usize * 3].iter().copied()
                })
                .collect()
        }
        self.pixels = match &self.pixels {
            ExportPixels::Rgb8(p) => ExportPixels::Rgb8(crop(p, self.size.w, w, h)),
            ExportPixels::Rgb16(p) => ExportPixels::Rgb16(crop(p, self.size.w, w, h)),
        };
        self.size = Size::new(w, h);
    }

    /// Sharpens in place (see [`Sharpening`]).
    pub fn sharpen(&mut self, s: Sharpening) {
        let (sigma, amount) = s.unsharp_mask();
        let (w, h) = (self.size.w as usize, self.size.h as usize);
        match &mut self.pixels {
            ExportPixels::Rgb8(p) => unsharp(p, w, h, sigma, amount, 255.0),
            ExportPixels::Rgb16(p) => unsharp(p, w, h, sigma, amount, 65535.0),
        }
    }
}

fn u16_to_u8(v: u16) -> u8 {
    ((v as u32 * 255 + 32767) / 65535) as u8
}

/// A sample [`unsharp`] can work on.
trait Sample: Copy {
    fn get(self) -> f32;
    fn put(v: f32) -> Self;
}

impl Sample for u8 {
    fn get(self) -> f32 {
        self as f32
    }
    fn put(v: f32) -> Self {
        v.round().clamp(0.0, 255.0) as u8
    }
}

impl Sample for u16 {
    fn get(self) -> f32 {
        self as f32
    }
    fn put(v: f32) -> Self {
        v.round().clamp(0.0, 65535.0) as u16
    }
}

/// Unsharp mask on interleaved RGB, in place: `v + amount * (v - gaussian(v))`, edges clamped.
/// Rows are blurred horizontally into a ring of `2r + 1` rows as the vertical window needs
/// them, each before it is overwritten, so only the ring is extra memory.
fn unsharp<T: Sample>(px: &mut [T], w: usize, h: usize, sigma: f32, amount: f32, max: f32) {
    if w == 0 || h == 0 || amount <= 0.0 {
        return;
    }
    let r = (sigma * 3.0).ceil() as usize;
    let mut k: Vec<f32> = (0..=2 * r)
        .map(|i| {
            let d = i as f32 - r as f32;
            (-d * d / (2.0 * sigma * sigma)).exp()
        })
        .collect();
    let sum: f32 = k.iter().sum();
    k.iter_mut().for_each(|v| *v /= sum);
    let n = 2 * r + 1;
    let mut ring = vec![0f32; n * w * 3];
    let hblur = |px: &[T], y: usize, out: &mut [f32]| {
        let row = &px[y * w * 3..(y + 1) * w * 3];
        for x in 0..w {
            let mut acc = [0f32; 3];
            for (i, kv) in k.iter().enumerate() {
                let sx = (x + i).saturating_sub(r).min(w - 1);
                for c in 0..3 {
                    acc[c] += kv * row[sx * 3 + c].get();
                }
            }
            out[x * 3..x * 3 + 3].copy_from_slice(&acc);
        }
    };
    let mut ready = 0; // rows blurred into the ring so far
    let mut out_row = vec![0f32; w * 3];
    for y in 0..h {
        while ready <= (y + r).min(h - 1) {
            let slot = ready % n;
            hblur(px, ready, &mut ring[slot * w * 3..(slot + 1) * w * 3]);
            ready += 1;
        }
        out_row.iter_mut().for_each(|v| *v = 0.0);
        for (i, kv) in k.iter().enumerate() {
            let sy = (y + i).saturating_sub(r).min(h - 1);
            let slot = sy % n;
            let src = &ring[slot * w * 3..(slot + 1) * w * 3];
            for (o, s) in out_row.iter_mut().zip(src) {
                *o += kv * s;
            }
        }
        let row = &mut px[y * w * 3..(y + 1) * w * 3];
        for (v, b) in row.iter_mut().zip(&out_row) {
            let o = v.get();
            *v = T::put((o + amount * (o - b)).clamp(0.0, max));
        }
    }
}

fn fail(what: &str, e: impl std::fmt::Display) -> EngineError {
    EngineError::Other(format!("export ({what}): {e}"))
}

/// Writes `img` as a file in `fmt`, with `img.space`'s colour description and, when given,
/// `exif` (a TIFF block without the `Exif\0\0` header, already stating the export's size).
/// 16-bit pixels are rounded for 8-bit formats and 8-bit ones widened for 16-bit formats.
///
/// Memory: pixels already at the format's depth are borrowed, so an export holds the render, at
/// most one converted full-size copy (only when the depths differ) and the encoder's own
/// buffers (libjxl's planes, rav1e's YCbCr frame) besides the output file.
pub fn encode(img: &ExportImage, fmt: ExportFormat, exif: Option<&[u8]>) -> Result<Vec<u8>> {
    let (w, h) = (img.size.w, img.size.h);
    if w == 0 || h == 0 {
        return Err(fail("size", "the image is empty"));
    }
    // PQ / HLG outputs have no matrix/TRC profile (as `Engine::export`).
    let icc = (!matches!(img.space.transfer, TransferFn::Pq | TransferFn::Hlg))
        .then(|| crate::icc::write(&img.space));
    match fmt {
        ExportFormat::Png8 | ExportFormat::Png16 | ExportFormat::Jpeg { .. } => {
            use image::ImageEncoder;
            // PNG16 takes native-endian 16-bit samples as bytes: a view of the same buffer.
            let (p16, p8);
            let (bytes, color): (&[u8], _) = match fmt {
                ExportFormat::Png16 => {
                    p16 = img.to_rgb16();
                    (bytemuck::cast_slice(&p16), image::ExtendedColorType::Rgb16)
                }
                _ => {
                    p8 = img.to_rgb8();
                    (&p8, image::ExtendedColorType::Rgb8)
                }
            };
            let mut out = Vec::new();
            // One of the `image` crate's encoders, with the metadata.
            macro_rules! write {
                ($enc:expr) => {{
                    let mut enc = $enc;
                    if let Some(icc) = icc {
                        enc.set_icc_profile(icc).map_err(|e| fail("ICC", e))?;
                    }
                    if let Some(exif) = exif {
                        enc.set_exif_metadata(exif.to_vec())
                            .map_err(|e| fail("EXIF", e))?;
                    }
                    enc.write_image(bytes, w, h, color)
                        .map_err(|e| fail("encode", e))?;
                }};
            }
            match fmt {
                ExportFormat::Jpeg { quality } => write!(
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                ),
                _ => write!(image::codecs::png::PngEncoder::new(&mut out)),
            }
            Ok(out)
        }
        ExportFormat::WebP { quality } => {
            let bitstream = webp_bitstream(&img.to_rgb8(), w, h, quality)?;
            Ok(webp_with_metadata(&bitstream, w, h, icc.as_deref(), exif))
        }
        ExportFormat::Tiff8 | ExportFormat::Tiff16 => tiff(img, fmt, icc.as_deref(), exif),
        ExportFormat::Jxl {
            quality,
            sixteen_bit,
        } => {
            let (p8, p16);
            let samples = if sixteen_bit {
                p16 = img.to_rgb16();
                prism_jxl::Samples::U16(&p16)
            } else {
                p8 = img.to_rgb8();
                prism_jxl::Samples::U8(&p8)
            };
            let colour = match jxl_enum(&img.space) {
                Some((p, t)) => prism_jxl::Colour::Enum(p, t),
                None => prism_jxl::Colour::Icc(icc.as_deref().unwrap_or_default()),
            };
            prism_jxl::encode(
                &prism_jxl::Image {
                    width: w,
                    height: h,
                    alpha: false,
                    samples,
                },
                &prism_jxl::Options {
                    quality: quality.map_or(prism_jxl::Quality::Lossless, |q| {
                        prism_jxl::Quality::Lossy(q as f32)
                    }),
                    // libjxl's default effort for lossy; lossless at 7 is several times slower
                    // for little gain on photos.
                    effort: if quality.is_some() { 7 } else { 5 },
                    colour,
                    exif,
                },
            )
            .map_err(|e| fail("JPEG XL", e))
        }
        ExportFormat::Avif { quality, ten_bit } => avif(img, quality, ten_bit, exif),
    }
}

/// The JPEG XL enum encoding of `space`, when it has one (the [`ExportSpace`] spaces do).
fn jxl_enum(space: &ColorSpace) -> Option<(prism_jxl::Primaries, prism_jxl::Transfer)> {
    use prism_jxl::{Primaries as P, Transfer as T};
    let p = cicp_primaries(&space.primaries)?;
    let p = match p {
        Cicp::Bt709 => P::Srgb,
        Cicp::DisplayP3 => P::DisplayP3,
        Cicp::Bt2020 => P::Rec2020,
    };
    let t = match &space.transfer {
        TransferFn::Srgb => T::Srgb,
        TransferFn::Linear => T::Linear,
        TransferFn::Parametric(c) if *c == BT709_CURVE => T::Bt709,
        TransferFn::Gamma(g) => T::Gamma { decode_exponent: *g },
        _ => return None,
    };
    Some((p, t))
}

/// Primaries with a CICP code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cicp {
    Bt709,
    DisplayP3,
    Bt2020,
}

fn cicp_primaries(p: &Primaries) -> Option<Cicp> {
    let close = |a: &Primaries, b: &Primaries| {
        [(a.r, b.r), (a.g, b.g), (a.b, b.b), (a.white, b.white)]
            .iter()
            .all(|(x, y)| (x.x - y.x).abs() < 1e-4 && (x.y - y.y).abs() < 1e-4)
    };
    [
        (Primaries::REC709, Cicp::Bt709),
        (Primaries::DISPLAY_P3, Cicp::DisplayP3),
        (Primaries::REC2020, Cicp::Bt2020),
    ]
    .into_iter()
    .find(|(q, _)| close(p, q))
    .map(|(_, c)| c)
}

/// A bare WebP file (`RIFF` / `WEBP` / one `VP8 ` or `VP8L` chunk) from libwebp.
fn webp_bitstream(rgb: &[u8], w: u32, h: u32, quality: Option<u8>) -> Result<Vec<u8>> {
    #![allow(unsafe_code)]
    if w > 16383 || h > 16383 {
        return Err(fail("WebP", "WebP images are at most 16383 pixels a side"));
    }
    let mut out: *mut u8 = std::ptr::null_mut();
    let stride = w as i32 * 3;
    // SAFETY: `rgb` holds `h` rows of `stride` bytes; libwebp allocates `out`, freed below.
    let len = unsafe {
        match quality {
            Some(q) => libwebp_sys::WebPEncodeRGB(
                rgb.as_ptr(),
                w as i32,
                h as i32,
                stride,
                q.min(100) as f32,
                &mut out,
            ),
            None => libwebp_sys::WebPEncodeLosslessRGB(
                rgb.as_ptr(),
                w as i32,
                h as i32,
                stride,
                &mut out,
            ),
        }
    };
    if len == 0 || out.is_null() {
        return Err(fail("WebP", "libwebp could not encode the image"));
    }
    // SAFETY: libwebp returned `len` bytes at `out`.
    let bytes = unsafe { std::slice::from_raw_parts(out, len) }.to_vec();
    unsafe { libwebp_sys::WebPFree(out.cast()) };
    Ok(bytes)
}

/// A WebP file with `ICCP` and `EXIF` chunks: the extended (`VP8X`) layout around the
/// bitstream's own chunk. Without either it is the bitstream as it is.
pub(crate) fn webp_with_metadata(
    bitstream: &[u8],
    w: u32,
    h: u32,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Vec<u8> {
    if icc.is_none() && exif.is_none() {
        return bitstream.to_vec();
    }
    fn chunk(out: &mut Vec<u8>, id: &[u8; 4], data: &[u8]) {
        out.extend_from_slice(id);
        out.extend_from_slice(&(data.len() as u32).to_le_bytes());
        out.extend_from_slice(data);
        if data.len() % 2 == 1 {
            out.push(0);
        }
    }
    let mut flags = 0u8;
    if icc.is_some() {
        flags |= 0x20;
    }
    if exif.is_some() {
        flags |= 0x08;
    }
    let mut vp8x = vec![flags, 0, 0, 0];
    vp8x.extend_from_slice(&(w - 1).to_le_bytes()[..3]);
    vp8x.extend_from_slice(&(h - 1).to_le_bytes()[..3]);
    let mut body = b"WEBP".to_vec();
    chunk(&mut body, b"VP8X", &vp8x);
    if let Some(icc) = icc {
        chunk(&mut body, b"ICCP", icc);
    }
    // The image chunk(s) as libwebp wrote them, after `RIFF size WEBP`.
    body.extend_from_slice(&bitstream[12..]);
    if let Some(exif) = exif {
        chunk(&mut body, b"EXIF", exif);
    }
    let mut out = b"RIFF".to_vec();
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(&body);
    out
}

/// One EXIF directory entry, its value in little-endian order.
struct ExifEntry {
    tag: u16,
    typ: u16,
    data: Vec<u8>,
}

/// EXIF tags that point at other directories or at data a TIFF export doesn't have.
const POINTER_TAGS: &[u16] = &[0x8769, 0x8825, 0xA005, 0x0201, 0x0202, 0x927C];

/// IFD0 tags of the EXIF a TIFF export keeps (descriptive ones; its own image tags win).
const TIFF_IFD0_KEEP: &[u16] = &[
    0x010E, 0x010F, 0x0110, 0x0131, 0x0132, 0x013B, 0x8298,
];

/// The EXIF block's IFD0, Exif IFD and GPS IFD entries (maker note and pointers left out),
/// values converted to little-endian. `None` for a malformed block.
fn exif_dirs(t: &[u8]) -> Option<[Vec<ExifEntry>; 3]> {
    let le = match t.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = t.get(at..at + 2)?.try_into().ok()?;
        Some(if le { u16::from_le_bytes(b) } else { u16::from_be_bytes(b) })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(at..at + 4)?.try_into().ok()?;
        Some(if le { u32::from_le_bytes(b) } else { u32::from_be_bytes(b) })
    };
    let read = |off: usize| -> Option<(Vec<ExifEntry>, Option<u32>, Option<u32>)> {
        let n = u16_at(off)? as usize;
        let (mut out, mut exif, mut gps) = (Vec::new(), None, None);
        for i in 0..n {
            let e = off + 2 + i * 12;
            let (tag, typ, count) = (u16_at(e)?, u16_at(e + 2)?, u32_at(e + 4)?);
            match tag {
                0x8769 => exif = u32_at(e + 8),
                0x8825 => gps = u32_at(e + 8),
                _ => {}
            }
            if POINTER_TAGS.contains(&tag) {
                continue;
            }
            let unit = match typ {
                1 | 2 | 6 | 7 => 1,
                3 | 8 => 2,
                4 | 9 | 11 => 4,
                5 | 10 | 12 => 8,
                _ => continue,
            };
            let len = unit * count as usize;
            let at = if len <= 4 { e + 8 } else { u32_at(e + 8)? as usize };
            let Some(raw) = t.get(at..at.checked_add(len)?) else {
                continue;
            };
            // Swap each unit (rationals as two 4-byte halves) into little-endian.
            let part = match typ {
                5 | 10 => 4,
                _ => unit,
            };
            let data = if le || part == 1 {
                raw.to_vec()
            } else {
                raw.chunks(part)
                    .flat_map(|c| c.iter().rev().copied())
                    .collect()
            };
            out.push(ExifEntry { tag, typ, data });
        }
        Some((out, exif, gps))
    };
    let (ifd0, exif_at, gps_at) = read(u32_at(4)? as usize)?;
    let sub = |at: Option<u32>| at.and_then(|a| read(a as usize)).map_or(Vec::new(), |r| r.0);
    let ifd0 = ifd0
        .into_iter()
        .filter(|e| TIFF_IFD0_KEEP.contains(&e.tag))
        .collect();
    Some([ifd0, sub(exif_at), sub(gps_at)])
}

/// A Deflate-compressed TIFF (horizontal predictor) with the ICC profile and the EXIF's
/// descriptive IFD0 tags, Exif IFD and GPS IFD.
fn tiff(
    img: &ExportImage,
    fmt: ExportFormat,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    use tiff::encoder::{Compression, DeflateLevel, TiffEncoder, colortype};
    use tiff::tags::{Predictor, Tag, Type};
    let tf = |e: tiff::TiffError| fail("TIFF", e);
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut enc = TiffEncoder::new(&mut cursor)
        .map_err(tf)?
        .with_compression(Compression::Deflate(DeflateLevel::Balanced))
        .with_predictor(Predictor::Horizontal);
    let [ifd0, exif_ifd, gps_ifd] = exif.and_then(exif_dirs).unwrap_or_default();
    // Sub-directories first: the image directory points at them.
    let mut sub = |entries: &[ExifEntry]| -> Result<Option<u32>> {
        if entries.is_empty() {
            return Ok(None);
        }
        let mut d = enc.extra_directory().map_err(tf)?;
        let mut dir = tiff::Directory::empty();
        for e in entries {
            let ty = Type::from_u16(e.typ).ok_or_else(|| fail("TIFF", "EXIF type"))?;
            let entry = d.write_entry_bytes(ty, &e.data).map_err(tf)?;
            dir.extend([(Tag::from_u16_exhaustive(e.tag), entry)]);
        }
        d.extend_from(&dir);
        Ok(Some(d.finish_with_offsets().map_err(tf)?.offset))
    };
    let exif_at = sub(&exif_ifd)?;
    let gps_at = sub(&gps_ifd)?;
    let (w, h) = (img.size.w, img.size.h);
    macro_rules! write_image {
        ($ct:ty, $data:expr) => {{
            let mut im = enc.new_image::<$ct>(w, h).map_err(tf)?;
            let d = im.encoder();
            let mut dir = tiff::Directory::empty();
            for e in &ifd0 {
                if let Some(ty) = Type::from_u16(e.typ) {
                    let entry = d.write_entry_bytes(ty, &e.data).map_err(tf)?;
                    dir.extend([(Tag::from_u16_exhaustive(e.tag), entry)]);
                }
            }
            if let Some(icc) = icc {
                let entry = d.write_entry_bytes(Type::UNDEFINED, icc).map_err(tf)?;
                dir.extend([(Tag::IccProfile, entry)]);
            }
            d.extend_from(&dir);
            if let Some(at) = exif_at {
                d.write_tag(Tag::ExifDirectory, at).map_err(tf)?;
            }
            if let Some(at) = gps_at {
                d.write_tag(Tag::GpsDirectory, at).map_err(tf)?;
            }
            im.write_data($data).map_err(tf)?;
        }};
    }
    if fmt == ExportFormat::Tiff16 {
        write_image!(colortype::RGB16, &img.to_rgb16());
    } else {
        write_image!(colortype::RGB8, &img.to_rgb8());
    }
    Ok(cursor.into_inner())
}

/// AVIF through rav1e: full-range 4:4:4 YCbCr (BT.709 matrix, BT.2020's for Rec. 2020),
/// tagged with the space's CICP primaries and transfer.
fn avif(img: &ExportImage, quality: u8, ten_bit: bool, exif: Option<&[u8]>) -> Result<Vec<u8>> {
    use avif_serialize::constants as c;
    use rav1e::prelude::*;
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let prim = cicp_primaries(&img.space.primaries)
        .ok_or_else(|| fail("AVIF", "the colour space has no CICP primaries"))?;
    let transfer = match &img.space.transfer {
        TransferFn::Srgb => (TransferCharacteristics::SRGB, c::TransferCharacteristics::Srgb),
        TransferFn::Parametric(p) if *p == BT709_CURVE => {
            (TransferCharacteristics::BT709, c::TransferCharacteristics::Bt709)
        }
        TransferFn::Linear => (
            TransferCharacteristics::Linear,
            c::TransferCharacteristics::Linear,
        ),
        _ => return Err(fail("AVIF", "the colour space has no CICP transfer")),
    };
    let (primaries, kr_kb, matrix) = match prim {
        Cicp::Bt709 => (
            (ColorPrimaries::BT709, c::ColorPrimaries::Bt709),
            (0.2126, 0.0722),
            (MatrixCoefficients::BT709, c::MatrixCoefficients::Bt709),
        ),
        Cicp::DisplayP3 => (
            (ColorPrimaries::SMPTE432, c::ColorPrimaries::DisplayP3),
            (0.2126, 0.0722),
            (MatrixCoefficients::BT709, c::MatrixCoefficients::Bt709),
        ),
        Cicp::Bt2020 => (
            (ColorPrimaries::BT2020, c::ColorPrimaries::Bt2020),
            (0.2627, 0.0593),
            (MatrixCoefficients::BT2020NCL, c::MatrixCoefficients::Bt2020Ncl),
        ),
    };
    let depth = if ten_bit { 10 } else { 8 };
    // ravif's quality → quantizer curve (0..255).
    let q = quality.min(100) as f32 / 100.0;
    let x = if q >= 0.82 {
        (1.0 - q) * 2.6
    } else if q > 0.25 {
        1.0 - 0.125 - q * 0.5
    } else {
        1.0 - q
    };
    let quantizer = (x * 255.0).round() as usize;
    let mut enc = EncoderConfig::with_speed_preset(AVIF_SPEED);
    enc.width = w;
    enc.height = h;
    enc.bit_depth = depth;
    enc.chroma_sampling = ChromaSampling::Cs444;
    enc.pixel_range = PixelRange::Full;
    enc.color_description = Some(ColorDescription {
        color_primaries: primaries.0,
        transfer_characteristics: transfer.0,
        matrix_coefficients: matrix.0,
    });
    enc.still_picture = true;
    enc.quantizer = quantizer;
    enc.min_quantizer = quantizer as u8;
    enc.time_base = Rational::new(1, 1);
    enc.tiles = std::thread::available_parallelism().map_or(1, |n| n.get());
    let cfg = Config::new().with_encoder_config(enc);
    let (kr, kb) = kr_kb;
    let max = ((1u32 << depth) - 1) as f32;
    // Full-range YCbCr of one pixel, its samples 0..1.
    let ycc = move |r: f32, g: f32, b: f32| -> [f32; 3] {
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        let cb = (b - y) / (2.0 * (1.0 - kb)) + 0.5;
        let cr = (r - y) / (2.0 * (1.0 - kr)) + 0.5;
        [y, cb, cr].map(|v| (v * max).round().clamp(0.0, max))
    };
    let av1 = |e: rav1e::EncoderStatus| fail("AVIF", e);
    let data = if ten_bit {
        let px = img.to_rgb16();
        av1_frame::<u16>(&cfg, w, h, |i| {
            let p = &px[i * 3..i * 3 + 3];
            ycc(p[0] as f32 / 65535.0, p[1] as f32 / 65535.0, p[2] as f32 / 65535.0)
                .map(|v| v as u16)
        })
        .map_err(av1)?
    } else {
        let px = img.to_rgb8();
        av1_frame::<u8>(&cfg, w, h, |i| {
            let p = &px[i * 3..i * 3 + 3];
            ycc(p[0] as f32 / 255.0, p[1] as f32 / 255.0, p[2] as f32 / 255.0).map(|v| v as u8)
        })
        .map_err(av1)?
    };
    let mut a = avif_serialize::Aviffy::new();
    a.set_color_primaries(primaries.1)
        .set_transfer_characteristics(transfer.1)
        .set_matrix_coefficients(matrix.1)
        .set_full_color_range(true);
    if let Some(exif) = exif {
        a.set_exif(exif.to_vec());
    }
    Ok(a.to_vec(&data, None, w as u32, h as u32, depth as u8))
}

/// rav1e's speed preset for AVIF exports (0 slowest .. 10 fastest): a phone-friendly middle.
const AVIF_SPEED: u8 = 7;

/// Encodes one still frame whose pixel `i` (row-major) is YCbCr `px(i)`.
fn av1_frame<P: rav1e::Pixel>(
    cfg: &rav1e::Config,
    w: usize,
    h: usize,
    px: impl Fn(usize) -> [P; 3],
) -> std::result::Result<Vec<u8>, rav1e::EncoderStatus> {
    let mut ctx: rav1e::Context<P> = cfg
        .new_context()
        .map_err(|_| rav1e::EncoderStatus::Failure)?;
    let mut frame = ctx.new_frame();
    for (c, plane) in frame.planes.iter_mut().enumerate() {
        let mut slice = plane.mut_slice(Default::default());
        for (y, row) in slice.rows_iter_mut().take(h).enumerate() {
            for (x, v) in row[..w].iter_mut().enumerate() {
                *v = px(y * w + x)[c];
            }
        }
    }
    ctx.send_frame(frame)?;
    ctx.flush();
    let mut out = Vec::new();
    loop {
        match ctx.receive_packet() {
            Ok(mut p) => out.append(&mut p.data),
            Err(rav1e::EncoderStatus::Encoded) => continue,
            Err(rav1e::EncoderStatus::LimitReached) => break,
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gradient(w: u32, h: u32, depth: ExportDepth) -> ExportImage {
        let px = (0..h).flat_map(|y| {
            (0..w).flat_map(move |x| [x * 65535 / w.max(2), y * 65535 / h.max(2), 20000])
        });
        ExportImage {
            size: Size::new(w, h),
            pixels: match depth {
                ExportDepth::Eight => ExportPixels::Rgb8(px.map(|v| (v >> 8) as u8).collect()),
                ExportDepth::Sixteen => ExportPixels::Rgb16(px.map(|v| v as u16).collect()),
            },
            space: ExportSpace::Srgb.color_space(),
        }
    }

    /// A little-endian EXIF block: IFD0 with Make and an Exif IFD with a rational.
    fn exif() -> Vec<u8> {
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        // IFD0 at 8: 2 entries, then next 0 → ends at 8 + 2 + 24 + 4 = 38.
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&0x010Fu16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&6u32.to_le_bytes());
        t.extend_from_slice(&38u32.to_le_bytes()); // "Prism\0" at 38
        t.extend_from_slice(&0x8769u16.to_le_bytes());
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&44u32.to_le_bytes()); // Exif IFD at 44
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(b"Prism\0");
        // Exif IFD at 44: ExposureTime 1/250 at 44 + 2 + 12 + 4 = 62.
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&0x829Au16.to_le_bytes());
        t.extend_from_slice(&5u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&62u32.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&250u32.to_le_bytes());
        t
    }

    /// Decodes with the image crate, or libwebp for WebP (the image crate is built without it).
    fn decode(file: &[u8]) -> std::result::Result<image::DynamicImage, String> {
        if &file[8..12] != b"WEBP" {
            return image::load_from_memory(file).map_err(|e| e.to_string());
        }
        let (mut w, mut h) = (0, 0);
        // SAFETY: libwebp reads `file` and returns a malloc'ed RGB buffer of w*h*3 bytes, freed
        // after the copy.
        unsafe {
            let p = libwebp_sys::WebPDecodeRGB(file.as_ptr(), file.len(), &mut w, &mut h);
            if p.is_null() {
                return Err("not a WebP".into());
            }
            let px = std::slice::from_raw_parts(p, (w * h * 3) as usize).to_vec();
            libwebp_sys::WebPFree(p as *mut _);
            Ok(image::RgbImage::from_raw(w as u32, h as u32, px).unwrap().into())
        }
    }

    #[test]
    fn every_format_decodes_to_the_rendered_size_and_depth() {
        for fmt in [
            ExportFormat::Png8,
            ExportFormat::Png16,
            ExportFormat::Jpeg { quality: 90 },
            ExportFormat::WebP { quality: Some(90) },
            ExportFormat::WebP { quality: None },
            ExportFormat::Tiff8,
            ExportFormat::Tiff16,
        ] {
            let img = gradient(37, 21, fmt.depth());
            let file = encode(&img, fmt, Some(&exif())).unwrap();
            let dec = decode(&file).unwrap_or_else(|e| panic!("{fmt:?}: {e}"));
            assert_eq!((dec.width(), dec.height()), (37, 21), "{fmt:?}");
            let sixteen = matches!(
                dec.color(),
                image::ColorType::Rgb16 | image::ColorType::Rgba16
            );
            assert_eq!(sixteen, fmt.depth() == ExportDepth::Sixteen, "{fmt:?}");
            // Lossless formats give back the exact pixels.
            if matches!(
                fmt,
                ExportFormat::Png8
                    | ExportFormat::Tiff8
                    | ExportFormat::WebP { quality: None }
            ) {
                assert_eq!(dec.to_rgb8().into_raw(), &img.to_rgb8()[..], "{fmt:?}");
            }
            if matches!(fmt, ExportFormat::Png16 | ExportFormat::Tiff16) {
                assert_eq!(dec.to_rgb16().into_raw(), &img.to_rgb16()[..], "{fmt:?}");
            }
        }
    }

    #[test]
    fn jxl_and_avif_write_their_containers_with_exif() {
        for fmt in [
            ExportFormat::Jxl {
                quality: Some(85),
                sixteen_bit: false,
            },
            ExportFormat::Jxl {
                quality: None,
                sixteen_bit: true,
            },
            ExportFormat::Avif {
                quality: 80,
                ten_bit: true,
            },
            ExportFormat::Avif {
                quality: 60,
                ten_bit: false,
            },
        ] {
            let mut img = gradient(40, 24, fmt.depth());
            img.space = ExportSpace::Rec2020.color_space();
            let file = encode(&img, fmt, Some(&exif())).unwrap();
            match fmt {
                ExportFormat::Jxl { .. } => assert_eq!(&file[4..8], b"JXL "),
                _ => assert_eq!(&file[4..12], b"ftypavif"),
            }
            assert!(
                file.windows(6).any(|w| w == b"Prism\0"),
                "{fmt:?} carries the EXIF"
            );
        }
    }

    #[test]
    fn webp_carries_icc_and_exif_chunks() {
        let img = gradient(8, 8, ExportDepth::Eight);
        let file = encode(&img, ExportFormat::WebP { quality: Some(80) }, Some(&exif())).unwrap();
        assert_eq!(&file[12..16], b"VP8X");
        assert_eq!(file[20] & 0x28, 0x28, "ICC and EXIF flags");
        let riff = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff + 8, file.len());
        assert!(file.windows(4).any(|w| w == b"ICCP"));
        assert!(file.windows(4).any(|w| w == b"EXIF"));
    }

    #[test]
    fn tiff_keeps_the_exif_ifd_and_descriptive_tags() {
        let img = gradient(9, 5, ExportDepth::Sixteen);
        let file = encode(&img, ExportFormat::Tiff16, Some(&exif())).unwrap();
        let mut dec = tiff::decoder::Decoder::new(std::io::Cursor::new(&file)).unwrap();
        use tiff::tags::Tag;
        assert_eq!(
            dec.get_tag_ascii_string(Tag::Make).unwrap(),
            "Prism".to_string()
        );
        assert!(dec.get_tag(Tag::IccProfile).is_ok(), "the ICC profile");
        let exif_at = dec.get_tag_u32(Tag::ExifDirectory).unwrap();
        // ExposureTime (1/250) in the Exif IFD, read back from the raw file.
        let at = exif_at as usize;
        let n = u16::from_le_bytes(file[at..at + 2].try_into().unwrap());
        assert_eq!(n, 1);
        assert_eq!(&file[at + 2..at + 4], &0x829Au16.to_le_bytes());
        let v = u32::from_le_bytes(file[at + 10..at + 14].try_into().unwrap()) as usize;
        assert_eq!(&file[v..v + 8], &[1, 0, 0, 0, 250, 0, 0, 0]);
    }

    #[test]
    fn sharpening_raises_edge_contrast_and_leaves_flat_areas() {
        let (w, h) = (20, 6);
        let px: Vec<u8> = (0..h)
            .flat_map(|_| (0..w).flat_map(|x| [if x < 10 { 60u8 } else { 180 }; 3]))
            .collect();
        let mut img = ExportImage {
            size: Size::new(w, h),
            pixels: ExportPixels::Rgb8(px.clone()),
            space: ExportSpace::Srgb.color_space(),
        };
        img.sharpen(Sharpening {
            medium: SharpenMedium::MattePaper,
            amount: SharpenAmount::High,
        });
        let ExportPixels::Rgb8(out) = &img.pixels else {
            unreachable!()
        };
        let at = |x: usize| out[(3 * w as usize + x) * 3];
        assert_eq!(at(0), 60, "flat stays");
        assert_eq!(at(19), 180, "flat stays");
        assert!(at(9) < 60 && at(10) > 180, "the edge overshoots: {} {}", at(9), at(10));
        // Stronger settings sharpen more.
        let weak = Sharpening {
            medium: SharpenMedium::Screen,
            amount: SharpenAmount::Low,
        };
        assert!(weak.unsharp_mask().1 < img_strength());
        fn img_strength() -> f32 {
            Sharpening {
                medium: SharpenMedium::MattePaper,
                amount: SharpenAmount::High,
            }
            .unsharp_mask()
            .1
        }
    }

    #[test]
    fn crop_even_drops_the_odd_column_and_row() {
        let mut img = gradient(5, 3, ExportDepth::Eight);
        let before = img.to_rgb8().into_owned();
        img.crop_even();
        assert_eq!(img.size, Size::new(4, 2));
        assert_eq!(img.to_rgb8()[..12], before[..12]);
        assert_eq!(img.to_rgb8()[12..15], before[15..18]);
    }

    #[test]
    fn the_rec2020_export_space_is_tagged_as_bt2020() {
        let s = ExportSpace::Rec2020.color_space();
        assert_eq!(cicp_primaries(&s.primaries), Some(Cicp::Bt2020));
        assert_eq!(
            jxl_enum(&s),
            Some((prism_jxl::Primaries::Rec2020, prism_jxl::Transfer::Bt709))
        );
        // The BT.709 curve: 0.081 ↔ 0.018, 1 ↔ 1.
        let t = &s.transfer;
        assert!((t.decode(0.081) - 0.018).abs() < 1e-4);
        assert!((t.decode(1.0) - 1.0).abs() < 1e-9);
    }
}
