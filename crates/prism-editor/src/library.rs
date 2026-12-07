//! The photo library: the photos imported into the app, newest first, each a reference to its
//! original (a media URI, never a copy) with a cached thumbnail of its current edit. Kept in
//! the app's private storage:
//!
//! - `library/library.json`: `{"version": 1, "next_id": …, "photos": [Photo, …]}`
//! - `library/thumbs/<id>-<bucket>.jpg`: each photo's thumbnails, one per size bucket
//!   ([`THUMB_BUCKETS`], [`ThumbWriter`]); larger buckets are trimmed past
//!   [`THUMB_DISK_BYTES`]. Older builds kept a single `<id>.jpg`, read until a bucket is written
//! - `library/edits/`: the photos' edit records, named as [`CatalogStore`] names them after
//!   the content key the photo had when first opened ([`Photo::source`]). A photo's edits follow
//!   its entry: if another app later changes the file, the photo still opens with that record
//!   ([`Library::store_for`])
//! - `library/originals/`: copies of photos picked as files (the system file picker's access
//!   ends with the session, so those are copied; a photo's URI is then `copy:<file name>`)
//! - `library/picks/`: thumbnails the picker had to decode itself (photos without an upright
//!   system thumbnail, such as raw files), kept so they are decoded once; `library/picks-bucketed`
//!   marks that those from before buckets (no longer found) were deleted
//! - `library/thumbs-upright`: an empty file marking that the thumbnails are upright. Builds
//!   before it could keep raw and JPEG thumbnails unturned (without their EXIF or raw
//!   orientation); [`Library::load`] of a library without it drops, on the writer thread and
//!   before any thumbnail is read ([`Library::thumbs_ready`]), every thumbnail it can make again
//!   from the original (photos without edits) and the picker's. The mark is written last, so
//!   an interrupted cleanup runs again at the next launch
//! - `library/thumbs-sharp`: the same for thumbnails smaller than their bucket. Builds before
//!   it kept the system's thumbnail of a photo at any bucket, though the system's is never
//!   larger than its own fixed size (MediaStore: about half the screen) whatever size is asked
//!   for, so a large tile showed it blurred. Without the mark, [`Library::load`] drops, once,
//!   the thumbnails of photos without edits that are too small for their bucket
//!   ([`sharp_at`])
//!
//! Every file is written on one background writer thread ([`Jobs`]), in the order asked, each
//! through a temporary file that is synced before it replaces the old one. A write for a photo
//! that was removed meanwhile is dropped (as is a thumbnail write older than the photo's last
//! edit or reset, [`Library::renew_thumbs`]), and [`Library::load`] sweeps thumbnails and copies
//! no photo refers to.
//!
//! A missing `library.json` starts an empty library. One that can't be read is set aside as
//! `library.json.corrupt-<time>` and an empty library starts (with a warning). One written by
//! a newer app is left alone: the library then starts empty and keeps nothing on disk, not even
//! edits, so the newer app's files are never touched. Without a folder (tests, no app storage)
//! everything stays in memory.

use crate::jobs::Jobs;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{CatalogStore, EditStore, IoError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Version of `library.json`; bump it when a field changes meaning.
pub(crate) const LIBRARY_VERSION: u32 = 1;
const LIBRARY_DIR: &str = "library";
const LIBRARY_FILE: &str = "library.json";
const THUMBS_DIR: &str = "thumbs";
const EDITS_DIR: &str = "edits";
/// Copies of photos imported from files the app can't open again later.
const ORIGINALS_DIR: &str = "originals";
/// Picker thumbnails decoded by the app ([`Library::pick_thumb_path`]).
const PICKS_DIR: &str = "picks";
/// Marks thumbnails as upright (see the module docs).
const UPRIGHT_MARK: &str = "thumbs-upright";
/// Marks thumbnails as large enough for their bucket (see the module docs).
const SHARP_MARK: &str = "thumbs-sharp";
/// Marks the picker's cache as keyed by thumbnail bucket: older files, keyed without it, are
/// deleted once.
const PICKS_MARK: &str = "picks-bucketed";
/// Disk the library's thumbnails may take: past it, larger buckets go, least recently used
/// first ([`trim_thumbs`]); the smallest is always kept.
const THUMB_DISK_BYTES: u64 = 500 << 20;
/// Thumbnails written between checks of [`THUMB_DISK_BYTES`].
const TRIM_EVERY: usize = 64;
/// Past this many cached picker thumbnails, [`Library::load`] empties the cache.
const MAX_PICKS: usize = 4000;
/// URI prefix of a photo copied into [`ORIGINALS_DIR`].
const COPY_SCHEME: &str = "copy:";
/// Thumbnail sizes kept (long edge, px), on disk and in memory: a tile asks for the smallest at
/// least its size on screen ([`thumb_bucket`]), so it is sharp on any screen and no more is
/// decoded than it shows.
pub(crate) const THUMB_BUCKETS: [u32; 3] = [512, 1024, 2048];
/// How much smaller than its tile on screen a thumbnail may be and still count as sharp: a
/// 1080 px tile takes the 1024 bucket, and a 1616 px raw preview serves a 1900 px tile.
pub(crate) const THUMB_SLACK: f32 = 0.85;
/// Long edge of a thumbnail rendered before a tile asks for one (a paste's), in pixels.
pub(crate) const THUMB_LONG_EDGE: u32 = 1024;

/// The thumbnail bucket for an image shown `px` physical pixels on its long edge: the smallest
/// at least [`THUMB_SLACK`] of that, else the largest.
pub(crate) fn thumb_bucket(px: f32) -> u32 {
    THUMB_BUCKETS
        .into_iter()
        .find(|&b| b as f32 >= px * THUMB_SLACK)
        .unwrap_or(THUMB_BUCKETS[THUMB_BUCKETS.len() - 1])
}

/// Whether an image `long` pixels on its long edge looks sharp shown `px` pixels long: it is
/// at least [`THUMB_SLACK`] of that.
fn sharp_at(long: u32, px: u32) -> bool {
    long as f32 >= px as f32 * THUMB_SLACK
}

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
    /// The key of its edit record, once the photo was opened: the content key its file had
    /// then (known only after reading it). It stays when the file changes.
    #[serde(default)]
    pub(crate) source: Option<String>,
    /// Its record has edits.
    #[serde(default)]
    pub(crate) edited: bool,
    /// The content key its file had when last opened, when it differs from `source` (another
    /// app changed the file since its record was made; the record still follows the entry).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) opened_as: Option<String>,
    /// The content key ([`crate::content_key`]) of its file as last read: for a file a
    /// re-editable export links (a raw), computed in the background after import; for any
    /// file, updated by each open. A re-editable export of a raw finds its original by it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<String>,
    /// Its aspect ratio (width / height) as seen upright, once known: read from the file's
    /// headers in the background after import, refined by its thumbnail. Lays out the Library.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) aspect: Option<f32>,
}

#[derive(Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    next_id: u64,
    photos: Vec<Photo>,
}

/// What a finished background write did.
#[derive(Debug, PartialEq)]
pub(crate) enum Written {
    /// `library.json`.
    Library,
    /// Photo `photo`'s edit record as of `rev` (the caller's revision count): on disk, or
    /// dropped because the photo was removed meanwhile.
    Record { photo: u64, rev: u64 },
    /// A removed photo's files, or a sweep.
    Cleanup,
    /// The thumbnails are upright ([`Library::thumbs_ready`]).
    Upright,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The library's edit records: what [`crate::State::open_with`] loads a photo's edits
/// from. A record queued for writing is kept in memory until it is on disk, so reopening a
/// photo right after leaving it sees its latest edits.
pub(crate) struct LibraryStore {
    /// `library/edits`; `None` keeps records in memory only.
    disk: Option<CatalogStore>,
    /// Records not on disk yet (every record, without a folder), by source id, each with the
    /// number of the save that queued it.
    pending: Mutex<HashMap<String, (u64, EditRecord)>>,
    seq: AtomicU64,
}

impl LibraryStore {
    fn new(disk: Option<CatalogStore>) -> Self {
        Self {
            disk,
            pending: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
        }
    }

    /// Keeps `rec` in memory until the save numbered by the returned value lands.
    fn hold(&self, key: &SourceId, rec: &EditRecord) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        lock(&self.pending).insert(key.0.clone(), (seq, rec.clone()));
        seq
    }

    /// Lets go of the record of `source` once it is on disk, unless a newer save holds it.
    fn release(&self, source: &str, seq: u64) {
        if self.disk.is_none() {
            return;
        }
        let mut pending = lock(&self.pending);
        if pending.get(source).is_some_and(|(s, _)| *s == seq) {
            pending.remove(source);
        }
    }

    fn forget(&self, source: &str) {
        lock(&self.pending).remove(source);
    }

    /// Writes `rec` to disk now as the record of `key` (through a synced temporary file).
    fn write(&self, key: &SourceId, rec: &EditRecord) -> Result<(), String> {
        let Some(disk) = &self.disk else {
            return Ok(());
        };
        let bytes = serde_json::to_vec_pretty(rec).map_err(|e| e.to_string())?;
        write_atomic(&disk.path_for(key), &bytes).map_err(|e| e.to_string())
    }
}

impl EditStore for LibraryStore {
    fn load(&self, id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        if let Some((_, rec)) = lock(&self.pending).get(&id.0) {
            return Ok(Some(rec.clone()));
        }
        match &self.disk {
            Some(disk) => disk.load(id),
            None => Ok(None),
        }
    }

    /// Saves right away on the calling thread (the app saves through
    /// [`Library::save_record`] instead).
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        let seq = self.hold(id, rec);
        self.write(id, rec).map_err(std::io::Error::other)?;
        self.release(&id.0, seq);
        Ok(())
    }
}

/// One library photo's edit record, whatever its file's bytes are now: every load asks
/// [`LibraryStore`] for the record kept under the photo's entry ([`Photo::source`]), so the
/// edits follow the entry even after another app changed the file (which changes the content
/// key the engine asks for). Saves go through [`Library::save_record`].
struct EntryStore {
    store: Arc<LibraryStore>,
    key: SourceId,
}

impl EditStore for EntryStore {
    fn load(&self, _id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        self.store.load(&self.key)
    }

    fn save(&self, _id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        self.store.save(&self.key, rec)
    }
}

/// Reads and writes one library photo's thumbnails, one file per bucket ([`THUMB_BUCKETS`]),
/// as of one thumbnail generation: once the photo is removed, or its thumbnails are renewed
/// ([`Library::renew_thumbs`], an edit or a reset), its writes are dropped. Cheap to clone
/// into a worker.
#[derive(Clone)]
pub(crate) struct ThumbWriter {
    id: u64,
    generation: u64,
    /// The thumbnails folder, when the library is on disk.
    dir: Option<PathBuf>,
    live: Arc<Mutex<HashMap<u64, u64>>>,
    /// Thumbnails written, for [`TRIM_EVERY`].
    written: Arc<AtomicUsize>,
}

impl ThumbWriter {
    /// The file of the thumbnail at `bucket`.
    fn path(&self, bucket: u32) -> Option<PathBuf> {
        Some(thumb_file(self.dir.as_ref()?, self.id, Some(bucket)))
    }

    /// Whether this writer's generation is the photo's (it is still there, and its thumbnails
    /// weren't renewed since). Call with `live` held.
    fn current(&self, live: &HashMap<u64, u64>) -> bool {
        live.get(&self.id) == Some(&self.generation)
    }

    /// Writes `t` as the thumbnail at `bucket` (nothing without a folder, or once out of date).
    pub(crate) fn write(&self, t: &crate::media::Thumb, bucket: u32) -> Result<(), String> {
        self.store(t, bucket, false)
    }

    /// Makes `t` the photo's only thumbnail, at `bucket` (the photo changed: those of other
    /// buckets are deleted, and made again from this one when asked for).
    pub(crate) fn replace(&self, t: &crate::media::Thumb, bucket: u32) -> Result<(), String> {
        self.store(t, bucket, true)
    }

    /// [`Self::write`], deleting the other buckets first when `only`. The generation check,
    /// the deletion and the write happen under one hold of `live`: a write of an older
    /// generation (a job started before a reset) can't land after the reset's.
    fn store(&self, t: &crate::media::Thumb, bucket: u32, only: bool) -> Result<(), String> {
        let (Some(dir), Some(path)) = (&self.dir, self.path(bucket)) else {
            return Ok(());
        };
        let jpeg = encode_thumb(t.width, t.height, &t.rgba)?;
        {
            // Held while writing: a removal waits, then deletes what was written.
            let live = lock(&self.live);
            if !self.current(&live) {
                return Ok(());
            }
            if only {
                for p in thumb_files(dir, self.id) {
                    remove_file(&p);
                }
            } else {
                // An older version's single file is out of date once a bucket is written.
                remove_file(&thumb_file(dir, self.id, None));
            }
            write_atomic(&path, &jpeg).map_err(|e| e.to_string())?;
        }
        if self.written.fetch_add(1, Ordering::Relaxed) % TRIM_EVERY == TRIM_EVERY - 1 {
            trim_thumbs(dir, THUMB_DISK_BYTES);
        }
        Ok(())
    }

    /// Deletes every thumbnail, so they are made again from the original when next shown
    /// (nothing once out of date).
    pub(crate) fn remove(&self) {
        if let Some(dir) = &self.dir {
            let live = lock(&self.live);
            if self.current(&live) {
                for path in thumb_files(dir, self.id) {
                    remove_file(&path);
                }
            }
        }
    }

    /// The thumbnail at `bucket`, else one made from a larger bucket's (and kept). Blocks.
    pub(crate) fn read_at_least(&self, bucket: u32) -> Option<crate::media::Thumb> {
        let thumb = |(width, height, rgba)| crate::media::Thumb {
            width,
            height,
            rgba,
        };
        if let Some(t) = self.path(bucket).as_deref().and_then(read_used) {
            return Some(thumb(t));
        }
        let larger = THUMB_BUCKETS.into_iter().filter(|&b| b > bucket);
        let (w, h, rgba) = larger
            .filter_map(|b| self.path(b))
            .find_map(|p| read_used(&p))?;
        let img = image::RgbaImage::from_raw(w, h, rgba)?;
        let t = crate::media::fit_thumb(image::DynamicImage::ImageRgba8(img), bucket);
        if let Err(e) = self.write(&t, bucket) {
            eprintln!("prism: can't keep a thumbnail: {e}");
        }
        Some(t)
    }

    /// The largest thumbnail smaller than `bucket` (an older version's single size included),
    /// for an edited photo nothing sharper can be made of yet. Blocks.
    pub(crate) fn read_below(&self, bucket: u32) -> Option<crate::media::Thumb> {
        let dir = self.dir.as_ref()?;
        let smaller = THUMB_BUCKETS.into_iter().rev().filter(|&b| b < bucket);
        let (width, height, rgba) = smaller
            .map(Some)
            .chain([None])
            .find_map(|b| read_thumb(&thumb_file(dir, self.id, b)))?;
        Some(crate::media::Thumb {
            width,
            height,
            rgba,
        })
    }
}

/// Photo `id`'s thumbnail file in `dir` at `bucket`; `None`: the single size older versions
/// kept (384 px).
fn thumb_file(dir: &Path, id: u64, bucket: Option<u32>) -> PathBuf {
    match bucket {
        Some(b) => dir.join(format!("{id}-{b}.jpg")),
        None => dir.join(format!("{id}.jpg")),
    }
}

/// [`read_thumb`], marking the file as just used (its modification time), for
/// [`trim_thumbs`].
fn read_used(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let t = read_thumb(path)?;
    if let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
    Some(t)
}

/// Deletes thumbnails above the smallest bucket, least recently used first, until every file
/// in `dir` takes no more than `cap` bytes. The smallest bucket stays: it shows a photo
/// anywhere, and the larger ones are made from the original or the edit again.
fn trim_thumbs(dir: &Path, cap: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut total = 0;
    let mut large = Vec::new();
    for e in entries.flatten() {
        let Ok(meta) = e.metadata() else { continue };
        total += meta.len();
        let name = e.file_name().to_string_lossy().into_owned();
        let bucket = name
            .strip_suffix(".jpg")
            .and_then(|n| n.split_once('-'))
            .and_then(|(_, b)| b.parse::<u32>().ok());
        if bucket.is_some_and(|b| b > THUMB_BUCKETS[0]) {
            let used = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            large.push((used, meta.len(), e.path()));
        }
    }
    large.sort();
    for (_, len, path) in large {
        if total <= cap {
            break;
        }
        remove_file(&path);
        total -= len;
    }
}

/// Every thumbnail file photo `id` may have in `dir`.
fn thumb_files(dir: &Path, id: u64) -> Vec<PathBuf> {
    THUMB_BUCKETS
        .into_iter()
        .map(Some)
        .chain([None])
        .map(|b| thumb_file(dir, id, b))
        .collect()
}

/// The photo id a thumbnail file is named after ([`thumb_file`]).
fn thumb_file_id(name: &str) -> Option<u64> {
    let stem = name.strip_suffix(".jpg")?;
    let id = match stem.split_once('-') {
        Some((id, b)) if THUMB_BUCKETS.iter().any(|x| x.to_string() == b) => id,
        Some(_) => return None,
        None => stem,
    };
    id.parse().ok()
}

pub(crate) struct Library {
    /// `<app data>/library` when the library is kept on disk.
    dir: Option<PathBuf>,
    next_id: u64,
    /// Newest import first.
    photos: Vec<Photo>,
    /// Indexes into `photos`, rebuilt when it changes.
    by_id: HashMap<u64, usize>,
    by_uri: HashMap<String, u64>,
    store: Arc<LibraryStore>,
    /// The ids in `photos`, shared with the writers: a write for a photo no longer here is
    /// dropped, and file writes hold this lock so a removal can't interleave with one.
    /// The ids in `photos`, each with its thumbnail generation ([`Library::renew_thumbs`]).
    live: Arc<Mutex<HashMap<u64, u64>>>,
    /// Thumbnails written ([`ThumbWriter`]).
    thumbs_written: Arc<AtomicUsize>,
    writer: Jobs<Written>,
    /// The thumbnails on disk are upright ([`Library::thumbs_ready`]).
    upright: Arc<AtomicBool>,
    /// A problem met while loading, for the user.
    warning: Option<String>,
}

impl Library {
    /// The library kept under `app_dir` (`None`: in memory). See the module docs for what a
    /// missing, unreadable or newer `library.json` does.
    pub(crate) fn load(app_dir: Option<&Path>) -> Self {
        let Some(app_dir) = app_dir else {
            return Self::new(None, 1, Vec::new(), None);
        };
        let dir = app_dir.join(LIBRARY_DIR);
        let path = dir.join(LIBRARY_FILE);
        let read = std::fs::read(&path).map_err(|e| (e.kind(), e.to_string()));
        let parsed = match read {
            Err((std::io::ErrorKind::NotFound, _)) => Ok(None),
            Err((_, e)) => Err(e),
            Ok(bytes) => serde_json::from_slice::<LibraryFile>(&bytes)
                .map(Some)
                .map_err(|e| e.to_string()),
        };
        match parsed {
            Ok(None) => {
                let lib = Self::new(Some(dir), 1, Vec::new(), None);
                lib.clean_old_thumbs();
                lib
            }
            Ok(Some(f)) if f.version <= LIBRARY_VERSION => {
                let lib = Self::new(Some(dir), f.next_id, f.photos, None);
                lib.clean_old_thumbs();
                lib.sweep();
                lib
            }
            Ok(Some(f)) => {
                eprintln!(
                    "prism: library.json is version {}, newer than this app's {LIBRARY_VERSION}; not touching it",
                    f.version
                );
                Self::new(
                    None,
                    1,
                    Vec::new(),
                    Some(
                        "Your library was saved by a newer Prism. Update the app to see it; until then nothing is kept."
                            .into(),
                    ),
                )
            }
            Err(e) => {
                let stamp = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_secs());
                let aside = dir.join(format!("{LIBRARY_FILE}.corrupt-{stamp}"));
                eprintln!(
                    "prism: library.json can't be read ({e}); moving it to {}",
                    aside.display()
                );
                let warning = match std::fs::rename(&path, &aside) {
                    Ok(()) => format!(
                        "Your library couldn't be read, so a new one was started (the old one is kept as {})",
                        aside.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    Err(_) => "Your library couldn't be read, so a new one was started".into(),
                };
                Self::new(Some(dir), 1, Vec::new(), Some(warning))
            }
        }
    }

    fn new(
        dir: Option<PathBuf>,
        next_id: u64,
        photos: Vec<Photo>,
        warning: Option<String>,
    ) -> Self {
        let next_id = next_id.max(photos.iter().map(|p| p.id + 1).max().unwrap_or(1));
        let disk = dir.as_ref().map(|d| CatalogStore {
            dir: d.join(EDITS_DIR),
        });
        let mut lib = Self {
            dir,
            next_id,
            photos,
            by_id: HashMap::new(),
            by_uri: HashMap::new(),
            store: Arc::new(LibraryStore::new(disk)),
            live: Arc::new(Mutex::new(HashMap::new())),
            thumbs_written: Arc::new(AtomicUsize::new(0)),
            writer: Jobs::new("prism-library-writer", 1),
            upright: Arc::new(AtomicBool::new(true)),
            warning,
        };
        lib.reindex();
        lib
    }

    /// Wakes the UI when a write finishes.
    pub(crate) fn set_waker(&self, waker: rune::Waker) {
        self.writer.set_waker(waker);
    }

    /// The problem met while loading, once.
    pub(crate) fn take_warning(&mut self) -> Option<String> {
        self.warning.take()
    }

    fn reindex(&mut self) {
        self.by_id = self
            .photos
            .iter()
            .enumerate()
            .map(|(i, p)| (p.id, i))
            .collect();
        self.by_uri = self.photos.iter().map(|p| (p.uri.clone(), p.id)).collect();
        let mut live = lock(&self.live);
        live.retain(|id, _| self.by_id.contains_key(id));
        for id in self.by_id.keys() {
            live.entry(*id).or_insert(0);
        }
    }

    pub(crate) fn photos(&self) -> &[Photo] {
        &self.photos
    }

    pub(crate) fn get(&self, id: u64) -> Option<&Photo> {
        self.by_id.get(&id).map(|&i| &self.photos[i])
    }

    /// The photo imported from `uri`.
    pub(crate) fn id_of(&self, uri: &str) -> Option<u64> {
        self.by_uri.get(uri).copied()
    }

    pub(crate) fn contains_uri(&self, uri: &str) -> bool {
        self.by_uri.contains_key(uri)
    }

    /// Where the photos' edit records live, keyed by content (tests; the app opens a photo
    /// through [`Library::store_for`]).
    #[cfg(test)]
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

    /// Photo `id`'s thumbnail file at `bucket`, when the library is on disk.
    #[cfg(test)]
    pub(crate) fn thumb_path(&self, id: u64, bucket: u32) -> Option<PathBuf> {
        Some(thumb_file(&self.dir.as_ref()?.join(THUMBS_DIR), id, Some(bucket)))
    }

    /// Whether photo `id` has a thumbnail on disk, at any bucket.
    #[cfg(test)]
    pub(crate) fn has_thumb(&self, id: u64) -> bool {
        let dir = self.dir.as_ref().unwrap().join(THUMBS_DIR);
        thumb_files(&dir, id).iter().any(|p| p.exists())
    }

    /// Reads and writes photo `id`'s thumbnails from any thread, as of their current
    /// generation.
    pub(crate) fn thumb_writer(&self, id: u64) -> ThumbWriter {
        ThumbWriter {
            id,
            generation: lock(&self.live).get(&id).copied().unwrap_or(0),
            dir: self.dir.as_ref().map(|d| d.join(THUMBS_DIR)),
            live: self.live.clone(),
            written: self.thumbs_written.clone(),
        }
    }

    /// Starts a new generation of photo `id`'s thumbnails (it was edited or reset) and returns
    /// its writer: writers of older generations, still held by running jobs, write nothing.
    pub(crate) fn renew_thumbs(&self, id: u64) -> ThumbWriter {
        if let Some(g) = lock(&self.live).get_mut(&id) {
            *g += 1;
        }
        self.thumb_writer(id)
    }

    /// Where the picker keeps the thumbnail it decoded of `uri` (dated `date`, so a new photo
    /// under a reused URI isn't shown with an old one's thumbnail).
    pub(crate) fn pick_thumb_path(&self, uri: &str, date: i64, bucket: u32) -> Option<PathBuf> {
        let key = prism_core::util::hash_bytes(format!("{date}:{bucket}:{uri}").as_bytes());
        self.dir
            .as_ref()
            .map(|d| d.join(PICKS_DIR).join(format!("{key:016x}.jpg")))
    }

    /// Adds the photos `(uri, name)` not in the library yet, as the newest, without edits.
    /// Returns the ids of the added ones, in the order given.
    pub(crate) fn import(&mut self, photos: &[(String, String)], now: i64) -> Vec<u64> {
        let mut ids = Vec::new();
        let mut added = Vec::new();
        let mut seen = HashSet::new();
        for (uri, name) in photos {
            if self.contains_uri(uri) || !seen.insert(uri.as_str()) {
                continue;
            }
            let id = self.next_id;
            self.next_id += 1;
            ids.push(id);
            added.push(Photo {
                id,
                uri: uri.clone(),
                name: name.clone(),
                added: now,
                source: None,
                edited: false,
                opened_as: None,
                key: None,
                aspect: None,
            });
        }
        if added.is_empty() {
            return ids;
        }
        // Newest first, and a batch keeps its own order among itself.
        self.photos.splice(0..0, added);
        self.reindex();
        self.save();
        ids
    }

    /// Forgets photo `id`: its entry, thumbnail, edit record (unless another entry shares it)
    /// and copied original. The user's original is untouched.
    pub(crate) fn remove(&mut self, id: u64) {
        let Some(&at) = self.by_id.get(&id) else {
            return;
        };
        let photo = self.photos.remove(at);
        self.reindex();
        // Another entry may share the record (the same photo under two URIs).
        let record = photo
            .source
            .filter(|s| !self.photos.iter().any(|p| p.source.as_ref() == Some(s)));
        if let Some(source) = &record {
            self.store.forget(source);
        }
        let (thumbs, copy) = (
            self.dir
                .as_ref()
                .map(|d| thumb_files(&d.join(THUMBS_DIR), id))
                .unwrap_or_default(),
            Self::copy_name(&photo.uri)
                .map(str::to_string)
                .zip(self.originals_dir()),
        );
        let record = record.zip(self.store.disk.as_ref().map(|d| d.dir.clone()));
        let live = self.live.clone();
        self.writer.push_back(
            format!("rm:{id}"),
            Box::new(move || {
                // After any write for this photo already running.
                let _held = lock(&live);
                if let Some((source, dir)) = record {
                    remove_file(&CatalogStore { dir }.path_for(&SourceId(source)));
                }
                for thumb in &thumbs {
                    remove_file(thumb);
                }
                // A copy is the app's own; the user's original stays where it was.
                if let Some((name, dir)) = copy {
                    remove_file(&dir.join(name));
                }
                Ok(Written::Cleanup)
            }),
        );
        self.save();
    }

    /// Removes photo `id`'s edits, keeping the photo: deletes its record, kept under its
    /// entry's key or, before its first open, its file's ([`Library::record_of`]). Entries
    /// sharing that record (the same photo under two URIs) are reset with it. Returns every
    /// entry reset, none when there were no edits; their thumbnails are the caller's to make
    /// again. `library.json` is saved by [`Library::save`], once for a batch.
    pub(crate) fn reset_edits(&mut self, id: u64) -> Vec<u64> {
        let Some(key) = self.get(id).and_then(Self::record_of).map(str::to_string) else {
            return Vec::new();
        };
        let sharing: Vec<usize> = (0..self.photos.len())
            .filter(|&i| Self::record_of(&self.photos[i]) == Some(key.as_str()))
            .collect();
        if !sharing.iter().any(|&i| self.photos[i].edited) {
            return Vec::new();
        }
        for &i in &sharing {
            self.photos[i].edited = false;
        }
        self.store.forget(&key);
        if let Some(dir) = self.store.disk.as_ref().map(|d| d.dir.clone()) {
            let path = CatalogStore { dir }.path_for(&SourceId(key.clone()));
            // Under the record's key: a save of it still queued is replaced, not run after.
            self.writer.push_back(
                format!("rec:{key}"),
                Box::new(move || {
                    remove_file(&path);
                    Ok(Written::Cleanup)
                }),
            );
        }
        sharing.iter().map(|&i| self.photos[i].id).collect()
    }

    /// The key photo `p`'s edit record is kept under: its entry's record once it was opened,
    /// else its file's content key, if known.
    pub(crate) fn record_of(p: &Photo) -> Option<&str> {
        p.source.as_deref().or(p.key.as_deref())
    }

    /// Records photos' aspect ratios (`(id, width / height)`), saving once when any is new or
    /// differs from the known one by more than 1%.
    pub(crate) fn set_aspects(&mut self, aspects: &[(u64, f32)]) {
        let mut changed = false;
        for &(id, a) in aspects {
            let Some(&at) = self.by_id.get(&id) else {
                continue;
            };
            if !(a.is_finite() && a > 0.0) {
                continue;
            }
            let p = &mut self.photos[at];
            if p.aspect.is_none_or(|old| (a / old - 1.0).abs() > 0.01) {
                p.aspect = Some(a);
                changed = true;
            }
        }
        if changed {
            self.save();
        }
    }

    /// Records that photo `id` was opened with its file's content key `opened` and whether its
    /// record has edits. The first open names its record (`source`); later ones keep it. True
    /// when the file changed since it was last opened.
    pub(crate) fn note_opened(&mut self, id: u64, opened: &SourceId, edited: bool) -> bool {
        let Some(&at) = self.by_id.get(&id) else {
            return false;
        };
        let p = &mut self.photos[at];
        let before = (p.source.clone(), p.opened_as.clone(), p.edited);
        let source = p.source.get_or_insert_with(|| opened.0.clone()).clone();
        let last = p.opened_as.clone().unwrap_or_else(|| source.clone());
        p.opened_as = (opened.0 != source).then(|| opened.0.clone());
        p.edited = edited;
        let key_changed = p.key.as_deref() != Some(&opened.0);
        p.key = Some(opened.0.clone());
        if (p.source.clone(), p.opened_as.clone(), p.edited) != before || key_changed {
            self.save();
        }
        last != opened.0
    }

    /// Records the content key photo `id`'s file had when read in the background.
    pub(crate) fn set_key(&mut self, id: u64, key: String) {
        let Some(&at) = self.by_id.get(&id) else {
            return;
        };
        if self.photos[at].key.as_ref() != Some(&key) {
            self.photos[at].key = Some(key);
            self.save();
        }
    }

    /// The edit store photo `id` opens with: its entry's record once it has one
    /// ([`EntryStore`]), else the record of its file's content.
    pub(crate) fn store_for(&self, id: u64) -> Arc<dyn EditStore> {
        match self.get(id).and_then(|p| p.source.clone()) {
            Some(key) => Arc::new(EntryStore {
                store: self.store.clone(),
                key: SourceId(key),
            }),
            None => self.store.clone(),
        }
    }

    /// Where photo `photo`'s record is kept: its entry's record, or (before its first open
    /// was noted) the one of `rec`'s content.
    fn record_key(&self, photo: u64, rec: &EditRecord) -> SourceId {
        self.get(photo)
            .and_then(|p| p.source.clone())
            .map_or_else(|| rec.source.id.clone(), SourceId)
    }

    /// Saves photo `photo`'s edit record in the background, `rev` being the caller's count of
    /// its changes (handed back in [`Written::Record`]). A save of the same record still
    /// queued is replaced by this one; until it is on disk, [`Library::store`] loads it from
    /// memory.
    pub(crate) fn save_record(&self, photo: u64, rec: &EditRecord, rev: u64) {
        let key = self.record_key(photo, rec);
        let seq = self.store.hold(&key, rec);
        let (store, live, rec) = (self.store.clone(), self.live.clone(), rec.clone());
        self.writer.push_back(
            format!("rec:{}", key.0),
            Box::new(move || {
                let live = lock(&live);
                if live.contains_key(&photo) {
                    store.write(&key, &rec)?;
                }
                drop(live);
                store.release(&key.0, seq);
                Ok(Written::Record { photo, rev })
            }),
        );
    }

    /// The writes finished since the last call.
    pub(crate) fn take_written(&self) -> Vec<(String, Result<Written, String>)> {
        self.writer.take_done()
    }

    /// Writes are queued or running.
    #[cfg(test)]
    pub(crate) fn writing(&self) -> bool {
        self.writer.busy()
    }

    /// Writes `library.json` in the background (a newer write still queued replaces it).
    pub(crate) fn save(&self) {
        let Some(dir) = &self.dir else {
            return;
        };
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            next_id: self.next_id,
            photos: self.photos.clone(),
        };
        let path = dir.join(LIBRARY_FILE);
        self.writer.push_back(
            "library".into(),
            Box::new(move || {
                let bytes = serde_json::to_vec_pretty(&file).map_err(|e| e.to_string())?;
                write_atomic(&path, &bytes).map_err(|e| format!("can't save the library: {e}"))?;
                Ok(Written::Library)
            }),
        );
    }

    /// Drops, once each, the thumbnails older builds may have kept unturned or too small (see
    /// the module docs): those of photos without edits (made again from the original when
    /// next shown), all of them and the picker's while unturned ones may be there, then those
    /// smaller than their bucket. Edited photos' thumbnails stay: they can't be made again
    /// without rendering the edit, are rendered at their bucket, and are upright when an
    /// editor preview last wrote them (one left while a crop tool showed the photo uncropped
    /// keeps its older thumbnail).
    /// Runs first on the writer thread; no thumbnail is read until it is done
    /// ([`Library::thumbs_ready`]).
    fn clean_old_thumbs(&self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        // Photos without edits, with their thumbnail files.
        let unedited: Vec<(u64, Vec<PathBuf>)> = self
            .photos
            .iter()
            .filter(|p| !p.edited)
            .map(|p| (p.id, thumb_files(&dir.join(THUMBS_DIR), p.id)))
            .collect();
        let done = self.upright.clone();
        done.store(false, Ordering::SeqCst);
        self.writer.push_back(
            "upright".into(),
            Box::new(move || {
                let mark = dir.join(UPRIGHT_MARK);
                if !mark.exists() {
                    for path in unedited.iter().flat_map(|(_, files)| files) {
                        remove_file(path);
                    }
                    if let Err(e) = std::fs::remove_dir_all(dir.join(PICKS_DIR))
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        eprintln!("prism: can't empty the picker's thumbnails: {e}");
                    }
                    // Last: an interrupted cleanup runs again.
                    if let Err(e) = write_atomic(&mark, b"") {
                        eprintln!("prism: can't mark the thumbnails upright: {e}");
                    }
                }
                let mark = dir.join(SHARP_MARK);
                if !mark.exists() {
                    for &(id, _) in &unedited {
                        for b in THUMB_BUCKETS {
                            let path = thumb_file(&dir.join(THUMBS_DIR), id, Some(b));
                            // Reads its header only.
                            if image::image_dimensions(&path)
                                .is_ok_and(|(w, h)| !sharp_at(w.max(h), b))
                            {
                                remove_file(&path);
                            }
                        }
                    }
                    if let Err(e) = write_atomic(&mark, b"") {
                        eprintln!("prism: can't mark the thumbnails sharp: {e}");
                    }
                }
                done.store(true, Ordering::SeqCst);
                Ok(Written::Upright)
            }),
        );
    }

    /// Whether thumbnails on disk may be read (and written): false until the one-time cleanup
    /// of old ones ([`Library::clean_old_thumbs`]) is done.
    pub(crate) fn thumbs_ready(&self) -> bool {
        self.upright.load(Ordering::SeqCst)
    }

    /// Deletes, in the background, the thumbnails and copies no photo refers to (left by a
    /// write that raced a removal, or by an import cut short) and an oversized picker cache.
    fn sweep(&self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let copies: HashSet<String> = self
            .photos
            .iter()
            .filter_map(|p| Self::copy_name(&p.uri).map(str::to_string))
            .collect();
        let live = self.live.clone();
        let started = std::time::SystemTime::now();
        self.writer.push_back(
            "sweep".into(),
            Box::new(move || {
                let entries = |d: &Path| -> Vec<std::fs::DirEntry> {
                    std::fs::read_dir(d)
                        .map(|r| r.flatten().collect())
                        .unwrap_or_default()
                };
                {
                    let live = lock(&live);
                    for e in entries(&dir.join(THUMBS_DIR)) {
                        let name = e.file_name().to_string_lossy().into_owned();
                        let id = thumb_file_id(&name);
                        if id.is_none_or(|id| !live.contains_key(&id)) {
                            remove_file(&e.path());
                        }
                    }
                }
                trim_thumbs(&dir.join(THUMBS_DIR), THUMB_DISK_BYTES);
                // Only copies older than this launch: a copy made since may be about to be
                // imported.
                for e in entries(&dir.join(ORIGINALS_DIR)) {
                    let name = e.file_name().to_string_lossy().into_owned();
                    let old = e
                        .metadata()
                        .and_then(|m| m.modified())
                        .is_ok_and(|t| t < started);
                    if old && !copies.contains(&name) {
                        remove_file(&e.path());
                    }
                }
                let mark = dir.join(PICKS_MARK);
                if !mark.exists() {
                    // Keyed without the bucket: no longer found.
                    if let Err(e) = std::fs::remove_dir_all(dir.join(PICKS_DIR))
                        && e.kind() != std::io::ErrorKind::NotFound
                    {
                        eprintln!("prism: can't empty the picker's thumbnails: {e}");
                    }
                    if let Err(e) = write_atomic(&mark, b"") {
                        eprintln!("prism: can't mark the picker's thumbnails: {e}");
                    }
                }
                let picks = entries(&dir.join(PICKS_DIR));
                if picks.len() > MAX_PICKS {
                    for e in picks {
                        remove_file(&e.path());
                    }
                }
                Ok(Written::Cleanup)
            }),
        );
    }

    /// Waits for every queued write (tests).
    #[cfg(test)]
    pub(crate) fn flush(&self) -> Vec<(String, Result<Written, String>)> {
        let mut out = Vec::new();
        for _ in 0..2000 {
            out.extend(self.take_written());
            if !self.writing() {
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("library writes never finished");
    }
}

fn remove_file(path: &Path) {
    if let Err(e) = std::fs::remove_file(path)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        eprintln!("prism: can't delete {}: {e}", path.display());
    }
}

/// Writes `bytes` to `path` so a crash leaves either the old file or the new one: through a
/// temporary file of its own in the same folder, synced, then renamed over `path`, and the
/// folder synced so the rename itself is kept.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    static TMP: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::create_dir_all(dir)?;
    let tmp = dir.join(format!(
        ".{}.{}-{}.tmp",
        path.file_name().unwrap_or_default().to_string_lossy(),
        std::process::id(),
        TMP.fetch_add(1, Ordering::SeqCst)
    ));
    let r = (|| {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    r?;
    // Not every platform can open a folder to sync it.
    if let Ok(d) = std::fs::File::open(dir) {
        let _ = d.sync_all();
    }
    Ok(())
}

/// Copies picked files into `dir` (the library's originals folder), streaming each. Returns
/// each copy's `(uri, name)` for [`Library::import`]. Stops at the first file that can't be
/// copied, removing the copies already made.
pub(crate) fn copy_originals(
    dir: &Path,
    files: &[rune::FileHandle],
) -> Result<Vec<(String, String)>, String> {
    static BATCH: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir).map_err(|e| format!("can't copy: {e}"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let batch = BATCH.fetch_add(1, Ordering::SeqCst);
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
        let file = format!("{stamp:x}-{batch}-{i}-{}", clean.trim_start_matches('.'));
        let path = dir.join(&file);
        let r = (|| {
            let mut reader = f.reader().map_err(|e| format!("can't read {name}: {e}"))?;
            let mut out =
                std::fs::File::create(&path).map_err(|e| format!("can't copy {name}: {e}"))?;
            let n = std::io::copy(&mut reader, &mut out)
                .map_err(|e| format!("can't copy {name}: {e}"))?;
            if n == 0 {
                return Err(format!("{name} is empty"));
            }
            out.sync_all()
                .map_err(|e| format!("can't copy {name}: {e}"))
        })();
        if let Err(e) = r {
            for (uri, _) in &out {
                if let Some(n) = Library::copy_name(uri) {
                    remove_file(&dir.join(n));
                }
            }
            remove_file(&path);
            return Err(e);
        }
        out.push((format!("{COPY_SCHEME}{file}"), name));
    }
    Ok(out)
}

/// A thumbnail as JPEG.
fn encode_thumb(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let rgb = image::DynamicImage::ImageRgba8(
        image::RgbaImage::from_raw(width, height, rgba.to_vec()).ok_or("bad thumbnail size")?,
    )
    .to_rgb8();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
        .encode_image(&rgb)
        .map_err(|e| e.to_string())?;
    Ok(jpeg)
}

/// Writes a thumbnail as JPEG to `path` ([`write_atomic`]).
pub(crate) fn write_thumb(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    write_atomic(path, &encode_thumb(width, height, rgba)?).map_err(|e| e.to_string())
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
    use prism_core::edit::SourceRef;

    pub(crate) fn temp_dir(tag: &str) -> PathBuf {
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

    fn record(source: &str) -> EditRecord {
        EditRecord::new(SourceRef {
            id: SourceId(source.into()),
            content_hash: 0,
        })
    }

    fn uris(l: &Library) -> Vec<String> {
        l.photos().iter().map(|p| p.uri.clone()).collect()
    }

    #[test]
    fn imports_persist_newest_first_and_skip_duplicates() {
        let dir = temp_dir("persist");
        let mut lib = Library::load(Some(&dir));
        assert_eq!(lib.import(&[pair("a"), pair("b"), pair("a")], 10), [1, 2]);
        assert_eq!(lib.import(&[pair("c"), pair("a")], 20), [3]);
        assert_eq!(uris(&lib), ["c", "a", "b"]);
        assert_eq!(lib.id_of("b"), Some(2));
        lib.note_opened(1, &SourceId("photo-1".into()), true);
        lib.flush();

        let mut again = Library::load(Some(&dir));
        assert_eq!(uris(&again), ["c", "a", "b"]);
        assert_eq!(again.get(1).unwrap().source.as_deref(), Some("photo-1"));
        assert!(again.get(1).unwrap().edited);
        assert_eq!(again.import(&[pair("d")], 30), [4], "ids are never reused");
        assert!(again.take_warning().is_none());
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remove_forgets_the_entry_thumbnail_and_record() {
        let dir = temp_dir("remove");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a")], 0);
        let rec = record("photo-a");
        lib.save_record(1, &rec, 1);
        lib.note_opened(1, &rec.source.id, false);
        let thumb = lib.thumb_path(1, 512).unwrap();
        let t = crate::media::Thumb {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        };
        lib.thumb_writer(1).write(&t, 512).unwrap();
        lib.flush();
        assert!(read_thumb(&thumb).is_some());
        assert!(
            CatalogStore {
                dir: dir.join("library/edits")
            }
            .load(&rec.source.id)
            .unwrap()
            .is_some()
        );

        lib.remove(1);
        lib.flush();
        assert!(lib.photos().is_empty());
        assert!(!thumb.exists());
        assert!(lib.store().load(&rec.source.id).unwrap().is_none());
        assert!(Library::load(Some(&dir)).photos().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A thumbnail is kept per bucket: one asked for at a smaller bucket is made from a larger
    /// one kept (and kept too), a replaced one leaves no other bucket behind, and an edited
    /// photo's older single-size file is still found. Strays of every bucket are swept.
    #[test]
    fn thumbnails_are_kept_per_bucket_and_made_from_larger_ones() {
        let dir = temp_dir("buckets");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.flush();
        let w = lib.thumb_writer(1);
        let big = crate::media::Thumb {
            width: 1600,
            height: 800,
            rgba: vec![200; 1600 * 800 * 4],
        };
        assert!(w.read_at_least(512).is_none(), "nothing kept yet");
        w.replace(&big, thumb_bucket(1600.0)).unwrap();
        assert!(lib.thumb_path(1, 2048).unwrap().exists(), "1600 px goes in 2048's");
        let small = w.read_at_least(512).expect("made from the larger one");
        assert_eq!((small.width, small.height), (512, 256));
        assert!(lib.thumb_path(1, 512).unwrap().exists(), "and kept");
        assert_eq!(w.read_below(2048).map(|t| t.width), Some(512));
        w.replace(&small, 512).unwrap();
        assert!(!lib.thumb_path(1, 2048).unwrap().exists(), "replaced: no other bucket");
        assert!(w.read_at_least(1024).is_none());

        // An older version's single file.
        let thumbs = dir.join(LIBRARY_DIR).join(THUMBS_DIR);
        w.remove();
        write_thumb(&thumbs.join("1.jpg"), 384, 192, &[9; 384 * 192 * 4]).unwrap();
        assert_eq!(w.read_below(512).map(|t| t.width), Some(384));
        assert!(w.read_at_least(512).is_none());

        // Strays (a removed photo's, at any bucket) are swept; the live photo's stay.
        write_thumb(&thumbs.join("7-1024.jpg"), 1, 1, &[0; 4]).unwrap();
        write_thumb(&thumbs.join("7.jpg"), 1, 1, &[0; 4]).unwrap();
        write_thumb(&thumbs.join("2-512.jpg"), 1, 1, &[0; 4]).unwrap();
        let again = Library::load(Some(&dir));
        again.flush();
        assert!(!thumbs.join("7-1024.jpg").exists() && !thumbs.join("7.jpg").exists());
        assert!(thumbs.join("2-512.jpg").exists() && thumbs.join("1.jpg").exists());
        assert_eq!(thumb_file_id("12-2048.jpg"), Some(12));
        assert_eq!(thumb_file_id("12.jpg"), Some(12));
        assert_eq!(thumb_file_id("12-300.jpg"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A job started before a reset still holds the old writer: once the reset renewed the
    /// photo's thumbnails, that writer's writes and removals do nothing, even when it finishes
    /// after the reset's own write (review finding 6).
    #[test]
    fn a_writer_older_than_a_reset_writes_nothing() {
        let dir = temp_dir("stale-writer");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.flush();
        let thumb = |v: u8| crate::media::Thumb {
            width: 512,
            height: 256,
            rgba: vec![v; 512 * 256 * 4],
        };
        let old = lib.thumb_writer(1);
        let reset = lib.renew_thumbs(1);
        reset.replace(&thumb(40), 512).unwrap();
        old.write(&thumb(220), 512).unwrap();
        old.write(&thumb(220), 1024).unwrap();
        old.replace(&thumb(220), 2048).unwrap();
        old.remove();
        let kept = lib.thumb_writer(1).read_at_least(512).expect("the reset's thumbnail");
        assert!(kept.rgba[0] < 100, "the edited one never comes back");
        assert!(!lib.thumb_path(1, 1024).unwrap().exists());
        assert!(!lib.thumb_path(1, 2048).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Past the disk cap, thumbnails above the smallest bucket go, least recently read first;
    /// the smallest bucket always stays. An older version's picker cache is emptied once.
    #[test]
    fn thumbnails_over_the_disk_cap_lose_their_least_used_large_buckets() {
        let dir = temp_dir("disk-cap");
        let thumbs = dir.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let file = |name: &str, len: usize, age: u64| {
            let p = thumbs.join(name);
            std::fs::write(&p, vec![0u8; len]).unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(at).unwrap();
        };
        file("1-512.jpg", 100, 500);
        file("1-2048.jpg", 400, 300);
        file("2-1024.jpg", 300, 200);
        file("3-2048.jpg", 400, 100);
        file("2-512.jpg", 100, 900);
        // 1300 bytes, capped at 1000: the oldest large one (1-2048) goes, then 2-1024.
        trim_thumbs(&thumbs, 1000);
        let left = |n: &str| thumbs.join(n).exists();
        assert!(!left("1-2048.jpg"));
        assert!(left("2-1024.jpg") && left("3-2048.jpg"), "under the cap after one");
        trim_thumbs(&thumbs, 300);
        assert!(!left("2-1024.jpg") && !left("3-2048.jpg"));
        assert!(left("1-512.jpg") && left("2-512.jpg"), "the smallest bucket stays");

        // Reading one marks it used.
        let lib_dir = temp_dir("disk-cap-lib");
        let mut lib = Library::load(Some(&lib_dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.flush();
        let t = crate::media::Thumb {
            width: 1024,
            height: 512,
            rgba: vec![9; 1024 * 512 * 4],
        };
        let (a, b) = (lib.thumb_writer(1), lib.thumb_writer(2));
        a.write(&t, 1024).unwrap();
        b.write(&t, 1024).unwrap();
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(1000);
        for id in [1, 2] {
            let p = lib.thumb_path(id, 1024).unwrap();
            std::fs::File::options().write(true).open(&p).unwrap().set_modified(old).unwrap();
        }
        assert!(a.read_at_least(1024).is_some());
        let size = std::fs::metadata(lib.thumb_path(1, 1024).unwrap()).unwrap().len();
        trim_thumbs(lib.thumb_path(1, 1024).unwrap().parent().unwrap(), size + 10);
        assert!(lib.thumb_path(1, 1024).unwrap().exists(), "just read: kept");
        assert!(!lib.thumb_path(2, 1024).unwrap().exists());

        // The picker's cache from before buckets is emptied once.
        let picks = lib_dir.join(LIBRARY_DIR).join(PICKS_DIR);
        std::fs::create_dir_all(&picks).unwrap();
        std::fs::write(picks.join("old.jpg"), b"x").unwrap();
        let _ = std::fs::remove_file(lib_dir.join(LIBRARY_DIR).join(PICKS_MARK));
        Library::load(Some(&lib_dir)).flush();
        assert!(!picks.join("old.jpg").exists());
        std::fs::create_dir_all(&picks).unwrap();
        std::fs::write(picks.join("new.jpg"), b"x").unwrap();
        Library::load(Some(&lib_dir)).flush();
        assert!(picks.join("new.jpg").exists(), "only once");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&lib_dir);
    }

    #[test]
    fn writes_for_a_removed_photo_are_dropped_and_strays_swept() {
        let dir = temp_dir("late");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        let writer = lib.thumb_writer(1);
        let rec = record("photo-a");
        lib.note_opened(1, &rec.source.id, true);
        lib.remove(1);
        // A thumbnail job and a save that finish after the removal.
        let t = crate::media::Thumb {
            width: 1,
            height: 1,
            rgba: vec![9; 4],
        };
        writer.write(&t, 512).unwrap();
        lib.save_record(1, &rec, 7);
        let done = lib.flush();
        assert!(done.contains(&(
            format!("rec:{}", rec.source.id.0),
            Ok(Written::Record { photo: 1, rev: 7 })
        )));
        assert!(!lib.thumb_path(1, 512).unwrap().exists());
        let edits = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert!(edits.load(&rec.source.id).unwrap().is_none());

        // A stray thumbnail (as from a crash mid-removal) is swept on the next load.
        write_thumb(&lib.thumb_path(1, 512).unwrap(), 1, 1, &[0; 4]).unwrap();
        let again = Library::load(Some(&dir));
        again.flush();
        assert!(!again.thumb_path(1, 512).unwrap().exists());
        assert_eq!(uris(&again), ["b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_saves_coalesce_and_loads_see_the_newest() {
        let dir = temp_dir("saves");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a")], 0);
        let mut rec = record("photo-a");
        for rev in 1..=20 {
            rec.stack.clear();
            rec.source.content_hash = rev;
            lib.save_record(1, &rec, rev);
            // Whatever is on disk, a load sees the latest save.
            let loaded = lib.store().load(&rec.source.id).unwrap().unwrap();
            assert_eq!(loaded.source.content_hash, rev);
        }
        let done = lib.flush();
        let revs: Vec<u64> = done
            .iter()
            .filter_map(|(_, r)| match r {
                Ok(Written::Record { rev, .. }) => Some(*rev),
                _ => None,
            })
            .collect();
        assert_eq!(revs.last(), Some(&20));
        assert!(
            revs.windows(2).all(|w| w[0] < w[1]),
            "saves land in order: {revs:?}"
        );
        let disk = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert_eq!(
            disk.load(&rec.source.id)
                .unwrap()
                .unwrap()
                .source
                .content_hash,
            20
        );
        assert!(lib.store.pending.lock().unwrap().is_empty());
        // No temporary files are left behind.
        let leftovers: Vec<_> = std::fs::read_dir(dir.join("library/edits"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(leftovers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumbnails_from_before_they_were_upright_are_dropped_once() {
        let dir = temp_dir("upright");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.note_opened(1, &SourceId("photo-a".into()), true);
        let t = crate::media::Thumb {
            width: 2,
            height: 1,
            rgba: vec![7; 8],
        };
        lib.flush();
        assert!(lib.thumbs_ready());
        lib.thumb_writer(1).write(&t, 512).unwrap();
        lib.thumb_writer(2).write(&t, 512).unwrap();
        let pick = lib.pick_thumb_path("m", 0, 512).unwrap();
        write_thumb(&pick, 1, 1, &[0; 4]).unwrap();
        lib.flush();
        let mark = dir.join(LIBRARY_DIR).join(UPRIGHT_MARK);
        // As an older build left it: no mark.
        std::fs::remove_file(&mark).unwrap();

        let again = Library::load(Some(&dir));
        again.flush();
        assert!(again.thumbs_ready());
        assert!(
            again.thumb_path(1, 512).unwrap().exists(),
            "an edited photo's stays"
        );
        assert!(
            !again.thumb_path(2, 512).unwrap().exists(),
            "made again from the original"
        );
        assert!(!pick.exists());
        assert!(mark.exists());

        // Interrupted before the mark was written: the next launch cleans up again.
        again.thumb_writer(2).write(&t, 512).unwrap();
        std::fs::remove_file(&mark).unwrap();
        let third = Library::load(Some(&dir));
        third.flush();
        assert!(!third.thumb_path(2, 512).unwrap().exists());
        assert!(mark.exists());

        // Once marked, thumbnails made since stay.
        third.thumb_writer(2).write(&t, 512).unwrap();
        let fourth = Library::load(Some(&dir));
        fourth.flush();
        assert!(fourth.thumb_path(2, 512).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Older builds kept the system's small thumbnail at large buckets: those of photos
    /// without edits are dropped once (made again sharp when next shown); the rest stay.
    #[test]
    fn thumbnails_smaller_than_their_bucket_are_dropped_once() {
        let dir = temp_dir("sharp");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.note_opened(1, &SourceId("photo-a".into()), true);
        let thumb = |long: u32| crate::media::Thumb {
            width: long,
            height: long / 2,
            rgba: vec![7; (long * (long / 2) * 4) as usize],
        };
        lib.flush();
        for id in [1, 2] {
            lib.thumb_writer(id).write(&thumb(512), 512).unwrap();
            lib.thumb_writer(id).write(&thumb(540), 1024).unwrap();
            lib.thumb_writer(id).write(&thumb(1800), 2048).unwrap();
        }
        lib.flush();
        let mark = dir.join(LIBRARY_DIR).join(SHARP_MARK);
        // As an older build left it: no mark.
        std::fs::remove_file(&mark).unwrap();

        let again = Library::load(Some(&dir));
        again.flush();
        assert!(again.thumbs_ready());
        let kept = |id, b| again.thumb_path(id, b).unwrap().exists();
        assert!(kept(1, 1024), "an edited photo's stays");
        assert!(!kept(2, 1024), "too small for its bucket");
        assert!(kept(2, 512) && kept(2, 2048), "large enough");
        assert!(mark.exists());

        // Once marked, small ones made since stay (a small original's).
        again.thumb_writer(2).write(&thumb(540), 1024).unwrap();
        let third = Library::load(Some(&dir));
        third.flush();
        assert!(third.thumb_path(2, 1024).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_edits_removes_the_record_and_keeps_the_photo() {
        let dir = temp_dir("reset");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a")], 0);
        let rec = record("photo-a");
        lib.note_opened(1, &rec.source.id, true);
        lib.save_record(1, &rec, 1);
        // Reset while the save may still be queued: it never lands after.
        assert_eq!(lib.reset_edits(1), [1]);
        lib.save();
        lib.flush();
        assert!(lib.store().load(&rec.source.id).unwrap().is_none());
        let again = Library::load(Some(&dir));
        let p = again.get(1).unwrap();
        assert!(!p.edited);
        assert_eq!(
            p.source.as_deref(),
            Some("photo-a"),
            "the entry keeps its name"
        );
        assert!(lib.reset_edits(1).is_empty(), "nothing left to reset");
        lib.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reset_resets_every_entry_sharing_the_record() {
        let dir = temp_dir("reset-shared");
        let mut lib = Library::load(Some(&dir));
        // The same photo under two URIs: one opened and edited, one only keyed.
        lib.import(&[pair("a"), pair("b")], 0);
        let rec = record("photo-a");
        lib.note_opened(1, &rec.source.id, true);
        lib.save_record(1, &rec, 1);
        lib.set_key(2, "photo-a".into());
        lib.flush();
        let mut reset = lib.reset_edits(2);
        reset.sort();
        assert_eq!(reset, [1, 2], "reset through either entry");
        lib.flush();
        assert!(lib.store().load(&rec.source.id).unwrap().is_none());
        assert!(lib.photos().iter().all(|p| !p.edited));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aspects_are_saved_when_known_and_old_files_load_without_them() {
        let dir = temp_dir("aspects");
        let mut lib = Library::load(Some(&dir));
        lib.import(&[pair("a"), pair("b")], 0);
        lib.flush();
        let json = std::fs::read_to_string(dir.join(LIBRARY_DIR).join(LIBRARY_FILE)).unwrap();
        assert!(!json.contains("aspect"), "unknown aspects aren't written");
        lib.set_aspects(&[(1, 1.5), (9, 2.0), (2, f32::NAN)]);
        lib.flush();
        lib.set_aspects(&[(1, 1.505)]);
        assert!(!lib.writing(), "within 1%: nothing to save");
        let again = Library::load(Some(&dir));
        assert_eq!(again.get(1).unwrap().aspect, Some(1.5));
        assert_eq!(again.get(2).unwrap().aspect, None);
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_corrupt_library_file_is_set_aside_and_a_new_library_starts() {
        let dir = temp_dir("corrupt");
        let lib_dir = dir.join(LIBRARY_DIR);
        std::fs::create_dir_all(&lib_dir).unwrap();
        std::fs::write(
            lib_dir.join(LIBRARY_FILE),
            b"{\"version\": 1, \"photos\": [",
        )
        .unwrap();
        let mut lib = Library::load(Some(&dir));
        assert!(lib.take_warning().is_some());
        assert!(lib.photos().is_empty());
        let aside: Vec<String> = std::fs::read_dir(&lib_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("library.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1);
        // The new library is kept.
        lib.import(&[pair("a")], 0);
        lib.flush();
        assert_eq!(uris(&Library::load(Some(&dir))), ["a"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_library_file_is_left_alone_and_nothing_is_written() {
        let dir = temp_dir("newer");
        let lib_dir = dir.join(LIBRARY_DIR);
        std::fs::create_dir_all(&lib_dir).unwrap();
        let newer = r#"{"version": 99, "next_id": 5, "photos": []}"#;
        std::fs::write(lib_dir.join(LIBRARY_FILE), newer).unwrap();
        let mut lib = Library::load(Some(&dir));
        assert!(lib.take_warning().is_some());
        lib.import(&[pair("a")], 0);
        let rec = record("photo-a");
        lib.save_record(1, &rec, 1);
        lib.flush();
        assert_eq!(
            std::fs::read_to_string(lib_dir.join(LIBRARY_FILE)).unwrap(),
            newer
        );
        assert!(!lib_dir.join(EDITS_DIR).exists());
        // Edits still last for the session.
        assert!(lib.store().load(&rec.source.id).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
