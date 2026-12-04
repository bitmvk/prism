//! The editor's bottom row and the tools browser behind its More cell, like Snapseed: the row
//! shows the stack's cell, then RAW (for a raw photo) and the user's pinned tools in their
//! order, scrolling sideways, then More. More opens the tools browser in the bottom panel: tabs
//! All and one per [`Category`] that has tools, each a grid of the tools the place being edited
//! offers. A tool opens from there. The browser's edit mode (its pencil) shows a pin button under
//! each tool, and makes the row's pinned cells wiggle: a long press lifts one, and dragging
//! moves it along the row, which scrolls by itself near its ends. Pins are an app preference
//! ([`crate::settings`]), not part of an edit; every change is saved as it is made.

use crate::{
    PANEL_HEADER_H, PanelParts, PanelView, Place, STACK_ROW_GAP, State, TOOL_CELL_H, TOOL_CELL_W,
    TOOL_ICON, TOOL_ROW_H, addable, close_panels, icon, panel_button, panel_view, pill_button,
    place, tap_masks, tap_raw, tap_stack, tap_tool, tool_cell, tool_instances,
};
use prism_core::Engine;
use prism_core::edit::EditRecord;
use prism_core::tool::{Category, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{
    Anim, Beat, Color, Curve as MotionCurve, Drag, Easing, El, Phase, Sequence, Shadow, Tx, col,
    el, row, text,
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
/// The browser's pin button: its drawn chip, and its touch target.
const PIN_CHIP_H: f32 = 28.0;
const PIN_TARGET_H: f32 = 48.0;
/// A lifted cell's scale: with its shadow it stays inside the row's height, which clips it.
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
pub(crate) const DEFAULT_PINS: [&str; 13] = [
    "builtin.geometry",
    "builtin.white_balance",
    "builtin.basic",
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

/// Leaves the browser's edit mode: the row's cells stop wiggling, and a drag in progress is
/// dropped (the order is saved as each move lands).
pub(crate) fn end_pins_editing(s: &mut State) {
    s.pins_editing = false;
    s.pin_drag = None;
}

/// Whether the row's pinned cells are in edit mode: the browser is open in its edit mode.
fn editing(s: &State) -> bool {
    s.pins_editing && panel_view(s) == PanelView::Tools
}

/// Where the row's scrolling cells are, from the last layout: the viewport's left edge and
/// width in window points, how far it is scrolled, and how many cells come before the pins
/// (RAW).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct RowGeom {
    x: f32,
    w: f32,
    scroll: f32,
    lead: usize,
    cells: usize,
}

impl RowGeom {
    /// The farthest the row scrolls.
    fn max_scroll(&self) -> f32 {
        let content = ROW_PAD * 2.0 + self.cells as f32 * CELL_PITCH - CELL_GAP;
        (content - self.w).max(0.0)
    }

    /// The window x of the left edge of scrolling cell `i` (RAW and pins), scrolled `scroll`.
    fn cell_x(&self, i: usize, scroll: f32) -> f32 {
        self.x + ROW_PAD + i as f32 * CELL_PITCH - scroll
    }
}

/// A press on the row's pinned cell `from` in edit mode ([`State::pin_drag`]).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PinDrag {
    from: usize,
    /// The slot it would land in now.
    to: usize,
    /// It lifted (the finger rested).
    lifted: bool,
    /// The finger moved before it lifted: it pans the row, and the cell never lifts.
    panning: bool,
    /// The finger's travel since the press.
    dx: f32,
    /// Where the finger pressed in the cell.
    grab: f32,
    /// The row's scroll at the press, and now.
    scroll0: f32,
    scroll: f32,
    /// An edge tick is due ([`EDGE_TICK`]).
    ticking: bool,
    /// How many pins the row showed at the press: a change drops the drag.
    pins: usize,
}

impl PinDrag {
    /// How far the lifted cell is from its slot: the finger's travel plus the row's scrolling.
    fn offset(&self) -> f32 {
        self.dx + self.scroll - self.scroll0
    }
}

/// The edit mode's handler of the row's pinned cell `index` of `n`: a press waits
/// [`LIFT_AFTER`] and lifts the cell, unless the finger moves first, which pans the row (the
/// cell's drag owns the touch, so that pan follows the finger without a fling). A lifted cell
/// follows the finger, the others make room, the row scrolls while the finger is near an end
/// with more cells that way, and the release moves the pin there, unless the pins changed
/// meanwhile.
fn pin_drag(s: &mut State, d: &mut Drag, tx: &mut Tx, index: usize, n: usize) {
    let geom = s.row_geom.get();
    match d.phase {
        Phase::Down => {
            s.pin_drag = Some(PinDrag {
                from: index,
                to: index,
                lifted: false,
                panning: false,
                dx: 0.0,
                grab: d.start_x,
                scroll0: geom.scroll,
                scroll: geom.scroll,
                ticking: false,
                pins: n,
            });
            tx.drag_repeat_after(LIFT_AFTER);
        }
        Phase::Move => {
            let Some(mut p) = s.pin_drag.filter(|p| p.from == index) else {
                return;
            };
            if !tx.drag_repeat() {
                p.dx = d.dx;
            }
            if !p.lifted {
                if p.panning || p.dx.abs() >= LIFT_SLOP || d.dy.abs() >= LIFT_SLOP {
                    // Not a long press: the finger pans the row, as on any other cell.
                    p.panning = true;
                    let scroll = (p.scroll0 - p.dx).clamp(0.0, geom.max_scroll());
                    if scroll != p.scroll {
                        p.scroll = scroll;
                        tx.scroll_to_x("tools", scroll);
                    }
                } else if tx.drag_repeat() {
                    p.lifted = true;
                    tx.animated();
                }
                s.pin_drag = Some(p);
                return;
            }
            // Near an end with more cells past it, the row scrolls on by itself, a step per
            // tick.
            let finger = geom.cell_x(geom.lead + index, p.scroll0) + p.grab + p.dx;
            let step = if finger < geom.x + EDGE_ZONE {
                -EDGE_STEP
            } else if finger > geom.x + geom.w - EDGE_ZONE {
                EDGE_STEP
            } else {
                0.0
            };
            let next = |from: f32| (from + step).clamp(0.0, geom.max_scroll());
            if tx.drag_repeat() {
                // This is the tick: step, and keep ticking while there's more row that way.
                p.ticking = false;
                let scroll = next(p.scroll);
                if scroll != p.scroll {
                    p.scroll = scroll;
                    tx.scroll_to_x("tools", scroll);
                }
            }
            // A hand move only starts the ticks; it never steps itself.
            if !p.ticking && next(p.scroll) != p.scroll {
                p.ticking = true;
                tx.drag_repeat_after(EDGE_TICK);
            }
            let slots = (p.offset() / CELL_PITCH).round() as isize;
            p.to = (index as isize + slots).clamp(0, n.saturating_sub(1) as isize) as usize;
            s.pin_drag = Some(p);
            tx.animated();
        }
        Phase::Up => {
            tx.animated();
            if let Some(p) = s.pin_drag.take()
                && p.lifted
                && !d.cancelled()
                && p.from == index
                && p.pins == n
                && p.to != p.from
            {
                move_pin(s, p.from, p.to);
            }
        }
    }
}

/// The row's pinned cell `index` of `n` in edit mode: it wiggles, or while lifted floats over
/// the row under the finger; the others make room for it.
fn editable_pin(s: &State, cell: El, index: usize, n: usize) -> El {
    let cell = cell.on_drag(move |s: &mut State, d: &mut Drag, tx| pin_drag(s, d, tx, index, n));
    match s.pin_drag.filter(|p| p.lifted) {
        Some(p) if p.from == index => cell
            .scale(LIFT_SCALE)
            .fill(tok::theme(true).control_off)
            .offset(p.offset(), 0.0)
            .offset_motion(Anim::INSTANT)
            .paint_order(10)
            // Small enough to stay inside the row, whose height clips it.
            .box_shadow(Shadow {
                blur: 2.0,
                y: 0.5,
                color: Color::BLACK.alpha(0.6),
                ..Shadow::default()
            }),
        lifted => {
            let shift = lifted.map_or(0.0, |p| {
                if p.from < index && index <= p.to {
                    -CELL_PITCH
                } else if p.to <= index && index < p.from {
                    CELL_PITCH
                } else {
                    0.0
                }
            });
            let beats = if index.is_multiple_of(2) {
                WIGGLE
            } else {
                WIGGLE_MIRRORED
            };
            cell.sequence(Sequence::new(beats).repeating())
                .offset(shift, 0.0)
                .offset_motion(MotionCurve::tween(0.18, Easing::EASE_OUT))
        }
    }
}

/// Whether the open panel is a tool's not on the row (it is reached from the browser).
fn unpinned_tool_open(s: &State) -> bool {
    let PanelView::Tool(id) = panel_view(s) else {
        return false;
    };
    s.find_instance(id)
        .is_some_and(|i| !pins(s).contains(&i.tool.0))
}

/// More: opens or closes the tools browser, or closes an open tool that is not pinned (More
/// stands for it while it is open).
fn tap_more(s: &mut State) {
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

/// The bottom row, above the `bottom` safe-area inset: the stack's cell, RAW settings for a
/// raw photo (they belong to the photo, not to a stack position), the pinned cells the place
/// offers, then More. The open tool (committed or pending) is highlighted, and tools already in
/// that place carry a small accent dot when not active (a pending tool not edited yet has none).
/// More is highlighted while the browser is open or the open tool is not pinned. In the
/// browser's edit mode the pinned cells wiggle and reorder instead of opening ([`pin_drag`]).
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
    let lead = usize::from(place == Place::Stack && rec.raw.is_some());
    if lead == 1 {
        let active = open == PanelView::Raw;
        bar = bar.child(
            tool_cell(
                s,
                "tool-raw".into(),
                "ui:raw",
                "RAW",
                "RAW settings",
                active,
            )
            .on_press(tap_raw),
        );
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
        let b = match *cell {
            Cell::Masks => {
                let b = tool_cell(s, "tool-masks".into(), icon_id, label, name, false);
                if editing { b } else { b.on_press(tap_masks) }
            }
            Cell::Tool(def) => {
                let active = selected_tool == Some(&def.id);
                let in_place = !tool_instances(place.entries(rec), &def.id).is_empty();
                let tool = def.id.clone();
                let b = tool_cell(s, format!("tool-{}", def.id), icon_id, label, name, active);
                let b = if editing {
                    b
                } else {
                    b.on_press(move |s: &mut State| tap_tool(s, &tool))
                };
                if in_place && !active {
                    b.child(in_use_dot(&def.id))
                } else {
                    b
                }
            }
        };
        bar = bar.child(if editing { editable_pin(s, b, i, n) } else { b });
    }
    if editing {
        s.row_geom.set(row_geom(lead, &shown));
    }
    let more = tool_cell(
        s,
        "tool-more".into(),
        "ui:grid",
        "More",
        "All tools",
        s.tools_open || unpinned_tool_open(s),
    )
    .on_press(tap_more);
    // The stack stays at the leading edge and More at the trailing one; the pins scroll
    // between them.
    let stack_name = match place {
        Place::Stack => "Edit stack",
        Place::Mask(_) => "Adjustments",
    };
    let stack = tool_cell(
        s,
        "stack".into(),
        "ui:stack",
        "Stack",
        stack_name,
        s.show_stack,
    )
    .on_press(tap_stack);
    let cells = row()
        .w_full()
        .h(TOOL_ROW_H)
        .center_y()
        .child(stack)
        .child(bar.scroll_x())
        .child(more);
    crate::bottom_row("tool-row", cells, bottom)
}

/// The row's [`RowGeom`] from the last layout, `lead` cells before the `shown` pins. Its scroll
/// is read from where the first scrolling cell is drawn, so the view runs on each frame the row
/// scrolls: only in edit mode.
fn row_geom(lead: usize, shown: &[String]) -> RowGeom {
    let first = if lead > 0 {
        "tool-raw".to_string()
    } else {
        match shown.first() {
            Some(id) if id == MASKS_CELL => "tool-masks".to_string(),
            Some(id) => format!("tool-{id}"),
            None => return RowGeom::default(),
        }
    };
    let view = rune::memo::layout("tools").unwrap_or_default();
    let scroll = match (
        rune::memo::layout(&first),
        rune::memo::window_layout(&first),
    ) {
        (Some(at), Some(shown_at)) => at[0] - shown_at[0],
        _ => 0.0,
    };
    RowGeom {
        x: view[0],
        w: view[2],
        scroll,
        lead,
        cells: lead + shown.len(),
    }
}

/// The dot of a tool-row cell whose tool is in use but not open.
pub(crate) fn in_use_dot(tool: &ToolId) -> El {
    el().key(format!("in-stack-{tool}"))
        .size(8.0, 8.0)
        .radius(4.0)
        .absolute((TOOL_CELL_W + TOOL_ICON) * 0.5, 4.0)
        .fill(tok::accent(0, true))
        .a11y_hidden()
}

/// The tools browser: its header (with the pencil switching edit mode, where each tool shows a
/// pin button and the row's pinned cells reorder), then the category tabs over a grid of tools.
pub(crate) fn tools_panel(s: &State, eng: &Engine) -> PanelParts {
    let t = tok::theme(true);
    let editing = s.pins_editing;
    let header = row()
        .key("tools-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(if editing {
                "Pin tools · hold and drag them below"
            } else {
                "Tools"
            })
            .font(type_::SECTION)
            .color(t.text_secondary)
            .grow(1.0)
            .min_w(0.0)
            .truncate(),
        )
        .child(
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
    PanelParts::new(header, browser(s, eng).key("panel-tools"))
}

/// The category tabs and the open tab's grid of tools.
fn browser(s: &State, eng: &Engine) -> El {
    let offered = offered(s, eng);
    let pinned = pins(s);
    let tab = s
        .tools_tab
        .filter(|c| offered.iter().any(|x| x.category() == Some(*c)));
    let mut tabs = row().key("tools-tabs").w_full().gap(6.0).child(
        pill_button("tools-tab-all".into(), "All", tab.is_none())
            .on_press(|s: &mut State| s.tools_tab = None),
    );
    for c in CATEGORIES {
        if offered.iter().any(|x| x.category() == Some(c)) {
            tabs = tabs.child(
                pill_button(
                    format!("tools-tab-{}", category_label(c)),
                    category_label(c),
                    tab == Some(c),
                )
                .on_press(move |s: &mut State| s.tools_tab = Some(c)),
            );
        }
    }
    let mut grid = row().key("tools-grid").w_full().gap(4.0).flex_wrap();
    for cell in offered
        .iter()
        .filter(|c| tab.is_none() || c.category() == tab)
    {
        let pin = s
            .pins_editing
            .then(|| pinned.iter().any(|p| p == cell.id()));
        grid = grid.child(browse_cell(s, cell, pin));
    }
    col()
        .w_full()
        .gap(4.0)
        .pt(STACK_ROW_GAP)
        .child(tabs.scroll_x())
        .child(grid)
}

/// One tool of the browser's grid: tapping it opens the tool. In edit mode (`pinned` is
/// whether it is pinned) the button under it pins or unpins it.
fn browse_cell(s: &State, cell: &Cell, pinned: Option<bool>) -> El {
    let t = tok::theme(true);
    let (icon_id, label, name) = cell.look();
    let id = cell.id().to_string();
    let open_id = id.clone();
    let cell_el = tool_cell(s, format!("browse-{open_id}"), icon_id, label, name, false)
        .on_press(move |s: &mut State| open_cell(s, &open_id));
    let Some(pinned) = pinned else {
        return cell_el;
    };
    // A 48 pt tall target around the drawn 28 pt chip.
    let chip = el()
        .size(TOOL_CELL_W, PIN_CHIP_H)
        .radius(8.0)
        .center()
        .fill(if pinned {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .child(
            icon(s, if pinned { "ui:pin" } else { "ui:pin-off" }, 14.0).opacity(if pinned {
                1.0
            } else {
                0.55
            }),
        );
    let pin = el()
        .key(format!("pin-{id}"))
        .size(TOOL_CELL_W, PIN_TARGET_H)
        .radius(8.0)
        .center()
        .hover(t.hover)
        .press(t.press)
        .role("switch")
        .checked(pinned)
        .label(format!("Pin {name} to the tool row"))
        .child(chip)
        .on_press(move |s: &mut State| toggle_pin(s, &id));
    col()
        .w(TOOL_CELL_W)
        .h(TOOL_CELL_H + PIN_TARGET_H)
        .items_center()
        .child(cell_el)
        .child(pin)
}

#[cfg(test)]
#[path = "tool_row_tests.rs"]
mod tests;
