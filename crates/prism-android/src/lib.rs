//! Prism for Android (phone-first). Open a photo (camera raw, JPEG, PNG, TIFF) through the
//! system picker, stack the built-in tools, and export a JPEG.
//!
//! Layout: open (top left), export and the stack (top right), the photo, then a bar of tool
//! icons and, only while a tool, the RAW settings or the stack is open, that panel. Tapping a
//! tool icon opens it for editing; a tool that is not in the stack yet is added on its first
//! real change, so opening and closing a panel leaves the stack untouched. Tapping the active
//! icon again closes it; the stack button lists the stack for reordering, toggling and
//! removing. Controls are generated from each tool's parameter schema, so tools added later
//! as packages get controls without app changes.
//! Rendering runs on worker threads
//! (`rune::Latest`) through the Prism core on its own wgpu device; the preview shows exactly
//! the sRGB pixels the export encodes.

use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::{Issue, RenderRequest, RenderedPixels};
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, MemorySource};
use prism_core::params::{
    Curve, ParamKind, ParamPath, ParamSpec, ParamValue, PathSeg, Unit, WheelVal,
};
use prism_core::tool::{Ctx, Icon, InputKind, ToolDef, ToolId, ToolKind, ToolOutput};
use prism_core::util::hash_bytes;
use prism_core::{Blend, DeviceLimits, Engine, GpuContext, Instance, Registry};
use rune::tok::{self, type_};
use rune::{
    App, AppSpec, Color, Cx, Drag, El, FileDialogOptions, FileHandle, GesturePhase, Latest,
    MagnifyEvent, Phase, Pixels, ScrollSpec, Shadow, SurfaceFit, Tx, Waker, WheelEvent, col, el,
    row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch};
use std::any::Any;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Long edge of the on-screen preview, in pixels.
const PREVIEW_LONG_EDGE: f32 = 1600.0;
/// Long edge of an interactive frame (while a control is being dragged), in pixels. The
/// 1600 px preview proxy is developed once and reused: the stack runs on a quarter of the
/// pixels, and the fit upscales the result until the full frame lands.
const INTERACTIVE_LONG_EDGE: f32 = PREVIEW_LONG_EDGE / 2.0;
/// How long an interactive frame may stay the newest one before `poll` renders the final
/// frame, for controls that report no gesture end (the colour picker) so they never stay
/// coarse. A new interactive request cancels the wait, so a continuous drag never pays it.
const SETTLE_MS: u64 = 250;
/// Largest GPU texture side per tile: bounds memory on phones (2048² RGBA f32 = 64 MB).
const MAX_TILE: u32 = 2048;
/// Icons are rasterized once, at this many pixels per side (crisp at 3× density).
const ICON_PX: u32 = 96;
const ICON_COLOR: &str = "#E6E7EB";
/// Stack row layout dimensions (points), shared between layout and drag-and-drop hit math.
const STACK_ROW_H: f32 = 48.0;
const STACK_ROW_GAP: f32 = 6.0;
const STACK_ROW_PITCH: f32 = STACK_ROW_H + STACK_ROW_GAP;
/// Height of the stack panel's header row (its tallest child is a 44 pt icon button).
const STACK_HEADER_H: f32 = 44.0;

/// UI icons (Lucide, ISC license; see assets/ui/LICENSE.md).
const UI_ICONS: &[(&str, &str)] = &[
    ("open", include_str!("../assets/ui/folder-open.svg")),
    ("export", include_str!("../assets/ui/download.svg")),
    ("stack", include_str!("../assets/ui/layers.svg")),
    ("on", include_str!("../assets/ui/eye.svg")),
    ("off", include_str!("../assets/ui/eye-off.svg")),
    ("remove", include_str!("../assets/ui/trash-2.svg")),
    ("reset", include_str!("../assets/ui/rotate-ccw.svg")),
    ("add", include_str!("../assets/ui/plus.svg")),
    ("close", include_str!("../assets/ui/x.svg")),
    ("raw", include_str!("../assets/ui/sliders-horizontal.svg")),
];

/// How thoroughly a preview is rendered. [`Quality::Interactive`] runs the stack at
/// [`INTERACTIVE_LONG_EDGE`] from the cached 1600 px proxy while a gesture is in progress;
/// [`Quality::Final`] renders the full preview when it ends or on a discrete change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Quality {
    Interactive,
    Final,
}

/// Photo viewport zoom and pan state: `zoom == 1.0` is fit-to-stage, `pan` is the offset
/// (in stage points) of the zoomed image's centre from the stage centre.
#[derive(Clone, Debug)]
pub(crate) struct ZoomView {
    pub zoom: f32,
    pub pan: [f32; 2],
    drag_start_pan: Option<[f32; 2]>,
    drag_moved: bool,
    /// Last measured preview stage size in points (updated by `view` and gestures).
    stage: Cell<[f32; 2]>,
    /// Last observed window device pixels per point (updated by `view`).
    dpi_scale: Cell<f32>,
}

impl Default for ZoomView {
    fn default() -> Self {
        Self {
            zoom: 1.0,
            pan: [0.0, 0.0],
            drag_start_pan: None,
            drag_moved: false,
            stage: Cell::new([370.0, 500.0]),
            dpi_scale: Cell::new(1.0),
        }
    }
}

impl ZoomView {
    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoom > 1.001
    }

    pub(crate) fn reset(&mut self) {
        self.zoom = 1.0;
        self.pan = [0.0, 0.0];
        self.drag_start_pan = None;
        self.drag_moved = false;
    }

    fn sync_layout(&self, stage: [f32; 2], dpi_scale: f32) {
        if stage[0] > 0.0 && stage[1] > 0.0 {
            self.stage.set(stage);
        }
        if dpi_scale.is_finite() && dpi_scale > 0.0 {
            self.dpi_scale.set(dpi_scale);
        }
    }

    fn stage_size(&self) -> [f32; 2] {
        rune::memo::layout_size("preview")
            .filter(|s| s[0] > 0.0 && s[1] > 0.0)
            .unwrap_or_else(|| self.stage.get())
    }

    /// Clamps `pan` so the zoomed image never exposes dead margin past its edges when larger
    /// than the stage, and stays centred along any axis where it still fits inside the stage.
    fn clamp_pan(stage: [f32; 2], img_w: f32, img_h: f32, pan: [f32; 2]) -> [f32; 2] {
        let max_x = ((img_w - stage[0]) * 0.5).max(0.0);
        let max_y = ((img_h - stage[1]) * 0.5).max(0.0);
        [pan[0].clamp(-max_x, max_x), pan[1].clamp(-max_y, max_y)]
    }

    /// Displayed image rect `[x, y, w, h]` inside a stage of `stage_w × stage_h` points.
    pub(crate) fn image_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        let fit = widgets::image_fit_rect(stage_w, stage_h, aspect);
        let w = fit[2] * self.zoom;
        let h = fit[3] * self.zoom;
        let pan = Self::clamp_pan([stage_w, stage_h], w, h, self.pan);
        [
            (stage_w - w) * 0.5 + pan[0],
            (stage_h - h) * 0.5 + pan[1],
            w,
            h,
        ]
    }

    /// Zoom factor that displays the photo at 100% (1 image pixel per physical screen pixel).
    /// Falls back to 2× fit when the photo already fits at ≥100% (small photos).
    pub(crate) fn one_to_one_zoom(&self, frame_px: (u32, u32)) -> f32 {
        let stage = self.stage_size();
        let aspect = if frame_px.0 > 0 && frame_px.1 > 0 {
            frame_px.0 as f32 / frame_px.1 as f32
        } else {
            1.0
        };
        let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
        let fit_px = fit[2] * self.dpi_scale.get().max(0.5);
        let natural = if fit_px > 0.0 && frame_px.0 > 0 {
            frame_px.0 as f32 / fit_px
        } else {
            2.0
        };
        if natural > 1.05 { natural } else { 2.0 }
    }

    fn max_zoom(&self, frame_px: (u32, u32)) -> f32 {
        (self.one_to_one_zoom(frame_px) * 4.0).max(8.0)
    }

    /// Zooms to `next_zoom` keeping the image point under `at` (stage points) stationary.
    pub(crate) fn zoom_at(
        &mut self,
        next_zoom: f32,
        at: [f32; 2],
        aspect: f32,
        frame_px: (u32, u32),
    ) {
        if !next_zoom.is_finite() {
            return;
        }
        let stage = self.stage_size();
        let next = next_zoom.clamp(1.0, self.max_zoom(frame_px));
        if next <= 1.001 {
            self.reset();
            return;
        }
        let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
        let cur_pan = Self::clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, self.pan);
        let ratio = next / self.zoom.max(1e-4);
        let a = [at[0] - stage[0] * 0.5, at[1] - stage[1] * 0.5];
        let next_pan = [
            a[0] - (a[0] - cur_pan[0]) * ratio,
            a[1] - (a[1] - cur_pan[1]) * ratio,
        ];
        self.zoom = next;
        self.pan = Self::clamp_pan(stage, fit[2] * next, fit[3] * next, next_pan);
    }

    pub(crate) fn set_pan(&mut self, pan: [f32; 2], aspect: f32) {
        if !self.is_zoomed() {
            self.pan = [0.0, 0.0];
            return;
        }
        let stage = self.stage_size();
        let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
        self.pan = Self::clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, pan);
    }

    /// The current pan clamped for the current stage and image aspect.
    fn clamped_pan(&self, aspect: f32) -> [f32; 2] {
        if !self.is_zoomed() {
            return [0.0, 0.0];
        }
        let stage = self.stage_size();
        let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
        Self::clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, self.pan)
    }

    /// Re-clamps `pan` in place for the current stage and `aspect` (called when a frame or
    /// the stage size changes).
    pub(crate) fn reclamp(&mut self, aspect: f32) {
        if self.is_zoomed() {
            self.pan = self.clamped_pan(aspect);
        }
    }

    pub(crate) fn pan_by(&mut self, dx: f32, dy: f32, aspect: f32) {
        let base = self.clamped_pan(aspect);
        let next = [base[0] + dx, base[1] + dy];
        self.set_pan(next, aspect);
    }

    /// Normalised `[u0, v0, u1, v1]` of the full image currently visible inside the stage,
    /// expanded by a small 1% overscan (clamped to `0..=1`) so pixel rounding never leaves
    /// an uncovered edge sliver.
    pub(crate) fn visible_uv(&self, aspect: f32) -> [f32; 4] {
        let stage = self.stage_size();
        let img = self.image_rect(stage[0], stage[1], aspect);
        if img[2] <= 0.0 || img[3] <= 0.0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        let pad = 0.01;
        let u0 = ((0.0 - img[0]) / img[2] - pad).clamp(0.0, 1.0);
        let v0 = ((0.0 - img[1]) / img[3] - pad).clamp(0.0, 1.0);
        let u1 = ((stage[0] - img[0]) / img[2] + pad).clamp(u0 + 1e-4, 1.0);
        let v1 = ((stage[1] - img[1]) / img[3] + pad).clamp(v0 + 1e-4, 1.0);
        [u0, v0, u1, v1]
    }

    /// Physical width (pixels) the full displayed image would occupy at the current zoom.
    fn displayed_width_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
        fit[2] * self.zoom * self.dpi_scale.get().max(0.5)
    }

    /// Displayed zoom percentage relative to 1:1 image pixels (or fit zoom if frame unknown).
    fn display_percent(&self, frame_px: (u32, u32)) -> u32 {
        let one = self.one_to_one_zoom(frame_px);
        if one > 0.0 {
            ((self.zoom / one) * 100.0).round().max(1.0) as u32
        } else {
            (self.zoom * 100.0).round().max(1.0) as u32
        }
    }
}

/// Whether an ROI tile `outer` covers the visible `inner`, allowing for the pixel rounding
/// in `render_preview`'s integer ROI origin.
fn uv_covers(outer: [f32; 4], inner: [f32; 4]) -> bool {
    const EPS: f32 = 1e-3;
    outer[0] <= inner[0] + EPS
        && outer[1] <= inner[1] + EPS
        && outer[2] >= inner[2] - EPS
        && outer[3] >= inner[3] - EPS
}

/// Sharp ROI pixels rendered for a zoomed viewport, placed at their exact normalised rect
/// `uv = [u0, v0, u1, v1]` inside the displayed image.
struct ZoomTile {
    pixels: Pixels,
    uv: [f32; 4],
    #[cfg(test)]
    quality: Quality,
    frame_px: (u32, u32),
}

/// Parameters sent to the render worker when rendering a zoomed visible region.
#[derive(Clone, Copy, Debug)]
struct ZoomRequest {
    uv: [f32; 4],
    displayed_width_px: f32,
}

/// Active drag-and-drop reorder gesture in the bottom-to-top stack panel.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StackDrag {
    id: InstanceId,
    /// Visual row index (0 = top of list = last-applied in `rec.stack`).
    from_display: usize,
    /// Target visual row index (0..stack_len; `stack_len` means dragged into the RAW block).
    to_display: usize,
    /// Vertical pointer offset from drag start, in points.
    dy: f32,
}

/// Active on-canvas Point/Rect handle drag state, kept for relative movement & cancel restore.
#[derive(Clone, Debug)]
pub(crate) struct CanvasDrag {
    /// The instance whose overlay started the drag. A tool switch clears the drag, and this
    /// also makes a stale handler a no-op instead of writing the new tool.
    pub instance: InstanceId,
    pub target: usize,
    pub comp: usize,
    pub start_val: ParamValue,
    pub start_pt: Pt,
    /// The displayed image rect `[x, y, w, h]` when the drag started: the drag maps through
    /// it to the end, even if a new preview of another shape lands meanwhile.
    pub img: [f32; 4],
}

/// Edits live only for the session in this first version (no catalog yet).
struct SessionStore;

impl EditStore for SessionStore {
    fn load(&self, _: &SourceId) -> Result<Option<EditRecord>, IoError> {
        Ok(None)
    }
    fn save(&self, _: &SourceId, _: &EditRecord) -> Result<(), IoError> {
        Ok(())
    }
}

pub struct Opened {
    rec: EditRecord,
    name: String,
    /// The open generation this answer belongs to. `open_result` ignores answers whose
    /// generation no longer matches: a newer open (or a GPU reset, which also bumps the
    /// counter) superseded them, and their worker left the engine untouched.
    open_gen: u64,
}

/// Why an open failed. `cleared` says whether the previously open photo had already
/// been released from the engine when the failure happened: only then must the app drop
/// it. An early failure (unreadable or empty file) never touched the engine, so the
/// photo on screen — and its edits — stay exactly as they were.
#[derive(Debug)]
struct OpenErr {
    msg: String,
    cleared: bool,
    open_gen: u64,
}

impl OpenErr {
    /// Failure before the engine was touched: the current photo is unaffected.
    fn early(msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            cleared: false,
            open_gen,
        }
    }

    /// Failure after `clear_sources`: the previously open photo is gone for good.
    fn cleared(msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            cleared: true,
            open_gen,
        }
    }
}

/// One finished export: JPEG bytes plus what produced them. `poll` drops the bytes when
/// the active photo or the engine changed while the render ran, so an old photo's
/// export can never pop a save dialog after a switch or a GPU reset.
struct ExportOut {
    source_id: SourceId,
    /// Display name at export time; also the save dialog's filename suggestion.
    name: String,
    engine_epoch: u64,
    jpeg: Vec<u8>,
}

/// App state (opaque outside this crate).
pub struct State {
    engine: Option<Arc<Engine>>,
    startup: Latest<Result<Arc<Engine>, String>>,
    opened: Latest<Result<Opened, OpenErr>>,
    rendered: Latest<Result<PreviewOut, String>>,
    /// The gesture-end fallback for controls with no end flag: `poll` starts this debounce
    /// when an interactive frame lands with nothing newer in flight, and `poll` renders the
    /// final frame if no newer request superseded it. A new render cancels it first.
    settle: Latest<u64>,
    /// Export render: produces the JPEG bytes, before any output file is touched.
    exported: Latest<Result<ExportOut, String>>,
    /// Export write: the save dialog answered with a handle.
    saved: Latest<Result<String, String>>,
    rec: Option<EditRecord>,
    name: String,
    preview: Pixels,
    has_preview: bool,
    /// Photo viewport zoom/pan state (`zoom == 1.0` is fit).
    zoom: ZoomView,
    /// Sharp ROI overlay for the visible region while zoomed; drawn over the upscaled fit
    /// `preview` until replaced or cleared on unzoom.
    zoom_tile: Option<ZoomTile>,
    /// Full-resolution output frame size (`scale = 1.0`) from the most recent render.
    frame_px: (u32, u32),
    /// Output frame size of the full-frame pixels in `preview` (the fit base). While zoomed,
    /// `frame_px` can move ahead of it when an edit changes the frame; `render_inner` then
    /// renders a new fit before deriving any ROI from the new shape.
    base_frame_px: (u32, u32),
    /// Monotonic counter bumped on every record edit or open; paired with `fit_preview_rev`
    /// so returning from zoom to fit skips re-rendering when `preview` is already fresh.
    edit_rev: u64,
    fit_preview_rev: u64,
    /// Last reported photo dimensions for restoring the status bar on instant unzoom.
    last_original: (u32, u32),
    last_editing: Option<(u32, u32)>,
    status: String,
    selected: Option<InstanceId>,
    /// A tool opened from the tool bar that is still at schema defaults and not yet in
    /// `rec.stack`. Promoted into `rec.stack` (at `Engine::insert_index`) on the first real
    /// value change; closing the panel leaves the stack untouched.
    pending: Option<Instance>,
    show_stack: bool,
    /// Active drag-and-drop reorder in the stack panel.
    stack_drag: Option<StackDrag>,
    /// The RAW settings panel (demosaic choice) is open. It is its own panel entry, so it
    /// never appears merely because no tool is selected.
    raw_open: bool,
    /// Starting values for active widget drags (relative drag + cancel restore).
    pub(crate) wheel_drag: Option<WheelVal>,
    pub(crate) curve_drag: Option<Curve>,
    pub(crate) canvas_drag: Option<CanvasDrag>,
    /// Widget keys whose current pointer gesture ever crossed the drag slop. A slider or
    /// range bar then stays a drag even if the pointer returns to where it started, so the
    /// release is not mistaken for a tap.
    pub(crate) drag_moved: HashSet<String>,
    /// Which wheel a multi-wheel group shows, per tool instance and group path (the path's
    /// dotted form; empty for a tool's top-level params). Missing entries mean the first wheel.
    wheel_selection: HashMap<(InstanceId, String), usize>,
    /// The open tab of each tabbed tool's panel (see [`tabbed`]); missing means the first.
    tabs: HashMap<InstanceId, usize>,
    /// Which instance's overlay the current base preview shows uncropped (see [`crop_view`]);
    /// updated when a full-frame answer lands. On-canvas handles are hidden until it matches
    /// the open panel, so they never draw over a preview of the other shape.
    base_crop_view: Option<InstanceId>,
    /// Advisory warning from the last successful reorder. Kept apart from `status` so renders
    /// cannot overwrite it; cleared by the next edit or successful reorder.
    warning: Option<String>,
    /// The instance the last preview request showed uncropped (see [`crop_view`]); `poll`
    /// re-renders when the panel's crop view changes.
    shown_crop_view: Option<InstanceId>,
    /// JPEG bytes rendered but not yet written: the output file is only ever created
    /// after these exist, so a failed export never leaves a 0-byte file behind.
    pending_jpeg: Option<Vec<u8>>,
    /// Bumped on every preview render request and every photo open; jobs and answers
    /// from an older generation never reach the preview.
    generation: Arc<AtomicU64>,
    /// Open identity, separate from `generation` (which edits also bump): raised on
    /// every open request and by `engine_lost`. An open worker whose id no longer
    /// matches was superseded and must not touch the engine; `open_result` drops its
    /// answer. Sharing `generation` here would let a mere slider edit cancel an open.
    open_gen: Arc<AtomicU64>,
    /// Bumped by `engine_lost`; export answers tagged with an older epoch belong to a
    /// dead engine and are dropped in `poll`.
    engine_epoch: u64,
    /// Serializes GPU renders: Rune's worker pool runs up to four jobs of one slot at
    /// once, and overlapping full renders would multiply GPU memory use.
    render_lock: Arc<Mutex<()>>,
    /// Rasterized icons: UI icons by name, tool icons by tool id.
    icons: HashMap<String, Pixels>,
}

impl State {
    fn new() -> Self {
        let mut icons = HashMap::new();
        for (name, svg) in UI_ICONS {
            if let Some(p) = svg_pixels(svg) {
                icons.insert(format!("ui:{name}"), p);
            }
        }
        Self {
            engine: None,
            startup: Latest::default(),
            opened: Latest::default(),
            rendered: Latest::default(),
            settle: Latest::default().debounce(Duration::from_millis(SETTLE_MS)),
            exported: Latest::default(),
            saved: Latest::default(),
            rec: None,
            name: String::new(),
            preview: Pixels::new(),
            has_preview: false,
            zoom: ZoomView::default(),
            zoom_tile: None,
            frame_px: (0, 0),
            base_frame_px: (0, 0),
            edit_rev: 0,
            fit_preview_rev: 0,
            last_original: (0, 0),
            last_editing: None,
            status: "Starting GPU…".into(),
            selected: None,
            pending: None,
            show_stack: false,
            stack_drag: None,
            raw_open: false,
            wheel_drag: None,
            curve_drag: None,
            canvas_drag: None,
            drag_moved: HashSet::new(),
            wheel_selection: HashMap::new(),
            tabs: HashMap::new(),
            base_crop_view: None,
            warning: None,
            shown_crop_view: None,
            pending_jpeg: None,
            generation: Arc::new(AtomicU64::new(0)),
            open_gen: Arc::new(AtomicU64::new(0)),
            engine_epoch: 0,
            render_lock: Arc::new(Mutex::new(())),
            icons,
        }
    }

    fn clear_drags(&mut self) {
        self.wheel_drag = None;
        self.curve_drag = None;
        self.canvas_drag = None;
        self.drag_moved.clear();
    }

    /// Changes the open tool, ending any drag whose handler would otherwise write the
    /// previously open instance.
    fn set_selected(&mut self, id: Option<InstanceId>) {
        if self.selected != id {
            self.clear_drags();
        }
        self.selected = id;
    }

    /// Replaces the pending tool, ending drags when the instance changes.
    fn set_pending(&mut self, inst: Option<Instance>) {
        if self.pending.as_ref().map(|p| p.id) != inst.as_ref().map(|p| p.id) {
            self.clear_drags();
        }
        self.pending = inst;
    }

    /// Moves the pending instance into the stack without ending a drag that is already
    /// writing it: promotion keeps the same id, so the handlers stay valid.
    fn promote_pending(&mut self, id: InstanceId) {
        self.pending = None;
        self.selected = Some(id);
    }

    fn clear_pending(&mut self) {
        if let Some(inst) = self.pending.take() {
            self.wheel_selection.retain(|(id, _), _| *id != inst.id);
            self.tabs.remove(&inst.id);
            self.clear_drags();
        }
    }

    fn reset_view_state(&mut self) {
        self.set_selected(None);
        self.clear_pending();
        self.show_stack = false;
        self.stack_drag = None;
        self.raw_open = false;
        self.clear_drags();
        self.zoom.reset();
        self.zoom_tile = None;
        self.frame_px = (0, 0);
        self.base_frame_px = (0, 0);
        self.fit_preview_rev = 0;
        self.last_original = (0, 0);
        self.last_editing = None;
        self.tabs.clear();
        self.wheel_selection.clear();
        self.base_crop_view = None;
        self.shown_crop_view = None;
        self.warning = None;
    }

    /// Finds an instance by id in either `rec.stack` or the uncommitted `pending` slot.
    pub(crate) fn find_instance(&self, id: InstanceId) -> Option<&Instance> {
        if let Some(p) = &self.pending
            && p.id == id
        {
            return Some(p);
        }
        self.rec.as_ref()?.find(id)
    }

    /// Whether `preview` is the fit base for the current output frame and crop view. While
    /// this is false, a zoomed ROI would be derived from the wrong shape or content, so
    /// `render_inner` renders the full fit first.
    fn base_is_current(&self, next_crop_view: Option<InstanceId>) -> bool {
        self.base_crop_view == next_crop_view && self.base_frame_px == self.frame_px
    }

    /// Current preview aspect ratio (output frame width / height).
    fn preview_aspect(&self) -> f32 {
        if self.frame_px.0 > 0 && self.frame_px.1 > 0 {
            self.frame_px.0 as f32 / self.frame_px.1 as f32
        } else {
            self.preview
                .with_rgba(|w, h, _| w as f32 / h.max(1) as f32)
                .unwrap_or(1.0)
        }
    }

    /// Re-renders the preview (full frame at fit, or visible ROI while zoomed) on a worker
    /// thread. Pixels are applied in `poll` only when the answer is still the newest.
    fn render(&mut self, quality: Quality) {
        self.render_inner(quality, true);
    }

    /// Renders the full fit frame even while zoomed. Used when the frame or the crop view
    /// changed: the base pixels must match the new view before a fresh ROI is derived.
    fn render_fit(&mut self, quality: Quality) {
        self.render_inner(quality, false);
    }

    fn render_inner(&mut self, quality: Quality, allow_zoom: bool) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let next_crop_view = crop_view(self);
        self.shown_crop_view = next_crop_view;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // A new request supersedes any gesture-end fallback. `poll` starts one only when
        // an interactive frame has actually landed and nothing newer is in flight, so a
        // continuous drag never pays for a full render; the release renders Final itself.
        self.settle.cancel();
        // The ROI is derived from the base preview's frame and crop view. If either is
        // stale (an edit changed the frame, or the panel switched to/from a crop edit), a
        // zoomed ROI would be drawn over the wrong base: render the whole fit first.
        let zoom_req =
            if allow_zoom && self.zoom.is_zoomed() && self.base_is_current(next_crop_view) {
                let aspect = self.preview_aspect();
                Some(ZoomRequest {
                    uv: self.zoom.visible_uv(aspect),
                    displayed_width_px: self.zoom.displayed_width_px(aspect),
                })
            } else {
                None
            };
        let edit_rev = self.edit_rev;
        let (lock, gens) = (self.render_lock.clone(), self.generation.clone());
        self.status = "Rendering…".into();
        self.rendered.request((), move |_| {
            guard(
                move || {
                    // Stale while queued: a newer render or photo open superseded this one.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    // One GPU render at a time; a panic under the lock must not poison it.
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    // Stale after waiting behind another render: skip the GPU work.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation, quality));
                    }
                    render_preview(
                        &eng,
                        &rec,
                        generation,
                        quality,
                        zoom_req,
                        next_crop_view,
                        edit_rev,
                    )
                },
                |e| e,
            )
        });
    }

    /// What the preview renders: the record, except that while a crop is being edited
    /// ([`crop_view`]) that instance shows every transform but no crop, so the crop box can
    /// be drawn over everything it could keep.
    fn preview_record(&self) -> Option<EditRecord> {
        let mut rec = self.rec.clone()?;
        if let Some(id) = crop_view(self)
            && let Some(inst) = rec.find_mut(id)
            && let Some(p) = prism_tools::geometry_uncropped(&inst.params)
        {
            inst.params = p;
        }
        Some(rec)
    }

    /// Resets zoom to fit and refreshes the full-frame preview only if edits landed while
    /// zoomed in; otherwise the existing fit preview is already up to date.
    fn reset_zoom(&mut self) {
        self.zoom.reset();
        self.finish_unzoom();
    }

    fn finish_unzoom(&mut self) {
        self.zoom_tile = None;
        if self.rec.is_none() {
            return;
        }
        if self.fit_preview_rev != self.edit_rev || !self.has_preview {
            self.render(Quality::Final);
        } else {
            // Cancel any superseded zoomed render and restore the photo status line.
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.settle.cancel();
            if self.last_original.0 > 0 {
                self.status = photo_status(&self.name, self.last_original, self.last_editing);
            }
        }
    }

    /// Applies an edit to the record and re-renders the preview.
    fn edit(&mut self, quality: Quality, f: impl FnOnce(&mut EditRecord)) {
        if let Some(rec) = &mut self.rec {
            self.warning = None;
            f(rec);
            self.edit_rev += 1;
            self.render(quality);
        }
    }

    /// Opens `handle` as the next photo on a worker thread, releasing the previous one.
    /// Concurrent opens are latest-wins: the worker of a superseded open bails before
    /// touching the engine (see `open_photo`), so it can never wipe the newer photo's
    /// source out from under it.
    fn open(&mut self, handle: FileHandle) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        // Both bumps happen on the UI thread, the moment the picker answered: every
        // in-flight preview is stale from now on (its source is about to be freed), and
        // this open owns the generation the worker must still see to be allowed to
        // touch the engine.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.settle.cancel();
        let open_gen = self.open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.status = format!("Opening {}…", handle.name());
        let (gens, lock) = (self.open_gen.clone(), self.render_lock.clone());
        self.opened.request(handle, move |h| {
            // A panicked open leaves the engine in an unknown state: assume the worst
            // (the previous photo was already released) and report it as such.
            guard(
                move || open_photo(&eng, &gens, open_gen, &lock, h),
                |panic| OpenErr::cleared(panic, open_gen),
            )
        });
    }

    /// Renders the current photo to JPEG bytes on a worker thread. The save dialog only
    /// opens once the bytes exist, so a failed render never creates the output file.
    fn export(&mut self) {
        if self.rec.is_none()
            || self.exported.is_pending()
            || self.saved.is_pending()
            || self.pending_jpeg.is_some()
        {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.clone()) else {
            return;
        };
        let (lock, name, epoch) = (
            self.render_lock.clone(),
            self.name.clone(),
            self.engine_epoch,
        );
        let source_id = rec.source.id.clone();
        self.status = "Exporting full resolution…".into();
        self.exported.request((), move |_| {
            guard(
                move || {
                    // Shares the render lock with previews and opens: one GPU render
                    // at a time.
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    let jpeg = export_jpeg(&eng, &rec)?;
                    // Tag the bytes with what produced them: `poll` drops them if the
                    // active photo or the engine changed while the render ran.
                    Ok(ExportOut {
                        source_id,
                        name,
                        engine_epoch: epoch,
                        jpeg,
                    })
                },
                |e| e,
            )
        });
    }

    /// Lands a finished open: a new photo replaces everything derived from the old one.
    /// An answer from a superseded open (a newer one requested, or a GPU reset — both
    /// bump the open generation) is ignored: its worker bailed without touching the
    /// engine, so the photo on screen stays exactly as it was.
    fn open_result(&mut self, r: Result<Opened, OpenErr>) {
        let current = self.open_gen.load(Ordering::SeqCst);
        match r {
            Ok(o) if o.open_gen != current => {}
            Err(e) if e.open_gen != current => {}
            Ok(o) => {
                // Any render still in flight was for the previous photo (or a mid-open
                // edit of it): supersede it before swapping the record.
                self.generation.fetch_add(1, Ordering::SeqCst);
                self.rec = Some(o.rec);
                self.name = o.name;
                self.reset_view_state();
                self.edit_rev += 1;
                self.has_preview = false;
                self.render(Quality::Final);
            }
            Err(e) => {
                if self.gpu_lost() {
                    self.engine_lost();
                    return;
                }
                if e.cleared {
                    // The open already released the previous photo's pixels from the
                    // engine; show the empty state rather than a photo that can no
                    // longer render.
                    self.rec = None;
                    self.name.clear();
                    self.reset_view_state();
                    self.has_preview = false;
                }
                // An early failure (unreadable or empty file) never touched the engine:
                // the current photo, its edits and its preview are kept, and only the
                // status bar reports the error.
                self.status = format!("Could not open: {}", e.msg);
            }
        }
    }

    /// True when the engine's GPU device was lost; it must be recreated.
    fn gpu_lost(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_gpu_lost())
    }

    /// A lost GPU device: drop the engine, clear everything derived from it and start a
    /// fresh one. The photo must be reopened on the new engine.
    fn engine_lost(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Everything in flight belongs to the dead engine: cancel it so no answer
        // lands, and bump the open generation and engine epoch so an answer that
        // already landed is dropped by the tags in `poll` and `open_result`.
        self.opened.cancel();
        self.settle.cancel();
        self.exported.cancel();
        self.open_gen.fetch_add(1, Ordering::SeqCst);
        self.engine_epoch += 1;
        self.engine = None;
        self.rec = None;
        self.name.clear();
        self.reset_view_state();
        self.has_preview = false;
        self.pending_jpeg = None;
        self.status = "GPU reset — reopen the photo".into();
        self.startup.request((), |_| guard(make_engine, |e| e));
    }

    fn set_engine(&mut self, eng: Arc<Engine>) {
        for def in eng.registry().tools() {
            let p = match &def.icon {
                Icon::Svg(svg) => svg_pixels(svg),
                Icon::Raster(png) => png_pixels(png),
            };
            if let Some(p) = p {
                self.icons.insert(def.id.0.clone(), p);
            }
        }
        self.engine = Some(eng);
    }

    /// The wheel a multi-wheel group shows, clamped to `count` (a schema change may shrink it).
    pub(crate) fn wheel_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.wheel_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    /// Remembers the selected wheel for this tool instance and group.
    pub(crate) fn select_wheel(&mut self, id: InstanceId, group: &str, index: usize) {
        self.wheel_selection.insert((id, group.to_string()), index);
    }
}

// ── icons ───────────────────────────────────────────────────────────

/// Rasterizes an SVG icon synchronously (so icons never appear late or blank).
fn svg_pixels(svg: &str) -> Option<Pixels> {
    let svg = svg.replace("currentColor", ICON_COLOR);
    let tree = resvg::usvg::Tree::from_str(&svg, &resvg::usvg::Options::default()).ok()?;
    let size = tree.size();
    let scale = ICON_PX as f32 / size.width().max(size.height());
    let mut pm = resvg::tiny_skia::Pixmap::new(ICON_PX, ICON_PX)?;
    resvg::render(
        &tree,
        resvg::tiny_skia::Transform::from_scale(scale, scale),
        &mut pm.as_mut(),
    );
    let rgba = pm
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect();
    let px = Pixels::new();
    px.set(ICON_PX, ICON_PX, rgba);
    Some(px)
}

fn png_pixels(png: &[u8]) -> Option<Pixels> {
    let img = image::load_from_memory(png).ok()?.to_rgba8();
    let px = Pixels::new();
    px.set(img.width(), img.height(), img.into_raw());
    Some(px)
}

// ── background work ─────────────────────────────────────────────────

/// Runs a background job, turning a panic into an error: Rune settles a panicking
/// worker with nothing and never wakes the UI, so every worker must answer, even on
/// panic. `on_panic` builds the error the slot expects from the panic's text.
fn guard<T, E>(
    work: impl FnOnce() -> Result<T, E>,
    on_panic: impl FnOnce(String) -> E,
) -> Result<T, E> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(work)) {
        Ok(r) => r,
        // `&*p`, never `&p`: coercing `&Box<dyn Any …>` at the call site builds a fat
        // pointer to the box itself, and every payload downcast would fail.
        Err(p) => Err(on_panic(panic_text(&*p))),
    }
}

/// A panic payload as text (`panic!` payloads are `String` or `&str`).
fn panic_text(p: &(dyn Any + Send)) -> String {
    if let Some(s) = p.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = p.downcast_ref::<String>() {
        s.clone()
    } else {
        "worker panicked".into()
    }
}

/// A GPU device of Prism's own.
#[cfg(not(test))]
fn gpu_context() -> Result<GpuContext, String> {
    GpuContext::headless().map_err(|e| e.to_string())
}

/// Tests share one device across all engines (see `tests::gpu_context`).
#[cfg(test)]
use tests::gpu_context;

fn make_engine() -> Result<Arc<Engine>, String> {
    let gpu = gpu_context()?;
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    let eng = Engine::new(gpu, reg);
    eng.set_max_tile(MAX_TILE.min(eng.max_tile()));
    // Memory budgets: the cache and upload LRUs cap GPU memory, the megapixel limit is the
    // decode threshold — raws over it still open, but as a downscaled proxy for editing
    // (export stays full resolution). Phones get tighter budgets than the desktop runner.
    #[cfg(target_os = "android")]
    {
        eng.set_cache_budget(64 * 1024 * 1024);
        eng.set_upload_budget(48 * 1024 * 1024);
        eng.set_max_megapixels(64);
    }
    #[cfg(not(target_os = "android"))]
    {
        eng.set_cache_budget(256 * 1024 * 1024);
        eng.set_upload_budget(128 * 1024 * 1024);
        eng.set_max_megapixels(128);
    }
    Ok(Arc::new(eng))
}

/// One finished preview render: pixels plus the generation they belong to. `poll`
/// applies the pixels only when the generation still matches the app's.
struct PreviewOut {
    generation: u64,
    /// Which gesture state produced this frame: a Final frame concludes the status line,
    /// an Interactive one arms the settle fallback.
    quality: Quality,
    /// The photo's original full-resolution size, before any crop or rotate (for the
    /// status bar).
    original: (u32, u32),
    /// The size of the source being edited, when it differs from `original` (an over-cap
    /// raw opened as a downscaled proxy).
    editing: Option<(u32, u32)>,
    /// Output frame size at scale 1.0 (after crop/rotate).
    frame_px: (u32, u32),
    /// Normalised `[u0, v0, u1, v1]` if this is a zoomed ROI tile, or `None` for full-frame.
    roi_uv: Option<[f32; 4]>,
    /// Which instance this request showed uncropped ([`crop_view`]), captured with the
    /// request so a full-frame answer can record exactly what its base pixels show.
    crop_view: Option<InstanceId>,
    /// Edit revision of the record that produced these pixels.
    edit_rev: u64,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

impl PreviewOut {
    /// Answer of a job that found itself stale; `poll` drops it by generation.
    fn skip(generation: u64, quality: Quality) -> Self {
        Self {
            generation,
            quality,
            original: (0, 0),
            editing: None,
            frame_px: (0, 0),
            roi_uv: None,
            crop_view: None,
            edit_rev: 0,
            w: 0,
            h: 0,
            rgba: Vec::new(),
        }
    }
}

/// Renders the preview off the UI thread (either the full frame at fit, or only the visible
/// ROI at screen resolution while zoomed). Pixels are applied on the UI thread in `poll`.
///
/// Proxy policy:
/// - At fit (and at zoomed scales `<= fit_proxy_scale`), both Interactive and Final pass
///   `.develop_at(fit_proxy_scale)`, reusing the cached 1600 px full-frame proxy with zero
///   rebuilds.
/// - When zoomed past `fit_proxy_scale`, we pass `.develop_at(1.0)` so the engine renders the
///   small visible ROI directly without rebuilding or evicting the full-frame fit proxy.
fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
    zoom: Option<ZoomRequest>,
    crop_view: Option<InstanceId>,
    edit_rev: u64,
) -> Result<PreviewOut, String> {
    // The frame at scale 1 sets the preview density. The status line reports source sizes
    // instead: a crop or a rotate changes the frame, never the source.
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let source = eng.source_size(rec).map_err(|e| e.to_string())?;
    let orig = eng.source_original_size(rec).map_err(|e| e.to_string())?;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let long = source.long_edge().max(1) as f32;

    let (req, roi_meta) = if let Some(z) = zoom {
        let frame_pt = [frame.w as f32 / long, frame.h as f32 / long];
        let roi = Rect::new(
            Pt::new(z.uv[0] * frame_pt[0], z.uv[1] * frame_pt[1]),
            Pt::new(z.uv[2] * frame_pt[0], z.uv[3] * frame_pt[1]),
        );
        let screen_scale = (z.displayed_width_px / frame.w.max(1) as f32).min(1.0);
        let roi_long_1 = (roi.width() * long).max(roi.height() * long).max(1.0);
        let cap_scale = (PREVIEW_LONG_EDGE / roi_long_1).min(1.0);
        let final_scale = screen_scale.min(cap_scale).max(1.0 / long);
        let scale = match quality {
            Quality::Final => final_scale,
            Quality::Interactive => (final_scale * 0.5).max(1.0 / long),
        };
        // Reuse the cached fit proxy whenever it is at least as fine as `scale`; above that,
        // `develop_at(1.0)` turns the full-frame proxy off for this ROI render so we only
        // develop the small visible patch and keep the cached fit proxy intact for zoom-out.
        let proxy_scale = if scale <= fit_proxy_scale {
            Some(fit_proxy_scale)
        } else {
            Some(1.0)
        };
        (
            RenderRequest {
                roi: Some(roi),
                scale,
                proxy_scale,
            },
            Some((roi, frame_pt, scale)),
        )
    } else {
        let scale = match quality {
            Quality::Final => fit_proxy_scale,
            Quality::Interactive => {
                (INTERACTIVE_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0)
            }
        };
        (RenderRequest::full(scale).develop_at(fit_proxy_scale), None)
    };

    // Read back at the output bit depth so there is no CPU float→u8 pass.
    let (size, out, _) = eng
        .render_pixels_native(rec, req)
        .map_err(|e| e.to_string())?;
    let rgba: Vec<u8> = match out {
        RenderedPixels::Rgba8(bytes) => bytes,
        // The app's records always use the default U8 output target, so the other arms
        // are unreachable here; Rune's `Pixels` is RGBA8, so they'd need a CPU conversion.
        _ => return Err("preview: non-8-bit output".into()),
    };
    let roi_uv = roi_meta.map(|(roi, frame_pt, scale)| {
        // Match `Engine::out_region`'s exact integer pixel origin so the sharp tile lines up
        // to the pixel over the upscaled fit preview.
        let ox = (roi.min.x * long * scale).round();
        let oy = (roi.min.y * long * scale).round();
        let fw = (frame_pt[0] * long * scale).max(1.0);
        let fh = (frame_pt[1] * long * scale).max(1.0);
        [
            ox / fw,
            oy / fh,
            (ox + size.w as f32) / fw,
            (oy + size.h as f32) / fh,
        ]
    });
    Ok(PreviewOut {
        generation,
        quality,
        original: (orig.w, orig.h),
        editing: (source != orig).then_some((source.w, source.h)),
        frame_px: (frame.w, frame.h),
        roi_uv,
        crop_view,
        edit_rev,
        w: size.w,
        h: size.h,
        rgba,
    })
}

/// The status line of a landed photo, in source sizes (crop and rotate don't change it).
/// For a proxied over-cap raw it says the photo is edited at reduced resolution and gives
/// both sizes; otherwise only the photo's size.
fn photo_status(name: &str, original: (u32, u32), editing: Option<(u32, u32)>) -> String {
    let (w, h) = original;
    match editing {
        Some((ew, eh)) => format!("{name} · {ew}×{eh} of {w}×{h} (reduced resolution)"),
        None => format!("{name} · {w}×{h}"),
    }
}

/// Opens `handle` off the UI thread. `open_gen` is this open's identity in `gens`
/// (bumped by every open request and by `engine_lost`): the worker checks it before
/// and after acquiring `lock`, and a superseded open bails without touching the
/// engine — it can never wipe a newer photo's source out from under it. Early
/// failures (unreadable or empty file) happen before the engine is touched and leave
/// the current photo intact; everything from `clear_sources` on runs under `lock`, so
/// an in-flight preview or export never loses its source mid-render.
fn open_photo(
    eng: &Engine,
    gens: &AtomicU64,
    open_gen: u64,
    lock: &Mutex<()>,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    // One read into memory, moved once into the shared buffer `MemorySource` hands the
    // decoder through `SourceIo::bytes`, so decoding reuses it without re-reading.
    // This stays outside `lock`: file I/O must not block rendering.
    let bytes: Arc<Vec<u8>> = Arc::new(
        handle
            .read_bytes()
            .map_err(|e| OpenErr::early(format!("read failed: {e}"), open_gen))?,
    );
    if bytes.is_empty() {
        return Err(OpenErr::early("the file is empty", open_gen));
    }
    let name = handle.name().to_string();
    // Identity from the bytes, not the display name: two photos with the same file name
    // are different sources. The name stays for display and the export suggestion.
    let hash = hash_bytes(&bytes);
    let src = MemorySource {
        id: SourceId(format!("photo-{hash:016x}-{}", bytes.len())),
        bytes,
    };
    // Stale while queued: a newer open (or a GPU reset) superseded this one; touching
    // the engine now could wipe the newer photo's source.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early("superseded", open_gen));
    }
    // One GPU render at a time; a panic under the lock must not poison it.
    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
    // Stale after waiting behind a render: skip the engine work entirely.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early("superseded", open_gen));
    }
    // Release the previous photo before decoding this one, so two full photos are
    // never in RAM at once. From here on a failed open leaves the app without a photo
    // rather than with one whose pixels are gone.
    eng.clear_sources();
    let (_, rec) = eng
        .open(&src, &SessionStore)
        .map_err(|e| OpenErr::cleared(e.to_string(), open_gen))?;
    Ok(Opened {
        rec,
        name,
        open_gen,
    })
}

/// Renders the full-resolution JPEG into memory (no file is touched yet).
fn export_jpeg(eng: &Engine, rec: &EditRecord) -> Result<Vec<u8>, String> {
    eng.export_jpeg_bytes(rec, 92).map_err(|e| e.to_string())
}

/// Writes finished JPEG bytes to the chosen file.
fn write_jpeg(handle: &FileHandle, jpeg: &[u8]) -> Result<String, String> {
    handle
        .write_bytes(jpeg)
        .map_err(|e| format!("write failed: {e}"))?;
    Ok(handle.name().to_string())
}

fn setup(s: &mut State, waker: Waker) {
    s.startup.set_waker(waker.clone());
    s.opened.set_waker(waker.clone());
    s.rendered.set_waker(waker.clone());
    s.settle.set_waker(waker.clone());
    s.exported.set_waker(waker.clone());
    s.saved.set_waker(waker);
    // A desktop scene may already have opened a photo on its own engine before setup runs;
    // starting a second one here would replace it out from under the photo.
    if s.engine.is_none() {
        s.startup.request((), |_| guard(make_engine, |e| e));
    }
}

fn poll(s: &mut State, _clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    // Opening or leaving a crop (tab switch, panel close, another tool) changes what the
    // preview shows without editing the record. While zoomed the fit base is stale too, so
    // refresh it first; the ROI is re-derived once that full frame lands.
    if s.has_preview && s.rec.is_some() && crop_view(s) != s.shown_crop_view {
        s.edit_rev += 1;
        if s.zoom.is_zoomed() {
            s.render_fit(Quality::Final);
        } else {
            s.render(Quality::Final);
        }
        changed = true;
    }
    // A zoomed view keeps its pan and tile valid through stage changes (the panel opening
    // or closing) and frame changes. Re-clamp every frame; if the sharp tile no longer
    // covers the visible region (and nothing is already rendering), re-derive it.
    let mut zoom_refresh = false;
    if s.has_preview && s.zoom.is_zoomed() {
        let aspect = s.preview_aspect();
        s.zoom.reclamp(aspect);
        let want = s.zoom.visible_uv(aspect);
        let covered = s.zoom_tile.as_ref().is_some_and(|t| {
            (s.frame_px == (0, 0) || t.frame_px == s.frame_px) && uv_covers(t.uv, want)
        });
        if !covered && !s.rendered.is_pending() {
            zoom_refresh = true;
        }
    }
    if let Some(r) = s.startup.take() {
        changed = true;
        match r {
            Ok(eng) => {
                s.set_engine(eng);
                // A scene may already have opened a photo on its own engine before this
                // async startup answer lands; never tell the user to open one over it.
                if s.rec.is_none() && !s.status.starts_with("GPU reset") {
                    s.status = "Open a photo to start.".into();
                }
            }
            Err(e) => s.status = format!("GPU unavailable: {e}"),
        }
    }
    if let Some(r) = s.opened.take() {
        changed = true;
        s.open_result(r);
    }
    if let Some(r) = s.rendered.take() {
        changed = true;
        match r {
            Ok(p) => {
                // Only the current generation's pixels reach the preview: an answer
                // computed before the latest open or a newer request is stale. Every
                // request bumps the generation and has exactly one quality, so a late
                // Interactive answer can never overwrite the Final frame requested after it.
                if p.generation == s.generation.load(Ordering::SeqCst) && s.rec.is_some() {
                    let old_frame = s.frame_px;
                    let frame_changed =
                        p.frame_px.0 > 0 && p.frame_px.1 > 0 && p.frame_px != old_frame;
                    // A zoomed ROI that came back with a new frame was derived from the old
                    // fit base and must not move `frame_px`: the base would then claim a
                    // shape its pixels do not have, so a later ROI would look current and
                    // the fit refresh would never be requested again.
                    let reject_roi = p.roi_uv.is_some() && frame_changed && s.zoom.is_zoomed();
                    if !reject_roi && p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                        s.frame_px = p.frame_px;
                    }
                    if p.original.0 > 0 {
                        s.last_original = p.original;
                        s.last_editing = p.editing;
                    }
                    let mut request_fit = false;
                    let mut request_roi = false;
                    if let Some(uv) = p.roi_uv {
                        if reject_roi {
                            // The ROI was derived from the pre-edit frame. Drop it and
                            // refresh the fit base for the new frame before deriving a new
                            // visible region.
                            s.zoom_tile = None;
                            request_fit = true;
                        } else {
                            let px = s
                                .zoom_tile
                                .as_ref()
                                .map(|t| t.pixels.clone())
                                .unwrap_or_default();
                            px.set(p.w, p.h, p.rgba);
                            s.zoom_tile = Some(ZoomTile {
                                pixels: px,
                                uv,
                                #[cfg(test)]
                                quality: p.quality,
                                frame_px: p.frame_px,
                            });
                        }
                    } else {
                        s.preview.set(p.w, p.h, p.rgba);
                        s.has_preview = true;
                        if p.quality == Quality::Final {
                            s.fit_preview_rev = p.edit_rev;
                        }
                        if p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                            s.base_frame_px = p.frame_px;
                        }
                        // The answer names what it actually rendered uncropped; never infer
                        // that from the newest request, which this answer may have superseded.
                        s.base_crop_view = p.crop_view;
                        // A full frame is the base, never the sharp zoom tile: ask for the
                        // visible ROI against the freshly landed frame.
                        s.zoom_tile = None;
                        if s.zoom.is_zoomed() {
                            request_roi = true;
                        }
                    }
                    // Keep pan valid whenever the frame, the stage (panel open/close) or
                    // the aspect changed. Then make sure the tile still covers what is on
                    // screen; if not, re-derive it from the clamped view.
                    if s.zoom.is_zoomed() {
                        let aspect = s.preview_aspect();
                        s.zoom.reclamp(aspect);
                        if !request_fit && !request_roi {
                            let want = s.zoom.visible_uv(aspect);
                            let covered = s.zoom_tile.as_ref().is_some_and(|t| {
                                (s.frame_px == (0, 0) || t.frame_px == s.frame_px)
                                    && uv_covers(t.uv, want)
                            });
                            if !covered {
                                request_roi = true;
                            }
                        }
                    }
                    // Only the full frame concludes the status line; an interactive frame
                    // still has its final render coming.
                    if !s.rendered.is_pending() && p.quality == Quality::Final {
                        s.status = photo_status(&s.name, p.original, p.editing);
                    }
                    // A control with no end flag (the colour picker, or wheel zoom) must not
                    // stay coarse: once its interactive frame is on screen and no newer render
                    // is in flight, a short pause renders the final frame.
                    if p.quality == Quality::Interactive && !s.rendered.is_pending() {
                        s.settle.request(p.generation, |g| g);
                    }
                    if request_fit {
                        s.render_fit(Quality::Final);
                    } else if request_roi {
                        s.render(Quality::Final);
                    }
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.status = format!("Render failed: {e}");
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
    }
    if let Some(generation) = s.settle.take() {
        // No interactive frame replaced this gesture's newest one within the pause, so it
        // ended without reporting (the colour picker has no end flag): render the final.
        changed = true;
        if generation == s.generation.load(Ordering::SeqCst) && s.rec.is_some() {
            s.render(Quality::Final);
        }
    }
    if let Some(r) = s.exported.take() {
        changed = true;
        match r {
            Ok(out) => {
                // The bytes exist, but only now that they are still the active photo's
                // (rendered on the current engine) may the dialog ask where they go. A
                // photo switch or GPU reset since the request makes them stale: no save
                // dialog (and so no file) for them.
                let still_active = s
                    .rec
                    .as_ref()
                    .is_some_and(|rec| rec.source.id == out.source_id);
                if still_active && s.engine_epoch == out.engine_epoch {
                    s.pending_jpeg = Some(out.jpeg);
                    s.status = "Saving…".into();
                    // The name from export time, not the (possibly changed) current
                    // one: these bytes were rendered for that file.
                    let stem = out
                        .name
                        .rsplit_once('.')
                        .map(|(a, _)| a)
                        .unwrap_or(&out.name)
                        .to_string();
                    let options = FileDialogOptions {
                        title: "Export JPEG".into(),
                        file_name: Some(format!("{stem}-prism.jpg")),
                        ..Default::default()
                    }
                    .filter("JPEG", &["jpg"]);
                    tx.pick_save_file(options, |s: &mut State, res, _tx: &mut Tx| match res {
                        Ok(Some(handle)) => {
                            let Some(jpeg) = s.pending_jpeg.take() else {
                                return;
                            };
                            s.status = "Writing JPEG…".into();
                            s.saved.request((handle, jpeg), move |(h, b)| {
                                guard(move || write_jpeg(&h, &b), |e| e)
                            });
                        }
                        Ok(None) => {
                            s.pending_jpeg = None;
                            s.status = "Export cancelled".into();
                        }
                        Err(e) => {
                            s.pending_jpeg = None;
                            s.status = format!("Picker failed: {e}");
                        }
                    });
                }
                // Stale export: dropped silently; whatever superseded it owns the status.
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.status = format!("Export failed: {e}");
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
    }
    if let Some(r) = s.saved.take() {
        changed = true;
        s.status = match r {
            Ok(name) => format!("Exported {name}"),
            Err(e) => format!("Export failed: {e}"),
        };
    }
    if zoom_refresh && !s.rendered.is_pending() {
        s.render(Quality::Final);
        changed = true;
    }
    changed
}

// ── edits ───────────────────────────────────────────────────────────

/// Selects the topmost instance of `tool` if it is already in the stack, closes its panel if
/// it already owns the open panel, or opens a pending (not-yet-added) instance at defaults.
/// A pending tool is only inserted into `rec.stack` on its first real parameter change.
fn tap_tool(s: &mut State, tool: &ToolId) {
    let Some((existing, next_id)) = s.rec.as_ref().map(|rec| {
        let existing = rec.stack.iter().rev().find_map(|e| match e {
            StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
            _ => None,
        });
        (existing, rec.next_id)
    }) else {
        return;
    };
    if let Some(id) = existing {
        s.clear_pending();
        if s.selected == Some(id) && !s.show_stack && !s.raw_open {
            s.set_selected(None);
            return;
        }
        s.set_selected(Some(id));
        s.show_stack = false;
        s.raw_open = false;
        return;
    }
    // Not in the stack yet: toggle the pending panel without mutating `rec.stack`.
    if s.pending.as_ref().is_some_and(|p| &p.tool == tool) && !s.show_stack && !s.raw_open {
        s.clear_pending();
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    s.clear_pending();
    // Reserve the next available InstanceId without mutating `rec.next_id` until commit:
    // widget keys, `wheel_selection`, and active drag closures keep the same id across
    // promotion into `rec.stack` so an active drag never drops mid-gesture.
    let id = InstanceId(next_id);
    s.set_pending(Some(Instance {
        id,
        tool: def.id.clone(),
        tool_version: def.version,
        enabled: true,
        params: def.default_params(),
        opacity: 1.0,
        blend: Blend::default(),
    }));
    s.set_selected(None);
    s.show_stack = false;
    s.raw_open = false;
}

fn add_tool(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    s.clear_pending();
    let mut new_id = None;
    s.edit(Quality::Final, |rec| {
        let idx = eng.insert_index(rec, tool);
        let inst = rec.instance(&def);
        new_id = Some(inst.id);
        rec.stack.insert(idx, StackEntry::Tool(inst));
    });
    s.set_selected(new_id);
    s.show_stack = false;
    s.raw_open = false;
}

/// Moves stack entry `id` to `target_stack_idx` (0 = first-applied / bottom, `len - 1` =
/// last-applied / top). Validates the proposed stack against [`Engine::validate`] and refuses
/// invalid moves (raw block entries, input-kind violations, or any `Issue::Error`) with a
/// short status message. Valid moves trigger exactly one [`Quality::Final`] render.
fn reorder_entry(s: &mut State, id: InstanceId, target_stack_idx: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    // Raw block entries (demosaic and mosaic tools) are fixed at the bottom.
    if let Some(raw) = &rec.raw
        && (raw.demosaic.id == id || raw.tools.iter().any(|t| t.id == id))
    {
        s.status = "RAW entries stay at the bottom".into();
        return false;
    }
    let Some(from) = rec.stack.iter().position(|e| e.id() == id) else {
        return false;
    };
    if rec.stack.is_empty() {
        return false;
    }
    let to = target_stack_idx.min(rec.stack.len() - 1);
    if from == to {
        return false;
    }
    let mut candidate = rec.clone();
    let entry = candidate.stack.remove(from);
    candidate.stack.insert(to, entry);
    let issues = eng.validate(&candidate);
    if let Some(msg) = issues.iter().find_map(|i| match i {
        Issue::Error { msg, .. } => Some(msg.clone()),
        Issue::Advisory { .. } => None,
    }) {
        s.status = format!("Cannot move: {msg}");
        return false;
    }
    let warnings: Vec<String> = issues
        .iter()
        .filter_map(|i| match i {
            Issue::Advisory { msg, .. } => Some(msg.clone()),
            Issue::Error { .. } => None,
        })
        .collect();
    s.edit(Quality::Final, |rec| {
        rec.stack = candidate.stack;
    });
    // Advisories never block a move (the stack is free), but they must stay visible after
    // the render status is replaced by the next frame.
    s.warning = (!warnings.is_empty()).then(|| warnings.join(" · "));
    true
}

fn toggle_entry(s: &mut State, id: InstanceId) {
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        return;
    }
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id) {
            i.enabled = !i.enabled;
        }
    });
}

fn remove_entry(s: &mut State, id: InstanceId) {
    if s.selected == Some(id) {
        s.set_selected(None);
    }
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        s.clear_pending();
        return;
    }
    s.wheel_selection.retain(|(instance, _), _| *instance != id);
    s.tabs.remove(&id);
    s.edit(Quality::Final, |rec| rec.stack.retain(|e| e.id() != id));
}

fn reset_entry(s: &mut State, id: InstanceId) {
    // A pending tool is already at defaults; resetting it must not insert it into the stack.
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id)
            && let Some(d) = eng.registry().tool(&i.tool)
        {
            i.params = d.default_params();
        }
    });
}

// ── schema-driven controls ──────────────────────────────────────────

/// Address of one number inside a (possibly nested) parameter value.
#[derive(Clone, Debug)]
enum Seg {
    Key(String),
    Index(usize),
    Comp(usize),
}

fn set_at(v: &mut ParamValue, path: &[Seg], x: f32) {
    use ParamValue as V;
    match (v, path) {
        (V::Float(f), []) => *f = x,
        (V::Int(i), []) => *i = x.round() as i32,
        (V::Bool(b), []) => *b = x > 0.5,
        (V::Enum(e), []) => *e = x.max(0.0) as usize,
        (V::Range(r), [Seg::Comp(c)]) => *[&mut r.lo, &mut r.hi, &mut r.feather][*c] = x,
        (V::Wheel(w), [Seg::Comp(c)]) => *[&mut w.hue, &mut w.sat, &mut w.lum][*c] = x,
        (V::Color(c), [Seg::Comp(i)]) => c[*i] = x,
        (V::Point(p), [Seg::Comp(c)]) => *[&mut p.x, &mut p.y][*c] = x,
        (V::Rect(r), [Seg::Comp(c)]) => {
            *[&mut r.min.x, &mut r.min.y, &mut r.max.x, &mut r.max.y][*c] = x
        }
        (V::Matrix3(m), [Seg::Comp(i)]) => m.0[*i / 3][*i % 3] = x as f64,
        (V::Struct(map), [Seg::Key(k), rest @ ..]) => {
            if let Some(v) = map.get_mut(k) {
                set_at(v, rest, x)
            }
        }
        (V::List(items), [Seg::Index(i), rest @ ..]) => {
            if let Some(v) = items.get_mut(*i) {
                set_at(v, rest, x)
            }
        }
        _ => {}
    }
}

/// Reads a scalar value addressed by `path` (mirroring [`set_at`]).
fn scalar_at(v: &ParamValue, path: &[Seg]) -> Option<f32> {
    use ParamValue as V;
    match (v, path) {
        (V::Float(f), []) => Some(*f),
        (V::Int(i), []) => Some(*i as f32),
        (V::Bool(b), []) => Some(if *b { 1.0 } else { 0.0 }),
        (V::Enum(e), []) => Some(*e as f32),
        (V::Range(r), [Seg::Comp(c)]) => [r.lo, r.hi, r.feather].get(*c).copied(),
        (V::Wheel(w), [Seg::Comp(c)]) => [w.hue, w.sat, w.lum].get(*c).copied(),
        (V::Color(c), [Seg::Comp(i)]) => c.get(*i).copied(),
        (V::Point(p), [Seg::Comp(c)]) => [p.x, p.y].get(*c).copied(),
        (V::Rect(r), [Seg::Comp(c)]) => [r.min.x, r.min.y, r.max.x, r.max.y].get(*c).copied(),
        (V::Matrix3(m), [Seg::Comp(i)]) => m.0.get(*i / 3)?.get(*i % 3).map(|&x| x as f32),
        (V::Struct(map), [Seg::Key(k), rest @ ..]) => scalar_at(map.get(k)?, rest),
        (V::List(items), [Seg::Index(i), rest @ ..]) => scalar_at(items.get(*i)?, rest),
        _ => None,
    }
}

pub(crate) fn current_scalar(s: &State, id: InstanceId, path: &[Seg]) -> Option<f32> {
    let [Seg::Key(key), rest @ ..] = path else {
        return None;
    };
    s.find_instance(id)?
        .params
        .0
        .get(key)
        .and_then(|v| scalar_at(v, rest))
}

/// The schema address of `path` (its key and index steps) and the component steps after it
/// (a wheel's hue, a rect's corner), which address a number inside that one value.
fn split_path(path: &[Seg]) -> (ParamPath, &[Seg]) {
    let n = path
        .iter()
        .position(|s| matches!(s, Seg::Comp(_)))
        .unwrap_or(path.len());
    let schema = path[..n]
        .iter()
        .map(|s| match s {
            Seg::Key(k) => PathSeg::Key(k.clone()),
            Seg::Index(i) | Seg::Comp(i) => PathSeg::Index(*i),
        })
        .collect();
    (ParamPath(schema), &path[n..])
}

/// The one way the app changes a tool value: `edit` gets a copy of the value at `path`'s
/// schema address, and the result is written through the core, which validates it and runs
/// the tool's `on_change` once (so linked values, like Straighten and Geometry › Rotate,
/// follow). A committed instance goes through [`Engine::set_param`]; the pending tool (not
/// in the stack yet) through [`ToolDef::apply_param`], and it is promoted into the stack at
/// `Engine::insert_index` only when that really changes its params. A refused value
/// changes nothing.
fn write_param(
    s: &mut State,
    id: InstanceId,
    path: &[Seg],
    quality: Quality,
    edit: impl FnOnce(&mut ParamValue),
) {
    let (schema, _) = split_path(path);
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return;
    };
    let Some(mut value) = s
        .find_instance(id)
        .and_then(|i| i.params.get_at(&schema.to_string()))
        .cloned()
    else {
        return;
    };
    edit(&mut value);
    if let Some(pending) = s.pending.as_ref().filter(|p| p.id == id) {
        let Some(def) = eng.registry().tool(&pending.tool) else {
            return;
        };
        let Some(ctx) = tool_ctx_for(&eng, rec, pending, true) else {
            return;
        };
        let mut inst = pending.clone();
        if def
            .apply_param(&mut inst.params, &ctx, &schema, value)
            .is_err()
            || inst.params == pending.params
        {
            // Refused, or not a real change (double-tapping a default control): stay pending.
            return;
        }
        s.promote_pending(id);
        s.edit(quality, |rec| {
            rec.next_id = rec.next_id.max(inst.id.0 + 1);
            let idx = eng.insert_index(rec, &inst.tool);
            rec.stack.insert(idx, StackEntry::Tool(inst));
        });
        return;
    }
    // Validate and apply on a copy first: a refused value must not clear the warning, bump
    // the edit revision, or start a render.
    let mut next = rec.clone();
    if eng.set_param(&mut next, id, &schema, value).is_err() {
        return;
    }
    // Even an unchanged value re-renders: a gesture's last write asks for the Final frame.
    s.edit(quality, |rec| *rec = next);
}

/// Sets one number: a scalar parameter, or a component of a Range, Wheel, Point, Rect…
fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32, quality: Quality) {
    let (_, comps) = split_path(path);
    let comps = comps.to_vec();
    write_param(s, id, path, quality, |v| set_at(v, &comps, x));
}

/// Replaces the value at `path` (a whole Wheel, Curve, Point…) in one edit, so a drag
/// re-renders once rather than once per component. `path` names a whole leaf; components
/// inside a leaf are written by [`set_param`].
fn set_param_value(s: &mut State, id: InstanceId, path: &[Seg], new: ParamValue, quality: Quality) {
    debug_assert!(
        split_path(path).1.is_empty(),
        "set_param_value replaces whole leaves"
    );
    write_param(s, id, path, quality, |v| *v = new);
}

/// Borrows the value at `path` (struct fields and list items; component segments keep the
/// containing value).
fn value_at<'a>(v: &'a ParamValue, path: &[Seg]) -> Option<&'a ParamValue> {
    match (v, path) {
        (_, []) => Some(v),
        (ParamValue::Struct(map), [Seg::Key(k), rest @ ..]) => value_at(map.get(k)?, rest),
        (ParamValue::List(items), [Seg::Index(i), rest @ ..]) => value_at(items.get(*i)?, rest),
        // A component is addressed inside a leaf value; the caller keeps the leaf.
        (_, [Seg::Comp(_), ..]) => Some(v),
        _ => None,
    }
}

fn current_value<'a>(s: &'a State, id: InstanceId, path: &[Seg]) -> Option<&'a ParamValue> {
    let [Seg::Key(key), rest @ ..] = path else {
        return None;
    };
    s.find_instance(id)?
        .params
        .0
        .get(key)
        .and_then(|v| value_at(v, rest))
}

/// The element key of one parameter path, unique per instance.
fn param_key(id: InstanceId, path: &[Seg]) -> String {
    let p: Vec<String> = path
        .iter()
        .map(|s| match s {
            Seg::Key(k) => k.clone(),
            Seg::Index(i) | Seg::Comp(i) => i.to_string(),
        })
        .collect();
    format!("p{}-{}", id.0, p.join("."))
}

/// A `[Seg]` path as the dotted string `Params::get_at` walks (`"bands.0.enabled"`).
fn seg_path(path: &[Seg]) -> String {
    path.iter()
        .map(|s| match s {
            Seg::Key(k) => k.clone(),
            Seg::Index(i) | Seg::Comp(i) => i.to_string(),
        })
        .collect::<Vec<_>>()
        .join(".")
}

fn current_bool(s: &State, id: InstanceId, path: &[Seg]) -> bool {
    s.find_instance(id)
        // Nested lookup: a Bool inside a Struct or List toggles both ways.
        .and_then(|i| i.params.get_at_as::<bool>(&seg_path(path)))
        .unwrap_or(false)
}

fn unit_text(v: f32, unit: Unit) -> String {
    match unit {
        Unit::Stops => format!("{v:+.2} EV"),
        Unit::Kelvin => format!("{v:.0} K"),
        Unit::Degrees => format!("{v:.1}°"),
        Unit::Percent => format!("{v:.0}%"),
        Unit::SourcePixels => format!("{v:.1} px"),
        Unit::None => format!("{v:.2}"),
    }
}

/// Builds controls for one instance's parameters.
struct Ctl<'a> {
    k: &'a Kit,
    id: InstanceId,
    width: f32,
    /// Device pixels per point, for widgets that bake pixels (the colour wheel).
    scale: f32,
    state: &'a State,
}

impl Ctl<'_> {
    fn group(&self, label: &str, items: Vec<El>) -> El {
        let t = tok::theme(true);
        let mut c = col().w_full().gap(8.0).child(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary),
        );
        for i in items {
            c = c.child(i);
        }
        c
    }

    /// The controls of every parameter of one tool instance, as its panel shows them; for a
    /// tabbed tool, the fields of the open tab's struct.
    fn tool_params(&self, def: &ToolDef, inst: &Instance) -> Vec<El> {
        if let Some(tab) = active_tab(self.state, self.id, def)
            && let ParamKind::Struct { fields } = &tab.kind
        {
            let map = match inst.params.value(&tab.key) {
                Some(ParamValue::Struct(m)) => m.clone(),
                _ => Default::default(),
            };
            let items = fields
                .iter()
                .map(|f| {
                    let v = map
                        .get(&f.key)
                        .cloned()
                        .unwrap_or_else(|| f.kind.default_value());
                    let path = vec![Seg::Key(tab.key.clone()), Seg::Key(f.key.clone())];
                    (f.label.clone(), f.kind.clone(), v, path)
                })
                .collect();
            return self.children(&[Seg::Key(tab.key.clone())], items);
        }
        let items = def
            .params
            .iter()
            .map(|spec| {
                let v = inst
                    .params
                    .value(&spec.key)
                    .cloned()
                    .unwrap_or_else(|| spec.kind.default_value());
                (
                    spec.label.clone(),
                    spec.kind.clone(),
                    v,
                    vec![Seg::Key(spec.key.clone())],
                )
            })
            .collect();
        self.children(&[], items)
    }

    /// Controls for one parameter list (a tool's top level, a struct's fields or a list's
    /// items). Wheels are collected into one selector-driven group; everything else keeps its
    /// schema order and follows the group.
    fn children(
        &self,
        parent: &[Seg],
        items: Vec<(String, ParamKind, ParamValue, Vec<Seg>)>,
    ) -> Vec<El> {
        let mut wheels: Vec<widgets::WheelEntry> = items
            .iter()
            .filter_map(|(label, kind, value, path)| {
                let ParamKind::Wheel { default } = kind else {
                    return None;
                };
                let ParamValue::Wheel(w) = value else {
                    return None;
                };
                Some(widgets::WheelEntry {
                    label: label.clone(),
                    value: *w,
                    default: *default,
                    path: path.clone(),
                })
            })
            .collect();
        widgets::order_wheels(&mut wheels);
        let mut out = Vec::new();
        if wheels.len() >= 2 {
            out.push(widgets::wheel_group(
                self.state, self.id, parent, &wheels, self.width, self.scale,
            ));
        }
        for (label, kind, value, path) in items {
            if wheels.len() >= 2 && matches!(kind, ParamKind::Wheel { .. }) {
                continue;
            }
            out.push(self.value(&label, &kind, &value, path));
        }
        out
    }

    fn value(&self, label: &str, kind: &ParamKind, v: &ParamValue, path: Vec<Seg>) -> El {
        use ParamKind as K;
        use ParamValue as V;
        let t = tok::theme(true);
        let id = self.id;
        match (kind, v) {
            (
                K::Float {
                    default,
                    min,
                    max,
                    unit,
                    ..
                },
                V::Float(x),
            ) => widgets::slider(
                id,
                &path,
                label,
                *x,
                *default,
                (*min, *max),
                0.0,
                *unit,
                self.width,
            ),
            (K::Angle { default }, V::Float(x)) => widgets::slider(
                id,
                &path,
                label,
                *x,
                *default,
                (-180.0, 180.0),
                0.0,
                Unit::Degrees,
                self.width,
            ),
            (K::Int { default, min, max }, V::Int(x)) => widgets::slider(
                id,
                &path,
                label,
                *x as f32,
                *default as f32,
                (*min as f32, *max as f32),
                1.0,
                Unit::None,
                self.width,
            ),
            (K::Bool { .. }, V::Bool(b)) => {
                // Constrain crop cannot be turned on when even the maximum Scale leaves part
                // of the crop uncovered. Disable it there rather than let a true toggle lie;
                // a toggle that is somehow already on stays enabled so it can be turned off.
                let is_constrain = !*b
                    && matches!(
                        path.as_slice(),
                        [Seg::Key(k0), Seg::Key(k1)] if k0 == "crop" && k1 == "constrain"
                    );
                let cannot_cover = is_constrain
                    && self
                        .state
                        .engine
                        .as_ref()
                        .zip(self.state.rec.as_ref())
                        .and_then(|(eng, rec)| {
                            let inst = self.state.find_instance(id)?;
                            let is_pending =
                                self.state.pending.as_ref().is_some_and(|p| p.id == id);
                            let ctx = tool_ctx_for(eng, rec, inst, is_pending)?;
                            Some(!prism_tools::geometry_can_constrain(
                                &inst.params,
                                ctx.frame,
                            ))
                        })
                        .unwrap_or(false);
                let key = param_key(id, &path);
                let mut switch = Switch::new(*b).label(label);
                if cannot_cover {
                    switch = switch
                        .disabled(true)
                        .description("Can't fill the crop at these settings");
                }
                switch
                    .on_toggle(move |s: &mut State| {
                        let next = if current_bool(s, id, &path) { 0.0 } else { 1.0 };
                        set_param(s, id, &path, next, Quality::Final);
                    })
                    .build(self.k)
                    .key(key)
            }
            (K::Enum { options, .. }, V::Enum(i)) => {
                let mut r = row().gap(6.0).flex_wrap();
                for (n, o) in options.iter().enumerate() {
                    let (id, p) = (self.id, path.clone());
                    let variant = if n == *i {
                        ButtonVariant::Contrast
                    } else {
                        ButtonVariant::Outline
                    };
                    r = r.child(
                        Button::new(o.clone())
                            .variant(variant)
                            .control_size(ControlSize::Small)
                            .on_press(move |s: &mut State| {
                                set_param(s, id, &p, n as f32, Quality::Final)
                            })
                            .build(self.k),
                    );
                }
                self.group(label, vec![r])
            }
            (K::Range { default }, V::Range(r)) => {
                widgets::range(id, &path, label, *r, *default, self.width)
            }
            (K::Wheel { default }, V::Wheel(w)) => {
                widgets::wheel(id, &path, label, *w, *default, self.width, self.scale)
            }
            (K::Curve { default, periodic }, V::Curve(c)) => {
                widgets::curve(id, &path, label, c, default, *periodic, self.width)
            }
            (K::Color { default, .. }, V::Color(c)) => {
                widgets::color(self.k, id, &path, label, *c, *default, self.width)
            }
            (K::Point { .. }, V::Point(_)) | (K::Rect { .. }, V::Rect(_)) => self.group(
                label,
                vec![
                    text("Drag the handles on the photo.")
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .wrap(),
                ],
            ),
            (K::Matrix3 { default }, V::Matrix3(m)) => {
                widgets::matrix3(id, &path, label, *m, *default, self.width)
            }
            (K::Struct { fields }, V::Struct(map)) => {
                let items = fields
                    .iter()
                    .filter_map(|f| {
                        let fv = map.get(&f.key)?.clone();
                        let mut p = path.clone();
                        p.push(Seg::Key(f.key.clone()));
                        Some((f.label.clone(), f.kind.clone(), fv, p))
                    })
                    .collect();
                self.group(label, self.children(&path, items))
            }
            (K::List { item, .. }, V::List(items)) => {
                let names = list_item_names(label, items.len());
                let items = items
                    .iter()
                    .enumerate()
                    .map(|(i, iv)| {
                        let mut p = path.clone();
                        p.push(Seg::Index(i));
                        (names[i].clone(), (**item).clone(), iv.clone(), p)
                    })
                    .collect();
                self.group(label, self.children(&path, items))
            }
            _ => text(format!("{label}: not editable on mobile yet"))
                .font(type_::LABEL)
                .color(t.text_secondary),
        }
    }
}

/// Friendly names for list items (HSL's eight bands), else "Item n".
fn list_item_names(label: &str, n: usize) -> Vec<String> {
    const BANDS: [&str; 8] = [
        "Red", "Orange", "Yellow", "Green", "Aqua", "Blue", "Purple", "Magenta",
    ];
    (0..n)
        .map(|i| {
            if label == "Bands" && n == 8 {
                BANDS[i].to_string()
            } else {
                format!("Item {}", i + 1)
            }
        })
        .collect()
}

fn editable(kind: &ParamKind) -> bool {
    use ParamKind as K;
    match kind {
        K::Gradient { .. } | K::Path | K::Strokes | K::Lut3d | K::Blob => false,
        K::Struct { fields } => fields.iter().any(|f| editable(&f.kind)),
        K::List { item, .. } => editable(item),
        _ => true,
    }
}

/// Tools the phone UI offers: image tools on RGB with at least one editable parameter.
fn addable(def: &ToolDef) -> bool {
    def.input == InputKind::Rgb
        && def.output == ToolOutput::Image
        && matches!(
            def.kind,
            ToolKind::Pixel { .. } | ToolKind::Filter(_) | ToolKind::Geometry(_)
        )
        && def.params.iter().any(|p| editable(&p.kind))
}

/// Tools whose top-level parameters are all structs, two or more, show one tab per struct
/// (the geometry tool's Crop & Rotate and Geometry) instead of one long list.
fn tabbed(def: &ToolDef) -> bool {
    def.params.len() >= 2
        && def
            .params
            .iter()
            .all(|p| matches!(p.kind, ParamKind::Struct { .. }))
}

/// The open tab of a tabbed tool's panel.
fn active_tab<'a>(s: &State, id: InstanceId, def: &'a ToolDef) -> Option<&'a ParamSpec> {
    if !tabbed(def) {
        return None;
    }
    let i = s.tabs.get(&id).copied().unwrap_or(0);
    def.params.get(i.min(def.params.len() - 1))
}

/// The parameters an instance's panel shows right now: the open tab, or all of them.
fn visible_specs<'a>(s: &State, id: InstanceId, def: &'a ToolDef) -> &'a [ParamSpec] {
    match active_tab(s, id, def) {
        Some(tab) => std::slice::from_ref(tab),
        None => &def.params,
    }
}

fn kind_has_rect(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Rect { .. } => true,
        ParamKind::Struct { fields } => fields.iter().any(|f| kind_has_rect(&f.kind)),
        ParamKind::List { item, .. } => kind_has_rect(item),
        _ => false,
    }
}

/// Whether a parameter list can produce on-canvas handles at all. `view` uses it to skip
/// `tool_ctx_for` (which plans the stack) for tools made only of ordinary controls.
fn has_canvas_targets(specs: &[ParamSpec]) -> bool {
    fn kind_has(kind: &ParamKind) -> bool {
        match kind {
            ParamKind::Point { .. } | ParamKind::Rect { .. } => true,
            ParamKind::Struct { fields } => fields.iter().any(|f| kind_has(&f.kind)),
            ParamKind::List { item, .. } => kind_has(item),
            _ => false,
        }
    }
    specs.iter().any(|p| kind_has(&p.kind))
}

/// The frame-changing tool whose crop is being edited: its panel is open on parameters that
/// hold its crop rect (the Crop & Rotate tab). The preview then shows it uncropped, with
/// every transform kept, under the crop box.
fn crop_view(s: &State) -> Option<InstanceId> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let inst = s.find_instance(id)?;
    if !inst.enabled {
        return None;
    }
    let def = s.engine.as_ref()?.registry().tool(&inst.tool)?;
    let shows_rect = visible_specs(s, id, def)
        .iter()
        .any(|p| kind_has_rect(&p.kind));
    (def.changes_frame() && shows_rect && prism_tools::geometry_uncropped(&inst.params).is_some())
        .then_some(id)
}

fn tool_order(eng: &Engine) -> Vec<&ToolDef> {
    let mut defs: Vec<&ToolDef> = eng.registry().tools().filter(|d| addable(d)).collect();
    defs.sort_by_key(|d| (d.placement, d.name.clone()));
    defs
}

// ── view ────────────────────────────────────────────────────────────

fn icon(s: &State, id: &str, size: f32) -> El {
    let e = el().size(size, size);
    match s.icons.get(id) {
        Some(px) => e.pixels(px),
        None => e,
    }
}

/// Round icon button with an accessible label.
fn icon_button(s: &State, key: String, icon_id: &str, label: &str, active: bool) -> El {
    let t = tok::theme(true);
    el().key(key)
        .size(44.0, 44.0)
        .radius(22.0)
        .center()
        .fill(if active { tok::accent(0, true) } else { t.card })
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, 22.0))
}

fn header(s: &State) -> El {
    let t = tok::theme(true);
    let has_photo = s.rec.is_some();
    let open = icon_button(s, "open".into(), "ui:open", "Open photo", false).on_press_tx(
        |s: &mut State, tx: &mut Tx| {
            if s.engine.is_none() {
                return;
            }
            let options = FileDialogOptions {
                title: "Open photo".into(),
                ..Default::default()
            };
            tx.pick_file(options, |s: &mut State, res, _tx: &mut Tx| match res {
                Ok(Some(handle)) => s.open(handle),
                Ok(None) => {}
                Err(e) => s.status = format!("Picker failed: {e}"),
            });
        },
    );
    let export = icon_button(s, "export".into(), "ui:export", "Export JPEG", false)
        .opacity(if has_photo { 1.0 } else { 0.4 })
        .on_press(|s: &mut State| s.export());
    let stack = icon_button(s, "stack".into(), "ui:stack", "Edit stack", s.show_stack)
        .opacity(if has_photo { 1.0 } else { 0.4 })
        .on_press(|s: &mut State| {
            if s.rec.is_some() {
                s.show_stack = !s.show_stack;
                s.stack_drag = None;
                if s.show_stack {
                    s.raw_open = false;
                }
            }
        });
    row()
        .w_full()
        .px(12.0)
        .h(56.0)
        .gap(10.0)
        .center_y()
        .child(open)
        .child(text("Prism").font(type_::TITLE).color(t.text).grow(1.0))
        .child(export)
        .child(stack)
}

/// Every offered tool as an icon; the open tool (committed or pending) is filled, and tools
/// already in `rec.stack` carry a small accent dot when not active. A pending tool that has
/// not been edited yet does NOT get the in-stack dot.
fn tool_bar(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let selected_tool = if !s.show_stack && !s.raw_open {
        s.pending.as_ref().map(|p| p.tool.clone()).or_else(|| {
            s.selected
                .and_then(|id| rec.find(id))
                .map(|i| i.tool.clone())
        })
    } else {
        None
    };
    let mut bar = row().key("tools").gap(10.0).px(12.0).py(8.0);
    // RAW settings sit first: they belong to the photo, not to a stack position, and the
    // bar scrolls many tools past the first screen.
    if rec.raw.is_some() {
        let active = s.raw_open && !s.show_stack && s.selected.is_none() && s.pending.is_none();
        bar = bar.child(
            icon_button(s, "tool-raw".into(), "ui:raw", "RAW settings", active)
                .on_press(|s: &mut State| tap_raw(s)),
        );
    }
    for def in tool_order(eng) {
        let in_stack = rec
            .stack
            .iter()
            .any(|e| matches!(e, StackEntry::Tool(i) if i.tool == def.id));
        let active = selected_tool.as_ref() == Some(&def.id);
        let id = def.id.clone();
        let mut b = icon_button(s, format!("tool-{}", def.id), &def.id.0, &def.name, active)
            .on_press(move |s: &mut State| tap_tool(s, &id));
        if in_stack && !active {
            b = b.child(
                el().key(format!("in-stack-{}", def.id))
                    .size(8.0, 8.0)
                    .radius(4.0)
                    .absolute(31.0, 5.0)
                    .fill(tok::accent(0, true))
                    .a11y_hidden(),
            );
        }
        bar = bar.child(b);
    }
    bar.scroll_x()
}

/// Opens or closes the RAW settings panel as its own tool-bar entry.
fn tap_raw(s: &mut State) {
    if s.rec.as_ref().is_none_or(|r| r.raw.is_none()) {
        return;
    }
    let open = s.raw_open && !s.show_stack && s.selected.is_none() && s.pending.is_none();
    s.raw_open = !open;
    s.set_selected(None);
    s.clear_pending();
    s.show_stack = false;
    s.stack_drag = None;
}

/// Bottom-to-top layer stack: last-applied at the top, first-applied at the bottom (with any
/// RAW demosaic block fixed below it). Drag handles reorder entries; dropping validates via
/// [`Engine::validate`] and runs one Final render.
fn stack_panel(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let mut list = col().w_full().gap(STACK_ROW_GAP).child(
        row()
            .w_full()
            .h(STACK_HEADER_H)
            .center_y()
            .child(
                text("Stack · runs bottom to top")
                    .font(type_::SECTION)
                    .color(t.text_secondary)
                    .grow(1.0),
            )
            .child(
                icon_button(s, "stack-close".into(), "ui:close", "Close stack", false).on_press(
                    |s: &mut State| {
                        s.show_stack = false;
                        s.stack_drag = None;
                    },
                ),
            ),
    );
    // Display top-to-bottom as last-applied to first-applied (reverse of `rec.stack`).
    let visible: Vec<(usize, &Instance)> = rec
        .stack
        .iter()
        .enumerate()
        .rev()
        .filter_map(|(stack_idx, e)| match e {
            StackEntry::Tool(inst) => Some((stack_idx, inst)),
            _ => None,
        })
        .collect();
    let has_raw = rec.raw.is_some();
    if visible.is_empty() && !has_raw {
        return list.child(
            text("No tools yet. Tap a tool icon below.")
                .font(type_::BODY)
                .color(t.text_secondary),
        );
    }
    let n = visible.len();
    let drag = s.stack_drag;
    let drop_line = |invalid: bool, y: f32| {
        el().key("stack-drop-indicator")
            .absolute(0.0, y)
            .w_full()
            .h(3.0)
            .radius(1.5)
            .paint_order(20)
            .fill(if invalid {
                Color {
                    r: 0.82,
                    g: 0.10,
                    b: 0.10,
                    a: 1.0,
                }
            } else {
                accent
            })
            .a11y_hidden()
    };
    // Absolute y of the insertion line before row `display_idx` (the flexible list used to
    // insert a 3 pt row plus a gap, shifting the dragged row by 9 pt mid-gesture).
    let drop_y =
        |display_idx: usize| STACK_HEADER_H + STACK_ROW_GAP + display_idx as f32 * STACK_ROW_PITCH;

    for (display_idx, &(_stack_idx, inst)) in visible.iter().enumerate() {
        // Insertion line before this row when dragging upward to `display_idx`.
        if let Some(d) = drag
            && d.to_display < d.from_display
            && d.to_display == display_idx
        {
            list = list.child(drop_line(false, drop_y(display_idx)));
        }

        let id = inst.id;
        let name = eng
            .registry()
            .tool(&inst.tool)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| inst.tool.0.clone());
        let is_dragged = drag.is_some_and(|d| d.id == id);
        let small = |key: &str, ic: &str, label: &str| {
            el().key(format!("{key}-{}", id.0))
                .size(32.0, 32.0)
                .radius(16.0)
                .center()
                .role("button")
                .label(label.to_string())
                .child(icon(s, ic, 18.0))
        };
        let handle = el()
            .key(format!("drag-{}", id.0))
            .size(28.0, 36.0)
            .center()
            .role("button")
            .label(format!("Reorder {name}"))
            .touch_drags_at_once()
            .shape_with(move |sz, _| {
                widgets::grip_shape(
                    sz,
                    if is_dragged {
                        accent
                    } else {
                        t.text_secondary.alpha(0.75)
                    },
                )
            })
            .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                let max_valid = n.saturating_sub(1);
                let max_drag = if has_raw { n } else { max_valid };
                match d.phase {
                    Phase::Down => {
                        s.stack_drag = Some(StackDrag {
                            id,
                            from_display: display_idx,
                            to_display: display_idx,
                            dy: 0.0,
                        });
                    }
                    Phase::Move => {
                        let delta_rows = (d.dy / STACK_ROW_PITCH).round() as isize;
                        let to_display = (display_idx as isize + delta_rows)
                            .clamp(0, max_drag as isize)
                            as usize;
                        s.stack_drag = Some(StackDrag {
                            id,
                            from_display: display_idx,
                            to_display,
                            dy: d.dy,
                        });
                        tx.instant();
                    }
                    Phase::Up => {
                        let active = s.stack_drag.take();
                        if d.cancelled() {
                            return;
                        }
                        let Some(active) = active else { return };
                        if has_raw && active.to_display >= n {
                            s.status = "Tools cannot move below RAW demosaic".into();
                            return;
                        }
                        if active.to_display == active.from_display {
                            return;
                        }
                        // Map visual display index back to `rec.stack` index (reversed).
                        let Some(rec) = &s.rec else { return };
                        let stack_indices: Vec<usize> = rec
                            .stack
                            .iter()
                            .enumerate()
                            .rev()
                            .filter_map(|(si, e)| matches!(e, StackEntry::Tool(_)).then_some(si))
                            .collect();
                        if let Some(&target_stack_idx) = stack_indices.get(active.to_display) {
                            reorder_entry(s, id, target_stack_idx);
                        }
                    }
                }
            });

        let mut r = row()
            .key(format!("entry-{}", id.0))
            .w_full()
            .h(STACK_ROW_H)
            .px(6.0)
            .gap(4.0)
            .center_y()
            .radius(10.0)
            .fill(if is_dragged {
                // Opaque elevated surface so a lifted row never bleeds sibling text through it.
                Color {
                    r: 0.042,
                    g: 0.046,
                    b: 0.055,
                    a: 1.0,
                }
            } else if s.selected == Some(id) {
                t.control_off
            } else {
                t.bg
            })
            .child(handle)
            .child(icon(s, &inst.tool.0, 20.0))
            .child(
                text(name)
                    .font(type_::BODY)
                    .color(if inst.enabled {
                        t.text
                    } else {
                        t.text_secondary
                    })
                    .grow(1.0)
                    .min_w(0.0)
                    .nowrap()
                    .on_press(move |s: &mut State| {
                        s.clear_pending();
                        s.set_selected(Some(id));
                        s.show_stack = false;
                        s.stack_drag = None;
                        s.raw_open = false;
                    }),
            )
            .child(
                small("stack-reset", "ui:reset", "Reset tool")
                    .on_press(move |s: &mut State| reset_entry(s, id)),
            )
            .child(
                small(
                    "toggle",
                    if inst.enabled { "ui:on" } else { "ui:off" },
                    "Enable or disable",
                )
                .on_press(move |s: &mut State| toggle_entry(s, id)),
            )
            .child(
                small("remove", "ui:remove", "Remove")
                    .on_press(move |s: &mut State| remove_entry(s, id)),
            );
        if is_dragged {
            let dy = drag.map_or(0.0, |d| d.dy);
            r = r
                .border(1.5, accent)
                .offset(0.0, dy)
                .paint_order(10)
                .box_shadow(Shadow {
                    blur: 10.0,
                    y: 4.0,
                    color: Color::BLACK.alpha(0.45),
                    ..Shadow::default()
                });
        }
        list = list.child(r);

        // Insertion line after this row when dragging downward to `display_idx`.
        if let Some(d) = drag
            && d.to_display > d.from_display
            && d.to_display == display_idx
            && d.to_display < n
        {
            list = list.child(drop_line(false, drop_y(display_idx + 1)));
        }
    }

    // Fixed RAW demosaic block at the bottom of the stack when editing a RAW photo.
    if let Some(raw) = &rec.raw {
        if let Some(d) = drag
            && d.to_display >= n
        {
            list = list.child(drop_line(true, drop_y(n)));
        }
        let demosaic_name = eng
            .registry()
            .tool(&raw.demosaic.tool)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| raw.demosaic.tool.0.clone());
        let raw_row = row()
            .key("entry-raw")
            .w_full()
            .h(44.0)
            .px(10.0)
            .gap(8.0)
            .center_y()
            .radius(10.0)
            .fill(t.bg)
            .opacity(0.8)
            .child(icon(s, "ui:raw", 18.0))
            .child(
                text(format!("RAW · {demosaic_name}"))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .grow(1.0),
            )
            .child(
                text("fixed")
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .opacity(0.7),
            )
            .on_press(|s: &mut State| {
                s.show_stack = false;
                s.stack_drag = None;
                s.set_selected(None);
                s.clear_pending();
                s.raw_open = true;
            });
        list = list.child(raw_row);
    }
    list
}

fn tool_panel(s: &State, eng: &Engine, id: InstanceId, k: &Kit, width: f32, scale: f32) -> El {
    let t = tok::theme(true);
    let Some(inst) = s.find_instance(id) else {
        return col();
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return col();
    };
    let is_pending = s.pending.as_ref().is_some_and(|p| p.id == id);
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        state: s,
    };
    let header = row()
        .w_full()
        .gap(10.0)
        .center_y()
        .child(icon(s, &inst.tool.0, 24.0))
        .child(
            text(def.name.clone())
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0),
        )
        .child(
            icon_button(s, format!("reset-{}", id.0), "ui:reset", "Reset", false)
                .opacity(if is_pending { 0.4 } else { 1.0 })
                .on_press(move |s: &mut State| reset_entry(s, id)),
        )
        .child(
            icon_button(
                s,
                format!("toggle-tool-{}", id.0),
                if inst.enabled { "ui:on" } else { "ui:off" },
                "Enable or disable",
                false,
            )
            .opacity(if is_pending { 0.4 } else { 1.0 })
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
        .child(
            icon_button(s, "panel-close".into(), "ui:close", "Close panel", false).on_press(
                |s: &mut State| {
                    s.set_selected(None);
                    s.clear_pending();
                },
            ),
        );
    let mut c = col().w_full().gap(14.0).child(header);
    if tabbed(def) {
        let open = active_tab(s, id, def).map(|t| t.key.clone());
        let mut tabs = row().w_full().gap(6.0);
        for (n, spec) in def.params.iter().enumerate() {
            let variant = if open.as_deref() == Some(spec.key.as_str()) {
                ButtonVariant::Contrast
            } else {
                ButtonVariant::Outline
            };
            tabs = tabs.child(
                Button::new(spec.label.clone())
                    .variant(variant)
                    .control_size(ControlSize::Small)
                    .on_press(move |s: &mut State| {
                        s.tabs.insert(id, n);
                    })
                    .build(k)
                    .key(format!("tab-{}-{}", id.0, spec.key)),
            );
        }
        c = c.child(tabs);
    }
    for child in ctl.tool_params(def, inst) {
        c = c.child(child);
    }
    c
}

fn raw_panel(s: &State, eng: &Engine, rec: &EditRecord, k: &Kit) -> Option<El> {
    let t = tok::theme(true);
    let raw = rec.raw.as_ref()?;
    let cfa = eng.source_cfa(rec)?;
    let mut r = row().gap(6.0).flex_wrap();
    for def in eng.demosaic_tools(&cfa) {
        let id = def.id.clone();
        let current = raw.demosaic.tool == def.id;
        r = r.child(
            Button::new(def.name.clone())
                .variant(if current {
                    ButtonVariant::Contrast
                } else {
                    ButtonVariant::Outline
                })
                .control_size(ControlSize::Small)
                .on_press(move |s: &mut State| {
                    let Some(eng) = s.engine.clone() else { return };
                    s.edit(Quality::Final, |rec| {
                        let _ = eng.set_demosaic(rec, &id);
                    });
                })
                .build(k),
        );
    }
    Some(
        col()
            .w_full()
            .gap(10.0)
            .child(
                row()
                    .w_full()
                    .center_y()
                    .child(
                        text("RAW · demosaic")
                            .font(type_::TITLE)
                            .color(t.text)
                            .grow(1.0),
                    )
                    .child(
                        icon_button(s, "raw-close".into(), "ui:close", "Close panel", false)
                            .on_press(|s: &mut State| s.raw_open = false),
                    ),
            )
            .child(
                text(format!("{}×{} sensor pattern", cfa.width, cfa.height))
                    .font(type_::SECTION)
                    .color(t.text_secondary),
            )
            .child(r),
    )
}

/// The open panel's content. Which panel is open is decided by [`panel_view`]; nothing but the
/// photo, status and tool bar is drawn when no tool, RAW settings or the stack is open.
fn panel(s: &State, k: &Kit, width: f32, scale: f32) -> El {
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        return col();
    };
    match panel_view(s) {
        PanelView::Stack => stack_panel(s, eng, rec),
        PanelView::Tool(id) => tool_panel(s, eng, id, k, width, scale),
        PanelView::Raw => raw_panel(s, eng, rec, k).unwrap_or_else(col),
        PanelView::Hidden => col(),
    }
}

/// Whether a parameter list holds several wheels (rendered as one selector-driven group).
fn wheel_group(kinds: &[&ParamKind]) -> bool {
    let wheels = kinds
        .iter()
        .filter(|k| matches!(k, ParamKind::Wheel { .. }))
        .count();
    wheels >= 2 || kinds.iter().any(|k| kind_has_wheel_group(k))
}

fn kind_has_wheel_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Struct { fields } => {
            wheel_group(&fields.iter().map(|f| &f.kind).collect::<Vec<_>>())
        }
        ParamKind::List { item, .. } => kind_has_wheel_group(item),
        _ => false,
    }
}

/// Height of the bottom panel in points. A tool with a wheel group needs room for the 4-swatch
/// selector, one wheel, its readout, Saturation slider and Luminance slider; other tools keep
/// the usual panel.
fn panel_height(s: &State, view: PanelView) -> f32 {
    let tall = match view {
        PanelView::Tool(id) => s
            .find_instance(id)
            .and_then(|inst| s.engine.as_ref()?.registry().tool(&inst.tool))
            .is_some_and(|def| {
                wheel_group(&def.params.iter().map(|p| &p.kind).collect::<Vec<_>>())
            }),
        _ => false,
    };
    if tall { 450.0 } else { 340.0 }
}

/// Which panel the bottom area shows. Precedence: stack, then the open tool (committed or
/// pending), then RAW. The stack and a tool are independent (closing the stack returns to the
/// tool); selecting a tool or RAW clears the other.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PanelView {
    Hidden,
    Tool(InstanceId),
    Stack,
    Raw,
}

fn panel_view(s: &State) -> PanelView {
    let rec = s.rec.as_ref();
    if s.show_stack && rec.is_some() {
        return PanelView::Stack;
    }
    if let Some(p) = &s.pending
        && rec.is_some()
    {
        return PanelView::Tool(p.id);
    }
    if let Some(id) = s.selected
        && rec.is_some_and(|r| r.find(id).is_some())
    {
        return PanelView::Tool(id);
    }
    if s.raw_open && rec.is_some_and(|r| r.raw.is_some()) {
        return PanelView::Raw;
    }
    PanelView::Hidden
}

/// Photo pan and double-tap zoom (shared by the preview surface and by `widgets::on_canvas`
/// when a press misses all handles).
pub(crate) fn handle_photo_drag(s: &mut State, d: &mut Drag, aspect: f32) {
    if !s.has_preview {
        return;
    }
    if d.w > 0.0 && d.h > 0.0 {
        s.zoom.stage.set([d.w, d.h]);
    }
    match d.phase {
        Phase::Down => {
            if d.clicks >= 2 {
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
                if s.zoom.is_zoomed() {
                    s.reset_zoom();
                } else {
                    let target = s.zoom.one_to_one_zoom(s.frame_px);
                    s.zoom.zoom_at(target, [d.x, d.y], aspect, s.frame_px);
                    s.render(Quality::Final);
                }
                return;
            }
            if s.zoom.is_zoomed() {
                s.zoom.reclamp(aspect);
                s.zoom.drag_start_pan = Some(s.zoom.pan);
                s.zoom.drag_moved = false;
            } else {
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
            }
        }
        Phase::Move => {
            let Some(start) = s.zoom.drag_start_pan else {
                return;
            };
            if !s.zoom.drag_moved && d.dx.hypot(d.dy) < 2.0 {
                return;
            }
            s.zoom.drag_moved = true;
            s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
            s.render(Quality::Interactive);
        }
        Phase::Up => {
            let Some(start) = s.zoom.drag_start_pan.take() else {
                return;
            };
            let moved = std::mem::take(&mut s.zoom.drag_moved);
            if d.cancelled() {
                if moved {
                    s.zoom.set_pan(start, aspect);
                    s.render(Quality::Final);
                }
                return;
            }
            if moved {
                s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
                s.render(Quality::Final);
            }
        }
    }
}

/// Two-finger pinch (and Ctrl+wheel) zooming about the pinch midpoint.
fn handle_photo_magnify(s: &mut State, e: MagnifyEvent, aspect: f32) -> bool {
    if !s.has_preview {
        return false;
    }
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    let was_zoomed = s.zoom.is_zoomed();
    s.zoom
        .zoom_at(s.zoom.zoom * factor, [e.x, e.y], aspect, s.frame_px);
    match e.phase {
        GesturePhase::Ended => {
            if s.zoom.is_zoomed() {
                s.render(Quality::Final);
            } else {
                s.finish_unzoom();
            }
        }
        GesturePhase::Began | GesturePhase::Moved => {
            if s.zoom.is_zoomed() {
                if e.delta.abs() > 1e-5 {
                    s.render(Quality::Interactive);
                }
            } else if was_zoomed {
                s.finish_unzoom();
            }
        }
    }
    true
}

/// Two-finger touch pan during pinch (and desktop trackpad pan while zoomed).
fn handle_photo_wheel(s: &mut State, e: WheelEvent, aspect: f32) -> bool {
    if !s.has_preview {
        return false;
    }
    if e.touch {
        if s.zoom.is_zoomed() {
            if e.dx != 0.0 || e.dy != 0.0 {
                s.zoom.pan_by(e.dx, e.dy, aspect);
                if e.phase != GesturePhase::Ended {
                    s.render(Quality::Interactive);
                }
            }
            if e.phase == GesturePhase::Ended {
                s.render(Quality::Final);
            }
        }
        return true;
    }
    if !s.zoom.is_zoomed() {
        return false;
    }
    if e.dx != 0.0 || e.dy != 0.0 {
        s.zoom.pan_by(e.dx, e.dy, aspect);
    }
    match e.phase {
        GesturePhase::Ended => s.render(Quality::Final),
        _ => s.render(Quality::Interactive),
    }
    true
}

/// `Engine::tool_ctx` for `inst`, whether it is committed in `rec.stack` or still pending
/// (then as if inserted at `Engine::insert_index`).
fn tool_ctx_for(eng: &Engine, rec: &EditRecord, inst: &Instance, is_pending: bool) -> Option<Ctx> {
    if !is_pending {
        return eng.tool_ctx(rec, inst.id).ok();
    }
    let mut tmp = rec.clone();
    let idx = eng.insert_index(&tmp, &inst.tool);
    tmp.stack.insert(idx, StackEntry::Tool(inst.clone()));
    eng.tool_ctx(&tmp, inst.id).ok()
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    // Physical pixels per point: baked widgets (the wheel disc) and zoomed ROI renders need it.
    let scale = cx.env().scale.max(0.5);
    let [top, right, bottom, left] = cx.safe_area();
    // Sliders fill the panel (its content width from the last layout; 330 before the first).
    let width = rune::memo::layout_size("panel")
        .map(|s| s[0] - 24.0)
        .unwrap_or(330.0)
        .max(200.0);
    let stage_size = rune::memo::layout_size("preview").unwrap_or_else(|| s.zoom.stage.get());
    s.zoom.sync_layout(stage_size, scale);
    let pv = panel_view(s);
    let aspect = s.preview_aspect();
    let mut preview = if s.has_preview {
        let mut p = el()
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .on_drag(move |s: &mut State, d: &mut Drag, _| handle_photo_drag(s, d, aspect))
            .on_magnify(move |s: &mut State, e, _| handle_photo_magnify(s, e, aspect))
            .on_wheel(move |s: &mut State, e, _| handle_photo_wheel(s, e, aspect));
        if s.zoom.is_zoomed() {
            let [ix, iy, iw, ih] = s.zoom.image_rect(stage_size[0], stage_size[1], aspect);
            let mut clipped = el()
                .key("preview-clip")
                .absolute(0.0, 0.0)
                .w_full()
                .h_full()
                .clip_soft(0.0)
                .a11y_hidden()
                .child(
                    // Upscaled fit preview stays visible immediately during pinch/pan until
                    // the sharp ROI tile lands.
                    el().key("preview-fit")
                        .absolute(ix, iy)
                        .size(iw, ih)
                        .pixels(&s.preview)
                        .a11y_hidden(),
                );
            if let Some(tile) = &s.zoom_tile
                && (s.frame_px == (0, 0) || tile.frame_px == s.frame_px)
            {
                let tx = ix + tile.uv[0] * iw;
                let ty = iy + tile.uv[1] * ih;
                let tw = (tile.uv[2] - tile.uv[0]) * iw;
                let th = (tile.uv[3] - tile.uv[1]) * ih;
                clipped = clipped.child(
                    el().key("preview-tile")
                        .absolute(tx, ty)
                        .size(tw, th)
                        .pixels(&tile.pixels)
                        .a11y_hidden(),
                );
            }
            p = p.child(clipped);
        } else {
            p = p.pixels_fit(&s.preview, SurfaceFit::Fit);
        }
        p
    } else {
        let (msg, hint) = if s.rec.is_some() {
            ("Rendering…", "")
        } else {
            ("No photo yet", "Tap the folder button to open one.")
        };
        let mut c = col()
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(text(msg).font(type_::BODY).color(t.text_secondary));
        if !hint.is_empty() {
            c = c.child(
                text(hint)
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .opacity(0.7),
            );
        }
        c
    };
    // On-canvas handles for the open tool's Point/Rect params (committed or pending).
    if s.has_preview
        && let PanelView::Tool(id) = pv
        && let (Some(eng), Some(rec)) = (&s.engine, &s.rec)
        && let Some(inst) = s.find_instance(id)
        && inst.enabled
        && let Some(def) = eng.registry().tool(&inst.tool)
        && s.base_crop_view == crop_view(s)
        && has_canvas_targets(visible_specs(s, id, def))
        && let is_pending = s.pending.as_ref().is_some_and(|p| p.id == id)
        && let Some(ctx) = tool_ctx_for(eng, rec, inst, is_pending)
        && let Some(overlay) = widgets::on_canvas(
            inst,
            def,
            visible_specs(s, id, def),
            ctx.frame,
            aspect,
            s.zoom.clone(),
        )
    {
        preview = preview.child(overlay);
    }
    // Reset-zoom pill button over the photo, visible only while zoomed.
    if s.has_preview && s.zoom.is_zoomed() {
        let reset_btn = el()
            .key("reset-zoom")
            .pin(None, None, Some(10.0), Some(10.0))
            .h(34.0)
            .px(12.0)
            .radius(17.0)
            .fill(t.card.alpha(0.92))
            .border(1.0, t.card_border)
            .box_shadow(Shadow {
                blur: 6.0,
                y: 2.0,
                color: Color::BLACK.alpha(0.35),
                ..Shadow::default()
            })
            .role("button")
            .label("Reset zoom")
            .on_press(|s: &mut State| s.reset_zoom())
            .child(
                row()
                    .gap(6.0)
                    .center_y()
                    .h_full()
                    .child(icon(s, "ui:reset", 15.0))
                    .child(
                        text(format!("{}% · Fit", s.zoom.display_percent(s.frame_px)))
                            .font(type_::LABEL)
                            .color(t.text)
                            .nowrap(),
                    ),
            );
        preview = preview.child(reset_btn);
    }
    if s.has_preview {
        // A small inset gives the on-canvas handles at the image edge room to draw whole.
        preview = col()
            .key("preview-stage")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .px(10.0)
            .child(preview);
    }
    let status = text(s.status.clone())
        .key("status")
        .font(type_::LABEL)
        .color(t.text_secondary)
        .px(12.0)
        .py(4.0)
        .nowrap();
    let warning = s.warning.as_ref().map(|w| {
        text(w.clone())
            .key("warning")
            .font(type_::LABEL)
            .color(Color {
                r: 0.95,
                g: 0.66,
                b: 0.22,
                a: 1.0,
            })
            .px(12.0)
            .py(2.0)
            .wrap()
    });
    let mut body = col()
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pb(bottom)
        .pl(left)
        .fill(t.bg)
        .child(header(s))
        .child(preview)
        .child(status);
    if let Some(warning) = warning {
        body = body.child(warning);
    }
    if let (Some(eng), Some(rec)) = (&s.engine, &s.rec) {
        body = body.child(tool_bar(s, eng, rec));
    }
    // The panel only takes its height (340, or taller for a wheel group) when there is
    // something to put there; otherwise the preview gets the whole window.
    if pv != PanelView::Hidden {
        body = body.child(
            col()
                .key("panel")
                .w_full()
                .h(panel_height(s, pv))
                .padding(12.0)
                .fill(t.card)
                .child(panel(s, &k, width, scale))
                .scroll(ScrollSpec::default()),
        );
    }
    body
}

/// Desktop development scene: preloads `$PRISM_SNAP_FILE` synchronously (for `--snap`),
/// adds exposure and vignette, and selects the exposure tool. Optional env vars configure
/// specific screenshot states:
/// - `PRISM_SNAP_STACK=1`: open the stack panel (with `PRISM_SNAP_STACK_DRAG=1` for mid-drag).
/// - `PRISM_SNAP_COLOR_GRADING=1`: open the colour-grading panel with a tinted wheel.
/// - `PRISM_SNAP_ZOOM=<factor>`: show a zoomed view with the sharp ROI tile and reset button.
/// - `PRISM_SNAP_GEOMETRY=crop|tilt|geometry`: open the geometry tool on Crop & Rotate with a
///   crop box over the straightened photo, a Constrain-off tilt (white corners), or the
///   Geometry tab.
pub fn scene_photo(s: &mut State) {
    let Ok(path) = std::env::var("PRISM_SNAP_FILE") else {
        return;
    };
    let eng = make_engine().expect("GPU");
    let bytes = std::fs::read(&path).expect("PRISM_SNAP_FILE readable");
    let name = std::path::Path::new(&path)
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    // The scene opened its photo on its own engine; drop the setup engine's pending answer so
    // it cannot replace this one (and its recorded size in the status bar) moments later.
    s.startup.cancel();
    let gens = s.open_gen.clone();
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let o = open_photo(
        &eng,
        &gens,
        open_gen,
        &s.render_lock,
        FileHandle::from_bytes(name, bytes),
    )
    .expect("open");
    s.set_engine(eng.clone());
    s.rec = Some(o.rec);
    s.name = o.name;
    // Scene values go through the same validated write as the controls.
    let set = |s: &mut State, path: &str, v: ParamValue| {
        if let (Some(rec), Some(id)) = (&mut s.rec, s.selected) {
            eng.set_param(rec, id, &ParamPath::parse(path), v)
                .expect("scene value");
        }
    };
    add_tool(s, &ToolId::new("builtin.vignette"));
    add_tool(s, &ToolId::new("builtin.exposure"));
    set(s, "exposure", ParamValue::Float(0.8));
    if std::env::var("PRISM_SNAP_COLOR_GRADING").is_ok() {
        add_tool(s, &ToolId::new("builtin.color_grading"));
        let wheel = |hue, sat, lum| ParamValue::Wheel(WheelVal { hue, sat, lum });
        set(s, "shadows", wheel(215.0, 0.45, -0.15));
        set(s, "highlights", wheel(38.0, 0.35, 0.1));
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_GEOMETRY") {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let id = s.selected.expect("geometry selected");
        match mode.as_str() {
            // Constrain off: a tilt keeps the frame and shows white corners.
            "tilt" => {
                set(s, "crop.constrain", ParamValue::Bool(false));
                set(s, "crop.straighten", ParamValue::Float(12.0));
            }
            // The Geometry tab: Straighten and Constrain show up as Rotate and Scale.
            "geometry" => {
                set(s, "crop.straighten", ParamValue::Float(6.0));
                set(s, "geometry.vertical", ParamValue::Float(35.0));
                s.tabs.insert(id, 1);
            }
            // Crop & Rotate: the box over the uncropped (but straightened) photo.
            _ => {
                set(s, "crop.straighten", ParamValue::Float(6.0));
                set(s, "crop.aspect", ParamValue::Enum(1));
                set(
                    s,
                    "crop.rect",
                    ParamValue::Rect(Rect::new(Pt::new(0.12, 0.1), Pt::new(0.78, 0.55))),
                );
            }
        }
    }
    // Synchronous preview for the snap. `add_tool` queued async renders of the record as it
    // was before the scene's values: a newer generation makes `poll` drop their answers.
    s.shown_crop_view = crop_view(s);
    let generation = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
    s.settle.cancel();
    let p = render_preview(
        &eng,
        &s.preview_record().unwrap(),
        generation,
        Quality::Final,
        None,
        s.shown_crop_view,
        s.edit_rev,
    )
    .expect("render");
    s.preview.set(p.w, p.h, p.rgba);
    s.frame_px = p.frame_px;
    s.base_frame_px = p.frame_px;
    s.last_original = p.original;
    s.last_editing = p.editing;
    s.fit_preview_rev = s.edit_rev;
    s.base_crop_view = s.shown_crop_view;
    s.has_preview = true;
    s.status = photo_status(&s.name, p.original, p.editing);
    if std::env::var("PRISM_SNAP_STACK").is_ok() {
        if std::env::var("PRISM_SNAP_COLOR_GRADING").is_err() {
            add_tool(s, &ToolId::new("builtin.color_grading"));
        }
        s.show_stack = true;
        if std::env::var("PRISM_SNAP_STACK_DRAG").is_ok()
            && let Some(rec) = &s.rec
            && let Some(top_id) = rec.stack.last().map(StackEntry::id)
        {
            s.stack_drag = Some(StackDrag {
                id: top_id,
                from_display: 0,
                to_display: 1,
                dy: STACK_ROW_PITCH * 0.55,
            });
        }
    }
    if let Ok(zstr) = std::env::var("PRISM_SNAP_ZOOM")
        && let Ok(z) = zstr.parse::<f32>()
        && z > 1.0
    {
        s.set_selected(None);
        s.show_stack = false;
        s.zoom.sync_layout([370.0, 680.0], 2.0);
        let aspect = s.preview_aspect();
        s.zoom.zoom_at(z, [185.0, 340.0], aspect, s.frame_px);
        let zr = ZoomRequest {
            uv: s.zoom.visible_uv(aspect),
            displayed_width_px: s.zoom.displayed_width_px(aspect),
        };
        if let Ok(tp) = render_preview(
            &eng,
            s.rec.as_ref().unwrap(),
            0,
            Quality::Final,
            Some(zr),
            s.shown_crop_view,
            s.edit_rev,
        ) && let Some(uv) = tp.roi_uv
        {
            let px = Pixels::new();
            px.set(tp.w, tp.h, tp.rgba);
            s.zoom_tile = Some(ZoomTile {
                pixels: px,
                uv,
                #[cfg(test)]
                quality: Quality::Final,
                frame_px: tp.frame_px,
            });
        }
    }
}

/// The app definition (shared by the Android entry point and desktop development runs).
pub fn app() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        ..AppSpec::new("Prism", (390.0, 844.0), State::new, view)
    }
}

pub fn start() {
    App::new(app()).run();
}

rune::android_main!(start);

mod widgets;

#[cfg(test)]
mod tests;
