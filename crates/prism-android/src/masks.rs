//! Mask mode, Lightroom's model: one mode over the photo in which what is selected decides what
//! the bottom shows. A slim bar over the top of the photo picks a top-level mask, and its +
//! makes one; it never expands. Masks nested in a mask's adjustments are reached from the stack.
//! With no mask, the bar is all there is: no bottom row, no panel.
//! With a mask selected, the bottom is the editor's tool row and panels writing to that mask's
//! adjustments ([`crate::Place::Mask`]), led by the Layers cell: its panel holds the mask's
//! Hide / Show, Invert and Feather switch over its layer list. Only one panel shows at a time.
//! With a layer selected (its row's edit button), the bottom is that layer's panel and the layer
//! takes the photo's one-finger input. A new mask is always made with its first layer, and a new
//! layer always adds; both pick their type in the type dialog. The mask shows in red over the
//! photo: briefly after it is selected or what it selects changes (not its adjustments), always
//! while a layer is selected or the overlay is pinned on. While a mask is selected, a pin on the
//! photo marks each top-level mask, and holding the photo shows it without that mask.
//!
//! The selected layer takes the photo's one-finger input: a brush paints and a gradient's
//! handles are dragged; two fingers always zoom and pan. Positions go through [`Mapping`] so
//! they hold under crop, rotation and zoom.

use crate::{
    Ctl, HEADER_H, INTERACTIVE_LONG_EDGE, PANEL_HEADER_H, PHOTO_TOUCH_SLOP, PREVIEW_LONG_EDGE,
    PanelParts, PanelView, Place, QUICK_LONG_EDGE, Quality, STACK_ROW_GAP, STACK_ROW_H, Seg,
    StageLayout, State, ToastKind, close_panels, entry_button, entry_row, eyedropper,
    guard, header_button, history, icon, instance_header, instance_name, modal_layers,
    reorder_handle, reorder_row, segment_button, segmented_control, tool_cell, tool_label,
    value_entry, widgets,
};
use prism_core::edit::{Combine, EditRecord, InstanceId, Mask, MaskLayer, MaskStack, StackEntry};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue, Stroke, Unit};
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
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hasher};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// The layer types a mask offers, in the type dialog's order.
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
/// How long (seconds) the overlay shows after a mask is selected or what it selects changes.
pub(crate) const FLASH_SECS: f64 = 0.8;
/// Screen points a finger moves before its stroke gets another point.
const STROKE_POINT_GAP: f32 = 1.0;
/// A second finger landing this soon (seconds) after the first drops the stroke it began.
const STROKE_CANCEL_SECS: f64 = 0.3;
/// Travel (points) before a stroke shows, so that the first finger of a pinch paints nothing.
const STROKE_SLOP: f32 = 4.0;
/// Long edge (px) of the renders that find a mask's pin.
const PIN_LONG_EDGE: f32 = QUICK_LONG_EDGE;

/// Mask mode's state, inside [`State`].
pub(crate) struct Masks {
    view: Option<View>,
    overlay_req: Latest<Result<OverlayOut, String>>,
    /// Raised whenever answers still in flight stop being wanted: another photo or mask, an
    /// undo, or leaving.
    epoch: Arc<AtomicU64>,
    /// The overlay image; `shown` says what it holds.
    overlay_px: Pixels,
    /// What `overlay_px` holds, what is being rendered (and the `edit_rev` it is rendered
    /// from), and what could not be.
    shown: Option<OverlayKey>,
    requested: Option<(OverlayKey, u64)>,
    failed: Option<OverlayKey>,
    /// The selected mask's [`mask_content`], and the `edit_rev` and mask it was worked out
    /// for: worked out once per edit, not once per look.
    content: std::cell::Cell<Option<(u64, InstanceId, u64)>>,
    /// A rough overlay of what an eyedropper pick under the finger would make of the mask
    /// (see [`show_preview`]); while set it is shown instead of `overlay_px`, even with the
    /// overlay turned off.
    preview: Option<PreviewShown>,
    preview_px: Pixels,
    /// Where the brush circle is, moved without rebuilding the view.
    cursor: Live<[f32; 2]>,
    /// A layer change waiting for the first-layer warning's answer.
    confirm: Option<Confirm>,
    /// Where each mask's pin is ([`pin_at`]), by mask.
    pins: HashMap<InstanceId, Pin>,
    /// What each top-level mask's pin depends on now, and the record that was worked out from
    /// (`edit_rev`, `open_gen`).
    pin_keys: Vec<PinKey>,
    pin_keys_of: Option<(u64, u64)>,
    pin_req: Latest<Result<Pin, String>>,
    /// The pin `pin_req` is rendering.
    pin_asked: Option<PinKey>,
    /// The masks whose pins were rendered, in order.
    #[cfg(test)]
    pin_log: Vec<InstanceId>,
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
            overlay_req: Latest::default(),
            epoch: Arc::new(AtomicU64::new(0)),
            overlay_px: Pixels::new(),
            shown: None,
            requested: None,
            failed: None,
            content: std::cell::Cell::new(None),
            preview: None,
            preview_px: Pixels::new(),
            cursor: Live::new([0.0, 0.0]),
            confirm: None,
            pins: HashMap::new(),
            pin_keys: Vec::new(),
            pin_keys_of: None,
            pin_req: Latest::default(),
            pin_asked: None,
            #[cfg(test)]
            pin_log: Vec::new(),
        }
    }
}

/// What Mask mode edits: the mask's adjustments, or one of its layers (by its source).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selected {
    Mask,
    Layer(InstanceId),
}

/// What the type dialog's choice makes: a new mask holding that layer, or a layer adding to
/// the selected mask (its layer panel changes how it joins).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picker {
    Create,
    Join,
}

/// The overlay's brief showing after a mask is selected or what it selects changes.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Flash {
    Off,
    /// Starts at the next poll, which knows the time.
    Pending,
    Until(f64),
}

/// Mask mode.
struct View {
    /// The selected mask; `None` only while there is no mask (the bar's + makes one).
    mask: Option<InstanceId>,
    selected: Selected,
    /// The type dialog is open.
    picker: Option<Picker>,
    /// The overlay is pinned on.
    overlay: bool,
    flash: Flash,
    /// The `edit_rev` the last flash answered, and what the selected mask selected then
    /// ([`selection`]): a later change of that flashes again, an edit of its adjustments not.
    seen_rev: u64,
    seen: Option<(Mask, bool)>,
    /// The mask whose actions menu is open.
    menu: Option<InstanceId>,
    stroke: Option<LiveStroke>,
    handle: Option<HandleDrag>,
    /// A gradient just added: a drag on the photo places it.
    place: Option<InstanceId>,
    /// Counts mask edits that skip the photo render (see [`edit_live`]).
    live_rev: u64,
    /// The Layers panel is open (the Layers cell): the selected mask's switches and layers.
    layers: bool,
    /// The whole-mask feather's panel is open, reached from the Layers panel and going back to
    /// it.
    feather: bool,
    /// The mask whose thumbnail the bar last scrolled into view.
    revealed: Option<InstanceId>,
}

/// Everything an overlay image depends on: the mask's content ([`mask_content`]), not the
/// whole record, so an edit leaving the mask as it was (hiding it, an adjustment) reuses the
/// overlay on screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverlayKey {
    epoch: u64,
    mask: InstanceId,
    content: u64,
    live_rev: u64,
    long_edge: u32,
}

impl OverlayKey {
    /// `self` shows the same mask as `other`, at whatever size.
    fn same(self, other: OverlayKey) -> bool {
        OverlayKey {
            long_edge: other.long_edge,
            ..self
        } == other
    }
}

struct OverlayOut {
    key: OverlayKey,
    /// The `edit_rev` of the record it was rendered from.
    edit_rev: u64,
    img: OverlayImage,
}

/// A mask as its red overlay, one RGBA pixel per mask value.
pub(crate) struct OverlayImage {
    w: u32,
    h: u32,
    rgba: Vec<u8>,
}

/// Everything a mask's pin depends on: the photo, and a hash of the mask's own content, the
/// geometry, and for a mask that reads the photo's pixels what runs before it ([`pin_key`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PinKey {
    mask: InstanceId,
    content: u64,
    open_gen: u64,
}

/// A mask's pin: where it sits on the photo (0..1 of the shown frame), when the mask selects
/// anything, as of `key`.
#[derive(Clone, Copy, Debug)]
struct Pin {
    key: PinKey,
    at: Option<[f32; 2]>,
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
    /// Mask mode is open.
    pub(crate) fn open(&self) -> bool {
        self.view.is_some()
    }

    /// The selected mask.
    pub(crate) fn open_mask(&self) -> Option<InstanceId> {
        self.view.as_ref()?.mask
    }

    /// The selected layer, by its source.
    pub(crate) fn open_layer(&self) -> Option<InstanceId> {
        match self.view.as_ref()?.selected {
            Selected::Layer(id) => Some(id),
            Selected::Mask => None,
        }
    }

    /// The mask whose adjustments the editor's tool row and panels edit: the selected mask,
    /// while no layer is.
    pub(crate) fn adjusted(&self) -> Option<InstanceId> {
        let v = self.view.as_ref()?;
        v.mask.filter(|_| v.selected == Selected::Mask)
    }

    /// A layer is selected: it owns the photo's one-finger input, so tapping the photo neither
    /// hides the controls nor adjusts a tool.
    pub(crate) fn layer_selected(&self) -> bool {
        self.open_layer().is_some()
    }

    pub(crate) fn set_waker(&mut self, waker: Waker) {
        self.overlay_req.set_waker(waker.clone());
        self.pin_req.set_waker(waker);
    }

    /// Leaves Mask mode (the photo is going away).
    pub(crate) fn reset(&mut self) {
        self.view = None;
        self.confirm = None;
        self.pins.clear();
        self.pin_keys.clear();
        self.pin_keys_of = None;
        self.drop_answers();
    }

    /// Makes every answer in flight stale, and forgets the overlay on screen.
    fn drop_answers(&mut self) {
        self.cancel_answers();
        self.shown = None;
    }

    /// Makes every answer in flight stale, keeping the overlay on screen for the new epoch: its
    /// key holds the mask's content, so it is reused only while the mask still is that (a
    /// history step that hid or showed the mask, say).
    fn cancel_answers(&mut self) {
        let epoch = self.epoch.fetch_add(1, Ordering::SeqCst) + 1;
        self.overlay_req.cancel();
        if let Some(k) = &mut self.shown {
            k.epoch = epoch;
        }
        self.requested = None;
        self.failed = None;
        self.preview = None;
        self.pin_req.cancel();
        self.pin_asked = None;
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

fn current(s: &State) -> Option<&MaskStack> {
    find_stack(&s.rec.as_ref()?.stack, s.masks.open_mask()?)
}

/// The selected layer, its tool and its mask.
fn current_layer(s: &State) -> Option<(&MaskStack, &MaskLayer, &ToolDef)> {
    let id = s.masks.open_layer()?;
    let (m, l) = layer(s.rec.as_ref()?, id)?;
    let def = s.engine.as_ref()?.registry().tool(&l.source.tool)?;
    Some((m, l, def))
}

/// The one way the selected mask's layers change. The first enabled layer always adds:
/// anything else would leave the mask empty.
fn edit_mask(s: &mut State, quality: Quality, f: impl FnOnce(&mut MaskStack)) {
    if let Some(id) = s.masks.open_mask() {
        edit_mask_of(s, id, quality, f);
    }
}

/// [`edit_mask`] on mask `id`.
fn edit_mask_of(s: &mut State, id: InstanceId, quality: Quality, f: impl FnOnce(&mut MaskStack)) {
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

/// Makes `change` as one step. Deleting the mask's last layer deletes the mask: no mask is
/// left empty. A deleted layer that was selected leaves its mask selected.
fn apply_change(s: &mut State, change: LayerChange) {
    let LayerChange::Delete(id) = change else {
        return edit_mask(s, Quality::Final, |m| change.apply(&mut m.mask.layers));
    };
    s.instance_menu = false;
    if s.masks.open_layer() == Some(id) {
        let mask = s.masks.open_mask();
        select_mask(s, mask);
    }
    match current(s) {
        Some(m) if m.mask.layers.iter().all(|l| l.source.id == id) => {
            delete_mask(s, m.id);
            s.show_toast("Last layer deleted \u{2014} mask removed", ToastKind::Info);
        }
        _ => edit_mask(s, Quality::Final, |m| change.apply(&mut m.mask.layers)),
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

/// A new layer of `def` joining a mask in the way `combine` says.
fn new_layer(rec: &mut EditRecord, def: &ToolDef, combine: Combine) -> MaskLayer {
    MaskLayer {
        source: rec.instance(def),
        combine,
        density: 1.0,
        invert: false,
    }
}

/// Adds an unnamed mask (it shows as "Mask N") holding one layer of `tool` to the stack as one
/// step, where its layers' tools go: below late ones such as Geometry. Returns the mask and
/// the layer.
fn create_mask(s: &mut State, tool: &ToolId) -> Option<(InstanceId, InstanceId)> {
    let eng = s.engine.clone()?;
    let def = eng.registry().tool(tool).cloned()?;
    if s.open_in_flight || s.rec.is_none() {
        return None;
    }
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let idx = eng.insert_index(rec, tool);
        let mut m = rec.mask_stack("", Mask::default());
        let l = new_layer(rec, &def, Combine::Add);
        added = Some((m.id, l.source.id));
        m.mask.layers.push(l);
        rec.stack.insert(idx, StackEntry::Masked(m));
    });
    added
}

/// Adds a layer of `tool` to the selected mask, joining it as `combine` says (the first
/// visible layer always adds), and selects it.
pub(crate) fn add_layer(s: &mut State, tool: &ToolId, combine: Combine) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let Some(mask) = current(s).map(|m| m.id) else {
        return;
    };
    let mut added = None;
    s.edit(Quality::Final, |rec| {
        let layer = new_layer(rec, &def, combine);
        added = Some(layer.source.id);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            m.mask.layers.push(layer);
            first_adds(m);
        }
    });
    if let Some(id) = added {
        layer_added(s, id, &def);
    }
}

/// Selects layer `id` just added: a new gradient may be placed by dragging on the photo, and
/// a new range picks from it.
fn layer_added(s: &mut State, id: InstanceId, def: &ToolDef) {
    select_layer(s, id);
    if let Some(v) = &mut s.masks.view {
        v.place = def.callbacks.drag.is_some().then_some(id);
    }
    if let Some(pick) = eyedropper::first_pick(def) {
        eyedropper::arm(s, id, pick);
    }
}

fn move_layer(s: &mut State, from: usize, to: usize) {
    change_layers(s, LayerChange::Move { from, to });
}

/// Deletes layer `id` ([`apply_change`]), first asking with the first-layer warning when needed.
pub(crate) fn delete_layer(s: &mut State, id: InstanceId) {
    change_layers(s, LayerChange::Delete(id));
}

/// A layer row's ×: deletes layer `id` at once (undo brings it back). When that makes a
/// Subtract or Intersect layer the first, a toast says it now acts as Add.
fn delete_layer_now(s: &mut State, id: InstanceId) {
    let converted = converted_layer(s, LayerChange::Delete(id));
    apply_change(s, LayerChange::Delete(id));
    if let Some(name) = converted {
        s.show_toast(format!("{name} now acts as Add"), ToastKind::Info);
    }
}

/// Mask `m`'s whole feather, when it has one.
fn feather_of(m: &MaskStack) -> Option<&Instance> {
    m.mask.modifiers.iter().find(|i| i.tool.0 == FEATHER_TOOL)
}

/// The Layers panel's Feather row of mask `mask` (the selected one): opens its feather's panel
/// in place of the Layers panel, first adding the feather (on) as one step when the mask has
/// none.
fn open_feather(s: &mut State, mask: InstanceId) {
    if s.masks.open_mask() != Some(mask) {
        return;
    }
    if current(s).and_then(feather_of).is_none() {
        add_feather(s, mask);
    }
    end_gesture(s);
    close_panels(s);
    if let Some(v) = &mut s.masks.view {
        v.selected = Selected::Mask;
        v.layers = true;
        v.feather = true;
    }
}

/// Adds a whole feather, on at its default amount, to mask `mask` as one step.
fn add_feather(s: &mut State, mask: InstanceId) {
    let Some(eng) = s.engine.clone() else { return };
    let Some(def) = eng.registry().tool(&ToolId::new(FEATHER_TOOL)).cloned() else {
        return;
    };
    s.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            m.mask.modifiers.push(inst);
        }
    });
}

/// The feather panel's back button: the Layers panel again.
fn feather_back(s: &mut State) {
    if let Some(v) = &mut s.masks.view {
        v.feather = false;
    }
}

/// Turns mask `mask`'s feather on or off (the Feather switch). Off keeps its amount: the
/// modifier stays, disabled. A mask without a feather gets one, on.
fn toggle_feather(s: &mut State, mask: InstanceId) {
    let has = s
        .rec
        .as_ref()
        .and_then(|r| find_stack(&r.stack, mask))
        .and_then(feather_of)
        .is_some();
    if !has {
        return add_feather(s, mask);
    }
    edit_mask_of(s, mask, Quality::Final, |m| {
        if let Some(f) = m
            .mask
            .modifiers
            .iter_mut()
            .find(|i| i.tool.0 == FEATHER_TOOL)
        {
            f.enabled = !f.enabled;
        }
    });
}

/// Deletes mask `id`. When it was selected, the next mask is, or none when none is left.
fn delete_mask(s: &mut State, id: InstanceId) {
    crate::remove_entry(s, id);
    if s.masks.open_mask() == Some(id) {
        let next = s
            .rec
            .as_ref()
            .and_then(|r| top_masks(r).last().map(|m| m.id));
        select_mask(s, next);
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

/// Copies mask `id` right above itself and selects the copy.
fn duplicate_mask(s: &mut State, id: InstanceId) {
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
    if copied.is_some() {
        select_mask(s, copied);
    }
}

// ── entering, selecting, leaving ────────────────────────────────────

/// Enters Mask mode with `mask` selected, or the newest mask, its Layers panel open; with no
/// mask, only the bar and its + show. In the mode already, selects `mask`.
pub(crate) fn enter(s: &mut State, mask: Option<InstanceId>) {
    // The record is about to be replaced.
    if s.open_in_flight || s.rec.is_none() {
        return;
    }
    if !s.masks.open() {
        switch(s);
        s.masks.view = Some(View {
            mask: None,
            selected: Selected::Mask,
            picker: None,
            overlay: false,
            flash: Flash::Off,
            seen_rev: s.edit_rev,
            seen: None,
            menu: None,
            stroke: None,
            handle: None,
            place: None,
            live_rev: 0,
            layers: true,
            feather: false,
            revealed: None,
        });
    }
    let mask = mask.or_else(|| {
        s.rec
            .as_ref()
            .and_then(|r| top_masks(r).last().map(|m| m.id))
    });
    select_mask(s, mask);
}

/// Selects mask `mask`, so the tool row edits its adjustments, and shows it in red for a
/// moment. Coming back from one of its layers opens the Layers panel the layer was edited
/// from; another mask's selection keeps the Layers panel (or the feather's, as the Layers
/// panel) open, now on `mask`. `None` (no mask left) leaves the bar's +.
pub(crate) fn select_mask(s: &mut State, mask: Option<InstanceId>) {
    let Some(v) = &s.masks.view else { return };
    let other = v.mask != mask;
    let from_layer = v.selected != Selected::Mask;
    let layers = v.layers || v.feather || from_layer;
    if other || from_layer {
        end_gesture(s);
    }
    // The open tool belongs to the mask that was selected.
    if other {
        close_panels(s);
        s.masks.drop_answers();
    }
    let rev = s.edit_rev;
    if let Some(v) = &mut s.masks.view {
        v.mask = mask;
        v.selected = Selected::Mask;
        v.place = None;
        v.feather &= !other && !from_layer;
        v.layers = layers;
        v.picker = None;
        v.flash = if mask.is_some() {
            Flash::Pending
        } else {
            Flash::Off
        };
        v.seen_rev = rev;
    }
    let seen = selection(s);
    if let Some(v) = &mut s.masks.view {
        v.seen = seen;
    }
}

/// Selects layer `id` of the selected mask: its panel opens, the overlay shows and the layer
/// takes the photo.
pub(crate) fn select_layer(s: &mut State, id: InstanceId) {
    end_gesture(s);
    if let Some(v) = &mut s.masks.view {
        v.selected = Selected::Layer(id);
        v.picker = None;
        v.place = None;
        v.feather = false;
        // The overlay is on while a layer is selected: no flash is left to end.
        v.flash = Flash::Off;
    }
}

/// Ends what the photo's finger was doing for the selection being left.
fn end_gesture(s: &mut State) {
    end_stroke(s);
    cancel_handle(s);
    s.clear_drags();
    s.instance_menu = false;
    s.stack_drag = None;
    value_entry::close(s);
    eyedropper::disarm(s);
}

/// Opens the type dialog for `picker`.
fn open_picker(s: &mut State, picker: Picker) {
    let Some(v) = &s.masks.view else { return };
    if picker == Picker::Join && v.mask.is_none() {
        return;
    }
    end_gesture(s);
    if let Some(v) = &mut s.masks.view {
        v.picker = Some(picker);
    }
}

/// Closes the type dialog, when it is open.
pub(crate) fn close_picker(s: &mut State) -> bool {
    s.masks
        .view
        .as_mut()
        .is_some_and(|v| v.picker.take().is_some())
}

/// Puts Mask mode's own panels away: the Layers panel and the feather's.
pub(crate) fn close_panels_of_mode(s: &mut State) {
    if let Some(v) = &mut s.masks.view {
        v.layers = false;
        v.feather = false;
    }
}

/// The Layers cell: opens the Layers panel in place of whatever panel was open, or closes it
/// (and the feather's, reached from it) when it is open.
pub(crate) fn tap_layers(s: &mut State) {
    let Some(v) = &s.masks.view else { return };
    if v.mask.is_none() || v.selected != Selected::Mask {
        return;
    }
    if layers_open(s) {
        return close_panels_of_mode(s);
    }
    end_gesture(s);
    close_panels(s);
    if let Some(v) = &mut s.masks.view {
        v.layers = true;
    }
}

/// The Layers panel or the feather's (reached from it) is open: the Layers cell is lit.
pub(crate) fn layers_open(s: &State) -> bool {
    matches!(
        crate::panel_view(s),
        PanelView::MaskLayers(_) | PanelView::MaskFeather(_)
    )
}

/// The type dialog's choice: a new mask of `tool`, or a layer of it adding to the selected mask.
fn pick(s: &mut State, tool: &ToolId) {
    let Some(picker) = s.masks.view.as_mut().and_then(|v| v.picker.take()) else {
        return;
    };
    close_panels_of_mode(s);
    match picker {
        Picker::Create => {
            let Some((mask, id)) = create_mask(s, tool) else {
                return;
            };
            select_mask(s, Some(mask));
            if let Some(def) = s
                .engine
                .clone()
                .and_then(|e| e.registry().tool(tool).cloned())
            {
                layer_added(s, id, &def);
            }
        }
        Picker::Join => add_layer(s, tool, Combine::Add),
    }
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

/// Android's Back with a layer selected, or the feather's panel open: returns to the mask's
/// Layers panel. False otherwise: with the Layers panel open (Mask mode's home panel) Back
/// leaves the mode.
pub(crate) fn back_to_mask(s: &mut State) -> bool {
    let Some(v) = &s.masks.view else { return false };
    if v.selected == Selected::Mask && v.feather && v.mask.is_some() {
        feather_back(s);
        return true;
    }
    if v.selected == Selected::Mask || v.mask.is_none() {
        return false;
    }
    let mask = v.mask;
    select_mask(s, mask);
    true
}

/// Back to the photo's editor; whether Mask mode was open.
pub(crate) fn leave(s: &mut State) -> bool {
    if !s.masks.open() {
        return false;
    }
    end_stroke(s);
    cancel_handle(s);
    switch(s);
    s.masks.reset();
    s.left_mask_mode();
    true
}

/// Puts away whatever was open when Mask mode is entered or left.
fn switch(s: &mut State) {
    s.masks.confirm = None;
    value_entry::close(s);
    s.end_original_hold();
    eyedropper::disarm(s);
    eyedropper::drop_answers(s);
    close_panels(s);
    s.clear_drags();
}

/// The record was stepped through the history: the selected mask or layer may be gone. A
/// gone mask leaves the next one selected, or none when none is left; a gone feather closes
/// its panel. The overlay on screen stays while the mask's content matches it.
pub(crate) fn restored(s: &mut State) {
    let Some(v) = &mut s.masks.view else { return };
    v.stroke = None;
    v.handle = None;
    v.place = None;
    let (mask, open) = (v.mask, s.masks.open_layer());
    let Some(rec) = &s.rec else { return };
    if mask.is_none_or(|m| find_stack(&rec.stack, m).is_none()) {
        let next = top_masks(rec).last().map(|m| m.id);
        select_mask(s, next);
    } else if open.is_some_and(|id| layer(rec, id).is_none()) {
        select_mask(s, mask);
    }
    let feather = current(s).and_then(feather_of).is_some();
    if let Some(v) = &mut s.masks.view {
        v.feather &= feather;
    }
    s.masks.cancel_answers();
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

/// Mask mode's own panel, when it shows one: the selected layer's, or with the mask selected
/// its feather's or the Layers panel; none without a mask. Otherwise, with a mask selected, the
/// editor's panels show (`None`).
pub(crate) fn panel_view(s: &State) -> Option<PanelView> {
    let v = s.masks.view.as_ref()?;
    match v.selected {
        Selected::Layer(id) if s.find_instance(id).is_some() => Some(PanelView::Layer(id)),
        Selected::Layer(_) => Some(PanelView::Hidden),
        Selected::Mask => {
            let Some(m) = current(s) else {
                return Some(PanelView::Hidden);
            };
            // An adjustment opened on entering (from the stack) shows in place of Layers.
            if s.selected.is_some() || s.pending.is_some() {
                return None;
            }
            if v.feather
                && let Some(f) = feather_of(m)
            {
                return Some(PanelView::MaskFeather(f.id));
            }
            v.layers.then_some(PanelView::MaskLayers(m.id))
        }
    }
}

/// Selects layer `id` (from its instance list).
pub(crate) fn open_layer(s: &mut State, id: InstanceId) {
    select_layer(s, id);
}

// ── overlay ─────────────────────────────────────────────────────────

/// An adjustment is being dragged: the overlay would hide what it does. The feather's slider
/// edits the mask itself, so its overlay stays.
fn adjusting(s: &State) -> bool {
    s.masks.adjusted().is_some()
        && s.history.in_gesture()
        && !s.masks.view.as_ref().is_some_and(|v| v.feather)
}

/// The selected mask, while its overlay belongs on the photo: a layer is selected, the overlay
/// is pinned on, or it is flashing after the mask was selected or what it selects changed.
fn overlay_mask(s: &State) -> Option<InstanceId> {
    let v = s.masks.view.as_ref()?;
    let on = v.overlay || v.selected != Selected::Mask || v.flash != Flash::Off;
    let id = v.mask.filter(|_| on)?;
    find_stack(&s.rec.as_ref()?.stack, id).map(|m| m.id)
}

fn overlay_on(s: &State) -> bool {
    overlay_mask(s).is_some() && !adjusting(s) && !s.holding_original
}

/// What the selected mask selects (its layers, modifiers and invert) and whether it is on:
/// what its overlay shows, and nothing of its adjustments.
fn selection(s: &State) -> Option<(Mask, bool)> {
    current(s).map(|m| (m.mask.clone(), m.enabled))
}

/// Flashes the overlay after an edit that changed what the selected mask selects has landed (a
/// layer shown or hidden, the mask hidden, inverted or feathered; not an adjustment), and ends
/// a flash whose time is up; true when that changed the view. A flash's time starts once its
/// overlay is on screen.
fn flash(s: &mut State, tx: &mut Tx) -> bool {
    let (rev, gesture, clock) = (s.edit_rev, s.history.in_gesture(), s.clock);
    let mut changed = false;
    if !gesture && s.masks.view.as_ref().is_some_and(|v| v.seen_rev != rev) {
        let now = selection(s);
        let Some(v) = &mut s.masks.view else {
            return false;
        };
        if v.selected == Selected::Mask && v.seen != now {
            v.flash = Flash::Pending;
            changed = true;
        }
        v.seen = now;
        v.seen_rev = rev;
    }
    // Ready once the overlay shows the mask as it is, even before its full size lands.
    let wanted = wanted_overlay(s);
    let ready = wanted.is_none_or(|w| {
        s.masks.shown.is_some_and(|k| k.same(w)) || s.masks.failed.is_some_and(|k| k.same(w))
    });
    let Some(v) = &mut s.masks.view else {
        return changed;
    };
    match v.flash {
        Flash::Pending if ready => {
            v.flash = Flash::Until(clock + FLASH_SECS);
            tx.wake_after(Duration::from_secs_f64(FLASH_SECS));
        }
        Flash::Until(t) if clock >= t => {
            v.flash = Flash::Off;
            changed = true;
        }
        Flash::Until(t) => tx.wake_after(Duration::from_secs_f64(t - clock)),
        Flash::Pending | Flash::Off => {}
    }
    changed
}

/// The overlay image that belongs on screen now, at its full size.
fn wanted_overlay(s: &State) -> Option<OverlayKey> {
    if !overlay_on(s) || s.open_in_flight || !s.has_preview {
        return None;
    }
    let mask = overlay_mask(s)?;
    Some(OverlayKey {
        epoch: s.masks.epoch.load(Ordering::SeqCst),
        mask,
        content: content_of(s, mask)?,
        live_rev: s.masks.view.as_ref().map_or(0, |v| v.live_rev),
        long_edge: if s.history.in_gesture() {
            INTERACTIVE_LONG_EDGE as u32
        } else {
            PREVIEW_LONG_EDGE as u32
        },
    })
}

/// Renders mask `mask` as the red overlay of the whole frame, `long_edge` px on its long edge,
/// from the photo developed `develop` px on its long edge.
fn render_overlay(
    eng: &Engine,
    rec: &EditRecord,
    mask: InstanceId,
    long_edge: f32,
    develop: f32,
    binned: bool,
) -> Result<OverlayImage, String> {
    let frame = eng
        .render_size(rec, RenderRequest::full(1.0))
        .map_err(|e| e.to_string())?;
    let scale = |long: f32| (long / frame.long_edge().max(1) as f32).min(1.0);
    let mut req = RenderRequest::full(scale(long_edge)).develop_at(scale(develop));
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

/// Mask `mask`'s [`mask_content`] in the record now, worked out again only after an edit.
fn content_of(s: &State, mask: InstanceId) -> Option<u64> {
    if let Some((rev, id, c)) = s.masks.content.get()
        && rev == s.edit_rev
        && id == mask
    {
        return Some(c);
    }
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let c = mask_content(eng, rec, find_stack(&rec.stack, mask)?);
    s.masks.content.set(Some((s.edit_rev, mask, c)));
    Some(c)
}

/// The overlay is on screen already (pinned on, for a layer, or flashing), so a stale one
/// stays up until the new one lands, rather than a rough one first.
fn overlay_up(s: &State) -> bool {
    s.masks.view.as_ref().is_some_and(|v| {
        v.overlay || v.selected != Selected::Mask || matches!(v.flash, Flash::Until(_))
    })
}

/// Starts the overlay render that is missing. One at a time: while painting, each answer lands
/// and the next request carries everything painted meanwhile, so a slow render never starves.
/// A mask that changed while its overlay was off (a flash on its way) first renders roughly,
/// [`QUICK_LONG_EDGE`] px, so the flash shows at once; the full size follows.
fn request_overlay(s: &mut State) {
    let Some(mut key) = wanted_overlay(s) else {
        return;
    };
    let Some(eng) = s.engine.clone() else { return };
    let m = &s.masks;
    if !m.shown.is_some_and(|k| k.same(key)) && !overlay_up(s) && !s.history.in_gesture() {
        key.long_edge = key.long_edge.min(QUICK_LONG_EDGE as u32);
    }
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
    let edit_rev = s.edit_rev;
    s.masks.requested = Some((key, edit_rev));
    s.masks.overlay_req.request((), move |_| {
        guard(
            move || {
                let stale = || {
                    epochs.load(Ordering::SeqCst) != key.epoch
                        || open_gens.load(Ordering::SeqCst) != open_gen
                };
                if stale() {
                    return Err(SUPERSEDED.into());
                }
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                if stale() {
                    return Err(SUPERSEDED.into());
                }
                let img = render_overlay(
                    &eng,
                    &rec,
                    key.mask,
                    key.long_edge as f32,
                    PREVIEW_LONG_EDGE,
                    binned,
                )?;
                Ok(OverlayOut { key, edit_rev, img })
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
    if s.masks.preview.is_some_and(|p| out.edit_rev > p.edit_rev) {
        s.masks.preview = None;
    }
    true
}

// ── an eyedropper pick's preview ────────────────────────────────────

/// Long edge (px) of the overlay previewing an eyedropper pick: rough, so it keeps up with the
/// finger.
const PICK_PREVIEW_LONG_EDGE: f32 = QUICK_LONG_EDGE;

/// The mask whose overlay previews a pick into mask layer `id`: its own, while it is the
/// selected mask and the layer is on. The preview shows whether or not the overlay is turned on.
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
    render_overlay(
        eng,
        rec,
        mask,
        PICK_PREVIEW_LONG_EDGE,
        PREVIEW_LONG_EDGE,
        binned,
    )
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

/// Mask mode's share of `poll`; true when the view must be rebuilt.
pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> bool {
    if s.masks.view.is_none() {
        return false;
    }
    let mut changed = false;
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
                if let (Some((_, rev)), Some(p)) = (requested, s.masks.preview)
                    && rev > p.edit_rev
                {
                    s.masks.preview = None;
                    changed = true;
                }
                let current = wanted_overlay(s).map(|k| k.epoch);
                if requested.is_some_and(|(k, _)| Some(k.epoch) == current) {
                    s.masks.failed = requested.map(|(k, _)| k);
                    s.show_toast(format!("Mask overlay failed: {e}"), ToastKind::Error);
                    changed = true;
                }
            }
        }
    }
    changed |= poll_pins(s);
    flush_stroke(s);
    changed |= flash(s, tx);
    request_overlay(s);
    reveal_thumb(s, tx);
    changed
}

/// Scrolls the selected mask's thumbnail into view when the selection moves.
fn reveal_thumb(s: &mut State, tx: &mut Tx) {
    let want = s.masks.open_mask();
    let Some(v) = &mut s.masks.view else { return };
    if v.revealed != want {
        v.revealed = want;
        if let Some(id) = want {
            tx.scroll_into_view_in("mask-thumbs", format!("mask-thumb-{}", id.0));
        }
    }
}

// ── pins ────────────────────────────────────────────────────────────

/// What a mask's pin is found from: the handles of its first visible layer when that is a
/// gradient, else its overlay's centroid; `None` when it has no visible layer.
enum PinSource<'a> {
    Handles(&'a Instance),
    Centroid,
}

fn pin_source<'a>(eng: &Engine, m: &'a MaskStack) -> Option<PinSource<'a>> {
    let first = m.mask.layers.iter().find(|l| l.source.enabled)?;
    let def = eng.registry().tool(&first.source.tool)?;
    Some(if def.callbacks.drag.is_some() {
        PinSource::Handles(&first.source)
    } else {
        PinSource::Centroid
    })
}

/// The centre of gradient `inst`'s handles (0..1 of the shown frame): its centre handle, or
/// the middle of its two ends.
fn handles_centre(eng: &Engine, rec: &EditRecord, inst: &Instance) -> Option<[f32; 2]> {
    let map = Mapping::new(eng, rec, inst, None)?;
    let handles = map.handles(eng, [0.0, 0.0, 1.0, 1.0]);
    let at = |id: &str| handles.iter().find(|(h, _)| h == id).map(|(_, p)| *p);
    match (at("center"), at("start"), at("end")) {
        (Some(c), _, _) => Some(c),
        (None, Some(a), Some(b)) => Some([(a[0] + b[0]) * 0.5, (a[1] + b[1]) * 0.5]),
        _ => None,
    }
}

/// The centre of mass (0..1 of the frame) of a `w`×`h` overlay's alpha, when it shows anything.
fn centroid(w: u32, h: u32, rgba: &[u8]) -> Option<[f32; 2]> {
    let (mut sum, mut x, mut y) = (0.0f64, 0.0f64, 0.0f64);
    for (i, px) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let a = px[3] as f64;
        if a > 0.0 {
            let (px_x, px_y) = ((i as u32 % w) as f64, (i as u32 / w) as f64);
            sum += a;
            x += a * (px_x + 0.5);
            y += a * (px_y + 0.5);
        }
    }
    (sum > 0.0).then(|| [(x / sum / w as f64) as f32, (y / sum / h as f64) as f32])
}

/// A visible layer of `m` reads the photo's pixels (a colour or luminance range): not a brush,
/// which paints, nor a gradient, which is drawn.
fn reads_pixels(eng: &Engine, m: &MaskStack) -> bool {
    m.mask.layers.iter().filter(|l| l.source.enabled).any(|l| {
        eng.registry()
            .tool(&l.source.tool)
            .is_some_and(|d| d.callbacks.stroke.is_none() && d.callbacks.drag.is_none())
    })
}

/// Mask `m`'s pin key: its content ([`mask_content`]) in the open photo.
fn pin_key(eng: &Engine, rec: &EditRecord, m: &MaskStack, open_gen: u64) -> PinKey {
    PinKey {
        mask: m.id,
        content: mask_content(eng, rec, m),
        open_gen,
    }
}

/// A hash of everything mask `m`'s pixels depend on: what it holds, the raw block and the
/// geometry that place it on the frame, and, when it reads pixels, everything those pixels
/// come from. Not whether it
/// is on, nor its adjustments.
fn mask_content(eng: &Engine, rec: &EditRecord, m: &MaskStack) -> u64 {
    let mut h = DefaultHasher::new();
    hash_debug(&mut h, &m.mask);
    // Where it sits: which geometry runs after it.
    hash_debug(&mut h, &mask_path(&rec.stack, m.id));
    for e in &rec.stack {
        if let StackEntry::Tool(i) = e
            && eng
                .registry()
                .tool(&i.tool)
                .is_some_and(|d| d.is_geometry())
        {
            hash_debug(&mut h, i);
        }
    }
    // The raw block develops the pixels and may warp the frame (lens corrections).
    hash_debug(&mut h, &rec.raw);
    if reads_pixels(eng, m) {
        for e in rec.stack.iter().take_while(|e| e.id() != m.id) {
            hash_debug(&mut h, e);
        }
    }
    h.finish()
}

/// The indices leading to mask `id` through the stack's entries and the masks holding it.
fn mask_path(entries: &[StackEntry], id: InstanceId) -> Vec<usize> {
    for (i, e) in entries.iter().enumerate() {
        if let StackEntry::Masked(m) = e {
            if m.id == id {
                return vec![i];
            }
            let mut inner = mask_path(&m.entries, id);
            if !inner.is_empty() {
                inner.insert(0, i);
                return inner;
            }
        }
    }
    Vec::new()
}

/// Feeds `v` to `h` as its `Debug` text, which shows every field.
fn hash_debug(h: &mut DefaultHasher, v: &impl std::fmt::Debug) {
    struct Feed<'a>(&'a mut DefaultHasher);
    impl std::fmt::Write for Feed<'_> {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            self.0.write(s.as_bytes());
            Ok(())
        }
    }
    let _ = std::fmt::write(&mut Feed(h), format_args!("{v:?}"));
}

/// The masks of the top-level stack in the order they apply: the bar's and the pins'. Masks
/// nested in a mask's adjustments are edited from the stack.
fn top_masks(rec: &EditRecord) -> impl DoubleEndedIterator<Item = &MaskStack> {
    rec.stack.iter().filter_map(|e| match e {
        StackEntry::Masked(m) => Some(m),
        StackEntry::Tool(_) => None,
    })
}

/// The top-level masks' pin keys, worked out again only when the record changed.
fn pin_keys(s: &mut State) -> &[PinKey] {
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    let of = Some((s.edit_rev, open_gen));
    if s.masks.pin_keys_of != of {
        s.masks.pin_keys = match (&s.engine, &s.rec) {
            (Some(eng), Some(rec)) => top_masks(rec)
                .map(|m| pin_key(eng, rec, m, open_gen))
                .collect(),
            _ => Vec::new(),
        };
        s.masks.pin_keys_of = of;
    }
    &s.masks.pin_keys
}

/// The pins show: a mask (not one of its layers) is selected, with the controls shown, and
/// no finger is painting or holding up the original.
fn pins_visible(s: &State) -> bool {
    s.masks.adjusted().is_some() && !s.chrome_hidden && !s.holding_original && !gesture_live(s)
}

/// Takes in a pin render's answer `r` for `asked`: kept while the mask still has that key; a
/// failed render leaves the mask without a pin until it changes, rather than asking again.
fn land_pin(s: &mut State, asked: Option<PinKey>, r: Result<Pin, String>) -> bool {
    let pin = match r {
        Ok(pin) => pin,
        Err(e) if e == SUPERSEDED || s.gpu_lost() => return false,
        Err(_) => match asked {
            Some(key) => Pin { key, at: None },
            None => return false,
        },
    };
    if !pin_keys(s).contains(&pin.key) {
        return false;
    }
    s.masks.pins.insert(pin.key.mask, pin);
    true
}

/// Keeps the pins up to date while they show: a gradient's from its handles on the spot; a
/// centroid from the selected mask's overlay once that is on screen, else from one rough
/// render at a time, started only while nothing else renders. The selected mask goes first.
/// True when a pin moved.
fn poll_pins(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(r) = s.masks.pin_req.take() {
        let asked = s.masks.pin_asked.take();
        changed |= land_pin(s, asked, r);
    }
    if !pins_visible(s) || s.history.in_gesture() {
        return changed;
    }
    let mut keys = pin_keys(s).to_vec();
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.as_ref()) else {
        return changed;
    };
    let selected = s.masks.open_mask();
    keys.sort_by_key(|k| Some(k.mask) != selected);
    let live: Vec<InstanceId> = keys.iter().map(|k| k.mask).collect();
    s.masks.pins.retain(|id, _| live.contains(id));
    let mut found = Vec::new();
    let mut render = None;
    for key in keys {
        if s.masks.pins.get(&key.mask).is_some_and(|p| p.key == key) {
            continue;
        }
        let Some(m) = top_masks(rec).find(|m| m.id == key.mask) else {
            continue;
        };
        match pin_source(&eng, m) {
            None => found.push(Pin { key, at: None }),
            Some(PinSource::Handles(inst)) => found.push(Pin {
                key,
                at: handles_centre(&eng, rec, inst),
            }),
            Some(PinSource::Centroid) if Some(key.mask) == selected => {
                // The selected mask's overlay is (or will be) rendered anyway: wait for it.
                let wanted = wanted_overlay(s);
                let coming = wanted.is_some() && s.masks.failed != wanted;
                if let Some(at) = overlay_centroid(s, key.mask) {
                    found.push(Pin { key, at });
                } else if !coming && render.is_none() {
                    render = Some(key);
                }
            }
            Some(PinSource::Centroid) if render.is_none() => render = Some(key),
            Some(PinSource::Centroid) => {}
        }
    }
    for pin in found {
        s.masks.pins.insert(pin.key.mask, pin);
        changed = true;
    }
    let idle = !s.rendered.is_pending()
        && s.render_in_flight.is_none()
        && !s.masks.overlay_req.is_pending()
        && !s.masks.pin_req.is_pending();
    if let Some(key) = render
        && idle
    {
        request_pin(s, key, eng);
    }
    changed
}

/// Mask `mask`'s centroid from the overlay on screen, when that shows it as the record is now:
/// `Some(None)` when it shows nothing.
fn overlay_centroid(s: &State, mask: InstanceId) -> Option<Option<[f32; 2]>> {
    let shown = s.masks.shown?;
    let now = shown.mask == mask
        && Some(shown.content) == content_of(s, mask)
        && shown.epoch == s.masks.epoch.load(Ordering::SeqCst);
    if !now {
        return None;
    }
    s.masks.overlay_px.with_rgba(centroid)
}

/// An answer no longer wanted.
const SUPERSEDED: &str = "superseded";

/// Renders mask `key.mask` roughly, developed as roughly, to find its centroid.
fn request_pin(s: &mut State, key: PinKey, eng: Arc<Engine>) {
    let Some(rec) = s.rec.clone() else { return };
    let (lock, open_gens) = (s.render_lock.clone(), s.open_gen.clone());
    let binned = s.needs_full_proxy;
    s.masks.pin_asked = Some(key);
    #[cfg(test)]
    s.masks.pin_log.push(key.mask);
    s.masks.pin_req.request((), move |_| {
        guard(
            move || {
                if open_gens.load(Ordering::SeqCst) != key.open_gen {
                    return Err(SUPERSEDED.into());
                }
                let _held = lock.lock().unwrap_or_else(|p| p.into_inner());
                let img =
                    render_overlay(&eng, &rec, key.mask, PIN_LONG_EDGE, PIN_LONG_EDGE, binned)?;
                Ok(Pin {
                    key,
                    at: centroid(img.w, img.h, &img.rgba),
                })
            },
            |e| e,
        )
    });
}

/// Where mask `id`'s pin is on the photo (0..1 of the shown frame), when it has one.
fn pin_at(s: &State, id: InstanceId) -> Option<[f32; 2]> {
    s.masks.pins.get(&id)?.at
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
/// The handle dots are separate elements ([`gradient_layer`]).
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
    s
}

// ── view ────────────────────────────────────────────────────────────

/// The accents masks take, by id: a mask keeps its colour whatever else changes.
const MASK_ACCENTS: [usize; 5] = [1, 2, 3, 4, 0];

/// Mask `id`'s colour: its thumbnail dot and its pin.
fn mask_colour(id: InstanceId) -> Color {
    tok::accent(
        MASK_ACCENTS[(id.0 % MASK_ACCENTS.len() as u64) as usize],
        true,
    )
}

/// Mask mode's header, in place of the editor's and never like it: an accent fill, "Masks",
/// undo and redo, the overlay toggle, and ✓ to leave (the selected mask's adjustments open from
/// the stack button floating over the photo).
pub(crate) fn header(s: &State) -> El {
    let t = tok::theme(true);
    let overlay = s.masks.view.as_ref().is_some_and(|v| v.overlay);
    // A selected layer always shows its overlay: the toggle shows that, and does nothing.
    let layer = s.masks.layer_selected();
    let r = row()
        .key("mask-header")
        .w_full()
        .px(4.0)
        .h(HEADER_H)
        .center_y()
        .fill(tok::accent(0, true).alpha(0.32))
        .child(
            text("Masks")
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
        .child(if layer {
            header_button(
                s,
                "mask-overlay-toggle",
                "ui:mask-overlay",
                "Overlay on while a layer is selected",
                true,
            )
            .role("switch")
            .checked(true)
            .disabled(true)
        } else {
            header_button(
                s,
                "mask-overlay-toggle",
                "ui:mask-overlay",
                "Always show the mask overlay",
                overlay,
            )
            .role("switch")
            .checked(overlay)
            .on_press(|s: &mut State| {
                if let Some(v) = &mut s.masks.view {
                    v.overlay = !v.overlay;
                }
            })
        });
    r.child(
        header_button(s, "mask-done", "ui:check", "Done", false).on_press(|s: &mut State| {
            leave(s);
        }),
    )
}

/// The bar over the top of the photo: a thumbnail per top-level mask, picking it, and + making
/// a new one. It is a picker only: the selected mask's layers and switches are the Layers
/// panel's.
pub(crate) fn top_bar(s: &State) -> Option<El> {
    let v = s.masks.view.as_ref()?;
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let t = tok::theme(true);
    let names = shown_names(rec, None);
    let mut thumbs = row().key("mask-thumb-list").gap(4.0).center_y();
    for m in top_masks(rec) {
        let name = names
            .iter()
            .find_map(|(id, n)| (*id == m.id).then_some(n.as_str()))
            .unwrap_or_default();
        thumbs = thumbs.child(thumb(s, eng, m, name, v.mask == Some(m.id)));
    }
    let new = col()
        .key("mask-new")
        .size(THUMB, THUMB)
        .radius(10.0)
        .center()
        .border(1.0, t.card_border)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(HasPopup::Dialog)
        .label("New mask")
        .child(icon(s, "ui:add", 22.0).a11y_hidden())
        .on_press(|s: &mut State| open_picker(s, Picker::Create));
    // The thumbnails scroll; + stays in reach right after them.
    let separator = el()
        .pin(Some(0.0), None, Some(0.0), Some(0.0))
        .h(1.0)
        .fill(t.separator)
        .a11y_hidden();
    Some(
        row()
            .key("mask-bar")
            .pin(Some(0.0), Some(0.0), Some(0.0), None)
            .h(BAR_H)
            .px(BAR_PAD)
            .gap(4.0)
            .center_y()
            .fill(t.card.alpha(0.92))
            .child(
                row()
                    .key("mask-thumbs")
                    .shrink()
                    .min_w(0.0)
                    .child(thumbs)
                    .scroll_x(),
            )
            .child(new)
            .child(el().grow(1.0))
            .child(separator),
    )
}

/// A thumbnail's size in points.
pub(crate) const THUMB: f32 = 48.0;
/// The selected thumbnail's ring. It is drawn inside the thumbnail's own box (a border takes
/// no room), so nothing around it can clip one side of it.
pub(crate) const RING: f32 = 2.0;
/// Room between the bar's edges and its thumbnails, the same on every side.
const BAR_PAD: f32 = 4.0;
/// A thumbnail's name: a little under the label size, so "Mask 12" shows whole.
const THUMB_NAME: rune::tok::TextStyle = rune::tok::TextStyle::new(10.5, 500.0);
/// The bar's height.
pub(crate) const BAR_H: f32 = THUMB + 2.0 * BAR_PAD;

/// The icon of mask `m`'s first layer's tool.
fn first_icon(eng: &Engine, m: &MaskStack) -> String {
    m.mask
        .layers
        .first()
        .and_then(|l| eng.registry().tool(&l.source.tool))
        .map_or_else(|| "ui:mask".to_string(), |d| d.id.0.clone())
}

/// Mask `m`'s thumbnail: its first layer's icon with the mask's colour, and its name, ringed
/// while selected. Tapping it selects the mask (and its adjustments again when a layer of it
/// is selected); a long press opens its actions.
fn thumb(s: &State, eng: &Engine, m: &MaskStack, name: &str, selected: bool) -> El {
    let t = tok::theme(true);
    let id = m.id;
    let dot = el()
        .key(format!("mask-dot-{}", id.0))
        .absolute(15.0, 0.0)
        .size(8.0, 8.0)
        .radius(4.0)
        .fill(mask_colour(id))
        .a11y_hidden();
    let hidden = if m.enabled { "" } else { ", hidden" };
    // While one of its layers is selected, the thumbnail is the way back to its adjustments.
    let back = if selected && s.masks.layer_selected() {
        ", back to adjustments"
    } else {
        ""
    };
    col()
        .key(format!("mask-thumb-{}", id.0))
        .size(THUMB, THUMB)
        .radius(10.0)
        .gap(1.0)
        .items_center()
        .justify_center()
        .fill(if selected {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .border(
            RING,
            if selected {
                tok::accent(0, true)
            } else {
                Color::TRANSPARENT
            },
        )
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("{name}{hidden}{back}"))
        .opacity(if m.enabled { 1.0 } else { 0.5 })
        .child(
            el().key(format!("mask-thumb-icon-{}", id.0))
                .size(20.0, 20.0)
                .a11y_hidden()
                .child(icon(s, &first_icon(eng, m), 20.0))
                .child(dot),
        )
        .child(
            text(name.to_string())
                .key(format!("mask-thumb-name-{}", id.0))
                .font(THUMB_NAME)
                .color(t.text)
                .max_w(THUMB - 4.0)
                .truncate()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| select_mask(s, Some(id)))
        .on_secondary_press(move |s: &mut State, _, _| set_menu(s, Some(id)))
}

/// Mask Mode's bottom row while a mask is selected: the Layers cell first, then the editor's
/// tool `row` (built by [`crate::tool_row::tool_bar`], untouched), above the `bottom` inset.
pub(crate) fn bottom_bar(s: &State, row_: El, bottom: f32) -> El {
    let t = tok::theme(true);
    let cell = tool_cell(
        s,
        "tool-layers".into(),
        "ui:mask-layers",
        "Layers",
        "Layers",
        layers_open(s),
    )
    .on_press(tap_layers);
    let lead = crate::takes_presses(col())
        .key("mask-layers-cell")
        .h(crate::TOOL_ROW_H + bottom)
        .pb(bottom)
        .pl(4.0)
        .justify_center()
        .fill(t.card)
        .child(cell)
        .child(
            el().absolute(0.0, 0.0)
                .w_full()
                .h(1.0)
                .fill(t.separator)
                .a11y_hidden(),
        );
    row()
        .key("mask-tool-row")
        .w_full()
        .child(lead)
        .child(row_.grow(1.0).min_w(0.0))
}

/// The Layers panel's header: the selected mask's Hide / Show and Invert, its Feather (the
/// name and amount open the feather's panel; the switch turns it on and off, keeping the
/// amount) and its actions.
fn layers_header(s: &State, m: &MaskStack) -> El {
    let t = tok::theme(true);
    let mask = m.id;
    // A button of the mask, its icon over its name (so all fit a narrow phone), filled while
    // `on`.
    let button = |key: &str, ic: &str, label: &str, on: bool| {
        col()
            .key(key.to_string())
            .h(LAYERS_HEADER_H)
            .min_w(48.0)
            .px(4.0)
            .items_center()
            .justify_center()
            .radius(10.0)
            .fill(if on {
                t.control_off
            } else {
                Color::TRANSPARENT
            })
            .hover(t.hover)
            .press(t.press)
            .role("button")
            .label(label.to_string())
            .child(icon(s, ic, 18.0).a11y_hidden())
            .child(
                text(label.to_string())
                    .font(type_::LABEL)
                    .color(t.text)
                    .nowrap()
                    .a11y_hidden(),
            )
    };
    let (hide_icon, hide_label) = if m.enabled {
        ("ui:on", "Hide")
    } else {
        ("ui:off", "Show")
    };
    // No feather: "Add" (tapping adds one). Off: its kept amount, dimmed. On: its amount.
    let feather = feather_of(m);
    let on = feather.is_some_and(|f| f.enabled);
    let radius = feather.map(|f| f.params.get::<f32>("radius").unwrap_or_default());
    let (amount, amount_color) = match radius {
        None => ("Add".to_string(), t.text_secondary),
        Some(r) if on => (format!("{r:.0} px"), t.text_secondary),
        Some(r) => (format!("{r:.0} px \u{b7} off"), t.text_secondary.alpha(0.6)),
    };
    let amount_button = col()
        .key("mask-feather")
        .h(LAYERS_HEADER_H)
        .px(8.0)
        .justify_center()
        .radius(10.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .label(format!("Feather amount, {amount}"))
        .child(
            text("Feather")
                .font(type_::BODY)
                .color(t.text)
                .nowrap()
                .a11y_hidden(),
        )
        .child(
            text(amount)
                .key("mask-feather-amount")
                .font(type_::LABEL)
                .color(amount_color)
                .nowrap()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| open_feather(s, mask));
    row()
        .key("mask-layers-header")
        .w_full()
        .h(LAYERS_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            button("mask-hide", hide_icon, hide_label, false)
                .on_press(move |s: &mut State| crate::toggle_entry(s, mask)),
        )
        .child(
            button("mask-invert", "ui:invert", "Invert", m.mask.invert)
                .role("switch")
                .checked(m.mask.invert)
                .on_press(move |s: &mut State| {
                    edit_mask_of(s, mask, Quality::Final, |m| m.mask.invert = !m.mask.invert);
                }),
        )
        .child(el().grow(1.0))
        .child(amount_button)
        .child(feather_switch(on).on_press(move |s: &mut State| toggle_feather(s, mask)))
        .child(
            entry_button(s, "mask-actions".into(), "ui:more", "Mask actions")
                .has_popup(HasPopup::Menu)
                .on_press(move |s: &mut State| set_menu(s, Some(mask))),
        )
}

/// The Feather switch, `on` while the mask's feather is.
fn feather_switch(on: bool) -> El {
    el().key("mask-feather-switch")
        .size(56.0, 48.0)
        .center()
        .role("switch")
        .label("Feather")
        .checked(on)
        .child(widgets::switch_track("mask-feather-switch", on))
}

/// The Layers panel's header height.
const LAYERS_HEADER_H: f32 = 48.0;
/// The Layers panel's "Add layer" row.
const ADD_ROW_H: f32 = 48.0;

/// The Layers panel of mask `id` (the selected one): its header ([`layers_header`]), then its
/// layers in the order they apply, each with its reorder handle, show / hide, edit (opening the
/// layer's panel) and delete, scrolling when they don't fit, and under them "Add layer" (the
/// type dialog), always in view.
pub(crate) fn layers_panel(s: &State, id: InstanceId) -> PanelParts {
    let (Some(eng), Some(rec)) = (s.engine.as_ref(), s.rec.as_ref()) else {
        return PanelParts::body(col());
    };
    let Some(m) = current(s).filter(|m| m.id == id) else {
        return PanelParts::body(col());
    };
    let t = tok::theme(true);
    let drag = s.stack_drag;
    let n = m.mask.layers.len();
    let mut list = col()
        .key(format!("panel-mask-layers-{}", id.0))
        .w_full()
        .gap(STACK_ROW_GAP);
    for (i, l) in m.mask.layers.iter().enumerate() {
        let id = l.source.id;
        let name = instance_name(eng, rec, &l.source);
        let handle = reorder_handle(
            drag,
            id,
            i,
            n - 1,
            crate::uniform_pitches(n),
            &name,
            move |s, to| move_layer(s, i, to),
        );
        let r = entry_row(format!("mask-layer-{}", id.0), false)
            .child(handle)
            .child(
                row_main(
                    s,
                    &l.source.tool.0,
                    name.clone(),
                    combine_name(l.combine),
                    l.source.enabled,
                    id,
                )
                .key(format!("mask-layer-open-{}", id.0))
                .on_press(move |s: &mut State| select_layer(s, id)),
            )
            .child(toggle_button(
                s,
                id,
                l.source.enabled,
                &format!("Show or hide {name}"),
            ))
            .child(
                // The pencil beside the name renames; edit shows what it opens, as the stack's
                // rows do.
                entry_button(
                    s,
                    format!("mask-layer-edit-{}", id.0),
                    "ui:raw",
                    &format!("Edit {name}"),
                )
                .on_press(move |s: &mut State| select_layer(s, id)),
            )
            .child(
                entry_button(
                    s,
                    format!("mask-layer-delete-{}", id.0),
                    "ui:close",
                    &format!("Delete {name}"),
                )
                .on_press(move |s: &mut State| delete_layer_now(s, id)),
            );
        list = list.child(reorder_row(drag, id, i, n, r));
    }
    let add = row()
        .key("mask-add-layer")
        .w_full()
        .h(ADD_ROW_H)
        .px(12.0)
        .gap(12.0)
        .center_y()
        .radius(12.0)
        .hover(t.hover)
        .press(t.press)
        .role("button")
        .has_popup(HasPopup::Dialog)
        .label("Add a layer")
        .child(icon(s, "ui:add", 20.0).a11y_hidden())
        .child(
            text("Add layer")
                .font(type_::BODY)
                .color(t.text)
                .a11y_hidden(),
        )
        .on_press(|s: &mut State| open_picker(s, Picker::Join));
    // The body takes exactly the room under the header, so only the list scrolls.
    let room =
        crate::panel_height(s, PanelView::MaskLayers(m.id)) - LAYERS_HEADER_H - crate::PANEL_PAD_B;
    PanelParts::new(
        layers_header(s, m),
        col()
            .key("mask-layers-body")
            .w_full()
            .h(room.max(ADD_ROW_H))
            .gap(STACK_ROW_GAP)
            .child(
                col()
                    .key("mask-layers")
                    .w_full()
                    .grow(1.0)
                    .min_h(0.0)
                    .child(list)
                    .scroll(ScrollSpec {
                        stick_bottom: false,
                    }),
            )
            .child(add),
    )
}

/// The Layers panel's height for the selected mask: its header, every layer row and "Add
/// layer" (capped like any panel's, its list scrolling beyond).
pub(crate) fn layers_height(s: &State) -> f32 {
    let n = current(s).map_or(0, |m| m.mask.layers.len()) as f32;
    LAYERS_HEADER_H + n * (STACK_ROW_H + STACK_ROW_GAP) + ADD_ROW_H + crate::PANEL_PAD_B
}

/// Mask mode's layers over the photo: the overlay and the pins, then the selected layer's
/// drawing and input, or with the mask selected its open adjustment's.
pub(crate) fn canvas(s: &State, lay: &StageLayout, showing_original: bool) -> Option<(El, El)> {
    let v = s.masks.view.as_ref()?;
    // Until the photo shows the final crop, nothing on it maps right.
    if s.base_crop_view != crate::crop_view(s) {
        return Some((full(el()), full(el())));
    }
    let visuals = full(el().key("mask-visuals")).child(overlay_layer(s, lay));
    let (visuals, input) = match v.selected {
        // An open adjustment's own handles take the photo, as in the editor.
        Selected::Mask => {
            let (drawn, input) = crate::tool_canvas(s, lay, showing_original)
                .unwrap_or_else(|| (full(el()), full(el())));
            (visuals.child(drawn), input)
        }
        Selected::Layer(_) => layer_canvas(s, v, visuals, lay, showing_original),
    };
    Some((visuals, input.child(pins(s, lay))))
}

/// The selected layer's drawing over the photo and its input: a brush paints, a gradient's
/// handles drag.
fn layer_canvas(
    s: &State,
    v: &View,
    mut visuals: El,
    lay: &StageLayout,
    showing_original: bool,
) -> (El, El) {
    let aspect = lay.aspect;
    let input = full(el().key("mask-input")).a11y_hidden();
    let Some((_, l, def)) = current_layer(s) else {
        return (visuals, full(el()));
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
            visuals = visuals.child(gradient_layer(s, map, eng.clone(), lay));
        }
        input.on_drag(move |s: &mut State, d: &mut Drag, tx| drag_handles(s, d, aspect, tx))
    } else {
        full(el())
    };
    (visuals, input)
}

/// A pin's touch target and dot, in points.
const PIN_HIT: f32 = 44.0;
const PIN_DOT: f32 = 14.0;

/// The top-level masks' pins on the photo while they show ([`pins_visible`]): one at each
/// mask's centre, tapping it selects the mask. A selected layer owns the photo (a brush paints
/// where its pin would be), so they hide then.
fn pins(s: &State, lay: &StageLayout) -> El {
    let mut host = full(el().key("mask-pins"));
    let Some(rec) = s.rec.as_ref() else {
        return host;
    };
    if !pins_visible(s) {
        return host;
    }
    let img = lay.baked.image_rect(lay.size[0], lay.size[1], lay.aspect);
    let selected = s.masks.open_mask();
    let names = shown_names(rec, None);
    for m in top_masks(rec) {
        let id = m.id;
        let Some(at) = pin_at(s, id) else { continue };
        let name = names
            .iter()
            .find_map(|(m, n)| (*m == id).then_some(n.as_str()))
            .unwrap_or_default();
        let (x, y) = (img[0] + at[0] * img[2], img[1] + at[1] * img[3]);
        let on = selected == Some(id);
        let dot = el()
            .size(PIN_DOT, PIN_DOT)
            .radius(PIN_DOT * 0.5)
            .fill(if on {
                mask_colour(id)
            } else {
                Color::BLACK.alpha(0.35)
            })
            .border(2.0, if on { Color::WHITE } else { mask_colour(id) })
            .a11y_hidden();
        host = host.child(
            el().key(format!("mask-pin-{}", id.0))
                .absolute(x - PIN_HIT * 0.5, y - PIN_HIT * 0.5)
                .size(PIN_HIT, PIN_HIT)
                .center()
                .role("button")
                .label(format!("Select {name}"))
                .transition(Transition::none())
                .child(dot)
                .on_press(move |s: &mut State| select_mask(s, Some(id))),
        );
    }
    host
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
    let shown = s.masks.shown.filter(|k| k.mask == mask)?;
    // A stale image stays only while the overlay was up already (pinned, or for a layer); a
    // flash shows nothing until the mask as it is now lands, never the mask as it was.
    let current = wanted_overlay(s).is_some_and(|w| shown.same(w));
    (current || overlay_up(s)).then_some(&s.masks.overlay_px)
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

/// A gradient's lines (a shape) and its handles ([`widgets::handle_el`], which keep their size
/// while the photo scales live), laid out for `lay`.
fn gradient_layer(s: &State, map: Mapping, eng: Arc<Engine>, lay: &StageLayout) -> El {
    let (baked, aspect) = (lay.baked.clone(), lay.aspect);
    // Mapped once: only the stage size can change between rebuilds of the view.
    let unit = map.handles(&eng, [0.0, 0.0, 1.0, 1.0]);
    let place = move |img: [f32; 4]| -> Vec<(String, [f32; 2])> {
        unit.iter()
            .map(|(id, p)| {
                let at = [img[0] + p[0] * img[2], img[1] + p[1] * img[3]];
                (id.clone(), at)
            })
            .collect()
    };
    let img = baked.image_rect(lay.size[0], lay.size[1], aspect);
    let mut dots = place(img);
    // The center is drawn last: at 100 % feather it covers the feather handle it beats.
    dots.sort_by_key(|(id, _)| id == "center");
    let mut layer = full(el().key("mask-handles"))
        .shape_with(move |[w, h], _| {
            let img = baked.image_rect(w, h, aspect);
            gradient_shape(&place(img), img[2].hypot(img[3]))
        })
        .a11y_hidden();
    for (id, at) in dots {
        layer = layer.child(widgets::handle_el(
            format!("mask-handle-{id}"),
            at,
            &s.handle_live_scale,
        ));
    }
    layer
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

/// A row's main part: icon, name and a small second line, pressable.
/// The name of `renames` is a [`crate::rename::name_button`]: tapping it renames `renames`
/// rather than pressing the row.
fn row_main(
    s: &State,
    icon_id: &str,
    name: String,
    detail: &str,
    enabled: bool,
    renames: InstanceId,
) -> El {
    let t = tok::theme(true);
    // Room for a layer's name before the row's buttons take it.
    let mut names = col().grow(1.0).min_w(NAME_MIN_W).justify_center().child(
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

/// The least width a layer row gives its name: what is left on a 320 pt phone beside the
/// row's handle and its eye, edit and × (it grows on wider ones).
const NAME_MIN_W: f32 = 72.0;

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

/// The panel of the open layer: the editor's tool panel on its source (its header pinned),
/// with how the layer joins the mask.
pub(crate) fn layer_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let Some((m, l, def)) = current_layer(s).filter(|(_, l, _)| l.source.id == id) else {
        return PanelParts::body(col());
    };
    let first = is_first(m, id);
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: crate::slider_track_h(s),
        state: s,
    };
    let header = instance_header(s, def, &l.source);
    let mut c = col().key(format!("panel-layer-{}", id.0)).w_full().child(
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
            row().w_full().h(HINT_H).center_y().child(
                text("The first layer always adds.")
                    .font(type_::LABEL)
                    .color(tok::theme(true).text_secondary),
            ),
        );
    }
    for spec in layer_specs(def) {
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
                    ctl.track_h,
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
        ctl.track_h,
    ));
    PanelParts::new(header, c.children(crate::packed_tail(s)))
}

/// The "first layer always adds" line's height.
const HINT_H: f32 = 20.0;

/// Whether layer `id` is `m`'s first, whose combine is fixed to Add.
fn is_first(m: &MaskStack, id: InstanceId) -> bool {
    let layers = &m.mask.layers;
    let at = layers.iter().position(|l| l.source.id == id);
    at.is_some_and(|i| always_adds(layers, i))
}

/// The parameters a layer panel shows, in its order. Positions are dragged on the photo and
/// strokes painted there, so neither shows. Erase is switched while painting, so it comes
/// first; the color picker is tall, so last.
fn layer_specs(def: &ToolDef) -> Vec<&ParamSpec> {
    let mut specs: Vec<_> = def
        .params
        .iter()
        .filter(|p| !p.hidden && !matches!(p.kind, ParamKind::Point { .. } | ParamKind::Strokes))
        .collect();
    specs.sort_by_key(|p| match p.kind {
        ParamKind::Bool { .. } => 0,
        ParamKind::Color { .. } => 2,
        _ => 1,
    });
    specs
}

/// The rows of layer `id`'s panel under its header, as [`layer_panel`] lays them out `width`
/// wide: the combine row, the first layer's hint, its controls and Layer strength.
pub(crate) fn layer_rows(s: &State, id: InstanceId, width: f32) -> Option<crate::Rows> {
    use crate::Rows;
    let (m, _, def) = current_layer(s).filter(|(_, l, _)| l.source.id == id)?;
    let head = crate::SEGMENTED_H + if is_first(m, id) { HINT_H } else { 0.0 };
    let controls = layer_specs(def)
        .into_iter()
        .try_fold(Rows::fixed(head), |rows, spec| {
            Some(rows + crate::control_rows(&spec.kind, width)?)
        })?;
    Some(controls + Rows::sliders(1))
}

/// The type dialog, while open: a cell per layer type, over a scrim that closes it. The choice
/// makes a new mask holding it, or adds a layer of it to the selected mask.
pub(crate) fn picker_dialog(s: &State) -> Option<[El; 2]> {
    let picker = s.masks.view.as_ref()?.picker?;
    let (eng, rec) = (s.engine.as_ref()?, s.rec.as_ref()?);
    let t = tok::theme(true);
    let title = match picker {
        Picker::Create => "New mask".to_string(),
        Picker::Join => format!("Add to {}", mask_title(rec, current(s)?.id)),
    };
    const GAP: f32 = 4.0;
    let n = LAYER_TOOLS.len() as f32;
    // The cells share the card's width, so every type shows in one row even on a narrow phone.
    let inner = (rune::memo::layout_size("app").map_or(MENU_W, |[w, _]| w) - 32.0).min(MENU_W)
        - 2.0 * DIALOG_PAD;
    let cell_w = ((inner - GAP * (n - 1.0)) / n).min(crate::TOOL_CELL_W);
    let mut grid = row().key("mask-types").w_full().gap(GAP).justify_center();
    for tool in LAYER_TOOLS {
        let Some(def) = eng.registry().tool(&ToolId::new(tool)) else {
            continue;
        };
        grid = grid.child(
            tool_cell(
                s,
                format!("mask-type-{}", def.id),
                &def.id.0,
                tool_label(def),
                &def.name,
                false,
            )
            .w(cell_w)
            .on_press(move |s: &mut State| pick(s, &ToolId::new(tool))),
        );
    }
    let card = col()
        .key("mask-picker")
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(MENU_W)
        .padding(DIALOG_PAD)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, |s: &mut State| {
            close_picker(s);
        })
        .child(
            text(title)
                .key("mask-picker-title")
                .font(type_::SECTION)
                .color(t.text_secondary)
                .px(4.0)
                .truncate(),
        )
        .child(grid);
    Some(modal_layers("mask-picker", 0.45, card, [0.0; 2]))
}

/// The type dialog's padding.
const DIALOG_PAD: f32 = 12.0;

/// The selected mask's whole feather `id`: a bottom panel like a tool's, in place of the Layers
/// panel it is reached from, so the mask's edge stays in sight while its radius is dragged.
/// Its header holds a back button to the Layers panel and the Feather switch (off keeps the
/// amount); the Layers cell closes it.
pub(crate) fn feather_panel(
    s: &State,
    id: InstanceId,
    k: &Kit,
    width: f32,
    scale: f32,
) -> PanelParts {
    let (Some(inst), Some(eng)) = (s.find_instance(id), s.engine.as_ref()) else {
        return PanelParts::body(col());
    };
    let Some(def) = eng.registry().tool(&inst.tool) else {
        return PanelParts::body(col());
    };
    let t = tok::theme(true);
    let header = row()
        .w_full()
        .h(PANEL_HEADER_H)
        .gap(2.0)
        .center_y()
        .child(
            entry_button(s, "mask-feather-back".into(), "ui:back", "Back to layers")
                .h(PANEL_HEADER_H)
                .on_press(feather_back),
        )
        .child(icon(s, &inst.tool.0, 24.0))
        .child(
            text(def.name.clone())
                .font(type_::TITLE)
                .color(t.text)
                .grow(1.0)
                .min_w(0.0)
                .pl(6.0)
                .truncate(),
        )
        .child(
            feather_switch(inst.enabled)
                .h(PANEL_HEADER_H)
                .on_press(|s: &mut State| {
                    if let Some(mask) = s.masks.open_mask() {
                        toggle_feather(s, mask);
                    }
                }),
        );
    let ctl = Ctl {
        k,
        id,
        width,
        scale,
        track_h: crate::slider_track_h(s),
        state: s,
    };
    PanelParts::new(
        header.key("mask-feather-header"),
        col()
            .key(format!("panel-mask-feather-{}", id.0))
            .w_full()
            .children(ctl.tool_params(def, inst))
            .children(crate::packed_tail(s)),
    )
}

// ── menus ───────────────────────────────────────────────────────────

fn set_menu(s: &mut State, menu: Option<InstanceId>) {
    if let Some(v) = &mut s.masks.view {
        v.menu = menu;
    }
}

/// The actions of a mask (a long press on its thumbnail, or ⋯ in the Layers panel), while
/// open: rename, duplicate (a top-level mask) and delete. Hide / Show, Invert and Feather are
/// the Layers panel's ([`layers_header`]).
pub(crate) fn menu(s: &State) -> Option<[El; 2]> {
    let id = s.masks.view.as_ref()?.menu?;
    let rec = s.rec.as_ref()?;
    find_stack(&rec.stack, id)?;
    let t = tok::theme(true);
    let title = mask_title(rec, id);
    let close = move |s: &mut State| set_menu(s, None);
    let top = rec.stack.iter().any(|e| e.id() == id);
    let mut items = vec![
        menu_item(s, "mask-rename", "ui:edit", "Rename").on_press_tx(move |s: &mut State, tx| {
            close(s);
            let now = tx.clock().max(s.clock);
            crate::rename::open(s, id, now);
        }),
    ];
    if top {
        items.push(
            menu_item(s, "mask-duplicate", "ui:add", "Duplicate").on_press(move |s: &mut State| {
                close(s);
                duplicate_mask(s, id);
            }),
        );
    }
    items.push(menu_item(s, "mask-delete", "ui:remove", "Delete").on_press(
        move |s: &mut State| {
            close(s);
            delete_mask(s, id);
        },
    ));
    let body = col().w_full().gap(2.0).children(items);
    let card = col()
        .key("mask-menu")
        .role("dialog")
        .label(title.clone())
        .w_full()
        .max_w(MENU_W)
        .max_h(560.0)
        .padding(12.0)
        .gap(8.0)
        .radius(20.0)
        .fill(t.card)
        .border(1.0, t.card_border)
        .modal(true, close)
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

/// The actions menu's width.
const MENU_W: f32 = 360.0;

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

/// [`crate::scene_photo`]'s Mask mode states (`PRISM_SNAP_MASKS`): the bar of a photo
/// without masks (`empty`); a layer selected, of two (`brush`) or one (`radial`, `linear`,
/// `color`); the mask of two layers selected (`layers`), with its actions (`menu`), beside a
/// second mask (`list`), or adjusting it with Basic (`adjust`). The caller renders the preview,
/// then [`scene_overlay`] the overlay.
pub(crate) fn scene(s: &mut State, mode: &str) {
    enter(s, None);
    if mode == "empty" {
        return;
    }
    let set = |s: &mut State, key: &str, v: ParamValue| {
        if let Some(id) = s.masks.open_layer() {
            let path = [Seg::Key(key.into())];
            crate::set_param_value(s, id, &path, v, Quality::Final);
        }
    };
    let tool = |name: &str| ToolId::new(&format!("builtin.mask.{name}"));
    let first = if matches!(mode, "radial" | "linear" | "color") {
        mode
    } else {
        "radial"
    };
    let Some((mask, _)) = create_mask(s, &tool(first)) else {
        return;
    };
    select_mask(s, Some(mask));
    if let Some(id) = current(s)
        .and_then(|m| m.mask.layers.first())
        .map(|l| l.source.id)
    {
        select_layer(s, id);
    }
    if first == "radial" {
        set(s, "angle", ParamValue::Float(25.0));
        set(s, "radius_x", ParamValue::Float(0.32));
        set(s, "center", ParamValue::Point(Pt::new(0.5, 0.5)));
    }
    if mode == "color" {
        set(s, "color", ParamValue::Color([0.2, 0.08, 0.95]));
    }
    if !matches!(mode, "radial" | "linear" | "color") {
        add_layer(s, &tool("brush"), Combine::Add);
        eyedropper::disarm(s);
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
    eyedropper::disarm(s);
    match mode {
        "layers" => select_mask(s, Some(mask)),
        "menu" => {
            select_mask(s, Some(mask));
            set_menu(s, Some(mask));
        }
        "list" => {
            if let Some((second, _)) = create_mask(s, &tool("linear")) {
                select_mask(s, Some(second));
            }
        }
        "adjust" => {
            select_mask(s, Some(mask));
            crate::add_tool(s, &ToolId::new("builtin.basic"));
        }
        _ => {}
    }
    // The overlay shows as if it had just flashed.
    if let Some(v) = &mut s.masks.view {
        v.overlay = true;
    }
}

/// The scene's overlay and pins, rendered on the spot.
pub(crate) fn scene_overlay(s: &mut State) {
    let (Some(eng), Some(rec)) = (s.engine.clone(), s.rec.clone()) else {
        return;
    };
    if let Some(key) = wanted_overlay(s)
        && let Ok(img) = render_overlay(
            &eng,
            &rec,
            key.mask,
            key.long_edge as f32,
            PREVIEW_LONG_EDGE,
            false,
        )
    {
        let edit_rev = s.edit_rev;
        apply_overlay(s, OverlayOut { key, edit_rev, img });
    }
    let open_gen = s.open_gen.load(Ordering::SeqCst);
    for m in top_masks(&rec) {
        let at = match pin_source(&eng, m) {
            None => None,
            Some(PinSource::Handles(inst)) => handles_centre(&eng, &rec, inst),
            Some(PinSource::Centroid) => {
                render_overlay(&eng, &rec, m.id, PIN_LONG_EDGE, PIN_LONG_EDGE, false)
                    .ok()
                    .and_then(|img| centroid(img.w, img.h, &img.rgba))
            }
        };
        let key = pin_key(&eng, &rec, m, open_gen);
        s.masks.pins.insert(m.id, Pin { key, at });
    }
}

#[cfg(test)]
#[path = "masks_tests.rs"]
pub(crate) mod tests;
