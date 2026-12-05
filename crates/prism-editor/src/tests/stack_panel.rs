//! The stack panel: reordering, toggling and removing entries.

use super::*;

#[test]
fn stack_panel_reorders_hides_and_removes() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "render", idle);
    assert_eq!(
        instances(&rt.state)
            .iter()
            .map(|i| i.0.as_str())
            .collect::<Vec<_>>(),
        ["builtin.basic", "builtin.vignette"]
    );
    toggle_stack(&mut rt);
    assert!(rt.state.show_stack);
    rt.frame(0.0);
    let exposure = rt.state.rec.as_ref().unwrap().stack[0].id();
    let vignette = rt.state.rec.as_ref().unwrap().stack[1].id();
    // Bottom-to-top display: vignette (last-applied) sits ABOVE exposure (first-applied).
    let (_, ey) = rt
        .find(&format!("entry-{}", exposure.0))
        .expect("exposure row");
    let (_, vy) = rt
        .find(&format!("entry-{}", vignette.0))
        .expect("vignette row");
    assert!(
        vy < ey,
        "stack displays bottom-to-top: vignette (y={vy}) must appear above exposure (y={ey})"
    );
    // Drag vignette's handle down onto exposure's slot to move vignette earlier.
    let (hx, hy) = rt
        .find(&format!("drag-{}", vignette.0))
        .expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.stack_drag.map(|d| d.to_display),
        Some(1),
        "tracks target drop slot mid-drag"
    );
    rt.pointer_up(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        instances(&rt.state)[0].0,
        "builtin.vignette",
        "moved earlier by drag-and-drop"
    );
    // Let drop-glide animation settle before tapping row buttons.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, &format!("toggle-{}", vignette.0));
    assert!(!instances(&rt.state)[0].1, "hidden");
    tap(&mut rt, &format!("remove-{}", vignette.0));
    assert_eq!(instances(&rt.state).len(), 1, "removed");
    settle(&mut rt, "render", idle);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toast
    );
    close_panel(&mut rt);
    assert!(!rt.state.show_stack);
}

#[test]
fn reorder_advisories_are_allowed_without_warning_ui() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.geometry")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "tools added", idle);
    let vignette = rt.state.rec.as_ref().unwrap().stack[1].id();
    assert_eq!(instances(&rt.state)[0].0, "builtin.geometry");

    // Moving vignette before geometry violates vignette's "after geometry" advisory. The
    // move stays allowed and no advisory warning or toast is shown.
    rt.update(|s, _| {
        assert!(
            reorder_entry(s, Place::Stack, vignette, 0),
            "the move is allowed"
        );
    });
    settle(&mut rt, "reorder render", idle);
    assert_eq!(instances(&rt.state)[0].0, "builtin.vignette");
    rt.frame(0.0);
    assert!(
        rt.find("warning").is_none(),
        "no advisory warning note on screen"
    );
    assert!(rt.state.toast.is_none(), "advisory does not raise a toast");
}

#[test]
fn lazy_tool_insertion_and_in_stack_dot() {
    let mut rt = opened();
    rt.frame(0.0);
    assert!(rt.find("in-stack-builtin.basic").is_none());

    // Opening a tool creates a pending panel without adding it to the stack.
    tap(&mut rt, "tool-builtin.basic");
    assert!(instances(&rt.state).is_empty());
    let pending_id = rt.state.pending.as_ref().expect("pending exposure").id;
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];
    rt.frame(0.0);

    // Tapping the thumb (the value is at its default, so the thumb sits at the centre)
    // and double-tapping it must NOT insert the pending tool: neither changes the value.
    let (sx, sy) = rt.find(&param_key(pending_id, &exp_path)).expect("slider");
    rt.frame(1.0);
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
    rt.pointer_down(sx, sy);
    rt.pointer_up(sx, sy);
    rt.frame(1.0 / 60.0);
    assert!(
        instances(&rt.state).is_empty(),
        "tapping a pending control's thumb at default must not insert into stack"
    );

    // Closing the panel without changes leaves the stack untouched and shows no dot.
    close_panel(&mut rt);
    assert!(instances(&rt.state).is_empty());
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.basic").is_none(),
        "closed unedited tool gets no in-stack dot"
    );

    // Reopen and drag the slider: first real change inserts at Engine::insert_index.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().expect("pending exposure").id;
    rt.frame(1.0);
    let (sx, sy) = rt.find(&param_key(id, &exp_path)).expect("slider");
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 40.0, sy);
    rt.pointer_up(sx + 40.0, sy);
    settle(&mut rt, "pending promoted", idle);
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());

    // Closing the panel now shows the "already in stack" dot on the exposure icon.
    close_panel(&mut rt);
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-builtin.basic").is_some(),
        "committed tool shows in-stack dot when not active"
    );

    // Double-tapping ON the thumb back to default does NOT remove an already-added instance.
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(1.0);
    let exp_k = param_key(id, &exp_path);
    let r = rt
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref() == Some(exp_k.as_str()))
        .expect("slider")
        .rect;
    let cur = current_scalar(&rt.state, id, &exp_path).unwrap();
    let thumb_x = r[0] + ((cur - (-5.0)) / 10.0) * r[2];
    let sy = r[1] + r[3] * 0.5;
    for _ in 0..2 {
        rt.pointer_down(thumb_x, sy);
        rt.pointer_up(thumb_x, sy);
        rt.frame(1.0 / 60.0);
    }
    settle(&mut rt, "reset to default", idle);
    assert_eq!(current_scalar(&rt.state, id, &exp_path), Some(0.0));
    assert_eq!(
        instances(&rt.state).len(),
        1,
        "double-tap reset does not remove an already-added instance"
    );

    // Placement ordering via Engine::insert_index: late tool goes after early, another early
    // tool goes before late.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    let vig_id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            vig_id,
            &[Seg::Key("amount".into())],
            -0.4,
            Quality::Final,
        )
    });
    settle(&mut rt, "vignette promoted", idle);
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.color_grading")));
    let cg_id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| {
        set_param(
            s,
            cg_id,
            &[Seg::Key("balance".into())],
            25.0,
            Quality::Final,
        )
    });
    settle(&mut rt, "color grading promoted", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        ["builtin.basic", "builtin.color_grading", "builtin.vignette"],
        "pending tools insert at Engine::insert_index"
    );
}

#[test]
fn stack_drag_reordering_validates_rules_and_renders_once() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.vignette")));
    settle(&mut rt, "three tools", idle);
    let exp_id = rt.state.rec.as_ref().unwrap().stack[0].id();
    let cg_id = rt.state.rec.as_ref().unwrap().stack[1].id();
    let vig_id = rt.state.rec.as_ref().unwrap().stack[2].id();
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.2,
            Quality::Final,
        )
    });
    settle(&mut rt, "exposure edited", idle);

    toggle_stack(&mut rt);
    rt.frame(0.0);
    // Verify bottom-to-top display: vignette (top) -> color_grading -> exposure (bottom).
    let (_, y_vig) = rt.find(&format!("entry-{}", vig_id.0)).expect("vig");
    let (_, y_cg) = rt.find(&format!("entry-{}", cg_id.0)).expect("cg");
    let (_, y_exp) = rt.find(&format!("entry-{}", exp_id.0)).expect("exp");
    assert!(y_vig < y_cg && y_cg < y_exp, "{y_vig} < {y_cg} < {y_exp}");

    // Row edit button opens that exact instance in its tool panel (replacing stack-reset).
    assert!(
        rt.find(&format!("stack-reset-{}", exp_id.0)).is_none(),
        "stack rows no longer have reset buttons"
    );
    tap(&mut rt, &format!("stack-edit-{}", exp_id.0));
    assert!(!rt.state.show_stack);
    assert_eq!(rt.state.selected, Some(exp_id));
    assert_eq!(instances(&rt.state).len(), 3);
    toggle_stack(&mut rt);
    rt.frame(0.0);
    settle(&mut rt, "stack reopened", idle);

    // Drag exposure (bottom) up by 2 rows to top: exactly ONE Final render follows drop.
    let gen_before = rt.state.generation.load(Ordering::SeqCst);
    let (hx, hy) = rt.find(&format!("drag-{}", exp_id.0)).expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before,
        "dragging in the stack does not render mid-drag"
    );
    rt.pointer_up(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.generation.load(Ordering::SeqCst),
        gen_before + 1,
        "dropping triggers exactly one Final render"
    );
    settle(&mut rt, "reordered render", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        ["builtin.color_grading", "builtin.vignette", "builtin.basic"]
    );

    // Engine::validate rule: an invalid mosaic entry in the RGB stack causes reorder refusal.
    let mosaic_id = {
        let eng = rt.state.engine.clone().unwrap();
        let def = eng
            .registry()
            .tool(&ToolId::new("builtin.raw.highlight_clip"))
            .unwrap()
            .clone();
        let rec = rt.state.rec.as_mut().unwrap();
        let inst = rec.instance(&def);
        let id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        id
    };
    let before_stack = rt.state.rec.as_ref().unwrap().stack.clone();
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, mosaic_id, 0));
    assert!(!moved, "invalid input-kind move must be refused");
    assert_eq!(rt.state.rec.as_ref().unwrap().stack, before_stack);
    assert!(
        toast_text(&rt.state).starts_with("Cannot move:"),
        "toast explains refusal: {:?}",
        rt.state.toast
    );
}

#[test]
fn raw_block_entries_cannot_be_reordered_or_undercut() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    let eng = rt.state.engine.clone().unwrap();
    let rec = eng
        .add_source(SourceImage::new(
            SourceId("raw-reorder".into()),
            9,
            prism_core::Size::new(96, 64),
            prism_core::Primaries::REC709,
            SourcePixels::Mosaic(Mosaic {
                cfa: Cfa::bayer("RGGB"),
                data: vec![0.25; 96 * 64],
                wb: [1.8, 1.0, 1.5],
                cam_to_xyz: prism_core::Primaries::REC709.to_xyz(),
            }),
        ))
        .unwrap();
    let raw_demosaic_id = rec.raw.as_ref().unwrap().demosaic.id;
    rt.update(|s, _| {
        s.open_result(Ok(Opened {
            rec,
            name: "raw.dng".into(),
            open_gen: s.open_gen.load(Ordering::SeqCst),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            original: Arc::new(crate::nd_export::Original::new(
                SourceId("test-key".into()),
                &[],
                None,
            )),
            notice: None,
        }))
    });
    settle(&mut rt, "raw preview", |s| s.has_preview && idle(s));
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.selected.unwrap();

    // Direct refusal when trying to move the RAW demosaic entry itself.
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, raw_demosaic_id, 0));
    assert!(!moved, "RAW demosaic cannot move");
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "short refusal toast mentions RAW: {:?}",
        rt.state.toast
    );

    // Dragging a tool downward past the bottom onto the fixed RAW row refuses with a toast.
    toggle_stack(&mut rt);
    rt.frame(0.0);
    assert!(rt.find("entry-raw").is_some(), "RAW block shown at bottom");
    let (hx, hy) = rt.find(&format!("drag-{}", exp_id.0)).expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "dropping below RAW shows refusal toast: {:?}",
        rt.state.toast
    );
}

#[test]
fn stack_drag_animates_siblings_and_glides_on_drop() {
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("builtin.basic"));
        add_tool(s, &ToolId::new("builtin.color_grading"));
        add_tool(s, &ToolId::new("builtin.vignette"));
    });
    settle(&mut rt, "three tools", idle);
    toggle_stack(&mut rt);
    settle(&mut rt, "stack settled", idle);

    let cg_id = rt.state.rec.as_ref().unwrap().stack[1].id();
    let vig_id = rt.state.rec.as_ref().unwrap().stack[2].id();
    let row_y = |rt: &Runtime<State>, id: InstanceId| -> f32 {
        rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some(format!("entry-{}", id.0).as_str()) && !e.exiting)
            .expect("stack row")
            .rect[1]
    };
    let cg_y0 = row_y(&rt, cg_id);
    let vig_y0 = row_y(&rt, vig_id);

    // Drag vignette down past color_grading; color_grading must animate smoothly UP (not snap).
    let (hx, hy) = rt.find(&format!("drag-{}", vig_id.0)).expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 1.35);
    rt.frame(1.0 / 60.0);
    let cg_y_mid = row_y(&rt, cg_id);
    assert!(
        cg_y_mid < cg_y0 && cg_y_mid > vig_y0 + 1.0,
        "sibling row animates smoothly mid-drag instead of snapping: start={cg_y0}, mid={cg_y_mid}, target={vig_y0}"
    );
    // Let sibling settle into slot 0 while drag is still held.
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let cg_y_open = row_y(&rt, cg_id);
    assert!(
        (cg_y_open - vig_y0).abs() < 1.5,
        "sibling settles into vacated slot 0: {cg_y_open} vs {vig_y0}"
    );

    // Drop vignette while 0.35*PITCH past slot 1: it must glide smoothly into slot 1, not snap.
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 1.35);
    rt.frame(1.0 / 60.0);
    let vig_y_after_drop = row_y(&rt, vig_id);
    assert!(
        vig_y_after_drop > cg_y0 + 2.0,
        "dropped row starts gliding from finger position instead of snapping: {vig_y_after_drop} vs final {cg_y0}"
    );
    for _ in 0..25 {
        rt.frame(1.0 / 60.0);
    }
    let vig_y_final = row_y(&rt, vig_id);
    assert!(
        (vig_y_final - cg_y0).abs() < 1.5,
        "dropped row glides cleanly to its final slot: {vig_y_final} vs {cg_y0}"
    );
}
