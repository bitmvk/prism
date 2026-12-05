//! The phone's photos, as the library and its import picker see them ([`Media`]): Android's
//! MediaStore on a phone (`media_android.rs`), the Pictures folder on desktop ([`FolderMedia`])
//! and a fake in tests. A photo is named by a URI the same media source can open again later,
//! so the library keeps that reference instead of a copy.
//!
//! [`Media`] is the only way app code reaches the platform's photos (and, on Android, its
//! files folder, the export location and the HEIC encoder). The Android side is a stopgap
//! bridge of Prism's own until Rune offers media access; switching to Rune's API then only
//! replaces `media_android.rs` behind this trait.

use crate::export::ExportLocation;
use rune::FileHandle;
#[cfg(not(target_os = "android"))]
use std::path::{Path, PathBuf};

/// Whether the app may read the phone's photos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    /// Every photo.
    Full,
    /// Only the photos the user picked in the system dialog (Android 14+'s "Select photos").
    /// Asking again lets the user pick more.
    #[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
    Partial,
    /// None: asking may show the system dialog (or, once the user chose "Don't allow" for
    /// good, nothing; then only the app's system settings can grant it).
    #[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
    None,
}

impl Access {
    /// Some photos can be read.
    pub(crate) fn any(self) -> bool {
        self != Self::None
    }
}

/// Whether a photo's original is still there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Exists {
    Present,
    /// Deleted (or moved): it can't be opened again.
    Gone,
    /// Can't tell now (no access, the media source not ready yet, an I/O error): asked again
    /// later, never shown as missing.
    Unknown,
}

/// A photo's file type, for the picker's type filter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum MediaKind {
    Jpeg,
    Png,
    Heif,
    Raw,
    Other,
}

impl MediaKind {
    pub(crate) const ALL: [MediaKind; 5] =
        [Self::Jpeg, Self::Png, Self::Heif, Self::Raw, Self::Other];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Jpeg => "JPEG",
            Self::Png => "PNG",
            Self::Heif => "HEIC",
            Self::Raw => "RAW",
            Self::Other => "Other",
        }
    }

    /// The kind of a file from its MIME type (when known) and its name.
    pub(crate) fn of(mime: &str, name: &str) -> MediaKind {
        let ext = name
            .rsplit_once('.')
            .map(|(_, e)| e.to_ascii_lowercase())
            .unwrap_or_default();
        let mime = mime.to_ascii_lowercase();
        if RAW_EXTENSIONS.contains(&ext.as_str()) || mime == "image/dng" || mime.contains("raw") {
            return Self::Raw;
        }
        match (mime.as_str(), ext.as_str()) {
            ("image/jpeg", _) | (_, "jpg" | "jpeg") => Self::Jpeg,
            ("image/png", _) | (_, "png") => Self::Png,
            ("image/heic" | "image/heif" | "image/avif", _) | (_, "heic" | "heif" | "avif") => {
                Self::Heif
            }
            _ if mime.starts_with("image/x-") => Self::Raw,
            _ => Self::Other,
        }
    }
}

/// File extensions of camera raw formats (what MediaStore and the desktop scan call RAW).
const RAW_EXTENSIONS: &[&str] = &[
    "3fr", "arw", "cr2", "cr3", "crw", "dcr", "dng", "erf", "iiq", "kdc", "mef", "mos", "mrw",
    "nef", "nrw", "orf", "pef", "raf", "raw", "rw2", "rwl", "sr2", "srf", "srw", "x3f",
];

/// One photo on the phone.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MediaItem {
    /// What [`Media::open`] opens it by (a `content://` URI on Android, a path on desktop).
    pub(crate) uri: String,
    /// Display file name.
    pub(crate) name: String,
    /// The album (folder) it is in: an id and a display name.
    pub(crate) album_id: String,
    pub(crate) album: String,
    pub(crate) kind: MediaKind,
    /// When it was taken (or last modified), in seconds since 1970.
    pub(crate) date: i64,
}

/// One album (folder) of photos, for the picker's location panel.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Album {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) count: usize,
    /// Its newest photo, shown as the album's cover.
    pub(crate) cover: String,
}

/// Every album in `items` (newest first), each with its count and its newest photo as cover,
/// ordered by name.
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
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    out
}

/// Ends each field in Android's `PrismMedia.query()` answer.
const FIELD: char = '\u{1f}';
/// Ends each image in Android's `PrismMedia.query()` answer.
const RECORD: char = '\u{1e}';

/// Parses Android's `PrismMedia.query()` answer: per image the fields URI, file name, album
/// id, album name, MIME type and date, each ended by [`FIELD`], then [`RECORD`].
#[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
pub(crate) fn parse_media_store(text: &str) -> Vec<MediaItem> {
    text.split(RECORD)
        .filter_map(|rec| {
            let mut f = rec.split(FIELD);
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
                // MediaStore leaves the bucket empty for files at the storage root.
                album: if album.is_empty() {
                    "Other".into()
                } else {
                    album.to_string()
                },
                date: date.parse().unwrap_or(0),
            })
        })
        .collect()
}

/// MediaStore's `_ID` in a content URI (`content://media/<volume>/images/media/<id>`).
#[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
pub(crate) fn media_store_id(uri: &str) -> Option<i64> {
    uri.strip_prefix("content://media/")?
        .rsplit('/')
        .next()?
        .parse()
        .ok()
}

/// A thumbnail: `width × height` RGBA.
#[derive(Clone)]
pub(crate) struct Thumb {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

/// Where the library finds photos: the import picker's list, reading originals, thumbnails and
/// whether originals still exist. Every call may block (disk, MediaStore): call them from
/// worker threads, except [`Media::access`], [`Media::request_access`],
/// [`Media::open_app_settings`] and [`Media::resumes`].
pub(crate) trait Media: Send + Sync {
    fn access(&self) -> Access;
    /// Asks for access (the system dialog on Android); the answer shows in a later
    /// [`Media::access`].
    fn request_access(&self) {}
    /// Opens the app's page in the system settings, where a permanently refused access can
    /// still be granted. False when there is no such page.
    fn open_app_settings(&self) -> bool {
        false
    }
    /// The app's private files folder, when the platform hands it over (Android).
    fn files_dir(&self) -> Option<std::path::PathBuf> {
        None
    }
    /// How many times the app came back to the foreground (photos may have been deleted
    /// meanwhile, or access changed).
    fn resumes(&self) -> u64 {
        0
    }
    /// Every photo the app may read, newest first ([`sort_newest_first`]).
    fn items(&self) -> Result<Vec<MediaItem>, String>;
    /// The photo `uri` for reading.
    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String>;
    /// The system's thumbnail of `uri`, upright, about `long_edge` pixels on its long edge;
    /// `None` when it has none (the caller then decodes the photo itself, see
    /// [`decode_thumbnail`]). Not upright for raws ([`is_raw`]).
    fn thumbnail(&self, _uri: &str, _long_edge: u32) -> Result<Option<Thumb>, String> {
        Ok(None)
    }
    /// Whether each of `uris` is still there, in order.
    fn exists(&self, uris: &[String]) -> Vec<Exists>;
    /// Image file `bytes` decoded by the platform, upright and sRGB, scaled down to `long_edge`
    /// pixels on its long edge (`None`: full size, refused when over `max_pixels`): for what
    /// the app can't decode itself (a HEIC/HEIF, [`is_heif`]; a raw it can't read, for its
    /// thumbnail). `Ok(None)` when the platform can't either, or refuses.
    fn decode_image(
        &self,
        _bytes: &[u8],
        _long_edge: Option<u32>,
        _max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        Ok(None)
    }
    /// Writes an export file into `to` as `name` (MIME type `mime`), or, when that name is
    /// taken, as the first free [`crate::export::unique_name`]. Returns the name written.
    fn write_export(
        &self,
        _to: &ExportLocation,
        _name: &str,
        _mime: &str,
        _bytes: &[u8],
    ) -> Result<String, String> {
        Err("exports can't be saved here".into())
    }
    /// Opens the platform's folder picker for the export location; its answer shows in a
    /// later [`Media::picked_export_folder`]. False when the platform has none (the app then
    /// asks with Rune's folder dialog).
    fn pick_export_folder(&self) -> bool {
        false
    }
    /// The folder picker's answer, once: `Some(None)` when it was cancelled.
    fn picked_export_folder(&self) -> Option<Option<ExportLocation>> {
        None
    }
    /// `to` is no longer the export location: gives up what the platform kept for it (a
    /// folder's persisted permission).
    fn release_export_folder(&self, _to: &ExportLocation) {}
    /// The platform can write HEIC ([`Media::encode_heic`]).
    fn heic_supported(&self) -> bool {
        false
    }
    /// A HEIC file of `img` (8-bit, even sides, sRGB) at quality 0–100, with `exif` (a TIFF
    /// block) when given.
    fn encode_heic(
        &self,
        _img: &prism_core::ExportImage,
        _quality: u8,
        _exif: Option<&[u8]>,
    ) -> Result<Vec<u8>, String> {
        Err("HEIC isn't available on this device".into())
    }
    /// The test media's export sink.
    #[cfg(test)]
    fn exports(&self) -> Option<&ExportSink> {
        None
    }
}

/// One file a test export wrote.
#[cfg(test)]
#[derive(Clone, Debug)]
pub(crate) struct ExportedFile {
    pub(crate) to: ExportLocation,
    pub(crate) name: String,
    pub(crate) mime: String,
    pub(crate) bytes: Vec<u8>,
}

/// Test media's export location, in memory: the files written, whether HEIC encodes, and the
/// folder picker's next answer.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct ExportSink {
    pub(crate) files: std::sync::Mutex<Vec<ExportedFile>>,
    pub(crate) heic: std::sync::atomic::AtomicBool,
    /// What the platform folder picker answers; `None` for no platform picker.
    pub(crate) folder: std::sync::Mutex<Option<Option<ExportLocation>>>,
    /// Folders given up ([`Media::release_export_folder`]).
    pub(crate) released: std::sync::Mutex<Vec<ExportLocation>>,
    /// The picker is open: its answer shows once.
    picking: std::sync::atomic::AtomicBool,
}

#[cfg(test)]
impl ExportSink {
    pub(crate) fn write(&self, to: &ExportLocation, name: &str, mime: &str, bytes: &[u8]) -> Result<String, String> {
        let mut files = self.files.lock().unwrap();
        let taken: Vec<String> = files.iter().filter(|f| f.to == *to).map(|f| f.name.clone()).collect();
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
        if !self.picking.swap(false, std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        self.folder.lock().unwrap().clone()
    }

    /// A stand-in HEIC: its brand and the I420 pixels' size.
    pub(crate) fn heic(&self, img: &prism_core::ExportImage) -> Result<Vec<u8>, String> {
        if !self.heic.load(std::sync::atomic::Ordering::SeqCst) {
            return Err("HEIC isn't available on this device".into());
        }
        let yuv = crate::export::i420(img);
        Ok([&b"\0\0\0\x18ftypheic"[..], &(yuv.len() as u32).to_le_bytes()].concat())
    }
}

/// Implements the export half of [`Media`] with an [`ExportSink`] (tests).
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

/// Writes `bytes` into folder `dir` as `name` or the first free name after it (desktop).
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
    // `create_new`: never overwrite a file that appeared meanwhile.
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

/// Sorts `items` newest first (by [`MediaItem::date`]), ties by URI so the order is stable.
pub(crate) fn sort_newest_first(items: &mut [MediaItem]) {
    items.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.uri.cmp(&b.uri)));
}

/// Whether the file at `path` is there: an I/O error other than "not found" can't tell.
pub(crate) fn file_exists(path: &std::path::Path) -> Exists {
    match std::fs::metadata(path) {
        Ok(m) if m.is_file() => Exists::Present,
        Ok(_) => Exists::Gone,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Exists::Gone,
        Err(_) => Exists::Unknown,
    }
}

/// Whether a photo is a camera raw: by its kind (MIME type and name), else by its first
/// bytes, as a raw whose name and MIME type say nothing still is one.
///
/// The platform's thumbnail of a raw isn't used: MediaStore's is the raw's embedded preview
/// as stored, without the raw's orientation (which may sit in a maker note the platform
/// doesn't read), so the app makes raw thumbnails itself ([`decode_thumbnail`]). Other
/// system thumbnails are upright on every Android version (`PrismMedia.thumbnail` turns the
/// old API's by the photo's orientation).
pub(crate) fn is_raw(kind: MediaKind, handle: &FileHandle) -> bool {
    use std::io::Read as _;
    if kind == MediaKind::Raw {
        return true;
    }
    let mut head = Vec::new();
    handle
        .reader()
        .and_then(|r| r.take(16).read_to_end(&mut head))
        .is_ok_and(|_| raw_signature(&head))
}

/// Whether `head` (a file's first bytes) starts like a camera raw: a TIFF (which most raws
/// are, and which the app also decodes itself) or a raw format with its own signature (ORF,
/// RW2, CR3, CRW, RAF, X3F, MRW).
pub(crate) fn raw_signature(head: &[u8]) -> bool {
    const STARTS: &[&[u8]] = &[
        b"II*\0",
        b"MM\0*",
        b"IIRO",
        b"IIRS",
        b"MMOR",
        b"IIU\0",
        b"II\x1a\0\0\0HEAPCCDR",
        b"FUJIFILMCCD-RAW",
        b"FOVb",
        b"\0MRM",
    ];
    STARTS.iter().any(|s| head.starts_with(s)) || head.get(4..11) == Some(b"ftypcrx")
}

/// One raw preview decode at a time, with its fit to thumbnail size: a camera's full-size
/// preview takes a few hundred MB as pixels, and the thumbnail pool runs several jobs at once.
static RAW_DECODE: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// A thumbnail of a photo file, upright ([`thumbnail_of`]).
pub(crate) fn decode_thumbnail(handle: &FileHandle, long_edge: u32) -> Result<Thumb, String> {
    let bytes = handle.read_bytes().map_err(|e| e.to_string())?;
    thumbnail_of(bytes, long_edge)
}

/// An upright thumbnail of a photo file's bytes, `long_edge` pixels on its long edge (never
/// scaled up): a raw file's smallest embedded preview that is big enough (decoded at a reduced
/// JPEG scale when it is much larger, [`prism_core::Engine::embedded_preview_at_least`]), else
/// its largest, turned by the raw's orientation; else the decoded image turned by its EXIF
/// orientation. A raw's thumbnail is smaller than `long_edge` when its previews are: the caller
/// may develop it instead. Raws go first: the `image` crate would read a TIFF-based raw (DNG,
/// NEF, ARW, …) as the small RGB image in its first IFD and never turn it.
pub(crate) fn thumbnail_of(bytes: Vec<u8>, long_edge: u32) -> Result<Thumb, String> {
    let src = memory_source(bytes);
    if raw_signature(&src.bytes) {
        let _one = RAW_DECODE.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(Some((size, rgba))) =
            prism_core::Engine::embedded_preview_at_least(&src, long_edge)
        {
            let img =
                image::RgbaImage::from_raw(size.w, size.h, rgba).ok_or("bad embedded preview")?;
            return Ok(fit_thumb(image::DynamicImage::ImageRgba8(img), long_edge));
        }
    }
    let decode = || -> image::ImageResult<image::DynamicImage> {
        let (dec, orientation) = decoder(&src.bytes)?;
        let mut img = image::DynamicImage::from_decoder(dec)?;
        img.apply_orientation(orientation);
        Ok(img)
    };
    let img = decode().map_err(|e| format!("can't decode it: {e}"))?;
    Ok(fit_thumb(img, long_edge))
}

fn memory_source(bytes: Vec<u8>) -> prism_core::io::MemorySource {
    prism_core::io::MemorySource {
        id: prism_core::edit::SourceId(String::new()),
        bytes: std::sync::Arc::new(bytes),
    }
}

/// An image decoder over `bytes` (headers read, pixels not yet) and its EXIF orientation.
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

/// How much of a file [`header_aspect`] reads first: enough for the headers of a JPEG, PNG or
/// WebP, EXIF included.
const HEADER_BYTES: u64 = 512 * 1024;
/// The smallest embedded preview (long edge, px) a raw's aspect is read from: past the tiny
/// thumbnails some cameras pad to 4:3.
const ASPECT_PREVIEW: u32 = 320;

/// A photo's aspect ratio (width / height) as seen upright, from its headers, without decoding
/// its pixels: an image's size and EXIF orientation, or a raw's embedded preview size (the
/// preview is decoded, but a small one). An error when neither can be read (a HEIC, say).
pub(crate) fn header_aspect(handle: &FileHandle) -> Result<f32, String> {
    use image::ImageDecoder as _;
    use image::metadata::Orientation as O;
    use std::io::Read as _;
    let aspect = |bytes: &[u8]| -> image::ImageResult<f32> {
        let (dec, o) = decoder(bytes)?;
        let (w, h) = dec.dimensions();
        let (w, h) = match o {
            O::Rotate90 | O::Rotate270 | O::Rotate90FlipH | O::Rotate270FlipH => (h, w),
            _ => (w, h),
        };
        Ok(w as f32 / h.max(1) as f32)
    };
    let mut head = Vec::new();
    handle
        .reader()
        .and_then(|r| r.take(HEADER_BYTES).read_to_end(&mut head))
        .map_err(|e| e.to_string())?;
    let raw = raw_signature(&head);
    if !raw && let Ok(a) = aspect(&head) {
        return Ok(a);
    }
    let bytes = if (head.len() as u64) < HEADER_BYTES {
        head
    } else {
        handle.read_bytes().map_err(|e| e.to_string())?
    };
    let src = memory_source(bytes);
    if raw {
        let _one = RAW_DECODE.lock().unwrap_or_else(|p| p.into_inner());
        if let Ok(Some((size, _))) =
            prism_core::Engine::embedded_preview_at_least(&src, ASPECT_PREVIEW)
        {
            return Ok(size.w as f32 / size.h.max(1) as f32);
        }
    }
    aspect(&src.bytes).map_err(|e| format!("can't read its size: {e}"))
}

/// HEIF brands (HEIC, its image sequences, AVIF) an `ftyp` box names.
const HEIF_BRANDS: [&[u8; 4]; 12] = [
    b"heic", b"heix", b"hevc", b"hevx", b"heim", b"heis", b"hevm", b"hevs", b"mif1", b"msf1",
    b"avif", b"avis",
];

/// Whether `bytes` are a HEIF file (HEIC, AVIF): an ISO-BMFF `ftyp` box first, naming a HEIF
/// brand as its major or a compatible brand. Only these are decoded by the platform for the
/// editor ([`Media::decode_image`]).
pub(crate) fn is_heif(bytes: &[u8]) -> bool {
    let Some(size) = bytes.get(0..4).map(|b| u32::from_be_bytes(b.try_into().expect("4")))
    else {
        return false;
    };
    if bytes.get(4..8) != Some(b"ftyp") {
        return false;
    }
    let end = (size as usize).clamp(8, bytes.len());
    let major = bytes.get(8..12).into_iter();
    // Then the minor version, then compatible brands to the box's end.
    let compatible = bytes.get(16..end).unwrap_or_default().as_chunks::<4>().0;
    major
        .chain(compatible.iter().map(|b| b.as_slice()))
        .any(|b| HEIF_BRANDS.iter().any(|h| h.as_slice() == b))
}

/// The largest image size (width, height) a HEIF file's `ispe` properties name: the photo's
/// (its grid's), as tiles and thumbnails are smaller. Read from the first MB, where the `meta`
/// box is; `None` when none is found there.
pub(crate) fn heif_size(bytes: &[u8]) -> Option<(u32, u32)> {
    let head = &bytes[..bytes.len().min(1 << 20)];
    let be = |at: usize| Some(u32::from_be_bytes(head.get(at..at + 4)?.try_into().ok()?));
    head.windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"ispe")
        // Box type, then version and flags, width, height.
        .filter_map(|(at, _)| Some((be(at + 8)?, be(at + 12)?)))
        .max_by_key(|&(w, h)| w as u64 * h as u64)
}

/// Thumbnail `t` scaled down to `long_edge` pixels on its long edge (never up, [`fit_thumb`]).
pub(crate) fn shrink_thumb(t: &Thumb, long_edge: u32) -> Thumb {
    match image::RgbaImage::from_raw(t.width, t.height, t.rgba.clone()) {
        Some(img) => fit_thumb(image::DynamicImage::ImageRgba8(img), long_edge),
        None => t.clone(),
    }
}

/// `img` scaled down to `long_edge` pixels on its long edge (never up): averaged down by area
/// to about twice that (fast, the `image` crate's thumbnail filter), then Lanczos for the last
/// step, which a box filter would alias when the sizes are close.
pub(crate) fn fit_thumb(img: image::DynamicImage, long_edge: u32) -> Thumb {
    let long = img.width().max(img.height());
    let img = if long > long_edge {
        let near = long_edge.saturating_mul(2);
        let img = if long > near {
            img.thumbnail(near, near)
        } else {
            img
        };
        img.resize(long_edge, long_edge, image::imageops::FilterType::Lanczos3)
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

/// Desktop: the photos under a folder (the user's Pictures folder), each subfolder an album.
#[cfg(not(target_os = "android"))]
pub(crate) struct FolderMedia {
    pub(crate) root: PathBuf,
}

/// How deep [`FolderMedia`] looks into subfolders.
#[cfg(not(target_os = "android"))]
const MAX_DEPTH: usize = 4;

#[cfg(not(target_os = "android"))]
impl FolderMedia {
    /// The user's Pictures folder (`$HOME/Pictures`).
    pub(crate) fn pictures() -> Option<Self> {
        let home = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"))?;
        Some(Self {
            root: PathBuf::from(home).join("Pictures"),
        })
    }

    fn scan(&self, dir: &Path, depth: usize, out: &mut Vec<MediaItem>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let Ok(ty) = e.file_type() else { continue };
            let path = e.path();
            if ty.is_dir() {
                if depth < MAX_DEPTH && !e.file_name().to_string_lossy().starts_with('.') {
                    self.scan(&path, depth + 1, out);
                }
                continue;
            }
            if !ty.is_file() {
                continue;
            }
            let name = e.file_name().to_string_lossy().into_owned();
            let kind = MediaKind::of("", &name);
            let is_image = kind != MediaKind::Other
                || ["tif", "tiff", "webp", "bmp", "gif"]
                    .iter()
                    .any(|x| name.to_ascii_lowercase().ends_with(&format!(".{x}")));
            if !is_image {
                continue;
            }
            let date = e
                .metadata()
                .and_then(|m| m.modified())
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_secs() as i64);
            let album = dir
                .file_name()
                .map_or_else(|| "Pictures".into(), |n| n.to_string_lossy().into_owned());
            out.push(MediaItem {
                uri: path.to_string_lossy().into_owned(),
                name,
                album_id: dir.to_string_lossy().into_owned(),
                album,
                kind,
                date,
            });
        }
    }
}

#[cfg(not(target_os = "android"))]
impl Media for FolderMedia {
    fn access(&self) -> Access {
        Access::Full
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        let mut out = Vec::new();
        self.scan(&self.root, 0, &mut out);
        sort_newest_first(&mut out);
        Ok(out)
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

    /// The Prism album is `Pictures/Prism`; a picked folder is a path.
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

/// No photos at all (a platform without a media source).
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

/// No photos, exports kept in memory (tests).
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestMedia {
    pub(crate) exports: ExportSink,
}

#[cfg(test)]
impl Media for TestMedia {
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
    export_sink_media!(exports);
}

/// What tests run on: no photos, exports kept in memory ([`TestMedia`]).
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

/// The platform's media source.
pub(crate) fn platform() -> std::sync::Arc<dyn Media> {
    #[cfg(target_os = "android")]
    {
        std::sync::Arc::new(crate::media_android::MediaStore)
    }
    #[cfg(not(target_os = "android"))]
    {
        match FolderMedia::pictures() {
            Some(m) => std::sync::Arc::new(m),
            None => std::sync::Arc::new(NoMedia),
        }
    }
}

/// Synthetic photo files in each EXIF orientation, for tests: a 64×32 picture whose top-left
/// quadrant is red and the rest blue, as a JPEG with an EXIF orientation, a DNG with a JPEG
/// preview, a DNG whose first IFD is an uncompressed RGB preview (the layout of many
/// TIFF-based raws, which the `image` crate reads as a plain TIFF) and an ORF with the
/// picture as a preview in its maker note.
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

    /// A JPEG with EXIF orientation `o`.
    pub(crate) fn jpeg(o: u16) -> Vec<u8> {
        let mut tiff = b"II*\0\x08\0\0\0".to_vec();
        tiff.extend_from_slice(&1u16.to_le_bytes());
        tiff.extend_from_slice(&0x0112u16.to_le_bytes());
        tiff.extend_from_slice(&3u16.to_le_bytes());
        tiff.extend_from_slice(&1u32.to_le_bytes());
        tiff.extend_from_slice(&o.to_le_bytes());
        tiff.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        let mut app1 = b"Exif\0\0".to_vec();
        app1.extend_from_slice(&tiff);
        let jpeg = jpeg_bytes();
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

    /// A little-endian TIFF of `ifds` (the first is IFD0; with `sub`, IFD0 points to the
    /// second as its SubIFD), each with its strip `data`. Tag 273 (StripOffsets) and 330
    /// (SubIFDs) are filled in.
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
        // Layout: header, then per IFD its entries, its extra values and its data.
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

    /// An Olympus ORF in orientation `o` whose decoder extracts no embedded image: the picture
    /// is a JPEG preview in its maker note, as Olympus bodies keep it. No sensor data: it can't
    /// be developed.
    pub(crate) fn orf(o: u16) -> Vec<u8> {
        prism_core::raw::test_files::orf(o, &[&jpeg_bytes()])
    }

    /// Tags of a DNG's raw image (16-bit RGGB CFA, `w × h`).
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

    /// A DNG (raw in IFD0) with orientation `o` and the picture as a JPEG preview SubIFD.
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

    /// A DNG whose IFD0 is the picture as uncompressed RGB (orientation `o`), the raw in its
    /// SubIFD.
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

    /// Where the picture's red quadrant is in `img` (`(right, bottom)`), and whether `img` is
    /// the picture turned by orientation `o` (red at the corner `o` takes top-left to, and
    /// the sides swapped for 6 and 8).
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

    /// HEIF files are told by their `ftyp` brands, major or compatible; their size by the
    /// largest `ispe` property (the grid's, not a tile's).
    #[test]
    fn heif_files_are_told_by_their_brands_and_sized_by_ispe() {
        let ftyp = |major: &[u8; 4], compatible: &[&[u8; 4]]| {
            let size = 16 + 4 * compatible.len() as u32;
            let mut b = [&size.to_be_bytes()[..], b"ftyp", major, &[0; 4]].concat();
            compatible.iter().for_each(|c| b.extend_from_slice(*c));
            b
        };
        assert!(is_heif(&ftyp(b"heic", &[b"mif1"])));
        assert!(is_heif(&ftyp(b"isom", &[b"mif1", b"miaf"])), "a compatible brand");
        assert!(is_heif(&ftyp(b"avif", &[])));
        assert!(!is_heif(&ftyp(b"isom", &[b"mp41"])), "a video");
        assert!(!is_heif(b"II*\0junk"));
        assert!(!is_heif(&test_files::jpeg(1)));
        let ispe = |w: u32, h: u32| {
            [&20u32.to_be_bytes()[..], b"ispe", &[0; 4], &w.to_be_bytes(), &h.to_be_bytes()]
                .concat()
        };
        let file = [ftyp(b"heic", &[]), ispe(512, 512), ispe(4032, 3024), ispe(320, 240)].concat();
        assert_eq!(heif_size(&file), Some((4032, 3024)));
        assert_eq!(heif_size(&ftyp(b"heic", &[])), None);
    }

    #[test]
    fn thumbnails_are_upright_for_jpegs_and_raws_in_every_orientation() {
        type Make = fn(u16) -> Vec<u8>;
        let files: [(&str, Make); 4] = [
            ("jpeg", test_files::jpeg),
            ("dng", test_files::dng),
            ("dng with an rgb ifd0", test_files::dng_rgb_first),
            // rawler extracts no embedded image from an ORF: its maker note preview is found.
            ("orf", test_files::orf),
        ];
        for (what, make) in files {
            for o in [1, 3, 6, 8] {
                let t = thumbnail_of(make(o), 1024).unwrap_or_else(|e| panic!("{what} {o}: {e}"));
                let img = image::RgbaImage::from_raw(t.width, t.height, t.rgba).unwrap();
                if let Err(e) = test_files::upright_for(&img, o) {
                    panic!("{what} in orientation {o}: {e}");
                }
                // The thumbnail keeps it, at its own aspect ratio; so does the aspect read
                // from the headers.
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
            assert!(raw_signature(head), "{head:?}");
        }
        assert!(!raw_signature(&test_files::jpeg(1)));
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
