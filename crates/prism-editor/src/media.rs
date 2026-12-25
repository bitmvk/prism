use crate::export::ExportLocation;
use crate::geometry::{Aspect, ImageSize};
use image::metadata::Orientation;
use prism_core::geom::Size;
use prism_core::jpeg;
use prism_core::orientation::{apply_orientation, size_once_upright};
use prism_core::poison;
use prism_core::raw::{
    HEAD_WITH_ANY_RAW_SIGNATURE_BYTES, RAW_EXTENSIONS, has_raw_signature, is_raw_name,
};
use rune::FileHandle;
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Access {
    Full,
    Partial,
    None,
}

impl Access {
    pub fn any(self) -> bool {
        self != Self::None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exists {
    Present,
    Gone,
    Unknown,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MediaKind {
    Jpeg,
    Png,
    Heif,
    Raw,
    Other,
}

const PICTURE_EXTENSIONS_BESIDE_RAWS: [(&str, MediaKind); 10] = [
    ("jpg", MediaKind::Jpeg),
    ("jpeg", MediaKind::Jpeg),
    ("png", MediaKind::Png),
    ("heic", MediaKind::Heif),
    ("heif", MediaKind::Heif),
    ("avif", MediaKind::Heif),
    ("tif", MediaKind::Other),
    ("tiff", MediaKind::Other),
    ("webp", MediaKind::Other),
    ("bmp", MediaKind::Other),
];

pub(crate) fn picture_extensions() -> Vec<&'static str> {
    let beside_raws = PICTURE_EXTENSIONS_BESIDE_RAWS.iter().map(|(ext, _)| ext);
    beside_raws.chain(RAW_EXTENSIONS).copied().collect()
}

impl MediaKind {
    pub const ALL: [MediaKind; 5] = [Self::Jpeg, Self::Png, Self::Heif, Self::Raw, Self::Other];

    pub fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Heif => "HEIC",
            Self::Raw => "RAW",
            Self::Other => "Other",
        }
    }

    pub fn of(mime: &str, name: &str) -> MediaKind {
        let named = Self::of_a_picture_named(name);
        let mime = mime.to_ascii_lowercase();
        if named == Some(Self::Raw) || mime == "image/dng" || mime.contains("raw") {
            return Self::Raw;
        }
        match (mime.as_str(), named) {
            ("image/jpeg", _) | (_, Some(Self::Jpeg)) => Self::Jpeg,
            ("image/png", _) | (_, Some(Self::Png)) => Self::Png,
            ("image/heic" | "image/heif" | "image/avif", _) | (_, Some(Self::Heif)) => Self::Heif,
            _ if mime.starts_with("image/x-") => Self::Raw,
            _ => Self::Other,
        }
    }

    fn of_a_picture_named(name: &str) -> Option<MediaKind> {
        if is_raw_name(name) {
            return Some(Self::Raw);
        }
        let (_, ext) = name.rsplit_once('.')?;
        PICTURE_EXTENSIONS_BESIDE_RAWS
            .iter()
            .find(|(known, _)| ext.eq_ignore_ascii_case(known))
            .map(|&(_, kind)| kind)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MediaItem {
    pub uri: String,
    pub name: String,
    pub album_id: String,
    pub album: String,
    pub kind: MediaKind,
    pub date: i64,
    pub modified: i64,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Album {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) count: usize,
    pub(crate) cover: String,
}

pub(crate) fn albums(items: &[MediaItem]) -> Vec<Album> {
    let mut by_id: std::collections::HashMap<&str, Album> = std::collections::HashMap::new();
    for it in items {
        by_id
            .entry(&it.album_id)
            .and_modify(|a| a.count += 1)
            .or_insert_with(|| Album {
                id: it.album_id.clone(),
                name: it.album.clone(),
                count: 1,
                cover: it.uri.clone(),
            });
    }
    let mut out: Vec<Album> = by_id.into_values().collect();
    out.sort_by_cached_key(|a| (a.name.to_lowercase(), a.id.clone()));
    out
}

pub const PLATFORM_FIELD_END: char = '\u{1f}';
pub const PLATFORM_RECORD_END: char = '\u{1e}';
const STORAGE_ROOT_ALBUM: &str = "Other";

pub fn parse_media_store(text: &str) -> Vec<MediaItem> {
    text.split(PLATFORM_RECORD_END)
        .filter_map(|rec| {
            let mut f = rec.split(PLATFORM_FIELD_END);
            let (uri, name, album_id, album, mime, date) = (
                f.next()?,
                f.next()?,
                f.next()?,
                f.next()?,
                f.next()?,
                f.next()?,
            );
            Some(MediaItem {
                kind: MediaKind::of(mime, name),
                uri: uri.to_string(),
                name: name.to_string(),
                album_id: album_id.to_string(),
                album: if album.is_empty() {
                    STORAGE_ROOT_ALBUM.into()
                } else {
                    album.to_string()
                },
                date: date.parse().unwrap_or(0),
                modified: f.next().and_then(|m| m.parse().ok()).unwrap_or(0),
            })
        })
        .collect()
}

pub fn media_store_id(uri: &str) -> Option<i64> {
    uri.strip_prefix("content://media/")?
        .rsplit('/')
        .next()?
        .parse()
        .ok()
}

#[derive(Clone)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Default)]
pub struct MemoryWarnings {
    told: std::sync::atomic::AtomicU64,
    wake: std::sync::Mutex<Option<rune::Waker>>,
}

impl MemoryWarnings {
    pub const fn new() -> Self {
        Self {
            told: std::sync::atomic::AtomicU64::new(0),
            wake: std::sync::Mutex::new(None),
        }
    }

    pub fn memory_ran_low(&self) {
        self.told.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let wake = poison::lock(&self.wake).clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    pub(crate) fn told(&self) -> u64 {
        self.told.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub(crate) fn wake_with(&self, wake: rune::Waker) {
        *poison::lock(&self.wake) = Some(wake);
    }
}

pub trait Media: Send + Sync {
    fn access(&self) -> Access;
    fn request_access(&self) {}
    fn open_app_settings(&self) -> bool {
        false
    }
    fn files_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    fn resumes(&self) -> u64 {
        0
    }
    fn memory_warnings(&self) -> Option<&MemoryWarnings> {
        None
    }
    fn items_revision(&self) -> Option<u64> {
        None
    }
    fn items(&self) -> Result<Vec<MediaItem>, String>;
    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String>;
    fn thumbnail(&self, _uri: &str, _long_edge: u32) -> Result<Option<Thumb>, String> {
        Ok(None)
    }
    fn exists(&self, uris: &[String]) -> Vec<Exists>;
    fn decode_image(
        &self,
        _bytes: &[u8],
        _long_edge: Option<u32>,
        _max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        Ok(None)
    }
    fn write_export(
        &self,
        _to: &ExportLocation,
        _name: &str,
        _mime: &str,
        _bytes: &[u8],
    ) -> Result<String, String> {
        Err("exports can't be saved here".into())
    }
    fn pick_export_folder(&self) -> bool {
        false
    }
    fn picked_export_folder(&self) -> Option<Option<ExportLocation>> {
        None
    }
    fn release_export_folder(&self, _to: &ExportLocation) {}
    fn heic_supported(&self) -> bool {
        false
    }
    fn encode_heic(
        &self,
        _img: &prism_core::ExportImage,
        _quality: u8,
        _exif: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        Err("HEIC isn't available on this device".into())
    }
    fn platform_diagnostics(&self) -> Option<String> {
        None
    }
    fn share_text(&self, _title: &str, _text: &str) -> bool {
        false
    }
    #[cfg(test)]
    fn exports(&self) -> Option<&ExportSink> {
        None
    }
}

#[cfg(test)]
#[derive(Clone, Debug)]
pub struct ExportedFile {
    pub to: ExportLocation,
    pub name: String,
    pub mime: String,
    pub bytes: Vec<u8>,
}

#[cfg(test)]
#[derive(Default)]
pub struct ExportSink {
    pub files: std::sync::Mutex<Vec<ExportedFile>>,
    pub heic: std::sync::atomic::AtomicBool,
    pub folder: std::sync::Mutex<Option<Option<ExportLocation>>>,
    pub released: std::sync::Mutex<Vec<ExportLocation>>,
    pub when_a_heic_is_encoded: std::sync::Mutex<Option<Box<dyn Fn() + Send>>>,
    picking: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl ExportSink {
    pub(crate) fn write(
        &self,
        to: &ExportLocation,
        name: &str,
        mime: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        let mut files = self.files.lock().unwrap();
        let taken: Vec<String> = files
            .iter()
            .filter(|f| f.to == *to)
            .map(|f| f.name.clone())
            .collect();
        let name = crate::export::unique_name(name, &taken);
        files.push(ExportedFile {
            to: to.clone(),
            name: name.clone(),
            mime: mime.into(),
            bytes: bytes.to_vec(),
        });
        Ok(name)
    }

    pub(crate) fn pick(&self) -> bool {
        let has = self.folder.lock().unwrap().is_some();
        self.picking.store(has, std::sync::atomic::Ordering::SeqCst);
        has
    }

    pub(crate) fn picked(&self) -> Option<Option<ExportLocation>> {
        if !self
            .picking
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return None;
        }
        self.folder.lock().unwrap().clone()
    }

    pub(crate) fn heic(&self, img: &prism_core::ExportImage) -> Result<Vec<u8>, String> {
        if !self.heic.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("HEIC isn't available on this device".into());
        }
        if let Some(hook) = self.when_a_heic_is_encoded.lock().unwrap().as_ref() {
            hook();
        }
        let yuv = crate::export::i420(img);
        Ok([
            &b"\0\0\0\x18ftypheic"[..],
            &(yuv.len() as u32).to_le_bytes(),
        ]
        .concat())
    }
}

#[cfg(test)]
macro_rules! export_sink_media {
    ($sink:ident) => {
        fn write_export(
            &self,
            to: &crate::export::ExportLocation,
            name: &str,
            mime: &str,
            bytes: &[u8],
        ) -> Result<String, String> {
            self.$sink.write(to, name, mime, bytes)
        }
        fn pick_export_folder(&self) -> bool {
            self.$sink.pick()
        }
        fn picked_export_folder(&self) -> Option<Option<crate::export::ExportLocation>> {
            self.$sink.picked()
        }
        fn heic_supported(&self) -> bool {
            self.$sink.heic.load(std::sync::atomic::Ordering::SeqCst)
        }
        fn release_export_folder(&self, to: &crate::export::ExportLocation) {
            self.$sink.released.lock().unwrap().push(to.clone());
        }
        fn encode_heic(
            &self,
            img: &prism_core::ExportImage,
            _quality: u8,
            _exif: Option<&[u8]>,
        ) -> Result<Vec<u8>, String> {
            self.$sink.heic(img)
        }
        fn exports(&self) -> Option<&crate::media::ExportSink> {
            Some(&self.$sink)
        }
    };
}
#[cfg(test)]
pub(crate) use export_sink_media;

#[cfg(not(target_os = "android"))]
pub(crate) fn write_into_folder(dir: &Path, name: &str, bytes: &[u8]) -> Result<String, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("can't create {}: {e}", dir.display()))?;
    let taken: Vec<String> = std::fs::read_dir(dir)
        .map_err(|e| e.to_string())?
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    let name = crate::export::unique_name(name, &taken);
    let path = dir.join(&name);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| format!("can't write {}: {e}", path.display()))?;
    use std::io::Write;
    f.write_all(bytes)
        .map_err(|e| format!("can't write {}: {e}", path.display()))?;
    Ok(name)
}

pub fn sort_newest_first(items: &mut [MediaItem]) {
    items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.uri.cmp(&b.uri)));
}

pub(crate) fn file_exists(path: &std::path::Path) -> Exists {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Exists::Present,
        Ok(_) => Exists::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Exists::Gone,
        Err(_) => Exists::Unknown,
    }
}

pub(crate) fn is_raw(kind: MediaKind, handle: &FileHandle) -> bool {
    use std::io::Read as _;
    if kind == MediaKind::Raw {
        return true;
    }
    let mut head = Vec::new();
    handle
        .reader()
        .and_then(|r| {
            r.take(HEAD_WITH_ANY_RAW_SIGNATURE_BYTES as u64)
                .read_to_end(&mut head)
        })
        .is_ok_and(|_| has_raw_signature(&head))
}

static RAW_PREVIEW_DECODE_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub(crate) fn decode_thumbnail(handle: &FileHandle, long_edge: u32) -> Result<Thumb, String> {
    let bytes = handle.read_bytes().map_err(|e| e.to_string())?;
    thumbnail_of(bytes, long_edge)
}

pub(crate) fn thumbnail_of(bytes: Vec<u8>, long_edge: u32) -> Result<Thumb, String> {
    let src = memory_source(bytes);
    if has_raw_signature(&src.bytes) {
        let _one = poison::lock(&RAW_PREVIEW_DECODE_LOCK);
        if let Ok(Some((size, rgba))) =
            prism_core::Engine::embedded_preview_at_least(&src, long_edge)
        {
            let img =
                image::RgbaImage::from_raw(size.w, size.h, rgba).ok_or("bad embedded preview")?;
            return Ok(fit_thumb(image::DynamicImage::ImageRgba8(img), long_edge));
        }
    }
    let decode = || -> image::ImageResult<image::DynamicImage> {
        let scaled = crate::guard(
            || Ok(scaled_jpeg(&src.bytes, long_edge)),
            |why| {
                eprintln!("prism: the scaled JPEG decoder panicked: {why}");
            },
        );
        let (mut img, orientation) = match scaled.ok().flatten() {
            Some(scaled) => scaled,
            None => {
                let (dec, orientation) = decoder(&src.bytes)?;
                (image::DynamicImage::from_decoder(dec)?, orientation)
            }
        };
        apply_orientation(&mut img, orientation);
        Ok(img)
    };
    let img = decode().map_err(|e| format!("can't decode it: {e}"))?;
    Ok(fit_thumb(img, long_edge))
}

const MAX_JPEG_DECODING_BUFFER_BYTES: usize = 512 << 20;

fn scaled_jpeg(
    bytes: &[u8],
    long_edge: u32,
) -> Option<(image::DynamicImage, image::metadata::Orientation)> {
    if !bytes.starts_with(jpeg::START_OF_IMAGE) {
        return None;
    }
    let mut dec = jpeg_decoder::Decoder::new(bytes);
    dec.set_max_decoding_buffer_size(MAX_JPEG_DECODING_BUFFER_BYTES);
    dec.read_info().ok()?;
    let info = dec.info()?;
    if !matches!(
        info.pixel_format,
        jpeg_decoder::PixelFormat::RGB24 | jpeg_decoder::PixelFormat::L8
    ) {
        return None;
    }
    let (width, height) = (u32::from(info.width), u32::from(info.height));
    let long = width.max(height);
    if long / 2 < long_edge {
        return None;
    }
    let fit = |side: u32| (u64::from(side) * u64::from(long_edge)).div_ceil(u64::from(long)) as u16;
    let (width, height) = dec.scale(fit(width), fit(height)).ok()?;
    let pixels = dec.decode().ok()?;
    let (width, height) = (u32::from(width), u32::from(height));
    let img = match info.pixel_format {
        jpeg_decoder::PixelFormat::RGB24 => {
            image::DynamicImage::ImageRgb8(image::RgbImage::from_raw(width, height, pixels)?)
        }
        jpeg_decoder::PixelFormat::L8 => {
            image::DynamicImage::ImageLuma8(image::GrayImage::from_raw(width, height, pixels)?)
        }
        _ => return None,
    };
    let orientation = dec
        .exif_data()
        .and_then(image::metadata::Orientation::from_exif_chunk)
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    Some((img, orientation))
}

fn memory_source(bytes: Vec<u8>) -> prism_core::io::MemorySource {
    prism_core::io::MemorySource {
        id: prism_core::edit::SourceId(String::new()),
        bytes: std::sync::Arc::new(bytes),
    }
}

fn decoder(
    bytes: &[u8],
) -> image::ImageResult<(impl image::ImageDecoder + '_, image::metadata::Orientation)> {
    use image::ImageDecoder as _;
    let mut dec = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()?
        .into_decoder()?;
    let orientation = dec
        .orientation()
        .unwrap_or(image::metadata::Orientation::NoTransforms);
    Ok((dec, orientation))
}

const HEADER_READ_BYTES: u64 = 512 * 1024;
const MIN_ASPECT_PREVIEW_LONG_EDGE_PX: u32 = 320;
const A_SIZE_REPEATED_THIS_OFTEN_IS_A_TILE: usize = 3;

fn upright_aspect(stored: Size, orientation: Orientation) -> f32 {
    let upright = size_once_upright(stored, orientation);
    Aspect::of_frame(ImageSize::new(upright.w, upright.h)).ratio()
}

fn raw_preview_aspect_in_its_head(head: &[u8]) -> Option<f32> {
    let orientation = u8::try_from(crate::exif::ifd0_orientation(head)?).ok()?;
    let sizes: Vec<(u32, u32)> = head
        .windows(jpeg::START_OF_IMAGE_AND_NEXT_MARKER.len())
        .enumerate()
        .filter(|(_, w)| *w == jpeg::START_OF_IMAGE_AND_NEXT_MARKER)
        .filter_map(|(at, _)| jpeg::colour_frame_size(&head[at..]))
        .collect();
    let repeats = |size: (u32, u32)| sizes.iter().filter(|s| **s == size).count();
    let (w, h) = sizes
        .iter()
        .copied()
        .filter(|&(w, h)| w.max(h) >= MIN_ASPECT_PREVIEW_LONG_EDGE_PX)
        .filter(|&size| repeats(size) < A_SIZE_REPEATED_THIS_OFTEN_IS_A_TILE)
        .min_by_key(|&(w, h)| w.max(h))?;
    Some(upright_aspect(
        Size::new(w, h),
        Orientation::from_exif(orientation).unwrap_or(Orientation::NoTransforms),
    ))
}

pub(crate) fn header_aspect(handle: &FileHandle) -> Result<f32, String> {
    use image::ImageDecoder as _;
    use std::io::Read as _;
    let aspect = |bytes: &[u8]| -> image::ImageResult<f32> {
        let (dec, orientation) = decoder(bytes)?;
        let (w, h) = dec.dimensions();
        Ok(upright_aspect(Size::new(w, h), orientation))
    };
    let mut head = Vec::new();
    handle
        .reader()
        .and_then(|r| r.take(HEADER_READ_BYTES).read_to_end(&mut head))
        .map_err(|e| e.to_string())?;
    let raw = has_raw_signature(&head);
    if !raw && let Ok(a) = aspect(&head) {
        return Ok(a);
    }
    if !raw
        && is_heif(&head)
        && let Some((w, h)) = heif_size(&head)
        && w > 0
        && h > 0
    {
        return Ok(w as f32 / h as f32);
    }
    if raw && let Some(a) = raw_preview_aspect_in_its_head(&head) {
        return Ok(a);
    }
    if raw && let Some(a) = crate::exif::tiff_raw_aspect(&head) {
        return Ok(a);
    }
    let bytes = if (head.len() as u64) < HEADER_READ_BYTES {
        head
    } else {
        handle.read_bytes().map_err(|e| e.to_string())?
    };
    let src = memory_source(bytes);
    if raw {
        if let Some(a) = crate::exif::tiff_raw_aspect(&src.bytes) {
            return Ok(a);
        }
        let _one = poison::lock(&RAW_PREVIEW_DECODE_LOCK);
        if let Ok(Some(a)) = prism_core::Engine::raw_aspect(&src) {
            return Ok(a);
        }
        if let Ok(Some((size, _))) =
            prism_core::Engine::embedded_preview_at_least(&src, MIN_ASPECT_PREVIEW_LONG_EDGE_PX)
        {
            return Ok(upright_aspect(size, Orientation::NoTransforms));
        }
    }
    aspect(&src.bytes).map_err(|e| format!("can't read its size: {e}"))
}

const HEIF_BRANDS: [&[u8; 4]; 12] = [
    b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1",
    b"avif", b"avis",
];

const FTYP_MAJOR_BRAND: std::ops::Range<usize> = 8..12;
const FTYP_COMPATIBLE_BRANDS_START: usize = 16;
const HEIF_META_SEARCH_BYTES: usize = 1 << 20;
const ISPE_WIDTH_AFTER_TYPE: usize = 8;
const ISPE_HEIGHT_AFTER_TYPE: usize = 12;

pub(crate) fn is_heif(bytes: &[u8]) -> bool {
    let Some(size) = bytes
        .get(0..4)
        .map(|b| u32::from_be_bytes(b.try_into().expect("4")))
    else {
        return false;
    };
    if bytes.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let end = (size as usize).clamp(FTYP_MAJOR_BRAND.start, bytes.len());
    let major = bytes.get(FTYP_MAJOR_BRAND).into_iter();
    let compatible = bytes
        .get(FTYP_COMPATIBLE_BRANDS_START..end)
        .unwrap_or_default()
        .as_chunks::<4>()
        .0;
    major
        .chain(compatible.iter().map(|b| b.as_slice()))
        .any(|b| HEIF_BRANDS.iter().any(|h| h.as_slice() == b))
}

pub(crate) fn heif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = &bytes[..bytes.len().min(HEIF_META_SEARCH_BYTES)];
    let be = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    head.windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"ispe")
        .filter_map(|(at, _)| {
            Some((
                be(at + ISPE_WIDTH_AFTER_TYPE)?,
                be(at + ISPE_HEIGHT_AFTER_TYPE)?,
            ))
        })
        .max_by_key(|&(w, h)| w as u64 * h as u64)
}

pub(crate) fn shrink_thumb(t: &Thumb, long_edge: u32) -> Thumb {
    match image::RgbaImage::from_raw(t.width, t.height, t.rgba.clone()) {
        Some(img) => fit_thumb(image::DynamicImage::ImageRgba8(img), long_edge),
        None => t.clone(),
    }
}

pub(crate) fn fit_thumb(img: image::DynamicImage, long_edge: u32) -> Thumb {
    let long = img.width().max(img.height());
    let img = if long > long_edge {
        let near = long_edge.saturating_mul(2);
        let img = if long > near {
            img.thumbnail(near, near)
        } else {
            img
        };
        img.resize(
            long_edge,
            long_edge,
            image::imageops::FilterType::CatmullRom,
        )
    } else {
        img
    };
    let rgba = img.to_rgba8();
    Thumb {
        width: rgba.width(),
        height: rgba.height(),
        rgba: rgba.into_raw(),
    }
}

pub(crate) fn pictures_under(dir: &Path, folders_deep: usize) -> std::io::Result<Vec<PathBuf>> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        let (path, name) = (entry.path(), entry.file_name());
        let name = name.to_string_lossy();
        if kind.is_dir() && folders_deep > 0 && !name.starts_with('.') {
            match pictures_under(&path, folders_deep - 1) {
                Ok(in_it) => found.extend(in_it),
                Err(e) => eprintln!("prism: can't read {}: {e}", path.display()),
            }
        } else if kind.is_file() && MediaKind::of_a_picture_named(&name).is_some() {
            found.push(path);
        }
    }
    Ok(found)
}

#[cfg(not(target_os = "android"))]
pub(crate) struct FolderMedia {
    pub(crate) root: PathBuf,
}

#[cfg(not(target_os = "android"))]
const PICKER_FOLDERS_DEEP: usize = 4;

#[cfg(not(target_os = "android"))]
impl FolderMedia {
    pub(crate) fn pictures() -> Option<Self> {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        Some(Self {
            root: PathBuf::from(home).join("Pictures"),
        })
    }

    fn item(path: &Path) -> MediaItem {
        let name_of = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned());
        let name = name_of(path).unwrap_or_default();
        let album = path.parent().unwrap_or(path);
        let date = std::fs::metadata(path)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        MediaItem {
            uri: path.to_string_lossy().into_owned(),
            kind: MediaKind::of("", &name),
            name,
            album_id: album.to_string_lossy().into_owned(),
            album: name_of(album).unwrap_or_else(|| "Pictures".into()),
            date,
            modified: date,
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Media for FolderMedia {
    fn access(&self) -> Access {
        Access::Full
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        let paths = match pictures_under(&self.root, PICKER_FOLDERS_DEEP) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            found => found.map_err(|e| format!("can't read {}: {e}", self.root.display()))?,
        };
        let mut items: Vec<MediaItem> = paths.iter().map(|path| Self::item(path)).collect();
        sort_newest_first(&mut items);
        Ok(items)
    }

    fn open(&self, uri: &str, _name: &str) -> Result<FileHandle, String> {
        let path = Path::new(uri);
        if !path.is_file() {
            return Err("the photo is no longer there".into());
        }
        Ok(FileHandle::from_path(path))
    }

    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        uris.iter().map(|u| file_exists(Path::new(u))).collect()
    }

    fn write_export(
        &self,
        to: &ExportLocation,
        name: &str,
        _mime: &str,
        bytes: &[u8],
    ) -> Result<String, String> {
        let dir = match to {
            ExportLocation::PrismAlbum => self.root.join("Prism"),
            ExportLocation::Folder { uri, .. } => PathBuf::from(uri),
        };
        write_into_folder(&dir, name, bytes)
    }
}

pub(crate) struct NoMedia;

impl Media for NoMedia {
    fn access(&self) -> Access {
        Access::Full
    }
    fn items(&self) -> Result<Vec<MediaItem>, String> {
        Ok(Vec::new())
    }
    fn open(&self, _: &str, _: &str) -> Result<FileHandle, String> {
        Err("the photo is no longer there".into())
    }
    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        vec![Exists::Unknown; uris.len()]
    }
}

#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestMedia {
    pub(crate) exports: ExportSink,
    pub(crate) memory_warnings: MemoryWarnings,
}

#[cfg(test)]
impl Media for TestMedia {
    fn access(&self) -> Access {
        Access::Full
    }
    fn memory_warnings(&self) -> Option<&MemoryWarnings> {
        Some(&self.memory_warnings)
    }
    fn items(&self) -> Result<Vec<MediaItem>, String> {
        Ok(Vec::new())
    }
    fn open(&self, _: &str, _: &str) -> Result<FileHandle, String> {
        Err("the photo is no longer there".into())
    }
    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        vec![Exists::Unknown; uris.len()]
    }
    export_sink_media!(exports);
}

pub(crate) fn for_tests() -> std::sync::Arc<dyn Media> {
    #[cfg(test)]
    {
        std::sync::Arc::new(TestMedia::default())
    }
    #[cfg(not(test))]
    {
        std::sync::Arc::new(NoMedia)
    }
}

pub fn host() -> std::sync::Arc<dyn Media> {
    #[cfg(target_os = "android")]
    {
        std::sync::Arc::new(NoMedia)
    }
    #[cfg(not(target_os = "android"))]
    {
        match FolderMedia::pictures() {
            Some(m) => std::sync::Arc::new(m),
            None => std::sync::Arc::new(NoMedia),
        }
    }
}

#[cfg(test)]
pub(crate) mod test_files {
    pub(crate) const W: u32 = 64;
    pub(crate) const H: u32 = 32;

    fn picture() -> image::RgbImage {
        image::RgbImage::from_fn(W, H, |x, y| {
            if x < W / 2 && y < H / 2 {
                image::Rgb([230, 20, 20])
            } else {
                image::Rgb([20, 40, 220])
            }
        })
    }

    fn jpeg_bytes() -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95)
            .encode_image(&picture())
            .unwrap();
        out
    }

    pub(crate) fn jpeg(o: u16) -> Vec<u8> {
        with_orientation(&jpeg_bytes(), o)
    }

    pub(crate) fn with_orientation(jpeg: &[u8], o: u16) -> Vec<u8> {
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&o.to_le_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let mut out = jpeg[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&((app1.len() + 2) as u16).to_be_bytes());
        out.extend_from_slice(&app1);
        out.extend_from_slice(&jpeg[2..]);
        out
    }

    type Tag = (u16, u16, u32, Vec<u8>);

    fn short(v: &[u16]) -> Vec<u8> {
        v.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn long(v: u32) -> Vec<u8> {
        v.to_le_bytes().to_vec()
    }

    fn tiff(mut ifds: Vec<(Vec<Tag>, Vec<u8>)>, sub: bool) -> Vec<u8> {
        let ifd_len = |tags: &[Tag]| {
            2 + tags.len() * 12
                + 4
                + tags
                    .iter()
                    .map(|t| t.3.len())
                    .filter(|&n| n > 4)
                    .sum::<usize>()
        };
        if sub {
            ifds[0].0.push((330, 4, 1, long(0)));
        }
        for (tags, _) in &mut ifds {
            tags.sort_by_key(|t| t.0);
        }
        let mut at = 8;
        let mut starts = Vec::new();
        for (tags, data) in &ifds {
            starts.push(at);
            at += ifd_len(tags) + data.len();
        }
        for (i, (tags, _)) in ifds.iter_mut().enumerate() {
            let data_at = (starts[i] + ifd_len(tags)) as u32;
            if let Some(t) = tags.iter_mut().find(|t| t.0 == 273) {
                t.3 = long(data_at);
            }
        }
        if sub {
            let to = starts[1] as u32;
            ifds[0].0.iter_mut().find(|t| t.0 == 330).unwrap().3 = long(to);
        }
        let mut out = b"II".to_vec();
        out.extend_from_slice(&42u16.to_le_bytes());
        out.extend_from_slice(&8u32.to_le_bytes());
        for (i, (tags, data)) in ifds.into_iter().enumerate() {
            assert_eq!(out.len(), starts[i]);
            let extra_at = starts[i] + 2 + tags.len() * 12 + 4;
            let mut extra = Vec::new();
            out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
            for (tag, ty, count, mut val) in tags {
                out.extend_from_slice(&tag.to_le_bytes());
                out.extend_from_slice(&ty.to_le_bytes());
                out.extend_from_slice(&count.to_le_bytes());
                if val.len() > 4 {
                    out.extend_from_slice(&((extra_at + extra.len()) as u32).to_le_bytes());
                    extra.append(&mut val);
                } else {
                    val.resize(4, 0);
                    out.extend_from_slice(&val);
                }
            }
            out.extend_from_slice(&0u32.to_le_bytes());
            out.append(&mut extra);
            out.extend_from_slice(&data);
        }
        out
    }

    pub(crate) fn orf(o: u16) -> Vec<u8> {
        prism_core::raw::test_files::orf(o, &[&jpeg_bytes()])
    }

    fn raw_tags(w: u32, h: u32, subfile: u32) -> Vec<Tag> {
        vec![
            (254, 4, 1, long(subfile)),
            (256, 4, 1, long(w)),
            (257, 4, 1, long(h)),
            (258, 3, 1, short(&[16])),
            (259, 3, 1, short(&[1])),
            (262, 3, 1, short(&[32803])),
            (273, 4, 1, long(0)),
            (277, 3, 1, short(&[1])),
            (278, 4, 1, long(h)),
            (279, 4, 1, long(w * h * 2)),
            (284, 3, 1, short(&[1])),
            (33421, 3, 2, short(&[2, 2])),
            (33422, 1, 4, vec![0, 1, 1, 2]),
            (50714, 3, 1, short(&[64])),
            (50717, 4, 1, long(65535)),
        ]
    }

    fn raw_data(w: u32, h: u32) -> Vec<u8> {
        vec![0x30; (w * h * 2) as usize]
    }

    pub(crate) fn dng(o: u16) -> Vec<u8> {
        let mut ifd0 = raw_tags(W, H, 0);
        ifd0.push((274, 3, 1, short(&[o])));
        ifd0.push((50706, 1, 4, vec![1, 4, 0, 0]));
        let jpeg = jpeg_bytes();
        let preview: Vec<Tag> = vec![
            (254, 4, 1, long(1)),
            (256, 4, 1, long(W)),
            (257, 4, 1, long(H)),
            (258, 3, 3, short(&[8, 8, 8])),
            (259, 3, 1, short(&[7])),
            (262, 3, 1, short(&[6])),
            (273, 4, 1, long(0)),
            (277, 3, 1, short(&[3])),
            (278, 4, 1, long(H)),
            (279, 4, 1, long(jpeg.len() as u32)),
            (284, 3, 1, short(&[1])),
        ];
        tiff(vec![(ifd0, raw_data(W, H)), (preview, jpeg)], true)
    }

    pub(crate) fn dng_rgb_first(o: u16) -> Vec<u8> {
        let rgb = picture().into_raw();
        let ifd0: Vec<Tag> = vec![
            (254, 4, 1, long(1)),
            (256, 4, 1, long(W)),
            (257, 4, 1, long(H)),
            (258, 3, 3, short(&[8, 8, 8])),
            (259, 3, 1, short(&[1])),
            (262, 3, 1, short(&[2])),
            (273, 4, 1, long(0)),
            (274, 3, 1, short(&[o])),
            (277, 3, 1, short(&[3])),
            (278, 4, 1, long(H)),
            (279, 4, 1, long(rgb.len() as u32)),
            (284, 3, 1, short(&[1])),
            (50706, 1, 4, vec![1, 4, 0, 0]),
        ];
        tiff(vec![(ifd0, rgb), (raw_tags(W, H, 0), raw_data(W, H))], true)
    }

    pub(crate) fn upright_for(img: &image::RgbaImage, o: u16) -> Result<(), String> {
        let (w, h) = img.dimensions();
        let swap = matches!(o, 5..=8);
        let want = if swap { (H, W) } else { (W, H) };
        let scale = w as f32 / want.0 as f32;
        if ((h as f32 / scale) - want.1 as f32).abs() > 1.0 {
            return Err(format!("{w}×{h} isn't shaped like {}×{}", want.0, want.1));
        }
        let red = |x: u32, y: u32| {
            let p = img.get_pixel(x, y);
            p[0] > 150 && p[2] < 100
        };
        let corners = [
            ((w / 8, h / 8), (false, false)),
            ((w - 1 - w / 8, h / 8), (true, false)),
            ((w / 8, h - 1 - h / 8), (false, true)),
            ((w - 1 - w / 8, h - 1 - h / 8), (true, true)),
        ];
        let at: Vec<(bool, bool)> = corners
            .iter()
            .filter(|((x, y), _)| red(*x, *y))
            .map(|(_, c)| *c)
            .collect();
        let want_at = match o {
            1 => (false, false),
            3 => (true, true),
            6 => (true, false),
            8 => (false, true),
            _ => return Err(format!("orientation {o} not checked")),
        };
        if at != [want_at] {
            return Err(format!("red at {at:?}, want {want_at:?} (right, bottom)"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heif_files_are_told_by_their_brands_and_sized_by_ispe() {
        let ftyp = |major: &[u8; 4], compatible: &[&[u8; 4]]| {
            let size = 16 + 4 * compatible.len() as u32;
            let mut b = [&size.to_be_bytes()[..], b"ftyp", major, &[0; 4]].concat();
            compatible.iter().for_each(|c| b.extend_from_slice(*c));
            b
        };
        assert!(is_heif(&ftyp(b"heic", &[b"mif1"])));
        assert!(
            is_heif(&ftyp(b"isom", &[b"mif1", b"miaf"])),
            "a compatible brand"
        );
        assert!(is_heif(&ftyp(b"avif", &[])));
        assert!(!is_heif(&ftyp(b"isom", &[b"mp41"])), "a video");
        assert!(!is_heif(b"II*\0junk"));
        assert!(!is_heif(&test_files::jpeg(1)));
        let ispe = |w: u32, h: u32| {
            [
                &20u32.to_be_bytes()[..],
                b"ispe",
                &[0; 4],
                &w.to_be_bytes(),
                &h.to_be_bytes(),
            ]
            .concat()
        };
        let file = [
            ftyp(b"heic", &[]),
            ispe(512, 512),
            ispe(4032, 3024),
            ispe(320, 240),
        ]
        .concat();
        assert_eq!(heif_size(&file), Some((4032, 3024)));
        assert_eq!(heif_size(&ftyp(b"heic", &[])), None);
    }

    #[test]
    fn a_heic_headers_aspect_comes_from_its_ispe_box() {
        let ftyp = [&16u32.to_be_bytes()[..], b"ftyp", b"heic", &[0; 4]].concat();
        let ispe = |w: u32, h: u32| {
            [
                &20u32.to_be_bytes()[..],
                b"ispe",
                &[0; 4],
                &w.to_be_bytes(),
                &h.to_be_bytes(),
            ]
            .concat()
        };
        let file = [ftyp, ispe(4032, 3024)].concat();
        let handle = FileHandle::from_bytes("a.heic", file);
        let got = header_aspect(&handle).unwrap();
        assert!((got - 4032.0 / 3024.0).abs() < 0.001, "aspect {got}");
    }

    #[test]
    fn thumbnails_are_upright_for_jpegs_and_raws_in_every_orientation() {
        type Make = fn(u16) -> Vec<u8>;
        let files: [(&str, Make); 4] = [
            ("jpeg", test_files::jpeg),
            ("dng", test_files::dng),
            ("dng with an rgb ifd0", test_files::dng_rgb_first),
            ("orf", test_files::orf),
        ];
        for (what, make) in files {
            for o in [1, 3, 6, 8] {
                let t = thumbnail_of(make(o), 1024).unwrap_or_else(|e| panic!("{what} {o}: {e}"));
                let img = image::RgbaImage::from_raw(t.width, t.height, t.rgba).unwrap();
                if let Err(e) = test_files::upright_for(&img, o) {
                    panic!("{what} in orientation {o}: {e}");
                }
                let handle = FileHandle::from_bytes(format!("p.{what}"), make(o));
                let t = decode_thumbnail(&handle, 16).unwrap();
                let swap = matches!(o, 6 | 8);
                assert_eq!(
                    (t.width > t.height),
                    !swap,
                    "{what} {o}: {}×{}",
                    t.width,
                    t.height
                );
                let want = if swap { 0.5 } else { 2.0 };
                let got = header_aspect(&handle).unwrap();
                assert!((got - want).abs() < 0.02, "{what} {o}: aspect {got}");
            }
        }
    }

    fn gradient_jpeg<P>(width: u32, height: u32, pixel: impl Fn(u32, u32) -> P) -> Vec<u8>
    where
        P: image::Pixel<Subpixel = u8> + image::PixelWithColorType,
    {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 92)
            .encode_image(&image::ImageBuffer::from_fn(width, height, pixel))
            .unwrap();
        out
    }

    fn smooth_colour(x: u32, y: u32) -> image::Rgb<u8> {
        image::Rgb([(x / 8) as u8, (y / 6) as u8, ((x + y) / 14) as u8])
    }

    #[test]
    fn a_large_jpeg_is_decoded_only_as_large_as_the_thumbnail_needs() {
        let colour = gradient_jpeg(2000, 1200, smooth_colour);
        let decoded =
            |long_edge| scaled_jpeg(&colour, long_edge).map(|(img, _)| (img.width(), img.height()));
        assert_eq!(decoded(200), Some((250, 150)), "an eighth");
        assert_eq!(decoded(512), Some((1000, 600)), "a half");
        assert_eq!(decoded(1001), None, "decoded whole");
        let grey = gradient_jpeg(2000, 1200, |x, y| image::Luma([(x + y) as u8]));
        let (img, _) = scaled_jpeg(&grey, 200).expect("a grey JPEG scales too");
        assert_eq!((img.width(), img.color()), (250, image::ColorType::L8));
    }

    #[test]
    fn a_thumbnail_from_a_scaled_decode_looks_like_one_from_the_whole_picture() {
        let jpeg = gradient_jpeg(2000, 1200, smooth_colour);
        let whole = fit_thumb(image::load_from_memory(&jpeg).unwrap(), 256);
        let scaled = thumbnail_of(jpeg, 256).unwrap();
        assert_eq!(
            (scaled.width, scaled.height),
            (whole.width, whole.height),
            "the same size"
        );
        let apart: u64 = scaled
            .rgba
            .iter()
            .zip(&whole.rgba)
            .map(|(&a, &b)| u64::from(a.abs_diff(b)))
            .sum();
        let mean_apart = apart as f64 / whole.rgba.len() as f64;
        assert!(mean_apart < 2.0, "mean difference {mean_apart}");
    }

    #[test]
    fn a_scaled_decode_puts_every_pixel_where_its_orientation_says() {
        let upright = gradient_jpeg(2000, 1200, smooth_colour);
        for o in 1..=8 {
            let turned = test_files::with_orientation(&upright, u16::from(o));
            assert!(scaled_jpeg(&turned, 256).is_some(), "{o}: decoded reduced");
            let mut whole = image::load_from_memory(&upright).unwrap();
            whole.apply_orientation(image::metadata::Orientation::from_exif(o).unwrap());
            let whole = fit_thumb(whole, 256);
            let scaled = thumbnail_of(turned, 256).unwrap();
            assert_eq!(
                (scaled.width, scaled.height),
                (whole.width, whole.height),
                "orientation {o}"
            );
            let furthest_apart = scaled
                .rgba
                .iter()
                .zip(&whole.rgba)
                .map(|(&a, &b)| a.abs_diff(b))
                .max();
            assert!(
                furthest_apart <= Some(8),
                "orientation {o}: {furthest_apart:?}"
            );
        }
    }

    #[test]
    fn a_jpeg_cut_short_still_gets_a_thumbnail() {
        let mut jpeg = gradient_jpeg(2000, 1200, smooth_colour);
        jpeg.truncate(jpeg.len() / 2);
        let thumb = thumbnail_of(jpeg, 256).expect("what arrived is shown");
        assert_eq!(thumb.width, 256);
    }

    #[test]
    fn raws_are_known_by_kind_or_content() {
        let jpeg = FileHandle::from_bytes("a.jpg", test_files::jpeg(1));
        let dng = FileHandle::from_bytes("no-extension", test_files::dng(1));
        assert!(is_raw(MediaKind::Raw, &jpeg));
        assert!(
            is_raw(MediaKind::Other, &dng),
            "a raw named and typed as nothing is still a raw"
        );
        for k in [
            MediaKind::Jpeg,
            MediaKind::Png,
            MediaKind::Heif,
            MediaKind::Other,
        ] {
            assert!(!is_raw(k, &jpeg));
        }
        let mut cr3 = vec![0, 0, 0, 24];
        cr3.extend_from_slice(b"ftypcrx ");
        for head in [&b"IIRO\x08\0"[..], b"IIU\0", b"FUJIFILMCCD-RAW 0201", &cr3] {
            assert!(has_raw_signature(head), "{head:?}");
        }
        assert!(!has_raw_signature(&test_files::jpeg(1)));
    }

    #[test]
    fn kinds_come_from_mime_and_extension() {
        assert_eq!(MediaKind::of("image/jpeg", "a.bin"), MediaKind::Jpeg);
        assert_eq!(MediaKind::of("", "A.JPG"), MediaKind::Jpeg);
        assert_eq!(MediaKind::of("image/png", "a.png"), MediaKind::Png);
        assert_eq!(MediaKind::of("image/heic", "a.heic"), MediaKind::Heif);
        assert_eq!(MediaKind::of("image/x-canon-cr2", "a.cr2"), MediaKind::Raw);
        assert_eq!(MediaKind::of("", "a.NEF"), MediaKind::Raw);
        assert_eq!(MediaKind::of("image/dng", "a"), MediaKind::Raw);
        assert_eq!(MediaKind::of("image/webp", "a.webp"), MediaKind::Other);
    }

    #[test]
    fn the_open_files_dialog_offers_every_picture_a_folder_shows() {
        let offered = picture_extensions();
        for ext in ["jpg", "avif", "bmp", "tiff", "nef", "3fr", "crw", "x3f"] {
            assert!(offered.contains(&ext), "{ext}");
        }
        for ext in offered {
            let named = MediaKind::of_a_picture_named(&format!("a.{ext}"));
            assert!(named.is_some(), "{ext}");
        }
    }

    #[test]
    fn media_store_answers_parse_with_empty_buckets_named_other() {
        let text = "content://media/external/images/media/7\u{1f}a.jpg\u{1f}1\u{1f}\u{1f}image/jpeg\u{1f}50\u{1f}\u{1e}";
        let items = parse_media_store(text);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].album, "Other");
        assert_eq!(items[0].date, 50);
        assert_eq!(items[0].kind, MediaKind::Jpeg);
        assert_eq!(media_store_id(&items[0].uri), Some(7));
        assert_eq!(media_store_id("content://com.android.providers/x"), None);
    }

    #[test]
    fn albums_count_items_and_take_the_newest_as_cover() {
        let item = |uri: &str, album: &str| MediaItem {
            uri: uri.into(),
            name: uri.into(),
            album_id: album.into(),
            album: album.into(),
            kind: MediaKind::Jpeg,
            date: 0,
            modified: 0,
        };
        let items = [item("1", "b"), item("2", "a"), item("3", "b")];
        let a = albums(&items);
        assert_eq!(a.len(), 2);
        assert_eq!(
            (a[0].name.as_str(), a[0].count, a[0].cover.as_str()),
            ("a", 1, "2")
        );
        assert_eq!(
            (a[1].name.as_str(), a[1].count, a[1].cover.as_str()),
            ("b", 2, "1")
        );
    }
}
