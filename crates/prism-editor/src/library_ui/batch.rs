use super::*;
use crate::library::{DevelopedWith, ThumbWriter};
use prism_core::DynamicRange;

pub(super) const BATCH_FAILURES_NAMED: usize = 3;
const PASTES_AT_ONCE: usize = 1;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatchKind {
    Export,
    Paste,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotStarted {
    StoppedBeforeItsTurn,
    TheGpuCannotStart,
}

impl NotStarted {
    fn phrase(self, n: usize) -> String {
        match self {
            Self::StoppedBeforeItsTurn => format!("{n} skipped"),
            Self::TheGpuCannotStart => format!("{n} skipped because the GPU is unavailable"),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Run {
    Going,
    StopPressed,
}

pub(crate) const A_BATCH_WAITS_FOR_THE_GPU_AT_MOST: Duration = Duration::from_secs(30);
pub(crate) const LONGEST_POLL_GAP_COUNTED: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct GpuWait {
    waited_secs: f64,
    last_poll: f64,
}

impl GpuWait {
    fn begins(clock: f64) -> Self {
        Self {
            waited_secs: 0.0,
            last_poll: clock,
        }
    }

    fn polled(&mut self, clock: f64) {
        let gap = (clock - self.last_poll).clamp(0.0, LONGEST_POLL_GAP_COUNTED.as_secs_f64());
        self.waited_secs += gap;
        self.last_poll = clock;
    }

    fn left(self) -> Duration {
        A_BATCH_WAITS_FOR_THE_GPU_AT_MOST.saturating_sub(Duration::from_secs_f64(self.waited_secs))
    }

    fn next_poll_in(self) -> Option<Duration> {
        let left = self.left();
        (!left.is_zero()).then(|| left.min(LONGEST_POLL_GAP_COUNTED))
    }
}
pub(crate) const THE_GPU_RESET_ON_IT_TWICE: &str = "the GPU reset twice while it was worked on";

pub(crate) struct Batch {
    pub(crate) kind: BatchKind,
    pub(super) todo: VecDeque<PhotoId>,
    pub(super) order: Vec<PhotoId>,
    pub(crate) total: usize,
    pub(crate) done: usize,
    pub(super) skipped: Vec<NotStarted>,
    pub(super) failed: Vec<String>,
    pub(super) warnings: usize,
    pub(super) in_flight: usize,
    pub(super) copied: Option<Arc<Copied>>,
    pub(super) also_reset: usize,
    pub(super) jpegs_for_want_of_heic: usize,
    pub(super) gpu_wait: Option<GpuWait>,
    pub(super) run: Run,
    pub(super) put_back_once_the_gpu_reset: HashSet<PhotoId>,
}

impl Batch {
    pub(super) fn handled(&self) -> usize {
        self.done + self.skipped.len() + self.failed.len()
    }

    pub(super) fn has_room_for_a_job(&self, line: &ExportLine, photos_at_once: usize) -> bool {
        match self.kind {
            BatchKind::Export => self.in_flight < photos_at_once && !line.someone_is_opening(),
            BatchKind::Paste | BatchKind::Reset => self.in_flight < PASTES_AT_ONCE,
        }
    }

    fn put_back(&mut self, id: PhotoId) {
        let place_in_order = |id: PhotoId| self.order.iter().position(|&ordered| ordered == id);
        let at = self
            .todo
            .partition_point(|&queued| place_in_order(queued) < place_in_order(id));
        self.todo.insert(at, id);
    }

    pub(super) fn waits_for_the_engine(&self) -> bool {
        !self.todo.is_empty() && self.in_flight == 0
    }

    #[cfg(test)]
    pub(crate) fn jobs_built(&self) -> usize {
        self.in_flight
    }

    #[cfg(test)]
    pub(crate) fn not_started(&self) -> usize {
        self.todo.len()
    }
}

pub(super) fn copy_edits(s: &mut State) {
    let [id] = s.lib.selection.ids()[..] else {
        return;
    };
    let Some(p) = s.lib.library.get(id) else {
        return;
    };
    let Some(eng) = s.engine.cloned() else {
        return;
    };
    let name = p.name.clone();
    let rec = match Library::record_of(p) {
        Some(key) => (s.lib.library.store_for(id))
            .load(&prism_core::edit::SourceId(key.to_string()))
            .map_err(|e| e.to_string())
            .and_then(|saved| {
                saved
                    .map(|saved| saved.admit(&eng).map_err(|e| e.to_string()))
                    .transpose()
            }),
        None => Ok(None),
    };
    match rec {
        Ok(rec) => match rec.as_ref().and_then(|rec| Copied::of(eng.registry(), rec)) {
            Some(c) => {
                s.lib.copied = Some(Arc::new(c));
                if s.phone() {
                    s.lib.selection.clear();
                }
                s.toast_what_happened(
                    format!("Copied the edits of {name}: select photos to paste them on"),
                    ToastKind::Info,
                );
            }
            None if rec.is_some_and(|r| !r.stack().is_empty()) => s.toast_what_happened(
                format!("The edits of {name} need their own photo and can't be pasted"),
                ToastKind::Info,
            ),
            None => s.toast_what_happened(format!("{name} has no edits to copy"), ToastKind::Info),
        },
        Err(e) => s.toast_what_happened(format!("Can't read the edits: {e}"), ToastKind::Error),
    }
}

pub(super) fn batch_targets(s: &State) -> Vec<PhotoId> {
    s.lib
        .library
        .placed()
        .map(|p| p.id)
        .filter(|&id| s.lib.selection.contains(id) && !s.lib.missing.contains(&id))
        .collect()
}

pub(super) fn batch_verb(kind: BatchKind) -> &'static str {
    match kind {
        BatchKind::Export => "the export",
        BatchKind::Paste => "pasting",
        BatchKind::Reset => "the reset",
    }
}

pub(super) fn ask_paste(s: &mut State) {
    if s.lib.selection.is_empty() || s.lib.copied.is_none() {
        return;
    }
    let edited = batch_targets(s)
        .into_iter()
        .filter(|&id| s.lib.library.get(id).is_some_and(|p| p.edited))
        .count();
    if edited > 0 {
        s.lib.confirm = Some(LibraryConfirm::Paste { edited });
    } else {
        start_batch(s, BatchKind::Paste);
    }
}

type StoredRecord = (Arc<dyn SavedEditStore>, SourceId);

pub(crate) struct ExportCheck {
    asked_with: SelectionMade,
    missing_tools: usize,
}

pub(super) fn ask_export(s: &mut State) {
    if s.lib.selection.is_empty() {
        return;
    }
    let records = records_of_the_edited_targets(s);
    match s.engine.cloned() {
        Some(eng) if !records.is_empty() => {
            let asked_with = SelectionMade::now(&s.lib);
            s.lib.export_check.request(move || {
                crate::test_seam::reached(crate::test_seam::At::ExportCheckStarted);
                ExportCheck {
                    asked_with,
                    missing_tools: missing_tools(&eng, &records),
                }
            });
        }
        _ => start_batch(s, BatchKind::Export),
    }
}

fn records_of_the_edited_targets(s: &State) -> Vec<StoredRecord> {
    batch_targets(s)
        .into_iter()
        .filter_map(|id| {
            let p = s.lib.library.get(id).filter(|p| p.edited)?;
            let key = SourceId(Library::record_of(p)?.to_string());
            Some((s.lib.library.store_for(id), key))
        })
        .collect()
}

fn missing_tools(eng: &prism_core::Engine, records: &[StoredRecord]) -> usize {
    records
        .iter()
        .filter_map(|(store, key)| {
            eng.admit(store.load_without_masks(key).ok().flatten()?)
                .ok()
        })
        .map(|rec| eng.skipped(&rec).len())
        .sum()
}

pub(super) fn land_the_export_check(s: &mut State) -> bool {
    let Some(check) = s.lib.export_check.take() else {
        return false;
    };
    let nothing_else_was_asked_for = s.lib.confirm.is_none() && s.lib.batch.is_none();
    if !nothing_else_was_asked_for || !check.asked_with.still_stands(&s.lib) {
        return false;
    }
    match check.missing_tools {
        0 => start_batch(s, BatchKind::Export),
        missing_tools => s.lib.confirm = Some(LibraryConfirm::Export { missing_tools }),
    }
    true
}

fn choice_per_range(s: &State) -> library_batch::ChoicePerRange {
    let sdr = crate::export_ui::choice_for(s, DynamicRange::Sdr);
    library_batch::ChoicePerRange {
        sdr_is_jpeg_for_want_of_heic: sdr.format != s.settings.export_format,
        sdr,
        hdr: crate::export_ui::choice_for(s, DynamicRange::Hdr),
    }
}

pub(crate) fn exporting(s: &State) -> bool {
    s.lib
        .batch
        .as_ref()
        .is_some_and(|b| b.kind == BatchKind::Export)
}

pub(crate) fn start_batch(s: &mut State, kind: BatchKind) {
    s.lib.confirm = None;
    if s.lib.batch.is_some() {
        return;
    }
    let the_engine_may_come = matches!(
        s.engine.is(),
        crate::state::EngineIs::Starting | crate::state::EngineIs::LostAndNotBack
    );
    if the_engine_may_come
        && kind != BatchKind::Reset
        && let Some((why, kind)) = s.engine.why_there_is_none()
    {
        s.toast_what_happened(why, kind);
        return;
    }
    if kind == BatchKind::Export && s.export_running() {
        s.toast_what_happened("An export is still running", ToastKind::Info);
        return;
    }
    if s.finishing_export() {
        s.toast_work_going_on("Finishing export…");
        return;
    }
    let copied = match kind {
        BatchKind::Paste => match &s.lib.copied {
            Some(c) => Some(c.clone()),
            None => return,
        },
        BatchKind::Export | BatchKind::Reset => None,
    };
    let mut ids = batch_targets(s);
    let missing = s.lib.selection.len() - ids.len();
    if kind == BatchKind::Reset {
        ids.retain(|&id| s.lib.library.get(id).is_some_and(|p| p.edited));
    }
    let selected = s.lib.selection.len();
    stop_selecting(s);
    if kind == BatchKind::Paste {
        ids.sort_by_key(|&id| {
            s.lib
                .library
                .get(id)
                .is_some_and(library_batch::may_need_a_decode_to_be_pasted_onto)
        });
    }
    if ids.is_empty() {
        let msg = if missing == selected {
            "The selected originals are missing"
        } else {
            "The selected photos have no edits"
        };
        s.toast_what_happened(msg, ToastKind::Info);
        return;
    }
    if missing > 0 {
        s.toast_what_happened(
            format!(
                "Skipping {missing} photo{} whose original is missing",
                plural(missing)
            ),
            ToastKind::Info,
        );
    }
    s.lib.batch = Some(Batch {
        kind,
        total: ids.len(),
        order: ids.clone(),
        todo: ids.into(),
        done: 0,
        skipped: Vec::new(),
        failed: Vec::new(),
        warnings: 0,
        in_flight: 0,
        copied,
        also_reset: 0,
        jpegs_for_want_of_heic: 0,
        gpu_wait: None,
        run: Run::Going,
        put_back_once_the_gpu_reset: HashSet::new(),
    });
    if kind == BatchKind::Reset {
        reset_at_once(s);
    }
    start_the_next_job_if_there_is_room(s);
    finish_batch_if_done(s);
}

fn reset_at_once(s: &mut State) {
    let Some(b) = s.lib.batch.as_mut() else {
        return;
    };
    let targets: Vec<PhotoId> = b.todo.drain(..).collect();
    let reset = s.lib.library.reset_edits_many(&targets);
    b.done = targets.len();
    b.also_reset = reset.len().saturating_sub(targets.len());
    remake_thumbs(s, &reset);
}

fn remake_thumbs(s: &mut State, ids: &[PhotoId]) {
    let lib = &mut s.lib;
    lib.library.outdate_thumbs(ids);
    let originals = lib.library.originals_dir();
    let mut rewrites = Vec::with_capacity(ids.len());
    for &id in ids {
        let Some(p) = lib.library.get(id) else {
            continue;
        };
        let key = ThumbKey::Library(id);
        let bucket = lib.thumbs.bucket(&key);
        let size = ThumbSize {
            bucket,
            need: bucket,
        };
        let job = library_thumb_job(
            lib.media.clone(),
            originals.clone(),
            p,
            &lib.library,
            size,
            size,
        );
        lib.thumbs.blank(&key);
        rewrites.push(Rewrite { key, bucket, job });
    }
    lib.thumbs.rewrite(rewrites);
}

enum NextPhoto {
    Stays,
    IsCounted,
    HasItsJob,
}

pub(super) fn start_the_next_job_if_there_is_room(s: &mut State) -> bool {
    let mut moved_on = false;
    while s
        .lib
        .batch
        .as_ref()
        .is_some_and(|b| b.has_room_for_a_job(&s.lib.export_line, s.lib.photos_at_once))
    {
        match start_or_count_the_next_photo(s) {
            NextPhoto::Stays => break,
            NextPhoto::IsCounted => moved_on = true,
            NextPhoto::HasItsJob => return true,
        }
    }
    moved_on
}

fn start_or_count_the_next_photo(s: &mut State) -> NextPhoto {
    let ctx = s
        .engine
        .cloned()
        .filter(|eng| !eng.is_gpu_lost())
        .map(|eng| library_batch::Ctx {
            eng,
            developed_with: s.what_a_photo_opened_now_would_be_developed_with(),
            earlier_releases: s.released.everything_given_so_far(),
            platform: Some(s.lib.media.clone()),
        });
    let (choices, location) = (choice_per_range(s), s.settings.export_location.clone());
    let (clock, engine_cannot_start) = (
        s.clock,
        s.engine.is() == crate::state::EngineIs::CannotStart,
    );
    let lib = &mut s.lib;
    let Some(b) = lib.batch.as_mut().filter(|b| b.run == Run::Going) else {
        return NextPhoto::Stays;
    };
    let Some(&id) = b.todo.front() else {
        return NextPhoto::Stays;
    };
    let cannot_be_worked_on = lib.library.get(id).is_none() || ctx.is_none();
    if cannot_be_worked_on && b.in_flight > 0 {
        return NextPhoto::Stays;
    }
    let Some(p) = lib.library.get(id) else {
        b.todo.pop_front();
        b.failed.push("a photo was removed".into());
        return NextPhoto::IsCounted;
    };
    let handle = FileHandle::from_provider(
        p.name.clone(),
        Original {
            media: lib.media.clone(),
            originals: lib.library.originals_dir(),
            uri: p.uri.clone(),
        },
    );
    let store = lib.library.store_for(id);
    let job = match (b.kind, ctx) {
        (BatchKind::Export, Some(ctx)) => {
            Box::new(s.exporting.a_quit_waits_for(library_batch::export_job(
                ctx,
                handle,
                store,
                choices,
                lib.media.clone(),
                location,
                lib.export_line.join(id),
            )))
        }
        (BatchKind::Paste, Some(ctx)) => {
            let copied = b
                .copied
                .clone()
                .expect("a paste batch starts only with edits copied");
            library_batch::paste_job(ctx, id, handle, store, copied)
        }
        (BatchKind::Export | BatchKind::Paste, None) => {
            let wait = b.gpu_wait.get_or_insert(GpuWait::begins(clock));
            wait.polled(clock);
            if !engine_cannot_start && !wait.left().is_zero() {
                return NextPhoto::Stays;
            }
            b.todo.pop_front();
            b.skipped.push(NotStarted::TheGpuCannotStart);
            return NextPhoto::IsCounted;
        }
        (BatchKind::Reset, _) => unreachable!("a reset is finished when it starts"),
    };
    b.todo.pop_front();
    b.in_flight += 1;
    b.gpu_wait = None;
    lib.batch_jobs.push_back(id, job);
    crate::test_seam::reached(crate::test_seam::At::BatchJobQueued);
    NextPhoto::HasItsJob
}

pub(crate) fn start_the_waiting_batch(s: &mut State) {
    start_the_next_job_if_there_is_room(s);
    finish_batch_if_done(s);
    refresh_the_next_pasted_thumb_if_free(s);
}

fn refresh_the_next_pasted_thumb_if_free(s: &mut State) -> bool {
    let something_else_comes_first = s.lib.batch.is_some()
        || s.lib.batch_jobs.busy()
        || s.lib.pending_open.is_some()
        || s.lib.screen() == Screen::Editor
        || s.export_running()
        || s.finishing_export();
    if something_else_comes_first {
        return false;
    }
    let Some(eng) = s.engine.cloned().filter(|eng| !eng.is_gpu_lost()) else {
        return false;
    };
    let mut reloads_a_tile = false;
    let developed_with = s.what_a_photo_opened_now_would_be_developed_with();
    let opens_wait_for_it = (s.lib.photos_at_once == 1).then(|| Arc::clone(&s.open_turns));
    while let Some(id) = s.lib.pasted_thumbs_to_refresh.pop_front() {
        let lib = &s.lib;
        let writer = lib.library.thumb_writer(id);
        let Some(p) = lib.library.get(id).filter(|p| p.edited) else {
            continue;
        };
        if !writer.files_are_outdated() {
            s.lib.thumbs.load_again_once_wanted(&ThumbKey::Library(id));
            reloads_a_tile = true;
            continue;
        }
        let handle = FileHandle::from_provider(
            p.name.clone(),
            Original {
                media: lib.media.clone(),
                originals: lib.library.originals_dir(),
                uri: p.uri.clone(),
            },
        );
        let ctx = library_batch::Ctx {
            eng,
            developed_with,
            earlier_releases: s.released.everything_given_so_far(),
            platform: Some(lib.media.clone()),
        };
        let store = lib.library.store_for(id);
        let job = library_batch::refresh_pasted_thumb_job(
            ctx,
            id,
            handle,
            store,
            writer,
            opens_wait_for_it,
        );
        s.lib.batch_jobs.push_back(id, job);
        break;
    }
    reloads_a_tile
}

pub(crate) fn stop_batch(s: &mut State) {
    let Some(b) = s.lib.batch.as_mut() else {
        return;
    };
    b.run = Run::StopPressed;
    s.lib.export_line.give_up_behind_the_one_under_way();
    let stopped = b.todo.drain(..).map(|_| NotStarted::StoppedBeforeItsTurn);
    b.skipped.extend(stopped);
    finish_batch_if_done(s);
}

pub(super) fn failures(failed: &[String]) -> String {
    let mut out = failed[..failed.len().min(BATCH_FAILURES_NAMED)].join("; ");
    if failed.len() > BATCH_FAILURES_NAMED {
        out += &format!(" and {} more", failed.len() - BATCH_FAILURES_NAMED);
    }
    out
}

pub(super) fn finish_batch_if_done(s: &mut State) {
    let Some(b) = &s.lib.batch else {
        return;
    };
    if !b.todo.is_empty() || b.in_flight > 0 {
        return;
    }
    let b = s.lib.batch.take().expect("checked");
    let (msg, kind) = finish_message(&b, b.copied.as_ref().map(|c| c.left_out));
    s.toast_what_happened(msg, kind);
}

fn finish_message(b: &Batch, left_out: Option<LeftOut>) -> (String, ToastKind) {
    let n = b.done;
    let mut what_was_done = match b.kind {
        BatchKind::Export => format!("Exported {n} photo{}", plural(n)),
        BatchKind::Paste => format!("Pasted edits onto {n} photo{}", plural(n)),
        BatchKind::Reset => format!("Reset the edits of {n} photo{}", plural(n)),
    };
    if b.also_reset > 0 {
        let k = b.also_reset;
        what_was_done += &format!(
            " and {k} more sharing {} file",
            if n + k == 2 { "the same" } else { "their" }
        );
    }
    match b.jpegs_for_want_of_heic {
        0 => {}
        jpegs if jpegs == n => what_was_done += " as JPEG (this phone can't write HEIC)",
        jpegs => {
            what_was_done += &format!(" ({jpegs} as JPEG: this phone can't write HEIC)");
        }
    }
    let mut outcomes = vec![what_was_done];
    for why in [
        NotStarted::StoppedBeforeItsTurn,
        NotStarted::TheGpuCannotStart,
    ] {
        let n = b.skipped.iter().filter(|&&s| s == why).count();
        if n > 0 {
            outcomes.push(why.phrase(n));
        }
    }
    if b.warnings > 0 {
        outcomes.push(format!(
            "{} without everything (see Settings › Export)",
            b.warnings
        ));
    }
    let mut msg = outcomes.join(", ");
    if let Some(l) = left_out.filter(|_| n > 0).and_then(LeftOut::message) {
        msg += &format!(". {l}");
    }
    match b.failed.len() {
        0 => (msg, ToastKind::Info),
        f => (
            format!("{msg}; {f} failed: {}", failures(&b.failed)),
            ToastKind::Error,
        ),
    }
}

pub(super) fn poll_batch(s: &mut State, tx: &mut Tx) -> bool {
    let landed = land_batch(s);
    let moved_on = start_the_next_job_if_there_is_room(s);
    finish_batch_if_done(s);
    let reloads_a_tile = refresh_the_next_pasted_thumb_if_free(s);
    if let Some(next_poll) = s
        .lib
        .batch
        .as_ref()
        .and_then(|b| b.gpu_wait)
        .and_then(GpuWait::next_poll_in)
    {
        tx.wake_after(next_poll);
    }
    landed || moved_on || reloads_a_tile
}

pub(super) fn land_batch(s: &mut State) -> bool {
    let done = s.lib.batch_jobs.take_done();
    let landed = !done.is_empty();
    let developed_with = s.what_a_photo_opened_now_would_be_developed_with();
    let eng = s.engine.cloned().filter(|eng| !eng.is_gpu_lost());
    for (id, r) in done {
        let r = match r {
            Ok(Done::PastedThumbRefreshed {
                id,
                writer,
                developed_with,
                thumb,
                decoded_by,
            }) => {
                show_the_refreshed_thumb(s, id, writer, developed_with, thumb);
                if decoded_by == library_batch::DecodedBy::ThePaste
                    && let Some(b) = s.lib.batch.as_mut()
                {
                    b.in_flight -= 1;
                }
                continue;
            }
            r => r,
        };
        let its_engine = match r {
            Ok(Done::TheEngineWasLost) => ItsEngine::WasLost,
            _ => ItsEngine::Held,
        };
        let given_up = s.lib.export_line.leave(id, its_engine);
        let Some(b) = s.lib.batch.as_mut() else {
            break;
        };
        assert!(
            b.in_flight > 0,
            "a batch job landed that the batch never started"
        );
        b.in_flight -= 1;
        if given_up {
            match b.run {
                Run::Going => b.put_back(id),
                Run::StopPressed => b.skipped.push(NotStarted::StoppedBeforeItsTurn),
            }
            continue;
        }
        match r {
            Ok(Done::TheEngineWasLost) => match b.run {
                Run::Going if b.put_back_once_the_gpu_reset.insert(id) => b.put_back(id),
                Run::Going => {
                    let name = s
                        .lib
                        .library
                        .get(id)
                        .map_or_else(|| "a photo".to_string(), |p| p.name.clone());
                    b.failed
                        .push(format!("{name}: {THE_GPU_RESET_ON_IT_TWICE}"));
                }
                Run::StopPressed => b.skipped.push(NotStarted::StoppedBeforeItsTurn),
            },
            Ok(Done::Exported {
                warning,
                jpeg_for_want_of_heic,
            }) => {
                b.done += 1;
                b.jpegs_for_want_of_heic += usize::from(jpeg_for_want_of_heic);
                b.warnings += usize::from(warning);
            }
            Ok(Done::Pasted { id, .. }) if s.lib.library.get(id).is_none() => {
                b.failed.push("a photo was removed".into());
            }
            Ok(Done::Pasted {
                id,
                key,
                rec,
                decoded,
            }) => {
                b.done += 1;
                s.lib.library.note_opened(id, &key, true);
                let rec = Arc::new(*rec);
                s.lib
                    .library
                    .save_record(id, &rec, ContentVersion::default());
                let owed = &mut s.lib.pasted_thumbs_to_refresh;
                owed.retain(|&queued| queued != id);
                match decoded.zip(eng.clone()) {
                    Some((decoded, eng)) => {
                        let writer = s.lib.library.thumb_writer(id);
                        let job = library_batch::thumb_of_the_pasted_decode_job(
                            eng,
                            id,
                            decoded,
                            rec,
                            writer,
                            developed_with,
                        );
                        s.lib.batch_jobs.push_back(id, job);
                        b.in_flight += 1;
                    }
                    None => owed.push_back(id),
                }
            }
            Ok(Done::PastedThumbRefreshed { .. }) => unreachable!("shown before the batch is read"),
            Err(e) => {
                let name = s
                    .lib
                    .library
                    .get(id)
                    .map_or_else(|| "a photo".to_string(), |p| p.name.clone());
                if let Some(b) = s.lib.batch.as_mut() {
                    b.failed.push(format!("{name}: {e}"));
                }
            }
        }
    }
    landed
}

fn show_the_refreshed_thumb(
    s: &mut State,
    id: PhotoId,
    writer: ThumbWriter,
    developed_with: DevelopedWith,
    thumb: Result<Thumb, String>,
) {
    if !writer.its_photo_is_unchanged_since() {
        return;
    }
    let key = ThumbKey::Library(id);
    let thumb = match thumb {
        Ok(thumb) => thumb,
        Err(why) => {
            eprintln!("prism: can't refresh the thumbnail of {key}: {why}");
            s.lib.thumbs.load_again_once_wanted(&key);
            return;
        }
    };
    let kept = library::thumb_bucket(thumb.width.max(thumb.height) as f32);
    s.lib.thumbs.push_front(
        key,
        kept,
        Box::new(move || {
            writer.replace(&thumb, kept, developed_with)?;
            Ok(thumb)
        }),
    );
}

pub(super) fn reset_selected(s: &mut State) {
    start_batch(s, BatchKind::Reset);
}

pub(super) fn batch_bar(b: &Batch) -> El {
    let t = tok::theme(true);
    let what = match b.kind {
        BatchKind::Export => "Exporting",
        BatchKind::Paste => "Pasting edits",
        BatchKind::Reset => "Resetting edits",
    };
    let at = (b.handled() + 1).min(b.total);
    let line = match b.waits_for_the_engine() {
        true => "Waiting for the GPU".to_string(),
        false => format!("{what} {at} of {}", b.total),
    };
    let frac = b.handled() as f32 / b.total.max(1) as f32;
    col()
        .key(crate::library_ui::keys::LIBRARY_BATCH)
        .pin(Some(16.0), None, Some(16.0), Some(20.0))
        .padding(12.0)
        .gap(8.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .role("status")
        .label(line.clone())
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(format!("{line}…"))
                        .font(type_::BODY)
                        .color(t.text)
                        .a11y_hidden(),
                )
                .child(spacer())
                .child(
                    text_button("library-batch-stop", "Stop")
                        .h(32.0)
                        .on_press(stop_batch),
                ),
        )
        .child(
            el().w_full().h(4.0).radius(2.0).fill(t.card_border).child(
                el().w_frac(frac.clamp(0.0, 1.0))
                    .h_full()
                    .radius(2.0)
                    .fill(tok::accent(0, true)),
            ),
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finished(kind: BatchKind, done: usize) -> Batch {
        Batch {
            kind,
            todo: VecDeque::new(),
            order: Vec::new(),
            total: 0,
            done,
            skipped: Vec::new(),
            failed: Vec::new(),
            warnings: 0,
            in_flight: 0,
            copied: None,
            also_reset: 0,
            jpegs_for_want_of_heic: 0,
            gpu_wait: None,
            run: Run::Going,
            put_back_once_the_gpu_reset: HashSet::new(),
        }
    }

    #[test]
    fn the_wait_for_the_gpu_counts_only_the_time_between_polls_while_the_app_runs_and_once_run_out_asks_for_no_wake()
     {
        let mut wait = GpuWait::begins(0.0);
        let mut clock = 60.0;
        wait.polled(clock);
        assert!(
            !wait.left().is_zero(),
            "a minute without polls, as in the background, counts one gap"
        );
        let step = LONGEST_POLL_GAP_COUNTED.as_secs_f64() * 0.5;
        let limit = A_BATCH_WAITS_FOR_THE_GPU_AT_MOST.as_secs_f64();
        while clock < 60.0 + limit - 2.0 {
            clock += step;
            wait.polled(clock);
        }
        assert!(!wait.left().is_zero(), "it still waits within the limit");
        for _ in 0..4 {
            clock += step;
            wait.polled(clock);
        }
        assert!(wait.left().is_zero(), "thirty seconds of polling end it");
        assert_eq!(
            wait.next_poll_in(),
            None,
            "a wait that has run out asks for no wake"
        );
    }

    #[test]
    fn a_finished_batch_names_every_outcome_in_one_list() {
        let mut export = finished(BatchKind::Export, 3);
        export.jpegs_for_want_of_heic = 3;
        export.skipped = vec![
            NotStarted::StoppedBeforeItsTurn,
            NotStarted::TheGpuCannotStart,
            NotStarted::StoppedBeforeItsTurn,
        ];
        export.warnings = 1;
        export.failed = vec!["a.jpg: gone".into()];
        assert_eq!(
            finish_message(&export, None),
            (
                "Exported 3 photos as JPEG (this phone can't write HEIC), 2 skipped, \
                 1 skipped because the GPU is unavailable, 1 without everything (see Settings › Export); \
                 1 failed: a.jpg: gone"
                    .to_string(),
                ToastKind::Error
            )
        );
        let mut paste = finished(BatchKind::Paste, 2);
        paste.skipped = vec![NotStarted::StoppedBeforeItsTurn];
        assert_eq!(
            finish_message(&paste, Some(LeftOut { masks: 1, tools: 0 })),
            (
                "Pasted edits onto 2 photos, 1 skipped. 1 mask needs its own photo and weren't pasted".to_string(),
                ToastKind::Info
            )
        );
        let mut reset = finished(BatchKind::Reset, 1);
        reset.also_reset = 1;
        assert_eq!(
            finish_message(&reset, None),
            (
                "Reset the edits of 1 photo and 1 more sharing the same file".to_string(),
                ToastKind::Info
            )
        );
    }
}
