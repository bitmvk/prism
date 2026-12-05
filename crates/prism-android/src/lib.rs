//! Prism for Android (phone-first). The app starts on the Library of imported photos
//! ([`library_ui`]): Add imports photos from the phone's albums, and tapping one opens it in the
//! editor, where its edits are saved to the library as they are made. In the editor: stack the
//! built-in tools (camera raw, JPEG, PNG, TIFF) and export a JPEG.
//!
//! Editor layout: back to the Library (top left), undo, redo and export (top right), the photo,
//! then a bar of the pinned tools and All at its end ([`tool_row`]) and, only while a tool, the RAW
//! settings, the tools browser or the stack is open, that panel (as tall as its content up to
//! about a third of the screen; slider rows
//! pack tighter to fit, and what still doesn't fit scrolls). Tapping a tool icon opens it for editing; a tool
//! that is not in the stack yet is added on its first real change, so opening and closing a
//! panel leaves the stack untouched. Tapping the active icon again closes it; the round stack
//! button floating over the photo's bottom-right corner while no panel is open lists the stack
//! for reordering (adjustments also drag into and out of masks, [`stack_move`]), toggling and
//! deleting. With a panel open, a tap on the photo or the stage around it closes the panel, as
//! does swiping the panel's header down; with none open, a single tap on the photo hides
//! everything but the photo, and a tap anywhere on it shows them again. Dragging on it adjusts
//! the open tool's sliders ([`photo_adjust`]). Mask mode ([`masks`]) swaps the header for its own and floats the masks
//! over the photo: with a mask selected, the tool row and panels edit its adjustments (another
//! list of tools, [`Place`]); with one of its layers selected, that layer's panel shows over
//! the same row. Undo
//! and redo span both ([`history`]), and an eyedropper button stands by every control that
//! takes a color or tone from the photo ([`eyedropper`]). Controls are generated from each tool's parameter schema, so
//! tools added later as packages get controls without app changes. Rendering runs on worker
//! threads (`rune::Latest`) through the Prism core on its own wgpu device; the preview shows
//! exactly the sRGB pixels the export encodes.

use prism_core::color::{BitDepth, OutputTarget};
use prism_core::edit::{
    EditRecord, InstanceId, MaskStack, RawBlock, SourceId, SourceRef, StackEntry,
};
use prism_core::engine::{Issue, RenderRequest, RenderedPixels};
use prism_core::geom::{Pt, Rect};
use prism_core::io::{EditStore, IoError, MemorySource, SourcePixels};
use prism_core::params::{
    Curve, ParamKind, ParamPath, ParamSpec, ParamValue, Params, PathSeg, Unit, WheelVal,
};
use prism_core::tool::{
    Category, Ctx, Icon, InputKind, MapFn, ToolDef, ToolId, ToolKind, ToolOutput,
};
use prism_core::{Blend, DeviceLimits, Engine, GpuContext, Instance, Registry};
use prism_tools::GUIDE_MAX;
use rune::tok::{self, TextStyle, type_};
use rune::{
    Anim, App, AppSpec, Color, Curve as MotionCurve, Cx, Drag, Easing, El, FileDialogOptions,
    FileHandle, GesturePhase, GrowthSpec, HasPopup, ImageFilter, Key, KeyEvent, Latest, Live,
    MagnifyEvent, Phase, Pixels, ScrollSpec, Shadow, Shape, SurfaceFit, TextEdit, Transition, Tx,
    Waker, WheelEvent, col, el, row, text,
};
use rune_kit::{Kit, Loader};
use std::any::Any;
use std::borrow::Cow;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tool_row::{tool_bar, tool_label};

/// Long edge of the on-screen preview, in pixels.
pub(crate) const PREVIEW_LONG_EDGE: f32 = 1600.0;
/// Long edge of an interactive frame (while a control is being dragged), in pixels. The
/// 1600 px preview proxy is developed once and reused: the stack runs on a quarter of the
/// pixels, and the fit upscales the result until the full frame lands.
const INTERACTIVE_LONG_EDGE: f32 = PREVIEW_LONG_EDGE / 2.0;
/// Long edge of the quick low-res pass before a slow Final fit render, in pixels.
const QUICK_LONG_EDGE: f32 = 400.0;
/// Minimum last measured full-render duration (ms) for a view kind (fit or zoomed) above
/// which edits render a quick low-res pass first. Fast/small photos stay below this and
/// skip the extra pass.
const PROGRESSIVE_THRESHOLD_MS: u64 = 100;
/// Minimum source long edge (px) that uses a Stage-2 binned quick develop on open (~2×
/// the 1600 px preview, matching `prism-core`'s quick-bin threshold).
const QUICK_BIN_TARGET_LONG: u32 = 3200;
/// How long an interactive frame may stay the newest one before `poll` renders the final
/// frame, for controls that report no gesture end (the colour picker) so they never stay
/// coarse. A new interactive request cancels the wait, so a continuous drag never pays it.
const SETTLE_MS: u64 = 250;
/// Delay before showing the unobtrusive corner activity indicator for a long render.
const SLOW_RENDER_MS: u64 = 400;
/// Press-and-hold duration (milliseconds) on the photo before showing the original image.
const HOLD_ORIGINAL_MS: u64 = 300;
/// Maximum pointer movement (points) allowed during a photo tap or press-and-hold before it
/// becomes a pan (matches Android touchSlop / Rune TOUCH_SLOP = 8 pt).
const PHOTO_TOUCH_SLOP: f32 = 8.0;
/// Maximum interval (seconds) between two taps to count as a double-tap.
pub(crate) const DOUBLE_TAP_WINDOW_SECS: f64 = 0.42;
/// Maximum distance (points) between two photo taps to count as a double-tap (wide enough
/// for natural thumb/finger taps on phones, unlike desktop 4 pt click slop).
const DOUBLE_TAP_SLOP: f32 = 64.0;
/// Relative difference from fit zoom (1.0) above which double-tap returns to fit instead of
/// zooming to 100% (1%).
const DOUBLE_TAP_FIT_TOLERANCE: f32 = 0.01;
/// Duration of smooth double-tap and reset-zoom ease-out animations (seconds).
const ZOOM_ANIM_SECS: f64 = 0.22;
/// How long the crop view stays untouched after a crop gesture or edit before its sharp
/// (target-level) tiles render (seconds); see [`State::crop_settle`].
const CROP_SETTLE_SECS: f64 = 0.35;
/// Duration of smooth photo stage / panel height ease-out animation (seconds).
const PANEL_ANIM_SECS: f64 = 0.22;
/// Duration of stack drag-and-drop sibling shift and drop-glide ease-out animation (seconds).
const STACK_DRAG_ANIM_SECS: f32 = 0.18;
/// Auto-dismiss duration for transient toast notifications over the photo (seconds).
const TOAST_DURATION_SECS: f64 = 3.0;
/// Long edge of the small upstream render used to compute curve histograms (pixels).
const HISTOGRAM_LONG_EDGE: f32 = 256.0;
/// Vertical drag distance (points) that doubles magnification during double-tap-and-drag zoom
/// (dragging down zooms in, dragging up zooms out, matching Google Photos).
const DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING: f32 = 140.0;
/// Maximum magnification in physical display pixels per image pixel (3200%).
const MAX_ZOOM_PIXEL_SCALE: f32 = 32.0;
/// Magnification threshold in physical display pixels per image pixel (600%) at which the
/// pixel-boundary grid appears.
const PIXEL_GRID_MIN_SCALE: f32 = 6.0;
/// Largest GPU texture side per tile: bounds memory on phones (2048² RGBA f32 = 64 MB).
const MAX_TILE: u32 = 2048;
/// Icons are rasterized once, at this many pixels per side (crisp at 3× density).
const ICON_PX: u32 = 96;
const ICON_COLOR: &str = "#E6E7EB";
/// Stack row layout dimensions (points), shared between layout and drag-and-drop hit math.
const STACK_ROW_H: f32 = 48.0;
const STACK_ROW_GAP: f32 = 4.0;
const STACK_ROW_PITCH: f32 = STACK_ROW_H + STACK_ROW_GAP;
/// Margin kept around the photo while a crop or guides are edited, so the crop box's edges
/// and corner handles, with their whole touch area ([`widgets::HIT_R`]), stay inside the
/// photo stage.
const CROP_FIT_INSET: f32 = widgets::HIT_R;
/// How long a guide picked in the Guided panel's list flashes on the photo.
const GUIDE_FLASH_SECS: f64 = 0.6;
/// Dash and gap lengths, in points, of a guide's dotted continuation to the photo's edges.
const GUIDE_DASH: f32 = 6.0;
const GUIDE_GAP: f32 = 5.0;

// Editor layout sizes in points, shared by every editing view. Slider rows have theirs in
// `widgets` ([`widgets::SLIDER_ROW_H`]).
/// The top bar, and its plain icon buttons.
const HEADER_H: f32 = 48.0;
/// The tool row at the bottom, its cells, and what they hold.
const TOOL_ROW_H: f32 = 60.0;
const TOOL_CELL_W: f32 = 60.0;
const TOOL_CELL_H: f32 = 52.0;
const TOOL_ICON: f32 = 22.0;
const TOOL_LABEL: f32 = 11.0;
/// A panel's header row and its square icon buttons.
const PANEL_HEADER_H: f32 = 40.0;
const PANEL_ICON: f32 = 20.0;
/// A panel's side and bottom padding.
const PANEL_PAD_X: f32 = 16.0;
const PANEL_PAD_B: f32 = 8.0;
/// A section heading line inside a panel.
const SECTION_H: f32 = 16.0;
/// Panel heights. Panels of plain rows of controls (tool and mask layer panels) are as tall as
/// their rows ([`Rows`]); else [`PANEL_H`] (Basic: its sections aren't modelled, and it has too
/// many rows to fit anyway, so it shows four sliders and scrolls), or [`LAYER_PANEL_H`] for a
/// layer whose rows aren't modelled. Every panel is capped at a third of the window
/// ([`panel_height`]).
/// Under the cap wheel and curve groups shrink to fit whole and plain rows pack their sliders
/// to fit ([`panel_room`], [`slider_track_h`]); what still doesn't fit scrolls.
const PANEL_H: f32 = 260.0;
const LAYER_PANEL_H: f32 = 320.0;
const RAW_PANEL_H: f32 = 250.0;
const WHEEL_PANEL_H: f32 = 412.0;
const CURVE_PANEL_H: f32 = 320.0;
const BAND_PANEL_H: f32 = 272.0;
const TABBED_PANEL_H: f32 = 300.0;
/// A [`segmented_control`]'s height (its touch targets).
const SEGMENTED_H: f32 = 48.0;

/// UI icons (Lucide, ISC license, and Prism's own; see assets/ui/LICENSE.md).
const UI_ICONS: &[(&str, &str)] = &[
    ("open", include_str!("../assets/ui/folder-open.svg")),
    ("export", include_str!("../assets/ui/download.svg")),
    ("stack", include_str!("../assets/ui/layers.svg")),
    ("on", include_str!("../assets/ui/eye.svg")),
    ("off", include_str!("../assets/ui/eye-off.svg")),
    ("remove", include_str!("../assets/ui/trash-2.svg")),
    ("reset", include_str!("../assets/ui/rotate-ccw.svg")),
    ("edit", include_str!("../assets/ui/pencil.svg")),
    ("add", include_str!("../assets/ui/plus.svg")),
    ("close", include_str!("../assets/ui/x.svg")),
    ("raw", include_str!("../assets/ui/sliders-horizontal.svg")),
    ("chevron", include_str!("../assets/ui/chevron-down.svg")),
    ("chevron-up", include_str!("../assets/ui/chevron-up.svg")),
    ("mask", include_str!("../assets/ui/circle-dashed.svg")),
    ("back", include_str!("../assets/ui/arrow-left.svg")),
    ("undo", include_str!("../assets/ui/undo-2.svg")),
    ("redo", include_str!("../assets/ui/redo-2.svg")),
    ("pipette", include_str!("../assets/ui/pipette.svg")),
    ("invert", include_str!("../assets/ui/contrast.svg")),
    (
        "mask-overlay",
        include_str!("../assets/ui/mask-overlay.svg"),
    ),
    ("mask-layers", include_str!("../assets/ui/mask-layers.svg")),
    ("more", include_str!("../assets/ui/ellipsis-vertical.svg")),
    ("check", include_str!("../assets/ui/check.svg")),
    ("settings", include_str!("../assets/ui/settings.svg")),
    ("import", include_str!("../assets/ui/image-plus.svg")),
    ("filter", include_str!("../assets/ui/funnel.svg")),
    ("alert", include_str!("../assets/ui/circle-alert.svg")),
    ("select", include_str!("../assets/ui/list-checks.svg")),
    ("grid", include_str!("../assets/ui/layout-grid.svg")),
    ("pin", include_str!("../assets/ui/pin.svg")),
    ("pin-off", include_str!("../assets/ui/pin-off.svg")),
];

/// How thoroughly a preview is rendered. Ordered from lowest to highest quality so a
/// lower-quality answer can never replace a higher-quality answer of the same generation.
/// [`Quality::Quick`] renders a fast ~400 px pass (or next-coarser pyramid level when
/// zoomed) ahead of slow full renders; [`Quality::Interactive`] runs at
/// [`INTERACTIVE_LONG_EDGE`] during live gestures; [`Quality::Final`] renders the full
/// preview when a gesture ends or on a discrete change.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Quality {
    Quick,
    Interactive,
    Final,
}

/// Progression of the currently opened photo's preview source.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum OpenStage {
    /// No pixels displayed yet for this photo.
    None,
    /// Stage 1: unedited embedded JPEG extracted from the RAW before full decode.
    Embedded,
    /// Stage 2: edited preview developed from the engine's CFA-aware binned source.
    Binned,
    /// Stage 3: full-quality preview proxy ready (or small photo that skipped Stage 2).
    Full,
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
    /// Margin, in points, kept around the photo at fit on every side (updated by `view`):
    /// [`CROP_FIT_INSET`] while a crop is edited, so its edges and corner handles are not
    /// cut off by the stage's edges, else 0.
    fit_inset: Cell<f32>,
    /// Points of the stage's `[top, right, bottom, left]` edges that bars floating over the
    /// photo cover (updated by `view`): Mask mode's mask bar over the top. The photo fits in,
    /// and pans to every edge of, the rest of the stage, as it does in an uncovered stage.
    covers: Cell<[f32; 4]>,
    /// The clock at which [`Self::covers`] last changed: for [`PANEL_ANIM_SECS`] after, the
    /// photo at fit eases to its new place instead of jumping.
    covers_changed: Cell<f64>,
    /// True in the Crop & Rotate view (updated by `view` and `crop_frame`): the pan may go
    /// as far as centring any point of the photo, so a framed crop box stays centred up to
    /// the photo's edges (the crop move keeps the box on the photo).
    crop_pan: Cell<bool>,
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
            fit_inset: Cell::new(0.0),
            covers: Cell::new([0.0; 4]),
            covers_changed: Cell::new(f64::NEG_INFINITY),
            crop_pan: Cell::new(false),
        }
    }
}

impl ZoomView {
    pub(crate) fn is_zoomed(&self) -> bool {
        self.zoom > 1.001
    }

    /// Clear double-tap toggle rule: if current zoom differs from fit (`1.0`) by more than 1%,
    /// double-tap returns to fit; otherwise it zooms to 100%.
    pub(crate) fn double_tap_returns_to_fit(&self) -> bool {
        (self.zoom - 1.0).abs() > DOUBLE_TAP_FIT_TOLERANCE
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

    /// The photo's rect `[x, y, w, h]` at fit in a `stage_w × stage_h` stage: fit inside
    /// the part of the stage no bar covers ([`Self::covers`]) less [`Self::fit_inset`] on
    /// every side.
    pub(crate) fn fit_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        let inset = self.inset_in([stage_w, stage_h]);
        let [t, r, b, l] = self.covers_in([stage_w, stage_h]);
        let fit = widgets::image_fit_rect(
            stage_w - 2.0 * inset - l - r,
            stage_h - 2.0 * inset - t - b,
            aspect,
        );
        [fit[0] + inset + l, fit[1] + inset + t, fit[2], fit[3]]
    }

    /// Sets [`Self::covers`] at clock `now`, noting when they change.
    fn set_covers(&self, covers: [f32; 4], now: f64) {
        if self.covers.replace(covers) != covers {
            self.covers_changed.set(now);
        }
    }

    /// Whether the covers changed within the last [`PANEL_ANIM_SECS`] before `now`.
    fn covers_moving(&self, now: f64) -> bool {
        now - self.covers_changed.get() < PANEL_ANIM_SECS
    }

    /// [`Self::covers`] as used in a `stage`: each at most a quarter of the stage across it.
    fn covers_in(&self, stage: [f32; 2]) -> [f32; 4] {
        let [t, r, b, l] = self.covers.get();
        let cap = |v: f32, side: f32| v.min(side * 0.25).max(0.0);
        [
            cap(t, stage[1]),
            cap(r, stage[0]),
            cap(b, stage[1]),
            cap(l, stage[0]),
        ]
    }

    fn set_fit_inset(&self, inset: f32) {
        self.fit_inset.set(inset);
    }

    fn set_crop_pan(&self, on: bool) {
        self.crop_pan.set(on);
    }

    /// [`Self::fit_inset`] as used in a `stage`: at most a quarter of either side.
    fn inset_in(&self, stage: [f32; 2]) -> f32 {
        self.fit_inset
            .get()
            .min(stage[0] * 0.25)
            .min(stage[1] * 0.25)
            .max(0.0)
    }

    fn stage_size(&self) -> [f32; 2] {
        rune::memo::layout_size("preview")
            .filter(|s| s[0] > 0.0 && s[1] > 0.0)
            .unwrap_or_else(|| self.stage.get())
    }

    /// Clamps `pan` so the zoomed image never exposes margin past its edges when larger
    /// than the stage, and stays centred along any axis where it fits inside the stage. Both
    /// go by the part of the stage no bar covers ([`Self::covers`]): each edge of the photo
    /// can be brought out from under a bar, and a photo that fits is centred in that part
    /// (so the pan is not zero at fit while a bar covers one side only). In the Crop view
    /// ([`Self::crop_pan`]) the pan may instead bring any point of the photo to the centre,
    /// so a crop box near the photo's edge can be framed centred.
    fn clamp_pan(&self, stage: [f32; 2], img_w: f32, img_h: f32, pan: [f32; 2]) -> [f32; 2] {
        let [t, r, b, l] = self.covers_in(stage);
        let axis = |pan: f32, img: f32, side: f32, lo: f32, hi: f32| {
            let centre = (lo - hi) * 0.5;
            let reach = if self.crop_pan.get() {
                img * 0.5
            } else {
                (img - (side - lo - hi)) * 0.5
            };
            if reach > 0.0 {
                pan.clamp(centre - reach, centre + reach)
            } else {
                centre
            }
        };
        [
            axis(pan[0], img_w, stage[0], l, r),
            axis(pan[1], img_h, stage[1], t, b),
        ]
    }

    /// Displayed image rect `[x, y, w, h]` inside a stage of `stage_w × stage_h` points.
    pub(crate) fn image_rect(&self, stage_w: f32, stage_h: f32, aspect: f32) -> [f32; 4] {
        let fit = self.fit_rect(stage_w, stage_h, aspect);
        let w = fit[2] * self.zoom;
        let h = fit[3] * self.zoom;
        let pan = self.clamp_pan([stage_w, stage_h], w, h, self.pan);
        [
            (stage_w - w) * 0.5 + pan[0],
            (stage_h - h) * 0.5 + pan[1],
            w,
            h,
        ]
    }

    /// Exact zoom factor that displays 1 image pixel per physical screen pixel (100%), or
    /// `None` if `frame_px` or layout is not yet known.
    fn natural_one_to_one_zoom(&self, frame_px: (u32, u32)) -> Option<f32> {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return None;
        }
        let stage = self.stage_size();
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let fit_px = fit[2] * self.dpi_scale.get().max(0.5);
        (fit_px > 0.0).then(|| frame_px.0 as f32 / fit_px)
    }

    /// Zoom factor that displays the photo at 100% (1 image pixel per physical screen pixel).
    /// Falls back to 2× fit when the photo already fits at ≥100% (small photos).
    pub(crate) fn one_to_one_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) if natural > 1.05 => natural,
            _ => 2.0,
        }
    }

    /// Maximum allowed zoom factor: 3200% (32 physical screen pixels per image pixel).
    pub(crate) fn max_zoom(&self, frame_px: (u32, u32)) -> f32 {
        match self.natural_one_to_one_zoom(frame_px) {
            Some(natural) => (natural * MAX_ZOOM_PIXEL_SCALE).max(1.0),
            None => MAX_ZOOM_PIXEL_SCALE,
        }
    }

    /// Physical display pixels per full-resolution image pixel (`1.0` = 100%, `32.0` = 3200%).
    pub(crate) fn pixel_scale(&self, frame_px: (u32, u32)) -> f32 {
        if frame_px.0 == 0 || frame_px.1 == 0 {
            return self.zoom;
        }
        let aspect = frame_px.0 as f32 / frame_px.1 as f32;
        self.displayed_width_px(aspect) / frame_px.0 as f32
    }

    /// True when zoomed to at least 600% of image pixels, where the pixel-boundary grid shows.
    pub(crate) fn shows_pixel_grid(&self, frame_px: (u32, u32)) -> bool {
        self.is_zoomed()
            && frame_px.0 > 0
            && frame_px.1 > 0
            && self.pixel_scale(frame_px) >= PIXEL_GRID_MIN_SCALE - 1e-3
    }

    /// Computes `(next_zoom, next_pan)` that zooms to `next_zoom` keeping the image point
    /// under `at` (stage points) stationary, clamped to `1.0..=max_zoom` and stage bounds.
    pub(crate) fn compute_zoom_at(
        &self,
        next_zoom: f32,
        at: [f32; 2],
        aspect: f32,
        frame_px: (u32, u32),
    ) -> (f32, [f32; 2]) {
        if !next_zoom.is_finite() {
            return (self.zoom, self.pan);
        }
        let stage = self.stage_size();
        let next = next_zoom.clamp(1.0, self.max_zoom(frame_px));
        if next <= 1.001 {
            return (1.0, [0.0, 0.0]);
        }
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let cur_pan = self.clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, self.pan);
        let ratio = next / self.zoom.max(1e-4);
        let a = [at[0] - stage[0] * 0.5, at[1] - stage[1] * 0.5];
        let next_pan = [
            a[0] - (a[0] - cur_pan[0]) * ratio,
            a[1] - (a[1] - cur_pan[1]) * ratio,
        ];
        (
            next,
            self.clamp_pan(stage, fit[2] * next, fit[3] * next, next_pan),
        )
    }

    /// Returns a lightweight clone positioned at `(zoom, pan)` (for querying target tile bounds
    /// during a zoom animation without mutating the displayed viewport).
    fn with_zoom_pan(&self, zoom: f32, pan: [f32; 2]) -> Self {
        let mut copy = self.clone();
        copy.zoom = zoom;
        copy.pan = pan;
        copy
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
        let (next, pan) = self.compute_zoom_at(next_zoom, at, aspect, frame_px);
        if next <= 1.001 {
            self.reset();
            return;
        }
        self.zoom = next;
        self.pan = pan;
    }

    pub(crate) fn set_pan(&mut self, pan: [f32; 2], aspect: f32) {
        if !self.is_zoomed() {
            // At fit the photo stays centred in the uncovered stage ([`Self::clamp_pan`]).
            self.pan = [0.0, 0.0];
            return;
        }
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        self.pan = self.clamp_pan(stage, fit[2] * self.zoom, fit[3] * self.zoom, pan);
    }

    /// The current pan clamped for the current stage and image aspect (at fit: where the
    /// photo is centred, [`Self::clamp_pan`]).
    fn clamped_pan(&self, aspect: f32) -> [f32; 2] {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        let zoom = self.zoom.max(1.0);
        self.clamp_pan(stage, fit[2] * zoom, fit[3] * zoom, self.pan)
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

    /// Normalised `[u0, v0, u1, v1]` of the full image currently visible inside the stage.
    pub(crate) fn visible_uv(&self, aspect: f32) -> [f32; 4] {
        let stage = self.stage_size();
        let img = self.image_rect(stage[0], stage[1], aspect);
        if img[2] <= 0.0 || img[3] <= 0.0 {
            return [0.0, 0.0, 1.0, 1.0];
        }
        let u0 = ((0.0 - img[0]) / img[2]).clamp(0.0, 1.0);
        let v0 = ((0.0 - img[1]) / img[3]).clamp(0.0, 1.0);
        let u1 = ((stage[0] - img[0]) / img[2]).clamp(u0, 1.0);
        let v1 = ((stage[1] - img[1]) / img[3]).clamp(v0, 1.0);
        [u0, v0, u1, v1]
    }

    /// Physical width (pixels) the full displayed image would occupy at the current zoom.
    fn displayed_width_px(&self, aspect: f32) -> f32 {
        let stage = self.stage_size();
        let fit = self.fit_rect(stage[0], stage[1], aspect);
        fit[2] * self.zoom * self.dpi_scale.get().max(0.5)
    }

    /// Displayed zoom percentage relative to 1:1 image pixels (or fit zoom if frame unknown).
    fn display_percent(&self, frame_px: (u32, u32)) -> u32 {
        (self.pixel_scale(frame_px) * 100.0).round().max(1.0) as u32
    }
}

/// Smooth ease-out zoom/pan animation for double-tap toggle and the reset-zoom pill.
#[derive(Clone, Copy, Debug)]
struct ZoomAnim {
    start_clock: f64,
    duration: f64,
    from_zoom: f32,
    to_zoom: f32,
    from_pan: [f32; 2],
    to_pan: [f32; 2],
    to_fit: bool,
}

/// Smooth ease-out photo stage & panel resize animation: transforms the photo layers via GPU
/// `live_scale` / `live_offset` in lockstep with the panel height tween with zero per-frame
/// re-renders, then settles sharp output once if the displayed size changed.
#[derive(Clone, Copy, Debug)]
struct StageAnim {
    start_clock: f64,
    duration: f64,
    from_panel_h: f32,
    to_panel_h: f32,
    from_stage_h: f32,
    to_stage_h: f32,
    stage_w: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ToastKind {
    Info,
    Error,
}

#[derive(Clone, Debug, PartialEq)]
struct Toast {
    message: String,
    kind: ToastKind,
    expires_at: Option<f64>,
    seq: u64,
}

/// Cached upstream histogram for one curve tool instance.
#[derive(Clone, Debug)]
struct CachedCurveHist {
    open_gen: u64,
    prefix_sig: u64,
    hist: widgets::CurveHistogram,
}

struct CurveHistOut {
    open_gen: u64,
    id: InstanceId,
    is_pending: bool,
    prefix_sig: u64,
    hist: widgets::CurveHistogram,
}

/// Second tap of a photo double-tap held down: releasing without dragging toggles fit ↔ 100%
/// with animation; dragging vertically continuously zooms in (down) or out (up) anchored at
/// `anchor` (Google Photos style).
#[derive(Clone, Copy, Debug)]
struct DoubleTapDrag {
    anchor: [f32; 2],
    start_zoom: f32,
    start_pan: [f32; 2],
    active: bool,
}

/// Cached fit-resolution image press-and-hold shows: the unedited photo (empty stack, the
/// photo's raw block), or in Mask mode the edit with the selected mask off (`without`). Valid
/// for the open photo while its raw block and `without` match ([`State::original_fit_fresh`]).
struct CachedOriginalFit {
    pixels: Pixels,
    open_gen: u64,
    raw: Option<RawBlock>,
    /// The mask it leaves out ([`State::hold_without`]).
    without: Option<(InstanceId, u64)>,
    #[cfg(test)]
    frame_px: (u32, u32),
}

/// Active drag-and-drop reorder gesture of the stack panel or a mask's layer list.
#[derive(Clone, Copy, Debug, PartialEq)]
struct StackDrag {
    /// The dragged stack entry or mask layer.
    id: InstanceId,
    /// Visual row index (0 = top of list).
    from_display: usize,
    /// Target visual row index (0..len; in the stack, `len` means dragged into the RAW block).
    to_display: usize,
    /// Vertical pointer offset from drag start, in points.
    dy: f32,
    /// Height of the dragged row with the gap after it: how far the others move aside.
    pitch: f32,
    /// In the stack panel, where the row lands when that is another list (into a mask, or
    /// out of one), or the mask that refuses it; `to_display` then means nothing.
    cross: Option<stack_move::Cross>,
}

/// A Guided Upright guide in the geometry tool's input frame (pre-transform). A hidden
/// guide (`enabled` false) stays in the list but is left out of the solve.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Guide {
    start: Pt,
    end: Pt,
    enabled: bool,
}

/// What a Guided Upright drag edits.
#[derive(Clone, Copy, Debug)]
enum GuideTarget {
    /// A new guide, created in the local list once the drag crosses the touch slop.
    New,
    /// An existing guide's endpoint (0 = start, 1 = end).
    Endpoint(usize, usize),
}

/// Active Guided Upright drag. The guide list is edited locally and mapped through the
/// params snapshot taken at Down; nothing is written to the tool until Up, so the solve
/// cannot move the transform under the finger.
#[derive(Clone, Debug)]
struct GuideDrag {
    instance: InstanceId,
    target: GuideTarget,
    /// The guide list as it looks during the drag (committed list plus the local edit).
    guides: Vec<Guide>,
    /// The instance params at Down: mapping and drawing stay in this transform.
    params: Params,
    /// Where a new guide started, in input-frame coordinates.
    anchor: Pt,
    /// Whether the drag crossed the touch slop: the new guide has been added to `guides`,
    /// or the dragged endpoint follows the finger. A tap on an endpoint handle (which may
    /// sit where its guide leaves the screen) leaves the guide as it is.
    created: bool,
    /// The displayed image rect `[x, y, w, h]` and output frame the drag maps through.
    img: [f32; 4],
    out_frame: Rect,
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

/// Edits kept for the session only (a photo opened outside the library: tests and the
/// desktop scene).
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
    /// True when the opened source is large enough to benefit from a Stage-2 binned develop
    /// before building the full-quality preview proxy in the background.
    use_binned_stage: bool,
    /// The opened file's content key: where the library keeps its edits. The record's own
    /// source differs when the file is a re-editable export ([`nd_export`]): the record then
    /// edits the original inside it, or linked by it.
    key: SourceId,
    /// The original the record edits, for exports.
    original: Arc<nd_export::Original>,
    /// Something to tell the user about the open (a re-editable export opened as a plain
    /// photo, and why).
    notice: Option<String>,
}

/// Finds a library photo's file by its content key (re-editable exports of raws link their
/// original by it). Called on the open worker.
pub(crate) type FindOriginal = Arc<dyn Fn(&SourceId) -> Option<FileHandle> + Send + Sync>;

/// The content key of a photo file's bytes: the source id of a record that edits these bytes,
/// the key a library entry keeps its edits under (its file's key, which for a re-editable
/// export differs from its record's source: the original's), and what a re-editable export
/// of a raw links its original by.
/// `photo-<xxh64 of the bytes, seed 0, 16 lowercase hex digits>-<byte length>`: a stable,
/// documented hash, since the key is written into files (`docs/formats/reeditable-jpeg.md`).
/// Identity comes from the bytes, not the display name: two photos with the same file name
/// are different sources.
pub(crate) fn content_key(bytes: &[u8]) -> SourceId {
    key_of(twox_hash::XxHash64::oneshot(0, bytes), bytes.len() as u64)
}

/// [`content_key`] of everything `r` reads, streamed (a raw file need not fit in memory).
pub(crate) fn content_key_of(mut r: impl std::io::Read) -> std::io::Result<SourceId> {
    use std::hash::Hasher;
    let mut h = twox_hash::XxHash64::with_seed(0);
    let (mut buf, mut len) = (vec![0u8; 1 << 16], 0u64);
    loop {
        match r.read(&mut buf) {
            Ok(0) => return Ok(key_of(h.finish(), len)),
            Ok(n) => {
                h.write(&buf[..n]);
                len += n as u64;
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
}

fn key_of(hash: u64, len: u64) -> SourceId {
    SourceId(format!("photo-{hash:016x}-{len}"))
}

/// Stage-1 embedded JPEG preview delivered from the open worker before full RAW decode.
struct EmbeddedOut {
    open_gen: u64,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// Stage-3 background full-quality proxy build result.
struct ProxyUpgradeOut {
    open_gen: u64,
    edit_rev: u64,
    crop_view: Option<CropView>,
    preview: PreviewOut,
}

/// Why an open failed. `cleared` says whether the previously open photo had already
/// been released from the engine when the failure happened: only then must the app drop
/// it. An early failure (unreadable or empty file) never touched the engine, so the
/// photo on screen — and its edits — stay exactly as they were.
#[derive(Debug)]
struct OpenErr {
    msg: String,
    kind: OpenFailure,
    cleared: bool,
    open_gen: u64,
}

/// What made an open fail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum OpenFailure {
    /// The file couldn't be read (it may be gone).
    Unreadable,
    /// The file is empty.
    Empty,
    /// A newer open (or a GPU reset) took its place.
    Superseded,
    /// The engine couldn't open it (not a photo it can decode, or a panic).
    Engine,
}

impl OpenErr {
    /// Failure before the engine was touched: the current photo is unaffected.
    fn early(kind: OpenFailure, msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            kind,
            cleared: false,
            open_gen,
        }
    }

    /// Failure after `clear_sources`: the previously open photo is gone for good.
    fn cleared(msg: impl Into<String>, open_gen: u64) -> Self {
        Self {
            msg: msg.into(),
            kind: OpenFailure::Engine,
            cleared: true,
            open_gen,
        }
    }
}

/// One finished export: the file written to the export location.
struct ExportOut {
    /// The file's name there (a taken name gets a numeric suffix).
    name: String,
    /// The export location's name, for the toast.
    location: String,
    /// What to tell about the file ([`export::render_file`]).
    notice: Option<nd_export::Notice>,
}

/// App state (opaque outside this crate).
/// Cached input [`Ctx`] entry for the currently open tool on the UI thread.
type CachedToolCtx = (u64, InstanceId, bool, u64, Ctx);

/// [`State::rows_cache`] key: the panel view, its controls' width bits and `edit_rev`.
type RowsKey = (PanelView, u32, u64);

/// [`State::prefix_sig`] cache entry: `(open_gen, edit_rev, id, pending, tool)` and the
/// signature computed for it.
type CachedPrefixSig = ((u64, u64, InstanceId, Option<Place>, ToolId), u64);

/// Last full-frame fit preview render `(generation, record, crop view, binned, quality)`,
/// for skipping redundant GPU renders. The generation makes an entry obsolete as soon as
/// another request supersedes it, so it is never deduped against a cancelled render.
type LastPreviewRender = (u64, EditRecord, Option<CropView>, bool, Quality);
type LastTileRender = (u64, EditRecord, Option<CropView>, Quality);

/// The bottom panel's vertical scroll offset and how far it can scroll, from its last layout.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct PanelScroll {
    pub(crate) offset: f32,
    pub(crate) max: f32,
}

pub struct State {
    engine: Option<Arc<Engine>>,
    startup: Latest<Result<Arc<Engine>, String>>,
    opened: Latest<Result<Opened, OpenErr>>,
    rendered: Latest<Result<PreviewOut, String>>,
    /// Stage-3 background upgrade slot: builds the full-quality preview proxy after Stage 2
    /// lands so editing stays responsive on the binned proxy meanwhile.
    proxy_upgrade: Latest<Result<ProxyUpgradeOut, String>>,
    /// Stage-1 embedded JPEG handoff from the open worker, woken via `waker`.
    embedded_slot: Arc<Mutex<Option<EmbeddedOut>>>,
    waker: Option<Waker>,
    /// Open generation whose Stage-1 embedded JPEG is currently in `preview`.
    embedded_open_gen: u64,
    /// Current progressive-open stage for the active photo.
    open_stage: OpenStage,
    /// True after opening a large source until Stage 3's full-quality proxy has landed.
    needs_full_proxy: bool,
    /// Last measured wall time (ms) of a full-quality fit render (for adaptive >100 ms quick pass).
    last_fit_final_ms: u64,
    /// Last measured wall time (ms) of a visible target-level zoomed render (for adaptive >100 ms quick pass).
    last_zoom_final_ms: u64,
    /// Newest `(generation, quality)` applied to `preview`; prevents a stale Quick result from
    /// ever overwriting a newer Final result.
    applied_preview_tag: (u64, Quality),
    /// Newest `(edit_rev, generation, level)` committed for visible `Edited` pyramid tiles;
    /// prevents a late coarse pass from ever replacing a newer or target-level result.
    last_committed_tile: (u64, u64, u8),
    #[cfg(test)]
    hold_stage3: bool,
    #[cfg(test)]
    applied_fit_log: Vec<(u64, Quality, u32)>,
    #[cfg(test)]
    applied_tile_log: Vec<(u64, u8, Quality, bool)>,
    #[cfg(test)]
    open_stage_log: Vec<OpenStage>,
    /// The gesture-end fallback for controls with no end flag: `poll` starts this debounce
    /// when an interactive frame lands with nothing newer in flight, and `poll` renders the
    /// final frame if no newer request superseded it. A new render cancels it first.
    settle: Latest<u64>,
    /// Delayed wake for the corner activity indicator: only fires when a render stays in
    /// flight past [`SLOW_RENDER_MS`].
    slow_render: Latest<u64>,
    /// True while an open request is in flight until `open_result` consumes it.
    open_in_flight: bool,
    /// Generation of the active preview render currently in flight (cleared when consumed in
    /// `poll` or superseded/cancelled without a replacement).
    render_in_flight: Option<u64>,
    /// True once `slow_render` fires while a render is still running; cleared when idle.
    show_render_indicator: bool,
    /// Background render slot for press-and-hold "show original", kept separate from
    /// `rendered` so the edited preview and zoom tile are never overwritten.
    original_rendered: Latest<Result<PreviewOut, String>>,
    /// Generation counter for original-hold renders.
    original_gen: Arc<AtomicU64>,
    /// Active original-hold render generation currently in flight.
    original_in_flight: Option<u64>,
    /// Cached fit image press-and-hold shows ([`CachedOriginalFit`]).
    original_fit: Option<CachedOriginalFit>,
    /// The raw block of the original fit render in flight (`original_in_flight`).
    original_raw: Option<RawBlock>,
    /// The mask the original in flight leaves out ([`State::hold_without`]).
    original_without: Option<(InstanceId, u64)>,
    /// True while a single-finger press on the photo is waiting for the hold threshold.
    hold_armed: bool,
    /// True while the user is holding the photo to view the original (in Mask mode: the edit
    /// with the selected mask off).
    holding_original: bool,
    /// Latest runtime clock (seconds) observed in `poll`, used by our photo double-tap detector.
    clock: f64,
    /// Last clean single tap on the photo `(clock_secs, [stage_x, stage_y], closed_panel)`
    /// eligible to pair with a second tap into a double-tap; `closed_panel` when that tap closed
    /// the bottom panel (so the photo grew under the finger). Cleared on double-tap, pan, pinch,
    /// hold, or handle hit.
    photo_last_tap: Option<(f64, [f32; 2], bool)>,
    /// Timestamp of a clean single tap on the photo waiting past [`DOUBLE_TAP_WINDOW_SECS`]
    /// to hide or show the editor's controls (cancelled by a second tap, drag, pinch, hold,
    /// or entering an interactive canvas mode).
    pending_chrome_toggle: Option<f64>,
    /// Everything but the photo is hidden (a single tap on the photo toggles it); zoom and
    /// pan keep working and are never changed by the toggle.
    chrome_hidden: bool,
    /// A one-finger drag on the photo adjusting the open tool's sliders ([`photo_adjust`]).
    photo_adjust: photo_adjust::PhotoAdjust,
    /// Active second press of a photo double-tap (disambiguates plain double-tap vs double-tap-drag).
    double_tap_drag: Option<DoubleTapDrag>,
    /// Active smooth ease-out zoom/pan animation (double-tap toggle or reset-zoom pill).
    zoom_anim: Option<ZoomAnim>,
    /// Current layout target of [`chrome_height`]: how much of the screen the controls around
    /// the photo stage take beyond the top bar and bottom row.
    chrome_h_target: f32,
    /// Snap-only flag: start the bottom panel scrolled to the bottom for `--snap`.
    snap_panel_bottom: bool,
    /// Active smooth ease-out stage / panel resize animation.
    stage_anim: Option<StageAnim>,
    /// Background upstream histogram render for the active curve tool instance.
    curve_hist_req: Latest<Result<CurveHistOut, String>>,
    /// In-flight curve histogram request key `(open_gen, id, is_pending, prefix_sig)`.
    curve_hist_in_flight: Option<(u64, InstanceId, bool, u64)>,
    /// Key of the last curve histogram request that failed: not retried until the key
    /// changes (another photo, instance, or an edit below the curve).
    curve_hist_failed: Option<(u64, InstanceId, bool, u64)>,
    #[cfg(test)]
    curve_hist_requests: usize,
    /// Cached upstream histograms keyed by `(id, is_pending)`.
    curve_histograms: HashMap<(InstanceId, bool), CachedCurveHist>,
    #[cfg(test)]
    curve_hist_renders: usize,
    /// An export: rendered, encoded and written to the export location on a worker. The
    /// output file is only created once the bytes exist, so a failed render leaves none.
    exported: Latest<Result<ExportOut, String>>,
    /// The export panel, while it is open.
    pub(crate) export_panel: Option<export_ui::Panel>,
    /// The export panel's file name field (without the extension).
    pub(crate) export_name: TextEdit,
    /// The custom long edge field of the export options (the panel's or Settings'), while it
    /// shows.
    pub(crate) export_edge: Option<TextEdit>,
    rec: Option<EditRecord>,
    name: String,
    preview: Pixels,
    has_preview: bool,
    /// Photo viewport zoom/pan state (`zoom == 1.0` is fit).
    zoom: ZoomView,
    /// `(zoom, clamped_pan)` currently laid out inside `preview-scale` by the last `view()` pass.
    /// Updated only in `view()` when neither a zoom/pan gesture nor `zoom_anim` is active; during
    /// active gestures and animations the entire photo layer group transforms via `zoom_live_scale`
    /// and `zoom_live_offset` with zero `view()` rebuilds or engine calls.
    zoom_baked: Cell<(f32, [f32; 2])>,
    /// Live GPU scale (`s.zoom.zoom / zoom_baked.0`) applied to `preview-scale` about stage centre.
    zoom_live_scale: Live<f32>,
    /// Live GPU translation (`live_pan - baked_pan * scale`) applied to `preview-pan`.
    zoom_live_offset: Live<[f32; 2]>,
    /// `1 / zoom_live_scale`: on-photo handles ([`widgets::handle_el`]) mount inside
    /// `preview-scale` and scale by this about their own centre, so they keep their size on
    /// screen while a pinch or animation scales the photo. Set only by [`State::set_live_scale`].
    handle_live_scale: Live<f32>,
    /// Where on-photo lines draw ([`widgets::photo_lines`]): the stage the photo layers are
    /// laid out in (`overlay_stage`, set by the view) scaled by `zoom_live_scale` about its
    /// centre, as `[x, y, w, h]` in that stage. A line layer bound to it, and counter-scaled
    /// by `handle_live_scale`, is redrawn at this size while the photo scales live, so its
    /// strokes keep their width on screen. Set with [`State::set_live_scale`].
    overlay_live_rect: Live<[f32; 4]>,
    overlay_stage: Cell<[f32; 2]>,
    /// True while a pinch, pan, or double-tap-drag gesture is actively transforming the photo layer.
    zoom_gesture_active: bool,
    /// Tiled zoom pyramid cache (LRU byte-budgeted; namespaces for edited and original views).
    tile_cache: tiles::TileCache,
    /// Prioritized background tile renderer draining visible tiles centre-out then margin ring.
    tile_worker: tiles::TileWorker,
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
    /// [`panel_rows`]' last answer and its [`RowsKey`].
    rows_cache: Cell<Option<(RowsKey, Option<Rows>)>>,
    /// Transient toast notification shown over the photo for real errors and export results.
    toast: Option<Toast>,
    toast_seq: u64,
    selected: Option<InstanceId>,
    /// A tool opened from the tool bar that is still at schema defaults and not yet in
    /// `rec.stack`. Promoted into `rec.stack` (at `Engine::insert_index`) on the first real
    /// value change; closing the panel leaves the stack untouched.
    pending: Option<Instance>,
    show_stack: bool,
    /// Active drag-and-drop reorder in the stack panel or a mask's layer list.
    stack_drag: Option<StackDrag>,
    /// Mask mode over the same photo (see [`masks`]).
    masks: masks::Masks,
    /// The RAW settings panel (demosaic choice) is open. It is its own panel entry, so it
    /// never appears merely because no tool is selected.
    raw_open: bool,
    /// The RAW panel shows the imported lens profiles instead of its settings.
    lens_profiles_open: bool,
    /// Settings and imported lens profiles kept in the app's private storage.
    pub(crate) app_data: app_data::AppData,
    /// The Settings screen's values (kept in `app_data`).
    pub(crate) settings: settings::Settings,
    /// The Library, import picker and Settings screens, and which screen shows.
    pub(crate) lib: library_ui::LibraryUi,
    /// The tools browser (the tool row's All cell) is open.
    tools_open: bool,
    /// The tools browser's tab: a category, or `None` for All.
    tools_tab: Option<Category>,
    /// The tools browser's edit mode: it lists the unpinned tools, and they and the tool row's
    /// pinned cells (which wiggle) drag between the two by long-press ([`tool_row`]).
    pins_editing: bool,
    /// A press on a cell in edit mode (the tool row's or the browser's): waiting to lift, or
    /// lifted and dragged.
    pin_drag: Option<tool_row::PinDrag>,
    /// The browser's list cell whose lifted drag just ended. Rune presses a held cell that
    /// is released without moving far, and that press is not a tap to pin it
    /// ([`tool_row::pin_drag`]).
    pin_press_skip: Option<String>,
    /// The last lifted cell landed in a new place: the row's cells, already showing the new
    /// order, take it at once rather than easing ([`tool_row`]).
    pin_landed: bool,
    /// Where the tool row's scrolling cells are, from the last layout ([`tool_row::RowGeom`]).
    row_geom: Cell<tool_row::RowGeom>,
    /// Undo and redo of the open photo's record.
    history: history::History,
    eyedropper: eyedropper::Eyedropper,
    /// Starting values for active widget drags (relative drag + cancel restore).
    pub(crate) wheel_drag: Option<WheelVal>,
    pub(crate) curve_drag: Option<Curve>,
    pub(crate) canvas_drag: Option<CanvasDrag>,
    /// The Guided Upright panel is open for this instance (Geometry tab): its guides can be
    /// picked and their endpoints dragged; Add guide arms drawing them (`guide_armed`).
    guided_open: Option<InstanceId>,
    /// Add guide is on in the Guided panel: the next drag on the photo (off the guides) draws
    /// one new guide, which turns this off again, as do Add guide pressed again and Back.
    guide_armed: bool,
    /// The guide (index) selected in the Guided panel's list or last touched on the photo;
    /// it is highlighted on the photo.
    guide_selected: Option<usize>,
    /// Clock until which the selected guide flashes after being picked in the list.
    guide_flash_until: f64,
    /// The length of the guide list when `guide_selected` was set: an undo or redo that
    /// changes the list's length clears the selection, which may name another guide now.
    guide_selected_len: usize,
    /// Active Guided Upright guide drawing / endpoint drag.
    guide_drag: Option<GuideDrag>,
    /// Guides added or moved in the Guided panel since its last Done ([`pending_guides`]).
    guides_pending: Option<pending_guides::Pending>,
    /// The dialog asking what to do with them on leaving the Guided panel.
    guides_leave: Option<pending_guides::LeaveDialog>,
    /// The current one-finger gesture was delegated to the photo (pan/hold/double-tap).
    guide_photo_drag: Option<InstanceId>,
    /// Widget keys whose current pointer gesture ever crossed the drag slop. A slider or
    /// range bar then stays a drag even if the pointer returns to where it started, so the
    /// release is not mistaken for a tap.
    pub(crate) drag_moved: HashSet<String>,
    /// The horizontal controls (by key) fingers are dragging, and whether each drag changes
    /// its value or scrolls the panel ([`widgets::axis_move`]).
    pub(crate) axis_lock: HashMap<String, widgets::AxisLock>,
    /// The bottom panel's scroll carried on after such a vertical swipe lifts.
    pub(crate) panel_fling: widgets::PanelFling,
    /// A finger on the bottom panel's header pulling the panel down ([`swipe_panel`]).
    panel_swipe: Option<PanelSwipe>,
    /// How far the bottom panel is scrolled, from its last layout: a horizontal control whose
    /// drag turns vertical, or a finger panning the pins list, scrolls it on from there.
    pub(crate) panel_scroll: std::rc::Rc<Cell<PanelScroll>>,
    /// Slider keys whose preceding tap in the current click run landed on the thumb.
    /// A double-tap resets only when both taps do, so a step that moves the thumb under
    /// the pointer cannot turn the second tap into an unintended reset.
    pub(crate) slider_thumb_tap: HashSet<String>,
    /// Last clean single tap on a matrix3 cell `(cell_key, clock_secs, field)` for
    /// touch-friendly per-cell double-tap reset (tolerates natural finger offset inside the
    /// cell). When no second tap follows within [`DOUBLE_TAP_WINDOW_SECS`], `poll` opens the
    /// value dialog for `field`.
    pub(crate) matrix_last_tap: Option<(String, f64, value_entry::ValueField)>,
    /// Clock time the value dialog opened.
    pub(crate) value_entry_opened: f64,
    /// The number the value dialog is editing, while it is open.
    pub(crate) value_entry: Option<value_entry::ValueField>,
    /// The value dialog's text field.
    pub(crate) value_text: TextEdit,
    /// The rename dialog, while it is open.
    pub(crate) rename: Option<rename::Rename>,
    /// The rename dialog's text field.
    pub(crate) rename_text: TextEdit,
    /// The open tool's instance dropdown (in the panel header) is showing its list.
    pub(crate) instance_menu: bool,
    /// Which wheel a multi-wheel group shows, per tool instance and group path (the path's
    /// dotted form; empty for a tool's top-level params). Missing entries mean the first wheel.
    wheel_selection: HashMap<(InstanceId, String), usize>,
    /// Which curve a multi-curve group shows, per tool instance and group path.
    curve_selection: HashMap<(InstanceId, String), usize>,
    /// Which band a `List<Struct>` colour-band group (e.g. HSL) shows, per instance and path.
    band_selection: HashMap<(InstanceId, String), usize>,
    /// The open tab of each tabbed tool's panel (see [`tabbed`]); missing means the first.
    tabs: HashMap<InstanceId, usize>,
    /// Which instance's overlay the current base preview shows uncropped (see [`crop_view`]);
    /// updated when a full-frame answer lands. On-canvas handles are hidden until it matches
    /// the open panel, so they never draw over a preview of the other shape.
    base_crop_view: Option<CropView>,
    /// The preview record the fit base (`preview`) was rendered from, set where a render
    /// lands; `None` when unknown (the rough crop). [`Self::show_rough_crop`] cuts the
    /// base only while it is current.
    base_rec: Option<EditRecord>,
    /// Last full-frame fit preview request `(preview_record, crop_view, binned, quality)` dispatched,
    /// used to skip redundant GPU renders when an edit (e.g. crop box drag while uncropped)
    /// produces the exact same `preview_record()`.
    last_preview_render: Option<LastPreviewRender>,
    /// The same for the last zoomed edit that went straight to tiles (`render_inner`). It
    /// only spares the Interactive steps of a drag that leaves the preview unchanged (a crop
    /// handle drag in the zoomed crop view): the edit still bumps `edit_rev`, so the release
    /// re-renders the visible tiles at Final as any edit does.
    last_tile_render: Option<LastTileRender>,
    /// Cached input [`Ctx`] for the open tool, keyed by `(open_gen, id, is_pending, prefix_sig)`
    /// where `prefix_sig` covers `source`, `raw`, and every stack entry strictly before `id`.
    /// Eliminates redundant `Engine::plan_for` calls on the UI thread during geometry drags.
    cached_tool_ctx: RefCell<Option<CachedToolCtx>>,
    /// Vignette Correction's status line for the open photo, keyed by the source and the
    /// edit revision it was worked out for, so the lens profile lookup does not run every
    /// frame.
    vignette_source: RefCell<Option<(prism_core::edit::SourceRef, u64, String)>>,
    /// Whether the open photo carries distortion and chromatic aberration data
    /// (`[distortion, chromatic aberration]`), for the RAW panel's switches; worked out once
    /// per source.
    lens_warp_available: RefCell<Option<(prism_core::edit::SourceRef, [bool; 2])>>,
    /// Last [`tool_prefix_sig`], reused while the record is unchanged (`edit_rev`): `poll`
    /// and `view` ask for it on every frame a curve or canvas tool is open.
    prefix_sig_cache: RefCell<Option<CachedPrefixSig>>,
    /// The instance the last preview request showed uncropped (see [`crop_view`]); `poll`
    /// re-renders when the panel's crop view changes.
    shown_crop_view: Option<CropView>,
    /// The crop box the crop view was last framed on `(instance, box as fractions of the
    /// uncropped photo, stage size)`: [`crop_frame::keep_framed`] re-frames when it differs.
    crop_framed: Option<(InstanceId, [f32; 4], [f32; 2])>,
    /// Zoomed in the crop view, the sharp tiles wait until the user is done: set to infinity
    /// while a crop gesture runs ([`State::hold_crop_tiles`]) and to a clock time
    /// [`CROP_SETTLE_SECS`] after it ends or after any crop-view edit. While set, tiles
    /// render a pyramid level coarser ([`State::schedule_tiles`]); once the time passes
    /// with no gesture running, `poll` clears it and the usual zoom refresh renders the
    /// sharp tiles. A new touch sets it back to infinity and cancels tile work in flight.
    crop_settle: Option<f64>,
    /// The photo of the export requested and not yet taken by `poll` (`exported.is_pending()`
    /// turns false as soon as the answer is ready, before `poll` sees it).
    export_source: Option<SourceId>,
    /// The photo of `export_source` was closed ([`State::close_photo`]) while it rendered: the
    /// export still lands as if the photo were open, and then the engine's pixels are freed.
    closed_export: bool,
    /// The open photo's original, for exports ([`Opened::original`]).
    original: Option<Arc<nd_export::Original>>,
    /// The open photo's file content key ([`Opened::key`]).
    pub(crate) open_key: Option<SourceId>,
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
    /// The window's height in points from the last layout (0 before the first), which caps
    /// the panel's height ([`panel_height`]).
    window_h: Cell<f32>,
}

impl State {
    fn new() -> Self {
        // Tests keep everything in memory; they load a temporary folder when they need one.
        let media = if cfg!(test) {
            media::for_tests()
        } else {
            media::platform()
        };
        let dir = if cfg!(test) {
            None
        } else {
            app_data::default_dir(media.as_ref())
        };
        Self::with_media(app_data::AppData::load(dir.as_deref()), media)
    }

    /// A fresh state over the app's stored data (its settings read from it), without the
    /// phone's photos (tests).
    #[cfg(test)]
    fn with_data(app_data: app_data::AppData) -> Self {
        Self::with_media(app_data, media::for_tests())
    }

    /// A fresh state over the app's stored data (its settings read from it) and the phone's
    /// photos.
    fn with_media(app_data: app_data::AppData, media: Arc<dyn media::Media>) -> Self {
        let mut icons = HashMap::new();
        for (name, svg) in UI_ICONS {
            if let Some(p) = svg_pixels(svg) {
                icons.insert(format!("ui:{name}"), p);
            }
        }
        let no_storage = !cfg!(test) && app_data.dir().is_none();
        let mut s = Self {
            settings: app_data.settings(),
            lib: library_ui::LibraryUi::new(app_data.dir(), media),
            engine: None,
            startup: Latest::default(),
            opened: Latest::default(),
            rendered: Latest::default(),
            proxy_upgrade: Latest::default(),
            embedded_slot: Arc::new(Mutex::new(None)),
            waker: None,
            embedded_open_gen: 0,
            open_stage: OpenStage::None,
            needs_full_proxy: false,
            last_fit_final_ms: 0,
            last_zoom_final_ms: 0,
            applied_preview_tag: (0, Quality::Quick),
            last_committed_tile: (0, 0, 0),
            #[cfg(test)]
            hold_stage3: false,
            #[cfg(test)]
            applied_fit_log: Vec::new(),
            #[cfg(test)]
            applied_tile_log: Vec::new(),
            #[cfg(test)]
            open_stage_log: Vec::new(),
            settle: Latest::default().debounce(Duration::from_millis(SETTLE_MS)),
            slow_render: Latest::default().debounce(Duration::from_millis(SLOW_RENDER_MS)),
            open_in_flight: false,
            render_in_flight: None,
            show_render_indicator: false,
            original_rendered: Latest::default(),
            original_gen: Arc::new(AtomicU64::new(0)),
            original_in_flight: None,
            original_fit: None,
            original_raw: None,
            original_without: None,
            hold_armed: false,
            holding_original: false,
            clock: 0.0,
            photo_last_tap: None,
            pending_chrome_toggle: None,
            chrome_hidden: false,
            photo_adjust: photo_adjust::PhotoAdjust::default(),
            double_tap_drag: None,
            zoom_anim: None,
            chrome_h_target: 0.0,
            snap_panel_bottom: false,
            stage_anim: None,
            curve_hist_req: Latest::default(),
            curve_hist_in_flight: None,
            curve_hist_failed: None,
            #[cfg(test)]
            curve_hist_requests: 0,
            curve_histograms: HashMap::new(),
            #[cfg(test)]
            curve_hist_renders: 0,
            exported: Latest::default(),
            export_panel: None,
            export_name: TextEdit::default(),
            export_edge: None,
            rec: None,
            name: String::new(),
            preview: Pixels::new(),
            has_preview: false,
            zoom: ZoomView::default(),
            zoom_baked: Cell::new((1.0, [0.0, 0.0])),
            zoom_live_scale: Live::new(1.0),
            zoom_live_offset: Live::new([0.0, 0.0]),
            handle_live_scale: Live::new(1.0),
            overlay_live_rect: Live::new([0.0; 4]),
            overlay_stage: Cell::new([0.0; 2]),
            zoom_gesture_active: false,
            tile_cache: tiles::TileCache::default(),
            tile_worker: tiles::TileWorker::default(),
            frame_px: (0, 0),
            base_frame_px: (0, 0),
            edit_rev: 0,
            fit_preview_rev: 0,
            rows_cache: Cell::new(None),
            toast: None,
            toast_seq: 0,
            selected: None,
            pending: None,
            show_stack: false,
            stack_drag: None,
            masks: masks::Masks::default(),
            raw_open: false,
            lens_profiles_open: false,
            app_data,
            tools_open: false,
            tools_tab: None,
            pins_editing: false,
            pin_drag: None,
            pin_press_skip: None,
            pin_landed: false,
            row_geom: Cell::new(tool_row::RowGeom::default()),
            history: history::History::default(),
            eyedropper: eyedropper::Eyedropper::default(),
            wheel_drag: None,
            curve_drag: None,
            canvas_drag: None,
            guided_open: None,
            guide_armed: false,
            guide_selected: None,
            guide_flash_until: 0.0,
            guide_selected_len: 0,
            guide_drag: None,
            guides_pending: None,
            guides_leave: None,
            guide_photo_drag: None,
            drag_moved: HashSet::new(),
            axis_lock: HashMap::new(),
            panel_fling: widgets::PanelFling::default(),
            panel_swipe: None,
            panel_scroll: std::rc::Rc::new(Cell::new(PanelScroll::default())),
            slider_thumb_tap: HashSet::new(),
            matrix_last_tap: None,
            value_entry_opened: 0.0,
            value_entry: None,
            value_text: TextEdit::default(),
            rename: None,
            rename_text: TextEdit::default(),
            instance_menu: false,
            wheel_selection: HashMap::new(),
            curve_selection: HashMap::new(),
            band_selection: HashMap::new(),
            tabs: HashMap::new(),
            base_crop_view: None,
            base_rec: None,
            last_preview_render: None,
            last_tile_render: None,
            cached_tool_ctx: RefCell::new(None),
            vignette_source: RefCell::new(None),
            lens_warp_available: RefCell::new(None),
            prefix_sig_cache: RefCell::new(None),
            shown_crop_view: None,
            crop_framed: None,
            crop_settle: None,
            export_source: None,
            closed_export: false,
            original: None,
            open_key: None,
            generation: Arc::new(AtomicU64::new(0)),
            open_gen: Arc::new(AtomicU64::new(0)),
            engine_epoch: 0,
            render_lock: Arc::new(Mutex::new(())),
            icons,
            window_h: Cell::new(0.0),
        };
        if no_storage {
            s.show_toast(
                "Can't find the app's storage: photos, edits and settings won't be kept",
                ToastKind::Error,
            );
        } else if let Some(w) = s.lib.library.take_warning() {
            s.show_toast(w, ToastKind::Error);
        }
        s
    }

    fn clear_drags(&mut self) {
        self.wheel_drag = None;
        self.curve_drag = None;
        self.canvas_drag = None;
        self.guided_open = None;
        self.guide_armed = false;
        self.guide_selected = None;
        self.guide_flash_until = 0.0;
        self.guide_drag = None;
        self.guide_photo_drag = None;
        self.drag_moved.clear();
        self.axis_lock.clear();
        self.panel_fling.stop();
        self.slider_thumb_tap.clear();
        self.matrix_last_tap = None;
        self.photo_adjust.clear();
    }

    /// Imports the lens profile file `name` (lensfun XML) and applies it. Not an edit.
    pub(crate) fn add_lens_profile(&mut self, name: &str, bytes: &[u8]) {
        match self.app_data.add_lens_profile(name, bytes) {
            Ok(name) => {
                self.lens_profiles_changed();
                self.show_toast(format!("Imported lens profile {name}"), ToastKind::Info);
            }
            Err(e) => self.show_toast(
                format!("{name} is not a usable lens profile: {e}"),
                ToastKind::Error,
            ),
        }
    }

    /// Deletes the imported lens profile file `name`. Not an edit.
    pub(crate) fn remove_lens_profile(&mut self, name: &str) {
        match self.app_data.remove_lens_profile(name) {
            Ok(()) => self.lens_profiles_changed(),
            Err(e) => self.show_toast(format!("{name}: {e}"), ToastKind::Error),
        }
    }

    /// Hands the imported lens profiles to the engine and shows the photo with them: the
    /// same record now renders differently, like an edit that takes no undo step.
    fn lens_profiles_changed(&mut self) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        self.app_data.apply_lens_profiles(&eng);
        self.vignette_source.replace(None);
        self.lens_warp_available.replace(None);
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.clear_original_busy();
        self.original_fit = None;
        self.original_raw = None;
        self.original_without = None;
        self.last_preview_render = None;
        self.curve_hist_failed = None;
        self.curve_histograms.clear();
        if self.rec.is_some() {
            self.edit_rev += 1;
            self.render(Quality::Final);
        }
    }

    fn show_toast(&mut self, msg: impl Into<String>, kind: ToastKind) {
        self.toast_seq += 1;
        self.toast = Some(Toast {
            message: msg.into(),
            kind,
            expires_at: None,
            seq: self.toast_seq,
        });
    }

    /// Cached upstream histogram for curve tool instance `id`, if available for the active photo.
    pub(crate) fn curve_histogram_for(&self, id: InstanceId) -> Option<&widgets::CurveHistogram> {
        let is_pending = self.pending.as_ref().is_some_and(|p| p.id == id);
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        self.curve_histograms
            .get(&(id, is_pending))
            .filter(|c| c.open_gen == open_gen)
            .map(|c| &c.hist)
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
        if let Some(entry) = self.curve_histograms.remove(&(id, true)) {
            self.curve_histograms.insert((id, false), entry);
        }
    }

    /// Lets the open tool's panel show: no other panel is open over or under it.
    fn close_other_panels(&mut self) {
        self.show_stack = false;
        self.raw_open = false;
        masks::close_panels_of_mode(self);
        self.tools_open = false;
        tool_row::end_pins_editing(self);
    }

    /// Where `id` will be inserted if it is the pending instance.
    pub(crate) fn pending_place(&self, id: InstanceId) -> Option<Place> {
        self.pending
            .as_ref()
            .filter(|p| p.id == id)
            .map(|_| place(self))
    }

    fn clear_pending(&mut self) {
        if let Some(inst) = self.pending.take() {
            self.wheel_selection.retain(|(id, _), _| *id != inst.id);
            self.curve_selection.retain(|(id, _), _| *id != inst.id);
            self.band_selection.retain(|(id, _), _| *id != inst.id);
            self.curve_histograms.remove(&(inst.id, true));
            self.tabs.remove(&inst.id);
            self.clear_drags();
        }
    }

    pub(crate) fn clear_photo_tap(&mut self) {
        self.photo_last_tap = None;
        self.pending_chrome_toggle = None;
        self.double_tap_drag = None;
        self.zoom_anim = None;
    }

    fn set_open_stage(&mut self, stage: OpenStage) {
        if self.open_stage != stage {
            self.open_stage = stage;
            #[cfg(test)]
            if stage != OpenStage::None {
                self.open_stage_log.push(stage);
            }
        }
    }

    fn reset_view_state(&mut self) {
        value_entry::close(self);
        self.photo_adjust.reset();
        rename::close(self);
        self.masks.reset();
        self.history = history::History::default();
        eyedropper::disarm(self);
        eyedropper::drop_answers(self);
        self.instance_menu = false;
        self.set_selected(None);
        self.clear_pending();
        self.close_other_panels();
        self.stack_drag = None;
        self.clear_drags();
        self.guides_pending = None;
        self.guides_leave = None;
        self.clear_photo_tap();
        self.zoom.reset();
        self.zoom_gesture_active = false;
        self.zoom_baked.set((1.0, [0.0, 0.0]));
        self.set_live_scale(1.0);
        self.zoom_live_offset.set([0.0, 0.0]);
        self.tile_cache.clear();
        self.tile_worker.cancel();
        self.proxy_upgrade.cancel();
        self.embedded_open_gen = 0;
        self.open_stage = OpenStage::None;
        self.needs_full_proxy = false;
        self.last_fit_final_ms = 0;
        self.last_zoom_final_ms = 0;
        self.applied_preview_tag = (0, Quality::Quick);
        self.last_committed_tile = (0, 0, 0);
        self.original_fit = None;
        self.hold_armed = false;
        self.holding_original = false;
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.original_in_flight = None;
        self.render_in_flight = None;
        self.show_render_indicator = false;
        self.slow_render.cancel();
        self.frame_px = (0, 0);
        self.base_frame_px = (0, 0);
        self.fit_preview_rev = 0;
        self.chrome_h_target = 0.0;
        self.chrome_hidden = false;
        self.stage_anim = None;
        self.curve_hist_req.cancel();
        self.curve_hist_in_flight = None;
        self.curve_hist_failed = None;
        self.curve_histograms.clear();
        self.tabs.clear();
        self.wheel_selection.clear();
        self.curve_selection.clear();
        self.band_selection.clear();
        self.base_crop_view = None;
        self.base_rec = None;
        self.last_preview_render = None;
        self.last_tile_render = None;
        self.crop_framed = None;
        self.crop_settle = None;
        self.cached_tool_ctx.replace(None);
        self.shown_crop_view = None;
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

    /// The input [`Ctx`] of instance `id` (committed or pending), from the UI-thread cache.
    pub(crate) fn instance_ctx(&self, id: InstanceId) -> Option<Ctx> {
        let (eng, rec) = (self.engine.as_ref()?, self.rec.as_ref()?);
        let inst = self.find_instance(id)?;
        self.tool_ctx_cached(eng, rec, inst, self.pending_place(id))
    }

    /// Instance `id`'s params as its panel shows them. White Balance in As Shot shows the
    /// photo's as-shot Temp and Tint, which it does not store ([`white_balance::shown`]);
    /// everything else shows its stored values.
    pub(crate) fn shown_params(&self, id: InstanceId) -> Option<Cow<'_, Params>> {
        let inst = self.find_instance(id)?;
        if !white_balance::is_white_balance(&inst.tool) {
            return Some(Cow::Borrowed(&inst.params));
        }
        let def = self.engine.as_ref()?.registry().tool(&inst.tool)?;
        Some(match self.instance_ctx(id) {
            Some(ctx) => Cow::Owned(white_balance::shown(def, &inst.params, &ctx)),
            None => Cow::Borrowed(&inst.params),
        })
    }

    /// Whether `preview` is the fit base for the current output frame and crop view. While
    /// this is false, a zoomed ROI would be derived from the wrong shape or content, so
    /// `render_inner` renders the full fit first.
    fn base_is_current(&self, next_crop_view: Option<CropView>) -> bool {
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

    /// Work the user waits on without a render behind it: an open or an export.
    fn waiting_on_open_or_export(&self) -> bool {
        self.open_in_flight || self.exported.is_pending()
    }

    fn any_render_in_flight(&self) -> bool {
        self.render_in_flight.is_some()
            || (self.holding_original && self.original_in_flight.is_some())
            || self
                .tile_worker
                .has_visible_pending_for(tiles::TileNamespace::Edited)
            || (self.holding_original
                && self
                    .tile_worker
                    .has_visible_pending_for(tiles::TileNamespace::Original))
    }

    /// Viewport used for tile scheduling, commit checks, and LRU protection: while a zoom-in
    /// animation is running, targets the destination view so tiles land as the animation ends
    /// without requesting intermediate animation frames.
    fn effective_tile_zoom(&self) -> ZoomView {
        if let Some(anim) = self.zoom_anim
            && !anim.to_fit
        {
            self.zoom.with_zoom_pan(anim.to_zoom, anim.to_pan)
        } else {
            self.zoom.clone()
        }
    }

    /// Visible pyramid tile slots at `level` for `(ns, crop_view, frame_px)` under the active
    /// (or animating-to) zoom view.
    fn visible_tile_list(
        &self,
        ns: tiles::TileNamespace,
        crop_view: Option<CropView>,
        frame_px: (u32, u32),
        level: u8,
    ) -> Vec<tiles::TileSlot> {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.0 == 0 || frame_px.1 == 0 {
            return Vec::new();
        }
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = frame_px.0 as f32 / frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        let mut out = Vec::with_capacity(((tx1 - tx0 + 1) * (ty1 - ty0 + 1)) as usize);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.push(tiles::TileSlot {
                    ns,
                    crop_view,
                    frame_px,
                    level,
                    tx,
                    ty,
                });
            }
        }
        out
    }

    /// Currently visible pyramid tile slots at the active zoom level (used to protect
    /// on-screen tiles from LRU eviction). When `ns == Original`, visible `Edited` tiles are
    /// protected too so hold release always swaps straight back with zero re-render.
    fn visible_tile_slots(&self, ns: tiles::TileNamespace) -> HashSet<tiles::TileSlot> {
        let mut out = HashSet::new();
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return out;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                out.insert(tiles::TileSlot {
                    ns,
                    crop_view: self.base_crop_view,
                    frame_px: self.base_frame_px,
                    level,
                    tx,
                    ty,
                });
                if ns == tiles::TileNamespace::Original {
                    out.insert(tiles::TileSlot {
                        ns: tiles::TileNamespace::Edited,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level,
                        tx,
                        ty,
                    });
                }
            }
        }
        // Protect the next-coarser pyramid level while zoomed so quick progressive passes
        // are not evicted before the target level lands.
        if ns == tiles::TileNamespace::Edited && level > 0 {
            let coarse = level - 1;
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, uv);
            for ty in cy0..=cy1 {
                for tx in cx0..=cx1 {
                    out.insert(tiles::TileSlot {
                        ns,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level: coarse,
                        tx,
                        ty,
                    });
                }
            }
        }
        out
    }

    /// True when every visible tile at the current (or target) zoom level is already committed for `edit_rev`.
    fn visible_tiles_fresh(&self, ns: tiles::TileNamespace) -> bool {
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return true;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = z.visible_uv(aspect);
        let level = pyramid.target_level(z.displayed_width_px(aspect));
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, uv);
        for ty in ty0..=ty1 {
            for tx in tx0..=tx1 {
                let slot = tiles::TileSlot {
                    ns,
                    crop_view: self.base_crop_view,
                    frame_px: self.base_frame_px,
                    level,
                    tx,
                    ty,
                };
                if !self.tile_cache.has_fresh(&slot, self.edit_rev) {
                    return false;
                }
            }
        }
        true
    }

    /// Finds the best complete uniform visible `Edited` level in `0..=target_level` whose
    /// visible tiles all exist and share one `edit_rev >= self.fit_preview_rev`. Maximizes
    /// `(edit_rev, level)` so a fresher coarser pass atomically replaces an older target
    /// level, and the fresher target level then atomically replaces the coarser pass.
    fn best_uniform_edited_level(
        &self,
        pyramid: &tiles::Pyramid,
        visible_uv: [f32; 4],
        target_level: u8,
    ) -> Option<(u8, u64)> {
        let mut best: Option<(u64, u8)> = None;
        for lvl in 0..=target_level {
            let (lx0, lx1, ly0, ly1) = pyramid.visible_tile_range(lvl, visible_uv);
            let mut common: Option<u64> = None;
            let mut uniform = true;
            'check: for ty in ly0..=ly1 {
                for tx in lx0..=lx1 {
                    let slot = tiles::TileSlot {
                        ns: tiles::TileNamespace::Edited,
                        crop_view: self.base_crop_view,
                        frame_px: self.base_frame_px,
                        level: lvl,
                        tx,
                        ty,
                    };
                    let Some(tile) = self.tile_cache.get(&slot) else {
                        uniform = false;
                        break 'check;
                    };
                    if tile.edit_rev < self.fit_preview_rev || tile.pixels.size() == (0, 0) {
                        uniform = false;
                        break 'check;
                    }
                    match common {
                        None => common = Some(tile.edit_rev),
                        Some(r) if r == tile.edit_rev => {}
                        Some(_) => {
                            uniform = false;
                            break 'check;
                        }
                    }
                }
            }
            if uniform
                && let Some(rev) = common
                && best.is_none_or(|b| (rev, lvl) > b)
            {
                best = Some((rev, lvl));
            }
        }
        best.map(|(rev, lvl)| (lvl, rev))
    }

    /// If any pyramid level `0..=target_level` in `Edited` has a complete uniform visible set
    /// with `edit_rev >= fit_preview_rev`, returns that highest displayed revision.
    fn displayed_edited_tile_rev(&self) -> Option<u64> {
        if !self.zoom.is_zoomed() || self.base_frame_px.0 == 0 || self.base_frame_px.1 == 0 {
            return None;
        }
        let pyramid = tiles::Pyramid::new(self.base_frame_px);
        let aspect = self.base_frame_px.0 as f32 / self.base_frame_px.1.max(1) as f32;
        let uv = self.zoom.visible_uv(aspect);
        let level = pyramid.target_level(self.zoom.displayed_width_px(aspect));
        self.best_uniform_edited_level(&pyramid, uv, level)
            .map(|(_, rev)| rev)
    }

    /// Queues missing pyramid tiles for the current zoomed viewport:
    /// - When the last zoomed render was slow (> 100 ms) and `target_level > 0`, first queues
    ///   one batched visible ROI at `target_level - 1` (quick coarser pass) before the target
    ///   level, for both `Final` and `Interactive` zoomed updates.
    /// - The entire missing visible tile-aligned region renders in ONE single-ROI engine call
    ///   and slices into 256 px tiles on the CPU so the visible set arrives together in one go.
    /// - On `Edited + Final`, the 1-tile margin ring around the viewport is batched into at
    ///   most 4 side strips (top, bottom, left, right) so panning reveals ready tiles.
    fn schedule_tiles(&mut self, ns: tiles::TileNamespace, quality: Quality) {
        let (Some(eng), Some(base_rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let frame_px = self.base_frame_px;
        let z = self.effective_tile_zoom();
        if !z.is_zoomed() || frame_px.0 == 0 || frame_px.1 == 0 {
            return;
        }
        let rec = match ns {
            tiles::TileNamespace::Edited => Arc::new(base_rec),
            tiles::TileNamespace::Original => Arc::new(match self.hold_without() {
                Some((mask, _)) => without_mask(base_rec, mask),
                None => original_zoomed_record(&eng, &base_rec),
            }),
        };
        let crop_view = self.base_crop_view;
        let pyramid = tiles::Pyramid::new(frame_px);
        let aspect = frame_px.0 as f32 / frame_px.1.max(1) as f32;
        let visible_uv = z.visible_uv(aspect);
        let target = pyramid.target_level(z.displayed_width_px(aspect));
        // A crop view the user is still working in gets the level below as a coarse pass
        // (so it neither sets off the gesture-end fallback nor stands in for the sharp
        // render's timing) and no margin ring: the sharp tiles follow once it settles.
        let unsettled = ns == tiles::TileNamespace::Edited && self.crop_unsettled();
        let level = if unsettled {
            target.saturating_sub(1)
        } else {
            target
        };
        let (gx, gy) = pyramid.grid_dims(level);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let generation = self.generation.load(Ordering::SeqCst);
        let edit_rev = self.edit_rev;
        let needs_full_proxy = self.needs_full_proxy;

        let make_batch = |lvl: u8,
                          bx0: u32,
                          bx1: u32,
                          by0: u32,
                          by1: u32,
                          is_visible: bool,
                          is_coarse_pass: bool,
                          q: Quality| {
            let scale = pyramid.level_scale(lvl);
            let proxy_scale = pyramid.proxy_scale_for(lvl);
            tiles::TileBatchJob {
                eng: eng.clone(),
                ns,
                edit_rev,
                generation,
                crop_view,
                frame_px,
                level: lvl,
                tx0: bx0,
                tx1: bx1,
                ty0: by0,
                ty1: by1,
                scale,
                proxy_scale,
                binned: lvl == 0 && needs_full_proxy,
                rec: rec.clone(),
                open_gen,
                is_visible,
                is_coarse_pass,
                quality: q,
            }
        };

        let mut jobs = Vec::new();

        // Find tight tile-aligned bounding box of missing tiles at `lvl` -> 1 ROI.
        let mut missing_bounds =
            |lvl: u8, rx0: u32, rx1: u32, ry0: u32, ry1: u32| -> Option<(u32, u32, u32, u32)> {
                let mut bx0 = u32::MAX;
                let mut bx1 = 0u32;
                let mut by0 = u32::MAX;
                let mut by1 = 0u32;
                for ty in ry0..=ry1 {
                    for tx in rx0..=rx1 {
                        let slot = tiles::TileSlot {
                            ns,
                            crop_view,
                            frame_px,
                            level: lvl,
                            tx,
                            ty,
                        };
                        if self.tile_cache.has_fresh(&slot, edit_rev) {
                            self.tile_cache.touch(&slot);
                            continue;
                        }
                        if self.tile_cache.has_staged_or_committed(&slot, edit_rev) {
                            continue;
                        }
                        bx0 = bx0.min(tx);
                        bx1 = bx1.max(tx);
                        by0 = by0.min(ty);
                        by1 = by1.max(ty);
                    }
                }
                (bx0 <= bx1 && by0 <= by1).then_some((bx0, bx1, by0, by1))
            };

        let target_missing = missing_bounds(level, tx0, tx1, ty0, ty1);

        // 0. Adaptive quick coarser pass when the last zoomed render was slow (> 100 ms):
        //    re-render the visible area at `level - 1` first, then `level`.
        if ns == tiles::TileNamespace::Edited
            && !unsettled
            && level > 0
            && self.last_zoom_final_ms > PROGRESSIVE_THRESHOLD_MS
            && target_missing.is_some()
        {
            let coarse = level - 1;
            let (cx0, cx1, cy0, cy1) = pyramid.visible_tile_range(coarse, visible_uv);
            if let Some((cvx0, cvx1, cvy0, cvy1)) = missing_bounds(coarse, cx0, cx1, cy0, cy1) {
                jobs.push(make_batch(
                    coarse,
                    cvx0,
                    cvx1,
                    cvy0,
                    cvy1,
                    true,
                    true,
                    Quality::Quick,
                ));
            }
        }

        // 1. Visible region at target level.
        if let Some((vx0, vx1, vy0, vy1)) = target_missing {
            jobs.push(make_batch(level, vx0, vx1, vy0, vy1, true, unsettled, quality));
        }

        // 2. Margin ring (1 tile around visible) on `Edited + Final`: batched per ring side.
        if ns == tiles::TileNamespace::Edited && quality == Quality::Final && !unsettled {
            let mx0 = tx0.saturating_sub(1);
            let mx1 = tx1.saturating_add(1).min(gx - 1);
            if ty0 > 0
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, mx0, mx1, ty0 - 1, ty0 - 1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if ty1 + 1 < gy
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, mx0, mx1, ty1 + 1, ty1 + 1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if tx0 > 0
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, tx0 - 1, tx0 - 1, ty0, ty1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
            if tx1 + 1 < gx
                && let Some((bx0, bx1, by0, by1)) =
                    missing_bounds(level, tx1 + 1, tx1 + 1, ty0, ty1)
            {
                jobs.push(make_batch(level, bx0, bx1, by0, by1, false, false, quality));
            }
        }

        self.tile_worker
            .set_jobs(jobs, self.render_lock.clone(), self.open_gen.clone());
        if (ns == tiles::TileNamespace::Edited || self.holding_original)
            && self.tile_worker.has_visible_pending_for(ns)
        {
            let tag = self.generation.load(Ordering::SeqCst);
            self.note_render_started(tag);
        } else {
            self.sync_render_indicator();
        }
    }

    /// Quietly refreshes the fit preview in the background after a zoomed `Final` edit's visible
    /// tiles have committed, so the fit layer underneath stays at the same `edit_rev` as the tiles
    /// (preventing stale-rev exposure on far pans or unzooms) without cancelling margin tiles.
    fn refresh_fit_in_background(&mut self) {
        let next_crop_view = self.base_crop_view;
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let edit_rev = self.edit_rev;
        let binned = self.needs_full_proxy;
        self.request_fit_render(
            generation,
            Quality::Final,
            next_crop_view,
            edit_rev,
            binned,
            false,
        );
    }

    /// Submits one fit preview render on `self.rendered` for `(generation, quality)`.
    fn request_fit_render(
        &mut self,
        generation: u64,
        quality: Quality,
        next_crop_view: Option<CropView>,
        edit_rev: u64,
        binned: bool,
        track_slow: bool,
    ) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let (lock, gens) = (self.render_lock.clone(), self.generation.clone());
        self.render_in_flight = Some(generation);
        if track_slow {
            self.note_render_started(generation);
        }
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
                    render_preview_with(
                        &eng,
                        &rec,
                        generation,
                        quality,
                        next_crop_view,
                        edit_rev,
                        binned,
                    )
                },
                |e| e,
            )
        });
    }

    /// Stage 3: builds the full-quality 1600 px preview proxy in the background after Stage 2
    /// has put an editable binned preview on screen.
    fn schedule_full_proxy_upgrade(&mut self) {
        #[cfg(test)]
        if self.hold_stage3 {
            return;
        }
        if !self.needs_full_proxy || self.proxy_upgrade.is_pending() {
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let edit_rev = self.edit_rev;
        let next_crop_view = self.base_crop_view;
        let (lock, open_gens) = (self.render_lock.clone(), self.open_gen.clone());
        self.proxy_upgrade.request((), move |_| {
            guard(
                move || {
                    if open_gens.load(Ordering::SeqCst) != open_gen {
                        return Ok(ProxyUpgradeOut {
                            open_gen,
                            edit_rev,
                            crop_view: next_crop_view,
                            preview: PreviewOut::skip(0, Quality::Final),
                        });
                    }
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if open_gens.load(Ordering::SeqCst) != open_gen {
                        return Ok(ProxyUpgradeOut {
                            open_gen,
                            edit_rev,
                            crop_view: next_crop_view,
                            preview: PreviewOut::skip(0, Quality::Final),
                        });
                    }
                    let preview = render_preview_with(
                        &eng,
                        &rec,
                        0,
                        Quality::Final,
                        next_crop_view,
                        edit_rev,
                        false,
                    )?;
                    Ok(ProxyUpgradeOut {
                        open_gen,
                        edit_rev,
                        crop_view: next_crop_view,
                        preview,
                    })
                },
                |e| e,
            )
        });
    }

    fn note_render_started(&mut self, tag: u64) {
        if !self.show_render_indicator && !self.slow_render.is_pending() {
            self.slow_render.request(tag, |g| g);
        }
    }

    fn sync_render_indicator(&mut self) {
        if !self.any_render_in_flight() {
            self.show_render_indicator = false;
            self.slow_render.cancel();
        }
    }

    fn clear_render_busy(&mut self) {
        self.render_in_flight = None;
        self.sync_render_indicator();
    }

    fn clear_original_busy(&mut self) {
        self.original_in_flight = None;
        self.sync_render_indicator();
    }

    /// Re-renders the preview (full frame at fit, or visible ROI while zoomed) on a worker
    /// thread. Pixels are applied in `poll` only when the answer is still the newest.
    fn render(&mut self, quality: Quality) {
        self.render_inner(quality, true, true);
    }

    /// Renders the full fit frame even while zoomed. Used when the frame or the crop view
    /// changed: the base pixels must match the new view before a fresh ROI is derived.
    fn render_fit(&mut self, quality: Quality) {
        self.render_inner(quality, false, true);
    }

    /// Shows a committed crop at once: when the preview's fit base shows instance `id`
    /// uncropped (its crop view) as the record is now, replaces it with the part inside
    /// `id`'s crop box, scaled to fit, until the real render lands. The caller returns the
    /// view to fit first. Only when that is what the render will show: the base is current
    /// (an edit in a zoomed crop view renders tiles, not the base), `id` is in the photo's
    /// own stack, nothing enabled above it is a mask or depends on the frame
    /// ([`frame_sensitive`]), and the cropped frame's size is the box's share of the
    /// uncropped one. Returns whether it did.
    fn show_rough_crop(&mut self, id: InstanceId) -> bool {
        if self.base_crop_view != Some(CropView::Crop(id))
            || !self.has_preview
            || self.base_rec.is_none()
            || self.base_rec != self.view_record(Some(CropView::Crop(id)))
        {
            return false;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.as_ref()) else {
            return false;
        };
        let Some(at) = rec
            .stack
            .iter()
            .position(|e| matches!(e, StackEntry::Tool(i) if i.id == id))
        else {
            return false;
        };
        let above_changes_crop = rec.stack[at + 1..].iter().any(|e| match e {
            StackEntry::Masked(m) => m.enabled,
            StackEntry::Tool(i) => {
                i.enabled && eng.registry().tool(&i.tool).is_none_or(frame_sensitive)
            }
        });
        if above_changes_crop {
            return false;
        }
        let Some(inst) = rec.find(id) else {
            return false;
        };
        let Some(bounds) = eng
            .registry()
            .tool(&inst.tool)
            .and_then(|d| d.callbacks.bounds.clone())
        else {
            return false;
        };
        let (Ok(ctx), Ok(frame)) = (
            eng.tool_ctx(rec, id),
            eng.render_size(rec, RenderRequest::full(1.0)),
        ) else {
            return false;
        };
        let pre = prism_tools::geometry_pre_crop_frame(&inst.params, ctx.frame);
        let crop = bounds(&inst.params, &ctx, ctx.frame);
        let base = self.base_frame_px;
        let share = [crop.width() / pre[0], crop.height() / pre[1]];
        let matches = |share: f32, base: u32, now: u32| {
            (share * base as f32 - now as f32).abs() <= 2.0 + now as f32 * 0.01
        };
        if !(pre[0] > 0.0 && pre[1] > 0.0)
            || !matches(share[0], base.0, frame.w)
            || !matches(share[1], base.1, frame.h)
        {
            return false;
        }
        let cropped = self.preview.with_rgba(|w, h, rgba| {
            let px = |v: f32, size: u32| ((v * size as f32).round() as u32).min(size);
            let (x0, x1) = (px(crop.min.x / pre[0], w), px(crop.max.x / pre[0], w));
            let (y0, y1) = (px(crop.min.y / pre[1], h), px(crop.max.y / pre[1], h));
            let (cw, ch) = (x1.saturating_sub(x0), y1.saturating_sub(y0));
            let mut out = Vec::with_capacity(cw as usize * ch as usize * 4);
            for y in y0..y1 {
                let row = (y as usize * w as usize + x0 as usize) * 4;
                out.extend_from_slice(&rgba[row..row + cw as usize * 4]);
            }
            (cw, ch, out)
        });
        let Some((cw, ch, out)) = cropped.filter(|(cw, ch, _)| *cw > 0 && *ch > 0) else {
            return false;
        };
        self.preview.set(cw, ch, out);
        self.frame_px = (frame.w, frame.h);
        self.base_frame_px = self.frame_px;
        self.base_crop_view = None;
        self.base_rec = None;
        true
    }

    /// `progressive` allows the quick first pass on slow photos; off when the preview
    /// already shows a rough version of the result ([`Self::show_rough_crop`]), which a
    /// 400 px pass would only blur.
    fn render_inner(&mut self, quality: Quality, allow_zoom: bool, progressive: bool) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.preview_record()) else {
            return;
        };
        let next_crop_view = crop_view(self);
        self.shown_crop_view = next_crop_view;
        let binned = self.needs_full_proxy;
        // Dedup BEFORE bumping the generation or cancelling `settle`: the previous render
        // may still be in flight. Returning early here leaves it running so it lands,
        // whereas bumping first would silently abort it and leave the photo stale.
        // Skip redundant GPU renders when an edit does not change what the preview draws
        // (e.g. dragging the crop box on Crop & Rotate while Constrain scale does not change).
        let current_gen = self.generation.load(Ordering::SeqCst);
        if allow_zoom
            && next_crop_view.is_some()
            && !self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && self.last_preview_render.as_ref().is_some_and(
                |(prev_gen, prev_rec, prev_cv, prev_binned, prev_q)| {
                    *prev_gen == current_gen
                        && prev_rec == &rec
                        && *prev_cv == next_crop_view
                        && *prev_binned == binned
                        && *prev_q >= quality
                },
            )
        {
            // The frame already requested (or landed) reflects this edit's preview content:
            // mark the fit layer current so a later zoom-out does not re-render spuriously.
            self.fit_preview_rev = self.edit_rev;
            return;
        }
        // Zoomed, the same for tiles (see `last_tile_render`): only mid-drag steps benefit.
        if allow_zoom
            && next_crop_view.is_some()
            && self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && self.last_tile_render.as_ref().is_some_and(
                |(prev_gen, prev_rec, prev_cv, prev_q)| {
                    *prev_gen == current_gen
                        && prev_rec == &rec
                        && *prev_cv == next_crop_view
                        && *prev_q >= quality
                },
            )
        {
            return;
        }
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // A new request supersedes any gesture-end fallback. `poll` starts one only when
        // an interactive frame has actually landed and nothing newer is in flight, so a
        // continuous drag never pays for a full render; the release renders Final itself.
        self.settle.cancel();
        // Pyramid tiles are derived from the base preview's frame and crop view. If both
        // match the record's current full output size, schedule tiles directly on the
        // pyramid worker; otherwise render a fresh full fit base first and schedule tiles
        // once that base lands.
        if allow_zoom
            && self.effective_tile_zoom().is_zoomed()
            && self.has_preview
            && self.base_crop_view == next_crop_view
            && let Ok(frame) = eng.render_size(&rec, RenderRequest::full(1.0))
            && self.base_frame_px == (frame.w, frame.h)
            && frame.w > 0
            && frame.h > 0
        {
            self.frame_px = (frame.w, frame.h);
            self.render_in_flight = None;
            self.last_tile_render = Some((generation, rec, next_crop_view, quality));
            self.schedule_tiles(tiles::TileNamespace::Edited, quality);
            return;
        }
        // Full-frame fit render: cancel any tile work for the old frame/view while keeping
        // previously cached tiles visible until the new base lands.
        self.tile_worker.cancel();
        let edit_rev = self.edit_rev;
        // Adaptive quick pass: on slow fit renders (> 100 ms), render a ~400 px quick frame
        // from the existing proxy first, then chain the 1600 px Final when it lands.
        let long_edge = self.base_frame_px.0.max(self.base_frame_px.1);
        let initial_quality = if quality == Quality::Final
            && progressive
            && self.has_preview
            && self.open_stage >= OpenStage::Binned
            && self.last_fit_final_ms > PROGRESSIVE_THRESHOLD_MS
            && long_edge > QUICK_LONG_EDGE as u32
        {
            Quality::Quick
        } else {
            quality
        };
        self.last_preview_render = Some((generation, rec, next_crop_view, binned, quality));
        self.request_fit_render(
            generation,
            initial_quality,
            next_crop_view,
            edit_rev,
            binned,
            true,
        );
    }

    /// What press-and-hold leaves out in Mask mode: the selected mask, as of this `edit_rev`.
    /// The hold then shows the whole edit with only that mask off.
    fn hold_without(&self) -> Option<(InstanceId, u64)> {
        let id = self.masks.open_mask()?;
        masks::find_stack(&self.rec.as_ref()?.stack, id)?;
        Some((id, self.edit_rev))
    }

    /// Whether `original_fit` shows the open photo with its current raw block, and in Mask
    /// mode without the selected mask of the current record ([`State::hold_without`]).
    fn original_fit_fresh(&self) -> bool {
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let without = self.hold_without();
        self.original_fit.as_ref().is_some_and(|o| {
            o.open_gen == open_gen
                && o.without == without
                && self.rec.as_ref().is_some_and(|r| r.raw == o.raw)
        })
    }

    /// Pre-renders the fit-resolution unedited photo in the background (once per open photo
    /// and raw block, after the edited fit preview lands) so press-and-hold Original at fit
    /// is instant. In Mask mode it renders the edit without the selected mask instead
    /// ([`State::hold_without`]), only once a hold begins.
    fn schedule_original_fit(&mut self) {
        let Some(rec) = self.rec.as_ref() else { return };
        let in_flight = self.original_in_flight.is_some() || self.original_rendered.is_pending();
        let without = self.hold_without();
        // A render in flight for another raw block or mask is superseded below (new
        // generation).
        if self.original_fit_fresh()
            || (in_flight && self.original_raw == rec.raw && self.original_without == without)
        {
            return;
        }
        let Some(eng) = self.engine.clone() else {
            return;
        };
        let orig_rec = match without {
            None => original_fit_record(rec),
            Some((mask, _)) => {
                let Some(r) = self.preview_record() else {
                    return;
                };
                without_mask(r, mask)
            }
        };
        self.original_raw = orig_rec.raw.clone();
        self.original_without = without;
        let generation = self.original_gen.fetch_add(1, Ordering::SeqCst) + 1;
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let (lock, gens, open_gens) = (
            self.render_lock.clone(),
            self.original_gen.clone(),
            self.open_gen.clone(),
        );
        let edit_rev = self.edit_rev;
        let binned = self.needs_full_proxy;
        self.original_in_flight = Some(generation);
        if self.holding_original {
            self.note_render_started(generation);
        }
        self.original_rendered.request((), move |_| {
            guard(
                move || {
                    if gens.load(Ordering::SeqCst) != generation
                        || open_gens.load(Ordering::SeqCst) != open_gen
                    {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    if gens.load(Ordering::SeqCst) != generation
                        || open_gens.load(Ordering::SeqCst) != open_gen
                    {
                        return Ok(PreviewOut::skip(generation, Quality::Final));
                    }
                    let mut out = render_preview_with(
                        &eng,
                        &orig_rec,
                        generation,
                        Quality::Final,
                        None,
                        edit_rev,
                        binned,
                    )?;
                    out.open_gen = open_gen;
                    Ok(out)
                },
                |e| e,
            )
        });
    }

    /// Drops the Mask-mode hold's image ([`State::hold_without`]), cached or in flight: it
    /// serves one hold, must not keep the render lock from the next edit, and must not stand in
    /// for the original once Mask mode is left.
    fn drop_mask_off_original(&mut self) {
        if self.original_without.take().is_some() {
            self.original_gen.fetch_add(1, Ordering::SeqCst);
            self.original_rendered.cancel();
            self.clear_original_busy();
        }
        if self
            .original_fit
            .as_ref()
            .is_some_and(|o| o.without.is_some())
        {
            self.original_fit = None;
        }
    }

    /// Mask mode was left: its hold's image goes, and the original is pre-rendered again for
    /// the next hold.
    pub(crate) fn left_mask_mode(&mut self) {
        self.drop_mask_off_original();
        if self.has_preview && !self.needs_full_proxy && !self.original_fit_fresh() {
            self.schedule_original_fit();
        }
    }

    /// Speculatively renders the visible Original tile set in ONE ROI batch as soon as a
    /// single-finger press starts on a zoomed photo, so Original pixels are already ready by
    /// the 300 ms hold threshold.
    fn speculate_original_tiles(&mut self) {
        if !self.has_preview
            || self.rec.is_none()
            || !self.zoom.is_zoomed()
            || self.holding_original
            || !self.base_is_current(crop_view(self))
            || !self.visible_tiles_fresh(tiles::TileNamespace::Edited)
            || self.visible_tiles_fresh(tiles::TileNamespace::Original)
        {
            return;
        }
        self.schedule_tiles(tiles::TileNamespace::Original, Quality::Final);
    }

    /// Cancels an unactivated speculative Original tile render (when a press turns into a pan,
    /// pinch, double-tap, handle drag, or quick tap release). Keeps `original_fit` untouched.
    pub(crate) fn cancel_original_speculation(&mut self) {
        self.hold_armed = false;
        if !self.holding_original {
            self.tile_worker
                .cancel_namespace(tiles::TileNamespace::Original);
            self.tile_cache
                .clear_namespace(tiles::TileNamespace::Original);
            self.sync_render_indicator();
        }
    }

    /// Starts press-and-hold "show original". Keeps the edited image visible until the
    /// original pixels are ready (or swaps immediately from pre-rendered/speculative cache).
    /// Never mutates `rec`.
    fn start_original_hold(&mut self) {
        if !self.has_preview || self.rec.is_none() {
            return;
        }
        self.holding_original = true;
        if self.zoom.is_zoomed() {
            if !self.visible_tiles_fresh(tiles::TileNamespace::Original)
                && !self
                    .tile_worker
                    .has_visible_pending_for(tiles::TileNamespace::Original)
            {
                self.schedule_tiles(tiles::TileNamespace::Original, Quality::Final);
            } else if self
                .tile_worker
                .has_visible_pending_for(tiles::TileNamespace::Original)
            {
                let tag = self.generation.load(Ordering::SeqCst);
                self.note_render_started(tag);
            }
            return;
        }
        if self.original_fit_fresh() {
            return;
        }
        self.schedule_original_fit();
        if let Some(orig_gen) = self.original_in_flight {
            self.note_render_started(orig_gen);
        }
    }

    /// Ends press-and-hold "show original", swapping straight back to the cached edited
    /// pixels with no re-render. Keeps `original_fit` (and any in-flight background fit
    /// pre-render for the current photo) intact until the next photo open.
    fn end_original_hold(&mut self) {
        self.hold_armed = false;
        let was_holding = self.holding_original;
        self.holding_original = false;
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        self.tile_worker
            .cancel_namespace(tiles::TileNamespace::Original);
        if was_holding {
            self.drop_mask_off_original();
            self.sync_render_indicator();
        }
    }

    /// What the preview renders: the record, except that while a crop is being edited
    /// ([`crop_view`]) that instance renders as [`CropView::params`] says: without its crop,
    /// so the crop box can be drawn over the whole photo.
    fn preview_record(&self) -> Option<EditRecord> {
        self.view_record(crop_view(self))
    }

    /// The record as the preview renders it in crop view `view` ([`CropView::params`]).
    fn view_record(&self, view: Option<CropView>) -> Option<EditRecord> {
        let mut rec = self.rec.clone()?;
        if let Some(view) = view
            && let Some(inst) = rec.find_mut(view.id())
            && let Some(p) = view.params(&inst.params)
        {
            inst.params = p;
        }
        Some(rec)
    }

    /// Live GPU `(scale, dy)` compensating for an active photo-stage resize animation so the
    /// photo layers shrink/grow smoothly in lockstep with the panel height tween.
    fn stage_anim_transform(&self) -> (f32, f32) {
        let Some(anim) = self.stage_anim else {
            return (1.0, 0.0);
        };
        let u = if anim.duration > 0.0 {
            ((self.clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        let ease = Easing::EASE_OUT.eval(u as f32);
        let cur_h = (anim.from_stage_h + (anim.to_stage_h - anim.from_stage_h) * ease).max(1.0);
        let to_h = anim.to_stage_h.max(1.0);
        let aspect = self.preview_aspect();
        let fit_cur = self.zoom.fit_rect(anim.stage_w, cur_h, aspect);
        let fit_to = self.zoom.fit_rect(anim.stage_w, to_h, aspect);
        let s = if fit_to[2] > 0.0 {
            fit_cur[2] / fit_to[2]
        } else {
            1.0
        };
        let dy = (cur_h - to_h) * 0.5;
        (s, dy)
    }

    /// True from the handler that changes the panel height until `poll` starts the stage
    /// animation for it.
    fn stage_resize_pending(&self) -> bool {
        self.has_preview && (chrome_height(self) - self.chrome_h_target).abs() > 0.5
    }

    /// Height of the photo clip while the stage resizes, given the stage height `stage_h` the
    /// photo layers are laid out at; `None` fills the stage. The clip lands at once
    /// (`instant_changes`), but while a panel opens `zoom_live_scale` still draws the photo at
    /// the larger current stage size, so the clip keeps the larger of the start and target
    /// heights until the animation ends. (A clip on the stage tween would run about a frame
    /// apart from the live transform and cut into the photo.)
    fn photo_clip_h(&self, stage_h: f32) -> Option<f32> {
        if let Some(anim) = self.stage_anim {
            Some(anim.from_stage_h.max(anim.to_stage_h))
        } else if self.stage_resize_pending() && chrome_height(self) > self.chrome_h_target {
            // The stage is about to shrink: hold its current height for this frame.
            Some(stage_h)
        } else {
            None
        }
    }

    /// Updates the live GPU scale and offset on the photo layer group so the baked layout
    /// `(bz, bp)` renders at the current live `(s.zoom.zoom, clamped_pan)` composed with any
    /// active stage-resize animation, with zero `view()` rebuild or re-layout.
    fn sync_zoom_live(&self) {
        let aspect = self.preview_aspect();
        let (bz, bp) = self.zoom_baked.get();
        let bz = bz.max(1e-4);
        let lz = self.zoom.zoom.max(1.0);
        let lp = self.zoom.clamped_pan(aspect);
        let k_zoom = lz / bz;
        let ox = lp[0] - bp[0] * k_zoom;
        let oy = lp[1] - bp[1] * k_zoom;
        let (stage_s, stage_dy) = self.stage_anim_transform();
        self.set_live_scale(k_zoom * stage_s);
        self.zoom_live_offset
            .set([ox * stage_s, oy * stage_s + stage_dy]);
    }

    /// Whether the crop view is open and still settling ([`State::crop_settle`]).
    fn crop_unsettled(&self) -> bool {
        self.crop_settle.is_some() && matches!(crop_view(self), Some(CropView::Crop(_)))
    }

    /// A touch on the crop view (a press on the box or photo, a pinch): sharp tiles wait for
    /// it to end, and any in flight are dropped.
    pub(crate) fn hold_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            if self.crop_settle != Some(f64::INFINITY) {
                self.tile_worker.cancel();
            }
            self.crop_settle = Some(f64::INFINITY);
        }
    }

    /// A crop-view touch ended: sharp tiles render [`CROP_SETTLE_SECS`] from now unless
    /// another touch or edit comes first.
    pub(crate) fn release_crop_tiles(&mut self) {
        if matches!(crop_view(self), Some(CropView::Crop(_))) {
            self.crop_settle = Some(self.clock + CROP_SETTLE_SECS);
        }
    }

    /// Sets the photo layers' live scale, and the handles' counter-scale and the line
    /// layers' rect with it.
    fn set_live_scale(&self, k: f32) {
        let k = k.max(1e-4);
        self.zoom_live_scale.set(k);
        self.handle_live_scale.set(1.0 / k);
        self.overlay_live_rect
            .set(overlay_rect(self.overlay_stage.get(), k));
    }

    /// The line layers' geometry for the photo stage `lay` ([`widgets::LineLayer`]). Called
    /// by the view, which also records the stage size the layers' live rect follows.
    fn line_layer(&self, lay: &StageLayout) -> widgets::LineLayer {
        self.overlay_stage.set(lay.size);
        self.overlay_live_rect
            .set(overlay_rect(lay.size, self.zoom_live_scale.get()));
        widgets::LineLayer {
            stage: lay.size,
            img: lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect),
            rect: self.overlay_live_rect.clone(),
            counter: self.handle_live_scale.clone(),
        }
    }

    /// Marks the start of a live GPU zoom/pan gesture and cancels obsolete in-flight tile work
    /// once so `render_lock` is free when the gesture ends.
    fn begin_zoom_gesture(&mut self) {
        if !self.zoom_gesture_active {
            self.zoom_gesture_active = true;
            self.tile_worker.cancel();
            self.sync_render_indicator();
        }
    }

    /// Schedules sharp pyramid tiles immediately for the current (or animating-to) zoomed viewport
    /// without calling `Engine::render_size` on the UI thread when the fit base is already current.
    fn schedule_zoom_tiles(&mut self, quality: Quality) {
        let next_crop_view = crop_view(self);
        if self.has_preview
            && self.rec.is_some()
            && self.engine.is_some()
            && self.effective_tile_zoom().is_zoomed()
            && self.base_crop_view == next_crop_view
            && self.base_frame_px.0 > 0
            && self.base_frame_px.1 > 0
        {
            self.shown_crop_view = next_crop_view;
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.settle.cancel();
            self.render_in_flight = None;
            self.schedule_tiles(tiles::TileNamespace::Edited, quality);
        } else {
            self.render(quality);
        }
    }

    /// Resets zoom to fit immediately and refreshes the full-frame preview only if edits landed
    /// while zoomed in; otherwise the existing fit preview is already up to date.
    #[cfg(test)]
    fn reset_zoom(&mut self) {
        self.clear_photo_tap();
        self.end_original_hold();
        self.clear_zoom();
        self.finish_unzoom();
    }

    /// Puts the view back at fit at once, ending any zoom gesture or animation, without
    /// rendering (the caller renders the new view).
    fn clear_zoom(&mut self) {
        self.zoom_gesture_active = false;
        self.zoom_anim = None;
        self.zoom.reset();
        self.zoom_baked.set((1.0, [0.0, 0.0]));
        self.set_live_scale(1.0);
        self.zoom_live_offset.set([0.0, 0.0]);
        self.tile_worker.cancel();
    }

    /// Animates smoothly back to fit over [`ZOOM_ANIM_SECS`] (ease-out), transforming the photo
    /// layer group via a single GPU `Live` scale+offset with zero per-frame `view()` rebuilds.
    /// Used by double-tap-to-fit and the reset-zoom pill.
    fn animate_reset_zoom(&mut self, tx: &mut Tx) {
        self.clear_photo_tap();
        self.end_original_hold();
        self.zoom_gesture_active = false;
        self.zoom.drag_start_pan = None;
        self.zoom.drag_moved = false;
        if !self.zoom.is_zoomed() {
            self.zoom.reset();
            self.sync_zoom_live();
            self.finish_unzoom();
            return;
        }
        let aspect = self.preview_aspect();
        let now = tx.clock().max(self.clock);
        self.tile_worker.cancel();
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        self.zoom_anim = Some(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom.zoom,
            to_zoom: 1.0,
            from_pan: self.zoom.clamped_pan(aspect),
            to_pan: [0.0, 0.0],
            to_fit: true,
        });
        self.sync_zoom_live();
        if self.rec.is_some() && (self.fit_preview_rev != self.edit_rev || !self.has_preview) {
            self.render_fit(Quality::Final);
        }
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    /// Starts an animated double-tap zoom toggle (fit ↔ 100%) anchored at `anchor` (stage points).
    /// When zooming in, requests tiles ONCE for the destination view so they land as the animation
    /// ends while the existing pixels scale via a single GPU `Live` transform.
    fn start_double_tap_zoom(&mut self, anchor: [f32; 2], aspect: f32, tx: &mut Tx) {
        self.photo_last_tap = None;
        self.pending_chrome_toggle = None;
        self.double_tap_drag = None;
        self.zoom_gesture_active = false;
        self.cancel_original_speculation();
        self.end_original_hold();
        self.zoom.drag_start_pan = None;
        self.zoom.drag_moved = false;
        if self.zoom.double_tap_returns_to_fit() {
            self.animate_reset_zoom(tx);
            return;
        }
        let target = self.zoom.one_to_one_zoom(self.frame_px);
        let (to_zoom, to_pan) = self
            .zoom
            .compute_zoom_at(target, anchor, aspect, self.frame_px);
        if to_zoom <= 1.001 {
            self.zoom.reset();
            self.sync_zoom_live();
            self.finish_unzoom();
            return;
        }
        let now = tx.clock().max(self.clock);
        let from_pan = if self.zoom.is_zoomed() {
            self.zoom.clamped_pan(aspect)
        } else {
            [0.0, 0.0]
        };
        self.zoom_anim = Some(ZoomAnim {
            start_clock: now,
            duration: ZOOM_ANIM_SECS,
            from_zoom: self.zoom.zoom,
            to_zoom,
            from_pan,
            to_pan,
            to_fit: false,
        });
        self.sync_zoom_live();
        // Schedule tiles ONCE for the target view while the animation runs.
        self.schedule_zoom_tiles(Quality::Final);
        tx.wake_after(Duration::ZERO);
        tx.instant();
    }

    fn finish_unzoom(&mut self) {
        self.tile_worker.cancel();
        self.tile_cache
            .clear_namespace(tiles::TileNamespace::Original);
        if self.rec.is_none() {
            return;
        }
        if self.fit_preview_rev != self.edit_rev || !self.has_preview {
            self.render(Quality::Final);
        } else {
            // Cancel any superseded zoomed render cleanly.
            self.generation.fetch_add(1, Ordering::SeqCst);
            self.settle.cancel();
            self.clear_render_busy();
        }
    }

    /// Applies an edit to the record, as an undo step (or part of its gesture's), and
    /// re-renders the preview.
    fn edit(&mut self, quality: Quality, f: impl FnOnce(&mut EditRecord)) {
        // Any edit supersedes a matrix tap still waiting to open its value dialog.
        self.matrix_last_tap = None;
        if let Some(rec) = &mut self.rec {
            self.history.before_edit(rec);
            f(rec);
            self.history.after_edit(rec, quality);
            self.edit_rev += 1;
            // Zoomed in the crop view, an edit (a slider, a box change) renders sharp tiles
            // only once things settle; a touch still running keeps them held.
            if matches!(crop_view(self), Some(CropView::Crop(_)))
                && self.effective_tile_zoom().is_zoomed()
                && self.crop_settle != Some(f64::INFINITY)
            {
                self.crop_settle = Some(self.clock + CROP_SETTLE_SECS);
            }
            self.render(quality);
        }
    }

    /// Opens `handle` outside the library (tests): its edits live for the session only.
    #[cfg(test)]
    fn open(&mut self, handle: FileHandle) {
        self.open_with_store(handle, Arc::new(SessionStore));
    }

    /// Opens `handle` in the editor as the next photo, with its edits loaded from `store`
    /// (see [`State::open_with`]); a re-editable export of a raw finds no original. (Tests;
    /// the app opens library photos.)
    #[cfg(test)]
    fn open_with_store(&mut self, handle: FileHandle, store: Arc<dyn EditStore>) {
        self.open_with(handle, store, None);
    }

    /// The raw tools a new raw photo's record gets ([`DEFAULT_RAW_TOOLS`], as Settings
    /// leave them).
    pub(crate) fn raw_tools(&self) -> Vec<&'static str> {
        DEFAULT_RAW_TOOLS
            .into_iter()
            .filter(|&t| t != VIGNETTE_CORRECTION || self.settings.raw_vignette_correction)
            .collect()
    }

    /// Opens `handle` in the editor as the next photo on a worker thread, releasing the
    /// previous one, with its edits loaded from and saved to `store`. A re-editable export
    /// ([`nd_export`]) opens its original instead, with its edits; `find` finds a linked
    /// original. Concurrent opens are latest-wins: the worker of a superseded open bails
    /// before touching the engine (see `open_photo`), so it can never wipe the newer photo's
    /// source out from under it.
    pub(crate) fn open_with(
        &mut self,
        handle: FileHandle,
        store: Arc<dyn EditStore>,
        find: Option<FindOriginal>,
    ) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        // The library photo being edited keeps its edits; the next one opens in the editor.
        library_ui::save_now(self);
        self.lib.screen = library_ui::Screen::Editor;
        let raw_tools = self.raw_tools();
        // Both bumps happen on the UI thread, the moment the picker answered: every
        // in-flight preview is stale from now on (its source is about to be freed), and
        // this open owns the generation the worker must still see to be allowed to
        // touch the engine.
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.tile_worker.cancel();
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.clear_render_busy();
        self.end_original_hold();
        self.original_gen.fetch_add(1, Ordering::SeqCst);
        self.original_rendered.cancel();
        self.clear_original_busy();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let open_gen = self.open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.open_in_flight = true;
        let (gens, lock, embedded_slot, waker) = (
            self.open_gen.clone(),
            self.render_lock.clone(),
            self.embedded_slot.clone(),
            self.waker.clone(),
        );
        let platform = self.lib.media.clone();
        self.opened.request(handle, move |h| {
            // A panicked open leaves the engine in an unknown state: assume the worst
            // (the previous photo was already released) and report it as such.
            guard(
                move || {
                    open_photo_with(
                        &eng,
                        &gens,
                        open_gen,
                        &lock,
                        &embedded_slot,
                        waker.as_ref(),
                        store.as_ref(),
                        find.as_ref(),
                        &raw_tools,
                        Some(platform.as_ref()),
                        h,
                    )
                },
                |panic| OpenErr::cleared(panic, open_gen),
            )
        });
    }

    /// An export is under way: the editor's, or a Library batch's. Another waits for it (the
    /// panel's Export and the Library's are disabled meanwhile).
    pub(crate) fn export_running(&self) -> bool {
        self.export_source.is_some() || library_ui::exporting(self)
    }

    /// Opens the export panel: the Settings defaults and the photo's name, changed for this
    /// export only.
    pub(crate) fn open_export_panel(&mut self) {
        if self.rec.is_none() || pending_guides::hold(self, |s| s.open_export_panel()) {
            return;
        }
        let stem = export::stem(&self.name).to_string();
        export_ui::open(self, self.settings.export_choice(), &stem);
    }

    /// Exports the open photo as `choice`, named `stem`: rendered, encoded and written to the
    /// export location on a worker thread. The file is created only once its bytes exist, so a
    /// failed render never leaves one behind.
    pub(crate) fn export(&mut self, choice: export::ExportChoice, stem: &str) {
        if self.rec.is_none() {
            return;
        }
        if self.export_running() {
            self.show_toast("An export is still running", ToastKind::Info);
            return;
        }
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.clone()) else {
            return;
        };
        let lock = self.render_lock.clone();
        let original = self.original.clone();
        let media = self.lib.media.clone();
        let location = self.settings.export_location.clone();
        let name = export::file_name(stem, choice.format.extension());
        self.export_source = Some(rec.source.id.clone());
        self.show_toast("Exporting…", ToastKind::Info);
        self.exported.request((), move |_| {
            guard(
                move || {
                    let file = {
                        // Shares the render lock with previews and opens: one GPU render
                        // at a time.
                        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                        export::render_file(&eng, &rec, original.as_deref(), &choice, &*media)?
                    };
                    let name = media.write_export(&location, &name, choice.mime(), &file.bytes)?;
                    Ok(ExportOut {
                        name,
                        location: location.label(),
                        notice: file.notice,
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
                self.open_in_flight = false;
                // Any render still in flight was for the previous photo (or a mid-open
                // edit of it): supersede it before swapping the record.
                self.generation.fetch_add(1, Ordering::SeqCst);
                // If Stage 1 already put this photo's embedded JPEG on screen, keep those
                // pixels visible while Stage 2 renders so there is never a black/empty gap.
                let keep_embedded = self.open_stage == OpenStage::Embedded
                    && self.embedded_open_gen == o.open_gen
                    && self.has_preview;
                let emb_frame_px = self.frame_px;
                self.rec = Some(o.rec);
                self.name = o.name;
                self.original = Some(o.original);
                self.open_key = Some(o.key);
                self.reset_view_state();
                self.edit_rev += 1;
                if keep_embedded {
                    self.has_preview = true;
                    self.frame_px = emb_frame_px;
                    self.base_frame_px = emb_frame_px;
                    self.open_stage = OpenStage::Embedded;
                    self.embedded_open_gen = o.open_gen;
                } else {
                    self.has_preview = false;
                }
                self.needs_full_proxy = o.use_binned_stage;
                self.render(Quality::Final);
                if let Some(n) = o.notice {
                    self.show_toast(n, ToastKind::Info);
                }
                library_ui::opened(self);
            }
            Err(e) => {
                self.open_in_flight = false;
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
                // the current photo, its edits and its preview are kept, and only a
                // transient toast reports the error.
                self.show_toast(format!("Could not open: {}", e.msg), ToastKind::Error);
                library_ui::open_failed(self, e.kind);
            }
        }
    }

    /// Closes the photo in the editor (leaving it for the Library): cancels its open and
    /// renders, drops everything derived from it, and frees its decoded pixels in the engine
    /// ([`State::free_sources`]). An export of this photo still rendering goes on: the pixels
    /// are freed once it lands, and until then no other photo opens
    /// ([`State::finishing_export`]).
    fn close_photo(&mut self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
        self.opened.cancel();
        self.open_in_flight = false;
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.slow_render.cancel();
        self.original_rendered.cancel();
        self.curve_hist_req.cancel();
        self.clear_render_busy();
        self.clear_original_busy();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        let open_gen = self.open_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.lib.editing = None;
        if let Some(rec) = self.rec.take()
            && self.export_source.as_ref() == Some(&rec.source.id)
        {
            self.closed_export = true;
        }
        self.name.clear();
        self.original = None;
        self.open_key = None;
        self.export_panel = None;
        self.reset_view_state();
        self.has_preview = false;
        // The Library's thumbnail job already copied it.
        self.preview = Pixels::new();
        if !self.closed_export {
            self.free_sources(open_gen);
        }
    }

    /// An export of a closed photo is still rendering: an open now could free its pixels,
    /// so the Library waits.
    pub(crate) fn finishing_export(&self) -> bool {
        self.rec.is_none() && self.export_source.is_some()
    }

    /// Frees the engine's decoded photos on a worker, under the render lock, unless an open
    /// newer than `open_gen` took over meanwhile (it frees them itself).
    fn free_sources(&self, open_gen: u64) {
        let Some(eng) = self.engine.clone() else {
            return;
        };
        let (lock, gens) = (self.render_lock.clone(), self.open_gen.clone());
        let spawned = std::thread::Builder::new()
            .name("prism-close".into())
            .spawn(move || {
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if gens.load(Ordering::SeqCst) == open_gen {
                    eng.clear_sources();
                }
            });
        if let Err(e) = spawned {
            eprintln!("prism: can't free the closed photo: {e}");
        }
    }

    /// True when the engine's GPU device was lost; it must be recreated.
    fn gpu_lost(&self) -> bool {
        self.engine.as_ref().is_some_and(|e| e.is_gpu_lost())
    }

    /// A lost GPU device: drop the engine, clear everything derived from it and start a
    /// fresh one. The photo must be reopened on the new engine.
    fn engine_lost(&mut self) {
        // The photo is dropped below: keep its edits first, unapplied guides settled.
        pending_guides::settle(self);
        library_ui::save_now(self);
        self.lib.editing = None;
        self.generation.fetch_add(1, Ordering::SeqCst);
        // Everything in flight belongs to the dead engine: cancel it so no answer
        // lands, and bump the open generation and engine epoch so an answer that
        // already landed is dropped by the tags in `poll` and `open_result`.
        self.opened.cancel();
        self.open_in_flight = false;
        self.proxy_upgrade.cancel();
        self.settle.cancel();
        self.slow_render.cancel();
        self.original_rendered.cancel();
        self.curve_hist_req.cancel();
        self.exported.cancel();
        *self.embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = None;
        self.open_gen.fetch_add(1, Ordering::SeqCst);
        self.engine_epoch += 1;
        self.engine = None;
        self.export_source = None;
        self.closed_export = false;
        self.rec = None;
        self.name.clear();
        self.reset_view_state();
        self.has_preview = false;
        self.original = None;
        self.open_key = None;
        self.export_panel = None;
        self.show_toast("GPU reset — reopen the photo", ToastKind::Error);
        self.startup.request((), |_| guard(make_engine, |e| e));
    }

    fn set_engine(&mut self, eng: Arc<Engine>) {
        self.app_data.apply_lens_profiles(&eng);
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

    /// The curve a multi-curve group shows, clamped to `count`.
    pub(crate) fn curve_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.curve_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    /// Remembers the selected curve tab for this tool instance and group.
    pub(crate) fn select_curve(&mut self, id: InstanceId, group: &str, index: usize) {
        self.curve_selection.insert((id, group.to_string()), index);
    }

    /// The colour band a `List<Struct>` band group shows, clamped to `count`.
    pub(crate) fn band_pick(&self, id: InstanceId, group: &str, count: usize) -> usize {
        self.band_selection
            .get(&(id, group.to_string()))
            .copied()
            .unwrap_or(0)
            .min(count.saturating_sub(1))
    }

    /// Remembers the selected colour band for this tool instance and group.
    pub(crate) fn select_band(&mut self, id: InstanceId, group: &str, index: usize) {
        self.band_selection.insert((id, group.to_string()), index);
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

/// One finished full-frame preview render: pixels plus the generation they belong to.
/// `poll` applies the pixels only when the generation still matches the app's.
struct PreviewOut {
    generation: u64,
    /// Which gesture state produced this frame: an Interactive one arms the settle fallback.
    quality: Quality,
    /// Output frame size at scale 1.0 (after crop/rotate).
    frame_px: (u32, u32),
    /// Which instance this request showed uncropped ([`crop_view`]), captured with the
    /// request so a full-frame answer can record exactly what its base pixels show.
    crop_view: Option<CropView>,
    /// Edit revision of the record that produced these pixels.
    edit_rev: u64,
    /// The preview record that produced these pixels (`None` for a skipped job).
    rec: Option<EditRecord>,
    /// Open generation (checked for background `original_fit` renders).
    open_gen: u64,
    /// True when rendered from the engine's Stage-2 binned source variant.
    binned: bool,
    /// Measured wall time (ms) of `Engine::render_pixels_native`.
    elapsed_ms: u64,
    /// Wall time minus source-develop time (`base_micros`), used to calibrate adaptive
    /// quick-pass timing on the initial cold proxy build without counting the one-time
    /// open develop.
    stack_ms: u64,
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
            frame_px: (0, 0),
            crop_view: None,
            edit_rev: 0,
            rec: None,
            open_gen: 0,
            binned: false,
            elapsed_ms: 0,
            stack_ms: 0,
            w: 0,
            h: 0,
            rgba: Vec::new(),
        }
    }
}

/// Renders the full-frame fit preview off the UI thread. Quick, Interactive and Final all
/// pass `.develop_at(fit_proxy_scale)`, reusing the cached 1600 px full-frame proxy with
/// zero rebuilds. Zoomed tiles are rendered separately through [`tiles::TileWorker`].
fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: u64,
) -> Result<PreviewOut, String> {
    render_preview_with(eng, rec, generation, quality, crop_view, edit_rev, false)
}

fn render_preview_with(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
    crop_view: Option<CropView>,
    edit_rev: u64,
    binned: bool,
) -> Result<PreviewOut, String> {
    // The frame at scale 1 sets the preview density.
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let scale = match quality {
        Quality::Final => fit_proxy_scale,
        Quality::Interactive => (INTERACTIVE_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0),
        Quality::Quick => (QUICK_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0),
    };
    let mut req = RenderRequest::full(scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }

    // Read back at the output bit depth so there is no CPU float→u8 pass.
    let t0 = std::time::Instant::now();
    let (size, out, stats) = eng
        .render_pixels_native(rec, req)
        .map_err(|e| e.to_string())?;
    let elapsed_ms = t0.elapsed().as_millis() as u64;
    let stack_ms = elapsed_ms.saturating_sub(stats.base_micros / 1000);
    let rgba: Vec<u8> = match out {
        RenderedPixels::Rgba8(bytes) => bytes,
        // The app's records always use the default U8 output target, so the other arms
        // are unreachable here; Rune's `Pixels` is RGBA8, so they'd need a CPU conversion.
        _ => return Err("preview: non-8-bit output".into()),
    };
    Ok(PreviewOut {
        generation,
        quality,
        frame_px: (frame.w, frame.h),
        crop_view,
        edit_rev,
        rec: Some(rec.clone()),
        open_gen: 0,
        binned,
        elapsed_ms,
        stack_ms,
        w: size.w,
        h: size.h,
        rgba,
    })
}

/// Where tools live: the photo's stack, or one mask's adjustments.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Place {
    Stack,
    Mask(InstanceId),
}

impl Place {
    fn entries(self, rec: &EditRecord) -> &[StackEntry] {
        match self {
            Place::Stack => &rec.stack,
            Place::Mask(id) => masks::find_stack(&rec.stack, id).map_or(&[], |m| &m.entries),
        }
    }

    fn entries_mut(self, rec: &mut EditRecord) -> Option<&mut Vec<StackEntry>> {
        match self {
            Place::Stack => Some(&mut rec.stack),
            Place::Mask(id) => rec.find_mask_stack_mut(id).map(|m| &mut m.entries),
        }
    }

    /// [`Engine::insert_index`] among this place's entries.
    fn insert_index(self, eng: &Engine, rec: &EditRecord, tool: &ToolId) -> usize {
        match self {
            Place::Stack => eng.insert_index(rec, tool),
            Place::Mask(_) => {
                let mut list = EditRecord::new(rec.source.clone());
                list.stack = self.entries(rec).to_vec();
                eng.insert_index(&list, tool)
            }
        }
    }

    /// Adds `inst` where its tool belongs.
    fn insert(self, eng: &Engine, rec: &mut EditRecord, inst: Instance) {
        let at = self.insert_index(eng, rec, &inst.tool);
        if let Some(entries) = self.entries_mut(rec) {
            entries.insert(at, StackEntry::Tool(inst));
        }
    }
}

/// The place whose tools the tool row and panels edit: the open mask's adjustments in Mask
/// mode (whether the mask or one of its layers is selected), else the photo's stack.
fn place(s: &State) -> Place {
    s.masks.open_mask().map_or(Place::Stack, Place::Mask)
}

/// The stack entries whose result `inst` sees: those before it and, when it is in a mask,
/// those before that mask and then, for an adjustment, the ones before it inside (mask entries
/// see the whole image). A pending instance counts as inserted in its place.
fn entries_before<'a>(
    eng: &Engine,
    rec: &'a EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Vec<&'a StackEntry> {
    fn walk<'a>(entries: &'a [StackEntry], id: InstanceId, out: &mut Vec<&'a StackEntry>) -> bool {
        for e in entries {
            match e {
                _ if e.id() == id => return true,
                StackEntry::Masked(m) => {
                    if m.mask.layers.iter().any(|l| l.source.id == id) {
                        return true;
                    }
                    let len = out.len();
                    if walk(&m.entries, id, out) {
                        return true;
                    }
                    out.truncate(len);
                }
                StackEntry::Tool(_) => {}
            }
            out.push(e);
        }
        false
    }
    let mut out = Vec::new();
    if let Some(place) = pending {
        if let Place::Mask(id) = place {
            walk(&rec.stack, id, &mut out);
        }
        let at = place.insert_index(eng, rec, &inst.tool);
        out.extend(&place.entries(rec)[..at]);
        return out;
    }
    walk(&rec.stack, inst.id, &mut out);
    out
}

/// A record whose output is what `inst` sees, in the linear working space.
fn input_record(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> EditRecord {
    let stack = entries_before(eng, rec, inst, pending)
        .into_iter()
        .cloned()
        .collect();
    with_stack(rec, stack)
}

/// `rec` with `stack` in place of its own, output in the linear working space.
fn with_stack(rec: &EditRecord, stack: Vec<StackEntry>) -> EditRecord {
    EditRecord {
        format_version: rec.format_version,
        source: rec.source.clone(),
        working: rec.working,
        raw: rec.raw.clone(),
        stack,
        output: OutputTarget {
            space: rec.working.as_color_space(),
            bit_depth: BitDepth::F16,
            dither: false,
            peak_nits: None,
        },
        blobs: rec.blobs.clone(),
        next_id: rec.next_id,
    }
}

/// Where the mask stacks around `inst` (an adjustment inside them, or pending in one) are:
/// per level, outermost first, the entries holding that level's stack and its index there.
/// Empty outside masks.
fn mask_path<'a>(
    rec: &'a EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Vec<(&'a [StackEntry], usize)> {
    fn walk<'a>(
        entries: &'a [StackEntry],
        holds: &dyn Fn(&MaskStack) -> bool,
        path: &mut Vec<(&'a [StackEntry], usize)>,
    ) -> bool {
        for (i, e) in entries.iter().enumerate() {
            let StackEntry::Masked(m) = e else { continue };
            path.push((entries, i));
            if holds(m) || walk(&m.entries, holds, path) {
                return true;
            }
            path.pop();
        }
        false
    }
    let holds = |m: &MaskStack| match pending {
        Some(Place::Mask(id)) => m.id == id,
        Some(Place::Stack) => false,
        None => m.entries.iter().any(|e| e.id() == inst.id),
    };
    let mut path = Vec::new();
    walk(&rec.stack, &holds, &mut path);
    path
}

/// The mask stack at one level of a [`mask_path`].
fn stack_at(level: (&[StackEntry], usize)) -> &MaskStack {
    match &level.0[level.1] {
        StackEntry::Masked(m) => m,
        StackEntry::Tool(_) => unreachable!("a mask path only holds mask stacks"),
    }
}

/// The mask stacks around `inst` ([`mask_path`]), outermost first, and a record of only what
/// their masks need: each stack keeps just the entries before the next one in, and the
/// innermost keeps none (its mask is evaluated on its input, before its entries run). Their
/// masks rendered from this record lie in the frame `inst` sees, as long as geometry runs
/// outside masks. A disabled stack is kept as it is: its mask still says where `inst` acts, as
/// its overlay does.
fn enclosing_masks(
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> (Vec<InstanceId>, EditRecord) {
    let path = mask_path(rec, inst, pending);
    let ids = path.iter().map(|&l| stack_at(l).id).collect();
    let mut inner = Vec::new();
    for &(entries, i) in path.iter().rev() {
        let m = stack_at((entries, i));
        let mut out = entries[..i].to_vec();
        out.push(StackEntry::Masked(MaskStack {
            id: m.id,
            name: m.name.clone(),
            enabled: m.enabled,
            mask: m.mask.clone(),
            opacity: m.opacity,
            entries: inner,
        }));
        inner = out;
    }
    (ids, with_stack(rec, inner))
}

/// [`render_curve_histogram`]'s error when the masks and the image came out in different
/// sizes: a miss to retry, not a failure to remember.
const HIST_SIZE_MISMATCH: &str = "histogram: the masks and the image differ in size";

/// Renders the stack strictly BEFORE `inst` at low resolution (~256 px) into linear working-space
/// pixels using `Engine::render_pixels` and bins the curve histograms in one pass. Inside
/// masks, each pixel counts as much as the product of the [`enclosing_masks`] there.
fn render_curve_histogram(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
    binned: bool,
) -> Result<widgets::CurveHistogram, String> {
    let prefix = input_record(eng, rec, inst, pending);
    let frame = eng
        .render_size(&prefix, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let long = frame.long_edge().max(1) as f32;
    let fit_proxy_scale = (PREVIEW_LONG_EDGE / long).min(1.0);
    let hist_scale = (HISTOGRAM_LONG_EDGE / long).min(1.0);
    let mut req = RenderRequest::full(hist_scale).develop_at(fit_proxy_scale);
    if binned {
        req = req.binned();
    }
    let (px, _) = eng.render_pixels(&prefix, req).map_err(|e| e.to_string())?;
    let (masks, masks_rec) = enclosing_masks(rec, inst, pending);
    let mut weights: Option<Vec<f32>> = None;
    for id in masks {
        let (size, mask, _) = eng
            .render_mask(&masks_rec, id, req)
            .map_err(|e| e.to_string())?;
        if (size.w, size.h) != (px.size.w, px.size.h) {
            return Err(HIST_SIZE_MISMATCH.into());
        }
        match &mut weights {
            Some(w) => w.iter_mut().zip(&mask).for_each(|(w, m)| *w *= m),
            None => weights = Some(mask),
        }
    }
    Ok(widgets::compute_curve_histogram(
        &px.data,
        weights.as_deref(),
        &prefix.working,
    ))
}

fn tool_has_curves(def: &ToolDef) -> bool {
    fn kind_has_curve(kind: &ParamKind) -> bool {
        match kind {
            ParamKind::Curve { .. } => true,
            ParamKind::Struct { fields } => {
                fields.iter().any(|f| !f.hidden && kind_has_curve(&f.kind))
            }
            ParamKind::List { item, .. } => kind_has_curve(item),
            _ => false,
        }
    }
    def.params
        .iter()
        .any(|p| !p.hidden && kind_has_curve(&p.kind))
}

fn lcm_u32(a: u32, b: u32) -> u32 {
    fn gcd(a: u32, b: u32) -> u32 {
        if b == 0 { a } else { gcd(b, a % b) }
    }
    let a = a.max(1);
    let b = b.max(1);
    a / gcd(a, b) * b
}

/// Whether `eng`'s opened source is large enough that `RenderRequest::binned` will use a
/// smaller CFA-aware binned source variant for Stage 2 before Stage 3 builds the full proxy.
fn should_use_binned_stage(eng: &Engine, rec: &EditRecord, size: prism_core::Size) -> bool {
    let period = eng
        .source_cfa(rec)
        .map_or(1, |c| lcm_u32(c.width, c.height));
    let long = size.long_edge();
    if long < QUICK_BIN_TARGET_LONG {
        return false;
    }
    let mut n = period.max(2);
    if !n.is_multiple_of(period) {
        n = n.div_ceil(period) * period;
    }
    let min_ok = if period > 2 {
        800
    } else {
        PREVIEW_LONG_EDGE as u32
    };
    long.div_ceil(n) >= min_ok
}

/// Downscales an oversized embedded JPEG preview on CPU to fit within [`PREVIEW_LONG_EDGE`]
/// so Stage 1 uploads quickly to Rune without consuming excessive texture memory.
fn fit_embedded_rgba(w: u32, h: u32, rgba: Vec<u8>) -> (u32, u32, Vec<u8>) {
    let long = w.max(h);
    let max_long = PREVIEW_LONG_EDGE as u32;
    if long <= max_long || w == 0 || h == 0 {
        return (w, h, rgba);
    }
    let scale = max_long as f32 / long as f32;
    let nw = ((w as f32 * scale).round() as u32).max(1);
    let nh = ((h as f32 * scale).round() as u32).max(1);
    let Some(img) = image::RgbaImage::from_raw(w, h, rgba) else {
        return (w, h, Vec::new());
    };
    let resized = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
    (nw, nh, resized.into_raw())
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
    let slot = Mutex::new(None);
    open_photo_with(
        eng,
        gens,
        open_gen,
        lock,
        &slot,
        None,
        &SessionStore,
        None,
        &DEFAULT_RAW_TOOLS,
        None,
        handle,
    )
}

#[allow(clippy::too_many_arguments)]
fn open_photo_with(
    eng: &Engine,
    gens: &AtomicU64,
    open_gen: u64,
    lock: &Mutex<()>,
    embedded_slot: &Mutex<Option<EmbeddedOut>>,
    waker: Option<&Waker>,
    store: &dyn EditStore,
    find: Option<&FindOriginal>,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
    handle: FileHandle,
) -> Result<Opened, OpenErr> {
    // One read into memory, moved once into the shared buffer `MemorySource` hands the
    // decoder through `SourceIo::bytes`, so decoding reuses it without re-reading.
    // This stays outside `lock`: file I/O must not block rendering.
    let bytes: Arc<Vec<u8>> = Arc::new(handle.read_bytes().map_err(|e| {
        OpenErr::early(
            OpenFailure::Unreadable,
            format!("read failed: {e}"),
            open_gen,
        )
    })?);
    if bytes.is_empty() {
        return Err(OpenErr::early(
            OpenFailure::Empty,
            "the file is empty",
            open_gen,
        ));
    }
    let name = handle.name().to_string();
    // The name stays for display and the export suggestion.
    let key = content_key(&bytes);
    let mut plan = reeditable_original(bytes.clone(), key.clone(), find);
    // Stale while queued: a newer open (or a GPU reset) superseded this one; touching
    // the engine now could wipe the newer photo's source.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early(
            OpenFailure::Superseded,
            "superseded",
            open_gen,
        ));
    }
    // Stage 1: extract the largest embedded JPEG preview before full RAW decode (outside
    // `lock`, pure CPU). Skip when the photo has saved edits so we don't flash an unedited
    // embedded preview over edited work.
    let saved = plan.store(store, &key).load(&plan.id).ok().flatten();
    let has_saved_edits = saved.as_ref().is_some_and(|r| !r.stack.is_empty());
    let preview_src = MemorySource {
        id: plan.id.clone(),
        bytes: plan.bytes.clone(),
    };
    if !has_saved_edits
        && let Ok(Some((size, rgba))) = Engine::embedded_preview(&preview_src)
        && gens.load(Ordering::SeqCst) == open_gen
    {
        let (w, h, rgba) = fit_embedded_rgba(size.w, size.h, rgba);
        if w > 0 && h > 0 && !rgba.is_empty() && gens.load(Ordering::SeqCst) == open_gen {
            *embedded_slot.lock().unwrap_or_else(|p| p.into_inner()) = Some(EmbeddedOut {
                open_gen,
                w,
                h,
                rgba,
            });
            if let Some(w) = waker {
                w();
            }
        }
    }
    drop(preview_src);
    // One GPU render at a time; a panic under the lock must not poison it.
    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
    // Stale after waiting behind a render: skip the engine work entirely.
    if gens.load(Ordering::SeqCst) != open_gen {
        return Err(OpenErr::early(
            OpenFailure::Superseded,
            "superseded",
            open_gen,
        ));
    }
    // Release the previous photo before decoding this one, so two full photos are
    // never in RAM at once. From here on a failed open leaves the app without a photo
    // rather than with one whose pixels are gone.
    eng.clear_sources();
    let (size, rec) = match open_plan(eng, &plan, store, &key, raw_tools, platform) {
        Ok(r) => r,
        // A re-editable export whose original or edits the engine can't use opens as the
        // JPEG it is.
        Err(e) if plan.file_record.is_some() => {
            eng.clear_sources();
            plan = Plan::fallback(
                bytes.clone(),
                key.clone(),
                format!("This photo's Prism edits can't be used ({e}): opened the JPEG"),
            );
            open_plan(eng, &plan, store, &key, raw_tools, platform)
                .map_err(|e| OpenErr::cleared(e, open_gen))?
        }
        Err(e) => return Err(OpenErr::cleared(e, open_gen)),
    };
    drop(bytes);
    let use_binned_stage = should_use_binned_stage(eng, &rec, size);
    // The file can be read again for an export that embeds the original; its bytes are not
    // kept.
    let file = Some(plan.linked.clone().unwrap_or(handle));
    let original = Arc::new(nd_export::Original::new(plan.id.clone(), &plan.bytes, file));
    Ok(Opened {
        rec,
        name,
        open_gen,
        use_binned_stage,
        key,
        original,
        notice: plan.notice,
    })
}

/// Opens `plan`'s bytes in the engine with the record [`Plan::store`] gives, then fits the
/// record to the source (see below). Bytes the engine can't decode (a HEIC) are decoded by
/// `platform` when given ([`platform_source`]). A record from a re-editable export must also
/// pass the engine's validation: it comes from a file, not from Prism's own store.
fn open_plan(
    eng: &Engine,
    plan: &Plan,
    store: &dyn EditStore,
    key: &SourceId,
    raw_tools: &[&str],
    platform: Option<&dyn media::Media>,
) -> Result<(prism_core::Size, EditRecord), String> {
    let src = MemorySource {
        id: plan.id.clone(),
        bytes: plan.bytes.clone(),
    };
    let store = plan.store(store, key);
    let saved = store.load(&src.id).map_err(|e| e.to_string())?.is_some();
    // What the record is fitted to: the source's size, reference and mosaic (a raw's).
    let (size, source, cfa, mut rec) = match eng.open(&src, &store) {
        Ok((img, rec)) => {
            let cfa = match &img.pixels {
                SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
                SourcePixels::Rgb(_) => None,
            };
            let source = SourceRef {
                id: img.id.clone(),
                content_hash: img.content_hash,
            };
            (img.size, source, cfa, rec)
        }
        // Only a HEIF goes to the platform: any other error (over the size limit, a raw the
        // engine doesn't support) stands.
        Err(e) if !media::is_heif(&src.bytes) => return Err(e.to_string()),
        Err(e) => {
            let max = eng.max_megapixels();
            let max_pixels = match max {
                0 => u64::MAX,
                m => m as u64 * 1_000_000,
            };
            // Checked before decoding, as the engine checks the formats it decodes.
            if let Some((width, height)) = media::heif_size(&src.bytes)
                && width as u64 * height as u64 > max_pixels
            {
                let max_megapixels = max;
                return Err(IoError::TooLarge { width, height, max_megapixels }.to_string());
            }
            let decoded = platform.map(|m| platform_source(m, &src.id, &src.bytes, max_pixels));
            let Some(img) = decoded.transpose()?.flatten() else {
                return Err(e.to_string());
            };
            let (size, source) = (
                img.size,
                SourceRef {
                    id: img.id.clone(),
                    content_hash: img.content_hash,
                },
            );
            let fresh = eng.add_source(img).map_err(|e| e.to_string())?;
            let mut rec = store
                .load(&src.id)
                .map_err(|e| e.to_string())?
                .unwrap_or(fresh);
            eng.upgrade(&mut rec);
            (size, source, None, rec)
        }
    };
    // A library photo's record follows its entry, so it may have been made from the file's
    // bytes before another app changed them: it now edits these bytes, with a raw block only
    // if they are a raw mosaic (another app may have replaced the file with another format).
    if rec.source.id != source.id {
        rec.source = source;
        match &cfa {
            Some(cfa) if rec.raw.is_none() => {
                if let Some(def) = eng.demosaic_tools(cfa).first().copied() {
                    rec.raw = Some(RawBlock {
                        demosaic: rec.instance(def),
                        tools: vec![],
                    });
                    add_default_raw_tools(eng, &mut rec, raw_tools);
                }
            }
            Some(_) => {}
            None => rec.raw = None,
        }
    }
    if !saved {
        add_default_raw_tools(eng, &mut rec, raw_tools);
    }
    if plan.file_record.is_some() {
        let errors: Vec<String> = eng
            .validate(&rec)
            .into_iter()
            .filter_map(|i| match i {
                prism_core::Issue::Error { msg, .. } => Some(msg),
                prism_core::Issue::Advisory { .. } => None,
            })
            .collect();
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
    }
    Ok((size, rec))
}

/// Photo bytes the engine can't decode (a HEIC) decoded by `platform` at full size
/// ([`media::Media::decode_image`], at most `max_pixels`) as an sRGB source `id`; `None` when
/// it can't either.
fn platform_source(
    platform: &dyn media::Media,
    id: &SourceId,
    bytes: &[u8],
    max_pixels: u64,
) -> Result<Option<prism_core::io::SourceImage>, String> {
    let Some(t) = platform.decode_image(bytes, None, max_pixels)? else {
        return Ok(None);
    };
    let space = prism_core::ColorSpace::builtin("srgb").ok_or("no sRGB")?;
    let lut: Vec<f32> = (0..=255u8)
        .map(|v| space.transfer.decode(v as f64 / 255.0) as f32)
        .collect();
    let px = t
        .rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|p| {
            let c = |v: u8| lut[v as usize];
            [c(p[0]), c(p[1]), c(p[2]), p[3] as f32 / 255.0]
        })
        .collect();
    Ok(Some(prism_core::io::SourceImage::new(
        id.clone(),
        prism_core::util::hash_bytes(bytes),
        prism_core::Size::new(t.width, t.height),
        space.primaries,
        SourcePixels::Rgb(px),
    )))
}

/// What an open decodes, and with which record.
struct Plan {
    /// The bytes to decode: the file, or a re-editable export's original.
    bytes: Arc<Vec<u8>>,
    /// Their content key.
    id: SourceId,
    /// A re-editable export's own record (its original opens).
    file_record: Option<EditRecord>,
    /// The file is a re-editable export opened as its own JPEG: a kept record made for its
    /// original must not be applied to it.
    fallback: bool,
    /// The linked library photo opened as the original.
    linked: Option<FileHandle>,
    /// Why a re-editable export opens as a plain photo.
    notice: Option<String>,
}

impl Plan {
    /// The file itself.
    fn plain(bytes: Arc<Vec<u8>>, key: SourceId) -> Self {
        Self {
            bytes,
            id: key,
            file_record: None,
            fallback: false,
            linked: None,
            notice: None,
        }
    }

    /// A re-editable export opened as its own JPEG, saying why.
    fn fallback(bytes: Arc<Vec<u8>>, key: SourceId, notice: String) -> Self {
        Self {
            fallback: true,
            notice: Some(notice),
            ..Self::plain(bytes, key)
        }
    }

    /// The store the open reads: the record kept under the file's key `key` (see
    /// [`OpenStore`]).
    fn store<'a>(&'a self, inner: &'a dyn EditStore, key: &SourceId) -> OpenStore<'a> {
        OpenStore {
            inner,
            key: key.clone(),
            source: self.id.clone(),
            file_record: self.file_record.as_ref(),
            fallback: self.fallback,
        }
    }
}

/// What to open for the file `bytes` (content key `key`): a re-editable export's original
/// (embedded, or the linked library photo `find` finds) with the export's record, else the
/// file itself. A re-editable export that can't be used opens as its own JPEG, with a notice
/// saying why.
fn reeditable_original(bytes: Arc<Vec<u8>>, key: SourceId, find: Option<&FindOriginal>) -> Plan {
    // The reader is careful, but a panic in it (or the zstd decoder) must not lose the photo.
    let found = guard(
        || nd_export::read(&bytes),
        |p| format!("it crashed the reader ({p})"),
    );
    let fallback = |bytes, why: String| Plan::fallback(bytes, key.clone(), why);
    match found {
        Ok(None) => Plan::plain(bytes, key),
        Ok(Some(nd_export::Found::Embedded {
            original,
            source,
            record,
        })) => Plan {
            bytes: Arc::new(bytes[original].to_vec()),
            id: source,
            file_record: Some(record),
            fallback: false,
            linked: None,
            notice: None,
        },
        Ok(Some(nd_export::Found::Linked { source, record })) => {
            let Some(h) = find.and_then(|f| f(&source)) else {
                return fallback(
                    bytes,
                    "The original of this photo isn't in the library: opened the JPEG".into(),
                );
            };
            match h.read_bytes() {
                Err(e) => fallback(
                    bytes,
                    format!("The original of this photo couldn't be read ({e}): opened the JPEG"),
                ),
                Ok(b) if content_key(&b) != source => fallback(
                    bytes,
                    "The original of this photo changed since the export: opened the JPEG".into(),
                ),
                Ok(b) => Plan {
                    bytes: Arc::new(b),
                    id: source,
                    file_record: Some(record),
                    fallback: false,
                    linked: Some(h),
                    notice: None,
                },
            }
        }
        Err(e) => fallback(
            bytes,
            format!("This photo's Prism edits can't be used ({e}): opened the JPEG"),
        ),
    }
}

/// The edit store an open reads: the record kept under the file's own `key` (a library
/// entry's store ignores the key and gives the entry's).
/// - A re-editable export (`file_record` is its record): a kept record counts only if it
///   edits the same original (`source`); else the export's record does.
/// - A re-editable export opened as its own JPEG (`fallback`): a kept record counts only if
///   it edits this JPEG; one made for the original is not applied (it stays on disk until
///   the photo is edited).
/// - Any other file: the kept record, whatever it edits (another app may have changed the
///   file).
struct OpenStore<'a> {
    inner: &'a dyn EditStore,
    key: SourceId,
    source: SourceId,
    file_record: Option<&'a EditRecord>,
    fallback: bool,
}

impl EditStore for OpenStore<'_> {
    fn load(&self, _id: &SourceId) -> Result<Option<EditRecord>, IoError> {
        let kept = self.inner.load(&self.key)?;
        Ok(match (self.file_record, kept) {
            (Some(f), Some(k)) if k.source.id != self.source => Some(f.clone()),
            (Some(f), None) => Some(f.clone()),
            (None, Some(k)) if self.fallback && k.source.id != self.key => None,
            (_, kept) => kept,
        })
    }

    fn save(&self, _id: &SourceId, rec: &EditRecord) -> Result<(), IoError> {
        self.inner.save(&self.key, rec)
    }
}

/// Raw block tools a newly opened raw photo starts with (not one with saved edits). The
/// RAW panel's switches still take them off.
const DEFAULT_RAW_TOOLS: [&str; 1] = [VIGNETTE_CORRECTION];

/// Adds `tools` (some of [`DEFAULT_RAW_TOOLS`]: the Settings screen can leave Vignette
/// Correction out) to a new record's raw block (non-raw photos have none).
fn add_default_raw_tools(eng: &Engine, rec: &mut EditRecord, tools: &[&str]) {
    for &tool in tools {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        let missing = rec
            .raw
            .as_ref()
            .is_some_and(|r| r.tools.iter().all(|t| t.tool != def.id));
        if missing {
            let inst = rec.instance(def);
            if let Some(raw) = rec.raw.as_mut() {
                raw.tools.push(inst);
            }
        }
    }
}


/// Unedited record for press-and-hold "show original" at fit: an empty stack on the photo's
/// own raw block. The raw block stays as edited (demosaic and raw tools with their params):
/// it does the RGB conversion and the corrections the photo needs, and sharing it lets the
/// original reuse the edit's preview proxy.
fn original_fit_record(rec: &EditRecord) -> EditRecord {
    let mut orig = EditRecord::new(rec.source.clone());
    orig.working = rec.working;
    orig.output = rec.output.clone();
    orig.raw = rec.raw.clone();
    orig
}

/// `rec` with mask `mask` turned off: what press-and-hold shows in Mask mode.
fn without_mask(mut rec: EditRecord, mask: InstanceId) -> EditRecord {
    if let Some(m) = rec.find_mask_stack_mut(mask) {
        m.enabled = false;
    }
    rec
}

/// Content-only record for press-and-hold "show original" while zoomed: keeps geometry
/// transforms as-is so pixels line up at the exact on-screen location and zoom level, and
/// disables every non-geometry stack entry. The raw block stays as edited, as at fit.
fn original_zoomed_record(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let mut orig = rec.clone();
    for entry in &mut orig.stack {
        match entry {
            StackEntry::Tool(inst) => {
                let is_geometry = eng
                    .registry()
                    .tool(&inst.tool)
                    .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)));
                if !is_geometry {
                    inst.enabled = false;
                }
            }
            StackEntry::Masked(m) => {
                m.enabled = false;
            }
        }
    }
    orig
}

fn setup(s: &mut State, waker: Waker) {
    s.waker = Some(waker.clone());
    s.startup.set_waker(waker.clone());
    s.opened.set_waker(waker.clone());
    s.rendered.set_waker(waker.clone());
    s.proxy_upgrade.set_waker(waker.clone());
    s.tile_worker.set_waker(waker.clone());
    s.settle.set_waker(waker.clone());
    s.slow_render.set_waker(waker.clone());
    s.original_rendered.set_waker(waker.clone());
    s.curve_hist_req.set_waker(waker.clone());
    s.masks.set_waker(waker.clone());
    eyedropper::set_waker(s, waker.clone());
    s.exported.set_waker(waker.clone());
    s.lib.set_waker(waker);
    // A desktop scene may already have opened a photo on its own engine before setup runs;
    // starting a second one here would replace it out from under the photo.
    if s.engine.is_none() {
        s.startup.request((), |_| guard(make_engine, |e| e));
    }
}

fn poll(s: &mut State, clock: f64, tx: &mut Tx) -> bool {
    s.clock = clock;
    let mut changed = history::poll(s, tx);
    // A panel fling steps once a frame until it stops, or its panel changes or closes.
    if let Some(to) = s.panel_fling.step(clock, panel_view(s)) {
        tx.scroll_to_y("panel", to);
        if s.panel_fling.running() {
            tx.wake_after(Duration::ZERO);
        }
    }
    changed |= library_ui::poll(s, clock, tx);
    pending_guides::poll(s);
    // A matrix cell tap that no second tap turned into a reset opens the value dialog.
    if s.matrix_last_tap
        .as_ref()
        .is_some_and(|(_, t0, _)| clock - t0 > DOUBLE_TAP_WINDOW_SECS)
        && let Some((_, _, field)) = s.matrix_last_tap.take()
    {
        value_entry::open(s, field, clock);
        changed = true;
    }
    // A single photo tap that no second tap turned into a double-tap hides or shows the
    // controls; zoom and pan stay as they are.
    if s.pending_chrome_toggle
        .is_some_and(|t0| clock - t0 > DOUBLE_TAP_WINDOW_SECS)
    {
        s.pending_chrome_toggle = None;
        if can_toggle_chrome(s) && !s.holding_original && !s.hold_armed {
            s.chrome_hidden = !s.chrome_hidden;
            changed = true;
        }
    }
    // Step smooth double-tap / reset-zoom ease-out animation via GPU `Live` scale+offset
    // without rebuilding `view()` or issuing intermediate tile/fit renders per frame.
    if let Some(anim) = s.zoom_anim {
        let aspect = s.preview_aspect();
        // `view()` lays the baked baseline out against the CURRENT stage and aspect, so
        // re-clamp the baseline here before deriving the live offset. A panel toggle,
        // crop-view change or rotation mid-animation then keeps the live transform
        // aligned instead of jumping on a stale baseline.
        let (bz, bp) = s.zoom_baked.get();
        let stage = s.zoom.stage_size();
        let fit = s.zoom.fit_rect(stage[0], stage[1], aspect);
        s.zoom_baked
            .set((bz, s.zoom.clamp_pan(stage, fit[2] * bz, fit[3] * bz, bp)));
        let u = if anim.duration > 0.0 {
            ((clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if u >= 1.0 {
            s.zoom_anim = None;
            if anim.to_fit {
                s.zoom.reset();
                s.finish_unzoom();
            } else {
                s.zoom.zoom = anim.to_zoom;
                s.zoom.pan = anim.to_pan;
                s.zoom.reclamp(aspect);
            }
            tx.instant();
            changed = true;
        } else {
            let inv = 1.0 - u as f32;
            let ease = 1.0 - inv * inv * inv;
            let z = anim.from_zoom + (anim.to_zoom - anim.from_zoom) * ease;
            let pan = [
                anim.from_pan[0] + (anim.to_pan[0] - anim.from_pan[0]) * ease,
                anim.from_pan[1] + (anim.to_pan[1] - anim.from_pan[1]) * ease,
            ];
            s.zoom.zoom = z;
            s.zoom.pan = s.zoom.clamp_pan(stage, fit[2] * z, fit[3] * z, pan);
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        }
    }
    // Smooth ease-out photo stage & panel resize animation: when a panel opens, closes, or
    // switches height, or the controls hide or show, animate the photo layers via GPU `live_scale`/`live_offset` in lockstep
    // with the panel tween with zero per-frame re-renders; settle sharp tiles once done.
    let desired_panel_h = chrome_height(s);
    if (desired_panel_h - s.chrome_h_target).abs() > 0.5 {
        let cur_panel_h = if let Some(prev) = s.stage_anim {
            let u = if prev.duration > 0.0 {
                ((clock - prev.start_clock) / prev.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let e = Easing::EASE_OUT.eval(u as f32);
            prev.from_panel_h + (prev.to_panel_h - prev.from_panel_h) * e
        } else {
            s.chrome_h_target
        };
        let stage = s.zoom.stage_size();
        let cur_stage_h = if let Some(prev) = s.stage_anim {
            let u = if prev.duration > 0.0 {
                ((clock - prev.start_clock) / prev.duration).clamp(0.0, 1.0)
            } else {
                1.0
            };
            let e = Easing::EASE_OUT.eval(u as f32);
            prev.from_stage_h + (prev.to_stage_h - prev.from_stage_h) * e
        } else {
            stage[1]
        };
        let to_stage_h = (cur_stage_h + (cur_panel_h - desired_panel_h)).max(1.0);
        s.chrome_h_target = desired_panel_h;
        if s.has_preview && stage[0] > 0.0 && cur_stage_h > 0.0 {
            s.stage_anim = Some(StageAnim {
                start_clock: clock,
                duration: PANEL_ANIM_SECS,
                from_panel_h: cur_panel_h,
                to_panel_h: desired_panel_h,
                from_stage_h: cur_stage_h,
                to_stage_h,
                stage_w: stage[0],
            });
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        } else {
            s.stage_anim = None;
        }
        changed = true;
    } else if let Some(anim) = s.stage_anim {
        let u = if anim.duration > 0.0 {
            ((clock - anim.start_clock) / anim.duration).clamp(0.0, 1.0)
        } else {
            1.0
        };
        if u >= 1.0 {
            s.stage_anim = None;
            s.zoom.stage.set([anim.stage_w, anim.to_stage_h]);
            s.zoom.reclamp(s.preview_aspect());
            s.sync_zoom_live();
            changed = true;
        } else {
            s.sync_zoom_live();
            tx.wake_after(Duration::ZERO);
        }
    }
    // Auto-dismiss transient toast notifications after TOAST_DURATION_SECS.
    if let Some(toast) = &mut s.toast {
        match toast.expires_at {
            None => {
                toast.expires_at = Some(clock + TOAST_DURATION_SECS);
                tx.wake_after(Duration::from_secs_f64(TOAST_DURATION_SECS));
            }
            Some(exp) if clock >= exp => {
                s.toast = None;
                changed = true;
            }
            Some(exp) => {
                tx.wake_after(Duration::from_secs_f64((exp - clock).max(0.0)));
            }
        }
    }
    // An undo or redo that changed the guide list's length leaves the selection pointing at
    // another guide (or none): clear it.
    if s.guide_selected.is_some()
        && s.guided_open
            .and_then(|id| s.find_instance(id))
            .is_none_or(|i| pending_guides::shown(s, i).len() != s.guide_selected_len)
    {
        s.guide_selected = None;
        s.guide_flash_until = 0.0;
        changed = true;
    }
    // A guide picked in the Guided panel flashes: redraw every frame until it ends.
    if s.guide_flash_until > 0.0 {
        if clock >= s.guide_flash_until {
            s.guide_flash_until = 0.0;
        } else {
            tx.wake_after(Duration::ZERO);
        }
        changed = true;
    }
    // Opening or leaving a crop (tab switch, panel close, another tool) changes what the
    // preview shows without editing the record. The crop view frames its box
    // ([`crop_frame::keep_framed`]); any other view starts at fit, since the zoom was on
    // another frame. While zoomed the fit base is stale too, so refresh it first; pyramid
    // tiles are scheduled once that full frame lands.
    if s.has_preview && s.rec.is_some() && crop_view(s) != s.shown_crop_view {
        s.edit_rev += 1;
        // The crop view frames its box (`crop_frame`); entering or leaving it starts from
        // the fit view, so the rough crop below also applies after a zoomed crop view.
        let is_crop = |v: Option<CropView>| matches!(v, Some(CropView::Crop(_)));
        if (is_crop(crop_view(s)) || is_crop(s.shown_crop_view))
            && (s.zoom.is_zoomed() || s.zoom_anim.is_some())
        {
            s.clear_zoom();
        }
        if matches!(crop_view(s), Some(CropView::Crop(_))) {
            s.crop_framed = None;
            crop_frame::keep_framed(s, tx);
        }
        if s.zoom.is_zoomed() {
            s.render_fit(Quality::Final);
        } else {
            // Leaving a crop (closing the tool or opening another): show the crop from the
            // pixels on screen while the cropped frame renders (it may develop a finer
            // proxy, which takes a moment). A tab switch within the tool renders normally.
            let rough = match (crop_view(s), s.shown_crop_view) {
                (None, Some(CropView::Crop(id))) if panel_view(s) != PanelView::Tool(id) => {
                    s.show_rough_crop(id)
                }
                _ => false,
            };
            s.render_inner(Quality::Final, true, !rough);
        }
        changed = true;
    }
    // The crop view keeps its box framed after a resize or any other change of the box.
    if s.has_preview && crop_frame::keep_framed(s, tx) {
        changed = true;
    }
    // The crop view settled (no photo touch or panel control still held): clear the hold
    // so the zoom refresh below renders sharp tiles.
    if let Some(at) = s.crop_settle {
        if !matches!(crop_view(s), Some(CropView::Crop(_))) {
            s.crop_settle = None;
        } else if at.is_finite()
            && clock >= at
            && !history::gesture_live(s)
            && !s.zoom_gesture_active
            && s.zoom_anim.is_none()
        {
            s.crop_settle = None;
            changed = true;
        } else if at.is_finite() {
            tx.wake_after(Duration::from_secs_f64((at - clock).max(0.0)));
        }
    }
    // A zoomed view keeps its pan and visible tiles valid through stage changes (the panel
    // opening or closing) and frame changes. Re-clamp every frame; if any visible tile at
    // the current level is missing (and nothing is already rendering), schedule tiles.
    // While a zoom/pan gesture or animation (or stage resize animation) is active, defer all
    // tile scheduling until it ends.
    let mut zoom_refresh = false;
    if s.has_preview
        && s.zoom.is_zoomed()
        && s.crop_settle.is_none()
        && !s.zoom_gesture_active
        && s.zoom_anim.is_none()
        && s.stage_anim.is_none()
    {
        let aspect = s.preview_aspect();
        s.zoom.reclamp(aspect);
        if !s.holding_original
            && !s.hold_armed
            && !s.rendered.is_pending()
            && !s.tile_worker.is_busy()
            && s.base_is_current(crop_view(s))
            && !s.visible_tiles_fresh(tiles::TileNamespace::Edited)
        {
            zoom_refresh = true;
        }
    }
    if let Some(r) = s.startup.take() {
        changed = true;
        match r {
            Ok(eng) => s.set_engine(eng),
            Err(e) => s.show_toast(format!("GPU unavailable: {e}"), ToastKind::Error),
        }
    }
    // Drain Stage-1 embedded JPEG preview before `opened.take()` so Stage 1 always lands
    // cleanly ahead of `open_result` even when both finish between two `poll` ticks.
    let embedded = s
        .embedded_slot
        .lock()
        .unwrap_or_else(|p| p.into_inner())
        .take();
    if let Some(emb) = embedded {
        let current_open = s.open_gen.load(Ordering::SeqCst);
        if emb.open_gen == current_open
            && s.open_stage == OpenStage::None
            && emb.w > 0
            && emb.h > 0
            && !emb.rgba.is_empty()
        {
            changed = true;
            s.preview.set(emb.w, emb.h, emb.rgba);
            s.has_preview = true;
            s.frame_px = (emb.w, emb.h);
            s.base_frame_px = (emb.w, emb.h);
            s.embedded_open_gen = emb.open_gen;
            s.set_open_stage(OpenStage::Embedded);
        }
    }
    if let Some(r) = s.opened.take() {
        changed = true;
        s.open_result(r);
    }
    let tile_results = s.tile_worker.drain_completed();
    if !tile_results.is_empty() {
        changed = true;
        let current_open = s.open_gen.load(Ordering::SeqCst);
        let mut saw_interactive = false;
        let mut need_bg_fit_refresh = false;
        for res in tile_results {
            match res {
                Ok(batch) => {
                    if batch.open_gen != current_open || s.rec.is_none() {
                        continue;
                    }
                    if batch.ns == tiles::TileNamespace::Original
                        && !s.holding_original
                        && !s.hold_armed
                    {
                        continue;
                    }
                    // Guard against stale low-res coarse passes overwriting newer or
                    // target-level results, using (edit_rev, generation, level).
                    if batch.ns == tiles::TileNamespace::Edited {
                        let tag = (batch.edit_rev, batch.generation, batch.level);
                        if batch.is_coarse_pass {
                            if batch.edit_rev < s.edit_rev || tag <= s.last_committed_tile {
                                continue;
                            }
                        } else if batch.edit_rev < s.last_committed_tile.0
                            && batch.generation < s.last_committed_tile.1
                        {
                            continue;
                        }
                    }
                    if batch.quality == Quality::Interactive
                        && batch.is_visible
                        && !batch.is_coarse_pass
                    {
                        saw_interactive = true;
                    }
                    for tile in batch.tiles {
                        let slot = tiles::TileSlot {
                            ns: tile.key.ns,
                            crop_view: tile.key.crop_view,
                            frame_px: tile.frame_px,
                            level: tile.key.level,
                            tx: tile.key.tx,
                            ty: tile.key.ty,
                        };
                        s.tile_cache.stage(
                            slot,
                            tiles::StagedTile {
                                edit_rev: tile.key.edit_rev,
                                w: tile.w,
                                h: tile.h,
                                rgba: tile.rgba,
                                uv: tile.uv,
                                px_rect: tile.px_rect,
                            },
                        );
                    }
                    // Double-buffer swap: only promote staged tiles to the front buffer once
                    // EVERY visible tile for `(ns, crop_view, frame_px, level, edit_rev)` is
                    // ready, so an edit swaps the entire visible area in one atomic frame.
                    let vis_slots =
                        s.visible_tile_list(batch.ns, batch.crop_view, batch.frame_px, batch.level);
                    if s.tile_cache.visible_set_ready(&vis_slots, batch.edit_rev) {
                        let protected = s.visible_tile_slots(batch.ns);
                        let committed = s.tile_cache.commit_level_rev(
                            batch.ns,
                            batch.crop_view,
                            batch.frame_px,
                            batch.level,
                            batch.edit_rev,
                            &protected,
                            s.base_crop_view,
                            s.base_frame_px,
                            s.edit_rev,
                        );
                        if committed > 0 && batch.ns == tiles::TileNamespace::Edited {
                            if batch.is_visible {
                                let tag = (batch.edit_rev, batch.generation, batch.level);
                                if tag > s.last_committed_tile {
                                    s.last_committed_tile = tag;
                                }
                                if !batch.is_coarse_pass {
                                    s.last_zoom_final_ms = batch.elapsed_ms;
                                }
                            }
                            #[cfg(test)]
                            s.applied_tile_log.push((
                                batch.edit_rev,
                                batch.level,
                                batch.quality,
                                batch.is_coarse_pass,
                            ));
                            s.tile_cache.purge_older_edited_revs(
                                batch.crop_view,
                                batch.frame_px,
                                batch.edit_rev,
                            );
                            if !batch.is_coarse_pass
                                && batch.quality == Quality::Final
                                && batch.edit_rev == s.edit_rev
                                && s.fit_preview_rev < batch.edit_rev
                                && s.base_crop_view == batch.crop_view
                                && s.base_frame_px == batch.frame_px
                            {
                                need_bg_fit_refresh = true;
                            }
                        }
                    }
                }
                Err(e) => {
                    if s.gpu_lost() {
                        s.engine_lost();
                        break;
                    } else if s.engine.is_some() {
                        s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                    }
                }
            }
        }
        if need_bg_fit_refresh
            && s.zoom.is_zoomed()
            && !s.holding_original
            && !s.rendered.is_pending()
        {
            s.refresh_fit_in_background();
        }
        if saw_interactive
            && s.zoom.is_zoomed()
            && !s.tile_worker.is_busy()
            && !s.rendered.is_pending()
            && !s.holding_original
        {
            let generation = s.generation.load(Ordering::SeqCst);
            s.settle.request(generation, |g| g);
        }
        s.sync_render_indicator();
    }
    if let Some(r) = s.rendered.take() {
        changed = true;
        match r {
            Ok(p) => {
                // Only the current generation's pixels reach the preview, and only when
                // strictly higher `(generation, quality)` than already applied: a late
                // Quick or Interactive answer can never overwrite a Final frame.
                let current_gen = s.generation.load(Ordering::SeqCst);
                let newer_than_applied = (p.generation, p.quality) > s.applied_preview_tag;
                if p.generation == current_gen
                    && newer_than_applied
                    && s.rec.is_some()
                    && p.w > 0
                    && p.h > 0
                    && !p.rgba.is_empty()
                {
                    let same_geometry = s.has_preview
                        && p.frame_px == s.base_frame_px
                        && p.crop_view == s.base_crop_view;
                    // Fit-layer consistency guard: never advance the fit layer underneath to a
                    // newer `edit_rev` than tiles currently displayed above it for the same frame.
                    let fit_ahead_of_tiles = s.zoom.is_zoomed()
                        && same_geometry
                        && s.displayed_edited_tile_rev()
                            .is_some_and(|disp_rev| p.edit_rev > disp_rev);
                    let prev_stage = s.open_stage;
                    let landed_long_edge = p.w.max(p.h);
                    if !fit_ahead_of_tiles {
                        if p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                            s.frame_px = p.frame_px;
                            s.base_frame_px = p.frame_px;
                        }
                        s.preview.set(p.w, p.h, p.rgba);
                        s.has_preview = true;
                        s.applied_preview_tag = (p.generation, p.quality);
                        #[cfg(test)]
                        s.applied_fit_log
                            .push((p.generation, p.quality, landed_long_edge));
                        let _ = landed_long_edge;
                        if p.quality == Quality::Final {
                            // Never move back behind an edit that was deduped as
                            // preview-neutral (e.g. a crop-handle nudge while this Final
                            // was in flight); that would force a spurious re-render.
                            s.fit_preview_rev = s.fit_preview_rev.max(p.edit_rev);
                            if p.binned {
                                s.set_open_stage(OpenStage::Binned);
                                if prev_stage == OpenStage::Binned {
                                    s.last_fit_final_ms = p.elapsed_ms;
                                }
                            } else {
                                s.set_open_stage(OpenStage::Full);
                                s.last_fit_final_ms = if prev_stage < OpenStage::Full {
                                    p.stack_ms
                                } else {
                                    p.elapsed_ms
                                };
                            }
                        }
                        // The answer names what it actually rendered uncropped; never infer
                        // that from the newest request, which this answer may have superseded.
                        s.base_crop_view = p.crop_view;
                        s.base_rec = p.rec;
                    }
                    // When a Quick (~400 px) pass lands, immediately chain the full 1600 px
                    // Final render for the same generation while keeping the Quick pixels on
                    // screen until Final swaps in atomically.
                    if p.quality == Quality::Quick && !s.rendered.is_pending() {
                        s.request_fit_render(
                            p.generation,
                            Quality::Final,
                            p.crop_view,
                            p.edit_rev,
                            s.needs_full_proxy,
                            false,
                        );
                    }
                    if !s.rendered.is_pending() {
                        s.render_in_flight = None;
                    }
                    // Stage 2 landed -> start Stage 3 (full-quality proxy) in the background.
                    if p.quality == Quality::Final && p.binned && s.needs_full_proxy {
                        s.schedule_full_proxy_upgrade();
                    }
                    // Pre-render the unedited fit image in the background once per opened photo
                    // (once full quality is ready) so press-and-hold Original at fit is instant.
                    if p.quality == Quality::Final
                        && !s.needs_full_proxy
                        && s.has_preview
                        && !s.rendered.is_pending()
                        && s.hold_without().is_none()
                        && !s.original_fit_fresh()
                    {
                        s.schedule_original_fit();
                    }
                    // Keep pan valid whenever the frame, the stage (panel open/close) or
                    // the aspect changed, then schedule pyramid tiles against the new base.
                    if s.zoom.is_zoomed() && !s.zoom_anim.is_some_and(|a| a.to_fit) {
                        let aspect = s.preview_aspect();
                        s.zoom.reclamp(aspect);
                        if p.quality != Quality::Quick
                            && !s.holding_original
                            && !s.hold_armed
                            && (!same_geometry
                                || !s.visible_tiles_fresh(tiles::TileNamespace::Edited))
                        {
                            s.schedule_tiles(tiles::TileNamespace::Edited, p.quality);
                            zoom_refresh = false;
                        }
                    } else if p.quality == Quality::Interactive && !s.rendered.is_pending() {
                        // A control with no end flag (the colour picker) must not stay
                        // coarse: once its interactive frame is on screen and no newer
                        // render is in flight, a short pause renders the final frame.
                        s.settle.request(p.generation, |g| g);
                    }
                    s.sync_render_indicator();
                } else if !s.rendered.is_pending()
                    && s.render_in_flight.is_some_and(|g| g != current_gen)
                {
                    s.clear_render_busy();
                }
            }
            Err(e) => {
                s.last_preview_render = None;
                if !s.rendered.is_pending() {
                    s.clear_render_busy();
                }
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
    }
    // Stage 3 (full-quality preview proxy) completion.
    if let Some(r) = s.proxy_upgrade.take() {
        changed = true;
        match r {
            Ok(up) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if up.open_gen == current_open && s.rec.is_some() {
                    s.needs_full_proxy = false;
                    let p = up.preview;
                    if up.edit_rev == s.edit_rev
                        && up.crop_view == crop_view(s)
                        && p.w > 0
                        && p.h > 0
                        && !p.rgba.is_empty()
                    {
                        let same_geometry = s.has_preview
                            && p.frame_px == s.base_frame_px
                            && p.crop_view == s.base_crop_view;
                        let fit_ahead_of_tiles = s.zoom.is_zoomed()
                            && same_geometry
                            && s.displayed_edited_tile_rev()
                                .is_some_and(|disp_rev| p.edit_rev > disp_rev);
                        if !fit_ahead_of_tiles {
                            if p.frame_px.0 > 0 && p.frame_px.1 > 0 {
                                s.frame_px = p.frame_px;
                                s.base_frame_px = p.frame_px;
                            }
                            s.preview.set(p.w, p.h, p.rgba);
                            s.has_preview = true;
                            s.fit_preview_rev = s.fit_preview_rev.max(p.edit_rev);
                            s.base_crop_view = p.crop_view;
                            s.base_rec = p.rec;
                        }
                        s.last_fit_final_ms = p.stack_ms;
                        s.set_open_stage(OpenStage::Full);
                        // Refresh original_fit at full quality if none cached yet (or if a
                        // binned original_fit was cached during a Stage-2 hold).
                        if !s.holding_original
                            && s.hold_without().is_none()
                            && !s.original_fit_fresh()
                        {
                            s.schedule_original_fit();
                        }
                    } else {
                        // Edits landed while Stage 3 built the full-quality proxy: do NOT
                        // overwrite the screen with stale unedited pixels. The full proxy is
                        // now warm, so re-render the current edited record onto it cleanly.
                        s.render(Quality::Final);
                    }
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else {
                    s.needs_full_proxy = false;
                    if s.engine.is_some() {
                        s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                    }
                }
            }
        }
    }
    if let Some(r) = s.original_rendered.take() {
        changed = true;
        match r {
            Ok(p) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if p.generation == s.original_gen.load(Ordering::SeqCst)
                    && p.open_gen == current_open
                    && s.rec.is_some()
                    && p.w > 0
                    && p.h > 0
                    && !p.rgba.is_empty()
                {
                    let px = s
                        .original_fit
                        .as_ref()
                        .map(|c| c.pixels.clone())
                        .unwrap_or_default();
                    px.set(p.w, p.h, p.rgba);
                    s.original_fit = Some(CachedOriginalFit {
                        pixels: px,
                        open_gen: p.open_gen,
                        raw: s.original_raw.clone(),
                        without: s.original_without,
                        #[cfg(test)]
                        frame_px: p.frame_px,
                    });
                }
                if !s.original_rendered.is_pending() {
                    s.clear_original_busy();
                }
            }
            Err(e) => {
                if !s.original_rendered.is_pending() {
                    s.clear_original_busy();
                }
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Render failed: {e}"), ToastKind::Error);
                }
            }
        }
    }
    // Drain completed off-UI-thread curve histogram render.
    if let Some(r) = s.curve_hist_req.take() {
        // With a newer request still running, this answer is not the in-flight key's.
        let key = if s.curve_hist_req.is_pending() {
            None
        } else {
            s.curve_hist_in_flight.take()
        };
        match r {
            Ok(out) => {
                let current_open = s.open_gen.load(Ordering::SeqCst);
                if out.open_gen == current_open && s.rec.is_some() {
                    s.curve_histograms.insert(
                        (out.id, out.is_pending),
                        CachedCurveHist {
                            open_gen: out.open_gen,
                            prefix_sig: out.prefix_sig,
                            hist: out.hist,
                        },
                    );
                    #[cfg(test)]
                    {
                        s.curve_hist_renders += 1;
                    }
                    changed = true;
                }
            }
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                changed = true;
            }
            // The histogram is an aid, not an error to report: the curve draws without one,
            // and the same prefix is not retried until something below the curve changes. A
            // size mismatch is only a miss: the next poll asks again.
            Err(e) => {
                if key.is_some() && e != HIST_SIZE_MISMATCH {
                    s.curve_hist_failed = key;
                }
            }
        }
    }
    // Request an upstream curve histogram off the UI thread when a curve tool panel is open
    // and its cached histogram is missing or stale (an edit landed below the curve instance).
    // Not while a photo opens: `open_gen` is already the new photo's, but `rec` is still the
    // old one, whose source the open worker is releasing.
    if let PanelView::Tool(id) = panel_view(s)
        && !s.open_in_flight
        && let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref())
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(&inst.tool)
        && tool_has_curves(def)
    {
        let pending = s.pending_place(id);
        let is_pending = pending.is_some();
        let open_gen = s.open_gen.load(Ordering::SeqCst);
        let sig = s.prefix_sig(&eng, rec, &inst, pending);
        let fresh = s
            .curve_histograms
            .get(&(id, is_pending))
            .is_some_and(|c| c.open_gen == open_gen && c.prefix_sig == sig);
        let key = Some((open_gen, id, is_pending, sig));
        let in_flight = s.curve_hist_in_flight == key;
        let failed = s.curve_hist_failed == key;
        if !fresh && !in_flight && !failed {
            #[cfg(test)]
            {
                s.curve_hist_requests += 1;
            }
            let rec_clone = rec.clone();
            let lock = s.render_lock.clone();
            let open_gens = s.open_gen.clone();
            let binned = s.needs_full_proxy;
            s.curve_hist_in_flight = Some((open_gen, id, is_pending, sig));
            s.curve_hist_req.request((), move |_| {
                guard(
                    move || {
                        if open_gens.load(Ordering::SeqCst) != open_gen {
                            return Err("superseded".into());
                        }
                        let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                        if open_gens.load(Ordering::SeqCst) != open_gen {
                            return Err("superseded".into());
                        }
                        let hist =
                            render_curve_histogram(&eng, &rec_clone, &inst, pending, binned)?;
                        Ok(CurveHistOut {
                            open_gen,
                            id,
                            is_pending,
                            prefix_sig: sig,
                            hist,
                        })
                    },
                    |e| e,
                )
            });
        }
    }
    if s.slow_render.take().is_some() && s.has_preview && s.any_render_in_flight() {
        s.show_render_indicator = true;
        changed = true;
    }
    if let Some(generation) = s.settle.take() {
        // No interactive frame replaced this gesture's newest one within the pause, so it
        // ended without reporting (the colour picker has no end flag): render the final.
        changed = true;
        if generation == s.generation.load(Ordering::SeqCst) && s.rec.is_some() {
            history::gesture_settled(s);
            s.render(Quality::Final);
        }
    }
    if let Some(r) = s.exported.take() {
        changed = true;
        // A photo closed while this export rendered is no longer needed once it lands.
        s.export_source = None;
        let closed = std::mem::take(&mut s.closed_export);
        match r {
            Ok(out) => {
                let saved = format!("Exported {} to {}", out.name, out.location);
                match out.notice {
                    Some(n) => {
                        let kind = if n.warning {
                            ToastKind::Error
                        } else {
                            ToastKind::Info
                        };
                        s.show_toast(format!("{saved}. {}", n.text), kind)
                    }
                    None => s.show_toast(saved, ToastKind::Info),
                }
            }
            Err(e) => {
                if s.gpu_lost() {
                    s.engine_lost();
                } else if s.engine.is_some() {
                    s.show_toast(format!("Export failed: {e}"), ToastKind::Error);
                }
                // No engine: it was already lost and dropped; this error is stale.
            }
        }
        // Unless a photo opened since (its open released these pixels) or one is opening.
        if closed && s.rec.is_none() && !s.open_in_flight {
            s.free_sources(s.open_gen.load(Ordering::SeqCst));
        }
    }
    if zoom_refresh && !s.rendered.is_pending() && !s.tile_worker.is_busy() {
        s.schedule_tiles(tiles::TileNamespace::Edited, Quality::Final);
        changed = true;
    }
    changed |= eyedropper::poll(s, tx);
    changed | masks::poll(s, tx)
}

// ── edits ───────────────────────────────────────────────────────────

/// The topmost instance of `tool` in the place being edited.
fn topmost(s: &State, tool: &ToolId) -> Option<InstanceId> {
    let entries = place(s).entries(s.rec.as_ref()?);
    entries.iter().rev().find_map(|e| match e {
        StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
        _ => None,
    })
}

/// Selects the topmost instance of `tool` if it is already in the place being edited, closes
/// its panel if it already owns the open panel, or opens a pending (not-yet-added) instance at
/// defaults. A pending tool is only inserted on its first real parameter change.
fn tap_tool(s: &mut State, tool: &ToolId) {
    let again = tool.clone();
    if pending_guides::hold(s, move |s| tap_tool(s, &again)) {
        return;
    }
    let open = match panel_view(s) {
        PanelView::Tool(id) => Some(id),
        _ => None,
    };
    let own = topmost(s, tool).or_else(|| {
        let pending = s.pending.as_ref()?;
        (&pending.tool == tool).then_some(pending.id)
    });
    if own.is_some() && own == open {
        s.clear_pending();
        s.set_selected(None);
        return;
    }
    open_tool(s, tool);
    s.close_other_panels();
}

/// Opens the topmost instance of `tool` in the place being edited, or a pending one.
fn open_tool(s: &mut State, tool: &ToolId) {
    let Some(next_id) = s.rec.as_ref().map(|r| r.next_id) else {
        return;
    };
    s.clear_pending();
    if let Some(id) = topmost(s, tool) {
        s.set_selected(Some(id));
        return;
    }
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool) else {
        return;
    };
    // Reserve the next available InstanceId without mutating `rec.next_id` until commit:
    // widget keys, `wheel_selection`, and active drag closures keep the same id across
    // promotion into the stack so an active drag never drops mid-gesture.
    s.set_pending(Some(Instance {
        id: InstanceId(next_id),
        tool: def.id.clone(),
        tool_version: def.version,
        enabled: true,
        params: def.default_params(),
        opacity: 1.0,
        blend: Blend::default(),
        name: None,
    }));
    s.set_selected(None);
}

/// Commits a new default instance of `tool` to the place being edited, where its tool belongs,
/// and opens it (the "+" in a tool header). Opening a tool from the tool bar stays pending
/// instead ([`tap_tool`]).
fn add_tool(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    s.clear_pending();
    let mut new_id = None;
    let place = place(s);
    s.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        new_id = Some(inst.id);
        place.insert(&eng, rec, inst);
    });
    s.set_selected(new_id);
    s.close_other_panels();
}

/// Moves entry `id` among the entries of `place` to `target_idx` (0 = first-applied / bottom,
/// `len - 1` = last-applied / top). Validates the proposed stack against [`Engine::validate`]
/// and refuses invalid moves (raw block entries, input-kind violations, or any
/// `Issue::Error`) with a transient toast. Valid moves trigger exactly one [`Quality::Final`] render.
fn reorder_entry(s: &mut State, place: Place, id: InstanceId, target_idx: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    // Raw block entries (demosaic and mosaic tools) are fixed at the bottom.
    if let Some(raw) = &rec.raw
        && (raw.demosaic.id == id || raw.tools.iter().any(|t| t.id == id))
    {
        s.show_toast("RAW entries stay at the bottom", ToastKind::Error);
        return false;
    }
    let mut candidate = rec.clone();
    let Some(entries) = place.entries_mut(&mut candidate) else {
        return false;
    };
    let Some(from) = entries.iter().position(|e| e.id() == id) else {
        return false;
    };
    let to = target_idx.min(entries.len() - 1);
    if from == to {
        return false;
    }
    let entry = entries.remove(from);
    entries.insert(to, entry);
    let issues = eng.validate(&candidate);
    if let Some(msg) = issues.iter().find_map(|i| match i {
        Issue::Error { msg, .. } => Some(msg.clone()),
        Issue::Advisory { .. } => None,
    }) {
        s.show_toast(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.edit(Quality::Final, |rec| {
        rec.stack = candidate.stack;
    });
    true
}

fn toggle_entry(s: &mut State, id: InstanceId) {
    if s.pending.as_ref().is_some_and(|p| p.id == id) {
        return;
    }
    if s.rec
        .as_ref()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::toggle_layer(s, id);
    }
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id) {
            i.enabled = !i.enabled;
        } else if let Some(m) = rec.find_mask_stack_mut(id) {
            m.enabled = !m.enabled;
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
    s.curve_selection.retain(|(instance, _), _| *instance != id);
    s.band_selection.retain(|(instance, _), _| *instance != id);
    s.curve_histograms
        .retain(|(instance, _), _| *instance != id);
    s.tabs.remove(&id);
    fn remove(entries: &mut Vec<StackEntry>, id: InstanceId) {
        entries.retain(|e| e.id() != id);
        for e in entries {
            if let StackEntry::Masked(m) = e {
                remove(&mut m.entries, id);
            }
        }
    }
    s.edit(Quality::Final, |rec| remove(&mut rec.stack, id));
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

/// The list holding entry `id`: a mask's entries, the stack, or (for a pending instance) those
/// of `place`.
fn entries_with(rec: &EditRecord, place: Place, id: InstanceId) -> &[StackEntry] {
    fn walk(entries: &[StackEntry], id: InstanceId) -> Option<&[StackEntry]> {
        if entries.iter().any(|e| e.id() == id) {
            return Some(entries);
        }
        entries.iter().find_map(|e| match e {
            StackEntry::Masked(m) => walk(&m.entries, id),
            StackEntry::Tool(_) => None,
        })
    }
    walk(&rec.stack, id).unwrap_or_else(|| place.entries(rec))
}

/// The instances of `tool` in one list of entries, bottom (first-applied) to top, each with
/// its 1-based position in that list.
fn tool_instances<'a>(entries: &'a [StackEntry], tool: &ToolId) -> Vec<(usize, &'a Instance)> {
    entries
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match e {
            StackEntry::Tool(inst) if &inst.tool == tool => Some((i + 1, inst)),
            _ => None,
        })
        .collect()
}

/// The instances of `inst`'s tool where it is, first-applied first, each with its 1-based
/// position there: among its mask's layers for a layer's source, else in its list of entries.
fn siblings<'a>(rec: &'a EditRecord, place: Place, inst: &Instance) -> Vec<(usize, &'a Instance)> {
    if let Some((m, _)) = masks::layer(rec, inst.id) {
        let layers = m.mask.layers.iter().enumerate();
        return layers
            .filter(|(_, l)| l.source.tool == inst.tool)
            .map(|(i, l)| (i + 1, &l.source))
            .collect();
    }
    tool_instances(entries_with(rec, place, inst.id), &inst.tool)
}

/// An instance's display name: the user's own name when set ([`Instance::name`]), else
/// [`default_instance_name`].
fn instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    match inst
        .name
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty())
    {
        Some(name) => name.to_string(),
        None => default_instance_name(eng, rec, inst),
    }
}

/// The name an instance shows without one of its own: the tool name, numbered "Basic · 2" (in
/// the order they apply) when the stack (or the mask it is in) holds several instances of the
/// tool.
fn default_instance_name(eng: &Engine, rec: &EditRecord, inst: &Instance) -> String {
    let base = eng
        .registry()
        .tool(&inst.tool)
        .map(|d| d.name.clone())
        .unwrap_or_else(|| inst.tool.0.clone());
    let siblings = siblings(rec, Place::Stack, inst);
    match siblings.iter().position(|(_, i)| i.id == inst.id) {
        Some(n) if siblings.len() > 1 => format!("{base} · {}", n + 1),
        _ => base,
    }
}

/// Opens instance `id` in the tool panel (dropping an untouched pending instance), or the mask
/// layer it is the source of.
fn switch_instance(s: &mut State, id: InstanceId) {
    s.instance_menu = false;
    if s.rec
        .as_ref()
        .is_some_and(|r| masks::layer(r, id).is_some())
    {
        return masks::open_layer(s, id);
    }
    s.clear_pending();
    s.set_selected(Some(id));
    s.close_other_panels();
}

/// Deletes instance `id` from the instance dropdown. When it was the open instance, the panel
/// moves to the nearest remaining instance of the same tool (by stack position, the one below
/// on a tie), or, when none remain, to a fresh pending instance (a mask layer's panel closes).
fn delete_instance(s: &mut State, id: InstanceId) {
    let Some(rec) = s.rec.as_ref() else { return };
    if masks::layer(rec, id).is_some() {
        return masks::delete_layer(s, id);
    }
    let entries = entries_with(rec, Place::Stack, id);
    let Some(from) = entries.iter().position(|e| e.id() == id) else {
        return;
    };
    let StackEntry::Tool(inst) = &entries[from] else {
        return;
    };
    let tool = inst.tool.clone();
    let was_open = s.pending.is_none() && s.selected == Some(id);
    let nearest = tool_instances(entries, &tool)
        .into_iter()
        .filter(|(_, i)| i.id != id)
        .min_by_key(|&(pos, _)| ((pos - 1).abs_diff(from), pos - 1 > from))
        .map(|(_, i)| i.id);
    remove_entry(s, id);
    if nearest.is_none() {
        s.instance_menu = false;
    }
    if was_open {
        match nearest {
            Some(next) => {
                s.set_selected(Some(next));
            }
            None => {
                open_tool(s, &tool);
                s.close_other_panels();
            }
        }
    }
}

// ── schema-driven controls ──────────────────────────────────────────

/// Address of one number inside a (possibly nested) parameter value.
#[derive(Clone, Debug, PartialEq)]
enum Seg {
    Key(String),
    Index(usize),
    Comp(usize),
    /// The strength of the mask layer the instance is the source of: a number beside the
    /// instance's parameters, edited by the same controls.
    Density,
}

fn set_at(v: &mut ParamValue, path: &[Seg], x: f32) {
    use ParamValue as V;
    match (v, path) {
        (V::Float(f), []) => *f = x,
        (V::Int(i), []) => *i = x.round() as i32,
        (V::Bool(b), []) => *b = x > 0.5,
        (V::Enum(e), []) => *e = x.max(0.0) as usize,
        (V::Range(r), [Seg::Comp(c)]) => *[&mut r.lo, &mut r.hi, &mut r.feather][*c] = x,
        // A hue is an angle: 360° is stored as 0°, the default, not as a change.
        (V::Wheel(w), [Seg::Comp(0)]) => w.hue = x.rem_euclid(360.0),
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
    if let [Seg::Density] = path {
        return masks::layer(s.rec.as_ref()?, id).map(|(_, l)| l.density);
    }
    let [Seg::Key(key), rest @ ..] = path else {
        return None;
    };
    s.shown_params(id)?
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
        .filter_map(|s| match s {
            Seg::Key(k) => Some(PathSeg::Key(k.clone())),
            Seg::Index(i) | Seg::Comp(i) => Some(PathSeg::Index(*i)),
            Seg::Density => None,
        })
        .collect();
    (ParamPath(schema), &path[n..])
}

/// Geometry edits whose linked values the tool's `on_change` cannot write, applied to the
/// same params so they land in the same edit (one undo step):
/// - A Scale reset to 100 (double-tap; a drag through 100 is not a reset) must refit at
///   once, but `on_change` cannot rewrite the changed value. Re-running the unchanged
///   crop-rect path lets Constrain write the fit.
/// - The first guide (list empty → non-empty) zeroes manual Vertical, Horizontal and Rotate
///   (Straighten follows Rotate), Lightroom-style. `on_change` cannot see the previous list.
///   Clearing guides does not restore them; Undo does.
///
/// Constrain crop is never turned on here: it follows its switch alone.
fn geometry_follow_ups(
    def: &ToolDef,
    before: &Params,
    params: &mut Params,
    ctx: &Ctx,
    schema: &ParamPath,
    quality: Quality,
) {
    if def.id.0 != "builtin.geometry" {
        return;
    }
    let apply = |params: &mut Params, path: &str, v: ParamValue| {
        let _ = def.apply_param(params, ctx, &ParamPath::parse(path), v);
    };
    let has_guides = |p: &Params| matches!(p.get_at("geometry.guides"), Some(ParamValue::List(l)) if !l.is_empty());
    if quality != Quality::Interactive
        && schema.is("geometry.scale")
        && params.get_at_as::<f32>("geometry.scale") == Some(100.0)
        && let Some(rect) = params.get_at("crop.rect").cloned()
    {
        apply(params, "crop.rect", rect);
    } else if schema.is("geometry.guides") && !has_guides(before) && has_guides(params) {
        for key in [
            "geometry.vertical",
            "geometry.horizontal",
            "geometry.rotate",
        ] {
            apply(params, key, ParamValue::Float(0.0));
        }
    }
}

/// The one way the app changes a tool value: `edit` gets a copy of the value at `path`'s
/// schema address, and the result is written through the core, which validates it and runs
/// the tool's `on_change` once (so linked values, like Straighten and Geometry › Rotate,
/// follow). A committed instance goes through [`Engine::set_param`]; the pending tool (not
/// in the stack yet) through [`ToolDef::apply_param`], and it is promoted into its place
/// ([`Place::insert`]) only when that really changes its params. A refused value
/// changes nothing.
fn write_param(
    s: &mut State,
    id: InstanceId,
    path: &[Seg],
    quality: Quality,
    edit: impl FnOnce(&mut ParamValue),
) {
    // Unapplied guides stay the newest change: another value change (in the Guided panel,
    // Constrain crop) applies them first, as their own undo step ([`pending_guides`]).
    // Applying takes them before it writes, so this does not recurse.
    if let Some(p) = s.guides_pending.take() {
        pending_guides::apply(s, p.instance, &p.guides);
    }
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
        let place = place(s);
        let Some(ctx) = s.tool_ctx_cached(&eng, rec, pending, Some(place)) else {
            return;
        };
        let mut inst = pending.clone();
        if def
            .apply_param(&mut inst.params, &ctx, &schema, value)
            .is_err()
        {
            return;
        }
        geometry_follow_ups(
            def,
            &pending.params,
            &mut inst.params,
            &ctx,
            &schema,
            quality,
        );
        white_balance::settle(def, &ctx, &schema, &mut inst.params);
        if inst.params == pending.params {
            // Not a real change (double-tapping a default control): stay pending.
            return;
        }
        s.promote_pending(id);
        s.edit(quality, |rec| {
            rec.next_id = rec.next_id.max(inst.id.0 + 1);
            place.insert(&eng, rec, inst);
        });
        return;
    }
    // Validate and apply on a copy first: a refused value must not clear the warning, bump
    // the edit revision, or start a render. Reuse the cached input Ctx (which only depends on
    // stack entries before `id`) so continuous geometry drags avoid re-planning on the UI thread.
    let Some(inst) = rec.find(id) else {
        return;
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return;
    };
    let mut params = inst.params.clone();
    if def.callbacks.on_change.is_some() {
        let Some(ctx) = s.tool_ctx_cached(&eng, rec, inst, None) else {
            return;
        };
        if def.apply_param(&mut params, &ctx, &schema, value).is_err() {
            return;
        }
        geometry_follow_ups(def, &inst.params, &mut params, &ctx, &schema, quality);
        white_balance::settle(def, &ctx, &schema, &mut params);
    } else {
        let mut next = rec.clone();
        if eng.set_param(&mut next, id, &schema, value).is_err() {
            return;
        }
        params = match next.find(id) {
            Some(i) => i.params.clone(),
            None => return,
        };
    }
    if quality == Quality::Interactive && params == inst.params {
        // Clamped or snapped to the exact current value during a drag: skip redundant render.
        return;
    }
    // Even an unchanged Final value re-renders: a gesture's release asks for the Final frame.
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id) {
            inst.params = params;
        }
    });
}

/// Sets one number: a scalar parameter, or a component of a Range, Wheel, Point, Rect…
fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32, quality: Quality) {
    if let [Seg::Density] = path {
        return masks::set_density(s, id, x, quality);
    }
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
            Seg::Density => "#density".into(),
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
            Seg::Density => "#density".into(),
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

/// Formats a value using only its unit. Slider labels go through [`slider_text`], which also
/// looks at the schema range.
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

/// A slider's value label, following the schema's unit, step and range. Units with a fixed
/// precision keep it (whole kelvin and percent, one decimal for degrees and source pixels,
/// two for stops so "+0.35 EV" stays legible). A unitless slider shows whole numbers, like
/// Lightroom's "22", when its step is whole (Int sliders pass 1) or its range is both
/// integral and wide (`-100..100`, `0..100`, `1..64`). Narrow continuous ranges (`0..1`
/// blends, `0.5..10` radii) keep decimals, where they carry information.
fn slider_text(v: f32, unit: Unit, range: (f32, f32), step: f32) -> String {
    let whole_step = step >= 1.0 && step.fract() == 0.0;
    let whole_range =
        (range.1 - range.0) >= 10.0 && range.0.fract() == 0.0 && range.1.fract() == 0.0;
    match unit {
        Unit::None if whole_step || whole_range => format!("{v:.0}"),
        _ => unit_text(v, unit),
    }
}

/// Builds controls for one instance's parameters.
struct Ctl<'a> {
    k: &'a Kit,
    id: InstanceId,
    width: f32,
    /// Device pixels per point, for widgets that bake pixels (the colour wheel).
    scale: f32,
    /// Slider rows' track zone ([`slider_track_h`]).
    track_h: f32,
    state: &'a State,
}

impl Ctl<'_> {
    fn group(&self, label: &str, items: Vec<El>) -> El {
        let t = tok::theme(true);
        let mut c = col().w_full().child(
            text(label.to_string())
                .font(type_::SECTION)
                .color(t.text_secondary)
                .h(SECTION_H),
        );
        for i in items {
            c = c.child(i);
        }
        c
    }

    /// The Geometry tab's entry to Guided Upright: a full-width row, like the RAW panel's
    /// Lens profiles row, that opens the Guided panel ([`guided_panel`]). While the instance
    /// has guides, a dot like the tool row's in-use dot sits beside its name.
    fn guided_row(&self, inst: &Instance) -> El {
        let id = self.id;
        let t = tok::theme(true);
        let guides = instance_guides(inst);
        let shown = guides.iter().filter(|g| g.enabled).count();
        let detail = match (guides.len(), shown) {
            (0, _) => "Draw lines that should be straight".to_string(),
            (1, 1) => "1 guide".to_string(),
            (n, m) if n == m => format!("{n} guides"),
            (n, m) => format!("{n} guides, {} hidden", n - m),
        };
        row()
            .key(format!("guides-open-{}", id.0))
            .w_full()
            .h(STACK_ROW_H)
            .px(4.0)
            .gap(10.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .label(format!("Guided Upright, {detail}"))
            .child(icon(self.state, "ui:edit", 20.0).a11y_hidden())
            .child(
                col()
                    .grow(1.0)
                    .min_w(0.0)
                    .a11y_hidden()
                    .child(
                        row()
                            .gap(6.0)
                            .center_y()
                            .child(text("Guided Upright").font(type_::BODY).color(t.text))
                            .children((!guides.is_empty()).then(|| {
                                el().key(format!("guides-dot-{}", id.0))
                                    .size(8.0, 8.0)
                                    .radius(4.0)
                                    .fill(tok::accent(0, true))
                            })),
                    )
                    .child(
                        text(detail)
                            .font(type_::LABEL)
                            .color(t.text_secondary)
                            .truncate(),
                    ),
            )
            .on_press(move |s: &mut State| open_guided(s, id))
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
                .filter(|f| !f.hidden)
                .map(|f| {
                    let v = map
                        .get(&f.key)
                        .cloned()
                        .unwrap_or_else(|| f.kind.default_value());
                    let path = vec![Seg::Key(tab.key.clone()), Seg::Key(f.key.clone())];
                    (f.label.clone(), f.kind.clone(), v, path)
                })
                .collect();
            let mut out = self.children(&[Seg::Key(tab.key.clone())], items);
            if tab.key == "geometry" {
                out.insert(0, self.guided_row(inst));
            }
            return out;
        }
        let shown = self.state.shown_params(self.id);
        let params = shown.as_deref().unwrap_or(&inst.params);
        // White Balance's sliders are centred on the photo's as-shot values.
        let wb_ctx = white_balance::is_white_balance(&inst.tool)
            .then(|| self.state.instance_ctx(self.id))
            .flatten();
        let items = def
            .params
            .iter()
            .filter(|spec| !spec.hidden)
            .map(|spec| {
                let v = params
                    .value(&spec.key)
                    .cloned()
                    .unwrap_or_else(|| spec.kind.default_value());
                let mut kind = spec.kind.clone();
                if let (Some(ctx), ParamKind::Float { default, .. }) = (&wb_ctx, &mut kind)
                    && let Some(d) = white_balance::slider_default(def, ctx, &spec.key)
                {
                    *default = d;
                }
                (
                    spec.label.clone(),
                    kind,
                    v,
                    vec![Seg::Key(spec.key.clone())],
                )
            })
            .collect();
        self.children(&[], items)
    }

    /// Controls for one parameter list (a tool's top level, a struct's fields or a list's
    /// items). Wheels and curves are each collected into one selector-driven group; sibling
    /// struct sections are separated by thin horizontal dividers; everything else keeps its
    /// schema order.
    fn children(
        &self,
        parent: &[Seg],
        items: Vec<(String, ParamKind, ParamValue, Vec<Seg>)>,
    ) -> Vec<El> {
        let t = tok::theme(true);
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
        let curves: Vec<widgets::CurveEntry> = items
            .iter()
            .filter_map(|(label, kind, value, path)| {
                let ParamKind::Curve { default, periodic } = kind else {
                    return None;
                };
                let ParamValue::Curve(c) = value else {
                    return None;
                };
                let key = match path.last() {
                    Some(Seg::Key(k)) => k.clone(),
                    _ => label.clone(),
                };
                Some(widgets::CurveEntry {
                    key,
                    label: label.clone(),
                    value: c.clone(),
                    default: default.clone(),
                    periodic: *periodic,
                    path: path.clone(),
                })
            })
            .collect();
        let mut out = Vec::new();
        if wheels.len() >= 2 {
            out.push(widgets::wheel_group(
                self.state,
                self.id,
                parent,
                &wheels,
                self.width,
                self.scale,
                panel_room(self.state),
            ));
        }
        if curves.len() >= 2 {
            out.push(widgets::curve_group(
                self.state,
                self.id,
                parent,
                &curves,
                self.width,
                self.scale,
                panel_room(self.state),
            ));
        }
        // Crop & Rotate combines `crop.aspect` and `crop.orientation` into one compact picker.
        let crop_aspect_pair = if matches!(parent, [Seg::Key(k)] if k == "crop") {
            let aspect = items.iter().find_map(|(_, kind, value, path)| {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "aspect")
                    && let (ParamKind::Enum { options, .. }, ParamValue::Enum(i)) = (kind, value)
                {
                    Some((path.clone(), options.clone(), *i))
                } else {
                    None
                }
            });
            let orient = items.iter().find_map(|(_, kind, value, path)| {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "orientation")
                    && let (ParamKind::Enum { options, .. }, ParamValue::Enum(i)) = (kind, value)
                {
                    Some((path.clone(), options.clone(), *i))
                } else {
                    None
                }
            });
            aspect.zip(orient)
        } else {
            None
        };
        for (label, kind, value, path) in items {
            if wheels.len() >= 2 && matches!(kind, ParamKind::Wheel { .. }) {
                continue;
            }
            if curves.len() >= 2 && matches!(kind, ParamKind::Curve { .. }) {
                continue;
            }
            if let Some(((ap, ao, ai), (op, oo, oi))) = &crop_aspect_pair {
                if matches!(path.last(), Some(Seg::Key(k)) if k == "aspect") {
                    out.push(widgets::aspect_picker(
                        self.state, self.id, ap, ao, *ai, op, oo, *oi,
                    ));
                    continue;
                }
                if matches!(path.last(), Some(Seg::Key(k)) if k == "orientation") {
                    continue;
                }
            }
            if matches!(kind, ParamKind::Struct { .. }) && !out.is_empty() {
                out.push(
                    el().key(format!("divider-{}-{}", self.id.0, seg_path(&path)))
                        .w_full()
                        .h(1.0)
                        .fill(t.separator)
                        .a11y_hidden(),
                );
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
            ) => widgets::slider_picking(
                id,
                &path,
                label,
                *x,
                *default,
                (*min, *max),
                0.0,
                *unit,
                self.width,
                self.neutral_eyedropper(&path),
                self.track_h,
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
                self.track_h,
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
                self.track_h,
            ),
            (K::Bool { .. }, V::Bool(b)) => {
                // Constrain crop cannot be turned on when even the maximum Scale leaves part
                // of the crop uncovered. Disable it there rather than let a true toggle lie;
                // a toggle that is somehow already on stays enabled so it can be turned off.
                if path == constrain_path() {
                    constrain_toggle(self.state, id, label)
                } else {
                    widgets::toggle(id, &path, label, *b, false, None)
                }
            }
            (K::Enum { options, .. }, V::Enum(i)) => {
                let compact_bar = options.len() <= 4 && options.iter().all(|o| o.len() <= 12);
                let control = if compact_bar {
                    let buttons = options
                        .iter()
                        .enumerate()
                        .map(|(n, o)| {
                            let (id, p) = (self.id, path.clone());
                            let key = format!("{}-{n}", param_key(self.id, &path));
                            segment_button(key, o, n == *i).on_press(move |s: &mut State| {
                                set_param(s, id, &p, n as f32, Quality::Final)
                            })
                        })
                        .collect();
                    segmented_control(buttons)
                } else {
                    let mut r = row().gap(8.0);
                    for (n, o) in options.iter().enumerate() {
                        let (id, p) = (self.id, path.clone());
                        let key = format!("{}-{n}", param_key(self.id, &path));
                        r = r.child(pill_button(key, o, n == *i).on_press(move |s: &mut State| {
                            set_param(s, id, &p, n as f32, Quality::Final)
                        }));
                    }
                    r.scroll_x()
                };
                self.group(label, vec![control])
            }
            (K::Range { default }, V::Range(r)) => {
                let pick = self.eyedropper(label, kind, &path, eyedropper::Size::Label);
                widgets::range(id, &path, label, *r, *default, self.width, pick)
            }
            (K::Wheel { default }, V::Wheel(w)) => {
                widgets::wheel(id, &path, label, *w, *default, self.width, self.scale)
            }
            (K::Curve { default, periodic }, V::Curve(c)) => widgets::curve(
                self.state, id, &path, label, c, default, *periodic, self.width, self.scale,
            ),
            (K::Color { default, .. }, V::Color(c)) => {
                let pick = self.eyedropper(label, kind, &path, eyedropper::Size::Row);
                widgets::color(self.k, id, &path, label, *c, *default, self.width, pick)
            }
            (K::Point { .. }, V::Point(_)) | (K::Rect { .. }, V::Rect(_)) => self.group(
                label,
                vec![
                    text("Drag the handles on the photo.")
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .pb(6.0)
                        .wrap(),
                ],
            ),
            (K::Matrix3 { default }, V::Matrix3(m)) => {
                widgets::matrix3(id, &path, label, *m, *default, self.width)
            }
            (K::Struct { fields }, V::Struct(map)) => {
                let items = fields
                    .iter()
                    .filter(|f| !f.hidden)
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
                if items.len() >= 2
                    && let K::Struct { fields } = item.as_ref()
                    && band_fields(fields)
                {
                    widgets::band_group(
                        self.state, id, &path, &names, fields, items, self.width, self.scale,
                    )
                } else {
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
        K::Struct { fields } => fields.iter().any(|f| !f.hidden && editable(&f.kind)),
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
        && def.params.iter().any(|p| !p.hidden && editable(&p.kind))
}

/// Tools with the geometry two-level struct structure (Crop & Rotate + Geometry) show one tab
/// per struct. Other tools whose top-level parameters are structs (such as Basic's Tone,
/// Presence and Levels) render as a single scrolling list of sections separated by dividers.
fn tabbed(def: &ToolDef) -> bool {
    if !matches!(def.kind, ToolKind::Geometry(_)) {
        return false;
    }
    let mut visible = def.params.iter().filter(|p| !p.hidden);
    let (Some(first), Some(second), None) = (visible.next(), visible.next(), visible.next()) else {
        return false;
    };
    matches!(first.kind, ParamKind::Struct { .. })
        && matches!(second.kind, ParamKind::Struct { .. })
}

/// The open tab of a tabbed tool's panel.
fn active_tab<'a>(s: &State, id: InstanceId, def: &'a ToolDef) -> Option<&'a ParamSpec> {
    if !tabbed(def) {
        return None;
    }
    let default = def.params.iter().position(|p| !p.hidden).unwrap_or(0);
    let i = s.tabs.get(&id).copied().unwrap_or(default);
    def.params
        .get(i.min(def.params.len() - 1))
        .filter(|p| !p.hidden)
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
        ParamKind::Struct { fields } => fields.iter().any(|f| !f.hidden && kind_has_rect(&f.kind)),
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
            ParamKind::Struct { fields } => fields.iter().any(|f| !f.hidden && kind_has(&f.kind)),
            ParamKind::List { item, .. } => kind_has(item),
            _ => false,
        }
    }
    specs.iter().any(|p| !p.hidden && kind_has(&p.kind))
}

/// Whether a tool's output depends on where a pixel is in the frame or on the whole frame
/// (so a crop below it changes more than which pixels are kept): it changes the frame,
/// reads a frame probe, or its shaders read the position, frame size or tile origin.
fn frame_sensitive(def: &ToolDef) -> bool {
    const READS: [&str; 5] = [
        "ctx.pos",
        "ctx.frame",
        "core_globals.frame",
        "core_globals.origin",
        "core_globals.probe",
    ];
    let reads = |wgsl: &str| READS.iter().any(|r| wgsl.contains(r));
    def.changes_frame()
        || def.callbacks.frame_probe.is_some()
        || match &def.kind {
            ToolKind::Pixel { wgsl, .. } => reads(wgsl),
            ToolKind::Filter(g) | ToolKind::MaskModifier(g) => {
                g.passes.iter().any(|p| reads(&p.wgsl))
                    || g.pixel_wgsl.as_deref().is_some_and(reads)
            }
            _ => true,
        }
}

/// The geometry instance the preview shows differently from the edit: its crop is being
/// edited (its panel is open on parameters that hold its crop rect, the Crop & Rotate tab),
/// so it shows uncropped with every transform kept, under the crop box. (The Guided panel
/// shows the edit itself, cropped, under the guides.)
fn crop_view(s: &State) -> Option<CropView> {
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
        .any(|p| !p.hidden && kind_has_rect(&p.kind));
    (def.changes_frame() && shows_rect && prism_tools::geometry_uncropped(&inst.params).is_some())
        .then_some(CropView::Crop(id))
}

/// A view in which the preview shows one geometry instance differently from the edit, so
/// it can be edited over the whole photo ([`crop_view`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum CropView {
    /// Crop & Rotate: every transform, no crop, so the crop box can be drawn over it.
    Crop(InstanceId),
}

impl CropView {
    /// The params the preview renders instance `p` with in this view.
    fn params(self, p: &Params) -> Option<Params> {
        match self {
            CropView::Crop(_) => prism_tools::geometry_uncropped(p),
        }
    }

    fn id(self) -> InstanceId {
        match self {
            CropView::Crop(id) => id,
        }
    }
}

// ── view ────────────────────────────────────────────────────────────

pub(crate) fn icon(s: &State, id: &str, size: f32) -> El {
    let e = el().size(size, size);
    match s.icons.get(id) {
        Some(px) => e.pixels(px),
        None => e,
    }
}

/// Plain 48 dp icon button of the top header; `active` gets a quiet rounded highlight.
fn header_button(s: &State, key: &str, icon_id: &str, label: &str, active: bool) -> El {
    let t = tok::theme(true);
    el().key(key.to_string())
        .size(HEADER_H, HEADER_H)
        .radius(12.0)
        .center()
        .fill(if active {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, 22.0))
}

/// One tool-row cell: an icon over a short label; the open tool has a quiet rounded highlight.
/// `name` is the accessibility label.
fn tool_cell(s: &State, key: String, icon_id: &str, label: &str, name: &str, active: bool) -> El {
    let t = tok::theme(true);
    col()
        .key(key)
        .size(TOOL_CELL_W, TOOL_CELL_H)
        .px(2.0)
        .gap(3.0)
        .radius(10.0)
        .items_center()
        .justify_center()
        .fill(if active {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label(name.to_string())
        .child(icon(s, icon_id, TOOL_ICON))
        .child(
            text(label.to_string())
                .font(TextStyle::new(TOOL_LABEL, 500.0))
                .color(if active { t.text } else { t.text_secondary })
                .truncate()
                .max_w(TOOL_CELL_W - 4.0)
                .a11y_hidden(),
        )
}

/// A square icon button in a panel's header row.
fn panel_button(s: &State, key: String, icon_id: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key)
        .size(PANEL_HEADER_H, PANEL_HEADER_H)
        .radius(12.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, PANEL_ICON))
}

/// Compact 2–4 option segmented control: ~36 dp visual dark trough with ≥ 48 dp touch targets
/// achieved via transparent vertical hit padding.
pub(crate) fn segmented_control(buttons: Vec<El>) -> El {
    let t = tok::theme(true);
    let trough = el()
        .absolute(0.0, 6.0)
        .w_full()
        .h(36.0)
        .radius(11.0)
        .fill(t.bg)
        .border(1.0, t.card_border)
        .a11y_hidden();
    let mut r = row().w_full().h(SEGMENTED_H).px(3.0).gap(3.0);
    for b in buttons {
        r = r.child(b);
    }
    el().w_full().h(SEGMENTED_H).child(trough).child(r)
}

/// One segment inside [`segmented_control`]: 48 dp touch target wrapping a 30 dp visual pill.
pub(crate) fn segment_button(key: String, label: &str, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let visual = el()
        .w_full()
        .h_full()
        .px(10.0)
        .radius(8.0)
        .center()
        .fill(if selected { accent } else { Color::TRANSPARENT })
        .a11y_hidden()
        .child(
            text(label.to_string())
                .font(if selected {
                    TextStyle::new(12.0, 600.0)
                } else {
                    type_::LABEL
                })
                .color(if selected {
                    Color::WHITE
                } else {
                    t.text_secondary
                })
                .nowrap(),
        );
    el().key(key)
        .grow(1.0)
        .min_w(44.0)
        .h(48.0)
        .py(9.0)
        .center()
        .hover(if selected {
            Color::TRANSPARENT
        } else {
            t.hover
        })
        .press(t.press)
        .press_scale(0.97)
        .role("button")
        .label(label.to_string())
        .child(visual)
}

/// A standalone pill button for wrapping/scrolling option groups (Aspect presets, RAW demosaic):
/// 34 dp visual pill inside a 48 dp vertical touch target.
fn pill_button(key: String, label: &str, selected: bool) -> El {
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let visual = el()
        .h(34.0)
        .px(14.0)
        .radius(17.0)
        .center()
        .fill(if selected { accent } else { t.bg })
        .border(1.0, if selected { accent } else { t.card_border })
        .a11y_hidden()
        .child(
            text(label.to_string())
                .font(if selected {
                    TextStyle::new(12.0, 600.0)
                } else {
                    type_::LABEL
                })
                .color(if selected {
                    Color::WHITE
                } else {
                    t.text_secondary
                })
                .nowrap(),
        );
    el().key(key)
        .min_w(48.0)
        .h(48.0)
        .py(7.0)
        .center()
        .hover(if selected {
            Color::TRANSPARENT
        } else {
            t.hover
        })
        .press(t.press)
        .press_scale(0.96)
        .role("button")
        .label(label.to_string())
        .child(visual)
}

fn header(s: &State) -> El {
    let has_photo = s.rec.is_some();
    let open =
        header_button(s, "library", "ui:back", "Library", false).on_press(library_ui::show_library);
    let export = header_button(s, "export", "ui:export", "Export", false)
        .opacity(if has_photo { 1.0 } else { 0.4 })
        .on_press(|s: &mut State| s.open_export_panel());
    takes_presses(row())
        .key("header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .child(open)
        .child(el().grow(1.0))
        .children(history::buttons(s))
        .child(export)
}

/// The floating stack button's size, and its inset from the photo stage's bottom-right corner.
const STACK_BUTTON: f32 = 48.0;
const STACK_BUTTON_INSET: f32 = 12.0;

/// The round button floating over the photo stage's bottom-right corner that opens the panel
/// listing the tools of the place being edited (the photo's stack, or in Mask mode the open
/// mask's adjustments). It exists only while the tool row shows, no bottom panel is open and
/// the controls aren't hidden: otherwise it is removed, fading in and out as it comes and goes.
fn stack_button(s: &State) -> Option<El> {
    if s.rec.is_none()
        || !s.has_preview
        || s.chrome_hidden
        || !bottom_row_shown(s)
        || panel_view(s) != PanelView::Hidden
    {
        return None;
    }
    let t = tok::theme(true);
    let name = match place(s) {
        Place::Stack => "Edit stack",
        Place::Mask(_) => "Adjustments",
    };
    Some(
        el().key("stack")
            .pin(
                None,
                None,
                Some(STACK_BUTTON_INSET),
                Some(STACK_BUTTON_INSET),
            )
            .size(STACK_BUTTON, STACK_BUTTON)
            .radius(STACK_BUTTON * 0.5)
            .center()
            .fill(t.card.alpha(0.92))
            .border(1.0, t.card_border)
            .box_shadow(Shadow {
                blur: 8.0,
                y: 2.0,
                color: Color::BLACK.alpha(0.4),
                ..Shadow::default()
            })
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.94)
            .role("button")
            .label(name)
            .child(icon(s, "ui:stack", TOOL_ICON))
            .transition(Transition::opacity())
            .transition_motion(
                MotionCurve::tween(0.16, Easing::EASE_OUT),
                MotionCurve::tween(0.12, Easing::EASE_IN),
            )
            .on_press(tap_stack),
    )
}

/// Opens the panel listing the tools of the place being edited ([`stack_button`]; it shows
/// only while no panel is open, so it never closes it).
fn tap_stack(s: &mut State) {
    if s.rec.is_some() {
        s.show_stack = true;
        s.stack_drag = None;
        s.raw_open = false;
        masks::close_panels_of_mode(s);
    }
}

/// The row at the bottom of an editing view, above the `bottom` safe-area inset. It takes every
/// press inside it.
fn bottom_row(key: &str, content: El, bottom: f32) -> El {
    let t = tok::theme(true);
    takes_presses(col())
        .key(key.to_string())
        .w_full()
        .h(TOOL_ROW_H + bottom)
        .pb(bottom)
        .fill(t.card)
        .child(content)
        .child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h(1.0)
                .fill(t.separator)
                .a11y_hidden(),
        )
}

/// Opens or closes the RAW settings panel as its own tool-bar entry.
fn tap_raw(s: &mut State) {
    if pending_guides::hold(s, tap_raw) {
        return;
    }
    if s.rec.as_ref().is_some_and(|r| r.raw.is_some()) {
        let open = panel_view(s) != PanelView::Raw;
        close_panels(s);
        s.raw_open = open;
        s.lens_profiles_open = false;
    }
}

/// Enters Mask mode ([`masks::enter`]).
fn tap_masks(s: &mut State) {
    if pending_guides::hold(s, tap_masks) {
        return;
    }
    masks::enter(s, None);
}

/// Closes whatever panel is open.
fn close_panels(s: &mut State) {
    s.set_selected(None);
    s.clear_pending();
    s.close_other_panels();
    s.instance_menu = false;
    s.stack_drag = None;
}

fn panel_content_transition(e: El) -> El {
    e.transition(Transition::asymmetric(
        Transition::opacity(),
        Transition::none(),
    ))
    .transition_motion(MotionCurve::tween(0.14, Easing::EASE_OUT), Anim::INSTANT)
}

/// The tools of the place being edited as a bottom-to-top stack: last-applied at the top,
/// first-applied at the bottom (with any RAW demosaic block fixed below it). Flat, borderless
/// rows animate smoothly into their new slots during drag, and a dropped row glides from the
/// finger into its final slot.
fn stack_panel(s: &State, eng: &Engine, rec: &EditRecord) -> PanelParts {
    let t = tok::theme(true);
    let place = place(s);
    let (title, empty) = match place {
        Place::Stack => ("Stack", "No tools yet. Tap a tool icon below."),
        Place::Mask(_) => ("Adjustments", "No adjustments yet. Tap a tool icon below."),
    };
    let header = row()
        .key("stack-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(format!("{title} · runs bottom to top"))
                .key("stack-header-title")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .grow(1.0),
        );
    let mut list = col()
        .key("panel-stack")
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP);
    // Display top-to-bottom as last-applied to first-applied.
    let visible: Vec<&StackEntry> = place.entries(rec).iter().rev().collect();
    let raw = rec.raw.as_ref().filter(|_| place == Place::Stack);
    let has_raw = raw.is_some();
    if visible.is_empty() && !has_raw {
        return PanelParts::new(
            header,
            list.child(text(empty).font(type_::BODY).color(t.text_secondary)),
        );
    }

    let n = visible.len();
    let drag = s.stack_drag;
    // A drag moves rows within one list (the stack, or one mask's adjustments), or an
    // adjustment between them ([`stack_move`]).
    let drag_in = |entries: &[&StackEntry]| drag.filter(|d| entries.iter().any(|e| d.id == e.id()));
    let top_drag = drag_in(&visible);
    // Each row's adjustments are listed under it, so rows differ in height.
    let subs: Vec<Vec<&StackEntry>> = visible
        .iter()
        .map(|e| match e {
            StackEntry::Masked(m) => m.entries.iter().rev().collect(),
            StackEntry::Tool(_) => Vec::new(),
        })
        .collect();
    let pitches: Pitches = subs
        .iter()
        .map(|sub| (1 + sub.len()) as f32 * STACK_ROW_PITCH)
        .collect();
    let model = std::rc::Rc::new(stack_move::Model {
        groups: visible
            .iter()
            .zip(&subs)
            .map(|(e, sub)| stack_move::Group {
                id: e.id(),
                mask: matches!(e, StackEntry::Masked(_)),
                subs: sub
                    .iter()
                    .map(|e| stack_move::Sub {
                        id: e.id(),
                        movable: moves_between_lists(eng, e),
                    })
                    .collect(),
                movable: moves_between_lists(eng, e),
            })
            .collect(),
    });
    let cross = drag.and_then(|d| Some((d, d.cross?)));
    let cross_fn = |id: InstanceId| -> CrossFn {
        let model = model.clone();
        std::rc::Rc::new(move |dy| model.cross(id, dy))
    };
    // During a drag between lists, how far row `id` moves aside.
    let shift = |id: InstanceId| cross.map_or(0.0, |(d, c)| model.shift(id, d.id, c));
    let glide = |r: El, y: f32| {
        r.offset(0.0, y)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // A row that may land in another list flies there from where it was released: moving
    // between lists remounts it under its new parent.
    let flies = |r: El, id: InstanceId| {
        r.matched(format!("stack-entry-{}", id.0))
            .matched_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // How far row `id` sits from its list's indent while held: indented while it would land
    // inside a mask, out-dented while it would leave one.
    let indent = |id: InstanceId, sub: bool| match cross {
        Some((d, stack_move::Cross::Into { .. })) if d.id == id && !sub => SUB_STACK_INDENT,
        Some((d, stack_move::Cross::Out { .. })) if d.id == id => -SUB_STACK_INDENT,
        _ => 0.0,
    };
    // A row's look inside its slot: lifted while held across lists (dimmed where it is
    // refused), and shifted sideways by its indent. The indent eases while the finger moves it up and
    // down at once, so the look carries the sideways offset and the slot the vertical one.
    let look = |r: El, id: InstanceId, sub: bool| {
        let r = match cross {
            Some((d, c)) if d.id == id => {
                let refused = matches!(c, stack_move::Cross::Refused { .. });
                lift(r).opacity(if refused { 0.6 } else { 1.0 })
            }
            _ => r,
        };
        r.offset(indent(id, sub), 0.0)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT))
    };
    // The held row's slot, `parent` points below where its list puts it: it follows the
    // finger.
    let held = |r: El, d: StackDrag, parent: f32| {
        r.offset(0.0, d.dy - parent)
            .offset_motion(Anim::INSTANT)
            .paint_order(10)
    };
    let accent = tok::accent(0, true);
    // A mask's row under a held adjustment shows it will take it, or that it can't.
    let target = |r: El, id: InstanceId| match cross.map(|(_, c)| c) {
        Some(stack_move::Cross::Into { mask, .. }) if mask == id => r.border(2.0, accent),
        Some(stack_move::Cross::Refused { mask }) if mask == id => r.border(2.0, ERROR_RED),
        _ => r,
    };

    let mut rows = col()
        .key("stack-rows")
        .w_full()
        .gap(STACK_ROW_GAP)
        .growth(GrowthSpec::default());

    for (display_idx, (entry, sub)) in visible.iter().zip(&subs).enumerate() {
        let id = entry.id();
        let max_drag = if has_raw { n } else { n.saturating_sub(1) };
        let handle = drag_handle(
            drag,
            id,
            display_idx,
            max_drag,
            pitches.clone(),
            &entry_label(eng, rec, entry),
            Some(cross_fn(id)),
            move |s, d| drop_stack_row(s, place, id, d, n, has_raw),
        );
        let r = target(stack_row(s, eng, rec, entry, place, handle), id);
        let place_top = |r: El| match cross {
            Some((d, _)) if d.id == id => held(r, d, 0.0),
            Some(_) => glide(r, shift(id)),
            None => reorder_row(top_drag, id, display_idx, n, r),
        };
        if sub.is_empty() {
            // Its slot stays the same element while it is held, so the indent eases.
            let r = row()
                .key(format!("entry-top-{}", id.0))
                .w_full()
                .child(look(r, id, false));
            rows = rows.child(flies(place_top(r), id));
            continue;
        }
        // A mask's adjustments, indented under it: their own list, run bottom to top.
        let inner = Place::Mask(id);
        let sub_drag = drag_in(sub);
        let m = sub.len();
        // While one of its entries is held outside its list, the group stays put and each of
        // its rows moves on its own, so the held one follows the finger exactly (not offset
        // by the group's glide).
        let holds = cross.is_some_and(|(d, _)| sub.iter().any(|e| e.id() == d.id));
        let base = if holds { 0.0 } else { shift(id) };
        let mut group = col()
            .key(format!("entry-group-{}", id.0))
            .w_full()
            .gap(STACK_ROW_GAP)
            .child(if holds { glide(r, shift(id)) } else { r });
        for (i, e) in sub.iter().enumerate() {
            let sub_id = e.id();
            let handle = drag_handle(
                drag,
                sub_id,
                i,
                m - 1,
                uniform_pitches(m),
                &entry_label(eng, rec, e),
                Some(cross_fn(sub_id)),
                move |s, d| match d.cross {
                    Some(c) => drop_across(s, place, sub_id, c),
                    None if d.to_display != d.from_display => {
                        reorder_entry(s, inner, sub_id, m - 1 - d.to_display);
                    }
                    None => {}
                },
            );
            let r = stack_row(s, eng, rec, e, inner, handle);
            // Keyed, so a row landing among them is a new element (its flight's destination)
            // rather than taking over a neighbour's.
            let r = row()
                .key(format!("entry-sub-{}", sub_id.0))
                .w_full()
                .pl(SUB_STACK_INDENT)
                .child(look(r, sub_id, true));
            let r = match cross {
                Some((d, _)) if d.id == sub_id => held(r, d, base),
                Some(_) => glide(r, shift(sub_id) - base),
                None => reorder_row(sub_drag, sub_id, i, m, r),
            };
            group = group.child(flies(r, sub_id));
        }
        rows = rows.child(if holds {
            glide(group, 0.0)
        } else {
            place_top(group)
        });
    }

    list = list.child(rows);

    // Fixed RAW demosaic block at the bottom of the stack when editing a RAW photo.
    if let Some(raw) = raw {
        if let Some(d) = top_drag
            && d.cross.is_none()
            && d.to_display >= n
        {
            list = list.child(
                el().key("stack-drop-indicator")
                    .w_full()
                    .h(3.0)
                    .radius(1.5)
                    .paint_order(20)
                    .fill(ERROR_RED)
                    .a11y_hidden(),
            );
        }
        let demosaic_name = eng
            .registry()
            .tool(&raw.demosaic.tool)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| raw.demosaic.tool.0.clone());
        let raw_row = row()
            .key("entry-raw")
            .w_full()
            .h(STACK_ROW_H)
            .px(12.0)
            .gap(8.0)
            .center_y()
            .radius(12.0)
            .fill(t.bg.alpha(0.45))
            .hover(t.hover)
            .press(t.press)
            .opacity(0.85)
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
                close_panels(s);
                s.raw_open = true;
                s.lens_profiles_open = false;
            });
        list = list.child(raw_row);
    }
    PanelParts::new(header, list)
}

/// How far the stack panel indents a mask's adjustments under it.
const SUB_STACK_INDENT: f32 = 28.0;

/// A stack entry's name.
fn entry_label(eng: &Engine, rec: &EditRecord, entry: &StackEntry) -> String {
    match entry {
        StackEntry::Tool(inst) => instance_name(eng, rec, inst),
        StackEntry::Masked(m) => masks::mask_title(rec, m.id),
    }
}

/// A stack panel row of `entry`, in the list of `place`: its handle, icon and name (tapping the
/// name renames it), and the buttons editing, showing or hiding, and deleting it (×, last). A mask's edit
/// enters Mask mode with it selected; an adjustment in a mask enters it with that mask selected
/// and the adjustment open.
fn stack_row(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    entry: &StackEntry,
    place: Place,
    handle: El,
) -> El {
    let id = entry.id();
    let name = entry_label(eng, rec, entry);
    let delete_label = format!("Delete {name}");
    // The pencil means rename (beside the name), so the edit buttons use the icons of what
    // they open.
    let (icon_id, enabled, edit_icon, edit_label) = match entry {
        StackEntry::Tool(inst) => (inst.tool.0.as_str(), inst.enabled, "ui:raw", "Edit tool"),
        StackEntry::Masked(m) => ("ui:mask", m.enabled, "ui:mask", "Edit mask"),
    };
    let is_mask = matches!(entry, StackEntry::Masked(_));
    // Within the place being edited an adjustment opens in place; under a mask of the photo's
    // stack it opens in Mask mode on that mask.
    let mask = match place {
        Place::Mask(mask) if s.masks.open_mask() != Some(mask) => Some(mask),
        _ => None,
    };
    let row_btn =
        |key: &str, ic: &str, label: &str| entry_button(s, format!("{key}-{}", id.0), ic, label);
    let edit = move |s: &mut State| {
        s.stack_drag = None;
        if is_mask {
            masks::enter(s, Some(id));
        } else if let Some(mask) = mask {
            masks::enter(s, Some(mask));
            s.set_selected(Some(id));
        } else {
            switch_instance(s, id);
        }
    };
    entry_row(format!("entry-{}", id.0), s.selected == Some(id))
        .child(handle)
        .child(icon(s, icon_id, 20.0))
        .child(rename::name_button(s, id, name, enabled).h(48.0))
        // The blank rest of the row opens it, as the edit button does (as a mask layer's row).
        .child(
            el().key(format!("entry-open-{}", id.0))
                .grow(1.0)
                .h(48.0)
                .a11y_hidden()
                .on_press(edit),
        )
        .child(row_btn("stack-edit", edit_icon, edit_label).on_press(edit))
        .child(
            row_btn(
                "toggle",
                if enabled { "ui:on" } else { "ui:off" },
                "Enable or disable",
            )
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
        // Deleting needs no confirmation: undo brings the entry back.
        .child(
            row_btn("remove", "ui:close", &delete_label)
                .on_press(move |s: &mut State| remove_entry(s, id)),
        )
}

/// Each row's height with the gap after it, top to bottom, in a reorderable list.
type Pitches = std::rc::Rc<[f32]>;

/// [`Pitches`] of `n` plain rows.
fn uniform_pitches(n: usize) -> Pitches {
    vec![STACK_ROW_PITCH; n].into()
}

/// The slot that row `from`, dragged `dy` points, lands in: past every row whose middle it
/// crossed, up to `max`. Slots past the last row (the RAW block) are one plain row high.
fn drop_slot(pitches: &[f32], from: usize, dy: f32, max: usize) -> usize {
    let pitch = |i: usize| pitches.get(i).copied().unwrap_or(STACK_ROW_PITCH);
    let (mut to, mut travel) = (from, 0.0);
    if dy > 0.0 {
        while to < max && dy > travel + pitch(to + 1) * 0.5 {
            travel += pitch(to + 1);
            to += 1;
        }
    } else {
        while to > 0 && -dy > travel + pitch(to - 1) * 0.5 {
            travel += pitch(to - 1);
            to -= 1;
        }
    }
    to.min(max)
}

/// The drag handle of row `index` in a reorderable list (the stack, a mask's adjustments or
/// layers). `drag` is the active drag, `max` the last index a row may be dragged to, `pitches`
/// the rows' heights, and `drop` moves the row to where it was released when that is another
/// index.
fn reorder_handle(
    drag: Option<StackDrag>,
    id: InstanceId,
    index: usize,
    max: usize,
    pitches: Pitches,
    name: &str,
    drop: impl Fn(&mut State, usize) + 'static,
) -> El {
    drag_handle(drag, id, index, max, pitches, name, None, move |s, d| {
        if d.to_display != d.from_display {
            drop(s, d.to_display);
        }
    })
}

/// Works out where a stack panel row dragged some points lands outside its own list
/// ([`stack_move::Model::cross`]).
type CrossFn = std::rc::Rc<dyn Fn(f32) -> Option<stack_move::Cross>>;

/// [`reorder_handle`], whose drag may also land in another list (`cross`), and whose `drop`
/// gets the released drag to land.
#[allow(clippy::too_many_arguments)]
fn drag_handle(
    drag: Option<StackDrag>,
    id: InstanceId,
    index: usize,
    max: usize,
    pitches: Pitches,
    name: &str,
    cross: Option<CrossFn>,
    drop: impl Fn(&mut State, StackDrag) + 'static,
) -> El {
    let t = tok::theme(true);
    let is_dragged = drag.is_some_and(|d| d.id == id);
    el().key(format!("drag-{}", id.0))
        .size(32.0, 48.0)
        .center()
        .role("button")
        .label(format!("Reorder {name}"))
        .touch_drags_at_once()
        .shape_with(move |sz, _| {
            widgets::grip_shape(
                sz,
                if is_dragged {
                    tok::accent(0, true)
                } else {
                    t.text_secondary.alpha(0.75)
                },
            )
        })
        .on_drag(move |s: &mut State, d: &mut Drag, tx| match d.phase {
            Phase::Down => {
                s.stack_drag = Some(StackDrag {
                    id,
                    from_display: index,
                    to_display: index,
                    dy: 0.0,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: None,
                });
            }
            Phase::Move => {
                // Rune snaps drag-move commits by default; request animated commits so
                // sibling rows tween smoothly (`STACK_DRAG_ANIM_SECS`) to open the gap
                // while the dragged row tracks the finger via `offset_motion(Anim::INSTANT)`.
                tx.animated();
                s.stack_drag = Some(StackDrag {
                    id,
                    from_display: index,
                    to_display: drop_slot(&pitches, index, d.dy, max),
                    dy: d.dy,
                    pitch: pitches.get(index).copied().unwrap_or(STACK_ROW_PITCH),
                    cross: cross.as_ref().and_then(|f| f(d.dy)),
                });
            }
            Phase::Up => {
                tx.animated();
                if let Some(active) = s.stack_drag.take()
                    && !d.cancelled()
                {
                    drop(s, active);
                }
            }
        })
}

/// Positions row `index` of `n` in a reorderable list during `drag`, a drag in that list: the
/// dragged row is lifted and follows the finger, the others shift to open a gap at the drop
/// slot.
fn reorder_row(drag: Option<StackDrag>, id: InstanceId, index: usize, n: usize, r: El) -> El {
    let Some(d) = drag.filter(|d| d.id == id) else {
        let shift = drag.map_or(0.0, |d| {
            let to = d.to_display.min(n.saturating_sub(1));
            if d.from_display < to && index > d.from_display && index <= to {
                -d.pitch
            } else if to < d.from_display && index >= to && index < d.from_display {
                d.pitch
            } else {
                0.0
            }
        });
        return r
            .offset(0.0, shift)
            .offset_motion(MotionCurve::tween(STACK_DRAG_ANIM_SECS, Easing::EASE_OUT));
    };
    lifted_row(r, 0.0, d.dy)
}

/// A dragged row, lifted and following the finger `(x, y)` points from its place.
fn lifted_row(r: El, x: f32, y: f32) -> El {
    lift(r)
        .offset(x, y)
        .offset_motion(Anim::INSTANT)
        .paint_order(10)
}

/// A dragged row's look: an opaque elevated surface, so it never bleeds sibling text through it.
fn lift(r: El) -> El {
    r.fill(Color {
        r: 0.052,
        g: 0.056,
        b: 0.068,
        a: 1.0,
    })
    .box_shadow(Shadow {
        blur: 14.0,
        y: 6.0,
        color: Color::BLACK.alpha(0.55),
        ..Shadow::default()
    })
}

/// The stack panel's "can't drop here" colour.
const ERROR_RED: Color = Color {
    r: 0.82,
    g: 0.10,
    b: 0.10,
    a: 1.0,
};

/// Whether stack entry `e` may go inside a mask, or out of one: an adjustment, a tool the
/// tool row offers that leaves the frame alone (not geometry, not a RAW tool, and not a mask).
fn moves_between_lists(eng: &Engine, e: &StackEntry) -> bool {
    match e {
        StackEntry::Tool(i) => eng
            .registry()
            .tool(&i.tool)
            .is_some_and(|d| addable(d) && !d.changes_frame()),
        StackEntry::Masked(_) => false,
    }
}

/// Lands the stack panel's top-level row `id`, of `n` (above RAW when `has_raw`), released
/// as `d`: in another list, or at its slot in the stack.
fn drop_stack_row(
    s: &mut State,
    place: Place,
    id: InstanceId,
    d: StackDrag,
    n: usize,
    has_raw: bool,
) {
    if let Some(c) = d.cross {
        return drop_across(s, place, id, c);
    }
    if d.to_display == d.from_display {
        return;
    }
    if has_raw && d.to_display >= n {
        s.show_toast("Tools cannot move below RAW demosaic", ToastKind::Error);
        return;
    }
    // Map the visual index back to an entry index (reversed).
    reorder_entry(s, place, id, n.saturating_sub(1 + d.to_display));
}

/// Lands a row of the stack panel listing `place` dragged into another list
/// ([`stack_move::Cross`]): into a mask, or out of one into `place`.
fn drop_across(s: &mut State, place: Place, id: InstanceId, c: stack_move::Cross) {
    match c {
        stack_move::Cross::Into { mask, at } => {
            move_entry(s, id, Place::Mask(mask), at);
        }
        stack_move::Cross::Out { at } => {
            move_entry(s, id, place, at);
        }
        stack_move::Cross::Refused { .. } => {}
    }
}

/// Moves entry `id` from wherever it is (the stack or a mask) into the entries of `to`, `at`
/// rows from their top as the panel lists them (last applied first). Refuses anything but an
/// adjustment going into a mask ([`moves_between_lists`]; any entry may leave one), and a move
/// [`Engine::validate`] finds an error in (with a toast). One undo step.
fn move_entry(s: &mut State, id: InstanceId, to: Place, at: usize) -> bool {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return false;
    };
    fn take(entries: &mut Vec<StackEntry>, id: InstanceId) -> Option<StackEntry> {
        if let Some(i) = entries.iter().position(|e| e.id() == id) {
            return Some(entries.remove(i));
        }
        entries.iter_mut().find_map(|e| match e {
            StackEntry::Masked(m) => take(&mut m.entries, id),
            StackEntry::Tool(_) => None,
        })
    }
    let mut candidate = rec.clone();
    let Some(entry) = take(&mut candidate.stack, id) else {
        return false;
    };
    if matches!(to, Place::Mask(_)) && !moves_between_lists(&eng, &entry) {
        return false;
    }
    let Some(entries) = to.entries_mut(&mut candidate) else {
        return false;
    };
    let at = entries.len() - at.min(entries.len());
    entries.insert(at, entry);
    if let Some(msg) = eng.validate(&candidate).iter().find_map(|i| match i {
        Issue::Error { msg, .. } => Some(msg.clone()),
        Issue::Advisory { .. } => None,
    }) {
        s.show_toast(format!("Cannot move: {msg}"), ToastKind::Error);
        return false;
    }
    s.edit(Quality::Final, |rec| rec.stack = candidate.stack);
    true
}

/// The shared look of a tool-instance row (stack panel, instance dropdown, mask lists): a rounded
/// card, highlighted when it is the open instance.
fn entry_row(key: String, current: bool) -> El {
    let t = tok::theme(true);
    row()
        .key(key)
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(2.0)
        .center_y()
        .radius(12.0)
        .fill(if current {
            t.control_off
        } else {
            t.bg.alpha(0.55)
        })
}

/// An instance row's name, dimmed when the instance is disabled.
fn entry_name(name: String, enabled: bool) -> El {
    let t = tok::theme(true);
    text(name)
        .font(type_::BODY)
        .color(if enabled { t.text } else { t.text_secondary })
        .grow(1.0)
        .min_w(0.0)
        .pl(4.0)
        .truncate()
}

/// A borderless 48 dp action button on an instance row.
fn entry_button(s: &State, key: String, ic: &str, label: &str) -> El {
    let t = tok::theme(true);
    el().key(key)
        .size(48.0, 48.0)
        .radius(12.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .press_scale(0.94)
        .role("button")
        .label(label.to_string())
        .child(icon(s, ic, 19.0))
}

/// The open tool's instance dropdown list, when open: every instance of the tool where it is,
/// in stack order (top of the list runs last, as in the stack panel; a mask's layers are
/// listed as they apply), in stack-row style. A row switches to its instance; its trash button
/// deletes it.
fn instance_menu(s: &State) -> Option<[El; 2]> {
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        return None;
    };
    let (open, order, holder) = match panel_view(s) {
        PanelView::Tool(id) => (id, "runs bottom to top", "stack"),
        PanelView::Layer(id) => (id, "applies top to bottom", "mask"),
        _ => return None,
    };
    if !s.instance_menu {
        return None;
    }
    let inst = s.find_instance(open)?;
    let def = eng.registry().tool(&inst.tool)?;
    let mut instances = siblings(rec, place(s), inst);
    if instances.is_empty() {
        return None;
    }
    if holder == "stack" {
        instances.reverse();
    }
    let t = tok::theme(true);
    let current = (s.pending.is_none()).then_some(open);
    let mut list = col()
        .key("instance-list")
        .w_full()
        .gap(STACK_ROW_GAP)
        .role("radiogroup")
        .label(format!("{} instances", def.name));
    for (pos, inst) in instances {
        let id = inst.id;
        let name = instance_name(eng, rec, inst);
        let is_current = current == Some(id);
        let option = row()
            .key(format!("instance-option-{}", id.0))
            .grow(1.0)
            .min_w(0.0)
            .h(STACK_ROW_H)
            .pl(8.0)
            .gap(2.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("radio")
            .checked(is_current)
            .label(format!(
                "{name}, position {pos} in the {holder}{}",
                if inst.enabled { "" } else { ", disabled" }
            ))
            .child(icon(s, &inst.tool.0, 20.0).a11y_hidden())
            .child(entry_name(name.clone(), inst.enabled).a11y_hidden())
            .child(
                text(format!("#{pos}"))
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .pr(4.0)
                    .a11y_hidden(),
            )
            .on_press(move |s: &mut State| switch_instance(s, id));
        list = list.child(
            entry_row(format!("instance-row-{}", id.0), is_current)
                .child(option)
                .child(
                    entry_button(
                        s,
                        format!("instance-delete-{}", id.0),
                        "ui:remove",
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| delete_instance(s, id)),
                ),
        );
    }
    let card = takes_presses(col())
        .key("instance-menu")
        .role("dialog")
        .label(format!("{} instances", def.name))
        .w_full()
        .max_w(420.0)
        .max_h(480.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| s.instance_menu = false)
        .child(
            text(format!("{} · {order}", def.name))
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0),
        )
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(list)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    Some(modal_layers("instance-menu", 0.45, card, [0.0; 2]))
}

/// A modal's scrim and the layer centring `card` over the window. `avoid` is how far the
/// window's top and bottom are covered (`[top, bottom]`: system bars, the on-screen keyboard,
/// [`Cx::keyboard_inset`]); the card centres in the space between. A card that shrinks
/// ([`value_entry::dialog_card`]) is held to that space; one that still doesn't fit starts at
/// its top.
fn modal_layers(key: &str, scrim_alpha: f32, card: El, avoid: [f32; 2]) -> [El; 2] {
    let scrim = el()
        .key(format!("{key}-scrim"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .fill(Color::BLACK.alpha(scrim_alpha))
        .a11y_hidden();
    let layer = col()
        .key(format!("{key}-layer"))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .px(16.0)
        .pt(8.0 + avoid[0])
        .pb(8.0 + avoid[1])
        .items_center()
        // Growing spacers centre the card, and give way first when it doesn't fit.
        .child(el().grow(1.0).a11y_hidden())
        .child(card)
        .child(el().grow(1.0).a11y_hidden());
    [scrim, layer]
}

/// The header of a tool's or a mask layer's panel: its name, which is the instance dropdown,
/// and the buttons adding another, resetting, switching and closing it.
fn instance_header(s: &State, def: &ToolDef, inst: &Instance) -> El {
    let t = tok::theme(true);
    let id = inst.id;
    let is_pending = s.pending.as_ref().is_some_and(|p| p.id == id);
    let is_layer = panel_view(s) == PanelView::Layer(id);
    let tool_id = inst.tool.clone();
    // The title is the instance dropdown once the stack holds an instance of this tool (even
    // one, so Delete stays reachable): the open instance's name and a chevron.
    let committed = s
        .rec
        .as_ref()
        .map_or(0, |rec| siblings(rec, place(s), inst).len());
    let title_text = match (&s.rec, &s.engine) {
        (Some(rec), Some(eng)) if !is_pending => instance_name(eng, rec, inst),
        _ => def.name.clone(),
    };
    let title = text(title_text.clone())
        .key(format!("tool-header-title-{}", id.0))
        .font(type_::TITLE)
        .color(t.text)
        .min_w(0.0)
        .shrink()
        .nowrap();
    let title = if committed > 0 {
        row()
            .key(format!("instance-dropdown-{}", inst.tool.0))
            .h(PANEL_HEADER_H)
            .min_w(0.0)
            .shrink()
            .pl(6.0)
            .pr(4.0)
            .gap(2.0)
            .center_y()
            .radius(12.0)
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .has_popup(HasPopup::Dialog)
            .expanded(s.instance_menu)
            .label(format!(
                "{title_text}, {committed} {} in the {}",
                if committed == 1 {
                    "instance"
                } else {
                    "instances"
                },
                if is_layer { "mask" } else { "stack" }
            ))
            .child(title.a11y_hidden())
            .child(icon(s, "ui:chevron", 18.0).a11y_hidden())
            .on_press(|s: &mut State| s.instance_menu = !s.instance_menu)
    } else {
        title.pl(6.0)
    };
    row()
        .key(format!("tool-header-{}", id.0))
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            icon(s, &inst.tool.0, 24.0)
                .key(format!("tool-header-icon-{}", id.0))
                .transition(Transition::none()),
        )
        .child(row().grow(1.0).min_w(0.0).center_y().child(title))
        .child(
            panel_button(
                s,
                format!("add-instance-{}", id.0),
                "ui:add",
                &format!("Add another {}", def.name),
            )
            .on_press(move |s: &mut State| {
                s.instance_menu = false;
                if is_layer {
                    masks::add_layer(s, &tool_id, prism_core::edit::Combine::Add);
                } else {
                    add_tool(s, &tool_id);
                }
            }),
        )
        .child(
            panel_button(s, format!("reset-{}", id.0), "ui:reset", "Reset")
                .opacity(if is_pending { 0.38 } else { 1.0 })
                .on_press(move |s: &mut State| reset_entry(s, id)),
        )
        .child(
            panel_button(
                s,
                format!("toggle-tool-{}", id.0),
                if inst.enabled { "ui:on" } else { "ui:off" },
                "Enable or disable",
            )
            .opacity(if is_pending { 0.38 } else { 1.0 })
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
}

fn tool_panel(
    s: &State,
    eng: &Engine,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let Some(inst) = s.find_instance(id) else {
        return PanelParts::body(col());
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return PanelParts::body(col());
    };
    if s.guided_open == Some(id) && active_tab(s, id, def).is_some_and(|t| t.key == "geometry") {
        return guided_panel(s, inst);
    }
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: slider_track_h(s),
        state: s,
    };
    let mut c = col().key(format!("panel-tool-{}", id.0)).w_full();
    if white_balance::is_white_balance(&inst.tool) {
        c = c.child(white_balance::rows(s, def, id, width));
    }

    if tabbed(def) {
        let open = active_tab(s, id, def).map(|t| t.key.clone());
        let buttons = def
            .params
            .iter()
            .enumerate()
            .filter(|(_, spec)| !spec.hidden)
            .map(|(n, spec)| {
                let selected = open.as_deref() == Some(spec.key.as_str());
                segment_button(format!("tab-{}-{}", id.0, spec.key), &spec.label, selected)
                    .on_press(move |s: &mut State| {
                        pending_guides::then(s, move |s| {
                            s.tabs.insert(id, n);
                            leave_guided(s);
                        });
                    })
            })
            .collect();
        c = c.child(segmented_control(buttons));
    }
    for child in ctl.tool_params(def, inst) {
        c = c.child(child);
    }
    PanelParts::new(instance_header(s, def, inst), c.children(packed_tail(s)))
}

/// Geometry's Constrain crop: one setting, shown on the Geometry tab and last in the Guided
/// panel.
fn constrain_path() -> Vec<Seg> {
    vec![Seg::Key("geometry".into()), Seg::Key("constrain".into())]
}

/// The Constrain crop switch of geometry instance `id`, always switchable. It cannot be
/// turned on when even the maximum Scale leaves part of the crop uncovered: it is disabled
/// there rather than let a true toggle lie; a toggle that is somehow already on stays
/// enabled so it can be turned off.
fn constrain_toggle(s: &State, id: InstanceId, label: &str) -> El {
    let Some(inst) = s.find_instance(id) else {
        return el();
    };
    let p = &inst.params;
    let on = prism_tools::geometry_constrain(p);
    let cannot_cover = !on
        && s.engine
            .as_ref()
            .zip(s.rec.as_ref())
            .and_then(|(eng, rec)| {
                let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
                Some(!prism_tools::geometry_can_constrain(p, &ctx))
            })
            .unwrap_or(false);
    let hint = cannot_cover.then_some("Can't fill the crop at these settings");
    widgets::toggle(id, &constrain_path(), label, on, cannot_cover, hint)
}

/// Opens the Guided panel on geometry instance `id`: its guides can be picked and edited,
/// and Add guide arms drawing new ones.
fn open_guided(s: &mut State, id: InstanceId) {
    s.guided_open = Some(id);
    s.guide_armed = false;
    s.guide_selected = None;
    s.guide_flash_until = 0.0;
    s.guide_drag = None;
    s.instance_menu = false;
    s.clear_photo_tap();
}

/// Closes the Guided panel (Back, or the system back key), returning to the Geometry tab.
/// Returns whether it was open.
fn leave_guided(s: &mut State) -> bool {
    if s.guided_open.is_none() {
        return false;
    }
    s.guided_open = None;
    s.guide_armed = false;
    s.guide_selected = None;
    s.guide_flash_until = 0.0;
    s.guide_drag = None;
    true
}

/// Back from the Guided panel, once its unapplied guides are settled
/// ([`pending_guides::then`]). Returns whether it was open.
fn back_from_guided(s: &mut State) -> bool {
    if s.guided_open.is_none() {
        return false;
    }
    pending_guides::then(s, |s| {
        leave_guided(s);
    });
    true
}

/// Selects guide `index` of instance `id` (or none), remembering the list's length so an
/// undo or redo that changes it clears the selection (`State::guide_selected_len`).
fn select_guide(s: &mut State, id: InstanceId, index: Option<usize>) {
    s.guide_selected = index;
    s.guide_selected_len = s
        .find_instance(id)
        .map_or(0, |i| pending_guides::shown(s, i).len());
}

/// Guided Upright's own panel, opened from the Geometry tab: Back to Geometry, a full-width
/// Add guide row, one stack-style row per guide with show/hide and delete, and last the
/// Geometry tab's Constrain crop switch (the same setting). Picking a row selects its
/// guide, which is highlighted (and briefly flashes) on the photo. While it is open,
/// dragging an endpoint edits that guide; after Add guide, a drag on the photo draws a new
/// one. Those two wait for Done, pinned under the rows while any are unapplied
/// ([`pending_guides`]); hide, show and delete apply at once, with whatever was pending.
fn guided_panel(s: &State, inst: &Instance) -> PanelParts {
    let t = tok::theme(true);
    let id = inst.id;
    let guides = pending_guides::shown(s, inst);
    let header = row()
        .key("guided-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                format!("guided-back-{}", id.0),
                "ui:back",
                "Back to Geometry",
            )
            .on_press(|s: &mut State| {
                pending_guides::then(s, |s| {
                    leave_guided(s);
                });
            }),
        )
        .child(
            text("Guided Upright")
                .key("guided-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        );
    let full = guides.len() >= GUIDE_MAX;
    // Armed and with room: an undo or redo can reach four guides while armed.
    let drawing = s.guide_armed && !full;
    let add = row()
        .key(format!("guide-add-{}", id.0))
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(if full {
            format!("Add guide, at most {GUIDE_MAX}")
        } else {
            "Add guide".to_string()
        })
        .opacity(if full { 0.38 } else { 1.0 })
        .child(icon(s, "ui:add", 20.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(text("Add guide").font(type_::BODY).color(t.text))
                .child(
                    text(if drawing {
                        "Drag on the photo along an edge".to_string()
                    } else {
                        format!("{}/{GUIDE_MAX}", guides.len())
                    })
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .truncate(),
                ),
        )
        .on_press(move |s: &mut State| add_guide(s, id));
    let add = if drawing {
        add.fill(t.control_off)
    } else {
        add
    };
    let mut list = col()
        .key(format!("panel-guided-{}", id.0))
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP)
        .child(add);
    // Labels follow how a guide looks on the photo (after rotate 90°, flips and the
    // transform), not its input-frame direction.
    let map = s
        .engine
        .as_ref()
        .zip(s.rec.as_ref())
        .and_then(|(eng, rec)| {
            let forward = eng.registry().tool(&inst.tool)?.callbacks.forward.clone()?;
            let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
            Some((forward, ctx, inst.params.clone()))
        });
    for (i, guide) in guides.iter().enumerate() {
        let (a, b) = match &map {
            Some((forward, ctx, params)) => (
                forward(params, ctx, guide.start),
                forward(params, ctx, guide.end),
            ),
            None => (guide.start, guide.end),
        };
        let dx = (b.x - a.x).abs();
        let dy = (b.y - a.y).abs();
        let name = format!(
            "Guide {} · {}",
            i + 1,
            if dy >= dx { "vertical" } else { "horizontal" }
        );
        let select = move |s: &mut State| {
            select_guide(s, id, Some(i));
            s.guide_flash_until = s.clock + GUIDE_FLASH_SECS;
        };
        list = list.child(
            entry_row(format!("guide-row-{i}"), s.guide_selected == Some(i))
                .child(
                    entry_name(name.clone(), guide.enabled)
                        .key(format!("guide-name-{i}"))
                        .role("button")
                        .label(format!("Select {name}"))
                        .on_press(select),
                )
                .child(
                    entry_button(
                        s,
                        format!("guide-toggle-{i}"),
                        if guide.enabled { "ui:on" } else { "ui:off" },
                        if guide.enabled {
                            "Hide guide"
                        } else {
                            "Show guide"
                        },
                    )
                    .on_press(move |s: &mut State| {
                        let Some(mut guides) =
                            s.find_instance(id).map(|i| pending_guides::shown(s, i))
                        else {
                            return;
                        };
                        if let Some(g) = guides.get_mut(i) {
                            g.enabled = !g.enabled;
                            pending_guides::apply(s, id, &guides);
                        }
                    }),
                )
                .child(
                    entry_button(s, format!("guide-delete-{i}"), "ui:remove", "Delete guide")
                        .on_press(move |s: &mut State| {
                            let Some(mut guides) =
                                s.find_instance(id).map(|i| pending_guides::shown(s, i))
                            else {
                                return;
                            };
                            if i < guides.len() {
                                guides.remove(i);
                                let selected = match s.guide_selected {
                                    Some(sel) if sel == i => None,
                                    Some(sel) if sel > i => Some(sel - 1),
                                    other => other,
                                };
                                pending_guides::apply(s, id, &guides);
                                select_guide(s, id, selected);
                            }
                        }),
                ),
        );
    }
    list = list.child(constrain_toggle(s, id, "Constrain crop"));
    PanelParts::new(header, list).with_footer(pending_guides::done_button(s, id))
}

/// Add guide: arms drawing one guide on the photo (press where it starts, drag along the
/// edge, release where it ends), or puts it away when already armed. Drawing that guide
/// puts it away, so each further guide takes another tap; Back puts it away too. At four
/// guides ([`GUIDE_MAX`]) it does not arm.
fn add_guide(s: &mut State, id: InstanceId) {
    let count = s
        .find_instance(id)
        .map_or(GUIDE_MAX, |i| pending_guides::shown(s, i).len());
    s.guide_armed = !s.guide_armed && count < GUIDE_MAX;
    s.clear_photo_tap();
}

fn raw_panel(s: &State, eng: &Engine, rec: &EditRecord) -> Option<PanelParts> {
    let t = tok::theme(true);
    let raw = rec.raw.as_ref()?;
    if s.lens_profiles_open {
        return Some(lens_profiles_view(s));
    }
    let cfa = eng.source_cfa(rec)?;
    let mut r = row().w_full().gap(4.0).flex_wrap();
    for def in eng.demosaic_tools(&cfa) {
        let id = def.id.clone();
        let current = raw.demosaic.tool == def.id;
        r = r.child(
            pill_button(format!("demosaic-{}", def.id), &def.name, current).on_press(
                move |s: &mut State| {
                    let Some(eng) = s.engine.clone() else { return };
                    s.edit(Quality::Final, |rec| {
                        let _ = eng.set_demosaic(rec, &id);
                    });
                },
            ),
        );
    }
    let vignette = raw_vignette_row(s, eng, rec);
    let warp = raw_lens_warp_rows(s, eng, rec);
    let header = row()
        .key("raw-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text("RAW · demosaic")
                .key("raw-header-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0),
        );
    Some(PanelParts::new(
        header,
        col()
            .key("panel-raw")
            .w_full()
            .gap(4.0)
            .pt(4.0)
            .child(
                text(format!("{}×{} sensor pattern", cfa.width, cfa.height))
                    .font(type_::SECTION)
                    .color(t.text_secondary),
            )
            .child(r)
            .children(vignette)
            .children(warp)
            .child(lens_profiles_row(s)),
    ))
}

/// The RAW panel's entry to the imported lens profiles.
fn lens_profiles_row(s: &State) -> El {
    let t = tok::theme(true);
    let n = s.app_data.lens_profiles().len();
    let detail = match n {
        0 => "None imported".to_string(),
        1 => "1 file imported".to_string(),
        n => format!("{n} files imported"),
    };
    row()
        .key("raw-lens-profiles")
        .w_full()
        .h(STACK_ROW_H)
        .px(4.0)
        .gap(10.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Lens profiles, {detail}"))
        .child(icon(s, "ui:open", 20.0).a11y_hidden())
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden()
                .child(text("Lens profiles").font(type_::BODY).color(t.text))
                .child(
                    text(detail)
                        .font(type_::LABEL)
                        .color(t.text_secondary)
                        .truncate(),
                ),
        )
        .on_press(|s: &mut State| s.lens_profiles_open = true)
}

/// The imported lens profile files (lensfun XML), each with a delete button, and adding one
/// through the system file picker. Shown in the RAW panel.
fn lens_profiles_view(s: &State) -> PanelParts {
    let t = tok::theme(true);
    let add = panel_button(s, "lens-profile-add".into(), "ui:add", "Add lens profile").on_press_tx(
        |_: &mut State, tx: &mut Tx| {
            let options = FileDialogOptions {
                title: "Add lens profile".into(),
                ..Default::default()
            }
            .filter("Lens profiles (lensfun XML)", &["xml"]);
            tx.pick_file(options, |s: &mut State, res, _tx: &mut Tx| match res {
                Ok(Some(handle)) => {
                    let too_large = handle
                        .path()
                        .and_then(|p| std::fs::metadata(p).ok())
                        .is_some_and(|m| m.len() > app_data::MAX_PROFILE_BYTES as u64);
                    if too_large {
                        s.show_toast(
                            format!(
                                "{} is not a usable lens profile: the file is too large for a lens profile",
                                handle.name()
                            ),
                            ToastKind::Error,
                        );
                    } else {
                        match handle.reader().and_then(app_data::read_capped) {
                            Ok(bytes) => s.add_lens_profile(handle.name(), &bytes),
                            Err(e) => s.show_toast(format!("Read failed: {e}"), ToastKind::Error),
                        }
                    }
                }
                Ok(None) => {}
                Err(e) => s.show_toast(format!("Picker failed: {e}"), ToastKind::Error),
            });
        },
    );
    let header = row()
        .key("lens-profiles-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            panel_button(
                s,
                "lens-profiles-back".into(),
                "ui:back",
                "Back to RAW settings",
            )
            .on_press(|s: &mut State| s.lens_profiles_open = false),
        )
        .child(
            text("Lens profiles")
                .key("lens-profiles-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        )
        .child(add);
    let mut list = col()
        .key("panel-lens-profiles")
        .w_full()
        .gap(STACK_ROW_GAP)
        .pt(STACK_ROW_GAP);
    let files = s.app_data.lens_profiles();
    if files.is_empty() {
        list = list.child(
            text("Add lensfun XML files to correct lenses the built-in profiles don't know. They take priority over the built-in ones.")
                .key("lens-profiles-empty")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    for (i, f) in files.iter().enumerate() {
        let detail = match &f.profiles {
            Ok(db) => match db.lenses.len() {
                1 => "1 lens calibration".to_string(),
                n => format!("{n} lens calibrations"),
            },
            Err(e) => format!("Not loaded: {e}"),
        };
        let name = f.name.clone();
        list = list.child(
            entry_row(format!("lens-profile-{i}"), false)
                .child(
                    col()
                        .grow(1.0)
                        .min_w(0.0)
                        .justify_center()
                        .role("group")
                        .label(format!("{}, {detail}", f.name))
                        .child(entry_name(f.name.clone(), f.profiles.is_ok()).a11y_hidden())
                        .child(
                            text(detail)
                                .font(type_::LABEL)
                                .color(t.text_secondary)
                                .pl(4.0)
                                .truncate()
                                .a11y_hidden(),
                        ),
                )
                .child(
                    entry_button(
                        s,
                        format!("lens-profile-delete-{i}"),
                        "ui:remove",
                        &format!("Delete {}", f.name),
                    )
                    .on_press(move |s: &mut State| s.remove_lens_profile(&name)),
                ),
        );
    }
    PanelParts::new(header, list)
}

/// The raw block's automatic lens corrections tool: vignetting, distortion and chromatic
/// aberration, each with its own switch.
const VIGNETTE_CORRECTION: &str = "builtin.raw.vignette";

/// Lens Corrections' switches (param keys), in the RAW panel's order.
const LENS_SWITCHES: [&str; 3] = ["vignetting", "distortion", "chromatic_aberration"];

/// Whether Lens Corrections' `key` switch is on in `rec`: the tool is in the raw block and
/// the switch is set there.
fn lens_switch_on(rec: &EditRecord, key: &str) -> bool {
    rec.raw.as_ref().is_some_and(|r| {
        r.tools
            .iter()
            .find(|t| t.tool.0 == VIGNETTE_CORRECTION)
            .is_some_and(|t| t.params.get::<bool>(key).unwrap_or(true))
    })
}

/// Flips Lens Corrections' `key` switch as one edit. The tool is in the raw block exactly
/// while one of its switches is on (Distortion and Chromatic aberration count only when the
/// file has that data): turning a switch on without it adds it with only that switch on,
/// turning the last one off removes it (so a photo without corrections has no instance, as
/// before the switches existed).
///
/// Distortion moves the corrected frame's valid area, so when the file has distortion data
/// a constrained Geometry is fitted again in the same edit (never zoomed out: see
/// [`refit_constrained_geometry`]). Chromatic aberration only moves red and blue, which
/// never leaves blank pixels, and other switches change nothing Geometry covers. This lives
/// here rather than in a tool callback: `on_change` sees only its own instance, and no hook
/// runs when the raw block changes.
fn toggle_lens_switch(s: &mut State, key: &'static str) {
    let Some(eng) = s.engine.clone() else { return };
    let available = s
        .rec
        .as_ref()
        .map(|rec| lens_warp_available(s, &eng, rec))
        .unwrap_or_default();
    let refits = key == "distortion" && available[0];
    // A switch counts as on only when it does something: Distortion and Chromatic
    // aberration show off on a file without that data.
    let shown_on = move |p: &prism_core::Params, i: usize, k: &str| {
        p.get::<bool>(k).unwrap_or(true) && (i == 0 || available[i - 1])
    };
    let Some(def) = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_CORRECTION))
        .cloned()
    else {
        return;
    };
    s.edit(Quality::Final, |rec| {
        let on = lens_switch_on(rec, key);
        let fresh = rec.instance(&def);
        let Some(raw) = rec.raw.as_mut() else { return };
        match raw.tools.iter().position(|t| t.tool == def.id) {
            Some(i) => {
                raw.tools[i].params.set(key, !on);
                let p = &raw.tools[i].params;
                if LENS_SWITCHES
                    .iter()
                    .enumerate()
                    .all(|(i, k)| !shown_on(p, i, k))
                {
                    raw.tools.remove(i);
                }
            }
            None => {
                let mut inst = fresh;
                for k in LENS_SWITCHES {
                    inst.params.set(k, k == key);
                }
                raw.tools.push(inst);
            }
        }
        if refits {
            refit_constrained_geometry(&eng, rec);
        }
    });
}

/// Re-runs the crop-rect path of every constrained Geometry instance (top level or inside a
/// masked group), so its `on_change` fits Scale to the current corrected frame (see
/// `geometry_follow_ups`). An automatic Scale follows the fit both ways; a Scale the user
/// set by hand (`scale_manual`) is only ever raised, since a Scale above the fit still
/// covers the crop.
fn refit_constrained_geometry(eng: &Engine, rec: &mut EditRecord) {
    fn walk(entries: &[StackEntry], out: &mut Vec<(InstanceId, ParamValue)>) {
        for e in entries {
            match e {
                StackEntry::Tool(i)
                    if i.enabled
                        && i.tool.0 == "builtin.geometry"
                        && prism_tools::geometry_constrain(&i.params) =>
                {
                    out.extend(i.params.get_at("crop.rect").map(|r| (i.id, r.clone())));
                }
                StackEntry::Tool(_) => {}
                StackEntry::Masked(ms) => walk(&ms.entries, out),
            }
        }
    }
    let mut ids = Vec::new();
    walk(&rec.stack, &mut ids);
    for (id, rect) in ids {
        let manual = rec.find(id).and_then(|i| {
            i.params
                .get_at_as::<bool>("geometry.scale_manual")
                .filter(|m| *m)
                .and_then(|_| i.params.get_at_as::<f32>("geometry.scale"))
        });
        let _ = eng.set_param(rec, id, &ParamPath::parse("crop.rect"), rect);
        let refit = rec
            .find(id)
            .and_then(|i| i.params.get_at_as::<f32>("geometry.scale"));
        if let (Some(scale), Some(refit)) = (manual, refit)
            && refit < scale
            && let Some(ParamValue::Struct(g)) = rec
                .find_mut(id)
                .and_then(|i| i.params.0.get_mut("geometry"))
        {
            g.insert("scale".into(), ParamValue::Float(scale));
            g.insert("scale_manual".into(), ParamValue::Bool(true));
        }
    }
}

/// Which of distortion and chromatic aberration the open photo's file carries: asks the
/// engine which warp a raw block with only that switch on would apply, as the context of
/// an untouched Geometry right after it (the first stack tool sees the developed frame;
/// raw block tools see the captured photo and carry no warp).
fn lens_warp_available(s: &State, eng: &Engine, rec: &EditRecord) -> [bool; 2] {
    if let Some((src, found)) = s.lens_warp_available.borrow().as_ref()
        && *src == rec.source
    {
        return *found;
    }
    let found = (|| {
        let raw = rec.raw.as_ref()?;
        let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
        let geometry = eng.registry().tool(&ToolId::new("builtin.geometry"))?;
        Some([1, 2].map(|on| {
            let mut probe = EditRecord::new(rec.source.clone());
            let mut inst = probe.instance(def);
            for (i, k) in LENS_SWITCHES.iter().enumerate() {
                inst.params.set(k, i == on);
            }
            probe.raw = Some(RawBlock {
                demosaic: raw.demosaic.clone(),
                tools: vec![inst],
            });
            let first = probe.instance(geometry);
            let id = first.id;
            probe.stack.push(StackEntry::Tool(first));
            eng.tool_ctx(&probe, id)
                .is_ok_and(|c| c.lens_warp.is_some())
        }))
    })()
    .unwrap_or_default();
    s.lens_warp_available
        .replace(Some((rec.source.clone(), found)));
    found
}

/// The Distortion and Chromatic aberration switches; each says whether the file carries
/// that correction. Without it the switch shows off and cannot be pressed.
fn raw_lens_warp_rows(s: &State, eng: &Engine, rec: &EditRecord) -> Vec<El> {
    if rec.raw.is_none() {
        return vec![];
    }
    let available = lens_warp_available(s, eng, rec);
    [
        ("raw-distortion", "Distortion", "distortion", available[0]),
        (
            "raw-chromatic-aberration",
            "Chromatic aberration",
            "chromatic_aberration",
            available[1],
        ),
    ]
    .into_iter()
    .map(|(el_key, label, key, found)| {
        let detail = if found {
            "Camera data"
        } else {
            "Not in this file"
        };
        let row = widgets::switch_row(
            el_key.into(),
            label,
            found && lens_switch_on(rec, key),
            !found,
            Some(detail),
        );
        if found {
            row.on_press(move |s: &mut State| toggle_lens_switch(s, key))
        } else {
            row
        }
    })
    .collect()
}

/// The Vignetting switch; its description says where the correction comes from. New raw
/// photos start with it on ([`DEFAULT_RAW_TOOLS`]).
fn raw_vignette_row(s: &State, eng: &Engine, rec: &EditRecord) -> Option<El> {
    let raw = rec.raw.as_ref()?;
    let def = eng.registry().tool(&ToolId::new(VIGNETTE_CORRECTION))?;
    let inst = raw.tools.iter().find(|t| t.tool == def.id);
    let on = lens_switch_on(rec, "vignetting");
    let cached = s
        .vignette_source
        .borrow()
        .as_ref()
        .filter(|(src, _, _)| *src == rec.source)
        .map(|(_, rev, text)| (*rev, text.clone()));
    let source = match cached {
        Some((rev, text)) if rev == s.edit_rev => text,
        _ => {
            use prism_tools::vignette_correction::{Source, source};
            // Every raw instance sees the same source metadata; the demosaic always exists.
            let ctx = eng.tool_ctx(rec, raw.demosaic.id).ok()?;
            // Cache-only: `None` until a render of this edit has computed the probe.
            // With Vignetting off the probe holds no correction, not an empty estimate.
            let probe = inst
                .filter(|_| on)
                .and_then(|i| eng.frame_probe_value(rec, i.id).ok().flatten());
            let found = source(&ctx, true, probe.as_deref());
            if on && probe.is_none() && found == Source::Estimated {
                // Whether the estimate found anything is not known yet: show the last
                // known status and ask again on the next frame.
                cached.map_or_else(|| "…".to_string(), |(_, text)| text)
            } else {
                let text = found.to_string();
                s.vignette_source
                    .replace(Some((rec.source.clone(), s.edit_rev, text.clone())));
                text
            }
        }
    };
    Some(
        widgets::switch_row(
            "raw-vignette".into(),
            "Vignetting",
            on,
            false,
            Some(&source),
        )
        .on_press(|s: &mut State| toggle_lens_switch(s, "vignetting")),
    )
}

/// The open panel's content. Which panel is open is decided by [`panel_view`]; nothing but the
/// photo and bottom row is drawn when none is.
fn panel(s: &State, k: &Kit, width: f32, scale: f32) -> PanelParts {
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        return PanelParts::body(col());
    };
    let view = panel_view(s);
    match view {
        PanelView::Stack => stack_panel(s, eng, rec),
        PanelView::Tool(id) => tool_panel(s, eng, id, k, width, scale),
        PanelView::Raw => raw_panel(s, eng, rec).unwrap_or_else(|| PanelParts::body(col())),
        PanelView::Layer(id) => masks::layer_panel(s, id, k, width, scale),
        PanelView::MaskFeather(id) => masks::feather_panel(s, id, k, width, scale),
        PanelView::MaskLayers(id) => masks::layers_panel(s, id),
        PanelView::Tools => tool_row::tools_panel(s, eng),
        PanelView::Hidden => PanelParts::body(col()),
    }
}

/// A panel's content: its header (title and header buttons), pinned at the panel's top, and
/// the rows under it, which scroll beneath the header when they don't fit ([`panel_shell`]).
/// A panel without a header scrolls whole.
pub(crate) struct PanelParts {
    header: Option<El>,
    body: El,
    /// Pinned under the scrolling body, just above the bottom row.
    footer: Option<El>,
}

impl PanelParts {
    /// A panel with a pinned `header` over `body`; both fade in as the panel's content changes.
    pub(crate) fn new(header: El, body: El) -> Self {
        Self {
            header: Some(panel_content_transition(header)),
            body: panel_content_transition(body),
            footer: None,
        }
    }

    /// Pins `footer` under the scrolling body.
    pub(crate) fn with_footer(mut self, footer: Option<El>) -> Self {
        self.footer = footer;
        self
    }

    /// A panel that scrolls whole: `body` already carries its header and transition.
    pub(crate) fn body(body: El) -> Self {
        Self {
            header: None,
            body,
            footer: None,
        }
    }

    /// The header over the body in one column, scrolling together.
    #[cfg(test)]
    pub(crate) fn whole(self) -> El {
        col()
            .w_full()
            .children(self.header)
            .child(self.body)
            .children(self.footer)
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
        ParamKind::Struct { fields } => wheel_group(
            &fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| &f.kind)
                .collect::<Vec<_>>(),
        ),
        ParamKind::List { item, .. } => kind_has_wheel_group(item),
        _ => false,
    }
}

/// Whether a parameter list holds several curves (rendered as one tab-selected curve group).
fn has_curve_group(kinds: &[&ParamKind]) -> bool {
    let curves = kinds
        .iter()
        .filter(|k| matches!(k, ParamKind::Curve { .. }))
        .count();
    curves >= 2 || kinds.iter().any(|k| kind_has_curve_group(k))
}

fn kind_has_curve_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::Struct { fields } => has_curve_group(
            &fields
                .iter()
                .filter(|f| !f.hidden)
                .map(|f| &f.kind)
                .collect::<Vec<_>>(),
        ),
        ParamKind::List { item, .. } => kind_has_curve_group(item),
        _ => false,
    }
}

/// Whether a parameter list holds a `List<Struct>` colour-band group (e.g. HSL).
fn has_band_group(kinds: &[&ParamKind]) -> bool {
    kinds.iter().any(|k| kind_has_band_group(k))
}

/// True when a list item struct can use the HSL-style colour-band UI: every field must be
/// a float. Anything else (bools, enums, colours, …) falls back to the generic list editor
/// so no field is silently dropped.
fn band_fields(fields: &[ParamSpec]) -> bool {
    fields.iter().any(|f| !f.hidden)
        && fields
            .iter()
            .filter(|f| !f.hidden)
            .all(|f| matches!(f.kind, ParamKind::Float { .. }))
}

fn kind_has_band_group(kind: &ParamKind) -> bool {
    match kind {
        ParamKind::List { item, default_len } => {
            *default_len >= 2
                && matches!(item.as_ref(), ParamKind::Struct { fields } if band_fields(fields))
        }
        ParamKind::Struct { fields } => fields
            .iter()
            .any(|f| !f.hidden && kind_has_band_group(&f.kind)),
        _ => false,
    }
}

/// The natural height of a panel's plain rows of controls: `fixed` points of controls that keep
/// their size, and `sliders` slider rows, which pack into a short panel ([`Rows::track_h`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Rows {
    fixed: f32,
    sliders: u16,
    /// The last row is a slider, whose hit area reaches past it ([`Rows::tail`]).
    last_slider: bool,
}

impl Rows {
    fn fixed(h: f32) -> Self {
        Rows {
            fixed: h,
            sliders: 0,
            last_slider: false,
        }
    }

    fn sliders(n: u16) -> Self {
        Rows {
            fixed: 0.0,
            sliders: n,
            last_slider: n > 0,
        }
    }

    /// The height at full size.
    fn height(self) -> f32 {
        self.fixed + f32::from(self.sliders) * widgets::SLIDER_ROW_H
    }

    /// The room kept under the rows when their sliders' track zones are `track_h` tall: a last
    /// slider's 48 pt hit area reaches `(48 − track_h) / 2` past its row; the panel's bottom pad
    /// covers that at full size, and this the rest, so the panel's clip never cuts it.
    fn tail(self, track_h: f32) -> f32 {
        if self.last_slider {
            (widgets::SLIDER_TRACK_H - track_h).max(0.0) * 0.5
        } else {
            0.0
        }
    }

    /// The slider track zone that fits these rows (and their [`Rows::tail`]) into `room`: full
    /// size when they fit as they are; shrunk evenly when that makes them fit whole; full size
    /// again when even [`widgets::SLIDER_TRACK_MIN`] zones don't fit, so the panel scrolls rows
    /// of the usual size.
    fn track_h(self, room: f32) -> f32 {
        if self.sliders == 0 || self.height() <= room {
            return widgets::SLIDER_TRACK_H;
        }
        // room = fixed + n (label + t) + tail(t), with tail(t) = (32 − t) / 2 under a last slider.
        let n = f32::from(self.sliders);
        let last = if self.last_slider { 1.0 } else { 0.0 };
        let track_h = (room
            - self.fixed
            - n * widgets::CONTROL_LABEL_H
            - last * widgets::SLIDER_TRACK_H * 0.5)
            / (n - last * 0.5);
        if track_h >= widgets::SLIDER_TRACK_MIN {
            track_h.min(widgets::SLIDER_TRACK_H)
        } else {
            widgets::SLIDER_TRACK_H
        }
    }
}

impl std::ops::Add for Rows {
    type Output = Rows;
    fn add(self, o: Rows) -> Rows {
        let empty = o.sliders == 0 && o.fixed == 0.0;
        Rows {
            fixed: self.fixed + o.fixed,
            sliders: self.sliders + o.sliders,
            last_slider: if empty {
                self.last_slider
            } else {
                o.last_slider
            },
        }
    }
}

/// The rows [`Ctl::value`] lays out for one parameter `width` wide; `None` when its height isn't
/// known up front.
fn control_rows(kind: &ParamKind, width: f32) -> Option<Rows> {
    use ParamKind as K;
    match kind {
        K::Float { .. } | K::Int { .. } | K::Angle { .. } => Some(Rows::sliders(1)),
        K::Bool { .. } => Some(Rows::fixed(widgets::SWITCH_ROW_H)),
        K::Matrix3 { .. } => Some(Rows::fixed(widgets::MATRIX_H)),
        K::Color { .. } => Some(Rows::fixed(widgets::color_height(width))),
        K::Range { .. } => Some(Rows::fixed(widgets::RANGE_H)),
        _ => None,
    }
}

/// The plain rows under the header of panel `view` (a tool's, a mask feather's or a mask
/// layer's), White Balance's own rows included; `None` for other panels and for tools with
/// groups, tabs or controls of unknown height. Several callers ask each frame, so the answer is
/// kept until the view, the panel's width or the record changes ([`State::rows_cache`]).
fn panel_rows(s: &State, view: PanelView) -> Option<Rows> {
    let key = (view, panel_width().to_bits(), s.edit_rev);
    if let Some((k, rows)) = s.rows_cache.get()
        && k == key
    {
        return rows;
    }
    let rows = model_rows(s, view, panel_width());
    s.rows_cache.set(Some((key, rows)));
    rows
}

/// [`panel_rows`] computed afresh for controls `width` wide.
fn model_rows(s: &State, view: PanelView, width: f32) -> Option<Rows> {
    let id = match view {
        PanelView::Layer(id) => return masks::layer_rows(s, id, width),
        PanelView::Tool(id) | PanelView::MaskFeather(id) => id,
        _ => return None,
    };
    let inst = s.find_instance(id)?;
    let def = s.engine.as_ref()?.registry().tool(&inst.tool)?;
    let kinds = shown_kinds(def);
    if wheel_group(&kinds) || has_curve_group(&kinds) || has_band_group(&kinds) || tabbed(def) {
        return None;
    }
    let wb = if white_balance::is_white_balance(&def.id) {
        white_balance::rows_height(s, id)
    } else {
        0.0
    };
    kinds.iter().try_fold(Rows::fixed(wb), |rows, k| {
        Some(rows + control_rows(k, width)?)
    })
}

/// The kinds of `def`'s shown parameters.
fn shown_kinds(def: &ToolDef) -> Vec<&ParamKind> {
    def.params
        .iter()
        .filter(|p| !p.hidden)
        .map(|p| &p.kind)
        .collect()
}

/// The open panel's plain rows ([`panel_rows`]) and their track zone: packed to fit
/// [`panel_room`] when they need it, else full size.
fn packed_rows(s: &State) -> Option<(Rows, f32)> {
    let rows = panel_rows(s, panel_view(s))?;
    Some((rows, rows.track_h(panel_room(s))))
}

/// The track zone of the open panel's slider rows ([`packed_rows`]).
fn slider_track_h(s: &State) -> f32 {
    packed_rows(s).map_or(widgets::SLIDER_TRACK_H, |(_, track_h)| track_h)
}

/// The room a packed panel keeps under its rows ([`Rows::tail`]), when it needs any.
fn packed_tail(s: &State) -> Option<El> {
    let h = packed_rows(s).map_or(0.0, |(rows, track_h)| rows.tail(track_h));
    (h > 0.0).then(|| el().key("panel-tail").w_full().h(h).a11y_hidden())
}

/// Height of the panel between the photo and the tool row in points: [`content_height`], at
/// most a third of the window so the photo stays large (wheel and curve groups shrink, plain
/// rows pack, [`slider_track_h`]; what still doesn't fit scrolls).
fn panel_height(s: &State, view: PanelView) -> f32 {
    let h = content_height(s, view);
    let h = match s.window_h.get() {
        wh if wh > 0.0 => h.min((wh / 3.0).floor()),
        _ => h,
    };
    // The Guided panel's Done footer comes on top of the cap, so its rows keep their room
    // (in landscape the cap alone would leave almost none).
    match view {
        PanelView::Tool(id) => h + pending_guides::footer_height(s, id),
        _ => h,
    }
}

/// The editor shows its bottom row (the tool row, in Mask mode led by the Layers cell) under
/// every panel, a selected mask layer's included; only Mask mode without a mask shows just its
/// bar.
fn bottom_row_shown(s: &State) -> bool {
    !(s.masks.open() && s.masks.open_mask().is_none())
}

/// The height the open panel leaves under its header for its content: what a wheel or curve
/// group sizes itself to, so it shows whole without scrolling, and what plain rows pack their
/// sliders into ([`slider_track_h`]).
fn panel_room(s: &State) -> f32 {
    panel_height(s, panel_view(s)) - PANEL_HEADER_H - PANEL_PAD_B
}

/// The height a panel's content asks for in points: sized to fit wheel groups, curve groups,
/// band groups and tabs; plain rows of controls at their natural height ([`panel_rows`]); else
/// [`PANEL_H`].
fn content_height(s: &State, view: PanelView) -> f32 {
    match view {
        PanelView::Hidden => return 0.0,
        PanelView::Raw => return RAW_PANEL_H,
        PanelView::MaskLayers(_) => return masks::layers_height(s),
        _ => {}
    }
    match (panel_rows(s, view), view) {
        (Some(rows), _) => return PANEL_HEADER_H + rows.height() + PANEL_PAD_B,
        (None, PanelView::Layer(_)) => return LAYER_PANEL_H,
        _ => {}
    }
    if let PanelView::Tool(id) | PanelView::MaskFeather(id) = view
        && let Some(inst) = s.find_instance(id)
        && let Some(def) = s
            .engine
            .as_ref()
            .and_then(|e| e.registry().tool(&inst.tool))
    {
        let kinds = shown_kinds(def);
        if wheel_group(&kinds) {
            return WHEEL_PANEL_H;
        }
        if has_curve_group(&kinds) {
            return CURVE_PANEL_H;
        }
        if has_band_group(&kinds) {
            return BAND_PANEL_H;
        }
        if tabbed(def) {
            return TABBED_PANEL_H;
        }
    }
    PANEL_H
}

/// The bottom panel's height: 0 while the controls are hidden.
fn desired_panel_height(s: &State) -> f32 {
    if s.chrome_hidden {
        0.0
    } else {
        panel_height(s, panel_view(s))
    }
}

/// How much less room the photo stage has than with only the top bar and bottom row around
/// it: the panel's height (less the bottom row's when there is none), or minus those bars
/// while the controls are hidden. Its changes drive the stage resize animation.
fn chrome_height(s: &State) -> f32 {
    if s.chrome_hidden {
        -(HEADER_H + TOOL_ROW_H)
    } else if bottom_row_shown(s) {
        desired_panel_height(s)
    } else {
        desired_panel_height(s) - TOOL_ROW_H
    }
}

/// Which panel the bottom area shows. Precedence: Mask mode's own panel first
/// ([`masks::panel_view`]), then the stack, then the tools browser, then the open
/// tool (committed or pending), then RAW. The stack and a tool are independent (closing the
/// stack returns to the tool); selecting a tool or RAW clears the others. Mask mode shows its
/// own while a layer is selected or the Layers or feather's panel is open, and none without a
/// mask ([`masks::panel_view`]); opening any other panel closes those.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelView {
    Hidden,
    Tool(InstanceId),
    Stack,
    Raw,
    /// Mask mode's selected layer.
    Layer(InstanceId),
    /// The selected mask's whole feather (its instance).
    MaskFeather(InstanceId),
    /// The selected mask's Layers panel (the mask), from the Layers cell.
    MaskLayers(InstanceId),
    /// The tools browser (the tool row's All).
    Tools,
}

fn panel_view(s: &State) -> PanelView {
    if let Some(v) = masks::panel_view(s) {
        return v;
    }
    let rec = s.rec.as_ref();
    if s.show_stack && rec.is_some() {
        return PanelView::Stack;
    }
    if s.tools_open && rec.is_some() {
        return PanelView::Tools;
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

/// Whether a clean single tap on the photo hides or shows the controls: there is a photo, and
/// no interactive canvas mode owns taps on it (a selected mask layer, an armed eyedropper, the
/// crop view, or an open tool with on-canvas handles or armed guide drawing).
fn can_toggle_chrome(s: &State) -> bool {
    if s.rec.is_none() || !s.has_preview {
        return false;
    }
    if s.masks.layer_selected() {
        return false;
    }
    if eyedropper::any_armed(s) {
        return false;
    }
    if crop_view(s).is_some() {
        return false;
    }
    if let PanelView::Tool(id) = panel_view(s)
        && let (Some(eng), Some(inst)) = (s.engine.as_ref(), s.find_instance(id))
        && let Some(def) = eng.registry().tool(&inst.tool)
        && inst.enabled
    {
        // Armed Guided Upright owns one-finger drags and taps. Unarmed, a tap off the guides
        // goes to the photo, so the tap still toggles the controls there.
        if has_canvas_targets(visible_specs(s, id, def)) || s.guided_open == Some(id) {
            return false;
        }
    }
    true
}

/// Photo pan (or, with a tool's sliders open, adjusting them: [`photo_adjust`]), animated
/// double-tap zoom, double-tap-and-drag continuous zoom (Google Photos style: drag down to
/// zoom in, drag up to zoom out), a single tap hiding or showing the controls (hiding and both
/// taps of a double-tap need the photo itself; while hidden, a tap anywhere on the stage shows
/// them), and press-and-hold "show original" (in Mask mode: the edit with the selected mask
/// off)
/// (shared by the preview surface and by `widgets::on_canvas` when a press misses all handles).
pub(crate) fn handle_photo_drag(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    if !s.has_preview {
        return;
    }
    if d.w > 0.0 && d.h > 0.0 {
        s.zoom.stage.set([d.w, d.h]);
    }
    let now = tx.clock().max(s.clock);
    match d.phase {
        Phase::Down => {
            s.pending_chrome_toggle = None;
            // Both taps of a double-tap land on the photo (the first one arms `photo_last_tap`
            // only there), so a second tap off it neither zooms nor starts a drag-zoom. After a
            // first tap that closed the panel, the photo has grown and moved under the finger:
            // the second tap only has to land near the first.
            let is_double_tap = s.photo_last_tap.is_some_and(|(t0, p0, closed_panel)| {
                let dt = now - t0;
                (0.0..=DOUBLE_TAP_WINDOW_SECS).contains(&dt)
                    && (d.x - p0[0]).hypot(d.y - p0[1]) <= DOUBLE_TAP_SLOP
                    && (closed_panel || on_photo(&s.zoom, drag_stage(s, d), aspect, [d.x, d.y]))
            });
            if is_double_tap {
                // Defer toggle vs continuous drag until Move or Up:
                // - Lifting without moving toggles fit <-> 100% with ease-out animation.
                // - Dragging vertically zooms continuously anchored at the double-tap point.
                // Never arm press-and-hold Original or pan on the second tap.
                s.photo_last_tap = None;
                s.zoom_anim = None;
                s.zoom_gesture_active = false;
                s.cancel_original_speculation();
                s.end_original_hold();
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
                let start_pan = if s.zoom.is_zoomed() {
                    s.zoom.clamped_pan(aspect)
                } else {
                    [0.0, 0.0]
                };
                s.double_tap_drag = Some(DoubleTapDrag {
                    anchor: [d.x, d.y],
                    start_zoom: s.zoom.zoom,
                    start_pan,
                    active: false,
                });
                return;
            }
            s.double_tap_drag = None;
            s.zoom_anim = None;
            s.hold_armed = true;
            tx.drag_repeat_after(Duration::from_millis(HOLD_ORIGINAL_MS));
            if s.zoom.is_zoomed() {
                s.zoom.reclamp(aspect);
                s.zoom.drag_start_pan = Some(s.zoom.pan);
                s.zoom.drag_moved = false;
                // Speculatively render Original for the visible tile set in ONE ROI batch as
                // soon as a single-finger press begins so it is ready by the 300 ms hold mark.
                s.speculate_original_tiles();
            } else {
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
            }
        }
        Phase::Move => {
            if let Some(mut dtd) = s.double_tap_drag {
                if tx.drag_repeat() {
                    tx.live_only();
                    return;
                }
                if !dtd.active {
                    if d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP {
                        tx.live_only();
                        return;
                    }
                    dtd.active = true;
                }
                let was_zoomed = s.zoom.is_zoomed();
                let was_ind = s.show_render_indicator;
                s.begin_zoom_gesture();
                let effective_dy = if d.dy.abs() > PHOTO_TOUCH_SLOP {
                    d.dy - d.dy.signum() * PHOTO_TOUCH_SLOP
                } else {
                    0.0
                };
                let factor = 2.0f32.powf(effective_dy / DOUBLE_TAP_ZOOM_PTS_PER_DOUBLING);
                let base = s.zoom.with_zoom_pan(dtd.start_zoom, dtd.start_pan);
                let (next_zoom, next_pan) =
                    base.compute_zoom_at(dtd.start_zoom * factor, dtd.anchor, aspect, s.frame_px);
                if next_zoom <= 1.001 {
                    s.zoom.reset();
                } else {
                    s.zoom.zoom = next_zoom;
                    s.zoom.pan = next_pan;
                }
                s.sync_zoom_live();
                s.double_tap_drag = Some(dtd);
                if was_zoomed == s.zoom.is_zoomed() && was_ind == s.show_render_indicator {
                    tx.live_only();
                } else {
                    tx.instant();
                }
                return;
            }
            if s.photo_adjust.active() {
                if tx.drag_repeat() {
                    tx.live_only();
                } else {
                    photo_adjust::drag(s, d, tx);
                }
                return;
            }
            if tx.drag_repeat() {
                if s.hold_armed
                    && !s.holding_original
                    && !s.zoom.drag_moved
                    && d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP
                {
                    s.hold_armed = false;
                    s.photo_last_tap = None;
                    s.zoom.drag_start_pan = None;
                    s.start_original_hold();
                    tx.instant();
                } else {
                    tx.live_only();
                }
                return;
            }
            if s.holding_original {
                tx.live_only();
                return;
            }
            // Past the slop, a tool with sliders open turns the drag into an adjustment.
            if d.dx.hypot(d.dy) >= PHOTO_TOUCH_SLOP && !s.zoom.drag_moved && photo_adjust::start(s)
            {
                s.hold_armed = false;
                s.cancel_original_speculation();
                s.photo_last_tap = None;
                s.zoom.drag_start_pan = None;
                // Rebuild now: the photo drops its two-finger handlers while adjusting.
                tx.instant();
                photo_adjust::drag(s, d, tx);
                return;
            }
            if d.dx.hypot(d.dy) >= PHOTO_TOUCH_SLOP {
                if s.hold_armed {
                    s.cancel_original_speculation();
                }
                s.photo_last_tap = None;
            }
            let Some(start) = s.zoom.drag_start_pan else {
                tx.live_only();
                return;
            };
            if !s.zoom.drag_moved && d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP {
                tx.live_only();
                return;
            }
            let was_ind = s.show_render_indicator;
            s.cancel_original_speculation();
            s.photo_last_tap = None;
            s.zoom.drag_moved = true;
            s.begin_zoom_gesture();
            s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
            s.sync_zoom_live();
            if was_ind == s.show_render_indicator {
                tx.live_only();
            } else {
                tx.instant();
            }
        }
        Phase::Up => {
            if let Some(dtd) = s.double_tap_drag.take() {
                s.zoom_gesture_active = false;
                if d.cancelled() {
                    if dtd.active {
                        if dtd.start_zoom <= 1.001 {
                            s.zoom.reset();
                            s.finish_unzoom();
                        } else {
                            s.zoom.zoom = dtd.start_zoom;
                            s.zoom.pan = dtd.start_pan;
                            s.zoom.reclamp(aspect);
                            s.schedule_zoom_tiles(Quality::Final);
                        }
                        tx.instant();
                    }
                    return;
                }
                if dtd.active {
                    if s.zoom.is_zoomed() {
                        s.schedule_zoom_tiles(Quality::Final);
                    } else {
                        s.finish_unzoom();
                    }
                    tx.instant();
                    return;
                }
                // Released without dragging: plain double-tap toggles fit <-> 100% with animation.
                s.start_double_tap_zoom(dtd.anchor, aspect, tx);
                return;
            }
            if s.photo_adjust.active() {
                s.hold_armed = false;
                photo_adjust::drag(s, d, tx);
                return;
            }
            let was_holding = s.holding_original;
            let was_armed = s.hold_armed;
            s.hold_armed = false;
            if was_holding {
                s.photo_last_tap = None;
                s.end_original_hold();
                s.zoom.drag_start_pan = None;
                s.zoom.drag_moved = false;
                tx.instant();
                return;
            }
            if was_armed {
                s.cancel_original_speculation();
            }
            let start = s.zoom.drag_start_pan.take();
            let moved = std::mem::take(&mut s.zoom.drag_moved);
            let was_gesture = std::mem::take(&mut s.zoom_gesture_active);
            if d.cancelled() {
                s.photo_last_tap = None;
                if moved && let Some(start) = start {
                    s.zoom.set_pan(start, aspect);
                    tx.instant();
                    s.schedule_zoom_tiles(Quality::Final);
                } else if was_gesture {
                    tx.instant();
                }
                return;
            }
            if moved {
                s.photo_last_tap = None;
                if let Some(start) = start {
                    s.zoom.set_pan([start[0] + d.dx, start[1] + d.dy], aspect);
                    tx.instant();
                    s.schedule_zoom_tiles(Quality::Final);
                }
                return;
            }
            // Clean single tap (no hold, no pan, within touch slop). With a bottom panel open,
            // a tap on the photo or the empty stage closes the panel and never toggles the
            // controls; one on the photo still arms a double-tap, so a second tap zooms.
            // Otherwise, on the photo itself it arms for double-tap, and on a plain photo
            // surface toggles the controls once no second tap follows. On the empty stage
            // around the photo it only shows hidden controls: hiding them, and zooming, take a
            // tap on the photo.
            let tap = d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP;
            let photo = on_photo(&s.zoom, drag_stage(s, d), aspect, [d.start_x, d.start_y]);
            if tap && tap_closes_panel(s) {
                close_open_panel(s);
                s.pending_chrome_toggle = None;
                s.photo_last_tap = photo.then_some((now, [d.start_x, d.start_y], true));
                tx.animated();
                return;
            }
            s.photo_last_tap = (tap && photo).then_some((now, [d.start_x, d.start_y], false));
            if tap && (photo || s.chrome_hidden) && can_toggle_chrome(s) {
                s.pending_chrome_toggle = Some(now);
                tx.wake_after(Duration::from_secs_f64(DOUBLE_TAP_WINDOW_SECS + 0.02));
            } else {
                s.pending_chrome_toggle = None;
            }
        }
    }
}

/// Whether a tap reaching the photo closes the open bottom panel: one is open and showing,
/// and no tool takes taps on the photo as input. A brush painting and a gradient being placed
/// never hand their taps to the photo; an armed eyedropper and the Guided Upright panel
/// (picking, deleting and drawing guides) hand some on, which stay theirs.
fn tap_closes_panel(s: &State) -> bool {
    !s.chrome_hidden
        && !eyedropper::any_armed(s)
        && s.guided_open.is_none()
        && panel_view(s) != PanelView::Hidden
}

/// Closes the open bottom panel, whichever it is: a selected mask layer's goes with it (its
/// mask is selected again).
fn close_open_panel(s: &mut State) {
    // Unapplied guides ask first; a swipe that opens the dialog springs the panel back.
    if pending_guides::hold(s, close_open_panel) {
        return;
    }
    leave_guided(s);
    close_panels(s);
}

/// `stage` (`[w, h]`) scaled by `k` about its centre, as `[x, y, w, h]` in the stage.
fn overlay_rect([w, h]: [f32; 2], k: f32) -> [f32; 4] {
    [w * (1.0 - k) * 0.5, h * (1.0 - k) * 0.5, w * k, h * k]
}

/// The size of the stage a photo drag `d` runs on.
fn drag_stage(s: &State, d: &Drag) -> [f32; 2] {
    if d.w > 0.0 && d.h > 0.0 {
        [d.w, d.h]
    } else {
        s.zoom.stage.get()
    }
}

/// Whether stage point `p` lies on the photo as `zoom` shows it in a `stage`, not on the empty
/// stage around it.
fn on_photo(zoom: &ZoomView, stage: [f32; 2], aspect: f32, p: [f32; 2]) -> bool {
    let [x, y, w, h] = zoom.image_rect(stage[0], stage[1], aspect);
    (x..=x + w).contains(&p[0]) && (y..=y + h).contains(&p[1])
}

/// Two-finger pinch (and Ctrl+wheel) zooming about the pinch midpoint. Transforms the whole
/// photo layer group via a single GPU `Live` scale+offset during the gesture (`tx.live_only`)
/// with zero `view()` rebuilds or engine/tile calls, then bakes and renders sharp tiles on end.
fn handle_photo_magnify(s: &mut State, e: MagnifyEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    // In the crop view a pinch resizes the crop, not the view.
    if let Some(CropView::Crop(id)) = crop_view(s) {
        return crop_frame::pinch(s, id, e, tx);
    }
    let was_zoomed = s.zoom.is_zoomed();
    let was_ind = s.show_render_indicator;
    let was_anim = s.zoom_anim.is_some();
    let was_holding = s.holding_original;
    // Not reached while adjusting (the photo drops this handler); a desktop gesture landing
    // before that rebuild ends the adjustment, keeping its value.
    photo_adjust::end(s);
    s.clear_photo_tap();
    s.cancel_original_speculation();
    s.end_original_hold();
    let factor = (1.0 + e.delta).clamp(0.1, 10.0);
    s.zoom
        .zoom_at(s.zoom.zoom * factor, [e.x, e.y], aspect, s.frame_px);
    if e.wheel {
        // Ctrl+wheel arrives as unphased `Moved` ticks and never sends `Ended`. Finish the
        // interaction each tick: without this `zoom_gesture_active` would stay set forever
        // and `poll` would suppress all sharp-tile scheduling.
        s.zoom_gesture_active = false;
        tx.instant();
        if s.zoom.is_zoomed() {
            s.schedule_zoom_tiles(Quality::Final);
        } else {
            s.finish_unzoom();
        }
        return true;
    }
    match e.phase {
        GesturePhase::Ended => {
            s.zoom_gesture_active = false;
            tx.instant();
            if s.zoom.is_zoomed() {
                s.schedule_zoom_tiles(Quality::Final);
            } else {
                s.finish_unzoom();
            }
        }
        GesturePhase::Began | GesturePhase::Moved => {
            s.begin_zoom_gesture();
            s.sync_zoom_live();
            if was_zoomed == s.zoom.is_zoomed()
                && was_ind == s.show_render_indicator
                && !was_anim
                && !was_holding
            {
                tx.live_only();
            } else {
                tx.instant();
            }
        }
    }
    true
}

/// Two-finger touch pan during pinch (and desktop trackpad pan while zoomed). Uses the same
/// live GPU offset path (`tx.live_only`) during the gesture and renders sharp tiles on end.
fn handle_photo_wheel(s: &mut State, e: WheelEvent, aspect: f32, tx: &mut Tx) -> bool {
    if !s.has_preview {
        return false;
    }
    // The crop view keeps its box framed: no two-finger or trackpad pan.
    if matches!(crop_view(s), Some(CropView::Crop(_))) {
        return true;
    }
    if e.touch {
        let was_active = s.zoom_gesture_active;
        let was_ind = s.show_render_indicator;
        let was_anim = s.zoom_anim.is_some();
        let was_holding = s.holding_original;
        // As in `handle_photo_magnify`: not reached while adjusting.
        photo_adjust::end(s);
        s.clear_photo_tap();
        s.cancel_original_speculation();
        s.end_original_hold();
        match e.phase {
            GesturePhase::Ended => {
                s.zoom_gesture_active = false;
                if s.zoom.is_zoomed() {
                    let moved = e.dx != 0.0 || e.dy != 0.0;
                    if moved {
                        s.zoom.pan_by(e.dx, e.dy, aspect);
                    }
                    if was_active || moved || !s.tile_worker.is_busy() {
                        tx.instant();
                        s.schedule_zoom_tiles(Quality::Final);
                    } else if !was_anim && !was_holding {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else if was_active {
                    tx.instant();
                    s.finish_unzoom();
                } else if !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
            GesturePhase::Began | GesturePhase::Moved => {
                if s.zoom.is_zoomed() {
                    s.begin_zoom_gesture();
                    if e.dx != 0.0 || e.dy != 0.0 {
                        s.zoom.pan_by(e.dx, e.dy, aspect);
                    }
                    s.sync_zoom_live();
                    if was_ind == s.show_render_indicator && !was_anim && !was_holding {
                        tx.live_only();
                    } else {
                        tx.instant();
                    }
                } else if !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
        }
        return true;
    }
    if !s.zoom.is_zoomed() {
        return false;
    }
    let was_ind = s.show_render_indicator;
    let was_anim = s.zoom_anim.is_some();
    let was_holding = s.holding_original;
    s.clear_photo_tap();
    s.cancel_original_speculation();
    s.end_original_hold();
    if e.dx != 0.0 || e.dy != 0.0 {
        s.zoom.pan_by(e.dx, e.dy, aspect);
    }
    // Notched mouse wheels and unphased wheel ticks never send `Ended`; a `Moved` with no
    // gesture already open is the same case. Finish immediately so sharp tiles are
    // scheduled instead of `zoom_gesture_active` wedging every later frame.
    let unphased =
        e.notch || !e.precise || (e.phase == GesturePhase::Moved && !s.zoom_gesture_active);
    match e.phase {
        GesturePhase::Ended => {
            s.zoom_gesture_active = false;
            tx.instant();
            s.schedule_zoom_tiles(Quality::Final);
        }
        GesturePhase::Began | GesturePhase::Moved => {
            if unphased {
                s.zoom_gesture_active = false;
                tx.instant();
                s.schedule_zoom_tiles(Quality::Final);
            } else {
                s.begin_zoom_gesture();
                s.sync_zoom_live();
                if was_ind == s.show_render_indicator && !was_anim && !was_holding {
                    tx.live_only();
                } else {
                    tx.instant();
                }
            }
        }
    }
    true
}

/// `Engine::tool_ctx` for `inst`, whether it is committed in `rec.stack` or still pending
/// (then as if inserted in its place).
fn tool_ctx_for(
    eng: &Engine,
    rec: &EditRecord,
    inst: &Instance,
    pending: Option<Place>,
) -> Option<Ctx> {
    let Some(place) = pending else {
        return eng.tool_ctx(rec, inst.id).ok();
    };
    let mut tmp = rec.clone();
    place.insert(eng, &mut tmp, inst.clone());
    eng.tool_ctx(&tmp, inst.id).ok()
}

/// Deterministic 64-bit signature of what `inst`'s histogram reads: `source.id`, `raw`
/// settings, every entry of [`entries_before`], and the masks of the stacks around it
/// ([`mask_path`]: id, enabled, opacity, layers, modifiers and invert, not their entries,
/// which `entries_before` already covers up to `inst`). Changing `inst`'s own
/// parameters (e.g. during a geometry slider drag) leaves this signature unchanged. Values
/// are hashed field by field, without allocating; [`State::prefix_sig`] caches the result.
fn tool_prefix_sig(eng: &Engine, rec: &EditRecord, inst: &Instance, pending: Option<Place>) -> u64 {
    use std::hash::{Hash, Hasher};

    fn hash_f32(h: &mut impl Hasher, x: f32) {
        (if x == 0.0 { 0.0f32 } else { x }).to_bits().hash(h);
    }
    fn hash_val(h: &mut impl Hasher, v: &ParamValue) {
        std::mem::discriminant(v).hash(h);
        match v {
            ParamValue::Float(x) => hash_f32(h, *x),
            ParamValue::Int(i) => i.hash(h),
            ParamValue::Bool(b) => b.hash(h),
            ParamValue::Enum(e) => e.hash(h),
            ParamValue::Range(r) => {
                hash_f32(h, r.lo);
                hash_f32(h, r.hi);
                hash_f32(h, r.feather);
            }
            ParamValue::Color(c) => {
                for &x in c {
                    hash_f32(h, x);
                }
            }
            ParamValue::Wheel(w) => {
                hash_f32(h, w.hue);
                hash_f32(h, w.sat);
                hash_f32(h, w.lum);
            }
            ParamValue::Curve(c) => {
                c.points.len().hash(h);
                for p in &c.points {
                    hash_f32(h, p.x);
                    hash_f32(h, p.y);
                }
            }
            ParamValue::Point(p) => {
                hash_f32(h, p.x);
                hash_f32(h, p.y);
            }
            ParamValue::Rect(r) => {
                hash_f32(h, r.min.x);
                hash_f32(h, r.min.y);
                hash_f32(h, r.max.x);
                hash_f32(h, r.max.y);
            }
            ParamValue::Struct(m) => {
                m.len().hash(h);
                for (k, val) in m {
                    k.hash(h);
                    hash_val(h, val);
                }
            }
            ParamValue::List(items) => {
                items.len().hash(h);
                for val in items {
                    hash_val(h, val);
                }
            }
            ParamValue::Gradient(ramp) => {
                ramp.stops.len().hash(h);
                for stop in &ramp.stops {
                    hash_f32(h, stop.pos);
                    for &x in &stop.color {
                        hash_f32(h, x);
                    }
                }
            }
            ParamValue::Matrix3(m) => {
                for x in m.0.iter().flatten() {
                    (if *x == 0.0 { 0.0f64 } else { *x }).to_bits().hash(h);
                }
            }
            ParamValue::Path(path) => {
                path.closed.hash(h);
                path.points.len().hash(h);
                for p in &path.points {
                    for pt in [p.at, p.handle_in, p.handle_out] {
                        hash_f32(h, pt.x);
                        hash_f32(h, pt.y);
                    }
                }
            }
            ParamValue::Strokes(strokes) => {
                strokes.len().hash(h);
                for st in strokes {
                    hash_f32(h, st.radius);
                    hash_f32(h, st.hardness);
                    hash_f32(h, st.flow);
                    st.erase.hash(h);
                    st.points.len().hash(h);
                    for p in &st.points {
                        hash_f32(h, p.at.x);
                        hash_f32(h, p.at.y);
                        hash_f32(h, p.pressure);
                    }
                }
            }
            ParamValue::Lut3d(blob) | ParamValue::Blob(blob) => blob.hash(h),
        }
    }
    fn hash_inst(h: &mut impl Hasher, inst: &Instance) {
        inst.id.0.hash(h);
        inst.tool.0.hash(h);
        inst.enabled.hash(h);
        inst.params.0.len().hash(h);
        for (k, v) in &inst.params.0 {
            k.hash(h);
            hash_val(h, v);
        }
    }

    fn hash_stack_mask(h: &mut impl Hasher, m: &MaskStack) {
        m.id.0.hash(h);
        m.enabled.hash(h);
        hash_f32(h, m.opacity);
        m.mask.invert.hash(h);
        m.mask.layers.len().hash(h);
        for l in &m.mask.layers {
            hash_inst(h, &l.source);
            std::mem::discriminant(&l.combine).hash(h);
            hash_f32(h, l.density);
            l.invert.hash(h);
        }
        m.mask.modifiers.len().hash(h);
        for i in &m.mask.modifiers {
            hash_inst(h, i);
        }
    }

    fn hash_entries<'a>(
        h: &mut impl Hasher,
        entries: impl ExactSizeIterator<Item = &'a StackEntry>,
    ) {
        entries.len().hash(h);
        for e in entries {
            match e {
                StackEntry::Tool(i) => {
                    1u8.hash(h);
                    hash_inst(h, i);
                }
                StackEntry::Masked(m) => {
                    2u8.hash(h);
                    hash_stack_mask(h, m);
                    hash_entries(h, m.entries.iter());
                }
            }
        }
    }

    let mut h = std::collections::hash_map::DefaultHasher::new();
    rec.source.id.0.hash(&mut h);
    if let Some(raw) = &rec.raw {
        1u8.hash(&mut h);
        hash_inst(&mut h, &raw.demosaic);
        raw.tools.len().hash(&mut h);
        for t in &raw.tools {
            hash_inst(&mut h, t);
        }
    } else {
        0u8.hash(&mut h);
    }
    hash_entries(&mut h, entries_before(eng, rec, inst, pending).into_iter());
    // The masks around `inst` weight its histogram.
    let path = mask_path(rec, inst, pending);
    path.len().hash(&mut h);
    for level in path {
        hash_stack_mask(&mut h, stack_at(level));
    }
    h.finish()
}

impl State {
    /// [`tool_prefix_sig`] of `inst` in `rec`, cached until the record changes. `rec` must be
    /// `self.rec`: every write to it goes through [`State::edit`], [`history`] or an open, which
    /// bump `edit_rev` or `open_gen`, or through `masks::edit_live`, whose gesture ends in an edit.
    fn prefix_sig(
        &self,
        eng: &Engine,
        rec: &EditRecord,
        inst: &Instance,
        pending: Option<Place>,
    ) -> u64 {
        let key = (
            self.open_gen.load(Ordering::SeqCst),
            self.edit_rev,
            inst.id,
            pending,
            inst.tool.clone(),
        );
        if let Some((k, sig)) = &*self.prefix_sig_cache.borrow()
            && *k == key
        {
            return *sig;
        }
        let sig = tool_prefix_sig(eng, rec, inst, pending);
        *self.prefix_sig_cache.borrow_mut() = Some((key, sig));
        sig
    }

    /// Returns the input [`Ctx`] of `inst`, hitting a single-entry UI-thread cache when
    /// `open_gen`, `inst.id`, whether it is pending, and the upstream prefix are unchanged.
    fn tool_ctx_cached(
        &self,
        eng: &Engine,
        rec: &EditRecord,
        inst: &Instance,
        pending: Option<Place>,
    ) -> Option<Ctx> {
        let is_pending = pending.is_some();
        let open_gen = self.open_gen.load(Ordering::SeqCst);
        let sig = self.prefix_sig(eng, rec, inst, pending);
        if let Some((cg, cid, cp, csig, ctx)) = &*self.cached_tool_ctx.borrow()
            && *cg == open_gen
            && *cid == inst.id
            && *cp == is_pending
            && *csig == sig
        {
            return Some(ctx.clone());
        }
        let ctx = tool_ctx_for(eng, rec, inst, pending)?;
        self.cached_tool_ctx
            .replace(Some((open_gen, inst.id, is_pending, sig, ctx.clone())));
        Some(ctx)
    }
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    s.lib.scale.set(cx.env().scale.max(0.5));
    match s.lib.screen {
        library_ui::Screen::Library => return library_ui::library_view(s, cx.safe_area()),
        library_ui::Screen::Picker => return library_ui::picker_view(s, cx.safe_area()),
        library_ui::Screen::Settings => return library_ui::settings_view(s, cx.safe_area()),
        library_ui::Screen::Editor => {}
    }
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    // Physical pixels per point: baked widgets (the wheel disc) and zoomed ROI renders need it.
    let scale = cx.env().scale.max(0.5);
    // Rune exposes the window's size only through layout, so this is the last frame's: a
    // rotation caps the panel by the old height for one frame.
    if let Some([_, h]) = rune::memo::layout_size("app") {
        s.window_h.set(h);
    }
    let [top, right, bottom, left] = cx.safe_area();
    let lay = stage_layout(s, scale);
    let mask_mode = s.masks.open();
    let chrome = !s.chrome_hidden;
    let mut photo = photo_stage(s, &k, &lay, |showing_original| match mask_mode {
        _ if !chrome => None,
        true => masks::canvas(s, &lay, showing_original),
        false => tool_canvas(s, &lay, showing_original),
    });
    // The mask bar floats over the photo: a tap on its background must not reach the photo.
    if chrome && let Some(bar) = masks::top_bar(s) {
        photo = photo.child(takes_presses(bar));
    }
    if let Some(button) = stack_button(s) {
        photo = photo.child(button);
    }
    let open = chrome && panel_view(s) != PanelView::Hidden;
    let content = open.then(|| panel(s, &k, panel_width(), scale));
    let mut body = col()
        .key("app")
        .on_window_focus(pending_guides::on_window_focus)
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(t.bg);
    if chrome {
        body = body.child(if mask_mode {
            masks::header(s)
        } else {
            header(s)
        });
    }
    body = body.child(photo).child(panel_shell(s, content));
    // Mask mode has no bottom row while there is no mask.
    body = match (&s.engine, &s.rec) {
        _ if !chrome => body.pb(bottom),
        // No mask: nothing but the photo and its bar, so no card in the bottom inset either.
        _ if !bottom_row_shown(s) => body.pb(bottom),
        // A selected mask's row leads with its Layers cell.
        (Some(eng), Some(rec)) if mask_mode => {
            body.child(masks::bottom_bar(s, tool_bar(s, eng, rec, bottom), bottom))
        }
        (Some(eng), Some(rec)) => body.child(tool_bar(s, eng, rec, bottom)),
        _ => body.pb(bottom),
    };
    // Dialogs with a text field stay clear of the system bars and the on-screen keyboard.
    let keyboard = cx.keyboard_inset();
    let keyboard = if keyboard.is_finite() {
        keyboard.max(0.0)
    } else {
        0.0
    };
    let avoid = [top, bottom.max(keyboard)];
    // A tool cell lifted in the tools browser's edit mode floats over everything.
    if chrome && let Some(eng) = &s.engine {
        body = body.children(tool_row::drag_ghost(s, eng));
    }
    let layers = [
        masks::menu(s),
        masks::picker_dialog(s),
        instance_menu(s),
        value_entry::dialog(s, avoid),
        rename::dialog(s, avoid),
        export_ui::panel(s, avoid),
        masks::first_layer_dialog(s),
        pending_guides::dialog(s),
    ];
    for layer in layers.into_iter().flatten() {
        body = body.children(layer);
    }
    body
}

/// Width of a panel's controls: sliders fill the panel (its content width from the last layout;
/// 330 before the first).
fn panel_width() -> f32 {
    rune::memo::layout_size("panel")
        .map(|s| s[0] - PANEL_PAD_X * 2.0)
        .unwrap_or(330.0)
        .max(200.0)
}

/// A finger on the bottom panel's header pulling the panel down: how far, and where it was
/// over the last [`SWIPE_WINDOW`] (clock, travel), for its speed.
#[derive(Clone, Debug, Default)]
struct PanelSwipe {
    dy: f32,
    samples: Vec<(f64, f32)>,
}

/// How far back from the lift a panel swipe measures the finger's speed, in seconds.
const SWIPE_WINDOW: f64 = 0.1;
/// A panel swipe closes the panel past this share of its height (at most [`SWIPE_CLOSE_MAX`]
/// points), or when it lifts this fast (points per second) past [`SWIPE_FLICK_MIN`] points.
const SWIPE_CLOSE_SHARE: f32 = 0.3;
const SWIPE_CLOSE_MAX: f32 = 120.0;
const SWIPE_FLICK_SPEED: f32 = 700.0;
const SWIPE_FLICK_MIN: f32 = 24.0;

/// A drag on the bottom panel's header: the panel follows the finger down, and the lift
/// closes it when the finger went far enough or flicked down fast enough; otherwise it springs
/// back. A press on a header button that doesn't move stays that button's tap.
fn swipe_panel(s: &mut State, d: &mut Drag, tx: &mut Tx) {
    let now = tx.clock();
    match d.phase {
        Phase::Down => {
            s.panel_swipe = Some(PanelSwipe {
                dy: 0.0,
                samples: vec![(now, 0.0)],
            });
        }
        Phase::Move => {
            let Some(p) = &mut s.panel_swipe else { return };
            p.dy = d.dy.max(0.0);
            p.samples.push((now, p.dy));
            while p.samples.len() > 2 && p.samples[1].0 < now - SWIPE_WINDOW {
                p.samples.remove(0);
            }
        }
        Phase::Up => {
            tx.animated();
            let Some(p) = s.panel_swipe.take() else { return };
            if d.cancelled() {
                return;
            }
            let dy = d.dy.max(0.0);
            // The speed over the window up to the last move: the lift may come a frame
            // later, and a finger that rested longer than the window flicks nothing.
            let speed = match p.samples.last() {
                Some(&(t1, y1)) if now - t1 <= SWIPE_WINDOW => p
                    .samples
                    .iter()
                    .find(|(t, _)| *t >= t1 - SWIPE_WINDOW - 1e-9)
                    .filter(|(t, _)| t1 - t > 1e-4)
                    .map_or(0.0, |(t, y)| (y1 - y) / (t1 - t) as f32),
                _ => 0.0,
            };
            let far = (desired_panel_height(s) * SWIPE_CLOSE_SHARE).min(SWIPE_CLOSE_MAX);
            if dy >= far || (speed >= SWIPE_FLICK_SPEED && dy >= SWIPE_FLICK_MIN) {
                close_open_panel(s);
            }
        }
    }
}

/// Always-mounted panel shell between the photo and the bottom row: it animates its height
/// smoothly (0 ↔ panel height, or between panel heights) in lockstep with `preview-stage` over
/// `PANEL_ANIM_SECS`, while the bottom row stays put. The panel's header stays pinned at its
/// top; its rows scroll (`panel`) under the header, clipped below it. Swiping the header down
/// pulls the panel down and closes it ([`swipe_panel`]). The shell takes every press inside it
/// ([`takes_presses`]), and any press in it stops a fling of its rows ([`widgets::PanelFling`]).
fn panel_shell(s: &State, content: Option<PanelParts>) -> El {
    let panel_h = desired_panel_height(s);
    let scroll = s.panel_scroll.clone();
    let mut shell = takes_presses(
        col()
            .key("panel-shell")
            .w_full()
            .h(panel_h)
            .clip_soft(0.0)
            .fill(tok::theme(true).card)
            .frame_motion(MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT)),
    )
    .on_any_press(|s: &mut State, _, _: rune::PointerEvent, _: &mut Tx| s.panel_fling.stop());
    if let Some(PanelParts {
        header,
        body,
        footer,
    }) = content
    {
        let header = header.map(|h| {
            col()
                .key("panel-header")
                .w_full()
                .px(PANEL_PAD_X)
                .child(h)
                .on_drag(swipe_panel)
        });
        let footer = footer.map(|f| {
            col()
                .key("panel-footer")
                .w_full()
                .px(PANEL_PAD_X)
                .pb(PANEL_PAD_B)
                .child(f)
        });
        // While the header is pulled, the panel follows the finger at once; let go short, it
        // eases back. When the panel closes (a swipe's included), its content carries on down
        // out of the shrinking shell rather than fading where it is.
        let (pull, motion) = match &s.panel_swipe {
            Some(p) => (p.dy, Anim::INSTANT),
            None => (
                0.0,
                MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT).into(),
            ),
        };
        shell = shell.child(
            col()
                .key("panel-frame")
                .w_full()
                .h(panel_h)
                .offset(0.0, pull)
                .offset_motion(motion)
                .transition(Transition::asymmetric(
                    Transition::opacity(),
                    Transition::offset(0.0, panel_h).fade_last(0.01),
                ))
                .transition_motion(
                    MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT),
                    MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT),
                )
                .children(header)
                .child(
                    col()
                        .key("panel")
                        .w_full()
                        .grow(1.0)
                        .min_h(0.0)
                        .px(PANEL_PAD_X)
                        .pb(PANEL_PAD_B)
                        .child(body)
                        .scroll(ScrollSpec {
                            stick_bottom: s.snap_panel_bottom,
                        })
                        .on_scroll_offset(move |at: rune::ScrollPos| {
                            scroll.set(PanelScroll {
                                offset: at.offset[1],
                                max: at.max[1],
                            })
                        }),
                )
                .children(footer),
        );
    }
    shell
}

/// Makes `e` take every press inside its bounds that no control in it takes, so a tap on a
/// panel's, a bar's or a dialog's background never reaches what lies under it.
pub(crate) fn takes_presses(e: El) -> El {
    e.on_background_press(|_: &mut State| {})
}

/// The photo stage's layout for one `view` pass.
struct StageLayout {
    /// Stage size in points.
    size: [f32; 2],
    aspect: f32,
    /// The zoom and pan the photo layers are laid out at; live gestures transform on top.
    baked: ZoomView,
}

fn stage_layout(s: &State, scale: f32) -> StageLayout {
    let size = if let Some(anim) = s.stage_anim {
        [anim.stage_w, anim.to_stage_h]
    } else {
        rune::memo::layout_size("preview").unwrap_or_else(|| s.zoom.stage.get())
    };
    s.zoom.sync_layout(size, scale);
    s.zoom.set_fit_inset(if crop_view(s).is_some() {
        CROP_FIT_INSET
    } else {
        0.0
    });
    s.zoom
        .set_crop_pan(matches!(crop_view(s), Some(CropView::Crop(_))));
    // Mask mode's bar floats over the top of the photo ([`masks::top_bar`]).
    let bar = if s.masks.open() && !s.chrome_hidden {
        masks::BAR_H
    } else {
        0.0
    };
    s.zoom.set_covers([bar, 0.0, 0.0, 0.0], s.clock);
    let aspect = s.preview_aspect();
    // Auto-bake `(zoom, clamped_pan)` into the normal layout whenever no zoom/pan gesture or
    // zoom animation is running. During active gestures, zoom animations, and stage-resize
    // animations `zoom_live_scale` / `zoom_live_offset` transform the entire photo layer group on
    // the GPU without rebuilding `view()` or re-laying out tiles.
    let live_transform = s.zoom_gesture_active || s.zoom_anim.is_some();
    if !live_transform {
        let lp = s.zoom.clamped_pan(aspect);
        s.zoom_baked.set((s.zoom.zoom, lp));
        s.sync_zoom_live();
    }
    let (bz, bp) = s.zoom_baked.get();
    StageLayout {
        size,
        aspect,
        baked: s.zoom.with_zoom_pan(bz, bp),
    }
}

/// The guide list stored in a geometry instance's `geometry.guides`, shown and hidden.
fn instance_guides(inst: &Instance) -> Vec<Guide> {
    let Some(ParamValue::List(items)) = inst.params.get_at("geometry.guides") else {
        return Vec::new();
    };
    let field = |v: &ParamValue, key: &str| match v {
        ParamValue::Struct(m) => m.get(key).cloned(),
        _ => None,
    };
    let point = |v: &ParamValue, key: &str| match field(v, key) {
        Some(ParamValue::Point(p)) => Some(p),
        _ => None,
    };
    items
        .iter()
        .filter_map(|v| {
            Some(Guide {
                start: point(v, "start")?,
                end: point(v, "end")?,
                enabled: !matches!(field(v, "enabled"), Some(ParamValue::Bool(false))),
            })
        })
        .take(GUIDE_MAX)
        .collect()
}

fn guides_value(guides: &[Guide]) -> ParamValue {
    ParamValue::List(
        guides
            .iter()
            .map(|guide| {
                ParamValue::Struct(BTreeMap::from([
                    ("start".to_string(), ParamValue::Point(guide.start)),
                    ("end".to_string(), ParamValue::Point(guide.end)),
                    ("enabled".to_string(), ParamValue::Bool(guide.enabled)),
                ]))
            })
            .collect(),
    )
}

/// Writes the whole guide list through the core, so the tool's `on_change` re-solves the
/// hidden Guided Upright offsets.
fn write_guides(s: &mut State, id: InstanceId, guides: &[Guide], quality: Quality) {
    set_param_value(
        s,
        id,
        &[Seg::Key("geometry".into()), Seg::Key("guides".into())],
        guides_value(guides),
        quality,
    );
}

/// A guide's two endpoints on screen (stage points).
type GuideSegment = ([f32; 2], [f32; 2]);

/// Each guide's endpoints on screen, `None` for a hidden guide (it takes no touches).
fn guide_screen_segments(
    guides: &[Guide],
    params: &Params,
    ctx: &Ctx,
    out_frame: Rect,
    img: [f32; 4],
    forward: &MapFn,
) -> Vec<Option<GuideSegment>> {
    guides
        .iter()
        .map(|guide| {
            guide.enabled.then(|| {
                (
                    widgets::image_to_local(forward(params, ctx, guide.start), out_frame, img),
                    widgets::image_to_local(forward(params, ctx, guide.end), out_frame, img),
                )
            })
        })
        .collect()
}

/// Liang–Barsky: the parameter range `(t0, t1)` of the infinite line through `a` (t = 0) and
/// `b` (t = 1) inside the rect `r` (`[x, y, w, h]`); `None` when it misses the rect or the
/// ends coincide.
fn line_range(a: [f32; 2], b: [f32; 2], r: [f32; 4]) -> Option<(f32, f32)> {
    let d = [b[0] - a[0], b[1] - a[1]];
    if d[0].hypot(d[1]) < 1e-3 || r[2] <= 0.0 || r[3] <= 0.0 {
        return None;
    }
    let (mut t0, mut t1) = (f32::NEG_INFINITY, f32::INFINITY);
    for (p, q) in [
        (-d[0], a[0] - r[0]),
        (d[0], r[0] + r[2] - a[0]),
        (-d[1], a[1] - r[1]),
        (d[1], r[1] + r[3] - a[1]),
    ] {
        if p.abs() < 1e-9 {
            if q < 0.0 {
                return None;
            }
        } else if p < 0.0 {
            t0 = t0.max(q / p);
        } else {
            t1 = t1.min(q / p);
        }
    }
    (t0 <= t1).then_some((t0, t1))
}

/// Where guide segments' endpoint handles show and are grabbed: each endpoint where it is
/// when it lies inside `visible` (the photo on screen), else moved along its guide to where
/// the guide leaves `visible`. The Guided panel shows the cropped result, so an endpoint can
/// lie outside it; its guide keeps its true position until that handle is dragged. A guide
/// with nothing on screen has no handles.
fn visible_handles(segments: &[Option<GuideSegment>], visible: [f32; 4]) -> Vec<Option<GuideSegment>> {
    segments
        .iter()
        .map(|seg| {
            let (a, b) = (*seg)?;
            let (t0, t1) = line_range(a, b, visible)?;
            let (t0, t1) = (t0.max(0.0), t1.min(1.0));
            let at = |t: f32| [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
            (t0 <= t1).then(|| (at(t0), at(t1)))
        })
        .collect()
}

/// The intersection of two `[x, y, w, h]` rects (zero-sized when they do not overlap).
fn clip_rect(a: [f32; 4], b: [f32; 4]) -> [f32; 4] {
    let x0 = a[0].max(b[0]);
    let y0 = a[1].max(b[1]);
    let x1 = (a[0] + a[2]).min(b[0] + b[2]);
    let y1 = (a[1] + a[3]).min(b[1] + b[3]);
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

/// The parts of the infinite line through `a` and `b` that lie inside the rect `img`
/// (`[x, y, w, h]`) beyond each end: `(edge, a)` and `(b, edge)`, each only as far as it
/// stays inside. Empty when the line misses the rect or the ends coincide.
fn guide_extensions(a: [f32; 2], b: [f32; 2], img: [f32; 4]) -> Vec<GuideSegment> {
    let Some((t0, t1)) = line_range(a, b, img) else {
        return Vec::new();
    };
    let d = [b[0] - a[0], b[1] - a[1]];
    let at = |t: f32| [a[0] + d[0] * t, a[1] + d[1] * t];
    let mut out = Vec::new();
    if t0 < 0.0 {
        out.push((at(t0), at(0.0f32.min(t1))));
    }
    if t1 > 1.0 {
        out.push((at(1.0f32.max(t0)), at(t1)));
    }
    out
}

/// The most dashes one extension draws; a longer one gets longer dashes and gaps.
const MAX_DASHES: f32 = 200.0;

/// `from → to` cut into dashes of `dash` points with `gap` points between them, stretched
/// so there are at most [`MAX_DASHES`].
fn dashes(from: [f32; 2], to: [f32; 2], dash: f32, gap: f32) -> Vec<[[f32; 2]; 2]> {
    let len = (to[0] - from[0]).hypot(to[1] - from[1]);
    if len <= 0.0 {
        return Vec::new();
    }
    let dir = [(to[0] - from[0]) / len, (to[1] - from[1]) / len];
    let stretch = (len / ((dash + gap) * MAX_DASHES)).max(1.0);
    let (dash, gap) = (dash * stretch, gap * stretch);
    let at = |t: f32| [from[0] + dir[0] * t, from[1] + dir[1] * t];
    let mut out = Vec::new();
    let mut t = 0.0;
    while t < len {
        out.push([at(t), at((t + dash).min(len))]);
        t += dash + gap;
    }
    out
}

fn segment_distance(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-6 {
        return ((p[0] - a[0]).powi(2) + (p[1] - a[1]).powi(2)).sqrt();
    }
    let t = (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / len2).clamp(0.0, 1.0);
    ((p[0] - (a[0] + t * dx)).powi(2) + (p[1] - (a[1] + t * dy)).powi(2)).sqrt()
}

fn nearest_guide(segments: &[Option<GuideSegment>], x: f32, y: f32) -> Option<usize> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| {
            let (a, b) = (*seg)?;
            let d = segment_distance([x, y], a, b);
            (d <= widgets::HIT_R).then_some((i, d))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1))
        .map(|(i, _)| i)
}

/// The nearest guide endpoint within the standard canvas hit radius.
fn nearest_guide_endpoint(
    segments: &[Option<GuideSegment>],
    x: f32,
    y: f32,
) -> Option<(usize, usize)> {
    segments
        .iter()
        .enumerate()
        .filter_map(|(i, seg)| seg.map(|(a, b)| (i, a, b)))
        .flat_map(|(i, a, b)| [(i, 0, a), (i, 1, b)])
        .filter_map(|(i, endpoint, at)| {
            let d = ((at[0] - x).powi(2) + (at[1] - y).powi(2)).sqrt();
            (d <= widgets::HIT_R).then_some((i, endpoint, d))
        })
        .min_by(|a, b| a.2.total_cmp(&b.2))
        .map(|(i, endpoint, _)| (i, endpoint))
}

/// The final-output position under a stage point (`img` is the displayed image rect).
fn screen_to_output(x: f32, y: f32, img: [f32; 4], out_frame: Rect) -> Option<Pt> {
    if img[2] <= 0.0 || img[3] <= 0.0 {
        return None;
    }
    Some(Pt::new(
        out_frame.min.x + (x - img[0]) / img[2] * out_frame.width(),
        out_frame.min.y + (y - img[1]) / img[3] * out_frame.height(),
    ))
}

fn clamp_to_frame(p: Pt, frame: Rect) -> Pt {
    Pt::new(
        p.x.clamp(frame.min.x, frame.max.x),
        p.y.clamp(frame.min.y, frame.max.y),
    )
}

/// Guided Upright over the previewed output: guide lines and endpoint handles, plus
/// the input layer that draws new guides and drags endpoints.
fn guide_canvas(
    s: &State,
    id: InstanceId,
    def: &ToolDef,
    inst: &Instance,
    ctx: Ctx,
    lay: &StageLayout,
    hide_visuals: bool,
) -> Option<(El, El)> {
    let aspect = lay.aspect;
    // Unapplied guides draw through the applied transform the photo still shows.
    let guides = pending_guides::shown(s, inst);
    let armed = s.guided_open == Some(id);
    if guides.is_empty() && !armed {
        return None;
    }
    // The selected guide is highlighted while the Guided panel is open, and flashes for a
    // moment after it is picked in the list (`flash` runs 1 → 0).
    let selected = s.guide_selected.filter(|_| armed);
    let flash = ((s.guide_flash_until - s.clock) / GUIDE_FLASH_SECS).clamp(0.0, 1.0) as f32;
    let forward = def.callbacks.forward.clone()?;
    let inverse = def.callbacks.inverse.clone()?;
    // While dragging, draw the local guide list through the params snapshot taken at Down.
    // Reading the live params here would make the solve chase the finger.
    let drag = s.guide_drag.as_ref().filter(|cd| cd.instance == id);
    let (draw_guides, draw_params) = match drag {
        Some(cd) => (cd.guides.clone(), cd.params.clone()),
        None => (guides.clone(), inst.params.clone()),
    };
    // `forward` returns coordinates in the final output (crop undone and re-origined), so
    // the display frame is the effective crop's size, not its position in the pre-crop frame.
    let out_frame = def
        .callbacks
        .bounds
        .as_ref()
        .map(|b| {
            let r = b(&draw_params, &ctx, ctx.frame);
            Rect::from_size(r.width().max(1e-4), r.height().max(1e-4))
        })
        .unwrap_or(ctx.frame);
    // Endpoint handles of the shown guides: separate elements that keep their size while
    // the photo scales live ([`widgets::handle_el`]).
    let lines = s.line_layer(lay);
    let handles: Vec<[f32; 2]> = if hide_visuals {
        Vec::new()
    } else {
        let img = lines.img;
        let segments =
            guide_screen_segments(&draw_guides, &draw_params, &ctx, out_frame, img, &forward);
        let visible = clip_rect(img, [0.0, 0.0, lay.size[0], lay.size[1]]);
        visible_handles(&segments, visible)
            .into_iter()
            .flatten()
            .flat_map(|(a, b)| [a, b])
            .filter(|p| p[0].is_finite() && p[1].is_finite())
            .collect()
    };
    let draw_forward = forward.clone();
    let draw_ctx = ctx.clone();
    let guide_lines = widgets::photo_lines(
        format!("guide-lines-{}", id.0),
        &lines,
        move |img, [w, h], _| {
            if hide_visuals || w <= 0.0 || h <= 0.0 {
                return Shape::new();
            }
            let mut shape = Shape::new();
            let accent = tok::accent(0, true);
            for (i, guide) in draw_guides.iter().enumerate() {
                let a = draw_forward(&draw_params, &draw_ctx, guide.start);
                let b = draw_forward(&draw_params, &draw_ctx, guide.end);
                if !(a.x.is_finite() && a.y.is_finite() && b.x.is_finite() && b.y.is_finite()) {
                    continue;
                }
                let a = widgets::image_to_local(a, out_frame, img);
                let b = widgets::image_to_local(b, out_frame, img);
                let is_selected = selected == Some(i);
                if is_selected && flash > 0.0 {
                    // Two quick pulses of a wide accent glow (dimmer for a hidden guide).
                    let pulse = (flash * std::f32::consts::PI * 4.0).sin().abs() * flash;
                    let strength = if guide.enabled { 0.6 } else { 0.35 };
                    shape = shape.stroke(vec![a, b], 14.0, accent.alpha(strength * pulse));
                }
                if !guide.enabled {
                    // Hidden: a faint line (faint accent when selected), no handles; it is
                    // not in the solve.
                    let line = if is_selected {
                        accent.alpha(0.6)
                    } else {
                        Color::WHITE.alpha(0.35)
                    };
                    shape = shape.stroke(vec![a, b], 1.5, line);
                    continue;
                }
                // Dotted continuation past both ends to the photo's edges, so the guide can
                // be laid along a whole wall or horizon. Clipped to what is on screen.
                let visible = clip_rect(img, [0.0, 0.0, w, h]);
                for (from, to) in guide_extensions(a, b, visible) {
                    for dash in dashes(from, to, GUIDE_DASH, GUIDE_GAP) {
                        shape = shape
                            .stroke(dash.to_vec(), 3.0, Color::BLACK.alpha(0.45))
                            .stroke(dash.to_vec(), 1.5, Color::WHITE.alpha(0.85));
                    }
                }
                let line = if is_selected { accent } else { Color::WHITE };
                shape = shape
                    .stroke(vec![a, b], 4.0, Color::BLACK.alpha(0.55))
                    .stroke(vec![a, b], if is_selected { 3.0 } else { 2.0 }, line);
            }
            shape
        },
    );
    let mut visuals = el()
        .key(format!("guide-canvas-vis-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
        .a11y_hidden()
        .child(guide_lines);
    for (i, at) in handles.into_iter().enumerate() {
        visuals = visuals.child(widgets::handle_el(
            format!("guide-handle-{i}"),
            at,
            &lines.counter,
        ));
    }
    let drag_inverse = inverse.clone();
    let drag_ctx = ctx.clone();
    let input = el()
        .key(format!("guide-canvas-{}", id.0))
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .on_drag(move |s: &mut State, d: &mut Drag, tx| {
            let img = s.zoom.image_rect(d.w, d.h, aspect);
            match d.phase {
                Phase::Down => {
                    s.guide_drag = None;
                    s.guide_photo_drag = None;
                    let Some(inst) = s.find_instance(id) else {
                        return;
                    };
                    let params = inst.params.clone();
                    let committed = pending_guides::shown(s, inst);
                    let segments = guide_screen_segments(
                        &committed, &params, &drag_ctx, out_frame, img, &forward,
                    );
                    // Double-tapping a shown guide (including one of its endpoint handles)
                    // removes it.
                    if d.clicks >= 2
                        && let Some(i) = nearest_guide(&segments, d.x, d.y)
                    {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        if i < committed.len() {
                            let mut guides = committed;
                            guides.remove(i);
                            pending_guides::apply(s, id, &guides);
                            select_guide(s, id, None);
                        }
                        return;
                    }
                    let visible = clip_rect(img, [0.0, 0.0, d.w, d.h]);
                    if let Some((index, endpoint)) =
                        nearest_guide_endpoint(&visible_handles(&segments, visible), d.x, d.y)
                    {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        select_guide(s, id, Some(index));
                        s.guide_drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::Endpoint(index, endpoint),
                            guides: committed,
                            params,
                            anchor: Pt::default(),
                            created: false,
                            img,
                            out_frame,
                        });
                        return;
                    }
                    let Some(out) = screen_to_output(d.x, d.y, img, out_frame) else {
                        s.guide_photo_drag = Some(id);
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    };
                    let at = clamp_to_frame(drag_inverse(&params, &drag_ctx, out), drag_ctx.frame);
                    // Drawing is armed by Add guide; at four guides a drag pans instead.
                    if s.guided_open == Some(id) && s.guide_armed && committed.len() < GUIDE_MAX {
                        s.clear_photo_tap();
                        s.cancel_original_speculation();
                        // The guide is added on the first Move, so a tap does not write.
                        s.guide_drag = Some(GuideDrag {
                            instance: id,
                            target: GuideTarget::New,
                            guides: committed,
                            params,
                            anchor: at,
                            created: false,
                            img,
                            out_frame,
                        });
                        return;
                    }
                    s.guide_photo_drag = Some(id);
                    crate::handle_photo_drag(s, d, aspect, tx);
                }
                Phase::Move => {
                    if s.guide_photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        return;
                    }
                    let Some(mut cd) = s.guide_drag.clone() else {
                        return;
                    };
                    if cd.instance != id {
                        s.guide_drag = None;
                        return;
                    }
                    let Some(out) = screen_to_output(d.x, d.y, cd.img, cd.out_frame) else {
                        return;
                    };
                    let at =
                        clamp_to_frame(drag_inverse(&cd.params, &drag_ctx, out), drag_ctx.frame);
                    match cd.target {
                        GuideTarget::Endpoint(index, endpoint) => {
                            if !cd.created {
                                if d.dx.hypot(d.dy) < widgets::DRAG_SLOP {
                                    return;
                                }
                                cd.created = true;
                            }
                            if let Some(guide) = cd.guides.get_mut(index) {
                                if endpoint == 0 {
                                    guide.start = at;
                                } else {
                                    guide.end = at;
                                }
                            }
                        }
                        GuideTarget::New => {
                            if !cd.created {
                                if d.dx.hypot(d.dy) < widgets::DRAG_SLOP {
                                    return;
                                }
                                if cd.guides.len() >= GUIDE_MAX {
                                    s.guide_drag = None;
                                    return;
                                }
                                cd.guides.push(Guide {
                                    start: cd.anchor,
                                    end: at,
                                    enabled: true,
                                });
                                cd.created = true;
                            } else if let Some(guide) = cd.guides.last_mut() {
                                guide.end = at;
                            }
                        }
                    }
                    s.guide_drag = Some(cd);
                }
                Phase::Up => {
                    if s.guide_photo_drag == Some(id) {
                        crate::handle_photo_drag(s, d, aspect, tx);
                        s.guide_photo_drag = None;
                        return;
                    }
                    let Some(mut cd) = s.guide_drag.take() else {
                        return;
                    };
                    if cd.instance != id || d.cancelled() {
                        return;
                    }
                    if let Some(out) = screen_to_output(d.x, d.y, cd.img, cd.out_frame) {
                        let at = clamp_to_frame(
                            drag_inverse(&cd.params, &drag_ctx, out),
                            drag_ctx.frame,
                        );
                        match cd.target {
                            GuideTarget::Endpoint(index, endpoint) if cd.created => {
                                if let Some(guide) = cd.guides.get_mut(index) {
                                    if endpoint == 0 {
                                        guide.start = at;
                                    } else {
                                        guide.end = at;
                                    }
                                }
                            }
                            GuideTarget::New if cd.created => {
                                if let Some(guide) = cd.guides.last_mut() {
                                    guide.end = at;
                                }
                            }
                            GuideTarget::Endpoint(..) | GuideTarget::New => {}
                        }
                    }
                    // Added or moved guides wait for Done.
                    if cd.created {
                        pending_guides::stage(s, id, cd.guides.clone());
                    }
                    if matches!(cd.target, GuideTarget::New) && cd.created {
                        select_guide(s, id, cd.guides.len().checked_sub(1));
                        // One guide per Add guide tap: drawing it puts drawing away.
                        s.guide_armed = false;
                    }
                }
            }
        })
        .a11y_hidden();
    Some((visuals, input))
}

/// On-canvas handles for the open tool's Point/Rect params (committed or pending): the visuals,
/// which mount inside `preview-scale` so they follow the GPU parent transform during gestures
/// with zero Shape rebuilds, and the hit-test layer, which stays unscaled on `preview`.
fn tool_canvas(s: &State, lay: &StageLayout, hide_visuals: bool) -> Option<(El, El)> {
    let PanelView::Tool(id) = panel_view(s) else {
        return None;
    };
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let inst = s.find_instance(id)?;
    let def = eng.registry().tool(&inst.tool)?;
    let specs = visible_specs(s, id, def);
    if !inst.enabled || s.base_crop_view != crop_view(s) {
        return None;
    }
    let ctx = s.tool_ctx_cached(eng, rec, inst, s.pending_place(id))?;
    // Guided Upright lives on the Geometry tab and has its own interaction: crop handles
    // belong to the Crop & Rotate tab, where the preview is uncropped.
    if active_tab(s, id, def).is_some_and(|t| t.key == "geometry")
        && (s.guided_open == Some(id) || !instance_guides(inst).is_empty())
    {
        return guide_canvas(s, id, def, inst, ctx, lay, hide_visuals);
    }
    if !has_canvas_targets(specs) {
        return None;
    }
    widgets::on_canvas(
        inst,
        def,
        specs,
        ctx.frame,
        lay.aspect,
        &s.line_layer(lay),
        hide_visuals,
    )
}

/// The photo with everything over it (pills, toast, activity indicator), filling the space
/// between an editing view's top bar and its panel. `canvas` adds the view's own layers: one
/// drawn with the photo, transformed with it, and one taking input in stage points. It is told
/// whether the original photo is showing.
fn photo_stage(
    s: &State,
    k: &Kit,
    lay: &StageLayout,
    canvas: impl FnOnce(bool) -> Option<(El, El)>,
) -> El {
    let t = tok::theme(true);
    let stage_motion = MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT);
    let StageLayout {
        size: stage_size,
        aspect,
        baked: ref baked_zoom,
    } = *lay;
    let preview = if s.has_preview {
        let mut p = el()
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .frame_motion(stage_motion)
            .on_drag(move |s: &mut State, d: &mut Drag, tx| handle_photo_drag(s, d, aspect, tx))
            // Any press drops a photo tap's pending hide/show (a photo press re-arms its own),
            // and a press off the stage also ends its double-tap window (a press on the stage
            // but off the photo is checked by `handle_photo_drag`).
            .on_any_press(|s: &mut State, _, p: rune::PointerEvent, _: &mut Tx| {
                s.pending_chrome_toggle = None;
                if p.x < 0.0 || p.y < 0.0 || p.x > p.w || p.y > p.h {
                    s.photo_last_tap = None;
                }
            });
        // While one finger adjusts the open tool, the photo takes no two-finger gestures, so
        // Rune leaves a second finger out of it (no pinch or pan until both lift).
        if !s.photo_adjust.active() {
            p = p
                .on_magnify(move |s: &mut State, e, tx| handle_photo_magnify(s, e, aspect, tx))
                .on_wheel(move |s: &mut State, e, tx| handle_photo_wheel(s, e, aspect, tx));
        }
        // Keep `preview-clip`, `preview-pan`, `preview-scale`, and `preview-fit` mounted across
        // fit <-> zoom and original-hold swaps, with `instant_changes` + `Transition::none()` so
        // Rune never fades the photo out to background or springs its geometry behind gestures.
        let mut scale_layer = el()
            .key("preview-scale")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .live_scale(&s.zoom_live_scale)
            .transition(Transition::none())
            .a11y_hidden();
        let mut original_pixels_ready = false;
        if baked_zoom.is_zoomed() {
            let [ix, iy, iw, ih] = baked_zoom.image_rect(stage_size[0], stage_size[1], aspect);
            scale_layer = scale_layer.child(
                // Upscaled fit preview always stays underneath until pyramid tiles land.
                el().key("preview-fit")
                    .absolute(ix, iy)
                    .size(iw, ih)
                    .pixels(&s.preview)
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
            let display_frame = s.base_frame_px;
            let display_crop = s.base_crop_view;
            if display_frame.0 > 0 && display_frame.1 > 0 {
                let pyramid = tiles::Pyramid::new(display_frame);
                let visible_uv = baked_zoom.visible_uv(aspect);
                let displayed_w = baked_zoom.displayed_width_px(aspect);
                let target_level = pyramid.target_level(displayed_w);
                let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(target_level, visible_uv);

                let all_orig_ready = s.holding_original
                    && (ty0..=ty1).all(|ty| {
                        (tx0..=tx1).all(|tx| {
                            let slot = tiles::TileSlot {
                                ns: tiles::TileNamespace::Original,
                                crop_view: display_crop,
                                frame_px: display_frame,
                                level: target_level,
                                tx,
                                ty,
                            };
                            s.tile_cache.has_fresh(&slot, s.edit_rev)
                        })
                    });
                original_pixels_ready = all_orig_ready;
                // Enforce uniform `edit_rev` across the entire visible tile set: pick the
                // highest-revision, finest complete level in `0..=target_level` so a fresher
                // coarser pass swaps atomically first, then the target level swaps over it.
                let best_uniform: Option<(u8, tiles::TileNamespace, u64)> = if all_orig_ready {
                    Some((target_level, tiles::TileNamespace::Original, s.edit_rev))
                } else {
                    s.best_uniform_edited_level(&pyramid, visible_uv, target_level)
                        .map(|(lvl, rev)| (lvl, tiles::TileNamespace::Edited, rev))
                };

                let push_level = |parent: El,
                                  lvl: u8,
                                  ns: tiles::TileNamespace,
                                  only_rev: u64,
                                  include_margin: bool|
                 -> El {
                    let mut p = parent;
                    let (mut lx0, mut lx1, mut ly0, mut ly1) =
                        pyramid.visible_tile_range(lvl, visible_uv);
                    if include_margin {
                        let (gx, gy) = pyramid.grid_dims(lvl);
                        lx0 = lx0.saturating_sub(1);
                        ly0 = ly0.saturating_sub(1);
                        lx1 = lx1.saturating_add(1).min(gx - 1);
                        ly1 = ly1.saturating_add(1).min(gy - 1);
                    }
                    let filter = if pyramid.display_scale(lvl, displayed_w) >= 1.0 - 1e-3 {
                        ImageFilter::Nearest
                    } else {
                        ImageFilter::Linear
                    };
                    for ty in ly0..=ly1 {
                        for tx in lx0..=lx1 {
                            let slot = tiles::TileSlot {
                                ns,
                                crop_view: display_crop,
                                frame_px: display_frame,
                                level: lvl,
                                tx,
                                ty,
                            };
                            let Some(tile) = s.tile_cache.get(&slot) else {
                                continue;
                            };
                            if tile.edit_rev != only_rev || tile.pixels.size() == (0, 0) {
                                continue;
                            }
                            let x0 = ix + tile.uv[0] * iw;
                            let y0 = iy + tile.uv[1] * ih;
                            let x1 = ix + tile.uv[2] * iw;
                            let y1 = iy + tile.uv[3] * ih;
                            p = p.child(
                                el().key(format!("tile-{lvl}-{tx}-{ty}"))
                                    .absolute(x0, y0)
                                    .size((x1 - x0).max(0.0), (y1 - y0).max(0.0))
                                    .pixels(&tile.pixels)
                                    .image_filter(filter)
                                    .transition(Transition::none())
                                    .a11y_hidden(),
                            );
                        }
                    }
                    p
                };

                if let Some((lvl, ns, rev)) = best_uniform {
                    // Also mount any already-cached 1-tile margin ring at the same revision so
                    // GPU-offset panning slides sharp pre-rendered tiles straight into view.
                    scale_layer = push_level(scale_layer, lvl, ns, rev, true);
                } else {
                    // While target-level tiles are still landing, show only tiles matching the
                    // fit layer's revision (`fit_preview_rev`) across coarser levels and any
                    // partial target tiles so the visible area never mixes two edit revisions.
                    for lvl in 0..target_level {
                        scale_layer = push_level(
                            scale_layer,
                            lvl,
                            tiles::TileNamespace::Edited,
                            s.fit_preview_rev,
                            false,
                        );
                    }
                    scale_layer = push_level(
                        scale_layer,
                        target_level,
                        tiles::TileNamespace::Edited,
                        s.fit_preview_rev,
                        false,
                    );
                }
                // Photoshop-style pixel-boundary grid at >= 600% magnification (one Shape with
                // only the visible 1-physical-px lines). A line layer inside `preview-scale`
                // ([`widgets::photo_lines`]): it rides the photo during gestures and its lines
                // stay 1 physical px wide.
                if baked_zoom.shows_pixel_grid(display_frame) {
                    scale_layer = scale_layer.child(widgets::photo_lines(
                        "pixel-grid".into(),
                        &s.line_layer(lay),
                        move |img, size, dpr| {
                            let grid = tiles::pixel_grid_lines(size, img, display_frame);
                            tiles::pixel_grid_shape(&grid, dpr)
                        },
                    ));
                }
            }
        } else {
            let orig_ready = s.original_fit_fresh()
                && s.original_fit
                    .as_ref()
                    .is_some_and(|o| o.pixels.size() != (0, 0));
            original_pixels_ready = s.holding_original && orig_ready;
            let fit_pixels = if original_pixels_ready && let Some(orig) = &s.original_fit {
                &orig.pixels
            } else {
                &s.preview
            };
            // Fit inside the stage less the fit inset and what bars cover (`ZoomView::fit_rect`).
            // When a bar comes or goes (Mask mode's, with the controls), the photo eases to
            // its new place, alongside the stage's own resize.
            let inset = baked_zoom.fit_inset.get();
            let covered = baked_zoom.covers.get().iter().any(|c| *c > 0.0);
            let fit = if inset > 0.0 || covered {
                let [x, y, w, h] = baked_zoom.fit_rect(stage_size[0], stage_size[1], aspect);
                let (r, b) = (stage_size[0] - x - w, stage_size[1] - y - h);
                el().pin(Some(x), Some(y), Some(r), Some(b))
            } else {
                el().absolute(0.0, 0.0).w_full().h_full()
            };
            let fit = if baked_zoom.covers_moving(s.clock) {
                fit.frame_motion(MotionCurve::tween(PANEL_ANIM_SECS as f32, Easing::EASE_OUT))
            } else {
                fit
            };
            scale_layer = scale_layer.child(
                fit.key("preview-fit")
                    .pixels_fit(fit_pixels, SurfaceFit::Fit)
                    .transition(Transition::none())
                    .a11y_hidden(),
            );
        }
        let mut canvas_input = None;
        if let Some((visuals, input)) = canvas(s.holding_original && original_pixels_ready) {
            scale_layer = scale_layer.child(visuals);
            canvas_input = Some(input);
        }
        // An armed eyedropper takes the photo's one-finger input from everything else.
        canvas_input = eyedropper::input(s, lay).or(canvas_input);
        let mut pan_layer = el()
            .key("preview-pan")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .live_offset(&s.zoom_live_offset)
            .transition(Transition::none())
            .a11y_hidden()
            .child(scale_layer);
        // While the stage resizes, the photo layers keep the stage height the zoom and
        // `stage_anim_transform` math used, not the clip's or the stage's landed height.
        if s.stage_anim.is_some() || s.stage_resize_pending() {
            pan_layer = pan_layer.h(stage_size[1]);
        }
        let mut clipped = el()
            .key("preview-clip")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .clip_soft(0.0)
            .frame_motion(stage_motion)
            .instant_changes()
            .transition(Transition::none())
            .a11y_hidden()
            .child(pan_layer);
        if let Some(h) = s.photo_clip_h(stage_size[1]) {
            clipped = clipped.h(h);
        }
        p = p.child(clipped);
        if let Some(input) = canvas_input {
            p = p.child(input);
        }
        (p, original_pixels_ready)
    } else {
        let opening = s.open_in_flight || s.rec.is_some();
        let (msg, hint) = if opening {
            ("Opening…", "")
        } else {
            ("No photo yet", "Go back to the Library to pick one.")
        };
        let mut c = col()
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .gap(10.0)
            .frame_motion(stage_motion)
            .center();
        if opening {
            c = c.child(
                el().key("opening-loader")
                    .center()
                    .a11y_hidden()
                    .child(Loader::new().size(20.0).color(t.text_secondary).build(k)),
            );
        }
        c = c.child(text(msg).font(type_::BODY).color(t.text_secondary));
        if !hint.is_empty() {
            c = c.child(
                text(hint)
                    .font(type_::LABEL)
                    .color(t.text_secondary)
                    .opacity(0.7),
            );
        }
        (c, false)
    };
    let (mut preview, original_pixels_ready) = preview;
    // Small "Original" pill while press-and-holding the photo: crisp once Original pixels are
    // actually on screen, or subtle loading state if the hold threshold was reached before
    // pixels finished rendering. In Mask mode it says the selected mask is off instead.
    if s.has_preview && s.holding_original && !s.chrome_hidden {
        let held = if s.hold_without().is_some() {
            "Mask off"
        } else {
            "Original"
        };
        let badge = if original_pixels_ready {
            el().key("original-badge")
                .pin(Some(10.0), Some(10.0), None, None)
                .h(28.0)
                .px(10.0)
                .radius(14.0)
                .center()
                .fill(t.card.alpha(0.88))
                .border(1.0, t.card_border)
                .transition(Transition::none())
                .child(text(held).font(type_::LABEL).color(t.text).nowrap())
        } else {
            el().key("original-badge")
                .pin(Some(10.0), Some(10.0), None, None)
                .h(28.0)
                .px(10.0)
                .radius(14.0)
                .center()
                .fill(t.card.alpha(0.72))
                .border(1.0, t.card_border.alpha(0.65))
                .transition(Transition::none())
                .child(
                    row()
                        .gap(6.0)
                        .center_y()
                        .child(
                            el().key("original-badge-loading")
                                .center()
                                .child(Loader::new().size(12.0).color(t.text_secondary).build(k)),
                        )
                        .child(
                            text(held)
                                .font(type_::LABEL)
                                .color(t.text_secondary)
                                .nowrap(),
                        ),
                )
        };
        preview = preview.child(badge);
    }
    // Transient themed toast over the photo for real errors and export results (~3 s auto-dismiss).
    if !s.chrome_hidden
        && let Some(toast) = toast_host(s)
    {
        preview = preview.child(toast);
    }
    preview = preview.children(photo_adjust::overlay(s));
    // Subtle corner activity indicator: a render running longer than SLOW_RENDER_MS, or an
    // open or export the user is waiting on.
    if s.has_preview
        && !s.chrome_hidden
        && (s.show_render_indicator || s.waiting_on_open_or_export())
    {
        let indicator = takes_presses(el())
            .key("render-indicator")
            .pin(None, Some(10.0), Some(10.0), None)
            .size(24.0, 24.0)
            .radius(12.0)
            .center()
            .fill(t.card.alpha(0.82))
            .border(1.0, t.card_border.alpha(0.7))
            .child(Loader::new().size(14.0).color(t.text).build(k))
            .a11y_hidden();
        preview = preview.child(indicator);
    }
    // Compact reset-zoom pill over the photo: 28 dp visual height & smaller text inside a ≥ 44 dp
    // touch target via transparent padding. Label reads `baked_zoom` so `view()` stays invariant.
    // It sits in the bottom-left corner, clear of the stack button in the bottom-right. The
    // Crop view frames its box (`crop_frame`) and has no view zoom to reset; the pill would
    // also cover one of the box's corner handles.
    if s.has_preview
        && !s.chrome_hidden
        && !matches!(crop_view(s), Some(CropView::Crop(_)))
        && (s.zoom.is_zoomed() || s.zoom_anim.is_some_and(|a| !a.to_fit))
        && !s.zoom_anim.is_some_and(|a| a.to_fit)
    {
        let reset_label = if baked_zoom.is_zoomed() {
            format!("{}% · Fit", baked_zoom.display_percent(s.frame_px))
        } else {
            "Fit".into()
        };
        let pill = row()
            .key("reset-zoom-pill")
            .h(28.0)
            .px(10.0)
            .gap(5.0)
            .radius(14.0)
            .center_y()
            .fill(t.card.alpha(0.90))
            .border(1.0, t.card_border)
            .box_shadow(Shadow {
                blur: 6.0,
                y: 2.0,
                color: Color::BLACK.alpha(0.35),
                ..Shadow::default()
            })
            .a11y_hidden()
            .child(icon(s, "ui:reset", 13.0))
            .child(
                text(reset_label)
                    .font(TextStyle::new(11.0, 500.0))
                    .color(t.text)
                    .nowrap(),
            );
        let reset_btn = el()
            .key("reset-zoom")
            .pin(Some(2.0), None, None, Some(4.0))
            .min_w(44.0)
            .min_h(44.0)
            .py(8.0)
            .px(6.0)
            .center()
            .hover(t.hover)
            .press(t.press)
            .press_scale(0.96)
            .role("button")
            .label("Reset zoom")
            .on_press_tx(|s: &mut State, tx: &mut Tx| {
                s.animate_reset_zoom(tx);
            })
            .child(pill);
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
            .frame_motion(stage_motion)
            .child(preview);
    }
    preview
}

/// The transient toast (errors and results, ~3 s), pinned to the top of its parent.
fn toast_host(s: &State) -> Option<El> {
    let t = tok::theme(true);
    let toast = s.toast.as_ref()?;
    let accent = tok::accent(0, true);
    let dot_color = match toast.kind {
        ToastKind::Info => accent,
        ToastKind::Error => Color {
            r: 0.90,
            g: 0.30,
            b: 0.28,
            a: 1.0,
        },
    };
    let border_color = match toast.kind {
        ToastKind::Info => t.card_border,
        ToastKind::Error => dot_color.alpha(0.55),
    };
    // Errors interrupt a screen reader (assertive); info waits its turn (polite).
    let role = match toast.kind {
        ToastKind::Info => "status",
        ToastKind::Error => "alert",
    };
    // A tap on the toast stays on it rather than reaching the photo under it.
    let pill = takes_presses(row())
        .key("toast")
        .role(role)
        .max_w(330.0)
        .px(14.0)
        .py(8.0)
        .gap(8.0)
        .radius(16.0)
        .center_y()
        .fill(t.card.alpha(0.94))
        .border(1.0, border_color)
        .box_shadow(Shadow {
            blur: 10.0,
            y: 3.0,
            color: Color::BLACK.alpha(0.42),
            ..Shadow::default()
        })
        .transition(Transition::opacity())
        .transition_motion(
            MotionCurve::tween(0.16, Easing::EASE_OUT),
            MotionCurve::tween(0.18, Easing::EASE_IN),
        )
        .child(
            el().size(7.0, 7.0)
                .radius(3.5)
                .fill(dot_color)
                .a11y_hidden(),
        )
        .child(
            text(toast.message.clone())
                .font(type_::LABEL)
                .color(t.text)
                .wrap(),
        );
    Some(
        row()
            .key("toast-host")
            .pin(Some(12.0), Some(10.0), Some(12.0), None)
            .justify_center()
            .paint_order(25)
            .child(pill),
    )
}

/// Desktop development scene: preloads `$PRISM_SNAP_FILE` synchronously (for `--snap`),
/// adds Basic and Vignette, and selects Basic. Optional env vars configure specific screenshot states:
/// - `PRISM_SNAP_STACK=1`: open the stack panel (with `PRISM_SNAP_STACK_DRAG=1` for mid-drag).
/// - `PRISM_SNAP_COLOR_GRADING=1`: open the colour-grading panel with a tinted wheel.
/// - `PRISM_SNAP_CURVES=<index|key>`: open the Tone Curve panel on the requested curve tab.
/// - `PRISM_SNAP_HSL=<band_index>`: open the HSL panel on the requested colour band.
/// - `PRISM_SNAP_ZOOM=<factor>`: show a zoomed view with the sharp ROI tile and reset button.
/// - `PRISM_SNAP_GEOMETRY=crop|tilt|geometry|guided`: open the geometry tool on Crop & Rotate with a
///   crop box over the straightened photo, a Constrain-off tilt (white corners), the
///   Geometry tab, or the Guided panel with three guides (one selected, one hidden).
/// - `PRISM_SNAP_BASIC=1`: add a White Balance instance and open the Basic tool (divided
///   Tone / Presence / Levels sections).
/// - `PRISM_SNAP_TOOL=<tool id>`: open that tool at its defaults.
/// - `PRISM_SNAP_MASKS=list|empty|brush|radial|linear|color|layers|adjust|menu`: Mask mode in
///   one of its states ([`masks::scene`]).
/// - `PRISM_SNAP_EYEDROPPER=1`: open White Balance with its eyedropper armed and sampling.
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
    s.lib.screen = library_ui::Screen::Editor;
    // Scene values go through the same validated write as the controls.
    let set = |s: &mut State, path: &str, v: ParamValue| {
        if let (Some(rec), Some(id)) = (&mut s.rec, s.selected) {
            eng.set_param(rec, id, &ParamPath::parse(path), v)
                .expect("scene value");
            s.edit_rev += 1;
        }
    };
    if std::env::var("PRISM_SNAP_BASIC").is_ok() {
        add_tool(s, &ToolId::new("builtin.white_balance"));
        set(s, "temperature", ParamValue::Float(6850.0));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.exposure", ParamValue::Float(0.35));
        set(s, "tone.contrast", ParamValue::Float(22.0));
        set(s, "tone.highlights", ParamValue::Float(-30.0));
        set(s, "tone.shadows", ParamValue::Float(25.0));
        set(s, "presence.vibrance", ParamValue::Float(20.0));
        set(s, "presence.texture", ParamValue::Float(25.0));
        set(s, "presence.clarity", ParamValue::Float(15.0));
        set(s, "presence.dehaze", ParamValue::Float(30.0));
    } else {
        add_tool(s, &ToolId::new("builtin.vignette"));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.exposure", ParamValue::Float(0.45));
    }
    if std::env::var("PRISM_SNAP_COLOR_GRADING").is_ok() {
        add_tool(s, &ToolId::new("builtin.color_grading"));
        let wheel = |hue, sat, lum| ParamValue::Wheel(WheelVal { hue, sat, lum });
        set(s, "shadows", wheel(215.0, 0.45, -0.15));
        set(s, "highlights", wheel(38.0, 0.35, 0.1));
    }
    if let Ok(curve_pick) = std::env::var("PRISM_SNAP_CURVES") {
        add_tool(s, &ToolId::new("builtin.tone_curve"));
        let id = s.selected.expect("tone_curve selected");
        set(
            s,
            "master",
            ParamValue::Curve(Curve {
                points: vec![
                    Pt::new(0.0, 0.0),
                    Pt::new(0.28, 0.22),
                    Pt::new(0.72, 0.80),
                    Pt::new(1.0, 1.0),
                ],
            }),
        );
        if let Some(def) = eng.registry().tool(&ToolId::new("builtin.tone_curve")) {
            let idx = curve_pick
                .parse::<usize>()
                .ok()
                .or_else(|| def.params.iter().position(|p| p.key == curve_pick))
                .unwrap_or(0);
            s.select_curve(id, "", idx);
            if let Some(spec) = def.params.get(idx)
                && matches!(spec.kind, ParamKind::Curve { periodic: true, .. })
            {
                set(
                    s,
                    &spec.key,
                    ParamValue::Curve(Curve {
                        points: vec![
                            Pt::new(0.0, 0.5),
                            Pt::new(0.18, 0.68),
                            Pt::new(0.55, 0.38),
                            Pt::new(0.82, 0.62),
                            Pt::new(1.0, 0.5),
                        ],
                    }),
                );
            }
        }
    }
    if let Ok(band_pick) = std::env::var("PRISM_SNAP_HSL") {
        add_tool(s, &ToolId::new("builtin.hsl"));
        let id = s.selected.expect("hsl selected");
        let idx = band_pick.parse::<usize>().unwrap_or(1);
        s.select_band(id, "bands", idx);
        set(s, &format!("bands.{idx}.hue"), ParamValue::Float(18.0));
        set(s, &format!("bands.{idx}.sat"), ParamValue::Float(32.0));
        set(s, &format!("bands.{idx}.lum"), ParamValue::Float(-12.0));
    }
    if let Ok(mode) = std::env::var("PRISM_SNAP_GEOMETRY") {
        add_tool(s, &ToolId::new("builtin.geometry"));
        let id = s.selected.expect("geometry selected");
        match mode.as_str() {
            // Constrain off: a tilt keeps the frame and shows white corners.
            "tilt" => {
                set(s, "geometry.constrain", ParamValue::Bool(false));
                set(s, "geometry.vertical", ParamValue::Float(10.0));
                set(s, "crop.straighten", ParamValue::Float(12.0));
            }
            // The Guided panel: three guides, the first selected, the third hidden.
            "guided" => {
                s.tabs.insert(id, 1);
                let guides = [
                    Guide {
                        start: Pt::new(0.22, 0.12),
                        end: Pt::new(0.25, 0.5),
                        enabled: true,
                    },
                    Guide {
                        start: Pt::new(0.7, 0.15),
                        end: Pt::new(0.68, 0.48),
                        enabled: true,
                    },
                    Guide {
                        start: Pt::new(0.3, 0.3),
                        end: Pt::new(0.8, 0.32),
                        enabled: false,
                    },
                ];
                write_guides(s, id, &guides, Quality::Final);
                open_guided(s, id);
                select_guide(s, id, Some(0));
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
    if let Ok(tool) = std::env::var("PRISM_SNAP_TOOL") {
        add_tool(s, &ToolId::new(&tool));
    }
    let masks_mode = std::env::var("PRISM_SNAP_MASKS").ok();
    if let Some(mode) = &masks_mode {
        masks::scene(s, mode);
    }
    if std::env::var("PRISM_SNAP_EYEDROPPER").is_ok() {
        tap_tool(s, &ToolId::new("builtin.white_balance"));
        eyedropper::scene(s);
    }
    // Synchronous preview for the snap. `add_tool` queued async renders of the record as it
    // was before the scene's values: a newer generation makes `poll` drop their answers.
    s.shown_crop_view = crop_view(s);
    let generation = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
    s.settle.cancel();
    s.clear_render_busy();
    let p = render_preview(
        &eng,
        &s.preview_record().unwrap(),
        generation,
        Quality::Final,
        s.shown_crop_view,
        s.edit_rev,
    )
    .expect("render");
    s.preview.set(p.w, p.h, p.rgba);
    s.frame_px = p.frame_px;
    s.base_frame_px = p.frame_px;
    s.fit_preview_rev = s.edit_rev;
    s.base_crop_view = s.shown_crop_view;
    s.base_rec = p.rec;
    s.has_preview = true;
    if masks_mode.is_some() {
        masks::scene_overlay(s);
    }
    // Populate curve histogram synchronously for `--snap` when a curve tool is selected.
    if let PanelView::Tool(id) = panel_view(s)
        && let Some(rec) = &s.rec
        && let Some(inst) = s.find_instance(id).cloned()
        && let Some(def) = eng.registry().tool(&inst.tool)
        && tool_has_curves(def)
    {
        let pending = s.pending_place(id);
        let is_pending = pending.is_some();
        let sig = tool_prefix_sig(&eng, rec, &inst, pending);
        if let Ok(hist) = render_curve_histogram(&eng, rec, &inst, pending, false) {
            s.curve_histograms.insert(
                (id, is_pending),
                CachedCurveHist {
                    open_gen,
                    prefix_sig: sig,
                    hist,
                },
            );
        }
    }
    if std::env::var("PRISM_SNAP_INSTANCES").is_ok() {
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "tone.contrast", ParamValue::Float(18.0));
        add_tool(s, &ToolId::new("builtin.basic"));
        set(s, "presence.vibrance", ParamValue::Float(24.0));
    }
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
                pitch: STACK_ROW_PITCH,
                cross: None,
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
        let pyramid = tiles::Pyramid::new(s.frame_px);
        let level = pyramid.target_level(s.zoom.displayed_width_px(aspect));
        let scale = pyramid.level_scale(level);
        let proxy_scale = pyramid.proxy_scale_for(level);
        let visible_uv = s.zoom.visible_uv(aspect);
        let (tx0, tx1, ty0, ty1) = pyramid.visible_tile_range(level, visible_uv);
        let rec = Arc::new(s.preview_record().unwrap());
        let protected = s.visible_tile_slots(tiles::TileNamespace::Edited);
        let job = tiles::TileBatchJob {
            eng: eng.clone(),
            ns: tiles::TileNamespace::Edited,
            edit_rev: s.edit_rev,
            generation,
            crop_view: s.shown_crop_view,
            frame_px: s.frame_px,
            level,
            tx0,
            tx1,
            ty0,
            ty1,
            scale,
            proxy_scale,
            binned: false,
            rec,
            open_gen,
            is_visible: true,
            is_coarse_pass: false,
            quality: Quality::Final,
        };
        if let Ok(batch) = tiles::render_tile_batch(&eng, &job) {
            for tp in batch.tiles {
                let slot = tiles::TileSlot {
                    ns: tiles::TileNamespace::Edited,
                    crop_view: s.shown_crop_view,
                    frame_px: tp.frame_px,
                    level,
                    tx: tp.key.tx,
                    ty: tp.key.ty,
                };
                s.tile_cache.insert(
                    slot,
                    s.edit_rev,
                    tp.w,
                    tp.h,
                    tp.rgba,
                    tp.uv,
                    tp.px_rect,
                    &protected,
                    s.base_crop_view,
                    s.base_frame_px,
                    s.edit_rev,
                );
            }
        }
    }
    if let Ok(msg) = std::env::var("PRISM_SNAP_TOAST") {
        let kind = if msg.to_ascii_lowercase().contains("fail")
            || msg.to_ascii_lowercase().contains("error")
        {
            ToastKind::Error
        } else {
            ToastKind::Info
        };
        s.show_toast(msg, kind);
    }
    if std::env::var("PRISM_SNAP_PANEL_BOTTOM").is_ok() {
        s.snap_panel_bottom = true;
    }
    s.chrome_h_target = chrome_height(s);
}

/// Android's Back (and Escape). In the editor: closes the export panel, else shows hidden
/// controls, else answers the first-layer warning with Cancel, else closes the mask type
/// dialog, else puts an armed eyedropper away, else puts Add guide away, else returns from the
/// Guided panel to Geometry, else from a mask layer or the mask's feather panel to its Layers
/// panel, else leaves Mask mode (with its Layers panel open too); then (and on the other
/// screens) closes the open panel or goes back toward the Library ([`library_ui::on_back`]).
/// Text-entry dialogs take the key themselves.
fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.key != Key::Escape {
        return false;
    }
    if s.lib.screen == library_ui::Screen::Editor
        && (export_ui::close(s)
            || std::mem::take(&mut s.chrome_hidden)
            || masks::cancel_first_layer_dialog(s)
            || pending_guides::cancel_dialog(s)
            || masks::close_picker(s)
            || eyedropper::disarm(s)
            || std::mem::take(&mut s.guide_armed)
            || back_from_guided(s)
            || masks::back_to_mask(s)
            || masks::leave(s))
    {
        s.pending_chrome_toggle = None;
        s.photo_last_tap = None;
        return true;
    }
    library_ui::on_back(s)
}

/// The app definition (shared by the Android entry point and desktop development runs).
pub fn app() -> AppSpec<State> {
    AppSpec {
        setup: Some(setup),
        poll: Some(poll),
        on_key: Some(on_key),
        ..AppSpec::new("Prism", (390.0, 844.0), State::new, view)
    }
}

pub fn start() {
    App::new(app()).run();
}

rune::android_main!(start);

mod app_data;
mod bento;
mod crop_frame;
mod exif;
mod eyedropper;
mod history;
mod jobs;
mod library;
mod library_batch;
mod library_ui;
mod masks;
mod media;
#[cfg(target_os = "android")]
mod media_android;
mod export;
mod export_ui;
mod nd_export;
mod pending_guides;
mod photo_adjust;
mod rename;
mod settings;
mod stack_move;
mod tiles;
mod tool_row;
mod value_entry;
mod white_balance;
mod widgets;

#[cfg(test)]
mod editor_ui_tests;
#[cfg(test)]
mod library_tests;
#[cfg(test)]
mod tests;
