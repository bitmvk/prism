//! Prism for Android (phone-first). Open a photo (camera raw, JPEG, PNG, TIFF) through the
//! system picker, stack the built-in tools, and export a JPEG.
//!
//! Layout: open (top left), export and the stack (top right), the photo, then a bar of tool
//! icons and the selected tool's controls. Tapping a tool icon adds it (or selects it when
//! it's already in the stack); the stack button lists the stack for reordering, toggling and
//! removing. Controls are generated from each tool's parameter schema, so tools added later as
//! packages get controls without app changes. Rendering runs on worker threads
//! (`rune::Latest`) through the Prism core on its own wgpu device; the preview shows exactly
//! the sRGB pixels the export encodes.

use prism_core::edit::{EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::io::{EditStore, IoError, MemorySource};
use prism_core::params::{ParamKind, ParamValue, Unit};
use prism_core::tool::{Icon, InputKind, ToolDef, ToolId, ToolKind, ToolOutput};
use prism_core::util::hash_bytes;
use prism_core::{DeviceLimits, Engine, GpuContext, Registry};
use rune::tok::{self, type_};
use rune::{
    App, AppSpec, Cx, El, FileDialogOptions, FileHandle, Latest, Pixels, ScrollSpec, SurfaceFit,
    Tx, Waker, col, el, row, text,
};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, Slider, Switch};
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// Long edge of the on-screen preview, in pixels.
const PREVIEW_LONG_EDGE: f32 = 1600.0;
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
];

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
            exported: Latest::default(),
            saved: Latest::default(),
            rec: None,
            name: String::new(),
            preview: Pixels::new(),
            has_preview: false,
            status: "Starting GPU…".into(),
            selected: None,
            show_stack: false,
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
    fn render(&mut self) {
        let (Some(eng), Some(rec)) = (self.engine.clone(), self.rec.clone()) else {
            return;
        };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (lock, gens) = (self.render_lock.clone(), self.generation.clone());
        self.status = "Rendering…".into();
        self.rendered.request((), move |_| {
            guard(
                move || {
                    // Stale while queued: a newer render or photo open superseded this one.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation));
                    }
                    // One GPU render at a time; a panic under the lock must not poison it.
                    let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                    // Stale after waiting behind another render: skip the GPU work.
                    if gens.load(Ordering::SeqCst) != generation {
                        return Ok(PreviewOut::skip(generation));
                    }
                    render_preview(&eng, &rec, generation)
                },
                |e| e,
            )
        });
    }

    /// Applies an edit to the record and re-renders the preview.
    fn edit(&mut self, f: impl FnOnce(&mut EditRecord)) {
        if let Some(rec) = &mut self.rec {
            f(rec);
            self.render();
        }
    }

    /// Opens `handle` as the next photo on a worker thread, releasing the previous one.
    /// Concurrent opens are latest-wins: the worker of a superseded open bails before
    /// touching the engine (see `open_photo`), so it can never wipe the newer photo's
    /// source out from under it.
    fn open(&mut self, handle: FileHandle) {
        let Some(eng) = self.engine.clone() else { return };
        // Both bumps happen on the UI thread, the moment the picker answered: every
        // in-flight preview is stale from now on (its source is about to be freed), and
        // this open owns the generation the worker must still see to be allowed to
        // touch the engine.
        self.generation.fetch_add(1, Ordering::SeqCst);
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
        let (lock, name, epoch) = (self.render_lock.clone(), self.name.clone(), self.engine_epoch);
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
                self.has_preview = false;
                self.render();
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
        self.exported.cancel();
        self.open_gen.fetch_add(1, Ordering::SeqCst);
        self.engine_epoch += 1;
        self.engine = None;
        self.rec = None;
        self.name.clear();
        self.selected = None;
        self.show_stack = false;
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

fn make_engine() -> Result<Arc<Engine>, String> {
    let gpu = GpuContext::headless().map_err(|e| e.to_string())?;
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins)
        .map_err(|e| e.to_string())?;
    let eng = Engine::new(gpu, reg);
    eng.set_max_tile(MAX_TILE.min(eng.max_tile()));
    // Memory budgets: the cache and upload LRUs cap GPU memory, the megapixel limit
    // caps decodes. Phones get tighter budgets than the desktop development runner.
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
    /// Full-resolution output size (for the status bar).
    full: (u32, u32),
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

impl PreviewOut {
    /// Answer of a job that found itself stale; `poll` drops it by generation.
    fn skip(generation: u64) -> Self {
        Self {
            generation,
            full: (0, 0),
            w: 0,
            h: 0,
            rgba: Vec::new(),
        }
    }
}

/// Renders the preview off the UI thread. The worker only computes pixels; they are
/// applied to the preview on the UI thread in `poll`, after the freshness check.
fn render_preview(eng: &Engine, rec: &EditRecord, generation: u64) -> Result<PreviewOut, String> {
    let full = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let scale = (PREVIEW_LONG_EDGE / full.long_edge().max(1) as f32).min(1.0);
    let (out, _) = eng
        .render_pixels(rec, RenderRequest::full(scale))
        .map_err(|e| e.to_string())?;
    let rgba: Vec<u8> = out
        .data
        .iter()
        .flatten()
        .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
        .collect();
    Ok(PreviewOut {
        generation,
        full: (full.w, full.h),
        w: out.size.w,
        h: out.size.h,
        rgba,
    })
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
    let bytes: Arc<[u8]> = Arc::from(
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
    Ok(Opened { rec, name, open_gen })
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
    s.exported.set_waker(waker.clone());
    s.saved.set_waker(waker);
    s.startup.request((), |_| guard(make_engine, |e| e));
}

fn poll(s: &mut State, _clock: f64, tx: &mut Tx) -> bool {
    let mut changed = false;
    if let Some(r) = s.startup.take() {
        changed = true;
        match r {
            Ok(eng) => {
                s.set_engine(eng);
                if !s.status.starts_with("GPU reset") {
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
                // computed before the latest open (or a newer request) is stale.
                if p.generation == s.generation.load(Ordering::SeqCst) && s.rec.is_some() {
                    s.preview.set(p.w, p.h, p.rgba);
                    s.has_preview = true;
                    if !s.rendered.is_pending() {
                        s.status = format!("{} · {}×{}", s.name, p.full.0, p.full.1);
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

/// Selects the topmost instance of `tool`, or adds one where its placement suggests.
fn tap_tool(s: &mut State, tool: &ToolId) {
    s.show_stack = false;
    if let Some(rec) = &s.rec
        && let Some(id) = rec.stack.iter().rev().find_map(|e| match e {
            StackEntry::Tool(i) if &i.tool == tool => Some(i.id),
            _ => None,
        })
    {
        s.selected = Some(id);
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
    s.edit(|rec| {
        let idx = eng.insert_index(rec, tool);
        let inst = rec.instance(&def);
        new_id = Some(inst.id);
        rec.stack.insert(idx, StackEntry::Tool(inst));
    });
    s.selected = new_id;
}

fn move_entry(s: &mut State, id: InstanceId, delta: isize) {
    s.edit(|rec| {
        if let Some(i) = rec.stack.iter().position(|e| e.id() == id) {
            let j = i as isize + delta;
            if j >= 0 && (j as usize) < rec.stack.len() {
                rec.stack.swap(i, j as usize);
            }
        }
    });
}

fn toggle_entry(s: &mut State, id: InstanceId) {
    s.edit(|rec| {
        if let Some(i) = rec.find_mut(id) {
            i.enabled = !i.enabled;
        }
    });
}

fn remove_entry(s: &mut State, id: InstanceId) {
    if s.selected == Some(id) {
        s.selected = None;
    }
    s.edit(|rec| rec.stack.retain(|e| e.id() != id));
}

fn reset_entry(s: &mut State, id: InstanceId) {
    let Some(eng) = s.engine.clone() else { return };
    s.edit(|rec| {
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

fn set_param(s: &mut State, id: InstanceId, path: &[Seg], x: f32) {
    let [Seg::Key(key), rest @ ..] = path else {
        return;
    };
    s.edit(|rec| {
        if let Some(inst) = rec.find_mut(id)
            && let Some(v) = inst.params.0.get_mut(key)
        {
            set_at(v, rest, x);
        }
    });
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
    frame: [f32; 2],
    width: f32,
}

impl Ctl<'_> {
    fn key(&self, path: &[Seg]) -> String {
        let p: Vec<String> = path
            .iter()
            .map(|s| match s {
                Seg::Key(k) => k.clone(),
                Seg::Index(i) | Seg::Comp(i) => i.to_string(),
            })
            .collect();
        format!("p{}-{}", self.id.0, p.join("."))
    }

    fn slider(
        &self,
        label: &str,
        value: f32,
        range: (f32, f32),
        step: f32,
        unit: Unit,
        path: Vec<Seg>,
    ) -> El {
        let id = self.id;
        let (lo, hi) = if range.1 > range.0 {
            range
        } else {
            (range.0, range.0 + 1.0)
        };
        let mut sl = Slider::new(self.key(&path), value.clamp(lo, hi))
            .range(lo..=hi)
            .label(label)
            .value_text(unit_text(value, unit))
            .width(self.width)
            .on_change(move |s: &mut State, v: f32, _done: bool| set_param(s, id, &path, v));
        if step > 0.0 {
            sl = sl.step(step);
        }
        let t = tok::theme(true);
        col()
            .w_full()
            .gap(2.0)
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(text(label.to_string()).font(type_::LABEL).color(t.text))
                    .child(
                        text(unit_text(value, unit))
                            .font(type_::LABEL)
                            .color(t.text_secondary),
                    ),
            )
            .child(sl.hide_label().build(self.k))
    }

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

    fn value(&self, label: &str, kind: &ParamKind, v: &ParamValue, path: Vec<Seg>) -> El {
        use ParamKind as K;
        use ParamValue as V;
        let t = tok::theme(true);
        let sub = |c: usize| {
            let mut p = path.clone();
            p.push(Seg::Comp(c));
            p
        };
        match (kind, v) {
            (K::Float { min, max, unit, .. }, V::Float(x)) => {
                self.slider(label, *x, (*min, *max), 0.0, *unit, path)
            }
            (K::Angle { .. }, V::Float(x)) => {
                self.slider(label, *x, (-45.0, 45.0), 0.0, Unit::Degrees, path)
            }
            (K::Int { min, max, .. }, V::Int(x)) => self.slider(
                label,
                *x as f32,
                (*min as f32, *max as f32),
                1.0,
                Unit::None,
                path,
            ),
            (K::Bool { .. }, V::Bool(b)) => {
                let id = self.id;
                Switch::new(*b)
                    .label(label)
                    .on_toggle(move |s: &mut State| {
                        let next = if current_bool(s, id, &path) { 0.0 } else { 1.0 };
                        set_param(s, id, &path, next);
                    })
                    .build(self.k)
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
                            .on_press(move |s: &mut State| set_param(s, id, &p, n as f32))
                            .build(self.k),
                    );
                }
                self.group(label, vec![r])
            }
            (K::Range { .. }, V::Range(r)) => self.group(
                label,
                vec![
                    self.slider("Low", r.lo, (0.0, 1.0), 0.0, Unit::None, sub(0)),
                    self.slider("High", r.hi, (0.0, 1.0), 0.0, Unit::None, sub(1)),
                    self.slider("Feather", r.feather, (0.0, 0.5), 0.0, Unit::None, sub(2)),
                ],
            ),
            (K::Wheel { .. }, V::Wheel(w)) => self.group(
                label,
                vec![
                    self.slider("Hue", w.hue, (0.0, 360.0), 0.0, Unit::Degrees, sub(0)),
                    self.slider("Saturation", w.sat, (0.0, 1.0), 0.0, Unit::None, sub(1)),
                    self.slider("Luminance", w.lum, (-1.0, 1.0), 0.0, Unit::None, sub(2)),
                ],
            ),
            (K::Color { .. }, V::Color(c)) => self.group(
                label,
                ["Red", "Green", "Blue"]
                    .iter()
                    .enumerate()
                    .map(|(i, n)| self.slider(n, c[i], (0.0, 1.0), 0.0, Unit::None, sub(i)))
                    .collect(),
            ),
            (K::Point { .. }, V::Point(p)) => self.group(
                label,
                vec![
                    self.slider("X", p.x, (0.0, self.frame[0]), 0.0, Unit::None, sub(0)),
                    self.slider("Y", p.y, (0.0, self.frame[1]), 0.0, Unit::None, sub(1)),
                ],
            ),
            (K::Rect { .. }, V::Rect(r)) => {
                let (fw, fh) = (self.frame[0], self.frame[1]);
                self.group(
                    label,
                    vec![
                        self.slider("Left", r.min.x.min(fw), (0.0, fw), 0.0, Unit::None, sub(0)),
                        self.slider("Top", r.min.y.min(fh), (0.0, fh), 0.0, Unit::None, sub(1)),
                        self.slider("Right", r.max.x.min(fw), (0.0, fw), 0.0, Unit::None, sub(2)),
                        self.slider(
                            "Bottom",
                            r.max.y.min(fh),
                            (0.0, fh),
                            0.0,
                            Unit::None,
                            sub(3),
                        ),
                    ],
                )
            }
            (K::Matrix3 { .. }, V::Matrix3(m)) => self.group(
                label,
                (0..9)
                    .map(|i| {
                        let name = format!(
                            "{} from {}",
                            ["Red", "Green", "Blue"][i / 3],
                            ["red", "green", "blue"][i % 3]
                        );
                        self.slider(
                            &name,
                            m.0[i / 3][i % 3] as f32,
                            (-2.0, 2.0),
                            0.0,
                            Unit::None,
                            sub(i),
                        )
                    })
                    .collect(),
            ),
            (K::Struct { fields }, V::Struct(map)) => self.group(
                label,
                fields
                    .iter()
                    .filter_map(|f| {
                        let fv = map.get(&f.key)?;
                        let mut p = path.clone();
                        p.push(Seg::Key(f.key.clone()));
                        Some(self.value(&f.label, &f.kind, fv, p))
                    })
                    .collect(),
            ),
            (K::List { item, .. }, V::List(items)) => {
                let names = list_item_names(label, items.len());
                self.group(
                    label,
                    items
                        .iter()
                        .enumerate()
                        .map(|(i, iv)| {
                            let mut p = path.clone();
                            p.push(Seg::Index(i));
                            self.value(&names[i], item, iv, p)
                        })
                        .collect(),
                )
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
        K::Curve { .. } | K::Gradient { .. } | K::Path | K::Strokes | K::Lut3d | K::Blob => false,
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

/// Every offered tool as an icon; tools in the stack are marked, the selected one highlighted.
fn tool_bar(s: &State, eng: &Engine, rec: &EditRecord) -> El {
    let t = tok::theme(true);
    let selected_tool = s
        .selected
        .and_then(|id| rec.find(id))
        .map(|i| i.tool.clone());
    let mut bar = row().key("tools").gap(10.0).px(12.0).py(8.0);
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
            b = b.border(2.0, tok::accent(0, true));
        }
        bar = bar.child(b);
    }
    let _ = t;
    bar.scroll_x()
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
) -> El {
    let t = tok::theme(true);
    let Some(inst) = rec.find(id) else {
        return col();
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return col();
    };
    let frame = eng
        .tool_ctx(rec, id)
        .map(|c| [c.frame.width(), c.frame.height()])
        .unwrap_or([1.0, 1.0]);
    let ctl = Ctl {
        k,
        id,
        frame,
        width,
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
        );
    let mut c = col().w_full().gap(14.0).child(header);
    for spec in &def.params {
        let v = inst
            .params
            .value(&spec.key)
            .cloned()
            .unwrap_or_else(|| spec.kind.default_value());
        c = c.child(ctl.value(
            &spec.label,
            &spec.kind,
            &v,
            vec![Seg::Key(spec.key.clone())],
        ));
    }
    c
}

fn raw_panel(eng: &Engine, rec: &EditRecord, k: &Kit) -> Option<El> {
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
                    s.edit(|rec| {
                        let _ = eng.set_demosaic(rec, &id);
                    });
                })
                .build(k),
        );
    }
    Some(
        col()
            .w_full()
            .gap(8.0)
            .child(
                text(format!(
                    "Raw · {}×{} sensor pattern · demosaic",
                    cfa.width, cfa.height
                ))
                .font(type_::SECTION)
                .color(t.text_secondary),
            )
            .child(r),
    )
}

fn panel(s: &State, k: &Kit, width: f32) -> El {
    let t = tok::theme(true);
    let (Some(eng), Some(rec)) = (&s.engine, &s.rec) else {
        let msg = if s.engine.is_some() {
            "Tap the folder icon to open a photo. Camera raw files work too."
        } else {
            "Getting the GPU ready…"
        };
        return col()
            .w_full()
            .child(text(msg).font(type_::BODY).color(t.text_secondary).wrap());
    };
    if s.show_stack {
        return stack_panel(s, eng, rec);
    }
    if let Some(id) = s.selected
        && rec.find(id).is_some()
    {
        return tool_panel(s, eng, rec, id, k, width);
    }
    let mut c = col().w_full().gap(12.0);
    if let Some(p) = raw_panel(eng, rec, k) {
        c = c.child(p);
    }
    c.child(text("Tap a tool icon to add or edit it. The stack button (top right) reorders, hides and removes tools.").font(type_::BODY).color(t.text_secondary).wrap())
}

fn view(s: &State, cx: &mut Cx<State>) -> El {
    let t = tok::theme(true);
    let k = Kit::neutral(true);
    let [top, right, bottom, left] = cx.safe_area();
    // Sliders fill the panel (its content width from the last layout; 330 before the first).
    let width = rune::memo::layout_size("panel")
        .map(|s| s[0] - 24.0)
        .unwrap_or(330.0)
        .max(200.0);
    let preview = if s.has_preview {
        el().key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .pixels_fit(&s.preview, SurfaceFit::Fit)
    } else {
        let msg = if s.rec.is_some() {
            "Rendering…"
        } else {
            "No photo yet"
        };
        col()
            .key("preview")
            .w_full()
            .grow(1.0)
            .min_h(0.0)
            .center()
            .child(text(msg).font(type_::BODY).color(t.text_secondary))
    };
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
    body.child(
        col()
            .key("panel")
            .w_full()
            .h(340.0)
            .padding(12.0)
            .fill(t.card)
            .child(panel(s, &k, width))
            .scroll(ScrollSpec::default()),
    )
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
    let p = render_preview(&eng, s.rec.as_ref().unwrap(), 0).expect("render");
    s.preview.set(p.w, p.h, p.rgba);
    s.has_preview = true;
    s.status = format!("{} · {}×{}", s.name, p.full.0, p.full.1);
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

#[cfg(test)]
mod tests;
