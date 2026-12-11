use std::cell::Cell;
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

thread_local! {
    static LEAVES_HELD: Cell<usize> = const { Cell::new(0) };
    static TURNS_HELD: Cell<usize> = const { Cell::new(0) };
}

fn assert_no_leaf_held(taking: &str) {
    if cfg!(debug_assertions) {
        let held = LEAVES_HELD.with(Cell::get);
        assert_eq!(held, 0, "{taking} is taken while an engine leaf lock is held: leaf locks never nest");
    }
}

#[derive(Debug, Default)]
pub(crate) struct Leaf<T: ?Sized>(Mutex<T>);

pub(crate) struct LeafGuard<'a, T: ?Sized> {
    guard: MutexGuard<'a, T>,
}

impl<T> Leaf<T> {
    pub(crate) const fn new(value: T) -> Self {
        Self(Mutex::new(value))
    }
}

impl<T: ?Sized> Leaf<T> {
    pub(crate) fn lock(&self) -> LeafGuard<'_, T> {
        assert_no_leaf_held("a leaf lock");
        LEAVES_HELD.with(|n| n.set(n.get() + 1));
        let guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        LeafGuard { guard }
    }
}

impl<T: ?Sized> Drop for LeafGuard<'_, T> {
    fn drop(&mut self) {
        LEAVES_HELD.with(|n| n.set(n.get() - 1));
    }
}

impl<T: ?Sized> Deref for LeafGuard<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.guard
    }
}

impl<T: ?Sized> DerefMut for LeafGuard<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.guard
    }
}

#[derive(Debug, Default)]
pub(crate) struct RenderTurn {
    taken: Mutex<bool>,
    given_back: Condvar,
}

pub struct TurnGuard {
    held: Option<Arc<RenderTurn>>,
}

impl RenderTurn {
    pub(crate) fn take(self: &Arc<Self>) -> TurnGuard {
        assert_no_leaf_held("the render turn");
        let already_this_threads = TURNS_HELD.with(Cell::get) > 0;
        TURNS_HELD.with(|n| n.set(n.get() + 1));
        if already_this_threads {
            return TurnGuard { held: None };
        }
        let mut taken = self.taken.lock().unwrap_or_else(PoisonError::into_inner);
        while *taken {
            taken = self.given_back.wait(taken).unwrap_or_else(PoisonError::into_inner);
        }
        *taken = true;
        TurnGuard { held: Some(self.clone()) }
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        TURNS_HELD.with(|n| n.set(n.get() - 1));
        if let Some(turn) = &self.held {
            *turn.taken.lock().unwrap_or_else(PoisonError::into_inner) = false;
            turn.given_back.notify_one();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_poisoned_by_a_caught_panic_still_locks() {
        let m = Arc::new(Leaf::new(1));
        let m2 = m.clone();
        let _ = std::thread::spawn(move || {
            let _g = m2.lock();
            panic!("a render panicked under the lock");
        })
        .join();
        assert_eq!(*m.lock(), 1);
    }

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "leaf locks never nest")]
    fn taking_a_leaf_while_holding_another_panics_in_debug_builds() {
        let (a, b) = (Leaf::new(()), Leaf::new(()));
        let _a = a.lock();
        let _b = b.lock();
    }

    #[test]
    fn a_thread_takes_the_render_turn_again_without_waiting_for_itself() {
        let turn = Arc::new(RenderTurn::default());
        let _outer = turn.take();
        let _inner = turn.take();
    }
}
