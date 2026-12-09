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
use rune::{App, Env, Runtime};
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

/// `w × h` RGBA8 pixels as a photo image on the test device.
pub(super) fn gpu_image(w: u32, h: u32, rgba: &[u8]) -> GpuImage {
    GpuImage::upload(&gpu_context().unwrap(), w, h, rgba)
}

/// Every photo image painted this frame (`GpuImage::paint`): its drawn rect (letterboxed
/// for `paint_fit`) and its clip, in device pixels.
pub(super) fn drawn_photos(rt: &Runtime<State>) -> Vec<([f32; 4], [f32; 4])> {
    let shown = crate::gpu_image::shown_images(&rt.state);
    rt.effect_slots()
        .filter_map(|slot| {
            let image = shown.get(&slot.mark)?;
            let rect = if slot.data[1] > 0.5 {
                let (w, h) = image.size();
                crate::gpu_image::fit_rect(slot.rect, w as f32 / h.max(1) as f32)
            } else {
                slot.rect
            };
            Some((rect, slot.instance.clip))
        })
        .collect()
}

/// The shells tests run: this computer's media (in-memory under test, [`State::new`]), in
/// the phone or the desktop layout.
pub(crate) struct PhoneTest;
pub(crate) struct DesktopTest;

impl Shell for PhoneTest {
    const LAYOUT: Layout = Layout::Phone;
    fn media() -> Arc<dyn media::Media> {
        media::host()
    }
}

impl Shell for DesktopTest {
    const LAYOUT: Layout = Layout::Desktop;
    fn media() -> Arc<dyn media::Media> {
        media::host()
    }
}

/// The app as the Android shell runs it: the phone layout.
pub(crate) fn phone_app() -> AppSpec<State> {
    app_spec::<PhoneTest>()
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
    let mut rt = App::new(phone_app()).headless_runtime(size, Env::new(true, 3.0));
    rt.state.lib.screen = library_ui::Screen::Editor;
    rt
}

pub(super) fn toast_text(s: &State) -> &str {
    s.toast.as_ref().map_or("", |t| t.message.as_str())
}

/// Like [`settle`], but in frames that don't advance the clock: for work that must land
/// before a timer runs out (a flash), however slow the machine.
pub(super) fn settle_still(rt: &mut Runtime<State>, what: &str, done: impl Fn(&State) -> bool) {
    for _ in 0..3000 {
        rt.frame(0.0);
        if done(&rt.state) {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    panic!("timed out waiting for {what}; toast: {:?}", rt.state.toast);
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
    idle_but_held(s) && s.crop_settle.is_none()
}

/// [`idle`] but for the zoomed crop view's sharp tiles, which wait while a slider is held
/// (`State::crop_settle`).
pub(super) fn idle_but_held(s: &State) -> bool {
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

/// Whether the controls around the photo stage are where the state asks for and still (or
/// held by a finger): no panel opening, closing or changing height, and none about to.
pub(super) fn stage_settled(s: &State) -> bool {
    let t = &s.stage_target;
    let near = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.5);
    s.stage_anim.is_none_or(|a| a.held)
        && (t.stage().is_none()
            || (near(&t.chrome, &chrome_target(s)) && near(&t.covers, &covers_target(s))))
}

/// Steps frames until the controls around the photo are where the state asks for and still
/// ([`stage_settled`]), so what they hold, and the photo, are where they land.
pub(super) fn past_stage_motion(rt: &mut Runtime<State>) {
    for _ in 0..300 {
        if rt.state.stage_anim.is_some_and(|a| a.held) || stage_settled(&rt.state) {
            return;
        }
        rt.frame(1.0 / 60.0);
    }
    panic!("the stage never settled: {:?}", rt.state.stage_target);
}

pub(super) fn tap(rt: &mut Runtime<State>, key: &str) {
    rt.frame(0.0);
    past_stage_motion(rt);
    uncover_tool_row(rt, key);
    reveal_tool_cell(rt, key);
    reveal_in_panel(rt, key);
    reveal_in_layers(rt, key);
    reveal_in(rt, "export-options", key, 0.0);
    // Settings' page reaches under the system bar at the bottom.
    reveal_in(rt, "settings-body", key, 80.0);
    reveal_in(rt, "settings-dialog-body", key, 0.0);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
}

/// Opens the stack panel as a user does, with a tap on the tool row's Stack cell (in place of
/// any other panel; the row scrolled back to its start, where the cell is), and steps past the
/// panel's opening, so its rows are where they land. With the stack panel open it closes it
/// instead.
pub(super) fn toggle_stack(rt: &mut Runtime<State>) {
    rt.frame(0.0);
    if let Some((x, y)) = rt.find("tools") {
        rt.wheel_xy(x, y, 2000.0, 0.0);
        rt.frame(1.0);
    }
    tap(rt, "stack");
    rt.frame(1.0);
}

/// Drags up from the middle of element `key` by `moves` (each the travel since the press, a
/// frame apart), rests `rest` seconds, and lifts: a pull up on the tool row
/// ([`crate::pull_up_panel`]).
pub(super) fn pull_up(rt: &mut Runtime<State>, key: &str, moves: &[f32], rest: f64) {
    rt.frame(0.0);
    past_stage_motion(rt);
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no element `{key}`"));
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for dy in moves {
        rt.pointer_move(x, y - dy);
        rt.frame(1.0 / 60.0);
    }
    if rest > 0.0 {
        rt.frame(rest);
    }
    rt.pointer_up(x, y - moves.last().copied().unwrap_or(0.0));
    rt.frame(1.0 / 60.0);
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
        PanelView::Stack => "stack".into(),
        PanelView::Raw => "tool-raw".into(),
        PanelView::Tools => "tool-all".into(),
        // The selected mask on the rail goes back a level of the Layers panel and the
        // feather's and a layer's reached from it, then closes it.
        PanelView::Layer(_) | PanelView::MaskFeather(_) | PanelView::MaskLayers(_) => {
            while masks::covers_tools(&rt.state) && rt.find(masks::CURRENT).is_some() {
                tap(rt, masks::CURRENT);
            }
            return;
        }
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
/// controls and not there: the selected mask on the rail opens it (from a selected layer or
/// the feather's panel it goes back to it). Then scrolls its layer list (and the panel) to
/// `key`.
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
    if !shown(rt, key) && shown(rt, masks::CURRENT) {
        if masks::covers_tools(&rt.state) && !masks::layers_open(&rt.state) {
            press(rt, masks::CURRENT);
        }
        if !masks::layers_open(&rt.state) {
            press(rt, masks::CURRENT);
        }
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

/// In Mask mode, brings the tool row back, as a finger would, when `key` is one of its cells
/// and a panel of the Layers level covers it: the selected mask on the rail goes back a level
/// at a time until that panel is closed.
fn uncover_tool_row(rt: &mut Runtime<State>, key: &str) {
    let cell = key == "stack" || key.starts_with("tool-");
    if !cell {
        return;
    }
    for _ in 0..3 {
        if !masks::covers_tools(&rt.state) || rt.find(masks::CURRENT).is_none() {
            return;
        }
        let (x, y) = rt.find(masks::CURRENT).unwrap();
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
        past_stage_motion(rt);
    }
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
    opened_with(size, vec![])
}

/// [`opened_at`] with the `extra` tools registered besides the built-ins.
pub(super) fn opened_with(size: (f32, f32), extra: Vec<ToolDef>) -> Runtime<State> {
    let mut rt = runtime_at(size);
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    if !extra.is_empty() {
        rt.state.engine = Some(engine_with(extra));
    }
    assert!(
        rt.state.icons.contains_key("builtin.tone"),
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

/// Whether the preview is an Interactive (drag) frame: [`State::drag_long_edge`] on its
/// long edge, give or take the rounding of the render scale.
fn is_drag_frame(s: &State) -> bool {
    (preview_long_edge(s) as f32 - s.drag_long_edge()).abs() <= 1.0
}

/// Starts the app and opens an 1800×900 photo through the real picker path: its final
/// 1600 px preview and interactive drag frames differ in size, and its proxy develop is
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
        .find(|d| d.id.0 == "builtin.tone")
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

fn preview_width(s: &State) -> u32 {
    s.preview.with_rgba(|w, _, _| w).unwrap_or(0)
}

/// Asserts that on the current frame, the photo viewport has non-empty, full-opacity drawable
/// pixels with no exiting photo ghost and no empty `Pixels` handle drawn.
fn assert_photo_visible_this_frame(rt: &Runtime<State>, context: &str) {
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

    // Check the effect slots emitted for this frame: at least one full-opacity photo image
    // (a slot whose mark the compositor paints, `gpu_image::shown_images`) must overlap the
    // preview stage.
    let shown = crate::gpu_image::shown_images(&rt.state);
    let mut photo_instances = 0usize;
    let mut full_opacity_photo = false;
    for slot in rt.effect_slots() {
        let Some(tex) = shown.get(&slot.mark) else {
            continue;
        };
        let r = slot.rect;
        let overlaps_preview = r[0] < pr[0] + pr[2]
            && r[0] + r[2] > pr[0]
            && r[1] < pr[1] + pr[3]
            && r[1] + r[3] > pr[1];
        if !overlaps_preview || r[2] < 1.0 || r[3] < 1.0 {
            continue;
        }
        photo_instances += 1;
        assert!(
            tex.size().0 > 0 && tex.size().1 > 0,
            "{context}: photo slot {} shows an empty texture",
            slot.mark
        );
        if slot.instance.fill[3] >= 0.99 {
            full_opacity_photo = true;
        }
    }
    assert!(
        photo_instances >= 1 && full_opacity_photo,
        "{context}: no full-opacity photo image drawn! photo_instances={photo_instances}, zoom={}, cached_tiles={}",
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

pub(super) fn texts(rt: &Runtime<State>) -> Vec<String> {
    rt.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| e.text)
        .collect()
}

/// Types `input` into the open value dialog's field and lays the frame out.
fn type_value(rt: &mut Runtime<State>, input: &str) {
    let input = input.to_string();
    rt.update(move |s, _| s.value_text = TextEdit::new(input));
    rt.frame(1.0 / 60.0);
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

/// Presses the Guided panel's Apply, when it shows (unapplied guides).
fn press_done(rt: &mut Runtime<State>, id: InstanceId) {
    rt.frame(0.0);
    let key = format!("guides-done-{}", id.0);
    if rt.find(&key).is_some() {
        tap(rt, &key);
        rt.frame(1.0 / 60.0);
        // The panel loses its footer: step past the stage's resize, so the photo is where
        // it lands.
        past_stage_motion(rt);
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

fn guides_of(rt: &Runtime<State>, id: InstanceId) -> Vec<Guide> {
    rt.state.find_instance(id).map(instance_guides).unwrap()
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

/// Whether switch `key` shows on (its knob at the track's right end, once it has moved).
fn switch_on(rt: &mut Runtime<State>, key: &str) -> bool {
    rt.frame(1.0);
    let row = element_rect(rt, key);
    let knob = element_rect(rt, &format!("{key}-knob"));
    knob[0] + knob[2] * 0.5 > row[0] + row[2] - 25.0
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

fn done_key(id: InstanceId) -> String {
    format!("guides-done-{}", id.0)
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

mod api;
mod chrome;
mod guided;
mod open;
mod params;
mod raw_panel;
mod render;
mod stack;
mod stack_panel;
mod stage;
mod tool_panel;
