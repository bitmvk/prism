use super::*;
use crate::masks::tests::settled;

#[test]
fn the_panel_appears_and_disappears_from_real_taps() {
    let mut rt = opened();
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("exposure opened pending")
        .id();
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, &crate::tool_panel::keys::reset(id));
    tap(&mut rt, "tool-bitmvk.tone");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "icon closes");
    tap(&mut rt, "tool-bitmvk.tone");
    let reopened = rt
        .state
        .session
        .doc
        .pending()
        .expect("tone pending again")
        .id();
    assert_eq!(panel_view(&rt.state), PanelView::Tool(reopened));
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "× closes");
    assert_eq!(rt.state.open_committed_tool(), None);
    assert!(rt.state.session.doc.pending().is_none());
    toggle_stack(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

fn tool_row_keys(rt: &Runtime<State>) -> Vec<String> {
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.as_deref()?.strip_prefix("tool-")?;
            let cell = key.starts_with("bitmvk.") || key == "masks" || key == "raw";
            cell.then(|| (e.rect[0], key.trim_start_matches("bitmvk.").to_string()))
        })
        .collect();
    cells.sort_by(|a, b| a.0.total_cmp(&b.0));
    cells.into_iter().map(|(_, k)| k).collect()
}

#[test]
fn the_tool_row_follows_its_list() {
    let mut rt = opened();
    let row = [
        "geometry",
        "white_balance",
        "tone",
        "presence",
        "tone_curve",
        "hsl",
        "color_grading",
        "channel_mixer",
        "monochrome",
        "masks",
        "sharpen",
        "noise_reduction",
        "grain",
        "vignette",
        "blur",
        "lens_blur",
        "gradient_map",
    ];
    assert_eq!(tool_row_keys(&rt), row);
    let eng = rt.state.engine.cloned().unwrap();
    let order: Vec<&str> = tool_order(&eng).iter().map(|d| d.id.0.as_str()).collect();
    let tools: Vec<&str> = DEFAULT_PINS
        .into_iter()
        .filter(|id| *id != MASKS_CELL)
        .collect();
    assert_eq!(order[..tools.len()], tools[..]);
    assert!(
        eng.registry().tool(&ToolId::new("bitmvk.lut")).is_some(),
        "records that hold a LUT still render"
    );
    assert!(!order.contains(&"bitmvk.lut"), "the app does not offer it");

    crate::masks::tests::add(&mut rt, "bitmvk.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let inner: Vec<&str> = row
        .into_iter()
        .filter(|k| !["geometry", "masks"].contains(k))
        .collect();
    assert_eq!(tool_row_keys(&rt), inner);
}

#[test]
fn panel_header_icon_does_not_morph_when_switching_from_stack_to_tone() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "tone added", idle);
    let tone_id = rt.state.open_committed_tool().expect("tone id");

    toggle_stack(&mut rt);
    settle(&mut rt, "stack open", idle);
    tap(&mut rt, &crate::stack_panel::keys::stack_edit(tone_id));

    let icon_key = crate::tool_panel::keys::tool_header_icon(tone_id);
    for frame in 0..20 {
        rt.frame(1.0 / 60.0);
        if let Some(el) = rt
            .elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(icon_key.as_str()) && !e.exiting)
        {
            assert!(
                (el.rect[2] - 24.0).abs() < 1.0 && (el.rect[3] - 24.0).abs() < 1.0,
                "frame {frame}: header icon must stay 24×24 (never stretch from Stack title): {:?}",
                el.rect
            );
        }
    }
}

#[test]
fn toast_auto_dismisses_and_compact_controls_keep_touch_targets() {
    let mut rt = opened();
    assert!(rt.find("status").is_none(), "status bar is removed");

    rt.update(|s, _| s.toast_what_happened("Exported test.jpg", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.find(crate::chrome::keys::TOAST).is_some(),
        "toast appears over photo"
    );
    rt.frame(1.5);
    assert!(
        rt.state.toasts.shown().is_some(),
        "toast still visible at 1.5 s"
    );
    rt.frame(2.0);
    assert!(
        rt.state.toasts.shown().is_none(),
        "toast auto-dismisses after ~3 s"
    );

    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom().stage_size();
    rt.update(|s, _| {
        let mut by_hand = s.zoom();
        by_hand.zoom_at(2.0, stage.centre(), aspect, s.session.shown.frame_px);
        s.set_view(by_hand.transform(), s.view_how_now());
    });
    rt.frame(1.0 / 60.0);
    let fit_hit = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::RESET_ZOOM) && !e.exiting)
        .expect("reset-zoom hit element");
    let fit_pill = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::stage::keys::RESET_ZOOM_PILL) && !e.exiting)
        .expect("reset-zoom visual pill");
    assert!(
        fit_hit.rect[3] >= 44.0 && fit_hit.rect[2] >= 44.0,
        "Fit pill hit area must be >= 44 dp: {:?}",
        fit_hit.rect
    );
    assert!(
        fit_pill.rect[3] <= 30.0,
        "Fit pill visual height must be compact: {:?}",
        fit_pill.rect
    );

    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    settle(&mut rt, "geometry added", idle);
    let geom_id = rt.state.open_committed_tool().expect("geometry id");
    let tab_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(crate::tool_panel::keys::tab(geom_id, "crop").as_str()))
        .expect("geometry crop tab");
    assert!(
        tab_el.rect[3] >= 44.0,
        "segmented tab keeps >= 44 dp touch target: {:?}",
        tab_el.rect
    );
    tap(&mut rt, &crate::tool_panel::keys::tab(geom_id, "geometry"));
    rt.frame(1.0 / 60.0);
    let toggle_key = param_key(geom_id, param_path!("geometry.constrain"));
    let toggle_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(toggle_key.as_str()))
        .expect("constrain toggle");
    assert!(
        toggle_el.rect[3] >= 48.0,
        "custom toggle row keeps >= 48 dp hit height: {:?}",
        toggle_el.rect
    );
}

#[test]
fn toasts_are_live_regions_alert_for_errors_status_for_info() {
    let mut rt = opened();
    let role = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(crate::chrome::keys::TOAST) && !e.exiting)
            .expect("toast shown")
            .role
    };
    rt.update(|s, _| s.toast_what_happened("Export failed: disk full", ToastKind::Error));
    rt.frame(0.0);
    assert_eq!(role(&rt), "alert");
    rt.state.toasts.dismiss_all();
    rt.update(|s, _| s.toast_what_happened("Exported out.jpg", ToastKind::Info));
    rt.frame(0.0);
    assert_eq!(role(&rt), "status");
}

#[test]
fn tool_row_labels_fit_their_cells() {
    let rt = opened();
    let eng = rt.state.engine.cloned().unwrap();
    for def in tool_order(&eng) {
        let cell = element_rect(&rt, &crate::tool_row::keys::tool(&def.id));
        let label = rt
            .elements()
            .into_iter()
            .find(|e| {
                e.text.as_deref() == Some(tool_label(def))
                    && e.rect[0] >= cell[0]
                    && e.rect[0] < cell[0] + cell[2]
            })
            .unwrap_or_else(|| panic!("{} has a label", def.name));
        assert!(
            label.rect[0] + label.rect[2] <= cell[0] + cell[2],
            "{}: {:?} in {cell:?}",
            def.name,
            label.rect
        );
    }
}

#[test]
fn switching_tools_moves_the_photo_smoothly() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.white_balance");
    settle(&mut rt, "white balance open", idle);
    rt.frame(0.5);
    let photo = |rt: &Runtime<State>| {
        let sc = rt.window_scale();
        drawn_photos(rt)
            .into_iter()
            .find(|(r, _)| r[2] > 100.0 * sc)
            .map(|(r, _)| r.map(|v| v / sc))
            .expect("the photo is drawn")
    };
    let panel = |rt: &Runtime<State>| element_rect(rt, crate::chrome::keys::PANEL_SHELL)[3];
    let (start, wb_panel) = (photo(&rt), panel(&rt));
    tap(&mut rt, "tool-bitmvk.tone");
    let mut last = start;
    for step in 0..30 {
        rt.frame(1.0 / 60.0);
        let r = photo(&rt);
        assert!(
            (r[1] - last[1]).abs() < 3.0 && (r[3] - last[3]).abs() < 3.0,
            "frame {step}: the photo jumped from {last:?} to {r:?}"
        );
        last = r;
    }
    let moved = panel(&rt) - wb_panel;
    assert!(moved.abs() > 10.0, "the panels differ in height: {moved}");
    assert!(
        rt.state.session.stage.anim.is_none(),
        "the animation finished"
    );
    assert!(
        ((start[1] - last[1]) - moved * 0.5).abs() < 1.0,
        "{start:?} -> {last:?} for a {moved} pt taller panel"
    );
}

fn drawn_photo(rt: &Runtime<State>) -> [f32; 4] {
    let sc = rt.window_scale();
    drawn_photos(rt)
        .into_iter()
        .map(|(r, _)| r.map(|v| v / sc))
        .filter(|r| r[2] > 40.0)
        .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
        .expect("the photo is drawn")
}

fn progress_of(a: [f32; 4], b: [f32; 4], r: [f32; 4]) -> [Option<f32>; 4] {
    std::array::from_fn(|i| ((b[i] - a[i]).abs() > 2.0).then(|| (r[i] - a[i]) / (b[i] - a[i])))
}

#[test]
fn a_panel_opening_moves_and_scales_the_photo_on_one_curve() {
    let mut rt = opened_at((390.0, 500.0));
    rt.frame(0.5);
    let start = drawn_photo(&rt);
    tap(&mut rt, "tool-bitmvk.tone");
    let mut frames = vec![drawn_photo(&rt)];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        frames.push(drawn_photo(&rt));
    }
    assert!(
        rt.state.session.stage.anim.is_none(),
        "the animation finished"
    );
    let end = *frames.last().unwrap();
    assert!(
        end[2] < start[2] - 10.0,
        "the photo shrank: {start:?} -> {end:?}"
    );
    assert!(end[1] < start[1] - 10.0, "and moved: {start:?} -> {end:?}");
    let mut last = 0.0;
    for (i, r) in frames.iter().enumerate() {
        let p = progress_of(start, end, *r);
        let [_, Some(y), Some(w), _] = p else {
            panic!("y and w change: {p:?}")
        };
        assert!(
            (y - w).abs() < 0.03,
            "frame {i}: place and size apart ({y} vs {w}): {r:?}"
        );
        assert!(
            y >= last - 0.01 && y <= 1.01,
            "frame {i}: never back or past: {y}"
        );
        last = y;
    }
    assert!(
        progress_of(start, end, frames[1])[2].unwrap() > 0.05,
        "it scales from the first frames: {:?}",
        frames[1]
    );
}

#[test]
fn a_panel_opening_runs_the_view_at_most_once_a_frame_while_the_chrome_reports_its_layout() {
    let mut rt = opened_at((390.0, 500.0));
    rt.frame(0.5);
    let metrics = rt.state.metrics;
    tap(&mut rt, "tool-bitmvk.tone");
    let mut animated = 0;
    while rt.state.session.stage.anim.is_some() {
        let before = rt.present_view_commits();
        rt.frame(1.0 / 60.0);
        let commits = rt.present_view_commits() - before;
        assert!(
            commits <= 1,
            "frame {animated}: the layout reports commit with the frame's poll, not again: {commits}"
        );
        animated += 1;
        assert!(animated < 120, "the animation finishes");
    }
    assert!(animated > 1, "the panel animated");
    assert_ne!(
        rt.state.metrics, metrics,
        "the chrome reported its new layout"
    );
}

#[test]
fn closing_a_photo_while_the_stage_moves_leaves_no_live_transform_behind() {
    let mut rt = opened_at((390.0, 500.0));
    rt.frame(0.5);
    tap(&mut rt, "tool-bitmvk.tone");
    rt.frame(1.0 / 60.0);
    assert!(rt.state.session.stage.anim.is_some(), "the stage is moving");
    rt.update(|s, _| s.end_session());
    assert_eq!(
        (
            rt.state.zoom_live_scale.get(),
            rt.state.zoom_live_offset.get()
        ),
        (1.0, [0.0, 0.0])
    );
}

#[test]
fn entering_mask_mode_moves_the_rail_the_row_and_the_photo_as_one() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::done(&mut rt);
    rt.frame(0.5);
    let start = drawn_photo(&rt);
    let row_start = element_rect(&rt, crate::tool_row::keys::TOOL_ROW)[1];
    tap(&mut rt, crate::tool_row::keys::MASKS_TOOL);
    assert!(rt.state.masks.open());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "no panel opens");
    let mut frames = vec![(
        drawn_photo(&rt),
        element_rect(&rt, crate::tool_row::keys::TOOL_ROW)[1],
    )];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        let row = element_rect(&rt, crate::tool_row::keys::TOOL_ROW);
        let rail = element_rect(&rt, crate::masks::keys::MASK_RAIL_HOST);
        assert!(
            (row[1] + row[3] - rail[1]).abs() < 0.5,
            "the rail rides under the row"
        );
        frames.push((drawn_photo(&rt), row[1]));
    }
    assert!(
        rt.state.session.stage.anim.is_none(),
        "the animation finished"
    );
    let (end, row_end) = *frames.last().unwrap();
    let rail = crate::masks::RAIL_H;
    assert!(
        (row_start - row_end - rail).abs() < 0.5,
        "the row rose by the rail"
    );
    assert!(
        end[1] < start[1] - 10.0,
        "the photo moved up: {start:?} -> {end:?}"
    );
    let mut last = 0.0;
    for (i, (r, row)) in frames.iter().enumerate() {
        let row_p = (row_start - row) / rail;
        let [_, Some(y), ..] = progress_of(start, end, *r) else {
            panic!("y changes")
        };
        assert!(
            (y - row_p).abs() < 0.03,
            "frame {i}: the photo ({y}) and the row ({row_p}) apart"
        );
        assert!(
            y >= last - 0.01 && y <= 1.01,
            "frame {i}: never back or past: {y}"
        );
        last = y;
    }
}

fn shell_h(rt: &Runtime<State>) -> f32 {
    element_rect(rt, crate::chrome::keys::PANEL_SHELL)[3]
}

#[test]
fn a_panel_closed_while_opening_carries_on_before_turning_back() {
    let mut rt = opened();
    rt.frame(0.5);
    tap(&mut rt, "tool-bitmvk.tone");
    let mut hs = vec![shell_h(&rt)];
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
        hs.push(shell_h(&rt));
    }
    rt.update(|s, _| s.close_panels());
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        hs.push(shell_h(&rt));
    }
    let n = 5;
    let (before, after) = (hs[n - 1] - hs[n - 2], hs[n] - hs[n - 1]);
    assert!(before > 5.0, "it was opening: {hs:?}");
    assert!(
        (after - before).abs() < 0.2 * before + 1.0,
        "the speed carries on: {before} then {after} ({hs:?})"
    );
    let steps: Vec<f32> = hs.windows(2).map(|w| w[1] - w[0]).collect();
    assert!(
        steps.windows(2).all(|w| (w[1] - w[0]).abs() < 12.0),
        "no frame jumps: {steps:?}"
    );
    assert_eq!(*hs.last().unwrap(), 0.0, "it closed: {hs:?}");
    assert!(rt.state.session.stage.anim.is_none());
}

fn pull(rt: &mut Runtime<State>, moves: &[f32]) -> (f32, f32, Vec<(f32, [f32; 4])>) {
    let h = element_rect(rt, crate::chrome::keys::PANEL_HEADER);
    let (x, y) = (h[0] + h[2] * 0.5, h[1] + h[3] * 0.5);
    rt.frame(1.0);
    rt.pointer_down(x, y);
    rt.frame(1.0 / 60.0);
    let mut out = Vec::new();
    for dy in moves {
        rt.pointer_move(x, y + dy);
        rt.frame(1.0 / 60.0);
        out.push((shell_h(rt), drawn_photo(rt)));
    }
    (x, y, out)
}

#[test]
fn a_pulled_panel_follows_the_finger_and_the_release_carries_on() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let open_h = shell_h(&rt);
    let open = drawn_photo(&rt);
    let closed = {
        let mut reference = opened();
        reference.frame(0.5);
        drawn_photo(&reference)
    };
    let moves: Vec<f32> = (1..=8).map(|i| 12.0 * i as f32).collect();
    let (x, y, pulled) = pull(&mut rt, &moves);
    for ((h, photo), dy) in pulled.iter().zip(&moves) {
        assert!(
            (open_h - h - dy).abs() < 0.5,
            "the panel follows: {h} at {dy}"
        );
        let p = progress_of(open, closed, *photo);
        let want = dy / open_h;
        for v in p.iter().flatten() {
            assert!(
                (v - want).abs() < 0.02,
                "the photo follows: {p:?} at {want}"
            );
        }
    }
    rt.frame(0.3);
    let held = shell_h(&rt);
    rt.pointer_up(x, y + 96.0);
    let mut hs = vec![held];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        hs.push(shell_h(&rt));
    }
    assert!(
        hs.windows(2)
            .all(|w| w[1] >= w[0] - 0.01 && w[1] - w[0] < 30.0),
        "back up from where it was, smoothly: {hs:?}"
    );
    assert_eq!(*hs.last().unwrap(), open_h);
    assert!(
        matches!(panel_view(&rt.state), PanelView::Tool(_)),
        "it stays"
    );

    let moves: Vec<f32> = (1..=16).map(|i| 10.0 * i as f32).collect();
    let (x, y, pulled) = pull(&mut rt, &moves);
    let last = pulled.last().unwrap().0;
    rt.pointer_up(x, y + 160.0);
    rt.frame(1.0 / 60.0);
    let first = shell_h(&rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "it closed");
    let step = last - first;
    assert!(
        (step - 10.0).abs() < 2.5,
        "the first frame goes on at the finger's 10 pt a frame: {last} -> {first}"
    );
    settled(&mut rt);
    assert_eq!(shell_h(&rt), 0.0);
    let end = drawn_photo(&rt);
    assert!(
        end.iter().zip(&closed).all(|(a, b)| (a - b).abs() < 0.5),
        "the photo lands where a closed panel leaves it: {end:?} {closed:?}"
    );
}

#[test]
fn a_flicked_panel_goes_the_way_of_the_flick() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settled(&mut rt);
    let open_h = shell_h(&rt);
    let mut moves: Vec<f32> = (1..=10).map(|i| 18.0 * i as f32).collect();
    moves.extend([160.0, 140.0, 120.0]);
    let (x, y, _) = pull(&mut rt, &moves);
    assert!(120.0 / open_h > 0.4);
    rt.pointer_up(x, y + 120.0);
    settled(&mut rt);
    assert!(
        matches!(panel_view(&rt.state), PanelView::Tool(_)),
        "reopened"
    );
    assert_eq!(shell_h(&rt), open_h);
    let (x, y, _) = pull(&mut rt, &[15.0, 30.0, 45.0]);
    rt.pointer_up(x, y + 45.0);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "closed");
}

#[test]
fn the_photo_keeps_one_margin_from_every_edge() {
    let check = |rt: &mut Runtime<State>, what: &str| {
        settled(rt);
        rt.frame(0.5);
        let r = drawn_photo(rt);
        let st = element_rect(rt, crate::stage::keys::PREVIEW);
        let top = st[1];
        let gaps = [
            r[0] - st[0],
            r[1] - top,
            st[0] + st[2] - r[0] - r[2],
            st[1] + st[3] - r[1] - r[3],
        ];
        let m = FIT_MARGIN;
        assert!(gaps.iter().all(|g| *g >= m - 0.5), "{what}: {gaps:?}");
        let sides = (gaps[0] - m).abs() < 0.5 && (gaps[2] - m).abs() < 0.5;
        let ends = (gaps[1] - m).abs() < 0.5 && (gaps[3] - m).abs() < 0.5;
        assert!(sides || ends, "{what}: {gaps:?}");
    };
    let mut rt = opened_at((390.0, 500.0));
    check(&mut rt, "editor");
    tap(&mut rt, "tool-bitmvk.tone");
    check(&mut rt, "under a panel");
    close_panel(&mut rt);
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    rt.update(|s, _| s.close_panels());
    check(&mut rt, "mask mode");
}

#[test]
fn back_with_an_open_tool_whose_tool_left_the_registry_leaves_the_editor_in_one_press() {
    let mut rt = opened_with((390.0, 844.0), vec![test_tool("test.leaving", vec![])]);
    rt.update(|s, _| add_tool(s, &ToolId::new("test.leaving")));
    settle(&mut rt, "the tool is in", idle);
    assert!(rt.state.open_tool_id().is_some(), "the tool is open");
    let open = rt.state.engine.cloned().expect("an engine");
    let mut builtins_only = prism_core::registry::Registry::new(open.registry().limits());
    builtins_only.install(&prism_tools::Builtins).unwrap();
    land_a_tool_reload(&mut rt, open.with_registry(builtins_only));
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Hidden,
        "its panel is hidden"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.lib.screen(),
        library_ui::Screen::Library,
        "Back leaves the editor: nothing it could close shows"
    );
}

#[test]
fn back_with_a_tool_open_and_no_engine_leaves_the_editor_in_one_press() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "the tool is in", idle);
    assert!(rt.state.open_tool_id().is_some(), "the tool is open");
    rt.state.engine.lose();
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Hidden,
        "no engine shows no panel"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.lib.screen(), library_ui::Screen::Library);
}

#[test]
fn back_with_the_desktop_sides_hidden_still_closes_the_open_tool_first() {
    let mut rt = opened_then_switched_to((1200.0, 800.0), crate::state::Layout::Desktop);
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "the tool is in", idle);
    rt.update(|s, _| s.desk.sides.toggle_all());
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.open_tool_id().is_some(),
        "the tool is open behind the hidden sides"
    );
    rt.key(KeyEvent::from(Key::Escape));
    rt.frame(1.0 / 60.0);
    assert_eq!(rt.state.open_tool_id(), None, "Back closes the tool");
    assert_eq!(
        rt.state.lib.screen(),
        library_ui::Screen::Editor,
        "and stays in the editor"
    );
}

#[test]
fn the_desktop_shells_state_stays_inert_while_the_phone_edits() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    settle(&mut rt, "the tool is open", idle);
    let desk = &rt.state.desk;
    assert_eq!(desk.sides, crate::desktop::Sides::default());
    assert_eq!(desk.scope, crate::desktop::scopes::ScopeView::default());
    assert!(
        desk.sections_open.is_empty()
            && desk.pointer_nudge.is_none()
            && desk.popup_request.is_none()
    );
}

#[test]
fn tap_scrolls_whatever_scroller_holds_its_target_even_one_it_was_never_told_of() {
    let mut rt = opened_then_switched_to((1200.0, 360.0), crate::state::Layout::Desktop);
    let last_row = |rt: &Runtime<State>| {
        rt.elements()
            .into_iter()
            .filter(|e| {
                !e.exiting
                    && e.key
                        .as_deref()
                        .is_some_and(|k| k.starts_with("desk-tool-bitmvk."))
            })
            .max_by(|a, b| a.rect[1].total_cmp(&b.rect[1]))
            .expect("the desk's tool list")
    };
    let scroller_bottom = |rt: &Runtime<State>| {
        let row = last_row(rt);
        let elements = rt.elements();
        let mut at = row.parent;
        while let Some(i) = at {
            if elements[i].scroll_axes[1] {
                return elements[i].rect[1] + elements[i].rect[3];
            }
            at = elements[i].parent;
        }
        panic!("the tool list scrolls");
    };
    let key = last_row(&rt).key.unwrap();
    assert!(
        last_row(&rt).rect[1] > scroller_bottom(&rt),
        "the last tool starts out of sight"
    );
    crate::app_tests::scroll_into_every_scroller_around(&mut rt, &key);
    let row = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(key.as_str()) && !e.exiting)
        .unwrap();
    assert!(
        row.rect[1] + row.rect[3] <= scroller_bottom(&rt) + 0.5,
        "scrolled into sight: {:?}",
        row.rect
    );
}
