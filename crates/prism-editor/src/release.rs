use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};

type Release = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Counts {
    given: u64,
    finished: u64,
}

#[derive(Default)]
struct Progress {
    counts: Mutex<Counts>,
    finished_or_unwanted: Condvar,
}

impl Progress {
    fn counts(&self) -> MutexGuard<'_, Counts> {
        self.counts.lock().unwrap_or_else(|p| p.into_inner())
    }
}

#[derive(Clone, Default)]
#[must_use = "what was released earlier may still hold memory until this is waited for"]
pub(crate) struct EarlierReleases {
    given_before: u64,
    progress: Arc<Progress>,
}

pub(crate) struct Released(());

impl EarlierReleases {
    pub(crate) fn wait(&self) -> Released {
        self.wait_while(|| true)
            .expect("a wait that stays wanted ends only once everything is released")
    }

    pub(crate) fn wait_while(&self, still_wanted: impl Fn() -> bool) -> Option<Released> {
        if self.progress.counts().finished < self.given_before {
            crate::test_seam::reached(crate::test_seam::At::DecodeWaitsForEarlierReleases);
        }
        let mut counts = self.progress.counts();
        while still_wanted() {
            if counts.finished >= self.given_before {
                return Some(Released(()));
            }
            counts = self
                .progress
                .finished_or_unwanted
                .wait(counts)
                .unwrap_or_else(|p| p.into_inner());
        }
        None
    }
}

#[derive(Default)]
pub(crate) struct ReleasedOffTheUiThread {
    to_the_worker: OnceLock<Sender<Release>>,
    progress: Arc<Progress>,
}

impl ReleasedOffTheUiThread {
    pub(crate) fn drop_later(&self, heavy: impl Send + 'static) {
        self.release_later(Box::new(move || drop(heavy)));
    }

    pub(crate) fn release_later(&self, release: Release) {
        let worker = self
            .to_the_worker
            .get_or_init(|| spawn_the_worker(self.progress.clone()));
        self.progress.counts().given += 1;
        if let Err(no_worker) = worker.send(release) {
            run(no_worker.0, &self.progress);
        }
    }

    pub(crate) fn everything_given_so_far(&self) -> EarlierReleases {
        EarlierReleases {
            given_before: self.progress.counts().given,
            progress: self.progress.clone(),
        }
    }

    pub(crate) fn let_the_unwanted_leave(&self) {
        let _nobody_is_between_asking_and_waiting = self.progress.counts();
        self.progress.finished_or_unwanted.notify_all();
    }

    #[cfg(test)]
    pub(crate) fn wait_until_released(&self) {
        let given = self.progress.counts().given;
        let (_counts, waited) = self
            .progress
            .finished_or_unwanted
            .wait_timeout_while(
                self.progress.counts(),
                std::time::Duration::from_secs(30),
                |counts| counts.finished < given,
            )
            .unwrap_or_else(|p| p.into_inner());
        assert!(
            !waited.timed_out(),
            "the worker releases everything it was given"
        );
    }
}

fn spawn_the_worker(progress: Arc<Progress>) -> Sender<Release> {
    let (to_the_worker, releases) = channel();
    if let Err(e) = crate::test_seam::spawn("prism-release", move || {
        run_each_until_the_end(&releases, &progress)
    }) {
        eprintln!("prism: photos are released on the UI thread, no worker can start: {e}");
    }
    to_the_worker
}

fn run_each_until_the_end(releases: &Receiver<Release>, progress: &Progress) {
    for release in releases {
        run(release, progress);
    }
}

fn run(release: Release, progress: &Progress) {
    let ran = crate::guard(
        || {
            release();
            Ok(())
        },
        |panic| panic,
    );
    if let Err(panic) = ran {
        eprintln!("prism: releasing what a photo held panicked: {panic}");
    }
    progress.counts().finished += 1;
    progress.finished_or_unwanted.notify_all();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::ThreadId;

    struct NotesWhereItDrops(Arc<Mutex<Vec<ThreadId>>>);

    impl Drop for NotesWhereItDrops {
        fn drop(&mut self) {
            self.0.lock().unwrap().push(std::thread::current().id());
        }
    }

    #[test]
    fn what_is_dropped_later_drops_on_another_thread_even_after_a_release_panicked() {
        let released = ReleasedOffTheUiThread::default();
        let dropped_on = Arc::default();
        released.release_later(Box::new(|| panic!("a release that fails")));
        released.drop_later(NotesWhereItDrops(Arc::clone(&dropped_on)));
        released.wait_until_released();
        let dropped_on = dropped_on.lock().unwrap();
        assert_eq!(dropped_on.len(), 1);
        assert_ne!(dropped_on[0], std::thread::current().id());
    }

    #[test]
    fn a_wait_nobody_wants_any_more_ends_while_the_release_is_still_running() {
        let released = ReleasedOffTheUiThread::default();
        let (let_it_finish, held) = channel::<()>();
        released.release_later(Box::new(move || {
            let _ = held.recv();
        }));
        let earlier = released.everything_given_so_far();
        let wanted = AtomicBool::new(true);
        let (asked, was_asked) = channel();
        std::thread::scope(|threads| {
            let waiting = threads.spawn(|| {
                earlier
                    .wait_while(|| {
                        let _ = asked.send(());
                        wanted.load(Ordering::SeqCst)
                    })
                    .is_some()
            });
            was_asked.recv().expect("it asks before it waits");
            wanted.store(false, Ordering::SeqCst);
            released.let_the_unwanted_leave();
            assert!(!waiting.join().expect("no panic"));
        });
        drop(let_it_finish);
        released.wait_until_released();
        assert!(earlier.wait_while(|| true).is_some());
    }
}
