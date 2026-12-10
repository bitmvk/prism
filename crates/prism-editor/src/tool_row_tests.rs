//! Headless tests of the tool row, the tools browser, and the pins.

use super::{DEFAULT_PINS, MASKS_CELL, Over, Source, move_pin, pins, toggle_pin};
use crate::app_data::AppData;
use crate::masks::tests::{Rt, settled};
use crate::tests::{
    close_panel, element_rect, idle, open_via, opened, photo_png2, pull_up, settle, tap,
    toggle_stack,
};
use crate::{PanelView, State, panel_view};
use rune::Runtime;

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// The tool row's cells, left to right, by key.
fn row_keys(rt: &Runtime<State>) -> Vec<String> {
    let row = element_rect(rt, "tools");
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.as_deref()?;
            let cell =
                key.starts_with("tool-builtin.") || ["tool-masks", "tool-raw"].contains(&key);
            // Where layout puts it (`target`), not where an animation shows it now.
            (cell && e.target[1] >= row[1] - 1.0).then(|| (e.target[0], key.to_string()))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    // All sits outside the scrolling pins, at the end.
    let all = has(rt, "tool-all").then(|| "tool-all".to_string());
    cells.into_iter().map(|(_, k)| k).chain(all).collect()
}

fn default_row() -> Vec<String> {
    DEFAULT_PINS
        .iter()
        .map(|p| format!("tool-{p}"))
        .chain(["tool-all".to_string()])
        .collect()
}

/// Ids of the browser's cells (its grid, or edit mode's list), in reading order.
fn grid_keys(rt: &Rt) -> Vec<String> {
    let mut cells: Vec<([f32; 2], String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let id = e.key.as_deref()?.strip_prefix("browse-")?;
            Some(([e.rect[1], e.rect[0]], id.to_string()))
        })
        .collect();
    cells.sort_by(|a, b| a.0[0].total_cmp(&b.0[0]).then(a.0[1].total_cmp(&b.0[1])));
    cells.into_iter().map(|(_, k)| k).collect()
}

/// A fresh folder for the app's stored data.
fn temp_dir(tag: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "prism-pins-{tag}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_row_shows_the_default_pins_then_all() {
    let rt = opened();
    assert_eq!(row_keys(&rt), default_row());
    let all = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("tool-all"))
        .unwrap();
    assert_eq!(all.label.as_deref(), Some("All tools"));
}

/// The tab strip's selected tab: the one whose underline shows, which sits along its bottom.
fn selected_tab(rt: &Rt) -> String {
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("tools-tab-line") && !e.exiting)
        .expect("an underline");
    let tab = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .find(|e| {
            e.key
                .as_deref()
                .is_some_and(|k| k.starts_with("tools-tab-") && k != "tools-tab-line")
                && line.path.starts_with(&format!("{}/", e.path))
        })
        .expect("the underlined tab");
    let (l, t) = (line.target, tab.target);
    assert!(
        (l[1] + l[3] - (t[1] + t[3])).abs() < 0.5 && l[0] >= t[0] && l[0] + l[2] <= t[0] + t[2],
        "the underline {l:?} runs along the bottom of {t:?}"
    );
    tab.key.unwrap()
}

#[test]
fn all_opens_the_browser_by_category_and_opens_tools_from_it() {
    let mut rt = opened();
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    settled(&mut rt);

    // A tab strip, All underlined: every tool, Masks among them, in the row's order.
    assert_eq!(selected_tab(&rt), "tools-tab-all");
    assert_eq!(grid_keys(&rt), DEFAULT_PINS);
    for tab in [
        "tools-tab-all",
        "tools-tab-Light",
        "tools-tab-Color",
        "tools-tab-Effects",
        "tools-tab-Detail",
        "tools-tab-Geometry",
        "tools-tab-Masking",
    ] {
        assert!(has(&rt, tab), "{tab}");
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(tab))
            .unwrap();
        assert_eq!(e.role, "tab", "{tab}");
    }
    assert!(!has(&rt, "tools-tab-Optics"), "no tab without tools");

    tap(&mut rt, "tools-tab-Color");
    assert_eq!(selected_tab(&rt), "tools-tab-Color");
    assert_eq!(
        grid_keys(&rt),
        [
            "builtin.white_balance",
            "builtin.hsl",
            "builtin.color_grading",
            "builtin.channel_mixer",
            "builtin.gradient_map",
            "builtin.lut",
        ]
    );
    tap(&mut rt, "tools-tab-Masking");
    assert_eq!(grid_keys(&rt), [MASKS_CELL]);
    tap(&mut rt, "tools-tab-Light");
    assert_eq!(grid_keys(&rt), ["builtin.tone", "builtin.presence", "builtin.tone_curve"]);

    // Opening a tool closes the browser and opens its panel.
    tap(&mut rt, "browse-builtin.tone_curve");
    match panel_view(&rt.state) {
        PanelView::Tool(id) => assert_eq!(
            rt.state.find_instance(id).unwrap().tool.0,
            "builtin.tone_curve"
        ),
        v => panic!("expected the Tone Curve panel, got {v:?}"),
    }
    assert!(!rt.state.tools_open);

    // All toggles the browser.
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    // Masks opens from the browser too.
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Masking");
    tap(&mut rt, "browse-masks");
    assert!(rt.state.masks.open(), "it enters Mask mode");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn the_selected_tabs_underline_slides_to_the_next_tab() {
    let mut rt = opened();
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    let from = element_rect(&rt, "tools-tab-line");
    tap(&mut rt, "tools-tab-Effects");
    // A frame in, the underline is still on its way from All to Effects.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("tools-tab-line") && !e.exiting)
        .unwrap();
    assert!(
        line.rect[0] > from[0] + 0.5 && line.rect[0] < line.target[0] - 0.5,
        "sliding: drawn at {:?}, from {from:?} to {:?}",
        line.rect,
        line.target
    );
    settled(&mut rt);
    assert_eq!(selected_tab(&rt), "tools-tab-Effects");
}

#[test]
fn the_browsers_cells_fill_the_panels_width_evenly() {
    let mut rt = opened();
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    let panel = element_rect(&rt, "panel-tools");
    let cells: Vec<[f32; 4]> = grid_keys(&rt)
        .iter()
        .map(|id| element_rect(&rt, &format!("browse-{id}")))
        .collect();
    let first_row: Vec<&[f32; 4]> = cells.iter().filter(|c| c[1] == cells[0][1]).collect();
    assert!(first_row.len() >= 5, "{} columns", first_row.len());
    let w = first_row[0][2];
    assert!(w > super::TOOL_CELL_W, "cells stretch: {w}");
    for c in &first_row {
        assert!((c[2] - w).abs() < 0.5, "even widths: {first_row:?}");
    }
    let last = first_row.last().unwrap();
    assert!(
        (first_row[0][0] - panel[0]).abs() < 0.5,
        "from the left edge"
    );
    assert!(
        (last[0] + last[2] - (panel[0] + panel[2])).abs() < 0.5,
        "to the right edge: {last:?} in {panel:?}"
    );
}

/// Whether the row's cell `key` wiggles: over a few frames it is drawn turned (its upright
/// bounding box wider than its layout box).
fn wiggles(rt: &mut Rt, key: &str) -> bool {
    let mut turned = false;
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        let e = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
            .unwrap_or_else(|| panic!("no element `{key}`"));
        turned |= e.rect[2] > e.target[2] + 0.5;
    }
    turned
}

/// The centre of the element keyed `key`.
fn centre(rt: &Rt, key: &str) -> (f32, f32) {
    let r = element_rect(rt, key);
    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
}

/// Scrolls the row back to its start (opening the browser from All may have scrolled it).
fn scroll_row_home(rt: &mut Rt) {
    let (x, y) = centre(rt, "tools");
    rt.wheel_xy(x, y, 2000.0, 0.0);
    rt.frame(1.0);
}

/// Steps frames until the row's wiggle has cooled down.
fn calm(rt: &mut Rt) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
}

/// Opens the browser in edit mode, the row scrolled to its start.
fn edit_pins(rt: &mut Rt) {
    tap(rt, "tool-all");
    settled(rt);
    tap(rt, "pins-edit");
    assert!(rt.state.pins_editing);
    scroll_row_home(rt);
}

/// The lifted cell floating under the finger.
fn ghost(rt: &Rt) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("pin-ghost") && !e.exiting)
}

/// Presses the cell `key` (of the row or the edit mode's list) and rests until it lifts.
fn lift(rt: &mut Rt, key: &str) -> (f32, f32) {
    let (x, y) = centre(rt, key);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.pin_drag.as_ref().is_some_and(|p| p.lifted),
        "{key} lifted: {:?}",
        rt.state.pin_drag
    );
    // It shows lifted: a bigger cell under the finger, and nothing left in its place.
    let g = ghost(rt).expect("the lifted cell");
    assert!(g.scale > 1.005, "drawn lifted: {g:?}");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let g = ghost(rt).unwrap();
    assert!(
        (g.rect[0] + g.rect[2] * 0.5 - x).abs() < 4.0
            && (g.rect[1] + g.rect[3] * 0.5 - y).abs() < 4.0,
        "under the finger at ({x}, {y}): {:?}",
        g.rect
    );
    let inside = format!("{}/", element(rt, key).path);
    assert!(
        !rt.elements()
            .iter()
            .any(|e| !e.exiting && e.path.starts_with(&inside) && e.key.as_deref() == Some("look")),
        "{key} left its slot empty"
    );
    (x, y)
}

fn element(rt: &Rt, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
}

/// Moves the finger from `(x, y)` to `(x1, y1)` in `steps` frames.
fn glide(rt: &mut Rt, (x, y): (f32, f32), (x1, y1): (f32, f32), steps: usize) {
    for i in 1..=steps {
        let f = i as f32 / steps as f32;
        rt.pointer_move(x + (x1 - x) * f, y + (y1 - y) * f);
        rt.frame(1.0 / 60.0);
    }
}

/// Where the drag is over.
fn over(rt: &Rt) -> Option<Over> {
    rt.state.pin_drag.as_ref().map(|p| p.over)
}

#[test]
fn edit_mode_lists_the_unpinned_tools_by_name_and_wiggles_the_rows_pins() {
    let dir = temp_dir("edit");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir));
    for id in ["builtin.vignette", "builtin.grain", "builtin.tone"] {
        rt.update(|s, _| toggle_pin(s, id));
    }
    rt.frame(1.0 / 60.0);

    // Outside edit mode the browser shows every tool by category, and the row is still.
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    assert!(has(&rt, "browse-builtin.hsl"));
    assert!(!wiggles(&mut rt, "tool-builtin.hsl"));

    // The pencil: no tabs, one list of the unpinned tools by name; the pinned cells wiggle
    // (not RAW's, the stack's or All's).
    tap(&mut rt, "pins-edit");
    settled(&mut rt);
    assert!(!has(&rt, "tools-tabs"));
    assert_eq!(
        grid_keys(&rt),
        ["builtin.grain", "builtin.tone", "builtin.vignette"]
    );
    for key in ["tool-builtin.hsl", "tool-masks"] {
        assert!(wiggles(&mut rt, key), "{key} wiggles");
    }
    for key in ["stack", "tool-all"] {
        if has(&rt, key) {
            assert!(!wiggles(&mut rt, key), "{key} stays still");
        }
    }

    // A tap on a wiggling cell opens nothing.
    tap(&mut rt, "tool-builtin.hsl");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    assert!(rt.state.pins_editing);

    // A tap on a listed tool pins it at the row's end, and takes it off the list.
    tap(&mut rt, "browse-builtin.grain");
    let mut row = default_row();
    row.retain(|k| !["tool-builtin.vignette", "tool-builtin.tone"].contains(&k.as_str()));
    let all = row.pop().unwrap();
    row.retain(|k| k != "tool-builtin.grain");
    row.extend(["tool-builtin.grain".to_string(), all]);
    assert_eq!(row_keys(&rt), row);
    assert_eq!(grid_keys(&rt), ["builtin.tone", "builtin.vignette"]);
    let stored = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    assert_eq!(stored.last().map(String::as_str), Some("builtin.grain"));

    // Done stops the wiggle and brings the tabs back; so does closing the browser.
    tap(&mut rt, "pins-edit");
    calm(&mut rt);
    assert!(!rt.state.pins_editing);
    assert!(has(&rt, "tools-tabs"));
    assert!(!wiggles(&mut rt, "tool-builtin.hsl"));
    tap(&mut rt, "pins-edit");
    tap(&mut rt, "tool-all");
    calm(&mut rt);
    assert!(!rt.state.pins_editing);
    assert!(!wiggles(&mut rt, "tool-builtin.hsl"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_every_tool_pinned_the_list_says_how_to_unpin() {
    let mut rt = opened();
    edit_pins(&mut rt);
    assert!(grid_keys(&rt).is_empty());
    assert!(has(&rt, "tools-all-pinned"));
}

#[test]
fn a_long_press_lifts_a_pinned_cell_and_dragging_moves_it_along_the_row() {
    let dir = temp_dir("drag");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir));
    rt.frame(1.0 / 60.0);
    edit_pins(&mut rt);

    // Geometry two cells right.
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    let pitch = super::CELL_PITCH;
    let tone = element_rect(&rt, "tool-builtin.tone");
    glide(&mut rt, (x, y), (x + pitch * 2.0, y), 8);
    // It follows the finger over the cells it passes, which make room.
    let g = ghost(&rt).unwrap();
    assert!(
        (g.rect[0] + g.rect[2] * 0.5 - (x + pitch * 2.0)).abs() < 4.0,
        "{g:?}"
    );
    assert_eq!(over(&rt), Some(Over::Row(2)));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let moved = element_rect(&rt, "tool-builtin.tone");
    assert!(
        moved[0] < tone[0] - pitch * 0.9,
        "Tone moved aside: {moved:?}"
    );
    rt.pointer_up(x + pitch * 2.0, y);
    rt.frame(1.0);
    let mut row = default_row();
    let geometry = row.remove(0);
    row.insert(2, geometry);
    assert_eq!(row_keys(&rt), row);
    assert!(rt.state.pin_drag.is_none());
    assert!(ghost(&rt).is_none());
    assert!(rt.state.pins_editing, "still editing");

    // The order is saved: a new launch reads it back.
    tap(&mut rt, "pins-edit");
    let pins = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    let want: Vec<String> = row
        .iter()
        .filter(|k| *k != "tool-all")
        .map(|k| k.strip_prefix("tool-").unwrap().to_string())
        .collect();
    assert_eq!(pins, want);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dropped_cell_slides_into_its_slot() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    let pitch = super::CELL_PITCH;
    glide(&mut rt, (x, y), (x + pitch * 2.0 + 14.0, y - 10.0), 8);
    rt.pointer_up(x + pitch * 2.0 + 14.0, y - 10.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    // Its look starts from where it was let go, not at once in the slot.
    let cell = element(&rt, "tool-builtin.geometry");
    let look = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some("look")
                && e.path.starts_with(&format!("{}/", cell.path))
        })
        .expect("its look");
    assert!(
        (look.rect[0] - look.target[0]).abs() > 2.0 || (look.rect[1] - look.target[1]).abs() > 2.0,
        "sliding in: drawn {:?}, lands {:?}",
        look.rect,
        look.target
    );
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
    let cell = element(&rt, "tool-builtin.geometry");
    let look = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some("look")
                && e.path.starts_with(&format!("{}/", cell.path))
        })
        .unwrap();
    assert!((look.rect[0] - look.target[0]).abs() < 1.0, "landed");
}

#[test]
fn a_pinned_cell_dragged_into_the_browser_is_unpinned() {
    let dir = temp_dir("unpin");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir));
    rt.frame(1.0 / 60.0);
    edit_pins(&mut rt);
    let wb = element_rect(&rt, "tool-builtin.white_balance");
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    let panel = element_rect(&rt, "panel-tools");
    let to = (x + 40.0, panel[1] + 40.0);
    glide(&mut rt, (x, y), to, 10);
    assert_eq!(over(&rt), Some(Over::Panel));
    assert!(has(&rt, "tools-header"));
    // The cells after it close its gap.
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let shut = element_rect(&rt, "tool-builtin.white_balance");
    assert!(
        shut[0] < wb[0] - super::CELL_PITCH * 0.9,
        "{shut:?} from {wb:?}"
    );
    rt.pointer_up(to.0, to.1);
    rt.frame(1.0);
    let mut row = default_row();
    row.retain(|k| k != "tool-builtin.geometry");
    assert_eq!(row_keys(&rt), row);
    assert_eq!(grid_keys(&rt), ["builtin.geometry"]);
    let stored = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    assert!(
        !stored.iter().any(|p| p == "builtin.geometry"),
        "{stored:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_listed_tool_dragged_onto_the_row_is_pinned_where_it_lands() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-builtin.grain");
    assert_eq!(
        rt.state.pin_drag.as_ref().map(|p| p.from),
        Some(Source::List)
    );
    // Over the row, between its second and third cells: they part to make room.
    let hsl = element_rect(&rt, "tool-builtin.tone");
    let at = (
        hsl[0] + 4.0 + super::TOOL_CELL_W * 0.5,
        hsl[1] + hsl[3] * 0.5,
    );
    glide(&mut rt, (x, y), at, 12);
    assert_eq!(over(&rt), Some(Over::Row(2)));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let parted = element_rect(&rt, "tool-builtin.tone");
    assert!(
        parted[0] > hsl[0] + super::CELL_PITCH * 0.9,
        "{parted:?} from {hsl:?}"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt)[2], "tool-builtin.grain");
    assert!(grid_keys(&rt).is_empty());

    // Let go over the photo instead, a listed tool goes back to the list.
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    rt.frame(1.0);
    let (x, y) = lift(&mut rt, "browse-builtin.grain");
    glide(&mut rt, (x, y), (x, 120.0), 10);
    assert_eq!(over(&rt), Some(Over::Away));
    rt.pointer_up(x, 120.0);
    rt.frame(1.0);
    assert_eq!(grid_keys(&rt), ["builtin.grain"]);
    assert!(!row_keys(&rt).iter().any(|k| k == "tool-builtin.grain"));
}

#[test]
fn a_quick_drag_on_a_pinned_cell_pans_the_row_instead() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let first = element_rect(&rt, "tool-builtin.geometry");
    let (x, y) = centre(&rt, "tool-builtin.tone");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for i in 1..=6 {
        rt.pointer_move(x - 20.0 * i as f32, y);
        rt.frame(1.0 / 60.0);
    }
    // Resting now doesn't lift it any more.
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.pin_drag.as_ref().is_some_and(|p| p.lifted));
    rt.pointer_up(x - 120.0, y);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt), default_row(), "nothing moved");
    let panned = element_rect(&rt, "tool-builtin.geometry");
    assert!(
        panned[0] < first[0] - 60.0,
        "the row panned: {panned:?} from {first:?}"
    );
}

#[test]
fn a_lifted_cell_near_an_end_scrolls_the_hidden_cells_into_view() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let tools = element_rect(&rt, "tools");
    let last = format!("tool-{}", DEFAULT_PINS[DEFAULT_PINS.len() - 1]);
    let hidden = |rt: &Rt, key: &str| {
        let r = element_rect(rt, key);
        r[0] + r[2] > tools[0] + tools[2] + 0.5 || r[0] < tools[0] - 0.5
    };
    assert!(hidden(&rt, &last), "the last pin starts out of view");

    // Lift Geometry and hold it at the right end: the row scrolls to its end.
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    let edge = tools[0] + tools[2] - 10.0;
    glide(&mut rt, (x, y), (edge, y), 10);
    for _ in 0..240 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!hidden(&rt, &last), "the row scrolled to its end");
    rt.pointer_up(edge, y);
    rt.frame(1.0);
    let row = row_keys(&rt);
    let at = row
        .iter()
        .position(|k| k == "tool-builtin.geometry")
        .unwrap();
    assert!(
        at >= DEFAULT_PINS.len() - 2,
        "dropped near the end: {row:?}"
    );

    // Back at the start: holding at the left end scrolls back.
    let key = format!("tool-{}", DEFAULT_PINS[DEFAULT_PINS.len() - 1]);
    let (x, y) = lift(&mut rt, &key);
    let edge = tools[0] + 10.0;
    glide(&mut rt, (x, y), (edge, y), 10);
    for _ in 0..240 {
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(edge, y);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt)[0], key, "dropped at the start");
}

#[test]
fn the_edge_scroll_keeps_its_pace_however_often_the_finger_reports() {
    // How far the row scrolls in 20 frames held at its right end, with `jitter` extra finger
    // reports a frame.
    let scrolled = |jitter: usize| {
        let mut rt = opened();
        edit_pins(&mut rt);
        let tools = element_rect(&rt, "tools");
        let (x, y) = lift(&mut rt, "tool-builtin.geometry");
        let edge = tools[0] + tools[2] - 10.0;
        rt.pointer_move(edge, y);
        rt.frame(1.0 / 60.0);
        let start = rt.state.pin_drag.as_ref().unwrap().scroll;
        for _ in 0..20 {
            for j in 0..jitter {
                rt.pointer_move(edge - (j % 2) as f32, y);
            }
            rt.frame(1.0 / 60.0);
        }
        let end = rt.state.pin_drag.as_ref().unwrap().scroll;
        rt.pointer_up(x, y);
        end - start
    };
    let (still, shaky) = (scrolled(0), scrolled(6));
    assert!(still > 0.0, "it scrolls");
    assert!(
        (shaky - still).abs() <= super::EDGE_STEP * 2.0,
        "the same pace: {still} still, {shaky} with jitter"
    );
}

#[test]
fn closing_the_browser_mid_drag_drops_the_lifted_cell_where_it_was() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    glide(&mut rt, (x, y), (x + super::CELL_PITCH * 2.0, y), 8);
    assert_eq!(over(&rt), Some(Over::Row(2)));
    // Back (or All) closes the browser while the finger is still down.
    rt.update(|s, _| crate::close_panels(s));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.pin_drag.is_none() && !rt.state.pins_editing);
    assert!(ghost(&rt).is_none());
    rt.pointer_move(x + super::CELL_PITCH * 3.0, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + super::CELL_PITCH * 3.0, y);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt), default_row(), "nothing moved");
    assert!(rt.state.pin_drag.is_none());
}

#[test]
fn a_pin_change_under_a_lifted_cell_cancels_its_move() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    glide(&mut rt, (x, y), (x + super::CELL_PITCH * 2.0, y), 8);
    assert_eq!(over(&rt), Some(Over::Row(2)));
    // Another pin goes away while the cell is held: its slots no longer mean what they did.
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + super::CELL_PITCH * 2.0, y);
    rt.frame(1.0);
    let mut row = default_row();
    row.retain(|k| k != "tool-builtin.grain");
    assert_eq!(row_keys(&rt), row, "only the unpin happened");
    assert!(rt.state.pin_drag.is_none());
}

#[test]
fn a_mask_adjustments_row_and_browser_leave_out_masks_and_geometry_and_have_no_edit_mode() {
    let mut rt = opened();
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let row: Vec<String> = default_row()
        .into_iter()
        .filter(|k| k != "tool-masks" && k != "tool-builtin.geometry")
        .collect();
    assert_eq!(row_keys(&rt), row);
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    let grid = grid_keys(&rt);
    assert!(
        !grid
            .iter()
            .any(|k| k == MASKS_CELL || k == "builtin.geometry")
    );
    assert!(!has(&rt, "tools-tab-Masking") && !has(&rt, "tools-tab-Geometry"));
    assert!(
        !has(&rt, "pins-edit"),
        "no pencil: a mask's pins aren't edited here"
    );
}

/// Tool-row panels stay within a third of the window (a selected mask layer, which has no bottom
/// row, may take that row's height too: see the masks tests).
#[test]
fn tool_row_panels_have_no_close_button_and_stay_within_a_third_of_the_window() {
    let mut rt = opened();
    let last_layout_window_h = 844.0;
    for key in [
        "tool-builtin.color_grading",
        "tool-builtin.tone_curve",
        "tool-builtin.tone",
        "tool-all",
    ] {
        tap(&mut rt, key);
        settled(&mut rt);
        assert_ne!(panel_view(&rt.state), PanelView::Hidden, "{key} opened");
        let shell = element_rect(&rt, "panel-shell");
        assert!(
            shell[3] <= (last_layout_window_h / 3.0_f32).floor() + 0.5,
            "{key}: panel {} tall",
            shell[3]
        );
        let closes: Vec<String> = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting)
            .filter_map(|e| e.key.clone())
            .filter(|k| k.ends_with("-close"))
            .collect();
        assert!(closes.is_empty(), "{key}: {closes:?}");
    }
    toggle_stack(&mut rt);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    assert!(!has(&rt, "stack-close"));
}

#[test]
fn all_closes_an_open_tool_that_is_not_pinned() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Effects");
    tap(&mut rt, "browse-builtin.grain");
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "All closed Grain");

    // With a pinned tool open, All opens the browser.
    tap(&mut rt, "tool-builtin.tone");
    tap(&mut rt, "tool-all");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
}

#[test]
fn all_stays_at_the_trailing_edge() {
    let rt = opened();
    let row = element_rect(&rt, "tool-row");
    let all = element_rect(&rt, "tool-all");
    assert!(
        (all[0] + all[2] - (row[0] + row[2])).abs() < 8.0,
        "All at {all:?} in {row:?}"
    );
}

#[test]
fn unknown_pins_survive_edits_and_duplicates_collapse() {
    let mut rt = opened();
    rt.state.settings.pinned_tools = Some(
        [
            "builtin.geometry",
            "test.gone",
            "builtin.geometry",
            "builtin.tone",
        ]
        .map(String::from)
        .to_vec(),
    );
    assert_eq!(
        pins(&rt.state),
        ["builtin.geometry", "test.gone", "builtin.tone"]
    );
    rt.update(|s, _| move_pin(s, 0, 1));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        ["builtin.tone", "test.gone", "builtin.geometry"]
    );
    rt.update(|s, _| toggle_pin(s, "builtin.hsl"));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        [
            "builtin.tone",
            "test.gone",
            "builtin.geometry",
            "builtin.hsl"
        ]
    );
    rt.frame(1.0 / 60.0);
    assert_eq!(
        row_keys(&rt),
        [
            "tool-builtin.tone",
            "tool-builtin.geometry",
            "tool-builtin.hsl",
            "tool-all"
        ]
    );
}

#[test]
fn a_tool_without_a_category_shows_under_all_only() {
    let mut rt = opened();
    let amount = prism_core::params::ParamSpec {
        key: "amount".into(),
        label: "Amount".into(),
        kind: prism_core::params::ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            soft: None,
            unit: prism_core::params::Unit::None,
        },
        group: None,
        hidden: false,
        gesture: true,
    };
    let mut def = crate::tests::test_tool("test.extra", vec![amount]);
    def.category = None;
    rt.state.engine = Some(crate::tests::engine_with(vec![def]));
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    assert!(has(&rt, "browse-test.extra"));
    for tab in ["tools-tab-Light", "tools-tab-Color", "tools-tab-Effects"] {
        tap(&mut rt, tab);
        assert!(!has(&rt, "browse-test.extra"), "{tab}");
    }
    tap(&mut rt, "tools-tab-all");
    assert!(has(&rt, "browse-test.extra"));
}

#[test]
fn a_new_launch_reads_the_stored_settings() {
    let dir = temp_dir("launch");
    let mut data = AppData::load(Some(&dir));
    let set = crate::settings::Settings {
        photo_drag: crate::settings::PhotoDrag::AdjustWhenNotZoomed,
        pinned_tools: Some(vec!["builtin.hsl".into()]),
        ..Default::default()
    };
    data.save_settings(&set).unwrap();
    let s = State::with_data(AppData::load(Some(&dir)));
    assert_eq!(s.settings, set);
    assert_eq!(pins(&s), ["builtin.hsl"]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The accessibility tree's nodes labelled `label`.
fn a11y_nodes(rt: &Rt, label: &str) -> Vec<rune::accesskit::Node> {
    rt.accessibility_tree()
        .nodes
        .into_iter()
        .filter(|(_, n)| n.label() == Some(label))
        .map(|(_, n)| n)
        .collect()
}

#[test]
fn the_edit_list_sorts_by_the_shown_label_and_pins_and_unpins_by_screen_reader() {
    use rune::accesskit::{Action, ActionData};
    let mut rt = opened();
    for id in [
        "builtin.white_balance",
        "builtin.tone_curve",
        "builtin.channel_mixer",
        "builtin.color_grading",
        "builtin.grain",
    ] {
        rt.update(|s, _| toggle_pin(s, id));
    }
    edit_pins(&mut rt);
    // As shown: Balance, Curves, Grading, Grain, Mixer (not by their full names).
    assert_eq!(
        grid_keys(&rt),
        [
            "builtin.white_balance",
            "builtin.tone_curve",
            "builtin.color_grading",
            "builtin.grain",
            "builtin.channel_mixer",
        ]
    );

    // A listed cell is one button that pins its tool; its look is not a second one.
    let cell = element(&rt, "browse-builtin.grain");
    assert_eq!(
        (cell.role, cell.label.as_deref()),
        ("button", Some("Pin Grain to the tool row"))
    );
    assert!(a11y_nodes(&rt, "Grain").is_empty(), "no nested button");
    assert!(rt.accessibility_action("browse-builtin.grain", Action::Click, None));
    rt.frame(1.0);
    assert_eq!(row_keys(&rt).iter().rev().nth(1).map(String::as_str), Some("tool-builtin.grain"));
    assert!(!grid_keys(&rt).iter().any(|k| k == "builtin.grain"));

    // The row's cell offers to unpin it.
    let node = a11y_nodes(&rt, "Grain").pop().expect("the row's Grain");
    let unpin = node
        .custom_actions()
        .iter()
        .find(|a| a.description == "Unpin Grain")
        .expect("an unpin action")
        .id;
    assert!(rt.accessibility_action(
        "tool-builtin.grain",
        Action::CustomAction,
        Some(ActionData::CustomAction(unpin))
    ));
    rt.frame(1.0);
    assert!(grid_keys(&rt).iter().any(|k| k == "builtin.grain"));
    assert!(!row_keys(&rt).iter().any(|k| k == "tool-builtin.grain"));
}

#[test]
fn a_listed_tool_held_and_let_go_in_place_stays_listed() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-builtin.grain");
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert_eq!(grid_keys(&rt), ["builtin.grain"]);
}

#[test]
fn a_listed_tool_over_the_rows_end_opens_a_slot_there() {
    let mut rt = opened();
    // A row short enough to show whole: Tone and HSL.
    let keep = ["builtin.tone", "builtin.hsl"];
    for id in DEFAULT_PINS.iter().filter(|p| !keep.contains(p)) {
        rt.update(|s, _| toggle_pin(s, id));
    }
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-builtin.grain");
    let last = element_rect(&rt, "tool-builtin.hsl");
    let at = (
        last[0] + super::CELL_PITCH + super::TOOL_CELL_W * 0.5,
        last[1] + last[3] * 0.5,
    );
    glide(&mut rt, (x, y), at, 12);
    assert_eq!(over(&rt), Some(Over::Row(2)));
    calm(&mut rt);
    let gap = element_rect(&rt, "pin-gap");
    assert!(
        gap[0] >= last[0] + last[2] && gap[2] >= super::TOOL_CELL_W,
        "after HSL: {gap:?}"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0);
    assert!(!has(&rt, "pin-gap"));
    assert_eq!(row_keys(&rt)[2], "tool-builtin.grain");
}

/// Steps `frames` frames, returning the drawn x of the element keyed `key` after each.
fn xs(rt: &mut Rt, key: &str, frames: usize) -> Vec<f32> {
    (0..frames)
        .map(|_| {
            rt.frame(1.0 / 60.0);
            element(rt, key).rect[0]
        })
        .collect()
}

#[test]
fn the_rows_cells_ease_aside_and_stay_put_when_the_cell_lands() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let pitch = super::CELL_PITCH;

    // Geometry lifted two cells right: Tone eases a cell left, not at once.
    let (x, y) = lift(&mut rt, "tool-builtin.geometry");
    let from = element(&rt, "tool-builtin.tone").rect[0];
    rt.pointer_move(x + pitch * 2.0, y);
    let path = xs(&mut rt, "tool-builtin.tone", 30);
    assert!(
        path[0] > from - pitch * 0.5,
        "eases rather than jumps: {path:?}"
    );
    assert!(
        path.iter().any(|x| (*x - (from - pitch * 0.5)).abs() < pitch * 0.3),
        "passes through the middle: {path:?}"
    );
    let aside = *path.last().unwrap();
    assert!((aside - (from - pitch)).abs() < 3.0, "{path:?}");
    // Dropped there, the cells already show the new order: nothing moves.
    rt.pointer_up(x + pitch * 2.0, y);
    let path = xs(&mut rt, "tool-builtin.tone", 20);
    assert!(
        path.iter().all(|x| (*x - aside).abs() < 3.0),
        "stays put: {aside} then {path:?}"
    );

    // A cell dragged up into the browser: the cells after it ease shut, and stay when it is
    // unpinned. Geometry now sits third, Tone Curve after it.
    let curve = element(&rt, "tool-builtin.tone_curve").rect[0];
    let (x, _) = lift(&mut rt, "tool-builtin.geometry");
    assert!(!rt.state.pin_landed, "a new lift eases again");
    assert!(
        (element(&rt, "tool-builtin.tone_curve").rect[0] - curve).abs() < 3.0,
        "not moved yet: {curve}"
    );
    let panel = element_rect(&rt, "panel-tools");
    rt.pointer_move(x + 40.0, panel[1] + 40.0);
    let path = xs(&mut rt, "tool-builtin.tone_curve", 30);
    assert_eq!(over(&rt), Some(Over::Panel));
    assert!(path[0] > curve - pitch * 0.9, "eases shut: {path:?}");
    let shut = *path.last().unwrap();
    assert!((shut - (curve - pitch)).abs() < 3.0, "{path:?}");
    rt.pointer_up(x + 40.0, panel[1] + 40.0);
    let path = xs(&mut rt, "tool-builtin.tone_curve", 20);
    assert!(
        path.iter().all(|x| (*x - shut).abs() < 3.0),
        "stays put: {shut} then {path:?}"
    );
    // Done leaves edit mode, and the next one's cells ease from the start.
    assert!(rt.state.pin_landed);
    tap(&mut rt, "pins-edit");
    assert!(!rt.state.pins_editing && !rt.state.pin_landed);
}

/// Travels up `step` points a frame, `n` frames.
fn climb(step: f32, n: usize) -> Vec<f32> {
    (1..=n).map(|i| step * i as f32).collect()
}

/// With no panel open, a pull up on the tool row opens the last tool used, the panel following
/// the finger: let go past halfway, or flicked up, it stays open; short of halfway it drops
/// back. With no tool used yet, nothing opens. The last tool is the app run's, across photos.
#[test]
fn a_pull_up_on_the_tool_row_opens_the_last_tool_used() {
    let mut rt = opened();
    let row = element_rect(&rt, "tool-row");
    pull_up(&mut rt, "tool-builtin.tone", &climb(8.0, 20), 0.3);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "no tool used yet");
    assert!(rt.state.panel_swipe.is_none());
    settled(&mut rt);
    assert_eq!(element_rect(&rt, "tool-row"), row, "the row stays put");

    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(tone) = panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let open = element_rect(&rt, "panel-frame");
    close_panel(&mut rt);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    // Mid-pull the panel follows the finger; let go short of halfway, slowly, it drops back.
    let (x, y) = rt.find("stack").unwrap();
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for dy in climb(3.0, 10) {
        rt.pointer_move(x, y - dy);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.panel_swipe.is_some(), "mid-pull");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(tone));
    let shell = element_rect(&rt, "panel-shell");
    assert!((shell[3] - 30.0).abs() < 9.0, "follows: {shell:?}");
    rt.frame(0.3);
    rt.pointer_up(x, y - 30.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "drops back");
    settled(&mut rt);
    assert_eq!(element_rect(&rt, "tool-row"), row);

    // Past halfway, slowly, it stays open where a tap opens it.
    let far = (open[3] * 0.6 / 8.0).ceil() as usize;
    pull_up(&mut rt, "stack", &climb(8.0, far), 0.3);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(tone));
    settled(&mut rt);
    rt.frame(1.0);
    let frame = element_rect(&rt, "panel-frame");
    assert!((frame[1] - open[1]).abs() < 0.5, "{frame:?} as {open:?}");
    close_panel(&mut rt);
    settled(&mut rt);

    // A quick flick up opens it though short, from any cell.
    pull_up(&mut rt, "tool-builtin.presence", &[12.0, 24.0, 40.0], 0.0);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(tone));
    close_panel(&mut rt);
    settled(&mut rt);

    // Another photo: the same tool.
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| s.has_preview && idle(s) && s.name == "other.png");
    settled(&mut rt);
    pull_up(&mut rt, "stack", &climb(8.0, far), 0.3);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("a tool opens")
    };
    assert_eq!(rt.state.find_instance(id).unwrap().tool.0, "builtin.tone");
}
