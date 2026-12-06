//! The editor's API for shells: what a desktop shell needs to lay the editor out its own way
//! (the phone layout is [`crate::app`]'s own view). Everything else in the crate is private.
//!
//! - Setup: [`crate::app`] for a [`Shell`] type (its media, [`platform`], and starting
//!   [`Layout`]); [`set_layout`] switches the layout live.
//! - Panel builders, each a [`Panel`]: [`tool_panel`], [`geometry_panel`], [`stack_panel`],
//!   [`raw_panel`], [`mask_layers_panel`], [`mask_layer_panel`], [`mask_feather_panel`],
//!   [`export_panel`].
//! - Read accessors: [`record`], [`open_instance`], [`instance_name`], [`in_mask_mode`],
//!   [`selected_mask`], [`can_undo`], [`can_redo`], [`history`], [`photo_histogram`].
//! - Actions: [`open_photo`], [`undo`], [`redo`], [`select_tool`], [`select_instance`],
//!   [`close_panel`], [`enter_masks`], [`leave_masks`], [`open_export_panel`], [`export`].
//! - A generic set of expanded sections, by the shell's keys: [`expanded`], [`set_expanded`],
//!   [`toggle_expanded`].
//!
//! Functions taking a [`Tx`] run inside Rune handlers (`on_press_tx`, `on_drag`, …).

use crate::history::Dir;
use crate::{PanelParts, SessionStore, State, masks};
use prism_core::edit::{EditRecord, Instance, InstanceId};
use prism_core::tool::ToolId;
use rune::{El, FileHandle, Tx};
use rune_kit::Kit;
use std::sync::Arc;

pub use crate::{Layout, Shell, app};

/// What a shell implements to give the editor its platform ([`Shell::media`]): the
/// [`Media`](platform::Media) trait and the types its calls take and return, and this
/// computer's media source ([`platform::host_media`]).
pub mod platform {
    pub use crate::export::{ExportLocation, i420, unique_name};
    pub use crate::media::host as host_media;
    pub use crate::media::{
        Access, Exists, Media, MediaItem, MediaKind, Thumb, media_store_id, parse_media_store,
        sort_newest_first,
    };
    pub use prism_core::ExportImage;
}

/// Switches the layout ([`Layout`]), e.g. when a window crosses a size. What only the phone's
/// touch layout starts it also ends, so a switch drops it: hidden controls show again, and a
/// panel swipe, a photo drag adjusting a tool, a pending tap toggle and slider axis locks are
/// let go (a drag's edits so far stay).
pub fn set_layout(s: &mut State, layout: Layout) {
    if s.layout == layout {
        return;
    }
    s.layout = layout;
    s.chrome_hidden = false;
    s.pending_chrome_toggle = None;
    s.panel_swipe = None;
    s.axis_lock.clear();
    s.panel_fling.stop();
    s.photo_adjust.clear();
}

/// The layout the editor is in.
pub fn layout(s: &State) -> Layout {
    s.layout
}

// ── panels ──────────────────────────────────────────────────────────

/// A panel's content: a header (title and header buttons) to pin at the top, the rows to
/// scroll under it, and a footer to pin under them. A panel without a header scrolls whole.
pub struct Panel {
    pub header: Option<El>,
    pub body: El,
    pub footer: Option<El>,
}

impl From<PanelParts> for Panel {
    fn from(p: PanelParts) -> Self {
        Self {
            header: p.header,
            body: p.body,
            footer: p.footer,
        }
    }
}

/// The panel of tool instance `id` (its controls, `width` points wide, at `scale` physical
/// pixels per point); a pending instance's too. `None` without a photo.
pub fn tool_panel(s: &State, id: InstanceId, width: f32, scale: f32) -> Option<Panel> {
    let eng = s.engine.as_ref()?;
    s.rec.as_ref()?;
    Some(crate::tool_panel(s, eng, id, &Kit::neutral(true), width, scale).into())
}

/// The crop and geometry panel: the open Geometry instance's panel (Crop & Rotate, Guided
/// and the rest); `None` while Geometry isn't the open tool ([`select_tool`] with
/// [`GEOMETRY`] opens it).
pub fn geometry_panel(s: &State, width: f32, scale: f32) -> Option<Panel> {
    let id = open_instance(s)?;
    (s.find_instance(id)?.tool.0 == GEOMETRY).then_some(())?;
    tool_panel(s, id, width, scale)
}

/// The geometry tool's id (crop, rotation, perspective and guides).
pub const GEOMETRY: &str = "builtin.geometry";

/// The stack panel: the open place's entries, to reorder, toggle and delete.
pub fn stack_panel(s: &State) -> Option<Panel> {
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    Some(crate::stack_panel(s, eng, rec).into())
}

/// The RAW panel: demosaic, lens corrections and vignetting; `None` for a non-raw photo.
pub fn raw_panel(s: &State) -> Option<Panel> {
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    crate::raw_panel(s, eng, rec).map(Panel::from)
}

/// Mask `mask`'s Layers panel: Hide / Show, Invert, Feather and its layer list.
pub fn mask_layers_panel(s: &State, mask: InstanceId) -> Panel {
    masks::layers_panel(s, mask).into()
}

/// The panel of mask layer `layer`.
pub fn mask_layer_panel(s: &State, layer: InstanceId, width: f32, scale: f32) -> Panel {
    masks::layer_panel(s, layer, &Kit::neutral(true), width, scale).into()
}

/// Mask `mask`'s feather panel.
pub fn mask_feather_panel(s: &State, mask: InstanceId, width: f32, scale: f32) -> Panel {
    masks::feather_panel(s, mask, &Kit::neutral(true), width, scale).into()
}

/// The export panel (a modal card and its scrim) while it is open ([`open_export_panel`]),
/// kept clear of `avoid` (`[top, bottom]` insets).
pub fn export_panel(s: &State, avoid: [f32; 2]) -> Option<[El; 2]> {
    crate::export_ui::panel(s, avoid)
}

// ── reading ─────────────────────────────────────────────────────────

/// The open photo's edit record.
pub fn record(s: &State) -> Option<&EditRecord> {
    s.rec.as_ref()
}

/// The instance whose panel is open (a pending one, not in the stack yet, included).
pub fn open_instance(s: &State) -> Option<InstanceId> {
    s.pending.as_ref().map(|p| p.id).or(s.selected)
}

/// Instance `id` (stack tools, mask adjustments and mask layer sources; a pending one too).
pub fn instance(s: &State, id: InstanceId) -> Option<&Instance> {
    s.find_instance(id)
}

/// Instance `id`'s name as the editor shows it (the user's, else the tool's with a number).
pub fn instance_name(s: &State, id: InstanceId) -> Option<String> {
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    Some(crate::instance_name(eng, rec, s.find_instance(id)?))
}

/// Mask mode is open.
pub fn in_mask_mode(s: &State) -> bool {
    s.masks.open()
}

/// The mask selected in Mask mode.
pub fn selected_mask(s: &State) -> Option<InstanceId> {
    s.masks.open_mask()
}

/// There is a step to undo.
pub fn can_undo(s: &State) -> bool {
    crate::history::can_step(s, Dir::Undo)
}

/// There is a step to redo.
pub fn can_redo(s: &State) -> bool {
    crate::history::can_step(s, Dir::Redo)
}

/// The undo history's step names, for a History list ("Exposure", "Add Tone", "Move to
/// Mask 1"): `done` oldest first, then `undone`, the next redo first.
pub struct History {
    pub done: Vec<String>,
    pub undone: Vec<String>,
}

/// The names of the undo history's steps.
pub fn history(s: &State) -> History {
    let (done, undone) = crate::history::labels(s);
    History { done, undone }
}

/// A histogram of the photo as shown (the fit preview, sRGB, sampled at most
/// [`crate::HISTOGRAM_LONG_EDGE`] pixels along its long edge): 256 bins per channel and for
/// luma (Rec. 709 weights).
#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub red: [u32; 256],
    pub green: [u32; 256],
    pub blue: [u32; 256],
    pub luma: [u32; 256],
}

/// The photo's histogram, from the preview it shows; computed once per preview. The
/// preview lives on the GPU, so the first ask for a new preview reads it back and waits for
/// the GPU, including renders already queued on it. `None` before a preview.
pub fn photo_histogram(s: &State) -> Option<Arc<Histogram>> {
    if !s.has_preview {
        return None;
    }
    if let Some((rev, h)) = &*s.photo_histogram.borrow()
        && *rev == s.preview_rev
    {
        return Some(h.clone());
    }
    let h = Arc::new(s.preview.with_rgba(histogram_of)?);
    *s.photo_histogram.borrow_mut() = Some((s.preview_rev, h.clone()));
    Some(h)
}

/// The histogram of `w × h` RGBA8 pixels (alpha ignored), sampled on a grid of at most
/// [`crate::HISTOGRAM_LONG_EDGE`] pixels along the long edge.
pub(crate) fn histogram_of(w: u32, h: u32, rgba: &[u8]) -> Histogram {
    let mut hist = Histogram {
        red: [0; 256],
        green: [0; 256],
        blue: [0; 256],
        luma: [0; 256],
    };
    let step = (w.max(h) as f32 / crate::HISTOGRAM_LONG_EDGE)
        .ceil()
        .max(1.0) as usize;
    let px = rgba.as_chunks::<4>().0;
    let samples = (0..h as usize).step_by(step).flat_map(|y| {
        (0..w as usize)
            .step_by(step)
            .map(move |x| y * w as usize + x)
    });
    for &[r, g, b, _] in samples.filter_map(|i| px.get(i)) {
        hist.red[r as usize] += 1;
        hist.green[g as usize] += 1;
        hist.blue[b as usize] += 1;
        let y = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
        hist.luma[(y.round() as usize).min(255)] += 1;
    }
    hist
}

// ── actions ─────────────────────────────────────────────────────────

/// Opens `handle` in the editor outside the library: its edits live for the session.
pub fn open_photo(s: &mut State, handle: FileHandle) {
    s.open_with(handle, Arc::new(SessionStore), None);
}

/// Undoes one step (a gesture under way is cancelled first).
pub fn undo(s: &mut State, tx: &mut Tx) {
    crate::history::step(s, Dir::Undo, tx);
}

/// Redoes one step.
pub fn redo(s: &mut State, tx: &mut Tx) {
    crate::history::step(s, Dir::Redo, tx);
}

/// Opens tool `tool` in the place being edited (the stack, or the selected mask's
/// adjustments): its topmost instance there, else a pending one that joins the stack on its
/// first change.
pub fn select_tool(s: &mut State, tool: &ToolId) {
    crate::open_tool(s, tool);
}

/// Opens instance `id`'s panel (a mask layer's source opens that layer).
pub fn select_instance(s: &mut State, id: InstanceId) {
    crate::switch_instance(s, id);
}

/// Closes the open panel, whichever it is.
pub fn close_panel(s: &mut State) {
    crate::close_open_panel(s);
}

/// Enters Mask mode, with `mask` selected.
pub fn enter_masks(s: &mut State, mask: Option<InstanceId>) {
    masks::enter(s, mask);
}

/// Leaves Mask mode; false when it wasn't open.
pub fn leave_masks(s: &mut State) -> bool {
    masks::leave(s)
}

/// Opens the export panel ([`export_panel`]) on the saved export settings.
pub fn open_export_panel(s: &mut State) {
    s.open_export_panel();
}

/// Exports the open photo with the saved export settings, under its own name; a toast tells
/// where it went.
pub fn export(s: &mut State) {
    if s.rec.is_none() || s.export_running() {
        return;
    }
    let stem = crate::export::stem(&s.name).to_string();
    s.export(s.settings.export_choice(), &stem);
}

// ── expanded sections ───────────────────────────────────────────────

/// Section `key` (the shell's own key) is expanded.
pub fn expanded(s: &State, key: &str) -> bool {
    s.expanded.contains(key)
}

/// Expands or collapses section `key`.
pub fn set_expanded(s: &mut State, key: &str, open: bool) {
    if open {
        s.expanded.insert(key.to_string());
    } else {
        s.expanded.remove(key);
    }
}

/// Toggles section `key`; returns whether it is expanded now.
pub fn toggle_expanded(s: &mut State, key: &str) -> bool {
    let open = !expanded(s, key);
    set_expanded(s, key, open);
    open
}
