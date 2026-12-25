use crate::layers::Avoid;
use crate::needs::Needs;
use crate::open::OpenStage;
use crate::spinner::Pace;
use crate::{Look, Scrim, State, modal_layers, takes_presses, tok};
use rune::{El, Tx, col, text};

const LOADER_SPINNER_WIDTH: f32 = 152.0;

const LOADER_TITLE: &str = "Opening photo";

struct ActiveLoader {
    started_at: f64,
    run_seed: u64,
    pace: Pace,
}

#[derive(Default)]
pub(crate) struct PhotoLoader {
    active: Option<ActiveLoader>,
    next_seed: u64,
}

impl PhotoLoader {
    pub(crate) fn begin_opening(&mut self, clock: f64) {
        if self.active.is_some() {
            return;
        }
        self.next_seed = self.next_seed.wrapping_add(1);
        self.active = Some(ActiveLoader {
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
            && (s.the_fit_of_the_current_ask_is_rendering()
                || s.session.jobs.proxy_upgrade.in_flight()))
}

pub(crate) fn is_blocking(s: &State) -> bool {
    opening_in_flight(s)
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> Needs {
    if !is_blocking(s) {
        return match s.photo_loader.active.take().is_some() {
            true => Needs::REBUILD,
            false => Needs::NOTHING,
        };
    }
    let started = s.photo_loader.active.is_none();
    s.photo_loader.begin_opening(clock);
    let active = s
        .photo_loader
        .active
        .as_mut()
        .expect("begun above when missing");
    let elapsed = (clock - active.started_at).max(0.0);
    let advanced = active.pace.advance(true, elapsed, tx);
    match started || advanced {
        true => Needs::REBUILD,
        false => Needs::NOTHING,
    }
}

pub(crate) fn overlay(s: &State, avoid: Avoid) -> Vec<El> {
    if !is_blocking(s) {
        return Vec::new();
    }
    let (pace, run_seed) = match &s.photo_loader.active {
        Some(active) => (active.pace, active.run_seed),
        None => (Pace::stepped(), s.photo_loader.next_seed),
    };
    let t = tok::theme(true);
    let look = Look::of(s);
    let card = takes_presses(col())
        .key(keys::DIALOG)
        .role("dialog")
        .label(LOADER_TITLE)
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
            text(LOADER_TITLE)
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
        assert_eq!(active.pace.mode(), SpinnerMode::Stepped);
    }
}
