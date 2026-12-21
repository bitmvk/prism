use super::*;
use crate::app_tests::{element_rect, idle, opened, opened_at, settle, tap, toggle_stack};
use crate::geometry::StagePt;
use crate::geometry::StageRect;
use crate::geometry::StageSize;
use crate::masks::tests::{Rt, settled};
use rune::Pick;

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

fn photo_state(rt: &Rt) -> (bool, bool, f32, crate::geometry::StagePt, bool) {
    let s = &rt.state;
    (
        s.session.stage.chrome_hidden,
        s.session.taps.chrome_toggle_asked(),
        s.zoom().zoom,
        s.zoom().pan,
        s.session.view.animation().is_some(),
    )
}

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

fn zoom_in(rt: &mut Rt, zoom: f32) {
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        let stage = s.zoom().stage_size();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(zoom, stage.centre(), aspect, s.session.shown.frame_px);
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
    });
    settled(rt);
    assert!(rt.state.zoom().is_zoomed());
}

fn row_cells(rt: &Rt) -> Vec<(f32, String)> {
    let row = element_rect(rt, crate::tool_row::keys::TOOL_ROW);
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting && e.rect[1] >= row[1] - 1.0)
        .filter_map(|e| {
            let key = e.key?;
            (key == "stack"
                || key.starts_with("tool-bitmvk.")
                || key == crate::tool_row::keys::ALL_TOOLS)
                .then_some((e.rect[0], key))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells
}

#[test]
fn a_tap_on_a_panel_bar_or_dialog_never_reaches_the_photo() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "vignette", idle);
    rt.state.close_panels();
    zoom_in(&mut rt, 2.0);
    assert!(can_toggle_chrome(&rt.state));
    tap_background(&mut rt, crate::chrome::keys::HEADER);
    tap_background(&mut rt, crate::tool_row::keys::TOOL_ROW);

    toggle_stack(&mut rt);
    settled(&mut rt);
    tap_background(&mut rt, crate::chrome::keys::PANEL_SHELL);

    tap(&mut rt, "tool-bitmvk.vignette");
    settled(&mut rt);
    tap_background(&mut rt, crate::chrome::keys::PANEL_SHELL);
    tap(&mut rt, "instance-dropdown-bitmvk.vignette");
    assert!(rt.state.instance_menu);
    let menu = element_rect(&rt, crate::tool_panel::keys::INSTANCE_MENU);
    rt.pointer_down(menu[0] + 6.0, menu[1] + 6.0);
    rt.pointer_up(menu[0] + 6.0, menu[1] + 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.instance_menu, "the menu stayed open");
    rt.update(|s, _| s.instance_menu = false);

    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    tap_background(&mut rt, crate::chrome::keys::PANEL_SHELL);

    rt.state.close_panels();
    settled(&mut rt);
    rt.update(|s, _| s.toast_what_happened("Saved", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    rt.state.toasts.keep_shown();
    tap_background(&mut rt, crate::chrome::keys::TOAST);
    rt.state.toasts.dismiss_all();

    toggle_stack(&mut rt);
    settled(&mut rt);
    let id = rt.state.session.doc.rec().unwrap().stack()[0].id();
    rt.frame(1.0);
    tap(&mut rt, &crate::rename::keys::rename(id));
    assert!(rt.state.rename.is_open());
    rt.frame(1.0);
    let card = element_rect(&rt, "rename-dialog");
    rt.pointer_down(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.pointer_up(card[0] + 6.0, card[1] + card[3] - 6.0);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.rename.is_open(), "the dialog stayed open");
}

#[test]
fn a_tap_on_the_mask_rail_or_layers_panel_never_reaches_the_photo() {
    let mut rt = opened();
    crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    rt.state.close_panels();
    settled(&mut rt);
    zoom_in(&mut rt, 3.0);
    assert!(
        can_toggle_chrome(&rt.state),
        "a tap on the photo would hide"
    );
    tap(&mut rt, crate::masks::CURRENT);
    settled(&mut rt);
    for key in [
        crate::masks::keys::MASK_ADD_LAYER,
        "mask-hide",
        "mask-invert",
        "mask-feather",
        "mask-actions",
    ] {
        assert!(has(&rt, key), "{key}");
    }
    tap_background(&mut rt, crate::masks::keys::MASK_RAIL_HOST);
    tap_background(&mut rt, crate::chrome::keys::PANEL_SHELL);

    for (open, card) in [
        (
            crate::masks::keys::MASK_NEW,
            crate::masks::keys::MASK_PICKER,
        ),
        ("mask-actions", crate::masks::keys::MASK_MENU),
    ] {
        tap(&mut rt, open);
        settled(&mut rt);
        crate::app_tests::come_to_rest(&mut rt, card);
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
    assert!(has(&rt, crate::stage::keys::RESET_ZOOM));
    rt.frame(1.0);
    tap(&mut rt, "stack");
    let mut at = None;
    for _ in 0..15 {
        let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
        let pill = element_rect(&rt, crate::stage::keys::RESET_ZOOM);
        assert!(
            pill[1] + pill[3] <= shell[1] + 0.5,
            "{pill:?} over {shell:?}"
        );
        if rt.state.session.stage.anim.is_some() && shell[3] > 40.0 {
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
    assert!(rt.state.zoom().is_zoomed(), "still zoomed");
    assert!(!rt.state.session.stage.chrome_hidden && !rt.state.session.taps.chrome_toggle_asked());
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
}

fn holds(entries: &[StackEntry], id: InstanceId) -> bool {
    prism_core::edit::index_holding(entries, id).is_some()
}

#[test]
fn every_stack_entry_deletes_from_its_x_and_undo_brings_it_back() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "vignette", idle);
    crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    let mask = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .find(|e| matches!(e, StackEntry::Masked(_)))
        .map(StackEntry::id)
        .expect("the mask in the stack");
    crate::masks::tests::adjust(&mut rt);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settled(&mut rt);
    tap(&mut rt, "mask-done");
    settled(&mut rt);
    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    let vignette = stack[0].id();
    let StackEntry::Masked(m) = stack.iter().find(|e| e.id() == mask).unwrap() else {
        unreachable!()
    };
    let adjustment = m.entries()[0].id();

    toggle_stack(&mut rt);
    settled(&mut rt);
    for id in [vignette, mask, adjustment] {
        let x = element(&rt, &crate::stack_panel::keys::remove(id));
        assert!(
            x.label.as_deref().is_some_and(|l| l.starts_with("Delete ")),
            "{:?}",
            x.label
        );
        let row = rt
            .elements()
            .into_iter()
            .filter(|e| !e.exiting && x.path.starts_with(&e.path) && e.path != x.path)
            .find(|e| e.key.as_deref() == Some(&crate::stack_panel::keys::entry(id)))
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
        let before = rt.state.session.doc.rec().unwrap().stack().to_vec();
        tap(&mut rt, &crate::stack_panel::keys::remove(id));
        settled(&mut rt);
        assert!(
            !holds(rt.state.session.doc.rec().unwrap().stack(), id),
            "deleted"
        );
        assert!(
            !rt.state.rename.is_open() && !rt.state.instance_menu,
            "no confirmation"
        );
        tap(&mut rt, "undo");
        settled(&mut rt);
        assert_eq!(
            rt.state.session.doc.rec().unwrap().stack(),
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
    let m = FIT_MARGIN;
    let (w, h) = (400.0 - 2.0 * m, (400.0 - 2.0 * m) * 0.5);
    let (top, bottom) = (200.0 - h * 0.5, 200.0 + h * 0.5);
    let at = |x, y| {
        on_photo(
            &zoom,
            crate::geometry::StageSize::new(400.0, 400.0),
            crate::geometry::Aspect::of_ratio(2.0),
            crate::geometry::StagePt::new(x, y),
        )
    };
    assert!(at(200.0, 200.0) && at(m + 1.0, top + 1.0) && at(m + w - 1.0, bottom - 1.0));
    assert!(!at(200.0, top - 1.0) && !at(200.0, bottom + 1.0) && !at(m - 1.0, 200.0));
}

#[test]
fn only_a_tap_on_the_photo_hides_the_controls_or_zooms() {
    let mut rt = opened();
    rt.frame(1.0);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let aspect = rt.state.preview_aspect();
    let photo = rt
        .state
        .zoom()
        .image_rect(crate::geometry::StageSize::new(stage[2], stage[3]), aspect);
    assert!(
        photo.origin.y > 20.0,
        "room above the photo: {photo:?} in {stage:?}"
    );
    let (x, above) = (stage[0] + stage[2] * 0.5, stage[1] + photo.origin.y * 0.5);
    let tap_at = |rt: &mut Rt, y: f32| {
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(1.0 / 60.0);
    };

    tap_at(&mut rt, above);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.session.stage.chrome_hidden && !rt.state.session.taps.chrome_toggle_asked());
    rt.frame(1.0);
    tap_at(&mut rt, above);
    rt.frame(0.05);
    tap_at(&mut rt, above);
    settle(&mut rt, "no zoom", idle);
    assert!(
        !rt.state.zoom().is_zoomed(),
        "a double-tap off the photo doesn't zoom"
    );
    assert!(!rt.state.session.stage.chrome_hidden);

    rt.frame(1.0);
    tap_at(&mut rt, stage[1] + photo.origin.y + photo.size.height * 0.5);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        rt.state.session.stage.chrome_hidden,
        "a tap on the photo hides the controls"
    );
    settle(&mut rt, "hidden", idle);
    let stage = element_rect(&rt, crate::stage::keys::PREVIEW);
    let photo = rt
        .state
        .zoom()
        .image_rect(crate::geometry::StageSize::new(stage[2], stage[3]), aspect);
    rt.frame(1.0);
    tap_at(&mut rt, stage[1] + photo.origin.y * 0.5);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "a tap off the photo shows them while hidden"
    );
    assert!(!rt.state.zoom().is_zoomed());
}

fn photo_rect(rt: &mut Rt) -> ([f32; 4], [f32; 4]) {
    rt.frame(1.0);
    let stage = element_rect(rt, crate::stage::keys::PREVIEW);
    let aspect = rt.state.preview_aspect();
    let photo = rt
        .state
        .zoom()
        .image_rect(crate::geometry::StageSize::new(stage[2], stage[3]), aspect);
    (
        [
            stage[0] + photo.origin.x,
            stage[1] + photo.origin.y,
            photo.size.width,
            photo.size.height,
        ],
        stage,
    )
}

fn tap_xy(rt: &mut Rt, (x, y): (f32, f32)) {
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
}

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

fn photo_taps_hide_and_show(rt: &mut Rt, what: &str) {
    let view = (rt.state.zoom().zoom, rt.state.zoom().pan);
    let (on, off) = on_and_off_the_photo(rt);
    tap_xy(rt, off);
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "{what}: off the photo, no hide"
    );
    tap_xy(rt, on);
    assert!(
        rt.state.session.stage.chrome_hidden,
        "{what}: on the photo, hidden"
    );
    settle(rt, "hidden", idle);
    let (_, off) = on_and_off_the_photo(rt);
    tap_xy(rt, off);
    assert!(
        !rt.state.session.stage.chrome_hidden,
        "{what}: shown again from off the photo"
    );
    settle(rt, "shown", idle);
    let now = (rt.state.zoom().zoom, rt.state.zoom().pan);
    let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
    assert!(
        near(now.0, view.0) && near(now.1.x, view.1.x) && near(now.1.y, view.1.y),
        "{what}: the view stayed, {view:?} then {now:?}"
    );
}

#[test]
fn photo_taps_follow_the_photo_zoomed_panned_and_rotated() {
    let mut rt = opened();
    zoom_in(&mut rt, 1.4);
    photo_taps_hide_and_show(&mut rt, "zoomed");
    zoom_in(&mut rt, 2.5);
    rt.update(|s, _| {
        let mut by_hand = s.zoom();
        by_hand.pan = StagePt::new(80.0, 0.0);
        s.set_view(by_hand.transform(), s.view_how_now());
    });
    settled(&mut rt);
    photo_taps_hide_and_show(&mut rt, "panned");

    let mut rt = opened();
    let id = crate::app_tests::open_geometry_tab(&mut rt);
    let rotate90 = param_path!("crop.rotate90").clone();
    rt.update(|s, _| {
        set_param_value(
            s,
            id,
            &rotate90,
            ParamValue::Enum("90".into()),
            Progress::Completed,
        )
    });
    rt.state.close_panels();
    settled(&mut rt);
    assert!(
        rt.state.preview_aspect() < crate::geometry::Aspect::of_ratio(1.0),
        "rotated to portrait"
    );
    photo_taps_hide_and_show(&mut rt, "rotated");
}

#[test]
fn photo_taps_neither_hide_nor_zoom_in_crop_or_guided() {
    let check = |rt: &mut Rt, what: &str| {
        let (on, off) = on_and_off_the_photo(rt);
        for p in [on, off] {
            tap_xy(rt, p);
            assert!(
                !rt.state.session.stage.chrome_hidden,
                "{what}: no hide at {p:?}"
            );
            assert!(!rt.state.session.taps.chrome_toggle_asked());
        }
    };
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settled(&mut rt);
    assert!(crop_view(&rt.state).is_some(), "the crop view");
    check(&mut rt, "crop");

    let mut rt = opened();
    let id = crate::app_tests::open_geometry_tab(&mut rt);
    crate::app_tests::open_guided_panel(&mut rt, id);
    check(&mut rt, "guided");
}

#[test]
fn a_double_tap_needs_both_taps_on_the_photo() {
    let mut rt = opened();
    let (on, off) = on_and_off_the_photo(&mut rt);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    rt.frame(0.05);
    rt.pointer_down(off.0, off.1);
    rt.pointer_up(off.0, off.1);
    rt.frame(1.0 / 60.0);
    settle(&mut rt, "no zoom", idle);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(!rt.state.zoom().is_zoomed(), "no zoom");
    assert!(!rt.state.session.stage.chrome_hidden);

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
    assert_eq!(rt.state.zoom().zoom, 1.0, "no drag zoom");

    rt.frame(1.0);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    rt.frame(0.05);
    rt.pointer_down(on.0, on.1);
    rt.pointer_up(on.0, on.1);
    settle(&mut rt, "zoom", idle);
    assert!(rt.state.zoom().is_zoomed());
}

#[test]
fn a_panel_header_stays_pinned_while_its_rows_scroll_under_it() {
    let mut rt = opened_at((390.0, 600.0));
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let id = match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("Tone's panel, not {v:?}"),
    };
    let header_key = crate::tool_panel::keys::tool_header(id);
    let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
    let header = element_rect(&rt, &header_key);
    let rows = element_rect(&rt, &crate::tool_panel::keys::panel_tool(id));
    let panel = element_rect(&rt, crate::chrome::keys::PANEL);
    assert!(
        rows[3] > panel[3],
        "the rows overflow: {rows:?} in {panel:?}"
    );
    assert!((header[1] - shell[1]).abs() < 0.5, "{header:?} {shell:?}");
    assert!(
        panel[1] >= header[1] + header[3] - 0.5,
        "{panel:?} {header:?}"
    );
    for key in [
        crate::tool_panel::keys::add_instance(id),
        crate::tool_panel::keys::reset(id),
        crate::tool_panel::keys::toggle_tool(id),
    ] {
        assert!(
            element(&rt, &key)
                .path
                .starts_with(&element(&rt, crate::chrome::keys::PANEL_HEADER).path),
            "{key} is in the pinned header"
        );
    }

    rt.wheel_xy(
        panel[0] + panel[2] * 0.5,
        panel[1] + panel[3] * 0.5,
        0.0,
        -400.0,
    );
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    let scrolled = element_rect(&rt, &crate::tool_panel::keys::panel_tool(id));
    assert!(
        scrolled[1] < rows[1] - 10.0,
        "the rows scrolled: {scrolled:?}"
    );
    assert_eq!(element_rect(&rt, &header_key), header, "the header stayed");
    let (hx, hy) = (header[0] + header[2] * 0.4, header[1] + header[3] * 0.5);
    let hit = rt.element_at(hx, hy).expect("something under the header");
    assert!(
        !hit.path()
            .contains(&crate::tool_panel::keys::panel_tool(id)),
        "a row shows over the header: {}",
        hit.path()
    );
}

fn assert_pinned_header(rt: &mut Rt, header: &str) {
    settled(rt);
    let pinned = element(rt, crate::chrome::keys::PANEL_HEADER);
    assert!(
        element(rt, header).path.starts_with(&pinned.path),
        "`{header}` is in the pinned header"
    );
    let at = element_rect(rt, header);
    let panel = element_rect(rt, crate::chrome::keys::PANEL);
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
    assert_pinned_header(&mut rt, crate::stack_panel::keys::STACK_HEADER);
    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    assert_pinned_header(&mut rt, crate::tool_row::keys::TOOLS_HEADER);

    let id = crate::app_tests::open_geometry_tab(&mut rt);
    crate::app_tests::open_guided_panel(&mut rt, id);
    assert_pinned_header(&mut rt, crate::guided::keys::GUIDED_HEADER);

    let mut rt = opened_at((390.0, 600.0));
    crate::app_tests::open_via(&mut rt, "raw.dng", crate::app_tests::synthetic_dng(96, 64));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    tap(&mut rt, crate::tool_row::keys::RAW_TOOL);
    assert_eq!(panel_view(&rt.state), PanelView::Raw);
    assert_pinned_header(&mut rt, crate::raw_panel::keys::RAW_HEADER);
    tap(&mut rt, crate::raw_panel::keys::RAW_LENS_PROFILES);
    assert_pinned_header(&mut rt, crate::raw_panel::keys::LENS_PROFILES_HEADER);
}

#[test]
fn mask_layer_and_feather_panels_pin_their_headers() {
    let mut rt = opened_at((390.0, 600.0));
    let layer = crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    assert_pinned_header(&mut rt, &crate::tool_panel::keys::tool_header(layer));
    rt.key(rune::KeyEvent::from(rune::Key::Escape));
    rt.frame(1.0 / 60.0);
    assert!(matches!(panel_view(&rt.state), PanelView::MaskLayers(_)));
    assert_pinned_header(&mut rt, crate::masks::keys::MASK_LAYERS_HEADER);
    tap(&mut rt, "mask-feather");
    assert!(matches!(panel_view(&rt.state), PanelView::MaskFeather(_)));
    assert_pinned_header(&mut rt, crate::masks::keys::MASK_FEATHER_HEADER);
}

#[test]
fn the_raw_entry_has_no_delete() {
    let mut rt = opened();
    crate::app_tests::open_via(&mut rt, "raw.dng", crate::app_tests::synthetic_dng(96, 64));
    settle(&mut rt, "raw open", |s| s.has_preview && idle(s));
    toggle_stack(&mut rt);
    settled(&mut rt);
    let raw = element(&rt, crate::stack_panel::keys::ENTRY_RAW);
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

fn finger_drag(rt: &mut Rt, key: &str, t: f64, moves: &[(f32, f32)]) {
    let at = rt.find(key).unwrap_or_else(|| panic!("no `{key}`"));
    finger_drag_at(rt, at, t, moves);
}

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
    let mut rt = crate::app_tests::opened_at((390.0, 560.0));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.channel_mixer")));
    settle(&mut rt, "mixer", idle);
    let id = rt.state.open_committed_tool().unwrap();
    let path = param_path!("matrix").clone();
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

    let moves: Vec<(f32, f32)> = (1..=6).map(|i| (6.0 * i as f32, 1.0)).collect();
    let below_the_header = 3;
    let key = format!("{}-{below_the_header}", param_key(id, &path));
    finger_drag(&mut rt, &key, 20.0, &moves);
    let dragged = cell(&rt, below_the_header);
    assert!((dragged - 0.36).abs() < 0.02, "dragged: {dragged}");
}

#[test]
fn a_swipe_up_on_a_slider_leaves_its_value() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let id = match panel_view(&rt.state) {
        PanelView::Tool(id) => id,
        v => panic!("{v:?}"),
    };
    let path = param_path!("tone.exposure").clone();
    let key = param_key(id, &path);
    let before = current_scalar(&rt.state, id, &path);
    finger_drag(&mut rt, &key, 10.0, &THUMB_SWIPE_UP);
    assert_eq!(
        current_scalar(&rt.state, id, &path),
        before,
        "the value stays"
    );
    let path = param_path!("tone.contrast").clone();
    let key = param_key(id, &path);
    let moves: Vec<(f32, f32)> = (1..=6).map(|i| (10.0 * i as f32, 1.0)).collect();
    finger_drag(&mut rt, &key, 20.0, &moves);
    assert_ne!(
        current_scalar(&rt.state, id, &path),
        Some(0.0),
        "sideways it drags"
    );
}

fn mixer(rt: &mut Rt) -> impl Fn(&Rt, usize) -> f64 + use<> {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.channel_mixer")));
    settle(rt, "mixer", idle);
    rt.frame(1.0);
    let id = rt.state.open_committed_tool().unwrap();
    move |rt: &Rt, i: usize| match current_value(&rt.state, id, param_path!("matrix")) {
        Some(ParamValue::Matrix3(m)) => m.0[i / 3][i % 3],
        v => panic!("{v:?}"),
    }
}

fn mixer_cell(rt: &Rt, i: usize) -> String {
    let id = rt.state.open_committed_tool().unwrap();
    format!("{}-{i}", param_key(id, param_path!("matrix")))
}

#[test]
fn a_sideways_drag_that_turns_up_keeps_changing_the_value_not_the_scroll() {
    let mut rt = opened_at((390.0, 560.0));
    let cell = mixer(&mut rt);
    let key = mixer_cell(&rt, 0);
    let before = element_rect(&rt, &key);
    let moves = [
        (7.0, 0.0),
        (14.0, 0.0),
        (14.0, -10.0),
        (14.0, -20.0),
        (14.0, -30.0),
        (14.0, -40.0),
    ];
    finger_drag(&mut rt, &key, 10.0, &moves);
    assert!((cell(&rt, 0) - 1.14).abs() < 1e-4, "{}", cell(&rt, 0));
    assert_eq!(element_rect(&rt, &key), before, "the panel did not scroll");
}

#[test]
fn a_short_release_that_went_more_up_than_sideways_neither_drags_nor_steps() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = param_path!("tone.contrast").clone();
    let (x, y) = rt.find(&param_key(id, &path)).unwrap();
    let before = current_scalar(&rt.state, id, &path);
    finger_drag_at(&mut rt, (x - 60.0, y), 10.0, &[(7.0, 0.0), (7.0, 11.0)]);
    assert_eq!(current_scalar(&rt.state, id, &path), before);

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
    let (bx, by) = rt.find(&b).unwrap();
    rt.touch(2, TouchPhase::Started, bx, by, 11.0);
    rt.frame(1.0 / 60.0);
    rt.touch(2, TouchPhase::Ended, bx, by, 11.05);
    rt.frame(1.0 / 60.0);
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

fn stack_with_a_mask(rt: &mut Rt) -> (InstanceId, InstanceId, InstanceId) {
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(rt, "tone", idle);
    rt.state.close_panels();
    let mask = crate::masks::tests::new_mask(rt);
    crate::masks::tests::adjust(rt);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.hsl")));
    settle(rt, "hsl in the mask", idle);
    rt.update(|s, _| {
        crate::masks::leave(s);
    });
    settled(rt);
    toggle_stack(rt);
    settled(rt);
    let rec = rt.state.session.doc.rec().unwrap();
    let tone = rec
        .stack()
        .iter()
        .find(|e| matches!(e, StackEntry::Tool(_)))
        .unwrap()
        .id();
    let hsl = rec.find_mask_stack(mask).unwrap().entries()[0].id();
    (tone, mask, hsl)
}

fn row_mid(rt: &Rt, id: InstanceId) -> f32 {
    let r = element_rect(rt, &crate::stack_panel::keys::entry(id));
    r[1] + r[3] * 0.5
}

fn hold_row_at(rt: &mut Rt, id: InstanceId, to: f32) -> (f32, f32) {
    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(id))
        .expect("drag handle");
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

fn lists(rt: &Rt, mask: InstanceId) -> (Vec<InstanceId>, Vec<InstanceId>) {
    let rec = rt.state.session.doc.rec().unwrap();
    let top = rec.stack().iter().map(StackEntry::id).collect();
    let inner = rec
        .find_mask_stack(mask)
        .unwrap()
        .entries()
        .iter()
        .map(StackEntry::id)
        .collect();
    (top, inner)
}

#[test]
fn an_adjustment_dragged_onto_a_mask_goes_inside_it_and_out_again() {
    let mut rt = opened();
    let (tone, mask, hsl) = stack_with_a_mask(&mut rt);
    let mask_row = element_rect(&rt, &crate::stack_panel::keys::entry(mask));

    let at = hold_row_at(&mut rt, tone, mask_row[1] + mask_row[3] * 0.8);
    assert!(
        matches!(rt.state.session.drags.stack.and_then(|d| d.cross), Some(stack_move::Cross::Into { mask: m, .. }) if m == mask),
        "{:?}",
        rt.state.session.drags.stack
    );
    let held = element(&rt, &crate::stack_panel::keys::entry(tone));
    assert!(
        held.rect[0] > held.target[0] + SUB_STACK_INDENT * 0.8,
        "indented: {held:?}"
    );
    let held_at = held.rect[1];
    rt.pointer_up(at.0, at.1);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    let flying = element(&rt, &crate::stack_panel::keys::entry(tone));
    assert!(
        (flying.rect[1] - flying.target[1]).abs() > 2.0
            && (flying.rect[1] - held_at).abs() < (flying.target[1] - held_at).abs(),
        "on its way from {held_at}: {flying:?}"
    );
    settled(&mut rt);
    let (top, inner) = lists(&rt, mask);
    assert!(!top.contains(&tone), "inside: {top:?} {inner:?}");
    assert_eq!(
        inner,
        [hsl, tone],
        "at the top of the mask's adjustments as listed: applied last"
    );

    tap(&mut rt, "undo");
    settled(&mut rt);
    let (top, inner) = lists(&rt, mask);
    assert!(
        top.contains(&tone) && !inner.contains(&tone),
        "back: {top:?} {inner:?}"
    );

    toggle_stack(&mut rt);
    if panel_view(&rt.state) != PanelView::Stack {
        toggle_stack(&mut rt);
    }
    settled(&mut rt);
    let hsl_row = element_rect(&rt, &crate::stack_panel::keys::entry(hsl));
    let at = hold_row_at(&mut rt, tone, hsl_row[1] + hsl_row[3] * 0.8);
    assert_eq!(
        rt.state.session.drags.stack.and_then(|d| d.cross),
        Some(stack_move::Cross::Into { mask, at: 1 })
    );
    rt.pointer_up(at.0, at.1);
    settled(&mut rt);
    assert_eq!(lists(&rt, mask).1, [tone, hsl]);
    tap(&mut rt, "undo");
    settled(&mut rt);

    toggle_stack(&mut rt);
    if panel_view(&rt.state) != PanelView::Stack {
        toggle_stack(&mut rt);
    }
    settled(&mut rt);
    let mask_row = element_rect(&rt, &crate::stack_panel::keys::entry(mask));
    let at = hold_row_at(&mut rt, hsl, mask_row[1] - STACK_ROW_GAP);
    assert!(
        matches!(
            rt.state.session.drags.stack.and_then(|d| d.cross),
            Some(stack_move::Cross::Out { .. })
        ),
        "{:?}",
        rt.state.session.drags.stack
    );
    let held = element(&rt, &crate::stack_panel::keys::entry(hsl));
    assert!(
        held.rect[0] < held.target[0] - SUB_STACK_INDENT * 0.8,
        "out-dented: {held:?}"
    );
    let moved = element(&rt, &crate::stack_panel::keys::entry(mask));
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
    let at = |id| top.iter().position(|x| *x == id).unwrap();
    assert!(at(hsl) > at(mask), "{top:?}");
}

#[test]
fn rows_that_cant_go_inside_a_mask_are_refused_there() {
    let mut rt = opened();
    let (_, mask, _) = stack_with_a_mask(&mut rt);
    rt.state.close_panels();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry", idle);
    toggle_stack(&mut rt);
    settled(&mut rt);
    let geometry = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .stack()
        .iter()
        .find(|e| matches!(e, StackEntry::Tool(i) if i.tool().0 == "bitmvk.geometry"))
        .unwrap()
        .id();
    let before = rt.state.session.doc.rec().cloned();
    let mask_row = element_rect(&rt, &crate::stack_panel::keys::entry(mask));
    let at = hold_row_at(&mut rt, geometry, mask_row[1] + mask_row[3] * 0.8);
    assert_eq!(
        rt.state.session.drags.stack.and_then(|d| d.cross),
        Some(stack_move::Cross::Refused { mask })
    );
    let held = element(&rt, &crate::stack_panel::keys::entry(geometry));
    assert!(held.opacity < 0.9, "it shows it can't drop there: {held:?}");
    rt.pointer_up(at.0, at.1);
    settled(&mut rt);
    assert_eq!(rt.state.session.doc.rec().cloned(), before, "nothing moved");
}

#[test]
fn the_stack_cell_leads_the_tool_row_and_scrolls_with_it() {
    let mut rt = opened();
    let first = |rt: &Rt| row_cells(rt).first().map(|c| c.1.clone());
    assert_eq!(first(&rt).as_deref(), Some("stack"), "{:?}", row_cells(&rt));
    let b = element(&rt, "stack");
    assert_eq!((b.role, b.label.as_deref()), ("button", Some("Edit stack")));
    let tools = element_rect(&rt, crate::tool_row::keys::TOOLS);
    let tone = element_rect(&rt, "tool-bitmvk.tone");
    assert!(
        b.rect[0] >= tools[0] && b.rect[0] + b.rect[2] <= tools[0] + tools[2],
        "{b:?}"
    );
    assert!((b.rect[1] - tone[1]).abs() < 0.5 && (b.rect[3] - tone[3]).abs() < 0.5);

    let xs = |rt: &Rt| {
        (
            element_rect(rt, "stack")[0],
            element_rect(rt, "tool-bitmvk.geometry")[0],
        )
    };
    let before = xs(&rt);
    let (x, y) = (tools[0] + tools[2] * 0.5, tools[1] + tools[3] * 0.5);
    rt.wheel_xy(x, y, -120.0, 0.0);
    rt.frame(1.0);
    let after = xs(&rt);
    let moved = before.0 - after.0;
    assert!(moved > 10.0, "{before:?} {after:?}");
    assert!(
        (moved - (before.1 - after.1)).abs() < 0.5,
        "{before:?} {after:?}"
    );
    rt.wheel_xy(x, y, 2000.0, 0.0);
    rt.frame(1.0);

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(has(&rt, "stack"));
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    settled(&mut rt);
    assert!(has(&rt, "stack"));
    tap(&mut rt, "stack");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    settled(&mut rt);

    crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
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
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    let (on_above, _) = on_and_off_the_photo(&mut rt);
    rt.frame(1.0);
    tap_xy(&mut rt, on_above);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.session.stage.chrome_hidden && !rt.state.zoom().is_zoomed());
    settled(&mut rt);

    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    rt.frame(1.0);
    rt.pointer_down(on_above.0, on_above.1);
    rt.pointer_up(on_above.0, on_above.1);
    rt.frame(1.0 / 60.0);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(
        !rt.state.session.taps.chrome_toggle_asked() && rt.state.session.taps.last_tap().is_some()
    );
    rt.frame(0.1);
    rt.pointer_down(on_above.0, on_above.1);
    rt.pointer_up(on_above.0, on_above.1);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    settled(&mut rt);
    assert!(rt.state.zoom().is_zoomed(), "double-tap zoom");
    assert!(!rt.state.session.stage.chrome_hidden);
    rt.update(|s, _| s.reset_zoom());
    settled(&mut rt);

    rt.frame(1.0);
    tap_xy(&mut rt, on);
    assert!(rt.state.session.stage.chrome_hidden);
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert!(!rt.state.session.stage.chrome_hidden);
    settled(&mut rt);

    for open in ["stack", crate::tool_row::keys::ALL_TOOLS] {
        tap(&mut rt, open);
        settled(&mut rt);
        assert_ne!(panel_view(&rt.state), PanelView::Hidden, "{open}");
        let (_, off) = on_and_off_the_photo(&mut rt);
        tap_xy(&mut rt, off);
        assert_eq!(panel_view(&rt.state), PanelView::Hidden, "{open}");
        assert!(!rt.state.session.stage.chrome_hidden, "{open}");
        settled(&mut rt);
    }

    let layer = crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Layer(layer),
        "a tap places it"
    );
    let a = crate::masks::tests::on_photo(&rt, [0.4, 0.5]);
    crate::masks::tests::drag(&mut rt, a, (a.0 + 30.0, a.1));
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    tap_xy(&mut rt, off);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.masks.layer_selected() && !rt.state.session.stage.chrome_hidden);
    tap(&mut rt, crate::masks::CURRENT);
    assert!(matches!(panel_view(&rt.state), PanelView::MaskLayers(_)));
    let (_, off) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, off);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

#[test]
fn a_brush_layer_keeps_its_taps() {
    let mut rt = opened();
    let layer = crate::masks::tests::add(&mut rt, "bitmvk.mask.brush");
    let p = crate::masks::tests::on_photo(&rt, [0.5, 0.5]);
    crate::masks::tests::tap_at(&mut rt, p);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer), "still open");
    let strokes = rt
        .state
        .session
        .doc
        .rec()
        .unwrap()
        .find_mask_stack(rt.state.masks.open_mask().unwrap())
        .unwrap()
        .mask
        .layers[0]
        .source
        .params()
        .at(param_path!("strokes"))
        .cloned();
    assert!(
        matches!(strokes, Some(ParamValue::Strokes(ref l)) if l.len() == 1),
        "the tap painted: {strokes:?}"
    );
}

#[test]
fn a_mask_layers_panel_covers_the_tool_row_down_to_the_rail() {
    let mut rt = opened();
    for tool in [
        "bitmvk.mask.brush",
        "bitmvk.mask.radial",
        "bitmvk.mask.linear",
    ] {
        let layer = crate::masks::tests::add(&mut rt, tool);
        settled(&mut rt);
        assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
        assert!(
            !has(&rt, crate::tool_row::keys::TOOL_ROW),
            "{tool}: no tool row under it"
        );
        let shell = element_rect(&rt, crate::chrome::keys::PANEL_SHELL);
        let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST);
        assert!(
            (shell[1] + shell[3] - rail[1]).abs() < 1.0,
            "{tool}: the panel {shell:?} ends where the rail {rail:?} starts"
        );
        tap(&mut rt, crate::masks::CURRENT);
        settled(&mut rt);
        assert!(
            matches!(panel_view(&rt.state), PanelView::MaskLayers(_)),
            "{tool}"
        );
        tap(&mut rt, crate::masks::CURRENT);
        settled(&mut rt);
        assert_eq!(panel_view(&rt.state), PanelView::Hidden, "{tool}");
        assert!(!rt.state.masks.layer_selected());
        let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
        assert!(
            (row[1] + row[3] - rail[1]).abs() < 1.0,
            "{tool}: {row:?} on {rail:?}"
        );
    }
}

#[test]
fn a_tool_tapped_under_a_layers_panel_edits_the_open_mask() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "tone", idle);
    rt.state.close_panels();
    let main_tone = rt.state.session.doc.rec().unwrap().stack()[0].id();
    let layer = crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    assert_eq!(panel_view(&rt.state), PanelView::Layer(layer));
    for key in [
        crate::tool_row::keys::MASKS_TOOL,
        "tool-bitmvk.geometry",
        crate::tool_row::keys::RAW_TOOL,
    ] {
        assert!(rt.find(key).is_none(), "{key}");
    }
    tap(&mut rt, "tool-bitmvk.tone");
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
    let mask_row = element_rect(&rt, &crate::stack_panel::keys::entry(mask));
    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(tone))
        .expect("drag handle");
    let to = mask_row[1] + mask_row[3] * 0.8;
    let dy = to - row_mid(&rt, tone);
    rt.pointer_down(hx, hy);
    let mut xs = Vec::new();
    for i in 1..=24 {
        rt.pointer_move(hx, hy + dy * (i.min(6) as f32) / 6.0);
        rt.frame(1.0 / 60.0);
        let e = element(&rt, &crate::stack_panel::keys::entry(tone));
        if rt
            .state
            .session
            .drags
            .stack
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

fn pull_header(rt: &mut Rt, moves: &[f32]) {
    let h = element_rect(rt, crate::chrome::keys::PANEL_HEADER);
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
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let stack = rt.state.session.doc.rec().unwrap().stack().len();
    let mut t = 10.0;
    touch_flick_down(&mut rt, &crate::tool_panel::keys::add_instance(id), &mut t);
    assert_eq!(
        rt.state.session.doc.rec().unwrap().stack().len(),
        stack,
        "no instance added"
    );
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    touch_flick_down(
        &mut rt,
        &crate::tool_panel::keys::tool_header_title(id),
        &mut t,
    );
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Hidden,
        "the swipe closed it"
    );
    assert_eq!(rt.state.session.doc.rec().unwrap().stack().len(), stack);
}

#[test]
fn a_panel_swiped_down_by_its_header_closes() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let frame = element_rect(&rt, crate::chrome::keys::PANEL_FRAME);
    let h = element_rect(&rt, crate::chrome::keys::PANEL_HEADER);
    let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    for i in 1..=10 {
        rt.pointer_move(x, y + 3.0 * i as f32);
        rt.frame(1.0 / 60.0);
    }
    let pulled = element_rect(&rt, crate::chrome::keys::PANEL_FRAME);
    assert!(
        (pulled[1] - frame[1] - 30.0).abs() < 9.0,
        "follows: {pulled:?} from {frame:?}"
    );
    rt.frame(0.3);
    rt.pointer_up(x, y + 30.0);
    rt.frame(1.0 / 60.0);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)), "stays");
    settled(&mut rt);
    rt.frame(1.0);
    assert!((element_rect(&rt, crate::chrome::keys::PANEL_FRAME)[1] - frame[1]).abs() < 0.5);

    let far: Vec<f32> = (1..=20).map(|i| 8.0 * i as f32).collect();
    pull_header(&mut rt, &far);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    let mut ys = Vec::new();
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
        if let Some(e) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::chrome::keys::PANEL_FRAME) && e.exiting)
        {
            ys.push(e.rect[1]);
        }
    }
    assert!(ys.len() >= 2, "it leaves over frames: {ys:?}");
    assert!(
        ys[0] > frame[1] + 100.0,
        "from where it was pulled to: {ys:?}"
    );
    assert!(
        ys.windows(2).all(|w| w[1] >= w[0] - 0.5),
        "never back up: {ys:?}"
    );
    assert!(ys.last().unwrap() > &(ys[0] + 10.0), "on down: {ys:?}");
    settled(&mut rt);

    tap(&mut rt, "stack");
    settled(&mut rt);
    pull_header(&mut rt, &[12.0, 24.0, 40.0]);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    settled(&mut rt);

    tap(&mut rt, crate::tool_row::keys::ALL_TOOLS);
    settled(&mut rt);
    tap(&mut rt, "pins-edit");
    assert!(rt.state.pins.is_editing());
    assert_eq!(panel_view(&rt.state), PanelView::Tools);
}

fn fling_tone_up(rt: &mut Rt) -> (InstanceId, String) {
    use rune::TouchPhase;
    tap(rt, "tool-bitmvk.tone");
    settled(rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let key = param_key(id, param_path!("tone.exposure"));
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
    fling_tone_up(&mut rt);
    assert!(rt.state.panel_fling.running());
    tap(&mut rt, "tool-bitmvk.tone_curve");
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)));
    assert!(!rt.state.panel_fling.running());
    let rests_at = rt.state.panel_scroll.get().offset;
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
    }
    assert_eq!(rt.state.panel_scroll.get().offset, rests_at);
    tap(&mut rt, "tool-bitmvk.tone_curve");
    settled(&mut rt);
    fling_tone_up(&mut rt);
    assert!(rt.state.panel_fling.running());
    let (on, _) = on_and_off_the_photo(&mut rt);
    tap_xy(&mut rt, on);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    assert!(!rt.state.panel_fling.running());
}

#[test]
fn a_running_panel_fling_is_in_flight_until_it_stops() {
    let mut rt = opened_at((390.0, 600.0));
    fling_tone_up(&mut rt);
    assert!(rt.state.panel_fling.running());
    assert!(
        rt.state
            .in_flight()
            .any(|owner| owner == crate::InFlight::PanelFling)
    );
    settle(&mut rt, "the fling stops", idle);
    assert!(!rt.state.panel_fling.running());
}

#[test]
fn a_swipe_up_on_a_slider_flings_the_panel_on() {
    use rune::TouchPhase;
    let mut rt = opened_at((390.0, 600.0));
    let (id, key) = fling_tone_up(&mut rt);
    let t = 10.2;
    let at_lift = rt.state.panel_scroll.get().offset;
    assert!(at_lift > 20.0, "it scrolled: {at_lift}");
    let mut offsets = Vec::new();
    for _ in 0..90 {
        rt.frame(1.0 / 60.0);
        offsets.push(rt.state.panel_scroll.get().offset);
    }
    assert!(
        offsets[2] > at_lift + 4.0,
        "flings on: {at_lift} {offsets:?}"
    );
    let steps: Vec<f32> = offsets.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(steps[1] > steps[12] && steps[12] >= 0.0, "slows: {steps:?}");
    assert!(
        steps[80..].iter().all(|d| d.abs() < 0.01),
        "stops: {steps:?}"
    );
    assert!(!rt.state.panel_fling.running());
    assert_eq!(
        current_scalar(&rt.state, id, param_path!("tone.exposure")),
        Some(0.0),
        "the value stays"
    );

    rt.frame(1.0);
    let (x, y) = rt.find(&key).unwrap();
    rt.touch(1, TouchPhase::Started, x, y, t + 2.0);
    rt.touch(1, TouchPhase::Moved, x + 9.0, y + 2.0, t + 2.01);
    rt.frame(1.0 / 60.0);
    for i in 1..=8 {
        rt.touch(
            1,
            TouchPhase::Moved,
            x + 10.0,
            y + 2.0 + 4.0 * i as f32,
            t + 2.0 + i as f64 / 60.0,
        );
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
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = param_path!("tone.contrast").clone();
    let key = param_key(id, &path);
    let r = element_rect(&rt, &key);
    let (x, y) = (r[0] + r[2] * 0.25, r[1] + r[3] * 0.5);
    let drag = |rt: &mut Rt, to: f32, t: f64| {
        rt.update(|s, _| set_param(s, id, &path, 0.0, Progress::Completed));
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
    let unmeasured_scale = crate::frame_metrics::FrameMetrics::SCALE_BEFORE_THE_FIRST_LAYOUT;
    let mut geometry = crate::stage::StageGeometry::default();
    geometry.sync_layout(
        geometry.stage_size(),
        unmeasured_scale,
        crate::geometry::StageInsets {
            top: 56.0,
            ..crate::geometry::StageInsets::NONE
        },
    );
    let zoom = ZoomView::of(geometry, crate::session::view::ViewTransform::FIT);
    let stage = StageSize::new(400.0, 400.0);
    let m = FIT_MARGIN;
    let fit = zoom.fit_rect(stage, crate::geometry::Aspect::of_ratio(0.5));
    assert!(
        (fit.origin.y - 56.0 - m).abs() < 0.01
            && (fit.size.height - (344.0 - 2.0 * m)).abs() < 0.01,
        "{fit:?}"
    );
    assert_eq!(
        zoom.image_rect(stage, crate::geometry::Aspect::of_ratio(0.5)),
        fit,
        "fit is that rect"
    );
    let mut z = zoom.with_zoom_pan(3.0, StagePt::ORIGIN);
    z.pan = StagePt::new(0.0, 10_000.0);
    let down = z.image_rect(stage, crate::geometry::Aspect::of_ratio(0.5));
    assert!(
        (down.origin.y - 56.0).abs() < 0.01,
        "top at the bar: {down:?}"
    );
    z.pan = StagePt::new(0.0, -10_000.0);
    let up = z.image_rect(stage, crate::geometry::Aspect::of_ratio(0.5));
    assert!(
        (up.origin.y + up.size.height - 400.0).abs() < 0.01,
        "bottom at the edge: {up:?}"
    );
    geometry.sync_layout(
        geometry.stage_size(),
        unmeasured_scale,
        crate::geometry::StageInsets::NONE,
    );
    let zoom = ZoomView::of(geometry, crate::session::view::ViewTransform::FIT);
    let fit = zoom.fit_rect(stage, crate::geometry::Aspect::of_ratio(0.5));
    let h = 400.0 - 2.0 * m;
    assert_eq!(fit, StageRect::of_xywh([200.0 - h * 0.25, m, h * 0.5, h]));
}

#[test]
fn in_mask_mode_the_photo_at_fit_eases_when_the_bar_comes_and_goes() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    rt.state.close_panels();
    settled(&mut rt);
    let top = |rt: &Rt| {
        let sc = rt.window_scale();
        crate::app_tests::drawn_photos(rt)
            .into_iter()
            .map(|(r, _)| r[1] / sc)
            .next()
            .expect("the photo is drawn")
    };
    for hide in [true, false] {
        rt.frame(1.0);
        rt.update(|s, _| s.session.stage.chrome_hidden = hide);
        let (mut eased, mut last) = (0, top(&rt));
        for _ in 0..30 {
            rt.frame(1.0 / 60.0);
            let y = top(&rt);
            assert!(
                (y - last).abs() < 12.0,
                "hide {hide}: it jumped {last} -> {y}"
            );
            if (y - last).abs() > 0.5 {
                eased += 1;
            }
            last = y;
        }
        assert!(eased >= 3, "hide {hide}: the fit eased over {eased} frames");
        assert!(rt.state.session.stage.anim.is_none(), "and landed");
    }
}

#[test]
fn in_mask_mode_the_photo_fits_between_the_header_and_the_tool_row() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    rt.state.close_panels();
    settled(&mut rt);
    let header = element_rect(&rt, crate::masks::keys::MASK_HEADER);
    let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
    let (photo, _) = photo_rect(&mut rt);
    assert!(
        photo[1] >= header[1] + header[3] - 0.5,
        "{photo:?} under {header:?}"
    );
    assert!(
        photo[1] + photo[3] <= row[1] + 0.5,
        "{photo:?} above {row:?}"
    );
    zoom_in(&mut rt, 3.0);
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

#[test]
fn the_desktop_layout_swaps_the_phone_chrome_for_side_panels_and_pointer_controls() {
    let mut rt = opened_at((1440.0, 900.0));
    settled(&mut rt);
    assert!(has(&rt, "stack"), "the phone shows the Stack cell");
    rt.update(|s, _| crate::editor::set_layout(s, Layout::Desktop));
    rt.frame(1.0);
    settled(&mut rt);
    assert!(!has(&rt, "stack"), "no Stack cell");
    assert!(
        has(&rt, "desk-left") && has(&rt, "desk-right"),
        "both side panels"
    );

    let p = element_rect(&rt, crate::stage::keys::PREVIEW);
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
    assert!(!rt.state.session.stage.chrome_hidden, "a tap hides nothing");

    tap(&mut rt, "desk-add-bitmvk.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    assert!(rt.state.session.stage.anim.is_none());
    tap_photo(&mut rt);
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "a tap leaves the panel"
    );

    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    for i in 1..=6 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    assert!(!crate::photo_adjust::active(&rt.state), "no adjustment");
    rt.pointer_up(cx + 120.0, cy);
    settled(&mut rt);
    assert_eq!(
        rt.state.session.doc.rec().unwrap().stack(),
        stack,
        "nothing written"
    );

    let path = param_path!("tone.contrast").clone();
    let key = param_key(id, &path);
    let before = current_scalar(&rt.state, id, &path);
    let track = element_rect(&rt, &key);
    let y = track[1] + track[3] * 0.5;
    rt.pointer_down(track[0] + track[2] * 0.9, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(track[0] + track[2] * 0.9, y);
    settled(&mut rt);
    assert!(
        current_scalar(&rt.state, id, &path) > before,
        "a click lands the value under the pointer"
    );
}

#[test]
fn switching_layouts_mid_gesture_leaves_nothing_stuck() {
    let mut rt = opened();
    settled(&mut rt);
    let set = |rt: &mut Rt, layout| rt.update(|s, _| crate::editor::set_layout(s, layout));
    let photo_centre = |rt: &Rt| {
        let p = element_rect(rt, crate::stage::keys::PREVIEW);
        (p[0] + p[2] * 0.5, p[1] + p[3] * 0.5)
    };

    let (cx, cy) = photo_centre(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    rt.pointer_up(cx, cy);
    rt.frame(1.0 / 60.0);
    rt.frame(DOUBLE_TAP_WINDOW_SECS + 0.05);
    assert!(
        rt.state.session.stage.chrome_hidden,
        "the phone's tap hid the controls"
    );
    set(&mut rt, Layout::Desktop);
    settled(&mut rt);
    assert!(!rt.state.session.stage.chrome_hidden, "shown again");
    assert!(has(&rt, "undo"));

    set(&mut rt, Layout::Phone);
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!("Tone opens")
    };
    let h = element_rect(&rt, crate::chrome::keys::PANEL_HEADER);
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
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "the panel stays"
    );

    set(&mut rt, Layout::Phone);
    settled(&mut rt);
    let (cx, cy) = photo_centre(&rt);
    rt.frame(1.0);
    rt.pointer_down(cx, cy);
    for i in 1..=3 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    assert!(crate::photo_adjust::active(&rt.state), "the phone adjusts");
    set(&mut rt, Layout::Desktop);
    assert!(!crate::photo_adjust::active(&rt.state), "let go");
    let stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    for i in 4..=6 {
        rt.pointer_move(cx + 20.0 * i as f32, cy);
        rt.frame(1.0 / 60.0);
    }
    rt.pointer_up(cx + 120.0, cy);
    settled(&mut rt);
    assert_eq!(
        rt.state.session.doc.rec().unwrap().stack(),
        stack,
        "nothing more written"
    );

    set(&mut rt, Layout::Phone);
    rt.update(|s, _| crate::widgets::axis_down(s, "some-slider"));
    assert!(!rt.state.axis_lock.is_empty());
    set(&mut rt, Layout::Desktop);
    assert!(rt.state.axis_lock.is_empty());
}

#[test]
fn escape_closes_the_tool_menu_the_value_and_rename_dialogs_and_the_missing_tool_dialog() {
    let mut rt = opened();
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.tone")));
    settled(&mut rt);
    let id = rt.state.open_committed_tool().expect("tone selected");
    let escape = |rt: &mut Rt| {
        rt.key(rune::KeyEvent::from(rune::Key::Escape));
        rt.frame(1.0 / 60.0);
    };

    rt.update(|s, _| s.instance_menu = true);
    rt.frame(1.0 / 60.0);
    assert!(has(&rt, "instance-menu-scrim"));
    escape(&mut rt);
    assert!(!rt.state.instance_menu, "the tool menu closes");
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "under it, the tool stays open"
    );

    rt.update(|s, _| {
        let field = value_entry::ValueField {
            id,
            path: Field::from(param_path!("tone.exposure")),
            label: "Exposure".into(),
            range: (-5.0, 5.0),
            format: crate::value_format::ValueFormat::of(ParamUnit::Stops, (-5.0, 5.0), 0.0),
            whole: false,
        };
        value_entry::open(s, field, s.clock);
    });
    rt.frame(1.0);
    assert!(has(&rt, "value-entry-dialog"));
    escape(&mut rt);
    assert!(!has(&rt, "value-entry-dialog"), "the value dialog closes");

    rt.update(|s, _| crate::rename::open(s, id, s.clock));
    rt.frame(1.0);
    assert!(has(&rt, "rename-dialog"));
    escape(&mut rt);
    assert_eq!(rt.state.rename.of(), None, "the rename dialog closes");

    rt.update(|s, _| crate::tool_sources_ui::open_missing(s, id));
    escape(&mut rt);
    assert_eq!(
        rt.state.sources.missing, None,
        "the missing tool dialog closes"
    );
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "each Escape closed one layer"
    );
    assert_eq!(rt.state.lib.screen(), crate::library_ui::Screen::Editor);
}

fn shown_toast(rt: &Rt) -> &str {
    rt.state.toasts.shown().map_or("", |t| t.message.as_str())
}

fn frames_for(rt: &mut Rt, secs: f64) {
    let steps = (secs / 0.25).ceil() as usize;
    for _ in 0..steps {
        rt.frame(0.25);
    }
}

#[test]
fn a_toast_waits_its_turn_so_an_error_is_not_replaced_by_the_toast_after_it() {
    let mut rt = opened();
    rt.update(|s, _| {
        s.toast_what_happened("Couldn't save the edit", ToastKind::Error);
        s.toast_work_going_on("Exporting…");
        s.toast_work_going_on("Exporting…");
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        shown_toast(&rt),
        "Couldn't save the edit",
        "the error stays"
    );
    assert_eq!(
        rt.state.toasts.waiting(),
        ["Exporting…"],
        "the next toast waits, once"
    );
    frames_for(&mut rt, crate::TOAST_DURATION_SECS + 0.5);
    assert_eq!(
        shown_toast(&rt),
        "Exporting…",
        "its turn comes when the error has had its time"
    );
    frames_for(&mut rt, crate::TOAST_DURATION_SECS + 0.5);
    assert_eq!(shown_toast(&rt), "");
}

#[test]
fn the_open_tool_is_one_value_nothing_a_committed_instance_or_the_pending_one() {
    use crate::document::OpenTool;
    let mut rt = opened();
    assert!(matches!(
        rt.state.session.doc.open_tool(),
        OpenTool::Nothing
    ));
    tap(&mut rt, "tool-bitmvk.tone");
    let pending = rt
        .state
        .session
        .doc
        .pending()
        .map(|p| p.id())
        .expect("a tool not in the stack opens pending");
    assert_eq!(rt.state.open_tool_id(), Some(pending));
    assert_eq!(
        rt.state.open_committed_tool(),
        None,
        "the pending tool is not a committed one"
    );
    rt.update(|s, _| {
        s.commit_pending(Change::COMPLETED, |_| Ok::<(), ()>(()));
    });
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(pending),
        "committing it opens it as committed"
    );
    assert!(rt.state.session.doc.pending().is_none());
    tap(&mut rt, "tool-bitmvk.tone");
    assert!(
        matches!(rt.state.session.doc.open_tool(), OpenTool::Nothing),
        "the tool's cell closes it"
    );
}

#[test]
fn a_result_raised_while_its_progress_toast_shows_replaces_it_at_once() {
    let mut rt = opened();
    rt.update(|s, _| s.toast_work_going_on("Exporting…"));
    rt.frame(1.0 / 60.0);
    rt.update(|s, _| s.toast_what_happened("Exported", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    assert_eq!(shown_toast(&rt), "Exported");
    assert!(rt.state.toasts.waiting().is_empty());
}

#[test]
fn a_progress_toast_behind_an_error_never_shows_when_its_result_arrives_first() {
    let mut rt = opened();
    rt.update(|s, _| {
        s.toast_what_happened("Couldn't save the edit", ToastKind::Error);
        s.toast_work_going_on("Exporting…");
    });
    rt.frame(1.0 / 60.0);
    assert_eq!(
        shown_toast(&rt),
        "Couldn't save the edit",
        "a progress toast does not replace an error"
    );
    rt.update(|s, _| s.toast_what_happened("Exported", ToastKind::Info));
    assert_eq!(
        rt.state.toasts.waiting(),
        ["Exported"],
        "the progress toast was dropped"
    );
}

#[test]
fn raising_the_message_on_screen_again_restarts_its_time() {
    let mut rt = opened();
    rt.update(|s, _| s.toast_what_happened("Saved", ToastKind::Info));
    frames_for(&mut rt, crate::TOAST_DURATION_SECS - 0.5);
    rt.update(|s, _| s.toast_what_happened("Saved", ToastKind::Info));
    frames_for(&mut rt, 1.0);
    assert_eq!(shown_toast(&rt), "Saved", "its time started again");
    frames_for(&mut rt, crate::TOAST_DURATION_SECS);
    assert_eq!(shown_toast(&rt), "");
}

#[test]
fn a_refusal_repeated_by_every_step_of_a_drag_does_not_hold_its_toast_up() {
    let mut rt = opened();
    let id = crate::InstanceId::for_test(u64::MAX);
    let refused_step = |s: &mut State| {
        crate::report_refusal_of(
            s,
            id,
            Err(crate::ChoiceRefused::NoContext),
            Progress::GestureStep,
        );
    };
    rt.update(|s, _| refused_step(s));
    let message = shown_toast(&rt).to_string();
    assert!(!message.is_empty(), "the first step's refusal shows");
    let mut went = false;
    for _ in 0..((crate::TOAST_DURATION_SECS + 1.0) / 0.25) as usize {
        rt.frame(0.25);
        went |= shown_toast(&rt) != message;
        rt.update(|s, _| refused_step(s));
    }
    assert!(went, "the steps after the first did not restart its time");
}

#[test]
fn a_toast_raised_while_the_chrome_is_hidden_waits_unseen_until_it_comes_back() {
    let mut rt = opened();
    rt.update(|s, _| {
        s.session.stage.chrome_hidden = true;
        s.toast_what_happened("Saved", ToastKind::Info);
    });
    frames_for(&mut rt, 2.0 * crate::TOAST_DURATION_SECS);
    assert!(
        !has(&rt, crate::chrome::keys::TOAST),
        "hidden with the chrome"
    );
    assert_eq!(shown_toast(&rt), "Saved", "its time does not run unseen");
    rt.update(|s, _| s.session.stage.chrome_hidden = false);
    rt.frame(1.0 / 60.0);
    assert!(
        has(&rt, crate::chrome::keys::TOAST),
        "shown when the chrome comes back"
    );
    frames_for(&mut rt, crate::TOAST_DURATION_SECS + 0.5);
    assert!(
        !has(&rt, crate::chrome::keys::TOAST),
        "and gone after its time on screen"
    );
}

#[test]
fn every_screen_shows_a_toast_without_placing_it() {
    let mut rt = opened();
    for screen in [
        crate::library_ui::Screen::Editor,
        crate::library_ui::Screen::Library,
        crate::library_ui::Screen::Picker,
        crate::library_ui::Screen::Settings,
    ] {
        rt.update(|s, _| {
            s.lib.show(screen);
            s.toast_what_happened(format!("On {screen:?}"), ToastKind::Info);
            s.toasts.keep_shown();
        });
        rt.frame(1.0 / 60.0);
        assert!(
            has(&rt, crate::chrome::keys::TOAST),
            "{screen:?} shows the toast"
        );
        rt.state.toasts.dismiss_all();
    }
}

fn tone_with_contrast(rt: &mut Rt) -> (InstanceId, prism_core::params::ParamPath, String) {
    tap(rt, "tool-bitmvk.tone");
    settled(rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = param_path!("tone.contrast").clone();
    let key = param_key(id, &path);
    (id, path, key)
}

#[test]
fn a_slider_moves_with_the_finger_from_its_first_points_and_never_jumps() {
    use rune::TouchPhase;
    let mut rt = opened();
    let (id, path, key) = tone_with_contrast(&mut rt);
    let r = element_rect(&rt, &key);
    let (x, y) = (r[0] + r[2] * 0.25, r[1] + r[3] * 0.5);
    let values_per_pt = 200.0 / (r[2] - crate::widgets::SLIDER_KNOB_D);
    rt.touch(1, TouchPhase::Started, x, y, 10.0);
    let mut last = 0.0;
    for pt in 1..=20 {
        let moved = pt as f32;
        rt.touch(
            1,
            TouchPhase::Moved,
            x + moved,
            y,
            10.0 + f64::from(pt) / 60.0,
        );
        rt.frame(1.0 / 60.0);
        let now = current_scalar(&rt.state, id, &path).unwrap();
        if moved >= crate::widgets::DRAG_SLOP {
            assert!(
                (now - moved * values_per_pt).abs() <= 0.5 + 1e-3,
                "{moved} pt in: {now}"
            );
        }
        assert!(now - last <= 2.0 * values_per_pt + 1.0, "{last} → {now}");
        last = now;
    }
    rt.touch(1, TouchPhase::Ended, x + 20.0, y, 11.0);
    rt.frame(1.0);
    assert_eq!(current_scalar(&rt.state, id, &path), Some(last));
}

#[test]
fn a_swipe_that_starts_sideways_on_a_tool_not_used_yet_leaves_it_unused() {
    let mut rt = opened();
    let (id, path, key) = tone_with_contrast(&mut rt);
    let undo = |rt: &Rt| {
        rt.state
            .session
            .doc
            .history()
            .len(crate::history::Dir::Undo)
    };
    let before = undo(&rt);
    assert!(rt.state.session.doc.is_pending(id));
    finger_drag(&mut rt, &key, 10.0, &THUMB_SWIPE_UP);
    settled(&mut rt);
    assert_eq!(current_scalar(&rt.state, id, &path), Some(0.0));
    assert!(rt.state.session.doc.is_pending(id), "the tool is not added");
    assert_eq!(undo(&rt), before, "there is nothing to undo");

    finger_drag(&mut rt, &key, 20.0, &[(10.0, 0.0), (30.0, 0.0)]);
    settled(&mut rt);
    assert!(!rt.state.session.doc.is_pending(id), "a real drag adds it");
    assert_eq!(undo(&rt), before + 1);
}

#[test]
fn a_value_set_by_dragging_opens_in_the_dialog_as_its_label_shows_it() {
    let mut rt = opened();
    tone_with_contrast(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let path = param_path!("tone.exposure").clone();
    let key = param_key(id, &path);
    finger_drag(&mut rt, &key, 10.0, &[(11.0, 0.0), (37.3, 0.0)]);
    settled(&mut rt);
    let value = current_scalar(&rt.state, id, &path).unwrap();
    assert!(value > 0.0);
    tap(&mut rt, &crate::widgets::keys::value(&key));
    rt.frame(1.0 / 60.0);
    let typed: f32 = rt.state.value_entry.typed().parse().unwrap();
    assert_eq!(typed, (value * 100.0).round() / 100.0);
    assert!(rt.state.value_entry.typed().len() <= "+0.00".len());
}

#[test]
fn a_value_typed_with_four_decimals_is_shown_whole_on_its_slider() {
    let mut rt = opened();
    tone_with_contrast(&mut rt);
    let PanelView::Tool(id) = panel_view(&rt.state) else {
        panic!()
    };
    let key = crate::widgets::keys::value(&param_key(id, param_path!("tone.exposure")));
    tap(&mut rt, &key);
    rt.update(|s, _| {
        s.value_entry.type_text("1.23456");
        value_entry::apply(s);
    });
    settled(&mut rt);
    let label = element(&rt, &key).label.unwrap_or_default();
    assert!(label.contains("+1.2346 EV"), "{label}");
}
