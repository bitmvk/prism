use super::*;

#[test]
fn stack_panel_reorders_hides_and_removes() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "render", idle);
    assert_eq!(
        instances(&rt.state)
            .iter()
            .map(|i| i.0.as_str())
            .collect::<Vec<_>>(),
        ["bitmvk.tone", "bitmvk.vignette"]
    );
    toggle_stack(&mut rt);
    assert_eq!(rt.state.panel(), EditorPanel::Stack);
    rt.frame(0.0);
    let exposure = rt.state.session.doc.rec().unwrap().stack()[0].id();
    let vignette = rt.state.session.doc.rec().unwrap().stack()[1].id();
    let (_, ey) = rt
        .find(&crate::stack_panel::keys::entry(exposure))
        .expect("exposure row");
    let (_, vy) = rt
        .find(&crate::stack_panel::keys::entry(vignette))
        .expect("vignette row");
    assert!(
        vy < ey,
        "stack displays bottom-to-top: vignette (y={vy}) must appear above exposure (y={ey})"
    );
    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(vignette))
        .expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.session.drags.stack.map(|d| d.to_display),
        Some(1),
        "tracks target drop slot mid-drag"
    );
    rt.pointer_up(hx, hy + STACK_ROW_PITCH);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        instances(&rt.state)[0].0,
        "bitmvk.vignette",
        "moved earlier by drag-and-drop"
    );
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    tap(&mut rt, &crate::stack_panel::keys::toggle(vignette));
    assert!(!instances(&rt.state)[0].1, "hidden");
    tap(&mut rt, &crate::stack_panel::keys::remove(vignette));
    assert_eq!(instances(&rt.state).len(), 1, "removed");
    settle(&mut rt, "render", idle);
    assert!(
        !toast_text(&rt.state).contains("failed"),
        "{:?}",
        rt.state.toasts.shown()
    );
    close_panel(&mut rt);
    assert_ne!(rt.state.panel(), EditorPanel::Stack);
}

#[test]
fn an_added_tool_goes_below_the_first_tool_it_usually_comes_before() {
    let mut rt = opened();
    let order = |rt: &Runtime<State>| -> Vec<String> {
        let added = instances(&rt.state);
        added.iter().map(|i| i.0.replace("bitmvk.", "")).collect()
    };
    for (tool, want) in [
        ("grain", &["grain"][..]),
        ("tone", &["grain", "tone"]),
        ("sharpen", &["grain", "tone", "sharpen"]),
        (
            "noise_reduction",
            &["grain", "noise_reduction", "tone", "sharpen"],
        ),
        (
            "white_balance",
            &[
                "grain",
                "noise_reduction",
                "white_balance",
                "tone",
                "sharpen",
            ],
        ),
    ] {
        rt.update(|s, _| add_tool(s, &ToolId::new(&format!("bitmvk.{tool}"))));
        settle(&mut rt, "render", idle);
        assert_eq!(order(&rt), want, "after adding {tool}");
    }
}

#[test]
fn reorder_advisories_are_allowed_without_warning_ui() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.geometry")));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "tools added", idle);
    let vignette = rt.state.session.doc.rec().unwrap().stack()[1].id();
    assert_eq!(instances(&rt.state)[0].0, "bitmvk.geometry");

    rt.update(|s, _| {
        assert!(
            reorder_entry(s, Place::Stack, vignette, 0),
            "the move is allowed"
        );
    });
    settle(&mut rt, "reorder render", idle);
    assert_eq!(instances(&rt.state)[0].0, "bitmvk.vignette");
    rt.frame(0.0);
    assert!(
        rt.find("warning").is_none(),
        "no advisory warning note on screen"
    );
    assert!(
        rt.state.toasts.shown().is_none(),
        "advisory does not raise a toast"
    );
}

#[test]
fn lazy_tool_insertion_and_in_stack_dot() {
    let mut rt = opened();
    rt.frame(0.0);
    assert!(rt.find("in-stack-bitmvk.tone").is_none());

    tap(&mut rt, "tool-bitmvk.tone");
    assert!(instances(&rt.state).is_empty());
    let pending_id = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending exposure")
        .id();
    let exp_path = param_path!("tone.exposure").clone();
    rt.frame(0.0);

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

    close_panel(&mut rt);
    assert!(instances(&rt.state).is_empty());
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-bitmvk.tone").is_none(),
        "closed unedited tool gets no in-stack dot"
    );

    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("pending exposure")
        .id();
    rt.frame(1.0);
    let (sx, sy) = rt.find(&param_key(id, &exp_path)).expect("slider");
    rt.pointer_down(sx, sy);
    rt.pointer_move(sx + 40.0, sy);
    rt.pointer_up(sx + 40.0, sy);
    settle(&mut rt, "pending promoted", idle);
    assert_eq!(instances(&rt.state), [("bitmvk.tone".to_string(), true)]);
    assert_eq!(rt.state.open_committed_tool(), Some(id));
    assert!(rt.state.session.doc.pending().is_none());

    close_panel(&mut rt);
    rt.frame(0.0);
    assert!(
        rt.find("in-stack-bitmvk.tone").is_some(),
        "committed tool shows in-stack dot when not active"
    );

    tap(&mut rt, "tool-bitmvk.tone");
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

    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.vignette")));
    let vig_id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| set_param(s, vig_id, param_path!("amount"), -0.4, Progress::Completed));
    settle(&mut rt, "vignette promoted", idle);
    rt.update(|s, _| tap_tool(s, &ToolId::new("bitmvk.color_grading")));
    let cg_id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| {
        set_param(
            s,
            cg_id,
            param_path!("shadow_balance"),
            25.0,
            Progress::Completed,
        )
    });
    settle(&mut rt, "color grading promoted", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        ["bitmvk.tone", "bitmvk.vignette", "bitmvk.color_grading"],
        "pending tools go on top"
    );
}

#[test]
fn stack_drag_reordering_validates_rules_and_renders_once() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.color_grading")));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    settle(&mut rt, "three tools", idle);
    let exp_id = rt.state.session.doc.rec().unwrap().stack()[0].id();
    let cg_id = rt.state.session.doc.rec().unwrap().stack()[1].id();
    let vig_id = rt.state.session.doc.rec().unwrap().stack()[2].id();
    rt.update(|s, _| {
        set_param(
            s,
            exp_id,
            param_path!("tone.exposure"),
            1.2,
            Progress::Completed,
        )
    });
    settle(&mut rt, "exposure edited", idle);

    toggle_stack(&mut rt);
    rt.frame(0.0);
    let (_, y_vig) = rt
        .find(&crate::stack_panel::keys::entry(vig_id))
        .expect("vig");
    let (_, y_cg) = rt
        .find(&crate::stack_panel::keys::entry(cg_id))
        .expect("cg");
    let (_, y_exp) = rt
        .find(&crate::stack_panel::keys::entry(exp_id))
        .expect("exp");
    assert!(y_vig < y_cg && y_cg < y_exp, "{y_vig} < {y_cg} < {y_exp}");

    assert!(
        rt.find(&format!("stack-reset-{}", exp_id.number()))
            .is_none(),
        "stack rows no longer have reset buttons"
    );
    tap(&mut rt, &crate::stack_panel::keys::stack_edit(exp_id));
    assert_ne!(rt.state.panel(), EditorPanel::Stack);
    assert_eq!(rt.state.open_committed_tool(), Some(exp_id));
    assert_eq!(instances(&rt.state).len(), 3);
    toggle_stack(&mut rt);
    rt.frame(0.0);
    settle(&mut rt, "stack reopened", idle);

    let gen_before = rt.state.preview_asks.current().0;
    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(exp_id))
        .expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before,
        "dragging in the stack does not render mid-drag"
    );
    rt.pointer_up(hx, hy - STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert_eq!(
        rt.state.preview_asks.current().0,
        gen_before + 1,
        "dropping triggers exactly one Final render"
    );
    settle(&mut rt, "reordered render", idle);
    let order: Vec<String> = instances(&rt.state).into_iter().map(|(t, _)| t).collect();
    assert_eq!(
        order,
        ["bitmvk.color_grading", "bitmvk.vignette", "bitmvk.tone"]
    );

    let mosaic_id = {
        let eng = rt.state.engine.cloned().unwrap();
        let def = eng
            .registry()
            .tool(&ToolId::new(crate::raw_panel::VIGNETTE_CORRECTION))
            .unwrap()
            .clone();
        let rec = rt.state.session.doc.record_behind_the_apps_back();
        rec.edit(eng.registry(), |rec| {
            let inst = rec.instance(&def);
            let id = inst.id();
            rec.push(Place::Stack, StackEntry::Tool(inst));
            id
        })
    };
    let before_stack = rt.state.session.doc.rec().unwrap().stack().to_vec();
    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, mosaic_id, 0));
    assert!(!moved, "invalid input-kind move must be refused");
    assert_eq!(rt.state.session.doc.rec().unwrap().stack(), before_stack);
    assert!(
        toast_text(&rt.state).starts_with("Cannot move:"),
        "toast explains refusal: {:?}",
        rt.state.toasts.shown()
    );
}

#[test]
fn raw_block_entries_cannot_be_reordered_or_undercut() {
    use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.get().is_some());
    let eng = rt.state.engine.cloned().unwrap();
    let (source, rec) = eng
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
                noise: prism_core::NoiseModel::of_a_typical_sensor_at_base_iso(),
            }),
        ))
        .unwrap();
    let raw_demosaic_id = rec.raw().unwrap().demosaic.id();
    rt.update(|s, _| {
        s.land_an_open(Opened {
            source,
            rec,
            name: "raw.dng".into(),
            session_id: s.session.id(),
            use_binned_stage: false,
            key: SourceId("test-key".into()),
            source_exif: None,
            contexts_not_followed: Vec::new(),
        })
    });
    settle(&mut rt, "raw preview", |s| s.has_preview && idle(s));
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "exposure", idle);
    let exp_id = rt.state.open_committed_tool().unwrap();

    let mut moved = true;
    rt.update(|s, _| moved = reorder_entry(s, Place::Stack, raw_demosaic_id, 0));
    assert!(!moved, "RAW demosaic cannot move");
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "short refusal toast mentions RAW: {:?}",
        rt.state.toasts.shown()
    );

    toggle_stack(&mut rt);
    rt.frame(0.0);
    assert!(
        rt.find(crate::stack_panel::keys::ENTRY_RAW).is_some(),
        "RAW block shown at bottom"
    );
    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(exp_id))
        .expect("exp handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(hx, hy + STACK_ROW_PITCH * 2.0);
    rt.frame(1.0 / 60.0);
    assert!(
        toast_text(&rt.state).contains("RAW"),
        "dropping below RAW shows refusal toast: {:?}",
        rt.state.toasts.shown()
    );
}

#[test]
fn stack_drag_animates_siblings_and_glides_on_drop() {
    let mut rt = opened();
    rt.update(|s, _| {
        add_tool(s, &ToolId::new("bitmvk.tone"));
        add_tool(s, &ToolId::new("bitmvk.color_grading"));
        add_tool(s, &ToolId::new("bitmvk.vignette"));
    });
    settle(&mut rt, "three tools", idle);
    toggle_stack(&mut rt);
    settle(&mut rt, "stack settled", idle);

    let cg_id = rt.state.session.doc.rec().unwrap().stack()[1].id();
    let vig_id = rt.state.session.doc.rec().unwrap().stack()[2].id();
    let row_y = |rt: &Runtime<State>, id: InstanceId| -> f32 {
        rt.elements()
            .into_iter()
            .find(|e| {
                e.key.as_deref() == Some(crate::stack_panel::keys::entry(id).as_str()) && !e.exiting
            })
            .expect("stack row")
            .rect[1]
    };
    let cg_y0 = row_y(&rt, cg_id);
    let vig_y0 = row_y(&rt, vig_id);

    let (hx, hy) = rt
        .find(&crate::stack_panel::keys::drag(vig_id))
        .expect("drag handle");
    rt.pointer_down(hx, hy);
    rt.pointer_move(hx, hy + STACK_ROW_PITCH * 1.35);
    rt.frame(1.0 / 60.0);
    let cg_y_mid = row_y(&rt, cg_id);
    assert!(
        cg_y_mid < cg_y0 && cg_y_mid > vig_y0 + 1.0,
        "sibling row animates smoothly mid-drag instead of snapping: start={cg_y0}, mid={cg_y_mid}, target={vig_y0}"
    );
    for _ in 0..20 {
        rt.frame(1.0 / 60.0);
    }
    let cg_y_open = row_y(&rt, cg_id);
    assert!(
        (cg_y_open - vig_y0).abs() < 1.5,
        "sibling settles into vacated slot 0: {cg_y_open} vs {vig_y0}"
    );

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

#[test]
fn a_row_held_at_an_edge_of_the_stack_scrolls_the_list_and_goes_with_it() {
    let mut rt = opened();
    for _ in 0..10 {
        rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.vignette")));
    }
    rt.update(|s, _| add_tool(s, &ToolId::new("bitmvk.tone")));
    settle(&mut rt, "eleven tools", idle);
    toggle_stack(&mut rt);
    settle(&mut rt, "the stack", idle);
    let stack = |rt: &Runtime<State>| -> Vec<_> {
        let rec = rt.state.session.doc.rec().unwrap();
        rec.stack().iter().map(StackEntry::id).collect()
    };
    let top = *stack(&rt).last().unwrap();
    let list = element_rect(&rt, crate::chrome::keys::PANEL);
    let scroll = |rt: &Runtime<State>| rt.state.panel_scroll.get();
    assert!(scroll(&rt).max > 0.0 && scroll(&rt).offset == 0.0);

    let drag_to = |rt: &mut Runtime<State>, edge: f32| {
        let (x, y) = rt.find(&crate::stack_panel::keys::drag(top)).unwrap();
        rt.pointer_down(x, y);
        for step in 1..=8 {
            rt.pointer_move(x, y + (edge - y) * step as f32 / 8.0);
            rt.frame(1.0 / 60.0);
        }
        for _ in 0..200 {
            rt.frame(1.0 / 60.0);
        }
        let row = element_rect(rt, &crate::stack_panel::keys::drag(top));
        assert!(
            (row[1] + row[3] * 0.5 - edge).abs() < 2.0,
            "the row stays under the finger at {edge}: {row:?}"
        );
        rt.pointer_up(x, edge);
        settle(rt, "the drop", idle);
        rt.frame(1.0);
    };
    drag_to(&mut rt, list[1] + list[3] - 10.0);
    assert_eq!(scroll(&rt).offset, scroll(&rt).max, "down to the end");
    assert_eq!(stack(&rt)[0], top, "dropped at the bottom of the stack");
    drag_to(&mut rt, list[1] + 10.0);
    assert_eq!(scroll(&rt).offset, 0.0, "back up to the start");
    assert_eq!(*stack(&rt).last().unwrap(), top);
}
