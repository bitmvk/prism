use crate::autosave::{Autosave, SaveDue};
use crate::bento::{self, Band, Layout};
use crate::device_memory::export_photos_at_once;
use crate::document::ContentVersion;
use crate::jobs::{AppWake, Background, Job, Jobs};
use crate::library::{
    self, FailureCause, Library, LibraryRevision, LibraryWrite, OncePlaced, Photo, PhotoId,
    PlacedImport, SavedEditStore, THUMB_BUCKETS, ThumbPicture, WriterJob, Written,
};
#[cfg(test)]
use crate::library_batch::line::Stage;
use crate::library_batch::line::{ExportLine, ItsEngine};
use crate::library_batch::{self, Copied, Done, LeftOut};
use crate::media::{self, Access, Album, Exists, Media, MediaItem, MediaKind, Thumb};
use crate::open::OpenStage;
use crate::{
    OpenFailure, State, ToastKind, header_button, icon, modal_layers, pill_button, value_entry,
};
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{EditStore, IoError};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, El, FileDialogOptions, FileHandle, FileHandleProvider, GrowthSpec, Pixels, ScrollSpec,
    SurfaceFit, Tx, col, el, row, text,
};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub(crate) mod batch;
pub(crate) mod desk;
pub(crate) mod picker;
pub(crate) mod screen;
mod thumbs;

use batch::*;
use picker::*;
use screen::*;

pub(crate) use crate::kept::{self, Kept, Versioned};
#[cfg(test)]
pub(crate) use thumbs::THUMB_RETRY_FIRST_DELAY;
pub(crate) use thumbs::ThumbKey;
use thumbs::{Loaded, Rewrite, ThumbSize, Thumbs, TileImage, TileSpot};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Library,
    Picker,
    Settings,
    Editor,
}

const PHOTOS_PER_ASPECT_JOB: usize = library::PHOTOS_PLACED_TOGETHER;
const ASPECT_COMMIT_INTERVAL: Duration = Duration::from_millis(300);
pub(crate) const PIECES_PLACED_EVERY: Duration = Duration::from_secs(1);
const ACCESS_RECHECK_INTERVAL: Duration = Duration::from_millis(600);
const MISSING_RECHECK_FIRST_DELAY_SECS: f64 = 5.0;
const MISSING_RECHECK_MAX_DELAY_SECS: f64 = 120.0;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryConfirm {
    Delete,
    Reset,
    Paste { edited: usize },
    Export { missing_tools: usize },
    DeleteTag(library::TagId),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum ShownQuery {
    EveryPlacedPhoto,
    Desk(desk::DeskQuery),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ShownPhoto {
    pub(crate) id: PhotoId,
    aspect: f32,
    day_taken_when_sorted_by_it: Option<DayNumber>,
}

impl ShownPhoto {
    fn of(p: &Photo, day_taken_when_sorted_by_it: Option<DayNumber>) -> Self {
        Self {
            id: p.id,
            aspect: p.aspect_or_assumed(),
            day_taken_when_sorted_by_it,
        }
    }

    pub(crate) fn aspect_within(&self, shown: &std::ops::RangeInclusive<f32>) -> f32 {
        self.aspect.clamp(*shown.start(), *shown.end())
    }
}

#[derive(Debug, Default, PartialEq)]
pub(crate) struct Shown {
    pub(crate) photos: Vec<ShownPhoto>,
}

impl Shown {
    pub(crate) fn ids(&self) -> Vec<PhotoId> {
        self.photos.iter().map(|p| p.id).collect()
    }
}

#[derive(PartialEq)]
struct PhoneBands {
    bands: Vec<Band>,
    ids: Vec<PhotoId>,
}

type PhoneBandsKey = (kept::Version, u32);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SelectionVersion(u64);

#[derive(Default)]
pub(crate) struct Selection {
    order: Vec<PhotoId>,
    set: HashSet<PhotoId>,
    version: SelectionVersion,
}

impl Selection {
    pub(crate) fn ids(&self) -> &[PhotoId] {
        &self.order
    }

    pub(crate) fn len(&self) -> usize {
        self.order.len()
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }

    pub(crate) fn contains(&self, id: PhotoId) -> bool {
        self.set.contains(&id)
    }

    pub(crate) fn version(&self) -> SelectionVersion {
        self.version
    }

    fn changed(&mut self) {
        self.version.0 += 1;
    }

    fn insert(&mut self, id: PhotoId) {
        if self.set.insert(id) {
            self.order.push(id);
            self.changed();
        }
    }

    fn toggle(&mut self, id: PhotoId) {
        if self.set.remove(&id) {
            self.order.retain(|x| *x != id);
            self.changed();
        } else {
            self.insert(id);
        }
    }

    fn set_all(&mut self, ids: impl IntoIterator<Item = PhotoId>) {
        self.clear();
        for id in ids {
            self.insert(id);
        }
    }

    fn keep_only(&mut self, kept: &HashSet<PhotoId>) {
        if self.set.is_subset(kept) {
            return;
        }
        self.order.retain(|id| kept.contains(id));
        self.set.retain(|id| kept.contains(id));
        self.changed();
    }

    fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
        self.changed();
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct SelectionMade {
    selection: SelectionVersion,
    collection: desk::Collection,
}

impl SelectionMade {
    pub(crate) fn now(lib: &LibraryUi) -> Self {
        Self {
            selection: lib.selection.version(),
            collection: lib.desk.collection.clone(),
        }
    }

    fn still_stands(&self, lib: &LibraryUi) -> bool {
        lib.screen() == Screen::Library && lib.confirm.is_none() && *self == Self::now(lib)
    }
}

struct OncePer {
    every: Duration,
    last: Option<f64>,
}

impl OncePer {
    fn new(every: Duration) -> Self {
        Self { every, last: None }
    }

    fn is_due(&self, clock: f64, tx: &mut Tx) -> bool {
        let Some(at) = self.last else {
            return true;
        };
        let since = Duration::from_secs_f64((clock - at).max(0.0));
        if since < self.every {
            tx.wake_after(self.every - since);
            return false;
        }
        true
    }

    fn took_its_turn(&mut self, clock: f64) {
        self.last = Some(clock);
    }
}

fn row_of_tiles_key(prefix: &str, first: PhotoId, height: f32) -> String {
    format!("{prefix}-{first}-{}", height.round())
}

fn aspect_of(w: u32, h: u32) -> f32 {
    w.max(1) as f32 / h.max(1) as f32
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct ReadingSpinner {
    started_clock: Option<f64>,
    seed: u64,
    pace: crate::spinner::Pace,
}

impl ReadingSpinner {
    fn advance(&mut self, reading: bool, gpu_busy: bool, clock: f64, tx: &mut Tx) -> bool {
        if !reading {
            let was = self.started_clock.take().is_some();
            self.pace = crate::spinner::Pace::default();
            return was;
        }
        let started = *self.started_clock.get_or_insert_with(|| {
            self.seed = self.seed.wrapping_add(1);
            self.pace = crate::spinner::Pace::default();
            clock
        });
        self.pace.advance(gpu_busy, clock - started, tx)
    }

    pub(crate) fn spinner(&self, key: &str, width: f32) -> El {
        self.pace.spinner(key, width, self.seed)
    }
}

pub(crate) struct LibraryUi {
    screen: Screen,
    pub(crate) toast_areas: crate::chrome::ToastAreas,
    pub(crate) library: Library,
    pub(crate) media: Arc<dyn Media>,
    pub(crate) editing: Option<PhotoId>,
    pub(crate) picking_folder: bool,
    pub(crate) settings: crate::settings_ui::Nav,
    pending_open: Option<PhotoId>,
    autosave: Autosave,
    pub(crate) missing: HashSet<PhotoId>,
    unknown: HashSet<PhotoId>,
    originals: OriginalsCheck,
    recheck: Option<f64>,
    recheck_wait: f64,
    checked: (Access, u64),
    pub(crate) selecting: bool,
    pub(crate) selection: Selection,
    pub(crate) confirm: Option<LibraryConfirm>,
    pub(crate) copied: Option<Arc<Copied>>,
    pub(crate) batch: Option<Batch>,
    batch_jobs: Jobs<PhotoId, Done>,
    photos_at_once: usize,
    pasted_thumbs_to_refresh: VecDeque<PhotoId>,
    export_check: Background<ExportCheck>,
    export_line: Arc<ExportLine>,
    aspect_todo: VecDeque<PhotoId>,
    aspect_jobs: Jobs<String, Vec<(PhotoId, Option<f32>)>>,
    aspect_reading: Vec<PhotoId>,
    aspect_found: Vec<(PhotoId, Option<f32>)>,
    aspect_commits: OncePer,
    aspect_saves: OncePer,
    pieces_placed: OncePer,
    aspects_unsaved: bool,
    shown: Kept<(LibraryRevision, HourNumber, ShownQuery), Shown>,
    desk_reading: Kept<(LibraryRevision, HourNumber, desk::DeskQuery), usize>,
    uses_media: Kept<LibraryRevision, bool>,
    bento: RefCell<Layout>,
    phone_bands: Kept<PhoneBandsKey, PhoneBands>,
    access_asked: bool,
    copying: Jobs<String, Vec<(String, String)>>,
    copy_batches: u64,
    pub(crate) picker: Picker,
    thumbs: Thumbs,
    pub(crate) desk: desk::Desk,
    flight: Option<Flight>,
    pub(crate) reading_spinner: ReadingSpinner,
    scroll_y: Rc<std::cell::Cell<f32>>,
    restore_scroll: Option<f32>,
}

impl LibraryUi {
    #[cfg(test)]
    pub(crate) fn set_photos_at_once(&mut self, photos: usize) {
        self.photos_at_once = photos;
    }

    pub(crate) fn new(app_dir: Option<&Path>, media: Arc<dyn Media>, wake: &AppWake) -> Self {
        let checked = (media.access(), media.resumes());
        let mut ui = Self {
            screen: Screen::Library,
            toast_areas: Default::default(),
            library: Library::load(app_dir, wake),
            media,
            editing: None,
            pending_open: None,
            picking_folder: false,
            settings: Default::default(),
            autosave: Autosave::default(),
            missing: HashSet::new(),
            unknown: HashSet::new(),
            originals: OriginalsCheck {
                answers: wake.background(),
                waiting: Vec::new(),
            },
            recheck: None,
            recheck_wait: MISSING_RECHECK_FIRST_DELAY_SECS,
            checked,
            selecting: false,
            selection: Selection::default(),
            confirm: None,
            copied: None,
            batch: None,
            batch_jobs: wake.pool("prism-batch", export_photos_at_once()),
            photos_at_once: export_photos_at_once(),
            export_line: ExportLine::new(wake.clone()),
            pasted_thumbs_to_refresh: VecDeque::new(),
            export_check: wake.background(),
            aspect_todo: VecDeque::new(),
            aspect_jobs: wake.pool("prism-aspects", 1),
            aspect_found: Vec::new(),
            aspect_commits: OncePer::new(ASPECT_COMMIT_INTERVAL),
            aspect_saves: OncePer::new(ASPECT_COMMIT_INTERVAL),
            pieces_placed: OncePer::new(PIECES_PLACED_EVERY),
            aspects_unsaved: false,
            aspect_reading: Vec::new(),
            shown: Kept::new(crate::test_seam::Seen::LibraryShownComputed),
            desk_reading: Kept::new(crate::test_seam::Seen::DeskReadingCounted),
            uses_media: Kept::new(crate::test_seam::Seen::LibraryMediaUseComputed),
            bento: RefCell::new(Layout::default()),
            phone_bands: Kept::new(crate::test_seam::Seen::PhoneBandsLaidOut),
            access_asked: false,
            copying: wake.pool("prism-copy", 1),
            copy_batches: 0,
            picker: Picker::new(wake),
            thumbs: Thumbs::new(wake),
            desk: desk::Desk::new(wake),
            flight: None,
            reading_spinner: ReadingSpinner::default(),
            scroll_y: Rc::default(),
            restore_scroll: None,
        };
        ui.check_originals();
        let unknown: Vec<PhotoId> = ui
            .library
            .photos_placed_or_held()
            .iter()
            .filter(|p| p.aspect.is_none())
            .map(|p| p.id)
            .collect();
        ui.aspect_todo = unknown.into();
        ui
    }

    pub(crate) fn screen(&self) -> Screen {
        self.screen
    }

    pub(crate) fn show(&mut self, screen: Screen) {
        if screen != self.screen {
            self.toast_areas = Default::default();
        }
        self.screen = screen;
        self.thumbs.follow(match screen {
            Screen::Editor => thumbs::Showing::APhoto,
            Screen::Library | Screen::Picker | Screen::Settings => thumbs::Showing::TheLibrary,
        });
    }

    fn add_photos(&mut self, found: &[(String, String)], then: OncePlaced) -> Vec<PhotoId> {
        self.library.import(found, now_secs(), then)
    }

    fn restore(&mut self, which: impl FnOnce(&mut Library) -> Vec<PhotoId>) -> Vec<PhotoId> {
        let back = which(&mut self.library);
        if !back.is_empty() {
            self.aspect_todo.extend(&back);
            self.originals.waiting.extend(&back);
        }
        back
    }

    fn read_aspects(&mut self) {
        let busy = self.thumbs.loading() || self.batch.is_some();
        if self.aspect_jobs.busy() || (busy && !self.library.holds_any()) {
            return;
        }
        let mut ids: Vec<PhotoId> = self
            .library
            .held_with_aspect_unread()
            .take(PHOTOS_PER_ASPECT_JOB)
            .collect();
        while ids.len() < PHOTOS_PER_ASPECT_JOB
            && let Some(id) = self.aspect_todo.pop_front()
        {
            if self.library.get(id).is_some_and(|p| p.aspect.is_none()) {
                ids.push(id);
            }
        }
        let files: Vec<(PhotoId, FileHandle)> = ids
            .into_iter()
            .filter_map(|id| {
                let p = self.library.get(id)?;
                let file = Original {
                    media: self.media.clone(),
                    originals: self.library.originals_dir(),
                    uri: p.uri.clone(),
                };
                Some((id, FileHandle::from_provider(p.name.clone(), file)))
            })
            .collect();
        if files.is_empty() {
            return;
        }
        self.aspect_reading = files.iter().map(|(id, _)| *id).collect();
        self.aspect_jobs.push_back(
            "aspects".into(),
            Box::new(move || {
                Ok(files
                    .iter()
                    .map(|(id, f)| (*id, media::header_aspect(f).ok()))
                    .collect())
            }),
        );
    }

    fn land_aspects(&mut self, read: Vec<(PhotoId, Option<f32>)>) {
        self.aspect_reading.clear();
        self.aspect_found.extend(read);
    }

    fn fail_aspects(&mut self) {
        let read = std::mem::take(&mut self.aspect_reading);
        self.land_aspects(read.into_iter().map(|id| (id, None)).collect());
    }

    fn commit_aspects(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let committed = self.place_found_aspects(clock, tx);
        if self.aspects_unsaved && self.aspect_saves.is_due(clock, tx) {
            self.save_the_placed_aspects(clock);
        }
        committed
    }

    pub(crate) fn trim_the_thumbnails_to_their_open_photo_budget(&mut self) {
        self.thumbs.keep_within_the_open_photo_budget();
    }

    pub(crate) fn put_the_read_aspects_on_disk(&mut self, clock: f64) {
        if !self.aspect_found.is_empty() {
            self.aspect_commits.took_its_turn(clock);
            self.aspects_unsaved |= self
                .library
                .place_with_aspects_read(&std::mem::take(&mut self.aspect_found));
        }
        if self.aspects_unsaved {
            self.save_the_placed_aspects(clock);
        }
    }

    fn save_the_placed_aspects(&mut self, clock: f64) {
        self.aspect_saves.took_its_turn(clock);
        self.aspects_unsaved = false;
        self.library.save();
    }

    fn place_found_aspects(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if self.aspect_found.is_empty() {
            return false;
        }
        let places_a_held_photo = self
            .aspect_found
            .iter()
            .any(|&(id, _)| self.library.is_held(id));
        if !places_a_held_photo && !self.aspect_commits.is_due(clock, tx) {
            return false;
        }
        self.aspect_commits.took_its_turn(clock);
        self.aspects_unsaved |= self
            .library
            .place_with_aspects_read(&std::mem::take(&mut self.aspect_found));
        true
    }

    fn place_pieces_read(&mut self, clock: f64, tx: &mut Tx) -> bool {
        if !self.library.has_pieces_read() || !self.pieces_placed.is_due(clock, tx) {
            return false;
        }
        self.pieces_placed.took_its_turn(clock);
        self.library.place_pieces_read();
        true
    }

    pub(crate) fn shown(&self, query: ShownQuery) -> Versioned<Shown> {
        let lib = &self.library;
        let this_hour = HourNumber::now();
        self.shown.get(
            (lib.revision(), this_hour, query.clone()),
            || match &query {
                ShownQuery::EveryPlacedPhoto => Shown {
                    photos: lib.placed().map(|p| ShownPhoto::of(p, None)).collect(),
                },
                ShownQuery::Desk(q) => desk::select(lib, q, this_hour),
            },
        )
    }

    pub(crate) fn reading(&self, query: ShownQuery) -> usize {
        let lib = &self.library;
        match query {
            ShownQuery::EveryPlacedPhoto => lib.held_count(),
            ShownQuery::Desk(q) => {
                let this_hour = HourNumber::now();
                *self
                    .desk_reading
                    .get((lib.revision(), this_hour, q.clone()), || {
                        desk::reading(lib, &q, this_hour)
                    })
            }
        }
    }

    fn bands(&self, width: f32) -> Versioned<PhoneBands> {
        let shown = self.shown(ShownQuery::EveryPlacedPhoto);
        self.phone_bands
            .get((shown.version(), width.to_bits()), || {
                let aspects: Vec<f32> = shown.photos.iter().map(|p| p.aspect).collect();
                PhoneBands {
                    bands: self.bento.borrow_mut().update(&aspects, width),
                    ids: shown.ids(),
                }
            })
    }

    #[cfg(test)]
    pub(crate) fn a_recheck_is_scheduled(&self) -> bool {
        self.recheck.is_some()
    }

    fn asking_again_could_answer(&self) -> bool {
        self.media.access() == Access::Full
            || self.unknown.iter().any(|&id| {
                self.library
                    .get(id)
                    .is_some_and(|p| Library::copy_name(&p.uri).is_some())
            })
    }

    fn check_originals(&mut self) {
        self.recheck = None;
        self.ask_originals(OriginalsCheck::every_placed_photo);
    }

    fn check_the_originals_placed(&mut self) {
        self.ask_originals(OriginalsCheck::the_waiting_pieces);
    }

    fn ask_originals(&mut self, next: impl FnOnce(&mut OriginalsCheck) -> Option<OriginalsAsked>) {
        let photos: Vec<(PhotoId, String)> = match next(&mut self.originals) {
            None => return,
            Some(OriginalsAsked::EveryPlacedPhoto) => self
                .library
                .placed()
                .map(|p| (p.id, p.uri.clone()))
                .collect(),
            Some(OriginalsAsked::These(ids)) => ids
                .into_iter()
                .filter_map(|id| Some((id, self.library.get(id)?.uri.clone())))
                .collect(),
        };
        if !photos.is_empty() {
            self.originals.answers.request(self.originals_check(photos));
        }
    }

    fn originals_check(
        &self,
        photos: Vec<(PhotoId, String)>,
    ) -> impl FnOnce() -> Vec<(PhotoId, Exists)> + Send + 'static {
        let media = self.media.clone();
        let originals = self.library.originals_dir();
        move || {
            crate::guard(
                move || {
                    Ok::<_, String>(originals_exist(
                        media.as_ref(),
                        originals.as_deref(),
                        &photos,
                    ))
                },
                |p| p,
            )
            .unwrap_or_default()
        }
    }

    #[cfg(test)]
    pub(crate) fn unknown(&self) -> &HashSet<PhotoId> {
        &self.unknown
    }

    #[cfg(test)]
    pub(crate) fn export_stage_of(&self, id: PhotoId) -> Option<Stage> {
        self.export_line.stage_of(id)
    }

    #[cfg(test)]
    pub(crate) fn export_line(&self) -> Arc<ExportLine> {
        Arc::clone(&self.export_line)
    }

    #[cfg(test)]
    pub(crate) fn wait_until_the_batch_and_copy_jobs_ran(
        &self,
        deadline: std::time::Instant,
    ) -> bool {
        self.batch_jobs.wait_until_idle(deadline) && self.copying.wait_until_idle(deadline)
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.library.writing()
            || self.originals.in_flight()
            || self.copying.busy()
            || self.batch_jobs.busy()
            || self.export_check.in_flight()
            || self.aspect_jobs.busy()
            || !self.aspect_todo.is_empty()
            || self.library.holds_any()
            || !self.aspect_found.is_empty()
            || self.aspects_unsaved
            || self.picker.loading.in_flight()
            || self.thumbs.in_flight()
            || self.desk.in_flight()
    }

    pub(crate) fn refilter(&mut self) {
        let p = &mut self.picker;
        let Some(items) = &p.items else {
            p.visible = Versioned::default();
            return;
        };
        let now = now_secs();
        let lib = &self.library;
        p.visible = Versioned::new(
            items
                .iter()
                .enumerate()
                .filter(|(_, it)| p.album.as_ref().is_none_or(|a| *a == it.album_id))
                .filter(|(_, it)| p.filter.kinds.is_empty() || p.filter.kinds.contains(&it.kind))
                .filter(|(_, it)| !p.filter.not_imported || !lib.contains_uri(&it.uri))
                .filter(|(_, it)| p.filter.within.secs().is_none_or(|s| it.date >= now - s))
                .map(|(i, _)| i)
                .collect(),
        );
    }

    fn uses_media(&self) -> bool {
        let photos = &self.library;
        *self.uses_media.get(photos.revision(), || {
            photos
                .placed()
                .any(|p| Library::copy_name(&p.uri).is_none())
        })
    }
}

fn originals_exist(
    media: &dyn Media,
    originals: Option<&Path>,
    photos: &[(PhotoId, String)],
) -> Vec<(PhotoId, Exists)> {
    let mut out = Vec::with_capacity(photos.len());
    let mut asked: Vec<(PhotoId, String)> = Vec::new();
    for (id, uri) in photos {
        match (Library::copy_name(uri), originals) {
            (Some(name), Some(dir)) => out.push((*id, media::file_exists(&dir.join(name)))),
            (Some(_), None) => out.push((*id, Exists::Gone)),
            (None, _) => asked.push((*id, uri.clone())),
        }
    }
    if !asked.is_empty() {
        let uris: Vec<String> = asked.iter().map(|(_, u)| u.clone()).collect();
        let found = media.exists(&uris);
        out.extend(
            asked
                .iter()
                .enumerate()
                .map(|(i, (id, _))| (*id, found.get(i).copied().unwrap_or(Exists::Unknown))),
        );
    }
    out
}

struct Original {
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    uri: String,
}

impl FileHandleProvider for Original {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        let handle = match (Library::copy_name(&self.uri), &self.originals) {
            (Some(name), Some(dir)) => FileHandle::from_path(dir.join(name)),
            (Some(_), None) => return Err(std::io::Error::other("the photo is no longer there")),
            (None, _) => self
                .media
                .open(&self.uri, "")
                .map_err(std::io::Error::other)?,
        };
        handle.reader()
    }
}

fn now_secs() -> i64 {
    crate::test_seam::wall_clock_secs()
}

const SECS_PER_DAY: i64 = 86_400;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) struct DayNumber(i64);

impl DayNumber {
    fn of(secs: i64) -> Self {
        Self(secs.div_euclid(SECS_PER_DAY))
    }

    fn first_second(self) -> i64 {
        self.0 * SECS_PER_DAY
    }
}

const SECS_PER_HOUR: i64 = 3_600;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct HourNumber(i64);

impl HourNumber {
    fn now() -> Self {
        Self(now_secs().div_euclid(SECS_PER_HOUR))
    }

    fn hours_before(self, hours: i64) -> Self {
        Self(self.0 - hours)
    }

    fn first_second(self) -> i64 {
        self.0 * SECS_PER_HOUR
    }
}

fn platform_decode(
    media: &dyn Media,
    file: &FileHandle,
    long_edge: u32,
) -> Result<Option<Thumb>, String> {
    let bytes = file.read_bytes().map_err(|e| e.to_string())?;
    media.decode_image(&bytes, Some(long_edge), u64::MAX)
}

fn decode_non_raw_thumb(
    media: &dyn Media,
    file: &FileHandle,
    long_edge: u32,
    small: Option<Thumb>,
) -> Result<Thumb, String> {
    #[cfg(target_os = "android")]
    {
        if let Ok(Some(t)) = platform_decode(media, file, long_edge) {
            return Ok(t);
        }
        media::decode_thumbnail(file, long_edge).or_else(|e| small.ok_or(e))
    }
    #[cfg(not(target_os = "android"))]
    {
        let decoded = media::decode_thumbnail(file, long_edge);
        match decoded {
            Ok(t) => Ok(t),
            Err(e) => match platform_decode(media, file, long_edge)? {
                Some(t) => Ok(t),
                None => small.ok_or(e),
            },
        }
    }
}

struct AsShot;

impl EditStore for AsShot {
    fn load(&self, _: &SourceId) -> Result<Option<prism_core::edit::SavedRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

#[derive(Clone)]
pub(crate) struct Develop {
    ctx: library_batch::Ctx,
    life: crate::session::SessionLife,
}

impl Develop {
    fn of(s: &State) -> Option<Self> {
        if s.finishing_export() {
            return None;
        }
        Some(Self {
            ctx: library_batch::Ctx {
                eng: s.engine.cloned()?,
                developed_with: s.what_a_photo_opened_now_would_be_developed_with(),
                earlier_releases: s.released.everything_given_so_far(),
                platform: None,
            },
            life: s.session.life(),
        })
    }

    fn develop(
        &self,
        file: FileHandle,
        store: &dyn SavedEditStore,
        long_edge: u32,
    ) -> Result<Option<Thumb>, String> {
        library_batch::develop_thumb(&self.ctx, file, store, long_edge, || {
            let free = !self.life.ended();
            if free {
                crate::test_seam::reached(crate::test_seam::At::ThumbnailDevelopStarted);
            }
            free
        })
    }
}

#[cfg(test)]
impl Develop {
    pub(crate) fn for_a_test() -> Self {
        let keyed = crate::render::make_engine(crate::render::own_gpu().expect("tests have a GPU"))
            .expect("an engine for the test");
        Self {
            ctx: library_batch::Ctx {
                eng: Arc::new(keyed.engine),
                developed_with: Default::default(),
                earlier_releases: Default::default(),
                platform: None,
            },
            life: crate::session::SessionLife::begin(),
        }
    }
}

fn stand_in(
    media: &dyn Media,
    uri: &str,
    copy: bool,
    file: &FileHandle,
    decoded: Result<Thumb, String>,
    long_edge: u32,
) -> Option<Thumb> {
    decoded
        .ok()
        .or_else(|| (!copy).then(|| media.thumbnail(uri, long_edge).ok().flatten())?)
        .or_else(|| platform_decode(media, file, long_edge).ok().flatten())
}

fn system_thumb(
    media: &dyn Media,
    uri: &str,
    long_edge: u32,
    need: u32,
) -> Result<Result<Thumb, Option<Thumb>>, String> {
    Ok(match media.thumbnail(uri, long_edge)? {
        Some(t) if t.width.max(t.height) >= need => Ok(t),
        small => Err(small),
    })
}

const ORIENTATION_MATCH_MARGIN: f32 = 0.05;

fn stand_in_matches_aspect(thumb: &Thumb, known_aspect: Option<f32>) -> bool {
    let Some(expected) = known_aspect.filter(|a| a.is_finite() && *a > 0.0) else {
        return true;
    };
    let actual = aspect_of(thumb.width, thumb.height);
    let contradicts = (expected > 1.0 + ORIENTATION_MATCH_MARGIN
        && actual < 1.0 - ORIENTATION_MATCH_MARGIN)
        || (expected < 1.0 - ORIENTATION_MATCH_MARGIN && actual > 1.0 + ORIENTATION_MATCH_MARGIN);
    !contradicts
}

fn original_thumb(
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    p: &Photo,
    long_edge: u32,
    need: u32,
) -> impl FnOnce() -> Result<Loaded, String> + Send + 'static {
    let (uri, kind) = (p.uri.clone(), MediaKind::of("", &p.name));
    let expected_aspect = (!p.edited).then_some(p.aspect).flatten();
    move || {
        let copy = Library::copy_name(&uri);
        let file = match (copy, &originals) {
            (Some(name), Some(dir)) => FileHandle::from_path(dir.join(name)),
            (Some(_), None) => return Err("no copy".into()),
            (None, _) => media.open(&uri, "")?,
        };
        let raw = media::is_raw(kind, &file);
        let mut small = None;
        if !raw && copy.is_none() {
            match system_thumb(media.as_ref(), &uri, long_edge, need)? {
                Ok(t) => return Ok(Loaded::Done(t)),
                Err(s) => small = s,
            }
        }
        if !raw {
            let t = decode_non_raw_thumb(media.as_ref(), &file, long_edge, small)?;
            return Ok(Loaded::Done(t));
        }
        let decoded = media::decode_thumbnail(&file, long_edge);
        if decoded
            .as_ref()
            .is_ok_and(|t| t.width.max(t.height) >= need)
        {
            return decoded.map(Loaded::Done);
        }
        let shown = stand_in(
            media.as_ref(),
            &uri,
            copy.is_some(),
            &file,
            decoded,
            long_edge,
        )
        .filter(|t| stand_in_matches_aspect(t, expected_aspect));
        Ok(Loaded::Develop(
            shown,
            Box::new(move |d, bucket| d.develop(file, &AsShot, bucket)),
        ))
    }
}

fn library_thumb_job(
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    p: &Photo,
    lib: &Library,
    now: ThumbSize,
    wanted: ThumbSize,
) -> Job<Loaded> {
    let writer = lib.thumb_writer(p.id);
    let store = lib.store_for(p.id);
    let handle = FileHandle::from_provider(
        p.name.clone(),
        Original {
            media: media.clone(),
            originals: originals.clone(),
            uri: p.uri.clone(),
        },
    );
    let edited = p.edited;
    let every_decode_reads_the_whole_file = MediaKind::of("", &p.name) == MediaKind::Raw;
    let made_at = if every_decode_reads_the_whole_file {
        wanted
    } else {
        now
    };
    let make = original_thumb(media, originals, p, made_at.bucket, made_at.need);
    Box::new(move || {
        if let Some(t) = writer.read_at_least(now.bucket) {
            return Ok(Loaded::Done(t));
        }
        let bucket = made_at.bucket;
        let made = if edited {
            let shown = match writer.read_below(bucket) {
                Some(t) => Some(t),
                None => match make()? {
                    Loaded::Done(t) | Loaded::DoneAtBucket(t, _) | Loaded::Interim(t) => Some(t),
                    Loaded::Develop(shown, _) => shown,
                    Loaded::Skipped => None,
                },
            };
            Loaded::Develop(
                shown,
                Box::new(move |d, b| d.develop(handle, store.as_ref(), b)),
            )
        } else {
            make()?
        };
        Ok(match made {
            Loaded::Done(t) => {
                writer.write_from_the_original(&t, bucket)?;
                if bucket > now.bucket {
                    Loaded::DoneAtBucket(t, bucket)
                } else {
                    Loaded::Done(t)
                }
            }
            Loaded::Develop(shown, develop) => Loaded::Develop(
                shown,
                Box::new(move |d, b| {
                    let t = develop(d, b)?;
                    if let Some(t) = &t {
                        writer.write(t, b)?;
                        let small = THUMB_BUCKETS[0];
                        if b > small {
                            writer.write(&media::shrink_thumb(t, small), small)?;
                        }
                    }
                    Ok(t)
                }),
            ),
            other => other,
        })
    })
}

pub(crate) const FLIGHT_SECS: f32 = 0.3;

pub(crate) fn flight_curve() -> rune::Curve {
    rune::Curve::tween(FLIGHT_SECS, rune::Easing::cubic(0.2, 0.0, 0.0, 1.0))
}

pub(crate) fn chrome_in(e: El, dy: f32) -> El {
    e.transition(rune::Transition::offset(0.0, dy).combined(rune::Transition::opacity()))
        .transition_motion(flight_curve(), flight_curve())
}

fn flight_id(id: PhotoId) -> String {
    format!("photo-{id}")
}

pub(crate) struct Flight {
    id: PhotoId,
    image: Pixels,
    aspect: f32,
    lands: f64,
}

pub(crate) fn stage_photo(s: &State, lay: &crate::StageLayout) -> Option<El> {
    let id = photo_on_stage(s)?;
    let flight = s.lib.flight.as_ref().filter(|f| f.id == id);
    let aspect = match flight {
        _ if s.picture_on_stage().is_some() => lay.aspect,
        Some(f) => crate::geometry::Aspect::of_ratio(f.aspect),
        None => crate::geometry::Aspect::of_ratio(s.lib.library.get(id)?.aspect_or_assumed()),
    };
    let mut photo = el()
        .key(crate::library_ui::keys::STAGE_PHOTO)
        .matched(flight_id(id))
        .matched_motion(flight_curve())
        .transition(rune::Transition::none())
        .a11y_hidden();
    if let Some(f) = flight {
        photo = photo.pixels_fit(&f.image, SurfaceFit::Fill);
    }
    let z = &lay.baked;
    if !z.is_at_fit() {
        let [x, y, w, h] = z.image_rect(lay.size, aspect).to_xywh();
        return Some(photo.absolute(x, y).size(w, h));
    }
    let inset = z.inset_in(lay.size);
    let crate::geometry::StageInsets {
        top: t,
        right: r,
        bottom: b,
        left: l,
    } = z.covers_in(lay.size);
    Some(
        el().key("stage-photo-room")
            .pin(
                Some(l + inset),
                Some(t + inset),
                Some(r + inset),
                Some(b + inset),
            )
            .center()
            .transition(rune::Transition::none())
            .a11y_hidden()
            .child(photo.aspect_fit(aspect.ratio())),
    )
}

fn poll_flight(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    if let Some(y) = s.lib.restore_scroll.take()
        && s.lib.screen() == Screen::Library
    {
        tx.scroll_to_y(crate::library_ui::keys::LIBRARY_SCROLL, y);
    }
    let Some(f) = &s.lib.flight else {
        return false;
    };
    if clock < f.lands {
        tx.wake_after(Duration::from_secs_f64(f.lands - clock));
        return false;
    }
    let ours = photo_on_stage(s) == Some(f.id);
    if s.picture_on_stage().is_some() || !ours || s.lib.screen() != Screen::Editor {
        s.lib.flight = None;
        return true;
    }
    false
}

pub(crate) fn show_library(s: &mut State) {
    if s.lib.screen() == Screen::Editor
        && crate::pending_guides::defer_until_settled(s, show_library)
    {
        return;
    }
    if s.lib.screen() == Screen::Editor {
        if !s.phone() {
            s.lib.desk.editor_closed(photo_on_stage(s));
        }
        leave_editor(s);
        s.lib.restore_scroll = Some(s.lib.scroll_y.get());
    }
    s.lib.flight = None;
    s.lib.show(Screen::Library);
    s.lib.picker.sheet = None;
    s.lib.picker.copied.clear();
}

fn leave_editor(s: &mut State) {
    save_now(s);
    if let (Some(id), Some(rec), Some(key)) =
        (s.lib.editing, s.session.doc.rec(), &s.session.photo.key)
    {
        let edited = !rec.stack().is_empty();
        s.lib.library.note_opened(id, key, edited);
        if s.has_preview
            && s.session.shown.fit.crop_view().is_none()
            && !thumb_already_shows_the_open_develop(s, id)
        {
            let writer = s.lib.library.renew_thumbs(id);
            let key = ThumbKey::Library(id);
            let bucket = s.lib.thumbs.bucket(&key);
            let drawn = s.session.doc.drawn_version();
            if let Some(look) = s
                .session
                .published
                .look
                .as_ref()
                .filter(|l| l.edit_rev == drawn && l.crop_view.is_none())
            {
                s.lib.thumbs.show_now(
                    &key,
                    Thumb {
                        width: look.width,
                        height: look.height,
                        rgba: look.rgba.clone(),
                    },
                );
            }
            let (picture, make) = the_open_photos_thumb(s);
            s.lib.thumbs.push_front(
                key,
                bucket,
                Box::new(move || {
                    let full = make()?;
                    writer.replace_at_its_own_size(&full, picture)?;
                    Ok(media::shrink_thumb(&full, bucket))
                }),
            );
        }
    }
    s.end_session();
}

type MakeThumb = Box<dyn FnOnce() -> Result<Thumb, String> + Send>;

fn the_open_photos_thumb(s: &State) -> (ThumbPicture, MakeThumb) {
    let preview = s.preview.clone();
    if preview.holds_hdr()
        && let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.snapshot())
    {
        let decoded = s.session.photo.source.clone();
        return (
            ThumbPicture::WholeDevelop(s.what_the_open_photo_is_developed_with()),
            Box::new(move || {
                let _until_it_is_rendered = decoded;
                library_batch::render_prerendered_thumb(&eng, &rec)
            }),
        );
    }
    (
        picture_in_the_preview(s),
        Box::new(move || thumb_of_the_preview(&preview)),
    )
}

fn thumb_of_the_preview(preview: &crate::gpu_image::GpuImage) -> Result<Thumb, String> {
    let (width, height, rgba) = preview
        .to_rgba(&crate::readback::OffTheUiThread::on_this_worker())
        .ok_or("the preview could not be read")?;
    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or("bad preview")?;
    Ok(media::fit_thumb(
        image::DynamicImage::ImageRgba8(img),
        u32::MAX,
    ))
}

fn thumb_already_shows_the_open_develop(s: &State, id: PhotoId) -> bool {
    let a_reopen_would_develop_with = s.what_a_photo_opened_now_would_be_developed_with();
    s.lib
        .autosave
        .unchanged_since_opened(s.session.doc.content_version())
        && s.lib
            .library
            .has_thumb_of_the_develop(id, a_reopen_would_develop_with)
}

fn preview_shows_the_whole_edit(s: &State) -> bool {
    let fit = &s.session.shown.fit;
    s.has_preview
        && fit.crop_view().is_none()
        && fit.drawn() == s.session.doc.drawn_version()
        && s.hold_without().is_none()
}

fn picture_in_the_preview(s: &State) -> ThumbPicture {
    let developed_by_prism = s.session.shown.open_stage > OpenStage::Embedded;
    let rendered_by_the_engine_as_it_is_now = s.preview_asks.shows_a_final_of(s.engine.epoch());
    match developed_by_prism
        && rendered_by_the_engine_as_it_is_now
        && preview_shows_the_whole_edit(s)
    {
        true => ThumbPicture::WholeDevelop(s.what_the_open_photo_is_developed_with()),
        false => ThumbPicture::MaybeNotTheDevelop,
    }
}

pub(crate) fn keep_the_open_photos_preview_as_its_thumb(s: &State) {
    if let Some(id) = s.lib.editing
        && preview_shows_the_whole_edit(s)
    {
        let (picture, make) = the_open_photos_thumb(s);
        s.lib.library.write_the_thumb_if_outdated(id, picture, make);
    }
}

pub(crate) fn owes(s: &State) -> Option<crate::render::InFlight> {
    if s.lib.in_flight() {
        return Some(crate::render::InFlight::Library);
    }
    s.lib
        .thumbs
        .a_retry_is_due(s.clock)
        .then_some(crate::render::InFlight::ThumbnailRetry)
}

pub(crate) fn develop_the_waiting_thumbnails(s: &mut State) {
    let developer = thumbs::Developer::of(Develop::of(s), s.engine.is());
    s.lib.thumbs.queue_develops(developer);
}

pub(crate) fn poll_the_batch(s: &mut State, tx: &mut Tx) -> crate::needs::Needs {
    crate::needs::Needs::rebuild_if(poll_batch(s, tx))
}

pub(crate) fn a_batch_waits_for_the_engine(s: &State) -> bool {
    s.lib
        .batch
        .as_ref()
        .is_some_and(Batch::waits_for_the_engine)
}

pub(crate) fn a_view_build_begins(s: &State) {
    s.lib.thumbs.a_view_build_begins();
}

pub(crate) fn save_now(s: &mut State) {
    queue_save(s, true);
}

fn queue_save(s: &mut State, again: bool) {
    let (Some(id), Some(rec)) = (s.lib.editing, s.session.doc.snapshot()) else {
        return;
    };
    if !s
        .lib
        .autosave
        .take_unsaved(s.session.doc.content_version(), again)
    {
        return;
    }
    if let Some(key) = &s.session.photo.key {
        s.lib.library.note_opened(id, key, !rec.stack().is_empty());
    }
    s.lib
        .library
        .save_record(id, &rec, s.session.doc.content_version());
}

pub(crate) fn open_photo(s: &mut State, id: PhotoId) {
    let Some(photo) = s.lib.library.get(id) else {
        return;
    };
    if photo_on_stage(s) == Some(id) {
        return;
    }
    if s.lib.missing.contains(&id) {
        s.toast_what_happened(
            format!("The original of {} is missing", photo.name),
            ToastKind::Error,
        );
        return;
    }
    if let Some((why, kind)) = s.engine.why_there_is_none() {
        s.toast_what_happened(why, kind);
        return;
    }
    if Library::copy_name(&photo.uri).is_none() && !s.lib.media.access().any() {
        s.toast_what_happened("Allow photo access to open it", ToastKind::Error);
        return;
    }
    if s.finishing_export() {
        s.lib.pending_open = Some(id);
        s.toast_work_going_on("Finishing export…");
        return;
    }
    if let Some(b) = &s.lib.batch {
        let what = batch_verb(b.kind);
        s.lib.pending_open = Some(id);
        s.toast_what_happened(format!("Opens once {what} is done"), ToastKind::Info);
        return;
    }
    let handle = FileHandle::from_provider(
        photo.name.clone(),
        Original {
            media: s.lib.media.clone(),
            originals: s.lib.library.originals_dir(),
            uri: photo.uri.clone(),
        },
    );
    let persistence = crate::Persistence::in_the_library(&s.lib.library, id);
    s.lib.flight = s.lib.thumbs.shown(&ThumbKey::Library(id)).map(|image| {
        let (w, h) = image.size();
        Flight {
            id,
            aspect: aspect_of(w, h),
            image,
            lands: s.clock + f64::from(FLIGHT_SECS),
        }
    });
    s.open_photo(handle, persistence);
}

fn photo_on_stage(s: &State) -> Option<PhotoId> {
    s.lib
        .editing
        .or(s.opening.as_ref().and_then(|o| o.library_photo()))
}

pub(crate) fn opened(s: &mut State, library_photo: Option<PhotoId>) {
    s.lib.editing = library_photo;
    s.lib
        .autosave
        .opened(s.session.doc.content_version(), s.clock);
    if let (Some(id), Some(rec)) = (library_photo, s.session.doc.rec())
        && s.lib.library.has_edits_not_on_disk(id, rec)
    {
        s.lib.autosave.opened_over_edits_not_on_disk();
    }
    if let (Some(id), Some(rec), Some(key)) =
        (s.lib.editing, s.session.doc.rec(), &s.session.photo.key)
    {
        let edited = !rec.stack().is_empty();
        if s.lib.library.note_opened(id, key, edited) && edited {
            s.toast_what_happened("This photo was changed by another app", ToastKind::Info);
        }
    }
}

pub(crate) fn open_failed(s: &mut State, kind: OpenFailure, ours: bool) {
    if ours && kind == OpenFailure::Unreadable {
        s.lib.check_originals();
    }
    if s.session.doc.rec().is_none() {
        s.lib.editing = None;
        if s.lib.screen() == Screen::Editor && ours {
            s.lib.show(Screen::Library);
        }
    }
}

fn import(s: &mut State, picked: &[(String, String)], open_one: bool) {
    if picked.is_empty() {
        return;
    }
    let opens_it = open_one && picked.len() == 1;
    crate::diag::log(format!(
        "import count={} open_one={} opens_it={}",
        picked.len(),
        open_one,
        opens_it
    ));
    let then = match opens_it {
        true => OncePlaced::Nothing,
        false => OncePlaced::SayImportedIfNoneSkipped {
            asked: picked.len(),
        },
    };
    let ids = s.lib.add_photos(picked, then);
    let skipped = picked.len() - ids.len();
    s.lib.show(Screen::Library);
    if opens_it {
        if let Some(id) = s.lib.library.id_of(&picked[0].0) {
            s.lib.missing.remove(&id);
            open_photo(s, id);
        }
        return;
    }
    if skipped > 0 {
        s.toast_what_happened(format!("{skipped} already in the library"), ToastKind::Info);
    }
}

fn delete_selected(s: &mut State) {
    s.lib.confirm = None;
    let n = s.lib.selection.len();
    let ids = s.lib.selection.ids().to_vec();
    let on_stage = photo_on_stage(s).is_some_and(|id| ids.contains(&id));
    let can_be_undone = !s.phone();
    if can_be_undone {
        if on_stage {
            save_now(s);
            close_the_removed_photo(s);
        }
        s.lib.library.set_aside(&ids);
        s.lib
            .desk
            .undo_steps
            .push(desk::undo::UndoStep::Removal(ids.clone()));
    } else {
        if on_stage {
            close_the_removed_photo(s);
        }
        s.lib.library.remove_many(&ids);
    }
    desk::leaving::fade_out_the_tiles_that_left(s);
    for id in ids {
        s.lib.missing.remove(&id);
        s.lib.unknown.remove(&id);
        s.lib.thumbs.remove(&ThumbKey::Library(id));
    }
    stop_selecting(s);
    let how_to_undo = if can_be_undone {
        " · Ctrl+Z undoes"
    } else {
        ""
    };
    s.toast_what_happened(
        format!(
            "Removed {n} photo{} from the library{how_to_undo}",
            plural(n)
        ),
        ToastKind::Info,
    );
}

fn close_the_removed_photo(s: &mut State) {
    s.end_session();
    s.lib.autosave = Autosave::default();
}

fn long_press_photo(s: &mut State, id: PhotoId) {
    if s.lib.batch.is_some() {
        return;
    }
    if !s.lib.selecting {
        s.lib.selecting = true;
        s.lib.selection.clear();
    }
    s.lib.selection.insert(id);
    s.feel(crate::haptics::Feel::PickedUp);
}

fn toggle_selected(s: &mut State, id: PhotoId) {
    s.lib.selection.toggle(id);
}

fn select_all(s: &mut State) {
    let ids: Vec<PhotoId> = s.lib.library.placed().map(|p| p.id).collect();
    s.lib.selection.set_all(ids);
}

fn carry_out_once_placed(s: &mut State, placed: PlacedImport) {
    let n = placed.added.len();
    match placed.then {
        OncePlaced::Nothing => {}
        OncePlaced::SayImportedIfNoneSkipped { asked } => {
            if n == asked {
                s.toast_what_happened(format!("Imported {n} photo{}", plural(n)), ToastKind::Info);
            }
        }
        OncePlaced::SayAddedFrom { folder } => {
            if n > 0 {
                s.toast_what_happened(
                    format!(
                        "Added {n} photo{} from {}",
                        plural(n),
                        desk::folder_name(&folder)
                    ),
                    ToastKind::Info,
                );
            }
        }
        OncePlaced::SelectAndFocus {
            uris,
            unless_changed_since,
        } => {
            if !unless_changed_since.still_stands(&s.lib) {
                return;
            }
            let lib = &s.lib.library;
            let ids: Vec<PhotoId> = uris
                .iter()
                .filter_map(|uri| lib.id_of(uri))
                .filter(|&id| !lib.is_held(id))
                .collect();
            s.lib.selection.set_all(ids.iter().copied());
            s.lib.desk.focus = ids.first().copied();
        }
    }
}

fn stop_selecting(s: &mut State) {
    s.lib.selecting = false;
    s.lib.selection.clear();
}

pub(crate) fn on_back(s: &mut State) -> bool {
    match s.lib.screen() {
        Screen::Library => {
            if s.lib.confirm.take().is_none() {
                if !s.lib.selecting {
                    return false;
                }
                stop_selecting(s);
            }
        }
        Screen::Picker => {
            if s.lib.picker.sheet.take().is_none() {
                show_library(s);
            }
        }
        Screen::Settings => crate::settings_ui::back(s),
        Screen::Editor => show_library(s),
    }
    true
}

pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> crate::needs::Needs {
    let mut changed = false;
    if s.lib.pending_open.is_some() && !s.finishing_export() && s.lib.batch.is_none() {
        let id = s.lib.pending_open.take().expect("checked");
        open_photo(s, id);
        changed = true;
    }
    if let Some((listing, r)) = s.lib.picker.loading.take() {
        let p = &mut s.lib.picker;
        match r {
            Ok(items) => {
                p.albums = media::albums(&items);
                if p.album
                    .as_ref()
                    .is_some_and(|a| !p.albums.iter().any(|x| x.id == *a))
                {
                    p.album = None;
                }
                p.by_uri = items
                    .iter()
                    .enumerate()
                    .map(|(i, it)| (it.uri.clone(), i))
                    .collect();
                p.items = Some(items);
                p.listed = listing;
            }
            Err(e) => p.error = Some(e),
        }
        s.lib.refilter();
        changed = true;
    }
    changed |= land_checks(s, clock, tx);
    changed |= batch::land_the_export_check(s);
    changed |= land_writes(s, clock);
    if let Some(wait) = s.lib.library.retry_records_not_on_disk(clock) {
        tx.wake_after(wait);
    }
    if !s.phone() {
        changed |= desk::poll(s, clock, tx);
    }
    changed |= land_the_import_copies(s);
    if s.lib.screen() == Screen::Picker && s.lib.picker.items.is_none() {
        if s.lib.media.access().any() {
            if !s.lib.picker.loading.is_pending() && s.lib.picker.error.is_none() {
                load_items(s);
                changed = true;
            }
        } else {
            tx.wake_after(ACCESS_RECHECK_INTERVAL);
        }
    }
    autosave(s, clock, tx);
    changed |= poll_flight(s, clock, tx);
    let (any, landed) = s.lib.thumbs.land(clock, tx);
    changed |= any;
    let media = s.lib.media.clone();
    let originals = s.lib.library.originals_dir();
    develop_the_waiting_thumbnails(s);
    let (lib, picker) = (&s.lib.library, &s.lib.picker);
    let ready = lib.thumbs_ready();
    s.lib.thumbs.queue_wanted(clock, tx, |key, now, wanted| {
        if !ready {
            return None;
        }
        match key {
            ThumbKey::Media(uri) => {
                let item = picker
                    .by_uri
                    .get(uri)
                    .and_then(|&i| picker.items.as_ref()?.get(i));
                let kind = item.map_or(MediaKind::Other, |it| it.kind);
                let cache = item.and_then(|it| lib.pick_thumb(uri, it.modified, now.bucket));
                Some(pick_thumb_job(
                    media.clone(),
                    uri.clone(),
                    kind,
                    item.is_some(),
                    cache,
                    now.bucket,
                    now.need,
                ))
            }
            &ThumbKey::Library(id) => Some(library_thumb_job(
                media.clone(),
                originals.clone(),
                lib.get(id)?,
                lib,
                now,
                wanted,
            )),
        }
    });
    for (key, w, h) in landed {
        if let ThumbKey::Library(id) = key {
            s.lib.aspect_found.push((id, Some(aspect_of(w, h))));
        }
    }
    for (_, r) in s.lib.aspect_jobs.take_done() {
        match r {
            Ok(read) => s.lib.land_aspects(read),
            Err(_) => s.lib.fail_aspects(),
        }
    }
    changed |= crate::settings_ui::land_folder_pick(s, tx);
    changed |= s.lib.commit_aspects(clock, tx);
    changed |= s.lib.place_pieces_read(clock, tx);
    let placed = s.lib.library.take_newly_placed();
    if !placed.is_empty() {
        s.lib.originals.waiting.extend(placed);
        keep_the_phone_library_at_its_top_if_it_was(s, tx);
    }
    s.lib.check_the_originals_placed();
    s.lib.read_aspects();
    for placed in s.lib.library.take_placed_imports() {
        changed = true;
        carry_out_once_placed(s, placed);
    }
    let gpu_busy = s.lib.thumbs.in_flight() || s.bakes.in_flight();
    changed |= s
        .lib
        .reading_spinner
        .advance(s.lib.library.holds_any(), gpu_busy, clock, tx);
    crate::needs::Needs::rebuild_if(changed)
}

const SCROLLED_LESS_THAN_THIS_IS_AT_THE_TOP: f32 = 0.5;

fn keep_the_phone_library_at_its_top_if_it_was(s: &State, tx: &mut Tx) {
    if s.phone()
        && s.lib.screen() == Screen::Library
        && s.lib.scroll_y.get() < SCROLLED_LESS_THAN_THIS_IS_AT_THE_TOP
    {
        tx.scroll_to_y(crate::library_ui::keys::LIBRARY_SCROLL, 0.0);
    }
}

enum OriginalsAsked {
    EveryPlacedPhoto,
    These(Vec<PhotoId>),
}

struct OriginalsCheck {
    answers: Background<Vec<(PhotoId, Exists)>>,
    waiting: Vec<PhotoId>,
}

impl OriginalsCheck {
    fn every_placed_photo(&mut self) -> Option<OriginalsAsked> {
        self.waiting.clear();
        Some(OriginalsAsked::EveryPlacedPhoto)
    }

    fn the_waiting_pieces(&mut self) -> Option<OriginalsAsked> {
        if self.waiting.is_empty() || self.answers.in_flight() {
            return None;
        }
        Some(OriginalsAsked::These(std::mem::take(&mut self.waiting)))
    }

    fn in_flight(&self) -> bool {
        self.answers.in_flight() || !self.waiting.is_empty()
    }
}

fn land_checks(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(found) = s.lib.originals.answers.take() {
        let lib = &mut s.lib;
        for (id, e) in found {
            match e {
                Exists::Present => {
                    lib.missing.remove(&id);
                    lib.unknown.remove(&id);
                }
                Exists::Gone => {
                    lib.missing.insert(id);
                    lib.unknown.remove(&id);
                }
                Exists::Unknown => {
                    lib.unknown.insert(id);
                }
            }
        }
        if lib.unknown.is_empty() {
            lib.recheck_wait = MISSING_RECHECK_FIRST_DELAY_SECS;
        } else if lib.asking_again_could_answer() {
            lib.recheck = Some(clock + lib.recheck_wait);
            lib.recheck_wait = (lib.recheck_wait * 2.0).min(MISSING_RECHECK_MAX_DELAY_SECS);
        }
        changed = true;
    }
    s.lib.check_the_originals_placed();
    if s.lib.screen() != Screen::Library {
        return changed;
    }
    let now = (s.lib.media.access(), s.lib.media.resumes());
    if now != s.lib.checked {
        s.lib.checked = now;
        s.lib.recheck_wait = MISSING_RECHECK_FIRST_DELAY_SECS;
        s.lib.check_originals();
        changed = true;
    } else if let Some(at) = s.lib.recheck {
        if clock >= at {
            s.lib.check_originals();
        } else {
            tx.wake_after(Duration::from_secs_f64(at - clock));
        }
    }
    changed
}

fn land_the_import_copies(s: &mut State) -> bool {
    let copied = s.lib.copying.take_done();
    let landed = !copied.is_empty();
    for (_, r) in copied {
        match r {
            Ok(picked) if s.lib.screen() == Screen::Picker => {
                s.lib.picker.copied.extend(picked);
                import_picked(s);
            }
            Ok(picked) => import(s, &picked, false),
            Err(e) => s.toast_what_happened(format!("Import failed: {e}"), ToastKind::Error),
        }
    }
    landed
}

pub(crate) fn land_what_finished_but_was_not_taken(s: &mut State) {
    batch::land_batch(s);
    land_the_import_copies(s);
}

fn edits_not_saved(s: &mut State, write: LibraryWrite, why: String, clock: f64) {
    let message = format!("Edits not saved: {why}");
    if s.lib.library.record_write_failed(write, why, clock) == FailureCause::New {
        s.toast_what_happened(message, ToastKind::Error);
    }
}

pub(crate) fn land_writes(s: &mut State, clock: f64) -> bool {
    let mut changed = false;
    for (job, r) in s.lib.library.take_written() {
        match r {
            Ok(Written::Record { queued_by }) => {
                s.lib.library.record_write_landed(LibraryWrite::ARecord);
                if let Some(by) = queued_by
                    && s.lib.editing == Some(by.photo)
                {
                    s.lib.autosave.landed_in_the_order_queued(by.rev);
                }
            }
            Ok(Written::RecordRemoved) => {
                s.lib.library.record_write_landed(LibraryWrite::ARemoval);
            }
            Ok(Written::RecordWriteFailed { why }) => {
                edits_not_saved(s, LibraryWrite::ARecord, why, clock);
                changed = true;
            }
            Ok(Written::RecordRemovalFailed { why }) => {
                edits_not_saved(s, LibraryWrite::ARemoval, why, clock);
                changed = true;
            }
            Ok(Written::Library) => {
                s.lib.library.record_write_landed(LibraryWrite::TheLibrary);
            }
            Ok(Written::Upright) => changed = true,
            Ok(_) => {}
            Err(why) if job == WriterJob::Library && s.lib.library.holds_removals() => {
                let cause =
                    s.lib
                        .library
                        .record_write_failed(LibraryWrite::TheLibrary, why.clone(), clock);
                if cause == FailureCause::New {
                    s.toast_what_happened(why, ToastKind::Error);
                }
                changed = true;
            }
            Err(e) => {
                s.toast_what_happened(e, ToastKind::Error);
                changed = true;
            }
        }
    }
    changed
}

fn autosave(s: &mut State, clock: f64, tx: &mut Tx) {
    if s.lib.editing.is_none() || s.session.doc.rec().is_none() {
        return;
    }
    let in_gesture = s.session.doc.history().in_gesture();
    match s
        .lib
        .autosave
        .due(s.session.doc.content_version(), in_gesture, clock)
    {
        SaveDue::Now => queue_save(s, false),
        SaveDue::After(wait) => tx.wake_after(wait),
        SaveDue::Never => {}
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

#[cfg(test)]
impl State {
    pub(crate) fn lib_thumb_bucket(&self, key: &ThumbKey) -> Option<u32> {
        self.lib.thumbs.loaded_bucket(key)
    }

    pub(crate) fn lib_thumb_key(&self, key: &ThumbKey) -> Option<Pixels> {
        self.lib.thumbs.pixels_of(key)
    }

    pub(crate) fn lib_thumb(&self, id: PhotoId) -> Option<Pixels> {
        self.lib.thumbs.pixels_of(&ThumbKey::Library(id))
    }

    pub(crate) fn lib_thumb_waits_for_its_retry(&self, id: PhotoId) -> bool {
        self.lib.thumbs.waits_for_its_retry(&ThumbKey::Library(id))
    }
}

#[cfg(test)]
pub(crate) fn source_of(s: &State, id: PhotoId) -> Option<prism_core::edit::SourceId> {
    s.lib
        .library
        .get(id)?
        .source
        .clone()
        .map(prism_core::edit::SourceId)
}

pub(crate) mod keys {
    use crate::library::PhotoId;

    pub(crate) const ALBUM_FILES: &str = "album-files";
    pub(crate) const COULD_NOT_LOAD: &str = "could-not-load";
    pub(crate) const DESK_LIB_EMPTY: &str = "desk-lib-empty";
    pub(crate) const DESK_LIB_INFO_NAME: &str = "desk-lib-info-name";
    pub(crate) const DESK_LIB_SELECTION_BAR: &str = "desk-lib-selection-bar";
    pub(crate) const LIBRARY_ACTIONS: &str = "library-actions";
    pub(crate) const LIBRARY_ADD: &str = "library-add";
    pub(crate) const LIBRARY_BATCH: &str = "library-batch";
    pub(crate) const LIBRARY_EMPTY: &str = "library-empty";
    pub(crate) const LIBRARY_NO_ACCESS: &str = "library-no-access";
    pub(crate) const LIBRARY_READING: &str = "library-reading";
    pub(crate) const LIBRARY_READING_SPINNER: &str = "library-reading-spinner";
    pub(crate) const LIBRARY_SCROLL: &str = "library-scroll";
    pub(crate) const LIBRARY_SETTINGS: &str = "library-settings";
    pub(crate) const LIBRARY_SETTINGS_DOT: &str = "library-settings-dot";
    pub(crate) const PICKER_ACCESS: &str = "picker-access";
    pub(crate) const PICKER_LOCATION: &str = "picker-location";
    pub(crate) const STAGE_PHOTO: &str = "stage-photo";

    pub(crate) fn lib_image(id: PhotoId) -> String {
        format!("lib-image-{id}")
    }

    pub(crate) fn desk_lib_item(index: usize) -> String {
        format!("desk-lib-item-{index}")
    }
}

#[cfg(test)]
mod tests;
