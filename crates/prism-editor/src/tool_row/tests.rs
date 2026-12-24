use super::{DEFAULT_PINS, MASKS_CELL, Over, PRESETS_CELL, Source, move_pin, pins, toggle_pin};
use crate::app_data::AppData;
use crate::app_tests::{
    close_panel, element_rect, idle, open_via, opened, photo_png2, pull_up, settle, tap,
    toggle_stack,
};
use crate::masks::tests::{Rt, settled};
use crate::{PanelView, State, panel_view};
use rune::Runtime;

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn row_keys(rt: &Runtime<State>) -> Vec<String> {
    let row = element_rect(rt, crate::tool_row::keys::TOOLS);
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.as_deref()?;
            let cell = key.starts_with("tool-bitmvk.")
                || [
                    crate::tool_row::keys::PRESETS_TOOL,
                    crate::tool_row::keys::MASKS_TOOL,
                    crate::tool_row::keys::RAW_TOOL,
                ]
                .contains(&key);
            (cell && e.target[1] >= row[1] - 1.0).then(|| (e.target[0], key.to_string()))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    let all = has(rt, crate::tool_row::keys::ALL_TOOLS)
        .then(|| crate::tool_row::keys::ALL_TOOLS.to_string());
    cells.into_iter().map(|(_, k)| k).chain(all).collect()
}

fn default_row() -> Vec<String> {
    DEFAULT_PINS
        .iter()
        .map(|p| crate::tool_row::keys::tool(&p))
        .chain([crate::tool_row::keys::ALL_TOOLS.to_string()])
        .collect()
}

fn slot_of(tool: &str) -> usize {
    let at = DEFAULT_PINS.iter().position(|p| *p == tool);
    at.expect("a tool pinned at first")
}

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
        .find(|e| e.key.as_deref() == Some(crate::tool_row::keys::ALL_TOOLS))
        .unwrap();
    assert_eq!(all.label.as_deref(), Some("All tools"));
}

fn selected_tab(rt: &Rt) -> String {
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::tool_row::keys::TOOLS_TAB_LINE) && !e.exiting)
        .expect("an underline");
    let tab = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .find(|e| {
            e.key.as_deref().is_some_and(|k| {
                k.starts_with("tools-tab-") && k != crate::tool_row::keys::TOOLS_TAB_LINE
            }) && line.path.starts_with(&format!("{}/", e.path))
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
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    settled(&mut rt);

    assert_eq!(
        selected_tab(&rt),
        "tools-tab-all",
        "A tab strip, All underlined: every tool, Masks among them, in the row's order"
    );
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
            "bitmvk.white_balance",
            "bitmvk.hsl",
            "bitmvk.color_grading",
            "bitmvk.color_harmony",
            "bitmvk.channel_mixer",
            "bitmvk.monochrome",
            "bitmvk.lut",
            "bitmvk.gradient_map",
        ]
    );
    tap(&mut rt, "tools-tab-Masking");
    assert_eq!(grid_keys(&rt), [MASKS_CELL]);
    tap(&mut rt, "tools-tab-Light");
    assert_eq!(
        grid_keys(&rt),
        ["bitmvk.tone", "bitmvk.presence", "bitmvk.tone_curve"]
    );

    tap(&mut rt, "browse-bitmvk.tone_curve");
    match panel_view(&rt.state) {
        PanelView::Tool(id) => assert_eq!(
            rt.state.find_instance(id).unwrap().tool().0,
            "bitmvk.tone_curve"
        ),
        v => panic!("expected the Tone Curve panel, got {v:?}"),
    }
    assert_ne!(rt.state.panel(), crate::EditorPanel::Tools);

    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Masking");
    tap(&mut rt, "browse-masks");
    assert!(rt.state.masks.open(), "it enters Mask mode");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn the_selected_tabs_underline_slides_to_the_next_tab() {
    let mut rt = opened();
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    let from = element_rect(&rt, crate::tool_row::keys::TOOLS_TAB_LINE);
    tap(&mut rt, "tools-tab-Effects");
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let line = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::tool_row::keys::TOOLS_TAB_LINE) && !e.exiting)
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
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    let panel = element_rect(&rt, crate::tool_row::keys::PANEL_TOOLS);
    let cells: Vec<[f32; 4]> = grid_keys(&rt)
        .iter()
        .map(|id| element_rect(&rt, &crate::tool_row::keys::browse(&id)))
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

fn centre(rt: &Rt, key: &str) -> (f32, f32) {
    let r = element_rect(rt, key);
    (r[0] + r[2] * 0.5, r[1] + r[3] * 0.5)
}

fn scroll_row_home(rt: &mut Rt) {
    let (x, y) = centre(rt, crate::tool_row::keys::TOOLS);
    rt.wheel_xy(x, y, 2000.0, 0.0);
    rt.frame(1.0);
}

fn calm(rt: &mut Rt) {
    for _ in 0..60 {
        rt.frame(1.0 / 60.0);
    }
}

fn edit_pins(rt: &mut Rt) {
    tap(rt, crate::tool_row::keys::ALL_TOOLS);
    settled(rt);
    tap(rt, "pins-edit");
    assert!(rt.state.pins.editing);
    scroll_row_home(rt);
}

fn ghost(rt: &Rt) -> Option<rune::ElementInfo> {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("pin-ghost") && !e.exiting)
}

fn lift(rt: &mut Rt, key: &str) -> (f32, f32) {
    let (x, y) = centre(rt, key);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.pins.drag.as_ref().is_some_and(|p| p.lifted),
        "{key} lifted: {:?}",
        rt.state.pins.drag
    );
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
        !rt.elements().iter().any(|e| !e.exiting
            && e.path.starts_with(&inside)
            && e.key.as_deref() == Some(crate::tool_row::keys::LOOK)),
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

fn glide(rt: &mut Rt, (x, y): (f32, f32), (x1, y1): (f32, f32), steps: usize) {
    for i in 1..=steps {
        let f = i as f32 / steps as f32;
        rt.pointer_move(x + (x1 - x) * f, y + (y1 - y) * f);
        rt.frame(1.0 / 60.0);
    }
}

fn over(rt: &Rt) -> Option<Over> {
    rt.state.pins.drag.as_ref().map(|p| p.over)
}

#[test]
fn edit_mode_lists_the_unpinned_tools_by_name_and_wiggles_the_rows_pins() {
    let dir = temp_dir("edit");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir), &rt.state.wake);
    for id in ["bitmvk.vignette", "bitmvk.grain", "bitmvk.tone"] {
        rt.update(|s, _| toggle_pin(s, id));
    }
    rt.frame(1.0 / 60.0);

    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    assert!(has(&rt, "browse-bitmvk.hsl"));
    assert!(!wiggles(&mut rt, "tool-bitmvk.hsl"));

    tap(&mut rt, "pins-edit");
    settled(&mut rt);
    assert!(!has(&rt, crate::tool_row::keys::TOOLS_TABS));
    assert_eq!(
        grid_keys(&rt),
        ["bitmvk.grain", "bitmvk.tone", "bitmvk.vignette"]
    );
    for key in ["tool-bitmvk.hsl", crate::tool_row::keys::MASKS_TOOL] {
        assert!(wiggles(&mut rt, key), "{key} wiggles");
    }
    for key in ["stack", crate::tool_row::keys::ALL_TOOLS] {
        if has(&rt, key) {
            assert!(!wiggles(&mut rt, key), "{key} stays still");
        }
    }

    tap(&mut rt, "tool-bitmvk.hsl");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    assert!(rt.state.pins.editing);

    tap(&mut rt, "browse-bitmvk.grain");
    let mut row = default_row();
    row.retain(|k| !["tool-bitmvk.vignette", "tool-bitmvk.tone"].contains(&k.as_str()));
    let all = row.pop().unwrap();
    row.retain(|k| k != "tool-bitmvk.grain");
    row.extend(["tool-bitmvk.grain".to_string(), all]);
    assert_eq!(row_keys(&rt), row);
    assert_eq!(grid_keys(&rt), ["bitmvk.tone", "bitmvk.vignette"]);
    let stored = rt.state.data_on_disk().settings().pinned_tools.unwrap();
    assert_eq!(stored.last().map(String::as_str), Some("bitmvk.grain"));

    tap(&mut rt, "pins-edit");
    calm(&mut rt);
    assert!(!rt.state.pins.editing);
    assert!(has(&rt, crate::tool_row::keys::TOOLS_TABS));
    assert!(!wiggles(&mut rt, "tool-bitmvk.hsl"));
    tap(&mut rt, "pins-edit");
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    calm(&mut rt);
    assert!(!rt.state.pins.editing);
    assert!(!wiggles(&mut rt, "tool-bitmvk.hsl"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_every_tool_pinned_the_list_says_how_to_unpin() {
    let mut rt = opened();
    edit_pins(&mut rt);
    assert!(grid_keys(&rt).is_empty());
    assert!(has(&rt, crate::tool_row::keys::TOOLS_ALL_PINNED));
}

#[test]
fn a_long_press_lifts_a_pinned_cell_and_dragging_moves_it_along_the_row() {
    let dir = temp_dir("drag");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir), &rt.state.wake);
    rt.frame(1.0 / 60.0);
    edit_pins(&mut rt);

    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    let pitch = super::CELL_PITCH;
    let tone = element_rect(&rt, "tool-bitmvk.tone");
    glide(&mut rt, (x, y), (x + pitch * 2.0, y), 8);
    let g = ghost(&rt).unwrap();
    assert!(
        (g.rect[0] + g.rect[2] * 0.5 - (x + pitch * 2.0)).abs() < 4.0,
        "{g:?}"
    );
    assert_eq!(over(&rt), Some(Over::Row(slot_of("bitmvk.geometry") + 2)));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let moved = element_rect(&rt, "tool-bitmvk.tone");
    assert!(
        moved[0] < tone[0] - pitch * 0.9,
        "Tone moved aside: {moved:?}"
    );
    rt.pointer_up(x + pitch * 2.0, y);
    rt.frame(1.0);
    let mut row = default_row();
    let from = slot_of("bitmvk.geometry");
    let geometry = row.remove(from);
    row.insert(from + 2, geometry);
    assert_eq!(row_keys(&rt), row);
    assert!(rt.state.pins.drag.is_none());
    assert!(ghost(&rt).is_none());
    assert!(rt.state.pins.editing, "still editing");

    tap(&mut rt, "pins-edit");
    let pins = rt.state.data_on_disk().settings().pinned_tools.unwrap();
    let want: Vec<String> = row
        .iter()
        .filter(|k| *k != crate::tool_row::keys::ALL_TOOLS)
        .map(|k| k.strip_prefix("tool-").unwrap().to_string())
        .collect();
    assert_eq!(pins, want);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_dropped_cell_slides_into_its_slot() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    let pitch = super::CELL_PITCH;
    glide(&mut rt, (x, y), (x + pitch * 2.0 + 14.0, y - 10.0), 8);
    rt.pointer_up(x + pitch * 2.0 + 14.0, y - 10.0);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let cell = element(&rt, "tool-bitmvk.geometry");
    let look = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some(crate::tool_row::keys::LOOK)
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
    let cell = element(&rt, "tool-bitmvk.geometry");
    let look = rt
        .elements()
        .into_iter()
        .find(|e| {
            !e.exiting
                && e.key.as_deref() == Some(crate::tool_row::keys::LOOK)
                && e.path.starts_with(&format!("{}/", cell.path))
        })
        .unwrap();
    assert!((look.rect[0] - look.target[0]).abs() < 1.0, "landed");
}

#[test]
fn a_pinned_cell_dragged_into_the_browser_is_unpinned() {
    let dir = temp_dir("unpin");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir), &rt.state.wake);
    rt.frame(1.0 / 60.0);
    edit_pins(&mut rt);
    let wb = element_rect(&rt, "tool-bitmvk.white_balance");
    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    let panel = element_rect(&rt, crate::tool_row::keys::PANEL_TOOLS);
    let to = (x + 40.0, panel[1] + 40.0);
    glide(&mut rt, (x, y), to, 10);
    assert_eq!(over(&rt), Some(Over::Panel));
    assert!(has(&rt, crate::tool_row::keys::TOOLS_HEADER));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let shut = element_rect(&rt, "tool-bitmvk.white_balance");
    assert!(
        shut[0] < wb[0] - super::CELL_PITCH * 0.9,
        "{shut:?} from {wb:?}"
    );
    rt.pointer_up(to.0, to.1);
    rt.frame(1.0);
    let mut row = default_row();
    row.retain(|k| k != "tool-bitmvk.geometry");
    assert_eq!(row_keys(&rt), row);
    assert_eq!(grid_keys(&rt), ["bitmvk.geometry"]);
    let stored = rt.state.data_on_disk().settings().pinned_tools.unwrap();
    assert!(!stored.iter().any(|p| p == "bitmvk.geometry"), "{stored:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_listed_tool_dragged_onto_the_row_is_pinned_where_it_lands() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "bitmvk.grain"));
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-bitmvk.grain");
    assert_eq!(
        rt.state.pins.drag.as_ref().map(|p| p.from),
        Some(Source::List)
    );
    let target = element_rect(&rt, "tool-bitmvk.white_balance");
    let at = (
        target[0] + 4.0 + super::TOOL_CELL_W * 0.5,
        target[1] + target[3] * 0.5,
    );
    glide(&mut rt, (x, y), at, 12);
    assert_eq!(over(&rt), Some(Over::Row(slot_of("bitmvk.white_balance"))));
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let parted = element_rect(&rt, "tool-bitmvk.white_balance");
    assert!(
        parted[0] > target[0] + super::CELL_PITCH * 0.9,
        "{parted:?} from {target:?}"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0);
    assert_eq!(
        row_keys(&rt)[slot_of("bitmvk.white_balance")],
        "tool-bitmvk.grain"
    );
    assert!(grid_keys(&rt).is_empty());

    rt.update(|s, _| toggle_pin(s, "bitmvk.grain"));
    rt.frame(1.0);
    let (x, y) = lift(&mut rt, "browse-bitmvk.grain");
    glide(&mut rt, (x, y), (x, 120.0), 10);
    assert_eq!(over(&rt), Some(Over::Away));
    rt.pointer_up(x, 120.0);
    rt.frame(1.0);
    assert_eq!(grid_keys(&rt), ["bitmvk.grain"]);
    assert!(!row_keys(&rt).iter().any(|k| k == "tool-bitmvk.grain"));
}

#[test]
fn a_quick_drag_on_a_pinned_cell_pans_the_row_instead() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let first = element_rect(&rt, "tool-bitmvk.geometry");
    let (x, y) = centre(&rt, "tool-bitmvk.tone");
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for i in 1..=6 {
        rt.pointer_move(x - 20.0 * i as f32, y);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.pins.drag.as_ref().is_some_and(|p| p.lifted));
    rt.pointer_up(x - 120.0, y);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt), default_row(), "nothing moved");
    let panned = element_rect(&rt, "tool-bitmvk.geometry");
    assert!(
        panned[0] < first[0] - 60.0,
        "the row panned: {panned:?} from {first:?}"
    );
}

#[test]
fn a_lifted_cell_near_an_end_scrolls_the_hidden_cells_into_view() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let tools = element_rect(&rt, crate::tool_row::keys::TOOLS);
    let last = crate::tool_row::keys::tool(&DEFAULT_PINS[DEFAULT_PINS.len() - 1]);
    let hidden = |rt: &Rt, key: &str| {
        let r = element_rect(rt, key);
        r[0] + r[2] > tools[0] + tools[2] + 0.5 || r[0] < tools[0] - 0.5
    };
    assert!(hidden(&rt, &last), "the last pin starts out of view");

    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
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
        .position(|k| k == "tool-bitmvk.geometry")
        .unwrap();
    assert!(
        at >= DEFAULT_PINS.len() - 2,
        "dropped near the end: {row:?}"
    );

    let key = crate::tool_row::keys::tool(&DEFAULT_PINS[DEFAULT_PINS.len() - 1]);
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
    let scrolled = |jitter: usize| {
        let mut rt = opened();
        edit_pins(&mut rt);
        let tools = element_rect(&rt, crate::tool_row::keys::TOOLS);
        let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
        let edge = tools[0] + tools[2] - 10.0;
        rt.pointer_move(edge, y);
        rt.frame(1.0 / 60.0);
        let start = rt.state.pins.drag.as_ref().unwrap().edge_scroll.scroll;
        for _ in 0..20 {
            for j in 0..jitter {
                rt.pointer_move(edge - (j % 2) as f32, y);
            }
            rt.frame(1.0 / 60.0);
        }
        let end = rt.state.pins.drag.as_ref().unwrap().edge_scroll.scroll;
        rt.pointer_up(x, y);
        end - start
    };
    let (still, shaky) = (scrolled(0), scrolled(6));
    assert!(still > 0.0, "it scrolls");
    assert!(
        (shaky - still).abs() <= crate::edge_scroll::STEP_PT * 2.0,
        "the same pace: {still} still, {shaky} with jitter"
    );
}

#[test]
fn closing_the_browser_mid_drag_drops_the_lifted_cell_where_it_was() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    glide(&mut rt, (x, y), (x + super::CELL_PITCH * 2.0, y), 8);
    assert_eq!(over(&rt), Some(Over::Row(slot_of("bitmvk.geometry") + 2)));
    rt.update(|s, _| s.close_panels());
    rt.frame(1.0 / 60.0);
    assert!(rt.state.pins.drag.is_none() && !rt.state.pins.editing);
    assert!(ghost(&rt).is_none());
    rt.pointer_move(x + super::CELL_PITCH * 3.0, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + super::CELL_PITCH * 3.0, y);
    rt.frame(1.0);
    assert_eq!(row_keys(&rt), default_row(), "nothing moved");
    assert!(rt.state.pins.drag.is_none());
}

#[test]
fn a_pin_change_under_a_lifted_cell_cancels_its_move() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    glide(&mut rt, (x, y), (x + super::CELL_PITCH * 2.0, y), 8);
    assert_eq!(over(&rt), Some(Over::Row(slot_of("bitmvk.geometry") + 2)));
    rt.update(|s, _| toggle_pin(s, "bitmvk.grain"));
    rt.frame(1.0 / 60.0);
    rt.pointer_up(x + super::CELL_PITCH * 2.0, y);
    rt.frame(1.0);
    let mut row = default_row();
    row.retain(|k| k != "tool-bitmvk.grain");
    assert_eq!(row_keys(&rt), row, "only the unpin happened");
    assert!(rt.state.pins.drag.is_none());
}

#[test]
fn a_mask_adjustments_row_and_browser_leave_out_masks_and_geometry_and_have_no_edit_mode() {
    let mut rt = opened();
    crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let row: Vec<String> = default_row()
        .into_iter()
        .filter(|k| {
            let only_in_the_stack = [
                crate::tool_row::keys::PRESETS_TOOL,
                crate::tool_row::keys::MASKS_TOOL,
                "tool-bitmvk.geometry",
            ];
            !only_in_the_stack.contains(&k.as_str())
        })
        .collect();
    assert_eq!(row_keys(&rt), row);
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    let grid = grid_keys(&rt);
    assert!(
        !grid
            .iter()
            .any(|k| [PRESETS_CELL, MASKS_CELL, "bitmvk.geometry"].contains(&k.as_str()))
    );
    assert!(!has(&rt, "tools-tab-Masking") && !has(&rt, "tools-tab-Geometry"));
    assert!(
        !has(&rt, "pins-edit"),
        "no pencil: a mask's pins aren't edited here"
    );
}

#[test]
fn tool_row_panels_have_no_close_button_and_stay_within_their_share_of_the_window() {
    let mut rt = opened();
    let last_layout_window_h = 844.0;
    const A_THIRD: f32 = 1.0 / 3.0;
    for (key, share) in [
        (
            "tool-bitmvk.color_grading",
            crate::chrome::MOST_OF_THE_WINDOW_WITH_A_COLOR_FIELD,
        ),
        ("tool-bitmvk.tone_curve", A_THIRD),
        ("tool-bitmvk.tone", A_THIRD),
        (crate::tool_row::keys::ALL_TOOLS, A_THIRD),
    ] {
        tap(&mut rt, key);
        settled(&mut rt);
        assert_ne!(panel_view(&rt.state), PanelView::Hidden, "{key} opened");
        let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
        assert!(
            shell[3] <= (last_layout_window_h * share).floor() + 0.5,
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
    rt.update(|s, _| toggle_pin(s, "bitmvk.grain"));
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Effects");
    tap(&mut rt, "browse-bitmvk.grain");
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "All closed Grain");

    tap(&mut rt, "tool-bitmvk.tone");
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
}

#[test]
fn all_stays_at_the_trailing_edge() {
    let rt = opened();
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    let all = element_rect(&rt, crate::tool_row::keys::ALL_TOOLS);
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
            "bitmvk.geometry",
            "test.gone",
            "bitmvk.geometry",
            "bitmvk.tone",
        ]
        .map(String::from)
        .to_vec(),
    );
    assert_eq!(
        pins(&rt.state),
        ["bitmvk.geometry", "test.gone", "bitmvk.tone"]
    );
    rt.update(|s, _| move_pin(s, 0, 1));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        ["bitmvk.tone", "test.gone", "bitmvk.geometry"]
    );
    rt.update(|s, _| toggle_pin(s, "bitmvk.hsl"));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        ["bitmvk.tone", "test.gone", "bitmvk.geometry", "bitmvk.hsl"]
    );
    rt.frame(1.0 / 60.0);
    assert_eq!(
        row_keys(&rt),
        [
            "tool-bitmvk.tone",
            "tool-bitmvk.geometry",
            "tool-bitmvk.hsl",
            crate::tool_row::keys::ALL_TOOLS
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
            unit: prism_core::params::ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let mut def = crate::app_tests::test_tool("test.extra", vec![amount]);
    def.category = None;
    rt.state
        .engine
        .put(crate::app_tests::keyed_engine_with(vec![def]));
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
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
    let mut data = AppData::load(Some(&dir), &crate::jobs::AppWake::default());
    let set = crate::settings::Settings {
        photo_drag: crate::settings::PhotoDrag::AdjustWhenNotZoomed,
        pinned_tools: Some(vec!["bitmvk.hsl".into()]),
        ..Default::default()
    };
    data.save_settings(&set);
    assert!(data.writer.flush(0.0).is_empty());
    let s = State::with_data_in(&dir);
    assert_eq!(s.settings, set);
    assert_eq!(pins(&s), ["bitmvk.hsl"]);
    let _ = std::fs::remove_dir_all(&dir);
}

fn a11y_nodes(rt: &Rt, label: &str) -> Vec<rune::rune_a11y::Node> {
    rt.accessibility_tree()
        .nodes
        .into_iter()
        .filter(|(_, n)| n.label() == Some(label))
        .map(|(_, n)| n)
        .collect()
}

#[test]
fn the_edit_list_sorts_by_the_shown_label_and_pins_and_unpins_by_screen_reader() {
    use rune::rune_a11y::{Action, ActionData};
    let mut rt = opened();
    for id in [
        "bitmvk.white_balance",
        "bitmvk.tone_curve",
        "bitmvk.channel_mixer",
        "bitmvk.color_grading",
        "bitmvk.grain",
    ] {
        rt.update(|s, _| toggle_pin(s, id));
    }
    edit_pins(&mut rt);
    assert_eq!(
        grid_keys(&rt),
        [
            "bitmvk.white_balance",
            "bitmvk.tone_curve",
            "bitmvk.color_grading",
            "bitmvk.grain",
            "bitmvk.channel_mixer",
        ]
    );

    let cell = element(&rt, "browse-bitmvk.grain");
    assert_eq!(
        (cell.role, cell.label.as_deref()),
        ("button", Some("Pin Grain to the tool row"))
    );
    assert!(a11y_nodes(&rt, "Grain").is_empty(), "no nested button");
    assert!(rt.accessibility_action("browse-bitmvk.grain", Action::Click, None));
    rt.frame(1.0);
    assert_eq!(
        row_keys(&rt).iter().rev().nth(1).map(String::as_str),
        Some("tool-bitmvk.grain")
    );
    assert!(!grid_keys(&rt).iter().any(|k| k == "bitmvk.grain"));

    let node = a11y_nodes(&rt, "Grain").pop().expect("the row's Grain");
    let unpin = node
        .custom_actions()
        .iter()
        .find(|a| a.description == "Unpin Grain")
        .expect("an unpin action")
        .id;
    assert!(rt.accessibility_action(
        "tool-bitmvk.grain",
        Action::CustomAction,
        Some(ActionData::CustomAction(unpin))
    ));
    rt.frame(1.0);
    assert!(grid_keys(&rt).iter().any(|k| k == "bitmvk.grain"));
    assert!(!row_keys(&rt).iter().any(|k| k == "tool-bitmvk.grain"));
}

#[test]
fn a_listed_tool_held_and_let_go_in_place_stays_listed() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "bitmvk.grain"));
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-bitmvk.grain");
    rt.pointer_up(x, y);
    rt.frame(1.0);
    assert_eq!(grid_keys(&rt), ["bitmvk.grain"]);
}

#[test]
fn a_listed_tool_over_the_rows_end_opens_a_slot_there() {
    let mut rt = opened();
    let keep = ["bitmvk.tone", "bitmvk.hsl"];
    for id in DEFAULT_PINS.iter().filter(|p| !keep.contains(p)) {
        rt.update(|s, _| toggle_pin(s, id));
    }
    edit_pins(&mut rt);
    let (x, y) = lift(&mut rt, "browse-bitmvk.grain");
    let last = element_rect(&rt, "tool-bitmvk.hsl");
    let at = (
        last[0] + super::CELL_PITCH + super::TOOL_CELL_W * 0.5,
        last[1] + last[3] * 0.5,
    );
    glide(&mut rt, (x, y), at, 12);
    assert_eq!(over(&rt), Some(Over::Row(2)));
    calm(&mut rt);
    let gap = element_rect(&rt, crate::tool_row::keys::PIN_GAP);
    assert!(
        gap[0] >= last[0] + last[2] && gap[2] >= super::TOOL_CELL_W,
        "after HSL: {gap:?}"
    );
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0);
    assert!(!has(&rt, crate::tool_row::keys::PIN_GAP));
    assert_eq!(row_keys(&rt)[2], "tool-bitmvk.grain");
}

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

    let (x, y) = lift(&mut rt, "tool-bitmvk.geometry");
    let from = element(&rt, "tool-bitmvk.tone").rect[0];
    rt.pointer_move(x + pitch * 2.0, y);
    let path = xs(&mut rt, "tool-bitmvk.tone", 30);
    assert!(
        path[0] > from - pitch * 0.5,
        "eases rather than jumps: {path:?}"
    );
    assert!(
        path.iter()
            .any(|x| (*x - (from - pitch * 0.5)).abs() < pitch * 0.3),
        "passes through the middle: {path:?}"
    );
    let aside = *path.last().unwrap();
    assert!((aside - (from - pitch)).abs() < 3.0, "{path:?}");
    rt.pointer_up(x + pitch * 2.0, y);
    let path = xs(&mut rt, "tool-bitmvk.tone", 20);
    assert!(
        path.iter().all(|x| (*x - aside).abs() < 3.0),
        "stays put: {aside} then {path:?}"
    );

    let curve = element(&rt, "tool-bitmvk.tone_curve").rect[0];
    let (x, _) = lift(&mut rt, "tool-bitmvk.geometry");
    assert!(!rt.state.pins.landed, "a new lift eases again");
    assert!(
        (element(&rt, "tool-bitmvk.tone_curve").rect[0] - curve).abs() < 3.0,
        "not moved yet: {curve}"
    );
    let panel = element_rect(&rt, crate::tool_row::keys::PANEL_TOOLS);
    rt.pointer_move(x + 40.0, panel[1] + 40.0);
    let path = xs(&mut rt, "tool-bitmvk.tone_curve", 30);
    assert_eq!(over(&rt), Some(Over::Panel));
    assert!(path[0] > curve - pitch * 0.9, "eases shut: {path:?}");
    let shut = *path.last().unwrap();
    assert!((shut - (curve - pitch)).abs() < 3.0, "{path:?}");
    rt.pointer_up(x + 40.0, panel[1] + 40.0);
    let path = xs(&mut rt, "tool-bitmvk.tone_curve", 20);
    assert!(
        path.iter().all(|x| (*x - shut).abs() < 3.0),
        "stays put: {shut} then {path:?}"
    );
    assert!(
        rt.state.pins.landed,
        "done leaves edit mode, and the next one's cells ease from the start"
    );
    tap(&mut rt, "pins-edit");
    assert!(!rt.state.pins.editing && !rt.state.pins.landed);
}

fn climb(step: f32, n: usize) -> Vec<f32> {
    (1..=n).map(|i| step * i as f32).collect()
}

#[test]
fn a_pull_up_on_the_tool_row_opens_the_last_tool_used() {
    let mut rt = opened();
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    pull_up(&mut rt, "tool-bitmvk.tone", &climb(8.0, 20), 0.3);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "no tool used yet");
    assert!(rt.state.panel_swipe.is_none());
    settled(&mut rt);
    assert_eq!(
        element_rect(&rt, crate::tool_row::keys::TOOL_ROW),
        row,
        "the row stays put"
    );

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let shows_tone = |rt: &Rt| match panel_view(&rt.state) {
        PanelView::Tool(id) => rt
            .state
            .find_instance(id)
            .is_some_and(|i| i.tool().0 == "bitmvk.tone"),
        _ => false,
    };
    assert!(shows_tone(&rt), "Tone opens");
    let open = element_rect(&rt, crate::chrome::keys::PANEL_FRAME);
    close_panel(&mut rt);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    let (x, y) = rt.find("stack").unwrap();
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for dy in climb(3.0, 10) {
        rt.pointer_move(x, y - dy);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.panel_swipe.is_some(), "mid-pull");
    assert!(shows_tone(&rt), "the last tool used reopens");
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    assert!((shell[3] - 30.0).abs() < 9.0, "follows: {shell:?}");
    rt.frame(0.3);
    rt.pointer_up(x, y - 30.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "drops back");
    settled(&mut rt);
    assert_eq!(element_rect(&rt, crate::tool_row::keys::TOOL_ROW), row);

    let far = (open[3] * 0.6 / 8.0).ceil() as usize;
    pull_up(&mut rt, "stack", &climb(8.0, far), 0.3);
    assert!(shows_tone(&rt), "the last tool used reopens");
    settled(&mut rt);
    rt.frame(1.0);
    let frame = element_rect(&rt, crate::chrome::keys::PANEL_FRAME);
    assert!((frame[1] - open[1]).abs() < 0.5, "{frame:?} as {open:?}");
    close_panel(&mut rt);
    settled(&mut rt);

    pull_up(&mut rt, "tool-bitmvk.presence", &[12.0, 24.0, 40.0], 0.0);
    assert!(shows_tone(&rt), "the last tool used reopens");
    close_panel(&mut rt);
    settled(&mut rt);

    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.session.photo.name == "other.png"
    });
    settled(&mut rt);
    pull_up(&mut rt, "stack", &climb(8.0, far), 0.3);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("a tool opens")
    };
    assert_eq!(rt.state.find_instance(id).unwrap().tool().0, "bitmvk.tone");
}

const LAYOUT_REPORT_SLOP_PT: f32 = 0.5;

#[test]
fn the_row_geometry_is_what_the_row_and_the_panel_reported_and_scrolling_it_runs_no_view() {
    use crate::test_seam::{Seen::ViewBuilt, count};
    let mut rt = opened();
    edit_pins(&mut rt);
    let geom = super::row_geom(&rt.state);
    let tools = element_rect(&rt, crate::tool_row::keys::TOOLS);
    assert_eq!([geom.x, geom.y, geom.w], [tools[0], tools[1], tools[2]]);
    let shell_top = element_rect(&rt, crate::chrome::keys::PANEL_SHELL)[1];
    assert!(
        (geom.panel_top - shell_top).abs() <= LAYOUT_REPORT_SLOP_PT,
        "{} vs {shell_top}",
        geom.panel_top
    );
    assert_eq!(geom.scroll, 0.0, "scrolled home");
    let (x, y) = centre(&rt, crate::tool_row::keys::TOOLS);
    let before = count(ViewBuilt);
    for _ in 0..10 {
        rt.wheel_xy(x, y, -12.0, 0.0);
        rt.frame(1.0 / 60.0);
    }
    assert!(
        super::row_geom(&rt.state).scroll > 0.0,
        "the scroll the row reported"
    );
    assert!(
        count(ViewBuilt) - before <= 2,
        "{} view builds over 10 scrolled frames",
        count(ViewBuilt) - before
    );
}
