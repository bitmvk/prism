//! The chrome: panels opening and closing, toasts and the tool row.

use super::*;

#[test]
fn the_panel_appears_and_disappears_from_real_taps() {
    let mut rt = opened();
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.tone");
    let id = rt
        .state
        .pending
        .as_ref()
        .expect("exposure opened pending")
        .id;
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    tap(&mut rt, &format!("reset-{}", id.0)); // a second tap on the icon is not needed
    tap(&mut rt, "tool-builtin.tone");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "icon closes");
    tap(&mut rt, "tool-builtin.tone");
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "× closes");
    assert_eq!(rt.state.selected, None);
    assert!(rt.state.pending.is_none());
    toggle_stack(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Stack);
    close_panel(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
}

/// The tool row's cells by their key after `tool-`, left to right.
fn tool_row_keys(rt: &Runtime<State>) -> Vec<String> {
    let mut cells: Vec<(f32, String)> = rt
        .elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .filter_map(|e| {
            let key = e.key.as_deref()?.strip_prefix("tool-")?;
            let cell = key.starts_with("builtin.") || key == "masks" || key == "raw";
            cell.then(|| (e.rect[0], key.trim_start_matches("builtin.").to_string()))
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
        "masks",
        "sharpen",
        "grain",
        "vignette",
        "gradient_map",
        "lut",
    ];
    assert_eq!(tool_row_keys(&rt), row);
    let eng = rt.state.engine.clone().unwrap();
    let order: Vec<&str> = tool_order(&eng).iter().map(|d| d.id.0.as_str()).collect();
    let tools: Vec<&str> = DEFAULT_PINS
        .into_iter()
        .filter(|id| *id != MASKS_CELL)
        .collect();
    assert_eq!(order[..tools.len()], tools[..]);

    // A mask's Edit Adjustments: the same, without the tools that change the frame or Masks.
    crate::masks::tests::add(&mut rt, "builtin.mask.radial");
    crate::masks::tests::adjust(&mut rt);
    let inner: Vec<&str> = row
        .into_iter()
        .filter(|k| !["geometry", "masks"].contains(k))
        .collect();
    assert_eq!(tool_row_keys(&rt), inner);
}

#[test]
fn panel_header_icon_does_not_morph_when_switching_from_stack_to_basic() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "basic added", idle);
    let basic_id = rt.state.selected.expect("basic id");

    // Open Stack panel (no header icon, wide title text), settle, then switch to Tone.
    toggle_stack(&mut rt);
    settle(&mut rt, "stack open", idle);
    tap(&mut rt, &format!("stack-edit-{}", basic_id.0));

    let icon_key = format!("tool-header-icon-{}", basic_id.0);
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

    // Trigger a transient toast and verify it renders and auto-dismisses after ~3 s.
    rt.update(|s, _| s.show_toast("Exported test.jpg", ToastKind::Info));
    rt.frame(1.0 / 60.0);
    assert!(rt.find("toast").is_some(), "toast appears over photo");
    rt.frame(1.5);
    assert!(rt.state.toast.is_some(), "toast still visible at 1.5 s");
    rt.frame(2.0);
    assert!(rt.state.toast.is_none(), "toast auto-dismisses after ~3 s");

    // Zoom in and verify Fit pill is compact visually while keeping a >= 44 dp hit area.
    let aspect = rt.state.preview_aspect();
    let stage = rt.state.zoom.stage_size();
    rt.update(|s, _| {
        s.zoom
            .zoom_at(2.0, [stage[0] * 0.5, stage[1] * 0.5], aspect, s.frame_px);
    });
    rt.frame(1.0 / 60.0);
    let fit_hit = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("reset-zoom") && !e.exiting)
        .expect("reset-zoom hit element");
    let fit_pill = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some("reset-zoom-pill") && !e.exiting)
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

    // Geometry segmented tabs and custom toggle switch keep >= 44-48 dp touch targets.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    settle(&mut rt, "geometry added", idle);
    let geom_id = rt.state.selected.expect("geometry id");
    let tab_el = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(format!("tab-{}-crop", geom_id.0).as_str()))
        .expect("geometry crop tab");
    assert!(
        tab_el.rect[3] >= 44.0,
        "segmented tab keeps >= 44 dp touch target: {:?}",
        tab_el.rect
    );
    tap(&mut rt, &format!("tab-{}-geometry", geom_id.0));
    rt.frame(1.0 / 60.0);
    let toggle_key = param_key(
        geom_id,
        &[Seg::Key("geometry".into()), Seg::Key("constrain".into())],
    );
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
            .find(|e| e.key.as_deref() == Some("toast") && !e.exiting)
            .expect("toast shown")
            .role
    };
    rt.update(|s, _| s.show_toast("Export failed: disk full", ToastKind::Error));
    rt.frame(0.0);
    assert_eq!(role(&rt), "alert");
    rt.update(|s, _| s.show_toast("Exported out.jpg", ToastKind::Info));
    rt.frame(0.0);
    assert_eq!(role(&rt), "status");
}

#[test]
fn tool_row_labels_fit_their_cells() {
    let rt = opened();
    let eng = rt.state.engine.clone().unwrap();
    for def in tool_order(&eng) {
        let cell = element_rect(&rt, &format!("tool-{}", def.id));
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

/// Switching from one tool's panel to another's never makes the photo jump: when the two
/// panels differ in height the photo eases to its new place, as when a panel opens.
/// Switching between tools whose panels differ in height (White Balance's modelled rows,
/// Tone's full panel) eases the drawn photo to its new place: no frame jumps it. A tool
/// switch runs more than one view pass before `poll` starts the stage animation, and the
/// animation used to start from the already-shrunk stage, snapping the photo there, easing
/// it past its place by the same amount, then snapping back.
#[test]
fn switching_tools_moves_the_photo_smoothly() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.white_balance");
    settle(&mut rt, "white balance open", idle);
    rt.frame(0.5);
    // The drawn photo (its GPU image instance), in points.
    let photo = |rt: &Runtime<State>| {
        let sc = rt.window_scale();
        rt.instances
            .iter()
            .find(|i| i.params[1] == rune::render::KIND_IMAGE && i.rect[2] > 100.0 * sc)
            .map(|i| i.rect.map(|v| v / sc))
            .expect("the photo is drawn")
    };
    let panel = |rt: &Runtime<State>| element_rect(rt, "panel-shell")[3];
    let (start, wb_panel) = (photo(&rt), panel(&rt));
    tap(&mut rt, "tool-builtin.tone");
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
    assert!(rt.state.stage_anim.is_none(), "the animation finished");
    // A width-limited photo stays centred in the stage: it moves by half the panel change.
    assert!(
        ((start[1] - last[1]) - moved * 0.5).abs() < 1.0,
        "{start:?} -> {last:?} for a {moved} pt taller panel"
    );
}
