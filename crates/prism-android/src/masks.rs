//! Masks: the editor's Masks panel, and the two screens it opens on one mask over the same
//! photo, each built like the editor. The panel adds empty masks to the stack and can show one
//! mask in red over the photo. Edit Mask's bottom row has a Layers cell listing the layers and a
//! cell per layer type listing that type's layers; the panel shows the open layer's settings,
//! and the mask is in red over the photo. Edit Adjustments is the editor itself on the mask's
//! tools ([`crate::Place`]). Each screen's header has a button to the other one.
//!
//! The open layer takes the photo's one-finger input: a brush paints and a gradient's handles
//! are dragged; two fingers always zoom and pan. Positions go through [`Mapping`] so they hold
//! under crop, rotation and zoom.

use crate::{
    Ctl, HEADER_H, INTERACTIVE_LONG_EDGE, PANEL_HEADER_H, PHOTO_TOUCH_SLOP, PREVIEW_LONG_EDGE,
    PanelView, Place, QUICK_LONG_EDGE, Quality, SECTION_H, STACK_ROW_GAP, STACK_ROW_H, Seg,
    StageLayout, State, ToastKind, ZoomView, close_panels, entry_button, entry_row, eyedropper,
    guard, header_button, history, icon, instance_header, instance_name, modal_layers,
    panel_button, panel_close, pill_button, reorder_handle, reorder_row, segment_button,
    segmented_control, tool_cell, tool_label, value_entry, widgets,
};
use prism_core::edit::{Combine, EditRecord, InstanceId, Mask, MaskLayer, MaskStack, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::params::{ParamKind, ParamPath, ParamValue, Stroke, Unit};
use prism_core::tool::{
    Ctx, DragFn, PointerKind, StrokeEvent, StrokeFn, ToolDef, ToolId, ToolKind,
};
use prism_core::{Engine, Instance, Params};
use rune::tok::{self, type_};
use rune::{
    Color, Drag, El, HasPopup, Latest, Live, Phase, Pixels, ScrollSpec, Shape, Transition, Tx,
    Waker, col, el, row, text,
};
use rune_kit::Kit;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The layer types a mask offers, in the order of Edit Mask's bottom row.
const LAYER_TOOLS: [&str; 5] = [
    "builtin.mask.brush",
    "builtin.mask.linear",
    "builtin.mask.radial",
    "builtin.mask.color",
    "builtin.mask.luminance",
];
const FEATHER_TOOL: &str = "builtin.mask.feather";
/// Opacity of the red overlay where the mask is full.
const OVERLAY_ALPHA: f32 = 0.5;
const OVERLAY_RGB: [u8; 3] = [235, 40, 40];
/// Screen points a finger moves before its stroke gets another point.
const STROKE_POINT_GAP: f32 = 1.0;
/// A second finger landing this soon (seconds) after the first drops the stroke it began.
const STROKE_CANCEL_SECS: f64 = 0.3;
/// Travel (points) before a stroke shows, so that the first finger of a pinch paints nothing.
const STROKE_SLOP: f32 = 4.0;

/// The mask screens' state, inside [`State`].
pub(crate) struct Masks {
    view: Option<View>,
    /// The mask the editor shows in red while its Masks panel is open.
    peek: Option<InstanceId>,
    overlay_req: Latest<Result<OverlayOut, String>>,
    /// Raised whenever answers still in flight stop being wanted: another photo or mask, an
    /// undo, or leaving.
    epoch: Arc<AtomicU64>,
    /// The overlay image; `shown` says what it holds.
    overlay_px: Pixels,
    /// What `overlay_px` holds, what is being rendered, and what could not be.
    shown: Option<OverlayKey>,
    requested: Option<OverlayKey>,
    failed: Option<OverlayKey>,
    /// A rough overlay of what an eyedropper pick under the finger would make of the mask
    /// (see [`show_preview`]); while set it is shown instead of `overlay_px`, even with the
    /// overlay turned off.
    preview: Option<PreviewShown>,
    preview_px: Pixels,
    /// Where the brush circle is, moved without rebuilding the view.
    cursor: Live<[f32; 2]>,
    /// A layer change waiting for the first-layer warning's answer.
    confirm: Option<Confirm>,
}

/// A change to a mask's layers that can make another layer the first visible one, which
/// always adds ([`always_adds`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerChange {
    /// Shows or hides the layer whose source is this instance.
    Toggle(InstanceId),
    Delete(InstanceId),
    Move {
        from: usize,
        to: usize,
    },
}

impl LayerChange {
    fn apply(self, layers: &mut Vec<MaskLayer>) {
        match self {
            LayerChange::Toggle(id) => {
                if let Some(l) = layers.iter_mut().find(|l| l.source.id == id) {
                    l.source.enabled = !l.source.enabled;
                }
            }
            LayerChange::Delete(id) => layers.retain(|l| l.source.id != id),
            LayerChange::Move { from, to } => {
                if from < layers.len() && to < layers.len() {
                    let l = layers.remove(from);
                    layers.insert(to, l);
                }
            }
        }
    }
}

/// The first-layer warning: `change` would make `layer` (a Subtract or Intersect layer) the
/// first visible layer, which acts as Add.
struct Confirm {
    change: LayerChange,
    layer: String,
    dont_show: bool,
}

impl Default for Masks {
    fn default() -> Self {
        Self {
            view: None,
            peek: None,
            overlay_req: Latest::default(),
            epoch: Arc::new(AtomicU64::new(0)),
            overlay_px: Pixels::new(),
            shown: None,
            requested: None,
            failed: None,
            preview: None,
            preview_px: Pixels::new(),
            cursor: Live::new([0.0, 0.0]),
            confirm: None,
        }
    }
}

/// The two screens of a mask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Screen {
    Mask,
    Adjust,
}

/// The header's "more" menu.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Menu {
    More,
}

/// A list Edit Mask shows over the open layer's panel: all the layers, or those of one type.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Over {
    Layers,
    Type(&'static str),
}

/// The open mask screen.
struct View {
    screen: Screen,
    mask: InstanceId,
    /// The layer whose panel is open, by its source instance.
    layer: Option<InstanceId>,
    over: Option<Over>,
    overlay: bool,
    menu: Option<Menu>,
    stroke: Option<LiveStroke>,
    handle: Option<HandleDrag>,
    /// A gradient just added: a drag on the photo places it.
    place: Option<InstanceId>,
    /// Counts mask edits that skip the photo render (see [`edit_live`]).
    live_rev: u64,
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
    img: OverlayImage,
}

/// A mask as its red overlay, one RGBA pixel per mask value.
pub(crate) struct OverlayImage {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// What [`Masks::preview`] shows: a pick's preview of `mask`, rendered from the record at
/// `edit_rev`.
#[derive(Clone, Copy)]
struct PreviewShown {
    mask: InstanceId,
    edit_rev: u64,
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
    /// The open screen.
    pub(crate) fn screen(&self) -> Option<Screen> {
        Some(self.view.as_ref()?.screen)
    }

    /// The mask of the open screen.
    fn open_mask(&self) -> Option<InstanceId> {
        Some(self.view.as_ref()?.mask)
    }

    /// The mask whose adjustments are being edited.
    pub(crate) fn adjusted(&self) -> Option<InstanceId> {
        let v = self.view.as_ref()?;
        (v.screen == Screen::Adjust).then_some(v.mask)
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.overlay_req.set_waker(waker);
    }

    /// Leaves without opening the editor's Masks panel, and hides the editor's overlay (the
    /// photo is going away).
    pub(crate) fn reset(&mut self) {
        self.view = None;
        self.peek = None;
        self.confirm = None;
        self.drop_answers();
    }

    /// Makes every answer in flight stale.
    fn drop_answers(&mut self) {
        self.epoch.fetch_add(1, Ordering::SeqCst);
        self.overlay_req.cancel();
        self.shown = None;
        self.requested = None;
        self.failed = None;
        self.preview = None;
    }
}

// ── the record ──────────────────────────────────────────────────────

pub(crate) fn find_stack(entries: &[StackEntry], id: InstanceId) -> Option<&MaskStack> {
    entries.iter().find_map(|e| match e {
        StackEntry::Masked(m) if m.id == id => Some(m),
        StackEntry::Masked(m) => find_stack(&m.entries, id),
        StackEntry::Tool(_) => None,
    })
}

/// The mask layer whose source is instance `id`, with its mask.
pub(crate) fn layer(rec: &EditRecord, id: InstanceId) -> Option<(&MaskStack, &MaskLayer)> {
    fn walk(entries: &[StackEntry], id: InstanceId) -> Option<(&MaskStack, &MaskLayer)> {
        entries.iter().find_map(|e| match e {
            StackEntry::Masked(m) => {
                let own = m.mask.layers.iter().find(|l| l.source.id == id);
                own.map(|l| (m, l)).or_else(|| walk(&m.entries, id))
            }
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

/// The open layer, its tool and its mask.
fn current_layer(s: &State) -> Option<(&MaskStack, &MaskLayer, &ToolDef)> {
    let id = s.masks.view.as_ref()?.layer?;
    let (m, l) = layer(s.rec.as_ref()?, id)?;
    let def = s.engine.as_ref()?.registry().tool(&l.source.tool)?;
    Some((m, l, def))
}

/// The one way Edit Mask changes its mask. The first enabled layer always adds: anything
/// else would leave the mask empty.
fn edit_mask(s: &mut State, quality: Quality, f: impl FnOnce(&mut MaskStack)) {
    let Some(id) = s.masks.open_mask() else {
        return;
    };
    s.edit(quality, |rec| {
        if let Some(m) = rec.find_mask_stack_mut(id) {
            f(m);
            first_adds(m);
        }
    });
}

fn first_adds(m: &mut MaskStack) {
    if let Some(l) = m.mask.layers.iter_mut().find(|l| l.source.enabled) {
        l.combine = Combine::Add;
    }
}

/// Layer `i` is the first that is enabled (visible).
fn always_adds(layers: &[MaskLayer], i: usize) -> bool {
    layers.iter().position(|l| l.source.enabled) == Some(i)
}

fn edit_layer(s: &mut State, id: InstanceId, quality: Quality, f: impl FnOnce(&mut MaskLayer)) {
    edit_mask(s, quality, |m| {
        if let Some(l) = m.mask.layers.iter_mut().find(|l| l.source.id == id) {
            f(l);
        }
    });
}

pub(crate) fn toggle_layer(s: &mut State, id: InstanceId) {
    change_layers(s, LayerChange::Toggle(id));
}

/// Makes `change`, or first asks with the first-layer warning when it would turn a Subtract
/// or Intersect layer into the first visible one (unless that warning was turned off).
fn change_layers(s: &mut State, change: LayerChange) {
    if !s.app_data.hide_first_layer_warning()
        && let Some(layer) = converted_layer(s, change)
    {
        s.masks.confirm = Some(Confirm {
            change,
            layer,
            dont_show: false,
        });
        return;
    }
    apply_change(s, change);
}

/// The name of the layer `change` would make act as Add although it subtracts or
/// intersects.
fn converted_layer(s: &State, change: LayerChange) -> Option<String> {
    let (eng, rec, m) = (s.engine.as_ref()?, s.rec.as_ref()?, current(s)?);
    let before = m
        .mask
        .layers
        .iter()
        .find(|l| l.source.enabled)
        .map(|l| l.source.id);
    let mut layers = m.mask.layers.clone();
    change.apply(&mut layers);
    let after = layers.iter().find(|l| l.source.enabled)?;
    (after.combine != Combine::Add && Some(after.source.id) != before)
        .then(|| instance_name(eng, rec, &after.source))
}

/// Makes `change` as one step.
fn apply_change(s: &mut State, change: LayerChange) {
    let LayerChange::Delete(id) = change else {
        return edit_mask(s, Quality::Final, |m| change.apply(&mut m.mask.layers));
    };
    // The panel of a deleted layer moves to the nearest other one of its type, or closes.
    let Some(rec) = &s.rec else { return };
    let Some((_, l)) = layer(rec, id) else { return };
    let siblings = crate::siblings(rec, Place::Stack, &l.source);
    let at = siblings.iter().position(|(_, i)| i.id == id).unwrap_or(0);
    let next = at.checked_sub(1).unwrap_or(at + 1);
    let next = siblings.get(next).map(|(_, i)| i.id);
    edit_mask(s, Quality::Final, |m| change.apply(&mut m.mask.layers));
    if next.is_none() {
        s.instance_menu = false;
    }
    if s.masks.view.as_ref().is_some_and(|v| v.layer == Some(id)) {
        set_layer(s, next);
    }
}

/// Sets the strength of the layer whose source is `id`.
pub(crate) fn set_density(s: &mut State, id: InstanceId, x: f32, quality: Quality) {
    if x.is_finite() {
        edit_layer(s, id, quality, |l| l.density = x.clamp(0.0, 1.0));
    }
}

/// Every mask in the record, nested ones included, in the order they apply.
fn all_masks(rec: &EditRecord) -> Vec<&MaskStack> {
    fn walk<'a>(entries: &'a [StackEntry], out: &mut Vec<&'a MaskStack>) {
        for e in entries {
            if let StackEntry::Masked(m) = e {
                out.push(m);
                walk(&m.entries, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(&rec.stack, &mut out);
    out
}

/// The names the masks show, in the order they apply: a mask's own name when it has one, else
/// "Mask N" with N its place in that order, or the next number no mask shows yet, so every
/// shown name is unique and renaming one mask leaves the others' alone. `plain` is counted as
/// unnamed.
fn shown_names(rec: &EditRecord, plain: Option<InstanceId>) -> Vec<(InstanceId, String)> {
    let own = |m: &MaskStack| {
        m.name
            .as_deref()
            .filter(|n| !n.trim().is_empty() && Some(m.id) != plain)
            .map(str::to_string)
    };
    let masks = all_masks(rec);
    let mut taken: std::collections::HashSet<String> =
        masks.iter().filter_map(|m| own(m)).collect();
    masks
        .iter()
        .enumerate()
        .map(|(i, m)| {
            let name = own(m).unwrap_or_else(|| {
                let n = (i + 1..)
                    .map(|n| format!("Mask {n}"))
                    .find(|n| !taken.contains(n))
                    .unwrap_or_default();
                taken.insert(n.clone());
                n
            });
            (m.id, name)
        })
        .collect()
}

/// The name mask `id` shows ([`shown_names`]).
pub(crate) fn mask_title(rec: &EditRecord, id: InstanceId) -> String {
    let names = shown_names(rec, None);
    names
        .into_iter()
        .find_map(|(m, n)| (m == id).then_some(n))
        .unwrap_or_default()
}

/// The name mask `id` would show without its own: what clearing its name gives it.
pub(crate) fn default_mask_name(rec: &EditRecord, id: InstanceId) -> String {
    shown_names(rec, Some(id))
        .into_iter()
        .find_map(|(m, n)| (m == id).then_some(n))
        .unwrap_or_default()
}

/// `base` followed by the first number that no mask shows.
fn mask_name(rec: &EditRecord, base: &str) -> String {
    let shown = shown_names(rec, None);
    (1..)
        .map(|n| format!("{base} {n}"))
        .find(|name| shown.iter().all(|(_, n)| n != name))
        .unwrap_or_default()
}

/// Adds an empty, unnamed mask (it shows as "Mask N") to the stack as one step, where its
/// layers' tools go: below late ones such as Geometry.
fn add_mask(s: &mut State) -> Option<InstanceId> {
    let eng = s.engine.clone()?;
    if s.open_in_flight || s.rec.is_none() {
        return None;
    }
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let idx = eng.insert_index(rec, &ToolId::new(LAYER_TOOLS[0]));
        let m = rec.mask_stack("", Mask::default());
        added = Some(m.id);
        rec.stack.insert(idx, StackEntry::Masked(m));
    });
    added
}

/// Adds a layer of `tool` to the open mask, adding to it, and opens its panel.
pub(crate) fn add_layer(s: &mut State, tool: &ToolId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let Some(mask) = current(s).map(|m| m.id) else {
        return;
    };
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let layer = MaskLayer {
            source: rec.instance(&def),
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        };
        added = Some(layer.source.id);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            m.mask.layers.push(layer);
            first_adds(m);
        }
    });
    let Some(id) = added else { return };
    open_layer(s, id);
    // A new gradient may be placed by dragging on the photo, and a new range picks from it.
    if let Some(v) = &mut s.masks.view {
        v.place = def.callbacks.drag.is_some().then_some(id);
    }
    if let Some(pick) = eyedropper::first_pick(&def) {
        eyedropper::arm(s, id, pick);
    }
}

fn move_layer(s: &mut State, from: usize, to: usize) {
    change_layers(s, LayerChange::Move { from, to });
}

/// Deletes layer `id`. The panel of a deleted layer moves to the nearest other one of its
/// type, or closes.
pub(crate) fn delete_layer(s: &mut State, id: InstanceId) {
    change_layers(s, LayerChange::Delete(id));
}

/// Adds the whole mask's feather, or takes it off again.
fn toggle_feather(s: &mut State) {
    let Some(eng) = s.engine.clone() else { return };
    let tool = ToolId::new(FEATHER_TOOL);
    let Some(def) = eng.registry().tool(&tool).cloned() else {
        return;
    };
    let Some(mask) = s.masks.open_mask() else {
        return;
    };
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

/// Deletes the open mask, back to the Masks panel.
fn delete_mask(s: &mut State) {
    let Some(id) = s.masks.open_mask() else {
        return;
    };
    crate::remove_entry(s, id);
    leave(s);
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
    let Some(id) = s.masks.open_mask() else {
        return;
    };
    let mut copied = None;
    s.edit(Quality::Final, |rec| {
        let Some(at) = rec.stack.iter().position(|e| e.id() == id) else {
            return;
        };
        let StackEntry::Masked(mut m) = rec.stack[at].clone() else {
            return;
        };
        fresh_ids(rec, &mut m);
        // A named mask's copy is "<name> copy N"; an unnamed one stays unnamed.
        if let Some(name) = m.name.as_deref().filter(|n| !n.trim().is_empty()) {
            let base = name.split(" copy").next().unwrap_or_default();
            m.name = Some(mask_name(rec, &format!("{base} copy")));
        }
        copied = Some(m.id);
        rec.stack.insert(at + 1, StackEntry::Masked(m));
    });
    if let Some(copied) = copied {
        set_layer(s, None);
        if let Some(v) = &mut s.masks.view {
            v.mask = copied;
        }
        s.masks.drop_answers();
    }
}

// ── opening, leaving ────────────────────────────────────────────────

/// Opens a screen on `mask`.
pub(crate) fn open(s: &mut State, screen: Screen, mask: InstanceId) {
    // The record is about to be replaced.
    if s.open_in_flight || s.rec.is_none() {
        return;
    }
    switch(s);
    s.masks.view = Some(View {
        screen,
        mask,
        layer: None,
        over: None,
        overlay: screen == Screen::Mask,
        menu: None,
        stroke: None,
        handle: None,
        place: None,
        live_rev: 0,
    });
    s.masks.peek = None;
    s.masks.drop_answers();
}

/// Answers the first-layer warning with Cancel, when it is open.
pub(crate) fn cancel_first_layer_dialog(s: &mut State) -> bool {
    s.masks.confirm.take().is_some()
}

/// Answers the first-layer warning with OK: makes the change, and when "Don't show again"
/// is checked, never warns again.
fn confirm_first_layer(s: &mut State) {
    let Some(c) = s.masks.confirm.take() else {
        return;
    };
    if c.dont_show
        && let Err(e) = s.app_data.set_hide_first_layer_warning()
    {
        s.show_toast(format!("Couldn't save the setting: {e}"), ToastKind::Error);
    }
    apply_change(s, c.change);
}

/// Back to the editor with its Masks panel open; whether a screen was open.
pub(crate) fn leave(s: &mut State) -> bool {
    if s.masks.view.is_none() {
        return false;
    }
    end_stroke(s);
    cancel_handle(s);
    switch(s);
    s.masks.reset();
    s.masks_open = true;
    true
}

/// Puts away whatever the screen being left had open.
fn switch(s: &mut State) {
    s.masks.confirm = None;
    value_entry::close(s);
    s.end_original_hold();
    eyedropper::disarm(s);
    eyedropper::drop_answers(s);
    close_panels(s);
    s.clear_drags();
}

/// The record was stepped through the history: the open mask or layer may be gone.
pub(crate) fn restored(s: &mut State) {
    // The editor's red overlay may show a mask the step changed.
    if s.masks.peek.is_some() {
        s.masks.drop_answers();
    }
    let Some(v) = &mut s.masks.view else { return };
    v.stroke = None;
    v.handle = None;
    v.place = None;
    let (mask, open) = (v.mask, v.layer);
    let Some(rec) = &s.rec else { return };
    if find_stack(&rec.stack, mask).is_none() {
        leave(s);
        return;
    }
    if open.is_some_and(|id| layer(rec, id).is_none()) {
        set_layer(s, None);
    }
    s.masks.drop_answers();
}

/// A finger is painting or dragging a handle.
pub(crate) fn gesture_live(s: &State) -> bool {
    let view = s.masks.view.as_ref();
    view.is_some_and(|v| v.stroke.is_some() || v.handle.is_some())
}

/// Puts back what the finger has painted or dragged so far.
pub(crate) fn cancel_gesture(s: &mut State) {
    cancel_stroke(s);
    cancel_handle(s);
}

/// The panel of Edit Mask, when that is open.
pub(crate) fn panel_view(s: &State) -> Option<PanelView> {
    let v = s.masks.view.as_ref().filter(|v| v.screen == Screen::Mask)?;
    Some(match (v.over, v.layer) {
        (Some(Over::Layers), _) => PanelView::Layers,
        (Some(Over::Type(tool)), _) => PanelView::LayerType(tool),
        (None, Some(id)) if s.find_instance(id).is_some() => PanelView::Layer(id),
        _ => PanelView::Hidden,
    })
}

fn set_layer(s: &mut State, id: Option<InstanceId>) {
    end_stroke(s);
    cancel_handle(s);
    s.clear_drags();
    if let Some(v) = &mut s.masks.view {
        v.layer = id;
        v.place = None;
    }
}

/// Opens the panel of layer `id`, with the overlay on to show what it does.
pub(crate) fn open_layer(s: &mut State, id: InstanceId) {
    set_layer(s, Some(id));
    if let Some(v) = &mut s.masks.view {
        v.over = None;
        v.overlay = true;
    }
}

/// Opens or closes a list over the open layer's panel.
fn set_over(s: &mut State, over: Option<Over>) {
    s.stack_drag = None;
    if let Some(v) = &mut s.masks.view {
        v.over = over;
    }
}

/// Closes the open layer's panel.
pub(crate) fn close_layer(s: &mut State) {
    set_layer(s, None);
}

/// Whether the panel shows the list of `tool`'s layers or one of them.
fn type_open(s: &State, tool: &str) -> bool {
    match crate::panel_view(s) {
        PanelView::LayerType(t) => t == tool,
        PanelView::Layer(id) => s.find_instance(id).is_some_and(|i| i.tool.0 == tool),
        _ => false,
    }
}

/// A layer type's cell of Edit Mask's bottom row: closes its list (back to the panel under it)
/// or its open layer, or lists the mask's layers of its type.
fn tap_layer_tool(s: &mut State, tool: &'static str) {
    if crate::panel_view(s) == PanelView::LayerType(tool) {
        set_over(s, None);
    } else if type_open(s, tool) {
        close_layer(s);
    } else {
        set_over(s, Some(Over::Type(tool)));
    }
}

// ── overlay ─────────────────────────────────────────────────────────

/// An adjustment is being dragged: the overlay would hide what it does.
fn adjusting(s: &State) -> bool {
    s.masks.screen() == Some(Screen::Adjust) && s.history.in_gesture()
}

/// The mask whose overlay belongs on the photo: the open screen's while its overlay is on, or
/// the editor's while its Masks panel is open.
fn overlay_mask(s: &State) -> Option<InstanceId> {
    let id = match &s.masks.view {
        Some(v) => v.overlay.then_some(v.mask)?,
        None => s
            .masks
            .peek
            .filter(|_| crate::panel_view(s) == PanelView::Masks)?,
    };
    find_stack(&s.rec.as_ref()?.stack, id).map(|m| m.id)
}

fn overlay_on(s: &State) -> bool {
    overlay_mask(s).is_some() && !adjusting(s) && !s.holding_original
}

/// Shows mask `id` in red over the editor's photo, or stops; one mask at a time.
fn toggle_peek(s: &mut State, id: InstanceId) {
    s.masks.peek = (s.masks.peek != Some(id)).then_some(id);
    s.masks.drop_answers();
}

/// The overlay image that belongs on screen now.
fn wanted_overlay(s: &State) -> Option<OverlayKey> {
    if !overlay_on(s) || s.open_in_flight || !s.has_preview {
        return None;
    }
    Some(OverlayKey {
        epoch: s.masks.epoch.load(Ordering::SeqCst),
        mask: overlay_mask(s)?,
        edit_rev: s.edit_rev,
        live_rev: s.masks.view.as_ref().map_or(0, |v| v.live_rev),
        long_edge: if s.history.in_gesture() {
            INTERACTIVE_LONG_EDGE as u32
        } else {
            PREVIEW_LONG_EDGE as u32
        },
    })
}

/// Renders mask `mask` as the red overlay of the whole frame, `long_edge` px on its long edge.
fn render_overlay(
    eng: &Engine,
    rec: &EditRecord,
    mask: InstanceId,
    long_edge: f32,
    binned: bool,
) -> Result<OverlayImage, String> {
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let scale = |long: f32| (long / frame.long_edge().max(1) as f32).min(1.0);
    let mut req = RenderRequest::full(scale(long_edge)).develop_at(scale(PREVIEW_LONG_EDGE));
    if binned {
        req = req.binned();
    }
    let (size, mask, _) = eng.render_mask(rec, mask, req).map_err(|e| e.to_string())?;
    let [r, g, b] = OVERLAY_RGB;
    let rgba = mask
        .iter()
        .flat_map(|m| {
            let a = (m.clamp(0.0, 1.0) * OVERLAY_ALPHA * 255.0).round() as u8;
            [r, g, b, a]
        })
        .collect();
    Ok(OverlayImage {
        w: size.w,
        h: size.h,
        rgba,
    })
}

/// Starts the overlay render that is missing. One at a time: while painting, each answer lands
/// and the next request carries everything painted meanwhile, so a slow render never starves.
fn request_overlay(s: &mut State) {
    let Some(key) = wanted_overlay(s) else { return };
    let Some(eng) = s.engine.clone() else { return };
    let m = &s.masks;
    if m.overlay_req.is_pending() || m.shown == Some(key) || m.failed == Some(key) {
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
    s.masks.requested = Some(key);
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
                let img = render_overlay(&eng, &rec, key.mask, key.long_edge as f32, binned)?;
                Ok(OverlayOut { key, img })
            },
            |e| e,
        )
    });
}

/// Shows `out` unless it is for another photo, mask or history step.
fn apply_overlay(s: &mut State, out: OverlayOut) -> bool {
    let epoch = s.masks.epoch.load(Ordering::SeqCst);
    if out.key.epoch != epoch || Some(out.key.mask) != overlay_mask(s) {
        return false;
    }
    s.masks.overlay_px.set(out.img.w, out.img.h, out.img.rgba);
    s.masks.shown = Some(out.key);
    // The record has moved on from what the pick's preview showed: this is the real thing.
    if s.masks
        .preview
        .is_some_and(|p| out.key.edit_rev > p.edit_rev)
    {
        s.masks.preview = None;
    }
    true
}

// ── an eyedropper pick's preview ────────────────────────────────────

/// Long edge (px) of the overlay previewing an eyedropper pick: rough, so it keeps up with the
/// finger.
const PICK_PREVIEW_LONG_EDGE: f32 = QUICK_LONG_EDGE;

/// The mask whose overlay previews a pick into mask layer `id`: its own, while Edit Mask is
/// open on it and the layer is on. The preview shows whether or not the overlay is turned on.
pub(crate) fn preview_mask(s: &State, id: InstanceId) -> Option<InstanceId> {
    let (m, l) = layer(s.rec.as_ref()?, id)?;
    (l.source.enabled && s.masks.open_mask() == Some(m.id)).then_some(m.id)
}

/// Whether the mask's own overlay is on screen, to replace a pick's preview once the pick lands.
pub(crate) fn overlay_follows(s: &State) -> bool {
    overlay_on(s)
}

/// Renders `rec`'s mask `mask` as a rough overlay, for [`show_preview`].
pub(crate) fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    mask: InstanceId,
    binned: bool,
) -> Result<OverlayImage, String> {
    render_overlay(eng, rec, mask, PICK_PREVIEW_LONG_EDGE, binned)
}

/// Shows `img`, what a pick would make of `mask`, in place of the overlay until the next
/// overlay of an edited record lands, or [`clear_preview`].
pub(crate) fn show_preview(s: &mut State, mask: InstanceId, img: OverlayImage) {
    if s.masks.open_mask() != Some(mask) {
        return;
    }
    s.masks.preview_px.set(img.w, img.h, img.rgba);
    s.masks.preview = Some(PreviewShown {
        mask,
        edit_rev: s.edit_rev,
    });
}

/// The `edit_rev` of the record a shown preview was made from.
pub(crate) fn preview_rev(s: &State) -> Option<u64> {
    Some(s.masks.preview?.edit_rev)
}

/// Puts the pick's preview away, back to the overlay of the record.
pub(crate) fn clear_preview(s: &mut State) {
    s.masks.preview = None;
}

/// The masks' share of `poll`; true when the view must be rebuilt.
pub(crate) fn poll(s: &mut State) -> bool {
    let mut changed = false;
    // The editor's overlay goes when its panel closes or its mask is gone.
    if s.masks.peek.is_some() && overlay_mask(s).is_none() {
        s.masks.peek = None;
        s.masks.drop_answers();
        changed = true;
    }
    if s.masks.view.is_none() && s.masks.peek.is_none() {
        return changed;
    }
    if s.masks
        .preview
        .is_some_and(|p| s.masks.open_mask() != Some(p.mask))
    {
        s.masks.preview = None;
        changed = true;
    }
    if let Some(r) = s.masks.overlay_req.take() {
        let requested = s.masks.requested.take();
        match r {
            Ok(out) => changed |= apply_overlay(s, out),
            Err(_) if s.gpu_lost() => {
                s.engine_lost();
                return true;
            }
            Err(e) => {
                // The overlay of the record a pick wrote will not come: put its preview away.
                if let (Some(k), Some(p)) = (requested, s.masks.preview)
                    && k.edit_rev > p.edit_rev
                {
                    s.masks.preview = None;
                    changed = true;
                }
                let current = wanted_overlay(s).map(|k| k.epoch);
                if requested.is_some_and(|k| Some(k.epoch) == current) {
                    s.masks.failed = requested;
                    s.show_toast(format!("Mask overlay failed: {e}"), ToastKind::Error);
                    changed = true;
                }
            }
        }
    }
    flush_stroke(s);
    request_overlay(s);
    changed
}

// ── positions ───────────────────────────────────────────────────────

/// Maps between the photo on screen and the frame an instance sees, through the geometry that
/// runs after it. It holds a record of only what that takes, so mapping a point on the UI
/// thread stays cheap whatever the stack and its strokes hold; it is valid while the stack's
/// geometry and the instance's place in it stay as they are.
pub(crate) struct Mapping {
    rec: EditRecord,
    id: InstanceId,
    /// The displayed frame, in Pt.
    frame: Rect,
}

impl Mapping {
    /// For a mask layer's source, or a tool in the stack or among a mask's adjustments, that
    /// is there or still `pending`.
    pub(crate) fn new(
        eng: &Engine,
        rec: &EditRecord,
        inst: &Instance,
        pending: Option<Place>,
    ) -> Option<Self> {
        let holds = |e: &StackEntry| match (e, pending) {
            (_, Some(Place::Stack)) => false,
            (e, Some(Place::Mask(id))) => e.id() == id,
            (StackEntry::Tool(i), None) => i.id == inst.id,
            (StackEntry::Masked(m), None) => {
                m.mask.layers.iter().any(|l| l.source.id == inst.id)
                    || find_entry(&m.entries, inst.id)
            }
        };
        let at = match pending {
            Some(Place::Stack) => eng.insert_index(rec, &inst.tool),
            _ => rec.stack.iter().position(holds)?,
        };
        let mut stand_in = inst.clone();
        for v in stand_in.params.0.values_mut() {
            if let ParamValue::Strokes(s) = v {
                s.clear();
            }
        }
        let stand_in = match layer(rec, inst.id) {
            Some((m, _)) => StackEntry::Masked(MaskStack {
                id: m.id,
                name: None,
                enabled: true,
                mask: Mask {
                    layers: vec![MaskLayer {
                        source: stand_in,
                        combine: Combine::Add,
                        density: 1.0,
                        invert: false,
                    }],
                    ..Mask::default()
                },
                opacity: 1.0,
                entries: Vec::new(),
            }),
            None => StackEntry::Tool(stand_in),
        };
        let geometry = |entries: &[StackEntry]| -> Vec<StackEntry> {
            let is_geometry = |e: &&StackEntry| match e {
                StackEntry::Tool(i) => eng
                    .registry()
                    .tool(&i.tool)
                    .is_some_and(|d| matches!(d.kind, ToolKind::Geometry(_))),
                StackEntry::Masked(_) => false,
            };
            entries.iter().filter(is_geometry).cloned().collect()
        };
        let mut map = EditRecord::new(rec.source.clone());
        map.raw = rec.raw.clone();
        map.stack = geometry(&rec.stack[..at]);
        map.stack.push(stand_in);
        map.stack.extend(geometry(&rec.stack[at..]));
        let long = eng.source_size(&map).ok()?.long_edge().max(1) as f32;
        let px = eng.render_size(&map, RenderRequest::full(1.0)).ok()?;
        Some(Self {
            rec: map,
            id: inst.id,
            frame: Rect::from_size(px.w as f32 / long, px.h as f32 / long),
        })
    }

    /// The position in the instance's frame under a point of the photo shown at `img`.
    pub(crate) fn to_tool(&self, eng: &Engine, at: [f32; 2], img: [f32; 4]) -> Option<Pt> {
        if img[2] <= 0.0 || img[3] <= 0.0 {
            return None;
        }
        let p = Pt::new(
            (at[0] - img[0]) / img[2] * self.frame.width(),
            (at[1] - img[1]) / img[3] * self.frame.height(),
        );
        let p = eng.screen_to_tool(&self.rec, self.id, p).ok()?;
        (p.x.is_finite() && p.y.is_finite()).then_some(p)
    }

    fn to_screen(&self, p: Pt, img: [f32; 4]) -> [f32; 2] {
        widgets::image_to_local(p, self.frame, img)
    }

    /// The layer's handles in points of a stage showing the photo at `img`.
    fn handles(&self, eng: &Engine, img: [f32; 4]) -> Vec<(String, [f32; 2])> {
        let handles = eng.handles(&self.rec, self.id).unwrap_or_default();
        handles
            .into_iter()
            .map(|h| (h.id, self.to_screen(h.at, img)))
            .collect()
    }
}

fn layer_mapping(s: &State) -> Option<Mapping> {
    let (_, l, _) = current_layer(s)?;
    Mapping::new(s.engine.as_ref()?, s.rec.as_ref()?, &l.source, None)
}

/// Whether entry `id` is among `entries` or inside a mask there.
fn find_entry(entries: &[StackEntry], id: InstanceId) -> bool {
    entries.iter().any(|e| match e {
        _ if e.id() == id => true,
        StackEntry::Masked(m) => find_entry(&m.entries, id),
        StackEntry::Tool(_) => false,
    })
}

/// Writes a change of the open mask mid-gesture. With the overlay on it hides the photo's own
/// change, so only the overlay is rendered; the gesture's last edit renders the photo.
fn edit_live(s: &mut State, f: impl FnOnce(&mut EditRecord)) {
    if !overlay_on(s) {
        s.edit(Quality::Interactive, f);
        return;
    }
    if let Some(rec) = &mut s.rec {
        s.history.before_edit(rec);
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
fn tool_length(
    map: &Mapping,
    eng: &Engine,
    at: [f32; 2],
    radius: f32,
    img: [f32; 4],
) -> Option<f32> {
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
    let Ok(ctx) = eng.tool_ctx(&map.rec, map.id) else {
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
    let layer = map.id;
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
        .is_some_and(|v| v.place == Some(map.id));
    if hit.is_none() && !place {
        return false;
    }
    let Some((_, l, def)) = current_layer(s) else {
        return false;
    };
    let (Some(callback), Ok(ctx)) = (def.callbacks.drag.clone(), eng.tool_ctx(&map.rec, map.id))
    else {
        return false;
    };
    let start = l.source.params.clone();
    let (id, at) = match hit.map(|i| handles[i].clone()) {
        Some((id, at)) => (Some(id), at),
        None => (None, [d.x, d.y]),
    };
    let layer = map.id;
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
    let slop = if h.id.is_some() {
        2.0
    } else {
        PHOTO_TOUCH_SLOP
    };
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

// ── view ────────────────────────────────────────────────────────────

/// A screen's header: back, the mask's name, undo and redo, the overlay, and the adjustments
/// or Edit Mask's "more" menu.
pub(crate) fn header(s: &State, screen: Screen) -> El {
    let t = tok::theme(true);
    let m = current(s);
    let overlay = s.masks.view.as_ref().is_some_and(|v| v.overlay);
    let r = row()
        .key("mask-header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .child(
            header_button(s, "mask-back", "ui:back", "Back to the editor", false).on_press(
                |s: &mut State| {
                    leave(s);
                },
            ),
        )
        .child(
            text(
                m.zip(s.rec.as_ref())
                    .map(|(m, rec)| mask_title(rec, m.id))
                    .unwrap_or_default(),
            )
            .key("mask-title")
            .font(type_::TITLE)
            .color(t.text)
            .grow(1.0)
            .min_w(0.0)
            .px(4.0)
            .truncate()
            .role("heading"),
        )
        .children(history::buttons(s))
        .child(switch_screen_button(s, screen))
        .child(
            header_button(
                s,
                "mask-overlay-toggle",
                "ui:overlay",
                "Mask overlay",
                overlay,
            )
            .role("switch")
            .checked(overlay)
            .on_press(|s: &mut State| {
                if let Some(v) = &mut s.masks.view {
                    v.overlay = !v.overlay;
                }
            }),
        );
    if screen == Screen::Adjust {
        return r.child(crate::stack_button(s, "Adjustments"));
    }
    r.child(
        header_button(s, "mask-more", "ui:more", "More", false)
            .has_popup(HasPopup::Menu)
            .on_press(|s: &mut State| set_menu(s, Some(Menu::More))),
    )
}

/// The header button to the mask's other screen, opened as from the Masks list.
fn switch_screen_button(s: &State, screen: Screen) -> El {
    let (key, icon_id, label, other) = match screen {
        Screen::Mask => (
            "mask-switch-adjust",
            "ui:raw",
            "Edit adjustments",
            Screen::Adjust,
        ),
        Screen::Adjust => ("mask-switch-mask", "ui:mask", "Edit mask", Screen::Mask),
    };
    header_button(s, key, icon_id, label, false).on_press(move |s: &mut State| {
        if let Some(mask) = s.masks.open_mask() {
            open(s, other, mask);
        }
    })
}

fn set_menu(s: &mut State, menu: Option<Menu>) {
    if let Some(v) = &mut s.masks.view {
        v.menu = menu;
    }
}

/// Edit Mask's bottom row: the Layers cell, then a cell per layer type, as the editor has one
/// per tool.
pub(crate) fn layer_row(s: &State, eng: &Engine, bottom: f32) -> El {
    let layers = current(s).map_or(&[][..], |m| &m.mask.layers);
    let over = s.masks.view.as_ref().and_then(|v| v.over);
    let list = over == Some(Over::Layers);
    let mut cells = row()
        .w_full()
        .h(crate::TOOL_ROW_H)
        .px(4.0)
        .center_y()
        .justify_between()
        .child(
            tool_cell(
                s,
                "mask-layers".into(),
                "ui:stack",
                "Layers",
                "Layers",
                list,
            )
            .on_press(move |s: &mut State| set_over(s, (!list).then_some(Over::Layers))),
        );
    for tool in LAYER_TOOLS {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        let active = type_open(s, tool);
        let key = format!("layer-tool-{}", def.id);
        let cell = tool_cell(s, key, &def.id.0, tool_label(def), &def.name, active)
            .on_press(move |s: &mut State| tap_layer_tool(s, tool));
        let in_mask = layers.iter().any(|l| l.source.tool == def.id);
        cells = cells.child(if in_mask && !active {
            cell.child(crate::in_use_dot(&def.id))
        } else {
            cell
        });
    }
    crate::bottom_row("mask-row", cells, bottom)
}

/// A screen's layers over the photo: the overlay, then the open layer's drawing and its input,
/// or the open adjustment's.
pub(crate) fn canvas(s: &State, lay: &StageLayout, showing_original: bool) -> Option<(El, El)> {
    let v = s.masks.view.as_ref()?;
    // Until the photo shows the final crop, nothing on it maps right.
    if s.base_crop_view != crate::crop_view(s) {
        return Some((full(el()), full(el())));
    }
    let mut visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    // An open adjustment's own handles take the photo, as in the editor.
    if v.screen == Screen::Adjust {
        let (drawn, input) = crate::tool_canvas(s, lay, showing_original)
            .unwrap_or_else(|| (full(el()), full(el())));
        return Some((visuals.child(drawn), input));
    }
    let aspect = lay.aspect;
    let input = full(el().key("mask-input")).a11y_hidden();
    let open = matches!(crate::panel_view(s), PanelView::Layer(_));
    let Some((_, l, def)) = current_layer(s).filter(|_| open) else {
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
    } else {
        full(el())
    };
    Some((visuals, input))
}

/// The editor's layers over the photo while its Masks panel shows a mask in red.
pub(crate) fn editor_canvas(s: &State, lay: &StageLayout) -> Option<(El, El)> {
    if s.masks.view.is_some() || overlay_mask(s).is_none() {
        return None;
    }
    // Until the photo shows the final crop, the overlay would not line up with it.
    if s.base_crop_view != crate::crop_view(s) {
        return None;
    }
    let visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    Some((visuals, full(el())))
}

/// Fills the stage.
pub(crate) fn full(e: El) -> El {
    e.absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .transition(Transition::none())
}

/// The overlay image to show now: a pick's preview (overlay on or off), or the mask's own.
fn overlay_shown(s: &State) -> Option<&Pixels> {
    if let Some(p) = s.masks.preview
        && s.masks.open_mask() == Some(p.mask)
        && !s.holding_original
    {
        return Some(&s.masks.preview_px);
    }
    let mask = overlay_mask(s).filter(|_| overlay_on(s))?;
    (s.masks.shown?.mask == mask).then_some(&s.masks.overlay_px)
}

/// [`overlay_shown`] as RGBA.
#[cfg(test)]
pub(crate) fn overlay_rgba(s: &State) -> Option<(u32, u32, Vec<u8>)> {
    overlay_shown(s)?.to_rgba()
}

/// The mask in red, on the photo's own rectangle.
fn overlay_layer(s: &State, lay: &StageLayout) -> El {
    let host = full(el().key("mask-overlay-host")).a11y_hidden();
    let Some(px) = overlay_shown(s) else {
        return host;
    };
    let [x, y, w, h] = lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect);
    host.child(
        el().key("mask-overlay")
            .absolute(x, y)
            .size(w, h)
            .pixels(px)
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
    let host = full(el().key("brush-circle-host"))
        .clip_soft(0.0)
        .a11y_hidden();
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

/// A list panel's header: its title, an add button, and the close button.
fn list_header(s: &State, key: &str, title: &str, add: Option<El>, close: fn(&mut State)) -> El {
    let title = text(title.to_string())
        .font(type_::SECTION)
        .color(tok::theme(true).text_secondary)
        .grow(1.0)
        .min_w(0.0)
        .truncate();
    row()
        .key(format!("{key}-header"))
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(title)
        .children(add)
        .child(panel_close(s, &format!("{key}-close"), "Close panel").on_press(close))
}

fn note(msg: &str) -> El {
    text(msg.to_string())
        .font(type_::BODY)
        .color(tok::theme(true).text_secondary)
        .wrap()
}

/// A row's main part: icon, name and a small second line, pressable when it is a `button`.
/// The name of `renames` is a [`crate::rename::name_button`]: tapping it renames `renames`
/// rather than pressing the row.
fn row_main(
    s: &State,
    icon_id: &str,
    name: String,
    detail: &str,
    enabled: bool,
    button: bool,
    renames: InstanceId,
) -> El {
    let t = tok::theme(true);
    let mut names = col().grow(1.0).min_w(0.0).justify_center().child(
        row()
            .w_full()
            .child(crate::rename::name_button(s, renames, name.clone(), enabled).h(NAME_LINE_H)),
    );
    if !detail.is_empty() {
        names = names.child(
            text(detail.to_string())
                .font(type_::LABEL)
                .color(t.text_secondary)
                .pl(4.0)
                .truncate(),
        );
    }
    let r = row()
        .grow(1.0)
        .min_w(0.0)
        .h(STACK_ROW_H)
        .gap(2.0)
        .center_y()
        .child(icon(s, icon_id, 20.0));
    if !button {
        return r.child(names);
    }
    // The name stays reachable for accessibility: it is its own (rename) button.
    r.radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(if detail.is_empty() {
            name
        } else {
            format!("{name}, {detail}")
        })
        .child(names)
}

/// The name line of a two-line row, its rename button's height.
const NAME_LINE_H: f32 = 26.0;

/// An icon button that is on or off, filled while on.
fn switch_button(s: &State, key: String, icon_id: &str, label: &str, on: bool) -> El {
    entry_button(s, key, icon_id, label)
        .role("switch")
        .checked(on)
        .fill(if on {
            tok::theme(true).control_off
        } else {
            Color::TRANSPARENT
        })
}

fn toggle_button(s: &State, id: InstanceId, enabled: bool, label: &str) -> El {
    entry_button(
        s,
        format!("toggle-{}", id.0),
        if enabled { "ui:on" } else { "ui:off" },
        label,
    )
    .on_press(move |s: &mut State| crate::toggle_entry(s, id))
}

/// The editor's Masks panel: the masks of the stack, last applied first, and adding one.
pub(crate) fn list_panel(s: &State, rec: &EditRecord) -> El {
    let add = |s: &mut State| {
        add_mask(s);
    };
    let mut list = col()
        .key("panel-masks")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(list_header(
            s,
            "masks",
            "Masks",
            Some(panel_button(s, "mask-add".into(), "ui:add", "Add mask").on_press(add)),
            |s| s.masks_open = false,
        ));
    let mut any = false;
    let names = shown_names(rec, None);
    for m in mask_list(rec) {
        any = true;
        let id = m.id;
        let name = names
            .iter()
            .find_map(|(i, n)| (*i == id).then(|| n.clone()))
            .unwrap_or_default();
        let detail = match m.mask.layers.len() {
            0 => "Empty".to_string(),
            1 => "1 layer".to_string(),
            n => format!("{n} layers"),
        };
        let button = |key: &str, ic, label: &str, screen| {
            entry_button(
                s,
                format!("{key}-{}", id.0),
                ic,
                &format!("{label} of {name}"),
            )
            .on_press(move |s: &mut State| open(s, screen, id))
        };
        list = list.child(
            entry_row(format!("mask-{}", id.0), false)
                .pl(8.0)
                .child(
                    row_main(s, "ui:mask", name.clone(), &detail, m.enabled, false, id)
                        .key(format!("mask-info-{}", id.0)),
                )
                .child(toggle_button(
                    s,
                    id,
                    m.enabled,
                    &format!("Show or hide {name}"),
                ))
                .child(
                    switch_button(
                        s,
                        format!("mask-overlay-{}", id.0),
                        "ui:overlay",
                        &format!("Show {name} in red"),
                        s.masks.peek == Some(id),
                    )
                    .on_press(move |s: &mut State| toggle_peek(s, id)),
                )
                // The pencil means rename; the edit buttons show the screens they open.
                .child(button(
                    "mask-edit",
                    "ui:mask",
                    "Edit the mask",
                    Screen::Mask,
                ))
                .child(button(
                    "mask-adjust",
                    "ui:raw",
                    "Edit the adjustments",
                    Screen::Adjust,
                )),
        );
    }
    if !any {
        list = list.child(note(
            "No masks yet. Add one to adjust only part of the photo.",
        ));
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

/// The button inverting a layer.
fn invert_button(s: &State, l: &MaskLayer, name: &str) -> El {
    let id = l.source.id;
    let label = format!("Invert {name}");
    switch_button(
        s,
        format!("layer-invert-{}", id.0),
        "ui:invert",
        &label,
        l.invert,
    )
    .on_press(move |s: &mut State| {
        edit_layer(s, id, Quality::Final, |l| l.invert = !l.invert);
    })
}

/// The open mask's layers in the order they apply, and the settings of the mask as a whole.
pub(crate) fn layers_panel(
    s: &State,
    eng: &Engine,
    rec: &EditRecord,
    k: &Kit,
    width: f32,
    scale: f32,
) -> El {
    let Some(m) = current(s) else { return col() };
    let open = s.masks.view.as_ref().and_then(|v| v.layer);
    let mut list = col()
        .key("panel-layers")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(list_header(
            s,
            "layers",
            "Layers · apply top to bottom",
            None,
            |s| set_over(s, None),
        ));
    let n = m.mask.layers.len();
    if n == 0 {
        list = list.child(note("This mask has no layers, so it selects nothing."));
    }
    let drag = s.stack_drag;
    for (i, l) in m.mask.layers.iter().enumerate() {
        let id = l.source.id;
        let name = instance_name(eng, rec, &l.source);
        let pitches = crate::uniform_pitches(n);
        let handle = reorder_handle(drag, id, i, n - 1, pitches, &name, move |s, to| {
            move_layer(s, i, to)
        });
        let detail = combine_name(l.combine);
        let r = entry_row(format!("layer-{}", id.0), open == Some(id))
            .child(handle)
            .child(
                row_main(
                    s,
                    &l.source.tool.0,
                    name.clone(),
                    detail,
                    l.source.enabled,
                    true,
                    id,
                )
                .key(format!("layer-open-{}", id.0))
                .on_press(move |s: &mut State| open_layer(s, id)),
            )
            .child(invert_button(s, l, &name))
            .child(toggle_button(
                s,
                id,
                l.source.enabled,
                &format!("Enable or disable {name}"),
            ))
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
    crate::panel_content_transition(list.child(whole_mask(s, m, k, width, scale)))
}

/// The panel of the open layer: the editor's tool panel on its source, with how the layer
/// joins the mask.
pub(crate) fn layer_panel(s: &State, id: InstanceId, k: &Kit, width: f32, scale: f32) -> El {
    let Some((m, l, def)) = current_layer(s).filter(|(_, l, _)| l.source.id == id) else {
        return col();
    };
    let layers = &m.mask.layers;
    let at = layers.iter().position(|l| l.source.id == id);
    let first = at.is_some_and(|i| always_adds(layers, i));
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        state: s,
    };
    let mut c = col()
        .key(format!("panel-layer-{}", id.0))
        .w_full()
        .child(instance_header(s, def, &l.source))
        .child(
            row()
                .w_full()
                .gap(4.0)
                .child(el().grow(1.0).min_w(0.0).child(combine_control(
                    &format!("combine-{}", id.0),
                    l.combine,
                    first,
                    move |s, combine| {
                        edit_layer(s, id, Quality::Final, |l| l.combine = combine);
                    },
                )))
                .child(invert_button(s, l, &def.name)),
        );
    if first {
        c = c.child(
            text("The first layer always adds.")
                .font(type_::LABEL)
                .color(tok::theme(true).text_secondary),
        );
    }
    // Erase is switched while painting, so it comes first; the color picker is tall, so last.
    let mut specs: Vec<_> = def.params.iter().filter(|p| !p.hidden).collect();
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
            (
                ParamKind::Float {
                    default, min, max, ..
                },
                ParamValue::Float(x),
            ) if def.callbacks.stroke.is_some() && spec.key == "size" => {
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
                    None,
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
    crate::panel_content_transition(c)
}

/// The open mask's layers of one type, and adding one.
pub(crate) fn type_panel(s: &State, eng: &Engine, rec: &EditRecord, tool: &'static str) -> El {
    let (Some(m), Some(def)) = (current(s), eng.registry().tool(&ToolId::new(tool))) else {
        return col();
    };
    let add = panel_button(
        s,
        "layer-type-add".into(),
        "ui:add",
        &format!("Add {}", def.name),
    )
    .on_press(move |s: &mut State| add_layer(s, &ToolId::new(tool)));
    let mut list = col()
        .key("panel-layer-type")
        .w_full()
        .gap(STACK_ROW_GAP)
        .child(list_header(s, "layer-type", &def.name, Some(add), |s| {
            set_over(s, None)
        }));
    let open = s.masks.view.as_ref().and_then(|v| v.layer);
    let mut any = false;
    for l in m.mask.layers.iter().filter(|l| l.source.tool.0 == tool) {
        any = true;
        let id = l.source.id;
        let name = instance_name(eng, rec, &l.source);
        let detail = combine_name(l.combine);
        list = list.child(
            entry_row(format!("type-layer-{}", id.0), open == Some(id))
                .pl(8.0)
                .child(
                    row_main(s, tool, name.clone(), detail, l.source.enabled, true, id)
                        .key(format!("type-open-{}", id.0))
                        .on_press(move |s: &mut State| open_layer(s, id)),
                )
                .child(toggle_button(
                    s,
                    id,
                    l.source.enabled,
                    &format!("Show or hide {name}"),
                ))
                .child(
                    entry_button(
                        s,
                        format!("type-delete-{}", id.0),
                        "ui:remove",
                        &format!("Delete {name}"),
                    )
                    .on_press(move |s: &mut State| delete_layer(s, id)),
                ),
        );
    }
    if !any {
        list = list.child(note(&format!(
            "This mask has no {} layers yet. Tap + to add one.",
            def.name
        )));
    }
    crate::panel_content_transition(list)
}

/// What applies to the mask as a whole: inverting it, and its feather.
fn whole_mask(s: &State, m: &MaskStack, k: &Kit, width: f32, scale: f32) -> El {
    let feather = m.mask.modifiers.iter().find(|i| i.tool.0 == FEATHER_TOOL);
    let mut c = col().key("whole-mask").w_full().pt(6.0).child(
        text("Whole mask")
            .font(type_::SECTION)
            .color(tok::theme(true).text_secondary)
            .h(SECTION_H),
    );
    if let Some(inst) = feather
        && let Some(def) = s
            .engine
            .as_ref()
            .and_then(|e| e.registry().tool(&inst.tool))
    {
        let ctl = Ctl {
            k,
            id: inst.id,
            width,
            scale,
            state: s,
        };
        c = c.children(ctl.tool_params(def, inst));
    }
    let pill = |key: &str, label, on: bool| {
        pill_button(key.into(), label, on)
            .role("switch")
            .checked(on)
    };
    c.child(
        row()
            .w_full()
            .gap(8.0)
            .child(
                pill("mask-invert", "Invert", m.mask.invert).on_press(|s: &mut State| {
                    edit_mask(s, Quality::Final, |m| m.mask.invert = !m.mask.invert);
                }),
            )
            .child(
                pill("mask-feather-toggle", "Feather", feather.is_some()).on_press(toggle_feather),
            ),
    )
}

// ── menus ───────────────────────────────────────────────────────────

/// The header's "more" menu, while it is open.
pub(crate) fn menu(s: &State) -> Option<[El; 2]> {
    let v = s.masks.view.as_ref()?;
    let t = tok::theme(true);
    let (title, mut items) = match v.menu? {
        Menu::More => (
            "Mask",
            vec![
                menu_item(s, "mask-duplicate", "ui:add", "Duplicate").on_press(|s: &mut State| {
                    set_menu(s, None);
                    duplicate_mask(s);
                }),
                menu_item(s, "mask-rename", "ui:edit", "Rename").on_press_tx(
                    |s: &mut State, tx| {
                        set_menu(s, None);
                        if let Some(mask) = s.masks.open_mask() {
                            let now = tx.clock().max(s.clock);
                            crate::rename::open(s, mask, now);
                        }
                    },
                ),
                menu_item(s, "mask-delete", "ui:remove", "Delete").on_press(delete_mask),
            ],
        ),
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
    Some(modal_layers("mask-menu", 0.45, card, [0.0; 2]))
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

/// The first-layer warning ([`Confirm`]), when a layer change waits for it: a modal card
/// saying which layer will act as Add, a "Don't show again" checkbox, and Cancel / OK.
pub(crate) fn first_layer_dialog(s: &State) -> Option<[El; 2]> {
    let c = s.masks.confirm.as_ref()?;
    let t = tok::theme(true);
    let accent = tok::accent(0, true);
    let title = "Layer will act as Add";
    let message = format!(
        "\u{201c}{}\u{201d} will act as Add because it becomes the first visible layer.",
        c.layer
    );
    let box_ = el()
        .size(22.0, 22.0)
        .radius(6.0)
        .center()
        .fill(if c.dont_show {
            accent
        } else {
            Color::TRANSPARENT
        })
        .border(
            2.0,
            if c.dont_show {
                accent
            } else {
                t.text_secondary
            },
        )
        .children(c.dont_show.then(|| icon(s, "ui:check", 16.0)))
        .a11y_hidden();
    let checkbox = row()
        .key("first-layer-dont-show")
        .h(48.0)
        .px(4.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("checkbox")
        .checked(c.dont_show)
        .label("Don't show again")
        .child(box_)
        .child(
            text("Don't show again")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| {
            if let Some(c) = &mut s.masks.confirm {
                c.dont_show = !c.dont_show;
            }
        });
    let card = col()
        .key("first-layer-dialog")
        .role("dialog")
        .label(title)
        .w_full()
        .max_w(360.0)
        .padding(20.0)
        .gap(12.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            cancel_first_layer_dialog(s);
        })
        .child(text(title).font(type_::TITLE).color(t.text).role("heading"))
        .child(
            text(message)
                .key("first-layer-message")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        )
        .child(checkbox)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .justify_end()
                .child(
                    value_entry::dialog_button("first-layer-cancel", "Cancel", false).on_press(
                        |s: &mut State| {
                            cancel_first_layer_dialog(s);
                        },
                    ),
                )
                .child(
                    value_entry::dialog_button("first-layer-ok", "OK", true)
                        .default_button()
                        .on_press(confirm_first_layer),
                ),
        );
    Some(crate::modal_layers("first-layer", 0.55, card, [0.0; 2]))
}

// ── development scene ───────────────────────────────────────────────

/// [`crate::scene_photo`]'s mask states (`PRISM_SNAP_MASKS`): the Masks panel (`list`, `empty`),
/// Edit Mask on two layers (`brush`, `layers` with their list open, `menu`) or one (`radial`,
/// `linear`, `color`), or Edit Adjustments (`adjust`), on masks built for it. The caller renders
/// the preview, then [`scene_overlay`] the overlay.
pub(crate) fn scene(s: &mut State, mode: &str) {
    if mode == "empty" {
        return crate::tap_masks(s);
    }
    let set = |s: &mut State, key: &str, v: ParamValue| {
        if let Some(id) = s.masks.view.as_ref().and_then(|v| v.layer) {
            let path = [Seg::Key(key.into())];
            crate::set_param_value(s, id, &path, v, Quality::Final);
        }
    };
    let tool = |name: &str| ToolId::new(&format!("builtin.mask.{name}"));
    let Some(mask) = add_mask(s) else { return };
    open(s, Screen::Mask, mask);
    match mode {
        "radial" | "linear" | "color" => add_layer(s, &tool(mode)),
        _ => {
            add_layer(s, &tool("radial"));
            add_layer(s, &tool("brush"));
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
        "layers" => set_over(s, Some(Over::Layers)),
        "menu" => set_menu(s, Some(Menu::More)),
        "list" => {
            if let Some(second) = add_mask(s) {
                open(s, Screen::Mask, second);
                add_layer(s, &tool("linear"));
            }
            leave(s);
        }
        "adjust" => {
            open(s, Screen::Adjust, mask);
            crate::add_tool(s, &ToolId::new("builtin.basic"));
        }
        _ => {}
    }
}

/// The scene's overlay, rendered on the spot.
pub(crate) fn scene_overlay(s: &mut State) {
    if let (Some(key), Some(eng), Some(rec)) = (wanted_overlay(s), s.engine.clone(), s.rec.clone())
        && let Ok(img) = render_overlay(&eng, &rec, key.mask, key.long_edge as f32, false)
    {
        apply_overlay(s, OverlayOut { key, img });
    }
}

#[cfg(test)]
#[path = "masks_tests.rs"]
pub(crate) mod tests;
