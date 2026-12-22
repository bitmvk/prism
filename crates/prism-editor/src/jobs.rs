use rune::{Latest, Waker};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, Weak};
use std::time::Instant;

pub(crate) type Job<T> = Box<dyn FnOnce() -> Result<T, String> + Send>;

#[derive(Clone, Default)]
pub(crate) struct AppWake(Arc<Mutex<Option<Waker>>>);

impl AppWake {
    pub(crate) fn attach(&self, waker: Waker) {
        *lock(&self.0) = Some(waker);
    }

    pub(crate) fn wake(&self) {
        let attached = lock(&self.0).clone();
        if let Some(wake) = attached {
            wake();
        }
    }

    fn waker(&self) -> Waker {
        let app = self.clone();
        Arc::new(move || app.wake())
    }

    pub(crate) fn background<T: Send + 'static>(&self) -> Background<T> {
        Background {
            latest: Latest::new(self.waker()),
            answer_not_taken: AtomicBool::new(false),
        }
    }

    pub(crate) fn pool<K: Clone + PartialEq + Send + 'static, T: Send + 'static>(
        &self,
        name: &'static str,
        threads: usize,
    ) -> Jobs<K, T> {
        Jobs::new(name, threads, self.clone())
    }
}

pub(crate) struct Background<T: Send + 'static> {
    latest: Latest<T>,
    answer_not_taken: AtomicBool,
}

impl<T: Send + 'static> Background<T> {
    pub(crate) fn request(&self, work: impl FnOnce() -> T + Send + 'static) {
        self.answer_not_taken.store(true, Ordering::SeqCst);
        self.latest
            .request((), crate::test_seam::carried(move |()| work()));
    }

    pub(crate) fn take(&self) -> Option<T> {
        let settled_before_taking = !self.latest.is_pending();
        let answer = self.latest.take();
        if answer.is_some() || settled_before_taking {
            self.answer_not_taken.store(false, Ordering::SeqCst);
        }
        answer
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.latest.is_pending()
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.latest.is_pending() || self.answer_not_taken.load(Ordering::SeqCst)
    }

    pub(crate) fn cancel(&self) {
        self.answer_not_taken.store(false, Ordering::SeqCst);
        self.latest.cancel();
    }
}

struct Shared<K, T> {
    queue: Mutex<VecDeque<(K, Job<T>)>>,
    work: Condvar,
    settled: Condvar,
    done: Mutex<Vec<(K, Result<T, String>)>>,
    wake: AppWake,
    running: Mutex<Vec<K>>,
    closed: AtomicBool,
}

pub(crate) struct Jobs<K: Send + 'static, T: Send + 'static> {
    shared: Arc<Shared<K, T>>,
    name: &'static str,
    threads: usize,
    spawned: AtomicUsize,
}

pub(crate) fn sort_by_key_of_the_job<K, T, R: Ord>(
    queue: &mut VecDeque<(K, Job<T>)>,
    mut rank: impl FnMut(&K) -> R,
) {
    queue.make_contiguous().sort_by_key(|(key, _)| rank(key));
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl<K: Clone + PartialEq + Send + 'static, T: Send + 'static> Jobs<K, T> {
    fn new(name: &'static str, threads: usize, wake: AppWake) -> Self {
        Self {
            shared: Arc::new(Shared {
                queue: Mutex::new(VecDeque::new()),
                work: Condvar::new(),
                settled: Condvar::new(),
                done: Mutex::new(Vec::new()),
                wake,
                running: Mutex::new(Vec::new()),
                closed: AtomicBool::new(false),
            }),
            name,
            threads: threads.max(1),
            spawned: AtomicUsize::new(0),
        }
    }

    pub(crate) fn push_back(&self, key: K, job: Job<T>) {
        let mut q = lock(&self.shared.queue);
        match q.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = job,
            None => q.push_back((key, job)),
        }
        drop(q);
        self.wake_worker();
    }

    pub(crate) fn push_ahead_of(&self, key: K, job: Job<T>, waits_behind: impl Fn(&K) -> bool) {
        let mut q = lock(&self.shared.queue);
        match q.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = job,
            None => {
                let at = q
                    .iter()
                    .position(|(k, _)| waits_behind(k))
                    .unwrap_or(q.len());
                q.insert(at, (key, job));
            }
        }
        drop(q);
        self.wake_worker();
    }

    pub(crate) fn queue_for_the_running_jobs(&self) -> QueueForTheRunningJobs<K, T> {
        QueueForTheRunningJobs(Arc::downgrade(&self.shared))
    }

    pub(crate) fn with_queue<R>(&self, f: impl FnOnce(&mut VecDeque<(K, Job<T>)>) -> R) -> R {
        let r = f(&mut lock(&self.shared.queue));
        self.wake_worker();
        r
    }

    pub(crate) fn sort_queue_by_key<R: Ord>(&self, rank: impl FnMut(&K) -> R) {
        sort_by_key_of_the_job(&mut lock(&self.shared.queue), rank);
    }

    pub(crate) fn clear(&self) {
        lock(&self.shared.queue).clear();
    }

    pub(crate) fn take_done(&self) -> Vec<(K, Result<T, String>)> {
        std::mem::take(&mut *lock(&self.shared.done))
    }

    pub(crate) fn busy(&self) -> bool {
        !lock(&self.shared.queue).is_empty()
            || !lock(&self.shared.running).is_empty()
            || !lock(&self.shared.done).is_empty()
    }

    pub(crate) fn wait_until_idle(&self, deadline: Instant) -> bool {
        self.wait_until_none_of(deadline, |_| true)
    }

    pub(crate) fn wait_until_none_of(
        &self,
        deadline: Instant,
        waited_for: impl Fn(&K) -> bool,
    ) -> bool {
        let mut q = lock(&self.shared.queue);
        loop {
            let running = lock(&self.shared.running).iter().any(&waited_for);
            if !running && !q.iter().any(|(k, _)| waited_for(k)) {
                return true;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            q = self
                .shared
                .settled
                .wait_timeout(q, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
    }

    fn wake_worker(&self) {
        let queued_and_running = {
            let q = lock(&self.shared.queue);
            q.len() + lock(&self.shared.running).len()
        };
        let spawned = self.spawned.load(Ordering::SeqCst);
        let threads_needed = queued_and_running.min(self.threads);
        if spawned < threads_needed {
            for _ in spawned..threads_needed {
                self.spawn();
            }
        }
        self.shared.work.notify_all();
    }

    fn spawn(&self) {
        let shared = self.shared.clone();
        let spawned = crate::test_seam::spawn(self.name, move || run(&shared));
        if spawned.is_ok() {
            self.spawned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

pub(crate) struct QueueForTheRunningJobs<K, T>(Weak<Shared<K, T>>);

impl<K, T> Clone for QueueForTheRunningJobs<K, T> {
    fn clone(&self) -> Self {
        Self(self.0.clone())
    }
}

impl<K: PartialEq, T> QueueForTheRunningJobs<K, T> {
    pub(crate) fn push_ahead_of_unless_queued(
        &self,
        key: K,
        job: Job<T>,
        waits_behind: impl Fn(&K) -> bool,
    ) {
        let Some(shared) = self.0.upgrade() else {
            return;
        };
        let mut q = lock(&shared.queue);
        if q.iter().any(|(k, _)| *k == key) {
            return;
        }
        let at = q
            .iter()
            .position(|(k, _)| waits_behind(k))
            .unwrap_or(q.len());
        q.insert(at, (key, job));
        drop(q);
        shared.work.notify_all();
    }
}

fn run<K: Clone + PartialEq, T>(shared: &Shared<K, T>) {
    loop {
        let (key, job) = {
            let mut q = lock(&shared.queue);
            loop {
                if let Some(j) = q.pop_front() {
                    lock(&shared.running).push(j.0.clone());
                    break j;
                }
                if shared.closed.load(Ordering::SeqCst) {
                    return;
                }
                q = shared.work.wait(q).unwrap_or_else(|p| p.into_inner());
            }
        };
        let r = crate::guard(job, |p| p);
        let finished = key.clone();
        lock(&shared.done).push((key, r));
        let q = lock(&shared.queue);
        let mut running = lock(&shared.running);
        let at = running
            .iter()
            .position(|k| *k == finished)
            .expect("a running job's key is listed as running");
        running.remove(at);
        drop(running);
        drop(q);
        shared.settled.notify_all();
        shared.wake.wake();
    }
}

impl<K: Send + 'static, T: Send + 'static> Drop for Jobs<K, T> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.work.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_idle<T: Send + 'static>(j: &Jobs<String, T>) -> Vec<(String, Result<T, String>)> {
        assert!(
            j.wait_until_idle(Instant::now() + std::time::Duration::from_secs(5)),
            "jobs never finished"
        );
        j.take_done()
    }

    #[test]
    fn a_queued_job_with_the_same_key_is_replaced_in_place() {
        let jobs: Jobs<String, u32> = AppWake::default().pool("test-jobs", 1);
        let gate = Arc::new(Mutex::new(()));
        let held = gate.lock().unwrap();
        let g = gate.clone();
        jobs.push_back(
            "first".into(),
            Box::new(move || {
                drop(g.lock());
                Ok(0)
            }),
        );
        while lock(&jobs.shared.running).is_empty() {
            std::thread::yield_now();
        }
        jobs.push_back("a".into(), Box::new(|| Ok(1)));
        jobs.push_back("b".into(), Box::new(|| Ok(2)));
        jobs.push_back("a".into(), Box::new(|| Ok(3)));
        drop(held);
        let done: Vec<(String, u32)> = wait_idle(&jobs)
            .into_iter()
            .map(|(k, r)| (k, r.unwrap()))
            .collect();
        assert_eq!(
            done,
            [("first".into(), 0), ("a".into(), 3), ("b".into(), 2)]
        );
    }

    #[test]
    fn waiting_until_idle_returns_once_the_last_job_ran_and_gives_up_at_its_deadline() {
        let jobs: Jobs<String, u32> = AppWake::default().pool("test-jobs", 1);
        let (release, held) = std::sync::mpsc::channel::<()>();
        jobs.push_back(
            "held".into(),
            Box::new(move || {
                let _ = held.recv();
                Ok(1)
            }),
        );
        jobs.push_back("after".into(), Box::new(|| Ok(2)));
        let short = std::time::Duration::from_millis(20);
        let started = Instant::now();
        assert!(
            !jobs.wait_until_idle(started + short),
            "a held job keeps the pool busy"
        );
        assert!(
            started.elapsed() >= short,
            "the wait lasts until its deadline"
        );
        drop(release);
        assert!(jobs.wait_until_idle(Instant::now() + std::time::Duration::from_secs(5)));
        let done: Vec<u32> = jobs
            .take_done()
            .into_iter()
            .map(|(_, r)| r.unwrap())
            .collect();
        assert_eq!(done, [1, 2]);
    }

    #[test]
    fn a_job_queued_while_another_runs_gets_a_thread_of_its_own() {
        let jobs: Jobs<String, u32> = AppWake::default().pool("test-jobs", 2);
        let (release, held) = std::sync::mpsc::channel::<()>();
        jobs.push_back(
            "held".into(),
            Box::new(move || {
                let _ = held.recv();
                Ok(1)
            }),
        );
        while lock(&jobs.shared.running).is_empty() {
            std::thread::yield_now();
        }
        let (ran, hear) = std::sync::mpsc::channel();
        jobs.push_back(
            "meanwhile".into(),
            Box::new(move || {
                let _ = ran.send(());
                Ok(2)
            }),
        );
        assert!(
            hear.recv_timeout(std::time::Duration::from_secs(5)).is_ok(),
            "it waited behind the running job"
        );
        drop(release);
        assert_eq!(wait_idle(&jobs).len(), 2);
    }

    #[test]
    fn a_panicking_job_answers_with_an_error() {
        let jobs: Jobs<String, u32> = AppWake::default().pool("test-jobs", 2);
        jobs.push_back("p".into(), Box::new(|| panic!("boom")));
        let done = wait_idle(&jobs);
        assert_eq!(done.len(), 1);
        assert!(done[0].1.as_ref().unwrap_err().contains("boom"));
    }

    fn wait_landed<T: Send + 'static>(b: &Background<T>) {
        for _ in 0..500 {
            if !b.is_pending() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("the background request never landed");
    }

    #[test]
    fn a_background_answer_that_landed_is_in_flight_until_it_is_taken() {
        let b: Background<u32> = AppWake::default().background();
        assert!(!b.in_flight());
        b.request(|| 7);
        assert!(b.in_flight());
        wait_landed(&b);
        assert!(
            b.in_flight(),
            "an answer waiting to be taken is still in flight"
        );
        assert_eq!(b.take(), Some(7));
        assert!(!b.in_flight());
    }

    #[test]
    fn a_cancelled_background_request_is_not_in_flight() {
        let b: Background<u32> = AppWake::default().background();
        b.request(|| 7);
        b.cancel();
        assert!(!b.in_flight());
    }

    #[test]
    fn a_background_request_that_panicked_stops_being_in_flight_once_polled() {
        let b: Background<u32> = AppWake::default().background();
        b.request(|| panic!("boom"));
        wait_landed(&b);
        assert_eq!(b.take(), None);
        assert!(!b.in_flight());
    }
}
