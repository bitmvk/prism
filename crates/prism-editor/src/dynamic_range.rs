use crate::State;
use prism_core::{DynamicRange, EditRecord, OutputTarget, TimesSdrWhite};
use rune::EdrHeadroom;
use std::sync::Arc;

pub(crate) const THE_WINDOW_HOLDS_HDR: bool = cfg!(any(target_os = "macos", target_os = "ios"));

const PEAK_WHILE_THE_SCREEN_STILL_BRIGHTENS: f32 = 2.0;
const PEAKS_PER_STOP: f32 = 3.0;

#[derive(Default)]
pub(crate) struct Screen {
    hdr_peak: Option<TimesSdrWhite>,
}

pub(crate) fn of_the_photo(s: &State) -> DynamicRange {
    (s.session.doc.rec()).map_or(DynamicRange::Sdr, EditRecord::dynamic_range)
}

pub(crate) fn set(s: &mut State, range: DynamicRange) {
    s.apply_outside_undo_rendering_only_what_it_redrew(|rec| rec.set_dynamic_range(range));
}

pub(crate) fn the_screen_shows_hdr(s: &State) -> bool {
    s.screen.hdr_peak.is_some()
}

pub(crate) fn follow_the_screen(s: &mut State, headroom: EdrHeadroom) -> bool {
    let peak = hdr_peak_of(headroom);
    if s.screen.hdr_peak == peak {
        return false;
    }
    s.screen.hdr_peak = peak;
    if of_the_photo(s) == DynamicRange::Hdr {
        s.session.doc.redraw();
        s.render_document();
    }
    true
}

fn hdr_peak_of(headroom: EdrHeadroom) -> Option<TimesSdrWhite> {
    let brightest_in_a_file = TimesSdrWhite::IN_AN_HDR_FILE.get();
    let shown_soon = (headroom.potential).min(PEAK_WHILE_THE_SCREEN_STILL_BRIGHTENS);
    let peak = headroom.current.max(shown_soon).min(brightest_in_a_file);
    let whole_steps = (peak.log2() * PEAKS_PER_STOP).floor();
    (whole_steps >= 1.0).then(|| TimesSdrWhite::new((whole_steps / PEAKS_PER_STOP).exp2()))
}

impl State {
    pub(crate) fn drawn_for_this_screen(&self, mut rec: Arc<EditRecord>) -> Arc<EditRecord> {
        if let (DynamicRange::Hdr, Some(peak), Some(eng)) =
            (rec.dynamic_range(), self.screen.hdr_peak, self.engine.get())
        {
            Arc::make_mut(&mut rec).edit(eng.registry(), |rec| {
                rec.set_output(OutputTarget::of_an_hdr_screen(peak));
            });
        }
        rec
    }
}

#[cfg(test)]
pub(crate) mod tests;
