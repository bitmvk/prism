//! Headless tests of the Library, the import picker and Settings, on a fake media source.

use super::*;
use crate::library_ui::{LibraryUi, Screen};
use crate::media::{Access, Exists, Media, MediaItem, MediaKind, Thumb};
use crate::tests::{idle, settle, tap, toast_text};
use rune::{Env, Runtime};
use std::sync::atomic::AtomicBool;

type Rt = Runtime<State>;

/// The phone's photos, in memory.
#[derive(Default)]
struct FakeMedia {
    access: Mutex<Option<Access>>,
    /// Access the system dialog grants when asked.
    grants: bool,
    asked: AtomicU64,
    settings_opened: AtomicU64,
    items: Mutex<Vec<(MediaItem, Vec<u8>)>>,
    /// Times the app came back to the foreground.
    resumes: AtomicU64,
    /// Thumbnails fail this many more times (a busy media source).
    thumb_failures: AtomicU64,
    /// Existence checks can't tell (an I/O error).
    exists_unknown: AtomicBool,
    /// The app's private files folder the platform names.
    files: Option<std::path::PathBuf>,
    /// Gives a system thumbnail of every photo as MediaStore does for raws: the stored image,
    /// never turned by its orientation.
    system_thumbs: AtomicBool,
    exports: crate::media::ExportSink,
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

    fn set_access(&self, a: Access) {
        *self.access.lock().unwrap() = Some(a);
    }

    fn remove(&self, uri: &str) {
        self.items.lock().unwrap().retain(|(i, _)| i.uri != uri);
    }

    /// Another app rewrites the photo's file.
    fn rewrite(&self, uri: &str, f: impl FnOnce(&mut Vec<u8>)) {
        let mut items = self.items.lock().unwrap();
        let (_, bytes) = items.iter_mut().find(|(i, _)| i.uri == uri).unwrap();
        f(bytes);
    }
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
        let left = self.thumb_failures.load(Ordering::SeqCst);
        if left > 0 {
            self.thumb_failures.store(left - 1, Ordering::SeqCst);
            return Err("busy".into());
        }
        if !self.system_thumbs.load(Ordering::SeqCst) {
            return Ok(None);
        }
        let items = self.items.lock().unwrap();
        let (_, bytes) = items.iter().find(|(i, _)| i.uri == uri).ok_or("gone")?;
        let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
        Ok(Some(crate::media::fit_thumb(img, long_edge)))
    }
    fn exists(&self, uris: &[String]) -> Vec<Exists> {
        let items = self.items.lock().unwrap();
        uris.iter()
            .map(|u| {
                if self.access() != Access::Full || self.exists_unknown.load(Ordering::SeqCst) {
                    Exists::Unknown
                } else if items.iter().any(|(i, _)| i.uri == *u) {
                    Exists::Present
                } else {
                    Exists::Gone
                }
            })
            .collect()
    }
    fn open_app_settings(&self) -> bool {
        self.settings_opened.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn items(&self) -> Result<Vec<MediaItem>, String> {
        Ok(self
            .items
            .lock()
            .unwrap()
            .iter()
            .map(|(i, _)| i.clone())
            .collect())
    }
    fn open(&self, uri: &str, name: &str) -> Result<FileHandle, String> {
        let items = self.items.lock().unwrap();
        let (item, bytes) = items
            .iter()
            .find(|(i, _)| i.uri == uri)
            .ok_or("the photo is no longer there")?;
        let name = if name.is_empty() { &item.name } else { name };
        Ok(FileHandle::from_bytes(name.to_string(), bytes.clone()))
    }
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
    }
}

/// Four photos in three albums: two PNGs, a "RAW" (a PNG named .dng) and an old JPEG name.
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

/// The app on `media`, its library kept in `dir` (in memory without one), with its engine.
fn app_on(media: Arc<FakeMedia>, dir: Option<&std::path::Path>) -> Rt {
    let mut rt = App::new(app()).headless_runtime((390.0, 844.0), Env::new(true, 3.0));
    rt.update(|s, _| {
        if let Some(dir) = dir {
            s.app_data = app_data::AppData::load(Some(dir));
            s.settings = s.app_data.settings();
        }
        s.lib = LibraryUi::new(dir, media);
        if let Some(w) = s.waker.clone() {
            s.lib.set_waker(w);
        }
    });
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .into_iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn quiet(s: &State) -> bool {
    !s.lib.busy() && idle(s)
}

fn escape(rt: &mut Rt) {
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
}

/// Opens the picker and waits for the phone's photos.
fn open_picker(rt: &mut Rt) {
    tap(rt, "library-add");
    assert_eq!(rt.state.lib.screen, Screen::Picker);
    settle(rt, "photos listed", |s| s.lib.picker.items.is_some());
    rt.frame(1.0 / 60.0);
}

fn visible_uris(s: &State) -> Vec<String> {
    let p = &s.lib.picker;
    let items = p.items.as_ref().unwrap();
    p.visible.iter().map(|&i| items[i].uri.clone()).collect()
}

fn photo_id(s: &State, uri: &str) -> u64 {
    s.lib
        .library
        .photos()
        .iter()
        .find(|p| p.uri == uri)
        .unwrap()
        .id
}

fn library_uris(s: &State) -> Vec<String> {
    s.lib
        .library
        .photos()
        .iter()
        .map(|p| p.uri.clone())
        .collect()
}

/// Imports `uris` through the picker: select, Done, OK.
fn import(rt: &mut Rt, uris: &[&str]) {
    open_picker(rt);
    for uri in uris {
        tap(rt, &format!("pick-{uri}"));
    }
    tap(rt, "picker-done");
    assert!(has(rt, "import-dialog"));
    tap(rt, "import-ok");
}

#[test]
fn the_app_starts_on_an_empty_library_with_add_and_settings() {
    let rt = app_on(phone(), None);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert!(has(&rt, "library-empty"));
    assert!(has(&rt, "library-add"));
    assert!(has(&rt, "library-settings"));
    assert!(!has(&rt, "library"), "no editor header");
}

#[test]
fn the_picker_shows_albums_filters_and_imports_several_without_edits() {
    let mut rt = app_on(phone(), None);
    open_picker(&mut rt);
    for uri in ["fake:a", "fake:b", "fake:c", "fake:d"] {
        assert!(has(&rt, &format!("pick-{uri}")), "{uri} listed");
    }
    assert_eq!(rt.state.lib.picker.albums.len(), 3);

    // Location panel: All plus each album with its count; choosing one narrows the grid.
    tap(&mut rt, "picker-location");
    assert!(has(&rt, "album-all") && has(&rt, "album-raw") && has(&rt, "album-files"));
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
    assert!(!rt.state.lib.picker.albums_open);
    assert_eq!(visible_uris(&rt.state), ["fake:a", "fake:d"]);
    tap(&mut rt, "picker-location");
    tap(&mut rt, "album-all");
    assert_eq!(visible_uris(&rt.state).len(), 4);

    // Filters: types present, date, not yet imported.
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
        !rt.state.lib.picker.filter_open,
        "Back closes the panel first"
    );
    assert_eq!(rt.state.lib.screen, Screen::Picker);

    // Multi-select in tap order; Done asks first.
    tap(&mut rt, "pick-fake:c");
    tap(&mut rt, "pick-fake:a");
    tap(&mut rt, "pick-fake:b");
    tap(&mut rt, "pick-fake:b");
    assert_eq!(rt.state.lib.picker.selected, ["fake:c", "fake:a"]);
    tap(&mut rt, "picker-done");
    assert!(has(&rt, "import-dialog"));
    tap(&mut rt, "import-cancel");
    assert!(!has(&rt, "import-dialog"));
    assert!(
        rt.state.lib.library.photos().is_empty(),
        "Cancel imports nothing"
    );
    tap(&mut rt, "picker-done");
    tap(&mut rt, "import-ok");
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert_eq!(library_uris(&rt.state), ["fake:c", "fake:a"]);
    assert!(
        rt.state.rec.is_none(),
        "several photos don't open the editor"
    );
    assert!(
        rt.state
            .lib
            .library
            .photos()
            .iter()
            .all(|p| !p.edited && p.source.is_none())
    );

    // Their thumbnails load in the background.
    settle(&mut rt, "thumbnails", quiet);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "thumbnails", quiet);
    let id = rt.state.lib.library.photos()[0].id;
    assert!(has(&rt, &format!("lib-photo-{id}")));
    let px = element_pixels(&rt, &format!("lib-photo-{id}"));
    assert_eq!(px, (100, 160), "c.png's own thumbnail");

    // Not yet imported hides them next time.
    open_picker(&mut rt);
    tap(&mut rt, "picker-filter");
    tap(&mut rt, "filter-new");
    assert_eq!(visible_uris(&rt.state), ["fake:b", "fake:d"]);
}

/// The size of the image a mounted element shows.
fn element_pixels(rt: &Rt, key: &str) -> (u32, u32) {
    let id: u64 = key.rsplit('-').next().unwrap().parse().unwrap();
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
        rt.state.lib.screen,
        Screen::Editor,
        "one photo goes to the editor"
    );
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    let id = rt.state.lib.editing.expect("editing the library photo");
    let source = crate::library_ui::source_of(&rt.state, id).expect("record noted");
    assert_eq!(source, rt.state.rec.as_ref().unwrap().source.id);

    // An edit is saved once it rests, without leaving the editor.
    tap(&mut rt, "tool-builtin.basic");
    let tool = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.0,
            Quality::Final,
        )
    });
    settle(&mut rt, "autosave", |s| {
        quiet(s)
            && s.lib
                .library
                .store()
                .load(&source)
                .ok()
                .flatten()
                .is_some_and(|r| !r.stack.is_empty())
    });

    // Back to the Library: marked edited, thumbnail of the edit written.
    tap(&mut rt, "library");
    assert_eq!(rt.state.lib.screen, Screen::Library);
    settle(&mut rt, "thumbnail saved", quiet);
    assert!(rt.state.lib.library.get(id).unwrap().edited);
    assert!(rt.state.lib.library.thumb_path(id).unwrap().is_file());
    drop(rt);

    // A new launch: the library and the edits are still there.
    let mut rt = app_on(media, Some(&dir));
    assert_eq!(library_uris(&rt.state), ["fake:b"]);
    tap(&mut rt, &format!("lib-photo-{id}"));
    assert_eq!(rt.state.lib.screen, Screen::Editor);
    settle(&mut rt, "reopen", |s| s.has_preview && quiet(s));
    let rec = rt.state.rec.as_ref().unwrap();
    assert_eq!(rec.stack.len(), 1, "the saved edit came back");
    // Back from the editor goes to the Library.
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_missing_original_is_shown_and_never_opened() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    media.remove("fake:a");
    // Coming back to the app looks again.
    media.resumes.fetch_add(1, Ordering::SeqCst);
    settle(&mut rt, "missing check", |s| {
        quiet(s) && !s.lib.missing.is_empty()
    });
    let id = photo_id(&rt.state, "fake:a");
    assert!(rt.state.lib.missing.contains(&id));
    tap(&mut rt, &format!("lib-photo-{id}"));
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert!(
        toast_text(&rt.state).contains("missing"),
        "{}",
        toast_text(&rt.state)
    );
    assert!(rt.state.rec.is_none());
}

#[test]
fn an_original_gone_since_the_last_check_fails_back_to_the_library() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    media.remove("fake:c");
    let id = photo_id(&rt.state, "fake:c");
    tap(&mut rt, &format!("lib-photo-{id}"));
    settle(&mut rt, "open fails and c is found gone", |s| {
        quiet(s) && s.lib.screen == Screen::Library && s.lib.missing.contains(&id)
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
    tap(&mut rt, "library-add");
    assert!(has(&rt, "picker-access"));
    assert!(!has(&rt, "picker-settings"));
    tap(&mut rt, "picker-allow");
    assert_eq!(media.asked.load(Ordering::SeqCst), 1);
    assert!(has(&rt, "picker-access"), "refused: still asking");
    tap(&mut rt, "picker-settings");
    assert_eq!(media.settings_opened.load(Ordering::SeqCst), 1);
    // Granted in the settings: the picker notices and lists the photos.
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
    settle(&mut rt, "imported", quiet);
    let ids: Vec<u64> = rt.state.lib.library.photos().iter().map(|p| p.id).collect();
    tap(&mut rt, "library-select");
    assert!(!has(&rt, "library-add"));
    tap(&mut rt, &format!("lib-photo-{}", ids[0]));
    tap(&mut rt, &format!("lib-photo-{}", ids[2]));
    assert_eq!(rt.state.rec, None, "selecting doesn't open");
    tap(&mut rt, "library-delete");
    assert!(has(&rt, "delete-dialog"));
    tap(&mut rt, "delete-ok");
    assert_eq!(library_uris(&rt.state), ["fake:c"]);
    assert!(!rt.state.lib.selecting);
    assert_eq!(media.items().unwrap().len(), 4, "originals untouched");
    // Back leaves select mode before the app.
    tap(&mut rt, "library-select");
    escape(&mut rt);
    assert!(!rt.state.lib.selecting);
}

#[test]
fn settings_change_and_are_kept() {
    let dir = temp_dir("settings");
    let mut rt = app_on(phone(), Some(&dir));
    tap(&mut rt, "library-settings");
    assert_eq!(rt.state.lib.screen, Screen::Settings);
    tap(&mut rt, "setting-export-quality-maximum");
    tap(&mut rt, "setting-gesture-1");
    tap(&mut rt, "setting-vignette-off");
    assert!(!rt.state.settings.reeditable_export && !rt.state.settings.keep_location);
    tap(&mut rt, "setting-export-reeditable-on");
    tap(&mut rt, "setting-export-location-on");
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "unapplied guides ask by default"
    );
    tap(&mut rt, "setting-guides-2");
    let st = &rt.state.settings;
    assert_eq!(st.unapplied_guides, settings::UnappliedGuides::Discard);
    assert_eq!(st.export_quality, crate::export::ExportQuality::Maximum);
    assert_eq!(st.photo_drag, settings::PhotoDrag::AdjustWhenNotZoomed);
    assert!(!st.raw_vignette_correction);
    assert!(st.reeditable_export && st.keep_location);
    assert_eq!(
        &app_data::AppData::load(Some(&dir)).settings(),
        st,
        "kept on disk"
    );
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_failed_open_after_another_photo_leaves_both_untouched() {
    let dir = temp_dir("second-open");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "thumbnails", quiet);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let c_thumb = rt.state.lib.library.thumb_path(c).unwrap();
    let c_before = std::fs::read(&c_thumb).expect("c's thumbnail kept");

    tap(&mut rt, &format!("lib-photo-{a}"));
    settle(&mut rt, "open a", |s| s.has_preview && quiet(s));
    assert_eq!(rt.state.lib.editing, Some(a));
    let a_source = crate::library_ui::source_of(&rt.state, a).unwrap();
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert!(
        rt.state.rec.is_none(),
        "leaving the editor lets go of the photo"
    );
    assert_eq!(rt.state.lib.editing, None);

    // c can't be read any more: its open fails before touching anything.
    media.remove("fake:c");
    tap(&mut rt, &format!("lib-photo-{c}"));
    settle(&mut rt, "open fails and c is found gone", |s| {
        quiet(s) && s.lib.screen == Screen::Library && s.lib.missing.contains(&c)
    });
    escape(&mut rt);
    settle(&mut rt, "writes", quiet);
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
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    let source = rt.state.rec.as_ref().unwrap().source.id.clone();
    // The record a reopen would load is the one in the editor.
    let saved = |s: &State| s.lib.library.store().load(&source).ok().flatten() == s.rec;
    tap(&mut rt, "tool-builtin.basic");
    let tool = rt.state.pending.as_ref().unwrap().id;
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];

    // A drag under way: not saved at once…
    rt.update(|s, _| set_param(s, tool, &path, 0.7, Quality::Interactive));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.history.in_gesture());
    assert!(!saved(&rt.state));
    // …but once it rests.
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert!(saved(&rt.state));

    // A finished step: saved on the next poll.
    rt.update(|s, _| set_param(s, tool, &path, 0.9, Quality::Final));
    assert!(!saved(&rt.state));
    rt.frame(1.0 / 60.0);
    assert!(saved(&rt.state));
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
fn originals_that_cant_be_checked_are_never_shown_missing() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));

    // Access taken away: nothing can be told, and the Library offers to allow it again.
    media.set_access(Access::None);
    media.remove("fake:a");
    // Access changed: checked again, and nothing can be told.
    settle(&mut rt, "check without access", |s| {
        quiet(s) && s.lib.unknown().len() == 2
    });
    assert!(rt.state.lib.missing.is_empty());
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "library-no-access"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    assert!(rt.state.rec.is_none(), "no access: not opened");

    // An I/O error can't tell either.
    media.exists_unknown.store(true, Ordering::SeqCst);
    media.set_access(Access::Full);
    settle(&mut rt, "check with errors", quiet);
    // Frames enough for an answer that was ready but not taken to land.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(rt.state.lib.unknown().len(), 2);
    assert!(rt.state.lib.missing.is_empty());
    assert!(!has(&rt, "library-no-access"));

    // Checked again later: now a is known gone, c there.
    media.exists_unknown.store(false, Ordering::SeqCst);
    for _ in 0..400 {
        rt.frame(1.0 / 30.0);
        if rt.state.lib.missing.contains(&a) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert!(rt.state.lib.missing.contains(&a));
    assert!(!rt.state.lib.missing.contains(&c));
}

#[test]
fn files_picked_while_photos_are_selected_join_the_import() {
    let dir = temp_dir("files");
    let mut rt = app_on(phone(), Some(&dir));
    open_picker(&mut rt);
    tap(&mut rt, "pick-fake:a");
    rt.update(|s, _| {
        crate::library_ui::copy_picked(
            s,
            vec![FileHandle::from_bytes("x.png".to_string(), png(20, 20, 3))],
        )
    });
    settle(&mut rt, "copied", |s| s.lib.picker.confirm && quiet(s));
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "import-dialog"));
    tap(&mut rt, "import-ok");
    let uris = library_uris(&rt.state);
    assert_eq!(uris.len(), 2, "{uris:?}");
    assert!(uris.contains(&"fake:a".to_string()));
    assert!(uris.iter().any(|u| u.starts_with("copy:")));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Opens library photo `uri` from the Library and waits for it.
fn open_from_library(rt: &mut Rt, uri: &str) {
    let id = photo_id(&rt.state, uri);
    let key = format!("lib-photo-{id}");
    wait_for(rt, &key, |rt| rt.find(&key).is_some());
    tap(rt, &key);
    assert_eq!(rt.state.lib.screen, Screen::Editor);
    settle(rt, "open", |s| s.has_preview && quiet(s));
}

/// Sets Basic's exposure as one finished step (adding Basic, or editing the one there).
fn edit_exposure(rt: &mut Rt, x: f32) {
    tap(rt, "tool-builtin.basic");
    let tool = rt
        .state
        .pending
        .as_ref()
        .map(|p| p.id)
        .or(rt.state.selected)
        .unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            tool,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            x,
            Quality::Final,
        )
    });
}

/// Backs out of the editor (closing an open tool panel first) to the Library.
fn leave_editor(rt: &mut Rt) {
    escape(rt);
    if rt.state.lib.screen == Screen::Editor {
        escape(rt);
    }
    assert_eq!(rt.state.lib.screen, Screen::Library);
}

#[test]
fn edits_follow_the_library_entry_when_another_app_changes_the_file() {
    let dir = temp_dir("changed");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    edit_exposure(&mut rt, 1.0);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    let id = rt.state.lib.editing.unwrap();
    let key = crate::library_ui::source_of(&rt.state, id).unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // Another app appends to the file (as when it adds metadata): its content key changes.
    media.rewrite("fake:a", |b| b.extend_from_slice(b"appended metadata"));
    rt.state.toast = None;
    open_from_library(&mut rt, "fake:a");
    let rec = rt.state.rec.as_ref().unwrap();
    assert_ne!(rec.source.id, key, "the record now edits the new bytes");
    assert_eq!(rec.stack, stack, "the entry's edits came back");
    assert_eq!(
        toast_text(&rt.state),
        "This photo was changed by another app"
    );
    assert_eq!(
        crate::library_ui::source_of(&rt.state, id),
        Some(key.clone())
    );

    // Edited further: still the entry's record. The toast was a one-time notice.
    edit_exposure(&mut rt, 0.5);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    rt.state.toast = None;
    drop(rt);
    let mut rt = app_on(media.clone(), Some(&dir));
    open_from_library(&mut rt, "fake:a");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, stack);
    assert!(!toast_text(&rt.state).contains("changed"));
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);

    // The library's content-keyed store (what an entry opens with before its first open) finds
    // no edits for these bytes: the edits live under the entry's record key.
    let bytes = media.open("fake:a", "").unwrap().read_bytes().unwrap();
    rt.update(|s, _| {
        let store = s.lib.library.store();
        s.open_with_store(FileHandle::from_bytes("a.png".to_string(), bytes), store)
    });
    settle(&mut rt, "open outside", |s| s.has_preview && quiet(s));
    assert!(rt.state.rec.as_ref().unwrap().stack.is_empty());
    leave_editor(&mut rt);

    // Removing the photo deletes its edits and thumbnail; the original stays.
    let record = prism_core::io::CatalogStore {
        dir: dir.join("library/edits"),
    }
    .path_for(&key);
    let thumb = rt.state.lib.library.thumb_path(id).unwrap();
    settle(&mut rt, "thumbnail kept", |s| quiet(s) && thumb.is_file());
    assert!(record.is_file());
    tap(&mut rt, "library-select");
    tap(&mut rt, &format!("lib-photo-{id}"));
    tap(&mut rt, "library-delete");
    tap(&mut rt, "delete-ok");
    settle(&mut rt, "removed", quiet);
    assert!(!record.exists() && !thumb.exists());
    assert!(media.open("fake:a", "").is_ok());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_export_still_rendering_when_the_editor_is_left_finishes() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    // Holding the render lock keeps the export from finishing before the editor is left.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    crate::tests::export_now(&mut rt);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.exported.is_pending());
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert!(rt.state.rec.is_none());
    drop(held);
    settle(&mut rt, "written", |s| {
        toast_text(s).starts_with("Exported")
    });
    let files = media.exports.files.lock().unwrap().clone();
    assert_eq!(files.len(), 1);
    assert!(files[0].bytes.starts_with(&[0xFF, 0xD8]));
    assert!(!rt.state.closed_export);
    // Then its pixels are freed (on a worker, under the render lock).
    let eng = rt.state.engine.clone().unwrap();
    wait_for(&mut rt, "the pixels freed", |_| eng.source_count() == 0);
}

#[test]
fn a_photo_tapped_while_an_export_finishes_opens_after_it() {
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    rt.frame(1.0 / 60.0);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    open_from_library(&mut rt, "fake:a");
    assert!(!rt.state.rec.as_ref().unwrap().stack.is_empty());
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    crate::tests::export_now(&mut rt);
    rt.frame(1.0 / 60.0);
    leave_editor(&mut rt);
    // Opening another photo would free the exported one's pixels: it waits.
    let c = photo_id(&rt.state, "fake:c");
    tap(&mut rt, &format!("lib-photo-{c}"));
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert_eq!(toast_text(&rt.state), "Finishing export…");
    assert!(!rt.state.open_in_flight);
    drop(held);
    settle(&mut rt, "written and opened", |s| {
        s.lib.editing == Some(c) && s.has_preview && quiet(s)
    });
    let files = crate::tests::exports_of(&rt.state);
    assert!(files[0].bytes.starts_with(&[0xFF, 0xD8]));
    assert_eq!(rt.state.lib.screen, Screen::Editor);
    assert!(
        rt.state.rec.as_ref().unwrap().stack.is_empty(),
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

/// Steps frames until `done` holds of the runtime (an element shown, a dialog asked for).
fn wait_for(rt: &mut Rt, what: &str, done: impl Fn(&Rt) -> bool) {
    for _ in 0..3000 {
        rt.frame(1.0 / 60.0);
        if done(rt) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// Re-editable exports opened through the library.
#[path = "nd_export_tests.rs"]
mod nd_export_tests;

/// The size of the thumbnail loaded under `key` (`l:<id>` or `m:<uri>`).
fn thumb_size(rt: &Rt, key: &str) -> Option<(u32, u32)> {
    rt.state.lib_thumb_key(key)?.with_rgba(|w, h, _| (w, h))
}

/// Library photo `id`'s aspect ratio, once known.
fn aspect(rt: &Rt, id: u64) -> Option<f32> {
    rt.state.lib.library.get(id)?.aspect
}

/// An element's laid-out rectangle.
fn rect_of(rt: &Rt, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .rect
}

/// A finger held on element `key` until it long-presses, then lifted.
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
    // MediaStore's thumbnails ignore the raws' orientation; the app makes those itself.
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
            .all(|u| thumb_size(rt, &format!("m:{u}")).is_some_and(|s| s.0 > 0))
    });
    let portrait = |name: &str| name.contains('6') || name.contains('8');
    for (it, _) in &items {
        let (w, h) = thumb_size(&rt, &format!("m:{}", it.uri)).unwrap();
        // A JPEG's system thumbnail is the one shown (a phone turns JPEGs itself; here the
        // fake doesn't, so only raws are checked in the picker).
        if it.kind == MediaKind::Raw {
            assert_eq!(h > w, portrait(&it.name), "picker {}: {w}×{h}", it.name);
        }
    }
    // Files picked with the system picker are copies: decoded by the app, JPEGs too.
    escape(&mut rt);
    let raws: Vec<&str> = uris
        .iter()
        .map(String::as_str)
        .filter(|u| !u.starts_with("fake:j"))
        .collect();
    import(&mut rt, &raws);
    settle(&mut rt, "imported", quiet);
    let lib: Vec<(u64, String)> = rt
        .state
        .lib
        .library
        .photos()
        .iter()
        .map(|p| (p.id, p.name.clone()))
        .collect();
    wait_for(&mut rt, "aspect ratios", |rt| {
        lib.iter().all(|(id, _)| aspect(rt, *id).is_some())
    });
    for (id, name) in &lib {
        let a = aspect(&rt, *id).unwrap();
        assert_eq!(a < 1.0, portrait(name), "library {name}: aspect {a}");
        // The tile has the photo's own (upright) shape.
        let key = format!("lib-photo-{id}");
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
    settle(&mut rt, "imported", quiet);
    let ids: Vec<u64> = rt.state.lib.library.photos().iter().map(|p| p.id).collect();
    wait_for(&mut rt, "aspect ratios", |rt| {
        ids.iter().all(|id| aspect(rt, *id).is_some())
    });
    rt.frame(1.0 / 60.0);
    let width = rect_of(&rt, "library-scroll")[2];
    let want = [
        ("fake:a", 1.6),
        ("fake:b", 120.0 / 90.0),
        ("fake:c", 100.0 / 160.0),
        ("fake:d", 1.0),
    ];
    let mut rects = Vec::new();
    for (uri, a) in want {
        let key = format!("lib-photo-{}", photo_id(&rt.state, uri));
        let r = rect_of(&rt, &key);
        assert!(((r[2] / r[3]) / a - 1.0).abs() < 0.01, "{uri}: {r:?}");
        rects.push(r);
    }
    // Tiles never overlap, and every row of tiles spans the width.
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
    settle(&mut rt, "imported", quiet);
    let ids: Vec<u64> = rt.state.lib.library.photos().iter().map(|p| p.id).collect();
    long_press(&mut rt, &format!("lib-photo-{}", ids[1]));
    assert!(rt.state.lib.selecting);
    assert_eq!(rt.state.lib.selection.ids(), [ids[1]]);
    assert_eq!(rt.state.rec, None, "a long press doesn't open");
    assert!(has(&rt, "library-actions") && !has(&rt, "library-add"));
    // Taps toggle.
    tap(&mut rt, &format!("lib-photo-{}", ids[0]));
    tap(&mut rt, &format!("lib-photo-{}", ids[1]));
    assert_eq!(rt.state.lib.selection.ids(), [ids[0]]);
    tap(&mut rt, "library-select-all");
    assert_eq!(rt.state.lib.selection.len(), 3);
    escape(&mut rt);
    assert!(!rt.state.lib.selecting && rt.state.lib.selection.is_empty());
    assert!(has(&rt, "library-add"));
}

#[test]
fn edits_are_copied_pasted_and_reset_from_the_library() {
    let dir = temp_dir("paste");
    let mut rt = app_on(phone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", quiet);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);
    let (a, c, d) = (
        photo_id(&rt.state, "fake:a"),
        photo_id(&rt.state, "fake:c"),
        photo_id(&rt.state, "fake:d"),
    );
    // Copy needs exactly one photo with edits.
    long_press(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-copy");
    assert!(toast_text(&rt.state).contains("no edits"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, "library-copy");
    assert!(rt.state.lib.copied.is_some());
    assert!(rt.state.lib.selecting && rt.state.lib.selection.is_empty());
    let before = thumb_size(&rt, &format!("l:{c}"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, &format!("lib-photo-{d}"));
    tap(&mut rt, "library-paste");
    assert!(rt.state.lib.batch.is_some() && !rt.state.lib.selecting);
    assert!(has(&rt, "library-batch"));
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && quiet(s));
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
        assert_eq!(tools(&rec.stack), tools(&stack), "{}", p.name);
    }
    // The pasted photo's thumbnail is its new render, kept for the next launch.
    assert!(thumb_size(&rt, &format!("l:{c}")).is_some() && before.is_some());
    rt.state.lib.library.flush();
    assert!(rt.state.lib.library.thumb_path(c).unwrap().exists());
    // Opening it shows the pasted edits.
    open_from_library(&mut rt, "fake:c");
    assert_eq!(tools(&rt.state.rec.as_ref().unwrap().stack), tools(&stack));
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);

    // Reset asks once, naming the count, then removes the edits and keeps the photos.
    long_press(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, &format!("lib-photo-{d}"));
    tap(&mut rt, "library-reset");
    assert!(has(&rt, "reset-dialog"));
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.label.as_deref() == Some("Reset the edits of 2 photos?"))
    );
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", quiet);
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
    settle(&mut rt, "imported", quiet);
    // Defaults: 16-bit TIFF, a custom 80 px long edge.
    tap(&mut rt, "library-settings");
    tap(&mut rt, "setting-export-format-tif");
    tap(&mut rt, "setting-export-depth-high");
    tap(&mut rt, "setting-export-size-custom");
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("80")));
    tap(&mut rt, "settings-back");
    assert_eq!(
        rt.state.settings.export_size,
        crate::export::SizeChoice::LongEdge(80),
        "leaving Settings takes the typed size"
    );
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-export");
    assert!(has(&rt, "library-batch"));
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && quiet(s));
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
    let eng = rt.state.engine.clone().unwrap();
    assert_eq!(eng.source_count(), 0, "the batch frees what it decoded");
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
    tap(&mut rt, "library-settings");
    assert!(!has(&rt, "setting-export-album"), "already the album");
    tap(&mut rt, "setting-export-folder");
    settle(&mut rt, "the picked folder", |s| {
        s.settings.export_location == folder
    });
    rt.frame(0.0);
    assert!(crate::tests::texts(&rt).iter().any(|t| t.starts_with("Exports.")));
    // Kept across launches.
    let reloaded = app_on(phone(), Some(&dir));
    assert_eq!(reloaded.state.settings.export_location, folder);
    tap(&mut rt, "setting-export-album");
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
    tap(&mut rt, "library-settings");
    tap(&mut rt, "setting-export-format-jxl");
    tap(&mut rt, "setting-export-quality-lossless");
    tap(&mut rt, "setting-export-depth-high");
    tap(&mut rt, "setting-export-size-2048");
    tap(&mut rt, "setting-export-space-rec2020");
    tap(&mut rt, "setting-export-sharpen-glossy");
    tap(&mut rt, "setting-export-amount-low");
    tap(&mut rt, "setting-export-location-on");
    use crate::export::*;
    let st = &rt.state.settings;
    assert_eq!(st.export_format, FileFormat::Jxl);
    assert_eq!(st.export_quality, ExportQuality::Lossless);
    assert_eq!(st.export_bit_depth, BitDepthChoice::High);
    assert_eq!(st.export_size, SizeChoice::LongEdge(2048));
    assert_eq!(st.export_color_space, ColorSpaceChoice::Rec2020);
    assert_eq!(
        st.export_sharpening,
        SharpenChoice::On(Medium::GlossyPaper, Amount::Low)
    );
    assert!(st.keep_location);
    assert_eq!(st.export_location, ExportLocation::PrismAlbum);
    // Re-editable is JPEG only here too.
    assert!(has(&rt, "setting-export-reeditable-na"));
}

#[test]
fn leaving_settings_with_the_system_back_takes_a_typed_size() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    tap(&mut rt, "setting-export-size-custom");
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("3000")));
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
    assert_eq!(
        rt.state.settings.export_size,
        crate::export::SizeChoice::LongEdge(3000)
    );
    assert!(rt.state.export_edge.is_none(), "the field doesn't come back");
}

#[test]
fn a_library_export_waits_for_the_editors() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    crate::tests::export_now(&mut rt);
    leave_editor(&mut rt);
    let c = photo_id(&rt.state, "fake:c");
    long_press(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-export");
    assert!(rt.state.lib.batch.is_none(), "no batch while the editor's export runs");
    assert_eq!(toast_text(&rt.state), "An export is still running");
    drop(held);
    settle(&mut rt, "the editor's export lands", |s| {
        !s.export_running() && quiet(s)
    });
    tap(&mut rt, "library-export");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && quiet(s));
    assert_eq!(media.exports.files.lock().unwrap().len(), 2);
}

#[test]
fn a_heic_default_exports_as_jpeg_where_the_phone_cant_write_heic() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    rt.state.settings.export_format = crate::export::FileFormat::Heic;
    let a = photo_id(&rt.state, "fake:a");
    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, "library-export");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && quiet(s));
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
    tap(&mut rt, "library-settings");
    tap(&mut rt, "setting-export-folder");
    rt.frame(0.0);
    assert!(matches!(
        rt.file_dialog(),
        Some((rune::FileDialogKind::Folder, _))
    ));
    rt.resolve_file_dialog(Some("/tmp/prism-out".into())).unwrap();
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
    settle(&mut rt, "imported", quiet);
    let a = photo_id(&rt.state, "fake:a");
    long_press(&mut rt, &format!("lib-photo-{a}"));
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
    assert!(has(&rt, "library-empty"));
}

/// The tools of a stack, by id and params (ids aside).
fn tools(st: &[prism_core::edit::StackEntry]) -> Vec<String> {
    st.iter()
        .filter_map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => Some(format!("{:?}{:?}", i.tool, i.params)),
            _ => None,
        })
        .collect()
}

/// Photo `id`'s saved record.
fn saved(rt: &Rt, id: u64) -> Option<prism_core::edit::EditRecord> {
    let p = rt.state.lib.library.get(id)?;
    let key = crate::library::Library::record_of(p)?.to_string();
    rt.state.lib.library.store().load(&SourceId(key)).unwrap()
}

/// The library on `phone()` with a, c and d imported and a's exposure edited; their ids.
fn edited_library(dir: &std::path::Path) -> (Rt, [u64; 3]) {
    let mut rt = app_on(phone(), Some(dir));
    import(&mut rt, &["fake:a", "fake:c", "fake:d"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", quiet);
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);
    let ids = ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u));
    (rt, ids)
}

/// Copies photo `from`'s edits and selects `to` for pasting.
fn copy_and_select(rt: &mut Rt, from: u64, to: &[u64]) {
    long_press(rt, &format!("lib-photo-{from}"));
    tap(rt, "library-copy");
    assert!(rt.state.lib.copied.is_some(), "{}", toast_text(&rt.state));
    for id in to {
        tap(rt, &format!("lib-photo-{id}"));
    }
}

#[test]
fn pasting_over_edits_asks_first_and_onto_its_own_photo_keeps_them() {
    let dir = temp_dir("paste-confirm");
    let (mut rt, [a, c, _]) = edited_library(&dir);
    let stack = saved(&rt, a).unwrap().stack;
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
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && quiet(s));
    assert!(toast_text(&rt.state).starts_with("Pasted edits onto 2 photos"));
    for id in [a, c] {
        assert_eq!(tools(&saved(&rt, id).unwrap().stack), tools(&stack));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_paste_the_engine_refuses_fails_that_photo_only() {
    use prism_core::edit::{EditRecord, Instance, InstanceId, SourceRef, StackEntry};
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("x".into()),
        content_hash: 0,
    });
    rec.stack = vec![StackEntry::Tool(Instance {
        id: InstanceId(1),
        tool: prism_core::ToolId("no-such-tool".into()),
        tool_version: 1,
        enabled: true,
        params: Default::default(),
        opacity: 1.0,
        blend: Default::default(),
        name: None,
    })];
    rec.next_id = 2;
    rt.state.lib.copied = Some(Arc::new(crate::library_batch::Copied::of(&rec).unwrap()));
    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-paste");
    settle(&mut rt, "refused", |s| s.lib.batch.is_none() && quiet(s));
    let msg = toast_text(&rt.state);
    assert!(
        msg.contains("2 failed") && msg.contains("unknown tool"),
        "{msg}"
    );
    for id in [a, c] {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
    }
}

#[test]
fn stopping_a_batch_leaves_the_photos_not_started() {
    let dir = temp_dir("paste-stop");
    let (mut rt, [a, c, d]) = edited_library(&dir);
    copy_and_select(&mut rt, a, &[c, d]);
    tap(&mut rt, "library-paste");
    // Both are queued on the one worker: the second hasn't started.
    tap(&mut rt, "library-batch-stop");
    settle(&mut rt, "stopped", |s| s.lib.batch.is_none() && quiet(s));
    let msg = toast_text(&rt.state);
    assert!(msg.contains("skipped"), "{msg}");
    let pasted = [c, d]
        .iter()
        .filter(|id| rt.state.lib.library.get(**id).unwrap().edited)
        .count();
    assert!(pasted <= 1, "{msg}");
    assert!(
        !rt.state.lib.library.get(d).unwrap().edited,
        "the last one never started"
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
    settle(&mut rt, "pasted", |s| s.lib.batch.is_none() && quiet(s));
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
    long_press(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "nothing", quiet);
    assert_eq!(toast_text(&rt.state), "The selected photos have no edits");
    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && quiet(s));
    assert_eq!(toast_text(&rt.state), "Reset the edits of 1 photo");
    assert!(!rt.state.lib.library.get(a).unwrap().edited);
    assert!(saved(&rt, a).is_none());
    rt.state.lib.library.flush();
    assert!(
        rt.state.lib.library.thumb_path(a).unwrap().exists(),
        "its new thumbnail stays"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Guides waiting for Done when the app goes to the background (Android's pause arrives as
/// the window losing focus) or the GPU is lost are settled by the setting before the edits
/// are saved: applied at Ask (no one to ask) and Apply, dropped at Discard.
#[test]
fn unapplied_guides_are_settled_before_pause_and_gpu_loss_saves() {
    use crate::settings::UnappliedGuides;
    for (setting, gpu_lost) in [
        (UnappliedGuides::Ask, false),
        (UnappliedGuides::Discard, false),
        (UnappliedGuides::Ask, true),
        (UnappliedGuides::Discard, true),
    ] {
        let mut rt = app_on(phone(), None);
        import(&mut rt, &["fake:a"]);
        settle(&mut rt, "open", |s| s.has_preview && quiet(s));
        let photo = rt.state.lib.editing.expect("editing");
        rt.state.settings.unapplied_guides = setting;
        tap(&mut rt, "tool-builtin.geometry");
        let id = rt.state.pending.as_ref().map(|p| p.id).or(rt.state.selected).unwrap();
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
        assert!(rt.state.guides_pending.is_some());
        if gpu_lost {
            rt.update(|s, _| s.engine_lost());
        } else {
            rt.window_focus(false);
        }
        settle(&mut rt, "saved", quiet);
        assert!(rt.state.guides_pending.is_none());
        let guides = saved(&rt, photo)
            .and_then(|rec| {
                rec.stack.iter().find_map(|e| match e {
                    prism_core::edit::StackEntry::Tool(i) if i.id == id => {
                        Some(crate::instance_guides(i).len())
                    }
                    _ => None,
                })
            })
            .unwrap_or(0);
        let want = usize::from(setting == UnappliedGuides::Ask);
        assert_eq!(guides, want, "{setting:?}, GPU lost {gpu_lost}");
    }
}
