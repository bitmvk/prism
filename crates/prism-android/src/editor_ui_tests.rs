//! Headless tests of the editor's chrome: the stack's cell in the tool row, panels, bars and
//! dialogs taking every press inside them, deleting stack entries, photo taps, and panel
//! headers pinned over scrolling rows.

use super::*;
use crate::masks::tests::{Rt, settled};
use crate::tests::{element_rect, idle, opened, opened_at, settle, tap};
use rune::Pick;

/// The live element keyed `key`.
fn element(rt: &Rt, key: &str) -> rune::ElementInfo {
    rt.elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key) && !e.exiting)
        .unwrap_or_else(|| panic!("no element `{key}`"))
}

fn has(rt: &Rt, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// Every press inside the element keyed `key` (sampled on an 8-point grid, within the window)
/// lands on it or on a control inside it, never on what lies under it.
fn assert_takes_presses(rt: &Rt, key: &str) {
    let e = element(rt, key);
    let [x, y, w, h] = e.rect;
    let (x1, y1) = ((x + w).min(390.0), (y + h).min(844.0));
    let mut py = y.max(0.0) + 1.0;
    while py < y1 - 0.5 {
        let mut px = x.max(0.0) + 1.0;
        while px < x1 - 0.5 {
            let hit = rt.element_at_with(px, py, Pick::new().interactive(true));
            assert!(
                hit.as_ref()
                    .is_some_and(|h| h.path().starts_with(e.path.as_str())),
                "a press at ({px}, {py}) in `{key}` went to {:?}",
                hit.map(|h| h.path().to_string())
            );
            px += 8.0;
        }
        py += 8.0;
    }
}

/// The tool row's cells by key, left to right as drawn.
fn row_cells(rt: &Rt) -> Vec<(f32, String)> {
    let row = element_rect(rt, "tool-row");
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0)
        .filter_map(|e| {
            let key = e.key?;
            (key == "stack" || key.starts_with("tool-builtin.") || key == "tool-more")
                .then_some((e.rect[0], key))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells
}

#[test]
fn the_stack_is_the_tool_rows_first_cell_and_not_in_the_header() {
    let mut rt = opened();
    let cells = row_cells(&rt);
    assert_eq!(cells[0].1, "stack", "{cells:?}");
    let header = element(&rt, "header");
    assert!(
        !element(&rt, "stack").path.starts_with(&header.path),
        "the stack button left the header"
    );

    // It opens and closes the stack panel, and stays put while the pins scroll.
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    let at = element_rect(&rt, "stack");
    let row = element_rect(&rt, "tools");
    rt.wheel_xy(row[0] + row[2] * 0.5, row[1] + row[3] * 0.5, -200.0, 0.0);
    rt.frame(1.0);
    assert_eq!(element_rect(&rt, "stack"), at);
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);

    // A mask's adjustments open from the same cell.
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    assert_eq!(row_cells(&rt)[0].1, "stack");
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    assert!(
        !has(&rt, "mask-header")
            || !{
                let h = element(&rt, "mask-header");
                element(&rt, "stack").path.starts_with(&h.path)
            }
    );
}

#[test]
fn panels_bars_and_dialogs_take_every_press_inside_them() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "vignette", idle);
    assert_takes_presses(&rt, "header");
    assert_takes_presses(&rt, "tool-row");

    // The stack panel: its header, its rows' blank parts and the room under them.
    tap(&mut rt, "stack");
    settled(&mut rt);
    assert_takes_presses(&rt, "panel-shell");

    // A tool's panel, and its instance menu.
    tap(&mut rt, "tool-builtin.vignette");
    settled(&mut rt);
    assert_takes_presses(&rt, "panel-shell");
    tap(&mut rt, "instance-dropdown-builtin.vignette");
    assert!(rt.state.instance_menu);
    assert_takes_presses(&rt, "instance-menu");
    // A tap on the menu's background keeps it open.
    let menu = element_rect(&rt, "instance-menu");
    rt.pointer_down(menu[0] + 6.0, menu[1] + 6.0);
    rt.pointer_up(menu[0] + 6.0, menu[1] + 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.instance_menu, "the menu stayed open");
    rt.update(|s, _| s.instance_menu = false);

    // The tools browser.
    tap(&mut rt, "tool-more");
    settled(&mut rt);
    assert_takes_presses(&rt, "panel-shell");

    // The rename dialog: a tap on its card keeps it open.
    tap(&mut rt, "stack");
    settled(&mut rt);
    let id = rt.state.rec.as_ref().unwrap().stack[0].id();
    rt.frame(1.0);
    tap(&mut rt, &format!("rename-{}", id.0));
    assert!(rt.state.rename.is_some());
    rt.frame(1.0);
    assert_takes_presses(&rt, "rename-dialog");
    let card = element_rect(&rt, "rename-dialog");
    rt.pointer_down(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.pointer_up(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.rename.is_some(), "the dialog stayed open");
}

/// Whether `entries` (masks' adjustments included) hold the entry `id`.
fn holds(entries: &[StackEntry], id: InstanceId) -> bool {
    entries
        .iter()
        .any(|e| e.id() == id || matches!(e, StackEntry::Masked(m) if holds(&m.entries, id)))
}

#[test]
fn every_stack_entry_deletes_from_its_x_and_undo_brings_it_back() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "vignette", idle);
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    let mask = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .find(|e| matches!(e, StackEntry::Masked(_)))
        .map(StackEntry::id)
        .expect("the mask in the stack");
    crate::masks::tests::adjust(&mut rt);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settled(&mut rt);
    tap(&mut rt, "mask-done");
    settled(&mut rt);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    let vignette = stack[0].id();
    let StackEntry::Masked(m) = stack.iter().find(|e| e.id() == mask).unwrap() else {
        unreachable!()
    };
    let adjustment = m.entries[0].id();

    tap(&mut rt, "stack");
    settled(&mut rt);
    // Each row's last button is its ×, labelled for what it deletes.
    for id in [vignette, mask, adjustment] {
        let x = element(&rt, &format!("remove-{}", id.0));
        assert!(
            x.label.as_deref().is_some_and(|l| l.starts_with("Delete ")),
            "{:?}",
            x.label
        );
        let row = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && x.path.starts_with(&e.path) && e.path != x.path)
            .find(|e| e.key.as_deref() == Some(&format!("entry-{}", id.0)))
            .expect("its row");
        let last = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && e.path.starts_with(&row.path) && e.role == "button")
            .map(|e| e.rect[0])
            .fold(f32::MIN, f32::max);
        assert_eq!(x.rect[0], last, "× is the row's last button");
    }

    for id in [adjustment, mask, vignette] {
        let before = rt.state.rec.as_ref().unwrap().stack.clone();
        tap(&mut rt, &format!("remove-{}", id.0));
        settled(&mut rt);
        assert!(!holds(&rt.state.rec.as_ref().unwrap().stack, id), "deleted");
        assert!(
            rt.state.rename.is_none() && !rt.state.instance_menu,
            "no confirmation"
        );
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert_eq!(
            rt.state.rec.as_ref().unwrap().stack,
            before,
            "undo brings it back"
        );
        if panel_view(&rt.state) != PanelView::Stack {
            tap(&mut rt, "stack");
            settled(&mut rt);
        }
    }
}

#[test]
fn on_photo_is_the_drawn_photo() {
    let zoom = ZoomView::default();
    // A 2:1 photo in a 400×400 stage fits as 400×200, centred.
    let at = |x, y| on_photo(&zoom, [400.0, 400.0], 2.0, [x, y]);
    assert!(at(200.0, 200.0) && at(1.0, 101.0) && at(399.0, 299.0));
    assert!(!at(200.0, 99.0) && !at(200.0, 301.0));
}

#[test]
fn only_a_tap_on_the_photo_hides_the_controls_or_zooms() {
    let mut rt = opened();
    rt.frame(1.0);
    // The 320×200 photo fits the stage's width, leaving room above and below it.
    let stage = element_rect(&rt, "preview");
    let aspect = rt.state.preview_aspect();
    let photo = rt.state.zoom.image_rect(stage[2], stage[3], aspect);
    assert!(
        photo[1] > 20.0,
        "room above the photo: {photo:?} in {stage:?}"
    );
    let (x, above) = (stage[0] + stage[2] * 0.5, stage[1] + photo[1] * 0.5);
    let tap_at = |rt: &mut Rt, y: f32| {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    // Off the photo: no hide, and a double-tap there doesn't zoom.
    tap_at(&mut rt, above);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.chrome_hidden && rt.state.pending_chrome_toggle.is_none());
    rt.frame(1.0);
    tap_at(&mut rt, above);
    rt.frame(0.05);
    tap_at(&mut rt, above);
    settle(&mut rt, "no zoom", idle);
    assert!(
        !rt.state.zoom.is_zoomed(),
        "a double-tap off the photo doesn't zoom"
    );
    assert!(!rt.state.chrome_hidden);

    // On the photo the tap hides the controls, and off it nothing shows them again.
    rt.frame(1.0);
    tap_at(&mut rt, stage[1] + photo[1] + photo[3] * 0.5);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        rt.state.chrome_hidden,
        "a tap on the photo hides the controls"
    );
    settle(&mut rt, "hidden", idle);
    let stage = element_rect(&rt, "preview");
    let photo = rt.state.zoom.image_rect(stage[2], stage[3], aspect);
    rt.frame(1.0);
    tap_at(&mut rt, stage[1] + photo[1] * 0.5);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        rt.state.chrome_hidden,
        "a tap off the photo keeps them hidden"
    );
    rt.frame(1.0);
    tap_at(&mut rt, stage[1] + photo[1] + photo[3] * 0.5);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.chrome_hidden, "a tap on the photo shows them");
}

#[test]
fn a_panel_header_stays_pinned_while_its_rows_scroll_under_it() {
    // Short enough that Basic's rows scroll.
    let mut rt = opened_at((390.0, 600.0));
    tap(&mut rt, "tool-builtin.basic");
    settled(&mut rt);
    let id = match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("Basic's panel, not {v:?}"),
    };
    let header_key = format!("tool-header-{}", id.0);
    let shell = element_rect(&rt, "panel-shell");
    let header = element_rect(&rt, &header_key);
    let rows = element_rect(&rt, &format!("panel-tool-{}", id.0));
    let panel = element_rect(&rt, "panel");
    assert!(
        rows[3] > panel[3],
        "the rows overflow: {rows:?} in {panel:?}"
    );
    // The header sits at the panel's top, out of the scrolling part.
    assert!((header[1] - shell[1]).abs() < 0.5, "{header:?} {shell:?}");
    assert!(
        panel[1] >= header[1] + header[3] - 0.5,
        "{panel:?} {header:?}"
    );
    for key in [
        format!("add-instance-{}", id.0),
        format!("reset-{}", id.0),
        format!("toggle-tool-{}", id.0),
    ] {
        assert!(
            element(&rt, &key)
                .path
                .starts_with(&element(&rt, "panel-header").path),
            "{key} is in the pinned header"
        );
    }

    // Scrolling moves the rows under it and leaves the header where it was.
    rt.wheel_xy(
        panel[0] + panel[2] * 0.5,
        panel[1] + panel[3] * 0.5,
        0.0,
        -400.0,
    );
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let scrolled = element_rect(&rt, &format!("panel-tool-{}", id.0));
    assert!(
        scrolled[1] < rows[1] - 10.0,
        "the rows scrolled: {scrolled:?}"
    );
    assert_eq!(element_rect(&rt, &header_key), header, "the header stayed");
    // Rows above the scroller's top are clipped there: nothing of them takes a press over the
    // header.
    let (hx, hy) = (header[0] + header[2] * 0.4, header[1] + header[3] * 0.5);
    let hit = rt.element_at(hx, hy).expect("something under the header");
    assert!(
        !hit.path().contains(&format!("panel-tool-{}", id.0)),
        "a row shows over the header: {}",
        hit.path()
    );
}
