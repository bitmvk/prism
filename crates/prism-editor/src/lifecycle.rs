use crate::media::MemoryWarnings;
use crate::needs::Needs;
use crate::tiles::{TileNamespace, TileRef};
use crate::{AppSpec, State, ToastKind};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT: Duration = Duration::from_secs(5);
pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE: Duration = Duration::from_millis(250);

pub(crate) fn app_with_lifecycle(spec: AppSpec<State>) -> rune::App<State> {
    rune::App::new(spec)
        .on_close(|s, _| s.put_on_disk_what_is_not_there_yet(LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT))
        .on_focus(follow_the_app_focus)
        .on_visibility(put_on_disk_once_the_app_is_stopped)
        .on_memory_warning(|s, _| {
            s.trim_what_can_be_rebuilt();
            false
        })
}

fn follow_the_app_focus(s: &mut State, focused: bool, _: &mut rune::Tx) {
    match focused {
        false => s.settle_and_put_on_disk_as_the_app_goes_to_the_background(),
        true => s.forget_the_memory_warnings_told_while_in_the_background(),
    }
}

pub(crate) fn trim_once_memory_ran_low(s: &mut State) -> Needs {
    let Some(told) = s.lib.media.memory_warnings().map(MemoryWarnings::told) else {
        return Needs::NOTHING;
    };
    if told != s.memory_warnings_seen {
        s.memory_warnings_seen = told;
        s.trim_what_can_be_rebuilt();
    }
    Needs::NOTHING
}

fn put_on_disk_once_the_app_is_stopped(s: &mut State, visible: bool, _: &mut rune::Tx) {
    if !visible {
        s.settle_and_put_on_disk_as_the_app_goes_to_the_background();
    }
}

impl State {
    pub(crate) fn trim_what_can_be_rebuilt(&mut self) {
        self.lib.trim_the_thumbnails_to_their_open_photo_budget();
        let on_screen: HashSet<TileRef> =
            [TileNamespace::Edited, TileNamespace::Original].into_iter().flat_map(|ns| self.on_screen_tiles(ns).protected).collect();
        self.session.rendered.tiles.drop_the_unprotected(&on_screen);
        self.ramps.forget_the_bakes();
    }

    fn forget_the_memory_warnings_told_while_in_the_background(&mut self) {
        if let Some(warnings) = self.lib.media.memory_warnings() {
            self.memory_warnings_seen = warnings.told();
        }
    }

    fn settle_and_put_on_disk_as_the_app_goes_to_the_background(&mut self) {
        crate::pending_guides::settle(self);
        self.put_on_disk_what_is_not_there_yet(LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE);
    }

    pub(crate) fn put_on_disk_what_is_not_there_yet(&mut self, at_most: Duration) {
        let deadline = Instant::now() + at_most;
        crate::library_ui::save_now(self);
        self.lib.put_the_read_aspects_on_disk(self.clock);
        self.lib.library.write_the_held_records_now();
        self.app_data.writer.retry_the_failed_writes_now();
        let library_written = self.lib.library.wait_until_written(deadline);
        let settings_written = self.app_data.writer.wait_until_written(deadline);
        crate::library_ui::land_writes(self, self.clock);
        for message in self.app_data.writer.land(self.clock).failed_for_the_first_time {
            self.toast_what_happened(message, ToastKind::Error);
        }
        let records = self.lib.library.records_not_on_disk_yet();
        let settings = self.app_data.writer.files_not_on_disk_yet();
        if !library_written || !settings_written || records > 0 || !settings.is_empty() {
            eprintln!(
                "prism: not on disk {at_most:?} after asking: {records} edit records, the settings files {settings:?}; the library writer {}, the settings writer {}",
                still_writing(library_written),
                still_writing(settings_written),
            );
        }
    }
}

fn still_writing(written: bool) -> &'static str {
    match written {
        true => "is idle",
        false => "is still writing",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ramp_bakes::Ramp;

    fn bake_a_ramp(s: &State) {
        s.ramps.get(Ramp::HueStrip, [64, 12], |w, h| {
            let px = rune::Pixels::new();
            px.set(w, h, vec![0; (w * h * 4) as usize]);
            px
        });
    }

    fn memory_runs_low(s: &State) {
        s.lib.media.memory_warnings().expect("the test media tells memory warnings").memory_ran_low();
    }

    #[test]
    fn a_memory_warning_trims_what_can_be_rebuilt_once_at_the_next_poll() {
        let mut s = State::with_media(None, crate::media::for_tests());
        bake_a_ramp(&s);
        memory_runs_low(&s);
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 0, "the ramp bakes are trimmed");
        bake_a_ramp(&s);
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 1, "one warning trims once");
    }

    #[test]
    fn a_memory_warning_told_while_in_the_background_is_forgotten_once_the_app_is_back() {
        let mut s = State::with_media(None, crate::media::for_tests());
        bake_a_ramp(&s);
        memory_runs_low(&s);
        follow_the_app_focus(&mut s, true, &mut rune::Tx::default());
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 1, "nothing the user came back to is trimmed");
    }
}
