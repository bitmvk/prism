//! Headless tests of the real app: Rune runtime + Prism core on a real (or software) GPU.
//! They drive the same handlers a phone would, by tapping elements by key.

use super::*;
use prism_core::edit::SourceRef;
use prism_core::{Blend, Instance, Params};
use rune::{Env, Runtime};
use std::sync::atomic::Ordering;

/// A 320×200 sRGB test photo with gradients and detail, as PNG bytes.
fn photo_png() -> Vec<u8> {
    let img = image::RgbImage::from_fn(320, 200, |x, y| {
        let w = ((x as f32 * 0.3).sin() * 0.5 + 0.5) * 60.0;
        image::Rgb([
            (x * 255 / 319) as u8,
            (y * 255 / 199) as u8,
            (100.0 + w) as u8,
        ])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

/// A second, different photo (240×160): the same file name, other content.
fn photo_png2() -> Vec<u8> {
    let img = image::RgbImage::from_fn(240, 160, |x, y| {
        image::Rgb([(x * 255 / 239) as u8, (y * 255 / 159) as u8, 60])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn runtime() -> Runtime<State> {
    App::new(app()).headless_runtime((390.0, 844.0), Env::new(true, 3.0))
}

/// Steps frames until `done` holds (background work lands through `poll`).
fn settle(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    for _ in 0..3000 {
        rt.frame(1.0 / 60.0);
        if done(&rt.state) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}; status: {}", rt.state.status);
}

/// No work in flight and every landed answer consumed by `poll` (status updated).
fn idle(s: &State) -> bool {
    !s.rendered.is_pending()
        && !s.opened.is_pending()
        && !s.exported.is_pending()
        && !s.saved.is_pending()
        && !s.status.ends_with('…')
}

fn tap(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

/// Opens `name` with `bytes` through the app's real open path.
fn open_via(rt: &mut Runtime<State>, name: &str, bytes: Vec<u8>) {
    rt.update(|s, _| s.open(FileHandle::from_bytes(name, bytes)));
}

/// Starts the app, waits for the GPU, opens the test photo through the real open path.
fn opened() -> Runtime<State> {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    assert!(
        rt.state.icons.contains_key("builtin.exposure"),
        "tool icons rasterized"
    );
    assert!(
        rt.state.icons.contains_key("ui:stack"),
        "ui icons rasterized"
    );
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "open + first render", |s| s.has_preview && idle(s));
    assert_eq!(
        rt.state.preview.with_rgba(|w, h, _| (w, h)).unwrap(),
        (320, 200)
    );
    rt
}

fn instances(s: &State) -> Vec<(String, bool)> {
    s.rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .filter_map(|e| match e {
            StackEntry::Tool(i) => Some((i.tool.0.clone(), i.enabled)),
            _ => None,
        })
        .collect()
}

#[test]
fn every_offered_tool_has_an_icon_and_builds_controls() {
    let mut rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    let tools: Vec<ToolId> = tool_order(&eng).iter().map(|d| d.id.clone()).collect();
    assert!(tools.len() >= 15, "{tools:?}");
    for t in &tools {
        assert!(
            rt.state.icons.contains_key(&t.0),
            "{t} has no rasterized icon"
        );
    }
    // Add every tool through its icon handler and show its panel: no panics, renders succeed.
    for t in &tools {
        rt.update(|s, _| tap_tool(s, t));
        settle(&mut rt, "render after adding a tool", idle);
        assert!(rt.state.status.contains('×'), "{t}: {}", rt.state.status);
        rt.frame(0.0);
    }
    assert_eq!(instances(&rt.state).len(), tools.len());
}

#[test]
fn tapping_icons_adds_selects_and_edits() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.exposure");
    let id = rt.state.selected.expect("exposure selected");
    assert_eq!(
        instances(&rt.state),
        [("builtin.exposure".to_string(), true)]
    );
    // Tapping again selects the same instance instead of adding another.
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, Some(id));
    settle(&mut rt, "render", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], 1.5));
    settle(&mut rt, "render after edit", idle);
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&after) > mean(&before) + 10.0,
        "exposure brightened the preview"
    );
    // Reset and the enable toggle in the tool header.
    tap(&mut rt, &format!("reset-{}", id.0));
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get::<f32>("exposure"),
        Some(0.0)
    );
    tap(&mut rt, &format!("toggle-tool-{}", id.0));
    assert!(!instances(&rt.state)[0].1);
}

#[test]
fn stack_panel_reorders_hides_and_removes() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.exposure");
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "render", idle);
    assert_eq!(
        instances(&rt.state)
            .iter()
            .map(|i| i.0.as_str())
            .collect::<Vec<_>>(),
        ["builtin.exposure", "builtin.vignette"]
    );
    tap(&mut rt, "stack");
    assert!(rt.state.show_stack);
    let vignette = rt.state.rec.as_ref().unwrap().stack[1].id();
    tap(&mut rt, &format!("up-{}", vignette.0));
    assert_eq!(
        instances(&rt.state)[0].0,
        "builtin.vignette",
        "moved earlier"
    );
    tap(&mut rt, &format!("toggle-{}", vignette.0));
    assert!(!instances(&rt.state)[0].1, "hidden");
    tap(&mut rt, &format!("remove-{}", vignette.0));
    assert_eq!(instances(&rt.state).len(), 1, "removed");
    settle(&mut rt, "render", idle);
    assert!(!rt.state.status.contains("failed"), "{}", rt.state.status);
    tap(&mut rt, "stack-close");
    assert!(!rt.state.show_stack);
}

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
    assert!(rt.state.status.contains("240×160"), "{}", rt.state.status);
}

#[test]
fn stale_render_answers_never_reach_the_preview() {
    let mut rt = opened();
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    // A late answer from before a photo open (generation bump): poll must drop it.
    let stale = rt.state.generation.load(Ordering::SeqCst);
    rt.update(|s, _| {
        s.generation.fetch_add(1, Ordering::SeqCst);
    });
    rt.update(|s, _| {
        s.rendered.request((), move |_| {
            Ok(PreviewOut {
                generation: stale,
                full: (0, 0),
                w: 4,
                h: 4,
                rgba: [255u8, 0, 0, 255].repeat(16),
            })
        })
    });
    settle(&mut rt, "stale answer lands", |s| !s.rendered.is_pending());
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "a stale answer cannot overwrite the preview"
    );

    // A render superseded before it runs skips the GPU work; and whatever it
    // delivers is dropped by generation, so the preview cannot regress either way.
    rt.update(|s, _| s.render());
    rt.update(|s, _| {
        s.generation.fetch_add(1, Ordering::SeqCst);
    });
    for _ in 0..50 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        before,
        "a superseded render cannot overwrite the preview"
    );
}

#[test]
fn a_panicking_worker_surfaces_an_error_instead_of_hanging() {
    let mut rt = opened();
    rt.update(|s, _| {
        s.status = "Rendering…".into();
        s.rendered.request((), move |_| {
            guard(
                || -> Result<PreviewOut, String> { panic!("worker exploded") },
                |e| e,
            )
        });
    });
    settle(&mut rt, "panic surfaces as an error", |s| {
        s.status.contains("worker exploded")
    });
    assert!(
        rt.state.status.starts_with("Render failed"),
        "{}",
        rt.state.status
    );
    assert!(!rt.state.rendered.is_pending(), "the slot settled");
}

#[test]
fn export_renders_jpeg_bytes_before_touching_any_file() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "render", idle);
    tap(&mut rt, "export");
    // The full-resolution render finishes before any dialog or file exists.
    settle(&mut rt, "jpeg rendered", |s| s.pending_jpeg.is_some());
    let jpeg = rt.state.pending_jpeg.clone().unwrap();
    assert!(
        jpeg.starts_with(&[0xFF, 0xD8]) && jpeg.len() > 100,
        "a real JPEG, not an empty file"
    );
    // Only now does the save dialog open.
    for _ in 0..200 {
        rt.frame(1.0 / 60.0);
        if rt.file_dialog().is_some() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(rt.file_dialog().is_some(), "the save dialog is pending");
    let target = FileHandle::from_bytes("out.jpg", Vec::new());
    rt.resolve_file_dialog_handle(Some(target.clone())).unwrap();
    settle(&mut rt, "written", |s| s.status.starts_with("Exported"));
    assert_eq!(rt.state.status, "Exported out.jpg");
    assert!(rt.state.pending_jpeg.is_none());
    let saved = image::load_from_memory(&target.read_bytes().unwrap()).unwrap();
    assert_eq!((saved.width(), saved.height()), (320, 200));
}

#[test]
fn a_failed_export_never_creates_the_output_file() {
    let mut rt = opened();
    settle(&mut rt, "render", idle);
    // Take the photo's pixels away from the engine: the export render fails, but
    // nothing is ever written because the JPEG bytes are never produced.
    rt.state.engine.as_ref().unwrap().clear_sources();
    tap(&mut rt, "export");
    settle(&mut rt, "export failure", |s| {
        s.status.starts_with("Export failed")
    });
    assert!(rt.state.pending_jpeg.is_none(), "no JPEG was produced");
    assert!(!rt.state.saved.is_pending());
    rt.frame(0.0);
    assert!(
        rt.file_dialog().is_none(),
        "no save dialog (and so no file) was ever created"
    );
}

#[test]
fn early_open_failures_keep_the_current_photo_and_its_edits() {
    let mut rt = opened();
    // An edit on the current photo, landed.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "render", idle);
    let id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], 1.5));
    settle(&mut rt, "render after edit", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edits = instances(&rt.state);

    // An empty file fails before the engine is ever touched: the photo, its edits and
    // its preview stay exactly as they were, and only the status bar reports it.
    open_via(&mut rt, "empty.png", Vec::new());
    settle(&mut rt, "early open failure", |s| {
        s.status.starts_with("Could not open") && idle(s)
    });
    assert!(
        rt.state.status.contains("empty"),
        "{}",
        rt.state.status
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
            .get::<f32>("exposure"),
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
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], -0.5));
    settle(&mut rt, "edit after failure", idle);
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(before, after, "the kept photo still renders edits");
    assert!(!rt.state.status.contains("failed"), "{}", rt.state.status);
}

#[test]
fn a_decode_failure_after_the_release_clears_the_released_photo() {
    let mut rt = opened();
    open_via(&mut rt, "notes.txt", b"not a photo".to_vec());
    settle(&mut rt, "failed open", |s| {
        s.status.starts_with("Could not open") && idle(s)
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
    assert!(rt.state.status.contains("320×200"), "{}", rt.state.status);
}

#[test]
fn a_superseded_open_never_wipes_the_newer_photos_source() {
    let eng = make_engine().expect("GPU");
    let gens = Arc::new(AtomicU64::new(0));
    let lock = Mutex::new(());
    // The current photo, opened as open generation 0.
    let current =
        open_photo(&eng, &gens, 0, &lock, FileHandle::from_bytes("a.png", photo_png()))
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
        }))
    });
    rt.update(|s, _| {
        s.open_result(Err(OpenErr::cleared("stale", stale_gen)))
    });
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
    assert!(rt.state.status.contains("320×200"), "{}", rt.state.status);

    // A current-generation answer still lands.
    rt.update(|s, _| {
        let rec = s.rec.clone().unwrap();
        s.open_result(Ok(Opened {
            rec,
            name: "fresh.png".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
        }))
    });
    settle(&mut rt, "fresh open lands", idle);
    assert_eq!(rt.state.name, "fresh.png");
    assert!(rt.state.status.contains("320×200"), "{}", rt.state.status);
}

#[test]
fn stale_export_answers_are_dropped() {
    let mut rt = opened();

    // Bytes from another photo: never the active photo's, so no save dialog.
    rt.update(|s, _| {
        let engine_epoch = s.engine_epoch;
        s.exported.request((), move |_| {
            Ok(ExportOut {
                source_id: SourceId("another-photo".into()),
                name: "another.jpg".into(),
                engine_epoch,
                jpeg: vec![0xFF, 0xD8, 0xFF],
            })
        })
    });
    settle(&mut rt, "stale export lands", |s| !s.exported.is_pending());
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.pending_jpeg.is_none(), "no JPEG is held");
    rt.frame(0.0);
    assert!(rt.file_dialog().is_none(), "no save dialog opened");

    // Same photo, but the engine was reset after the render: the epoch no longer
    // matches, so the bytes are still dropped.
    rt.update(|s, _| {
        let source_id = s.rec.as_ref().unwrap().source.id.clone();
        let stale_epoch = s.engine_epoch;
        s.engine_epoch += 1;
        s.exported.request((), move |_| {
            Ok(ExportOut {
                source_id,
                name: "out.jpg".into(),
                engine_epoch: stale_epoch,
                jpeg: vec![0xFF, 0xD8, 0xFF],
            })
        })
    });
    settle(&mut rt, "stale export lands", |s| !s.exported.is_pending());
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.pending_jpeg.is_none(), "no JPEG is held");
    rt.frame(0.0);
    assert!(rt.file_dialog().is_none(), "no save dialog opened");
}

#[test]
fn raw_mosaic_offers_demosaic_choice() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let cfa = Cfa::bayer("RGGB");
    let data = (0..96 * 64)
        .map(|i| 0.2 + 0.1 * ((i % 7) as f32 / 7.0))
        .collect();
    let rec = eng
        .add_source(SourceImage {
            id: SourceId("raw".into()),
            content_hash: 7,
            size: prism_core::Size::new(96, 64),
            primaries: prism_core::Primaries::REC709,
            pixels: SourcePixels::Mosaic(Mosaic {
                cfa,
                data,
                wb: [2.0, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        })
        .unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
        }))
    });
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let bilinear = ToolId::new("builtin.demosaic.bilinear");
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        s.edit(|rec| eng.set_demosaic(rec, &bilinear).unwrap());
    });
    settle(&mut rt, "render", idle);
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .raw
            .as_ref()
            .unwrap()
            .demosaic
            .tool,
        bilinear
    );
    assert!(!rt.state.status.contains("failed"), "{}", rt.state.status);
}

#[test]
fn nested_bool_params_toggle_on_and_off() {
    let mut s = State::new();
    let id = InstanceId(1);
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("t".into()),
        content_hash: 0,
    });
    // A Bool inside a List of Structs (like per-band controls) and one at the top level.
    let band = ParamValue::Struct(
        [("enabled".to_string(), ParamValue::Bool(false))]
            .into_iter()
            .collect(),
    );
    rec.stack.push(StackEntry::Tool(Instance {
        id,
        tool: ToolId::new("builtin.hsl"),
        tool_version: 1,
        enabled: true,
        params: Params::default()
            .with("bands", ParamValue::List(vec![band]))
            .with("horizontal", ParamValue::Bool(false)),
        opacity: 1.0,
        blend: Blend::default(),
    }));
    s.rec = Some(rec);
    let nested = vec![
        Seg::Key("bands".into()),
        Seg::Index(0),
        Seg::Key("enabled".into()),
    ];
    let top = vec![Seg::Key("horizontal".into())];
    // The Switch handler's exact logic: read, invert, write — twice, so the value
    // toggles both on and off.
    let flip = |s: &mut State, path: &[Seg]| {
        let next = if current_bool(s, id, path) { 0.0 } else { 1.0 };
        set_param(s, id, path, next);
    };
    assert!(!current_bool(&s, id, &nested));
    flip(&mut s, &nested);
    assert!(current_bool(&s, id, &nested), "nested Bool turns on");
    flip(&mut s, &nested);
    assert!(!current_bool(&s, id, &nested), "nested Bool turns off again");
    assert!(!current_bool(&s, id, &top));
    flip(&mut s, &top);
    assert!(current_bool(&s, id, &top), "top-level Bools keep working");
}

#[test]
fn set_at_reaches_nested_values() {
    let mut v = ParamValue::List(vec![ParamValue::Struct(
        [("sat".to_string(), ParamValue::Float(0.0))]
            .into_iter()
            .collect(),
    )]);
    set_at(&mut v, &[Seg::Index(0), Seg::Key("sat".into())], 0.5);
    let ParamValue::List(items) = &v else {
        panic!()
    };
    let ParamValue::Struct(m) = &items[0] else {
        panic!()
    };
    assert_eq!(m["sat"], ParamValue::Float(0.5));
}
