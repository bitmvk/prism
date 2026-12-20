use crate::layers::Avoid;
use crate::needs::Needs;
use crate::open::OpenStage;
use crate::spinner::Pace;
use crate::{Look, Scrim, State, modal_layers, takes_presses, tok};
use rune::{El, Tx, col, text};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const LOADER_SPINNER_WIDTH: f32 = 152.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PhotoLoaderKind {
    Opening,
    Closing,
}

impl PhotoLoaderKind {
    fn title(self) -> &'static str {
        match self {
            PhotoLoaderKind::Opening => "Opening photo",
            PhotoLoaderKind::Closing => "Closing photo",
        }
    }
}

struct ActiveLoader {
    kind: PhotoLoaderKind,
    started_at: f64,
    run_seed: u64,
    pace: Pace,
}

#[derive(Default)]
pub(crate) struct PhotoLoader {
    active: Option<ActiveLoader>,
    closing_done: Option<Arc<AtomicBool>>,
    next_seed: u64,
}

impl PhotoLoader {
    pub(crate) fn begin_opening(&mut self, clock: f64) {
        self.closing_done = None;
        self.start(PhotoLoaderKind::Opening, clock);
    }

    pub(crate) fn begin_closing(&mut self, clock: f64) -> Arc<AtomicBool> {
        let done = Arc::new(AtomicBool::new(false));
        self.closing_done = Some(Arc::clone(&done));
        self.start(PhotoLoaderKind::Closing, clock);
        done
    }

    pub(crate) fn closing_in_flight(&self) -> bool {
        self.closing_done
            .as_ref()
            .is_some_and(|done| !done.load(Ordering::Acquire))
    }

    fn start(&mut self, kind: PhotoLoaderKind, clock: f64) {
        if self.active.as_ref().is_some_and(|a| a.kind == kind) {
            return;
        }
        self.next_seed = self.next_seed.wrapping_add(1);
        self.active = Some(ActiveLoader {
            kind,
            started_at: clock,
            run_seed: self.next_seed,
            pace: Pace::stepped(),
        });
    }
}

fn opening_in_flight(s: &State) -> bool {
    s.open_in_flight()
        || (s.session.doc.rec().is_some()
            && s.session.shown.open_stage < OpenStage::Full
            && (s.session.shown.render_in_flight.is_some()
                || s.session.jobs.proxy_upgrade.in_flight()))
}

pub(crate) fn active_kind(s: &State) -> Option<PhotoLoaderKind> {
    if opening_in_flight(s) {
        Some(PhotoLoaderKind::Opening)
    } else if s.photo_loader.closing_in_flight() {
        Some(PhotoLoaderKind::Closing)
    } else {
        None
    }
}

pub(crate) fn is_blocking(s: &State) -> bool {
    active_kind(s).is_some()
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    let Some(kind) = active_kind(s) else {
        s.photo_loader.closing_done = None;
        return match s.photo_loader.active.take().is_some() {
            true => Needs::REBUILD,
            false => Needs::NOTHING,
        };
    };
    let started = s
        .photo_loader
        .active
        .as_ref()
        .is_none_or(|a| a.kind != kind);
    if started {
        s.photo_loader.start(kind, clock);
    }
    let active = s
        .photo_loader
        .active
        .as_mut()
        .expect("started above when missing");
    let elapsed = (clock - active.started_at).max(0.0);
    let advanced = active.pace.advance(true, elapsed, tx);
    match started || advanced {
        true => Needs::REBUILD,
        false => Needs::NOTHING,
    }
}

pub(crate) fn overlay(s: &State, avoid: Avoid) -> Vec<El> {
    let Some(kind) = active_kind(s) else {
        return Vec::new();
    };
    let (pace, run_seed) = match &s.photo_loader.active {
        Some(active) if active.kind == kind => (active.pace, active.run_seed),
        _ => (Pace::stepped(), s.photo_loader.next_seed),
    };
    let t = tok::theme(true);
    let look = Look::of(s);
    let card = takes_presses(col())
        .key(keys::DIALOG)
        .role("dialog")
        .label(kind.title())
        .w_full()
        .max_w(320.0)
        .padding(20.0)
        .gap(12.0)
        .items_center()
        .radius(if look.pointer() { 12.0 } else { 22.0 })
        .fill(t.card)
        .border(1.0, t.card_border)
        .box_shadow(crate::value_entry::dialog_shadow(look))
        .modal(true, |_: &mut State| {})
        .child(pace.spinner(keys::SPINNER, LOADER_SPINNER_WIDTH, run_seed))
        .child(
            text(kind.title())
                .key(keys::TITLE)
                .font(crate::value_entry::dialog_title_text(look))
                .color(t.text)
                .role("heading"),
        );
    modal_layers(look, keys::LAYER, Scrim::Dialog, card, avoid).into()
}

pub(crate) mod keys {
    pub(crate) const LAYER: &str = "photo-loader";
    pub(crate) const DIALOG: &str = "photo-loader-dialog";
    pub(crate) const SPINNER: &str = "photo-loader-spinner";
    pub(crate) const TITLE: &str = "photo-loader-title";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::spinner::SpinnerMode;

    #[test]
    fn photo_loader_uses_stepped_spinner_mode() {
        let mut loader = PhotoLoader::default();
        loader.begin_opening(0.0);
        let active = loader.active.as_ref().expect("opening loader is active");
        assert_eq!(active.kind, PhotoLoaderKind::Opening);
        assert_eq!(active.pace.mode(), SpinnerMode::Stepped);
    }

    #[test]
    fn closing_loader_clears_once_the_release_token_completes() {
        let mut loader = PhotoLoader::default();
        let done = loader.begin_closing(1.0);
        assert!(loader.closing_in_flight());
        done.store(true, Ordering::Release);
        assert!(!loader.closing_in_flight());
    }
}
