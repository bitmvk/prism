use super::Develop;
use crate::jobs::{AppWake, Job, Jobs};
use crate::library::{self, THUMB_BUCKETS};
use crate::media::Thumb;
use rune::Pixels;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

const THUMB_MEMORY_CAP_BYTES: usize = 128 << 20;
const MAX_THUMB_KEYS_REMEMBERED: usize = 4000;
const MAX_QUEUED_THUMB_JOBS: usize = 240;
const THUMB_LOADER_THREADS: usize = 3;
const THUMBS_COUNTED_ON_SCREEN: usize = 64;
const MAX_THUMB_DEVELOP_TRIES: u32 = 3;
const THUMB_RETRY_FIRST_DELAY: Duration = Duration::from_secs(1);
const THUMB_RETRY_MAX: Duration = Duration::from_secs(60);
const BELOW_EVERY_BUCKET: u32 = 0;

pub(crate) enum Loaded {
    Done(Thumb),
    Interim(Thumb),
    Develop(Option<Thumb>, DevelopFn),
    Skipped,
}

pub(crate) type DevelopFn = Box<dyn FnOnce(&Develop, u32) -> Result<Option<Thumb>, String> + Send>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ThumbKey {
    Library(u64),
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

#[derive(Clone, Debug, PartialEq, Eq)]
struct JobKey {
    key: ThumbKey,
    generation: u64,
    bucket: u32,
}

pub(crate) struct Thumbs {
    jobs: Jobs<JobKey, Loaded>,
    develops: Jobs<JobKey, Loaded>,
    to_develop: Vec<(ThumbKey, u64, Option<Thumb>, DevelopFn)>,
    develop_failures: HashMap<ThumbKey, u32>,
    on_screen: Arc<Mutex<HashSet<ThumbKey>>>,
    pixels: RefCell<HashMap<ThumbKey, Pixels>>,
    wanted: RefCell<Vec<(ThumbKey, f32)>>,
    want: HashMap<ThumbKey, f32>,
    queued: HashMap<ThumbKey, u32>,
    sizes: HashMap<ThumbKey, (usize, u32)>,
    bytes: usize,
    order: VecDeque<ThumbKey>,
    failed: HashMap<ThumbKey, (u32, f64)>,
    gens: HashMap<ThumbKey, u64>,
}

impl Thumbs {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            jobs: wake.pool("prism-thumbs", THUMB_LOADER_THREADS),
            develops: wake.pool("prism-develop", 1),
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

fn needed(px: f32, bucket: u32) -> u32 {
    (px * library::THUMB_MIN_FRACTION_OF_TILE_PX).min(bucket as f32).ceil() as u32
}

impl Thumbs {
    pub(crate) fn get(&self, key: &ThumbKey, px: f32) -> Pixels {
        self.wanted.borrow_mut().push((key.clone(), px));
        self.pixels
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .clone()
    }

    pub(crate) fn shown(&self, key: &ThumbKey) -> Option<Pixels> {
        let pixels = self.pixels.borrow();
        pixels.get(key).filter(|p| p.size() != (0, 0)).cloned()
    }

    pub(crate) fn show_now(&self, key: &ThumbKey, t: Thumb) {
        self.pixels
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .set(t.width, t.height, t.rgba);
    }

    pub(crate) fn bucket(&self, key: &ThumbKey) -> u32 {
        self.want
            .get(key)
            .map_or(THUMB_BUCKETS[0], |&px| library::thumb_bucket(px))
    }

    pub(crate) fn push_front(&mut self, key: ThumbKey, bucket: u32, job: Job<Thumb>) {
        let generation = self.gens.entry(key.clone()).or_default();
        *generation += 1;
        let job_key = JobKey { key: key.clone(), generation: *generation, bucket };
        self.queued.insert(key.clone(), bucket);
        self.failed.remove(&key);
        self.develop_failures.remove(&key);
        self.to_develop.retain(|(k, ..)| *k != key);
        self.develops.with_queue(|q| q.retain(|(k, _)| k.key != key));
        self.jobs.with_queue(|q| {
            q.retain(|(k, _)| k.key != key);
            q.push_front((job_key, Box::new(move || job().map(Loaded::Done))));
        });
    }

    pub(crate) fn queue_wanted(
        &mut self,
        clock: f64,
        job: impl Fn(&ThumbKey, u32, u32) -> Option<Job<Loaded>>,
    ) -> Option<Duration> {
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        if wanted.is_empty() {
            return None;
        }
        let mut asked: HashMap<ThumbKey, f32> = HashMap::new();
        let mut keys: Vec<ThumbKey> = Vec::new();
        for (key, px) in wanted.into_iter().rev() {
            let p = asked.entry(key.clone()).or_insert_with(|| {
                keys.push(key.clone());
                px
            });
            *p = p.max(px);
        }
        keys.reverse();
        let mut retry: Option<Duration> = None;
        let mut waiting_out_a_retry: Vec<(ThumbKey, f32)> = Vec::new();
        let mut front: Vec<ThumbKey> = Vec::new();
        let mut new: Vec<(JobKey, Job<Loaded>)> = Vec::new();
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
            if let Some(&(_, at)) = self.failed.get(&key)
                && at > clock
            {
                let wait = Duration::from_secs_f64(at - clock);
                retry = Some(retry.map_or(wait, |r| r.min(wait)));
                waiting_out_a_retry.push((key, px));
                continue;
            }
            let b = if loaded.is_none() {
                THUMB_BUCKETS[0]
            } else {
                bucket
            };
            if let Some(j) = job(&key, b, needed(px, b)) {
                self.queued.insert(key.clone(), b);
                let generation = self.gens.get(&key).copied().unwrap_or(0);
                new.push((JobKey { key, generation, bucket: b }, j));
            }
        }
        *lock(&self.on_screen) = self.order.iter().rev().take(THUMBS_COUNTED_ON_SCREEN).cloned().collect();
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
            while q.len() > MAX_QUEUED_THUMB_JOBS {
                dropped.extend(q.pop_back().map(|(k, _)| k));
            }
            dropped
        });
        for k in dropped {
            self.queued.remove(&k.key);
        }
        self.evict();
        self.wanted.borrow_mut().extend(waiting_out_a_retry);
        retry
    }

    pub(crate) fn land(&mut self, clock: f64) -> (bool, Vec<(ThumbKey, u32, u32)>) {
        let mut done: Vec<(JobKey, Result<Loaded, String>, bool)> =
            self.jobs.take_done().into_iter().map(|(k, r)| (k, r, false)).collect();
        done.extend(self.develops.take_done().into_iter().map(|(k, r)| (k, r, true)));
        let any = !done.is_empty();
        let mut landed = Vec::new();
        for (JobKey { key, generation, bucket }, r, developed) in done {
            if generation != self.gens.get(&key).copied().unwrap_or(0) {
                continue;
            }
            if developed && matches!(r, Ok(Loaded::Interim(_)) | Err(_)) {
                *self.develop_failures.entry(key.clone()).or_default() += 1;
            }
            let (t, loaded) = match r {
                Ok(Loaded::Done(t)) => (t, bucket),
                Ok(Loaded::Interim(t)) => (t, BELOW_EVERY_BUCKET),
                Ok(Loaded::Develop(shown, develop)) => {
                    if let Some(t) = &shown {
                        self.show(&key, t.clone(), BELOW_EVERY_BUCKET, &mut landed);
                    }
                    self.to_develop.push((key, generation, shown, develop));
                    continue;
                }
                Ok(Loaded::Skipped) => {
                    self.queued.remove(&key);
                    continue;
                }
                Err(e) => {
                    self.queued.remove(&key);
                    self.note_failure(&key, &e, clock);
                    continue;
                }
            };
            self.queued.remove(&key);
            if loaded == 0 {
                self.note_failure(&key, "its raw can't be developed yet", clock);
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

    fn show(&mut self, key: &ThumbKey, t: Thumb, loaded: u32, landed: &mut Vec<(ThumbKey, u32, u32)>) {
        landed.push((key.clone(), t.width, t.height));
        let size = t.rgba.len();
        self.pixels
            .borrow_mut()
            .entry(key.clone())
            .or_default()
            .set(t.width, t.height, t.rgba);
        self.bytes += size;
        if let Some((old, _)) = self.sizes.insert(key.clone(), (size, loaded)) {
            self.bytes -= old;
        }
        if !self.order.iter().any(|k| k == key) {
            self.order.push_back(key.clone());
        }
    }

    pub(crate) fn queue_develops(&mut self, clock: f64, develop: Option<Develop>) {
        for (key, generation, shown, f) in std::mem::take(&mut self.to_develop) {
            let Some(d) = develop.clone() else {
                self.queued.remove(&key);
                self.note_failure(&key, "the engine is busy", clock);
                let px = self.want.get(&key).copied().unwrap_or(0.0);
                self.wanted.borrow_mut().push((key, px));
                continue;
            };
            let bucket = self.bucket(&key);
            self.queued.insert(key.clone(), bucket);
            let last = self.develop_failures.get(&key).copied().unwrap_or(0) + 1 >= MAX_THUMB_DEVELOP_TRIES;
            let on_screen = self.on_screen.clone();
            let job = JobKey { key: key.clone(), generation, bucket };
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

    fn note_failure(&mut self, key: &ThumbKey, e: &str, clock: f64) {
        let tries = self.failed.get(key).map_or(0, |f| f.0) + 1;
        let wait = THUMB_RETRY_FIRST_DELAY
            .saturating_mul(1 << (tries - 1).min(16))
            .min(THUMB_RETRY_MAX);
        if tries == 1 {
            eprintln!("prism: no thumbnail for {key} yet: {e}");
        }
        self.failed
            .insert(key.clone(), (tries, clock + wait.as_secs_f64()));
    }

    fn evict(&mut self) {
        while self.bytes > THUMB_MEMORY_CAP_BYTES || self.order.len() > MAX_THUMB_KEYS_REMEMBERED {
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

    pub(crate) fn forget(&mut self, key: &ThumbKey) {
        if let Some((size, _)) = self.sizes.remove(key) {
            self.bytes -= size;
        }
        self.failed.remove(key);
        self.develop_failures.remove(key);
    }

    pub(crate) fn blank(&mut self, key: &ThumbKey) {
        self.forget(key);
        if let Some(px) = self.pixels.borrow().get(key) {
            px.set(0, 0, Vec::new());
        }
    }

    pub(crate) fn loading(&self) -> bool {
        self.jobs.busy()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.jobs.busy() || self.develops.busy() || !self.to_develop.is_empty()
    }

    #[cfg(test)]
    pub(crate) fn loaded_bucket(&self, key: &ThumbKey) -> Option<u32> {
        self.sizes.get(key).map(|&(_, b)| b)
    }

    #[cfg(test)]
    pub(crate) fn pixels_of(&self, key: &ThumbKey) -> Option<Pixels> {
        self.pixels.borrow().get(key).cloned()
    }

    pub(crate) fn clear(&mut self) {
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
}

#[cfg(test)]
mod tests {
    use super::*;

    const PHOTO: ThumbKey = ThumbKey::Library(1);

    fn thumb(v: u8) -> Thumb {
        Thumb {
            width: 1,
            height: 1,
            rgba: vec![v, v, v, 255],
        }
    }

    pub(crate) fn shown(t: &Thumbs, key: &ThumbKey) -> Option<u8> {
        let px = t.pixels.borrow().get(key)?.clone();
        px.with_rgba(|_, _, rgba| rgba.first().copied()).flatten()
    }

    fn land_until(t: &mut Thumbs, what: &str, done: impl Fn(&Thumbs, bool) -> bool) {
        for _ in 0..2000 {
            let (any, _) = t.land(0.0);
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
        let _ = t.get(&PHOTO, 0.0);
        t.queue_wanted(0.0, |_, _, _| {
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
        assert!(t.queued.is_empty());
    }

    #[test]
    fn a_large_thumbnail_loads_small_first_then_sharp() {
        let mut t = Thumbs::new(&AppWake::default());
        let px = t.get(&PHOTO, 1500.0);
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
        t.queue_wanted(0.0, job(&asked));
        land_until(&mut t, "the small one", |t, _| t.sizes.contains_key(&PHOTO));
        assert_eq!(px.with_rgba(|w, _, _| w), Some(512));
        t.queue_wanted(0.0, job(&asked));
        land_until(&mut t, "the sharp one", |t, _| {
            t.sizes.get(&PHOTO).is_some_and(|&(_, b)| b == 2048)
        });
        assert_eq!(px.with_rgba(|w, _, _| w), Some(2048), "the same image, sharper");
        let _ = t.get(&PHOTO, 1500.0);
        t.queue_wanted(0.0, job(&asked));
        assert_eq!(*asked.lock().unwrap(), [512, 2048]);
    }

    #[test]
    fn a_thumbnail_that_failed_is_asked_for_again_once_its_retry_is_due_without_the_view_asking() {
        let mut t = Thumbs::new(&AppWake::default());
        let _ = t.get(&PHOTO, 0.0);
        let asked = std::sync::Arc::new(std::sync::atomic::AtomicU32::new(0));
        let failing = |asked: &std::sync::Arc<std::sync::atomic::AtomicU32>| {
            let asked = asked.clone();
            move |_: &ThumbKey, _: u32, _: u32| -> Option<Job<Loaded>> {
                asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Some(Box::new(|| Err("not yet".into())))
            }
        };
        t.queue_wanted(0.0, failing(&asked));
        land_until(&mut t, "the failure", |t, _| t.failed.contains_key(&PHOTO));
        let due = THUMB_RETRY_FIRST_DELAY.as_secs_f64();
        let _ = t.get(&PHOTO, 0.0);
        assert_eq!(t.queue_wanted(0.0, failing(&asked)), Some(THUMB_RETRY_FIRST_DELAY), "it waits out its retry");
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 1);
        t.queue_wanted(due, failing(&asked));
        assert_eq!(asked.load(std::sync::atomic::Ordering::SeqCst), 2, "the retry runs when it is due");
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
