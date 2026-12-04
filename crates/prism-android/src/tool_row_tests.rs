//! Headless tests of the tool row, the tools browser, and the pins.

use super::{DEFAULT_PINS, MASKS_CELL, move_pin, pins, toggle_pin};
use crate::app_data::AppData;
use crate::masks::tests::{Rt, settled};
use crate::tests::{element_rect, opened, tap};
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
    // More sits outside the scrolling pins, at the end.
    let more = has(rt, "tool-more").then(|| "tool-more".to_string());
    cells.into_iter().map(|(_, k)| k).chain(more).collect()
}

fn default_row() -> Vec<String> {
    DEFAULT_PINS
        .iter()
        .map(|p| format!("tool-{p}"))
        .chain(["tool-more".to_string()])
        .collect()
}

/// Keys of the browser grid's cells, in order.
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
fn the_row_shows_the_default_pins_then_more() {
    let rt = opened();
    assert_eq!(row_keys(&rt), default_row());
}

#[test]
fn more_opens_the_browser_by_category_and_opens_tools_from_it() {
    let mut rt = opened();
    tap(&mut rt, "tool-more");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    settled(&mut rt);

    // All: every tool, Masks among them, in the row's order.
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
    }
    assert!(!has(&rt, "tools-tab-Optics"), "no tab without tools");

    tap(&mut rt, "tools-tab-Color");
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
    assert_eq!(grid_keys(&rt), ["builtin.basic", "builtin.tone_curve"]);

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

    // More toggles the browser.
    tap(&mut rt, "tool-more");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    tap(&mut rt, "tool-more");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    // Masks opens from the browser too.
    tap(&mut rt, "tool-more");
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Masking");
    tap(&mut rt, "browse-masks");
    assert!(rt.state.masks.open(), "it enters Mask mode");
    assert_eq!(panel_view(&rt.state), PanelView::MaskTypes);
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

/// Scrolls the row back to its start (opening the browser from More may have scrolled it).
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
    tap(rt, "tool-more");
    settled(rt);
    tap(rt, "pins-edit");
    assert!(rt.state.pins_editing);
    scroll_row_home(rt);
}

/// Presses the row's cell `key` and rests until it lifts.
fn lift(rt: &mut Rt, key: &str) -> (f32, f32) {
    let (x, y) = centre(rt, key);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(
        rt.state.pin_drag.is_some_and(|p| p.lifted),
        "{key} lifted: {:?}",
        rt.state.pin_drag
    );
    // It shows lifted: drawn growing past its slot.
    let e = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap();
    assert!(e.scale > 1.005, "{key} drawn lifted: {e:?}");
    (x, y)
}

#[test]
fn edit_mode_shows_pin_buttons_and_wiggles_the_rows_pins() {
    let dir = temp_dir("edit");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir));
    rt.frame(1.0 / 60.0);

    // Outside edit mode the browser's tools have no pin buttons, and the row is still.
    tap(&mut rt, "tool-more");
    settled(&mut rt);
    assert!(has(&rt, "browse-builtin.basic"));
    assert!(!has(&rt, "pin-builtin.basic"));
    assert!(!wiggles(&mut rt, "tool-builtin.basic"));

    // The pencil shows them and makes the pinned cells wiggle (not RAW's, the stack's or
    // More's); there is no separate list of pins.
    tap(&mut rt, "pins-edit");
    assert!(has(&rt, "pin-builtin.basic"));
    assert!(!has(&rt, "pins-list"));
    for key in ["tool-builtin.basic", "tool-masks"] {
        assert!(wiggles(&mut rt, key), "{key} wiggles");
    }
    for key in ["stack", "tool-more"] {
        assert!(!wiggles(&mut rt, key), "{key} stays still");
    }

    // A tap on a wiggling cell opens nothing.
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    assert!(rt.state.pins_editing);

    // Unpinning Grain takes it off the row (and keeps it in the browser); pinning it again
    // puts it at the row's end.
    tap(&mut rt, "tools-tab-Effects");
    tap(&mut rt, "pin-builtin.grain");
    let mut row = default_row();
    row.retain(|k| k != "tool-builtin.grain");
    assert_eq!(row_keys(&rt), row);
    assert!(has(&rt, "browse-builtin.grain"));
    let stored = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    assert!(!stored.iter().any(|p| p == "builtin.grain"), "{stored:?}");
    tap(&mut rt, "pin-builtin.grain");
    let more = row.pop().unwrap();
    row.extend(["tool-builtin.grain".to_string(), more]);
    assert_eq!(row_keys(&rt), row);

    // Done stops the wiggle and hides the pin buttons; so does closing the browser.
    tap(&mut rt, "pins-edit");
    calm(&mut rt);
    assert!(!rt.state.pins_editing);
    assert!(!has(&rt, "pin-builtin.basic"));
    assert!(!wiggles(&mut rt, "tool-builtin.basic"));
    tap(&mut rt, "pins-edit");
    tap(&mut rt, "tool-more");
    calm(&mut rt);
    assert!(!rt.state.pins_editing);
    assert!(!wiggles(&mut rt, "tool-builtin.basic"));
    let _ = std::fs::remove_dir_all(&dir);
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
    let lifted = element_rect(&rt, "tool-builtin.geometry");
    let pitch = super::CELL_PITCH;
    for i in 1..=8 {
        rt.pointer_move(x + pitch * 2.0 * i as f32 / 8.0, y);
        rt.frame(1.0 / 60.0);
    }
    // It follows the finger over the cells it passes, which make room.
    let moved = element_rect(&rt, "tool-builtin.geometry");
    assert!(
        moved[0] > lifted[0] + pitch * 1.5,
        "{moved:?} from {lifted:?}"
    );
    assert_eq!(rt.state.pin_drag.map(|p| p.to), Some(2));
    rt.pointer_up(x + pitch * 2.0, y);
    rt.frame(1.0);
    let mut row = default_row();
    let geometry = row.remove(0);
    row.insert(2, geometry);
    assert_eq!(row_keys(&rt), row);
    assert!(rt.state.pin_drag.is_none());
    assert!(rt.state.pins_editing, "still editing");

    // The order is saved: a new launch reads it back.
    tap(&mut rt, "pins-edit");
    let pins = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    let want: Vec<String> = row
        .iter()
        .filter(|k| *k != "tool-more")
        .map(|k| k.strip_prefix("tool-").unwrap().to_string())
        .collect();
    assert_eq!(pins, want);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_quick_drag_on_a_pinned_cell_pans_the_row_instead() {
    let mut rt = opened();
    edit_pins(&mut rt);
    let first = element_rect(&rt, "tool-builtin.geometry");
    let (x, y) = centre(&rt, "tool-builtin.basic");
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
    assert!(!rt.state.pin_drag.is_some_and(|p| p.lifted));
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
    for i in 1..=10 {
        rt.pointer_move(x + (edge - x) * i as f32 / 10.0, y);
        rt.frame(1.0 / 60.0);
    }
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
    for i in 1..=10 {
        rt.pointer_move(x + (edge - x) * i as f32 / 10.0, y);
        rt.frame(1.0 / 60.0);
    }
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
        let start = rt.state.pin_drag.unwrap().scroll;
        for _ in 0..20 {
            for j in 0..jitter {
                rt.pointer_move(edge - (j % 2) as f32, y);
            }
            rt.frame(1.0 / 60.0);
        }
        let end = rt.state.pin_drag.unwrap().scroll;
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
    for i in 1..=8 {
        rt.pointer_move(x + super::CELL_PITCH * 2.0 * i as f32 / 8.0, y);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.pin_drag.map(|p| p.to), Some(2));
    // Back (or More) closes the browser while the finger is still down.
    rt.update(|s, _| crate::close_panels(s));
    rt.frame(1.0 / 60.0);
    assert!(rt.state.pin_drag.is_none() && !rt.state.pins_editing);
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
    for i in 1..=8 {
        rt.pointer_move(x + super::CELL_PITCH * 2.0 * i as f32 / 8.0, y);
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.pin_drag.map(|p| p.to), Some(2));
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
fn a_mask_adjustments_row_and_browser_leave_out_masks_and_geometry() {
    let mut rt = opened();
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let row: Vec<String> = default_row()
        .into_iter()
        .filter(|k| k != "tool-masks" && k != "tool-builtin.geometry")
        .collect();
    assert_eq!(row_keys(&rt), row);
    tap(&mut rt, "tool-more");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
    let grid = grid_keys(&rt);
    assert!(
        !grid
            .iter()
            .any(|k| k == MASKS_CELL || k == "builtin.geometry")
    );
    assert!(!has(&rt, "tools-tab-Masking") && !has(&rt, "tools-tab-Geometry"));
}

/// Tool-row panels stay within a third of the window (a selected mask layer, which has no bottom
/// row, may take that row's height too: see the masks tests).
#[test]
fn tool_row_panels_have_no_close_button_and_stay_within_a_third_of_the_window() {
    let mut rt = opened();
    let window_h = 844.0;
    for key in [
        "tool-builtin.color_grading",
        "tool-builtin.tone_curve",
        "tool-builtin.basic",
        "tool-more",
        // Last: it enters Mask mode, whose type picker is a panel too.
        "tool-masks",
    ] {
        tap(&mut rt, key);
        settled(&mut rt);
        assert_ne!(panel_view(&rt.state), PanelView::Hidden, "{key} opened");
        let shell = element_rect(&rt, "panel-shell");
        assert!(
            shell[3] <= (window_h / 3.0_f32).floor() + 0.5,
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
    tap(&mut rt, "mask-done");
    settled(&mut rt);
    tap(&mut rt, "stack");
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    assert!(!has(&rt, "stack-close"));
}

#[test]
fn more_closes_an_open_tool_that_is_not_pinned() {
    let mut rt = opened();
    rt.update(|s, _| toggle_pin(s, "builtin.grain"));
    tap(&mut rt, "tool-more");
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Effects");
    tap(&mut rt, "browse-builtin.grain");
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    tap(&mut rt, "tool-more");
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Hidden,
        "More closed Grain"
    );

    // With a pinned tool open, More opens the browser.
    tap(&mut rt, "tool-builtin.basic");
    tap(&mut rt, "tool-more");
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
}

#[test]
fn more_stays_at_the_trailing_edge() {
    let rt = opened();
    let row = element_rect(&rt, "tool-row");
    let more = element_rect(&rt, "tool-more");
    assert!(
        (more[0] + more[2] - (row[0] + row[2])).abs() < 8.0,
        "More at {more:?} in {row:?}"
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
            "builtin.basic",
        ]
        .map(String::from)
        .to_vec(),
    );
    assert_eq!(
        pins(&rt.state),
        ["builtin.geometry", "test.gone", "builtin.basic"]
    );
    rt.update(|s, _| move_pin(s, 0, 1));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        ["builtin.basic", "test.gone", "builtin.geometry"]
    );
    rt.update(|s, _| toggle_pin(s, "builtin.hsl"));
    assert_eq!(
        rt.state.settings.pinned_tools.as_deref().unwrap(),
        [
            "builtin.basic",
            "test.gone",
            "builtin.geometry",
            "builtin.hsl"
        ]
    );
    rt.frame(1.0 / 60.0);
    assert_eq!(
        row_keys(&rt),
        [
            "tool-builtin.basic",
            "tool-builtin.geometry",
            "tool-builtin.hsl",
            "tool-more"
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
    tap(&mut rt, "tool-more");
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
