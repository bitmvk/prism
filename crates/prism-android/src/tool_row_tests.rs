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

#[test]
fn pins_toggle_reorder_and_persist() {
    let dir = temp_dir("edit");
    let mut rt = opened();
    rt.state.app_data = AppData::load(Some(&dir));
    rt.frame(1.0 / 60.0);

    // Unpinning Grain takes it off the row (and keeps it in the browser).
    tap(&mut rt, "tool-more");
    settled(&mut rt);
    tap(&mut rt, "tools-tab-Effects");
    tap(&mut rt, "pin-builtin.grain");
    let mut row = default_row();
    row.retain(|k| k != "tool-builtin.grain");
    assert_eq!(row_keys(&rt), row);
    assert!(has(&rt, "browse-builtin.grain"));
    let stored = AppData::load(Some(&dir)).settings().pinned_tools.unwrap();
    assert!(!stored.iter().any(|p| p == "builtin.grain"), "{stored:?}");

    // Pinning it again puts it at the row's end.
    tap(&mut rt, "pin-builtin.grain");
    let more = row.pop().unwrap();
    row.extend(["tool-builtin.grain".to_string(), more]);
    assert_eq!(row_keys(&rt), row);

    // Edit mode reorders by dragging: Geometry two rows down.
    tap(&mut rt, "pins-edit");
    assert!(has(&rt, "pins-list"));
    let handle = element_rect(&rt, "drag-pin-0");
    let (x, y) = (handle[0] + handle[2] * 0.5, handle[1] + handle[3] * 0.5);
    let pitch = crate::STACK_ROW_PITCH;
    rt.frame(0.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for i in 1..=4 {
        rt.pointer_move(x, y + pitch * 2.0 * i as f32 / 4.0 + 2.0);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x, y + pitch * 2.0 + 2.0);
    rt.frame(1.0 / 60.0);
    let geometry = row.remove(0);
    row.insert(2, geometry);
    assert_eq!(row_keys(&rt), row);

    // Unpinning from the list.
    tap(&mut rt, "unpin-builtin.white_balance");
    row.retain(|k| k != "tool-builtin.white_balance");
    assert_eq!(row_keys(&rt), row);

    // A new launch reads the same row back.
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
