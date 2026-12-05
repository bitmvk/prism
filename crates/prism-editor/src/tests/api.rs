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
    let mask = new_mask(&mut rt);
    rt.update(|s, _| {
        masks::leave(s);
        assert!(
            move_entry(s, id, Place::Mask(mask), 0),
            "Basic moves into the mask"
        );
    });
    settle(&mut rt, "moved", idle);
    let title = masks::mask_title(rt.state.rec.as_ref().unwrap(), mask);
    let h = api::history(&rt.state);
    assert_eq!(
        h.done,
        [
            "Add Basic".to_string(),
            "Exposure".into(),
            "Hide Basic".into(),
            format!("Add {title}"),
            format!("Move to {title}"),
        ]
    );
    assert!(h.undone.is_empty());

    // Undone steps keep their names, the next redo first.
    rt.update(|s, tx| api::undo(s, tx));
    rt.update(|s, tx| api::undo(s, tx));
    settle(&mut rt, "undone", idle);
    let h = api::history(&rt.state);
    assert_eq!(h.done.len(), 3);
    assert_eq!(
        h.undone,
        [format!("Add {title}"), format!("Move to {title}")]
    );
    assert!(api::can_undo(&rt.state) && api::can_redo(&rt.state));
}

#[test]
fn the_photo_histogram_counts_the_shown_preview_once_per_preview() {
    let h = crate::editor::histogram_of(&[255, 0, 0, 255, 0, 0, 0, 255]);
    assert_eq!((h.red[255], h.red[0], h.green[0], h.blue[0]), (1, 1, 2, 2));
    assert_eq!(
        (h.luma[54], h.luma[0]),
        (1, 1),
        "Rec. 709 luma of pure red is 54"
    );

    let mut rt = opened();
    let a = api::photo_histogram(&rt.state).expect("a preview");
    let (w, h) = rt.state.preview.size();
    assert_eq!(a.luma.iter().sum::<u32>(), w * h, "every pixel counted");
    let again = api::photo_histogram(&rt.state).unwrap();
    assert!(Arc::ptr_eq(&a, &again), "computed once per preview");

    // A brighter photo moves the histogram.
    tap(&mut rt, "tool-builtin.basic");
    let id = rt.state.pending.as_ref().unwrap().id;
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Quality::Final));
    settle(&mut rt, "brighter", idle);
    let b = api::photo_histogram(&rt.state).unwrap();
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
