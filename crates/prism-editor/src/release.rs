use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, Sender, channel};

type Release = Box<dyn FnOnce() + Send>;

#[derive(Default)]
#[must_use = "what was released earlier may still hold memory until this is waited for"]
pub(crate) struct EarlierReleases(Option<Receiver<()>>);

impl EarlierReleases {
    pub(crate) fn wait(self) {
        if let Some(all_released) = self.0 {
            let _ = all_released.recv();
        }
    }
}

#[derive(Default)]
pub(crate) struct ReleasedOffTheUiThread {
    to_the_worker: OnceLock<Sender<Release>>,
}

impl ReleasedOffTheUiThread {
    pub(crate) fn drop_later(&self, heavy: impl Send + 'static) {
        self.release_later(Box::new(move || drop(heavy)));
    }

    pub(crate) fn release_later(&self, release: Release) {
        let worker = self.to_the_worker.get_or_init(spawn_the_worker);
        if let Err(no_worker) = worker.send(release) {
            run(no_worker.0);
        }
    }

    pub(crate) fn everything_given_so_far(&self) -> EarlierReleases {
        let (released, all_released) = channel();
        self.release_later(Box::new(move || {
            let _ = released.send(());
        }));
        EarlierReleases(Some(all_released))
    }

    #[cfg(test)]
    pub(crate) fn wait_until_released(&self) {
        self.everything_given_so_far()
            .0
            .expect("a release is waited for")
            .recv_timeout(std::time::Duration::from_secs(30))
            .expect("the worker releases everything it was given");
    }
}

fn spawn_the_worker() -> Sender<Release> {
    let (to_the_worker, releases) = channel();
    if let Err(e) =
        crate::test_seam::spawn("prism-release", move || run_each_until_the_end(&releases))
    {
        eprintln!("prism: photos are released on the UI thread, no worker can start: {e}");
    }
    to_the_worker
}

fn run_each_until_the_end(releases: &Receiver<Release>) {
    for release in releases {
        run(release);
    }
}

fn run(release: Release) {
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
