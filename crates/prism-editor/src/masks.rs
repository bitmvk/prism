use crate::UiIcon;
use crate::document::ContentVersion;
use crate::document::{Change, Progress};
use crate::document::{DrawnVersion, OverlayDrawnVersion};
use crate::fit_size::FitRoom;
use crate::geometry::{ImageSize, StagePt, StageRect, StageSize, UvPt};
use crate::gpu_image::GpuImage;
use crate::jobs::{AppWake, Background};
use crate::kept::{Kept, Versioned};
use crate::params::ChoiceRefused;
use crate::render::{Priority, SUPERSEDED, preview_with, render_failure};
use crate::{
    Ctl, Field, HEADER_H, PANEL_HEADER_H, PanelParts, PanelView, Place, QUICK_LONG_EDGE,
    RUNE_TOUCH_SLOP_PT, STACK_ROW_GAP, STACK_ROW_H, StageLayout, State, ToastKind,
    choose_in_record, entry_button, entry_row, eyedropper, guard, header_button, history, icon,
    instance_header, instance_name, reorder_handle, reorder_row, report_refusal_of, segment_button,
    segmented_control, tool_label, value_entry, widgets,
};
use prism_core::RenderScale;
use prism_core::edit::{
    Combine, EditRecord, HeldParams, InstanceId, Mask, MaskLayer, MaskStack, Node, RecordEdit,
    StackEntry, walk_entries,
};
use prism_core::engine::RenderRequest;
use prism_core::geom::{Pt, Rect};
use prism_core::params::{ParamKind, ParamPath, ParamSpec, ParamValue, Stroke, StrokeEdit};
use prism_core::render::{Cancel, Coverage, MaskOverlay, Render};
use prism_core::tool::Caller;
use prism_core::tool::{
    Category, Ctx, Hook, HookFailure, InputKind, StrokeEvent, ToolDef, ToolId, ToolOutput,
};
use prism_core::util::ContentHash;
use prism_core::{Engine, Instance, Params};
use rune::tok::{self, type_};
use rune::{
    Color, Drag, Edge, El, HasPopup, Live, Phase, ScrollSpec, Shape, Transition, Tx, col, el, row,
    text,
};
use rune_kit::Kit;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

mod panels;
pub(crate) use panels::*;

const LAYER_ORDER: [&str; 5] = [
    "bitmvk.mask.brush",
    "bitmvk.mask.linear",
    "bitmvk.mask.radial",
    "bitmvk.mask.color",
    "bitmvk.mask.luminance",
];
pub(crate) fn layer_tools(eng: &Engine) -> Vec<&ToolDef> {
    let mut defs: Vec<&ToolDef> = (eng.registry().tools())
        .filter(|d| {
            d.output == ToolOutput::Mask
                && d.input != InputKind::Mask
                && d.category == Some(Category::Masking)
                && !AI_LAYER_TYPES.iter().any(|t| t.tool == d.id.0)
                && d.id.0 != crate::color_pick::AREA_TOOL
        })
        .collect();
    let rank = |d: &ToolDef| {
        LAYER_ORDER
            .iter()
            .position(|t| *t == d.id.0)
            .unwrap_or(LAYER_ORDER.len())
    };
    defs.sort_by(|a, b| (rank(a), &a.name, &a.id).cmp(&(rank(b), &b.name, &b.id)));
    defs
}

pub(crate) const AI_LAYER_TYPES: [LayerType; 2] = [
    LayerType {
        key: "subject",
        tool: crate::ai_masks::SUBJECT,
        icon: LayerIcon::TheToolsOwn,
        name: "Subject",
        invert: false,
    },
    LayerType {
        key: "background",
        tool: crate::ai_masks::SUBJECT,
        icon: LayerIcon::Ui(UiIcon::MaskBackground),
        name: "Background",
        invert: true,
    },
];

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum LayerIcon {
    TheToolsOwn,
    Ui(UiIcon),
}

impl LayerType {
    pub(crate) fn icon<'a>(&self, tool: &'a ToolId) -> crate::IconId<'a> {
        match self.icon {
            LayerIcon::TheToolsOwn => crate::IconId::Tool(tool),
            LayerIcon::Ui(icon) => icon.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LayerType {
    pub(crate) key: &'static str,
    pub(crate) tool: &'static str,
    pub(crate) icon: LayerIcon,
    pub(crate) name: &'static str,
    pub(crate) invert: bool,
}

const FEATHER_TOOL: &str = "bitmvk.mask.feather";
pub(crate) const OVERLAY_ALPHA: f32 = 0.5;
pub(crate) const OVERLAY_RGB: [u8; 3] = [235, 40, 40];
pub(crate) const FLASH_SECS: f64 = 0.8;
const STROKE_POINT_GAP_PT: f32 = 1.0;
const FULL_PRESSURE: f32 = 1.0;
const STROKE_CANCEL_SECS: f64 = 0.3;
const STROKE_SHOW_SLOP_PT: f32 = 4.0;
const PIN_CENTROID_LONG_EDGES_PX: [f32; 2] = [128.0, QUICK_LONG_EDGE];

pub(crate) struct Masks {
    view: Option<View>,
    overlay_req: Background<Result<OverlayOut, String>>,
    epoch: Arc<AtomicU64>,
    overlay: GpuImage,
    shown: Option<OverlayKey>,
    requested: Option<(OverlayKey, DrawnVersion)>,
    failed: Option<OverlayKey>,
    content: std::cell::Cell<Option<(DrawnVersion, InstanceId, u64)>>,
    preview: Option<PreviewShown>,
    preview_overlay: GpuImage,
    cursor: Live<[f32; 2]>,
    pins: HashMap<InstanceId, Pin>,
    pin_keys: Vec<PinKey>,
    pin_keys_of: Option<(DrawnVersion, OverlayDrawnVersion, crate::session::SessionId)>,
    pin_req: Background<Result<Pin, String>>,
    pin_asked: Option<PinKey>,
    names: Kept<ContentVersion, MaskNames>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LayerChange {
    Toggle(InstanceId),
    Delete(InstanceId),
    Move { from: usize, to: usize },
}

impl LayerChange {
    fn apply(self, layers: &mut Vec<MaskLayer>) {
        match self {
            LayerChange::Toggle(id) => {
                if let Some(l) = layers.iter_mut().find(|l| l.source.id() == id) {
                    l.source.set_enabled(!l.source.enabled());
                }
            }
            LayerChange::Delete(id) => layers.retain(|l| l.source.id() != id),
            LayerChange::Move { from, to } => {
                if from < layers.len() && to < layers.len() {
                    let l = layers.remove(from);
                    layers.insert(to, l);
                }
            }
        }
    }
}

struct Confirm {
    change: LayerChange,
    layer: String,
    dont_show: bool,
}

impl Masks {
    pub(crate) fn in_flight(&self) -> bool {
        self.overlay_req.in_flight() || self.pin_req.in_flight()
    }

    pub(crate) fn new(wake: &AppWake) -> Self {
        Self {
            view: None,
            overlay_req: wake.background(),
            epoch: Arc::new(AtomicU64::new(0)),
            overlay: GpuImage::new(),
            shown: None,
            requested: None,
            failed: None,
            content: std::cell::Cell::new(None),
            preview: None,
            preview_overlay: GpuImage::new(),
            cursor: Live::new([0.0, 0.0]),
            pins: HashMap::new(),
            pin_keys: Vec::new(),
            pin_keys_of: None,
            pin_req: wake.background(),
            names: Kept::new(crate::test_seam::Seen::MaskNamesComputed),
            pin_asked: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Selected {
    Mask,
    Layer(InstanceId),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Picker {
    Create,
    Join,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Flash {
    Off,
    Pending,
    Until(f64),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    None,
    Layers,
    Feather,
}

enum Modal {
    None,
    Picker(Picker),
    Menu(InstanceId),
    FirstLayerConfirm(Confirm),
}

struct View {
    mask: Option<InstanceId>,
    selected: Selected,
    panel: Panel,
    modal: Modal,
    overlay: bool,
    layer_overlay: bool,
    flash: Flash,
    seen_rev: DrawnVersion,
    seen: Option<(Mask, bool)>,
    stroke: Option<LiveStroke>,
    handle: Option<HandleDrag>,
    place: Option<InstanceId>,
    revealed: Option<InstanceId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OverlayKey {
    epoch: u64,
    mask: InstanceId,
    content: u64,
    overlay_drawn: OverlayDrawnVersion,
    long_edge: u32,
}

impl OverlayKey {
    fn same(self, other: OverlayKey) -> bool {
        OverlayKey {
            long_edge: other.long_edge,
            ..self
        } == other
    }
}

struct OverlayOut {
    key: OverlayKey,
    edit_rev: DrawnVersion,
    img: GpuImage,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PinKey {
    mask: InstanceId,
    content: u64,
    session_id: crate::session::SessionId,
}

#[derive(Clone, Copy, Debug)]
struct Pin {
    key: PinKey,
    at: Option<UvPt>,
}

#[derive(Clone, Copy)]
struct PreviewShown {
    mask: InstanceId,
    edit_rev: DrawnVersion,
}

struct LiveStroke {
    layer: InstanceId,
    map: Mapping,
    def: Arc<ToolDef>,
    ctx: Ctx,
    scratch: Params,
    start: HeldParams,
    strokes_before: usize,
    began: f64,
    moved: bool,
    dirty: bool,
    last_stage_pt: StagePt,
}

struct HandleDrag {
    layer: InstanceId,
    id: Option<String>,
    map: Mapping,
    def: Arc<ToolDef>,
    ctx: Ctx,
    start: HeldParams,
    press_screen_pt: StagePt,
    img: StageRect,
    moved: bool,
}

impl Masks {
    pub(crate) fn open(&self) -> bool {
        self.view.is_some()
    }

    pub(crate) fn open_mask(&self) -> Option<InstanceId> {
        self.view.as_ref()?.mask
    }

    pub(crate) fn open_layer(&self) -> Option<InstanceId> {
        match self.view.as_ref()?.selected {
            Selected::Layer(id) => Some(id),
            Selected::Mask => None,
        }
    }

    pub(crate) fn adjusted(&self) -> Option<InstanceId> {
        let v = self.view.as_ref()?;
        v.mask.filter(|_| v.selected == Selected::Mask)
    }

    pub(crate) fn layer_selected(&self) -> bool {
        self.open_layer().is_some()
    }

    pub(crate) fn reset(&mut self) {
        self.view = None;
        self.pins.clear();
        self.pin_keys.clear();
        self.pin_keys_of = None;
        self.drop_answers();
    }

    fn drop_answers(&mut self) {
        self.cancel_answers();
        self.shown = None;
    }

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

pub(crate) fn layer(rec: &EditRecord, id: InstanceId) -> Option<(&MaskStack, &MaskLayer)> {
    let m = rec.mask_holding(id)?;
    let l = m.mask.layers.iter().find(|l| l.source.id() == id)?;
    Some((m, l))
}

fn current(s: &State) -> Option<&MaskStack> {
    s.session.doc.rec()?.find_mask_stack(s.masks.open_mask()?)
}

pub(crate) fn current_layer(s: &State) -> Option<(&MaskStack, &MaskLayer, &ToolDef)> {
    let id = s.masks.open_layer()?;
    let (m, l) = layer(s.session.doc.rec()?, id)?;
    let def = s.engine.get()?.registry().tool(l.source.tool())?;
    Some((m, l, def))
}

fn edit_mask(s: &mut State, f: impl FnOnce(&mut MaskStack)) {
    if let Some(id) = s.masks.open_mask() {
        edit_mask_of(s, id, f);
    }
}

fn edit_mask_of(s: &mut State, id: InstanceId, f: impl FnOnce(&mut MaskStack)) {
    s.apply(Change::COMPLETED, |rec| edit_mask_in(rec, id, f));
}

fn edit_mask_in(rec: &mut RecordEdit<'_>, id: InstanceId, f: impl FnOnce(&mut MaskStack)) {
    if let Some(m) = rec.find_mask_stack_mut(id) {
        f(m);
        make_first_enabled_layer_add(m);
    }
}

fn make_first_enabled_layer_add(m: &mut MaskStack) {
    if let Some(l) = m.mask.layers.iter_mut().find(|l| l.source.enabled()) {
        l.combine = Combine::Add;
    }
}

fn is_first_enabled_layer(layers: &[MaskLayer], i: usize) -> bool {
    layers.iter().position(|l| l.source.enabled()) == Some(i)
}

fn edit_layer(s: &mut State, id: InstanceId, progress: Progress, f: impl FnOnce(&mut MaskLayer)) {
    let Some(mask) = s.masks.open_mask() else {
        return;
    };
    s.apply_to_instance(id, progress, |rec| {
        edit_mask_in(rec, mask, |m| {
            if let Some(l) = m.mask.layers.iter_mut().find(|l| l.source.id() == id) {
                f(l);
            }
        })
    });
}

pub(crate) fn toggle_layer(s: &mut State, id: InstanceId) {
    change_layers(s, LayerChange::Toggle(id));
}

fn change_layers(s: &mut State, change: LayerChange) {
    if !s.app_data.hide_first_layer_warning()
        && let Some(layer) = layer_that_would_turn_add(s, change)
    {
        if let Some(v) = &mut s.masks.view {
            v.modal = Modal::FirstLayerConfirm(Confirm {
                change,
                layer,
                dont_show: false,
            });
        }
        return;
    }
    apply_change(s, change);
}

fn layer_that_would_turn_add(s: &State, change: LayerChange) -> Option<String> {
    let (eng, rec, m) = (s.engine.get()?, s.session.doc.rec()?, current(s)?);
    let before = m
        .mask
        .layers
        .iter()
        .find(|l| l.source.enabled())
        .map(|l| l.source.id());
    let mut layers = m.mask.layers.clone();
    change.apply(&mut layers);
    let after = layers.iter().find(|l| l.source.enabled())?;
    (after.combine != Combine::Add && Some(after.source.id()) != before)
        .then(|| instance_name(eng, rec, &after.source))
}

fn apply_change(s: &mut State, change: LayerChange) {
    let LayerChange::Delete(id) = change else {
        return edit_mask(s, |m| change.apply(&mut m.mask.layers));
    };
    s.instance_menu = false;
    if s.masks.open_layer() == Some(id) {
        let mask = s.masks.open_mask();
        select_mask(s, mask);
    }
    match current(s) {
        Some(m) if s.phone() && m.mask.layers.iter().all(|l| l.source.id() == id) => {
            delete_mask(s, m.id());
            s.toast_what_happened("Last layer deleted \u{2014} mask removed", ToastKind::Info);
        }
        _ => edit_mask(s, |m| change.apply(&mut m.mask.layers)),
    }
}

pub(crate) fn set_density(s: &mut State, id: InstanceId, x: f32, progress: Progress) {
    if x.is_finite() {
        edit_layer(s, id, progress, |l| l.density = x.clamp(0.0, 1.0));
    }
}

fn all_masks(rec: &EditRecord) -> Vec<&MaskStack> {
    let mut out = Vec::new();
    walk_entries(rec.stack(), |n, _| {
        if let Node::Mask(m) = n
            && m.preset().is_none()
        {
            out.push(m);
        }
        ControlFlow::<()>::Continue(())
    });
    out
}

#[derive(Debug, PartialEq)]
pub(crate) struct MaskNames(Vec<(InstanceId, String)>);

impl MaskNames {
    pub(crate) fn of(rec: &EditRecord) -> Self {
        Self::with_the_own_name_of(rec, None)
    }

    pub(crate) fn default_for(rec: &EditRecord, id: InstanceId) -> String {
        Self::with_the_own_name_of(rec, Some(id))
            .title(id)
            .to_string()
    }

    fn with_the_own_name_of(rec: &EditRecord, plain: Option<InstanceId>) -> Self {
        let own = |m: &MaskStack| {
            m.name
                .as_deref()
                .filter(|n| !n.trim().is_empty() && Some(m.id()) != plain)
                .map(str::to_string)
        };
        let masks = all_masks(rec);
        let mut presets = Vec::new();
        walk_entries(rec.stack(), |n, _| {
            if let Node::Mask(m) = n
                && m.preset().is_some()
            {
                let name = match plain == Some(m.id()) {
                    true => crate::presets_ui::UNNAMED,
                    false => crate::presets_ui::preset_name(m),
                };
                presets.push((m.id(), name.to_string()));
            }
            ControlFlow::<()>::Continue(())
        });
        let mut taken: std::collections::HashSet<String> =
            masks.iter().filter_map(|m| own(m)).collect();
        Self(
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
                    (m.id(), name)
                })
                .chain(presets)
                .collect(),
        )
    }

    pub(crate) fn title(&self, id: InstanceId) -> &str {
        self.0
            .iter()
            .find_map(|(m, n)| (*m == id).then_some(n.as_str()))
            .unwrap_or_default()
    }

    fn first_free(&self, base: &str) -> String {
        (1..)
            .map(|n| format!("{base} {n}"))
            .find(|name| self.0.iter().all(|(_, n)| n != name))
            .unwrap_or_default()
    }
}

impl State {
    pub(crate) fn mask_names(&self) -> Versioned<MaskNames> {
        let content = self.session.doc.content_version();
        self.masks.names.get(content, || {
            self.session
                .doc
                .rec()
                .map(MaskNames::of)
                .unwrap_or(MaskNames(Vec::new()))
        })
    }
}

fn new_layer(rec: &mut RecordEdit<'_>, def: &ToolDef, combine: Combine) -> MaskLayer {
    MaskLayer {
        source: rec.instance(def),
        combine,
        density: 1.0,
        invert: false,
    }
}

pub(crate) fn create_empty_mask(s: &mut State) -> Option<InstanceId> {
    if s.open_in_flight() || s.session.doc.rec().is_none() {
        return None;
    }
    let mut added = None;
    s.apply(Change::COMPLETED, |rec| {
        let m = rec.mask_stack("", Mask::default());
        added = Some(m.id());
        rec.push(Place::Stack, StackEntry::Masked(m));
    });
    close_panels_of_mode(s);
    select_mask(s, added);
    added
}

fn create_mask(s: &mut State, tool: &ToolId) -> Option<(InstanceId, InstanceId)> {
    create_mask_with(s, tool, |_, _, _| {})
}

pub(crate) fn create_mask_with(
    s: &mut State,
    tool: &ToolId,
    init: impl FnOnce(&Engine, &mut RecordEdit<'_>, InstanceId),
) -> Option<(InstanceId, InstanceId)> {
    let eng = s.engine.cloned()?;
    let def = eng.registry().tool(tool).cloned()?;
    if s.open_in_flight() || s.session.doc.rec().is_none() {
        return None;
    }
    let mut added = None;
    s.apply(Change::COMPLETED, |rec| {
        let mut m = rec.mask_stack("", Mask::default());
        let l = new_layer(rec, &def, Combine::Add);
        let id = l.source.id();
        added = Some((m.id(), id));
        m.mask.layers.push(l);
        rec.push(Place::Stack, StackEntry::Masked(m));
        init(&eng, rec, id);
    });
    added
}

fn layer_mut<'r>(rec: &'r mut RecordEdit<'_>, id: InstanceId) -> Option<&'r mut MaskLayer> {
    let mask = rec.mask_holding(id)?.id();
    let m = rec.find_mask_stack_mut(mask)?;
    m.mask.layers.iter_mut().find(|l| l.source.id() == id)
}

pub(crate) fn add_layer(s: &mut State, tool: &ToolId, combine: Combine) {
    if tool.0 == crate::ai_masks::SUBJECT {
        let model = crate::ai_masks::default_model(s);
        return add_ai_layer(s, AI_LAYER_TYPES[0], Some(combine), model);
    }
    add_layer_with(s, tool, combine, |_, _, _| {});
}

fn add_layer_with(
    s: &mut State,
    tool: &ToolId,
    combine: Combine,
    init: impl FnOnce(&Engine, &mut RecordEdit<'_>, InstanceId),
) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(def) = eng.registry().tool(tool).cloned() else {
        return;
    };
    let Some(mask) = current(s).map(|m| m.id()) else {
        return;
    };
    let mut added = None;
    s.apply(Change::COMPLETED, |rec| {
        let layer = new_layer(rec, &def, combine);
        let id = layer.source.id();
        let Some(m) = rec.find_mask_stack_mut(mask) else {
            return;
        };
        m.mask.layers.push(layer);
        make_first_enabled_layer_add(m);
        added = Some(id);
        init(&eng, rec, id);
    });
    if let Some(id) = added {
        layer_added(s, id, &def);
    }
}

fn layer_added(s: &mut State, id: InstanceId, def: &ToolDef) {
    select_layer(s, id);
    if let Some(v) = &mut s.masks.view {
        v.place = def.callbacks.defines(Hook::Drag).then_some(id);
    }
}

fn move_layer(s: &mut State, from: usize, to: usize) {
    change_layers(s, LayerChange::Move { from, to });
}

pub(crate) fn delete_layer(s: &mut State, id: InstanceId) {
    change_layers(s, LayerChange::Delete(id));
}

fn delete_layer_now(s: &mut State, id: InstanceId) {
    let converted = layer_that_would_turn_add(s, LayerChange::Delete(id));
    apply_change(s, LayerChange::Delete(id));
    if let Some(name) = converted {
        s.toast_what_happened(format!("{name} now acts as Add"), ToastKind::Info);
    }
}

pub(crate) fn feather_of(m: &MaskStack) -> Option<&Instance> {
    m.mask.modifiers.iter().find(|i| i.tool().0 == FEATHER_TOOL)
}

pub(crate) fn open_feather(s: &mut State, mask: InstanceId) {
    if s.masks.open_mask() != Some(mask) {
        return;
    }
    if current(s).and_then(feather_of).is_none() {
        add_feather(s, mask);
    }
    end_gesture(s);
    s.close_panels();
    if let Some(v) = &mut s.masks.view {
        v.selected = Selected::Mask;
        v.panel = Panel::Feather;
    }
}

fn add_feather(s: &mut State, mask: InstanceId) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(def) = eng.registry().tool(&ToolId::new(FEATHER_TOOL)).cloned() else {
        return;
    };
    s.apply(Change::COMPLETED, |rec| {
        let inst = rec.instance(&def);
        if let Some(m) = rec.find_mask_stack_mut(mask) {
            m.mask.modifiers.push(inst);
        }
    });
}

fn feather_back(s: &mut State) {
    if let Some(v) = &mut s.masks.view {
        v.panel = Panel::Layers;
    }
}

fn toggle_feather(s: &mut State, mask: InstanceId) {
    let has = s
        .session
        .doc
        .rec()
        .and_then(|r| r.find_mask_stack(mask))
        .and_then(feather_of)
        .is_some();
    if !has {
        return add_feather(s, mask);
    }
    edit_mask_of(s, mask, |m| {
        if let Some(f) = m
            .mask
            .modifiers
            .iter_mut()
            .find(|i| i.tool().0 == FEATHER_TOOL)
        {
            f.set_enabled(!f.enabled());
        }
    });
}

fn delete_mask(s: &mut State, id: InstanceId) {
    crate::remove_entry(s, id);
    if s.masks.open_mask() == Some(id) {
        let next = s
            .session
            .doc
            .rec()
            .and_then(|r| top_masks(r).last().map(|m| m.id()));
        select_mask(s, next);
    }
}

fn duplicate_mask(s: &mut State, id: InstanceId) {
    let mut copied = None;
    s.apply(Change::COMPLETED, |rec| {
        let Some((place, at)) = crate::stack::place_of(rec, id) else {
            return;
        };
        let original = rec.entries_at(place)[at].clone();
        let StackEntry::Masked(mut m) = rec.adopt(original) else {
            return;
        };
        if let Some(name) = m.name.as_deref().filter(|n| !n.trim().is_empty()) {
            let base = name.split(" copy").next().unwrap_or_default();
            m.name = Some(MaskNames::of(rec).first_free(&format!("{base} copy")));
        }
        copied = Some(m.id());
        rec.insert(place, at + 1, StackEntry::Masked(m));
    });
    if copied.is_some() {
        select_mask(s, copied);
    }
}

pub(crate) fn enter(s: &mut State, mask: Option<InstanceId>) {
    if s.open_in_flight() || s.session.doc.rec().is_none() {
        return;
    }
    if !s.masks.open() {
        switch(s);
        s.masks.view = Some(View {
            mask: None,
            selected: Selected::Mask,
            panel: Panel::None,
            modal: Modal::None,
            overlay: false,
            layer_overlay: true,
            flash: Flash::Off,
            seen_rev: s.session.doc.drawn_version(),
            seen: None,
            stroke: None,
            handle: None,
            place: None,
            revealed: None,
        });
    }
    let mask = mask.or_else(|| {
        s.session
            .doc
            .rec()
            .and_then(|r| top_masks(r).last().map(|m| m.id()))
    });
    select_mask(s, mask);
}

pub(crate) fn select_mask(s: &mut State, mask: Option<InstanceId>) {
    let Some(v) = &s.masks.view else { return };
    let other = v.mask != mask;
    let from_layer = v.selected != Selected::Mask;
    let panel = match v.panel {
        Panel::Feather if !other && !from_layer => Panel::Feather,
        Panel::None if !from_layer => Panel::None,
        _ => Panel::Layers,
    };
    if other || from_layer {
        end_gesture(s);
    }
    if other {
        s.close_panels();
        s.masks.drop_answers();
    }
    let rev = s.session.doc.drawn_version();
    if let Some(v) = &mut s.masks.view {
        if other {
            v.revealed = None;
        }
        v.mask = mask;
        v.selected = Selected::Mask;
        v.place = None;
        v.panel = panel;
        v.close_picker();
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

pub(crate) fn select_layer(s: &mut State, id: InstanceId) {
    end_gesture(s);
    if let Some(v) = &mut s.masks.view {
        v.selected = Selected::Layer(id);
        v.close_picker();
        v.place = None;
        v.leave_feather();
        v.layer_overlay = true;
        v.flash = Flash::Off;
    }
}

fn end_gesture(s: &mut State) {
    end_stroke(s);
    cancel_handle(s);
    s.end_drags();
    s.instance_menu = false;
    s.session.drags.stack = None;
    value_entry::close(s);
    eyedropper::disarm(s);
}

fn open_picker(s: &mut State, picker: Picker) {
    let Some(v) = &s.masks.view else { return };
    if picker == Picker::Join && v.mask.is_none() {
        return;
    }
    end_gesture(s);
    if let Some(v) = &mut s.masks.view {
        v.modal = Modal::Picker(picker);
    }
}

pub(crate) fn close_menu(s: &mut State) -> bool {
    s.masks.view.as_mut().is_some_and(|v| {
        let open = v.menu().is_some();
        if open {
            v.modal = Modal::None;
        }
        open
    })
}

pub(crate) fn close_picker(s: &mut State) -> bool {
    s.masks
        .view
        .as_mut()
        .is_some_and(|v| v.take_picker().is_some())
}

pub(crate) fn close_panels_of_mode(s: &mut State) {
    if s.masks.layer_selected() {
        end_stroke(s);
        cancel_handle(s);
    }
    if let Some(v) = &mut s.masks.view {
        v.panel = Panel::None;
        if v.selected != Selected::Mask {
            v.selected = Selected::Mask;
            v.place = None;
        }
    }
}

pub(crate) fn press_mask(s: &mut State, id: InstanceId) {
    if s.masks.open_mask() != Some(id) {
        select_mask(s, Some(id));
    }
}

pub(crate) fn tap_layers(s: &mut State) {
    let Some(v) = &s.masks.view else { return };
    if v.mask.is_none() {
        return;
    }
    end_gesture(s);
    if back_to_mask(s) {
        return;
    }
    if layers_open(s) {
        return close_panels_of_mode(s);
    }
    s.close_panels();
    if let Some(v) = &mut s.masks.view {
        v.panel = Panel::Layers;
    }
}

pub(crate) fn layers_open(s: &State) -> bool {
    matches!(
        crate::panel_view(s),
        PanelView::MaskLayers(_) | PanelView::MaskFeather(_)
    )
}

pub(crate) fn covers_tools(s: &State) -> bool {
    layers_open(s) || matches!(crate::panel_view(s), PanelView::Layer(_))
}

pub(crate) fn feather_open(s: &State) -> bool {
    s.masks
        .view
        .as_ref()
        .is_some_and(|v| v.panel == Panel::Feather)
}

pub(crate) fn choose_type(s: &mut State, picker: Picker, key: &str) {
    let Some(v) = &mut s.masks.view else { return };
    v.modal = Modal::Picker(picker);
    match AI_LAYER_TYPES.iter().find(|t| t.key == key) {
        Some(ty) => pick_ai(s, *ty),
        None => pick(s, &ToolId::new(key)),
    }
}

fn pick(s: &mut State, tool: &ToolId) {
    let Some(picker) = s.masks.view.as_mut().and_then(View::take_picker) else {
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
                .cloned()
                .and_then(|e| e.registry().tool(tool).cloned())
            {
                layer_added(s, id, &def);
            }
        }
        Picker::Join => add_layer(s, tool, Combine::Add),
    }
}

pub(crate) fn add_ai_layer(
    s: &mut State,
    ty: LayerType,
    join: Option<Combine>,
    model: Option<prism_core::host::ModelId>,
) {
    let tool = ToolId::new(ty.tool);
    let mut chosen = None;
    let init = |eng: &Engine, rec: &mut RecordEdit<'_>, id: InstanceId| {
        if let Some(l) = layer_mut(rec, id) {
            l.invert = ty.invert;
            l.source.set_name(Some(ty.name.to_string()));
        }
        let model = prism_tools::ai_mask::model_param(model.as_ref());
        chosen = Some((
            id,
            choose_in_record(eng, rec, id, param_path!("model"), model),
        ));
    };
    match join {
        Some(combine) => add_layer_with(s, &tool, combine, init),
        None => {
            if let Some((mask, id)) = create_mask_with(s, &tool, init) {
                select_mask(s, Some(mask));
                if let Some(def) = s
                    .engine
                    .cloned()
                    .and_then(|e| e.registry().tool(&tool).cloned())
                {
                    layer_added(s, id, &def);
                }
            }
        }
    }
    if let Some((id, chosen)) = chosen {
        report_refusal_of(s, id, chosen, Progress::Completed);
    }
}

fn pick_ai(s: &mut State, ty: LayerType) {
    let Some(picker) = s.masks.view.as_mut().and_then(View::take_picker) else {
        return;
    };
    close_panels_of_mode(s);
    let join = (picker == Picker::Join).then_some(Combine::Add);
    let model = crate::ai_masks::default_model(s);
    add_ai_layer(s, ty, join, model);
}

pub(crate) fn cancel_first_layer_dialog(s: &mut State) -> bool {
    s.masks
        .view
        .as_mut()
        .and_then(View::take_first_layer_confirm)
        .is_some()
}

fn confirm_first_layer(s: &mut State) {
    let Some(c) = s
        .masks
        .view
        .as_mut()
        .and_then(View::take_first_layer_confirm)
    else {
        return;
    };
    if c.dont_show {
        s.app_data.set_hide_first_layer_warning();
    }
    apply_change(s, c.change);
}

pub(crate) fn back(s: &mut State) -> bool {
    if !s.masks.open() {
        return false;
    }
    if back_to_mask(s) {
        return true;
    }
    if crate::panel_view(s) != PanelView::Hidden {
        s.fold_the_open_tool_and_close_the_panels();
        return true;
    }
    leave(s)
}

fn back_to_mask(s: &mut State) -> bool {
    let Some(v) = &s.masks.view else { return false };
    if v.selected == Selected::Mask && v.panel == Panel::Feather && v.mask.is_some() {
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

fn switch(s: &mut State) {
    value_entry::close(s);
    s.end_original_hold();
    eyedropper::disarm(s);
    eyedropper::drop_answers(s);
    s.close_panels();
    s.end_drags();
}

pub(crate) fn restored(s: &mut State) {
    let Some(v) = &mut s.masks.view else { return };
    v.stroke = None;
    v.handle = None;
    v.place = None;
    let (mask, open) = (v.mask, s.masks.open_layer());
    let Some(rec) = s.session.doc.rec() else {
        return;
    };
    if mask.is_none_or(|m| rec.find_mask_stack(m).is_none()) {
        let next = top_masks(rec).last().map(|m| m.id());
        select_mask(s, next);
    } else if open.is_some_and(|id| layer(rec, id).is_none()) {
        select_mask(s, mask);
    }
    let feather = current(s).and_then(feather_of).is_some();
    if let Some(v) = &mut s.masks.view
        && !feather
    {
        v.leave_feather();
    }
    s.masks.cancel_answers();
}

pub(crate) fn gesture_live(s: &State) -> bool {
    let view = s.masks.view.as_ref();
    view.is_some_and(|v| v.stroke.is_some() || v.handle.is_some())
}

pub(crate) fn cancel_gesture(s: &mut State) {
    cancel_stroke(s);
    cancel_handle(s);
}

pub(crate) fn panel_view(s: &State, editors: PanelView) -> PanelView {
    let Some(v) = s.masks.view.as_ref() else {
        return editors;
    };
    match v.selected {
        Selected::Layer(id) if s.find_instance(id).is_some() => PanelView::Layer(id),
        Selected::Layer(_) => PanelView::Hidden,
        Selected::Mask => {
            let Some(m) = current(s) else {
                return PanelView::Hidden;
            };
            if s.open_tool_id().is_some() {
                return editors;
            }
            match (v.panel, feather_of(m)) {
                (Panel::Feather, Some(f)) => PanelView::MaskFeather(f.id()),
                (Panel::None, _) => editors,
                (Panel::Layers | Panel::Feather, _) => PanelView::MaskLayers(m.id()),
            }
        }
    }
}

pub(crate) fn open_layer(s: &mut State, id: InstanceId) {
    select_layer(s, id);
}

fn adjusting(s: &State) -> bool {
    s.masks.adjusted().is_some() && s.session.doc.history().in_gesture() && !feather_open(s)
}

impl View {
    fn picker(&self) -> Option<Picker> {
        match self.modal {
            Modal::Picker(p) => Some(p),
            _ => None,
        }
    }

    fn menu(&self) -> Option<InstanceId> {
        match self.modal {
            Modal::Menu(id) => Some(id),
            _ => None,
        }
    }

    fn first_layer_confirm(&self) -> Option<&Confirm> {
        match &self.modal {
            Modal::FirstLayerConfirm(c) => Some(c),
            _ => None,
        }
    }

    fn take_picker(&mut self) -> Option<Picker> {
        let picker = self.picker()?;
        self.modal = Modal::None;
        Some(picker)
    }

    fn close_picker(&mut self) {
        self.take_picker();
    }

    fn take_first_layer_confirm(&mut self) -> Option<Confirm> {
        match std::mem::replace(&mut self.modal, Modal::None) {
            Modal::FirstLayerConfirm(c) => Some(c),
            other => {
                self.modal = other;
                None
            }
        }
    }

    fn leave_feather(&mut self) {
        if self.panel == Panel::Feather {
            self.panel = Panel::Layers;
        }
    }

    fn overlay_pinned(&self) -> bool {
        match self.selected {
            Selected::Mask => self.overlay,
            Selected::Layer(_) => self.layer_overlay,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub(crate) struct Choices {
    open: bool,
    mask: Option<InstanceId>,
    layer: Option<InstanceId>,
    overlay: bool,
}

impl Choices {
    pub(crate) fn of(s: &State) -> Self {
        Self {
            open: s.masks.open(),
            mask: s.masks.open_mask(),
            layer: s.masks.open_layer(),
            overlay: overlay_pinned(s),
        }
    }
}

pub(crate) fn overlay_pinned(s: &State) -> bool {
    s.masks.view.as_ref().is_some_and(View::overlay_pinned)
}

pub(crate) fn toggle_overlay(s: &mut State) {
    if let Some(v) = &mut s.masks.view {
        match v.selected {
            Selected::Mask => v.overlay = !v.overlay,
            Selected::Layer(_) => v.layer_overlay = !v.layer_overlay,
        }
    }
}

fn overlay_mask(s: &State) -> Option<InstanceId> {
    let v = s.masks.view.as_ref()?;
    let on = v.overlay_pinned() || v.flash != Flash::Off;
    let id = v.mask.filter(|_| on)?;
    s.session.doc.rec()?.find_mask_stack(id).map(|m| m.id())
}

fn overlay_on(s: &State) -> bool {
    overlay_mask(s).is_some() && !adjusting(s) && !s.session.original.holding()
}

fn selection(s: &State) -> Option<(Mask, bool)> {
    current(s).map(|m| (m.mask.clone(), m.enabled))
}

fn flash(s: &mut State, tx: &mut Tx) -> bool {
    let (rev, gesture, clock) = (
        s.session.doc.drawn_version(),
        s.session.doc.history().in_gesture(),
        s.clock,
    );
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

fn wanted_overlay(s: &State) -> Option<OverlayKey> {
    if !overlay_on(s) || s.open_in_flight() || !s.has_preview {
        return None;
    }
    let mask = overlay_mask(s)?;
    Some(OverlayKey {
        epoch: s.masks.epoch.load(Ordering::SeqCst),
        mask,
        content: content_of(s, mask)?,
        overlay_drawn: s.session.doc.overlay_drawn_version(),
        long_edge: if s.session.doc.history().in_gesture() {
            s.drag_long_edge() as u32
        } else {
            s.fit_room()
                .develop_long_edge_of(s.session.shown.base_frame_px) as u32
        },
    })
}

pub(crate) fn overlay_of(mask: InstanceId) -> MaskOverlay {
    MaskOverlay {
        mask,
        color: OVERLAY_RGB,
        opacity: OVERLAY_ALPHA,
    }
}

fn render_overlay(
    eng: &Engine,
    rec: &EditRecord,
    overlay: MaskOverlay,
    MaskRequest { req, frame }: MaskRequest,
    dragged: Option<InstanceId>,
    stale: Cancel,
) -> Result<GpuImage, String> {
    let (tex, _) = eng
        .render(
            rec,
            &preview_with(req, dragged, stale, Priority::Visible),
            overlay,
        )
        .map_err(render_failure)?;
    Ok(GpuImage::of_a_whole_frame(
        eng.gpu(),
        tex,
        None,
        frame.at_scale(req.scale.get()),
    ))
}

struct MaskRequest {
    req: RenderRequest,
    frame: ImageSize,
}

enum DevelopAt {
    TheFit(FitRoom),
    ItsOwnScale,
}

fn mask_request(
    eng: &Engine,
    rec: &EditRecord,
    long_edge: f32,
    develop: DevelopAt,
    binned: bool,
) -> Result<MaskRequest, String> {
    let frame = eng
        .render_size(Caller::Plan, rec, RenderRequest::full(RenderScale::SOURCE))
        .map_err(|e| e.to_string())?;
    let scale = RenderScale::fitting(long_edge, frame);
    let req = RenderRequest::full(scale).develop_at(match develop {
        DevelopAt::TheFit(fit) => fit.develop_scale_of(frame),
        DevelopAt::ItsOwnScale => scale,
    });
    Ok(MaskRequest {
        req: if binned { req.binned() } else { req },
        frame: ImageSize::new(frame.w, frame.h),
    })
}

fn coverage_centroid(
    eng: &Engine,
    rec: &EditRecord,
    mask: InstanceId,
    binned: bool,
    stale: Cancel,
    _: &crate::readback::OffTheUiThread,
) -> Result<Option<UvPt>, String> {
    first_covered_centroid(PIN_CENTROID_LONG_EDGES_PX, |long_edge| {
        let MaskRequest { req, .. } =
            mask_request(eng, rec, long_edge, DevelopAt::ItsOwnScale, binned)?;
        let ((size, coverage), _) = eng
            .render(rec, &Render::preview(req, stale), Coverage(mask))
            .map_err(render_failure)?;
        Ok((size.w, coverage))
    })
}

fn first_covered_centroid(
    long_edges: impl IntoIterator<Item = f32>,
    mut read: impl FnMut(f32) -> Result<(u32, Vec<f32>), String>,
) -> Result<Option<UvPt>, String> {
    for long_edge in long_edges {
        let (w, coverage) = read(long_edge)?;
        if let Some(at) = centroid(w, &coverage) {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

fn content_of(s: &State, mask: InstanceId) -> Option<u64> {
    if let Some((rev, id, c)) = s.masks.content.get()
        && rev == s.session.doc.drawn_version()
        && id == mask
    {
        return Some(c);
    }
    let (eng, rec) = (s.engine.get()?, s.session.doc.rec()?);
    let c = mask_content(eng, rec, rec.find_mask_stack(mask)?);
    s.masks
        .content
        .set(Some((s.session.doc.drawn_version(), mask, c)));
    Some(c)
}

fn overlay_up(s: &State) -> bool {
    (s.masks.view.as_ref())
        .is_some_and(|v| v.overlay_pinned() || matches!(v.flash, Flash::Until(_)))
}

fn request_overlay(s: &mut State) {
    let Some(mut key) = wanted_overlay(s) else {
        return;
    };
    let Some(eng) = s.engine.cloned() else { return };
    let m = &s.masks;
    if !m.shown.is_some_and(|k| k.same(key))
        && !overlay_up(s)
        && !s.session.doc.history().in_gesture()
    {
        key.long_edge = key.long_edge.min(QUICK_LONG_EDGE as u32);
    }
    if m.overlay_req.is_pending() || m.shown == Some(key) || m.failed == Some(key) {
        return;
    }
    let Some(rec) = s.session.doc.snapshot() else {
        return;
    };
    let (epochs, life) = (s.masks.epoch.clone(), s.session.life());
    let binned = s.session.shown.uses_binned_stage;
    let fit = s.fit_room();
    let edit_rev = s.session.doc.drawn_version();
    let dragged = s.session.doc.live_edit();
    s.masks.requested = Some((key, edit_rev));
    s.masks.overlay_req.request(move || {
        guard(
            move || {
                let stale = || epochs.load(Ordering::SeqCst) != key.epoch || life.ended();
                let long_edge = key.long_edge as f32;
                let req = mask_request(&eng, &rec, long_edge, DevelopAt::TheFit(fit), binned)?;
                let overlay = overlay_of(key.mask);
                let img = render_overlay(&eng, &rec, overlay, req, dragged, &stale)?;
                Ok(OverlayOut { key, edit_rev, img })
            },
            |e| e,
        )
    });
}

fn apply_overlay(s: &mut State, out: OverlayOut) -> bool {
    let epoch = s.masks.epoch.load(Ordering::SeqCst);
    if out.key.epoch != epoch || Some(out.key.mask) != overlay_mask(s) {
        return false;
    }
    s.masks.overlay = out.img;
    s.masks.shown = Some(out.key);
    if s.masks.preview.is_some_and(|p| out.edit_rev > p.edit_rev) {
        s.masks.preview = None;
    }
    true
}

pub(crate) const PICK_PREVIEW_LONG_EDGE_PX: f32 = QUICK_LONG_EDGE;

pub(crate) fn preview_mask(s: &State, id: InstanceId) -> Option<InstanceId> {
    let (m, l) = layer(s.session.doc.rec()?, id)?;
    (l.source.enabled() && s.masks.open_mask() == Some(m.id())).then_some(m.id())
}

pub(crate) fn overlay_follows(s: &State) -> bool {
    overlay_on(s)
}

pub(crate) fn render_preview(
    eng: &Engine,
    rec: &EditRecord,
    mask: InstanceId,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
) -> Result<GpuImage, String> {
    render_at(
        eng,
        rec,
        overlay_of(mask),
        PICK_PREVIEW_LONG_EDGE_PX,
        fit,
        binned,
        stale,
    )
}

pub(crate) fn render_at(
    eng: &Engine,
    rec: &EditRecord,
    overlay: MaskOverlay,
    long_edge: f32,
    fit: FitRoom,
    binned: bool,
    stale: Cancel,
) -> Result<GpuImage, String> {
    let req = mask_request(eng, rec, long_edge, DevelopAt::TheFit(fit), binned)?;
    render_overlay(eng, rec, overlay, req, None, stale)
}

pub(crate) fn show_preview(s: &mut State, mask: InstanceId, img: GpuImage) {
    if s.masks.open_mask() != Some(mask) {
        return;
    }
    s.masks.preview_overlay = img;
    s.masks.preview = Some(PreviewShown {
        mask,
        edit_rev: s.session.doc.drawn_version(),
    });
}

pub(crate) fn preview_rev(s: &State) -> Option<DrawnVersion> {
    Some(s.masks.preview?.edit_rev)
}

pub(crate) fn clear_preview(s: &mut State) {
    s.masks.preview = None;
}

pub(crate) fn poll(s: &mut State, tx: &mut Tx) -> crate::needs::Needs {
    if s.masks.view.is_none() {
        return crate::needs::Needs::NOTHING;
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
                return crate::needs::Needs::REBUILD;
            }
            Err(e) => {
                if let (Some((_, rev)), Some(p)) = (requested, s.masks.preview)
                    && rev > p.edit_rev
                {
                    s.masks.preview = None;
                    changed = true;
                }
                let current = wanted_overlay(s).map(|k| k.epoch);
                if requested.is_some_and(|(k, _)| Some(k.epoch) == current) {
                    s.masks.failed = requested.map(|(k, _)| k);
                    s.toast_what_happened(format!("Mask overlay failed: {e}"), ToastKind::Error);
                    changed = true;
                }
            }
        }
    }
    changed |= poll_pins(s);
    flush_stroke(s);
    changed |= flash(s, tx);
    request_overlay(s);
    crate::needs::Needs::rebuild_if(changed)
}

enum PinSource<'a> {
    Handles(&'a Instance),
    Centroid,
}

fn pin_source<'a>(eng: &Engine, m: &'a MaskStack) -> Option<PinSource<'a>> {
    let first = m.mask.layers.iter().find(|l| l.source.enabled())?;
    let def = eng.registry().tool(first.source.tool())?;
    Some(if def.callbacks.defines(Hook::Drag) {
        PinSource::Handles(&first.source)
    } else {
        PinSource::Centroid
    })
}

fn uv_in_frame(p: Pt, frame: Rect) -> UvPt {
    if frame.width() <= 0.0 || frame.height() <= 0.0 {
        return UvPt::new(0.0, 0.0);
    }
    UvPt::new(
        (p.x - frame.min.x) / frame.width(),
        (p.y - frame.min.y) / frame.height(),
    )
}

fn frame_in_points(eng: &Engine, rec: &EditRecord) -> Option<Rect> {
    let long = eng.source_size(rec).ok()?.long_edge().max(1) as f32;
    let px = eng
        .render_size(
            Caller::Gesture,
            rec,
            RenderRequest::full(RenderScale::SOURCE),
        )
        .ok()?;
    Some(Rect::from_size(px.w as f32 / long, px.h as f32 / long))
}

fn handles_centre(eng: &Engine, rec: &EditRecord, inst: &Instance) -> Option<UvPt> {
    let frame_pt = frame_in_points(eng, rec)?;
    let handles = eng
        .handles(Caller::Gesture, rec, inst.id())
        .unwrap_or_default();
    let at = |id: &str| {
        handles
            .iter()
            .find(|h| h.id == id)
            .map(|h| uv_in_frame(h.at, frame_pt))
    };
    match (at("center"), at("start"), at("end")) {
        (Some(c), _, _) => Some(c),
        (None, Some(a), Some(b)) => Some(UvPt::new((a.u + b.u) * 0.5, (a.v + b.v) * 0.5)),
        _ => None,
    }
}

fn centroid(w: u32, coverage: &[f32]) -> Option<UvPt> {
    let h = coverage.len() as u32 / w.max(1);
    let (mut sum, mut x, mut y) = (0.0f64, 0.0f64, 0.0f64);
    for (i, c) in coverage.iter().enumerate() {
        let a = c.clamp(0.0, 1.0) as f64;
        if a > 0.0 {
            let (px_x, px_y) = ((i as u32 % w) as f64, (i as u32 / w) as f64);
            sum += a;
            x += a * (px_x + 0.5);
            y += a * (px_y + 0.5);
        }
    }
    (sum > 0.0).then(|| UvPt::new((x / sum / w as f64) as f32, (y / sum / h as f64) as f32))
}

fn reads_pixels(eng: &Engine, m: &MaskStack) -> bool {
    m.mask
        .layers
        .iter()
        .filter(|l| l.source.enabled())
        .any(|l| {
            eng.registry().tool(l.source.tool()).is_some_and(|d| {
                !d.callbacks.defines(Hook::Stroke) && !d.callbacks.defines(Hook::Drag)
            })
        })
}

fn pin_key(
    eng: &Engine,
    rec: &EditRecord,
    m: &MaskStack,
    session_id: crate::session::SessionId,
) -> PinKey {
    PinKey {
        mask: m.id(),
        content: mask_content(eng, rec, m),
        session_id,
    }
}

fn mask_content(eng: &Engine, rec: &EditRecord, m: &MaskStack) -> u64 {
    let is_geometry = |i: &Instance| {
        eng.registry()
            .tool(i.tool())
            .is_some_and(|d| d.is_geometry())
    };
    let geometry: Vec<&Instance> = (rec.stack().iter())
        .filter_map(|e| match e {
            StackEntry::Tool(i) if is_geometry(i) => Some(i),
            _ => None,
        })
        .collect();
    let pixels_before =
        reads_pixels(eng, m).then(|| crate::stack::entries_rendered_before(rec, m.id()));
    (
        &m.mask,
        mask_path(rec.stack(), m.id()),
        geometry,
        &rec.raw(),
        pixels_before,
    )
        .content_hash()
}

fn mask_path(entries: &[StackEntry], id: InstanceId) -> Vec<usize> {
    let found = walk_entries(entries, |n, slot| match n {
        Node::Mask(m) if m.id() == id => {
            let mut path: Vec<usize> = slot.levels().map(|l| l.index()).collect();
            path.reverse();
            ControlFlow::Break(path)
        }
        _ => ControlFlow::Continue(()),
    });
    found.unwrap_or_default()
}

pub(crate) fn top_masks(rec: &EditRecord) -> impl DoubleEndedIterator<Item = &MaskStack> {
    fn collect<'a>(entries: &'a [StackEntry], masks: &mut Vec<&'a MaskStack>) {
        for entry in entries {
            match entry {
                StackEntry::Masked(m) if m.preset().is_some() => collect(m.entries(), masks),
                StackEntry::Masked(m) => masks.push(m),
                StackEntry::Tool(_) => {}
            }
        }
    }
    let mut masks = Vec::new();
    collect(rec.stack(), &mut masks);
    masks.into_iter()
}

fn pin_keys(s: &mut State) -> &[PinKey] {
    let session_id = s.session.id();
    let of = Some((
        s.session.doc.drawn_version(),
        s.session.doc.overlay_drawn_version(),
        session_id,
    ));
    if s.masks.pin_keys_of != of {
        s.masks.pin_keys = match (s.engine.get(), s.session.doc.rec()) {
            (Some(eng), Some(rec)) => top_masks(rec)
                .map(|m| pin_key(eng, rec, m, session_id))
                .collect(),
            _ => Vec::new(),
        };
        s.masks.pin_keys_of = of;
    }
    &s.masks.pin_keys
}

fn pins_visible(s: &State) -> bool {
    s.masks.adjusted().is_some()
        && !s.session.stage.chrome_hidden
        && !s.session.original.holding()
        && !gesture_live(s)
}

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

fn poll_pins(s: &mut State) -> bool {
    let mut changed = false;
    if let Some(r) = s.masks.pin_req.take() {
        let asked = s.masks.pin_asked.take();
        changed |= land_pin(s, asked, r);
    }
    if !pins_visible(s) || s.session.doc.history().in_gesture() {
        return changed;
    }
    let mut keys = pin_keys(s).to_vec();
    let (Some(eng), Some(rec)) = (s.engine.cloned(), s.session.doc.rec()) else {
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
        let Some(m) = top_masks(rec).find(|m| m.id() == key.mask) else {
            continue;
        };
        match pin_source(&eng, m) {
            None => found.push(Pin { key, at: None }),
            Some(PinSource::Handles(inst)) => found.push(Pin {
                key,
                at: handles_centre(&eng, rec, inst),
            }),
            Some(PinSource::Centroid) if render.is_none() => render = Some(key),
            Some(PinSource::Centroid) => {}
        }
    }
    for pin in found {
        s.masks.pins.insert(pin.key.mask, pin);
        changed = true;
    }
    let idle = !s.session.jobs.rendered.is_pending()
        && s.session.shown.render_in_flight.is_none()
        && !s.masks.overlay_req.is_pending()
        && !s.masks.pin_req.is_pending();
    if let Some(key) = render
        && idle
    {
        request_pin(s, key, eng);
    }
    changed
}

fn request_pin(s: &mut State, key: PinKey, eng: Arc<Engine>) {
    let Some(rec) = s.session.doc.snapshot() else {
        return;
    };
    let life = s.session.life();
    let binned = s.session.shown.uses_binned_stage;
    s.masks.pin_asked = Some(key);
    s.masks.pin_req.request(move || {
        guard(
            move || {
                let superseded = || life.ended();
                Ok(Pin {
                    key,
                    at: coverage_centroid(
                        &eng,
                        &rec,
                        key.mask,
                        binned,
                        &superseded,
                        &crate::readback::OffTheUiThread::on_this_worker(),
                    )?,
                })
            },
            |e| e,
        )
    });
}

fn pin_at(s: &State, id: InstanceId) -> Option<UvPt> {
    s.masks.pins.get(&id)?.at
}

pub(crate) struct Mapping {
    rec: Arc<EditRecord>,
    id: InstanceId,
    frame_pt: Rect,
}

impl Mapping {
    pub(crate) fn new(eng: &Engine, rec: Arc<EditRecord>, id: InstanceId) -> Option<Self> {
        rec.find(id)?;
        let frame_pt = frame_in_points(eng, &rec)?;
        Some(Self { rec, id, frame_pt })
    }

    pub(crate) fn to_tool(&self, eng: &Engine, at: StagePt, img: StageRect) -> Option<Pt> {
        if img.size.is_empty() {
            return None;
        }
        let p = Pt::new(
            (at.x - img.origin.x) / img.size.width * self.frame_pt.width(),
            (at.y - img.origin.y) / img.size.height * self.frame_pt.height(),
        );
        let p = eng
            .screen_to_tool(Caller::Gesture, &self.rec, self.id, p)
            .ok()?;
        (p.x.is_finite() && p.y.is_finite()).then_some(p)
    }

    fn handles(&self, eng: &Engine, img: StageRect) -> Vec<(String, StagePt)> {
        let handles = eng
            .handles(Caller::Gesture, &self.rec, self.id)
            .unwrap_or_default();
        handles
            .into_iter()
            .map(|h| (h.id, widgets::image_to_local(h.at, self.frame_pt, img)))
            .collect()
    }

    fn handles_uv(&self, eng: &Engine) -> Vec<(String, UvPt)> {
        let handles = eng
            .handles(Caller::Gesture, &self.rec, self.id)
            .unwrap_or_default();
        handles
            .into_iter()
            .map(|h| (h.id, uv_in_frame(h.at, self.frame_pt)))
            .collect()
    }
}

fn layer_mapping(s: &State) -> Option<Mapping> {
    let (_, l, _) = current_layer(s)?;
    Mapping::new(s.engine.get()?, s.session.doc.snapshot()?, l.source.id())
}

fn edit_layer_live(s: &mut State, layer: InstanceId, f: impl FnOnce(&mut RecordEdit<'_>)) {
    if !overlay_on(s) {
        s.apply_to_instance(layer, Progress::GestureStep, f);
        return;
    }
    s.apply_a_step_the_mask_overlay_draws_without_rendering_the_photo(layer, f);
}

fn brush_radius_pt(
    params: &Params,
    zoom: &crate::ZoomView,
    stage: StageSize,
    aspect: crate::geometry::Aspect,
) -> f32 {
    let fit = zoom.fit_rect(stage, aspect);
    params.at_as::<f32>(param_path!("size")).unwrap_or(0.0) * fit.size.width.max(fit.size.height)
}

fn tool_length(
    map: &Mapping,
    eng: &Engine,
    at: StagePt,
    radius: f32,
    img: StageRect,
) -> Option<f32> {
    let p = map.to_tool(eng, at, img)?;
    let x = map.to_tool(eng, StagePt::new(at.x + radius, at.y), img)?;
    let y = map.to_tool(eng, StagePt::new(at.x, at.y + radius), img)?;
    Some((p.dist(x) * p.dist(y)).sqrt()).filter(|length| length.is_finite())
}

fn paint(s: &mut State, d: &mut Drag, aspect: crate::geometry::Aspect, tx: &mut Tx) {
    let stage = StageSize::of_dragged(d);
    let at = StagePt::at_drag(d);
    let radius = current_layer(s)
        .map(|(_, l, _)| brush_radius_pt(l.source.params(), &s.zoom(), stage, aspect))
        .unwrap_or(0.0);
    s.masks.cursor.set([at.x - radius, at.y - radius]);
    match d.phase {
        Phase::Down => {
            s.end_photo_gesture(
                crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
            );
            begin_stroke(s, at, stage, aspect, tx.clock().max(s.clock));
        }
        Phase::Move => {
            if d.dx.hypot(d.dy) >= STROKE_SHOW_SLOP_PT
                && let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut())
            {
                st.moved = true;
            }
            stroke_point(s, prism_core::tool::Phase::Move, at, stage, aspect);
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

fn begin_stroke(
    s: &mut State,
    at: StagePt,
    stage: StageSize,
    aspect: crate::geometry::Aspect,
    now: f64,
) {
    end_stroke(s);
    let Some(eng) = s.engine.cloned() else { return };
    let Some(map) = layer_mapping(s) else { return };
    let Some((_, l, def)) = current_layer(s) else {
        return;
    };
    if !def.callbacks.defines(Hook::Stroke) {
        return;
    }
    let Some(def) = eng.registry().tool_arc(&def.id) else {
        return;
    };
    if !l.source.enabled() {
        s.toast_what_happened("This layer is turned off", ToastKind::Info);
        return;
    }
    let Ok(ctx) = eng.tool_ctx(Caller::Gesture, &map.rec, map.id) else {
        return;
    };
    let img = s.zoom().image_rect(stage, aspect);
    let mut scratch = l.source.params().clone();
    let start = l.source.held_params();
    let base = strokes_of(&scratch).len();
    if let Some(key) = strokes_key(&scratch).map(str::to_string) {
        let cleared = StrokeEdit::ReplaceAfter { keep: 0, with: &[] };
        def.params
            .edit_strokes(&mut scratch, &key, cleared)
            .expect("the key holds this tool's strokes");
    }
    let radius = brush_radius_pt(l.source.params(), &s.zoom(), stage, aspect);
    if let Some(ParamKind::Float { min, max, .. }) =
        def.params.iter().find(|p| p.key == "size").map(|p| &p.kind)
        && let Some(r) = tool_length(&map, &eng, at, radius, img)
    {
        def.params
            .write_computed_value(
                &mut scratch,
                param_path!("size"),
                ParamValue::Float(r.clamp(*min, *max)),
            )
            .expect("a size within the brush's range is one it takes");
    }
    let layer = map.id;
    if let Some(v) = &mut s.masks.view {
        v.stroke = Some(LiveStroke {
            layer,
            map,
            def,
            ctx,
            scratch,
            start,
            strokes_before: base,
            began: now,
            moved: false,
            dirty: false,
            last_stage_pt: at,
        });
    }
    stroke_point(s, prism_core::tool::Phase::Begin, at, stage, aspect);
}

fn stroke_point(
    s: &mut State,
    phase: prism_core::tool::Phase,
    at: StagePt,
    stage: StageSize,
    aspect: crate::geometry::Aspect,
) {
    let img = s.zoom().image_rect(stage, aspect);
    let Some(eng) = s.engine.cloned() else { return };
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut()) else {
        return;
    };
    let gap = (at - st.last_stage_pt).length();
    if phase == prism_core::tool::Phase::Move && gap < STROKE_POINT_GAP_PT {
        return;
    }
    st.last_stage_pt = at;
    let Some(at) = st.map.to_tool(&eng, at, img) else {
        return;
    };
    let ev = StrokeEvent {
        phase,
        at,
        pressure: FULL_PRESSURE,
    };
    let def = st.def.clone();
    let stroked = def
        .callbacks
        .stroke(Caller::Gesture, &mut st.scratch, &st.ctx, ev);
    st.dirty = true;
    if s.hook_value(&def, stroked).is_none()
        && let Some(v) = &mut s.masks.view
    {
        v.stroke = None;
    }
}

fn strokes_of(params: &Params) -> &[prism_core::shared::Shared<Stroke>] {
    params
        .values()
        .find_map(|v| match v {
            ParamValue::Strokes(strokes) => Some(&strokes[..]),
            _ => None,
        })
        .unwrap_or_default()
}

fn strokes_key(params: &Params) -> Option<&str> {
    params
        .iter()
        .find(|(_, v)| matches!(v, ParamValue::Strokes(_)))
        .map(|(k, _)| k)
}

fn write_strokes(
    eng: &Engine,
    rec: &mut RecordEdit<'_>,
    layer: InstanceId,
    base: usize,
    live: &[prism_core::shared::Shared<Stroke>],
) -> Result<(), ChoiceRefused> {
    let inst = rec
        .find_mut(layer)
        .ok_or(ChoiceRefused::UnknownInstance(layer))?;
    let def = eng
        .registry()
        .tool(inst.tool())
        .ok_or_else(|| ChoiceRefused::UnknownTool(inst.tool().clone()))?;
    let Some(key) = strokes_key(inst.params()).map(str::to_string) else {
        return Ok(());
    };
    let edit = StrokeEdit::ReplaceAfter {
        keep: base,
        with: live,
    };
    Ok(inst.change_params(def, |params| def.params.edit_strokes(params, &key, edit))?)
}

fn flush_stroke(s: &mut State) {
    let busy = if overlay_on(s) {
        s.masks.overlay_req.is_pending()
    } else {
        s.session.jobs.rendered.is_pending() || s.tile_worker.is_busy()
    };
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.as_mut()) else {
        return;
    };
    if busy || !st.dirty || !st.moved {
        return;
    }
    st.dirty = false;
    let (layer, base) = (st.layer, st.strokes_before);
    let live = strokes_of(&st.scratch).to_vec();
    let Some(eng) = s.engine.cloned() else { return };
    let mut written = Ok(());
    edit_layer_live(s, layer, |rec| {
        written = write_strokes(&eng, rec, layer, base, &live)
    });
    if let Err(refused) = written {
        abandon_stroke(s, refused);
    }
}

fn abandon_stroke(s: &mut State, refused: ChoiceRefused) {
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.take()) else {
        return;
    };
    let mut put_back = Ok(());
    s.apply(Change::COMPLETED, |rec| {
        put_back = put_back_stroke_start(rec, st.layer, st.start)
    });
    report_refusal_of(s, st.layer, Err(refused), Progress::Completed);
    report_refusal_of(s, st.layer, put_back, Progress::Completed);
}

fn put_back_stroke_start(
    rec: &mut RecordEdit<'_>,
    layer: InstanceId,
    start: HeldParams,
) -> Result<(), ChoiceRefused> {
    let inst = rec
        .find_mut(layer)
        .ok_or(ChoiceRefused::UnknownInstance(layer))?;
    inst.put_back(start).map_err(ChoiceRefused::PutBack)
}

fn end_stroke(s: &mut State) {
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.take()) else {
        return;
    };
    let live = strokes_of(&st.scratch).to_vec();
    let Some(eng) = s.engine.cloned() else { return };
    let (mut written, mut put_back) = (Ok(()), Ok(()));
    s.apply(Change::COMPLETED, |rec| {
        written = write_strokes(&eng, rec, st.layer, st.strokes_before, &live);
        if written.is_err() {
            put_back = put_back_stroke_start(rec, st.layer, st.start);
        }
    });
    report_refusal_of(s, st.layer, written, Progress::Completed);
    report_refusal_of(s, st.layer, put_back, Progress::Completed);
}

fn cancel_stroke(s: &mut State) {
    let Some(st) = s.masks.view.as_mut().and_then(|v| v.stroke.take()) else {
        return;
    };
    if st.moved
        && let Some(eng) = s.engine.cloned()
    {
        let mut written = Ok(());
        s.apply(Change::COMPLETED, |rec| {
            written = write_strokes(&eng, rec, st.layer, st.strokes_before, &[])
        });
        report_refusal_of(s, st.layer, written, Progress::Completed);
    }
}

fn hit_handle(handles: &[(String, StagePt)], at: StagePt) -> Option<usize> {
    let dist = |a: StagePt, b: StagePt| (a - b).length();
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
                && dist(handles[hit].1, handles[c].1) < widgets::PHOTO_HANDLE_R * 2.0 =>
        {
            Some(c)
        }
        _ => Some(hit),
    }
}

fn drag_handles(s: &mut State, d: &mut Drag, aspect: crate::geometry::Aspect, tx: &mut Tx) {
    match d.phase {
        Phase::Down => {
            if !begin_handle(s, d, aspect) {
                d.data = -1.0;
                crate::handle_photo_drag(s, d, aspect, tx);
                return;
            }
            d.data = 1.0;
            s.end_photo_gesture(
                crate::photo_gesture::PhotoGestureEnd::ItsDoubleTapAndTheViewsAnimation,
            );
            s.cancel_original_speculation();
        }
        _ if d.data < 0.0 => crate::handle_photo_drag(s, d, aspect, tx),
        Phase::Move => {
            tx.instant();
            move_handle(s, StagePt::travel_of_drag(d), Progress::GestureStep);
        }
        Phase::Up => {
            if d.cancelled() {
                cancel_handle(s);
                return;
            }
            move_handle(s, StagePt::travel_of_drag(d), Progress::Completed);
            if let Some(v) = &mut s.masks.view
                && v.handle.take().is_some_and(|h| h.moved)
            {
                v.place = None;
            }
        }
    }
}

fn begin_handle(s: &mut State, d: &Drag, aspect: crate::geometry::Aspect) -> bool {
    let Some(eng) = s.engine.cloned() else {
        return false;
    };
    if current_layer(s).is_none_or(|(_, l, _)| !l.source.enabled()) {
        return false;
    }
    let Some(map) = layer_mapping(s) else {
        return false;
    };
    let img = s
        .zoom()
        .image_rect(crate::geometry::StageSize::of_dragged(d), aspect);
    let handles = map.handles(&eng, img);
    let hit = hit_handle(&handles, StagePt::at_drag(d));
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
    let (true, Some(def), Ok(ctx)) = (
        def.callbacks.defines(Hook::Drag),
        eng.registry().tool_arc(&def.id),
        eng.tool_ctx(Caller::Gesture, &map.rec, map.id),
    ) else {
        return false;
    };
    let start = l.source.held_params();
    let (id, at) = match hit.map(|i| handles[i].clone()) {
        Some((id, at)) => (Some(id), at),
        None => (None, StagePt::at_drag(d)),
    };
    let layer = map.id;
    if let Some(v) = &mut s.masks.view {
        v.handle = Some(HandleDrag {
            layer,
            id,
            map,
            def,
            ctx,
            start,
            press_screen_pt: at,
            img,
            moved: false,
        });
    }
    true
}

fn dragged_params(
    h: &HandleDrag,
    eng: &Engine,
    by: StagePt,
) -> Option<Result<Params, HookFailure>> {
    let to = h.map.to_tool(eng, h.press_screen_pt + by, h.img)?;
    let drag = |p: &mut Params, id: &str, at: Pt| {
        h.def
            .drag(Caller::Gesture, p, &h.ctx, id, at)
            .defined()
            .map(drop)
    };
    let mut p = h.start.params().clone();
    if let Some(id) = &h.id {
        return Some(drag(&mut p, id, to).map(|()| p));
    }
    let from = h.map.to_tool(eng, h.press_screen_pt, h.img)?;
    let r = from.dist(to);
    for (id, at) in [
        ("start", from),
        ("end", to),
        ("center", from),
        ("width", Pt::new(from.x + r, from.y)),
        ("height", Pt::new(from.x, from.y + r)),
    ] {
        if let Err(failure) = drag(&mut p, id, at) {
            return Some(Err(failure));
        }
    }
    Some(Ok(p))
}

fn move_handle(s: &mut State, by: StagePt, progress: Progress) {
    let Some(eng) = s.engine.cloned() else { return };
    let Some(h) = s.masks.view.as_mut().and_then(|v| v.handle.as_mut()) else {
        return;
    };
    let slop = if h.id.is_some() {
        2.0
    } else {
        RUNE_TOUCH_SLOP_PT
    };
    if !h.moved && by.x.hypot(by.y) < slop {
        return;
    }
    h.moved = true;
    let Some(dragged) = dragged_params(h, &eng, by) else {
        if progress == Progress::Completed {
            s.apply(Change::recorded(progress), |_| {});
        }
        return;
    };
    let def = h.def.clone();
    let params = match dragged {
        Ok(params) => params,
        Err(failure) => {
            s.hook_failures.borrow_mut().note(&def, &failure);
            return cancel_handle(s);
        }
    };
    let layer = h.layer;
    let mut chosen = Ok(());
    let write = |rec: &mut RecordEdit<'_>| {
        for (key, value) in params.iter() {
            let path = ParamPath::key(key);
            if chosen.is_ok() && rec.find(layer).and_then(|i| i.params().at(&path)) != Some(value) {
                chosen = choose_in_record(&eng, rec, layer, &path, value.clone());
            }
        }
    };
    if progress == Progress::GestureStep {
        edit_layer_live(s, layer, write);
    } else {
        s.apply(Change::recorded(progress), write);
    }
    report_refusal_of(s, layer, chosen, progress);
}

fn cancel_handle(s: &mut State) {
    let Some(h) = s.masks.view.as_mut().and_then(|v| v.handle.take()) else {
        return;
    };
    if h.moved {
        let mut put_back = Ok(());
        s.apply(Change::COMPLETED, |rec| {
            if let Some(i) = rec.find_mut(h.layer) {
                put_back = i.put_back(h.start).map_err(ChoiceRefused::PutBack);
            }
        });
        report_refusal_of(s, h.layer, put_back, Progress::Completed);
    }
}

pub(crate) fn finish_gesture_where_it_is(s: &mut State) {
    end_stroke(s);
    if let Some(v) = &mut s.masks.view {
        v.handle = None;
    }
}

fn gradient_shape(handles: &[(String, StagePt)], reach: f32) -> Shape {
    let at = |id: &str| {
        handles
            .iter()
            .find(|(h, _)| h == id)
            .map(|(_, p)| p.to_array())
    };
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

pub(crate) fn scene(s: &mut State, mode: &str) {
    enter(s, None);
    if mode == "empty" {
        return;
    }
    let set = |s: &mut State, key: &str, v: ParamValue| {
        if let Some(id) = s.masks.open_layer() {
            let path = ParamPath::key(key);
            crate::set_param_value(s, id, &path, v, Progress::Completed);
        }
    };
    let tool = |name: &str| ToolId::new(&format!("bitmvk.mask.{name}"));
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
        .map(|l| l.source.id())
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
        set(s, "strokes", ParamValue::from(vec![stroke]));
    }
    eyedropper::disarm(s);
    match mode {
        "layers" => select_mask(s, Some(mask)),
        "menu" => {
            select_mask(s, Some(mask));
            open_menu(s, mask);
        }
        "list" => {
            if let Some((second, _)) = create_mask(s, &tool("linear")) {
                select_mask(s, Some(second));
            }
        }
        "adjust" => {
            select_mask(s, Some(mask));
            crate::add_tool(s, &ToolId::new("bitmvk.tone"));
        }
        _ => {}
    }
    if let Some(v) = &mut s.masks.view {
        v.overlay = true;
    }
}

#[cfg(test)]
pub(crate) mod tests;

pub(crate) mod keys {
    use prism_core::edit::{Combine, InstanceId};

    pub(crate) const BRUSH_CIRCLE: &str = "brush-circle";
    pub(crate) const FIRST_LAYER_DIALOG: &str = "first-layer-dialog";
    pub(crate) const FIRST_LAYER_DONT_SHOW: &str = "first-layer-dont-show";
    pub(crate) const FIRST_LAYER_MESSAGE: &str = "first-layer-message";
    pub(crate) const MASK_ADD_LAYER: &str = "mask-add-layer";
    pub(crate) const MASK_FEATHER_HEADER: &str = "mask-feather-header";
    pub(crate) const MASK_FEATHER_SWITCH: &str = "mask-feather-switch";
    pub(crate) const MASK_HEADER: &str = "mask-header";
    pub(crate) const MASK_LAYERS: &str = "mask-layers";
    pub(crate) const MASK_LAYERS_HEADER: &str = "mask-layers-header";
    pub(crate) const MASK_MENU: &str = "mask-menu";
    pub(crate) const MASK_NEW: &str = "mask-new";
    pub(crate) const MASK_OVERLAY: &str = "mask-overlay";
    pub(crate) const MASK_PICKER: &str = "mask-picker";
    pub(crate) const MASK_PICKER_TITLE: &str = "mask-picker-title";
    pub(crate) const MASK_RAIL: &str = "mask-rail";
    pub(crate) const MASK_RAIL_HOST: &str = "mask-rail-host";
    pub(crate) const MASK_TITLE: &str = "mask-title";

    pub(crate) fn mask_type(kind: &impl std::fmt::Display) -> String {
        format!("mask-type-{kind}")
    }

    pub(crate) fn combine(id: InstanceId, combine: Combine) -> String {
        format!(
            "combine-{}-{}",
            id.number(),
            super::panels::combine_name(combine)
        )
    }

    pub(crate) fn mask_thumb(id: InstanceId) -> String {
        format!("mask-thumb-{}", id.number())
    }

    pub(crate) fn mask_thumb_icon(id: InstanceId) -> String {
        format!("mask-thumb-icon-{}", id.number())
    }

    pub(crate) fn mask_layer_open(id: InstanceId) -> String {
        format!("mask-layer-open-{}", id.number())
    }

    pub(crate) fn mask_layer_edit(id: InstanceId) -> String {
        format!("mask-layer-edit-{}", id.number())
    }

    pub(crate) fn mask_current_name(id: InstanceId) -> String {
        format!("mask-current-name-{}", id.number())
    }

    pub(crate) fn mask_layer_delete(id: InstanceId) -> String {
        format!("mask-layer-delete-{}", id.number())
    }

    pub(crate) fn panel_layer(id: InstanceId) -> String {
        format!("panel-layer-{}", id.number())
    }

    pub(crate) fn mask_pin(id: InstanceId) -> String {
        format!("mask-pin-{}", id.number())
    }

    pub(crate) fn layer_invert(id: InstanceId) -> String {
        format!("layer-invert-{}", id.number())
    }
}
