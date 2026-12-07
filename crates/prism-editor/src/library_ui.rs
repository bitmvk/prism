//! The screens around the editor: the Library (where the app starts: the imported photos,
//! newest first, each showing its current edit), the import picker (the phone's photos by
//! album, with filters and multi-select) and Settings.
//!
//! Flow: Library → Add → picker → select → Done imports them without edits and returns to the
//! Library; a single photo opens straight in the editor instead.
//! Tapping a Library photo opens it in the editor. Its edits are saved to the library as each
//! undo step is made (a drag still under way is saved once it rests, see [`poll`]); leaving
//! the editor refreshes its thumbnail and lets go of the photo.
//!
//! The Library lays its photos out as bento bands ([`crate::bento`]), each photo at its own
//! aspect ratio ([`Photo::aspect`]: read from the file's headers in the background, refined by
//! its thumbnail), uncropped once that is known; only the bands near the viewport are built.
//! A long press (or Select) starts selecting: taps then toggle photos, and the action bar
//! exports them, copies one photo's edits, pastes them onto the others, resets their edits
//! or removes them from the library (never deleting the user's files). Export, paste and reset
//! work one photo at a time on a worker ([`crate::library_batch`]) while a progress bar shows.

use crate::bento::{self, Band, Layout};
use crate::jobs::{Job, Jobs};
use crate::library::{self, Library, Photo, THUMB_BUCKETS, Written};
use crate::library_batch::{self, Copied, Done, LeftOut};
use crate::media::{self, Access, Album, Exists, Media, MediaItem, MediaKind, Thumb};
use crate::export::ExportLocation;
use crate::settings::PhotoDrag;
use crate::{
    OpenFailure, State, ToastKind, export_ui, header_button, icon, modal_layers, pill_button,
    value_entry,
};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, El, FileDialogOptions, FileHandle, FileHandleProvider, GrowthSpec, Latest, Pixels,
    ScrollSpec, SurfaceFit, Tx, Waker, col, el, row, text,
};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::{Arc, Mutex, MutexGuard};
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{EditStore, IoError};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// Which screen is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Library,
    Picker,
    Settings,
    Editor,
}

/// Columns of the picker grid.
const PICKER_COLS: usize = 4;
/// The Library's width until its first layout measures it.
const LIBRARY_WIDTH: f32 = 390.0;
/// The aspect ratio a photo is laid out with until it is known.
const UNKNOWN_ASPECT: f32 = 1.0;
/// Photos whose aspect ratio one background job reads ([`LibraryUi::read_aspects`]).
const ASPECT_CHUNK: usize = 64;
/// Newly known aspect ratios are laid out (and saved) at most this often.
const ASPECT_COMMIT: Duration = Duration::from_millis(300);
/// Failures a batch's summary names; the rest are counted.
const FAILURES_SHOWN: usize = 3;
const GRID_GAP: f32 = 2.0;
/// Room under the Library grid's last row, so the Add button doesn't cover it.
const LIBRARY_GRID_BOTTOM: f32 = 96.0;
/// Memory the loaded thumbnails may take; the least recently shown go first. A thumbnail takes
/// 4 bytes a pixel: one in the 1024 bucket (a full-width tile on most phones) is up to 4 MB
/// (3 MB at 3:2), one in the 2048 bucket (a full-width tile on a tablet) up to 16 MB; a
/// screenful of small tiles (the 512 bucket) about 1 MB each. Room for two screens of the
/// largest tiles.
const THUMB_BYTES: usize = 128 << 20;
/// Thumbnails remembered at all (loaded or asked for), for the same order.
const THUMB_KEYS: usize = 4000;
/// Thumbnail jobs waiting at most; the longest-waiting (rows long scrolled past) are dropped.
const THUMB_QUEUE: usize = 240;
/// Threads loading thumbnails (developing them in the engine is one more, [`Thumbs`]).
const THUMB_THREADS: usize = 3;
/// Thumbnails last asked for that count as on screen: a develop of another is skipped. More
/// than a screenful of the smallest tiles.
const ON_SCREEN: usize = 64;
/// Develops of one thumbnail that fail before what is shown meanwhile stays.
const DEVELOP_TRIES: u32 = 3;
/// A failed thumbnail is tried again after this, doubling up to [`THUMB_RETRY_MAX`].
const THUMB_RETRY: Duration = if cfg!(test) {
    Duration::from_millis(20)
} else {
    Duration::from_secs(1)
};
const THUMB_RETRY_MAX: Duration = Duration::from_secs(60);
/// How long a drag's edits must rest before they are saved (a finished undo step is saved
/// at once).
const SAVE_DELAY: f64 = 0.8;
/// How often the picker checks whether access was granted while it waits for it.
const ACCESS_RECHECK: Duration = Duration::from_millis(600);
/// Originals that couldn't be checked are checked again after this (seconds), doubling up
/// to [`RECHECK_MAX`].
const RECHECK: f64 = 5.0;
const RECHECK_MAX: f64 = 120.0;
const DAY_SECS: i64 = 24 * 60 * 60;

/// The picker's date filter.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Within {
    #[default]
    Any,
    Days30,
    Year,
}

impl Within {
    const ALL: [Within; 3] = [Self::Any, Self::Days30, Self::Year];

    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any time",
            Self::Days30 => "Last 30 days",
            Self::Year => "Last 12 months",
        }
    }

    fn secs(self) -> Option<i64> {
        match self {
            Self::Any => None,
            Self::Days30 => Some(30 * DAY_SECS),
            Self::Year => Some(365 * DAY_SECS),
        }
    }
}

/// The picker's filters.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    /// File types shown; empty shows all.
    pub(crate) kinds: BTreeSet<MediaKind>,
    /// Hide photos already in the library.
    pub(crate) not_imported: bool,
    pub(crate) within: Within,
}

impl Filter {
    fn is_active(&self) -> bool {
        *self != Filter::default()
    }
}

/// The import picker's state.
#[derive(Default)]
pub(crate) struct Picker {
    /// Every photo on the phone the app may read, newest first; `None` until loaded.
    pub(crate) items: Option<Vec<MediaItem>>,
    /// Index into `items` by URI.
    by_uri: HashMap<String, usize>,
    pub(crate) albums: Vec<Album>,
    loading: Latest<Result<Vec<MediaItem>, String>>,
    pub(crate) error: Option<String>,
    /// Access was asked for once while this picker was open.
    asked: bool,
    /// The album shown (its id); `None` is All.
    pub(crate) album: Option<String>,
    pub(crate) albums_open: bool,
    pub(crate) filter_open: bool,
    pub(crate) filter: Filter,
    /// Indices into `items` the grid shows (album and filters applied).
    pub(crate) visible: Vec<usize>,
    /// Selected photos' URIs, in the order they were tapped.
    pub(crate) selected: Vec<String>,
    /// Files picked with the system's file picker, already copied into the library's
    /// originals: `(copy URI, name)`, imported along with `selected`.
    pub(crate) copied: Vec<(String, String)>,
}

/// The photos of one import, held out of the layout until every one's aspect ratio is read
/// (or turns out unreadable), so they join it in one relayout at their own shapes instead
/// of reflowing the Library as each header or thumbnail lands.
struct Placing {
    /// Its photos, shown together once `waiting` is empty.
    ids: Vec<u64>,
    /// Those whose aspect ratio is neither read nor known yet.
    waiting: HashSet<u64>,
    /// Shown when the photos appear.
    toast: Option<String>,
}

/// The Library's layout: kept between changes ([`Layout`]), and the last one made, keyed by a
/// hash of the photos, their aspect ratios and the width. A tile's `index` is into `ids`, the
/// photos laid out (the library's, less those being placed).
#[derive(Default)]
struct Bento {
    layout: Layout,
    key: u64,
    bands: Rc<Vec<Band>>,
    ids: Rc<Vec<u64>>,
}

/// The selected library photos: in the order tapped, with a set for quick lookups.
#[derive(Default)]
pub(crate) struct Selection {
    order: Vec<u64>,
    set: HashSet<u64>,
}

impl Selection {
    pub(crate) fn ids(&self) -> &[u64] {
        &self.order
    }

    pub(crate) fn len(&self) -> usize {
        self.order.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.set.contains(&id)
    }

    fn insert(&mut self, id: u64) {
        if self.set.insert(id) {
            self.order.push(id);
        }
    }

    fn toggle(&mut self, id: u64) {
        if self.set.remove(&id) {
            self.order.retain(|x| *x != id);
        } else {
            self.insert(id);
        }
    }

    fn set_all(&mut self, ids: impl IntoIterator<Item = u64>) {
        self.clear();
        for id in ids {
            self.insert(id);
        }
    }

    fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
    }
}

/// A thumbnail's aspect ratio.
fn aspect_of(w: u32, h: u32) -> f32 {
    w.max(1) as f32 / h.max(1) as f32
}

/// What a batch does to each photo.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatchKind {
    /// Renders each photo and asks where to save it, one photo at a time.
    Export,
    /// Pastes [`LibraryUi::copied`] onto each photo.
    Paste,
    /// Makes each photo's thumbnail from its original, then removes its edits.
    Reset,
}

/// An export, paste or reset on several library photos, one photo at a time on the batch
/// worker.
pub(crate) struct Batch {
    pub(crate) kind: BatchKind,
    /// Photos not started yet.
    todo: VecDeque<u64>,
    pub(crate) total: usize,
    /// Photos finished, skipped (stopped before they started) and failed (with why).
    pub(crate) done: usize,
    skipped: usize,
    failed: Vec<String>,
    /// Exports saved with something left out.
    warnings: usize,
    /// Jobs queued or running.
    in_flight: usize,
    /// The edits a paste puts on.
    copied: Option<Arc<Copied>>,
    /// Photos a reset reset along with those selected (sharing their record).
    also_reset: usize,
    /// An export whose HEIC default this phone can't write, done as JPEG instead.
    heic_as_jpeg: bool,
}

impl Batch {
    /// Photos handled so far (finished, skipped or failed).
    fn handled(&self) -> usize {
        self.done + self.skipped + self.failed.len()
    }
}

/// What a thumbnail job gives.
pub(crate) enum Loaded {
    /// The thumbnail at its bucket (or the best there is).
    Done(Thumb),
    /// Smaller than its bucket for now (a raw's preview while the engine couldn't develop it):
    /// shown, not kept on disk, and asked for again later.
    Interim(Thumb),
    /// Needs the engine (a raw whose previews are too small, or an edit): `shown` meanwhile,
    /// then the develop on the develop worker ([`Thumbs::queue_develops`]).
    Develop(Option<Thumb>, DevelopFn),
    /// Not made: its tile left the screen before its develop started.
    Skipped,
}

/// A thumbnail's develop in the engine at a bucket: `Ok(None)` while the engine is the
/// editor's. Keeps what it makes on disk.
pub(crate) type DevelopFn = Box<dyn FnOnce(&Develop, u32) -> Result<Option<Thumb>, String> + Send>;

/// Background thumbnail loading (library and picker): views ask for thumbnails as their rows
/// are built ([`Thumbs::get`]), each at the bucket its tile needs ([`library::thumb_bucket`]);
/// `poll` queues what was asked for and lands what is done. A thumbnail asked for above the
/// smallest bucket loads the smallest first, then the sharp one into the same image (the view
/// doesn't jump). Loaded ones stay within [`THUMB_BYTES`]; a failed one is tried again, later
/// each time.
///
/// Thumbnails that need the engine ([`Loaded::Develop`]) are developed one at a time on their
/// own worker, apart from the threads reading files, once at the largest bucket asked (the
/// smaller ones are made from it). A develop holds the render lock only while it runs, so an
/// editor open waits for one at most, and later ones see the open and stop. One whose tile
/// left the screen meanwhile is skipped.
///
/// Jobs are keyed `key`, generation and bucket ([`job_key`]): [`Thumbs::push_front`] starts a
/// new generation of a key, and a job of an older one (started before an edit or a reset) is
/// dropped when it lands.
pub(crate) struct Thumbs {
    jobs: Jobs<Loaded>,
    /// The develop worker: one thread, as the engine develops one photo at a time.
    develops: Jobs<Loaded>,
    /// Develops landed with a thumbnail job, waiting for [`Thumbs::queue_develops`]:
    /// key, generation, what is shown meanwhile, and the develop.
    to_develop: Vec<(String, u64, Option<Thumb>, DevelopFn)>,
    /// Keys whose develop failed, and how often (a raw the engine can't read). After
    /// [`DEVELOP_TRIES`] what is shown stays.
    develop_failures: HashMap<String, u32>,
    /// The keys most recently asked for ([`ON_SCREEN`]): a develop of another is skipped.
    on_screen: Arc<Mutex<HashSet<String>>>,
    pixels: RefCell<HashMap<String, Pixels>>,
    /// Keys asked for since the last [`Thumbs::queue_wanted`], with the physical pixels on the
    /// long edge of each tile.
    wanted: RefCell<Vec<(String, f32)>>,
    /// The pixels each key was last asked at.
    want: HashMap<String, f32>,
    /// Keys queued, loading or developing, with the bucket.
    queued: HashMap<String, u32>,
    /// Loaded keys: their bytes and bucket; and the bytes' sum.
    sizes: HashMap<String, (usize, u32)>,
    bytes: usize,
    /// Least recently asked for first.
    order: VecDeque<String>,
    /// Failed keys: failures so far and when to try again.
    failed: HashMap<String, (u32, Instant)>,
    /// Each key's generation (0 until [`Thumbs::push_front`]).
    gens: HashMap<String, u64>,
}

impl Default for Thumbs {
    fn default() -> Self {
        Self {
            jobs: Jobs::new("prism-thumbs", THUMB_THREADS),
            develops: Jobs::new("prism-develop", 1),
            to_develop: Vec::new(),
            develop_failures: HashMap::new(),
            on_screen: Arc::default(),
            pixels: RefCell::new(HashMap::new()),
            wanted: RefCell::new(Vec::new()),
            want: HashMap::new(),
            queued: HashMap::new(),
            sizes: HashMap::new(),
            bytes: 0,
            order: VecDeque::new(),
            failed: HashMap::new(),
            gens: HashMap::new(),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// A thumbnail job's key: the thumbnail's key, generation and bucket.
fn job_key(key: &str, generation: u64, bucket: u32) -> String {
    format!("{key}\u{1f}{generation}\u{1f}{bucket}")
}

/// The parts of a [`job_key`].
fn split_job_key(job: &str) -> Option<(&str, u64, u32)> {
    let mut parts = job.rsplitn(3, '\u{1f}');
    let bucket = parts.next()?.parse().ok()?;
    let generation = parts.next()?.parse().ok()?;
    Some((parts.next()?, generation, bucket))
}

/// Whether job key `job` is one of thumbnail `key`.
fn is_job_of(job: &str, key: &str) -> bool {
    split_job_key(job).is_some_and(|(k, ..)| k == key)
}

/// The long edge a thumbnail at `bucket` for a tile `px` physical pixels on its long edge must
/// reach to look sharp ([`library::THUMB_SLACK`]); a smaller raw preview is developed instead.
fn needed(px: f32, bucket: u32) -> u32 {
    (px * library::THUMB_SLACK).min(bucket as f32).ceil() as u32
}

impl Thumbs {
    /// The image for `key`, asking for it to be loaded for `px` physical pixels on its long
    /// edge ([`library::thumb_bucket`]). It fills in when it lands, and sharpens if it first
    /// lands smaller, without the view running again.
    fn get(&self, key: &str, px: f32) -> Pixels {
        self.wanted.borrow_mut().push((key.to_string(), px));
        self.pixels
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .clone()
    }

    /// The image shown for `key`, when it shows one.
    fn shown(&self, key: &str) -> Option<Pixels> {
        let pixels = self.pixels.borrow();
        pixels.get(key).filter(|p| p.size() != (0, 0)).cloned()
    }

    /// Shows `t` for `key` at once, until its job lands (not counted against
    /// [`THUMB_BYTES`] meanwhile).
    fn show_now(&self, key: &str, t: Thumb) {
        self.pixels
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .set(t.width, t.height, t.rgba);
    }

    /// The bucket `key` was last asked at (the smallest when never).
    fn bucket(&self, key: &str) -> u32 {
        self.want
            .get(key)
            .map_or(THUMB_BUCKETS[0], |&px| library::thumb_bucket(px))
    }

    /// Queues `job` for `key` at `bucket` ahead of everything else, replacing any queued one
    /// and starting a new generation: a job of `key` already running is dropped when it lands.
    fn push_front(&mut self, key: String, bucket: u32, job: Job<Thumb>) {
        let generation = self.gens.entry(key.clone()).or_default();
        *generation += 1;
        let job_key = job_key(&key, *generation, bucket);
        self.queued.insert(key.clone(), bucket);
        self.failed.remove(&key);
        self.develop_failures.remove(&key);
        self.to_develop.retain(|(k, ..)| *k != key);
        self.develops.with_queue(|q| q.retain(|(k, _)| !is_job_of(k, &key)));
        self.jobs.with_queue(|q| {
            q.retain(|(k, _)| !is_job_of(k, &key));
            q.push_front((job_key, Box::new(move || job().map(Loaded::Done))));
        });
    }

    /// Queues the thumbnails asked for since the last call, building each new one's job at a
    /// bucket and the long edge it must reach ([`needed`]) with `job`. The newest asks go first
    /// (rows just scrolled into view). Returns how soon a failed one asked for may be tried
    /// again.
    fn queue_wanted(
        &mut self,
        job: impl Fn(&str, u32, u32) -> Option<Job<Loaded>>,
    ) -> Option<Duration> {
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        if wanted.is_empty() {
            return None;
        }
        // Each key once, at the largest size asked, in the order last asked.
        let mut asked: HashMap<String, f32> = HashMap::new();
        let mut keys: Vec<String> = Vec::new();
        for (key, px) in wanted.into_iter().rev() {
            let p = asked.entry(key.clone()).or_insert_with(|| {
                keys.push(key.clone());
                px
            });
            *p = p.max(px);
        }
        keys.reverse();
        let now = Instant::now();
        let mut retry: Option<Duration> = None;
        let mut front: Vec<String> = Vec::new();
        let mut new: Vec<(String, Job<Loaded>)> = Vec::new();
        for key in keys {
            let px = asked[&key];
            let bucket = library::thumb_bucket(px);
            self.want.insert(key.clone(), px);
            self.order.retain(|k| *k != key);
            self.order.push_back(key.clone());
            let loaded = self.sizes.get(&key).map(|&(_, b)| b);
            if loaded.is_some_and(|b| b >= bucket) {
                continue;
            }
            if self.queued.contains_key(&key) {
                front.push(key);
                continue;
            }
            if let Some((_, at)) = self.failed.get(&key)
                && *at > now
            {
                let wait = *at - now;
                retry = Some(retry.map_or(wait, |r| r.min(wait)));
                continue;
            }
            // Nothing shown yet: the smallest first (quick), then this bucket.
            let b = if loaded.is_none() {
                THUMB_BUCKETS[0]
            } else {
                bucket
            };
            if let Some(j) = job(&key, b, needed(px, b)) {
                self.queued.insert(key.clone(), b);
                let generation = self.gens.get(&key).copied().unwrap_or(0);
                new.push((job_key(&key, generation, b), j));
            }
        }
        *lock(&self.on_screen) = self.order.iter().rev().take(ON_SCREEN).cloned().collect();
        let dropped = self.jobs.with_queue(|q| {
            let mut moved = Vec::new();
            for key in &front {
                if let Some(at) = q.iter().position(|(k, _)| is_job_of(k, key)) {
                    moved.extend(q.remove(at));
                }
            }
            for j in new.into_iter().rev().chain(moved.into_iter().rev()) {
                q.push_front(j);
            }
            let mut dropped = Vec::new();
            while q.len() > THUMB_QUEUE {
                dropped.extend(q.pop_back().map(|(k, _)| k));
            }
            dropped
        });
        for k in dropped {
            if let Some((key, ..)) = split_job_key(&k) {
                self.queued.remove(key);
            }
        }
        self.evict();
        retry
    }

    /// Lands finished thumbnails and develops. Returns whether any job finished, and each
    /// landed key with its size. One landed below the bucket last asked for is asked for again
    /// (at that bucket, by the next [`Thumbs::queue_wanted`]); one needing a develop waits for
    /// [`Thumbs::queue_develops`].
    fn land(&mut self) -> (bool, Vec<(String, u32, u32)>) {
        let mut done = self.jobs.take_done();
        let developed = self.develops.take_done();
        let developed_keys: HashSet<String> = developed.iter().map(|(k, _)| k.clone()).collect();
        done.extend(developed);
        let any = !done.is_empty();
        let mut landed = Vec::new();
        for (job, r) in done {
            let Some((key, generation, bucket)) = split_job_key(&job) else {
                continue;
            };
            let key = key.to_string();
            if generation != self.gens.get(&key).copied().unwrap_or(0) {
                // Started before an edit or reset: what it read is out of date.
                continue;
            }
            if developed_keys.contains(&job) && matches!(r, Ok(Loaded::Interim(_)) | Err(_)) {
                *self.develop_failures.entry(key.clone()).or_default() += 1;
            }
            let (t, loaded) = match r {
                Ok(Loaded::Done(t)) => (t, bucket),
                // Counts as below every bucket, so it is asked for again.
                Ok(Loaded::Interim(t)) => (t, 0),
                Ok(Loaded::Develop(shown, develop)) => {
                    // Stays queued until its develop lands.
                    if let Some(t) = &shown {
                        self.show(&key, t.clone(), 0, &mut landed);
                    }
                    self.to_develop.push((key, generation, shown, develop));
                    continue;
                }
                Ok(Loaded::Skipped) => {
                    // Asked for again when its tile is shown again.
                    self.queued.remove(&key);
                    continue;
                }
                Err(e) => {
                    self.queued.remove(&key);
                    self.note_failure(&key, &e);
                    continue;
                }
            };
            self.queued.remove(&key);
            if loaded == 0 {
                self.note_failure(&key, "its raw can't be developed yet");
            } else {
                self.failed.remove(&key);
            }
            self.show(&key, t, loaded, &mut landed);
            if self.bucket(&key) > loaded {
                let px = self.want.get(&key).copied().unwrap_or(0.0);
                self.wanted.borrow_mut().push((key, px));
            }
        }
        self.evict();
        (any, landed)
    }

    /// Shows `t` for `key`, loaded at bucket `loaded` (0: below every bucket).
    fn show(&mut self, key: &str, t: Thumb, loaded: u32, landed: &mut Vec<(String, u32, u32)>) {
        landed.push((key.to_string(), t.width, t.height));
        let size = t.rgba.len();
        self.pixels
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .set(t.width, t.height, t.rgba);
        self.bytes += size;
        if let Some((old, _)) = self.sizes.insert(key.to_string(), (size, loaded)) {
            self.bytes -= old;
        }
        if !self.order.iter().any(|k| k == key) {
            self.order.push_back(key.to_string());
        }
    }

    /// Queues the develops landed since the last call on the develop worker, each at the
    /// largest bucket its key was asked at, with the engine `develop` (`None`: not up, or busy
    /// finishing an export; they are tried again later). A develop whose tile left the screen
    /// by the time it starts is skipped. One that fails keeps what is shown meanwhile for now
    /// (an interim), for good after [`DEVELOP_TRIES`].
    fn queue_develops(&mut self, develop: Option<Develop>) {
        for (key, generation, shown, f) in std::mem::take(&mut self.to_develop) {
            let Some(d) = develop.clone() else {
                self.queued.remove(&key);
                self.note_failure(&key, "the engine is busy");
                let px = self.want.get(&key).copied().unwrap_or(0.0);
                self.wanted.borrow_mut().push((key, px));
                continue;
            };
            let bucket = self.bucket(&key);
            self.queued.insert(key.clone(), bucket);
            let last = self.develop_failures.get(&key).copied().unwrap_or(0) + 1 >= DEVELOP_TRIES;
            let on_screen = self.on_screen.clone();
            let job = job_key(&key, generation, bucket);
            self.develops.push_back(
                job,
                Box::new(move || {
                    if !lock(&on_screen).contains(&key) {
                        return Ok(Loaded::Skipped);
                    }
                    match (f(&d, bucket), shown) {
                        (Ok(Some(t)), _) => Ok(Loaded::Done(t)),
                        // The editor took the engine: it lets go of every thumbnail, and asks
                        // again on its way out.
                        (Ok(None), _) => Ok(Loaded::Skipped),
                        (Err(e), Some(t)) if last => {
                            eprintln!("prism: can't develop a thumbnail of {key}: {e}");
                            Ok(Loaded::Done(t))
                        }
                        (Err(_), Some(t)) => Ok(Loaded::Interim(t)),
                        (Err(e), None) => Err(format!("developing it failed: {e}")),
                    }
                }),
            );
        }
    }

    /// Notes that `key` failed (`e`): it is tried again later each time.
    fn note_failure(&mut self, key: &str, e: &str) {
        let tries = self.failed.get(key).map_or(0, |f| f.0) + 1;
        let wait = THUMB_RETRY
            .saturating_mul(1 << (tries - 1).min(16))
            .min(THUMB_RETRY_MAX);
        if tries == 1 {
            eprintln!("prism: no thumbnail for {key} yet: {e}");
        }
        self.failed
            .insert(key.to_string(), (tries, Instant::now() + wait));
    }

    /// Drops the least recently asked for beyond the memory and key limits.
    fn evict(&mut self) {
        while self.bytes > THUMB_BYTES || self.order.len() > THUMB_KEYS {
            let Some(k) = self.order.pop_front() else {
                break;
            };
            self.pixels.borrow_mut().remove(&k);
            self.want.remove(&k);
            self.develop_failures.remove(&k);
            if let Some((size, _)) = self.sizes.remove(&k) {
                self.bytes -= size;
            }
        }
    }

    /// Forgets `key` so it is loaded again when next asked for.
    fn forget(&mut self, key: &str) {
        if let Some((size, _)) = self.sizes.remove(key) {
            self.bytes -= size;
        }
        self.failed.remove(key);
        self.develop_failures.remove(key);
    }

    /// Stops showing `key`'s image (its view goes blank) and forgets it, so it is loaded again
    /// into the same view when next asked for.
    fn blank(&mut self, key: &str) {
        self.forget(key);
        if let Some(px) = self.pixels.borrow().get(key) {
            px.set(0, 0, Vec::new());
        }
    }

    /// Lets go of every thumbnail and drops the queued jobs and develops (the editor needs the
    /// memory and the engine). Generations stay: a job still running is of the current one,
    /// and may land.
    fn clear(&mut self) {
        self.jobs.clear();
        self.develops.clear();
        self.to_develop.clear();
        self.develop_failures.clear();
        lock(&self.on_screen).clear();
        self.pixels.borrow_mut().clear();
        self.wanted.borrow_mut().clear();
        self.want.clear();
        self.queued.clear();
        self.sizes.clear();
        self.bytes = 0;
        self.order.clear();
        self.failed.clear();
    }

    fn set_waker(&self, waker: Waker) {
        self.jobs.set_waker(waker.clone());
        self.develops.set_waker(waker);
    }
}

/// Everything the Library, picker and Settings screens keep.
pub(crate) struct LibraryUi {
    pub(crate) screen: Screen,
    pub(crate) library: Library,
    pub(crate) media: Arc<dyn Media>,
    /// The library photo in the editor: always the one in `State::rec`, `None` when that is
    /// no library photo (or there is none).
    pub(crate) editing: Option<u64>,
    /// The library photo being opened, and the open generation opening it.
    opening: Option<(u64, u64)>,
    /// The platform's folder picker for the export location is open
    /// ([`Media::pick_export_folder`]); `poll` looks for its answer.
    picking_folder: bool,
    /// The library photo tapped while an export of a closed photo was finishing
    /// ([`State::finishing_export`]); `poll` opens it once that is done.
    pending_open: Option<u64>,
    /// `State::edit_rev` of `editing` known to be on disk, and last queued for saving.
    saved_rev: u64,
    queued_rev: u64,
    /// The newest `edit_rev` seen while a gesture is under way, and when (clock seconds), to
    /// save it once it rests.
    seen_rev: (u64, f64),
    /// Library photos whose original is gone.
    pub(crate) missing: HashSet<u64>,
    /// Library photos whose original couldn't be checked; checked again at `recheck`.
    unknown: HashSet<u64>,
    missing_check: Latest<Vec<(u64, Exists)>>,
    /// When (clock seconds) to check `unknown` again, and the wait after that.
    recheck: Option<f64>,
    recheck_wait: f64,
    /// [`Media::access`] and [`Media::resumes`] as of the last check of the originals.
    checked: (Access, u64),
    /// Library multi-select: on, and the photos selected.
    pub(crate) selecting: bool,
    pub(crate) selection: Selection,
    /// The confirm dialogs of Remove and Reset edits are open, and Paste's (with how many
    /// photos it would replace edits on).
    pub(crate) confirm_delete: bool,
    pub(crate) confirm_reset: bool,
    pub(crate) confirm_paste: Option<usize>,
    /// Edits copied from a library photo, to paste onto others.
    pub(crate) copied: Option<Arc<Copied>>,
    /// The export, paste or reset running on the selected photos.
    pub(crate) batch: Option<Batch>,
    batch_jobs: Jobs<Done>,
    /// Photos whose aspect ratio is to be read from their files' headers, oldest wish
    /// first, and every photo ever queued (each is read once a launch).
    aspect_todo: VecDeque<u64>,
    aspect_asked: HashSet<u64>,
    /// Reads aspect ratios, [`ASPECT_CHUNK`] photos per job, one job at a time: each photo
    /// read, with its aspect ratio unless its headers couldn't tell.
    aspect_jobs: Jobs<Vec<(u64, Option<f32>)>>,
    /// The photos the aspect job in flight reads.
    aspect_reading: Vec<u64>,
    /// Imports held out of the layout ([`Placing`]).
    placing: Vec<Placing>,
    /// Toasts of imports that just joined the layout, for `poll` to show.
    placed_toasts: Vec<String>,
    /// Aspect ratios found (read or from thumbnails) and not yet in the library, and when
    /// the last were put there ([`ASPECT_COMMIT`]).
    aspect_found: Vec<(u64, f32)>,
    aspect_committed: Option<Instant>,
    /// The layout.
    bento: RefCell<Bento>,
    /// The Library's "Allow photo access" was tapped.
    access_asked: bool,
    /// Files picked with the system's file picker being copied into the library, one job per
    /// pick (numbered by `copy_batches`), one after another.
    copying: Jobs<Vec<(String, String)>>,
    copy_batches: u64,
    /// Content keys of library photos' files being computed ([`Photo::key`]), one job per
    /// photo (keyed by its id), one at a time. `None`: a file a re-editable export embeds
    /// rather than links, keyed when it is first opened.
    keys: Jobs<(u64, Option<String>)>,
    pub(crate) picker: Picker,
    thumbs: Thumbs,
    /// The window's physical pixels per point (set by the app's view): thumbnails are loaded
    /// at the size their tiles take on screen.
    pub(crate) scale: std::cell::Cell<f32>,
    /// The photo flying from its tile onto the editor's stage, while it flies and until the
    /// editor shows the photo itself.
    flight: Option<Flight>,
    /// Where the Library's grid was last scrolled to (its viewport forgets it once the editor
    /// replaces it), and that offset while it is to be restored ([`poll`]).
    scroll_y: Rc<std::cell::Cell<f32>>,
    restore_scroll: Option<f32>,
    /// Called as each thumbnail develop starts ([`Develop`]).
    #[cfg(test)]
    pub(crate) develop_started: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl LibraryUi {
    pub(crate) fn new(app_dir: Option<&Path>, media: Arc<dyn Media>) -> Self {
        let checked = (media.access(), media.resumes());
        let mut ui = Self {
            screen: Screen::Library,
            library: Library::load(app_dir),
            media,
            editing: None,
            opening: None,
            pending_open: None,
            picking_folder: false,
            saved_rev: 0,
            queued_rev: 0,
            seen_rev: (0, 0.0),
            missing: HashSet::new(),
            unknown: HashSet::new(),
            missing_check: Latest::default(),
            recheck: None,
            recheck_wait: RECHECK,
            checked,
            selecting: false,
            selection: Selection::default(),
            confirm_delete: false,
            confirm_reset: false,
            confirm_paste: None,
            copied: None,
            batch: None,
            batch_jobs: Jobs::new("prism-batch", 1),
            aspect_todo: VecDeque::new(),
            aspect_asked: HashSet::new(),
            aspect_jobs: Jobs::new("prism-aspects", 1),
            aspect_found: Vec::new(),
            aspect_committed: None,
            aspect_reading: Vec::new(),
            placing: Vec::new(),
            placed_toasts: Vec::new(),
            bento: RefCell::new(Bento::default()),
            access_asked: false,
            copying: Jobs::new("prism-copy", 1),
            copy_batches: 0,
            keys: Jobs::new("prism-keys", 1),
            picker: Picker::default(),
            thumbs: Thumbs::default(),
            scale: std::cell::Cell::new(1.0),
            flight: None,
            scroll_y: Rc::default(),
            restore_scroll: None,
            #[cfg(test)]
            develop_started: None,
        };
        ui.check_originals();
        let unkeyed: Vec<u64> = ui
            .library
            .photos()
            .iter()
            .filter(|p| p.key.is_none())
            .map(|p| p.id)
            .collect();
        ui.compute_keys(&unkeyed);
        let unknown: Vec<u64> = ui
            .library
            .photos()
            .iter()
            .filter(|p| p.aspect.is_none())
            .map(|p| p.id)
            .collect();
        ui.want_aspects(&unknown, false);
        ui
    }

    /// Queues photos `ids` whose aspect ratio isn't known for [`LibraryUi::read_aspects`];
    /// with `first`, ahead of those queued (a new import).
    fn want_aspects(&mut self, ids: &[u64], first: bool) {
        let new: Vec<u64> = ids
            .iter()
            .copied()
            .filter(|id| self.aspect_asked.insert(*id))
            .collect();
        if first {
            for id in new.into_iter().rev() {
                self.aspect_todo.push_front(id);
            }
        } else {
            self.aspect_todo.extend(new);
        }
    }

    /// Reads, in the background, the aspect ratios of the next [`ASPECT_CHUNK`] photos
    /// queued, from their files' headers ([`media::header_aspect`]), when nothing else is
    /// loading (no other aspect job, no thumbnails, no batch); photos being placed are read
    /// at once. A photo whose headers can't be read gets its aspect ratio from its thumbnail
    /// when that is shown.
    fn read_aspects(&mut self) {
        let busy = self.thumbs.jobs.busy() || self.batch.is_some();
        if self.aspect_jobs.busy() || (busy && self.placing.is_empty()) {
            return;
        }
        let mut files = Vec::new();
        while files.len() < ASPECT_CHUNK
            && let Some(id) = self.aspect_todo.pop_front()
        {
            if let Some(p) = self.library.get(id).filter(|p| p.aspect.is_none()) {
                let file = Original {
                    media: self.media.clone(),
                    originals: self.library.originals_dir(),
                    uri: p.uri.clone(),
                };
                files.push((id, FileHandle::from_provider(p.name.clone(), file)));
            }
        }
        if files.is_empty() {
            return;
        }
        self.aspect_reading = files.iter().map(|(id, _)| *id).collect();
        self.aspect_jobs.push_back(
            "aspects".into(),
            Box::new(move || {
                Ok(files
                    .iter()
                    .map(|(id, f)| (*id, media::header_aspect(f).ok()))
                    .collect())
            }),
        );
    }

    /// Holds the just imported photos `ids` out of the layout until all their aspect ratios
    /// are read ([`Placing`]); `toast` is shown when they appear. Returns `toast` back when
    /// nothing needs reading, to show now.
    fn place(&mut self, ids: &[u64], toast: Option<String>) -> Option<String> {
        let library = &self.library;
        let waiting: HashSet<u64> = ids
            .iter()
            .copied()
            .filter(|id| library.get(*id).is_some_and(|p| p.aspect.is_none()))
            .collect();
        if waiting.is_empty() {
            return toast;
        }
        self.placing.push(Placing {
            ids: ids.to_vec(),
            waiting,
            toast,
        });
        None
    }

    /// Lands an aspect job's answers: the ratios found, and the photos read stop waiting
    /// ([`Placing::waiting`]).
    fn land_aspects(&mut self, read: Vec<(u64, Option<f32>)>) {
        self.aspect_reading.clear();
        for (id, aspect) in read {
            for p in &mut self.placing {
                p.waiting.remove(&id);
            }
            if let Some(a) = aspect {
                self.aspect_found.push((id, a));
            }
        }
    }

    /// Lands a failed aspect job: none of its photos were read, and they stop waiting.
    fn fail_aspects(&mut self) {
        let read = std::mem::take(&mut self.aspect_reading);
        self.land_aspects(read.into_iter().map(|id| (id, None)).collect());
    }

    /// Releases the imports whose photos are all read into the layout, queueing their
    /// toasts. True when any was released.
    fn release_placed(&mut self) -> bool {
        // Photos removed meanwhile, or whose aspect ratio came another way (a thumbnail,
        // the editor), stop waiting.
        let library = &self.library;
        for p in &mut self.placing {
            p.ids.retain(|id| library.get(*id).is_some());
            p.waiting
                .retain(|id| library.get(*id).is_some_and(|p| p.aspect.is_none()));
        }
        let before = self.placing.len();
        let toasts = &mut self.placed_toasts;
        self.placing.retain_mut(|p| {
            if !p.waiting.is_empty() {
                return true;
            }
            toasts.extend(p.toast.take());
            false
        });
        self.placing.len() != before
    }

    /// Photos held out of the layout ([`Placing`]).
    fn held(&self) -> HashSet<u64> {
        self.placing.iter().flat_map(|p| p.ids.iter().copied()).collect()
    }

    /// Puts the aspect ratios found into the library (saved, and laid out at the next view)
    /// at most every [`ASPECT_COMMIT`], so a stream of them re-lays the bands a few times a
    /// second at most; photos that were being placed join it at once, with theirs. True when
    /// the view changed.
    fn commit_aspects(&mut self, tx: &mut Tx) -> bool {
        let placed = self.release_placed();
        if self.aspect_found.is_empty() {
            return placed;
        }
        // Photos that just left `placing` join the layout now, with their aspect ratios.
        if let Some(at) = self.aspect_committed
            && !placed
        {
            let since = at.elapsed();
            if since < ASPECT_COMMIT {
                tx.wake_after(ASPECT_COMMIT - since);
                return false;
            }
        }
        self.library
            .set_aspects(&std::mem::take(&mut self.aspect_found));
        self.aspect_committed = Some(Instant::now());
        true
    }

    /// The layout made by the last [`LibraryUi::bands`] (the view's rows read it), and the
    /// photos its tiles index.
    fn bento_bands(&self) -> (Rc<Vec<Band>>, Rc<Vec<u64>>) {
        let b = self.bento.borrow();
        (b.bands.clone(), b.ids.clone())
    }

    /// The layout of the library at `width`, laid again (from the first band that changed)
    /// only when a photo, an aspect ratio or the width changed. Photos being placed are left
    /// out ([`LibraryUi::placing`]).
    fn bands(&self, width: f32) -> Rc<Vec<Band>> {
        let held = self.held();
        let photos: Vec<&Photo> = self
            .library
            .photos()
            .iter()
            .filter(|p| !held.contains(&p.id))
            .collect();
        let aspects: Vec<f32> = photos
            .iter()
            .map(|p| p.aspect.unwrap_or(UNKNOWN_ASPECT))
            .collect();
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            width.to_bits().hash(&mut h);
            for (p, a) in photos.iter().zip(&aspects) {
                (p.id, a.to_bits()).hash(&mut h);
            }
            h.finish()
        };
        let mut b = self.bento.borrow_mut();
        if b.key != key || (b.bands.is_empty() && !photos.is_empty()) {
            b.bands = Rc::new(b.layout.update(&aspects, width));
            b.ids = Rc::new(photos.iter().map(|p| p.id).collect());
            b.key = key;
        }
        b.bands.clone()
    }

    /// Computes, in the background, the content keys of photos `ids`' files that a
    /// re-editable export would link (raws, TIFF and the like; read once, streamed). Files
    /// it embeds instead (JPEG, PNG, …) are only sniffed, and keyed when first opened, so the
    /// library never hashes every JPEG. One that can't be read now gets its key when opened.
    fn compute_keys(&self, ids: &[u64]) {
        for &id in ids {
            let Some(p) = self.library.get(id) else {
                continue;
            };
            let file = Original {
                media: self.media.clone(),
                originals: self.library.originals_dir(),
                uri: p.uri.clone(),
            };
            self.keys.push_back(
                format!("key:{id}"),
                Box::new(move || {
                    use std::io::Read;
                    let mut r = file.reader().map_err(|e| e.to_string())?;
                    let mut head = Vec::with_capacity(16);
                    (&mut r)
                        .take(16)
                        .read_to_end(&mut head)
                        .map_err(|e| e.to_string())?;
                    if crate::nd_export::embeddable_mime(&head).is_some() {
                        return Ok((id, None));
                    }
                    let key = crate::content_key_of(head.as_slice().chain(r))
                        .map_err(|e| e.to_string())?;
                    Ok((id, Some(key.0)))
                }),
            );
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.library.set_waker(waker.clone());
        self.missing_check.set_waker(waker.clone());
        self.copying.set_waker(waker.clone());
        self.keys.set_waker(waker.clone());
        self.batch_jobs.set_waker(waker.clone());
        self.aspect_jobs.set_waker(waker.clone());
        self.picker.loading.set_waker(waker.clone());
        self.thumbs.set_waker(waker);
    }

    /// Checks, in the background, which library photos' originals are still there (one
    /// query for them all). A newer check replaces one still running.
    fn check_originals(&mut self) {
        let photos: Vec<(u64, String)> = self
            .library
            .photos()
            .iter()
            .map(|p| (p.id, p.uri.clone()))
            .collect();
        self.recheck = None;
        if photos.is_empty() {
            return;
        }
        let media = self.media.clone();
        let originals = self.library.originals_dir();
        self.missing_check.request(photos, move |photos| {
            crate::guard(
                move || {
                    Ok::<_, String>(originals_exist(
                        media.as_ref(),
                        originals.as_deref(),
                        &photos,
                    ))
                },
                |p| p,
            )
            // A panicked check knows nothing.
            .unwrap_or_default()
        });
    }

    /// Library photos whose original couldn't be checked (tests).
    #[cfg(test)]
    pub(crate) fn unknown(&self) -> &HashSet<u64> {
        &self.unknown
    }

    /// Work in flight that tests wait on. (A [`Latest`] stops being pending once its answer
    /// is ready, before `poll` takes it: tests wait on the answer's effect too.)
    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.library.writing()
            || self.missing_check.is_pending()
            || self.copying.busy()
            || self.keys.busy()
            || self.batch_jobs.busy()
            || self.aspect_jobs.busy()
            || !self.aspect_todo.is_empty()
            || !self.aspect_found.is_empty()
            || self.picker.loading.is_pending()
            || self.thumbs.jobs.busy()
            || self.thumbs.develops.busy()
            || !self.thumbs.to_develop.is_empty()
    }

    /// Re-applies the picker's album and filters.
    pub(crate) fn refilter(&mut self) {
        let p = &mut self.picker;
        let Some(items) = &p.items else {
            p.visible.clear();
            return;
        };
        let now = now_secs();
        let lib = &self.library;
        p.visible = items
            .iter()
            .enumerate()
            .filter(|(_, it)| p.album.as_ref().is_none_or(|a| *a == it.album_id))
            .filter(|(_, it)| p.filter.kinds.is_empty() || p.filter.kinds.contains(&it.kind))
            .filter(|(_, it)| !p.filter.not_imported || !lib.contains_uri(&it.uri))
            .filter(|(_, it)| p.filter.within.secs().is_none_or(|s| it.date >= now - s))
            .map(|(i, _)| i)
            .collect();
    }

    /// Some library photo is read from the phone's photos (not a copy).
    fn uses_media(&self) -> bool {
        self.library
            .photos()
            .iter()
            .any(|p| Library::copy_name(&p.uri).is_none())
    }
}

/// Whether each photo's original is there: a copy in the library's `originals` folder, or a
/// media item (asked all at once).
fn originals_exist(
    media: &dyn Media,
    originals: Option<&Path>,
    photos: &[(u64, String)],
) -> Vec<(u64, Exists)> {
    let mut out = Vec::with_capacity(photos.len());
    let mut asked: Vec<(u64, String)> = Vec::new();
    for (id, uri) in photos {
        match (Library::copy_name(uri), originals) {
            (Some(name), Some(dir)) => out.push((*id, media::file_exists(&dir.join(name)))),
            (Some(_), None) => out.push((*id, Exists::Gone)),
            (None, _) => asked.push((*id, uri.clone())),
        }
    }
    if !asked.is_empty() {
        let uris: Vec<String> = asked.iter().map(|(_, u)| u.clone()).collect();
        let found = media.exists(&uris);
        out.extend(
            asked
                .iter()
                .enumerate()
                .map(|(i, (id, _))| (*id, found.get(i).copied().unwrap_or(Exists::Unknown))),
        );
    }
    out
}

/// A library photo's original, opened when it is read (on the open worker, never the UI
/// thread).
struct Original {
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    uri: String,
}

impl FileHandleProvider for Original {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        let handle = match (Library::copy_name(&self.uri), &self.originals) {
            (Some(name), Some(dir)) => FileHandle::from_path(dir.join(name)),
            (Some(_), None) => return Err(std::io::Error::other("the photo is no longer there")),
            (None, _) => self
                .media
                .open(&self.uri, "")
                .map_err(std::io::Error::other)?,
        };
        handle.reader()
    }
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// The job loading picker thumbnail `uri` (of `kind`; `listed` when that comes from the
/// photo's MIME type, else the file is looked at, [`media::is_raw`]) at `bucket`: the system's
/// thumbnail unless it is a raw or smaller than `need` ([`system_thumb`]), else one decoded
/// earlier (kept in `cache`), else decoded now (by the platform when the app can't: a HEIC)
/// and kept, else the system's smaller one. A raw shows its embedded preview, else the
/// system's thumbnail, else a placeholder: the picker never develops (it would hold the
/// engine for photos merely scrolled past).
fn pick_thumb_job(
    media: Arc<dyn Media>,
    uri: String,
    kind: MediaKind,
    listed: bool,
    cache: Option<PathBuf>,
    bucket: u32,
    need: u32,
) -> Job<Loaded> {
    Box::new(move || {
        let raw = match listed {
            true => kind == MediaKind::Raw,
            false => media::is_raw(kind, &media.open(&uri, "")?),
        };
        let mut small = None;
        if !raw {
            match system_thumb(media.as_ref(), &uri, bucket, need)? {
                Ok(t) => return Ok(Loaded::Done(t)),
                Err(s) => small = s,
            }
        }
        if let Some((width, height, rgba)) = cache.as_deref().and_then(library::read_thumb) {
            return Ok(Loaded::Done(Thumb {
                width,
                height,
                rgba,
            }));
        }
        let file = media.open(&uri, "")?;
        let t = match media::decode_thumbnail(&file, bucket) {
            Ok(t) => t,
            Err(e) if raw => {
                // Not kept: the system's own is quick to ask for again.
                return media.thumbnail(&uri, bucket)?.map(Loaded::Done).ok_or(e);
            }
            Err(e) => match platform_decode(media.as_ref(), &file, bucket)? {
                Some(t) => t,
                // Not kept either: smaller than its bucket.
                None => return small.map(Loaded::Done).ok_or(e),
            },
        };
        if let Some(path) = &cache
            && let Err(e) = library::write_thumb(path, t.width, t.height, &t.rgba)
        {
            eprintln!("prism: can't keep a picker thumbnail: {e}");
        }
        Ok(Loaded::Done(t))
    })
}

/// `file` decoded by the platform ([`Media::decode_image`]) as a thumbnail `long_edge` pixels
/// on its long edge: for formats the app can't decode itself (HEIC).
fn platform_decode(
    media: &dyn Media,
    file: &FileHandle,
    long_edge: u32,
) -> Result<Option<Thumb>, String> {
    let bytes = file.read_bytes().map_err(|e| e.to_string())?;
    media.decode_image(&bytes, Some(long_edge), u64::MAX)
}

/// No edits: a photo developed as shot.
struct AsShot;

impl EditStore for AsShot {
    fn load(&self, _: &SourceId) -> Result<Option<EditRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

/// What the develop worker needs to develop a thumbnail in the engine
/// ([`library_batch::develop_thumb`], [`Thumbs::queue_develops`]).
#[derive(Clone)]
pub(crate) struct Develop {
    ctx: library_batch::Ctx,
    /// The editor's open generation, and its value when the develop was queued: once it moves,
    /// the engine holds the editor's photo, which a develop must not free.
    open_gen: Arc<AtomicU64>,
    at: u64,
    /// Called as a develop starts (under the render lock).
    #[cfg(test)]
    started: Option<Arc<dyn Fn() + Send + Sync>>,
}

impl Develop {
    /// The engine and render lock of `s`; `None` until the engine is up, and while a closed
    /// photo's export still needs its decoded pixels.
    fn of(s: &State) -> Option<Self> {
        if s.finishing_export() {
            return None;
        }
        Some(Self {
            ctx: library_batch::Ctx {
                eng: s.engine.clone()?,
                lock: s.render_lock.clone(),
                raw_tools: s.raw_tools(),
                // A raw opens as itself (only a re-editable export, a JPEG, links another).
                find: None,
                platform: None,
            },
            open_gen: s.open_gen.clone(),
            at: s.open_gen.load(Ordering::SeqCst),
            #[cfg(test)]
            started: s.lib.develop_started.clone(),
        })
    }

    /// `file` developed with the edits in `store` at `long_edge`; `Ok(None)` once the engine is
    /// the editor's.
    fn develop(
        &self,
        file: FileHandle,
        store: &dyn EditStore,
        long_edge: u32,
    ) -> Result<Option<Thumb>, String> {
        library_batch::develop_thumb(&self.ctx, file, store, long_edge, || {
            let free = self.open_gen.load(Ordering::SeqCst) == self.at;
            #[cfg(test)]
            if free && let Some(started) = &self.started {
                started();
            }
            free
        })
    }
}

/// A quick thumbnail of an original the app can't make sharp itself (a raw whose previews are
/// too small or unreadable), `long_edge` pixels on its long edge: its embedded preview
/// (`decoded`), else the system's thumbnail (not of a copy: the system doesn't know it), else
/// the platform's decode. Shown while it is developed, and for good when it can't be.
fn stand_in(
    media: &dyn Media,
    uri: &str,
    copy: bool,
    file: &FileHandle,
    decoded: Result<Thumb, String>,
    long_edge: u32,
) -> Option<Thumb> {
    decoded
        .ok()
        .or_else(|| (!copy).then(|| media.thumbnail(uri, long_edge).ok().flatten())?)
        .or_else(|| platform_decode(media, file, long_edge).ok().flatten())
}

/// The system's thumbnail of `uri` at `long_edge` when it reaches `need` pixels on its long
/// edge, else (`Err`) the smaller one it has, if any. The system's has its own fixed size
/// whatever is asked for (MediaStore: about half the screen; the old API's 512 × 384): fine
/// for small tiles, blurred on large ones.
fn system_thumb(
    media: &dyn Media,
    uri: &str,
    long_edge: u32,
    need: u32,
) -> Result<Result<Thumb, Option<Thumb>>, String> {
    Ok(match media.thumbnail(uri, long_edge)? {
        Some(t) if t.width.max(t.height) >= need => Ok(t),
        small => Err(small),
    })
}

/// Library photo `p`'s thumbnail made from its original, upright, `long_edge` pixels on its
/// long edge: the system's, unless it is a raw ([`media::is_raw`], by name and content) or
/// smaller than `need` ([`system_thumb`]); else decoded here; else decoded by the platform (a
/// HEIC, [`Media::decode_image`]); else the system's smaller one. A raw whose embedded
/// previews are all smaller than `need`, or which embeds none, is developed as shot
/// ([`Loaded::Develop`], showing its [`stand_in`] meanwhile). Blocks: call on a worker.
fn original_thumb(
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    p: &Photo,
    long_edge: u32,
    need: u32,
) -> impl FnOnce() -> Result<Loaded, String> + Send + 'static {
    let (uri, kind) = (p.uri.clone(), MediaKind::of("", &p.name));
    move || {
        let copy = Library::copy_name(&uri);
        let file = match (copy, &originals) {
            (Some(name), Some(dir)) => FileHandle::from_path(dir.join(name)),
            (Some(_), None) => return Err("no copy".into()),
            (None, _) => media.open(&uri, "")?,
        };
        let raw = media::is_raw(kind, &file);
        let mut small = None;
        if !raw && copy.is_none() {
            match system_thumb(media.as_ref(), &uri, long_edge, need)? {
                Ok(t) => return Ok(Loaded::Done(t)),
                Err(s) => small = s,
            }
        }
        let decoded = media::decode_thumbnail(&file, long_edge);
        if !raw {
            let t = match decoded {
                Ok(t) => t,
                Err(e) => match platform_decode(media.as_ref(), &file, long_edge)? {
                    Some(t) => t,
                    None => small.ok_or(e)?,
                },
            };
            return Ok(Loaded::Done(t));
        }
        if decoded
            .as_ref()
            .is_ok_and(|t| t.width.max(t.height) >= need)
        {
            return decoded.map(Loaded::Done);
        }
        let shown = stand_in(media.as_ref(), &uri, copy.is_some(), &file, decoded, long_edge);
        Ok(Loaded::Develop(
            shown,
            Box::new(move |d, bucket| d.develop(file, &AsShot, bucket)),
        ))
    }
}

/// The job loading library photo `p`'s thumbnail at `bucket` (sharp once `need` pixels on its
/// long edge): the one kept on disk (or made from a larger one kept); else, unedited, the
/// original's ([`original_thumb`]); else, edited, its edit developed in the engine, showing the
/// largest kept meanwhile (or the original's). What is made is kept; a develop keeps the
/// smallest bucket too, which stays on disk when the larger ones are trimmed.
fn library_thumb_job(
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    p: &Photo,
    lib: &Library,
    bucket: u32,
    need: u32,
) -> Job<Loaded> {
    let writer = lib.thumb_writer(p.id);
    let store = lib.store_for(p.id);
    let handle = FileHandle::from_provider(
        p.name.clone(),
        Original {
            media: media.clone(),
            originals: originals.clone(),
            uri: p.uri.clone(),
        },
    );
    let edited = p.edited;
    let make = original_thumb(media, originals, p, bucket, need);
    Box::new(move || {
        if let Some(t) = writer.read_at_least(bucket) {
            return Ok(Loaded::Done(t));
        }
        let made = if edited {
            let shown = match writer.read_below(bucket) {
                Some(t) => Some(t),
                // Nothing kept: the original's, as before the edit was ever shown.
                None => match make()? {
                    Loaded::Done(t) | Loaded::Interim(t) => Some(t),
                    Loaded::Develop(shown, _) => shown,
                    Loaded::Skipped => None,
                },
            };
            Loaded::Develop(
                shown,
                Box::new(move |d, b| d.develop(handle, store.as_ref(), b)),
            )
        } else {
            make()?
        };
        Ok(match made {
            Loaded::Done(t) => {
                writer.write(&t, bucket)?;
                Loaded::Done(t)
            }
            Loaded::Develop(shown, develop) => Loaded::Develop(
                shown,
                Box::new(move |d, b| {
                    let t = develop(d, b)?;
                    if let Some(t) = &t {
                        writer.write(t, b)?;
                        let small = THUMB_BUCKETS[0];
                        if b > small {
                            writer.write(&media::shrink_thumb(t, small), small)?;
                        }
                    }
                    Ok(t)
                }),
            ),
            other => other,
        })
    })
}

// ── the photo's flight ──────────────────────────────────────────────

/// How long opening and closing a photo take, seconds: its flight between its tile and the
/// editor's stage, and the screens' chrome coming in.
pub(crate) const FLIGHT_SECS: f32 = 0.3;

/// The one curve opening and closing a photo move on ([`FLIGHT_SECS`], an emphasised ease
/// out: quick to leave, gentle to land).
pub(crate) fn flight_curve() -> rune::Curve {
    rune::Curve::tween(FLIGHT_SECS, rune::Easing::cubic(0.2, 0.0, 0.0, 1.0))
}

/// Editor chrome (the header, the tool row's place) coming in with a photo opening from the
/// Library: it slides `dy` points into place as it fades in, on the photo's curve
/// ([`flight_curve`]). Only then: elsewhere the chrome comes and goes with the stage's own
/// motion.
pub(crate) fn chrome_in(e: El, dy: f32) -> El {
    e.transition(rune::Transition::offset(0.0, dy).combined(rune::Transition::opacity()))
        .transition_motion(flight_curve(), flight_curve())
}

/// What a library photo's tile and its place on the editor's stage share, so either flies
/// into the other when one replaces the other ([`El::matched`]).
fn flight_id(id: u64) -> String {
    format!("photo-{id}")
}

/// A library photo opening: its tile's image (`aspect`, width over height), shown on the
/// stage ([`stage_photo`]) while it flies there and until the editor shows the photo
/// itself, so the open never waits for a decode. Lands at clock `lands`.
pub(crate) struct Flight {
    id: u64,
    image: Pixels,
    aspect: f32,
    lands: f64,
}

/// The open photo's place on the editor's stage, laid out as the stage fits the photo
/// (`lay`: at fit in the stage the controls move to; where it is drawn, when zoomed).
/// Opening, its tile flies into it and it shows the tile's image ([`Flight`]); closing, it
/// flies back into the tile ([`library_cell`]). Otherwise it shows nothing and takes no
/// input. `None` without a library photo.
pub(crate) fn stage_photo(s: &State, lay: &crate::StageLayout) -> Option<El> {
    let id = s.lib.editing.or(s.lib.opening.map(|(id, _)| id))?;
    let flight = s.lib.flight.as_ref().filter(|f| f.id == id);
    let aspect = match flight {
        _ if s.has_preview => lay.aspect,
        Some(f) => f.aspect,
        None => s.lib.library.get(id)?.aspect.unwrap_or(UNKNOWN_ASPECT),
    };
    let mut photo = el()
        .key("stage-photo")
        .matched(flight_id(id))
        .matched_motion(flight_curve())
        .transition(rune::Transition::none())
        .a11y_hidden();
    if let Some(f) = flight {
        photo = photo.pixels_fit(&f.image, SurfaceFit::Fill);
    }
    let z = &lay.baked;
    let [w, h] = lay.size;
    if z.is_zoomed() {
        let [x, y, w, h] = z.image_rect(w, h, aspect);
        return Some(photo.absolute(x, y).size(w, h));
    }
    // The fit rect of the stage's target (`StageTarget::fit`: inside what no bar covers, less
    // `FIT_MARGIN`), laid out by Rune: right from the first frame, before the target's stage
    // size is known (an open resets it). Opening, the controls hold the size they keep
    // (`chrome_target` counts the tool row's place), so it is where the photo then shows.
    let inset = z.inset_in(lay.size);
    let [t, r, b, l] = z.covers_in(lay.size);
    Some(
        el().key("stage-photo-room")
            .pin(Some(l + inset), Some(t + inset), Some(r + inset), Some(b + inset))
            .center()
            .transition(rune::Transition::none())
            .a11y_hidden()
            .child(photo.aspect_fit(aspect)),
    )
}

/// Lands the photo's flight once it has flown and the editor shows the photo (or no longer
/// opens it), and puts the Library's grid back where it was on the way back from the editor
/// (in the commit that shows it, so the tile is there for the photo to fly into). True when
/// the view changed.
fn poll_flight(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    if let Some(y) = s.lib.restore_scroll.take()
        && s.lib.screen == Screen::Library
    {
        tx.scroll_to_y("library-scroll", y);
    }
    let Some(f) = &s.lib.flight else {
        return false;
    };
    if clock < f.lands {
        tx.wake_after(Duration::from_secs_f64(f.lands - clock));
        return false;
    }
    let ours = s.lib.editing.or(s.lib.opening.map(|(id, _)| id)) == Some(f.id);
    if s.has_preview || !ours || s.lib.screen != Screen::Editor {
        s.lib.flight = None;
        return true;
    }
    false
}

// ── actions ─────────────────────────────────────────────────────────

/// Shows the Library (from the editor, the picker or Settings). Leaving the editor saves the
/// photo's edits, refreshes its thumbnail and lets go of the photo.
pub(crate) fn show_library(s: &mut State) {
    if s.lib.screen == Screen::Editor && crate::pending_guides::hold(s, show_library) {
        return;
    }
    if s.lib.screen == Screen::Editor {
        leave_editor(s);
        // Back where the grid was, so the photo's tile is there to fly into.
        s.lib.restore_scroll = Some(s.lib.scroll_y.get());
    }
    s.lib.flight = None;
    s.lib.screen = Screen::Library;
    s.lib.picker.albums_open = false;
    s.lib.picker.filter_open = false;
    // Copies never imported are swept at the next launch.
    s.lib.picker.copied.clear();
}

/// Saves the open library photo, refreshes its thumbnail from the current preview and
/// closes it ([`State::close_photo`]).
fn leave_editor(s: &mut State) {
    save_now(s);
    if let (Some(id), Some(rec), Some(key), false) =
        (s.lib.editing, &s.rec, &s.open_key, s.open_in_flight)
    {
        let edited = !rec.stack.is_empty();
        s.lib.library.note_opened(id, key, edited);
        // The fit preview is the current edit, unless a crop tool shows the photo uncropped.
        if s.has_preview
            && s.base_crop_view.is_none()
            && let Some(px) = s.preview.to_rgba()
        {
            // Kept at the preview's size (the bucket above it: 1600 px goes in 2048's), shown
            // at the tile's; and shown at once, as the photo flies back into its tile.
            let writer = s.lib.library.renew_thumbs(id);
            let key = format!("l:{id}");
            let bucket = s.lib.thumbs.bucket(&key);
            s.lib.thumbs.show_now(
                &key,
                Thumb {
                    width: px.0,
                    height: px.1,
                    rgba: px.2.clone(),
                },
            );
            s.lib.thumbs.push_front(
                key,
                bucket,
                Box::new(move || {
                    let img = image::RgbaImage::from_raw(px.0, px.1, px.2).ok_or("bad preview")?;
                    let full = media::fit_thumb(image::DynamicImage::ImageRgba8(img), u32::MAX);
                    let kept = library::thumb_bucket(full.width.max(full.height) as f32);
                    writer.replace(&full, kept)?;
                    Ok(media::shrink_thumb(&full, bucket))
                }),
            );
        }
    }
    s.close_photo();
}

/// Queues a save of the open library photo's record if it changed since the last save.
pub(crate) fn save_now(s: &mut State) {
    queue_save(s, true);
}

/// Queues a save of the open library photo's record when `edit_rev` is not on disk yet;
/// unless `again`, not when that revision is already queued.
fn queue_save(s: &mut State, again: bool) {
    let (Some(id), Some(rec)) = (s.lib.editing, &s.rec) else {
        return;
    };
    if s.edit_rev == s.lib.saved_rev || (!again && s.edit_rev == s.lib.queued_rev) {
        return;
    }
    s.lib.queued_rev = s.edit_rev;
    s.lib.library.save_record(id, rec, s.edit_rev);
}

/// Opens library photo `id` in the editor.
pub(crate) fn open_photo(s: &mut State, id: u64) {
    let Some(photo) = s.lib.library.get(id) else {
        return;
    };
    if s.lib.missing.contains(&id) {
        s.show_toast(
            format!("The original of {} is missing", photo.name),
            ToastKind::Error,
        );
        return;
    }
    if s.engine.is_none() {
        s.show_toast(
            "Prism is still starting, try again in a moment",
            ToastKind::Info,
        );
        return;
    }
    if Library::copy_name(&photo.uri).is_none() && !s.lib.media.access().any() {
        s.show_toast("Allow photo access to open it", ToastKind::Error);
        return;
    }
    if s.finishing_export() {
        // Opened once the export is done (`poll`).
        s.lib.pending_open = Some(id);
        s.show_toast("Finishing export…", ToastKind::Info);
        return;
    }
    if let Some(b) = &s.lib.batch {
        // The batch uses the engine; opened once it is done (`poll`).
        let what = batch_verb(b.kind);
        s.lib.pending_open = Some(id);
        s.show_toast(format!("Opens once {what} is done"), ToastKind::Info);
        return;
    }
    let handle = FileHandle::from_provider(
        photo.name.clone(),
        Original {
            media: s.lib.media.clone(),
            originals: s.lib.library.originals_dir(),
            uri: photo.uri.clone(),
        },
    );
    let store = s.lib.library.store_for(id);
    let find = find_original(s);
    s.open_with(handle, store, Some(find));
    s.lib.opening = Some((id, s.open_gen.load(Ordering::SeqCst)));
    // Its tile's image flies onto the stage ([`stage_photo`]).
    s.lib.flight = s.lib.thumbs.shown(&format!("l:{id}")).map(|image| {
        let (w, h) = image.size();
        Flight {
            id,
            aspect: aspect_of(w, h),
            image,
            lands: s.clock + f64::from(FLIGHT_SECS),
        }
    });
    // The editor needs the memory.
    s.lib.thumbs.clear();
}

/// Finds a library photo's file by its content key ([`Photo::key`], kept since import), from
/// the photos as they are now: the original a re-editable export of a raw links to.
fn find_original(s: &State) -> crate::FindOriginal {
    let by_key: HashMap<String, (String, String)> = s
        .lib
        .library
        .photos()
        .iter()
        .filter_map(|p| Some((p.key.clone()?, (p.uri.clone(), p.name.clone()))))
        .collect();
    let (media, originals) = (s.lib.media.clone(), s.lib.library.originals_dir());
    Arc::new(move |key| {
        let (uri, name) = by_key.get(&key.0)?.clone();
        Some(FileHandle::from_provider(
            name,
            Original {
                media: media.clone(),
                originals: originals.clone(),
                uri,
            },
        ))
    })
}

/// A photo opened in the editor ([`State::open_result`]): it is the library photo being
/// opened, if that open is this one; notes its record in the library.
pub(crate) fn opened(s: &mut State) {
    let current = s.open_gen.load(Ordering::SeqCst);
    s.lib.editing = match s.lib.opening.take() {
        Some((id, open_gen)) if open_gen == current => Some(id),
        _ => None,
    };
    s.lib.saved_rev = s.edit_rev;
    s.lib.queued_rev = s.edit_rev;
    s.lib.seen_rev = (s.edit_rev, s.clock);
    if let (Some(id), Some(rec), Some(key)) = (s.lib.editing, &s.rec, &s.open_key) {
        let edited = !rec.stack.is_empty();
        // Only edits made for the old bytes are worth a notice.
        if s.lib.library.note_opened(id, key, edited) && edited {
            s.show_toast("This photo was changed by another app", ToastKind::Info);
        }
    }
}

/// An open failed ([`State::open_result`]). An original that couldn't be read may be gone, so
/// the originals are checked again; with no photo left to edit the Library comes back.
pub(crate) fn open_failed(s: &mut State, kind: OpenFailure) {
    let current = s.open_gen.load(Ordering::SeqCst);
    let ours = s.lib.opening.take().is_some_and(|(_, g)| g == current);
    if ours && kind == OpenFailure::Unreadable {
        s.lib.check_originals();
    }
    if s.rec.is_none() {
        s.lib.editing = None;
        if s.lib.screen == Screen::Editor && ours {
            s.lib.screen = Screen::Library;
        }
    }
}

/// Opens the import picker, loading the phone's photos (or asking for access first).
pub(crate) fn open_picker(s: &mut State) {
    s.lib.screen = Screen::Picker;
    let p = &mut s.lib.picker;
    p.selected.clear();
    p.copied.clear();
    p.albums_open = false;
    p.filter_open = false;
    p.asked = false;
    load_items(s);
}

fn load_items(s: &mut State) {
    if !s.lib.media.access().any() {
        return;
    }
    s.lib.picker.error = None;
    let media = s.lib.media.clone();
    s.lib
        .picker
        .loading
        .request((), move |_| crate::guard(move || media.items(), |p| p));
}

fn toggle_pick(s: &mut State, uri: &str) {
    let sel = &mut s.lib.picker.selected;
    match sel.iter().position(|u| u == uri) {
        Some(at) => {
            sel.remove(at);
        }
        None => sel.push(uri.to_string()),
    }
}

/// How many photos Done imports.
fn import_count(p: &Picker) -> usize {
    p.selected.len() + p.copied.len()
}

/// Done in the picker, or files copied in by the system's file picker: imports the selection
/// and the copied files without edits, at once. One photo opens in the editor; more return
/// to the Library.
fn import_picked(s: &mut State) {
    let p = &mut s.lib.picker;
    let mut picked: Vec<(String, String)> = p
        .selected
        .iter()
        .filter_map(|uri| {
            let items = p.items.as_ref()?;
            items.get(*p.by_uri.get(uri)?)
        })
        .map(|it| (it.uri.clone(), it.name.clone()))
        .collect();
    picked.append(&mut p.copied);
    p.selected.clear();
    import(s, &picked, true);
}

/// Adds `picked` (URI, name) to the library and shows it; with `open_one`, a single photo
/// opens in the editor instead.
fn import(s: &mut State, picked: &[(String, String)], open_one: bool) {
    if picked.is_empty() {
        return;
    }
    let ids = s.lib.library.import(picked, now_secs());
    s.lib.compute_keys(&ids);
    // (A single photo opened next gets it from the editor's thumbnail too.)
    s.lib.want_aspects(&ids, true);
    let skipped = picked.len() - ids.len();
    s.lib.screen = Screen::Library;
    if open_one && picked.len() == 1 {
        s.lib.place(&ids, None);
        // A single photo goes straight to the editor, even when it was imported before.
        if let Some(id) = s.lib.library.id_of(&picked[0].0) {
            s.lib.missing.remove(&id);
            open_photo(s, id);
        }
        return;
    }
    // "Imported" shows when the photos appear (they wait for their shapes); "already
    // there" at once.
    let toast = (skipped == 0).then(|| {
        let n = ids.len();
        format!("Imported {n} photo{}", plural(n))
    });
    if let Some(t) = s.lib.place(&ids, toast) {
        s.show_toast(t, ToastKind::Info);
    }
    if skipped > 0 {
        s.show_toast(format!("{skipped} already in the library"), ToastKind::Info);
    }
}

/// Library: removes the selected photos from the library (their files stay).
fn delete_selected(s: &mut State) {
    s.lib.confirm_delete = false;
    let n = s.lib.selection.len();
    let ids = s.lib.selection.ids().to_vec();
    for id in ids {
        s.lib.library.remove(id);
        s.lib.missing.remove(&id);
        s.lib.unknown.remove(&id);
        s.lib.thumbs.forget(&format!("l:{id}"));
    }
    stop_selecting(s);
    s.show_toast(
        format!("Removed {n} photo{} from the library", plural(n)),
        ToastKind::Info,
    );
}

/// A long press on library photo `id`: starts selecting with it selected (or, already
/// selecting, adds it).
fn long_press_photo(s: &mut State, id: u64) {
    if s.lib.batch.is_some() {
        return;
    }
    if !s.lib.selecting {
        s.lib.selecting = true;
        s.lib.selection.clear();
    }
    s.lib.selection.insert(id);
}

fn toggle_selected(s: &mut State, id: u64) {
    s.lib.selection.toggle(id);
}

fn select_all(s: &mut State) {
    let ids = s.lib.library.photos().iter().map(|p| p.id);
    s.lib.selection.set_all(ids);
}

fn stop_selecting(s: &mut State) {
    s.lib.selecting = false;
    s.lib.selection.clear();
}

/// Copy edits: keeps the one selected photo's edits to paste, and clears the selection so
/// the photos to paste onto can be picked.
fn copy_edits(s: &mut State) {
    let [id] = s.lib.selection.ids()[..] else {
        return;
    };
    let Some(p) = s.lib.library.get(id) else {
        return;
    };
    let name = p.name.clone();
    let rec = match Library::record_of(p) {
        Some(key) => s
            .lib
            .library
            .store_for(id)
            .load(&prism_core::edit::SourceId(key.to_string())),
        None => Ok(None),
    };
    match rec {
        Ok(rec) => match rec.as_ref().and_then(Copied::of) {
            Some(c) => {
                s.lib.copied = Some(Arc::new(c));
                s.lib.selection.clear();
                s.show_toast(
                    format!("Copied the edits of {name}: select photos to paste them on"),
                    ToastKind::Info,
                );
            }
            None if rec.is_some_and(|r| !r.stack.is_empty()) => s.show_toast(
                format!("The edits of {name} need their own photo and can't be pasted"),
                ToastKind::Info,
            ),
            None => s.show_toast(format!("{name} has no edits to copy"), ToastKind::Info),
        },
        Err(e) => s.show_toast(format!("Can't read the edits: {e}"), ToastKind::Error),
    }
}

/// The selected photos a batch can read (not missing), in library order.
fn batch_targets(s: &State) -> Vec<u64> {
    s.lib
        .library
        .photos()
        .iter()
        .map(|p| p.id)
        .filter(|&id| s.lib.selection.contains(id) && !s.lib.missing.contains(&id))
        .collect()
}

/// What a batch is doing, for messages ("the export").
fn batch_verb(kind: BatchKind) -> &'static str {
    match kind {
        BatchKind::Export => "the export",
        BatchKind::Paste => "pasting",
        BatchKind::Reset => "the reset",
    }
}

/// Paste edits: asks first when it would replace edits ("Replace edits on 3 photos?").
fn ask_paste(s: &mut State) {
    if s.lib.selection.is_empty() || s.lib.copied.is_none() {
        return;
    }
    let edited = batch_targets(s)
        .into_iter()
        .filter(|&id| s.lib.library.get(id).is_some_and(|p| p.edited))
        .count();
    if edited > 0 {
        s.lib.confirm_paste = Some(edited);
    } else {
        start_batch(s, BatchKind::Paste);
    }
}

/// Starts exporting, pasting onto or resetting the selected photos, leaving select mode.
/// Export goes one photo at a time (each asks where to save); the others queue them all.
/// What a batch exports: the Settings defaults, with a HEIC default as JPEG where the phone
/// can't write HEIC (true then).
fn batch_choice(s: &State) -> (crate::export::ExportChoice, bool) {
    let mut c = s.settings.export_choice();
    let fallback =
        c.format == crate::export::FileFormat::Heic && !s.lib.media.heic_supported();
    if fallback {
        c.format = crate::export::FileFormat::Jpeg;
    }
    (c, fallback)
}

/// A Library batch export is under way.
pub(crate) fn exporting(s: &State) -> bool {
    s.lib.batch.as_ref().is_some_and(|b| b.kind == BatchKind::Export)
}

fn start_batch(s: &mut State, kind: BatchKind) {
    s.lib.confirm_paste = None;
    s.lib.confirm_reset = false;
    if s.lib.batch.is_some() {
        return;
    }
    if s.engine.is_none() && kind != BatchKind::Reset {
        s.show_toast(
            "Prism is still starting, try again in a moment",
            ToastKind::Info,
        );
        return;
    }
    if kind == BatchKind::Export && s.export_running() {
        s.show_toast("An export is still running", ToastKind::Info);
        return;
    }
    if s.finishing_export() {
        s.show_toast("Finishing export…", ToastKind::Info);
        return;
    }
    let copied = match kind {
        BatchKind::Paste => match &s.lib.copied {
            Some(c) => Some(c.clone()),
            None => return,
        },
        BatchKind::Export | BatchKind::Reset => None,
    };
    let mut ids = batch_targets(s);
    let missing = s.lib.selection.len() - ids.len();
    if kind == BatchKind::Reset {
        // Nothing to reset, nothing to make again.
        ids.retain(|&id| s.lib.library.get(id).is_some_and(|p| p.edited));
    }
    let selected = s.lib.selection.len();
    stop_selecting(s);
    if ids.is_empty() {
        let msg = if missing == selected {
            "The selected originals are missing"
        } else {
            "The selected photos have no edits"
        };
        s.show_toast(msg, ToastKind::Info);
        return;
    }
    if missing > 0 {
        s.show_toast(
            format!(
                "Skipping {missing} photo{} whose original is missing",
                plural(missing)
            ),
            ToastKind::Info,
        );
    }
    s.lib.batch = Some(Batch {
        kind,
        total: ids.len(),
        todo: ids.into(),
        done: 0,
        skipped: 0,
        failed: Vec::new(),
        warnings: 0,
        in_flight: 0,
        copied,
        also_reset: 0,
        heic_as_jpeg: kind == BatchKind::Export && batch_choice(s).1,
    });
    while next_job(s) {}
    finish_batch_if_done(s);
}

/// Queues the batch's next photo. False when none is left (or it can't run now).
fn next_job(s: &mut State) -> bool {
    let ctx = s.engine.clone().map(|eng| library_batch::Ctx {
        eng,
        lock: s.render_lock.clone(),
        raw_tools: s.raw_tools(),
        find: Some(find_original(s)),
        platform: Some(s.lib.media.clone()),
    });
    let develop = Develop::of(s);
    let (choice, location) = (batch_choice(s).0, s.settings.export_location.clone());
    let lib = &mut s.lib;
    let Some(b) = lib.batch.as_mut() else {
        return false;
    };
    let Some(id) = b.todo.pop_front() else {
        return false;
    };
    let Some(p) = lib.library.get(id) else {
        b.failed.push("a photo was removed".into());
        return true;
    };
    let handle = FileHandle::from_provider(
        p.name.clone(),
        Original {
            media: lib.media.clone(),
            originals: lib.library.originals_dir(),
            uri: p.uri.clone(),
        },
    );
    let store = lib.library.store_for(id);
    let job = match (b.kind, ctx, &b.copied) {
        (BatchKind::Export, Some(ctx), _) => {
            library_batch::export_job(ctx, handle, store, choice, lib.media.clone(), location)
        }
        (BatchKind::Paste, Some(ctx), Some(c)) => {
            library_batch::paste_job(ctx, id, handle, store, c.clone())
        }
        (BatchKind::Reset, _, _) => {
            let bucket = lib.thumbs.bucket(&format!("l:{id}"));
            let make = original_thumb(
                lib.media.clone(),
                lib.library.originals_dir(),
                p,
                bucket,
                bucket,
            );
            library_batch::unedited_job(id, move || made_now(make()?, develop.as_ref(), bucket))
        }
        _ => return false,
    };
    b.in_flight += 1;
    lib.batch_jobs.push_back(format!("batch:{id}"), job);
    true
}

/// The thumbnail [`original_thumb`] `made` at `bucket`, developed right here (on a batch
/// worker) when it needs to be, with `develop`. A raw the engine can't develop keeps what it
/// shows instead (its preview, or the system's thumbnail); while the engine is busy (the
/// editor's), there is none to keep: the tile asks for one later, showing the preview
/// meanwhile.
fn made_now(made: Loaded, develop: Option<&Develop>, bucket: u32) -> Result<Thumb, String> {
    let busy = || "its raw can't be developed yet".to_string();
    match made {
        Loaded::Done(t) => Ok(t),
        Loaded::Develop(shown, f) => match develop.map(|d| f(d, bucket)) {
            Some(Ok(Some(t))) => Ok(t),
            Some(Err(e)) => shown.ok_or(e),
            Some(Ok(None)) | None => Err(busy()),
        },
        Loaded::Interim(_) | Loaded::Skipped => Err(busy()),
    }
}

/// Stops the batch: photos not started are dropped (a reset leaves their edits); the one under
/// way finishes.
fn stop_batch(s: &mut State) {
    let queued = s.lib.batch_jobs.with_queue(|q| std::mem::take(q).len());
    let Some(b) = s.lib.batch.as_mut() else {
        return;
    };
    b.in_flight = b.in_flight.saturating_sub(queued);
    b.skipped += queued + b.todo.len();
    b.todo.clear();
    finish_batch_if_done(s);
}

/// `failed` for a message: the first [`FAILURES_SHOWN`], then how many more.
fn failures(failed: &[String]) -> String {
    let mut out = failed[..failed.len().min(FAILURES_SHOWN)].join("; ");
    if failed.len() > FAILURES_SHOWN {
        out += &format!(" and {} more", failed.len() - FAILURES_SHOWN);
    }
    out
}

/// Ends the batch once nothing is left to do or waiting, with a summary.
fn finish_batch_if_done(s: &mut State) {
    let Some(b) = &s.lib.batch else {
        return;
    };
    if !b.todo.is_empty() || b.in_flight > 0 {
        return;
    }
    let b = s.lib.batch.take().expect("checked");
    let n = b.done;
    let mut msg = match b.kind {
        BatchKind::Export => format!("Exported {n} photo{}", plural(n)),
        BatchKind::Paste => format!("Pasted edits onto {n} photo{}", plural(n)),
        BatchKind::Reset => {
            // Once for the whole batch.
            s.lib.library.save();
            format!("Reset the edits of {n} photo{}", plural(n))
        }
    };
    if b.also_reset > 0 {
        let k = b.also_reset;
        msg += &format!(
            " and {k} more sharing {} file",
            if n + k == 2 { "the same" } else { "their" }
        );
    }
    if b.heic_as_jpeg && n > 0 {
        msg += " as JPEG (this phone can't write HEIC)";
    }
    if b.skipped > 0 {
        msg += &format!(", {} skipped", b.skipped);
    }
    if b.warnings > 0 {
        msg += &format!(
            ", {} without everything (see Settings › Export)",
            b.warnings
        );
    }
    let left_out = b
        .copied
        .as_ref()
        .filter(|_| n > 0)
        .and_then(|c| LeftOut::message(c.left_out));
    if let Some(l) = left_out {
        msg += &format!(". {l}");
    }
    if b.failed.is_empty() {
        s.show_toast(msg, ToastKind::Info);
    } else {
        let f = b.failed.len();
        s.show_toast(
            format!("{msg}; {f} failed: {}", failures(&b.failed)),
            ToastKind::Error,
        );
    }
}

/// Lands the batch's finished photos: an export counts, a paste saves the photo's new record
/// and thumbnail, a reset removes the photo's edits and shows its new thumbnail. True when the
/// view changed.
fn land_batch(s: &mut State) -> bool {
    let done = s.lib.batch_jobs.take_done();
    if done.is_empty() {
        return false;
    }
    for (key, r) in done {
        let Some(b) = s.lib.batch.as_mut() else {
            break;
        };
        b.in_flight = b.in_flight.saturating_sub(1);
        match r {
            Ok(Done::Exported { warning }) => {
                b.done += 1;
                b.warnings += usize::from(warning);
            }
            // Removed meanwhile: nothing to save.
            Ok(Done::Pasted { id, .. } | Done::Unedited { id, .. })
                if s.lib.library.get(id).is_none() =>
            {
                b.failed.push("a photo was removed".into());
            }
            Ok(Done::Pasted {
                id,
                key,
                rec,
                thumb,
            }) => {
                b.done += 1;
                s.lib.library.note_opened(id, &key, true);
                s.lib.library.save_record(id, &rec, 0);
                show_thumb(s, id, thumb);
            }
            Ok(Done::Unedited { id, thumb }) => {
                b.done += 1;
                let reset = s.lib.library.reset_edits(id);
                // Entries sharing the record were reset with it; those not in the batch get
                // their thumbnails made again here.
                let others: Vec<u64> = reset
                    .into_iter()
                    .filter(|x| *x != id && !b.todo.contains(x))
                    .collect();
                b.also_reset += others.len();
                match thumb {
                    Ok(thumb) => show_thumb(s, id, thumb),
                    Err(e) => {
                        eprintln!("prism: no thumbnail of photo {id} after its reset: {e}");
                        drop_thumb(s, id, e);
                    }
                }
                for other in others {
                    let develop = Develop::of(s);
                    if let Some(p) = s.lib.library.get(other) {
                        let key = format!("l:{other}");
                        let bucket = s.lib.thumbs.bucket(&key);
                        let make = original_thumb(
                            s.lib.media.clone(),
                            s.lib.library.originals_dir(),
                            p,
                            bucket,
                            bucket,
                        );
                        let writer = s.lib.library.renew_thumbs(other);
                        // Its edit is no longer shown, nor kept.
                        s.lib.thumbs.blank(&key);
                        s.lib.thumbs.push_front(
                            key,
                            bucket,
                            Box::new(move || {
                                writer.remove();
                                let t = made_now(make()?, develop.as_ref(), bucket)?;
                                writer.write(&t, bucket)?;
                                Ok(t)
                            }),
                        );
                    }
                }
            }
            Err(e) => {
                let id: Option<u64> = key.strip_prefix("batch:").and_then(|k| k.parse().ok());
                let name = id
                    .and_then(|id| s.lib.library.get(id))
                    .map_or_else(|| "a photo".to_string(), |p| p.name.clone());
                if let Some(b) = s.lib.batch.as_mut() {
                    b.failed.push(format!("{name}: {e}"));
                }
            }
        }
    }
    finish_batch_if_done(s);
    true
}

/// Library photo `id`'s edits were reset but no thumbnail could be made from its original
/// (`e`): the edited one is deleted and no longer shown; the tile asks for it again later.
fn drop_thumb(s: &mut State, id: u64, e: String) {
    let key = format!("l:{id}");
    s.lib.thumbs.blank(&key);
    let writer = s.lib.library.renew_thumbs(id);
    let bucket = s.lib.thumbs.bucket(&key);
    s.lib.thumbs.push_front(
        key,
        bucket,
        Box::new(move || {
            writer.remove();
            Err(e)
        }),
    );
}

/// Keeps `thumb` as library photo `id`'s only thumbnail (its others are of what it was) and
/// shows it.
fn show_thumb(s: &mut State, id: u64, thumb: Thumb) {
    let writer = s.lib.library.renew_thumbs(id);
    let key = format!("l:{id}");
    let kept = library::thumb_bucket(thumb.width.max(thumb.height) as f32);
    s.lib.thumbs.push_front(
        key,
        kept,
        Box::new(move || {
            writer.replace(&thumb, kept)?;
            Ok(thumb)
        }),
    );
}

/// Reset edits (confirmed): removes the selected photos' edits, keeping the photos, one
/// photo at a time on the batch worker, each once its thumbnail is made again from the
/// original.
fn reset_selected(s: &mut State) {
    start_batch(s, BatchKind::Reset);
}

/// Android's Back on these screens (and in the editor, once nothing else took it): closes
/// what is open, else goes back toward the Library. False on the Library itself (the app
/// leaves).
pub(crate) fn on_back(s: &mut State) -> bool {
    match s.lib.screen {
        Screen::Library => {
            if s.lib.confirm_delete || s.lib.confirm_reset || s.lib.confirm_paste.is_some() {
                s.lib.confirm_delete = false;
                s.lib.confirm_reset = false;
                s.lib.confirm_paste = None;
            } else if s.lib.selecting {
                stop_selecting(s);
            } else {
                return false;
            }
        }
        Screen::Picker => {
            let p = &mut s.lib.picker;
            if p.albums_open || p.filter_open {
                p.albums_open = false;
                p.filter_open = false;
            } else {
                show_library(s);
            }
        }
        Screen::Settings => leave_settings(s),
        Screen::Editor => {
            if crate::panel_view(s) != crate::PanelView::Hidden {
                crate::close_panels(s);
            } else {
                show_library(s);
            }
        }
    }
    true
}

/// Background answers, autosave and rechecks. True when the view changed.
pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if s.lib.pending_open.is_some() && !s.finishing_export() && s.lib.batch.is_none() {
        let id = s.lib.pending_open.take().expect("checked");
        open_photo(s, id);
        changed = true;
    }
    if let Some(r) = s.lib.picker.loading.take() {
        let p = &mut s.lib.picker;
        match r {
            Ok(items) => {
                p.albums = media::albums(&items);
                if p.album
                    .as_ref()
                    .is_some_and(|a| !p.albums.iter().any(|x| x.id == *a))
                {
                    p.album = None;
                }
                p.by_uri = items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| (it.uri.clone(), i))
                    .collect();
                p.items = Some(items);
            }
            Err(e) => p.error = Some(e),
        }
        s.lib.refilter();
        changed = true;
    }
    changed |= land_checks(s, clock, tx);
    changed |= land_writes(s);
    for (_, r) in s.lib.keys.take_done() {
        // A file that can't be read now is keyed when it is opened.
        if let Ok((id, Some(key))) = r {
            s.lib.library.set_key(id, key);
        }
    }
    for (_, r) in s.lib.copying.take_done() {
        match r {
            Ok(picked) if s.lib.screen == Screen::Picker => {
                s.lib.picker.copied.extend(picked);
                import_picked(s);
            }
            // The picker was left meanwhile: the user still asked for these.
            Ok(picked) => import(s, &picked, false),
            Err(e) => s.show_toast(format!("Import failed: {e}"), ToastKind::Error),
        }
        changed = true;
    }
    // Waiting for access: look again shortly (the system dialog or settings answer it).
    if s.lib.screen == Screen::Picker && s.lib.picker.items.is_none() {
        if s.lib.media.access().any() {
            if !s.lib.picker.loading.is_pending() && s.lib.picker.error.is_none() {
                load_items(s);
                changed = true;
            }
        } else {
            tx.wake_after(ACCESS_RECHECK);
        }
    }
    autosave(s, clock, tx);
    changed |= poll_flight(s, clock, tx);
    // Thumbnails asked for by the views, once those on disk are upright (the views ask
    // again when that lands).
    // Landed first: one landed below the bucket its tile needs is asked for again here.
    let (any, landed) = s.lib.thumbs.land();
    changed |= any;
    let media = s.lib.media.clone();
    let originals = s.lib.library.originals_dir();
    let develop = Develop::of(s);
    s.lib.thumbs.queue_develops(develop);
    let (lib, picker) = (&s.lib.library, &s.lib.picker);
    let ready = lib.thumbs_ready();
    let retry = s.lib.thumbs.queue_wanted(|key, bucket, need| {
        if !ready {
            return None;
        }
        if let Some(uri) = key.strip_prefix("m:") {
            let item = picker
                .by_uri
                .get(uri)
                .and_then(|&i| picker.items.as_ref()?.get(i));
            let date = item.map_or(0, |it| it.date);
            // An item not listed (yet) is judged by its file.
            let kind = item.map_or(MediaKind::Other, |it| it.kind);
            let cache = lib.pick_thumb_path(uri, date, bucket);
            return Some(pick_thumb_job(
                media.clone(),
                uri.to_string(),
                kind,
                item.is_some(),
                cache,
                bucket,
                need,
            ));
        }
        let id: u64 = key.strip_prefix("l:")?.parse().ok()?;
        let p = lib.get(id)?;
        Some(library_thumb_job(
            media.clone(),
            originals.clone(),
            p,
            lib,
            bucket,
            need,
        ))
    });
    if let Some(wait) = retry {
        tx.wake_after(wait);
    }
    // A thumbnail is the photo as shown: its aspect ratio refines the one read from the
    // file's headers.
    for (key, w, h) in landed {
        if let Some(id) = key.strip_prefix("l:").and_then(|k| k.parse::<u64>().ok()) {
            s.lib.aspect_found.push((id, aspect_of(w, h)));
        }
    }
    for (_, r) in s.lib.aspect_jobs.take_done() {
        match r {
            Ok(read) => s.lib.land_aspects(read),
            // A job that failed read none of its photos: they join the layout unread.
            Err(_) => s.lib.fail_aspects(),
        }
    }
    changed |= land_batch(s);
    changed |= land_folder_pick(s, tx);
    s.lib.read_aspects();
    changed |= s.lib.commit_aspects(tx);
    for t in std::mem::take(&mut s.lib.placed_toasts) {
        s.show_toast(t, ToastKind::Info);
    }
    changed
}

/// Lands a check of the originals, and starts the next one when it is due: after launch,
/// whenever the app comes back to the foreground or access changes, and later again for
/// originals that couldn't be checked.
fn land_checks(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(found) = s.lib.missing_check.take() {
        let lib = &mut s.lib;
        for (id, e) in found {
            match e {
                Exists::Present => {
                    lib.missing.remove(&id);
                    lib.unknown.remove(&id);
                }
                Exists::Gone => {
                    lib.missing.insert(id);
                    lib.unknown.remove(&id);
                }
                // What was known stays as it was.
                Exists::Unknown => {
                    lib.unknown.insert(id);
                }
            }
        }
        if lib.unknown.is_empty() {
            lib.recheck_wait = RECHECK;
        } else {
            lib.recheck = Some(clock + lib.recheck_wait);
            lib.recheck_wait = (lib.recheck_wait * 2.0).min(RECHECK_MAX);
        }
        changed = true;
    }
    let now = (s.lib.media.access(), s.lib.media.resumes());
    if now != s.lib.checked {
        s.lib.checked = now;
        s.lib.recheck_wait = RECHECK;
        s.lib.check_originals();
        changed = true;
    } else if let Some(at) = s.lib.recheck {
        if clock >= at {
            s.lib.check_originals();
        } else {
            tx.wake_after(Duration::from_secs_f64(at - clock));
        }
    }
    changed
}

/// Lands finished library writes: a saved record moves `saved_rev`; a failure is shown.
fn land_writes(s: &mut State) -> bool {
    let mut changed = false;
    for (key, r) in s.lib.library.take_written() {
        match r {
            Ok(Written::Record { photo, rev }) => {
                if s.lib.editing == Some(photo) {
                    s.lib.saved_rev = s.lib.saved_rev.max(rev);
                }
            }
            // The views ask for their thumbnails again.
            Ok(Written::Upright) => changed = true,
            Ok(_) => {}
            Err(e) if key.starts_with("rec:") => {
                s.show_toast(format!("Edits not saved: {e}"), ToastKind::Error);
                changed = true;
            }
            Err(e) => {
                s.show_toast(e, ToastKind::Error);
                changed = true;
            }
        }
    }
    changed
}

/// Saves the open library photo's edits: each finished undo step at once, a gesture still
/// under way once its edits rest for [`SAVE_DELAY`].
fn autosave(s: &mut State, clock: f64, tx: &mut Tx) {
    if s.lib.editing.is_none() || s.rec.is_none() || s.edit_rev == s.lib.queued_rev {
        return;
    }
    if !s.history.in_gesture() {
        queue_save(s, false);
        return;
    }
    if s.lib.seen_rev.0 != s.edit_rev {
        s.lib.seen_rev = (s.edit_rev, clock);
        tx.wake_after(Duration::from_secs_f64(SAVE_DELAY));
    } else if clock - s.lib.seen_rev.1 >= SAVE_DELAY {
        queue_save(s, false);
    } else {
        tx.wake_after(Duration::from_secs_f64(
            SAVE_DELAY - (clock - s.lib.seen_rev.1),
        ));
    }
}

// ── views ───────────────────────────────────────────────────────────

/// A full-screen page: safe-area padding, a 48 dp top bar and `body` below.
fn page(cx_area: [f32; 4], bar: El, body: El) -> El {
    let t = tok::theme(true);
    let [top, right, bottom, left] = cx_area;
    col()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .pb(bottom)
        .fill(t.bg)
        .child(bar)
        .child(body)
}

fn top_bar(children: Vec<El>) -> El {
    row()
        .w_full()
        .px(4.0)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .children(children)
}

fn title(s: &str) -> El {
    text(s.to_string())
        .font(TextStyle::new(18.0, 600.0))
        .color(tok::theme(true).text)
        .role("heading")
        .nowrap()
}

fn spacer() -> El {
    el().grow(1.0)
}

/// A square grid cell, one of `cols` across, showing `px` (cropped to fill).
fn cell(key: String, cols: usize, px: &Pixels) -> El {
    let t = tok::theme(true);
    el().key(key)
        .w_frac(1.0 / cols as f32)
        .aspect_ratio(1.0)
        .padding(GRID_GAP / 2.0)
        .role("button")
        .child(
            el().w_full()
                .h_full()
                .fill(t.card)
                .pixels_fit(px, SurfaceFit::Fill)
                .a11y_hidden(),
        )
}

/// Rows of `cols` cells over `count` items, built only near the viewport, with `bottom` room
/// under the last row.
fn grid<S: 'static>(
    key: &str,
    count: usize,
    cols: usize,
    bottom: f32,
    row_key: impl Fn(&S, usize) -> String + 'static,
    build_cell: impl Fn(&S, usize) -> El + 'static,
) -> El {
    let rows = count.div_ceil(cols);
    let est = crate::panel_width() / cols as f32;
    let build_cell = std::rc::Rc::new(build_cell);
    col()
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(key.to_string())
                .w_full()
                .pb(bottom)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    rows,
                    est,
                    move |s: &S, i| row_key(s, i).into(),
                    move |s: &S, i| {
                        let mut r = row().w_full();
                        for at in (i * cols)..((i + 1) * cols).min(count) {
                            r = r.child(build_cell(s, at));
                        }
                        r
                    },
                ),
        )
}

fn accent_button(key: &str, label: &str) -> El {
    value_entry::dialog_button(key, label, true)
}

/// The Library: the imported photos as bento bands, a big Add button and Settings; while
/// selecting, the selection's actions; while a batch runs, its progress.
pub(crate) fn library_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let photos = lib.library.photos();
    let mut bar = vec![el().w(12.0), title("Library"), spacer()];
    if lib.selecting {
        bar = vec![
            header_button(
                s,
                "library-select-done",
                "ui:close",
                "Stop selecting",
                false,
            )
            .on_press(stop_selecting),
            title(&format!("{} selected", lib.selection.len())),
            spacer(),
            text_button("library-select-all", "Select all").on_press(select_all),
        ];
    } else {
        if !photos.is_empty() && lib.batch.is_none() {
            bar.push(
                header_button(s, "library-select", "ui:select", "Select photos", false).on_press(
                    |s: &mut State| {
                        s.lib.selecting = true;
                        s.lib.selection.clear();
                    },
                ),
            );
        }
        bar.push(
            header_button(s, "library-settings", "ui:settings", "Settings", false)
                .on_press(open_settings),
        );
    }
    let body = if photos.is_empty() {
        col()
            .key("library-empty")
            .w_full()
            .grow(1.0)
            .center()
            .gap(16.0)
            .px(32.0)
            .child(
                text("No photos yet")
                    .font(TextStyle::new(17.0, 600.0))
                    .color(t.text),
            )
            .child(
                text("Add photos from your phone to start editing.")
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            )
    } else {
        bands_view(s)
    };
    // The Add button, full width along the bottom, where the selection bar goes.
    let add = row()
        .key("library-add")
        .pin(Some(16.0), None, Some(16.0), Some(16.0))
        .h(56.0)
        .px(20.0)
        .gap(10.0)
        .radius(18.0)
        .center()
        .fill(tok::accent(0, true))
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label("Add photos")
        .paint_order(20)
        .child(icon(s, "ui:import", 22.0).a11y_hidden())
        .child(
            text("Add photos")
                .font(TextStyle::new(15.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        )
        .on_press(open_picker);
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(b) = &lib.batch {
        stack = stack.child(batch_bar(b));
    } else if lib.selecting {
        stack = stack.child(action_bar(s));
    } else {
        stack = stack.child(add);
    }
    let mut out_body = col().w_full().grow(1.0).min_h(0.0);
    if !lib.media.access().any() && lib.uses_media() {
        out_body = out_body.child(no_access_banner(s));
    }
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    let stack = out_body.child(stack);
    let mut out = page(area, top_bar(bar), stack);
    let n = lib.selection.len();
    if lib.confirm_delete {
        let card = dialog(
            "delete-dialog",
            &format!("Remove {n} photo{} from the library?", plural(n)),
            "Their edits are removed too. The originals stay on your phone.",
            "delete-cancel",
            "delete-ok",
            "Remove",
            |s: &mut State| s.lib.confirm_delete = false,
            delete_selected,
        );
        out = out.children(modal_layers("delete", 0.55, card, [area[0], area[2]]));
    } else if lib.confirm_reset {
        let card = dialog(
            "reset-dialog",
            &format!("Reset the edits of {n} photo{}?", plural(n)),
            "Their edits are removed. The photos stay in the library.",
            "reset-cancel",
            "reset-ok",
            "Reset",
            |s: &mut State| s.lib.confirm_reset = false,
            reset_selected,
        );
        out = out.children(modal_layers("reset", 0.55, card, [area[0], area[2]]));
    } else if let Some(k) = lib.confirm_paste {
        let card = dialog(
            "paste-dialog",
            &format!("Replace edits on {k} photo{}?", plural(k)),
            "Their edits are replaced by the copied ones.",
            "paste-cancel",
            "paste-ok",
            "Replace",
            |s: &mut State| s.lib.confirm_paste = None,
            |s: &mut State| start_batch(s, BatchKind::Paste),
        );
        out = out.children(modal_layers("paste", 0.55, card, [area[0], area[2]]));
    }
    out
}

/// The library's bands, built only near the viewport. The width comes from the last layout
/// of the scroll area.
fn bands_view(s: &State) -> El {
    let width = rune::memo::layout_size("library-scroll")
        .map(|sz| sz[0])
        .filter(|w| *w > 1.0)
        .unwrap_or(LIBRARY_WIDTH);
    let bands = s.lib.bands(width);
    let scroll_y = s.lib.scroll_y.clone();
    col()
        .key("library-scroll")
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |at| scroll_y.set(at.offset[1]))
        .child(
            col()
                .key("library-grid")
                .w_full()
                .pb(LIBRARY_GRID_BOTTOM)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    bands.len(),
                    width * 0.6,
                    move |s: &State, i| {
                        let (bands, ids) = s.lib.bento_bands();
                        let Some(b) = bands.get(i) else {
                            return format!("lib-band-{i}").into();
                        };
                        let ids: Vec<String> = b
                            .tiles
                            .iter()
                            .filter_map(|t| ids.get(t.index))
                            .map(|id| id.to_string())
                            .collect();
                        format!("lib-band-{}-{}", ids.join("-"), b.height.round()).into()
                    },
                    |s: &State, i| {
                        let (bands, ids) = s.lib.bento_bands();
                        let Some(b) = bands.get(i) else {
                            return el();
                        };
                        let gutter = bento::Limits::default().gutter;
                        let mut band = el().w_full().h(b.height + gutter);
                        for t in &b.tiles {
                            if let Some(p) = ids.get(t.index).and_then(|id| s.lib.library.get(*id)) {
                                band = band.child(library_cell(s, p, t));
                            }
                        }
                        band
                    },
                ),
        )
}

/// A text button of the top bar.
fn text_button(key: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key.to_string())
        .h(crate::HEADER_H)
        .px(12.0)
        .center()
        .role("button")
        .label(label.to_string())
        .press(t.press)
        .child(
            text(label.to_string())
                .font(TextStyle::new(14.0, 600.0))
                .color(tok::accent(0, true))
                .a11y_hidden()
                .nowrap(),
        )
}

/// The selection's actions, at the bottom: Export, Copy edits (one photo), Paste edits (once
/// copied), Reset edits and Remove. A disabled one is dimmed and does nothing.
fn action_bar(s: &State) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let n = lib.selection.len();
    let action = |key: &str, icon_id: Option<&str>, label: &str, enabled: bool| {
        let mut b = col()
            .key(key.to_string())
            .grow(1.0)
            .h(56.0)
            .gap(2.0)
            .center()
            .radius(12.0)
            .role("button")
            .label(label.to_string())
            .opacity(if enabled { 1.0 } else { 0.4 })
            .press(t.press);
        if let Some(i) = icon_id {
            b = b.child(icon(s, i, 20.0).a11y_hidden());
        }
        b.child(
            text(label.to_string())
                .font(type_::LABEL)
                .color(t.text)
                .a11y_hidden()
                .nowrap(),
        )
    };
    row()
        .key("library-actions")
        .pin(Some(12.0), None, Some(12.0), Some(16.0))
        .px(4.0)
        .py(4.0)
        .gap(2.0)
        .radius(18.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .child(
            action(
                "library-export",
                Some("ui:export"),
                "Export",
                n > 0 && !s.export_running(),
            )
            .on_press(|s: &mut State| {
                if !s.lib.selection.is_empty() {
                    start_batch(s, BatchKind::Export);
                }
            }),
        )
        .child(action("library-copy", None, "Copy edits", n == 1).on_press(copy_edits))
        .child(
            action(
                "library-paste",
                None,
                "Paste edits",
                n > 0 && lib.copied.is_some(),
            )
            .on_press(ask_paste),
        )
        .child(
            action("library-reset", Some("ui:reset"), "Reset", n > 0).on_press(|s: &mut State| {
                if !s.lib.selection.is_empty() {
                    s.lib.confirm_reset = true;
                }
            }),
        )
        .child(
            action("library-delete", Some("ui:remove"), "Remove", n > 0).on_press(
                |s: &mut State| {
                    if !s.lib.selection.is_empty() {
                        s.lib.confirm_delete = true;
                    }
                },
            ),
        )
}

/// A running batch's progress, at the bottom, with Stop.
fn batch_bar(b: &Batch) -> El {
    let t = tok::theme(true);
    let what = match b.kind {
        BatchKind::Export => "Exporting",
        BatchKind::Paste => "Pasting edits",
        BatchKind::Reset => "Resetting edits",
    };
    let at = (b.handled() + 1).min(b.total);
    let frac = b.handled() as f32 / b.total.max(1) as f32;
    col()
        .key("library-batch")
        .pin(Some(16.0), None, Some(16.0), Some(20.0))
        .padding(12.0)
        .gap(8.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .role("status")
        .label(format!("{what} {at} of {}", b.total))
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(format!("{what} {at} of {}…", b.total))
                        .font(type_::BODY)
                        .color(t.text)
                        .a11y_hidden(),
                )
                .child(spacer())
                .child(
                    text_button("library-batch-stop", "Stop")
                        .h(32.0)
                        .on_press(stop_batch),
                ),
        )
        .child(
            el().w_full().h(4.0).radius(2.0).fill(t.card_border).child(
                el().w_frac(frac.clamp(0.0, 1.0))
                    .h_full()
                    .radius(2.0)
                    .fill(tok::accent(0, true)),
            ),
        )
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

/// How many physical pixels photo `p`'s long edge spans filling `tile` (cropped to it, as
/// [`SurfaceFit::Fill`] shows it).
fn tile_px(s: &State, p: &Photo, tile: &bento::Tile) -> f32 {
    let a = p.aspect.unwrap_or(tile.w / tile.h.max(1.0));
    // Covering the tile: the photo's height is at least the tile's, and its width too.
    let (w, h) = (tile.w.max(tile.h * a), tile.h.max(tile.w / a));
    w.max(h) * s.lib.scale.get()
}

/// Library photo `p` as tile `tile` of its band: its thumbnail at the tile's size (the same
/// aspect ratio once the photo's is known, so nothing is cropped; until then it fills a
/// square). A tap opens it, or toggles it while selecting; a long press starts selecting.
fn library_cell(s: &State, p: &Photo, tile: &bento::Tile) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let px = s.lib.thumbs.get(&format!("l:{id}"), tile_px(s, p, tile));
    let missing = s.lib.missing.contains(&id);
    let selected = s.lib.selection.contains(id);
    let mut c = el()
        .key(format!("lib-photo-{id}"))
        .pin(Some(tile.x), Some(tile.y), None, None)
        .size(tile.w, tile.h)
        .role("button")
        .label(p.name.clone())
        .opacity(if missing { 0.45 } else { 1.0 })
        .child(
            el().key(format!("lib-image-{id}"))
                .w_full()
                .h_full()
                .fill(t.card)
                .pixels_fit(&px, SurfaceFit::Fill)
                // Flies to and from the editor's stage ([`stage_photo`]).
                .matched(flight_id(id))
                .matched_motion(flight_curve())
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            if s.lib.selecting {
                toggle_selected(s, id);
            } else {
                open_photo(s, id);
            }
        })
        .on_secondary_press(move |s: &mut State, _, _| long_press_photo(s, id));
    if missing {
        c = c.child(
            row()
                .pin(Some(6.0), None, None, Some(6.0))
                .px(6.0)
                .py(3.0)
                .gap(4.0)
                .radius(8.0)
                .center_y()
                .fill(Color::BLACK.alpha(0.7))
                .child(icon(s, "ui:alert", 12.0))
                .child(text("Missing").font(type_::LABEL).color(t.text)),
        );
    } else if p.edited {
        // Bottom right: the selection mark takes the top right.
        c = c.child(
            el().pin(None, None, Some(8.0), Some(8.0))
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(tok::accent(0, true))
                .a11y_hidden(),
        );
    }
    if s.lib.selecting {
        c = c
            .role("checkbox")
            .checked(selected)
            .child(check_mark(s, selected, None));
        if selected {
            c = c.border(3.0, tok::accent(0, true));
        }
    }
    c
}

/// A selection mark at a cell's top right: a ring, filled when selected (with its number in
/// the selection order, when given).
fn check_mark(s: &State, selected: bool, order: Option<usize>) -> El {
    let accent = tok::accent(0, true);
    let mut m = el()
        .pin(None, Some(6.0), Some(6.0), None)
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .fill(if selected {
            accent
        } else {
            Color::BLACK.alpha(0.25)
        })
        .border(2.0, Color::WHITE)
        .a11y_hidden();
    if selected {
        m = m.child(match order {
            Some(n) => text(n.to_string())
                .font(TextStyle::new(12.0, 700.0))
                .color(Color::WHITE),
            None => icon(s, "ui:check", 14.0),
        });
    }
    m
}

#[allow(clippy::too_many_arguments)]
fn dialog(
    key: &str,
    heading: &str,
    message: &str,
    cancel_key: &str,
    ok_key: &str,
    ok: &str,
    on_cancel: fn(&mut State),
    on_ok: fn(&mut State),
) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .role("dialog")
        .label(heading.to_string())
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, on_cancel)
        .child(
            text(heading.to_string())
                .font(type_::TITLE)
                .color(t.text)
                .role("heading")
                .wrap(),
        )
        .child(
            text(message.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(value_entry::dialog_button(cancel_key, "Cancel", false).on_press(on_cancel))
                .child(
                    value_entry::dialog_button(ok_key, ok, true)
                        .default_button()
                        .on_press(on_ok),
                ),
        )
}

/// The import picker.
pub(crate) fn picker_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let location = p
        .album
        .as_ref()
        .and_then(|a| p.albums.iter().find(|x| x.id == *a))
        .map_or("All photos", |a| a.name.as_str());
    let location = row()
        .key("picker-location")
        .h(44.0)
        .px(10.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Location: {location}"))
        .child(
            text(location.to_string())
                .font(TextStyle::new(17.0, 600.0))
                .color(t.text)
                .nowrap()
                .truncate()
                .max_w(200.0)
                .a11y_hidden(),
        )
        .child(icon(s, "ui:chevron", 18.0).a11y_hidden())
        .on_press(|s: &mut State| {
            let p = &mut s.lib.picker;
            p.albums_open = !p.albums_open;
            p.filter_open = false;
        });
    let bar = top_bar(vec![
        header_button(s, "picker-close", "ui:close", "Close", false).on_press(show_library),
        location,
        spacer(),
        header_button(
            s,
            "picker-filter",
            "ui:filter",
            "Filter",
            p.filter.is_active() || p.filter_open,
        )
        .on_press(|s: &mut State| {
            let p = &mut s.lib.picker;
            p.filter_open = !p.filter_open;
            p.albums_open = false;
        }),
    ]);
    let access = s.lib.media.access();
    let body = if !access.any() {
        access_card(s)
    } else if let Some(e) = &p.error {
        message_card("picker-error", "Can't read your photos", e).child(
            accent_button("picker-retry", "Try again").on_press(|s: &mut State| {
                s.lib.picker.error = None;
                load_items(s);
            }),
        )
    } else if p.items.is_none() {
        message_card("picker-loading", "Loading photos…", "")
    } else if p.visible.is_empty() {
        message_card(
            "picker-none",
            "No photos here",
            if p.filter.is_active() {
                "Try other filters."
            } else {
                ""
            },
        )
    } else {
        grid(
            "picker-grid",
            p.visible.len(),
            PICKER_COLS,
            GRID_GAP,
            |s: &State, i| {
                let p = &s.lib.picker;
                let first = p.visible[i * PICKER_COLS];
                format!("pick-row-{}", p.items.as_ref().expect("items")[first].uri)
            },
            |s: &State, at| {
                let p = &s.lib.picker;
                let item = &p.items.as_ref().expect("items")[p.visible[at]];
                pick_cell(s, item)
            },
        )
    };
    // The selection bar.
    let n = import_count(p);
    let done = row()
        .w_full()
        .h(64.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text(if n == 0 {
                "Select photos to import".to_string()
            } else {
                format!("{n} selected")
            })
            .key("picker-count")
            .font(type_::BODY)
            .color(t.text_secondary)
            .grow(1.0),
        )
        .children((n > 0).then(|| {
            value_entry::dialog_button("picker-clear", "Clear", false).on_press(|s: &mut State| {
                s.lib.picker.selected.clear();
                s.lib.picker.copied.clear();
            })
        }))
        .child(
            accent_button("picker-done", "Done")
                .opacity(if n == 0 { 0.4 } else { 1.0 })
                .on_press(|s: &mut State| {
                    if import_count(&s.lib.picker) > 0 {
                        import_picked(s);
                    }
                }),
        );
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    let mut content = col().w_full().grow(1.0).min_h(0.0);
    if access == Access::Partial {
        content = content.child(partial_access_banner());
    }
    let mut out = page(area, bar, content.child(stack).child(done));
    if p.albums_open {
        out = out.children(sheet("albums", albums_sheet(s), area[2]));
    } else if p.filter_open {
        out = out.children(sheet("filters", filter_sheet(s), area[2]));
    }
    out
}

fn pick_cell(s: &State, item: &MediaItem) -> El {
    // Picker cells and album covers are small: the smallest bucket.
    let px = s.lib.thumbs.get(&format!("m:{}", item.uri), 0.0);
    let order = s.lib.picker.selected.iter().position(|u| *u == item.uri);
    let uri = item.uri.clone();
    let imported = s.lib.library.contains_uri(&item.uri);
    let mut c = cell(format!("pick-{}", item.uri), PICKER_COLS, &px)
        .label(item.name.clone())
        .role("checkbox")
        .checked(order.is_some())
        .on_press(move |s: &mut State| toggle_pick(s, &uri))
        .child(check_mark(s, order.is_some(), order.map(|n| n + 1)));
    if order.is_some() {
        c = c.border(3.0, tok::accent(0, true));
    }
    if imported {
        c = c.child(
            text("In library")
                .pin(Some(6.0), None, None, Some(4.0))
                .font(TextStyle::new(10.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    if item.kind == MediaKind::Raw {
        c = c.child(
            text("RAW")
                .pin(None, None, Some(6.0), Some(4.0))
                .font(TextStyle::new(10.0, 700.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    c
}

fn message_card(key: &str, heading: &str, body: &str) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .px(32.0)
        .child(
            text(heading.to_string())
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .children((!body.is_empty()).then(|| {
            text(body.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap()
        }))
}

/// Asks for access to the photos; after a refusal, also offers the system settings.
fn access_card(s: &State) -> El {
    let t = tok::theme(true);
    let asked = s.lib.picker.asked;
    col()
        .key("picker-access")
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .px(32.0)
        .child(
            text("Allow Prism to see your photos")
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .child(
            text(if asked {
                "Access was not given. If no dialog appears, allow Photos for Prism in the system settings."
            } else {
                "Prism lists your albums here so you can pick photos to edit. Your originals are never changed."
            })
            .font(type_::BODY)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(accent_button("picker-allow", "Allow access").on_press(|s: &mut State| {
            s.lib.picker.asked = true;
            s.lib.media.request_access();
        }))
        .children(asked.then(|| {
            value_entry::dialog_button("picker-settings", "Open settings", false).on_press(
                |s: &mut State| {
                    if !s.lib.media.open_app_settings() {
                        s.show_toast("Can't open the settings", ToastKind::Error);
                    }
                },
            )
        }))
}

/// The Library's notice that the app can no longer read the phone's photos (so their
/// originals show neither as there nor as missing), with the way to allow it.
fn no_access_banner(s: &State) -> El {
    let t = tok::theme(true);
    row()
        .key("library-no-access")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(icon(s, "ui:alert", 18.0).a11y_hidden())
        .child(
            text("Prism can't see your photos, so it can't open them.")
                .font(type_::LABEL)
                .color(t.text)
                .wrap()
                .grow(1.0),
        )
        .child(if s.lib.access_asked {
            // Asked already: once refused for good, only the system settings can allow it.
            accent_button("library-allow", "Open settings").on_press(|s: &mut State| {
                if !s.lib.media.open_app_settings() {
                    s.show_toast("Can't open the settings", ToastKind::Error);
                }
            })
        } else {
            accent_button("library-allow", "Allow photo access").on_press(|s: &mut State| {
                s.lib.access_asked = true;
                s.lib.media.request_access();
            })
        })
}

/// The picker's notice that it shows only the photos the user allowed (Android 14+), with
/// the way to allow more.
fn partial_access_banner() -> El {
    let t = tok::theme(true);
    row()
        .key("picker-partial")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text("Showing only the photos you allowed.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap()
                .grow(1.0),
        )
        .child(
            value_entry::dialog_button("picker-allow-more", "Allow more", false)
                .on_press(|s: &mut State| s.lib.media.request_access()),
        )
}

/// A bottom sheet over the screen: a scrim (tap closes) and `content` at the bottom, above
/// the `bottom` safe-area inset.
fn sheet(key: &str, content: El, bottom: f32) -> [El; 2] {
    let t = tok::theme(true);
    let close = |s: &mut State| {
        s.lib.picker.albums_open = false;
        s.lib.picker.filter_open = false;
    };
    let scrim = el()
        .key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(0.45))
        .on_press(close)
        .a11y_hidden();
    let card = col()
        .key(format!("{key}-sheet"))
        .role("dialog")
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .max_h(560.0)
        .pt(8.0)
        .pb(16.0 + bottom)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
        .child(
            el().w(36.0)
                .h(4.0)
                .radius(2.0)
                .fill(t.text_secondary.alpha(0.4))
                .a11y_hidden(),
        )
        .child(content);
    [scrim, card]
}

/// The location panel: All, then every album with its count and cover, then the system's
/// file picker for photos MediaStore doesn't list.
fn albums_sheet(s: &State) -> El {
    let p = &s.lib.picker;
    let total = p.items.as_ref().map_or(0, Vec::len);
    let newest = p
        .items
        .as_ref()
        .and_then(|i| i.first())
        .map(|i| i.uri.clone());
    let mut list = col().w_full().px(8.0).child(album_row(
        s,
        "album-all".into(),
        "All photos",
        total,
        newest.as_deref(),
        p.album.is_none(),
        None,
    ));
    for a in &p.albums {
        list = list.child(album_row(
            s,
            format!("album-{}", a.id),
            &a.name,
            a.count,
            Some(&a.cover),
            p.album.as_deref() == Some(a.id.as_str()),
            Some(a.id.clone()),
        ));
    }
    let t = tok::theme(true);
    let files = row()
        .key("album-files")
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label("Other files")
        .child(
            el().size(44.0, 44.0)
                .radius(8.0)
                .center()
                .fill(t.bg)
                .child(icon(s, "ui:open", 20.0))
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .child(text("Other files…").font(type_::TITLE).color(t.text))
                .child(
                    text("Copied into Prism")
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press_tx(pick_files);
    col()
        .w_full()
        .child(
            text("Location")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(20.0)
                .py(8.0),
        )
        .child(
            col()
                .w_full()
                .max_h(440.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list.child(files)),
        )
}

/// Starts copying files picked with the system's file picker into the library at once (the
/// picker's access to them may not last). They join the selection when copied.
pub(crate) fn copy_picked(s: &mut State, handles: Vec<FileHandle>) {
    let Some(dir) = s.lib.library.originals_dir() else {
        s.show_toast("No app storage to copy the files into", ToastKind::Error);
        return;
    };
    let n = handles.len();
    s.lib.copy_batches += 1;
    s.lib.copying.push_back(
        format!("copy-{}", s.lib.copy_batches),
        Box::new(move || library::copy_originals(&dir, &handles)),
    );
    s.show_toast(format!("Copying {n} file{}…", plural(n)), ToastKind::Info);
}

/// The system's file picker, for photos the albums don't list (copied into the library, since
/// the app can't keep access to a picked file across launches).
fn pick_files(s: &mut State, tx: &mut Tx) {
    s.lib.picker.albums_open = false;
    let options = FileDialogOptions {
        title: "Import photos".into(),
        ..Default::default()
    };
    tx.pick_files(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(handles)) if !handles.is_empty() => copy_picked(s, handles),
        Ok(_) => {}
        Err(e) => s.show_toast(format!("Picker failed: {e}"), ToastKind::Error),
    });
}

fn album_row(
    s: &State,
    key: String,
    name: &str,
    count: usize,
    cover: Option<&str>,
    current: bool,
    id: Option<String>,
) -> El {
    let t = tok::theme(true);
    let mut thumb = el().size(44.0, 44.0).radius(8.0).fill(t.bg).a11y_hidden();
    if let Some(uri) = cover {
        thumb = thumb.pixels_fit(&s.lib.thumbs.get(&format!("m:{uri}"), 0.0), SurfaceFit::Fill);
    }
    row()
        .key(key)
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .fill(if current {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("{name}, {count} photos"))
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .child(
                    text(name.to_string())
                        .font(type_::TITLE)
                        .color(t.text)
                        .nowrap()
                        .truncate(),
                )
                .child(
                    text(count.to_string())
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            s.lib.picker.album = id.clone();
            s.lib.picker.albums_open = false;
            s.lib.refilter();
        })
}

/// The filter panel: file types present, not yet imported, and date.
fn filter_sheet(s: &State) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let present: BTreeSet<MediaKind> = p.items.iter().flatten().map(|i| i.kind).collect();
    let mut kinds = row().w_full().gap(6.0).flex_wrap();
    for k in MediaKind::ALL.into_iter().filter(|k| present.contains(k)) {
        kinds = kinds.child(
            pill_button(
                format!("filter-kind-{}", k.label()),
                k.label(),
                p.filter.kinds.contains(&k),
            )
            .on_press(move |s: &mut State| {
                let kinds = &mut s.lib.picker.filter.kinds;
                if !kinds.remove(&k) {
                    kinds.insert(k);
                }
                s.lib.refilter();
            }),
        );
    }
    let mut dates = row().w_full().gap(6.0).flex_wrap();
    for (i, w) in Within::ALL.into_iter().enumerate() {
        dates = dates.child(
            pill_button(format!("filter-date-{i}"), w.label(), p.filter.within == w).on_press(
                move |s: &mut State| {
                    s.lib.picker.filter.within = w;
                    s.lib.refilter();
                },
            ),
        );
    }
    let new = pill_button(
        "filter-new".into(),
        "Not yet imported",
        p.filter.not_imported,
    )
    .on_press(|s: &mut State| {
        let f = &mut s.lib.picker.filter;
        f.not_imported = !f.not_imported;
        s.lib.refilter();
    });
    let section = |label: &str| {
        text(label.to_string())
            .font(type_::SECTION)
            .color(t.text_secondary)
            .pt(8.0)
    };
    col()
        .w_full()
        .px(20.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Filter")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(t.text),
                )
                .child(spacer())
                .child(
                    value_entry::dialog_button("filter-reset", "Reset", false).on_press(
                        |s: &mut State| {
                            s.lib.picker.filter = Filter::default();
                            s.lib.refilter();
                        },
                    ),
                ),
        )
        .child(section("Type"))
        .child(kinds)
        .child(section("Show"))
        .child(row().w_full().child(new))
        .child(section("Date"))
        .child(dates)
}

/// Settings.
pub(crate) fn settings_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let st = &s.settings;
    let bar = top_bar(vec![
        header_button(s, "settings-back", "ui:back", "Back", false).on_press(leave_settings),
        title("Settings"),
        spacer(),
    ]);
    let group = |label: &str, hint: &str, control: El| {
        col()
            .w_full()
            .gap(6.0)
            .py(10.0)
            .child(text(label.to_string()).font(type_::TITLE).color(t.text))
            .children((!hint.is_empty()).then(|| {
                text(hint.to_string())
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .wrap()
            }))
            .child(control)
    };
    let gestures = crate::segmented_control(
        PhotoDrag::ALL
            .iter()
            .enumerate()
            .map(|(i, &g)| {
                crate::segment_button(
                    format!("setting-gesture-{i}"),
                    g.label(),
                    st.photo_drag == g,
                )
                .on_press(move |s: &mut State| set(s, |st| st.photo_drag = g))
            })
            .collect(),
    );
    // An On/Off switch for one setting.
    let switch = |key: &str, on: bool, f: fn(&mut crate::settings::Settings, bool)| {
        crate::segmented_control(vec![
            crate::segment_button(format!("setting-{key}-on"), "On", on)
                .on_press(move |s: &mut State| set(s, |st| f(st, true))),
            crate::segment_button(format!("setting-{key}-off"), "Off", !on)
                .on_press(move |s: &mut State| set(s, |st| f(st, false))),
        ])
    };
    let vignette = switch("vignette", st.raw_vignette_correction, |st, v| {
        st.raw_vignette_correction = v
    });
    let guides = crate::segmented_control(
        crate::settings::UnappliedGuides::ALL
            .iter()
            .enumerate()
            .map(|(i, &g)| {
                crate::segment_button(
                    format!("setting-guides-{i}"),
                    g.label(),
                    st.unapplied_guides == g,
                )
                .on_press(move |s: &mut State| set(s, |st| st.unapplied_guides = g))
            })
            .collect(),
    );
    let body = col()
        .key("settings-body")
        .w_full()
        .grow(1.0)
        .px(16.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(group(
            "Drag on the photo",
            "With a tool open, one finger on the photo adjusts its sliders and two fingers pan. Choose whether one finger still adjusts once zoomed in, or pans.",
            gestures,
        ))
        .child(group(
            "Vignette correction for new RAW photos",
            "Turns on lens vignette correction when a RAW photo is opened for the first time.",
            vignette,
        ))
        .child(group(
            "Unapplied guides when leaving",
            "Guided Upright aligns the photo when you tap Done. Leaving its panel before that can ask, or always apply or discard the new guides.",
            guides,
        ))
        .child(
            col()
                .key("settings-export")
                .w_full()
                .pt(16.0)
                .gap(2.0)
                .child(text("Export").font(TextStyle::new(17.0, 600.0)).color(t.text))
                .child(
                    text("Every export starts from these; the export panel changes only its own export. Library exports use them as they are.")
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .wrap(),
                ),
        )
        .child(export_location(s))
        .children(export_ui::options(
            s,
            &st.export_choice(),
            s.lib.media.heic_supported(),
            "setting-export",
            apply_export,
        ))
        .child(crate::ai_masks::settings_section(s))
        .child(crate::ai_bench::section(s));
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    page(area, bar, stack)
}

/// Shows Settings, loading the list of downloadable AI models when it isn't yet (and models
/// can be kept).
fn open_settings(s: &mut State) {
    s.lib.screen = Screen::Settings;
    if s.ai.store.is_some()
        && matches!(
        s.ai.catalog,
        crate::ai_masks::CatalogState::NotLoaded | crate::ai_masks::CatalogState::Failed(_)
    ) {
        crate::ai_masks::load_catalog(s);
    }
}

/// Leaves Settings for the Library (its Back button, the system Back): a custom export size
/// typed but not yet taken is taken first.
fn leave_settings(s: &mut State) {
    export_ui::commit_edge(s, apply_export);
    s.export_edge = None;
    show_library(s);
}

/// Changes the export defaults and keeps them.
fn apply_export(s: &mut State, f: &dyn Fn(&mut crate::export::ExportChoice)) {
    let mut c = s.settings.export_choice();
    f(&mut c);
    set(s, |st| st.set_export_choice(c));
}

/// Where exports go: the Prism album or a picked folder, a button choosing a folder and, for a
/// folder, one going back to the album.
fn export_location(s: &State) -> El {
    let t = tok::theme(true);
    let loc = &s.settings.export_location;
    let choose = crate::segment_button("setting-export-folder".into(), "Choose folder", false)
        .on_press_tx(choose_export_folder);
    let album = (*loc != ExportLocation::PrismAlbum).then(|| {
        crate::segment_button("setting-export-album".into(), "Use Prism album", false)
            .on_press(|s: &mut State| set_location(s, ExportLocation::PrismAlbum))
    });
    col()
        .key("setting-export-where")
        .w_full()
        .gap(6.0)
        .py(8.0)
        .child(text("Export location").font(type_::TITLE).color(t.text))
        .child(
            text(match loc {
                ExportLocation::PrismAlbum => {
                    "The Prism album (Pictures/Prism). A name already there gets a number added."
                        .to_string()
                }
                ExportLocation::Folder { name, .. } => {
                    format!("{name}. A name already there gets a number added.")
                }
            })
            .key("setting-export-where-now")
            .font(type_::LABEL)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(crate::segmented_control(
            std::iter::once(choose).chain(album).collect(),
        ))
}

/// Asks for the export folder: the platform's picker, or Rune's folder dialog where it has
/// none.
fn choose_export_folder(s: &mut State, tx: &mut Tx) {
    if s.lib.media.pick_export_folder() {
        s.lib.picking_folder = true;
        tx.wake_after(FOLDER_POLL);
        return;
    }
    let options = FileDialogOptions {
        title: "Export location".into(),
        ..Default::default()
    };
    tx.open_folder(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(dir)) => {
            let name = dir
                .file_name()
                .map_or_else(|| dir.display().to_string(), |n| n.to_string_lossy().into());
            let uri = dir.to_string_lossy().into_owned();
            set_location(s, ExportLocation::Folder { uri, name });
        }
        Ok(None) => {}
        Err(e) => s.show_toast(format!("Couldn't choose a folder: {e}"), ToastKind::Error),
    });
}

/// How often `poll` looks for the platform folder picker's answer.
const FOLDER_POLL: Duration = Duration::from_millis(250);

/// Lands the platform folder picker's answer: the new export location (a cancel keeps the old
/// one). True when it landed.
fn land_folder_pick(s: &mut State, tx: &mut Tx) -> bool {
    if !s.lib.picking_folder {
        return false;
    }
    let Some(answer) = s.lib.media.picked_export_folder() else {
        tx.wake_after(FOLDER_POLL);
        return false;
    };
    s.lib.picking_folder = false;
    if let Some(loc) = answer {
        set_location(s, loc);
    }
    true
}

/// Makes `loc` the export location, giving up the kept permission on the folder it replaces.
fn set_location(s: &mut State, loc: ExportLocation) {
    let old = std::mem::replace(&mut s.settings.export_location, loc);
    if matches!(old, ExportLocation::Folder { .. }) && old != s.settings.export_location {
        s.lib.media.release_export_folder(&old);
    }
    crate::settings::save(s);
}

/// Changes a setting and keeps it.
fn set(s: &mut State, f: impl FnOnce(&mut crate::settings::Settings)) {
    f(&mut s.settings);
    crate::settings::save(s);
}

#[cfg(test)]
impl State {
    /// The bucket the thumbnail under `key` is loaded at (0: an interim one).
    pub(crate) fn lib_thumb_bucket(&self, key: &str) -> Option<u32> {
        self.lib.thumbs.sizes.get(key).map(|&(_, b)| b)
    }

    /// The thumbnail loaded under `key` (`l:<id>` or `m:<uri>`).
    pub(crate) fn lib_thumb_key(&self, key: &str) -> Option<Pixels> {
        self.lib.thumbs.pixels.borrow().get(key).cloned()
    }

    /// Library photo `id`'s thumbnail, once a view asked for it.
    pub(crate) fn lib_thumb(&self, id: u64) -> Option<Pixels> {
        self.lib
            .thumbs
            .pixels
            .borrow()
            .get(&format!("l:{id}"))
            .cloned()
    }
}

/// Library photo `id`'s edit record id, once it was opened.
#[cfg(test)]
pub(crate) fn source_of(s: &State, id: u64) -> Option<prism_core::edit::SourceId> {
    s.lib
        .library
        .get(id)?
        .source
        .clone()
        .map(prism_core::edit::SourceId)
}

#[cfg(test)]
mod thumbs_tests {
    use super::*;

    fn thumb(v: u8) -> Thumb {
        Thumb {
            width: 1,
            height: 1,
            rgba: vec![v, v, v, 255],
        }
    }

    /// The red of `key`'s image, once loaded.
    fn shown(t: &Thumbs, key: &str) -> Option<u8> {
        let px = t.pixels.borrow().get(key)?.clone();
        px.with_rgba(|_, _, rgba| rgba.first().copied()).flatten()
    }

    /// Lands jobs until `done` holds of the thumbnails.
    fn land_until(t: &mut Thumbs, what: &str, done: impl Fn(&Thumbs, bool) -> bool) {
        for _ in 0..2000 {
            let (any, _) = t.land();
            if done(t, any) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    /// A job still running when its key is pushed again (an edit or reset made a newer
    /// thumbnail) is dropped when it lands: what it read is out of date (review finding 3).
    #[test]
    fn a_job_older_than_a_push_front_is_dropped_when_it_lands() {
        let mut t = Thumbs::default();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(Some(wait));
        let _ = t.get("l:1", 0.0);
        t.queue_wanted(|_, _, _| {
            let wait = wait.lock().unwrap().take()?;
            Some(Box::new(move || {
                let _ = wait.recv();
                Ok(Loaded::Done(thumb(10)))
            }))
        });
        land_until(&mut t, "the old job to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.push_front("l:1".into(), 512, Box::new(|| Ok(thumb(200))));
        // The old job finishes first (the new one waits for its thread), and is dropped.
        go.send(()).unwrap();
        land_until(&mut t, "the new thumbnail", |t, _| {
            assert_ne!(shown(t, "l:1"), Some(10), "the stale one is never shown");
            shown(t, "l:1") == Some(200)
        });
        assert!(t.queued.is_empty());
    }

    /// Asked for at a large bucket with nothing shown, a thumbnail loads the smallest first,
    /// then the one asked for into the same image; asked again at the same size, nothing more.
    #[test]
    fn a_large_thumbnail_loads_small_first_then_sharp() {
        let mut t = Thumbs::default();
        let px = t.get("l:1", 1500.0);
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let job = |asked: &std::sync::Arc<std::sync::Mutex<Vec<u32>>>| {
            let asked = asked.clone();
            move |_: &str, b: u32, _: u32| -> Option<Job<Loaded>> {
                asked.lock().unwrap().push(b);
                Some(Box::new(move || {
                    Ok(Loaded::Done(Thumb {
                        width: b,
                        height: b / 2,
                        rgba: vec![0; (b * b / 2 * 4) as usize],
                    }))
                }))
            }
        };
        t.queue_wanted(job(&asked));
        land_until(&mut t, "the small one", |t, _| t.sizes.contains_key("l:1"));
        assert_eq!(px.with_rgba(|w, _, _| w), Some(512));
        t.queue_wanted(job(&asked));
        land_until(&mut t, "the sharp one", |t, _| {
            t.sizes.get("l:1").is_some_and(|&(_, b)| b == 2048)
        });
        assert_eq!(px.with_rgba(|w, _, _| w), Some(2048), "the same image, sharper");
        let _ = t.get("l:1", 1500.0);
        t.queue_wanted(job(&asked));
        assert_eq!(*asked.lock().unwrap(), [512, 2048]);
    }

    /// A tile takes the smallest bucket within [`library::THUMB_SLACK`] of its size, and a raw
    /// preview counts as sharp within it too (review finding 5): a 1080 px tile (full width on
    /// most phones) takes the 1024 bucket, and a 1616 px preview serves a 1900 px tile.
    #[test]
    fn tiles_take_the_bucket_within_the_slack_of_their_size() {
        assert_eq!(library::thumb_bucket(1080.0), 1024);
        assert_eq!(library::thumb_bucket(1300.0), 2048);
        assert_eq!(library::thumb_bucket(400.0), 512);
        assert!(needed(1900.0, 2048) <= 1616);
        assert!(needed(1080.0, 1024) <= 918);
        assert_eq!(needed(1080.0, 512), 512, "the small first pass needs its whole bucket");
    }
}
