//! The screens around the editor: the Library (where the app starts: the imported photos,
//! newest first, each showing its current edit), the import picker (the phone's photos by
//! album, with filters and multi-select) and Settings.
//!
//! Flow: Library → Add → picker → select → Done → "Import N photos?" → OK imports them without
//! edits and returns to the Library; a single photo opens straight in the editor instead.
//! Tapping a Library photo opens it in the editor; its edits are saved to the library as they
//! are made ([`poll`]), and leaving the editor refreshes its thumbnail.

use crate::library::{self, Library, Photo, THUMB_LONG_EDGE};
use crate::media::{self, Access, Album, Media, MediaItem, MediaKind, Thumb};
use crate::settings::{ExportQuality, PhotoDrag};
use crate::{State, ToastKind, header_button, icon, modal_layers, pill_button, value_entry};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, El, FileDialogOptions, FileHandle, FileHandleProvider, GrowthSpec, Latest, Pixels,
    ScrollSpec, SurfaceFit, Tx, Waker, col, el, row, text,
};
use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Which screen is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Library,
    Picker,
    Settings,
    Editor,
}

/// Columns of the Library grid and of the picker grid.
const LIBRARY_COLS: usize = 3;
const PICKER_COLS: usize = 4;
const GRID_GAP: f32 = 2.0;
/// Long edge of a picker thumbnail, in pixels.
const PICK_THUMB: u32 = 256;
/// Thumbnails kept in memory at once (the rest are loaded again when scrolled back to).
const THUMB_CACHE: usize = 360;
/// How long edits must rest before they are saved.
const SAVE_DELAY: f64 = 0.8;
/// How often the picker checks whether access was granted while it waits for it.
const ACCESS_RECHECK: Duration = Duration::from_millis(600);
const DAY_SECS: i64 = 24 * 60 * 60;

/// The picker's date filter.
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

/// The picker's filters.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Filter {
    /// File types shown; empty shows all.
    pub(crate) kinds: BTreeSet<MediaKind>,
    /// Hide photos already in the library.
    pub(crate) not_imported: bool,
    pub(crate) within: Within,
}

impl Filter {
    fn is_active(&self) -> bool {
        *self != Filter::default()
    }
}

/// The import picker's state.
#[derive(Default)]
pub(crate) struct Picker {
    /// Every photo on the phone, newest first; `None` until loaded.
    pub(crate) items: Option<Vec<MediaItem>>,
    pub(crate) albums: Vec<Album>,
    loading: Latest<Result<Vec<MediaItem>, String>>,
    pub(crate) error: Option<String>,
    /// Access was asked for once while this picker was open.
    asked: bool,
    /// The album shown (its id); `None` is All.
    pub(crate) album: Option<String>,
    pub(crate) albums_open: bool,
    pub(crate) filter_open: bool,
    pub(crate) filter: Filter,
    /// Indices into `items` the grid shows (album and filters applied).
    pub(crate) visible: Vec<usize>,
    /// Selected photos' URIs, in the order they were tapped.
    pub(crate) selected: Vec<String>,
    /// The "Import N photos?" dialog is open.
    pub(crate) confirm: bool,
    /// Files picked with the system's file picker, waiting for the import dialog.
    pub(crate) files: Vec<FileHandle>,
}

/// Background thumbnail loading (library and picker): views ask for thumbnails as their rows
/// are built ([`Thumbs::get`]); `poll` queues what was asked for and lands what is done.
pub(crate) struct Thumbs {
    shared: Arc<ThumbShared>,
    pixels: RefCell<HashMap<String, Pixels>>,
    wanted: RefCell<Vec<String>>,
    /// Keys queued, loaded or failed (never retried until evicted).
    known: HashSet<String>,
    /// Least recently asked for first, for eviction.
    order: VecDeque<String>,
}

type ThumbJob = Box<dyn FnOnce() -> Result<Thumb, String> + Send>;

#[derive(Default)]
struct ThumbShared {
    queue: Mutex<VecDeque<(String, ThumbJob)>>,
    work: Condvar,
    done: Mutex<Vec<(String, Result<Thumb, String>)>>,
    waker: Mutex<Option<Waker>>,
    started: AtomicBool,
    closed: AtomicBool,
    /// A job is running on the worker.
    running: AtomicBool,
}

impl Default for Thumbs {
    fn default() -> Self {
        Self {
            shared: Arc::new(ThumbShared::default()),
            pixels: RefCell::new(HashMap::new()),
            wanted: RefCell::new(Vec::new()),
            known: HashSet::new(),
            order: VecDeque::new(),
        }
    }
}

impl Drop for Thumbs {
    fn drop(&mut self) {
        self.shared.closed.store(true, Ordering::SeqCst);
        self.shared.work.notify_all();
    }
}

impl Thumbs {
    /// The image for `key`, asking for it to be loaded. It fills in when it lands, without
    /// the view running again.
    fn get(&self, key: &str) -> Pixels {
        self.wanted.borrow_mut().push(key.to_string());
        self.pixels
            .borrow_mut()
            .entry(key.to_string())
            .or_default()
            .clone()
    }

    /// Queues `job` for `key` ahead of everything else, replacing any older result.
    fn push_front(&mut self, key: String, job: ThumbJob) {
        self.known.insert(key.clone());
        let mut q = self.shared.queue.lock().unwrap_or_else(|p| p.into_inner());
        q.retain(|(k, _)| *k != key);
        q.push_front((key, job));
        drop(q);
        self.start();
    }

    /// Queues the thumbnails asked for since the last call, building each new one's job with
    /// `job`. The newest asks go first (rows just scrolled into view); the queue keeps at most
    /// [`THUMB_CACHE`] jobs, dropping the longest-waiting ones (rows long scrolled past).
    fn queue_wanted(&mut self, job: impl Fn(&str) -> Option<ThumbJob>) {
        let wanted = std::mem::take(&mut *self.wanted.borrow_mut());
        if wanted.is_empty() {
            return;
        }
        let mut q = self.shared.queue.lock().unwrap_or_else(|p| p.into_inner());
        let mut front = Vec::new();
        for key in &wanted {
            self.order.retain(|k| k != key);
            self.order.push_back(key.clone());
            if let Some(at) = q.iter().position(|(k, _)| k == key) {
                front.extend(q.remove(at));
            } else if self.known.insert(key.clone())
                && let Some(j) = job(key)
            {
                front.push((key.clone(), j));
            }
        }
        for j in front.into_iter().rev() {
            q.push_front(j);
        }
        while q.len() > THUMB_CACHE {
            if let Some((k, _)) = q.pop_back() {
                self.known.remove(&k);
            }
        }
        drop(q);
        self.start();
        // Evict the least recently asked for beyond the cache size.
        while self.order.len() > THUMB_CACHE {
            if let Some(k) = self.order.pop_front() {
                self.known.remove(&k);
                self.pixels.borrow_mut().remove(&k);
            }
        }
    }

    /// Lands finished thumbnails. True when any landed.
    fn land(&mut self) -> bool {
        let done = std::mem::take(&mut *self.shared.done.lock().unwrap_or_else(|p| p.into_inner()));
        let any = !done.is_empty();
        for (key, r) in done {
            match r {
                Ok(t) => {
                    if let Some(px) = self.pixels.borrow().get(&key) {
                        px.set(t.width, t.height, t.rgba);
                    } else if self.known.contains(&key) {
                        let px = Pixels::new();
                        px.set(t.width, t.height, t.rgba);
                        self.pixels.borrow_mut().insert(key, px);
                    }
                }
                Err(e) => eprintln!("prism: no thumbnail for {key}: {e}"),
            }
        }
        any
    }

    /// Forgets `key` so it is loaded again when next asked for.
    fn forget(&mut self, key: &str) {
        self.known.remove(key);
    }

    /// Jobs queued, running or not landed yet.
    #[cfg(test)]
    fn pending(&self) -> bool {
        let queued = !self
            .shared
            .queue
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty();
        let done = !self
            .shared
            .done
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_empty();
        queued || done || self.shared.running.load(Ordering::SeqCst)
    }

    fn set_waker(&self, waker: Waker) {
        *self.shared.waker.lock().unwrap_or_else(|p| p.into_inner()) = Some(waker);
    }

    /// Starts the worker thread on first use.
    fn start(&self) {
        if self.shared.started.swap(true, Ordering::SeqCst) {
            self.shared.work.notify_one();
            return;
        }
        let shared = self.shared.clone();
        let spawned = std::thread::Builder::new()
            .name("prism-thumbs".into())
            .spawn(move || {
                loop {
                    let job = {
                        let mut q = shared.queue.lock().unwrap_or_else(|p| p.into_inner());
                        loop {
                            if shared.closed.load(Ordering::SeqCst) {
                                return;
                            }
                            if let Some(j) = q.pop_front() {
                                shared.running.store(true, Ordering::SeqCst);
                                break j;
                            }
                            q = shared.work.wait(q).unwrap_or_else(|p| p.into_inner());
                        }
                    };
                    let (key, work) = job;
                    let r = crate::guard(work, |p| p);
                    shared
                        .done
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .push((key, r));
                    shared.running.store(false, Ordering::SeqCst);
                    if let Some(w) = shared
                        .waker
                        .lock()
                        .unwrap_or_else(|p| p.into_inner())
                        .as_ref()
                    {
                        w();
                    }
                }
            });
        if spawned.is_err() {
            self.shared.started.store(false, Ordering::SeqCst);
        }
    }
}

/// Everything the Library, picker and Settings screens keep.
pub(crate) struct LibraryUi {
    pub(crate) screen: Screen,
    pub(crate) library: Library,
    pub(crate) media: Arc<dyn Media>,
    /// The library photo open in the editor.
    pub(crate) editing: Option<u64>,
    /// `State::edit_rev` last saved (or loaded) for `editing`.
    saved_rev: u64,
    /// The newest `edit_rev` seen, and when (clock seconds), to save once edits rest.
    seen_rev: (u64, f64),
    saver: Latest<Result<(), String>>,
    /// Library photos whose original can no longer be read.
    pub(crate) missing: HashSet<u64>,
    missing_check: Latest<HashSet<u64>>,
    /// Library multi-select (for delete): on, and the photos selected.
    pub(crate) selecting: bool,
    pub(crate) selection: Vec<u64>,
    pub(crate) confirm_delete: bool,
    /// Copying picked files into the library.
    copying: Latest<Result<Vec<(String, String)>, String>>,
    pub(crate) picker: Picker,
    thumbs: Thumbs,
}

impl LibraryUi {
    pub(crate) fn new(app_dir: Option<&Path>, media: Arc<dyn Media>) -> Self {
        let mut ui = Self {
            screen: Screen::Library,
            library: Library::load(app_dir),
            media,
            editing: None,
            saved_rev: 0,
            seen_rev: (0, 0.0),
            saver: Latest::default(),
            missing: HashSet::new(),
            missing_check: Latest::default(),
            selecting: false,
            selection: Vec::new(),
            confirm_delete: false,
            copying: Latest::default(),
            picker: Picker::default(),
            thumbs: Thumbs::default(),
        };
        ui.check_missing();
        ui
    }

    pub(crate) fn set_waker(&self, waker: Waker) {
        self.saver.set_waker(waker.clone());
        self.missing_check.set_waker(waker.clone());
        self.copying.set_waker(waker.clone());
        self.picker.loading.set_waker(waker.clone());
        self.thumbs.set_waker(waker);
    }

    /// Looks for library photos whose original is gone, in the background.
    fn check_missing(&mut self) {
        let photos: Vec<(u64, String)> = self
            .library
            .photos()
            .iter()
            .map(|p| (p.id, p.uri.clone()))
            .collect();
        if photos.is_empty() {
            return;
        }
        let media = self.media.clone();
        let originals = self.library.originals_dir();
        self.missing_check.request(photos, move |photos| {
            photos
                .into_iter()
                .filter(|(_, uri)| !original_exists(media.as_ref(), originals.as_deref(), uri))
                .map(|(id, _)| id)
                .collect()
        });
    }

    /// Work in flight that tests wait on.
    #[cfg(test)]
    pub(crate) fn busy(&self) -> bool {
        self.saver.is_pending()
            || self.missing_check.is_pending()
            || self.copying.is_pending()
            || self.picker.loading.is_pending()
            || self.thumbs.pending()
    }

    /// Re-applies the picker's album and filters.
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
}

/// The original `uri` can still be read: a copy in the library's `originals` folder, or a
/// media item.
fn original_exists(media: &dyn Media, originals: Option<&Path>, uri: &str) -> bool {
    match (Library::copy_name(uri), originals) {
        (Some(name), Some(dir)) => dir.join(name).is_file(),
        (Some(_), None) => false,
        (None, _) => media.exists(uri),
    }
}

/// A library photo's original, opened when it is read (on the open worker, never the UI
/// thread).
struct Original {
    media: Arc<dyn Media>,
    originals: Option<std::path::PathBuf>,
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

fn thumb_from(px: &(u32, u32, Vec<u8>)) -> Thumb {
    Thumb {
        width: px.0,
        height: px.1,
        rgba: px.2.clone(),
    }
}

// ── actions ─────────────────────────────────────────────────────────

/// Shows the Library (from the editor, the picker or Settings). Leaving the editor saves the
/// photo's edits and refreshes its thumbnail; missing originals are looked for again.
pub(crate) fn show_library(s: &mut State) {
    if s.lib.screen == Screen::Editor {
        leave_editor(s);
    }
    s.lib.screen = Screen::Library;
    s.lib.picker.albums_open = false;
    s.lib.picker.filter_open = false;
    s.lib.picker.confirm = false;
    // Originals may have been deleted on the phone meanwhile.
    s.lib.check_missing();
}

/// Saves the open library photo and refreshes its thumbnail from the current preview.
fn leave_editor(s: &mut State) {
    save_now(s);
    let Some(id) = s.lib.editing else { return };
    // Still opening: the editor shows the previous photo, not this one.
    if s.open_in_flight {
        return;
    }
    if let Some(rec) = &s.rec {
        let edited = !rec.stack.is_empty();
        if let Err(e) = s.lib.library.note_opened(id, &rec.source.id, edited) {
            s.show_toast(e, ToastKind::Error);
        }
    }
    // The fit preview is the current edit, unless a crop tool shows the photo uncropped.
    if s.has_preview
        && s.base_crop_view.is_none()
        && let Some(px) = s.preview.to_rgba()
    {
        let path = s.lib.library.thumb_path(id);
        s.lib.thumbs.push_front(
            format!("l:{id}"),
            Box::new(move || {
                let img = image::RgbaImage::from_raw(px.0, px.1, px.2).ok_or("bad preview")?;
                let t = media::fit_thumb(image::DynamicImage::ImageRgba8(img), THUMB_LONG_EDGE);
                if let Some(path) = path {
                    library::write_thumb(&path, t.width, t.height, &t.rgba)?;
                }
                Ok(t)
            }),
        );
    }
}

/// Saves the open library photo's record now if it changed since the last save.
pub(crate) fn save_now(s: &mut State) {
    let (Some(_), Some(rec)) = (s.lib.editing, &s.rec) else {
        return;
    };
    if s.lib.saved_rev == s.edit_rev {
        return;
    }
    s.lib.saved_rev = s.edit_rev;
    let (store, rec) = (s.lib.library.store(), rec.clone());
    s.lib.saver.request((), move |_| {
        crate::guard(
            move || store.save(&rec.source.id, &rec).map_err(|e| e.to_string()),
            |p| p,
        )
    });
}

/// Opens library photo `id` in the editor.
pub(crate) fn open_photo(s: &mut State, id: u64) {
    let Some(photo) = s.lib.library.get(id) else {
        return;
    };
    if s.lib.missing.contains(&id) {
        s.show_toast(
            format!("The original of {} is missing", photo.name),
            ToastKind::Error,
        );
        return;
    }
    if s.engine.is_none() {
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
    let store = s.lib.library.store();
    s.open_with_store(handle, store);
    s.lib.editing = Some(id);
}

/// A photo opened in the editor ([`State::open_result`]): notes its record in the library.
pub(crate) fn opened(s: &mut State) {
    s.lib.saved_rev = s.edit_rev;
    s.lib.seen_rev = (s.edit_rev, s.clock);
    if let (Some(id), Some(rec)) = (s.lib.editing, &s.rec) {
        let edited = !rec.stack.is_empty();
        if let Err(e) = s.lib.library.note_opened(id, &rec.source.id, edited) {
            s.show_toast(e, ToastKind::Error);
        }
    }
}

/// An open failed ([`State::open_result`]): a library photo that could not be read is shown
/// as missing, and with no photo left to edit the Library comes back.
pub(crate) fn open_failed(s: &mut State, msg: &str) {
    if let Some(id) = s.lib.editing
        && msg.starts_with("read failed")
    {
        s.lib.missing.insert(id);
    }
    if s.rec.is_none() && s.lib.screen == Screen::Editor && s.lib.editing.is_some() {
        s.lib.editing = None;
        s.lib.screen = Screen::Library;
    }
}

/// Opens the import picker, loading the phone's photos (or asking for access first).
pub(crate) fn open_picker(s: &mut State) {
    s.lib.screen = Screen::Picker;
    let p = &mut s.lib.picker;
    p.selected.clear();
    p.files.clear();
    p.confirm = false;
    p.albums_open = false;
    p.filter_open = false;
    p.asked = false;
    load_items(s);
}

fn load_items(s: &mut State) {
    if s.lib.media.access() != Access::Granted {
        return;
    }
    s.lib.picker.error = None;
    let media = s.lib.media.clone();
    s.lib
        .picker
        .loading
        .request((), move |_| crate::guard(move || media.items(), |p| p));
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

/// How many photos the import dialog imports.
fn import_count(p: &Picker) -> usize {
    if p.files.is_empty() {
        p.selected.len()
    } else {
        p.files.len()
    }
}

/// OK in the import dialog: imports the selection (or the picked files, copied) without
/// edits. One photo opens in the editor; more return to the Library.
fn confirm_import(s: &mut State) {
    s.lib.picker.confirm = false;
    if !s.lib.picker.files.is_empty() {
        let files = std::mem::take(&mut s.lib.picker.files);
        let Some(dir) = s.lib.library.originals_dir() else {
            s.show_toast("No app storage to copy the files into", ToastKind::Error);
            return;
        };
        s.show_toast("Copying…", ToastKind::Info);
        s.lib.copying.request(files, move |files| {
            crate::guard(move || library::copy_originals(&dir, &files), |p| p)
        });
        return;
    }
    let Some(items) = &s.lib.picker.items else {
        return;
    };
    let picked: Vec<(String, String)> = s
        .lib
        .picker
        .selected
        .iter()
        .filter_map(|uri| items.iter().find(|it| it.uri == *uri))
        .map(|it| (it.uri.clone(), it.name.clone()))
        .collect();
    finish_import(s, &picked);
}

/// Adds `picked` (URI, name) to the library and leaves the picker.
fn finish_import(s: &mut State, picked: &[(String, String)]) {
    let ids = match s.lib.library.import(picked, now_secs()) {
        Ok(ids) => ids,
        Err(e) => {
            s.show_toast(e, ToastKind::Error);
            return;
        }
    };
    s.lib.picker.selected.clear();
    let skipped = picked.len() - ids.len();
    s.lib.screen = Screen::Library;
    if picked.len() == 1 {
        // A single photo goes straight to the editor, even when it was imported before.
        let id = ids.first().copied().or_else(|| {
            s.lib
                .library
                .photos()
                .iter()
                .find(|p| p.uri == picked[0].0)
                .map(|p| p.id)
        });
        if let Some(id) = id {
            s.lib.missing.remove(&id);
            open_photo(s, id);
        }
        return;
    }
    if skipped > 0 {
        s.show_toast(format!("{skipped} already in the library"), ToastKind::Info);
    }
}

/// Library: deletes the selected photos (from the library only).
fn delete_selected(s: &mut State) {
    s.lib.confirm_delete = false;
    for id in std::mem::take(&mut s.lib.selection) {
        if let Err(e) = s.lib.library.remove(id) {
            s.show_toast(e, ToastKind::Error);
        }
        s.lib.missing.remove(&id);
        s.lib.thumbs.forget(&format!("l:{id}"));
        if s.lib.editing == Some(id) {
            s.lib.editing = None;
        }
    }
    s.lib.selecting = false;
}

/// Android's Back on these screens (and in the editor, once nothing else took it): closes
/// what is open, else goes back toward the Library. False on the Library itself (the app
/// leaves).
pub(crate) fn on_back(s: &mut State) -> bool {
    match s.lib.screen {
        Screen::Library => {
            if s.lib.confirm_delete {
                s.lib.confirm_delete = false;
            } else if s.lib.selecting {
                s.lib.selecting = false;
                s.lib.selection.clear();
            } else {
                return false;
            }
        }
        Screen::Picker => {
            let p = &mut s.lib.picker;
            if p.confirm {
                p.confirm = false;
                p.files.clear();
            } else if p.albums_open || p.filter_open {
                p.albums_open = false;
                p.filter_open = false;
            } else {
                show_library(s);
            }
        }
        Screen::Settings => show_library(s),
        Screen::Editor => {
            if crate::panel_view(s) != crate::PanelView::Hidden {
                crate::close_panels(s);
            } else {
                show_library(s);
            }
        }
    }
    true
}

/// Background answers and autosave. True when the view changed.
pub(crate) fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(r) = s.lib.picker.loading.take() {
        match r {
            Ok(items) => {
                s.lib.picker.albums = media::albums(&items);
                if s.lib
                    .picker
                    .album
                    .as_ref()
                    .is_some_and(|a| !s.lib.picker.albums.iter().any(|x| x.id == *a))
                {
                    s.lib.picker.album = None;
                }
                s.lib.picker.items = Some(items);
            }
            Err(e) => s.lib.picker.error = Some(e),
        }
        s.lib.refilter();
        changed = true;
    }
    if let Some(missing) = s.lib.missing_check.take() {
        s.lib.missing = missing;
        changed = true;
    }
    if let Some(Err(e)) = s.lib.saver.take() {
        s.show_toast(format!("Edits not saved: {e}"), ToastKind::Error);
        changed = true;
    }
    if let Some(r) = s.lib.copying.take() {
        match r {
            Ok(picked) => finish_import(s, &picked),
            Err(e) => s.show_toast(format!("Import failed: {e}"), ToastKind::Error),
        }
        changed = true;
    }
    // Waiting for access: look again shortly (the system dialog or settings answer it).
    if s.lib.screen == Screen::Picker && s.lib.picker.items.is_none() {
        if s.lib.media.access() == Access::Granted {
            if !s.lib.picker.loading.is_pending() && s.lib.picker.error.is_none() {
                load_items(s);
                changed = true;
            }
        } else {
            tx.wake_after(ACCESS_RECHECK);
        }
    }
    // Autosave once edits rest for SAVE_DELAY.
    if s.lib.editing.is_some() && s.rec.is_some() && s.edit_rev != s.lib.saved_rev {
        if s.lib.seen_rev.0 != s.edit_rev {
            s.lib.seen_rev = (s.edit_rev, clock);
            tx.wake_after(Duration::from_secs_f64(SAVE_DELAY));
        } else if clock - s.lib.seen_rev.1 >= SAVE_DELAY {
            save_now(s);
        } else {
            tx.wake_after(Duration::from_secs_f64(
                SAVE_DELAY - (clock - s.lib.seen_rev.1),
            ));
        }
    }
    // Thumbnails asked for by the views.
    let media = s.lib.media.clone();
    let originals = s.lib.library.originals_dir();
    let lib_photos: HashMap<String, (String, Option<std::path::PathBuf>)> = s
        .lib
        .library
        .photos()
        .iter()
        .map(|p| {
            (
                format!("l:{}", p.id),
                (p.uri.clone(), s.lib.library.thumb_path(p.id)),
            )
        })
        .collect();
    s.lib.thumbs.queue_wanted(|key| {
        let media = media.clone();
        if let Some(uri) = key.strip_prefix("m:") {
            let uri = uri.to_string();
            return Some(Box::new(move || media.thumbnail(&uri, PICK_THUMB)));
        }
        let (uri, path) = lib_photos.get(key)?.clone();
        let originals = originals.clone();
        Some(Box::new(move || {
            if let Some(t) = path.as_deref().and_then(library::read_thumb) {
                return Ok(thumb_from(&t));
            }
            // First time: the original's thumbnail (the photo has no edits yet).
            let t = match (Library::copy_name(&uri), &originals) {
                (Some(name), Some(dir)) => media::decode_thumbnail(
                    &FileHandle::from_path(dir.join(name)),
                    THUMB_LONG_EDGE,
                )?,
                (Some(_), None) => return Err("no copy".into()),
                (None, _) => media.thumbnail(&uri, THUMB_LONG_EDGE)?,
            };
            if let Some(path) = path {
                let _ = library::write_thumb(&path, t.width, t.height, &t.rgba);
            }
            Ok(t)
        }))
    });
    changed |= s.lib.thumbs.land();
    changed
}

// ── views ───────────────────────────────────────────────────────────

/// A full-screen page: safe-area padding, a 48 dp top bar and `body` below.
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

/// A square grid cell, one of `cols` across, showing `px` (cropped to fill).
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

/// Rows of `cols` cells over `count` items, built only near the viewport.
fn grid<S: 'static>(
    key: &str,
    count: usize,
    cols: usize,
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
    value_entry::dialog_button(key, label, true)
}

/// The Library: the imported photos, a big Add button and Settings.
pub(crate) fn library_view(s: &State, area: [f32; 4]) -> El {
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
            .on_press(|s: &mut State| {
                s.lib.selecting = false;
                s.lib.selection.clear();
            }),
            title(&format!("{} selected", lib.selection.len())),
            spacer(),
            header_button(
                s,
                "library-delete",
                "ui:remove",
                "Remove from library",
                false,
            )
            .opacity(if lib.selection.is_empty() { 0.4 } else { 1.0 })
            .on_press(|s: &mut State| {
                if !s.lib.selection.is_empty() {
                    s.lib.confirm_delete = true;
                }
            }),
        ];
    } else {
        if !photos.is_empty() {
            bar.push(
                header_button(s, "library-select", "ui:select", "Select photos", false).on_press(
                    |s: &mut State| {
                        s.lib.selecting = true;
                        s.lib.selection.clear();
                    },
                ),
            );
        }
        bar.push(
            header_button(s, "library-settings", "ui:settings", "Settings", false)
                .on_press(|s: &mut State| s.lib.screen = Screen::Settings),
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
        grid(
            "library-grid",
            photos.len(),
            LIBRARY_COLS,
            |s: &State, i| {
                let ps = s.lib.library.photos();
                let ids: Vec<String> = ps
                    .iter()
                    .skip(i * LIBRARY_COLS)
                    .take(LIBRARY_COLS)
                    .map(|p| p.id.to_string())
                    .collect();
                format!("lib-row-{}", ids.join("-"))
            },
            |s: &State, at| library_cell(s, &s.lib.library.photos()[at]),
        )
    };
    // The big Add button, bottom right over the grid.
    let add = row()
        .key("library-add")
        .pin(None, None, Some(20.0), Some(20.0))
        .h(56.0)
        .px(20.0)
        .gap(10.0)
        .radius(28.0)
        .center_y()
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
    if !lib.selecting {
        stack = stack.child(add);
    }
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    let mut out = page(area, top_bar(bar), stack);
    if lib.confirm_delete {
        let n = lib.selection.len();
        let card = dialog(
            "delete-dialog",
            &format!("Remove {n} photo{} from the library?", plural(n)),
            "Their edits are removed too. The originals stay on your phone.",
            "delete-cancel",
            "delete-ok",
            "Remove",
            |s: &mut State| s.lib.confirm_delete = false,
            delete_selected,
        );
        out = out.children(modal_layers("delete", 0.55, card));
    }
    out
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "" } else { "s" }
}

fn library_cell(s: &State, p: &Photo) -> El {
    let t = tok::theme(true);
    let id = p.id;
    let px = s.lib.thumbs.get(&format!("l:{id}"));
    let missing = s.lib.missing.contains(&id);
    let selected = s.lib.selection.contains(&id);
    let mut c = cell(format!("lib-photo-{id}"), LIBRARY_COLS, &px)
        .label(p.name.clone())
        .opacity(if missing { 0.45 } else { 1.0 })
        .on_press(move |s: &mut State| {
            if s.lib.selecting {
                let sel = &mut s.lib.selection;
                match sel.iter().position(|x| *x == id) {
                    Some(at) => {
                        sel.remove(at);
                    }
                    None => sel.push(id),
                }
            } else {
                open_photo(s, id);
            }
        });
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
            el().pin(None, Some(6.0), Some(6.0), None)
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
    }
    c
}

/// A selection mark at a cell's top right: a ring, filled when selected (with its number in
/// the selection order, when given).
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
                .child(value_entry::dialog_button(cancel_key, "Cancel", false).on_press(on_cancel))
                .child(
                    value_entry::dialog_button(ok_key, ok, true)
                        .default_button()
                        .on_press(on_ok),
                ),
        )
}

/// The import picker.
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
        .on_press(|s: &mut State| {
            let p = &mut s.lib.picker;
            p.albums_open = !p.albums_open;
            p.filter_open = false;
        });
    let bar = top_bar(vec![
        header_button(s, "picker-close", "ui:close", "Close", false).on_press(show_library),
        location,
        spacer(),
        header_button(
            s,
            "picker-filter",
            "ui:filter",
            "Filter",
            p.filter.is_active() || p.filter_open,
        )
        .on_press(|s: &mut State| {
            let p = &mut s.lib.picker;
            p.filter_open = !p.filter_open;
            p.albums_open = false;
        }),
    ]);
    let access = s.lib.media.access();
    let body = if access != Access::Granted {
        access_card(s)
    } else if let Some(e) = &p.error {
        message_card("picker-error", "Can't read your photos", e)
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
    // The selection bar.
    let n = p.selected.len();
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
            value_entry::dialog_button("picker-clear", "Clear", false)
                .on_press(|s: &mut State| s.lib.picker.selected.clear())
        }))
        .child(
            accent_button("picker-done", "Done")
                .opacity(if n == 0 { 0.4 } else { 1.0 })
                .on_press(|s: &mut State| {
                    if !s.lib.picker.selected.is_empty() {
                        s.lib.picker.confirm = true;
                    }
                }),
        );
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    let mut out = page(
        area,
        bar,
        col().w_full().grow(1.0).min_h(0.0).child(stack).child(done),
    );
    if p.albums_open {
        out = out.children(sheet("albums", albums_sheet(s), area[2]));
    } else if p.filter_open {
        out = out.children(sheet("filters", filter_sheet(s), area[2]));
    }
    if p.confirm {
        let n = import_count(p);
        let card = dialog(
            "import-dialog",
            &format!("Import {n} photo{}?", plural(n)),
            if n == 1 {
                "It is added to your library without edits and opens in the editor."
            } else {
                "They are added to your library without edits."
            },
            "import-cancel",
            "import-ok",
            "OK",
            |s: &mut State| {
                s.lib.picker.confirm = false;
                s.lib.picker.files.clear();
            },
            confirm_import,
        );
        out = out.children(modal_layers("import", 0.55, card));
    }
    out
}

fn pick_cell(s: &State, item: &MediaItem) -> El {
    let px = s.lib.thumbs.get(&format!("m:{}", item.uri));
    let order = s.lib.picker.selected.iter().position(|u| *u == item.uri);
    let uri = item.uri.clone();
    let imported = s.lib.library.contains_uri(&item.uri);
    let mut c = cell(format!("pick-{}", item.uri), PICKER_COLS, &px)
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

/// Asks for access to the photos; after a refusal, also offers the system settings.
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
            value_entry::dialog_button("picker-settings", "Open settings", false).on_press(
                |s: &mut State| {
                    if !s.lib.media.open_app_settings() {
                        s.show_toast("Can't open the settings", ToastKind::Error);
                    }
                },
            )
        }))
}

/// A bottom sheet over the screen: a scrim (tap closes) and `content` at the bottom, above
/// the `bottom` safe-area inset.
fn sheet(key: &str, content: El, bottom: f32) -> [El; 2] {
    let t = tok::theme(true);
    let close = |s: &mut State| {
        s.lib.picker.albums_open = false;
        s.lib.picker.filter_open = false;
    };
    let scrim = el()
        .key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(0.45))
        .on_press(close)
        .a11y_hidden();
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

/// The location panel: All, then every album with its count and cover, then the system's
/// file picker for photos MediaStore doesn't list.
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
        .on_press_tx(pick_files);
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

/// The system's file picker, for photos the albums don't list (copied into the library, since
/// the app can't keep access to a picked file across launches).
fn pick_files(s: &mut State, tx: &mut Tx) {
    s.lib.picker.albums_open = false;
    let options = FileDialogOptions {
        title: "Import photos".into(),
        ..Default::default()
    };
    tx.pick_files(options, |s: &mut State, res, _tx: &mut Tx| match res {
        Ok(Some(handles)) if !handles.is_empty() => {
            s.lib.picker.files = handles;
            s.lib.picker.confirm = true;
        }
        Ok(_) => {}
        Err(e) => s.show_toast(format!("Picker failed: {e}"), ToastKind::Error),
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
        thumb = thumb.pixels_fit(&s.lib.thumbs.get(&format!("m:{uri}")), SurfaceFit::Fill);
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
            s.lib.picker.albums_open = false;
            s.lib.refilter();
        })
}

/// The filter panel: file types present, not yet imported, and date.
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
                    value_entry::dialog_button("filter-reset", "Reset", false).on_press(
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

/// Settings.
pub(crate) fn settings_view(s: &State, area: [f32; 4]) -> El {
    let t = tok::theme(true);
    let st = &s.settings;
    let bar = top_bar(vec![
        header_button(s, "settings-back", "ui:back", "Back", false).on_press(show_library),
        title("Settings"),
        spacer(),
    ]);
    let group = |label: &str, hint: &str, control: El| {
        col()
            .w_full()
            .gap(6.0)
            .py(10.0)
            .child(text(label.to_string()).font(type_::TITLE).color(t.text))
            .children((!hint.is_empty()).then(|| {
                text(hint.to_string())
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .wrap()
            }))
            .child(control)
    };
    let gestures = crate::segmented_control(
        PhotoDrag::ALL
            .iter()
            .enumerate()
            .map(|(i, &g)| {
                crate::segment_button(
                    format!("setting-gesture-{i}"),
                    g.label(),
                    st.photo_drag == g,
                )
                .on_press(move |s: &mut State| set(s, |st| st.photo_drag = g))
            })
            .collect(),
    );
    let quality = crate::segmented_control(
        ExportQuality::ALL
            .iter()
            .enumerate()
            .map(|(i, &q)| {
                crate::segment_button(
                    format!("setting-quality-{i}"),
                    q.label(),
                    st.export_quality == q,
                )
                .on_press(move |s: &mut State| set(s, |st| st.export_quality = q))
            })
            .collect(),
    );
    let vignette = crate::segmented_control(vec![
        crate::segment_button(
            "setting-vignette-on".into(),
            "On",
            st.raw_vignette_correction,
        )
        .on_press(|s: &mut State| set(s, |st| st.raw_vignette_correction = true)),
        crate::segment_button(
            "setting-vignette-off".into(),
            "Off",
            !st.raw_vignette_correction,
        )
        .on_press(|s: &mut State| set(s, |st| st.raw_vignette_correction = false)),
    ]);
    let body = col()
        .w_full()
        .grow(1.0)
        .px(16.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(group(
            "Drag on the photo",
            "With a tool open, one finger on the photo adjusts its sliders and two fingers pan. Choose whether one finger still adjusts once zoomed in, or pans.",
            gestures,
        ))
        .child(group(
            "Export quality",
            "JPEG quality of exported photos.",
            quality,
        ))
        .child(group(
            "Vignette correction for new RAW photos",
            "Turns on lens vignette correction when a RAW photo is opened for the first time.",
            vignette,
        ));
    let mut stack = el().w_full().grow(1.0).min_h(0.0).child(body);
    if let Some(toast) = crate::toast_host(s) {
        stack = stack.child(toast);
    }
    page(area, bar, stack)
}

/// Changes a setting and keeps it.
fn set(s: &mut State, f: impl FnOnce(&mut crate::settings::Settings)) {
    f(&mut s.settings);
    crate::settings::save(s);
}

#[cfg(test)]
impl State {
    /// Library photo `id`'s thumbnail, once a view asked for it.
    pub(crate) fn lib_thumb(&self, id: u64) -> Option<Pixels> {
        self.lib
            .thumbs
            .pixels
            .borrow()
            .get(&format!("l:{id}"))
            .cloned()
    }
}

/// Library photo `id`'s edit record id, once it was opened.
#[cfg(test)]
pub(crate) fn source_of(s: &State, id: u64) -> Option<prism_core::edit::SourceId> {
    s.lib
        .library
        .get(id)?
        .source
        .clone()
        .map(prism_core::edit::SourceId)
}
