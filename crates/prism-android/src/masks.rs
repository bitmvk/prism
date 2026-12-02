//! The mask view: its own screen over the same photo, opened from the tool row or a mask's row
//! in the stack. A top bar (back, name, undo, invert, overlay, more), the photo with the mask
//! in red over it, a panel and a bottom row choosing what the panel shows: the masks, the open
//! mask's layers with the selected layer's settings, or its adjustments.
//!
//! The open layer takes the photo's one-finger input: a brush paints, a gradient's handles are
//! dragged, and a range layer picks what is tapped; two fingers always zoom and pan. Positions
//! go through [`Mapping`] so they hold under crop, rotation and zoom. The photo, panel and
//! row widgets are the editor's; what the editor had open is put back on leaving.

use crate::{
    Ctl, HEADER_H, INTERACTIVE_LONG_EDGE, PANEL_H, PANEL_HEADER_H, PHOTO_TOUCH_SLOP,
    PREVIEW_LONG_EDGE, PanelView, Quality, SECTION_H, STACK_ROW_GAP, STACK_ROW_H, Seg,
    StageLayout, State, TOOL_CELL_W, ToastKind, ZoomView, entry_button, entry_name, entry_row,
    guard, header_button, icon, modal_layers, panel_button, panel_view, pill_button,
    reorder_handle, reorder_row, segment_button, segmented_control, set_param_value, tool_cell,
    value_entry, widgets,
};
use prism_core::color::{BitDepth, OutputTarget};
use prism_core::edit::{Combine, EditRecord, InstanceId, Mask, MaskLayer, MaskStack, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::params::{ParamKind, ParamPath, ParamValue, RangeVal, Stroke, Unit};
use prism_core::tool::{Ctx, DragFn, PointerKind, StrokeEvent, StrokeFn, ToolDef, ToolId, ToolKind};
use prism_core::{Engine, Instance, Params};
use rune::tok::{self, TextStyle, type_};
use rune::{
    Color, Drag, El, HasPopup, Key, KeyEvent, Latest, Live, Phase, Pixels, ScrollSpec, Shape,
    Transition, Tx, Waker, col, el, row, text, text_input,
};
use rune_kit::Kit;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The layer types a mask offers, in menu order.
const LAYER_TOOLS: [&str; 5] = [
    "builtin.mask.brush",
    "builtin.mask.linear",
    "builtin.mask.radial",
    "builtin.mask.color",
    "builtin.mask.luminance",
];
const FEATHER_TOOL: &str = "builtin.mask.feather";
/// Panel height of the layers section: one layer's row with the brush's settings below.
const LAYERS_PANEL_H: f32 = 320.0;
/// Opacity of the red overlay where the mask is full.
const OVERLAY_ALPHA: f32 = 0.5;
const OVERLAY_RGB: [u8; 3] = [235, 40, 40];
/// Undo steps kept per visit.
const UNDO_LIMIT: usize = 50;
/// What the strokes in the undo steps may take; older steps are dropped.
const UNDO_BYTES: usize = 32 << 20;
/// Screen points a finger moves before its stroke gets another point.
const STROKE_POINT_GAP: f32 = 1.0;
/// A second finger landing this soon (seconds) after the first drops the stroke it began.
const STROKE_CANCEL_SECS: f64 = 0.3;
/// Travel (points) before a stroke shows, so that the first finger of a pinch paints nothing.
const STROKE_SLOP: f32 = 4.0;
/// Side of the square the eyedropper averages, in preview pixels.
const PICK_PX: f32 = 3.0;

/// The mask view's state, inside [`State`].
pub(crate) struct Masks {
    view: Option<View>,
    overlay_req: Latest<Result<OverlayOut, String>>,
    pick_req: Latest<Result<PickOut, String>>,
    /// Raised whenever answers still in flight stop being wanted: another photo, mask or layer,
    /// an undo, or leaving.
    epoch: Arc<AtomicU64>,
    /// The overlay image; [`View::shown`] says what it holds.
    overlay_px: Pixels,
    /// Where the brush circle is, moved without rebuilding the view.
    cursor: Live<[f32; 2]>,
}

impl Default for Masks {
    fn default() -> Self {
        Self {
            view: None,
            overlay_req: Latest::default(),
            pick_req: Latest::default(),
            epoch: Arc::new(AtomicU64::new(0)),
            overlay_px: Pixels::new(),
            cursor: Live::new([0.0, 0.0]),
        }
    }
}

/// What the panel shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Section {
    Masks,
    Layers,
    Adjust,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    AddMask,
    AddLayer(Combine),
    AddTool,
    More,
    Rename,
}

/// What the editor had open, put back on leaving.
struct Editor {
    selected: Option<InstanceId>,
    pending: Option<Instance>,
    show_stack: bool,
    raw_open: bool,
    zoom: f32,
    pan: [f32; 2],
}

/// The open mask view.
struct View {
    mask: Option<InstanceId>,
    /// The selected layer's source instance.
    layer: Option<InstanceId>,
    section: Option<Section>,
    overlay: bool,
    menu: Option<Menu>,
    name_text: rune::TextEdit,
    /// Stacks before each action of this visit, oldest first. Nothing here changes anything
    /// else in the record.
    undo: Vec<Vec<StackEntry>>,
    /// An edit gesture is running: its edits share the undo step already taken.
    in_gesture: bool,
    stroke: Option<LiveStroke>,
    handle: Option<HandleDrag>,
    /// A tap that picks at this point of the layer's frame, unless a second tap makes it a
    /// double tap first.
    pick: Option<PendingPick>,
    /// A gradient just added: a drag on the photo places it.
    place: Option<InstanceId>,
    /// What `overlay_px` holds, what is being rendered, and what could not be.
    shown: Option<OverlayKey>,
    requested: Option<OverlayKey>,
    failed: Option<OverlayKey>,
    /// Counts mask edits that skip the photo render (see [`edit_live`]).
    live_rev: u64,
    editor: Editor,
}

#[derive(Clone, Copy)]
struct PendingPick {
    layer: InstanceId,
    pos: Pt,
    tapped: f64,
}

/// Everything an overlay image depends on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverlayKey {
    epoch: u64,
    mask: InstanceId,
    edit_rev: u64,
    live_rev: u64,
    long_edge: u32,
}

struct OverlayOut {
    key: OverlayKey,
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// The color the mask sees at a tapped point (working-space linear).
struct PickOut {
    epoch: u64,
    layer: InstanceId,
    rgb: [f32; 3],
}

/// A brush stroke being painted: the tool's stroke callback runs on `scratch`, which holds only
/// this stroke, and [`flush_stroke`] copies it into the record at most once per render.
struct LiveStroke {
    layer: InstanceId,
    map: Mapping,
    callback: StrokeFn,
    ctx: Ctx,
    scratch: Params,
    /// Strokes the layer had before.
    base: usize,
    began: f64,
    /// The finger left [`STROKE_SLOP`]: the stroke may show.
    moved: bool,
    dirty: bool,
    /// Where the last point was, in stage points.
    last: [f32; 2],
}

/// A gradient handle being dragged, or a new gradient being placed (`id` is `None`).
struct HandleDrag {
    layer: InstanceId,
    id: Option<String>,
    map: Mapping,
    callback: DragFn,
    ctx: Ctx,
    start: Params,
    /// Screen position of the handle, or of the press when placing.
    at: [f32; 2],
    img: [f32; 4],
    moved: bool,
}

impl Masks {
    pub(crate) fn is_open(&self) -> bool {
        self.view.is_some()
    }

    /// The mask open in the view.
    pub(crate) fn open_mask(&self) -> Option<InstanceId> {
        self.view.as_ref()?.mask
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.overlay_req.set_waker(waker.clone());
        self.pick_req.set_waker(waker);
    }

    /// Leaves the view without putting the editor's panel back (the photo is going away).
    pub(crate) fn reset(&mut self) {
        self.view = None;
        self.drop_answers();
    }

    /// Makes every answer in flight stale.
    fn drop_answers(&mut self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.overlay_req.cancel();
        self.pick_req.cancel();
        if let Some(v) = &mut self.view {
            v.shown = None;
            v.requested = None;
            v.failed = None;
            v.pick = None;
        }
    }

    /// Takes an undo step before the first edit of a gesture (a run of Interactive edits and the
    /// Final one that ends it), or before any edit outside one.
    pub(crate) fn before_edit(&mut self, rec: &EditRecord, quality: Quality) {
        let Some(v) = &mut self.view else { return };
        if !v.in_gesture {
            v.undo.push(rec.stack.clone());
            let mut bytes: usize = v.undo.iter().map(|u| stroke_bytes(u)).sum();
            while v.undo.len() > UNDO_LIMIT || (bytes > UNDO_BYTES && v.undo.len() > 1) {
                bytes -= stroke_bytes(&v.undo.remove(0));
            }
        }
        v.in_gesture = quality == Quality::Interactive;
    }

    /// Drops the undo step of an edit that changed nothing (a cancelled drag).
    pub(crate) fn after_edit(&mut self, rec: &EditRecord, quality: Quality) {
        if let Some(v) = &mut self.view
            && quality != Quality::Interactive
            && v.undo.last() == Some(&rec.stack)
        {
            v.undo.pop();
        }
    }
}

// ── the record ──────────────────────────────────────────────────────

/// Memory the strokes of `entries` take.
fn stroke_bytes(entries: &[StackEntry]) -> usize {
    let of = |i: &Instance| -> usize {
        i.params
            .0
            .values()
            .map(|v| match v {
                ParamValue::Strokes(s) => s
                    .iter()
                    .map(|s| size_of_val(s) + size_of_val(&*s.points))
                    .sum(),
                _ => 0,
            })
            .sum()
    };
    entries
        .iter()
        .map(|e| match e {
            StackEntry::Tool(i) => of(i),
            StackEntry::Masked(m) => {
                let layers: usize = m.mask.layers.iter().map(|l| of(&l.source)).sum();
                layers + stroke_bytes(&m.entries)
            }
        })
        .sum()
}

fn find_stack(entries: &[StackEntry], id: InstanceId) -> Option<&MaskStack> {
    entries.iter().find_map(|e| match e {
        StackEntry::Masked(m) if m.id == id => Some(m),
        StackEntry::Masked(m) => find_stack(&m.entries, id),
        StackEntry::Tool(_) => None,
    })
}

/// The mask layer whose source is instance `id`.
pub(crate) fn layer(rec: &EditRecord, id: InstanceId) -> Option<&MaskLayer> {
    fn walk(entries: &[StackEntry], id: InstanceId) -> Option<&MaskLayer> {
        entries.iter().find_map(|e| match e {
            StackEntry::Masked(m) => m
                .mask
                .layers
                .iter()
                .find(|l| l.source.id == id)
                .or_else(|| walk(&m.entries, id)),
            StackEntry::Tool(_) => None,
        })
    }
    walk(&rec.stack, id)
}

/// The masks of the top-level stack, as the stack panel lists them (last applied first).
fn mask_list(rec: &EditRecord) -> impl Iterator<Item = &MaskStack> {
    rec.stack.iter().rev().filter_map(|e| match e {
        StackEntry::Masked(m) => Some(m),
        StackEntry::Tool(_) => None,
    })
}

fn current(s: &State) -> Option<&MaskStack> {
    find_stack(&s.rec.as_ref()?.stack, s.masks.open_mask()?)
}

/// The selected layer, its tool and the open mask.
fn current_layer(s: &State) -> Option<(&MaskStack, &MaskLayer, &ToolDef)> {
    let m = current(s)?;
    let id = s.masks.view.as_ref()?.layer?;
    let l = m.mask.layers.iter().find(|l| l.source.id == id)?;
    let def = s.engine.as_ref()?.registry().tool(&l.source.tool)?;
    Some((m, l, def))
}

/// The one way the view changes the open mask. The first layer always adds, and so does the
/// first enabled one: anything else would leave the mask empty.
fn edit_mask(s: &mut State, quality: Quality, f: impl FnOnce(&mut MaskStack)) {
    let Some(id) = s.masks.open_mask() else { return };
    s.edit(quality, |rec| {
        if let Some(m) = rec.find_mask_stack_mut(id) {
            f(m);
            first_adds(m);
        }
    });
}

fn first_adds(m: &mut MaskStack) {
    for i in 0..m.mask.layers.len() {
        if always_adds(&m.mask.layers, i) {
            m.mask.layers[i].combine = Combine::Add;
        }
    }
}

/// Layer `i` comes first, or is the first that is enabled.
fn always_adds(layers: &[MaskLayer], i: usize) -> bool {
    i == 0 || layers.iter().position(|l| l.source.enabled) == Some(i)
}

fn edit_layer(s: &mut State, id: InstanceId, quality: Quality, f: impl FnOnce(&mut MaskLayer)) {
    edit_mask(s, quality, |m| {
        if let Some(l) = m.mask.layers.iter_mut().find(|l| l.source.id == id) {
            f(l);
        }
    });
}

/// Sets the strength of the layer whose source is `id`.
pub(crate) fn set_density(s: &mut State, id: InstanceId, x: f32, quality: Quality) {
    if x.is_finite() {
        edit_layer(s, id, quality, |l| l.density = x.clamp(0.0, 1.0));
    }
}

/// `base` followed by the first number that no mask is named with.
fn mask_name(rec: &EditRecord, base: &str) -> String {
    (1..)
        .map(|n| format!("{base} {n}"))
        .find(|name| mask_list(rec).all(|m| m.name != *name))
        .unwrap_or_default()
}

fn new_layer(rec: &mut EditRecord, def: &ToolDef, combine: Combine) -> MaskLayer {
    MaskLayer {
        source: rec.instance(def),
        combine,
        density: 1.0,
        invert: false,
    }
}

/// Adds a mask with one layer of `tool` and opens it. Masks go where Middle tools do, below late
/// ones such as Geometry.
fn add_mask(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let idx = eng.insert_index(rec, tool);
        let layer = new_layer(rec, &def, Combine::Add);
        let name = mask_name(rec, "Mask");
        let mask = Mask {
            layers: vec![layer],
            ..Mask::default()
        };
        let m = rec.mask_stack(&name, mask);
        added = Some(m.id);
        rec.stack.insert(idx, StackEntry::Masked(m));
    });
    set_mask(s, added);
    set_section(s, Some(Section::Layers));
    note_added_layer(s, &def);
}

fn add_layer(s: &mut State, tool: &ToolId, combine: Combine) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let Some(mask) = s.masks.open_mask() else { return };
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let layer = new_layer(rec, &def, combine);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            added = Some(layer.source.id);
            m.mask.layers.push(layer);
            first_adds(m);
        }
    });
    if let Some(id) = added {
        select_layer(s, id);
        set_section(s, Some(Section::Layers));
        note_added_layer(s, &def);
    }
}

/// A new gradient may be placed by dragging on the photo.
fn note_added_layer(s: &mut State, def: &ToolDef) {
    if let Some(v) = &mut s.masks.view {
        v.place = v.layer.filter(|_| def.callbacks.drag.is_some());
    }
}

fn move_layer(s: &mut State, from: usize, to: usize) {
    edit_mask(s, Quality::Final, |m| {
        if from < m.mask.layers.len() && to < m.mask.layers.len() {
            let l = m.mask.layers.remove(from);
            m.mask.layers.insert(to, l);
        }
    });
}

fn delete_layer(s: &mut State, id: InstanceId) {
    let Some(at) = current(s).and_then(|m| m.mask.layers.iter().position(|l| l.source.id == id))
    else {
        return;
    };
    edit_mask(s, Quality::Final, |m| {
        m.mask.layers.retain(|l| l.source.id != id);
    });
    if s.masks.view.as_ref().is_some_and(|v| v.layer == Some(id)) {
        let next = current(s).and_then(|m| {
            let layers = &m.mask.layers;
            layers.get(at.min(layers.len().saturating_sub(1)))
        });
        match next.map(|l| l.source.id) {
            Some(next) => select_layer(s, next),
            None => set_layer(s, None),
        }
    }
}

/// Adds the whole mask's feather, or takes it off again.
fn toggle_feather(s: &mut State) {
    let Some(eng) = s.engine.clone() else { return };
    let tool = ToolId::new(FEATHER_TOOL);
    let Some(def) = eng.registry().tool(&tool).cloned() else {
        return;
    };
    let Some(mask) = s.masks.open_mask() else { return };
    s.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            let n = m.mask.modifiers.len();
            m.mask.modifiers.retain(|i| i.tool != tool);
            if m.mask.modifiers.len() == n {
                m.mask.modifiers.push(inst);
            }
        }
    });
}

fn delete_mask(s: &mut State, id: InstanceId) {
    let next = s.rec.as_ref().and_then(|rec| {
        let ids: Vec<InstanceId> = mask_list(rec).map(|m| m.id).collect();
        let at = ids.iter().position(|i| *i == id)?;
        ids.get(at + 1).or(ids.get(at.wrapping_sub(1))).copied()
    });
    crate::remove_entry(s, id);
    if s.masks.open_mask() == Some(id) {
        set_mask(s, next);
        set_section(s, Some(Section::Masks));
    }
}

/// Gives `m` and everything in it new ids.
fn fresh_ids(rec: &mut EditRecord, m: &mut MaskStack) {
    m.id = rec.alloc_id();
    for l in &mut m.mask.layers {
        l.source.id = rec.alloc_id();
    }
    for i in &mut m.mask.modifiers {
        i.id = rec.alloc_id();
    }
    for e in &mut m.entries {
        match e {
            StackEntry::Tool(i) => i.id = rec.alloc_id(),
            StackEntry::Masked(m) => fresh_ids(rec, m),
        }
    }
}

/// Copies the open mask right above itself and opens the copy.
fn duplicate_mask(s: &mut State) {
    let Some(id) = s.masks.open_mask() else { return };
    let mut copied = None;
    s.edit(Quality::Final, |rec| {
        let Some(at) = rec.stack.iter().position(|e| e.id() == id) else {
            return;
        };
        let StackEntry::Masked(mut m) = rec.stack[at].clone() else {
            return;
        };
        fresh_ids(rec, &mut m);
        let base = m.name.split(" copy").next().unwrap_or_default();
        m.name = mask_name(rec, &format!("{base} copy"));
        copied = Some(m.id);
        rec.stack.insert(at + 1, StackEntry::Masked(m));
    });
    if copied.is_some() {
        set_mask(s, copied);
    }
}

fn rename_mask(s: &mut State) {
    let Some(v) = &mut s.masks.view else { return };
    let name = v.name_text.text.trim().to_string();
    if name.is_empty() {
        return;
    }
    v.menu = None;
    edit_mask(s, Quality::Final, |m| m.name = name);
}

fn undo(s: &mut State) {
    let Some(v) = &mut s.masks.view else { return };
    v.stroke = None;
    v.handle = None;
    let Some(stack) = v.undo.pop() else { return };
    v.in_gesture = false;
    s.clear_drags();
    let Some(rec) = &mut s.rec else { return };
    rec.stack = stack;
    let (mask, layer, masks) = (
        s.masks.open_mask(),
        s.masks.view.as_ref().and_then(|v| v.layer),
        mask_list(rec).map(|m| m.id).collect::<Vec<_>>(),
    );
    // What was open may be gone; `selected` needs no care, `panel_view` ignores a missing one.
    if mask.is_none_or(|id| !masks.contains(&id)) {
        set_mask(s, masks.first().copied());
        if masks.is_empty() {
            set_section(s, Some(Section::Masks));
        }
    } else {
        let layers = current(s).map_or(&[][..], |m| &m.mask.layers);
        if layer.is_none_or(|id| !layers.iter().any(|l| l.source.id == id)) {
            let first = layers.first().map(|l| l.source.id);
            set_layer(s, first);
        }
        s.masks.drop_answers();
    }
    s.edit_rev += 1;
    s.render(Quality::Final);
}

/// A control without a gesture end went quiet: its edits were one undo step.
pub(crate) fn gesture_settled(s: &mut State) {
    let dragging = !s.drag_moved.is_empty() || s.wheel_drag.is_some() || s.curve_drag.is_some();
    if let Some(v) = &mut s.masks.view
        && !dragging
        && s.canvas_drag.is_none()
        && v.stroke.is_none()
        && v.handle.is_none()
    {
        v.in_gesture = false;
    }
}

// ── opening, leaving, selecting ─────────────────────────────────────

/// Opens the view on `mask`, or on the list of masks.
pub(crate) fn open(s: &mut State, mask: Option<InstanceId>) {
    // The record is about to be replaced.
    if s.open_in_flight {
        return;
    }
    let Some(rec) = &s.rec else { return };
    let first = mask.or_else(|| mask_list(rec).next().map(|m| m.id));
    value_entry::close(s);
    s.instance_menu = false;
    s.stack_drag = None;
    s.end_original_hold();
    s.clear_drags();
    let editor = Editor {
        selected: s.selected.take(),
        pending: s.pending.take(),
        show_stack: std::mem::take(&mut s.show_stack),
        raw_open: std::mem::take(&mut s.raw_open),
        zoom: s.zoom.zoom,
        pan: s.zoom.pan,
    };
    s.masks.view = Some(View {
        mask: None,
        layer: None,
        section: Some(if mask.is_some() {
            Section::Layers
        } else {
            Section::Masks
        }),
        overlay: true,
        menu: None,
        name_text: rune::TextEdit::default(),
        undo: Vec::new(),
        in_gesture: false,
        stroke: None,
        handle: None,
        pick: None,
        place: None,
        shown: None,
        requested: None,
        failed: None,
        live_rev: 0,
        editor,
    });
    set_mask(s, first);
}

/// Back to the editor, with its panel and zoom as they were.
fn close(s: &mut State) {
    end_stroke(s);
    cancel_handle(s);
    value_entry::close(s);
    s.instance_menu = false;
    s.stack_drag = None;
    s.end_original_hold();
    let Some(v) = s.masks.view.take() else { return };
    s.masks.drop_answers();
    s.clear_drags();
    let e = v.editor;
    s.selected = e.selected;
    s.show_stack = e.show_stack;
    s.raw_open = e.raw_open;
    s.pending = e.pending.map(|mut p| {
        // The pending tool only reserved its id; an instance added here may have taken it.
        if let Some(rec) = &s.rec {
            p.id = InstanceId(p.id.0.max(rec.next_id));
        }
        p
    });
    s.zoom_anim = None;
    s.zoom_gesture_active = false;
    if (s.zoom.zoom, s.zoom.pan) != (e.zoom, e.pan) {
        s.zoom.zoom = e.zoom;
        s.zoom.pan = e.pan;
        if s.zoom.is_zoomed() {
            s.schedule_zoom_tiles(Quality::Final);
        } else {
            s.zoom.reset();
            s.finish_unzoom();
        }
    }
}

/// Android's Back (and Escape) leaves the view; an open dialog has already taken the key.
pub(crate) fn on_key(s: &mut State, ev: &KeyEvent, _: &mut Tx) -> bool {
    if ev.key != Key::Escape || !s.masks.is_open() {
        return false;
    }
    close(s);
    true
}

/// Opens mask `id` (or none) on its first layer.
fn set_mask(s: &mut State, id: Option<InstanceId>) {
    end_stroke(s);
    cancel_handle(s);
    s.set_selected(None);
    let Some(v) = &mut s.masks.view else { return };
    v.mask = id;
    s.masks.drop_answers();
    let first = current(s).and_then(|m| m.mask.layers.first().map(|l| l.source.id));
    set_layer(s, first);
}

fn set_layer(s: &mut State, id: Option<InstanceId>) {
    end_stroke(s);
    cancel_handle(s);
    s.masks.pick_req.cancel();
    if let Some(v) = &mut s.masks.view {
        v.layer = id;
        v.pick = None;
        v.place = None;
        v.overlay = true;
    }
}

fn select_layer(s: &mut State, id: InstanceId) {
    s.clear_drags();
    set_layer(s, Some(id));
}

fn set_section(s: &mut State, section: Option<Section>) {
    s.set_selected(None);
    if let Some(v) = &mut s.masks.view {
        v.section = section;
        v.menu = None;
    }
}

/// The bottom row's cells toggle their section, as the editor's tool row does.
fn tap_section(s: &mut State, section: Section) {
    let open = s.masks.view.as_ref().is_some_and(|v| v.section == Some(section));
    set_section(s, (!open).then_some(section));
}

// ── overlay ─────────────────────────────────────────────────────────

/// An adjustment is being dragged: the overlay would hide what it does.
fn adjusting(s: &State) -> bool {
    s.masks
        .view
        .as_ref()
        .is_some_and(|v| v.section == Some(Section::Adjust) && v.in_gesture)
}

fn overlay_on(s: &State) -> bool {
    current(s).is_some()
        && s.masks.view.as_ref().is_some_and(|v| v.overlay)
        && !adjusting(s)
        && !s.holding_original
}

/// The overlay image that belongs on screen now.
fn wanted_overlay(s: &State) -> Option<OverlayKey> {
    if !overlay_on(s) || s.open_in_flight || !s.has_preview {
        return None;
    }
    let v = s.masks.view.as_ref()?;
    Some(OverlayKey {
        epoch: s.masks.epoch.load(Ordering::SeqCst),
        mask: v.mask?,
        edit_rev: s.edit_rev,
        live_rev: v.live_rev,
        long_edge: if v.in_gesture {
            INTERACTIVE_LONG_EDGE as u32
        } else {
            PREVIEW_LONG_EDGE as u32
        },
    })
}

/// Renders the mask as the red overlay of the whole frame.
fn render_overlay(
    eng: &Engine,
    rec: &EditRecord,
    key: OverlayKey,
    binned: bool,
) -> Result<OverlayOut, String> {
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let scale = |long: f32| (long / frame.long_edge().max(1) as f32).min(1.0);
    let mut req =
        RenderRequest::full(scale(key.long_edge as f32)).develop_at(scale(PREVIEW_LONG_EDGE));
    if binned {
        req = req.binned();
    }
    let (size, mask, _) = eng
        .render_mask(rec, key.mask, req)
        .map_err(|e| e.to_string())?;
    let [r, g, b] = OVERLAY_RGB;
    let rgba = mask
        .iter()
        .flat_map(|m| {
            let a = (m.clamp(0.0, 1.0) * OVERLAY_ALPHA * 255.0).round() as u8;
            [r, g, b, a]
        })
        .collect();
    Ok(OverlayOut {
        key,
        w: size.w,
        h: size.h,
        rgba,
    })
}

/// Starts the overlay render that is missing. One at a time: while painting, each answer lands
/// and the next request carries everything painted meanwhile, so a slow render never starves.
fn request_overlay(s: &mut State) {
    let Some(key) = wanted_overlay(s) else { return };
    let (Some(eng), Some(v)) = (s.engine.clone(), &s.masks.view) else {
        return;
    };
    if s.masks.overlay_req.is_pending() || v.shown == Some(key) || v.failed == Some(key) {
        return;
    }
    let Some(rec) = s.rec.clone() else { return };
    let (lock, epochs, open_gens) = (
        s.render_lock.clone(),
        s.masks.epoch.clone(),
        s.open_gen.clone(),
    );
    let open_gen = open_gens.load(Ordering::SeqCst);
    let binned = s.needs_full_proxy;
    if let Some(v) = &mut s.masks.view {
        v.requested = Some(key);
    }
    s.masks.overlay_req.request((), move |_| {
        guard(
            move || {
                let stale = || {
                    epochs.load(Ordering::SeqCst) != key.epoch
                        || open_gens.load(Ordering::SeqCst) != open_gen
                };
                if stale() {
                    return Err("superseded".into());
                }
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if stale() {
                    return Err("superseded".into());
                }
                render_overlay(&eng, &rec, key, binned)
            },
            |e| e,
        )
    });
}

/// Shows `out` unless it is for another photo, mask or undo state.
fn apply_overlay(s: &mut State, out: OverlayOut) -> bool {
    let epoch = s.masks.epoch.load(Ordering::SeqCst);
    let Some(v) = &mut s.masks.view else {
        return false;
    };
    if out.key.epoch != epoch || Some(out.key.mask) != v.mask {
        return false;
    }
    s.masks.overlay_px.set(out.w, out.h, out.rgba);
    v.shown = Some(out.key);
    true
}

/// The view's share of `poll`; true when the view must be rebuilt.
pub(crate) fn poll(s: &mut State) -> bool {
    if !s.masks.is_open() {
        return false;
    }
    let mut changed = false;
    if let Some(r) = s.masks.overlay_req.take() {
        let requested = s.masks.view.as_mut().and_then(|v| v.requested.take());
        match r {
            Ok(out) => changed |= apply_overlay(s, out),
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return true;
            }
            Err(e) => {
                let current = wanted_overlay(s).map(|k| k.epoch);
                if let Some(v) = &mut s.masks.view
                    && requested.is_some_and(|k| Some(k.epoch) == current)
                {
                    v.failed = requested;
                    s.show_toast(format!("Mask overlay failed: {e}"), ToastKind::Error);
                    changed = true;
                }
            }
        }
    }
    if let Some(r) = s.masks.pick_req.take() {
        changed = true;
        match r {
            Ok(out) => apply_pick(s, out),
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return true;
            }
            Err(e) => s.show_toast(format!("Could not pick: {e}"), ToastKind::Error),
        }
    }
    if let Some(v) = &mut s.masks.view
        && let Some(p) = v
            .pick
            .take_if(|p| s.clock - p.tapped > crate::DOUBLE_TAP_WINDOW_SECS)
    {
        request_pick(s, p.layer, p.pos);
    }
    flush_stroke(s);
    request_overlay(s);
    changed
}

// ── positions ───────────────────────────────────────────────────────

/// Maps between the photo on screen and a layer's frame, through the geometry that runs after
/// the mask. It holds a record of only what that takes, so mapping a point on the UI thread
/// stays cheap whatever the stack and its strokes hold; it is valid while the stack's geometry
/// and the mask's place in it stay as they are.
struct Mapping {
    rec: EditRecord,
    layer: InstanceId,
    /// The displayed frame, in Pt.
    frame: Rect,
}

impl Mapping {
    fn new(eng: &Engine, rec: &EditRecord, mask: InstanceId, layer: InstanceId) -> Option<Self> {
        let mut map = EditRecord::new(rec.source.clone());
        map.raw = rec.raw.clone();
        map.stack = rec
            .stack
            .iter()
            .filter_map(|e| match e {
                StackEntry::Tool(i) => eng
                    .registry()
                    .tool(&i.tool)
                    .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_)))
                    .then(|| e.clone()),
                StackEntry::Masked(m) if m.id == mask => {
                    let l = m.mask.layers.iter().find(|l| l.source.id == layer)?;
                    let mut params = Params::default();
                    for (k, v) in &l.source.params.0 {
                        let v = match v {
                            ParamValue::Strokes(_) => ParamValue::Strokes(Vec::new()),
                            v => v.clone(),
                        };
                        params.0.insert(k.clone(), v);
                    }
                    let source = Instance {
                        params,
                        id: layer,
                        tool: l.source.tool.clone(),
                        ..l.source
                    };
                    Some(StackEntry::Masked(MaskStack {
                        id: m.id,
                        name: String::new(),
                        enabled: true,
                        mask: Mask {
                            layers: vec![MaskLayer {
                                source,
                                combine: Combine::Add,
                                density: 1.0,
                                invert: false,
                            }],
                            ..Mask::default()
                        },
                        opacity: 1.0,
                        entries: Vec::new(),
                    }))
                }
                StackEntry::Masked(_) => None,
            })
            .collect();
        let long = eng.source_size(&map).ok()?.long_edge().max(1) as f32;
        let px = eng.render_size(&map, RenderRequest::full(1.0)).ok()?;
        Some(Self {
            rec: map,
            layer,
            frame: Rect::from_size(px.w as f32 / long, px.h as f32 / long),
        })
    }

    /// The position in the layer's frame under a point of the photo shown at `img`.
    fn to_tool(&self, eng: &Engine, at: [f32; 2], img: [f32; 4]) -> Option<Pt> {
        if img[2] <= 0.0 || img[3] <= 0.0 {
            return None;
        }
        let p = Pt::new(
            (at[0] - img[0]) / img[2] * self.frame.width(),
            (at[1] - img[1]) / img[3] * self.frame.height(),
        );
        let p = eng.screen_to_tool(&self.rec, self.layer, p).ok()?;
        (p.x.is_finite() && p.y.is_finite()).then_some(p)
    }

    fn to_screen(&self, p: Pt, img: [f32; 4]) -> [f32; 2] {
        widgets::image_to_local(p, self.frame, img)
    }

    /// The layer's handles in points of a stage showing the photo at `img`.
    fn handles(&self, eng: &Engine, img: [f32; 4]) -> Vec<(String, [f32; 2])> {
        let handles = eng.handles(&self.rec, self.layer).unwrap_or_default();
        handles
            .into_iter()
            .map(|h| (h.id, self.to_screen(h.at, img)))
            .collect()
    }
}

fn layer_mapping(s: &State) -> Option<Mapping> {
    let (m, l, _) = current_layer(s)?;
    Mapping::new(s.engine.as_ref()?, s.rec.as_ref()?, m.id, l.source.id)
}

/// Writes a change of the open mask mid-gesture. With the overlay on it hides the photo's own
/// change, so only the overlay is rendered; the gesture's last edit renders the photo.
fn edit_live(s: &mut State, f: impl FnOnce(&mut EditRecord)) {
    if !overlay_on(s) {
        s.edit(Quality::Interactive, f);
        return;
    }
    if let Some(rec) = &mut s.rec {
        s.masks.before_edit(rec, Quality::Interactive);
        f(rec);
        if let Some(v) = &mut s.masks.view {
            v.live_rev += 1;
        }
    }
}

// ── brush ───────────────────────────────────────────────────────────

/// Radius of the brush on screen: its Size is a share of the photo's long edge as shown at fit,
/// whatever the zoom or crop.
fn brush_radius(params: &Params, stage: [f32; 2], aspect: f32) -> f32 {
    let fit = widgets::image_fit_rect(stage[0], stage[1], aspect);
    params.get::<f32>("size").unwrap_or(0.0) * fit[2].max(fit[3])
}

/// `radius` points around `at` on screen, as a length in the layer's frame.
fn tool_length(map: &Mapping, eng: &Engine, at: [f32; 2], radius: f32, img: [f32; 4]) -> Option<f32> {
    let p = map.to_tool(eng, at, img)?;
    let x = map.to_tool(eng, [at[0] + radius, at[1]], img)?;
    let y = map.to_tool(eng, [at[0], at[1] + radius], img)?;
    Some((p.dist(x) * p.dist(y)).sqrt())
}

/// One finger on the photo with a brush layer open. Rune reports no pressure, so strokes are
/// painted at full pressure.
fn paint(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    let stage = [d.w, d.h];
    let at = [d.x, d.y];
    let radius = current_layer(s)
        .map(|(_, l, _)| brush_radius(&l.source.params, stage, aspect))
        .unwrap_or(0.0);
    s.masks.cursor.set([at[0] - radius, at[1] - radius]);
    match d.phase {
        Phase::Down => {
            s.clear_photo_tap();
            begin_stroke(s, at, stage, aspect, tx.clock().max(s.clock));
        }
        Phase::Move => {
            if d.dx.hypot(d.dy) >= STROKE_SLOP
                && let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut())
            {
                st.moved = true;
            }
            stroke_point(s, prism_core::tool::Phase::Move, at, stage, aspect);
            // `poll` copies the points into the record, at most once per render.
            tx.live_only();
            tx.wake_after(Duration::ZERO);
        }
        Phase::Up => {
            let now = tx.clock().max(s.clock);
            let early = s
                .masks
                .view
                .as_ref()
                .and_then(|v| v.stroke.as_ref())
                .is_some_and(|st| now - st.began < STROKE_CANCEL_SECS);
            if d.cancelled() && early {
                cancel_stroke(s);
            } else {
                stroke_point(s, prism_core::tool::Phase::End, at, stage, aspect);
                end_stroke(s);
            }
        }
    }
}

fn begin_stroke(s: &mut State, at: [f32; 2], stage: [f32; 2], aspect: f32, now: f64) {
    end_stroke(s);
    let Some(eng) = s.engine.clone() else { return };
    let Some(map) = layer_mapping(s) else { return };
    let Some((_, l, def)) = current_layer(s) else {
        return;
    };
    let Some(callback) = def.callbacks.stroke.clone() else {
        return;
    };
    if !l.source.enabled {
        s.show_toast("This layer is turned off", ToastKind::Info);
        return;
    }
    let Ok(ctx) = eng.tool_ctx(&map.rec, map.layer) else {
        return;
    };
    let img = s.zoom.image_rect(stage[0], stage[1], aspect);
    let mut scratch = Params::default();
    let mut base = 0;
    for (k, v) in &l.source.params.0 {
        let v = match v {
            ParamValue::Strokes(strokes) => {
                base = strokes.len();
                ParamValue::Strokes(Vec::new())
            }
            v => v.clone(),
        };
        scratch.0.insert(k.clone(), v);
    }
    // The size is the same on screen at every zoom.
    let radius = brush_radius(&l.source.params, stage, aspect);
    // Only the top of the range limits it: zoomed in, strokes can be finer than the slider.
    if let Some(ParamKind::Float { max, .. }) =
        def.params.iter().find(|p| p.key == "size").map(|p| &p.kind)
        && let Some(r) = tool_length(&map, &eng, at, radius, img)
    {
        scratch.set("size", r.min(*max));
    }
    let layer = map.layer;
    if let Some(v) = &mut s.masks.view {
        v.stroke = Some(LiveStroke {
            layer,
            map,
            callback,
            ctx,
            scratch,
            base,
            began: now,
            moved: false,
            dirty: false,
            last: at,
        });
    }
    stroke_point(s, prism_core::tool::Phase::Begin, at, stage, aspect);
}

fn stroke_point(
    s: &mut State,
    phase: prism_core::tool::Phase,
    at: [f32; 2],
    stage: [f32; 2],
    aspect: f32,
) {
    let img = s.zoom.image_rect(stage[0], stage[1], aspect);
    let Some(eng) = s.engine.clone() else { return };
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut()) else {
        return;
    };
    let gap = (at[0] - st.last[0]).hypot(at[1] - st.last[1]);
    if phase == prism_core::tool::Phase::Move && gap < STROKE_POINT_GAP {
        return;
    }
    st.last = at;
    let Some(at) = st.map.to_tool(&eng, at, img) else {
        return;
    };
    let ev = StrokeEvent {
        phase,
        at,
        pressure: 1.0,
        tilt: None,
        pointer: PointerKind::Touch,
    };
    (st.callback)(&mut st.scratch, &st.ctx, ev);
    st.dirty = true;
}

fn strokes_mut(params: &mut Params) -> Option<&mut Vec<Stroke>> {
    params.0.values_mut().find_map(|v| match v {
        ParamValue::Strokes(s) => Some(s),
        _ => None,
    })
}

/// Replaces the strokes of `layer` after the first `base` with `live`.
fn write_strokes(rec: &mut EditRecord, layer: InstanceId, base: usize, live: &[Stroke]) {
    if let Some(strokes) = rec.find_mut(layer).and_then(|i| strokes_mut(&mut i.params)) {
        strokes.truncate(base);
        strokes.extend_from_slice(live);
    }
}

/// Shows what was painted since the last flush, unless a render of the previous state is still
/// running: painting then just collects points.
fn flush_stroke(s: &mut State) {
    let busy = if overlay_on(s) {
        s.masks.overlay_req.is_pending()
    } else {
        s.rendered.is_pending() || s.tile_worker.is_busy()
    };
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut()) else {
        return;
    };
    if busy || !st.dirty || !st.moved {
        return;
    }
    st.dirty = false;
    let (layer, base) = (st.layer, st.base);
    let live = strokes_mut(&mut st.scratch).cloned().unwrap_or_default();
    edit_live(s, |rec| write_strokes(rec, layer, base, &live));
}

/// Commits the stroke being painted, as one undo step.
fn end_stroke(s: &mut State) {
    let Some(mut st) = s.masks.view.as_mut().and_then(|v| v.stroke.take()) else {
        return;
    };
    let live = strokes_mut(&mut st.scratch).cloned().unwrap_or_default();
    s.edit(Quality::Final, |rec| {
        write_strokes(rec, st.layer, st.base, &live)
    });
}

/// Drops the stroke being painted.
fn cancel_stroke(s: &mut State) {
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.take()) else {
        return;
    };
    if st.moved {
        s.edit(Quality::Final, |rec| {
            write_strokes(rec, st.layer, st.base, &[])
        });
    }
}

// ── gradient handles ────────────────────────────────────────────────

/// The handle under `at`. The feather handle lies on the center at 100 %: the center wins.
fn hit_handle(handles: &[(String, [f32; 2])], at: [f32; 2]) -> Option<usize> {
    let dist = |a: [f32; 2], b: [f32; 2]| (a[0] - b[0]).hypot(a[1] - b[1]);
    let center = handles.iter().position(|(id, _)| id == "center");
    let hit = handles
        .iter()
        .enumerate()
        .map(|(i, (_, p))| (i, dist(*p, at)))
        .filter(|(_, d)| *d <= widgets::HIT_R)
        .min_by(|a, b| a.1.total_cmp(&b.1))?
        .0;
    match center {
        Some(c)
            if handles[hit].0 == "feather"
                && dist(handles[hit].1, handles[c].1) < widgets::HANDLE_R * 2.0 =>
        {
            Some(c)
        }
        _ => Some(hit),
    }
}

/// One finger on the photo with a gradient layer open: drags a handle, places a gradient just
/// added, or else moves the photo.
fn drag_handles(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            if !begin_handle(s, d, aspect) {
                d.data = -1.0;
                crate::handle_photo_drag(s, d, aspect, tx);
                return;
            }
            d.data = 1.0;
            s.clear_photo_tap();
            s.cancel_original_speculation();
        }
        _ if d.data < 0.0 => crate::handle_photo_drag(s, d, aspect, tx),
        Phase::Move => {
            tx.instant();
            move_handle(s, [d.dx, d.dy], Quality::Interactive);
        }
        Phase::Up => {
            if d.cancelled() {
                cancel_handle(s);
                return;
            }
            move_handle(s, [d.dx, d.dy], Quality::Final);
            if let Some(v) = &mut s.masks.view
                && v.handle.take().is_some_and(|h| h.moved)
            {
                v.place = None;
            }
        }
    }
}

fn begin_handle(s: &mut State, d: &Drag, aspect: f32) -> bool {
    let Some(eng) = s.engine.clone() else {
        return false;
    };
    // The handles of a disabled layer are not drawn.
    if current_layer(s).is_none_or(|(_, l, _)| !l.source.enabled) {
        return false;
    }
    let Some(map) = layer_mapping(s) else {
        return false;
    };
    let img = s.zoom.image_rect(d.w, d.h, aspect);
    let handles = map.handles(&eng, img);
    let hit = hit_handle(&handles, [d.x, d.y]);
    let place = s
        .masks
        .view
        .as_ref()
        .is_some_and(|v| v.place == Some(map.layer));
    if hit.is_none() && !place {
        return false;
    }
    let Some((_, l, def)) = current_layer(s) else {
        return false;
    };
    let (Some(callback), Ok(ctx)) = (
        def.callbacks.drag.clone(),
        eng.tool_ctx(&map.rec, map.layer),
    ) else {
        return false;
    };
    let start = l.source.params.clone();
    let (id, at) = match hit.map(|i| handles[i].clone()) {
        Some((id, at)) => (Some(id), at),
        None => (None, [d.x, d.y]),
    };
    let layer = map.layer;
    if let Some(v) = &mut s.masks.view {
        v.handle = Some(HandleDrag {
            layer,
            id,
            map,
            callback,
            ctx,
            start,
            at,
            img,
            moved: false,
        });
    }
    true
}

/// The parameters after dragging by `by` points from the start.
fn dragged_params(h: &HandleDrag, eng: &Engine, by: [f32; 2]) -> Option<Params> {
    let to = h
        .map
        .to_tool(eng, [h.at[0] + by[0], h.at[1] + by[1]], h.img)?;
    let mut p = h.start.clone();
    if let Some(id) = &h.id {
        (h.callback)(&mut p, &h.ctx, id, to);
        return Some(p);
    }
    // Placing: a line from the press to the finger, or a circle around the press.
    let from = h.map.to_tool(eng, h.at, h.img)?;
    let r = from.dist(to);
    for (id, at) in [
        ("start", from),
        ("end", to),
        ("center", from),
        ("width", Pt::new(from.x + r, from.y)),
        ("height", Pt::new(from.x, from.y + r)),
    ] {
        (h.callback)(&mut p, &h.ctx, id, at);
    }
    Some(p)
}

fn move_handle(s: &mut State, by: [f32; 2], quality: Quality) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(h) = s.masks.view.as_mut().and_then(|v| v.handle.as_mut()) else {
        return;
    };
    let slop = if h.id.is_some() { 2.0 } else { PHOTO_TOUCH_SLOP };
    if !h.moved && by[0].hypot(by[1]) < slop {
        return;
    }
    h.moved = true;
    let Some(params) = dragged_params(h, &eng, by) else {
        // Off the map: the release still renders what the drag last set.
        if quality == Quality::Final {
            s.edit(quality, |_| {});
        }
        return;
    };
    let layer = h.layer;
    let write = |rec: &mut EditRecord| {
        // Through the engine's check; a refused value leaves that one as it was.
        for (key, value) in params.0 {
            if rec.find(layer).and_then(|i| i.params.value(&key)) != Some(&value) {
                let _ = eng.set_param(rec, layer, &ParamPath::parse(&key), value);
            }
        }
    };
    if quality == Quality::Interactive {
        edit_live(s, write);
    } else {
        s.edit(quality, write);
    }
}

/// Ends a handle drag, putting back what it moved.
fn cancel_handle(s: &mut State) {
    let Some(h) = s.masks.view.as_mut().and_then(|v| v.handle.take()) else {
        return;
    };
    if h.moved {
        s.edit(Quality::Final, |rec| {
            if let Some(i) = rec.find_mut(h.layer) {
                i.params = h.start;
            }
        });
    }
}

/// Draws a gradient from its mapped handles, so it follows the photo's geometry: the radial's
/// edge and inner (full effect) ellipse, or the linear's ends and the line between them.
fn gradient_shape(handles: &[(String, [f32; 2])], reach: f32) -> Shape {
    let at = |id: &str| handles.iter().find(|(h, _)| h == id).map(|(_, p)| *p);
    let line = |s: Shape, pts: Vec<[f32; 2]>, alpha: f32| {
        s.stroke(pts.clone(), 3.0, Color::BLACK.alpha(0.35 * alpha))
            .stroke(pts, 1.5, Color::WHITE.alpha(alpha))
    };
    let mut s = Shape::new();
    if let (Some(c), Some(w), Some(h)) = (at("center"), at("width"), at("height")) {
        let (u, v) = ([w[0] - c[0], w[1] - c[1]], [h[0] - c[0], h[1] - c[1]]);
        let ellipse = |k: f32| -> Vec<[f32; 2]> {
            (0..=96)
                .map(|i| {
                    let (sin, cos) = (i as f32 / 96.0 * std::f32::consts::TAU).sin_cos();
                    [
                        c[0] + k * (u[0] * cos + v[0] * sin),
                        c[1] + k * (u[1] * cos + v[1] * sin),
                    ]
                })
                .collect()
        };
        s = line(s, ellipse(1.0), 1.0);
        if let Some(f) = at("feather") {
            let k = (f[0] - c[0]).hypot(f[1] - c[1]) / u[0].hypot(u[1]).max(1e-3);
            if k > 0.02 {
                s = line(s, ellipse(k), 0.6);
            }
        }
        if let Some(r) = at("rotation") {
            s = line(s, vec![[c[0] - v[0], c[1] - v[1]], r], 0.8);
        }
    }
    if let (Some(a), Some(b)) = (at("start"), at("end")) {
        s = line(s, vec![a, b], 0.8);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy);
        if len > 1e-3 {
            let n = [-dy / len * reach, dx / len * reach];
            for (p, alpha) in [(a, 1.0), (b, 0.6)] {
                let ends = vec![[p[0] - n[0], p[1] - n[1]], [p[0] + n[0], p[1] + n[1]]];
                s = line(s, ends, alpha);
            }
        }
    }
    // The center is drawn last: at 100 % feather it covers the feather handle it beats.
    for (_, p) in handles.iter().filter(|(id, _)| id != "center") {
        s = widgets::handle_dot(s, *p);
    }
    match at("center") {
        Some(c) => widgets::handle_dot(s, c),
        None => s,
    }
}

// ── eyedropper ──────────────────────────────────────────────────────

/// Whether tapping the photo sets something in a layer of this tool.
fn picks(def: &ToolDef) -> bool {
    def.params.iter().any(|p| {
        matches!(
            p.kind,
            ParamKind::Color { picker: true, .. } | ParamKind::Range { .. }
        )
    })
}

/// One finger on the photo with a range layer open: a single tap picks (once no second tap can
/// make it a zoom), anything else moves the photo.
fn tap_pick(s: &mut State, d: &mut Drag, aspect: f32, tx: &mut Tx) {
    let tap = d.phase == Phase::Up
        && !d.cancelled()
        && d.dx.hypot(d.dy) < PHOTO_TOUCH_SLOP
        && !s.holding_original
        && s.double_tap_drag.is_none();
    if d.phase == Phase::Down
        && let Some(v) = &mut s.masks.view
    {
        v.pick = None;
    }
    let pick = tap
        .then(|| pick_at(s, [d.x, d.y], [d.w, d.h], aspect))
        .flatten();
    crate::handle_photo_drag(s, d, aspect, tx);
    if let Some((layer, pos)) = pick
        && s.zoom_anim.is_none()
        && let Some(v) = &mut s.masks.view
    {
        let tapped = tx.clock().max(s.clock);
        v.pick = Some(PendingPick { layer, pos, tapped });
        tx.wake_after(Duration::from_secs_f64(
            crate::DOUBLE_TAP_WINDOW_SECS + 0.02,
        ));
    }
}

/// The open layer and the point of its frame at `at` (stage points), inside the photo.
fn pick_at(
    s: &State,
    at: [f32; 2],
    stage: [f32; 2],
    aspect: f32,
) -> Option<(InstanceId, Pt)> {
    let img = s.zoom.image_rect(stage[0], stage[1], aspect);
    let inside = (img[0]..=img[0] + img[2]).contains(&at[0])
        && (img[1]..=img[1] + img[3]).contains(&at[1]);
    let map = layer_mapping(s)?;
    let pos = map.to_tool(s.engine.as_ref()?, at, img).filter(|_| inside)?;
    Some((map.layer, pos))
}

/// Reads the pixels the mask sees at `pos` on a worker, from a small render of the stack below
/// the mask at the preview's scale (so it also works for a disabled mask).
fn request_pick(s: &mut State, layer: InstanceId, pos: Pt) {
    let (Some(eng), Some(rec)) = (s.engine.clone(), &s.rec) else {
        return;
    };
    let mask = s.masks.open_mask();
    let mut prefix = rec.clone();
    let below = prefix.stack.iter().position(|e| Some(e.id()) == mask);
    prefix.stack.truncate(below.unwrap_or(0));
    prefix.output = OutputTarget {
        space: prefix.working.as_color_space(),
        bit_depth: BitDepth::F16,
        dither: false,
        peak_nits: None,
    };
    let (lock, epochs) = (s.render_lock.clone(), s.masks.epoch.clone());
    let epoch = epochs.load(Ordering::SeqCst);
    let binned = s.needs_full_proxy;
    s.masks.pick_req.request((), move |_| {
        guard(
            move || {
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if epochs.load(Ordering::SeqCst) != epoch {
                    return Err("superseded".into());
                }
                let rgb = pick_color(&eng, &prefix, pos, binned)?;
                Ok(PickOut { epoch, layer, rgb })
            },
            |e| e,
        )
    });
}

/// The average working-space color of a few preview pixels around `pos` in `rec`'s output.
fn pick_color(eng: &Engine, rec: &EditRecord, pos: Pt, binned: bool) -> Result<[f32; 3], String> {
    let err = |e: prism_core::engine::EngineError| e.to_string();
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(err)?;
    let long = eng.source_size(rec).map_err(err)?.long_edge().max(1) as f32;
    let scale = (PREVIEW_LONG_EDGE / frame.long_edge().max(1) as f32).min(1.0);
    // The sample square, kept inside the frame.
    let side = PICK_PX / (long * scale);
    let corner = |p: f32, len: u32| {
        let max = (len as f32 / long - side).max(0.0);
        (p - side * 0.5).clamp(0.0, max)
    };
    let min = Pt::new(corner(pos.x, frame.w), corner(pos.y, frame.h));
    let mut req = RenderRequest {
        roi: Some(Rect::new(min, Pt::new(min.x + side, min.y + side))),
        ..RenderRequest::full(scale).develop_at(scale)
    };
    if binned {
        req = req.binned();
    }
    let (px, _) = eng.render_pixels(rec, req).map_err(err)?;
    let n = px.data.len().max(1) as f32;
    let mut rgb = [0.0; 3];
    for p in &px.data {
        for c in 0..3 {
            rgb[c] += p[c] / n;
        }
    }
    Ok(rgb)
}

/// Writes a pick: the color of a color range, or the middle of a luminance range.
fn apply_pick(s: &mut State, out: PickOut) {
    if out.epoch != s.masks.epoch.load(Ordering::SeqCst) {
        return;
    }
    let Some((_, l, def)) = current_layer(s).filter(|(_, l, _)| l.source.id == out.layer) else {
        return;
    };
    let Some(rec) = &s.rec else { return };
    let change = def.params.iter().find_map(|p| {
        let value = match (&p.kind, l.source.params.value(&p.key)) {
            (ParamKind::Color { picker: true, .. }, _) => ParamValue::Color(out.rgb),
            (ParamKind::Range { .. }, Some(ParamValue::Range(r))) => {
                let y = rec.working.to_xyz().0[1];
                let luma: f32 = (0..3).map(|c| y[c] as f32 * out.rgb[c]).sum();
                let mid = widgets::encode_srgb_channel(luma.clamp(0.0, 1.0));
                let half = (r.hi - r.lo) * 0.5;
                // Near black or white the range moves over rather than shrinking.
                let lo = (mid - half).min(1.0 - 2.0 * half).max(0.0);
                ParamValue::Range(RangeVal {
                    lo,
                    hi: (lo + 2.0 * half).min(1.0),
                    ..*r
                })
            }
            _ => return None,
        };
        Some((p.key.clone(), value))
    });
    if let Some((key, value)) = change {
        set_param_value(s, out.layer, &[Seg::Key(key)], value, Quality::Final);
    }
}

// ── view ────────────────────────────────────────────────────────────

/// Height of the view's panel while it is open.
pub(crate) fn panel_height(s: &State) -> Option<f32> {
    let v = s.masks.view.as_ref()?;
    Some(match v.section {
        None => 0.0,
        Some(Section::Masks) => PANEL_H,
        Some(Section::Layers) => LAYERS_PANEL_H,
        Some(Section::Adjust) => match panel_view(s) {
            PanelView::Tool(id) => crate::panel_height(s, PanelView::Tool(id)),
            _ => PANEL_H,
        },
    })
}

pub(crate) fn view(s: &State, k: &Kit, lay: &StageLayout, safe: [f32; 4]) -> El {
    let [top, right, bottom, left] = safe;
    let (Some(v), Some(eng), Some(rec)) = (&s.masks.view, &s.engine, &s.rec) else {
        return col();
    };
    let content = v.section.map(|section| match section {
        Section::Masks => mask_panel(s, rec),
        Section::Layers => layers_panel(s, eng, k, lay.scale),
        Section::Adjust => adjust_panel(s, eng, rec, k, lay.scale),
    });
    let mut body = col()
        .key("mask-view")
        .w_full()
        .h_full()
        .pt(top)
        .pr(right)
        .pl(left)
        .fill(tok::theme(true).bg)
        .child(top_bar(s, v))
        .child(crate::photo_stage(s, k, lay, |showing_original| {
            canvas(s, lay, showing_original)
        }))
        .child(crate::panel_shell(s, content))
        .child(section_row(s, v, bottom));
    let layers = [menu(s, eng), crate::instance_menu(s), value_entry::dialog(s)];
    for layer in layers.into_iter().flatten() {
        body = body.children(layer);
    }
    body
}

fn top_bar(s: &State, v: &View) -> El {
    let t = tok::theme(true);
    let m = current(s);
    // A button that does nothing is dimmed and inert.
    let button = |key, ic, label, active, enabled: bool, f: fn(&mut State)| {
        let b = header_button(s, key, ic, label, active);
        let b = match key {
            "mask-invert" | "mask-overlay-toggle" => b.role("switch").checked(active),
            _ => b,
        };
        if enabled {
            b.on_press(f)
        } else {
            b.disabled(true).opacity(0.4)
        }
    };
    let name = m.map_or("Masks", |m| m.name.as_str()).to_string();
    row()
        .key("mask-header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .child(button("mask-back", "ui:back", "Back to the editor", false, true, close))
        .child(
            text(name)
                .key("mask-title")
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .px(4.0)
                .truncate()
                .role("heading"),
        )
        .child(button(
            "mask-undo",
            "ui:undo",
            "Undo",
            false,
            !v.undo.is_empty(),
            undo,
        ))
        .child(button(
            "mask-invert",
            "ui:invert",
            "Invert mask",
            m.is_some_and(|m| m.mask.invert),
            m.is_some(),
            |s| edit_mask(s, Quality::Final, |m| m.mask.invert = !m.mask.invert),
        ))
        .child(button(
            "mask-overlay-toggle",
            "ui:overlay",
            "Mask overlay",
            m.is_some() && v.overlay,
            m.is_some(),
            |s| {
                if let Some(v) = &mut s.masks.view {
                    v.overlay = !v.overlay;
                }
            },
        ))
        .child(
            button("mask-more", "ui:more", "More", false, m.is_some(), |s| {
                set_menu(s, Some(Menu::More))
            })
            .has_popup(HasPopup::Menu),
        )
}

fn set_menu(s: &mut State, menu: Option<Menu>) {
    if let Some(v) = &mut s.masks.view {
        v.menu = menu;
    }
}

fn section_row(s: &State, v: &View, bottom: f32) -> El {
    let cell = |key: &str, ic, label: &str, section, enabled: bool| {
        let c = tool_cell(s, key.into(), ic, label, label, v.section == Some(section))
            .w(TOOL_CELL_W + 20.0);
        if enabled {
            c.on_press(move |s: &mut State| tap_section(s, section))
        } else {
            c.disabled(true).opacity(0.4)
        }
    };
    let has_mask = current(s).is_some();
    let cells = row()
        .w_full()
        .h(crate::TOOL_ROW_H)
        .center_y()
        .justify_center()
        .gap(16.0)
        .child(cell("section-masks", "ui:mask", "Masks", Section::Masks, true))
        .child(cell(
            "section-layers",
            "ui:stack",
            "Layers",
            Section::Layers,
            has_mask,
        ))
        .child(cell(
            "section-adjust",
            "ui:raw",
            "Adjust",
            Section::Adjust,
            has_mask,
        ));
    crate::bottom_row("mask-row", cells, bottom)
}

/// The layers over the photo: the overlay and the open layer's drawing, and its input.
fn canvas(s: &State, lay: &StageLayout, showing_original: bool) -> Option<(El, El)> {
    let v = s.masks.view.as_ref()?;
    // Until the photo shows the final crop, nothing on it maps right.
    if s.base_crop_view != crate::crop_view(s) {
        return Some((full(el()), full(el())));
    }
    // An open adjustment's own handles take the photo, as in the editor.
    if v.section == Some(Section::Adjust)
        && let PanelView::Tool(id) = panel_view(s)
    {
        let over = overlay_layer(s, lay);
        return match crate::tool_canvas(s, id, lay, showing_original) {
            Some((visuals, input)) => Some((full(el()).child(over).child(visuals), input)),
            None => Some((over, full(el()))),
        };
    }
    let mut visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    let aspect = lay.aspect;
    let input = full(el().key("mask-input")).a11y_hidden();
    let Some((_, l, def)) = current_layer(s) else {
        return Some((visuals, full(el())));
    };
    let input = if def.callbacks.stroke.is_some() {
        input
            .touch_drags_at_once()
            .on_drag(move |s: &mut State, d: &mut Drag, tx| paint(s, d, aspect, tx))
            .child(brush_circle(s, v, l, lay))
    } else if def.callbacks.drag.is_some() {
        if l.source.enabled
            && !showing_original
            && let Some(map) = layer_mapping(s)
            && let Some(eng) = &s.engine
        {
            visuals = visuals.child(gradient_layer(map, eng.clone(), lay.baked.clone(), aspect));
        }
        input.on_drag(move |s: &mut State, d: &mut Drag, tx| drag_handles(s, d, aspect, tx))
    } else if picks(def) {
        input.on_drag(move |s: &mut State, d: &mut Drag, tx| tap_pick(s, d, aspect, tx))
    } else {
        input
            .on_drag(move |s: &mut State, d: &mut Drag, tx| {
                crate::handle_photo_drag(s, d, aspect, tx)
            })
    };
    Some((visuals, input))
}

/// Fills the stage.
fn full(e: El) -> El {
    e.absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
}

/// The mask in red, on the photo's own rectangle.
fn overlay_layer(s: &State, lay: &StageLayout) -> El {
    let host = full(el().key("mask-overlay-host")).a11y_hidden();
    let shown = s.masks.view.as_ref().and_then(|v| v.shown);
    if !overlay_on(s) || shown.map(|k| k.mask) != s.masks.open_mask() {
        return host;
    }
    let [x, y, w, h] = lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect);
    host.child(
        el().key("mask-overlay")
            .absolute(x, y)
            .size(w, h)
            .pixels(&s.masks.overlay_px)
            .transition(Transition::none())
            .a11y_hidden(),
    )
}

fn gradient_layer(map: Mapping, eng: Arc<Engine>, baked: ZoomView, aspect: f32) -> El {
    // Mapped once: only the stage size can change between rebuilds of the view.
    let unit = map.handles(&eng, [0.0, 0.0, 1.0, 1.0]);
    full(el().key("mask-handles"))
        .shape_with(move |[w, h], _| {
            let img = baked.image_rect(w, h, aspect);
            let handles: Vec<(String, [f32; 2])> = unit
                .iter()
                .map(|(id, p)| {
                    let at = [img[0] + p[0] * img[2], img[1] + p[1] * img[3]];
                    (id.clone(), at)
                })
                .collect();
            gradient_shape(&handles, img[2].hypot(img[3]))
        })
        .a11y_hidden()
}

/// The brush's size: at the finger while painting, in the middle while Size is changed.
fn brush_circle(s: &State, v: &View, l: &MaskLayer, lay: &StageLayout) -> El {
    let r = brush_radius(&l.source.params, lay.size, lay.aspect);
    let sizing = s
        .drag_moved
        .contains(&crate::param_key(l.source.id, &[Seg::Key("size".into())]));
    let host = full(el().key("brush-circle-host")).clip_soft(0.0).a11y_hidden();
    if v.stroke.is_none() && !sizing {
        return host;
    }
    let circle = el()
        .key("brush-circle")
        .absolute(0.0, 0.0)
        .size(r * 2.0, r * 2.0)
        .shape_with(move |_, _| {
            let outline = |s: Shape, inset: f32, color| {
                let mut pts = widgets::circle([r, r], (r - inset).max(0.5));
                pts.extend(pts.first().copied());
                s.stroke(pts, 1.5, color)
            };
            let s = outline(Shape::new(), 0.0, Color::BLACK.alpha(0.55));
            outline(s, 1.5, Color::WHITE)
        })
        .transition(Transition::none())
        .a11y_hidden();
    host.child(if sizing {
        circle.offset(lay.size[0] * 0.5 - r, lay.size[1] * 0.5 - r)
    } else {
        circle.live_offset(&s.masks.cursor)
    })
}

// ── panels ──────────────────────────────────────────────────────────

/// A panel's header: its title and an add button.
fn section_header(s: &State, title: &str, add: &str, menu: Option<Menu>) -> El {
    let mut r = row()
        .key("mask-section-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(title.to_string())
                .font(type_::SECTION)
                .color(tok::theme(true).text_secondary)
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if let Some(menu) = menu {
        r = r.child(
            panel_button(s, "mask-add".into(), "ui:add", add)
                .has_popup(HasPopup::Dialog)
                .on_press(move |s: &mut State| set_menu(s, Some(menu))),
        );
    }
    r
}

fn note(msg: &str) -> El {
    text(msg.to_string())
        .font(type_::BODY)
        .color(tok::theme(true).text_secondary)
        .wrap()
}

/// A row's pressable part: icon, name and a small second line.
fn row_main(s: &State, icon_id: &str, name: String, detail: &str, enabled: bool) -> El {
    let t = tok::theme(true);
    let mut names = col()
        .grow(1.0)
        .min_w(0.0)
        .justify_center()
        .child(entry_name(name.clone(), enabled));
    if !detail.is_empty() {
        names = names.child(
            text(detail.to_string())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .pl(4.0)
                .truncate(),
        );
    }
    row()
        .grow(1.0)
        .min_w(0.0)
        .h(STACK_ROW_H)
        .gap(2.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(if detail.is_empty() {
            name
        } else {
            format!("{name}, {detail}")
        })
        .child(icon(s, icon_id, 20.0))
        .child(names.a11y_hidden())
}

fn toggle_button(
    s: &State,
    id: InstanceId,
    enabled: bool,
    name: &str,
    toggle: fn(&mut State, InstanceId),
) -> El {
    entry_button(
        s,
        format!("toggle-{}", id.0),
        if enabled { "ui:on" } else { "ui:off" },
        &format!("Enable or disable {name}"),
    )
    .on_press(move |s: &mut State| toggle(s, id))
}

fn mask_panel(s: &State, rec: &EditRecord) -> El {
    let mut list = col()
        .key("panel-masks")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(section_header(s, "Masks", "Add mask", Some(Menu::AddMask)));
    let open = s.masks.open_mask();
    let mut any = false;
    for m in mask_list(rec) {
        any = true;
        let id = m.id;
        let detail = match m.mask.layers.len() {
            0 => "Empty".to_string(),
            1 => "1 layer".to_string(),
            n => format!("{n} layers"),
        };
        list = list.child(
            entry_row(format!("mask-{}", id.0), open == Some(id))
                .pl(8.0)
                .child(
                    row_main(s, "ui:mask", m.name.clone(), &detail, m.enabled)
                        .key(format!("mask-open-{}", id.0))
                        .on_press(move |s: &mut State| {
                            set_mask(s, Some(id));
                            set_section(s, Some(Section::Layers));
                        }),
                )
                .child(toggle_button(s, id, m.enabled, &m.name, crate::toggle_entry))
                .child(
                    entry_button(
                        s,
                        format!("mask-delete-{}", id.0),
                        "ui:remove",
                        &format!("Delete {}", m.name),
                    )
                    .on_press(move |s: &mut State| delete_mask(s, id)),
                ),
        );
    }
    if !any {
        list = list
            .child(note(
                "No masks yet. Add one to adjust only part of the photo.",
            ))
            .child(
                pill_button("mask-add-first".into(), "Add mask", true)
                    .on_press(|s: &mut State| set_menu(s, Some(Menu::AddMask))),
            );
    }
    crate::panel_content_transition(list)
}

fn combine_name(c: Combine) -> &'static str {
    match c {
        Combine::Add => "Add",
        Combine::Subtract => "Subtract",
        Combine::Intersect => "Intersect",
    }
}

const COMBINES: [Combine; 3] = [Combine::Add, Combine::Subtract, Combine::Intersect];

/// The Add / Subtract / Intersect choice. The first layer's is fixed to Add and inert.
fn combine_control(
    key: &str,
    value: Combine,
    fixed: bool,
    set: impl Fn(&mut State, Combine) + Clone + 'static,
) -> El {
    let buttons = COMBINES
        .into_iter()
        .map(|c| {
            let name = combine_name(c);
            let set = set.clone();
            let b = segment_button(format!("{key}-{name}"), name, c == value);
            if fixed {
                b.disabled(true)
            } else {
                b.on_press(move |s: &mut State| set(s, c))
            }
        })
        .collect();
    segmented_control(buttons).opacity(if fixed { 0.45 } else { 1.0 })
}

/// The open mask's layers in the order they apply, and the selected one's settings.
fn layers_panel(s: &State, eng: &Engine, k: &Kit, scale: f32) -> El {
    let Some(m) = current(s) else { return col() };
    let selected = s.masks.view.as_ref().and_then(|v| v.layer);
    let mut list = col()
        .key("panel-layers")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(section_header(
            s,
            "Layers · apply top to bottom",
            "Add layer",
            Some(Menu::AddLayer(Combine::Add)),
        ));
    let layers = &m.mask.layers;
    let n = layers.len();
    if n == 0 {
        list = list.child(note("This mask has no layers, so it selects nothing."));
    }
    let drag = s.stack_drag;
    for (i, l) in layers.iter().enumerate() {
        let id = l.source.id;
        let def = eng.registry().tool(&l.source.tool);
        let name = def.map_or(l.source.tool.0.clone(), |d| d.name.clone());
        let handle = reorder_handle(drag, id, i, n - 1, &name, move |s, to| move_layer(s, i, to));
        let invert = entry_button(
            s,
            format!("layer-invert-{}", id.0),
            "ui:invert",
            &format!("Invert {name}"),
        )
        .fill(if l.invert {
            tok::theme(true).control_off
        } else {
            Color::TRANSPARENT
        })
        .on_press(move |s: &mut State| {
            edit_layer(s, id, Quality::Final, |l| l.invert = !l.invert);
        });
        let r = entry_row(format!("layer-{}", id.0), selected == Some(id))
            .child(handle)
            .child(
                row_main(
                    s,
                    &l.source.tool.0,
                    name.clone(),
                    combine_name(l.combine),
                    l.source.enabled,
                )
                .key(format!("layer-open-{}", id.0))
                .on_press(move |s: &mut State| select_layer(s, id)),
            )
            .child(invert)
            .child(
                toggle_button(s, id, l.source.enabled, &name, |s, id| {
                    edit_layer(s, id, Quality::Final, |l| {
                        l.source.enabled = !l.source.enabled;
                    });
                }),
            )
            .child(
                entry_button(
                    s,
                    format!("layer-delete-{}", id.0),
                    "ui:remove",
                    &format!("Delete {name}"),
                )
                .on_press(move |s: &mut State| delete_layer(s, id)),
            );
        list = list.child(reorder_row(drag, id, i, n, r));
    }
    if let Some((_, l, def)) = current_layer(s) {
        let first = layers
            .iter()
            .position(|f| f.source.id == l.source.id)
            .is_some_and(|i| always_adds(layers, i));
        list = list.child(layer_settings(s, l, def, first, k, scale));
    }
    list = list.child(feather_settings(s, m, k, scale));
    crate::panel_content_transition(list)
}

fn layer_settings(
    s: &State,
    l: &MaskLayer,
    def: &ToolDef,
    first: bool,
    k: &Kit,
    scale: f32,
) -> El {
    let t = tok::theme(true);
    let id = l.source.id;
    let width = crate::panel_width();
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        state: s,
    };
    let mut c = col().key(format!("layer-settings-{}", id.0)).w_full().pt(6.0);
    if picks(def) {
        c = c.child(
            text("Tap the photo to pick.")
                .font(type_::LABEL)
                .color(t.text_secondary)
                .pb(4.0),
        );
    }
    // Erase is switched while painting, so it comes first; the color picker is tall, so last.
    let mut specs: Vec<_> = def.params.iter().collect();
    specs.sort_by_key(|p| match p.kind {
        ParamKind::Bool { .. } => 0,
        ParamKind::Color { .. } => 2,
        _ => 1,
    });
    for spec in specs {
        // Positions are dragged on the photo, strokes are painted there.
        if matches!(spec.kind, ParamKind::Point { .. } | ParamKind::Strokes) {
            continue;
        }
        let path = vec![Seg::Key(spec.key.clone())];
        let value = l.source.params.value(&spec.key).cloned();
        let value = value.unwrap_or_else(|| spec.kind.default_value());
        c = c.child(match (&spec.kind, &value) {
            // A share of the photo's long edge: percent, with a decimal for small brushes.
            (ParamKind::Float { default, min, max, .. }, ParamValue::Float(x))
                if def.callbacks.stroke.is_some() && spec.key == "size" =>
            {
                widgets::slider_with_track(
                    id,
                    &path,
                    &spec.label,
                    *x,
                    *default,
                    (*min, *max),
                    0.0,
                    format!("{:.1}%", x * 100.0),
                    value_entry::Units {
                        unit: Unit::Percent,
                        scale: 100.0,
                        decimals: 1,
                    },
                    width,
                    widgets::SliderTrack::Standard,
                )
            }
            _ => ctl.value(&spec.label, &spec.kind, &value, path),
        });
    }
    c = c.child(widgets::percent_slider(
        id,
        &[Seg::Density],
        "Layer strength",
        l.density,
        1.0,
        width,
    ));
    c = c.child(combine_control(
        &format!("combine-{}", id.0),
        l.combine,
        first,
        move |s, combine| edit_layer(s, id, Quality::Final, |l| l.combine = combine),
    ));
    if first {
        c = c.child(
            text("The first layer always adds.")
                .font(type_::LABEL)
                .color(t.text_secondary),
        );
    }
    c
}

/// The whole mask's feather, when it has one, and the button adding or removing it.
fn feather_settings(s: &State, m: &MaskStack, k: &Kit, scale: f32) -> El {
    let feather = m.mask.modifiers.iter().find(|i| i.tool.0 == FEATHER_TOOL);
    let mut c = col().key("mask-feather").w_full().pt(6.0).child(
        text("Whole mask")
            .font(type_::SECTION)
            .color(tok::theme(true).text_secondary)
            .h(SECTION_H),
    );
    if let Some(inst) = feather
        && let Some(def) = s.engine.as_ref().and_then(|e| e.registry().tool(&inst.tool))
    {
        let ctl = Ctl {
            k,
            id: inst.id,
            width: crate::panel_width(),
            scale,
            state: s,
        };
        c = c.children(ctl.tool_params(def, inst));
    }
    c.child(
        row().w_full().child(
            pill_button(
                "mask-feather-toggle".into(),
                if feather.is_some() {
                    "Remove feather"
                } else {
                    "Feather the mask"
                },
                false,
            )
            .on_press(toggle_feather),
        ),
    )
}

/// The tools inside the mask, or the open one's controls.
fn adjust_panel(s: &State, eng: &Engine, rec: &EditRecord, k: &Kit, scale: f32) -> El {
    if let PanelView::Tool(id) = panel_view(s) {
        return crate::tool_panel(s, eng, id, k, crate::panel_width(), scale);
    }
    let Some(m) = current(s) else { return col() };
    let mut list = col()
        .key("panel-adjust")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(section_header(
            s,
            "Adjustments · run bottom to top",
            "Add adjustment",
            Some(Menu::AddTool),
        ));
    if m.entries.is_empty() {
        list = list
            .child(note("No adjustments yet. Add a tool to change the photo inside the mask."))
            .child(
                pill_button("mask-add-tool-first".into(), "Add adjustment", true)
                    .on_press(|s: &mut State| set_menu(s, Some(Menu::AddTool))),
            );
    }
    for e in m.entries.iter().rev() {
        let StackEntry::Tool(inst) = e else { continue };
        let id = inst.id;
        let name = crate::instance_name(eng, rec, inst);
        list = list.child(
            entry_row(format!("adjust-{}", id.0), false)
                .pl(8.0)
                .child(
                    row_main(s, &inst.tool.0, name.clone(), "", inst.enabled)
                        .key(format!("adjust-open-{}", id.0))
                        .on_press(move |s: &mut State| s.set_selected(Some(id))),
                )
                .child(toggle_button(s, id, inst.enabled, &name, crate::toggle_entry))
                .child(
                    entry_button(
                        s,
                        format!("adjust-delete-{}", id.0),
                        "ui:remove",
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| crate::remove_entry(s, id)),
                ),
        );
    }
    crate::panel_content_transition(list)
}

// ── menus ───────────────────────────────────────────────────────────

/// The open menu or dialog.
fn menu(s: &State, eng: &Engine) -> Option<[El; 2]> {
    let v = s.masks.view.as_ref()?;
    let t = tok::theme(true);
    let (title, mut items) = match v.menu? {
        Menu::AddMask => (
            "Add mask",
            layer_items(s, eng, |s, tool| {
                set_menu(s, None);
                add_mask(s, tool);
            }),
        ),
        Menu::AddLayer(combine) => {
            let mut items = layer_items(s, eng, move |s, tool| {
                set_menu(s, None);
                add_layer(s, tool, combine);
            });
            let empty = current(s).is_none_or(|m| m.mask.layers.is_empty());
            items.insert(
                0,
                combine_control("add-combine", combine, empty, |s, c| {
                    set_menu(s, Some(Menu::AddLayer(c)));
                }),
            );
            ("Add layer", items)
        }
        Menu::AddTool => {
            let items = crate::tool_order(eng)
                .into_iter()
                .filter(|d| !d.changes_frame())
                .map(|d| {
                    let id = d.id.clone();
                    menu_item(s, &format!("add-{}", d.id), &d.id.0, &d.name).on_press(
                        move |s: &mut State| {
                            set_menu(s, None);
                            crate::add_tool(s, &id);
                        },
                    )
                })
                .collect();
            ("Add adjustment", items)
        }
        Menu::More => (
            "Mask",
            vec![
                menu_item(s, "mask-duplicate", "ui:add", "Duplicate").on_press(|s: &mut State| {
                    set_menu(s, None);
                    duplicate_mask(s);
                }),
                menu_item(s, "mask-rename", "ui:edit", "Rename").on_press(|s: &mut State| {
                    let name = current(s).map(|m| m.name.clone()).unwrap_or_default();
                    if let Some(v) = &mut s.masks.view {
                        v.name_text = rune::TextEdit::new(name);
                        v.name_text.anchor = 0;
                        v.name_text.focus = v.name_text.text.len();
                        v.menu = Some(Menu::Rename);
                    }
                }),
                menu_item(s, "mask-delete", "ui:remove", "Delete").on_press(|s: &mut State| {
                    set_menu(s, None);
                    if let Some(id) = s.masks.open_mask() {
                        delete_mask(s, id);
                    }
                }),
            ],
        ),
        Menu::Rename => ("Rename mask", rename_items(v)),
    };
    let body = col().w_full().gap(2.0).children(items.drain(..));
    let card = col()
        .key("mask-menu")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(360.0)
        .max_h(560.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| set_menu(s, None))
        .child(
            text(title)
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0),
        )
        .child(
            col()
                .w_full()
                .shrink()
                .min_h(0.0)
                .child(body)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                }),
        );
    Some(modal_layers("mask-menu", 0.45, card))
}

fn menu_item(s: &State, key: &str, icon_id: &str, label: &str) -> El {
    let t = tok::theme(true);
    row()
        .key(key.to_string())
        .w_full()
        .h(48.0)
        .px(8.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(label.to_string())
        .child(icon(s, icon_id, 22.0).a11y_hidden())
        .child(
            text(label.to_string())
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
}

/// A menu item per layer type.
fn layer_items(
    s: &State,
    eng: &Engine,
    add: impl Fn(&mut State, &ToolId) + Clone + 'static,
) -> Vec<El> {
    LAYER_TOOLS
        .iter()
        .filter_map(|id| eng.registry().tool(&ToolId::new(id)))
        .map(|def| {
            let (id, add) = (def.id.clone(), add.clone());
            menu_item(s, &format!("add-{}", def.id), &def.id.0, &def.name)
                .on_press(move |s: &mut State| add(s, &id))
        })
        .collect()
}

fn rename_items(v: &View) -> Vec<El> {
    let t = tok::theme(true);
    let valid = !v.name_text.text.trim().is_empty();
    let input = text_input(&v.name_text, TextStyle::new(17.0, 500.0))
        .key("mask-name-field")
        .single_line()
        .label("Mask name")
        .color(t.text)
        .w_full()
        .invalid(!valid)
        .on_edit(|s: &mut State| match &mut s.masks.view {
            Some(v) => &mut v.name_text,
            // The field only exists while the view is open; any text will do.
            None => &mut s.value_text,
        })
        .on_submit(|s: &mut State, _| rename_mask(s));
    let ok = value_entry::dialog_button("mask-rename-ok", "OK", true).default_button();
    vec![
        value_entry::dialog_field(input, valid),
        row()
            .w_full()
            .gap(8.0)
            .pt(8.0)
            .justify_end()
            .child(
                value_entry::dialog_button("mask-rename-cancel", "Cancel", false)
                    .on_press(|s: &mut State| set_menu(s, None)),
            )
            .child(if valid {
                ok.on_press(rename_mask)
            } else {
                ok.disabled(true).opacity(0.38)
            }),
    ]
}

// ── development scene ───────────────────────────────────────────────

/// [`crate::scene_photo`]'s mask states (`PRISM_SNAP_MASKS`): `list`, `empty`, `brush`, `radial`,
/// `linear`, `color`, `adjust` or `menu`. Opens the view on masks built for it; the caller
/// renders the preview, then [`scene_overlay`] the overlay.
pub(crate) fn scene(s: &mut State, mode: &str) {
    open(s, None);
    if mode == "empty" {
        return;
    }
    let set = |s: &mut State, key: &str, v: ParamValue| {
        if let Some(id) = s.masks.view.as_ref().and_then(|v| v.layer) {
            set_param_value(s, id, &[Seg::Key(key.into())], v, Quality::Final);
        }
    };
    let tool = |name: &str| ToolId::new(&format!("builtin.mask.{name}"));
    match mode {
        "radial" | "linear" | "color" => add_mask(s, &tool(mode)),
        _ => {
            add_mask(s, &tool("radial"));
            add_mask(s, &tool("brush"));
            let points = (0..=24)
                .map(|i| {
                    let t = i as f32 / 24.0;
                    prism_core::params::StrokePoint {
                        at: Pt::new(0.2 + 0.6 * t, 0.5 + 0.2 * (t * 6.0).sin()),
                        pressure: 1.0,
                    }
                })
                .collect();
            let stroke = Stroke {
                points,
                radius: 0.08,
                hardness: 0.5,
                flow: 1.0,
                erase: false,
            };
            set(s, "strokes", ParamValue::Strokes(vec![stroke]));
        }
    }
    match mode {
        "radial" => {
            set(s, "angle", ParamValue::Float(25.0));
            set(s, "radius_x", ParamValue::Float(0.32));
            set(s, "center", ParamValue::Point(Pt::new(0.5, 0.5)));
        }
        "color" => set(s, "color", ParamValue::Color([0.2, 0.08, 0.95])),
        "linear" => {}
        "list" => set_section(s, Some(Section::Masks)),
        "menu" => set_menu(s, Some(Menu::AddLayer(Combine::Subtract))),
        "adjust" => {
            set_section(s, Some(Section::Adjust));
            crate::add_tool(s, &ToolId::new("builtin.basic"));
        }
        _ => add_layer(s, &tool("linear"), Combine::Subtract),
    }
    if mode == "brush" {
        let brush = current(s).and_then(|m| m.mask.layers.first().map(|l| l.source.id));
        set_layer(s, brush);
    }
}

/// The scene's overlay, rendered on the spot.
pub(crate) fn scene_overlay(s: &mut State) {
    if let (Some(key), Some(eng), Some(rec)) = (wanted_overlay(s), s.engine.clone(), s.rec.clone())
        && let Ok(out) = render_overlay(&eng, &rec, key, false)
    {
        apply_overlay(s, out);
    }
}

#[cfg(test)]
#[path = "masks_tests.rs"]
mod tests;
