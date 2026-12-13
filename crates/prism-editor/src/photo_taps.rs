use crate::geometry::StagePt;
use std::time::Duration;

pub(crate) const DOUBLE_TAP_WINDOW_SECS: f64 = 0.42;

pub(crate) const DOUBLE_TAP_SLOP_PT: f32 = 64.0;

const A_DUE_TOGGLE_WAKES_AFTER_THE_WINDOW_BY_SECS: f64 = 0.02;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PhotoTap {
    pub(crate) at_secs: f64,
    pub(crate) stage_pt: StagePt,
    pub(crate) closed_panel: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum ChromeToggle {
    #[default]
    NotAsked,
    DueOnceNoSecondTapCame {
        tapped_at: f64,
    },
}

#[derive(Default)]
pub(crate) struct Taps {
    last: Option<PhotoTap>,
    chrome_toggle: ChromeToggle,
}

impl Taps {
    pub(crate) fn forget(&mut self) {
        *self = Self::default();
    }

    pub(crate) fn forget_the_last_tap(&mut self) {
        self.last = None;
    }

    pub(crate) fn cancel_the_chrome_toggle(&mut self) {
        self.chrome_toggle = ChromeToggle::NotAsked;
    }

    pub(crate) fn pressed_for_a_second_tap(
        &mut self,
        now: f64,
        at: StagePt,
        on_photo: impl FnOnce() -> bool,
    ) -> bool {
        self.cancel_the_chrome_toggle();
        let second = self.last.is_some_and(|last| {
            (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&(now - last.at_secs))
                && (at - last.stage_pt).length() <= DOUBLE_TAP_SLOP_PT
                && (last.closed_panel || on_photo())
        });
        if second {
            self.last = None;
        }
        second
    }

    pub(crate) fn tap_closed_a_panel(&mut self, on_the_photo: Option<PhotoTap>) {
        self.cancel_the_chrome_toggle();
        self.last = on_the_photo;
    }

    #[must_use = "the caller wakes the app when the chrome toggle comes due"]
    pub(crate) fn released(
        &mut self,
        tap_on_the_photo: Option<PhotoTap>,
        toggles_the_chrome_at: Option<f64>,
    ) -> Option<Duration> {
        self.last = tap_on_the_photo;
        self.chrome_toggle = match toggles_the_chrome_at {
            Some(tapped_at) => ChromeToggle::DueOnceNoSecondTapCame { tapped_at },
            None => ChromeToggle::NotAsked,
        };
        toggles_the_chrome_at.map(|_| {
            Duration::from_secs_f64(
                DOUBLE_TAP_WINDOW_SECS + A_DUE_TOGGLE_WAKES_AFTER_THE_WINDOW_BY_SECS,
            )
        })
    }

    pub(crate) fn take_a_due_chrome_toggle(&mut self, clock: f64) -> bool {
        let due = matches!(self.chrome_toggle, ChromeToggle::DueOnceNoSecondTapCame { tapped_at } if clock - tapped_at > DOUBLE_TAP_WINDOW_SECS);
        if due {
            self.cancel_the_chrome_toggle();
        }
        due
    }

    pub(crate) fn chrome_toggle_asked(&self) -> bool {
        self.chrome_toggle != ChromeToggle::NotAsked
    }

    #[cfg(test)]
    pub(crate) fn last_tap(&self) -> Option<PhotoTap> {
        self.last
    }
}

#[cfg(test)]
mod tests;
