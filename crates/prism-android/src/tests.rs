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
    // Open every tool through its icon handler (pending, stack stays empty), build its panel,
    // and also verify explicit insertion renders cleanly with no panics.
    for t in &tools {
        rt.update(|s, _| tap_tool(s, t));
        rt.frame(0.0);
        assert!(
            instances(&rt.state).is_empty(),
            "tapping {t} without editing must not add it to the stack"
        );
    }
    for t in &tools {
        rt.update(|s, _| add_tool(s, t));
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
    assert!(rt.state.pending.is_some(), "exposure opens pending");
    assert!(
        instances(&rt.state).is_empty(),
        "opening a tool without editing leaves the stack empty"
    );
    // Closing without changes leaves the stack untouched.
    tap(&mut rt, "tool-builtin.exposure");
    assert!(instances(&rt.state).is_empty());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    // Re-open pending and make a real edit: now it enters the stack.
    tap(&mut rt, "tool-builtin.exposure");
    let id = rt.state.pending.as_ref().expect("pending again").id;
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| set_param(s, id, &[Seg::Key("exposure".into())], 1.5, Quality::Final));
    settle(&mut rt, "render after edit", idle);
    assert_eq!(
        instances(&rt.state),
        [("builtin.exposure".to_string(), true)]
    );
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());
    // Tapping the active icon closes its panel; tapping again re-selects it without adding twice.
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, None, "the active icon deselects");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, Some(id));
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&after) > mean(&before) + 10.0,
        "exposure brightened the preview"
    );
    // Reset keeps the already-added instance in the stack, and the enable toggle works.
    tap(&mut rt, &format!("reset-{}", id.0));
    assert_eq!(
        instances(&rt.state).len(),
        1,
        "reset does not remove an already-added instance"
    );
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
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
    rt.frame(0.0);
    let exposure = rt.state.rec.as_ref().unwrap().stack[0].id();
    let vignette = rt.state.rec.as_ref().unwrap().stack[1].id();
    // Bottom-to-top display: vignette (last-applied) sits ABOVE exposure (first-applied).
    let (_, ey) = rt
        .find(&format!("entry-{}", exposure.0))
        .expect("exposure row");
    let (_, vy) = rt
        .find(&format!("entry-{}", vignette.0))
        .expect("vignette row");
    assert!(
        vy < ey,
        "stack displays bottom-to-top: vignette (y={vy}) must appear above exposure (y={ey})"
    );
    // Drag vignette's handle down onto exposure's slot to move vignette earlier.
    let (hx, hy) = rt
        .find(&format!("drag-{}", vignette.0))
        .expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("stack-drop-indicator").is_some(),
        "shows insertion indicator mid-drag"
    );
    rt.pointer_up(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        instances(&rt.state)[0].0,
        "builtin.vignette",
        "moved earlier by drag-and-drop"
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
fn reorder_advisories_warn_but_do_not_block() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tonemap")));
    settle(&mut rt, "tools added", idle);
    let exposure = rt.state.rec.as_ref().unwrap().stack[0].id();
    let tonemap = rt.state.rec.as_ref().unwrap().stack[1].id();
    assert_eq!(instances(&rt.state)[0].0, "builtin.exposure");

    // Moving tonemap before exposure violates exposure's "before tonemap" advisory. The
    // move still happens (the stack is free) but the warning must persist.
    rt.update(|s, _| {
        assert!(reorder_entry(s, tonemap, 0), "the move is allowed");
    });
    settle(&mut rt, "warning render", idle);
    assert_eq!(instances(&rt.state)[0].0, "builtin.tonemap");
    let warning = rt.state.warning.clone().expect("advisory warning");
    assert!(
        warning.contains("usually goes before"),
        "warning shows the advisory: {warning}"
    );
    rt.frame(0.0);
    assert!(rt.find("warning").is_some(), "warning note is on screen");
    assert!(
        !rt.state.status.contains("usually goes"),
        "the warning is kept apart from the render status"
    );

    // The next edit clears it.
    rt.update(|s, _| {
        set_param(
            s,
            exposure,
            &[Seg::Key("exposure".into())],
            0.5,
            Quality::Final,
        )
    });
    settle(&mut rt, "edit after warning", idle);
    assert!(rt.state.warning.is_none(), "an edit clears the warning");
    rt.frame(0.0);
    assert!(rt.find("warning").is_none());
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
                frame_px: (320, 200),
                roi_uv: None,
                crop_view: None,
                edit_rev: 0,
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
                frame_px: (1800, 900),
                roi_uv: None,
                crop_view: None,
                edit_rev: 0,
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let eng = rt.state.engine.clone().unwrap();
    let before = eng.debug_stats().proxy_builds;

    // Straightening re-maps the whole frame (and Constrain crop zooms it), yet coarse
    // interactive renders during a drag must still reuse the cached proxy without rebuilding.
    let path = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    for angle in [3.0f32, 7.0, 12.0] {
        rt.update(|s, _| set_param(s, id, &path, angle, Quality::Interactive));
        settle(&mut rt, "interactive straighten", |s| {
            preview_long_edge(s) == 800
        });
        assert_eq!(
            eng.debug_stats().proxy_builds,
            before,
            "interactive straighten at {angle}° must not rebuild the proxy"
        );
    }

    // Releasing renders the full frame (the same size: straighten keeps it), capped at 1600 px.
    rt.update(|s, _| set_param(s, id, &path, 12.0, Quality::Final));
    settle(&mut rt, "final straighten", idle);
    let expected = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap()
        .long_edge()
        .min(PREVIEW_LONG_EDGE as u32);
    assert_eq!(preview_long_edge(&rt.state), expected);
    assert!(expected > INTERACTIVE_LONG_EDGE as u32);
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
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
        tool: ToolId::new("test.bands"),
        tool_version: 1,
        enabled: true,
        params: Params::default()
            .with("bands", ParamValue::List(vec![band]))
            .with("horizontal", ParamValue::Bool(false)),
        opacity: 1.0,
        blend: Blend::default(),
    }));
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        group: None,
    };
    let bool_kind = ParamKind::Bool { default: false };
    s.engine = Some(engine_with(vec![test_tool(
        "test.bands",
        vec![
            spec(
                "bands",
                ParamKind::List {
                    item: Box::new(ParamKind::Struct {
                        fields: vec![spec("enabled", bool_kind.clone())],
                    }),
                    default_len: 1,
                },
            ),
            spec("horizontal", bool_kind),
        ],
    )]));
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
    let id = rt
        .state
        .pending
        .as_ref()
        .expect("exposure opened pending")
        .id;
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, &format!("reset-{}", id.0)); // a second tap on the icon is not needed
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "icon closes");
    tap(&mut rt, "tool-builtin.exposure");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, "panel-close");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "× closes");
    assert_eq!(rt.state.selected, None);
    assert!(rt.state.pending.is_none());
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    tap(&mut rt, "stack-close");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

/// A tool with every parameter kind that has a reset control, each with a schema default
/// that differs from the kind's zero value. Temperature is a real built-in parameter.
/// An engine with the built-ins plus `extra` test tools. Every value the app writes is
/// validated against the registered schema, so tests with made-up params register them.
fn engine_with(extra: Vec<ToolDef>) -> Arc<Engine> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    for def in extra {
        reg.add_tool(def).unwrap();
    }
    Arc::new(Engine::new(gpu_context().unwrap(), reg))
}

/// A pass-through Pixel tool `id` with the given parameters.
fn test_tool(id: &str, params: Vec<ParamSpec>) -> ToolDef {
    let mut def = prism_tools::tools()
        .into_iter()
        .find(|d| d.id.0 == "builtin.exposure")
        .unwrap();
    def.id = ToolId::new(id);
    def.kind = ToolKind::Pixel {
        wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".into(),
    };
    def.callbacks = Default::default();
    def.params = params;
    def
}

fn every_kind_tool() -> ToolDef {
    let mut def = test_tool("test.every_kind", vec![]);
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
            "nest",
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
    let handles =
        widgets::on_canvas(inst, &def, &def.params, frame, 1.0, ZoomView::default()).unwrap();
    let mut c = col()
        .w_full()
        .gap(14.0)
        .child(el().size(200.0, 200.0).child(handles));
    for child in ctl.tool_params(&def, inst) {
        c = c.child(child);
    }
    c
}

/// One test tool with Point parameters, for the mid-drag tool-switch regression.
fn canvas_tool(id: &str, keys: &[&str]) -> ToolDef {
    let params = keys
        .iter()
        .map(|k| ParamSpec {
            key: (*k).into(),
            label: (*k).into(),
            kind: ParamKind::Point {
                default: Pt::new(50.0, 50.0),
            },
            group: None,
        })
        .collect();
    test_tool(id, params)
}

/// Shows only the selected instance's on-canvas overlay: switching tools replaces the
/// overlay exactly like the real panel does.
fn canvas_switch_view(s: &State, _: &mut Cx<State>) -> El {
    let id = s.selected.unwrap_or(InstanceId(0));
    let def = if id == InstanceId(1) {
        canvas_tool("test.canvas_a", &["p1", "p2"])
    } else {
        canvas_tool("test.canvas_b", &["p1"])
    };
    let mut c = col().w_full().h_full();
    if let Some(inst) = s.rec.as_ref().and_then(|r| r.find(id))
        && let Some(overlay) = widgets::on_canvas(
            inst,
            &def,
            &def.params,
            Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0)),
            1.0,
            ZoomView::default(),
        )
    {
        c = c.child(el().size(200.0, 200.0).child(overlay));
    }
    c
}

#[test]
fn switching_tools_mid_canvas_drag_does_not_panic_or_write_the_new_tool() {
    let (a, b) = (InstanceId(1), InstanceId(2));
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("canvas-switch".into()),
        content_hash: 0,
    });
    let mut put = |id, tool: &str, points: &[(&str, Pt)]| {
        let params = points
            .iter()
            .fold(Params::default(), |p, (k, at)| p.with(k, *at));
        rec.stack.push(StackEntry::Tool(Instance {
            id,
            tool: ToolId::new(tool),
            tool_version: 1,
            enabled: true,
            params,
            opacity: 1.0,
            blend: Blend::default(),
        }));
    };
    put(
        a,
        "test.canvas_a",
        &[("p1", Pt::new(30.0, 30.0)), ("p2", Pt::new(70.0, 70.0))],
    );
    put(b, "test.canvas_b", &[("p1", Pt::new(50.0, 50.0))]);

    let spec = AppSpec {
        init: State::new,
        view: canvas_switch_view,
        setup: None,
        poll: None,
        ..app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 400.0), Env::new(true, 1.0));
    let eng = engine_with(vec![
        canvas_tool("test.canvas_a", &["p1", "p2"]),
        canvas_tool("test.canvas_b", &["p1"]),
    ]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
        s.set_selected(Some(a));
    });
    rt.frame(0.0);

    let (cx, cy) = rt
        .find(&format!("on-canvas-{}", a.0))
        .expect("tool A overlay");
    let (ox, oy) = (cx - 100.0, cy - 100.0);
    // Tool A's second Point is at (70, 70) in a 100×100 frame over a 200×200 overlay.
    let (hx, hy) = (ox + 140.0, oy + 140.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 4.0, hy + 4.0);
    rt.frame(1.0 / 60.0);

    // Switch to tool B mid-drag: its overlay has only one target, so a stale target index
    // would be out of bounds (or, with matching paths, write B's value).
    rt.update(|s, _| s.set_selected(Some(b)));
    rt.frame(0.0);
    rt.pointer_move(hx + 20.0, hy + 20.0);
    rt.pointer_up(hx + 20.0, hy + 20.0);
    rt.frame(1.0 / 60.0);

    let b_point = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .find(b)
        .unwrap()
        .params
        .get::<Pt>("p1");
    assert_eq!(
        b_point,
        Some(Pt::new(50.0, 50.0)),
        "tool B was never written"
    );
}

#[test]
fn double_tap_defaults_come_from_each_param_kind() {
    use ParamValue as V;
    let id = InstanceId(1);
    let key = |k: &str| Seg::Key(k.into());
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    // Every parameter starts away from its default.
    let mut rec = record_with(id, "test.every_kind");
    let point = Pt::new(25.0, 75.0);
    let rect = Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0));
    rec.find_mut(id).unwrap().params = Params::default()
        .with("temperature", V::Float(4000.0))
        .with("float", V::Float(-4.0))
        .with("int", V::Int(8))
        .with("angle", V::Float(-90.0))
        .with(
            "nest",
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
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });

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
    let nested = [key("nest"), key("inner")];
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
        format!("on-canvas-{}", id.0),
        handle(point),
        &[key("point")],
        V::Point(Pt::new(50.0, 50.0)),
    );
    resets(
        format!("on-canvas-{}", id.0),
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
    // Single tap off-centre must NOT jump the puck.
    let (tx, ty) = (cx + 50.0, cy - 30.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_value(&rt.state, id, &path),
        Some(&ParamValue::Wheel(WheelVal::default())),
        "a single tap on the wheel disc does not jump the puck"
    );

    // Drag off-centre so hue and sat move relatively away from default.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 50.0, cy - 30.0);
    rt.pointer_up(cx + 50.0, cy - 30.0);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Wheel(moved)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("shadows wheel value missing");
    };
    assert!(moved.sat > 0.2, "drag moved the puck: {moved:?}");

    // Double-tap off-centre: tap 1 must not jump, and tap 2 resets to default.
    rt.frame(1.0);
    rt.pointer_down(tx, ty);
    rt.pointer_up(tx, ty);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_value(&rt.state, id, &path),
        Some(&ParamValue::Wheel(moved)),
        "first tap of a double-tap leaves no intermediate value"
    );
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

fn preview_width(s: &State) -> u32 {
    s.preview.with_rgba(|w, _, _| w).unwrap_or(0)
}

/// The furthest pan the current stage, zoom and aspect allow on each axis.
fn max_pan(s: &State) -> [f32; 2] {
    let stage = s.zoom.stage_size();
    let fit = widgets::image_fit_rect(stage[0], stage[1], s.preview_aspect());
    [
        ((fit[2] * s.zoom.zoom - stage[0]) * 0.5).max(0.0),
        ((fit[3] * s.zoom.zoom - stage[1]) * 0.5).max(0.0),
    ]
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

    let crop = crop_to_half(&mut rt);
    assert_eq!(
        rt.state.status, "huge.dng · 600×500 of 1200×1000 (reduced resolution)",
        "both sizes stay source sizes after a crop"
    );
    rt.update(|s, _| remove_entry(s, crop));
    settle(&mut rt, "crop removed", idle);

    // Export still produces the full-resolution 1200×1000 JPEG, not the 600×500 proxy.
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.clone().unwrap();
    let jpeg = export_jpeg(&eng, &rec).expect("full-res export");
    let decoded = image::load_from_memory(&jpeg).expect("valid JPEG");
    assert_eq!((decoded.width(), decoded.height()), (1200, 1000));
}

#[test]
fn slider_single_tap_relative_drag_and_off_thumb_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("exposure".into())];
    rt.update(|s, _| set_param(s, id, &path, 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);

    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    // 80 pt left of centre is well off the thumb (which sits right of centre at +1.5 EV).
    let off_x = cx - 80.0;
    let on_x = cx + 80.0;

    // 1. A single tap off-thumb steps one notch: left of the thumb decreases by 1% of range.
    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.4).abs() < 1e-4,
        "left tap steps down one 0.1 EV notch"
    );
    // Right of the thumb steps back up by the same notch.
    rt.pointer_down(on_x, cy);
    rt.pointer_up(on_x, cy);
    rt.frame(1.0 / 60.0);
    assert!(
        (current_scalar(&rt.state, id, &path).unwrap() - 1.5).abs() < 1e-4,
        "right tap steps up one notch"
    );

    // 2. Dragging starting off-thumb moves the value RELATIVELY by the drag delta.
    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_move(off_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    let mid = current_scalar(&rt.state, id, &path).expect("moved value");
    assert!(
        mid > 1.5,
        "dragging right from left of thumb moves relatively upward from +1.5, got {mid}"
    );
    rt.pointer_up(off_x + 40.0, cy);
    settle(&mut rt, "drag settled", idle);
    let after_drag = current_scalar(&rt.state, id, &path).expect("final drag value");
    assert!((after_drag - mid).abs() < 1e-4);

    // 3. Double-tap off-thumb: the first tap's nudge may land, the second resets to the
    // schema default (0.0), ending exactly there.
    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    let after_first = current_scalar(&rt.state, id, &path).expect("first tap value");
    assert!(
        (after_first - (after_drag - 0.1)).abs() < 1e-4,
        "first tap of a double-tap nudges one notch: {after_first} vs {after_drag}"
    );
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    settle(&mut rt, "double-tap reset", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "double-tap off-thumb resets to schema default"
    );
}

#[test]
fn slider_tap_on_the_thumb_does_nothing() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("exposure".into())];
    // The default 0 EV puts the thumb at the centre of the track.
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "a tap on the thumb is not a step"
    );
}

#[test]
fn slider_tap_step_clamps_at_the_range_ends_and_ignores_the_thumb() {
    // Exposure is -5..5, so the continuous slider's tap step is 0.1.
    assert_eq!(
        widgets::slider_tap_value(4.95, 200.0, 100.0, (-5.0, 5.0), 0.0),
        Some(5.0),
        "right tap clamps at the maximum"
    );
    assert_eq!(
        widgets::slider_tap_value(-4.95, 0.0, 100.0, (-5.0, 5.0), 0.0),
        Some(-5.0),
        "left tap clamps at the minimum"
    );
    assert_eq!(
        widgets::slider_tap_value(0.0, 100.0, 100.0, (-5.0, 5.0), 0.0),
        None,
        "a tap on the thumb does not step"
    );
    // An integer slider's schema step of 1 is used as-is.
    assert_eq!(
        widgets::slider_tap_value(8.0, 300.0, 280.0, (0.0, 9.0), 1.0),
        Some(9.0)
    );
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

#[test]
fn lazy_tool_insertion_and_in_stack_dot() {
    let mut rt = opened();
    rt.frame(0.0);
    assert!(rt.find("in-stack-builtin.exposure").is_none());

    // Opening a tool creates a pending panel without adding it to the stack.
    tap(&mut rt, "tool-builtin.exposure");
    assert!(instances(&rt.state).is_empty());
    let pending_id = rt.state.pending.as_ref().expect("pending exposure").id;
    let exp_path = [Seg::Key("exposure".into())];
    rt.frame(0.0);

    // Tapping the thumb (the value is at its default, so the thumb sits at the centre)
    // and double-tapping it must NOT insert the pending tool: neither changes the value.
    let (sx, sy) = rt.find(&param_key(pending_id, &exp_path)).expect("slider");
    rt.frame(1.0);
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
    assert!(
        instances(&rt.state).is_empty(),
        "tapping a pending control's thumb at default must not insert into stack"
    );

    // Closing the panel without changes leaves the stack untouched and shows no dot.
    tap(&mut rt, "panel-close");
    assert!(instances(&rt.state).is_empty());
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.exposure").is_none(),
        "closed unedited tool gets no in-stack dot"
    );

    // Reopen and drag the slider: first real change inserts at Engine::insert_index.
    tap(&mut rt, "tool-builtin.exposure");
    let id = rt.state.pending.as_ref().expect("pending exposure").id;
    rt.frame(0.0);
    let (sx, sy) = rt.find(&param_key(id, &exp_path)).expect("slider");
    rt.frame(1.0);
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 40.0, sy);
    rt.pointer_up(sx + 40.0, sy);
    settle(&mut rt, "pending promoted", idle);
    assert_eq!(
        instances(&rt.state),
        [("builtin.exposure".to_string(), true)]
    );
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());

    // Closing the panel now shows the "already in stack" dot on the exposure icon.
    tap(&mut rt, "panel-close");
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.exposure").is_some(),
        "committed tool shows in-stack dot when not active"
    );

    // Double-tapping back to default does NOT remove an already-added instance.
    tap(&mut rt, "tool-builtin.exposure");
    rt.frame(0.0);
    let (sx, sy) = rt.find(&param_key(id, &exp_path)).expect("slider");
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(sx - 40.0, sy);
        rt.pointer_up(sx - 40.0, sy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "reset to default", idle);
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(0.0));
    assert_eq!(
        instances(&rt.state).len(),
        1,
        "double-tap reset does not remove an already-added instance"
    );

    // Placement ordering via Engine::insert_index: late tool goes after early, another early
    // tool goes before late.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    let vig_id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            vig_id,
            &[Seg::Key("amount".into())],
            -0.4,
            Quality::Final,
        )
    });
    settle(&mut rt, "vignette promoted", idle);
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.white_balance")));
    let wb_id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            wb_id,
            &[Seg::Key("temperature".into())],
            5500.0,
            Quality::Final,
        )
    });
    settle(&mut rt, "white balance promoted", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        [
            "builtin.exposure",
            "builtin.white_balance",
            "builtin.vignette"
        ],
        "pending tools insert at Engine::insert_index"
    );
}

#[test]
fn stack_drag_reordering_validates_rules_and_renders_once() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "three tools", idle);
    let exp_id = rt.state.rec.as_ref().unwrap().stack[0].id();
    let cg_id = rt.state.rec.as_ref().unwrap().stack[1].id();
    let vig_id = rt.state.rec.as_ref().unwrap().stack[2].id();
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            &[Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        )
    });
    settle(&mut rt, "exposure edited", idle);

    tap(&mut rt, "stack");
    rt.frame(0.0);
    // Verify bottom-to-top display: vignette (top) -> color_grading -> exposure (bottom).
    let (_, y_vig) = rt.find(&format!("entry-{}", vig_id.0)).expect("vig");
    let (_, y_cg) = rt.find(&format!("entry-{}", cg_id.0)).expect("cg");
    let (_, y_exp) = rt.find(&format!("entry-{}", exp_id.0)).expect("exp");
    assert!(y_vig < y_cg && y_cg < y_exp, "{y_vig} < {y_cg} < {y_exp}");

    // Row reset button resets the tool's params while keeping it in the stack.
    tap(&mut rt, &format!("stack-reset-{}", exp_id.0));
    settle(&mut rt, "row reset", idle);
    assert_eq!(
        current_scalar(&rt.state, exp_id, &[Seg::Key("exposure".into())]),
        Some(0.0)
    );
    assert_eq!(instances(&rt.state).len(), 3);

    // Drag exposure (bottom) up by 2 rows to top: exactly ONE Final render follows drop.
    let gen_before = rt.state.generation.load(Ordering::SeqCst);
    let (hx, hy) = rt.find(&format!("drag-{}", exp_id.0)).expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "dragging in the stack does not render mid-drag"
    );
    rt.pointer_up(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before + 1,
        "dropping triggers exactly one Final render"
    );
    settle(&mut rt, "reordered render", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        [
            "builtin.color_grading",
            "builtin.vignette",
            "builtin.exposure"
        ]
    );

    // Engine::validate rule: an invalid mosaic entry in the RGB stack causes reorder refusal.
    let mosaic_id = {
        let eng = rt.state.engine.clone().unwrap();
        let def = eng
            .registry()
            .tool(&ToolId::new("builtin.raw.highlight_clip"))
            .unwrap()
            .clone();
        let rec = rt.state.rec.as_mut().unwrap();
        let inst = rec.instance(&def);
        let id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        id
    };
    let before_stack = rt.state.rec.as_ref().unwrap().stack.clone();
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, mosaic_id, 0));
    assert!(!moved, "invalid input-kind move must be refused");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before_stack);
    assert!(
        rt.state.status.starts_with("Cannot move:"),
        "status explains refusal: {}",
        rt.state.status
    );
}

#[test]
fn raw_block_entries_cannot_be_reordered_or_undercut() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let rec = eng
        .add_source(SourceImage::new(
            SourceId("raw-reorder".into()),
            9,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data: vec![0.25; 96 * 64],
                wb: [1.8, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    let raw_demosaic_id = rec.raw.as_ref().unwrap().demosaic.id;
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw.dng".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
        }))
    });
    settle(&mut rt, "raw preview", |s| s.has_preview && idle(s));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.selected.unwrap();

    // Direct refusal when trying to move the RAW demosaic entry itself.
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, raw_demosaic_id, 0));
    assert!(!moved, "RAW demosaic cannot move");
    assert!(
        rt.state.status.contains("RAW"),
        "short refusal message mentions RAW: {}",
        rt.state.status
    );

    // Dragging a tool downward past the bottom onto the fixed RAW row refuses with status.
    tap(&mut rt, "stack");
    rt.frame(0.0);
    assert!(rt.find("entry-raw").is_some(), "RAW block shown at bottom");
    let (hx, hy) = rt.find(&format!("drag-{}", exp_id.0)).expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.status.contains("RAW"),
        "dropping below RAW sets refusal status: {}",
        rt.state.status
    );
}

#[test]
fn color_grading_saturation_slider_and_fourth_global_wheel() {
    // 1. Unit-check Lightroom wheel ordering: Global always moves to the 4th tab even if
    //    listed first in the schema.
    let make = |k: &str, l: &str| widgets::WheelEntry {
        label: l.into(),
        value: WheelVal::default(),
        default: WheelVal::default(),
        path: vec![Seg::Key(k.into())],
    };
    let mut wheels = vec![
        make("global", "Global"),
        make("shadows", "Shadows"),
        make("midtones", "Midtones"),
        make("highlights", "Highlights"),
    ];
    widgets::order_wheels(&mut wheels);
    let labels: Vec<&str> = wheels.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["Shadows", "Midtones", "Highlights", "Global"]);

    // 2. End-to-end with the real builtin.color_grading panel (4 wheels + Sat & Lum sliders).
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    rt.frame(0.0);

    // All 4 swatches exist and sit on one horizontal row.
    let mut ys = Vec::new();
    for i in 0..4 {
        let (_, y) = rt
            .find(&widgets::wheel_swatch_key(id, &[], i))
            .unwrap_or_else(|| panic!("missing swatch {i}"));
        ys.push(y);
    }
    assert!(
        ys.iter().all(|&y| (y - ys[0]).abs() < 2.0),
        "4 swatches sit neatly on one row: {ys:?}"
    );

    // Select the 4th (Global) swatch and verify its disc + Saturation + Luminance sliders render.
    tap(&mut rt, &widgets::wheel_swatch_key(id, &[], 3));
    rt.frame(0.0);
    let global_path = [Seg::Key("global".into())];
    let sat_path = [Seg::Key("global".into()), Seg::Comp(1)];
    let lum_path = [Seg::Key("global".into()), Seg::Comp(2)];
    assert!(rt.find(&format!("p{}-global-disc", id.0)).is_some());
    assert!(rt.find(&param_key(id, &sat_path)).is_some());
    assert!(rt.find(&param_key(id, &lum_path)).is_some());

    // Two-way binding: drag the wheel puck first to set hue + sat, then adjust via Sat slider.
    let (cx, cy) = rt.find(&format!("p{}-global-disc", id.0)).unwrap();
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 35.0, cy - 20.0);
    rt.pointer_up(cx + 35.0, cy - 20.0);
    settle(&mut rt, "puck dragged", idle);
    let Some(ParamValue::Wheel(after_puck)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert!(
        after_puck.sat > 0.2,
        "puck drag updated sat: {after_puck:?}"
    );
    assert_eq!(
        current_scalar(&rt.state, id, &sat_path),
        Some(after_puck.sat),
        "Saturation slider reflects puck sat"
    );

    // Drag the Saturation slider right -> wheel sat increases while hue stays preserved.
    let (sx, sy) = rt.find(&param_key(id, &sat_path)).unwrap();
    rt.frame(1.0);
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 60.0, sy);
    rt.pointer_up(sx + 60.0, sy);
    settle(&mut rt, "sat slider dragged", idle);
    let Some(ParamValue::Wheel(after_slider)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert!(
        after_slider.sat > after_puck.sat + 0.05,
        "Saturation slider increased wheel sat: {after_puck:?} -> {after_slider:?}"
    );
    assert!(
        (after_slider.hue - after_puck.hue).abs() < 1e-4,
        "Saturation slider keeps hue intact"
    );

    // Double-tap Saturation slider off-thumb resets sat to 0.0 without altering hue/lum.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(sx + 50.0, sy);
        rt.pointer_up(sx + 50.0, sy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "sat double-tap reset", idle);
    let Some(ParamValue::Wheel(after_reset)) = current_value(&rt.state, id, &global_path).cloned()
    else {
        panic!("missing global wheel");
    };
    assert_eq!(after_reset.sat, 0.0);
    assert!((after_reset.hue - after_puck.hue).abs() < 1e-4);
}

#[test]
fn pinch_zoom_pan_double_tap_and_reset_button() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    let eng = rt.state.engine.clone().unwrap();
    let initial_proxies = eng.debug_stats().proxy_builds;
    rt.frame(0.0);
    assert!(
        rt.find("reset-zoom").is_none(),
        "reset-zoom button hidden at fit"
    );
    let (px, py) = rt.find("preview").expect("preview");

    // 1. Two-finger touch pinch zooms about the pinch centre, renders ROI without rebuilding
    //    the full-frame fit proxy, and shows the reset-zoom button.
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 75.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 75.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom.zoom > 1.8,
        "pinch zoomed in: {}",
        rt.state.zoom.zoom
    );
    assert!(
        rt.find("reset-zoom").is_some(),
        "reset-zoom button visible while zoomed"
    );
    settle(&mut rt, "interactive pinch ROI", |s| {
        s.zoom_tile
            .as_ref()
            .is_some_and(|t| t.quality == Quality::Interactive)
    });
    // Release both fingers -> Final sharp ROI lands.
    rt.touch(2, TouchPhase::Ended, px + 75.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 75.0, py, 0.05);
    settle(&mut rt, "final pinch ROI", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final)
    });
    let tile_uv = rt.state.zoom_tile.as_ref().unwrap().uv;
    assert!(
        (tile_uv[2] - tile_uv[0]) < 0.7,
        "only the visible ROI was rendered: {tile_uv:?}"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        initial_proxies,
        "zoomed ROI rendering must not rebuild the full-frame fit proxy"
    );

    // 2. One-finger drag pans while zoomed and shifts the rendered ROI.
    let pan_before = rt.state.zoom.pan;
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 60.0, py + 25.0);
    rt.pointer_up(px + 60.0, py + 25.0);
    settle(&mut rt, "pan ROI", idle);
    assert!(
        (rt.state.zoom.pan[0] - pan_before[0]).abs() > 10.0,
        "one-finger drag panned horizontally: {:?} -> {:?}",
        pan_before,
        rt.state.zoom.pan
    );
    let tile_uv_after = rt.state.zoom_tile.as_ref().unwrap().uv;
    assert!(
        tile_uv_after[0] < tile_uv[0],
        "panning right shifted ROI left: {:?} -> {:?}",
        tile_uv,
        tile_uv_after
    );

    // 3. Tapping reset-zoom returns to fit and hides the button.
    tap(&mut rt, "reset-zoom");
    settle(&mut rt, "reset zoom", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert!(rt.state.zoom_tile.is_none());
    rt.frame(0.0);
    assert!(rt.find("reset-zoom").is_none());

    // 4. Double-tap on photo toggles fit <-> 100%.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.zoom_tile.is_some());
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(
        !rt.state.zoom.is_zoomed(),
        "second double-tap returned to fit"
    );
}

#[test]
fn rotating_while_zoomed_rebuilds_the_tile_for_the_new_frame() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final)
    });
    let before = rt.state.frame_px;

    rt.update(|s, _| set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final));
    settle(&mut rt, "rotated while zoomed", |s| {
        idle(s)
            && s.frame_px != before
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final && t.frame_px == s.frame_px)
    });

    assert_eq!(
        rt.state.frame_px,
        (before.1, before.0),
        "rotate 90° swaps the output frame"
    );
    let aspect = rt.state.preview_aspect();
    let want = rt.state.zoom.visible_uv(aspect);
    let tile = rt.state.zoom_tile.as_ref().expect("fresh tile");
    assert!(
        uv_covers(tile.uv, want),
        "the rotated tile covers the visible region: {:?} vs {want:?}",
        tile.uv
    );
    assert_eq!(tile.frame_px, rt.state.frame_px);
    let max = max_pan(&rt.state);
    assert!(
        rt.state.zoom.pan[0] <= max[0] + 1e-3 && rt.state.zoom.pan[1] <= max[1] + 1e-3,
        "pan re-clamped for the new aspect: {:?} within {max:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn opening_geometry_while_zoomed_refreshes_the_base_and_tile() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("straighten".into())],
            6.0,
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("rect".into())],
            ParamValue::Rect(Rect::new(Pt::new(0.3, 0.3), Pt::new(0.7, 0.7))),
            Quality::Final,
        );
    });
    settle(&mut rt, "cropped", idle);
    // Close Crop & Rotate: the preview becomes the cropped output.
    tap(&mut rt, "panel-close");
    settle(&mut rt, "cropped preview", idle);
    let cropped_frame = rt.state.frame_px;

    // Zoom while the cropped preview is the base.
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed crop", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final)
    });

    // Re-open Geometry: the panel shows Crop & Rotate, so the preview must become the
    // uncropped frame; the base and the zoom tile both have to follow it.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "uncropped base and tile", |s| {
        idle(s) && crop_view(s) == Some(id) && s.base_crop_view == Some(id)
    });

    let eng = rt.state.engine.clone().unwrap();
    let mut uncropped = rt.state.rec.clone().unwrap();
    uncropped.find_mut(id).unwrap().params =
        prism_tools::geometry_uncropped(&rt.state.find_instance(id).unwrap().params).unwrap();
    let want_frame = eng
        .render_size(&uncropped, RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(
        rt.state.frame_px,
        (want_frame.w, want_frame.h),
        "the uncropped frame replaced the cropped one"
    );
    assert_ne!(
        rt.state.frame_px, cropped_frame,
        "the crop did change the frame"
    );
    let base_aspect = rt
        .state
        .preview
        .with_rgba(|w, h, _| w as f32 / h as f32)
        .unwrap();
    let frame_aspect = want_frame.w as f32 / want_frame.h as f32;
    assert!(
        (base_aspect - frame_aspect).abs() < 1e-2,
        "the fit base was refreshed for the uncropped frame: {base_aspect} vs {frame_aspect}"
    );
    let aspect = rt.state.preview_aspect();
    let want_uv = rt.state.zoom.visible_uv(aspect);
    let tile = rt.state.zoom_tile.as_ref().expect("uncropped tile");
    assert_eq!(tile.frame_px, rt.state.frame_px);
    assert!(
        uv_covers(tile.uv, want_uv),
        "the tile covers the uncropped visible region: {:?} vs {want_uv:?}",
        tile.uv
    );
}

#[test]
fn panning_before_the_rotated_fit_lands_still_refreshes_the_base() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.zoom_tile.is_some()
    });
    let before = rt.state.frame_px;

    // The rotation's ROI comes back with the new frame and is rejected: the tile is dropped
    // and a fit is in flight. Pan before it lands, superseding it with another ROI.
    rt.update(|s, _| set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final));
    settle(&mut rt, "rotated ROI rejected", |s| {
        s.zoom_tile.is_none() && s.rendered.is_pending()
    });
    assert_eq!(
        rt.state.frame_px, before,
        "a rejected ROI must not move the frame ahead of the base"
    );
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        s.zoom.pan_by(20.0, 10.0, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "base refreshed for the rotated frame", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final && t.frame_px == s.frame_px)
    });
    assert_eq!(rt.state.frame_px, (before.1, before.0));
    assert_eq!(rt.state.base_frame_px, rt.state.frame_px);
    let (w, h) = rt.state.preview.with_rgba(|w, h, _| (w, h)).unwrap();
    let want = before.1 as f32 / before.0 as f32;
    assert!(
        (w as f32 / h as f32 - want).abs() < 0.05,
        "the fit base has the rotated shape: {w}x{h}, want aspect {want}"
    );
}

#[test]
fn an_roi_is_never_requested_from_a_stale_fit_base() {
    let mut s = State::new();
    s.zoom.zoom = 2.0;
    s.frame_px = (400, 600);
    s.base_frame_px = (600, 400);
    assert!(
        !s.base_is_current(None),
        "a base with the old frame cannot anchor an ROI"
    );
    s.base_frame_px = (400, 600);
    assert!(s.base_is_current(None));
    s.base_crop_view = Some(InstanceId(1));
    assert!(!s.base_is_current(None), "a different crop view is stale");
    assert!(s.base_is_current(Some(InstanceId(1))));
}

#[test]
fn panning_before_the_crop_view_fit_lands_still_shows_the_overlay() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    // Close the panel and zoom in on the cropped output.
    tap(&mut rt, "panel-close");
    settle(&mut rt, "cropped preview", idle);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final)
    });

    // Re-open Geometry, pan, and supersede its fit with a zoomed ROI in the same turn: the
    // ROI lands on the old base, so only the forced fit can restore `base_crop_view`.
    rt.update(|s, _| {
        tap_tool(s, &ToolId::new("builtin.geometry"));
        let aspect = s.preview_aspect();
        s.zoom.pan_by(25.0, 10.0, aspect);
        s.render_fit(Quality::Final);
        s.render(Quality::Final);
    });
    settle(
        &mut rt,
        "crop-view base lands despite the superseded fit",
        |s| idle(s) && crop_view(s) == Some(id) && s.base_crop_view == Some(id),
    );
    rt.frame(0.0);
    assert!(
        rt.find(&format!("on-canvas-{}", id.0)).is_some(),
        "the crop overlay must appear after the pan won the race"
    );
}

#[test]
fn disabling_geometry_hides_its_crop_view_and_overlay() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.frame(0.0);
    assert_eq!(crop_view(&rt.state), Some(id));
    assert!(rt.find(&format!("on-canvas-{}", id.0)).is_some());

    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "geometry disabled", idle);
    assert_eq!(crop_view(&rt.state), None, "a disabled crop has no overlay");
    rt.frame(0.0);
    assert!(
        rt.find(&format!("on-canvas-{}", id.0)).is_none(),
        "the on-canvas box is hidden with the disabled tool"
    );
}

#[test]
fn reopening_an_unedited_pending_geometry_starts_on_crop_and_rotate() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    assert_eq!(rt.state.tabs.get(&id), Some(&1), "Geometry tab is open");

    tap(&mut rt, "panel-close");
    rt.frame(0.0);
    assert!(rt.state.pending.is_none());
    assert!(
        !rt.state.tabs.contains_key(&id),
        "closing the unedited pending tool drops its tab choice"
    );

    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    let reopened = rt
        .state
        .pending
        .as_ref()
        .expect("pending geometry again")
        .id;
    assert_eq!(
        reopened, id,
        "the next id is reused until the tool is edited"
    );
    let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    let rotate = [Seg::Key("geometry".into()), Seg::Key("rotate".into())];
    assert_eq!(rt.state.tabs.get(&reopened).copied().unwrap_or(0), 0);
    assert!(rt.find(&param_key(reopened, &straighten)).is_some());
    assert!(
        rt.find(&param_key(reopened, &rotate)).is_none(),
        "Crop & Rotate is the open tab again"
    );
}

#[test]
fn constrain_is_disabled_with_a_hint_when_400_percent_cannot_cover() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let path = |k: &str| [Seg::Key("geometry".into()), Seg::Key(k.into())];
    let extremes = [
        ("distortion", -100.0),
        ("vertical", -100.0),
        ("horizontal", -100.0),
        ("rotate", -45.0),
        ("aspect", -100.0),
        ("offset_x", 100.0),
        ("offset_y", -100.0),
    ];
    rt.update(|s, _| {
        for (key, value) in extremes {
            set_param(s, id, &path(key), value, Quality::Final);
        }
    });
    settle(&mut rt, "uncoverable transform", idle);
    let constrain = [Seg::Key("crop".into()), Seg::Key("constrain".into())];
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "another param already turned Constrain off"
    );
    let key = param_key(id, &constrain);
    rt.frame(0.0);
    assert!(rt.find(&key).is_some(), "Constrain switch");
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    assert!(
        texts
            .iter()
            .any(|t| t == "Can't fill the crop at these settings"),
        "the disabled toggle explains why: {texts:?}"
    );

    let switch = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .expect("Constrain switch element")
    };
    assert!(
        !switch(&rt).focusable,
        "the disabled switch is not focusable, so it cannot be toggled"
    );
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "the disabled toggle stays off"
    );

    // Once the transform is coverable again, the same switch is enabled.
    rt.update(|s, _| {
        for (key, _) in extremes {
            set_param(s, id, &path(key), 0.0, Quality::Final);
        }
    });
    settle(&mut rt, "coverable again", idle);
    rt.frame(0.0);
    assert!(
        switch(&rt).focusable,
        "Constrain is focusable again when 400% covers"
    );
}

#[test]
fn slider_drag_back_to_its_start_does_not_step_on_release() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("exposure".into())];
    rt.update(|s, _| set_param(s, id, &path, 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    let start_x = cx - 80.0; // off the thumb, so the press is a drag, not a tap on it

    rt.frame(1.0);
    rt.pointer_down(start_x, cy);
    rt.pointer_move(start_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(start_x, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(start_x, cy);
    settle(&mut rt, "drag released back at its start", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(1.5),
        "a drag that returned to its starting value must not step like a tap"
    );
}

#[test]
fn range_drag_back_to_its_start_does_not_step_on_release() {
    let id = InstanceId(1);
    let path = [Seg::Key("range".into())];
    let mut rec = record_with(id, "test.every_kind");
    rec.find_mut(id).unwrap().params = every_kind_tool().default_params().with(
        "range",
        ParamValue::Range(RangeVal {
            lo: 0.2,
            hi: 0.8,
            feather: 0.1,
        }),
    );
    let spec = AppSpec {
        init: State::new,
        view: every_kind_view,
        setup: None,
        poll: None,
        ..app()
    };
    let mut rt = App::new(spec).headless_runtime((390.0, 3000.0), Env::new(true, 1.0));
    let eng = engine_with(vec![every_kind_tool()]);
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);
    let key = format!("{}-bar", param_key(id, &path));
    let (cx, cy) = rt.find(&key).expect("range bar");
    // Right of the 0.8 handle (near the right end of the 330 pt bar) and off it, so a
    // release there without the drag would step it like a tap.
    let hi_x = cx + 91.0 + 20.0;

    rt.frame(1.0);
    rt.pointer_down(hi_x, cy);
    rt.pointer_move(hi_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(hi_x, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hi_x, cy);
    rt.frame(1.0 / 60.0);
    let Some(ParamValue::Range(r)) = current_value(&rt.state, id, &path).cloned() else {
        panic!("range value missing");
    };
    assert!(
        (r.hi - 0.8).abs() < 1e-4,
        "a range drag that returned to its start must not step on release: {r:?}"
    );
}

#[test]
fn pan_stays_clamped_when_the_panel_toggles() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.exposure")));
    settle(&mut rt, "panel open", idle);
    let open_stage = rt.state.zoom.stage_size();

    // Zoom far enough that the image is taller than the stage, then pin the pan to its
    // bottom limit while the panel is open.
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(6.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.zoom.pan_by(0.0, 1e6, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed to the bottom", |s| {
        idle(s)
            && s.zoom_tile
                .as_ref()
                .is_some_and(|t| t.quality == Quality::Final)
    });
    let open_max = max_pan(&rt.state);
    assert!(
        open_max[1] > 1.0 && (rt.state.zoom.pan[1] - open_max[1]).abs() < 1e-3,
        "pan reached the open-panel bottom limit: {:?} / {open_max:?}",
        rt.state.zoom.pan
    );

    tap(&mut rt, "panel-close");
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let closed_stage = rt.state.zoom.stage_size();
    assert!(
        closed_stage[1] > open_stage[1] + 1.0,
        "closing the panel grew the stage: {open_stage:?} -> {closed_stage:?}"
    );
    let closed_max = max_pan(&rt.state);
    assert!(
        closed_max[1] < open_max[1] - 1.0,
        "the closed stage has a lower allowed pan: {open_max:?} -> {closed_max:?}"
    );
    assert!(
        (rt.state.zoom.pan[1] - closed_max[1]).abs() < 1e-3,
        "pan re-clamped after the panel closed: {:?} / {closed_max:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn on_canvas_handles_map_correctly_when_zoomed_and_panned() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let eng = rt.state.engine.clone().unwrap();
    let frame = eng
        .tool_ctx(rt.state.rec.as_ref().unwrap(), id)
        .unwrap()
        .frame;
    // Place the crop rect inside the middle of the frame so its top-left corner stays inside
    // the zoomed viewport after zooming & panning.
    let start_rect = Rect::new(
        Pt::new(frame.width() * 0.35, frame.height() * 0.35),
        Pt::new(frame.width() * 0.75, frame.height() * 0.75),
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(start_rect),
            Quality::Final,
        )
    });
    settle(&mut rt, "initial crop", idle);
    rt.frame(0.0);

    // Zoom in 2.5× about the centre and pan slightly.
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        s.zoom
            .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, frame_px);
        s.zoom.pan_by(20.0, -10.0, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", idle);
    rt.frame(0.0);

    let (pcx, pcy) = rt.find("preview").expect("preview centre");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local[0], oy + handle_local[1]);

    // Drag the top-left crop corner handle by (+40, +20) screen points; image-space delta
    // must match 40/img_w * frame_w and 20/img_h * frame_h.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.pointer_up(hx + 40.0, hy + 20.0);
    settle(&mut rt, "zoomed handle drag", idle);
    let Some(ParamValue::Rect(moved_rect)) = current_value(&rt.state, id, &rect_path).cloned()
    else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 40.0 / img[2] * frame.width();
    let expected_y = start_rect.min.y + 20.0 / img[3] * frame.height();
    assert!(
        (moved_rect.min.x - expected_x).abs() < 1e-3
            && (moved_rect.min.y - expected_y).abs() < 1e-3,
        "handle mapped accurately while zoomed+panned: got {:?}, expected ({expected_x}, {expected_y})",
        moved_rect.min
    );
}

#[test]
fn zoom_roi_direct_vs_proxy_rebuild_preserves_fit_proxy() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use std::time::Instant;

    let eng = make_engine().expect("GPU");
    // 2400×1600 Bayer RAW (3.84 MP): large enough that fit proxy scale is 1600/2400 = 0.667,
    // while zoomed 100% view needs scale = 1.0 over a small visible ROI.
    let (w, h) = (2400u32, 1600u32);
    let data: Vec<f32> = (0..(w * h) as usize)
        .map(|i| 0.15 + 0.5 * ((i % 257) as f32 / 256.0))
        .collect();
    let rec = eng
        .add_source(SourceImage::new(
            SourceId("zoom-bench".into()),
            42,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.9, 1.0, 1.4],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();

    // Build initial fit preview (builds the 1600 px fit proxy once).
    let t0 = Instant::now();
    let fit = render_preview(&eng, &rec, 1, Quality::Final, None, None, 1).unwrap();
    let fit_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((fit.w, fit.h), (1600, 1067));
    let after_fit = eng.debug_stats();
    assert_eq!(after_fit.proxy_builds, 1);

    // Strategy A (chosen): zoom steps at 2.0×, 2.5×, 3.0× using render_preview's ROI path
    // (reuses fit proxy when scale <= fit_proxy_scale, bypasses full-frame proxy via
    // develop_at(1.0) above that), then return to fit.
    let mut direct_times_ms = Vec::new();
    for (i, z) in [2.0f32, 2.5, 3.0].iter().enumerate() {
        let half = 0.5 / z;
        let zr = ZoomRequest {
            uv: [0.5 - half, 0.5 - half, 0.5 + half, 0.5 + half],
            displayed_width_px: 1110.0 * z,
        };
        let t = Instant::now();
        let _ =
            render_preview(&eng, &rec, 2 + i as u64, Quality::Final, Some(zr), None, 1).unwrap();
        direct_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_direct = eng.debug_stats();
    assert_eq!(
        after_direct.proxy_builds, after_fit.proxy_builds,
        "direct ROI strategy never rebuilds the full-frame fit proxy"
    );
    let t_unzoom = Instant::now();
    let _ = render_preview(&eng, &rec, 10, Quality::Final, None, None, 1).unwrap();
    let unzoom_direct_ms = t_unzoom.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(
        eng.debug_stats().proxy_builds,
        after_fit.proxy_builds,
        "returning to fit reuses the intact fit proxy"
    );

    // Strategy B (alternative): rebuilding the full-frame proxy at each zoom scale < 1.0
    // (0.75, 0.85, 0.95), then returning to fit.
    let roi = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.7, 0.5));
    let mut rebuild_times_ms = Vec::new();
    for scale in [0.75f32, 0.85, 0.95] {
        let t = Instant::now();
        let _ = eng
            .render_pixels_native(
                &rec,
                RenderRequest {
                    roi: Some(roi),
                    scale,
                    proxy_scale: Some(scale),
                },
            )
            .unwrap();
        rebuild_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_rebuild = eng.debug_stats();
    assert!(
        after_rebuild.proxy_builds >= after_fit.proxy_builds + 3,
        "rebuilding proxy per zoom step triggers 3 full-frame proxy builds"
    );
    let t_unzoom2 = Instant::now();
    let _ = render_preview(&eng, &rec, 20, Quality::Final, None, None, 1).unwrap();
    let unzoom_rebuild_ms = t_unzoom2.elapsed().as_secs_f64() * 1000.0;

    eprintln!(
        "ZOOM_BENCH 2400x1600 RAW: fit={fit_ms:.1}ms | direct_roi={direct_times_ms:?}ms (unzoom={unzoom_direct_ms:.1}ms, proxy_builds={}) | proxy_rebuild={rebuild_times_ms:?}ms (unzoom={unzoom_rebuild_ms:.1}ms, proxy_builds={})",
        after_direct.proxy_builds,
        eng.debug_stats().proxy_builds
    );
}

#[test]
fn crop_handle_drag_updates_rect_and_output_size() {
    let mut rt = opened(); // 320×200 photo
    let full_w = preview_width(&rt.state);
    let eng = rt.state.engine.clone().unwrap();

    // Open Geometry through the normal toolbar tap flow (starts pending at default 0..100 rect).
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let aspect_path = [Seg::Key("crop".into()), Seg::Key("aspect".into())];
    let rot90_path = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview centre");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());

    // 1. Grab the bottom-right corner handle (comp = 2) and drag inward by (-60, -40) pt.
    // Nudge 2 pt inward so the press lands strictly inside the preview bounds (well within HIT_R).
    let br = widgets::image_to_local(frame.max, frame, img);
    let (hx, hy) = (ox + br[0] - 2.0, oy + br[1] - 2.0);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx - 60.0, hy - 40.0);
    rt.pointer_up(hx - 60.0, hy - 40.0);
    settle(&mut rt, "br handle drag", idle);

    assert!(rt.state.pending.is_none(), "drag promoted pending geometry");
    assert_eq!(rt.state.selected, Some(id));
    let Some(ParamValue::Rect(r1)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after br drag");
    };
    assert!(
        r1.min.x.abs() < 1e-4 && r1.min.y.abs() < 1e-4,
        "dragging bottom-right corner keeps top-left anchor fixed: {r1:?}"
    );
    assert!(
        r1.max.x < frame.max.x - 0.05 && r1.max.x > 0.2,
        "bottom-right x moved inward without collapsing: {r1:?}"
    );
    assert!(
        r1.max.y < frame.max.y - 0.03 && r1.max.y > 0.1,
        "bottom-right y moved inward without collapsing: {r1:?}"
    );
    let out1 = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert!(
        out1.w < 320 && out1.h < 200 && out1.w > 60 && out1.h > 40,
        "rendered output size shrank to match crop: {out1:?}"
    );
    assert_eq!(
        preview_width(&rt.state),
        full_w,
        "Crop & Rotate keeps showing the uncropped photo under the box"
    );

    // 2. Switch aspect to 1:1 (Enum(2)), reset rect to full, drag top-left inward -> stays square.
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Quality::Final,
        );
        set_param_value(s, id, &aspect_path, ParamValue::Enum(2), Quality::Final);
    });
    settle(&mut rt, "1:1 aspect", idle);
    rt.frame(0.0);

    // Effective 1:1 rect centered inside 1.0 × 0.625 is [0.1875..0.8125, 0..0.625].
    let eff_tl = Pt::new((1.0 - frame.height()) * 0.5, 0.0);
    let img2 = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let tl = widgets::image_to_local(eff_tl, frame, img2);
    let (tx, ty) = (ox + tl[0], oy + tl[1]);
    rt.frame(1.0);
    rt.pointer_down(tx, ty);
    rt.pointer_move(tx + 30.0, ty + 10.0);
    rt.pointer_up(tx + 30.0, ty + 10.0);
    settle(&mut rt, "1:1 tl drag", idle);

    let Some(ParamValue::Rect(r2)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after 1:1 drag");
    };
    assert!(
        (r2.width() - r2.height()).abs() < 1e-3,
        "1:1 aspect lock kept dragged crop square: {r2:?}"
    );
    let out2 = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert!(
        (out2.w as i32 - out2.h as i32).abs() <= 1 && out2.w < 200,
        "rendered output is square and smaller than 200px: {out2:?}"
    );

    // 3. Rotate 90° CW (portrait pre_crop_frame 0.625 × 1.0) with Free aspect, drag bottom-right.
    rt.update(|s, _| {
        set_param_value(s, id, &aspect_path, ParamValue::Enum(1), Quality::Final);
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0))),
            Quality::Final,
        );
        set_param_value(s, id, &rot90_path, ParamValue::Enum(1), Quality::Final);
    });
    settle(&mut rt, "rotate 90", idle);
    rt.frame(0.0);

    let pre_rot = Rect::new(Pt::new(0.0, 0.0), Pt::new(200.0 / 320.0, 1.0));
    let img3 = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let br3 = widgets::image_to_local(pre_rot.max, pre_rot, img3);
    let (bx, by) = (ox + br3[0] - 2.0, oy + br3[1] - 2.0);
    rt.frame(1.0);
    rt.pointer_down(bx, by);
    rt.pointer_move(bx - 30.0, by - 40.0);
    rt.pointer_up(bx - 30.0, by - 40.0);
    settle(&mut rt, "rotated br drag", idle);

    let Some(ParamValue::Rect(r3)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect after rotated drag");
    };
    assert!(
        r3.max.x < pre_rot.max.x - 0.03 && r3.max.y < pre_rot.max.y - 0.05,
        "handle mapped in post-rotate pre_crop_frame: {r3:?}"
    );
    let out3 = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert!(
        out3.w < 200 && out3.h < 320,
        "rotated cropped output shrank below 200×320: {out3:?}"
    );
}

#[test]
fn dragging_straighten_updates_the_geometry_rotate_slider() {
    let mut rt = opened();
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    rt.frame(0.0);
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("pending geometry").id;
    let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    let rotate = [Seg::Key("geometry".into()), Seg::Key("rotate".into())];
    let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];

    // Crop & Rotate is the first tab: its Straighten slider shows, Geometry's sliders don't.
    assert!(rt.find(&param_key(id, &rotate)).is_none());
    let (cx, cy) = rt
        .find(&param_key(id, &straighten))
        .expect("Straighten slider");
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 40.0, cy);
    rt.frame(1.0 / 60.0);
    let mid = current_scalar(&rt.state, id, &straighten).expect("dragged");
    assert!(mid > 0.0, "dragging right tilts clockwise: {mid}");
    assert_eq!(
        current_scalar(&rt.state, id, &rotate),
        Some(mid),
        "every drag step writes Geometry › Rotate too"
    );
    rt.pointer_up(cx + 40.0, cy);
    settle(&mut rt, "straighten released", idle);
    let angle = current_scalar(&rt.state, id, &straighten).unwrap();
    assert_eq!(current_scalar(&rt.state, id, &rotate), Some(angle));
    let zoom = current_scalar(&rt.state, id, &scale).unwrap();
    assert!(
        zoom > 100.0,
        "Constrain crop zoomed to cover the tilt: {zoom}"
    );

    // The Geometry tab's sliders show the real state.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    rt.frame(0.0);
    assert!(rt.find(&param_key(id, &straighten)).is_none());
    assert!(rt.find(&param_key(id, &rotate)).is_some(), "Rotate slider");
    let texts: Vec<String> = rt.elements().into_iter().filter_map(|e| e.text).collect();
    for want in [
        unit_text(angle, Unit::Degrees),
        unit_text(zoom, Unit::Percent),
    ] {
        assert!(
            texts.contains(&want),
            "Geometry tab shows {want}: {texts:?}"
        );
    }
}

#[test]
fn the_crop_box_maps_onto_the_uncropped_preview() {
    let mut rt = opened(); // 320×200 photo
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    rt.update(|s, _| {
        let path = |k: &str| [Seg::Key("crop".into()), Seg::Key(k.into())];
        set_param(s, id, &path("straighten"), 10.0, Quality::Final);
        set_param_value(s, id, &path("aspect"), ParamValue::Enum(1), Quality::Final);
        set_param_value(s, id, &path("rect"), ParamValue::Rect(crop), Quality::Final);
    });
    settle(&mut rt, "cropped", idle);
    rt.frame(0.0);
    settle(&mut rt, "crop view render", idle);
    let eng = rt.state.engine.clone().unwrap();
    let cropped = eng
        .render_size(rt.state.rec.as_ref().unwrap(), RenderRequest::full(1.0))
        .unwrap();
    assert_eq!(
        (cropped.w, cropped.h),
        (160, 128),
        "the edit itself is cropped"
    );

    // Crop & Rotate open: the preview is the straightened photo without the crop.
    assert_eq!(crop_view(&rt.state), Some(id));
    assert_eq!(rt.state.frame_px, (320, 200));
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());

    // The top-left handle sits where the crop's corner is on that preview: grabbing it there
    // and dragging moves exactly that corner. Mid-drag a preview of another shape lands; the
    // drag keeps mapping through the image rect it started with.
    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl[0], oy + tl[1]);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 10.0, hy + 6.0);
    rt.update(|s, _| s.frame_px = (200, 320));
    rt.pointer_move(hx + 20.0, hy + 12.0);
    rt.pointer_up(hx + 20.0, hy + 12.0);
    settle(&mut rt, "corner drag", idle);
    let Some(ParamValue::Rect(r)) = current_value(
        &rt.state,
        id,
        &[Seg::Key("crop".into()), Seg::Key("rect".into())],
    )
    .cloned() else {
        panic!("crop rect");
    };
    let want = Pt::new(
        crop.min.x + 20.0 / img[2] * frame.width(),
        crop.min.y + 12.0 / img[3] * frame.height(),
    );
    assert!(
        (r.min.x - want.x).abs() < 1e-3 && (r.min.y - want.y).abs() < 1e-3,
        "the grabbed corner followed the pointer: {r:?} vs {want:?}"
    );
    assert_eq!(r.max, crop.max, "the opposite corner stayed");

    // The Geometry tab shows the cropped result again.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    rt.frame(0.0);
    settle(&mut rt, "geometry tab render", idle);
    assert_eq!(crop_view(&rt.state), None);
    assert!(rt.state.frame_px.0 < 320, "{:?}", rt.state.frame_px);
}
