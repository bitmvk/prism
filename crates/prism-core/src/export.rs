use crate::color::{
    BitDepth, ColorSpace, DynamicRange, HDR_PEAK_NITS, IccParametric, OutputTarget, Primaries,
    TransferFn,
};
use crate::error::{EngineError, Result};
use crate::geom::Size;
use std::borrow::Cow;

mod deflated_strips;
mod jpeg;
mod png;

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

    pub fn says_its_pixels_are_hdr(self) -> bool {
        matches!(self, Self::Jxl { .. } | Self::Avif { .. })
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
    Rec709Gamma22,
    Rec709Gamma24,
    DisplayP3,
    Rec2020,
    Rec2100Pq,
    Rec2100Hlg,
}

impl ExportSpace {
    pub fn dynamic_range(self) -> DynamicRange {
        match self {
            Self::Rec2100Pq | Self::Rec2100Hlg => DynamicRange::Hdr,
            _ => DynamicRange::Sdr,
        }
    }

    pub fn output(self, depth: ExportDepth) -> OutputTarget {
        OutputTarget {
            space: self.color_space(),
            bit_depth: BitDepth::U8,
            dither: depth == ExportDepth::Eight,
            peak_nits: match self.dynamic_range() {
                DynamicRange::Sdr => None,
                DynamicRange::Hdr => Some(HDR_PEAK_NITS as f32),
            },
        }
    }

    pub fn color_space(self) -> ColorSpace {
        let rec709 =
            |name, gamma| ColorSpace::new(name, Primaries::REC709, TransferFn::Gamma(gamma));
        match self {
            Self::Srgb => ColorSpace::builtin("srgb").expect("built in"),
            Self::Rec709Gamma22 => rec709("Rec. 709 gamma 2.2", 2.2),
            Self::Rec709Gamma24 => rec709("Rec. 709 gamma 2.4", 2.4),
            Self::Rec2100Pq => ColorSpace::builtin("rec2020-pq").expect("built in"),
            Self::Rec2100Hlg => ColorSpace::builtin("rec2020-hlg").expect("built in"),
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
    pub(crate) fn sigma_px(self) -> f32 {
        match self.medium {
            SharpenMedium::Screen => 0.6,
            SharpenMedium::GlossyPaper => 0.9,
            SharpenMedium::MattePaper => 1.1,
        }
    }

    pub(crate) fn strength(self) -> f32 {
        let on_the_medium = match self.medium {
            SharpenMedium::Screen => 0.5,
            SharpenMedium::GlossyPaper => 0.6,
            SharpenMedium::MattePaper => 0.9,
        };
        let chosen = match self.amount {
            SharpenAmount::Low => 0.6,
            SharpenAmount::Standard => 1.0,
            SharpenAmount::High => 1.5,
        };
        on_the_medium * chosen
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

    pub fn crop_even(&mut self) -> Result<()> {
        let (w, h) = (self.size.w & !1, self.size.h & !1);
        if w == 0 || h == 0 {
            return Err(ExportError::NoEvenSize { size: self.size }.into());
        }
        if (w, h) == (self.size.w, self.size.h) {
            return Ok(());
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
        Ok(())
    }
}

fn u16_to_u8(v: u16) -> u8 {
    ((v as u32 * 255 + 32767) / 65535) as u8
}

#[derive(Debug, thiserror::Error)]
pub enum ExportError {
    #[error("export: the image is empty")]
    Empty,
    #[error("export: a {}×{} photo is too small for a format whose sides are even", .size.w, .size.h)]
    NoEvenSize { size: Size },
    #[error("export: {format:?} holds {:?}-bit samples but the image has {given:?}-bit ones", .format.depth())]
    DepthMismatch {
        format: ExportFormat,
        given: ExportDepth,
    },
    #[error("export: {format:?} has no way to say its pixels are HDR")]
    NotAnHdrFormat { format: ExportFormat },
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
    if !has_matrix_trc_profile && !fmt.says_its_pixels_are_hdr() {
        return Err(ExportError::NotAnHdrFormat { format: fmt }.into());
    }
    let icc = has_matrix_trc_profile.then(|| crate::icc::write(&img.space));
    match fmt {
        ExportFormat::Jpeg { quality } => {
            jpeg::encode(img.rgb8_for(fmt)?, img.size, quality, icc.as_deref(), exif)
        }
        ExportFormat::Png8 => png::encode(
            png::Samples::Eight(img.rgb8_for(fmt)?),
            img.size,
            icc.as_deref(),
            exif,
        ),
        ExportFormat::Png16 => png::encode(
            png::Samples::Sixteen(img.rgb16_for(fmt)?),
            img.size,
            icc.as_deref(),
            exif,
        ),
        ExportFormat::WebP { quality } => {
            webp(img.rgb8_for(fmt)?, w, h, quality, icc.as_deref(), exif)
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
        TransferFn::Pq => T::Pq {
            brightest_nits: HDR_PEAK_NITS as f32,
        },
        TransferFn::Hlg => T::Hlg {
            brightest_nits: HDR_PEAK_NITS as f32,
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

fn webp(
    rgb: &[u8],
    w: u32,
    h: u32,
    quality: Option<u8>,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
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
    let bitstream = unsafe { std::slice::from_raw_parts(out, len) };
    let file = webp_with_metadata(bitstream, w, h, icc, exif);
    unsafe { libwebp_sys::WebPFree(out.cast()) };
    Ok(file)
}

fn webp_with_metadata(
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

struct TiffMetadata<'a> {
    ifd0: Vec<ExifEntry>,
    icc: Option<&'a [u8]>,
    exif_at: Option<u32>,
    gps_at: Option<u32>,
}

impl<'a> TiffMetadata<'a> {
    fn write_sub_directories<W: std::io::Write + std::io::Seek>(
        encoder: &mut tiff::encoder::TiffEncoder<W>,
        icc: Option<&'a [u8]>,
        exif: Option<&[u8]>,
    ) -> Result<Self> {
        let [ifd0, exif_ifd, gps_ifd] = exif.and_then(exif_dirs).unwrap_or_default();
        Ok(Self {
            ifd0,
            icc,
            exif_at: write_sub_ifd(encoder, &exif_ifd)?,
            gps_at: write_sub_ifd(encoder, &gps_ifd)?,
        })
    }

    fn write_tags<W: std::io::Write + std::io::Seek>(
        &self,
        d: &mut tiff::encoder::DirectoryEncoder<'_, W, tiff::encoder::TiffKindStandard>,
    ) -> Result<()> {
        use tiff::tags::{Tag, Type};
        let tf = |e: tiff::TiffError| encoder_failed(Codec::Tiff)(&e);
        let mut dir = tiff::Directory::empty();
        for e in &self.ifd0 {
            if let Some(ty) = Type::from_u16(e.typ) {
                let entry = d.write_entry_bytes(ty, &e.data).map_err(tf)?;
                dir.extend([(Tag::from_u16_exhaustive(e.tag), entry)]);
            }
        }
        if let Some(icc) = self.icc {
            let entry = d.write_entry_bytes(Type::UNDEFINED, icc).map_err(tf)?;
            dir.extend([(Tag::IccProfile, entry)]);
        }
        d.extend_from(&dir);
        if let Some(at) = self.exif_at {
            d.write_tag(Tag::ExifDirectory, at).map_err(tf)?;
        }
        if let Some(at) = self.gps_at {
            d.write_tag(Tag::GpsDirectory, at).map_err(tf)?;
        }
        Ok(())
    }
}

fn write_sub_ifd<W: std::io::Write + std::io::Seek>(
    encoder: &mut tiff::encoder::TiffEncoder<W>,
    entries: &[ExifEntry],
) -> Result<Option<u32>> {
    use tiff::tags::{Tag, Type};
    let tf = |e: tiff::TiffError| encoder_failed(Codec::Tiff)(&e);
    if entries.is_empty() {
        return Ok(None);
    }
    let mut d = encoder.extra_directory().map_err(tf)?;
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
}

fn tiff(
    img: &ExportImage,
    fmt: ExportFormat,
    icc: Option<&[u8]>,
    exif: Option<&[u8]>,
) -> Result<Vec<u8>> {
    use tiff::encoder::{TiffEncoder, colortype};
    let mut cursor = std::io::Cursor::new(Vec::new());
    let mut enc = TiffEncoder::new(&mut cursor).map_err(|e| encoder_failed(Codec::Tiff)(&e))?;
    let metadata = TiffMetadata::write_sub_directories(&mut enc, icc, exif)?;
    if fmt == ExportFormat::Tiff16 {
        let samples = img.rgb16_for(fmt)?;
        deflated_strips::write_image::<colortype::RGB16, _>(&mut enc, img.size, samples, |d| {
            metadata.write_tags(d)
        })?;
    } else {
        let samples = img.rgb8_for(fmt)?;
        deflated_strips::write_image::<colortype::RGB8, _>(&mut enc, img.size, samples, |d| {
            metadata.write_tags(d)
        })?;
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

#[allow(deprecated)]
const AVIF_GAMMA_2_2: avif_serialize::constants::TransferCharacteristics =
    avif_serialize::constants::TransferCharacteristics::Bt470M;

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
        TransferFn::Gamma(2.2) => (TransferCharacteristics::BT470M, AVIF_GAMMA_2_2),
        TransferFn::Linear => (
            TransferCharacteristics::Linear,
            c::TransferCharacteristics::Linear,
        ),
        TransferFn::Pq => (
            TransferCharacteristics::SMPTE2084,
            c::TransferCharacteristics::Smpte2084,
        ),
        TransferFn::Hlg => (
            TransferCharacteristics::HLG,
            c::TransferCharacteristics::Hlg,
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
    #[cfg(target_os = "android")]
    {
        enc.tiles = std::thread::available_parallelism().map_or(1, |n| n.get().min(2));
    }
    #[cfg(not(target_os = "android"))]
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
    crate::parallel::for_each_row_in_parallel(rows, w, |y, [luma, cb, cr]| {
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

    const TEN_BIT_AVIF: ExportFormat = ExportFormat::Avif {
        quality: 80,
        ten_bit: true,
    };
    const SIXTEEN_BIT_JXL: ExportFormat = ExportFormat::Jxl {
        quality: None,
        sixteen_bit: true,
    };

    #[test]
    fn a_rec_709_avif_says_its_gamma_is_2_2_and_refuses_a_gamma_it_cannot_name() {
        const BT709_PRIMARIES: u8 = 1;
        const BT709_MATRIX: u8 = 1;
        const GAMMA_2_2: u8 = 4;
        let mut img = gradient(24, 16, ExportDepth::Sixteen);
        img.space = ExportSpace::Rec709Gamma22.color_space();
        let avif = encode(&img, TEN_BIT_AVIF, None).unwrap();
        let at = avif.windows(8).position(|w| w == b"colrnclx");
        let at = at.expect("a colour box") + 8 + 1;
        assert_eq!(
            avif[at..at + 5],
            [BT709_PRIMARIES, 0, GAMMA_2_2, 0, BT709_MATRIX]
        );
        img.space = ExportSpace::Rec709Gamma24.color_space();
        assert!(encode(&img, TEN_BIT_AVIF, None).is_err());
    }

    #[test]
    fn hdr_files_say_which_curve_their_pixels_use() {
        const BT2020_PRIMARIES: u8 = 9;
        const BT2020_MATRIX: u8 = 9;
        for (space, transfer) in [(ExportSpace::Rec2100Pq, 16), (ExportSpace::Rec2100Hlg, 18)] {
            let mut img = gradient(24, 16, ExportDepth::Sixteen);
            img.space = space.color_space();
            let avif = encode(&img, TEN_BIT_AVIF, None).unwrap();
            let nclx = [BT2020_PRIMARIES, 0, transfer, 0, BT2020_MATRIX];
            let at = avif.windows(8).position(|w| w == b"colrnclx");
            let at = at.expect("a colour box") + 8 + 1;
            assert_eq!(avif[at..at + 5], nclx, "{space:?}");
            let (primaries, curve) = jxl_enum(&img.space).expect("libjxl names it");
            assert_eq!(primaries, prism_jxl::Primaries::Rec2020);
            let brightest_nits = HDR_PEAK_NITS as f32;
            assert_eq!(
                curve,
                match space {
                    ExportSpace::Rec2100Pq => prism_jxl::Transfer::Pq { brightest_nits },
                    _ => prism_jxl::Transfer::Hlg { brightest_nits },
                }
            );
            encode(&img, SIXTEEN_BIT_JXL, None).unwrap();
        }
    }

    #[test]
    fn a_format_that_cannot_say_its_pixels_are_hdr_refuses_them() {
        for fmt in [
            ExportFormat::Png16,
            ExportFormat::Tiff16,
            ExportFormat::Jpeg { quality: 90 },
            ExportFormat::WebP { quality: None },
        ] {
            let mut img = gradient(8, 8, fmt.depth());
            img.space = ExportSpace::Rec2100Pq.color_space();
            let err = encode(&img, fmt, None).unwrap_err();
            let refused = matches!(
                err,
                EngineError::Export(ExportError::NotAnHdrFormat { format }) if format == fmt
            );
            assert!(refused, "{fmt:?}: {err}");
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
    fn stronger_amounts_and_rougher_media_sharpen_more() {
        let sharpening = |medium, amount| Sharpening { medium, amount };
        for medium in [
            SharpenMedium::Screen,
            SharpenMedium::GlossyPaper,
            SharpenMedium::MattePaper,
        ] {
            let strengths = [
                SharpenAmount::Low,
                SharpenAmount::Standard,
                SharpenAmount::High,
            ]
            .map(|amount| sharpening(medium, amount).strength());
            assert!(strengths.is_sorted_by(|a, b| a < b), "{strengths:?}");
        }
        let on = |medium| sharpening(medium, SharpenAmount::Standard);
        let (screen, matte) = (on(SharpenMedium::Screen), on(SharpenMedium::MattePaper));
        assert!(screen.strength() < matte.strength() && screen.sigma_px() < matte.sigma_px());
    }

    #[test]
    fn crop_even_drops_the_odd_column_and_row() {
        let mut img = gradient(5, 3, ExportDepth::Eight);
        let before = img.to_rgb8().into_owned();
        img.crop_even().unwrap();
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
            img.crop_even().unwrap();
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
