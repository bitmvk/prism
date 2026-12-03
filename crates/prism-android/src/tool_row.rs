//! The editor's bottom row and the tools browser behind its More cell, like Snapseed: the row
//! shows RAW (for a raw photo), then the user's pinned tools in their order, scrolling sideways,
//! then More. More opens the tools browser in the bottom panel: tabs All and one per
//! [`Category`] that has tools, each a grid of the tools the place being edited offers. A tool
//! opens from there and can be pinned or unpinned; the browser's edit mode reorders the pinned
//! tools by dragging. Pins are an app preference ([`crate::settings`]), not part of an edit.

use crate::{
    DragId, PANEL_HEADER_H, PanelView, Place, STACK_ROW_GAP, State, TOOL_CELL_H, TOOL_CELL_W,
    TOOL_ICON, TOOL_ROW_H, addable, close_panels, entry_button, entry_name, entry_row, icon,
    panel_button, panel_content_transition, panel_view, pill_button, place, reorder_handle,
    reorder_row, tap_masks, tap_raw, tap_tool, tool_cell, tool_instances, uniform_pitches,
};
use prism_core::Engine;
use prism_core::edit::EditRecord;
use prism_core::tool::{Category, ToolDef, ToolId};
use rune::tok::{self, type_};
use rune::{Color, El, col, el, row, text};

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

/// Whether the editor offers the cell `id` anywhere (false for tools not installed).
fn known(eng: &Engine, id: &str) -> bool {
    id == MASKS_CELL || eng.registry().tool(&ToolId::new(id)).is_some_and(addable)
}

/// [`pins`] without ids the editor does not offer anywhere: what the pins list shows.
fn known_pins(s: &State, eng: &Engine) -> Vec<String> {
    pins(s).into_iter().filter(|id| known(eng, id)).collect()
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

/// Moves the pin at `from` of the known pins to `to`. Unknown ids keep their slots in the
/// stored list; the known ones fill the others in their new order.
fn move_pin(s: &mut State, from: usize, to: usize) {
    let Some(eng) = s.engine.clone() else { return };
    let mut moved = known_pins(s, &eng);
    if from >= moved.len() {
        return;
    }
    let id = moved.remove(from);
    moved.insert(to.min(moved.len()), id);
    let mut moved = moved.into_iter();
    let p = pins(s)
        .into_iter()
        .map(|id| {
            if known(&eng, &id) {
                moved.next().unwrap_or(id)
            } else {
                id
            }
        })
        .collect();
    save_pins(s, p);
}

/// Whether the open panel is a tool's not on the row (it is reached from the browser).
fn unpinned_tool_open(s: &State) -> bool {
    let PanelView::Tool(id) = panel_view(s) else {
        return false;
    };
    s.find_instance(id)
        .is_some_and(|i| !pins(s).iter().any(|p| *p == i.tool.0))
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

/// The bottom row, above the `bottom` safe-area inset: RAW settings first for a raw photo
/// (they belong to the photo, not to a stack position), the pinned cells the place offers,
/// then More. The open tool (committed or pending) is highlighted, and tools already in that
/// place carry a small accent dot when not active (a pending tool not edited yet has none).
/// More is highlighted while the browser is open or the open tool is not pinned.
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
        .gap(2.0)
        .px(4.0)
        .center_y();
    if place == Place::Stack && rec.raw.is_some() {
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
    for id in pins(s) {
        let Some(cell) = offered.iter().find(|c| c.id() == id) else {
            continue;
        };
        let (icon_id, label, name) = cell.look();
        let b = match *cell {
            Cell::Masks => tool_cell(
                s,
                "tool-masks".into(),
                icon_id,
                label,
                name,
                open == PanelView::Masks,
            )
            .on_press(tap_masks),
            Cell::Tool(def) => {
                let active = selected_tool == Some(&def.id);
                let in_place = !tool_instances(place.entries(rec), &def.id).is_empty();
                let tool = def.id.clone();
                let b = tool_cell(s, format!("tool-{}", def.id), icon_id, label, name, active)
                    .on_press(move |s: &mut State| tap_tool(s, &tool));
                if in_place && !active {
                    b.child(in_use_dot(&def.id))
                } else {
                    b
                }
            }
        };
        bar = bar.child(b);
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
    // More stays at the trailing edge; the pins scroll beside it.
    let cells = row()
        .w_full()
        .h(TOOL_ROW_H)
        .center_y()
        .child(bar.scroll_x())
        .child(more);
    crate::bottom_row("tool-row", cells, bottom)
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

/// The tools browser: its header (with the button switching to the pins' edit mode), then the
/// category tabs over a grid of tools, or the pinned tools as a reorderable list.
pub(crate) fn tools_panel(s: &State, eng: &Engine) -> El {
    let t = tok::theme(true);
    let editing = s.pins_editing;
    let header = row()
        .key("tools-header")
        .w_full()
        .h(PANEL_HEADER_H)
        .center_y()
        .child(
            text(if editing {
                "Pinned · drag to reorder"
            } else {
                "Tools"
            })
            .font(type_::SECTION)
            .color(t.text_secondary)
            .grow(1.0),
        )
        .child(
            panel_button(
                s,
                "pins-edit".into(),
                if editing { "ui:check" } else { "ui:edit" },
                if editing { "Done" } else { "Edit pinned tools" },
            )
            .on_press(|s: &mut State| {
                s.pins_editing = !s.pins_editing;
                s.stack_drag = None;
            }),
        );
    let body = if editing {
        pins_list(s, eng)
    } else {
        browser(s, eng)
    };
    panel_content_transition(
        col()
            .key("panel-tools")
            .w_full()
            .gap(STACK_ROW_GAP)
            .child(header)
            .child(body),
    )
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
        grid = grid.child(browse_cell(s, cell, pinned.iter().any(|p| p == cell.id())));
    }
    col().w_full().gap(4.0).child(tabs.scroll_x()).child(grid)
}

/// One tool of the browser's grid: tapping it opens the tool, the button under it pins or
/// unpins it.
fn browse_cell(s: &State, cell: &Cell, pinned: bool) -> El {
    let t = tok::theme(true);
    let (icon_id, label, name) = cell.look();
    let id = cell.id().to_string();
    let open_id = id.clone();
    let pin = el()
        .key(format!("pin-{id}"))
        .size(TOOL_CELL_W, 28.0)
        .radius(8.0)
        .center()
        .fill(if pinned {
            t.control_off
        } else {
            Color::TRANSPARENT
        })
        .hover(t.hover)
        .press(t.press)
        .role("switch")
        .checked(pinned)
        .label(format!("Pin {name} to the tool row"))
        .child(
            icon(s, if pinned { "ui:pin" } else { "ui:pin-off" }, 14.0).opacity(if pinned {
                1.0
            } else {
                0.55
            }),
        )
        .on_press(move |s: &mut State| toggle_pin(s, &id));
    col()
        .w(TOOL_CELL_W)
        .h(TOOL_CELL_H + 28.0)
        .items_center()
        .child(
            tool_cell(s, format!("browse-{open_id}"), icon_id, label, name, false)
                .on_press(move |s: &mut State| open_cell(s, &open_id)),
        )
        .child(pin)
}

/// The pinned tools in row order, each with a drag handle and an unpin button.
fn pins_list(s: &State, eng: &Engine) -> El {
    let t = tok::theme(true);
    let pins = known_pins(s, eng);
    let n = pins.len();
    let mut list = col().key("pins-list").w_full().gap(STACK_ROW_GAP);
    if n == 0 {
        return list.child(
            text("No pinned tools. Pin tools from the browser to keep them in the row.")
                .font(type_::BODY)
                .color(t.text_secondary)
                .wrap(),
        );
    }
    let drag = s.stack_drag.filter(|d| matches!(d.id, DragId::Pin(_)));
    for (i, id) in pins.iter().enumerate() {
        let (icon_id, name) = if id == MASKS_CELL {
            ("ui:mask".to_string(), "Masks".to_string())
        } else {
            let def = eng.registry().tool(&ToolId::new(id));
            (
                id.clone(),
                def.map_or_else(|| id.clone(), |d| d.name.clone()),
            )
        };
        let handle = reorder_handle(
            drag,
            DragId::Pin(i),
            i,
            n - 1,
            uniform_pitches(n),
            &name,
            move |s, to| move_pin(s, i, to),
        );
        let unpin = id.clone();
        let r = entry_row(format!("pinned-{id}"), false)
            .child(handle)
            .child(icon(s, &icon_id, 20.0))
            .child(entry_name(name.clone(), true))
            .child(
                entry_button(
                    s,
                    format!("unpin-{id}"),
                    "ui:remove",
                    &format!("Unpin {name}"),
                )
                .on_press(move |s: &mut State| toggle_pin(s, &unpin)),
            );
        list = list.child(reorder_row(drag, DragId::Pin(i), i, n, r));
    }
    list
}

#[cfg(test)]
#[path = "tool_row_tests.rs"]
mod tests;
