use crate::color::{ColorSpace, IccParametric, Primaries, TransferFn};
use crate::error::{EngineError, Result};
use crate::geom::Size;
use std::borrow::Cow;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportFormat {
    Png8,
    Png16,
    Jpeg {
        quality: u8,
    },
    WebP {
        quality: Option<u8>,
    },
    Tiff8,
    Tiff16,
    Jxl {
        quality: Option<u8>,
        sixteen_bit: bool,
    },
    Avif {
        quality: u8,
        ten_bit: bool,
    },
}

impl ExportFormat {
    pub fn depth(self) -> ExportDepth {
        match self {
            Self::Png16 | Self::Tiff16 => ExportDepth::Sixteen,
            Self::Jxl { sixteen_bit, .. } if sixteen_bit => ExportDepth::Sixteen,
            Self::Avif { ten_bit, .. } if ten_bit => ExportDepth::Sixteen,
            _ => ExportDepth::Eight,
        }
    }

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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportDepth {
    Eight,
    Sixteen,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportEncoder {
    Format(ExportFormat),
    Platform8Bit,
}

impl ExportEncoder {
    pub fn depth(self) -> ExportDepth {
        match self {
            Self::Format(f) => f.depth(),
            Self::Platform8Bit => ExportDepth::Eight,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportSize {
    Original,
    LongEdge(u32),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExportSpace {
    Srgb,
    DisplayP3,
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

#[derive(Clone, Debug, PartialEq)]
pub enum ExportPixels {
    Rgb8(Vec<u8>),
    Rgb16(Vec<u16>),
}

#[derive(Clone, Debug)]
pub struct ExportImage {
    pub size: Size,
    pub pixels: ExportPixels,
    pub space: ColorSpace,
}

impl ExportPixels {
    pub fn depth(&self) -> ExportDepth {
        match self {
            Self::Rgb8(_) => ExportDepth::Eight,
            Self::Rgb16(_) => ExportDepth::Sixteen,
        }
    }
}

impl ExportImage {
    pub fn to_rgb8(&self) -> Cow<'_, [u8]> {
        match &self.pixels {
            ExportPixels::Rgb8(p) => Cow::Borrowed(p),
            ExportPixels::Rgb16(p) => p.iter().map(|&v| u16_to_u8(v)).collect(),
        }
    }

    fn rgb8_for(&self, fmt: ExportFormat) -> Result<&[u8]> {
        match &self.pixels {
            ExportPixels::Rgb8(p) => Ok(p),
            ExportPixels::Rgb16(_) => Err(depth_mismatch(fmt, ExportDepth::Sixteen)),
        }
    }

    fn rgb16_for(&self, fmt: ExportFormat) -> Result<&[u16]> {
        match &self.pixels {
            ExportPixels::Rgb16(p) => Ok(p),
            ExportPixels::Rgb8(_) => Err(depth_mismatch(fmt, ExportDepth::Eight)),
        }
    }

    pub fn crop_even(&mut self) {
        let (w, h) = (self.size.w & !1, self.size.h & !1);
        if (w, h) == (self.size.w, self.size.h) {
            return;
        }
        fn crop<T: Copy>(p: &mut Vec<T>, sw: u32, w: u32, h: u32) {
            let row = w as usize * 3;
            let source_row = sw as usize * 3;
            for y in 1..h as usize {
                let source = y * source_row;
                p.copy_within(source..source + row, y * row);
            }
            p.truncate(h as usize * row);
        }
        match &mut self.pixels {
            ExportPixels::Rgb8(p) => crop(p, self.size.w, w, h),
            ExportPixels::Rgb16(p) => crop(p, self.size.w, w, h),
        }
        self.size = Size::new(w, h);
    }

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

fn unsharp<T: Sample + Send + Sync>(
    px: &mut [T],
    w: usize,
    h: usize,
    sigma: f32,
    amount: f32,
    max: f32,
) {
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
    let mask = UnsharpMask {
        kernel: &k,
        radius: r,
        w,
        h,
        amount,
        max,
    };
    let row_len = w * 3;
    let bands = crate::util::threads_worth_running(h, px.len());
    let rows_per_band = h.div_ceil(bands);
    let halos: Vec<(Vec<T>, Vec<T>)> = (0..h)
        .step_by(rows_per_band)
        .map(|y0| {
            let y1 = (y0 + rows_per_band).min(h);
            let above = y0.saturating_sub(r)..y0;
            let below = y1..(y1 + r).min(h);
            (
                px[above.start * row_len..above.end * row_len].to_vec(),
                px[below.start * row_len..below.end * row_len].to_vec(),
            )
        })
        .collect();
    let bands: Vec<_> = px.chunks_mut(rows_per_band * row_len).zip(halos).collect();
    crate::util::for_each_row_in_parallel(
        bands,
        rows_per_band * row_len,
        |band, (rows, (above, below))| {
            mask.sharpen_band(rows, band * rows_per_band, &above, &below);
        },
    );
}

struct UnsharpMask<'k> {
    kernel: &'k [f32],
    radius: usize,
    w: usize,
    h: usize,
    amount: f32,
    max: f32,
}

impl UnsharpMask<'_> {
    fn sharpen_band<T: Sample>(&self, rows: &mut [T], y0: usize, above: &[T], below: &[T]) {
        let (w, h, r, k) = (self.w, self.h, self.radius, self.kernel);
        let row_len = w * 3;
        let y1 = y0 + rows.len() / row_len;
        let first_above = y0 - above.len() / row_len;
        let n = 2 * r + 1;
        let mut ring = vec![0f32; n * row_len];
        let hblur = |row: &[T], out: &mut [f32]| {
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
        let mut rows_blurred_into_ring = first_above;
        let mut out_row = vec![0f32; row_len];
        for y in y0..y1 {
            while rows_blurred_into_ring <= (y + r).min(h - 1) {
                let at = rows_blurred_into_ring;
                let original = match at {
                    _ if at < y0 => &above[(at - first_above) * row_len..][..row_len],
                    _ if at < y1 => &rows[(at - y0) * row_len..][..row_len],
                    _ => &below[(at - y1) * row_len..][..row_len],
                };
                let slot = at % n;
                hblur(original, &mut ring[slot * row_len..(slot + 1) * row_len]);
                rows_blurred_into_ring += 1;
            }
            out_row.iter_mut().for_each(|v| *v = 0.0);
            for (i, kv) in k.iter().enumerate() {
                let sy = (y + i).saturating_sub(r).min(h - 1);
                let slot = sy % n;
                let src = &ring[slot * row_len..(slot + 1) * row_len];
                for (o, s) in out_row.iter_mut().zip(src) {
                    *o += kv * s;
                }
            }
            let row = &mut rows[(y - y0) * row_len..(y - y0 + 1) * row_len];
            for (v, b) in row.iter_mut().zip(&out_row) {
                let o = v.get();
                *v = T::put((o + self.amount * (o - b)).clamp(0.0, self.max));
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("export: the image is empty")]
    Empty,
    #[error("export: {format:?} holds {:?}-bit samples but the image has {given:?}-bit ones", .format.depth())]
    DepthMismatch {
        format: ExportFormat,
        given: ExportDepth,
    },
    #[error("export ({codec}): images are at most {max_side} pixels a side")]
    TooLarge { codec: Codec, max_side: u32 },
    #[error("export ({codec}): the colour space has no CICP {missing}")]
    NoCicp { codec: Codec, missing: CicpPart },
    #[error("export ({codec}): cannot embed {metadata}: {reason}")]
    Embed {
        codec: Codec,
        metadata: Metadata,
        reason: String,
    },
    #[error("export ({codec}): {reason}")]
    Encoder { codec: Codec, reason: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    Image,
    JpegXl,
    WebP,
    Tiff,
    Avif,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CicpPart {
    Primaries,
    Transfer,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metadata {
    Icc,
    Exif,
}

impl std::fmt::Display for Codec {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Codec::Image => "image",
            Codec::JpegXl => "JPEG XL",
            Codec::WebP => "WebP",
            Codec::Tiff => "TIFF",
            Codec::Avif => "AVIF",
        })
    }
}

impl std::fmt::Display for CicpPart {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            CicpPart::Primaries => "primaries",
            CicpPart::Transfer => "transfer",
        })
    }
}

impl std::fmt::Display for Metadata {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Metadata::Icc => "the ICC profile",
            Metadata::Exif => "EXIF",
        })
    }
}

fn encoder_failed(codec: Codec) -> impl Fn(&dyn std::fmt::Display) -> EngineError {
    move |e| {
        ExportError::Encoder {
            codec,
            reason: e.to_string(),
        }
        .into()
    }
}

fn embed_failed(
    codec: Codec,
    metadata: Metadata,
) -> impl Fn(&dyn std::fmt::Display) -> EngineError {
    move |e| {
        ExportError::Embed {
            codec,
            metadata,
            reason: e.to_string(),
        }
        .into()
    }
}

fn depth_mismatch(format: ExportFormat, given: ExportDepth) -> EngineError {
    ExportError::DepthMismatch { format, given }.into()
}

pub fn encode(img: &ExportImage, fmt: ExportFormat, exif: Option<&[u8]>) -> Result<Vec<u8>> {
    let (w, h) = (img.size.w, img.size.h);
    if w == 0 || h == 0 {
        return Err(ExportError::Empty.into());
    }
    let has_matrix_trc_profile = !matches!(img.space.transfer, TransferFn::Pq | TransferFn::Hlg);
    let icc = has_matrix_trc_profile.then(|| crate::icc::write(&img.space));
    match fmt {
        ExportFormat::Png8 | ExportFormat::Png16 | ExportFormat::Jpeg { .. } => {
            use image::ImageEncoder;
            let (bytes, color): (&[u8], _) = match fmt.depth() {
                ExportDepth::Sixteen => (
                    bytemuck::cast_slice(img.rgb16_for(fmt)?),
                    image::ExtendedColorType::Rgb16,
                ),
                ExportDepth::Eight => (img.rgb8_for(fmt)?, image::ExtendedColorType::Rgb8),
            };
            let mut out = Vec::new();
            macro_rules! write_with_image_crate_encoder_and_metadata {
                ($enc:expr) => {{
                    let mut enc = $enc;
                    if let Some(icc) = icc {
                        enc.set_icc_profile(icc)
                            .map_err(|e| embed_failed(Codec::Image, Metadata::Icc)(&e))?;
                    }
                    if let Some(exif) = exif {
                        enc.set_exif_metadata(exif.to_vec())
                            .map_err(|e| embed_failed(Codec::Image, Metadata::Exif)(&e))?;
                    }
                    enc.write_image(bytes, w, h, color)
                        .map_err(|e| encoder_failed(Codec::Image)(&e))?;
                }};
            }
            match fmt {
                ExportFormat::Jpeg { quality } => write_with_image_crate_encoder_and_metadata!(
                    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality)
                ),
                _ => write_with_image_crate_encoder_and_metadata!(
                    image::codecs::png::PngEncoder::new(&mut out)
                ),
            }
            Ok(out)
        }
        ExportFormat::WebP { quality } => {
            let bitstream = webp_bitstream(img.rgb8_for(fmt)?, w, h, quality)?;
            Ok(webp_with_metadata(&bitstream, w, h, icc.as_deref(), exif))
        }
        ExportFormat::Tiff8 | ExportFormat::Tiff16 => tiff(img, fmt, icc.as_deref(), exif),
        ExportFormat::Jxl {
            quality,
            sixteen_bit,
        } => {
            let samples = if sixteen_bit {
                prism_jxl::Samples::U16NativeEndian(img.rgb16_for(fmt)?)
            } else {
                prism_jxl::Samples::U8(img.rgb8_for(fmt)?)
            };
            let colour = match jxl_enum(&img.space) {
                Some((p, t)) => prism_jxl::Colour::Enum(p, t),
                None => prism_jxl::Colour::Icc(icc.as_deref().unwrap_or_default()),
            };
            prism_jxl::encode(
                &prism_jxl::Image {
                    width: w,
                    height: h,
                    has_alpha: false,
                    samples,
                },
                &prism_jxl::Options {
                    quality: quality.map_or(prism_jxl::Quality::Lossless, |q| {
                        prism_jxl::Quality::Lossy(q as f32)
                    }),
                    effort: if quality.is_some() {
                        LIBJXL_DEFAULT_LOSSY_EFFORT
                    } else {
                        LIBJXL_LOSSLESS_EFFORT
                    },
                    colour,
                    exif_tiff: exif,
                },
            )
            .map_err(|e| encoder_failed(Codec::JpegXl)(&e))
        }
        ExportFormat::Avif { quality, ten_bit } => avif(img, quality, ten_bit, exif),
    }
}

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
        TransferFn::Gamma(g) => T::Gamma {
            decode_exponent: *g,
        },
        _ => return None,
    };
    Some((p, t))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cicp {
    Bt709,
    DisplayP3,
    Bt2020,
}

fn cicp_primaries(p: &Primaries) -> Option<Cicp> {
    let close = |a: &Primaries, b: &Primaries| {
        [
            (a.r(), b.r()),
            (a.g(), b.g()),
            (a.b(), b.b()),
            (a.white(), b.white()),
        ]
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

fn webp_bitstream(rgb: &[u8], w: u32, h: u32, quality: Option<u8>) -> Result<Vec<u8>> {
    #![allow(unsafe_code)]
    const WEBP_MAX_SIDE: u32 = 16383;
    if w > WEBP_MAX_SIDE || h > WEBP_MAX_SIDE {
        return Err(ExportError::TooLarge {
            codec: Codec::WebP,
            max_side: WEBP_MAX_SIDE,
        }
        .into());
    }
    let mut out: *mut u8 = std::ptr::null_mut();
    let stride = w as i32 * 3;
    assert!(
        rgb.len() >= h as usize * stride as usize,
        "libwebp reads h rows of stride bytes from rgb"
    );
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
        return Err(encoder_failed(Codec::WebP)(
            &"libwebp could not encode the image",
        ));
    }
    let bytes = unsafe { std::slice::from_raw_parts(out, len) }.to_vec();
    unsafe { libwebp_sys::WebPFree(out.cast()) };
    Ok(bytes)
}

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
    const RIFF_SIZE_WEBP_HEADER_LEN: usize = 12;
    const RIFF_TAG_AND_SIZE_LEN: usize = 8;
    const CHUNK_TAG_AND_SIZE_LEN: usize = 8;
    let chunk_len = |data: &[u8]| CHUNK_TAG_AND_SIZE_LEN + data.len() + data.len() % 2;
    let frames = &bitstream[RIFF_SIZE_WEBP_HEADER_LEN..];
    let body_len = b"WEBP".len()
        + chunk_len(&vp8x)
        + icc.map_or(0, chunk_len)
        + frames.len()
        + exif.map_or(0, chunk_len);
    let mut out = Vec::with_capacity(RIFF_TAG_AND_SIZE_LEN + body_len);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&(body_len as u32).to_le_bytes());
    out.extend_from_slice(b"WEBP");
    chunk(&mut out, b"VP8X", &vp8x);
    if let Some(icc) = icc {
        chunk(&mut out, b"ICCP", icc);
    }
    out.extend_from_slice(frames);
    if let Some(exif) = exif {
        chunk(&mut out, b"EXIF", exif);
    }
    assert_eq!(
        out.len(),
        RIFF_TAG_AND_SIZE_LEN + body_len,
        "the RIFF size counts every byte after it"
    );
    out
}

struct ExifEntry {
    tag: u16,
    typ: u16,
    data: Vec<u8>,
}

const POINTER_TAGS: &[u16] = &[0x8769, 0x8825, 0xA005, 0x0201, 0x0202, 0x927C];

const TIFF_IFD0_KEEP: &[u16] = &[0x010E, 0x010F, 0x0110, 0x0131, 0x0132, 0x013B, 0x8298];

fn exif_dirs(t: &[u8]) -> Option<[Vec<ExifEntry>; 3]> {
    let le = match t.get(..4)? {
        b"II*\0" => true,
        b"MM\0*" => false,
        _ => return None,
    };
    let u16_at = |at: usize| -> Option<u16> {
        let b: [u8; 2] = t.get(at..at + 2)?.try_into().ok()?;
        Some(if le {
            u16::from_le_bytes(b)
        } else {
            u16::from_be_bytes(b)
        })
    };
    let u32_at = |at: usize| -> Option<u32> {
        let b: [u8; 4] = t.get(at..at + 4)?.try_into().ok()?;
        Some(if le {
            u32::from_le_bytes(b)
        } else {
            u32::from_be_bytes(b)
        })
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
            let at = if len <= 4 {
                e + 8
            } else {
                u32_at(e + 8)? as usize
            };
            let Some(raw) = t.get(at..at.checked_add(len)?) else {
                continue;
            };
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
    let sub = |at: Option<u32>| {
        at.and_then(|a| read(a as usize))
            .map_or(Vec::new(), |r| r.0)
    };
    let ifd0 = ifd0
        .into_iter()
        .filter(|e| TIFF_IFD0_KEEP.contains(&e.tag))
        .collect();
    Some([ifd0, sub(exif_at), sub(gps_at)])
}

fn tiff(
    img: &ExportImage,
    fmt: ExportFormat,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    use tiff::encoder::{Compression, DeflateLevel, TiffEncoder, colortype};
    use tiff::tags::{Predictor, Tag, Type};
    let tf = |e: tiff::TiffError| encoder_failed(Codec::Tiff)(&e);
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut enc = TiffEncoder::new(&mut cursor)
        .map_err(tf)?
        .with_compression(Compression::Deflate(DeflateLevel::Balanced))
        .with_predictor(Predictor::Horizontal);
    let [ifd0, exif_ifd, gps_ifd] = exif.and_then(exif_dirs).unwrap_or_default();
    let mut write_sub_ifd = |entries: &[ExifEntry]| -> Result<Option<u32>> {
        if entries.is_empty() {
            return Ok(None);
        }
        let mut d = enc.extra_directory().map_err(tf)?;
        let mut dir = tiff::Directory::empty();
        for e in entries {
            let ty = Type::from_u16(e.typ).ok_or_else(|| {
                embed_failed(Codec::Tiff, Metadata::Exif)(&format!("unknown EXIF type {}", e.typ))
            })?;
            let entry = d.write_entry_bytes(ty, &e.data).map_err(tf)?;
            dir.extend([(Tag::from_u16_exhaustive(e.tag), entry)]);
        }
        d.extend_from(&dir);
        Ok(Some(d.finish_with_offsets().map_err(tf)?.offset))
    };
    let exif_at = write_sub_ifd(&exif_ifd)?;
    let gps_at = write_sub_ifd(&gps_ifd)?;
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
        write_image!(colortype::RGB16, img.rgb16_for(fmt)?);
    } else {
        write_image!(colortype::RGB8, img.rgb8_for(fmt)?);
    }
    Ok(cursor.into_inner())
}

fn ravif_quality_to_quantizer_0_255(quality: u8) -> usize {
    let q = quality.min(100) as f32 / 100.0;
    let x = if q >= 0.82 {
        (1.0 - q) * 2.6
    } else if q > 0.25 {
        1.0 - 0.125 - q * 0.5
    } else {
        1.0 - q
    };
    (x * 255.0).round() as usize
}

const LIBJXL_DEFAULT_LOSSY_EFFORT: u8 = 7;
const LIBJXL_LOSSLESS_EFFORT: u8 = 5;

fn avif(img: &ExportImage, quality: u8, ten_bit: bool, exif: Option<&[u8]>) -> Result<Vec<u8>> {
    use avif_serialize::constants as c;
    use rav1e::prelude::*;
    let (w, h) = (img.size.w as usize, img.size.h as usize);
    let prim = cicp_primaries(&img.space.primaries).ok_or(ExportError::NoCicp {
        codec: Codec::Avif,
        missing: CicpPart::Primaries,
    })?;
    let transfer = match &img.space.transfer {
        TransferFn::Srgb => (
            TransferCharacteristics::SRGB,
            c::TransferCharacteristics::Srgb,
        ),
        TransferFn::Parametric(p) if *p == BT709_CURVE => (
            TransferCharacteristics::BT709,
            c::TransferCharacteristics::Bt709,
        ),
        TransferFn::Linear => (
            TransferCharacteristics::Linear,
            c::TransferCharacteristics::Linear,
        ),
        _ => {
            return Err(ExportError::NoCicp {
                codec: Codec::Avif,
                missing: CicpPart::Transfer,
            }
            .into());
        }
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
            (
                MatrixCoefficients::BT2020NCL,
                c::MatrixCoefficients::Bt2020Ncl,
            ),
        ),
    };
    let depth = if ten_bit { 10 } else { 8 };
    let quantizer = ravif_quality_to_quantizer_0_255(quality);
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
    #[cfg(any(target_os = "android", target_os = "ios"))]
    {
        enc.tiles = std::thread::available_parallelism().map_or(1, |n| n.get().min(2));
    }
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        enc.tiles = std::thread::available_parallelism().map_or(1, |n| n.get());
    }
    let cfg = Config::new().with_encoder_config(enc);
    let (kr, kb) = kr_kb;
    let max = ((1u32 << depth) - 1) as f32;
    let full_range_ycbcr_of_samples_0_to_1 = move |r: f32, g: f32, b: f32| -> [f32; 3] {
        let y = kr * r + (1.0 - kr - kb) * g + kb * b;
        let cb = (b - y) / (2.0 * (1.0 - kb)) + 0.5;
        let cr = (r - y) / (2.0 * (1.0 - kr)) + 0.5;
        [y, cb, cr].map(|v| (v * max).round().clamp(0.0, max))
    };
    let av1 = |e: rav1e::EncoderStatus| encoder_failed(Codec::Avif)(&e);
    let fmt = ExportFormat::Avif { quality, ten_bit };
    let data = if ten_bit {
        let px = img.rgb16_for(fmt)?;
        av1_frame::<u16>(&cfg, w, h, |i| {
            let p = &px[i * 3..i * 3 + 3];
            full_range_ycbcr_of_samples_0_to_1(
                p[0] as f32 / 65535.0,
                p[1] as f32 / 65535.0,
                p[2] as f32 / 65535.0,
            )
            .map(|v| v as u16)
        })
        .map_err(av1)?
    } else {
        let px = img.rgb8_for(fmt)?;
        av1_frame::<u8>(&cfg, w, h, |i| {
            let p = &px[i * 3..i * 3 + 3];
            full_range_ycbcr_of_samples_0_to_1(
                p[0] as f32 / 255.0,
                p[1] as f32 / 255.0,
                p[2] as f32 / 255.0,
            )
            .map(|v| v as u8)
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

const AVIF_SPEED: u8 = 7;

fn av1_frame<P: rav1e::Pixel>(
    cfg: &rav1e::Config,
    w: usize,
    h: usize,
    px: impl Fn(usize) -> [P; 3] + Sync,
) -> std::result::Result<Vec<u8>, rav1e::EncoderStatus> {
    let mut ctx: rav1e::Context<P> = cfg
        .new_context()
        .map_err(|_| rav1e::EncoderStatus::Failure)?;
    let mut frame = ctx.new_frame();
    let [luma, cb, cr] = &mut frame.planes;
    let (mut luma, mut cb, mut cr) = (
        luma.mut_slice(Default::default()),
        cb.mut_slice(Default::default()),
        cr.mut_slice(Default::default()),
    );
    let rows: Vec<[&mut [P]; 3]> = (luma.rows_iter_mut())
        .zip(cb.rows_iter_mut())
        .zip(cr.rows_iter_mut())
        .take(h)
        .map(|((y, cb), cr)| [&mut y[..w], &mut cb[..w], &mut cr[..w]])
        .collect();
    crate::util::for_each_row_in_parallel(rows, w, |y, [luma, cb, cr]| {
        for x in 0..w {
            let [ly, lcb, lcr] = px(y * w + x);
            (luma[x], cb[x], cr[x]) = (ly, lcb, lcr);
        }
    });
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

    fn exif() -> Vec<u8> {
        const IFD_ENTRY_LEN: u32 = 12;
        const IFD0_AT: u32 = 8;
        const MAKE_AT: u32 = IFD0_AT + 2 + 2 * IFD_ENTRY_LEN + 4;
        const EXIF_IFD_AT: u32 = MAKE_AT + b"Prism\0".len() as u32;
        const EXPOSURE_TIME_AT: u32 = EXIF_IFD_AT + 2 + IFD_ENTRY_LEN + 4;
        let mut t = b"II*\0\x08\0\0\0".to_vec();
        assert_eq!(t.len() as u32, IFD0_AT);
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&0x010Fu16.to_le_bytes());
        t.extend_from_slice(&2u16.to_le_bytes());
        t.extend_from_slice(&6u32.to_le_bytes());
        t.extend_from_slice(&MAKE_AT.to_le_bytes());
        t.extend_from_slice(&0x8769u16.to_le_bytes());
        t.extend_from_slice(&4u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&EXIF_IFD_AT.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(b"Prism\0");
        t.extend_from_slice(&1u16.to_le_bytes());
        t.extend_from_slice(&0x829Au16.to_le_bytes());
        t.extend_from_slice(&5u16.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&EXPOSURE_TIME_AT.to_le_bytes());
        t.extend_from_slice(&0u32.to_le_bytes());
        t.extend_from_slice(&1u32.to_le_bytes());
        t.extend_from_slice(&250u32.to_le_bytes());
        t
    }

    fn decode(file: &[u8]) -> std::result::Result<image::DynamicImage, String> {
        if &file[8..12] != b"WEBP" {
            return image::load_from_memory(file).map_err(|e| e.to_string());
        }
        let (mut w, mut h) = (0, 0);
        unsafe {
            let p = libwebp_sys::WebPDecodeRGB(file.as_ptr(), file.len(), &mut w, &mut h);
            if p.is_null() {
                return Err("not a WebP".into());
            }
            let px = std::slice::from_raw_parts(p, (w * h * 3) as usize).to_vec();
            libwebp_sys::WebPFree(p as *mut _);
            Ok(image::RgbImage::from_raw(w as u32, h as u32, px)
                .unwrap()
                .into())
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
            let lossless = matches!(
                fmt,
                ExportFormat::Png8 | ExportFormat::Tiff8 | ExportFormat::WebP { quality: None }
            );
            if lossless {
                assert_eq!(
                    dec.to_rgb8().into_raw(),
                    &img.to_rgb8()[..],
                    "lossless formats give back the exact pixels: {fmt:?}"
                );
            }
            if matches!(fmt, ExportFormat::Png16 | ExportFormat::Tiff16) {
                assert_eq!(
                    dec.to_rgb16().into_raw(),
                    img.rgb16_for(fmt).unwrap(),
                    "{fmt:?}"
                );
            }
        }
    }

    #[test]
    fn a_format_refuses_pixels_of_another_depth_instead_of_widening_or_narrowing() {
        for fmt in [
            ExportFormat::Png8,
            ExportFormat::Png16,
            ExportFormat::Jpeg { quality: 90 },
            ExportFormat::WebP { quality: None },
            ExportFormat::Tiff8,
            ExportFormat::Tiff16,
            ExportFormat::Jxl {
                quality: None,
                sixteen_bit: false,
            },
            ExportFormat::Jxl {
                quality: None,
                sixteen_bit: true,
            },
            ExportFormat::Avif {
                quality: 80,
                ten_bit: false,
            },
            ExportFormat::Avif {
                quality: 80,
                ten_bit: true,
            },
        ] {
            let other = match fmt.depth() {
                ExportDepth::Eight => ExportDepth::Sixteen,
                ExportDepth::Sixteen => ExportDepth::Eight,
            };
            let err = encode(&gradient(8, 8, other), fmt, None).unwrap_err();
            assert!(
                matches!(err, EngineError::Export(ExportError::DepthMismatch { format, given }) if format == fmt && given == other),
                "{fmt:?}: {err}"
            );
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
        let file = encode(
            &img,
            ExportFormat::WebP { quality: Some(80) },
            Some(&exif()),
        )
        .unwrap();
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
        let at = exif_at as usize;
        let n = u16::from_le_bytes(file[at..at + 2].try_into().unwrap());
        assert_eq!(n, 1);
        assert_eq!(&file[at + 2..at + 4], &0x829Au16.to_le_bytes());
        let v = u32::from_le_bytes(file[at + 10..at + 14].try_into().unwrap()) as usize;
        assert_eq!(
            &file[v..v + 8],
            &[1, 0, 0, 0, 250, 0, 0, 0],
            "ExposureTime 1/250 in the Exif IFD"
        );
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
        assert!(
            at(9) < 60 && at(10) > 180,
            "the edge overshoots: {} {}",
            at(9),
            at(10)
        );
        let weak = Sharpening {
            medium: SharpenMedium::Screen,
            amount: SharpenAmount::Low,
        };
        assert!(
            weak.unsharp_mask().1 < img_strength(),
            "stronger settings sharpen more"
        );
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
    fn crop_even_compacts_odd_width_and_height_at_both_depths() {
        for depth in [ExportDepth::Eight, ExportDepth::Sixteen] {
            let mut img = gradient(5, 3, depth);
            let original = match &img.pixels {
                ExportPixels::Rgb8(p) => p.iter().map(|&v| v as u16).collect::<Vec<_>>(),
                ExportPixels::Rgb16(p) => p.clone(),
            };
            let expected: Vec<u16> = (0..2)
                .flat_map(|y| {
                    let at = y * 5 * 3;
                    original[at..at + 4 * 3].to_vec()
                })
                .collect();
            img.crop_even();
            assert_eq!(img.size, Size::new(4, 2));
            let after = match &img.pixels {
                ExportPixels::Rgb8(p) => p.iter().map(|&v| v as u16).collect::<Vec<_>>(),
                ExportPixels::Rgb16(p) => p.clone(),
            };
            assert_eq!(after, expected, "{depth:?}");
        }
    }

    #[test]
    fn the_rec2020_export_space_is_tagged_as_bt2020() {
        let s = ExportSpace::Rec2020.color_space();
        assert_eq!(cicp_primaries(&s.primaries), Some(Cicp::Bt2020));
        assert_eq!(
            jxl_enum(&s),
            Some((prism_jxl::Primaries::Rec2020, prism_jxl::Transfer::Bt709))
        );
        let t = &s.transfer;
        assert!(
            (t.decode(0.081) - 0.018).abs() < 1e-4,
            "the BT.709 curve maps 0.081 to 0.018"
        );
        assert!((t.decode(1.0) - 1.0).abs() < 1e-9);
    }
}
