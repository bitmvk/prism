use crate::open::OpenStage;
use crate::render::Quality;
use crate::session::document::DrawnVersion;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Seen {
    FitApplied {
        generation: u64,
        quality: Quality,
        long_edge: u32,
    },
    TilesApplied {
        version: DrawnVersion,
        level: u8,
        quality: Quality,
        coarse: bool,
    },
    OpenStage(OpenStage),
    CurveHistogramRequested,
    CurveHistogramRendered,
    TileBatchSubmitted {
        level: u8,
        tiles_on_screen: u32,
    },
    TileBatchRendered {
        visible: bool,
    },
    EyedropperPreviewStarted,
    ThreadSpawned(&'static str),
    TileNamespaceCleared,
    TileWorkCancelled,
    CropsSubmitted,
    PreviewLookPublished,
    LookOfTheZoomedPhotoPublished,
    ReadBack {
        width: u32,
        height: u32,
    },
    PhotoBufferMade,
    PhotoUniformsWritten,
    ThumbnailEntryTouched,
    LibraryShownComputed,
    DeskReadingCounted,
    DeskCountsComputed,
    TagsOnTheTargetsCounted,
    PhoneBandsLaidOut,
    DeskRowsLaidOut,
    LibraryMediaUseComputed,
    LibrarySaveQueued,
    ThumbFolderScanned,
    SettingsFileWritten {
        file: crate::settings_writer::SettingsFile,
        on_the_writer_thread: bool,
    },
    MaskNamesComputed,
    HistoryLabelsListed,
    DeskHistogramShaped,
    RampBaked,
    ViewBuilt,
    EmbeddedPreviewDecoded,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum At {
    ThumbnailDevelopStarted,
    ExportCheckStarted,
    PhotoReleaseStarted,
    PastedThumbRefreshStarted,
    PasteJobStarted,
    FileDecodeStarting,
    DecodeWaitsForEarlierReleases,
    PreviewRendered,
    TileBatchStarted,
    TileBatchAbandoned,
    BatchJobQueued,
    EmbeddedPreviewStarted,
    EmbeddedPreviewFinished,
    FullOpenDecodeStarting,
    AnEditFileChanged,
    AnotherWindowUsesTheMasks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Hold {
    TheFullProxyUpgrade,
}

#[cfg(not(test))]
pub(crate) fn note(_: Seen) {}

#[cfg(not(test))]
pub(crate) fn note_a_file_in_memory(_: &std::sync::Arc<Vec<u8>>) {}

#[cfg(not(test))]
pub(crate) fn held(_: Hold) -> bool {
    false
}

#[cfg(not(test))]
pub(crate) fn reached(_: At) {}

fn system_clock_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

#[cfg(not(test))]
pub(crate) fn wall_clock_secs() -> i64 {
    system_clock_secs()
}

#[cfg(not(test))]
pub(crate) fn carried<I, T>(
    work: impl FnOnce(I) -> T + Send + 'static,
) -> impl FnOnce(I) -> T + Send + 'static {
    work
}

#[cfg(not(test))]
pub(crate) fn spawn(
    name: &'static str,
    work: impl FnOnce() + Send + 'static,
) -> std::io::Result<()> {
    note(Seen::ThreadSpawned(name));
    std::thread::Builder::new()
        .name(name.into())
        .spawn(work)
        .map(drop)
}

#[cfg(test)]
pub(crate) use seam::*;

#[cfg(test)]
mod seam {
    use super::{At, Hold, Seen};
    use crate::open::OpenStage;
    use crate::render::Quality;
    use crate::session::document::DrawnVersion;
    use std::cell::RefCell;
    use std::collections::{HashMap, HashSet};
    use std::sync::{Arc, Mutex, Weak};

    type Hook = Arc<dyn Fn() + Send + Sync>;

    #[derive(Default)]
    struct Seam {
        seen: Vec<Seen>,
        held: HashSet<Hold>,
        hooks: HashMap<At, Hook>,
        wall_clock_secs: Option<i64>,
        files: Vec<Weak<Vec<u8>>>,
    }

    thread_local! {
        static THIS_TESTS_SEAM: RefCell<Arc<Mutex<Seam>>> = RefCell::default();
    }

    fn with_seam<T>(f: impl FnOnce(&mut Seam) -> T) -> T {
        THIS_TESTS_SEAM.with(|seam| f(&mut seam.borrow().lock().unwrap()))
    }

    pub(crate) fn note(seen: Seen) {
        with_seam(|seam| seam.seen.push(seen));
    }

    pub(crate) fn note_a_file_in_memory(file: &Arc<Vec<u8>>) {
        with_seam(|seam| seam.files.push(Arc::downgrade(file)));
    }

    pub(crate) fn files_in_memory() -> usize {
        with_seam(|seam| seam.files.iter().filter(|f| f.strong_count() > 0).count())
    }

    pub(crate) fn held(hold: Hold) -> bool {
        with_seam(|seam| seam.held.contains(&hold))
    }

    pub(crate) fn wall_clock_secs() -> i64 {
        with_seam(|seam| seam.wall_clock_secs).unwrap_or_else(super::system_clock_secs)
    }

    pub(crate) fn set_wall_clock_secs(secs: i64) {
        with_seam(|seam| seam.wall_clock_secs = Some(secs));
    }

    pub(crate) fn reached(at: At) {
        if let Some(hook) = with_seam(|seam| seam.hooks.get(&at).cloned()) {
            hook();
        }
    }

    pub(crate) fn spawn(
        name: &'static str,
        work: impl FnOnce() + Send + 'static,
    ) -> std::io::Result<()> {
        note(Seen::ThreadSpawned(name));
        let seam = THIS_TESTS_SEAM.with(|seam| seam.borrow().clone());
        let work = move || {
            THIS_TESTS_SEAM.with(|this| *this.borrow_mut() = seam);
            work();
        };
        std::thread::Builder::new()
            .name(name.into())
            .spawn(work)
            .map(drop)
    }

    pub(crate) fn carried<I, T>(
        work: impl FnOnce(I) -> T + Send + 'static,
    ) -> impl FnOnce(I) -> T + Send + 'static {
        let seam = THIS_TESTS_SEAM.with(|seam| seam.borrow().clone());
        move |input| {
            let workers_own =
                THIS_TESTS_SEAM.with(|this| std::mem::replace(&mut *this.borrow_mut(), seam));
            let out = work(input);
            THIS_TESTS_SEAM.with(|this| *this.borrow_mut() = workers_own);
            out
        }
    }

    pub(crate) fn hold(hold: Hold, held: bool) {
        with_seam(|seam| match held {
            true => seam.held.insert(hold),
            false => seam.held.remove(&hold),
        });
    }

    pub(crate) fn on(at: At, hook: impl Fn() + Send + Sync + 'static) {
        with_seam(|seam| seam.hooks.insert(at, Arc::new(hook)));
    }

    pub(crate) fn readbacks() -> Vec<(u32, u32)> {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::ReadBack { width, height } => Some((width, height)),
                    _ => None,
                })
                .collect()
        })
    }

    pub(crate) fn count(what: Seen) -> usize {
        with_seam(|seam| seam.seen.iter().filter(|s| **s == what).count())
    }

    pub(crate) fn fits_applied() -> Vec<(u64, Quality, u32)> {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::FitApplied {
                        generation,
                        quality,
                        long_edge,
                    } => Some((generation, quality, long_edge)),
                    _ => None,
                })
                .collect()
        })
    }

    pub(crate) fn tiles_applied() -> Vec<(DrawnVersion, u8, Quality, bool)> {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::TilesApplied {
                        version,
                        level,
                        quality,
                        coarse,
                    } => Some((version, level, quality, coarse)),
                    _ => None,
                })
                .collect()
        })
    }

    pub(crate) fn open_stages() -> Vec<OpenStage> {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::OpenStage(stage) => Some(stage),
                    _ => None,
                })
                .collect()
        })
    }

    pub(crate) fn tile_batches_submitted() -> u64 {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter(|s| matches!(s, Seen::TileBatchSubmitted { .. }))
                .count() as u64
        })
    }

    pub(crate) fn highest_tile_level_submitted() -> Option<u8> {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::TileBatchSubmitted { level, .. } => Some(level),
                    _ => None,
                })
                .max()
        })
    }

    pub(crate) fn tiles_on_screen_submitted_at(asked_level: u8) -> u32 {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter_map(|s| match *s {
                    Seen::TileBatchSubmitted {
                        level,
                        tiles_on_screen,
                    } if level == asked_level => Some(tiles_on_screen),
                    _ => None,
                })
                .sum()
        })
    }

    pub(crate) fn tile_batches_rendered() -> u64 {
        with_seam(|seam| {
            seam.seen
                .iter()
                .filter(|s| matches!(s, Seen::TileBatchRendered { .. }))
                .count() as u64
        })
    }

    pub(crate) fn visible_tile_batches_rendered() -> u64 {
        count(Seen::TileBatchRendered { visible: true }) as u64
    }

    pub(crate) fn forget(what: impl Fn(&Seen) -> bool) {
        with_seam(|seam| seam.seen.retain(|s| !what(s)));
    }
}
