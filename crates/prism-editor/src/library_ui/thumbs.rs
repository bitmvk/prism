use super::Develop;
use crate::jobs::{AppWake, Job, Jobs, sort_by_key_of_the_job};
use crate::library::{self, PhotoId, THUMB_BUCKETS};
use crate::media::Thumb;
use prism_core::poison;
use rune::{Pixels, Tx};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry as MapEntry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::Range;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_THUMB_KEYS_REMEMBERED: usize = 4000;
const MAX_QUEUED_THUMB_LOADS: usize = 240;
#[cfg(test)]
const THUMB_LOADER_THREADS: usize = 3;
const MAX_THUMB_DEVELOP_TRIES: u32 = 3;
pub(crate) const THUMB_RETRY_FIRST_DELAY: Duration = Duration::from_secs(1);
const THUMB_RETRY_MAX: Duration = Duration::from_secs(60);
const MAX_THUMB_RETRIES: u32 = 5;
const BELOW_EVERY_BUCKET: u32 = 0;
const AN_OLDER_EDIT_BELOW_EVERY_BUCKET: u32 = 1;
#[cfg(test)]
const THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN: usize = 32 << 20;

pub(crate) enum Loaded {
    Done(Thumb),
    DoneAtBucket(Thumb, u32),
    Interim(Thumb),
    Develop(Option<Thumb>, DevelopFn),
    Skipped,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ThumbSize {
    pub(crate) bucket: u32,
    pub(crate) need: u32,
}

impl ThumbSize {
    fn for_a_tile(px: f32, bucket: u32) -> Self {
        Self {
            bucket,
            need: needed(px, bucket),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TileSpot {
    ListRow(usize),
    AlwaysOnScreen,
}

type OnScreen = HashMap<ThumbKey, TileSpot>;

fn rows_away(spot: Option<&TileSpot>, in_view: &Range<usize>) -> usize {
    match spot {
        None => usize::MAX,
        Some(TileSpot::AlwaysOnScreen) => 0,
        Some(&TileSpot::ListRow(row)) if row < in_view.start => in_view.start - row,
        Some(&TileSpot::ListRow(row)) => (row + 1).saturating_sub(in_view.end),
    }
}

fn wait_of(job: &JobKey, on_screen: &OnScreen, in_view: &Range<usize>) -> usize {
    match job.slot {
        Slot::Preview => 0,
        Slot::Grid => rows_away(on_screen.get(&job.key), in_view),
    }
}

pub(crate) struct Rewrite {
    pub(crate) key: ThumbKey,
    pub(crate) bucket: u32,
    pub(crate) job: Job<Loaded>,
}

pub(crate) enum Developer {
    Ready(Develop),
    NotYet,
    NoneComing,
}

impl Developer {
    pub(crate) fn of(develop: Option<Develop>, engine: crate::state::EngineIs) -> Self {
        use crate::state::EngineIs;
        match (develop, engine) {
            (Some(develop), _) => Developer::Ready(develop),
            (None, EngineIs::Starting | EngineIs::Running) => Developer::NotYet,
            (None, EngineIs::LostAndNotBack | EngineIs::CannotStart) => Developer::NoneComing,
        }
    }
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
        Self {
            slot,
            key,
            kind: JobKind::LoadsPixels,
            generation,
            bucket,
        }
    }
}

struct Entry {
    pixels: Pixels,
    wanted_px: Option<f32>,
    queued: Option<JobKind>,
    held: Option<Held>,
    last_used: Option<u64>,
    failed: Option<Failed>,
    its_last_series_gave_up: bool,
    develop_failures: u32,
    generation: u64,
    kept_only_for_its_rewrite: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Held {
    bytes: usize,
    bucket: u32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Failed {
    WaitsForARetry { tries: u32, due: f64 },
    GaveUp,
}

pub(crate) struct TileImage {
    pub(crate) pixels: Pixels,
    pub(crate) could_not_load: bool,
}

impl TileImage {
    pub(crate) fn label_for(&self, name: &str) -> String {
        match self.could_not_load {
            true => format!("{name}, could not load"),
            false => name.to_string(),
        }
    }
}

impl Entry {
    fn image(&self) -> TileImage {
        TileImage {
            pixels: self.pixels.clone(),
            could_not_load: self.its_last_series_gave_up && self.held.is_none(),
        }
    }

    fn forget_its_failures(&mut self) {
        self.loaded();
        self.develop_failures = 0;
    }

    fn loaded(&mut self) {
        self.failed = None;
        self.its_last_series_gave_up = false;
    }

    fn gives_up(&mut self) {
        self.failed = Some(Failed::GaveUp);
        self.its_last_series_gave_up = true;
    }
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
            its_last_series_gave_up: false,
            develop_failures: 0,
            generation,
            kept_only_for_its_rewrite: false,
        }
    }

    fn bucket(&self) -> u32 {
        self.wanted_px
            .map_or(THUMB_BUCKETS[0], library::thumb_bucket)
    }

    fn next_load(&self, clock: f64) -> NextLoad {
        let loaded = self.held.map(|h| h.bucket);
        if loaded.is_some_and(|b| b >= self.bucket()) {
            return NextLoad::Nothing;
        }
        if self.queued.is_some() {
            return NextLoad::AlreadyQueued;
        }
        match self.failed {
            Some(Failed::GaveUp) => return NextLoad::Nothing,
            Some(Failed::WaitsForARetry { due, .. }) if due > clock => return NextLoad::Nothing,
            Some(Failed::WaitsForARetry { .. }) | None => {}
        }
        NextLoad::Bucket(if loaded.is_none() {
            THUMB_BUCKETS[0]
        } else {
            self.bucket()
        })
    }

    fn starts_a_new_series_if_it_gave_up(&mut self, clock: f64) {
        if self.failed == Some(Failed::GaveUp) {
            self.failed = Some(Failed::WaitsForARetry {
                tries: 0,
                due: clock + THUMB_RETRY_FIRST_DELAY.as_secs_f64(),
            });
        }
    }

    fn next_needs_the_store_in(&self, clock: f64) -> Option<Duration> {
        match self.failed {
            Some(Failed::WaitsForARetry { due, .. }) if due > clock => {
                Some(Duration::from_secs_f64(due - clock))
            }
            _ => None,
        }
    }

    fn its_retry_is_due(&self, clock: f64) -> bool {
        matches!(self.failed, Some(Failed::WaitsForARetry { due, .. }) if due <= clock)
    }

    fn owes_a_load_unasked(&self, clock: f64) -> bool {
        let started = self.failed.is_some() || self.held.is_some();
        started && matches!(self.next_load(clock), NextLoad::Bucket(_))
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
    since_the_view_build: OnScreen,
    changed: bool,
    built: bool,
    preview_asked: bool,
}

impl Demand {
    fn is_on_screen(&mut self, key: &ThumbKey, spot: TileSpot) {
        match self.since_the_view_build.entry(key.clone()) {
            MapEntry::Vacant(vacant) => {
                vacant.insert(spot);
                self.changed = true;
            }
            MapEntry::Occupied(mut occupied) => {
                if *occupied.get() != spot && *occupied.get() != TileSpot::AlwaysOnScreen {
                    occupied.insert(spot);
                    self.changed = true;
                }
            }
        }
    }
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
    a_developer_may_come: bool,
    on_screen: Arc<Mutex<OnScreen>>,
    rows_in_view: Range<usize>,
    entries: RefCell<HashMap<ThumbKey, Entry>>,
    next_generation: Cell<u64>,
    demand: RefCell<Demand>,
    preview: RefCell<Option<Preview>>,
    bytes: usize,
    recency: BTreeMap<u64, ThumbKey>,
    next_use: u64,
    showing: Showing,
}

impl Thumbs {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            jobs: wake.pool("prism-thumbs", crate::device_memory::thumb_loader_threads()),
            develops: wake.pool("prism-develop", 1),
            to_develop: Vec::new(),
            a_developer_may_come: true,
            on_screen: Arc::default(),
            rows_in_view: 0..0,
            entries: RefCell::default(),
            next_generation: Cell::new(0),
            demand: RefCell::default(),
            preview: RefCell::default(),
            bytes: 0,
            recency: BTreeMap::new(),
            next_use: 0,
            showing: Showing::TheLibrary,
        }
    }
}

fn next_generation(generations: &Cell<u64>) -> u64 {
    let generation = generations.get() + 1;
    generations.set(generation);
    generation
}

fn needed(px: f32, bucket: u32) -> u32 {
    (px * library::THUMB_MIN_FRACTION_OF_TILE_PX)
        .min(bucket as f32)
        .ceil() as u32
}

impl Thumbs {
    fn new_generation(&self) -> u64 {
        next_generation(&self.next_generation)
    }

    fn entry_mut<'a>(
        entries: &'a mut HashMap<ThumbKey, Entry>,
        generations: &Cell<u64>,
        key: &ThumbKey,
    ) -> &'a mut Entry {
        entries
            .entry(key.clone())
            .or_insert_with(|| Entry::new(next_generation(generations)))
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
        demand.is_on_screen(key, TileSpot::AlwaysOnScreen);
        drop(demand);
        let mut preview = self.preview.borrow_mut();
        if preview.as_ref().is_none_or(|p| p.key != *key) {
            let entry = Entry::new(next_generation(&self.next_generation));
            *preview = Some(Preview {
                key: key.clone(),
                entry,
            });
        }
        let entry = &mut preview.as_mut().expect("made above").entry;
        entry.wanted_px = Some(px);
        entry.image()
    }

    pub(crate) fn record_demand(&self, key: &ThumbKey, px: f32, spot: TileSpot) -> TileImage {
        let mut demand = self.demand.borrow_mut();
        demand.asked.push((key.clone(), px));
        demand.is_on_screen(key, spot);
        drop(demand);
        Self::entry_mut(&mut self.entries.borrow_mut(), &self.next_generation, key).image()
    }

    pub(crate) fn shown(&self, key: &ThumbKey) -> Option<Pixels> {
        let entries = self.entries.borrow();
        entries
            .get(key)
            .map(|e| &e.pixels)
            .filter(|p| p.size() != (0, 0))
            .cloned()
    }

    pub(crate) fn show_now(&mut self, key: &ThumbKey, t: Thumb) {
        let shown = library::thumb_bucket(t.width.max(t.height) as f32);
        self.set_pixels(Slot::Grid, key, t, shown);
        self.evict();
    }

    pub(crate) fn bucket(&self, key: &ThumbKey) -> u32 {
        self.entries
            .borrow()
            .get(key)
            .map_or(THUMB_BUCKETS[0], Entry::bucket)
    }

    fn touch(&mut self, key: &ThumbKey) {
        crate::test_seam::note(crate::test_seam::Seen::ThumbnailEntryTouched);
        self.next_use += 1;
        let used = self.next_use;
        let entry = Self::entry_mut(self.entries.get_mut(), &self.next_generation, key);
        entry.kept_only_for_its_rewrite = false;
        if let Some(before) = entry.last_used.replace(used) {
            self.recency.remove(&before);
        }
        self.recency.insert(used, key.clone());
    }

    pub(crate) fn rows_in_view(&self) -> Range<usize> {
        self.rows_in_view.clone()
    }

    pub(crate) fn show_rows(&mut self, in_view: Range<usize>) {
        self.rows_in_view = in_view;
        self.order_the_queues_by_distance_from_the_view();
    }

    fn order_the_queues_by_distance_from_the_view(&self) {
        let on_screen = poison::lock(&self.on_screen);
        let wait = |job: &JobKey| wait_of(job, &on_screen, &self.rows_in_view);
        self.jobs.sort_queue_by_key(wait);
        self.develops.sort_queue_by_key(wait);
    }

    fn drop_queued_jobs(&mut self, doomed: impl Fn(&JobKey) -> bool) {
        let kept = |k: &JobKey| !doomed(k);
        self.to_develop.retain(|(k, ..)| kept(k));
        self.develops.with_queue(|q| q.retain(|(k, _)| kept(k)));
        self.jobs.with_queue(|q| q.retain(|(k, _)| kept(k)));
    }

    fn drop_queued_jobs_of(&mut self, key: &ThumbKey, cancel: Cancel) {
        self.drop_queued_jobs(|job| job.key == *key && cancel.cancels(job));
    }

    pub(crate) fn push_front(&mut self, key: ThumbKey, bucket: u32, job: Job<Thumb>) {
        self.rewrite(vec![Rewrite {
            key,
            bucket,
            job: Box::new(move || job().map(Loaded::Done)),
        }]);
    }

    pub(crate) fn rewrite(&mut self, rewrites: Vec<Rewrite>) {
        let mut queued = Vec::with_capacity(rewrites.len());
        for Rewrite { key, bucket, job } in rewrites {
            let generation = self.new_generation();
            let entry = self.entry(&key);
            entry.generation = generation;
            entry.queued = Some(JobKind::RewritesTheFile);
            entry.forget_its_failures();
            if let Some(p) = self.preview.get_mut().as_mut().filter(|p| p.key == key) {
                p.entry = Entry {
                    pixels: p.entry.pixels.clone(),
                    wanted_px: p.entry.wanted_px,
                    ..Entry::new(next_generation(&self.next_generation))
                };
            }
            let job_key = JobKey {
                slot: Slot::Grid,
                key,
                kind: JobKind::RewritesTheFile,
                generation,
                bucket,
            };
            queued.push((job_key, job));
        }
        let rewritten: HashSet<ThumbKey> = queued.iter().map(|(k, _)| k.key.clone()).collect();
        self.drop_queued_jobs(|job| rewritten.contains(&job.key));
        self.jobs.with_queue(|q| {
            for job in queued.into_iter().rev() {
                q.push_front(job);
            }
        });
        self.order_the_queues_by_distance_from_the_view();
    }

    pub(crate) fn a_retry_is_due(&self, clock: f64) -> bool {
        if !self.starts_work() {
            return false;
        }
        let entries = self.entries.borrow();
        let on_the_grid = poison::lock(&self.on_screen)
            .keys()
            .any(|k| entries.get(k).is_some_and(|e| e.its_retry_is_due(clock)));
        on_the_grid
            || self
                .preview
                .borrow()
                .as_ref()
                .is_some_and(|p| p.entry.its_retry_is_due(clock))
    }

    fn ask_for_its_develop(
        &mut self,
        slot: Slot,
        job: JobKey,
        shown: Option<Thumb>,
        develop: DevelopFn,
    ) {
        if !self.starts_work() {
            self.entry_in(slot, &job.key).queued = None;
            return;
        }
        self.entry_in(slot, &job.key).queued = Some(JobKind::LoadsPixels);
        let load = JobKey::load(slot, job.key, job.generation, job.bucket);
        self.to_develop.push((load, shown, develop));
    }

    fn wants(&self, slot: Slot, key: &ThumbKey) -> bool {
        self.starts_work()
            && (slot == Slot::Preview || poison::lock(&self.on_screen).contains_key(key))
    }

    fn drop_the_preview(&mut self) {
        *self.preview.get_mut() = None;
    }

    pub(crate) fn follow(&mut self, showing: Showing) {
        let pauses = showing == Showing::APhoto && self.showing != Showing::APhoto;
        self.showing = showing;
        if pauses {
            self.pause();
        }
    }

    fn starts_work(&self) -> bool {
        self.showing == Showing::TheLibrary
    }

    pub(crate) fn queue_wanted(
        &mut self,
        clock: f64,
        tx: &mut Tx,
        job: impl Fn(&ThumbKey, ThumbSize, ThumbSize) -> Option<Job<Loaded>>,
    ) {
        if !self.starts_work() {
            return;
        }
        let demand = self.demand.get_mut();
        if std::mem::take(&mut demand.changed) {
            let now_on_screen = demand.since_the_view_build.clone();
            let came: Vec<ThumbKey> = {
                let before = poison::lock(&self.on_screen);
                now_on_screen
                    .keys()
                    .filter(|key| !before.contains_key(key))
                    .cloned()
                    .collect()
            };
            *poison::lock(&self.on_screen) = now_on_screen;
            let entries = self.entries.get_mut();
            for key in came {
                let Some(entry) = entries.get_mut(&key) else {
                    continue;
                };
                entry.starts_a_new_series_if_it_gave_up(clock);
                if let Some(wait) = entry.next_needs_the_store_in(clock) {
                    tx.wake_after(wait);
                }
            }
        }
        let demand = self.demand.get_mut();
        let the_preview_went = std::mem::take(&mut demand.built) && !demand.preview_asked;
        let demanded = std::mem::take(&mut demand.asked);
        if the_preview_went {
            self.drop_the_preview();
        }
        let preview = self.preview_job(clock, &job);
        let again = self.owed_unasked(clock);
        if demanded.is_empty() && again.is_empty() && preview.is_none() {
            return;
        }
        let mut asked: HashMap<ThumbKey, Option<f32>> = HashMap::new();
        let mut keys: Vec<ThumbKey> = Vec::new();
        let by_the_views = demanded.into_iter().map(|(k, px)| (k, Some(px)));
        let again = again.into_iter().map(|k| (k, None));
        for (key, px) in by_the_views
            .chain(again)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
        {
            let p = asked.entry(key.clone()).or_insert_with(|| {
                keys.push(key.clone());
                None
            });
            *p = match (*p, px) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
        }
        keys.reverse();
        let mut front: Vec<ThumbKey> = Vec::new();
        let mut new: Vec<(JobKey, Job<Loaded>)> = preview.into_iter().collect();
        for key in keys {
            let demanded_px = asked[&key];
            if demanded_px.is_some() {
                self.touch(&key);
            }
            if self.the_other_slot_loads(Slot::Grid, &key) {
                continue;
            }
            let Some(entry) = self.entries.get_mut().get_mut(&key) else {
                continue;
            };
            if let Some(px) = demanded_px {
                entry.wanted_px = Some(px);
            }
            let px = entry.wanted_px.unwrap_or(0.0);
            let b = match entry.next_load(clock) {
                NextLoad::Nothing => continue,
                NextLoad::AlreadyQueued => {
                    front.push(key);
                    continue;
                }
                NextLoad::Bucket(b) => b,
            };
            let wanted = ThumbSize::for_a_tile(px, entry.bucket());
            if let Some(j) = job(&key, ThumbSize::for_a_tile(px, b), wanted) {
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
            let on_screen = poison::lock(&self.on_screen);
            sort_by_key_of_the_job(q, |job| wait_of(job, &on_screen, &self.rows_in_view));
            let mut dropped = Vec::new();
            let is_a_load = |(k, _): &(JobKey, Job<Loaded>)| k.kind == JobKind::LoadsPixels;
            let loads = q.iter().filter(|job| is_a_load(job)).count();
            for _ in MAX_QUEUED_THUMB_LOADS..loads {
                let last_load = q.iter().rposition(is_a_load);
                dropped.extend(last_load.and_then(|at| q.remove(at)).map(|(k, _)| k));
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

    fn owed_unasked(&mut self, clock: f64) -> Vec<ThumbKey> {
        let entries = self.entries.get_mut();
        poison::lock(&self.on_screen)
            .keys()
            .filter(|k| entries.get(k).is_some_and(|e| e.owes_a_load_unasked(clock)))
            .cloned()
            .collect()
    }

    fn the_other_slot_loads(&mut self, slot: Slot, key: &ThumbKey) -> bool {
        match slot {
            Slot::Preview => self
                .entries
                .get_mut()
                .get(key)
                .is_some_and(|e| e.queued.is_some()),
            Slot::Grid => self
                .preview
                .get_mut()
                .as_ref()
                .is_some_and(|p| p.key == *key && p.entry.queued.is_some()),
        }
    }

    fn preview_job(
        &mut self,
        clock: f64,
        job: &impl Fn(&ThumbKey, ThumbSize, ThumbSize) -> Option<Job<Loaded>>,
    ) -> Option<(JobKey, Job<Loaded>)> {
        let key = self.preview.get_mut().as_ref()?.key.clone();
        if self.the_other_slot_loads(Slot::Preview, &key) {
            return None;
        }
        let p = self.preview.get_mut().as_mut()?;
        let e = &mut p.entry;
        let px = e.wanted_px?;
        let NextLoad::Bucket(b) = e.next_load(clock) else {
            return None;
        };
        let j = job(
            &p.key,
            ThumbSize::for_a_tile(px, b),
            ThumbSize::for_a_tile(px, e.bucket()),
        )?;
        e.queued = Some(JobKind::LoadsPixels);
        Some((
            JobKey::load(Slot::Preview, p.key.clone(), e.generation, b),
            j,
        ))
    }

    fn slot_of(&mut self, job: &JobKey) -> Option<Slot> {
        let current = |e: &Entry| e.generation == job.generation;
        let is_current = match job.slot {
            Slot::Preview => self
                .preview
                .get_mut()
                .as_ref()
                .is_some_and(|p| p.key == job.key && current(&p.entry)),
            Slot::Grid => self.entries.get_mut().get(&job.key).is_some_and(current),
        };
        is_current.then_some(job.slot)
    }

    fn entry_in(&mut self, slot: Slot, key: &ThumbKey) -> &mut Entry {
        match slot {
            Slot::Grid => self.entry(key),
            Slot::Preview => {
                &mut self
                    .preview
                    .get_mut()
                    .as_mut()
                    .expect("the job's slot is the preview")
                    .entry
            }
        }
    }

    pub(crate) fn land(&mut self, clock: f64, tx: &mut Tx) -> (bool, Vec<(ThumbKey, u32, u32)>) {
        let mut done: Vec<(JobKey, Result<Loaded, String>, bool)> = self
            .jobs
            .take_done()
            .into_iter()
            .map(|(k, r)| (k, r, false))
            .collect();
        done.extend(
            self.develops
                .take_done()
                .into_iter()
                .map(|(k, r)| (k, r, true)),
        );
        let any = !done.is_empty();
        let mut landed = Vec::new();
        for (job, r, developed) in done {
            let Some(slot) = self.slot_of(&job) else {
                continue;
            };
            if job.kind == JobKind::RewritesTheFile
                && self
                    .entries
                    .get_mut()
                    .get(&job.key)
                    .is_some_and(|e| e.kept_only_for_its_rewrite)
            {
                self.entries.get_mut().remove(&job.key);
                continue;
            }
            let entry = self.entry_in(slot, &job.key);
            if developed && matches!(r, Ok(Loaded::Interim(_)) | Err(_)) {
                entry.develop_failures += 1;
            }
            let key = job.key.clone();
            let (t, loaded) = match r {
                Ok(Loaded::Done(t)) => (t, job.bucket),
                Ok(Loaded::DoneAtBucket(t, bucket)) => (t, bucket),
                Ok(Loaded::Interim(t)) => (t, BELOW_EVERY_BUCKET),
                Ok(Loaded::Develop(shown, develop)) => {
                    let holds_more_than_a_stand_in = entry
                        .held
                        .is_some_and(|held| held.bucket > BELOW_EVERY_BUCKET);
                    let shown = shown.filter(|_| !holds_more_than_a_stand_in);
                    if let Some(t) = &shown {
                        self.set_pixels(slot, &key, t.clone(), BELOW_EVERY_BUCKET);
                    }
                    self.ask_for_its_develop(slot, job, shown, develop);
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
                self.set_pixels(slot, &key, t, loaded);
            } else {
                entry.loaded();
                self.show(slot, &key, t, loaded, &mut landed);
            }
        }
        self.evict();
        (any, landed)
    }

    fn show(
        &mut self,
        slot: Slot,
        key: &ThumbKey,
        t: Thumb,
        loaded: u32,
        landed: &mut Vec<(ThumbKey, u32, u32)>,
    ) {
        landed.push((key.clone(), t.width, t.height));
        self.set_pixels(slot, key, t, loaded);
    }

    fn set_pixels(&mut self, slot: Slot, key: &ThumbKey, t: Thumb, loaded: u32) {
        let bytes = t.rgba.len();
        let entry = self.entry_in(slot, key);
        if slot == Slot::Preview {
            entry.pixels.set(t.width, t.height, t.rgba);
            entry.held = Some(Held {
                bytes,
                bucket: loaded,
            });
            return;
        }
        entry.pixels.set(t.width, t.height, t.rgba);
        let before = entry.held.replace(Held {
            bytes,
            bucket: loaded,
        });
        let fresh = entry.last_used.is_none();
        self.bytes += bytes;
        if let Some(before) = before {
            self.bytes -= before.bytes;
        }
        if fresh {
            self.touch(key);
        }
    }

    pub(crate) fn queue_develops(&mut self, developer: Developer) {
        self.a_developer_may_come = !matches!(developer, Developer::NoneComing);
        let Developer::Ready(d) = developer else {
            return;
        };
        if !self.starts_work() {
            return;
        }
        let mut waiting = std::mem::take(&mut self.to_develop);
        {
            let on_screen = poison::lock(&self.on_screen);
            waiting.sort_by_key(|(job, ..)| wait_of(job, &on_screen, &self.rows_in_view));
        }
        for (job, shown, f) in waiting {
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
                    if !poison::lock(&on_screen).contains_key(&key) {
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
        self.order_the_queues_by_distance_from_the_view();
    }

    fn note_failure(&mut self, slot: Slot, key: &ThumbKey, e: &str, clock: f64, tx: &mut Tx) {
        let wanted = self.wants(slot, key);
        let entry = self.entry_in(slot, key);
        let tries = match entry.failed {
            None => 1,
            Some(Failed::WaitsForARetry { tries, .. }) => tries + 1,
            Some(Failed::GaveUp) => return,
        };
        if tries == 1 {
            eprintln!("prism: no thumbnail for {key} yet: {e}");
        }
        if tries > MAX_THUMB_RETRIES {
            eprintln!("prism: no thumbnail for {key} after {MAX_THUMB_RETRIES} retries: {e}");
            entry.gives_up();
            return;
        }
        let wait = THUMB_RETRY_FIRST_DELAY
            .saturating_mul(1 << (tries - 1))
            .min(THUMB_RETRY_MAX);
        entry.failed = Some(Failed::WaitsForARetry {
            tries,
            due: clock + wait.as_secs_f64(),
        });
        if wanted && let Some(wait) = entry.next_needs_the_store_in(clock) {
            tx.wake_after(wait);
        }
    }

    fn evict(&mut self) {
        let (cap, _) = crate::device_memory::thumb_budgets();
        self.evict_until(|t| t.bytes <= cap && t.recency.len() <= MAX_THUMB_KEYS_REMEMBERED);
    }

    fn evict_until(&mut self, within_budget: impl Fn(&Self) -> bool) {
        let on_screen = poison::lock(&self.on_screen).clone();
        let mut kept_on_screen = Vec::new();
        while !within_budget(self)
            && let Some((used, key)) = self.recency.pop_first()
        {
            if on_screen.contains_key(&key) {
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
            entry.pixels = Pixels::default();
            entry.kept_only_for_its_rewrite = true;
            return;
        }
        self.entries.get_mut().remove(key);
        self.drop_queued_jobs_of(key, Cancel::TheGridsLoads);
    }

    pub(crate) fn remove(&mut self, key: &ThumbKey) {
        if self
            .preview
            .get_mut()
            .as_ref()
            .is_some_and(|p| p.key == *key)
        {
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
        if entry.queued.is_some() || self.to_develop.iter().any(|(k, ..)| k.key == *key) {
            self.drop_queued_jobs_of(key, Cancel::Everything);
        }
    }

    pub(crate) fn load_again_once_wanted(&mut self, key: &ThumbKey) {
        let in_the_grid = self.entries.get_mut().get_mut(key);
        let in_the_preview = self
            .preview
            .get_mut()
            .as_mut()
            .filter(|p| p.key == *key)
            .map(|p| &mut p.entry);
        for entry in in_the_grid.into_iter().chain(in_the_preview) {
            if let Some(held) = entry.held.as_mut() {
                held.bucket = AN_OLDER_EDIT_BELOW_EVERY_BUCKET;
            }
        }
    }

    pub(crate) fn blank(&mut self, key: &ThumbKey) {
        let entry = self.entry(key);
        let held = entry.held.take();
        entry.forget_its_failures();
        entry.pixels = Pixels::default();
        if let Some(held) = held {
            self.bytes -= held.bytes;
        }
    }

    pub(crate) fn loading(&self) -> bool {
        self.jobs.busy()
    }

    pub(crate) fn in_flight(&self) -> bool {
        let owes_a_develop =
            self.starts_work() && self.a_developer_may_come && !self.to_develop.is_empty();
        self.jobs.busy() || self.develops.busy() || owes_a_develop
    }

    #[cfg(test)]
    pub(crate) fn loaded_bucket(&self, key: &ThumbKey) -> Option<u32> {
        self.entries.borrow().get(key)?.held.map(|h| h.bucket)
    }

    #[cfg(test)]
    pub(crate) fn waits_for_its_retry(&self, key: &ThumbKey) -> bool {
        self.entries
            .borrow()
            .get(key)
            .is_some_and(|e| matches!(e.failed, Some(Failed::WaitsForARetry { .. })))
    }

    #[cfg(test)]
    pub(crate) fn pixels_of(&self, key: &ThumbKey) -> Option<Pixels> {
        self.entries.borrow().get(key).map(|e| e.pixels.clone())
    }

    fn pause(&mut self) {
        self.jobs
            .with_queue(|q| q.retain(|(k, _)| !Cancel::Loads.cancels(k)));
        self.develops.clear();
        self.to_develop.clear();
        poison::lock(&self.on_screen).clear();
        *self.demand.get_mut() = Demand::default();
        *self.preview.get_mut() = None;
        for e in self.entries.get_mut().values_mut() {
            e.queued = e.queued.filter(|&kind| kind == JobKind::RewritesTheFile);
        }
        self.keep_within_the_open_photo_budget();
    }

    pub(crate) fn keep_within_the_open_photo_budget(&mut self) {
        let (_, open_photo) = crate::device_memory::thumb_budgets();
        self.evict_until(|t| t.bytes <= open_photo);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: ThumbKey = ThumbKey::Library(PhotoId::for_test(1));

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

    fn land_until(t: &mut Thumbs, clock: f64, what: &str, done: impl Fn(&Thumbs, bool) -> bool) {
        for _ in 0..2000 {
            let (any, _) = t.land(clock, &mut Tx::default());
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
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            let wait = wait.lock().unwrap().take()?;
            Some(Box::new(move || {
                let _ = wait.recv();
                Ok(Loaded::Done(thumb(10)))
            }))
        });
        land_until(&mut t, 0.0, "the old job to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(200))));
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the new thumbnail", |t, _| {
            assert_ne!(shown(t, &PHOTO), Some(10), "the stale one is never shown");
            shown(t, &PHOTO) == Some(200)
        });
        assert!(t.entries.borrow().values().all(|e| e.queued.is_none()));
    }

    fn occupy_every_loader(t: &mut Thumbs) -> std::sync::mpsc::Sender<()> {
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Arc::new(Mutex::new(wait));
        for id in 100..100 + THUMB_LOADER_THREADS as u64 {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(id)),
                0.0,
                TileSpot::AlwaysOnScreen,
            );
        }
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            let wait = wait.clone();
            Some(Box::new(move || {
                let _ = poison::lock(&wait).recv();
                Ok(Loaded::Skipped)
            }))
        });
        land_until(t, 0.0, "every loader to be busy", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        go
    }

    fn queued_library_rows(t: &Thumbs) -> Vec<u64> {
        t.jobs.with_queue(|q| {
            q.iter()
                .map(|(job, _)| match &job.key {
                    ThumbKey::Library(id) => (0..20)
                        .find(|&row| PhotoId::for_test(row) == *id)
                        .expect("a tile of one of the rows"),
                    ThumbKey::Media(uri) => panic!("{uri} is not a tile of the rows"),
                })
                .collect()
        })
    }

    #[test]
    fn queued_thumbnails_load_in_the_order_of_their_distance_from_the_rows_in_view() {
        let mut t = Thumbs::new(&AppWake::default());
        let go = occupy_every_loader(&mut t);
        t.a_view_build_begins();
        for row in 0..20 {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(row)),
                0.0,
                TileSpot::ListRow(row as usize),
            );
        }
        t.show_rows(8..10);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            Some(Box::new(|| Ok(Loaded::Skipped)))
        });
        assert_eq!(queued_library_rows(&t)[..6], [8, 9, 7, 10, 6, 11]);
        t.show_rows(0..2);
        let mut first = queued_library_rows(&t)[..4].to_vec();
        first[..2].sort_unstable();
        assert_eq!(first, [0, 1, 2, 3]);
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
    }

    #[test]
    fn a_rewrite_whose_entry_is_evicted_before_it_runs_still_rewrites_the_file() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        let go = occupy_every_loader(&mut t);
        let rewritten = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let wrote = rewritten.clone();
        t.push_front(
            PHOTO,
            512,
            Box::new(move || {
                wrote.store(true, std::sync::atomic::Ordering::SeqCst);
                Ok(thumb(7))
            }),
        );
        t.a_view_build_begins();
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.evict_until(|t| t.recency.is_empty());
        assert!(t.recency.is_empty(), "the entry was evicted");
        assert!(
            t.jobs.with_queue(|q| q.iter().any(|(k, _)| k.key == PHOTO)),
            "eviction keeps the rewrite queued"
        );
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
        land_until(&mut t, 0.0, "the rewrite", |t, _| !t.jobs.busy());
        assert!(rewritten.load(std::sync::atomic::Ordering::SeqCst));
        assert!(
            t.entries.borrow().is_empty(),
            "the slot kept only for its rewrite goes once it lands"
        );
        assert_eq!(t.bytes, 0);
    }

    #[test]
    fn a_clone_of_the_pixels_taken_before_an_eviction_still_holds_the_image() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.show_now(&PHOTO, thumb(6));
        let go = occupy_every_loader(&mut t);
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(7))));
        let flight = t.shown(&PHOTO).expect("the tile shows its image");
        t.a_view_build_begins();
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.evict_until(|t| t.recency.is_empty());
        assert_eq!(
            flight.with_rgba(|_, _, rgba| rgba[0]),
            Some(6),
            "the clone still holds the image"
        );
        assert_eq!(
            t.pixels_of(&PHOTO).map(|p| p.size()),
            Some((0, 0)),
            "the evicted slot holds no pixels"
        );
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
        land_until(&mut t, 0.0, "the rewrite", |t, _| !t.jobs.busy());
        assert!(t.entries.borrow().is_empty());
    }

    #[test]
    fn a_clone_of_the_pixels_taken_before_a_blank_still_holds_the_image() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.show_now(&PHOTO, thumb(6));
        let flight = t.shown(&PHOTO).expect("the tile shows its image");
        t.blank(&PHOTO);
        assert_eq!(
            flight.with_rgba(|_, _, rgba| rgba[0]),
            Some(6),
            "the clone still holds the image"
        );
        assert_eq!(
            t.pixels_of(&PHOTO).map(|p| p.size()),
            Some((0, 0)),
            "the blanked slot holds no pixels"
        );
    }

    #[test]
    fn a_slot_kept_for_its_rewrite_that_is_asked_for_again_shows_the_rewrite() {
        let mut t = Thumbs::new(&AppWake::default());
        let go = occupy_every_loader(&mut t);
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(7))));
        t.a_view_build_begins();
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.forget_the_pixels_of(&PHOTO);
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
        land_until(&mut t, 0.0, "the rewrite", |t, _| {
            shown(t, &PHOTO) == Some(7)
        });
    }

    #[test]
    fn a_large_thumbnail_loads_small_first_then_sharp() {
        let mut t = Thumbs::new(&AppWake::default());
        let px = t
            .record_demand(&PHOTO, 1500.0, TileSpot::AlwaysOnScreen)
            .pixels;
        let asked = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let job = |asked: &std::sync::Arc<std::sync::Mutex<Vec<u32>>>| {
            let asked = asked.clone();
            move |_: &ThumbKey, now: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
                let b = now.bucket;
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
        t.queue_wanted(0.0, &mut Tx::default(), job(&asked));
        land_until(&mut t, 0.0, "the small one", |t, _| {
            t.loaded_bucket(&PHOTO).is_some()
        });
        assert_eq!(px.with_rgba(|w, _, _| w), Some(512));
        t.queue_wanted(0.0, &mut Tx::default(), job(&asked));
        land_until(&mut t, 0.0, "the sharp one", |t, _| {
            t.loaded_bucket(&PHOTO) == Some(2048)
        });
        assert_eq!(
            px.with_rgba(|w, _, _| w),
            Some(2048),
            "the same image, sharper"
        );
        let _ = t.record_demand(&PHOTO, 1500.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), job(&asked));
        assert_eq!(*asked.lock().unwrap(), [512, 2048]);
    }

    #[test]
    fn a_thumbnail_that_failed_is_asked_for_again_once_its_retry_is_due_without_the_view_asking() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let failing = |asked: &std::sync::Arc<std::sync::atomic::AtomicU32>| {
            let asked = asked.clone();
            move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(|| Err("not yet".into())))
            }
        };
        t.queue_wanted(0.0, &mut Tx::default(), failing(&asked));
        land_until(&mut t, 0.0, "the failure", |t, _| {
            t.entries.borrow()[&PHOTO].failed.is_some()
        });
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        let touched = crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched);
        assert!(!t.a_retry_is_due(0.0), "it waits out its retry");
        t.queue_wanted(0.0, &mut Tx::default(), failing(&asked));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched),
            touched,
            "a waiting retry is not demand"
        );
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), failing(&asked));
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the views asking does not cut its wait short"
        );
        assert!(t.a_retry_is_due(due));
        t.queue_wanted(due, &mut Tx::default(), failing(&asked));
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "the retry runs when it is due"
        );
    }

    fn fails_once_let_go(
        wait: std::sync::mpsc::Receiver<()>,
    ) -> impl Fn(&ThumbKey, ThumbSize, ThumbSize) -> Option<Job<Loaded>> {
        let wait = Mutex::new(Some(wait));
        move |_, _, _| {
            let wait = poison::lock(&wait).take();
            Some(Box::new(move || match wait {
                Some(wait) => {
                    let _ = wait.recv();
                    Err("not yet".into())
                }
                None => Ok(Loaded::Done(thumb(4))),
            }))
        }
    }

    #[test]
    fn a_load_that_fails_while_a_photo_is_open_is_asked_for_again_on_return_once_its_retry_is_due()
    {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let job = fails_once_let_go(wait);
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the load to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.follow(Showing::APhoto);
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the failure", |t, _| !t.jobs.busy());
        assert!(
            t.waits_for_its_retry(&PHOTO),
            "the failure is recorded while a photo is open"
        );
        t.follow(Showing::TheLibrary);
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        assert!(
            t.jobs.with_queue(|q| q.is_empty()) && !t.jobs.busy(),
            "not before its retry is due"
        );
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        t.queue_wanted(due, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the load asked for again", |t, _| {
            shown(t, &PHOTO) == Some(4)
        });
    }

    #[test]
    fn a_failure_landing_for_a_key_off_screen_is_recorded() {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), fails_once_let_go(wait));
        land_until(&mut t, 0.0, "the load to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.a_view_build_begins();
        let _ = t.record_demand(
            &ThumbKey::Library(PhotoId::for_test(2)),
            0.0,
            TileSpot::AlwaysOnScreen,
        );
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the failure", |t, _| !t.jobs.busy());
        assert!(
            t.waits_for_its_retry(&PHOTO),
            "the failure is recorded off screen"
        );
        assert!(
            !t.a_retry_is_due(THUMB_RETRY_MAX.as_secs_f64()),
            "and owes no retry while off screen"
        );
    }

    #[test]
    fn a_tile_whose_load_failed_off_screen_coming_back_before_its_retry_wakes_the_app_when_it_is_due()
     {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let job = fails_once_let_go(wait);
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the load to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.a_view_build_begins();
        let _ = t.record_demand(
            &ThumbKey::Library(PhotoId::for_test(2)),
            0.0,
            TileSpot::AlwaysOnScreen,
        );
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the failure off screen", |t, _| !t.jobs.busy());
        let back = THUMB_RETRY_FIRST_DELAY.as_secs_f64() * 0.25;
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        let mut tx = Tx::default();
        t.queue_wanted(back, &mut tx, &job);
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        let woken_in = tx
            .requested()
            .next_wake()
            .expect("coming back asks for a wake")
            .as_secs_f64();
        assert!(
            (woken_in - (due - back)).abs() < 1e-6,
            "the wake is at the due time, {woken_in}s away"
        );
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(due, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the retry loads it", |t, _| {
            shown(t, &PHOTO) == Some(4)
        });
    }

    #[test]
    fn a_preview_retry_that_comes_due_while_its_tile_is_queued_runs_once_the_tile_is_done() {
        let mut t = Thumbs::new(&AppWake::default());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(Some(wait));
        let counted = asked.clone();
        let job = move |_: &ThumbKey, now: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            let b = now.bucket;
            Some(
                match counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => Box::new(|| Err("not yet".into())),
                    1 => {
                        let wait = poison::lock(&wait).take();
                        Box::new(move || {
                            let _ = wait.map(|w| w.recv());
                            Ok(Loaded::Done(thumb(5)))
                        })
                    }
                    _ => Box::new(move || {
                        Ok(Loaded::Done(Thumb {
                            width: b,
                            height: 1,
                            rgba: vec![0; b as usize * 4],
                        }))
                    }),
                },
            )
        };
        let look = |t: &mut Thumbs| {
            t.a_view_build_begins();
            let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
            let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
            preview
        };
        t.a_view_build_begins();
        let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the preview's failure", |t, _| {
            t.preview.borrow().as_ref().unwrap().entry.failed.is_some()
        });
        let _ = look(&mut t);
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        assert!(
            t.entries.borrow()[&PHOTO].queued.is_some(),
            "the tile's load is queued"
        );
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        let _ = look(&mut t);
        t.queue_wanted(due, &mut Tx::default(), &job);
        assert!(
            t.a_retry_is_due(due),
            "the retry stays due while it cannot be queued"
        );
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the tile", |t, _| {
            t.loaded_bucket(&PHOTO).is_some()
        });
        let _ = look(&mut t);
        t.queue_wanted(due, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the preview's retry", |_, _| {
            preview.with_rgba(|w, _, _| w) == Some(512)
        });
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 3);
    }

    #[test]
    fn a_key_the_preview_and_the_grid_both_want_is_loaded_once_at_a_time() {
        let mut t = Thumbs::new(&AppWake::default());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let job = move |_: &ThumbKey, now: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            let b = now.bucket;
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(move || {
                Ok(Loaded::Done(Thumb {
                    width: b,
                    height: 1,
                    rgba: vec![0; b as usize * 4],
                }))
            }))
        };
        let _go = occupy_every_loader(&mut t);
        t.a_view_build_begins();
        let _ = t.record_preview_demand(&PHOTO, 2048.0);
        let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), &job);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "the grid does not load what the preview is loading"
        );
        assert!(t.entries.borrow()[&PHOTO].queued.is_none());
    }

    #[test]
    fn a_thumbnail_that_keeps_failing_is_retried_a_bounded_number_of_times() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let failing = move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Err("never".into())))
        };
        let mut clock = 0.0;
        t.queue_wanted(0.0, &mut Tx::default(), &failing);
        for tried in 1..=MAX_THUMB_RETRIES + 1 {
            let gave_up = tried > MAX_THUMB_RETRIES;
            land_until(&mut t, 0.0, "the failure", |t, _| {
                match t.entries.borrow()[&PHOTO].failed {
                    Some(Failed::WaitsForARetry { tries, .. }) => !gave_up && tries == tried,
                    Some(Failed::GaveUp) => gave_up,
                    None => false,
                }
            });
            clock += THUMB_RETRY_MAX.as_secs_f64();
            t.queue_wanted(clock, &mut Tx::default(), &failing);
        }
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            MAX_THUMB_RETRIES + 1,
            "the first try and its retries"
        );
        assert!(
            !t.a_retry_is_due(clock + THUMB_RETRY_MAX.as_secs_f64()),
            "no retry is left once they are spent"
        );
    }

    #[test]
    fn a_thumbnail_that_gave_up_says_so_and_is_asked_for_again_once_scrolled_back() {
        let mut t = Thumbs::new(&AppWake::default());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let failing = move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Err("never".into())))
        };
        let look = |t: &mut Thumbs| {
            t.a_view_build_begins();
            t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen)
                .could_not_load
        };
        let mut clock = 0.0;
        while !look(&mut t) {
            t.queue_wanted(clock, &mut Tx::default(), &failing);
            land_until(&mut t, 0.0, "the failure", |t, _| {
                t.entries.borrow()[&PHOTO].queued.is_none()
            });
            clock += THUMB_RETRY_MAX.as_secs_f64();
        }
        let tries = asked.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(tries, MAX_THUMB_RETRIES + 1, "it gave up after its retries");
        t.queue_wanted(clock, &mut Tx::default(), &failing);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            tries,
            "looking at a tile that gave up does not ask again"
        );
        t.a_view_build_begins();
        t.queue_wanted(clock, &mut Tx::default(), &failing);
        assert!(
            look(&mut t),
            "scrolled back, it is loading again and still says it could not load"
        );
        t.queue_wanted(clock, &mut Tx::default(), &failing);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            tries,
            "not at once"
        );
        assert!(
            t.a_retry_is_due(clock + THUMB_RETRY_FIRST_DELAY.as_secs_f64()),
            "but after the first retry delay"
        );
        let _ = look(&mut t);
        t.queue_wanted(
            clock + THUMB_RETRY_FIRST_DELAY.as_secs_f64(),
            &mut Tx::default(),
            &failing,
        );
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            tries + 1,
            "scrolled away and back it is asked for again"
        );
    }

    #[test]
    fn a_tile_that_gave_up_does_not_say_it_could_not_load_over_a_stand_in_image() {
        let mut t = Thumbs::new(&AppWake::default());
        let stands_in = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job = {
            let stands_in = stands_in.clone();
            move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
                let stands_in = stands_in.load(std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(move || {
                    let develop: DevelopFn = Box::new(|_, _| Err("no engine".into()));
                    if stands_in {
                        Ok(Loaded::Develop(Some(thumb(3)), develop))
                    } else {
                        Err("never".into())
                    }
                }))
            }
        };
        let look = |t: &mut Thumbs| {
            t.a_view_build_begins();
            t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen)
                .could_not_load
        };
        const TRIES: usize = 20;
        let mut clock = 0.0;
        for _ in 0..TRIES {
            if look(&mut t) {
                break;
            }
            t.queue_wanted(clock, &mut Tx::default(), &job);
            land_until(&mut t, 0.0, "the failure", |t, _| {
                t.entries.borrow()[&PHOTO].queued.is_none()
            });
            clock += THUMB_RETRY_MAX.as_secs_f64();
        }
        assert!(
            look(&mut t),
            "blank, the tile that gave up says it could not load"
        );
        stands_in.store(true, std::sync::atomic::Ordering::SeqCst);
        t.a_view_build_begins();
        t.queue_wanted(clock, &mut Tx::default(), &job);
        assert!(look(&mut t), "scrolled back, it starts a new series");
        t.queue_wanted(clock, &mut Tx::default(), &job);
        clock += THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        t.queue_wanted(clock, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the stand-in", |t, _| {
            shown(t, &PHOTO) == Some(3)
        });
        assert!(
            !look(&mut t),
            "the stand-in is shown without the could-not-load alert"
        );
    }

    #[test]
    fn a_tile_that_gave_up_says_it_could_not_load_through_its_next_series_until_a_load_succeeds() {
        let mut t = Thumbs::new(&AppWake::default());
        let loads = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let job = {
            let loads = loads.clone();
            move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
                let loads = loads.load(std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(move || {
                    if loads {
                        Ok(Loaded::Done(thumb(7)))
                    } else {
                        Err("never".into())
                    }
                }))
            }
        };
        let look = |t: &mut Thumbs| {
            t.a_view_build_begins();
            t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen)
                .could_not_load
        };
        let mut clock = 0.0;
        while !look(&mut t) {
            t.queue_wanted(clock, &mut Tx::default(), &job);
            land_until(&mut t, 0.0, "the failure", |t, _| {
                t.entries.borrow()[&PHOTO].queued.is_none()
            });
            clock += THUMB_RETRY_MAX.as_secs_f64();
        }
        t.a_view_build_begins();
        t.queue_wanted(clock, &mut Tx::default(), &job);
        assert!(
            look(&mut t),
            "back on screen it still says it could not load"
        );
        t.queue_wanted(clock, &mut Tx::default(), &job);
        assert!(t.waits_for_its_retry(&PHOTO), "a new series has begun");
        clock += THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        t.queue_wanted(clock, &mut Tx::default(), &job);
        land_until(
            &mut t,
            0.0,
            "the first retry of the new series fails",
            |t, _| t.entries.borrow()[&PHOTO].queued.is_none(),
        );
        assert!(
            look(&mut t),
            "a failed retry of the new series still says so"
        );
        loads.store(true, std::sync::atomic::Ordering::SeqCst);
        clock += THUMB_RETRY_MAX.as_secs_f64();
        t.queue_wanted(clock, &mut Tx::default(), &job);
        land_until(&mut t, 0.0, "the load", |t, _| shown(t, &PHOTO) == Some(7));
        assert!(
            !look(&mut t),
            "once it loads it no longer says it could not load"
        );
    }

    #[test]
    fn a_failing_tile_moving_in_and_out_of_view_is_loaded_at_most_once_per_retry_delay_and_gives_up()
     {
        let mut t = Thumbs::new(&AppWake::default());
        let asked = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let counted = asked.clone();
        let failing = move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            counted.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Err("never".into())))
        };
        let frame = 1.0 / 60.0;
        let (mut clock, mut last_asked_at, mut asked_before) = (0.0, f64::NEG_INFINITY, 0);
        let mut gave_up = false;
        for build in 0..20_000 {
            t.a_view_build_begins();
            if build % 2 == 0 {
                let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
            }
            t.queue_wanted(clock, &mut Tx::default(), &failing);
            let _ = t.land(clock, &mut Tx::default());
            gave_up |= t
                .entries
                .borrow()
                .get(&PHOTO)
                .is_some_and(|e| e.failed == Some(Failed::GaveUp));
            let now_asked = asked.load(std::sync::atomic::Ordering::SeqCst);
            if now_asked > asked_before {
                assert!(
                    clock - last_asked_at >= THUMB_RETRY_FIRST_DELAY.as_secs_f64() - 1e-9,
                    "asked again {}s after the last",
                    clock - last_asked_at
                );
                (last_asked_at, asked_before) = (clock, now_asked);
                land_until(&mut t, clock, "the failure", |t, _| {
                    t.entries.borrow()[&PHOTO].queued.is_none()
                });
            }
            if gave_up {
                break;
            }
            clock += frame;
        }
        assert!(
            gave_up,
            "it gave up after {} loads",
            asked.load(std::sync::atomic::Ordering::SeqCst)
        );
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            MAX_THUMB_RETRIES + 1
        );
    }

    #[test]
    fn demanding_the_visible_keys_touches_only_their_entries_however_many_are_remembered() {
        let mut t = Thumbs::new(&AppWake::default());
        let remembered = 1000;
        for id in 0..remembered {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(id)),
                0.0,
                TileSpot::AlwaysOnScreen,
            );
        }
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        let before = crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched);
        let visible = 6;
        for id in 0..visible {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(id)),
                0.0,
                TileSpot::AlwaysOnScreen,
            );
        }
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        let touched =
            crate::test_seam::count(crate::test_seam::Seen::ThumbnailEntryTouched) - before;
        assert_eq!(touched, visible as usize);
        assert_eq!(
            t.recency.len(),
            remembered as usize,
            "every key is still remembered"
        );
        assert_eq!(
            t.recency.values().next_back(),
            Some(&ThumbKey::Library(PhotoId::for_test(visible - 1))),
            "the latest demanded is the most recent"
        );
    }

    #[test]
    fn on_screen_is_every_key_the_views_asked_for_since_the_latest_build() {
        let mut t = Thumbs::new(&AppWake::default());
        t.a_view_build_begins();
        let many = 100;
        for id in 0..many {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(id)),
                0.0,
                TileSpot::AlwaysOnScreen,
            );
        }
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        assert_eq!(
            poison::lock(&t.on_screen).len(),
            many as usize,
            "more than a fixed count are on screen"
        );
        t.a_view_build_begins();
        let _ = t.record_demand(
            &ThumbKey::Library(PhotoId::for_test(many)),
            0.0,
            TileSpot::AlwaysOnScreen,
        );
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        assert_eq!(
            *poison::lock(&t.on_screen),
            HashMap::from([(
                ThumbKey::Library(PhotoId::for_test(many)),
                TileSpot::AlwaysOnScreen
            )])
        );
        t.a_view_build_begins();
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        assert!(
            poison::lock(&t.on_screen).is_empty(),
            "a build that shows no thumbnail leaves none on screen"
        );
    }

    #[test]
    fn the_desk_preview_holds_its_image_outside_the_grids_budget_and_recency() {
        let mut t = Thumbs::new(&AppWake::default());
        t.a_view_build_begins();
        let tile = t
            .record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen)
            .pixels;
        let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
        let sized = |_: &ThumbKey, now: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            let b = now.bucket;
            Some(Box::new(move || {
                Ok(Loaded::Done(Thumb {
                    width: b,
                    height: 1,
                    rgba: vec![0; b as usize * 4],
                }))
            }))
        };
        t.queue_wanted(0.0, &mut Tx::default(), sized);
        for _ in 0..2000 {
            t.land(0.0, &mut Tx::default());
            t.a_view_build_begins();
            let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
            let _ = t.record_preview_demand(&PHOTO, 2048.0);
            t.queue_wanted(0.0, &mut Tx::default(), sized);
            if preview.with_rgba(|w, _, _| w) == Some(2048) && t.loaded_bucket(&PHOTO).is_some() {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(
            preview.with_rgba(|w, _, _| w),
            Some(2048),
            "the preview is sharp"
        );
        assert_eq!(
            tile.with_rgba(|w, _, _| w),
            Some(512),
            "the tile keeps its own size"
        );
        assert_eq!(
            t.bytes,
            512 * 4,
            "only the tile counts against the grid's budget"
        );
        assert_eq!(t.recency.len(), 1);
        t.a_view_build_begins();
        t.queue_wanted(0.0, &mut Tx::default(), sized);
        assert!(
            t.preview.borrow().is_none(),
            "a build without the preview lets its image go"
        );
    }

    #[test]
    fn a_preview_whose_first_develop_finds_the_engine_busy_sharpens_once_the_engine_is_free() {
        let mut t = Thumbs::new(&AppWake::default());
        let stand_in = |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            Some(Box::new(|| {
                let develop: DevelopFn = Box::new(|_, b| {
                    Ok(Some(Thumb {
                        width: b,
                        height: 1,
                        rgba: vec![0; b as usize * 4],
                    }))
                });
                Ok(Loaded::Develop(Some(thumb(3)), develop))
            }))
        };
        let width = |px: &Pixels| px.with_rgba(|w, _, _| w);
        t.a_view_build_begins();
        let preview = t.record_preview_demand(&PHOTO, 2048.0).pixels;
        t.queue_wanted(0.0, &mut Tx::default(), stand_in);
        land_until(&mut t, 0.0, "the stand-in", |t, _| !t.to_develop.is_empty());
        assert_eq!(
            width(&preview),
            Some(1),
            "the stand-in shows while it waits"
        );
        let mut tx = Tx::default();
        t.queue_develops(Developer::NotYet);
        let free = Develop::for_a_test();
        let mut clock = 0.0;
        for _ in 0..2000 {
            clock += THUMB_RETRY_FIRST_DELAY.as_secs_f64();
            t.a_view_build_begins();
            let _ = t.record_preview_demand(&PHOTO, 2048.0);
            t.queue_wanted(clock, &mut Tx::default(), stand_in);
            t.land(clock, &mut tx);
            t.queue_develops(Developer::Ready(free.clone()));
            if width(&preview) == Some(2048) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("the preview never sharpened");
    }

    #[test]
    fn no_developer_comes_from_an_engine_that_cannot_start_or_a_gpu_lost_and_not_back() {
        use crate::state::EngineIs;
        let coming = |engine| !matches!(Developer::of(None, engine), Developer::NoneComing);
        assert!(coming(EngineIs::Starting));
        assert!(
            coming(EngineIs::Running),
            "a running engine busy with something else"
        );
        assert!(!coming(EngineIs::LostAndNotBack));
        assert!(!coming(EngineIs::CannotStart));
    }

    #[test]
    fn develops_waiting_for_an_engine_that_cannot_start_are_not_owed_work() {
        let mut t = Thumbs::new(&AppWake::default());
        let stand_in = |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            Some(Box::new(|| {
                let develop: DevelopFn = Box::new(|_, _| Ok(None));
                Ok(Loaded::Develop(Some(thumb(3)), develop))
            }))
        };
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), stand_in);
        land_until(&mut t, 0.0, "the stand-in", |t, _| !t.to_develop.is_empty());
        t.queue_develops(Developer::NotYet);
        assert!(t.in_flight(), "an engine that may still come is waited for");
        t.queue_develops(Developer::NoneComing);
        assert!(!t.in_flight(), "an engine that cannot start is not");
        assert!(
            !t.to_develop.is_empty(),
            "the develop is kept in case a GPU arrives"
        );
    }

    #[test]
    fn a_decoded_raw_waits_for_a_busy_engine_without_being_decoded_again() {
        let mut t = Thumbs::new(&AppWake::default());
        let decoded = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let decode = |decoded: &Arc<std::sync::atomic::AtomicU32>| {
            let decoded = decoded.clone();
            move |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
                decoded.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(|| {
                    let develop: DevelopFn = Box::new(|_, b| {
                        Ok(Some(Thumb {
                            width: b,
                            height: 1,
                            rgba: vec![0; b as usize * 4],
                        }))
                    });
                    Ok(Loaded::Develop(Some(thumb(3)), develop))
                }))
            }
        };
        let busy_for_seconds = 10;
        for second in 0..busy_for_seconds {
            let clock = f64::from(second);
            t.a_view_build_begins();
            let _ = t.record_demand(&PHOTO, 600.0, TileSpot::AlwaysOnScreen);
            t.queue_wanted(clock, &mut Tx::default(), decode(&decoded));
            land_until(&mut t, 0.0, "the decode", |t, _| !t.to_develop.is_empty());
            t.queue_develops(Developer::NotYet);
        }
        assert_eq!(
            decoded.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "decoded once while the engine is busy"
        );
        t.queue_develops(Developer::Ready(Develop::for_a_test()));
        land_until(&mut t, 0.0, "the develop", |t, _| {
            t.loaded_bucket(&PHOTO)
                .is_some_and(|b| b > BELOW_EVERY_BUCKET)
        });
        assert_eq!(decoded.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_preview_job_dropped_from_a_full_queue_is_asked_for_again_and_its_tile_waits_for_it() {
        let mut t = Thumbs::new(&AppWake::default());
        let go = occupy_every_loader(&mut t);
        let never = |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            Some(Box::new(|| Ok(Loaded::Skipped)))
        };
        t.a_view_build_begins();
        let _ = t.record_preview_demand(&PHOTO, 2048.0);
        t.queue_wanted(0.0, &mut Tx::default(), never);
        t.a_view_build_begins();
        let _ = t.record_preview_demand(&PHOTO, 2048.0);
        let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
        for id in 1000..1000 + MAX_QUEUED_THUMB_LOADS as u64 {
            let _ = t.record_demand(
                &ThumbKey::Library(PhotoId::for_test(id)),
                300.0,
                TileSpot::AlwaysOnScreen,
            );
        }
        t.queue_wanted(0.0, &mut Tx::default(), never);
        let queued = |t: &Thumbs, slot: Slot| {
            t.jobs
                .with_queue(|q| q.iter().any(|(k, _)| k.key == PHOTO && k.slot == slot))
        };
        assert!(!queued(&t, Slot::Preview), "the preview's job was dropped");
        assert!(
            t.preview.borrow().as_ref().unwrap().entry.queued.is_none(),
            "the preview will be asked for again"
        );
        assert!(
            !queued(&t, Slot::Grid),
            "the tile waited for the preview's load"
        );
        assert!(
            t.entries.borrow()[&PHOTO].queued.is_none(),
            "so it is not left marked queued"
        );
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
    }

    #[test]
    fn a_tile_in_view_is_loaded_however_many_rewrites_are_queued() {
        let mut t = Thumbs::new(&AppWake::default());
        let go = occupy_every_loader(&mut t);
        let first = 1000;
        let rewrites = (first..=first + MAX_QUEUED_THUMB_LOADS as u64)
            .map(|id| Rewrite {
                key: ThumbKey::Library(PhotoId::for_test(id)),
                bucket: 256,
                job: Box::new(|| Ok(Loaded::Skipped)),
            })
            .collect();
        t.rewrite(rewrites);
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            Some(Box::new(|| Ok(Loaded::Skipped)))
        });
        assert!(t.jobs.with_queue(|q| q.iter().any(|(k, _)| k.key == PHOTO)));
        for _ in 0..THUMB_LOADER_THREADS {
            go.send(()).unwrap();
        }
    }

    #[test]
    fn a_rewritten_raw_whose_develop_a_photo_opening_dropped_is_loaded_again() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
        t.rewrite(vec![Rewrite {
            key: PHOTO,
            bucket: 256,
            job: Box::new(|| {
                let develop: DevelopFn = Box::new(|_, _| Ok(None));
                Ok(Loaded::Develop(Some(thumb(3)), develop))
            }),
        }]);
        land_until(&mut t, 0.0, "the stand-in", |t, _| !t.to_develop.is_empty());
        t.follow(Showing::APhoto);
        t.follow(Showing::TheLibrary);
        let asked = std::sync::atomic::AtomicU32::new(0);
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 300.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Some(Box::new(|| Ok(Loaded::Skipped)))
        });
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn a_first_pass_landing_while_a_photo_is_open_queues_nothing() {
        let mut t = Thumbs::new(&AppWake::default());
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let wait = Mutex::new(Some(wait));
        let asked = std::sync::atomic::AtomicU32::new(0);
        let job = |_: &ThumbKey, now: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            let b = now.bucket;
            asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let wait = poison::lock(&wait).take();
            Some(Box::new(move || {
                if let Some(wait) = wait {
                    let _ = wait.recv();
                }
                Ok(Loaded::Done(Thumb {
                    width: b,
                    height: 1,
                    rgba: vec![0; b as usize * 4],
                }))
            }))
        };
        let _ = t.record_demand(&PHOTO, 1500.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), job);
        land_until(&mut t, 0.0, "the first pass to start", |t, _| {
            t.jobs.with_queue(|q| q.is_empty())
        });
        t.follow(Showing::APhoto);
        go.send(()).unwrap();
        land_until(&mut t, 0.0, "the first pass", |t, _| {
            t.loaded_bucket(&PHOTO).is_some()
        });
        t.queue_wanted(0.0, &mut Tx::default(), job);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "no sharper copy is asked for while the photo is open"
        );
        assert!(!t.jobs.busy());
        t.follow(Showing::TheLibrary);
        let _ = t.record_demand(&PHOTO, 1500.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), job);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "back in the library the tile asks for its sharper copy"
        );
    }

    #[test]
    fn pixels_shown_at_once_are_counted_and_take_a_recency_slot() {
        let mut t = Thumbs::new(&AppWake::default());
        t.show_now(&PHOTO, thumb(5));
        assert_eq!((t.bytes, t.recency.len()), (4, 1));
        t.show_now(
            &PHOTO,
            Thumb {
                width: 2,
                height: 1,
                rgba: vec![0; 8],
            },
        );
        assert_eq!(
            (t.bytes, t.recency.len()),
            (8, 1),
            "showing again replaces what it counted"
        );
        t.remove(&PHOTO);
        assert_eq!((t.bytes, t.recency.len()), (0, 0));
    }

    #[test]
    fn what_is_on_screen_is_not_evicted_even_over_the_budget() {
        let mut t = Thumbs::new(&AppWake::default());
        let off = ThumbKey::Library(PhotoId::for_test(2));
        t.a_view_build_begins();
        for key in [&off, &PHOTO] {
            let _ = t.record_demand(key, 0.0, TileSpot::AlwaysOnScreen);
        }
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| {
            Some(Box::new(|| Ok(Loaded::Done(thumb(9)))))
        });
        land_until(&mut t, 0.0, "both", |t, _| {
            t.loaded_bucket(&PHOTO).is_some() && t.loaded_bucket(&off).is_some()
        });
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.evict_until(|t| t.bytes == 0);
        assert!(
            t.loaded_bucket(&off).is_none(),
            "what left the screen is evicted"
        );
        assert!(
            t.loaded_bucket(&PHOTO).is_some(),
            "the visible tile stays though the budget is exceeded"
        );
        assert_eq!((t.bytes, t.recency.len()), (4, 1));
    }

    #[test]
    fn opening_a_photo_keeps_the_most_recent_thumbnails_within_a_budget() {
        let mut t = Thumbs::new(&AppWake::default());
        let big = THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN / 4;
        let ids = (0..8u64).map(PhotoId::for_test);
        for id in ids.clone() {
            let key = ThumbKey::Library(id);
            let _ = t.record_demand(&key, 0.0, TileSpot::AlwaysOnScreen);
            t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
            t.push_front(
                key.clone(),
                512,
                Box::new(move || {
                    Ok(Thumb {
                        width: 1,
                        height: 1,
                        rgba: vec![0; big],
                    })
                }),
            );
            land_until(&mut t, 0.0, "the thumbnail", |t, _| {
                t.loaded_bucket(&key).is_some()
            });
        }
        t.follow(Showing::APhoto);
        assert!(t.bytes <= THUMB_BYTES_KEPT_WHILE_A_PHOTO_IS_OPEN);
        let kept: Vec<PhotoId> = ids
            .filter(|id| t.loaded_bucket(&ThumbKey::Library(*id)).is_some())
            .collect();
        assert_eq!(
            kept,
            [4, 5, 6, 7].map(PhotoId::for_test),
            "the most recently used are kept"
        );
        assert!(!t.in_flight());
    }

    #[test]
    fn a_removed_key_leaves_nothing_behind() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), |_, _, _| None);
        t.push_front(PHOTO, 512, Box::new(|| Ok(thumb(1))));
        land_until(&mut t, 0.0, "the thumbnail", |t, _| {
            t.loaded_bucket(&PHOTO).is_some()
        });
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
        assert_eq!(
            needed(1080.0, 512),
            512,
            "the small first pass needs its whole bucket"
        );
    }

    #[test]
    fn a_stand_in_does_not_report_its_dimensions_as_a_landed_aspect() {
        let mut t = Thumbs::new(&AppWake::default());
        let job = |_: &ThumbKey, _: ThumbSize, _: ThumbSize| -> Option<Job<Loaded>> {
            Some(Box::new(|| {
                let stand_in = Thumb {
                    width: 40,
                    height: 30,
                    rgba: vec![0; 40 * 30 * 4],
                };
                let develop: DevelopFn = Box::new(|_, _| {
                    Ok(Some(Thumb {
                        width: 30,
                        height: 40,
                        rgba: vec![0; 30 * 40 * 4],
                    }))
                });
                Ok(Loaded::Develop(Some(stand_in), develop))
            }))
        };
        t.a_view_build_begins();
        let _ = t.record_demand(&PHOTO, 0.0, TileSpot::AlwaysOnScreen);
        t.queue_wanted(0.0, &mut Tx::default(), job);
        let mut landed_from_stand_in = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while t.to_develop.is_empty() {
            let (_, landed) = t.land(0.0, &mut Tx::default());
            landed_from_stand_in.extend(landed);
            assert!(
                std::time::Instant::now() < deadline,
                "stand-in never landed"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(
            landed_from_stand_in.is_empty(),
            "stand-in dimensions must not overwrite photo aspect"
        );
        t.queue_develops(Developer::Ready(Develop::for_a_test()));
        let mut landed_from_develop = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while landed_from_develop.is_empty() {
            let (_, landed) = t.land(0.0, &mut Tx::default());
            landed_from_develop.extend(landed);
            assert!(std::time::Instant::now() < deadline, "develop never landed");
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(landed_from_develop, vec![(PHOTO, 30, 40)]);
    }
}
