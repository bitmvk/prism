use super::*;
use crate::app_tests::{idle, settle, settle_still, tap, toast_text};
use crate::library::{PhotoId, THUMB_BUCKETS, ThumbPicture};
use crate::library_batch::line::Stage;
use crate::library_ui::desk::screen::folder_row_key;
use crate::library_ui::{LibraryConfirm, LibraryUi, Screen, ThumbKey};
use crate::media::{Access, Exists, Media, MediaItem, MediaKind, Thumb};
use rune::{Env, Runtime};
use std::sync::atomic::Ordering;
use std::sync::atomic::{AtomicBool, AtomicU64};

mod desk_grid;
mod desk_tagging;

type Rt = Runtime<State>;

#[derive(Default)]
struct FakeMedia {
    access: Mutex<Option<Access>>,
    grants: bool,
    asked: AtomicU64,
    settings_opened: AtomicU64,
    items: Mutex<Vec<(MediaItem, Vec<u8>)>>,
    resumes: AtomicU64,
    thumb_failures: AtomicU64,
    exists_unknown: AtomicBool,
    asked_whether_they_exist: AtomicU64,
    files: Option<std::path::PathBuf>,
    system_thumbs: AtomicBool,
    thumbnails_asked: AtomicU64,
    items_revision: Mutex<Option<u64>>,
    listings: AtomicU64,
    system_cap: std::sync::atomic::AtomicU32,
    system_only: Mutex<HashMap<String, Vec<u8>>>,
    platform_opens: AtomicU64,
    exports: crate::media::ExportSink,
    gate: Mutex<HashSet<String>>,
    gate_opened: std::sync::Condvar,
    let_through_once: Mutex<HashSet<String>>,
    held: Mutex<Vec<String>>,
    exists_calls: AtomicU64,
    exists_answers_held: Mutex<Vec<u64>>,
    panics: Mutex<HashSet<String>>,
    exists_panics: AtomicBool,
}

impl FakeMedia {
    fn with(items: Vec<(MediaItem, Vec<u8>)>) -> Arc<Self> {
        Arc::new(Self {
            access: Mutex::new(Some(Access::Full)),
            grants: true,
            items: Mutex::new(items),
            ..Default::default()
        })
    }

    fn hold(&self, uris: &[&str]) {
        let mut gate = self.gate.lock().unwrap();
        gate.extend(uris.iter().map(|u| u.to_string()));
    }

    fn hold_the_answers_of_the_next_exists_calls(&self, calls: u64) -> Vec<String> {
        let first = self.exists_calls.load(Ordering::SeqCst) + 1;
        let keys: Vec<String> = (first..first + calls).map(exists_call_gate).collect();
        self.gate.lock().unwrap().extend(keys.iter().cloned());
        keys
    }

    fn release_one(&self, key: &str) {
        self.gate.lock().unwrap().remove(key);
        self.gate_opened.notify_all();
    }

    fn release(&self) {
        self.gate.lock().unwrap().clear();
        self.gate_opened.notify_all();
    }

    fn let_one_open_through(&self, uri: &str) {
        let _gate = self.gate.lock().unwrap();
        self.let_through_once
            .lock()
            .unwrap()
            .insert(uri.to_string());
        self.gate_opened.notify_all();
    }

    fn set_access(&self, a: Access) {
        *self.access.lock().unwrap() = Some(a);
    }

    fn remove(&self, uri: &str) {
        self.items.lock().unwrap().retain(|(i, _)| i.uri != uri);
    }

    fn rewrite(&self, uri: &str, f: impl FnOnce(&mut Vec<u8>)) {
        let mut items = self.items.lock().unwrap();
        let (_, bytes) = items.iter_mut().find(|(i, _)| i.uri == uri).unwrap();
        f(bytes);
    }
}

fn exists_call_gate(call: u64) -> String {
    format!("exists-call-{call}")
}

impl Media for FakeMedia {
    crate::media::export_sink_media!(exports);
    fn access(&self) -> Access {
        self.access.lock().unwrap().unwrap_or(Access::Full)
    }
    fn request_access(&self) {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.grants {
            self.set_access(Access::Full);
        }
    }
    fn resumes(&self) -> u64 {
        self.resumes.load(Ordering::SeqCst)
    }
    fn files_dir(&self) -> Option<std::path::PathBuf> {
        self.files.clone()
    }
    fn thumbnail(&self, uri: &str, long_edge: u32) -> Result<Option<Thumb>, String> {
        self.thumbnails_asked.fetch_add(1, Ordering::SeqCst);
        let left = self.thumb_failures.load(Ordering::SeqCst);
        if left > 0 {
            self.thumb_failures.store(left - 1, Ordering::SeqCst);
            return Err("busy".into());
        }
        if let Some(png) = self.system_only.lock().unwrap().get(uri) {
            let img = image::load_from_memory(png).map_err(|e| e.to_string())?;
            return Ok(Some(crate::media::fit_thumb(img, long_edge)));
        }
        if !self.system_thumbs.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let items = self.items.lock().unwrap();
        let (_, bytes) = items.iter().find(|(i, _)| i.uri == uri).ok_or("gone")?;
        let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
        let long_edge = match self.system_cap.load(Ordering::SeqCst) {
            0 => long_edge,
            cap => long_edge.min(cap),
        };
        Ok(Some(crate::media::fit_thumb(img, long_edge)))
    }
    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        assert!(
            !self.exists_panics.load(Ordering::SeqCst),
            "the media source broke checking its photos"
        );
        self.asked_whether_they_exist
            .fetch_add(uris.len() as u64, Ordering::SeqCst);
        let items = self.items.lock().unwrap();
        let answers = uris
            .iter()
            .map(|u| {
                if self.access() != Access::Full || self.exists_unknown.load(Ordering::SeqCst) {
                    Exists::Unknown
                } else if items.iter().any(|(i, _)| i.uri == *u) {
                    Exists::Present
                } else {
                    Exists::Gone
                }
            })
            .collect();
        drop(items);
        let call = self.exists_calls.fetch_add(1, Ordering::SeqCst) + 1;
        let key = exists_call_gate(call);
        let mut gate = self.gate.lock().unwrap();
        if gate.contains(&key) {
            self.exists_answers_held.lock().unwrap().push(call);
            while gate.contains(&key) {
                gate = self.gate_opened.wait(gate).unwrap();
            }
        }
        answers
    }
    fn open_app_settings(&self) -> bool {
        self.settings_opened.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn items_revision(&self) -> Option<u64> {
        *self.items_revision.lock().unwrap()
    }
    fn items(&self) -> Result<Vec<MediaItem>, String> {
        self.listings.fetch_add(1, Ordering::SeqCst);
        Ok(self
            .items
            .lock()
            .unwrap()
            .iter()
            .map(|(i, _)| i.clone())
            .collect())
    }
    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String> {
        if self.panics.lock().unwrap().contains(uri) {
            panic!("the media source broke reading {uri}");
        }
        let mut gate = self.gate.lock().unwrap();
        if gate.contains(uri) {
            self.held.lock().unwrap().push(uri.to_string());
            while gate.contains(uri) && !self.let_through_once.lock().unwrap().remove(uri) {
                gate = self.gate_opened.wait(gate).unwrap();
            }
        }
        drop(gate);
        let items = self.items.lock().unwrap();
        let (item, bytes) = items
            .iter()
            .find(|(i, _)| i.uri == uri)
            .ok_or("the photo is no longer there")?;
        let name = if name.is_empty() { &item.name } else { name };
        Ok(FileHandle::from_bytes(name.to_string(), bytes.clone()))
    }
    fn decode_image(
        &self,
        bytes: &[u8],
        long_edge: Option<u32>,
        max_pixels: u64,
    ) -> Result<Option<Thumb>, String> {
        if long_edge.is_none() {
            self.platform_opens.fetch_add(1, Ordering::SeqCst);
        }
        let Some(inner) = bytes.strip_prefix(HEIC_BOX) else {
            return Ok(None);
        };
        let img = image::load_from_memory(inner).map_err(|e| e.to_string())?;
        if long_edge.is_none() && img.width() as u64 * img.height() as u64 > max_pixels {
            return Ok(None);
        }
        Ok(Some(crate::media::fit_thumb(
            img,
            long_edge.unwrap_or(u32::MAX),
        )))
    }
}

const HEIC_BOX: &[u8] = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";

fn heic(png: &[u8]) -> Vec<u8> {
    [HEIC_BOX, png].concat()
}

fn png(w: u32, h: u32, tint: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x * 255 / w) as u8, (y * 255 / h) as u8, tint])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn item(uri: &str, name: &str, album: &str, date: i64) -> MediaItem {
    MediaItem {
        uri: uri.into(),
        name: name.into(),
        album_id: album.to_lowercase(),
        album: album.into(),
        kind: MediaKind::of("", name),
        date,
        modified: date,
    }
}

fn phone() -> Arc<FakeMedia> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    FakeMedia::with(vec![
        (item("fake:a", "a.png", "Camera", now), png(160, 100, 40)),
        (item("fake:b", "b.dng", "Raw", now - 10), png(120, 90, 90)),
        (
            item("fake:c", "c.png", "Screenshots", now - 20),
            png(100, 160, 140),
        ),
        (
            item("fake:d", "d.jpg", "Camera", now - 400 * 24 * 3600),
            png(100, 100, 200),
        ),
    ])
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "prism-libui-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn app_on(media: Arc<FakeMedia>, dir: Option<&std::path::Path>) -> Rt {
    app_at(media, dir, 3.0)
}

fn app_at(media: Arc<FakeMedia>, dir: Option<&std::path::Path>, scale: f32) -> Rt {
    app_sized(media, dir, (390.0, 844.0), scale)
}

fn app_sized(
    media: Arc<FakeMedia>,
    dir: Option<&std::path::Path>,
    window: (f32, f32),
    scale: f32,
) -> Rt {
    let mut rt = crate::app_hooks(crate::app_tests::phone_app())
        .headless_runtime(window, Env::new(true, scale));
    rt.update(|s, _| {
        if let Some(dir) = dir {
            s.app_data = app_data::AppData::load(Some(dir), &s.wake);
            s.settings = s.app_data.settings();
        }
        s.lib = LibraryUi::new(dir, media, &s.wake);
    });
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt
}

fn choose(rt: &mut Rt, row: &str, choice: &str) {
    tap(rt, row);
    tap(rt, &format!("{row}-{choice}"));
}

fn text_of(rt: &Rt, key: &str) -> String {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .and_then(|e| e.text)
        .unwrap_or_else(|| panic!("no text `{key}`"))
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn escape(rt: &mut Rt) {
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
}

fn open_picker(rt: &mut Rt) {
    tap(rt, crate::library_ui::keys::LIBRARY_ADD);
    assert_eq!(rt.state.lib.screen(), Screen::Picker);
    settle(rt, "photos listed", |s| s.lib.picker.items.is_some());
    rt.frame(1.0 / 60.0);
}

fn visible_uris(s: &State) -> Vec<String> {
    let p = &s.lib.picker;
    let items = p.items.as_ref().unwrap();
    p.visible.iter().map(|&i| items[i].uri.clone()).collect()
}

fn photo_id(s: &State, uri: &str) -> PhotoId {
    s.lib
        .library
        .photos_placed_or_held()
        .iter()
        .find(|p| p.uri == uri)
        .unwrap()
        .id
}

fn library_uris(s: &State) -> Vec<String> {
    s.lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| p.uri.clone())
        .collect()
}

fn import(rt: &mut Rt, uris: &[&str]) {
    open_picker(rt);
    for uri in uris {
        tap(rt, &ThumbKey::Media(uri.to_string()).cell_key());
    }
    tap(rt, "picker-done");
}

#[test]
fn the_app_starts_on_an_empty_library_with_add_and_settings() {
    let rt = app_on(phone(), None);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_EMPTY));
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_ADD));
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_SETTINGS));
    assert!(!has(&rt, "library"), "no editor header");
}

#[test]
fn the_picker_shows_albums_filters_and_imports_several_without_edits() {
    let mut rt = app_on(phone(), None);
    open_picker(&mut rt);
    for uri in ["fake:a", "fake:b", "fake:c", "fake:d"] {
        assert!(
            has(&rt, &ThumbKey::Media(uri.to_string()).cell_key()),
            "{uri} listed"
        );
    }
    assert_eq!(rt.state.lib.picker.albums.len(), 3);

    tap(&mut rt, crate::library_ui::keys::PICKER_LOCATION);
    assert!(
        has(&rt, "album-all")
            && has(&rt, "album-raw")
            && has(&rt, crate::library_ui::keys::ALBUM_FILES)
    );
    let camera = rt
        .state
        .lib
        .picker
        .albums
        .iter()
        .find(|a| a.id == "camera")
        .unwrap();
    assert_eq!((camera.count, camera.cover.as_str()), (2, "fake:a"));
    tap(&mut rt, "album-camera");
    assert_eq!(rt.state.lib.picker.sheet, None);
    assert_eq!(visible_uris(&rt.state), ["fake:a", "fake:d"]);
    tap(&mut rt, crate::library_ui::keys::PICKER_LOCATION);
    tap(&mut rt, "album-all");
    assert_eq!(visible_uris(&rt.state).len(), 4);

    tap(&mut rt, "picker-filter");
    assert!(has(&rt, "filter-kind-RAW") && has(&rt, "filter-kind-PNG"));
    assert!(!has(&rt, "filter-kind-HEIC"), "only the types present");
    tap(&mut rt, "filter-kind-RAW");
    assert_eq!(visible_uris(&rt.state), ["fake:b"]);
    tap(&mut rt, "filter-kind-PNG");
    assert_eq!(visible_uris(&rt.state), ["fake:a", "fake:b", "fake:c"]);
    tap(&mut rt, "filter-reset");
    tap(&mut rt, "filter-date-2");
    assert_eq!(
        visible_uris(&rt.state),
        ["fake:a", "fake:b", "fake:c"],
        "last 12 months"
    );
    tap(&mut rt, "filter-reset");
    escape(&mut rt);
    assert!(
        rt.state.lib.picker.sheet.is_none(),
        "Back closes the panel first"
    );
    assert_eq!(rt.state.lib.screen(), Screen::Picker);

    tap(&mut rt, "pick-fake:c");
    tap(&mut rt, "pick-fake:a");
    tap(&mut rt, "pick-fake:b");
    tap(&mut rt, "pick-fake:b");
    assert_eq!(rt.state.lib.picker.selected, ["fake:c", "fake:a"]);
    assert!(
        rt.state.lib.library.photos_placed_or_held().is_empty(),
        "selecting imports nothing"
    );
    tap(&mut rt, "picker-done");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert_eq!(library_uris(&rt.state), ["fake:c", "fake:a"]);
    assert!(
        rt.state.session.doc.rec().is_none(),
        "several photos don't open the editor"
    );
    assert!(
        rt.state
            .lib
            .library
            .photos_placed_or_held()
            .iter()
            .all(|p| !p.edited && p.source.is_none())
    );

    settle(&mut rt, "thumbnails", idle);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "thumbnails", idle);
    let id = rt.state.lib.library.photos_placed_or_held()[0].id;
    assert!(has(&rt, &ThumbKey::Library(id).cell_key()));
    let px = element_pixels(&rt, &ThumbKey::Library(id).cell_key());
    assert_eq!(px, (100, 160), "c.png's own thumbnail");

    open_picker(&mut rt);
    tap(&mut rt, "picker-filter");
    tap(&mut rt, "filter-new");
    assert_eq!(visible_uris(&rt.state), ["fake:b", "fake:d"]);
}

fn element_pixels(rt: &Rt, key: &str) -> (u32, u32) {
    let id = PhotoId::for_test(key.rsplit('-').next().unwrap().parse().unwrap());
    let px = rt.state.lib_thumb(id).expect("thumbnail requested");
    px.with_rgba(|w, h, _| (w, h)).unwrap_or((0, 0))
}

#[test]
fn one_photo_opens_in_the_editor_and_its_edits_persist_across_launches() {
    let dir = temp_dir("persist");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:b"]);
    assert_eq!(
        rt.state.lib.screen(),
        Screen::Editor,
        "one photo goes to the editor"
    );
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let id = rt.state.lib.editing.expect("editing the library photo");
    let source = crate::library_ui::source_of(&rt.state, id).expect("record noted");
    assert_eq!(source, rt.state.session.doc.rec().unwrap().source().id);

    tap(&mut rt, "tool-bitmvk.tone");
    let tool = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            param_path!("tone.exposure"),
            1.0,
            Progress::Completed,
        )
    });
    settle(&mut rt, "autosave", |s| {
        idle(s)
            && s.lib
                .library
                .store()
                .load(&source)
                .ok()
                .flatten()
                .and_then(|saved| saved.admit(s.engine.get()?).ok())
                .is_some_and(|r| !r.stack().is_empty())
    });

    tap(&mut rt, "library");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    settle(&mut rt, "thumbnail saved", idle);
    assert!(rt.state.lib.library.get(id).unwrap().edited);
    assert!(rt.state.lib.library.has_thumb(id));
    drop(rt);

    let mut rt = app_on(media, Some(&dir));
    assert_eq!(library_uris(&rt.state), ["fake:b"]);
    tap(&mut rt, &ThumbKey::Library(id).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    settle(&mut rt, "reopen", |s| s.has_preview && idle(s));
    let rec = rt.state.session.doc.rec().unwrap();
    assert_eq!(rec.stack().len(), 1, "the saved edit came back");
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_save_that_could_not_be_written_is_reported_once_kept_for_a_reopen_and_lands_on_a_later_retry()
{
    let dir = temp_dir("unwritable-edits");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:b"]);
    open_from_library(&mut rt, "fake:a");
    let id = rt.state.lib.editing.expect("editing the library photo");
    let edits = dir.join("library").join("edits");
    let _ = std::fs::remove_dir_all(&edits);
    std::fs::write(&edits, b"a file where the edits folder goes").unwrap();
    let on_disk = |s: &State| {
        let rec = s.session.doc.rec().unwrap();
        !s.lib.library.has_edits_not_on_disk(id, rec)
    };

    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "the failed save", |s| {
        toast_text(s).contains("Edits not saved")
    });
    rt.state.toasts.dismiss_all();
    rt.frame(crate::library::RETRY_A_FAILED_SAVE_AFTER_SECS + 1.0);
    settle(&mut rt, "the retry", idle);
    assert_eq!(
        toast_text(&rt.state),
        "",
        "a retry that fails the same way is not reported again"
    );
    assert!(!on_disk(&rt.state));

    leave_editor(&mut rt);
    settle(&mut rt, "leaving", idle);
    rt.state.toasts.dismiss_all();
    open_from_library(&mut rt, "fake:a");
    assert_eq!(
        rt.state.session.doc.rec().unwrap().stack().len(),
        1,
        "the reopen shows the edits"
    );

    std::fs::remove_file(&edits).unwrap();
    rt.frame(crate::library::RETRY_A_FAILED_SAVE_AFTER_SECS + 1.0);
    settle(&mut rt, "the save lands", on_disk);
    let saved = rt
        .state
        .lib
        .library
        .store_for(id)
        .load(&rt.state.session.doc.rec().unwrap().source().id);
    assert!(saved.unwrap().is_some(), "the edits are on disk");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn edits_that_could_not_be_written_land_on_a_retry_after_their_photo_is_closed() {
    let dir = temp_dir("unwritable-edits-closed");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:b"]);
    open_from_library(&mut rt, "fake:a");
    let id = rt.state.lib.editing.expect("editing the library photo");
    let edits = dir.join("library").join("edits");
    let _ = std::fs::remove_dir_all(&edits);
    std::fs::write(&edits, b"a file where the edits folder goes").unwrap();

    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "the failed save", |s| {
        toast_text(s).contains("Edits not saved")
    });
    let rec = rt.state.session.doc.rec().unwrap().clone();
    leave_editor(&mut rt);
    settle(&mut rt, "leaving", idle);
    assert_eq!(rt.state.lib.editing, None, "the photo is closed");
    assert!(
        rt.state.lib.library.has_edits_not_on_disk(id, &rec),
        "the edits are only held"
    );

    std::fs::remove_file(&edits).unwrap();
    rt.frame(crate::library::RETRY_A_FAILED_SAVE_AFTER_SECS + 1.0);
    settle(&mut rt, "the retry lands", |s| {
        !s.lib.library.has_edits_not_on_disk(id, &rec)
    });
    let on_disk = crate::library::Library::load(Some(&dir), &crate::jobs::AppWake::default())
        .store_for(id)
        .load(&rec.source().id)
        .unwrap();
    assert!(on_disk.is_some(), "the newest edits are on disk");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn opening_the_photo_that_is_open_or_opening_starts_no_open() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    let id = photo_id(&rt.state, "fake:a");
    rt.update(|s, _| crate::library_ui::open_photo(s, id));
    assert!(rt.state.open_in_flight());
    let opening = rt.state.opening.as_ref().map(|o| o.library_photo());
    rt.update(|s, _| crate::library_ui::open_photo(s, id));
    assert_eq!(
        rt.state.opening.as_ref().map(|o| o.library_photo()),
        opening,
        "the open on its way is the one kept"
    );
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    edit_exposure(&mut rt, 1.0);
    let edited = rt.state.session.doc.rec().cloned();
    rt.update(|s, _| crate::library_ui::open_photo(s, id));
    assert!(
        !rt.state.open_in_flight(),
        "the open photo is not opened again"
    );
    settle(&mut rt, "idle", idle);
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        edited,
        "the edit made since the open stays"
    );
}

#[test]
fn leaving_the_editor_while_another_photo_opens_still_notes_the_one_left() {
    let dir = temp_dir("left-while-opening");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:b"]);
    open_from_library(&mut rt, "fake:a");
    let left = photo_id(&rt.state, "fake:a");
    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "edited", idle);
    let other = photo_id(&rt.state, "fake:b");
    rt.update(|s, _| {
        crate::library_ui::open_photo(s, other);
        assert!(s.open_in_flight());
        crate::library_ui::show_library(s);
    });
    settle(&mut rt, "thumbnail saved", idle);
    assert!(
        rt.state.lib.library.get(left).unwrap().edited,
        "the photo left is noted as edited"
    );
    assert!(
        rt.state.lib.library.has_thumb(left),
        "its tile shows the edit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn show_the_picker_with_its_thumbnails(media: &Arc<FakeMedia>, rt: &mut Rt) {
    open_picker(rt);
    let uris: Vec<String> = media
        .items
        .lock()
        .unwrap()
        .iter()
        .map(|(i, _)| i.uri.clone())
        .collect();
    wait_for(rt, "picker thumbnails", |rt| {
        uris.iter()
            .all(|u| thumb_size(rt, &ThumbKey::Media(u.clone())).is_some())
    });
}

#[test]
fn a_picker_thumbnail_is_asked_of_the_system_once_until_its_file_changes() {
    let dir = temp_dir("picks-kept");
    let media = phone();
    media.system_thumbs.store(true, Ordering::SeqCst);
    let asked_by_a_new_run = || {
        let before = media.thumbnails_asked.load(Ordering::SeqCst);
        let mut rt = app_on(media.clone(), Some(&dir));
        show_the_picker_with_its_thumbnails(&media, &mut rt);
        media.thumbnails_asked.load(Ordering::SeqCst) - before
    };
    assert_eq!(asked_by_a_new_run(), 3);
    assert_eq!(asked_by_a_new_run(), 0);
    media.items.lock().unwrap()[0].0.modified += 1;
    assert_eq!(asked_by_a_new_run(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_photos_are_listed_again_only_once_they_may_have_changed() {
    let media = phone();
    *media.items_revision.lock().unwrap() = Some(1);
    let mut rt = app_on(media.clone(), None);
    let listings = || media.listings.load(Ordering::SeqCst);
    open_picker(&mut rt);
    let shown = visible_uris(&rt.state);
    escape(&mut rt);
    open_picker(&mut rt);
    assert_eq!((listings(), visible_uris(&rt.state)), (1, shown.clone()));
    escape(&mut rt);
    media
        .items
        .lock()
        .unwrap()
        .push((item("fake:new", "new.png", "Camera", 1), png(10, 10, 0)));
    *media.items_revision.lock().unwrap() = Some(2);
    open_picker(&mut rt);
    settle(&mut rt, "listed again", |s| {
        visible_uris(s).len() == shown.len() + 1
    });
    assert_eq!(listings(), 2);
    escape(&mut rt);
    media.set_access(Access::Partial);
    open_picker(&mut rt);
    settle(&mut rt, "listed for the new access", |s| {
        media.listings.load(Ordering::SeqCst) == 3 && idle(s)
    });
    assert_eq!(listings(), 3);
}

#[test]
fn removed_originals_are_looked_for_only_while_the_library_shows() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_picker(&mut rt);
    settle(&mut rt, "quiet", idle);
    let asked = media.exists_calls.load(Ordering::SeqCst);
    media.remove("fake:a");
    media.resumes.fetch_add(1, Ordering::SeqCst);
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "nothing left running", idle);
    assert_eq!(media.exists_calls.load(Ordering::SeqCst), asked);
    assert!(rt.state.lib.missing.is_empty());
    escape(&mut rt);
    settle(&mut rt, "found missing", |s| !s.lib.missing.is_empty());
    assert!(
        rt.state
            .lib
            .missing
            .contains(&photo_id(&rt.state, "fake:a"))
    );
}

#[test]
fn a_missing_original_is_shown_and_never_opened() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    media.remove("fake:a");
    media.resumes.fetch_add(1, Ordering::SeqCst);
    settle(&mut rt, "missing check", |s| {
        idle(s) && !s.lib.missing.is_empty()
    });
    let id = photo_id(&rt.state, "fake:a");
    assert!(rt.state.lib.missing.contains(&id));
    tap(&mut rt, &ThumbKey::Library(id).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert!(
        toast_text(&rt.state).contains("missing"),
        "{}",
        toast_text(&rt.state)
    );
    assert!(rt.state.session.doc.rec().is_none());
}

#[test]
fn an_original_gone_since_the_last_check_fails_back_to_the_library() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    media.remove("fake:c");
    let id = photo_id(&rt.state, "fake:c");
    tap(&mut rt, &ThumbKey::Library(id).cell_key());
    settle(&mut rt, "open fails and c is found gone", |s| {
        idle(s) && s.lib.screen() == Screen::Library && s.lib.missing.contains(&id)
    });
    assert!(toast_text(&rt.state).contains("Could not open"));
}

#[test]
fn access_is_asked_for_and_a_refusal_offers_the_settings() {
    let media = Arc::new(FakeMedia {
        access: Mutex::new(Some(Access::None)),
        grants: false,
        items: Mutex::new(vec![(item("fake:a", "a.png", "Camera", 0), png(10, 10, 0))]),
        ..Default::default()
    });
    let mut rt = app_on(media.clone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_ADD);
    assert!(has(&rt, crate::library_ui::keys::PICKER_ACCESS));
    assert!(!has(&rt, "picker-settings"));
    tap(&mut rt, "picker-allow");
    assert_eq!(media.asked.load(Ordering::SeqCst), 1);
    assert!(
        has(&rt, crate::library_ui::keys::PICKER_ACCESS),
        "refused: still asking"
    );
    tap(&mut rt, "picker-settings");
    assert_eq!(media.settings_opened.load(Ordering::SeqCst), 1);
    media.set_access(Access::Full);
    settle(&mut rt, "photos listed", |s| s.lib.picker.items.is_some());
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "pick-fake:a"));
}

#[test]
fn library_photos_are_selected_and_removed_without_touching_the_originals() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let ids: Vec<PhotoId> = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| p.id)
        .collect();
    tap(&mut rt, "library-select");
    assert!(!has(&rt, crate::library_ui::keys::LIBRARY_ADD));
    tap(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    tap(&mut rt, &ThumbKey::Library(ids[2]).cell_key());
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        None,
        "selecting doesn't open"
    );
    tap(&mut rt, "library-delete");
    assert!(has(&rt, "delete-dialog"));
    tap(&mut rt, "delete-ok");
    assert_eq!(library_uris(&rt.state), ["fake:c"]);
    assert!(!rt.state.lib.selecting);
    assert_eq!(media.items().unwrap().len(), 4, "originals untouched");
    tap(&mut rt, "library-select");
    escape(&mut rt);
    assert!(!rt.state.lib.selecting);
}

#[test]
fn settings_change_and_are_kept() {
    let dir = temp_dir("settings");
    let mut rt = app_on(phone(), Some(&dir));
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert_eq!(rt.state.lib.screen(), Screen::Settings);
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
        "maximum",
    );
    assert!(!rt.state.settings.keep_location);
    tap(&mut rt, crate::settings_ui::keys::SETTING_EXPORT_LOCATION);
    escape(&mut rt);
    tap(&mut rt, "settings-cat-general");
    choose(&mut rt, crate::settings_ui::keys::SETTING_GESTURE, "1");
    escape(&mut rt);
    tap(&mut rt, "settings-cat-raw");
    tap(&mut rt, crate::settings_ui::keys::SETTING_VIGNETTE);
    escape(&mut rt);
    tap(&mut rt, "settings-cat-editing");
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "unapplied guides ask by default"
    );
    choose(&mut rt, crate::settings_ui::keys::SETTING_GUIDES, "2");
    let st = &rt.state.settings;
    assert_eq!(st.unapplied_guides, settings::UnappliedGuides::Discard);
    assert_eq!(st.export_quality, crate::export::ExportQuality::Maximum);
    assert_eq!(st.photo_drag, settings::PhotoDrag::AdjustWhenNotZoomed);
    assert!(!st.raw_vignette_correction);
    assert!(st.keep_location);
    let st = st.clone();
    assert_eq!(rt.state.data_on_disk().settings(), st, "kept on disk");
    escape(&mut rt);
    assert_eq!(
        rt.state.lib.screen(),
        Screen::Settings,
        "Back goes to the list first"
    );
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_tap_on_another_photo_while_the_closed_one_is_still_released_opens_it() {
    use crate::test_seam::{At, on};
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    let (hold_the_release, release_dropped) = std::sync::mpsc::channel::<()>();
    let release_dropped = Mutex::new(release_dropped);
    on(At::PhotoReleaseStarted, move || {
        let _ = release_dropped.lock().unwrap().recv();
    });
    escape(&mut rt);
    let c = photo_id(&rt.state, "fake:c");
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    let being_opened = rt.state.opening.as_ref().and_then(|o| o.library_photo());
    assert_eq!(being_opened, Some(c), "the tap was not lost");
    assert!(rt.state.open_in_flight(), "the release is still held");
    drop(hold_the_release);
    settle(&mut rt, "c opens", |s| s.has_preview && idle(s));
    assert_eq!(rt.state.lib.editing, Some(c));
}

#[test]
fn a_failed_open_after_another_photo_leaves_both_untouched() {
    let dir = temp_dir("second-open");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "thumbnails", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let c_thumb = rt
        .state
        .lib
        .library
        .thumb_path(c, THUMB_BUCKETS[0])
        .unwrap();
    let c_before = std::fs::read(&c_thumb).expect("c's thumbnail kept");

    tap(&mut rt, &ThumbKey::Library(a).cell_key());
    settle(&mut rt, "open a", |s| s.has_preview && idle(s));
    assert_eq!(rt.state.lib.editing, Some(a));
    let a_source = crate::library_ui::source_of(&rt.state, a).unwrap();
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert!(
        rt.state.session.doc.rec().is_none(),
        "leaving the editor lets go of the photo"
    );
    assert_eq!(rt.state.lib.editing, None);

    media.remove("fake:c");
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    settle(&mut rt, "open fails and c is found gone", |s| {
        idle(s) && s.lib.screen() == Screen::Library && s.lib.missing.contains(&c)
    });
    escape(&mut rt);
    settle(&mut rt, "writes", idle);
    let photo = rt.state.lib.library.get(c).unwrap();
    assert_eq!((photo.source.as_ref(), photo.edited), (None, false));
    assert_eq!(std::fs::read(&c_thumb).unwrap(), c_before);
    assert_eq!(rt.state.lib.editing, None);
    assert_eq!(crate::library_ui::source_of(&rt.state, a), Some(a_source));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_finished_edit_is_saved_at_once_and_a_drag_once_it_rests() {
    let media = phone();
    let mut rt = app_on(media, None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let source = rt.state.session.doc.rec().unwrap().source().id.clone();
    let saved = |s: &State| {
        let saved = s.lib.library.store().load(&source).ok().flatten();
        saved.and_then(|saved| saved.admit(s.engine.get()?).ok()) == s.session.doc.rec().cloned()
    };
    tap(&mut rt, "tool-bitmvk.tone");
    let tool = rt.state.session.doc.pending().unwrap().id();
    let path = param_path!("tone.exposure").clone();

    rt.update(|s, _| set_param(s, tool, &path, 0.7, Progress::GestureStep));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.doc.history().in_gesture());
    assert!(!saved(&rt.state));
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert!(saved(&rt.state));

    rt.update(|s, _| set_param(s, tool, &path, 0.9, Progress::Completed));
    assert!(!saved(&rt.state));
    rt.frame(1.0 / 60.0);
    assert!(saved(&rt.state));
}

#[test]
fn a_drag_back_to_the_saved_edit_is_saved_again_over_a_rest_save_still_on_its_way() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let source = rt.state.session.doc.rec().unwrap().source().id.clone();
    let on_disk = |s: &State| {
        let saved = s.lib.library.store().load(&source).ok().flatten();
        saved.and_then(|saved| saved.admit(s.engine.get()?).ok())
    };
    tap(&mut rt, "tool-bitmvk.tone");
    let tool = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            param_path!("tone.exposure"),
            0.2,
            Progress::Completed,
        )
    });
    settle(&mut rt, "the finished edit saved", idle);
    let finished = rt.state.session.doc.rec().cloned();
    assert_eq!(on_disk(&rt.state), finished);

    let path = param_path!("tone.exposure").clone();
    let rest_save_on_its_way = rt.state.lib.library.hold_the_writer_until_dropped();
    crate::app_tests::hold_a_pointer_down(&mut rt.state);
    rt.update(|s, _| set_param(s, tool, &path, 0.7, Progress::GestureStep));
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        set_param(s, tool, &path, 0.2, Progress::GestureStep);
        set_param(s, tool, &path, 0.2, Progress::Completed);
        crate::app_tests::let_the_pointer_go(s);
    });
    rt.update(|s, _| crate::library_ui::show_library(s));
    drop(rest_save_on_its_way);
    settle(&mut rt, "the writes landed", idle);
    assert_eq!(
        on_disk(&rt.state),
        finished,
        "the record on disk is the one the photo closed with, not the mid-drag rest save"
    );
}

#[test]
fn returning_from_a_photo_shows_the_thumbnails_kept_without_reading_them_again() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let shown =
        |rt: &Rt, id: PhotoId| thumb_size(rt, &ThumbKey::Library(id)).is_some_and(|(w, _)| w > 0);
    settle(&mut rt, "both thumbnails", |s| {
        idle(s)
            && [a, c].iter().all(|&id| {
                s.lib_thumb(id)
                    .and_then(|px| px.with_rgba(|w, _, _| w))
                    .is_some_and(|w| w > 0)
            })
    });
    tap(&mut rt, &ThumbKey::Library(a).cell_key());
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    rt.update(|s, _| crate::library_ui::show_library(s));
    assert!(
        shown(&rt, c),
        "the other photo's thumbnail was kept while the photo was open"
    );
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum AppEnds {
    KilledWithoutAWarning,
    KilledInTheBackground,
    Closed,
}

fn mean_brightness(s: &State, id: PhotoId) -> Option<f32> {
    let mean = |_, _, rgba: &[u8]| {
        let colour = rgba.as_chunks::<4>().0.iter().flat_map(|p| &p[..3]);
        colour.clone().map(|&c| f32::from(c)).sum::<f32>() / colour.count() as f32
    };
    s.lib_thumb(id)?.with_rgba(mean)
}

#[test]
fn an_edited_photos_thumbnail_shows_the_edit_after_the_app_ended_in_the_editor() {
    const CLEARLY_BRIGHTER: f32 = 20.0;
    for ends in [
        AppEnds::KilledWithoutAWarning,
        AppEnds::KilledInTheBackground,
        AppEnds::Closed,
    ] {
        let dir = temp_dir(&format!("ended-in-the-editor-{ends:?}"));
        let media = phone();
        let mut rt = app_on(media.clone(), Some(&dir));
        import(&mut rt, &["fake:a", "fake:c"]);
        let id = photo_id(&rt.state, "fake:a");
        settle(&mut rt, "the original's thumbnail", |s| {
            idle(s) && mean_brightness(s, id).is_some()
        });
        let original = mean_brightness(&rt.state, id).expect("loaded");
        open_from_library(&mut rt, "fake:a");
        edit_exposure(&mut rt, 2.0);
        settle(&mut rt, "the edit is saved and shown", idle);
        assert!(
            !rt.state.lib.library.has_thumb(id),
            "{ends:?}: the original's thumbnail goes with the save"
        );
        match ends {
            AppEnds::KilledWithoutAWarning => {}
            AppEnds::KilledInTheBackground => rt.window_focus(false),
            AppEnds::Closed => assert_eq!(rt.request_close(), rune::CloseResponse::Close),
        }
        if ends != AppEnds::KilledWithoutAWarning {
            settle(&mut rt, "the thumbnail is written", idle);
            assert!(
                rt.state.lib.library.has_thumb(id),
                "{ends:?}: the edit's thumbnail is kept for the next launch"
            );
        }
        drop(rt);

        let mut rt = app_on(media, Some(&dir));
        assert!(
            rt.state.lib.library.get(id).expect("kept").edited,
            "{ends:?}"
        );
        settle(&mut rt, "the thumbnail after a relaunch", |s| {
            idle(s) && mean_brightness(s, id).is_some()
        });
        let shown = mean_brightness(&rt.state, id).expect("loaded");
        assert!(
            shown > original + CLEARLY_BRIGHTER,
            "{ends:?}: the thumbnail shows {shown}, the original is {original}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

#[test]
fn a_thumbnail_that_fails_for_now_is_tried_again() {
    let media = phone();
    media.thumb_failures.store(2, Ordering::SeqCst);
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    let id = photo_id(&rt.state, "fake:a");
    settle(&mut rt, "thumbnail after retries", |s| {
        s.lib_thumb(id)
            .and_then(|px| px.with_rgba(|w, h, _| (w, h)))
            .is_some_and(|(w, _)| w > 0)
    });
    assert_eq!(media.thumb_failures.load(Ordering::SeqCst), 0);
}

#[test]
fn the_last_thumbnail_job_failing_wakes_the_app_when_its_retry_is_due() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    open_picker(&mut rt);
    settle(&mut rt, "the picker's thumbnails", idle);
    media.thumb_failures.store(1, Ordering::SeqCst);
    for uri in ["fake:a", "fake:c"] {
        tap(&mut rt, &ThumbKey::Media(uri.into()).cell_key());
    }
    tap(&mut rt, "picker-done");
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    settle_still(&mut rt, "the failure", |s| {
        s.lib_thumb_waits_for_its_retry(a) || s.lib_thumb_waits_for_its_retry(c)
    });
    let failed_by = rt.state.clock;
    while !rt.state.lib.in_flight() {
        let wake = rt.next_wake().expect("the retry wakes the app");
        rt.frame(wake.as_secs_f64());
    }
    let waited = rt.state.clock - failed_by;
    assert!(
        waited <= crate::library_ui::THUMB_RETRY_FIRST_DELAY.as_secs_f64(),
        "asked for again after {waited} s, not at the retry"
    );
    let shown = |s: &State, id: PhotoId| {
        s.lib_thumb(id)
            .and_then(|px| px.with_rgba(|w, _, _| w))
            .is_some_and(|w| w > 0)
    };
    settle(&mut rt, "both thumbnails", |s| shown(s, a) && shown(s, c));
}

fn import_two_whose_thumbnails_never_load(rt: &mut Rt, media: &FakeMedia) {
    open_picker(rt);
    settle(rt, "the picker's thumbnails", idle);
    media.thumb_failures.store(u64::MAX, Ordering::SeqCst);
    for uri in ["fake:a", "fake:c"] {
        tap(rt, &ThumbKey::Media(uri.into()).cell_key());
    }
    tap(rt, "picker-done");
    settle(rt, "the first failures", idle);
}

fn retry_until_a_tile_could_not_load(rt: &mut Rt) {
    for _ in 0..100 {
        if has(rt, crate::library_ui::keys::COULD_NOT_LOAD) {
            return;
        }
        let wake = rt.next_wake().expect("a retry is due");
        rt.frame(wake.as_secs_f64());
        settle(rt, "the retry", idle);
    }
    panic!("no tile shows that it could not load");
}

#[test]
fn a_tile_whose_thumbnail_gave_up_shows_that_it_could_not_load() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import_two_whose_thumbnails_never_load(&mut rt, &media);
    assert!(
        !has(&rt, crate::library_ui::keys::COULD_NOT_LOAD),
        "a tile still retrying looks like one loading"
    );
    retry_until_a_tile_could_not_load(&mut rt);
}

#[test]
fn a_tile_that_could_not_load_says_so_to_a_screen_reader() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import_two_whose_thumbnails_never_load(&mut rt, &media);
    let labels = |rt: &Rt| {
        ["fake:a", "fake:c"]
            .map(|u| element(rt, &ThumbKey::Library(photo_id(&rt.state, u)).cell_key()).label)
    };
    assert!(
        labels(&rt)
            .iter()
            .all(|l| l.as_deref().is_some_and(|l| !l.contains("could not load"))),
        "{:?}",
        labels(&rt)
    );
    retry_until_a_tile_could_not_load(&mut rt);
    let labels = labels(&rt);
    assert!(
        labels.iter().any(|l| l
            .as_deref()
            .is_some_and(|l| l.ends_with(", could not load"))),
        "{labels:?}"
    );
}

#[test]
fn with_the_access_banner_showing_the_phone_librarys_toast_sits_below_it() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    media.set_access(Access::None);
    settle(&mut rt, "access checked", idle);
    rt.update(|s, _| {
        s.toast_what_happened("Imported", ToastKind::Info);
        s.toasts.keep_shown();
    });
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_NO_ACCESS));
    let banner = crate::app_tests::element_rect(&rt, crate::library_ui::keys::LIBRARY_NO_ACCESS);
    let toast = crate::app_tests::element_rect(&rt, crate::chrome::keys::TOAST);
    assert!(
        toast[1] >= banner[1] + banner[3],
        "toast {toast:?} under the banner {banner:?}"
    );
}

#[test]
fn originals_that_cant_be_checked_are_never_shown_missing() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));

    media.set_access(Access::None);
    media.remove("fake:a");
    settle(&mut rt, "check without access", |s| {
        idle(s) && s.lib.unknown().len() == 2
    });
    assert!(rt.state.lib.missing.is_empty());
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_NO_ACCESS));
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    assert!(
        rt.state.session.doc.rec().is_none(),
        "no access: not opened"
    );

    media.exists_unknown.store(true, Ordering::SeqCst);
    media.set_access(Access::Full);
    settle(&mut rt, "check with errors", idle);
    for _ in 0..20 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(rt.state.lib.unknown().len(), 2);
    assert!(rt.state.lib.missing.is_empty());
    assert!(!has(&rt, crate::library_ui::keys::LIBRARY_NO_ACCESS));

    media.exists_unknown.store(false, Ordering::SeqCst);
    wait_for(&mut rt, "a found missing", |rt| {
        rt.state.lib.missing.contains(&a)
    });
    assert!(!rt.state.lib.missing.contains(&c));
}

#[test]
fn originals_whose_check_panicked_are_checked_again() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    media.exists_panics.store(true, Ordering::SeqCst);
    import(&mut rt, &["fake:a"]);
    let a = photo_id(&rt.state, "fake:a");
    media.remove("fake:a");
    settle(&mut rt, "checked", idle);
    escape(&mut rt);
    assert!(rt.state.lib.missing.is_empty());

    media.exists_panics.store(false, Ordering::SeqCst);
    wait_for(&mut rt, "found missing", |rt| {
        rt.state.lib.missing.contains(&a)
    });
}

#[test]
fn originals_hidden_by_missing_access_are_not_checked_again_until_access_changes() {
    for access in [Access::Partial, Access::None] {
        let media = phone();
        let mut rt = app_on(media.clone(), None);
        import(&mut rt, &["fake:a"]);
        settle(&mut rt, "imported", idle);
        escape(&mut rt);
        media.set_access(access);
        settle(&mut rt, "checked without full access", |s| {
            idle(s) && s.lib.unknown().len() == 1
        });
        assert!(!rt.state.lib.a_recheck_is_scheduled(), "{access:?}");
    }
}

#[test]
fn files_picked_while_photos_are_selected_join_the_import() {
    let dir = temp_dir("files");
    let mut rt = app_on(phone(), Some(&dir));
    open_picker(&mut rt);
    tap(&mut rt, "pick-fake:a");
    rt.update(|s, _| {
        crate::library_ui::picker::copy_picked(
            s,
            vec![FileHandle::from_bytes("x.png".to_string(), png(20, 20, 3))],
        )
    });
    settle(&mut rt, "copied", |s| {
        s.lib.screen() == Screen::Library && idle(s)
    });
    let uris = library_uris(&rt.state);
    assert_eq!(uris.len(), 2, "{uris:?}");
    assert!(uris.contains(&"fake:a".to_string()));
    assert!(uris.iter().any(|u| u.starts_with("copy:")));
    let _ = std::fs::remove_dir_all(&dir);
}

fn open_from_library(rt: &mut Rt, uri: &str) {
    let id = photo_id(&rt.state, uri);
    let key = ThumbKey::Library(id).cell_key();
    wait_for(rt, &key, |rt| rt.find(&key).is_some());
    tap(rt, &key);
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    settle(rt, "open", |s| s.has_preview && idle(s));
}

fn edit_exposure(rt: &mut Rt, x: f32) {
    tap(rt, "tool-bitmvk.tone");
    let tool = rt
        .state
        .session
        .doc
        .pending()
        .map(|p| p.id())
        .or(rt.state.open_committed_tool())
        .unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            param_path!("tone.exposure"),
            x,
            Progress::Completed,
        )
    });
}

fn leave_editor(rt: &mut Rt) {
    escape(rt);
    if rt.state.lib.screen() == Screen::Editor {
        escape(rt);
    }
    assert_eq!(rt.state.lib.screen(), Screen::Library);
}

fn previews_read_back_to_make_a_thumbnail(rt: &mut Rt) -> usize {
    crate::test_seam::forget(|seen| matches!(seen, crate::test_seam::Seen::ReadBack { .. }));
    let preview = rt.state.preview.size();
    leave_editor(rt);
    settle(rt, "left", idle);
    crate::test_seam::readbacks()
        .into_iter()
        .filter(|&read| read == preview)
        .count()
}

#[test]
fn closing_an_unedited_photo_again_keeps_the_thumbnail_prism_developed() {
    let dir = temp_dir("close-unedited");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);

    open_from_library(&mut rt, "fake:a");
    assert_eq!(
        previews_read_back_to_make_a_thumbnail(&mut rt),
        1,
        "the first close replaces the camera's picture"
    );
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 0);

    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "edited", idle);
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 0);
}

#[test]
fn closing_a_photo_remakes_a_thumbnail_that_is_no_longer_on_disk() {
    let dir = temp_dir("close-trimmed");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    previews_read_back_to_make_a_thumbnail(&mut rt);
    open_from_library(&mut rt, "fake:a");
    std::fs::remove_dir_all(dir.join("library/thumbs")).unwrap();
    std::fs::create_dir(dir.join("library/thumbs")).unwrap();
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
}

fn make_the_open_photo_hdr(rt: &mut Rt) {
    rt.update(|s, _| crate::dynamic_range::set(s, prism_core::DynamicRange::Hdr));
    settle(rt, "drawn as HDR", idle);
}

#[test]
fn a_photo_stays_hdr_when_opened_again_and_its_thumbnail_is_its_sdr_picture() {
    let dir = temp_dir("hdr-thumbnail");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let a = photo_id(&rt.state, "fake:a");
    let thumb = |rt: &mut Rt| {
        leave_editor(rt);
        settle(rt, "left", idle);
        thumb_brightness(rt, a)
    };
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 2.0);
    settle(&mut rt, "edited", idle);
    let sdr = thumb(&mut rt);

    open_from_library(&mut rt, "fake:a");
    rt.update(|s, _| {
        crate::dynamic_range::follow_the_screen(s, rune::EdrHeadroom::new(4.0, 4.0, None));
    });
    make_the_open_photo_hdr(&mut rt);
    assert!(rt.state.preview.holds_hdr());
    let hdr = thumb(&mut rt);
    assert!((hdr - sdr).abs() < 1.5, "{hdr}, not {sdr}");

    open_from_library(&mut rt, "fake:a");
    assert_eq!(
        crate::dynamic_range::of_the_photo(&rt.state),
        prism_core::DynamicRange::Hdr
    );
    assert!(rt.state.preview.holds_hdr());
}

#[test]
fn a_batch_exports_each_photo_in_its_own_range() {
    use crate::dynamic_range::tests::{PQ_TRANSFER, nclx_transfer};
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.state.settings.export_format = crate::export::FileFormat::Heic;
    open_from_library(&mut rt, "fake:c");
    make_the_open_photo_hdr(&mut rt);
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-export");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(
        toast_text(&rt.state),
        "Exported 2 photos (1 as JPEG: this phone can't write HEIC)"
    );
    let files = media.exports.files.lock().unwrap().clone();
    let mut names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    names.sort_unstable();
    assert_eq!(names, ["a.jpg", "c.avif"]);
    let hdr = files.iter().find(|f| f.name == "c.avif").unwrap();
    assert_eq!(nclx_transfer(&hdr.bytes), PQ_TRANSFER);
}

#[test]
fn hdr_exports_have_their_own_format_and_space_in_settings() {
    use crate::export::FileFormat;
    use prism_core::ExportSpace;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_HDR_FORMAT,
        "jxl",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_HDR_SPACE,
        "hlg",
    );
    let s = &rt.state.settings;
    assert_eq!(s.export_hdr_format, FileFormat::Jxl);
    assert_eq!(s.export_hdr_space, ExportSpace::Rec2100Hlg);
    assert_eq!(s.export_format, FileFormat::Jpeg);
    assert_eq!(s.export_color_space, ExportSpace::Srgb);
}

fn the_engines_data_changes(rt: &mut Rt) {
    rt.update(|s, _| s.the_engines_output_changed(|_| {}));
    settle(rt, "drawn again", idle);
}

fn a_photo_whose_thumbnail_prism_developed(rt: &mut Rt) {
    import(rt, &["fake:a", "fake:c"]);
    settle(rt, "imported", idle);
    open_from_library(rt, "fake:a");
    previews_read_back_to_make_a_thumbnail(rt);
}

#[test]
fn engine_data_changed_while_another_photo_is_open_remakes_the_thumbnail_on_the_next_close() {
    let dir = temp_dir("close-engine-changed-elsewhere");
    let mut rt = app_on(phone(), Some(&dir));
    a_photo_whose_thumbnail_prism_developed(&mut rt);
    open_from_library(&mut rt, "fake:c");
    the_engines_data_changes(&mut rt);
    previews_read_back_to_make_a_thumbnail(&mut rt);
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
}

#[test]
fn engine_data_changed_while_the_photo_is_open_remakes_its_thumbnail() {
    let dir = temp_dir("close-engine-changed-here");
    let mut rt = app_on(phone(), Some(&dir));
    a_photo_whose_thumbnail_prism_developed(&mut rt);
    open_from_library(&mut rt, "fake:a");
    the_engines_data_changes(&mut rt);
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 0);
}

#[test]
fn raw_defaults_changed_while_the_photo_is_open_remake_the_thumbnail_on_the_next_close() {
    let dir = temp_dir("close-raw-defaults-while-open");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    rt.update(|s, _| s.settings.raw_vignette_correction = false);
    previews_read_back_to_make_a_thumbnail(&mut rt);
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
}

#[test]
fn a_batch_export_decodes_only_once_a_closed_photo_is_released() {
    use crate::test_seam::{At, on};
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let (waits, waiting) = std::sync::mpsc::channel();
    let waits = Mutex::new(waits);
    on(At::DecodeWaitsForEarlierReleases, move || {
        let _ = waits.lock().unwrap().send(());
    });
    let (let_it_release, held) = std::sync::mpsc::channel::<()>();
    rt.state.released.release_later(Box::new(move || {
        let _ = held.recv();
    }));
    let c = photo_id(&rt.state, "fake:c");
    long_press(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-export");
    waiting
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the export waits for the release");
    assert!(rt.state.lib.batch.is_some(), "nothing is exported yet");
    let_it_release.send(()).expect("the release waits");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 1 photo");
}

#[test]
fn changing_the_raw_defaults_remakes_the_thumbnail_on_the_next_close() {
    let dir = temp_dir("close-raw-defaults");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    previews_read_back_to_make_a_thumbnail(&mut rt);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-raw");
    tap(&mut rt, crate::settings_ui::keys::SETTING_VIGNETTE);
    escape(&mut rt);
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    open_from_library(&mut rt, "fake:a");
    assert_eq!(previews_read_back_to_make_a_thumbnail(&mut rt), 1);
}

#[test]
fn edits_follow_the_library_entry_when_another_app_changes_the_file() {
    let dir = temp_dir("changed");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    edit_exposure(&mut rt, 1.0);
    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    let id = rt.state.lib.editing.unwrap();
    let key = crate::library_ui::source_of(&rt.state, id).unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);

    media.rewrite("fake:a", |b| b.extend_from_slice(b"appended metadata"));
    rt.state.toasts.dismiss_all();
    open_from_library(&mut rt, "fake:a");
    let rec = rt.state.session.doc.rec().unwrap();
    assert_ne!(rec.source().id, key, "the record now edits the new bytes");
    assert_eq!(rec.stack(), stack, "the entry's edits came back");
    assert_eq!(
        toast_text(&rt.state),
        "This photo was changed by another app"
    );
    assert_eq!(
        crate::library_ui::source_of(&rt.state, id),
        Some(key.clone())
    );

    edit_exposure(&mut rt, 0.5);
    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);
    rt.state.toasts.dismiss_all();
    drop(rt);
    let mut rt = app_on(media.clone(), Some(&dir));
    open_from_library(&mut rt, "fake:a");
    assert_eq!(rt.state.session.doc.rec().unwrap().stack(), stack);
    assert!(!toast_text(&rt.state).contains("changed"));
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);

    let bytes = media.open("fake:a", "").unwrap().read_bytes().unwrap();
    rt.update(|s, _| {
        let store = s.lib.library.store();
        s.open_photo(
            FileHandle::from_bytes("a.png".to_string(), bytes),
            crate::Persistence::kept_by(store),
        )
    });
    settle(&mut rt, "open outside", |s| s.has_preview && idle(s));
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
    leave_editor(&mut rt);

    let record = prism_core::io::CatalogStore {
        dir: dir.join("library/edits"),
    }
    .path_for(&key);
    settle(&mut rt, "thumbnail kept", |s| {
        idle(s) && s.lib.library.has_thumb(id)
    });
    assert!(record.is_file());
    tap(&mut rt, "library-select");
    tap(&mut rt, &ThumbKey::Library(id).cell_key());
    tap(&mut rt, "library-delete");
    tap(&mut rt, "delete-ok");
    settle(&mut rt, "removed", idle);
    assert!(!record.exists() && !rt.state.lib.library.has_thumb(id));
    assert!(media.open("fake:a", "").is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

struct RemovedWhileItsSaveWaits {
    save_waits: std::sync::mpsc::Sender<()>,
    record: std::path::PathBuf,
}

fn remove_an_edited_photo_while_its_save_waits(
    rt: &mut Rt,
    dir: &std::path::Path,
) -> RemovedWhileItsSaveWaits {
    import(rt, &["fake:a", "fake:c"]);
    settle(rt, "imported", idle);
    open_from_library(rt, "fake:a");
    let a = rt.state.lib.editing.expect("editing the library photo");
    let key = rt.state.session.doc.rec().unwrap().source().id.clone();
    let save_waits = rt.state.lib.library.hold_the_writer_until_dropped();
    edit_exposure(rt, 1.0);
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| {
        crate::library_ui::picker::copy_picked(
            s,
            vec![FileHandle::from_bytes("x.png".to_string(), png(20, 20, 3))],
        )
    });
    let_the_batch_and_copy_jobs_run(rt);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        (rt.state.lib.screen(), rt.state.lib.editing),
        (Screen::Library, Some(a)),
        "the copy landing shows the library while the photo stays open"
    );
    tap(rt, "library-select");
    tap(rt, &ThumbKey::Library(a).cell_key());
    tap(rt, "library-delete");
    tap(rt, "delete-ok");
    rt.state.released.wait_until_released();
    rt.frame(1.0 / 60.0);
    assert!(!library_uris(&rt.state).contains(&"fake:a".to_string()));
    assert_eq!(
        rt.state.lib.editing, None,
        "the removed photo is not edited"
    );
    let record = prism_core::io::CatalogStore {
        dir: dir.join("library/edits"),
    }
    .path_for(&key);
    RemovedWhileItsSaveWaits { save_waits, record }
}

fn import_again_unedited_and_with_no_record_once_written(
    rt: &mut Rt,
    removed: RemovedWhileItsSaveWaits,
    dir: &std::path::Path,
) {
    import(rt, &["fake:a"]);
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    settle(rt, "the photo imported again opens", |s| {
        s.has_preview && s.session.doc.rec().is_some()
    });
    assert!(
        rt.state.session.doc.rec().unwrap().stack().is_empty(),
        "the photo imported again opens without the removed photo's edits"
    );
    drop(removed.save_waits);
    settle(rt, "written", idle);
    rt.state.lib.library.flush();
    assert!(
        !removed.record.exists(),
        "the removed photo's record is deleted once the writes drain"
    );
    let b = photo_id(&rt.state, "fake:a");
    assert!(!on_disk(dir).get(b).unwrap().edited);
    assert!(!record_on_disk(dir, b));
}

#[test]
fn a_removed_photos_waiting_save_gives_none_of_its_edits_to_the_photo_imported_again() {
    let dir = temp_dir("removed-save-waits");
    let mut rt = app_on(phone(), Some(&dir));
    let removed = remove_an_edited_photo_while_its_save_waits(&mut rt, &dir);
    import_again_unedited_and_with_no_record_once_written(&mut rt, removed, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pause_after_a_photo_is_removed_puts_none_of_its_waiting_edits_on_disk() {
    let dir = temp_dir("removed-save-waits-pause");
    let mut rt = app_on(phone(), Some(&dir));
    let removed = remove_an_edited_photo_while_its_save_waits(&mut rt, &dir);
    rt.window_focus(false);
    rt.window_focus(true);
    import_again_unedited_and_with_no_record_once_written(&mut rt, removed, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_export_still_rendering_when_the_editor_is_left_finishes() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let held = rt.state.engine.get().unwrap().hold_renders();
    crate::app_tests::export_now(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.exporting.in_flight());
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert!(rt.state.session.doc.rec().is_none());
    drop(held);
    settle(&mut rt, "written", |s| {
        toast_text(s).starts_with("Exported")
    });
    let files = media.exports.files.lock().unwrap().clone();
    assert_eq!(files.len(), 1);
    assert!(files[0].bytes.starts_with(&[0xFF, 0xD8]));
    let eng = rt.state.engine.cloned().unwrap();
    wait_for(&mut rt, "the pixels freed", |_| eng.source_count() == 0);
}

#[test]
fn an_export_encodes_holding_only_the_photo_the_editor_still_has_open() {
    let media = phone();
    media.exports.heic.store(true, Ordering::SeqCst);
    let mut rt = app_on(media.clone(), None);
    rt.update(|s, _| s.settings.export_format = crate::export::FileFormat::Heic);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let eng = rt.state.engine.cloned().unwrap();
    let sources_while_encoding = Arc::new(Mutex::new(Vec::new()));
    let counted = sources_while_encoding.clone();
    let counting = eng.clone();
    *media.exports.when_a_heic_is_encoded.lock().unwrap() = Some(Box::new(move || {
        counted.lock().unwrap().push(counting.source_count());
    }));

    crate::app_tests::export_now(&mut rt);
    settle(&mut rt, "written with the photo open", |s| {
        toast_text(s).starts_with("Exported") && idle(s)
    });
    let held = eng.hold_renders();
    crate::app_tests::export_now(&mut rt);
    rt.frame(1.0 / 60.0);
    escape(&mut rt);
    assert!(rt.state.session.doc.rec().is_none());
    drop(held);
    wait_for(&mut rt, "written after leaving", |_| {
        media.exports.files.lock().unwrap().len() == 2
    });

    assert_eq!(*sources_while_encoding.lock().unwrap(), [1, 0]);
}

#[test]
fn a_photo_tapped_while_an_export_finishes_opens_after_it() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.frame(1.0 / 60.0);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);
    open_from_library(&mut rt, "fake:a");
    assert!(!rt.state.session.doc.rec().unwrap().stack().is_empty());
    let held = rt.state.engine.get().unwrap().hold_renders();
    crate::app_tests::export_now(&mut rt);
    rt.frame(1.0 / 60.0);
    leave_editor(&mut rt);
    let c = photo_id(&rt.state, "fake:c");
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert_eq!(toast_text(&rt.state), "Finishing export…");
    assert!(!rt.state.open_in_flight());
    drop(held);
    settle(&mut rt, "written and opened", |s| {
        s.lib.editing == Some(c) && s.has_preview && idle(s)
    });
    let files = crate::app_tests::exports_of(&rt.state);
    assert!(files[0].bytes.starts_with(&[0xFF, 0xD8]));
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    assert!(
        rt.state.session.doc.rec().unwrap().stack().is_empty(),
        "c opens with its own (no) edits"
    );
}

#[test]
fn the_app_keeps_its_data_in_the_folder_the_media_source_names() {
    let dir = temp_dir("files-dir");
    let media = FakeMedia {
        files: Some(dir.clone()),
        ..Default::default()
    };
    assert_eq!(app_data::default_dir(&media), Some(dir));
}

fn wait_for(rt: &mut Rt, what: &str, done: impl Fn(&Rt) -> bool) {
    crate::app_tests::settle_until(rt, what, done);
}

fn thumb_size(rt: &Rt, key: &ThumbKey) -> Option<(u32, u32)> {
    rt.state.lib_thumb_key(key)?.with_rgba(|w, h, _| (w, h))
}

fn aspect(rt: &Rt, id: PhotoId) -> Option<f32> {
    rt.state.lib.library.get(id)?.aspect
}

fn rect_of(rt: &Rt, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .rect
}

fn long_press(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.touch(1, rune::TouchPhase::Started, x, y, 0.0);
    for i in 1..=45 {
        rt.touch(1, rune::TouchPhase::Moved, x, y, i as f64 / 60.0);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, rune::TouchPhase::Ended, x, y, 0.8);
    rt.frame(1.0 / 60.0);
}

#[test]
fn raw_and_jpeg_thumbnails_are_upright_in_the_picker_and_the_library() {
    use crate::media::test_files::{dng, dng_rgb_first, jpeg};
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut items = Vec::new();
    for o in [1u16, 3, 6, 8] {
        items.push((
            item(&format!("fake:r{o}"), &format!("r{o}.dng"), "Raw", now),
            dng(o),
        ));
        items.push((
            item(&format!("fake:t{o}"), &format!("t{o}.nef"), "Raw", now),
            dng_rgb_first(o),
        ));
        items.push((
            item(&format!("fake:j{o}"), &format!("j{o}.jpg"), "Camera", now),
            jpeg(o),
        ));
    }
    let media = FakeMedia::with(items.clone());
    media.system_thumbs.store(true, Ordering::SeqCst);
    let mut rt = app_on(media, None);
    open_picker(&mut rt);
    let uris: Vec<String> = items.iter().map(|(i, _)| i.uri.clone()).collect();
    wait_for(&mut rt, "picker thumbnails", |rt| {
        uris.iter()
            .all(|u| thumb_size(rt, &ThumbKey::Media(u.clone())).is_some_and(|s| s.0 > 0))
    });
    let portrait = |name: &str| name.contains('6') || name.contains('8');
    for (it, _) in &items {
        let (w, h) = thumb_size(&rt, &ThumbKey::Media(it.uri.clone())).unwrap();
        if it.kind == MediaKind::Raw {
            assert_eq!(h > w, portrait(&it.name), "picker {}: {w}×{h}", it.name);
        }
    }
    escape(&mut rt);
    let raws: Vec<&str> = uris
        .iter()
        .map(String::as_str)
        .filter(|u| !u.starts_with("fake:j"))
        .collect();
    import(&mut rt, &raws);
    settle(&mut rt, "imported", idle);
    let lib: Vec<(PhotoId, String)> = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| (p.id, p.name.clone()))
        .collect();
    wait_for(&mut rt, "aspect ratios", |rt| {
        lib.iter().all(|(id, _)| aspect(rt, *id).is_some())
    });
    for (id, name) in &lib {
        let a = aspect(&rt, *id).unwrap();
        assert_eq!(a < 1.0, portrait(name), "library {name}: aspect {a}");
        let key = ThumbKey::Library(*id).cell_key();
        wait_for(&mut rt, &key, |rt| rt.find(&key).is_some());
        let r = rect_of(&rt, &key);
        assert!(
            ((r[2] / r[3]) / a - 1.0).abs() < 0.01,
            "{name}: tile {r:?}, aspect {a}"
        );
    }
}

#[test]
fn the_library_lays_photos_out_uncropped_at_their_own_aspect() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:b", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let ids: Vec<PhotoId> = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| p.id)
        .collect();
    wait_for(&mut rt, "aspect ratios", |rt| {
        ids.iter().all(|id| aspect(rt, *id).is_some())
    });
    rt.frame(1.0 / 60.0);
    let width = rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL)[2];
    let want = [
        ("fake:a", 1.6),
        ("fake:b", 120.0 / 90.0),
        ("fake:c", 100.0 / 160.0),
        ("fake:d", 1.0),
    ];
    let mut rects = Vec::new();
    for (uri, a) in want {
        let key = ThumbKey::Library(photo_id(&rt.state, uri)).cell_key();
        let r = rect_of(&rt, &key);
        assert!(((r[2] / r[3]) / a - 1.0).abs() < 0.01, "{uri}: {r:?}");
        rects.push(r);
    }
    for (i, a) in rects.iter().enumerate() {
        for b in &rects[i + 1..] {
            let ox = (a[0] + a[2]).min(b[0] + b[2]) - a[0].max(b[0]);
            let oy = (a[1] + a[3]).min(b[1] + b[3]) - a[1].max(b[1]);
            assert!(ox <= 0.01 || oy <= 0.01, "{a:?} overlaps {b:?}");
        }
    }
    let right = rects.iter().map(|r| r[0] + r[2]).fold(0.0f32, f32::max);
    let left = rects.iter().map(|r| r[0]).fold(f32::MAX, f32::min);
    assert!(
        (right - left - width).abs() < 1.0,
        "{left}..{right} of {width}"
    );
}

#[test]
fn a_long_press_starts_selecting_and_select_all_and_back_end_it() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let ids: Vec<PhotoId> = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| p.id)
        .collect();
    long_press(&mut rt, &ThumbKey::Library(ids[1]).cell_key());
    assert!(rt.state.lib.selecting);
    assert_eq!(rt.state.lib.selection.ids(), [ids[1]]);
    assert_eq!(
        rt.state.session.doc.rec().cloned(),
        None,
        "a long press doesn't open"
    );
    assert!(
        has(&rt, crate::library_ui::keys::LIBRARY_ACTIONS)
            && !has(&rt, crate::library_ui::keys::LIBRARY_ADD)
    );
    tap(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    tap(&mut rt, &ThumbKey::Library(ids[1]).cell_key());
    assert_eq!(rt.state.lib.selection.ids(), [ids[0]]);
    tap(&mut rt, "library-select-all");
    assert_eq!(rt.state.lib.selection.len(), 3);
    escape(&mut rt);
    assert!(!rt.state.lib.selecting && rt.state.lib.selection.is_empty());
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_ADD));
}

#[test]
fn back_in_the_library_closes_the_open_confirmation_before_it_ends_selecting() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let ids: Vec<PhotoId> = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .map(|p| p.id)
        .collect();
    long_press(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    tap(&mut rt, "library-reset");
    assert_eq!(rt.state.lib.confirm, Some(LibraryConfirm::Reset));
    assert!(has(&rt, "reset-dialog"));
    escape(&mut rt);
    assert_eq!(rt.state.lib.confirm, None);
    assert!(
        rt.state.lib.selecting,
        "the selection stays under the dialog"
    );
    escape(&mut rt);
    assert!(!rt.state.lib.selecting);
}

#[test]
fn edits_are_copied_pasted_and_reset_from_the_library() {
    let dir = temp_dir("paste");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", idle);
    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let (a, c, d) = (
        photo_id(&rt.state, "fake:a"),
        photo_id(&rt.state, "fake:c"),
        photo_id(&rt.state, "fake:d"),
    );
    long_press(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-copy");
    assert!(toast_text(&rt.state).contains("no edits"));
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, "library-copy");
    assert!(rt.state.lib.copied.is_some());
    assert!(rt.state.lib.selecting && rt.state.lib.selection.is_empty());
    let before = thumb_size(&rt, &ThumbKey::Library(c));
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, &ThumbKey::Library(d).cell_key());
    tap(&mut rt, "library-paste");
    assert!(rt.state.lib.batch.is_some() && !rt.state.lib.selecting);
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_BATCH));
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && idle(s));
    assert!(
        toast_text(&rt.state).starts_with("Pasted edits onto 2 photos"),
        "{}",
        toast_text(&rt.state)
    );
    for id in [c, d] {
        let p = rt.state.lib.library.get(id).unwrap().clone();
        assert!(p.edited);
        let rec = rt
            .state
            .lib
            .library
            .store_for(id)
            .load(&SourceId(p.source.clone().unwrap()))
            .unwrap()
            .unwrap();
        let rec = rec.admit(rt.state.engine.get().unwrap()).unwrap();
        assert_eq!(tools(rec.stack()), tools(&stack), "{}", p.name);
    }
    assert!(thumb_size(&rt, &ThumbKey::Library(c)).is_some() && before.is_some());
    rt.state.lib.library.flush();
    assert!(rt.state.lib.library.has_thumb(c));
    open_from_library(&mut rt, "fake:c");
    assert_eq!(
        tools(rt.state.session.doc.rec().unwrap().stack()),
        tools(&stack)
    );
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);

    long_press(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, &ThumbKey::Library(d).cell_key());
    tap(&mut rt, "library-reset");
    assert!(has(&rt, "reset-dialog"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Reset the edits of 2 photos?"))
    );
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", idle);
    for id in [c, d] {
        let p = rt.state.lib.library.get(id).unwrap().clone();
        assert!(!p.edited);
        let rec = rt
            .state
            .lib
            .library
            .store_for(id)
            .load(&SourceId(p.source.clone().unwrap()))
            .unwrap();
        assert!(rec.is_none(), "{}'s record is gone", p.name);
    }
    assert_eq!(library_uris(&rt.state).len(), 3, "the photos stay");
    assert!(
        rt.state.lib.library.get(a).unwrap().edited,
        "a keeps its edits"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn selected_photos_export_with_the_settings_defaults_without_a_dialog() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
        "tif",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
        "high",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        "custom",
    );
    rt.update(|s, _| crate::export_ui::EdgeEntry::SettingsSizeDialog.type_into(s, "80"));
    tap(&mut rt, "setting-export-size-ok");
    assert_eq!(
        rt.state.settings.export_size,
        prism_core::ExportSize::LongEdge(80),
        "OK takes the typed size"
    );
    tap(&mut rt, "settings-back");
    tap(&mut rt, "settings-back");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-export");
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_BATCH));
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert!(rt.file_dialog().is_none(), "no save dialog");
    assert_eq!(toast_text(&rt.state), "Exported 2 photos");
    let files = media.exports.files.lock().unwrap().clone();
    let names: Vec<&str> = files.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, ["a.tif", "c.tif"]);
    for (f, size) in files.iter().zip([(80, 50), (50, 80)]) {
        assert_eq!(f.to, crate::export::ExportLocation::PrismAlbum);
        assert_eq!(f.mime, "image/tiff");
        let img = image::load_from_memory(&f.bytes).unwrap();
        assert_eq!((img.width(), img.height()), size, "{}", f.name);
        assert_eq!(img.color(), image::ColorType::Rgb16);
    }
    let eng = rt.state.engine.cloned().unwrap();
    assert_eq!(eng.source_count(), 0, "the batch frees what it decoded");
}

#[test]
fn a_batch_export_with_missing_tools_asks_first() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            if let Some(prism_core::edit::StackEntry::Tool(first)) = rec.stack().first() {
                let first = first.id();
                let first = rec.find_mut(first).unwrap();
                *first = first.as_saved_for_tool(prism_core::tool::ToolId::new("acme.gone"));
            }
        });
    });
    settle(&mut rt, "edited", idle);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-export");
    wait_for(&mut rt, "the missing tools found", |rt| {
        has(rt, "export-missing-dialog")
    });
    assert!(
        crate::app_tests::texts(&rt)
            .iter()
            .any(|t| t == "1 tool is missing and will be left out.")
    );
    assert!(rt.state.lib.batch.is_none(), "nothing exported yet");
    tap(&mut rt, "export-missing-ok");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 2 photos");
}

#[test]
fn an_export_check_answered_after_the_selection_changed_starts_nothing() {
    use crate::test_seam::{At, on};
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "edited", idle);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", idle);
    let (let_the_check_answer, answer_allowed) = std::sync::mpsc::channel::<()>();
    let answer_allowed = Mutex::new(answer_allowed);
    on(At::ExportCheckStarted, move || {
        let _ = answer_allowed.lock().unwrap().recv();
    });
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, "library-export");
    assert!(rt.state.lib.batch.is_none(), "the records are still read");
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    let_the_check_answer.send(()).unwrap();
    settle(&mut rt, "answered", idle);
    assert!(rt.state.lib.batch.is_none() && rt.state.lib.confirm.is_none());
    tap(&mut rt, "library-export");
    let_the_check_answer.send(()).unwrap();
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 2 photos");
}

#[test]
fn settings_choose_the_export_folder_and_go_back_to_the_album() {
    let media = phone();
    let folder = crate::export::ExportLocation::Folder {
        uri: "content://tree/exports".into(),
        name: "Exports".into(),
    };
    *media.exports.folder.lock().unwrap() = Some(Some(folder.clone()));
    let dir = temp_dir("export-folder");
    let mut rt = app_on(media.clone(), Some(&dir));
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    tap(&mut rt, crate::settings_ui::keys::SETTING_EXPORT_WHERE);
    assert!(
        !has(&rt, "setting-export-where-current"),
        "the album, no folder yet"
    );
    tap(&mut rt, "setting-export-where-folder");
    assert!(
        !has(&rt, "settings-dialog"),
        "the dialog gives way to the picker"
    );
    settle(&mut rt, "the picked folder is on disk", |s| {
        s.settings.export_location == folder && idle(s)
    });
    rt.frame(0.0);
    assert_eq!(text_of(&rt, "setting-export-where-detail"), "Exports");
    let reloaded = app_on(phone(), Some(&dir));
    assert_eq!(reloaded.state.settings.export_location, folder);
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_WHERE,
        "album",
    );
    assert_eq!(
        rt.state.settings.export_location,
        crate::export::ExportLocation::PrismAlbum
    );
    assert_eq!(
        *media.exports.released.lock().unwrap(),
        std::slice::from_ref(&folder),
        "the folder's kept permission is given up"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn settings_hold_the_export_defaults() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    assert!(
        has(&rt, "setting-export-amount-na"),
        "no amount while sharpening is off"
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
        "jxl",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_QUALITY,
        "lossless",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_DEPTH,
        "high",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        "2048",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SPACE,
        "rec2020",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SHARPEN,
        "glossy",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_AMOUNT,
        "low",
    );
    tap(&mut rt, crate::settings_ui::keys::SETTING_EXPORT_LOCATION);
    use crate::export::*;
    use prism_core::{ExportSize, ExportSpace, SharpenAmount, SharpenMedium};
    let st = &rt.state.settings;
    assert_eq!(st.export_format, FileFormat::Jxl);
    assert_eq!(st.export_quality, ExportQuality::Lossless);
    assert_eq!(st.export_bit_depth, BitDepthChoice::High);
    assert_eq!(st.export_size, ExportSize::LongEdge(2048));
    assert_eq!(st.export_color_space, ExportSpace::Rec2020);
    assert_eq!(
        st.export_sharpening,
        SharpenChoice::On(SharpenMedium::GlossyPaper, SharpenAmount::Low)
    );
    assert!(st.keep_location);
    assert_eq!(st.export_location, ExportLocation::PrismAlbum);
}

#[test]
fn the_size_dialog_takes_a_typed_size_with_ok_and_back_drops_it() {
    use prism_core::ExportSize;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        "custom",
    );
    assert!(has(&rt, "settings-dialog"), "Custom keeps the dialog open");
    assert!(has(&rt, "setting-export-size-field"));
    rt.update(|s, _| crate::export_ui::EdgeEntry::SettingsSizeDialog.type_into(s, "3000"));
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(
        rt.state.lib.screen(),
        Screen::Settings,
        "Back closed only the dialog"
    );
    assert_eq!(rt.state.settings.export_size, ExportSize::Original);
    assert!(
        rt.state.lib.settings.size_edge.is_none(),
        "the field doesn't come back"
    );

    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        "custom",
    );
    rt.update(|s, _| crate::export_ui::EdgeEntry::SettingsSizeDialog.type_into(s, "12"));
    rt.frame(0.0);
    assert!(has(&rt, "setting-export-size-error"), "too small");
    rt.update(|s, _| crate::export_ui::EdgeEntry::SettingsSizeDialog.type_into(s, "3000"));
    tap(&mut rt, "setting-export-size-ok");
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(rt.state.settings.export_size, ExportSize::LongEdge(3000));
    assert_eq!(text_of(&rt, "setting-export-size-detail"), "3000 px");
    assert!(rt.state.lib.settings.size_edge.is_none());
}

#[test]
fn settings_open_a_category_page_and_back_goes_to_the_list_then_the_library() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    for id in ["general", "editing", "export", "raw", "ai", "about"] {
        assert!(
            has(&rt, &crate::settings_ui::keys::settings_cat(id)),
            "{id} listed"
        );
    }
    assert_eq!(
        text_of(&rt, crate::settings_ui::keys::SETTINGS_TITLE),
        "Settings"
    );
    tap(&mut rt, "settings-cat-raw");
    assert!(has(&rt, "settings-page-raw"));
    assert!(
        !has(&rt, "settings-cat-raw"),
        "the page replaces the list on a phone"
    );
    assert_eq!(
        text_of(&rt, crate::settings_ui::keys::SETTINGS_TITLE),
        "RAW"
    );
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Settings);
    assert!(has(&rt, "settings-cat-raw") && !has(&rt, "settings-page-raw"));
    tap(&mut rt, "settings-cat-about");
    assert_eq!(
        text_of(&rt, "settings-about-version-detail"),
        env!("CARGO_PKG_VERSION")
    );
    tap(&mut rt, "settings-back");
    assert!(has(&rt, "settings-cat-about"));
    tap(&mut rt, "settings-back");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(has(&rt, "settings-cat-raw"));
}

#[test]
fn a_phone_settings_page_shows_breadcrumbs_whose_root_leads_back_to_the_list() {
    use crate::settings_ui::keys;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(
        !has(&rt, keys::SETTINGS_CRUMBS),
        "the list itself has no trail"
    );
    let viewport_y_at_root = rect_of(&rt, keys::SETTINGS_VIEWPORT)[1];
    tap(&mut rt, "settings-cat-raw");
    assert_eq!(
        rect_of(&rt, keys::SETTINGS_VIEWPORT)[1],
        viewport_y_at_root,
        "reserving the breadcrumb bar keeps the page from shifting down"
    );
    assert_eq!(
        text_of(&rt, &keys::crumb_label(&keys::settings_crumb("raw"))),
        "RAW"
    );
    tap(&mut rt, keys::SETTINGS_CRUMB_ROOT);
    assert!(has(&rt, "settings-cat-raw") && !has(&rt, "settings-page-raw"));
    assert_eq!(text_of(&rt, keys::SETTINGS_TITLE), "Settings");
}

#[test]
fn the_custom_export_size_dialog_stays_above_the_keyboard() {
    use crate::settings_ui::keys;
    let mut rt = app_on(phone(), None);
    let last_layout_window_h = 844.0;
    let keyboard = 330.0;
    rt.set_keyboard_inset(keyboard);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, keys::SETTING_EXPORT_SIZE, "custom");
    rt.frame(1.0 / 60.0);
    crate::app_tests::assert_clear_of(
        &rt,
        &[
            "settings-dialog",
            "settings-dialog-title",
            "setting-export-size-field",
            "setting-export-size-ok",
            "settings-dialog-cancel",
        ],
        last_layout_window_h,
        keyboard,
    );
}

#[test]
fn a_phone_settings_page_slides_in_and_the_one_it_left_slides_out_the_other_way() {
    use crate::settings_ui::keys;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    const SLIDE_SETTLE_FRAMES: usize = 90;
    let root = keys::SETTINGS_ROUTE_ROOT;
    let raw = keys::settings_route_category("raw");
    let x_of = |rt: &Rt, key: &str, exiting: bool| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && e.exiting == exiting)
            .map(|e| e.rect[0])
    };

    let opened_at = x_of(&rt, root, false).expect("the list shows");
    assert!(
        opened_at.abs() < 0.5,
        "opening Settings only fades it in: {opened_at}"
    );

    tap(&mut rt, "settings-cat-raw");
    rt.frame(0.08);
    let entering = x_of(&rt, &raw, false).expect("the category page mounts");
    let leaving = x_of(&rt, root, true).expect("the list is still on its way out");
    assert!(
        entering > 0.5,
        "the page comes in from the right: {entering}"
    );
    assert!(leaving < -0.5, "the list leaves to the left: {leaving}");
    for _ in 0..SLIDE_SETTLE_FRAMES {
        rt.frame(1.0 / 60.0);
    }
    assert!(x_of(&rt, &raw, true).is_none() && x_of(&rt, root, true).is_none());

    tap(&mut rt, keys::SETTINGS_CRUMB_ROOT);
    rt.frame(0.08);
    let entering = x_of(&rt, root, false).expect("the list mounts again");
    let leaving = x_of(&rt, &raw, true).expect("the page is still on its way out");
    assert!(
        entering < -0.5,
        "going back, the list comes in from the left: {entering}"
    );
    assert!(
        leaving > 0.5,
        "going back, the page leaves to the right: {leaving}"
    );
}

#[test]
fn settings_rows_that_open_something_show_a_chevron_and_read_only_ones_do_not() {
    use crate::settings_ui::keys;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(
        has(&rt, &keys::chevron(&keys::settings_cat("export"))),
        "a category opens its page"
    );
    tap(&mut rt, "settings-cat-export");
    assert!(
        has(&rt, &keys::chevron(keys::SETTING_EXPORT_SIZE)),
        "a choice opens its dialog"
    );
    assert!(
        !has(&rt, &keys::chevron(keys::SETTING_EXPORT_LOCATION)),
        "a switch flips in place"
    );
    choose(&mut rt, keys::SETTING_EXPORT_FORMAT, "png");
    assert!(
        has(&rt, &keys::na(keys::SETTING_EXPORT_QUALITY))
            && !has(&rt, &keys::chevron(keys::SETTING_EXPORT_QUALITY)),
        "an unavailable row opens nothing"
    );
    tap(&mut rt, keys::SETTINGS_CRUMB_ROOT);
    tap(&mut rt, "settings-cat-about");
    assert!(
        !has(&rt, &keys::chevron("settings-about-version")),
        "an info row only shows its value"
    );
    assert!(
        has(&rt, &keys::chevron(keys::SETTINGS_ABOUT_SOURCE)),
        "a link opens something"
    );
}

#[test]
fn desktop_settings_head_the_open_category_beside_its_sidebar() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert_eq!(text_of(&rt, keys::SETTINGS_TITLE), "Settings");
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), "General");
    tap(&mut rt, "settings-cat-raw");
    assert_eq!(text_of(&rt, keys::SETTINGS_HEADING), "RAW");
    assert!(
        has(&rt, "settings-cat-general"),
        "the sidebar stays beside the page"
    );
    assert!(
        !has(&rt, keys::SETTINGS_CRUMBS),
        "a category needs no trail beside its sidebar"
    );
    assert!(
        !has(&rt, &keys::chevron(&keys::settings_cat("general"))),
        "sidebar rows select in place"
    );
}

fn press_command(rt: &mut Rt, c: char) {
    rt.key(KeyEvent {
        key: Key::Command(c),
        mods: rune::Mods {
            cmd: true,
            ctrl: true,
            ..Default::default()
        },
    });
    rt.frame(1.0 / 60.0);
}

fn settings_float(rt: &Rt) -> bool {
    crate::settings_ui::floats_over_the_screen(&rt.state)
        && has(rt, crate::settings_ui::keys::SETTINGS_OVERLAY)
}

fn click_at(rt: &mut Rt, x: f32, y: f32) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

#[test]
fn desktop_settings_float_over_the_library_which_stays_underneath() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(settings_float(&rt));
    assert_eq!(
        rt.state.lib.screen(),
        Screen::Library,
        "the library stays the screen"
    );
    assert!(
        has(&rt, crate::library_ui::keys::LIBRARY_SETTINGS),
        "the library is still drawn underneath"
    );
    let [x, y, w, h] = rect_of(&rt, keys::SETTINGS_OVERLAY);
    assert_eq!(
        (w, h),
        (860.0, 620.0),
        "a roomy window keeps the card's own size"
    );
    assert!(
        (x + w / 2.0 - 700.0).abs() < 1.0 && (y + h / 2.0 - 450.0).abs() < 1.0,
        "the card is centred: {:?}",
        [x, y, w, h]
    );
    assert_eq!(text_of(&rt, keys::SETTINGS_TITLE), "Settings");
    tap(&mut rt, keys::SETTINGS_BACK);
    assert!(!settings_float(&rt), "the close button closes Settings");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
}

#[test]
fn desktop_settings_fit_inside_a_small_window() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    let window = (700.0, 480.0);
    rt.set_viewport(window, 1.0);
    rt.frame(0.0);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    let [x, y, w, h] = rect_of(&rt, keys::SETTINGS_OVERLAY);
    assert!(
        x >= 15.5 && y >= 7.5 && x + w <= window.0 - 15.5 && y + h <= window.1 - 7.5,
        "the card keeps a margin inside the window: {:?}",
        [x, y, w, h]
    );
    assert!(has(&rt, keys::SETTINGS_LIST) && has(&rt, keys::SETTINGS_BODY));
}

#[test]
fn a_click_outside_desktop_settings_closes_them() {
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    let [x, _, _, _] = rect_of(&rt, crate::settings_ui::keys::SETTINGS_OVERLAY);
    click_at(&mut rt, x / 2.0, 450.0);
    assert!(!settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), Screen::Library);
}

#[test]
fn ctrl_comma_opens_and_closes_settings_over_the_desktop_library() {
    let mut rt = desk_on(phone());
    press_command(&mut rt, ',');
    assert!(settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    press_command(&mut rt, ',');
    assert!(!settings_float(&rt));
    press_command(&mut rt, ',');
    assert!(settings_float(&rt), "and opens them again");
}

#[test]
fn ctrl_comma_does_nothing_on_a_phone() {
    let mut rt = app_on(phone(), None);
    press_command(&mut rt, ',');
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert!(!crate::settings_ui::is_open(&rt.state));
}

#[test]
fn library_shortcuts_wait_while_desktop_settings_float_over_it() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1400.0, 900.0), 1.0);
    rt.frame(0.0);
    assert!(rt.state.lib.selection.is_empty());
    press_command(&mut rt, ',');
    press_command(&mut rt, 'a');
    assert!(
        rt.state.lib.selection.is_empty(),
        "Select all doesn't reach the library under Settings"
    );
    press_command(&mut rt, ',');
    press_command(&mut rt, 'a');
    assert_eq!(rt.state.lib.selection.len(), 2, "it does once they close");
}

#[test]
fn escape_closes_a_desktop_settings_dropdown_then_the_settings() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    tap(&mut rt, keys::SETTING_EXPORT_QUALITY);
    assert!(has(&rt, "settings-dialog"), "the choices drop down");
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"));
    assert!(settings_float(&rt), "Escape closed only the dropdown");
    assert!(
        has(&rt, "settings-page-export"),
        "on the page it was opened from"
    );
    escape(&mut rt);
    assert!(!settings_float(&rt));
    assert_eq!(rt.state.lib.screen(), Screen::Library);
}

#[test]
fn a_click_outside_a_desktop_settings_dropdown_closes_only_the_dropdown() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    tap(&mut rt, keys::SETTING_EXPORT_QUALITY);
    assert!(has(&rt, "settings-dialog"));
    let [x, _, _, _] = rect_of(&rt, keys::SETTINGS_OVERLAY);
    click_at(&mut rt, x / 2.0, 450.0);
    assert!(!has(&rt, "settings-dialog"));
    assert!(settings_float(&rt), "Settings stay open under the dropdown");
}

#[test]
fn a_desktop_settings_dropdown_and_dialog_take_clicks_above_the_settings() {
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, keys::SETTING_EXPORT_QUALITY, "maximum");
    assert_eq!(
        rt.state.settings.export_quality,
        crate::export::ExportQuality::Maximum,
        "a dropdown option over Settings takes the click"
    );
    choose(&mut rt, keys::SETTING_EXPORT_SIZE, "custom");
    assert!(
        has(&rt, "setting-export-size-field"),
        "the size dialog opens over Settings"
    );
    rt.update(|s, _| crate::export_ui::EdgeEntry::SettingsSizeDialog.type_into(s, "3000"));
    tap(&mut rt, "setting-export-size-ok");
    assert_eq!(
        rt.state.settings.export_size,
        prism_core::ExportSize::LongEdge(3000)
    );
    assert!(settings_float(&rt), "and closing it leaves Settings open");
}

#[test]
fn settings_summaries_follow_the_values() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert_eq!(
        text_of(&rt, "settings-cat-export-summary"),
        "JPEG · High · Original size"
    );
    assert_eq!(
        text_of(&rt, "settings-cat-raw-summary"),
        "Vignette correction on"
    );
    assert_eq!(
        text_of(&rt, "settings-cat-general-summary"),
        "Drag on photo: Always adjust"
    );
    assert_eq!(
        text_of(&rt, "settings-cat-ai-summary"),
        "No models downloaded"
    );
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_FORMAT,
        "png",
    );
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_SIZE,
        "1080",
    );
    escape(&mut rt);
    assert_eq!(text_of(&rt, "settings-cat-export-summary"), "PNG · 1080 px");
    tap(&mut rt, "settings-cat-raw");
    tap(&mut rt, crate::settings_ui::keys::SETTING_VIGNETTE);
    escape(&mut rt);
    assert_eq!(
        text_of(&rt, "settings-cat-raw-summary"),
        "Vignette correction off"
    );
}

#[test]
fn on_the_phone_a_settings_choice_drops_down_as_wide_as_its_row_and_picks_one() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-editing");
    assert_eq!(
        text_of(
            &rt,
            &crate::settings_ui::keys::detail(crate::settings_ui::keys::SETTING_GUIDES)
        ),
        "Ask"
    );
    tap(&mut rt, crate::settings_ui::keys::SETTING_GUIDES);
    assert!(
        has(&rt, "settings-dialog")
            && has(
                &rt,
                &crate::settings_ui::keys::list(crate::settings_ui::keys::SETTING_GUIDES)
            )
    );
    fn find<'a>(v: &'a rune::rune_json::Value, key: &str) -> Option<&'a rune::rune_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let checked = |rt: &Rt| -> Vec<bool> {
        let json = rt.accessibility_json();
        (0..3)
            .map(|i| {
                let key = crate::settings_ui::keys::setting_guides(i);
                let node = find(&json, &key).unwrap_or_else(|| panic!("no a11y node {key}"));
                assert_eq!(node["role"], "radio-button", "{key}");
                node["states"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|v| v == "checked"))
            })
            .collect()
    };
    assert_eq!(checked(&rt), [true, false, false]);
    rt.frame(1.0);
    let row = rect_of(&rt, crate::settings_ui::keys::SETTING_GUIDES);
    let list = rect_of(&rt, "settings-dialog");
    let edges = |r: [f32; 4]| [r[0].round(), (r[0] + r[2]).round()];
    assert_eq!(edges(list), edges(row), "the list spans its row");
    assert!(!has(&rt, "settings-dialog-scrim"), "nothing dims the page");
    click_at(&mut rt, row[0] + 20.0, list[1] + list[3] + 100.0);
    assert!(
        !has(&rt, "settings-dialog"),
        "a tap outside closes the list"
    );
    tap(&mut rt, crate::settings_ui::keys::SETTING_GUIDES);
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"));
    assert!(
        has(&rt, "settings-page-editing"),
        "Back closed only the dialog"
    );
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask
    );
    tap(&mut rt, crate::settings_ui::keys::SETTING_GUIDES);
    tap(&mut rt, &crate::settings_ui::keys::setting_guides(1));
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Apply
    );
    assert_eq!(
        text_of(
            &rt,
            &crate::settings_ui::keys::detail(crate::settings_ui::keys::SETTING_GUIDES)
        ),
        "Apply"
    );
    tap(&mut rt, crate::settings_ui::keys::SETTING_GUIDES);
    assert_eq!(checked(&rt), [false, true, false]);
}

#[test]
fn a_desktop_layout_shows_the_list_beside_the_page() {
    let mut rt = app_on(phone(), None);
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1200.0, 800.0), 3.0);
    rt.frame(0.0);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    assert!(has(&rt, "settings-cat-general") && has(&rt, "settings-page-general"));
    tap(&mut rt, "settings-cat-export");
    assert!(has(&rt, "settings-cat-general") && has(&rt, "settings-page-export"));
    assert!(!has(&rt, "settings-page-general"));
    let list = crate::app_tests::element_rect(&rt, crate::settings_ui::keys::SETTINGS_LIST);
    let page = crate::app_tests::element_rect(&rt, crate::settings_ui::keys::SETTINGS_BODY);
    assert!(
        page[0] >= list[0] + list[2] - 0.5,
        "the page is beside the list"
    );
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen(), Screen::Library);
}

#[test]
fn about_links_open_the_source() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-about");
    tap(&mut rt, crate::settings_ui::keys::SETTINGS_ABOUT_SOURCE);
    let asked = rt.take_url_requests();
    assert_eq!(asked, ["https://github.com/bitmvk/prism"]);
}

#[test]
fn a_library_export_waits_for_the_editors() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    let held = rt.state.engine.get().unwrap().hold_renders();
    crate::app_tests::export_now(&mut rt);
    leave_editor(&mut rt);
    let c = photo_id(&rt.state, "fake:c");
    long_press(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-export");
    assert!(
        rt.state.lib.batch.is_none(),
        "no batch while the editor's export runs"
    );
    assert_eq!(toast_text(&rt.state), "An export is still running");
    drop(held);
    settle(&mut rt, "the editor's export lands", |s| {
        !s.export_running() && idle(s)
    });
    tap(&mut rt, "library-export");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(media.exports.files.lock().unwrap().len(), 2);
}

#[test]
fn a_heic_default_exports_as_jpeg_where_the_phone_cant_write_heic() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.state.settings.export_format = crate::export::FileFormat::Heic;
    let a = photo_id(&rt.state, "fake:a");
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, "library-export");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(
        toast_text(&rt.state),
        "Exported 1 photo as JPEG (this phone can't write HEIC)"
    );
    let files = media.exports.files.lock().unwrap().clone();
    assert_eq!(files[0].name, "a.jpg");
}

#[test]
fn without_a_platform_picker_the_export_folder_is_asked_with_a_folder_dialog() {
    let media = phone();
    let mut rt = app_on(media, None);
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    choose(
        &mut rt,
        crate::settings_ui::keys::SETTING_EXPORT_WHERE,
        "folder",
    );
    rt.frame(0.0);
    assert!(matches!(
        rt.file_dialog(),
        Some((rune::FileDialogKind::Folder, _))
    ));
    rt.resolve_file_dialog(Some("/tmp/prism-out".into()))
        .unwrap();
    rt.frame(0.0);
    assert_eq!(
        rt.state.settings.export_location,
        crate::export::ExportLocation::Folder {
            uri: "/tmp/prism-out".into(),
            name: "prism-out".into()
        }
    );
}

#[test]
fn removing_from_the_library_asks_once_and_keeps_the_files() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let a = photo_id(&rt.state, "fake:a");
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, "library-select-all");
    tap(&mut rt, "library-delete");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Remove 3 photos from the library?"))
    );
    tap(&mut rt, "delete-cancel");
    assert_eq!(library_uris(&rt.state).len(), 3);
    tap(&mut rt, "library-delete");
    tap(&mut rt, "delete-ok");
    assert!(library_uris(&rt.state).is_empty());
    assert_eq!(media.items().unwrap().len(), 4, "the files stay");
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_EMPTY));
}

fn tools(st: &[prism_core::edit::StackEntry]) -> Vec<String> {
    st.iter()
        .filter_map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => {
                Some(format!("{:?}{:?}", i.tool(), i.params()))
            }
            _ => None,
        })
        .collect()
}

fn saved(rt: &Rt, id: PhotoId) -> Option<prism_core::edit::EditRecord> {
    let p = rt.state.lib.library.get(id)?;
    let key = crate::library::Library::record_of(p)?.to_string();
    let saved = rt.state.lib.library.store().load(&SourceId(key)).unwrap()?;
    Some(
        saved
            .admit(&crate::app_tests::engine_with(Vec::new()))
            .unwrap(),
    )
}

fn edited_library(dir: &std::path::Path) -> (Rt, [PhotoId; 3]) {
    let mut rt = app_on(phone(), Some(dir));
    let ids = edited_library_on(&mut rt);
    (rt, ids)
}

fn edited_library_on(rt: &mut Rt) -> [PhotoId; 3] {
    import(rt, &["fake:a", "fake:c", "fake:d"]);
    settle(rt, "imported", idle);
    open_from_library(rt, "fake:a");
    edit_exposure(rt, 0.8);
    settle(rt, "edited", idle);
    leave_editor(rt);
    settle(rt, "left", idle);
    ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u))
}

fn copy_and_select(rt: &mut Rt, from: PhotoId, to: &[PhotoId]) {
    long_press(rt, &ThumbKey::Library(from).cell_key());
    tap(rt, "library-copy");
    assert!(rt.state.lib.copied.is_some(), "{}", toast_text(&rt.state));
    for id in to {
        tap(rt, &ThumbKey::Library(*id).cell_key());
    }
}

#[test]
fn pasting_over_edits_asks_first_and_onto_its_own_photo_keeps_them() {
    let dir = temp_dir("paste-confirm");
    let (mut rt, [a, c, _]) = edited_library(&dir);
    let stack = saved(&rt, a).unwrap().stack().to_vec();
    copy_and_select(&mut rt, a, &[a, c]);
    tap(&mut rt, "library-paste");
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Replace edits on 1 photo?")),
        "a has edits"
    );
    assert!(rt.state.lib.batch.is_none());
    tap(&mut rt, "paste-ok");
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && idle(s));
    assert!(toast_text(&rt.state).starts_with("Pasted edits onto 2 photos"));
    for id in [a, c] {
        assert_eq!(tools(saved(&rt, id).unwrap().stack()), tools(&stack));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_paste_the_engine_refuses_fails_that_photo_only() {
    use prism_core::edit::{EditRecord, Instance, SourceRef, StackEntry};
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("x".into()),
        content_hash: 0,
    });
    crate::app_tests::edit_behind_the_apps_back(&mut rec, |rec| {
        let linear = Instance::for_test(
            rec.alloc_id(),
            prism_core::ToolId("bitmvk.mask.linear".into()),
        );
        rec.set_stack(vec![StackEntry::Tool(linear)]);
    });
    rt.state.lib.copied = Some(Arc::new(
        crate::library_batch::Copied::of(rt.state.engine.get().unwrap().registry(), &rec).unwrap(),
    ));
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-paste");
    settle(&mut rt, "refused", |s| s.lib.batch.is_none() && idle(s));
    let msg = toast_text(&rt.state);
    assert!(
        msg.contains("2 failed") && msg.contains("mask tool"),
        "{msg}"
    );
    for id in [a, c] {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
    }
}

#[test]
fn an_export_that_loses_the_engine_between_two_photos_waits_for_it_and_exports_every_photo() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    long_press(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    for id in &ids[1..] {
        tap(&mut rt, &ThumbKey::Library(*id).cell_key());
    }
    media.hold(&["fake:a"]);
    tap(&mut rt, "library-export");
    settle(&mut rt, "the first photo under way", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    rt.state.engine.lose();
    media.release();
    settle(&mut rt, "the batch waiting for the engine", |s| {
        s.in_flight()
            .any(|owner| owner == crate::app_poll::InFlight::BatchWaitsForTheEngine)
            && !s.lib.in_flight()
    });
    assert_eq!(
        rt.state.lib.batch.as_ref().map(|b| b.not_started()),
        Some(2),
        "no photo leaves the batch while it waits"
    );
    rt.update(|s, _| s.start_engine(crate::engine_host::own_gpu().unwrap()));
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(
        toast_text(&rt.state),
        "Exported 3 photos",
        "every selected photo is done, none skipped or failed"
    );
    assert_eq!(media.exports.files.lock().unwrap().len(), 3);
}

fn select_three_and_export(rt: &mut Rt, media: &FakeMedia) {
    import(rt, &["fake:a", "fake:c", "fake:d"]);
    settle(rt, "imported", idle);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    long_press(rt, &ThumbKey::Library(ids[0]).cell_key());
    for id in &ids[1..] {
        tap(rt, &ThumbKey::Library(*id).cell_key());
    }
    media.hold(&["fake:a"]);
    tap(rt, "library-export");
    settle(rt, "the first photo under way", |_| {
        !media.held.lock().unwrap().is_empty()
    });
}

fn export_three_and_wait_for_a_lost_engine(rt: &mut Rt, media: &FakeMedia) {
    select_three_and_export(rt, media);
    rt.state.engine.lose();
    media.release();
    settle(rt, "the batch waiting for the engine", |s| {
        s.in_flight()
            .any(|owner| owner == crate::app_poll::InFlight::BatchWaitsForTheEngine)
            && !s.lib.in_flight()
    });
}

#[test]
fn a_batch_waiting_for_the_engine_says_so_and_starts_as_the_engine_is_set() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    export_three_and_wait_for_a_lost_engine(&mut rt, &media);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        element(&rt, crate::library_ui::keys::LIBRARY_BATCH)
            .label
            .as_deref(),
        Some("Waiting for the GPU")
    );
    let keyed = crate::engine_host::make_engine(crate::engine_host::own_gpu().unwrap()).unwrap();
    rt.state.set_engine(keyed);
    assert_eq!(
        rt.state.lib.batch.as_ref().map(|b| b.jobs_built()),
        Some(1),
        "the engine starts the waiting batch at once"
    );
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 3 photos");
}

#[test]
fn one_pass_queues_one_export_job_even_if_that_photo_has_already_opened() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    export_three_and_wait_for_a_lost_engine(&mut rt, &media);
    let line = rt.state.lib.export_line();
    crate::test_seam::on(crate::test_seam::At::BatchJobQueued, move || {
        let gives_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while line.someone_is_opening() {
            assert!(
                std::time::Instant::now() < gives_up,
                "the queued job never opened its photo"
            );
            std::thread::yield_now();
        }
    });
    let keyed = crate::engine_host::make_engine(crate::engine_host::own_gpu().unwrap()).unwrap();
    rt.state.set_engine(keyed);
    assert_eq!(rt.state.lib.batch.as_ref().map(|b| b.jobs_built()), Some(1));
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 3 photos");
}

#[test]
fn a_batch_waiting_for_an_engine_that_cannot_start_ends_with_the_photos_not_started_skipped() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    export_three_and_wait_for_a_lost_engine(&mut rt, &media);
    rt.update(|s, _| s.gpu_arrived(crate::engine_host::own_gpu().unwrap(), false));
    settle(&mut rt, "ended", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(
        toast_text(&rt.state),
        "Exported 1 photo, 2 skipped because the GPU is unavailable"
    );
}

#[test]
fn a_batch_started_while_the_engine_cannot_start_ends_at_once_with_its_photos_skipped() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    rt.update(|s, _| {
        s.engine.lose();
        s.gpu_arrived(crate::engine_host::own_gpu().unwrap(), false);
    });
    assert_eq!(rt.state.engine.is(), crate::state::EngineIs::CannotStart);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    long_press(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    for id in &ids[1..] {
        tap(&mut rt, &ThumbKey::Library(*id).cell_key());
    }
    tap(&mut rt, "library-export");
    assert!(rt.state.lib.batch.is_none(), "the batch ends at once");
    assert_eq!(
        toast_text(&rt.state),
        "Exported 0 photos, 3 skipped because the GPU is unavailable"
    );
}

#[test]
fn a_batch_waits_for_a_gpu_that_does_not_come_at_most_its_limit_while_the_app_runs() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    export_three_and_wait_for_a_lost_engine(&mut rt, &media);
    let limit = crate::library_ui::batch::A_BATCH_WAITS_FOR_THE_GPU_AT_MOST.as_secs_f64();
    rt.frame(limit - 1.0);
    assert!(
        rt.state.lib.batch.is_some(),
        "it still waits within the limit"
    );
    rt.frame(1.5);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.lib.batch.is_none(), "past the limit it ends");
    assert_eq!(
        toast_text(&rt.state),
        "Exported 1 photo, 2 skipped because the GPU is unavailable"
    );
}

#[test]
fn opening_or_exporting_after_a_gpu_loss_with_no_new_device_says_the_gpu_has_not_come_back() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.update(|s, _| s.engine.lose());
    let a = photo_id(&rt.state, "fake:a");
    tap(&mut rt, &ThumbKey::Library(a).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    assert_eq!(
        toast_text(&rt.state),
        crate::state::THE_GPU_HAS_NOT_COME_BACK
    );
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, "library-export");
    assert!(rt.state.lib.batch.is_none());
    assert_eq!(
        toast_text(&rt.state),
        crate::state::THE_GPU_HAS_NOT_COME_BACK
    );
}

#[test]
fn a_photo_whose_job_loses_the_engine_goes_back_to_the_batch_and_is_exported_once_the_engine_returns()
 {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    on_an_engine_of_its_own(&mut rt);
    select_three_and_export(&mut rt, &media);
    rt.state.engine.get().unwrap().gpu().mark_lost();
    media.release();
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(
        toast_text(&rt.state),
        "Exported 3 photos",
        "the photo under way is not counted failed"
    );
    assert_eq!(media.exports.files.lock().unwrap().len(), 3);
}

fn on_an_engine_of_its_own(rt: &mut Rt) {
    let its_own = prism_core::GpuContext::headless().expect("a GPU of its own to lose");
    rt.update(|s, _| {
        s.engine.lose();
        s.start_engine(its_own);
    });
    settle(rt, "its own engine", |s| {
        s.engine.get().is_some() && idle(s)
    });
}

#[test]
fn a_photo_whose_job_loses_the_engine_twice_is_failed_and_the_batch_goes_on_with_the_next() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    on_an_engine_of_its_own(&mut rt);
    select_three_and_export(&mut rt, &media);
    rt.state.engine.get().unwrap().gpu().mark_lost();
    let another = prism_core::GpuContext::headless().expect("another GPU of its own to lose");
    rt.update(|s, _| {
        s.engine.lose();
        s.start_engine(another);
    });
    settle(&mut rt, "the other engine", |s| s.engine.get().is_some());
    media.let_one_open_through("fake:a");
    settle(&mut rt, "the photo under way again", |_| {
        media.held.lock().unwrap().len() == 2
    });
    rt.state.engine.get().unwrap().gpu().mark_lost();
    media.release();
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    let said = toast_text(&rt.state).to_string();
    assert!(said.starts_with("Exported 2 photos; 1 failed: "), "{said}");
    assert!(
        said.ends_with(crate::library_ui::batch::THE_GPU_RESET_ON_IT_TWICE),
        "{said}"
    );
    assert_eq!(media.exports.files.lock().unwrap().len(), 2);
}

#[test]
fn a_stopped_batch_whose_running_job_loses_the_engine_finishes_with_it_skipped_and_exports_nothing_more()
 {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    on_an_engine_of_its_own(&mut rt);
    select_three_and_export(&mut rt, &media);
    tap(&mut rt, "library-batch-stop");
    rt.state.engine.get().unwrap().gpu().mark_lost();
    media.release();
    settle(&mut rt, "finished", |s| s.lib.batch.is_none());
    assert_eq!(toast_text(&rt.state), "Exported 0 photos, 3 skipped");
    settle(&mut rt, "the engine back", |s| {
        s.engine.get().is_some_and(|e| !e.is_gpu_lost()) && idle(s)
    });
    assert!(
        media.exports.files.lock().unwrap().is_empty(),
        "nothing is exported once the engine returns"
    );
}

fn hold_the_first_encode(media: &FakeMedia) -> std::sync::mpsc::Sender<()> {
    media.exports.heic.store(true, Ordering::SeqCst);
    let (release, held) = std::sync::mpsc::channel::<()>();
    let first_is_still_to_come = AtomicBool::new(true);
    *media.exports.when_a_heic_is_encoded.lock().unwrap() = Some(Box::new(move || {
        if first_is_still_to_come.swap(false, Ordering::SeqCst) {
            let _ = held.recv();
        }
    }));
    release
}

fn export_three_as_heic_with_the_first_held_while_it_encodes(
    rt: &mut Rt,
    media: &FakeMedia,
) -> std::sync::mpsc::Sender<()> {
    let release = hold_the_first_encode(media);
    rt.update(|s, _| s.settings.export_format = crate::export::FileFormat::Heic);
    import(rt, &["fake:a", "fake:c", "fake:d"]);
    settle(rt, "imported", idle);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    long_press(rt, &ThumbKey::Library(ids[0]).cell_key());
    for id in &ids[1..] {
        tap(rt, &ThumbKey::Library(*id).cell_key());
    }
    tap(rt, "library-export");
    let eng = rt.state.engine.get().unwrap().clone();
    settle(rt, "the photo behind rendered and let go of", |s| {
        s.lib.export_stage_of(ids[1]) == Some(Stage::Rendering) && eng.source_count() == 0
    });
    release
}

fn exported_names(media: &FakeMedia) -> Vec<String> {
    let files = media.exports.files.lock().unwrap();
    files.iter().map(|file| file.name.clone()).collect()
}

#[test]
fn the_photo_behind_an_encoding_one_is_rendered_and_files_are_written_in_order() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    let release = export_three_as_heic_with_the_first_held_while_it_encodes(&mut rt, &media);
    assert!(
        exported_names(&media).is_empty(),
        "nothing is written ahead of the first photo"
    );
    drop(release);
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 3 photos");
    assert_eq!(exported_names(&media), ["a.heic", "c.heic", "d.heic"]);
}

#[test]
fn stopping_a_batch_finishes_the_photo_under_way_and_skips_the_one_rendered_ahead() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    let release = export_three_as_heic_with_the_first_held_while_it_encodes(&mut rt, &media);
    tap(&mut rt, "library-batch-stop");
    drop(release);
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 1 photo, 2 skipped");
    assert_eq!(exported_names(&media), ["a.heic"]);
}

fn quit(rt: &mut Rt) {
    rt.request_quit(rune::QuitReason::User);
}

fn wait_until_the_quit_ends(rt: &mut Rt) {
    let gives_up = std::time::Instant::now() + std::time::Duration::from_secs(30);
    while rt.quit_cleanup_status() == rune::QuitCleanupStatus::Waiting {
        assert!(
            std::time::Instant::now() < gives_up,
            "the export under way never let the quit go"
        );
        std::thread::sleep(std::time::Duration::from_millis(1));
        rt.frame(0.0);
    }
    assert_eq!(rt.quit_cleanup_status(), rune::QuitCleanupStatus::Completed);
}

#[test]
fn quitting_waits_for_the_photo_a_batch_is_exporting_and_skips_the_rest() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    let release = export_three_as_heic_with_the_first_held_while_it_encodes(&mut rt, &media);
    quit(&mut rt);
    assert_eq!(
        rt.quit_cleanup_status(),
        rune::QuitCleanupStatus::Waiting,
        "the first photo still encodes"
    );
    drop(release);
    wait_until_the_quit_ends(&mut rt);
    assert_eq!(exported_names(&media), ["a.heic"]);
}

#[test]
fn quitting_waits_for_the_open_photos_export() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    let release = hold_the_first_encode(&media);
    rt.update(|s, _| s.settings.export_format = crate::export::FileFormat::Heic);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    crate::app_tests::export_now(&mut rt);
    quit(&mut rt);
    assert_eq!(rt.quit_cleanup_status(), rune::QuitCleanupStatus::Waiting);
    drop(release);
    wait_until_the_quit_ends(&mut rt);
    assert_eq!(exported_names(&media), ["a.heic"]);
}

#[test]
fn quitting_with_no_export_under_way_ends_at_once() {
    let mut rt = app_on(phone(), None);
    quit(&mut rt);
    assert_eq!(rt.quit_cleanup_status(), rune::QuitCleanupStatus::Completed);
}

#[test]
fn a_photo_opened_ahead_of_one_that_loses_the_engine_goes_back_behind_it() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    on_an_engine_of_its_own(&mut rt);
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", idle);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    long_press(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    for id in &ids[1..] {
        tap(&mut rt, &ThumbKey::Library(*id).cell_key());
    }
    media.hold(&["fake:a", "fake:c"]);
    tap(&mut rt, "library-export");
    settle(&mut rt, "the first photo under way", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    rt.state.engine.get().unwrap().gpu().mark_lost();
    let another = prism_core::GpuContext::headless().expect("another GPU of its own");
    rt.update(|s, _| {
        s.engine.lose();
        s.start_engine(another);
    });
    settle(&mut rt, "the other engine", |s| s.engine.get().is_some());
    media.release_one("fake:a");
    settle(&mut rt, "the next photo opening", |_| {
        media.held.lock().unwrap().contains(&"fake:c".to_string())
    });
    settle(&mut rt, "the first photo back in the batch", |s| {
        s.lib.batch.as_ref().is_some_and(|b| b.jobs_built() == 2)
    });
    media.release();
    settle(&mut rt, "finished", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Exported 3 photos");
    assert_eq!(exported_names(&media), ["a.jpg", "c.jpg", "d.jpg"]);
}

#[test]
fn stopping_a_batch_leaves_the_photos_not_started() {
    let dir = temp_dir("paste-stop");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    let [a, c, d] = edited_library_on(&mut rt);
    copy_and_select(&mut rt, a, &[c, d]);
    media.hold(&["fake:c", "fake:d"]);
    tap(&mut rt, "library-paste");
    settle(&mut rt, "the first photo under way", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    let batch = rt.state.lib.batch.as_ref().unwrap();
    assert_eq!(
        batch.jobs_built(),
        1,
        "the batch builds a job only when there is room for it"
    );
    assert_eq!(batch.not_started(), 1);
    tap(&mut rt, "library-batch-stop");
    media.release();
    settle(&mut rt, "stopped", |s| s.lib.batch.is_none() && idle(s));
    let msg = toast_text(&rt.state);
    assert!(
        msg.contains(", 1 skipped"),
        "exactly the photo not started is skipped: {msg}"
    );
    assert_eq!(
        *media.held.lock().unwrap(),
        ["fake:c"],
        "only the first photo started"
    );
    assert!(
        rt.state.lib.library.get(c).unwrap().edited,
        "the one under way finished: {msg}"
    );
    assert!(
        !rt.state.lib.library.get(d).unwrap().edited,
        "the last one never started: {msg}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_photo_removed_during_a_batch_is_left_alone() {
    let dir = temp_dir("paste-removed");
    let (mut rt, [a, c, d]) = edited_library(&dir);
    copy_and_select(&mut rt, a, &[c, d]);
    tap(&mut rt, "library-paste");
    rt.state.lib.library.remove(d);
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && idle(s));
    let msg = toast_text(&rt.state);
    assert!(msg.contains("1 failed: a photo was removed"), "{msg}");
    assert!(rt.state.lib.library.get(d).is_none());
    assert!(rt.state.lib.library.get(c).unwrap().edited);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn reset_makes_the_thumbnail_again_and_skips_photos_without_edits() {
    let dir = temp_dir("reset-batch");
    let (mut rt, [a, c, _]) = edited_library(&dir);
    long_press(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "nothing", idle);
    assert_eq!(toast_text(&rt.state), "The selected photos have no edits");
    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Reset the edits of 1 photo");
    assert!(!rt.state.lib.library.get(a).unwrap().edited);
    assert!(saved(&rt, a).is_none());
    rt.state.lib.library.flush();
    assert!(rt.state.lib.library.has_thumb(a), "its new thumbnail stays");
    let _ = std::fs::remove_dir_all(&dir);
}

fn orf_item(uri: &str, o: u16) -> (MediaItem, Vec<u8>) {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    (
        item(uri, &format!("P{o}.ORF"), "Camera", now - 5),
        crate::media::test_files::orf(o),
    )
}

fn shown_thumb(rt: &Rt, id: PhotoId) -> Option<image::RgbaImage> {
    rt.state
        .lib_thumb(id)?
        .with_rgba(|w, h, px| image::RgbaImage::from_raw(w, h, px.to_vec()))?
}

#[test]
fn raw_tiles_show_previews_their_decoder_does_not_extract() {
    let dir = temp_dir("orf-tiles");
    let phone = phone();
    phone.items.lock().unwrap().push(orf_item("fake:o", 6));
    let mut rt = app_on(phone, Some(&dir));
    import(&mut rt, &["fake:a", "fake:o"]);
    settle(&mut rt, "imported", idle);
    let o = photo_id(&rt.state, "fake:o");
    wait_for(&mut rt, "the raw's thumbnail", |rt| {
        shown_thumb(rt, o).is_some()
    });
    let img = shown_thumb(&rt, o).unwrap();
    crate::media::test_files::upright_for(&img, 6).unwrap();
    wait_for(&mut rt, "its aspect", |rt| aspect(rt, o).is_some());
    assert!(
        (aspect(&rt, o).unwrap() - 0.5).abs() < 0.02,
        "a portrait tile"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn give_edits(rt: &mut Rt, id: PhotoId, rec: &prism_core::edit::EditRecord) {
    let rec = rec.clone();
    rt.update(move |s, _| {
        let key = SourceId(format!("test-source-{id}"));
        s.lib.library.note_opened(id, &key, true);
        s.lib.library.save_record(
            id,
            &Arc::new(rec.clone()),
            crate::document::ContentVersion::next(),
        );
    });
    settle(rt, "saved", idle);
}

#[test]
fn reset_removes_masks_and_tone_from_photos_and_raws() {
    use crate::masks::tests as mask_ui;
    let dir = temp_dir("reset-masks");
    let phone = phone();
    phone.items.lock().unwrap().push(orf_item("fake:o", 6));
    let mut rt = app_on(phone, Some(&dir));
    import(&mut rt, &["fake:a", "fake:c", "fake:o"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", idle);
    mask_ui::new_mask(&mut rt);
    mask_ui::add_layer_of(&mut rt, "bitmvk.mask.linear");
    mask_ui::adjust(&mut rt);
    edit_exposure(&mut rt, -0.5);
    mask_ui::settled(&mut rt);
    mask_ui::done(&mut rt);
    settle(&mut rt, "mask done", idle);
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    let masked = |rec: &prism_core::edit::EditRecord| {
        rec.stack().iter().any(|e| match e {
            prism_core::edit::StackEntry::Masked(m) => {
                !m.mask.layers.is_empty() && !m.entries().is_empty()
            }
            prism_core::edit::StackEntry::Tool(_) => false,
        })
    };
    let tone = |rec: &prism_core::edit::EditRecord| {
        rec.stack().iter().any(
            |e| matches!(e, prism_core::edit::StackEntry::Tool(i) if i.tool().0 == "bitmvk.tone"),
        )
    };
    let shape: Vec<String> = rec
        .stack()
        .iter()
        .map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => i.tool().0.clone(),
            prism_core::edit::StackEntry::Masked(m) => {
                format!(
                    "mask({} layers, {} entries)",
                    m.mask.layers.len(),
                    m.entries().len()
                )
            }
        })
        .collect();
    assert!(
        masked(&rec) && tone(&rec),
        "a mask with a layer and adjustments, and Tone: {shape:?}"
    );
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let [a, o] = ["fake:a", "fake:o"].map(|u| photo_id(&rt.state, u));
    give_edits(&mut rt, o, &rec);
    for id in [a, o] {
        let rec = saved(&rt, id).expect("edits saved");
        assert!(masked(&rec) && tone(&rec), "photo {id}");
        assert!(rt.state.lib.library.get(id).unwrap().edited);
    }

    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(o).cell_key());
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Reset the edits of 2 photos");
    for id in [a, o] {
        assert!(!rt.state.lib.library.get(id).unwrap().edited, "photo {id}");
        assert!(saved(&rt, id).is_none(), "photo {id}'s record is gone");
    }
    wait_for(&mut rt, "the raw's new thumbnail", |rt| {
        shown_thumb(rt, o).is_some_and(|img| img.width() < img.height())
    });
    crate::media::test_files::upright_for(&shown_thumb(&rt, o).unwrap(), 6).unwrap();
    rt.state.lib.library.flush();
    assert!(
        !rt.state.lib.library.has_thumb(o),
        "a preview standing in for a raw that can't be developed is not kept as its thumbnail"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_reset_removes_edits_even_when_no_thumbnail_can_be_made() {
    let dir = temp_dir("reset-no-thumb");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:d"]);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", idle);
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let d = photo_id(&rt.state, "fake:d");
    give_edits(&mut rt, d, &rec);
    wait_for(&mut rt, "d shown", |rt| shown_thumb(rt, d).is_some());
    rt.state.lib.library.flush();
    let edited = shown_thumb(&rt, d).expect("d shown");
    rt.state
        .lib
        .library
        .thumb_writer(d)
        .replace_at_its_own_size(
            &Thumb {
                width: edited.width(),
                height: edited.height(),
                rgba: edited.into_raw(),
            },
            ThumbPicture::WholeDevelop(Default::default()),
        )
        .expect("the edited thumbnail is written");
    assert!(rt.state.lib.library.has_thumb(d));
    media.rewrite("fake:d", |b| *b = b"not a picture".to_vec());

    long_press(&mut rt, &ThumbKey::Library(d).cell_key());
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && idle(s));
    assert_eq!(toast_text(&rt.state), "Reset the edits of 1 photo");
    assert!(!rt.state.lib.library.get(d).unwrap().edited);
    assert!(saved(&rt, d).is_none());
    assert!(
        shown_thumb(&rt, d).is_none(),
        "the edited thumbnail isn't shown"
    );
    rt.state.lib.library.flush();
    assert!(!rt.state.lib.library.has_thumb(d), "nor kept");
    let _ = std::fs::remove_dir_all(&dir);
}

fn tile_bucket(rt: &Rt, id: PhotoId, aspect: f32, scale: f32) -> u32 {
    let [_, _, w, h] = rect_of(rt, &ThumbKey::Library(id).cell_key());
    let px = w.max(h * aspect).max(h.max(w / aspect)) * scale;
    crate::library::thumb_bucket(px)
}

#[test]
fn library_tiles_are_as_sharp_as_they_are_large_on_screen() {
    tiles_are_sharp(None);
}

#[test]
fn library_tiles_are_sharp_where_system_thumbnails_are_small() {
    tiles_are_sharp(Some(540));
}

fn tiles_are_sharp(system: Option<u32>) {
    let dir = temp_dir("sharp-tiles");
    let phone = phone();
    if let Some(cap) = system {
        phone.system_thumbs.store(true, Ordering::SeqCst);
        phone.system_cap.store(cap, Ordering::SeqCst);
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    phone.items.lock().unwrap().push((
        item("fake:big", "big.png", "Camera", now + 5),
        png(2400, 1600, 70),
    ));
    let mut rt = app_at(phone, Some(&dir), 4.0);
    import(&mut rt, &["fake:big", "fake:a"]);
    settle(&mut rt, "imported", idle);
    let id = photo_id(&rt.state, "fake:big");
    wait_for(&mut rt, "its aspect", |rt| aspect(rt, id).is_some());
    let key = ThumbKey::Library(id);
    wait_for(&mut rt, "a thumbnail", |rt| thumb_size(rt, &key).is_some());
    let bucket = tile_bucket(&rt, id, 1.5, 4.0);
    assert!(bucket > THUMB_BUCKETS[0], "a large tile: {bucket}");
    let shown = rt.state.lib_thumb_key(&key).unwrap();
    wait_for(&mut rt, "the sharp thumbnail", |rt| {
        rt.state.lib_thumb_bucket(&key) == Some(bucket)
    });
    let (w, h) = shown.with_rgba(|w, h, _| (w, h)).unwrap();
    assert!(
        w == bucket && h.abs_diff(bucket * 2 / 3) <= 1,
        "the image shown from the start, sharpened: {w}×{h}"
    );
    let [_, _, tw, th] = rect_of(&rt, &ThumbKey::Library(id).cell_key());
    let on_screen = tw.max(th * 1.5).max(th.max(tw / 1.5)) * 4.0;
    assert!(
        w as f32 >= on_screen * crate::library::THUMB_MIN_FRACTION_OF_TILE_PX,
        "{w} px for a tile {on_screen} px long"
    );
    rt.state.lib.library.flush();
    for b in [THUMB_BUCKETS[0], bucket] {
        assert!(
            rt.state.lib.library.thumb_path(id, b).unwrap().exists(),
            "{b} kept"
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn element(rt: &Rt, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
}

fn press_still(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

fn frames(rt: &mut Rt, n: usize) {
    for _ in 0..n {
        rt.frame(1.0 / 60.0);
    }
}

fn assert_near(a: [f32; 4], b: [f32; 4], what: &str) {
    assert!(
        a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1.5),
        "{what}: {a:?}, not {b:?}"
    );
}

fn stage_fit_rect(rt: &Rt, aspect: crate::geometry::Aspect) -> [f32; 4] {
    let [x, y, w, h] = rect_of(rt, crate::stage::keys::PREVIEW);
    let target = rt.state.session.stage.target;
    let stage = target.stage().expect("the stage's target, once laid out");
    assert_near(
        [0.0, 0.0, stage.width, stage.height],
        [0.0, 0.0, w, h],
        "the stage at its target",
    );
    let fit = target.fit(aspect).unwrap();
    [
        x + fit.origin.x,
        y + fit.origin.y,
        fit.size.width,
        fit.size.height,
    ]
}

fn flight_library(name: &str) -> (Rt, std::path::PathBuf) {
    let dir = temp_dir(name);
    let phone = phone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let mut uris = Vec::new();
    for i in 0..24 {
        let uri = format!("fake:f{i}");
        let tint = (i * 10) as u8;
        phone.items.lock().unwrap().push((
            item(&uri, &format!("f{i}.png"), "Camera", now - 1000 - i as i64),
            png(120 + (i as u32 % 3) * 40, 120, tint),
        ));
        uris.push(uri);
    }
    let mut rt = app_on(phone, Some(&dir));
    let refs: Vec<&str> = uris.iter().map(String::as_str).collect();
    import(&mut rt, &refs);
    settle(&mut rt, "imported", idle);
    (rt, dir)
}

fn shown_tile(rt: &mut Rt, id: PhotoId) -> [f32; 4] {
    let tile_key = ThumbKey::Library(id).cell_key();
    rt.update(|_, tx| tx.scroll_center(ThumbKey::Library(id).cell_key()));
    wait_for(rt, "its tile and thumbnail", |rt| {
        has(rt, &tile_key) && thumb_size(rt, &ThumbKey::Library(id)).is_some()
    });
    frames(rt, 60);
    rect_of(rt, &tile_key)
}

fn opened_at_fit(rt: &mut Rt) -> [f32; 4] {
    settle(rt, "opened", |s| s.has_preview && idle(s));
    frames(rt, 60);
    let aspect = rt.state.preview_aspect();
    stage_fit_rect(rt, aspect)
}

fn flies_back_from_the_stage_to_its_tile(rt: &mut Rt, id: PhotoId, fit: [f32; 4], tile: [f32; 4]) {
    let image_key = crate::library_ui::keys::lib_image(id);
    press_still(rt, "library");
    assert_eq!(rt.state.lib.screen(), Screen::Library);
    let start = element(rt, &image_key);
    assert_near(start.rect, fit, "flies from the stage");
    rt.frame(f64::from(crate::library_ui::FLIGHT_SECS) / 2.0);
    let mid = element(rt, &image_key).rect;
    assert!(
        mid[2] < fit[2] - 1.0 && mid[2] > tile[2] + 1.0,
        "half way, it is between the two: {mid:?}"
    );
    frames(rt, 30);
    assert_near(element(rt, &image_key).rect, tile, "lands in its tile");
}

#[test]
fn photos_fly_between_their_tile_and_the_stage() {
    let (mut rt, dir) = flight_library("flight");
    let id = photo_id(&rt.state, "fake:f0");
    let tile_key = ThumbKey::Library(id).cell_key();
    let tile = shown_tile(&mut rt, id);

    press_still(&mut rt, &tile_key);
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    let start = element(&rt, crate::library_ui::keys::STAGE_PHOTO);
    assert_near(start.rect, tile, "flies from its tile");
    assert!(
        element(&rt, crate::chrome::keys::HEADER).opacity < 0.5,
        "the header fades in"
    );
    assert!(
        has(&rt, crate::tool_row::keys::TOOL_ROW),
        "the tool row's place"
    );
    rt.frame(f64::from(crate::library_ui::FLIGHT_SECS) / 2.0);
    let (mid, to) = {
        let e = element(&rt, crate::library_ui::keys::STAGE_PHOTO);
        (e.rect, e.target)
    };
    assert!(
        mid[2] > tile[2] + 1.0 && mid[2] < to[2] - 1.0,
        "half way, it is between the two: {mid:?}"
    );
    frames(&mut rt, 30);
    let landed = element(&rt, crate::library_ui::keys::STAGE_PHOTO).rect;
    assert_near(landed, to, "lands where it is laid out");
    let fit = opened_at_fit(&mut rt);
    assert!(element(&rt, crate::chrome::keys::HEADER).opacity > 0.99);
    assert_near(
        element(&rt, crate::library_ui::keys::STAGE_PHOTO).rect,
        fit,
        "the photo's place at fit",
    );
    assert_near(
        landed,
        fit,
        "where it landed: the stage keeps its size as the photo shows",
    );

    flies_back_from_the_stage_to_its_tile(&mut rt, id, fit, tile);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_photo_deep_in_the_grid_flies_back_to_its_tile_at_the_restored_scroll() {
    let (mut rt, dir) = flight_library("flight-deep");
    let id = photo_id(&rt.state, "fake:f16");
    let tile_key = ThumbKey::Library(id).cell_key();
    let tile = shown_tile(&mut rt, id);

    press_still(&mut rt, &tile_key);
    assert_near(
        element(&rt, crate::library_ui::keys::STAGE_PHOTO).rect,
        tile,
        "it still flies open from its tile",
    );
    let fit = opened_at_fit(&mut rt);

    flies_back_from_the_stage_to_its_tile(&mut rt, id, fit, tile);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn heic_photos_are_decoded_by_the_platform_for_thumbnails_and_the_editor() {
    let dir = temp_dir("heic");
    let phone = phone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    phone.items.lock().unwrap().push((
        item("fake:h", "h.heic", "Camera", now + 5),
        heic(&png(90, 60, 30)),
    ));
    let mut rt = app_on(phone, Some(&dir));
    open_picker(&mut rt);
    wait_for(&mut rt, "its picker thumbnail", |rt| {
        thumb_size(rt, &ThumbKey::Media("fake:h".into())) == Some((90, 60))
    });
    escape(&mut rt);
    import(&mut rt, &["fake:h", "fake:a"]);
    settle(&mut rt, "imported", idle);
    let id = photo_id(&rt.state, "fake:h");
    wait_for(&mut rt, "its library thumbnail", |rt| {
        thumb_size(rt, &ThumbKey::Library(id)) == Some((90, 60))
    });
    open_from_library(&mut rt, "fake:h");
    let size = rt
        .state
        .engine
        .get()
        .unwrap()
        .source_size(rt.state.session.doc.rec().unwrap())
        .unwrap();
    assert_eq!((size.w, size.h), (90, 60), "opened at full size");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dngs_without_a_preview_are_developed_for_their_tiles_and_resets() {
    let Some(home) = std::env::var_os("HOME") else {
        return;
    };
    let samples = std::path::Path::new(&home).join(".cache/prism-samples/dng-r6");
    let files = ["samsung-g973f.dng", "oneplus-a6003.dng"];
    let Ok(bytes) = files
        .iter()
        .map(|f| std::fs::read(samples.join(f)))
        .collect::<Result<Vec<_>, _>>()
    else {
        eprintln!("no sample DNGs in {}: skipped", samples.display());
        return;
    };
    let dir = temp_dir("dng-develop");
    let phone = phone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let uris: Vec<String> = files.iter().map(|f| format!("fake:{f}")).collect();
    for ((f, uri), b) in files.iter().zip(&uris).zip(bytes) {
        phone
            .items
            .lock()
            .unwrap()
            .push((item(uri, f, "Raw", now + 5), b));
    }
    let mut rt = app_on(phone, Some(&dir));
    let develops = Arc::new(AtomicU64::new(0));
    let counted = develops.clone();
    crate::test_seam::on(crate::test_seam::At::ThumbnailDevelopStarted, move || {
        counted.fetch_add(1, Ordering::SeqCst);
    });
    open_picker(&mut rt);
    wait_for(&mut rt, "the picker's thumbnails", |rt| {
        thumb_size(rt, &ThumbKey::Media("fake:a".into())).is_some()
    });
    settle(&mut rt, "the picker's thumbnails", idle);
    assert_eq!(
        develops.load(Ordering::SeqCst),
        0,
        "the picker developed a raw"
    );
    escape(&mut rt);
    let mut all: Vec<&str> = uris.iter().map(String::as_str).collect();
    all.push("fake:a");
    let started = std::time::Instant::now();
    import(&mut rt, &all);
    settle(&mut rt, "imported", idle);
    let ids: Vec<PhotoId> = uris.iter().map(|u| photo_id(&rt.state, u)).collect();
    let developed = |rt: &Rt, id: PhotoId| {
        let key = ThumbKey::Library(id);
        rt.state.lib_thumb_bucket(&key).is_some_and(|b| b > 0)
            && thumb_size(rt, &key).is_some_and(|(w, h)| w.max(h) >= THUMB_BUCKETS[0])
    };
    for &id in &ids {
        wait_for(&mut rt, "a developed thumbnail", |rt| developed(rt, id));
        let img = shown_thumb(&rt, id).unwrap();
        let lum: Vec<u32> = img
            .pixels()
            .map(|p| p[0] as u32 + p[1] as u32 + p[2] as u32)
            .collect();
        let (lo, hi) = (lum.iter().min().unwrap(), lum.iter().max().unwrap());
        assert!(hi - lo > 100, "photo {id} shows a picture, not a flat tile");
    }
    eprintln!("library thumbnails developed in {:?}", started.elapsed());
    assert_eq!(
        develops.load(Ordering::SeqCst),
        ids.len() as u64,
        "each developed once"
    );

    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.5);
    settle(&mut rt, "edited", idle);
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    for &id in &ids {
        give_edits(&mut rt, id, &rec);
    }
    long_press(&mut rt, &ThumbKey::Library(ids[0]).cell_key());
    for &id in &ids[1..] {
        tap(&mut rt, &ThumbKey::Library(id).cell_key());
    }
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none());
    assert_eq!(
        toast_text(&rt.state),
        format!("Reset the edits of {} photos", ids.len())
    );
    settle(&mut rt, "thumbnails remade", idle);
    for &id in &ids {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
        wait_for(&mut rt, "its thumbnail again", |rt| developed(rt, id));
    }
    rt.state.lib.library.flush();
    assert!(ids.iter().all(|&id| rt.state.lib.library.has_thumb(id)));
    let _ = std::fs::remove_dir_all(&dir);
}

fn unreadable_raw() -> Vec<u8> {
    [b"II*\0".as_slice(), &[7u8; 4000]].concat()
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[test]
fn a_raw_nothing_can_read_shows_the_system_thumbnail() {
    let phone = phone();
    phone.items.lock().unwrap().push((
        item("fake:x", "x.dng", "Raw", now_secs() + 5),
        unreadable_raw(),
    ));
    phone
        .system_only
        .lock()
        .unwrap()
        .insert("fake:x".into(), png(80, 60, 10));
    let mut rt = app_on(phone, None);
    open_picker(&mut rt);
    wait_for(&mut rt, "its picker thumbnail", |rt| {
        thumb_size(rt, &ThumbKey::Media("fake:x".into())) == Some((80, 60))
    });
    escape(&mut rt);
    import(&mut rt, &["fake:x", "fake:a"]);
    let id = photo_id(&rt.state, "fake:x");
    let key = ThumbKey::Library(id);
    wait_for(&mut rt, "its system thumbnail, for good", |rt| {
        thumb_size(rt, &key) == Some((80, 60))
            && rt.state.lib_thumb_bucket(&key).is_some_and(|b| b > 0)
    });
    settle(&mut rt, "settled", idle);
    assert_eq!(thumb_size(&rt, &key), Some((80, 60)));
}

#[test]
fn opening_a_photo_waits_for_at_most_one_thumbnail_develop() {
    let phone = phone();
    for i in 0..4 {
        phone.items.lock().unwrap().push((
            item(
                &format!("fake:x{i}"),
                &format!("x{i}.dng"),
                "Raw",
                now_secs() + 5 + i,
            ),
            unreadable_raw(),
        ));
    }
    let mut rt = app_on(phone, None);
    let (started, first) = std::sync::mpsc::channel::<()>();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let started = Mutex::new(started);
    let develops = Arc::new(AtomicU64::new(0));
    let counted = develops.clone();
    crate::test_seam::on(crate::test_seam::At::ThumbnailDevelopStarted, move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let _ = started.lock().unwrap().send(());
        let _ = wait
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20));
    });
    import(
        &mut rt,
        &["fake:x0", "fake:x1", "fake:x2", "fake:x3", "fake:a"],
    );
    wait_for(&mut rt, "a develop under way", |_| first.try_recv().is_ok());
    let id = photo_id(&rt.state, "fake:a");
    tap(&mut rt, &ThumbKey::Library(id).cell_key());
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    go.send(()).unwrap();
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    assert_eq!(rt.state.lib.editing, Some(id));
    assert_eq!(
        develops.load(Ordering::SeqCst),
        1,
        "only the develop under way ran"
    );
}

#[test]
fn a_photo_opened_through_the_editor_develops_no_raw_while_it_is_open() {
    let phone = phone();
    for i in 0..4 {
        phone.items.lock().unwrap().push((
            item(
                &format!("fake:x{i}"),
                &format!("x{i}.dng"),
                "Raw",
                now_secs() + 5 + i,
            ),
            unreadable_raw(),
        ));
    }
    let mut rt = app_on(phone, None);
    let (started, first) = std::sync::mpsc::channel::<()>();
    let (go, wait) = std::sync::mpsc::channel::<()>();
    let wait = Mutex::new(wait);
    let started = Mutex::new(started);
    let develops = Arc::new(AtomicU64::new(0));
    let counted = develops.clone();
    crate::test_seam::on(crate::test_seam::At::ThumbnailDevelopStarted, move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let _ = started.lock().unwrap().send(());
        let _ = wait
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20));
    });
    import(&mut rt, &["fake:x0", "fake:x1", "fake:x2", "fake:x3"]);
    wait_for(&mut rt, "a develop under way", |_| first.try_recv().is_ok());
    rt.update(|s, _| {
        crate::editor::open_photo(s, FileHandle::from_bytes("a.png", png(64, 48, 90)))
    });
    assert_eq!(rt.state.lib.screen(), Screen::Editor);
    go.send(()).unwrap();
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    assert!(
        !rt.state.lib.in_flight(),
        "the store owes nothing once the running develop lands"
    );
    assert_eq!(
        develops.load(Ordering::SeqCst),
        1,
        "only the develop under way ran"
    );
}

#[test]
fn only_heif_photos_are_opened_by_the_platform_within_the_size_limit() {
    let phone = phone();
    let ispe = [
        &20u32.to_be_bytes()[..],
        b"ispe",
        &[0; 4],
        &4000u32.to_be_bytes(),
        &3000u32.to_be_bytes(),
    ]
    .concat();
    let big = [heic(&png(90, 60, 30)), ispe].concat();
    let now = now_secs();
    phone.items.lock().unwrap().extend([
        (item("fake:x", "x.dng", "Raw", now + 5), unreadable_raw()),
        (item("fake:h", "h.heic", "Camera", now + 6), big),
    ]);
    let mut rt = app_on(phone.clone(), None);
    rt.state.engine.get().unwrap().set_max_megapixels(10);
    import(&mut rt, &["fake:x", "fake:h", "fake:a"]);
    settle(&mut rt, "imported", idle);
    for uri in ["fake:x", "fake:h"] {
        let id = photo_id(&rt.state, uri);
        let key = ThumbKey::Library(id).cell_key();
        wait_for(&mut rt, &key, |rt| rt.find(&key).is_some());
        tap(&mut rt, &key);
        settle(&mut rt, "open failed", |s| {
            s.lib.screen() == Screen::Library && idle(s)
        });
        assert!(rt.state.session.doc.rec().is_none(), "{uri} opened");
        if uri == "fake:h" {
            assert!(
                toast_text(&rt.state).contains("4000×3000 exceeds the"),
                "{}",
                toast_text(&rt.state)
            );
        }
    }
    assert_eq!(phone.platform_opens.load(Ordering::SeqCst), 0);
    rt.state.engine.get().unwrap().set_max_megapixels(20);
    open_from_library(&mut rt, "fake:h");
    assert_eq!(phone.platform_opens.load(Ordering::SeqCst), 1);
}

#[test]
fn unapplied_guides_are_settled_before_pause_gpu_loss_and_exit_saves() {
    use crate::settings::UnappliedGuides;
    #[derive(Debug, Clone, Copy)]
    enum SavedWhen {
        WindowLosesFocus,
        GpuIsLost,
        WindowCloses,
    }
    for (setting, saves) in [
        (UnappliedGuides::Ask, SavedWhen::WindowLosesFocus),
        (UnappliedGuides::Discard, SavedWhen::WindowLosesFocus),
        (UnappliedGuides::Ask, SavedWhen::GpuIsLost),
        (UnappliedGuides::Discard, SavedWhen::GpuIsLost),
        (UnappliedGuides::Ask, SavedWhen::WindowCloses),
        (UnappliedGuides::Discard, SavedWhen::WindowCloses),
    ] {
        let mut rt = app_on(phone(), None);
        import(&mut rt, &["fake:a"]);
        settle(&mut rt, "open", |s| s.has_preview && idle(s));
        let photo = rt.state.lib.editing.expect("editing");
        rt.state.settings.unapplied_guides = setting;
        tap(&mut rt, "tool-bitmvk.geometry");
        let id = rt
            .state
            .session
            .doc
            .pending()
            .map(|p| p.id())
            .or(rt.state.open_committed_tool())
            .unwrap();
        rt.update(|s, _| {
            crate::open_guided(s, id);
            crate::pending_guides::stage(
                s,
                id,
                vec![crate::Guide {
                    start: prism_core::Pt::new(0.2, 0.15),
                    end: prism_core::Pt::new(0.24, 0.6),
                    enabled: true,
                }],
            );
        });
        assert!(rt.state.session.guides.edits.pending().is_some());
        match saves {
            SavedWhen::GpuIsLost => rt.update(|s, _| s.engine_lost()),
            SavedWhen::WindowLosesFocus => rt.window_focus(false),
            SavedWhen::WindowCloses => {
                assert_eq!(rt.request_close(), rune::CloseResponse::Close);
            }
        }
        settle(&mut rt, "saved", idle);
        assert!(rt.state.session.guides.edits.pending().is_none());
        let lines = prism_tools::builtin("bitmvk.geometry")
            .def()
            .line_guides()
            .expect("geometry has guides")
            .lines
            .clone();
        let guides = saved(&rt, photo)
            .and_then(|rec| {
                rec.stack().iter().find_map(|e| match e {
                    prism_core::edit::StackEntry::Tool(i) if i.id() == id => {
                        match i.params().at(&lines) {
                            Some(prism_core::ParamValue::List(items)) => Some(items.len()),
                            _ => Some(0),
                        }
                    }
                    _ => None,
                })
            })
            .unwrap_or(0);
        let want = usize::from(setting == UnappliedGuides::Ask);
        assert_eq!(guides, want, "{setting:?}, {saves:?}");
    }
}

fn pick_and_import(rt: &mut Rt, uris: &[String]) {
    open_picker(rt);
    rt.update(|s, _| s.lib.picker.selected = uris.to_vec());
    tap(rt, "picker-done");
}

fn wait_with_toasts(rt: &mut Rt, what: &str, done: impl Fn(&Rt) -> bool) -> Vec<String> {
    let toasts: std::cell::RefCell<Vec<String>> = Default::default();
    crate::app_tests::settle_until(rt, what, |rt| {
        let t = toast_text(&rt.state);
        let mut toasts = toasts.borrow_mut();
        if !t.is_empty() && toasts.last().map(String::as_str) != Some(t) {
            toasts.push(t.to_string());
        }
        done(rt)
    });
    toasts.into_inner()
}

fn tile_of(rt: &Rt, uri: &str) -> Option<[f32; 4]> {
    let id = rt
        .state
        .lib
        .library
        .photos_placed_or_held()
        .iter()
        .find(|p| p.uri == uri)?
        .id;
    let key = ThumbKey::Library(id).cell_key();
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
        .map(|e| e.rect)
}

#[test]
fn a_large_import_shows_its_first_piece_at_once_and_says_it_was_imported_when_all_is_read() {
    let media = phone();
    let many: Vec<String> = (0..70).map(|i| format!("fake:n{i}")).collect();
    media
        .items
        .lock()
        .unwrap()
        .extend(many.iter().enumerate().map(|(i, uri)| {
            (
                item(uri, &format!("n{i}.png"), "Many", 1000 - i as i64),
                png(8, 6, i as u8),
            )
        }));
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);

    media.hold(&["fake:n65"]);
    pick_and_import(&mut rt, &many);
    let (first_piece, rest) = many.split_at(crate::library::PHOTOS_PLACED_TOGETHER);
    let held = |rt: &Rt, uris: &[String]| {
        uris.iter()
            .map(|u| rt.state.lib.library.is_held(photo_id(&rt.state, u)))
            .collect::<Vec<_>>()
    };
    wait_for(&mut rt, "the first piece placed", |rt| {
        !media.held.lock().unwrap().is_empty() && held(rt, first_piece).iter().all(|h| !h)
    });
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        assert!(
            held(&rt, rest).iter().all(|h| *h),
            "the rest waits for its headers"
        );
        assert!(rest.iter().all(|u| tile_of(&rt, u).is_none()));
    }
    assert!(
        !toast_text(&rt.state).contains("70"),
        "{}",
        toast_text(&rt.state)
    );

    media.release();
    let toasts = wait_with_toasts(&mut rt, "the import placed", |rt| {
        !rt.state.lib.library.holds_any()
    });
    let ids: Vec<PhotoId> = many.iter().map(|u| photo_id(&rt.state, u)).collect();
    assert!(
        ids.iter().all(|id| aspect(&rt, *id).is_some()),
        "every shape was read first"
    );
    assert_eq!(
        toasts.last().map(String::as_str),
        Some("Imported 70 photos")
    );
}

#[test]
fn a_small_import_made_during_a_large_one_is_placed_after_at_most_the_job_already_running() {
    let per_job = crate::library::PHOTOS_PLACED_TOGETHER;
    let (media, uris) = numbered_photos(4 * per_job + 2);
    let (large, small) = uris.split_at(4 * per_job);
    let mut rt = app_on(media.clone(), None);
    media.hold(&[large[0].as_str()]);
    pick_and_import(&mut rt, large);
    wait_for(&mut rt, "the first job running", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    pick_and_import(&mut rt, small);
    media.release();
    let placed = |rt: &Rt, uris: &[String]| {
        uris.iter()
            .filter(|u| !rt.state.lib.library.is_held(photo_id(&rt.state, u)))
            .count()
    };
    wait_for(&mut rt, "the small import placed", |rt| {
        placed(rt, small) == small.len()
    });
    assert!(
        placed(&rt, large) <= 2 * per_job - small.len(),
        "{} of the large import were placed first",
        placed(&rt, large)
    );
}

#[test]
fn unreadable_headers_and_failed_reads_still_show_the_photos() {
    let media = phone();
    media.items.lock().unwrap().extend([
        (
            item("fake:bad", "bad.jpg", "Broken", 5),
            b"not an image".to_vec(),
        ),
        (item("fake:boom", "boom.png", "Broken", 4), png(30, 20, 7)),
    ]);
    let mut rt = app_on(media.clone(), None);
    pick_and_import(&mut rt, &["fake:bad".into(), "fake:c".into()]);
    let toasts = wait_with_toasts(&mut rt, "an unreadable photo shown", |rt| {
        tile_of(rt, "fake:bad").is_some() && tile_of(rt, "fake:c").is_some()
    });
    assert!(
        toasts.iter().any(|t| t == "Imported 2 photos"),
        "{toasts:?}"
    );

    media.panics.lock().unwrap().insert("fake:boom".into());
    pick_and_import(&mut rt, &["fake:boom".into(), "fake:d".into()]);
    wait_for(&mut rt, "a failed read's photos shown", |rt| {
        tile_of(rt, "fake:boom").is_some() && tile_of(rt, "fake:d").is_some()
    });
}

#[test]
fn gpu_loss_skips_the_running_tool_until_retry() {
    use prism_core::Skip;
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let photo = rt.state.lib.editing.expect("editing");
    rt.update(|s, _| crate::add_tool(s, &prism_core::ToolId::new("bitmvk.grain")));
    let at = rt
        .state
        .open_committed_tool()
        .expect("the grain tool is open");
    rt.update(|s, _| {
        crate::set_param(
            s,
            at,
            prism_core::param_path!("amount"),
            60.0,
            Progress::Completed,
        )
    });
    settle(&mut rt, "rendered", |s| s.has_preview && idle(s));
    let source = rt.state.session.doc.rec().unwrap().source().id.clone();
    rt.update(|s, _| {
        s.engine
            .get()
            .unwrap()
            .debug_hang(vec![prism_core::GpuSuspect {
                source: source.clone(),
                at,
                tool: prism_core::ToolId::new("bitmvk.grain"),
            }]);
        s.engine_lost();
    });
    assert!(
        toast_text(&rt.state).contains("while Grain ran"),
        "{}",
        toast_text(&rt.state)
    );
    settle(&mut rt, "reopened", |s| {
        s.lib.editing == Some(photo) && s.has_preview && idle(s)
    });
    let skipped = |rt: &Rt| {
        let s = &rt.state;
        s.engine
            .get()
            .unwrap()
            .skipped(s.session.doc.rec().unwrap())
    };
    assert_eq!(
        skipped(&rt).iter().map(|k| k.why).collect::<Vec<_>>(),
        [Skip::GpuLost]
    );
    assert!(
        rt.state.session.doc.rec().unwrap().find(at).is_some(),
        "the instance stays"
    );
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "missing-dialog"), "the notice with Retry");
    tap(&mut rt, "missing-retry");
    settle(&mut rt, "rendered", |s| s.has_preview && idle(s));
    assert!(skipped(&rt).is_empty());
    assert!(!has(&rt, "missing-dialog"));
}

fn desk_on(media: Arc<FakeMedia>) -> Rt {
    let mut rt = app_on(media, None);
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1400.0, 900.0), 1.0);
    rt.frame(0.0);
    rt
}

fn desk_shown(rt: &Rt) -> Vec<String> {
    crate::library_ui::desk::shown(&rt.state)
        .ids()
        .into_iter()
        .map(|id| rt.state.lib.library.get(id).unwrap().name.clone())
        .collect()
}

fn holding(rt: &mut Rt, mods: rune::Mods) {
    rt.physical_input(rune::PhysicalInput::Modifiers(mods));
}

#[test]
fn a_desktop_library_opens_a_folder_and_reads_its_photos_where_they_are() {
    let root = temp_dir("desk-folder").join("Trip");
    std::fs::create_dir_all(root.join("Day 2")).unwrap();
    std::fs::write(root.join("a.png"), png(160, 100, 40)).unwrap();
    std::fs::write(root.join("Day 2").join("b.png"), png(100, 160, 90)).unwrap();
    std::fs::write(root.join("notes.txt"), b"not a photo").unwrap();
    let mut rt = desk_on(phone());
    assert!(
        has(&rt, crate::library_ui::keys::DESK_LIB_EMPTY),
        "{:?}",
        desk_shown(&rt)
    );
    assert!(has(&rt, "desk-lib-open-folder") && has(&rt, "desk-lib-open-files"));

    let r = root.clone();
    rt.update(move |s, _| crate::library_ui::desk::scan::link_folder(s, r));
    settle(&mut rt, "folder read and placed", |s| {
        s.lib.library.photos_placed_or_held().len() == 2 && !s.lib.library.holds_any()
    });
    rt.frame(1.0 / 60.0);
    let mut uris = library_uris(&rt.state);
    uris.sort();
    let at = |p: std::path::PathBuf| p.to_string_lossy().into_owned();
    assert_eq!(
        uris,
        [at(root.join("Day 2").join("b.png")), at(root.join("a.png"))],
        "read in place, not copied"
    );
    assert_eq!(
        rt.state.app_data.linked_folders(),
        [at(root.clone())],
        "the folder is remembered"
    );
    let (trip, day_2) = (
        folder_row_key(&at(root.clone())),
        folder_row_key(&at(root.join("Day 2"))),
    );
    assert!(has(&rt, &trip) && has(&rt, &day_2));
    assert_eq!(
        desk_shown(&rt).len(),
        2,
        "the folder holds its subfolder's photos"
    );
    tap(&mut rt, &day_2);
    assert_eq!(desk_shown(&rt), ["b.png"]);
    tap(&mut rt, "desk-lib-all");
    assert_eq!(desk_shown(&rt).len(), 2);
}

fn set_mode(path: &std::path::Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn a_folder_that_cannot_be_read_says_so_and_a_locked_subfolder_keeps_the_rest_of_it() {
    let root = temp_dir("desk-locked-folder").join("Trip");
    let locked = root.join("Locked");
    std::fs::create_dir_all(&locked).unwrap();
    std::fs::write(root.join("a.png"), png(160, 100, 40)).unwrap();
    std::fs::write(locked.join("b.png"), png(100, 160, 90)).unwrap();
    let mut rt = desk_on(phone());
    let link = |rt: &mut Rt| {
        let folder = root.clone();
        rt.update(move |s, _| crate::library_ui::desk::scan::link_folder(s, folder));
        settle(rt, "folder read", |s| {
            idle(s) && !s.lib.desk.in_flight() && !s.lib.library.holds_any()
        });
        rt.frame(1.0 / 60.0);
    };
    set_mode(&locked, 0o000);
    link(&mut rt);
    assert_eq!(desk_shown(&rt), ["a.png"]);

    set_mode(&root, 0o000);
    link(&mut rt);
    let said = toast_text(&rt.state).to_string();
    set_mode(&root, 0o755);
    set_mode(&locked, 0o755);
    let could_not = format!("Can't read {}: ", root.display());
    assert!(said.starts_with(&could_not), "{said}");
}

#[test]
fn a_photo_added_on_the_desk_is_held_out_of_the_grid_until_its_aspect_is_read() {
    let media = phone();
    let mut rt = desk_on(media.clone());
    let paths = |uris: [&str; 2]| uris.map(std::path::PathBuf::from).to_vec();
    let placed = paths(["fake:c", "fake:d"]);
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &placed));
    settle(&mut rt, "the first photos placed", |s| {
        !s.lib.library.holds_any()
    });
    media.hold(&["fake:a", "fake:b"]);
    let held = paths(["fake:a", "fake:b"]);
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &held));
    rt.frame(1.0 / 60.0);
    let a = photo_id(&rt.state, "fake:a");
    assert!(
        rt.state.lib.library.is_held(a),
        "its aspect is still being read"
    );
    assert_eq!(
        desk_shown_ids(&rt.state).len(),
        2,
        "only the placed photos are shown"
    );
    assert!(
        !has(&rt, &ThumbKey::Library(a).cell_key()),
        "a held photo has no tile"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.update(|s, _| s.lib.desk.collection = crate::library_ui::desk::Collection::All);
    rt.frame(1.0 / 60.0);
    assert!(desk_shown_ids(&rt.state).contains(&a));
    assert!(
        has(&rt, &ThumbKey::Library(a).cell_key()),
        "placed once its aspect is read"
    );
    assert!(aspect(&rt, a).is_some_and(|x| (x - 1.6).abs() < 0.01));
}

fn shows_text(rt: &Rt, said: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.text.as_deref() == Some(said) && !e.exiting)
}

fn numbered_photos(n: usize) -> (Arc<FakeMedia>, Vec<String>) {
    let uris: Vec<String> = (0..n).map(|i| format!("fake:p{i:03}")).collect();
    let items = uris
        .iter()
        .map(|u| {
            (
                item(u, &format!("{}.png", &u[5..]), "Camera", 0),
                png(16, 10, 1),
            )
        })
        .collect();
    (FakeMedia::with(items), uris)
}

#[test]
fn a_large_import_on_the_desk_shows_its_first_piece_when_the_first_job_lands() {
    let (media, uris) = numbered_photos(crate::library::PHOTOS_PLACED_TOGETHER + 1);
    let mut rt = desk_on(media.clone());
    media.hold(&[uris.last().unwrap().as_str()]);
    let paths: Vec<std::path::PathBuf> = uris.iter().map(std::path::PathBuf::from).collect();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "the first piece placed", |s| {
        s.lib.library.placed().count() == crate::library::PHOTOS_PLACED_TOGETHER
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        desk_shown_ids(&rt.state).len(),
        crate::library::PHOTOS_PLACED_TOGETHER,
        "the first piece is shown"
    );
    assert_eq!(
        text_of(&rt, "desk-lib-reading"),
        "Reading 1 photo…",
        "the rest is said to be read"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "desk-lib-reading"));
}

#[test]
fn the_empty_state_of_a_folder_whose_photos_are_all_held_says_they_are_being_read() {
    let sep = std::path::MAIN_SEPARATOR;
    let folder = "fake:Trip".to_string();
    let uris = [format!("{folder}{sep}a"), format!("{folder}{sep}b")];
    let media = FakeMedia::with(
        uris.iter()
            .map(|u| (item(u, "a.png", "Camera", 0), png(16, 10, 1)))
            .collect(),
    );
    let mut rt = desk_on(media.clone());
    media.hold(&[uris[0].as_str(), uris[1].as_str()]);
    let found: Vec<(String, String)> = uris.iter().map(|u| (u.clone(), "a.png".into())).collect();
    rt.update(move |s, _| {
        s.app_data.set_linked_folders(std::slice::from_ref(&folder));
        s.lib.desk.collection = crate::library_ui::desk::Collection::Folder(folder);
        s.lib
            .library
            .import(&found, 0, crate::library::OncePlaced::Nothing);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::library_ui::keys::DESK_LIB_EMPTY));
    assert_eq!(text_of(&rt, "desk-lib-reading"), "Reading 2 photos…");
    assert!(!shows_text(
        &rt,
        "Nothing here matches. Try another collection, chip or search."
    ));
    assert!(
        shows_text(&rt, "0 +2"),
        "the folder counts what is being read"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, "desk-lib-reading") && shows_text(&rt, "2"));
}

#[test]
fn two_linked_folders_with_one_name_each_have_their_own_row() {
    let sep = std::path::MAIN_SEPARATOR;
    let folders = [format!("fake:Home{sep}Trip"), format!("fake:Work{sep}Trip")];
    let photos = folders.clone().map(|f| format!("{f}{sep}a"));
    let media = FakeMedia::with(
        photos
            .iter()
            .map(|u| (item(u, "a.png", "Camera", 0), png(16, 10, 1)))
            .collect(),
    );
    let mut rt = desk_on(media);
    let found: Vec<(String, String)> = photos
        .iter()
        .map(|u| (u.clone(), "a.png".to_string()))
        .collect();
    let linked = folders.clone();
    rt.update(move |s, _| {
        s.app_data.set_linked_folders(&linked);
        s.lib
            .library
            .import(&found, 0, crate::library::OncePlaced::Nothing);
    });
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    let rows = folders.clone().map(|f| folder_row_key(&f));
    assert_ne!(rows[0], rows[1]);
    assert!(
        rows.iter().all(|row| has(&rt, row)),
        "both folders named Trip are listed"
    );
    tap(&mut rt, &rows[1]);
    assert_eq!(
        desk_shown(&rt).len(),
        1,
        "a row shows its own folder's photos"
    );
}

#[test]
fn a_subfolder_counts_the_photos_being_read_under_it_as_its_folder_does() {
    let sep = std::path::MAIN_SEPARATOR;
    let folder = "fake:Trip".to_string();
    let (placed, held) = (
        format!("{folder}{sep}a"),
        format!("{folder}{sep}Day 2{sep}b"),
    );
    let day_2 = folder_row_key(&format!("{folder}{sep}Day 2"));
    let media = FakeMedia::with(
        [&placed, &held]
            .map(|u| (item(u, "a.png", "Camera", 0), png(16, 10, 1)))
            .to_vec(),
    );
    let mut rt = desk_on(media.clone());
    let first = vec![(placed.clone(), "a.png".to_string())];
    rt.update(move |s, _| {
        s.app_data.set_linked_folders(std::slice::from_ref(&folder));
        s.lib
            .library
            .import(&first, 0, crate::library::OncePlaced::Nothing);
    });
    settle(&mut rt, "the first photo placed", |s| {
        !s.lib.library.holds_any()
    });
    media.hold(&[held.as_str()]);
    let later = vec![(held.clone(), "b.png".to_string())];
    rt.update(move |s, _| {
        s.lib
            .library
            .import(&later, 0, crate::library::OncePlaced::Nothing);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        shows_text(&rt, "1 +1"),
        "the folder counts what is read under it"
    );
    assert!(
        has(&rt, &day_2) && shows_text(&rt, "0 +1"),
        "and so does its subfolder"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
}

#[test]
fn an_import_starting_on_the_desk_re_justifies_nothing() {
    use crate::test_seam::Seen::DeskRowsLaidOut;
    let media = phone();
    let mut rt = desk_on(media.clone());
    let paths: Vec<std::path::PathBuf> =
        ["fake:a", "fake:b"].map(std::path::PathBuf::from).to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    rt.frame(1.0 / 60.0);
    let (version, rows) = (
        crate::library_ui::desk::shown(&rt.state).version(),
        walks(DeskRowsLaidOut),
    );
    media.hold(&["fake:c"]);
    let more: Vec<std::path::PathBuf> = ["fake:c", "fake:d"].map(std::path::PathBuf::from).to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &more));
    rt.frame(1.0 / 60.0);
    assert_eq!(text_of(&rt, "desk-lib-reading"), "Reading 2 photos…");
    assert_eq!(
        crate::library_ui::desk::shown(&rt.state).version(),
        version,
        "the shown list is the same one"
    );
    assert_eq!(
        walks(DeskRowsLaidOut),
        rows,
        "so nothing is justified again"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
}

#[test]
fn an_imports_originals_are_checked_once_its_photos_are_placed() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    media.hold(&["fake:c"]);
    import(&mut rt, &["fake:c", "fake:d"]);
    rt.frame(1.0 / 60.0);
    let d = photo_id(&rt.state, "fake:d");
    assert!(rt.state.lib.library.is_held(d));
    media.remove("fake:d");
    media.release();
    settle(&mut rt, "placed and checked", |s| {
        !s.lib.library.holds_any() && idle(s)
    });
    assert!(
        rt.state.lib.missing.contains(&d),
        "a photo gone by the time it was placed is found missing"
    );
}

#[test]
fn a_photo_found_gone_by_a_whole_library_check_stays_gone_though_an_older_piece_check_answers_present()
 {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    settle(&mut rt, "the empty library", idle);
    let piece = media.hold_the_answers_of_the_next_exists_calls(1);
    import(&mut rt, &["fake:c", "fake:d"]);
    wait_for(&mut rt, "the piece check under way", |_| {
        media.exists_answers_held.lock().unwrap().len() == 1
    });
    let d = photo_id(&rt.state, "fake:d");
    media.remove("fake:d");
    media.resumes.fetch_add(1, Ordering::SeqCst);
    for _ in 0..3 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    media.release_one(&piece[0]);
    settle(&mut rt, "both checks answered", idle);
    assert!(
        rt.state.lib.missing.contains(&d),
        "the newer whole-library answer says the photo is gone"
    );
}

#[test]
fn placing_a_piece_of_a_large_import_checks_the_originals_of_that_piece_only() {
    let per_piece = crate::library::PHOTOS_PLACED_TOGETHER;
    let already = 10;
    let (media, uris) = numbered_photos(already + per_piece + 1);
    let mut rt = app_on(media.clone(), None);
    pick_and_import(&mut rt, &uris[..already]);
    settle(&mut rt, "the library of ten", idle);
    let asked = || media.asked_whether_they_exist.load(Ordering::SeqCst);
    let before = asked();
    media.hold(&[uris.last().unwrap().as_str()]);
    pick_and_import(&mut rt, &uris[already..]);
    wait_for(&mut rt, "the first piece checked", |_| {
        asked() >= before + per_piece as u64
    });
    for _ in 0..10 {
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
    }
    assert_eq!(rt.state.lib.library.placed().count(), already + per_piece);
    assert_eq!(
        asked() - before,
        per_piece as u64,
        "only the piece placed is checked"
    );
    media.release();
}

#[test]
fn a_first_import_on_the_phone_says_its_photos_are_being_read() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    media.hold(&["fake:a"]);
    import(&mut rt, &["fake:a", "fake:c"]);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.lib.library.holds_any());
    assert_eq!(
        text_of(&rt, crate::library_ui::keys::LIBRARY_READING),
        "Reading 2 photos…"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, crate::library_ui::keys::LIBRARY_READING));
}

#[test]
fn the_reading_line_on_the_phone_is_drawn_over_the_grid_and_moves_nothing() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    rt.frame(1.0 / 60.0);
    let grid = rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL);
    media.hold(&["fake:c"]);
    import(&mut rt, &["fake:c", "fake:d"]);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, crate::library_ui::keys::LIBRARY_READING));
    assert_eq!(
        rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL),
        grid,
        "the grid keeps its viewport while photos are read"
    );
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    assert!(!has(&rt, crate::library_ui::keys::LIBRARY_READING));
    assert_eq!(rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL), grid);
}

#[test]
fn photos_placed_while_the_phone_library_is_at_its_top_are_what_the_reader_sees() {
    let (media, uris) = numbered_photos(60);
    let (older, newer) = uris.split_at(58);
    let mut rt = app_on(media.clone(), None);
    pick_and_import(&mut rt, older);
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    rt.frame(1.0 / 60.0);
    let top = rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL)[1];
    let last = tile_of(&rt, older.last().unwrap()).map(|r| r[1] + r[3]);
    assert!(
        last.is_none_or(
            |bottom| bottom > rect_of(&rt, crate::library_ui::keys::LIBRARY_SCROLL)[3] + top
        ),
        "the grid scrolls"
    );
    pick_and_import(&mut rt, newer);
    settle(&mut rt, "the newer photos placed", |s| {
        !s.lib.library.holds_any() && idle(s)
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let newest = tile_of(&rt, &newer[0]).expect("the newest photo has a tile");
    assert!(
        newest[1] >= top - 0.5,
        "the newest photo is in view: {newest:?} under {top}"
    );
}

#[test]
fn select_all_while_an_import_is_held_selects_none_of_it() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    media.hold(&["fake:c"]);
    import(&mut rt, &["fake:c", "fake:d"]);
    rt.frame(1.0 / 60.0);
    tap(&mut rt, "library-select");
    tap(&mut rt, "library-select-all");
    let placed = [photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:b")];
    assert_eq!(rt.state.lib.selection.len(), 2, "only what the grid shows");
    assert!(placed.iter().all(|&id| rt.state.lib.selection.contains(id)));
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
}

#[test]
fn files_opened_on_the_desk_are_selected_and_focused_when_they_appear() {
    let media = phone();
    let mut rt = desk_on(media.clone());
    media.hold(&["fake:a"]);
    let paths: Vec<std::path::PathBuf> =
        ["fake:a", "fake:c"].map(std::path::PathBuf::from).to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.lib.selection.is_empty(),
        "nothing invisible is selected"
    );
    assert_eq!(rt.state.lib.desk.focus, None, "nor focused");
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    let opened = [photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c")];
    assert_eq!(rt.state.lib.selection.ids(), opened);
    assert_eq!(rt.state.lib.desk.focus, Some(opened[0]));
}

#[test]
fn opened_files_whose_placement_finishes_after_the_user_selected_another_photo_leave_that_selection_alone()
 {
    let media = phone();
    let mut rt = desk_on(media.clone());
    let paths = |uris: [&str; 2]| uris.map(std::path::PathBuf::from).to_vec();
    let first = paths(["fake:c", "fake:d"]);
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &first));
    settle(&mut rt, "the first files placed", |s| {
        !s.lib.library.holds_any()
    });
    media.hold(&["fake:a"]);
    let later = paths(["fake:a", "fake:b"]);
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &later));
    rt.frame(1.0 / 60.0);
    let c = photo_id(&rt.state, "fake:c");
    tap(&mut rt, "desk-lib-all");
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    tap(&mut rt, "desk-lib-opened");
    media.release();
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.lib.selection.ids(),
        [c],
        "what the user selected meanwhile stays selected"
    );
    assert_ne!(
        rt.state.lib.desk.focus,
        Some(photo_id(&rt.state, "fake:a")),
        "nor is the focus moved"
    );
}

#[test]
fn a_photo_leaves_recent_in_the_hour_after_its_168th_and_recent_is_kept_within_an_hour() {
    use crate::test_seam::Seen::{DeskCountsComputed, LibraryShownComputed};
    const HOUR: i64 = 3_600;
    let added_in = 480_000;
    let added = added_in * HOUR + HOUR / 2;
    crate::test_seam::set_wall_clock_secs(added);
    let mut rt = desk_on(phone());
    let paths: Vec<std::path::PathBuf> =
        ["fake:a", "fake:c"].map(std::path::PathBuf::from).to_vec();
    rt.update(move |s, _| {
        crate::library_ui::desk::scan::opened_files(s, &paths);
        s.lib.desk.collection = crate::library_ui::desk::Collection::Recent;
    });
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    crate::test_seam::set_wall_clock_secs(added + HOUR / 4);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        desk_shown_ids(&rt.state).len(),
        2,
        "added this hour is recent"
    );
    let at = |rt: &mut Rt, secs: i64| {
        crate::test_seam::set_wall_clock_secs(secs);
        rt.update(|_, _| {});
        rt.frame(1.0 / 60.0);
        desk_shown_ids(&rt.state).len()
    };
    let before = (walks(LibraryShownComputed), walks(DeskCountsComputed));
    at(&mut rt, added + HOUR / 2 - 1);
    assert_eq!(
        (walks(LibraryShownComputed), walks(DeskCountsComputed)),
        before,
        "the same hour is kept"
    );
    assert_eq!(
        at(&mut rt, (added_in + 168) * HOUR + HOUR - 1),
        2,
        "still recent through its 168th hour"
    );
    assert_eq!(
        at(&mut rt, (added_in + 169) * HOUR),
        0,
        "gone in the hour after it"
    );
    assert!(
        walks(DeskCountsComputed) > before.1,
        "the counts are recomputed for the new hour"
    );
    assert!(has(&rt, crate::library_ui::keys::DESK_LIB_EMPTY));
}

fn desk_shown_ids(s: &State) -> Vec<PhotoId> {
    crate::library_ui::desk::shown(s).ids()
}

fn walks(what: crate::test_seam::Seen) -> usize {
    crate::test_seam::count(what)
}

#[test]
fn a_second_desk_library_frame_with_nothing_changed_walks_no_photos_and_lays_out_nothing() {
    use crate::test_seam::Seen::{DeskCountsComputed, DeskRowsLaidOut, LibraryShownComputed};
    let mut rt = desk_on(phone());
    let paths: Vec<std::path::PathBuf> = ["fake:a", "fake:b", "fake:c"]
        .map(std::path::PathBuf::from)
        .to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    rt.frame(1.0 / 60.0);
    let before = (
        walks(LibraryShownComputed),
        walks(DeskCountsComputed),
        walks(DeskRowsLaidOut),
    );
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(
        (
            walks(LibraryShownComputed),
            walks(DeskCountsComputed),
            walks(DeskRowsLaidOut)
        ),
        before,
        "the view read what was kept"
    );
    rt.set_viewport((1200.0, 900.0), 1.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(
        walks(DeskRowsLaidOut) > before.2,
        "a new width is a new layout"
    );
    assert_eq!(
        walks(LibraryShownComputed),
        before.0,
        "of the same shown list"
    );
    tap(&mut rt, "desk-lib-chip-raw");
    assert_eq!(
        walks(LibraryShownComputed),
        before.0 + 1,
        "a new filter is one walk"
    );
    assert_eq!(
        walks(DeskCountsComputed),
        before.1,
        "the counts do not depend on the chip"
    );
    assert!(
        desk_shown(&rt).is_empty(),
        "none of the opened files is raw"
    );
}

const PHOTOS_TAKING_MANY_ROUNDS_OF_METADATA_JOBS: usize = 500;

fn read_all_metadata_while_the_clock_stands_still(rt: &mut Rt) {
    for _ in 0..3000 {
        rt.frame(0.0);
        if !rt.state.lib.library.has_meta_to_read() && idle(&rt.state) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    panic!("the metadata is still being read");
}

#[test]
fn capture_details_that_could_not_be_read_are_read_again_later() {
    let dir = temp_dir("meta-unreadable");
    let path = dir.join("a.dng");
    let camera_model: &[u8] =
        b"Exif\0\0MM\0\x2a\0\0\0\x08\0\x01\x01\x10\0\x02\0\0\0\x04Cam\0\0\0\0\0";
    std::fs::write(&path, camera_model).unwrap();
    set_mode(&path, 0o000);
    let mut rt = desk_on(phone());
    let paths = [path.clone(), dir.join("another.dng")];
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    read_all_metadata_while_the_clock_stands_still(&mut rt);
    let id = photo_id(&rt.state, &path.to_string_lossy());

    set_mode(&path, 0o644);
    rt.update(|s, _| s.lib.library.read_all_meta_again());
    read_all_metadata_while_the_clock_stands_still(&mut rt);
    let camera = |rt: &Rt| rt.state.lib.library.get(id)?.meta.as_ref()?.camera();
    assert_eq!(camera(&rt).as_deref(), Some("Cam"));

    std::fs::remove_file(&path).unwrap();
    rt.update(|s, _| s.lib.library.read_all_meta_again());
    read_all_metadata_while_the_clock_stands_still(&mut rt);
    assert_eq!(
        camera(&rt).as_deref(),
        Some("Cam"),
        "a photo whose folder is away keeps what was read"
    );
}

#[test]
fn metadata_read_from_disk_is_applied_in_batches_and_unchanged_metadata_redraws_nothing() {
    use crate::test_seam::Seen::{DeskCountsComputed, ViewBuilt};
    let dir = temp_dir("meta-batches");
    let found: Vec<(String, String)> = (0..PHOTOS_TAKING_MANY_ROUNDS_OF_METADATA_JOBS)
        .map(|i| {
            let path = dir.join(format!("{i}.dng"));
            std::fs::write(&path, b"x").unwrap();
            (path.to_string_lossy().into_owned(), format!("{i}.dng"))
        })
        .collect();
    let mut rt = desk_on(phone());
    settle(&mut rt, "quiet", idle);
    let counted = walks(DeskCountsComputed);
    rt.update(move |s, _| {
        let ids = s
            .lib
            .library
            .import(&found, 1, crate::library::OncePlaced::Nothing);
        let placed: Vec<(PhotoId, Option<f32>)> =
            ids.into_iter().map(|id| (id, Some(1.5))).collect();
        assert!(s.lib.library.place_with_aspects_read(&placed));
    });
    read_all_metadata_while_the_clock_stands_still(&mut rt);
    let every_placed_photo_has_its_metadata = rt
        .state
        .lib
        .library
        .placed()
        .all(|p| rt.state.lib.library.meta(p.id).is_some());
    assert!(every_placed_photo_has_its_metadata);
    let recounts = walks(DeskCountsComputed) - counted;
    assert!(
        recounts <= 3,
        "the placing, the first batch and the rest: {recounts} counts"
    );
    let built = walks(ViewBuilt);
    rt.update(|s, _| s.lib.library.read_all_meta_again());
    read_all_metadata_while_the_clock_stands_still(&mut rt);
    let rebuilt = walks(ViewBuilt) - built;
    assert!(rebuilt <= 1, "only the update itself: {rebuilt} builds");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_metadata_change_that_does_not_move_a_photo_re_justifies_nothing() {
    use crate::test_seam::Seen::{DeskRowsLaidOut, LibraryShownComputed};
    let mut rt = desk_on(phone());
    let paths: Vec<std::path::PathBuf> = ["fake:a", "fake:b", "fake:c"]
        .map(std::path::PathBuf::from)
        .to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    rt.frame(1.0 / 60.0);
    let version = crate::library_ui::desk::shown(&rt.state).version();
    let before = (walks(LibraryShownComputed), walks(DeskRowsLaidOut));
    let a = photo_id(&rt.state, "fake:a");
    rt.update(move |s, _| {
        let mut meta = s.lib.library.meta(a).cloned().unwrap_or_default();
        meta.bytes += 1;
        s.lib.library.set_meta(a, meta);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        walks(LibraryShownComputed),
        before.0 + 1,
        "the change is looked at"
    );
    assert_eq!(
        crate::library_ui::desk::shown(&rt.state).version(),
        version,
        "the list is the same one"
    );
    assert_eq!(
        walks(DeskRowsLaidOut),
        before.1,
        "so nothing is justified again"
    );
}

fn land_aspect_jobs_while_the_clock_stands_still(rt: &mut Rt) {
    for _ in 0..3000 {
        if rt
            .state
            .lib
            .library
            .held_with_aspect_unread()
            .next()
            .is_none()
        {
            return;
        }
        crate::app_tests::frame_and_let_jobs_land(rt, 0.0);
    }
    panic!("the aspect jobs never landed");
}

#[test]
fn aspects_read_in_several_jobs_rewrite_the_library_once_per_aspect_commit_interval() {
    use crate::test_seam::Seen::LibrarySaveQueued;
    let dir = temp_dir("aspect-saves");
    let (media, uris) = numbered_photos(2 * crate::library::PHOTOS_PLACED_TOGETHER + 1);
    let mut rt = app_on(media.clone(), Some(&dir));
    media.hold(&[uris[0].as_str()]);
    pick_and_import(&mut rt, &uris);
    let before = walks(LibrarySaveQueued);
    media.release();
    land_aspect_jobs_while_the_clock_stands_still(&mut rt);
    assert_eq!(
        walks(LibrarySaveQueued),
        before + 1,
        "three jobs, one rewrite"
    );
    settle(&mut rt, "the rest saved", idle);
    assert_eq!(
        walks(LibrarySaveQueued),
        before + 2,
        "the aspects read since are saved once the interval passes"
    );
    rt.state.lib.library.flush();
    let again = crate::library::Library::load(Some(&dir), &crate::jobs::AppWake::default());
    assert!(
        again
            .photos_placed_or_held()
            .iter()
            .all(|p| p.aspect.is_some()),
        "every aspect reached the disk"
    );
}

#[test]
fn pieces_read_within_the_interval_after_the_first_are_placed_together_once_it_passes() {
    let per_job = crate::library::PHOTOS_PLACED_TOGETHER;
    let (media, uris) = numbered_photos(4 * per_job);
    let mut rt = app_on(media.clone(), None);
    media.hold(&[uris[0].as_str()]);
    pick_and_import(&mut rt, &uris);
    wait_for(&mut rt, "the first job running", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    media.release();
    let placed = |rt: &Rt| rt.state.lib.library.placed().count();
    for _ in 0..3000 {
        if placed(&rt) > 0 {
            break;
        }
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 0.0);
    }
    assert_eq!(placed(&rt), per_job, "the first piece is placed at once");
    let after_the_first = rt.state.lib.library.revision();
    land_aspect_jobs_while_the_clock_stands_still(&mut rt);
    assert_eq!(
        placed(&rt),
        per_job,
        "three more jobs landed within the interval"
    );
    assert_eq!(
        rt.state.lib.library.revision(),
        after_the_first,
        "and the library did not change"
    );
    rt.frame(crate::library_ui::PIECES_PLACED_EVERY.as_secs_f64());
    assert_eq!(
        placed(&rt),
        4 * per_job,
        "once the interval passes they are placed together"
    );
    let once_placed = rt.state.lib.library.revision();
    assert_ne!(once_placed, after_the_first);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.lib.library.revision(),
        once_placed,
        "in one change"
    );
}

#[test]
fn a_desk_row_is_keyed_by_its_height_so_a_new_width_measures_it_again() {
    let mut rt = desk_on(phone());
    let paths: Vec<std::path::PathBuf> = ["fake:a", "fake:b", "fake:c"]
        .map(std::path::PathBuf::from)
        .to_vec();
    rt.update(move |s, _| crate::library_ui::desk::scan::opened_files(s, &paths));
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any() && idle(s));
    rt.frame(1.0 / 60.0);
    let row_keys = |rt: &Rt| -> Vec<String> {
        rt.elements()
            .into_iter()
            .filter_map(|e| e.key.filter(|k| k.starts_with("desk-lib-row-")))
            .collect()
    };
    let before = row_keys(&rt);
    assert!(!before.is_empty());
    rt.set_viewport((900.0, 900.0), 1.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let after = row_keys(&rt);
    assert!(!after.is_empty());
    assert!(
        after.iter().all(|k| !before.contains(k)),
        "{before:?} → {after:?}"
    );
}

#[test]
fn whether_the_library_uses_media_is_kept_while_the_access_banner_shows() {
    use crate::test_seam::Seen::LibraryMediaUseComputed;
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    media.set_access(Access::None);
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, crate::library_ui::keys::LIBRARY_NO_ACCESS),
        "the banner shows"
    );
    let before = walks(LibraryMediaUseComputed);
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(
        walks(LibraryMediaUseComputed),
        before,
        "a frame with the photos unchanged walks none of them"
    );
    let a = photo_id(&rt.state, "fake:a");
    rt.update(move |s, _| s.lib.library.remove(a));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        walks(LibraryMediaUseComputed),
        before + 1,
        "a change to the photos is one walk"
    );
}

#[test]
fn a_second_phone_library_frame_with_nothing_changed_walks_no_photos_and_lays_out_nothing() {
    use crate::test_seam::Seen::{LibraryShownComputed, PhoneBandsLaidOut};
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    rt.frame(1.0 / 60.0);
    let before = (walks(LibraryShownComputed), walks(PhoneBandsLaidOut));
    rt.update(|_, _| {});
    rt.frame(1.0 / 60.0);
    assert_eq!(
        (walks(LibraryShownComputed), walks(PhoneBandsLaidOut)),
        before,
        "the view read what was kept"
    );
    let a = photo_id(&rt.state, "fake:a");
    rt.update(move |s, _| s.lib.library.remove(a));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        (walks(LibraryShownComputed), walks(PhoneBandsLaidOut)),
        (before.0 + 1, before.1 + 1),
        "a change to the photos is one walk and one layout"
    );
}

#[test]
fn opening_the_library_on_a_wider_phone_lays_it_out_once() {
    use crate::test_seam::Seen::PhoneBandsLaidOut;
    let dir = temp_dir("lays-out-once");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    drop(rt);
    let before = walks(PhoneBandsLaidOut);
    let mut rt = app_sized(media, Some(&dir), (412.0, 915.0), 3.0);
    settle(&mut rt, "reopened", idle);
    rt.frame(1.0 / 60.0);
    assert_eq!(walks(PhoneBandsLaidOut), before + 1);
}

#[test]
fn desktop_library_clicks_select_like_a_file_browser_and_enter_edits() {
    let mut rt = desk_on(phone());
    let paths: Vec<std::path::PathBuf> = ["fake:a", "fake:b", "fake:c", "fake:d"]
        .iter()
        .map(std::path::PathBuf::from)
        .collect();
    rt.update(move |s, _| {
        s.lib.library.import(
            &[("fake:b".into(), "b.dng".into())],
            0,
            crate::library::OncePlaced::Nothing,
        );
        crate::library_ui::desk::scan::opened_files(s, &paths);
    });
    settle(&mut rt, "placed", |s| !s.lib.library.holds_any());
    assert_eq!(
        rt.state.lib.selection.len(),
        4,
        "the opened files come selected"
    );
    assert!(has(&rt, "desk-lib-opened"));
    assert!(has(&rt, crate::library_ui::keys::DESK_LIB_SELECTION_BAR));
    let paste = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("desk-lib-sel-paste"))
        .expect("the paste button");
    assert_eq!(
        paste.opacity,
        crate::UNAVAILABLE_OPACITY,
        "with no edits copied, paste has the one unavailable look"
    );

    let order = crate::library_ui::desk::shown(&rt.state).ids();
    tap(&mut rt, &ThumbKey::Library(order[0]).cell_key());
    assert_eq!(
        rt.state.lib.selection.ids(),
        [order[0]],
        "a click selects one"
    );
    assert!(!has(&rt, crate::library_ui::keys::DESK_LIB_SELECTION_BAR));
    assert_eq!(
        text_of(&rt, crate::library_ui::keys::DESK_LIB_INFO_NAME),
        rt.state.lib.library.get(order[0]).unwrap().name
    );

    holding(
        &mut rt,
        rune::Mods {
            shift: true,
            ..Default::default()
        },
    );
    tap(&mut rt, &ThumbKey::Library(order[2]).cell_key());
    assert_eq!(
        rt.state.lib.selection.len(),
        3,
        "shift-click selects the range"
    );
    holding(
        &mut rt,
        rune::Mods {
            ctrl: true,
            ..Default::default()
        },
    );
    tap(&mut rt, &ThumbKey::Library(order[1]).cell_key());
    assert_eq!(rt.state.lib.selection.len(), 2, "ctrl-click takes one out");
    holding(&mut rt, rune::Mods::default());

    tap(&mut rt, "desk-lib-chip-raw");
    assert_eq!(desk_shown(&rt), ["b.dng"], "the RAW chip keeps raw files");
    tap(&mut rt, "desk-lib-chip-all");
    rt.update(|s, _| s.lib.desk.query = rune::TextEdit::new("FAKE:C"));
    rt.frame(1.0 / 60.0);
    assert_eq!(desk_shown(&rt), ["fake:c"], "search ignores case");
    rt.update(|s, _| s.lib.desk.query = rune::TextEdit::default());

    tap(&mut rt, &ThumbKey::Library(order[0]).cell_key());
    rt.key(KeyEvent::from(Key::Enter));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.lib.screen(),
        Screen::Editor,
        "Enter edits the photo"
    );
}

fn closing_saves_what_the_overlay_gesture_drew(gesture: impl FnOnce(&mut Rt)) {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a"]);
    let id = photo_id(&rt.state, "fake:a");
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    gesture(&mut rt);
    let drawn = rt.state.session.doc.rec().cloned().expect("an open photo");
    rt.update(|s, _| crate::library_ui::show_library(s));
    settle(&mut rt, "saved", idle);
    assert_eq!(saved(&rt, id), Some(drawn));
}

#[test]
fn an_overlay_brush_stroke_is_saved_when_the_photo_closes() {
    use crate::masks::tests::{add, drag, on_photo, overlay_is_on, settled};
    closing_saves_what_the_overlay_gesture_drew(|rt| {
        add(rt, "bitmvk.mask.brush");
        settled(rt);
        assert!(overlay_is_on(&rt.state));
        let (from, to) = (on_photo(rt, [0.3, 0.3]), on_photo(rt, [0.6, 0.5]));
        drag(rt, from, to);
    });
}

#[test]
fn an_overlay_handle_drag_is_saved_when_the_photo_closes() {
    use crate::masks::tests::{add, drag, handle_at, settled, skip_placing};
    closing_saves_what_the_overlay_gesture_drew(|rt| {
        add(rt, "bitmvk.mask.radial");
        skip_placing(rt);
        settled(rt);
        assert!(crate::masks::tests::overlay_is_on(&rt.state));
        let before = rt.state.session.doc.rec().cloned();
        let from = handle_at(rt, "center");
        drag(rt, from, (from.0 + 30.0, from.1 + 20.0));
        assert_ne!(
            rt.state.session.doc.rec().cloned(),
            before,
            "the drag moved the center"
        );
    });
}

#[test]
fn switching_the_crop_view_redraws_without_queueing_a_save() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    rt.update(|s, _| crate::add_tool(s, &prism_core::ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added and saved", idle);
    let geometry = rt
        .state
        .open_committed_tool()
        .expect("the geometry tool is open");
    let (content, drawn) = (
        rt.state.session.doc.content_version(),
        rt.state.session.doc.drawn_version(),
    );
    let shown = crate::stage::crop_view(&rt.state);
    let other_tab = if shown.is_some() { "geometry" } else { "crop" };
    tap(&mut rt, &crate::tool_panel::keys::tab(geometry, other_tab));
    settle(&mut rt, "crop view", idle);
    assert_ne!(
        crate::stage::crop_view(&rt.state),
        shown,
        "the tab switched the crop view"
    );
    assert_ne!(
        rt.state.session.doc.drawn_version(),
        drawn,
        "the crop view redraws the photo"
    );
    assert_eq!(
        rt.state.session.doc.content_version(),
        content,
        "the record did not change"
    );
}

#[test]
fn an_edit_made_while_another_photo_opens_is_on_disk_once_that_photo_lands() {
    let dir = temp_dir("edit-during-open");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    rt.frame(1.0 / 60.0);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.5);
    settle(&mut rt, "the first edit saved", idle);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let a_source = crate::library_ui::source_of(&rt.state, a).unwrap();
    let tool = rt
        .state
        .open_committed_tool()
        .or(rt.state.session.doc.pending().map(|p| p.id()))
        .unwrap();
    media.hold(&["fake:c"]);
    rt.update(|s, _| crate::library_ui::open_photo(s, c));
    settle(&mut rt, "c's open waits for its original", |_| {
        !media.held.lock().unwrap().is_empty()
    });
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            param_path!("tone.exposure"),
            1.0,
            Progress::GestureStep,
        )
    });
    media.release();
    settle(&mut rt, "c lands", |s| {
        s.lib.editing == Some(c) && s.has_preview && idle(s)
    });
    rt.state.lib.library.flush();
    let on_disk = crate::library::Library::load(Some(&dir), &crate::jobs::AppWake::default())
        .store()
        .load(&a_source)
        .unwrap()
        .expect("a's record");
    let rec = on_disk.admit(rt.state.engine.get().unwrap()).unwrap();
    assert_eq!(
        rec.find(tool)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("tone.exposure")),
        Some(1.0),
        "the edit made on a while c loaded was saved before c replaced it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_puts_an_edit_inside_the_autosave_delay_a_failed_record_and_a_failed_setting_on_disk() {
    let dir = temp_dir("close-flushes");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", idle);
    let (a, b) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:b"));

    open_from_library(&mut rt, "fake:b");
    let edits = dir.join("library").join("edits");
    let _ = std::fs::remove_dir_all(&edits);
    std::fs::write(&edits, b"a file where the edits folder goes").unwrap();
    edit_exposure(&mut rt, 1.0);
    settle(&mut rt, "the failed save", |s| {
        toast_text(s).contains("Edits not saved")
    });
    let b_source = rt.state.session.doc.rec().unwrap().source().id.clone();
    let b_record = rt.state.session.doc.rec().cloned();
    leave_editor(&mut rt);

    let settings_file = dir.join("settings.json");
    std::fs::create_dir_all(&settings_file).unwrap();
    rt.update(|s, _| {
        s.settings.keep_location = !s.settings.keep_location;
        crate::settings::save(s);
    });
    settle(&mut rt, "the failed settings save", |s| {
        toast_text(s).contains("Couldn't save settings")
    });
    let kept_location = rt.state.settings.keep_location;

    std::fs::remove_file(&edits).unwrap();
    let a_key = ThumbKey::Library(a).cell_key();
    wait_for(&mut rt, &a_key, |rt| rt.find(&a_key).is_some());
    tap(&mut rt, &a_key);
    settle(&mut rt, "a opens", |s| {
        s.has_preview && s.lib.editing == Some(a)
    });
    tap(&mut rt, "tool-bitmvk.tone");
    let tool = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            param_path!("tone.exposure"),
            0.7,
            Progress::GestureStep,
        )
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.doc.history().in_gesture(),
        "the drag is still on"
    );
    let a_source = rt.state.session.doc.rec().unwrap().source().id.clone();
    let a_record = rt.state.session.doc.rec().cloned();

    std::fs::remove_dir(&settings_file).unwrap();
    assert_eq!(
        rt.state.lib.library.records_not_on_disk_yet(),
        1,
        "b's record waits for its retry"
    );
    assert_eq!(rt.request_close(), rune::CloseResponse::Close);

    let on_disk = crate::library::Library::load(Some(&dir), &crate::jobs::AppWake::default());
    let eng = rt.state.engine.cloned().unwrap();
    let saved = |photo, source| {
        let saved = on_disk
            .store_for(photo)
            .load(source)
            .unwrap()
            .expect("a record on disk");
        saved.admit(&eng).ok()
    };
    assert_eq!(
        saved(a, &a_source),
        a_record,
        "the drag step younger than the autosave delay"
    );
    assert_eq!(
        saved(b, &b_source),
        b_record,
        "the record whose save failed"
    );
    let settings = app_data::AppData::load(Some(&dir), &crate::jobs::AppWake::default()).settings();
    assert_eq!(
        settings.keep_location, kept_location,
        "the setting whose save failed"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pausing_or_stopping_the_app_puts_a_drag_step_younger_than_the_autosave_delay_on_disk() {
    type TheAppGoesAway = fn(&mut Rt);
    let lifecycle: [(&str, TheAppGoesAway); 2] = [
        ("pause", |rt| rt.window_focus(false)),
        ("stop", |rt| rt.set_live_visible(false)),
    ];
    for (event, happens) in lifecycle {
        let dir = temp_dir(&format!("{event}-flushes"));
        let mut rt = app_on(phone(), Some(&dir));
        import(&mut rt, &["fake:a", "fake:b"]);
        settle(&mut rt, "imported", idle);
        open_from_library(&mut rt, "fake:a");
        let a = photo_id(&rt.state, "fake:a");
        tap(&mut rt, "tool-bitmvk.tone");
        let tool = rt.state.session.doc.pending().unwrap().id();
        rt.update(|s, _| {
            set_param(
                s,
                tool,
                param_path!("tone.exposure"),
                0.7,
                Progress::GestureStep,
            )
        });
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.session.doc.history().in_gesture(),
            "{event}: the drag is still on"
        );
        let source = rt.state.session.doc.rec().unwrap().source().id.clone();
        let dragged = rt.state.session.doc.rec().cloned();
        let eng = rt.state.engine.cloned().unwrap();
        let on_disk = || {
            let disk = crate::library::Library::load(Some(&dir), &crate::jobs::AppWake::default());
            disk.store_for(a)
                .load(&source)
                .unwrap()
                .and_then(|saved| saved.admit(&eng).ok())
        };
        assert_ne!(
            on_disk(),
            dragged,
            "{event}: the drag step waits for the autosave delay"
        );

        happens(&mut rt);

        assert_eq!(on_disk(), dragged, "{event}: the drag step is on disk");
        let _ = std::fs::remove_dir_all(&dir);
    }
}

fn let_the_batch_and_copy_jobs_run(rt: &Rt) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    assert!(
        rt.state
            .lib
            .wait_until_the_batch_and_copy_jobs_ran(deadline),
        "the jobs never finished"
    );
}

fn on_disk(dir: &std::path::Path) -> crate::library::Library {
    crate::library::Library::load(Some(dir), &crate::jobs::AppWake::default())
}

fn record_on_disk(dir: &std::path::Path, id: PhotoId) -> bool {
    let disk = on_disk(dir);
    let Some(key) = disk
        .get(id)
        .and_then(crate::library::Library::record_of)
        .map(str::to_string)
    else {
        return false;
    };
    disk.store().load(&SourceId(key)).unwrap().is_some()
}

#[test]
fn pausing_puts_on_disk_a_batch_paste_that_finished_but_was_not_taken_yet() {
    let dir = temp_dir("pause-lands-a-paste");
    let (mut rt, [a, c, _]) = edited_library(&dir);
    copy_and_select(&mut rt, a, &[c]);
    rt.update(|s, _| {
        crate::library_ui::batch::start_batch(s, crate::library_ui::batch::BatchKind::Paste)
    });
    let_the_batch_and_copy_jobs_run(&rt);
    assert!(
        !record_on_disk(&dir, c),
        "the pasted record waits to be taken"
    );
    rt.window_focus(false);
    assert!(
        record_on_disk(&dir, c),
        "the pause took the paste and put its record on disk"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_batch_reset_changes_the_edits_at_once_and_its_thumbnails_follow() {
    let dir = temp_dir("reset-at-once");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", idle);
    let [a, c] = ["fake:a", "fake:c"].map(|u| photo_id(&rt.state, u));
    let rec = prism_core::edit::EditRecord::new(prism_core::edit::SourceRef {
        id: SourceId("any".into()),
        content_hash: 0,
    });
    for id in [a, c] {
        give_edits(&mut rt, id, &rec);
    }
    wait_for(&mut rt, "both shown", |rt| {
        [a, c].iter().all(|&id| shown_thumb(rt, id).is_some())
    });
    rt.state.lib.library.flush();
    media.hold(&["fake:a", "fake:c"]);

    long_press(&mut rt, &ThumbKey::Library(a).cell_key());
    tap(&mut rt, &ThumbKey::Library(c).cell_key());
    rt.update(|s, _| {
        crate::library_ui::batch::start_batch(s, crate::library_ui::batch::BatchKind::Reset)
    });
    assert!(rt.state.lib.batch.is_none(), "nothing is left to wait for");
    assert_eq!(toast_text(&rt.state), "Reset the edits of 2 photos");
    for id in [a, c] {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
        assert!(saved(&rt, id).is_none(), "photo {id}'s record is gone");
    }
    rt.window_focus(false);
    for id in [a, c] {
        assert!(
            !on_disk(&dir).get(id).unwrap().edited,
            "the pause put the reset on disk with no thumbnail made"
        );
        assert!(
            !rt.state.lib.library.has_thumb(id),
            "no thumbnail of the edits is left to show at the next launch"
        );
    }
    rt.window_focus(true);

    media.release();
    wait_for(&mut rt, "the new thumbnails", |rt| {
        [a, c]
            .iter()
            .all(|&id| shown_thumb(rt, id).is_some() && rt.state.lib.library.has_thumb(id))
    });
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn pausing_puts_on_disk_an_import_copy_that_finished_but_was_not_taken_yet() {
    let dir = temp_dir("pause-lands-a-copy");
    let mut rt = app_on(phone(), Some(&dir));
    rt.update(|s, _| {
        crate::library_ui::picker::copy_picked(
            s,
            vec![FileHandle::from_bytes("x.png".to_string(), png(20, 20, 3))],
        )
    });
    let_the_batch_and_copy_jobs_run(&rt);
    let copied = || {
        on_disk(&dir)
            .photos_placed_or_held()
            .iter()
            .any(|p| p.uri.starts_with("copy:"))
    };
    assert!(!copied(), "the copied photo waits to be taken");
    rt.window_focus(false);
    assert!(
        copied(),
        "the pause took the copy and the index on disk lists it"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn on_the_desktop_a_settings_choice_drops_down_under_its_row_and_a_typed_one_stays_a_dialog() {
    use crate::app_tests::{LinesUp, hangs_below};
    use crate::settings_ui::keys;
    let mut rt = desk_on(phone());
    tap(&mut rt, crate::library_ui::keys::LIBRARY_SETTINGS);
    tap(&mut rt, "settings-cat-export");
    tap(&mut rt, keys::SETTING_EXPORT_FORMAT);
    rt.frame(1.0);
    assert!(has(&rt, "settings-dialog"));
    hangs_below(
        &rt,
        "settings-dialog",
        keys::SETTING_EXPORT_FORMAT,
        LinesUp::End,
    );
    assert!(!has(&rt, "settings-dialog-scrim"), "nothing dims the page");
    assert!(
        !has(&rt, "settings-dialog-cancel"),
        "a click outside or Escape cancels"
    );
    assert!(has(&rt, &keys::list(keys::SETTING_EXPORT_FORMAT)));
    let png = format!("{}-png", keys::SETTING_EXPORT_FORMAT);
    let jpeg = format!("{}-jpg", keys::SETTING_EXPORT_FORMAT);
    assert_eq!(
        crate::app_tests::element_rect(&rt, &jpeg)[3],
        crate::dropdown::ROW_H,
        "a choice without a detail takes one compact row"
    );
    tap(&mut rt, &png);
    assert!(!has(&rt, "settings-dialog"), "picking closes it");
    assert_eq!(
        rt.state.settings.export_format,
        crate::export::FileFormat::Png
    );

    tap(&mut rt, keys::SETTING_EXPORT_FORMAT);
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"), "Escape closes it");
    assert!(has(&rt, "settings-page-export"), "and only it");

    tap(&mut rt, keys::SETTING_EXPORT_SIZE);
    rt.frame(1.0);
    assert!(
        has(&rt, "settings-dialog-scrim") && has(&rt, "settings-dialog-cancel"),
        "a choice that can take a typed size stays a dialog"
    );
}

const CLEARLY_BRIGHTER: f32 = 15.0;
const SCALE_WHOSE_TILES_ARE_SERVED_BY_THE_SMALLEST_BUCKET: f32 = 1.0;

fn app_with_small_tiles(media: Arc<FakeMedia>, dir: &std::path::Path) -> Rt {
    app_at(
        media,
        Some(dir),
        SCALE_WHOSE_TILES_ARE_SERVED_BY_THE_SMALLEST_BUCKET,
    )
}

fn thumb_brightness(rt: &Rt, id: PhotoId) -> f32 {
    let rgba = rt
        .state
        .lib_thumb_key(&ThumbKey::Library(id))
        .and_then(|pixels| pixels.with_rgba(|_, _, rgba| rgba.to_vec()))
        .expect("the tile shows a picture");
    let sum: u64 = rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| u64::from(p[0]) + u64::from(p[1]) + u64::from(p[2]))
        .sum();
    sum as f32 / (rgba.len() / 4 * 3) as f32
}

struct PasteOverDarkEdit {
    dir: std::path::PathBuf,
    media: Arc<FakeMedia>,
    rt: Rt,
    target: PhotoId,
    other_target: PhotoId,
    unedited_brightness: f32,
}

impl PasteOverDarkEdit {
    fn selected(tag: &str) -> Self {
        let dir = temp_dir(tag);
        let media = phone();
        let mut rt = app_with_small_tiles(media.clone(), &dir);
        let [source, target, other_target] = edited_library_on(&mut rt);
        let unedited_brightness = thumb_brightness(&rt, target);
        open_from_library(&mut rt, "fake:c");
        edit_exposure(&mut rt, -2.0);
        settle(&mut rt, "darkened", idle);
        leave_editor(&mut rt);
        settle(&mut rt, "left", idle);
        copy_and_select(&mut rt, source, &[target, other_target]);
        let paste = Self {
            dir,
            media,
            rt,
            target,
            other_target,
            unedited_brightness,
        };
        assert!(paste.shows_the_dark_edit(), "before the paste");
        paste
    }

    fn select_only_the_target(&mut self) {
        let other = ThumbKey::Library(self.other_target).cell_key();
        tap(&mut self.rt, &other);
    }

    fn start(&mut self) {
        self.rt.update(|s, _| {
            crate::library_ui::batch::start_batch(s, crate::library_ui::batch::BatchKind::Paste)
        });
    }

    fn wait_until_the_edits_are_saved(&mut self) {
        wait_for(&mut self.rt, "edits saved", |rt| {
            rt.state.lib.batch.is_none() && !rt.state.lib.library.writing()
        });
    }

    fn shows_the_dark_edit(&self) -> bool {
        thumb_brightness(&self.rt, self.target) < self.unedited_brightness - CLEARLY_BRIGHTER
    }

    fn assert_shows_the_pasted_edit(&self, rt: &Rt) {
        let brightness = thumb_brightness(rt, self.target);
        assert!(
            brightness > self.unedited_brightness + CLEARLY_BRIGHTER,
            "{brightness} against {} unedited",
            self.unedited_brightness
        );
    }

    fn assert_both_show_the_pasted_edit(&self, other_before: f32) {
        self.assert_shows_the_pasted_edit(&self.rt);
        let other = thumb_brightness(&self.rt, self.other_target);
        assert!(
            other > other_before + CLEARLY_BRIGHTER,
            "{other} against {other_before} before the paste"
        );
    }

    fn is_current(&self, id: PhotoId) -> bool {
        let with = self
            .rt
            .state
            .what_a_photo_opened_now_would_be_developed_with();
        self.rt.state.lib.library.has_thumb_of_the_develop(id, with)
    }
}

fn hold_at(
    at: crate::test_seam::At,
) -> (std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>) {
    let (reached, was_reached) = std::sync::mpsc::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let (reached, held) = (Mutex::new(reached), Mutex::new(held));
    crate::test_seam::on(at, move || {
        let _ = reached.lock().unwrap().send(());
        let _ = held.lock().unwrap().recv();
    });
    (was_reached, release)
}

const LONG_ENOUGH_FOR_A_HELD_JOB: std::time::Duration = std::time::Duration::from_secs(30);

#[test]
fn a_paste_saves_every_edit_first_and_shows_the_old_thumbnail_until_the_new_one_is_ready() {
    let mut paste = PasteOverDarkEdit::selected("paste-saved-first");
    let (_, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    for id in [paste.target, paste.other_target] {
        assert!(record_on_disk(&paste.dir, id));
        assert!(!paste.is_current(id));
    }
    assert!(toast_text(&paste.rt.state).starts_with("Pasted edits onto 2 photos"));
    assert!(paste.shows_the_dark_edit());
    drop(release);
    settle(&mut paste.rt, "refreshed", idle);
    paste.assert_shows_the_pasted_edit(&paste.rt);
    assert!(paste.is_current(paste.target));
    assert!(paste.is_current(paste.other_target));
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn a_paste_closed_before_its_thumbnails_were_refreshed_is_refreshed_by_the_next_run() {
    let mut paste = PasteOverDarkEdit::selected("paste-closed-early");
    let (_, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    paste.rt.window_focus(false);
    let mut next_run = app_with_small_tiles(paste.media.clone(), &paste.dir);
    let target = ThumbKey::Library(paste.target);
    wait_for(&mut next_run, "the library shows the photo", |rt| {
        thumb_size(rt, &target).is_some() && idle(&rt.state)
    });
    assert!(next_run.state.lib.library.get(paste.target).unwrap().edited);
    paste.assert_shows_the_pasted_edit(&next_run);
    let with = next_run
        .state
        .what_a_photo_opened_now_would_be_developed_with();
    assert!(
        next_run
            .state
            .lib
            .library
            .has_thumb_of_the_develop(paste.target, with),
        "closing the photo unchanged need not make it again"
    );
    drop(release);
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn a_tile_whose_pasted_thumbnail_the_quick_look_made_first_loads_it_again() {
    let mut paste = PasteOverDarkEdit::selected("paste-quick-looked");
    paste
        .rt
        .update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    paste.rt.set_viewport((1400.0, 900.0), 1.0);
    settle(&mut paste.rt, "laid out", idle);
    assert!(paste.shows_the_dark_edit(), "before the paste");
    let other_before = thumb_brightness(&paste.rt, paste.other_target);
    let (_, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    for id in [paste.target, paste.other_target] {
        quick_look_until_the_file_is_current(&mut paste, id);
    }
    drop(release);
    settle(&mut paste.rt, "refreshed", idle);
    paste.assert_both_show_the_pasted_edit(other_before);
    let _ = std::fs::remove_dir_all(&paste.dir);
}

fn quick_look_until_the_file_is_current(paste: &mut PasteOverDarkEdit, id: PhotoId) {
    let space = || KeyEvent::from(Key::Text(" ".into()));
    tap(&mut paste.rt, &ThumbKey::Library(id).cell_key());
    paste.rt.key(space());
    wait_for(&mut paste.rt, "the quick look wrote the thumbnail", |rt| {
        !rt.state.lib.library.thumb_writer(id).files_are_outdated()
    });
    paste.rt.key(space());
}

#[test]
fn a_tile_whose_pasted_thumbnail_the_editor_made_first_loads_it_again() {
    let mut paste = PasteOverDarkEdit::selected("paste-opened");
    let other_before = thumb_brightness(&paste.rt, paste.other_target);
    let (_, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    for id in [paste.target, paste.other_target] {
        tap(&mut paste.rt, &ThumbKey::Library(id).cell_key());
        wait_for(&mut paste.rt, "open", |rt| rt.state.has_preview);
        paste.rt.window_focus(false);
        paste.rt.window_focus(true);
        let with = paste
            .rt
            .state
            .what_a_photo_opened_now_would_be_developed_with();
        wait_for(&mut paste.rt, "written when the app was left", |rt| {
            rt.state.lib.library.has_thumb_of_the_develop(id, with)
        });
        leave_editor(&mut paste.rt);
    }
    drop(release);
    settle(&mut paste.rt, "refreshed", idle);
    paste.assert_both_show_the_pasted_edit(other_before);
    let _ = std::fs::remove_dir_all(&paste.dir);
}

fn told_when_reached(at: crate::test_seam::At) -> std::sync::mpsc::Receiver<()> {
    let (reached, was_reached) = std::sync::mpsc::channel();
    let reached = Mutex::new(reached);
    crate::test_seam::on(at, move || {
        let _ = reached.lock().unwrap().send(());
    });
    was_reached
}

const LONG_ENOUGH_TO_HAVE_STARTED_A_DECODE: std::time::Duration = std::time::Duration::from_secs(1);

fn open_while_a_pasted_thumbnail_is_made(
    tag: &str,
    photos_at_once: Option<usize>,
    then: impl FnOnce(&std::sync::mpsc::Receiver<()>, std::sync::mpsc::Sender<()>),
) {
    let mut paste = PasteOverDarkEdit::selected(tag);
    if let Some(photos) = photos_at_once {
        paste
            .rt
            .update(move |s, _| s.lib.set_photos_at_once(photos));
    }
    let (started, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    started
        .recv_timeout(LONG_ENOUGH_FOR_A_HELD_JOB)
        .expect("the first refresh starts");
    let decoding = told_when_reached(crate::test_seam::At::FullOpenDecodeStarting);
    tap(&mut paste.rt, &ThumbKey::Library(paste.target).cell_key());
    then(&decoding, release);
    settle(&mut paste.rt, "open and refreshed", |s| {
        s.has_preview && idle(s)
    });
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn an_open_decodes_after_the_pasted_thumbnail_being_made_where_one_photo_fits() {
    open_while_a_pasted_thumbnail_is_made("open-after-refresh", Some(1), |decoding, release| {
        assert!(
            decoding
                .recv_timeout(LONG_ENOUGH_TO_HAVE_STARTED_A_DECODE)
                .is_err(),
            "two photos were being decoded at once"
        );
        drop(release);
        decoding
            .recv_timeout(LONG_ENOUGH_FOR_A_HELD_JOB)
            .expect("the open decodes once the thumbnail is made");
    });
}

#[test]
fn an_open_does_not_wait_for_a_pasted_thumbnail_where_two_photos_fit() {
    open_while_a_pasted_thumbnail_is_made("open-beside-refresh", None, |decoding, release| {
        decoding
            .recv_timeout(LONG_ENOUGH_FOR_A_HELD_JOB)
            .expect("the open decodes beside the thumbnail");
        drop(release);
    });
}

#[test]
fn no_pasted_thumbnail_is_started_ahead_of_a_photo_waiting_to_open() {
    let mut paste = PasteOverDarkEdit::selected("open-before-refresh");
    let (_, release) = hold_at(crate::test_seam::At::PasteJobStarted);
    let refreshing = told_when_reached(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.start();
    tap(&mut paste.rt, &ThumbKey::Library(paste.target).cell_key());
    assert_eq!(paste.rt.state.lib.screen(), Screen::Library, "it waits");
    drop(release);
    wait_for(&mut paste.rt, "open", |rt| rt.state.has_preview);
    assert!(
        refreshing
            .recv_timeout(LONG_ENOUGH_TO_HAVE_STARTED_A_DECODE)
            .is_err(),
        "a thumbnail was started ahead of the open"
    );
    leave_editor(&mut paste.rt);
    settle(&mut paste.rt, "refreshed", idle);
    assert!(paste.is_current(paste.other_target));
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn a_paste_onto_pictures_saves_every_edit_without_decoding_one() {
    let mut paste = PasteOverDarkEdit::selected("paste-no-decode");
    let (_, release) = hold_at(crate::test_seam::At::FileDecodeStarting);
    paste.start();
    paste.wait_until_the_edits_are_saved();
    for id in [paste.target, paste.other_target] {
        assert!(record_on_disk(&paste.dir, id));
    }
    drop(release);
    settle(&mut paste.rt, "refreshed", idle);
    paste.assert_shows_the_pasted_edit(&paste.rt);
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn each_raw_without_a_record_is_decoded_once_and_saved_before_its_thumbnail() {
    let dir = temp_dir("paste-raws");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let media = FakeMedia::with(vec![
        (item("fake:a", "a.png", "Camera", now), png(160, 100, 40)),
        (
            item("fake:x", "x.dng", "Raw", now - 10),
            crate::app_tests::synthetic_dng(64, 48),
        ),
        (
            item("fake:y", "y.dng", "Raw", now - 20),
            crate::app_tests::synthetic_dng(80, 48),
        ),
        (
            item("fake:c", "c.png", "Camera", now - 30),
            png(100, 160, 140),
        ),
    ]);
    let mut rt = app_with_small_tiles(media, &dir);
    let uris = ["fake:a", "fake:x", "fake:y", "fake:c"];
    import(&mut rt, &uris);
    settle(&mut rt, "imported", idle);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", idle);
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let [source, x, y, picture] = uris.map(|u| photo_id(&rt.state, u));
    copy_and_select(&mut rt, source, &[x, y, picture]);
    let decodes = told_when_reached(crate::test_seam::At::FileDecodeStarting);
    let (rendering, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    rt.update(|s, _| {
        crate::library_ui::batch::start_batch(s, crate::library_ui::batch::BatchKind::Paste)
    });
    wait_for(&mut rt, "the first thumbnail of a decode", |_| {
        rendering.try_recv().is_ok()
    });
    wait_for(&mut rt, "written", |rt| !rt.state.lib.library.writing());
    assert!(record_on_disk(&dir, picture), "it needed no decode");
    let raws_saved = [x, y].into_iter().filter(|&id| record_on_disk(&dir, id));
    assert_eq!(raws_saved.count(), 1);
    assert_eq!(decodes.try_iter().count(), 1, "one raw at a time");
    drop(release);
    settle(&mut rt, "pasted and refreshed", idle);
    assert_eq!(
        decodes.try_iter().count(),
        2,
        "the other raw, and the picture's thumbnail"
    );
    let with = rt.state.what_a_photo_opened_now_would_be_developed_with();
    for id in [x, y, picture] {
        assert!(rt.state.lib.library.has_thumb_of_the_develop(id, with));
    }
    assert!(toast_text(&rt.state).starts_with("Pasted edits onto 3 photos"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pasted_thumbnail_that_could_not_be_refreshed_stays_old_until_the_library_develops_it() {
    let mut paste = PasteOverDarkEdit::selected("paste-refresh-fails");
    crate::test_seam::on(crate::test_seam::At::PastedThumbRefreshStarted, || {
        panic!("the refresh fails")
    });
    let (developing, release) = hold_at(crate::test_seam::At::ThumbnailDevelopStarted);
    paste.select_only_the_target();
    paste.start();
    wait_for(&mut paste.rt, "developed by the library", |_| {
        developing.try_recv().is_ok()
    });
    assert!(paste.shows_the_dark_edit(), "no stand-in over the old one");
    drop(release);
    settle(&mut paste.rt, "developed", idle);
    paste.assert_shows_the_pasted_edit(&paste.rt);
    let _ = std::fs::remove_dir_all(&paste.dir);
}

#[test]
fn a_pasted_thumbnail_that_arrives_after_its_photo_was_reset_is_dropped() {
    let mut paste = PasteOverDarkEdit::selected("paste-then-reset");
    let (started, release) = hold_at(crate::test_seam::At::PastedThumbRefreshStarted);
    paste.select_only_the_target();
    paste.start();
    paste.wait_until_the_edits_are_saved();
    started
        .recv_timeout(LONG_ENOUGH_FOR_A_HELD_JOB)
        .expect("the first refresh starts");
    let target = paste.target;
    long_press(&mut paste.rt, &ThumbKey::Library(target).cell_key());
    paste.rt.update(|s, _| {
        crate::library_ui::batch::start_batch(s, crate::library_ui::batch::BatchKind::Reset);
    });
    drop(release);
    settle(&mut paste.rt, "reset", idle);
    let off = (thumb_brightness(&paste.rt, target) - paste.unedited_brightness).abs();
    assert!(off < CLEARLY_BRIGHTER, "{off} from unedited");
    let _ = std::fs::remove_dir_all(&paste.dir);
}

fn an_ai_mask() -> prism_core::tool::Blob {
    prism_core::tool::Blob {
        width: 32,
        height: 32,
        channels: 1,
        data: prism_core::tool::BlobData::U8((0..32 * 32).map(|i| i as u8).collect()),
    }
}

fn mask_files(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(dir.join("library/edits"))
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| path.is_dir())
        .flat_map(|masks| std::fs::read_dir(masks).unwrap())
        .map(|e| e.unwrap().path())
        .collect()
}

fn add_a_tool_holding_an_ai_mask(rt: &mut Rt) {
    rt.state.apply(Change::COMPLETED, |rec| {
        let name = rec.put_blob(an_ai_mask());
        let holder = prism_core::edit::Instance::for_test(
            rec.alloc_id(),
            prism_core::ToolId("not.installed".into()),
        )
        .with_saved_params(|p| p.set("mask", prism_core::ParamValue::Blob(Some(name))));
        rec.push(
            prism_core::Place::Stack,
            prism_core::edit::StackEntry::Tool(holder),
        );
    });
    save_what_was_changed(rt);
}

fn save_what_was_changed(rt: &mut Rt) {
    rt.frame(1.0 / 60.0);
    settle(rt, "saved", idle);
}

#[test]
fn a_mask_undone_out_of_the_saved_edit_is_on_disk_again_after_a_redo_and_a_restart() {
    let dir = temp_dir("mask-undo");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    let id = photo_id(&rt.state, "fake:a");
    add_a_tool_holding_an_ai_mask(&mut rt);
    assert_eq!(mask_files(&dir).len(), 1);

    rt.update(|s, tx| crate::history::step(s, crate::history::Dir::Undo, tx));
    save_what_was_changed(&mut rt);
    assert_eq!(mask_files(&dir), Vec::<std::path::PathBuf>::new());

    rt.update(|s, tx| crate::history::step(s, crate::history::Dir::Redo, tx));
    save_what_was_changed(&mut rt);
    let shown = rt.state.session.doc.rec().cloned();
    let source = shown.as_ref().unwrap().source().id.clone();
    let after_a_restart = on_disk(&dir).store_for(id).load(&source).unwrap().unwrap();
    assert_eq!(
        after_a_restart.admit(rt.state.engine.get().unwrap()).ok(),
        shown
    );
    assert_eq!(shown.unwrap().blobs().len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_photo_whose_mask_file_is_damaged_does_not_open_and_says_so_until_its_edits_are_reset() {
    let dir = temp_dir("mask-damaged");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    add_a_tool_holding_an_ai_mask(&mut rt);
    leave_editor(&mut rt);
    settle(&mut rt, "left", idle);
    let [mask] = &mask_files(&dir)[..] else {
        panic!("one mask file");
    };
    std::fs::write(mask, b"damaged").unwrap();
    let id = photo_id(&rt.state, "fake:a");
    rt.update(|s, _| crate::library_ui::open_photo(s, id));
    settle(&mut rt, "the open fails", |s| {
        toast_text(s).contains("Could not open") && idle(s)
    });
    let why = toast_text(&rt.state);
    assert!(
        why.contains("the mask file") && why.contains("is damaged"),
        "{why}"
    );
    assert!(mask.exists(), "nothing is thrown away");

    rt.state.lib.library.reset_edits(id);
    settle(&mut rt, "reset", idle);
    assert_eq!(mask_files(&dir), Vec::<std::path::PathBuf>::new());
    open_from_library(&mut rt, "fake:a");
    assert!(rt.state.session.doc.rec().unwrap().stack().is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
