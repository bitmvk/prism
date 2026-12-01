//! Headless tests of the real app: Rune runtime + Prism core on a real (or software) GPU.
//! They drive the same handlers a phone would, by tapping elements by key.

use super::*;
use prism_core::edit::SourceRef;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::ParamSpec;
use prism_core::params::{Curve, RangeVal, WheelVal};
use prism_core::{Blend, Params};
use rune::{Env, Runtime};
use std::sync::OnceLock;
use std::sync::atomic::Ordering;

/// The one GPU device of the whole test binary: under test, `make_engine` builds every
/// engine on it. A device per test is not safe: tests run in parallel, and the Vulkan
/// loader can segfault when one thread names a GPU object (wgpu does in debug builds)
/// while another creates or destroys a Vulkan instance.
pub(super) fn gpu_context() -> Result<GpuContext, String> {
    static GPU: OnceLock<Result<GpuContext, String>> = OnceLock::new();
    GPU.get_or_init(|| GpuContext::headless().map_err(|e| e.to_string()))
        .clone()
}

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
        && !s.settle.is_pending()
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

/// Long edge of the preview pixels currently on screen.
fn preview_long_edge(s: &State) -> u32 {
    s.preview.with_rgba(|w, h, _| w.max(h)).unwrap_or(0)
}

/// Starts the app and opens an 1800×900 photo through the real picker path: its final
/// 1600 px preview and interactive 800 px frames differ in size, and its proxy develop is
/// worth reusing.
fn big_opened() -> Runtime<State> {
    let (w, h) = (1800u32, 900u32);
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let fx = x as f32 / w as f32;
        let fy = y as f32 / h as f32;
        image::Rgb([
            (fx * 255.0) as u8,
            (fy * 255.0) as u8,
            (60.0 + 120.0 * (fx * 0.5 + fy * 0.5)) as u8,
        ])
    });
    let mut png = std::io::Cursor::new(Vec::new());
    img.write_to(&mut png, image::ImageFormat::Png).unwrap();
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "big.png", png.into_inner());
    settle(&mut rt, "big photo", |s| s.has_preview && idle(s));
    assert_eq!(
        preview_long_edge(&rt.state),
        1600,
        "the full preview landed"
    );
    rt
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
    // Tapping the active icon again closes its panel; a third tap selects it again (it is
    // never added twice).
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, None, "the active icon deselects");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, Some(id));
    settle(&mut rt, "render", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], 1.5, Quality::Final));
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
                quality: Quality::Final,
                original: (0, 0),
                editing: None,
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
    rt.update(|s, _| s.render(Quality::Final));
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
fn interactive_frames_are_smaller_and_reuse_the_proxy() {
    let mut rt = big_opened();
    let eng = rt.state.engine.clone().unwrap();
    let before = eng.debug_stats();
    assert!(before.proxy_builds >= 1, "the first preview built a proxy");
    assert!(before.proxy_bytes > 0);

    // Every interactive frame renders at half the final long edge, from the same proxy:
    // no new develop, so the expensive raw path is paid once.
    for i in 0..3 {
        rt.update(|s, _| s.edit(Quality::Interactive, |_| {}));
        settle(&mut rt, "interactive frame", |s| {
            preview_long_edge(s) == 800
        });
        assert_eq!(preview_long_edge(&rt.state), 800, "frame {i} is coarse");
        let d = eng.debug_stats();
        assert_eq!(d.proxy_builds, before.proxy_builds, "no proxy rebuild");
        assert_eq!(d.proxy_bytes, before.proxy_bytes);
    }

    // The release renders the full frame from the same proxy again.
    rt.update(|s, _| s.edit(Quality::Final, |_| {}));
    settle(&mut rt, "final frame", idle);
    assert_eq!(preview_long_edge(&rt.state), 1600);
    assert_eq!(
        eng.debug_stats().proxy_builds,
        before.proxy_builds,
        "the final frame reused the proxy too"
    );
}

#[test]
fn a_late_interactive_frame_never_replaces_the_final() {
    let mut rt = big_opened();
    // A coarse frame while the gesture is live.
    rt.update(|s, _| s.edit(Quality::Interactive, |_| {}));
    settle(&mut rt, "interactive frame", |s| {
        preview_long_edge(s) == 800
    });
    let interactive_gen = rt.state.generation.load(Ordering::SeqCst);

    // Release: the final frame is requested and lands.
    rt.update(|s, _| s.edit(Quality::Final, |_| {}));
    settle(&mut rt, "final frame", idle);
    assert_eq!(preview_long_edge(&rt.state), 1600);
    let final_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    // The superseded interactive answer lands late: it must not overwrite the final frame,
    // nor start the settle fallback that would render the photo again.
    assert!(interactive_gen < rt.state.generation.load(Ordering::SeqCst));
    rt.update(|s, _| {
        s.rendered.request((), move |_| {
            Ok(PreviewOut {
                generation: interactive_gen,
                quality: Quality::Interactive,
                original: (1800, 900),
                editing: None,
                w: 4,
                h: 4,
                rgba: [255u8, 0, 0, 255].repeat(16),
            })
        })
    });
    settle(&mut rt, "late interactive lands", |s| {
        !s.rendered.is_pending()
    });
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert_eq!(preview_long_edge(&rt.state), 1600, "the final stays");
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        final_pixels,
        "a late interactive answer cannot replace the final frame"
    );
    assert!(!rt.state.settle.is_pending());
}

#[test]
fn a_geometry_drag_reuses_the_proxy() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.rotate")));
    settle(&mut rt, "rotate added", idle);
    let id = rt.state.selected.expect("rotate selected");
    let eng = rt.state.engine.clone().unwrap();
    let before = eng.debug_stats().proxy_builds;

    // Rotating changes the output frame's bounds (and therefore its scale), yet coarse
    // interactive renders during a drag must still reuse the cached proxy without rebuilding.
    for angle in [3.0f32, 7.0, 12.0] {
        rt.update(|s, _| {
            set_param(
                s,
                id,
                &[Seg::Key("angle".into())],
                angle,
                Quality::Interactive,
            )
        });
        settle(&mut rt, "interactive rotate", |s| {
            preview_long_edge(s) == 800
        });
        assert_eq!(
            eng.debug_stats().proxy_builds,
            before,
            "interactive rotate at {angle}° must not rebuild the proxy"
        );
    }

    // Releasing renders the full 1600 px frame.
    rt.update(|s, _| set_param(s, id, &[Seg::Key("angle".into())], 12.0, Quality::Final));
    settle(&mut rt, "final rotate", idle);
    assert_eq!(preview_long_edge(&rt.state), 1600);
}

#[test]
fn a_final_render_after_a_burst_of_interactive_edits_always_lands() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let eng = rt.state.engine.clone().unwrap();
    let before = eng.debug_stats().proxy_builds;

    // Issue several interactive edits back-to-back (without waiting for them to finish)
    // followed immediately by a Final release: the Final must never be dropped in favour
    // of a stale interactive job and must be the last frame applied.
    rt.update(|s, _| {
        for v in [0.2f32, 0.5, 0.9, 1.3] {
            set_param(
                s,
                id,
                &[Seg::Key("exposure".into())],
                v,
                Quality::Interactive,
            );
        }
        set_param(s, id, &[Seg::Key("exposure".into())], 1.5, Quality::Final);
    });
    settle(&mut rt, "final after burst", idle);
    assert_eq!(preview_long_edge(&rt.state), 1600, "final frame landed");
    assert_eq!(
        eng.debug_stats().proxy_builds,
        before,
        "burst + final reused the proxy"
    );
}

#[test]
fn a_slider_drag_renders_coarse_and_its_release_renders_final() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure", idle);
    let id = rt.state.selected.expect("exposure selected");
    rt.frame(0.0);
    let (x, y) = rt
        .find(&param_key(id, &[Seg::Key("exposure".into())]))
        .expect("exposure slider");
    // Press, move (the slider's live changes), then release: `done` is true only on Up.
    rt.pointer_down(x, y);
    rt.pointer_move(x + 30.0, y);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "coarse during the drag", |s| {
        preview_long_edge(s) == 800
    });
    rt.pointer_up(x + 30.0, y);
    settle(&mut rt, "full after release", idle);
    assert_eq!(preview_long_edge(&rt.state), 1600, "release renders final");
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
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], 1.5, Quality::Final));
    settle(&mut rt, "render after edit", idle);
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let edits = instances(&rt.state);

    // An empty file fails before the engine is ever touched: the photo, its edits and
    // its preview stay exactly as they were, and only the status bar reports it.
    open_via(&mut rt, "empty.png", Vec::new());
    settle(&mut rt, "early open failure", |s| {
        s.status.starts_with("Could not open") && idle(s)
    });
    assert!(rt.state.status.contains("empty"), "{}", rt.state.status);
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
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], -0.5, Quality::Final));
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
        .add_source(SourceImage::new(
            SourceId("raw".into()),
            7,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa,
                data,
                wb: [2.0, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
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
        s.edit(Quality::Final, |rec| {
            eng.set_demosaic(rec, &bilinear).unwrap()
        });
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

    // RAW settings have their own tool-bar entry, and closing them hides the panel.
    rt.frame(0.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-raw");
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    settle(&mut rt, "raw render", idle);
    tap(&mut rt, "raw-close");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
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
        set_param(s, id, path, next, Quality::Final);
    };
    assert!(!current_bool(&s, id, &nested));
    flip(&mut s, &nested);
    assert!(current_bool(&s, id, &nested), "nested Bool turns on");
    flip(&mut s, &nested);
    assert!(
        !current_bool(&s, id, &nested),
        "nested Bool turns off again"
    );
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

/// A record with one tool instance, for panel-state tests that never touch the GPU.
fn record_with(id: InstanceId, tool: &str) -> EditRecord {
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("panel-test".into()),
        content_hash: 0,
    });
    rec.stack.push(StackEntry::Tool(Instance {
        id,
        tool: ToolId::new(tool),
        tool_version: 1,
        enabled: true,
        params: Params::default(),
        opacity: 1.0,
        blend: Blend::default(),
    }));
    rec
}

#[test]
fn panel_opens_only_for_a_tool_stack_or_raw_settings() {
    let id = InstanceId(7);
    let mut s = State::new();
    assert_eq!(panel_view(&s), PanelView::Hidden, "nothing to show");
    s.rec = Some(record_with(id, "builtin.exposure"));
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

#[test]
fn the_panel_appears_and_disappears_from_real_taps() {
    let mut rt = opened();
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.exposure");
    let id = rt.state.selected.expect("exposure selected");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, &format!("reset-{}", id.0)); // a second tap on the icon is not needed
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "icon closes");
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, "panel-close");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "× closes");
    assert_eq!(rt.state.selected, None);
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    tap(&mut rt, "stack-close");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

/// A tool with every parameter kind that has a reset control, each with a schema default
/// that differs from the kind's zero value. Temperature is a real built-in parameter.
fn every_kind_tool() -> ToolDef {
    let mut tools = prism_tools::tools().into_iter();
    let mut def = tools.find(|d| d.id.0 == "builtin.crop").unwrap();
    let temperature = prism_tools::tools()
        .into_iter()
        .find(|d| d.id.0 == "builtin.white_balance")
        .and_then(|d| d.params.into_iter().find(|p| p.key == "temperature"))
        .unwrap();
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        group: None,
    };
    let float = ParamKind::Float {
        default: 2.5,
        min: -10.0,
        max: 10.0,
        soft: None,
        unit: Unit::None,
    };
    def.params = vec![
        temperature,
        spec("float", float.clone()),
        spec(
            "int",
            ParamKind::Int {
                default: 3,
                min: 0,
                max: 9,
            },
        ),
        spec("angle", ParamKind::Angle { default: 12.0 }),
        spec(
            "struct",
            ParamKind::Struct {
                fields: vec![spec("inner", float)],
            },
        ),
        spec(
            "range",
            ParamKind::Range {
                default: RangeVal {
                    lo: 0.2,
                    hi: 0.8,
                    feather: 0.1,
                },
            },
        ),
        spec(
            "wheel",
            ParamKind::Wheel {
                default: WheelVal {
                    hue: 120.0,
                    sat: 0.4,
                    lum: -0.2,
                },
            },
        ),
        spec(
            "curve",
            ParamKind::Curve {
                default: Curve::flat(0.35),
                periodic: false,
            },
        ),
        spec(
            "matrix",
            ParamKind::Matrix3 {
                default: Mat3([[1.0, 0.25, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]),
            },
        ),
        spec(
            "color",
            ParamKind::Color {
                default: [0.25, 0.5, 0.75],
                picker: true,
            },
        ),
        spec(
            "point",
            ParamKind::Point {
                default: Pt::new(50.0, 50.0),
            },
        ),
        spec(
            "rect",
            ParamKind::Rect {
                default: Rect::new(Pt::new(60.0, 60.0), Pt::new(90.0, 90.0)),
            },
        ),
    ];
    def
}

/// The panel's controls for [`every_kind_tool`], under a 200×200 pt stand-in for the photo
/// (a 100×100 frame) carrying the on-canvas handles: the app's widgets without a GPU.
fn every_kind_view(s: &State, _: &mut Cx<State>) -> El {
    let k = Kit::neutral(true);
    let def = every_kind_tool();
    let rec = s.rec.as_ref().unwrap();
    let inst = rec.find(InstanceId(1)).unwrap();
    let ctl = Ctl {
        k: &k,
        id: inst.id,
        width: 330.0,
        scale: 1.0,
        state: s,
    };
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    let handles = widgets::on_canvas(inst.id, rec, &def, frame, 1.0).unwrap();
    let mut c = col()
        .w_full()
        .gap(14.0)
        .child(el().size(200.0, 200.0).child(handles));
    for child in ctl.tool_params(&def, inst) {
        c = c.child(child);
    }
    c
}

#[test]
fn double_tap_defaults_come_from_each_param_kind() {
    use ParamValue as V;
    let id = InstanceId(1);
    let key = |k: &str| Seg::Key(k.into());
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    // Every parameter starts away from its default.
    let mut rec = record_with(id, "builtin.crop");
    let point = Pt::new(25.0, 75.0);
    let rect = Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0));
    rec.find_mut(id).unwrap().params = Params::default()
        .with("temperature", V::Float(4000.0))
        .with("float", V::Float(-4.0))
        .with("int", V::Int(8))
        .with("angle", V::Float(-90.0))
        .with(
            "struct",
            V::Struct([("inner".to_string(), V::Float(-4.0))].into()),
        )
        .with("range", range(0.4, 0.6, 0.3))
        .with("wheel", wheel(10.0, 0.9, 0.5))
        .with("curve", V::Curve(Curve::flat(0.9)))
        .with("matrix", V::Matrix3(Mat3([[0.5; 3]; 3])))
        .with("color", V::Color([0.9, 0.1, 0.1]))
        .with("point", V::Point(point))
        .with("rect", V::Rect(rect));
    let spec = AppSpec {
        init: State::new,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    rt.update(|s, _| s.rec = Some(rec));

    // Two quick taps on `at(element centre)`; the value at `path` must become `want`.
    let mut resets = |element: String, offset: [f32; 2], path: &[Seg], want: ParamValue| {
        // Let any earlier tap age out, so clicks are counted from one again.
        rt.frame(1.0);
        let (x, y) = rt
            .find(&element)
            .unwrap_or_else(|| panic!("no element `{element}`"));
        assert_ne!(
            current_value(&rt.state, id, path),
            Some(&want),
            "{element} starts away from the default"
        );
        for _ in 0..2 {
            rt.pointer_down(x + offset[0], y + offset[1]);
            rt.pointer_up(x + offset[0], y + offset[1]);
            rt.frame(1.0 / 60.0);
        }
        assert_eq!(
            current_value(&rt.state, id, path),
            Some(&want),
            "{element} resets to the schema default"
        );
    };
    let centre = [0.0, 0.0];
    let at = |path: &[Seg]| param_key(id, path);

    // Scalar sliders, including the real white-balance schema and a nested field. Off-centre
    // taps, so the tap's own value differs from the default being restored.
    let off = [60.0, 0.0];
    for (path, want) in [
        (vec![key("temperature")], V::Float(6500.0)),
        (vec![key("float")], V::Float(2.5)),
        (vec![key("int")], V::Int(3)),
        (vec![key("angle")], V::Float(12.0)),
    ] {
        resets(at(&path), off, &path, want);
    }
    // A component slider (and the nested one) reads back through its containing value.
    let nested = [key("struct"), key("inner")];
    resets(at(&nested), off, &nested, V::Float(2.5));
    let feather = [key("range"), Seg::Comp(2)];
    resets(at(&feather), off, &feather, range(0.4, 0.6, 0.1));
    let path = [key("range")];
    resets(
        format!("{}-bar", at(&path)),
        off,
        &path,
        range(0.2, 0.8, 0.1),
    );
    let lum = [key("wheel"), Seg::Comp(2)];
    resets(at(&lum), off, &lum, wheel(10.0, 0.9, -0.2));
    let path = [key("wheel")];
    resets(
        format!("{}-disc", at(&path)),
        [30.0, -20.0],
        &path,
        wheel(120.0, 0.4, -0.2),
    );
    let path = [key("curve")];
    resets(
        format!("{}-graph", at(&path)),
        centre,
        &path,
        V::Curve(Curve::flat(0.35)),
    );
    let path = [key("matrix")];
    resets(
        format!("{}-4", at(&path)),
        centre,
        &path,
        V::Matrix3(Mat3([[1.0, 0.25, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]])),
    );
    // The colour control resets from its button.
    let path = [key("color")];
    resets(
        format!("{}-reset", at(&path)),
        centre,
        &path,
        V::Color([0.25, 0.5, 0.75]),
    );
    // On-canvas handles sit at twice their frame position from the stand-in's top left.
    let handle = |p: Pt| [p.x * 2.0 - 100.0, p.y * 2.0 - 100.0];
    resets(
        "on-canvas".into(),
        handle(point),
        &[key("point")],
        V::Point(Pt::new(50.0, 50.0)),
    );
    resets(
        "on-canvas".into(),
        handle(rect.min),
        &[key("rect")],
        V::Rect(Rect::new(Pt::new(60.0, 60.0), Pt::new(90.0, 90.0))),
    );
}

#[test]
fn wheel_and_curve_math_maps_values() {
    let center = [50.0, 50.0];
    let radius = 40.0;
    let (hue, sat) = widgets::wheel_from_point(90.0, 50.0, center, radius);
    assert!((hue - 0.0).abs() < 1e-4, "right edge is 0°: {hue}");
    assert!((sat - 1.0).abs() < 1e-4);
    let (hue, sat) = widgets::wheel_from_point(50.0, 10.0, center, radius);
    assert!((hue - 90.0).abs() < 1e-4, "up is 90°: {hue}");
    assert!((sat - 1.0).abs() < 1e-4);
    let (hue, sat) = widgets::wheel_from_point(50.0, 50.0, center, radius);
    assert_eq!((hue, sat), (0.0, 0.0), "the centre has no saturation");

    for (h, s) in [(0.0, 1.0), (90.0, 0.5), (210.0, 0.25), (359.0, 0.9)] {
        let at = widgets::wheel_point(h, s, center, radius);
        let (h2, s2) = widgets::wheel_from_point(at[0], at[1], center, radius);
        assert!(
            (h - h2).abs() < 0.01 || (h - h2).abs() > 359.99,
            "{h} -> {h2}"
        );
        assert!((s - s2).abs() < 1e-4, "{s} -> {s2}");
    }

    let rect = widgets::curve_graph_rect(228.0, 180.0);
    let (x, y) = widgets::curve_local_value(rect[0], rect[1] + rect[3], rect);
    assert_eq!((x, y), (0.0, 0.0), "bottom-left is (0, 0)");
    let (x, y) =
        widgets::curve_local_value(rect[0] + rect[2] * 0.25, rect[1] + rect[3] * 0.25, rect);
    assert!((x - 0.25).abs() < 1e-5 && (y - 0.75).abs() < 1e-5);
    let at = widgets::curve_value_local(0.25, 0.75, rect);
    assert!((at[0] - (rect[0] + rect[2] * 0.25)).abs() < 1e-5);
    assert!((at[1] - (rect[1] + rect[3] * 0.25)).abs() < 1e-5);

    let c = Curve::identity();
    assert_eq!(
        widgets::nearest_curve_point(
            &c,
            widgets::curve_value_local(0.0, 0.0, rect)[0],
            widgets::curve_value_local(0.0, 0.0, rect)[1],
            rect,
            10.0
        ),
        Some(0)
    );
    assert_eq!(
        widgets::nearest_curve_point(&c, rect[0] + rect[2] * 0.5, rect[1], rect, 10.0),
        None
    );
}

/// OKLab distance ×100 between two encoded sRGB colours.
fn oklab_distance(a: [f32; 3], b: [f32; 3]) -> f32 {
    let lab = |srgb: [f32; 3]| {
        let color = rune::Color {
            r: rune::color::srgb_decode(srgb[0]),
            g: rune::color::srgb_decode(srgb[1]),
            b: rune::color::srgb_decode(srgb[2]),
            a: 1.0,
        };
        let [l, a, b, _] = color.to_oklab();
        [l, a, b]
    };
    let (a, b) = (lab(a), lab(b));
    100.0 * ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt()
}

#[test]
fn wheel_reference_matches_the_measured_samples() {
    // docs/research/reference-wheel-samples.json: 144 5×5 averages from the reference wheel,
    // as [hue°, radius fraction, sRGB bytes]. Hue is counter-clockwise from +x.
    let samples: Vec<(f32, f32, [u8; 3])> = serde_json::from_str(include_str!(
        "../../../docs/research/reference-wheel-samples.json"
    ))
    .expect("the reference sample fixture parses");
    assert_eq!(samples.len(), 144);
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for &(hue, radius, want) in &samples {
        let want = want.map(|v| v as f32 / 255.0);
        let de = oklab_distance(widgets::wheel_srgb(hue, radius), want);
        total += de;
        worst = worst.max(de);
    }
    let mean = total / samples.len() as f32;
    assert!(mean <= 3.0, "mean ΔE {mean:.2} over the reference samples");
    assert!(
        worst <= 8.0,
        "worst ΔE {worst:.2} over the reference samples"
    );
}

/// HSV hue in degrees of an encoded sRGB colour with some chroma.
fn hsv_hue([r, g, b]: [f32; 3]) -> f32 {
    let max = r.max(g).max(b);
    let chroma = max - r.min(g).min(b);
    let sector = if max == r {
        (g - b) / chroma
    } else if max == g {
        2.0 + (b - r) / chroma
    } else {
        4.0 + (r - g) / chroma
    };
    (sector * 60.0).rem_euclid(360.0)
}

/// Signed shortest turn from `b` to `a`, in degrees.
fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

#[test]
fn wheel_hue_is_the_angle() {
    // Even hue spacing: the colour baked at any screen angle (counter-clockwise from +x) has
    // that angle as its HSV hue, which is the number the tool stores.
    let size = 672u32;
    let r = size as f32 * 0.5;
    let pixels = widgets::bake_wheel(size);
    let mut worst = 0.0f32;
    let read = pixels.with_rgba(|w, _, rgba| {
        for ring in [0.5, 0.75, 0.95] {
            for degrees in 0..360 {
                let a = (degrees as f32).to_radians();
                let x = (r + a.cos() * ring * r) as u32;
                let y = (r - a.sin() * ring * r) as u32;
                let i = ((y * w + x) * 4) as usize;
                let rgb = [0, 1, 2].map(|c| rgba[i + c] as f32 / 255.0);
                // The angle of the sampled pixel's centre, not the requested one.
                let (dx, dy) = (x as f32 + 0.5 - r, y as f32 + 0.5 - r);
                let angle = (-dy).atan2(dx).to_degrees();
                worst = worst.max(hue_difference(hsv_hue(rgb), angle).abs());
            }
        }
    });
    assert!(read.is_some(), "baked pixels are readable");
    assert!(worst < 1.5, "a baked hue is {worst:.2}° off its angle");
}

/// OKLab of an encoded sRGB colour.
fn oklab_of(srgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = srgb.map(rune::color::srgb_decode);
    let [l, a, b, _] = rune::Color { r, g, b, a: 1.0 }.to_oklab();
    [l, a, b]
}

/// OKLab hue of an encoded sRGB colour, in degrees.
fn oklab_hue(srgb: [f32; 3]) -> f32 {
    let [_, a, b] = oklab_of(srgb);
    b.atan2(a).to_degrees()
}

#[test]
fn wheel_hue_ramp_is_the_applied_tint() {
    // Colour under the puck = applied tint, measured through the engine: a grey photo graded
    // with a wheel at `hue` moves toward the OKLab hue of the wheel's saturated colour there.
    let eng = make_engine().expect("GPU");
    let mut rec = eng
        .add_source(prism_core::io::SourceImage::new(
            SourceId("grey".into()),
            1,
            prism_core::Size::new(16, 16),
            prism_core::Primaries::REC709,
            prism_core::io::SourcePixels::Rgb(vec![[0.2, 0.2, 0.2, 1.0]; 16 * 16]),
        ))
        .unwrap();
    rec.output = prism_core::OutputTarget {
        bit_depth: prism_core::BitDepth::U16,
        ..Default::default()
    };
    let rendered = |rec: &EditRecord| {
        let pixels = eng.render_pixels(rec, RenderRequest::full(1.0)).unwrap().0;
        let [r, g, b, _] = pixels.data[0];
        oklab_of([r, g, b])
    };
    let [_, base_a, base_b] = rendered(&rec);
    let def = eng
        .registry()
        .tool(&ToolId::new("builtin.color_grading"))
        .unwrap()
        .clone();
    for degrees in (0..360).step_by(5) {
        let hue = degrees as f32;
        let mut inst = rec.instance(&def);
        let wheel = WheelVal {
            hue,
            sat: 1.0,
            lum: 0.0,
        };
        inst.params.set("midtones", wheel);
        rec.stack = vec![StackEntry::Tool(inst)];
        let [_, a, b] = rendered(&rec);
        let applied = (b - base_b).atan2(a - base_a).to_degrees();
        let drawn = oklab_hue(widgets::hue_srgb(hue));
        assert!(
            hue_difference(applied, drawn).abs() < 0.1,
            "at {hue}° the wheel shows {drawn:.2}° and the tool applies {applied:.2}°"
        );
    }
}

#[test]
fn wheel_rim_stays_near_the_applied_tint() {
    // The rim is that saturated colour under the fitted saturation and value, which leave the
    // HSV hue alone. The value hardly moves the OKLab hue, but a saturation below 1 mixes in
    // white in encoded sRGB, which bends it: about 1° on average, and up to 6° in azure-blue.
    let mut total = 0.0f32;
    let mut worst = 0.0f32;
    for degrees in 0..360 {
        let hue = degrees as f32;
        let rim = widgets::wheel_srgb(hue, 1.0);
        let ramp = widgets::hue_srgb(hue);
        assert!(
            hue_difference(hsv_hue(rim), hsv_hue(ramp)).abs() < 0.01,
            "the fitted shaping changed the HSV hue at {hue}°"
        );
        let off = hue_difference(oklab_hue(rim), oklab_hue(ramp)).abs();
        total += off;
        worst = worst.max(off);
    }
    let mean = total / 360.0;
    assert!(
        mean < 1.3,
        "the rim looks {mean:.2}° off its tint on average"
    );
    assert!(worst < 6.5, "the rim looks up to {worst:.2}° off its tint");
}

#[test]
fn wheel_has_no_ridges_at_the_hue_corners() {
    // A plain HSV ramp turns sharply every 60°, which shows as spokes from the centre. Colour
    // against angle has to bend gently instead: the second difference over 1° steps stays small.
    let sharpest = |colour: &dyn Fn(f32) -> [f32; 3]| {
        (0..1440)
            .map(|i| {
                let hue = i as f32 * 0.25;
                let [before, at, after] = [hue - 1.0, hue, hue + 1.0].map(colour);
                (0..3)
                    .map(|c| (before[c] - 2.0 * at[c] + after[c]).abs())
                    .fold(0.0, f32::max)
            })
            .fold(0.0, f32::max)
    };
    // The rounded ramp peaks at 1/900 per channel; a plain HSV corner gives 1/60.
    let ramp = sharpest(&widgets::hue_srgb);
    assert!(ramp < 0.0015, "the hue ramp bends by {ramp} per degree²");
    // On the disc the sharpest bend left is 0.004, where the fitted saturation clips at 1; the
    // plain ramp reached 0.014 on the rim.
    for radius in [0.25, 0.5, 0.75, 1.0] {
        let disc = sharpest(&|hue| widgets::wheel_srgb(hue, radius));
        assert!(disc < 0.005, "the disc bends by {disc} at radius {radius}");
    }
}

#[test]
fn wheel_centre_is_white_and_colours_stay_in_gamut() {
    // The centre is white, which makes the puck's dark dot legible there at any hue.
    for hue in [0.0, 90.0, 210.0, 359.0] {
        let [l, a, b, _] = widgets::wheel_color(hue, 0.0).to_oklab();
        assert!(l > 0.999, "centre lightness at {hue}°: {l}");
        assert!(
            a.abs() < 1e-4 && b.abs() < 1e-4,
            "centre is neutral: {a} {b}"
        );
        assert_eq!(widgets::wheel_srgb(hue, 0.0), [1.0; 3]);
    }

    // HSV with S,V in 0..1 cannot leave sRGB, but sweep anyway so a future fit change
    // cannot start clipping flats into the rim.
    for hue in (0..360).step_by(5) {
        for sat in [0.0, 0.25, 0.5, 0.75, 1.0] {
            for v in widgets::wheel_srgb(hue as f32, sat) {
                assert!(
                    (-1e-4..=1.000_1).contains(&v),
                    "hue {hue} sat {sat} left sRGB: {v}"
                );
            }
        }
    }
}

#[test]
fn wheel_disc_has_no_colour_seams() {
    // Bake at the 224 pt disc's 3× physical size and check every right/down neighbour inside
    // the antialiased rim. The Bayer dither adds at most an LSB; the rest is the fitted
    // gradient, which changes by under two levels per pixel everywhere, the centre included.
    let size = 672;
    let pixels = widgets::bake_wheel(size);
    let mut worst = 0u8;
    let mut at = (0u32, 0u32);
    let read = pixels.with_rgba(|w, h, rgba| {
        let px = |x: u32, y: u32| {
            let i = ((y * w + x) * 4) as usize;
            [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
        };
        for y in 1..h - 1 {
            for x in 1..w - 1 {
                let p = px(x, y);
                if p[3] != 255 {
                    continue;
                }
                for (nx, ny) in [(x + 1, y), (x, y + 1)] {
                    let q = px(nx, ny);
                    if q[3] != 255 {
                        continue;
                    }
                    let d = (0..3).map(|c| p[c].abs_diff(q[c])).max().unwrap();
                    if d > worst {
                        worst = d;
                        at = (x, y);
                    }
                }
            }
        }
    });
    assert!(read.is_some(), "baked pixels are readable");
    assert!(worst <= 3, "adjacent pixels differ by {worst} at {at:?}");
}

#[test]
fn a_late_startup_engine_does_not_reset_an_open_photos_status() {
    let mut rt = opened();
    assert!(rt.state.status.contains("320×200"), "{}", rt.state.status);
    let before = rt.state.status.clone();
    // The desktop scene used to race setup this way: a startup answer landed after the
    // scene's photo was open and told the user to open one.
    let eng = rt.state.engine.clone().unwrap();
    rt.update(|s, _| {
        s.startup.request((), move |_| Ok(eng));
    });
    settle(&mut rt, "late startup", idle);
    assert_eq!(rt.state.status, before, "the open photo keeps its status");
    assert!(rt.state.rec.is_some());
}

#[test]
fn wheel_group_selection_is_remembered_per_tool_instance() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let first = rt.state.selected.expect("color grading selected");
    assert_eq!(
        rt.state.wheel_pick(first, "", 3),
        0,
        "first wheel by default"
    );

    // One wheel at a time: only the selected wheel's disc is in the tree.
    rt.frame(0.0);
    assert!(rt.find(&format!("p{}-shadows-disc", first.0)).is_some());
    assert!(rt.find(&format!("p{}-midtones-disc", first.0)).is_none());

    tap(&mut rt, &widgets::wheel_swatch_key(first, &[], 1));
    assert_eq!(rt.state.wheel_pick(first, "", 3), 1);
    rt.frame(0.0);
    assert!(
        rt.find(&format!("p{}-shadows-disc", first.0)).is_none(),
        "the previously shown wheel is replaced, not stacked"
    );
    assert!(rt.find(&format!("p{}-midtones-disc", first.0)).is_some());

    // A second instance of the same tool starts on its own first wheel.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "second color grading", idle);
    let second = rt.state.selected.expect("second instance selected");
    assert_ne!(first, second);
    assert_eq!(rt.state.wheel_pick(second, "", 3), 0);
    assert_eq!(
        rt.state.wheel_pick(first, "", 3),
        1,
        "the first instance keeps its selection"
    );
}

#[test]
fn wheel_double_tap_resets_to_default() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    rt.frame(0.0);
    let (cx, cy) = rt
        .find(&format!("p{}-shadows-disc", id.0))
        .expect("shadows disc");
    let path = [Seg::Key("shadows".into())];
    // Drag off-centre so hue and sat move away from default.
    let (tx, ty) = (cx + 50.0, cy - 30.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(moved)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing");
    };
    assert!(moved.sat > 0.2, "tap off-centre moved the puck: {moved:?}");

    // Double-tap off-centre: the release must not overwrite the reset back to the tap point.
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(reset)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing after reset");
    };
    assert_eq!(
        reset,
        WheelVal::default(),
        "double-tap resets the wheel even after pointer release"
    );
}

#[test]
fn range_and_on_canvas_math_maps_values() {
    let track = widgets::range_track(200.0);
    assert_eq!(widgets::range_value_at(track.0, track), 0.0);
    assert_eq!(widgets::range_value_at(track.1, track), 1.0);
    assert!((widgets::range_value_at((track.0 + track.1) * 0.5, track) - 0.5).abs() < 1e-5);

    let v = RangeVal {
        lo: 0.2,
        hi: 0.8,
        feather: 0.1,
    };
    let lo_x = track.0 + 0.2 * (track.1 - track.0);
    let hi_x = track.0 + 0.8 * (track.1 - track.0);
    assert_eq!(widgets::nearest_range_handle(v, lo_x, track), 0);
    assert_eq!(widgets::nearest_range_handle(v, hi_x, track), 1);

    let img = widgets::image_fit_rect(200.0, 100.0, 2.0);
    assert_eq!(img, [0.0, 0.0, 200.0, 100.0]);
    let img = widgets::image_fit_rect(100.0, 200.0, 2.0);
    assert_eq!(img, [0.0, 75.0, 100.0, 50.0]);

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(2.0, 1.0));
    let img = [0.0, 0.0, 100.0, 50.0];
    let p = Pt::new(0.5, 0.25);
    let local = widgets::image_to_local(p, frame, img);
    assert_eq!(local, [25.0, 12.5]);
    let back = widgets::local_to_image(local[0], local[1], frame, img);
    assert!((back.x - p.x).abs() < 1e-5 && (back.y - p.y).abs() < 1e-5);
    let clamped = widgets::local_to_image(-100.0, 500.0, frame, img);
    assert_eq!(clamped, Pt::new(0.0, 1.0));
}

/// A minimal uncompressed 16-bit Bayer RGGB DNG of `w × h` photosites.
fn synthetic_dng(w: u32, h: u32) -> Vec<u8> {
    let le16 = |v: u16| {
        let mut b = [0u8; 4];
        b[..2].copy_from_slice(&v.to_le_bytes());
        b
    };
    let mut tags: Vec<(u16, u16, u32, [u8; 4])> = vec![
        (256, 4, 1, w.to_le_bytes()),
        (257, 4, 1, h.to_le_bytes()),
        (258, 3, 1, le16(16)),
        (259, 3, 1, le16(1)),
        (262, 3, 1, le16(32803)),
        (273, 4, 1, [0; 4]),
        (277, 3, 1, le16(1)),
        (278, 4, 1, h.to_le_bytes()),
        (279, 4, 1, (w * h * 2).to_le_bytes()),
        (284, 3, 1, le16(1)),
        (33421, 3, 2, [2, 0, 2, 0]),
        (33422, 1, 4, [0, 1, 1, 2]),
        (50706, 1, 4, [1, 4, 0, 0]),
        (50714, 3, 1, le16(64)),
        (50717, 4, 1, 65535u32.to_le_bytes()),
    ];
    let data_at = 8 + 2 + tags.len() * 12 + 4;
    tags[5].3 = (data_at as u32).to_le_bytes();
    let mut out = Vec::with_capacity(data_at + (w * h * 2) as usize);
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
    for (tag, ty, count, value) in &tags {
        out.extend_from_slice(&tag.to_le_bytes());
        out.extend_from_slice(&ty.to_le_bytes());
        out.extend_from_slice(&count.to_le_bytes());
        out.extend_from_slice(value);
    }
    out.extend_from_slice(&0u32.to_le_bytes());
    for y in 0..h {
        for x in 0..w {
            let v = (((x * 40 + y * 20) % 50000) + 5000) as u16;
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// Adds a crop that keeps the left half of the frame and waits for its final render.
fn crop_to_half(rt: &mut Runtime<State>) {
    let full_width = preview_width(&rt.state);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.crop")));
    settle(rt, "crop added", idle);
    let id = rt.state.selected.expect("crop selected");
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
            &[Seg::Key("rect".into())],
            ParamValue::Rect(half),
            Quality::Final,
        )
    });
    settle(rt, "cropped render", idle);
    assert!(
        preview_width(&rt.state) < full_width,
        "the crop narrowed the preview"
    );
}

fn preview_width(s: &State) -> u32 {
    s.preview.with_rgba(|w, _, _| w).unwrap_or(0)
}

#[test]
fn the_status_line_keeps_the_source_size_after_a_crop() {
    let mut rt = opened();
    crop_to_half(&mut rt);
    assert_eq!(rt.state.status, "test.png · 320×200");
}

#[test]
fn proxied_overcap_raw_shows_reduced_resolution_status_and_exports_full_res() {
    // Unit-check the status helper directly for both paths.
    assert_eq!(
        photo_status("photo.jpg", (4000, 3000), None),
        "photo.jpg · 4000×3000"
    );
    assert_eq!(
        photo_status("huge.dng", (16000, 12500), Some((8000, 6250))),
        "huge.dng · 8000×6250 of 16000×12500 (reduced resolution)"
    );

    // End-to-end through the real app: cap at 1 MP, open a 1.2 MP (1200×1000) Bayer DNG.
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt.state.engine.as_ref().unwrap().set_max_megapixels(1);

    open_via(&mut rt, "huge.dng", synthetic_dng(1200, 1000));
    settle(&mut rt, "proxied raw open", |s| s.has_preview && idle(s));

    assert_eq!(
        rt.state.status, "huge.dng · 600×500 of 1200×1000 (reduced resolution)",
        "proxied open status must explain reduced resolution and show both sizes"
    );

    crop_to_half(&mut rt);
    assert_eq!(
        rt.state.status, "huge.dng · 600×500 of 1200×1000 (reduced resolution)",
        "both sizes stay source sizes after a crop"
    );
    rt.update(|s, _| {
        s.selected
            .take()
            .into_iter()
            .for_each(|id| remove_entry(s, id))
    });
    settle(&mut rt, "crop removed", idle);

    // Export still produces the full-resolution 1200×1000 JPEG, not the 600×500 proxy.
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.clone().unwrap();
    let jpeg = export_jpeg(&eng, &rec).expect("full-res export");
    let decoded = image::load_from_memory(&jpeg).expect("valid JPEG");
    assert_eq!((decoded.width(), decoded.height()), (1200, 1000));
}
