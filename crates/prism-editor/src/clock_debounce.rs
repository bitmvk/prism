use rune::Tx;
use std::time::Duration;

pub(crate) struct ClockDebounce<T> {
    wait: Duration,
    waiting: Waiting<T>,
}

enum Waiting<T> {
    Nothing,
    RequestedSinceThePoll(T),
    Until { due: f64, value: T },
}

impl<T> ClockDebounce<T> {
    pub(crate) const fn after(wait: Duration) -> Self {
        Self {
            wait,
            waiting: Waiting::Nothing,
        }
    }

    pub(crate) fn request(&mut self, value: T) {
        self.waiting = Waiting::RequestedSinceThePoll(value);
    }

    pub(crate) fn cancel(&mut self) {
        self.waiting = Waiting::Nothing;
    }

    pub(crate) fn pending(&self) -> Option<&T> {
        match &self.waiting {
            Waiting::Nothing => None,
            Waiting::RequestedSinceThePoll(value) | Waiting::Until { value, .. } => Some(value),
        }
    }

    pub(crate) fn is_pending(&self) -> bool {
        self.pending().is_some()
    }

    pub(crate) fn take_due(&mut self, clock: f64, tx: &mut Tx) -> Option<T> {
        self.waiting = match std::mem::replace(&mut self.waiting, Waiting::Nothing) {
            Waiting::Nothing => return None,
            Waiting::RequestedSinceThePoll(value) => Waiting::Until {
                due: clock + self.wait.as_secs_f64(),
                value,
            },
            Waiting::Until { due, value } if clock >= due => return Some(value),
            until => until,
        };
        if let Waiting::Until { due, .. } = self.waiting {
            tx.wake_after(Duration::from_secs_f64(due - clock));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WAIT: Duration = Duration::from_millis(250);

    fn polled(d: &mut ClockDebounce<u32>, clock: f64) -> Option<u32> {
        let mut rt = rune::Runtime::new((), |_, _| rune::el(), (10.0, 10.0), rune::Env::default());
        let mut out = None;
        rt.update(|_, tx| out = d.take_due(clock, tx));
        out
    }

    #[test]
    fn a_request_is_due_once_the_clock_has_passed_its_wait_from_the_poll_that_saw_it() {
        let mut d = ClockDebounce::after(WAIT);
        d.request(1);
        assert_eq!(
            polled(&mut d, 10.0),
            None,
            "the wait starts at the poll that sees the request"
        );
        assert_eq!(polled(&mut d, 10.2), None);
        assert!(d.is_pending());
        assert_eq!(polled(&mut d, 10.25), Some(1));
        assert!(!d.is_pending());
        assert_eq!(polled(&mut d, 11.0), None, "it is due once");
    }

    #[test]
    fn a_newer_request_restarts_the_wait_and_a_cancel_drops_it() {
        let mut d = ClockDebounce::after(WAIT);
        d.request(1);
        assert_eq!(polled(&mut d, 0.0), None);
        d.request(2);
        assert_eq!(polled(&mut d, 0.2), None);
        assert_eq!(
            polled(&mut d, 0.3),
            None,
            "the newer request waits from the poll that saw it"
        );
        assert_eq!(polled(&mut d, 0.45), Some(2));
        d.request(3);
        d.cancel();
        assert!(!d.is_pending());
        assert_eq!(polled(&mut d, 5.0), None);
    }
}
