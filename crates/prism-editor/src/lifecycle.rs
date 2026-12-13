use crate::{AppSpec, State, ToastKind};
use std::time::{Duration, Instant};

pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT: Duration = Duration::from_secs(5);
pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE: Duration = Duration::from_millis(250);

pub(crate) fn app_with_lifecycle(spec: AppSpec<State>) -> rune::App<State> {
    rune::App::new(spec)
        .on_close(|s, _| s.put_on_disk_what_is_not_there_yet(LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT))
        .on_focus(put_on_disk_once_the_app_is_paused)
        .on_visibility(put_on_disk_once_the_app_is_stopped)
}

fn put_on_disk_once_the_app_is_paused(s: &mut State, focused: bool, _: &mut rune::Tx) {
    if !focused {
        s.settle_and_put_on_disk_as_the_app_goes_to_the_background();
    }
}

fn put_on_disk_once_the_app_is_stopped(s: &mut State, visible: bool, _: &mut rune::Tx) {
    if !visible {
        s.settle_and_put_on_disk_as_the_app_goes_to_the_background();
    }
}

impl State {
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
