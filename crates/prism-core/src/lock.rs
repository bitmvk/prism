use crate::poison;
use std::cell::{Cell, RefCell};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

thread_local! {
    static LEAVES_HELD: Cell<usize> = const { Cell::new(0) };
    static TURNS_HELD: RefCell<Vec<*const RenderTurn>> = const { RefCell::new(Vec::new()) };
}

fn assert_no_leaf_held(taking: &str) {
    if cfg!(debug_assertions) {
        let held = LEAVES_HELD.with(Cell::get);
        assert_eq!(
            held, 0,
            "{taking} is taken while an engine leaf lock is held: leaf locks never nest"
        );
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
        let guard = poison::lock(&self.0);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct BackgroundWaiter {
    since: Instant,
    number: u64,
}

#[derive(Debug, Default)]
struct TurnState {
    taken: bool,
    interactive_waiting: usize,
    background_waiters: Vec<BackgroundWaiter>,
    background_waiters_numbered: u64,
    last_starved_turn: Option<Instant>,
}

pub(crate) const A_BACKGROUND_RENDER_WAITS_AT_MOST: Duration = Duration::from_millis(500);

impl TurnState {
    fn oldest_background_waiter(&self) -> Option<BackgroundWaiter> {
        self.background_waiters.iter().min().copied()
    }

    fn new_background_waiter(&mut self) -> BackgroundWaiter {
        let waiter = BackgroundWaiter {
            since: Instant::now(),
            number: self.background_waiters_numbered,
        };
        self.background_waiters_numbered += 1;
        self.background_waiters.push(waiter);
        waiter
    }

    fn starved_since(&self, waiting_since: Instant) -> bool {
        self.until_starved(waiting_since).is_zero()
    }

    fn until_starved(&self, waiting_since: Instant) -> Duration {
        let counted_from = self
            .last_starved_turn
            .map_or(waiting_since, |turn| turn.max(waiting_since));
        A_BACKGROUND_RENDER_WAITS_AT_MOST.saturating_sub(counted_from.elapsed())
    }

    fn wake_to_check_again_after(&self, waiter: Option<BackgroundWaiter>) -> Duration {
        waiter
            .map(|waiter| self.until_starved(waiter.since))
            .filter(|until| !until.is_zero())
            .unwrap_or(A_BACKGROUND_RENDER_WAITS_AT_MOST)
    }

    fn the_oldest_background_render_is_starved(&self) -> bool {
        self.oldest_background_waiter()
            .is_some_and(|oldest| self.starved_since(oldest.since))
    }

    fn free_for(&self, class: TurnClass, waiter: Option<BackgroundWaiter>) -> bool {
        !self.taken
            && match (class, waiter) {
                (TurnClass::Interactive, _) => !self.the_oldest_background_render_is_starved(),
                (TurnClass::Background, Some(waiter)) => {
                    self.interactive_waiting == 0 || self.is_the_starved_oldest(waiter)
                }
                (TurnClass::Background, None) => {
                    unreachable!("a waiting background render is numbered")
                }
            }
    }

    fn is_the_starved_oldest(&self, waiter: BackgroundWaiter) -> bool {
        self.oldest_background_waiter() == Some(waiter) && self.starved_since(waiter.since)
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
        let already_this_threads = TURNS_HELD.with_borrow(|held| held.contains(&Arc::as_ptr(self)));
        let guard = |held| TurnGuard {
            held,
            class,
            not_send: std::marker::PhantomData,
        };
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
        TURNS_HELD.with_borrow_mut(|held| held.push(Arc::as_ptr(self)));
        guard(Some(self.clone()))
    }

    pub(crate) fn is_taken_or_waited_for(&self) -> bool {
        let state = self.lock_state();
        state.taken || state.interactive_waiting > 0 || !state.background_waiters.is_empty()
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn interactive_waiting(&self) -> usize {
        self.lock_state().interactive_waiting
    }

    fn lock_state(&self) -> MutexGuard<'_, TurnState> {
        poison::lock(&self.state)
    }

    fn wait_until_free_for<'a>(
        &self,
        mut state: MutexGuard<'a, TurnState>,
        class: TurnClass,
    ) -> MutexGuard<'a, TurnState> {
        let waiter = (class == TurnClass::Background).then(|| state.new_background_waiter());
        while !state.free_for(class, waiter) {
            let wake_after = state.wake_to_check_again_after(waiter);
            state = poison::even_if_poisoned(self.given_back.wait_timeout(state, wake_after)).0;
        }
        if let Some(waiter) = waiter {
            if state.interactive_waiting > 0 {
                state.last_starved_turn = Some(Instant::now());
            }
            let waits = &mut state.background_waiters;
            let mine = waits
                .iter()
                .position(|w| *w == waiter)
                .expect("a waiting background render stays numbered until it takes the turn");
            waits.swap_remove(mine);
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
        let Some(turn) = self
            .held
            .as_ref()
            .filter(|_| self.class == TurnClass::Background)
        else {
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
        if let Some(turn) = &self.held {
            TURNS_HELD.with_borrow_mut(|held| held.retain(|t| *t != Arc::as_ptr(turn)));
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
    fn a_background_render_gets_the_turn_between_back_to_back_interactive_renders() {
        let turn = Arc::new(RenderTurn::default());
        let interactive_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let interactive = {
            let (turn, done) = (turn.clone(), interactive_done.clone());
            std::thread::spawn(move || {
                let until = Instant::now() + 6 * A_BACKGROUND_RENDER_WAITS_AT_MOST;
                const INTERACTIVE_THREADS_KEEPING_ONE_WAITING: usize = 2;
                std::thread::scope(|s| {
                    for _ in 0..INTERACTIVE_THREADS_KEEPING_ONE_WAITING {
                        s.spawn(|| {
                            while Instant::now() < until {
                                let _render = turn.take(TurnClass::Interactive);
                                std::thread::sleep(Duration::from_millis(5));
                            }
                        });
                    }
                });
                done.store(true, std::sync::atomic::Ordering::SeqCst);
            })
        };
        std::thread::sleep(Duration::from_millis(50));
        let asked = Instant::now();
        let _background = turn.take(TurnClass::Background);
        let waited = asked.elapsed();
        assert!(
            !interactive_done.load(std::sync::atomic::Ordering::SeqCst),
            "the background render got the turn while interactive renders kept coming"
        );
        assert!(
            waited < 2 * A_BACKGROUND_RENDER_WAITS_AT_MOST,
            "waited {waited:?}"
        );
        drop(_background);
        interactive.join().unwrap();
    }

    #[test]
    fn starved_background_workers_take_one_turn_each_while_interactive_renders_keep_flowing() {
        const BACKGROUND_WORKERS: usize = 6;
        const BACKGROUND_RENDER: Duration = Duration::from_millis(40);
        const INTERACTIVE_THREADS: usize = 2;
        const INTERACTIVE_RENDER: Duration = Duration::from_millis(5);
        const BETWEEN_INTERACTIVE_RENDERS: Duration = Duration::from_millis(5);
        const THE_BACKGROUND_TURN_RUNNING_WHEN_IT_ASKED_AND_ONE_STARVED_TURN: usize = 2;
        let turn = Arc::new(RenderTurn::default());
        let until = Instant::now() + 8 * A_BACKGROUND_RENDER_WAITS_AT_MOST;
        let background_turns: Vec<_> = (0..BACKGROUND_WORKERS)
            .map(|_| std::sync::atomic::AtomicUsize::new(0))
            .collect();
        let background_turns_begun = std::sync::atomic::AtomicUsize::new(0);
        let most_background_turns_one_interactive_render_waited_through =
            std::sync::atomic::AtomicUsize::new(0);
        let interactive_turns = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..INTERACTIVE_THREADS {
                s.spawn(|| {
                    while Instant::now() < until {
                        let begun_when_asked =
                            background_turns_begun.load(std::sync::atomic::Ordering::SeqCst);
                        let render = turn.take(TurnClass::Interactive);
                        let waited_through = background_turns_begun
                            .load(std::sync::atomic::Ordering::SeqCst)
                            - begun_when_asked;
                        most_background_turns_one_interactive_render_waited_through
                            .fetch_max(waited_through, std::sync::atomic::Ordering::SeqCst);
                        std::thread::sleep(INTERACTIVE_RENDER);
                        drop(render);
                        interactive_turns.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        std::thread::sleep(BETWEEN_INTERACTIVE_RENDERS);
                    }
                });
            }
            std::thread::sleep(Duration::from_millis(20));
            for done in &background_turns {
                let turn = turn.clone();
                let begun = &background_turns_begun;
                s.spawn(move || {
                    while Instant::now() < until {
                        let _render = turn.take(TurnClass::Background);
                        begun.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        std::thread::sleep(BACKGROUND_RENDER);
                        done.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    }
                });
            }
        });
        let most = most_background_turns_one_interactive_render_waited_through
            .load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            most <= THE_BACKGROUND_TURN_RUNNING_WHEN_IT_ASKED_AND_ONE_STARVED_TURN,
            "an interactive render waited through {most} background turns"
        );
        assert!(
            interactive_turns.load(std::sync::atomic::Ordering::SeqCst) > 100,
            "interactive renders kept flowing"
        );
        for (worker, done) in background_turns.iter().enumerate() {
            assert!(
                done.load(std::sync::atomic::Ordering::SeqCst) >= 1,
                "background worker {worker} was never served"
            );
        }
    }

    #[test]
    fn a_thread_takes_the_render_turn_again_without_waiting_for_itself() {
        let turn = Arc::new(RenderTurn::default());
        let _outer = turn.take(TurnClass::Background);
        let _inner = turn.take(TurnClass::Interactive);
    }

    #[test]
    fn a_thread_holding_one_engines_turn_still_takes_the_turn_of_another() {
        let (one, another) = (
            Arc::new(RenderTurn::default()),
            Arc::new(RenderTurn::default()),
        );
        let _of_one = one.take(TurnClass::Background);
        assert!(!another.is_taken_or_waited_for());
        let of_another = another.take(TurnClass::Background);
        assert!(another.is_taken_or_waited_for());
        drop(of_another);
        assert!(!another.is_taken_or_waited_for());
        assert!(one.is_taken_or_waited_for());
    }
}
