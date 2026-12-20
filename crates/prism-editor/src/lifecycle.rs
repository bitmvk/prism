use crate::media::MemoryWarnings;
use crate::needs::Needs;
use crate::tiles::{TileNamespace, TileRef};
use crate::{State, ToastKind};
use std::collections::HashSet;
use std::time::{Duration, Instant};

pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT: Duration = Duration::from_secs(5);
pub(crate) const LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE: Duration = Duration::from_millis(250);

pub(crate) fn follow_the_app_lifecycle(app: rune::App<State>) -> rune::App<State> {
    app.on_close(|s, _| s.put_on_disk_and_clean_up_before_exit())
        .on_focus(follow_the_app_focus)
        .on_visibility(|s, visible, _| follow_the_app_visibility(s, visible))
        .on_memory_warning(|s, _| {
            s.trim_what_can_be_rebuilt();
            false
        })
}

fn follow_the_app_focus(s: &mut State, focused: bool, _: &mut rune::Tx) {
    if !focused {
        s.settle_and_put_on_disk_as_the_app_goes_to_the_background();
    }
}

pub(crate) struct MemoryWarningAnswers {
    answered_up_to: u64,
    app_is_visible: bool,
}

impl Default for MemoryWarningAnswers {
    fn default() -> Self {
        Self {
            answered_up_to: 0,
            app_is_visible: true,
        }
    }
}

impl MemoryWarningAnswers {
    fn a_trim_is_owed(&mut self, told: u64) -> bool {
        let unanswered = told != self.answered_up_to;
        self.answered_up_to = told;
        unanswered && self.app_is_visible
    }

    fn the_app_became(&mut self, visible: bool, told: u64) {
        self.app_is_visible = visible;
        self.answered_up_to = told;
    }
}

fn memory_warnings_told(s: &State) -> Option<u64> {
    s.lib.media.memory_warnings().map(MemoryWarnings::told)
}

pub(crate) fn trim_once_memory_ran_low(s: &mut State) -> Needs {
    let Some(told) = memory_warnings_told(s) else {
        return Needs::NOTHING;
    };
    if s.memory_warning_answers.a_trim_is_owed(told) {
        s.trim_what_can_be_rebuilt();
    }
    Needs::NOTHING
}

pub(crate) fn follow_the_app_visibility(s: &mut State, visible: bool) {
    crate::diag::log(format!("visibility visible={visible}"));
    if let Some(told) = memory_warnings_told(s) {
        s.memory_warning_answers.the_app_became(visible, told);
    }
    if !visible {
        s.settle_and_put_on_disk_as_the_app_goes_to_the_background();
        s.trim_what_can_be_rebuilt();
    }
}

impl State {
    pub(crate) fn trim_what_can_be_rebuilt(&mut self) {
        let release = self.take_what_can_be_rebuilt();
        release();
    }

    pub(crate) fn trim_what_can_be_rebuilt_off_the_ui_thread(&mut self) {
        let release = self.take_what_can_be_rebuilt();
        self.released.release_later(Box::new(release));
    }

    #[must_use = "what was taken is released by the call this returns"]
    fn take_what_can_be_rebuilt(&mut self) -> impl FnOnce() + Send + 'static {
        crate::diag::log("trim_what_can_be_rebuilt");
        self.lib.trim_the_thumbnails_to_their_open_photo_budget();
        let on_screen: HashSet<TileRef> = [TileNamespace::Edited, TileNamespace::Original]
            .into_iter()
            .flat_map(|ns| self.on_screen_tiles(ns).protected)
            .collect();
        let tiles = self.session.rendered.tiles.take_the_unprotected(&on_screen);
        let engine = self.engine.cloned();
        self.ramps.forget_the_bakes();
        let models = (self.ai.store.clone()).filter(|_| self.bakes.running.is_empty());
        move || {
            drop(tiles);
            if let Some(engine) = engine {
                engine.trim_caches();
            }
            if let Some(models) = models {
                models.close_the_kept_sessions();
            }
        }
    }

    fn settle_and_put_on_disk_as_the_app_goes_to_the_background(&mut self) {
        crate::pending_guides::settle(self);
        self.put_on_disk_what_is_not_there_yet(LONGEST_WAIT_FOR_THE_WRITES_ON_PAUSE);
    }

    pub(crate) fn put_on_disk_and_clean_up_before_exit(&mut self) {
        let deadline = Instant::now() + LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT;
        crate::pending_guides::settle(self);
        self.put_on_disk_what_is_not_there_yet(LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT);
        if !self.lib.library.wait_until_cleaned_up(deadline) {
            eprintln!(
                "prism: the library's cleanup is still running {LONGEST_WAIT_FOR_THE_WRITES_ON_EXIT:?} after exit asked; the files it had yet to delete stay"
            );
        }
        crate::diag::wait_for_the_lines_logged_so_far();
    }

    pub(crate) fn put_on_disk_what_is_not_there_yet(&mut self, at_most: Duration) {
        let deadline = Instant::now() + at_most;
        crate::library_ui::land_what_finished_but_was_not_taken(self);
        crate::library_ui::save_now(self);
        crate::library_ui::keep_the_open_photos_preview_as_its_thumb(self);
        self.lib.put_the_read_aspects_on_disk(self.clock);
        self.lib.library.write_the_held_records_now();
        self.app_data.writer.retry_the_failed_writes_now();
        let library_written = self.lib.library.wait_until_written(deadline);
        let settings_written = self.app_data.writer.wait_until_written(deadline);
        crate::library_ui::land_writes(self, self.clock);
        for message in self
            .app_data
            .writer
            .land(self.clock)
            .failed_for_the_first_time
        {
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
        s.lib
            .media
            .memory_warnings()
            .expect("the test media tells memory warnings")
            .memory_ran_low();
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
    fn a_memory_warning_told_while_the_app_is_stopped_is_not_acted_on_when_it_comes_back() {
        let mut s = State::with_media(None, crate::media::for_tests());
        follow_the_app_visibility(&mut s, false);
        memory_runs_low(&s);
        trim_once_memory_ran_low(&mut s);
        memory_runs_low(&s);
        follow_the_app_visibility(&mut s, true);
        bake_a_ramp(&s);
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 1, "what the return rebuilt is kept");
    }

    #[test]
    fn a_memory_warning_told_while_the_app_is_visible_still_trims_once_after_a_stop_and_return() {
        let mut s = State::with_media(None, crate::media::for_tests());
        follow_the_app_visibility(&mut s, false);
        follow_the_app_visibility(&mut s, true);
        bake_a_ramp(&s);
        memory_runs_low(&s);
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 0, "the warning told while visible trims");
        bake_a_ramp(&s);
        trim_once_memory_ran_low(&mut s);
        assert_eq!(s.ramps.len(), 1, "and trims once");
    }

    #[test]
    fn trimming_drops_staged_tiles_and_releases_engine_caches() {
        use prism_core::edit::SourceId;
        use prism_core::io::{SourceImage, SourcePixels};
        use prism_core::{Primaries, Size};
        let mut s = State::with_media(None, crate::media::for_tests());
        s.engine
            .put(crate::render::make_engine(prism_core::testing::gpu()).expect("GPU"));
        let eng = s.engine.cloned().expect("engine");
        let (w, h) = (800u32, 600u32);
        let (_source, rec) = eng
            .add_source(SourceImage::new(
                SourceId("trim-cache".into()),
                7,
                Size::new(w, h),
                Primaries::REC709,
                SourcePixels::Rgb(vec![[0.5, 0.5, 0.5, 1.0]; (w * h) as usize]),
            ))
            .expect("source");
        let preview = crate::render::render_preview(
            &eng,
            &std::sync::Arc::new(rec),
            1,
            crate::render::Quality::Final,
            None,
            crate::document::DrawnVersion::next(),
        )
        .expect("preview");
        assert_ne!(preview.image.size(), (0, 0));
        assert!(eng.cache_bytes() > 0, "the render fills the engine caches");

        let rev = crate::document::DrawnVersion::next();
        let gpu = prism_core::testing::gpu();
        let slots: Vec<TileRef> = [TileNamespace::Edited, TileNamespace::Original]
            .into_iter()
            .map(|namespace| TileRef {
                namespace,
                crop: None,
                frame_px: crate::geometry::ImageSize::new(1024, 768),
                level: 0,
                tx: 0,
                ty: 0,
            })
            .collect();
        for &slot in &slots {
            s.session.rendered.tiles.stage(
                slot,
                crate::tiles::StagedTile {
                    edit_rev: rev,
                    image: crate::gpu_image::GpuImage::upload(&gpu, 4, 4, &[200u8; 64]),
                    uv: crate::geometry::UvRect::new(0.0, 0.0, 0.25, 0.25),
                    from_a_final_pass: true,
                },
            );
            assert!(s.session.rendered.tiles.has_staged_or_committed(&slot, rev));
        }

        s.trim_what_can_be_rebuilt();

        for slot in slots {
            assert!(
                !s.session.rendered.tiles.has_staged_or_committed(&slot, rev),
                "a staged tile is rebuilt once needed"
            );
        }
        assert_eq!(eng.cache_bytes(), 0, "the engine caches are released");
    }
}
