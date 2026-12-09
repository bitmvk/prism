//! The editor's [`State`]: its fields, construction and the accessors the panels share.

use super::*;

/// One finished export: the file written to the export location.
pub(crate) struct ExportOut {
    /// The file's name there (a taken name gets a numeric suffix).
    pub(crate) name: String,
    /// The export location's name, for the toast.
    pub(crate) location: String,
    /// What to tell about the file ([`export::render_file`]).
    pub(crate) notice: Option<nd_export::Notice>,
}

/// How the editor lays itself out, chosen by the shell ([`crate::editor::set_layout`]): the
/// phone's touch layout, or a desktop shell's own. Interactions only a phone has check it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Layout {
    /// The touch layout: a bottom panel over the tool row, which shrinks the photo, is capped
    /// at a third of the window and swipes down to close; a tap on the photo hides the
    /// controls (or closes the panel); dragging on the photo adjusts the open tool's sliders;
    /// the tool row has a Stack cell; slider drags lock to an axis.
    #[default]
    Phone,
    /// A desktop shell lays out panels itself: none of the phone-only interactions apply.
    Desktop,
}

/// A shell over the editor (the Android app, `prism-phone`, a desktop app): what it gives the
/// editor, as a type. [`crate::app`] is generic over it, so Rune's plain `fn() -> State`
/// carries it with nothing global.
pub trait Shell: 'static {
    /// The layout the editor starts in.
    const LAYOUT: Layout;
    /// The platform's media source (its photos, files folder, export location, folder picker
    /// and the HEIC encoder and decoder); called once, when the app's state is made.
    /// [`crate::editor::platform::host_media`] is this computer's.
    fn media() -> Arc<dyn media::Media>;
}

/// A photo histogram and the [`State::preview_rev`] of the preview it counts.
pub(crate) type CachedHistogram = (u64, Arc<editor::Histogram>);

pub struct State {
    pub(crate) engine: Option<Arc<Engine>>,
    pub(crate) startup: Latest<Result<Arc<Engine>, String>>,
    /// A scene waiting for the engine ([`crate::scene_photo`]), run by `set_engine`.
    pub(crate) scene_pending: Option<fn(&mut State)>,
    pub(crate) opened: Latest<Result<Opened, OpenErr>>,
    pub(crate) rendered: Latest<Result<PreviewOut, String>>,
    /// A live edit arrived while an Interactive fit render ran: it renders once that one
    /// lands (`State::render_inner`), so a drag shows a frame per render, not none.
    pub(crate) deferred_interactive: bool,
    /// The instance the running slider gesture edits: its renders don't cache results from
    /// it up, so its cached input survives the gesture (`Engine::render_texture_live`).
    pub(crate) live_edit: Option<InstanceId>,
    /// Stage-3 background upgrade slot: builds the full-quality preview proxy after Stage 2
    /// lands so editing stays responsive on the binned proxy meanwhile.
    pub(crate) proxy_upgrade: Latest<Result<ProxyUpgradeOut, String>>,
    /// Stage-1 embedded JPEG handoff from the open worker, woken via `waker`.
    pub(crate) embedded_slot: Arc<Mutex<Option<EmbeddedOut>>>,
    pub(crate) waker: Option<Waker>,
    /// Open generation whose Stage-1 embedded JPEG is currently in `preview`.
    pub(crate) embedded_open_gen: u64,
    /// Current progressive-open stage for the active photo.
    pub(crate) open_stage: OpenStage,
    /// True after opening a large source until Stage 3's full-quality proxy has landed.
    pub(crate) needs_full_proxy: bool,
    /// Last measured wall time (ms) of a full-quality fit render (for adaptive >100 ms quick pass).
    pub(crate) last_fit_final_ms: u64,
    /// Last measured wall time (ms) of a visible target-level zoomed render (for adaptive >100 ms quick pass).
    pub(crate) last_zoom_final_ms: u64,
    /// Newest `(generation, quality)` applied to `preview`; prevents a stale Quick result from
    /// ever overwriting a newer Final result.
    pub(crate) applied_preview_tag: (u64, Quality),
    /// Newest `(edit_rev, generation, level)` committed for visible `Edited` pyramid tiles;
    /// prevents a late coarse pass from ever replacing a newer or target-level result.
    pub(crate) last_committed_tile: (u64, u64, u8),
    #[cfg(test)]
    pub(crate) hold_stage3: bool,
    #[cfg(test)]
    pub(crate) applied_fit_log: Vec<(u64, Quality, u32)>,
    #[cfg(test)]
    pub(crate) applied_tile_log: Vec<(u64, u8, Quality, bool)>,
    #[cfg(test)]
    pub(crate) open_stage_log: Vec<OpenStage>,
    /// The gesture-end fallback for controls with no end flag: `poll` starts this debounce
    /// when an interactive frame lands with nothing newer in flight, and `poll` renders the
    /// final frame if no newer request superseded it. A new render cancels it first.
    pub(crate) settle: Latest<u64>,
    /// Delayed wake for the corner activity indicator: only fires when a render stays in
    /// flight past [`SLOW_RENDER_MS`].
    pub(crate) slow_render: Latest<u64>,
    /// True while an open request is in flight until `open_result` consumes it.
    pub(crate) open_in_flight: bool,
    /// Generation of the active preview render currently in flight (cleared when consumed in
    /// `poll` or superseded/cancelled without a replacement).
    pub(crate) render_in_flight: Option<u64>,
    /// True once `slow_render` fires while a render is still running; cleared when idle.
    pub(crate) show_render_indicator: bool,
    /// Background render slot for press-and-hold "show original", kept separate from
    /// `rendered` so the edited preview and zoom tile are never overwritten.
    pub(crate) original_rendered: Latest<Result<PreviewOut, String>>,
    /// Generation counter for original-hold renders.
    pub(crate) original_gen: Arc<AtomicU64>,
    /// Active original-hold render generation currently in flight.
    pub(crate) original_in_flight: Option<u64>,
    /// Cached fit image press-and-hold shows ([`CachedOriginalFit`]).
    pub(crate) original_fit: Option<CachedOriginalFit>,
    /// The raw block of the original fit render in flight (`original_in_flight`).
    pub(crate) original_raw: Option<RawBlock>,
    /// The mask the original in flight leaves out ([`State::hold_without`]).
    pub(crate) original_without: Option<(InstanceId, u64)>,
    /// True while a single-finger press on the photo is waiting for the hold threshold.
    pub(crate) hold_armed: bool,
    /// True while the user is holding the photo to view the original (in Mask mode: the edit
    /// with the selected mask off).
    pub(crate) holding_original: bool,
    /// Latest runtime clock (seconds) observed in `poll`, used by our photo double-tap detector.
    pub(crate) clock: f64,
    /// Last clean single tap on the photo `(clock_secs, [stage_x, stage_y], closed_panel)`
    /// eligible to pair with a second tap into a double-tap; `closed_panel` when that tap closed
    /// the bottom panel (so the photo grew under the finger). Cleared on double-tap, pan, pinch,
    /// hold, or handle hit.
    pub(crate) photo_last_tap: Option<(f64, [f32; 2], bool)>,
    /// Timestamp of a clean single tap on the photo waiting past [`DOUBLE_TAP_WINDOW_SECS`]
    /// to hide or show the editor's controls (cancelled by a second tap, drag, pinch, hold,
    /// or entering an interactive canvas mode).
    pub(crate) pending_chrome_toggle: Option<f64>,
    /// Everything but the photo is hidden (a single tap on the photo toggles it); zoom and
    /// pan keep working and are never changed by the toggle.
    pub(crate) chrome_hidden: bool,
    /// A one-finger drag on the photo adjusting the open tool's sliders ([`photo_adjust`]).
    pub(crate) photo_adjust: photo_adjust::PhotoAdjust,
    /// Active second press of a photo double-tap (disambiguates plain double-tap vs double-tap-drag).
    pub(crate) double_tap_drag: Option<DoubleTapDrag>,
    /// Active smooth ease-out zoom/pan animation (double-tap toggle or reset-zoom pill).
    pub(crate) zoom_anim: Option<ZoomAnim>,
    /// Where the controls around the photo stage are going, which the photo is laid out for
    /// ([`StageAnim`] moves them there).
    pub(crate) stage_target: StageTarget,
    /// The window's bottom safe area, in points (updated by `view`).
    pub(crate) safe_bottom: Cell<f32>,
    /// [`stage_room`] from the last layout (updated by `view`).
    pub(crate) stage_room: Cell<Option<[f32; 2]>>,
    /// Snap-only flag: start the bottom panel scrolled to the bottom for `--snap`.
    pub(crate) snap_panel_bottom: bool,
    /// The controls around the photo stage and the photo moving to [`Self::stage_target`].
    pub(crate) stage_anim: Option<StageAnim>,
    /// Background upstream histogram render for the active curve tool instance.
    pub(crate) curve_hist_req: Latest<Result<CurveHistOut, String>>,
    /// In-flight curve histogram request key `(open_gen, id, is_pending, prefix_sig)`.
    pub(crate) curve_hist_in_flight: Option<(u64, InstanceId, bool, u64)>,
    /// Key of the last curve histogram request that failed: not retried until the key
    /// changes (another photo, instance, or an edit below the curve).
    pub(crate) curve_hist_failed: Option<(u64, InstanceId, bool, u64)>,
    #[cfg(test)]
    pub(crate) curve_hist_requests: usize,
    /// Cached upstream histograms keyed by `(id, is_pending)`.
    pub(crate) curve_histograms: HashMap<(InstanceId, bool), CachedCurveHist>,
    #[cfg(test)]
    pub(crate) curve_hist_renders: usize,
    /// An export: rendered, encoded and written to the export location on a worker. The
    /// output file is only created once the bytes exist, so a failed render leaves none.
    pub(crate) exported: Latest<Result<ExportOut, String>>,
    /// The export panel, while it is open.
    pub(crate) export_panel: Option<export_ui::Panel>,
    /// The export panel's file name field (without the extension).
    pub(crate) export_name: TextEdit,
    /// The custom long edge field of the export options (the panel's or Settings'), while it
    /// shows.
    pub(crate) export_edge: Option<TextEdit>,
    pub(crate) rec: Option<EditRecord>,
    pub(crate) name: String,
    /// The fit preview, on the GPU.
    pub(crate) preview: GpuImage,
    /// Bumped whenever `preview`'s pixels change ([`State::set_preview`]).
    pub(crate) preview_rev: u64,
    pub(crate) has_preview: bool,
    /// Photo viewport zoom/pan state (`zoom == 1.0` is fit).
    pub(crate) zoom: ZoomView,
    /// `(zoom, clamped_pan)` currently laid out inside `preview-scale` by the last `view()` pass.
    /// Updated only in `view()` when neither a zoom/pan gesture nor `zoom_anim` is active; during
    /// active gestures and animations the entire photo layer group transforms via `zoom_live_scale`
    /// and `zoom_live_offset` with zero `view()` rebuilds or engine calls.
    pub(crate) zoom_baked: Cell<(f32, [f32; 2])>,
    /// Live GPU scale (`s.zoom.zoom / zoom_baked.0`) applied to `preview-scale` about stage centre.
    pub(crate) zoom_live_scale: Live<f32>,
    /// Live GPU translation (`live_pan - baked_pan * scale`) applied to `preview-pan`.
    pub(crate) zoom_live_offset: Live<[f32; 2]>,
    /// `1 / zoom_live_scale`: on-photo handles ([`widgets::handle_el`]) mount inside
    /// `preview-scale` and scale by this about their own centre, so they keep their size on
    /// screen while a pinch or animation scales the photo. Set only by [`State::set_live_scale`].
    pub(crate) handle_live_scale: Live<f32>,
    /// Where on-photo lines draw ([`widgets::photo_lines`]): the stage the photo layers are
    /// laid out in (`overlay_stage`, set by the view) scaled by `zoom_live_scale` about its
    /// centre, as `[x, y, w, h]` in that stage. A line layer bound to it, and counter-scaled
    /// by `handle_live_scale`, is redrawn at this size while the photo scales live, so its
    /// strokes keep their width on screen. Set with [`State::set_live_scale`].
    pub(crate) overlay_live_rect: Live<[f32; 4]>,
    pub(crate) overlay_stage: Cell<[f32; 2]>,
    /// True while a pinch, pan, or double-tap-drag gesture is actively transforming the photo layer.
    pub(crate) zoom_gesture_active: bool,
    /// Tiled zoom pyramid cache (LRU byte-budgeted; namespaces for edited and original views).
    pub(crate) tile_cache: tiles::TileCache,
    /// The view's current geometry, for drawing photo layers rendered with other geometry
    /// where it puts them ([`State::warp_for`]).
    pub(crate) view_geometry: RefCell<crate::gpu_image::ViewGeometry>,
    /// Prioritized background tile renderer draining visible tiles centre-out then margin ring.
    pub(crate) tile_worker: tiles::TileWorker,
    /// Full-resolution output frame size (`scale = 1.0`) from the most recent render.
    pub(crate) frame_px: (u32, u32),
    /// Output frame size of the full-frame pixels in `preview` (the fit base). While zoomed,
    /// `frame_px` can move ahead of it when an edit changes the frame; `render_inner` then
    /// renders a new fit before deriving any ROI from the new shape.
    pub(crate) base_frame_px: (u32, u32),
    /// Monotonic counter bumped on every record edit or open; paired with `fit_preview_rev`
    /// so returning from zoom to fit skips re-rendering when `preview` is already fresh.
    pub(crate) edit_rev: u64,
    /// The `edit_rev` the fit layer (`preview`) shows. Set only where a Final fit render
    /// lands, never when one is requested, so a render dropped by a generation bump leaves
    /// it behind and the next zoom-out renders again.
    pub(crate) fit_preview_rev: u64,
    /// `(generation, edit_rev)`: edits the dedup in `render_inner` found preview-neutral
    /// while the fit render of `generation` was in flight. When that render's Final lands,
    /// the fit layer is current up to this `edit_rev` too.
    pub(crate) fit_requested: (u64, u64),
    /// The `(edit_rev, crop view)` `poll` last re-requested a fit render for because the fit
    /// base did not match the crop view ([`render::heal_fit_base`]): once each, so a render
    /// that keeps failing is not retried every frame.
    pub(crate) fit_heal_rev: Option<(u64, Option<CropView>)>,
    /// [`panel_rows`]' last answer and its [`RowsKey`].
    pub(crate) rows_cache: Cell<Option<(RowsKey, Option<Rows>)>>,
    /// Transient toast notification shown over the photo for real errors and export results.
    pub(crate) toast: Option<Toast>,
    pub(crate) toast_seq: u64,
    pub(crate) selected: Option<InstanceId>,
    /// A tool opened from the tool bar that is still at schema defaults and not yet in
    /// `rec.stack`. Promoted onto the top of its place ([`Place::insert_index`]) on the first real
    /// value change; closing the panel leaves the stack untouched.
    pub(crate) pending: Option<Instance>,
    pub(crate) show_stack: bool,
    /// Active drag-and-drop reorder in the stack panel or a mask's layer list.
    pub(crate) stack_drag: Option<StackDrag>,
    /// Mask mode over the same photo (see [`masks`]).
    pub(crate) masks: masks::Masks,
    /// The RAW settings panel (demosaic choice) is open. It is its own panel entry, so it
    /// never appears merely because no tool is selected.
    pub(crate) raw_open: bool,
    /// The RAW panel shows the imported lens profiles instead of its settings.
    pub(crate) lens_profiles_open: bool,
    /// Settings and imported lens profiles kept in the app's private storage.
    pub(crate) app_data: app_data::AppData,
    /// The Settings screen's values (kept in `app_data`).
    pub(crate) settings: settings::Settings,
    /// AI masks: the installed models, downloads and running bakes ([`crate::ai_masks`]).
    pub(crate) ai: crate::ai_masks::AiMasks,
    /// Bakes of tools with a bake callback, AI mask layers' included ([`crate::bakes`]).
    pub(crate) bakes: crate::bakes::Bakes,
    /// Tool sources, their indexes and the installed packages.
    pub(crate) sources: crate::tool_sources::ToolSources,
    /// Instances skipped because the GPU was lost while they ran ([`crate::gpu_loss`]).
    pub(crate) gpu_loss: crate::gpu_loss::GpuLoss,
    /// Settings' AI masks performance test.
    pub(crate) ai_bench: crate::ai_bench::Bench,
    /// The Library, import picker and Settings screens, and which screen shows.
    pub(crate) lib: library_ui::LibraryUi,
    /// The tools browser (the tool row's All cell) is open.
    pub(crate) tools_open: bool,
    /// The tools browser's tab: a category, or `None` for All.
    pub(crate) tools_tab: Option<Category>,
    /// The tools browser's edit mode: it lists the unpinned tools, and they and the tool row's
    /// pinned cells (which wiggle) drag between the two by long-press ([`tool_row`]).
    pub(crate) pins_editing: bool,
    /// A press on a cell in edit mode (the tool row's or the browser's): waiting to lift, or
    /// lifted and dragged.
    pub(crate) pin_drag: Option<tool_row::PinDrag>,
    /// The browser's list cell whose lifted drag just ended. Rune presses a held cell that
    /// is released without moving far, and that press is not a tap to pin it
    /// ([`tool_row::pin_drag`]).
    pub(crate) pin_press_skip: Option<String>,
    /// The last lifted cell landed in a new place: the row's cells, already showing the new
    /// order, take it at once rather than easing ([`tool_row`]).
    pub(crate) pin_landed: bool,
    /// Where the tool row's scrolling cells are, from the last layout ([`tool_row::RowGeom`]).
    pub(crate) row_geom: Cell<tool_row::RowGeom>,
    /// Undo and redo of the open photo's record.
    pub(crate) history: history::History,
    pub(crate) eyedropper: eyedropper::Eyedropper,
    /// Starting values for active widget drags (relative drag + cancel restore).
    pub(crate) wheel_drag: Option<WheelVal>,
    pub(crate) curve_drag: Option<Curve>,
    pub(crate) canvas_drag: Option<CanvasDrag>,
    /// The Guided Upright panel is open for this instance (Geometry tab): its guides can be
    /// picked and their endpoints dragged; Add guide arms drawing them (`guide_armed`).
    pub(crate) guided_open: Option<InstanceId>,
    /// Add guide is on in the Guided panel: the next drag on the photo (off the guides) draws
    /// one new guide, which turns this off again, as do Add guide pressed again and Back.
    pub(crate) guide_armed: bool,
    /// The guide (index) selected in the Guided panel's list or last touched on the photo;
    /// it is highlighted on the photo.
    pub(crate) guide_selected: Option<usize>,
    /// Clock until which the selected guide flashes after being picked in the list.
    pub(crate) guide_flash_until: f64,
    /// The length of the guide list when `guide_selected` was set: an undo or redo that
    /// changes the list's length clears the selection, which may name another guide now.
    pub(crate) guide_selected_len: usize,
    /// Active Guided Upright guide drawing / endpoint drag.
    pub(crate) guide_drag: Option<GuideDrag>,
    /// Guides added or moved in the Guided panel since its last Done ([`pending_guides`]).
    pub(crate) guides_pending: Option<pending_guides::Pending>,
    /// The dialog asking what to do with them on leaving the Guided panel.
    pub(crate) guides_leave: Option<pending_guides::LeaveDialog>,
    /// The current one-finger gesture was delegated to the photo (pan/hold/double-tap).
    pub(crate) guide_photo_drag: Option<InstanceId>,
    /// Widget keys whose current pointer gesture ever crossed the drag slop. A slider or
    /// range bar then stays a drag even if the pointer returns to where it started, so the
    /// release is not mistaken for a tap.
    pub(crate) drag_moved: HashSet<String>,
    /// The horizontal controls (by key) fingers are dragging, and whether each drag changes
    /// its value or scrolls the panel ([`widgets::axis_move`]).
    pub(crate) axis_lock: HashMap<String, widgets::AxisLock>,
    /// The bottom panel's scroll carried on after such a vertical swipe lifts.
    pub(crate) panel_fling: widgets::PanelFling,
    /// A finger on the bottom panel's header pulling the panel down ([`swipe_panel`]), or on
    /// the tool row pulling it up ([`pull_up_panel`]).
    pub(crate) panel_swipe: Option<PanelSwipe>,
    /// The tool whose panel opened last, for this app run (across photos): what a pull up on
    /// the tool row opens ([`pull_up_panel`]).
    pub(crate) last_tool: Option<ToolId>,
    /// How far the bottom panel is scrolled, from its last layout: a horizontal control whose
    /// drag turns vertical, or a finger panning the pins list, scrolls it on from there.
    pub(crate) panel_scroll: std::rc::Rc<Cell<PanelScroll>>,
    /// The last tap on a slider's thumb `(slider key, clock secs at its release, x in the
    /// control's points)`. A press on the same thumb within [`DOUBLE_TAP_WINDOW_SECS`] and
    /// [`crate::widgets::SLIDER_THUMB_HIT_R`] of it is a double-tap and resets the slider.
    /// The slider counts its own double-taps rather than Rune's click run, which a finger's
    /// wobble or a slow first tap silently breaks.
    pub(crate) slider_thumb_tap: Option<(String, f64, f32)>,
    /// Clock secs of the last press on a slider, to tell a tap from a long hold.
    pub(crate) slider_press_at: f64,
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
    pub(crate) wheel_selection: HashMap<(InstanceId, String), usize>,
    /// Which curve a multi-curve group shows, per tool instance and group path.
    pub(crate) curve_selection: HashMap<(InstanceId, String), usize>,
    /// Which band a `List<Struct>` colour-band group (e.g. HSL) shows, per instance and path.
    pub(crate) band_selection: HashMap<(InstanceId, String), usize>,
    /// The open tab of each tabbed tool's panel (see [`tabbed`]); missing means the first.
    pub(crate) tabs: HashMap<InstanceId, usize>,
    /// Which instance's overlay the current base preview shows uncropped (see [`crop_view`]);
    /// updated when a full-frame answer lands. On-canvas handles are hidden until it matches
    /// the open panel, so they never draw over a preview of the other shape.
    pub(crate) base_crop_view: Option<CropView>,
    /// The preview record the fit base (`preview`) was rendered from, set where a render
    /// lands; `None` when unknown (the rough crop). [`Self::show_rough_crop`] cuts the
    /// base only while it is current.
    pub(crate) base_rec: Option<EditRecord>,
    /// While a geometry instance is being dragged: the record rendered for the whole drag,
    /// with that instance at identity ([`State::render_inner`]).
    pub(crate) geometry_drag: Option<EditRecord>,
    /// Last full-frame fit preview request `(preview_record, crop_view, binned, quality)` dispatched,
    /// used to skip redundant GPU renders when an edit (e.g. crop box drag while uncropped)
    /// produces the exact same `preview_record()`.
    pub(crate) last_preview_render: Option<LastPreviewRender>,
    /// The same for the last zoomed edit that went straight to tiles (`render_inner`). It
    /// only spares the Interactive steps of a drag that leaves the preview unchanged (a crop
    /// handle drag in the zoomed crop view): the edit still bumps `edit_rev`, so the release
    /// re-renders the visible tiles at Final as any edit does.
    pub(crate) last_tile_render: Option<LastTileRender>,
    /// Cached input [`Ctx`] for the open tool, keyed by `(open_gen, id, is_pending, prefix_sig)`
    /// where `prefix_sig` covers `source`, `raw`, and every stack entry strictly before `id`.
    /// Eliminates redundant `Engine::plan_for` calls on the UI thread during geometry drags.
    pub(crate) cached_tool_ctx: RefCell<Option<CachedToolCtx>>,
    /// Lens Corrections' status line for the open photo (its `status` hook), keyed by the
    /// source and the edit revision it was worked out for, so the hook does not run every
    /// frame.
    pub(crate) vignette_source: RefCell<Option<(prism_core::edit::SourceRef, u64, String)>>,
    /// Whether the open photo carries distortion and chromatic aberration data
    /// (`[distortion, chromatic aberration]`), for the RAW panel's switches; worked out once
    /// per source.
    pub(crate) lens_warp_available: RefCell<Option<(prism_core::edit::SourceRef, [bool; 2])>>,
    /// Last [`tool_prefix_sig`], reused while the record is unchanged (`edit_rev`): `poll`
    /// and `view` ask for it on every frame a curve or canvas tool is open.
    pub(crate) prefix_sig_cache: RefCell<Option<CachedPrefixSig>>,
    /// The instance the last preview request showed uncropped (see [`crop_view`]); `poll`
    /// re-renders when the panel's crop view changes.
    pub(crate) shown_crop_view: Option<CropView>,
    /// The crop box the crop view was last framed on `(instance, box as fractions of the
    /// uncropped photo, stage size)`: [`crop_frame::keep_framed`] re-frames when it differs.
    pub(crate) crop_framed: Option<(InstanceId, [f32; 4], [f32; 2])>,
    /// Zoomed in the crop view, the sharp tiles wait until the user is done: set to infinity
    /// while a crop gesture runs ([`State::hold_crop_tiles`]) and to a clock time
    /// [`CROP_SETTLE_SECS`] after it ends or after any crop-view edit. While set, tiles
    /// render a pyramid level coarser ([`State::schedule_tiles`]); once the time passes
    /// with no gesture running, `poll` clears it and the usual zoom refresh renders the
    /// sharp tiles. A new touch sets it back to infinity and cancels tile work in flight.
    pub(crate) crop_settle: Option<f64>,
    /// The crop box of a crop-view gesture still running (a handle drag, a crop move or a
    /// pinch), darktable-style: the gesture moves only this box and the view, and the edit
    /// takes it once, as one Final step, when the gesture ends (in the crop view's params,
    /// so Constrain's refit keeps the picture). `None` while no gesture has changed the box, so a pinch out at the full frame
    /// writes and renders nothing. See [`crate::crop_frame`].
    pub(crate) crop_draft: Option<(InstanceId, ParamValue)>,
    /// When a second finger cancelled the crop drag that holds `crop_draft` (clock time).
    /// The pinch that follows takes the draft over; one that never comes (the finger lifts
    /// without moving) leaves it to `poll`, which commits it [`crate::crop_frame::CROP_ORPHAN_SECS`]
    /// later ([`crate::crop_frame::commit_orphaned_draft`]).
    pub(crate) crop_draft_orphan: Option<f64>,
    /// The photo of the export requested and not yet taken by `poll` (`exported.is_pending()`
    /// turns false as soon as the answer is ready, before `poll` sees it).
    pub(crate) export_source: Option<SourceId>,
    /// The photo of `export_source` was closed ([`State::close_photo`]) while it rendered: the
    /// export still lands as if the photo were open, and then the engine's pixels are freed.
    pub(crate) closed_export: bool,
    /// The open photo's original, for exports ([`Opened::original`]).
    pub(crate) original: Option<Arc<nd_export::Original>>,
    /// The open photo's file content key ([`Opened::key`]).
    pub(crate) open_key: Option<SourceId>,
    /// Bumped on every preview render request and every photo open; jobs and answers
    /// from an older generation never reach the preview.
    pub(crate) generation: Arc<AtomicU64>,
    /// Open identity, separate from `generation` (which edits also bump): raised on
    /// every open request and by `engine_lost`. An open worker whose id no longer
    /// matches was superseded and must not touch the engine; `open_result` drops its
    /// answer. Sharing `generation` here would let a mere slider edit cancel an open.
    pub(crate) open_gen: Arc<AtomicU64>,
    /// Bumped by `engine_lost`; export answers tagged with an older epoch belong to a
    /// dead engine and are dropped in `poll`.
    pub(crate) engine_epoch: u64,
    /// Serializes GPU renders: Rune's worker pool runs up to four jobs of one slot at
    /// once, and overlapping full renders would multiply GPU memory use.
    pub(crate) render_lock: Arc<Mutex<()>>,
    /// Rasterized icons: UI icons by name, tool icons by tool id.
    pub(crate) icons: HashMap<String, Pixels>,
    /// The window's height in points from the last layout (0 before the first), which caps
    /// the panel's height ([`panel_height`]).
    pub(crate) window_h: Cell<f32>,
    /// The layout the shell asked for ([`Layout`]).
    pub(crate) layout: Layout,
    /// Which collapsible sections are open, by the shell's keys ([`crate::editor::expanded`]).
    pub(crate) expanded: HashSet<String>,
    /// The photo histogram of the fit preview, by [`State::preview_rev`]
    /// ([`crate::editor::photo_histogram`]).
    pub(crate) photo_histogram: RefCell<Option<CachedHistogram>>,
}

impl State {
    /// The app's state for shell `S` ([`crate::app`]).
    pub(crate) fn new<S: Shell>() -> Self {
        // Tests keep everything in memory; they load a temporary folder when they need one.
        let media = if cfg!(test) {
            media::for_tests()
        } else {
            S::media()
        };
        let dir = if cfg!(test) {
            None
        } else {
            app_data::default_dir(media.as_ref())
        };
        let mut s = Self::with_media(app_data::AppData::load(dir.as_deref()), media);
        s.layout = S::LAYOUT;
        s
    }

    /// Shows `image` as the fit preview.
    pub(crate) fn set_preview(&mut self, image: GpuImage) {
        self.preview = image;
        self.preview_rev += 1;
    }

    /// Shows CPU pixels (`w × h` RGBA8: an embedded JPEG) as the fit preview, uploaded to the
    /// engine's device. Nothing without an engine.
    pub(crate) fn set_preview_rgba(&mut self, w: u32, h: u32, rgba: &[u8]) {
        if let Some(eng) = &self.engine {
            let image = GpuImage::upload(eng.gpu(), w, h, rgba);
            self.set_preview(image);
        }
    }

    /// The phone's touch layout ([`Layout::Phone`]): the phone-only interactions apply.
    pub(crate) fn phone(&self) -> bool {
        self.layout == Layout::Phone
    }

    /// A fresh state over the app's stored data (its settings read from it), without the
    /// phone's photos (tests).
    #[cfg(test)]
    pub(crate) fn with_data(app_data: app_data::AppData) -> Self {
        Self::with_media(app_data, media::for_tests())
    }

    /// A fresh state over the app's stored data (its settings read from it) and the phone's
    /// photos.
    pub(crate) fn with_media(app_data: app_data::AppData, media: Arc<dyn media::Media>) -> Self {
        let mut icons = HashMap::new();
        for (name, svg) in UI_ICONS {
            if let Some(p) = svg_pixels(svg) {
                icons.insert(format!("ui:{name}"), p);
            }
        }
        let no_storage = !cfg!(test) && app_data.dir().is_none();
        let mut s = Self {
            settings: app_data.settings(),
            ai: crate::ai_masks::AiMasks::new(app_data.dir()),
            bakes: crate::bakes::Bakes::new(),
            sources: crate::tool_sources::ToolSources::new(app_data.dir()),
            gpu_loss: Default::default(),
            ai_bench: crate::ai_bench::Bench::new(app_data.dir()),
            lib: library_ui::LibraryUi::new(app_data.dir(), media),
            engine: None,
            startup: Latest::default(),
            scene_pending: None,
            opened: Latest::default(),
            rendered: Latest::default(),
            deferred_interactive: false,
            live_edit: None,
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
            stage_target: StageTarget::default(),
            safe_bottom: Cell::new(0.0),
            stage_room: Cell::new(None),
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
            preview: GpuImage::new(),
            preview_rev: 0,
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
            view_geometry: RefCell::default(),
            tile_worker: tiles::TileWorker::default(),
            frame_px: (0, 0),
            base_frame_px: (0, 0),
            edit_rev: 0,
            fit_preview_rev: 0,
            fit_requested: (0, 0),
            fit_heal_rev: None,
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
            last_tool: None,
            panel_scroll: std::rc::Rc::new(Cell::new(PanelScroll::default())),
            slider_thumb_tap: None,
            slider_press_at: 0.0,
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
            geometry_drag: None,
            last_preview_render: None,
            last_tile_render: None,
            cached_tool_ctx: RefCell::new(None),
            vignette_source: RefCell::new(None),
            lens_warp_available: RefCell::new(None),
            prefix_sig_cache: RefCell::new(None),
            shown_crop_view: None,
            crop_framed: None,
            crop_settle: None,
            crop_draft: None,
            crop_draft_orphan: None,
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
            layout: Layout::Phone,
            expanded: HashSet::new(),
            photo_histogram: RefCell::new(None),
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

    pub(crate) fn clear_drags(&mut self) {
        self.wheel_drag = None;
        self.curve_drag = None;
        self.canvas_drag = None;
        self.crop_draft = None;
        self.crop_draft_orphan = None;
        self.guided_open = None;
        self.guide_armed = false;
        self.guide_selected = None;
        self.guide_flash_until = 0.0;
        self.guide_drag = None;
        self.guide_photo_drag = None;
        self.drag_moved.clear();
        self.axis_lock.clear();
        self.panel_fling.stop();
        self.slider_thumb_tap = None;
        self.matrix_last_tap = None;
        self.photo_adjust.clear();
    }

    /// Changes the open tool, ending any drag whose handler would otherwise write the
    /// previously open instance. Its tool is the last used ([`State::last_tool`]).
    pub(crate) fn set_selected(&mut self, id: Option<InstanceId>) {
        if self.selected != id {
            self.clear_drags();
        }
        self.selected = id;
        if let Some(inst) = id.and_then(|id| self.find_instance(id)) {
            self.last_tool = Some(inst.tool.clone());
        }
    }

    /// Replaces the pending tool, ending drags when the instance changes. Its tool is the
    /// last used ([`State::last_tool`]).
    pub(crate) fn set_pending(&mut self, inst: Option<Instance>) {
        if self.pending.as_ref().map(|p| p.id) != inst.as_ref().map(|p| p.id) {
            self.clear_drags();
        }
        if let Some(inst) = &inst {
            self.last_tool = Some(inst.tool.clone());
        }
        self.pending = inst;
    }

    /// Moves the pending instance into the stack without ending a drag that is already
    /// writing it: promotion keeps the same id, so the handlers stay valid.
    pub(crate) fn promote_pending(&mut self, id: InstanceId) {
        self.pending = None;
        self.selected = Some(id);
        if let Some(entry) = self.curve_histograms.remove(&(id, true)) {
            self.curve_histograms.insert((id, false), entry);
        }
    }

    /// Lets the open tool's panel show: no other panel is open over or under it.
    pub(crate) fn close_other_panels(&mut self) {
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

    pub(crate) fn clear_pending(&mut self) {
        if let Some(inst) = self.pending.take() {
            self.wheel_selection.retain(|(id, _), _| *id != inst.id);
            self.curve_selection.retain(|(id, _), _| *id != inst.id);
            self.band_selection.retain(|(id, _), _| *id != inst.id);
            self.curve_histograms.remove(&(inst.id, true));
            self.tabs.remove(&inst.id);
            self.clear_drags();
        }
    }

    pub(crate) fn reset_view_state(&mut self) {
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
        self.fit_requested = (0, 0);
        self.fit_heal_rev = None;
        self.stage_target = StageTarget::default();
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
        self.geometry_drag = None;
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

    /// Applies an edit to the record, as an undo step (or part of its gesture's), and
    /// re-renders the preview.
    pub(crate) fn edit(&mut self, quality: Quality, f: impl FnOnce(&mut EditRecord)) {
        // Any edit supersedes a matrix tap still waiting to open its value dialog.
        self.matrix_last_tap = None;
        if let Some(rec) = &mut self.rec {
            self.history.before_edit(rec);
            // A Final edit that changes nothing (a gesture's release on its last value)
            // keeps `edit_rev`: what that revision has in flight or on screen stays current.
            let before = (quality == Quality::Final).then(|| rec.clone());
            if quality != Quality::Interactive {
                self.live_edit = None;
            }
            f(rec);
            self.history.after_edit(rec, quality, self.engine.as_deref());
            if before.as_ref() != Some(rec) {
                self.edit_rev += 1;
            }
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

    /// An export of a closed photo is still rendering: an open now could free its pixels,
    /// so the Library waits.
    pub(crate) fn finishing_export(&self) -> bool {
        self.rec.is_none() && self.export_source.is_some()
    }
}
