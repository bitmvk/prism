use crate::jobs::{AppWake, Jobs};
use crate::library::{FailureCause, RETRY_A_FAILED_SAVE_AFTER_SECS};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const SETTINGS_WRITER_THREAD: &str = "prism-settings-writer";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum SettingsFile {
    Settings,
    ToolSources,
    Luts,
    Presets,
    #[cfg(test)]
    HeldByATest,
}

impl SettingsFile {
    fn failure_message(self, why: &str) -> String {
        match self {
            Self::Settings => format!("Couldn't save settings: {why}"),
            Self::ToolSources => format!("Couldn't save the tool sources: {why}"),
            Self::Luts => format!("Couldn't save the LUT list: {why}"),
            Self::Presets => format!("Couldn't save the preset list: {why}"),
            #[cfg(test)]
            Self::HeldByATest => format!("The test's held write failed: {why}"),
        }
    }
}

type Write = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

struct HeldWrite {
    seq: u64,
    write: Write,
}

struct FailedWrite {
    why: String,
    retry_at: Option<f64>,
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct WritesLanded {
    pub(crate) failed_for_the_first_time: Vec<String>,
    pub(crate) retry_after: Option<Duration>,
}

pub(crate) struct SettingsWriter {
    writer: Jobs<SettingsFile, u64>,
    not_on_disk_yet: HashMap<SettingsFile, HeldWrite>,
    next_seq: u64,
    failed: HashMap<SettingsFile, FailedWrite>,
}

impl SettingsWriter {
    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            writer: wake.pool(SETTINGS_WRITER_THREAD, 1),
            not_on_disk_yet: HashMap::new(),
            next_seq: 0,
            failed: HashMap::new(),
        }
    }

    pub(crate) fn write(
        &mut self,
        file: SettingsFile,
        write: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    ) {
        self.next_seq += 1;
        let held = HeldWrite {
            seq: self.next_seq,
            write: Arc::new(write),
        };
        queue(&self.writer, file, &held);
        self.not_on_disk_yet.insert(file, held);
    }

    pub(crate) fn owes_a_write(&self) -> bool {
        !self.not_on_disk_yet.is_empty() || self.writer.busy()
    }

    pub(crate) fn land(&mut self, clock: f64) -> WritesLanded {
        WritesLanded {
            failed_for_the_first_time: self.take_the_finished_writes(clock),
            retry_after: self.retry_the_writes_not_on_disk(clock),
        }
    }

    fn take_the_finished_writes(&mut self, clock: f64) -> Vec<String> {
        let mut failed_for_the_first_time = Vec::new();
        for (file, r) in self.writer.take_done() {
            match r {
                Ok(seq) => {
                    if self
                        .not_on_disk_yet
                        .get(&file)
                        .is_some_and(|h| h.seq == seq)
                    {
                        self.not_on_disk_yet.remove(&file);
                    }
                    if !self.not_on_disk_yet.contains_key(&file) {
                        self.failed.remove(&file);
                    }
                }
                Err(why) => {
                    let message = file.failure_message(&why);
                    if self.write_failed(file, why, clock) == FailureCause::New {
                        failed_for_the_first_time.push(message);
                    }
                }
            }
        }
        failed_for_the_first_time
    }

    fn write_failed(&mut self, file: SettingsFile, why: String, clock: f64) -> FailureCause {
        let cause = match self.failed.get(&file).is_some_and(|f| f.why == why) {
            true => FailureCause::AlreadyReported,
            false => FailureCause::New,
        };
        self.failed.insert(
            file,
            FailedWrite {
                why,
                retry_at: Some(clock + RETRY_A_FAILED_SAVE_AFTER_SECS),
            },
        );
        cause
    }

    fn retry_the_writes_not_on_disk(&mut self, clock: f64) -> Option<Duration> {
        let mut next_retry_in: Option<f64> = None;
        for (file, failed) in &mut self.failed {
            let Some(retry_at) = failed.retry_at else {
                continue;
            };
            if clock < retry_at {
                next_retry_in =
                    Some(next_retry_in.map_or(retry_at - clock, |n| n.min(retry_at - clock)));
                continue;
            }
            failed.retry_at = None;
            if let Some(held) = self.not_on_disk_yet.get(file) {
                queue(&self.writer, *file, held);
            }
        }
        next_retry_in.map(Duration::from_secs_f64)
    }

    pub(crate) fn wait_until_written(&self, deadline: Instant) -> bool {
        self.writer.wait_until_idle(deadline)
    }

    pub(crate) fn files_not_on_disk_yet(&self) -> Vec<SettingsFile> {
        self.not_on_disk_yet.keys().copied().collect()
    }

    pub(crate) fn retry_the_failed_writes_now(&mut self) {
        for (file, failed) in &mut self.failed {
            if failed.retry_at.take().is_some()
                && let Some(held) = self.not_on_disk_yet.get(file)
            {
                queue(&self.writer, *file, held);
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn hold_the_writer_until_dropped(&self) -> std::sync::mpsc::Sender<()> {
        let (release, held) = std::sync::mpsc::channel::<()>();
        self.writer.push_back(
            SettingsFile::HeldByATest,
            Box::new(move || {
                let _ = held.recv();
                Ok(0)
            }),
        );
        release
    }

    #[cfg(test)]
    pub(crate) fn flush(&mut self, clock: f64) -> Vec<String> {
        let landed = self
            .writer
            .wait_until_idle(Instant::now() + Duration::from_secs(2));
        assert!(landed, "settings writes never finished");
        self.take_the_finished_writes(clock)
    }
}

fn queue(writer: &Jobs<SettingsFile, u64>, file: SettingsFile, held: &HeldWrite) {
    let (seq, write) = (held.seq, held.write.clone());
    writer.push_back(
        file,
        Box::new(move || {
            crate::test_seam::note(crate::test_seam::Seen::SettingsFileWritten {
                file,
                on_the_writer_thread: std::thread::current().name() == Some(SETTINGS_WRITER_THREAD),
            });
            write().map(|()| seq)
        }),
    );
}

pub(crate) fn poll(s: &mut crate::State, clock: f64, tx: &mut rune::Tx) -> crate::needs::Needs {
    let landed = s.app_data.writer.land(clock);
    if let Some(wait) = landed.retry_after {
        tx.wake_after(wait);
    }
    let failed = !landed.failed_for_the_first_time.is_empty();
    for message in landed.failed_for_the_first_time {
        s.toast_what_happened(message, crate::ToastKind::Error);
    }
    crate::needs::Needs::rebuild_if(failed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::State;
    use crate::app_data::AppData;
    use crate::jobs::AppWake;
    use crate::test_seam::{self, Seen};

    fn app_dir(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "prism-settings-writer-{}-{name}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn settings_writes() -> Vec<bool> {
        [true, false]
            .into_iter()
            .flat_map(|on_the_writer_thread| {
                let seen = Seen::SettingsFileWritten {
                    file: SettingsFile::Settings,
                    on_the_writer_thread,
                };
                std::iter::repeat_n(on_the_writer_thread, test_seam::count(seen))
            })
            .collect()
    }

    fn toggle_keep_location(s: &mut State) {
        s.settings.keep_location = !s.settings.keep_location;
        crate::settings::save(s);
    }

    #[test]
    fn toggling_a_setting_writes_the_file_on_the_writer_thread_never_the_ui_thread() {
        let dir = app_dir("thread");
        let mut s = State::with_data_in(&dir);
        toggle_keep_location(&mut s);
        assert!(
            s.in_flight()
                .any(|f| f == crate::app_poll::InFlight::SettingsWrite),
            "an unsaved setting is owed work"
        );
        assert!(s.app_data.writer.flush(0.0).is_empty());
        assert_eq!(settings_writes(), [true]);
        assert!(!s.app_data.writer.owes_a_write());
        assert_eq!(s.data_on_disk().settings(), s.settings);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ten_changes_in_a_row_make_at_most_two_writes_and_the_last_one_is_kept() {
        let dir = app_dir("latest-wins");
        let mut s = State::with_data_in(&dir);
        let release = s.app_data.writer.hold_the_writer_until_dropped();
        for _ in 0..10 {
            toggle_keep_location(&mut s);
        }
        drop(release);
        assert!(s.app_data.writer.flush(0.0).is_empty());
        let writes = settings_writes().len();
        assert!((1..=2).contains(&writes), "{writes} writes for ten changes");
        assert_eq!(
            s.data_on_disk().settings().keep_location,
            s.settings.keep_location
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn a_write_that_fails_while(
        fails: &Arc<std::sync::atomic::AtomicBool>,
    ) -> impl Fn() -> Result<(), String> + Send + Sync + 'static {
        let fails = fails.clone();
        move || match fails.load(std::sync::atomic::Ordering::SeqCst) {
            true => Err("the disk is full".to_string()),
            false => Ok(()),
        }
    }

    #[test]
    fn each_settings_file_tells_its_own_failure_and_clears_it_when_its_own_file_lands() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let mut writer = SettingsWriter::new(&AppWake::default());
        let tool_sources_fail = Arc::new(AtomicBool::new(true));
        let settings_fail = Arc::new(AtomicBool::new(true));
        let told = |file: SettingsFile| vec![file.failure_message("the disk is full")];

        writer.write(
            SettingsFile::ToolSources,
            a_write_that_fails_while(&tool_sources_fail),
        );
        assert_eq!(writer.flush(0.0), told(SettingsFile::ToolSources));
        writer.write(
            SettingsFile::Settings,
            a_write_that_fails_while(&settings_fail),
        );
        assert_eq!(
            writer.flush(0.0),
            told(SettingsFile::Settings),
            "told while the tool sources fail for the same reason"
        );

        settings_fail.store(false, Ordering::SeqCst);
        writer.write(
            SettingsFile::Settings,
            a_write_that_fails_while(&settings_fail),
        );
        assert!(writer.flush(0.0).is_empty());
        settings_fail.store(true, Ordering::SeqCst);
        writer.write(
            SettingsFile::Settings,
            a_write_that_fails_while(&settings_fail),
        );
        writer.write(
            SettingsFile::ToolSources,
            a_write_that_fails_while(&tool_sources_fail),
        );
        assert_eq!(
            writer.flush(0.0),
            told(SettingsFile::Settings),
            "the settings failure cleared when its file landed; the tool sources one did not"
        );

        tool_sources_fail.store(false, Ordering::SeqCst);
        writer.write(
            SettingsFile::ToolSources,
            a_write_that_fails_while(&tool_sources_fail),
        );
        assert!(writer.flush(0.0).is_empty());
        tool_sources_fail.store(true, Ordering::SeqCst);
        writer.write(
            SettingsFile::ToolSources,
            a_write_that_fails_while(&tool_sources_fail),
        );
        assert_eq!(writer.flush(0.0), told(SettingsFile::ToolSources));
    }

    #[test]
    fn exit_retries_a_failed_write_on_the_writer_thread_never_its_own_and_gives_up_at_the_bound() {
        let dir = app_dir("exit");
        let mut s = State::with_data_in(&dir);
        let blocked = dir.join("settings.json");
        std::fs::create_dir_all(&blocked).unwrap();
        toggle_keep_location(&mut s);
        assert_eq!(s.app_data.writer.flush(0.0).len(), 1);
        std::fs::remove_dir(&blocked).unwrap();

        let release = s.app_data.writer.hold_the_writer_until_dropped();
        let bound = Duration::from_millis(30);
        let started = Instant::now();
        s.put_on_disk_what_is_not_there_yet(bound);
        assert!(
            started.elapsed() >= bound,
            "exit waited for the busy writer up to its bound"
        );
        assert_eq!(
            settings_writes(),
            [true],
            "the retry was not run on the exiting thread"
        );

        drop(release);
        assert!(s.app_data.writer.flush(0.0).is_empty());
        assert_eq!(
            settings_writes(),
            [true, true],
            "the retry ran on the writer thread"
        );
        assert_eq!(
            AppData::load(Some(&dir), &AppWake::default())
                .settings()
                .keep_location,
            s.settings.keep_location
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_failed_settings_write_is_told_once_and_retried_until_it_lands() {
        let dir = app_dir("retry");
        let mut s = State::with_data_in(&dir);
        let blocked = dir.join("settings.json");
        std::fs::create_dir_all(&blocked).unwrap();

        toggle_keep_location(&mut s);
        let told = s.app_data.writer.flush(0.0);
        assert_eq!(told.len(), 1, "{told:?}");
        assert!(told[0].starts_with("Couldn't save settings"), "{told:?}");
        toggle_keep_location(&mut s);
        toggle_keep_location(&mut s);
        assert!(
            s.app_data.writer.flush(1.0).is_empty(),
            "the same failure is told once"
        );
        assert!(
            s.app_data.writer.owes_a_write(),
            "the write is held until it lands"
        );

        std::fs::remove_dir(&blocked).unwrap();
        let early = s.app_data.writer.land(2.0);
        assert!(early.retry_after.is_some(), "the retry waits its turn");
        let due = 1.0 + RETRY_A_FAILED_SAVE_AFTER_SECS;
        assert_eq!(s.app_data.writer.land(due).retry_after, None);
        assert!(s.app_data.writer.flush(due).is_empty());
        assert!(!s.app_data.writer.owes_a_write());
        assert_eq!(
            s.data_on_disk().settings().keep_location,
            s.settings.keep_location
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
