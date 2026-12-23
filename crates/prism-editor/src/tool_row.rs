use crate::{ButtonFeel, IntoButton};
use crate::{IconId, UiIcon};
use crate::{
    PANEL_HEADER_H, PanelParts, PanelView, Place, STACK_ROW_GAP, State, TOOL_CELL_H, TOOL_CELL_W,
    TOOL_ICON, TOOL_ROW_H, addable, panel_button, panel_view, place, pulls_up, stack_cell,
    tap_masks, tap_raw, tap_tool, tool_cell, tools_reached_from,
};
use prism_core::Engine;
use prism_core::edit::EditRecord;
use prism_core::tool::{Category, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{
    Anim, Beat, Color, Curve as MotionCurve, Drag, Easing, El, Phase, Sequence, Shadow, TextStyle,
    Tx, col, el, row, text,
};
use std::time::Duration;

const CELL_PITCH: f32 = TOOL_CELL_W + CELL_GAP;
const CELL_GAP: f32 = 2.0;
const ROW_PAD: f32 = 4.0;
const LIFT_AFTER: Duration = Duration::from_millis(350);
const LIFT_SLOP_PT: f32 = 8.0;
const EDGE_ZONE: f32 = TOOL_CELL_W * 0.75;
const EDGE_SCROLL_STEP_PT: f32 = 6.0;
const EDGE_TICK: Duration = Duration::from_millis(16);
const LIFT_SCALE: f32 = 1.06;

const WIGGLE: &[Beat] = &[
    Beat::new(0.0).rotate(-0.035),
    Beat::new(0.13).rotate(0.035),
    Beat::new(0.26).rotate(-0.035),
];
const WIGGLE_MIRRORED: &[Beat] = &[
    Beat::new(0.0).rotate(0.035),
    Beat::new(0.13).rotate(-0.035),
    Beat::new(0.26).rotate(0.035),
];

pub(crate) const DEFAULT_PINS: [&str; 20] = [
    PRESETS_CELL,
    "bitmvk.geometry",
    "bitmvk.white_balance",
    "bitmvk.tone",
    "bitmvk.presence",
    "bitmvk.tone_curve",
    "bitmvk.hsl",
    "bitmvk.color_grading",
    "bitmvk.color_harmony",
    "bitmvk.channel_mixer",
    "bitmvk.monochrome",
    "bitmvk.lut",
    MASKS_CELL,
    "bitmvk.sharpen",
    "bitmvk.noise_reduction",
    "bitmvk.grain",
    "bitmvk.vignette",
    "bitmvk.blur",
    "bitmvk.lens_blur",
    "bitmvk.gradient_map",
];
pub(crate) const PRESETS_CELL: &str = "presets";
pub(crate) const MASKS_CELL: &str = "masks";

pub(crate) const CATEGORIES: [Category; 7] = [
    Category::Light,
    Category::Color,
    Category::Effects,
    Category::Detail,
    Category::Optics,
    Category::Geometry,
    Category::Masking,
];

pub(crate) fn category_label(c: Category) -> &'static str {
    match c {
        Category::Light => "Light",
        Category::Color => "Color",
        Category::Effects => "Effects",
        Category::Detail => "Detail",
        Category::Optics => "Optics",
        Category::Geometry => "Geometry",
        Category::Masking => "Masking",
    }
}

fn default_rank(id: &str) -> usize {
    DEFAULT_PINS
        .iter()
        .position(|t| *t == id)
        .unwrap_or(DEFAULT_PINS.len())
}

pub(crate) fn tool_order(eng: &Engine) -> Vec<&ToolDef> {
    let mut defs: Vec<&ToolDef> = eng.registry().tools().filter(|d| addable(d)).collect();
    defs.sort_by(|a, b| {
        let order = |d: &ToolDef| (default_rank(&d.id.0), d.placement);
        order(a).cmp(&order(b)).then_with(|| a.name.cmp(&b.name))
    });
    defs
}

pub(crate) fn tool_label(def: &ToolDef) -> &str {
    match def.id.0.as_str() {
        "bitmvk.white_balance" => "Balance",
        "bitmvk.tone_curve" => "Curves",
        "bitmvk.color_grading" => "Grading",
        "bitmvk.color_harmony" => "Harmony",
        "bitmvk.channel_mixer" => "Mixer",
        "bitmvk.monochrome" => "B&W",
        "bitmvk.noise_reduction" => "Denoise",
        "bitmvk.gradient_map" => "Gradient",
        "bitmvk.mask.linear" => "Linear",
        "bitmvk.mask.radial" => "Radial",
        "bitmvk.mask.color" => "Color",
        "bitmvk.mask.luminance" => "Luma",
        _ => &def.name,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Cell<'a> {
    Presets,
    Masks,
    Tool(&'a ToolDef),
}

impl Cell<'_> {
    pub(crate) fn id(&self) -> &str {
        match self {
            Cell::Presets => PRESETS_CELL,
            Cell::Masks => MASKS_CELL,
            Cell::Tool(def) => &def.id.0,
        }
    }

    pub(crate) fn category(&self) -> Option<Category> {
        match self {
            Cell::Presets => None,
            Cell::Masks => Some(Category::Masking),
            Cell::Tool(def) => def.category,
        }
    }

    pub(crate) fn look(&self) -> (IconId<'_>, &str, &str) {
        match self {
            Cell::Presets => (IconId::Ui(UiIcon::Preset), "Presets", "Presets"),
            Cell::Masks => (IconId::Ui(UiIcon::Mask), "Masks", "Masks"),
            Cell::Tool(def) => (IconId::Tool(&def.id), tool_label(def), &def.name),
        }
    }
}

pub(crate) fn offered<'a>(s: &State, eng: &'a Engine) -> Vec<Cell<'a>> {
    let in_stack = place(s) == Place::Stack;
    let mut cells: Vec<Cell> = tool_order(eng)
        .into_iter()
        .filter(|d| in_stack || !d.changes_frame())
        .map(Cell::Tool)
        .collect();
    let only_in_the_stack = [Cell::Presets, Cell::Masks];
    for cell in only_in_the_stack.into_iter().filter(|_| in_stack) {
        let at = cells
            .iter()
            .position(|c| default_rank(c.id()) > default_rank(cell.id()))
            .unwrap_or(cells.len());
        cells.insert(at, cell);
    }
    cells
}

pub(crate) fn pins(s: &State) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    match &s.settings.pinned_tools {
        Some(p) => {
            for id in p {
                if !out.contains(id) {
                    out.push(id.clone());
                }
            }
        }
        None => out.extend(DEFAULT_PINS.iter().map(|p| p.to_string())),
    }
    out
}

fn save_pins(s: &mut State, pins: Vec<String>) {
    s.settings.pinned_tools = Some(pins);
    crate::settings::save(s);
}

pub(crate) fn toggle_pin(s: &mut State, id: &str) {
    let mut p = pins(s);
    match p.iter().position(|x| x == id) {
        Some(i) => {
            p.remove(i);
        }
        None => p.push(id.to_string()),
    }
    save_pins(s, p);
}

fn pin_at(s: &mut State, id: &str, to: usize) {
    let Some(eng) = s.engine.cloned() else { return };
    let shown = shown_pins(s, &eng);
    let mut p = pins(s);
    p.retain(|x| x != id);
    let at = match shown.get(to) {
        Some(next) => p.iter().position(|x| x == next).unwrap_or(p.len()),
        None => shown
            .last()
            .and_then(|last| p.iter().position(|x| x == last))
            .map_or(p.len(), |i| i + 1),
    };
    p.insert(at, id.to_string());
    save_pins(s, p);
}

fn shown_pins(s: &State, eng: &Engine) -> Vec<String> {
    let offered = offered(s, eng);
    pins(s)
        .into_iter()
        .filter(|id| offered.iter().any(|c| c.id() == id))
        .collect()
}

fn move_pin(s: &mut State, from: usize, to: usize) {
    let Some(eng) = s.engine.cloned() else { return };
    let shown = shown_pins(s, &eng);
    if from >= shown.len() {
        return;
    }
    let mut moved = shown.clone();
    let id = moved.remove(from);
    moved.insert(to.min(moved.len()), id);
    let mut moved = moved.into_iter();
    let p = pins(s)
        .into_iter()
        .map(|id| {
            if shown.contains(&id) {
                moved.next().unwrap_or(id)
            } else {
                id
            }
        })
        .collect();
    save_pins(s, p);
}

pub(crate) fn end_pins_editing(s: &mut State) {
    s.pins.editing = false;
    s.pins.landed = false;
    s.pins.drag = None;
    s.pins.press_skip = None;
}

fn editing(s: &State) -> bool {
    s.pins.editing && panel_view(s) == PanelView::Tools
}

#[derive(Clone, Copy, Debug)]
struct RowGeom {
    x: f32,
    y: f32,
    w: f32,
    scroll: f32,
    lead: usize,
    cells: usize,
    panel_top: f32,
}

impl RowGeom {
    fn max_scroll(&self) -> f32 {
        let content = ROW_PAD * 2.0 + self.cells as f32 * CELL_PITCH - CELL_GAP;
        (content - self.w).max(0.0)
    }

    fn cell_x(&self, i: usize, scroll: f32) -> f32 {
        self.x + ROW_PAD + i as f32 * CELL_PITCH - scroll
    }

    fn over(&self, left: f32, y: f32, scroll: f32, slots: usize) -> Over {
        if y >= self.y - ROW_CATCH_PT {
            let at = ((left - self.cell_x(self.lead, scroll)) / CELL_PITCH).round();
            Over::Row(at.clamp(0.0, slots as f32) as usize)
        } else if y >= self.panel_top {
            Over::Panel
        } else {
            Over::Away
        }
    }
}

const ROW_CATCH_PT: f32 = 16.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Over {
    Row(usize),
    Panel,
    Away,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Source {
    Row(usize),
    List,
}

#[derive(Default)]
pub(crate) struct Pins {
    editing: bool,
    drag: Option<PinDrag>,
    press_skip: Option<String>,
    landed: bool,
    pub(crate) row: RowReports,
}

#[derive(Default)]
pub(crate) struct RowReports {
    viewport: [f32; 4],
    pub(crate) panel_top: Option<f32>,
    scroll: std::rc::Rc<std::cell::Cell<f32>>,
}

#[derive(Clone, Copy)]
struct LeadCells {
    stack: bool,
    raw: bool,
}

impl LeadCells {
    fn of(s: &State, rec: &EditRecord) -> Self {
        Self {
            stack: s.phone(),
            raw: place(s) == Place::Stack && rec.raw().is_some(),
        }
    }

    fn len(self) -> usize {
        usize::from(self.stack) + usize::from(self.raw)
    }
}

impl Pins {
    #[cfg(test)]
    pub(crate) fn is_editing(&self) -> bool {
        self.editing
    }
}

#[derive(Clone, Debug, PartialEq)]
struct PinDrag {
    id: String,
    from: Source,
    over: Over,
    lifted: bool,
    panning: bool,
    press_window_pt: [f32; 2],
    finger_window_pt: [f32; 2],
    grab_in_cell_pt: [f32; 2],
    scroll_at_press: f32,
    scroll: f32,
    edge_tick_due: bool,
    pins_at_press: usize,
}

impl PinDrag {
    fn travel(&self) -> [f32; 2] {
        [
            self.finger_window_pt[0] - self.press_window_pt[0],
            self.finger_window_pt[1] - self.press_window_pt[1],
        ]
    }

    fn shift(&self, index: usize) -> f32 {
        if !self.lifted {
            return 0.0;
        }
        match (self.from, self.over) {
            (Source::Row(from), Over::Row(to)) => {
                if from < index && index <= to {
                    -CELL_PITCH
                } else if to <= index && index < from {
                    CELL_PITCH
                } else {
                    0.0
                }
            }
            (Source::Row(from), Over::Panel) if index > from => -CELL_PITCH,
            (Source::List, Over::Row(to)) if index >= to => CELL_PITCH,
            _ => 0.0,
        }
    }

    fn widens_row(&self) -> bool {
        self.lifted && self.from == Source::List && matches!(self.over, Over::Row(_))
    }
}

fn pin_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, id: &str, from: Source, n: usize) {
    let geom = row_geom(s);
    let finger = d.window_point();
    match d.phase {
        Phase::Down => {
            s.pins.press_skip = None;
            s.pins.landed = false;
            let scroll = match from {
                Source::Row(_) => geom.scroll,
                Source::List => s.panel_scroll.get().offset,
            };
            let grab_x = d.start_x - (d.w - TOOL_CELL_W) * 0.5;
            s.pins.drag = Some(PinDrag {
                id: id.to_string(),
                from,
                over: Over::Away,
                lifted: false,
                panning: false,
                press_window_pt: finger,
                finger_window_pt: finger,
                grab_in_cell_pt: [
                    grab_x.clamp(0.0, TOOL_CELL_W),
                    d.start_y.clamp(0.0, TOOL_CELL_H),
                ],
                scroll_at_press: scroll,
                scroll,
                edge_tick_due: false,
                pins_at_press: n,
            });
            tx.drag_repeat_after(LIFT_AFTER);
        }
        Phase::Move => {
            let Some(mut p) = s.pins.drag.clone().filter(|p| p.id == id) else {
                return;
            };
            if !tx.drag_repeat() {
                p.finger_window_pt = finger;
            }
            let [dx, dy] = p.travel();
            if !p.lifted {
                if p.panning || dx.abs() >= LIFT_SLOP_PT || dy.abs() >= LIFT_SLOP_PT {
                    p.panning = true;
                    let (scroll, view) = match from {
                        Source::Row(_) => (
                            (p.scroll_at_press - dx).clamp(0.0, geom.max_scroll()),
                            crate::tool_row::keys::TOOLS,
                        ),
                        Source::List => {
                            let max = s.panel_scroll.get().max;
                            (
                                (p.scroll_at_press - dy).clamp(0.0, max),
                                crate::chrome::keys::PANEL,
                            )
                        }
                    };
                    if scroll != p.scroll {
                        p.scroll = scroll;
                        match from {
                            Source::Row(_) => tx.scroll_to_x(view, scroll),
                            Source::List => tx.scroll_to_y(view, scroll),
                        }
                    }
                } else if tx.drag_repeat() {
                    p.lifted = true;
                    if from == Source::List {
                        p.scroll_at_press = geom.scroll;
                        p.scroll = geom.scroll;
                    }
                    tx.animated();
                }
                s.pins.drag = Some(p);
                return;
            }
            let left = p.finger_window_pt[0] - p.grab_in_cell_pt[0];
            let slots = match from {
                Source::Row(_) => n.saturating_sub(1),
                Source::List => n,
            };
            p.over = geom.over(left, p.finger_window_pt[1], p.scroll, slots);
            let step = match p.over {
                Over::Row(_) if p.finger_window_pt[0] < geom.x + EDGE_ZONE => -EDGE_SCROLL_STEP_PT,
                Over::Row(_) if p.finger_window_pt[0] > geom.x + geom.w - EDGE_ZONE => {
                    EDGE_SCROLL_STEP_PT
                }
                _ => 0.0,
            };
            let next = |from: f32| (from + step).clamp(0.0, geom.max_scroll());
            if tx.drag_repeat() {
                p.edge_tick_due = false;
                let scroll = next(p.scroll);
                if scroll != p.scroll {
                    p.scroll = scroll;
                    tx.scroll_to_x(crate::tool_row::keys::TOOLS, scroll);
                    p.over = geom.over(left, p.finger_window_pt[1], scroll, slots);
                }
            }
            if !p.edge_tick_due && next(p.scroll) != p.scroll {
                p.edge_tick_due = true;
                tx.drag_repeat_after(EDGE_TICK);
            }
            s.pins.drag = Some(p);
            tx.animated();
        }
        Phase::Up => {
            tx.animated();
            let Some(p) = s.pins.drag.take().filter(|p| p.id == id) else {
                return;
            };
            if d.cancelled() || p.pins_at_press != n {
                return;
            }
            if !p.lifted {
                return;
            }
            s.pins.press_skip = Some(id.to_string());
            s.pins.landed = true;
            match (from, p.over) {
                (Source::Row(i), Over::Row(to)) if to != i => move_pin(s, i, to),
                (Source::Row(_), Over::Panel) => toggle_pin(s, id),
                (Source::List, Over::Row(to)) => pin_at(s, id, to),
                _ => s.pins.landed = false,
            }
        }
    }
}

fn flight_id(id: &str) -> String {
    format!("pin-cell-{id}")
}

fn draggable(
    s: &State,
    key: String,
    look: El,
    name: String,
    id: &str,
    from: Source,
    n: usize,
) -> El {
    let lifted = s.pins.drag.as_ref().is_some_and(|p| p.lifted && p.id == id);
    let drag_id = id.to_string();
    let cell = col()
        .key(key)
        .size(TOOL_CELL_W, TOOL_CELL_H)
        .items_center()
        .label(name)
        .on_drag(move |s: &mut State, d: &mut Drag, tx| pin_drag(s, d, tx, &drag_id, from, n));
    if lifted {
        cell
    } else {
        cell.child(
            look.key(crate::tool_row::keys::LOOK)
                .matched(flight_id(id))
                .a11y_hidden(),
        )
    }
}

fn editable_pin(s: &State, look: El, name: &str, id: &str, index: usize, n: usize) -> El {
    let key = match id {
        MASKS_CELL => keys::MASKS_TOOL.to_string(),
        _ => keys::tool(&id),
    };
    let unpin = id.to_string();
    let mut cell = draggable(s, key, look, name.to_string(), id, Source::Row(index), n)
        .a11y_action("unpin", format!("Unpin {name}"), move |s: &mut State, _| {
            toggle_pin(s, &unpin)
        });
    if index > 0 {
        cell = cell.a11y_action("left", "Move left", move |s: &mut State, _| {
            move_pin(s, index, index - 1)
        });
    }
    if index + 1 < n {
        cell = cell.a11y_action("right", "Move right", move |s: &mut State, _| {
            move_pin(s, index, index + 1)
        });
    }
    let shift = s.pins.drag.as_ref().map_or(0.0, |p| p.shift(index));
    let beats = if index.is_multiple_of(2) {
        WIGGLE
    } else {
        WIGGLE_MIRRORED
    };
    let motion: Anim = if s.pins.landed {
        Anim::INSTANT
    } else {
        MotionCurve::tween(SHIFT_SECS, Easing::EASE_OUT).into()
    };
    el().key(format!("pin-slot-{id}"))
        .size(TOOL_CELL_W, TOOL_CELL_H)
        .offset(shift, 0.0)
        .offset_motion(motion)
        .frame_motion(motion)
        .child(cell.sequence(Sequence::new(beats).repeating()))
}

const SHIFT_SECS: f32 = 0.18;

pub(crate) fn drag_ghost(s: &State, eng: &Engine) -> Option<El> {
    let p = s.pins.drag.as_ref().filter(|p| p.lifted && editing(s))?;
    let cell = offered(s, eng).into_iter().find(|c| c.id() == p.id)?;
    let (icon_id, label, name) = cell.look();
    let app = rune::memo::window_layout("app").unwrap_or_default();
    let [dx, dy] = p.travel();
    let t = tok::theme(true);
    let unpin = matches!((p.from, p.over), (Source::Row(_), Over::Panel));
    Some(
        tool_cell(s, "pin-ghost".into(), icon_id, label, name, true)
            .absolute(
                p.press_window_pt[0] - p.grab_in_cell_pt[0] - app[0],
                p.press_window_pt[1] - p.grab_in_cell_pt[1] - app[1],
            )
            .offset(dx, dy)
            .offset_motion(Anim::INSTANT)
            .scale(LIFT_SCALE)
            .fill(t.control_off)
            .opacity(if unpin { 0.75 } else { 1.0 })
            .paint_order(30)
            .box_shadow(Shadow {
                blur: 10.0,
                y: 4.0,
                color: Color::BLACK.alpha(0.5),
                ..Shadow::default()
            })
            .matched(flight_id(&p.id))
            .matched_motion(MotionCurve::tween(0.2, Easing::EASE_OUT))
            .a11y_hidden(),
    )
}

fn unpinned_tool_open(s: &State) -> bool {
    let PanelView::Tool(id) = panel_view(s) else {
        return false;
    };
    s.find_instance(id)
        .is_some_and(|i| !pins(s).contains(&i.tool().0))
}

fn tap_all(s: &mut State) {
    if crate::pending_guides::defer_until_settled(s, tap_all) {
        return;
    }
    match s.panel() != crate::EditorPanel::Tools && !unpinned_tool_open(s) {
        true => s.open_panel(crate::EditorPanel::Tools),
        false => s.close_panels(),
    }
}

pub(crate) fn open_cell(s: &mut State, id: &str) {
    match id {
        PRESETS_CELL => crate::presets::tap(s),
        MASKS_CELL => tap_masks(s),
        tool => tap_tool(s, &ToolId::new(tool)),
    }
}

pub(crate) fn tool_bar(s: &State, eng: &Engine, rec: &EditRecord, bottom: f32) -> El {
    let reached = tools_reached_from(s, rec, place(s));
    let open = panel_view(s);
    let selected_tool = match open {
        PanelView::Tool(id) => s.find_instance(id).map(|i| i.tool()),
        _ => None,
    };
    let mut bar = row()
        .key(crate::tool_row::keys::TOOLS)
        .grow(1.0)
        .min_w(0.0)
        .h(TOOL_ROW_H)
        .gap(CELL_GAP)
        .px(ROW_PAD)
        .center_y();
    let lead = LeadCells::of(s, rec);
    if lead.stack {
        bar = bar.child(pulls_up(stack_cell(s)));
    }
    if lead.raw {
        let active = open == PanelView::Raw;
        bar = bar.child(pulls_up(
            tool_cell(
                s,
                keys::RAW_TOOL.into(),
                UiIcon::Raw,
                "RAW",
                "RAW settings",
                active,
            )
            .on_press(tap_raw),
        ));
    }
    let offered = offered(s, eng);
    let shown = shown_pins(s, eng);
    let n = shown.len();
    let editing = editing(s);
    for (i, id) in shown.iter().enumerate() {
        let Some(cell) = offered.iter().find(|c| c.id() == id) else {
            continue;
        };
        let (icon_id, label, name) = cell.look();
        let key = match cell {
            Cell::Presets => keys::PRESETS_TOOL.to_string(),
            Cell::Masks => keys::MASKS_TOOL.to_string(),
            Cell::Tool(def) => keys::tool(&def.id),
        };
        let (active, in_use) = match cell {
            Cell::Presets => (
                open == PanelView::Presets,
                crate::presets::of_the_photo(s).is_some(),
            ),
            Cell::Masks => (false, crate::masks::top_masks(rec).next().is_some()),
            Cell::Tool(def) => (
                selected_tool == Some(&def.id),
                reached.iter().any(|i| i.tool() == &def.id),
            ),
        };
        let b = tool_cell(s, key, icon_id, label, name, active)
            .children((in_use && !active).then(|| in_use_dot(cell.id())));
        bar = bar.child(if editing {
            editable_pin(s, b, name, id, i, n)
        } else {
            let id = id.clone();
            pulls_up(b.on_press(move |s: &mut State| open_cell(s, &id)))
        });
    }
    if editing && s.pins.drag.as_ref().is_some_and(PinDrag::widens_row) {
        bar = bar.child(
            el().key(crate::tool_row::keys::PIN_GAP)
                .size(TOOL_CELL_W, TOOL_CELL_H),
        );
    }
    let scroll = s.pins.row.scroll.clone();
    let bar = bar
        .on_layout_tx(|s: &mut State, rect, tx| {
            s.pins.row.viewport = rect;
            tx.live_only();
        })
        .scroll_x()
        .on_scroll_offset(move |at: rune::ScrollPos| scroll.set(at.offset[0]));
    let all = tool_cell(
        s,
        keys::ALL_TOOLS.into(),
        UiIcon::Grid,
        "All",
        "All tools",
        s.panel() == crate::EditorPanel::Tools || unpinned_tool_open(s),
    )
    .on_press(tap_all);
    let cells = row()
        .w_full()
        .h(TOOL_ROW_H)
        .center_y()
        .child(bar)
        .child(pulls_up(all));
    crate::bottom_row(keys::TOOL_ROW, cells, bottom)
}

fn row_geom(s: &State) -> RowGeom {
    let reports = &s.pins.row;
    let lead = s
        .session
        .doc
        .rec()
        .map_or(0, |rec| LeadCells::of(s, rec).len());
    let shown = s.engine.get().map_or(0, |eng| shown_pins(s, eng).len());
    let room = usize::from(s.pins.drag.as_ref().is_some_and(PinDrag::widens_row));
    let [x, y, w, _] = reports.viewport;
    RowGeom {
        x,
        y,
        w,
        scroll: reports.scroll.get(),
        lead,
        cells: lead + shown + room,
        panel_top: reports.panel_top.unwrap_or(y),
    }
}

pub(crate) fn in_use_dot(tool: &str) -> El {
    el().key(format!("in-stack-{tool}"))
        .size(8.0, 8.0)
        .radius(4.0)
        .absolute((TOOL_CELL_W + TOOL_ICON) * 0.5, 4.0)
        .fill(tok::accent(0, true))
        .a11y_hidden()
}

pub(crate) fn tools_panel(s: &State, eng: &Engine) -> PanelParts {
    let t = tok::theme(true);
    let editing = s.pins.editing;
    let unpinning = s
        .pins
        .drag
        .as_ref()
        .is_some_and(|p| p.lifted && matches!((p.from, p.over), (Source::Row(_), Over::Panel)));
    let title = match (editing, unpinning) {
        (_, true) => "Drop here to unpin",
        (true, false) => "Hold and drag tools to the row below",
        (false, false) => "Tools",
    };
    let mut header = row()
        .key(crate::tool_row::keys::TOOLS_HEADER)
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(title)
                .font(type_::SECTION)
                .color(if unpinning {
                    tok::accent(0, true)
                } else {
                    t.text_secondary
                })
                .grow(1.0)
                .min_w(0.0)
                .truncate(),
        );
    if place(s) == Place::Stack {
        header = header.child(
            panel_button(
                s,
                "pins-edit".into(),
                if editing { UiIcon::Check } else { UiIcon::Edit },
                if editing { "Done" } else { "Edit pinned tools" },
            )
            .on_press(|s: &mut State| {
                if s.pins.editing {
                    end_pins_editing(s);
                } else {
                    s.pins.editing = true;
                }
            }),
        );
    }
    let body = if editing && place(s) == Place::Stack {
        unpinned_list(s, eng)
    } else {
        browser(s, eng)
    };
    PanelParts::new(header, body.key(crate::tool_row::keys::PANEL_TOOLS))
}

const GRID_GAP: f32 = 4.0;

fn grid(key: &str) -> El {
    el().key(key.to_string())
        .w_full()
        .auto_fill_columns(TOOL_CELL_W)
        .gap(GRID_GAP)
}

fn browser(s: &State, eng: &Engine) -> El {
    let offered = offered(s, eng);
    let tab = s
        .tools_tab
        .filter(|c| offered.iter().any(|x| x.category() == Some(*c)));
    let mut tabs = row()
        .key(crate::tool_row::keys::TOOLS_TABS)
        .h(TAB_H)
        .child(category_tab(
            "tools-tab-all".into(),
            "All",
            tab.is_none(),
            None,
        ));
    for c in CATEGORIES {
        if offered.iter().any(|x| x.category() == Some(c)) {
            tabs = tabs.child(category_tab(
                format!("tools-tab-{}", category_label(c)),
                category_label(c),
                tab == Some(c),
                Some(c),
            ));
        }
    }
    let t = tok::theme(true);
    let strip = el()
        .w_full()
        .h(TAB_H)
        .child(
            el().absolute(0.0, TAB_H - 1.0)
                .w_full()
                .h(1.0)
                .fill(t.separator)
                .a11y_hidden(),
        )
        .child(tabs.w_full().role("tablist").scroll_x());
    let mut cells = grid("tools-grid");
    for cell in offered
        .iter()
        .filter(|c| tab.is_none() || c.category() == tab)
    {
        let (icon_id, label, name) = cell.look();
        let id = cell.id().to_string();
        cells = cells.child(
            tool_cell(s, keys::browse(&id), icon_id, label, name, false)
                .w_full()
                .on_press(move |s: &mut State| open_cell(s, &id)),
        );
    }
    col().w_full().gap(STACK_ROW_GAP).child(strip).child(cells)
}

const TAB_H: f32 = 48.0;
const TAB_LINE_H: f32 = 2.5;

fn category_tab(key: String, label: &str, selected: bool, category: Option<Category>) -> El {
    let t = tok::theme(true);
    let mut tab = col()
        .key(key)
        .h(TAB_H)
        .px(14.0)
        .justify_center()
        .items_center()
        .hover(t.hover)
        .press(t.press)
        .role("tab")
        .focus_selected(selected)
        .label(label.to_string())
        .child(
            text(label.to_string())
                .font(if selected {
                    TextStyle::new(13.0, 600.0)
                } else {
                    type_::LABEL
                })
                .color(if selected { t.text } else { t.text_secondary })
                .nowrap()
                .a11y_hidden(),
        )
        .on_press(move |s: &mut State| s.tools_tab = category);
    if selected {
        tab = tab.child(
            el().key(crate::tool_row::keys::TOOLS_TAB_LINE)
                .pin(Some(8.0), None, Some(8.0), Some(0.0))
                .h(TAB_LINE_H)
                .radius(TAB_LINE_H * 0.5)
                .fill(tok::accent(0, true))
                .matched(crate::tool_row::keys::TOOLS_TAB_LINE)
                .matched_in_place()
                .matched_motion(MotionCurve::tween(0.2, Easing::EASE_OUT))
                .a11y_hidden(),
        );
    }
    tab
}

fn unpinned_list(s: &State, eng: &Engine) -> El {
    let t = tok::theme(true);
    let pinned = pins(s);
    let n = shown_pins(s, eng).len();
    let mut cells: Vec<Cell> = offered(s, eng)
        .into_iter()
        .filter(|c| !pinned.iter().any(|p| p == c.id()))
        .collect();
    cells.sort_by_key(|c| {
        let (_, label, name) = c.look();
        (label.to_lowercase(), name.to_lowercase())
    });
    if cells.is_empty() {
        return col().w_full().pt(STACK_ROW_GAP).child(
            text("Every tool is pinned. Drag one up here to unpin it.")
                .key(crate::tool_row::keys::TOOLS_ALL_PINNED)
                .font(type_::BODY)
                .color(t.text_secondary),
        );
    }
    let mut list = grid("tools-unpinned");
    for cell in cells {
        let (icon_id, label, name) = cell.look();
        let id = cell.id();
        let look = tool_cell(
            s,
            crate::tool_row::keys::LOOK.into(),
            icon_id,
            label,
            name,
            false,
        );
        let pin = id.to_string();
        let (key, label) = (keys::browse(&id), format!("Pin {name} to the tool row"));
        let cell = draggable(s, key.clone(), look, label.clone(), id, Source::List, n);
        list = list.child(
            cell.w_full()
                .into_button(key, label, ButtonFeel::Plain)
                .el()
                .on_press(move |s: &mut State| {
                    if s.pins.press_skip.take().as_deref() != Some(pin.as_str()) {
                        pin_at(s, &pin, n);
                    }
                }),
        );
    }
    col().w_full().pt(STACK_ROW_GAP).child(list)
}

#[cfg(test)]
mod tests;

pub(crate) mod keys {
    pub(crate) const LOOK: &str = "look";
    pub(crate) const PANEL_TOOLS: &str = "panel-tools";
    pub(crate) const PIN_GAP: &str = "pin-gap";
    pub(crate) const TOOLS: &str = "tools";
    pub(crate) const TOOLS_ALL_PINNED: &str = "tools-all-pinned";
    pub(crate) const TOOLS_HEADER: &str = "tools-header";
    pub(crate) const TOOLS_TAB_LINE: &str = "tools-tab-line";
    pub(crate) const TOOLS_TABS: &str = "tools-tabs";

    pub(crate) const TOOL_ROW: &str = "tool-row";
    pub(crate) const ALL_TOOLS: &str = "tool-all";
    pub(crate) const PRESETS_TOOL: &str = "tool-presets";
    pub(crate) const MASKS_TOOL: &str = "tool-masks";
    pub(crate) const RAW_TOOL: &str = "tool-raw";

    pub(crate) fn tool(id: &impl std::fmt::Display) -> String {
        format!("tool-{id}")
    }

    pub(crate) fn browse(id: &impl std::fmt::Display) -> String {
        format!("browse-{id}")
    }
}
