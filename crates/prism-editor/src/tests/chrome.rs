//! The chrome: panels opening and closing, toasts and the tool row.

use super::*;
use crate::masks::tests::settled;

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
fn panel_header_icon_does_not_morph_when_switching_from_stack_to_tone() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    settle(&mut rt, "tone added", idle);
    let tone_id = rt.state.selected.expect("tone id");

    // Open Stack panel (no header icon, wide title text), settle, then switch to Tone.
    toggle_stack(&mut rt);
    settle(&mut rt, "stack open", idle);
    tap(&mut rt, &format!("stack-edit-{}", tone_id.0));

    let icon_key = format!("tool-header-icon-{}", tone_id.0);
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
    // The drawn photo, in points.
    let photo = |rt: &Runtime<State>| {
        let sc = rt.window_scale();
        drawn_photos(rt)
            .into_iter()
            .find(|(r, _)| r[2] > 100.0 * sc)
            .map(|(r, _)| r.map(|v| v / sc))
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

/// The photo as drawn this frame, `[x, y, w, h]` in points: the largest image painted.
fn drawn_photo(rt: &Runtime<State>) -> [f32; 4] {
    let sc = rt.window_scale();
    drawn_photos(rt)
        .into_iter()
        .map(|(r, _)| r.map(|v| v / sc))
        .filter(|r| r[2] > 40.0)
        .max_by(|a, b| (a[2] * a[3]).total_cmp(&(b[2] * b[3])))
        .expect("the photo is drawn")
}

/// How far `r` is from `a` to `b` along each of `[x, y, w, h]` that changes (`None` where `a`
/// and `b` are the same).
fn progress_of(a: [f32; 4], b: [f32; 4], r: [f32; 4]) -> [Option<f32>; 4] {
    std::array::from_fn(|i| ((b[i] - a[i]).abs() > 2.0).then(|| (r[i] - a[i]) / (b[i] - a[i])))
}

/// Opening a panel moves and scales the photo as one: in a window short enough that the
/// panel makes the photo height-limited, its place and size run on one curve from the first
/// frame to the last (it used to move first and only shrink once the stage got short enough).
#[test]
fn a_panel_opening_moves_and_scales_the_photo_on_one_curve() {
    let mut rt = opened_at((390.0, 500.0));
    rt.frame(0.5);
    let start = drawn_photo(&rt);
    tap(&mut rt, "tool-builtin.tone");
    let mut frames = vec![drawn_photo(&rt)];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        frames.push(drawn_photo(&rt));
    }
    assert!(rt.state.stage_anim.is_none(), "the animation finished");
    let end = *frames.last().unwrap();
    assert!(end[2] < start[2] - 10.0, "the photo shrank: {start:?} -> {end:?}");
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
        assert!(y >= last - 0.01 && y <= 1.01, "frame {i}: never back or past: {y}");
        last = y;
    }
    assert!(
        progress_of(start, end, frames[1])[2].unwrap() > 0.05,
        "it scales from the first frames: {:?}",
        frames[1]
    );
}

/// Entering Mask mode with a mask brings the tool row and the rail under it up as one motion
/// with the photo: the rail is part of the controls' target, so the row's rise and the
/// photo's move run on one curve from the first frame to the last, the photo never going the
/// other way (it used to jump for the mask bar first, then ease for the panel).
#[test]
fn entering_mask_mode_moves_the_rail_the_row_and_the_photo_as_one() {
    let mut rt = opened();
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::done(&mut rt);
    rt.frame(0.5);
    let start = drawn_photo(&rt);
    let row_start = element_rect(&rt, "tool-row")[1];
    tap(&mut rt, "tool-masks");
    assert!(rt.state.masks.open());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "no panel opens");
    let mut frames = vec![(drawn_photo(&rt), element_rect(&rt, "tool-row")[1])];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        let row = element_rect(&rt, "tool-row");
        let rail = element_rect(&rt, "mask-rail-host");
        assert!((row[1] + row[3] - rail[1]).abs() < 0.5, "the rail rides under the row");
        frames.push((drawn_photo(&rt), row[1]));
    }
    assert!(rt.state.stage_anim.is_none(), "the animation finished");
    let (end, row_end) = *frames.last().unwrap();
    let rail = crate::masks::RAIL_H;
    assert!((row_start - row_end - rail).abs() < 0.5, "the row rose by the rail");
    assert!(end[1] < start[1] - 10.0, "the photo moved up: {start:?} -> {end:?}");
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
        assert!(y >= last - 0.01 && y <= 1.01, "frame {i}: never back or past: {y}");
        last = y;
    }
}

/// The panel's height on screen.
fn shell_h(rt: &Runtime<State>) -> f32 {
    element_rect(rt, "panel-shell")[3]
}

/// A panel closed while it opens carries on from where it is at the speed it had, then
/// turns back: no frame jumps it, nor drops its speed.
#[test]
fn a_panel_closed_while_opening_carries_on_before_turning_back() {
    let mut rt = opened();
    rt.frame(0.5);
    tap(&mut rt, "tool-builtin.tone");
    let mut hs = vec![shell_h(&rt)];
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
        hs.push(shell_h(&rt));
    }
    rt.update(|s, _| close_panels(s));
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
    assert!(rt.state.stage_anim.is_none());
}

/// Pulls the open panel's header from its middle down by each of `moves` (the travel since the
/// press, a frame apart), and returns the panel's height and the drawn photo after each.
fn pull(rt: &mut Runtime<State>, moves: &[f32]) -> (f32, f32, Vec<(f32, [f32; 4])>) {
    let h = element_rect(rt, "panel-header");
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

/// Dragging the panel's header pulls the whole panel with the finger, the photo above growing
/// with it on the same path it takes when the panel closes; a release short of half way and
/// slow springs it back from where it is, and one past half way carries on, at the finger's
/// speed, to closed.
#[test]
fn a_pulled_panel_follows_the_finger_and_the_release_carries_on() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let open_h = shell_h(&rt);
    let open = drawn_photo(&rt);
    // Where the photo goes with the panel closed.
    let closed = {
        let mut probe = opened();
        probe.frame(0.5);
        drawn_photo(&probe)
    };
    let moves: Vec<f32> = (1..=8).map(|i| 12.0 * i as f32).collect();
    let (x, y, pulled) = pull(&mut rt, &moves);
    for ((h, photo), dy) in pulled.iter().zip(&moves) {
        assert!((open_h - h - dy).abs() < 0.5, "the panel follows: {h} at {dy}");
        let p = progress_of(open, closed, *photo);
        let want = dy / open_h;
        for v in p.iter().flatten() {
            assert!((v - want).abs() < 0.02, "the photo follows: {p:?} at {want}");
        }
    }
    // Held still, then let go short of half way: it springs back from where it is.
    rt.frame(0.3);
    let held = shell_h(&rt);
    rt.pointer_up(x, y + 96.0);
    let mut hs = vec![held];
    for _ in 0..30 {
        rt.frame(1.0 / 60.0);
        hs.push(shell_h(&rt));
    }
    assert!(
        hs.windows(2).all(|w| w[1] >= w[0] - 0.01 && w[1] - w[0] < 30.0),
        "back up from where it was, smoothly: {hs:?}"
    );
    assert_eq!(*hs.last().unwrap(), open_h);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)), "it stays");

    // Past half way, moving down at 600 pt/s: it closes, carrying on at that speed.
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

/// A flick decides where a pulled panel goes, wherever the finger lifts: up reopens it from
/// past half way, down closes it from a short pull.
#[test]
fn a_flicked_panel_goes_the_way_of_the_flick() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    settled(&mut rt);
    let open_h = shell_h(&rt);
    // Down past half way, then a quick flick back up.
    let mut moves: Vec<f32> = (1..=10).map(|i| 18.0 * i as f32).collect();
    moves.extend([160.0, 140.0, 120.0]);
    let (x, y, _) = pull(&mut rt, &moves);
    assert!(120.0 / open_h > 0.4);
    rt.pointer_up(x, y + 120.0);
    settled(&mut rt);
    assert!(matches!(panel_view(&rt.state), PanelView::Tool(_)), "reopened");
    assert_eq!(shell_h(&rt), open_h);
    // A short, quick flick down closes it.
    let (x, y, _) = pull(&mut rt, &[15.0, 30.0, 45.0]);
    rt.pointer_up(x, y + 45.0);
    settled(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden, "closed");
}

/// The photo at fit keeps [`FIT_MARGIN`] from the edges of the stage, in the plain editor,
/// under a panel that makes it height-limited, and above Mask mode's tool row and rail:
/// on both sides along the axis it fills, and at least that on the other.
#[test]
fn the_photo_keeps_one_margin_from_every_edge() {
    let check = |rt: &mut Runtime<State>, what: &str| {
        settled(rt);
        rt.frame(0.5);
        let r = drawn_photo(rt);
        let st = element_rect(rt, "preview");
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
    tap(&mut rt, "tool-builtin.tone");
    check(&mut rt, "under a panel");
    close_panel(&mut rt);
    crate::masks::tests::new_mask(&mut rt);
    crate::masks::tests::adjust(&mut rt);
    rt.update(|s, _| close_panels(s));
    check(&mut rt, "mask mode");
}
