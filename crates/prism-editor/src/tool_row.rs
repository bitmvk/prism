//! The editor's bottom row and the tools browser behind its All cell, like Snapseed: the row
//! shows RAW (for a raw photo) and the user's pinned tools in their order, scrolling sideways,
//! then All. All opens the tools browser in the bottom panel: a tab strip (All, and one tab per
//! [`Category`] that has tools) over a grid of the tools the place being edited offers. A tool
//! opens from there. In the photo's stack the browser's edit mode (its pencil) lists the
//! unpinned tools instead, by name, and makes the row's pinned cells wiggle. A long press lifts
//! a cell, which then follows the finger: dropped on the row it lands at that slot (a list
//! cell is pinned there, a row cell moves there; the row scrolls by itself near its ends), and
//! a row cell dropped on the browser is unpinned. Pins are an app preference
//! ([`crate::settings`]), not part of an edit; every change is saved as it is made.

use crate::{
    PANEL_HEADER_H, PanelParts, PanelView, Place, STACK_ROW_GAP, State, TOOL_CELL_H, TOOL_CELL_W,
    TOOL_ICON, TOOL_ROW_H, addable, close_panels, panel_button, panel_view, place, pulls_up,
    tap_masks, stack_cell, tap_raw, tap_tool, tool_cell, tool_instances,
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

/// Distance between neighbouring cells of the row (a cell and the gap after it).
const CELL_PITCH: f32 = TOOL_CELL_W + CELL_GAP;
const CELL_GAP: f32 = 2.0;
/// The scrolling cells' inset at both ends of the row.
const ROW_PAD: f32 = 4.0;
/// How long a finger rests on a pinned cell in edit mode before it lifts: a choice of feel.
/// (Rune raises no long-press menu on an `on_drag` element without `on_secondary_press`, so
/// nothing else claims the hold.)
const LIFT_AFTER: Duration = Duration::from_millis(350);
/// A finger that moves this far before the cell lifts pans the row instead.
const LIFT_SLOP: f32 = 8.0;
/// A lifted cell this close to either end of the row scrolls it, while more cells lie that way.
const EDGE_ZONE: f32 = TOOL_CELL_W * 0.75;
/// How far the row scrolls per tick while a lifted cell sits in an end's zone, and how often.
/// Only the ticks step it, so its speed doesn't follow how often the finger reports moves.
const EDGE_STEP: f32 = 6.0;
const EDGE_TICK: Duration = Duration::from_millis(16);
/// A lifted cell's scale.
const LIFT_SCALE: f32 = 1.06;

/// The edit mode's wiggle of a pinned cell, and the same mirrored for every other cell.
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

/// The tool row's cells until the user changes them, by tool id; [`MASKS_CELL`] stands for
/// the Masks cell. Also the browser's order: tools not listed (extensions) follow, by
/// placement then name.
pub(crate) const DEFAULT_PINS: [&str; 14] = [
    "builtin.geometry",
    "builtin.white_balance",
    "builtin.tone",
    "builtin.presence",
    "builtin.tone_curve",
    "builtin.hsl",
    "builtin.color_grading",
    "builtin.channel_mixer",
    MASKS_CELL,
    "builtin.sharpen",
    "builtin.grain",
    "builtin.vignette",
    "builtin.gradient_map",
    "builtin.lut",
];
pub(crate) const MASKS_CELL: &str = "masks";

/// The browser's category tabs after All, in order (Lightroom's panel order).
pub(crate) const CATEGORIES: [Category; 7] = [
    Category::Light,
    Category::Color,
    Category::Effects,
    Category::Detail,
    Category::Optics,
    Category::Geometry,
    Category::Masking,
];

/// A category's tab label.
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

/// Where `id` sits in [`DEFAULT_PINS`]; unlisted ids sort after it.
fn default_rank(id: &str) -> usize {
    DEFAULT_PINS
        .iter()
        .position(|t| *t == id)
        .unwrap_or(DEFAULT_PINS.len())
}

/// Every tool the editor offers, in the browser's order.
pub(crate) fn tool_order(eng: &Engine) -> Vec<&ToolDef> {
    let mut defs: Vec<&ToolDef> = eng.registry().tools().filter(|d| addable(d)).collect();
    defs.sort_by_key(|d| (default_rank(&d.id.0), d.placement, d.name.clone()));
    defs
}

/// The tool row's label: the tool's name, or a shorter one where the name is wider than a cell
/// (longer names without one are cut with "…").
pub(crate) fn tool_label(def: &ToolDef) -> &str {
    match def.id.0.as_str() {
        "builtin.white_balance" => "Balance",
        "builtin.tone_curve" => "Curves",
        "builtin.color_grading" => "Grading",
        "builtin.channel_mixer" => "Mixer",
        "builtin.gradient_map" => "Gradient",
        "builtin.mask.linear" => "Linear",
        "builtin.mask.radial" => "Radial",
        "builtin.mask.color" => "Color",
        "builtin.mask.luminance" => "Luma",
        _ => &def.name,
    }
}

/// A cell the row or the browser shows.
#[derive(Clone, Copy)]
enum Cell<'a> {
    Masks,
    Tool(&'a ToolDef),
}

impl Cell<'_> {
    /// Its id in the pins.
    fn id(&self) -> &str {
        match self {
            Cell::Masks => MASKS_CELL,
            Cell::Tool(def) => &def.id.0,
        }
    }

    fn category(&self) -> Option<Category> {
        match self {
            Cell::Masks => Some(Category::Masking),
            Cell::Tool(def) => def.category,
        }
    }

    /// `(icon id, short label, accessible name)`.
    fn look(&self) -> (&str, &str, &str) {
        match self {
            Cell::Masks => ("ui:mask", "Masks", "Masks"),
            Cell::Tool(def) => (&def.id.0, tool_label(def), &def.name),
        }
    }
}

/// The cells the place being edited offers, in the browser's order. A mask's adjustments offer
/// neither the Masks cell nor tools that change the frame.
fn offered<'a>(s: &State, eng: &'a Engine) -> Vec<Cell<'a>> {
    let in_stack = place(s) == Place::Stack;
    let mut cells: Vec<Cell> = tool_order(eng)
        .into_iter()
        .filter(|d| in_stack || !d.changes_frame())
        .map(Cell::Tool)
        .collect();
    if in_stack {
        let at = cells
            .iter()
            .position(|c| default_rank(c.id()) > default_rank(MASKS_CELL))
            .unwrap_or(cells.len());
        cells.insert(at, Cell::Masks);
    }
    cells
}

/// The pinned cells' ids in row order, as stored (ids of tools not installed included, so a
/// tool that comes back keeps its place), each once.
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

/// Stores `pins` (unknown ids included) as the row's cells.
fn save_pins(s: &mut State, pins: Vec<String>) {
    s.settings.pinned_tools = Some(pins);
    crate::settings::save(s);
}

/// Pins the cell `id` at the row's end, or unpins it.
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

/// Pins the cell `id` at slot `to` of the row's shown pins ([`shown_pins`]; the shown count
/// pins it last). Ids the row doesn't show keep their places in the stored list.
fn pin_at(s: &mut State, id: &str, to: usize) {
    let Some(eng) = s.engine.clone() else { return };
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

/// The pinned cells' ids the row shows for the place being edited, in row order.
fn shown_pins(s: &State, eng: &Engine) -> Vec<String> {
    let offered = offered(s, eng);
    pins(s)
        .into_iter()
        .filter(|id| offered.iter().any(|c| c.id() == id))
        .collect()
}

/// Moves the row's pinned cell at `from` ([`shown_pins`]) to `to`. Ids the row doesn't show
/// (tools not installed, or not offered where the photo is edited) keep their slots in the
/// stored list; the shown ones fill the others in their new order.
fn move_pin(s: &mut State, from: usize, to: usize) {
    let Some(eng) = s.engine.clone() else { return };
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

/// Leaves the browser's edit mode: the row's cells stop wiggling, a drag in progress is
/// dropped (pins are saved as each drop lands), and the next edit mode's cells ease again.
pub(crate) fn end_pins_editing(s: &mut State) {
    s.pins_editing = false;
    s.pin_landed = false;
    s.pin_drag = None;
    s.pin_press_skip = None;
}

/// Whether the row's pinned cells are in edit mode: the browser is open in its edit mode.
fn editing(s: &State) -> bool {
    s.pins_editing && panel_view(s) == PanelView::Tools
}

/// Where the row and the panel are, from the last layout: the row's scrolling viewport in
/// window points, how far it is scrolled, how many cells come before the pins (Stack, RAW), and the
/// top of the bottom panel.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RowGeom {
    x: f32,
    y: f32,
    w: f32,
    scroll: f32,
    lead: usize,
    cells: usize,
    panel_top: f32,
}

impl RowGeom {
    /// The farthest the row scrolls.
    fn max_scroll(&self) -> f32 {
        let content = ROW_PAD * 2.0 + self.cells as f32 * CELL_PITCH - CELL_GAP;
        (content - self.w).max(0.0)
    }

    /// The window x of the left edge of scrolling cell `i` (lead, then pins), scrolled `scroll`.
    fn cell_x(&self, i: usize, scroll: f32) -> f32 {
        self.x + ROW_PAD + i as f32 * CELL_PITCH - scroll
    }

    /// What a lifted cell whose left edge is at window x `left`, held by a finger at window y
    /// `y`, is over: the row's pinned slot (of `slots`) it would land in, the panel, or neither.
    fn over(&self, left: f32, y: f32, scroll: f32, slots: usize) -> Over {
        if y >= self.y - ROW_CATCH {
            let at = ((left - self.cell_x(self.lead, scroll)) / CELL_PITCH).round();
            Over::Row(at.clamp(0.0, slots as f32) as usize)
        } else if y >= self.panel_top {
            Over::Panel
        } else {
            Over::Away
        }
    }
}

/// How far above the row a lifted cell still lands in it.
const ROW_CATCH: f32 = 16.0;

/// What a lifted cell is over.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Over {
    /// A slot of the row's pinned cells.
    Row(usize),
    /// The tools browser: a pinned cell dropped there is unpinned.
    Panel,
    /// Elsewhere (the photo): a drop puts it back.
    Away,
}

/// Where a dragged cell came from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Source {
    /// The row's pinned cell at this index.
    Row(usize),
    /// The edit mode's list of unpinned tools.
    List,
}

/// A press on a cell in edit mode, a row's pinned cell or a cell of the browser's list
/// ([`State::pin_drag`]).
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PinDrag {
    /// The cell's id in the pins.
    id: String,
    from: Source,
    /// What it is over now (only while lifted).
    over: Over,
    /// It lifted (the finger rested).
    lifted: bool,
    /// The finger moved before it lifted: it scrolls the row (or the browser), and the cell
    /// never lifts.
    panning: bool,
    /// The finger in window points at the press, and now.
    start: [f32; 2],
    finger: [f32; 2],
    /// Where the finger pressed in the cell.
    grab: [f32; 2],
    /// The row's (or for the list, the browser's) scroll at the press, and now.
    scroll0: f32,
    scroll: f32,
    /// An edge tick is due ([`EDGE_TICK`]).
    ticking: bool,
    /// How many pins the row showed at the press: a change drops the drag.
    pins: usize,
}

impl PinDrag {
    /// The finger's travel since the press.
    fn travel(&self) -> [f32; 2] {
        [
            self.finger[0] - self.start[0],
            self.finger[1] - self.start[1],
        ]
    }

    /// How far the row's pinned cell `index` moves aside for this drag: past a cell lifted
    /// from the row toward its slot (or, off the row, closing its gap), and after the slot a
    /// list cell would land in.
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

    /// Whether the row opens a slot for this drag past its last cell: a list cell over the
    /// row, which shifts the cells from its slot on ([`PinDrag::shift`]) into that room.
    fn widens_row(&self) -> bool {
        self.lifted && self.from == Source::List && matches!(self.over, Over::Row(_))
    }
}

/// The edit mode's handler of a cell: the row's pinned cell `from` of `n`, or a cell of the
/// browser's list. A press waits [`LIFT_AFTER`] and lifts the cell, unless the finger moves
/// first, which scrolls the row (or the browser; the cell's drag owns the touch, so that
/// scroll follows the finger without a fling). A list cell's tap is its press ([`draggable`]).
/// A lifted cell floats under the finger ([`drag_ghost`]); the row's cells make room for
/// it where it would land, the row scrolls while the finger is near an end with more cells
/// that way, and the release lands it: in the row at that slot (moved there, or pinned), in
/// the browser (a pinned cell is unpinned), or back where it was. A change of the pins
/// meanwhile drops the drag.
fn pin_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, id: &str, from: Source, n: usize) {
    let geom = s.row_geom.get();
    let finger = d.window_point();
    match d.phase {
        Phase::Down => {
            s.pin_press_skip = None;
            s.pin_landed = false;
            let scroll = match from {
                Source::Row(_) => geom.scroll,
                Source::List => s.panel_scroll.get().offset,
            };
            // A list cell is wider than the lifted one: hold it by the same point of its icon.
            let grab_x = d.start_x - (d.w - TOOL_CELL_W) * 0.5;
            s.pin_drag = Some(PinDrag {
                id: id.to_string(),
                from,
                over: Over::Away,
                lifted: false,
                panning: false,
                start: finger,
                finger,
                grab: [
                    grab_x.clamp(0.0, TOOL_CELL_W),
                    d.start_y.clamp(0.0, TOOL_CELL_H),
                ],
                scroll0: scroll,
                scroll,
                ticking: false,
                pins: n,
            });
            tx.drag_repeat_after(LIFT_AFTER);
        }
        Phase::Move => {
            let Some(mut p) = s.pin_drag.clone().filter(|p| p.id == id) else {
                return;
            };
            if !tx.drag_repeat() {
                p.finger = finger;
            }
            let [dx, dy] = p.travel();
            if !p.lifted {
                if p.panning || dx.abs() >= LIFT_SLOP || dy.abs() >= LIFT_SLOP {
                    // Not a long press: the finger scrolls what holds the cell.
                    p.panning = true;
                    let (scroll, view) = match from {
                        Source::Row(_) => ((p.scroll0 - dx).clamp(0.0, geom.max_scroll()), "tools"),
                        Source::List => {
                            let max = s.panel_scroll.get().max;
                            ((p.scroll0 - dy).clamp(0.0, max), "panel")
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
                        // From here on it scrolls the row, not the browser.
                        p.scroll0 = geom.scroll;
                        p.scroll = geom.scroll;
                    }
                    tx.animated();
                }
                s.pin_drag = Some(p);
                return;
            }
            let left = p.finger[0] - p.grab[0];
            let slots = match from {
                Source::Row(_) => n.saturating_sub(1),
                Source::List => n,
            };
            p.over = geom.over(left, p.finger[1], p.scroll, slots);
            // Over the row near an end with more cells past it, the row scrolls on by itself,
            // a step per tick.
            let step = match p.over {
                Over::Row(_) if p.finger[0] < geom.x + EDGE_ZONE => -EDGE_STEP,
                Over::Row(_) if p.finger[0] > geom.x + geom.w - EDGE_ZONE => EDGE_STEP,
                _ => 0.0,
            };
            let next = |from: f32| (from + step).clamp(0.0, geom.max_scroll());
            if tx.drag_repeat() {
                // This is the tick: step, and keep ticking while there's more row that way.
                p.ticking = false;
                let scroll = next(p.scroll);
                if scroll != p.scroll {
                    p.scroll = scroll;
                    tx.scroll_to_x("tools", scroll);
                    p.over = geom.over(left, p.finger[1], scroll, slots);
                }
            }
            // A hand move only starts the ticks; it never steps itself.
            if !p.ticking && next(p.scroll) != p.scroll {
                p.ticking = true;
                tx.drag_repeat_after(EDGE_TICK);
            }
            s.pin_drag = Some(p);
            tx.animated();
        }
        Phase::Up => {
            tx.animated();
            let Some(p) = s.pin_drag.take().filter(|p| p.id == id) else {
                return;
            };
            if d.cancelled() || p.pins != n {
                return;
            }
            if !p.lifted {
                return;
            }
            // Rune presses a lifted cell released without moving far: not a tap.
            s.pin_press_skip = Some(id.to_string());
            s.pin_landed = true;
            match (from, p.over) {
                (Source::Row(i), Over::Row(to)) if to != i => move_pin(s, i, to),
                (Source::Row(_), Over::Panel) => toggle_pin(s, id),
                (Source::List, Over::Row(to)) => pin_at(s, id, to),
                // Back where it was: the others ease back.
                _ => s.pin_landed = false,
            }
        }
    }
}

/// The matched-motion id a cell's look carries in edit mode: the lifted cell under the finger
/// ([`drag_ghost`]) and the cell it lands as share it, so the cell flies from one to the other.
fn flight_id(id: &str) -> String {
    format!("pin-cell-{id}")
}

/// A cell `look` (a [`tool_cell`]) in edit mode, keyed `key`, named `name` for assistive
/// technology and handled by [`pin_drag`]: while lifted it shows nothing where it was (the
/// lifted cell floats under the finger), and when it lands its look flies in from there. The
/// look is hidden from assistive technology; the caller gives the cell its role and actions.
fn draggable(
    s: &State,
    key: String,
    look: El,
    name: String,
    id: &str,
    from: Source,
    n: usize,
) -> El {
    let lifted = s.pin_drag.as_ref().is_some_and(|p| p.lifted && p.id == id);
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
        cell.child(look.key("look").matched(flight_id(id)).a11y_hidden())
    }
}

/// The row's pinned cell `index` of `n` in edit mode, named `name`: it wiggles, and moves
/// aside for a lifted cell ([`PinDrag::shift`]). Assistive technology unpins it, or moves it a
/// slot either way, through its actions.
fn editable_pin(s: &State, look: El, name: &str, id: &str, index: usize, n: usize) -> El {
    let key = match id {
        MASKS_CELL => "tool-masks".to_string(),
        _ => format!("tool-{id}"),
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
    let shift = s.pin_drag.as_ref().map_or(0.0, |p| p.shift(index));
    let beats = if index.is_multiple_of(2) {
        WIGGLE
    } else {
        WIGGLE_MIRRORED
    };
    // The wiggle's sequence owns the cell's own transform, so its slot carries the shift.
    // While a cell is dragged the others ease aside; a drop that lands lands at once, as the
    // cells already show the new order (their layout and their shift change together).
    let motion: Anim = if s.pin_landed {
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

/// How long a pinned cell takes to move aside for a lifted one, or back.
const SHIFT_SECS: f32 = 0.18;

/// The lifted cell, floating over everything under the finger while a drag in edit mode holds
/// it ([`pin_drag`]); `None` otherwise.
pub(crate) fn drag_ghost(s: &State, eng: &Engine) -> Option<El> {
    let p = s.pin_drag.as_ref().filter(|p| p.lifted && editing(s))?;
    let cell = offered(s, eng).into_iter().find(|c| c.id() == p.id)?;
    let (icon_id, label, name) = cell.look();
    let app = rune::memo::window_layout("app").unwrap_or_default();
    let [dx, dy] = p.travel();
    let t = tok::theme(true);
    let unpin = matches!((p.from, p.over), (Source::Row(_), Over::Panel));
    Some(
        tool_cell(s, "pin-ghost".into(), icon_id, label, name, true)
            .absolute(
                p.start[0] - p.grab[0] - app[0],
                p.start[1] - p.grab[1] - app[1],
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

/// Whether the open panel is a tool's not on the row (it is reached from the browser).
fn unpinned_tool_open(s: &State) -> bool {
    let PanelView::Tool(id) = panel_view(s) else {
        return false;
    };
    s.find_instance(id)
        .is_some_and(|i| !pins(s).contains(&i.tool.0))
}

/// All: opens or closes the tools browser, or closes an open tool that is not pinned (All
/// stands for it while it is open).
fn tap_all(s: &mut State) {
    if crate::pending_guides::defer_until_settled(s, tap_all) {
        return;
    }
    let open = !s.tools_open && !unpinned_tool_open(s);
    close_panels(s);
    s.tools_open = open;
}

/// Opens `cell` from the browser.
fn open_cell(s: &mut State, id: &str) {
    if id == MASKS_CELL {
        tap_masks(s);
    } else {
        tap_tool(s, &ToolId::new(id));
    }
}

/// The bottom row, above the `bottom` safe-area inset: the Stack cell ([`crate::stack_cell`]),
/// RAW settings for a raw photo (they belong to the photo, not to a stack position), the
/// pinned cells the place offers, then All. All stays put; the cells before it scroll.
/// The open tool (committed or pending) is highlighted, and tools already in that place carry a
/// small accent dot when not active (a pending tool not edited yet has none), as does Masks
/// while the place holds a mask. All is
/// highlighted while the browser is open or the open tool is not pinned. In the browser's edit
/// mode the pinned cells wiggle, and drag instead of opening ([`pin_drag`]). With no panel
/// open, a drag up on the row opens the last tool's panel ([`crate::pull_up_panel`]).
pub(crate) fn tool_bar(s: &State, eng: &Engine, rec: &EditRecord, bottom: f32) -> El {
    let place = place(s);
    let open = panel_view(s);
    let selected_tool = match open {
        PanelView::Tool(id) => s.find_instance(id).map(|i| &i.tool),
        _ => None,
    };
    let mut bar = row()
        .key("tools")
        .grow(1.0)
        .min_w(0.0)
        .h(TOOL_ROW_H)
        .gap(CELL_GAP)
        .px(ROW_PAD)
        .center_y();
    // The cells before the pins, by key: what the pins' drag geometry counts.
    let mut lead = Vec::new();
    if let Some(stack) = stack_cell(s) {
        lead.push("stack".to_string());
        bar = bar.child(pulls_up(stack));
    }
    if place == Place::Stack && rec.raw.is_some() {
        let active = open == PanelView::Raw;
        lead.push("tool-raw".to_string());
        bar = bar.child(pulls_up(
            tool_cell(
                s,
                "tool-raw".into(),
                "ui:raw",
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
            Cell::Masks => "tool-masks".to_string(),
            Cell::Tool(def) => format!("tool-{}", def.id),
        };
        let b = match *cell {
            Cell::Masks => {
                let b = tool_cell(s, key, icon_id, label, name, false);
                let masked = (place.entries(rec).iter())
                    .any(|e| matches!(e, prism_core::edit::StackEntry::Masked(_)));
                if masked {
                    b.child(in_use_dot("masks"))
                } else {
                    b
                }
            }
            Cell::Tool(def) => {
                let active = selected_tool == Some(&def.id);
                let in_place = !tool_instances(place.entries(rec), &def.id).is_empty();
                let b = tool_cell(s, key, icon_id, label, name, active);
                if in_place && !active {
                    b.child(in_use_dot(&def.id.0))
                } else {
                    b
                }
            }
        };
        bar = bar.child(if editing {
            editable_pin(s, b, name, id, i, n)
        } else {
            let id = id.clone();
            pulls_up(b.on_press(move |s: &mut State| open_cell(s, &id)))
        });
    }
    if editing {
        let widen = s.pin_drag.as_ref().is_some_and(PinDrag::widens_row);
        if widen {
            // The room the cells from the list cell's slot on shift into.
            bar = bar.child(el().key("pin-gap").size(TOOL_CELL_W, TOOL_CELL_H));
        }
        s.row_geom.set(row_geom(&lead, &shown, usize::from(widen)));
    }
    let all = tool_cell(
        s,
        "tool-all".into(),
        "ui:grid",
        "All",
        "All tools",
        s.tools_open || unpinned_tool_open(s),
    )
    .on_press(tap_all);
    // All stays at the trailing edge; the pins scroll before it. Every cell pulls the last
    // tool's panel up ([`pulls_up`]).
    let cells = row()
        .w_full()
        .h(TOOL_ROW_H)
        .center_y()
        .child(bar.scroll_x())
        .child(pulls_up(all));
    crate::bottom_row("tool-row", cells, bottom)
}

/// The row's [`RowGeom`] from the last layout, the `lead` cells (by key) before the `shown`
/// pins and `room` empty slots after them ([`PinDrag::widens_row`]). Its scroll is read from
/// where the first scrolling cell is drawn, so the view runs on each frame the row scrolls:
/// only in edit mode.
fn row_geom(lead: &[String], shown: &[String], room: usize) -> RowGeom {
    let first = lead.first().cloned().or_else(|| {
        shown.first().map(|id| match id.as_str() {
            MASKS_CELL => "tool-masks".to_string(),
            id => format!("tool-{id}"),
        })
    });
    let view = rune::memo::window_layout("tools").unwrap_or_default();
    let scroll = match first
        .as_deref()
        .map(|k| (rune::memo::layout(k), rune::memo::window_layout(k)))
    {
        Some((Some(at), Some(shown_at))) => at[0] - shown_at[0],
        _ => 0.0,
    };
    let panel_top = rune::memo::window_layout("panel-shell").map_or(view[1], |r| r[1]);
    RowGeom {
        x: view[0],
        y: view[1],
        w: view[2],
        scroll,
        lead: lead.len(),
        cells: lead.len() + shown.len() + room,
        panel_top,
    }
}

/// The dot of a tool-row cell whose tool (or the Masks cell, `masks`) is in use but not open.
pub(crate) fn in_use_dot(tool: &str) -> El {
    el().key(format!("in-stack-{tool}"))
        .size(8.0, 8.0)
        .radius(4.0)
        .absolute((TOOL_CELL_W + TOOL_ICON) * 0.5, 4.0)
        .fill(tok::accent(0, true))
        .a11y_hidden()
}

/// The tools browser: its header, then the category tabs over a grid of tools. In the photo's
/// stack its pencil switches edit mode: one list of the unpinned tools, which drag onto the
/// row to pin them, while the row's pinned cells wiggle and drag along it, or up here to unpin
/// them. A mask's adjustments have no edit mode: the row's pins are the photo's.
pub(crate) fn tools_panel(s: &State, eng: &Engine) -> PanelParts {
    let t = tok::theme(true);
    let editing = s.pins_editing;
    let unpinning = s
        .pin_drag
        .as_ref()
        .is_some_and(|p| p.lifted && matches!((p.from, p.over), (Source::Row(_), Over::Panel)));
    let title = match (editing, unpinning) {
        (_, true) => "Drop here to unpin",
        (true, false) => "Hold and drag tools to the row below",
        (false, false) => "Tools",
    };
    let mut header = row()
        .key("tools-header")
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
                if editing { "ui:check" } else { "ui:edit" },
                if editing { "Done" } else { "Edit pinned tools" },
            )
            .on_press(|s: &mut State| {
                if s.pins_editing {
                    end_pins_editing(s);
                } else {
                    s.pins_editing = true;
                }
            }),
        );
    }
    let body = if editing && place(s) == Place::Stack {
        unpinned_list(s, eng)
    } else {
        browser(s, eng)
    };
    PanelParts::new(header, body.key("panel-tools"))
}

/// The gap between the browser's cells.
const GRID_GAP: f32 = 4.0;

/// A grid of cells as wide as the panel: as many equal columns of at least a cell's width as
/// fit, each cell stretched to its column.
fn grid(key: &str) -> El {
    el().key(key.to_string())
        .w_full()
        .auto_fill_columns(TOOL_CELL_W)
        .gap(GRID_GAP)
}

/// The category tabs (a tab strip, the selected tab underlined) and the open tab's grid of
/// tools.
fn browser(s: &State, eng: &Engine) -> El {
    let offered = offered(s, eng);
    let tab = s
        .tools_tab
        .filter(|c| offered.iter().any(|x| x.category() == Some(*c)));
    let mut tabs = row().key("tools-tabs").h(TAB_H).child(category_tab(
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
    // The strip scrolls sideways over a hairline the underline sits on.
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
            tool_cell(s, format!("browse-{id}"), icon_id, label, name, false)
                .w_full()
                .on_press(move |s: &mut State| open_cell(s, &id)),
        );
    }
    col().w_full().gap(STACK_ROW_GAP).child(strip).child(cells)
}

/// A tab strip's height (a 48 pt touch target).
const TAB_H: f32 = 48.0;
/// The selected tab's underline.
const TAB_LINE_H: f32 = 2.5;

/// A tab of the browser's strip, for `category` (`None`: All). The selected one is underlined,
/// and its underline slides to the tab chosen next.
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
            el().key("tools-tab-line")
                .pin(Some(8.0), None, Some(8.0), Some(0.0))
                .h(TAB_LINE_H)
                .radius(TAB_LINE_H * 0.5)
                .fill(tok::accent(0, true))
                .matched("tools-tab-line")
                .matched_in_place()
                .matched_motion(MotionCurve::tween(0.2, Easing::EASE_OUT))
                .a11y_hidden(),
        );
    }
    tab
}

/// The edit mode's list: every unpinned tool the photo's stack offers, by name, without
/// categories. A cell drags onto the row to pin it there, or pins at the row's end on a tap.
fn unpinned_list(s: &State, eng: &Engine) -> El {
    let t = tok::theme(true);
    let pinned = pins(s);
    let n = shown_pins(s, eng).len();
    let mut cells: Vec<Cell> = offered(s, eng)
        .into_iter()
        .filter(|c| !pinned.iter().any(|p| p == c.id()))
        .collect();
    // By the label the cell shows, then the full name.
    cells.sort_by_key(|c| {
        let (_, label, name) = c.look();
        (label.to_lowercase(), name.to_lowercase())
    });
    if cells.is_empty() {
        return col().w_full().pt(STACK_ROW_GAP).child(
            text("Every tool is pinned. Drag one up here to unpin it.")
                .key("tools-all-pinned")
                .font(type_::BODY)
                .color(t.text_secondary),
        );
    }
    let mut list = grid("tools-unpinned");
    for cell in cells {
        let (icon_id, label, name) = cell.look();
        let id = cell.id();
        let look = tool_cell(s, "look".into(), icon_id, label, name, false);
        let pin = id.to_string();
        let cell = draggable(
            s,
            format!("browse-{id}"),
            look,
            format!("Pin {name} to the tool row"),
            id,
            Source::List,
            n,
        );
        list = list.child(cell.w_full().role("button").on_press(move |s: &mut State| {
            if s.pin_press_skip.take().as_deref() != Some(pin.as_str()) {
                pin_at(s, &pin, n);
            }
        }));
    }
    col().w_full().pt(STACK_ROW_GAP).child(list)
}

#[cfg(test)]
#[path = "tool_row_tests.rs"]
mod tests;
