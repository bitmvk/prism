mod container;
mod dng_tags;
mod highlights;

use crate::calibration::CameraCalibration;
use crate::color::{Cct, Primaries};
use crate::dng::{Layout, Stage};
use crate::edit::SourceId;
use crate::geom::{Mat3, Size};
use crate::io::{
    Cfa, CodePixel, CodePixels, GainMap, GainRows, IoError, LensInfo, LensWarp, LightReference,
    Mosaic, Rgb8Pixels, SourceImage, SourcePixels,
};
use crate::noise::{MeasuredPixels, NoiseModel};
use crate::parallel::fill_rows_in_parallel;
pub use container::{HEAD_WITH_ANY_RAW_SIGNATURE_BYTES, has_raw_signature, is_raw_name};
use dng_tags::DngTags;
use highlights::{Highlights, SensorFrame, SiteLayout};
use rawler::RawImage;
use rawler::decoders::{Orientation, RawDecodeParams, WellKnownIFD};
use rawler::rawimage::{RawImageData, RawPhotometricInterpretation};
use rawler::rawsource::RawSource;
use rawler::tags::{DngTag, ExifTag};
use std::ops::Range;
use std::sync::Arc;

#[derive(Clone, Debug)]
pub(crate) enum Original {
    BinnedRaw(OriginalRaw),
    QuickBinned { bin: u32 },
    FullRes(Box<FullRes>),
}

#[derive(Clone, Debug)]
pub(crate) struct OriginalRaw {
    #[cfg(feature = "test-util")]
    pub(crate) size: Size,
    pub(crate) bin: u32,
    pub(crate) bytes: Arc<Vec<u8>>,
}

#[derive(Clone, Debug)]
pub(crate) struct FullRes {
    dev: Develop,
    tables: RowTables,
    data: RawImageData,
}

impl FullRes {
    fn new(dev: Develop, data: RawImageData) -> Self {
        Self {
            tables: dev.row_tables(),
            dev,
            data,
        }
    }

    pub(crate) fn read_rgba_row(&self, first_x: usize, y: usize, row: &mut [[f32; 4]]) {
        match (&self.data).into() {
            DevData::U16(d) => self.dev.texel_row(d, &self.tables, first_x, y, row),
            DevData::F32(d) => self.dev.texel_row(d, &self.tables, first_x, y, row),
        }
    }

    pub(crate) fn read_mosaic_row(&self, first_x: usize, y: usize, row: &mut [f32]) {
        assert_eq!(
            self.dev.kind,
            DevKind::Cfa,
            "only a CFA sensor develops to single-channel mosaic rows"
        );
        let levels = &self.tables.levels;
        match (&self.data).into() {
            DevData::U16(d) => self.dev.mosaic_row(d, levels, first_x, y, row),
            DevData::F32(d) => self.dev.mosaic_row(d, levels, first_x, y, row),
        }
    }
}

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
    pub(crate) fn transposes(&self) -> bool {
        matches!(
            self,
            Orient::Transpose | Orient::Rotate90 | Orient::Transverse | Orient::Rotate270
        )
    }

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

pub(crate) fn parse_the_camera_catalog_in_the_background() {
    static PARSING: std::sync::Once = std::sync::Once::new();
    PARSING.call_once(|| {
        let parsed_by_the_first_decode_without_a_thread = std::thread::Builder::new()
            .name("rawler camera catalog".into())
            .spawn(rawler::force_initialization);
        drop(parsed_by_the_first_decode_without_a_thread);
    });
}

pub(crate) fn raw_aspect(bytes: Arc<Vec<u8>>) -> Result<Option<f32>, IoError> {
    if container::rules_out_raw(&bytes) {
        return Ok(None);
    }
    let inspected = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let src = RawSource::new_from_shared_vec(bytes);
        let Ok(decoder) = rawler::get_decoder(&src) else {
            return Ok(None);
        };
        let ifd = decoder
            .ifd(WellKnownIFD::Raw)
            .ok()
            .flatten()
            .or_else(|| decoder.ifd(WellKnownIFD::Root).ok().flatten());
        let Some(ifd) = ifd else {
            return Ok(None);
        };
        let dims = ifd
            .get_entry(DngTag::DefaultCropSize)
            .and_then(|e| {
                let (w, h) = (e.force_f32(0), e.force_f32(1));
                (w > 0.0 && h > 0.0).then_some((w, h))
            })
            .or_else(|| {
                let w = ifd
                    .get_entry(rawler::tags::TiffCommonTag::ImageWidth)?
                    .force_f32(0);
                let h = ifd
                    .get_entry(rawler::tags::TiffCommonTag::ImageLength)?
                    .force_f32(0);
                (w > 0.0 && h > 0.0).then_some((w, h))
            });
        let Some((w, h)) = dims else {
            return Ok(None);
        };
        let ori = file_orientation(decoder.as_ref(), &src, None).unwrap_or(Orientation::Normal);
        let (w, h) = if orient_from_rawler(ori).transposes() {
            (h, w)
        } else {
            (w, h)
        };
        Ok(Some(w / h))
    }));
    match inspected {
        Ok(res) => res,
        Err(_) => Err(IoError::Decode(
            "raw header aspect decoder panicked on this file".into(),
        )),
    }
}

type Preview = Option<(Size, Vec<u8>)>;

pub(crate) fn embedded_preview_at_least(
    file: impl Fn() -> Result<Arc<Vec<u8>>, IoError>,
    min_px: u32,
) -> Result<Preview, IoError> {
    let extracted = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let Some(raw) = RawWithPreviews::found_in(file()?) else {
            return Ok(None);
        };
        let Some(cut_out) = raw.smallest_jpeg_at_least(min_px) else {
            return Ok(raw.best_preview(min_px));
        };
        drop(raw);
        let preview = cut_out.decoded(min_px);
        if preview.is_some() {
            return Ok(preview);
        }
        Ok(RawWithPreviews::found_in(file()?).and_then(|raw| raw.best_preview(min_px)))
    }));
    match extracted {
        Ok(res) => res,
        Err(_) => Err(IoError::Decode(
            "raw embedded preview decoder panicked on this file".into(),
        )),
    }
}

struct JpegCutOut {
    jpeg: Vec<u8>,
    orientation: Option<Orientation>,
}

impl JpegCutOut {
    fn decoded(self, min_px: u32) -> Preview {
        let img = decode_jpeg_at_least(&self.jpeg, min_px)?;
        drop(self.jpeg);
        Some(upright_rgba(img, self.orientation))
    }
}

fn upright_rgba(mut img: image::DynamicImage, orientation: Option<Orientation>) -> (Size, Vec<u8>) {
    if let Some(ori) = orientation
        && let Some(ori) = image::metadata::Orientation::from_exif(ori.to_u16() as u8)
    {
        img.apply_orientation(ori);
    }
    let rgba = img.into_rgba8();
    (Size::new(rgba.width(), rgba.height()), rgba.into_raw())
}

struct RawWithPreviews {
    bytes: Arc<Vec<u8>>,
    src: RawSource,
    decoder: Box<dyn rawler::decoders::Decoder>,
    jpegs: Vec<EmbeddedJpeg>,
}

impl RawWithPreviews {
    fn found_in(bytes: Arc<Vec<u8>>) -> Option<Self> {
        if container::rules_out_raw(&bytes) {
            return None;
        }
        let src = RawSource::new_from_shared_vec(bytes.clone());
        let decoder = rawler::get_decoder(&src).ok()?;
        let jpegs = embedded_jpegs(&bytes);
        Some(Self {
            bytes,
            src,
            decoder,
            jpegs,
        })
    }

    fn orientation(&self) -> Option<Orientation> {
        file_orientation(self.decoder.as_ref(), &self.src, None)
    }

    fn smallest_jpeg_at_least(&self, min_px: u32) -> Option<JpegCutOut> {
        let jpeg = self.jpegs.iter().find(|j| j.long >= min_px)?;
        let onwards = &self.bytes[jpeg.start..];
        let length = jpeg_length(onwards).unwrap_or(onwards.len());
        Some(JpegCutOut {
            jpeg: onwards[..length].to_vec(),
            orientation: self.orientation(),
        })
    }

    fn best_preview(&self, min_px: u32) -> Preview {
        let long = |img: &image::DynamicImage| img.width().max(img.height());
        let mut best = self
            .jpegs
            .iter()
            .filter(|j| j.long >= min_px)
            .find_map(|j| decode_jpeg_at_least(&self.bytes[j.start..], min_px));
        if best.is_none() {
            let params = RawDecodeParams::default();
            for kind in 0..3 {
                let img = match kind {
                    0 => self.decoder.thumbnail_image(&self.src, &params),
                    1 => self.decoder.preview_image(&self.src, &params),
                    _ => self.decoder.full_image(&self.src, &params),
                };
                let Ok(Some(img)) = img else {
                    continue;
                };
                if img.width() == 0 || img.height() == 0 {
                    continue;
                }
                if long(&img) >= min_px {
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
        let best_long = best.as_ref().map_or(0, long);
        if best_long < min_px
            && let Some(img) = self
                .jpegs
                .iter()
                .rev()
                .filter(|j| j.long > best_long)
                .find_map(|j| decode_jpeg_at_least(&self.bytes[j.start..], min_px))
        {
            best = Some(img);
        }
        Some(upright_rgba(best?, self.orientation()))
    }
}

struct EmbeddedJpeg {
    start: usize,
    long: u32,
}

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
    static JPEG_DECODES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static WATCHED_FILE: std::cell::RefCell<WatchedFile> = std::cell::RefCell::default();
}

#[cfg(test)]
#[derive(Default)]
struct WatchedFile {
    file: std::sync::Weak<Vec<u8>>,
    held_while_decoding: bool,
}

fn decode_jpeg_at_least(b: &[u8], min_px: u32) -> Option<image::DynamicImage> {
    #[cfg(test)]
    {
        JPEG_DECODES.with(|n| n.set(n.get() + 1));
        WATCHED_FILE.with_borrow_mut(|watched| {
            watched.held_while_decoding |= watched.file.strong_count() > 0;
        });
    }
    let scaled = || {
        let mut d = jpeg_decoder::Decoder::new(b);
        const MAX_DECODING_BUFFER_BYTES: usize = 512 << 20;
        d.set_max_decoding_buffer_size(MAX_DECODING_BUFFER_BYTES);
        d.read_info().ok()?;
        let info = d.info()?;
        let (w, h) = (info.width as u32, info.height as u32);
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

fn no_colour_frame_can_follow(marker: u8) -> bool {
    let lossless_or_arithmetic_frame =
        matches!(marker, 0xC3 | 0xC5..=0xC7 | 0xC9..=0xCB | 0xCD..=0xCF);
    let scan_end_or_second_start = matches!(marker, 0xD0..=0xDA);
    let lengthless_marker = matches!(marker, 0x00 | 0x01);
    lossless_or_arithmetic_frame || scan_end_or_second_start || lengthless_marker
}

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
            m if no_colour_frame_can_follow(m) => return None,
            _ if len < 2 => return None,
            _ => at += 2 + len,
        }
    }
}

fn jpeg_length(b: &[u8]) -> Option<usize> {
    const MARKER_BYTES: usize = 2;
    let mut at = MARKER_BYTES;
    loop {
        at += memchr::memchr(0xFF, b.get(at..)?)?;
        match *b.get(at + 1)? {
            0xFF => at += 1,
            0xD9 => return Some(at + MARKER_BYTES),
            0x00 | 0x01 | 0xD0..=0xD8 => at += MARKER_BYTES,
            _ => {
                let segment = u16::from_be_bytes([*b.get(at + 2)?, *b.get(at + 3)?]);
                at += MARKER_BYTES + segment as usize;
            }
        }
    }
}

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

pub(crate) const QUICK_BIN_TARGET_LONG: u32 = 3200;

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
    const X_TRANS_MIN_LONG: u32 = 800;
    let min_ok = if period > 2 {
        X_TRANS_MIN_LONG
    } else {
        MIN_LONG
    };
    if long.div_ceil(n) < min_ok {
        return None;
    }
    Some(n)
}

fn binned_codes<P: CodePixel>(
    rgb8: &Rgb8Pixels,
    codes: &[P],
    size: Size,
    bin: usize,
) -> Vec<[f32; 4]> {
    let width = size.w as usize;
    binned_rgba(size, bin, |y, row| {
        for (texel, code) in row.iter_mut().zip(&codes[y * width..]) {
            *texel = rgb8.linear(code.rgba());
        }
    })
}

fn binned_rgba(
    size: Size,
    bin: usize,
    read_row: impl Fn(usize, &mut [[f32; 4]]) + Sync,
) -> Vec<[f32; 4]> {
    let (w, h) = (size.w as usize, size.h as usize);
    let (bw, bh) = (w.div_ceil(bin), h.div_ceil(bin));
    let mut out = vec![[0.0f32; 4]; bw * bh];
    fill_rows_in_parallel(&mut out, bw, |by, sums| {
        let ys = by * bin..(by * bin + bin).min(h);
        let rows = ys.len();
        let mut texels = vec![[0.0f32; 4]; w];
        for y in ys {
            read_row(y, &mut texels);
            for (sum, pixels) in sums.iter_mut().zip(texels.chunks(bin)) {
                for texel in pixels {
                    sum.iter_mut().zip(texel).for_each(|(s, v)| *s += v);
                }
            }
        }
        for (sum, pixels) in sums.iter_mut().zip(texels.chunks(bin)) {
            let per_pixel = 1.0 / (pixels.len() * rows) as f32;
            *sum = sum.map(|s| s * per_pixel);
        }
    });
    out
}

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
            let mut out = vec![0.0f32; bw * bh];
            let mut per_colour_offsets: [Vec<(usize, usize)>; 3] = Default::default();
            for dy in 0..ph {
                for dx in 0..pw {
                    let c = cfa.color_at(dx as u32, dy as u32).min(2) as usize;
                    per_colour_offsets[c].push((dx, dy));
                }
            }
            let cells_x = bin_u / pw;
            let cells_y = bin_u / ph;
            let fast_aligned = bin_u.is_multiple_of(pw) && bin_u.is_multiple_of(ph);
            fill_rows_in_parallel(&mut out, bw, |by, binned_row| {
                let y_in_bounds = fast_aligned && (by + 1) * bin_u <= sh;
                let ys = cfa_window(by, bin_u, sh);
                let mut data = vec![0.0f32; sw * ys.len()];
                for (row, y) in data.chunks_mut(sw).zip(ys.clone()) {
                    src.read_mosaic_row(0, y, row);
                }
                for (bx, binned) in binned_row.iter_mut().enumerate() {
                    let target = cfa.color_at(bx as u32, by as u32).min(2);
                    if y_in_bounds && (bx + 1) * bin_u <= sw {
                        let x0 = bx * bin_u;
                        let pts = &per_colour_offsets[target as usize];
                        let mut sum = 0.0f32;
                        let cnt = (cells_y * cells_x * pts.len()) as f32;
                        for cy in 0..cells_y {
                            let base_y = cy * ph;
                            for &(dx, dy) in pts {
                                let row = (base_y + dy) * sw + x0 + dx;
                                for cx in 0..cells_x {
                                    sum += data[row + cx * pw];
                                }
                            }
                        }
                        *binned = if cnt > 0.0 { sum / cnt } else { 0.0 };
                    } else {
                        let xs = cfa_window(bx, bin_u, sw);
                        let mut sum = 0.0f32;
                        let mut cnt = 0u32;
                        for y in ys.clone() {
                            let row = (y - ys.start) * sw;
                            for x in xs.clone() {
                                if cfa.color_at(x as u32, y as u32) == target {
                                    sum += data[row + x];
                                    cnt += 1;
                                }
                            }
                        }
                        *binned = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
                    }
                }
            });
            SourcePixels::Mosaic(Mosaic {
                cfa: m.cfa.clone(),
                data: out,
                wb: m.wb,
                cam_to_xyz: m.cam_to_xyz,
                noise: m
                    .noise
                    .averaged_over(m.cfa.samples_averaged_by_binning(bin)),
            })
        }
        SourcePixels::Rgb(_) => SourcePixels::Rgb(binned_rgba(src.size, bin_u, |y, row| {
            src.read_rgba_row(0, y, row)
        })),
        SourcePixels::Rgb8(rgb8) => SourcePixels::Rgb(match rgb8.pixels() {
            CodePixels::Grey(codes) => binned_codes(rgb8, codes, src.size, bin_u),
            CodePixels::GreyAlpha(codes) => binned_codes(rgb8, codes, src.size, bin_u),
            CodePixels::Rgb(codes) => binned_codes(rgb8, codes, src.size, bin_u),
            CodePixels::Rgba(codes) => binned_codes(rgb8, codes, src.size, bin_u),
        }),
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
    img.camera = src.camera.clone();
    img.light = src.light;
    img.shading = match (&src.shading, &src.pixels) {
        (Some(g), SourcePixels::Mosaic(m)) if binnable(g, &m.cfa) => Some(g.clone()),
        _ => None,
    };
    img.lens_warp = src.lens_warp.clone();
    img.original = Some(Original::QuickBinned {
        bin: src.bin_factor().saturating_mul(bin.max(1)),
    });
    img
}

pub fn decode(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
) -> Result<Option<SourceImage>, IoError> {
    decode_with_limit(id, content_hash, bytes, SourceImage::DEFAULT_MAX_MEGAPIXELS)
}

pub fn decode_with_limit(
    id: SourceId,
    content_hash: u64,
    bytes: Arc<Vec<u8>>,
    max_megapixels: u32,
) -> Result<Option<SourceImage>, IoError> {
    read(bytes, max_megapixels)?
        .map(|raw| raw.develop(id, || content_hash))
        .transpose()
}

pub(crate) struct ReadRaw {
    data: RawImageData,
    dev: Develop,
    metadata: Metadata,
    over_cap: Option<OverCap>,
}

struct OverCap {
    bin: u32,
    bytes: Arc<Vec<u8>>,
}

pub(crate) fn read(bytes: Arc<Vec<u8>>, max_megapixels: u32) -> Result<Option<ReadRaw>, IoError> {
    if container::rules_out_raw(&bytes) {
        return Ok(None);
    }
    let src = RawSource::new_from_shared_vec(bytes.clone());
    let Some(opened) = decode_real(&src)? else {
        return Ok(None);
    };
    let capture = opened.capture(&src);
    let dev = Develop::of_capture(&opened.raw, &capture, &bytes)?;
    let full_size = dev.size();
    let over_cap = over_cap(full_size.w, full_size.h, max_megapixels).then(|| OverCap {
        bin: bin_factor(full_size.w, full_size.h, dev.period(), max_megapixels),
        bytes: bytes.clone(),
    });
    let metadata = Metadata::of(capture, &dev, &bytes, over_cap.is_some());
    Ok(Some(ReadRaw {
        data: opened.raw.data,
        dev,
        metadata,
        over_cap,
    }))
}

impl ReadRaw {
    pub(crate) fn develop(
        mut self,
        id: SourceId,
        wait_for_the_content_hash: impl FnOnce() -> u64,
    ) -> Result<SourceImage, IoError> {
        self.dev.find_highlights((&self.data).into());
        let full_size = self.dev.size();
        let (pixels, primaries, size, original) = match self.over_cap {
            None => {
                let developed_as_it_is_read = match self.dev.kind {
                    DevKind::Cfa => SourcePixels::Mosaic(self.dev.mosaic(Vec::new(), UNBINNED)),
                    DevKind::LinearRgb | DevKind::Mono => SourcePixels::Rgb(Vec::new()),
                };
                let primaries = self.dev.primaries();
                let full_res = FullRes::new(self.dev, self.data);
                let original = Original::FullRes(Box::new(full_res));
                (developed_as_it_is_read, primaries, full_size, original)
            }
            Some(OverCap { bin, bytes }) => {
                let (pixels, primaries, size) = self.dev.binned((&self.data).into(), bin)?;
                let original = Original::BinnedRaw(OriginalRaw {
                    #[cfg(feature = "test-util")]
                    size: full_size,
                    bin,
                    bytes,
                });
                (pixels, primaries, size, original)
            }
        };
        let content_hash = wait_for_the_content_hash();
        let mut img = SourceImage::new(id, content_hash, size, primaries, pixels);
        self.metadata.attach(&mut img);
        img.original = Some(original);
        Ok(img)
    }
}

pub(crate) fn decode_full(
    id: SourceId,
    content_hash: u64,
    bytes: &Arc<Vec<u8>>,
) -> Result<SourceImage, IoError> {
    const NO_CAP: u32 = 0;
    read(bytes.clone(), NO_CAP)?
        .ok_or_else(|| IoError::Decode("not a raw file".into()))?
        .develop(id, || content_hash)
}

#[derive(Default)]
struct Capture {
    dng: DngTags,
    lens: Option<LensInfo>,
    iso: Option<f32>,
}

fn lens_info(opened: &OpenedRaw, src: &RawSource) -> Option<LensInfo> {
    let ifd = |wk| opened.decoder.ifd(wk).ok().flatten();
    let exif_ifd = ifd(WellKnownIFD::Exif);
    let root_ifd = ifd(WellKnownIFD::Root);
    let m = opened.metadata(src)?;
    let exif = &m.exif;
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
        let apex_to_f_number = |av: f32| 2f32.powf(av / 2.0);
        exif.aperture_value
            .as_ref()
            .and_then(ratio)
            .map(apex_to_f_number)
    });
    let f35 = [&exif_ifd, &root_ifd]
        .into_iter()
        .flatten()
        .find_map(|i| i.get_entry(ExifTag::FocalLengthIn35mmFormat))
        .map(|e| e.value.force_usize(0) as f32)
        .filter(|v| *v > 0.0);
    Some(LensInfo {
        camera_make: m.make.clone(),
        camera_model: m.model.clone(),
        lens_make,
        lens_model,
        focal_length,
        f_number,
        crop_factor: f35.zip(focal_length).map(|(e, f)| e / f),
    })
}

fn exif_iso(exif: &rawler::exif::Exif) -> Option<f32> {
    let short_tag_overflows_at = u16::MAX;
    exif.iso_speed_ratings
        .filter(|iso| *iso != short_tag_overflows_at)
        .map(f32::from)
        .or(exif.iso_speed.map(|iso| iso as f32))
        .filter(|iso| *iso > 0.0)
}

fn or_default_when_the_decoder_panics<T: Default>(read: impl FnOnce() -> T) -> T {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(read)).unwrap_or_default()
}

struct Metadata {
    as_shot: Option<Cct>,
    camera: Option<Arc<CameraCalibration>>,
    lens: Option<Arc<LensInfo>>,
    shading: Option<Arc<GainMap>>,
    lens_warp: Option<Arc<LensWarp>>,
}

impl Metadata {
    fn of(capture: Capture, dev: &Develop, bytes: &[u8], binned: bool) -> Self {
        let opcodes = capture.dng.bytes(DngTag::OpcodeList3);
        let lens_warp = or_default_when_the_decoder_panics(|| {
            dng_lens_warp(dev, opcodes.as_deref()).or_else(|| {
                crate::warp::vendor::lens_warp(bytes, dev.vendor_frame(&capture.dng).as_ref()?)
            })
        });
        Self {
            as_shot: dev.as_shot,
            camera: dev.calibration.clone(),
            lens: capture.lens.map(Arc::new),
            shading: (dev.mosaic_shading.clone()).filter(|g| !binned || binnable(g, dev.cfa())),
            lens_warp: lens_warp.map(Arc::new),
        }
    }

    fn attach(self, img: &mut SourceImage) {
        img.as_shot = self.as_shot;
        img.camera = self.camera;
        img.light = LightReference::Scene;
        img.lens = self.lens;
        img.shading = self.shading;
        img.lens_warp = self.lens_warp;
    }
}

fn dng_lens_warp(dev: &Develop, list3: Option<&[u8]>) -> Option<LensWarp> {
    let warps = crate::dng::parse_warps(list3?);
    if warps.is_empty() {
        return None;
    }
    crate::dng::to_lens_warp(&warps, &dev.stage_frame()?)
}

pub(crate) fn binnable(g: &GainMap, cfa: &Cfa) -> bool {
    let [pw, ph] = g.period();
    cfa.width.is_multiple_of(pw) && cfa.height.is_multiple_of(ph)
}

struct DngShading<'a> {
    dev: &'a Develop,
    lists: [Option<Vec<u8>>; 2],
}

impl DngShading<'_> {
    fn of_sensor_colour(
        &self,
        first_stage: Stage,
        colour: &dyn Fn(u32, u32) -> u8,
        cfa_period: [u32; 2],
    ) -> Option<GainMap> {
        let frame = self.dev.stage_frame()?;
        let layouts: Vec<(Stage, Layout, Vec<crate::dng::OpcodeGainMap>)> = self
            .lists
            .iter()
            .zip([first_stage, Stage::Rgb])
            .filter_map(|(list, stage)| {
                let maps = crate::dng::parse_gain_maps(list.as_deref()?);
                let layout = Layout {
                    stage: frame.stage,
                    crop_origin: frame.crop_origin,
                    crop: frame.crop,
                    orientation: frame.orientation,
                    color: colour,
                    cfa_period,
                };
                (!maps.is_empty()).then_some((stage, layout, maps))
            })
            .collect();
        let maps = crate::dng::to_gain_map(&layouts);
        let vignettes: Vec<_> = self
            .lists
            .iter()
            .flat_map(|l| crate::dng::parse_vignettes(l.as_deref().unwrap_or_default()))
            .map(|v| (v, frame))
            .collect();
        match crate::dng::vignette_grid(&vignettes) {
            Some(radial) => Some(crate::dng::with_radial(maps, radial)),
            None => maps,
        }
        .map(crate::dng::within_the_gains_shading_tools_accept)
    }

    fn of_mosaic(&self) -> Option<GainMap> {
        let (_, flat, pw, ph) = self.dev.cfa.as_ref()?;
        let colour = |x: u32, y: u32| {
            flat[((self.dev.y0 + y as usize) % ph) * pw + (self.dev.x0 + x as usize) % pw].min(2)
        };
        self.of_sensor_colour(Stage::Cfa, &colour, [*pw as u32, *ph as u32])
    }

    fn of_planes(&self) -> PlaneGains {
        std::array::from_fn(|plane| {
            self.of_sensor_colour(Stage::Rgb, &|_, _| plane as u8, [1, 1])
                .map(Arc::new)
        })
    }
}

type PlaneGains = [Option<Arc<GainMap>>; 3];

fn over_cap(w: u32, h: u32, max_megapixels: u32) -> bool {
    max_megapixels > 0 && w as u64 * h as u64 > max_megapixels as u64 * crate::io::PX_PER_MEGAPIXEL
}

struct OpenedRaw {
    decoder: Box<dyn rawler::decoders::Decoder>,
    raw: RawImage,
    metadata: std::cell::OnceCell<Option<rawler::decoders::RawMetadata>>,
}

impl OpenedRaw {
    fn capture(&self, src: &RawSource) -> Capture {
        Capture {
            dng: or_default_when_the_decoder_panics(|| DngTags::of(self.decoder.as_ref())),
            lens: or_default_when_the_decoder_panics(|| lens_info(self, src)),
            iso: or_default_when_the_decoder_panics(|| exif_iso(&self.metadata(src)?.exif)),
        }
    }

    fn metadata(&self, src: &RawSource) -> Option<&rawler::decoders::RawMetadata> {
        self.metadata
            .get_or_init(|| {
                self.decoder
                    .raw_metadata(src, &RawDecodeParams::default())
                    .ok()
            })
            .as_ref()
    }
}

fn open_decoder_and_image(
    src: &RawSource,
) -> Result<(Box<dyn rawler::decoders::Decoder>, RawImage), rawler::RawlerError> {
    let opened = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let decoder = rawler::get_decoder(src)?;
        let raw = decoder.raw_image(src, &RawDecodeParams::default(), false)?;
        Ok((decoder, raw))
    }));
    opened.unwrap_or_else(|_| {
        Err(rawler::RawlerError::DecoderFailed(
            "the raw decoder panicked while decoding".into(),
        ))
    })
}

fn decode_real(src: &RawSource) -> Result<Option<OpenedRaw>, IoError> {
    let decoded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let (decoder, raw) = open_decoder_and_image(src)?;
        let mut opened = OpenedRaw {
            decoder,
            raw,
            metadata: std::cell::OnceCell::new(),
        };
        let exif = || opened.metadata(src).and_then(|m| m.exif.orientation);
        if let Some(o) = resolve_orientation(Some(opened.raw.orientation), exif) {
            opened.raw.orientation = o;
        }
        Ok::<_, rawler::RawlerError>(opened)
    }));
    match decoded {
        Ok(Ok(r)) => Ok(Some(r)),
        Ok(Err(_)) => Ok(None),
        Err(_) => Err(IoError::Decode("raw decoder panicked on this file".into())),
    }
}

fn bin_factor(w: u32, h: u32, period: u32, max_megapixels: u32) -> u32 {
    let period = period.max(1);
    let mut n = period;
    while (w.div_ceil(n) as u64) * (h.div_ceil(n) as u64)
        > max_megapixels as u64 * crate::io::PX_PER_MEGAPIXEL
    {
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

trait RawSample: Copy + Sync {
    const CODES_ARE_INTEGERS: bool;
    fn value(self) -> f32;
}

impl RawSample for u16 {
    const CODES_ARE_INTEGERS: bool = true;
    fn value(self) -> f32 {
        self as f32
    }
}

impl RawSample for f32 {
    const CODES_ARE_INTEGERS: bool = false;
    fn value(self) -> f32 {
        self
    }
}

fn wrap_into_period(i: usize, period: usize) -> usize {
    match period.is_power_of_two() {
        true => i & (period - 1),
        false => i % period,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DevKind {
    Cfa,
    LinearRgb,
    Mono,
}

const STOPS_CAMERAS_BRIGHTEN_THEIR_RAWS_BY: f64 = 1.0;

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
    starting_gain: f32,
    as_shot: Option<Cct>,
    calibration: Option<Arc<CameraCalibration>>,
    sensor: [usize; 2],
    active_area: [usize; 4],
    mosaic_shading: Option<Arc<GainMap>>,
    plane_gains: PlaneGains,
    highlights: Option<Arc<Highlights>>,
    mosaic_noise: NoiseModel,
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
    fn of_capture(raw: &RawImage, capture: &Capture, bytes: &[u8]) -> Result<Self, IoError> {
        let mut dev = Self::new(raw, capture.dng.calibration(raw))?;
        let lists = [DngTag::OpcodeList2, DngTag::OpcodeList3].map(|tag| capture.dng.bytes(tag));
        let shading = DngShading { dev: &dev, lists };
        match dev.kind {
            DevKind::Cfa => {
                let vendor =
                    || crate::makernote::shading(bytes, dev.vendor_frame(&capture.dng).as_ref()?);
                let map =
                    or_default_when_the_decoder_panics(|| shading.of_mosaic().or_else(vendor));
                dev.mosaic_shading = map.map(Arc::new);
            }
            DevKind::LinearRgb | DevKind::Mono => {
                let gains = or_default_when_the_decoder_panics(|| shading.of_planes());
                dev.plane_gains = gains;
            }
        }
        let data = DevData::from(&raw.data);
        dev.mosaic_noise = dev.mosaic_noise_of(data, capture);
        Ok(dev)
    }

    fn find_highlights(&mut self, data: DevData) {
        self.highlights = self.highlights_of(data).map(Arc::new);
    }

    fn new(raw: &RawImage, calibration: Option<CameraCalibration>) -> Result<Self, IoError> {
        let fail = |m: String| IoError::Decode(m);
        let (fw, cpp) = (raw.width, raw.cpp);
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
        let has_colour = !matches!(raw.photometric, RawPhotometricInterpretation::BlackIsZero);
        let calibration = calibration.filter(|_| has_colour);
        let as_shot = calibration
            .as_ref()
            .and_then(|c| c.white_of(std::array::from_fn(|k| f64::from(wb[1] / wb[k]))))
            .and_then(Cct::from_xy)
            .map(Cct::clamped);
        let cam = calibration.as_ref().map_or_else(
            || Primaries::REC709.to_xyz(),
            |c| c.balanced_camera_to_xyz_d65(as_shot.unwrap_or(Cct::NEUTRAL).kelvin),
        );
        let starting_gain = STOPS_CAMERAS_BRIGHTEN_THEIR_RAWS_BY.exp2();
        let cam = cam.mul(&Mat3::diag([starting_gain; 3]));

        let bl = &raw.blacklevel;
        let (black_level_periodic_table_in_source_space, bl_w, bl_h, bl_cpp) =
            if bl.levels.len() <= 1 {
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
            starting_gain: starting_gain as f32,
            as_shot,
            calibration: calibration.map(Arc::new),
            sensor: [raw.width, raw.height],
            active_area: raw.active_area.map_or([0, 0, raw.width, raw.height], |r| {
                [r.p.x, r.p.y, r.d.w, r.d.h]
            }),
            mosaic_shading: None,
            plane_gains: Default::default(),
            highlights: None,
            mosaic_noise: NoiseModel::typical_at_iso(UNKNOWN_ISO),
            cfa,
            cpp,
            kind,
            blacklevel: black_level_periodic_table_in_source_space,
            bl_w,
            bl_h,
            bl_cpp,
            whitelevel,
        })
    }

    fn vendor_frame(&self, dng: &DngTags) -> Option<crate::makernote::SensorFrame> {
        (!dng.is_dng() && self.cfa.is_some()).then_some(crate::makernote::SensorFrame {
            sensor: self.sensor.map(|v| v as u32),
            crop_origin: [self.x0 as u32, self.y0 as u32],
            crop: [self.w as u32, self.h as u32],
            orientation: self.orientation,
        })
    }

    fn stage_frame(&self) -> Option<crate::dng::StageFrame> {
        let [sx, sy, sw, sh] = self.active_area;
        let inside = self.x0 >= sx
            && self.y0 >= sy
            && self.x0 + self.w <= sx + sw
            && self.y0 + self.h <= sy + sh;
        inside.then(|| crate::dng::StageFrame {
            stage: [sw as u32, sh as u32],
            crop_origin: [(self.x0 - sx) as u32, (self.y0 - sy) as u32],
            crop: [self.w as u32, self.h as u32],
            orientation: self.orientation,
        })
    }

    fn mosaic_noise_of(&self, data: DevData, capture: &Capture) -> NoiseModel {
        let typical = || NoiseModel::typical_at_iso(capture.iso.unwrap_or(UNKNOWN_ISO));
        let Some((cfa, ..)) = &self.cfa else {
            return typical();
        };
        capture
            .dng
            .noise_profile()
            .or_else(|| {
                let measured = self.measured_mosaic_noise(data, cfa)?;
                Some(match capture.iso {
                    Some(iso) => measured.no_noisier_than_an_iso_allows(iso),
                    None => measured,
                })
            })
            .unwrap_or_else(typical)
    }

    fn measured_mosaic_noise(&self, data: DevData, cfa: &Cfa) -> Option<NoiseModel> {
        MeasuredPixels {
            size: self.size(),
            same_colour_step: cfa.width as usize,
            block: &|xs, ys| {
                let levels = self.mosaic_texels(data, xs, ys);
                levels.into_iter().map(|v| [v; 3]).collect()
            },
            channel_is_sampled: &|x, y, c| cfa.color_at(x as u32, y as u32) as usize == c,
        }
        .noise()
    }

    fn highlights_of(&self, data: DevData) -> Option<Highlights> {
        match data {
            DevData::U16(d) => self.highlights_in(d),
            DevData::F32(d) => self.highlights_in(d),
        }
    }

    fn highlights_in<S: RawSample>(&self, data: &[S]) -> Option<Highlights> {
        let frame = self.sensor_frame::<S>()?;
        let levels = self.level_table();
        Highlights::found_in(frame, &|y, row| {
            self.sensor_row(data, &levels, 0, y, row);
        })
    }

    fn sensor_frame<S: RawSample>(&self) -> Option<SensorFrame> {
        let (layout, shading) = match self.kind {
            DevKind::Mono => return None,
            DevKind::Cfa => (
                SiteLayout::Mosaic(self.cfa().clone()),
                std::array::from_fn(|_| self.mosaic_shading.clone()),
            ),
            DevKind::LinearRgb => (SiteLayout::ThreePlanes, self.plane_gains.clone()),
        };
        Some(SensorFrame {
            size: self.size(),
            layout,
            balance: self.wb,
            shading,
            converter_ceiling: S::CODES_ARE_INTEGERS.then(|| self.converter_ceiling()),
        })
    }

    fn converter_ceiling(&self) -> f32 {
        let white = self.whitelevel.iter().copied().fold(0.0, f32::max);
        let largest_code = (white as u32 + 1).next_power_of_two() - 1;
        let highest_black = self.blacklevel.iter().copied().fold(0.0, f32::max);
        SampleLevels::between(highest_black, white).normalized(largest_code as f32)
    }

    fn size(&self) -> Size {
        Size::new(self.ow as u32, self.oh as u32)
    }

    fn cfa(&self) -> &Cfa {
        &self.cfa.as_ref().expect("mosaic source has a CFA").0
    }

    fn color(&self, sx: usize, sy: usize) -> u8 {
        match &self.cfa {
            Some((_, flat, w, h)) => {
                let (cx, cy) = (
                    wrap_into_period(self.x0 + sx, *w),
                    wrap_into_period(self.y0 + sy, *h),
                );
                flat[cy * *w + cx].min(2)
            }
            None => 0,
        }
    }

    fn map(&self, x: usize, y: usize) -> (usize, usize) {
        self.orientation.map(x, y, self.w, self.h)
    }

    fn black(&self, ax: usize, ay: usize, k: usize) -> f32 {
        if self.blacklevel.len() == 1 {
            return self.blacklevel[0];
        }
        let i = (wrap_into_period(ay, self.bl_h) * self.bl_w + wrap_into_period(ax, self.bl_w))
            * self.bl_cpp
            + k.min(self.bl_cpp - 1);
        self.blacklevel.get(i).copied().unwrap_or(0.0)
    }

    fn plane_level<S: RawSample>(&self, data: &[S], x: usize, y: usize, plane: usize) -> f32 {
        let (sx, sy) = self.map(x, y);
        let (ax, ay) = (self.x0 + sx, self.y0 + sy);
        let levels = SampleLevels::between(self.black(ax, ay, plane), self.whitelevel[plane]);
        levels.normalized(data[(ay * self.fw + ax) * self.cpp + plane].value())
    }

    fn plane_gain(&self, x: usize, y: usize, plane: usize) -> f32 {
        self.plane_gains[plane]
            .as_ref()
            .map_or(1.0, |map| map.gain_at(x as u32, y as u32, self.size()))
    }

    fn mono_light<S: RawSample>(&self, data: &[S], x: usize, y: usize) -> f32 {
        self.plane_level(data, x, y, 0) * self.plane_gain(x, y, 0) * self.starting_gain
    }

    fn mosaic(&self, data: Vec<f32>, bin: u32) -> Mosaic {
        Mosaic {
            cfa: self.cfa().clone(),
            data,
            wb: self.wb,
            cam_to_xyz: self.cam,
            noise: (self.mosaic_noise).averaged_over(self.cfa().samples_averaged_by_binning(bin)),
        }
    }

    fn period(&self) -> u32 {
        self.cfa
            .as_ref()
            .map_or(1, |(c, _, _, _)| lcm(c.width, c.height))
    }

    fn primaries(&self) -> Primaries {
        match self.kind {
            DevKind::LinearRgb => Primaries::REC2020,
            DevKind::Cfa | DevKind::Mono => Primaries::REC709,
        }
    }

    fn cam_to_rec2020(&self) -> Mat3 {
        Primaries::REC2020
            .to_xyz()
            .inverse()
            .unwrap()
            .mul(&self.cam)
    }

    fn camera_rgb<S: RawSample>(&self, data: &[S], x: usize, y: usize) -> [f64; 3] {
        let levels = std::array::from_fn(|k| self.plane_level(data, x, y, k));
        let gains = std::array::from_fn(|k| self.plane_gain(x, y, k));
        self.balanced_and_rebuilt(x, y, levels, gains)
    }

    fn balanced_and_rebuilt(
        &self,
        x: usize,
        y: usize,
        levels: [f32; 3],
        gains: [f32; 3],
    ) -> [f64; 3] {
        let shaded = std::array::from_fn(|k| levels[k] * self.wb[k] * gains[k]);
        let rebuilt = match &self.highlights {
            Some(highlights) => {
                let light_per_level = std::array::from_fn(|k| gains[k] * self.wb[k]);
                highlights.rebuild_pixel(x, y, shaded, light_per_level)
            }
            None => shaded,
        };
        rebuilt.map(f64::from)
    }

    fn row_tables(&self) -> RowTables {
        RowTables {
            levels: self.level_table(),
            plane_gains: std::array::from_fn(|k| {
                let map = self.plane_gains[k].as_ref()?;
                Some(GainRows::of(map.clone(), self.size()))
            }),
            cam_to_rec2020: self.cam_to_rec2020(),
        }
    }

    fn texel_row<S: RawSample>(
        &self,
        data: &[S],
        tables: &RowTables,
        first_x: usize,
        y: usize,
        texels: &mut [[f32; 4]],
    ) {
        let blocks = texels.chunks_mut(PIXELS_DEVELOPED_TOGETHER);
        for (block, texels) in blocks.enumerate() {
            let x = first_x + block * PIXELS_DEVELOPED_TOGETHER;
            self.texel_block(data, tables, x, y, texels);
        }
    }

    fn texel_block<S: RawSample>(
        &self,
        data: &[S],
        tables: &RowTables,
        first_x: usize,
        y: usize,
        texels: &mut [[f32; 4]],
    ) {
        let mut samples = [0.0; PIXELS_DEVELOPED_TOGETHER * CFA_COLOURS];
        let samples = &mut samples[..texels.len() * tables.levels.planes];
        if self.kind == DevKind::Cfa {
            self.mosaic_row(data, &tables.levels, first_x, y, samples);
            for (t, level) in texels.iter_mut().zip(samples) {
                *t = [*level, 0.0, 0.0, 1.0];
            }
            return;
        }
        self.sensor_row(data, &tables.levels, first_x, y, samples);
        let mut gains = [[1.0; PIXELS_DEVELOPED_TOGETHER]; CFA_COLOURS];
        for (rows, gains) in tables.plane_gains.iter().zip(&mut gains) {
            if let Some(rows) = rows {
                rows.fill(first_x, y, &mut gains[..texels.len()]);
            }
        }
        if self.kind == DevKind::Mono {
            for ((t, level), gain) in texels.iter_mut().zip(samples).zip(gains[0]) {
                let v = *level * gain * self.starting_gain;
                *t = [v, v, v, 1.0];
            }
            return;
        }
        let (pixels, _) = samples.as_chunks::<CFA_COLOURS>();
        for (i, (t, levels)) in texels.iter_mut().zip(pixels).enumerate() {
            let gains = std::array::from_fn(|k| gains[k][i]);
            let camera = self.balanced_and_rebuilt(first_x + i, y, *levels, gains);
            let v = tables.cam_to_rec2020.apply(camera);
            *t = [v[0] as f32, v[1] as f32, v[2] as f32, 1.0];
        }
    }

    fn mosaic_texels(&self, data: DevData, xs: Range<usize>, ys: Range<usize>) -> Vec<f32> {
        assert_eq!(
            self.kind,
            DevKind::Cfa,
            "only a CFA sensor develops to single-channel mosaic texels"
        );
        match data {
            DevData::U16(d) => self.mosaic_texels_of(d, xs, ys),
            DevData::F32(d) => self.mosaic_texels_of(d, xs, ys),
        }
    }

    fn mosaic_texels_of<S: RawSample>(
        &self,
        data: &[S],
        xs: Range<usize>,
        ys: Range<usize>,
    ) -> Vec<f32> {
        let levels = self.level_table();
        let mut out = vec![0.0f32; xs.len() * ys.len()];
        fill_rows_in_parallel(&mut out, xs.len(), |row, texels| {
            self.mosaic_row(data, &levels, xs.start, ys.start + row, texels);
        });
        out
    }

    fn mosaic_row<S: RawSample>(
        &self,
        data: &[S],
        levels: &LevelTable,
        first_x: usize,
        y: usize,
        texels: &mut [f32],
    ) {
        self.sensor_row(data, levels, first_x, y, texels);
        self.rebuild_highlights_of_row(data, levels, first_x, y, texels);
    }

    fn rebuild_highlights_of_row<S: RawSample>(
        &self,
        data: &[S],
        levels: &LevelTable,
        first_x: usize,
        y: usize,
        texels: &mut [f32],
    ) {
        if let Some(highlights) = &self.highlights {
            highlights.rebuild_mosaic_row(first_x, y, texels, |first_x, y, row| {
                self.sensor_row(data, levels, first_x, y, row)
            });
        }
    }

    fn sensor_row<S: RawSample>(
        &self,
        data: &[S],
        levels: &LevelTable,
        first_x: usize,
        y: usize,
        texels: &mut [f32],
    ) {
        let planes = levels.planes;
        let levels = levels.along_row(first_x, y);
        let walk = self.sensor_walk(first_x, y);
        let samples = texels.len();
        let blocks = texels.chunks_mut(levels.len());
        if walk.step == SensorWalk::NEXT_SAMPLE && planes == 1 {
            let row = &data[walk.first..][..samples];
            for (block, raw) in blocks.zip(row.chunks(levels.len())) {
                for ((t, v), level) in block.iter_mut().zip(raw).zip(levels) {
                    *t = level.normalized(v.value());
                }
            }
            return;
        }
        let mut at = walk.first;
        for block in blocks {
            self.normalize_stepping(data, at, walk.step, levels, planes, block);
            at = at.wrapping_add_signed((block.len() / planes) as isize * walk.step);
        }
    }

    fn normalize_stepping<S: RawSample>(
        &self,
        data: &[S],
        first: usize,
        step: isize,
        levels: &[SampleLevels],
        planes: usize,
        texels: &mut [f32],
    ) {
        let mut at = first;
        if planes == 1 {
            for (t, level) in texels.iter_mut().zip(levels) {
                *t = level.normalized(data[at].value());
                at = at.wrapping_add_signed(step);
            }
            return;
        }
        let pixels = texels
            .chunks_exact_mut(planes)
            .zip(levels.chunks_exact(planes));
        for (pixel, levels) in pixels {
            let samples = &data[at * self.cpp..][..planes];
            for ((t, level), v) in pixel.iter_mut().zip(levels).zip(samples) {
                *t = level.normalized(v.value());
            }
            at = at.wrapping_add_signed(step);
        }
    }

    fn sensor_walk(&self, x: usize, y: usize) -> SensorWalk {
        let (sx, sy) = self.map(x, y);
        let (transposed, flip_x, flip_y) = self.orientation.fractional();
        let (stride, reversed) = match transposed {
            false => (SensorWalk::NEXT_SAMPLE, flip_x),
            true => (self.fw as isize, flip_y),
        };
        SensorWalk {
            first: (self.y0 + sy) * self.fw + self.x0 + sx,
            step: if reversed { -stride } else { stride },
        }
    }

    fn level_table(&self) -> LevelTable {
        let (cfa_width, cfa_height) =
            (self.cfa.as_ref()).map_or((1, 1), |(cfa, ..)| (cfa.width, cfa.height));
        let (black_width, black_height) = match self.orientation.transposes() {
            true => (self.bl_h, self.bl_w),
            false => (self.bl_w, self.bl_h),
        };
        let across_period = (lcm(cfa_width, black_width as u32) as usize).min(self.ow);
        let down_period = (lcm(cfa_height, black_height as u32) as usize).min(self.oh);
        let planes = match self.kind {
            DevKind::LinearRgb => 3,
            DevKind::Cfa | DevKind::Mono => 1,
        };
        let block = PIXELS_LEVELLED_TOGETHER.next_multiple_of(across_period);
        let levels = (0..down_period)
            .flat_map(|y| (0..across_period + block).map(move |x| (x % across_period, y)))
            .flat_map(|(x, y)| (0..planes).map(move |plane| self.sample_levels(x, y, plane)))
            .collect();
        LevelTable {
            across_period,
            down_period,
            planes,
            block,
            levels,
        }
    }

    fn sample_levels(&self, x: usize, y: usize, plane: usize) -> SampleLevels {
        let (sx, sy) = self.map(x, y);
        let white = match &self.cfa {
            Some(_) => self.whitelevel[self.color(sx, sy) as usize],
            None => self.whitelevel[plane],
        };
        SampleLevels::between(self.black(self.x0 + sx, self.y0 + sy, plane), white)
    }

    fn binned(&self, data: DevData, bin: u32) -> Result<(SourcePixels, Primaries, Size), IoError> {
        match data {
            DevData::U16(d) => self.binned_of(d, bin),
            DevData::F32(d) => self.binned_of(d, bin),
        }
    }

    fn binned_mosaic_texels<S: RawSample>(
        &self,
        data: &[S],
        bin: usize,
        bw: usize,
        bh: usize,
    ) -> Vec<f32> {
        let cfa = self.cfa();
        let same_colour = SameColourInWindow::of(cfa, bin.min(self.ow));
        let levels = self.level_table();
        let windows: Vec<usize> = (0..bw)
            .map(|bx| cfa_window(bx, bin, self.ow).start)
            .collect();
        let mut out = vec![0.0f32; bw * bh];
        fill_rows_in_parallel(&mut out, bw, |by, sites| {
            let site_colours: Vec<u8> = (0..cfa.width)
                .map(|bx| cfa.color_at(bx, by as u32))
                .collect();
            let mut samples = vec![0.0f32; self.ow];
            let mut counts = vec![0u32; bw];
            for y in cfa_window(by, bin, self.oh) {
                self.mosaic_row(data, &levels, 0, y, &mut samples);
                let same_colour = same_colour.on_row(y);
                for (((sum, count), start), colour) in (sites.iter_mut())
                    .zip(&mut counts)
                    .zip(&windows)
                    .zip(site_colours.iter().cycle())
                {
                    let offsets = same_colour.in_window_from(*start, *colour);
                    for offset in offsets {
                        *sum += samples[start + offset];
                    }
                    *count += offsets.len() as u32;
                }
            }
            for (sum, count) in sites.iter_mut().zip(counts).filter(|(_, n)| *n > 0) {
                *sum /= count as f32;
            }
        });
        out
    }

    fn binned_of<S: RawSample>(
        &self,
        data: &[S],
        bin: u32,
    ) -> Result<(SourcePixels, Primaries, Size), IoError> {
        let bin = bin.max(1) as usize;
        let bw = self.ow.div_ceil(bin);
        let bh = self.oh.div_ceil(bin);
        match self.kind {
            DevKind::Cfa => {
                let out = self.binned_mosaic_texels(data, bin, bw, bh);
                Ok((
                    SourcePixels::Mosaic(self.mosaic(out, bin as u32)),
                    Primaries::REC709,
                    Size::new(bw as u32, bh as u32),
                ))
            }
            DevKind::LinearRgb => {
                let to_2020 = self.cam_to_rec2020();
                let mut out = vec![[0.0f32; 4]; bw * bh];
                fill_rows_in_parallel(&mut out, bw, |by, sites| {
                    let y0 = by * bin;
                    let y1 = (y0 + bin).min(self.oh);
                    for (bx, site) in sites.iter_mut().enumerate() {
                        let x0 = bx * bin;
                        let x1 = (x0 + bin).min(self.ow);
                        let mut acc = [0.0f64; 3];
                        let mut cnt = 0u32;
                        for y in y0..y1 {
                            for x in x0..x1 {
                                let rgb = self.camera_rgb(data, x, y);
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
                        *site = [v[0] as f32, v[1] as f32, v[2] as f32, 1.0];
                    }
                });
                Ok((
                    SourcePixels::Rgb(out),
                    Primaries::REC2020,
                    Size::new(bw as u32, bh as u32),
                ))
            }
            DevKind::Mono => {
                let mut out = vec![[0.0f32; 4]; bw * bh];
                fill_rows_in_parallel(&mut out, bw, |by, sites| {
                    let y0 = by * bin;
                    let y1 = (y0 + bin).min(self.oh);
                    for (bx, site) in sites.iter_mut().enumerate() {
                        let x0 = bx * bin;
                        let x1 = (x0 + bin).min(self.ow);
                        let mut sum = 0.0f32;
                        let mut cnt = 0u32;
                        for y in y0..y1 {
                            for x in x0..x1 {
                                sum += self.mono_light(data, x, y);
                                cnt += 1;
                            }
                        }
                        let v = if cnt > 0 { sum / cnt as f32 } else { 0.0 };
                        *site = [v, v, v, 1.0];
                    }
                });
                Ok((
                    SourcePixels::Rgb(out),
                    Primaries::REC709,
                    Size::new(bw as u32, bh as u32),
                ))
            }
        }
    }
}

const PIXELS_DEVELOPED_TOGETHER: usize = 64;
const PIXELS_LEVELLED_TOGETHER: usize = 64;

#[derive(Clone, Debug)]
struct RowTables {
    levels: LevelTable,
    plane_gains: [Option<GainRows>; CFA_COLOURS],
    cam_to_rec2020: Mat3,
}

#[derive(Clone, Debug)]
struct LevelTable {
    across_period: usize,
    down_period: usize,
    planes: usize,
    block: usize,
    levels: Vec<SampleLevels>,
}

impl LevelTable {
    fn along_row(&self, x: usize, y: usize) -> &[SampleLevels] {
        let row_len = (self.across_period + self.block) * self.planes;
        let start = (y % self.down_period) * row_len + (x % self.across_period) * self.planes;
        &self.levels[start..start + self.block * self.planes]
    }
}

struct SensorWalk {
    first: usize,
    step: isize,
}

impl SensorWalk {
    const NEXT_SAMPLE: isize = 1;
}

#[derive(Clone, Copy, Debug)]
struct SampleLevels {
    black: f32,
    range: f32,
}

impl SampleLevels {
    fn between(black: f32, white: f32) -> Self {
        Self {
            black,
            range: (white - black).max(1.0),
        }
    }

    fn normalized(self, v: f32) -> f32 {
        (v - self.black) / self.range
    }
}

const UNKNOWN_ISO: f32 = 400.0;
const UNBINNED: u32 = 1;

const CFA_COLOURS: usize = 3;

type OffsetsOfEachColour = [Vec<usize>; CFA_COLOURS];

struct SameColourInWindow {
    by_row_phase: Vec<Vec<OffsetsOfEachColour>>,
}

struct SameColourOnRow<'a> {
    by_start_phase: &'a [OffsetsOfEachColour],
}

impl SameColourInWindow {
    fn of(cfa: &Cfa, window_len: usize) -> Self {
        let offsets = |x: u32, y: u32, colour: usize| -> Vec<usize> {
            (0..window_len)
                .filter(|dx| cfa.color_at(x + *dx as u32, y) as usize == colour)
                .collect()
        };
        Self {
            by_row_phase: (0..cfa.height)
                .map(|y| {
                    (0..cfa.width)
                        .map(|x| std::array::from_fn(|colour| offsets(x, y, colour)))
                        .collect()
                })
                .collect(),
        }
    }

    fn on_row(&self, y: usize) -> SameColourOnRow<'_> {
        SameColourOnRow {
            by_start_phase: &self.by_row_phase[y % self.by_row_phase.len()],
        }
    }
}

impl SameColourOnRow<'_> {
    fn in_window_from(&self, start: usize, colour: u8) -> &[usize] {
        let phase = wrap_into_period(start, self.by_start_phase.len());
        &self.by_start_phase[phase][colour as usize]
    }
}

fn cfa_window(i: usize, bin: usize, len: usize) -> Range<usize> {
    let start = (i * bin).min(len.saturating_sub(bin));
    start..(start + bin).min(len)
}

fn white_level(raw: &RawImage, c: usize) -> f32 {
    let wl = &raw.whitelevel.0;
    *wl.get(c).or(wl.first()).unwrap_or(&65535) as f32
}

#[cfg(any(test, feature = "test-util"))]
#[doc(hidden)]
pub mod test_files {
    pub fn orf(orientation: u16, jpegs: &[&[u8]]) -> Vec<u8> {
        let mut note = b"OLYMPUS\0II\x03\0".to_vec();
        note.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        for j in jpegs {
            note.extend_from_slice(j);
        }
        let make = b"OLYMPUS CORPORATION\0".to_vec();
        let model = b"E-M10MarkII\0".to_vec();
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
    const NEW_SUBFILE_TYPE: u16 = 254;
    const IMAGE_WIDTH: u16 = 256;
    const IMAGE_LENGTH: u16 = 257;
    const BITS_PER_SAMPLE: u16 = 258;
    const COMPRESSION: u16 = 259;
    const PHOTOMETRIC_INTERPRETATION: u16 = 262;
    const STRIP_OFFSETS: u16 = 273;
    const ORIENTATION: u16 = 274;
    const SAMPLES_PER_PIXEL: u16 = 277;
    const ROWS_PER_STRIP: u16 = 278;
    const STRIP_BYTE_COUNTS: u16 = 279;
    const PLANAR_CONFIGURATION: u16 = 284;
    const SUB_IFDS: u16 = 330;
    const CFA_REPEAT_PATTERN_DIM: u16 = 33421;
    const CFA_PATTERN: u16 = 33422;
    const DNG_VERSION: u16 = 50706;
    const BLACK_LEVEL: u16 = 50714;
    const WHITE_LEVEL: u16 = 50717;
    const FULL_RESOLUTION_IMAGE: u32 = 0;
    const REDUCED_RESOLUTION_IMAGE: u32 = 1;
    const UNCOMPRESSED: u16 = 1;
    const JPEG_COMPRESSION: u16 = 7;
    const PHOTOMETRIC_YCBCR: u16 = 6;
    const PHOTOMETRIC_CFA: u16 = 32803;
    const PATCHED_BELOW: u32 = 0;
    use super::*;

    #[test]
    fn bin_factor_keeps_the_binned_source_under_the_cap_at_a_valid_cfa_period() {
        assert_eq!(
            bin_factor(16000, 12500, 2, 64),
            2,
            "200 MP Bayer (2×2), 64 MP cap → n = 2 (200 / 4 = 50 ≤ 64)"
        );
        assert_eq!(
            bin_factor(25000, 20000, 2, 64),
            4,
            "500 MP, 64 MP cap → n = 4 (500 / 16 = 31.25)"
        );
        assert_eq!(
            bin_factor(16000, 12500, 6, 64),
            6,
            "x-Trans (6×6) at 200 MP: the smallest valid bin is a multiple of 6, so n = 6 (a 2×2 bin would misalign the pattern; see the module docs)"
        );
        assert_eq!(
            bin_factor(4000, 3000, 2, 64),
            2,
            "a multiple-of-2 bin that already fits stays at the period (no over-reduction)"
        );
        assert_eq!(
            bin_factor(16000, 12500, 1, 64),
            2,
            "non-mosaic period 1: any integer n is valid"
        );
    }

    impl Develop {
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

        fn texels(&self, data: DevData, xs: Range<usize>, ys: Range<usize>) -> Vec<[f32; 4]> {
            match data {
                DevData::U16(d) => self.texels_of(d, xs, ys),
                DevData::F32(d) => self.texels_of(d, xs, ys),
            }
        }

        fn texels_of<S: RawSample>(
            &self,
            data: &[S],
            xs: Range<usize>,
            ys: Range<usize>,
        ) -> Vec<[f32; 4]> {
            let tables = self.row_tables();
            let mut out = vec![[0.0f32; 4]; xs.len() * ys.len()];
            fill_rows_in_parallel(&mut out, xs.len(), |row, texels| {
                self.texel_row(data, &tables, xs.start, ys.start + row, texels);
            });
            out
        }

        fn pixels(&self, data: DevData) -> Result<(SourcePixels, Primaries), IoError> {
            let pixels = match self.kind {
                DevKind::Cfa => SourcePixels::Mosaic(
                    self.mosaic(self.mosaic_texels(data, 0..self.ow, 0..self.oh), UNBINNED),
                ),
                DevKind::LinearRgb | DevKind::Mono => {
                    SourcePixels::Rgb(self.texels(data, 0..self.ow, 0..self.oh))
                }
            };
            Ok((pixels, self.primaries()))
        }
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

    fn patterns() -> [(usize, Vec<u8>); 2] {
        let xtrans = "GGRGGBGGBGGRBRGRBGGGBGGRGGRGGBRBGBRG"
            .chars()
            .map(|c| "RGB".find(c).unwrap() as u8)
            .collect();
        [(2, vec![0, 1, 1, 2]), (6, xtrans)]
    }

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
            cam: Primaries::REC709.to_xyz(),
            starting_gain: 1.0,
            as_shot: None,
            calibration: None,
            sensor: [fw, y0 + h],
            active_area: [0, 0, fw, y0 + h],
            mosaic_shading: None,
            plane_gains: Default::default(),
            highlights: None,
            mosaic_noise: NoiseModel::typical_at_iso(UNKNOWN_ISO),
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

    fn mosaic_sample(dev: &Develop, data: &[u16], x: usize, y: usize) -> f32 {
        let (sx, sy) = dev.map(x, y);
        let (ax, ay) = (dev.x0 + sx, dev.y0 + sy);
        let white = dev.whitelevel[dev.color(sx, sy) as usize];
        SampleLevels::between(dev.black(ax, ay, 0), white)
            .normalized(data[ay * dev.fw + ax].value())
    }

    fn site_averaged_sample_by_sample(
        dev: &Develop,
        data: &[u16],
        bin: usize,
        [bx, by]: [usize; 2],
    ) -> f32 {
        let cfa = dev.cfa();
        let site_colour = cfa.color_at(bx as u32, by as u32);
        let same_colour: Vec<f32> = cfa_window(by, bin, dev.oh)
            .flat_map(|y| cfa_window(bx, bin, dev.ow).map(move |x| (x, y)))
            .filter(|&(x, y)| cfa.color_at(x as u32, y as u32) == site_colour)
            .map(|(x, y)| mosaic_sample(dev, data, x, y))
            .collect();
        match same_colour.len() {
            0 => 0.0,
            n => same_colour.iter().fold(0.0, |sum, v| sum + v) / n as f32,
        }
    }

    #[test]
    fn mosaic_rows_and_bins_equal_the_samples_read_one_by_one_in_every_orientation() {
        let (fw, fh) = (160usize, 150usize);
        let data: Vec<u16> = (0..fw * fh).map(|i| (i * 1013 % 65536) as u16).collect();
        let black_tables = [
            (vec![512.0], [1, 1]),
            (vec![500.0, 510.0, 520.0, 530.0], [2, 2]),
            ((0..12).map(|i| 400.0 + i as f32).collect(), [4, 3]),
        ];
        for (n, flat) in patterns() {
            for orientation in ORIENTATIONS {
                for (black, [bl_w, bl_h]) in &black_tables {
                    let crop = (3, 1, 149, 139);
                    let mut dev = develop(DevKind::Cfa, Some((n, &flat)), fw, crop, orientation);
                    dev.blacklevel = black.clone();
                    (dev.bl_w, dev.bl_h) = (*bl_w, *bl_h);
                    dev.whitelevel = [60000.0, 62000.0, 64000.0];
                    let case = format!("{n}×{n} {orientation:?} black {bl_w}×{bl_h}");
                    let (xs, ys) = (5..dev.ow, 3..dev.oh);
                    let one_by_one: Vec<f32> = (ys.clone())
                        .flat_map(|y| xs.clone().map(move |x| (x, y)))
                        .map(|(x, y)| mosaic_sample(&dev, &data, x, y))
                        .collect();
                    let rows = dev.mosaic_texels(DevData::U16(&data), xs, ys);
                    assert!(rows == one_by_one, "{case}: developed rows");
                    for bin in [n, 2 * n, 2 * n + 1] {
                        let (bw, bh) = (dev.ow.div_ceil(bin), dev.oh.div_ceil(bin));
                        let one_by_one: Vec<f32> = (0..bh)
                            .flat_map(|by| (0..bw).map(move |bx| [bx, by]))
                            .map(|site| site_averaged_sample_by_sample(&dev, &data, bin, site))
                            .collect();
                        let binned = dev.binned_mosaic_texels(&data, bin, bw, bh);
                        assert!(binned == one_by_one, "{case}: bin {bin}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_read_raw_keeps_its_file_only_to_export_it_at_full_size_later() {
        let bytes = Arc::new(synthetic_dng(64, 48, 1, None));
        let under_the_cap = read(bytes.clone(), 0).unwrap().expect("a raw");
        assert_eq!(Arc::strong_count(&bytes), 1);
        drop(under_the_cap);
        let big = Arc::new(synthetic_dng(1600, 1200, 1, None));
        let over_the_cap = read(big.clone(), 1).unwrap().expect("a raw");
        assert_eq!(Arc::strong_count(&big), 2);
        drop(over_the_cap);
    }

    #[test]
    fn linear_rows_equal_the_pixels_developed_one_by_one_in_every_orientation() {
        let (fw, fh) = (160usize, 150usize);
        let data: Vec<u16> = (0..fw * fh * 3)
            .map(|i| (i * 1013 % 1300).min(1000) as u16)
            .collect();
        let grid = |boost: f32| {
            let gains = (0..3 * 3).map(|i| 1.0 + boost * i as f32);
            let grid = crate::io::GainGrid::new([3, 3], [0.0; 2], [0.5; 2], gains.collect());
            Some(Arc::new(GainMap::single(grid.expect("a 3 by 3 grid"))))
        };
        for orientation in ORIENTATIONS {
            let crop = (3, 1, 149, 139);
            let mut dev = develop(DevKind::LinearRgb, None, fw, crop, orientation);
            dev.blacklevel = (0..12).map(|i| 10.0 + i as f32).collect();
            (dev.bl_w, dev.bl_h, dev.bl_cpp) = (2, 2, 3);
            dev.wb = [2.0, 1.0, 1.5];
            dev.plane_gains = [grid(0.05), None, grid(0.1)];
            dev.highlights = dev.highlights_of(DevData::U16(&data)).map(Arc::new);
            assert!(dev.highlights.is_some(), "the ramp clips");
            let (xs, ys) = (5..dev.ow, 3..dev.oh);
            let matrix = dev.cam_to_rec2020();
            let one_by_one: Vec<[f32; 4]> = (ys.clone())
                .flat_map(|y| xs.clone().map(move |x| (x, y)))
                .map(|(x, y)| {
                    let v = matrix.apply(dev.camera_rgb(&data, x, y));
                    [v[0] as f32, v[1] as f32, v[2] as f32, 1.0]
                })
                .collect();
            let rows = dev.texels(DevData::U16(&data), xs, ys);
            assert!(rows == one_by_one, "{orientation:?}");
        }
    }

    #[test]
    fn binning_8_bit_codes_equals_binning_the_linear_values_they_stand_for() {
        let size = Size::new(7, 5);
        let lut = std::array::from_fn(|i| (i as f32 / 255.0).powi(2));
        for channels in 1..=4u8 {
            let bytes = (0..size.w * size.h * channels as u32)
                .map(|i| (i * 37 % 256) as u8)
                .collect();
            let rgb8 = Rgb8Pixels::new(bytes, channels, lut);
            let mut codes = vec![[0u8; 4]; (size.w * size.h) as usize];
            rgb8.write_rgba_codes(0, &mut codes);
            let linear = codes.iter().map(|c| rgb8.linear(*c)).collect();
            let binned = |pixels: SourcePixels| {
                let id = SourceId("codes".into());
                let src = SourceImage::new(id, 1, size, Primaries::REC709, pixels);
                match bin_source_image(&src, 3).pixels {
                    SourcePixels::Rgb(texels) => texels,
                    other => panic!("8-bit and float pixels bin to float texels, not {other:?}"),
                }
            };
            assert_eq!(
                binned(SourcePixels::Rgb8(rgb8.clone())),
                binned(SourcePixels::Rgb(linear)),
                "{channels} channels"
            );
        }
    }

    #[test]
    fn binned_mosaic_keeps_each_color_plane() {
        const VALUE: [u16; 3] = [800, 400, 100];
        let (fw, fh) = (32usize, 28usize);
        for (n, flat) in patterns() {
            let data: Vec<u16> = (0..fw * fh)
                .map(|i| VALUE[flat[(i / fw % n) * n + i % fw % n] as usize])
                .collect();
            for orientation in ORIENTATIONS {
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
                    SourcePixels::Rgb8(_) => panic!("developed pixels are mosaic or f32 rgb"),
                };
                let (ow, oh) = (dev.ow, dev.oh);
                let full = FullRes::new(dev, RawImageData::Integer(data.clone()));
                let mut tile = vec![[0.0; 4]; (ow - 1) * (oh - 2)];
                for (row, y) in tile.chunks_mut(ow - 1).zip(2..oh) {
                    full.read_rgba_row(1, y, row);
                }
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
        assert_eq!(
            quick_bin_factor(Size::new(8192, 6144), 2),
            Some(4),
            "50 MP Bayer (period 2) -> bin 4 (2048×1536, 16× fewer pixels)"
        );
        assert_eq!(
            quick_bin_factor(Size::new(6000, 4000), 2),
            Some(2),
            "24 MP Bayer -> bin 2 (3000×2000)"
        );
        assert_eq!(
            quick_bin_factor(Size::new(4000, 3000), 2),
            Some(2),
            "12 MP Bayer -> bin 2 (2000×1500)"
        );
        assert_eq!(
            quick_bin_factor(Size::new(1800, 900), 2),
            None,
            "small photo -> skipped"
        );
        assert_eq!(
            quick_bin_factor(Size::new(8192, 6144), 6),
            Some(6),
            "50 MP X-Trans (period 6) -> bin 6 (1366×1024)"
        );
    }

    #[test]
    fn bin_source_image_matches_develop_binned_on_cfa_and_rgb() {
        for (n, flat) in patterns() {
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
            assert_eq!(got.bin_factor(), bin);
            let (SourcePixels::Mosaic(gm), SourcePixels::Mosaic(wm)) = (&got.pixels, &want_px)
            else {
                panic!("expected mosaic");
            };
            assert_eq!(gm.data.len(), wm.data.len());
            for (i, (a, b)) in gm.data.iter().zip(&wm.data).enumerate() {
                assert!((a - b).abs() < 1e-5, "{n}×{n} idx {i}: {a} vs {b}");
            }
        }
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
        assert_eq!(binned.bin_factor(), 2);
    }

    #[test]
    fn a_raw_developed_as_it_is_read_bins_like_the_same_raw_developed_in_memory() {
        let (fw, fh) = (150usize, 140usize);
        let sample = |i: usize| (i * 40503 % 60000) as u16;
        let kinds = (patterns().into_iter())
            .map(|(n, flat)| (DevKind::Cfa, Some((n, flat)), n as u32))
            .chain([(DevKind::LinearRgb, None, 1), (DevKind::Mono, None, 1)]);
        for (kind, cfa, period) in kinds {
            for orientation in ORIENTATIONS {
                let crop = (3, 1, 143, 135);
                let cfa = cfa.as_ref().map(|(n, flat)| (*n, flat.as_slice()));
                let mut dev = develop(kind, cfa, fw, crop, orientation);
                dev.wb = [2.0, 1.0, 1.5];
                let data: Vec<u16> = (0..fw * fh * dev.cpp).map(sample).collect();
                let in_memory = dev
                    .source(DevData::U16(&data), SourceId("kept".into()), 1)
                    .unwrap();
                let mut as_it_is_read = in_memory.clone();
                match &mut as_it_is_read.pixels {
                    SourcePixels::Mosaic(m) => m.data.clear(),
                    SourcePixels::Rgb(texels) => texels.clear(),
                    SourcePixels::Rgb8(_) => panic!("developed pixels are mosaic or f32 rgb"),
                }
                as_it_is_read.original = Some(Original::FullRes(Box::new(FullRes::new(
                    dev,
                    RawImageData::Integer(data),
                ))));
                for bin in [2 * period, 4 * period] {
                    let binned = [&in_memory, &as_it_is_read].map(|src| {
                        match bin_source_image(src, bin).pixels {
                            SourcePixels::Mosaic(m) => m.data,
                            SourcePixels::Rgb(texels) => texels.into_flattened(),
                            SourcePixels::Rgb8(_) => panic!("binned pixels are linear"),
                        }
                    });
                    assert!(
                        !binned[0].is_empty() && binned[0] == binned[1],
                        "{kind:?} {orientation:?} bin {bin}"
                    );
                }
            }
        }
    }

    fn synthetic_dng(
        w: u32,
        h: u32,
        orientation: u16,
        preview: Option<(u32, u32, &[u8])>,
    ) -> Vec<u8> {
        synthetic_dng_with(w, h, orientation, preview, Vec::new())
    }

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
            (NEW_SUBFILE_TYPE, 4, 1, long(FULL_RESOLUTION_IMAGE)),
            (IMAGE_WIDTH, 4, 1, long(w)),
            (IMAGE_LENGTH, 4, 1, long(h)),
            (BITS_PER_SAMPLE, 3, 1, short(&[16])),
            (COMPRESSION, 3, 1, short(&[UNCOMPRESSED])),
            (PHOTOMETRIC_INTERPRETATION, 3, 1, short(&[PHOTOMETRIC_CFA])),
            (STRIP_OFFSETS, 4, 1, long(PATCHED_BELOW)),
            (ORIENTATION, 3, 1, short(&[orientation])),
            (SAMPLES_PER_PIXEL, 3, 1, short(&[1])),
            (ROWS_PER_STRIP, 4, 1, long(h)),
            (STRIP_BYTE_COUNTS, 4, 1, long(w * h * 2)),
            (PLANAR_CONFIGURATION, 3, 1, short(&[1])),
            (CFA_REPEAT_PATTERN_DIM, 3, 2, short(&[2, 2])),
            (CFA_PATTERN, 1, 4, vec![0, 1, 1, 2]),
            (DNG_VERSION, 1, 4, vec![1, 4, 0, 0]),
            (BLACK_LEVEL, 3, 1, short(&[64])),
            (WHITE_LEVEL, 4, 1, long(65535)),
        ];
        if preview.is_some() {
            root_tags.push((SUB_IFDS, 4, 1, long(PATCHED_BELOW)));
        }
        root_tags.extend(extra);
        root_tags.sort_by_key(|t| t.0);

        let root_ifd_len = 2 + root_tags.len() * 12 + 4;
        let root_extra_at = 8 + root_ifd_len;
        let root_extra_len: usize = root_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
        let raw_data_at = root_extra_at + root_extra_len;
        let after_raw = raw_data_at + raw_pixels.len() * 2;
        root_tags
            .iter_mut()
            .find(|t| t.0 == STRIP_OFFSETS)
            .unwrap()
            .3 = long(raw_data_at as u32);
        if preview.is_some() {
            root_tags.iter_mut().find(|t| t.0 == SUB_IFDS).unwrap().3 = long(after_raw as u32);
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
                (NEW_SUBFILE_TYPE, 4, 1, long(REDUCED_RESOLUTION_IMAGE)),
                (IMAGE_WIDTH, 4, 1, long(pw)),
                (IMAGE_LENGTH, 4, 1, long(ph)),
                (BITS_PER_SAMPLE, 3, 3, short(&[8, 8, 8])),
                (COMPRESSION, 3, 1, short(&[JPEG_COMPRESSION])),
                (
                    PHOTOMETRIC_INTERPRETATION,
                    3,
                    1,
                    short(&[PHOTOMETRIC_YCBCR]),
                ),
                (STRIP_OFFSETS, 4, 1, long(PATCHED_BELOW)),
                (SAMPLES_PER_PIXEL, 3, 1, short(&[3])),
                (ROWS_PER_STRIP, 4, 1, long(ph)),
                (STRIP_BYTE_COUNTS, 4, 1, long(jpeg.len() as u32)),
                (PLANAR_CONFIGURATION, 3, 1, short(&[1])),
            ];
            sub_tags.sort_by_key(|t| t.0);
            let sub_ifd_len = 2 + sub_tags.len() * 12 + 4;
            let sub_extra_at = after_raw + sub_ifd_len;
            let sub_extra_len: usize = sub_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
            let jpeg_at = sub_extra_at + sub_extra_len;
            sub_tags
                .iter_mut()
                .find(|t| t.0 == STRIP_OFFSETS)
                .unwrap()
                .3 = long(jpeg_at as u32);
            write_ifd(&mut out, sub_tags, sub_extra_at);
            assert_eq!(out.len(), jpeg_at);
            out.extend_from_slice(jpeg);
        }
        out
    }

    fn embedded_preview_at_least(bytes: Arc<Vec<u8>>, min_px: u32) -> Result<Preview, IoError> {
        super::embedded_preview_at_least(|| Ok(bytes.clone()), min_px)
    }

    fn embedded_preview(bytes: Arc<Vec<u8>>) -> Result<Preview, IoError> {
        embedded_preview_at_least(bytes, u32::MAX)
    }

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
        for (o, red_at) in [
            (1u16, (false, false)),
            (3, (true, true)),
            (6, (true, false)),
            (8, (false, true)),
        ] {
            let dng = Arc::new(synthetic_dng(64, 32, o, Some((64, 32, &jpeg))));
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
                assert!(
                    px(x, y)[0] > 150 && px(x, y)[2] < 100,
                    "o {o}, min {min_px}"
                );
            }
        }
        let bare = Arc::new(test_files::orf(1, &[]));
        assert!(embedded_preview_at_least(bare, 1).unwrap().is_none());
    }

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
        entry(NEW_SUBFILE_TYPE, long, REDUCED_RESOLUTION_IMAGE);
        entry(IMAGE_WIDTH, long, w);
        entry(IMAGE_LENGTH, long, h);
        entry(BITS_PER_SAMPLE, short, 8);
        entry(COMPRESSION, short, 1);
        entry(PHOTOMETRIC_INTERPRETATION, short, 2);
        entry(STRIP_OFFSETS, long, px_at as u32);
        entry(ORIENTATION, short, 1);
        entry(SAMPLES_PER_PIXEL, short, 3);
        entry(ROWS_PER_STRIP, long, h);
        entry(STRIP_BYTE_COUNTS, long, px_len as u32);
        entry(DNG_VERSION, 1, u32::from_le_bytes([1, 4, 0, 0]));
        f.extend_from_slice(&0u32.to_le_bytes());
        assert_eq!(f.len(), px_at);
        f.extend(std::iter::repeat_n(rgb, (w * h) as usize).flatten());
        for j in jpegs {
            f.extend_from_slice(j);
        }
        f
    }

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
        assert_eq!(
            decodes(&same, u32::MAX),
            (0, 40, 20, false),
            "rawler's, no decode"
        );
        let more = Arc::new(dng_with_thumbnail(
            40,
            20,
            green,
            &[&quadrant_jpeg(16, 8), &quadrant_jpeg(80, 40)],
        ));
        assert_eq!(
            decodes(&more, u32::MAX),
            (1, 80, 40, true),
            "the larger JPEG"
        );
        assert_eq!(
            decodes(&more, 10),
            (1, 16, 8, true),
            "the smallest big enough"
        );
        assert_eq!(decodes(&more, 30), (1, 40, 20, true), "80 at 1/2 scale");
    }

    #[test]
    fn the_file_is_let_go_once_its_preview_is_cut_out() {
        let dng = synthetic_dng(64, 32, 1, Some((64, 32, &quadrant_jpeg(64, 32))));
        let file = std::cell::RefCell::new(Some(Arc::new(dng)));
        WATCHED_FILE.set(WatchedFile {
            file: Arc::downgrade(file.borrow().as_ref().unwrap()),
            held_while_decoding: false,
        });
        let handed_over_once = || {
            let handed = file.borrow_mut().take();
            handed.ok_or_else(|| IoError::Decode("asked for twice".into()))
        };
        let preview = super::embedded_preview_at_least(handed_over_once, 64).unwrap();
        assert_eq!(preview.expect("a preview").0, Size::new(64, 32));
        assert!(!WATCHED_FILE.with_borrow(|watched| watched.held_while_decoding));
    }

    #[test]
    fn a_large_jpeg_that_does_not_decode_leaves_the_smaller_preview() {
        let small = quadrant_jpeg(16, 8);
        let mut damaged = quadrant_jpeg(80, 40);
        let scan = memchr::memmem::find(&damaged, b"\xFF\xDA").expect("a scan");
        damaged.truncate(scan);
        damaged.extend_from_slice(b"\xFF\xD9");
        let orf = Arc::new(test_files::orf(1, &[&small, &damaged]));
        let (size, _) = embedded_preview_at_least(orf, 40)
            .unwrap()
            .expect("the smaller preview");
        assert_eq!(size, Size::new(16, 8));
    }

    #[test]
    fn an_embedded_jpeg_ends_at_its_own_end_marker() {
        let mut thumbnail_inside = quadrant_jpeg(40, 24);
        let thumbnail = quadrant_jpeg(16, 8);
        let mut segment = b"\xFF\xE1".to_vec();
        segment.extend_from_slice(&(thumbnail.len() as u16 + 2).to_be_bytes());
        segment.extend_from_slice(&thumbnail);
        thumbnail_inside.splice(2..2, segment);
        for jpeg in [quadrant_jpeg(40, 24), thumbnail_inside] {
            let mut in_a_file = jpeg.clone();
            in_a_file.extend_from_slice(b"\x00\xFF\xD9 what follows it in the file");
            assert_eq!(jpeg_length(&in_a_file), Some(jpeg.len()));
            assert_eq!(jpeg_length(&jpeg[..jpeg.len() - 2]), None, "cut off");
        }
    }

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
                let mean =
                    rgba.chunks(4).map(|p| p[1] as u64).sum::<u64>() / (rgba.len() / 4) as u64;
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

    #[test]
    fn jpeg_size_reads_the_frame_header_and_rejects_the_rest() {
        let j = quadrant_jpeg(40, 24);
        assert_eq!(jpeg_size(&j), Some((40, 24)));
        assert_eq!(jpeg_size(&j[..20]), None, "cut off before its frame");
        assert_eq!(jpeg_size(b"\xFF\xD8\xFF\xE0\x00"), None);
        assert_eq!(jpeg_size(b"not a jpeg"), None);
        let lossless = [0xFF, 0xD8, 0xFF, 0xC3, 0, 11, 8, 0, 8, 0, 8, 1, 1, 0x11, 0];
        assert_eq!(jpeg_size(&lossless), None);
        let mut grey = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut grey)
            .encode_image(&image::GrayImage::new(40, 24))
            .unwrap();
        assert_eq!(jpeg_size(&grey), None);
    }

    #[test]
    fn embedded_preview_extracts_with_orientation_and_handles_missing() {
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
        assert_eq!(
            size,
            Size::new(32, 64),
            "orientation 6 swaps 64×32 -> 32×64"
        );
        assert_eq!(rgba.len(), (32 * 64 * 4) as usize);
        let tr = ((4 * 32 + 27) * 4) as usize;
        assert!(
            rgba[tr] > 180 && rgba[tr + 2] < 80,
            "top-right should be red after Rotate90: {:?}",
            &rgba[tr..tr + 4]
        );
        let tl = ((4 * 32 + 4) * 4) as usize;
        assert!(
            rgba[tl + 2] > 150 && rgba[tl] < 80,
            "top-left should be blue after Rotate90: {:?}",
            &rgba[tl..tl + 4]
        );

        let dng_no_prev = Arc::new(synthetic_dng(64, 32, 1, None));
        assert!(embedded_preview(dng_no_prev).unwrap().is_none());

        assert!(
            embedded_preview(Arc::new(b"not a raw".to_vec()))
                .unwrap()
                .is_none()
        );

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

    #[test]
    fn dng_lens_info_and_gain_maps_are_decoded() {
        let ascii = |s: &str| {
            let mut b = s.as_bytes().to_vec();
            b.push(0);
            (b.len() as u32, b)
        };
        let rational = |n: u32, d: u32| [n.to_le_bytes(), d.to_le_bytes()].concat();
        let mut ops = Vec::new();
        for site in 0..4u32 {
            let g = 1.0 + site as f32 / 10.0;
            let gains = if site == 0 { [1.0f32, 2.0] } else { [g, g] };
            ops.push((
                crate::dng::GAIN_MAP_ID,
                crate::dng::tests::gain_map_params(
                    crate::dng::tests::GainMapGrid {
                        area: [site / 2, site % 2, 16, 24],
                        plane: [0, 1],
                        pitch: [2, 2],
                        points: [1, 2],
                        spacing: [1.0, 1.0 - 1.0 / 24.0],
                        origin: [0.5, 0.5 / 24.0],
                        map_planes: 1,
                    },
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
            6,
            None,
            vec![
                (271, 2, make_n, make),
                (272, 2, model_n, model),
                (33437, 5, 1, rational(168, 100)),
                (37386, 5, 1, rational(690, 100)),
                (41989, 3, 1, 24u16.to_le_bytes().to_vec()),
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
        assert_eq!(gm.period(), [2, 2]);
        let SourcePixels::Mosaic(m) = &img.pixels else {
            panic!("CFA source")
        };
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
                assert_eq!(
                    m.cfa.color_at(x as u32, y as u32) == 0,
                    site == 0,
                    "the R site of the frame's CFA is the one carrying the ramp"
                );
            }
        }
        let binned = bin_source_image(&img, 2);
        assert_eq!(binned.lens, img.lens);
        assert_eq!(binned.shading, img.shading);
    }

    #[test]
    fn read_noise_below_black_averages_to_zero_in_every_colour() {
        const BLACK: f32 = 512.0;
        let side = 128;
        let mut random = crate::testing::Gaussian::seeded(5);
        let data: Vec<f32> = (0..side * side * 3)
            .map(|_| BLACK + 12.0 * random.draw())
            .collect();
        let mean = |values: &[f32]| values.iter().sum::<f32>() / values.len() as f32;
        for (kind, cfa) in [
            (DevKind::Cfa, Some((2, [0, 1, 1, 2].as_slice()))),
            (DevKind::LinearRgb, None),
        ] {
            let mut dev = develop(kind, cfa, side, (0, 0, side, side), Orient::Normal);
            dev.blacklevel = vec![BLACK];
            dev.whitelevel = [4096.0; 3];
            for bin in [1, 4] {
                let (pixels, _, _) = dev.binned(DevData::F32(&data), bin).unwrap();
                let levels: Vec<f32> = match pixels {
                    SourcePixels::Mosaic(m) => m.data,
                    SourcePixels::Rgb(t) => t.iter().flat_map(|t| [t[0], t[1], t[2]]).collect(),
                    SourcePixels::Rgb8(_) => panic!("developed pixels are mosaic or f32 rgb"),
                };
                assert!(levels.iter().any(|v| *v < 0.0), "{kind:?} bin {bin}");
                assert!(mean(&levels).abs() < 1e-4, "{kind:?} bin {bin}");
            }
        }
    }

    fn clipping_glow(dev: &Develop, fw: usize, fh: usize) -> Vec<u16> {
        let level = |x: usize, y: usize, k: usize| {
            let d = |v: usize, n: usize| (v as f32 / n as f32 - 0.5) * 4.0;
            let light = 1.7 * (-(d(x, fw).powi(2) + d(y, fh).powi(2))).exp() + 0.05;
            let colour = match dev.kind {
                DevKind::Cfa => dev.color(x, y) as usize,
                DevKind::LinearRgb | DevKind::Mono => k,
            };
            let scene = [0.5, 0.75, 0.45][colour] * light;
            (scene / dev.wb[colour] * 1000.0).min(1000.0) as u16
        };
        (0..fh)
            .flat_map(|y| (0..fw).flat_map(move |x| (0..dev.cpp).map(move |k| (x, y, k))))
            .map(|(x, y, k)| level(x, y, k))
            .collect()
    }

    #[test]
    fn full_tiled_and_binned_developments_all_see_rebuilt_highlights() {
        let (fw, fh) = (96, 64);
        for (kind, cfa) in [
            (DevKind::Cfa, Some((2, [0, 1, 1, 2].as_slice()))),
            (DevKind::LinearRgb, None),
        ] {
            let mut dev = develop(kind, cfa, fw, (0, 0, fw, fh), Orient::Rotate90);
            dev.wb = [2.0, 1.0, 1.5];
            let data = clipping_glow(&dev, fw, fh);
            let source = |dev: &Develop| {
                dev.source(DevData::U16(&data), SourceId("glow".into()), 1)
                    .unwrap()
            };
            let brightest = |pixels: &SourcePixels| -> f32 {
                match pixels {
                    SourcePixels::Mosaic(m) => m.data.iter().copied().fold(0.0, f32::max),
                    SourcePixels::Rgb(t) => t.iter().map(|t| t[1]).fold(0.0, f32::max),
                    SourcePixels::Rgb8(_) => panic!("developed pixels are mosaic or f32 rgb"),
                }
            };
            let clipped = brightest(&source(&dev).pixels);
            dev.highlights = dev.highlights_of(DevData::U16(&data)).map(Arc::new);
            let full = source(&dev);
            let rebuilt = brightest(&full.pixels);
            assert!(rebuilt > clipped * 1.12, "{kind:?}: {rebuilt} vs {clipped}");
            let over_cap = brightest(&dev.binned(DevData::U16(&data), 2).unwrap().0);
            let proxy = brightest(&bin_source_image(&full, 2).pixels);
            for binned in [over_cap, proxy] {
                assert!(
                    binned > clipped * 1.1,
                    "{kind:?}: binned {binned} vs {clipped}"
                );
            }
            let (xs, ys) = (20..45, 30..70);
            let tile = dev.texels(DevData::U16(&data), xs.clone(), ys.clone());
            let whole = dev.texels(DevData::U16(&data), 0..dev.ow, 0..dev.oh);
            let cut: Vec<[f32; 4]> = ys
                .flat_map(|y| whole[y * dev.ow..][xs.clone()].to_vec())
                .collect();
            assert_eq!(tile, cut, "{kind:?}");
        }
    }

    #[test]
    fn linear_dngs_are_developed_with_their_gain_maps_and_radial_vignetting() {
        let gain_map = |plane: u32, gain: f32| {
            let grid = crate::dng::tests::GainMapGrid {
                area: [0, 0, 32, 48],
                plane: [plane, 1],
                pitch: [1, 1],
                points: [1, 1],
                spacing: [1.0, 1.0],
                origin: [0.5, 0.5],
                map_planes: 1,
            };
            (
                crate::dng::GAIN_MAP_ID,
                crate::dng::tests::gain_map_params(grid, &[gain]),
            )
        };
        let vignette: Vec<u8> = [0.5f64, 0.0, 0.0, 0.0, 0.0, 0.5, 0.5]
            .iter()
            .flat_map(|v| v.to_be_bytes())
            .collect();
        let radial = (crate::dng::FIX_VIGNETTE_RADIAL_ID, vignette);
        let dev = develop(
            DevKind::LinearRgb,
            None,
            48,
            (0, 0, 48, 32),
            Orient::Rotate90,
        );
        let gains = DngShading {
            dev: &dev,
            lists: [
                Some(crate::dng::tests::opcode_list(&[
                    gain_map(0, 1.5),
                    gain_map(2, 2.0),
                ])),
                Some(crate::dng::tests::opcode_list(&[radial])),
            ],
        }
        .of_planes();
        let shaded = Develop {
            plane_gains: gains,
            ..dev
        };
        let data = vec![400u16; 48 * 32 * 3];
        let at = |x: usize, y: usize| shaded.camera_rgb(&data, x, y);
        let (centre, corner) = (at(16, 24), at(0, 0));
        for (got, want) in centre.iter().zip([0.6, 0.4, 0.8]) {
            assert!((got - want).abs() < 0.01, "{centre:?}");
        }
        for (far, near) in corner.iter().zip(centre) {
            assert!((far / near - 1.5).abs() < 0.05, "{corner:?} vs {centre:?}");
        }
    }

    const ILLUMINANT_A: u16 = 17;
    const ILLUMINANT_D65: u16 = 21;

    fn calibrated_dng(extra: Vec<(u16, u16, u32, Vec<u8>)>) -> Vec<u8> {
        const COLOR_MATRIX_1: u16 = 50721;
        const COLOR_MATRIX_2: u16 = 50722;
        const AS_SHOT_NEUTRAL: u16 = 50728;
        let short = |v: u16| v.to_le_bytes().to_vec();
        let mut tags = vec![
            (
                COLOR_MATRIX_1,
                10,
                9,
                signed_rationals(&[0.95, -0.35, -0.10, -0.45, 1.30, 0.17, -0.06, 0.20, 0.62]),
            ),
            (
                COLOR_MATRIX_2,
                10,
                9,
                signed_rationals(&[0.80, -0.25, -0.09, -0.50, 1.35, 0.16, -0.12, 0.25, 0.66]),
            ),
            (AS_SHOT_NEUTRAL, 10, 3, signed_rationals(&[0.6, 1.0, 0.5])),
            (
                DngTag::CalibrationIlluminant1 as u16,
                3,
                1,
                short(ILLUMINANT_A),
            ),
            (
                DngTag::CalibrationIlluminant2 as u16,
                3,
                1,
                short(ILLUMINANT_D65),
            ),
        ];
        tags.extend(extra);
        synthetic_dng_with(96, 96, 1, None, tags)
    }

    fn signed_rationals(values: &[f64]) -> Vec<u8> {
        const DENOMINATOR: i32 = 10_000;
        values
            .iter()
            .flat_map(|v| [(v * f64::from(DENOMINATOR)).round() as i32, DENOMINATOR])
            .flat_map(i32::to_le_bytes)
            .collect()
    }

    fn decoded(bytes: Vec<u8>) -> SourceImage {
        decode(SourceId("dng".into()), 1, Arc::new(bytes))
            .unwrap()
            .expect("a DNG")
    }

    #[test]
    fn a_dng_develops_the_same_on_every_decode_and_by_its_forward_matrices() {
        let forward =
            signed_rationals(&[0.60, 0.25, 0.1142, 0.25, 0.80, -0.05, 0.02, -0.10, 0.9049]);
        let matrix = |img: &SourceImage| match &img.pixels {
            SourcePixels::Mosaic(m) => m.cam_to_xyz,
            _ => panic!("a CFA DNG decodes to a mosaic"),
        };
        let by_color_matrix = decoded(calibrated_dng(Vec::new()));
        for _ in 0..8 {
            let again = decoded(calibrated_dng(Vec::new()));
            assert_eq!(matrix(&again), matrix(&by_color_matrix));
            assert_eq!(again.as_shot, by_color_matrix.as_shot);
        }
        let by_forward_matrix = decoded(calibrated_dng(vec![
            (DngTag::ForwardMatrix1 as u16, 10, 9, forward.clone()),
            (DngTag::ForwardMatrix2 as u16, 10, 9, forward),
        ]));
        assert_ne!(matrix(&by_forward_matrix), matrix(&by_color_matrix));
        for img in [&by_color_matrix, &by_forward_matrix] {
            let white = matrix(img).apply([1.0; 3]);
            for (got, want) in white.iter().zip(crate::color::Chromaticity::D65.to_xyz()) {
                let as_bright_as_a_camera_shows_it =
                    want * STOPS_CAMERAS_BRIGHTEN_THEIR_RAWS_BY.exp2();
                assert!(
                    (got - as_bright_as_a_camera_shows_it).abs() < 2e-4,
                    "{white:?}"
                );
            }
        }
    }

    #[test]
    fn a_monochrome_raw_starts_as_bright_as_a_colour_one_at_every_size() {
        let gain = STOPS_CAMERAS_BRIGHTEN_THEIR_RAWS_BY.exp2() as f32;
        let dev = Develop {
            starting_gain: gain,
            ..develop(DevKind::Mono, None, 8, (0, 0, 8, 8), Orient::Normal)
        };
        let data = vec![250u16; 64];
        for bin in [1, 2] {
            let (pixels, ..) = dev.binned(DevData::U16(&data), bin).unwrap();
            let SourcePixels::Rgb(texels) = pixels else {
                panic!("a monochrome raw develops to grey pixels");
            };
            for texel in texels {
                assert!((texel[0] - 0.25 * gain).abs() < 1e-6, "{texel:?}");
            }
        }
        let mut row = vec![[0.0; 4]; 8];
        dev.texel_block(&data, &dev.row_tables(), 0, 0, &mut row);
        assert!(row.iter().all(|t| (t[0] - 0.25 * gain).abs() < 1e-6));
    }

    #[test]
    fn a_dng_noise_profile_becomes_the_noise_of_the_mosaic_and_binning_averages_it() {
        let profile: Vec<u8> = [3e-4f64, 2e-6]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let tag = (DngTag::NoiseProfile as u16, 12, 2, profile);
        let img = decoded(calibrated_dng(vec![tag]));
        let noise_of = |img: &SourceImage| match &img.pixels {
            SourcePixels::Mosaic(m) => m.noise,
            SourcePixels::Rgb(_) | SourcePixels::Rgb8(_) => panic!("a CFA DNG decodes to a mosaic"),
        };
        let noise = noise_of(&img);
        assert_eq!(
            (noise.shot_gain, noise.read_variance),
            ([3e-4; 3], [2e-6; 3])
        );
        let greens_averaged_in_a_bayer_bin_of_two = 2.0;
        let binned = noise_of(&bin_source_image(&img, 2));
        assert_eq!(binned.shot_gain[0], noise.shot_gain[0]);
        assert_eq!(
            binned.shot_gain[1],
            noise.shot_gain[1] / greens_averaged_in_a_bayer_bin_of_two
        );
    }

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
        let r2 = (12f32.powi(2) + 8f32.powi(2)) / (11.5f32.powi(2) + 7.5f32.powi(2));
        let want = 0.96 + 0.03 * r2;
        let rel = w.ratio(1, 1.0) / w.ratio(1, 0.0);
        assert!((rel - want / 0.96).abs() < 1e-4, "{rel}");
        assert!(w.ratio(0, 1.0) > w.ratio(2, 1.0));
        assert!((w.ratio(0, 1.0) - 1.0).abs() < 1e-4, "{}", w.ratio(0, 1.0));
        let gm = img.shading.as_ref().expect("radial gains");
        assert_eq!(gm.period(), [1, 1]);
        assert!(gm.gain_at(0, 0, img.size) > 1.3);
        let binned = bin_source_image(&img, 2);
        assert_eq!(binned.lens_warp, img.lens_warp);
    }

    #[test]
    fn binned_sources_keep_only_shading_whose_period_divides_the_cfa() {
        use crate::io::GainGrid;
        let grid = GainGrid::new([1, 1], [0.5, 0.5], [1.0, 1.0], vec![1.5]).unwrap();
        let map = |period: [u32; 2]| {
            GainMap::new(period, vec![grid.clone(); (period[0] * period[1]) as usize]).unwrap()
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
                    noise: NoiseModel::typical_at_iso(UNKNOWN_ISO),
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
