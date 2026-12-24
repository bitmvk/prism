use super::*;
use crate::geometry::ImageSize;
use prism_core::tool::Caller;

#[test]
fn same_named_photos_get_distinct_ids_and_release_the_previous_source() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "IMG_0001.JPG", photo_png());
    settle(&mut rt, "first photo", |s| s.has_preview && idle(s));
    let eng = rt.state.engine.cloned().unwrap();
    let first = rt.state.session.doc.rec().unwrap().source().id.clone();
    assert!(
        first.0.starts_with("photo-"),
        "ids are content-hashed: {first:?}"
    );
    assert_eq!(eng.source_count(), 1);

    open_via(&mut rt, "IMG_0001.JPG", photo_png2());
    settle(&mut rt, "second photo", |s| {
        idle(s) && s.preview.with_rgba(|w, h, _| (w, h)) == Some((240, 160))
    });
    let second = rt.state.session.doc.rec().unwrap().source().id.clone();
    assert_ne!(first, second, "identity follows content, not the name");
    assert_eq!(eng.source_count(), 1, "the first photo was released");
    assert_eq!(
        rt.state.session.photo.name, "IMG_0001.JPG",
        "the display name is kept"
    );
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(240, 160));
    assert!(rt.find("status").is_none(), "status bar removed");
}

#[test]
fn export_writes_the_file_straight_to_the_export_location() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "render", idle);
    export_now(&mut rt);
    settle(&mut rt, "written", |s| {
        toast_text(s).starts_with("Exported")
    });
    let files = exported_files(&rt);
    assert_eq!(files.len(), 1, "one file, no save dialog");
    assert!(rt.file_dialog().is_none());
    let f = &files[0];
    let stem = crate::export::stem(&rt.state.session.photo.name).to_string();
    assert_eq!(f.name, format!("{stem}.jpg"), "named after the photo");
    assert_eq!(f.to, crate::export::ExportLocation::PrismAlbum);
    assert_eq!(f.mime, "image/jpeg");
    assert_eq!(
        toast_text(&rt.state),
        format!("Exported {stem}.jpg to Prism album")
    );
    let saved = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!((saved.width(), saved.height()), (320, 200));

    export_now(&mut rt);
    settle(&mut rt, "written again", |s| exports_of(s).len() == 2);
    assert_eq!(exported_files(&rt)[1].name, format!("{stem} (1).jpg"));
}

#[test]
fn a_failed_export_never_creates_the_output_file() {
    let mut rt = opened();
    settle(&mut rt, "render", idle);
    rt.state.session.photo.source = None;
    export_now(&mut rt);
    settle(&mut rt, "export failure", |s| {
        toast_text(s).starts_with("Export failed")
    });
    assert!(exported_files(&rt).is_empty(), "no file was created");
}

#[test]
fn early_open_failures_keep_the_current_photo_and_its_edits() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "render", idle);
    let id = rt.state.open_committed_tool().expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.5,
            Progress::Completed,
        )
    });
    settle(&mut rt, "render after edit", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edits = instances(&rt.state);

    open_via(&mut rt, "empty.png", Vec::new());
    settle(&mut rt, "early open failure", |s| {
        toast_text(s).starts_with("Could not open") && idle(s)
    });
    assert!(
        toast_text(&rt.state).contains("empty"),
        "{:?}",
        rt.state.toasts.shown()
    );
    assert!(
        rt.state.session.doc.rec().is_some(),
        "the open photo is kept"
    );
    assert_eq!(rt.state.session.photo.name, "test.png");
    assert_eq!(instances(&rt.state), edits, "the edit stack is kept");
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("tone.exposure")),
        Some(1.5),
        "the edit value is kept"
    );
    assert!(rt.state.has_preview, "the preview is kept");
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "no re-render happened, so the pixels are unchanged"
    );
    assert_eq!(
        rt.state.engine.get().unwrap().source_count(),
        1,
        "the engine still holds the photo's source"
    );

    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            -0.5,
            Progress::Completed,
        )
    });
    settle(&mut rt, "edit after failure", idle);
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(before, after, "the kept photo still renders edits");
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toasts.shown()
    );
}

#[test]
fn a_decode_failure_keeps_the_open_photo_and_its_source_until_another_lands() {
    let mut rt = opened();
    let kept = rt.state.session.id();
    open_via(&mut rt, "notes.txt", b"not a photo".to_vec());
    settle(&mut rt, "failed open", |s| {
        toast_text(s).starts_with("Could not open") && idle(s)
    });
    assert_eq!(
        rt.state.session.id(),
        kept,
        "a failed open drops only itself"
    );
    assert!(rt.state.session.doc.rec().is_some());
    assert!(rt.state.has_preview);
    assert_eq!(
        rt.state.engine.get().unwrap().source_count(),
        1,
        "the open photo's source is still held"
    );
    open_via(&mut rt, "again.png", photo_png());
    settle(&mut rt, "recovered", |s| s.has_preview && idle(s));
    assert_eq!(
        rt.state.engine.get().unwrap().source_count(),
        1,
        "only the new photo's source is held"
    );
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
}

#[test]
fn a_superseded_open_never_wipes_the_newer_photos_source() {
    let eng = make_engine(prism_core::testing::gpu()).expect("GPU").engine;
    let session = crate::session::Session::none(&crate::jobs::AppWake::default());
    let superseded = session.life();
    let current = open_photo_here(
        &eng,
        &superseded,
        FileHandle::from_bytes("a.png", photo_png()),
    )
    .expect("open");
    assert_eq!(eng.source_count(), 1);

    drop(session);
    let stale = open_photo_here(
        &eng,
        &superseded,
        FileHandle::from_bytes("b.png", photo_png2()),
    );
    assert!(stale.is_err(), "the superseded open bails");
    assert_eq!(
        eng.source_count(),
        1,
        "it never cleared or replaced the source"
    );
    let size = eng
        .render_size(
            Caller::Plan,
            &current.rec,
            RenderRequest::full(prism_core::RenderScale::SOURCE),
        )
        .expect("the current photo's source is intact");
    assert_eq!((size.w, size.h), (320, 200));
}

fn a_signal_that_a_decode_waits_for_earlier_releases() -> std::sync::mpsc::Receiver<()> {
    let (waits, waiting) = std::sync::mpsc::channel();
    let waits = std::sync::Mutex::new(waits);
    crate::test_seam::on(
        crate::test_seam::At::DecodeWaitsForEarlierReleases,
        move || {
            let _ = waits.lock().unwrap().send(());
        },
    );
    waiting
}

#[test]
fn the_next_photo_is_decoded_only_once_the_closed_one_is_released() {
    let mut rt = opened();
    let eng = rt.state.engine.cloned().expect("engine");
    let (let_it_release, held) = std::sync::mpsc::channel::<()>();
    rt.state.released.release_later(Box::new(move || {
        let _ = held.recv();
    }));
    let decode_is_waiting = a_signal_that_a_decode_waits_for_earlier_releases();
    rt.update(|s, _| {
        s.end_session();
        s.open(FileHandle::from_bytes("b.png", photo_png2()));
    });
    decode_is_waiting
        .recv_timeout(std::time::Duration::from_secs(30))
        .expect("the decode waits for the release");
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.open_in_flight(),
        "the decode waits for the release"
    );
    assert_eq!(
        eng.source_count(),
        1,
        "the closed photo still holds its source"
    );

    let_it_release.send(()).expect("the release waits");
    settle(&mut rt, "the next photo opens", |s| {
        s.has_preview && idle(s)
    });
    assert_eq!(eng.source_count(), 1, "one photo is held, the new one");
}

#[test]
fn closing_a_photo_shows_no_modal_while_it_is_released() {
    let mut rt = opened();
    let (let_it_release, held) = std::sync::mpsc::channel::<()>();
    rt.state.released.release_later(Box::new(move || {
        let _ = held.recv();
    }));
    rt.update(|s, _| s.end_session());
    rt.frame(1.0 / 60.0);
    assert!(!crate::photo_loader::is_blocking(&rt.state));
    assert!(rt.find(crate::photo_loader::keys::DIALOG).is_none());
    let_it_release.send(()).expect("the release waits");
}

struct CountsItsReads(Arc<std::sync::atomic::AtomicUsize>);

impl rune::FileHandleProvider for CountsItsReads {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        self.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Ok(Box::new(std::io::Cursor::new(photo_png())))
    }
}

#[test]
fn a_superseded_open_does_not_read_its_file() {
    let eng = make_engine(prism_core::testing::gpu()).expect("GPU").engine;
    let session = crate::session::Session::none(&crate::jobs::AppWake::default());
    let superseded = session.life();
    drop(session);
    let reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let photo = FileHandle::from_provider("a.png", CountsItsReads(reads.clone()));
    assert!(open_photo_here(&eng, &superseded, photo).is_err());
    assert_eq!(reads.load(std::sync::atomic::Ordering::SeqCst), 0);
}

#[test]
fn a_superseded_open_result_is_ignored() {
    let mut rt = opened();
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let kept = rt.state.session.doc.rec().unwrap().source().id.clone();
    let stale_gen = rt
        .state
        .opening
        .insert(crate::session::Opening::new(
            &crate::jobs::AppWake::default(),
            None,
        ))
        .id();
    rt.update(|s, _| {
        s.opening = Some(crate::session::Opening::new(&s.wake, None));
    });
    let stale_rec = EditRecord::new(SourceRef {
        id: SourceId("stale".into()),
        content_hash: 0,
    });
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            source: s.session.photo.source.clone().unwrap(),
            rec: stale_rec.clone(),
            name: "stale.png".into(),
            session_id: stale_gen,
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        }))
    });
    rt.update(|s, _| s.open_result(Err(OpenErr::in_the_engine("stale", stale_gen))));
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.session.doc.rec().unwrap().source().id,
        kept,
        "the active record is kept"
    );
    assert_eq!(rt.state.session.photo.name, "test.png");
    assert!(
        !rt.state.session.jobs.rendered.is_pending(),
        "the stale open did not kick off a render"
    );
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "the preview is unchanged"
    );
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));

    rt.update(|s, _| {
        let rec = s.session.doc.rec().cloned().unwrap();
        s.open_result(Ok(Opened {
            source: s.session.photo.source.clone().unwrap(),
            rec,
            name: "fresh.png".into(),
            session_id: s.opening.as_ref().unwrap().id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        }))
    });
    settle(&mut rt, "fresh open lands", idle);
    assert_eq!(rt.state.session.photo.name, "fresh.png");
    assert_eq!(rt.state.session.shown.frame_px, ImageSize::new(320, 200));
}

#[test]
fn panel_opens_only_for_a_tool_stack_or_raw_settings() {
    let id = InstanceId::for_test(7);
    let mut s = State::new::<PhoneTest>();
    assert_eq!(panel_view(&s), PanelView::Hidden, "nothing to show");
    s.session.doc.open(record_with(id, "bitmvk.tone"));
    s.open_the_committed_tool(id);
    assert_eq!(
        panel_view(&s),
        PanelView::Hidden,
        "no panel without the engine that draws it"
    );
    s.close_panels();
    s.engine.put(keyed_engine_with(vec![]));
    assert_eq!(
        panel_view(&s),
        PanelView::Hidden,
        "a photo alone shows no panel"
    );

    s.open_the_committed_tool(id);
    assert_eq!(panel_view(&s), PanelView::Tool(id));

    s.open_panel(EditorPanel::Stack);
    s.open_the_committed_tool(id);
    assert_eq!(
        panel_view(&s),
        PanelView::Stack,
        "the stack wins over a tool"
    );

    s.close_the_tool();
    assert_eq!(panel_view(&s), PanelView::Stack);
    s.close_panels();
    assert_eq!(panel_view(&s), PanelView::Hidden);

    s.open_the_committed_tool(InstanceId::for_test(99));
    assert_eq!(
        panel_view(&s),
        PanelView::Hidden,
        "a stale id shows nothing"
    );
    s.close_the_tool();

    s.open_panel(EditorPanel::Raw {
        lens_profiles: false,
    });
    assert_eq!(panel_view(&s), PanelView::Hidden);
    let rec = s.session.doc.record_behind_the_apps_back();
    rec.edit(&Registry::new(DeviceLimits::DESKTOP), |rec| {
        let demosaic = Instance::for_test(rec.alloc_id(), ToolId::new("bitmvk.demosaic.bilinear"));
        rec.set_raw(Some(prism_core::edit::RawBlock {
            demosaic,
            tools: Vec::new(),
        }));
    });
    assert_eq!(panel_view(&s), PanelView::Raw);
    s.open_the_committed_tool(id);
    assert_eq!(
        panel_view(&s),
        PanelView::Tool(id),
        "selecting a tool closes RAW"
    );
}

#[test]
fn opening_a_panel_closes_the_open_tool_and_the_panel_open_before_it() {
    let id = InstanceId::for_test(7);
    let mut s = State::new::<PhoneTest>();
    s.engine.put(keyed_engine_with(vec![]));
    s.session.doc.open(record_with(id, "bitmvk.tone"));
    s.open_the_committed_tool(id);
    s.open_panel(EditorPanel::Tools);
    assert_eq!(s.open_committed_tool(), None, "the tool closed");
    assert_eq!(panel_view(&s), PanelView::Tools);
    s.open_panel(EditorPanel::Stack);
    assert_eq!(s.panel(), EditorPanel::Stack, "Tools closed");
    s.close_panels();
    assert_eq!(s.panel(), EditorPanel::Closed);
    assert_eq!(panel_view(&s), PanelView::Hidden);
}

fn crop_to_half(rt: &mut Runtime<State>) -> InstanceId {
    let full_width = preview_width(&rt.state);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.open_committed_tool().expect("geometry selected");
    let eng = rt.state.engine.cloned().unwrap();
    let frame = eng
        .tool_ctx(Caller::Plan, rt.state.session.doc.rec().unwrap(), id)
        .unwrap()
        .frame;
    let half = Rect::new(
        frame.min,
        Pt::new(frame.min.x + frame.width() * 0.5, frame.max.y),
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            param_path!("crop.rect"),
            ParamValue::Rect(half),
            Progress::Completed,
        )
    });
    settle(rt, "cropped render", idle);
    assert_eq!(
        preview_width(&rt.state),
        full_width,
        "while Crop & Rotate is open the preview shows the uncropped photo"
    );
    rt.update(|s, _| s.close_the_tool());
    rt.frame(0.0);
    settle(rt, "closed crop render", idle);
    assert!(
        preview_width(&rt.state) < full_width,
        "the crop narrowed the preview"
    );
    id
}

#[test]
fn proxied_overcap_raw_opens_cleanly_and_exports_full_res() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    rt.state.engine.get().unwrap().set_max_megapixels(1);

    open_via(&mut rt, "huge.dng", synthetic_dng(1200, 1000));
    settle(&mut rt, "proxied raw open", |s| s.has_preview && idle(s));
    assert!(rt.find("status").is_none(), "status bar removed");
    assert!(
        rt.state.toasts.shown().is_none(),
        "no error toast on proxied open"
    );

    let crop = crop_to_half(&mut rt);
    rt.update(|s, _| remove_entry(s, crop));
    settle(&mut rt, "crop removed", idle);

    let eng = rt.state.engine.cloned().unwrap();
    let rec = rt.state.session.doc.rec().cloned().unwrap();
    let jpeg = jpeg_export(&eng, &rec);
    let decoded = image::load_from_memory(&jpeg).expect("valid JPEG");
    assert_eq!((decoded.width(), decoded.height()), (1200, 1000));
}

#[test]
fn opening_a_new_photo_resets_the_geometry_panel_tab() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let first = rt.state.open_committed_tool().expect("geometry selected");
    tap(&mut rt, &crate::tool_panel::keys::tab(first, "geometry"));
    rt.frame(0.0);
    assert_eq!(
        rt.state.session.picks.tab(first),
        Some(1),
        "Geometry tab is open"
    );

    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.session.photo.name == "second.png" && s.has_preview && idle(s)
    });
    assert!(
        rt.state.session.picks.is_empty(),
        "per-photo tab state was dropped"
    );
    assert!(rt.state.session.shown.fit.crop_view().is_none());
    assert!(rt.state.session.picks.is_empty());

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added on new photo", idle);
    let second = rt
        .state
        .open_committed_tool()
        .expect("geometry selected again");
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("bitmvk.geometry"))
        .unwrap();
    assert_eq!(
        active_tab(&rt.state, second, def).unwrap().key,
        "crop",
        "a new photo starts Geometry on Crop & Rotate"
    );
}

fn portrait_opened() -> Runtime<State> {
    let img = image::RgbImage::from_fn(200, 320, |x, y| {
        image::Rgb([(x * 255 / 199) as u8, (y * 255 / 319) as u8, 90])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    open_via(&mut rt, "portrait.png", png.into_inner());
    settle(&mut rt, "portrait photo", |s| s.has_preview && idle(s));
    rt
}

#[test]
fn opening_a_panel_never_clips_the_shrinking_photo() {
    let mut rt = portrait_opened();
    rt.frame(0.5);
    let scale = rt.window_scale();
    let photo = |rt: &Runtime<State>| {
        drawn_photos(rt)
            .into_iter()
            .filter(|(r, _)| r[2] >= 40.0 * scale)
            .max_by(|(a, _), (b, _)| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
    };
    rt.frame(0.0);
    let mut prev_h = photo(&rt).expect("photo drawn before the tap").0[3];
    let (x, y) = rt.find("tool-bitmvk.tone").expect("tone tool button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    let mut checked = 0;
    let mut animated = false;
    for step in 0..30 {
        rt.frame(1.0 / 60.0);
        animated |= rt.state.session.stage.anim.is_some();
        let Some(photo) = photo(&rt) else {
            continue;
        };
        let [_, y, _, h] = photo.0;
        assert!(
            h <= prev_h + 1.0 && h >= prev_h * 0.8,
            "frame {step}: photo height jumped {prev_h} -> {h}"
        );
        prev_h = h;
        let [_, cy0, _, cy1] = photo.1;
        assert!(
            cy0 <= y + 1.0 && cy1 >= y + h - 1.0,
            "frame {step}: clip {cy0}..{cy1} cuts into the photo {y}..{} (stage anim {:?})",
            y + h,
            rt.state.session.stage.anim
        );
        checked += 1;
    }
    assert!(animated, "the panel opening animated the stage");
    assert!(checked > 10, "the photo was drawn while the panel opened");
    assert!(
        rt.state.session.stage.anim.is_none(),
        "the animation settled"
    );
}

struct HeldPhoto {
    bytes: Vec<u8>,
    released: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl rune::FileHandleProvider for HeldPhoto {
    fn reader(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        let _ = self.released.lock().unwrap().recv();
        Ok(Box::new(std::io::Cursor::new(self.bytes.clone())))
    }
}

#[test]
fn the_first_open_shows_opening_instead_of_the_empty_state() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    assert!(texts(&rt).iter().any(|t| t == "No photo yet"));
    let (release, held) = std::sync::mpsc::channel::<()>();
    let photo = HeldPhoto {
        bytes: photo_png(),
        released: Mutex::new(held),
    };
    rt.update(|s, _| {
        s.open(rune::FileHandle::from_provider(
            "photo.png".to_string(),
            photo,
        ))
    });
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.open_in_flight() && rt.state.session.doc.rec().is_none(),
        "the open is still running"
    );
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Opening…"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "No photo yet"), "{shown:?}");
    assert!(rt.find(crate::stage::keys::OPENING_LOADER).is_some());
    drop(release);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    assert!(!texts(&rt).iter().any(|t| t == "Opening…"));
}

#[test]
fn an_export_shows_progress_until_its_bytes_land() {
    let mut rt = opened();
    rt.frame(0.0);
    assert!(
        rt.find(crate::stage::keys::RENDER_INDICATOR).is_none(),
        "idle: no indicator"
    );
    let held = rt.state.engine.get().unwrap().hold_renders();
    export_now(&mut rt);
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.exporting.in_flight());
    assert!(
        rt.find(crate::stage::keys::RENDER_INDICATOR).is_some(),
        "the export shows the corner loader"
    );
    assert_eq!(toast_text(&rt.state), "Exporting…");
    drop(held);
    settle(&mut rt, "exported", |s| !s.exporting.in_flight());
    rt.frame(0.0);
    assert!(
        rt.find(crate::stage::keys::RENDER_INDICATOR).is_none(),
        "the loader goes once the file is written"
    );
}

#[test]
fn instance_dropdown_announces_its_state_and_the_open_instance() {
    fn find<'a>(v: &'a rune::rune_json::Value, key: &str) -> Option<&'a rune::rune_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"].as_array()?.iter().find_map(|c| find(c, key))
    }
    let states = |rt: &Runtime<State>, key: &str| -> (String, Vec<String>) {
        let json = rt.accessibility_json();
        let node = find(&json, key).unwrap_or_else(|| panic!("no a11y node `{key}`"));
        let states = node["states"].as_array().map_or(Vec::new(), |s| {
            s.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });
        (node["role"].as_str().unwrap_or("").to_string(), states)
    };
    let mut rt = opened();
    let tone = ToolId::new("bitmvk.tone");
    rt.update(|s, _| add_tool(s, &tone));
    settle(&mut rt, "tone 1 added", idle);
    let id1 = rt.state.open_committed_tool().expect("tone 1");
    tap(&mut rt, &crate::tool_panel::keys::add_instance(id1));
    settle(&mut rt, "tone 2 added", idle);
    let id2 = rt.state.open_committed_tool().expect("tone 2");

    let (role, st) = states(&rt, "instance-dropdown-bitmvk.tone");
    assert_eq!(role, "button");
    assert!(st.contains(&"collapsed".to_string()), "{st:?}");
    tap(&mut rt, "instance-dropdown-bitmvk.tone");
    let (role, _) = states(&rt, crate::tool_panel::keys::INSTANCE_LIST);
    assert_eq!(role, "radio-group");

    let (role, st2) = states(&rt, &crate::tool_panel::keys::instance_option(id2));
    let (_, st1) = states(&rt, &crate::tool_panel::keys::instance_option(id1));
    assert_eq!(role, "radio-button");
    assert!(st2.contains(&"checked".to_string()), "{st2:?}");
    assert!(st1.contains(&"unchecked".to_string()), "{st1:?}");
    let (role, _) = states(&rt, &crate::tool_panel::keys::instance_delete(id1));
    assert_eq!(role, "button");

    for (key, min_h) in [
        ("instance-dropdown-bitmvk.tone".to_string(), PANEL_HEADER_H),
        (crate::tool_panel::keys::instance_option(id1), 48.0),
        (crate::tool_panel::keys::instance_delete(id1), 48.0),
    ] {
        let rect = element_rect(&rt, &key);
        assert!(rect[2] >= 48.0 && rect[3] >= min_h, "{key}: {rect:?}");
    }
}

#[test]
fn tapping_a_value_label_opens_a_dialog_that_validates_and_applies() {
    let mut rt = opened();
    let exp_path = param_path!("tone.exposure").clone();

    tap(&mut rt, "tool-bitmvk.tone");
    rt.frame(0.5);
    let id = rt.state.session.doc.pending().expect("pending Tone").id();
    tap(
        &mut rt,
        &crate::widgets::keys::value(&param_key(id, &exp_path)),
    );
    let field = rt.state.value_entry.field().cloned().expect("dialog open");
    assert_eq!(field.label, "Exposure");
    assert_eq!(rt.state.value_entry.typed(), "+0");
    assert!(rt.find("value-entry-dialog").is_some());
    assert!(
        rt.find(crate::value_entry::keys::VALUE_ENTRY_FIELD)
            .is_some()
    );
    let range = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::value_entry::keys::VALUE_ENTRY_RANGE))
        .expect("range text");
    assert_eq!(range.text.as_deref(), Some("-5.00 to +5.00 EV"));

    let error = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::value_entry::keys::VALUE_ENTRY_ERROR))
            .and_then(|e| e.text)
    };
    type_value(&mut rt, "abc");
    assert_eq!(error(&rt).as_deref(), Some("Enter a number"));
    tap(&mut rt, "value-entry-ok");
    assert!(
        rt.state.value_entry.is_open(),
        "an invalid value keeps the dialog open"
    );
    type_value(&mut rt, "9");
    assert_eq!(
        error(&rt).as_deref(),
        Some("Must be between -5.00 and +5.00 EV")
    );
    tap(&mut rt, "value-entry-ok");
    assert!(rt.state.value_entry.is_open());
    assert!(
        rt.state.session.doc.pending().is_some(),
        "nothing was written"
    );

    type_value(&mut rt, "+1.5 EV");
    assert_eq!(error(&rt), None);
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed exposure", idle);
    assert!(!rt.state.value_entry.is_open(), "OK closes the dialog");
    assert!(
        rt.state.session.doc.pending().is_none(),
        "the first change commits the instance"
    );
    assert_eq!(instances(&rt.state), [("bitmvk.tone".to_string(), true)]);
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.5));

    rt.update(|s, _| set_param(s, id, &exp_path, 1.504, Progress::Completed));
    settle(&mut rt, "fine exposure", idle);
    tap(
        &mut rt,
        &crate::widgets::keys::value(&param_key(id, &exp_path)),
    );
    assert_eq!(
        rt.state.value_entry.typed(),
        "+1.504",
        "the dialog shows more decimals than the slider label"
    );
    let field = rt.state.value_entry.field().cloned().unwrap();
    assert!(value_entry::check(&rt.state, &field, "1.5 abc").is_err());
    assert_eq!(value_entry::check(&rt.state, &field, "1,5"), Ok(1.5));
    assert_eq!(
        value_entry::check(&rt.state, &field, "1.23456"),
        Ok(1.2346),
        "typed digits past the fourth decimal round"
    );
    let whole = value_entry::ValueField {
        format: crate::value_format::ValueFormat::of(ParamUnit::Kelvin, (2000.0, 50000.0), 0.0),
        ..field
    };
    assert!(value_entry::check(&rt.state, &whole, "6,500").is_err());
    tap(&mut rt, "value-entry-ok");
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.504));
    rt.update(|s, _| set_param(s, id, &exp_path, 1.5, Progress::Completed));
    settle(&mut rt, "exposure restored", idle);

    tap(
        &mut rt,
        &crate::widgets::keys::value(&param_key(id, &exp_path)),
    );
    assert_eq!(rt.state.value_entry.typed(), "+1.5");
    type_value(&mut rt, "-2");
    tap(&mut rt, "value-entry-cancel");
    assert!(!rt.state.value_entry.is_open());
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.5));

    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.white_balance")));
    rt.frame(0.5);
    let wb = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending White Balance")
        .id();
    let temp = param_path!("temperature").clone();
    tap(&mut rt, &crate::widgets::keys::value(&param_key(wb, &temp)));
    assert_eq!(rt.state.value_entry.typed(), "6500");
    type_value(&mut rt, "60000");
    assert_eq!(
        error(&rt).as_deref(),
        Some("Must be between 2000 and 50000 K")
    );
    type_value(&mut rt, "4800 K");
    rt.update(|s, _| value_entry::apply(s));
    settle(&mut rt, "typed temperature", idle);
    assert!(!rt.state.value_entry.is_open());
    assert_eq!(current_scalar(&rt.state, wb, &temp), Some(4800.0));
}

#[test]
fn the_tool_row_stays_at_the_bottom_while_panels_open_resize_and_close() {
    let mut rt = opened();
    let bottom_inset = 24.0;
    rt.set_safe_area([0.0, 0.0, bottom_inset, 0.0]);
    rt.frame(0.5);
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    assert_eq!(
        row[1] + row[3],
        844.0,
        "the row fills down to the window edge"
    );
    let cell = element_rect(&rt, "tool-bitmvk.tone");
    assert!(
        cell[1] + cell[3] <= 844.0 - bottom_inset,
        "its cells stay above the safe area: {cell:?}"
    );
    assert!(cell[2] >= 48.0 && cell[3] >= 48.0, "{cell:?}");

    let check = |rt: &mut Runtime<State>, what: &str, panel_h: f32| {
        let mut animated = false;
        for frame in 0..30 {
            rt.frame(1.0 / 60.0);
            animated |= rt.state.session.stage.anim.is_some();
            assert_eq!(
                element_rect(rt, crate::tool_row::keys::TOOL_ROW),
                row,
                "{what}, frame {frame}: the tool row moved"
            );
            let shell = element_rect(rt, crate::chrome::keys::PANEL_SHELL);
            assert!(
                (shell[1] + shell[3] - row[1]).abs() < 0.5,
                "{what}, frame {frame}: the panel ends at the tool row: {shell:?}"
            );
            let stage = element_rect(rt, crate::stage::keys::PREVIEW_STAGE);
            assert!(
                (stage[1] + stage[3] - shell[1]).abs() < 0.5,
                "{what}, frame {frame}: the photo ends at the panel: {stage:?} {shell:?}"
            );
        }
        assert!(animated, "{what}: the stage resize animates");
        assert!(
            (element_rect(rt, crate::chrome::keys::PANEL_SHELL)[3] - panel_h).abs() < 0.5,
            "{what}"
        );
    };
    tap(&mut rt, "tool-bitmvk.tone");
    check(&mut rt, "open Tone", PANEL_H);
    tap(&mut rt, "tool-bitmvk.color_grading");
    check(
        &mut rt,
        "switch to Color Grading",
        WHEEL_PANEL_H.min((844.0 * crate::chrome::MOST_OF_THE_WINDOW_WITH_A_COLOR_FIELD).floor()),
    );
    close_panel(&mut rt);
    check(&mut rt, "close", 0.0);
}

fn jpeg_export(eng: &prism_core::Engine, rec: &prism_core::edit::EditRecord) -> Vec<u8> {
    let img = eng
        .export_image(
            rec,
            prism_core::ExportEncoder::Format(prism_core::ExportFormat::Png8),
            prism_core::ExportSize::Original,
            None,
        )
        .expect("full-res export");
    prism_core::export::encode(&img, prism_core::ExportFormat::Jpeg { quality: 92 }, None).unwrap()
}
