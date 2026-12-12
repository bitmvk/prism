use super::Develop;
use crate::jobs::{AppWake, Job, Jobs};
use crate::library::{self, PhotoId, THUMB_BUCKETS};
use crate::media::Thumb;
use rune::{Pixels, Tx};
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const THUMB_MEMORY_CAP_BYTES: usize = 128 << 20;
const MAX_THUMB_KEYS_REMEMBERED: usize = 4000;
const MAX_QUEUED_THUMB_JOBS: usize = 240;
const THUMB_LOADER_THREADS: usize = 3;
const MAX_THUMB_DEVELOP_TRIES: u32 = 3;
pub(crate) const THUMB_RETRY_FIRST_DELAY: Duration = Duration::from_secs(1);
const THUMB_RETRY_MAX: Duration = Duration::from_secs(60);
const MAX_THUMB_RETRIES: u32 = 5;
const BELOW_EVERY_BUCKET: u32 = 0;
const THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN: usize = 32 << 20;

pub(crate) enum Loaded {
    Done(Thumb),
    Interim(Thumb),
    Develop(Option<Thumb>, DevelopFn),
    Skipped,
}

pub(crate) type DevelopFn = Box<dyn FnOnce(&Develop, u32) -> Result<Option<Thumb>, String> + Send>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ThumbKey {
    Library(PhotoId),
    Media(String),
}

impl ThumbKey {
    pub(crate) fn cell_key(&self) -> String {
        match self {
            Self::Library(id) => format!("lib-photo-{id}"),
            Self::Media(uri) => format!("pick-{uri}"),
        }
    }
}

impl std::fmt::Display for ThumbKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Library(id) => write!(f, "photo {id}"),
            Self::Media(uri) => f.write_str(uri),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum JobKind {
    LoadsPixels,
    RewritesTheFile,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Cancel {
    TheGridsLoads,
    Loads,
    Everything,
}

impl Cancel {
    fn cancels(self, job: &JobKey) -> bool {
        match self {
            Self::TheGridsLoads => job.kind == JobKind::LoadsPixels && job.slot == Slot::Grid,
            Self::Loads => job.kind == JobKind::LoadsPixels,
            Self::Everything => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct JobKey {
    slot: Slot,
    key: ThumbKey,
    kind: JobKind,
    generation: u64,
    bucket: u32,
}

impl JobKey {
    fn load(slot: Slot, key: ThumbKey, generation: u64, bucket: u32) -> Self {
        Self { slot, key, kind: JobKind::LoadsPixels, generation, bucket }
    }
}

struct Entry {
    pixels: Pixels,
    wanted_px: Option<f32>,
    queued: Option<JobKind>,
    held: Option<Held>,
    last_used: Option<u64>,
    failed: Option<Failed>,
    develop_failures: u32,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    bytes: usize,
    bucket: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Failed {
    WaitsForARetry { tries: u32 },
    GaveUp,
}

pub(crate) struct TileImage {
    pub(crate) pixels: Pixels,
    pub(crate) could_not_load: bool,
}

impl Entry {
    fn image(&self) -> TileImage {
        TileImage { pixels: self.pixels.clone(), could_not_load: self.failed == Some(Failed::GaveUp) }
    }

    fn forget_its_failures(&mut self) {
        self.failed = None;
        self.develop_failures = 0;
    }
}

enum More {
    Develop(JobKey, Option<Thumb>, DevelopFn),
    ASharperBucket,
    ItsRetry(Duration),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Requeued {
    ForASharperBucket,
    ForItsRetry,
}

impl Entry {
    fn new(generation: u64) -> Self {
        Self {
            pixels: Pixels::default(),
            wanted_px: None,
            queued: None,
            held: None,
            last_used: None,
            failed: None,
            develop_failures: 0,
            generation,
        }
    }

    fn bucket(&self) -> u32 {
        self.wanted_px.map_or(THUMB_BUCKETS[0], library::thumb_bucket)
    }

    fn next_load(&self, requeued: Option<Requeued>) -> NextLoad {
        let loaded = self.held.map(|h| h.bucket);
        if loaded.is_some_and(|b| b >= self.bucket()) {
            return NextLoad::Nothing;
        }
        if self.queued.is_some() {
            return NextLoad::AlreadyQueued;
        }
        match (self.failed, requeued) {
            (Some(Failed::GaveUp), _) => return NextLoad::Nothing,
            (Some(Failed::WaitsForARetry { .. }), Some(Requeued::ForItsRetry)) | (None, _) => {}
            (Some(Failed::WaitsForARetry { .. }), _) => return NextLoad::Nothing,
        }
        NextLoad::Bucket(if loaded.is_none() { THUMB_BUCKETS[0] } else { self.bucket() })
    }
}

enum NextLoad {
    Nothing,
    AlreadyQueued,
    Bucket(u32),
}

#[derive(Default)]
struct Demand {
    asked: Vec<(ThumbKey, f32)>,
    since_the_view_build: HashSet<ThumbKey>,
    changed: bool,
    built: bool,
    preview_asked: bool,
}

struct Preview {
    key: ThumbKey,
    entry: Entry,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Showing {
    TheLibrary,
    APhoto,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Slot {
    Grid,
    Preview,
}

pub(crate) struct Thumbs {
    jobs: Jobs<JobKey, Loaded>,
    develops: Jobs<JobKey, Loaded>,
    to_develop: Vec<(JobKey, Option<Thumb>, DevelopFn)>,
    on_screen: Arc<Mutex<HashSet<ThumbKey>>>,
    entries: RefCell<HashMap<ThumbKey, Entry>>,
    next_generation: Cell<u64>,
    demand: RefCell<Demand>,
    preview: RefCell<Option<Preview>>,
    requeue: Vec<(Slot, ThumbKey, Requeued)>,
    retries: HashMap<(Slot, ThumbKey), f64>,
    bytes: usize,
    recency: BTreeMap<u64, ThumbKey>,
    next_use: u64,
    showing: Showing,
}

impl Thumbs {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            jobs: wake.pool("prism-thumbs", THUMB_LOADER_THREADS),
            develops: wake.pool("prism-develop", 1),
            to_develop: Vec::new(),
            on_screen: Arc::default(),
            entries: RefCell::default(),
            next_generation: Cell::new(0),
            demand: RefCell::default(),
            preview: RefCell::default(),
            requeue: Vec::new(),
            retries: HashMap::new(),
            bytes: 0,
            recency: BTreeMap::new(),
            next_use: 0,
            showing: Showing::TheLibrary,
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn next_generation(generations: &Cell<u64>) -> u64 {
    let generation = generations.get() + 1;
    generations.set(generation);
    generation
}

fn needed(px: f32, bucket: u32) -> u32 {
    (px * library::THUMB_MIN_FRACTION_OF_TILE_PX).min(bucket as f32).ceil() as u32
}

impl Thumbs {
    fn new_generation(&self) -> u64 {
        next_generation(&self.next_generation)
    }

    fn entry_mut<'a>(entries: &'a mut HashMap<ThumbKey, Entry>, generations: &Cell<u64>, key: &ThumbKey) -> &'a mut Entry {
        entries.entry(key.clone()).or_insert_with(|| Entry::new(next_generation(generations)))
    }

    fn entry(&mut self, key: &ThumbKey) -> &mut Entry {
        Self::entry_mut(self.entries.get_mut(), &self.next_generation, key)
    }

    pub(crate) fn a_view_build_begins(&self) {
        let mut demand = self.demand.borrow_mut();
        demand.changed |= !demand.since_the_view_build.is_empty();
        demand.since_the_view_build.clear();
        demand.built = true;
        demand.preview_asked = false;
    }

    pub(crate) fn record_preview_demand(&self, key: &ThumbKey, px: f32) -> TileImage {
        let mut demand = self.demand.borrow_mut();
        demand.preview_asked = true;
        if demand.since_the_view_build.insert(key.clone()) {
            demand.changed = true;
        }
        drop(demand);
        let mut preview = self.preview.borrow_mut();
        if preview.as_ref().is_none_or(|p| p.key != *key) {
            let entry = Entry::new(next_generation(&self.next_generation));
            *preview = Some(Preview { key: key.clone(), entry });
        }
        let entry = &mut preview.as_mut().expect("made above").entry;
        entry.wanted_px = Some(px);
        entry.image()
    }

    pub(crate) fn record_demand(&self, key: &ThumbKey, px: f32) -> TileImage {
        let mut demand = self.demand.borrow_mut();
        demand.asked.push((key.clone(), px));
        if demand.since_the_view_build.insert(key.clone()) {
            demand.changed = true;
        }
        drop(demand);
        Self::entry_mut(&mut self.entries.borrow_mut(), &self.next_generation, key).image()
    }

    pub(crate) fn shown(&self, key: &ThumbKey) -> Option<Pixels> {
        let entries = self.entries.borrow();
        entries.get(key).map(|e| &e.pixels).filter(|p| p.size() != (0, 0)).cloned()
    }

    pub(crate) fn show_now(&mut self, key: &ThumbKey, t: Thumb) {
        let shown = library::thumb_bucket(t.width.max(t.height) as f32);
        self.set_pixels(Slot::Grid, key, t, shown);
        self.evict();
    }

    pub(crate) fn bucket(&self, key: &ThumbKey) -> u32 {
        self.entries.borrow().get(key).map_or(THUMB_BUCKETS[0], Entry::bucket)
    }

    fn touch(&mut self, key: &ThumbKey) {
        crate::test_seam::note(crate::test_seam::Seen::ThumbnailEntryTouched);
        self.next_use += 1;
        let used = self.next_use;
        let entry = Self::entry_mut(self.entries.get_mut(), &self.next_generation, key);
        if let Some(before) = entry.last_used.replace(used) {
            self.recency.remove(&before);
        }
        self.recency.insert(used, key.clone());
    }

    fn drop_queued_jobs_of(&mut self, key: &ThumbKey, cancel: Cancel) {
        let kept = |k: &JobKey| k.key != *key || !cancel.cancels(k);
        self.to_develop.retain(|(k, ..)| kept(k));
        self.develops.with_queue(|q| q.retain(|(k, _)| kept(k)));
        self.jobs.with_queue(|q| q.retain(|(k, _)| kept(k)));
    }

    pub(crate) fn push_front(&mut self, key: ThumbKey, bucket: u32, job: Job<Thumb>) {
        let generation = self.new_generation();
        let entry = self.entry(&key);
        entry.generation = generation;
        entry.queued = Some(JobKind::RewritesTheFile);
        entry.forget_its_failures();
        self.drop_retries_of(&key);
        self.drop_queued_jobs_of(&key, Cancel::Everything);
        if let Some(p) = self.preview.get_mut().as_mut().filter(|p| p.key == key) {
            p.entry = Entry { pixels: p.entry.pixels.clone(), wanted_px: p.entry.wanted_px, ..Entry::new(next_generation(&self.next_generation)) };
        }
        let job_key = JobKey { slot: Slot::Grid, key, kind: JobKind::RewritesTheFile, generation, bucket };
        self.jobs.with_queue(|q| q.push_front((job_key, Box::new(move || job().map(Loaded::Done)))));
    }

    pub(crate) fn queue_due_retries(&mut self, clock: f64) -> Option<Duration> {
        let due: Vec<(Slot, ThumbKey)> = (self.retries.iter()).filter(|(_, at)| **at <= clock).map(|(k, _)| k.clone()).collect();
        for (slot, key) in due {
            self.retries.remove(&(slot, key.clone()));
            self.requeue.push((slot, key, Requeued::ForItsRetry));
        }
        let next = self.retries.values().copied().reduce(f64::min)?;
        Some(Duration::from_secs_f64(next - clock))
    }

    pub(crate) fn a_retry_is_due(&self, clock: f64) -> bool {
        self.retries.values().any(|at| *at <= clock)
    }

    fn ask_for_more(&mut self, slot: Slot, key: &ThumbKey, more: More, clock: f64, tx: &mut Tx) {
        if !self.starts_work() {
            if let More::Develop(..) = more {
                self.entry_in(slot, key).queued = None;
            }
            return;
        }
        match more {
            More::Develop(job, shown, develop) => self.to_develop.push((job, shown, develop)),
            More::ASharperBucket => self.requeue.push((slot, key.clone(), Requeued::ForASharperBucket)),
            More::ItsRetry(wait) => {
                self.retries.insert((slot, key.clone()), clock + wait.as_secs_f64());
                tx.wake_after(wait);
            }
        }
    }

    fn forget_the_failures_of(&mut self, key: &ThumbKey) {
        if let Some(e) = self.entries.get_mut().get_mut(key) {
            e.forget_its_failures();
        }
        self.retries.remove(&(Slot::Grid, key.clone()));
    }

    fn drop_retries_of(&mut self, key: &ThumbKey) {
        self.retries.retain(|(_, k), _| k != key);
    }

    fn drop_the_preview(&mut self) {
        *self.preview.get_mut() = None;
        self.retries.retain(|(slot, _), _| *slot == Slot::Grid);
        self.requeue.retain(|(slot, ..)| *slot == Slot::Grid);
    }

    pub(crate) fn follow(&mut self, showing: Showing) {
        self.showing = showing;
    }

    fn starts_work(&self) -> bool {
        self.showing == Showing::TheLibrary
    }

    pub(crate) fn queue_wanted(&mut self, job: impl Fn(&ThumbKey, u32, u32) -> Option<Job<Loaded>>) {
        if !self.starts_work() {
            return;
        }
        let demand = self.demand.get_mut();
        if std::mem::take(&mut demand.changed) {
            let now_on_screen = demand.since_the_view_build.clone();
            let left: Vec<ThumbKey> = lock(&self.on_screen).difference(&now_on_screen).cloned().collect();
            *lock(&self.on_screen) = now_on_screen;
            for key in left {
                self.forget_the_failures_of(&key);
            }
        }
        let demand = self.demand.get_mut();
        let the_preview_went = std::mem::take(&mut demand.built) && !demand.preview_asked;
        let demanded = std::mem::take(&mut demand.asked);
        if the_preview_went {
            self.drop_the_preview();
        }
        let (for_the_preview, requeued): (Vec<_>, Vec<_>) = std::mem::take(&mut self.requeue).into_iter().partition(|(slot, ..)| *slot == Slot::Preview);
        let preview = self.preview_job(&job, for_the_preview.into_iter().map(|(_, k, why)| (k, why)));
        let requeued: Vec<(ThumbKey, Requeued)> = requeued.into_iter().map(|(_, k, why)| (k, why)).collect();
        if demanded.is_empty() && requeued.is_empty() && preview.is_none() {
            return;
        }
        let mut asked: HashMap<ThumbKey, (Option<f32>, Option<Requeued>)> = HashMap::new();
        let mut keys: Vec<ThumbKey> = Vec::new();
        let by_the_views = demanded.into_iter().map(|(k, px)| (k, Some(px), None));
        let again = requeued.into_iter().map(|(k, why)| (k, None, Some(why)));
        for (key, px, why) in by_the_views.chain(again).collect::<Vec<_>>().into_iter().rev() {
            let p = asked.entry(key.clone()).or_insert_with(|| {
                keys.push(key.clone());
                (None, None)
            });
            p.0 = match (p.0, px) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            p.1 = p.1.or(why);
        }
        keys.reverse();
        let mut front: Vec<ThumbKey> = Vec::new();
        let mut new: Vec<(JobKey, Job<Loaded>)> = preview.into_iter().collect();
        for key in keys {
            let (demanded_px, requeued) = asked[&key];
            if demanded_px.is_some() {
                self.touch(&key);
            }
            let Some(entry) = self.entries.get_mut().get_mut(&key) else {
                continue;
            };
            if let Some(px) = demanded_px {
                entry.wanted_px = Some(px);
            }
            let px = entry.wanted_px.unwrap_or(0.0);
            let b = match entry.next_load(requeued) {
                NextLoad::Nothing => continue,
                NextLoad::AlreadyQueued => {
                    front.push(key);
                    continue;
                }
                NextLoad::Bucket(b) => b,
            };
            if let Some(j) = job(&key, b, needed(px, b)) {
                let entry = self.entry(&key);
                entry.queued = Some(JobKind::LoadsPixels);
                let generation = entry.generation;
                new.push((JobKey::load(Slot::Grid, key, generation, b), j));
            }
        }
        let dropped = self.jobs.with_queue(|q| {
            let mut moved = Vec::new();
            for key in &front {
                if let Some(at) = q.iter().position(|(k, _)| k.key == *key) {
                    moved.extend(q.remove(at));
                }
            }
            for j in new.into_iter().rev().chain(moved.into_iter().rev()) {
                q.push_front(j);
            }
            let mut dropped = Vec::new();
            while q.len() > MAX_QUEUED_THUMB_JOBS
                && let Some(last_load) = q.iter().rposition(|(k, _)| k.kind == JobKind::LoadsPixels)
            {
                dropped.extend(q.remove(last_load).map(|(k, _)| k));
            }
            dropped
        });
        for job in dropped {
            if let Some(slot) = self.slot_of(&job) {
                self.entry_in(slot, &job.key).queued = None;
            }
        }
        self.evict();
    }

    fn preview_job(
        &mut self,
        job: &impl Fn(&ThumbKey, u32, u32) -> Option<Job<Loaded>>,
        requeued: impl Iterator<Item = (ThumbKey, Requeued)>,
    ) -> Option<(JobKey, Job<Loaded>)> {
        let p = self.preview.get_mut().as_mut()?;
        let requeued = requeued.filter(|(k, _)| *k == p.key).map(|(_, why)| why).reduce(|a, b| if a == Requeued::ForItsRetry { a } else { b });
        if self.entries.get_mut().get(&p.key).is_some_and(|e| e.queued.is_some()) {
            return None;
        }
        let e = &mut p.entry;
        let px = e.wanted_px?;
        let NextLoad::Bucket(b) = e.next_load(requeued) else {
            return None;
        };
        let j = job(&p.key, b, needed(px, b))?;
        e.queued = Some(JobKind::LoadsPixels);
        Some((JobKey::load(Slot::Preview, p.key.clone(), e.generation, b), j))
    }

    fn slot_of(&mut self, job: &JobKey) -> Option<Slot> {
        let current = |e: &Entry| e.generation == job.generation;
        let is_current = match job.slot {
            Slot::Preview => self.preview.get_mut().as_ref().is_some_and(|p| p.key == job.key && current(&p.entry)),
            Slot::Grid => self.entries.get_mut().get(&job.key).is_some_and(current),
        };
        is_current.then_some(job.slot)
    }

    fn entry_in(&mut self, slot: Slot, key: &ThumbKey) -> &mut Entry {
        match slot {
            Slot::Grid => self.entry(key),
            Slot::Preview => &mut self.preview.get_mut().as_mut().expect("the job's slot is the preview").entry,
        }
    }

    pub(crate) fn land(&mut self, clock: f64, tx: &mut Tx) -> (bool, Vec<(ThumbKey, u32, u32)>) {
        let mut done: Vec<(JobKey, Result<Loaded, String>, bool)> =
            self.jobs.take_done().into_iter().map(|(k, r)| (k, r, false)).collect();
        done.extend(self.develops.take_done().into_iter().map(|(k, r)| (k, r, true)));
        let any = !done.is_empty();
        let mut landed = Vec::new();
        for (job, r, developed) in done {
            let Some(slot) = self.slot_of(&job) else {
                continue;
            };
            let entry = self.entry_in(slot, &job.key);
            if developed && matches!(r, Ok(Loaded::Interim(_)) | Err(_)) {
                entry.develop_failures += 1;
            }
            let key = job.key.clone();
            let (t, loaded) = match r {
                Ok(Loaded::Done(t)) => (t, job.bucket),
                Ok(Loaded::Interim(t)) => (t, BELOW_EVERY_BUCKET),
                Ok(Loaded::Develop(shown, develop)) => {
                    if let Some(t) = &shown {
                        self.show(slot, &key, t.clone(), BELOW_EVERY_BUCKET, &mut landed);
                    }
                    self.ask_for_more(slot, &key, More::Develop(job, shown, develop), clock, tx);
                    continue;
                }
                Ok(Loaded::Skipped) => {
                    entry.queued = None;
                    continue;
                }
                Err(e) => {
                    entry.queued = None;
                    self.note_failure(slot, &key, &e, clock, tx);
                    continue;
                }
            };
            entry.queued = None;
            if loaded == BELOW_EVERY_BUCKET {
                self.note_failure(slot, &key, "its raw can't be developed yet", clock, tx);
            } else {
                entry.failed = None;
                self.retries.remove(&(slot, key.clone()));
            }
            self.show(slot, &key, t, loaded, &mut landed);
            if self.entry_in(slot, &key).bucket() > loaded {
                self.ask_for_more(slot, &key, More::ASharperBucket, clock, tx);
            }
        }
        self.evict();
        (any, landed)
    }

    fn show(&mut self, slot: Slot, key: &ThumbKey, t: Thumb, loaded: u32, landed: &mut Vec<(ThumbKey, u32, u32)>) {
        landed.push((key.clone(), t.width, t.height));
        self.set_pixels(slot, key, t, loaded);
    }

    fn set_pixels(&mut self, slot: Slot, key: &ThumbKey, t: Thumb, loaded: u32) {
        let bytes = t.rgba.len();
        let entry = self.entry_in(slot, key);
        if slot == Slot::Preview {
            entry.pixels.set(t.width, t.height, t.rgba);
            entry.held = Some(Held { bytes, bucket: loaded });
            return;
        }
        entry.pixels.set(t.width, t.height, t.rgba);
        let before = entry.held.replace(Held { bytes, bucket: loaded });
        let fresh = entry.last_used.is_none();
        self.bytes += bytes;
        if let Some(before) = before {
            self.bytes -= before.bytes;
        }
        if fresh {
            self.touch(key);
        }
    }

    pub(crate) fn queue_develops(&mut self, develop: Option<Develop>) {
        let Some(d) = develop else {
            return;
        };
        for (job, shown, f) in std::mem::take(&mut self.to_develop) {
            let Some(slot) = self.slot_of(&job) else {
                continue;
            };
            let key = job.key;
            let d = d.clone();
            let entry = self.entry_in(slot, &key);
            let bucket = entry.bucket();
            entry.queued = Some(JobKind::LoadsPixels);
            let last = entry.develop_failures + 1 >= MAX_THUMB_DEVELOP_TRIES;
            let on_screen = self.on_screen.clone();
            let job = JobKey::load(slot, key.clone(), job.generation, bucket);
            self.develops.push_back(
                job,
                Box::new(move || {
                    if !lock(&on_screen).contains(&key) {
                        return Ok(Loaded::Skipped);
                    }
                    match (f(&d, bucket), shown) {
                        (Ok(Some(t)), _) => Ok(Loaded::Done(t)),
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

    fn note_failure(&mut self, slot: Slot, key: &ThumbKey, e: &str, clock: f64, tx: &mut Tx) {
        let entry = self.entry_in(slot, key);
        let tries = match entry.failed {
            None => 1,
            Some(Failed::WaitsForARetry { tries }) => tries + 1,
            Some(Failed::GaveUp) => return,
        };
        if tries == 1 {
            eprintln!("prism: no thumbnail for {key} yet: {e}");
        }
        if tries > MAX_THUMB_RETRIES {
            eprintln!("prism: no thumbnail for {key} after {MAX_THUMB_RETRIES} retries: {e}");
            entry.failed = Some(Failed::GaveUp);
            return;
        }
        entry.failed = Some(Failed::WaitsForARetry { tries });
        let wait = THUMB_RETRY_FIRST_DELAY.saturating_mul(1 << (tries - 1)).min(THUMB_RETRY_MAX);
        self.ask_for_more(slot, key, More::ItsRetry(wait), clock, tx);
    }

    fn evict(&mut self) {
        self.evict_until(|t| t.bytes <= THUMB_MEMORY_CAP_BYTES && t.recency.len() <= MAX_THUMB_KEYS_REMEMBERED);
    }

    fn evict_until(&mut self, within_budget: impl Fn(&Self) -> bool) {
        let on_screen = lock(&self.on_screen).clone();
        let mut kept_on_screen = Vec::new();
        while !within_budget(self)
            && let Some((used, key)) = self.recency.pop_first()
        {
            if on_screen.contains(&key) {
                kept_on_screen.push((used, key));
                continue;
            }
            self.forget_the_pixels_of(&key);
        }
        self.recency.extend(kept_on_screen);
    }

    fn forget_the_pixels_of(&mut self, key: &ThumbKey) {
        let Some(entry) = self.entries.get_mut().get_mut(key) else {
            return;
        };
        let rewriting = entry.queued == Some(JobKind::RewritesTheFile);
        if let Some(held) = entry.held.take() {
            self.bytes -= held.bytes;
        }
        if let Some(used) = entry.last_used.take() {
            self.recency.remove(&used);
        }
        if rewriting {
            entry.pixels.set(0, 0, Vec::new());
            return;
        }
        self.entries.get_mut().remove(key);
        self.retries.remove(&(Slot::Grid, key.clone()));
        self.drop_queued_jobs_of(key, Cancel::TheGridsLoads);
    }

    pub(crate) fn remove(&mut self, key: &ThumbKey) {
        if self.preview.get_mut().as_ref().is_some_and(|p| p.key == *key) {
            self.drop_the_preview();
        }
        let Some(entry) = self.entries.get_mut().remove(key) else {
            return;
        };
        if let Some(held) = entry.held {
            self.bytes -= held.bytes;
        }
        if let Some(used) = entry.last_used {
            self.recency.remove(&used);
        }
        self.drop_retries_of(key);
        if entry.queued.is_some() || self.to_develop.iter().any(|(k, ..)| k.key == *key) {
            self.drop_queued_jobs_of(key, Cancel::Everything);
        }
    }

    pub(crate) fn blank(&mut self, key: &ThumbKey) {
        let entry = self.entry(key);
        let held = entry.held.take();
        entry.forget_its_failures();
        entry.pixels.set(0, 0, Vec::new());
        self.retries.remove(&(Slot::Grid, key.clone()));
        if let Some(held) = held {
            self.bytes -= held.bytes;
        }
    }

    pub(crate) fn loading(&self) -> bool {
        self.jobs.busy()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.jobs.busy() || self.develops.busy() || !self.to_develop.is_empty() || !self.requeue.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn loaded_bucket(&self, key: &ThumbKey) -> Option<u32> {
        self.entries.borrow().get(key)?.held.map(|h| h.bucket)
    }

    #[cfg(test)]
    pub(crate) fn waits_for_its_retry(&self, key: &ThumbKey) -> bool {
        self.retries.contains_key(&(Slot::Grid, key.clone()))
    }

    #[cfg(test)]
    pub(crate) fn pixels_of(&self, key: &ThumbKey) -> Option<Pixels> {
        self.entries.borrow().get(key).map(|e| e.pixels.clone())
    }

    pub(crate) fn keep_a_budget_while_a_photo_is_open(&mut self) {
        self.jobs.with_queue(|q| q.retain(|(k, _)| !Cancel::Loads.cancels(k)));
        self.develops.clear();
        self.to_develop.clear();
        lock(&self.on_screen).clear();
        *self.demand.get_mut() = Demand::default();
        *self.preview.get_mut() = None;
        self.requeue.clear();
        self.retries.clear();
        for e in self.entries.get_mut().values_mut() {
            e.queued = e.queued.filter(|&kind| kind == JobKind::RewritesTheFile);
            e.forget_its_failures();
        }
        self.evict_until(|t| t.bytes <= THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: ThumbKey = ThumbKey::Library(PhotoId::numbered(1));

    fn thumb(v: u8) -> Thumb {
        Thumb {
            width: 1,
            height: 1,
            rgba: vec![v, v, v, 255],
        }
    }

    pub(crate) fn shown(t: &Thumbs, key: &ThumbKey) -> Option<u8> {
        let px = t.pixels_of(key)?;
        px.with_rgba(|_, _, rgba| rgba.first().copied()).flatten()
    }

    fn land_until(t: &mut Thumbs, what: &str, done: impl Fn(&Thumbs, bool) -> bool) {
        for _ in 0..2000 {
            let (any, _) = t.land(0.0, &mut Tx::default());
            if done(t, any) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn a_job_older_than_a_push_front_is_dropped_when_it_lands() {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = std::sync::Mutex::new(Some(wait));
        let _ = t.record_demand(&PHOTO, 0.0);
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
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(200))));
        go.send(()).unwrap();
        land_until(&mut t, "the new thumbnail", |t, _| {
            assert_ne!(shown(t, &PHOTO), Some(10), "the stale one is never shown");
            shown(t, &PHOTO) == Some(200)
        });
        assert!(t.entries.borrow().values().all(|e| e.queued.is_none()));
    }

    fn occupy_every_loader(t: &mut Thumbs) -> std::sync::mpsc::Sender<()> {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        for id in 100..100 + THUMB_LOADER_THREADS as u64 {
            let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(id)), 0.0);
        }
        t.queue_wanted(|_, _, _| {
            let wait = wait.clone();
            Some(Box::new(move || {
                let _ = lock(&wait).recv();
                Ok(Loaded::Skipped)
            }))
        });
        land_until(t, "every loader to be busy", |t, _| t.jobs.with_queue(|q| q.is_empty()));
        go
    }

    #[test]
    fn a_rewrite_whose_entry_is_evicted_before_it_runs_still_rewrites_the_file() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0);
        t.queue_wanted(|_, _, _| None);
        let go = occupy_every_loader(&mut t);
        let rewritten = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wrote = rewritten.clone();
        t.push_front(PHOTO, 512, Box::new(move || {
            wrote.store(true, std::sync::atomic::Ordering::SeqCst);
            Ok(thumb(7))
        }));
        t.a_view_build_begins();
        t.queue_wanted(|_, _, _| None);
        t.evict_until(|t| t.recency.is_empty());
        assert!(t.recency.is_empty(), "the entry was evicted");
        assert!(t.jobs.with_queue(|q| q.iter().any(|(k, _)| k.key == PHOTO)), "eviction keeps the rewrite queued");
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
        land_until(&mut t, "the rewrite", |t, _| shown(t, &PHOTO) == Some(7));
        assert!(rewritten.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(t.bytes, 4, "the rewritten pixels are counted again");
    }

    #[test]
    fn a_large_thumbnail_loads_small_first_then_sharp() {
        let mut t = Thumbs::new(&AppWake::default());
        let px = t.record_demand(&PHOTO, 1500.0).pixels;
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let job = |asked: &std::sync::Arc<std::sync::Mutex<Vec<u32>>>| {
            let asked = asked.clone();
            move |_: &ThumbKey, b: u32, _: u32| -> Option<Job<Loaded>> {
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
        land_until(&mut t, "the small one", |t, _| t.loaded_bucket(&PHOTO).is_some());
        assert_eq!(px.with_rgba(|w, _, _| w), Some(512));
        t.queue_wanted(job(&asked));
        land_until(&mut t, "the sharp one", |t, _| {
            t.loaded_bucket(&PHOTO) == Some(2048)
        });
        assert_eq!(px.with_rgba(|w, _, _| w), Some(2048), "the same image, sharper");
        let _ = t.record_demand(&PHOTO, 1500.0);
        t.queue_wanted(job(&asked));
        assert_eq!(*asked.lock().unwrap(), [512, 2048]);
    }

    #[test]
    fn a_thumbnail_that_failed_is_asked_for_again_once_its_retry_is_due_without_the_view_asking() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let failing = |asked: &std::sync::Arc<std::sync::atomic::AtomicU32>| {
            let asked = asked.clone();
            move |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(|| Err("not yet".into())))
            }
        };
        t.queue_wanted(failing(&asked));
        land_until(&mut t, "the failure", |t, _| t.entries.borrow()[&PHOTO].failed.is_some());
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        let touched = crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched);
        assert_eq!(t.queue_due_retries(0.0), Some(THUMB_RETRY_FIRST_DELAY), "it waits out its retry");
        t.queue_wanted(failing(&asked));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched), touched, "a waiting retry is not demand");
        let _ = t.record_demand(&PHOTO, 0.0);
        t.queue_wanted(failing(&asked));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "the views asking does not cut its wait short");
        assert!(t.a_retry_is_due(due));
        assert_eq!(t.queue_due_retries(due), None);
        t.queue_wanted(failing(&asked));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2, "the retry runs when it is due");
    }

    #[test]
    fn a_thumbnail_that_keeps_failing_is_retried_a_bounded_number_of_times() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let failing = move |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Err("never".into())))
        };
        let mut clock = 0.0;
        t.queue_wanted(&failing);
        for tried in 1..=MAX_THUMB_RETRIES + 1 {
            let after_this_try = if tried > MAX_THUMB_RETRIES { Failed::GaveUp } else { Failed::WaitsForARetry { tries: tried } };
            land_until(&mut t, "the failure", |t, _| t.entries.borrow()[&PHOTO].failed == Some(after_this_try));
            clock += THUMB_RETRY_MAX.as_secs_f64();
            t.queue_due_retries(clock);
            t.queue_wanted(&failing);
        }
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), MAX_THUMB_RETRIES + 1, "the first try and its retries");
        assert!(t.retries.is_empty(), "no retry is left once they are spent");
    }

    #[test]
    fn a_thumbnail_that_gave_up_says_so_and_is_asked_for_again_once_scrolled_back() {
        let mut t = Thumbs::new(&AppWake::default());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let failing = move |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Err("never".into())))
        };
        let look = |t: &mut Thumbs| {
            t.a_view_build_begins();
            t.record_demand(&PHOTO, 0.0).could_not_load
        };
        let mut clock = 0.0;
        while !look(&mut t) {
            t.queue_due_retries(clock);
            t.queue_wanted(&failing);
            land_until(&mut t, "the failure", |t, _| t.entries.borrow()[&PHOTO].queued.is_none());
            clock += THUMB_RETRY_MAX.as_secs_f64();
        }
        let tries = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(tries, MAX_THUMB_RETRIES + 1, "it gave up after its retries");
        t.queue_wanted(&failing);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), tries, "looking at a tile that gave up does not ask again");
        t.a_view_build_begins();
        t.queue_wanted(&failing);
        assert!(!look(&mut t), "scrolled back, it is loading again");
        t.queue_wanted(&failing);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), tries + 1, "scrolled away and back it is asked for again");
    }

    #[test]
    fn demanding_the_visible_keys_touches_only_their_entries_however_many_are_remembered() {
        let mut t = Thumbs::new(&AppWake::default());
        let remembered = 1000;
        for id in 0..remembered {
            let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(id)), 0.0);
        }
        t.queue_wanted(|_, _, _| None);
        let before = crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched);
        let visible = 6;
        for id in 0..visible {
            let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(id)), 0.0);
        }
        t.queue_wanted(|_, _, _| None);
        let touched = crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched) - before;
        assert_eq!(touched, visible as usize);
        assert_eq!(t.recency.len(), remembered as usize, "every key is still remembered");
        assert_eq!(t.recency.values().next_back(), Some(&ThumbKey::Library(PhotoId::numbered(visible - 1))), "the latest demanded is the most recent");
    }

    #[test]
    fn on_screen_is_every_key_the_views_asked_for_since_the_latest_build() {
        let mut t = Thumbs::new(&AppWake::default());
        t.a_view_build_begins();
        let many = 100;
        for id in 0..many {
            let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(id)), 0.0);
        }
        t.queue_wanted(|_, _, _| None);
        assert_eq!(lock(&t.on_screen).len(), many as usize, "more than a fixed count are on screen");
        t.a_view_build_begins();
        let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(many)), 0.0);
        t.queue_wanted(|_, _, _| None);
        assert_eq!(*lock(&t.on_screen), HashSet::from([ThumbKey::Library(PhotoId::numbered(many))]));
        t.a_view_build_begins();
        t.queue_wanted(|_, _, _| None);
        assert!(lock(&t.on_screen).is_empty(), "a build that shows no thumbnail leaves none on screen");
    }

    #[test]
    fn the_desk_preview_holds_its_image_outside_the_grids_budget_and_recency() {
        let mut t = Thumbs::new(&AppWake::default());
        t.a_view_build_begins();
        let tile = t.record_demand(&PHOTO, 300.0).pixels;
        let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
        let sized = |_: &ThumbKey, b: u32, _: u32| -> Option<Job<Loaded>> {
            Some(Box::new(move || Ok(Loaded::Done(Thumb { width: b, height: 1, rgba: vec![0; b as usize * 4] }))))
        };
        t.queue_wanted(sized);
        for _ in 0..2000 {
            t.land(0.0, &mut Tx::default());
            t.queue_wanted(sized);
            if preview.with_rgba(|w, _, _| w) == Some(2048) && t.loaded_bucket(&PHOTO).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(preview.with_rgba(|w, _, _| w), Some(2048), "the preview is sharp");
        assert_eq!(tile.with_rgba(|w, _, _| w), Some(512), "the tile keeps its own size");
        assert_eq!(t.bytes, 512 * 4, "only the tile counts against the grid's budget");
        assert_eq!(t.recency.len(), 1);
        t.a_view_build_begins();
        t.queue_wanted(sized);
        assert!(t.preview.borrow().is_none(), "a build without the preview lets its image go");
    }

    #[test]
    fn a_preview_whose_first_develop_finds_the_engine_busy_sharpens_once_the_engine_is_free() {
        let mut t = Thumbs::new(&AppWake::default());
        let stand_in = |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
            Some(Box::new(|| {
                let develop: DevelopFn = Box::new(|_, b| Ok(Some(Thumb { width: b, height: 1, rgba: vec![0; b as usize * 4] })));
                Ok(Loaded::Develop(Some(thumb(3)), develop))
            }))
        };
        let width = |px: &Pixels| px.with_rgba(|w, _, _| w);
        t.a_view_build_begins();
        let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
        t.queue_wanted(stand_in);
        land_until(&mut t, "the stand-in", |t, _| !t.to_develop.is_empty());
        assert_eq!(width(&preview), Some(1), "the stand-in shows while it waits");
        let mut tx = Tx::default();
        t.queue_develops(None);
        let free = Develop::for_a_test();
        let mut clock = 0.0;
        for _ in 0..2000 {
            clock += THUMB_RETRY_FIRST_DELAY.as_secs_f64();
            t.a_view_build_begins();
            let _ = t.record_preview_demand(&PHOTO, 2048.0);
            t.queue_due_retries(clock);
            t.queue_wanted(stand_in);
            t.land(clock, &mut tx);
            t.queue_develops(Some(free.clone()));
            if width(&preview) == Some(2048) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the preview never sharpened");
    }

    #[test]
    fn a_decoded_raw_waits_for_a_busy_engine_without_being_decoded_again() {
        let mut t = Thumbs::new(&AppWake::default());
        let decoded = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let decode = |decoded: &Arc<std::sync::atomic::AtomicU32>| {
            let decoded = decoded.clone();
            move |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
                decoded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(|| {
                    let develop: DevelopFn = Box::new(|_, b| Ok(Some(Thumb { width: b, height: 1, rgba: vec![0; b as usize * 4] })));
                    Ok(Loaded::Develop(Some(thumb(3)), develop))
                }))
            }
        };
        let busy_for_seconds = 10;
        for second in 0..busy_for_seconds {
            let clock = f64::from(second);
            t.a_view_build_begins();
            let _ = t.record_demand(&PHOTO, 600.0);
            t.queue_due_retries(clock);
            t.queue_wanted(decode(&decoded));
            land_until(&mut t, "the decode", |t, _| !t.to_develop.is_empty());
            t.queue_develops(None);
        }
        assert_eq!(decoded.load(std::sync::atomic::Ordering::SeqCst), 1, "decoded once while the engine is busy");
        t.queue_develops(Some(Develop::for_a_test()));
        land_until(&mut t, "the develop", |t, _| t.loaded_bucket(&PHOTO).is_some_and(|b| b > BELOW_EVERY_BUCKET));
        assert_eq!(decoded.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_job_dropped_from_a_full_queue_unqueues_only_the_slot_it_belongs_to() {
        let mut t = Thumbs::new(&AppWake::default());
        let go = occupy_every_loader(&mut t);
        let never = |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> { Some(Box::new(|| Ok(Loaded::Skipped))) };
        t.a_view_build_begins();
        let _ = t.record_preview_demand(&PHOTO, 2048.0);
        t.queue_wanted(never);
        t.a_view_build_begins();
        let _ = t.record_preview_demand(&PHOTO, 2048.0);
        let _ = t.record_demand(&PHOTO, 300.0);
        for id in 1000..1000 + MAX_QUEUED_THUMB_JOBS as u64 {
            let _ = t.record_demand(&ThumbKey::Library(PhotoId::numbered(id)), 300.0);
        }
        t.queue_wanted(never);
        let queued = |t: &Thumbs, slot: Slot| t.jobs.with_queue(|q| q.iter().any(|(k, _)| k.key == PHOTO && k.slot == slot));
        assert!(!queued(&t, Slot::Preview), "the preview's job was dropped");
        assert!(queued(&t, Slot::Grid), "the tile's job is still queued");
        assert!(t.preview.borrow().as_ref().unwrap().entry.queued.is_none(), "the preview will be asked for again");
        assert!(t.entries.borrow()[&PHOTO].queued.is_some(), "the tile is not asked for twice");
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
    }

    #[test]
    fn a_first_pass_landing_while_a_photo_is_open_queues_nothing() {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(Some(wait));
        let asked = std::sync::atomic::AtomicU32::new(0);
        let job = |_: &ThumbKey, b: u32, _: u32| -> Option<Job<Loaded>> {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let wait = lock(&wait).take();
            Some(Box::new(move || {
                if let Some(wait) = wait {
                    let _ = wait.recv();
                }
                Ok(Loaded::Done(Thumb { width: b, height: 1, rgba: vec![0; b as usize * 4] }))
            }))
        };
        let _ = t.record_demand(&PHOTO, 1500.0);
        t.queue_wanted(job);
        land_until(&mut t, "the first pass to start", |t, _| t.jobs.with_queue(|q| q.is_empty()));
        t.follow(Showing::APhoto);
        t.keep_a_budget_while_a_photo_is_open();
        go.send(()).unwrap();
        land_until(&mut t, "the first pass", |t, _| t.loaded_bucket(&PHOTO).is_some());
        t.queue_wanted(job);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1, "no sharper copy is asked for while the photo is open");
        assert!(!t.jobs.busy());
        t.follow(Showing::TheLibrary);
        let _ = t.record_demand(&PHOTO, 1500.0);
        t.queue_wanted(job);
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2, "back in the library the tile asks for its sharper copy");
    }

    #[test]
    fn pixels_shown_at_once_are_counted_and_take_a_recency_slot() {
        let mut t = Thumbs::new(&AppWake::default());
        t.show_now(&PHOTO, thumb(5));
        assert_eq!((t.bytes, t.recency.len()), (4, 1));
        t.show_now(&PHOTO, Thumb { width: 2, height: 1, rgba: vec![0; 8] });
        assert_eq!((t.bytes, t.recency.len()), (8, 1), "showing again replaces what it counted");
        t.remove(&PHOTO);
        assert_eq!((t.bytes, t.recency.len()), (0, 0));
    }

    #[test]
    fn what_is_on_screen_is_not_evicted_even_over_the_budget() {
        let mut t = Thumbs::new(&AppWake::default());
        let off = ThumbKey::Library(PhotoId::numbered(2));
        t.a_view_build_begins();
        for key in [&off, &PHOTO] {
            let _ = t.record_demand(key, 0.0);
        }
        t.queue_wanted(|_, _, _| Some(Box::new(|| Ok(Loaded::Done(thumb(9))))));
        land_until(&mut t, "both", |t, _| t.loaded_bucket(&PHOTO).is_some() && t.loaded_bucket(&off).is_some());
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0);
        t.queue_wanted(|_, _, _| None);
        t.evict_until(|t| t.bytes == 0);
        assert!(t.loaded_bucket(&off).is_none(), "what left the screen is evicted");
        assert!(t.loaded_bucket(&PHOTO).is_some(), "the visible tile stays though the budget is exceeded");
        assert_eq!((t.bytes, t.recency.len()), (4, 1));
    }

    #[test]
    fn opening_a_photo_keeps_the_most_recent_thumbnails_within_a_budget() {
        let mut t = Thumbs::new(&AppWake::default());
        let big = THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN / 4;
        let ids = (0..8u64).map(PhotoId::numbered);
        for id in ids.clone() {
            let key = ThumbKey::Library(id);
            let _ = t.record_demand(&key, 0.0);
            t.queue_wanted(|_, _, _| None);
            t.push_front(key.clone(), 512, Box::new(move || Ok(Thumb { width: 1, height: 1, rgba: vec![0; big] })));
            land_until(&mut t, "the thumbnail", |t, _| t.loaded_bucket(&key).is_some());
        }
        t.keep_a_budget_while_a_photo_is_open();
        assert!(t.bytes <= THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN);
        let kept: Vec<PhotoId> = ids.filter(|id| t.loaded_bucket(&ThumbKey::Library(*id)).is_some()).collect();
        assert_eq!(kept, [4, 5, 6, 7].map(PhotoId::numbered), "the most recently used are kept");
        assert!(!t.in_flight());
    }

    #[test]
    fn a_removed_key_leaves_nothing_behind() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0);
        t.queue_wanted(|_, _, _| None);
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(1))));
        land_until(&mut t, "the thumbnail", |t, _| t.loaded_bucket(&PHOTO).is_some());
        t.remove(&PHOTO);
        assert!(t.entries.borrow().is_empty());
        assert!(t.recency.is_empty());
        assert_eq!(t.bytes, 0);
        assert!(!t.in_flight());
    }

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
