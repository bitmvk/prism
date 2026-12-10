//! Headless tests of the editor's chrome: the floating stack button, panels, bars and
//! dialogs taking every press inside them, deleting stack entries, photo taps (closing an open
//! panel first), swiping panels shut by their header, panel flings, panel headers
//! pinned over scrolling rows, horizontal controls leaving vertical swipes to the panel, and
//! dragging adjustments into and out of masks in the stack panel.

use super::*;
use crate::masks::tests::{Rt, settled};
use crate::tests::{element_rect, idle, opened, opened_at, settle, tap, toggle_stack};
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

/// What a tap on the chrome must leave alone: whether the controls are hidden or about to
/// toggle, and the photo's zoom and pan (and any zoom animation).
fn photo_state(rt: &Rt) -> (bool, bool, f32, [f32; 2], bool) {
    let s = &rt.state;
    (
        s.chrome_hidden,
        s.pending_chrome_toggle.is_some(),
        s.zoom.zoom,
        s.zoom.pan,
        s.zoom_anim.is_some(),
    )
}

/// Taps the background of the element keyed `key` on a 12-point grid (each point where no
/// control inside it is under the finger, within the 390×844 window), one tap at a time, and
/// checks none of them reaches what lies under it.
fn tap_background(rt: &mut Rt, key: &str) {
    let e = element(rt, key);
    let inside = format!("{}/", e.path);
    let [x, y, w, h] = e.rect;
    let (x1, y1) = ((x + w).min(390.0), (y + h).min(844.0));
    let mut taps = 0;
    let mut py = y.max(0.0) + 2.0;
    while py < y1 - 1.0 {
        let mut px = x.max(0.0) + 2.0;
        while px < x1 - 1.0 {
            let hit = rt
                .element_at_with(px, py, Pick::new().interactive(true))
                .map(|h| h.path().to_string());
            if !hit.as_ref().is_some_and(|h| h.starts_with(&inside)) {
                assert!(has(rt, key), "`{key}` went away");
                let before = photo_state(rt);
                rt.pointer_down(px, py);
                rt.pointer_up(px, py);
                rt.frame(1.0 / 60.0);
                assert_eq!(
                    photo_state(rt),
                    before,
                    "a tap at ({px}, {py}) on `{key}`'s background went to {hit:?}"
                );
                // Past the double-tap window, so the next tap is a tap of its own.
                rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
                assert_eq!(photo_state(rt), before, "at ({px}, {py}) on `{key}`");
                taps += 1;
            }
            px += 12.0;
        }
        py += 12.0;
    }
    assert!(taps > 0, "`{key}` has a background");
}

/// Zooms the photo in about the stage's centre.
fn zoom_in(rt: &mut Rt, zoom: f32) {
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom.stage_size();
        s.zoom
            .zoom_at(zoom, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
        s.schedule_zoom_tiles(Quality::Final);
    });
    settled(rt);
    assert!(rt.state.zoom.is_zoomed());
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
            (key == "stack" || key.starts_with("tool-builtin.") || key == "tool-all")
                .then_some((e.rect[0], key))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells
}

#[test]
fn a_tap_on_a_panel_bar_or_dialog_never_reaches_the_photo() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "vignette", idle);
    close_panels(&mut rt.state);
    // Zoomed, a leaked tap could also reset the zoom (the reset pill) or zoom further.
    zoom_in(&mut rt, 2.0);
    assert!(can_toggle_chrome(&rt.state));
    tap_background(&mut rt, "header");
    tap_background(&mut rt, "tool-row");

    // The stack panel: its header, its rows' blank parts and the room under them.
    toggle_stack(&mut rt);
    settled(&mut rt);
    tap_background(&mut rt, "panel-shell");

    // A tool's panel, and its instance menu.
    tap(&mut rt, "tool-builtin.vignette");
    settled(&mut rt);
    tap_background(&mut rt, "panel-shell");
    tap(&mut rt, "instance-dropdown-builtin.vignette");
    assert!(rt.state.instance_menu);
    // A tap on the menu's background keeps it open.
    let menu = element_rect(&rt, "instance-menu");
    rt.pointer_down(menu[0] + 6.0, menu[1] + 6.0);
    rt.pointer_up(menu[0] + 6.0, menu[1] + 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.instance_menu, "the menu stayed open");
    rt.update(|s, _| s.instance_menu = false);

    // The tools browser.
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    tap_background(&mut rt, "panel-shell");

    // A toast over the photo (kept up for the test).
    close_panels(&mut rt.state);
    settled(&mut rt);
    rt.update(|s, _| s.show_toast("Saved", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    rt.state.toast.as_mut().unwrap().expires_at = Some(1.0e6);
    tap_background(&mut rt, "toast");
    rt.state.toast = None;

    // The rename dialog: a tap on its card keeps it open.
    toggle_stack(&mut rt);
    settled(&mut rt);
    let id = rt.state.rec.as_ref().unwrap().stack[0].id();
    rt.frame(1.0);
    tap(&mut rt, &format!("rename-{}", id.0));
    assert!(rt.state.rename.is_some());
    rt.frame(1.0);
    let card = element_rect(&rt, "rename-dialog");
    rt.pointer_down(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.pointer_up(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.rename.is_some(), "the dialog stayed open");
}

#[test]
fn a_tap_on_the_mask_rail_or_layers_panel_never_reaches_the_photo() {
    let mut rt = opened();
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    close_panels(&mut rt.state);
    settled(&mut rt);
    // Zoomed, the photo fills the stage.
    zoom_in(&mut rt, 3.0);
    assert!(
        can_toggle_chrome(&rt.state),
        "a tap on the photo would hide"
    );
    // The selected mask's Layers panel: +, Hide/Show, Invert, Feather and ⋯.
    tap(&mut rt, crate::masks::CURRENT);
    settled(&mut rt);
    for key in [
        "mask-add-layer",
        "mask-hide",
        "mask-invert",
        "mask-feather",
        "mask-actions",
    ] {
        assert!(has(&rt, key), "{key}");
    }
    tap_background(&mut rt, "mask-rail-host");
    tap_background(&mut rt, "panel-shell");

    // The type dialog and the mask's menu: a tap on their cards keeps them open and leaves
    // the photo alone.
    for (open, card) in [("mask-new", "mask-picker"), ("mask-actions", "mask-menu")] {
        tap(&mut rt, open);
        settled(&mut rt);
        let r = element_rect(&rt, card);
        let before = photo_state(&rt);
        for (x, y) in [
            (r[0] + 3.0, r[1] + 3.0),
            (r[0] + r[2] - 3.0, r[1] + r[3] - 3.0),
        ] {
            rt.pointer_down(x, y);
            rt.pointer_up(x, y);
            rt.frame(1.0 / 60.0);
            rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
            assert!(has(&rt, card), "`{card}` stayed open");
            assert_eq!(photo_state(&rt), before, "at ({x}, {y}) on `{card}`");
        }
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        settled(&mut rt);
        assert!(!has(&rt, card), "`{card}` closed");
    }
}

#[test]
fn a_tap_on_the_stack_panel_while_it_opens_over_a_zoomed_photo_stays_on_it() {
    let mut rt = opened();
    zoom_in(&mut rt, 2.5);
    assert!(has(&rt, "reset-zoom"));
    rt.frame(1.0);
    tap(&mut rt, "stack");
    // The stage shrinks with the opening panel, so the zoomed photo's reset pill stays above
    // it; a tap on the panel part-way open stays on the panel.
    let mut at = None;
    for _ in 0..15 {
        let shell = element_rect(&rt, "panel-shell");
        let pill = element_rect(&rt, "reset-zoom");
        assert!(pill[1] + pill[3] <= shell[1] + 0.5, "{pill:?} over {shell:?}");
        if rt.state.stage_anim.is_some() && shell[3] > 40.0 {
            at = Some((shell[0] + shell[2] * 0.5, shell[1] + 20.0));
            break;
        }
        rt.frame(1.0 / 60.0);
    }
    let (x, y) = at.expect("the panel part-way open");
    let before = photo_state(&rt);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    assert_eq!(photo_state(&rt), before);
    settled(&mut rt);
    assert!(rt.state.zoom.is_zoomed(), "still zoomed");
    assert!(!rt.state.chrome_hidden && rt.state.pending_chrome_toggle.is_none());
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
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
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settled(&mut rt);
    tap(&mut rt, "mask-done");
    settled(&mut rt);
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    let vignette = stack[0].id();
    let StackEntry::Masked(m) = stack.iter().find(|e| e.id() == mask).unwrap() else {
        unreachable!()
    };
    let adjustment = m.entries[0].id();

    toggle_stack(&mut rt);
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
            toggle_stack(&mut rt);
            settled(&mut rt);
        }
    }
}

#[test]
fn on_photo_is_the_drawn_photo() {
    let zoom = ZoomView::default();
    // A 2:1 photo in a 400×400 stage fits as 400×200 less the margin, centred.
    let m = FIT_MARGIN;
    let (w, h) = (400.0 - 2.0 * m, (400.0 - 2.0 * m) * 0.5);
    let (top, bottom) = (200.0 - h * 0.5, 200.0 + h * 0.5);
    let at = |x, y| on_photo(&zoom, [400.0, 400.0], 2.0, [x, y]);
    assert!(at(200.0, 200.0) && at(m + 1.0, top + 1.0) && at(m + w - 1.0, bottom - 1.0));
    assert!(!at(200.0, top - 1.0) && !at(200.0, bottom + 1.0) && !at(m - 1.0, 200.0));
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

    // On the photo the tap hides the controls; while hidden, a tap anywhere on the stage
    // shows them again.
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
        !rt.state.chrome_hidden,
        "a tap off the photo shows them while hidden"
    );
    assert!(!rt.state.zoom.is_zoomed());
}

/// The drawn photo's rect in window points, and its stage's.
fn photo_rect(rt: &mut Rt) -> ([f32; 4], [f32; 4]) {
    rt.frame(1.0);
    let stage = element_rect(rt, "preview");
    let aspect = rt.state.preview_aspect();
    let [x, y, w, h] = rt.state.zoom.image_rect(stage[2], stage[3], aspect);
    ([stage[0] + x, stage[1] + y, w, h], stage)
}

fn tap_xy(rt: &mut Rt, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
}

/// A point on the visible part of the drawn photo, and one on the stage beside it.
fn on_and_off_the_photo(rt: &mut Rt) -> ((f32, f32), (f32, f32)) {
    let (p, st) = photo_rect(rt);
    let (x0, x1) = (p[0].max(st[0]), (p[0] + p[2]).min(st[0] + st[2]));
    let (y0, y1) = (p[1].max(st[1]), (p[1] + p[3]).min(st[1] + st[3]));
    let on = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
    let off = if y0 - st[1] > 6.0 {
        (on.0, (st[1] + y0) * 0.5)
    } else if x0 - st[0] > 6.0 {
        ((st[0] + x0) * 0.5, on.1)
    } else if st[0] + st[2] - x1 > 6.0 {
        ((x1 + st[0] + st[2]) * 0.5, on.1)
    } else {
        panic!("the photo {p:?} fills the stage {st:?}")
    };
    (on, off)
}

/// Off the photo a tap leaves the controls; on it, it hides them; while hidden a tap off it
/// shows them again. Zoom and pan stay as they were.
fn photo_taps_hide_and_show(rt: &mut Rt, what: &str) {
    let view = (rt.state.zoom.zoom, rt.state.zoom.pan);
    let (on, off) = on_and_off_the_photo(rt);
    tap_xy(rt, off);
    assert!(!rt.state.chrome_hidden, "{what}: off the photo, no hide");
    tap_xy(rt, on);
    assert!(rt.state.chrome_hidden, "{what}: on the photo, hidden");
    settle(rt, "hidden", idle);
    let (_, off) = on_and_off_the_photo(rt);
    tap_xy(rt, off);
    assert!(
        !rt.state.chrome_hidden,
        "{what}: shown again from off the photo"
    );
    settle(rt, "shown", idle);
    assert_eq!(
        (rt.state.zoom.zoom, rt.state.zoom.pan),
        view,
        "{what}: the view stayed"
    );
}

#[test]
fn photo_taps_follow_the_photo_zoomed_panned_and_rotated() {
    let mut rt = opened();
    // Zoomed, with room above and below the 320×200 photo.
    zoom_in(&mut rt, 1.4);
    photo_taps_hide_and_show(&mut rt, "zoomed");
    // Panned sideways.
    zoom_in(&mut rt, 2.5);
    rt.update(|s, _| s.zoom.pan = [80.0, 0.0]);
    settled(&mut rt);
    photo_taps_hide_and_show(&mut rt, "panned");

    // Turned a quarter: a tall photo, with room beside it.
    let mut rt = opened();
    let id = crate::tests::open_geometry_tab(&mut rt);
    let rotate90 = [Seg::Key("crop".into()), Seg::Key("rotate90".into())];
    rt.update(|s, _| set_param_value(s, id, &rotate90, ParamValue::Enum(1), Quality::Final));
    close_panels(&mut rt.state);
    settled(&mut rt);
    assert!(rt.state.preview_aspect() < 1.0, "rotated to portrait");
    photo_taps_hide_and_show(&mut rt, "rotated");
}

#[test]
fn photo_taps_neither_hide_nor_zoom_in_crop_or_guided() {
    let check = |rt: &mut Rt, what: &str| {
        let (on, off) = on_and_off_the_photo(rt);
        for p in [on, off] {
            tap_xy(rt, p);
            assert!(!rt.state.chrome_hidden, "{what}: no hide at {p:?}");
            assert!(rt.state.pending_chrome_toggle.is_none());
        }
    };
    // Crop & Rotate (Geometry opens on it).
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settled(&mut rt);
    assert!(crop_view(&rt.state).is_some(), "the crop view");
    check(&mut rt, "crop");

    // Guided Upright's panel.
    let mut rt = opened();
    let id = crate::tests::open_geometry_tab(&mut rt);
    crate::tests::open_guided_panel(&mut rt, id);
    check(&mut rt, "guided");
}

#[test]
fn a_double_tap_needs_both_taps_on_the_photo() {
    let mut rt = opened();
    let (on, off) = on_and_off_the_photo(&mut rt);
    // The first tap on the photo, the second off it: no zoom, and no hide.
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    rt.frame(0.05);
    rt.pointer_down(off.0, off.1);
    rt.pointer_up(off.0, off.1);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "no zoom", idle);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.zoom.is_zoomed(), "no zoom");
    assert!(!rt.state.chrome_hidden);

    // Nor does the double-tap-and-drag zoom start from off the photo.
    rt.frame(1.0);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    rt.frame(0.05);
    rt.pointer_down(off.0, off.1);
    for i in 1..=10 {
        rt.pointer_move(off.0, off.1 + 8.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(off.0, off.1 + 80.0);
    settle(&mut rt, "no drag zoom", idle);
    assert_eq!(rt.state.zoom.zoom, 1.0, "no drag zoom");

    // Both on the photo, it zooms.
    rt.frame(1.0);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    rt.frame(0.05);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    settle(&mut rt, "zoom", idle);
    assert!(rt.state.zoom.is_zoomed());
}

#[test]
fn a_panel_header_stays_pinned_while_its_rows_scroll_under_it() {
    // Short enough that Tone's rows scroll.
    let mut rt = opened_at((390.0, 600.0));
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let id = match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("Tone's panel, not {v:?}"),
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

/// The panel's header keyed `header` is drawn in the panel's pinned header, above the
/// scrolling part, and stays put when the rows are scrolled.
fn assert_pinned_header(rt: &mut Rt, header: &str) {
    settled(rt);
    let pinned = element(rt, "panel-header");
    assert!(
        element(rt, header).path.starts_with(&pinned.path),
        "`{header}` is in the pinned header"
    );
    let at = element_rect(rt, header);
    let panel = element_rect(rt, "panel");
    assert!(panel[1] >= at[1] + at[3] - 0.5, "{panel:?} under {at:?}");
    rt.wheel_xy(
        panel[0] + panel[2] * 0.5,
        panel[1] + panel[3] * 0.5,
        0.0,
        -400.0,
    );
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(element_rect(rt, header), at, "`{header}` stayed");
}

#[test]
fn every_panel_pins_its_header() {
    let mut rt = opened_at((390.0, 600.0));
    toggle_stack(&mut rt);
    assert_pinned_header(&mut rt, "stack-header");
    tap(&mut rt, "tool-all");
    assert_pinned_header(&mut rt, "tools-header");

    let id = crate::tests::open_geometry_tab(&mut rt);
    crate::tests::open_guided_panel(&mut rt, id);
    assert_pinned_header(&mut rt, "guided-header");

    // A raw photo's RAW panel and its lens profiles.
    let mut rt = opened_at((390.0, 600.0));
    crate::tests::open_via(&mut rt, "raw.dng", crate::tests::synthetic_dng(96, 64));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    tap(&mut rt, "tool-raw");
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    assert_pinned_header(&mut rt, "raw-header");
    tap(&mut rt, "raw-lens-profiles");
    assert_pinned_header(&mut rt, "lens-profiles-header");
}

#[test]
fn mask_layer_and_feather_panels_pin_their_headers() {
    let mut rt = opened_at((390.0, 600.0));
    let layer = crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    assert_pinned_header(&mut rt, &format!("tool-header-{}", layer.0));
    // Back from the layer: its Layers panel.
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(matches!(panel_view(&rt.state), PanelView::MaskLayers(_)));
    assert_pinned_header(&mut rt, "mask-layers-header");
    tap(&mut rt, "mask-feather");
    assert!(matches!(panel_view(&rt.state), PanelView::MaskFeather(_)));
    assert_pinned_header(&mut rt, "mask-feather-header");
}

#[test]
fn the_raw_entry_has_no_delete() {
    let mut rt = opened();
    crate::tests::open_via(&mut rt, "raw.dng", crate::tests::synthetic_dng(96, 64));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    toggle_stack(&mut rt);
    settled(&mut rt);
    let raw = element(&rt, "entry-raw");
    let inside = format!("{}/", raw.path);
    let buttons: Vec<String> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.path.starts_with(&inside))
        .filter_map(|e| e.key)
        .filter(|k| k.starts_with("remove-"))
        .collect();
    assert!(buttons.is_empty(), "{buttons:?}");
}

/// Drags the element keyed `key` with a finger from its centre along `moves` (each the travel
/// since the press), a frame apart from touch time `t`, then lifts it.
fn finger_drag(rt: &mut Rt, key: &str, t: f64, moves: &[(f32, f32)]) {
    let at = rt.find(key).unwrap_or_else(|| panic!("no `{key}`"));
    finger_drag_at(rt, at, t, moves);
}

/// [`finger_drag`] from the window point `(x, y)`.
fn finger_drag_at(rt: &mut Rt, (x, y): (f32, f32), mut t: f64, moves: &[(f32, f32)]) {
    use rune::TouchPhase;
    rt.touch(1, TouchPhase::Started, x, y, t);
    let mut last = (x, y);
    for (dx, dy) in moves {
        t += 1.0 / 60.0;
        last = (x + dx, y + dy);
        rt.touch(1, TouchPhase::Moved, last.0, last.1, t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, TouchPhase::Ended, last.0, last.1, t + 0.01);
    rt.frame(1.0);
}

/// A swipe up whose first points go sideways (as a thumb's often do), then drifts sideways
/// as it goes up: Rune hands it to the control under it, which must scroll the panel.
const THUMB_SWIPE_UP: [(f32, f32); 8] = [
    (9.0, -2.0),
    (11.0, -10.0),
    (13.0, -18.0),
    (16.0, -30.0),
    (19.0, -42.0),
    (22.0, -54.0),
    (25.0, -66.0),
    (28.0, -78.0),
];

#[test]
fn a_swipe_up_on_a_channel_mixer_cell_scrolls_the_panel_and_leaves_the_value() {
    // A window short enough that the mixer's panel scrolls.
    let mut rt = crate::tests::opened_at((390.0, 560.0));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(&mut rt, "mixer", idle);
    let id = rt.state.selected.unwrap();
    let path = [Seg::Key("matrix".into())];
    let cell = |rt: &Rt, i: usize| match current_value(&rt.state, id, &path) {
        Some(ParamValue::Matrix3(m)) => m.0[i / 3][i % 3],
        v => panic!("{v:?}"),
    };
    rt.frame(1.0);
    let key = format!("{}-0", param_key(id, &path));
    let before = element_rect(&rt, &key);
    finger_drag(&mut rt, &key, 10.0, &THUMB_SWIPE_UP);
    assert_eq!(cell(&rt, 0), 1.0, "the value stays");
    let after = element_rect(&rt, &key);
    assert!(
        after[1] < before[1] - 20.0,
        "the panel scrolled: {before:?} → {after:?}"
    );
    rt.frame(1.0);

    // Sideways, the cell still drags: 0.01 a point, all the travel since the press.
    let moves: Vec<(f32, f32)> = (1..=6).map(|i| (6.0 * i as f32, 1.0)).collect();
    finger_drag(&mut rt, &key, 20.0, &moves);
    assert!(
        (cell(&rt, 0) - 1.36).abs() < 0.02,
        "dragged: {}",
        cell(&rt, 0)
    );
}

#[test]
fn a_swipe_up_on_a_slider_leaves_its_value() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let id = match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("{v:?}"),
    };
    let path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    let key = param_key(id, &path);
    let before = current_scalar(&rt.state, id, &path);
    finger_drag(&mut rt, &key, 10.0, &THUMB_SWIPE_UP);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        before,
        "the value stays"
    );
    // Sideways it drags (another slider: a second press on the thumb would be a double-tap).
    let path = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    let key = param_key(id, &path);
    let moves: Vec<(f32, f32)> = (1..=6).map(|i| (10.0 * i as f32, 1.0)).collect();
    finger_drag(&mut rt, &key, 20.0, &moves);
    assert_ne!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "sideways it drags"
    );
}

/// The channel mixer's panel in a window short enough that it scrolls, and how to read its
/// matrix cell `i`.
fn mixer(rt: &mut Rt) -> impl Fn(&Rt, usize) -> f64 + use<> {
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.channel_mixer")));
    settle(rt, "mixer", idle);
    rt.frame(1.0);
    let id = rt.state.selected.unwrap();
    move |rt: &Rt, i: usize| match current_value(&rt.state, id, &[Seg::Key("matrix".into())]) {
        Some(ParamValue::Matrix3(m)) => m.0[i / 3][i % 3],
        v => panic!("{v:?}"),
    }
}

/// The key of the mixer's matrix cell `i`.
fn mixer_cell(rt: &Rt, i: usize) -> String {
    let id = rt.state.selected.unwrap();
    format!("{}-{i}", param_key(id, &[Seg::Key("matrix".into())]))
}

#[test]
fn a_sideways_drag_that_turns_up_keeps_changing_the_value_not_the_scroll() {
    let mut rt = opened_at((390.0, 560.0));
    let cell = mixer(&mut rt);
    let key = mixer_cell(&rt, 0);
    let before = element_rect(&rt, &key);
    // 14 pt right decides a value drag; then 40 pt up, as a thumb fine-tuning drifts.
    let moves = [
        (7.0, 0.0),
        (14.0, 0.0),
        (14.0, -10.0),
        (14.0, -20.0),
        (14.0, -30.0),
        (14.0, -40.0),
    ];
    finger_drag(&mut rt, &key, 10.0, &moves);
    // 0.01 a point for all 14 points since the press, kept on release.
    assert!((cell(&rt, 0) - 1.14).abs() < 1e-4, "{}", cell(&rt, 0));
    assert_eq!(element_rect(&rt, &key), before, "the panel did not scroll");
}

#[test]
fn a_short_release_that_went_more_up_than_sideways_neither_drags_nor_steps() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    let (x, y) = rt.find(&param_key(id, &path)).unwrap();
    let before = current_scalar(&rt.state, id, &path);
    // Off the thumb, where a tap steps the value.
    finger_drag_at(&mut rt, (x - 60.0, y), 10.0, &[(7.0, 0.0), (7.0, 11.0)]);
    assert_eq!(current_scalar(&rt.state, id, &path), before);

    // Sideways, under the 12 pt that decide a drag: the release still drags it (up, where a
    // tap would step down).
    finger_drag_at(&mut rt, (x - 60.0, y), 20.0, &[(5.0, 0.0), (10.0, 1.0)]);
    let after = current_scalar(&rt.state, id, &path).unwrap();
    assert!(after > before.unwrap(), "{before:?} → {after}");
}

#[test]
fn a_second_finger_on_another_control_leaves_the_first_fingers_scroll_alone() {
    use rune::TouchPhase;
    let mut rt = opened_at((390.0, 560.0));
    let cell = mixer(&mut rt);
    let (a, b) = (mixer_cell(&rt, 0), mixer_cell(&rt, 4));
    let (x, y) = rt.find(&a).unwrap();
    let mut t = 10.0;
    let mut finger_1 = |rt: &mut Rt, (dx, dy): (f32, f32), phase| {
        t += 1.0 / 60.0;
        rt.touch(1, phase, x + dx, y + dy, t);
        rt.frame(1.0 / 60.0);
    };
    finger_1(&mut rt, (0.0, 0.0), TouchPhase::Started);
    for at in [(9.0, -2.0), (11.0, -10.0), (13.0, -18.0), (14.0, -24.0)] {
        finger_1(&mut rt, at, TouchPhase::Moved);
    }
    let scrolled = element_rect(&rt, &a)[1];
    // Finger 2 presses and lifts another cell.
    let (bx, by) = rt.find(&b).unwrap();
    rt.touch(2, TouchPhase::Started, bx, by, 11.0);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, bx, by, 11.05);
    rt.frame(1.0 / 60.0);
    // Finger 1 goes on 6 pt: the panel follows it 6 pt, without a jump.
    finger_1(&mut rt, (14.0, -30.0), TouchPhase::Moved);
    let now = element_rect(&rt, &a)[1];
    assert!(
        (scrolled - now - 6.0).abs() < 1.0,
        "{scrolled} → {now}: it went on from where it was"
    );
    finger_1(&mut rt, (14.0, -30.0), TouchPhase::Ended);
    rt.frame(1.0);
    assert_eq!(cell(&rt, 0), 1.0, "still a scroll");
}

/// A photo whose stack (as the panel lists it, top to bottom) holds a radial mask with an HSL
/// adjustment inside, and the top-level Tone, and the stack panel open. Returns the ids of
/// Tone, the mask and HSL.
fn stack_with_a_mask(rt: &mut Rt) -> (InstanceId, InstanceId, InstanceId) {
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(rt, "tone", idle);
    close_panels(&mut rt.state);
    let mask = crate::masks::tests::new_mask(rt);
    crate::masks::tests::adjust(rt);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.hsl")));
    settle(rt, "hsl in the mask", idle);
    rt.update(|s, _| {
        crate::masks::leave(s);
    });
    settled(rt);
    toggle_stack(rt);
    settled(rt);
    let rec = rt.state.rec.as_ref().unwrap();
    let tone = rec
        .stack
        .iter()
        .find(|e| matches!(e, StackEntry::Tool(_)))
        .unwrap()
        .id();
    let hsl = crate::masks::find_stack(&rec.stack, mask).unwrap().entries[0].id();
    (tone, mask, hsl)
}

/// The window y of the middle of stack panel row `id`.
fn row_mid(rt: &Rt, id: InstanceId) -> f32 {
    let r = element_rect(rt, &format!("entry-{}", id.0));
    r[1] + r[3] * 0.5
}

/// Presses row `id`'s handle and moves it so the row's middle is at window y `to`.
fn hold_row_at(rt: &mut Rt, id: InstanceId, to: f32) -> (f32, f32) {
    let (hx, hy) = rt.find(&format!("drag-{}", id.0)).expect("drag handle");
    let dy = to - row_mid(rt, id);
    rt.pointer_down(hx, hy);
    for i in 1..=6 {
        rt.pointer_move(hx, hy + dy * i as f32 / 6.0);
        rt.frame(1.0 / 60.0);
    }
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    (hx, hy + dy)
}

/// The top-level entries' ids, first applied first, and the mask `mask`'s.
fn lists(rt: &Rt, mask: InstanceId) -> (Vec<InstanceId>, Vec<InstanceId>) {
    let rec = rt.state.rec.as_ref().unwrap();
    let top = rec.stack.iter().map(StackEntry::id).collect();
    let inner = crate::masks::find_stack(&rec.stack, mask)
        .unwrap()
        .entries
        .iter()
        .map(StackEntry::id)
        .collect();
    (top, inner)
}

#[test]
fn an_adjustment_dragged_onto_a_mask_goes_inside_it_and_out_again() {
    let mut rt = opened();
    let (tone, mask, hsl) = stack_with_a_mask(&mut rt);
    let mask_row = element_rect(&rt, &format!("entry-{}", mask.0));

    // Tone held over the mask's row: it will land inside, shown indented.
    let at = hold_row_at(&mut rt, tone, mask_row[1] + mask_row[3] * 0.8);
    assert!(
        matches!(rt.state.stack_drag.and_then(|d| d.cross), Some(stack_move::Cross::Into { mask: m, .. }) if m == mask),
        "{:?}",
        rt.state.stack_drag
    );
    let held = element(&rt, &format!("entry-{}", tone.0));
    assert!(
        held.rect[0] > held.target[0] + SUB_STACK_INDENT * 0.8,
        "indented: {held:?}"
    );
    let held_at = held.rect[1];
    rt.pointer_up(at.0, at.1);
    // It flies from where it was let go to its slot in the mask, as a drop within a list glides.
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let flying = element(&rt, &format!("entry-{}", tone.0));
    assert!(
        (flying.rect[1] - flying.target[1]).abs() > 2.0
            && (flying.rect[1] - held_at).abs() < (flying.target[1] - held_at).abs(),
        "on its way from {held_at}: {flying:?}"
    );
    settled(&mut rt);
    let (top, inner) = lists(&rt, mask);
    assert!(!top.contains(&tone), "inside: {top:?} {inner:?}");
    // At the top of the mask's adjustments as listed: applied last.
    assert_eq!(inner, [hsl, tone]);

    // One undo puts it back.
    tap(&mut rt, "undo");
    settled(&mut rt);
    let (top, inner) = lists(&rt, mask);
    assert!(
        top.contains(&tone) && !inner.contains(&tone),
        "back: {top:?} {inner:?}"
    );

    // Held over the lower half of HSL's row, it lands below HSL: applied first.
    toggle_stack(&mut rt);
    if panel_view(&rt.state) != PanelView::Stack {
        toggle_stack(&mut rt);
    }
    settled(&mut rt);
    let hsl_row = element_rect(&rt, &format!("entry-{}", hsl.0));
    let at = hold_row_at(&mut rt, tone, hsl_row[1] + hsl_row[3] * 0.8);
    assert_eq!(
        rt.state.stack_drag.and_then(|d| d.cross),
        Some(stack_move::Cross::Into { mask, at: 1 })
    );
    rt.pointer_up(at.0, at.1);
    settled(&mut rt);
    assert_eq!(lists(&rt, mask).1, [tone, hsl]);
    tap(&mut rt, "undo");
    settled(&mut rt);

    // HSL dragged up out of the mask, above its row: it lands in the stack, out-dented while
    // held.
    toggle_stack(&mut rt);
    if panel_view(&rt.state) != PanelView::Stack {
        toggle_stack(&mut rt);
    }
    settled(&mut rt);
    let mask_row = element_rect(&rt, &format!("entry-{}", mask.0));
    let at = hold_row_at(&mut rt, hsl, mask_row[1] - STACK_ROW_GAP);
    assert!(
        matches!(
            rt.state.stack_drag.and_then(|d| d.cross),
            Some(stack_move::Cross::Out { .. })
        ),
        "{:?}",
        rt.state.stack_drag
    );
    let held = element(&rt, &format!("entry-{}", hsl.0));
    assert!(
        held.rect[0] < held.target[0] - SUB_STACK_INDENT * 0.8,
        "out-dented: {held:?}"
    );
    // The mask's row makes room below the drop point.
    let moved = element(&rt, &format!("entry-{}", mask.0));
    assert!(
        moved.rect[1] > mask_row[1] + STACK_ROW_PITCH * 0.8,
        "{moved:?} from {mask_row:?}"
    );
    rt.pointer_up(at.0, at.1);
    settled(&mut rt);
    let (top, inner) = lists(&rt, mask);
    assert!(
        top.contains(&hsl) && !inner.contains(&hsl),
        "out: {top:?} {inner:?}"
    );
    // Above the mask: applied after it.
    let at = |id| top.iter().position(|x| *x == id).unwrap();
    assert!(at(hsl) > at(mask), "{top:?}");
}

#[test]
fn rows_that_cant_go_inside_a_mask_are_refused_there() {
    let mut rt = opened();
    let (_, mask, _) = stack_with_a_mask(&mut rt);
    close_panels(&mut rt.state);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry", idle);
    toggle_stack(&mut rt);
    settled(&mut rt);
    let geometry = rt
        .state
        .rec
        .as_ref()
        .unwrap()
        .stack
        .iter()
        .find(|e| matches!(e, StackEntry::Tool(i) if i.tool.0 == "builtin.geometry"))
        .unwrap()
        .id();
    let before = rt.state.rec.clone();
    let mask_row = element_rect(&rt, &format!("entry-{}", mask.0));
    let at = hold_row_at(&mut rt, geometry, mask_row[1] + mask_row[3] * 0.8);
    assert_eq!(
        rt.state.stack_drag.and_then(|d| d.cross),
        Some(stack_move::Cross::Refused { mask })
    );
    let held = element(&rt, &format!("entry-{}", geometry.0));
    assert!(held.opacity < 0.9, "it shows it can't drop there: {held:?}");
    rt.pointer_up(at.0, at.1);
    settled(&mut rt);
    assert_eq!(rt.state.rec, before, "nothing moved");
}

/// The Stack cell is an ordinary cell of the tool row, first, in the editor and in Mask mode
/// alike: it scrolls with the other cells, stays while any panel is open, and its tap opens
/// the stack of the place being edited in place of that panel, or closes it.
#[test]
fn the_stack_cell_leads_the_tool_row_and_scrolls_with_it() {
    let mut rt = opened();
    let first = |rt: &Rt| row_cells(rt).first().map(|c| c.1.clone());
    assert_eq!(first(&rt).as_deref(), Some("stack"), "{:?}", row_cells(&rt));
    let b = element(&rt, "stack");
    assert_eq!((b.role, b.label.as_deref()), ("button", Some("Edit stack")));
    // Inside the row's scrolling cells, like a tool's cell.
    let tools = element_rect(&rt, "tools");
    let tone = element_rect(&rt, "tool-builtin.tone");
    assert!(b.rect[0] >= tools[0] && b.rect[0] + b.rect[2] <= tools[0] + tools[2], "{b:?}");
    assert!((b.rect[1] - tone[1]).abs() < 0.5 && (b.rect[3] - tone[3]).abs() < 0.5);

    // It scrolls with the other cells.
    let xs = |rt: &Rt| {
        (
            element_rect(rt, "stack")[0],
            element_rect(rt, "tool-builtin.geometry")[0],
        )
    };
    let before = xs(&rt);
    let (x, y) = (tools[0] + tools[2] * 0.5, tools[1] + tools[3] * 0.5);
    rt.wheel_xy(x, y, -120.0, 0.0);
    rt.frame(1.0);
    let after = xs(&rt);
    let moved = before.0 - after.0;
    assert!(moved > 10.0, "{before:?} {after:?}");
    assert!((moved - (before.1 - after.1)).abs() < 0.5, "{before:?} {after:?}");
    rt.wheel_xy(x, y, 2000.0, 0.0);
    rt.frame(1.0);

    // It stays while a panel is open, and opens the stack in its place; tapped again, it
    // closes it.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(has(&rt, "stack"));
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    settled(&mut rt);
    assert!(has(&rt, "stack"));
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    settled(&mut rt);

    // In Mask mode it leads the same row (a layer's panel covers the row, so not while one
    // is open), and opens the mask's adjustments.
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    assert!(rt.state.masks.layer_selected());
    assert!(!has(&rt, "stack"), "under the layer's panel");
    crate::masks::tests::adjust(&mut rt);
    assert_eq!(first(&rt).as_deref(), Some("stack"), "{:?}", row_cells(&rt));
    assert!(!has(&rt, "tool-layers"));
    assert_eq!(element(&rt, "stack").label.as_deref(), Some("Adjustments"));
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    assert_eq!(place(&rt.state), Place::Mask(mask));
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
}

#[test]
fn the_stack_cell_is_whole_in_a_narrow_window() {
    let rt = opened_at((320.0, 640.0));
    let b = element(&rt, "stack");
    assert_eq!((b.role, b.label.as_deref()), ("button", Some("Edit stack")));
    assert!(
        b.rect[0] >= 0.0 && b.rect[0] + b.rect[2] <= 320.0 && b.rect[2] >= 48.0,
        "{b:?}"
    );
}

#[test]
fn a_tap_on_the_photo_or_the_stage_closes_the_open_panel_and_nothing_else() {
    let mut rt = opened();
    let (on, _) = on_and_off_the_photo(&mut rt);
    // A tool's panel: a tap on the photo (above the panel) closes it, and the controls
    // stay, however long no second tap follows.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    let (on_above, _) = on_and_off_the_photo(&mut rt);
    rt.frame(1.0);
    tap_xy(&mut rt, on_above);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.chrome_hidden && !rt.state.zoom.is_zoomed());
    settled(&mut rt);

    // A double-tap with a panel open: the first tap closes it, the second zooms as any
    // double-tap does, and the controls never hide.
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    rt.frame(1.0);
    rt.pointer_down(on_above.0, on_above.1);
    rt.pointer_up(on_above.0, on_above.1);
    rt.frame(1.0 / 60.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(rt.state.pending_chrome_toggle.is_none() && rt.state.photo_last_tap.is_some());
    rt.frame(0.1);
    rt.pointer_down(on_above.0, on_above.1);
    rt.pointer_up(on_above.0, on_above.1);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    settled(&mut rt);
    assert!(rt.state.zoom.is_zoomed(), "double-tap zoom");
    assert!(!rt.state.chrome_hidden);
    rt.update(|s, _| s.reset_zoom());
    settled(&mut rt);

    // With no panel open, a tap on the photo hides the controls, as before; one off the
    // photo shows them again.
    rt.frame(1.0);
    tap_xy(&mut rt, on);
    assert!(rt.state.chrome_hidden);
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert!(!rt.state.chrome_hidden);
    settled(&mut rt);

    // The stack, the tools browser and RAW-less panels close the same way, from the empty
    // stage beside the photo too.
    for open in ["stack", "tool-all"] {
        tap(&mut rt, open);
        settled(&mut rt);
        assert_ne!(panel_view(&rt.state), PanelView::Hidden, "{open}");
        let (_, off) = on_and_off_the_photo(&mut rt);
        tap_xy(&mut rt, off);
        assert_eq!(panel_view(&rt.state), PanelView::Hidden, "{open}");
        assert!(!rt.state.chrome_hidden, "{open}");
        settled(&mut rt);
    }

    // Mask mode: the Layers panel closes; so does a gradient layer's once placed (a tap while
    // it waits to be placed places it), the mask selected again.
    let layer = crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer), "a tap places it");
    let a = crate::masks::tests::on_photo(&rt, [0.4, 0.5]);
    crate::masks::tests::drag(&mut rt, a, (a.0 + 30.0, a.1));
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    tap_xy(&mut rt, off);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.masks.layer_selected() && !rt.state.chrome_hidden);
    tap(&mut rt, crate::masks::CURRENT);
    assert!(matches!(panel_view(&rt.state), PanelView::MaskLayers(_)));
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn a_brush_layer_keeps_its_taps() {
    let mut rt = opened();
    let layer = crate::masks::tests::add(&mut rt, "builtin.mask.brush");
    let p = crate::masks::tests::on_photo(&rt, [0.5, 0.5]);
    crate::masks::tests::tap_at(&mut rt, p);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer), "still open");
    let strokes = crate::masks::find_stack(
        &rt.state.rec.as_ref().unwrap().stack,
        rt.state.masks.open_mask().unwrap(),
    )
    .unwrap()
    .mask
    .layers[0]
        .source
        .params
        .get_at("strokes")
        .cloned();
    assert!(
        matches!(strokes, Some(ParamValue::Strokes(ref l)) if l.len() == 1),
        "the tap painted: {strokes:?}"
    );
}

#[test]
fn a_mask_layers_panel_covers_the_tool_row_down_to_the_rail() {
    let mut rt = opened();
    for tool in ["builtin.mask.brush", "builtin.mask.radial", "builtin.mask.linear"] {
        let layer = crate::masks::tests::add(&mut rt, tool);
        settled(&mut rt);
        assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
        assert!(!has(&rt, "tool-row"), "{tool}: no tool row under it");
        let shell = element_rect(&rt, "panel-shell");
        let rail = element_rect(&rt, "mask-rail-host");
        assert!(
            (shell[1] + shell[3] - rail[1]).abs() < 1.0,
            "{tool}: the panel {shell:?} ends where the rail {rail:?} starts"
        );
        // The selected mask on the rail goes back to Layers, then closes it: the mask's tool
        // row is back.
        tap(&mut rt, crate::masks::CURRENT);
        settled(&mut rt);
        assert!(matches!(panel_view(&rt.state), PanelView::MaskLayers(_)), "{tool}");
        tap(&mut rt, crate::masks::CURRENT);
        settled(&mut rt);
        assert_eq!(panel_view(&rt.state), PanelView::Hidden, "{tool}");
        assert!(!rt.state.masks.layer_selected());
        let row = element_rect(&rt, "tool-row");
        assert!((row[1] + row[3] - rail[1]).abs() < 1.0, "{tool}: {row:?} on {rail:?}");
    }
}

#[test]
fn a_tool_tapped_under_a_layers_panel_edits_the_open_mask() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "tone", idle);
    close_panels(&mut rt.state);
    let main_tone = rt.state.rec.as_ref().unwrap().stack[0].id();
    let layer = crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    // The row under the layer's panel is the mask's: no Masks, Crop or RAW cells.
    for key in ["tool-masks", "tool-builtin.geometry", "tool-raw"] {
        assert!(rt.find(key).is_none(), "{key}");
    }
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("{:?}", panel_view(&rt.state))
    };
    assert_ne!(id, main_tone, "the main stack's Tone stays shut");
    assert_eq!(rt.state.pending_place(id), Some(Place::Mask(mask)));
    assert_eq!(rt.state.masks.open_mask(), Some(mask));
    assert!(!rt.state.masks.layer_selected());
}

#[test]
fn a_row_dragged_into_a_mask_eases_to_its_indent() {
    let mut rt = opened();
    let (tone, mask, _) = stack_with_a_mask(&mut rt);
    let mask_row = element_rect(&rt, &format!("entry-{}", mask.0));
    let (hx, hy) = rt.find(&format!("drag-{}", tone.0)).expect("drag handle");
    let to = mask_row[1] + mask_row[3] * 0.8;
    let dy = to - row_mid(&rt, tone);
    rt.pointer_down(hx, hy);
    let mut xs = Vec::new();
    for i in 1..=24 {
        rt.pointer_move(hx, hy + dy * (i.min(6) as f32) / 6.0);
        rt.frame(1.0 / 60.0);
        let e = element(&rt, &format!("entry-{}", tone.0));
        if rt
            .state
            .stack_drag
            .is_some_and(|d| matches!(d.cross, Some(stack_move::Cross::Into { .. })))
        {
            xs.push(e.rect[0] - e.target[0]);
        }
    }
    assert!(xs.len() > 4, "{xs:?}");
    assert!(
        xs[0] < SUB_STACK_INDENT * 0.8,
        "it eases in, not jumps: {xs:?}"
    );
    assert!(
        xs.iter()
            .any(|x| *x > SUB_STACK_INDENT * 0.2 && *x < SUB_STACK_INDENT * 0.8),
        "on its way: {xs:?}"
    );
    assert!(
        (xs.last().unwrap() - SUB_STACK_INDENT).abs() < 1.0,
        "indented: {xs:?}"
    );
    rt.pointer_up(hx, hy + dy);
    settled(&mut rt);
}

/// Drags the open panel's header down by `moves` (each the travel since the press, a frame
/// apart), and lifts.
fn pull_header(rt: &mut Rt, moves: &[f32]) {
    let h = element_rect(rt, "panel-header");
    // Its middle: on the header's title or buttons, which a swipe still pulls.
    let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for dy in moves {
        rt.pointer_move(x, y + dy);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(x, y + moves.last().copied().unwrap_or(0.0));
    rt.frame(1.0 / 60.0);
}

/// Flicks a finger down 72 pt at 1080 pt/s from the middle of element `key`.
fn touch_flick_down(rt: &mut Rt, key: &str, t: &mut f64) {
    use rune::TouchPhase;
    let (x, y) = rt.find(key).unwrap_or_else(|| panic!("no `{key}`"));
    rt.frame(1.0);
    *t += 2.0;
    rt.touch(1, TouchPhase::Started, x, y, *t);
    rt.frame(1.0 / 60.0);
    for i in 1..=4 {
        *t += 1.0 / 60.0;
        rt.touch(1, TouchPhase::Moved, x, y + 18.0 * i as f32, *t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, TouchPhase::Ended, x, y + 72.0, *t + 0.005);
    rt.frame(1.0 / 60.0);
    settled(rt);
}

#[test]
fn a_touch_swipe_on_a_header_button_never_presses_it() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let stack = rt.state.rec.as_ref().unwrap().stack.len();
    let mut t = 10.0;
    // From the header's + button: the button keeps the finger and lets it go without a
    // press, so nothing is added (and the panel stays: the header's swipe needs the finger).
    touch_flick_down(&mut rt, &format!("add-instance-{}", id.0), &mut t);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), stack, "no instance added");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    // From the header's title, the same touch flick closes the panel.
    touch_flick_down(&mut rt, &format!("tool-header-title-{}", id.0), &mut t);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "the swipe closed it");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack.len(), stack);
}

#[test]
fn a_panel_swiped_down_by_its_header_closes() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let frame = element_rect(&rt, "panel-frame");
    // While pulled, the panel follows the finger.
    let h = element_rect(&rt, "panel-header");
    let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for i in 1..=10 {
        rt.pointer_move(x, y + 3.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    let pulled = element_rect(&rt, "panel-frame");
    assert!(
        (pulled[1] - frame[1] - 30.0).abs() < 9.0,
        "follows: {pulled:?} from {frame:?}"
    );
    // A short, slow pull springs back.
    rt.frame(0.3);
    rt.pointer_up(x, y + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)), "stays");
    settled(&mut rt);
    rt.frame(1.0);
    assert!((element_rect(&rt, "panel-frame")[1] - frame[1]).abs() < 0.5);

    // Far enough, slowly, it closes, its content carrying on down as it leaves.
    let far: Vec<f32> = (1..=20).map(|i| 8.0 * i as f32).collect();
    pull_header(&mut rt, &far);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    let mut ys = Vec::new();
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        if let Some(e) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("panel-frame") && e.exiting)
        {
            ys.push(e.rect[1]);
        }
    }
    assert!(ys.len() >= 2, "it leaves over frames: {ys:?}");
    assert!(ys[0] > frame[1] + 100.0, "from where it was pulled to: {ys:?}");
    assert!(ys.windows(2).all(|w| w[1] >= w[0] - 0.5), "never back up: {ys:?}");
    assert!(ys.last().unwrap() > &(ys[0] + 10.0), "on down: {ys:?}");
    settled(&mut rt);

    // A quick flick closes it too, though short.
    tap(&mut rt, "stack");
    settled(&mut rt);
    pull_header(&mut rt, &[12.0, 24.0, 40.0]);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    settled(&mut rt);

    // A tap on a header button is still that button's: the browser's edit pencil.
    tap(&mut rt, "tool-all");
    settled(&mut rt);
    tap(&mut rt, "pins-edit");
    assert!(rt.state.pins_editing);
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
}

/// Opens Tone in a short window and swipes up fast on its Exposure slider with a touch,
/// starting sideways so the slider takes the finger (as a thumb's swipe does): 360 pt/s at
/// the lift. Returns Tone and the slider's key.
fn fling_tone_up(rt: &mut Rt) -> (InstanceId, String) {
    use rune::TouchPhase;
    tap(rt, "tool-builtin.tone");
    settled(rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let key = param_key(id, &[Seg::Key("tone".into()), Seg::Key("exposure".into())]);
    let (x, y) = rt.find(&key).unwrap();
    rt.frame(1.0);
    let mut t = 10.0;
    rt.touch(1, TouchPhase::Started, x, y, t);
    t += 1.0 / 60.0;
    rt.touch(1, TouchPhase::Moved, x + 9.0, y - 2.0, t);
    rt.frame(1.0 / 60.0);
    for i in 1..=8 {
        t += 1.0 / 60.0;
        rt.touch(1, TouchPhase::Moved, x + 10.0, y - 2.0 - 6.0 * i as f32, t);
        rt.frame(1.0 / 60.0);
    }
    rt.touch(1, TouchPhase::Ended, x + 10.0, y - 50.0, t + 0.005);
    rt.frame(1.0 / 60.0);
    (id, key)
}

#[test]
fn a_fling_stops_once_its_panel_changes_or_closes() {
    let mut rt = opened_at((390.0, 600.0));
    // Another tool opened from the row: its panel stays at the top.
    fling_tone_up(&mut rt);
    assert!(rt.state.panel_fling.running());
    tap(&mut rt, "tool-builtin.tone_curve");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!rt.state.panel_fling.running());
    assert_eq!(rt.state.panel_scroll.get().offset, 0.0);
    // The panel closed, here by a tap on the photo; one opened right after stays put too.
    tap(&mut rt, "tool-builtin.tone_curve");
    settled(&mut rt);
    fling_tone_up(&mut rt);
    assert!(rt.state.panel_fling.running());
    let (on, _) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, on);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.panel_fling.running());
}

#[test]
fn a_swipe_up_on_a_slider_flings_the_panel_on() {
    use rune::TouchPhase;
    let mut rt = opened_at((390.0, 600.0));
    let (id, key) = fling_tone_up(&mut rt);
    // The helper's touches ended at about 10.2 s.
    let t = 10.2;
    let at_lift = rt.state.panel_scroll.get().offset;
    assert!(at_lift > 20.0, "it scrolled: {at_lift}");
    // It carries on after the lift, slowing, then stops.
    let mut offsets = Vec::new();
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
        offsets.push(rt.state.panel_scroll.get().offset);
    }
    assert!(offsets[2] > at_lift + 4.0, "flings on: {at_lift} {offsets:?}");
    let steps: Vec<f32> = offsets.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps[1] > steps[12] && steps[12] >= 0.0, "slows: {steps:?}");
    assert!(steps[80..].iter().all(|d| d.abs() < 0.01), "stops: {steps:?}");
    assert!(!rt.state.panel_fling.running());
    assert_eq!(
        current_scalar(&rt.state, id, &[Seg::Key("tone".into()), Seg::Key("exposure".into())]),
        Some(0.0),
        "the value stays"
    );

    // A slow swipe that stops before lifting doesn't fling.
    rt.frame(1.0);
    let (x, y) = rt.find(&key).unwrap();
    rt.touch(1, TouchPhase::Started, x, y, t + 2.0);
    rt.touch(1, TouchPhase::Moved, x + 9.0, y + 2.0, t + 2.01);
    rt.frame(1.0 / 60.0);
    for i in 1..=8 {
        rt.touch(1, TouchPhase::Moved, x + 10.0, y + 2.0 + 4.0 * i as f32, t + 2.0 + i as f64 / 60.0);
        rt.frame(1.0 / 60.0);
    }
    rt.frame(0.3);
    rt.touch(1, TouchPhase::Ended, x + 10.0, y + 34.0, t + 2.5);
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.panel_fling.running(), "no fling");
}

#[test]
fn a_slider_drag_tracks_the_finger_from_the_press_once_it_latches() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    let key = param_key(id, &path);
    let r = element_rect(&rt, &key);
    let (x, y) = (r[0] + r[2] * 0.25, r[1] + r[3] * 0.5);
    // Undecided until 12 pt, then the value is where all the points since the press put it:
    // 32 pt move it twice as far as 16 (not 20 against 4, less the 12 it took to decide).
    let drag = |rt: &mut Rt, to: f32, t: f64| {
        rt.update(|s, _| set_param(s, id, &path, 0.0, Quality::Final));
        settled(rt);
        let moves: Vec<(f32, f32)> = (1..=8).map(|i| (to * i as f32 / 8.0, 0.0)).collect();
        finger_drag_at(rt, (x, y), t, &moves);
        current_scalar(&rt.state, id, &path).unwrap()
    };
    let short = drag(&mut rt, 16.0, 10.0);
    let long = drag(&mut rt, 32.0, 20.0);
    assert!(short > 0.0, "{short}");
    assert!(
        (long / short - 2.0).abs() < 0.2,
        "{short} for 16 pt, {long} for 32 pt"
    );
}

#[test]
fn a_bar_over_the_photo_moves_its_fit_and_pan_limits_to_the_rest_of_the_stage() {
    // A 1:2 photo in a 400×400 stage with 56 pt covered at the top: it fits the rest less
    // the fit margin.
    let zoom = ZoomView::default();
    zoom.covers.set([56.0, 0.0, 0.0, 0.0]);
    let stage = [400.0, 400.0];
    let m = FIT_MARGIN;
    let fit = zoom.fit_rect(stage[0], stage[1], 0.5);
    assert!(
        (fit[1] - 56.0 - m).abs() < 0.01 && (fit[3] - (344.0 - 2.0 * m)).abs() < 0.01,
        "{fit:?}"
    );
    assert_eq!(zoom.image_rect(stage[0], stage[1], 0.5), fit, "fit is that rect");
    // Zoomed, the photo pans until its top edge clears the bar, and its bottom the stage's.
    let mut z = zoom.with_zoom_pan(3.0, [0.0, 0.0]);
    z.pan = [0.0, 10_000.0];
    let down = z.image_rect(stage[0], stage[1], 0.5);
    assert!((down[1] - 56.0).abs() < 0.01, "top at the bar: {down:?}");
    z.pan = [0.0, -10_000.0];
    let up = z.image_rect(stage[0], stage[1], 0.5);
    assert!((up[1] + up[3] - 400.0).abs() < 0.01, "bottom at the edge: {up:?}");
    // Without the bar, as before: centred at fit, the margin from the stage's edges.
    zoom.covers.set([0.0; 4]);
    let fit = zoom.fit_rect(stage[0], stage[1], 0.5);
    let h = 400.0 - 2.0 * m;
    assert_eq!(fit, [200.0 - h * 0.25, m, h * 0.5, h]);
}

#[test]
fn in_mask_mode_the_photo_at_fit_eases_when_the_bar_comes_and_goes() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    close_panels(&mut rt.state);
    settled(&mut rt);
    // The drawn photo's top, in points.
    let top = |rt: &Rt| {
        let sc = rt.window_scale();
        crate::tests::drawn_photos(rt)
            .into_iter()
            .map(|(r, _)| r[1] / sc)
            .next()
            .expect("the photo is drawn")
    };
    for hide in [true, false] {
        rt.frame(1.0);
        rt.update(|s, _| s.chrome_hidden = hide);
        let (mut eased, mut last) = (0, top(&rt));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
            let y = top(&rt);
            assert!((y - last).abs() < 12.0, "hide {hide}: it jumped {last} -> {y}");
            if (y - last).abs() > 0.5 {
                eased += 1;
            }
            last = y;
        }
        assert!(eased >= 3, "hide {hide}: the fit eased over {eased} frames");
        assert!(rt.state.stage_anim.is_none(), "and landed");
    }
}

/// Nothing floats over the photo in Mask mode: at fit it sits between the header and the tool
/// row, and zoomed and dragged down as far as it goes, its top edge stops at the stage's top.
#[test]
fn in_mask_mode_the_photo_fits_between_the_header_and_the_tool_row() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    close_panels(&mut rt.state);
    settled(&mut rt);
    let header = element_rect(&rt, "mask-header");
    let row = element_rect(&rt, "tool-row");
    let (photo, _) = photo_rect(&mut rt);
    assert!(photo[1] >= header[1] + header[3] - 0.5, "{photo:?} under {header:?}");
    assert!(photo[1] + photo[3] <= row[1] + 0.5, "{photo:?} above {row:?}");
    zoom_in(&mut rt, 3.0);
    // Off the mask's pin, which sits at the photo's centre and takes a press there.
    let on = (photo[0] + photo[2] * 0.2, photo[1] + photo[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(on.0, on.1);
    for i in 1..=20 {
        rt.pointer_move(on.0, on.1 + 30.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(on.0, on.1 + 600.0);
    settled(&mut rt);
    let (photo, stage) = photo_rect(&mut rt);
    assert!(
        (photo[1] - stage[1]).abs() < 1.0,
        "the top edge stops at the stage's top: {photo:?} {stage:?}"
    );
}

/// The desktop layout turns off what only the phone's touch layout does: the tool row's Stack
/// cell, a tap on the photo hiding the controls or closing the panel, the panel's cap at a
/// third of the window, swiping the panel shut, dragging on the
/// photo to adjust the open tool, and slider drags locking to an axis.
#[test]
fn the_desktop_layout_turns_off_the_phone_only_interactions() {
    let mut rt = opened();
    settled(&mut rt);
    assert!(has(&rt, "stack"), "the phone shows the Stack cell");
    rt.update(|s, _| crate::editor::set_layout(s, Layout::Desktop));
    rt.frame(1.0);
    settled(&mut rt);
    assert!(!has(&rt, "stack"), "no Stack cell");

    let p = element_rect(&rt, "preview");
    let (cx, cy) = (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5);
    let tap_photo = |rt: &mut Rt| {
        rt.frame(1.0);
        rt.pointer_down(cx, cy);
        rt.pointer_up(cx, cy);
        rt.frame(1.0 / 60.0);
        rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
        settled(rt);
    };
    tap_photo(&mut rt);
    assert!(!rt.state.chrome_hidden, "a tap hides nothing");

    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    assert!(rt.state.stage_anim.is_none());
    rt.state.last_layout_window_h.set(300.0);
    assert!(
        panel_height(&rt.state, PanelView::Tool(id)) > 100.0,
        "no cap at a third of the window"
    );
    rt.state.last_layout_window_h.set(0.0);

    tap_photo(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id), "a tap leaves the panel");
    pull_header(&mut rt, &[40.0, 120.0, 200.0]);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id), "no swipe closes it");

    // Dragging on the photo adjusts nothing.
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    for i in 1..=6 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    assert!(!rt.state.photo_adjust.active(), "no adjustment");
    rt.pointer_up(cx + 120.0, cy);
    settled(&mut rt);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, stack, "nothing written");

    // A slider follows a drag at once, even one going mostly up.
    let path = [Seg::Key("tone".into()), Seg::Key("contrast".into())];
    let key = param_key(id, &path);
    let before = current_scalar(&rt.state, id, &path);
    finger_drag(&mut rt, &key, 20.0, &THUMB_SWIPE_UP);
    assert_ne!(current_scalar(&rt.state, id, &path), before, "the value follows");
}

/// A layout switch in the middle of what only the phone does lets it go: hidden controls show
/// again, a half-swiped panel springs back, and a photo drag adjusting a tool and a slider's
/// axis lock end.
#[test]
fn switching_layouts_mid_gesture_leaves_nothing_stuck() {
    let mut rt = opened();
    settled(&mut rt);
    let set = |rt: &mut Rt, layout| rt.update(|s, _| crate::editor::set_layout(s, layout));
    let photo_centre = |rt: &Rt| {
        let p = element_rect(rt, "preview");
        (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5)
    };

    // Hidden controls show again.
    let (cx, cy) = photo_centre(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(rt.state.chrome_hidden, "the phone's tap hid the controls");
    set(&mut rt, Layout::Desktop);
    settled(&mut rt);
    assert!(!rt.state.chrome_hidden, "shown again");
    assert!(has(&rt, "undo"));

    // A half-swiped panel springs back and stays open.
    set(&mut rt, Layout::Phone);
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let h = element_rect(&rt, "panel-header");
    let (hx, hy) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(hx, hy);
    for dy in [20.0, 40.0, 60.0] {
        rt.pointer_move(hx, hy + dy);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.panel_swipe.is_some(), "mid-swipe");
    set(&mut rt, Layout::Desktop);
    assert!(rt.state.panel_swipe.is_none(), "the swipe is let go");
    rt.pointer_up(hx, hy + 200.0);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id), "the panel stays");

    // A photo drag adjusting Tone ends; the rest of the drag adjusts nothing.
    set(&mut rt, Layout::Phone);
    settled(&mut rt);
    let (cx, cy) = photo_centre(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    for i in 1..=3 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.photo_adjust.active(), "the phone adjusts");
    set(&mut rt, Layout::Desktop);
    assert!(!rt.state.photo_adjust.active(), "let go");
    let stack = rt.state.rec.as_ref().unwrap().stack.clone();
    for i in 4..=6 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(cx + 120.0, cy);
    settled(&mut rt);
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, stack, "nothing more written");

    // Slider axis locks are dropped.
    set(&mut rt, Layout::Phone);
    rt.update(|s, _| crate::widgets::axis_down(s, "some-slider"));
    assert!(!rt.state.axis_lock.is_empty());
    set(&mut rt, Layout::Desktop);
    assert!(rt.state.axis_lock.is_empty());
}
