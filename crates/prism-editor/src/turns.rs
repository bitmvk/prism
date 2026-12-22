use std::sync::{Condvar, Mutex, MutexGuard};

#[derive(Default)]
pub(crate) struct Turn {
    taken: Mutex<bool>,
    freed_or_unwanted: Condvar,
}

pub(crate) struct TurnTaken<'t>(&'t Turn);

impl Turn {
    fn is_taken(&self) -> MutexGuard<'_, bool> {
        self.taken.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub(crate) fn take_while(&self, still_wanted: impl Fn() -> bool) -> Option<TurnTaken<'_>> {
        let mut taken = self.is_taken();
        while still_wanted() {
            if !*taken {
                *taken = true;
                return Some(TurnTaken(self));
            }
            taken = self
                .freed_or_unwanted
                .wait(taken)
                .unwrap_or_else(|p| p.into_inner());
        }
        None
    }

    pub(crate) fn let_the_unwanted_leave(&self) {
        let _nobody_is_between_asking_and_waiting = self.is_taken();
        self.freed_or_unwanted.notify_all();
    }
}

impl Drop for TurnTaken<'_> {
    fn drop(&mut self) {
        *self.0.is_taken() = false;
        self.0.freed_or_unwanted.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::mpsc::channel;

    #[test]
    fn a_turn_has_one_holder_at_a_time() {
        let turn = Turn::default();
        let (holders, most) = (AtomicUsize::new(0), AtomicUsize::new(0));
        std::thread::scope(|threads| {
            for _ in 0..8 {
                threads.spawn(|| {
                    let _taken = turn.take_while(|| true).expect("always wanted");
                    most.fetch_max(holders.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                    std::thread::yield_now();
                    holders.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_unwanted_leave_while_the_turn_is_still_taken() {
        let turn = Turn::default();
        let wanted = AtomicBool::new(true);
        let held = turn.take_while(|| true).expect("a free turn");
        let (asked, was_asked) = channel();
        std::thread::scope(|threads| {
            let waiting = threads.spawn(|| {
                turn.take_while(|| {
                    let _ = asked.send(());
                    wanted.load(Ordering::SeqCst)
                })
                .is_some()
            });
            was_asked.recv().expect("it asks before it waits");
            wanted.store(false, Ordering::SeqCst);
            turn.let_the_unwanted_leave();
            assert!(!waiting.join().expect("no panic"));
        });
        drop(held);
        assert!(turn.take_while(|| true).is_some());
        assert!(turn.take_while(|| false).is_none());
    }
}
