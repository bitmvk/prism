//! The photo library: the photos imported into the app, newest first, each a reference to its
//! original (a media URI, never a copy) with a cached thumbnail of its current edit. Kept in
//! the app's private storage:
//!
//! - `library/library.json`: `{"version": 1, "next_id": …, "photos": [Photo, …]}`
//! - `library/thumbs/<id>.jpg`: each photo's thumbnail
//! - `library/edits/`: the photos' edit records ([`CatalogStore`], one file per source)
//! - `library/originals/`: copies of photos picked as files (the system file picker's access
//!   ends with the session, so those are copied; a photo's URI is then `copy:<file name>`)
//!
//! Without a folder (tests, no app storage) everything stays in memory.

use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{CatalogStore, EditStore, IoError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Version of `library.json`; bump it when a field changes meaning.
pub(crate) const LIBRARY_VERSION: u32 = 1;
const LIBRARY_DIR: &str = "library";
const LIBRARY_FILE: &str = "library.json";
const THUMBS_DIR: &str = "thumbs";
const EDITS_DIR: &str = "edits";
/// Copies of photos imported from files the app can't open again later.
const ORIGINALS_DIR: &str = "originals";
/// URI prefix of a photo copied into [`ORIGINALS_DIR`].
const COPY_SCHEME: &str = "copy:";
/// Long edge of a library thumbnail, in pixels.
pub(crate) const THUMB_LONG_EDGE: u32 = 384;

/// One imported photo.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Photo {
    /// Library-local id (names its thumbnail file).
    pub(crate) id: u64,
    /// The original, as the media source opens it again ([`crate::media::Media::open`]).
    pub(crate) uri: String,
    /// Display file name.
    pub(crate) name: String,
    /// Import time, seconds since 1970.
    pub(crate) added: i64,
    /// The edit record's source id, once the photo was opened (records are keyed by the
    /// photo's content, known only after reading it).
    #[serde(default)]
    pub(crate) source: Option<String>,
    /// Its record has edits.
    #[serde(default)]
    pub(crate) edited: bool,
}

#[derive(Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    next_id: u64,
    photos: Vec<Photo>,
}

/// Edit records in memory (a library without a folder).
#[derive(Default)]
pub(crate) struct MemoryStore(Mutex<HashMap<String, EditRecord>>);

impl EditStore for MemoryStore {
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        Ok(self
            .0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&id.0)
            .cloned())
    }
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .insert(id.0.clone(), rec.clone());
        Ok(())
    }
}

pub(crate) struct Library {
    /// `<app data>/library`; `None` keeps everything in memory.
    dir: Option<PathBuf>,
    next_id: u64,
    /// Newest import first.
    photos: Vec<Photo>,
    store: Arc<dyn EditStore>,
    /// Records deleted from a folderless library's [`MemoryStore`] (`dir` is `None`).
    memory: Option<Arc<MemoryStore>>,
}

impl Library {
    /// The library kept under `app_dir` (`None`: in memory). An unreadable or newer-version
    /// `library.json` starts an empty library and is left on disk untouched, so a newer
    /// app's library is never overwritten by an older one.
    pub(crate) fn load(app_dir: Option<&Path>) -> Self {
        let Some(app_dir) = app_dir else {
            let memory = Arc::new(MemoryStore::default());
            return Self {
                dir: None,
                next_id: 1,
                photos: Vec::new(),
                store: memory.clone(),
                memory: Some(memory),
            };
        };
        let dir = app_dir.join(LIBRARY_DIR);
        let file: Option<LibraryFile> = std::fs::read(dir.join(LIBRARY_FILE))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let (next_id, photos, writable) = match file {
            Some(f) if f.version <= LIBRARY_VERSION => (f.next_id, f.photos, true),
            Some(f) => {
                eprintln!(
                    "prism: library.json is version {}, newer than this app's {LIBRARY_VERSION}; not touching it",
                    f.version
                );
                (1, Vec::new(), false)
            }
            None => (1, Vec::new(), true),
        };
        let next_id = next_id.max(photos.iter().map(|p| p.id + 1).max().unwrap_or(1));
        Self {
            dir: writable.then(|| dir.clone()),
            next_id,
            photos,
            store: Arc::new(CatalogStore {
                dir: dir.join(EDITS_DIR),
            }),
            memory: None,
        }
    }

    pub(crate) fn photos(&self) -> &[Photo] {
        &self.photos
    }

    pub(crate) fn get(&self, id: u64) -> Option<&Photo> {
        self.photos.iter().find(|p| p.id == id)
    }

    pub(crate) fn contains_uri(&self, uri: &str) -> bool {
        self.photos.iter().any(|p| p.uri == uri)
    }

    /// Where the photos' edit records live.
    pub(crate) fn store(&self) -> Arc<dyn EditStore> {
        self.store.clone()
    }

    /// Where copied originals live, when the library is on disk.
    pub(crate) fn originals_dir(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(ORIGINALS_DIR))
    }

    /// The file name of a copied original's URI (`copy:<name>`); `None` for a media URI.
    pub(crate) fn copy_name(uri: &str) -> Option<&str> {
        uri.strip_prefix(COPY_SCHEME)
            .filter(|n| !n.is_empty() && !n.contains(['/', '\\']) && *n != ".." && *n != ".")
    }

    /// The thumbnail file of photo `id`, when the library is on disk.
    pub(crate) fn thumb_path(&self, id: u64) -> Option<PathBuf> {
        self.dir
            .as_ref()
            .map(|d| d.join(THUMBS_DIR).join(format!("{id}.jpg")))
    }

    /// Adds the photos `(uri, name)` not in the library yet, as the newest, without edits.
    /// Returns the ids of the added ones, in the order given.
    pub(crate) fn import(
        &mut self,
        photos: &[(String, String)],
        now: i64,
    ) -> Result<Vec<u64>, String> {
        let mut ids = Vec::new();
        for (uri, name) in photos {
            if self.contains_uri(uri) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            ids.push(id);
            // Newest first, and a batch keeps its own order among itself.
            self.photos.insert(
                ids.len() - 1,
                Photo {
                    id,
                    uri: uri.clone(),
                    name: name.clone(),
                    added: now,
                    source: None,
                    edited: false,
                },
            );
        }
        self.save()?;
        Ok(ids)
    }

    /// Forgets photo `id`: its entry, thumbnail and edit record. The original is untouched.
    pub(crate) fn remove(&mut self, id: u64) -> Result<(), String> {
        let Some(at) = self.photos.iter().position(|p| p.id == id) else {
            return Ok(());
        };
        let photo = self.photos.remove(at);
        // Another entry may share the record (the same photo under two URIs).
        let shared = photo
            .source
            .as_ref()
            .is_some_and(|s| self.photos.iter().any(|p| p.source.as_ref() == Some(s)));
        if let Some(source) = photo.source.filter(|_| !shared) {
            let id = SourceId(source);
            match (&self.dir, &self.memory) {
                (Some(dir), _) => {
                    let store = CatalogStore {
                        dir: dir.join(EDITS_DIR),
                    };
                    let _ = std::fs::remove_file(store.path_for(&id));
                }
                (None, Some(mem)) => {
                    mem.0
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .remove(&id.0);
                }
                _ => {}
            }
        }
        if let Some(thumb) = self.thumb_path(id) {
            let _ = std::fs::remove_file(thumb);
        }
        // A copy is the app's own; the user's original stays where it was.
        if let (Some(name), Some(dir)) = (Self::copy_name(&photo.uri), self.originals_dir()) {
            let _ = std::fs::remove_file(dir.join(name));
        }
        self.save()
    }

    /// Records that photo `id` was opened as `source` and whether its record has edits.
    pub(crate) fn note_opened(
        &mut self,
        id: u64,
        source: &SourceId,
        edited: bool,
    ) -> Result<(), String> {
        let Some(p) = self.photos.iter_mut().find(|p| p.id == id) else {
            return Ok(());
        };
        if p.source.as_deref() == Some(source.0.as_str()) && p.edited == edited {
            return Ok(());
        }
        p.source = Some(source.0.clone());
        p.edited = edited;
        self.save()
    }

    /// Writes `library.json` (through a temporary file, so a failed write never leaves half
    /// a library).
    fn save(&self) -> Result<(), String> {
        let Some(dir) = &self.dir else {
            return Ok(());
        };
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            next_id: self.next_id,
            photos: self.photos.clone(),
        };
        let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(dir).map_err(|e| format!("can't save the library: {e}"))?;
        let tmp = dir.join(format!(".{LIBRARY_FILE}.tmp"));
        std::fs::write(&tmp, bytes)
            .and_then(|()| std::fs::rename(&tmp, dir.join(LIBRARY_FILE)))
            .map_err(|e| {
                let _ = std::fs::remove_file(&tmp);
                format!("can't save the library: {e}")
            })
    }
}

/// Copies picked files into `dir` (the library's originals folder). Returns each copy's
/// `(uri, name)` for [`Library::import`]. Stops at the first file that can't be copied,
/// removing the copies already made.
pub(crate) fn copy_originals(
    dir: &Path,
    files: &[rune::FileHandle],
) -> Result<Vec<(String, String)>, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("can't copy: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let mut out: Vec<(String, String)> = Vec::new();
    for (i, f) in files.iter().enumerate() {
        let name = f.name().to_string();
        let clean: String = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_control() || c == ':' { '_' } else { c })
            .collect();
        let file = format!("{stamp:x}-{i}-{}", clean.trim_start_matches('.'));
        let r = f
            .read_bytes()
            .map_err(|e| format!("can't read {name}: {e}"))
            .and_then(|bytes| {
                if bytes.is_empty() {
                    return Err(format!("{name} is empty"));
                }
                std::fs::write(dir.join(&file), bytes)
                    .map_err(|e| format!("can't copy {name}: {e}"))
            });
        if let Err(e) = r {
            for (uri, _) in &out {
                if let Some(n) = Library::copy_name(uri) {
                    let _ = std::fs::remove_file(dir.join(n));
                }
            }
            let _ = std::fs::remove_file(dir.join(&file));
            return Err(e);
        }
        out.push((format!("{COPY_SCHEME}{file}"), name));
    }
    Ok(out)
}

/// Writes a thumbnail as JPEG to `path` (through a temporary file).
pub(crate) fn write_thumb(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    let rgb = image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or("bad thumbnail size")?,
    )
    .to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, jpeg)
        .and_then(|()| std::fs::rename(&tmp, path))
        .map_err(|e| {
            let _ = std::fs::remove_file(&tmp);
            e.to_string()
        })
}

/// Reads a thumbnail written by [`write_thumb`].
pub(crate) fn read_thumb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(&std::fs::read(path).ok()?)
        .ok()?
        .to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "prism-library-{tag}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn pair(uri: &str) -> (String, String) {
        (uri.to_string(), format!("{uri}.jpg"))
    }

    #[test]
    fn imports_persist_newest_first_and_skip_duplicates() {
        let dir = temp_dir("persist");
        let mut lib = Library::load(Some(&dir));
        assert_eq!(lib.import(&[pair("a"), pair("b")], 10).unwrap(), [1, 2]);
        assert_eq!(lib.import(&[pair("c"), pair("a")], 20).unwrap(), [3]);
        let uris = |l: &Library| l.photos().iter().map(|p| p.uri.clone()).collect::<Vec<_>>();
        assert_eq!(uris(&lib), ["c", "a", "b"]);
        lib.note_opened(1, &SourceId("photo-1".into()), true)
            .unwrap();

        let again = Library::load(Some(&dir));
        assert_eq!(uris(&again), ["c", "a", "b"]);
        assert_eq!(again.get(1).unwrap().source.as_deref(), Some("photo-1"));
        assert!(again.get(1).unwrap().edited);
        let mut again = again;
        assert_eq!(
            again.import(&[pair("d")], 30).unwrap(),
            [4],
            "ids are never reused"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_forgets_the_entry_thumbnail_and_record() {
        let dir = temp_dir("remove");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a")], 0).unwrap();
        let source = SourceId("photo-a".into());
        let rec = EditRecord::new(prism_core::edit::SourceRef {
            id: source.clone(),
            content_hash: 0,
        });
        lib.store().save(&source, &rec).unwrap();
        lib.note_opened(1, &source, false).unwrap();
        let thumb = lib.thumb_path(1).unwrap();
        write_thumb(&thumb, 2, 2, &[255; 16]).unwrap();
        assert!(read_thumb(&thumb).is_some());

        lib.remove(1).unwrap();
        assert!(lib.photos().is_empty());
        assert!(!thumb.exists());
        assert!(lib.store().load(&source).unwrap().is_none());
        assert!(Library::load(Some(&dir)).photos().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_library_file_is_left_alone() {
        let dir = temp_dir("newer");
        let lib_dir = dir.join(LIBRARY_DIR);
        std::fs::create_dir_all(&lib_dir).unwrap();
        let newer = r#"{"version": 99, "next_id": 5, "photos": []}"#;
        std::fs::write(lib_dir.join(LIBRARY_FILE), newer).unwrap();
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a")], 0).unwrap();
        assert_eq!(
            std::fs::read_to_string(lib_dir.join(LIBRARY_FILE)).unwrap(),
            newer
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
