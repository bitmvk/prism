//! Headless tests of the real app: Rune runtime + Prism core on a real (or software) GPU.
//! They drive the same handlers a phone would, by tapping elements by key.

use super::*;
use crate::tool_row::{DEFAULT_PINS, MASKS_CELL, tool_order};
use prism_core::edit::SourceRef;
use prism_core::geom::{Mat3, Pt, Rect};
use prism_core::params::ParamSpec;
use prism_core::params::{Curve, RangeVal, WheelVal};
use prism_core::util::hash_bytes;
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
pub(super) fn photo_png2() -> Vec<u8> {
    let img = image::RgbImage::from_fn(240, 160, |x, y| {
        image::Rgb([(x * 255 / 239) as u8, (y * 255 / 159) as u8, 60])
    });
    let mut out = std::io::Cursor::new(Vec::new());
    img.write_to(&mut out, image::ImageFormat::Png).unwrap();
    out.into_inner()
}

fn runtime() -> Runtime<State> {
    runtime_at((390.0, 844.0))
}

/// The app in a window of `size` points, on the editor (the app itself starts on the Library;
/// its own tests are in `library_tests`).
fn runtime_at(size: (f32, f32)) -> Runtime<State> {
    let mut rt = App::new(app()).headless_runtime(size, Env::new(true, 3.0));
    rt.state.lib.screen = library_ui::Screen::Editor;
    rt
}

pub(super) fn toast_text(s: &State) -> &str {
    s.toast.as_ref().map_or("", |t| t.message.as_str())
}

/// Steps frames until `done` holds (background work lands through `poll`).
pub(super) fn settle(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    for _ in 0..3000 {
        rt.frame(1.0 / 60.0);
        if done(&rt.state) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}; toast: {:?}", rt.state.toast);
}

/// No work in flight and every landed answer consumed by `poll`.
pub(super) fn idle(s: &State) -> bool {
    !s.rendered.is_pending()
        && s.render_in_flight.is_none()
        && !s.proxy_upgrade.is_pending()
        && !s.needs_full_proxy
        && !s.tile_worker.is_busy()
        && !s.original_rendered.is_pending()
        && s.original_in_flight.is_none()
        && !s.opened.is_pending()
        && !s.open_in_flight
        && !s.exported.is_pending()
        && !s.settle.is_pending()
        && s.zoom_anim.is_none()
        && s.stage_anim.is_none()
        && s.crop_settle.is_none()
}

/// Returns the visible pyramid tile slots at the current zoom level for `ns`.
pub(super) fn current_visible_tiles(s: &State, ns: tiles::TileNamespace) -> Vec<tiles::TileSlot> {
    if !s.zoom.is_zoomed() || s.base_frame_px.0 == 0 || s.base_frame_px.1 == 0 {
        return Vec::new();
    }
    let pyramid = tiles::Pyramid::new(s.base_frame_px);
    let aspect = s.preview_aspect();
    let uv = s.zoom.visible_uv(aspect);
    let level = pyramid.target_level(s.zoom.displayed_width_px(aspect));
    let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
    let mut out = Vec::new();
    for ty in ty0..=ty1 {
        for tx in tx0..=tx1 {
            out.push(tiles::TileSlot {
                ns,
                crop_view: s.base_crop_view,
                frame_px: s.base_frame_px,
                level,
                tx,
                ty,
            });
        }
    }
    out
}

/// The drawn box `[x, y, w, h]` of a mounted element.
pub(super) fn element_rect(rt: &Runtime<State>, key: &str) -> [f32; 4] {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .rect
}

pub(super) fn tap(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    reveal_tool_cell(rt, key);
    reveal_in_panel(rt, key);
    reveal_in_layers(rt, key);
    reveal_in(rt, "export-options", key, 0.0);
    // Settings' page reaches under the system bar at the bottom.
    reveal_in(rt, "settings-body", key, 80.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

/// Opens the stack panel as a user does: Back closes any other panel (the floating stack
/// button shows only while none is open), then a tap on the button, and steps past the
/// panel's opening. With the stack panel open it closes it instead.
pub(super) fn toggle_stack(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    let open = panel_view(&rt.state);
    if open != PanelView::Hidden {
        rt.update(|s, _| close_panels(s));
        rt.frame(1.0);
        if open == PanelView::Stack {
            return;
        }
    }
    // Past the button's fade-in, then past the panel's opening, so its rows are where they
    // land.
    rt.frame(1.0);
    tap(rt, "stack");
    rt.frame(1.0);
}

/// Closes the open panel the way a user does (panels have no close button): by tapping the
/// cell or button that opened it again.
pub(super) fn close_panel(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    let s = &rt.state;
    let tool_of = |id: InstanceId| s.find_instance(id).expect("open instance").tool.0.clone();
    let key = match panel_view(s) {
        PanelView::Hidden => return,
        PanelView::Tool(id) => format!("tool-{}", tool_of(id)),
        // The stack's button hides while a panel is open: Back closes it.
        PanelView::Stack => {
            rt.update(|s, _| close_panels(s));
            rt.frame(1.0 / 60.0);
            return;
        }
        PanelView::Raw => "tool-raw".into(),
        PanelView::Tools => "tool-all".into(),
        // A mask layer's panel goes back to its mask's adjustments from the mask's thumbnail.
        PanelView::Layer(_) => {
            let mask = s.masks.open_mask().expect("a selected mask");
            format!("mask-thumb-{}", mask.0)
        }
        // The Layers cell closes the Layers panel and the feather's reached from it.
        PanelView::MaskFeather(_) | PanelView::MaskLayers(_) => "tool-layers".into(),
    };
    if rt.find(&key).is_none() {
        // A test tool that is not pinned: what its cell would do.
        rt.update(|s, _| close_panels(s));
        rt.frame(1.0 / 60.0);
        return;
    }
    tap(rt, &key);
}

/// Opens the selected mask's Layers panel, as a finger would, when `key` is one of its
/// controls and not there: from a selected layer its mask's thumbnail goes back to it, else
/// the Layers cell opens it. Then scrolls its layer list (and the panel) to `key`.
pub(super) fn reveal_in_layers(rt: &mut Runtime<State>, key: &str) {
    const LAYERS_KEYS: [&str; 8] = [
        "mask-layer-",
        "mask-add-layer",
        "mask-hide",
        "mask-invert",
        "mask-feather",
        "mask-actions",
        "drag-",
        "toggle-",
    ];
    let shown = |rt: &Runtime<State>, key: &str| {
        rt.elements()
            .iter()
            .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
    };
    let press = |rt: &mut Runtime<State>, key: &str| {
        let (x, y) = rt.find(key).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        // Past the panel's growth.
        rt.frame(1.0);
    };
    if !rt.state.masks.open() || !LAYERS_KEYS.iter().any(|k| key.starts_with(k)) {
        return;
    }
    if !shown(rt, key)
        && rt.state.masks.layer_selected()
        && let Some(mask) = rt.state.masks.open_mask()
    {
        press(rt, &format!("mask-thumb-{}", mask.0));
    }
    if !shown(rt, key) && !masks::layers_open(&rt.state) && shown(rt, "tool-layers") {
        press(rt, "tool-layers");
    }
    reveal_in(rt, "mask-layers", key, 0.0);
    reveal_in_panel(rt, key);
}

/// Scrolls the bottom panel, as a finger would, until its element `key` is wholly in view
/// (panels are capped at a third of the window, a bit more for a mask layer, and content that
/// doesn't fit even with packed slider rows scrolls).
pub(super) fn reveal_in_panel(rt: &mut Runtime<State>, key: &str) {
    reveal_in(rt, "panel", key, PANEL_PAD_B);
}

/// Scrolls the vertical scroller `scroller` (its content ending `pad_b` above its bottom), as a
/// finger would, until its element `key` is wholly in view.
fn reveal_in(rt: &mut Runtime<State>, scroller: &str, key: &str, pad_b: f32) {
    let live = |rt: &Runtime<State>, k: &str| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k) && !e.exiting)
    };
    let (Some(panel), Some(e)) = (live(rt, scroller), live(rt, key)) else {
        return;
    };
    if !e.path.starts_with(&panel.path) || e.path == panel.path || e.rect[3] > panel.rect[3] {
        return;
    }
    let (p, r) = (panel.rect, e.rect);
    let below = r[1] + r[3] - (p[1] + p[3] - pad_b);
    let above = p[1] - r[1];
    let dy = if below > 0.0 {
        -below
    } else if above > 0.0 {
        above
    } else {
        return;
    };
    rt.wheel_xy(p[0] + p[2] * 0.5, p[1] + p[3] * 0.5, 0.0, dy);
    rt.frame(1.0);
}

/// Scrolls the tool row, as a finger would, until its cell `key` is on screen.
fn reveal_tool_cell(rt: &mut Runtime<State>, key: &str) {
    // The tools browser's tabs scroll sideways the same way.
    let row_key = if key.starts_with("tools-tab-") {
        "tools-tabs"
    } else {
        "tools"
    };
    if !(key.starts_with("tool-") || key.starts_with("tools-tab-"))
        || rt.find(row_key).is_none()
        || rt.find(key).is_none()
    {
        return;
    }
    let row = element_rect(rt, row_key);
    let cell = element_rect(rt, key);
    if cell[0] >= row[0] && cell[0] + cell[2] <= row[0] + row[2] {
        return;
    }
    let (x, y) = (row[0] + row[2] * 0.5, row[1] + row[3] * 0.5);
    rt.wheel_xy(x, y, x - (cell[0] + cell[2] * 0.5), 0.0);
    rt.frame(1.0);
}

/// Scrolls the open panel, as a finger would, until its row `key` is fully inside it.
pub(super) fn reveal_panel_row(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    let panel = element_rect(rt, "panel");
    let row = element_rect(rt, key);
    if row[1] >= panel[1] && row[1] + row[3] <= panel[1] + panel[3] {
        return;
    }
    let (x, y) = (panel[0] + panel[2] * 0.5, panel[1] + panel[3] * 0.5);
    rt.wheel_xy(x, y, 0.0, y - (row[1] + row[3] * 0.5));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
}

/// Opens `name` with `bytes` through the app's real open path.
pub(super) fn open_via(rt: &mut Runtime<State>, name: &str, bytes: Vec<u8>) {
    rt.update(|s, _| s.open(FileHandle::from_bytes(name, bytes)));
}

/// Starts the app, waits for the GPU, opens the test photo through the real open path.
pub(super) fn opened() -> Runtime<State> {
    opened_at((390.0, 844.0))
}

/// [`opened`] in a window of `size` points.
pub(super) fn opened_at(size: (f32, f32)) -> Runtime<State> {
    let mut rt = runtime_at(size);
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    assert!(
        rt.state.icons.contains_key("builtin.basic"),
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
    // The standalone exposure / tone / presence / clarity tools were folded into Basic, and
    // White Balance was split back out of it, leaving 12 offered image tools.
    assert!(tools.len() >= 12, "{tools:?}");
    assert!(tools.contains(&ToolId::new("builtin.white_balance")));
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
        assert!(
            rt.state.toast.is_none(),
            "{t}: unexpected error toast {:?}",
            rt.state.toast
        );
        assert!(rt.state.has_preview);
        rt.frame(0.0);
    }
    assert_eq!(instances(&rt.state).len(), tools.len());
}

#[test]
fn tapping_icons_adds_selects_and_edits() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.basic");
    assert!(rt.state.pending.is_some(), "exposure opens pending");
    assert!(
        instances(&rt.state).is_empty(),
        "opening a tool without editing leaves the stack empty"
    );
    // Closing without changes leaves the stack untouched.
    tap(&mut rt, "tool-builtin.basic");
    assert!(instances(&rt.state).is_empty());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    // Re-open pending and make a real edit: now it enters the stack.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().expect("pending again").id;
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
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
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());
    // Tapping the active icon closes its panel; tapping again re-selects it without adding twice.
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, None, "the active icon deselects");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.basic");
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
            .get_at_as::<f32>("tone.exposure"),
        Some(0.0)
    );
    tap(&mut rt, &format!("toggle-tool-{}", id.0));
    assert!(!instances(&rt.state)[0].1);
}

#[test]
fn stack_panel_reorders_hides_and_removes() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "render", idle);
    assert_eq!(
        instances(&rt.state)
            .iter()
            .map(|i| i.0.as_str())
            .collect::<Vec<_>>(),
        ["builtin.basic", "builtin.vignette"]
    );
    toggle_stack(&mut rt);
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
    assert_eq!(
        rt.state.stack_drag.map(|d| d.to_display),
        Some(1),
        "tracks target drop slot mid-drag"
    );
    rt.pointer_up(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        instances(&rt.state)[0].0,
        "builtin.vignette",
        "moved earlier by drag-and-drop"
    );
    // Let drop-glide animation settle before tapping row buttons.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, &format!("toggle-{}", vignette.0));
    assert!(!instances(&rt.state)[0].1, "hidden");
    tap(&mut rt, &format!("remove-{}", vignette.0));
    assert_eq!(instances(&rt.state).len(), 1, "removed");
    settle(&mut rt, "render", idle);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );
    close_panel(&mut rt);
    assert!(!rt.state.show_stack);
}

#[test]
fn reorder_advisories_are_allowed_without_warning_ui() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "tools added", idle);
    let vignette = rt.state.rec.as_ref().unwrap().stack[1].id();
    assert_eq!(instances(&rt.state)[0].0, "builtin.geometry");

    // Moving vignette before geometry violates vignette's "after geometry" advisory. The
    // move stays allowed and no advisory warning or toast is shown.
    rt.update(|s, _| {
        assert!(
            reorder_entry(s, Place::Stack, vignette, 0),
            "the move is allowed"
        );
    });
    settle(&mut rt, "reorder render", idle);
    assert_eq!(instances(&rt.state)[0].0, "builtin.vignette");
    rt.frame(0.0);
    assert!(
        rt.find("warning").is_none(),
        "no advisory warning note on screen"
    );
    assert!(rt.state.toast.is_none(), "advisory does not raise a toast");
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
    assert_eq!(rt.state.frame_px, (240, 160));
    assert!(rt.find("status").is_none(), "status bar removed");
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
                frame_px: (320, 200),
                crop_view: None,
                edit_rev: 0,
                rec: None,
                open_gen: 0,
                binned: false,
                elapsed_ms: 0,
                stack_ms: 0,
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
                frame_px: (1800, 900),
                crop_view: None,
                edit_rev: 0,
                rec: None,
                open_gen: 0,
                binned: false,
                elapsed_ms: 0,
                stack_ms: 0,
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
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
                &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
                v,
                Quality::Interactive,
            );
        }
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.5,
            Quality::Final,
        );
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure", idle);
    let id = rt.state.selected.expect("exposure selected");
    rt.frame(0.0);
    let (x, y) = rt
        .find(&param_key(
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
        ))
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
        s.rendered.request((), move |_| {
            guard(
                || -> Result<PreviewOut, String> { panic!("worker exploded") },
                |e| e,
            )
        });
    });
    settle(&mut rt, "panic surfaces as an error", |s| {
        toast_text(s).contains("worker exploded")
    });
    assert!(
        toast_text(&rt.state).starts_with("Render failed"),
        "{:?}",
        rt.state.toast
    );
    assert!(!rt.state.rendered.is_pending(), "the slot settled");
}

/// The files the test media's export location holds.
pub(super) fn exported_files(rt: &Runtime<State>) -> Vec<crate::media::ExportedFile> {
    exports_of(&rt.state)
}

pub(super) fn exports_of(s: &State) -> Vec<crate::media::ExportedFile> {
    let sink = s.lib.media.exports().expect("test media");
    sink.files.lock().unwrap().clone()
}

/// Opens the export panel and presses its Export.
pub(super) fn export_now(rt: &mut Runtime<State>) {
    tap(rt, "export");
    assert!(rt.state.export_panel.is_some(), "the export panel opened");
    tap(rt, "export-go");
    assert!(rt.state.export_panel.is_none(), "Export closes the panel");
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
    // The choice is an undo step like any edit.
    let demosaic = |rt: &Runtime<State>| {
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .raw
            .as_ref()
            .unwrap()
            .demosaic
            .tool
            .clone()
    };
    tap(&mut rt, "undo");
    settle(&mut rt, "undone", idle);
    assert_ne!(demosaic(&rt), bilinear);
    tap(&mut rt, "redo");
    settle(&mut rt, "redone", idle);
    assert_eq!(demosaic(&rt), bilinear);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );

    // RAW settings have their own tool-bar entry, and closing them hides the panel.
    rt.frame(0.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-raw");
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    settle(&mut rt, "raw render", idle);
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn raw_panel_toggles_vignette_correction_and_names_its_source() {
    use prism_core::io::{Cfa, LensInfo, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let mut img = SourceImage::new(
        SourceId("raw-lens".into()),
        11,
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
        }),
    );
    img.lens = Some(Arc::new(LensInfo {
        camera_make: "Sony".into(),
        camera_model: "NEX-7".into(),
        lens_make: "Sony".into(),
        lens_model: "E 16mm F2.8".into(),
        focal_length: Some(16.0),
        f_number: Some(2.8),
        crop_factor: None,
    }));
    let rec = eng.add_source(img).unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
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
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    // Let the panel finish opening so the whole row is on screen.
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let [_, y, _, h] = element_rect(&rt, "raw-vignette");
    assert!(y + h <= 844.0, "the switch fits on screen: {y} + {h}");
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "Lens profile: Sony E 16mm f/2.8"),
        "{:?}",
        texts(&rt)
    );
    let vignette = ToolId::new("builtin.raw.vignette");
    let on = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools.iter().filter(|t| t.tool == vignette).count()
    };
    assert_eq!(
        on(&rt),
        0,
        "not in a record made by the engine (the app adds it on open)"
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected render", idle);
    assert_eq!(on(&rt), 1);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "uncorrected render", idle);
    assert_eq!(on(&rt), 0);
    // Each toggle is an undo step.
    tap(&mut rt, "undo");
    settle(&mut rt, "undone", idle);
    assert_eq!(on(&rt), 1);
}

#[test]
fn vignette_correction_reports_an_empty_estimate_as_unavailable() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    // A flat frame without camera or lens data: nothing to estimate.
    let rec = eng
        .add_source(SourceImage::new(
            SourceId("raw-flat".into()),
            12,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data: vec![0.2; 96 * 64],
                wb: [1.0, 1.0, 1.0],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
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
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Estimated"),
        "{:?}",
        texts(&rt)
    );
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected render", idle);
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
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
        name: None,
    }));
    let spec = |key: &str, kind: ParamKind| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind,
        group: None,
        hidden: false,
        gesture: true,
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
        name: None,
    }));
    rec
}

#[test]
fn panel_opens_only_for_a_tool_stack_or_raw_settings() {
    let id = InstanceId(7);
    let mut s = State::new();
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

#[test]
fn the_panel_appears_and_disappears_from_real_taps() {
    let mut rt = opened();
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.basic");
    let id = rt
        .state
        .pending
        .as_ref()
        .expect("exposure opened pending")
        .id;
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, &format!("reset-{}", id.0)); // a second tap on the icon is not needed
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "icon closes");
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "× closes");
    assert_eq!(rt.state.selected, None);
    assert!(rt.state.pending.is_none());
    toggle_stack(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

/// A tool with every parameter kind that has a reset control, each with a schema default
/// that differs from the kind's zero value. Temperature is a real built-in parameter.
/// An engine with the built-ins plus `extra` test tools. Every value the app writes is
/// validated against the registered schema, so tests with made-up params register them.
pub(super) fn engine_with(extra: Vec<ToolDef>) -> Arc<Engine> {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    for def in extra {
        reg.add_tool(def).unwrap();
    }
    Arc::new(Engine::new(gpu_context().unwrap(), reg))
}

/// A pass-through Pixel tool `id` with the given parameters.
pub(super) fn test_tool(id: &str, params: Vec<ParamSpec>) -> ToolDef {
    let mut def = prism_tools::tools()
        .into_iter()
        .find(|d| d.id.0 == "builtin.basic")
        .unwrap();
    def.id = ToolId::new(id);
    def.kind = ToolKind::Pixel {
        wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }".into(),
        reads_image: false,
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
        hidden: false,
        gesture: true,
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
        track_h: widgets::SLIDER_TRACK_H,
        state: s,
    };
    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0));
    let (handles_vis, handles_in) = widgets::on_canvas(
        inst,
        &def,
        &def.params,
        frame,
        1.0,
        &widgets::LineLayer::at_rest([200.0, 200.0], [0.0, 0.0, 200.0, 200.0]),
        false,
    )
    .unwrap();
    let mut c = col()
        .w_full()
        .gap(14.0)
        .child(el().size(200.0, 200.0).child(handles_vis).child(handles_in));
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
            hidden: false,
            gesture: true,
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
        && let Some((vis, input)) = widgets::on_canvas(
            inst,
            &def,
            &def.params,
            Rect::new(Pt::new(0.0, 0.0), Pt::new(100.0, 100.0)),
            1.0,
            &widgets::LineLayer::at_rest([200.0, 200.0], [0.0, 0.0, 200.0, 200.0]),
            false,
        )
    {
        c = c.child(el().size(200.0, 200.0).child(vis).child(input));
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
            name: None,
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

    // Two quick taps at `(x, y)`; the value at `path` must become `want`.
    let resets_at =
        |rt: &mut Runtime<State>, element: &str, x: f32, y: f32, path: &[Seg], want: ParamValue| {
            // Let any earlier tap age out, so clicks are counted from one again.
            rt.frame(1.0);
            assert_ne!(
                current_value(&rt.state, id, path),
                Some(&want),
                "{element} starts away from the default"
            );
            for _ in 0..2 {
                rt.pointer_down(x, y);
                rt.pointer_up(x, y);
                rt.frame(1.0 / 60.0);
            }
            assert_eq!(
                current_value(&rt.state, id, path),
                Some(&want),
                "{element} resets to the schema default"
            );
        };
    let elem_rect = |rt: &Runtime<State>, key: &str| -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key))
            .unwrap_or_else(|| panic!("no element `{key}`"))
            .rect
    };
    let at = |path: &[Seg]| param_key(id, path);

    // Scalar sliders reset ONLY when double-tap lands on the thumb.
    rt.frame(0.0);
    for (path, cur, (lo, hi), want) in [
        (
            vec![key("temperature")],
            4000.0f32,
            (2000.0f32, 50000.0f32),
            V::Float(6500.0),
        ),
        (vec![key("float")], -4.0, (-10.0, 10.0), V::Float(2.5)),
        (vec![key("int")], 8.0, (0.0, 9.0), V::Int(3)),
        (vec![key("angle")], -90.0, (-180.0, 180.0), V::Float(12.0)),
        (
            vec![key("nest"), key("inner")],
            -4.0,
            (-10.0, 10.0),
            V::Float(2.5),
        ),
        (
            vec![key("range"), Seg::Comp(2)],
            0.3,
            (0.0, 0.5),
            range(0.4, 0.6, 0.1),
        ),
        (
            vec![key("wheel"), Seg::Comp(2)],
            0.5,
            (-1.0, 1.0),
            wheel(10.0, 0.9, -0.2),
        ),
    ] {
        let k = at(&path);
        let r = elem_rect(&rt, &k);
        let t = ((cur - lo) / (hi - lo)).clamp(0.0, 1.0);
        let thumb_x = r[0] + t * r[2];
        let cy = r[1] + r[3] * 0.5;
        resets_at(&mut rt, &k, thumb_x, cy, &path, want);
    }
    // Range bar resets when double-tap lands on a handle (lo = 0.4).
    let path = [key("range")];
    let bar_k = format!("{}-bar", at(&path));
    let bar_r = elem_rect(&rt, &bar_k);
    let lo_x = bar_r[0] + 16.0 + 0.4 * (bar_r[2] - 32.0);
    resets_at(
        &mut rt,
        &bar_k,
        lo_x,
        bar_r[1] + bar_r[3] * 0.5,
        &path,
        range(0.2, 0.8, 0.1),
    );
    // Wheel resets when double-tap lands on the puck (hue = 10°, sat = 0.9).
    let path = [key("wheel")];
    let disc_k = format!("{}-disc", at(&path));
    let disc_r = elem_rect(&rt, &disc_k);
    let radius = disc_r[2].min(disc_r[3]) * 0.5;
    let angle = 10.0f32.to_radians();
    let puck_x = disc_r[0] + disc_r[2] * 0.5 + angle.cos() * 0.9 * radius;
    let puck_y = disc_r[1] + disc_r[3] * 0.5 - angle.sin() * 0.9 * radius;
    resets_at(
        &mut rt,
        &disc_k,
        puck_x,
        puck_y,
        &path,
        wheel(120.0, 0.4, -0.2),
    );
    // Curve resets on double-tap on empty graph space; matrix cell resets on double-tap.
    let path = [key("curve")];
    let graph_k = format!("{}-graph", at(&path));
    let (gx, gy) = rt.find(&graph_k).unwrap();
    resets_at(
        &mut rt,
        &graph_k,
        gx,
        gy,
        &path,
        V::Curve(Curve::flat(0.35)),
    );
    let path = [key("matrix")];
    let mat_k = format!("{}-4", at(&path));
    let (mx, my) = rt.find(&mat_k).unwrap();
    // Double-tapping cell 4 ([1][1]) resets ONLY that cell to its schema default (1.0),
    // leaving the other modified cells (0.5) intact.
    resets_at(
        &mut rt,
        &mat_k,
        mx,
        my,
        &path,
        V::Matrix3(Mat3([[0.5, 0.5, 0.5], [0.5, 1.0, 0.5], [0.5, 0.5, 0.5]])),
    );
    let mut resets = |element: String, offset: [f32; 2], path: &[Seg], want: ParamValue| {
        let (x, y) = rt
            .find(&element)
            .unwrap_or_else(|| panic!("no element `{element}`"));
        resets_at(&mut rt, &element, x + offset[0], y + offset[1], path, want);
    };
    let centre = [0.0, 0.0];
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
fn a_late_startup_engine_does_not_reset_an_open_photo() {
    let mut rt = opened();
    assert_eq!(rt.state.frame_px, (320, 200));
    // The desktop scene used to race setup this way: a startup answer landed after the
    // scene's photo was open.
    let eng = rt.state.engine.clone().unwrap();
    rt.update(|s, _| {
        s.startup.request((), move |_| Ok(eng));
    });
    settle(&mut rt, "late startup", idle);
    assert!(
        rt.state.toast.is_none(),
        "no unexpected toast on late startup"
    );
    assert!(rt.state.rec.is_some());
    assert!(rt.state.has_preview);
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
fn color_grading_wheels_have_a_hue_slider_that_sets_the_wheel_hue() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let id = rt.state.selected.expect("color grading selected");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let shadows = [Seg::Key("shadows".into())];
    let hue = [Seg::Key("shadows".into()), Seg::Comp(0)];
    let wheel = |rt: &Runtime<State>| match current_value(&rt.state, id, &shadows) {
        Some(ParamValue::Wheel(w)) => *w,
        v => panic!("shadows wheel: {v:?}"),
    };

    // In a phone's panel (a third of the window) the Hue slider sits beside the wheel.
    let h = element_rect(&rt, &param_key(id, &hue));
    let disc = element_rect(&rt, &format!("p{}-shadows-disc", id.0));
    assert!(h[0] > disc[0] + disc[2], "beside the wheel: {h:?} {disc:?}");

    // Its value, in degrees, can be typed exactly; the disc's saturation stays.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("shadows".into()), Seg::Comp(1)],
            0.4,
            Quality::Final,
        )
    });
    tap(&mut rt, &format!("{}-value", param_key(id, &hue)));
    let field = rt.state.value_entry.clone().expect("dialog open");
    assert_eq!(field.label, "Hue");
    assert_eq!(field.range, (0.0, 360.0));
    type_value(&mut rt, "200");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "hue typed", idle);
    let w = wheel(&rt);
    assert!(
        (w.hue - 200.0).abs() < 1e-3 && (w.sat - 0.4).abs() < 1e-6,
        "{w:?}"
    );

    // A tap right of the thumb steps the hue up.
    rt.frame(1.0);
    reveal_in_panel(&mut rt, &param_key(id, &hue));
    let h = element_rect(&rt, &param_key(id, &hue));
    let (x, y) = (h[0] + h[2] - 4.0, h[1] + h[3] * 0.5);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert!(wheel(&rt).hue > 200.0, "{:?}", wheel(&rt));

    // 360° is stored as 0°, the default: applied without an error toast.
    rt.frame(1.0);
    tap(&mut rt, &format!("{}-value", param_key(id, &hue)));
    type_value(&mut rt, "360");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "hue 360", idle);
    assert_eq!(wheel(&rt).hue, 0.0);
    assert!(rt.state.toast.is_none(), "{:?}", rt.state.toast);
    rt.update(|s, _| set_param(s, id, &hue, 360.0, Quality::Final));
    assert_eq!(wheel(&rt).hue, 0.0, "a drag to the end too");

    // Dimmed while saturation is 0, where the hue does nothing.
    let opacity = |rt: &mut Runtime<State>| {
        rt.frame(1.0 / 60.0);
        let key = param_key(id, &hue);
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
            .unwrap()
            .opacity
    };
    assert!((opacity(&mut rt) - 1.0).abs() < 1e-3);
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("shadows".into()), Seg::Comp(1)],
            0.0,
            Quality::Final,
        )
    });
    assert!((opacity(&mut rt) - widgets::HUE_IDLE_OPACITY).abs() < 1e-3);

    // Each wheel has its own.
    tap(&mut rt, &widgets::wheel_swatch_key(id, &[], 1));
    let mid_hue = [Seg::Key("midtones".into()), Seg::Comp(0)];
    assert!(rt.find(&param_key(id, &mid_hue)).is_some());
    assert!(rt.find(&param_key(id, &hue)).is_none());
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
pub(super) fn synthetic_dng(w: u32, h: u32) -> Vec<u8> {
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
fn slider_single_tap_relative_drag_and_off_thumb_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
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

    // 3. Double-tap off-thumb: acts as two step-taps (never resets to default).
    rt.frame(1.0);
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    rt.frame(1.0 / 60.0);
    let after_first = current_scalar(&rt.state, id, &path).expect("first tap value");
    assert!(
        (after_first - (after_drag - 0.1)).abs() < 1e-4,
        "first tap of an off-thumb double-tap nudges one notch: {after_first} vs {after_drag}"
    );
    rt.pointer_down(off_x, cy);
    rt.pointer_up(off_x, cy);
    settle(&mut rt, "off-thumb double-tap steps", idle);
    let after_second = current_scalar(&rt.state, id, &path).expect("second tap value");
    assert!(
        (after_second - (after_drag - 0.2)).abs() < 1e-4,
        "second tap off-thumb nudges a second notch instead of resetting: {after_second} vs {after_drag}"
    );

    // 4. Double-tap ON the thumb: resets cleanly to the schema default (0.0).
    let slider_k = param_key(id, &path);
    let slider_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(slider_k.as_str()))
        .unwrap()
        .rect;
    let thumb_t = (after_second - (-5.0)) / 10.0;
    let thumb_x = slider_rect[0] + thumb_t * slider_rect[2];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, cy);
        rt.pointer_up(thumb_x, cy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "thumb double-tap reset", idle);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "double-tap on thumb resets to schema default"
    );
}

#[test]
fn slider_tap_on_the_thumb_does_nothing() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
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
    // Tap within the generous 24 dp phone thumb hit radius (|300 - 280| = 20 <= 24) is ignored;
    // tap cleanly outside it (|310 - 280| = 30 > 24) steps by the integer schema step of 1.
    assert_eq!(
        widgets::slider_tap_value(8.0, 300.0, 280.0, (0.0, 9.0), 1.0),
        None
    );
    assert_eq!(
        widgets::slider_tap_value(8.0, 310.0, 280.0, (0.0, 9.0), 1.0),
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
    assert!(rt.find("in-stack-builtin.basic").is_none());

    // Opening a tool creates a pending panel without adding it to the stack.
    tap(&mut rt, "tool-builtin.basic");
    assert!(instances(&rt.state).is_empty());
    let pending_id = rt.state.pending.as_ref().expect("pending exposure").id;
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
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
    close_panel(&mut rt);
    assert!(instances(&rt.state).is_empty());
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.basic").is_none(),
        "closed unedited tool gets no in-stack dot"
    );

    // Reopen and drag the slider: first real change inserts at Engine::insert_index.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().expect("pending exposure").id;
    rt.frame(1.0);
    let (sx, sy) = rt.find(&param_key(id, &exp_path)).expect("slider");
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 40.0, sy);
    rt.pointer_up(sx + 40.0, sy);
    settle(&mut rt, "pending promoted", idle);
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());

    // Closing the panel now shows the "already in stack" dot on the exposure icon.
    close_panel(&mut rt);
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.basic").is_some(),
        "committed tool shows in-stack dot when not active"
    );

    // Double-tapping ON the thumb back to default does NOT remove an already-added instance.
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(1.0);
    let exp_k = param_key(id, &exp_path);
    let r = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(exp_k.as_str()))
        .expect("slider")
        .rect;
    let cur = current_scalar(&rt.state, id, &exp_path).unwrap();
    let thumb_x = r[0] + ((cur - (-5.0)) / 10.0) * r[2];
    let sy = r[1] + r[3] * 0.5;
    for _ in 0..2 {
        rt.pointer_down(thumb_x, sy);
        rt.pointer_up(thumb_x, sy);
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
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.color_grading")));
    let cg_id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            cg_id,
            &[Seg::Key("balance".into())],
            25.0,
            Quality::Final,
        )
    });
    settle(&mut rt, "color grading promoted", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        ["builtin.basic", "builtin.color_grading", "builtin.vignette"],
        "pending tools insert at Engine::insert_index"
    );
}

#[test]
fn stack_drag_reordering_validates_rules_and_renders_once() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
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
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        )
    });
    settle(&mut rt, "exposure edited", idle);

    toggle_stack(&mut rt);
    rt.frame(0.0);
    // Verify bottom-to-top display: vignette (top) -> color_grading -> exposure (bottom).
    let (_, y_vig) = rt.find(&format!("entry-{}", vig_id.0)).expect("vig");
    let (_, y_cg) = rt.find(&format!("entry-{}", cg_id.0)).expect("cg");
    let (_, y_exp) = rt.find(&format!("entry-{}", exp_id.0)).expect("exp");
    assert!(y_vig < y_cg && y_cg < y_exp, "{y_vig} < {y_cg} < {y_exp}");

    // Row edit button opens that exact instance in its tool panel (replacing stack-reset).
    assert!(
        rt.find(&format!("stack-reset-{}", exp_id.0)).is_none(),
        "stack rows no longer have reset buttons"
    );
    tap(&mut rt, &format!("stack-edit-{}", exp_id.0));
    assert!(!rt.state.show_stack);
    assert_eq!(rt.state.selected, Some(exp_id));
    assert_eq!(instances(&rt.state).len(), 3);
    toggle_stack(&mut rt);
    rt.frame(0.0);
    settle(&mut rt, "stack reopened", idle);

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
        ["builtin.color_grading", "builtin.vignette", "builtin.basic"]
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
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, mosaic_id, 0));
    assert!(!moved, "invalid input-kind move must be refused");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before_stack);
    assert!(
        toast_text(&rt.state).starts_with("Cannot move:"),
        "toast explains refusal: {:?}",
        rt.state.toast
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
    settle(&mut rt, "raw preview", |s| s.has_preview && idle(s));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.selected.unwrap();

    // Direct refusal when trying to move the RAW demosaic entry itself.
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, raw_demosaic_id, 0));
    assert!(!moved, "RAW demosaic cannot move");
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "short refusal toast mentions RAW: {:?}",
        rt.state.toast
    );

    // Dragging a tool downward past the bottom onto the fixed RAW row refuses with a toast.
    toggle_stack(&mut rt);
    rt.frame(0.0);
    assert!(rt.find("entry-raw").is_some(), "RAW block shown at bottom");
    let (hx, hy) = rt.find(&format!("drag-{}", exp_id.0)).expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "dropping below RAW shows refusal toast: {:?}",
        rt.state.toast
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
    reveal_in_panel(&mut rt, &param_key(id, &sat_path));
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

    // Double-tapping the Saturation thumb resets sat to 0.0 without altering hue/lum.
    let track = element_rect(&rt, &param_key(id, &sat_path));
    let thumb_x = track[0]
        + widgets::SLIDER_KNOB_D * 0.5
        + after_slider.sat * (track[2] - widgets::SLIDER_KNOB_D);
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, sy);
        rt.pointer_up(thumb_x, sy);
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

    // 1. Two-finger touch pinch zooms about the pinch centre via GPU frame transform (deferring
    //    tile rendering until gesture end), shows reset-zoom, and renders sharp ROI on release
    //    without rebuilding the full-frame fit proxy.
    let gen_before_pinch = rt.state.generation.load(Ordering::SeqCst);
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
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before_pinch,
        "no engine/tile render scheduled mid-pinch"
    );
    assert!(
        rt.find("reset-zoom").is_some(),
        "reset-zoom button visible while zoomed"
    );
    // Release both fingers -> Final sharp tiles (+ margin ring) land immediately.
    rt.touch(2, TouchPhase::Ended, px + 75.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 75.0, py, 0.05);
    settle(&mut rt, "final pinch tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_before = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis_before.is_empty(), "visible pyramid tiles rendered");
    let min_u_before = vis_before
        .iter()
        .map(|slot| rt.state.tile_cache.get(slot).unwrap().uv[0])
        .fold(f32::INFINITY, f32::min);
    let max_u_before = vis_before
        .iter()
        .map(|slot| rt.state.tile_cache.get(slot).unwrap().uv[2])
        .fold(0.0f32, f32::max);
    assert!(
        (max_u_before - min_u_before) < 0.85,
        "only the visible pyramid tiles were rendered: {min_u_before}..{max_u_before}"
    );
    assert_eq!(
        eng.debug_stats().proxy_builds,
        initial_proxies,
        "zoomed pyramid tile rendering must not rebuild the full-frame fit proxy"
    );

    // 2. One-finger drag pans while zoomed and shifts the visible tiles.
    let pan_before = rt.state.zoom.pan;
    let uv_before = rt.state.zoom.visible_uv(rt.state.preview_aspect());
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 60.0, py + 25.0);
    rt.pointer_up(px + 60.0, py + 25.0);
    settle(&mut rt, "pan tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        (rt.state.zoom.pan[0] - pan_before[0]).abs() > 10.0,
        "one-finger drag panned horizontally: {:?} -> {:?}",
        pan_before,
        rt.state.zoom.pan
    );
    let uv_after = rt.state.zoom.visible_uv(rt.state.preview_aspect());
    assert!(
        uv_after[0] < uv_before[0],
        "panning right shifted visible UV left: {:?} -> {:?}",
        uv_before,
        uv_after
    );

    // 3. Tapping reset-zoom returns to fit and hides the button.
    tap(&mut rt, "reset-zoom");
    settle(&mut rt, "reset zoom", idle);
    assert!(!rt.state.zoom.is_zoomed());
    rt.frame(0.0);
    assert!(rt.find("reset-zoom").is_none());
    assert!(
        !rt.elements()
            .iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))),
        "no tile elements mounted at fit"
    );

    // 4. Double-tap on photo toggles fit <-> 100%.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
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
    // The Geometry tab: the Crop & Rotate view frames its box and has no free view zoom.
    let id = open_geometry_tab(&mut rt);
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];

    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed geometry", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.frame_px;

    rt.update(|s, _| set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final));
    settle(&mut rt, "rotated while zoomed", |s| {
        idle(s)
            && s.frame_px != before
            && s.base_frame_px == s.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    assert_eq!(
        rt.state.frame_px,
        (before.1, before.0),
        "rotate 90° swaps the output frame"
    );
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis.is_empty());
    for slot in &vis {
        let tile = rt.state.tile_cache.get(slot).expect("fresh rotated tile");
        assert_eq!(tile.frame_px, rt.state.frame_px);
    }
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
    close_panel(&mut rt);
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
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // Re-open Geometry: the panel shows Crop & Rotate, so the preview must become the
    // uncropped frame; the base and the pyramid tiles both have to follow it.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "uncropped base and tiles", |s| {
        idle(s)
            && crop_view(s) == Some(CropView::Crop(id))
            && s.base_crop_view == Some(CropView::Crop(id))
            && s.zoom.is_zoomed()
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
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
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis.is_empty());
    for slot in &vis {
        let tile = rt.state.tile_cache.get(slot).expect("uncropped tile");
        assert_eq!(tile.frame_px, rt.state.frame_px);
    }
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
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let before = rt.state.frame_px;

    // Rotation changes the output frame: `render_inner` sees the new `render_size` differs
    // from `base_frame_px` and starts a fit refresh directly. Pan before it lands.
    rt.update(|s, _| {
        set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final);
        assert!(s.rendered.is_pending(), "fit refresh started immediately");
        assert_eq!(s.frame_px, before, "frame_px waits for the new fit base");
        let aspect = s.preview_aspect();
        s.zoom.pan_by(20.0, 10.0, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "base refreshed for the rotated frame", |s| {
        idle(s)
            && s.frame_px == (before.1, before.0)
            && s.base_frame_px == s.frame_px
            && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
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
    s.base_crop_view = Some(CropView::Crop(InstanceId(1)));
    assert!(!s.base_is_current(None), "a different crop view is stale");
    assert!(s.base_is_current(Some(CropView::Crop(InstanceId(1)))));
}

#[test]
fn panning_before_the_crop_view_fit_lands_still_shows_the_overlay() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    // Close the panel and zoom in on the cropped output.
    close_panel(&mut rt);
    settle(&mut rt, "cropped preview", idle);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(3.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // Re-open Geometry, pan, and supersede its fit with a render in the same turn:
    // `base_crop_view` mismatches `crop_view(s)`, so `render` still forces the fit base.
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
        |s| {
            idle(s)
                && crop_view(s) == Some(CropView::Crop(id))
                && s.base_crop_view == Some(CropView::Crop(id))
        },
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
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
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

    close_panel(&mut rt);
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
    let constrain = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    assert!(
        !current_bool(&rt.state, id, &constrain),
        "Constrain is off for uncoverable settings"
    );
    let key = param_key(id, &constrain);
    // Switch to the Geometry tab where Constrain crop now lives.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let id = rt.state.selected.expect("exposure selected");
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.update(|s, _| set_param(s, id, &path, 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &path)).expect("exposure slider");
    let start_x = cx - 80.0; // off the thumb, so the press is a drag, not a tap on it

    // The value follows the finger from the press (`widgets::axis_move`), so the press is
    // where it is back at its start.
    let back = start_x;
    rt.frame(1.0);
    rt.pointer_down(start_x, cy);
    rt.pointer_move(start_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(back, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(back, cy);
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

    // Back where the value started: at the press (`widgets::axis_move`).
    let back = hi_x;
    rt.frame(1.0);
    rt.pointer_down(hi_x, cy);
    rt.pointer_move(hi_x + 40.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(back, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(back, cy);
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
fn a_swipe_up_on_a_range_bar_leaves_its_value() {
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
    let before = current_value(&rt.state, id, &path).cloned();
    // On the 0.8 handle, first sideways (Rune hands such a finger to the bar), then up.
    let (x, y) = (cx + 91.0, cy);
    let mut t = 10.0;
    rt.touch(1, rune::TouchPhase::Started, x, y, t);
    for (dx, dy) in [(9.0, -2.0), (11.0, -10.0), (13.0, -18.0), (16.0, -30.0), (19.0, -42.0)] {
        t += 1.0 / 60.0;
        rt.touch(1, rune::TouchPhase::Moved, x + dx, y + dy, t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, rune::TouchPhase::Ended, x + 19.0, y - 42.0, t + 0.01);
    rt.frame(1.0);
    assert_eq!(current_value(&rt.state, id, &path).cloned(), before);
}

#[test]
fn pan_stays_clamped_when_the_panel_toggles() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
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
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let open_max = max_pan(&rt.state);
    assert!(
        open_max[1] > 1.0 && (rt.state.zoom.pan[1] - open_max[1]).abs() < 1e-3,
        "pan reached the open-panel bottom limit: {:?} / {open_max:?}",
        rt.state.zoom.pan
    );

    close_panel(&mut rt);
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
    let fit = render_preview(&eng, &rec, 1, Quality::Final, None, 1).unwrap();
    let fit_ms = t0.elapsed().as_secs_f64() * 1000.0;
    assert_eq!((fit.w, fit.h), (1600, 1067));
    let after_fit = eng.debug_stats();
    assert_eq!(after_fit.proxy_builds, 1);

    // Strategy A (chosen): render zoomed pyramid tiles at level 1 (scale 1.0, proxy_scale 1.0)
    // directly without rebuilding the full-frame fit proxy, then return to fit.
    let pyramid = tiles::Pyramid::new((w, h));
    let level = pyramid.max_level;
    let rec_arc = Arc::new(rec.clone());
    let mut direct_times_ms = Vec::new();
    for (tx, ty) in [(4u32, 3u32), (5, 3), (4, 4)] {
        let px_rect = pyramid.tile_px_rect(level, tx, ty).unwrap();
        let uv = pyramid.tile_uv(level, tx, ty).unwrap();
        let job = tiles::TileJob {
            eng: eng.clone(),
            key: tiles::TileKey {
                ns: tiles::TileNamespace::Edited,
                edit_rev: 1,
                crop_view: None,
                level,
                tx,
                ty,
            },
            frame_px: (w, h),
            scale: pyramid.level_scale(level),
            proxy_scale: pyramid.proxy_scale_for(level),
            px_rect,
            uv,
            rec: rec_arc.clone(),
            open_gen: 0,
            is_visible: true,
            quality: Quality::Final,
        };
        let t = Instant::now();
        let _ = tiles::render_tile(&eng, &job).unwrap();
        direct_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_direct = eng.debug_stats();
    assert_eq!(
        after_direct.proxy_builds, after_fit.proxy_builds,
        "direct pyramid tile strategy never rebuilds the full-frame fit proxy"
    );
    let t_unzoom = Instant::now();
    let _ = render_preview(&eng, &rec, 10, Quality::Final, None, 1).unwrap();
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
                    binned: false,
                },
            )
            .unwrap();
        rebuild_times_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let after_rebuild = eng.debug_stats();
    assert_eq!(
        after_rebuild.proxy_builds,
        after_fit.proxy_builds + 1,
        "the 0.75 step builds a full-density proxy (density steps); 0.85 and 0.95 reuse it"
    );
    let t_unzoom2 = Instant::now();
    let _ = render_preview(&eng, &rec, 20, Quality::Final, None, 1).unwrap();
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
    rt.frame(1.0);
    rt.frame(0.0);
    // The crop handles mount once the uncropped base render lands.
    settle(&mut rt, "uncropped base", idle);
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
fn slider_labels_are_whole_for_whole_unitless_ranges() {
    // Lightroom-style: unitless -100..100 and 0..100 sliders show an integer, not "22.00".
    assert_eq!(slider_text(22.0, Unit::None, (-100.0, 100.0), 0.0), "22");
    assert_eq!(slider_text(-5.0, Unit::None, (0.0, 100.0), 0.0), "-5");
    assert_eq!(slider_text(4.0, Unit::None, (1.0, 64.0), 0.0), "4");
    // An integral step is whole even in a narrow range (Int sliders pass step 1).
    assert_eq!(slider_text(2.0, Unit::None, (0.0, 3.0), 1.0), "2");
    // Narrow continuous ranges keep decimals (0..1 blends, 0.5..10 radii).
    assert_eq!(slider_text(0.25, Unit::None, (0.0, 1.0), 0.0), "0.25");
    assert_eq!(slider_text(1.5, Unit::None, (0.5, 10.0), 0.0), "1.50");
    // Units keep their own precision.
    assert_eq!(slider_text(0.35, Unit::Stops, (-5.0, 5.0), 0.0), "+0.35 EV");
    assert_eq!(
        slider_text(12.0, Unit::Degrees, (-45.0, 45.0), 0.0),
        "12.0°"
    );
    assert_eq!(
        slider_text(6500.0, Unit::Kelvin, (2000.0, 12000.0), 0.0),
        "6500 K"
    );
    assert_eq!(slider_text(100.0, Unit::Percent, (0.0, 100.0), 0.0), "100%");
    assert_eq!(
        slider_text(20.0, Unit::SourcePixels, (1.0, 64.0), 0.0),
        "20.0 px"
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
    // The aspect picker sits above Straighten: scroll the panel until the slider shows.
    let panel = element_rect(&rt, "panel");
    let slider = element_rect(&rt, &param_key(id, &straighten));
    let (px, py) = (panel[0] + panel[2] * 0.5, panel[1] + panel[3] * 0.5);
    rt.wheel_xy(
        px,
        py,
        0.0,
        (panel[1] + panel[3]) - (slider[1] + slider[3]) - 16.0,
    );
    rt.frame(1.0);
    let (cx, cy) = rt
        .find(&param_key(id, &straighten))
        .expect("Straighten slider");
    assert!(
        cy < panel[1] + panel[3],
        "Straighten scrolled into view: {cy}"
    );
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

    // The Geometry tab's sliders show the real state (scroll back up to the tabs first).
    rt.wheel_xy(px, py, 0.0, 2000.0);
    rt.frame(1.0);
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
    assert_eq!(crop_view(&rt.state), Some(CropView::Crop(id)));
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

/// Asserts that on the current frame, the photo viewport has non-empty, full-opacity drawable
/// pixels with no exiting photo ghost and no empty `Pixels` handle drawn.
fn assert_photo_visible_this_frame(rt: &Runtime<State>, context: &str) {
    use rune::render::KIND_IMAGE;
    assert!(rt.state.has_preview, "{context}: has_preview became false");
    let (pw, ph) = rt.state.preview.size();
    assert!(
        pw > 0 && ph > 0,
        "{context}: preview Pixels is empty ({pw}x{ph})"
    );
    for (slot, tile) in rt.state.tile_cache.iter() {
        let (tw, th) = tile.pixels.size();
        assert!(
            tw > 0 && th > 0,
            "{context}: cached tile {slot:?} Pixels is empty ({tw}x{th})"
        );
    }

    let els = rt.elements();
    let preview_el = els
        .iter()
        .find(|e| e.key.as_deref() == Some("preview") && !e.exiting)
        .unwrap_or_else(|| panic!("{context}: missing live preview element"));
    let scale = rt.window_scale();
    let pr = [
        preview_el.rect[0] * scale,
        preview_el.rect[1] * scale,
        preview_el.rect[2] * scale,
        preview_el.rect[3] * scale,
    ];

    // No photo layer element (or pyramid tile) may fade in from low opacity or linger exiting.
    for e in &els {
        let Some(key) = e.key.as_deref() else {
            continue;
        };
        if !matches!(key, "preview" | "preview-clip" | "preview-fit") && !key.starts_with("tile-") {
            continue;
        }
        assert!(
            !e.exiting,
            "{context}: photo element `{key}` is exiting (opacity={}, rect={:?})",
            e.opacity, e.rect
        );
        assert!(
            e.opacity >= 0.99,
            "{context}: photo element `{key}` has low opacity {} (black flash!)",
            e.opacity
        );
    }

    // Check the actual GPU instance list emitted for this frame: at least one full-opacity
    // photo KIND_IMAGE instance must overlap the preview stage with valid UV & active atlas page.
    let mut photo_instances = 0usize;
    let mut full_opacity_photo = false;
    for inst in &rt.instances {
        if inst.params[1] != KIND_IMAGE {
            continue;
        }
        let r = inst.rect;
        // Skip small UI icons (header/tool bar/reset-zoom icon <= 24pt).
        if r[2] < 40.0 * scale || r[3] < 40.0 * scale {
            continue;
        }
        let overlaps_preview = r[0] < pr[0] + pr[2]
            && r[0] + r[2] > pr[0]
            && r[1] < pr[1] + pr[3]
            && r[1] + r[3] > pr[1];
        if !overlaps_preview {
            continue;
        }
        photo_instances += 1;
        assert!(
            inst.uv[2] > 0.0 && inst.uv[3] > 0.0,
            "{context}: photo KIND_IMAGE has empty UV {:?}",
            inst.uv
        );
        let page = inst.params[0] as usize;
        assert!(
            rt.images.pages.get(page).is_some_and(|p| p.is_active()),
            "{context}: photo KIND_IMAGE references inactive atlas page {page}"
        );
        if inst.fill[3] >= 0.99 {
            full_opacity_photo = true;
        }
    }
    assert!(
        photo_instances >= 1 && full_opacity_photo,
        "{context}: no full-opacity photo KIND_IMAGE drawn! photo_instances={photo_instances}, zoom={}, cached_tiles={}",
        rt.state.zoom.zoom,
        rt.state.tile_cache.len()
    );
}

/// Steps frames until `done` holds, checking `check` on every frame in between.
fn settle_checking(
    rt: &mut Runtime<State>,
    what: &str,
    done: impl Fn(&State) -> bool,
    mut check: impl FnMut(&Runtime<State>, usize),
) {
    for step in 0..3000 {
        rt.frame(1.0 / 60.0);
        check(rt, step);
        if done(&rt.state) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}; toast: {:?}", rt.state.toast);
}

#[test]
fn zoom_unzoom_double_tap_and_reset_never_flash_black() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "initial fit");

    let (px, py) = rt.find("preview").expect("preview");

    // 1. Pinch in across several frames, checking every frame between touch steps and render.
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "pinch started");
    for i in 1..=3 {
        let d = 30.0 + i as f32 * 20.0;
        rt.touch(1, TouchPhase::Moved, px - d, py, 0.01 + i as f64 * 0.01);
        rt.touch(2, TouchPhase::Moved, px + d, py, 0.015 + i as f64 * 0.01);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("pinch in step {i}"));
    }
    rt.touch(2, TouchPhase::Ended, px + 90.0, py, 0.06);
    rt.touch(1, TouchPhase::Ended, px - 90.0, py, 0.07);
    settle_checking(
        &mut rt,
        "final pinch in",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("pinch in settle {step}")),
    );
    // Fit base is always drawn underneath the pyramid tiles.
    let els = rt.elements();
    assert!(
        els.iter()
            .any(|e| e.key.as_deref() == Some("preview-fit") && !e.exiting && e.opacity >= 0.99),
        "fit base stays visible under the pyramid tiles"
    );
    assert!(
        els.iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-"))
                && !e.exiting
                && e.opacity >= 0.99),
        "pyramid tiles are visible on top of fit base"
    );

    // 2. Pan while zoomed: check every move and settle frame.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "pan down");
    for i in 1..=3 {
        rt.pointer_move(px + i as f32 * 20.0, py + i as f32 * 8.0);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("pan move {i}"));
    }
    rt.pointer_up(px + 60.0, py + 24.0);
    settle_checking(&mut rt, "pan settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("pan settle {step}"));
    });

    // 3. Pinch out back to fit: fit base must be visible immediately on unzoom.
    rt.touch(3, TouchPhase::Started, px - 90.0, py, 1.0);
    rt.touch(4, TouchPhase::Started, px + 90.0, py, 1.01);
    rt.touch(3, TouchPhase::Moved, px - 15.0, py, 1.02);
    rt.touch(4, TouchPhase::Moved, px + 15.0, py, 1.03);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.zoom.is_zoomed(), "pinch out returned to fit");
    assert_photo_visible_this_frame(&rt, "immediately after pinch out to fit");
    rt.touch(4, TouchPhase::Ended, px + 15.0, py, 1.04);
    rt.touch(3, TouchPhase::Ended, px - 15.0, py, 1.05);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "after pinch out release");

    // 4. Animated double-tap fit -> 100% -> fit -> 100% (including back-to-back toggle).
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "double-tap to 100%");
    }
    settle_checking(
        &mut rt,
        "double-tap 100% tile",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("double-tap 100% settle {step}")),
    );
    assert!(rt.state.zoom.is_zoomed());

    // Animated double-tap back to fit: photo stays visible on every animation frame and lands on fit.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "double-tap back to fit");
    }
    settle_checking(&mut rt, "double-tap back to fit anim", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("double-tap fit anim {step}"))
    });
    assert!(!rt.state.zoom.is_zoomed());
    let fit_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("preview-fit") && !e.exiting)
        .expect("fit base immediately present on unzoom");
    assert!(fit_el.opacity >= 0.99);

    // Immediately double-tap back to 100% again, then tap reset-zoom pill.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "second double-tap to 100%");
    }
    settle_checking(
        &mut rt,
        "second 100% tile",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("second 100% settle {step}")),
    );
    assert!(rt.state.zoom.is_zoomed());

    let (rx, ry) = rt.find("reset-zoom").expect("reset-zoom pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "immediately after reset-zoom pill");
    settle_checking(&mut rt, "reset-zoom settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("reset-zoom settle {step}"));
    });
    assert!(!rt.state.zoom.is_zoomed());
}

#[test]
fn edits_and_zoom_show_no_status_bar_or_spurious_toasts() {
    use rune::TouchPhase;
    let mut rt = big_opened();
    assert!(rt.find("status").is_none(), "status bar removed");
    assert!(rt.state.toast.is_none());

    let check_clean = |rt: &Runtime<State>, ctx: &str| {
        assert!(
            rt.find("status").is_none(),
            "{ctx}: status bar must stay absent"
        );
        assert!(
            rt.state.toast.is_none(),
            "{ctx}: unexpected toast {:?}",
            rt.state.toast
        );
    };

    // Edits (interactive + final) never raise a toast or status line.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    check_clean(&rt, "immediately after add_tool");
    settle_checking(&mut rt, "exposure added", idle, |rt, i| {
        check_clean(rt, &format!("add_tool frame {i}"));
    });
    let id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            0.8,
            Quality::Interactive,
        );
    });
    check_clean(&rt, "interactive edit requested");
    settle_checking(
        &mut rt,
        "interactive edit",
        |s| preview_long_edge(s) == 800,
        |rt, i| check_clean(rt, &format!("interactive frame {i}")),
    );
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.1,
            Quality::Final,
        );
    });
    check_clean(&rt, "final edit requested");
    settle_checking(&mut rt, "final edit", idle, |rt, i| {
        check_clean(rt, &format!("final frame {i}"));
    });

    // Zoom (pinch, pan, double-tap, reset) never shows a status bar or toast.
    let (px, py) = rt.find("preview").expect("preview");
    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 80.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 80.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    check_clean(&rt, "during pinch");
    rt.touch(2, TouchPhase::Ended, px + 80.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 80.0, py, 0.05);
    settle_checking(&mut rt, "pinch final", idle, |rt, i| {
        check_clean(rt, &format!("pinch frame {i}"));
    });

    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + 40.0, py);
    rt.frame(1.0 / 60.0);
    check_clean(&rt, "during pan");
    rt.pointer_up(px + 40.0, py);
    settle_checking(&mut rt, "pan final", idle, |rt, i| {
        check_clean(rt, &format!("pan frame {i}"));
    });

    tap(&mut rt, "reset-zoom");
    check_clean(&rt, "after reset-zoom");
    settle_checking(&mut rt, "reset-zoom final", idle, |rt, i| {
        check_clean(rt, &format!("reset-zoom frame {i}"));
    });
}

#[test]
fn slow_render_indicator_appears_only_for_slow_renders() {
    let mut rt = opened();
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.show_render_indicator);
    assert!(rt.find("render-indicator").is_none());

    // Fast render (< SLOW_RENDER_MS): indicator must never appear before the delay elapses,
    // and must be absent once idle.
    let fast_start = std::time::Instant::now();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle_checking(&mut rt, "fast render", idle, |rt, _| {
        if fast_start.elapsed() < Duration::from_millis(SLOW_RENDER_MS.saturating_sub(50)) {
            assert!(
                !rt.state.show_render_indicator,
                "render must not show the slow indicator before SLOW_RENDER_MS"
            );
        }
    });
    assert!(!rt.state.show_render_indicator);
    assert!(rt.find("render-indicator").is_none());

    // Slow render (> 400ms): hold `render_lock` on a background thread so the render waits.
    let lock = rt.state.render_lock.clone();
    let (locked_tx, locked_rx) = std::sync::mpsc::channel();
    let (release_tx, release_rx) = std::sync::mpsc::channel();
    let blocker = std::thread::spawn(move || {
        let _guard = lock.lock().unwrap();
        let _ = locked_tx.send(());
        let _ = release_rx.recv();
    });
    locked_rx.recv().unwrap();

    let id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        );
    });
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.show_render_indicator,
        "indicator stays hidden before SLOW_RENDER_MS"
    );
    assert!(rt.find("render-indicator").is_none());
    assert!(rt.state.toast.is_none());

    // Wait past SLOW_RENDER_MS while the render is still blocked.
    settle(&mut rt, "slow render indicator appears", |s| {
        s.show_render_indicator
    });
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find("render-indicator").is_some(),
        "corner indicator appears for slow renders"
    );
    assert!(
        rt.state.toast.is_none(),
        "no spurious toast during slow render"
    );

    // Release the lock: the render finishes and the indicator disappears.
    let _ = release_tx.send(());
    blocker.join().unwrap();
    settle(&mut rt, "slow render completes", idle);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.show_render_indicator);
    assert!(rt.find("render-indicator").is_none());
}

#[test]
fn press_and_hold_at_fit_shows_true_original_and_caches_per_photo() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();

    // Open a RAW mosaic so we can verify the raw block + empty stack on original hold.
    let cfa = Cfa::bayer("RGGB");
    let data = (0..120 * 80)
        .map(|i| 0.15 + 0.1 * ((i % 7) as f32 / 7.0))
        .collect();
    let initial_rec = eng
        .add_source(SourceImage::new(
            SourceId("raw-orig".into()),
            42,
            prism_core::Size::new(120, 80),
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
            rec: initial_rec,
            name: "raw.dng".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }));
    });
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));

    // Change demosaic, rotate 90° (changes aspect!), and boost exposure by +3 EV.
    let bilinear = ToolId::new("builtin.demosaic.bilinear");
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_demosaic(rec, &bilinear).unwrap();
        });
        add_tool(s, &ToolId::new("builtin.geometry"));
        let geom_id = s.selected.unwrap();
        set_param_value(
            s,
            geom_id,
            &[Seg::Key("crop".into()), Seg::Key("rotate90".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        add_tool(s, &ToolId::new("builtin.basic"));
        let exp_id = s.selected.unwrap();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            3.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "edited raw", idle);
    rt.frame(1.0 / 60.0);

    // `original_fit_record` empties the stack and keeps the photo's own raw block.
    let orig_rec = original_fit_record(rt.state.rec.as_ref().unwrap());
    assert!(orig_rec.stack.is_empty(), "original fit has empty stack");
    assert_eq!(
        orig_rec.raw,
        rt.state.rec.as_ref().unwrap().raw,
        "original fit keeps the edited raw block"
    );
    assert_eq!(orig_rec.raw.as_ref().unwrap().demosaic.tool, bilinear);

    let rec_before = rt.state.rec.clone();
    let edited_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let gen_before = rt.state.generation.load(Ordering::SeqCst);
    assert_eq!(rt.state.frame_px, (80, 120), "edited view is rotated 90°");

    // Press and hold at fit for > 300ms.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "during hold-at-fit warmup");
    }
    assert!(
        rt.state.holding_original,
        "300ms hold activated original view"
    );
    assert!(
        rt.find("original-badge").is_some(),
        "Original label is visible"
    );
    assert!(rt.state.toast.is_none());
    assert_eq!(rt.state.rec, rec_before, "edit record not modified");

    // Wait for the original fit render to land.
    settle_checking(
        &mut rt,
        "original fit lands",
        |s| s.original_fit.is_some() && s.original_in_flight.is_none(),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("original fit settle {step}")),
    );
    let orig_fit = rt.state.original_fit.as_ref().unwrap();
    assert_eq!(
        orig_fit.frame_px,
        (120, 80),
        "fit original undoes rotation/geometry back to unrotated frame"
    );
    let orig_bytes = orig_fit.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&edited_pixels) > mean(&orig_bytes) + 30.0,
        "original fit is darker than +3 EV edited preview ({} vs {})",
        mean(&orig_bytes),
        mean(&edited_pixels)
    );
    let orig_gen_after_first = rt.state.original_gen.load(Ordering::SeqCst);

    // Release: swaps straight back to cached edited pixels with NO re-render.
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert!(rt.find("original-badge").is_none());
    assert_photo_visible_this_frame(&rt, "immediately after release at fit");
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "release must not trigger a new render"
    );
    assert!(!rt.state.rendered.is_pending());
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        edited_pixels
    );
    assert_eq!(rt.state.rec, rec_before);

    // Hold a second time at fit: hits `original_fit` cache with NO new original render.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "second hold-at-fit");
    }
    assert!(rt.state.holding_original);
    assert!(!rt.state.original_rendered.is_pending());
    assert!(rt.state.original_in_flight.is_none());
    assert_eq!(
        rt.state.original_gen.load(Ordering::SeqCst),
        orig_gen_after_first,
        "second fit hold reuses cached original fit without re-rendering"
    );
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);

    // Opening a new photo invalidates the previous photo's `original_fit` and pre-renders
    // the new photo's original fit in the background.
    let old_open_gen = rt.state.open_gen.load(Ordering::SeqCst);
    open_via(&mut rt, "other.png", photo_png());
    settle(&mut rt, "new photo opens", |s| s.has_preview && idle(s));
    let new_orig_fit = rt
        .state
        .original_fit
        .as_ref()
        .expect("new photo pre-renders its own original fit in the background");
    assert_ne!(
        new_orig_fit.open_gen, old_open_gen,
        "cached original fit belongs to the newly opened photo"
    );
    assert_eq!(
        new_orig_fit.frame_px,
        (320, 200),
        "cached original fit reflects the new 320x200 photo, not the previous 120x80 RAW"
    );
}

/// A mosaic large enough that fit previews develop through the preview proxy.
fn big_raw(eng: &Engine, id: &str) -> EditRecord {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let (w, h) = (2400u32, 1600u32);
    let data = (0..(w * h) as usize)
        .map(|i| 0.15 + 0.5 * ((i % 257) as f32 / 256.0))
        .collect();
    eng.add_source(SourceImage::new(
        SourceId(id.into()),
        77,
        prism_core::Size::new(w, h),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.9, 1.0, 1.4],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
        }),
    ))
    .unwrap()
}

/// The raw block (demosaic, raw tools and their params) does the RGB conversion and the
/// required corrections: both originals keep it as edited.
#[test]
fn originals_keep_the_raw_block() {
    let eng = make_engine().unwrap();
    let mut rec = big_raw(&eng, "raw-original-keeps-raw");
    let bilinear = ToolId::new("builtin.demosaic.bilinear");
    assert_ne!(rec.raw.as_ref().unwrap().demosaic.tool, bilinear);
    eng.set_demosaic(&mut rec, &bilinear).unwrap();
    for tool in ["builtin.raw.highlight_clip", VIGNETTE_CORRECTION] {
        let def = eng.registry().tool(&ToolId::new(tool)).unwrap().clone();
        let inst = rec.instance(&def);
        rec.raw.as_mut().unwrap().tools.push(inst);
    }
    assert_eq!(original_fit_record(&rec).raw, rec.raw);
    assert_eq!(original_zoomed_record(&eng, &rec).raw, rec.raw);
}

/// The original at fit develops the same raw block as the edit, so its pre-render reuses
/// the edit's preview proxy instead of building a second one; a raw edit makes it stale.
#[test]
fn the_original_fit_shares_the_edits_preview_proxy() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let rec = big_raw(&eng, "raw-original-proxy");
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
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
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    // A raw edit the default original would not have: the proxy is rebuilt for it.
    rt.update(|s, _| {
        let eng = s.engine.clone().unwrap();
        s.edit(Quality::Final, |rec| {
            eng.set_demosaic(rec, &ToolId::new("builtin.demosaic.bilinear"))
                .unwrap()
        });
    });
    settle(&mut rt, "edited raw and its original", |s| {
        idle(s) && s.original_fit_fresh()
    });
    let builds = eng.debug_stats().proxy_builds;
    assert_eq!(
        builds, 2,
        "the open's proxy and the edit's; none for the original"
    );
    let raw = rt.state.rec.as_ref().unwrap().raw.clone();
    assert_eq!(rt.state.original_fit.as_ref().unwrap().raw, raw);

    // Another raw edit: the cached original is stale and is rendered again.
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, "raw-vignette");
    assert!(!rt.state.original_fit_fresh());
    settle(&mut rt, "new original", |s| {
        idle(s) && s.original_fit_fresh()
    });
    assert_eq!(
        eng.debug_stats().proxy_builds,
        builds + 1,
        "only the edit's new proxy"
    );
}

#[test]
fn press_and_hold_while_zoomed_shows_same_roi_with_only_geometry_enabled() {
    let mut rt = big_opened();
    // Add geometry (rotate 90°) + exposure (+3 EV), then close panel and zoom in.
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let geom_id = s.selected.unwrap();
        set_param_value(
            s,
            geom_id,
            &[Seg::Key("crop".into()), Seg::Key("rotate90".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        add_tool(s, &ToolId::new("builtin.basic"));
        let exp_id = s.selected.unwrap();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            3.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "geometry + exposure", idle);
    close_panel(&mut rt);
    settle(&mut rt, "panel closed", idle);

    // Verify `original_zoomed_record` keeps geometry enabled and disables exposure.
    let eng = rt.state.engine.clone().unwrap();
    let zrec = original_zoomed_record(&eng, rt.state.rec.as_ref().unwrap());
    for entry in &zrec.stack {
        if let StackEntry::Tool(i) = entry {
            let is_geom = eng
                .registry()
                .tool(&i.tool)
                .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)));
            assert_eq!(i.enabled, is_geom, "tool {} enabled={}", i.tool, i.enabled);
        }
    }

    // Double-tap to zoom in to 100%.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "zoomed tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let rec_before = rt.state.rec.clone();
    let gen_before = rt.state.generation.load(Ordering::SeqCst);
    let edited_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!edited_slots.is_empty());
    let edited_tile_bytes: Vec<Vec<u8>> = edited_slots
        .iter()
        .map(|slot| {
            rt.state
                .tile_cache
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap()
        })
        .collect();

    // Press and hold while zoomed.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "zoomed hold warmup");
    }
    assert!(rt.state.holding_original);
    assert!(rt.find("original-badge").is_some());
    assert!(rt.state.toast.is_none());

    settle_checking(
        &mut rt,
        "zoomed original tiles",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("zoomed original settle {step}")),
    );
    let orig_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Original);
    assert_eq!(
        orig_slots.len(),
        edited_slots.len(),
        "zoomed original covers the exact same visible tiles"
    );
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    for (i, slot) in orig_slots.iter().enumerate() {
        let orig_tile = rt.state.tile_cache.get(slot).unwrap();
        assert_eq!(
            orig_tile.frame_px, rt.state.frame_px,
            "zoomed original keeps the geometry frame"
        );
        let orig_bytes = orig_tile.pixels.with_rgba(|_, _, b| b.to_vec()).unwrap();
        assert_eq!(orig_bytes.len(), edited_tile_bytes[i].len());
        assert!(
            mean(&edited_tile_bytes[i]) > mean(&orig_bytes) + 30.0,
            "zoomed original tile {i} disables exposure ({} vs {})",
            mean(&orig_bytes),
            mean(&edited_tile_bytes[i])
        );
    }

    // Release: restores edited tiles immediately with NO new render.
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert!(
        !rt.state
            .tile_cache
            .iter()
            .any(|(slot, _)| slot.ns == tiles::TileNamespace::Original),
        "original zoomed tiles cleared on release"
    );
    assert!(rt.find("original-badge").is_none());
    assert_photo_visible_this_frame(&rt, "immediately after zoomed hold release");
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "release must not trigger a new render"
    );
    assert!(!rt.state.rendered.is_pending());
    assert!(!rt.state.tile_worker.is_busy());
    for (i, slot) in edited_slots.iter().enumerate() {
        assert_eq!(
            rt.state
                .tile_cache
                .get(slot)
                .unwrap()
                .pixels
                .with_rgba(|_, _, b| b.to_vec())
                .unwrap(),
            edited_tile_bytes[i]
        );
    }
    assert_eq!(rt.state.rec, rec_before);
}

#[test]
fn press_and_hold_on_crop_handle_is_a_drag_not_a_hold() {
    let mut rt = opened(); // 320×200 photo
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("aspect".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        set_param_value(s, id, &rect_path, ParamValue::Rect(crop), Quality::Final);
    });
    settle(&mut rt, "crop set", idle);
    rt.frame(1.0 / 60.0);

    let frame = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, rt.state.preview_aspect());
    let tl = widgets::image_to_local(crop.min, frame, img);
    let (hx, hy) = (ox + tl[0], oy + tl[1]);

    // Press right on the top-left crop handle, wait > 350ms, then drag it.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.holding_original,
            "holding a crop handle must never trigger show-original"
        );
    }
    assert!(rt.find("original-badge").is_none());
    rt.pointer_move(hx + 20.0, hy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    rt.pointer_up(hx + 20.0, hy + 10.0);
    settle(&mut rt, "crop handle drag", idle);
    let Some(ParamValue::Rect(after)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop.rect");
    };
    assert!(
        after.min.x > crop.min.x + 0.01 && after.min.y > crop.min.y + 0.01,
        "handle drag moved the crop corner: {crop:?} -> {after:?}"
    );

    // Holding away from all handles does nothing in the crop view.
    settle(&mut rt, "reframed", idle);
    let (pcx, pcy) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.pointer_down(pcx, pcy);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, "hold on crop background");
    }
    assert!(
        !rt.state.holding_original,
        "a hold in the crop view does nothing"
    );
    assert!(rt.find("original-badge").is_none());
    rt.pointer_up(pcx, pcy);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
}

#[test]
fn pyramid_grid_alignment_is_exact_power_of_two_with_no_gaps_or_overlaps() {
    for frame in [
        (320, 200),
        (1600, 1067),
        (1800, 900),
        (2400, 1600),
        (6000, 4000),
        (8704, 5800),
    ] {
        let p = tiles::Pyramid::new(frame);
        let long = frame.0.max(frame.1) as f32;
        let expected_fit = (PREVIEW_LONG_EDGE / long).min(1.0);
        assert!(
            (p.fit_scale - expected_fit).abs() < 1e-6,
            "frame {frame:?}: fit_scale={} expected={expected_fit}",
            p.fit_scale
        );
        assert!(
            (p.level_scale(p.max_level) - 1.0).abs() < 1e-6,
            "frame {frame:?}: max_level={} must reach 1.0",
            p.max_level
        );
        for lvl in 0..=p.max_level {
            if lvl > 0 {
                assert!(
                    p.level_scale(lvl) > p.level_scale(lvl - 1),
                    "frame {frame:?}: level {lvl} scale increases"
                );
                if lvl < p.max_level {
                    let ratio = p.level_scale(lvl) / p.level_scale(lvl - 1);
                    assert!(
                        (ratio - 2.0).abs() < 1e-4,
                        "frame {frame:?}: power-of-two step at lvl {lvl}: ratio={ratio}"
                    );
                }
            }
            let (lw, lh) = p.level_dims(lvl);
            let (gx, gy) = p.grid_dims(lvl);
            // Every row/column tiles [0..lw) x [0..lh) with exact shared edges.
            for ty in 0..gy {
                let mut cur_x = 0u32;
                let mut prev_u1: Option<f32> = None;
                for tx in 0..gx {
                    let [x0, y0, w, h] = p.tile_px_rect(lvl, tx, ty).unwrap();
                    let uv = p.tile_uv(lvl, tx, ty).unwrap();
                    assert_eq!(
                        x0, cur_x,
                        "no horizontal gap/overlap at lvl {lvl} ({tx},{ty})"
                    );
                    assert!(w > 0 && w <= tiles::TILE_PX);
                    assert!(h > 0 && h <= tiles::TILE_PX);
                    if let Some(pu1) = prev_u1 {
                        assert_eq!(
                            uv[0], pu1,
                            "adjacent horizontal tiles share exact f32 U edge"
                        );
                    }
                    if ty > 0 {
                        let above = p.tile_px_rect(lvl, tx, ty - 1).unwrap();
                        let above_uv = p.tile_uv(lvl, tx, ty - 1).unwrap();
                        assert_eq!(
                            y0,
                            above[1] + above[3],
                            "no vertical gap/overlap at lvl {lvl} ({tx},{ty})"
                        );
                        assert_eq!(
                            uv[1], above_uv[3],
                            "adjacent vertical tiles share exact f32 V edge"
                        );
                    }
                    assert!(p.tile_roi(lvl, tx, ty, long).is_some());
                    cur_x = x0 + w;
                    prev_u1 = Some(uv[2]);
                }
                assert_eq!(cur_x, lw, "row {ty} at lvl {lvl} covers full width {lw}");
            }
            let last_y = p.tile_px_rect(lvl, 0, gy - 1).unwrap();
            assert_eq!(
                last_y[1] + last_y[3],
                lh,
                "last row covers full height {lh}"
            );
        }
        // Snapped level selection always picks the coarsest level >= screen_scale.
        for frac in [0.15f32, 0.35, 0.6, 0.9, 1.0, 2.0] {
            let disp_w = frame.0 as f32 * frac;
            let lvl = p.target_level(disp_w);
            let screen_scale = frac.min(1.0);
            assert!(
                p.level_scale(lvl) >= screen_scale - 1e-4,
                "frame {frame:?} frac={frac}: level {lvl} scale {} < {screen_scale}",
                p.level_scale(lvl)
            );
            if lvl > 0 {
                assert!(
                    p.level_scale(lvl - 1) < screen_scale - 1e-4,
                    "frame {frame:?} frac={frac}: level {lvl} is not coarsest >= {screen_scale}"
                );
            }
        }
    }
}

#[test]
fn pyramid_adjacent_tiles_match_union_render_seamlessly() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};

    let eng = make_engine().expect("GPU");
    let (w, h) = (2400u32, 1600u32);
    // High-frequency spatial pattern crossing every tile boundary so any halo, filter,
    // or demosaic mismatch along the shared edge shows up immediately.
    let mut data = vec![0.0f32; (w * h) as usize];
    for y in 0..h {
        for x in 0..w {
            let fx = x as f32;
            let fy = y as f32;
            let v = 0.25
                + 0.20 * (fx * 0.031).sin() * (fy * 0.023).cos()
                + 0.15 * ((fx * 0.17 + fy * 0.11).sin())
                + 0.10 * (((x / 37 + y / 29) & 1) as f32);
            data[(y * w + x) as usize] = v.clamp(0.02, 0.95);
        }
    }
    let mut rec = eng
        .add_source(SourceImage::new(
            SourceId("seam-test-raw".into()),
            7,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.85, 1.0, 1.45],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();

    // Add scale-dependent and spatial-halo tools: Exposure, Clarity, Sharpen, Grain.
    for (tool_id, params) in [
        (
            "builtin.basic",
            vec![
                ("tone.exposure", ParamValue::Float(0.4)),
                ("presence.clarity", ParamValue::Float(45.0)),
            ],
        ),
        (
            "builtin.sharpen",
            vec![
                ("amount", ParamValue::Float(150.0)),
                ("radius", ParamValue::Float(2.0)),
            ],
        ),
        (
            "builtin.grain",
            vec![
                ("amount", ParamValue::Float(25.0)),
                ("size", ParamValue::Float(1.5)),
            ],
        ),
    ] {
        let tid = ToolId::new(tool_id);
        let def = eng.registry().tool(&tid).unwrap().clone();
        let idx = eng.insert_index(&rec, &tid);
        let inst = rec.instance(&def);
        let id = inst.id;
        rec.stack.insert(idx, StackEntry::Tool(inst));
        for (path, val) in params {
            eng.set_param(&mut rec, id, &ParamPath::parse(path), val)
                .unwrap();
        }
    }

    let pyramid = tiles::Pyramid::new((w, h));
    let long = w.max(h) as f32;
    let rec_arc = Arc::new(rec.clone());

    // Test both level 0 (fit_scale via cached proxy) and max_level (1:1 direct develop).
    for level in [0u8, pyramid.max_level] {
        let scale = pyramid.level_scale(level);
        let proxy_scale = pyramid.proxy_scale_for(level);
        let (tx, ty) = (1u32, 1u32);

        let make_job = |x: u32, y: u32| tiles::TileJob {
            eng: eng.clone(),
            key: tiles::TileKey {
                ns: tiles::TileNamespace::Edited,
                edit_rev: 1,
                crop_view: None,
                level,
                tx: x,
                ty: y,
            },
            frame_px: (w, h),
            scale,
            proxy_scale,
            px_rect: pyramid.tile_px_rect(level, x, y).unwrap(),
            uv: pyramid.tile_uv(level, x, y).unwrap(),
            rec: rec_arc.clone(),
            open_gen: 0,
            is_visible: true,
            quality: Quality::Final,
        };

        let tile_a = tiles::render_tile(&eng, &make_job(tx, ty)).unwrap();
        let tile_b = tiles::render_tile(&eng, &make_job(tx + 1, ty)).unwrap();
        let tile_c = tiles::render_tile(&eng, &make_job(tx, ty + 1)).unwrap();

        let ra = tile_a.px_rect;
        let rb = tile_b.px_rect;
        let rc = tile_c.px_rect;
        assert_eq!((tile_a.w, tile_a.h), (ra[2], ra[3]));
        assert_eq!((tile_b.w, tile_b.h), (rb[2], rb[3]));
        assert_eq!((tile_c.w, tile_c.h), (rc[2], rc[3]));

        let render_union = |ux0: u32, uy0: u32, uw: u32, uh: u32| -> Vec<u8> {
            let inv = 1.0 / (long * scale);
            let roi = Rect::new(
                Pt::new(ux0 as f32 * inv, uy0 as f32 * inv),
                Pt::new((ux0 + uw) as f32 * inv, (uy0 + uh) as f32 * inv),
            );
            let (sz, out, _) = eng
                .render_pixels_native(
                    &rec,
                    RenderRequest {
                        roi: Some(roi),
                        scale,
                        proxy_scale: Some(proxy_scale),
                        binned: false,
                    },
                )
                .unwrap();
            assert_eq!((sz.w, sz.h), (uw, uh));
            match out {
                RenderedPixels::Rgba8(b) => b,
                _ => panic!("expected Rgba8"),
            }
        };

        // Horizontal union A U B.
        let union_ab = render_union(ra[0], ra[1], ra[2] + rb[2], ra[3]);
        let mut max_diff_h = 0u8;
        for y in 0..ra[3] {
            for x in 0..ra[2] {
                let ti = ((y * ra[2] + x) * 4) as usize;
                let ui = ((y * (ra[2] + rb[2]) + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_h = max_diff_h.max(tile_a.rgba[ti + ch].abs_diff(union_ab[ui + ch]));
                }
            }
            for x in 0..rb[2] {
                let ti = ((y * rb[2] + x) * 4) as usize;
                let ui = ((y * (ra[2] + rb[2]) + ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_h = max_diff_h.max(tile_b.rgba[ti + ch].abs_diff(union_ab[ui + ch]));
                }
            }
        }
        assert!(
            max_diff_h <= 1,
            "level {level} horizontal neighbours A+B must match union A∪B within 1 code (got max_diff={max_diff_h})"
        );

        // Vertical union A U C.
        let union_ac = render_union(ra[0], ra[1], ra[2], ra[3] + rc[3]);
        let mut max_diff_v = 0u8;
        for y in 0..ra[3] {
            for x in 0..ra[2] {
                let ti = ((y * ra[2] + x) * 4) as usize;
                let ui = ((y * ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_v = max_diff_v.max(tile_a.rgba[ti + ch].abs_diff(union_ac[ui + ch]));
                }
            }
        }
        for y in 0..rc[3] {
            for x in 0..rc[2] {
                let ti = ((y * rc[2] + x) * 4) as usize;
                let ui = (((ra[3] + y) * ra[2] + x) * 4) as usize;
                for ch in 0..4 {
                    max_diff_v = max_diff_v.max(tile_c.rgba[ti + ch].abs_diff(union_ac[ui + ch]));
                }
            }
        }
        assert!(
            max_diff_v <= 1,
            "level {level} vertical neighbours A+C must match union A∪C within 1 code (got max_diff={max_diff_v})"
        );
        eprintln!(
            "SEAM_CHECK level={level} scale={scale:.3} proxy={proxy_scale:.3}: max_diff_h={max_diff_h} max_diff_v={max_diff_v}"
        );
    }
}

#[test]
fn pyramid_pan_by_half_tile_shows_ready_tiles_immediately_with_no_blank_frames() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");

    // Double-tap to 100% and settle so visible tiles + 1-tile margin ring are cached.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "initial 100% tiles + margin", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // Pan by half a tile (0.5 * TILE_PX physical px = 0.5 * TILE_PX / scale screen points).
    let half_tile_pt = 0.5 * tiles::TILE_PX as f32 / rt.window_scale();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.pointer_move(px + half_tile_pt, py + half_tile_pt * 0.5);
    rt.frame(1.0 / 60.0);
    // Because the 1-tile margin ring was pre-rendered, EVERY visible tile after panning by
    // half a tile is ALREADY ready on the very first frame — zero blanks, zero wait!
    assert!(
        rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "panning by half a tile must hit pre-rendered margin tiles immediately"
    );
    assert_photo_visible_this_frame(&rt, "first frame after half-tile pan");
    let vis = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    let els = rt.elements();
    for slot in &vis {
        let key = format!("tile-{}-{}-{}", slot.level, slot.tx, slot.ty);
        assert!(
            els.iter()
                .any(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting && e.opacity >= 0.99),
            "visible tile `{key}` must be mounted at full opacity immediately after half-tile pan"
        );
    }
    rt.pointer_up(px + half_tile_pt, py + half_tile_pt * 0.5);
    settle_checking(&mut rt, "half-tile pan settle", idle, |rt, step| {
        assert_photo_visible_this_frame(rt, &format!("half-tile pan settle {step}"));
    });
}

#[test]
fn pyramid_shows_coarser_level_placeholders_while_finer_level_loads() {
    let mut rt = big_opened(); // 1800×900: level 0 = 0.889, level 1 = 1.0
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    let pyramid = tiles::Pyramid::new(rt.state.frame_px);
    assert_eq!(pyramid.max_level, 1);

    // 1. Zoom modestly (1.2× at 3× DPI = ~1332 px <= 1600 px fit_scale) so target_level == 0
    //    and populate level 0 tiles.
    rt.update(|s, _| {
        s.zoom
            .zoom_at(1.2, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        pyramid.target_level(rt.state.zoom.displayed_width_px(aspect)),
        0
    );

    // 2. Hold `render_lock` so level 1 tiles stay pending, then zoom to 100% (level 1).
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(s.frame_px);
        s.zoom
            .zoom_at(z100, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        pyramid.target_level(rt.state.zoom.displayed_width_px(aspect)),
        1
    );
    assert_photo_visible_this_frame(&rt, "waiting for level 1 with level 0 placeholder");
    let els_waiting = rt.elements();
    assert!(
        els_waiting.iter().any(
            |e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-0-"))
                && !e.exiting
                && e.opacity >= 0.99
        ),
        "level 0 tiles must display as placeholders while level 1 tiles are missing"
    );

    // 3. Release the lock: level 1 tiles land and replace the level 0 placeholders cleanly.
    drop(held);
    settle_checking(
        &mut rt,
        "level 1 tiles replace placeholders",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("level 1 settle {step}")),
    );
    let els_done = rt.elements();
    assert!(
        els_done.iter().any(
            |e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-1-"))
                && !e.exiting
                && e.opacity >= 0.99
        ),
        "level 1 tiles are displayed once ready"
    );
    assert!(
        !els_done
            .iter()
            .any(|e| e.key.as_deref().is_some_and(|k| k.starts_with("tile-0-"))),
        "coarser level 0 placeholders are removed once all visible level 1 tiles are ready"
    );
}

#[test]
fn pyramid_edits_while_zoomed_keep_old_tiles_until_new_ones_land() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Zoom to 100% and settle.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% tiles ready", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    let old_rev = rt.state.edit_rev;
    let fit_rev_before = rt.state.fit_preview_rev;
    let vis_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(!vis_slots.is_empty());
    let old_mean: f64 = {
        let bytes = rt
            .state
            .tile_cache
            .get(&vis_slots[0])
            .unwrap()
            .pixels
            .with_rgba(|_, _, b| b.to_vec())
            .unwrap();
        bytes.iter().map(|&v| v as f64).sum::<f64>() / bytes.len() as f64
    };

    // Hold `render_lock` so the worker cannot finish the new edit's tiles yet.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 1.8, Quality::Final));
    assert!(rt.state.edit_rev > old_rev);
    let new_rev = rt.state.edit_rev;

    // Step several frames while blocked: old-revision tiles must stay visible at full opacity.
    for step in 0..5 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("zoomed edit blocked frame {step}"));
        let els = rt.elements();
        for slot in &vis_slots {
            let cached = rt.state.tile_cache.get(slot).expect("old tile retained");
            assert_eq!(cached.edit_rev, old_rev, "old tile stays until new lands");
            let key = format!("tile-{}-{}-{}", slot.level, slot.tx, slot.ty);
            assert!(
                els.iter().any(|e| e.key.as_deref() == Some(key.as_str())
                    && !e.exiting
                    && e.opacity >= 0.99),
                "old tile `{key}` remains displayed while edit renders"
            );
        }
    }
    assert_eq!(
        rt.state.fit_preview_rev, fit_rev_before,
        "editing while zoomed does not re-render fit base"
    );

    // Release the lock and verify tiles update in place to the brighter `new_rev`.
    drop(held);
    settle_checking(
        &mut rt,
        "zoomed edit tiles land",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| assert_photo_visible_this_frame(rt, &format!("zoomed edit settle {step}")),
    );
    for slot in &vis_slots {
        let cached = rt.state.tile_cache.get(slot).expect("updated tile");
        assert_eq!(cached.edit_rev, new_rev);
    }
    let new_mean: f64 = {
        let bytes = rt
            .state
            .tile_cache
            .get(&vis_slots[0])
            .unwrap()
            .pixels
            .with_rgba(|_, _, b| b.to_vec())
            .unwrap();
        bytes.iter().map(|&v| v as f64).sum::<f64>() / bytes.len() as f64
    };
    assert!(
        new_mean > old_mean + 25.0,
        "updated zoomed tile reflects +1.8 EV exposure ({old_mean:.1} -> {new_mean:.1})"
    );
}

#[test]
fn pyramid_tile_cache_enforces_lru_byte_budget() {
    let tile_bytes = (tiles::TILE_PX as usize) * (tiles::TILE_PX as usize) * 4;
    let budget = tile_bytes * 4; // fits at most 4 full tiles
    let mut cache = tiles::TileCache::with_budget(budget);

    let make_slot = |tx: u32, ty: u32| tiles::TileSlot {
        ns: tiles::TileNamespace::Edited,
        crop_view: None,
        frame_px: (4000, 3000),
        level: 2,
        tx,
        ty,
    };

    let protected: HashSet<tiles::TileSlot> =
        [make_slot(0, 0), make_slot(1, 0)].into_iter().collect();

    // Insert 12 tiles (3x over budget); cache must never exceed budget and must retain the
    // protected visible tiles.
    for i in 0..12u32 {
        let slot = make_slot(i, 0);
        let rev = if i < 6 { 1 } else { 2 };
        cache.insert(
            slot,
            rev,
            tiles::TILE_PX,
            tiles::TILE_PX,
            vec![128u8; tile_bytes],
            [0.0, 0.0, 0.1, 0.1],
            [i * tiles::TILE_PX, 0, tiles::TILE_PX, tiles::TILE_PX],
            &protected,
            None,
            (4000, 3000),
            2,
        );
        assert!(
            cache.total_bytes() <= cache.budget_bytes(),
            "insert {i}: total_bytes={} exceeded budget={}",
            cache.total_bytes(),
            cache.budget_bytes()
        );
    }
    assert!(cache.len() <= 4);
    assert!(
        cache.get(&make_slot(0, 0)).is_some(),
        "protected tile (0,0) kept"
    );
    assert!(
        cache.get(&make_slot(1, 0)).is_some(),
        "protected tile (1,0) kept"
    );
    assert!(
        cache.get(&make_slot(2, 0)).is_none(),
        "stale unprotected tile (2,0) evicted"
    );

    // Shrinking the budget immediately evicts down to the new cap.
    cache.set_budget(tile_bytes * 2);
    assert!(cache.total_bytes() <= tile_bytes * 2);
    assert!(cache.len() <= 2);
}

#[test]
fn pyramid_50mp_synthetic_raw_1_to_1_screen_fill_benchmark() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use std::time::Instant;

    let eng = make_engine().expect("GPU");
    // 8704×5800 = 50.48 MP synthetic RGGB Bayer RAW (within desktop 128 MP cap -> full res).
    let (w, h) = (8704u32, 5800u32);
    let mut data = vec![0.0f32; (w * h) as usize];
    for (i, px) in data.iter_mut().enumerate() {
        *px = 0.12 + 0.55 * (((i * 17) & 255) as f32 / 255.0);
    }
    let rec = eng
        .add_source(SourceImage::new(
            SourceId("bench-50mp-raw".into()),
            99,
            prism_core::Size::new(w, h),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data,
                wb: [1.9, 1.0, 1.45],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();

    // 1. Initial fit preview (builds 1600 px fit proxy once).
    let t_fit = Instant::now();
    let fit = render_preview(&eng, &rec, 1, Quality::Final, None, 1).unwrap();
    let fit_ms = t_fit.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(fit.frame_px, (w, h));
    let proxies_after_fit = eng.debug_stats().proxy_builds;
    assert_eq!(proxies_after_fit, 1);

    // 2. Phone-sized viewport (390×680 pt @ 2x = 780×1360 physical px) zoomed to 1:1.
    let mut zoom = ZoomView::default();
    zoom.sync_layout([390.0, 680.0], 2.0);
    let aspect = w as f32 / h as f32;
    let z100 = zoom.one_to_one_zoom((w, h));
    zoom.zoom_at(z100, [195.0, 340.0], aspect, (w, h));
    let visible_uv = zoom.visible_uv(aspect);
    let pyramid = tiles::Pyramid::new((w, h));
    let level = pyramid.target_level(zoom.displayed_width_px(aspect));
    assert_eq!(
        level, pyramid.max_level,
        "1:1 zoom selects max pyramid level"
    );
    assert!((pyramid.level_scale(level) - 1.0).abs() < 1e-6);

    let visible = pyramid.prioritized_tiles(level, visible_uv, 0);
    let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
    let scale = pyramid.level_scale(level);
    let proxy_scale = pyramid.proxy_scale_for(level);

    let run_per_tile =
        |rec_arc: &Arc<EditRecord>, edit_rev: u64| -> (f64, Vec<tiles::TileResult>) {
            let t = Instant::now();
            let mut results = Vec::with_capacity(visible.len());
            for &(tx, ty, _) in &visible {
                let px_rect = pyramid.tile_px_rect(level, tx, ty).unwrap();
                let uv = pyramid.tile_uv(level, tx, ty).unwrap();
                let job = tiles::TileJob {
                    eng: eng.clone(),
                    key: tiles::TileKey {
                        ns: tiles::TileNamespace::Edited,
                        edit_rev,
                        crop_view: None,
                        level,
                        tx,
                        ty,
                    },
                    frame_px: (w, h),
                    scale,
                    proxy_scale,
                    px_rect,
                    uv,
                    rec: rec_arc.clone(),
                    open_gen: 0,
                    is_visible: true,
                    quality: Quality::Final,
                };
                let res = tiles::render_tile(&eng, &job).unwrap();
                assert_eq!((res.w, res.h), (px_rect[2], px_rect[3]));
                results.push(res);
            }
            (t.elapsed().as_secs_f64() * 1000.0, results)
        };

    let run_batched = |rec_arc: &Arc<EditRecord>, edit_rev: u64| -> (f64, tiles::TileBatchResult) {
        let t = Instant::now();
        let batch_job = tiles::TileBatchJob {
            eng: eng.clone(),
            ns: tiles::TileNamespace::Edited,
            edit_rev,
            generation: 0,
            crop_view: None,
            frame_px: (w, h),
            level,
            tx0,
            tx1,
            ty0,
            ty1,
            scale,
            proxy_scale,
            binned: false,
            rec: rec_arc.clone(),
            open_gen: 0,
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
        };
        let batch = tiles::render_tile_batch(&eng, &batch_job).unwrap();
        (t.elapsed().as_secs_f64() * 1000.0, batch)
    };

    // 2a. Initial 1:1 screen fill: per-tile (before) vs single-ROI batched (after).
    let rec_arc = Arc::new(rec.clone());
    let (per_tile_ms, per_tile_res) = run_per_tile(&rec_arc, 1);
    let (batched_ms, batched_res) = run_batched(&rec_arc, 1);
    assert_eq!(batched_res.tiles.len(), visible.len());
    let mut total_px = 0usize;
    let mut max_diff = 0u8;
    for bt in &batched_res.tiles {
        let pt = per_tile_res
            .iter()
            .find(|r| r.key.tx == bt.key.tx && r.key.ty == bt.key.ty)
            .expect("matching tile");
        assert_eq!((bt.w, bt.h), (pt.w, pt.h));
        total_px += (bt.w as usize) * (bt.h as usize);
        for (&a, &b) in bt.rgba.iter().zip(&pt.rgba) {
            max_diff = max_diff.max(a.abs_diff(b));
        }
    }
    assert!(
        max_diff <= 1,
        "batched ROI slices must match per-tile renders seamlessly (max_diff={max_diff})"
    );

    // 2b. After a slider edit (+0.85 EV exposure): per-tile (before) vs batched (after).
    let mut edited_rec = rec;
    let exp_tid = ToolId::new("builtin.basic");
    let exp_def = eng.registry().tool(&exp_tid).unwrap().clone();
    let idx = eng.insert_index(&edited_rec, &exp_tid);
    let exp_inst = edited_rec.instance(&exp_def);
    let exp_id = exp_inst.id;
    edited_rec.stack.insert(idx, StackEntry::Tool(exp_inst));
    eng.set_param(
        &mut edited_rec,
        exp_id,
        &ParamPath::parse("tone.exposure"),
        ParamValue::Float(0.85),
    )
    .unwrap();
    let edited_arc = Arc::new(edited_rec);
    let (edit_per_tile_ms, _) = run_per_tile(&edited_arc, 2);
    let (edit_batched_ms, edit_batch) = run_batched(&edited_arc, 2);
    assert_eq!(edit_batch.tiles.len(), visible.len());

    assert_eq!(
        eng.debug_stats().proxy_builds,
        proxies_after_fit,
        "1:1 tiles must never rebuild the fit proxy"
    );
    eprintln!(
        "PYRAMID_50MP_BENCH {}x{} ({:.2} MP): TILE_PX={} | fit={fit_ms:.1}ms | 1:1 initial ({} tiles, {:.2} MP): per_tile={per_tile_ms:.1}ms batched={batched_ms:.1}ms ({:.2}x) | after slider edit: per_tile={edit_per_tile_ms:.1}ms batched={edit_batched_ms:.1}ms ({:.2}x) | max_diff={max_diff}",
        w,
        h,
        (w as f64 * h as f64) / 1e6,
        tiles::TILE_PX,
        visible.len(),
        total_px as f64 / 1e6,
        per_tile_ms / batched_ms.max(0.001),
        edit_per_tile_ms / edit_batched_ms.max(0.001),
    );
}

#[test]
fn zoom_clamps_at_3200_percent_and_pill_shows_real_percentage() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];

    // 1. Zooming to 1600% displays "1600% · Fit" on the reset pill.
    rt.update(|s, _| {
        let z1600 = s.zoom.one_to_one_zoom(frame_px) * 16.0;
        s.zoom.zoom_at(z1600, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.zoom.display_percent(frame_px), 1600);
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("1600% · Fit")),
        "reset pill must show real 1600% zoom"
    );

    // 2. Repeated two-finger pinch-in gestures and extreme zoom_at clamp strictly at 3200%.
    let (px, py) = rt.find("preview").expect("preview");
    for round in 0..4 {
        let t0 = 1.0 + round as f64;
        let id1 = (round * 2 + 1) as u64;
        let id2 = id1 + 1;
        rt.touch(id1, rune::TouchPhase::Started, px - 15.0, py, t0);
        rt.touch(id2, rune::TouchPhase::Started, px + 15.0, py, t0 + 0.01);
        rt.touch(id1, rune::TouchPhase::Moved, px - 150.0, py, t0 + 0.02);
        rt.touch(id2, rune::TouchPhase::Moved, px + 150.0, py, t0 + 0.03);
        rt.touch(id2, rune::TouchPhase::Ended, px + 150.0, py, t0 + 0.04);
        rt.touch(id1, rune::TouchPhase::Ended, px - 150.0, py, t0 + 0.05);
        rt.frame(1.0 / 60.0);
    }
    rt.update(|s, _| {
        s.zoom.zoom_at(1e6, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "3200% tiles", idle);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom.display_percent(frame_px),
        3200,
        "zoom must clamp at 3200%"
    );
    assert!(
        (rt.state.zoom.pixel_scale(frame_px) - 32.0).abs() < 1e-3,
        "pixel_scale clamped at 32.0 (got {})",
        rt.state.zoom.pixel_scale(frame_px)
    );
    assert!(
        rt.elements()
            .iter()
            .any(|e| e.text.as_deref() == Some("3200% · Fit")),
        "reset pill must show 3200% · Fit"
    );

    // 3. Pan clamping stays valid even at the extreme corners of 3200% zoom.
    for [dx, dy] in [[1e7, 1e7], [-1e7, -1e7], [1e7, -1e7], [-1e7, 1e7]] {
        rt.update(|s, _| s.zoom.pan_by(dx, dy, aspect));
        let max = max_pan(&rt.state);
        assert!(
            rt.state.zoom.pan[0].abs() <= max[0] + 1e-2
                && rt.state.zoom.pan[1].abs() <= max[1] + 1e-2,
            "pan clamped at 3200%: {:?} within {max:?}",
            rt.state.zoom.pan
        );
        let uv = rt.state.zoom.visible_uv(aspect);
        assert!(
            uv[0] >= 0.0
                && uv[1] >= 0.0
                && uv[2] <= 1.0
                && uv[3] <= 1.0
                && uv[2] >= uv[0]
                && uv[3] >= uv[1],
            "visible_uv stays valid at 3200% corner: {uv:?}"
        );
    }

    // 4. Reset pill returns to fit cleanly, and double-tap still toggles fit <-> 100%.
    tap(&mut rt, "reset-zoom");
    settle(&mut rt, "reset from 3200%", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert_photo_visible_this_frame(&rt, "after reset from 3200%");

    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "double-tap 100%", idle);
    assert_eq!(
        rt.state.zoom.display_percent(frame_px),
        100,
        "double-tap from fit still targets 100%"
    );
}

#[test]
fn above_100_percent_renders_nothing_new_and_uses_nearest_sampling() {
    use rune::render::KIND_IMAGE;
    const IMAGE_FLAG_NEAREST: u32 = 4;

    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];
    let pyramid = tiles::Pyramid::new(frame_px);

    // Helper: inspect GPU KIND_IMAGE instances matching tile dimensions inside preview.
    let tile_nearest_flags = |rt: &Runtime<State>| -> Vec<bool> {
        let els = rt.elements();
        let preview_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some("preview") && !e.exiting)
            .expect("preview element");
        let s = rt.window_scale();
        let pr = preview_el.rect.map(|v| v * s);
        let fit_el = els
            .iter()
            .find(|e| e.key.as_deref() == Some("preview-fit") && !e.exiting)
            .expect("preview-fit element");
        let fr = fit_el.rect.map(|v| v * s);
        rt.instances
            .iter()
            .filter(|inst| {
                if inst.params[1] != KIND_IMAGE {
                    return false;
                }
                let r = inst.rect;
                // Exclude small UI icons and the full `preview-fit` base rect.
                let is_fit = (r[0] - fr[0]).abs() < 2.0
                    && (r[1] - fr[1]).abs() < 2.0
                    && (r[2] - fr[2]).abs() < 2.0
                    && (r[3] - fr[3]).abs() < 2.0;
                if is_fit || r[2] < 40.0 * s || r[3] < 40.0 * s {
                    return false;
                }
                r[0] < pr[0] + pr[2]
                    && r[0] + r[2] > pr[0]
                    && r[1] < pr[1] + pr[3]
                    && r[1] + r[3] > pr[1]
            })
            .map(|inst| (inst.params[2] as u32 & IMAGE_FLAG_NEAREST) != 0)
            .collect()
    };

    // 1. Below 100% (downscaled level 0): tiles use Linear sampling.
    rt.update(|s, _| {
        s.zoom.zoom_at(1.2, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.frame(1.0 / 60.0);
    let flags_below = tile_nearest_flags(&rt);
    assert!(
        !flags_below.is_empty(),
        "expected tile instances at level 0"
    );
    assert!(
        flags_below.iter().all(|&near| !near),
        "downscaled tiles below 100% use Linear sampling: {flags_below:?}"
    );

    // 2. Zoom to 100% and settle (renders 1:1 visible tiles + 1-tile margin ring).
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(frame_px);
        s.zoom.zoom_at(z100, centre, aspect, frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let jobs_at_100 = rt.state.tile_worker.jobs_submitted();
    assert!(jobs_at_100 > 0);
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level)
    );

    // 3. Zoom further past 100% -> 400% -> 1600% -> 3200%: ZERO new tile renders, and
    //    every displayed tile uses Nearest sampling!
    for mult in [4.0f32, 16.0, 32.0] {
        rt.update(|s, _| {
            let z = s.zoom.one_to_one_zoom(frame_px) * mult;
            s.zoom.zoom_at(z, centre, aspect, frame_px);
            s.render(Quality::Interactive);
            s.render(Quality::Final);
        });
        rt.frame(1.0 / 60.0);
        assert_eq!(
            rt.state.tile_worker.jobs_submitted(),
            jobs_at_100,
            "zooming to {}% must render NOTHING new",
            (mult * 100.0) as u32
        );
        assert_photo_visible_this_frame(&rt, &format!("{}% nearest", (mult * 100.0) as u32));
        let flags = tile_nearest_flags(&rt);
        assert!(
            !flags.is_empty() && flags.iter().all(|&near| near),
            "tiles at {}% must use Nearest sampling: {flags:?}",
            (mult * 100.0) as u32
        );
    }

    // 4. Pan far across the image at 1600% into uncached regions: only 1:1 tiles are requested,
    //    never any level past `pyramid.max_level`.
    rt.update(|s, _| {
        let z1600 = s.zoom.one_to_one_zoom(frame_px) * 16.0;
        s.zoom.zoom_at(z1600, centre, aspect, frame_px);
        s.zoom.pan_by(1e6, 1e6, aspect);
        s.render(Quality::Final);
    });
    settle(&mut rt, "1600% far corner pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level),
        "tile requests must never exceed level 1:1"
    );

    // 5. Press-and-hold Original at 1600% uses 1:1 original tiles and restores edited on release.
    let (px, py) = rt.find("preview").expect("preview");
    let jobs_before_hold = rt.state.tile_worker.jobs_submitted();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.holding_original);
    settle(&mut rt, "1600% original hold", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original)
    });
    assert!(rt.state.tile_worker.jobs_submitted() > jobs_before_hold);
    assert_eq!(
        rt.state.tile_worker.max_level_submitted(),
        Some(pyramid.max_level),
        "original tiles at 1600% stay at level 1:1"
    );
    let jobs_after_hold = rt.state.tile_worker.jobs_submitted();
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs_after_hold,
        "releasing hold at 1600% swaps straight back with zero new renders"
    );
}

#[test]
fn pixel_grid_appears_only_at_600_percent_and_aligns_to_integer_image_pixels() {
    use rune::render::KIND_RECT;

    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];

    // 1. No grid at fit, 100%, 500%, or 595%.
    assert!(!rt.state.zoom.shows_pixel_grid(frame_px));
    assert!(rt.find("pixel-grid").is_none());
    for mult in [1.0f32, 5.0, 5.95] {
        rt.update(|s, _| {
            let z = s.zoom.one_to_one_zoom(frame_px) * mult;
            s.zoom.zoom_at(z, centre, aspect, frame_px);
            s.render(Quality::Final);
        });
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.zoom.shows_pixel_grid(frame_px),
            "grid must be off at {}%",
            (mult * 100.0) as u32
        );
        assert!(
            rt.find("pixel-grid").is_none(),
            "no pixel-grid element below 600% ({}%)",
            (mult * 100.0) as u32
        );
    }

    // 2. Grid appears at 600%, 1600%, and 3200% (including panned), with every line aligned to
    //    exact integer image-pixel boundaries and 1-physical-px thickness.
    for (mult, pan) in [
        (6.0f32, [0.0f32, 0.0f32]),
        (16.0, [47.3, -29.7]),
        (32.0, [-81.5, 63.2]),
    ] {
        rt.update(|s, _| {
            let z = s.zoom.one_to_one_zoom(frame_px) * mult;
            s.zoom.zoom_at(z, centre, aspect, frame_px);
            s.zoom.pan_by(pan[0], pan[1], aspect);
            s.render(Quality::Final);
        });
        settle(&mut rt, "grid zoom settle", idle);
        rt.frame(1.0 / 60.0);
        assert!(
            rt.state.zoom.shows_pixel_grid(frame_px),
            "grid must show at {}%",
            (mult * 100.0) as u32
        );
        let grid_el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("pixel-grid"))
            .expect("pixel-grid element mounted at >= 600%");
        assert!(!grid_el.exiting && grid_el.opacity >= 0.99);

        let cur_stage = rt.state.zoom.stage_size();
        let img = rt.state.zoom.image_rect(cur_stage[0], cur_stage[1], aspect);
        let grid = tiles::pixel_grid_lines(cur_stage, img, frame_px);
        assert!(
            !grid.xs.is_empty(),
            "visible vertical grid lines at {}%",
            mult * 100.0
        );
        assert!(
            !grid.ys.is_empty(),
            "visible horizontal grid lines at {}%",
            mult * 100.0
        );

        let step_x = img[2] / frame_px.0 as f32;
        let step_y = img[3] / frame_px.1 as f32;
        for (idx, &x) in grid.xs.iter().enumerate() {
            assert!(
                x >= grid.clip[0] - 1e-3 && x <= grid.clip[2] + 1e-3,
                "vertical line {x} within visible image span {:?}",
                grid.clip
            );
            let k = (x - img[0]) / step_x;
            assert!(
                (k - k.round()).abs() < 1e-3 && k.round() >= 1.0 && k.round() < frame_px.0 as f32,
                "vertical line {x} lands on integer image column (got k={k})"
            );
            if idx > 0 {
                let dx = x - grid.xs[idx - 1];
                assert!(
                    (dx - step_x).abs() < 1e-3,
                    "adjacent vertical lines spaced by 1 image pixel ({dx} vs {step_x})"
                );
            }
        }
        for (idx, &y) in grid.ys.iter().enumerate() {
            assert!(
                y >= grid.clip[1] - 1e-3 && y <= grid.clip[3] + 1e-3,
                "horizontal line {y} within visible image span {:?}",
                grid.clip
            );
            let j = (y - img[1]) / step_y;
            assert!(
                (j - j.round()).abs() < 1e-3 && j.round() >= 1.0 && j.round() < frame_px.1 as f32,
                "horizontal line {y} lands on integer image row (got j={j})"
            );
            if idx > 0 {
                let dy = y - grid.ys[idx - 1];
                assert!(
                    (dy - step_y).abs() < 1e-3,
                    "adjacent horizontal lines spaced by 1 image pixel ({dy} vs {step_y})"
                );
            }
        }

        // Verify the GPU emits 1-physical-px KIND_RECT instances matching the line count.
        let s = rt.window_scale();
        let pr = grid_el.rect.map(|v| v * s);
        let one_px_lines = rt
            .instances
            .iter()
            .filter(|inst| {
                if inst.params[1] != KIND_RECT {
                    return false;
                }
                let r = inst.rect;
                let inside = r[0] >= pr[0] - 1.0
                    && r[1] >= pr[1] - 1.0
                    && r[0] + r[2] <= pr[0] + pr[2] + 1.0
                    && r[1] + r[3] <= pr[1] + pr[3] + 1.0;
                inside && ((r[2] - 1.0).abs() < 0.01 || (r[3] - 1.0).abs() < 0.01)
            })
            .count();
        assert_eq!(
            one_px_lines,
            grid.xs.len() + grid.ys.len(),
            "expected exactly {} 1-physical-px grid line instances at {}%",
            grid.xs.len() + grid.ys.len(),
            mult * 100.0
        );
    }
}

#[test]
fn on_canvas_handles_hit_test_and_drag_accurately_at_1600_percent() {
    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let rect_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    let eng = rt.state.engine.clone().unwrap();
    let frame = eng
        .tool_ctx(rt.state.rec.as_ref().unwrap(), id)
        .unwrap()
        .frame;
    rt.frame(0.0);

    // The crop view frames its box: a box 1/16 of the fit's 1:1 width (and wider than tall,
    // so its width sets the zoom) is framed at 1600 %.
    let aspect = rt.state.preview_aspect();
    let frame_px = rt.state.frame_px;
    let stage = rt.state.zoom.stage_size();
    let z1600 = rt.state.zoom.one_to_one_zoom(frame_px) * 16.0;
    let fit = rt.state.zoom.fit_rect(stage[0], stage[1], aspect);
    let inset = (stage[0] - fit[2]) * 0.5;
    let w = (stage[0] - 2.0 * inset) / (fit[2] * z1600) * frame.width();
    let h = w * 0.4;
    let c = frame.center();
    let start_rect = Rect::new(
        Pt::new(c.x - w * 0.5, c.y - h * 0.5),
        Pt::new(c.x + w * 0.5, c.y + h * 0.5),
    );
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("aspect".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &rect_path,
            ParamValue::Rect(start_rect),
            Quality::Final,
        );
    });
    settle(&mut rt, "1600% crop view", idle);
    rt.frame(0.0);
    let pct = rt.state.zoom.display_percent(rt.state.frame_px);
    assert!((1590..=1610).contains(&pct), "framed at {pct}%");

    let (pcx, pcy) = rt.find("preview").expect("preview");
    let [ow, oh] = rt.state.zoom.stage_size();
    let (ox, oy) = (pcx - ow * 0.5, pcy - oh * 0.5);
    let img = rt.state.zoom.image_rect(ow, oh, aspect);
    let handle_local = widgets::image_to_local(start_rect.min, frame, img);
    let (hx, hy) = (ox + handle_local[0], oy + handle_local[1]);

    // Grab the top-left handle and drag it inward by (+32, +16) pt: it maps through the
    // 1600 % view.
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 32.0, hy + 16.0);
    rt.pointer_up(hx + 32.0, hy + 16.0);
    settle(&mut rt, "handle drag at 1600%", idle);

    let Some(ParamValue::Rect(moved)) = current_value(&rt.state, id, &rect_path).cloned() else {
        panic!("missing crop rect");
    };
    let expected_x = start_rect.min.x + 32.0 / img[2] * frame.width();
    let expected_y = start_rect.min.y + 16.0 / img[3] * frame.height();
    let tol = 1e-3 * w;
    assert!(
        (moved.min.x - expected_x).abs() < tol && (moved.min.y - expected_y).abs() < tol,
        "handle drag at 1600% mapped accurately: got {:?}, expected ({expected_x}, {expected_y})",
        moved.min
    );
}

/// The tool row's cells by their key after `tool-`, left to right.
fn tool_row_keys(rt: &Runtime<State>) -> Vec<String> {
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.as_deref()?.strip_prefix("tool-")?;
            let cell = key.starts_with("builtin.") || key == "masks" || key == "raw";
            cell.then(|| (e.rect[0], key.trim_start_matches("builtin.").to_string()))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells.into_iter().map(|(_, k)| k).collect()
}

#[test]
fn the_tool_row_follows_its_list() {
    let mut rt = opened();
    let row = [
        "geometry",
        "white_balance",
        "basic",
        "tone_curve",
        "hsl",
        "color_grading",
        "channel_mixer",
        "masks",
        "sharpen",
        "grain",
        "vignette",
        "gradient_map",
        "lut",
    ];
    assert_eq!(tool_row_keys(&rt), row);
    let eng = rt.state.engine.clone().unwrap();
    let order: Vec<&str> = tool_order(&eng).iter().map(|d| d.id.0.as_str()).collect();
    let tools: Vec<&str> = DEFAULT_PINS
        .into_iter()
        .filter(|id| *id != MASKS_CELL)
        .collect();
    assert_eq!(order[..tools.len()], tools[..]);

    // A mask's Edit Adjustments: the same, without the tools that change the frame or Masks.
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let inner: Vec<&str> = row
        .into_iter()
        .filter(|k| !["geometry", "masks"].contains(k))
        .collect();
    assert_eq!(tool_row_keys(&rt), inner);
}

#[test]
fn basic_shows_three_sections_and_edits_via_set_param() {
    let mut rt = opened();

    // Tapping Basic opens it pending as one scrolling list with divided sections (NO tabs).
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(0.0);
    let id = rt.state.pending.as_ref().expect("basic opens pending").id;
    assert!(instances(&rt.state).is_empty());

    for section in ["tone", "presence", "levels"] {
        assert!(
            rt.find(&format!("tab-{}-{section}", id.0)).is_none(),
            "no {section} tab"
        );
    }
    assert!(rt.find(&format!("divider-{}-tone", id.0)).is_none());
    for section in ["presence", "levels"] {
        assert!(
            rt.find(&format!("divider-{}-{section}", id.0)).is_some(),
            "thin divider before {section} section"
        );
    }

    // Tone, Presence and Levels are mounted together in the single scrolling list without
    // switching tabs; White Balance is its own tool now.
    assert!(
        rt.find(&format!("p{}-white_balance.temperature", id.0))
            .is_none()
    );
    for k in [
        "tone.exposure",
        "tone.contrast",
        "tone.highlights",
        "tone.shadows",
        "tone.whites",
        "tone.blacks",
        "presence.texture",
        "presence.clarity",
        "presence.dehaze",
        "presence.vibrance",
        "presence.saturation",
        "levels.black_point",
        "levels.white_point",
    ] {
        assert!(
            rt.find(&format!("p{}-{k}", id.0)).is_some(),
            "Basic scrolling list must mount {k}"
        );
    }

    // Editing through set_param promotes Basic into rec.stack and updates the preview.
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        )
    });
    settle(&mut rt, "basic tone edit", idle);
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_ne!(after, before, "Basic exposure changed preview");

    // Double-tap on Exposure thumb resets Exposure back to 0.0 (visible at top of Basic).
    let exp_key = format!("p{}-tone.exposure", id.0);
    let exp_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(exp_key.as_str()))
        .unwrap()
        .rect;
    let thumb_x = exp_rect[0] + ((1.2 - (-5.0)) / 10.0) * exp_rect[2];
    let thumb_y = exp_rect[1] + exp_rect[3] * 0.5;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, thumb_y);
        rt.pointer_up(thumb_x, thumb_y);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "basic exposure reset", idle);
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("tone.exposure"),
        Some(0.0)
    );

    // Presence edits work directly from the same scrolling list.
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("presence".into()), Seg::Key("texture".into())],
            35.0,
            Quality::Final,
        );
        set_param(
            s,
            id,
            &[Seg::Key("presence".into()), Seg::Key("clarity".into())],
            20.0,
            Quality::Final,
        );
        set_param(
            s,
            id,
            &[Seg::Key("presence".into()), Seg::Key("dehaze".into())],
            40.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "basic presence edit", idle);
    let params = &rt.state.rec.as_ref().unwrap().find(id).unwrap().params;
    assert_eq!(params.get_at_as::<f32>("presence.texture"), Some(35.0));
    assert_eq!(params.get_at_as::<f32>("presence.clarity"), Some(20.0));
    assert_eq!(params.get_at_as::<f32>("presence.dehaze"), Some(40.0));
}

#[test]
fn during_edit_at_zoom_no_frame_shows_mixed_tile_revs() {
    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Zoom to 100% and settle so multiple visible tiles exist at `old_rev`.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "initial 100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(
        vis_slots.len() >= 2,
        "test needs >= 2 visible tiles to detect mixed revs (got {})",
        vis_slots.len()
    );
    let old_rev = rt.state.edit_rev;

    // 1. Direct double-buffer test: stage only HALF of the visible tiles for `old_rev + 1`
    //    and verify the front buffer and rendered frame stay uniformly at `old_rev` until
    //    every visible tile is ready, then swap atomically in one frame.
    let staged_rev = old_rev + 1;
    let half = vis_slots.len() / 2;
    let level = vis_slots[0].level;
    let frame_px = rt.state.base_frame_px;
    let crop_v = rt.state.base_crop_view;
    for slot in &vis_slots[..half] {
        let cur = rt.state.tile_cache.get(slot).unwrap();
        let (tw, th) = cur.pixels.size();
        rt.state.tile_cache.stage(
            *slot,
            tiles::StagedTile {
                edit_rev: staged_rev,
                w: tw,
                h: th,
                rgba: vec![240u8; (tw * th * 4) as usize],
                uv: cur.uv,
                px_rect: cur.px_rect,
            },
        );
    }
    assert!(
        !rt.state
            .tile_cache
            .visible_set_ready(&vis_slots, staged_rev),
        "partial staged set must not be marked ready"
    );
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "partial staged rev must keep old rev uniformly");
    for slot in &vis_slots {
        assert_eq!(
            rt.state.tile_cache.get(slot).unwrap().edit_rev,
            old_rev,
            "visible slot {slot:?} must remain at old_rev while new rev is incomplete"
        );
    }

    // Stage the remaining visible tiles: now the set is complete and commits atomically.
    for slot in &vis_slots[half..] {
        let cur = rt.state.tile_cache.get(slot).unwrap();
        let (tw, th) = cur.pixels.size();
        rt.state.tile_cache.stage(
            *slot,
            tiles::StagedTile {
                edit_rev: staged_rev,
                w: tw,
                h: th,
                rgba: vec![240u8; (tw * th * 4) as usize],
                uv: cur.uv,
                px_rect: cur.px_rect,
            },
        );
    }
    assert!(
        rt.state
            .tile_cache
            .visible_set_ready(&vis_slots, staged_rev)
    );
    let protected = rt.state.visible_tile_slots(tiles::TileNamespace::Edited);
    let committed = rt.state.tile_cache.commit_level_rev(
        tiles::TileNamespace::Edited,
        crop_v,
        frame_px,
        level,
        staged_rev,
        &protected,
        crop_v,
        frame_px,
        staged_rev,
    );
    assert_eq!(committed, vis_slots.len());
    rt.frame(1.0 / 60.0);
    assert_photo_visible_this_frame(&rt, "after atomic commit of staged rev");
    for slot in &vis_slots {
        assert_eq!(
            rt.state.tile_cache.get(slot).unwrap().edit_rev,
            staged_rev,
            "all visible slots swapped together in one frame"
        );
    }

    // 2. End-to-end interactive slider drag + release while zoomed: check EVERY frame
    //    that visible committed tiles share ONE single uniform `edit_rev` (never a mix).
    let check_uniform = |rt: &Runtime<State>, ctx: &str| {
        assert_photo_visible_this_frame(rt, ctx);
        let slots = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
        let revs: HashSet<u64> = slots
            .iter()
            .filter_map(|slot| rt.state.tile_cache.get(slot).map(|t| t.edit_rev))
            .collect();
        assert!(
            revs.len() <= 1,
            "{ctx}: visible tiles showed a mix of edit revs {revs:?}!"
        );
    };

    for (step, ev) in [(0, 0.4f32), (1, 0.9), (2, 1.5)] {
        rt.update(|s, _| set_param(s, exp_id, &exp_path, ev, Quality::Interactive));
        settle_checking(
            &mut rt,
            &format!("interactive slider step {step}"),
            |s| s.visible_tiles_fresh(tiles::TileNamespace::Edited),
            |rt, f| check_uniform(rt, &format!("interactive step {step} frame {f}")),
        );
    }
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 2.0, Quality::Final));
    settle_checking(
        &mut rt,
        "final slider release",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, f| check_uniform(rt, &format!("final release frame {f}")),
    );
    let final_rev = rt.state.edit_rev;
    for slot in &vis_slots {
        assert_eq!(rt.state.tile_cache.get(slot).unwrap().edit_rev, final_rev);
    }
}

#[test]
fn visible_set_is_rendered_with_one_engine_call_per_level_per_rev() {
    let mut rt = big_opened(); // 1800×900: level 0 = 0.889, level 1 = 1.0
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    let centre = [stage[0] * 0.5, stage[1] * 0.5];

    // 1. Zoom to level 0 (modest zoom) -> exactly 1 visible engine call.
    let calls0 = rt.state.tile_worker.visible_engine_calls();
    rt.update(|s, _| {
        s.zoom.zoom_at(1.2, centre, aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 0 initial", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_l0 = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(vis_l0.len() >= 2, "level 0 covers multiple tiles");
    assert_eq!(
        rt.state.tile_worker.visible_engine_calls() - calls0,
        1,
        "level 0 visible set ({} tiles) must render in exactly 1 engine call",
        vis_l0.len()
    );

    // 2. Zoom to level 1 (100%) -> exactly 1 visible engine call.
    let calls1 = rt.state.tile_worker.visible_engine_calls();
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(s.frame_px);
        s.zoom.zoom_at(z100, centre, aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "level 1 initial", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let vis_l1 = current_visible_tiles(&rt.state, tiles::TileNamespace::Edited);
    assert!(vis_l1.len() >= 2, "level 1 covers multiple tiles");
    assert_eq!(
        rt.state.tile_worker.visible_engine_calls() - calls1,
        1,
        "level 1 visible set ({} tiles) must render in exactly 1 engine call",
        vis_l1.len()
    );

    // 3. Interactive edit at level 1 -> 1 visible engine call per rendered level (1 when
    //    fast, or 2 when GPU contention pushed the prior render past PROGRESSIVE_THRESHOLD_MS
    //    and triggered the coarser level 0 pass ahead of level 1).
    let expected2 = if rt.state.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS {
        2
    } else {
        1
    };
    let calls2 = rt.state.tile_worker.visible_engine_calls();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 0.75, Quality::Interactive));
    settle(&mut rt, "interactive edit", |s| {
        !s.tile_worker.is_busy() && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        rt.state.tile_worker.visible_engine_calls() - calls2,
        expected2,
        "interactive edit visible set must render in exactly 1 engine call per level"
    );

    // 4. Final edit at level 1 -> 1 visible engine call per rendered level.
    let expected3 = if rt.state.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS {
        2
    } else {
        1
    };
    let calls3 = rt.state.tile_worker.visible_engine_calls();
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 1.5, Quality::Final));
    settle(&mut rt, "final edit", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert_eq!(
        rt.state.tile_worker.visible_engine_calls() - calls3,
        expected3,
        "final edit visible set must render in exactly 1 engine call per level"
    );
    assert!(rt.state.tile_worker.engine_calls() >= rt.state.tile_worker.visible_engine_calls());
}

#[test]
fn fit_layer_and_tiles_stay_consistent() {
    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let old_rev = rt.state.edit_rev;
    assert_eq!(rt.state.fit_preview_rev, old_rev);
    let old_fit_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();

    // 1. Even if a newer fit preview lands while zoomed tiles are still displaying `old_rev`,
    //    the fit layer underneath must NEVER advance ahead of the tiles above it.
    let fake_gen = rt.state.generation.fetch_add(1, Ordering::SeqCst) + 1;
    let frame_px = rt.state.base_frame_px;
    let crop_v = rt.state.base_crop_view;
    rt.update(|s, _| {
        s.render_in_flight = Some(fake_gen);
        s.rendered.request((), move |_| {
            Ok(PreviewOut {
                generation: fake_gen,
                quality: Quality::Final,
                frame_px,
                crop_view: crop_v,
                edit_rev: old_rev + 10,
                rec: None,
                open_gen: 0,
                binned: false,
                elapsed_ms: 0,
                stack_ms: 0,
                w: 8,
                h: 4,
                rgba: [255u8, 0, 255, 255].repeat(32),
            })
        });
    });
    settle(&mut rt, "ahead-of-tiles fit drained", |s| {
        !s.rendered.is_pending()
    });
    assert_eq!(
        rt.state.fit_preview_rev, old_rev,
        "fit layer must never advance to a newer rev than the tiles above it"
    );
    assert_eq!(
        rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
        old_fit_pixels,
        "fit pixels must stay unchanged while tiles are still at old_rev"
    );

    // 2. Apply a real zoomed Final edit: on every frame until settled, `fit_preview_rev`
    //    never exceeds the displayed tile rev, and once settled BOTH match `new_rev` so
    //    panning or unzooming never exposes an older fit rev.
    rt.update(|s, _| set_param(s, exp_id, &exp_path, 2.0, Quality::Final));
    let new_rev = rt.state.edit_rev;
    settle_checking(
        &mut rt,
        "zoomed final edit + background fit sync",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, step| {
            assert_photo_visible_this_frame(rt, &format!("fit consistency frame {step}"));
            if let Some(tile_rev) = rt.state.displayed_edited_tile_rev() {
                assert!(
                    rt.state.fit_preview_rev <= tile_rev,
                    "frame {step}: fit_preview_rev ({}) exceeded displayed tile rev ({tile_rev})",
                    rt.state.fit_preview_rev
                );
            }
        },
    );
    assert_eq!(
        rt.state.fit_preview_rev, new_rev,
        "after zoomed Final edit settles, fit layer catches up to match tiles"
    );
    assert_eq!(rt.state.displayed_edited_tile_rev(), Some(new_rev));
    // No stale `old_rev` tiles remain in `Edited` cache after `new_rev` committed.
    assert!(
        rt.state
            .tile_cache
            .iter()
            .filter(|(slot, _)| slot.ns == tiles::TileNamespace::Edited)
            .all(|(_, tile)| tile.edit_rev == new_rev),
        "older-rev Edited tiles are purged once new rev commits"
    );
}

#[test]
fn double_tap_alternates_20_of_20_across_intervals_positions_pinches_and_pans() {
    use rune::TouchPhase;

    let mut rt = big_opened(); // 1800×900
    // Vignette in the stack, its panel closed: with a panel open a tap on the photo closes it
    // instead (`tap_closes_panel`).
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "vignette added", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0);

    let (pcx, pcy) = rt.find("preview").expect("preview");
    let stage = rt.state.zoom.stage_size();
    let mut touch_id: u64 = 100;
    let mut touch_t: f64 = 1.0;

    // Varied intervals between 100 ms and 350 ms, varied positions & thumb drift between taps.
    let intervals_ms = [100u64, 140, 185, 230, 275, 315, 350, 120, 250, 340];
    let offsets: &[(f32, f32)] = &[
        (-80.0, -50.0),
        (75.0, -40.0),
        (-70.0, 55.0),
        (85.0, 45.0),
        (-90.0, 10.0),
        (60.0, -60.0),
        (-45.0, 70.0),
        (95.0, -25.0),
        (-65.0, -65.0),
        (55.0, 65.0),
    ];
    // Realistic phone finger drift (12–34 pt) between tap 1 and tap 2 — far larger than 4 pt!
    let drifts: &[(f32, f32)] = &[
        (14.0, -10.0),
        (-22.0, 16.0),
        (28.0, 12.0),
        (-18.0, -24.0),
        (30.0, -15.0),
    ];

    let mut expect_zoomed = false;
    assert!(!rt.state.zoom.is_zoomed());

    for round in 0..20usize {
        let interval = intervals_ms[round % intervals_ms.len()] as f64 / 1000.0;
        let (ox, oy) = offsets[round % offsets.len()];
        let (dx2, dy2) = drifts[round % drifts.len()];

        // Exercise transitions right before selected rounds:
        let x1 = (pcx + ox).clamp(pcx - stage[0] * 0.4, pcx + stage[0] * 0.4);
        // Both taps land on the 2:1 photo (taps off it neither zoom nor hide the controls),
        // which at fit is half the stage's width tall.
        let y1 = pcy + oy * 0.5;
        let x2 = x1 + dx2;
        let y2 = y1 + dy2;
        if round == 5 {
            // Round 5 starts zoomed: pan first, then double-tap MUST still return to fit.
            assert!(rt.state.zoom.is_zoomed());
            rt.pointer_down(pcx, pcy);
            rt.pointer_move(pcx + 45.0, pcy - 25.0);
            rt.pointer_up(pcx + 45.0, pcy - 25.0);
            rt.frame(1.0 / 60.0);
        }
        if round == 8 {
            // Round 8 starts at fit: pinch-out leaving tiny 0.5% residual (`zoom = 1.005 <= 1.01`).
            // Under the 1% rule, double-tap MUST zoom to 100% (not silently stay at fit!).
            let aspect = rt.state.preview_aspect();
            rt.update(|s, _| {
                s.zoom
                    .zoom_at(1.005, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px)
            });
            rt.frame(1.0 / 60.0);
        }
        if round == 11 {
            // Round 11 starts zoomed: two-finger pinch to intermediate zoom (1.35x, > 1% from fit).
            // Double-tap after pinch MUST return to fit cleanly.
            touch_id += 2;
            let (f1, f2) = (touch_id, touch_id + 1);
            rt.touch(f1, TouchPhase::Started, pcx - 40.0, pcy, touch_t);
            rt.touch(f2, TouchPhase::Started, pcx + 40.0, pcy, touch_t + 0.01);
            rt.touch(f1, TouchPhase::Moved, pcx - 55.0, pcy, touch_t + 0.02);
            rt.touch(f2, TouchPhase::Moved, pcx + 55.0, pcy, touch_t + 0.03);
            rt.touch(f2, TouchPhase::Ended, pcx + 55.0, pcy, touch_t + 0.04);
            rt.touch(f1, TouchPhase::Ended, pcx - 55.0, pcy, touch_t + 0.05);
            touch_t += 0.2;
            rt.frame(1.0 / 60.0);
            assert!(rt.state.zoom.zoom > 1.01);
        }

        // Pause cleanly between separate double-taps except on rounds 14-15 (back-to-back test!).
        if round != 15 {
            rt.frame(0.6);
        }

        let pan_before = rt.state.zoom.pan;

        // Alternate between touch double-taps (with slight finger jitter on tap 1) and pointer taps.
        if round % 2 == 0 {
            touch_id += 2;
            let (t1, t2) = (touch_id, touch_id + 1);
            rt.touch(t1, TouchPhase::Started, x1, y1, touch_t);
            // Tiny 4 pt finger roll during tap 1 (within 8 pt touch slop) must NOT start a pan!
            rt.touch(t1, TouchPhase::Moved, x1 + 3.0, y1 - 2.5, touch_t + 0.01);
            rt.touch(t1, TouchPhase::Ended, x1 + 3.0, y1 - 2.5, touch_t + 0.02);
            rt.frame(1.0 / 60.0);
            if expect_zoomed {
                assert_eq!(
                    rt.state.zoom.pan, pan_before,
                    "round {round}: tiny finger jitter during tap 1 must not pan"
                );
            }
            rt.frame(interval);
            touch_t += interval + 0.03;
            rt.touch(t2, TouchPhase::Started, x2, y2, touch_t);
            rt.frame(1.0 / 60.0);
            rt.touch(t2, TouchPhase::Ended, x2, y2, touch_t + 0.02);
            touch_t += 0.05;
            rt.frame(1.0 / 60.0);
        } else {
            rt.pointer_down(x1, y1);
            rt.pointer_up(x1, y1);
            rt.frame(1.0 / 60.0);
            rt.frame(interval);
            rt.pointer_down(x2, y2);
            rt.frame(1.0 / 60.0);
            rt.pointer_up(x2, y2);
            rt.frame(1.0 / 60.0);
        }

        expect_zoomed = !expect_zoomed;
        // Double-tap animates smoothly over ZOOM_ANIM_SECS (~220 ms); step through completion.
        for _ in 0..25 {
            if rt.state.zoom_anim.is_none() {
                break;
            }
            rt.frame(1.0 / 60.0);
        }
        assert!(
            rt.state.zoom_anim.is_none(),
            "round {round}: zoom animation finished cleanly"
        );
        assert_eq!(
            rt.state.zoom.is_zoomed(),
            expect_zoomed,
            "round {round} (interval={}ms, drift=({dx2},{dy2})): expected zoomed={expect_zoomed}, got zoom={}",
            (interval * 1000.0) as u64,
            rt.state.zoom.zoom
        );
        assert!(
            !rt.state.holding_original,
            "round {round}: double-tap must never trigger press-and-hold Original"
        );
        assert!(
            rt.find("original-badge").is_none(),
            "round {round}: original-badge must not appear on double-tap"
        );
        if expect_zoomed {
            let expected_100 = rt.state.zoom.one_to_one_zoom(rt.state.frame_px);
            assert!(
                (rt.state.zoom.zoom - expected_100).abs() < 1e-3,
                "round {round}: double-tap from fit targets 100% ({expected_100}), got {}",
                rt.state.zoom.zoom
            );
        } else {
            assert!(
                (rt.state.zoom.zoom - 1.0).abs() < 1e-4,
                "round {round}: double-tap from zoomed returns cleanly to fit, got {}",
                rt.state.zoom.zoom
            );
        }
    }
}

#[test]
fn fit_hold_shows_prerendered_original_on_same_frame_as_pill() {
    let mut rt = opened(); // 320×200
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            3.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "edited photo + background original fit", idle);
    rt.frame(1.0 / 60.0);

    // Original fit is ALREADY pre-rendered before the user ever touches the photo.
    assert!(
        rt.state.original_fit.is_some(),
        "original fit must be pre-rendered right after opening a photo"
    );
    let orig_gen_before = rt.state.original_gen.load(Ordering::SeqCst);
    let (px, py) = rt.find("preview").expect("preview");

    rt.frame(1.0);
    rt.pointer_down(px, py);
    let mut activated_frame = None;
    for step in 0..30 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("fit hold step {step}"));
        if rt.state.holding_original {
            activated_frame = Some(step);
            // On the EXACT frame the hold threshold fires:
            // - the crisp Original pill is visible (no loading state),
            // - original_fit is already cached (zero new original render started),
            // - original pixels are immediately on screen.
            assert!(
                rt.find("original-badge").is_some(),
                "Original pill appears on the activation frame"
            );
            assert!(
                rt.find("original-badge-loading").is_none(),
                "Original pill must NOT be in loading state when pre-rendered fit is ready"
            );
            assert_eq!(
                rt.state.original_gen.load(Ordering::SeqCst),
                orig_gen_before,
                "holding at fit uses the pre-rendered cache with zero new render"
            );
            assert!(rt.state.original_in_flight.is_none());
            break;
        }
    }
    assert!(
        activated_frame.is_some(),
        "hold threshold must fire within 30 frames (500ms)"
    );

    // Release swaps back instantaneously with no re-render.
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert!(rt.find("original-badge").is_none());
}

#[test]
fn zoomed_speculative_original_starts_on_press_down_and_ready_by_hold_threshold() {
    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            3.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Double-tap to 100% and settle.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% edited tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // 1. Press down: speculative Original batch starts IMMEDIATELY on press-down (before 300ms)
    //    and uses ONE batched ROI engine call.
    let jobs_before = rt.state.tile_worker.jobs_submitted();
    let vis_calls_before = rt.state.tile_worker.visible_engine_calls();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.holding_original,
        "Original is not displayed yet at 16 ms after press-down"
    );
    assert!(rt.find("original-badge").is_none());
    assert_eq!(
        rt.state.tile_worker.jobs_submitted() - jobs_before,
        1,
        "press-down while zoomed must immediately queue 1 batched speculative Original ROI job"
    );

    // Step frames toward the 300 ms hold threshold (real-time pacing so the background worker
    // completes during the 300 ms hold window, just like on the device).
    let mut ready_on_threshold_frame = false;
    for step in 1..30 {
        std::thread::sleep(std::time::Duration::from_millis(16));
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("zoomed speculative hold step {step}"));
        if rt.state.holding_original {
            assert!(
                rt.state.visible_tiles_fresh(tiles::TileNamespace::Original),
                "speculative Original visible tiles must already be ready on the hold-threshold frame"
            );
            assert!(rt.find("original-badge").is_some());
            assert!(
                rt.find("original-badge-loading").is_none(),
                "pill must be in ready state (not loading) when speculative tiles landed in time"
            );
            assert_eq!(
                rt.state.tile_worker.visible_engine_calls() - vis_calls_before,
                1,
                "zoomed Original visible set renders in 1 batched engine call"
            );
            ready_on_threshold_frame = true;
            break;
        }
    }
    assert!(
        ready_on_threshold_frame,
        "hold threshold must fire with speculative Original ready"
    );

    // Release swaps back immediately.
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
    assert!(rt.find("original-badge").is_none());

    // 2. If the GPU is busy past 300 ms so Original pixels are NOT ready yet at the hold
    //    threshold, the pill shows its subtle loading state until they swap in atomically.
    let lock = rt.state.render_lock.clone();
    let held = lock.lock().unwrap();
    rt.frame(1.0);
    rt.pointer_down(px, py);
    for _ in 0..22 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.holding_original);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Original),
        "Original tiles are still blocked on render_lock"
    );
    assert!(rt.find("original-badge").is_some());
    assert!(
        rt.find("original-badge-loading").is_some(),
        "pill shows subtle loading state while Original tiles are still rendering"
    );

    drop(held);
    settle_checking(
        &mut rt,
        "blocked zoomed Original lands",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Original),
        |rt, f| assert_photo_visible_this_frame(rt, &format!("blocked original settle {f}")),
    );
    rt.frame(1.0 / 60.0);
    assert!(rt.find("original-badge").is_some());
    assert!(
        rt.find("original-badge-loading").is_none(),
        "loading state clears on the frame Original tiles swap in"
    );
    rt.pointer_up(px, py);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.holding_original);
}

#[test]
fn pan_and_pinch_cancel_speculative_original_without_showing_original() {
    use rune::TouchPhase;

    let mut rt = big_opened(); // 1800×900
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            2.5,
            Quality::Final,
        );
    });
    settle(&mut rt, "exposure applied", idle);
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Zoom to 100% and settle.
    // Past the stage's resize, so the photo's centre is where it lands.
    rt.frame(1.0);
    let (px, py) = rt.find("preview").expect("preview");
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "100% tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // 1. Pan: press-down starts speculative Original, then moving past slop cancels it
    //    without ever showing Original.
    let jobs_before_pan = rt.state.tile_worker.jobs_submitted();
    let pan_before = rt.state.zoom.pan;
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.tile_worker.jobs_submitted() > jobs_before_pan);
    assert!(!rt.state.holding_original);
    rt.pointer_move(px + 50.0, py + 20.0);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.holding_original,
            "panning must never activate Original"
        );
        assert!(rt.find("original-badge").is_none());
    }
    rt.pointer_up(px + 50.0, py + 20.0);
    settle(&mut rt, "pan settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!((rt.state.zoom.pan[0] - pan_before[0]).abs() > 10.0);
    assert!(
        !rt.state
            .tile_cache
            .iter()
            .any(|(slot, _)| slot.ns == tiles::TileNamespace::Original),
        "speculative Original tiles cleared when gesture turned into a pan"
    );

    // 2. Pinch: finger 1 press-down starts speculative Original, finger 2 turns it into a
    //    pinch and cancels Original without ever showing it.
    let jobs_before_pinch = rt.state.tile_worker.jobs_submitted();
    let zoom_before_pinch = rt.state.zoom.zoom;
    rt.frame(1.0);
    rt.touch(10, TouchPhase::Started, px - 30.0, py, 10.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.tile_worker.jobs_submitted() > jobs_before_pinch);
    assert!(!rt.state.holding_original);
    rt.touch(11, TouchPhase::Started, px + 30.0, py, 10.02);
    rt.touch(10, TouchPhase::Moved, px - 60.0, py, 10.04);
    rt.touch(11, TouchPhase::Moved, px + 60.0, py, 10.05);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(
            !rt.state.holding_original,
            "pinching must never activate Original"
        );
        assert!(rt.find("original-badge").is_none());
    }
    rt.touch(11, TouchPhase::Ended, px + 60.0, py, 10.5);
    rt.touch(10, TouchPhase::Ended, px - 60.0, py, 10.52);
    settle(&mut rt, "pinch settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.state.zoom.zoom > zoom_before_pinch,
        "pinch zoomed in cleanly"
    );
    assert!(
        !rt.state
            .tile_cache
            .iter()
            .any(|(slot, _)| slot.ns == tiles::TileNamespace::Original),
        "speculative Original tiles cleared when gesture turned into a pinch"
    );
}

// ── progressive rendering (Part 1 & Part 2) ─────────────────────────

/// Builds a synthetic Bayer RGGB DNG with optional embedded JPEG preview SubIFD (for
/// testing 3-stage open with and without embedded previews, and with EXIF orientation).
fn synthetic_dng_with_preview(w: u32, h: u32, orientation: u16, embed_preview: bool) -> Vec<u8> {
    let short = |v: &[u16]| -> Vec<u8> { v.iter().flat_map(|x| x.to_le_bytes()).collect() };
    let long = |v: u32| v.to_le_bytes().to_vec();
    let mut raw_pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let fy = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let fx = x as f32 / w.max(1) as f32;
            let v = 0.15 + 0.55 * fx * (0.7 + 0.3 * fy);
            raw_pixels.push(64 + (v * (65535.0 - 64.0)).round() as u16);
        }
    }
    let preview: Option<(u32, u32, Vec<u8>)> = embed_preview.then(|| {
        let pw = (w / 4).max(64);
        let ph = (h / 4).max(64);
        let img = image::RgbImage::from_fn(pw, ph, |x, y| {
            let fx = x as f32 / pw as f32;
            let fy = y as f32 / ph as f32;
            let v = ((0.15 + 0.55 * fx * (0.7 + 0.3 * fy)).powf(1.0 / 2.2) * 255.0) as u8;
            image::Rgb([v, v, v])
        });
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut jpeg, 85)
            .encode_image(&img)
            .unwrap();
        (pw, ph, jpeg)
    });

    let mut root_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
        (254, 4, 1, long(0)),
        (256, 4, 1, long(w)),
        (257, 4, 1, long(h)),
        (258, 3, 1, short(&[16])),
        (259, 3, 1, short(&[1])),
        (262, 3, 1, short(&[32803])),
        (273, 4, 1, long(0)),
        (274, 3, 1, short(&[orientation])),
        (277, 3, 1, short(&[1])),
        (278, 4, 1, long(h)),
        (279, 4, 1, long(w * h * 2)),
        (284, 3, 1, short(&[1])),
        (33421, 3, 2, short(&[2, 2])),
        (33422, 1, 4, vec![0, 1, 1, 2]),
        (50706, 1, 4, vec![1, 4, 0, 0]),
        (50714, 3, 1, short(&[64])),
        (50717, 4, 1, long(65535)),
    ];
    if preview.is_some() {
        root_tags.push((330, 4, 1, long(0)));
    }
    root_tags.sort_by_key(|t| t.0);
    let root_ifd_len = 2 + root_tags.len() * 12 + 4;
    let root_extra_at = 8 + root_ifd_len;
    let root_extra_len: usize = root_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
    let raw_data_at = root_extra_at + root_extra_len;
    let after_raw = raw_data_at + raw_pixels.len() * 2;
    root_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(raw_data_at as u32);
    if preview.is_some() {
        root_tags.iter_mut().find(|t| t.0 == 330).unwrap().3 = long(after_raw as u32);
    }

    let write_ifd = |out: &mut Vec<u8>, tags: Vec<(u16, u16, u32, Vec<u8>)>, extra_base: usize| {
        let mut extra = Vec::new();
        out.extend_from_slice(&(tags.len() as u16).to_le_bytes());
        for (tag, ty, count, mut val) in tags {
            out.extend_from_slice(&tag.to_le_bytes());
            out.extend_from_slice(&ty.to_le_bytes());
            out.extend_from_slice(&count.to_le_bytes());
            if val.len() > 4 {
                out.extend_from_slice(&((extra_base + extra.len()) as u32).to_le_bytes());
                extra.append(&mut val);
            } else {
                val.resize(4, 0);
                out.extend_from_slice(&val);
            }
        }
        out.extend_from_slice(&0u32.to_le_bytes());
        out.append(&mut extra);
    };

    let mut out = Vec::with_capacity(after_raw + preview.as_ref().map_or(0, |p| p.2.len() + 256));
    out.extend_from_slice(b"II");
    out.extend_from_slice(&42u16.to_le_bytes());
    out.extend_from_slice(&8u32.to_le_bytes());
    write_ifd(&mut out, root_tags, root_extra_at);
    for p in raw_pixels {
        out.extend_from_slice(&p.to_le_bytes());
    }
    if let Some((pw, ph, jpeg)) = preview {
        let mut sub_tags: Vec<(u16, u16, u32, Vec<u8>)> = vec![
            (254, 4, 1, long(1)),
            (256, 4, 1, long(pw)),
            (257, 4, 1, long(ph)),
            (258, 3, 3, short(&[8, 8, 8])),
            (259, 3, 1, short(&[7])),
            (262, 3, 1, short(&[6])),
            (273, 4, 1, long(0)),
            (277, 3, 1, short(&[3])),
            (278, 4, 1, long(ph)),
            (279, 4, 1, long(jpeg.len() as u32)),
            (284, 3, 1, short(&[1])),
        ];
        sub_tags.sort_by_key(|t| t.0);
        let sub_ifd_len = 2 + sub_tags.len() * 12 + 4;
        let sub_extra_at = after_raw + sub_ifd_len;
        let sub_extra_len: usize = sub_tags.iter().map(|t| t.3.len()).filter(|&n| n > 4).sum();
        let jpeg_at = sub_extra_at + sub_extra_len;
        sub_tags.iter_mut().find(|t| t.0 == 273).unwrap().3 = long(jpeg_at as u32);
        write_ifd(&mut out, sub_tags, sub_extra_at);
        out.extend_from_slice(&jpeg);
    }
    out
}

#[test]
fn slow_fit_edit_renders_quick_low_res_then_final_in_order() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    let eng = rt.state.engine.clone().unwrap();
    let proxy_builds_before = eng.debug_stats().proxy_builds;

    // Simulate a slow-rendering photo (> 100 ms last fit full render).
    rt.update(|s, _| {
        s.last_fit_final_ms = PROGRESSIVE_THRESHOLD_MS + 120;
        s.applied_fit_log.clear();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.6,
            Quality::Final,
        );
    });
    let expected_gen = rt.state.generation.load(Ordering::SeqCst);

    // Step through until Final lands, checking no black/empty frames on any frame.
    let mut saw_quick_on_screen = false;
    settle_checking(&mut rt, "quick then final", idle, |rt, frame| {
        assert_photo_visible_this_frame(rt, &format!("slow fit edit frame {frame}"));
        if preview_long_edge(&rt.state) == QUICK_LONG_EDGE as u32 {
            saw_quick_on_screen = true;
        }
    });
    assert!(
        saw_quick_on_screen,
        "400 px quick frame must be shown before Final"
    );
    assert_eq!(
        rt.state.applied_fit_log,
        vec![
            (expected_gen, Quality::Quick, QUICK_LONG_EDGE as u32),
            (expected_gen, Quality::Final, PREVIEW_LONG_EDGE as u32),
        ],
        "slow fit edit must apply Quick (~400 px) then Final (1600 px) in order"
    );
    assert_eq!(preview_long_edge(&rt.state), PREVIEW_LONG_EDGE as u32);
    assert_eq!(
        eng.debug_stats().proxy_builds,
        proxy_builds_before,
        "quick + final must both reuse the existing proxy"
    );
}

#[test]
fn crop_nudge_during_an_in_flight_final_keeps_the_final() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let gid = rt.state.selected.expect("geometry selected");
    let path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            gid,
            &[Seg::Key("crop".into()), Seg::Key("aspect".into())],
            ParamValue::Enum(1),
            Quality::Final,
        );
        set_param_value(
            s,
            gid,
            &path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 1.0))),
            Quality::Final,
        )
    });
    settle(&mut rt, "crop set", idle);
    // A Free full-frame box keeps the crop view at fit, where previews render whole frames;
    // the nudge below keeps the full width, so the box stays framed at fit.
    assert!(!rt.state.zoom.is_zoomed());

    // Dispatch a Final, then nudge the crop handle before it can land. The nudge's
    // preview record is identical (crop is stripped while editing), so dedup must leave
    // the in-flight Final alone instead of bumping its generation and cancelling it.
    let mut final_gen = 0;
    rt.update(|s, _| {
        s.last_preview_render = None;
        s.applied_fit_log.clear();
        s.render(Quality::Final);
        final_gen = s.generation.load(Ordering::SeqCst);
        set_param_value(
            s,
            gid,
            &path,
            ParamValue::Rect(Rect::new(Pt::new(0.0, 0.01), Pt::new(1.0, 1.0))),
            Quality::Interactive,
        );
        assert_eq!(
            s.generation.load(Ordering::SeqCst),
            final_gen,
            "a preview-neutral nudge must not supersede the in-flight Final"
        );
    });
    settle(&mut rt, "final after crop nudge", idle);
    assert!(
        rt.state
            .applied_fit_log
            .iter()
            .any(|&(generation, quality, _)| {
                generation == final_gen && quality == Quality::Final
            }),
        "in-flight Final was cancelled instead of landing: {:?}",
        rt.state.applied_fit_log
    );
    assert_eq!(
        rt.state.fit_preview_rev, rt.state.edit_rev,
        "a deduped nudge must leave the fit layer marked current"
    );
}

#[test]
fn fast_photo_skips_quick_low_res_pass_at_fit_and_zoom() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure added", idle);
    let exp_id = rt.state.selected.expect("exposure selected");

    // 1. Fit: last render well below 100 ms -> skips Quick pass entirely.
    rt.update(|s, _| {
        s.last_fit_final_ms = 20;
        s.applied_fit_log.clear();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.1,
            Quality::Final,
        );
    });
    let expected_gen = rt.state.generation.load(Ordering::SeqCst);
    settle(&mut rt, "fast fit edit", idle);
    assert_eq!(
        rt.state.applied_fit_log,
        vec![(expected_gen, Quality::Final, PREVIEW_LONG_EDGE as u32)],
        "fast fit photo must skip the 400 px quick pass"
    );

    // 2. Zoomed at level 1: last zoomed render <= 100 ms -> skips coarser level 0 pass.
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(s.frame_px);
        s.zoom
            .zoom_at(z100, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    rt.update(|s, _| {
        s.last_zoom_final_ms = 20;
        s.applied_tile_log.clear();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.8,
            Quality::Final,
        );
    });
    settle(&mut rt, "fast zoomed edit", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        !rt.state
            .applied_tile_log
            .iter()
            .any(|&(_, _, _, coarse)| coarse),
        "fast zoomed photo must skip the coarser-level quick pass: {:?}",
        rt.state.applied_tile_log
    );
}

#[test]
fn late_quick_low_res_never_overwrites_final_at_fit_or_zoom() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.selected.expect("exposure selected");

    // 1. Fit: Final lands; inject a late Quality::Quick for the SAME generation and for an
    //    older generation -> neither may overwrite Final.
    rt.update(|s, _| {
        s.last_fit_final_ms = 15;
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            0.9,
            Quality::Final,
        );
    });
    settle(&mut rt, "final landed", idle);
    let current_gen = rt.state.generation.load(Ordering::SeqCst);
    let final_pixels = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    assert_eq!(preview_long_edge(&rt.state), PREVIEW_LONG_EDGE as u32);

    for stale_gen in [current_gen, current_gen.saturating_sub(1)] {
        rt.update(|s, _| {
            let rev = s.edit_rev;
            s.rendered.request((), move |_| {
                Ok(PreviewOut {
                    generation: stale_gen,
                    quality: Quality::Quick,
                    frame_px: (1800, 900),
                    crop_view: None,
                    edit_rev: rev,
                    rec: None,
                    open_gen: 0,
                    binned: false,
                    elapsed_ms: 5,
                    stack_ms: 5,
                    w: 400,
                    h: 200,
                    rgba: [255u8, 0, 0, 255].repeat(400 * 200),
                })
            });
        });
        settle(&mut rt, "late quick drained", |s| !s.rendered.is_pending());
        rt.frame(1.0 / 60.0);
        assert_eq!(
            preview_long_edge(&rt.state),
            PREVIEW_LONG_EDGE as u32,
            "late Quick (gen={stale_gen}) must not replace Final (gen={current_gen})"
        );
        assert_eq!(
            rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap(),
            final_pixels
        );
    }

    // 2. Zoomed: level 1 commits for edit_rev; a late coarse level 0 pass for the same or
    //    older (edit_rev, generation) must never downgrade the displayed target level.
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(s.frame_px);
        s.zoom
            .zoom_at(z100, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed level 1", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let pyramid = tiles::Pyramid::new(rt.state.base_frame_px);
    let visible_uv = rt.state.zoom.visible_uv(aspect);
    let target_lvl = pyramid.target_level(rt.state.zoom.displayed_width_px(aspect));
    assert!(target_lvl >= 1);
    assert_eq!(
        rt.state
            .best_uniform_edited_level(&pyramid, visible_uv, target_lvl),
        Some((target_lvl, rt.state.edit_rev)),
        "target level stays displayed over any coarser level of the same rev"
    );
}

#[test]
fn slow_zoomed_edit_renders_coarser_level_then_target_level_atomically() {
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.selected.expect("exposure selected");
    close_panel(&mut rt);
    rt.frame(1.0 / 60.0);

    // Zoom to 100% (level 1 on 1800×900, where level 0 is 1600×800 and level 1 is 1800×900).
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        let z100 = s.zoom.one_to_one_zoom(s.frame_px);
        s.zoom
            .zoom_at(z100, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.render(Quality::Final);
    });
    settle(&mut rt, "zoomed settled", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let pyramid = tiles::Pyramid::new(rt.state.base_frame_px);
    let target_lvl = pyramid.target_level(rt.state.zoom.displayed_width_px(aspect));
    assert!(
        target_lvl >= 1,
        "must be above level 0 to have a coarser level"
    );

    // 1. Discrete Final edit when last zoomed render was slow (> 100 ms):
    //    must commit coarser level (target_lvl - 1) first, then target_lvl, each atomically.
    rt.update(|s, _| {
        s.last_zoom_final_ms = PROGRESSIVE_THRESHOLD_MS + 150;
        s.applied_tile_log.clear();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.4,
            Quality::Final,
        );
    });
    let edit_rev_final = rt.state.edit_rev;
    settle_checking(
        &mut rt,
        "slow zoomed final edit",
        |s| idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("slow zoomed final frame {frame}"));
        },
    );
    let visible_commits: Vec<(u64, u8, Quality, bool)> = rt
        .state
        .applied_tile_log
        .iter()
        .copied()
        .filter(|&(rev, _, _, _)| rev == edit_rev_final)
        .collect();
    assert!(
        visible_commits.len() >= 2,
        "expected coarse pass then target pass: {visible_commits:?}"
    );
    assert_eq!(
        visible_commits[0],
        (edit_rev_final, target_lvl - 1, Quality::Quick, true),
        "first atomic swap must be the next-coarser pyramid level"
    );
    assert_eq!(
        visible_commits[1],
        (edit_rev_final, target_lvl, Quality::Final, false),
        "second atomic swap must be the target pyramid level"
    );

    // 2. Interactive drag edit while zoomed when slow (> 100 ms) also runs coarser first.
    rt.update(|s, _| {
        s.last_zoom_final_ms = PROGRESSIVE_THRESHOLD_MS + 150;
        s.applied_tile_log.clear();
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            2.1,
            Quality::Interactive,
        );
    });
    let edit_rev_inter = rt.state.edit_rev;
    settle_checking(
        &mut rt,
        "slow zoomed interactive edit",
        |s| !s.tile_worker.is_busy() && s.visible_tiles_fresh(tiles::TileNamespace::Edited),
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("slow zoomed inter frame {frame}"));
        },
    );
    let inter_commits: Vec<(u64, u8, Quality, bool)> = rt
        .state
        .applied_tile_log
        .iter()
        .copied()
        .filter(|&(rev, _, _, _)| rev == edit_rev_inter)
        .collect();
    assert_eq!(
        inter_commits[0],
        (edit_rev_inter, target_lvl - 1, Quality::Quick, true),
        "interactive zoomed edit when slow must also swap coarser level first"
    );
    assert_eq!(
        inter_commits[1],
        (edit_rev_inter, target_lvl, Quality::Interactive, false),
        "then target level"
    );
}

#[test]
fn three_stage_open_order_no_black_frames_and_clean_status() {
    // 3600×2400 Bayer DNG with embedded JPEG preview and Orientation = 6 (Rotate90 -> 2400×3600).
    let bytes = synthetic_dng_with_preview(3600, 2400, 6, true);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "portrait.dng", bytes);

    let mut ever_visible = false;
    settle_checking(
        &mut rt,
        "3-stage open",
        |s| s.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            // No status bar and no spurious toasts during normal 3-stage open.
            assert!(rt.find("status").is_none());
            assert!(rt.state.toast.is_none());
            if rt.state.has_preview {
                ever_visible = true;
            }
            if ever_visible {
                assert_photo_visible_this_frame(rt, &format!("3-stage open frame {frame}"));
                // Orientation 6 must hold at every stage (portrait: h > w).
                let (pw, ph) = rt.state.preview.size();
                assert!(
                    ph > pw,
                    "frame {frame} ({:?}): orientation 6 must be portrait, got {pw}x{ph}",
                    rt.state.open_stage
                );
            }
        },
    );
    assert!(ever_visible);
    assert_eq!(
        rt.state.open_stage_log,
        vec![OpenStage::Embedded, OpenStage::Binned, OpenStage::Full],
        "open must progress Embedded -> Binned -> Full in order"
    );
    assert_eq!(rt.state.frame_px, (2400, 3600));
    assert_eq!(preview_long_edge(&rt.state), PREVIEW_LONG_EDGE as u32);
}

#[test]
fn edits_made_during_stage_2_apply_and_survive_stage_3_swap() {
    let bytes = synthetic_dng_with_preview(3600, 2400, 1, true);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    // Hold Stage 3 deterministically once Stage 2 lands so we can apply edits during Stage 2.
    rt.update(|s, _| s.hold_stage3 = true);
    open_via(&mut rt, "stage2_edit.dng", bytes);
    settle(&mut rt, "stage 2 landed", |s| {
        s.open_stage == OpenStage::Binned
            && !s.rendered.is_pending()
            && s.render_in_flight.is_none()
    });
    let mean_luma = |s: &State| -> f64 {
        s.preview
            .with_rgba(|_, _, b| {
                let sum: u64 = b
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|p| p[0] as u64 + p[1] as u64 + p[2] as u64)
                    .sum();
                sum as f64 / (b.len() as f64 / 4.0 * 3.0)
            })
            .unwrap()
    };
    let stage2_unedited = mean_luma(&rt.state);

    // Edit exposure during Stage 2 (while full proxy has not been built yet).
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        let id = s.selected.unwrap();
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            2.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "stage 2 edit rendered", |s| {
        !s.rendered.is_pending() && s.render_in_flight.is_none()
    });
    assert_eq!(rt.state.open_stage, OpenStage::Binned);
    let stage2_edited = mean_luma(&rt.state);
    assert!(
        stage2_edited > stage2_unedited + 30.0,
        "edit during Stage 2 must apply immediately ({stage2_unedited:.1} -> {stage2_edited:.1})"
    );

    // Now release Stage 3 and verify it swaps in WITH the exposure edit intact.
    rt.update(|s, _| {
        s.hold_stage3 = false;
        s.schedule_full_proxy_upgrade();
    });
    settle_checking(
        &mut rt,
        "stage 3 swap with edit",
        |s| s.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            assert_photo_visible_this_frame(rt, &format!("stage 3 swap frame {frame}"));
        },
    );
    let stage3_edited = mean_luma(&rt.state);
    assert!(
        (stage3_edited - stage2_edited).abs() < 15.0 && stage3_edited > stage2_unedited + 30.0,
        "Stage-2 edit must survive Stage-3 swap: unedited={stage2_unedited:.1}, stage2={stage2_edited:.1}, stage3={stage3_edited:.1}"
    );
    let exp_id = rt.state.selected.unwrap();
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(exp_id)
            .unwrap()
            .params
            .get_at_as::<f32>("tone.exposure"),
        Some(2.0)
    );
}

#[test]
fn raw_without_embedded_preview_and_saved_edits_both_skip_stage_1_cleanly() {
    // 1. DNG with NO embedded preview -> skips Stage 1 cleanly, runs Binned -> Full.
    let bytes_no_prev = synthetic_dng_with_preview(3600, 2400, 1, false);
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "no_preview.dng", bytes_no_prev);
    let mut ever_visible = false;
    settle_checking(
        &mut rt,
        "open without embedded preview",
        |s| s.open_stage == OpenStage::Full && idle(s),
        |rt, frame| {
            if rt.state.has_preview {
                ever_visible = true;
            }
            if ever_visible {
                assert_photo_visible_this_frame(rt, &format!("no-preview frame {frame}"));
            }
        },
    );
    assert_eq!(
        rt.state.open_stage_log,
        vec![OpenStage::Binned, OpenStage::Full],
        "RAW without embedded preview must skip Stage 1 cleanly"
    );

    // 2. DNG WITH an embedded preview, opened with a saved EditRecord that has edits ->
    //    must also skip Stage 1 so unedited JPEG is not flashed over saved edits.
    struct SavedStore(EditRecord);
    impl EditStore for SavedStore {
        fn load(&self, _: &SourceId) -> Result<Option<EditRecord>, IoError> {
            Ok(Some(self.0.clone()))
        }
        fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
            Ok(())
        }
    }
    let bytes_with_prev = synthetic_dng_with_preview(3600, 2400, 1, true);
    let hash = hash_bytes(&bytes_with_prev);
    let src_id = content_key(&bytes_with_prev);
    let eng = rt.state.engine.clone().unwrap();
    let mut saved_rec = EditRecord::new(SourceRef {
        id: src_id,
        content_hash: hash,
    });
    // Include default raw block + one exposure edit.
    let cfa = prism_core::io::Cfa::bayer("RGGB");
    let dm_def = eng.demosaic_tools(&cfa)[0].clone();
    let dm = saved_rec.instance(&dm_def);
    saved_rec.raw = Some(RawBlock {
        demosaic: dm,
        tools: Vec::new(),
    });
    let exp_def = eng
        .registry()
        .tool(&ToolId::new("builtin.basic"))
        .unwrap()
        .clone();
    let exp_inst = saved_rec.instance(&exp_def);
    let exp_id = exp_inst.id;
    saved_rec.stack.push(StackEntry::Tool(exp_inst));
    eng.set_param(
        &mut saved_rec,
        exp_id,
        &ParamPath::parse("tone.exposure"),
        ParamValue::Float(1.5),
    )
    .unwrap();

    rt.update(|s, _| {
        s.open_stage_log.clear();
        s.open_with_store(
            FileHandle::from_bytes("saved_edits.dng", bytes_with_prev),
            Arc::new(SavedStore(saved_rec)),
        );
    });
    settle(&mut rt, "open with saved edits", |s| {
        s.open_stage == OpenStage::Full && idle(s)
    });
    assert!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .raw
            .as_ref()
            .unwrap()
            .tools
            .is_empty(),
        "a saved record keeps its raw block: no default raw tools are added"
    );
    assert_eq!(
        rt.state.open_stage_log,
        vec![OpenStage::Binned, OpenStage::Full],
        "photo with saved edits must skip unedited Stage-1 embedded JPEG"
    );
}

#[test]
fn measure_zoom_and_geometry_latency() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    use rune::TouchPhase;
    use std::time::Instant;

    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();

    // 50 MP synthetic Bayer RAW (8192x6144), matching the phone-sized 390x844 @ 3x viewport.
    let (w, h) = (8192u32, 6144u32);
    let data: Vec<f32> = (0..(w as usize * h as usize))
        .map(|i| {
            let x = i % w as usize;
            let y = i / w as usize;
            0.05 + 0.7 * ((x as f32 / w as f32) * 0.6 + (y as f32 / h as f32) * 0.4)
        })
        .collect();
    let src = SourceImage::new(
        SourceId("bench-50mp-zoom".into()),
        prism_core::util::hash_bytes(b"bench-50mp-zoom-8192x6144"),
        prism_core::Size::new(w, h),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data,
            wb: [1.0, 1.0, 1.0],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
        }),
    );
    let rec = eng.add_source(src).unwrap();
    rt.update(|s, _| {
        s.rec = Some(rec);
        s.name = "bench_50mp.dng".into();
        s.edit_rev += 1;
        s.render(Quality::Final);
    });
    settle(&mut rt, "50mp initial fit", |s| s.has_preview && idle(s));
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");

    let stats_ms = |mut v: Vec<f64>| -> (f64, f64, f64) {
        v.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let mean = v.iter().sum::<f64>() / v.len().max(1) as f64;
        let p95 = v[((v.len() as f64 * 0.95) as usize).min(v.len().saturating_sub(1))];
        let max = *v.last().unwrap_or(&0.0);
        (mean, p95, max)
    };

    // 1. Pinch fit -> ~400% (30 move ticks).
    let mut t = 1.0f64;
    let gen0 = rt.state.generation.load(Ordering::SeqCst);
    let mut pinch1_event = Vec::new();
    let mut pinch1_frame = Vec::new();
    rt.touch(1, TouchPhase::Started, px - 20.0, py, t);
    rt.touch(2, TouchPhase::Started, px + 20.0, py, t + 0.004);
    for i in 1..=30 {
        t += 1.0 / 60.0;
        let spread = 20.0 * (25.0f32).powf(i as f32 / 30.0);
        let t0 = Instant::now();
        rt.touch(1, TouchPhase::Moved, px - spread, py, t);
        rt.touch(2, TouchPhase::Moved, px + spread, py, t + 0.001);
        pinch1_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pinch1_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pinch1 = rt.state.generation.load(Ordering::SeqCst) - gen0;
    let end_t0 = Instant::now();
    rt.touch(2, TouchPhase::Ended, px + 500.0, py, t + 0.01);
    rt.touch(1, TouchPhase::Ended, px - 500.0, py, t + 0.012);
    settle(&mut rt, "sharp tiles at ~400%", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp1_ms = end_t0.elapsed().as_secs_f64() * 1000.0;
    let pct1 = rt.state.zoom.display_percent(rt.state.frame_px);
    settle(&mut rt, "margin idle after pinch1", idle);

    // 2. Pan at ~400% (24 move ticks).
    let mut pan1_event = Vec::new();
    let mut pan1_frame = Vec::new();
    let gen_pan0 = rt.state.generation.load(Ordering::SeqCst);
    rt.pointer_down(px, py);
    for i in 1..=24 {
        let t0 = Instant::now();
        rt.pointer_move(px + i as f32 * 5.0, py + i as f32 * 2.5);
        pan1_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pan1_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pan1 = rt.state.generation.load(Ordering::SeqCst) - gen_pan0;
    let pan_end_t0 = Instant::now();
    rt.pointer_up(px + 120.0, py + 60.0);
    settle(&mut rt, "sharp tiles after pan1", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp_pan1_ms = pan_end_t0.elapsed().as_secs_f64() * 1000.0;
    settle(&mut rt, "margin idle after pan1", idle);

    // 3. Pinch ~400% -> 3200% (24 move ticks) + pan at 3200% (pixel grid active!).
    let mut pinch2_event = Vec::new();
    let mut pinch2_frame = Vec::new();
    let gen_p2 = rt.state.generation.load(Ordering::SeqCst);
    t += 0.5;
    rt.touch(3, TouchPhase::Started, px - 25.0, py, t);
    rt.touch(4, TouchPhase::Started, px + 25.0, py, t + 0.004);
    for i in 1..=24 {
        t += 1.0 / 60.0;
        let spread = 25.0 * (12.0f32).powf(i as f32 / 24.0);
        let t0 = Instant::now();
        rt.touch(3, TouchPhase::Moved, px - spread, py, t);
        rt.touch(4, TouchPhase::Moved, px + spread, py, t + 0.001);
        pinch2_event.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tf = Instant::now();
        rt.frame(1.0 / 60.0);
        pinch2_frame.push(tf.elapsed().as_secs_f64() * 1000.0);
    }
    let gens_during_pinch2 = rt.state.generation.load(Ordering::SeqCst) - gen_p2;
    let p2_end_t0 = Instant::now();
    rt.touch(4, TouchPhase::Ended, px + 300.0, py, t + 0.01);
    rt.touch(3, TouchPhase::Ended, px - 300.0, py, t + 0.012);
    settle(&mut rt, "sharp tiles at 3200%", |s| {
        s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let sharp2_ms = p2_end_t0.elapsed().as_secs_f64() * 1000.0;
    let pct2 = rt.state.zoom.display_percent(rt.state.frame_px);

    let (e1m, e1p, e1x) = stats_ms(pinch1_event);
    let (f1m, f1p, f1x) = stats_ms(pinch1_frame);
    let (pe1m, pe1p, pe1x) = stats_ms(pan1_event);
    let (pf1m, pf1p, pf1x) = stats_ms(pan1_frame);
    let (e2m, e2p, e2x) = stats_ms(pinch2_event);
    let (f2m, f2p, f2x) = stats_ms(pinch2_frame);
    eprintln!(
        "ZOOM_BENCH_50MP:\n  pinch fit->{pct1}%: event mean={e1m:.2}ms p95={e1p:.2}ms max={e1x:.2}ms | frame mean={f1m:.2}ms p95={f1p:.2}ms max={f1x:.2}ms | gens_mid={gens_during_pinch1} | sharp={sharp1_ms:.1}ms\n  pan @{pct1}%: event mean={pe1m:.2}ms p95={pe1p:.2}ms max={pe1x:.2}ms | frame mean={pf1m:.2}ms p95={pf1p:.2}ms max={pf1x:.2}ms | gens_mid={gens_during_pan1} | sharp={sharp_pan1_ms:.1}ms\n  pinch {pct1}%->{pct2}%: event mean={e2m:.2}ms p95={e2p:.2}ms max={e2x:.2}ms | frame mean={f2m:.2}ms p95={f2p:.2}ms max={f2x:.2}ms | gens_mid={gens_during_pinch2} | sharp={sharp2_ms:.1}ms"
    );

    // 4. Geometry slider latency (at fit, with Basic + Tone Curve + Geometry in stack).
    rt.update(|s, _| s.reset_zoom());
    settle(&mut rt, "back to fit", idle);
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        let bid = s.selected.unwrap();
        set_param(
            s,
            bid,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            0.35,
            Quality::Final,
        );
        set_param(
            s,
            bid,
            &[Seg::Key("presence".into()), Seg::Key("clarity".into())],
            20.0,
            Quality::Final,
        );
        add_tool(s, &ToolId::new("builtin.geometry"));
    });
    settle(&mut rt, "geometry added", idle);
    let gid = rt.state.selected.unwrap();
    let proxies_before_geom = eng.debug_stats().proxy_builds;
    let mut ui_ticks = Vec::new();
    let mut render_latencies = Vec::new();
    let straight_path = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
    for i in 1..=15 {
        let angle = i as f32 * 0.8;
        let t0 = Instant::now();
        rt.update(|s, _| set_param(s, gid, &straight_path, angle, Quality::Interactive));
        rt.frame(1.0 / 60.0);
        ui_ticks.push(t0.elapsed().as_secs_f64() * 1000.0);
        let tr = Instant::now();
        settle(&mut rt, "geom interactive frame", |s| {
            !s.rendered.is_pending()
        });
        render_latencies.push(tr.elapsed().as_secs_f64() * 1000.0);
    }
    let proxies_after_geom = eng.debug_stats().proxy_builds;
    let (um, up, ux) = stats_ms(ui_ticks);
    let (rm, rp, rx) = stats_ms(render_latencies);
    assert_eq!(gens_during_pinch1, 0, "zero mid-pinch renders (fit->400%)");
    assert_eq!(gens_during_pan1, 0, "zero mid-pan renders (@400%)");
    assert_eq!(
        gens_during_pinch2, 0,
        "zero mid-pinch renders (400%->3200%)"
    );
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only self-check warnings: {:?}",
        rt.live_only_warnings()
    );
    eprintln!(
        "GEOM_BENCH_50MP:\n  straighten drag: ui_tick mean={um:.2}ms p95={up:.2}ms max={ux:.2}ms | interactive_render mean={rm:.1}ms p95={rp:.1}ms max={rx:.1}ms | proxy_builds={}\n  live_only_events={} warnings={}",
        proxies_after_geom - proxies_before_geom,
        rt.live_only_events(),
        rt.live_only_warnings().len(),
    );
}

#[test]
fn zoom_animation_double_tap_and_reset_pill_reach_exact_target_without_per_frame_renders() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let prev_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("preview"))
        .expect("preview")
        .rect;
    let px = prev_rect[0] + prev_rect[2] * 0.5;
    let py = prev_rect[1] + prev_rect[3] * 0.5;
    let anchor = [px + 35.0, py - 20.0];
    let anchor_local = [anchor[0] - prev_rect[0], anchor[1] - prev_rect[1]];
    let aspect = rt.state.preview_aspect();
    let expected_100 = rt.state.zoom.one_to_one_zoom(rt.state.frame_px);
    let (expected_z, expected_pan) =
        rt.state
            .zoom
            .compute_zoom_at(expected_100, anchor_local, aspect, rt.state.frame_px);

    // 1. Double-tap from fit -> 100%: animates smoothly over ~220 ms, requests tiles ONCE for
    //    the target view, and issues zero intermediate renders per animation frame.
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "double-tap starts smooth zoom animation"
    );
    let gen_after_start = rt.state.generation.load(Ordering::SeqCst);
    let jobs_after_start = rt.state.tile_worker.jobs_submitted();

    // Mid-animation (~80 ms in): zoom is strictly between 1.0 and target, with zero extra renders.
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_z = rt.state.zoom.zoom;
    assert!(
        mid_z > 1.05 && mid_z < expected_z - 0.05,
        "mid-animation zoom {mid_z} should be smoothly between 1.0 and {expected_z}"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_after_start,
        "no per-frame render requests during zoom-in animation"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs_after_start,
        "tiles scheduled once for target view, never per animation frame"
    );

    // Finish animation and settle sharp tiles.
    settle(&mut rt, "double-tap 100% anim + tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!((rt.state.zoom.zoom - expected_z).abs() < 1e-3);
    assert!((rt.state.zoom.pan[0] - expected_pan[0]).abs() < 1e-2);
    assert!((rt.state.zoom.pan[1] - expected_pan[1]).abs() < 1e-2);

    // 2. Double-tap back to fit animates smoothly to 1.0 and [0, 0].
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.zoom_anim.is_some(), "return to fit animates");
    for _ in 0..5 {
        rt.frame(1.0 / 60.0);
    }
    let mid_back = rt.state.zoom.zoom;
    assert!(
        mid_back > 1.05 && mid_back < expected_z - 0.05,
        "mid-return zoom {mid_back} should smoothly interpolate back to 1.0"
    );
    settle(&mut rt, "double-tap back to fit", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert_eq!(rt.state.zoom.pan, [0.0, 0.0]);

    // 3. Double-tap to 100% again, then tap reset-zoom pill -> animates back to fit the same way.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "re-zoomed to 100%", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let (rx, ry) = rt.find("reset-zoom").expect("reset-zoom pill");
    rt.pointer_down(rx, ry);
    rt.pointer_up(rx, ry);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "reset-zoom pill triggers smooth ease-out animation"
    );
    assert!(
        rt.find("reset-zoom").is_none(),
        "reset-zoom pill hides once animating back to fit"
    );
    settle(&mut rt, "reset-zoom anim done", idle);
    assert!(!rt.state.zoom.is_zoomed());
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn zoom_animation_rebakes_when_the_preview_aspect_changes() {
    let mut rt = big_opened(); // 1800×900, aspect 2:1
    rt.frame(1.0);
    let pr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("preview"))
        .expect("preview")
        .rect;
    let anchor = [pr[0] + pr[2] * 0.5 + 120.0, pr[1] + pr[3] * 0.5 - 80.0];
    for _ in 0..2 {
        rt.pointer_down(anchor[0], anchor[1]);
        rt.pointer_up(anchor[0], anchor[1]);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.zoom_anim.is_some(),
        "double-tap starts the animation"
    );
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    // Rotate the output frame mid-animation: the baked baseline must be re-clamped for the
    // new aspect, and the live transform must use it, or the photo jumps.
    rt.update(|s, _| {
        let (w, h) = s.frame_px;
        s.frame_px = (h, w);
    });
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom_anim.is_some(), "animation is still running");

    let stage = rt.state.zoom.stage_size();
    let aspect = rt.state.preview_aspect();
    let (bz, bp) = rt.state.zoom_baked.get();
    let baked = rt.state.zoom.with_zoom_pan(bz, bp);
    let br = baked.image_rect(stage[0], stage[1], aspect);
    let k = rt.state.zoom_live_scale.get();
    let off = rt.state.zoom_live_offset.get();
    let mapped = [
        stage[0] * 0.5 + (br[0] + br[2] * 0.5 - stage[0] * 0.5) * k + off[0],
        stage[1] * 0.5 + (br[1] + br[3] * 0.5 - stage[1] * 0.5) * k + off[1],
    ];
    let want = rt.state.zoom.clamped_pan(aspect);
    assert!(
        (mapped[0] - (stage[0] * 0.5 + want[0])).abs() < 0.05
            && (mapped[1] - (stage[1] * 0.5 + want[1])).abs() < 0.05,
        "live transform does not match the re-baked baseline: {mapped:?} vs {:?}",
        [stage[0] * 0.5 + want[0], stage[1] * 0.5 + want[1]]
    );
    settle(&mut rt, "aspect-change animation", idle);
}

#[test]
fn double_tap_and_drag_zooms_continuously_and_does_not_conflict_with_other_gestures() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");
    let anchor = [px + 25.0, py - 15.0];

    // 1. Second tap held down + drag down -> zooms in continuously, never triggers Original hold,
    //    never triggers 1-finger pan, and defers tile scheduling until release.
    rt.frame(1.0);
    rt.pointer_down(anchor[0], anchor[1]);
    rt.pointer_up(anchor[0], anchor[1]);
    rt.frame(0.1);
    rt.pointer_down(anchor[0], anchor[1]);
    let gen0 = rt.state.generation.load(Ordering::SeqCst);
    let jobs0 = rt.state.tile_worker.jobs_submitted();
    for step in 1..=10 {
        rt.pointer_move(anchor[0], anchor[1] + step as f32 * 22.0);
        rt.frame(0.05); // 500 ms total > HOLD_ORIGINAL_MS (300 ms)
        assert!(
            !rt.state.holding_original,
            "double-tap-drag must never activate Original hold"
        );
    }
    let zoomed_in = rt.state.zoom.zoom;
    assert!(
        zoomed_in > 2.2,
        "dragging down on second tap zoomed in continuously: {zoomed_in}"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen0,
        "zero mid-gesture renders during double-tap-drag"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs0,
        "zero mid-gesture tile jobs during double-tap-drag"
    );

    // Dragging back up zooms out continuously.
    rt.pointer_move(anchor[0], anchor[1] + 50.0);
    rt.frame(1.0 / 60.0);
    let zoomed_mid = rt.state.zoom.zoom;
    assert!(
        zoomed_mid < zoomed_in && zoomed_mid > 1.05,
        "dragging up zoomed back out smoothly: {zoomed_in} -> {zoomed_mid}"
    );

    // Release ends the gesture and immediately schedules sharp tiles once.
    rt.pointer_up(anchor[0], anchor[1] + 50.0);
    settle(&mut rt, "double-tap-drag sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "release scheduled sharp tiles"
    );
    assert!(
        (rt.state.zoom.zoom - zoomed_mid).abs() < 1e-3,
        "release keeps the exact final zoom level"
    );

    // 2. Does not conflict with plain double-tap: double-tap without drag returns cleanly to fit.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(px, py);
        rt.pointer_up(px, py);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "plain double-tap back to fit", idle);
    assert!(!rt.state.zoom.is_zoomed());

    // 3. Does not conflict with on-canvas crop handle drags or double-tap handle reset.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry opened", idle);
    let gid = rt.state.selected.unwrap();
    let crop_path = [Seg::Key("crop".into()), Seg::Key("rect".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            gid,
            &crop_path,
            ParamValue::Rect(Rect::new(Pt::new(0.2, 0.2), Pt::new(0.8, 0.8))),
            Quality::Final,
        )
    });
    settle(&mut rt, "custom crop set", idle);
    let ov_rect = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(&format!("on-canvas-{}", gid.0)))
        .unwrap()
        .rect;
    let img = rt
        .state
        .zoom
        .image_rect(ov_rect[2], ov_rect[3], rt.state.preview_aspect());
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.as_ref().unwrap();
    let ctx = eng.tool_ctx(rec, gid).unwrap();
    let eff = match current_value(&rt.state, gid, &crop_path) {
        Some(ParamValue::Rect(r)) => *r,
        _ => unreachable!(),
    };
    let tl = widgets::image_to_local(eff.min, ctx.frame, img);
    let hx = ov_rect[0] + tl[0];
    let hy = ov_rect[1] + tl[1];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(hx, hy);
        rt.pointer_up(hx, hy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "handle double-tap", idle);
    assert!(
        rt.state.zoom_anim.is_none(),
        "double-tapping a crop handle must not trigger photo zoom"
    );
    assert_framed(&rt, gid, "the crop view stays framed on its box");
    assert_eq!(
        current_value(&rt.state, gid, &crop_path),
        Some(&ParamValue::Rect(eff)),
        "a double-tap on a handle does not reset the crop"
    );
}

#[test]
fn zoom_pinch_and_pan_coalesce_with_zero_mid_gesture_engine_renders_or_tile_scheduling() {
    use rune::TouchPhase;
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");

    // 1. Multi-step two-finger pinch from fit -> ~400%: ZERO engine/tile scheduling during move.
    let gen0 = rt.state.generation.load(Ordering::SeqCst);
    let jobs0 = rt.state.tile_worker.jobs_submitted();
    let live_before = rt.live_only_events();
    let mut t = 1.0f64;
    rt.touch(1, TouchPhase::Started, px - 25.0, py, t);
    rt.touch(2, TouchPhase::Started, px + 25.0, py, t + 0.004);
    for i in 1..=20 {
        t += 1.0 / 60.0;
        let spread = 25.0 * (6.0f32).powf(i as f32 / 20.0);
        rt.touch(1, TouchPhase::Moved, px - spread, py, t);
        rt.touch(2, TouchPhase::Moved, px + spread, py, t + 0.001);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen0,
        "pinch move events must not trigger engine renders"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs0,
        "pinch move events must not schedule tile jobs"
    );
    assert!(
        rt.live_only_events() > live_before + 10,
        "pinch moves must run on the GPU live-only fast path"
    );
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings during pinch: {:?}",
        rt.live_only_warnings()
    );
    // Gesture end schedules sharp tiles immediately.
    rt.touch(2, TouchPhase::Ended, px + 150.0, py, t + 0.01);
    rt.touch(1, TouchPhase::Ended, px - 150.0, py, t + 0.012);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "pinch end immediately schedules sharp tiles"
    );
    settle(&mut rt, "sharp tiles after pinch", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // 2. Multi-step one-finger pan: ZERO engine/tile scheduling during move, immediate on release.
    rt.frame(1.0);
    rt.pointer_down(px, py);
    rt.frame(1.0 / 60.0);
    // Record counters after pointer_down has been processed (which may speculatively queue Original).
    let gen_pan = rt.state.generation.load(Ordering::SeqCst);
    let jobs_pan = rt.state.tile_worker.jobs_submitted();
    let live_pan = rt.live_only_events();
    for i in 1..=15 {
        rt.pointer_move(px + i as f32 * 6.0, py + i as f32 * 3.0);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_pan,
        "pan move events must not trigger engine renders"
    );
    assert_eq!(
        rt.state.tile_worker.jobs_submitted(),
        jobs_pan,
        "pan move events must not schedule tile jobs"
    );
    assert!(
        rt.live_only_events() > live_pan + 10,
        "pan moves must run on the GPU live-only fast path"
    );
    rt.pointer_up(px + 90.0, py + 45.0);
    settle(&mut rt, "sharp tiles after pan", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    assert!(
        rt.live_only_warnings().is_empty(),
        "live_only warnings after pan: {:?}",
        rt.live_only_warnings()
    );
}

#[test]
fn unphased_ctrl_wheel_and_notched_wheel_zoom_end_and_schedule_sharp_tiles() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let (px, py) = rt.find("preview").expect("preview");
    let at = [px + 60.0, py + 40.0];

    // Ctrl+wheel arrives as unphased `Moved` ticks and never sends `Ended`.
    let jobs0 = rt.state.tile_worker.jobs_submitted();
    rt.magnify_event(MagnifyEvent::new(0.5).at(at[0], at[1]).wheel(true));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.zoom.is_zoomed(), "ctrl+wheel zoomed in");
    assert!(
        !rt.state.zoom_gesture_active,
        "ctrl+wheel must not leave an open-ended zoom gesture"
    );
    assert!(
        rt.state.tile_worker.jobs_submitted() > jobs0,
        "ctrl+wheel zoom schedules sharp tiles immediately"
    );
    settle(&mut rt, "sharp tiles after ctrl+wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });

    // A notched wheel pan while zoomed is also unphased (no `Ended`).
    let gen1 = rt.state.generation.load(Ordering::SeqCst);
    let pan_before = rt.state.zoom.pan;
    rt.wheel_event(
        WheelEvent::new(240.0, 120.0)
            .at(at[0], at[1])
            .notch(true)
            .phase(GesturePhase::Moved),
    );
    rt.frame(1.0 / 60.0);
    assert!(
        !rt.state.zoom_gesture_active,
        "notched wheel must not leave an open-ended zoom gesture"
    );
    assert_ne!(
        rt.state.zoom.pan, pan_before,
        "notched wheel panned the view"
    );
    assert!(
        rt.state.generation.load(Ordering::SeqCst) > gen1,
        "notched wheel pan reaches the tile scheduler"
    );
    settle(&mut rt, "sharp tiles after notched wheel", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
}

#[test]
fn thumb_handle_and_puck_only_double_tap_reset_for_slider_range_and_wheel() {
    use ParamValue as V;
    let id = InstanceId(1);
    let key = |k: &str| Seg::Key(k.into());
    let range = |lo, hi, feather| V::Range(RangeVal { lo, hi, feather });
    let wheel = |hue, sat, lum| V::Wheel(WheelVal { hue, sat, lum });

    let mut rec = record_with(id, "test.every_kind");
    rec.find_mut(id).unwrap().params = Params::default()
        .with("float", V::Float(4.0)) // default 2.5, range -10..10
        .with("range", range(0.35, 0.65, 0.1)) // default 0.2..0.8
        .with("wheel", wheel(45.0, 0.75, 0.0)) // default 120, 0.4, -0.2
        .with("point", V::Point(Pt::new(50.0, 50.0)))
        .with(
            "rect",
            V::Rect(Rect::new(Pt::new(10.0, 10.0), Pt::new(40.0, 40.0))),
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

    let elem_rect = |rt: &Runtime<State>, k: &str| -> [f32; 4] {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k))
            .unwrap()
            .rect
    };

    // 1. Scalar slider: off-thumb double-tap = two step-taps (no reset); on-thumb = reset.
    let fp = [key("float")];
    let fk = param_key(id, &fp);
    let fr = elem_rect(&rt, &fk);
    let fcy = fr[1] + fr[3] * 0.5;
    // 1a. A first tap just outside the thumb steps the value and moves the thumb under
    // the same pointer x; the quick second tap must step again, not reset.
    let travel = fr[2] - widgets::SLIDER_KNOB_D;
    let old_thumb = fr[0] + 0.7 * travel + widgets::SLIDER_KNOB_D * 0.5;
    let near_x = old_thumb + widgets::SLIDER_THUMB_HIT_R + 1.0;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(near_x, fcy);
        rt.pointer_up(near_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    let after_near = current_scalar(&rt.state, id, &fp).unwrap();
    assert!(
        (after_near - 4.2).abs() < 1e-3,
        "a near-thumb double-tap stepped once and must not reset after the thumb moves: {after_near}"
    );
    rt.update(|s, _| {
        s.rec
            .as_mut()
            .unwrap()
            .find_mut(id)
            .unwrap()
            .params
            .set("float", 4.0f32)
    });
    rt.frame(0.0);
    // Value 4.0 -> thumb at t = 0.7; tap far left at t = 0.15 -> steps down twice by 0.2.
    let off_x = fr[0] + fr[2] * 0.15;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_x, fcy);
        rt.pointer_up(off_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    let after_off = current_scalar(&rt.state, id, &fp).unwrap();
    assert!(
        (after_off - 3.6).abs() < 1e-3,
        "off-thumb double-tap steps twice instead of resetting: {after_off}"
    );
    let thumb_x = fr[0] + ((after_off + 10.0) / 20.0) * fr[2];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(thumb_x, fcy);
        rt.pointer_up(thumb_x, fcy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_scalar(&rt.state, id, &fp),
        Some(2.5),
        "on-thumb double-tap resets slider to default"
    );

    // 2. Range bar: off-handle double-tap steps instead of resetting; on-handle resets.
    let rp = [key("range")];
    let rk = format!("{}-bar", param_key(id, &rp));
    let rr = elem_rect(&rt, &rk);
    let rcy = rr[1] + rr[3] * 0.5;
    let span = rr[2] - 32.0;
    // Tap far left (0.05) away from lo handle (0.35): steps lo down twice without resetting.
    let off_rx = rr[0] + 16.0 + 0.05 * span;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_rx, rcy);
        rt.pointer_up(off_rx, rcy);
        rt.frame(1.0 / 60.0);
    }
    let cur_lo = match current_value(&rt.state, id, &rp) {
        Some(V::Range(r)) => r.lo,
        other => panic!("expected range, got {other:?}"),
    };
    assert!(
        (cur_lo - 0.33).abs() < 1e-3,
        "off-handle double-tap stepped range lo twice (0.01 each) instead of resetting: {cur_lo}"
    );
    // Double-tap on the hi handle (0.65): resets range to schema default (0.2..0.8).
    let hi_x = rr[0] + 16.0 + 0.65 * span;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(hi_x, rcy);
        rt.pointer_up(hi_x, rcy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &rp),
        Some(&range(0.2, 0.8, 0.1)),
        "on-handle double-tap resets range bar to default"
    );

    // 3. Color wheel: off-puck double-tap leaves wheel unchanged; on-puck resets.
    let wp = [key("wheel")];
    let wk = format!("{}-disc", param_key(id, &wp));
    let wr = elem_rect(&rt, &wk);
    let radius = wr[2].min(wr[3]) * 0.5;
    let cx = wr[0] + wr[2] * 0.5;
    let cy = wr[1] + wr[3] * 0.5;
    let angle = 45.0f32.to_radians();
    let puck_x = cx + angle.cos() * 0.75 * radius;
    let puck_y = cy - angle.sin() * 0.75 * radius;
    // Opposite side of the wheel from the puck (far outside 24 dp puck hit radius).
    let off_wx = cx - angle.cos() * 0.6 * radius;
    let off_wy = cy + angle.sin() * 0.6 * radius;
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(off_wx, off_wy);
        rt.pointer_up(off_wx, off_wy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &wp),
        Some(&wheel(45.0, 0.75, 0.0)),
        "off-puck double-tap must not reset wheel"
    );
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(puck_x, puck_y);
        rt.pointer_up(puck_x, puck_y);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        current_value(&rt.state, id, &wp),
        Some(&wheel(120.0, 0.4, -0.2)),
        "on-puck double-tap resets wheel to schema default"
    );
}

#[test]
fn curve_drag_off_clamps_wraps_periodic_and_deletes_only_interior_points_on_double_tap() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.selected.unwrap();

    // 1. Standard curve (`master`): add an interior point, then drag it far off-graph -> clamps,
    //    NEVER deletes the point!
    let master_path = [Seg::Key("master".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.5), Pt::new(1.0, 1.0)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "master interior point", idle);
    let gk = format!("{}-graph", param_key(id, &master_path));
    reveal_in_panel(&mut rt, &gk);
    let gr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(gk.as_str()))
        .unwrap()
        .rect;
    let mid_x = gr[0] + 0.5 * gr[2];
    let mid_y = gr[1] + 0.5 * gr[3];
    rt.frame(1.0);
    rt.pointer_down(mid_x, mid_y);
    // Drag way above the top and past the right edge of the graph.
    rt.pointer_move(gr[0] + gr[2] + 120.0, gr[1] - 120.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(gr[0] + gr[2] + 120.0, gr[1] - 120.0);
    settle(&mut rt, "clamped off-graph drag", idle);
    let c = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        other => panic!("expected curve, got {other:?}"),
    };
    assert_eq!(
        c.points.len(),
        3,
        "dragging a curve point off-graph must clamp and NEVER delete it: {:?}",
        c.points
    );
    assert!(
        c.points
            .iter()
            .all(|p| (0.0..=1.0).contains(&p.x) && (0.0..=1.0).contains(&p.y)),
        "all dragged points stay clamped in [0, 1]: {:?}",
        c.points
    );

    // 2. Double-tap on endpoints NEVER deletes them; double-tap on an interior point deletes ONLY it.
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &master_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.65), Pt::new(1.0, 1.0)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "3-point curve", idle);
    // Double-tap left endpoint (0, 0) -> bottom-left of graph.
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(gr[0] + 2.0, gr[1] + gr[3] - 2.0);
        rt.pointer_up(gr[0] + 2.0, gr[1] + gr[3] - 2.0);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "endpoint double-tap", idle);
    let after_ep = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        after_ep.points.len(),
        3,
        "double-tapping an endpoint must never delete it"
    );
    // Double-tap the interior point (0.5, 0.65) -> deletes ONLY that point.
    let ix = gr[0] + 0.5 * gr[2];
    let iy = gr[1] + (1.0 - 0.65) * gr[3];
    rt.frame(1.0);
    for _ in 0..2 {
        rt.pointer_down(ix, iy);
        rt.pointer_up(ix, iy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "interior point deleted", idle);
    let after_del = match current_value(&rt.state, id, &master_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        after_del.points.len(),
        2,
        "double-tapping an interior point deletes only that point: {:?}",
        after_del.points
    );

    // 3. Periodic hue curve (`hue_hue`): dragging past X > 1 wraps X into [0, 1) and never deletes.
    rt.update(|s, _| s.select_curve(id, "", 6)); // hue_hue
    rt.frame(0.0);
    let hh_path = [Seg::Key("hue_hue".into())];
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.1, 0.5), Pt::new(0.85, 0.5)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "periodic hue_hue points", idle);
    let hgk = format!("{}-graph", param_key(id, &hh_path));
    let hgr = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(hgk.as_str()))
        .unwrap()
        .rect;
    let pad = 14.0;
    let inner_w = hgr[2] - pad * 2.0;
    let px_start = hgr[0] + pad + 0.85 * inner_w;
    let py_start = hgr[1] + hgr[3] * 0.5;
    rt.frame(1.0);
    rt.pointer_down(px_start, py_start);
    // Drag right by 0.30 of inner graph width -> 0.85 + 0.30 = 1.15 -> wraps to ~0.15!
    rt.pointer_move(px_start + 0.30 * inner_w, py_start - 20.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(px_start + 0.30 * inner_w, py_start - 20.0);
    settle(&mut rt, "periodic wrap drag", idle);
    let hc = match current_value(&rt.state, id, &hh_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(
        hc.points.len(),
        2,
        "periodic wrap drag keeps point count intact: {:?}",
        hc.points
    );
    assert!(
        hc.points.iter().any(|p| (p.x - 0.15).abs() < 0.05),
        "dragging past right edge wrapped X around to ~0.15: {:?}",
        hc.points
    );

    // 4. A vertical drag on the right-seam handle keeps it at x = 1.0 instead of folding it
    // onto the left seam twin at x = 0.0 (which made the right handle vanish).
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &hh_path,
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.5), Pt::new(1.0, 0.5)],
            }),
            Quality::Final,
        )
    });
    settle(&mut rt, "periodic seam points", idle);
    rt.frame(0.0);
    let seam_x = hgr[0] + hgr[2] - pad;
    let seam_y = hgr[1] + hgr[3] * 0.5;
    rt.pointer_down(seam_x, seam_y);
    rt.pointer_move(seam_x, seam_y - 40.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(seam_x, seam_y - 40.0);
    settle(&mut rt, "right seam vertical drag", idle);
    let seam = match current_value(&rt.state, id, &hh_path) {
        Some(ParamValue::Curve(c)) => c.clone(),
        _ => unreachable!(),
    };
    assert_eq!(seam.points.len(), 2, "{:?}", seam.points);
    let left = seam
        .points
        .iter()
        .find(|p| p.x.abs() < 1e-3)
        .unwrap_or_else(|| panic!("left seam handle lost: {:?}", seam.points));
    let right = seam
        .points
        .iter()
        .find(|p| (p.x - 1.0).abs() < 1e-3)
        .unwrap_or_else(|| panic!("right seam handle folded to x = 0: {:?}", seam.points));
    assert!(
        (left.y - right.y).abs() < 1e-4,
        "seam twins must keep the same Y: {:?}",
        seam.points
    );
    assert!(
        right.y > 0.5,
        "vertical drag raised the seam: {:?}",
        seam.points
    );
}

#[test]
fn curves_panel_renders_schema_tabs_hue_strip_and_remembers_selection() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "tone_curve added", idle);
    let id = rt.state.selected.unwrap();
    rt.frame(0.0);

    // All 9 curves in `builtin.tone_curve` appear as schema-driven tabs, with ONLY 1 graph mounted.
    for i in 0..9 {
        assert!(
            rt.find(&widgets::curve_tab_key(id, &[], i)).is_some(),
            "curve tab {i} visible"
        );
    }
    let graphs_at_start = rt
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.ends_with("-graph")))
        .count();
    assert_eq!(graphs_at_start, 1, "only one curve editor shown at a time");

    // Tapping a visible tab (`red`, index 1) switches to Red curve.
    tap(&mut rt, &widgets::curve_tab_key(id, &[], 1));
    rt.frame(0.0);
    let red_path = [Seg::Key("red".into())];
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &red_path)))
            .is_some(),
        "Red graph shown after tapping R tab"
    );

    // Select a periodic hue curve (`hue_sat`, index 7): mounts OKLCH hue strip underneath.
    rt.update(|s, _| s.select_curve(id, "", 7));
    rt.frame(0.0);
    let hs_path = [Seg::Key("hue_sat".into())];
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &hs_path)))
            .is_some(),
        "Hue vs Sat graph shown"
    );
    assert!(
        rt.find(&format!("{}-hue-strip", param_key(id, &hs_path)))
            .is_some(),
        "periodic hue curve draws hue gradient strip underneath"
    );

    // Close and reopen the panel -> remembers Hue vs Sat selection per instance.
    close_panel(&mut rt);
    rt.frame(0.0);
    // Its cell is past the right edge: scroll the tool row to its end first.
    let (tx, ty) = rt.find("tools").expect("tool row");
    rt.wheel_xy(tx, ty, -1000.0, 0.0);
    rt.frame(1.0);
    tap(&mut rt, "tool-builtin.tone_curve");
    rt.frame(0.0);
    assert!(
        rt.find(&format!("{}-graph", param_key(id, &hs_path)))
            .is_some(),
        "curve tab selection remembered per instance"
    );

    // Schema-driven check: a synthetic tool with 3 curves automatically renders 3 tabs.
    let spec_curve = |k: &str, periodic: bool| ParamSpec {
        key: k.into(),
        label: k.into(),
        kind: ParamKind::Curve {
            default: Curve::identity(),
            periodic,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.custom_curves",
        vec![
            spec_curve("alpha", false),
            spec_curve("beta", false),
            spec_curve("gamma_hue", true),
        ],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let rec = record_with(cid, "test.custom_curves");
    let app_spec = AppSpec {
        init: State::new,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);
    for i in 0..3 {
        assert!(crt.find(&widgets::curve_tab_key(cid, &[], i)).is_some());
    }
    assert!(crt.find(&widgets::curve_tab_key(cid, &[], 3)).is_none());
}

#[test]
fn hsl_panel_renders_color_swatches_gradient_sliders_and_remembers_band_selection() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.hsl")));
    settle(&mut rt, "hsl added", idle);
    let id = rt.state.selected.unwrap();
    rt.frame(0.0);

    let parent = [Seg::Key("bands".into())];
    // 8 round colour swatch buttons (Red..Magenta) and one band's 3 sliders shown at a time.
    for i in 0..8 {
        assert!(
            rt.find(&widgets::band_swatch_key(id, &parent, i)).is_some(),
            "HSL swatch {i} visible"
        );
    }
    let band_name_key = format!("band-name-{}-bands", id.0);
    let name_text = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(band_name_key.as_str()))
            .and_then(|e| e.text)
    };
    assert_eq!(name_text(&rt).as_deref(), Some("Red"));
    for f in ["hue", "sat", "lum"] {
        let p = [Seg::Key("bands".into()), Seg::Index(0), Seg::Key(f.into())];
        assert!(
            rt.find(&param_key(id, &p)).is_some(),
            "Red {f} slider visible"
        );
    }
    let green_hue = [
        Seg::Key("bands".into()),
        Seg::Index(3),
        Seg::Key("hue".into()),
    ];
    assert!(
        rt.find(&param_key(id, &green_hue)).is_none(),
        "only selected band's sliders are mounted"
    );

    // Select Green swatch (index 3): switches header to "Green", shows Green's Hue/Sat/Lum,
    // and edits Green's Hue cleanly.
    tap(&mut rt, &widgets::band_swatch_key(id, &parent, 3));
    rt.frame(0.0);
    assert_eq!(name_text(&rt).as_deref(), Some("Green"));
    assert!(rt.find(&param_key(id, &green_hue)).is_some());
    rt.update(|s, _| set_param(s, id, &green_hue, 12.0, Quality::Final));
    settle(&mut rt, "hsl green hue edit", idle);
    assert_eq!(current_scalar(&rt.state, id, &green_hue), Some(12.0));

    // Close and reopen HSL -> remembers Green selection per instance.
    close_panel(&mut rt);
    rt.frame(0.0);
    tap(&mut rt, "tool-builtin.hsl");
    rt.frame(0.0);
    assert_eq!(
        name_text(&rt).as_deref(),
        Some("Green"),
        "HSL band selection remembered per instance"
    );

    // Schema-driven check: synthetic List<Struct> with 3 bands automatically renders 3 swatches.
    let f = |k: &str, l: &str| ParamSpec {
        key: k.into(),
        label: l.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -100.0,
            max: 100.0,
            soft: None,
            unit: Unit::None,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.custom_bands",
        vec![ParamSpec {
            key: "tones".into(),
            label: "Tones".into(),
            kind: ParamKind::List {
                item: Box::new(ParamKind::Struct {
                    fields: vec![
                        f("hue", "Hue"),
                        f("sat", "Saturation"),
                        f("lum", "Luminance"),
                    ],
                }),
                default_len: 3,
            },
            group: None,
            hidden: false,
            gesture: true,
        }],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(10);
    let rec = record_with(cid, "test.custom_bands");
    let app_spec = AppSpec {
        init: State::new,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(10), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..app()
    };
    let mut brt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    brt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    brt.frame(0.0);
    let bp = [Seg::Key("tones".into())];
    for i in 0..3 {
        assert!(brt.find(&widgets::band_swatch_key(cid, &bp, i)).is_some());
    }
    assert!(brt.find(&widgets::band_swatch_key(cid, &bp, 3)).is_none());
}

#[test]
fn curve_modified_dot_pins_to_each_tabs_top_right() {
    let spec_curve = |k: &str, label: &str| ParamSpec {
        key: k.into(),
        label: label.into(),
        kind: ParamKind::Curve {
            default: Curve::identity(),
            periodic: false,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool(
        "test.wide_curve_tabs",
        vec![spec_curve("long", "WWWWW"), spec_curve("short", "RGB")],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let mut rec = record_with(cid, "test.wide_curve_tabs");
    rec.find_mut(cid).unwrap().params = Params::default()
        .with(
            "long",
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.1), Pt::new(1.0, 0.9)],
            }),
        )
        .with("short", ParamValue::Curve(Curve::identity()));
    let app_spec = AppSpec {
        init: State::new,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);
    let rect_of = |k: String| {
        crt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(k.as_str()))
            .unwrap_or_else(|| panic!("no element {k}"))
            .rect
    };
    let tab = rect_of(widgets::curve_tab_key(cid, &[], 0));
    let dot = rect_of(widgets::curve_modified_key(cid, &[], 0));
    assert!(tab[2] > 48.5, "wide label must grow the tab: {tab:?}");
    assert!(
        (dot[0] - (tab[0] + tab[2] - 10.0)).abs() < 1.0 && (dot[1] - (tab[1] + 5.0)).abs() < 1.0,
        "modified dot must sit 5 pt from the tab's top-right, not at a fixed x: dot {dot:?} tab {tab:?}"
    );
    assert!(
        crt.find(&widgets::curve_modified_key(cid, &[], 1))
            .is_none(),
        "only modified tabs carry a dot"
    );
}

#[test]
fn non_float_list_structs_fall_back_to_the_generic_editor() {
    let float = ParamSpec {
        key: "hue".into(),
        label: "Hue".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -1.0,
            max: 1.0,
            soft: None,
            unit: Unit::None,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let boolean = ParamSpec {
        key: "enabled".into(),
        label: "Enabled".into(),
        kind: ParamKind::Bool { default: true },
        group: None,
        hidden: false,
        gesture: true,
    };
    let list = ParamSpec {
        key: "items".into(),
        label: "Bands".into(),
        kind: ParamKind::List {
            item: Box::new(ParamKind::Struct {
                fields: vec![float, boolean],
            }),
            default_len: 2,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let custom = test_tool("test.mixed_bands", vec![list]);
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(9);
    let mut rec = record_with(cid, "test.mixed_bands");
    let item = |hue: f32, enabled: bool| {
        ParamValue::Struct(std::collections::BTreeMap::from([
            ("hue".to_string(), ParamValue::Float(hue)),
            ("enabled".to_string(), ParamValue::Bool(enabled)),
        ]))
    };
    rec.find_mut(cid).unwrap().params = Params::default().with(
        "items",
        ParamValue::List(vec![item(0.1, true), item(0.2, false)]),
    );

    let app_spec = AppSpec {
        init: State::new,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(9), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..app()
    };
    let mut crt = App::new(app_spec).headless_runtime((390.0, 900.0), Env::new(true, 1.0));
    crt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    crt.frame(0.0);

    // Not the HSL colour-band UI (a bool field would silently disappear there).
    assert!(
        crt.find(&widgets::band_swatch_key(
            cid,
            &[Seg::Key("items".into())],
            0
        ))
        .is_none(),
        "non-float list struct must not use colour-band swatches"
    );
    // The generic editor renders every field of every item.
    for i in 0..2 {
        for (field, key) in [("hue", "hue"), ("enabled", "enabled")] {
            let p = [
                Seg::Key("items".into()),
                Seg::Index(i),
                Seg::Key(key.into()),
            ];
            assert!(
                crt.find(&param_key(cid, &p)).is_some(),
                "generic editor is missing item {i} field {field}"
            );
        }
    }
}

#[test]
fn channel_mixer_double_tap_resets_only_that_cell_even_with_finger_offset() {
    use prism_core::geom::Mat3;

    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(&mut rt, "channel mixer added", idle);
    let id = rt.state.selected.expect("channel mixer selected");
    let mat_path = [Seg::Key("matrix".into())];
    let modified = Mat3([[1.4, 0.2, 0.0], [0.0, 0.6, 0.0], [0.0, 0.0, 1.0]]);
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &mat_path,
            ParamValue::Matrix3(modified),
            Quality::Final,
        );
    });
    settle(&mut rt, "matrix edited", idle);
    rt.frame(1.0);

    // Double-tap cell [1][1] (comp 4) with 18 pt finger offset (> 4 pt CLICK_SLOP):
    // must reset ONLY [1][1] to 1.0 while keeping [0][0] == 1.4 and [0][1] == 0.2.
    let cell4_key = format!("{}-4", param_key(id, &mat_path));
    let (cx, cy) = rt.find(&cell4_key).expect("matrix cell 4");
    rt.pointer_down(cx - 9.0, cy - 4.0);
    rt.pointer_up(cx - 9.0, cy - 4.0);
    rt.frame(0.12);
    rt.pointer_down(cx + 9.0, cy + 4.0);
    rt.pointer_up(cx + 9.0, cy + 4.0);
    settle(&mut rt, "cell 4 double-tap reset", idle);

    let after = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => *m,
        other => panic!("expected Matrix3, got {other:?}"),
    };
    assert!(
        (after.0[1][1] - 1.0).abs() < 1e-4,
        "double-tapped cell [1][1] must reset to schema default 1.0, got {}",
        after.0[1][1]
    );
    assert!(
        (after.0[0][0] - 1.4).abs() < 1e-4 && (after.0[0][1] - 0.2).abs() < 1e-4,
        "other cells must stay untouched: {after:?}"
    );

    // Dragging cell [0][0] followed immediately by a single tap must NOT reset it.
    let cell0_key = format!("{}-0", param_key(id, &mat_path));
    let (c0x, c0y) = rt.find(&cell0_key).expect("matrix cell 0");
    rt.frame(1.0);
    rt.pointer_down(c0x, c0y);
    rt.pointer_move(c0x + 25.0, c0y);
    rt.pointer_up(c0x + 25.0, c0y);
    settle(&mut rt, "cell 0 dragged", idle);
    let dragged_val = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => m.0[0][0],
        _ => panic!("expected Matrix3"),
    };
    // 0.01 a point, all 25 since the press.
    assert!(
        (dragged_val - 1.65).abs() < 0.05,
        "dragged cell 0: {dragged_val}"
    );

    rt.frame(0.1);
    rt.pointer_down(c0x, c0y);
    rt.pointer_up(c0x, c0y);
    settle(&mut rt, "single tap after drag", idle);
    let after_tap = match current_value(&rt.state, id, &mat_path) {
        Some(ParamValue::Matrix3(m)) => m.0[0][0],
        _ => panic!("expected Matrix3"),
    };
    assert!(
        (after_tap - dragged_val).abs() < 1e-4,
        "single tap after a drag must not reset the cell"
    );
}

/// The ids of the stack's top-level `tool` instances, bottom to top.
fn tool_ids(s: &State, tool: &str) -> Vec<InstanceId> {
    tool_instances(&s.rec.as_ref().unwrap().stack, &ToolId::new(tool))
        .into_iter()
        .map(|(_, i)| i.id)
        .collect()
}

#[test]
fn plus_commits_a_new_instance_and_the_dropdown_switches_instances() {
    let mut rt = opened();
    let basic = ToolId::new("builtin.basic");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];

    // Add Basic #1 and edit it. Even a single instance shows the dropdown (for Delete).
    rt.update(|s, _| add_tool(s, &basic));
    settle(&mut rt, "basic 1 added", idle);
    let id1 = rt.state.selected.expect("basic 1 selected");
    rt.update(|s, _| set_param(s, id1, &exp_path, 1.0, Quality::Final));
    settle(&mut rt, "basic 1 edited", idle);
    rt.frame(0.0);
    assert!(rt.find("instance-dropdown-builtin.basic").is_some());

    // '+' commits a default Basic #2 right away (above #1, per `insert_index`) and opens it.
    tap(&mut rt, &format!("add-instance-{}", id1.0));
    settle(&mut rt, "basic 2 added", idle);
    assert!(
        rt.state.pending.is_none(),
        "'+' does not leave a pending instance"
    );
    let ids = tool_ids(&rt.state, "builtin.basic");
    assert_eq!(ids.len(), 2, "'+' commits the new instance to the stack");
    assert_eq!(ids[0], id1);
    let id2 = ids[1];
    assert_eq!(
        rt.state.selected,
        Some(id2),
        "the new instance is the one being edited"
    );
    assert_eq!(current_scalar(&rt.state, id2, &exp_path), Some(0.0));

    // The dropdown lists both, top of the stack first, and switches on tap.
    tap(&mut rt, "instance-dropdown-builtin.basic");
    assert!(rt.state.instance_menu);
    let y = |rt: &Runtime<State>, id: InstanceId| {
        rt.find(&format!("instance-option-{}", id.0))
            .expect("option")
            .1
    };
    assert!(
        y(&rt, id2) < y(&rt, id1),
        "list runs bottom to top like the stack"
    );
    tap(&mut rt, &format!("instance-option-{}", id1.0));
    assert!(
        !rt.state.instance_menu,
        "picking an instance closes the list"
    );
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(current_scalar(&rt.state, id1, &exp_path), Some(1.0));

    // Opening a tool from the tool bar keeps the pending-until-first-change behaviour.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    rt.frame(0.5);
    assert!(
        rt.state.pending.is_some(),
        "tool bar opens a pending instance"
    );
    assert!(tool_ids(&rt.state, "builtin.vignette").is_empty());
    // '+' on that pending tool commits a fresh instance instead.
    let pending = rt.state.pending.as_ref().unwrap().id;
    tap(&mut rt, &format!("add-instance-{}", pending.0));
    settle(&mut rt, "vignette added", idle);
    assert!(rt.state.pending.is_none());
    assert_eq!(tool_ids(&rt.state, "builtin.vignette").len(), 1);

    // Toolbar tap opens the topmost existing Basic; the stack's Edit opens the exact one.
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(0.5);
    assert_eq!(
        rt.state.selected,
        Some(id2),
        "toolbar opens topmost existing instance"
    );
    toggle_stack(&mut rt);
    rt.frame(0.5);
    tap(&mut rt, &format!("stack-edit-{}", id1.0));
    rt.frame(0.5);
    assert!(!rt.state.show_stack);
    assert_eq!(
        rt.state.selected,
        Some(id1),
        "stack Edit button opens the exact instance"
    );
}

#[test]
fn instance_dropdown_deletes_and_moves_to_the_nearest_instance() {
    let mut rt = opened();
    let basic = ToolId::new("builtin.basic");
    for _ in 0..3 {
        rt.update(|s, _| add_tool(s, &basic));
        settle(&mut rt, "basic added", idle);
    }
    let [a, b, c] = tool_ids(&rt.state, "builtin.basic")[..] else {
        panic!("three Basic instances");
    };
    rt.update(|s, _| switch_instance(s, b));
    rt.frame(0.5);

    // Deleting the open middle instance moves to the nearest one (a tie: the one below).
    tap(&mut rt, "instance-dropdown-builtin.basic");
    tap(&mut rt, &format!("instance-delete-{}", b.0));
    settle(&mut rt, "b deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.basic"), [a, c]);
    assert_eq!(rt.state.selected, Some(a));
    assert!(
        rt.state.instance_menu,
        "the list stays open while instances remain"
    );

    // Deleting another instance keeps the open one.
    tap(&mut rt, &format!("instance-delete-{}", c.0));
    settle(&mut rt, "c deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.basic"), [a]);
    assert_eq!(rt.state.selected, Some(a));

    // Deleting the last one leaves the tool open on a fresh pending instance.
    assert!(rt.find("instance-dropdown-builtin.basic").is_some());
    tap(&mut rt, &format!("instance-delete-{}", a.0));
    settle(&mut rt, "a deleted", idle);
    assert!(tool_ids(&rt.state, "builtin.basic").is_empty());
    let pending = rt.state.pending.as_ref().expect("a fresh pending Basic");
    assert_eq!(pending.tool, basic);
    assert!(!rt.state.instance_menu);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(pending.id));
    rt.frame(0.0);
    assert!(
        rt.find("instance-dropdown-builtin.basic").is_none(),
        "no stack instances left: the title is plain text again"
    );
}

#[test]
fn curve_histogram_matches_synthetic_image_and_refreshes_only_on_upstream_edits() {
    use prism_core::WorkingSpace;

    // 1. Synthetic unit check: pure linear sRGB red [0.5, 0, 0] -> peak in R bin at sRGB(0.5) ≈ 0.735,
    //    G/B at bin 0, OKLCH hue peak around ~29.2° (bin ~10 of 128).
    let working = WorkingSpace {
        primaries: prism_core::color::Primaries::REC709,
    };
    let red_px = vec![[0.5f32, 0.0, 0.0, 1.0]; 64];
    let h_red = widgets::compute_curve_histogram(&red_px, None, &working);
    let peak_idx = |bins: &[f32]| {
        bins.iter()
            .enumerate()
            .max_by(|a, b| a.1.total_cmp(b.1))
            .map(|(i, _)| i)
            .unwrap()
    };
    let expected_r_bin = ((1.055 * 0.5f32.powf(1.0 / 2.4) - 0.055)
        * (widgets::CURVE_HIST_BINS - 1) as f32)
        .round() as usize;
    assert_eq!(peak_idx(&h_red.r), expected_r_bin, "red channel bin");
    assert_eq!(peak_idx(&h_red.g), 0, "green channel bin is 0 for pure red");
    assert_eq!(peak_idx(&h_red.b), 0, "blue channel bin is 0 for pure red");
    let hue_bin = peak_idx(&h_red.hue);
    let hue_deg = (hue_bin as f32 + 0.5) / widgets::CURVE_HIST_BINS as f32 * 360.0;
    assert!(
        (hue_deg - 29.2).abs() < 4.5,
        "sRGB red OKLCH hue sits near ~29°, got {hue_deg}° (bin {hue_bin})"
    );
    let oklab_peak = peak_idx(&h_red.oklab_l);
    assert!(
        oklab_peak > 30 && oklab_peak < 90,
        "OKLab L peak for red: {oklab_peak}"
    );

    // Pure neutral grey [0.25, 0.25, 0.25] -> zero chroma-weighted hue histogram.
    let grey_px = vec![[0.25f32, 0.25, 0.25, 1.0]; 64];
    let h_grey = widgets::compute_curve_histogram(&grey_px, None, &working);
    assert!(
        h_grey.hue.iter().all(|&v| v == 0.0),
        "neutral image has zero chroma-weighted hue histogram"
    );
    let expected_ok_l = (0.25f32.cbrt() * (widgets::CURVE_HIST_BINS - 1) as f32).round() as usize;
    assert!(
        (peak_idx(&h_grey.oklab_l) as isize - expected_ok_l as isize).abs() <= 1,
        "neutral OKLab L matches L = Y^(1/3)"
    );

    // 2. End-to-end caching & upstream-only refresh in the app:
    //    Stack: Basic (early) -> Tone Curve (middle) -> Vignette (late).
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        add_tool(s, &ToolId::new("builtin.vignette"));
        add_tool(s, &ToolId::new("builtin.tone_curve"));
    });
    settle(&mut rt, "curve histogram computed", |s| {
        idle(s) && s.curve_hist_renders == 1
    });
    let curve_id = rt.state.selected.expect("tone curve selected");
    let basic_id = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .find_map(|e| match e {
            StackEntry::Tool(i) if i.tool.0 == "builtin.basic" => Some(i.id),
            _ => None,
        })
        .expect("basic id");
    let vig_id = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .find_map(|e| match e {
            StackEntry::Tool(i) if i.tool.0 == "builtin.vignette" => Some(i.id),
            _ => None,
        })
        .expect("vignette id");
    let hist_before = rt
        .state
        .curve_histogram_for(curve_id)
        .expect("histogram cached")
        .clone();
    let luma_centroid = |h: &widgets::CurveHistogram| -> f32 {
        let mut sum = 0.0f32;
        let mut wsum = 0.0f32;
        for (i, &w) in h.luma.iter().enumerate() {
            sum += i as f32 * w;
            wsum += w;
        }
        if wsum > 0.0 { sum / wsum } else { 0.0 }
    };
    let c_before = luma_centroid(&hist_before);

    // Editing the curve tool itself must NOT recompute the upstream histogram.
    rt.update(|s, _| {
        set_param_value(
            s,
            curve_id,
            &[Seg::Key("master".into())],
            ParamValue::Curve(Curve {
                points: vec![Pt::new(0.0, 0.0), Pt::new(0.5, 0.75), Pt::new(1.0, 1.0)],
            }),
            Quality::Final,
        );
    });
    settle(&mut rt, "curve self edit", idle);
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.curve_hist_renders, 1,
        "editing the curve itself must not re-render its upstream histogram"
    );

    // Editing Vignette (above Tone Curve) must NOT recompute the histogram either.
    rt.update(|s, _| {
        set_param(
            s,
            vig_id,
            &[Seg::Key("amount".into())],
            -50.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "downstream vignette edit", idle);
    for _ in 0..10 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(
        rt.state.curve_hist_renders, 1,
        "editing a tool above Tone Curve must not re-render its histogram"
    );

    // Editing Basic (BELOW Tone Curve, +2.0 EV) MUST refresh the histogram and shift luma brighter.
    rt.update(|s, _| {
        set_param(
            s,
            basic_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            2.0,
            Quality::Final,
        );
    });
    settle(&mut rt, "upstream basic edit refreshes histogram", |s| {
        idle(s) && s.curve_hist_renders == 2
    });
    let hist_after = rt
        .state
        .curve_histogram_for(curve_id)
        .expect("refreshed histogram");
    let c_after = luma_centroid(hist_after);
    assert!(
        c_after > c_before + 10.0,
        "brightening Basic below Tone Curve shifts histogram brighter: {c_before:.1} -> {c_after:.1}"
    );
}

#[test]
fn stack_drag_animates_siblings_and_glides_on_drop() {
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        add_tool(s, &ToolId::new("builtin.color_grading"));
        add_tool(s, &ToolId::new("builtin.vignette"));
    });
    settle(&mut rt, "three tools", idle);
    toggle_stack(&mut rt);
    settle(&mut rt, "stack settled", idle);

    let cg_id = rt.state.rec.as_ref().unwrap().stack[1].id();
    let vig_id = rt.state.rec.as_ref().unwrap().stack[2].id();
    let row_y = |rt: &Runtime<State>, id: InstanceId| -> f32 {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(format!("entry-{}", id.0).as_str()) && !e.exiting)
            .expect("stack row")
            .rect[1]
    };
    let cg_y0 = row_y(&rt, cg_id);
    let vig_y0 = row_y(&rt, vig_id);

    // Drag vignette down past color_grading; color_grading must animate smoothly UP (not snap).
    let (hx, hy) = rt.find(&format!("drag-{}", vig_id.0)).expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 1.35);
    rt.frame(1.0 / 60.0);
    let cg_y_mid = row_y(&rt, cg_id);
    assert!(
        cg_y_mid < cg_y0 && cg_y_mid > vig_y0 + 1.0,
        "sibling row animates smoothly mid-drag instead of snapping: start={cg_y0}, mid={cg_y_mid}, target={vig_y0}"
    );
    // Let sibling settle into slot 0 while drag is still held.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let cg_y_open = row_y(&rt, cg_id);
    assert!(
        (cg_y_open - vig_y0).abs() < 1.5,
        "sibling settles into vacated slot 0: {cg_y_open} vs {vig_y0}"
    );

    // Drop vignette while 0.35*PITCH past slot 1: it must glide smoothly into slot 1, not snap.
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 1.35);
    rt.frame(1.0 / 60.0);
    let vig_y_after_drop = row_y(&rt, vig_id);
    assert!(
        vig_y_after_drop > cg_y0 + 2.0,
        "dropped row starts gliding from finger position instead of snapping: {vig_y_after_drop} vs final {cg_y0}"
    );
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    let vig_y_final = row_y(&rt, vig_id);
    assert!(
        (vig_y_final - cg_y0).abs() < 1.5,
        "dropped row glides cleanly to its final slot: {vig_y_final} vs {cg_y0}"
    );
}

#[test]
fn photo_stage_resize_animates_smoothly_without_per_frame_renders() {
    let mut rt = opened();
    rt.frame(0.5);
    let gen_before = rt.state.generation.load(Ordering::SeqCst);

    // Open Basic (0 -> PANEL_H panel): stage animates smoothly over ~220ms with zero renders.
    tap(&mut rt, "tool-builtin.basic");
    assert!(
        rt.state.stage_anim.is_some(),
        "opening panel starts stage resize animation"
    );
    let mut saw_live_transform = false;
    for step in 0..25 {
        rt.frame(1.0 / 60.0);
        assert_photo_visible_this_frame(&rt, &format!("open panel frame {step}"));
        if rt.state.stage_anim.is_some()
            && ((rt.state.zoom_live_scale.get() - 1.0).abs() > 0.01
                || rt.state.zoom_live_offset.get()[1].abs() > 1.0)
        {
            saw_live_transform = true;
        }
    }
    assert!(
        saw_live_transform,
        "photo layers animate via GPU live_scale/live_offset during panel resize"
    );
    assert!(
        rt.state.stage_anim.is_none(),
        "stage resize animation settled"
    );
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "opening a non-crop panel triggers zero per-frame preview re-renders"
    );
}

#[test]
fn panel_header_icon_does_not_morph_when_switching_from_stack_to_basic() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "basic added", idle);
    let basic_id = rt.state.selected.expect("basic id");

    // Open Stack panel (no header icon, wide title text), settle, then switch to Basic.
    toggle_stack(&mut rt);
    settle(&mut rt, "stack open", idle);
    tap(&mut rt, &format!("stack-edit-{}", basic_id.0));

    let icon_key = format!("tool-header-icon-{}", basic_id.0);
    for frame in 0..20 {
        rt.frame(1.0 / 60.0);
        if let Some(el) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(icon_key.as_str()) && !e.exiting)
        {
            assert!(
                (el.rect[2] - 24.0).abs() < 1.0 && (el.rect[3] - 24.0).abs() < 1.0,
                "frame {frame}: header icon must stay 24×24 (never stretch from Stack title): {:?}",
                el.rect
            );
        }
    }
}

#[test]
fn toast_auto_dismisses_and_compact_controls_keep_touch_targets() {
    let mut rt = opened();
    assert!(rt.find("status").is_none(), "status bar is removed");

    // Trigger a transient toast and verify it renders and auto-dismisses after ~3 s.
    rt.update(|s, _| s.show_toast("Exported test.jpg", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("toast").is_some(), "toast appears over photo");
    rt.frame(1.5);
    assert!(rt.state.toast.is_some(), "toast still visible at 1.5 s");
    rt.frame(2.0);
    assert!(rt.state.toast.is_none(), "toast auto-dismisses after ~3 s");

    // Zoom in and verify Fit pill is compact visually while keeping a >= 44 dp hit area.
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        s.zoom
            .zoom_at(2.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
    });
    rt.frame(1.0 / 60.0);
    let fit_hit = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("reset-zoom") && !e.exiting)
        .expect("reset-zoom hit element");
    let fit_pill = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("reset-zoom-pill") && !e.exiting)
        .expect("reset-zoom visual pill");
    assert!(
        fit_hit.rect[3] >= 44.0 && fit_hit.rect[2] >= 44.0,
        "Fit pill hit area must be >= 44 dp: {:?}",
        fit_hit.rect
    );
    assert!(
        fit_pill.rect[3] <= 30.0,
        "Fit pill visual height must be compact: {:?}",
        fit_pill.rect
    );

    // Geometry segmented tabs and custom toggle switch keep >= 44-48 dp touch targets.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let geom_id = rt.state.selected.expect("geometry id");
    let tab_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(format!("tab-{}-crop", geom_id.0).as_str()))
        .expect("geometry crop tab");
    assert!(
        tab_el.rect[3] >= 44.0,
        "segmented tab keeps >= 44 dp touch target: {:?}",
        tab_el.rect
    );
    tap(&mut rt, &format!("tab-{}-geometry", geom_id.0));
    rt.frame(1.0 / 60.0);
    let toggle_key = param_key(
        geom_id,
        &[Seg::Key("geometry".into()), Seg::Key("constrain".into())],
    );
    let toggle_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(toggle_key.as_str()))
        .expect("constrain toggle");
    assert!(
        toggle_el.rect[3] >= 48.0,
        "custom toggle row keeps >= 48 dp hit height: {:?}",
        toggle_el.rect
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
fn a_failing_curve_histogram_render_is_requested_once() {
    let mut rt = opened();
    // Take the photo's pixels away from the engine: every prefix render now fails.
    rt.state.engine.as_ref().unwrap().clear_sources();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone_curve")));
    settle(&mut rt, "first histogram request", |s| {
        s.curve_hist_requests == 1
    });
    settle(&mut rt, "first histogram answer", |s| {
        !s.curve_hist_req.is_pending() && s.curve_hist_in_flight.is_none()
    });
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(
        rt.state.curve_hist_requests, 1,
        "a failed prefix render is not retried while nothing below the curve changed"
    );
    assert_eq!(rt.state.curve_hist_renders, 0, "no histogram landed");
}

pub(super) fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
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
fn toasts_are_live_regions_alert_for_errors_status_for_info() {
    let mut rt = opened();
    let role = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("toast") && !e.exiting)
            .expect("toast shown")
            .role
    };
    rt.update(|s, _| s.show_toast("Export failed: disk full", ToastKind::Error));
    rt.frame(0.0);
    assert_eq!(role(&rt), "alert");
    rt.update(|s, _| s.show_toast("Exported out.jpg", ToastKind::Info));
    rt.frame(0.0);
    assert_eq!(role(&rt), "status");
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

/// Types `input` into the open value dialog's field and lays the frame out.
fn type_value(rt: &mut Runtime<State>, input: &str) {
    let input = input.to_string();
    rt.update(move |s, _| s.value_text = TextEdit::new(input));
    rt.frame(1.0 / 60.0);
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
fn value_dialog_converts_display_units_and_handles_matrix_cells() {
    let mut rt = opened();

    // A wheel's Saturation shows a percent of a 0..1 value: typed percent converts back.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let cg = rt.state.selected.expect("color grading");
    let sat = [Seg::Key("shadows".into()), Seg::Comp(1)];
    tap(&mut rt, &format!("{}-value", param_key(cg, &sat)));
    assert_eq!(rt.state.value_text.text, "0");
    type_value(&mut rt, "140");
    assert!(
        value_entry::check(&rt.state, rt.state.value_entry.as_ref().unwrap(), "140")
            .is_err_and(|e| e == "Must be between 0 and 100%")
    );
    type_value(&mut rt, "40%");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed saturation", idle);
    let got = current_scalar(&rt.state, cg, &sat).unwrap();
    assert!((got - 0.4).abs() < 1e-6, "40% is 0.4, got {got}");

    // Int controls take whole numbers only.
    let whole = value_entry::ValueField {
        id: cg,
        path: sat.to_vec(),
        label: "Saturation".into(),
        range: (0.0, 1.0),
        units: value_entry::Units::PERCENT_OF_ONE,
        whole: true,
    };
    assert_eq!(
        value_entry::check(&rt.state, &whole, "12.5").unwrap_err(),
        "Enter a whole number"
    );

    // A matrix cell: a single tap (no second tap within the double-tap window) opens the
    // dialog for that coefficient; the double-tap reset still works as before.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(&mut rt, "channel mixer", idle);
    let cm = rt.state.selected.expect("channel mixer");
    let mat = [Seg::Key("matrix".into())];
    let cell = format!("{}-1", param_key(cm, &mat));
    tap(&mut rt, &cell);
    assert!(
        rt.state.value_entry.is_none(),
        "the dialog waits out the double-tap window"
    );
    rt.frame(0.5);
    rt.frame(1.0 / 60.0);
    let field = rt.state.value_entry.clone().expect("matrix cell dialog");
    assert_eq!(field.label, "Red from green");
    assert_eq!(rt.state.value_text.text, "0");
    type_value(&mut rt, "-0.35");
    tap(&mut rt, "value-entry-ok");
    settle(&mut rt, "typed matrix cell", idle);
    match current_value(&rt.state, cm, &mat) {
        Some(ParamValue::Matrix3(m)) => {
            assert!((m.0[0][1] + 0.35).abs() < 1e-6, "{m:?}");
            assert_eq!(m.0[0][0], 1.0, "other cells untouched");
        }
        other => panic!("expected Matrix3, got {other:?}"),
    }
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

#[test]
fn tool_row_labels_fit_their_cells() {
    let rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    for def in tool_order(&eng) {
        let cell = element_rect(&rt, &format!("tool-{}", def.id));
        let label = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.text.as_deref() == Some(tool_label(def))
                    && e.rect[0] >= cell[0]
                    && e.rect[0] < cell[0] + cell[2]
            })
            .unwrap_or_else(|| panic!("{} has a label", def.name));
        assert!(
            label.rect[0] + label.rect[2] <= cell[0] + cell[2],
            "{}: {:?} in {cell:?}",
            def.name,
            label.rect
        );
    }
}

/// Asserts that every mounted slider's value ends at its track's right edge, on its name's
/// centre line, with the name starting at the track's left edge. Returns how many it checked.
fn check_slider_heads(rt: &Runtime<State>) -> usize {
    let els = rt.elements();
    let mut checked = 0;
    for value in els.iter().filter(|e| !e.exiting) {
        let Some(key) = value.key.as_deref().and_then(|k| k.strip_suffix("-value")) else {
            continue;
        };
        let track = element_rect(rt, key);
        let name = els
            .iter()
            .find(|e| e.key.as_deref() == Some(key))
            .and_then(|e| e.label.clone())
            .unwrap();
        let centre = |r: [f32; 4]| r[1] + r[3] * 0.5;
        let head = value.rect;
        let name_rect = els
            .iter()
            .find(|e| {
                e.text.as_deref() == Some(name.as_str())
                    && (centre(e.rect) - centre(head)).abs() < 12.0
            })
            .unwrap_or_else(|| panic!("{key}: no name next to its value"))
            .rect;
        let text_rect = els
            .iter()
            .find(|e| e.text.is_some() && e.path.starts_with(&value.path) && e.path != value.path)
            .unwrap_or_else(|| panic!("{key}: no value text"))
            .rect;
        assert!(
            (text_rect[0] + text_rect[2] - (track[0] + track[2])).abs() < 0.5,
            "{key}: value {text_rect:?} ends at the track's right edge {track:?}"
        );
        assert!(
            (name_rect[0] - track[0]).abs() < 0.5,
            "{key}: {name_rect:?}"
        );
        assert!(
            (centre(text_rect) - centre(name_rect)).abs() < 0.5
                && (text_rect[3] - name_rect[3]).abs() < 0.5,
            "{key}: value {text_rect:?} shares the name's line {name_rect:?}"
        );
        // The thumb sits on the track's centre line, 26 dp under the name's.
        assert!(
            (centre(track)
                - centre(name_rect)
                - (widgets::CONTROL_LABEL_H + widgets::SLIDER_TRACK_H) * 0.5)
                .abs()
                < 0.5,
            "{key}: track {track:?} under {name_rect:?}"
        );
        checked += 1;
    }
    checked
}

#[test]
fn slider_values_share_the_right_edge_and_the_names_line() {
    let mut rt = opened();
    // Plain sliders, short ("22") and long ("+0.35 EV") values.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    let id = rt.state.selected.unwrap();
    let tone = |k: &str| [Seg::Key("tone".into()), Seg::Key(k.into())];
    rt.update(|s, _| {
        set_param(s, id, &tone("exposure"), 0.35, Quality::Final);
        set_param(s, id, &tone("contrast"), 22.0, Quality::Final);
    });
    settle(&mut rt, "basic", idle);
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 13);
    // Percent and wheel sliders, then gradient tracks.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    rt.frame(0.5);
    // Hue, Saturation, Luminance, Balance.
    assert_eq!(check_slider_heads(&rt), 4);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.hsl")));
    settle(&mut rt, "hsl", idle);
    rt.frame(0.5);
    assert_eq!(check_slider_heads(&rt), 3);
}

#[test]
fn taps_between_adjacent_sliders_reach_the_right_control() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    let id = rt.state.selected.unwrap();
    let exposure = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    let contrast = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    // Both thumbs at the right end, under the value labels.
    rt.update(|s, _| {
        set_param(s, id, &exposure, 5.0, Quality::Final);
        set_param(s, id, &contrast, 100.0, Quality::Final);
    });
    settle(&mut rt, "basic", idle);
    rt.frame(0.5);
    let track = element_rect(&rt, &param_key(id, &exposure));
    let next = element_rect(&rt, &param_key(id, &contrast));
    let mid = track[1] + track[3] * 0.5;
    let thumb_x = track[0] + track[2] - widgets::SLIDER_KNOB_D * 0.5;
    assert_eq!(track[3], 48.0, "the thumb keeps a 48 dp touch area");
    assert!((next[1] - track[1] - widgets::SLIDER_ROW_H).abs() < 0.5);
    let values = |rt: &Runtime<State>| {
        (
            current_scalar(&rt.state, id, &exposure).unwrap(),
            current_scalar(&rt.state, id, &contrast).unwrap(),
        )
    };
    // One tap, far enough in time from the last that no pair makes a double-tap.
    let tap_at = |rt: &mut Runtime<State>, x: f32, y: f32| {
        rt.frame(1.0);
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    // Value labels win over both neighbouring tracks, even under a thumb, edge to edge.
    for (path, name) in [(&exposure, "Exposure"), (&contrast, "Contrast")] {
        let label = element_rect(&rt, &format!("{}-value", param_key(id, path)));
        assert!((label[3] - widgets::VALUE_HIT_H).abs() < 0.1, "{label:?}");
        for dy in [1.0, label[3] * 0.5, label[3] - 1.0] {
            tap_at(&mut rt, thumb_x, label[1] + dy);
            let field = rt.state.value_entry.clone().unwrap_or_else(|| {
                panic!("{name}: a tap {dy} into its value label opens the dialog")
            });
            assert_eq!(field.label, name);
            assert_eq!(values(&rt), (5.0, 100.0));
            rt.update(|s, _| s.value_entry = None);
        }
    }

    // A thumb's visible part is never covered by a label: double-tapping its edges resets it.
    for dy in [-9.0, 9.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 5.0, Quality::Final));
        rt.frame(1.0);
        for _ in 0..2 {
            rt.pointer_down(thumb_x, mid + dy);
            rt.pointer_up(thumb_x, mid + dy);
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.state.value_entry.is_none());
        assert_eq!(
            values(&rt),
            (0.0, 100.0),
            "double-tap {dy} off the thumb's centre"
        );
    }

    // Off the thumb, the track zone steps its own slider...
    let left_x = track[0] + 30.0;
    for (n, dy) in [-15.0, 15.0].into_iter().enumerate() {
        tap_at(&mut rt, left_x, mid + dy);
        let (e, c) = values(&rt);
        assert!(
            (e + 0.1 * (n + 1) as f32).abs() < 1e-4 && c == 100.0,
            "{dy}: {e} {c}"
        );
    }
    // ...but the overhang over either name line does nothing, for taps and drags.
    let before = values(&rt);
    for dy in [-20.0, 20.0] {
        tap_at(&mut rt, left_x, mid + dy);
        rt.frame(1.0);
        rt.pointer_down(left_x, mid + dy);
        rt.pointer_move(left_x + 60.0, mid + dy);
        rt.pointer_up(left_x + 60.0, mid + dy);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(values(&rt), before);
    assert!(rt.state.value_entry.is_none());

    // The thumb itself drags from its whole 48 dp, over the name lines too.
    for dy in [-22.0, 22.0] {
        rt.update(|s, _| set_param(s, id, &exposure, 0.0, Quality::Final));
        rt.frame(1.0);
        let x = track[0] + track[2] * 0.5;
        rt.pointer_down(x, mid + dy);
        rt.pointer_move(x + 60.0, mid + dy);
        rt.pointer_up(x + 60.0, mid + dy);
        rt.frame(1.0 / 60.0);
        let (e, c) = values(&rt);
        assert!(e > 1.0 && c == 100.0, "{dy}: {e} {c}");
    }
}

#[test]
fn a_touch_pan_over_the_sliders_scrolls_the_panel() {
    use rune::TouchPhase;
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    let id = rt.state.selected.unwrap();
    let exposure = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    settle(&mut rt, "basic", idle);
    rt.frame(0.5);
    let key = param_key(id, &exposure);
    let track = element_rect(&rt, &key);
    // From the overhang over the next name line and from the track zone.
    for (n, dy) in [20.0, 0.0].into_iter().enumerate() {
        let start = element_rect(&rt, &key)[1];
        let (x, y) = (track[0] + 30.0, start + 24.0 + dy);
        let t = n as f64 * 5.0;
        rt.touch(1, TouchPhase::Started, x, y, t);
        for step in 1..=6 {
            rt.touch(
                1,
                TouchPhase::Moved,
                x,
                y - 8.0 * step as f32,
                t + 0.02 * step as f64,
            );
            rt.frame(1.0 / 60.0);
        }
        rt.touch(1, TouchPhase::Ended, x, y - 48.0, t + 0.5);
        rt.frame(1.0 / 60.0);
        assert!(
            element_rect(&rt, &key)[1] < start - 20.0,
            "pan from {dy} off the track's centre scrolls the panel"
        );
        assert_eq!(current_scalar(&rt.state, id, &exposure), Some(0.0));
    }
}

/// Newly opened raw photos have Lens Corrections on (vignetting, distortion and chromatic
/// aberration); the RAW panel's switches still turn each off, and the tool leaves the raw
/// block with the last one.
#[test]
fn vignette_correction_is_on_for_newly_opened_raws() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    open_via(&mut rt, "new.dng", synthetic_dng(400, 300));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    let vignette = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .count()
    };
    assert_eq!(vignette(&rt), 1);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        0,
        "part of the opened record"
    );
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let switch = |rt: &Runtime<State>, key: &str| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        let t = raw.tools.iter().find(|t| t.tool.0 == VIGNETTE_CORRECTION);
        t.and_then(|t| t.params.get::<bool>(key))
    };
    for key in ["vignetting", "distortion", "chromatic_aberration"] {
        assert_eq!(switch(&rt, key), Some(true), "{key} starts on");
    }
    // The synthetic DNG carries no warp opcode: those switches show off, as unavailable,
    // and tapping them does nothing.
    assert!(
        texts(&rt).iter().any(|t| t == "Not in this file"),
        "{:?}",
        texts(&rt)
    );
    reveal_panel_row(&mut rt, "raw-distortion");
    tap(&mut rt, "raw-distortion");
    settle(&mut rt, "unavailable", idle);
    assert_eq!(switch(&rt, "distortion"), Some(true), "nothing to press");
    assert_eq!(rt.state.history.len(history::Dir::Undo), 0);
    // Vignetting is the only switch doing anything, so turning it off removes the tool.
    reveal_panel_row(&mut rt, "raw-vignette");
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "uncorrected", idle);
    assert_eq!(vignette(&rt), 0, "the last switch removes the tool");
    tap(&mut rt, "raw-vignette");
    settle(&mut rt, "corrected", idle);
    assert_eq!(vignette(&rt), 1);
    assert_eq!(switch(&rt, "vignetting"), Some(true));
    assert_eq!(
        switch(&rt, "distortion"),
        Some(false),
        "only the tapped switch"
    );
    // Non-raw photos have no raw block to add it to.
    open_via(&mut rt, "test.png", photo_png());
    settle(&mut rt, "png open", |s| s.has_preview && idle(s));
    assert!(rt.state.rec.as_ref().unwrap().raw.is_none());
}

/// A raw photo whose file carries a pincushion correction with lateral CA, with two
/// Geometry instances: `manual` zoomed in by hand to 150 % with Constrain on, `auto`
/// at its defaults (Constrain on) at 100 %.
fn warped_raw(eng: &Engine) -> (EditRecord, InstanceId, InstanceId) {
    use prism_core::io::{Cfa, LensWarp, Mosaic, SourceImage, SourcePixels};
    let mut img = SourceImage::new(
        SourceId("raw-warped".into()),
        hash_bytes(b"raw-warped"),
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
        }),
    );
    let g = |r: f32| 1.0 + 0.08 * r * r;
    let table = |f: &dyn Fn(f32) -> f32| (0..33).map(|i| f(i as f32 / 32.0)).collect();
    img.lens_warp = Some(Arc::new(LensWarp::for_tests(
        [0.5, 0.5],
        [
            table(&|r| g(r) * (1.0 + 0.002 * r * r)),
            table(&g),
            table(&|r| g(r) * (1.0 - 0.002 * r * r)),
        ],
    )));
    let mut rec = eng.add_source(img).unwrap();
    add_default_raw_tools(eng, &mut rec, &DEFAULT_RAW_TOOLS);
    let geometry = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let mut manual = rec.instance(&geometry);
    let set = |i: &mut prism_core::edit::Instance, k: &str, v: ParamValue| {
        let Some(ParamValue::Struct(m)) = i.params.0.get_mut("geometry") else {
            panic!("geometry struct");
        };
        m.insert(k.into(), v);
    };
    set(&mut manual, "scale", ParamValue::Float(150.0));
    set(&mut manual, "scale_manual", ParamValue::Bool(true));
    set(&mut manual, "constrain", ParamValue::Bool(true));
    let auto = rec.instance(&geometry);
    let ids = (manual.id, auto.id);
    rec.stack.push(StackEntry::Tool(manual));
    rec.stack.push(StackEntry::Tool(auto));
    (rec, ids.0, ids.1)
}

/// With lens data in the file the Distortion and Chromatic aberration switches are live.
/// Turning Distortion on fits a constrained Geometry again (only ever zooming in, never
/// below a Scale set by hand); Chromatic aberration never refits.
#[test]
fn lens_switches_follow_the_files_data_and_refit_constrained_geometry() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let (rec, manual, auto) = warped_raw(&eng);
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "warped".into(),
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
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let camera = texts(&rt).iter().filter(|t| *t == "Camera data").count();
    assert_eq!(camera, 2, "{:?}", texts(&rt));
    let scale = |rt: &Runtime<State>, id| {
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    let press = |rt: &mut Runtime<State>, key: &str| {
        reveal_panel_row(rt, key);
        tap(rt, key);
        settle(rt, key, idle);
    };
    assert_eq!(scale(&rt, auto), 100.0);
    // Chromatic aberration does not refit (the default, constrained Geometry would zoom in).
    press(&mut rt, "raw-chromatic-aberration");
    assert_eq!(scale(&rt, auto), 100.0, "CA toggles never refit");
    // Distortion off: the uncorrected frame is covered at the current Scales.
    press(&mut rt, "raw-distortion");
    assert_eq!(scale(&rt, auto), 100.0);
    assert_eq!(scale(&rt, manual), 150.0);
    // Distortion on: the corrected frame has blank corners; the default Geometry zooms
    // in to crop them out, the hand-set 150 % already does and stays.
    press(&mut rt, "raw-distortion");
    let fitted = scale(&rt, auto);
    assert!(fitted > 100.5, "refit to {fitted}");
    assert_eq!(
        scale(&rt, manual),
        150.0,
        "a hand-set Scale is never lowered"
    );
    // Off again: the automatic Scale follows the refit back out; the hand-set one stays.
    press(&mut rt, "raw-distortion");
    assert!(
        (scale(&rt, auto) - 100.0).abs() < 0.01,
        "an automatic Scale refits back: {fitted} -> {}",
        scale(&rt, auto)
    );
    assert_eq!(scale(&rt, manual), 150.0);
    // The switches still add and remove the tool: vignetting off leaves nothing on.
    let count = |rt: &Runtime<State>| {
        let raw = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap();
        raw.tools
            .iter()
            .filter(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .count()
    };
    press(&mut rt, "raw-vignette");
    assert_eq!(count(&rt), 0, "the last switch removes the tool");
    press(&mut rt, "raw-chromatic-aberration");
    assert_eq!(count(&rt), 1);
}

/// A lensfun XML file with one camera and one lens calibrated with `k1`.
fn lens_xml(k1: f32) -> String {
    format!(
        r#"<?xml version="1.0"?>
<!DOCTYPE lensdatabase SYSTEM "lensfun-database.dtd">
<lensdatabase version="2">
    <camera><maker>Testmaker</maker><model>TC-1</model><mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor></camera>
    <lens><maker>Testmaker</maker><model>TM 50mm f/2</model><mount>Test Mount</mount>
        <cropfactor>1.5</cropfactor><calibration>
        <vignetting model="pa" focal="50" aperture="2" distance="1000" k1="{k1}" k2="0" k3="0"/>
    </calibration></lens>
</lensdatabase>"#
    )
}

/// A flat raw mosaic shot with the Testmaker lens, Vignette Correction on.
fn testmaker_raw(eng: &Engine, id: &str) -> EditRecord {
    use prism_core::io::{Cfa, LensInfo, Mosaic, SourceImage, SourcePixels};
    let mut img = SourceImage::new(
        SourceId(id.into()),
        hash_bytes(id.as_bytes()),
        prism_core::Size::new(96, 64),
        prism_core::Primaries::REC709,
        SourcePixels::Mosaic(Mosaic {
            cfa: Cfa::bayer("RGGB"),
            data: vec![0.2; 96 * 64],
            wb: [2.0, 1.0, 1.5],
            cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
        }),
    );
    img.lens = Some(Arc::new(LensInfo {
        camera_make: "Testmaker".into(),
        camera_model: "TC-1".into(),
        lens_make: "Testmaker".into(),
        lens_model: "TM 50mm f/2".into(),
        focal_length: Some(50.0),
        f_number: Some(2.0),
        crop_factor: None,
    }));
    let mut rec = eng.add_source(img).unwrap();
    add_default_raw_tools(eng, &mut rec, &DEFAULT_RAW_TOOLS);
    rec
}

#[test]
fn app_data_keeps_lens_profiles_and_settings_in_its_folder() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("app-data");
    let mut data = AppData::load(Some(&dir));
    assert!(data.lens_profiles().is_empty());
    assert!(!data.hide_first_layer_warning());

    // Invalid files are refused with a reason and leave nothing behind.
    let err = data
        .add_lens_profile("notes.xml", b"just text")
        .unwrap_err();
    assert!(err.contains("not valid XML"), "{err}");
    assert!(
        data.add_lens_profile("x.xml", &[0xff, 0xfe, 0])
            .unwrap_err()
            .contains("not a text")
    );
    assert!(data.lens_profiles().is_empty());
    assert!(!dir.join("lens-profiles/notes.xml").exists());

    // A valid one is copied in under a safe name, and replaced by a file of the same name.
    let name = data
        .add_lens_profile("../My Lens.XML", lens_xml(-0.3).as_bytes())
        .unwrap();
    assert_eq!(name, "My Lens.xml");
    assert_eq!(
        std::fs::read_to_string(dir.join("lens-profiles/My Lens.xml")).unwrap(),
        lens_xml(-0.3)
    );
    data.add_lens_profile("My Lens.xml", lens_xml(-0.4).as_bytes())
        .unwrap();
    data.add_lens_profile("a.xml", lens_xml(-0.5).as_bytes())
        .unwrap();
    data.set_hide_first_layer_warning().unwrap();

    // Everything is there after a restart; a damaged file is listed (to delete) but unused.
    std::fs::write(dir.join("lens-profiles/broken.xml"), "<lensdatabase>").unwrap();
    let mut data = AppData::load(Some(&dir));
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml", "a.xml", "broken.xml"]);
    assert!(data.lens_profiles()[2].profiles.is_err());
    let k1 = data.lens_profiles()[0].profiles.as_ref().unwrap().lenses[0].entries[0].k[0];
    assert_eq!(k1, -0.4);
    assert!(data.hide_first_layer_warning());
    let eng = make_engine().unwrap();
    data.apply_lens_profiles(&eng);

    data.remove_lens_profile("broken.xml").unwrap();
    data.remove_lens_profile("a.xml").unwrap();
    assert!(!dir.join("lens-profiles/a.xml").exists());
    let data = AppData::load(Some(&dir));
    let names: Vec<&str> = data
        .lens_profiles()
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(names, ["My Lens.xml"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The RAW panel lists the imported lens profiles; Add copies a picked file in and Delete
/// removes it, each applied to the photo at once and neither an undo step.
#[test]
fn raw_panel_imports_and_deletes_lens_profiles() {
    use crate::app_data::AppData;
    let dir = crate::masks::tests::temp_app_dir("lens-profiles-ui");
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    rt.update(|s, _| s.app_data = AppData::load(Some(&dir)));
    let eng = rt.state.engine.clone().unwrap();
    let rec = testmaker_raw(&eng, "raw-testmaker");
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw".into(),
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
    settle(&mut rt, "render", |s| s.has_preview && idle(s));
    let steps = |rt: &Runtime<State>| rt.state.history.len(history::Dir::Undo);
    tap(&mut rt, "tool-raw");
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "None imported"),
        "{:?}",
        texts(&rt)
    );
    reveal_panel_row(&mut rt, "raw-lens-profiles");
    tap(&mut rt, "raw-lens-profiles");
    assert!(rt.find("lens-profiles-empty").is_some());

    let pick = |rt: &mut Runtime<State>, name: &str, bytes: Vec<u8>| {
        tap(rt, "lens-profile-add");
        rt.frame(0.0);
        let (kind, options) = rt.file_dialog().expect("the picker opened");
        assert_eq!(kind, rune::FileDialogKind::Open);
        assert_eq!(
            options.filters,
            [(
                "Lens profiles (lensfun XML)".to_string(),
                vec!["xml".to_string()]
            )]
        );
        rt.resolve_file_dialog_handle(Some(FileHandle::from_bytes(name, bytes)))
            .unwrap();
        rt.frame(1.0 / 60.0);
    };
    pick(&mut rt, "notes.xml", b"hello".to_vec());
    assert!(
        toast_text(&rt.state).starts_with("notes.xml is not a usable lens profile: not valid XML")
    );
    assert!(rt.state.app_data.lens_profiles().is_empty());
    assert!(rt.find("lens-profiles-empty").is_some());

    pick(&mut rt, "testmaker.xml", lens_xml(-0.3).into_bytes());
    assert_eq!(toast_text(&rt.state), "Imported lens profile testmaker.xml");
    assert!(dir.join("lens-profiles/testmaker.xml").exists());
    assert!(
        texts(&rt).iter().any(|t| t == "testmaker.xml"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "1 lens calibration"),
        "{:?}",
        texts(&rt)
    );
    settle(&mut rt, "re-render", idle);
    assert_eq!(steps(&rt), 0, "not an edit");
    tap(&mut rt, "lens-profiles-back");
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt)
            .iter()
            .any(|t| t == "Lens profile: Testmaker TM 50mm f/2 (imported)"),
        "{:?}",
        texts(&rt)
    );
    assert!(
        texts(&rt).iter().any(|t| t == "1 file imported"),
        "{:?}",
        texts(&rt)
    );
    // The probe was computed with the profile (k1 = -0.3, radial).
    let inst = rt.state.rec.as_ref().unwrap().raw.as_ref().unwrap().tools[0].id;
    let value = eng
        .frame_probe_value(rt.state.rec.as_ref().unwrap(), inst)
        .unwrap()
        .unwrap();
    assert_eq!(value.stat, [-0.3, 0.0, 0.0, 1.0]);

    // Loaded at startup and handed to a new engine.
    let fresh = make_engine().unwrap();
    let rec = testmaker_raw(&fresh, "raw-testmaker-2");
    rt.update(|s, _| {
        s.app_data = AppData::load(Some(&dir));
        s.set_engine(fresh.clone());
    });
    let raw = rec.raw.as_ref().unwrap();
    let ctx = fresh.tool_ctx(&rec, raw.tools[0].id).unwrap();
    assert_eq!(
        prism_tools::vignette_correction::source(&ctx, true, None).to_string(),
        "Lens profile: Testmaker TM 50mm f/2 (imported)"
    );
    rt.update(|s, _| s.set_engine(eng.clone()));

    // Delete: gone from the list, the folder and the photo.
    reveal_panel_row(&mut rt, "raw-lens-profiles");
    tap(&mut rt, "raw-lens-profiles");
    tap(&mut rt, "lens-profile-delete-0");
    assert!(rt.state.app_data.lens_profiles().is_empty());
    assert!(!dir.join("lens-profiles/testmaker.xml").exists());
    settle(&mut rt, "re-render", idle);
    assert_eq!(steps(&rt), 0, "not an edit");
    tap(&mut rt, "lens-profiles-back");
    rt.frame(1.0 / 60.0);
    assert!(
        texts(&rt).iter().any(|t| t == "Unavailable"),
        "{:?}",
        texts(&rt)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn constrain_switch_appears_only_in_geometry_section() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let constrain_path = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    let toggle_key = param_key(id, &constrain_path);

    // Crop & Rotate is the initial tab: Constrain crop switch must NOT appear here.
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&toggle_key).is_none(),
        "Constrain switch must not appear on Crop & Rotate"
    );
    assert!(
        !texts(&rt).iter().any(|t| t == "Constrain crop"),
        "Crop & Rotate has no Constrain crop switch"
    );

    // Geometry tab: Constrain crop switch appears here and defaults to ON.
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(&toggle_key).is_some(),
        "Constrain switch appears on Geometry tab"
    );
    assert!(
        current_bool(&rt.state, id, &constrain_path),
        "Constrain switch defaults to on"
    );
}

#[test]
fn aspect_picker_grid_orientation_320dp_layout_and_a11y_roles() {
    let mut rt = opened_at((320.0, 700.0));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    let aspect_path = [Seg::Key("crop".into()), Seg::Key("aspect".into())];
    let orient_path = [Seg::Key("crop".into()), Seg::Key("orientation".into())];
    let aspect_base = param_key(id, &aspect_path);
    let orient_base = param_key(id, &orient_path);

    rt.frame(1.0 / 60.0);

    // Accessibility: grid is radio-group, cells are radio-button with "Aspect <name>" labels.
    fn find_a11y<'a>(v: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
        if v["key"] == key {
            return Some(v);
        }
        v["children"]
            .as_array()?
            .iter()
            .find_map(|c| find_a11y(c, key))
    }
    let a11y_node = |rt: &Runtime<State>, key: &str| {
        let json = rt.accessibility_json();
        let n = find_a11y(&json, key).unwrap_or_else(|| panic!("missing a11y node for {key}"));
        let role = n["role"].as_str().unwrap_or("").to_string();
        let label = n["name"].as_str().map(String::from);
        let states = n["states"].as_array().map_or(Vec::new(), |s| {
            s.iter()
                .filter_map(|v| v.as_str().map(String::from))
                .collect()
        });
        (role, label, states)
    };

    let (grid_role, grid_label, _) = a11y_node(&rt, &format!("{aspect_base}-grid"));
    assert_eq!(grid_role, "radio-group");
    assert_eq!(grid_label.as_deref(), Some("Aspect"));

    let (og_role, og_label, _) = a11y_node(&rt, &format!("{orient_base}-group"));
    assert_eq!(og_role, "radio-group");
    assert_eq!(og_label.as_deref(), Some("Orientation"));

    // All 8 aspect cells fit inside a 320 dp viewport without horizontal overflow, in 2 rows of 4.
    let expected_labels = [
        "Original", "Free", "1:1", "4:5", "5:7", "3:4", "2:3", "9:16",
    ];
    let mut rects = Vec::new();
    for (idx, name) in expected_labels.iter().enumerate() {
        let key = format!("{aspect_base}-{idx}");
        let el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing aspect cell {key}"));
        assert!(
            el.rect[0] >= 0.0 && el.rect[0] + el.rect[2] <= 320.5,
            "aspect cell {name} overflows 320 dp: {:?}",
            el.rect
        );
        assert!(
            el.rect[3] >= 48.0,
            "aspect cell {name} keeps >= 48 dp touch height: {:?}",
            el.rect
        );
        let (role, label, states) = a11y_node(&rt, &key);
        assert_eq!(role, "radio-button");
        assert_eq!(label.as_deref(), Some(format!("Aspect {name}").as_str()));
        if idx == 0 {
            assert!(states.contains(&"checked".to_string()), "{states:?}");
        } else {
            assert!(states.contains(&"unchecked".to_string()), "{states:?}");
        }
        rects.push(el.rect);
    }
    // 4×2 grid: row 0 (0..4) shares y, row 1 (4..8) sits below row 0.
    assert!((rects[0][1] - rects[3][1]).abs() < 1.0);
    assert!(rects[4][1] > rects[0][1] + rects[0][3] - 1.0);

    // Orientation defaults to Auto (0) and fits inside 320 dp.
    for (idx, name) in ["Auto", "Landscape", "Portrait"].iter().enumerate() {
        let key = format!("{orient_base}-{idx}");
        let el = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key.as_str()))
            .unwrap_or_else(|| panic!("missing orient button {key}"));
        assert!(
            el.rect[0] >= 0.0 && el.rect[0] + el.rect[2] <= 320.5,
            "orientation {name} overflows 320 dp: {:?}",
            el.rect
        );
        let (role, _, states) = a11y_node(&rt, &key);
        assert_eq!(role, "radio-button");
        assert!(
            states.contains(&(if idx == 0 { "checked" } else { "unchecked" }).to_string()),
            "{name}: {states:?}"
        );
    }

    // Tapping "4:5" (index 3) selects it; tapping "Portrait" (index 2) updates orientation.
    tap(&mut rt, &format!("{aspect_base}-3"));
    settle(&mut rt, "aspect 4:5", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<usize>("crop.aspect"),
        Some(3)
    );
    let (_, _, st3) = a11y_node(&rt, &format!("{aspect_base}-3"));
    assert!(st3.contains(&"checked".to_string()), "{st3:?}");

    tap(&mut rt, &format!("{orient_base}-2"));
    settle(&mut rt, "orientation portrait", idle);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<usize>("crop.orientation"),
        Some(2)
    );
    let (_, _, stp) = a11y_node(&rt, &format!("{orient_base}-2"));
    assert!(stp.contains(&"checked".to_string()), "{stp:?}");

    // Drawn box proportions flip between Landscape and Portrait for non-square ratios.
    let land = prism_tools::geometry_target_aspect(3, 1, [320.0, 200.0]);
    let port = prism_tools::geometry_target_aspect(3, 2, [320.0, 200.0]);
    let (lw, lh) = widgets::aspect_box_dims(land, true, 20.0);
    let (pw, ph) = widgets::aspect_box_dims(port, false, 20.0);
    assert!(
        lw > lh && pw < ph,
        "landscape {lw}x{lh}, portrait {pw}x{ph}"
    );
}

#[test]
fn single_tap_hides_and_shows_the_controls_keeping_zoom_and_pan() {
    let mut rt = big_opened(); // 1800×900
    rt.frame(1.0 / 60.0);
    let prev_rect = element_rect(&rt, "preview");
    let cx = prev_rect[0] + prev_rect[2] * 0.5;
    let cy = prev_rect[1] + prev_rect[3] * 0.5;
    let shown = |rt: &Runtime<State>, key: &str| rt.find(key).is_some();
    let tap_photo = |rt: &mut Runtime<State>| {
        rt.frame(1.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
    };

    // 1. A tap waits out the double-tap window, then hides everything but the photo.
    tap_photo(&mut rt);
    assert!(rt.state.pending_chrome_toggle.is_some(), "tap is pending");
    assert!(!rt.state.chrome_hidden, "deferred until the window elapses");
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(rt.state.chrome_hidden, "the tap hid the controls");
    settle(&mut rt, "controls hidden", idle);
    for key in ["library", "tools", "tool-row", "undo"] {
        assert!(!shown(&rt, key), "`{key}` hidden");
    }
    assert!(!rt.state.zoom.is_zoomed(), "hiding never zooms");
    let hidden_stage = element_rect(&rt, "preview");
    assert!(
        hidden_stage[3] > prev_rect[3] + HEADER_H,
        "the photo takes the room: {hidden_stage:?} vs {prev_rect:?}"
    );

    // 2. Double-tap still zooms while hidden, and toggles nothing.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(0.05);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    settle(&mut rt, "double-tap zoom in", idle);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoomed in");
    assert!(rt.state.chrome_hidden, "a double-tap is not a toggle");
    assert!(!shown(&rt, "reset-zoom"), "no zoom pill while hidden");

    // 3. One finger pans while hidden.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx - 40.0, cy);
    rt.pointer_up(cx - 40.0, cy);
    settle(&mut rt, "pan", idle);
    assert!(rt.state.chrome_hidden, "a pan is not a toggle");
    let (zoom, pan) = (rt.state.zoom.zoom, rt.state.zoom.pan);
    assert!(pan[0] < -1.0, "panned left: {pan:?}");

    // 4. Another tap shows the controls again, keeping zoom and pan.
    tap_photo(&mut rt);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.chrome_hidden, "the tap showed the controls");
    settle(&mut rt, "controls shown", idle);
    for key in ["library", "tools", "undo"] {
        assert!(shown(&rt, key), "`{key}` shown");
    }
    assert_eq!(rt.state.zoom.zoom, zoom, "zoom kept");
    assert!(
        (rt.state.zoom.pan[0] - pan[0]).abs() < 1e-3,
        "horizontal pan kept: {:?} vs {pan:?}",
        rt.state.zoom.pan
    );
}

#[test]
fn single_tap_does_not_hide_the_controls_while_canvas_tools_or_eyedropper_take_taps() {
    let zoom_in = |rt: &mut Runtime<State>| {
        rt.update(|s, _| {
            let aspect = s.preview_aspect();
            let stage = s.zoom.stage_size();
            s.zoom
                .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        });
        rt.frame(1.0 / 60.0);
    };
    let preview_center = |rt: &Runtime<State>| {
        let r = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("preview"))
            .expect("preview")
            .rect;
        (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
    };

    // 1. Crop & Rotate (tool canvas with handles) open: a single tap does NOT hide anything
    //    (the view stays framed on the box: it has no free zoom).
    let mut rt = big_opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry open", idle);
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        !rt.state.chrome_hidden && (rt.state.zoom.zoom, rt.state.zoom.pan) == view,
        "single tap must not hide the controls while Crop & Rotate handles are active"
    );

    // 2. Armed eyedropper: single tap samples and does NOT hide anything.
    rt.update(|s, _| {
        s.selected = None;
        add_tool(s, &ToolId::new("builtin.white_balance"));
    });
    settle(&mut rt, "wb open", idle);
    // Leaving the crop view returned to fit; zoom in for this part.
    zoom_in(&mut rt);
    let wb_id = rt.state.selected.expect("wb selected");
    tap(&mut rt, &format!("eyedropper-{}-neutral", wb_id.0));
    rt.frame(1.0 / 60.0);
    assert!(eyedropper::any_armed(&rt.state), "eyedropper armed");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "single tap must not hide the controls while eyedropper is armed"
    );

    // 3. Brush mask screen active: single tap paints and does NOT hide anything.
    rt.update(|s, _| {
        eyedropper::disarm(s);
    });
    crate::masks::tests::add(&mut rt, "builtin.mask.brush");
    zoom_in(&mut rt);
    assert!(rt.state.masks.layer_selected(), "brush layer selected");
    let (cx, cy) = preview_center(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "single tap must not hide the controls while brush mask screen is active"
    );
}

#[test]
fn hidden_params_and_struct_fields_are_not_rendered() {
    let f = |key: &str, hidden: bool| ParamSpec {
        key: key.into(),
        label: key.into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: -10.0,
            max: 10.0,
            soft: None,
            unit: Unit::None,
        },
        group: None,
        hidden,
        gesture: true,
    };
    let custom = test_tool(
        "test.hidden_ui",
        vec![
            f("visible_top", false),
            f("hidden_top", true),
            ParamSpec {
                key: "grp".into(),
                label: "Group".into(),
                kind: ParamKind::Struct {
                    fields: vec![f("shown_field", false), f("hidden_field", true)],
                },
                group: None,
                hidden: false,
                gesture: true,
            },
        ],
    );
    let eng = engine_with(vec![custom]);
    let cid = InstanceId(11);
    let rec = record_with(cid, "test.hidden_ui");
    let app_spec = AppSpec {
        init: State::new,
        view: |s: &State, cx: &mut Cx<State>| {
            let k = Kit::neutral(true);
            let eng = s.engine.as_ref().unwrap();
            tool_panel(s, eng, InstanceId(11), &k, 350.0, cx.env().scale).whole()
        },
        setup: None,
        poll: None,
        ..app()
    };
    let mut rt = App::new(app_spec).headless_runtime((390.0, 600.0), Env::new(true, 1.0));
    rt.update(|s, _| {
        s.engine = Some(eng);
        s.rec = Some(rec);
    });
    rt.frame(0.0);

    assert!(
        rt.find(&param_key(cid, &[Seg::Key("visible_top".into())]))
            .is_some()
    );
    assert!(
        rt.find(&param_key(cid, &[Seg::Key("hidden_top".into())]))
            .is_none()
    );
    assert!(
        rt.find(&param_key(
            cid,
            &[Seg::Key("grp".into()), Seg::Key("shown_field".into())]
        ))
        .is_some()
    );
    assert!(
        rt.find(&param_key(
            cid,
            &[Seg::Key("grp".into()), Seg::Key("hidden_field".into())]
        ))
        .is_none()
    );
}

/// Opens Geometry's tab, where Guided Upright's controls and overlay live.
pub(super) fn open_geometry_tab(rt: &mut Runtime<State>) -> InstanceId {
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    tap(rt, &format!("tab-{}-geometry", id.0));
    // Switching from Crop & Rotate (uncropped preview) to Geometry (cropped preview)
    // changes the base; the overlay cannot mount until that fit lands.
    settle(rt, "geometry tab preview", |s| {
        idle(s) && s.base_crop_view == crop_view(s)
    });
    id
}

/// Opens the Guided panel, which shows the edit itself (cropped), and waits for the
/// preview to settle.
pub(super) fn open_guided_panel(rt: &mut Runtime<State>, id: InstanceId) {
    tap(rt, &format!("guides-open-{}", id.0));
    settle(rt, "guided panel", |s| {
        idle(s) && s.guided_open == Some(id) && s.base_crop_view == crop_view(s)
    });
    rt.frame(0.0);
}

/// Draws one guide across the photo through the on-screen input layer, arming it with Add
/// guide first when the Guided panel is open.
fn draw_guide(rt: &mut Runtime<State>, id: InstanceId, n: usize) {
    let x = 0.15 + 0.14 * n as f32;
    draw_guide_from(rt, id, x, x + 0.02);
}

/// Draws a guide from `x0` at the top to `x1` at the bottom (fractions of the guide layer).
fn draw_guide_from(rt: &mut Runtime<State>, id: InstanceId, x0: f32, x1: f32) {
    sketch_guide_from(rt, id, x0, x1);
    press_done(rt, id);
}

/// Draws a guide like [`draw_guide_from`] but leaves it unapplied (no Done).
fn sketch_guide_from(rt: &mut Runtime<State>, id: InstanceId, x0: f32, x1: f32) {
    if rt.state.guided_open == Some(id) && !rt.state.guide_armed {
        tap(rt, &format!("guide-add-{}", id.0));
    }
    rt.frame(0.0);
    let r = element_rect(rt, &format!("guide-canvas-{}", id.0));
    let (y0, y1) = (r[1] + r[3] * 0.2, r[1] + r[3] * 0.8);
    rt.pointer_down(r[0] + r[2] * x0, y0);
    rt.pointer_move(r[0] + r[2] * x1, y1);
    rt.pointer_up(r[0] + r[2] * x1, y1);
    rt.frame(1.0 / 60.0);
}

/// Presses the Guided panel's Done, when it shows (unapplied guides).
fn press_done(rt: &mut Runtime<State>, id: InstanceId) {
    rt.frame(0.0);
    let key = format!("guides-done-{}", id.0);
    if rt.find(&key).is_some() {
        tap(rt, &key);
        rt.frame(1.0 / 60.0);
    }
}

fn guide_count(rt: &Runtime<State>, id: InstanceId) -> usize {
    rt.state
        .rec
        .as_ref()
        .and_then(|rec| rec.find(id))
        .map(instance_guides)
        .map_or(0, |g| g.len())
}

/// The params, Ctx, output frame and displayed image rect the guide overlay maps through
/// (the instance's own params: the guides are drawn over the cropped result).
fn guide_mapping(rt: &Runtime<State>, id: InstanceId) -> (Params, Ctx, Rect, [f32; 4]) {
    let eng = rt.state.engine.as_ref().unwrap();
    let rec = rt.state.rec.as_ref().unwrap();
    let inst = rec.find(id).unwrap();
    let def = eng.registry().tool(&inst.tool).unwrap();
    let ctx = eng.tool_ctx(rec, id).unwrap();
    let params = inst.params.clone();
    let crop = def.callbacks.bounds.as_ref().unwrap()(&params, &ctx, ctx.frame);
    let out_frame = Rect::from_size(crop.width(), crop.height());
    let preview = element_rect(rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(preview[2], preview[3], rt.state.preview_aspect());
    (params, ctx, out_frame, img)
}

/// The centre of handle element `key` on screen.
fn handle_centre(rt: &Runtime<State>, key: &str) -> [f32; 2] {
    let r = element_rect(rt, key);
    [r[0] + r[2] * 0.5, r[1] + r[3] * 0.5]
}

/// Guide 0's screen endpoints, mapped through the current transform like the overlay.
fn first_guide_segment(rt: &Runtime<State>, id: InstanceId) -> ([f32; 2], [f32; 2]) {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let eng = rt.state.engine.as_ref().unwrap();
    let inst = rt.state.find_instance(id).unwrap();
    let def = eng.registry().tool(&inst.tool).unwrap();
    let forward = def.callbacks.forward.as_ref().unwrap();
    let segments = guide_screen_segments(
        &instance_guides(inst),
        &params,
        &ctx,
        out_frame,
        img,
        forward,
    );
    let (a, b) = segments[0].expect("guide 0 is shown");
    let preview = element_rect(rt, "preview");
    (
        [preview[0] + a[0], preview[1] + a[1]],
        [preview[0] + b[0], preview[1] + b[1]],
    )
}

#[test]
fn guided_upright_ui_arms_draws_four_deletes_and_clears() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    assert!(
        rt.find(&param_key(
            id,
            &[
                Seg::Key("geometry".into()),
                Seg::Key("guide_vertical".into())
            ]
        ))
        .is_none(),
        "the solved guide fields are hidden"
    );
    assert!(
        rt.find(&param_key(
            id,
            &[Seg::Key("geometry".into()), Seg::Key("vertical".into())]
        ))
        .is_some(),
        "the manual slider is shown"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(rt.state.guided_open, Some(id), "Guided panel open");
    assert!(
        rt.find(&format!("guide-canvas-{}", id.0)).is_some(),
        "the guide input layer mounts while armed"
    );

    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing guide {}", n + 1);
    }
    // The sliders read `current_scalar`: they show the manual values (0) while the hidden
    // solved offsets do the correction.
    for key in ["vertical", "horizontal", "rotate"] {
        let path = [Seg::Key("geometry".into()), Seg::Key(key.into())];
        assert_eq!(
            current_scalar(&rt.state, id, &path),
            Some(0.0),
            "{key} slider"
        );
    }
    assert!(
        rt.state.find_instance(id).is_some_and(|i| {
            ["guide_vertical", "guide_horizontal", "guide_rotate"]
                .iter()
                .any(|k| {
                    i.params
                        .get_at_as::<f32>(&format!("geometry.{k}"))
                        .is_some_and(|v| v != 0.0)
                })
        }),
        "the hidden solved offsets render the correction"
    );

    // A fifth drag pans instead of replacing a guide.
    draw_guide(&mut rt, id, 4);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX, "at most four guides");

    // Dragging an endpoint handle moves it under the pointer through the transform at Down,
    // not through a mid-drag re-solve. Constrain crop is on (its default).
    assert!(
        rt.state
            .find_instance(id)
            .and_then(|i| i.params.get_at_as::<bool>("geometry.constrain"))
            == Some(true),
        "Constrain crop is on"
    );
    settle(&mut rt, "guided panel", idle);
    let before = rt.state.find_instance(id).map(instance_guides).unwrap();
    let (params_before, ctx, out_frame, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, "preview");
    // The start's handle: where it is, or where its guide leaves the cropped view.
    let a = handle_centre(&rt, "guide-handle-0");
    let target = [a[0] + 16.0, a[1] + 10.0];
    let local = [target[0] - preview[0], target[1] - preview[1]];
    let out = screen_to_output(local[0], local[1], img, out_frame).unwrap();
    let eng = rt.state.engine.clone().unwrap();
    let rec = rt.state.rec.clone().unwrap();
    let def = eng
        .registry()
        .tool(&rec.find(id).unwrap().tool)
        .unwrap()
        .clone();
    let expected = clamp_to_frame(
        def.callbacks.inverse.as_ref().unwrap()(&params_before, &ctx, out),
        ctx.frame,
    );
    rt.frame(1.0);
    rt.pointer_down(a[0], a[1]);
    rt.pointer_move(target[0], target[1]);
    rt.pointer_up(target[0], target[1]);
    rt.frame(1.0 / 60.0);
    press_done(&mut rt, id);
    let after = rt.state.find_instance(id).map(instance_guides).unwrap();
    assert_eq!(after.len(), GUIDE_MAX, "endpoint drag keeps the guide");
    // `guide-handle-0` is the first handle on screen: guide 0's start, or the next guide's
    // when the constrained crop leaves guide 0 out of view.
    let k = (0..GUIDE_MAX)
        .find(|&i| after[i] != before[i])
        .expect("the drag moved a guide");
    assert!(
        (after[k].start.x - expected.x).abs() < 1e-3
            && (after[k].start.y - expected.y).abs() < 1e-3,
        "endpoint {after:?} should end at {expected:?} under the pointer"
    );
    assert_eq!(after[k].end, before[k].end, "the other endpoint stays put");
    for i in (0..GUIDE_MAX).filter(|&i| i != k) {
        assert_eq!(after[i], before[i], "guide {i} stays put");
    }

    // A fresh solve of the same final guide list is the solution the drag produced.
    let solved_before = rt
        .state
        .find_instance(id)
        .unwrap()
        .params
        .get_at_as::<f32>("geometry.guide_rotate")
        .unwrap();
    rt.update(|s, _| write_guides(s, id, &after, Quality::Final));
    let solved_after = rt
        .state
        .find_instance(id)
        .unwrap()
        .params
        .get_at_as::<f32>("geometry.guide_rotate")
        .unwrap();
    // The solve runs at the current Scale, which Constrain refits after each solve, so a
    // second solve of the same list lands a few hundredths of a degree away; a mid-drag
    // solve would be far off.
    assert!(
        (solved_before - solved_after).abs() < 0.05,
        "drag solution {solved_before} vs fresh solve {solved_after}"
    );

    // Double-tap the first guide removes it.
    let (a, b) = first_guide_segment(&rt, id);
    let (mx, my) = ((a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5);
    rt.frame(1.0);
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(0.05);
    rt.pointer_down(mx, my);
    rt.pointer_up(mx, my);
    rt.frame(1.0 / 60.0);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX - 1, "double-tap deletes");

    for n in (0..GUIDE_MAX - 1).rev() {
        tap(&mut rt, "guide-delete-0");
        rt.frame(0.0);
        assert_eq!(guide_count(&rt, id), n, "the list's delete removes a guide");
    }
    assert!(
        rt.state
            .find_instance(id)
            .is_some_and(|i| i.params.get_at_as::<f32>("geometry.guide_rotate") == Some(0.0)),
        "deleting every guide resets the solved offsets"
    );
}

#[test]
fn first_guide_zeroing_and_the_guide_are_one_undo_step() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("geometry".into()), Seg::Key("vertical".into())],
            20.0,
            Quality::Final,
        )
    });
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(20.0)
    );

    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(0.0),
        "the first guide takes over the manual correction"
    );

    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true),
        "Constrain crop stays as it was (on, its default): a guide never changes it"
    );

    // One undo restores the guide list and the manual correction.
    tap(&mut rt, "undo");
    settle(&mut rt, "undo first guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.vertical"),
        Some(20.0),
        "undo restores the manual correction zeroed by the first guide"
    );
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true),
        "and leaves Constrain crop as it was"
    );
}

#[test]
fn geometry_scale_reset_refits_in_the_same_edit() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
        set_param(s, id, &straighten, 10.0, Quality::Final);
        let fit = current_scalar(
            s,
            id,
            &[Seg::Key("geometry".into()), Seg::Key("scale".into())],
        )
        .unwrap();
        assert!(fit > 100.0, "straighten auto-fits: {fit}");
        let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];
        set_param(s, id, &scale, fit + 30.0, Quality::Final);
        // The double-tap reset path calls set_param with the Scale default.
        set_param(s, id, &scale, 100.0, Quality::Final);
        assert!(
            current_scalar(s, id, &scale).unwrap() > 100.0,
            "a Scale reset refits immediately"
        );
    });
}

#[test]
fn guided_upright_armed_blocks_the_tap_toggle() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(2.5, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
    });
    rt.frame(1.0 / 60.0);
    assert!(
        can_toggle_chrome(&rt.state),
        "the Geometry tab alone allows the tap toggle"
    );

    open_guided_panel(&mut rt, id);
    assert!(
        !can_toggle_chrome(&rt.state),
        "the tap toggle is suppressed while guide drawing is armed"
    );

    let preview = element_rect(&rt, "preview");
    let (cx, cy) = (preview[0] + preview[2] * 0.5, preview[1] + preview[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.1);
    assert!(
        rt.state.zoom.is_zoomed() && !rt.state.chrome_hidden,
        "a tap while armed must not hide the controls"
    );
    assert_eq!(guide_count(&rt, id), 0, "a tap leaves no guide behind");

    // With guides drawn but the Guided panel closed (Back), a tap off the guides toggles
    // the controls again.
    draw_guide(&mut rt, id, 0);
    assert_eq!(guide_count(&rt, id), 1);
    tap(&mut rt, &format!("guided-back-{}", id.0));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None);
    assert!(
        can_toggle_chrome(&rt.state),
        "existing guides alone do not block the tap toggle"
    );
}

#[test]
fn guided_upright_armed_still_pinches_with_two_fingers() {
    use rune::TouchPhase;
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    let (px, py) = rt.find("preview").expect("preview");

    rt.touch(1, TouchPhase::Started, px - 30.0, py, 0.0);
    rt.touch(2, TouchPhase::Started, px + 30.0, py, 0.01);
    rt.touch(1, TouchPhase::Moved, px - 80.0, py, 0.02);
    rt.touch(2, TouchPhase::Moved, px + 80.0, py, 0.03);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom.zoom > 1.8,
        "two fingers still pinch while guide drawing is armed: {}",
        rt.state.zoom.zoom
    );
    rt.touch(2, TouchPhase::Ended, px + 80.0, py, 0.04);
    rt.touch(1, TouchPhase::Ended, px - 80.0, py, 0.05);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        guide_count(&rt, id),
        0,
        "a pinch must not leave a guide behind"
    );
    assert!(
        rt.state.guide_armed,
        "Add guide stays armed through a pinch"
    );
}

fn guides_of(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    rt.state.find_instance(id).map(instance_guides).unwrap()
}

/// The hidden solved Guided Upright offsets (vertical, horizontal, rotate).
fn solved(rt: &Runtime<State>, id: InstanceId) -> [f32; 3] {
    let p = &rt.state.find_instance(id).unwrap().params;
    ["guide_vertical", "guide_horizontal", "guide_rotate"]
        .map(|k| p.get_at_as::<f32>(&format!("geometry.{k}")).unwrap())
}

fn solution_diff(a: [f32; 3], b: [f32; 3]) -> f32 {
    a.iter()
        .zip(&b)
        .map(|(x, y)| (x - y).abs())
        .fold(0.0, f32::max)
}

#[test]
fn guided_panel_adds_selects_hides_and_deletes_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    rt.frame(0.0);
    // The entry is a full-width row of the Geometry panel.
    let entry = element_rect(&rt, &format!("guides-open-{}", id.0));
    let panel = element_rect(&rt, &format!("panel-tool-{}", id.0));
    assert!(
        (entry[0] - panel[0]).abs() < 0.5 && (entry[2] - panel[2]).abs() < 0.5,
        "Guided row {entry:?} spans the panel {panel:?}"
    );

    open_guided_panel(&mut rt, id);
    assert_eq!(rt.state.guided_open, Some(id));
    assert!(rt.find(&format!("guided-back-{}", id.0)).is_some());
    assert!(
        rt.find(&format!("guides-open-{}", id.0)).is_none(),
        "the Guided panel replaces the Geometry controls"
    );
    let add = element_rect(&rt, &format!("guide-add-{}", id.0));
    assert!((add[2] - panel[2]).abs() < 0.5, "Add guide is full width");

    // Add guide arms drawing and adds nothing; a second press puts it away again.
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed, "Add guide arms drawing");
    assert!(
        guides_of(&rt, id).is_empty(),
        "no guide is dropped on the photo"
    );
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(!rt.state.guide_armed, "a second press disarms");
    // Unarmed, a drag on the photo draws nothing.
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.5, r[1] + r[3] * 0.2);
    rt.pointer_move(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.pointer_up(r[0] + r[2] * 0.5, r[1] + r[3] * 0.8);
    rt.frame(1.0 / 60.0);
    assert!(guides_of(&rt, id).is_empty(), "drawing needs Add guide");

    // Armed, press-drag-release draws one selected guide and puts drawing away; Constrain
    // crop goes on with the first guide.
    draw_guide(&mut rt, id, 0);
    assert!(!rt.state.guide_armed, "drawing a guide disarms Add guide");
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(rt.state.guide_selected, Some(0));
    assert_eq!(
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain"),
        Some(true)
    );
    rt.frame(1.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.guide_flash_until, 0.0, "the flash ends");
    let alone = solved(&rt, id);

    // A second guide, tilted the other way, is selected; picking a row in the list selects
    // and flashes it.
    draw_guide_from(&mut rt, id, 0.8, 0.76);
    assert_eq!(guides_of(&rt, id).len(), 2);
    assert_eq!(rt.state.guide_selected, Some(1));
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.guide_selected, Some(0));
    assert!(rt.state.guide_flash_until > rt.state.clock);
    rt.frame(1.0);

    // Hiding the tilted guide leaves it out of the solve; showing it brings it back.
    let with_both = solved(&rt, id);
    assert!(
        solution_diff(with_both, alone) > 1e-3,
        "the tilted guide changes the solve: {alone:?} -> {with_both:?}"
    );
    tap(&mut rt, "guide-toggle-1");
    rt.frame(0.0);
    assert!(!guides_of(&rt, id)[1].enabled, "hidden");
    assert!(
        solution_diff(solved(&rt, id), alone) < 1e-4,
        "a hidden guide is not in the solve"
    );
    tap(&mut rt, "guide-toggle-1");
    rt.frame(0.0);
    assert!(guides_of(&rt, id)[1].enabled, "shown again");
    assert!(solution_diff(solved(&rt, id), with_both) < 1e-4);

    // Delete keeps the selection on the same guide.
    tap(&mut rt, "guide-name-1");
    tap(&mut rt, "guide-delete-0");
    rt.frame(0.0);
    assert_eq!(guides_of(&rt, id).len(), 1);
    assert_eq!(
        rt.state.guide_selected,
        Some(0),
        "the selection follows its guide"
    );

    // Back returns to the Geometry controls.
    tap(&mut rt, &format!("guided-back-{}", id.0));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None);
    assert!(rt.find(&format!("guides-open-{}", id.0)).is_some());
}

#[test]
fn guide_extensions_reach_the_image_edges() {
    let img = [10.0, 20.0, 100.0, 50.0];
    let ext = guide_extensions([60.0, 40.0], [60.0, 50.0], img);
    assert_eq!(
        ext,
        vec![([60.0, 20.0], [60.0, 40.0]), ([60.0, 50.0], [60.0, 70.0])]
    );
    // A diagonal through the rect: both ends on its border.
    let ext = guide_extensions([50.0, 40.0], [55.0, 45.0], img);
    assert_eq!(ext.len(), 2);
    assert_eq!(ext[0].0, [30.0, 20.0]);
    assert_eq!(ext[1].1, [80.0, 70.0]);
    // Off the image: nothing to draw.
    assert!(guide_extensions([0.0, 0.0], [5.0, 0.0], img).is_empty());
    // A segment outside the image whose line crosses it: the extension is the line's part
    // inside the image, not the gap between the segment and the image.
    assert_eq!(
        guide_extensions([0.0, 40.0], [5.0, 40.0], img),
        vec![([10.0, 40.0], [110.0, 40.0])]
    );
    assert_eq!(
        guide_extensions([60.0, 90.0], [60.0, 80.0], img),
        vec![([60.0, 70.0], [60.0, 20.0])]
    );
    assert_eq!(dashes([0.0, 0.0], [20.0, 0.0], 6.0, 5.0).len(), 2);
}

/// The rough crop is declined when something enabled above the geometry instance would
/// make the real render differ from cutting the box out of the uncropped preview: a masked
/// entry, or a tool that reads the frame (vignette).
#[test]
fn rough_crop_declines_with_a_mask_or_frame_tool_above() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let eng = rt.state.engine.clone().unwrap();
    let vignette = eng
        .registry()
        .tool(&ToolId::new("builtin.vignette"))
        .unwrap()
        .clone();
    let exposure = eng
        .registry()
        .tool(&ToolId::new("builtin.basic"))
        .unwrap()
        .clone();
    let curve = eng
        .registry()
        .tool(&ToolId::new("builtin.tone_curve"))
        .unwrap()
        .clone();
    assert!(frame_sensitive(&vignette) && !frame_sensitive(&curve));
    // Each check treats the base as rendered from the changed record, so only the rule
    // under test (what lies above the crop) decides.
    let current = |s: &mut State| s.base_rec = s.view_record(Some(CropView::Crop(id)));
    rt.update(|s, _| {
        let rec = s.rec.as_mut().unwrap();
        let inst = rec.instance(&vignette);
        rec.stack.push(StackEntry::Tool(inst));
        current(s);
        assert!(!s.show_rough_crop(id), "a vignette above reads the frame");
        let rec = s.rec.as_mut().unwrap();
        rec.stack.pop();
        let mut m = rec.mask_stack("Mask", prism_core::Mask::default());
        let inside = rec.instance(&exposure);
        m.entries = vec![StackEntry::Tool(inside)];
        rec.stack.push(StackEntry::Masked(m));
        current(s);
        assert!(!s.show_rough_crop(id), "a masked entry above");
        let rec = s.rec.as_mut().unwrap();
        rec.stack.pop();
        // A per-pixel tone tool above changes no pixel positions.
        let inst = rec.instance(&curve);
        rec.stack.push(StackEntry::Tool(inst));
        current(s);
        assert!(
            s.show_rough_crop(id),
            "a tone tool above keeps the rough crop"
        );
    });
}

/// The guide selection and flash never outlive their guide list or the Guided panel: undo
/// of an added guide clears them, and Escape (Android Back) or closing the tool panel closes
/// it with its state.
#[test]
fn guided_selection_clears_on_undo_back_and_tab_change() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    assert_eq!(rt.state.guide_selected, Some(0));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo add", idle);
    assert_eq!(guide_count(&rt, id), 0);
    assert_eq!(rt.state.guide_selected, None, "undo cleared the selection");
    assert_eq!(rt.state.guide_flash_until, 0.0);

    // Escape (Android Back) first puts Add guide away, then returns to the Geometry
    // controls.
    draw_guide(&mut rt, id, 0);
    assert!(rt.state.guide_selected.is_some());
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert!(!rt.state.guide_armed, "Back disarmed Add guide");
    assert_eq!(
        rt.state.guided_open,
        Some(id),
        "and stayed in the Guided panel"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None, "Back left the Guided panel");
    assert_eq!(rt.state.guide_selected, None);
    assert_eq!(rt.state.guide_flash_until, 0.0);
    assert!(rt.find(&format!("guides-open-{}", id.0)).is_some());

    // Closing the whole tool panel clears it too.
    open_guided_panel(&mut rt, id);
    tap(&mut rt, "guide-name-0");
    assert_eq!(rt.state.guide_selected, Some(0));
    rt.update(|s, _| close_panels(s));
    rt.frame(0.0);
    assert_eq!(rt.state.guided_open, None, "closing left the Guided panel");
    assert_eq!(rt.state.guide_selected, None);
    assert_eq!(rt.state.guide_flash_until, 0.0);
}

/// The crop box's corner handles (and so its edges), with their touch areas, are fully
/// inside the photo stage:
/// the fit leaves room around the photo while a crop is edited.
#[test]
fn crop_handles_are_fully_inside_the_photo_stage() {
    for size in [(390.0, 844.0), (1200.0, 800.0)] {
        let mut rt = opened_at(size);
        rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
        settle(&mut rt, "geometry added", idle);
        let id = rt.state.selected.expect("geometry selected");
        rt.frame(0.0);
        settle(&mut rt, "crop view", |s| {
            idle(s) && s.base_crop_view == Some(CropView::Crop(id))
        });
        rt.frame(0.0);
        assert!(rt.find(&format!("on-canvas-{}", id.0)).is_some());
        let stage = element_rect(&rt, "preview");
        let img = rt
            .state
            .zoom
            .image_rect(stage[2], stage[3], rt.state.preview_aspect());
        // The whole touch area of each corner, not only the drawn handle.
        let r = widgets::HIT_R - 0.01;
        for [x, y] in [
            [img[0], img[1]],
            [img[0] + img[2], img[1]],
            [img[0], img[1] + img[3]],
            [img[0] + img[2], img[1] + img[3]],
        ] {
            assert!(
                x - r >= 0.0 && y - r >= 0.0 && x + r <= stage[2] && y + r <= stage[3],
                "{size:?}: handle at {x},{y} must be inside the stage {stage:?}"
            );
        }
        // The photo itself is drawn in that inset rect.
        let fit = element_rect(&rt, "preview-fit");
        assert!(
            (fit[0] - (stage[0] + img[0])).abs() < 0.5 && (fit[2] - img[2]).abs() < 0.5,
            "{size:?}: photo {fit:?} vs inset fit {img:?}"
        );
        // Leaving the crop view gives the photo the whole stage again.
        tap(&mut rt, &format!("tab-{}-geometry", id.0));
        rt.frame(0.0);
        let stage = element_rect(&rt, "preview");
        let img = rt
            .state
            .zoom
            .image_rect(stage[2], stage[3], rt.state.preview_aspect());
        assert!(
            img[0].abs() < 0.5 || img[1].abs() < 0.5,
            "{size:?}: no inset outside the crop view: {img:?}"
        );
    }
}

/// Opens Geometry on Crop & Rotate with a Free crop box `crop` (frame units) and returns
/// the instance, the stage origin and the displayed image rect.
fn open_crop(rt: &mut Runtime<State>, crop: Rect) -> (InstanceId, [f32; 2], [f32; 4]) {
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.update(|s, _| {
        let path = |k: &str| [Seg::Key("crop".into()), Seg::Key(k.into())];
        set_param_value(s, id, &path("aspect"), ParamValue::Enum(1), Quality::Final);
        set_param_value(s, id, &path("rect"), ParamValue::Rect(crop), Quality::Final);
    });
    settle(rt, "cropped", idle);
    rt.frame(0.0);
    settle(rt, "crop view render", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    let stage = element_rect(rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(stage[2], stage[3], rt.state.preview_aspect());
    (id, [stage[0], stage[1]], img)
}

fn crop_rect_of(rt: &Runtime<State>, id: InstanceId) -> Rect {
    match current_value(
        &rt.state,
        id,
        &[Seg::Key("crop".into()), Seg::Key("rect".into())],
    ) {
        Some(ParamValue::Rect(r)) => *r,
        v => panic!("crop rect: {v:?}"),
    }
}

/// The 320×200 test photo's frame in geometry units.
fn test_frame() -> Rect {
    Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0))
}

/// The stage point at the centre of crop box `r` (frame units).
fn crop_centre_on_screen(origin: [f32; 2], img: [f32; 4], r: Rect) -> (f32, f32) {
    let c = widgets::image_to_local(r.center(), test_frame(), img);
    (origin[0] + c[0], origin[1] + c[1])
}

/// The view shows crop box `id` framed: it fills the stage less the fit inset.
fn assert_framed(rt: &Runtime<State>, id: InstanceId, what: &str) {
    let (z, pan) = crate::crop_frame::framed_for(&rt.state, id).expect("a crop box");
    let zoom = &rt.state.zoom;
    assert!(
        (zoom.zoom - z).abs() < 1e-3
            && (zoom.pan[0] - pan[0]).abs() < 0.5
            && (zoom.pan[1] - pan[1]).abs() < 0.5,
        "{what}: view {} {:?}, framed {z} {pan:?}",
        zoom.zoom,
        zoom.pan
    );
}

fn geometry_scale(rt: &Runtime<State>, id: InstanceId) -> f32 {
    current_scalar(
        &rt.state,
        id,
        &[Seg::Key("geometry".into()), Seg::Key("scale".into())],
    )
    .expect("geometry.scale")
}

/// In the crop view the box fills the stage, and a one-finger drag anywhere moves the crop:
/// the photo slides under the box with the finger (so the crop moves the other way) while
/// the box stays framed. The crop keeps its size, stops at the photo's edges, and each move
/// is one edit.
#[test]
fn a_one_finger_drag_in_the_crop_view_moves_the_crop() {
    let mut rt = opened(); // 320×200: frame 1 × 0.625
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom.is_zoomed(), "the box fills the stage");
    assert_framed(&rt, id, "on entry");
    let frame = test_frame();
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let undo = rt.state.history.len(history::Dir::Undo);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 15.0, y + 5.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(x + 30.0, y + 10.0);
    rt.frame(1.0 / 60.0);
    assert_framed(&rt, id, "mid-drag: the view follows the box");
    rt.pointer_up(x + 30.0, y + 10.0);
    settle(&mut rt, "crop moved", idle);
    let r = crop_rect_of(&rt, id);
    let (dx, dy) = (
        30.0 / img[2] * frame.width(),
        10.0 / img[3] * frame.height(),
    );
    assert!(
        (r.min.x - (crop.min.x - dx)).abs() < 1e-3 && (r.min.y - (crop.min.y - dy)).abs() < 1e-3,
        "the photo followed the finger, the crop went the other way: {r:?}"
    );
    assert!((r.width() - crop.width()).abs() < 1e-4 && (r.height() - crop.height()).abs() < 1e-4);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo + 1,
        "one edit"
    );
    assert_framed(&rt, id, "after the move");

    // Anywhere: a press outside the box (below it, clear of the handles) moves it too, and
    // far enough it stops at the photo's edges.
    rt.frame(0.0);
    let stage = element_rect(&rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(stage[2], stage[3], rt.state.preview_aspect());
    let tl = widgets::image_to_local(r.min, frame, img);
    let br = widgets::image_to_local(r.max, frame, img);
    let below = (br[1] + stage[3]) * 0.5;
    assert!(
        below - br[1] > widgets::HIT_R * 2.0,
        "room below the box: {br:?} in {stage:?}"
    );
    let (x, y) = (stage[0] + tl[0] + (br[0] - tl[0]) * 0.25, stage[1] + below);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 2000.0, y - 2000.0);
    rt.pointer_up(x - 2000.0, y - 2000.0);
    settle(&mut rt, "crop clamped", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        (r.max.x - frame.width()).abs() < 1e-4 && (r.max.y - frame.height()).abs() < 1e-4,
        "clamped to the frame: {r:?}"
    );
    assert!((r.width() - crop.width()).abs() < 1e-4);
    assert_framed(&rt, id, "after the clamped move");
}

/// In the crop view a hold or a double-tap does nothing: no original, no zoom, no edit.
#[test]
fn hold_and_double_tap_in_the_crop_view_do_nothing() {
    // A stage narrower than the 320 px photo, so a double-tap zoom would be a real zoom.
    let mut rt = opened_at((260.0, 600.0));
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let undo = rt.state.history.len(history::Dir::Undo);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), view, "no zoom");

    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 1.0, y);
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
        assert!(!rt.state.holding_original, "a hold shows no original");
    }
    rt.pointer_up(x + 1.0, y);
    settle(&mut rt, "hold", idle);
    assert_eq!((rt.state.zoom.zoom, rt.state.zoom.pan), view);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop did not move");
    assert_eq!(rt.state.history.len(history::Dir::Undo), undo, "no edit");
}

/// A pinch in the crop view resizes the crop about its centre, keeping its aspect:
/// spreading the fingers zooms the photo in under the box (a tighter crop), pinching
/// zooms back out. The box stays framed.
#[test]
fn a_pinch_in_the_crop_view_resizes_the_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let view_before = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let (x, y) = rt.find("preview").expect("preview");
    let pinch = |rt: &mut Runtime<State>, delta: f32| {
        rt.frame(1.0);
        rt.magnify_event(MagnifyEvent::new(delta).at(x, y).phase(GesturePhase::Began));
        rt.frame(1.0 / 60.0);
        rt.magnify_event(MagnifyEvent::new(0.0).at(x, y).phase(GesturePhase::Ended));
        settle(rt, "pinch", idle);
    };
    pinch(&mut rt, 0.25);
    let r = crop_rect_of(&rt, id);
    let tol = 1e-4;
    assert!(
        (r.width() - crop.width() / 1.25).abs() < tol
            && (r.height() - crop.height() / 1.25).abs() < tol,
        "spreading tightened the crop: {crop:?} -> {r:?}"
    );
    assert!(
        (r.center().x - crop.center().x).abs() < tol
            && (r.center().y - crop.center().y).abs() < tol,
        "about its centre"
    );
    assert_framed(&rt, id, "after the pinch");
    assert!(rt.state.zoom.zoom > view_before.0, "the photo is larger");

    pinch(&mut rt, -0.2);
    let back = crop_rect_of(&rt, id);
    assert!(
        (back.width() - crop.width()).abs() < tol && (back.height() - crop.height()).abs() < tol,
        "pinching in grows the crop back: {r:?} -> {back:?}"
    );
    assert_framed(&rt, id, "after the second pinch");
}

/// The drawn size of element `key` (its width; handles are round).
fn drawn_w(rt: &Runtime<State>, key: &str) -> f32 {
    rt.presented(key)
        .unwrap_or_else(|| panic!("no element `{key}`"))
        .0[2]
}

/// On-photo handles and lines keep their size on screen while a pinch scales the photo
/// under them: the crop view's corner handles and outline, and Guided Upright's guide
/// endpoints and lines. A line layer is drawn at the scaled photo's size (so it follows the
/// photo) without being scaled itself (so its strokes keep their width).
#[test]
fn on_photo_handles_and_lines_keep_their_size_during_a_pinch() {
    let size = 2.0 * (widgets::HANDLE_R + 1.0);
    let check = |rt: &mut Runtime<State>, handle: &str, lines: &str, at: (f32, f32), what: &str| {
        let stage = drawn_w(rt, lines);
        assert!((drawn_w(rt, handle) - size).abs() < 0.5, "{what}: at rest");
        let photo = drawn_w(rt, "preview-fit");
        rt.frame(1.0);
        rt.magnify_event(MagnifyEvent::new(0.3).at(at.0, at.1).phase(GesturePhase::Began));
        rt.frame(1.0 / 60.0);
        rt.magnify_event(MagnifyEvent::new(0.2).at(at.0, at.1).phase(GesturePhase::Moved));
        rt.frame(1.0 / 60.0);
        let k = rt.state.zoom_live_scale.get();
        assert!(k > 1.2, "{what}: the photo scales live ({k})");
        assert!(
            drawn_w(rt, "preview-fit") > photo * 1.2,
            "{what}: the drawn sizes include the live scale"
        );
        let w = drawn_w(rt, handle);
        assert!(
            (w - size).abs() < 0.5,
            "{what}: the handle is {w} wide mid-pinch, {size} at rest"
        );
        let lw = drawn_w(rt, lines);
        assert!(
            (lw - stage * k).abs() < 1.0,
            "{what}: the line layer is {lw} wide: the stage {stage} at the live scale {k}, \
             drawn unscaled"
        );
        rt.magnify_event(MagnifyEvent::new(0.0).at(at.0, at.1).phase(GesturePhase::Ended));
        settle(rt, "pinch", idle);
        rt.frame(0.0);
        // The zoomed view may leave the handle off screen (a guide's then has none).
        if let Some((r, _)) = rt.presented(handle) {
            assert!((r[2] - size).abs() < 0.5, "{what}: after");
        }
    };

    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    let at = rt.find("preview").expect("preview");
    check(
        &mut rt,
        &format!("handle-{}-0", id.0),
        &format!("on-canvas-lines-{}", id.0),
        at,
        "crop corner",
    );

    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 1, "the guide was drawn");
    let at = rt.find("preview").expect("preview");
    check(
        &mut rt,
        "guide-handle-0",
        &format!("guide-lines-{}", id.0),
        at,
        "guide endpoint",
    );
}

/// Zoomed in the crop view, the sharp (target-level) tiles render only once the user is
/// done: after a crop move ends plus a short pause, and not while a new touch holds the
/// view. Coarser tiles show in the meantime.
#[test]
fn the_crop_view_renders_sharp_tiles_once_the_user_is_done() {
    let mut rt = big_opened(); // 1800×900: frame 1 × 0.5
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, origin, img) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let aspect = rt.state.preview_aspect();
    let pyramid = tiles::Pyramid::new(rt.state.base_frame_px);
    assert!(
        pyramid.target_level(rt.state.zoom.displayed_width_px(aspect)) > 0,
        "zoomed past the coarsest tile level"
    );
    let (cx, cy) = crop_centre_on_screen(origin, img, crop);
    let wait = |rt: &mut Runtime<State>, secs: f64| {
        let mut t = 0.0;
        while t < secs {
            rt.frame(1.0 / 60.0);
            std::thread::sleep(std::time::Duration::from_millis(10));
            t += 1.0 / 60.0;
        }
    };

    // A crop move: once it ends, only coarser tiles render until the view has settled.
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.crop_settle, Some(f64::INFINITY), "held while touching");
    rt.pointer_up(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.crop_settle.is_some_and(f64::is_finite),
        "settling after the release"
    );
    wait(&mut rt, CROP_SETTLE_SECS * 0.6);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles before the pause ends"
    );

    // Touching again before then holds them back for as long as the finger stays down.
    let (cx, cy) = crop_centre_on_screen(origin, img, crop_rect_of(&rt, id));
    rt.pointer_down(cx, cy);
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.crop_settle, Some(f64::INFINITY), "a touch holds again");
    wait(&mut rt, CROP_SETTLE_SECS * 3.0);
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles while touching"
    );
    rt.pointer_up(cx, cy);
    settle(&mut rt, "settled", idle);
    assert!(
        rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "sharp tiles once settled"
    );
}

/// The coarse tiles shown while the crop view settles never set off the gesture-end
/// fallback render, which would cancel and restart the sharp batch.
#[test]
fn settling_crop_tiles_do_not_restart_the_sharp_render() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, origin, img) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let (cx, cy) = crop_centre_on_screen(origin, img, crop_rect_of(&rt, id));
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_move(cx + 30.0, cy + 10.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx + 30.0, cy + 10.0);
    let log_from = rt.state.applied_tile_log.len();
    settle_checking(&mut rt, "settled", idle, |rt, step| {
        assert!(
            !rt.state.settle.is_pending(),
            "step {step}: the gesture-end fallback was requested"
        );
    });
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
    let log = &rt.state.applied_tile_log[log_from..];
    assert!(
        log.iter().any(|(_, _, _, coarse)| *coarse),
        "coarse tiles showed while settling: {log:?}"
    );
}

/// A panel control held still in the zoomed crop view (a Straighten drag paused, the finger
/// still down) keeps the sharp tiles back until it is released.
#[test]
fn a_held_crop_panel_control_holds_the_sharp_tiles() {
    let mut rt = big_opened();
    let crop = Rect::new(Pt::new(0.42, 0.2), Pt::new(0.52, 0.25));
    let (id, _, _) = open_crop(&mut rt, crop);
    settle(&mut rt, "sharp tiles", |s| {
        idle(s) && s.visible_tiles_fresh(tiles::TileNamespace::Edited)
    });
    let key = param_key(id, &[Seg::Key("crop".into()), Seg::Key("straighten".into())]);
    reveal_in_panel(&mut rt, &key);
    let (cx, cy) = rt.find(&key).expect("Straighten");
    rt.frame(1.0);
    rt.pointer_down(cx - 60.0, cy);
    rt.pointer_move(cx - 30.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx - 20.0, cy);
    rt.frame(1.0 / 60.0);
    assert!(history::gesture_live(&rt.state), "the Straighten drag is live");
    for _ in 0..((CROP_SETTLE_SECS * 3.0 * 60.0) as usize) {
        rt.frame(1.0 / 60.0);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(rt.state.crop_settle.is_some(), "still held while the finger is down");
    assert!(
        !rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited),
        "no sharp tiles while the control is held"
    );
    rt.pointer_up(cx - 20.0, cy);
    settle(&mut rt, "released", idle);
    assert!(rt.state.visible_tiles_fresh(tiles::TileNamespace::Edited));
}

/// After a corner drag resizes the box, the view animates so the box fills the stage again.
#[test]
fn the_crop_view_reframes_the_box_after_a_resize() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom.zoom;
    let tl = widgets::image_to_local(crop.min, test_frame(), img);
    let (hx, hy) = (origin[0] + tl[0], origin[1] + tl[1]);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.zoom.zoom, zoom_before,
        "the view holds still while the handle drags"
    );
    rt.pointer_up(hx + 40.0, hy + 20.0);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.zoom_anim.is_some(),
        "the view animates to the resized box"
    );
    settle(&mut rt, "reframed", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() < crop.width() - 0.01, "the handle shrank the box");
    assert!(
        rt.state.zoom.zoom > zoom_before,
        "the smaller box fills the stage"
    );
    assert_framed(&rt, id, "after the resize");
}

/// Under Straighten with Constrain crop, Scale stays put while the crop moves (no zoom under
/// the finger) and refits on release: a box moved back toward the centre zooms out.
#[test]
fn a_crop_move_under_constrain_refits_scale_on_release() {
    let mut rt = opened();
    let frame = test_frame();
    let h = frame.height();
    // A square near the top-left corner needs more zoom under the tilt than a centred one.
    let m = 0.02 * h;
    let crop = Rect::new(Pt::new(m, m), Pt::new(m + 0.5 * h, m + 0.5 * h));
    let (id, _, _) = open_crop(&mut rt, crop);
    rt.update(|s, _| {
        let path = |a: &str, b: &str| [Seg::Key(a.into()), Seg::Key(b.into())];
        set_param_value(
            s,
            id,
            &path("crop", "straighten"),
            ParamValue::Float(10.0),
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &path("geometry", "constrain"),
            ParamValue::Bool(true),
            Quality::Final,
        );
        set_param_value(
            s,
            id,
            &path("crop", "rect"),
            ParamValue::Rect(crop),
            Quality::Final,
        );
    });
    settle(&mut rt, "constrained", idle);
    rt.frame(0.0);
    let scale = geometry_scale(&rt, id);
    assert!(scale > 100.0, "Constrain zoomed in for the tilt: {scale}");
    let before = crop_rect_of(&rt, id);

    // Move the crop toward the centre (the finger goes up-left): Scale holds through the
    // drag.
    let (x, y) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let d = -15.0 * step as f32;
        rt.pointer_move(x + d, y + 0.5 * d);
        rt.frame(1.0 / 60.0);
        assert_eq!(
            geometry_scale(&rt, id),
            scale,
            "Scale holds during the move"
        );
    }
    let moving = crop_rect_of(&rt, id);
    assert!(
        moving.center().x > before.center().x + 0.01,
        "the crop moved toward the centre: {before:?} -> {moving:?}"
    );
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "released", idle);
    let after = geometry_scale(&rt, id);
    assert!(
        after < scale - 0.1,
        "the release refits Scale for the more central box: {scale} -> {after}"
    );
    // The stored Scale is the refit for the stored box.
    let mut rec = rt.state.rec.clone().unwrap();
    let eng = rt.state.engine.clone().unwrap();
    let r = crop_rect_of(&rt, id);
    eng.set_param(
        &mut rec,
        id,
        &ParamPath::parse("crop.rect"),
        ParamValue::Rect(r),
    )
    .unwrap();
    assert_eq!(
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale"),
        Some(after)
    );
}

/// Leaving a zoomed crop view still shows the rough crop at once: the view resets to fit
/// and the box's pixels are cut from the uncropped preview before the render lands.
#[test]
fn leaving_a_zoomed_crop_view_shows_the_rough_crop() {
    let mut rt = opened(); // 320×200 at full resolution
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(
        rt.state.zoom.is_zoomed(),
        "the crop view is zoomed on its box"
    );
    assert_eq!(rt.state.preview.size(), (320, 200), "crop view: uncropped");
    rt.update(|s, _| close_panels(s));
    rt.frame(1.0 / 60.0);
    assert_eq!(crop_view(&rt.state), None);
    assert!(!rt.state.zoom.is_zoomed(), "back to fit");
    assert_eq!(
        rt.state.preview.size(),
        (160, 128),
        "the rough crop shows at once"
    );
    settle(&mut rt, "cropped render", idle);
    assert_eq!(rt.state.preview.size(), (160, 128));
    assert!(rt.state.find_instance(id).is_some());
}

/// The screen position (window points) of frame point `pt` in the current view.
fn crop_point_on_screen(rt: &Runtime<State>, pt: Pt) -> [f32; 2] {
    let stage = element_rect(rt, "preview");
    let img = rt
        .state
        .zoom
        .image_rect(stage[2], stage[3], rt.state.preview_aspect());
    let l = widgets::image_to_local(pt, test_frame(), img);
    [stage[0] + l[0], stage[1] + l[1]]
}

/// A real two-finger pinch that starts while one finger moves the crop keeps the move (the
/// second finger cancels the drag, which commits it) and then resizes the crop.
#[test]
fn a_second_finger_keeps_a_crop_move_and_pinches() {
    use rune::TouchPhase;
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.3, 0.2), Pt::new(0.6, 0.4));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.touch(1, TouchPhase::Started, x, y, 0.0);
    rt.touch(1, TouchPhase::Moved, x + 15.0, y + 5.0, 0.02);
    rt.touch(1, TouchPhase::Moved, x + 30.0, y + 10.0, 0.04);
    rt.frame(1.0 / 60.0);
    let moved = crop_rect_of(&rt, id);
    assert!(
        moved.min.x < crop.min.x - 0.01,
        "the first finger moved the crop: {moved:?}"
    );
    rt.touch(2, TouchPhase::Started, x + 30.0, y + 70.0, 0.06);
    rt.frame(1.0 / 60.0);
    rt.touch(1, TouchPhase::Moved, x + 30.0, y - 20.0, 0.08);
    rt.touch(2, TouchPhase::Moved, x + 30.0, y + 100.0, 0.10);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, x + 30.0, y + 100.0, 0.12);
    rt.touch(1, TouchPhase::Ended, x + 30.0, y - 20.0, 0.14);
    settle(&mut rt, "pinched", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        (r.center().x - moved.center().x).abs() < 0.01
            && (r.center().y - moved.center().y).abs() < 0.01,
        "the move was kept: {moved:?} -> {r:?}"
    );
    assert!(
        r.width() < moved.width() - 0.01,
        "spreading tightened the crop: {moved:?} -> {r:?}"
    );
    assert!(
        (r.width() / r.height() - crop.width() / crop.height()).abs() < 1e-3,
        "the pinch kept the aspect"
    );
    assert_framed(&rt, id, "after the pinch");

    // The same from a corner handle: the resize is kept, then the pinch.
    let resized_from = r;
    let [hx, hy] = crop_point_on_screen(&rt, r.min);
    rt.frame(1.0);
    rt.touch(3, TouchPhase::Started, hx, hy, 2.0);
    rt.touch(3, TouchPhase::Moved, hx + 20.0, hy + 10.0, 2.02);
    rt.touch(3, TouchPhase::Moved, hx + 40.0, hy + 20.0, 2.04);
    rt.frame(1.0 / 60.0);
    let resized = crop_rect_of(&rt, id);
    assert!(
        resized.min.x > resized_from.min.x + 0.005,
        "the handle moved the corner: {resized_from:?} -> {resized:?}"
    );
    let (cx, cy) = rt.find("preview").expect("preview");
    rt.touch(4, TouchPhase::Started, cx + 60.0, cy + 60.0, 2.06);
    rt.frame(1.0 / 60.0);
    rt.touch(3, TouchPhase::Moved, hx, hy, 2.08);
    rt.touch(4, TouchPhase::Moved, cx + 100.0, cy + 100.0, 2.10);
    rt.frame(1.0 / 60.0);
    rt.touch(4, TouchPhase::Ended, cx + 100.0, cy + 100.0, 2.12);
    rt.touch(3, TouchPhase::Ended, hx, hy, 2.14);
    settle(&mut rt, "pinched after resize", idle);
    let after = crop_rect_of(&rt, id);
    assert!(
        after.width() < resized.width() - 0.005,
        "the resize was kept and the pinch tightened it: {resized:?} -> {after:?}"
    );
}

/// Near the photo's top edge a 3:2 box on a tall stage stays centred on screen: the view
/// pans as far as needed, so the photo slides under the box instead of the box moving.
#[test]
fn a_crop_moved_to_the_photo_edge_stays_centred() {
    let mut rt = opened(); // tall stage
    let crop = Rect::new(Pt::new(0.275, 0.16), Pt::new(0.725, 0.46));
    let (id, origin, img) = open_crop(&mut rt, crop);
    let stage = element_rect(&rt, "preview");
    let centre = [stage[0] + stage[2] * 0.5, stage[1] + stage[3] * 0.5];
    let (x, y) = crop_centre_on_screen(origin, img, crop);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=10 {
        rt.pointer_move(x, y + 40.0 * step as f32);
        rt.frame(1.0 / 60.0);
        let c = crop_point_on_screen(&rt, crop_rect_of(&rt, id).center());
        assert!(
            (c[0] - centre[0]).abs() < 1.0 && (c[1] - centre[1]).abs() < 1.0,
            "step {step}: the box stays centred on screen: {c:?} vs {centre:?}"
        );
    }
    rt.pointer_up(x, y + 400.0);
    settle(&mut rt, "moved to the edge", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.min.y.abs() < 1e-4, "the crop reached the top edge: {r:?}");
    let c = crop_point_on_screen(&rt, r.center());
    assert!(
        (c[0] - centre[0]).abs() < 1.0 && (c[1] - centre[1]).abs() < 1.0,
        "framed centred at the edge: {c:?} vs {centre:?}"
    );
}

/// The crop view shows no reset-zoom pill (it would cover the bottom-right handle), and a
/// press on that corner drags it.
#[test]
fn the_crop_view_has_no_reset_zoom_and_its_bottom_right_corner_drags() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom.is_zoomed());
    assert!(rt.find("reset-zoom").is_none(), "no reset-zoom pill");
    let [x, y] = crop_point_on_screen(&rt, crop.max);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x - 20.0, y - 10.0);
    rt.pointer_move(x - 40.0, y - 20.0);
    rt.pointer_up(x - 40.0, y - 20.0);
    settle(&mut rt, "corner drag", idle);
    let r = crop_rect_of(&rt, id);
    assert!(
        r.max.x < crop.max.x - 0.01 && r.min == crop.min,
        "the bottom-right corner moved: {r:?}"
    );
}

/// Entering the crop view on a small crop frames it fully once the uncropped base lands
/// (the zoom limit comes from the uncropped frame, not the cropped one shown before).
#[test]
fn entering_the_crop_view_frames_a_small_crop() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.2), Pt::new(0.6, 0.4));
    let (id, _, _) = open_crop(&mut rt, crop);
    tap(&mut rt, &format!("tab-{}-geometry", id.0));
    settle(&mut rt, "geometry tab", |s| {
        idle(s) && s.base_crop_view == crop_view(s)
    });
    tap(&mut rt, &format!("tab-{}-crop", id.0));
    settle(&mut rt, "crop view again", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    assert_framed(&rt, id, "a small crop on entry");
    assert!(
        rt.state.zoom.zoom > 4.0,
        "zoomed to the box: {}",
        rt.state.zoom.zoom
    );
}

/// A double-tap on a crop handle does nothing in the crop view.
#[test]
fn double_tapping_a_crop_handle_does_nothing() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.8, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    let undo = rt.state.history.len(history::Dir::Undo);
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(0.05);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(&mut rt, "double-tap", idle);
    assert_eq!(crop_rect_of(&rt, id), crop, "the crop was not reset");
    assert_eq!(rt.state.history.len(history::Dir::Undo), undo, "no edit");
}

/// Growing the box with a corner handle zooms the view out live, so the dragged handle
/// stays on the stage; the release frames the box again.
#[test]
fn growing_the_crop_with_a_corner_keeps_the_handle_on_screen() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.4, 0.25), Pt::new(0.6, 0.375));
    let (id, _, _) = open_crop(&mut rt, crop);
    let zoom_before = rt.state.zoom.zoom;
    let stage = element_rect(&rt, "preview");
    let [x, y] = crop_point_on_screen(&rt, crop.min);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for step in 1..=4 {
        let d = -15.0 * step as f32;
        rt.pointer_move(x + d, y + d * 0.5);
        rt.frame(1.0 / 60.0);
        let r = crop_rect_of(&rt, id);
        let h = crop_point_on_screen(&rt, r.min);
        assert!(
            h[0] >= stage[0] - 0.5 && h[1] >= stage[1] - 0.5,
            "step {step}: the handle {h:?} stays on the stage {stage:?}"
        );
    }
    assert!(
        rt.state.zoom.zoom < zoom_before - 0.05,
        "the view zoomed out live: {zoom_before} -> {}",
        rt.state.zoom.zoom
    );
    rt.pointer_up(x - 60.0, y - 30.0);
    settle(&mut rt, "grown", idle);
    let r = crop_rect_of(&rt, id);
    assert!(r.width() > crop.width() + 0.01, "the box grew: {r:?}");
    assert_framed(&rt, id, "after growing");
}

/// An edit in the zoomed crop view renders tiles, not the uncropped base, so leaving right
/// after it shows no rough crop cut from the stale base.
#[test]
fn no_rough_crop_from_a_stale_base() {
    let mut rt = opened();
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert!(rt.state.zoom.is_zoomed());
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &[Seg::Key("crop".into()), Seg::Key("straighten".into())],
            ParamValue::Float(5.0),
            Quality::Final,
        );
        assert!(!s.show_rough_crop(id), "the base predates the Straighten");
        close_panels(s);
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(crop_view(&rt.state), None);
    assert_eq!(
        rt.state.base_crop_view,
        Some(CropView::Crop(id)),
        "the uncropped base stays until the real render lands"
    );
    settle(&mut rt, "cropped render", idle);
    assert_eq!(rt.state.base_crop_view, None);
}

/// With four guides after a redo while Add guide is on, the hint shows the count, not the
/// drawing prompt, and a drag draws nothing.
#[test]
fn add_guide_hint_at_four_guides_after_redo() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for n in 0..GUIDE_MAX {
        draw_guide(&mut rt, id, n);
    }
    assert!(!rt.state.guide_armed, "each guide puts Add guide away");
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX - 1);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    assert!(rt.state.guide_armed);
    tap(&mut rt, "redo");
    settle(&mut rt, "redo", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), GUIDE_MAX);
    let t = texts(&rt);
    assert!(
        t.iter().any(|t| t == &format!("{GUIDE_MAX}/{GUIDE_MAX}"))
            && !t.iter().any(|t| t == "Drag on the photo along an edge"),
        "{t:?}"
    );
}

/// Whether switch `key` shows on (its knob at the track's right end, once it has moved).
fn switch_on(rt: &mut Runtime<State>, key: &str) -> bool {
    rt.frame(1.0);
    let row = element_rect(rt, key);
    let knob = element_rect(rt, &format!("{key}-knob"));
    knob[0] + knob[2] * 0.5 > row[0] + row[2] - 25.0
}

/// The Guided panel ends with the Geometry tab's Constrain crop switch, the same setting:
/// on by default, switchable before any guide, and a guide never changes it. Guided Upright
/// honours it: on, Scale fits so no corners are empty; off, Scale is 100 %. The panel shows
/// the edit itself, cropped.
#[test]
fn guided_panel_constrain_crop_toggle() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert_eq!(crop_view(&rt.state), None, "the Guided panel shows the cropped edit");
    let path = [Seg::Key("geometry".into()), Seg::Key("constrain".into())];
    let toggle = param_key(id, &path);
    let get = |rt: &Runtime<State>| {
        let p = &rt.state.find_instance(id).unwrap().params;
        (
            p.get_at_as::<bool>("geometry.constrain").unwrap_or(false),
            p.get_at_as::<f32>("geometry.scale").unwrap_or(100.0),
        )
    };
    // On by default, and switchable before the first guide.
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off before a guide", idle);
    assert!(!switch_on(&mut rt, &toggle) && guide_count(&rt, id) == 0);

    // A strongly tilted guide: correcting it leaves empty corners at 100 %, and the guide
    // leaves the switch off.
    draw_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "guide", idle);
    rt.frame(0.0);
    // Last in the panel, under the guide rows.
    let t = element_rect(&rt, &toggle);
    let last_row = element_rect(&rt, "guide-row-0");
    assert!(t[1] > last_row[1], "the switch {t:?} follows the guides {last_row:?}");
    let panel = element_rect(&rt, &format!("panel-guided-{}", id.0));
    assert!(
        (t[1] + t[3] - (panel[1] + panel[3])).abs() < 1.0,
        "the switch {t:?} ends the panel {panel:?}"
    );
    assert_eq!(get(&rt), (false, 100.0), "off: 100 %, empty corners allowed");
    assert!(!switch_on(&mut rt, &toggle), "the guide did not turn it on");

    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain on", idle);
    let (on, fit) = get(&rt);
    assert!(on && fit > 100.5, "on: Scale fits {fit}");
    assert!(switch_on(&mut rt, &toggle));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off", idle);
    assert_eq!(get(&rt), (false, 100.0), "off again: 100 %");
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain on again", idle);
    assert_eq!(get(&rt), (true, fit), "on again: the same fit");

    // The Geometry tab's switch is the same setting.
    tap(&mut rt, &format!("guided-back-{}", id.0));
    settle(&mut rt, "geometry tab", idle);
    assert!(switch_on(&mut rt, &toggle));
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off from the tab", idle);
    assert_eq!(get(&rt), (false, 100.0));
}

/// Constrain crop switches off on the Geometry tab without touching a slider; Crop &
/// Rotate then straightens without zooming, and a later Geometry edit leaves it off.
#[test]
fn constrain_switches_off_before_any_geometry_edit_and_stays_off() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let toggle = param_key(id, &[Seg::Key("geometry".into()), Seg::Key("constrain".into())]);
    assert!(switch_on(&mut rt, &toggle), "on by default");
    tap(&mut rt, &toggle);
    settle(&mut rt, "off", idle);
    assert!(!switch_on(&mut rt, &toggle));
    rt.update(|s, _| {
        let straighten = [Seg::Key("crop".into()), Seg::Key("straighten".into())];
        set_param(s, id, &straighten, 10.0, Quality::Final);
    });
    settle(&mut rt, "straighten", idle);
    let scale = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    assert_eq!(scale(&rt), 100.0, "straighten leaves empty corners");
    let vertical = [Seg::Key("geometry".into()), Seg::Key("vertical".into())];
    reveal_in_panel(&mut rt, &param_key(id, &vertical));
    rt.frame(0.0);
    let (cx, cy) = rt.find(&param_key(id, &vertical)).expect("Vertical slider");
    rt.frame(1.0);
    rt.pointer_down(cx - 80.0, cy);
    rt.pointer_move(cx - 60.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(cx - 20.0, cy);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(cx - 20.0, cy);
    settle(&mut rt, "vertical", idle);
    rt.frame(0.0);
    let p = &rt.state.find_instance(id).unwrap().params;
    assert_ne!(p.get_at_as::<f32>("geometry.vertical"), Some(0.0), "Vertical moved");
    assert_eq!(p.get_at_as::<bool>("geometry.constrain"), Some(false));
    assert_eq!(scale(&rt), 100.0);
    assert!(!switch_on(&mut rt, &toggle), "still off");
}

/// In the Guided panel (the cropped result) an endpoint off screen gets its handle where
/// its guide leaves the photo: a tap there keeps the guide; a drag moves that endpoint under
/// the finger. Here a Scale raised by hand pushes the ends of a long guide off the view.
#[test]
fn guide_endpoints_off_the_cropped_view_get_edge_handles() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    // Nearly the photo's full height, tilted: with Constrain's fit its ends leave the view.
    let (_, _, _, img) = guide_mapping(&rt, id);
    let preview = element_rect(&rt, "preview");
    let (x0, x1) = (img[0] + img[2] * 0.3, img[0] + img[2] * 0.38);
    let (y0, y1) = (img[1] + 1.0, img[1] + img[3] - 1.0);
    tap(&mut rt, &format!("guide-add-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(preview[0] + x0, preview[1] + y0);
    rt.pointer_move(preview[0] + x1, preview[1] + y1);
    rt.pointer_up(preview[0] + x1, preview[1] + y1);
    rt.frame(1.0 / 60.0);
    press_done(&mut rt, id);
    settle(&mut rt, "guide", idle);
    assert_eq!(guide_count(&rt, id), 1);
    rt.update(|s, _| {
        let scale = [Seg::Key("geometry".into()), Seg::Key("scale".into())];
        set_param(s, id, &scale, 200.0, Quality::Final);
    });
    settle(&mut rt, "scaled", idle);
    rt.frame(0.0);
    let (a, _) = first_guide_segment(&rt, id);
    let (_, _, _, img) = guide_mapping(&rt, id);
    let top = preview[1] + img[1].max(0.0);
    assert!(a[1] < top - 5.0, "the start {a:?} is above the photo (top {top})");
    let h = handle_centre(&rt, "guide-handle-0");
    assert!(
        (h[1] - top).abs() < 0.5,
        "its handle {h:?} sits on the photo's top edge {top}"
    );
    let before = guides_of(&rt, id);
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_up(h[0], h[1]);
    settle(&mut rt, "tap", idle);
    assert_eq!(guides_of(&rt, id), before, "a tap keeps the true endpoint");
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 6.0, h[1] + 20.0);
    rt.pointer_up(h[0] + 6.0, h[1] + 20.0);
    press_done(&mut rt, id);
    settle(&mut rt, "drag", idle);
    let after = guides_of(&rt, id);
    assert_eq!(after.len(), 1);
    assert_ne!(after[0].start, before[0].start, "the drag moved the start");
    assert_eq!(after[0].end, before[0].end, "and only the start");
}

/// Add guide arms one guide: drawing it disarms, a further drag draws nothing until Add
/// guide is tapped again, and each tap then draws exactly one more.
#[test]
fn add_guide_arms_one_guide_per_tap() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let add = format!("guide-add-{}", id.0);
    let drag = |rt: &mut Runtime<State>, x: f32| {
        let r = element_rect(rt, &format!("guide-canvas-{}", id.0));
        rt.frame(1.0);
        rt.pointer_down(r[0] + r[2] * x, r[1] + r[3] * 0.2);
        rt.pointer_move(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.pointer_up(r[0] + r[2] * (x + 0.02), r[1] + r[3] * 0.8);
        rt.frame(1.0 / 60.0);
        press_done(rt, id);
    };
    for n in 0..2 {
        tap(&mut rt, &add);
        assert!(rt.state.guide_armed, "tap {n} arms drawing");
        drag(&mut rt, 0.2 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "one guide per tap");
        assert!(!rt.state.guide_armed, "guide {n} puts drawing away");
        // Without another tap, a drag off the guides draws nothing.
        drag(&mut rt, 0.35 + 0.3 * n as f32);
        assert_eq!(guide_count(&rt, id), n + 1, "drawing needs another tap");
    }
}

/// A box that cannot move (it fills the frame) never starts a move or writes an edit.
#[test]
fn dragging_a_full_frame_crop_box_writes_nothing() {
    let mut rt = opened();
    let full = Rect::new(Pt::new(0.0, 0.0), Pt::new(1.0, 200.0 / 320.0));
    let (id, origin, img) = open_crop(&mut rt, full);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.history.len(history::Dir::Undo);
    let (x, y) = crop_centre_on_screen(origin, img, full);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
    assert!(rt.state.canvas_drag.is_none());

    // The same for an untouched crop (its stored rect is the full-frame default).
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let id = rt.state.selected.expect("geometry selected");
    rt.frame(0.0);
    settle(&mut rt, "crop view", |s| {
        idle(s) && s.base_crop_view == Some(CropView::Crop(id))
    });
    rt.frame(0.0);
    let before = crop_rect_of(&rt, id);
    let undo = rt.state.history.len(history::Dir::Undo);
    let (x, y) = rt.find("preview").expect("preview");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.pointer_move(x + 20.0, y + 10.0);
    rt.pointer_move(x + 40.0, y + 20.0);
    rt.pointer_up(x + 40.0, y + 20.0);
    settle(&mut rt, "drag", idle);
    assert_eq!(crop_rect_of(&rt, id), before);
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo,
        "no no-op undo step"
    );
}

/// Leaving the crop view shows the crop at once from the uncropped preview on screen,
/// before the cropped frame renders; the render then replaces it with matching pixels.
#[test]
fn committing_a_crop_shows_the_cropped_preview_at_once() {
    let mut rt = opened(); // 320×200 at full resolution
    let crop = Rect::new(Pt::new(0.2, 0.1), Pt::new(0.7, 0.5));
    let (id, _, _) = open_crop(&mut rt, crop);
    assert_eq!(rt.state.preview.size(), (320, 200), "crop view: uncropped");
    let geometry_tab = rt
        .state
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .params
        .iter()
        .position(|p| p.key == "geometry")
        .unwrap();
    rt.update(|s, _| {
        s.tabs.insert(id, geometry_tab);
        assert_eq!(crop_view(s), None);
        assert!(s.show_rough_crop(id), "the rough crop applies");
        assert_eq!(s.base_crop_view, None);
        assert_eq!(s.frame_px, (160, 128));
    });
    let (w, h, rough) = rt.state.preview.to_rgba().unwrap();
    assert_eq!((w, h), (160, 128), "the crop box's share of the preview");
    // Committing for real (the next poll) renders the cropped frame.
    rt.update(|s, _| s.shown_crop_view = Some(CropView::Crop(id)));
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "cropped render", idle);
    let (fw, fh, real) = rt.state.preview.to_rgba().unwrap();
    assert_eq!((fw, fh), (160, 128));
    let diff = rough
        .iter()
        .zip(&real)
        .map(|(a, b)| a.abs_diff(*b) as u64)
        .sum::<u64>() as f64
        / rough.len() as f64;
    assert!(
        diff < 2.0,
        "the rough crop shows what the render does: {diff}"
    );

    // A crop that is not the last frame change (here: not shown uncropped) is not guessed.
    rt.update(|s, _| assert!(!s.show_rough_crop(id)));
}

/// Color Grading's wheel group and Tone Curve's curve group show whole, without scrolling, in a
/// panel capped at a third of the window, with every touch target at least 48 points.
#[test]
fn wheel_and_curve_groups_fit_a_third_of_phone_windows() {
    for size in [(390.0, 844.0), (360.0, 640.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let cap = (size.1 / 3.0).floor() + 0.5;
        let inside = |rt: &Runtime<State>, what: &str, top: f32, bottom: f32| {
            let shell = element_rect(rt, "panel-shell");
            assert!(shell[3] <= cap, "{size:?}: panel {} tall", shell[3]);
            assert!(
                top >= shell[1] - 0.5 && bottom <= shell[1] + shell[3] + 0.5,
                "{size:?}: {what} spans {top}..{bottom}, panel {shell:?}"
            );
        };
        let target = |rt: &Runtime<State>, key: &str| {
            let r = element_rect(rt, key);
            assert!(r[2] >= 47.5 && r[3] >= 47.5, "{size:?}: {key} is {r:?}");
            r
        };
        let open_id = |rt: &Runtime<State>| match panel_view(&rt.state) {
            PanelView::Tool(id) => id,
            v => panic!("{v:?}"),
        };

        tap(&mut rt, "tool-builtin.color_grading");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        for i in 0..4 {
            let r = target(&rt, &widgets::wheel_swatch_key(id, &[], i));
            inside(&rt, "a swatch", r[1], r[1] + r[3]);
        }
        let shadows = [Seg::Key("shadows".into())];
        let disc = element_rect(&rt, &format!("{}-disc", param_key(id, &shadows)));
        inside(&rt, "the disc", disc[1], disc[1] + disc[3]);
        for c in 0..3 {
            let mut path = shadows.to_vec();
            path.push(Seg::Comp(c));
            let key = param_key(id, &path);
            let r = target(&rt, &key);
            // The control's hit area overhangs its row; its thumb (centred) must show.
            let mid = r[1] + r[3] * 0.5;
            let knob = widgets::SLIDER_KNOB_D * 0.5;
            inside(&rt, &key, mid - knob, mid + knob);
            let label = element_rect(&rt, &format!("{key}-value"));
            inside(
                &rt,
                "a value label",
                label[1] + 2.0,
                label[1] + label[3] - 2.0,
            );
        }
        close_panel(&mut rt);

        tap(&mut rt, "tool-builtin.tone_curve");
        settle_frames(&mut rt);
        let id = open_id(&rt);
        let r = target(&rt, &widgets::curve_tab_key(id, &[], 0));
        inside(&rt, "a curve tab", r[1], r[1] + r[3]);
        let graph = element_rect(
            &rt,
            &format!("{}-graph", param_key(id, &[Seg::Key("master".into())])),
        );
        assert!(graph[3] >= 79.5, "{size:?}: graph {graph:?}");
        inside(&rt, "the graph", graph[1], graph[1] + graph[3]);
        close_panel(&mut rt);
    }
}

/// Checks the open panel against its cap (`cap` tall at most, and no taller than its content)
/// and that every one of `sliders` keeps its 48 pt hit area. Returns whether `content` shows
/// whole without scrolling; when it doesn't, its slider rows must be full size (packing only
/// applies when it then fits whole), so the panel scrolls rows of the usual size.
pub(super) fn panel_fits(rt: &Runtime<State>, content: &str, sliders: &[String], cap: f32) -> bool {
    let s = &rt.state;
    let view = panel_view(s);
    let shell = element_rect(rt, "panel-shell");
    let natural = content_height(s, view);
    assert!(
        (shell[3] - natural.min(cap)).abs() < 0.5,
        "{content}: panel {} tall, content {natural}, cap {cap}",
        shell[3]
    );
    assert!(!sliders.is_empty());
    for key in sliders {
        let r = element_rect(rt, key);
        assert!(r[3] >= widgets::SLIDER_HIT_H - 0.5, "{key} is {r:?}");
    }
    let panel = element_rect(rt, "panel");
    let c = element_rect(rt, content);
    assert!(c[1] >= panel[1] - 0.5, "{content} {c:?} in {panel:?}");
    let fits = c[1] + c[3] <= panel[1] + panel[3] - PANEL_PAD_B + 0.5;
    let track_h = slider_track_h(s);
    if !fits {
        assert_eq!(
            track_h,
            widgets::SLIDER_TRACK_H,
            "{content} scrolls packed rows"
        );
    }
    if natural <= cap {
        assert_eq!(track_h, widgets::SLIDER_TRACK_H, "{content} fits as it is");
    }
    // The row model matches the render: a modelled panel at its natural height, or packed,
    // ends exactly at its content (no empty band, nothing cut).
    if packed_rows(s).is_some() && (natural <= cap || track_h < widgets::SLIDER_TRACK_H) {
        assert!(
            (c[1] + c[3] - (panel[1] + panel[3] - PANEL_PAD_B)).abs() < 0.5,
            "{content} {c:?} in {panel:?}"
        );
    }
    // A last slider keeps its whole 48 pt hit area: the panel's clip doesn't cut it.
    if fits && packed_rows(s).is_some_and(|(rows, _)| rows.last_slider) {
        let key = sliders.last().unwrap();
        let r = element_rect(rt, key);
        let x = r[0] + r[2] * 0.5;
        for y in [r[1] + 0.5, r[1] + r[3] - 0.5] {
            assert_eq!(
                hit_key(rt, x, y).as_deref(),
                Some(key.as_str()),
                "{content}: {key} {r:?} at y {y}"
            );
        }
    }
    eprintln!(
        "{content}: panel {} (content {natural}, cap {cap}), track {track_h}, fits {fits}",
        shell[3]
    );
    fits
}

/// The key of the element an interactive press at window point (`x`, `y`) lands on.
pub(super) fn hit_key(rt: &Runtime<State>, x: f32, y: f32) -> Option<String> {
    rt.element_at_with(x, y, rune::Pick::new().interactive(true))
        .and_then(|p| p.key().map(String::from))
}

/// The keys of tool `id`'s shown slider parameters (Float, Int and Angle, in structs too), in
/// panel order.
fn slider_keys(s: &State, id: InstanceId) -> Vec<String> {
    fn walk(id: InstanceId, specs: &[ParamSpec], path: &[Seg], out: &mut Vec<String>) {
        for p in specs.iter().filter(|p| !p.hidden) {
            let mut at = path.to_vec();
            at.push(Seg::Key(p.key.clone()));
            match &p.kind {
                ParamKind::Float { .. } | ParamKind::Int { .. } | ParamKind::Angle { .. } => {
                    out.push(param_key(id, &at))
                }
                ParamKind::Struct { fields } => walk(id, fields, &at, out),
                _ => {}
            }
        }
    }
    let inst = s.find_instance(id).unwrap();
    let def = s
        .engine
        .as_ref()
        .unwrap()
        .registry()
        .tool(&inst.tool)
        .unwrap();
    let mut out = Vec::new();
    walk(id, &def.params, &[], &mut out);
    out
}

/// Plain slider panels are as tall as their rows, up to a third of the window; slider rows pack
/// to fit when that makes them fit whole, else the panel scrolls full-size rows. Basic stays at
/// `PANEL_H` and scrolls (accepted: its sections aren't modelled and it has too many rows).
#[test]
fn plain_panels_size_to_their_rows_and_pack_sliders_to_fit() {
    for size in [(390.0, 844.0), (360.0, 640.0), (320.0, 700.0)] {
        let mut rt = opened_at(size);
        let cap = (size.1 / 3.0).floor();
        for tool in ["builtin.vignette", "builtin.white_balance", "builtin.basic"] {
            rt.update(|s, _| add_tool(s, &ToolId::new(tool)));
            settle_frames(&mut rt);
            let PanelView::Tool(id) = panel_view(&rt.state) else {
                panic!("{tool}: {:?}", panel_view(&rt.state));
            };
            let content = format!("panel-tool-{}", id.0);
            let keys = slider_keys(&rt.state, id);
            let fits = panel_fits(&rt, &content, &keys, cap);
            assert_eq!(fits, tool != "builtin.basic", "{size:?}: {tool}");
        }
    }
}

fn settle_frames(rt: &mut Runtime<State>) {
    for _ in 0..40 {
        rt.frame(1.0 / 60.0);
    }
}

// ── Guided Upright: Done applies (G3) ───────────────────────────────

/// The input-frame point under screen point `at`, through the applied transform.
fn input_under(rt: &Runtime<State>, id: InstanceId, at: [f32; 2]) -> Pt {
    let (params, ctx, out_frame, img) = guide_mapping(rt, id);
    let preview = element_rect(rt, "preview");
    let out = screen_to_output(at[0] - preview[0], at[1] - preview[1], img, out_frame).unwrap();
    let eng = rt.state.engine.clone().unwrap();
    let def = eng
        .registry()
        .tool(&rt.state.find_instance(id).unwrap().tool)
        .unwrap()
        .clone();
    clamp_to_frame(def.callbacks.inverse.as_ref().unwrap()(&params, &ctx, out), ctx.frame)
}

/// The guides the Guided panel shows (unapplied ones included).
fn shown_guides(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    pending_guides::shown(&rt.state, rt.state.find_instance(id).unwrap())
}

fn done_key(id: InstanceId) -> String {
    format!("guides-done-{}", id.0)
}

/// The Geometry tab's Guided Upright row carries a blue dot while the instance has guides.
#[test]
fn guided_upright_row_shows_a_dot_while_there_are_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    let dot = format!("guides-dot-{}", id.0);
    assert!(rt.find(&dot).is_none(), "no guides: no dot");
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "guide", idle);
    tap(&mut rt, &format!("guided-back-{}", id.0));
    settle(&mut rt, "geometry tab", idle);
    rt.frame(0.0);
    let d = element_rect(&rt, &dot);
    let row = element_rect(&rt, &format!("guides-open-{}", id.0));
    assert!(
        d[2] > 0.0 && d[1] >= row[1] && d[1] + d[3] <= row[1] + row[3],
        "the dot {d:?} sits in the row {row:?}"
    );
}

/// Adding or moving a guide waits for Done: the record and the photo's alignment stay as
/// they were, a Done button shows pinned at the panel's bottom, and Done applies everything
/// as one undo step. New guides drawn over the still-unaligned photo map through the
/// transform it shows.
#[test]
fn added_and_moved_guides_wait_for_done() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    assert!(rt.find(&done_key(id)).is_none(), "nothing to apply yet");

    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 0, "the record keeps the applied (no) guides");
    assert_eq!(solved(&rt, id), [0.0; 3], "the photo is not aligned yet");
    assert_eq!(shown_guides(&rt, id).len(), 1, "the panel shows the new guide");
    assert!(rt.find("guide-row-0").is_some());
    let done = element_rect(&rt, &done_key(id));
    let shell = element_rect(&rt, "panel-shell");
    let rows = element_rect(&rt, &format!("panel-guided-{}", id.0));
    assert!(
        done[2] > shell[2] * 0.8 && done[1] + done[3] <= shell[1] + shell[3] + 0.5,
        "Done {done:?} is full width inside the panel {shell:?}"
    );
    assert!(
        shell[1] + shell[3] - (done[1] + done[3]) < 24.0 && done[1] >= rows[1],
        "Done {done:?} is pinned at the panel's bottom, under the rows {rows:?}"
    );

    let undo_steps = rt.state.history.len(history::Dir::Undo);
    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done", idle);
    rt.frame(0.0);
    assert_eq!(guide_count(&rt, id), 1, "Done writes the guide");
    let aligned = solved(&rt, id);
    assert_ne!(aligned, [0.0; 3], "and aligns the photo");
    assert!(rt.find(&done_key(id)).is_none(), "then Done goes away");
    assert_eq!(
        rt.state.history.len(history::Dir::Undo),
        undo_steps + 1,
        "Done is one undo step"
    );

    // A second guide drawn on the aligned photo lands where the finger was, through the
    // transform on screen; the alignment does not change until Done.
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    let down = [r[0] + r[2] * 0.6, r[1] + r[3] * 0.2];
    let up = [r[0] + r[2] * 0.66, r[1] + r[3] * 0.8];
    let (want_a, want_b) = (input_under(&rt, id, down), input_under(&rt, id, up));
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "second sketched", idle);
    let shown = shown_guides(&rt, id);
    assert_eq!(shown.len(), 2);
    let near = |p: Pt, q: Pt| (p.x - q.x).abs() < 1e-3 && (p.y - q.y).abs() < 1e-3;
    assert!(
        near(shown[1].start, want_a) && near(shown[1].end, want_b),
        "the new guide {:?} maps through the applied transform: {want_a:?} → {want_b:?}",
        shown[1]
    );
    assert_eq!(solved(&rt, id), aligned, "still the last applied alignment");

    // Moving an endpoint also waits.
    let before = guides_of(&rt, id);
    let h = handle_centre(&rt, "guide-handle-0");
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    settle(&mut rt, "moved", idle);
    assert_eq!(guides_of(&rt, id), before, "the move is not applied yet");
    assert_ne!(shown_guides(&rt, id)[0].start, before[0].start, "but it shows");

    tap(&mut rt, &done_key(id));
    settle(&mut rt, "done again", idle);
    assert_eq!(guides_of(&rt, id), shown_guides(&rt, id));
    assert_eq!(guide_count(&rt, id), 2);
    assert_ne!(solved(&rt, id), aligned, "both changes aligned together");

    // One undo takes back the whole Done.
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert_eq!(guides_of(&rt, id), before);
    assert_eq!(solved(&rt, id), aligned);
}

/// Hiding, showing or deleting a guide applies at once, together with any unapplied
/// guides.
#[test]
fn hide_and_delete_apply_at_once_with_whatever_is_pending() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "first", idle);
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "second sketched", idle);
    assert_eq!(guide_count(&rt, id), 1);

    tap(&mut rt, "guide-toggle-0");
    settle(&mut rt, "hidden", idle);
    let g = guides_of(&rt, id);
    assert_eq!(g.len(), 2, "the pending guide is applied with the hide");
    assert!(!g[0].enabled && g[1].enabled);
    assert!(rt.state.guides_pending.is_none());
    assert!(rt.find(&done_key(id)).is_none());

    sketch_guide_from(&mut rt, id, 0.4, 0.42);
    settle(&mut rt, "third sketched", idle);
    tap(&mut rt, "guide-delete-0");
    settle(&mut rt, "deleted", idle);
    let g = guides_of(&rt, id);
    assert_eq!(g.len(), 2, "delete applies the pending guide too");
    assert!(rt.state.guides_pending.is_none());
}

/// While guides are unapplied, Undo drops them (the record is untouched) and Redo waits.
#[test]
fn undo_drops_unapplied_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    draw_guide(&mut rt, id, 0);
    settle(&mut rt, "first", idle);
    let applied = guides_of(&rt, id);
    sketch_guide_from(&mut rt, id, 0.6, 0.66);
    settle(&mut rt, "sketched", idle);
    let redo_disabled = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("redo"))
            .is_some_and(|e| !e.focusable)
    };
    assert!(redo_disabled(&rt), "Redo waits while guides are unapplied");
    tap(&mut rt, "undo");
    settle(&mut rt, "undo", idle);
    assert!(rt.state.guides_pending.is_none());
    assert_eq!(guides_of(&rt, id), applied, "the applied guide stays");
    assert_eq!(shown_guides(&rt, id), applied);
}

/// The ways out of the Guided panel with unapplied guides. (The tool's tabs are hidden
/// while the panel is open, and a tap on the photo never closes it:
/// [`a_photo_tap_keeps_the_guided_panel_and_its_guides`].)
#[derive(Clone, Copy, Debug)]
enum Leave {
    Back,
    SystemBack,
    ToolRow,
    Swipe,
    Export,
    Library,
}

fn leave(rt: &mut Runtime<State>, id: InstanceId, how: Leave) {
    match how {
        Leave::Back => tap(rt, &format!("guided-back-{}", id.0)),
        Leave::SystemBack => {
            rt.key(KeyEvent::from(Key::Escape));
            rt.frame(1.0 / 60.0);
        }
        Leave::ToolRow => tap(rt, "tool-all"),
        Leave::Swipe => {
            let h = element_rect(rt, "panel-header");
            let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
            rt.frame(1.0);
            rt.pointer_down(x, y);
            rt.frame(1.0 / 60.0);
            for dy in [40.0, 90.0, 160.0] {
                rt.pointer_move(x, y + dy);
                rt.frame(1.0 / 60.0);
            }
            rt.pointer_up(x, y + 160.0);
            rt.frame(1.0 / 60.0);
        }
        Leave::Export => tap(rt, "export"),
        Leave::Library => tap(rt, "library"),
    }
}

/// Whether `how` has left the Guided panel (Export opens its own panel instead).
fn left(s: &State, how: Leave) -> bool {
    match how {
        Leave::Export => s.export_panel.is_some(),
        Leave::Library => s.lib.screen == library_ui::Screen::Library,
        _ => s.guided_open.is_none(),
    }
}

/// Leaving with unapplied guides asks Apply, Discard or Cancel, from every way out: Cancel
/// stays with the guides pending, Discard restores the guides of the last Done, Apply
/// aligns, and both then leave.
#[test]
fn leaving_with_unapplied_guides_asks() {
    for how in [
        Leave::Back,
        Leave::SystemBack,
        Leave::ToolRow,
        Leave::Swipe,
        Leave::Export,
        Leave::Library,
    ] {
        let mut rt = opened();
        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        draw_guide(&mut rt, id, 0);
        settle(&mut rt, "first", idle);
        let applied = guides_of(&rt, id);
        sketch_guide_from(&mut rt, id, 0.6, 0.66);
        settle(&mut rt, "sketched", idle);

        leave(&mut rt, id, how);
        rt.frame(0.0);
        assert!(rt.find("guides-leave-dialog").is_some(), "{how:?} asks");
        assert_eq!(rt.state.guided_open, Some(id), "{how:?}: still in the panel");
        assert!(rt.state.export_panel.is_none(), "{how:?}: nothing else opened");
        tap(&mut rt, "guides-leave-cancel");
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
        }
        assert!(rt.find("guides-leave-dialog").is_none());
        assert_eq!(rt.state.guided_open, Some(id), "{how:?}: Cancel stays");
        assert_eq!(shown_guides(&rt, id).len(), 2, "{how:?}: still pending");
        if matches!(how, Leave::Swipe) {
            // The swiped panel sprang back.
            let shell = element_rect(&rt, "panel-shell");
            let frame = element_rect(&rt, "panel-frame");
            assert!((frame[1] - shell[1]).abs() < 0.5, "{frame:?} back in {shell:?}");
        }

        leave(&mut rt, id, how);
        tap(&mut rt, "guides-leave-discard");
        settle(&mut rt, "discarded", |s| idle(s) || s.rec.is_none());
        assert!(left(&rt.state, how), "{how:?}: Discard leaves");
        assert!(rt.state.guides_pending.is_none());
        if !matches!(how, Leave::Library) {
            assert_eq!(guides_of(&rt, id), applied, "{how:?}: back to the last Done");
        }
    }

    // Apply aligns before leaving.
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    leave(&mut rt, id, Leave::Export);
    tap(&mut rt, "guides-leave-apply");
    settle(&mut rt, "applied", idle);
    assert!(rt.state.export_panel.is_some(), "Apply goes on to the export panel");
    assert_eq!(guide_count(&rt, id), 1, "which exports the applied guides");
    assert_ne!(solved(&rt, id), [0.0; 3]);
    assert_eq!(
        rt.state.settings.unapplied_guides,
        settings::UnappliedGuides::Ask,
        "without Remember the setting stays Ask"
    );
}

/// "Remember my choice" makes the answer the setting: the dialog stops showing and the
/// next leave does the same on its own.
#[test]
fn remember_my_choice_sets_the_setting() {
    for (answer, want) in [
        ("guides-leave-apply", settings::UnappliedGuides::Apply),
        ("guides-leave-discard", settings::UnappliedGuides::Discard),
    ] {
        let mut rt = opened();
        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        sketch_guide_from(&mut rt, id, 0.2, 0.32);
        settle(&mut rt, "sketched", idle);
        leave(&mut rt, id, Leave::Back);
        tap(&mut rt, "guides-leave-remember");
        tap(&mut rt, answer);
        settle(&mut rt, "answered", idle);
        assert_eq!(rt.state.settings.unapplied_guides, want);
        assert_eq!(rt.state.app_data.settings().unapplied_guides, want, "kept");

        open_guided_panel(&mut rt, id);
        let before = guide_count(&rt, id);
        sketch_guide_from(&mut rt, id, 0.6, 0.66);
        settle(&mut rt, "sketched again", idle);
        leave(&mut rt, id, Leave::Back);
        settle(&mut rt, "left", idle);
        rt.frame(0.0);
        assert!(rt.find("guides-leave-dialog").is_none(), "{want:?}: no dialog");
        assert!(rt.state.guided_open.is_none());
        let after = guide_count(&rt, id);
        match want {
            settings::UnappliedGuides::Apply => assert_eq!(after, before + 1),
            _ => assert_eq!(after, before),
        }
    }
}

/// Each "Unapplied guides when leaving" value (set on the Settings screen:
/// `library_tests::settings_change_and_are_kept`) decides what leaving does: Ask shows the
/// dialog, Apply applies, Discard discards, with no dialog.
#[test]
fn unapplied_guides_setting_decides_leaving() {
    for want in settings::UnappliedGuides::ALL {
        let mut rt = opened();
        rt.state.settings.unapplied_guides = want;

        let id = open_geometry_tab(&mut rt);
        open_guided_panel(&mut rt, id);
        sketch_guide_from(&mut rt, id, 0.2, 0.32);
        settle(&mut rt, "sketched", idle);
        leave(&mut rt, id, Leave::ToolRow);
        rt.frame(0.0);
        let asked = rt.find("guides-leave-dialog").is_some();
        assert_eq!(asked, want == settings::UnappliedGuides::Ask, "{want:?}");
        if asked {
            tap(&mut rt, "guides-leave-cancel");
            continue;
        }
        settle(&mut rt, "left", idle);
        assert!(rt.state.guided_open.is_none());
        let applied = want == settings::UnappliedGuides::Apply;
        assert_eq!(guide_count(&rt, id), usize::from(applied), "{want:?}");
    }
}

/// A tap on the photo never closes the Guided panel (its taps pick and draw guides), so
/// unapplied guides stay and nothing asks.
#[test]
fn a_photo_tap_keeps_the_guided_panel_and_its_guides() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let r = element_rect(&rt, &format!("guide-canvas-{}", id.0));
    rt.frame(1.0);
    rt.pointer_down(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    rt.pointer_up(r[0] + r[2] * 0.8, r[1] + r[3] * 0.5);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.guided_open, Some(id));
    assert!(rt.find("guides-leave-dialog").is_none());
    assert_eq!(shown_guides(&rt, id).len(), 1, "still pending");
}

/// Another edit while guides are unapplied (the Guided panel's Constrain switch) applies
/// them first, as their own undo step: they stay the newest change, so Undo takes back
/// Constrain, then the guides.
#[test]
fn another_edit_applies_unapplied_guides_first() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let toggle = param_key(id, &constrain_path());
    tap(&mut rt, &toggle);
    settle(&mut rt, "constrain off", idle);
    let constrain = |rt: &Runtime<State>| {
        rt.state
            .find_instance(id)
            .unwrap()
            .params
            .get_at_as::<bool>("geometry.constrain")
    };
    assert_eq!(constrain(&rt), Some(false));
    assert_eq!(guide_count(&rt, id), 1, "the guide was applied first");
    assert!(rt.state.guides_pending.is_none());
    tap(&mut rt, "undo");
    settle(&mut rt, "undo constrain", idle);
    assert_eq!((constrain(&rt), guide_count(&rt, id)), (Some(true), 1));
    tap(&mut rt, "undo");
    settle(&mut rt, "undo guide", idle);
    assert_eq!(guide_count(&rt, id), 0);
}

/// Undo during a guide drag ends the drag first, so its release cannot bring the dropped
/// guides back.
#[test]
fn undo_during_a_guide_drag_keeps_the_guides_dropped() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let h = handle_centre(&rt, "guide-handle-0");
    rt.frame(1.0);
    rt.pointer_down(h[0], h[1]);
    rt.pointer_move(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.guide_drag.is_some());
    rt.update(|s, tx| history::step(s, history::Dir::Undo, tx));
    rt.pointer_up(h[0] + 10.0, h[1] + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.guides_pending.is_none(), "the release staged nothing");
    assert!(shown_guides(&rt, id).is_empty());
}

/// In landscape the Done footer comes on top of the panel's height cap, so the guide rows
/// keep their room.
#[test]
fn the_done_footer_leaves_the_guided_rows_their_room_in_landscape() {
    let mut rt = opened_at((844.0, 390.0));
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let rows = element_rect(&rt, "panel");
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.find(&done_key(id)).is_some());
    let with_done = element_rect(&rt, "panel");
    assert!(
        (with_done[3] - rows[3]).abs() < 1.0,
        "the rows keep {rows:?}, not {with_done:?}"
    );
}

/// v5 Geometry records upgraded to v6 refit under a lens warp (`refit_constrained_geometry`)
/// exactly when v5 did: an untouched one whose switch read off (v5 constrained it anyway)
/// zooms in to crop the blank corners; a touched one with the switch off keeps its Scale.
#[test]
fn v5_geometry_refits_under_a_lens_warp_as_before() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let (mut rec, _, auto) = warped_raw(&eng);
    let geometry = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let touched = rec.instance(&geometry);
    let touched_id = touched.id;
    rec.stack.push(StackEntry::Tool(touched));
    let v5 = |rec: &mut EditRecord, id: InstanceId, fields: &[(&str, ParamValue)]| {
        let i = rec.find_mut(id).unwrap();
        i.tool_version = 5;
        let Some(ParamValue::Struct(g)) = i.params.0.get_mut("geometry") else {
            panic!("geometry struct");
        };
        for (k, v) in fields {
            g.insert(k.to_string(), v.clone());
        }
    };
    v5(&mut rec, auto, &[("constrain", ParamValue::Bool(false))]);
    v5(
        &mut rec,
        touched_id,
        &[
            ("constrain", ParamValue::Bool(false)),
            ("vertical", ParamValue::Float(5.0)),
        ],
    );
    eng.upgrade(&mut rec);
    // Distortion on: the corrected frame has blank corners.
    let raw = rec.raw.as_mut().unwrap();
    let lens = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .unwrap()
        .clone();
    match raw.tools.iter_mut().find(|t| t.tool == lens.id) {
        Some(t) => t.params.set("distortion", true),
        None => {
            let mut inst = rec.instance(&lens);
            for k in LENS_SWITCHES {
                inst.params.set(k, k == "distortion");
            }
            rec.raw.as_mut().unwrap().tools.push(inst);
        }
    }
    refit_constrained_geometry(&eng, &mut rec);
    let scale = |id| {
        rec.find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("geometry.scale")
            .unwrap()
    };
    assert!(scale(auto) > 100.5, "untouched v5: refit to {}", scale(auto));
    assert_eq!(scale(touched_id), 100.0, "touched v5 with the switch off: no refit");
}
