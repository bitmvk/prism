//! Opening photos (and their failures) and exporting them.

use super::*;

#[test]
fn same_named_photos_get_distinct_ids_and_release_the_previous_source() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "IMG_0001.JPG", photo_png());
    settle(&mut rt, "first photo", |s| s.has_preview && idle(s));
    let eng = rt.state.engine.clone().unwrap();
    let first = rt.state.rec.as_ref().unwrap().source.id.clone();
    assert!(
        first.0.starts_with("photo-"),
        "ids are content-hashed: {first:?}"
    );
    assert_eq!(eng.source_count(), 1);

    // The same display name with different bytes is a different photo.
    open_via(&mut rt, "IMG_0001.JPG", photo_png2());
    settle(&mut rt, "second photo", |s| {
        idle(s) && s.preview.with_rgba(|w, h, _| (w, h)) == Some((240, 160))
    });
    let second = rt.state.rec.as_ref().unwrap().source.id.clone();
    assert_ne!(first, second, "identity follows content, not the name");
    assert_eq!(eng.source_count(), 1, "the first photo was released");
    assert_eq!(rt.state.name, "IMG_0001.JPG", "the display name is kept");
    assert_eq!(rt.state.frame_px, (240, 160));
    assert!(rt.find("status").is_none(), "status bar removed");
}

#[test]
fn export_writes_the_file_straight_to_the_export_location() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "render", idle);
    export_now(&mut rt);
    settle(&mut rt, "written", |s| {
        toast_text(s).starts_with("Exported")
    });
    let files = exported_files(&rt);
    assert_eq!(files.len(), 1, "one file, no save dialog");
    assert!(rt.file_dialog().is_none());
    let f = &files[0];
    let stem = crate::export::stem(&rt.state.name).to_string();
    assert_eq!(f.name, format!("{stem}.jpg"), "named after the photo");
    assert_eq!(f.to, crate::export::ExportLocation::PrismAlbum);
    assert_eq!(f.mime, "image/jpeg");
    assert_eq!(
        toast_text(&rt.state),
        format!("Exported {stem}.jpg to Prism album")
    );
    let saved = image::load_from_memory(&f.bytes).unwrap();
    assert_eq!((saved.width(), saved.height()), (320, 200));

    // Again: the name is taken, so it gets a number.
    export_now(&mut rt);
    settle(&mut rt, "written again", |s| exports_of(s).len() == 2);
    assert_eq!(exported_files(&rt)[1].name, format!("{stem} (1).jpg"));
}

#[test]
fn a_failed_export_never_creates_the_output_file() {
    let mut rt = opened();
    settle(&mut rt, "render", idle);
    // Take the photo's pixels away from the engine: the export render fails, and nothing
    // is written because the file is only created once its bytes exist.
    rt.state.engine.as_ref().unwrap().clear_sources();
    export_now(&mut rt);
    settle(&mut rt, "export failure", |s| {
        toast_text(s).starts_with("Export failed")
    });
    assert!(exported_files(&rt).is_empty(), "no file was created");
}

#[test]
fn early_open_failures_keep_the_current_photo_and_its_edits() {
    let mut rt = opened();
    // An edit on the current photo, landed.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "render", idle);
    let id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.5,
            Quality::Final,
        )
    });
    settle(&mut rt, "render after edit", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edits = instances(&rt.state);

    // An empty file fails before the engine is ever touched: the photo, its edits and
    // its preview stay exactly as they were, and only a transient toast reports it.
    open_via(&mut rt, "empty.png", Vec::new());
    settle(&mut rt, "early open failure", |s| {
        toast_text(s).starts_with("Could not open") && idle(s)
    });
    assert!(
        toast_text(&rt.state).contains("empty"),
        "{:?}",
        rt.state.toast
    );
    assert!(rt.state.rec.is_some(), "the open photo is kept");
    assert_eq!(rt.state.name, "test.png");
    assert_eq!(instances(&rt.state), edits, "the edit stack is kept");
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("tone.exposure"),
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
        rt.state.engine.as_ref().unwrap().source_count(),
        1,
        "the engine still holds the photo's source"
    );

    // The kept photo still edits and renders after the failure.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            -0.5,
            Quality::Final,
        )
    });
    settle(&mut rt, "edit after failure", idle);
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(before, after, "the kept photo still renders edits");
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );
}

#[test]
fn a_decode_failure_after_the_release_clears_the_released_photo() {
    let mut rt = opened();
    open_via(&mut rt, "notes.txt", b"not a photo".to_vec());
    settle(&mut rt, "failed open", |s| {
        toast_text(s).starts_with("Could not open") && idle(s)
    });
    // The open released the previous photo's pixels before decoding, so the app shows
    // the empty state rather than a photo that can no longer render.
    assert!(rt.state.rec.is_none());
    assert!(!rt.state.has_preview);
    // A good photo still opens cleanly afterwards.
    open_via(&mut rt, "again.png", photo_png());
    settle(&mut rt, "recovered", |s| s.has_preview && idle(s));
    assert_eq!(
        rt.state.engine.as_ref().unwrap().source_count(),
        1,
        "only the new photo's source is held"
    );
    assert_eq!(rt.state.frame_px, (320, 200));
}

#[test]
fn a_superseded_open_never_wipes_the_newer_photos_source() {
    let eng = make_engine().expect("GPU");
    let gens = Arc::new(AtomicU64::new(0));
    let lock = Mutex::new(());
    // The current photo, opened as open generation 0.
    let current = open_photo(
        &eng,
        &gens,
        0,
        &lock,
        FileHandle::from_bytes("a.png", photo_png()),
    )
    .expect("open");
    assert_eq!(eng.source_count(), 1);

    // A newer open (generation 1) superseded this one; when the stale worker finally
    // runs it must bail before touching the engine.
    gens.fetch_add(1, Ordering::SeqCst);
    let stale = open_photo(
        &eng,
        &gens,
        0,
        &lock,
        FileHandle::from_bytes("b.png", photo_png2()),
    );
    assert!(stale.is_err(), "the superseded open bails");
    assert_eq!(
        eng.source_count(),
        1,
        "it never cleared or replaced the source"
    );
    // The photo on screen still renders: its source was never released from under it.
    let size = eng
        .render_size(&current.rec, RenderRequest::full(1.0))
        .expect("the current photo's source is intact");
    assert_eq!((size.w, size.h), (320, 200));
}

#[test]
fn a_superseded_open_result_is_ignored() {
    let mut rt = opened();
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let kept = rt.state.rec.as_ref().unwrap().source.id.clone();
    let stale_gen = rt.state.open_gen.load(Ordering::SeqCst);

    // A newer open (or a GPU reset) bumped the generation this answer belongs to.
    rt.update(|s, _| {
        s.open_gen.fetch_add(1, Ordering::SeqCst);
    });
    let stale_rec = EditRecord::new(SourceRef {
        id: SourceId("stale".into()),
        content_hash: 0,
    });
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec: stale_rec.clone(),
            name: "stale.png".into(),
            open_gen: stale_gen,
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    rt.update(|s, _| s.open_result(Err(OpenErr::cleared("stale", stale_gen))));
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    // Neither the success nor the failure of the stale open touched anything.
    assert_eq!(
        rt.state.rec.as_ref().unwrap().source.id,
        kept,
        "the active record is kept"
    );
    assert_eq!(rt.state.name, "test.png");
    assert!(
        !rt.state.rendered.is_pending(),
        "the stale open did not kick off a render"
    );
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "the preview is unchanged"
    );
    assert_eq!(rt.state.frame_px, (320, 200));

    // A current-generation answer still lands.
    rt.update(|s, _| {
        let rec = s.rec.clone().unwrap();
        s.open_result(Ok(Opened {
            rec,
            name: "fresh.png".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "fresh open lands", idle);
    assert_eq!(rt.state.name, "fresh.png");
    assert_eq!(rt.state.frame_px, (320, 200));
}

#[test]
fn panel_opens_only_for_a_tool_stack_or_raw_settings() {
    let id = InstanceId(7);
    let mut s = State::new::<PhoneTest>();
    assert_eq!(panel_view(&s), PanelView::Hidden, "nothing to show");
    s.rec = Some(record_with(id, "builtin.basic"));
    assert_eq!(
        panel_view(&s),
        PanelView::Hidden,
        "a photo alone shows no panel"
    );

    s.selected = Some(id);
    assert_eq!(panel_view(&s), PanelView::Tool(id));

    s.show_stack = true;
    assert_eq!(
        panel_view(&s),
        PanelView::Stack,
        "the stack wins over a tool"
    );

    s.selected = None;
    assert_eq!(panel_view(&s), PanelView::Stack);
    s.show_stack = false;
    assert_eq!(panel_view(&s), PanelView::Hidden);

    s.selected = Some(InstanceId(99));
    assert_eq!(
        panel_view(&s),
        PanelView::Hidden,
        "a stale id shows nothing"
    );
    s.selected = None;

    // RAW is its own entry; without a raw block it cannot show.
    s.raw_open = true;
    assert_eq!(panel_view(&s), PanelView::Hidden);
    let rec = s.rec.as_mut().unwrap();
    rec.raw = Some(prism_core::edit::RawBlock {
        demosaic: Instance {
            id: InstanceId(8),
            tool: ToolId::new("builtin.demosaic.bilinear"),
            tool_version: 1,
            enabled: true,
            params: Params::default(),
            opacity: 1.0,
            blend: Blend::default(),
            name: None,
        },
        tools: Vec::new(),
    });
    assert_eq!(panel_view(&s), PanelView::Raw);
    s.selected = Some(id);
    assert_eq!(
        panel_view(&s),
        PanelView::Tool(id),
        "selecting a tool closes RAW"
    );
}

/// Adds a crop that keeps the left half of the frame, closes its panel and waits for the
/// final render. Returns the geometry instance.
fn crop_to_half(rt: &mut Runtime<State>) -> InstanceId {
    let full_width = preview_width(&rt.state);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let eng = rt.state.engine.clone().unwrap();
    let frame = eng
        .tool_ctx(rt.state.rec.as_ref().unwrap(), id)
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
            &[Seg::Key("crop".into()), Seg::Key("rect".into())],
            ParamValue::Rect(half),
            Quality::Final,
        )
    });
    settle(rt, "cropped render", idle);
    assert_eq!(
        preview_width(&rt.state),
        full_width,
        "while Crop & Rotate is open the preview shows the uncropped photo"
    );
    rt.update(|s, _| s.selected = None);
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
    // End-to-end through the real app: cap at 1 MP, open a 1.2 MP (1200×1000) Bayer DNG.
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt.state.engine.as_ref().unwrap().set_max_megapixels(1);

    open_via(&mut rt, "huge.dng", synthetic_dng(1200, 1000));
    settle(&mut rt, "proxied raw open", |s| s.has_preview && idle(s));
    assert!(rt.find("status").is_none(), "status bar removed");
    assert!(rt.state.toast.is_none(), "no error toast on proxied open");

    let crop = crop_to_half(&mut rt);
    rt.update(|s, _| remove_entry(s, crop));
    settle(&mut rt, "crop removed", idle);

    // Export still produces the full-resolution 1200×1000 JPEG, not the 600×500 proxy.
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.clone().unwrap();
    let jpeg = eng.export_jpeg_bytes(&rec, 92).expect("full-res export");
    let decoded = image::load_from_memory(&jpeg).expect("valid JPEG");
    assert_eq!((decoded.width(), decoded.height()), (1200, 1000));
}

#[test]
fn opening_a_new_photo_resets_the_geometry_panel_tab() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let first = rt.state.selected.expect("geometry selected");
    tap(&mut rt, &format!("tab-{}-geometry", first.0));
    rt.frame(0.0);
    assert_eq!(rt.state.tabs.get(&first), Some(&1), "Geometry tab is open");

    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.name == "second.png" && s.has_preview && idle(s)
    });
    assert!(rt.state.tabs.is_empty(), "per-photo tab state was dropped");
    assert!(rt.state.base_crop_view.is_none());
    assert!(rt.state.wheel_selection.is_empty());

    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added on new photo", idle);
    let second = rt.state.selected.expect("geometry selected again");
    let eng = rt.state.engine.clone().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap();
    assert_eq!(
        active_tab(&rt.state, second, def).unwrap().key,
        "crop",
        "a new photo starts Geometry on Crop & Rotate"
    );
}

/// Opens a portrait (200×320) photo: on a phone it is height-limited, so a panel opening
/// below it shrinks it.
fn portrait_opened() -> Runtime<State> {
    let img = image::RgbImage::from_fn(200, 320, |x, y| {
        image::Rgb([(x * 255 / 199) as u8, (y * 255 / 319) as u8, 90])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "portrait.png", png.into_inner());
    settle(&mut rt, "portrait photo", |s| s.has_preview && idle(s));
    rt
}

#[test]
fn opening_a_panel_never_clips_the_shrinking_photo() {
    use rune::render::KIND_IMAGE;
    let mut rt = portrait_opened();
    rt.frame(0.5);
    let scale = rt.window_scale();
    // The photo is the largest image drawn this frame.
    let photo = |rt: &Runtime<State>| {
        rt.instances
            .iter()
            .filter(|i| i.params[1] == KIND_IMAGE && i.rect[2] >= 40.0 * scale)
            .max_by(|a, b| (a.rect[2] * a.rect[3]).total_cmp(&(b.rect[2] * b.rect[3])))
            .copied()
    };
    // Tap by hand so the tap's own frame is checked too.
    rt.frame(0.0);
    let mut prev_h = photo(&rt).expect("photo drawn before the tap").rect[3];
    let (x, y) = rt.find("tool-builtin.basic").expect("basic tool button");
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    let mut checked = 0;
    let mut animated = false;
    for step in 0..30 {
        rt.frame(1.0 / 60.0);
        animated |= rt.state.stage_anim.is_some();
        let Some(photo) = photo(&rt) else {
            continue;
        };
        let [_, y, _, h] = photo.rect;
        // It shrinks smoothly: no frame jumps it to another size and back.
        assert!(
            h <= prev_h + 1.0 && h >= prev_h * 0.8,
            "frame {step}: photo height jumped {prev_h} -> {h}"
        );
        prev_h = h;
        let [_, cy0, _, cy1] = photo.clip;
        assert!(
            cy0 <= y + 1.0 && cy1 >= y + h - 1.0,
            "frame {step}: clip {cy0}..{cy1} cuts into the photo {y}..{} (stage anim {:?})",
            y + h,
            rt.state.stage_anim
        );
        checked += 1;
    }
    assert!(animated, "the panel opening animated the stage");
    assert!(checked > 10, "the photo was drawn while the panel opened");
    assert!(rt.state.stage_anim.is_none(), "the animation settled");
}

#[test]
fn the_first_open_shows_opening_instead_of_the_empty_state() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    assert!(texts(&rt).iter().any(|t| t == "No photo yet"));
    // Holding the render lock keeps the open worker from finishing.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    open_via(&mut rt, "photo.png", photo_png());
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.open_in_flight && rt.state.rec.is_none(),
        "the open is still running"
    );
    let shown = texts(&rt);
    assert!(shown.iter().any(|t| t == "Opening…"), "{shown:?}");
    assert!(!shown.iter().any(|t| t == "No photo yet"), "{shown:?}");
    assert!(rt.find("opening-loader").is_some());
    drop(held);
    settle(&mut rt, "open", |s| s.has_preview && idle(s));
    assert!(!texts(&rt).iter().any(|t| t == "Opening…"));
}

#[test]
fn an_export_shows_progress_until_its_bytes_land() {
    let mut rt = opened();
    rt.frame(0.0);
    assert!(rt.find("render-indicator").is_none(), "idle: no indicator");
    // Holding the render lock keeps the export worker from finishing.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    export_now(&mut rt);
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.exported.is_pending());
    assert!(
        rt.find("render-indicator").is_some(),
        "the export shows the corner loader"
    );
    assert_eq!(toast_text(&rt.state), "Exporting…");
    drop(held);
    settle(&mut rt, "exported", |s| !s.exported.is_pending());
    rt.frame(0.0);
    assert!(
        rt.find("render-indicator").is_none(),
        "the loader goes once the file is written"
    );
}

#[test]
fn instance_dropdown_announces_its_state_and_the_open_instance() {
    fn find<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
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
    let basic = ToolId::new("builtin.basic");
    rt.update(|s, _| add_tool(s, &basic));
    settle(&mut rt, "basic 1 added", idle);
    let id1 = rt.state.selected.expect("basic 1");
    tap(&mut rt, &format!("add-instance-{}", id1.0));
    settle(&mut rt, "basic 2 added", idle);
    let id2 = rt.state.selected.expect("basic 2");

    let (role, st) = states(&rt, "instance-dropdown-builtin.basic");
    assert_eq!(role, "button");
    assert!(st.contains(&"collapsed".to_string()), "{st:?}");
    // Opening the list makes the panel inert (a modal), so the list is what remains.
    tap(&mut rt, "instance-dropdown-builtin.basic");
    let (role, _) = states(&rt, "instance-list");
    assert_eq!(role, "radio-group");

    let (role, st2) = states(&rt, &format!("instance-option-{}", id2.0));
    let (_, st1) = states(&rt, &format!("instance-option-{}", id1.0));
    assert_eq!(role, "radio-button");
    assert!(st2.contains(&"checked".to_string()), "{st2:?}");
    assert!(st1.contains(&"unchecked".to_string()), "{st1:?}");
    let (role, _) = states(&rt, &format!("instance-delete-{}", id1.0));
    assert_eq!(role, "button");

    // 48 dp targets for the dropdown's rows and their delete buttons; the dropdown itself is a
    // panel-header control, which is 40 dp tall.
    for (key, min_h) in [
        (
            "instance-dropdown-builtin.basic".to_string(),
            PANEL_HEADER_H,
        ),
        (format!("instance-option-{}", id1.0), 48.0),
        (format!("instance-delete-{}", id1.0), 48.0),
    ] {
        let rect = element_rect(&rt, &key);
        assert!(rect[2] >= 48.0 && rect[3] >= min_h, "{key}: {rect:?}");
    }
}

#[test]
fn tapping_a_value_label_opens_a_dialog_that_validates_and_applies() {
    let mut rt = opened();
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];

    // Basic opens pending; its Exposure label opens the dialog prefilled with the label value.
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(0.5);
    let id = rt.state.pending.as_ref().expect("pending Basic").id;
    tap(&mut rt, &format!("{}-value", param_key(id, &exp_path)));
    let field = rt.state.value_entry.clone().expect("dialog open");
    assert_eq!(field.label, "Exposure");
    assert_eq!(rt.state.value_text.text, "0");
    assert!(rt.find("value-entry-dialog").is_some());
    assert!(rt.find("value-entry-field").is_some());
    let range = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("value-entry-range"))
        .expect("range text");
    assert_eq!(range.text.as_deref(), Some("-5 to 5 EV"));

    // Invalid text: an inline error, OK does nothing, the dialog stays open.
    let error = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("value-entry-error"))
            .and_then(|e| e.text)
    };
    type_value(&mut rt, "abc");
    assert_eq!(error(&rt).as_deref(), Some("Enter a number"));
    tap(&mut rt, "value-entry-ok");
    assert!(
        rt.state.value_entry.is_some(),
        "an invalid value keeps the dialog open"
    );
    type_value(&mut rt, "9");
    assert_eq!(error(&rt).as_deref(), Some("Must be between -5 and 5 EV"));
    tap(&mut rt, "value-entry-ok");
    assert!(rt.state.value_entry.is_some());
    assert!(rt.state.pending.is_some(), "nothing was written");

    // A valid value applies through set_param: the pending Basic commits to the stack.
    type_value(&mut rt, "+1.5 EV");
    assert_eq!(error(&rt), None);
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed exposure", idle);
    assert!(rt.state.value_entry.is_none(), "OK closes the dialog");
    assert!(
        rt.state.pending.is_none(),
        "the first change commits the instance"
    );
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.5));

    // OK on the untouched, rounded prefill keeps the exact stored value.
    rt.update(|s, _| set_param(s, id, &exp_path, 1.504, Quality::Final));
    settle(&mut rt, "fine exposure", idle);
    tap(&mut rt, &format!("{}-value", param_key(id, &exp_path)));
    assert_eq!(rt.state.value_text.text, "1.5");
    // A foreign unit or a thousands comma is not a number.
    let field = rt.state.value_entry.clone().unwrap();
    assert!(value_entry::check(&rt.state, &field, "1.5 abc").is_err());
    assert_eq!(value_entry::check(&rt.state, &field, "1,5"), Ok(1.5));
    let whole = value_entry::ValueField {
        units: value_entry::Units {
            decimals: 0,
            ..field.units
        },
        ..field
    };
    assert!(value_entry::check(&rt.state, &whole, "6,500").is_err());
    tap(&mut rt, "value-entry-ok");
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.504));
    rt.update(|s, _| set_param(s, id, &exp_path, 1.5, Quality::Final));
    settle(&mut rt, "exposure restored", idle);

    // Cancel closes without writing.
    tap(&mut rt, &format!("{}-value", param_key(id, &exp_path)));
    assert_eq!(rt.state.value_text.text, "1.5");
    type_value(&mut rt, "-2");
    tap(&mut rt, "value-entry-cancel");
    assert!(rt.state.value_entry.is_none());
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(1.5));

    // Return (the field's submit) applies too, in Kelvin on White Balance.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.white_balance")));
    rt.frame(0.5);
    let wb = rt.state.pending.as_ref().expect("pending White Balance").id;
    let temp = [Seg::Key("temperature".into())];
    tap(&mut rt, &format!("{}-value", param_key(wb, &temp)));
    assert_eq!(rt.state.value_text.text, "6500");
    type_value(&mut rt, "60000");
    assert_eq!(
        error(&rt).as_deref(),
        Some("Must be between 2000 and 50000 K")
    );
    type_value(&mut rt, "4800 K");
    rt.update(|s, _| value_entry::apply(s));
    settle(&mut rt, "typed temperature", idle);
    assert!(rt.state.value_entry.is_none());
    assert_eq!(current_scalar(&rt.state, wb, &temp), Some(4800.0));
}

#[test]
fn the_tool_row_stays_at_the_bottom_while_panels_open_resize_and_close() {
    let mut rt = opened();
    let bottom_inset = 24.0;
    rt.set_safe_area([0.0, 0.0, bottom_inset, 0.0]);
    rt.frame(0.5);
    let row = element_rect(&rt, "tool-row");
    assert_eq!(
        row[1] + row[3],
        844.0,
        "the row fills down to the window edge"
    );
    let cell = element_rect(&rt, "tool-builtin.basic");
    assert!(
        cell[1] + cell[3] <= 844.0 - bottom_inset,
        "its cells stay above the safe area: {cell:?}"
    );
    assert!(cell[2] >= 48.0 && cell[3] >= 48.0, "{cell:?}");

    let check = |rt: &mut Runtime<State>, what: &str, panel_h: f32| {
        let mut animated = false;
        for frame in 0..30 {
            rt.frame(1.0 / 60.0);
            animated |= rt.state.stage_anim.is_some();
            assert_eq!(
                element_rect(rt, "tool-row"),
                row,
                "{what}, frame {frame}: the tool row moved"
            );
            let shell = element_rect(rt, "panel-shell");
            assert!(
                (shell[1] + shell[3] - row[1]).abs() < 0.5,
                "{what}, frame {frame}: the panel ends at the tool row: {shell:?}"
            );
            let stage = element_rect(rt, "preview-stage");
            assert!(
                (stage[1] + stage[3] - shell[1]).abs() < 0.5,
                "{what}, frame {frame}: the photo ends at the panel: {stage:?} {shell:?}"
            );
        }
        assert!(animated, "{what}: the stage resize animates");
        assert!(
            (element_rect(rt, "panel-shell")[3] - panel_h).abs() < 0.5,
            "{what}"
        );
    };
    tap(&mut rt, "tool-builtin.basic");
    check(&mut rt, "open Basic", PANEL_H);
    tap(&mut rt, "tool-builtin.color_grading");
    // At most a third of the window.
    check(
        &mut rt,
        "switch to Color Grading",
        WHEEL_PANEL_H.min((844.0f32 / 3.0).floor()),
    );
    close_panel(&mut rt);
    check(&mut rt, "close", 0.0);
}
