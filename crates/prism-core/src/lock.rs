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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TurnClass {
    Interactive,
    Background,
}

#[derive(Debug, Default)]
struct TurnState {
    taken: bool,
    interactive_waiting: usize,
}

impl TurnState {
    fn free_for(&self, class: TurnClass) -> bool {
        !self.taken && (class == TurnClass::Interactive || self.interactive_waiting == 0)
    }
}

#[derive(Debug, Default)]
pub(crate) struct RenderTurn {
    state: Mutex<TurnState>,
    given_back: Condvar,
}

pub struct TurnGuard {
    held: Option<Arc<RenderTurn>>,
    class: TurnClass,
    not_send: std::marker::PhantomData<*const ()>,
}

impl RenderTurn {
    pub(crate) fn take(self: &Arc<Self>, class: TurnClass) -> TurnGuard {
        assert_no_leaf_held("the render turn");
        let already_this_threads = TURNS_HELD.with(Cell::get) > 0;
        TURNS_HELD.with(|n| n.set(n.get() + 1));
        let guard = |held| TurnGuard { held, class, not_send: std::marker::PhantomData };
        if already_this_threads {
            return guard(None);
        }
        let mut state = self.lock_state();
        if class == TurnClass::Interactive {
            state.interactive_waiting += 1;
        }
        state = self.wait_until_free_for(state, class);
        if class == TurnClass::Interactive {
            state.interactive_waiting -= 1;
        }
        state.taken = true;
        guard(Some(self.clone()))
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn interactive_waiting(&self) -> usize {
        self.lock_state().interactive_waiting
    }

    fn lock_state(&self) -> MutexGuard<'_, TurnState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_until_free_for<'a>(&self, mut state: MutexGuard<'a, TurnState>, class: TurnClass) -> MutexGuard<'a, TurnState> {
        while !state.free_for(class) {
            state = self.given_back.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        state
    }

    fn give_back(&self, mut state: MutexGuard<'_, TurnState>) {
        state.taken = false;
        drop(state);
        self.given_back.notify_all();
    }
}

impl TurnGuard {
    pub(crate) fn let_waiting_interactive_renders_go_first(&self) {
        let Some(turn) = self.held.as_ref().filter(|_| self.class == TurnClass::Background) else {
            return;
        };
        let state = turn.lock_state();
        if state.interactive_waiting == 0 {
            return;
        }
        turn.give_back(state);
        let mut state = turn.wait_until_free_for(turn.lock_state(), TurnClass::Background);
        state.taken = true;
    }
}

impl Drop for TurnGuard {
    fn drop(&mut self) {
        TURNS_HELD.with(|n| n.set(n.get() - 1));
        if let Some(turn) = &self.held {
            turn.give_back(turn.lock_state());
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

    trait ResolvesOnlyWhenNotSend<Witness> {
        fn resolved() {}
    }
    impl<T: ?Sized> ResolvesOnlyWhenNotSend<()> for T {}
    impl<T: ?Sized + Send> ResolvesOnlyWhenNotSend<u8> for T {}

    #[test]
    fn the_turn_guard_stays_on_the_thread_that_took_the_turn() {
        <TurnGuard as ResolvesOnlyWhenNotSend<_>>::resolved();
    }

    #[test]
    fn a_thread_takes_the_render_turn_again_without_waiting_for_itself() {
        let turn = Arc::new(RenderTurn::default());
        let _outer = turn.take(TurnClass::Background);
        let _inner = turn.take(TurnClass::Interactive);
    }
}
