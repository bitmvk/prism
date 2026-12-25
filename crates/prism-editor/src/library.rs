use crate::document::ContentVersion;
use crate::jobs::Jobs;
use crate::kept_file::{KeptFile, an_earlier_one_was_set_aside};
use crate::open::RawDefaults;
use crate::state::EngineEpoch;
use cleanup::{Cleanup, Plan};
pub(crate) use edit_files::EditFiles;
pub(crate) use edit_files::{SavedEdit, SavedEditStore};
use prism_core::edit::{EditRecord, SavedRecord, SourceId};
use prism_core::files::{Durability, StagedWrite, write_atomic};
use prism_core::io::IoError;
use prism_core::poison;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

mod cleanup;
mod edit_files;
mod set_aside;
mod tags;

pub(crate) use tags::{MAX_TAG_NAME_CHARS, Tag, TagId, TagName, Tags, TagsBefore};

pub(crate) const LIBRARY_VERSION: u32 = 2;
const LIBRARY_DIR: &str = "library";
const LIBRARY_FILE: &str = "library.json";
const THUMBS_DIR: &str = "thumbs";
const EDITS_DIR: &str = "edits";
const COPIED_ORIGINALS_DIR: &str = "originals";
const PICKER_DECODED_THUMBS_DIR: &str = "picks";
const THUMBS_UPRIGHT_MARK: &str = "thumbs-upright";
const THUMBS_SHARP_MARK: &str = "thumbs-sharp";
const PICKS_BUCKETED_MARK: &str = "picks-bucketed";
const THUMB_DISK_CAP_BYTES: u64 = 500 << 20;
const THUMB_DISK_TRIMMED_TO_BYTES: u64 = 468 << 20;
const ONE_WRITER_LANDS_RECORDS_IN_THE_ORDER_QUEUED: usize = 1;
const THUMB_WRITES_PER_DISK_CHECK: usize = 64;
const MAX_PICKER_THUMBS_CACHED: usize = 4000;
const PICKS_WRITTEN_PER_COUNT_CHECK: usize = 256;
const COPY_SCHEME: &str = "copy:";
pub(crate) const THUMB_BUCKETS: [u32; 3] = [512, 1024, 2048];
pub(crate) const THUMB_MIN_FRACTION_OF_TILE_PX: f32 = 0.85;
pub(crate) const PRERENDERED_THUMB_LONG_EDGE_PX: u32 = 1024;

pub(crate) fn thumb_bucket(px: f32) -> u32 {
    THUMB_BUCKETS
        .into_iter()
        .find(|&b| b as f32 >= px * THUMB_MIN_FRACTION_OF_TILE_PX)
        .unwrap_or(THUMB_BUCKETS[THUMB_BUCKETS.len() - 1])
}

fn sharp_at(long: u32, px: u32) -> bool {
    long as f32 >= px as f32 * THUMB_MIN_FRACTION_OF_TILE_PX
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub(crate) struct PhotoId(u64);

impl PhotoId {
    #[cfg(test)]
    pub(crate) const fn for_test(n: u64) -> Self {
        Self(n)
    }

    fn next(self) -> Self {
        Self(self.0 + 1)
    }
}

impl std::fmt::Display for PhotoId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Meta {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) taken: Option<i64>,
    pub(crate) modified: i64,
    pub(crate) bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shot: Option<crate::exif::Shot>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct FileStamp {
    pub(crate) modified: i64,
    pub(crate) bytes: u64,
}

impl Meta {
    pub(crate) fn stamp(&self) -> FileStamp {
        FileStamp {
            modified: self.modified,
            bytes: self.bytes,
        }
    }

    pub(crate) fn when(&self) -> Option<i64> {
        self.taken.or((self.modified > 0).then_some(self.modified))
    }

    pub(crate) fn camera(&self) -> Option<String> {
        let s = self.shot.as_ref()?;
        match (&s.make, &s.model) {
            (Some(make), Some(model)) if model.starts_with(make.as_str()) => Some(model.clone()),
            (Some(make), Some(model)) => Some(format!("{make} {model}")),
            (None, Some(m)) | (Some(m), None) => Some(m.clone()),
            (None, None) => None,
        }
    }

    pub(crate) fn exposure(&self) -> Option<String> {
        let s = self.shot.as_ref()?;
        let mut parts = Vec::new();
        if let Some((n, d)) = s.exposure {
            parts.push(if n >= d {
                format!("{} s", (n as f32 / d as f32 * 10.0).round() / 10.0)
            } else {
                format!("1/{} s", (d as f32 / n.max(1) as f32).round())
            });
        }
        if let Some(f) = s.f_number {
            parts.push(format!("f/{}", (f * 10.0).round() / 10.0));
        }
        if let Some(iso) = s.iso {
            parts.push(format!("ISO {iso}"));
        }
        if let Some(mm) = s.focal_mm {
            parts.push(format!("{} mm", mm.round()));
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct LibraryRevision(u64);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum WriterJob {
    Library,
    RemovePhotoFiles(PhotoId),
    Record(SourceId),
    Thumb(PhotoId),
    OutdatedThumbs(PhotoId),
    Upright,
    Sweep,
    RemovedCopies,
    #[cfg(test)]
    HeldByATest,
}

impl WriterJob {
    fn is_cleanup(&self) -> bool {
        match self {
            Self::RemovePhotoFiles(_) | Self::Upright | Self::Sweep | Self::RemovedCopies => true,
            Self::Library | Self::Record(_) | Self::Thumb(_) | Self::OutdatedThumbs(_) => false,
            #[cfg(test)]
            Self::HeldByATest => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Photo {
    pub(crate) id: PhotoId,
    pub(crate) uri: String,
    pub(crate) name: String,
    pub(crate) added: i64,
    #[serde(default)]
    pub(crate) source: Option<String>,
    #[serde(default)]
    pub(crate) edited: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) opened_as: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) aspect: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) meta: Option<Meta>,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub(crate) tags: BTreeSet<TagId>,
}

pub(crate) const PHOTOS_PLACED_TOGETHER: usize = 64;
const META_READ_SAVED_TOGETHER: usize = 256;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MetaToRead {
    pub(crate) id: PhotoId,
    pub(crate) uri: String,
    pub(crate) cached: Option<Meta>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum OncePlaced {
    Nothing,
    SayImportedIfNoneSkipped {
        asked: usize,
    },
    SayAddedFrom {
        folder: String,
    },
    SelectAndFocus {
        uris: Vec<String>,
        unless_changed_since: crate::library_ui::SelectionMade,
    },
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PlacedImport {
    pub(crate) added: Vec<PhotoId>,
    pub(crate) then: OncePlaced,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Placing {
    Together,
    PieceByPieceInOrder,
}

impl Placing {
    fn of(import: &[PhotoId]) -> Self {
        if import.len() <= PHOTOS_PLACED_TOGETHER {
            Self::Together
        } else {
            Self::PieceByPieceInOrder
        }
    }
}

#[derive(Default)]
struct HeldUntilTheirImportIsRead {
    photos: HashSet<PhotoId>,
    imports: Vec<HeldImport>,
    placed: Vec<PlacedImport>,
    newly_placed: Vec<PhotoId>,
}

struct HeldImport {
    placing: Placing,
    added: Vec<PhotoId>,
    still_held: std::collections::VecDeque<PhotoId>,
    unread: HashSet<PhotoId>,
    then: OncePlaced,
}

impl HeldImport {
    fn release_together_once_read(
        &mut self,
        photos: &mut HashSet<PhotoId>,
        newly_placed: &mut Vec<PhotoId>,
    ) -> bool {
        match self.placing {
            Placing::Together if self.unread.is_empty() => {
                self.release(self.still_held.len(), photos, newly_placed)
            }
            Placing::Together | Placing::PieceByPieceInOrder => false,
        }
    }

    fn release_pieces_read(
        &mut self,
        photos: &mut HashSet<PhotoId>,
        newly_placed: &mut Vec<PhotoId>,
    ) -> bool {
        match self.placing {
            Placing::PieceByPieceInOrder => self.release(self.pieces_read(), photos, newly_placed),
            Placing::Together => false,
        }
    }

    fn pieces_read(&self) -> usize {
        self.still_held
            .iter()
            .take_while(|p| !self.unread.contains(p))
            .count()
    }

    fn release(
        &mut self,
        first: usize,
        photos: &mut HashSet<PhotoId>,
        newly_placed: &mut Vec<PhotoId>,
    ) -> bool {
        for p in self.still_held.drain(..first) {
            photos.remove(&p);
            newly_placed.push(p);
        }
        first > 0
    }
}

impl HeldUntilTheirImportIsRead {
    fn hold(&mut self, added: Vec<PhotoId>, then: OncePlaced) {
        if added.is_empty() {
            self.placed.push(PlacedImport { added, then });
            return;
        }
        self.photos.extend(added.iter().copied());
        self.imports.push(HeldImport {
            placing: Placing::of(&added),
            still_held: added.iter().copied().collect(),
            unread: added.iter().copied().collect(),
            added,
            then,
        });
    }

    fn read_or_gone(&mut self, id: PhotoId) -> bool {
        if !self.photos.contains(&id) {
            return false;
        }
        let mut released = false;
        for import in &mut self.imports {
            if import.unread.remove(&id) {
                released |=
                    import.release_together_once_read(&mut self.photos, &mut self.newly_placed);
            }
        }
        self.move_out_what_is_placed();
        released
    }

    fn has_pieces_read(&self) -> bool {
        self.imports.iter().any(|import| {
            import.placing == Placing::PieceByPieceInOrder && import.pieces_read() > 0
        })
    }

    fn release_pieces_read(&mut self) -> bool {
        let mut released = false;
        for import in &mut self.imports {
            released |= import.release_pieces_read(&mut self.photos, &mut self.newly_placed);
        }
        self.move_out_what_is_placed();
        released
    }

    fn move_out_what_is_placed(&mut self) {
        let (done, held): (Vec<_>, Vec<_>) = std::mem::take(&mut self.imports)
            .into_iter()
            .partition(|import| import.still_held.is_empty());
        self.imports = held;
        self.placed
            .extend(done.into_iter().map(|import| PlacedImport {
                added: import.added,
                then: import.then,
            }));
    }

    fn unread_together_imports_first(&self) -> impl Iterator<Item = PhotoId> + '_ {
        let placing_by = |placing| {
            self.imports
                .iter()
                .filter(move |import| import.placing == placing)
        };
        placing_by(Placing::Together)
            .chain(placing_by(Placing::PieceByPieceInOrder))
            .flat_map(|import| import.added.iter().filter(|p| import.unread.contains(p)))
            .copied()
    }
}

const ASPECT_ASSUMED_UNTIL_READ: f32 = 1.0;

impl Photo {
    pub(crate) fn aspect_or_assumed(&self) -> f32 {
        self.aspect.unwrap_or(ASPECT_ASSUMED_UNTIL_READ)
    }

    pub(crate) fn aspect_within(&self, shown: &std::ops::RangeInclusive<f32>) -> f32 {
        self.aspect_or_assumed().clamp(*shown.start(), *shown.end())
    }
}

#[derive(Serialize, Deserialize)]
struct LibraryFile {
    version: u32,
    next_id: PhotoId,
    photos: Arc<Vec<Photo>>,
    #[serde(default, skip_serializing_if = "Tags::is_empty")]
    tags: Tags,
    #[serde(
        default,
        rename = "removed",
        skip_serializing_if = "no_photo_is_set_aside"
    )]
    set_aside: Arc<Vec<Photo>>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    other_copies_may_be_of_a_lost_library: bool,
}

impl LibraryFile {
    fn start_over_in(dir: &Path) -> Self {
        let thumbs_of_a_lost_library = dir.join(THUMBS_DIR);
        if let Err(e) = std::fs::remove_dir_all(&thumbs_of_a_lost_library)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            eprintln!("prism: can't delete the thumbnails of a lost library: {e}");
        }
        let copies = cleanup::entries(&dir.join(COPIED_ORIGINALS_DIR));
        Self {
            other_copies_may_be_of_a_lost_library: copies.is_none_or(|c| !c.is_empty()),
            ..Self::empty()
        }
    }

    fn empty() -> Self {
        Self {
            version: LIBRARY_VERSION,
            next_id: PhotoId(1),
            photos: Arc::default(),
            tags: Tags::default(),
            set_aside: Arc::default(),
            other_copies_may_be_of_a_lost_library: false,
        }
    }
}

fn no_photo_is_set_aside(set_aside: &Arc<Vec<Photo>>) -> bool {
    set_aside.is_empty()
}

#[derive(Debug, PartialEq)]
pub(crate) enum Written {
    Library,
    Record { queued_by: Option<SessionSave> },
    RecordWriteFailed { why: String },
    RecordRemovalFailed { why: String },
    RecordOfARemovedPhotoSkipped,
    RecordRemoved,
    RecordKeptUntilTheLibraryIsSaved,
    Thumb,
    Cleanup,
    CleanupGoesOn,
    Upright,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct DevelopedWith {
    pub(crate) engine: EngineEpoch,
    pub(crate) raw_defaults: RawDefaults,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ThumbPicture {
    #[default]
    MaybeNotTheDevelop,
    WholeDevelop(DevelopedWith),
}

#[derive(Clone, Copy, Default)]
struct ThumbsOfAPhoto {
    generation: u64,
    files_are_outdated: bool,
    files_show: ThumbPicture,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum OtherSizes {
    Kept,
    Removed,
}

type ThumbsByPhoto = HashMap<PhotoId, ThumbsOfAPhoto>;

#[derive(Clone, Default)]
struct LiveThumbs {
    by_photo: Arc<Mutex<ThumbsByPhoto>>,
    one_worker_at_the_files: Arc<Mutex<()>>,
}

impl LiveThumbs {
    fn now(&self) -> MutexGuard<'_, ThumbsByPhoto> {
        poison::lock(&self.by_photo)
    }

    fn on_a_worker_changing_the_files(&self) -> MutexGuard<'_, ()> {
        poison::lock(&self.one_worker_at_the_files)
    }

    fn holds(&self, id: PhotoId) -> bool {
        self.now().contains_key(&id)
    }

    fn of_generation(&self, id: PhotoId, generation: u64) -> Option<ThumbsOfAPhoto> {
        self.now()
            .get(&id)
            .copied()
            .filter(|thumbs| thumbs.generation == generation)
    }

    fn files_are_outdated(&self, id: PhotoId) -> bool {
        self.now()
            .get(&id)
            .is_some_and(|thumbs| thumbs.files_are_outdated)
    }

    fn files_were_written(&self, id: PhotoId, generation: u64, picture: Option<ThumbPicture>) {
        if let Some(thumbs) = self
            .now()
            .get_mut(&id)
            .filter(|thumbs| thumbs.generation == generation)
        {
            thumbs.files_are_outdated = false;
            if let Some(picture) = picture {
                thumbs.files_show = picture;
            }
        }
    }

    fn files_show_the_develop(&self, id: PhotoId, with: DevelopedWith) -> bool {
        self.now().get(&id).is_some_and(|thumbs| {
            !thumbs.files_are_outdated && thumbs.files_show == ThumbPicture::WholeDevelop(with)
        })
    }

    fn forget_that_files_show_the_develop(&self, id: PhotoId) {
        if let Some(thumbs) = self.now().get_mut(&id) {
            thumbs.files_show = ThumbPicture::MaybeNotTheDevelop;
        }
    }

    fn remove_the_files_if_outdated(&self, dir: &Path, id: PhotoId) {
        if !self.files_are_outdated(id) {
            return;
        }
        let _turn = self.on_a_worker_changing_the_files();
        if self.files_are_outdated(id) {
            for path in thumb_files(dir, id) {
                remove_file(&path);
            }
        }
    }
}

pub(crate) const RETRY_A_FAILED_SAVE_AFTER_SECS: f64 = 5.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SessionSave {
    pub(crate) photo: PhotoId,
    pub(crate) rev: ContentVersion,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum FailureCause {
    New,
    AlreadyReported,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum LibraryWrite {
    ARecord,
    ARemoval,
    TheLibrary,
}

struct FailedWrite {
    reported: HashSet<(LibraryWrite, String)>,
    retry_at: Option<f64>,
}

struct Queued {
    seq: u64,
    change: QueuedChange,
}

#[derive(Clone)]
enum QueuedChange {
    Save {
        rec: Arc<EditRecord>,
        queued_by: Option<SessionSave>,
    },
    Removal,
}

struct HeldSave<S: std::borrow::Borrow<LibraryStore>> {
    store: S,
    source: String,
    seq: u64,
}

impl<S: std::borrow::Borrow<LibraryStore>> HeldSave<S> {
    fn of(store: S, key: &SourceId, rec: &Arc<EditRecord>, queued_by: Option<SessionSave>) -> Self {
        let seq = store.borrow().hold(key, rec, queued_by);
        Self {
            store,
            source: key.0.clone(),
            seq,
        }
    }

    fn release_once_written_or_its_photo_removed(self) {
        self.store.borrow().release(&self.source, self.seq);
    }
}

pub(crate) struct LibraryStore {
    disk: Option<EditFiles>,
    not_on_disk_yet: Mutex<HashMap<String, Queued>>,
    seq: AtomicU64,
}

impl LibraryStore {
    fn new(disk: Option<EditFiles>) -> Self {
        Self {
            disk,
            not_on_disk_yet: Mutex::new(HashMap::new()),
            seq: AtomicU64::new(0),
        }
    }

    fn hold(&self, key: &SourceId, rec: &Arc<EditRecord>, queued_by: Option<SessionSave>) -> u64 {
        self.queue(
            key,
            QueuedChange::Save {
                rec: Arc::clone(rec),
                queued_by,
            },
        )
    }

    fn hold_the_removal(&self, key: &SourceId) -> u64 {
        self.queue(key, QueuedChange::Removal)
    }

    fn queue(&self, key: &SourceId, change: QueuedChange) -> u64 {
        let seq = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        poison::lock(&self.not_on_disk_yet).insert(key.0.clone(), Queued { seq, change });
        seq
    }

    fn held(&self) -> Vec<(SourceId, QueuedChange)> {
        poison::lock(&self.not_on_disk_yet)
            .iter()
            .map(|(key, q)| (SourceId(key.clone()), q.change.clone()))
            .collect()
    }

    fn holds_a_save(&self) -> bool {
        poison::lock(&self.not_on_disk_yet)
            .values()
            .any(|q| matches!(q.change, QueuedChange::Save { .. }))
    }

    fn release(&self, source: &str, seq: u64) {
        if self.disk.is_none() {
            return;
        }
        let mut pending = poison::lock(&self.not_on_disk_yet);
        if pending.get(source).is_some_and(|q| q.seq == seq) {
            pending.remove(source);
        }
    }

    fn held_removals(&self) -> Vec<SourceId> {
        poison::lock(&self.not_on_disk_yet)
            .iter()
            .filter(|(_, q)| matches!(q.change, QueuedChange::Removal))
            .map(|(key, _)| SourceId(key.clone()))
            .collect()
    }

    fn holds_unwritten(&self, key: &SourceId) -> bool {
        poison::lock(&self.not_on_disk_yet)
            .get(&key.0)
            .is_some_and(|q| matches!(q.change, QueuedChange::Save { .. }))
    }

    fn write(&self, key: &SourceId, rec: &EditRecord) -> Result<(), String> {
        let Some(disk) = &self.disk else {
            return Ok(());
        };
        disk.write(key, rec).map_err(|e| e.to_string())
    }

    fn queued_or_read<T>(
        &self,
        id: &SourceId,
        whole: impl FnOnce(SavedRecord) -> T,
        read: impl FnOnce(&EditFiles) -> Result<Option<T>, IoError>,
    ) -> Result<Option<T>, IoError> {
        match poison::lock(&self.not_on_disk_yet)
            .get(&id.0)
            .map(|q| &q.change)
        {
            Some(QueuedChange::Save { rec, .. }) => {
                return Ok(Some(whole(SavedRecord::current(EditRecord::clone(rec)))));
            }
            Some(QueuedChange::Removal) => return Ok(None),
            None => {}
        }
        self.disk.as_ref().map_or(Ok(None), read)
    }

    #[cfg(test)]
    fn save(&self, id: &SourceId, rec: &EditRecord) -> Result<(), String> {
        let held = HeldSave::of(self, id, &Arc::new(rec.clone()), None);
        self.write(id, rec)?;
        held.release_once_written_or_its_photo_removed();
        Ok(())
    }
}

impl SavedEditStore for LibraryStore {
    fn load(&self, id: &SourceId) -> Result<Option<SavedEdit>, IoError> {
        self.queued_or_read(id, SavedEdit::whole, |disk| disk.read(id))
    }

    fn load_without_masks(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        self.queued_or_read(id, |rec| rec, |disk| disk.read_without_masks(id))
    }
}

struct EntryStore {
    store: Arc<LibraryStore>,
    key: SourceId,
}

impl SavedEditStore for EntryStore {
    fn load(&self, _id: &SourceId) -> Result<Option<SavedEdit>, IoError> {
        self.store.load(&self.key)
    }

    fn load_without_masks(&self, _id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        self.store.load_without_masks(&self.key)
    }
}

#[derive(Clone)]
pub(crate) struct ThumbWriter {
    id: PhotoId,
    generation: u64,
    dir: Option<PathBuf>,
    live: LiveThumbs,
    disk_use: Arc<Mutex<ThumbDiskUse>>,
}

impl ThumbWriter {
    fn path(&self, bucket: u32) -> Option<PathBuf> {
        Some(thumb_file(
            self.dir.as_ref()?,
            self.id,
            ThumbFile::Bucket(bucket),
        ))
    }

    fn while_current(&self) -> Option<ThumbsOfAPhoto> {
        self.live.of_generation(self.id, self.generation)
    }

    pub(crate) fn write(&self, t: &crate::media::Thumb, bucket: u32) -> Result<(), String> {
        self.store(t, bucket, OtherSizes::Kept, None)
    }

    pub(crate) fn write_from_the_original(
        &self,
        t: &crate::media::Thumb,
        bucket: u32,
    ) -> Result<(), String> {
        let picture = Some(ThumbPicture::MaybeNotTheDevelop);
        self.store(t, bucket, OtherSizes::Kept, picture)
    }

    pub(crate) fn replace(
        &self,
        t: &crate::media::Thumb,
        bucket: u32,
        developed_with: DevelopedWith,
    ) -> Result<(), String> {
        let picture = Some(ThumbPicture::WholeDevelop(developed_with));
        self.store(t, bucket, OtherSizes::Removed, picture)
    }

    pub(crate) fn replace_at_its_own_size(
        &self,
        t: &crate::media::Thumb,
        picture: ThumbPicture,
    ) -> Result<(), String> {
        let bucket = thumb_bucket(t.width.max(t.height) as f32);
        self.store(t, bucket, OtherSizes::Removed, Some(picture))
    }

    fn store(
        &self,
        t: &crate::media::Thumb,
        bucket: u32,
        others: OtherSizes,
        picture: Option<ThumbPicture>,
    ) -> Result<(), String> {
        let (Some(dir), Some(path)) = (&self.dir, self.path(bucket)) else {
            return Ok(());
        };
        if self.while_current().is_none() {
            return Ok(());
        }
        let jpeg = encode_thumb(t.width, t.height, &t.rgba)?;
        let len = jpeg.len() as u64;
        let staged = StagedWrite::beside(&path, &jpeg, Durability::LeftToTheSystem)
            .map_err(|e| e.to_string())?;
        {
            let _turn = self.live.on_a_worker_changing_the_files();
            let Some(thumbs) = self.while_current() else {
                staged.discard();
                return Ok(());
            };
            if others == OtherSizes::Removed || thumbs.files_are_outdated {
                for p in thumb_files(dir, self.id) {
                    remove_file(&p);
                }
            } else {
                remove_file(&thumb_file(dir, self.id, ThumbFile::LegacySingle));
            }
            staged.put_in_place().map_err(|e| e.to_string())?;
            self.live
                .files_were_written(self.id, self.generation, picture);
        }
        let scan_the_folder = {
            let mut disk_use = poison::lock(&self.disk_use);
            disk_use.wrote(len, bucket > THUMB_BUCKETS[0]);
            disk_use.a_check_is_due() && disk_use.may_need_trimming(THUMB_DISK_CAP_BYTES)
        };
        if scan_the_folder {
            trim_thumbs(
                dir,
                THUMB_DISK_CAP_BYTES,
                THUMB_DISK_TRIMMED_TO_BYTES,
                &self.disk_use,
            );
        }
        Ok(())
    }

    pub(crate) fn files_are_outdated(&self) -> bool {
        self.live.files_are_outdated(self.id)
    }

    pub(crate) fn its_photo_is_unchanged_since(&self) -> bool {
        self.while_current().is_some()
    }

    pub(crate) fn read_at_least(&self, bucket: u32) -> Option<crate::media::Thumb> {
        if self.files_are_outdated() {
            return None;
        }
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

    pub(crate) fn read_below(&self, bucket: u32) -> Option<crate::media::Thumb> {
        let dir = self.dir.as_ref()?;
        let smaller = THUMB_BUCKETS.into_iter().rev().filter(|&b| b < bucket);
        let (width, height, rgba) = smaller
            .map(ThumbFile::Bucket)
            .chain([ThumbFile::LegacySingle])
            .find_map(|b| read_thumb(&thumb_file(dir, self.id, b)))?;
        Some(crate::media::Thumb {
            width,
            height,
            rgba,
        })
    }
}

#[derive(Clone, Copy)]
enum ThumbFile {
    Bucket(u32),
    LegacySingle,
}

fn thumb_file(dir: &Path, id: PhotoId, size: ThumbFile) -> PathBuf {
    match size {
        ThumbFile::Bucket(b) => dir.join(format!("{id}-{b}.jpg")),
        ThumbFile::LegacySingle => dir.join(format!("{id}.jpg")),
    }
}

const A_THUMB_STAYS_RECENTLY_USED_FOR: std::time::Duration =
    std::time::Duration::from_secs(60 * 60);

fn read_used(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let t = read_thumb(path)?;
    let now = std::time::SystemTime::now();
    let recently_used = std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|used| now.duration_since(used).ok())
        .is_some_and(|since| since < A_THUMB_STAYS_RECENTLY_USED_FOR);
    if !recently_used && let Ok(f) = std::fs::File::options().write(true).open(path) {
        let _ = f.set_modified(now);
    }
    Some(t)
}

struct ThumbOnDisk {
    used: std::time::SystemTime,
    len: u64,
    path: PathBuf,
    larger_than_the_smallest_bucket: bool,
}

impl ThumbOnDisk {
    fn of(e: &std::fs::DirEntry) -> Option<Self> {
        let meta = e.metadata().ok()?;
        let name = e.file_name().to_string_lossy().into_owned();
        let bucket = name
            .strip_suffix(".jpg")
            .and_then(|n| n.split_once('-'))
            .and_then(|(_, b)| b.parse::<u32>().ok());
        Some(Self {
            used: meta.modified().unwrap_or(std::time::UNIX_EPOCH),
            len: meta.len(),
            path: e.path(),
            larger_than_the_smallest_bucket: bucket.is_some_and(|b| b > THUMB_BUCKETS[0]),
        })
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct ThumbBytes {
    all: u64,
    trimmable: u64,
}

impl ThumbBytes {
    fn add(&mut self, len: u64, larger_than_the_smallest_bucket: bool) {
        self.all += len;
        if larger_than_the_smallest_bucket {
            self.trimmable += len;
        }
    }

    fn since(self, earlier: Self) -> Self {
        Self {
            all: self.all - earlier.all,
            trimmable: self.trimmable - earlier.trimmable,
        }
    }

    fn plus(self, more: Self) -> Self {
        Self {
            all: self.all + more.all,
            trimmable: self.trimmable + more.trimmable,
        }
    }
}

#[derive(Clone, Copy)]
struct ScannedFolder {
    left: ThumbBytes,
    written_before_it: ThumbBytes,
}

#[derive(Default)]
struct ThumbDiskUse {
    writes: usize,
    written: ThumbBytes,
    last_scan: Option<ScannedFolder>,
}

impl ThumbDiskUse {
    fn wrote(&mut self, len: u64, larger_than_the_smallest_bucket: bool) {
        self.writes += 1;
        self.written.add(len, larger_than_the_smallest_bucket);
    }

    fn a_check_is_due(&self) -> bool {
        self.writes.is_multiple_of(THUMB_WRITES_PER_DISK_CHECK)
    }

    fn at_most(&self) -> Option<ThumbBytes> {
        self.last_scan
            .map(|scan| scan.left.plus(self.written.since(scan.written_before_it)))
    }

    fn may_need_trimming(&self, cap: u64) -> bool {
        self.at_most()
            .is_none_or(|held| held.all > cap && held.trimmable > 0)
    }

    fn scanned(&mut self, left: ThumbBytes, written_before_it: ThumbBytes) {
        self.last_scan = Some(ScannedFolder {
            left,
            written_before_it,
        });
    }
}

struct Trim {
    paths: Vec<PathBuf>,
    left: ThumbBytes,
}

fn thumbs_to_trim(thumbs: Vec<ThumbOnDisk>, cap: u64, trimmed_to: u64) -> Trim {
    let mut left = ThumbBytes::default();
    for t in &thumbs {
        left.add(t.len, t.larger_than_the_smallest_bucket);
    }
    let mut large: Vec<ThumbOnDisk> = thumbs
        .into_iter()
        .filter(|t| t.larger_than_the_smallest_bucket)
        .collect();
    large.sort_by(|a, b| (a.used, a.len, &a.path).cmp(&(b.used, b.len, &b.path)));
    let goal = match left.all > cap {
        true => trimmed_to,
        false => cap,
    };
    let mut paths = Vec::new();
    for t in large {
        if left.all <= goal {
            break;
        }
        left.all -= t.len;
        left.trimmable -= t.len;
        paths.push(t.path);
    }
    Trim { paths, left }
}

fn trim_thumbs(dir: &Path, cap: u64, trimmed_to: u64, disk_use: &Mutex<ThumbDiskUse>) {
    let written_before = poison::lock(disk_use).written;
    crate::test_seam::note(crate::test_seam::Seen::ThumbFolderScanned);
    let Some(files) = cleanup::entries(dir) else {
        return;
    };
    let thumbs = files.iter().filter_map(ThumbOnDisk::of).collect();
    let trim = thumbs_to_trim(thumbs, cap, trimmed_to);
    poison::lock(disk_use).scanned(trim.left, written_before);
    for path in trim.paths {
        remove_file(&path);
    }
}

impl Plan {
    fn then_trim_thumbs(
        &mut self,
        dir: PathBuf,
        cap: u64,
        trimmed_to: u64,
        disk_use: Arc<Mutex<ThumbDiskUse>>,
    ) {
        self.then(move |plan| {
            let written_before = poison::lock(&disk_use).written;
            let Some(files) = cleanup::entries(&dir) else {
                return;
            };
            let seen = Arc::new(Mutex::new(Vec::new()));
            let tally = seen.clone();
            plan.then_for_each(files, move |e| {
                poison::lock(&tally).extend(ThumbOnDisk::of(&e))
            });
            plan.then(move |plan| {
                let seen = std::mem::take(&mut *poison::lock(&seen));
                let trim = thumbs_to_trim(seen, cap, trimmed_to);
                poison::lock(&disk_use).scanned(trim.left, written_before);
                plan.then_remove_each(trim.paths);
            });
        });
    }
}

fn mark(path: &Path, what: &str) {
    if let Err(e) = write_atomic(path, b"", Durability::SyncedToDisk) {
        eprintln!("prism: can't mark {what}: {e}");
    }
}

pub(crate) struct PickThumb {
    path: PathBuf,
    written: Arc<AtomicUsize>,
}

impl PickThumb {
    pub(crate) fn read(&self) -> Option<crate::media::Thumb> {
        let (width, height, rgba) = read_used(&self.path)?;
        Some(crate::media::Thumb {
            width,
            height,
            rgba,
        })
    }

    pub(crate) fn keep(&self, t: &crate::media::Thumb) {
        let a_jpeg_would_lose_its_transparency =
            t.rgba.as_chunks::<4>().0.iter().any(|p| p[3] != u8::MAX);
        if a_jpeg_would_lose_its_transparency {
            return;
        }
        if let Err(e) = write_thumb(&self.path, t.width, t.height, &t.rgba) {
            eprintln!("prism: can't keep a picker thumbnail: {e}");
            return;
        }
        let written = self.written.fetch_add(1, Ordering::Relaxed) + 1;
        if written.is_multiple_of(PICKS_WRITTEN_PER_COUNT_CHECK)
            && let Some(dir) = self.path.parent()
        {
            for path in picks_beyond(dir, MAX_PICKER_THUMBS_CACHED) {
                remove_file(&path);
            }
        }
    }
}

fn picks_beyond(dir: &Path, limit: usize) -> Vec<PathBuf> {
    let picks = cleanup::entries(dir).unwrap_or_default();
    let surplus = picks.len().saturating_sub(limit);
    if surplus == 0 {
        return Vec::new();
    }
    let mut by_last_use: Vec<(std::time::SystemTime, PathBuf)> = picks
        .iter()
        .map(|e| {
            let used = e.metadata().and_then(|m| m.modified());
            (used.unwrap_or(std::time::UNIX_EPOCH), e.path())
        })
        .collect();
    by_last_use.sort();
    by_last_use
        .into_iter()
        .take(surplus)
        .map(|(_, path)| path)
        .collect()
}

fn thumb_files(dir: &Path, id: PhotoId) -> Vec<PathBuf> {
    THUMB_BUCKETS
        .into_iter()
        .map(ThumbFile::Bucket)
        .chain([ThumbFile::LegacySingle])
        .map(|b| thumb_file(dir, id, b))
        .collect()
}

fn thumb_file_id(name: &str) -> Option<PhotoId> {
    let stem = name.strip_suffix(".jpg")?;
    let id = match stem.split_once('-') {
        Some((id, b)) if THUMB_BUCKETS.iter().any(|x| x.to_string() == b) => id,
        Some(_) => return None,
        None => stem,
    };
    id.parse().ok().map(PhotoId)
}

pub(crate) struct Library {
    dir: Option<PathBuf>,
    next_id: PhotoId,
    photos: Arc<Vec<Photo>>,
    set_aside: Arc<Vec<Photo>>,
    tags: Tags,
    by_id: HashMap<PhotoId, usize>,
    by_uri: HashMap<String, PhotoId>,
    meta_to_read: std::collections::VecDeque<PhotoId>,
    meta_read_since_saved: usize,
    held: HeldUntilTheirImportIsRead,
    revision: LibraryRevision,
    store: Arc<LibraryStore>,
    live: LiveThumbs,
    thumb_disk_use: Arc<Mutex<ThumbDiskUse>>,
    picks_written: Arc<AtomicUsize>,
    writer: Jobs<WriterJob, Written>,
    copies_to_delete: Arc<Mutex<HashSet<PathBuf>>>,
    other_copies_may_be_of_a_lost_library: bool,
    saves_queued: AtomicU64,
    last_save_on_disk: Arc<AtomicU64>,
    failed_write: Option<FailedWrite>,
    upright: Arc<AtomicBool>,
    warning: Option<String>,
}

impl Library {
    pub(crate) fn load(app_dir: Option<&Path>, wake: &crate::jobs::AppWake) -> Self {
        let Some(app_dir) = app_dir else {
            return Self::new(wake, None, LibraryFile::empty(), None);
        };
        let dir = app_dir.join(LIBRARY_DIR);
        let path = dir.join(LIBRARY_FILE);
        match KeptFile::<LibraryFile>::read(&path) {
            KeptFile::Missing => {
                let file = LibraryFile::start_over_in(&dir);
                let lib = Self::new(wake, Some(dir), file, None);
                lib.clean_old_thumbs();
                lib
            }
            KeptFile::Read(mut f) if f.version <= LIBRARY_VERSION => {
                f.other_copies_may_be_of_a_lost_library |= an_earlier_one_was_set_aside(&path);
                let lib = Self::new(wake, Some(dir), f, None);
                lib.clean_old_thumbs();
                lib.sweep();
                lib
            }
            KeptFile::Read(f) => {
                eprintln!(
                    "prism: library.json is version {}, newer than this app's {LIBRARY_VERSION}; not touching it",
                    f.version
                );
                Self::new(
                    wake,
                    None,
                    LibraryFile::empty(),
                    Some(
                        "Your library was saved by a newer Prism. Update the app to see it; until then nothing is kept."
                            .into(),
                    ),
                )
            }
            KeptFile::Unread(unread) => {
                let warning = Some(unread.warning("library"));
                if !unread.a_new_one_may_take_its_place() {
                    return Self::new(wake, None, LibraryFile::empty(), warning);
                }
                let file = LibraryFile::start_over_in(&dir);
                Self::new(wake, Some(dir), file, warning)
            }
        }
    }

    fn new(
        wake: &crate::jobs::AppWake,
        dir: Option<PathBuf>,
        file: LibraryFile,
        warning: Option<String>,
    ) -> Self {
        let next_id = file.next_id.max(
            file.photos
                .iter()
                .chain(file.set_aside.iter())
                .map(|p| p.id.next())
                .max()
                .unwrap_or(PhotoId(1)),
        );
        let disk = dir.as_ref().map(|d| EditFiles::in_dir(d.join(EDITS_DIR)));
        let mut lib = Self {
            dir,
            next_id,
            photos: file.photos,
            set_aside: file.set_aside,
            tags: file.tags,
            by_id: HashMap::new(),
            by_uri: HashMap::new(),
            meta_to_read: std::collections::VecDeque::new(),
            meta_read_since_saved: 0,
            held: HeldUntilTheirImportIsRead::default(),
            revision: LibraryRevision::default(),
            store: Arc::new(LibraryStore::new(disk)),
            live: LiveThumbs::default(),
            thumb_disk_use: Arc::default(),
            picks_written: Arc::default(),
            writer: wake.pool(
                "prism-library-writer",
                ONE_WRITER_LANDS_RECORDS_IN_THE_ORDER_QUEUED,
            ),
            copies_to_delete: Arc::default(),
            other_copies_may_be_of_a_lost_library: file.other_copies_may_be_of_a_lost_library,
            saves_queued: AtomicU64::new(0),
            last_save_on_disk: Arc::default(),
            failed_write: None,
            upright: Arc::new(AtomicBool::new(true)),
            warning,
        };
        lib.reindex();
        lib.meta_to_read = lib.photos.iter().map(|p| p.id).collect();
        lib
    }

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
        let known: HashSet<PhotoId> = self
            .photos
            .iter()
            .chain(self.set_aside.iter())
            .map(|p| p.id)
            .collect();
        let mut live = self.live.now();
        live.retain(|id, _| known.contains(id));
        for id in known {
            live.entry(id).or_default();
        }
    }

    pub(crate) fn revision(&self) -> LibraryRevision {
        self.revision
    }

    fn photos_changed(&mut self) {
        self.revision.0 += 1;
    }

    fn photos_mut(&mut self) -> &mut Vec<Photo> {
        Arc::make_mut(&mut self.photos)
    }

    pub(crate) fn meta(&self, id: PhotoId) -> Option<&Meta> {
        self.get(id)?.meta.as_ref()
    }

    #[cfg(test)]
    pub(crate) fn read_all_meta_again(&mut self) {
        self.meta_to_read = self.photos.iter().map(|p| p.id).collect();
    }

    pub(crate) fn has_meta_to_read(&self) -> bool {
        !self.meta_to_read.is_empty()
    }

    pub(crate) fn take_meta_to_read(&mut self, at_most: usize) -> Vec<MetaToRead> {
        let mut out = Vec::new();
        while out.len() < at_most
            && let Some(id) = self.meta_to_read.pop_front()
        {
            out.extend(self.get(id).map(|p| MetaToRead {
                id,
                uri: p.uri.clone(),
                cached: p.meta.clone(),
            }));
        }
        out
    }

    pub(crate) fn set_meta(&mut self, id: PhotoId, meta: Meta) {
        let Some(&at) = self.by_id.get(&id) else {
            return;
        };
        if self.photos[at].meta.as_ref() == Some(&meta) {
            return;
        }
        self.photos_mut()[at].meta = Some(meta);
        self.meta_read_since_saved += 1;
        self.photos_changed();
    }

    pub(crate) fn save_meta_read(&mut self, reading_settled: bool) {
        let due = match reading_settled {
            true => self.meta_read_since_saved > 0,
            false => self.meta_read_since_saved >= META_READ_SAVED_TOGETHER,
        };
        if due {
            self.meta_read_since_saved = 0;
            self.save();
        }
    }

    pub(crate) fn photos_placed_or_held(&self) -> &[Photo] {
        &self.photos
    }

    pub(crate) fn placed(&self) -> impl Iterator<Item = &Photo> {
        self.photos.iter().filter(|p| !self.is_held(p.id))
    }

    pub(crate) fn held(&self) -> impl Iterator<Item = &Photo> {
        self.photos.iter().filter(|p| self.is_held(p.id))
    }

    pub(crate) fn take_placed_imports(&mut self) -> Vec<PlacedImport> {
        std::mem::take(&mut self.held.placed)
    }

    pub(crate) fn take_newly_placed(&mut self) -> Vec<PhotoId> {
        std::mem::take(&mut self.held.newly_placed)
    }

    pub(crate) fn get(&self, id: PhotoId) -> Option<&Photo> {
        self.by_id.get(&id).map(|&i| &self.photos[i])
    }

    pub(crate) fn id_of(&self, uri: &str) -> Option<PhotoId> {
        self.by_uri.get(uri).copied()
    }

    pub(crate) fn contains_uri(&self, uri: &str) -> bool {
        self.by_uri.contains_key(uri)
    }

    #[cfg(test)]
    pub(crate) fn store(&self) -> Arc<dyn SavedEditStore> {
        self.store.clone()
    }

    pub(crate) fn originals_dir(&self) -> Option<PathBuf> {
        self.dir.as_ref().map(|d| d.join(COPIED_ORIGINALS_DIR))
    }

    pub(crate) fn copy_name(uri: &str) -> Option<&str> {
        uri.strip_prefix(COPY_SCHEME)
            .filter(|n| !n.is_empty() && !n.contains(['/', '\\']) && *n != ".." && *n != ".")
    }

    #[cfg(test)]
    pub(crate) fn thumb_path(&self, id: PhotoId, bucket: u32) -> Option<PathBuf> {
        Some(thumb_file(
            &self.dir.as_ref()?.join(THUMBS_DIR),
            id,
            ThumbFile::Bucket(bucket),
        ))
    }

    pub(crate) fn has_thumb(&self, id: PhotoId) -> bool {
        self.dir.as_ref().is_some_and(|dir| {
            thumb_files(&dir.join(THUMBS_DIR), id)
                .iter()
                .any(|p| p.exists())
        })
    }

    pub(crate) fn has_thumb_of_the_develop(&self, id: PhotoId, with: DevelopedWith) -> bool {
        self.live.files_show_the_develop(id, with) && self.has_thumb(id)
    }

    pub(crate) fn thumb_writer(&self, id: PhotoId) -> ThumbWriter {
        ThumbWriter {
            id,
            generation: self
                .live
                .now()
                .get(&id)
                .map_or(0, |thumbs| thumbs.generation),
            dir: self.dir.as_ref().map(|d| d.join(THUMBS_DIR)),
            live: self.live.clone(),
            disk_use: self.thumb_disk_use.clone(),
        }
    }

    pub(crate) fn renew_thumbs(&self, id: PhotoId) -> ThumbWriter {
        if let Some(thumbs) = self.live.now().get_mut(&id) {
            thumbs.generation += 1;
            thumbs.files_are_outdated = true;
            thumbs.files_show = ThumbPicture::MaybeNotTheDevelop;
        }
        self.thumb_writer(id)
    }

    pub(crate) fn write_the_thumb_if_outdated(
        &self,
        id: PhotoId,
        picture: ThumbPicture,
        make: impl FnOnce() -> Result<crate::media::Thumb, String> + Send + 'static,
    ) {
        let writer = self.thumb_writer(id);
        if !writer.files_are_outdated() {
            return;
        }
        self.queue_write(
            WriterJob::Thumb(id),
            Box::new(move || {
                let written =
                    make().and_then(|thumb| writer.replace_at_its_own_size(&thumb, picture));
                if let Err(e) = written {
                    eprintln!("prism: can't keep a thumbnail: {e}");
                }
                Ok(Written::Thumb)
            }),
        );
    }

    pub(crate) fn pick_thumb(&self, uri: &str, modified: i64, bucket: u32) -> Option<PickThumb> {
        Some(PickThumb {
            path: self.pick_thumb_path(uri, modified, bucket)?,
            written: self.picks_written.clone(),
        })
    }

    pub(crate) fn pick_thumb_path(&self, uri: &str, modified: i64, bucket: u32) -> Option<PathBuf> {
        let key = prism_core::util::hash_bytes(format!("{modified}:{bucket}:{uri}").as_bytes());
        self.dir.as_ref().map(|d| {
            d.join(PICKER_DECODED_THUMBS_DIR)
                .join(format!("{key:016x}.jpg"))
        })
    }

    pub(crate) fn import(
        &mut self,
        photos: &[(String, String)],
        now: i64,
        then: OncePlaced,
    ) -> Vec<PhotoId> {
        let mut ids = Vec::new();
        let mut added = Vec::new();
        let mut seen = HashSet::new();
        let set_aside = self.uris_set_aside();
        for (uri, name) in photos {
            if set_aside.contains(uri) {
                continue;
            }
            if self.contains_uri(uri) || !seen.insert(uri.as_str()) {
                continue;
            }
            let id = self.next_id;
            self.next_id = id.next();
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
                meta: None,
                tags: BTreeSet::new(),
            });
        }
        if added.is_empty() {
            self.held.hold(ids.clone(), then);
            return ids;
        }
        self.photos_mut().splice(0..0, added);
        self.held.hold(ids.clone(), then);
        for &id in ids.iter().rev() {
            self.meta_to_read.push_front(id);
        }
        self.reindex();
        self.photos_changed();
        self.save();
        ids
    }

    #[cfg(test)]
    pub(crate) fn remove(&mut self, id: PhotoId) {
        self.remove_many(&[id]);
    }

    pub(crate) fn remove_many(&mut self, ids: &[PhotoId]) {
        let doomed: HashSet<PhotoId> = ids
            .iter()
            .copied()
            .filter(|id| self.by_id.contains_key(id))
            .collect();
        let Some(&first) = ids.iter().find(|id| doomed.contains(id)) else {
            return;
        };
        let removed: Vec<Photo> = self
            .photos_mut()
            .extract_if(.., |p| doomed.contains(&p.id))
            .collect();
        self.reindex();
        for photo in &removed {
            self.held.read_or_gone(photo.id);
        }
        self.photos_changed();
        self.hold_the_removal_of_records_nothing_uses_any_more(&removed);
        self.hold_the_removal_of_the_copies_of(&removed);
        self.save();
        self.remove_the_thumbs_of(first, &removed);
    }

    fn hold_the_removal_of_records_nothing_uses_any_more(&self, removed: &[Photo]) {
        let mut unused: HashSet<&str> =
            removed.iter().filter_map(|p| p.source.as_deref()).collect();
        let kept = self.photos.iter().chain(self.set_aside.iter());
        for source in kept.filter_map(|p| p.source.as_deref()) {
            unused.remove(source);
        }
        for source in unused {
            self.store.hold_the_removal(&SourceId(source.to_string()));
        }
    }

    fn hold_the_removal_of_the_copies_of(&self, removed: &[Photo]) {
        let Some(originals_dir) = self.originals_dir() else {
            return;
        };
        let copies = removed
            .iter()
            .filter_map(|photo| Self::copy_name(&photo.uri))
            .map(|name| originals_dir.join(name));
        poison::lock(&self.copies_to_delete).extend(copies);
    }

    fn delete_the_removed_copies_after_the_last_queued_save(&self) {
        let held: Vec<PathBuf> = poison::lock(&self.copies_to_delete)
            .iter()
            .cloned()
            .collect();
        if held.is_empty() {
            return;
        }
        let needed_save = self.saves_queued.load(Ordering::SeqCst);
        let last_save_on_disk = self.last_save_on_disk.clone();
        let (live, still_held) = (self.live.clone(), self.copies_to_delete.clone());
        let mut plan = Plan::default();
        plan.then_for_each(held, move |path| {
            if last_save_on_disk.load(Ordering::SeqCst) < needed_save {
                return;
            }
            let _turn = live.on_a_worker_changing_the_files();
            remove_file(&path);
            poison::lock(&still_held).remove(&path);
        });
        self.queue_cleanup(
            WriterJob::RemovedCopies,
            Cleanup::new(plan, Written::Cleanup),
        );
    }

    fn remove_the_thumbs_of(&self, first_removed: PhotoId, removed: &[Photo]) {
        let Some(thumbs_dir) = self.dir.as_ref().map(|d| d.join(THUMBS_DIR)) else {
            return;
        };
        let files: Vec<PathBuf> = removed
            .iter()
            .flat_map(|photo| thumb_files(&thumbs_dir, photo.id))
            .collect();
        let live = self.live.clone();
        let mut plan = Plan::default();
        plan.then_for_each(files, move |path| {
            let _turn = live.on_a_worker_changing_the_files();
            remove_file(&path);
        });
        self.queue_cleanup(
            WriterJob::RemovePhotoFiles(first_removed),
            Cleanup::new(plan, Written::Cleanup),
        );
    }

    #[cfg(test)]
    pub(crate) fn reset_edits(&mut self, id: PhotoId) -> Vec<PhotoId> {
        self.reset_edits_many(&[id])
    }

    pub(crate) fn reset_edits_many(&mut self, ids: &[PhotoId]) -> Vec<PhotoId> {
        let asked: HashSet<&str> = ids
            .iter()
            .filter_map(|&id| self.get(id).and_then(Self::record_of))
            .collect();
        let edited: HashSet<String> = self
            .photos
            .iter()
            .filter(|p| p.edited)
            .filter_map(Self::record_of)
            .filter(|key| asked.contains(key))
            .map(str::to_string)
            .collect();
        if edited.is_empty() {
            return Vec::new();
        }
        let sharing: Vec<usize> = (0..self.photos.len())
            .filter(|&i| Self::record_of(&self.photos[i]).is_some_and(|key| edited.contains(key)))
            .collect();
        for &i in &sharing {
            self.photos_mut()[i].edited = false;
        }
        let sharing_and_set_aside =
            |p: &Photo| p.edited && Self::record_of(p).is_some_and(|key| edited.contains(key));
        if self.set_aside.iter().any(sharing_and_set_aside) {
            for p in Arc::make_mut(&mut self.set_aside) {
                p.edited &= !sharing_and_set_aside(p);
            }
        }
        self.photos_changed();
        for key in edited {
            self.store.hold_the_removal(&SourceId(key));
        }
        self.save();
        sharing.iter().map(|&i| self.photos[i].id).collect()
    }

    pub(crate) fn outdate_thumbs(&self, ids: &[PhotoId]) {
        let (Some(&first), Some(dir)) = (ids.first(), &self.dir) else {
            return;
        };
        for &id in ids {
            self.renew_thumbs(id);
        }
        let (live, dir, ids) = (self.live.clone(), dir.join(THUMBS_DIR), ids.to_vec());
        self.queue_write(
            WriterJob::OutdatedThumbs(first),
            Box::new(move || {
                for id in ids {
                    live.remove_the_files_if_outdated(&dir, id);
                }
                Ok(Written::Thumb)
            }),
        );
    }

    fn remove_the_record_after_the_last_queued_save(&self, key: SourceId) {
        let seq = self.store.hold_the_removal(&key);
        if self.store.disk.is_none() {
            return;
        }
        let store = self.store.clone();
        let needed_save = self.saves_queued.load(Ordering::SeqCst);
        let last_save_on_disk = self.last_save_on_disk.clone();
        let job = WriterJob::Record(key.clone());
        self.writer.with_queue(|q| q.retain(|(k, _)| *k != job));
        self.queue_write(
            job,
            Box::new(move || {
                if last_save_on_disk.load(Ordering::SeqCst) < needed_save {
                    return Ok(Written::RecordKeptUntilTheLibraryIsSaved);
                }
                if let Some(disk) = &store.disk
                    && let Err(e) = disk.remove(&key)
                {
                    return Ok(Written::RecordRemovalFailed { why: e.to_string() });
                }
                store.release(&key.0, seq);
                Ok(Written::RecordRemoved)
            }),
        );
    }

    pub(crate) fn record_of(p: &Photo) -> Option<&str> {
        p.source.as_deref().or(p.key.as_deref())
    }

    pub(crate) fn is_held(&self, id: PhotoId) -> bool {
        self.held.photos.contains(&id)
    }

    pub(crate) fn holds_any(&self) -> bool {
        !self.held.photos.is_empty()
    }

    pub(crate) fn held_count(&self) -> usize {
        self.held.photos.len()
    }

    pub(crate) fn held_with_aspect_unread(&self) -> impl Iterator<Item = PhotoId> + '_ {
        self.held.unread_together_imports_first()
    }

    #[must_use = "aspects that changed are to be saved"]
    pub(crate) fn place_with_aspects_read(&mut self, read: &[(PhotoId, Option<f32>)]) -> bool {
        let mut aspects_changed = false;
        let mut placed_aspects_changed = false;
        let mut released = false;
        for &(id, read) in read {
            released |= self.held.read_or_gone(id);
            let Some(&at) = self.by_id.get(&id) else {
                continue;
            };
            let Some(a) = read.filter(|a| a.is_finite() && *a > 0.0) else {
                continue;
            };
            let held = self.held.photos.contains(&id);
            let p = &mut self.photos_mut()[at];
            if p.aspect.is_none_or(|old| (a / old - 1.0).abs() > 0.01) {
                p.aspect = Some(a);
                aspects_changed = true;
                placed_aspects_changed |= !held;
            }
        }
        if placed_aspects_changed || released {
            self.photos_changed();
        }
        aspects_changed
    }

    pub(crate) fn has_pieces_read(&self) -> bool {
        self.held.has_pieces_read()
    }

    pub(crate) fn place_pieces_read(&mut self) {
        if self.held.release_pieces_read() {
            self.photos_changed();
        }
    }

    pub(crate) fn note_opened(&mut self, id: PhotoId, opened: &SourceId, edited: bool) -> bool {
        let Some(&at) = self.by_id.get(&id) else {
            return false;
        };
        let p = &mut self.photos_mut()[at];
        let before = (p.source.clone(), p.opened_as.clone(), p.edited);
        let source = p.source.get_or_insert_with(|| opened.0.clone()).clone();
        let last = p.opened_as.clone().unwrap_or_else(|| source.clone());
        p.opened_as = (opened.0 != source).then(|| opened.0.clone());
        p.edited = edited;
        let key_changed = p.key.as_deref() != Some(&opened.0);
        p.key = Some(opened.0.clone());
        if (p.source.clone(), p.opened_as.clone(), p.edited) != before || key_changed {
            self.photos_changed();
            self.save();
        }
        let other_bytes_than_last_time = last != opened.0;
        if other_bytes_than_last_time {
            self.live.forget_that_files_show_the_develop(id);
        }
        other_bytes_than_last_time
    }

    pub(crate) fn store_for(&self, id: PhotoId) -> Arc<dyn SavedEditStore> {
        match self.get(id).and_then(|p| p.source.clone()) {
            Some(key) => Arc::new(EntryStore {
                store: self.store.clone(),
                key: SourceId(key),
            }),
            None => self.store.clone(),
        }
    }

    fn record_key_of_a_photo_held(&self, photo: PhotoId, rec: &EditRecord) -> Option<SourceId> {
        let p = self.get(photo)?;
        Some(
            p.source
                .clone()
                .map_or_else(|| rec.source().id.clone(), SourceId),
        )
    }

    pub(crate) fn has_edits_not_on_disk(&self, photo: PhotoId, rec: &EditRecord) -> bool {
        self.record_key_of_a_photo_held(photo, rec)
            .is_some_and(|key| self.store.holds_unwritten(&key))
    }

    pub(crate) fn save_record(&self, photo: PhotoId, rec: &Arc<EditRecord>, rev: ContentVersion) {
        if let Some(key) = self.record_key_of_a_photo_held(photo, rec) {
            self.renew_thumbs(photo);
            self.queue_record_write(key, rec, Some(SessionSave { photo, rev }));
        }
    }

    fn queue_record_write(
        &self,
        key: SourceId,
        rec: &Arc<EditRecord>,
        queued_by: Option<SessionSave>,
    ) {
        let held = HeldSave::of(self.store.clone(), &key, rec, queued_by);
        let photos_of_these_bytes: Vec<PhotoId> = self
            .photos
            .iter()
            .filter(|p| Self::record_of(p) == Some(key.0.as_str()))
            .map(|p| p.id)
            .collect();
        let (live, rec) = (self.live.clone(), Arc::clone(rec));
        let thumbs_dir = self.dir.as_ref().map(|d| d.join(THUMBS_DIR));
        self.queue_write(
            WriterJob::Record(key.clone()),
            Box::new(move || {
                if queued_by.is_some_and(|by| !live.holds(by.photo)) {
                    held.release_once_written_or_its_photo_removed();
                    return Ok(Written::RecordOfARemovedPhotoSkipped);
                }
                if let Some(dir) = &thumbs_dir {
                    let saved_by = queued_by.map(|by| by.photo);
                    for photo in saved_by.into_iter().chain(photos_of_these_bytes) {
                        live.remove_the_files_if_outdated(dir, photo);
                    }
                }
                if let Err(why) = held.store.write(&key, &rec) {
                    return Ok(Written::RecordWriteFailed { why });
                }
                held.release_once_written_or_its_photo_removed();
                Ok(Written::Record { queued_by })
            }),
        );
    }

    pub(crate) fn record_write_failed(
        &mut self,
        write: LibraryWrite,
        why: String,
        clock: f64,
    ) -> FailureCause {
        let failed = self.failed_write.get_or_insert_with(|| FailedWrite {
            reported: HashSet::new(),
            retry_at: None,
        });
        failed.retry_at = Some(clock + RETRY_A_FAILED_SAVE_AFTER_SECS);
        let cause = match failed.reported.iter().any(|(_, told)| *told == why) {
            true => FailureCause::AlreadyReported,
            false => FailureCause::New,
        };
        failed.reported.insert((write, why));
        cause
    }

    pub(crate) fn record_write_landed(&mut self, write: LibraryWrite) {
        if self.store.holds_a_save() {
            return;
        }
        if !self.holds_removals() {
            self.failed_write = None;
        } else if let Some(failed) = &mut self.failed_write {
            failed.reported.retain(|&(failed, _)| failed != write);
        }
    }

    pub(crate) fn holds_removals(&self) -> bool {
        !self.store.held_removals().is_empty() || !poison::lock(&self.copies_to_delete).is_empty()
    }

    pub(crate) fn retry_records_not_on_disk(&mut self, clock: f64) -> Option<Duration> {
        let failed = self.failed_write.as_mut()?;
        let retry_at = failed.retry_at?;
        if clock < retry_at {
            return Some(Duration::from_secs_f64(retry_at - clock));
        }
        failed.retry_at = None;
        self.write_held_records_again();
        None
    }

    pub(crate) fn write_the_held_records_now(&mut self) {
        if let Some(failed) = &mut self.failed_write {
            failed.retry_at = None;
        }
        self.write_held_records_again();
    }

    pub(crate) fn wait_until_written(&self, deadline: std::time::Instant) -> bool {
        self.writer
            .wait_until_none_of(deadline, |job| !job.is_cleanup())
    }

    pub(crate) fn wait_until_cleaned_up(&self, deadline: std::time::Instant) -> bool {
        self.writer.wait_until_idle(deadline)
    }

    fn queue_write(&self, job: WriterJob, write: crate::jobs::Job<Written>) {
        assert!(
            !job.is_cleanup(),
            "a cleanup is queued as a Cleanup, in steps: {job:?}"
        );
        self.writer.push_ahead_of(job, write, WriterJob::is_cleanup);
    }

    fn queue_cleanup(&self, job: WriterJob, cleanup: Cleanup) {
        let write = cleanup.into_job(job.clone(), self.writer.queue_for_the_running_jobs());
        self.writer.push_back(job, write);
    }

    pub(crate) fn records_not_on_disk_yet(&self) -> usize {
        poison::lock(&self.store.not_on_disk_yet).len()
    }

    fn write_held_records_again(&self) {
        let the_library_is_behind_its_removals = self.holds_removals()
            && self.last_save_on_disk.load(Ordering::SeqCst)
                < self.saves_queued.load(Ordering::SeqCst);
        if the_library_is_behind_its_removals {
            self.save();
        }
        for (key, change) in self.store.held() {
            match change {
                QueuedChange::Save { rec, queued_by } => {
                    self.queue_record_write(key, &rec, queued_by)
                }
                QueuedChange::Removal if !the_library_is_behind_its_removals => {
                    self.remove_the_record_after_the_last_queued_save(key)
                }
                QueuedChange::Removal => {}
            }
        }
        if !the_library_is_behind_its_removals {
            self.delete_the_removed_copies_after_the_last_queued_save();
        }
    }

    pub(crate) fn take_written(&self) -> Vec<(WriterJob, Result<Written, String>)> {
        self.writer.take_done()
    }

    pub(crate) fn writing(&self) -> bool {
        self.writer.busy()
    }

    #[cfg(test)]
    pub(crate) fn hold_the_writer_until_dropped(&self) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        self.writer.push_back(
            WriterJob::HeldByATest,
            Box::new(move || {
                let _ = held.recv();
                Ok(Written::Upright)
            }),
        );
        release
    }

    #[cfg(test)]
    pub(crate) fn hold_the_cleanup_until_dropped(&self) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        self.writer.push_back(
            WriterJob::Sweep,
            Box::new(move || {
                let _ = held.recv();
                Ok(Written::Cleanup)
            }),
        );
        release
    }

    pub(crate) fn save(&self) {
        let Some(dir) = &self.dir else {
            return;
        };
        crate::test_seam::note(crate::test_seam::Seen::LibrarySaveQueued);
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            next_id: self.next_id,
            photos: Arc::clone(&self.photos),
            tags: self.tags.clone(),
            set_aside: Arc::clone(&self.set_aside),
            other_copies_may_be_of_a_lost_library: self.other_copies_may_be_of_a_lost_library,
        };
        let path = dir.join(LIBRARY_FILE);
        let this_save = self.saves_queued.fetch_add(1, Ordering::SeqCst) + 1;
        let last_save_on_disk = self.last_save_on_disk.clone();
        self.queue_write(
            WriterJob::Library,
            Box::new(move || {
                let bytes = serde_json::to_vec(&file).map_err(|e| e.to_string())?;
                write_atomic(&path, &bytes, Durability::SyncedToDisk)
                    .map_err(|e| format!("can't save the library: {e}"))?;
                last_save_on_disk.store(this_save, Ordering::SeqCst);
                Ok(Written::Library)
            }),
        );
        for key in self.store.held_removals() {
            self.remove_the_record_after_the_last_queued_save(key);
        }
        self.delete_the_removed_copies_after_the_last_queued_save();
    }

    fn clean_old_thumbs(&self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let unedited: Vec<PhotoId> = self
            .photos
            .iter()
            .filter(|p| !p.edited)
            .map(|p| p.id)
            .collect();
        let done = self.upright.clone();
        done.store(false, Ordering::SeqCst);
        let thumbs = dir.join(THUMBS_DIR);
        let mut plan = Plan::default();
        let upright = dir.join(THUMBS_UPRIGHT_MARK);
        let (possibly_on_their_side, their_thumbs) = (unedited.clone(), thumbs.clone());
        let picks = dir.join(PICKER_DECODED_THUMBS_DIR);
        plan.then(move |plan| {
            if !upright.exists() {
                let unedited_files = possibly_on_their_side
                    .into_iter()
                    .flat_map(|id| thumb_files(&their_thumbs, id))
                    .collect::<Vec<_>>();
                plan.then_remove_each(unedited_files);
                plan.then_remove_the_dir(picks, "the picker's thumbnails");
                plan.then(move |_| mark(&upright, "the thumbnails upright"));
            }
        });
        let sharp = dir.join(THUMBS_SHARP_MARK);
        plan.then(move |plan| {
            if !sharp.exists() {
                let buckets = unedited.into_iter().flat_map(|id| {
                    THUMB_BUCKETS.map(|b| (b, thumb_file(&thumbs, id, ThumbFile::Bucket(b))))
                });
                plan.then_for_each(buckets, |(b, path): (u32, PathBuf)| {
                    if image::image_dimensions(&path).is_ok_and(|(w, h)| !sharp_at(w.max(h), b)) {
                        remove_file(&path);
                    }
                });
                plan.then(move |_| mark(&sharp, "the thumbnails sharp"));
            }
        });
        plan.then(move |_| done.store(true, Ordering::SeqCst));
        self.queue_cleanup(WriterJob::Upright, Cleanup::new(plan, Written::Upright));
    }

    pub(crate) fn thumbs_ready(&self) -> bool {
        self.upright.load(Ordering::SeqCst)
    }

    fn sweep(&self) {
        let Some(dir) = self.dir.clone() else {
            return;
        };
        let copies: HashSet<String> = self
            .photos
            .iter()
            .chain(self.set_aside.iter())
            .filter_map(|p| Self::copy_name(&p.uri).map(str::to_string))
            .collect();
        let live = self.live.clone();
        let started = std::time::SystemTime::now();
        let mut plan = Plan::default();
        plan.then_for_each_entry_of(dir.join(THUMBS_DIR), move |e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let _turn = live.on_a_worker_changing_the_files();
            if thumb_file_id(&name).is_none_or(|id| !live.holds(id)) {
                remove_file(&e.path());
            }
        });
        let store = self.store.clone();
        plan.then_for_each_entry_of(dir.join(EDITS_DIR), move |e| {
            if let Some(disk) = &store.disk
                && let Err(e) = disk.delete_masks_left_without_a_record(&e.path())
            {
                eprintln!("prism: can't delete the masks of no edit: {e}");
            }
        });
        plan.then_trim_thumbs(
            dir.join(THUMBS_DIR),
            THUMB_DISK_CAP_BYTES,
            THUMB_DISK_TRIMMED_TO_BYTES,
            self.thumb_disk_use.clone(),
        );
        if !self.other_copies_may_be_of_a_lost_library {
            plan.then_for_each_entry_of(dir.join(COPIED_ORIGINALS_DIR), move |e| {
                let name = e.file_name().to_string_lossy().into_owned();
                let older_than_this_launch = e
                    .metadata()
                    .and_then(|m| m.modified())
                    .is_ok_and(|t| t < started);
                if older_than_this_launch && !copies.contains(&name) {
                    remove_file(&e.path());
                }
            });
        }
        let (bucketed, picks) = (
            dir.join(PICKS_BUCKETED_MARK),
            dir.join(PICKER_DECODED_THUMBS_DIR),
        );
        let picks_to_count = picks.clone();
        plan.then(move |plan| {
            if !bucketed.exists() {
                plan.then_remove_the_dir(picks, "the picker's thumbnails");
                plan.then(move |_| mark(&bucketed, "the picker's thumbnails"));
            }
        });
        plan.then(move |plan| {
            let surplus = picks_beyond(&picks_to_count, MAX_PICKER_THUMBS_CACHED);
            plan.then_remove_each(surplus);
        });
        self.queue_cleanup(WriterJob::Sweep, Cleanup::new(plan, Written::Cleanup));
    }

    #[cfg(test)]
    pub(crate) fn flush(&self) -> Vec<(WriterJob, Result<Written, String>)> {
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

fn remove_unless_gone(path: &Path) -> std::io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

fn remove_file(path: &Path) {
    if let Err(e) = remove_unless_gone(path) {
        eprintln!("prism: can't delete {}: {e}", path.display());
    }
}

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

const THUMB_JPEG_QUALITY: u8 = 85;

fn encode_thumb(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let texels = (width as usize)
        .checked_mul(height as usize)
        .filter(|&n| n > 0 && rgba.len() >= n * 4)
        .ok_or("bad thumbnail size")?;
    let rgb: Vec<u8> = rgba.as_chunks::<4>().0[..texels]
        .iter()
        .flat_map(|&[r, g, b, _]| [r, g, b])
        .collect();
    let mut jpeg = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, THUMB_JPEG_QUALITY)
        .encode(&rgb, width, height, image::ExtendedColorType::Rgb8)
        .map_err(|e| e.to_string())?;
    Ok(jpeg)
}

pub(crate) fn write_thumb(path: &Path, width: u32, height: u32, rgba: &[u8]) -> Result<(), String> {
    StagedWrite::beside(
        path,
        &encode_thumb(width, height, rgba)?,
        Durability::LeftToTheSystem,
    )
    .and_then(StagedWrite::put_in_place)
    .map_err(|e| e.to_string())
}

pub(crate) fn read_thumb(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let img = image::load_from_memory(&std::fs::read(path).ok()?)
        .ok()?
        .to_rgba8();
    Some((img.width(), img.height(), img.into_raw()))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use prism_core::edit::SourceRef;
    use prism_core::io::CatalogStore;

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

    pub(crate) fn pair(uri: &str) -> (String, String) {
        (uri.to_string(), format!("{uri}.jpg"))
    }

    pub(crate) fn record(source: &str) -> EditRecord {
        EditRecord::new(SourceRef {
            id: SourceId(source.into()),
            content_hash: 0,
        })
    }

    #[test]
    fn removing_many_photos_saves_the_library_once() {
        let dir = temp_dir("remove-many");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a"), pair("b"), pair("c")], 0, OncePlaced::Nothing);
        let saves = || crate::test_seam::count(crate::test_seam::Seen::LibrarySaveQueued);
        let before = saves();
        lib.remove_many(&[ids[0], ids[2], ids[0]]);
        assert_eq!(saves(), before + 1);
        assert_eq!(uris(&lib), ["b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edits_are_saved_compact_and_read_the_same_as_indented_files() {
        let dir = temp_dir("compact-edits");
        let id = SourceId("photo-a".into());
        let rec = record("photo-a");
        let store = LibraryStore::new(Some(EditFiles::in_dir(dir.clone())));
        let file = CatalogStore { dir }.path_for(&id);
        store.save(&id, &rec).unwrap();
        let compact = std::fs::read(&file).unwrap();
        assert!(!compact.contains(&b'\n'), "saved without indentation");
        let from_compact = format!("{:?}", store.load(&id).unwrap());
        std::fs::write(&file, serde_json::to_vec_pretty(&rec).unwrap()).unwrap();
        assert_eq!(format!("{:?}", store.load(&id).unwrap()), from_compact);
    }

    fn uris(l: &Library) -> Vec<String> {
        l.photos_placed_or_held()
            .iter()
            .map(|p| p.uri.clone())
            .collect()
    }

    #[test]
    fn imports_persist_newest_first_and_skip_duplicates() {
        let dir = temp_dir("persist");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(
            lib.import(&[pair("a"), pair("b"), pair("a")], 10, OncePlaced::Nothing),
            [PhotoId(1), PhotoId(2)]
        );
        assert_eq!(
            lib.import(&[pair("c"), pair("a")], 20, OncePlaced::Nothing),
            [PhotoId(3)]
        );
        assert_eq!(uris(&lib), ["c", "a", "b"]);
        assert_eq!(lib.id_of("b"), Some(PhotoId(2)));
        lib.note_opened(PhotoId(1), &SourceId("photo-1".into()), true);
        lib.flush();

        let mut again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(uris(&again), ["c", "a", "b"]);
        assert_eq!(
            again.get(PhotoId(1)).unwrap().source.as_deref(),
            Some("photo-1")
        );
        assert!(again.get(PhotoId(1)).unwrap().edited);
        assert_eq!(
            again.import(&[pair("d")], 30, OncePlaced::Nothing),
            [PhotoId(4)],
            "ids are never reused"
        );
        assert!(again.take_warning().is_none());
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_imported_photo_is_held_until_its_aspect_is_read_and_a_loaded_one_never_is() {
        let dir = temp_dir("held");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        assert!(
            ids.iter().all(|&id| lib.is_held(id)),
            "a new photo waits for its aspect"
        );
        let _ = lib.place_with_aspects_read(&[(ids[0], Some(1.5))]);
        assert!(
            ids.iter().all(|&id| lib.is_held(id)),
            "an import is placed together"
        );
        assert_eq!(lib.held_with_aspect_unread().collect::<Vec<_>>(), [ids[1]]);
        let _ = lib.place_with_aspects_read(&[(ids[1], None)]);
        assert!(
            !lib.holds_any(),
            "an unreadable aspect places the photo too"
        );
        lib.import(&[pair("c")], 0, OncePlaced::Nothing);
        lib.flush();
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert!(
            !again.holds_any(),
            "held is not saved: a photo loaded is shown"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_large_import_is_placed_piece_by_piece_in_its_order_and_a_small_one_together() {
        let mut lib = Library::load(None, &crate::jobs::AppWake::default());
        let large: Vec<(String, String)> = (0..=PHOTOS_PLACED_TOGETHER)
            .map(|i| pair(&format!("p{i}")))
            .collect();
        let ids = lib.import(
            &large,
            0,
            OncePlaced::SayAddedFrom {
                folder: "Trip".into(),
            },
        );
        let first_piece: Vec<(PhotoId, Option<f32>)> = ids[..PHOTOS_PLACED_TOGETHER]
            .iter()
            .map(|&id| (id, Some(1.5)))
            .collect();
        let _ = lib.place_with_aspects_read(&first_piece[1..]);
        lib.place_pieces_read();
        assert!(
            ids.iter().all(|&id| lib.is_held(id)),
            "a piece is placed in the import's order"
        );
        let _ = lib.place_with_aspects_read(&first_piece[..1]);
        assert!(
            lib.has_pieces_read() && lib.is_held(ids[0]),
            "a piece read waits to be placed"
        );
        lib.place_pieces_read();
        assert_eq!(
            lib.placed().count(),
            PHOTOS_PLACED_TOGETHER,
            "the first piece is placed once it is read"
        );
        assert!(
            lib.take_placed_imports().is_empty(),
            "what waits for the whole import still waits"
        );
        let _ = lib.place_with_aspects_read(&[(ids[PHOTOS_PLACED_TOGETHER], None)]);
        lib.place_pieces_read();
        assert_eq!(
            lib.take_placed_imports(),
            [PlacedImport {
                added: ids,
                then: OncePlaced::SayAddedFrom {
                    folder: "Trip".into()
                }
            }]
        );
        let small = lib.import(&[pair("s1"), pair("s2")], 0, OncePlaced::Nothing);
        let _ = lib.place_with_aspects_read(&[(small[1], None)]);
        assert!(
            small.iter().all(|&id| lib.is_held(id)),
            "a small import joins at once, not in pieces"
        );
    }

    #[test]
    fn an_import_that_adds_nothing_is_placed_at_once() {
        let mut lib = Library::load(None, &crate::jobs::AppWake::default());
        let then = OncePlaced::SayImportedIfNoneSkipped { asked: 1 };
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let _ = lib.place_with_aspects_read(&[(PhotoId(1), None)]);
        lib.take_placed_imports();
        assert!(lib.import(&[pair("a")], 0, then.clone()).is_empty());
        assert_eq!(
            lib.take_placed_imports(),
            [PlacedImport {
                added: Vec::new(),
                then
            }]
        );
    }

    #[test]
    fn metadata_to_read_is_queued_once_per_photo_as_it_is_added_or_loaded() {
        let dir = temp_dir("meta-queue");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a"), pair("b"), pair("c")], 0, OncePlaced::Nothing);
        lib.remove(ids[1]);
        let unread = |id, uri: &str| MetaToRead {
            id,
            uri: uri.to_string(),
            cached: None,
        };
        assert_eq!(lib.take_meta_to_read(1), [unread(ids[0], "a")]);
        assert_eq!(
            lib.take_meta_to_read(8),
            [unread(ids[2], "c")],
            "a removed photo is not read"
        );
        assert!(
            lib.take_meta_to_read(8).is_empty(),
            "each photo is asked for once"
        );
        lib.flush();
        let mut again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(
            again.take_meta_to_read(8).len(),
            2,
            "a launch reads every photo's metadata"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn metadata_read_is_saved_and_handed_back_as_cached_on_the_next_launch() {
        let dir = temp_dir("meta-cached");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let ids = lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        let meta = Meta {
            taken: Some(42),
            modified: 7,
            bytes: 1234,
            shot: Some(crate::exif::Shot {
                make: Some("Nikon".into()),
                f_number: Some(2.8),
                ..crate::exif::Shot::default()
            }),
        };
        lib.set_meta(ids[0], meta.clone());
        lib.save_meta_read(false);
        lib.flush();
        let unsaved = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(
            unsaved.meta(ids[0]),
            None,
            "a few reads wait for the reading to settle before saving"
        );
        unsaved.flush();
        lib.save_meta_read(true);
        lib.flush();
        let mut again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(again.meta(ids[0]), Some(&meta));
        let cached: Vec<Option<Meta>> = again
            .take_meta_to_read(8)
            .into_iter()
            .map(|m| m.cached)
            .collect();
        assert_eq!(cached, [Some(meta), None]);
        again.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_import_has_its_metadata_read_before_the_photos_already_queued() {
        let mut lib = Library::load(None, &crate::jobs::AppWake::default());
        lib.import(&[pair("old1"), pair("old2")], 0, OncePlaced::Nothing);
        assert_eq!(lib.take_meta_to_read(1).len(), 1);
        lib.import(&[pair("new1"), pair("new2")], 0, OncePlaced::Nothing);
        let order: Vec<String> = lib
            .take_meta_to_read(8)
            .into_iter()
            .map(|m| m.uri)
            .collect();
        assert_eq!(
            order,
            ["new1", "new2", "old2"],
            "the import first, in its order"
        );
    }

    #[test]
    fn the_revision_advances_on_every_change_to_the_photos_and_only_then() {
        let mut lib = Library::load(None, &crate::jobs::AppWake::default());
        let mut last = lib.revision();
        let mut advanced = |lib: &Library, what: &str, expected: bool| {
            assert_eq!(lib.revision() != last, expected, "{what}");
            last = lib.revision();
        };
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        advanced(&lib, "an import", true);
        let _ = lib.place_with_aspects_read(&[(PhotoId(1), None), (PhotoId(2), None)]);
        advanced(
            &lib,
            "an import placed though its aspects could not be read",
            true,
        );
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        advanced(&lib, "an import of nothing new", false);
        let _ = lib.place_with_aspects_read(&[(PhotoId(1), Some(1.5))]);
        advanced(&lib, "an aspect landing", true);
        let _ = lib.place_with_aspects_read(&[(PhotoId(1), Some(1.5))]);
        advanced(&lib, "the same aspect again", false);
        let meta = Meta {
            modified: 5,
            ..Meta::default()
        };
        lib.set_meta(PhotoId(1), meta.clone());
        advanced(&lib, "metadata read", true);
        lib.set_meta(PhotoId(1), meta);
        advanced(&lib, "the same metadata again", false);
        lib.note_opened(PhotoId(1), &SourceId("photo-a".into()), true);
        advanced(&lib, "the edited flag", true);
        lib.note_opened(PhotoId(1), &SourceId("photo-a".into()), true);
        advanced(&lib, "opened again unchanged", false);
        lib.reset_edits(PhotoId(1));
        advanced(&lib, "a reset", true);
        lib.remove(PhotoId(2));
        advanced(&lib, "a removal", true);
        lib.remove(PhotoId(2));
        advanced(&lib, "removing what is gone", false);
    }

    #[test]
    fn remove_forgets_the_entry_thumbnail_and_record() {
        let dir = temp_dir("remove");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.note_opened(PhotoId(1), &rec.source().id, false);
        let thumb = lib.thumb_path(PhotoId(1), 512).unwrap();
        let t = crate::media::Thumb {
            width: 2,
            height: 2,
            rgba: vec![255; 16],
        };
        lib.thumb_writer(PhotoId(1)).write(&t, 512).unwrap();
        lib.flush();
        assert!(read_thumb(&thumb).is_some());
        assert!(
            CatalogStore {
                dir: dir.join("library/edits")
            }
            .load(&rec.source().id)
            .unwrap()
            .is_some()
        );

        lib.remove(PhotoId(1));
        lib.flush();
        assert!(lib.photos_placed_or_held().is_empty());
        assert!(!thumb.exists());
        assert!(lib.store().load(&rec.source().id).unwrap().is_none());
        assert!(
            Library::load(Some(&dir), &crate::jobs::AppWake::default())
                .photos_placed_or_held()
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn the_record_outlives_a_library_that_could_not_be_saved(
        tag: &str,
        drop_the_edits: impl FnOnce(&mut Library),
    ) {
        let dir = temp_dir(tag);
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.flush();
        let record_on_disk = || {
            CatalogStore {
                dir: dir.join(LIBRARY_DIR).join(EDITS_DIR),
            }
            .load(&rec.source().id)
            .unwrap()
            .is_some()
        };
        let catalog = dir.join(LIBRARY_DIR).join(LIBRARY_FILE);
        let last_saved = std::fs::read(&catalog).unwrap();
        std::fs::remove_file(&catalog).unwrap();
        std::fs::create_dir_all(catalog.join("in the way")).unwrap();

        drop_the_edits(&mut lib);
        let written = lib.flush();
        assert!(written.iter().any(|(_, r)| r.is_err()), "{written:?}");
        assert!(record_on_disk(), "the catalog on disk still names it");
        assert!(
            lib.store().load(&rec.source().id).unwrap().is_none(),
            "this run has dropped the edits"
        );

        std::fs::remove_dir_all(&catalog).unwrap();
        std::fs::write(&catalog, &last_saved).unwrap();
        let restarted = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        restarted.flush();
        assert!(restarted.get(PhotoId(1)).unwrap().edited);
        assert!(restarted.store().load(&rec.source().id).unwrap().is_some());

        lib.save();
        lib.flush();
        assert!(!record_on_disk(), "deleted once a save succeeds");
        assert_eq!(lib.records_not_on_disk_yet(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_photos_record_is_deleted_only_once_the_library_is_saved() {
        the_record_outlives_a_library_that_could_not_be_saved("unsaved-remove", |lib| {
            lib.remove(PhotoId(1));
        });
    }

    #[test]
    fn a_reset_photos_record_is_deleted_only_once_the_library_is_saved() {
        the_record_outlives_a_library_that_could_not_be_saved("unsaved-reset", |lib| {
            assert_eq!(lib.reset_edits(PhotoId(1)), [PhotoId(1)]);
        });
    }

    #[test]
    fn a_removed_copy_is_deleted_only_once_the_library_is_saved() {
        let dir = temp_dir("unsaved-remove-copy");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let originals = lib.originals_dir().unwrap();
        std::fs::create_dir_all(&originals).unwrap();
        let copy = originals.join("shot.jpg");
        std::fs::write(&copy, b"the only copy").unwrap();
        lib.import(
            &[(format!("{COPY_SCHEME}shot.jpg"), "shot.jpg".into())],
            0,
            OncePlaced::Nothing,
        );
        lib.flush();
        let catalog = dir.join(LIBRARY_DIR).join(LIBRARY_FILE);
        std::fs::remove_file(&catalog).unwrap();
        std::fs::create_dir_all(catalog.join("in the way")).unwrap();

        lib.remove(PhotoId(1));
        lib.flush();
        assert!(copy.exists(), "the catalog on disk still names it");

        std::fs::remove_dir_all(&catalog).unwrap();
        lib.save();
        lib.flush();
        assert!(!copy.exists(), "deleted once a save succeeds");
        assert!(!lib.holds_removals());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_folder_over_the_cap_is_trimmed_far_enough_below_it_to_stay_unscanned() {
        let dir = temp_dir("trimmed-below-the-cap");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.flush();
        let thumbs = dir.join(LIBRARY_DIR).join(THUMBS_DIR);
        std::fs::create_dir_all(&thumbs).unwrap();
        let large_files = 100;
        for i in 0..=large_files {
            std::fs::File::create(thumbs.join(format!("{}-2048.jpg", 1000 + i)))
                .unwrap()
                .set_len(THUMB_DISK_CAP_BYTES / large_files)
                .unwrap();
        }
        let t = crate::media::Thumb {
            width: 8,
            height: 8,
            rgba: vec![9; 8 * 8 * 4],
        };
        let writer = lib.thumb_writer(PhotoId(1));
        for _ in 0..THUMB_WRITES_PER_DISK_CHECK {
            writer.write(&t, 512).unwrap();
        }
        let left: u64 = std::fs::read_dir(&thumbs)
            .unwrap()
            .map(|e| e.unwrap().metadata().unwrap().len())
            .sum();
        assert!(left <= THUMB_DISK_TRIMMED_TO_BYTES, "{left} bytes left");
        assert!(left > THUMB_DISK_TRIMMED_TO_BYTES - THUMB_DISK_CAP_BYTES / large_files);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_of_a_photo_the_library_no_longer_holds_saves_nothing_and_keeps_its_removal() {
        let dir = temp_dir("save-after-remove");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.flush();
        let release = lib.hold_the_writer_until_dropped();
        lib.remove(PhotoId(1));
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        assert!(
            lib.store().load(&rec.source().id).unwrap().is_none(),
            "the removal still answers loads"
        );
        drop(release);
        lib.flush();
        assert!(
            CatalogStore {
                dir: dir.join("library").join(EDITS_DIR),
            }
            .load(&rec.source().id)
            .unwrap()
            .is_none(),
            "the record is deleted"
        );
        assert_eq!(lib.records_not_on_disk_yet(), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumbnails_are_kept_per_bucket_and_made_from_larger_ones() {
        let dir = temp_dir("buckets");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        let w = lib.thumb_writer(PhotoId(1));
        let big = crate::media::Thumb {
            width: 1600,
            height: 800,
            rgba: vec![200; 1600 * 800 * 4],
        };
        assert!(w.read_at_least(512).is_none(), "nothing kept yet");
        w.replace(&big, thumb_bucket(1600.0), Default::default())
            .unwrap();
        assert!(
            lib.thumb_path(PhotoId(1), 2048).unwrap().exists(),
            "1600 px goes in 2048's"
        );
        let small = w.read_at_least(512).expect("made from the larger one");
        assert_eq!((small.width, small.height), (512, 256));
        assert!(
            lib.thumb_path(PhotoId(1), 512).unwrap().exists(),
            "and kept"
        );
        assert_eq!(w.read_below(2048).map(|t| t.width), Some(512));
        w.replace(&small, 512, Default::default()).unwrap();
        assert!(
            !lib.thumb_path(PhotoId(1), 2048).unwrap().exists(),
            "replaced: no other bucket"
        );
        assert!(w.read_at_least(1024).is_none());

        let thumbs = dir.join(LIBRARY_DIR).join(THUMBS_DIR);
        for path in thumb_files(&thumbs, PhotoId(1)) {
            remove_file(&path);
        }
        const LEGACY_SINGLE_THUMB_LONG_EDGE_PX: u32 = 384;
        let legacy = thumb_file(&thumbs, PhotoId(1), ThumbFile::LegacySingle);
        let (width, height) = (LEGACY_SINGLE_THUMB_LONG_EDGE_PX, 192);
        write_thumb(
            &legacy,
            width,
            height,
            &vec![9; (width * height * 4) as usize],
        )
        .unwrap();
        assert_eq!(
            w.read_below(512).map(|t| t.width),
            Some(LEGACY_SINGLE_THUMB_LONG_EDGE_PX)
        );
        assert!(w.read_at_least(512).is_none());

        write_thumb(&thumbs.join("7-1024.jpg"), 1, 1, &[0; 4]).unwrap();
        write_thumb(&thumbs.join("7.jpg"), 1, 1, &[0; 4]).unwrap();
        write_thumb(&thumbs.join("2-512.jpg"), 1, 1, &[0; 4]).unwrap();
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        again.flush();
        assert!(!thumbs.join("7-1024.jpg").exists() && !thumbs.join("7.jpg").exists());
        assert!(thumbs.join("2-512.jpg").exists() && thumbs.join("1.jpg").exists());
        assert_eq!(thumb_file_id("12-2048.jpg"), Some(PhotoId(12)));
        assert_eq!(thumb_file_id("12.jpg"), Some(PhotoId(12)));
        assert_eq!(thumb_file_id("12-300.jpg"), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_thumbnail_is_the_develop_until_the_original_is_written_over_it_or_edits_outdate_it() {
        let dir = temp_dir("shows-the-develop");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.flush();
        let id = PhotoId(1);
        let t = crate::media::Thumb {
            width: 512,
            height: 256,
            rgba: vec![90; 512 * 256 * 4],
        };
        assert!(
            !lib.has_thumb_of_the_develop(id, Default::default()),
            "never written"
        );

        lib.thumb_writer(id)
            .replace(&t, 1024, Default::default())
            .unwrap();
        assert!(lib.has_thumb_of_the_develop(id, Default::default()));
        lib.thumb_writer(id).write(&t, 512).unwrap();
        assert!(
            lib.has_thumb_of_the_develop(id, Default::default()),
            "a resize shows the same"
        );

        lib.thumb_writer(id)
            .write_from_the_original(&t, 512)
            .unwrap();
        assert!(!lib.has_thumb_of_the_develop(id, Default::default()));

        lib.thumb_writer(id)
            .replace(&t, 1024, Default::default())
            .unwrap();
        lib.renew_thumbs(id);
        assert!(!lib.has_thumb_of_the_develop(id, Default::default()));

        lib.thumb_writer(id)
            .replace(&t, 1024, Default::default())
            .unwrap();
        lib.note_opened(id, &SourceId("first".into()), false);
        assert!(lib.has_thumb_of_the_develop(id, Default::default()));
        lib.note_opened(id, &SourceId("rewritten".into()), false);
        assert!(
            !lib.has_thumb_of_the_develop(id, Default::default()),
            "other bytes"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_thumbnail_folder_is_scanned_only_while_it_may_hold_more_than_the_cap() {
        let mut held = ThumbDiskUse::default();
        assert!(
            held.may_need_trimming(1000),
            "a folder not yet seen may be full"
        );

        held.wrote(100, false);
        let before_the_scan = held.written;
        held.wrote(100, true);
        let found = ThumbBytes {
            all: 700,
            trimmable: 300,
        };
        held.scanned(found, before_the_scan);
        assert_eq!(
            held.at_most(),
            Some(ThumbBytes {
                all: 800,
                trimmable: 400
            }),
            "a write during the scan counts, listed or not"
        );
        assert!(!held.may_need_trimming(800));
        held.wrote(1, false);
        assert!(held.may_need_trimming(800));

        let only_small = ThumbBytes {
            all: 900,
            trimmable: 0,
        };
        held.scanned(only_small, held.written);
        assert!(!held.may_need_trimming(800), "nothing in it can be trimmed");
        held.wrote(1, true);
        assert!(held.may_need_trimming(800));
    }

    #[test]
    fn a_folder_left_over_the_cap_is_trimmed_and_then_not_scanned_again() {
        let dir = temp_dir("left-over-the-cap");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.flush();
        let thumbs = dir.join(LIBRARY_DIR).join(THUMBS_DIR);
        std::fs::create_dir_all(&thumbs).unwrap();
        let left_by_an_earlier_run = thumbs.join("9-2048.jpg");
        std::fs::File::create(&left_by_an_earlier_run)
            .unwrap()
            .set_len(THUMB_DISK_CAP_BYTES + 1)
            .unwrap();
        let t = crate::media::Thumb {
            width: 8,
            height: 8,
            rgba: vec![9; 8 * 8 * 4],
        };
        let writer = lib.thumb_writer(PhotoId(1));
        let write = |times: usize| {
            for _ in 0..times {
                writer.write(&t, 512).unwrap();
            }
        };
        let scans = || crate::test_seam::count(crate::test_seam::Seen::ThumbFolderScanned);

        write(THUMB_WRITES_PER_DISK_CHECK);
        assert!(!left_by_an_earlier_run.exists());
        assert_eq!(scans(), 1);
        write(3 * THUMB_WRITES_PER_DISK_CHECK);
        assert_eq!(scans(), 1, "under the cap, the folder is left unread");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn picker_thumbnails_over_the_limit_lose_the_least_recently_used() {
        let dir = temp_dir("picks-limit");
        let now = std::time::SystemTime::now();
        for (name, age) in [("a.jpg", 50), ("b.jpg", 400), ("c.jpg", 10), ("d.jpg", 300)] {
            let p = dir.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&p, b"x").unwrap();
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(now - std::time::Duration::from_secs(age))
                .unwrap();
        }
        assert_eq!(picks_beyond(&dir, 4), Vec::<PathBuf>::new());
        assert_eq!(
            picks_beyond(&dir, 2),
            [dir.join("b.jpg"), dir.join("d.jpg")]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_writer_older_than_a_reset_writes_nothing() {
        let dir = temp_dir("stale-writer");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        let thumb = |v: u8| crate::media::Thumb {
            width: 512,
            height: 256,
            rgba: vec![v; 512 * 256 * 4],
        };
        let old = lib.thumb_writer(PhotoId(1));
        let reset = lib.renew_thumbs(PhotoId(1));
        reset.replace(&thumb(40), 512, Default::default()).unwrap();
        old.write(&thumb(220), 512).unwrap();
        old.write(&thumb(220), 1024).unwrap();
        old.replace(&thumb(220), 2048, Default::default()).unwrap();
        lib.live
            .remove_the_files_if_outdated(&dir.join(LIBRARY_DIR).join(THUMBS_DIR), PhotoId(1));
        let kept = lib
            .thumb_writer(PhotoId(1))
            .read_at_least(512)
            .expect("the reset's thumbnail");
        assert!(kept.rgba[0] < 100, "the edited one never comes back");
        assert!(!lib.thumb_path(PhotoId(1), 1024).unwrap().exists());
        assert!(!lib.thumb_path(PhotoId(1), 2048).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn saving_and_renewing_never_wait_for_a_worker_that_is_changing_the_thumbnail_files() {
        let dir = temp_dir("ui-never-waits");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.flush();
        let thumb = crate::media::Thumb {
            width: 512,
            height: 256,
            rgba: vec![200; 512 * 256 * 4],
        };
        lib.thumb_writer(PhotoId(1)).write(&thumb, 512).unwrap();

        let files = lib.live.clone();
        let turn = files.on_a_worker_changing_the_files();
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        let renewed = lib.renew_thumbs(PhotoId(1));
        assert!(
            lib.has_thumb(PhotoId(1)),
            "the outdated file waits for its turn while the saves went on"
        );
        drop(turn);
        lib.flush();
        assert!(
            !lib.has_thumb(PhotoId(1)),
            "the thumbnail the save outdated is gone"
        );
        assert_eq!(lib.records_not_on_disk_yet(), 0, "the record is written");
        renewed.write(&thumb, 512).unwrap();
        assert!(renewed.read_at_least(512).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumbnails_over_the_disk_cap_lose_their_least_used_large_buckets() {
        let dir = temp_dir("disk-cap");
        let thumbs = dir.join("thumbs");
        std::fs::create_dir_all(&thumbs).unwrap();
        let file = |name: &str, len: usize, age: u64| {
            let p = thumbs.join(name);
            std::fs::write(&p, vec![0u8; len]).unwrap();
            let at = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(at)
                .unwrap();
        };
        file("1-512.jpg", 100, 500);
        file("1-2048.jpg", 400, 300);
        file("2-1024.jpg", 300, 200);
        file("3-2048.jpg", 400, 100);
        file("2-512.jpg", 100, 900);
        trim_thumbs(&thumbs, 1000, 1000, &Default::default());
        let left = |n: &str| thumbs.join(n).exists();
        assert!(!left("1-2048.jpg"));
        assert!(
            left("2-1024.jpg") && left("3-2048.jpg"),
            "under the cap after one"
        );
        trim_thumbs(&thumbs, 300, 300, &Default::default());
        assert!(!left("2-1024.jpg") && !left("3-2048.jpg"));
        assert!(
            left("1-512.jpg") && left("2-512.jpg"),
            "the smallest bucket stays"
        );

        let lib_dir = temp_dir("disk-cap-lib");
        let mut lib = Library::load(Some(&lib_dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        let t = crate::media::Thumb {
            width: 1024,
            height: 512,
            rgba: vec![9; 1024 * 512 * 4],
        };
        let (a, b) = (lib.thumb_writer(PhotoId(1)), lib.thumb_writer(PhotoId(2)));
        a.write(&t, 1024).unwrap();
        b.write(&t, 1024).unwrap();
        let old = std::time::SystemTime::now()
            - A_THUMB_STAYS_RECENTLY_USED_FOR
            - std::time::Duration::from_secs(1000);
        for id in [1, 2] {
            let p = lib.thumb_path(PhotoId(id), 1024).unwrap();
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        assert!(a.read_at_least(1024).is_some());
        let size = std::fs::metadata(lib.thumb_path(PhotoId(1), 1024).unwrap())
            .unwrap()
            .len();
        trim_thumbs(
            lib.thumb_path(PhotoId(1), 1024).unwrap().parent().unwrap(),
            size + 10,
            size + 10,
            &Default::default(),
        );
        assert!(
            lib.thumb_path(PhotoId(1), 1024).unwrap().exists(),
            "just read: kept"
        );
        assert!(!lib.thumb_path(PhotoId(2), 1024).unwrap().exists());

        let picks = lib_dir.join(LIBRARY_DIR).join(PICKER_DECODED_THUMBS_DIR);
        std::fs::create_dir_all(&picks).unwrap();
        std::fs::write(picks.join("old.jpg"), b"x").unwrap();
        let _ = std::fs::remove_file(lib_dir.join(LIBRARY_DIR).join(PICKS_BUCKETED_MARK));
        Library::load(Some(&lib_dir), &crate::jobs::AppWake::default()).flush();
        assert!(!picks.join("old.jpg").exists());
        std::fs::create_dir_all(&picks).unwrap();
        std::fs::write(picks.join("new.jpg"), b"x").unwrap();
        Library::load(Some(&lib_dir), &crate::jobs::AppWake::default()).flush();
        assert!(picks.join("new.jpg").exists(), "only once");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&lib_dir);
    }

    #[test]
    fn a_record_saved_behind_a_long_cleanup_reaches_the_disk_first_and_the_flush_waits_for_it_alone()
     {
        let dir = temp_dir("records-first");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.flush();
        let hold = lib.hold_the_writer_until_dropped();
        let (end_the_cleanup, cleanup_may_end) = std::sync::mpsc::channel::<()>();
        lib.writer.push_back(
            WriterJob::Sweep,
            Box::new(move || {
                let _ = cleanup_may_end.recv();
                Ok(Written::Cleanup)
            }),
        );
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        drop(hold);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        assert!(
            lib.wait_until_written(deadline),
            "the flush does not wait for the cleanup still running"
        );
        let edits = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert!(
            edits.load(&rec.source().id).unwrap().is_some(),
            "the record is on disk while the cleanup runs"
        );
        drop(end_the_cleanup);
        let done = lib.flush();
        let order: Vec<&WriterJob> = done
            .iter()
            .map(|(job, _)| job)
            .filter(|job| **job != WriterJob::HeldByATest)
            .collect();
        assert_eq!(
            order.last(),
            Some(&&WriterJob::Sweep),
            "the record and the index it changed go ahead of the cleanup: {order:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_record_saved_while_a_cleanup_over_many_photos_runs_is_on_disk_within_the_pause_wait_before_the_cleanup_ends()
     {
        let dir = temp_dir("record-between-cleanup-steps");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let many: Vec<(String, String)> = (0..4 * cleanup::ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST)
            .map(|i| pair(&format!("p{i}")))
            .collect();
        lib.import(&many, 0, OncePlaced::Nothing);
        lib.flush();
        let (started, cleanup_started) = std::sync::mpsc::channel::<()>();
        let (record_queued, the_record_is_queued) = std::sync::mpsc::channel::<()>();
        let (end_the_cleanup, cleanup_may_end) = std::sync::mpsc::channel::<()>();
        let cleanup_may_end = Arc::new(Mutex::new(cleanup_may_end));
        let mut plan = Plan::default();
        plan.then(move |_| {
            started.send(()).unwrap();
            let _ = the_record_is_queued.recv();
        });
        let first_step_ends_on_its_own = cleanup::ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST - 1;
        plan.then_for_each(0..first_step_ends_on_its_own, |_| {});
        plan.then_for_each(
            lib.photos.iter().map(|p| p.id).collect::<Vec<_>>(),
            move |_| {
                let _ = poison::lock(&cleanup_may_end).recv();
            },
        );
        lib.queue_cleanup(WriterJob::Sweep, Cleanup::new(plan, Written::Cleanup));
        cleanup_started.recv().unwrap();
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        drop(record_queued);
        let pause_wait =
            std::time::Instant::now() + crate::lifecycle::LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE;
        assert!(
            lib.wait_until_written(pause_wait),
            "the record waits behind one step of the cleanup, not all of it"
        );
        let edits = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert!(
            edits.load(&rec.source().id).unwrap().is_some(),
            "the record is on disk"
        );
        assert!(lib.writing(), "the cleanup has not ended");
        drop(end_the_cleanup);
        let done = lib.flush();
        let sweep_steps = done
            .iter()
            .filter(|(job, _)| *job == WriterJob::Sweep)
            .count();
        assert!(sweep_steps > 1, "the cleanup ran in steps: {done:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_upright_cleanup_of_many_photos_runs_in_bounded_steps_and_lands_upright_once_at_the_end()
    {
        let dir = temp_dir("upright-in-steps");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let many: Vec<(String, String)> = (0..4 * cleanup::ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST)
            .map(|i| pair(&format!("p{i}")))
            .collect();
        lib.import(&many, 0, OncePlaced::Nothing);
        lib.flush();
        std::fs::remove_file(dir.join(LIBRARY_DIR).join(THUMBS_UPRIGHT_MARK)).unwrap();
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let upright: Vec<Written> = again
            .flush()
            .into_iter()
            .filter(|(job, _)| *job == WriterJob::Upright)
            .map(|(_, written)| written.unwrap())
            .collect();
        let files = many.len() * thumb_files(&dir, PhotoId(1)).len();
        assert!(
            upright.len() > files / cleanup::ACTS_ONE_CLEANUP_STEP_RUNS_AT_MOST,
            "one step per bounded piece: {upright:?}"
        );
        assert_eq!(upright.last(), Some(&Written::Upright));
        assert_eq!(
            upright.iter().filter(|w| **w == Written::Upright).count(),
            1
        );
        assert!(again.thumbs_ready());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_photo_imported_again_while_its_removal_waits_opens_unedited_and_its_new_edit_reaches_the_disk()
     {
        let dir = temp_dir("imported-again-opens-unedited");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let source = record("photo-a").source().id.clone();
        let edited_as = |content_hash| {
            Arc::new(EditRecord::new(SourceRef {
                id: source.clone(),
                content_hash,
            }))
        };
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.note_opened(PhotoId(1), &source, true);
        lib.save_record(PhotoId(1), &edited_as(1), ContentVersion::next());
        lib.flush();
        let hold = lib.hold_the_writer_until_dropped();
        let end_the_cleanup = lib.hold_the_cleanup_until_dropped();
        lib.remove(PhotoId(1));
        let again = lib.import(&[pair("a")], 0, OncePlaced::Nothing)[0];
        lib.note_opened(again, &source, false);
        assert!(
            lib.store_for(again).load(&source).unwrap().is_none(),
            "the photo imported again opens without the removed photo's edits"
        );
        lib.save_record(again, &edited_as(2), ContentVersion::next());
        drop(hold);
        drop(end_the_cleanup);
        lib.flush();
        let on_disk = std::fs::read_to_string(
            CatalogStore {
                dir: dir.join("library/edits"),
            }
            .path_for(&source),
        )
        .unwrap();
        assert!(
            on_disk.contains("\"content_hash\":2"),
            "the new photo's edit is on disk: {on_disk}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_photos_record_is_gone_from_the_store_at_once_and_from_the_disk_once_written() {
        let dir = temp_dir("record-removed");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let rec = record("photo-a");
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.flush();
        let hold = lib.hold_the_writer_until_dropped();
        let end_the_cleanup = lib.hold_the_cleanup_until_dropped();
        lib.remove(PhotoId(1));
        assert!(
            lib.store.load(&rec.source().id).unwrap().is_none(),
            "the store answers nothing while the removal waits"
        );
        drop(hold);
        assert!(
            lib.wait_until_written(std::time::Instant::now() + std::time::Duration::from_secs(5))
        );
        let path = CatalogStore {
            dir: dir.join("library/edits"),
        }
        .path_for(&rec.source().id);
        assert!(
            !path.exists(),
            "the record is removed in the user-data order, not behind the cleanups"
        );
        assert_eq!(lib.records_not_on_disk_yet(), 0);
        drop(end_the_cleanup);
        lib.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_photo_removed_and_imported_again_keeps_the_edit_made_while_the_removal_waited_behind_a_cleanup()
     {
        let dir = temp_dir("removed-and-imported-again");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let source = record("photo-a").source().id.clone();
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.note_opened(PhotoId(1), &source, true);
        lib.save_record(
            PhotoId(1),
            &Arc::new(record("photo-a")),
            ContentVersion::next(),
        );
        lib.flush();
        let hold = lib.hold_the_writer_until_dropped();
        let end_the_cleanup = lib.hold_the_cleanup_until_dropped();
        lib.remove(PhotoId(1));
        let again = lib.import(&[pair("a")], 0, OncePlaced::Nothing)[0];
        lib.note_opened(again, &source, true);
        lib.save_record(again, &Arc::new(record("photo-a")), ContentVersion::next());
        drop(hold);
        drop(end_the_cleanup);
        lib.flush();
        let edits = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert!(
            edits.load(&source).unwrap().is_some(),
            "the removal of the first photo does not delete the second's record"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn writes_for_a_removed_photo_are_dropped_and_strays_swept() {
        let dir = temp_dir("late");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        let writer = lib.thumb_writer(PhotoId(1));
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.note_opened(PhotoId(2), &rec.source().id, false);
        let release = lib.hold_the_writer_until_dropped();
        let rev = ContentVersion::next();
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), rev);
        lib.remove(PhotoId(1));
        drop(release);
        let t = crate::media::Thumb {
            width: 1,
            height: 1,
            rgba: vec![9; 4],
        };
        writer.write(&t, 512).unwrap();
        let done = lib.flush();
        assert!(
            done.contains(&(
                WriterJob::Record(rec.source().id.clone()),
                Ok(Written::RecordOfARemovedPhotoSkipped)
            )),
            "a skipped write is not reported as written: {done:?}"
        );
        assert!(
            lib.store.not_on_disk_yet.lock().unwrap().is_empty(),
            "a skipped write releases its record"
        );
        assert!(!lib.thumb_path(PhotoId(1), 512).unwrap().exists());
        let edits = CatalogStore {
            dir: dir.join("library/edits"),
        };
        assert!(edits.load(&rec.source().id).unwrap().is_none());

        write_thumb(&lib.thumb_path(PhotoId(1), 512).unwrap(), 1, 1, &[0; 4]).unwrap();
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        again.flush();
        assert!(!again.thumb_path(PhotoId(1), 512).unwrap().exists());
        assert_eq!(uris(&again), ["b"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn one_write_for_two_photos_of_the_same_bytes_removes_the_outdated_thumbnails_of_both() {
        let dir = temp_dir("same-bytes");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        let ids = [PhotoId(1), PhotoId(2)];
        let t = crate::media::Thumb {
            width: 1,
            height: 1,
            rgba: vec![9; 4],
        };
        for id in ids {
            lib.note_opened(id, &rec.source().id, true);
            lib.thumb_writer(id).write(&t, 512).unwrap();
        }
        lib.flush();
        let release = lib.hold_the_writer_until_dropped();
        for id in ids {
            lib.save_record(id, &Arc::new(rec.clone()), ContentVersion::next());
        }
        drop(release);
        lib.flush();
        for id in ids {
            let file = lib.thumb_path(id, 512).unwrap();
            assert!(!file.exists(), "photo {id} keeps its outdated thumbnail");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_that_could_not_be_written_is_reported_and_keeps_its_record_until_a_write_lands() {
        let dir = temp_dir("unwritable");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        let edits = dir.join("library").join(EDITS_DIR);
        let _ = std::fs::remove_dir_all(&edits);
        std::fs::create_dir_all(dir.join("library")).unwrap();
        std::fs::write(&edits, b"a file where the edits folder goes").unwrap();
        let rev = ContentVersion::next();
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), rev);
        let done = lib.flush();
        assert!(
            done.iter()
                .any(|(_, r)| matches!(r, Ok(Written::RecordWriteFailed { .. }))),
            "the failed write is reported: {done:?}"
        );
        assert!(
            lib.store
                .not_on_disk_yet
                .lock()
                .unwrap()
                .contains_key(&rec.source().id.0),
            "a failed write keeps its record"
        );
        assert!(
            lib.store().load(&rec.source().id).unwrap().is_some(),
            "a load still finds the edits"
        );
        assert!(lib.store.save(&rec.source().id, &rec).is_err());
        assert!(
            lib.store
                .not_on_disk_yet
                .lock()
                .unwrap()
                .contains_key(&rec.source().id.0),
            "a direct save that failed keeps its record too"
        );
        std::fs::remove_file(&edits).unwrap();
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.flush();
        assert!(
            lib.store.not_on_disk_yet.lock().unwrap().is_empty(),
            "the write that lands releases the record"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn queued_saves_coalesce_and_loads_see_the_newest() {
        let eng = crate::app_tests::engine_with(Vec::new());
        let dir = temp_dir("saves");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let mut rec = record("photo-a");
        let mut queued = Vec::new();
        for rev in 1..=20 {
            rec.edit(eng.registry(), |rec| rec.set_stack(Vec::new()));
            let source = SourceRef {
                content_hash: rev,
                ..rec.source().clone()
            };
            rec.edit(eng.registry(), |rec| rec.set_source(source));
            let version = ContentVersion::next();
            queued.push(version);
            lib.save_record(PhotoId(1), &Arc::new(rec.clone()), version);
            let saved = lib.store().load(&rec.source().id).unwrap().unwrap();
            assert_eq!(saved.admit(&eng).unwrap().source().content_hash, rev);
        }
        let done = lib.flush();
        let revs: Vec<ContentVersion> = done
            .iter()
            .filter_map(|(_, r)| match r {
                Ok(Written::Record {
                    queued_by: Some(by),
                }) => Some(by.rev),
                _ => None,
            })
            .collect();
        assert_eq!(revs.last(), queued.last());
        assert!(
            revs.windows(2).all(|w| w[0] < w[1]),
            "saves land in order: {revs:?}"
        );
        let disk = CatalogStore {
            dir: dir.join("library/edits"),
        };
        let saved = disk.load(&rec.source().id).unwrap().unwrap();
        assert_eq!(saved.admit(&eng).unwrap().source().content_hash, 20);
        assert!(lib.store.not_on_disk_yet.lock().unwrap().is_empty());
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
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.note_opened(PhotoId(1), &SourceId("photo-a".into()), true);
        let t = crate::media::Thumb {
            width: 2,
            height: 1,
            rgba: vec![7; 8],
        };
        lib.flush();
        assert!(lib.thumbs_ready());
        lib.thumb_writer(PhotoId(1)).write(&t, 512).unwrap();
        lib.thumb_writer(PhotoId(2)).write(&t, 512).unwrap();
        let pick = lib.pick_thumb_path("m", 0, 512).unwrap();
        write_thumb(&pick, 1, 1, &[0; 4]).unwrap();
        lib.flush();
        let mark = dir.join(LIBRARY_DIR).join(THUMBS_UPRIGHT_MARK);
        std::fs::remove_file(&mark).unwrap();

        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        again.flush();
        assert!(again.thumbs_ready());
        assert!(
            again.thumb_path(PhotoId(1), 512).unwrap().exists(),
            "an edited photo's stays"
        );
        assert!(
            !again.thumb_path(PhotoId(2), 512).unwrap().exists(),
            "made again from the original"
        );
        assert!(!pick.exists());
        assert!(mark.exists());

        again.thumb_writer(PhotoId(2)).write(&t, 512).unwrap();
        std::fs::remove_file(&mark).unwrap();
        let third = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        third.flush();
        assert!(!third.thumb_path(PhotoId(2), 512).unwrap().exists());
        assert!(mark.exists());

        third.thumb_writer(PhotoId(2)).write(&t, 512).unwrap();
        let fourth = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        fourth.flush();
        assert!(fourth.thumb_path(PhotoId(2), 512).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn thumbnails_smaller_than_their_bucket_are_dropped_once() {
        let dir = temp_dir("sharp");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.note_opened(PhotoId(1), &SourceId("photo-a".into()), true);
        let thumb = |long: u32| crate::media::Thumb {
            width: long,
            height: long / 2,
            rgba: vec![7; (long * (long / 2) * 4) as usize],
        };
        lib.flush();
        for id in [1, 2] {
            lib.thumb_writer(PhotoId(id))
                .write(&thumb(512), 512)
                .unwrap();
            lib.thumb_writer(PhotoId(id))
                .write(&thumb(540), 1024)
                .unwrap();
            lib.thumb_writer(PhotoId(id))
                .write(&thumb(1800), 2048)
                .unwrap();
        }
        lib.flush();
        let mark = dir.join(LIBRARY_DIR).join(THUMBS_SHARP_MARK);
        std::fs::remove_file(&mark).unwrap();

        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        again.flush();
        assert!(again.thumbs_ready());
        let kept = |id, b| again.thumb_path(id, b).unwrap().exists();
        assert!(kept(PhotoId(1), 1024), "an edited photo's stays");
        assert!(!kept(PhotoId(2), 1024), "too small for its bucket");
        assert!(
            kept(PhotoId(2), 512) && kept(PhotoId(2), 2048),
            "large enough"
        );
        assert!(mark.exists());

        again
            .thumb_writer(PhotoId(2))
            .write(&thumb(540), 1024)
            .unwrap();
        let third = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        third.flush();
        assert!(third.thumb_path(PhotoId(2), 1024).unwrap().exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_removed_photo_leaves_the_saved_library_before_its_edits_are_deleted() {
        let dir = temp_dir("remove-order");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        let ids = [PhotoId(1), PhotoId(2)];
        for (id, source) in ids.into_iter().zip(["photo-a", "photo-b"]) {
            let rec = record(source);
            lib.note_opened(id, &rec.source().id, true);
            lib.save_record(id, &Arc::new(rec), ContentVersion::next());
        }
        lib.flush();
        let hold = lib.hold_the_writer_until_dropped();
        lib.remove_many(&ids);
        drop(hold);
        let written: Vec<WriterJob> = lib.flush().into_iter().map(|(job, _)| job).collect();
        let place = |wanted: &WriterJob| written.iter().position(|job| job == wanted).unwrap();
        for source in ["photo-a", "photo-b"] {
            assert!(
                place(&WriterJob::Library) < place(&WriterJob::Record(SourceId(source.into()))),
                "{written:?}"
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reset_edits_removes_the_record_and_keeps_the_photo() {
        let dir = temp_dir("reset");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        assert_eq!(lib.reset_edits(PhotoId(1)), [PhotoId(1)]);
        lib.save();
        lib.flush();
        assert!(lib.store().load(&rec.source().id).unwrap().is_none());
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let p = again.get(PhotoId(1)).unwrap();
        assert!(!p.edited);
        assert_eq!(
            p.source.as_deref(),
            Some("photo-a"),
            "the entry keeps its name"
        );
        assert!(
            lib.reset_edits(PhotoId(1)).is_empty(),
            "nothing left to reset"
        );
        lib.flush();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_reset_resets_every_entry_sharing_the_record() {
        let dir = temp_dir("reset-shared");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.note_opened(PhotoId(1), &rec.source().id, true);
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.note_opened(PhotoId(2), &rec.source().id, false);
        lib.flush();
        let mut reset = lib.reset_edits(PhotoId(2));
        reset.sort();
        assert_eq!(
            reset,
            [PhotoId(1), PhotoId(2)],
            "reset through either entry"
        );
        lib.flush();
        assert!(lib.store().load(&rec.source().id).unwrap().is_none());
        assert!(lib.photos_placed_or_held().iter().all(|p| !p.edited));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn aspects_are_saved_when_known_and_old_files_load_without_them() {
        let dir = temp_dir("aspects");
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.import(&[pair("a"), pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        let json = std::fs::read_to_string(dir.join(LIBRARY_DIR).join(LIBRARY_FILE)).unwrap();
        assert!(!json.contains("aspect"), "unknown aspects aren't written");
        let read = [
            (PhotoId(1), Some(1.5)),
            (PhotoId(9), Some(2.0)),
            (PhotoId(2), Some(f32::NAN)),
        ];
        assert!(
            lib.place_with_aspects_read(&read),
            "a new aspect is to be saved"
        );
        lib.save();
        lib.flush();
        assert!(
            !lib.place_with_aspects_read(&[(PhotoId(1), Some(1.505))]),
            "within 1%: nothing to save"
        );
        let again = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert_eq!(again.get(PhotoId(1)).unwrap().aspect, Some(1.5));
        assert_eq!(again.get(PhotoId(2)).unwrap().aspect, None);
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
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert!(lib.take_warning().is_some());
        assert!(lib.photos_placed_or_held().is_empty());
        let aside: Vec<String> = std::fs::read_dir(&lib_dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("library.json.corrupt-"))
            .collect();
        assert_eq!(aside.len(), 1);
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        lib.flush();
        assert_eq!(
            uris(&Library::load(Some(&dir), &crate::jobs::AppWake::default())),
            ["a"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_copied_originals_of_a_library_that_could_not_be_read_are_never_deleted() {
        let dir = temp_dir("corrupt-copies");
        let start = || Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let originals = dir.join(LIBRARY_DIR).join(COPIED_ORIGINALS_DIR);
        std::fs::create_dir_all(&originals).unwrap();
        std::fs::write(originals.join("a.jpg"), b"the only copy").unwrap();
        std::fs::write(dir.join(LIBRARY_DIR).join(LIBRARY_FILE), b"{\"ver").unwrap();
        let mut lib = start();
        lib.import(&[pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        start().flush();
        assert!(originals.join("a.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_copied_originals_of_a_library_whose_list_is_missing_are_never_deleted() {
        let dir = temp_dir("missing-copies");
        let start = || Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let originals = dir.join(LIBRARY_DIR).join(COPIED_ORIGINALS_DIR);
        std::fs::create_dir_all(&originals).unwrap();
        std::fs::write(originals.join("a.jpg"), b"the only copy").unwrap();
        let mut lib = start();
        lib.import(&[pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        start().save();
        start().flush();
        start().flush();
        assert!(originals.join("a.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_copied_original_the_list_never_got_is_deleted_when_every_list_was_read() {
        let dir = temp_dir("stray-copies");
        let start = || Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let mut lib = start();
        lib.import(&[pair("b")], 0, OncePlaced::Nothing);
        lib.flush();
        let originals = dir.join(LIBRARY_DIR).join(COPIED_ORIGINALS_DIR);
        std::fs::create_dir_all(&originals).unwrap();
        std::fs::write(originals.join("a.jpg"), b"copied, then the app was ended").unwrap();
        std::thread::sleep(Duration::from_millis(20));
        start().flush();
        assert!(!originals.join("a.jpg").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_thumbnail_folder_that_could_not_be_listed_is_not_taken_for_an_empty_one() {
        let dir = temp_dir("unlisted");
        let no_folder = dir.join("thumbs");
        std::fs::write(&no_folder, b"").unwrap();
        let disk_use = Mutex::<ThumbDiskUse>::default();
        trim_thumbs(&no_folder, 10, 10, &disk_use);
        assert!(poison::lock(&disk_use).may_need_trimming(10));
        let mut plan = Plan::default();
        let disk_use = Arc::new(disk_use);
        plan.then_trim_thumbs(no_folder, 10, 10, disk_use.clone());
        let lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        lib.queue_cleanup(WriterJob::Sweep, Cleanup::new(plan, Written::Cleanup));
        lib.flush();
        assert!(poison::lock(&disk_use).may_need_trimming(10));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_new_library_never_shows_the_thumbnails_of_the_one_that_was_lost() {
        let dir = temp_dir("lost-thumbs");
        let file = dir.join(LIBRARY_DIR).join(LIBRARY_FILE);
        let start = || Library::load(Some(&dir), &crate::jobs::AppWake::default());
        let of_the_lost_library = crate::media::Thumb {
            width: 512,
            height: 256,
            rgba: vec![9; 512 * 256 * 4],
        };
        for lose_the_list in [
            (|file| std::fs::remove_file(file).unwrap()) as fn(&Path),
            |file| std::fs::write(file, b"{\"ver").unwrap(),
        ] {
            let mut lib = start();
            let first = lib.import(&[pair("a")], 0, OncePlaced::Nothing)[0];
            let writer = lib.thumb_writer(first);
            writer.write(&of_the_lost_library, 512).unwrap();
            lib.flush();
            lose_the_list(&file);
            let mut again = start();
            assert_eq!(again.import(&[pair("b")], 0, OncePlaced::Nothing), [first]);
            assert!(!again.has_thumb(first));
            again.flush();
            lose_the_list(&file);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_newer_library_file_is_left_alone_and_nothing_is_written() {
        let dir = temp_dir("newer");
        let lib_dir = dir.join(LIBRARY_DIR);
        std::fs::create_dir_all(&lib_dir).unwrap();
        let newer = r#"{"version": 99, "next_id": 5, "photos": []}"#;
        std::fs::write(lib_dir.join(LIBRARY_FILE), newer).unwrap();
        let mut lib = Library::load(Some(&dir), &crate::jobs::AppWake::default());
        assert!(lib.take_warning().is_some());
        lib.import(&[pair("a")], 0, OncePlaced::Nothing);
        let rec = record("photo-a");
        lib.save_record(PhotoId(1), &Arc::new(rec.clone()), ContentVersion::next());
        lib.flush();
        assert_eq!(
            std::fs::read_to_string(lib_dir.join(LIBRARY_FILE)).unwrap(),
            newer
        );
        assert!(!lib_dir.join(EDITS_DIR).exists());
        assert!(lib.store().load(&rec.source().id).unwrap().is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn library_json_layout_is_pinned_since_older_and_newer_apps_read_it() {
        let file = LibraryFile {
            version: LIBRARY_VERSION,
            next_id: PhotoId(3),
            photos: Arc::new(vec![Photo {
                id: PhotoId(2),
                uri: "content://media/1".into(),
                name: "a.jpg".into(),
                added: 7,
                source: Some("photo-00000000000000aa-1".into()),
                edited: true,
                opened_as: None,
                key: None,
                aspect: None,
                meta: None,
                tags: BTreeSet::from([TagId::for_test(4)]),
            }]),
            tags: serde_json::from_value(serde_json::json!([{"id": 4, "name": "Goa"}])).unwrap(),
            set_aside: Arc::default(),
            other_copies_may_be_of_a_lost_library: false,
        };
        assert_eq!(
            serde_json::to_value(&file).unwrap(),
            serde_json::json!({
                "version": 2,
                "next_id": 3,
                "photos": [{
                    "id": 2,
                    "uri": "content://media/1",
                    "name": "a.jpg",
                    "added": 7,
                    "source": "photo-00000000000000aa-1",
                    "edited": true,
                    "tags": [4]
                }],
                "tags": [{"id": 4, "name": "Goa"}]
            })
        );
        let oldest: LibraryFile = serde_json::from_str(
            r#"{"version":1,"next_id":2,"photos":[{"id":1,"uri":"u","name":"n","added":0}]}"#,
        )
        .unwrap();
        assert_eq!(
            oldest.photos[0].source, None,
            "fields added later default when absent"
        );
    }
}
