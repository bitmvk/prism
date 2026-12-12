use crate::autosave::{Autosave, SaveDue};
use crate::document::ContentVersion;
use crate::bento::{self, Band, Layout};
use crate::jobs::{AppWake, Background, Job, Jobs};
use crate::library::{self, FailureCause, Library, Photo, PhotoId, THUMB_BUCKETS, Written};
use crate::library_batch::{self, Copied, Done, LeftOut};
use crate::media::{self, Access, Album, Exists, Media, MediaItem, MediaKind, Thumb};
use crate::{
    OpenFailure, State, ToastKind, header_button, icon, modal_layers, pill_button,
    value_entry,
};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, El, FileDialogOptions, FileHandle, FileHandleProvider, GrowthSpec, Pixels,
    ScrollSpec, SurfaceFit, Tx, col, el, row, text,
};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use prism_core::edit::{EditRecord, SourceId};
use prism_core::io::{EditStore, IoError};
use std::time::Duration;

pub(crate) mod desk;
mod thumbs;

pub(crate) use thumbs::ThumbKey;
use thumbs::{Loaded, Thumbs};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Library,
    Picker,
    Settings,
    Editor,
}

const PICKER_COLS: usize = 4;
const INITIAL_LIBRARY_WIDTH: f32 = 390.0;
const UNKNOWN_ASPECT: f32 = 1.0;
const PHOTOS_PER_ASPECT_JOB: usize = 64;
const ASPECT_COMMIT_INTERVAL: Duration = Duration::from_millis(300);
const BATCH_FAILURES_NAMED: usize = 3;
const BATCH_JOBS_AT_ONCE: usize = 1;
const GRID_GAP: f32 = 2.0;
const LIBRARY_GRID_ROOM_FOR_ADD_BUTTON: f32 = 96.0;
const ACCESS_RECHECK_INTERVAL: Duration = Duration::from_millis(600);
const MISSING_RECHECK_FIRST_DELAY_SECS: f64 = 5.0;
const MISSING_RECHECK_MAX_DELAY_SECS: f64 = 120.0;
const DAY_SECS: i64 = 24 * 60 * 60;
const SMALLEST_BUCKET_ON_SCREEN_PX: f32 = 0.0;


#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Within {
    #[default]
    Any,
    Days30,
    Year,
}

impl Within {
    const ALL: [Within; 3] = [Self::Any, Self::Days30, Self::Year];

    fn label(self) -> &'static str {
        match self {
            Self::Any => "Any time",
            Self::Days30 => "Last 30 days",
            Self::Year => "Last 12 months",
        }
    }

    fn secs(self) -> Option<i64> {
        match self {
            Self::Any => None,
            Self::Days30 => Some(30 * DAY_SECS),
            Self::Year => Some(365 * DAY_SECS),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    pub(crate) kinds: BTreeSet<MediaKind>,
    pub(crate) not_imported: bool,
    pub(crate) within: Within,
}

impl Filter {
    fn is_active(&self) -> bool {
        *self != Filter::default()
    }
}

pub(crate) struct Picker {
    pub(crate) items: Option<Vec<MediaItem>>,
    by_uri: HashMap<String, usize>,
    pub(crate) albums: Vec<Album>,
    loading: Background<Result<Vec<MediaItem>, String>>,
    pub(crate) error: Option<String>,
    asked: bool,
    pub(crate) album: Option<String>,
    pub(crate) sheet: Option<PickerSheet>,
    pub(crate) filter: Filter,
    pub(crate) visible: Vec<usize>,
    pub(crate) selected: Vec<String>,
    pub(crate) copied: Vec<(String, String)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum LibraryConfirm {
    Delete,
    Reset,
    Paste { edited: usize },
    Export { missing_tools: usize },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PickerSheet {
    Albums,
    Filter,
}

impl Picker {
    fn toggle_sheet(&mut self, sheet: PickerSheet) {
        self.sheet = (self.sheet != Some(sheet)).then_some(sheet);
    }

    fn close_albums(&mut self) {
        if self.sheet == Some(PickerSheet::Albums) {
            self.sheet = None;
        }
    }

    fn new(wake: &AppWake) -> Self {
        Self {
            items: None,
            by_uri: HashMap::new(),
            albums: Vec::new(),
            loading: wake.background(),
            error: None,
            asked: false,
            album: None,
            sheet: None,
            filter: Filter::default(),
            visible: Vec::new(),
            selected: Vec::new(),
            copied: Vec::new(),
        }
    }
}

struct Placing {
    ids: Vec<PhotoId>,
    waiting: HashSet<PhotoId>,
    toast: Option<String>,
}

#[derive(Default)]
struct Bento {
    layout: Layout,
    key: u64,
    bands: Rc<Vec<Band>>,
    ids: Rc<Vec<PhotoId>>,
}

#[derive(Default)]
pub(crate) struct Selection {
    order: Vec<PhotoId>,
    set: HashSet<PhotoId>,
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

    fn insert(&mut self, id: PhotoId) {
        if self.set.insert(id) {
            self.order.push(id);
        }
    }

    fn toggle(&mut self, id: PhotoId) {
        if self.set.remove(&id) {
            self.order.retain(|x| *x != id);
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

    fn clear(&mut self) {
        self.order.clear();
        self.set.clear();
    }
}

fn aspect_of(w: u32, h: u32) -> f32 {
    w.max(1) as f32 / h.max(1) as f32
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BatchKind {
    Export,
    Paste,
    Reset,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NotStarted {
    StoppedBeforeItsTurn,
    EngineGone,
}

pub(crate) struct Batch {
    pub(crate) kind: BatchKind,
    todo: VecDeque<PhotoId>,
    pub(crate) total: usize,
    pub(crate) done: usize,
    skipped: Vec<NotStarted>,
    failed: Vec<String>,
    warnings: usize,
    in_flight: usize,
    copied: Option<Arc<Copied>>,
    also_reset: usize,
    heic_as_jpeg: bool,
}

impl Batch {
    fn handled(&self) -> usize {
        self.done + self.skipped.len() + self.failed.len()
    }

    fn has_room_for_a_job(&self) -> bool {
        self.in_flight < BATCH_JOBS_AT_ONCE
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
    missing_check: Background<Vec<(PhotoId, Exists)>>,
    recheck: Option<f64>,
    recheck_wait: f64,
    checked: (Access, u64),
    pub(crate) selecting: bool,
    pub(crate) selection: Selection,
    pub(crate) confirm: Option<LibraryConfirm>,
    pub(crate) copied: Option<Arc<Copied>>,
    pub(crate) batch: Option<Batch>,
    batch_jobs: Jobs<PhotoId, Done>,
    aspect_todo: VecDeque<PhotoId>,
    aspect_asked: HashSet<PhotoId>,
    aspect_jobs: Jobs<String, Vec<(PhotoId, Option<f32>)>>,
    aspect_reading: Vec<PhotoId>,
    placing: Vec<Placing>,
    placed_toasts: Vec<String>,
    aspect_found: Vec<(PhotoId, f32)>,
    aspect_committed: Option<f64>,
    bento: RefCell<Bento>,
    access_asked: bool,
    copying: Jobs<String, Vec<(String, String)>>,
    copy_batches: u64,
    pub(crate) picker: Picker,
    thumbs: Thumbs,
    pub(crate) desk: desk::Desk,
    flight: Option<Flight>,
    scroll_y: Rc<std::cell::Cell<f32>>,
    restore_scroll: Option<f32>,
}

impl LibraryUi {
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
            missing_check: wake.background(),
            recheck: None,
            recheck_wait: MISSING_RECHECK_FIRST_DELAY_SECS,
            checked,
            selecting: false,
            selection: Selection::default(),
            confirm: None,
            copied: None,
            batch: None,
            batch_jobs: wake.pool("prism-batch", BATCH_JOBS_AT_ONCE),
            aspect_todo: VecDeque::new(),
            aspect_asked: HashSet::new(),
            aspect_jobs: wake.pool("prism-aspects", 1),
            aspect_found: Vec::new(),
            aspect_committed: None,
            aspect_reading: Vec::new(),
            placing: Vec::new(),
            placed_toasts: Vec::new(),
            bento: RefCell::new(Bento::default()),
            access_asked: false,
            copying: wake.pool("prism-copy", 1),
            copy_batches: 0,
            picker: Picker::new(wake),
            thumbs: Thumbs::new(wake),
            desk: desk::Desk::new(wake),
            flight: None,
            scroll_y: Rc::default(),
            restore_scroll: None,
        };
        ui.check_originals();
        let unknown: Vec<PhotoId> = ui
            .library
            .photos()
            .iter()
            .filter(|p| p.aspect.is_none())
            .map(|p| p.id)
            .collect();
        ui.want_aspects(&unknown, false);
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
    }

    fn want_aspects(&mut self, ids: &[PhotoId], first: bool) {
        let new: Vec<PhotoId> = ids
            .iter()
            .copied()
            .filter(|id| self.aspect_asked.insert(*id))
            .collect();
        if first {
            for id in new.into_iter().rev() {
                self.aspect_todo.push_front(id);
            }
        } else {
            self.aspect_todo.extend(new);
        }
    }

    fn read_aspects(&mut self) {
        let busy = self.thumbs.loading() || self.batch.is_some();
        if self.aspect_jobs.busy() || (busy && self.placing.is_empty()) {
            return;
        }
        let mut files = Vec::new();
        while files.len() < PHOTOS_PER_ASPECT_JOB
            && let Some(id) = self.aspect_todo.pop_front()
        {
            if let Some(p) = self.library.get(id).filter(|p| p.aspect.is_none()) {
                let file = Original {
                    media: self.media.clone(),
                    originals: self.library.originals_dir(),
                    uri: p.uri.clone(),
                };
                files.push((id, FileHandle::from_provider(p.name.clone(), file)));
            }
        }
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

    fn place(&mut self, ids: &[PhotoId], toast: Option<String>) -> Option<String> {
        let library = &self.library;
        let waiting: HashSet<PhotoId> = ids
            .iter()
            .copied()
            .filter(|id| library.get(*id).is_some_and(|p| p.aspect.is_none()))
            .collect();
        if waiting.is_empty() {
            return toast;
        }
        self.placing.push(Placing {
            ids: ids.to_vec(),
            waiting,
            toast,
        });
        None
    }

    fn land_aspects(&mut self, read: Vec<(PhotoId, Option<f32>)>) {
        self.aspect_reading.clear();
        for (id, aspect) in read {
            for p in &mut self.placing {
                p.waiting.remove(&id);
            }
            if let Some(a) = aspect {
                self.aspect_found.push((id, a));
            }
        }
    }

    fn fail_aspects(&mut self) {
        let read = std::mem::take(&mut self.aspect_reading);
        self.land_aspects(read.into_iter().map(|id| (id, None)).collect());
    }

    fn release_placed(&mut self) -> bool {
        let library = &self.library;
        for p in &mut self.placing {
            p.ids.retain(|id| library.get(*id).is_some());
            p.waiting
                .retain(|id| library.get(*id).is_some_and(|p| p.aspect.is_none()));
        }
        let before = self.placing.len();
        let toasts = &mut self.placed_toasts;
        self.placing.retain_mut(|p| {
            if !p.waiting.is_empty() {
                return true;
            }
            toasts.extend(p.toast.take());
            false
        });
        self.placing.len() != before
    }

    fn held(&self) -> HashSet<PhotoId> {
        self.placing.iter().flat_map(|p| p.ids.iter().copied()).collect()
    }

    fn commit_aspects(&mut self, clock: f64, tx: &mut Tx) -> bool {
        let placed = self.release_placed();
        if self.aspect_found.is_empty() {
            return placed;
        }
        if let Some(at) = self.aspect_committed
            && !placed
        {
            let since = Duration::from_secs_f64((clock - at).max(0.0));
            if since < ASPECT_COMMIT_INTERVAL {
                tx.wake_after(ASPECT_COMMIT_INTERVAL - since);
                return false;
            }
        }
        self.library
            .set_aspects(&std::mem::take(&mut self.aspect_found));
        self.aspect_committed = Some(clock);
        true
    }

    fn bento_bands(&self) -> (Rc<Vec<Band>>, Rc<Vec<PhotoId>>) {
        let b = self.bento.borrow();
        (b.bands.clone(), b.ids.clone())
    }

    fn bands(&self, width: f32) -> Rc<Vec<Band>> {
        let held = self.held();
        let photos: Vec<&Photo> = self
            .library
            .photos()
            .iter()
            .filter(|p| !held.contains(&p.id))
            .collect();
        let aspects: Vec<f32> = photos
            .iter()
            .map(|p| p.aspect.unwrap_or(UNKNOWN_ASPECT))
            .collect();
        let key = {
            use std::hash::{Hash, Hasher};
            let mut h = std::collections::hash_map::DefaultHasher::new();
            width.to_bits().hash(&mut h);
            for (p, a) in photos.iter().zip(&aspects) {
                (p.id, a.to_bits()).hash(&mut h);
            }
            h.finish()
        };
        let mut b = self.bento.borrow_mut();
        if b.key != key || (b.bands.is_empty() && !photos.is_empty()) {
            b.bands = Rc::new(b.layout.update(&aspects, width));
            b.ids = Rc::new(photos.iter().map(|p| p.id).collect());
            b.key = key;
        }
        b.bands.clone()
    }

    fn check_originals(&mut self) {
        let photos: Vec<(PhotoId, String)> = self
            .library
            .photos()
            .iter()
            .map(|p| (p.id, p.uri.clone()))
            .collect();
        self.recheck = None;
        if photos.is_empty() {
            return;
        }
        let media = self.media.clone();
        let originals = self.library.originals_dir();
        self.missing_check.request(move || {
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
        });
    }

    #[cfg(test)]
    pub(crate) fn unknown(&self) -> &HashSet<PhotoId> {
        &self.unknown
    }

    pub(crate) fn in_flight(&self) -> bool {
        self.library.writing()
            || self.missing_check.in_flight()
            || self.copying.busy()
            || self.batch_jobs.busy()
            || self.aspect_jobs.busy()
            || !self.aspect_todo.is_empty()
            || !self.aspect_found.is_empty()
            || self.picker.loading.in_flight()
            || self.thumbs.in_flight()
            || self.desk.in_flight()
    }

    pub(crate) fn refilter(&mut self) {
        let p = &mut self.picker;
        let Some(items) = &p.items else {
            p.visible.clear();
            return;
        };
        let now = now_secs();
        let lib = &self.library;
        p.visible = items
            .iter()
            .enumerate()
            .filter(|(_, it)| p.album.as_ref().is_none_or(|a| *a == it.album_id))
            .filter(|(_, it)| p.filter.kinds.is_empty() || p.filter.kinds.contains(&it.kind))
            .filter(|(_, it)| !p.filter.not_imported || !lib.contains_uri(&it.uri))
            .filter(|(_, it)| p.filter.within.secs().is_none_or(|s| it.date >= now - s))
            .map(|(i, _)| i)
            .collect();
    }

    fn uses_media(&self) -> bool {
        self.library
            .photos()
            .iter()
            .any(|p| Library::copy_name(&p.uri).is_none())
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
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn pick_thumb_job(
    media: Arc<dyn Media>,
    uri: String,
    kind: MediaKind,
    listed: bool,
    cache: Option<PathBuf>,
    bucket: u32,
    need: u32,
) -> Job<Loaded> {
    Box::new(move || {
        let raw = match listed {
            true => kind == MediaKind::Raw,
            false => media::is_raw(kind, &media.open(&uri, "")?),
        };
        let mut small = None;
        if !raw {
            match system_thumb(media.as_ref(), &uri, bucket, need)? {
                Ok(t) => return Ok(Loaded::Done(t)),
                Err(s) => small = s,
            }
        }
        if let Some((width, height, rgba)) = cache.as_deref().and_then(library::read_thumb) {
            return Ok(Loaded::Done(Thumb {
                width,
                height,
                rgba,
            }));
        }
        let file = media.open(&uri, "")?;
        let t = match media::decode_thumbnail(&file, bucket) {
            Ok(t) => t,
            Err(e) if raw => {
                return media.thumbnail(&uri, bucket)?.map(Loaded::Done).ok_or(e);
            }
            Err(e) => match platform_decode(media.as_ref(), &file, bucket)? {
                Some(t) => t,
                None => return small.map(Loaded::Done).ok_or(e),
            },
        };
        if let Some(path) = &cache
            && let Err(e) = library::write_thumb(path, t.width, t.height, &t.rgba)
        {
            eprintln!("prism: can't keep a picker thumbnail: {e}");
        }
        Ok(Loaded::Done(t))
    })
}

fn platform_decode(
    media: &dyn Media,
    file: &FileHandle,
    long_edge: u32,
) -> Result<Option<Thumb>, String> {
    let bytes = file.read_bytes().map_err(|e| e.to_string())?;
    media.decode_image(&bytes, Some(long_edge), u64::MAX)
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
                raw_tools: s.raw_tools(),
                platform: None,
            },
            life: s.session.life(),
        })
    }

    fn develop(
        &self,
        file: FileHandle,
        store: &dyn EditStore,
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

fn original_thumb(
    media: Arc<dyn Media>,
    originals: Option<PathBuf>,
    p: &Photo,
    long_edge: u32,
    need: u32,
) -> impl FnOnce() -> Result<Loaded, String> + Send + 'static {
    let (uri, kind) = (p.uri.clone(), MediaKind::of("", &p.name));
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
        let decoded = media::decode_thumbnail(&file, long_edge);
        if !raw {
            let t = match decoded {
                Ok(t) => t,
                Err(e) => match platform_decode(media.as_ref(), &file, long_edge)? {
                    Some(t) => t,
                    None => small.ok_or(e)?,
                },
            };
            return Ok(Loaded::Done(t));
        }
        if decoded
            .as_ref()
            .is_ok_and(|t| t.width.max(t.height) >= need)
        {
            return decoded.map(Loaded::Done);
        }
        let shown = stand_in(media.as_ref(), &uri, copy.is_some(), &file, decoded, long_edge);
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
    bucket: u32,
    need: u32,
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
    let make = original_thumb(media, originals, p, bucket, need);
    Box::new(move || {
        if let Some(t) = writer.read_at_least(bucket) {
            return Ok(Loaded::Done(t));
        }
        let made = if edited {
            let shown = match writer.read_below(bucket) {
                Some(t) => Some(t),
                None => match make()? {
                    Loaded::Done(t) | Loaded::Interim(t) => Some(t),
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
                writer.write(&t, bucket)?;
                Loaded::Done(t)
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
        _ if s.has_preview => lay.aspect,
        Some(f) => crate::geometry::Aspect::of_ratio(f.aspect),
        None => crate::geometry::Aspect::of_ratio(s.lib.library.get(id)?.aspect.unwrap_or(UNKNOWN_ASPECT)),
    };
    let mut photo = el()
        .key("stage-photo")
        .matched(flight_id(id))
        .matched_motion(flight_curve())
        .transition(rune::Transition::none())
        .a11y_hidden();
    if let Some(f) = flight {
        photo = photo.pixels_fit(&f.image, SurfaceFit::Fill);
    }
    let z = &lay.baked;
    if z.is_zoomed() {
        let [x, y, w, h] = z.image_rect(lay.size, aspect).to_xywh();
        return Some(photo.absolute(x, y).size(w, h));
    }
    let inset = z.inset_in(lay.size);
    let crate::geometry::StageInsets { top: t, right: r, bottom: b, left: l } = z.covers_in(lay.size);
    Some(
        el().key("stage-photo-room")
            .pin(Some(l + inset), Some(t + inset), Some(r + inset), Some(b + inset))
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
        tx.scroll_to_y("library-scroll", y);
    }
    let Some(f) = &s.lib.flight else {
        return false;
    };
    if clock < f.lands {
        tx.wake_after(Duration::from_secs_f64(f.lands - clock));
        return false;
    }
    let ours = photo_on_stage(s) == Some(f.id);
    if s.has_preview || !ours || s.lib.screen() != Screen::Editor {
        s.lib.flight = None;
        return true;
    }
    false
}

pub(crate) fn show_library(s: &mut State) {
    if s.lib.screen() == Screen::Editor && crate::pending_guides::defer_until_settled(s, show_library) {
        return;
    }
    if s.lib.screen() == Screen::Editor {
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
    if let (Some(id), Some(rec), Some(key)) = (s.lib.editing, s.session.doc.rec(), &s.session.photo.key) {
        let edited = !rec.stack().is_empty();
        s.lib.library.note_opened(id, key, edited);
        if s.has_preview && s.session.shown.base_crop_view.is_none() {
            let writer = s.lib.library.renew_thumbs(id);
            let key = ThumbKey::Library(id);
            let bucket = s.lib.thumbs.bucket(&key);
            let drawn = s.session.doc.drawn_version();
            let published = s.session.published.pixels.clone().filter(|p| p.edit_rev == drawn && p.crop_view.is_none());
            if let Some(p) = &published {
                s.lib.thumbs.show_now(&key, Thumb { width: p.width, height: p.height, rgba: p.rgba.clone() });
            }
            let preview = s.preview.clone();
            s.lib.thumbs.push_front(
                key,
                bucket,
                Box::new(move || {
                    let (width, height, rgba) = match published {
                        Some(p) => (p.width, p.height, p.rgba.clone()),
                        None => preview.to_rgba(&crate::readback::OffTheUiThread::on_this_worker()).ok_or("the preview could not be read")?,
                    };
                    let img = image::RgbaImage::from_raw(width, height, rgba).ok_or("bad preview")?;
                    let full = media::fit_thumb(image::DynamicImage::ImageRgba8(img), u32::MAX);
                    let kept = library::thumb_bucket(full.width.max(full.height) as f32);
                    writer.replace(&full, kept)?;
                    Ok(media::shrink_thumb(&full, bucket))
                }),
            );
        }
    }
    s.end_session();
}

pub(crate) fn retry_failed_thumbnails(s: &mut State, clock: f64, tx: &mut Tx) -> crate::needs::Needs {
    if let Some(wait) = s.lib.thumbs.queue_due_retries(clock) {
        tx.wake_after(wait);
    }
    crate::needs::Needs::NOTHING
}

pub(crate) fn a_thumbnail_retry_is_due(s: &State) -> bool {
    s.lib.thumbs.a_retry_is_due(s.clock)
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
    if !s.lib.autosave.take_unsaved(s.session.doc.content_version(), again) {
        return;
    }
    s.lib.library.save_record(id, &rec, s.session.doc.content_version());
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
    if s.engine.get().is_none() {
        s.toast_what_happened(
            "Prism is still starting, try again in a moment",
            ToastKind::Info,
        );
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
    s.open_photo(handle, persistence);
    s.lib.flight = s.lib.thumbs.shown(&ThumbKey::Library(id)).map(|image| {
        let (w, h) = image.size();
        Flight {
            id,
            aspect: aspect_of(w, h),
            image,
            lands: s.clock + f64::from(FLIGHT_SECS),
        }
    });
    s.lib.thumbs.keep_a_budget_while_a_photo_is_open();
}

fn photo_on_stage(s: &State) -> Option<PhotoId> {
    s.lib.editing.or(s.opening.as_ref().and_then(|o| o.library_photo()))
}

pub(crate) fn opened(s: &mut State, library_photo: Option<PhotoId>) {
    s.lib.editing = library_photo;
    s.lib.autosave.opened(s.session.doc.content_version(), s.clock);
    if let (Some(id), Some(rec)) = (library_photo, s.session.doc.rec())
        && s.lib.library.has_edits_not_on_disk(id, rec)
    {
        s.lib.autosave.opened_over_edits_not_on_disk();
    }
    if let (Some(id), Some(rec), Some(key)) = (s.lib.editing, s.session.doc.rec(), &s.session.photo.key) {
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

pub(crate) fn open_picker(s: &mut State) {
    s.lib.show(Screen::Picker);
    let p = &mut s.lib.picker;
    p.selected.clear();
    p.copied.clear();
    p.sheet = None;
    p.asked = false;
    load_items(s);
}

fn load_items(s: &mut State) {
    if !s.lib.media.access().any() {
        return;
    }
    s.lib.picker.error = None;
    let media = s.lib.media.clone();
    s.lib
        .picker
        .loading
        .request(move || crate::guard(move || media.items(), |p| p));
}

fn toggle_pick(s: &mut State, uri: &str) {
    let sel = &mut s.lib.picker.selected;
    match sel.iter().position(|u| u == uri) {
        Some(at) => {
            sel.remove(at);
        }
        None => sel.push(uri.to_string()),
    }
}

fn import_count(p: &Picker) -> usize {
    p.selected.len() + p.copied.len()
}

fn import_picked(s: &mut State) {
    let p = &mut s.lib.picker;
    let mut picked: Vec<(String, String)> = p
        .selected
        .iter()
        .filter_map(|uri| {
            let items = p.items.as_ref()?;
            items.get(*p.by_uri.get(uri)?)
        })
        .map(|it| (it.uri.clone(), it.name.clone()))
        .collect();
    picked.append(&mut p.copied);
    p.selected.clear();
    import(s, &picked, true);
}

fn import(s: &mut State, picked: &[(String, String)], open_one: bool) {
    if picked.is_empty() {
        return;
    }
    let ids = s.lib.library.import(picked, now_secs());
    s.lib.want_aspects(&ids, true);
    let skipped = picked.len() - ids.len();
    s.lib.show(Screen::Library);
    if open_one && picked.len() == 1 {
        s.lib.place(&ids, None);
        if let Some(id) = s.lib.library.id_of(&picked[0].0) {
            s.lib.missing.remove(&id);
            open_photo(s, id);
        }
        return;
    }
    let toast = (skipped == 0).then(|| {
        let n = ids.len();
        format!("Imported {n} photo{}", plural(n))
    });
    if let Some(t) = s.lib.place(&ids, toast) {
        s.toast_what_happened(t, ToastKind::Info);
    }
    if skipped > 0 {
        s.toast_what_happened(format!("{skipped} already in the library"), ToastKind::Info);
    }
}

fn delete_selected(s: &mut State) {
    s.lib.confirm = None;
    let n = s.lib.selection.len();
    let ids = s.lib.selection.ids().to_vec();
    for id in ids {
        s.lib.library.remove(id);
        s.lib.missing.remove(&id);
        s.lib.unknown.remove(&id);
        s.lib.thumbs.remove(&ThumbKey::Library(id));
    }
    stop_selecting(s);
    s.toast_what_happened(
        format!("Removed {n} photo{} from the library", plural(n)),
        ToastKind::Info,
    );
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
}

fn toggle_selected(s: &mut State, id: PhotoId) {
    s.lib.selection.toggle(id);
}

fn select_all(s: &mut State) {
    let ids = s.lib.library.photos().iter().map(|p| p.id);
    s.lib.selection.set_all(ids);
}

fn stop_selecting(s: &mut State) {
    s.lib.selecting = false;
    s.lib.selection.clear();
}

fn copy_edits(s: &mut State) {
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
                    .map(|saved| eng.admit(saved).map_err(|e| e.to_string()))
                    .transpose()
            }),
        None => Ok(None),
    };
    match rec {
        Ok(rec) => match rec.as_ref().and_then(|rec| Copied::of(eng.registry(), rec)) {
            Some(c) => {
                s.lib.copied = Some(Arc::new(c));
                s.lib.selection.clear();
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

fn batch_targets(s: &State) -> Vec<PhotoId> {
    s.lib
        .library
        .photos()
        .iter()
        .map(|p| p.id)
        .filter(|&id| s.lib.selection.contains(id) && !s.lib.missing.contains(&id))
        .collect()
}

fn batch_verb(kind: BatchKind) -> &'static str {
    match kind {
        BatchKind::Export => "the export",
        BatchKind::Paste => "pasting",
        BatchKind::Reset => "the reset",
    }
}

fn ask_paste(s: &mut State) {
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

fn ask_export(s: &mut State) {
    if s.lib.selection.is_empty() {
        return;
    }
    let missing = missing_tools(s);
    if missing > 0 {
        s.lib.confirm = Some(LibraryConfirm::Export { missing_tools: missing });
    } else {
        start_batch(s, BatchKind::Export);
    }
}

fn missing_tools(s: &State) -> usize {
    let Some(eng) = s.engine.get() else {
        return 0;
    };
    batch_targets(s)
        .into_iter()
        .filter_map(|id| {
            let p = s.lib.library.get(id).filter(|p| p.edited)?;
            let key = prism_core::edit::SourceId(Library::record_of(p)?.to_string());
            let saved = s.lib.library.store_for(id).load(&key).ok().flatten()?;
            eng.admit(saved).ok()
        })
        .map(|rec| eng.skipped(&rec).len())
        .sum()
}

fn batch_choice(s: &State) -> (crate::export::ExportChoice, bool) {
    let mut c = s.settings.export_choice();
    let fallback =
        c.format == crate::export::FileFormat::Heic && !s.lib.media.heic_supported();
    if fallback {
        c.format = crate::export::FileFormat::Jpeg;
    }
    (c, fallback)
}

pub(crate) fn exporting(s: &State) -> bool {
    s.lib.batch.as_ref().is_some_and(|b| b.kind == BatchKind::Export)
}

fn start_batch(s: &mut State, kind: BatchKind) {
    s.lib.confirm = None;
    if s.lib.batch.is_some() {
        return;
    }
    if s.engine.get().is_none() && kind != BatchKind::Reset {
        s.toast_what_happened(
            "Prism is still starting, try again in a moment",
            ToastKind::Info,
        );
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
        todo: ids.into(),
        done: 0,
        skipped: Vec::new(),
        failed: Vec::new(),
        warnings: 0,
        in_flight: 0,
        copied,
        also_reset: 0,
        heic_as_jpeg: kind == BatchKind::Export && batch_choice(s).1,
    });
    start_jobs_while_there_is_room(s);
    finish_batch_if_done(s);
}

fn start_jobs_while_there_is_room(s: &mut State) {
    while s.lib.batch.as_ref().is_some_and(Batch::has_room_for_a_job) && start_or_skip_the_next_photo(s) {}
}

fn start_or_skip_the_next_photo(s: &mut State) -> bool {
    let ctx = s.engine.cloned().map(|eng| library_batch::Ctx {
        eng,
        raw_tools: s.raw_tools(),
        platform: Some(s.lib.media.clone()),
    });
    let develop = Develop::of(s);
    let (choice, location) = (batch_choice(s).0, s.settings.export_location.clone());
    let lib = &mut s.lib;
    let Some(b) = lib.batch.as_mut() else {
        return false;
    };
    let Some(id) = b.todo.pop_front() else {
        return false;
    };
    let Some(p) = lib.library.get(id) else {
        b.failed.push("a photo was removed".into());
        return true;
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
            library_batch::export_job(ctx, handle, store, choice, lib.media.clone(), location)
        }
        (BatchKind::Paste, Some(ctx)) => {
            let copied = b.copied.clone().expect("a paste batch starts only with edits copied");
            library_batch::paste_job(ctx, id, handle, store, copied)
        }
        (BatchKind::Export | BatchKind::Paste, None) => {
            b.skipped.push(NotStarted::EngineGone);
            return true;
        }
        (BatchKind::Reset, _) => {
            let bucket = lib.thumbs.bucket(&ThumbKey::Library(id));
            let make = original_thumb(
                lib.media.clone(),
                lib.library.originals_dir(),
                p,
                bucket,
                bucket,
            );
            library_batch::unedited_job(id, move || made_now(make()?, develop.as_ref(), bucket))
        }
    };
    b.in_flight += 1;
    lib.batch_jobs.push_back(id, job);
    true
}

fn made_now(made: Loaded, develop: Option<&Develop>, bucket: u32) -> Result<Thumb, String> {
    let busy = || "its raw can't be developed yet".to_string();
    match made {
        Loaded::Done(t) => Ok(t),
        Loaded::Develop(shown, f) => match develop.map(|d| f(d, bucket)) {
            Some(Ok(Some(t))) => Ok(t),
            Some(Err(e)) => shown.ok_or(e),
            Some(Ok(None)) | None => Err(busy()),
        },
        Loaded::Interim(_) | Loaded::Skipped => Err(busy()),
    }
}

fn stop_batch(s: &mut State) {
    let Some(b) = s.lib.batch.as_mut() else {
        return;
    };
    let stopped = b.todo.drain(..).map(|_| NotStarted::StoppedBeforeItsTurn);
    b.skipped.extend(stopped);
    finish_batch_if_done(s);
}

fn failures(failed: &[String]) -> String {
    let mut out = failed[..failed.len().min(BATCH_FAILURES_NAMED)].join("; ");
    if failed.len() > BATCH_FAILURES_NAMED {
        out += &format!(" and {} more", failed.len() - BATCH_FAILURES_NAMED);
    }
    out
}

fn finish_batch_if_done(s: &mut State) {
    let Some(b) = &s.lib.batch else {
        return;
    };
    if !b.todo.is_empty() || b.in_flight > 0 {
        return;
    }
    let b = s.lib.batch.take().expect("checked");
    let n = b.done;
    let mut msg = match b.kind {
        BatchKind::Export => format!("Exported {n} photo{}", plural(n)),
        BatchKind::Paste => format!("Pasted edits onto {n} photo{}", plural(n)),
        BatchKind::Reset => {
            s.lib.library.save();
            format!("Reset the edits of {n} photo{}", plural(n))
        }
    };
    if b.also_reset > 0 {
        let k = b.also_reset;
        msg += &format!(
            " and {k} more sharing {} file",
            if n + k == 2 { "the same" } else { "their" }
        );
    }
    if b.heic_as_jpeg && n > 0 {
        msg += " as JPEG (this phone can't write HEIC)";
    }
    if !b.skipped.is_empty() {
        msg += &format!(", {} skipped", b.skipped.len());
    }
    if b.warnings > 0 {
        msg += &format!(
            ", {} without everything (see Settings › Export)",
            b.warnings
        );
    }
    let left_out = b
        .copied
        .as_ref()
        .filter(|_| n > 0)
        .and_then(|c| LeftOut::message(c.left_out));
    if let Some(l) = left_out {
        msg += &format!(". {l}");
    }
    if b.failed.is_empty() {
        s.toast_what_happened(msg, ToastKind::Info);
    } else {
        let f = b.failed.len();
        s.toast_what_happened(
            format!("{msg}; {f} failed: {}", failures(&b.failed)),
            ToastKind::Error,
        );
    }
}

fn land_batch(s: &mut State) -> bool {
    let done = s.lib.batch_jobs.take_done();
    if done.is_empty() {
        return false;
    }
    for (id, r) in done {
        let Some(b) = s.lib.batch.as_mut() else {
            break;
        };
        assert!(b.in_flight > 0, "a batch job landed that the batch never started");
        b.in_flight -= 1;
        match r {
            Ok(Done::Exported { warning }) => {
                b.done += 1;
                b.warnings += usize::from(warning);
            }
            Ok(Done::Pasted { id, .. } | Done::Unedited { id, .. })
                if s.lib.library.get(id).is_none() =>
            {
                b.failed.push("a photo was removed".into());
            }
            Ok(Done::Pasted {
                id,
                key,
                rec,
                thumb,
            }) => {
                b.done += 1;
                s.lib.library.note_opened(id, &key, true);
                s.lib.library.save_record(id, &Arc::new(*rec), ContentVersion::default());
                show_thumb(s, id, thumb);
            }
            Ok(Done::Unedited { id, thumb }) => {
                b.done += 1;
                let reset = s.lib.library.reset_edits(id);
                let others: Vec<PhotoId> = reset
                    .into_iter()
                    .filter(|x| *x != id && !b.todo.contains(x))
                    .collect();
                b.also_reset += others.len();
                match thumb {
                    Ok(thumb) => show_thumb(s, id, thumb),
                    Err(e) => {
                        eprintln!("prism: no thumbnail of photo {id} after its reset: {e}");
                        drop_thumb(s, id, e);
                    }
                }
                for other in others {
                    let develop = Develop::of(s);
                    if let Some(p) = s.lib.library.get(other) {
                        let key = ThumbKey::Library(other);
                        let bucket = s.lib.thumbs.bucket(&key);
                        let make = original_thumb(
                            s.lib.media.clone(),
                            s.lib.library.originals_dir(),
                            p,
                            bucket,
                            bucket,
                        );
                        let writer = s.lib.library.renew_thumbs(other);
                        s.lib.thumbs.blank(&key);
                        s.lib.thumbs.push_front(
                            key,
                            bucket,
                            Box::new(move || {
                                writer.remove();
                                let t = made_now(make()?, develop.as_ref(), bucket)?;
                                writer.write(&t, bucket)?;
                                Ok(t)
                            }),
                        );
                    }
                }
            }
            Err(e) => {
                let name = s.lib.library.get(id).map_or_else(|| "a photo".to_string(), |p| p.name.clone());
                if let Some(b) = s.lib.batch.as_mut() {
                    b.failed.push(format!("{name}: {e}"));
                }
            }
        }
    }
    start_jobs_while_there_is_room(s);
    finish_batch_if_done(s);
    true
}

fn drop_thumb(s: &mut State, id: PhotoId, e: String) {
    let key = ThumbKey::Library(id);
    s.lib.thumbs.blank(&key);
    let writer = s.lib.library.renew_thumbs(id);
    let bucket = s.lib.thumbs.bucket(&key);
    s.lib.thumbs.push_front(
        key,
        bucket,
        Box::new(move || {
            writer.remove();
            Err(e)
        }),
    );
}

fn show_thumb(s: &mut State, id: PhotoId, thumb: Thumb) {
    let writer = s.lib.library.renew_thumbs(id);
    let key = ThumbKey::Library(id);
    let kept = library::thumb_bucket(thumb.width.max(thumb.height) as f32);
    s.lib.thumbs.push_front(
        key,
        kept,
        Box::new(move || {
            writer.replace(&thumb, kept)?;
            Ok(thumb)
        }),
    );
}

fn reset_selected(s: &mut State) {
    start_batch(s, BatchKind::Reset);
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
    if let Some(r) = s.lib.picker.loading.take() {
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
            }
            Err(e) => p.error = Some(e),
        }
        s.lib.refilter();
        changed = true;
    }
    changed |= land_checks(s, clock, tx);
    changed |= land_writes(s, clock);
    if let Some(wait) = s.lib.library.retry_records_not_on_disk(clock) {
        tx.wake_after(wait);
    }
    if !s.phone() {
        changed |= desk::poll(s);
    }
    for (_, r) in s.lib.copying.take_done() {
        match r {
            Ok(picked) if s.lib.screen() == Screen::Picker => {
                s.lib.picker.copied.extend(picked);
                import_picked(s);
            }
            Ok(picked) => import(s, &picked, false),
            Err(e) => s.toast_what_happened(format!("Import failed: {e}"), ToastKind::Error),
        }
        changed = true;
    }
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
    let (any, landed) = s.lib.thumbs.land(clock);
    changed |= any;
    let media = s.lib.media.clone();
    let originals = s.lib.library.originals_dir();
    let develop = Develop::of(s);
    s.lib.thumbs.queue_develops(clock, develop);
    let (lib, picker) = (&s.lib.library, &s.lib.picker);
    let ready = lib.thumbs_ready();
    s.lib.thumbs.queue_wanted(|key, bucket, need| {
        if !ready {
            return None;
        }
        match key {
            ThumbKey::Media(uri) => {
                let item = picker
                    .by_uri
                    .get(uri)
                    .and_then(|&i| picker.items.as_ref()?.get(i));
                let date = item.map_or(0, |it| it.date);
                let kind = item.map_or(MediaKind::Other, |it| it.kind);
                let cache = lib.pick_thumb_path(uri, date, bucket);
                Some(pick_thumb_job(
                    media.clone(),
                    uri.clone(),
                    kind,
                    item.is_some(),
                    cache,
                    bucket,
                    need,
                ))
            }
            &ThumbKey::Library(id) => Some(library_thumb_job(
                media.clone(),
                originals.clone(),
                lib.get(id)?,
                lib,
                bucket,
                need,
            )),
        }
    });
    for (key, w, h) in landed {
        if let ThumbKey::Library(id) = key {
            s.lib.aspect_found.push((id, aspect_of(w, h)));
        }
    }
    for (_, r) in s.lib.aspect_jobs.take_done() {
        match r {
            Ok(read) => s.lib.land_aspects(read),
            Err(_) => s.lib.fail_aspects(),
        }
    }
    changed |= land_batch(s);
    changed |= crate::settings_ui::land_folder_pick(s, tx);
    s.lib.read_aspects();
    changed |= s.lib.commit_aspects(clock, tx);
    for t in std::mem::take(&mut s.lib.placed_toasts) {
        s.toast_what_happened(t, ToastKind::Info);
    }
    crate::needs::Needs::rebuild_if(changed)
}

fn land_checks(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(found) = s.lib.missing_check.take() {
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
        } else {
            lib.recheck = Some(clock + lib.recheck_wait);
            lib.recheck_wait = (lib.recheck_wait * 2.0).min(MISSING_RECHECK_MAX_DELAY_SECS);
        }
        changed = true;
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

fn land_writes(s: &mut State, clock: f64) -> bool {
    let mut changed = false;
    for (_, r) in s.lib.library.take_written() {
        match r {
            Ok(Written::Record { queued_by }) => {
                s.lib.library.record_write_landed();
                if let Some(by) = queued_by
                    && s.lib.editing == Some(by.photo)
                {
                    s.lib.autosave.landed_in_the_order_queued(by.rev);
                }
            }
            Ok(Written::RecordWriteFailed { why }) => {
                let message = format!("Edits not saved: {why}");
                if s.lib.library.record_write_failed(why, clock) == FailureCause::New {
                    s.toast_what_happened(message, ToastKind::Error);
                }
                changed = true;
            }
            Ok(Written::Upright) => changed = true,
            Ok(_) => {}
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
    match s.lib.autosave.due(s.session.doc.content_version(), in_gesture, clock) {
        SaveDue::Now => queue_save(s, false),
        SaveDue::After(wait) => tx.wake_after(wait),
        SaveDue::Never => {}
    }
}

fn page(cx_area: [f32; 4], bar: El, body: El) -> El {
    let t = tok::theme(true);
    let [top, right, bottom, left] = cx_area;
    col()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .pb(bottom)
        .fill(t.bg)
        .child(bar)
        .child(body)
}

fn top_bar(children: Vec<El>) -> El {
    row()
        .w_full()
        .px(4.0)
        .h(crate::HEADER_H)
        .center_y()
        .gap(2.0)
        .children(children)
}

fn title(s: &str) -> El {
    text(s.to_string())
        .font(TextStyle::new(18.0, 600.0))
        .color(tok::theme(true).text)
        .role("heading")
        .nowrap()
}

fn spacer() -> El {
    el().grow(1.0)
}

fn cell(key: String, cols: usize, px: &Pixels) -> El {
    let t = tok::theme(true);
    el().key(key)
        .w_frac(1.0 / cols as f32)
        .aspect_ratio(1.0)
        .padding(GRID_GAP / 2.0)
        .role("button")
        .child(
            el().w_full()
                .h_full()
                .fill(t.card)
                .pixels_fit(px, SurfaceFit::Fill)
                .a11y_hidden(),
        )
}

fn grid<S: 'static>(
    key: &str,
    count: usize,
    cols: usize,
    bottom: f32,
    row_key: impl Fn(&S, usize) -> String + 'static,
    build_cell: impl Fn(&S, usize) -> El + 'static,
) -> El {
    let rows = count.div_ceil(cols);
    let est = crate::panel_width() / cols as f32;
    let build_cell = std::rc::Rc::new(build_cell);
    col()
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .child(
            col()
                .key(key.to_string())
                .w_full()
                .pb(bottom)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    rows,
                    est,
                    move |s: &S, i| row_key(s, i).into(),
                    move |s: &S, i| {
                        let mut r = row().w_full();
                        for at in (i * cols)..((i + 1) * cols).min(count) {
                            r = r.child(build_cell(s, at));
                        }
                        r
                    },
                ),
        )
}

fn accent_button(key: &str, label: &str) -> El {
    value_entry::dialog_button(crate::Look::Touch, key, label, true)
}

pub(crate) fn library_view(s: &State, area: [f32; 4], scale: f32) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let photos = lib.library.photos();
    let mut bar = vec![el().w(12.0), title("Library"), spacer()];
    if lib.selecting {
        bar = vec![
            header_button(
                s,
                "library-select-done",
                "ui:close",
                "Stop selecting",
                false,
            )
            .on_press(stop_selecting),
            title(&format!("{} selected", lib.selection.len())),
            spacer(),
            text_button("library-select-all", "Select all").on_press(select_all),
        ];
    } else {
        if !photos.is_empty() && lib.batch.is_none() {
            bar.push(
                header_button(s, "library-select", "ui:select", "Select photos", false).on_press(
                    |s: &mut State| {
                        s.lib.selecting = true;
                        s.lib.selection.clear();
                    },
                ),
            );
        }
        let updates = crate::tool_sources::has_updates(s);
        let label = if updates { "Settings, tool updates available" } else { "Settings" };
        bar.push(
            header_button(s, "library-settings", "ui:settings", label, false)
                .children(updates.then(|| {
                    el().key("library-settings-dot")
                        .size(9.0, 9.0)
                        .radius(4.5)
                        .absolute(crate::HEADER_H - 16.0, 9.0)
                        .fill(tok::accent(0, true))
                        .a11y_hidden()
                }))
                .on_press(crate::settings_ui::open),
        );
    }
    let body = if photos.is_empty() {
        col()
            .key("library-empty")
            .w_full()
            .grow(1.0)
            .center()
            .gap(16.0)
            .px(32.0)
            .child(
                text("No photos yet")
                    .font(TextStyle::new(17.0, 600.0))
                    .color(t.text),
            )
            .child(
                text("Add photos from your phone to start editing.")
                    .font(type_::BODY)
                    .color(t.text_secondary)
                    .wrap(),
            )
    } else {
        bands_view(s, scale)
    };
    let add = row()
        .key("library-add")
        .pin(Some(16.0), None, Some(16.0), Some(16.0))
        .h(56.0)
        .px(20.0)
        .gap(10.0)
        .radius(18.0)
        .center()
        .fill(tok::accent(0, true))
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label("Add photos")
        .paint_order(20)
        .child(icon(s, "ui:import", 22.0).a11y_hidden())
        .child(
            text("Add photos")
                .font(TextStyle::new(15.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        )
        .on_press(open_picker);
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(b) = &lib.batch {
        stack = stack.child(batch_bar(b));
    } else if lib.selecting {
        stack = stack.child(action_bar(s));
    } else {
        stack = stack.child(add);
    }
    let mut out_body = col().w_full().grow(1.0).min_h(0.0);
    if access_banner_shown(s) {
        out_body = out_body.child(crate::chrome::measures_toast_area(
            no_access_banner(s),
            crate::chrome::ToastAreaPart::LibraryAccessBanner,
        ));
    }
    let stack = out_body.child(stack);
    page(area, top_bar(bar), stack).children(confirm_layers(s, area))
}

fn confirm_layers(s: &State, area: [f32; 4]) -> Vec<El> {
    let lib = &s.lib;
    let n = lib.selection.len();
    let mut out = Vec::new();
    let cancel = |s: &mut State| s.lib.confirm = None;
    match lib.confirm {
        None => {}
        Some(LibraryConfirm::Delete) => {
            let card = dialog(
                "delete-dialog",
                &format!("Remove {n} photo{} from the library?", plural(n)),
                "Their edits are removed too. The originals stay on your phone.",
                "delete-cancel",
                "delete-ok",
                "Remove",
                cancel,
                delete_selected,
            );
            out.extend(modal_layers(crate::Look::of(s), "delete", crate::Scrim::Dialog, card, [area[0], area[2]]));
        }
        Some(LibraryConfirm::Reset) => {
            let card = dialog(
                "reset-dialog",
                &format!("Reset the edits of {n} photo{}?", plural(n)),
                "Their edits are removed. The photos stay in the library.",
                "reset-cancel",
                "reset-ok",
                "Reset",
                cancel,
                reset_selected,
            );
            out.extend(modal_layers(crate::Look::of(s), "reset", crate::Scrim::Dialog, card, [area[0], area[2]]));
        }
        Some(LibraryConfirm::Paste { edited: k }) => {
            let card = dialog(
                "paste-dialog",
                &format!("Replace edits on {k} photo{}?", plural(k)),
                "Their edits are replaced by the copied ones.",
                "paste-cancel",
                "paste-ok",
                "Replace",
                cancel,
                |s: &mut State| start_batch(s, BatchKind::Paste),
            );
            out.extend(modal_layers(crate::Look::of(s), "paste", crate::Scrim::Dialog, card, [area[0], area[2]]));
        }
        Some(LibraryConfirm::Export { missing_tools: k }) => {
            let card = dialog(
                "export-missing-dialog",
                &crate::export_ui::missing_text(k),
                "The photos export without them.",
                "export-missing-cancel",
                "export-missing-ok",
                "Export anyway",
                cancel,
                |s: &mut State| start_batch(s, BatchKind::Export),
            );
            out.extend(modal_layers(crate::Look::of(s), "export-missing", crate::Scrim::Dialog, card, [area[0], area[2]]));
        }
    }
    out
}

fn bands_view(s: &State, scale: f32) -> El {
    let width = rune::memo::layout_size("library-scroll")
        .map(|sz| sz[0])
        .filter(|w| *w > 1.0)
        .unwrap_or(INITIAL_LIBRARY_WIDTH);
    let bands = s.lib.bands(width);
    let scroll_y = s.lib.scroll_y.clone();
    col()
        .key("library-scroll")
        .w_full()
        .h_full()
        .scroll(ScrollSpec {
            stick_bottom: false,
        })
        .on_scroll_offset(move |at| scroll_y.set(at.offset[1]))
        .child(
            col()
                .key("library-grid")
                .w_full()
                .pb(LIBRARY_GRID_ROOM_FOR_ADD_BUTTON)
                .growth(GrowthSpec::default())
                .virtual_rows(
                    bands.len(),
                    width * 0.6,
                    move |s: &State, i| {
                        let (bands, ids) = s.lib.bento_bands();
                        let Some(b) = bands.get(i) else {
                            return format!("lib-band-{i}").into();
                        };
                        let ids: Vec<String> = b
                            .tiles
                            .iter()
                            .filter_map(|t| ids.get(t.index))
                            .map(|id| id.to_string())
                            .collect();
                        format!("lib-band-{}-{}", ids.join("-"), b.height.round()).into()
                    },
                    move |s: &State, i| {
                        let (bands, ids) = s.lib.bento_bands();
                        let Some(b) = bands.get(i) else {
                            return el();
                        };
                        let gutter = bento::Limits::default().gutter;
                        let mut band = el().w_full().h(b.height + gutter);
                        for t in &b.tiles {
                            if let Some(p) = ids.get(t.index).and_then(|id| s.lib.library.get(*id)) {
                                band = band.child(library_cell(s, p, t, scale));
                            }
                        }
                        band
                    },
                ),
        )
}

fn text_button(key: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key.to_string())
        .h(crate::HEADER_H)
        .px(12.0)
        .center()
        .role("button")
        .label(label.to_string())
        .press(t.press)
        .child(
            text(label.to_string())
                .font(TextStyle::new(14.0, 600.0))
                .color(tok::accent(0, true))
                .a11y_hidden()
                .nowrap(),
        )
}

fn action_bar(s: &State) -> El {
    let t = tok::theme(true);
    let lib = &s.lib;
    let n = lib.selection.len();
    let action = |key: &str, icon_id: Option<&str>, label: &str, enabled: bool| {
        let mut b = col()
            .key(key.to_string())
            .grow(1.0)
            .h(56.0)
            .gap(2.0)
            .center()
            .radius(12.0)
            .role("button")
            .label(label.to_string())
            .opacity(if enabled { 1.0 } else { 0.4 })
            .press(t.press);
        if let Some(i) = icon_id {
            b = b.child(icon(s, i, 20.0).a11y_hidden());
        }
        b.child(
            text(label.to_string())
                .font(type_::LABEL)
                .color(t.text)
                .a11y_hidden()
                .nowrap(),
        )
    };
    row()
        .key("library-actions")
        .pin(Some(12.0), None, Some(12.0), Some(16.0))
        .px(4.0)
        .py(4.0)
        .gap(2.0)
        .radius(18.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .child(
            action(
                "library-export",
                Some("ui:export"),
                "Export",
                n > 0 && !s.export_running(),
            )
            .on_press(ask_export),
        )
        .child(action("library-copy", None, "Copy edits", n == 1).on_press(copy_edits))
        .child(
            action(
                "library-paste",
                None,
                "Paste edits",
                n > 0 && lib.copied.is_some(),
            )
            .on_press(ask_paste),
        )
        .child(
            action("library-reset", Some("ui:reset"), "Reset", n > 0).on_press(|s: &mut State| {
                if !s.lib.selection.is_empty() {
                    s.lib.confirm = Some(LibraryConfirm::Reset);
                }
            }),
        )
        .child(
            action("library-delete", Some("ui:remove"), "Remove", n > 0).on_press(
                |s: &mut State| {
                    if !s.lib.selection.is_empty() {
                        s.lib.confirm = Some(LibraryConfirm::Delete);
                    }
                },
            ),
        )
}

fn batch_bar(b: &Batch) -> El {
    let t = tok::theme(true);
    let what = match b.kind {
        BatchKind::Export => "Exporting",
        BatchKind::Paste => "Pasting edits",
        BatchKind::Reset => "Resetting edits",
    };
    let at = (b.handled() + 1).min(b.total);
    let frac = b.handled() as f32 / b.total.max(1) as f32;
    col()
        .key("library-batch")
        .pin(Some(16.0), None, Some(16.0), Some(20.0))
        .padding(12.0)
        .gap(8.0)
        .radius(16.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .paint_order(20)
        .role("status")
        .label(format!("{what} {at} of {}", b.total))
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text(format!("{what} {at} of {}…", b.total))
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

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn tile_px(p: &Photo, tile: &bento::Tile, scale: f32) -> f32 {
    let a = p.aspect.unwrap_or(tile.w / tile.h.max(1.0));
    let (w, h) = (tile.w.max(tile.h * a), tile.h.max(tile.w / a));
    w.max(h) * scale
}

fn library_cell(s: &State, p: &Photo, tile: &bento::Tile, scale: f32) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let px = s.lib.thumbs.record_demand(&ThumbKey::Library(id), tile_px(p, tile, scale));
    let missing = s.lib.missing.contains(&id);
    let selected = s.lib.selection.contains(id);
    let mut c = el()
        .key(ThumbKey::Library(id).cell_key())
        .pin(Some(tile.x), Some(tile.y), None, None)
        .size(tile.w, tile.h)
        .role("button")
        .label(p.name.clone())
        .opacity(if missing { 0.45 } else { 1.0 })
        .child(
            el().key(format!("lib-image-{id}"))
                .w_full()
                .h_full()
                .fill(t.card)
                .pixels_fit(&px, SurfaceFit::Fill)
                .matched(flight_id(id))
                .matched_motion(flight_curve())
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            if s.lib.selecting {
                toggle_selected(s, id);
            } else {
                open_photo(s, id);
            }
        })
        .on_secondary_press(move |s: &mut State, _, _| long_press_photo(s, id));
    if missing {
        c = c.child(
            row()
                .pin(Some(6.0), None, None, Some(6.0))
                .px(6.0)
                .py(3.0)
                .gap(4.0)
                .radius(8.0)
                .center_y()
                .fill(Color::BLACK.alpha(0.7))
                .child(icon(s, "ui:alert", 12.0))
                .child(text("Missing").font(type_::LABEL).color(t.text)),
        );
    } else if p.edited {
        c = c.child(
            el().pin(None, None, Some(8.0), Some(8.0))
                .size(8.0, 8.0)
                .radius(4.0)
                .fill(tok::accent(0, true))
                .a11y_hidden(),
        );
    }
    if s.lib.selecting {
        c = c
            .role("checkbox")
            .checked(selected)
            .child(check_mark(s, selected, None));
        if selected {
            c = c.border(3.0, tok::accent(0, true));
        }
    }
    c
}

fn check_mark(s: &State, selected: bool, order: Option<usize>) -> El {
    let accent = tok::accent(0, true);
    let mut m = el()
        .pin(None, Some(6.0), Some(6.0), None)
        .size(24.0, 24.0)
        .radius(12.0)
        .center()
        .fill(if selected {
            accent
        } else {
            Color::BLACK.alpha(0.25)
        })
        .border(2.0, Color::WHITE)
        .a11y_hidden();
    if selected {
        m = m.child(match order {
            Some(n) => text(n.to_string())
                .font(TextStyle::new(12.0, 700.0))
                .color(Color::WHITE),
            None => icon(s, "ui:check", 14.0),
        });
    }
    m
}

#[allow(clippy::too_many_arguments)]
fn dialog(
    key: &str,
    heading: &str,
    message: &str,
    cancel_key: &str,
    ok_key: &str,
    ok: &str,
    on_cancel: fn(&mut State),
    on_ok: fn(&mut State),
) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .role("dialog")
        .label(heading.to_string())
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, on_cancel)
        .child(
            text(heading.to_string())
                .font(type_::TITLE)
                .color(t.text)
                .role("heading")
                .wrap(),
        )
        .child(
            text(message.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(value_entry::dialog_button(crate::Look::Touch, cancel_key, "Cancel", false).on_press(on_cancel))
                .child(
                    value_entry::dialog_button(crate::Look::Touch, ok_key, ok, true)
                        .default_button()
                        .on_press(on_ok),
                ),
        )
}

pub(crate) fn picker_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let location = p
        .album
        .as_ref()
        .and_then(|a| p.albums.iter().find(|x| x.id == *a))
        .map_or("All photos", |a| a.name.as_str());
    let location = row()
        .key("picker-location")
        .h(44.0)
        .px(10.0)
        .gap(4.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Location: {location}"))
        .child(
            text(location.to_string())
                .font(TextStyle::new(17.0, 600.0))
                .color(t.text)
                .nowrap()
                .truncate()
                .max_w(200.0)
                .a11y_hidden(),
        )
        .child(icon(s, "ui:chevron", 18.0).a11y_hidden())
        .on_press(|s: &mut State| s.lib.picker.toggle_sheet(PickerSheet::Albums));
    let bar = top_bar(vec![
        header_button(s, "picker-close", "ui:close", "Close", false).on_press(show_library),
        location,
        spacer(),
        header_button(
            s,
            "picker-filter",
            "ui:filter",
            "Filter",
            p.filter.is_active() || p.sheet == Some(PickerSheet::Filter),
        )
        .on_press(|s: &mut State| s.lib.picker.toggle_sheet(PickerSheet::Filter)),
    ]);
    let access = s.lib.media.access();
    let body = if !access.any() {
        access_card(s)
    } else if let Some(e) = &p.error {
        message_card("picker-error", "Can't read your photos", e).child(
            accent_button("picker-retry", "Try again").on_press(|s: &mut State| {
                s.lib.picker.error = None;
                load_items(s);
            }),
        )
    } else if p.items.is_none() {
        message_card("picker-loading", "Loading photos…", "")
    } else if p.visible.is_empty() {
        message_card(
            "picker-none",
            "No photos here",
            if p.filter.is_active() {
                "Try other filters."
            } else {
                ""
            },
        )
    } else {
        grid(
            "picker-grid",
            p.visible.len(),
            PICKER_COLS,
            GRID_GAP,
            |s: &State, i| {
                let p = &s.lib.picker;
                let first = p.visible[i * PICKER_COLS];
                format!("pick-row-{}", p.items.as_ref().expect("items")[first].uri)
            },
            |s: &State, at| {
                let p = &s.lib.picker;
                let item = &p.items.as_ref().expect("items")[p.visible[at]];
                pick_cell(s, item)
            },
        )
    };
    let n = import_count(p);
    let done = row()
        .w_full()
        .h(64.0)
        .px(16.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text(if n == 0 {
                "Select photos to import".to_string()
            } else {
                format!("{n} selected")
            })
            .key("picker-count")
            .font(type_::BODY)
            .color(t.text_secondary)
            .grow(1.0),
        )
        .children((n > 0).then(|| {
            value_entry::dialog_button(crate::Look::of(s), "picker-clear", "Clear", false).on_press(|s: &mut State| {
                s.lib.picker.selected.clear();
                s.lib.picker.copied.clear();
            })
        }))
        .child(
            accent_button("picker-done", "Done")
                .opacity(if n == 0 { 0.4 } else { 1.0 })
                .on_press(|s: &mut State| {
                    if import_count(&s.lib.picker) > 0 {
                        import_picked(s);
                    }
                }),
        );
    let stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    let mut content = col().w_full().grow(1.0).min_h(0.0);
    if access == Access::Partial {
        content = content.child(partial_access_banner());
    }
    let mut out = page(area, bar, content.child(stack).child(done));
    match p.sheet {
        Some(PickerSheet::Albums) => out = out.children(sheet(crate::Look::of(s), "albums", albums_sheet(s), area[2])),
        Some(PickerSheet::Filter) => out = out.children(sheet(crate::Look::of(s), "filters", filter_sheet(s), area[2])),
        None => {}
    }
    out
}

fn pick_cell(s: &State, item: &MediaItem) -> El {
    let px = s.lib.thumbs.record_demand(&ThumbKey::Media(item.uri.clone()), SMALLEST_BUCKET_ON_SCREEN_PX);
    let order = s.lib.picker.selected.iter().position(|u| *u == item.uri);
    let uri = item.uri.clone();
    let imported = s.lib.library.contains_uri(&item.uri);
    let mut c = cell(ThumbKey::Media(item.uri.clone()).cell_key(), PICKER_COLS, &px)
        .label(item.name.clone())
        .role("checkbox")
        .checked(order.is_some())
        .on_press(move |s: &mut State| toggle_pick(s, &uri))
        .child(check_mark(s, order.is_some(), order.map(|n| n + 1)));
    if order.is_some() {
        c = c.border(3.0, tok::accent(0, true));
    }
    if imported {
        c = c.child(
            text("In library")
                .pin(Some(6.0), None, None, Some(4.0))
                .font(TextStyle::new(10.0, 600.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    if item.kind == MediaKind::Raw {
        c = c.child(
            text("RAW")
                .pin(None, None, Some(6.0), Some(4.0))
                .font(TextStyle::new(10.0, 700.0))
                .color(Color::WHITE)
                .a11y_hidden(),
        );
    }
    c
}

fn message_card(key: &str, heading: &str, body: &str) -> El {
    let t = tok::theme(true);
    col()
        .key(key.to_string())
        .w_full()
        .grow(1.0)
        .center()
        .gap(8.0)
        .px(32.0)
        .child(
            text(heading.to_string())
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .children((!body.is_empty()).then(|| {
            text(body.to_string())
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap()
        }))
}

fn access_card(s: &State) -> El {
    let t = tok::theme(true);
    let asked = s.lib.picker.asked;
    col()
        .key("picker-access")
        .w_full()
        .grow(1.0)
        .center()
        .gap(12.0)
        .px(32.0)
        .child(
            text("Allow Prism to see your photos")
                .font(TextStyle::new(16.0, 600.0))
                .color(t.text),
        )
        .child(
            text(if asked {
                "Access was not given. If no dialog appears, allow Photos for Prism in the system settings."
            } else {
                "Prism lists your albums here so you can pick photos to edit. Your originals are never changed."
            })
            .font(type_::BODY)
            .color(t.text_secondary)
            .wrap(),
        )
        .child(accent_button("picker-allow", "Allow access").on_press(|s: &mut State| {
            s.lib.picker.asked = true;
            s.lib.media.request_access();
        }))
        .children(asked.then(|| {
            value_entry::dialog_button(crate::Look::of(s), "picker-settings", "Open settings", false).on_press(
                |s: &mut State| {
                    if !s.lib.media.open_app_settings() {
                        s.toast_what_happened("Can't open the settings", ToastKind::Error);
                    }
                },
            )
        }))
}

pub(crate) fn access_banner_shown(s: &State) -> bool {
    !s.lib.media.access().any() && s.lib.uses_media()
}

fn no_access_banner(s: &State) -> El {
    let t = tok::theme(true);
    row()
        .key("library-no-access")
        .w_full()
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(icon(s, "ui:alert", 18.0).a11y_hidden())
        .child(
            text("Prism can't see your photos, so it can't open them.")
                .font(type_::LABEL)
                .color(t.text)
                .wrap()
                .grow(1.0),
        )
        .child(if s.lib.access_asked {
            accent_button("library-allow", "Open settings").on_press(|s: &mut State| {
                if !s.lib.media.open_app_settings() {
                    s.toast_what_happened("Can't open the settings", ToastKind::Error);
                }
            })
        } else {
            accent_button("library-allow", "Allow photo access").on_press(|s: &mut State| {
                s.lib.access_asked = true;
                s.lib.media.request_access();
            })
        })
}

fn partial_access_banner() -> El {
    let t = tok::theme(true);
    row()
        .key("picker-partial")
        .w_full()
        .px(16.0)
        .py(8.0)
        .gap(12.0)
        .center_y()
        .fill(t.card)
        .child(
            text("Showing only the photos you allowed.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .wrap()
                .grow(1.0),
        )
        .child(
            value_entry::dialog_button(crate::Look::Touch, "picker-allow-more", "Allow more", false)
                .on_press(|s: &mut State| s.lib.media.request_access()),
        )
}

fn sheet(look: crate::Look, key: &str, content: El, bottom: f32) -> [El; 2] {
    let t = tok::theme(true);
    let close = |s: &mut State| s.lib.picker.sheet = None;
    let scrim = crate::scrim(look, key, crate::Scrim::Sheet).on_press(close);
    let card = col()
        .key(format!("{key}-sheet"))
        .role("dialog")
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .max_h(560.0)
        .pt(8.0)
        .pb(16.0 + bottom)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
        .child(
            el().w(36.0)
                .h(4.0)
                .radius(2.0)
                .fill(t.text_secondary.alpha(0.4))
                .a11y_hidden(),
        )
        .child(content);
    [scrim, card]
}

fn albums_sheet(s: &State) -> El {
    let p = &s.lib.picker;
    let total = p.items.as_ref().map_or(0, Vec::len);
    let newest = p
        .items
        .as_ref()
        .and_then(|i| i.first())
        .map(|i| i.uri.clone());
    let mut list = col().w_full().px(8.0).child(album_row(
        s,
        "album-all".into(),
        "All photos",
        total,
        newest.as_deref(),
        p.album.is_none(),
        None,
    ));
    for a in &p.albums {
        list = list.child(album_row(
            s,
            format!("album-{}", a.id),
            &a.name,
            a.count,
            Some(&a.cover),
            p.album.as_deref() == Some(a.id.as_str()),
            Some(a.id.clone()),
        ));
    }
    let t = tok::theme(true);
    let files = row()
        .key("album-files")
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label("Other files")
        .child(
            el().size(44.0, 44.0)
                .radius(8.0)
                .center()
                .fill(t.bg)
                .child(icon(s, "ui:open", 20.0))
                .a11y_hidden(),
        )
        .child(
            col()
                .grow(1.0)
                .child(text("Other files…").font(type_::TITLE).color(t.text))
                .child(
                    text("Copied into Prism")
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press(pick_files);
    col()
        .w_full()
        .child(
            text("Location")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(20.0)
                .py(8.0),
        )
        .child(
            col()
                .w_full()
                .max_h(440.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(list.child(files)),
        )
}

pub(crate) fn copy_picked(s: &mut State, handles: Vec<FileHandle>) {
    let Some(dir) = s.lib.library.originals_dir() else {
        s.toast_what_happened("No app storage to copy the files into", ToastKind::Error);
        return;
    };
    let n = handles.len();
    s.lib.copy_batches += 1;
    s.lib.copying.push_back(
        format!("copy-{}", s.lib.copy_batches),
        Box::new(move || library::copy_originals(&dir, &handles)),
    );
    s.toast_work_going_on(format!("Copying {n} file{}…", plural(n)));
}

fn pick_files(s: &mut State, tx: &mut Tx) {
    s.lib.picker.close_albums();
    let options = FileDialogOptions {
        title: "Import photos".into(),
        ..Default::default()
    };
    tx.pick_files(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(handles)) if !handles.is_empty() => copy_picked(s, handles),
        Ok(_) => {}
        Err(e) => s.toast_what_happened(format!("Picker failed: {e}"), ToastKind::Error),
    });
}

fn album_row(
    s: &State,
    key: String,
    name: &str,
    count: usize,
    cover: Option<&str>,
    current: bool,
    id: Option<String>,
) -> El {
    let t = tok::theme(true);
    let mut thumb = el().size(44.0, 44.0).radius(8.0).fill(t.bg).a11y_hidden();
    if let Some(uri) = cover {
        thumb = thumb.pixels_fit(&s.lib.thumbs.record_demand(&ThumbKey::Media(uri.to_string()), SMALLEST_BUCKET_ON_SCREEN_PX), SurfaceFit::Fill);
    }
    row()
        .key(key)
        .w_full()
        .h(56.0)
        .px(12.0)
        .gap(12.0)
        .radius(12.0)
        .center_y()
        .fill(if current {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("{name}, {count} photos"))
        .child(thumb)
        .child(
            col()
                .grow(1.0)
                .child(
                    text(name.to_string())
                        .font(type_::TITLE)
                        .color(t.text)
                        .nowrap()
                        .truncate(),
                )
                .child(
                    text(count.to_string())
                        .font(type_::LABEL)
                        .color(t.text_secondary),
                )
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| {
            s.lib.picker.album = id.clone();
            s.lib.picker.close_albums();
            s.lib.refilter();
        })
}

fn filter_sheet(s: &State) -> El {
    let t = tok::theme(true);
    let p = &s.lib.picker;
    let present: BTreeSet<MediaKind> = p.items.iter().flatten().map(|i| i.kind).collect();
    let mut kinds = row().w_full().gap(6.0).flex_wrap();
    for k in MediaKind::ALL.into_iter().filter(|k| present.contains(k)) {
        kinds = kinds.child(
            pill_button(
                format!("filter-kind-{}", k.label()),
                k.label(),
                p.filter.kinds.contains(&k),
            )
            .on_press(move |s: &mut State| {
                let kinds = &mut s.lib.picker.filter.kinds;
                if !kinds.remove(&k) {
                    kinds.insert(k);
                }
                s.lib.refilter();
            }),
        );
    }
    let mut dates = row().w_full().gap(6.0).flex_wrap();
    for (i, w) in Within::ALL.into_iter().enumerate() {
        dates = dates.child(
            pill_button(format!("filter-date-{i}"), w.label(), p.filter.within == w).on_press(
                move |s: &mut State| {
                    s.lib.picker.filter.within = w;
                    s.lib.refilter();
                },
            ),
        );
    }
    let new = pill_button(
        "filter-new".into(),
        "Not yet imported",
        p.filter.not_imported,
    )
    .on_press(|s: &mut State| {
        let f = &mut s.lib.picker.filter;
        f.not_imported = !f.not_imported;
        s.lib.refilter();
    });
    let section = |label: &str| {
        text(label.to_string())
            .font(type_::SECTION)
            .color(t.text_secondary)
            .pt(8.0)
    };
    col()
        .w_full()
        .px(20.0)
        .gap(4.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Filter")
                        .font(TextStyle::new(16.0, 600.0))
                        .color(t.text),
                )
                .child(spacer())
                .child(
                    value_entry::dialog_button(crate::Look::of(s), "filter-reset", "Reset", false).on_press(
                        |s: &mut State| {
                            s.lib.picker.filter = Filter::default();
                            s.lib.refilter();
                        },
                    ),
                ),
        )
        .child(section("Type"))
        .child(kinds)
        .child(section("Show"))
        .child(row().w_full().child(new))
        .child(section("Date"))
        .child(dates)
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
