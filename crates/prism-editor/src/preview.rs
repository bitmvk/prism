use crate::CropView;
use crate::clock_debounce::ClockDebounce;
use crate::readback::ReadbacksWanted;
use crate::render::{Quality, SETTLE_MS};
use crate::state::EngineEpoch;
use prism_core::EditRecord;
use rune::Tx;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Ticket(pub(crate) u64);

#[derive(Clone, Default)]
pub(crate) struct Wanted(Arc<AtomicU64>);

impl Wanted {
    pub(crate) fn still(&self, ticket: Ticket) -> bool {
        self.0.load(Ordering::SeqCst) == ticket.0
    }

    #[cfg(test)]
    pub(crate) fn supersede_from_a_worker(&self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Ask {
    pub(crate) rec: Arc<EditRecord>,
    pub(crate) engine_epoch: EngineEpoch,
    pub(crate) crop_view: Option<CropView>,
    pub(crate) binned: bool,
    pub(crate) quality: Quality,
    pub(crate) readbacks: ReadbacksWanted,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Busy {
    pub(crate) zoomed: bool,
    pub(crate) fit_rendering: bool,
    pub(crate) live_tiles_rendering: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Route {
    Fit { slow_final: bool },
    Tiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Asking {
    AlreadyAsked { shown_final: bool },
    Deferred,
    Fit { ticket: Ticket, first: Quality },
    Tiles { ticket: Ticket },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Landing {
    pub(crate) ticket: Ticket,
    pub(crate) quality: Quality,
    pub(crate) usable: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct AtLanding {
    pub(crate) fit_rendering: bool,
    pub(crate) zoomed: bool,
    pub(crate) binned_frame: bool,
    pub(crate) binned_stage: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Landed {
    Stale,
    Answer {
        shown: bool,
        final_after_quick: bool,
        upgrade_the_proxy: bool,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Settle {
    NotDue,
    Stale,
    Settled,
}

pub(crate) struct Preview {
    wanted: Wanted,
    asked: Option<(Ticket, Ask)>,
    shown: (Ticket, Quality),
    shown_at: Option<EngineEpoch>,
    deferred: bool,
    settle: ClockDebounce<Ticket>,
}

impl Default for Preview {
    fn default() -> Self {
        Self {
            wanted: Wanted::default(),
            asked: None,
            shown: (Ticket::default(), Quality::Quick),
            shown_at: None,
            deferred: false,
            settle: ClockDebounce::after(Duration::from_millis(SETTLE_MS)),
        }
    }
}

impl Preview {
    pub(crate) fn current(&self) -> Ticket {
        Ticket(self.wanted.0.load(Ordering::SeqCst))
    }

    pub(crate) fn wanted(&self) -> Wanted {
        self.wanted.clone()
    }

    pub(crate) fn supersede(&mut self) -> Ticket {
        self.settle.cancel();
        self.deferred = false;
        Ticket(self.wanted.0.fetch_add(1, Ordering::SeqCst) + 1)
    }

    pub(crate) fn forget(&mut self) {
        self.asked = None;
        self.shown = (Ticket::default(), Quality::Quick);
        self.shown_at = None;
        self.deferred = false;
    }

    pub(crate) fn forget_the_ask(&mut self) {
        self.asked = None;
    }

    pub(crate) fn readbacks_the_current_final_ask_reads(&self) -> Option<ReadbacksWanted> {
        let current = self.current();
        match &self.asked {
            Some((ticket, ask)) if *ticket == current && ask.quality == Quality::Final => {
                Some(ask.readbacks)
            }
            _ => None,
        }
    }

    #[cfg(test)]
    pub(crate) fn asked(&self) -> Option<&Ask> {
        self.asked.as_ref().map(|(_, ask)| ask)
    }

    pub(crate) fn shows_a_final_of(&self, epoch: EngineEpoch) -> bool {
        self.shown.1 == Quality::Final && self.shown_at == Some(epoch)
    }

    pub(crate) fn has_deferred(&self) -> bool {
        self.deferred
    }

    pub(crate) fn ask(
        &mut self,
        ask: Ask,
        view_unchanged: bool,
        busy: Busy,
        route: impl FnOnce() -> Route,
    ) -> Asking {
        let current = self.current();
        let asked_now = self
            .asked
            .as_ref()
            .filter(|(t, _)| *t == current)
            .map(|(_, a)| a);
        let same_ask = asked_now.is_some_and(|a| {
            a.rec.draws_the_same_as(&ask.rec)
                && a.engine_epoch == ask.engine_epoch
                && a.crop_view == ask.crop_view
                && a.binned == ask.binned
                && a.quality >= ask.quality
                && a.readbacks.reads_at_least(ask.readbacks)
        });
        if view_unchanged
            && !busy.zoomed
            && (busy.fit_rendering || self.shown.0 == current)
            && same_ask
        {
            self.deferred = false;
            return Asking::AlreadyAsked {
                shown_final: self.shown == (current, Quality::Final),
            };
        }
        let live_fit_rendering = !busy.zoomed
            && busy.fit_rendering
            && asked_now
                .is_some_and(|a| a.quality == Quality::Interactive && a.crop_view == ask.crop_view);
        let live_tiles_rendering = busy.zoomed && busy.live_tiles_rendering;
        if ask.quality == Quality::Interactive && (live_fit_rendering || live_tiles_rendering) {
            self.deferred = true;
            return Asking::Deferred;
        }
        let ticket = self.supersede();
        match route() {
            Route::Tiles => Asking::Tiles { ticket },
            Route::Fit { slow_final } => {
                let first = match ask.quality == Quality::Final && slow_final {
                    true => Quality::Quick,
                    false => ask.quality,
                };
                self.asked = Some((ticket, ask));
                Asking::Fit { ticket, first }
            }
        }
    }

    pub(crate) fn ask_a_drag_base(&mut self, ask: Ask) -> Ticket {
        let ticket = self.supersede();
        self.asked = Some((ticket, ask));
        ticket
    }

    pub(crate) fn deferred_is_due(&self, fit_rendering: bool, live_tiles_rendering: bool) -> bool {
        self.deferred && !fit_rendering && !live_tiles_rendering
    }

    pub(crate) fn landed(
        &mut self,
        landing: Landing,
        at: AtLanding,
        behind_tiles: impl FnOnce() -> bool,
    ) -> Landed {
        let Landing {
            ticket,
            quality,
            usable,
        } = landing;
        if ticket != self.current() || (ticket, quality) <= self.shown || !usable {
            return Landed::Stale;
        }
        let shown = !behind_tiles();
        if shown {
            self.shown = (ticket, quality);
            self.shown_at = self
                .asked
                .as_ref()
                .filter(|(asked, _)| *asked == ticket)
                .map(|(_, ask)| ask.engine_epoch);
        }
        if quality == Quality::Interactive && !at.zoomed && !at.fit_rendering {
            self.settle.request(ticket);
        }
        Landed::Answer {
            shown,
            final_after_quick: quality == Quality::Quick && !at.fit_rendering,
            upgrade_the_proxy: quality == Quality::Final && at.binned_frame && at.binned_stage,
        }
    }

    pub(crate) fn settle_the_current_ask(&mut self) {
        let current = self.current();
        self.settle.request(current);
    }

    pub(crate) fn settle_is_pending(&self) -> bool {
        self.settle.is_pending()
    }

    pub(crate) fn take_settle(&mut self, clock: f64, tx: &mut Tx) -> Settle {
        match self.settle.take_due(clock, tx) {
            None => Settle::NotDue,
            Some(ticket) if ticket == self.current() => Settle::Settled,
            Some(_) => Settle::Stale,
        }
    }
}

#[cfg(test)]
mod tests;
