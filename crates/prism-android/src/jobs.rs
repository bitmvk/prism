//! A keyed queue of background jobs on a few threads of its own: the library's file writes
//! (one thread, so writes never overlap) and thumbnail loading (a small pool). Queuing a job
//! under a key that is still queued replaces that job, so repeated requests coalesce. Answers
//! wait in [`Jobs::take_done`] and the waker tells the UI to poll.
//!
//! Dropping the queue lets its threads finish what is queued (call [`Jobs::clear`] first to
//! abandon it) and then end.

use rune::Waker;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

pub(crate) type Job<T> = Box<dyn FnOnce() -> Result<T, String> + Send>;

struct Shared<T> {
    queue: Mutex<VecDeque<(String, Job<T>)>>,
    work: Condvar,
    done: Mutex<Vec<(String, Result<T, String>)>>,
    waker: Mutex<Option<Waker>>,
    /// Jobs running right now.
    running: AtomicUsize,
    closed: AtomicBool,
}

pub(crate) struct Jobs<T: Send + 'static> {
    shared: Arc<Shared<T>>,
    name: &'static str,
    threads: usize,
    spawned: AtomicUsize,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

impl<T: Send + 'static> Jobs<T> {
    /// A queue run by up to `threads` threads named `name` (started on first use).
    pub(crate) fn new(name: &'static str, threads: usize) -> Self {
        Self {
            shared: Arc::new(Shared {
                queue: Mutex::new(VecDeque::new()),
                work: Condvar::new(),
                done: Mutex::new(Vec::new()),
                waker: Mutex::new(None),
                running: AtomicUsize::new(0),
                closed: AtomicBool::new(false),
            }),
            name,
            threads: threads.max(1),
            spawned: AtomicUsize::new(0),
        }
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        *lock(&self.shared.waker) = Some(waker);
    }

    /// Queues `job` last, or in the place of the queued job with the same key.
    pub(crate) fn push_back(&self, key: String, job: Job<T>) {
        let mut q = lock(&self.shared.queue);
        match q.iter_mut().find(|(k, _)| *k == key) {
            Some(slot) => slot.1 = job,
            None => q.push_back((key, job)),
        }
        drop(q);
        self.wake_worker();
    }

    /// Edits the queue in place (reordering, dropping, adding several at once).
    pub(crate) fn with_queue<R>(&self, f: impl FnOnce(&mut VecDeque<(String, Job<T>)>) -> R) -> R {
        let r = f(&mut lock(&self.shared.queue));
        self.wake_worker();
        r
    }

    /// Drops every job not started yet.
    pub(crate) fn clear(&self) {
        lock(&self.shared.queue).clear();
    }

    /// The answers landed since the last call, in the order they finished.
    pub(crate) fn take_done(&self) -> Vec<(String, Result<T, String>)> {
        std::mem::take(&mut *lock(&self.shared.done))
    }

    /// Jobs are queued or running, or answers wait to be taken.
    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        !lock(&self.shared.queue).is_empty()
            || self.shared.running.load(Ordering::SeqCst) > 0
            || !lock(&self.shared.done).is_empty()
    }

    fn wake_worker(&self) {
        let queued = lock(&self.shared.queue).len();
        let spawned = self.spawned.load(Ordering::SeqCst);
        let idle_needed = queued.min(self.threads);
        if spawned < idle_needed {
            for _ in spawned..idle_needed {
                self.spawn();
            }
        }
        self.shared.work.notify_all();
    }

    fn spawn(&self) {
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name(self.name.into())
            .spawn(move || run(&shared));
        if spawned.is_ok() {
            self.spawned.fetch_add(1, Ordering::SeqCst);
        }
    }
}

fn run<T>(shared: &Shared<T>) {
    loop {
        let (key, job) = {
            let mut q = lock(&shared.queue);
            loop {
                if let Some(j) = q.pop_front() {
                    shared.running.fetch_add(1, Ordering::SeqCst);
                    break j;
                }
                if shared.closed.load(Ordering::SeqCst) {
                    return;
                }
                q = shared.work.wait(q).unwrap_or_else(|p| p.into_inner());
            }
        };
        let r = crate::guard(job, |p| p);
        lock(&shared.done).push((key, r));
        shared.running.fetch_sub(1, Ordering::SeqCst);
        if let Some(w) = lock(&shared.waker).as_ref() {
            w();
        }
    }
}

impl<T: Send + 'static> Drop for Jobs<T> {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.work.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_idle<T: Send + 'static>(j: &Jobs<T>) -> Vec<(String, Result<T, String>)> {
        let mut out = Vec::new();
        for _ in 0..500 {
            out.extend(j.take_done());
            if !j.busy() {
                return out;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        panic!("jobs never finished");
    }

    #[test]
    fn a_queued_job_with_the_same_key_is_replaced_in_place() {
        let jobs: Jobs<u32> = Jobs::new("test-jobs", 1);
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
        // Wait until "first" runs, so the rest stay queued behind it.
        while jobs.shared.running.load(Ordering::SeqCst) == 0 {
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
    fn a_panicking_job_answers_with_an_error() {
        let jobs: Jobs<u32> = Jobs::new("test-jobs", 2);
        jobs.push_back("p".into(), Box::new(|| panic!("boom")));
        let done = wait_idle(&jobs);
        assert_eq!(done.len(), 1);
        assert!(done[0].1.as_ref().unwrap_err().contains("boom"));
    }
}
