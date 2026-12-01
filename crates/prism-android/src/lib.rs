//! Prism for Android (phone-first). Open a photo (camera raw, JPEG, PNG, TIFF) through the
//! system picker, stack the built-in tools, and export a JPEG.
//!
//! Layout: open (top left), export and the stack (top right), the photo, then a bar of tool
//! icons and, only while a tool, the RAW settings or the stack is open, that panel. Tapping a
//! tool icon adds it, selects it, or closes it when it already owns the panel; the stack button
//! lists the stack for reordering, toggling and removing. Controls are generated from each
//! tool's parameter schema, so tools added later as packages get controls without app changes.
//! Rendering runs on worker threads
//! (`rune::Latest`) through the Prism core on its own wgpu device; the preview shows exactly
//! the sRGB pixels the export encodes.

use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::{RenderRequest, RenderedPixels};
use prism_core::io::{EditStore, IoError, MemorySource};
use prism_core::params::{ParamKind, ParamValue, Unit};
use prism_core::tool::{Icon, InputKind, ToolDef, ToolId, ToolKind, ToolOutput};
use prism_core::util::hash_bytes;
use prism_core::{DeviceLimits, Engine, GpuContext, Instance, Registry};
use rune::tok::{self, type_};
use rune::{
    App, AppSpec, Cx, El, FileDialogOptions, FileHandle, Latest, Pixels, ScrollSpec, SurfaceFit,
    Tx, Waker, col, el, row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Switch};
use std::any::Any;
use std::collections::HashMap;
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

/// UI icons (Lucide, ISC license; see assets/ui/LICENSE.md).
const UI_ICONS: &[(&str, &str)] = &[
    ("open", include_str!("../assets/ui/folder-open.svg")),
    ("export", include_str!("../assets/ui/download.svg")),
    ("stack", include_str!("../assets/ui/layers.svg")),
    ("up", include_str!("../assets/ui/chevron-up.svg")),
    ("down", include_str!("../assets/ui/chevron-down.svg")),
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
    status: String,
    selected: Option<InstanceId>,
    show_stack: bool,
    /// The RAW settings panel (demosaic choice) is open. It is its own panel entry, so it
    /// never appears merely because no tool is selected.
    raw_open: bool,
    /// The curve point added by the most recent tap, keyed by widget: a double-tap on it
    /// resets the curve instead of removing the point the first tap just added.
    curve_tap: Option<(String, [f32; 2])>,
    /// Which wheel a multi-wheel group shows, per tool instance and group path (the path's
    /// dotted form; empty for a tool's top-level params). Missing entries mean the first wheel.
    wheel_selection: HashMap<(InstanceId, String), usize>,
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
            status: "Starting GPU…".into(),
            selected: None,
            show_stack: false,
            raw_open: false,
            curve_tap: None,
            wheel_selection: HashMap::new(),
            pending_jpeg: None,
            generation: Arc::new(AtomicU64::new(0)),
            open_gen: Arc::new(AtomicU64::new(0)),
            engine_epoch: 0,
            render_lock: Arc::new(Mutex::new(())),
            icons,
        }
    }

    /// Re-renders the preview for the current record on a worker thread. Pixels are
    /// applied to `preview` in `poll`, only when the answer is still the newest.
    fn render(&mut self, quality: Quality) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.clone()) else {
            return;
        };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        // A new request supersedes any gesture-end fallback. `poll` starts one only when
        // an interactive frame has actually landed and nothing newer is in flight, so a
        // continuous drag never pays for a full render; the release renders Final itself.
        self.settle.cancel();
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
                    render_preview(&eng, &rec, generation, quality)
                },
                |e| e,
            )
        });
    }

    /// Applies an edit to the record and re-renders the preview.
    fn edit(&mut self, quality: Quality, f: impl FnOnce(&mut EditRecord)) {
        if let Some(rec) = &mut self.rec {
            f(rec);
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
                self.selected = None;
                self.show_stack = false;
                self.raw_open = false;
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
                    self.selected = None;
                    self.show_stack = false;
                    self.raw_open = false;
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
        self.selected = None;
        self.show_stack = false;
        self.raw_open = false;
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
            w: 0,
            h: 0,
            rgba: Vec::new(),
        }
    }
}

/// Renders the preview off the UI thread. The worker only computes pixels; they are
/// applied to the preview on the UI thread in `poll`, after the freshness check.
///
/// Both qualities ask for the proxy at the final preview density, so an interactive frame
/// reuses the expensive develop and only runs the base and the stack at a smaller size.
/// The engine caps the proxy's size, so a deep crop gets a coarser one, or none.
fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    generation: u64,
    quality: Quality,
) -> Result<PreviewOut, String> {
    // The frame at scale 1 sets the preview density. The status line reports source sizes
    // instead: a crop or a rotate changes the frame, never the source.
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let source = eng.source_size(rec).map_err(|e| e.to_string())?;
    let orig = eng.source_original_size(rec).map_err(|e| e.to_string())?;
    let proxy_scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    let scale = match quality {
        Quality::Final => proxy_scale,
        Quality::Interactive => (INTERACTIVE_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0),
    };
    // Read back at the output bit depth so there is no CPU float→u8 pass.
    let (size, out, _) = eng
        .render_pixels_native(rec, RenderRequest::full(scale).develop_at(proxy_scale))
        .map_err(|e| e.to_string())?;
    let rgba: Vec<u8> = match out {
        RenderedPixels::Rgba8(bytes) => bytes,
        // The app's records always use the default U8 output target, so the other arms
        // are unreachable here; Rune's `Pixels` is RGBA8, so they'd need a CPU conversion.
        _ => return Err("preview: non-8-bit output".into()),
    };
    Ok(PreviewOut {
        generation,
        quality,
        original: (orig.w, orig.h),
        editing: (source != orig).then_some((source.w, source.h)),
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
                    s.preview.set(p.w, p.h, p.rgba);
                    s.has_preview = true;
                    // Only the full frame concludes the status line; an interactive frame
                    // still has its final render coming.
                    if !s.rendered.is_pending() && p.quality == Quality::Final {
                        s.status = photo_status(&s.name, p.original, p.editing);
                    }
                    // A control with no end flag (the colour picker) must not stay coarse:
                    // once its interactive frame is on screen and no newer render is in
                    // flight, a short pause renders the final frame.
                    if p.quality == Quality::Interactive && !s.rendered.is_pending() {
                        s.settle.request(p.generation, |g| g);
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
    changed
}

// ── edits ───────────────────────────────────────────────────────────

/// Selects the topmost instance of `tool`, adds one when the tool is not in the stack yet, or
/// deselects it when it already owns the open panel.
fn tap_tool(s: &mut State, tool: &ToolId) {
    if let Some(rec) = &s.rec
        && let Some(id) = rec.stack.iter().rev().find_map(|e| match e {
            StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
            _ => None,
        })
    {
        if s.selected == Some(id) {
            // The same icon again closes the panel (and the stack or RAW view, if it had
            // taken the panel over).
            s.selected = None;
            s.show_stack = false;
            s.raw_open = false;
            return;
        }
        s.selected = Some(id);
        s.show_stack = false;
        s.raw_open = false;
        return;
    }
    add_tool(s, tool);
}

fn add_tool(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let mut new_id = None;
    s.edit(Quality::Final, |rec| {
        let idx = eng.insert_index(rec, tool);
        let inst = rec.instance(&def);
        new_id = Some(inst.id);
        rec.stack.insert(idx, StackEntry::Tool(inst));
    });
    s.selected = new_id;
    s.show_stack = false;
    s.raw_open = false;
}

fn move_entry(s: &mut State, id: InstanceId, delta: isize) {
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.stack.iter().position(|e| e.id() == id) {
            let j = i as isize + delta;
            if j >= 0 && (j as usize) < rec.stack.len() {
                rec.stack.swap(i, j as usize);
            }
        }
    });
}

fn toggle_entry(s: &mut State, id: InstanceId) {
    s.edit(Quality::Final, |rec| {
        if let Some(i) = rec.find_mut(id) {
            i.enabled = !i.enabled;
        }
    });
}

fn remove_entry(s: &mut State, id: InstanceId) {
    if s.selected == Some(id) {
        s.selected = None;
    }
    s.wheel_selection.retain(|(instance, _), _| *instance != id);
    s.edit(Quality::Final, |rec| rec.stack.retain(|e| e.id() != id));
}

fn reset_entry(s: &mut State, id: InstanceId) {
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

fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32, quality: Quality) {
    let [Seg::Key(key), rest @ ..] = path else {
        return;
    };
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id)
            && let Some(v) = inst.params.0.get_mut(key)
        {
            set_at(v, rest, x);
        }
    });
}

/// Replaces the value at `path` (a whole Wheel, Curve, Point…) in one edit, so a drag
/// re-renders once rather than once per component.
fn set_param_value(s: &mut State, id: InstanceId, path: &[Seg], new: ParamValue, quality: Quality) {
    let [Seg::Key(key), rest @ ..] = path else {
        return;
    };
    s.edit(quality, |rec| {
        if let Some(inst) = rec.find_mut(id)
            && let Some(v) = inst.params.0.get_mut(key)
        {
            set_value_at(v, rest, new);
        }
    });
}

/// Writes `new` over the value at `path` inside `v`.
fn set_value_at(v: &mut ParamValue, path: &[Seg], new: ParamValue) {
    match path {
        [] => *v = new,
        [Seg::Key(k), rest @ ..] => {
            if let ParamValue::Struct(map) = v
                && let Some(child) = map.get_mut(k)
            {
                set_value_at(child, rest, new);
            }
        }
        [Seg::Index(i), rest @ ..] => {
            if let ParamValue::List(items) = v
                && let Some(child) = items.get_mut(*i)
            {
                set_value_at(child, rest, new);
            }
        }
        _ => {}
    }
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
    s.rec
        .as_ref()?
        .find(id)?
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
    s.rec
        .as_ref()
        .and_then(|r| r.find(id))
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

    /// The controls of every parameter of one tool instance, as its panel shows them.
    fn tool_params(&self, def: &ToolDef, inst: &Instance) -> Vec<El> {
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
        let wheels: Vec<widgets::WheelEntry> = items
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
        let mut out = Vec::new();
        if wheels.len() >= 2 {
            out.push(widgets::wheel_group(
                self.k, self.state, self.id, parent, &wheels, self.width, self.scale,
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
                self.k,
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
                self.k,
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
                self.k,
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
            (K::Bool { .. }, V::Bool(b)) => Switch::new(*b)
                .label(label)
                .on_toggle(move |s: &mut State| {
                    let next = if current_bool(s, id, &path) { 0.0 } else { 1.0 };
                    set_param(s, id, &path, next, Quality::Final);
                })
                .build(self.k),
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
                widgets::range(self.k, id, &path, label, *r, *default, self.width)
            }
            (K::Wheel { default }, V::Wheel(w)) => widgets::wheel(
                self.k, id, &path, label, *w, *default, self.width, self.scale,
            ),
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

/// Every offered tool as an icon; the selected one is filled, tools already in the stack carry
/// a small accent dot. (A border here used to read as a focus ring, so it is a dot now.)
fn tool_bar(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let selected_tool = s
        .selected
        .and_then(|id| rec.find(id))
        .map(|i| i.tool.clone());
    let mut bar = row().key("tools").gap(10.0).px(12.0).py(8.0);
    // RAW settings sit first: they belong to the photo, not to a stack position, and the
    // bar scrolls many tools past the first screen.
    if rec.raw.is_some() {
        let active = s.raw_open && !s.show_stack && s.selected.is_none();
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
                el().key("in-stack")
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
    let open = s.raw_open && !s.show_stack && s.selected.is_none();
    s.raw_open = !open;
    s.selected = None;
    s.show_stack = false;
}

fn stack_panel(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let t = tok::theme(true);
    let mut list = col().w_full().gap(6.0).child(
        row()
            .w_full()
            .center_y()
            .child(
                text("Stack · runs top to bottom")
                    .font(type_::SECTION)
                    .color(t.text_secondary)
                    .grow(1.0),
            )
            .child(
                icon_button(s, "stack-close".into(), "ui:close", "Close stack", false)
                    .on_press(|s: &mut State| s.show_stack = false),
            ),
    );
    if rec.stack.is_empty() {
        return list.child(
            text("No tools yet. Tap a tool icon below.")
                .font(type_::BODY)
                .color(t.text_secondary),
        );
    }
    let n = rec.stack.len();
    for (idx, e) in rec.stack.iter().enumerate() {
        let StackEntry::Tool(inst) = e else { continue };
        let id = inst.id;
        let name = eng
            .registry()
            .tool(&inst.tool)
            .map(|d| d.name.clone())
            .unwrap_or_else(|| inst.tool.0.clone());
        let small = |key: &str, ic: &str, label: &str| {
            el().key(format!("{key}-{}", id.0))
                .size(36.0, 36.0)
                .radius(18.0)
                .center()
                .role("button")
                .label(label.to_string())
                .child(icon(s, ic, 20.0))
        };
        let mut r = row()
            .key(format!("entry-{}", id.0))
            .w_full()
            .h(48.0)
            .px(8.0)
            .gap(6.0)
            .center_y()
            .radius(10.0)
            .fill(if s.selected == Some(id) {
                t.control_off
            } else {
                t.bg
            })
            .child(icon(s, &inst.tool.0, 22.0))
            .child(
                text(name)
                    .font(type_::BODY)
                    .color(if inst.enabled {
                        t.text
                    } else {
                        t.text_secondary
                    })
                    .grow(1.0)
                    .on_press(move |s: &mut State| {
                        s.selected = Some(id);
                        s.show_stack = false;
                        s.raw_open = false;
                    }),
            );
        if idx > 0 {
            r = r.child(
                small("up", "ui:up", "Move earlier")
                    .on_press(move |s: &mut State| move_entry(s, id, -1)),
            );
        }
        if idx + 1 < n {
            r = r.child(
                small("down", "ui:down", "Move later")
                    .on_press(move |s: &mut State| move_entry(s, id, 1)),
            );
        }
        r = r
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
        list = list.child(r);
    }
    list
}

fn tool_panel(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let Some(inst) = rec.find(id) else {
        return col();
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return col();
    };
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
            .on_press(move |s: &mut State| toggle_entry(s, id)),
        )
        .child(
            icon_button(s, "panel-close".into(), "ui:close", "Close panel", false)
                .on_press(|s: &mut State| s.selected = None),
        );
    let mut c = col().w_full().gap(14.0).child(header);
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
        PanelView::Tool(id) => tool_panel(s, eng, rec, id, k, width, scale),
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

/// Height of the bottom panel in points. A tool with a wheel group needs room for the selector,
/// one large wheel, its readout and luminance slider; other tools keep the usual panel.
fn panel_height(s: &State, view: PanelView) -> f32 {
    let tall = match view {
        PanelView::Tool(id) => s
            .rec
            .as_ref()
            .and_then(|rec| rec.find(id))
            .and_then(|inst| s.engine.as_ref()?.registry().tool(&inst.tool))
            .is_some_and(|def| {
                wheel_group(&def.params.iter().map(|p| &p.kind).collect::<Vec<_>>())
            }),
        _ => false,
    };
    if tall { 420.0 } else { 340.0 }
}

/// Which panel the bottom area shows. Precedence: stack, then the selected tool, then RAW.
/// The stack and a tool are independent (closing the stack returns to the tool); selecting a
/// tool or RAW clears the other.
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

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    // Physical pixels per point: baked widgets (the wheel disc) need it to stay sharp.
    let scale = cx.env().scale.max(0.5);
    let [top, right, bottom, left] = cx.safe_area();
    // Sliders fill the panel (its content width from the last layout; 330 before the first).
    let width = rune::memo::layout_size("panel")
        .map(|s| s[0] - 24.0)
        .unwrap_or(330.0)
        .max(200.0);
    let pv = panel_view(s);
    let mut preview = if s.has_preview {
        el().key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pixels_fit(&s.preview, SurfaceFit::Fit)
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
    // On-canvas handles for the selected tool's Point/Rect params.
    if s.has_preview
        && let PanelView::Tool(id) = pv
        && let (Some(eng), Some(rec)) = (&s.engine, &s.rec)
        && let Some(inst) = rec.find(id)
        && let Some(def) = eng.registry().tool(&inst.tool)
        && let Ok(ctx) = eng.tool_ctx(rec, id)
    {
        let aspect = s
            .preview
            .with_rgba(|w, h, _| w as f32 / h.max(1) as f32)
            .unwrap_or(1.0);
        if let Some(overlay) = widgets::on_canvas(id, rec, def, ctx.frame, aspect) {
            preview = preview.child(overlay);
        }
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
/// adds exposure and vignette, and selects the exposure tool.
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
    add_tool(s, &ToolId::new("builtin.vignette"));
    add_tool(s, &ToolId::new("builtin.exposure"));
    if let (Some(rec), Some(id)) = (&mut s.rec, s.selected)
        && let Some(i) = rec.find_mut(id)
    {
        i.params.set("exposure", 0.8f32);
    }
    // Synchronous preview for the snap; generation 0 is current because nothing else ran.
    let p = render_preview(&eng, s.rec.as_ref().unwrap(), 0, Quality::Final).expect("render");
    s.preview.set(p.w, p.h, p.rgba);
    s.has_preview = true;
    s.status = photo_status(&s.name, p.original, p.editing);
    if std::env::var("PRISM_SNAP_STACK").is_ok() {
        s.show_stack = true;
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
