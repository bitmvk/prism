use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};

type Release = Box<dyn FnOnce() + Send>;

#[derive(Clone, Default)]
#[must_use = "what was released earlier may still hold memory until this is waited for"]
pub(crate) struct EarlierReleases(Option<Arc<Mutex<Receiver<()>>>>);

pub(crate) struct Released(());

impl EarlierReleases {
    pub(crate) fn wait(&self) -> Released {
        if let Some(all_released) = &self.0 {
            crate::test_seam::reached(crate::test_seam::At::DecodeWaitsForEarlierReleases);
            let _ = all_released
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .recv();
        }
        Released(())
    }
}

#[derive(Default)]
pub(crate) struct ReleasedOffTheUiThread {
    to_the_worker: OnceLock<Sender<Release>>,
    still_to_run: Arc<AtomicUsize>,
}

impl ReleasedOffTheUiThread {
    pub(crate) fn drop_later(&self, heavy: impl Send + 'static) {
        self.release_later(Box::new(move || drop(heavy)));
    }

    pub(crate) fn release_later(&self, release: Release) {
        let worker = self
            .to_the_worker
            .get_or_init(|| spawn_the_worker(self.still_to_run.clone()));
        self.still_to_run.fetch_add(1, Ordering::SeqCst);
        if let Err(no_worker) = worker.send(release) {
            run(no_worker.0, &self.still_to_run);
        }
    }

    pub(crate) fn everything_given_so_far(&self) -> EarlierReleases {
        if self.still_to_run.load(Ordering::SeqCst) == 0 {
            return EarlierReleases::default();
        }
        let (all_released_when_dropped, all_released) = channel();
        self.release_later(Box::new(move || drop(all_released_when_dropped)));
        EarlierReleases(Some(Arc::new(Mutex::new(all_released))))
    }

    #[cfg(test)]
    pub(crate) fn wait_until_released(&self) {
        if let Some(all_released) = self.everything_given_so_far().0 {
            let waited = all_released
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .recv_timeout(std::time::Duration::from_secs(30));
            assert_eq!(
                waited,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected),
                "the worker releases everything it was given"
            );
        }
    }
}

fn spawn_the_worker(still_to_run: Arc<AtomicUsize>) -> Sender<Release> {
    let (to_the_worker, releases) = channel();
    if let Err(e) = crate::test_seam::spawn("prism-release", move || {
        run_each_until_the_end(&releases, &still_to_run)
    }) {
        eprintln!("prism: photos are released on the UI thread, no worker can start: {e}");
    }
    to_the_worker
}

fn run_each_until_the_end(releases: &Receiver<Release>, still_to_run: &AtomicUsize) {
    for release in releases {
        run(release, still_to_run);
    }
}

fn run(release: Release, still_to_run: &AtomicUsize) {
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
    still_to_run.fetch_sub(1, Ordering::SeqCst);
}

#[cfg(test)]
mod tests {
    use super::*;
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
}
