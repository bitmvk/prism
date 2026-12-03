//! The phone's photos, as the import picker sees them ([`Media`]): Android's MediaStore on a
//! phone (`media_android.rs`), the Pictures folder on desktop ([`FolderMedia`]) and a fake in
//! tests. A photo is named by a URI the same media source can open again later, so the
//! library keeps that reference instead of a copy.

use rune::FileHandle;
#[cfg(not(target_os = "android"))]
use std::path::{Path, PathBuf};

/// Whether the app may read the phone's photos.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Access {
    Granted,
    #[cfg_attr(not(any(test, target_os = "android")), allow(dead_code))]
    /// Not granted yet: asking may show the system dialog (or, once the user chose "Don't
    /// allow" for good, nothing; then only the app's system settings can grant it).
    NotGranted,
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
    let mut out: Vec<Album> = Vec::new();
    for it in items {
        match out.iter_mut().find(|a| a.id == it.album_id) {
            Some(a) => a.count += 1,
            None => out.push(Album {
                id: it.album_id.clone(),
                name: it.album.clone(),
                count: 1,
                cover: it.uri.clone(),
            }),
        }
    }
    out.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then(a.id.cmp(&b.id))
    });
    out
}

/// A thumbnail: `width × height` RGBA.
pub(crate) struct Thumb {
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) rgba: Vec<u8>,
}

/// Where the import picker finds photos. Every call may block (disk, MediaStore): call them
/// from worker threads, except [`Media::access`] and [`Media::request_access`].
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
    /// Every photo, newest first.
    fn items(&self) -> Result<Vec<MediaItem>, String>;
    /// The photo `uri` for reading.
    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String>;
    /// A thumbnail of `uri` about `long_edge` pixels on its long edge.
    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Thumb, String> {
        decode_thumbnail(&self.open(uri, "")?, long_edge)
    }
    /// The photo `uri` still exists and can be read.
    fn exists(&self, uri: &str) -> bool {
        self.open(uri, "").is_ok_and(|h| h.reader().is_ok())
    }
}

/// A thumbnail of a photo file: a raw file's embedded preview, else the decoded image.
pub(crate) fn decode_thumbnail(handle: &FileHandle, long_edge: u32) -> Result<Thumb, String> {
    let bytes = handle.read_bytes().map_err(|e| e.to_string())?;
    let img = match image::load_from_memory(&bytes) {
        Ok(img) => img,
        Err(e) => {
            let src = prism_core::io::MemorySource {
                id: prism_core::edit::SourceId(String::new()),
                bytes: std::sync::Arc::new(bytes),
            };
            match prism_core::Engine::embedded_preview(&src) {
                Ok(Some((size, rgba))) => image::RgbaImage::from_raw(size.w, size.h, rgba)
                    .map(image::DynamicImage::ImageRgba8)
                    .ok_or("bad embedded preview")?,
                _ => return Err(format!("can't decode it: {e}")),
            }
        }
    };
    Ok(fit_thumb(img, long_edge))
}

/// `img` scaled down to `long_edge` pixels on its long edge (never up).
pub(crate) fn fit_thumb(img: image::DynamicImage, long_edge: u32) -> Thumb {
    let img = if img.width().max(img.height()) > long_edge {
        img.thumbnail(long_edge, long_edge)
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
        Access::Granted
    }

    fn items(&self) -> Result<Vec<MediaItem>, String> {
        let mut out = Vec::new();
        self.scan(&self.root, 0, &mut out);
        out.sort_by(|a, b| b.date.cmp(&a.date).then(a.uri.cmp(&b.uri)));
        Ok(out)
    }

    fn open(&self, uri: &str, _name: &str) -> Result<FileHandle, String> {
        let path = Path::new(uri);
        if !path.is_file() {
            return Err("the photo is no longer there".into());
        }
        Ok(FileHandle::from_path(path))
    }

    fn exists(&self, uri: &str) -> bool {
        Path::new(uri).is_file()
    }
}

/// No photos at all (a platform without a media source).
pub(crate) struct NoMedia;

impl Media for NoMedia {
    fn access(&self) -> Access {
        Access::Granted
    }
    fn items(&self) -> Result<Vec<MediaItem>, String> {
        Ok(Vec::new())
    }
    fn open(&self, _: &str, _: &str) -> Result<FileHandle, String> {
        Err("the photo is no longer there".into())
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

#[cfg(test)]
mod tests {
    use super::*;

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
