//! The editor API for shells (`crate::editor`): panels, reading, actions, history step names,
//! the photo histogram and expanded sections.

use super::*;
use crate::editor as api;
use crate::masks::tests::new_mask;

const EXPOSURE: [&str; 2] = ["tone", "exposure"];

fn exposure() -> Vec<Seg> {
    EXPOSURE.iter().map(|k| Seg::Key((*k).into())).collect()
}

#[test]
fn history_steps_are_named_by_what_they_changed() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().expect("Basic opens pending").id;
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Quality::Final));
    settle(&mut rt, "Basic added", idle);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.5, Quality::Final));
    settle(&mut rt, "exposure set", idle);
    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "Basic hidden", idle);
    // A second Basic is named as the editor names it.
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.basic")));
    let second = rt.state.selected.expect("the second Basic is open");
    settle(&mut rt, "second Basic", idle);
    let second_name = api::instance_name(&rt.state, second).unwrap();
    assert_ne!(second_name, "Basic", "numbered");
    let mask = new_mask(&mut rt);
    rt.update(|s, _| {
        masks::leave(s);
        assert!(
            move_entry(s, id, Place::Mask(mask), 0),
            "Basic moves into the mask"
        );
    });
    settle(&mut rt, "moved", idle);
    // Moving into a new mask in one step is a move.
    rt.update(|s, _| {
        s.edit(Quality::Final, |rec| {
            let i = rec.stack.iter().position(|e| e.id() == second).unwrap();
            let entry = rec.stack.remove(i);
            let id = rec.alloc_id();
            rec.stack.push(StackEntry::Masked(MaskStack {
                id,
                name: None,
                enabled: true,
                mask: Default::default(),
                opacity: 1.0,
                entries: vec![entry],
            }));
        })
    });
    settle(&mut rt, "moved into a new mask", idle);
    let rec = rt.state.rec.as_ref().unwrap();
    let title = masks::mask_title(rec, mask);
    let new_title = match rec.stack.last() {
        Some(StackEntry::Masked(m)) => masks::mask_title(rec, m.id),
        e => panic!("{e:?}"),
    };
    let h = api::history(&rt.state);
    assert_eq!(
        h.done,
        [
            "Add Basic".to_string(),
            "Exposure".into(),
            "Hide Basic".into(),
            format!("Add {second_name}"),
            format!("Add {title}"),
            format!("Move to {title}"),
            format!("Move to {new_title}"),
        ]
    );
    assert!(h.undone.is_empty());

    // A gesture still running isn't a step yet.
    rt.update(|s, _| set_param(s, id, &exposure(), 1.7, Quality::Interactive));
    assert_eq!(api::history(&rt.state).done.len(), 7, "the drag runs");
    rt.update(|s, _| set_param(s, id, &exposure(), 1.8, Quality::Final));
    settle(&mut rt, "drag released", idle);
    assert_eq!(api::history(&rt.state).done.last().unwrap(), "Exposure");

    // Undone steps keep their names, the next redo first.
    rt.update(api::undo);
    rt.update(api::undo);
    settle(&mut rt, "undone", idle);
    let h = api::history(&rt.state);
    assert_eq!(h.done.len(), 6);
    assert_eq!(
        h.undone,
        [format!("Move to {new_title}"), "Exposure".into()]
    );
    assert!(api::can_undo(&rt.state) && api::can_redo(&rt.state));
    rt.update(api::redo);
    settle(&mut rt, "redone", idle);
    assert_eq!(api::history(&rt.state).undone, ["Exposure"]);
}

#[test]
fn unapplied_guides_are_the_newest_step() {
    let mut rt = opened();
    let id = open_geometry_tab(&mut rt);
    open_guided_panel(&mut rt, id);
    let before = api::history(&rt.state).done;
    sketch_guide_from(&mut rt, id, 0.2, 0.32);
    settle(&mut rt, "sketched", idle);
    let done = api::history(&rt.state).done;
    assert_eq!(done[..before.len()], before[..]);
    assert_eq!(done[before.len()..], ["Guides"]);
    // Undo drops them, and the list with them.
    rt.update(api::undo);
    settle(&mut rt, "dropped", idle);
    assert_eq!(api::history(&rt.state).done, before);
}

#[test]
fn the_photo_histogram_counts_the_shown_preview_once_per_preview() {
    let h = crate::editor::histogram_of(2, 1, &[255, 0, 0, 255, 0, 0, 0, 255]);
    assert_eq!((h.red[255], h.red[0], h.green[0], h.blue[0]), (1, 1, 2, 2));
    assert_eq!(
        (h.luma[54], h.luma[0]),
        (1, 1),
        "Rec. 709 luma of pure red is 54"
    );

    let mut rt = opened();
    let a = api::photo_histogram(&rt.state).expect("a preview");
    // 320×200, sampled every 2nd pixel to stay within 256 along the long edge.
    assert_eq!(rt.state.preview.size(), (320, 200));
    assert_eq!(a.luma.iter().sum::<u32>(), 160 * 100, "a grid of samples");
    let again = api::photo_histogram(&rt.state).unwrap();
    assert!(Arc::ptr_eq(&a, &again), "computed once per preview");

    // A brighter photo moves the histogram.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Quality::Final));
    settle(&mut rt, "brighter", idle);
    let b = api::photo_histogram(&rt.state).unwrap();
    assert!(!Arc::ptr_eq(&a, &b), "a new preview, a new histogram");
    let mean = |h: &api::Histogram| {
        h.luma
            .iter()
            .enumerate()
            .map(|(i, n)| i as f64 * *n as f64)
            .sum::<f64>()
            / h.luma.iter().sum::<u32>() as f64
    };
    assert!(mean(&b) > mean(&a) + 10.0, "{} vs {}", mean(&b), mean(&a));
}

#[test]
fn shells_build_panels_and_act_through_the_editor_api() {
    let mut rt = runtime();
    rt.frame(0.0);
    settle(&mut rt, "engine", |s| s.engine.is_some());
    assert!(api::record(&rt.state).is_none());
    assert!(api::stack_panel(&rt.state).is_none(), "no photo, no panels");
    rt.update(|s, _| api::open_photo(s, FileHandle::from_bytes("a.png", photo_png())));
    settle(&mut rt, "opened", |s| s.has_preview && idle(s));
    assert!(api::record(&rt.state).is_some());

    assert!(api::stack_panel(&rt.state).is_some());
    assert!(
        api::raw_panel(&rt.state).is_none(),
        "a PNG has no RAW panel"
    );
    assert!(api::geometry_panel(&rt.state, 330.0, 3.0).is_none());
    rt.update(|s, _| api::select_tool(s, &ToolId::new(api::GEOMETRY)));
    let id = api::open_instance(&rt.state).expect("Geometry opens");
    assert!(api::geometry_panel(&rt.state, 330.0, 3.0).is_some());
    let panel = api::tool_panel(&rt.state, id, 330.0, 3.0).expect("its panel");
    assert!(panel.header.is_some(), "a tool panel has a header");
    rt.update(|s, _| api::close_panel(s));
    assert_eq!(api::open_instance(&rt.state), None);

    rt.update(|s, _| api::select_tool(s, &ToolId::new("builtin.basic")));
    let basic = api::open_instance(&rt.state).unwrap();
    rt.update(|s, _| set_param(s, basic, &exposure(), 0.5, Quality::Final));
    settle(&mut rt, "Basic added", idle);
    assert_eq!(
        api::instance_name(&rt.state, basic).as_deref(),
        Some("Basic")
    );
    rt.update(|s, _| api::close_panel(s));
    rt.update(|s, _| api::select_instance(s, basic));
    assert_eq!(api::open_instance(&rt.state), Some(basic));

    rt.update(|s, _| api::enter_masks(s, None));
    assert!(api::in_mask_mode(&rt.state));
    assert_eq!(api::selected_mask(&rt.state), None);
    rt.update(|s, _| assert!(api::leave_masks(s)));
    assert!(!api::in_mask_mode(&rt.state));

    rt.update(|s, _| api::open_export_panel(s));
    assert!(api::export_panel(&rt.state, [0.0, 0.0]).is_some());
    rt.update(|s, _| {
        crate::export_ui::close(s);
        api::export(s);
    });
    settle(&mut rt, "exported", |s| !s.export_running() && idle(s));
    assert_eq!(exported_files(&rt).len(), 1, "{:?}", toast_text(&rt.state));

    assert!(!api::expanded(&rt.state, "basic.tone"));
    rt.update(|s, _| assert!(api::toggle_expanded(s, "basic.tone")));
    assert!(api::expanded(&rt.state, "basic.tone"));
    rt.update(|s, _| api::set_expanded(s, "basic.tone", false));
    assert!(!api::expanded(&rt.state, "basic.tone"));
}

#[test]
fn each_shell_starts_its_app_in_its_own_layout() {
    // Alternating, in one process: nothing global carries one shell into the next app.
    for _ in 0..2 {
        let rt =
            App::new(app::<DesktopTest>()).headless_runtime((1200.0, 800.0), Env::new(true, 2.0));
        assert_eq!(api::layout(&rt.state), Layout::Desktop);
        let rt = App::new(app::<PhoneTest>()).headless_runtime((390.0, 844.0), Env::new(true, 3.0));
        assert_eq!(api::layout(&rt.state), Layout::Phone);
    }
}
