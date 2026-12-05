//! Tool instances: adding, switching and deleting them.

use super::*;

#[test]
fn tapping_icons_adds_selects_and_edits() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.basic");
    assert!(rt.state.pending.is_some(), "exposure opens pending");
    assert!(
        instances(&rt.state).is_empty(),
        "opening a tool without editing leaves the stack empty"
    );
    // Closing without changes leaves the stack untouched.
    tap(&mut rt, "tool-builtin.basic");
    assert!(instances(&rt.state).is_empty());
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    // Re-open pending and make a real edit: now it enters the stack.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().expect("pending again").id;
    let before = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    rt.update(|s, _| {
        set_param(
            s,
            id,
            &[Seg::Key("tone".into()), Seg::Key("exposure".into())],
            1.5,
            Quality::Final,
        )
    });
    settle(&mut rt, "render after edit", idle);
    assert_eq!(instances(&rt.state), [("builtin.basic".to_string(), true)]);
    assert_eq!(rt.state.selected, Some(id));
    assert!(rt.state.pending.is_none());
    // Tapping the active icon closes its panel; tapping again re-selects it without adding twice.
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, None, "the active icon deselects");
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    tap(&mut rt, "tool-builtin.basic");
    assert_eq!(instances(&rt.state).len(), 1);
    assert_eq!(rt.state.selected, Some(id));
    let after = rt.state.preview.with_rgba(|_, _, b| b.to_vec()).unwrap();
    let mean = |v: &[u8]| v.iter().map(|&x| x as f64).sum::<f64>() / v.len() as f64;
    assert!(
        mean(&after) > mean(&before) + 10.0,
        "exposure brightened the preview"
    );
    // Reset keeps the already-added instance in the stack, and the enable toggle works.
    tap(&mut rt, &format!("reset-{}", id.0));
    assert_eq!(
        instances(&rt.state).len(),
        1,
        "reset does not remove an already-added instance"
    );
    assert_eq!(
        rt.state
            .rec
            .as_ref()
            .unwrap()
            .find(id)
            .unwrap()
            .params
            .get_at_as::<f32>("tone.exposure"),
        Some(0.0)
    );
    tap(&mut rt, &format!("toggle-tool-{}", id.0));
    assert!(!instances(&rt.state)[0].1);
}

#[test]
fn wheel_group_selection_is_remembered_per_tool_instance() {
    let mut rt = opened();
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "color grading", idle);
    let first = rt.state.selected.expect("color grading selected");
    assert_eq!(
        rt.state.wheel_pick(first, "", 3),
        0,
        "first wheel by default"
    );

    // One wheel at a time: only the selected wheel's disc is in the tree.
    rt.frame(0.0);
    assert!(rt.find(&format!("p{}-shadows-disc", first.0)).is_some());
    assert!(rt.find(&format!("p{}-midtones-disc", first.0)).is_none());

    tap(&mut rt, &widgets::wheel_swatch_key(first, &[], 1));
    assert_eq!(rt.state.wheel_pick(first, "", 3), 1);
    rt.frame(0.0);
    assert!(
        rt.find(&format!("p{}-shadows-disc", first.0)).is_none(),
        "the previously shown wheel is replaced, not stacked"
    );
    assert!(rt.find(&format!("p{}-midtones-disc", first.0)).is_some());

    // A second instance of the same tool starts on its own first wheel.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.color_grading")));
    settle(&mut rt, "second color grading", idle);
    let second = rt.state.selected.expect("second instance selected");
    assert_ne!(first, second);
    assert_eq!(rt.state.wheel_pick(second, "", 3), 0);
    assert_eq!(
        rt.state.wheel_pick(first, "", 3),
        1,
        "the first instance keeps its selection"
    );
}

/// The ids of the stack's top-level `tool` instances, bottom to top.
fn tool_ids(s: &State, tool: &str) -> Vec<InstanceId> {
    tool_instances(&s.rec.as_ref().unwrap().stack, &ToolId::new(tool))
        .into_iter()
        .map(|(_, i)| i.id)
        .collect()
}

#[test]
fn plus_commits_a_new_instance_and_the_dropdown_switches_instances() {
    let mut rt = opened();
    let basic = ToolId::new("builtin.basic");
    let exp_path = [Seg::Key("tone".into()), Seg::Key("exposure".into())];

    // Add Basic #1 and edit it. Even a single instance shows the dropdown (for Delete).
    rt.update(|s, _| add_tool(s, &basic));
    settle(&mut rt, "basic 1 added", idle);
    let id1 = rt.state.selected.expect("basic 1 selected");
    rt.update(|s, _| set_param(s, id1, &exp_path, 1.0, Quality::Final));
    settle(&mut rt, "basic 1 edited", idle);
    rt.frame(0.0);
    assert!(rt.find("instance-dropdown-builtin.basic").is_some());

    // '+' commits a default Basic #2 right away (above #1, per `insert_index`) and opens it.
    tap(&mut rt, &format!("add-instance-{}", id1.0));
    settle(&mut rt, "basic 2 added", idle);
    assert!(
        rt.state.pending.is_none(),
        "'+' does not leave a pending instance"
    );
    let ids = tool_ids(&rt.state, "builtin.basic");
    assert_eq!(ids.len(), 2, "'+' commits the new instance to the stack");
    assert_eq!(ids[0], id1);
    let id2 = ids[1];
    assert_eq!(
        rt.state.selected,
        Some(id2),
        "the new instance is the one being edited"
    );
    assert_eq!(current_scalar(&rt.state, id2, &exp_path), Some(0.0));

    // The dropdown lists both, top of the stack first, and switches on tap.
    tap(&mut rt, "instance-dropdown-builtin.basic");
    assert!(rt.state.instance_menu);
    let y = |rt: &Runtime<State>, id: InstanceId| {
        rt.find(&format!("instance-option-{}", id.0))
            .expect("option")
            .1
    };
    assert!(
        y(&rt, id2) < y(&rt, id1),
        "list runs bottom to top like the stack"
    );
    tap(&mut rt, &format!("instance-option-{}", id1.0));
    assert!(
        !rt.state.instance_menu,
        "picking an instance closes the list"
    );
    assert_eq!(rt.state.selected, Some(id1));
    assert_eq!(current_scalar(&rt.state, id1, &exp_path), Some(1.0));

    // Opening a tool from the tool bar keeps the pending-until-first-change behaviour.
    rt.update(|s, _| tap_tool(s, &ToolId::new("builtin.vignette")));
    rt.frame(0.5);
    assert!(
        rt.state.pending.is_some(),
        "tool bar opens a pending instance"
    );
    assert!(tool_ids(&rt.state, "builtin.vignette").is_empty());
    // '+' on that pending tool commits a fresh instance instead.
    let pending = rt.state.pending.as_ref().unwrap().id;
    tap(&mut rt, &format!("add-instance-{}", pending.0));
    settle(&mut rt, "vignette added", idle);
    assert!(rt.state.pending.is_none());
    assert_eq!(tool_ids(&rt.state, "builtin.vignette").len(), 1);

    // Toolbar tap opens the topmost existing Basic; the stack's Edit opens the exact one.
    tap(&mut rt, "tool-builtin.basic");
    rt.frame(0.5);
    assert_eq!(
        rt.state.selected,
        Some(id2),
        "toolbar opens topmost existing instance"
    );
    toggle_stack(&mut rt);
    rt.frame(0.5);
    tap(&mut rt, &format!("stack-edit-{}", id1.0));
    rt.frame(0.5);
    assert!(!rt.state.show_stack);
    assert_eq!(
        rt.state.selected,
        Some(id1),
        "stack Edit button opens the exact instance"
    );
}

#[test]
fn instance_dropdown_deletes_and_moves_to_the_nearest_instance() {
    let mut rt = opened();
    let basic = ToolId::new("builtin.basic");
    for _ in 0..3 {
        rt.update(|s, _| add_tool(s, &basic));
        settle(&mut rt, "basic added", idle);
    }
    let [a, b, c] = tool_ids(&rt.state, "builtin.basic")[..] else {
        panic!("three Basic instances");
    };
    rt.update(|s, _| switch_instance(s, b));
    rt.frame(0.5);

    // Deleting the open middle instance moves to the nearest one (a tie: the one below).
    tap(&mut rt, "instance-dropdown-builtin.basic");
    tap(&mut rt, &format!("instance-delete-{}", b.0));
    settle(&mut rt, "b deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.basic"), [a, c]);
    assert_eq!(rt.state.selected, Some(a));
    assert!(
        rt.state.instance_menu,
        "the list stays open while instances remain"
    );

    // Deleting another instance keeps the open one.
    tap(&mut rt, &format!("instance-delete-{}", c.0));
    settle(&mut rt, "c deleted", idle);
    assert_eq!(tool_ids(&rt.state, "builtin.basic"), [a]);
    assert_eq!(rt.state.selected, Some(a));

    // Deleting the last one leaves the tool open on a fresh pending instance.
    assert!(rt.find("instance-dropdown-builtin.basic").is_some());
    tap(&mut rt, &format!("instance-delete-{}", a.0));
    settle(&mut rt, "a deleted", idle);
    assert!(tool_ids(&rt.state, "builtin.basic").is_empty());
    let pending = rt.state.pending.as_ref().expect("a fresh pending Basic");
    assert_eq!(pending.tool, basic);
    assert!(!rt.state.instance_menu);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(pending.id));
    rt.frame(0.0);
    assert!(
        rt.find("instance-dropdown-builtin.basic").is_none(),
        "no stack instances left: the title is plain text again"
    );
}
