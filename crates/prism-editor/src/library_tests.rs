//! Headless tests of the Library, the import picker and Settings, on a fake media source.

use super::*;
use crate::library::THUMB_BUCKETS;
use crate::library_ui::{LibraryUi, Screen};
use crate::media::{Access, Exists, Media, MediaItem, MediaKind, Thumb};
use crate::tests::{idle, settle, settle_still, tap, toast_text};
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
    /// The long edge system thumbnails never exceed, whatever is asked for (0: none), as
    /// MediaStore keeps one at about half the screen.
    system_cap: std::sync::atomic::AtomicU32,
    /// System thumbnails of photos the app can't read (as MediaStore has of raws it can't).
    system_only: Mutex<HashMap<String, Vec<u8>>>,
    /// Full-size decodes by [`Media::decode_image`] (for the editor).
    platform_opens: AtomicU64,
    exports: crate::media::ExportSink,
    /// Opens of these uris wait until [`FakeMedia::release`] (a photo whose read is under
    /// way); each one that waited is in `held`.
    gate: Mutex<HashSet<String>>,
    gate_opened: std::sync::Condvar,
    held: Mutex<Vec<String>>,
    /// Opens of these uris panic (a broken media source), failing the job reading them.
    panics: Mutex<HashSet<String>>,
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

    /// Holds opens of `uris` until [`FakeMedia::release`].
    fn hold(&self, uris: &[&str]) {
        let mut gate = self.gate.lock().unwrap();
        gate.extend(uris.iter().map(|u| u.to_string()));
    }

    fn release(&self) {
        self.gate.lock().unwrap().clear();
        self.gate_opened.notify_all();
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
        if self.panics.lock().unwrap().contains(uri) {
            panic!("the media source broke reading {uri}");
        }
        let mut gate = self.gate.lock().unwrap();
        if gate.contains(uri) {
            self.held.lock().unwrap().push(uri.to_string());
            while gate.contains(uri) {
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
    /// The platform reads [`heic`] files (which the app can't), as Android's ImageDecoder does.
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
        Ok(Some(crate::media::fit_thumb(img, long_edge.unwrap_or(u32::MAX))))
    }
}

/// The `ftyp` box a HEIC file starts with.
const HEIC_BOX: &[u8] = b"\0\0\0\x18ftypheic\0\0\0\0mif1heic";

/// A "HEIC" only [`FakeMedia::decode_image`] reads: `png` behind a HEIC's first box.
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
    app_at(media, dir, 3.0)
}

/// [`app_on`] at `scale` physical pixels per point.
fn app_at(media: Arc<FakeMedia>, dir: Option<&std::path::Path>, scale: f32) -> Rt {
    let mut rt = rune::App::new(crate::tests::phone_app()).headless_runtime((390.0, 844.0), Env::new(true, scale));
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

/// Opens the choice dialog of setting `row` and picks its choice `{row}-{choice}`.
fn choose(rt: &mut Rt, row: &str, choice: &str) {
    tap(rt, row);
    tap(rt, &format!("{row}-{choice}"));
}

/// The text of the element keyed `key`.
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

    // Multi-select in tap order; Done imports them at once.
    tap(&mut rt, "pick-fake:c");
    tap(&mut rt, "pick-fake:a");
    tap(&mut rt, "pick-fake:b");
    tap(&mut rt, "pick-fake:b");
    assert_eq!(rt.state.lib.picker.selected, ["fake:c", "fake:a"]);
    assert!(
        rt.state.lib.library.photos().is_empty(),
        "selecting imports nothing"
    );
    tap(&mut rt, "picker-done");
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
    tap(&mut rt, "tool-builtin.tone");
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
    assert!(rt.state.lib.library.has_thumb(id));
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
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, "setting-export-quality", "maximum");
    assert!(!rt.state.settings.reeditable_export && !rt.state.settings.keep_location);
    tap(&mut rt, "setting-export-reeditable");
    tap(&mut rt, "setting-export-location");
    escape(&mut rt);
    tap(&mut rt, "settings-cat-general");
    choose(&mut rt, "setting-gesture", "1");
    escape(&mut rt);
    tap(&mut rt, "settings-cat-raw");
    tap(&mut rt, "setting-vignette");
    escape(&mut rt);
    tap(&mut rt, "settings-cat-editing");
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "unapplied guides ask by default"
    );
    choose(&mut rt, "setting-guides", "2");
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
    assert_eq!(rt.state.lib.screen, Screen::Settings, "Back goes to the list first");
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
    let c_thumb = rt.state.lib.library.thumb_path(c, THUMB_BUCKETS[0]).unwrap();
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
    tap(&mut rt, "tool-builtin.tone");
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
    // Up to 30 s of wall time (as `settle`), however slow the check job.
    for _ in 0..3000 {
        rt.frame(1.0 / 30.0);
        if rt.state.lib.missing.contains(&a) {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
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
    settle(&mut rt, "copied", |s| s.lib.screen == Screen::Library && quiet(s));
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

/// Sets Tone's exposure as one finished step (adding Tone, or editing the one there).
fn edit_exposure(rt: &mut Rt, x: f32) {
    tap(rt, "tool-builtin.tone");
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
    settle(&mut rt, "thumbnail kept", |s| quiet(s) && s.lib.library.has_thumb(id));
    assert!(record.is_file());
    tap(&mut rt, "library-select");
    tap(&mut rt, &format!("lib-photo-{id}"));
    tap(&mut rt, "library-delete");
    tap(&mut rt, "delete-ok");
    settle(&mut rt, "removed", quiet);
    assert!(!record.exists() && !rt.state.lib.library.has_thumb(id));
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
    assert!(rt.state.lib.library.has_thumb(c));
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
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, "setting-export-format", "tif");
    choose(&mut rt, "setting-export-depth", "high");
    choose(&mut rt, "setting-export-size", "custom");
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("80")));
    tap(&mut rt, "setting-export-size-ok");
    assert_eq!(
        rt.state.settings.export_size,
        crate::export::SizeChoice::LongEdge(80),
        "OK takes the typed size"
    );
    tap(&mut rt, "settings-back");
    tap(&mut rt, "settings-back");
    assert_eq!(rt.state.lib.screen, Screen::Library);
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

/// A batch export whose photos' edits use a missing tool asks first, as the editor's export
/// does; "Export anyway" exports them without it.
#[test]
fn a_batch_export_with_missing_tools_asks_first() {
    let media = phone();
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:c"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 1.0);
    rt.update(|s, _| {
        s.edit(Quality::Final, |rec| {
            if let Some(prism_core::edit::StackEntry::Tool(i)) = rec.stack.first_mut() {
                i.tool = prism_core::tool::ToolId::new("acme.gone");
            }
        });
    });
    settle(&mut rt, "edited", quiet);
    leave_editor(&mut rt);
    settle(&mut rt, "saved", quiet);
    let (a, c) = (photo_id(&rt.state, "fake:a"), photo_id(&rt.state, "fake:c"));
    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, &format!("lib-photo-{c}"));
    tap(&mut rt, "library-export");
    assert!(has(&rt, "export-missing-dialog"));
    assert!(crate::tests::texts(&rt).iter().any(|t| t == "1 tool is missing and will be left out."));
    assert!(rt.state.lib.batch.is_none(), "nothing exported yet");
    tap(&mut rt, "export-missing-ok");
    settle(&mut rt, "exported", |s| s.lib.batch.is_none() && quiet(s));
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
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-export");
    tap(&mut rt, "setting-export-where");
    assert!(!has(&rt, "setting-export-where-current"), "the album, no folder yet");
    tap(&mut rt, "setting-export-where-folder");
    assert!(!has(&rt, "settings-dialog"), "the dialog gives way to the picker");
    settle(&mut rt, "the picked folder", |s| {
        s.settings.export_location == folder
    });
    rt.frame(0.0);
    assert_eq!(text_of(&rt, "setting-export-where-detail"), "Exports");
    // Kept across launches.
    let reloaded = app_on(phone(), Some(&dir));
    assert_eq!(reloaded.state.settings.export_location, folder);
    choose(&mut rt, "setting-export-where", "album");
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
    tap(&mut rt, "settings-cat-export");
    assert!(has(&rt, "setting-export-amount-na"), "no amount while sharpening is off");
    choose(&mut rt, "setting-export-format", "jxl");
    choose(&mut rt, "setting-export-quality", "lossless");
    choose(&mut rt, "setting-export-depth", "high");
    choose(&mut rt, "setting-export-size", "2048");
    choose(&mut rt, "setting-export-space", "rec2020");
    choose(&mut rt, "setting-export-sharpen", "glossy");
    choose(&mut rt, "setting-export-amount", "low");
    tap(&mut rt, "setting-export-location");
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

/// The size dialog's Custom opens a field: Back (or Cancel) drops what was typed, OK takes
/// it, and the field doesn't come back once the dialog closes.
#[test]
fn the_size_dialog_takes_a_typed_size_with_ok_and_back_drops_it() {
    use crate::export::SizeChoice;
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, "setting-export-size", "custom");
    assert!(has(&rt, "settings-dialog"), "Custom keeps the dialog open");
    assert!(has(&rt, "setting-export-size-field"));
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("3000")));
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(rt.state.lib.screen, Screen::Settings, "Back closed only the dialog");
    assert_eq!(rt.state.settings.export_size, SizeChoice::Original);
    assert!(rt.state.export_edge.is_none(), "the field doesn't come back");

    choose(&mut rt, "setting-export-size", "custom");
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("12")));
    rt.frame(0.0);
    assert!(has(&rt, "setting-export-size-error"), "too small");
    rt.update(|s, _| s.export_edge = Some(rune::TextEdit::new("3000")));
    tap(&mut rt, "setting-export-size-ok");
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(rt.state.settings.export_size, SizeChoice::LongEdge(3000));
    assert_eq!(text_of(&rt, "setting-export-size-detail"), "3000 px");
    assert!(rt.state.export_edge.is_none());
}

/// The list's rows open their pages; Back (the system's or the top bar's) goes from a page
/// to the list, then to the Library.
#[test]
fn settings_open_a_category_page_and_back_goes_to_the_list_then_the_library() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    for id in ["general", "editing", "export", "raw", "ai", "about"] {
        assert!(has(&rt, &format!("settings-cat-{id}")), "{id} listed");
    }
    assert_eq!(text_of(&rt, "settings-title"), "Settings");
    tap(&mut rt, "settings-cat-raw");
    assert!(has(&rt, "settings-page-raw"));
    assert!(!has(&rt, "settings-cat-raw"), "the page replaces the list on a phone");
    assert_eq!(text_of(&rt, "settings-title"), "RAW");
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Settings);
    assert!(has(&rt, "settings-cat-raw") && !has(&rt, "settings-page-raw"));
    tap(&mut rt, "settings-cat-about");
    assert_eq!(
        text_of(&rt, "settings-about-version-detail"),
        env!("CARGO_PKG_VERSION")
    );
    tap(&mut rt, "settings-back");
    assert!(has(&rt, "settings-cat-about"));
    tap(&mut rt, "settings-back");
    assert_eq!(rt.state.lib.screen, Screen::Library);
    // Settings opens at its list again.
    tap(&mut rt, "library-settings");
    assert!(has(&rt, "settings-cat-raw"));
}

/// Each category's row sums up its current values, and follows them as they change.
#[test]
fn settings_summaries_follow_the_values() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    assert_eq!(
        text_of(&rt, "settings-cat-export-summary"),
        "JPEG · High · Original size"
    );
    assert_eq!(text_of(&rt, "settings-cat-raw-summary"), "Vignette correction on");
    assert_eq!(
        text_of(&rt, "settings-cat-general-summary"),
        "Drag on photo: Always adjust"
    );
    assert_eq!(text_of(&rt, "settings-cat-ai-summary"), "No models downloaded");
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, "setting-export-format", "png");
    choose(&mut rt, "setting-export-size", "1080");
    escape(&mut rt);
    assert_eq!(text_of(&rt, "settings-cat-export-summary"), "PNG · 1080 px");
    tap(&mut rt, "settings-cat-raw");
    tap(&mut rt, "setting-vignette");
    escape(&mut rt);
    assert_eq!(text_of(&rt, "settings-cat-raw-summary"), "Vignette correction off");
}

/// A setting with several choices opens a radio dialog: the current one checked; Cancel
/// and Back close it unchanged; a tap on a choice picks it and closes it.
#[test]
fn a_choice_dialog_shows_the_value_and_picks_one() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-editing");
    assert_eq!(text_of(&rt, "setting-guides-detail"), "Ask");
    tap(&mut rt, "setting-guides");
    assert!(has(&rt, "settings-dialog") && has(&rt, "setting-guides-list"));
    fn find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let checked = |rt: &Rt| -> Vec<bool> {
        let json = rt.accessibility_json();
        (0..3)
            .map(|i| {
                let key = format!("setting-guides-{i}");
                let node = find(&json, &key).unwrap_or_else(|| panic!("no a11y node {key}"));
                assert_eq!(node["role"], "radio-button", "{key}");
                node["states"]
                    .as_array()
                    .is_some_and(|s| s.iter().any(|v| v == "checked"))
            })
            .collect()
    };
    assert_eq!(checked(&rt), [true, false, false]);
    tap(&mut rt, "settings-dialog-cancel");
    assert!(!has(&rt, "settings-dialog"));
    tap(&mut rt, "setting-guides");
    escape(&mut rt);
    assert!(!has(&rt, "settings-dialog"));
    assert!(has(&rt, "settings-page-editing"), "Back closed only the dialog");
    assert_eq!(rt.state.settings.unapplied_guides, settings::UnappliedGuides::Ask);
    tap(&mut rt, "setting-guides");
    tap(&mut rt, "setting-guides-1");
    assert!(!has(&rt, "settings-dialog"));
    assert_eq!(rt.state.settings.unapplied_guides, settings::UnappliedGuides::Apply);
    assert_eq!(text_of(&rt, "setting-guides-detail"), "Apply");
    tap(&mut rt, "setting-guides");
    assert_eq!(checked(&rt), [false, true, false]);
}

/// A desktop layout shows the list and the open page side by side: the first category's
/// until another is picked; Back leaves from either.
#[test]
fn a_desktop_layout_shows_the_list_beside_the_page() {
    let mut rt = app_on(phone(), None);
    rt.update(|s, _| crate::editor::set_layout(s, crate::Layout::Desktop));
    rt.set_viewport((1200.0, 800.0), 3.0);
    rt.frame(0.0);
    tap(&mut rt, "library-settings");
    assert!(has(&rt, "settings-cat-general") && has(&rt, "settings-page-general"));
    tap(&mut rt, "settings-cat-export");
    assert!(has(&rt, "settings-cat-general") && has(&rt, "settings-page-export"));
    assert!(!has(&rt, "settings-page-general"));
    let list = crate::tests::element_rect(&rt, "settings-list");
    let page = crate::tests::element_rect(&rt, "settings-body");
    assert!(page[0] >= list[0] + list[2] - 0.5, "the page is beside the list");
    escape(&mut rt);
    assert_eq!(rt.state.lib.screen, Screen::Library);
}

/// The About page's links open in the browser.
#[test]
fn about_links_open_the_source() {
    let mut rt = app_on(phone(), None);
    tap(&mut rt, "library-settings");
    tap(&mut rt, "settings-cat-about");
    tap(&mut rt, "settings-about-source");
    let asked = rt.take_url_requests();
    assert_eq!(asked, ["https://github.com/bitmvk/prism"]);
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
    tap(&mut rt, "settings-cat-export");
    choose(&mut rt, "setting-export-where", "folder");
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
    let ids = edited_library_on(&mut rt);
    (rt, ids)
}

/// [`edited_library`] in app `rt`.
fn edited_library_on(rt: &mut Rt) -> [u64; 3] {
    import(rt, &["fake:a", "fake:c", "fake:d"]);
    settle(rt, "imported", quiet);
    open_from_library(rt, "fake:a");
    edit_exposure(rt, 0.8);
    settle(rt, "edited", quiet);
    leave_editor(rt);
    settle(rt, "left", quiet);
    ["fake:a", "fake:c", "fake:d"].map(|u| photo_id(&rt.state, u))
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
        // A mask tool in the main stack: an edit the engine refuses (a tool it doesn't
        // have is only left out).
        tool: prism_core::ToolId("builtin.mask.linear".into()),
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
        msg.contains("2 failed") && msg.contains("mask tool"),
        "{msg}"
    );
    for id in [a, c] {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
    }
}

/// Stop drops the photos not started and lets the one under way finish. The test media holds
/// the first photo's read until Stop is tapped, so the batch is always mid-photo then.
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
    tap(&mut rt, "library-batch-stop");
    media.release();
    settle(&mut rt, "stopped", |s| s.lib.batch.is_none() && quiet(s));
    let msg = toast_text(&rt.state);
    assert!(msg.contains("skipped"), "{msg}");
    assert_eq!(*media.held.lock().unwrap(), ["fake:c"], "only the first photo started");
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
        rt.state.lib.library.has_thumb(a),
        "its new thumbnail stays"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// An Olympus raw: rawler's ORF decoder extracts no embedded image (`test_files::orf`).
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

/// Library photo `id`'s thumbnail as shown, once loaded.
fn shown_thumb(rt: &Rt, id: u64) -> Option<image::RgbaImage> {
    rt.state
        .lib_thumb(id)?
        .with_rgba(|w, h, px| image::RgbaImage::from_raw(w, h, px.to_vec()))?
}

/// A raw whose decoder extracts no embedded image (an Olympus ORF) is shown at import, from
/// the preview in its maker note, upright and at its aspect ratio (it used to stay grey until
/// opened in the editor).
#[test]
fn raw_tiles_show_previews_their_decoder_does_not_extract() {
    let dir = temp_dir("orf-tiles");
    let phone = phone();
    phone.items.lock().unwrap().push(orf_item("fake:o", 6));
    let mut rt = app_on(phone, Some(&dir));
    import(&mut rt, &["fake:a", "fake:o"]);
    settle(&mut rt, "imported", quiet);
    let o = photo_id(&rt.state, "fake:o");
    wait_for(&mut rt, "the raw's thumbnail", |rt| shown_thumb(rt, o).is_some());
    let img = shown_thumb(&rt, o).unwrap();
    crate::media::test_files::upright_for(&img, 6).unwrap();
    wait_for(&mut rt, "its aspect", |rt| aspect(rt, o).is_some());
    assert!((aspect(&rt, o).unwrap() - 0.5).abs() < 0.02, "a portrait tile");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Library photo `id` takes `rec` as its edits, as an open and an edit in the editor leave it
/// (for a photo the test can't develop, like the synthetic ORF).
fn give_edits(rt: &mut Rt, id: u64, rec: &prism_core::edit::EditRecord) {
    let rec = rec.clone();
    rt.update(move |s, _| {
        let key = SourceId(format!("test-source-{id}"));
        s.lib.library.note_opened(id, &key, true);
        s.lib.library.save_record(id, &rec, 1);
    });
    settle(rt, "saved", quiet);
}

/// Reset edits on photos whose stack holds a mask (with a layer and adjustments under it) and
/// Tone: a JPEG-like photo edited in the editor and a raw whose decoder extracts no embedded
/// image (an Olympus ORF, whose reset used to fail: its thumbnail couldn't be made from the
/// original). Both lose their edits and get their originals' thumbnails.
#[test]
fn reset_removes_masks_and_tone_from_photos_and_raws() {
    use crate::masks::tests as mask_ui;
    let dir = temp_dir("reset-masks");
    let phone = phone();
    phone.items.lock().unwrap().push(orf_item("fake:o", 6));
    let mut rt = app_on(phone, Some(&dir));
    import(&mut rt, &["fake:a", "fake:c", "fake:o"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", quiet);
    mask_ui::new_mask(&mut rt);
    mask_ui::add_layer_of(&mut rt, "builtin.mask.linear");
    mask_ui::adjust(&mut rt);
    // Tone under the mask, too.
    edit_exposure(&mut rt, -0.5);
    mask_ui::settled(&mut rt);
    mask_ui::done(&mut rt);
    settle(&mut rt, "mask done", quiet);
    let rec = rt.state.rec.clone().unwrap();
    let masked = |rec: &prism_core::edit::EditRecord| {
        rec.stack.iter().any(|e| match e {
            prism_core::edit::StackEntry::Masked(m) => {
                !m.mask.layers.is_empty() && !m.entries.is_empty()
            }
            prism_core::edit::StackEntry::Tool(_) => false,
        })
    };
    let tone = |rec: &prism_core::edit::EditRecord| {
        rec.stack
            .iter()
            .any(|e| matches!(e, prism_core::edit::StackEntry::Tool(i) if i.tool.0 == "builtin.tone"))
    };
    let shape: Vec<String> = rec
        .stack
        .iter()
        .map(|e| match e {
            prism_core::edit::StackEntry::Tool(i) => i.tool.0.clone(),
            prism_core::edit::StackEntry::Masked(m) => {
                format!("mask({} layers, {} entries)", m.mask.layers.len(), m.entries.len())
            }
        })
        .collect();
    assert!(
        masked(&rec) && tone(&rec),
        "a mask with a layer and adjustments, and Tone: {shape:?}"
    );
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);
    let [a, o] = ["fake:a", "fake:o"].map(|u| photo_id(&rt.state, u));
    give_edits(&mut rt, o, &rec);
    for id in [a, o] {
        let rec = saved(&rt, id).expect("edits saved");
        assert!(masked(&rec) && tone(&rec), "photo {id}");
        assert!(rt.state.lib.library.get(id).unwrap().edited);
    }

    long_press(&mut rt, &format!("lib-photo-{a}"));
    tap(&mut rt, &format!("lib-photo-{o}"));
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && quiet(s));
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
    assert!(rt.state.lib.library.has_thumb(o));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A reset whose photo's thumbnail can't be made from its original still removes the edits,
/// and drops the edited thumbnail rather than keep showing it.
#[test]
fn a_reset_removes_edits_even_when_no_thumbnail_can_be_made() {
    let dir = temp_dir("reset-no-thumb");
    let media = phone();
    let mut rt = app_on(media.clone(), Some(&dir));
    import(&mut rt, &["fake:a", "fake:d"]);
    settle(&mut rt, "imported", quiet);
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.8);
    settle(&mut rt, "edited", quiet);
    let rec = rt.state.rec.clone().unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);
    let d = photo_id(&rt.state, "fake:d");
    give_edits(&mut rt, d, &rec);
    // The edited thumbnail, on disk and shown.
    wait_for(&mut rt, "d shown", |rt| shown_thumb(rt, d).is_some());
    rt.state.lib.library.flush();
    assert!(rt.state.lib.library.has_thumb(d));
    // Another app leaves the file unreadable as a picture.
    media.rewrite("fake:d", |b| *b = b"not a picture".to_vec());

    long_press(&mut rt, &format!("lib-photo-{d}"));
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && quiet(s));
    assert_eq!(toast_text(&rt.state), "Reset the edits of 1 photo");
    assert!(!rt.state.lib.library.get(d).unwrap().edited);
    assert!(saved(&rt, d).is_none());
    assert!(shown_thumb(&rt, d).is_none(), "the edited thumbnail isn't shown");
    rt.state.lib.library.flush();
    assert!(!rt.state.lib.library.has_thumb(d), "nor kept");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The bucket a library tile asks for: the photo filling the tile (cropped to it), in physical
/// pixels on its long edge (at `scale` pixels per point), as `library_ui::tile_px` works it out.
fn tile_bucket(rt: &Rt, id: u64, aspect: f32, scale: f32) -> u32 {
    let [_, _, w, h] = rect_of(rt, &format!("lib-photo-{id}"));
    let px = w.max(h * aspect).max(h.max(w / aspect)) * scale;
    crate::library::thumb_bucket(px)
}

/// A tile's thumbnail is as sharp as the tile is large on screen: the photo is decoded at the
/// bucket the tile needs (here 4 pixels per point, a large tile), shown first at the smallest bucket and then
/// sharpened in place, and both are kept on disk.
#[test]
fn library_tiles_are_as_sharp_as_they_are_large_on_screen() {
    tiles_are_sharp(None);
}

/// The same with the system's thumbnails, which never exceed their own size whatever is asked
/// (MediaStore's is about half the screen): one smaller than a large tile needs is not used
/// for it, the photo is decoded instead. (It was, at every bucket: large JPEG tiles were
/// blurred while raw tiles, decoded by the app, were sharp.)
#[test]
fn library_tiles_are_sharp_where_system_thumbnails_are_small() {
    tiles_are_sharp(Some(540));
}

/// [`library_tiles_are_as_sharp_as_they_are_large_on_screen`], with system thumbnails of at
/// most `system` pixels when given.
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
    phone
        .items
        .lock()
        .unwrap()
        .push((item("fake:big", "big.png", "Camera", now + 5), png(2400, 1600, 70)));
    let mut rt = app_at(phone, Some(&dir), 4.0);
    // Two photos: one alone opens in the editor.
    import(&mut rt, &["fake:big", "fake:a"]);
    settle(&mut rt, "imported", quiet);
    let id = photo_id(&rt.state, "fake:big");
    wait_for(&mut rt, "its aspect", |rt| aspect(rt, id).is_some());
    let key = format!("l:{id}");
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
    // The rule: at least the tile's size on screen in physical pixels, within the slack.
    let [_, _, tw, th] = rect_of(&rt, &format!("lib-photo-{id}"));
    let on_screen = tw.max(th * 1.5).max(th.max(tw / 1.5)) * 4.0;
    assert!(
        w as f32 >= on_screen * crate::library::THUMB_SLACK,
        "{w} px for a tile {on_screen} px long"
    );
    rt.state.lib.library.flush();
    for b in [THUMB_BUCKETS[0], bucket] {
        assert!(rt.state.lib.library.thumb_path(id, b).unwrap().exists(), "{b} kept");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The element keyed `key` as presented (`.rect`, moving) and laid out (`.target`).
fn element(rt: &Rt, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
}

/// A tap on element `key` in a frame that doesn't advance the clock: what it starts to move
/// is where it starts.
fn press_still(rt: &mut Rt, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.0);
}

/// Steps `n` frames of 1/60 s (motion plays on).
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

/// The photo's rect at fit on the editor's stage, in window points, as the stage's motion
/// reports it (`StageTarget::fit`, the stage the controls move to, here at rest on screen).
fn stage_fit_rect(rt: &Rt, aspect: f32) -> [f32; 4] {
    let [x, y, w, h] = rect_of(rt, "preview");
    let target = rt.state.stage_target;
    let stage = target.stage().expect("the stage's target, once laid out");
    assert_near([0.0, 0.0, stage[0], stage[1]], [0.0, 0.0, w, h], "the stage at its target");
    let [fx, fy, fw, fh] = target.fit(aspect).unwrap();
    [x + fx, y + fy, fw, fh]
}

/// Opening a photo flies its tile's image from the tile into the photo's place at fit on the
/// stage, on one curve of `FLIGHT_SECS`, while the photo decodes; closing it flies back into
/// its tile, where the grid was scrolled to.
#[test]
fn photos_fly_between_their_tile_and_the_stage() {
    let dir = temp_dir("flight");
    let phone = phone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    // Enough photos for the grid to scroll; the one opened is far down.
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
    settle(&mut rt, "imported", quiet);
    let id = photo_id(&rt.state, "fake:f16");
    let tile_key = format!("lib-photo-{id}");
    let image_key = format!("lib-image-{id}");
    // Scrolled down to it.
    rt.update(|_, tx| tx.scroll_center(format!("lib-photo-{id}")));
    wait_for(&mut rt, "its tile and thumbnail", |rt| {
        has(rt, &tile_key) && thumb_size(rt, &format!("l:{id}")).is_some()
    });
    frames(&mut rt, 60);
    let tile = rect_of(&rt, &tile_key);

    // Open: the stage's photo starts on the tile and lands at fit on the stage.
    press_still(&mut rt, &tile_key);
    assert_eq!(rt.state.lib.screen, Screen::Editor);
    let start = element(&rt, "stage-photo");
    assert_near(start.rect, tile, "flies from its tile");
    // The chrome comes in with it; the tool row's place is there before its tools.
    assert!(element(&rt, "header").opacity < 0.5, "the header fades in");
    assert!(has(&rt, "tool-row"), "the tool row's place");
    rt.frame(f64::from(crate::library_ui::FLIGHT_SECS) / 2.0);
    let (mid, to) = {
        let e = element(&rt, "stage-photo");
        (e.rect, e.target)
    };
    assert!(
        mid[2] > tile[2] + 1.0 && mid[2] < to[2] - 1.0,
        "half way, it is between the two: {mid:?}"
    );
    frames(&mut rt, 30);
    // Landed where it is laid out. The stage's target isn't known yet: `poll` sets it from
    // the room the view measured, and nothing rebuilds the view while the photo decodes. It is
    // checked against the target once the photo shows (below).
    let landed = element(&rt, "stage-photo").rect;
    assert_near(landed, to, "lands where it is laid out");
    settle(&mut rt, "opened", |s| s.has_preview && quiet(s));
    frames(&mut rt, 60);
    assert!(element(&rt, "header").opacity > 0.99);
    let aspect = rt.state.preview_aspect();
    let fit = stage_fit_rect(&rt, aspect);
    assert_near(element(&rt, "stage-photo").rect, fit, "the photo's place at fit");
    assert_near(landed, fit, "where it landed: the stage keeps its size as the photo shows");

    // Close: the photo flies back into its tile, the grid scrolled as it was.
    press_still(&mut rt, "library");
    assert_eq!(rt.state.lib.screen, Screen::Library);
    let start = element(&rt, &image_key);
    assert_near(start.rect, fit, "flies from the stage");
    rt.frame(f64::from(crate::library_ui::FLIGHT_SECS) / 2.0);
    let mid = element(&rt, &image_key).rect;
    assert!(
        mid[2] < fit[2] - 1.0 && mid[2] > tile[2] + 1.0,
        "half way, it is between the two: {mid:?}"
    );
    frames(&mut rt, 30);
    assert_near(element(&rt, &image_key).rect, tile, "lands in its tile");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A HEIC (which the app can't decode) is shown in the picker and the Library and opens in the
/// editor, decoded by the platform (`Media::decode_image`, ImageDecoder on Android).
#[test]
fn heic_photos_are_decoded_by_the_platform_for_thumbnails_and_the_editor() {
    let dir = temp_dir("heic");
    let phone = phone();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    phone
        .items
        .lock()
        .unwrap()
        .push((item("fake:h", "h.heic", "Camera", now + 5), heic(&png(90, 60, 30))));
    let mut rt = app_on(phone, Some(&dir));
    open_picker(&mut rt);
    wait_for(&mut rt, "its picker thumbnail", |rt| {
        thumb_size(rt, "m:fake:h") == Some((90, 60))
    });
    escape(&mut rt);
    import(&mut rt, &["fake:h", "fake:a"]);
    settle(&mut rt, "imported", quiet);
    let id = photo_id(&rt.state, "fake:h");
    wait_for(&mut rt, "its library thumbnail", |rt| {
        thumb_size(rt, &format!("l:{id}")) == Some((90, 60))
    });
    open_from_library(&mut rt, "fake:h");
    let size = rt
        .state
        .engine
        .as_ref()
        .unwrap()
        .source_size(rt.state.rec.as_ref().unwrap())
        .unwrap();
    assert_eq!((size.w, size.h), (90, 60), "opened at full size");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Real DNGs (from raw.pixls.us, kept outside the repository in
/// `~/.cache/prism-samples/dng-r6`; skipped without them) that embed no preview, as Samsung
/// and OnePlus phones write them: their tiles used to stay grey and their resets fail. Their
/// thumbnails are developed by the engine, and a reset makes them again.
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
    rt.state.lib.develop_started = Some(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
    }));
    // The picker never develops (photos merely scrolled past would hold the engine): these
    // show a placeholder there.
    open_picker(&mut rt);
    wait_for(&mut rt, "the picker's thumbnails", |rt| {
        thumb_size(rt, "m:fake:a").is_some()
    });
    settle(&mut rt, "the picker's thumbnails", quiet);
    assert_eq!(develops.load(Ordering::SeqCst), 0, "the picker developed a raw");
    escape(&mut rt);
    let mut all: Vec<&str> = uris.iter().map(String::as_str).collect();
    all.push("fake:a");
    let started = std::time::Instant::now();
    import(&mut rt, &all);
    settle(&mut rt, "imported", quiet);
    let ids: Vec<u64> = uris.iter().map(|u| photo_id(&rt.state, u)).collect();
    let developed = |rt: &Rt, id: u64| {
        let key = format!("l:{id}");
        rt.state.lib_thumb_bucket(&key).is_some_and(|b| b > 0)
            && thumb_size(rt, &key).is_some_and(|(w, h)| w.max(h) >= THUMB_BUCKETS[0])
    };
    for &id in &ids {
        wait_for(&mut rt, "a developed thumbnail", |rt| developed(rt, id));
        let img = shown_thumb(&rt, id).unwrap();
        let lum: Vec<u32> = img.pixels().map(|p| p[0] as u32 + p[1] as u32 + p[2] as u32).collect();
        let (lo, hi) = (lum.iter().min().unwrap(), lum.iter().max().unwrap());
        assert!(hi - lo > 100, "photo {id} shows a picture, not a flat tile");
    }
    eprintln!("library thumbnails developed in {:?}", started.elapsed());
    assert_eq!(develops.load(Ordering::SeqCst), ids.len() as u64, "each developed once");

    // Edited (as the editor leaves a photo), then reset: the thumbnail is made again.
    open_from_library(&mut rt, "fake:a");
    edit_exposure(&mut rt, 0.5);
    settle(&mut rt, "edited", quiet);
    let rec = rt.state.rec.clone().unwrap();
    leave_editor(&mut rt);
    settle(&mut rt, "left", quiet);
    for &id in &ids {
        give_edits(&mut rt, id, &rec);
    }
    long_press(&mut rt, &format!("lib-photo-{}", ids[0]));
    for &id in &ids[1..] {
        tap(&mut rt, &format!("lib-photo-{id}"));
    }
    tap(&mut rt, "library-reset");
    tap(&mut rt, "reset-ok");
    settle(&mut rt, "reset", |s| s.lib.batch.is_none() && quiet(s));
    assert_eq!(toast_text(&rt.state), format!("Reset the edits of {} photos", ids.len()));
    for &id in &ids {
        assert!(!rt.state.lib.library.get(id).unwrap().edited);
        wait_for(&mut rt, "its thumbnail again", |rt| developed(rt, id));
    }
    rt.state.lib.library.flush();
    assert!(ids.iter().all(|&id| rt.state.lib.library.has_thumb(id)));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Junk behind a TIFF header, named .dng: a raw nothing reads (neither rawler nor the engine
/// nor the platform), as an iPhone ProRAW in JPEG XL is to older code.
fn unreadable_raw() -> Vec<u8> {
    [b"II*\0".as_slice(), &[7u8; 4000]].concat()
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

/// A raw whose previews and develop all fail shows the system's thumbnail of it (MediaStore
/// has one) instead of a grey tile, in the picker and the Library; once its develop failed
/// for good, that stays (review finding 7).
#[test]
fn a_raw_nothing_can_read_shows_the_system_thumbnail() {
    let phone = phone();
    phone
        .items
        .lock()
        .unwrap()
        .push((item("fake:x", "x.dng", "Raw", now_secs() + 5), unreadable_raw()));
    phone
        .system_only
        .lock()
        .unwrap()
        .insert("fake:x".into(), png(80, 60, 10));
    let mut rt = app_on(phone, None);
    open_picker(&mut rt);
    wait_for(&mut rt, "its picker thumbnail", |rt| {
        thumb_size(rt, "m:fake:x") == Some((80, 60))
    });
    escape(&mut rt);
    import(&mut rt, &["fake:x", "fake:a"]);
    let id = photo_id(&rt.state, "fake:x");
    let key = format!("l:{id}");
    wait_for(&mut rt, "its system thumbnail, for good", |rt| {
        thumb_size(rt, &key) == Some((80, 60))
            && rt.state.lib_thumb_bucket(&key).is_some_and(|b| b > 0)
    });
    settle(&mut rt, "settled", quiet);
    assert_eq!(thumb_size(&rt, &key), Some((80, 60)));
}

/// Opening a photo while a thumbnail is being developed waits for that develop only: the
/// develops queued behind it are dropped, and one already taken sees the open and stops
/// before touching the engine (review finding 3).
#[test]
fn opening_a_photo_waits_for_at_most_one_thumbnail_develop() {
    let phone = phone();
    for i in 0..4 {
        phone.items.lock().unwrap().push((
            item(&format!("fake:x{i}"), &format!("x{i}.dng"), "Raw", now_secs() + 5 + i),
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
    rt.state.lib.develop_started = Some(Arc::new(move || {
        counted.fetch_add(1, Ordering::SeqCst);
        let _ = started.lock().unwrap().send(());
        // Holds the engine until the editor asks for it.
        let _ = wait
            .lock()
            .unwrap()
            .recv_timeout(std::time::Duration::from_secs(20));
    }));
    import(&mut rt, &["fake:x0", "fake:x1", "fake:x2", "fake:x3", "fake:a"]);
    wait_for(&mut rt, "a develop under way", |_| first.try_recv().is_ok());
    let id = photo_id(&rt.state, "fake:a");
    tap(&mut rt, &format!("lib-photo-{id}"));
    assert_eq!(rt.state.lib.screen, Screen::Editor);
    go.send(()).unwrap();
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    assert_eq!(rt.state.lib.editing, Some(id));
    assert_eq!(develops.load(Ordering::SeqCst), 1, "only the develop under way ran");
}

/// Only a HEIF goes to the platform when the engine can't open a photo: another unreadable
/// file keeps the engine's error without a platform decode, and a HEIC over the size limit is
/// refused before its pixels are decoded, with the engine's message (review finding 1).
#[test]
fn only_heif_photos_are_opened_by_the_platform_within_the_size_limit() {
    let phone = phone();
    // 4000×3000 by its `ispe` property (the PNG inside is what the fake platform decodes).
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
    rt.state.engine.as_ref().unwrap().set_max_megapixels(10);
    import(&mut rt, &["fake:x", "fake:h", "fake:a"]);
    settle(&mut rt, "imported", quiet);
    for uri in ["fake:x", "fake:h"] {
        let id = photo_id(&rt.state, uri);
        let key = format!("lib-photo-{id}");
        wait_for(&mut rt, &key, |rt| rt.find(&key).is_some());
        tap(&mut rt, &key);
        settle(&mut rt, "open failed", |s| s.lib.screen == Screen::Library && quiet(s));
        assert!(rt.state.rec.is_none(), "{uri} opened");
        if uri == "fake:h" {
            assert!(
                toast_text(&rt.state).contains("4000×3000 exceeds the"),
                "{}",
                toast_text(&rt.state)
            );
        }
    }
    assert_eq!(phone.platform_opens.load(Ordering::SeqCst), 0);
    // Within the limit, the same HEIC opens through the platform.
    rt.state.engine.as_ref().unwrap().set_max_megapixels(20);
    open_from_library(&mut rt, "fake:h");
    assert_eq!(phone.platform_opens.load(Ordering::SeqCst), 1);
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

/// Picks `uris` in the open picker, in this order, and taps Done.
fn pick_and_import(rt: &mut Rt, uris: &[String]) {
    open_picker(rt);
    rt.update(|s, _| s.lib.picker.selected = uris.to_vec());
    tap(rt, "picker-done");
}

/// Steps frames until `done` holds, returning every toast shown meanwhile.
fn wait_with_toasts(rt: &mut Rt, what: &str, done: impl Fn(&Rt) -> bool) -> Vec<String> {
    let mut toasts: Vec<String> = Vec::new();
    for _ in 0..3000 {
        rt.frame(1.0 / 60.0);
        let t = toast_text(&rt.state);
        if !t.is_empty() && toasts.last().map(String::as_str) != Some(t) {
            toasts.push(t.to_string());
        }
        if done(rt) {
            return toasts;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}");
}

/// The tile of library photo `uri`, when shown.
fn tile_of(rt: &Rt, uri: &str) -> Option<[f32; 4]> {
    let id = rt.state.lib.library.photos().iter().find(|p| p.uri == uri)?.id;
    let key = format!("lib-photo-{id}");
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
        .map(|e| e.rect)
}

/// An import's photos stay out of the layout until every header is read, across aspect
/// jobs: the tiles already there don't move while it loads, then the import appears in one
/// relayout, with its toast.
#[test]
fn an_import_joins_the_library_at_once_when_its_last_header_is_read() {
    let media = phone();
    let many: Vec<String> = (0..70).map(|i| format!("fake:n{i}")).collect();
    media.items.lock().unwrap().extend(many.iter().enumerate().map(|(i, uri)| {
        (item(uri, &format!("n{i}.png"), "Many", 1000 - i as i64), png(8, 6, i as u8))
    }));
    let mut rt = app_on(media.clone(), None);
    import(&mut rt, &["fake:a", "fake:b"]);
    settle(&mut rt, "imported", quiet);
    let old: Vec<u64> = rt.state.lib.library.photos().iter().map(|p| p.id).collect();
    wait_for(&mut rt, "aspect ratios", |rt| old.iter().all(|id| aspect(rt, *id).is_some()));
    rt.frame(1.0);
    let before = [tile_of(&rt, "fake:a"), tile_of(&rt, "fake:b")];
    assert!(before.iter().all(Option::is_some), "{before:?}");

    // The 66th photo's header is in the second aspect job; it waits.
    media.hold(&["fake:n65"]);
    pick_and_import(&mut rt, &many);
    wait_for(&mut rt, "the first job read", |rt| {
        !media.held.lock().unwrap().is_empty() && aspect(rt, photo_id(&rt.state, "fake:n0")).is_some()
    });
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        assert!(
            many.iter().all(|u| tile_of(&rt, u).is_none()),
            "nothing of the import shows yet"
        );
        assert_eq!([tile_of(&rt, "fake:a"), tile_of(&rt, "fake:b")], before, "still");
    }
    assert!(!toast_text(&rt.state).contains("70"), "{}", toast_text(&rt.state));

    media.release();
    let shown = |rt: &Rt| many.iter().any(|u| tile_of(rt, u).is_some());
    let toasts = wait_with_toasts(&mut rt, "the import shown", shown);
    let ids: Vec<u64> = many.iter().map(|u| photo_id(&rt.state, u)).collect();
    assert!(ids.iter().all(|id| aspect(&rt, *id).is_some()), "every shape was read first");
    assert_eq!(toasts.last().map(String::as_str), Some("Imported 70 photos"));
}

/// Photos whose headers can't be read, or whose aspect job fails outright, still join the
/// library (at the square guess until their thumbnails tell).
#[test]
fn unreadable_headers_and_failed_reads_still_show_the_photos() {
    let media = phone();
    media.items.lock().unwrap().extend([
        (item("fake:bad", "bad.jpg", "Broken", 5), b"not an image".to_vec()),
        (item("fake:boom", "boom.png", "Broken", 4), png(30, 20, 7)),
    ]);
    let mut rt = app_on(media.clone(), None);
    pick_and_import(&mut rt, &["fake:bad".into(), "fake:c".into()]);
    let toasts = wait_with_toasts(&mut rt, "an unreadable photo shown", |rt| {
        tile_of(rt, "fake:bad").is_some() && tile_of(rt, "fake:c").is_some()
    });
    assert!(toasts.iter().any(|t| t == "Imported 2 photos"), "{toasts:?}");

    media.panics.lock().unwrap().insert("fake:boom".into());
    pick_and_import(&mut rt, &["fake:boom".into(), "fake:d".into()]);
    wait_for(&mut rt, "a failed read's photos shown", |rt| {
        tile_of(rt, "fake:boom").is_some() && tile_of(rt, "fake:d").is_some()
    });
}

/// A GPU lost while a tool ran (decision 10): that instance is skipped like a missing tool,
/// the photo comes back on the new engine with the tool's notice, and Retry runs it again.
#[test]
fn gpu_loss_skips_the_running_tool_until_retry() {
    use prism_core::edit::{Instance, StackEntry};
    use prism_core::engine::Skip;
    let mut rt = app_on(phone(), None);
    import(&mut rt, &["fake:a"]);
    settle(&mut rt, "open", |s| s.has_preview && quiet(s));
    let photo = rt.state.lib.editing.expect("editing");
    let mut at = None;
    rt.update(|s, _| {
        let rec = s.rec.as_mut().unwrap();
        let id = rec.alloc_id();
        let mut params = prism_core::Params::default();
        params.set("amount", 60.0f32);
        rec.stack.push(StackEntry::Tool(Instance {
            id,
            tool: prism_core::ToolId::new("builtin.grain"),
            tool_version: 1,
            enabled: true,
            params,
            opacity: 1.0,
            blend: Default::default(),
            name: None,
        }));
        s.edit_rev += 1;
        s.render(crate::Quality::Final);
        at = Some(id);
    });
    let at = at.unwrap();
    settle(&mut rt, "rendered", |s| s.has_preview && quiet(s));
    let source = rt.state.rec.as_ref().unwrap().source.id.clone();
    rt.update(|s, _| {
        s.engine.as_ref().unwrap().debug_hang(vec![prism_core::GpuSuspect {
            source: source.clone(),
            at,
            tool: prism_core::ToolId::new("builtin.grain"),
        }]);
        s.engine_lost();
    });
    assert!(toast_text(&rt.state).contains("while Grain ran"), "{}", toast_text(&rt.state));
    settle(&mut rt, "reopened", |s| {
        s.lib.editing == Some(photo) && s.has_preview && quiet(s)
    });
    let skipped = |rt: &Rt| {
        let s = &rt.state;
        s.engine.as_ref().unwrap().skipped(s.rec.as_ref().unwrap())
    };
    assert_eq!(skipped(&rt).iter().map(|k| k.why).collect::<Vec<_>>(), [Skip::GpuLost]);
    assert!(rt.state.rec.as_ref().unwrap().find(at).is_some(), "the instance stays");
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "missing-dialog"), "the notice with Retry");
    tap(&mut rt, "missing-retry");
    settle(&mut rt, "rendered", |s| s.has_preview && quiet(s));
    assert!(skipped(&rt).is_empty());
    assert!(!has(&rt, "missing-dialog"));
}
