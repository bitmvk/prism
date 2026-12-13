use super::*;

#[test]
fn tapping_icons_adds_selects_and_edits() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    assert!(
        rt.state.session.doc.pending().is_some(),
        "exposure opens pending"
    );
    assert!(
        instances(&rt.state).is_empty(),
        "opening a tool without editing leaves the stack empty"
    );
    tap(&mut rt, "tool-builtin.tone");
    assert!(instances(&rt.state).is_empty());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.session.doc.pending().expect("pending again").id();
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            id,
            param_path!("tone.exposure"),
            1.5,
            Progress::Completed,
        )
    });
    settle(&mut rt, "render after edit", idle);
    assert_eq!(instances(&rt.state), [("builtin.tone".to_string(), true)]);
    assert_eq!(rt.state.open_committed_tool(), Some(id));
    assert!(rt.state.session.doc.pending().is_none());
    tap(&mut rt, "tool-builtin.tone");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(
        rt.state.open_committed_tool(),
        None,
        "the active icon deselects"
    );
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.tone");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.open_committed_tool(), Some(id));
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&after) > mean(&before) + 10.0,
        "exposure brightened the preview"
    );
    tap(&mut rt, &crate::tool_panel::keys::reset(id));
    assert_eq!(
        instances(&rt.state).len(),
        1,
        "reset does not remove an already-added instance"
    );
    assert_eq!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(id)
            .unwrap()
            .params()
            .at_as::<f32>(param_path!("tone.exposure")),
        Some(0.0)
    );
    tap(&mut rt, &crate::tool_panel::keys::toggle_tool(id));
    assert!(!instances(&rt.state)[0].1);
}

#[test]
fn wheel_group_selection_is_remembered_per_tool_instance() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let first = rt
        .state
        .open_committed_tool()
        .expect("color grading selected");
    assert_eq!(
        rt.state.session.picks.wheel_pick(first, "", 3),
        0,
        "first wheel by default"
    );

    rt.frame(0.0);
    assert!(
        rt.find(&crate::widgets::keys::disc(&crate::param_key(
            first,
            param_path!("shadows")
        )))
        .is_some()
    );
    assert!(
        rt.find(&crate::widgets::keys::disc(&crate::param_key(
            first,
            param_path!("midtones")
        )))
        .is_none()
    );

    tap(&mut rt, &widgets::wheel_swatch_key(first, None, 1));
    assert_eq!(rt.state.session.picks.wheel_pick(first, "", 3), 1);
    rt.frame(0.0);
    assert!(
        rt.find(&crate::widgets::keys::disc(&crate::param_key(
            first,
            param_path!("shadows")
        )))
        .is_none(),
        "the previously shown wheel is replaced, not stacked"
    );
    assert!(
        rt.find(&crate::widgets::keys::disc(&crate::param_key(
            first,
            param_path!("midtones")
        )))
        .is_some()
    );

    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "second color grading", idle);
    let second = rt
        .state
        .open_committed_tool()
        .expect("second instance selected");
    assert_ne!(first, second);
    assert_eq!(rt.state.session.picks.wheel_pick(second, "", 3), 0);
    assert_eq!(
        rt.state.session.picks.wheel_pick(first, "", 3),
        1,
        "the first instance keeps its selection"
    );
}

fn tool_ids(s: &State, tool: &str) -> Vec<InstanceId> {
    tool_instances(s.session.doc.rec().unwrap().stack(), &ToolId::new(tool))
        .into_iter()
        .map(|(_, i)| i.id())
        .collect()
}

#[test]
fn plus_commits_a_new_instance_and_the_dropdown_switches_instances() {
    let mut rt = opened();
    let tone = ToolId::new("builtin.tone");
    let exp_path = param_path!("tone.exposure").clone();

    rt.update(|s, _| add_tool(s, &tone));
    settle(&mut rt, "tone 1 added", idle);
    let id1 = rt.state.open_committed_tool().expect("tone 1 selected");
    rt.update(|s, _| set_param(s, id1, &exp_path, 1.0, Progress::Completed));
    settle(&mut rt, "tone 1 edited", idle);
    rt.frame(0.0);
    assert!(rt.find("instance-dropdown-builtin.tone").is_some());

    tap(&mut rt, &crate::tool_panel::keys::add_instance(id1));
    settle(&mut rt, "tone 2 added", idle);
    assert!(
        rt.state.session.doc.pending().is_none(),
        "'+' does not leave a pending instance"
    );
    let ids = tool_ids(&rt.state, "builtin.tone");
    assert_eq!(ids.len(), 2, "'+' commits the new instance to the stack");
    assert_eq!(ids[0], id1);
    let id2 = ids[1];
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(id2),
        "the new instance is the one being edited"
    );
    assert_eq!(current_scalar(&rt.state, id2, &exp_path), Some(0.0));

    tap(&mut rt, "instance-dropdown-builtin.tone");
    assert!(rt.state.instance_menu);
    let y = |rt: &Runtime<State>, id: InstanceId| {
        rt.find(&crate::tool_panel::keys::instance_option(id))
            .expect("option")
            .1
    };
    assert!(
        y(&rt, id2) < y(&rt, id1),
        "list runs bottom to top like the stack"
    );
    tap(&mut rt, &crate::tool_panel::keys::instance_option(id1));
    assert!(
        !rt.state.instance_menu,
        "picking an instance closes the list"
    );
    assert_eq!(rt.state.open_committed_tool(), Some(id1));
    assert_eq!(current_scalar(&rt.state, id1, &exp_path), Some(1.0));

    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    rt.frame(0.5);
    assert!(
        rt.state.session.doc.pending().is_some(),
        "tool bar opens a pending instance"
    );
    assert!(tool_ids(&rt.state, "builtin.vignette").is_empty());
    let pending = rt.state.session.doc.pending().unwrap().id();
    tap(&mut rt, &crate::tool_panel::keys::add_instance(pending));
    settle(&mut rt, "vignette added", idle);
    assert!(rt.state.session.doc.pending().is_none());
    assert_eq!(tool_ids(&rt.state, "builtin.vignette").len(), 1);

    tap(&mut rt, "tool-builtin.tone");
    rt.frame(0.5);
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(id2),
        "toolbar opens topmost existing instance"
    );
    toggle_stack(&mut rt);
    rt.frame(0.5);
    tap(&mut rt, &crate::stack_panel::keys::stack_edit(id1));
    rt.frame(0.5);
    assert_ne!(rt.state.panel(), EditorPanel::Stack);
    assert_eq!(
        rt.state.open_committed_tool(),
        Some(id1),
        "stack Edit button opens the exact instance"
    );
}

#[test]
fn instance_dropdown_deletes_and_moves_to_the_nearest_instance() {
    let mut rt = opened();
    let tone = ToolId::new("builtin.tone");
    for _ in 0..3 {
        rt.update(|s, _| add_tool(s, &tone));
        settle(&mut rt, "tone added", idle);
    }
    let [a, b, c] = tool_ids(&rt.state, "builtin.tone")[..] else {
        panic!("three Tone instances");
    };
    rt.update(|s, _| switch_instance(s, b));
    rt.frame(0.5);

    tap(&mut rt, "instance-dropdown-builtin.tone");
    tap(&mut rt, &crate::tool_panel::keys::instance_delete(b));
    settle(&mut rt, "b deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.tone"), [a, c]);
    assert_eq!(rt.state.open_committed_tool(), Some(a));
    assert!(
        rt.state.instance_menu,
        "the list stays open while instances remain"
    );

    tap(&mut rt, &crate::tool_panel::keys::instance_delete(c));
    settle(&mut rt, "c deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.tone"), [a]);
    assert_eq!(rt.state.open_committed_tool(), Some(a));

    assert!(
        rt.find("instance-dropdown-builtin.tone").is_some(),
        "deleting the last one leaves the tool open on a fresh pending instance"
    );
    tap(&mut rt, &crate::tool_panel::keys::instance_delete(a));
    settle(&mut rt, "a deleted", idle);
    assert!(tool_ids(&rt.state, "builtin.tone").is_empty());
    let pending = rt
        .state
        .session
        .doc
        .pending()
        .expect("a fresh pending Tone");
    assert_eq!(pending.tool(), &tone);
    assert!(!rt.state.instance_menu);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(pending.id()));
    rt.frame(0.0);
    assert!(
        rt.find("instance-dropdown-builtin.tone").is_none(),
        "no stack instances left: the title is plain text again"
    );
}
