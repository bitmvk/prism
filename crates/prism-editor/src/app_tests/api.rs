use super::*;
use crate::editor as api;
use crate::masks::tests::new_mask;

const EXPOSURE: [&str; 2] = ["tone", "exposure"];

fn exposure() -> ParamPath {
    ParamPath::parse(&EXPOSURE.join(".")).unwrap()
}

#[test]
fn history_steps_are_named_by_what_they_changed() {
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.session.doc.pending().expect("Tone opens pending").id();
    rt.update(|s, _| set_param(s, id, &exposure(), 1.0, Progress::Completed));
    settle(&mut rt, "Tone added", idle);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.5, Progress::Completed));
    settle(&mut rt, "exposure set", idle);
    rt.update(|s, _| toggle_entry(s, id));
    settle(&mut rt, "Tone hidden", idle);
    rt.update(|s, _| add_tool(s, &ToolId::new("builtin.tone")));
    let second = rt.state.selected.expect("the second Tone is open");
    settle(&mut rt, "second Tone", idle);
    let second_name = api::instance_name(&rt.state, second).unwrap();
    assert_ne!(second_name, "Tone", "numbered");
    let mask = new_mask(&mut rt);
    rt.update(|s, _| {
        masks::leave(s);
        assert!(
            move_entry(s, id, Place::Mask(mask), 0),
            "Tone moves into the mask"
        );
    });
    settle(&mut rt, "moved", idle);
    rt.update(|s, _| {
        s.apply(Change::COMPLETED, |rec| {
            let entry = rec.take(second).unwrap();
            let ms = rec.mask_stack("", Default::default()).with_entries(vec![entry]);
            rec.push(Place::Stack, StackEntry::Masked(ms));
        });
    });
    settle(&mut rt, "moved into a new mask", idle);
    let rec = rt.state.session.doc.rec().unwrap();
    let title = masks::mask_title(rec, mask);
    let new_title = match rec.stack().last() {
        Some(StackEntry::Masked(m)) => masks::mask_title(rec, m.id()),
        e => panic!("{e:?}"),
    };
    let h = api::history(&rt.state);
    assert_eq!(
        h.done,
        [
            "Add Tone".to_string(),
            "Exposure".into(),
            "Hide Tone".into(),
            format!("Add {second_name}"),
            format!("Add {title}"),
            format!("Move to {title}"),
            format!("Move to {new_title}"),
        ]
    );
    assert!(h.undone.is_empty());

    rt.update(|s, _| set_param(s, id, &exposure(), 1.7, Progress::GestureStep));
    assert_eq!(api::history(&rt.state).done.len(), 7, "the drag runs");
    rt.update(|s, _| set_param(s, id, &exposure(), 1.8, Progress::Completed));
    settle(&mut rt, "drag released", idle);
    assert_eq!(api::history(&rt.state).done.last().unwrap(), "Exposure");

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
    assert_eq!(rt.state.preview.size(), (320, 200), "320×200, sampled every 2nd pixel to stay within 256 along the long edge");
    assert_eq!(a.luma.iter().sum::<u32>(), 160 * 100, "a grid of samples");
    let again = api::photo_histogram(&rt.state).unwrap();
    assert!(Arc::ptr_eq(&a, &again), "computed once per preview");

    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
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
fn a_slider_drag_publishes_no_histogram_until_it_settles() {
    const DRAG_FRAMES: u32 = 8;
    let mut rt = opened();
    tap(&mut rt, "tool-builtin.tone");
    let id = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| set_param(s, id, &exposure(), 0.5, Progress::Completed));
    settle(&mut rt, "the tool is in", idle);
    let before = api::photo_histogram(&rt.state).expect("a settled preview has a histogram");
    let published = || crate::test_seam::count(crate::test_seam::Seen::PreviewPixelsPublished);
    let published_before = published();
    hold_a_pointer_down(&mut rt.state);
    for frame in 1..=DRAG_FRAMES {
        rt.update(|s, _| set_param(s, id, &exposure(), 0.5 + 0.1 * frame as f32, Progress::GestureStep));
        crate::app_tests::frame_and_let_jobs_land(&mut rt, 1.0 / 60.0);
        let during = api::photo_histogram(&rt.state).expect("the drag keeps the last histogram");
        assert!(Arc::ptr_eq(&during, &before), "frame {frame}: an interactive preview reuses the last histogram");
    }
    assert_eq!(published(), published_before, "no histogram is read while the slider moves");
    let_the_pointer_go(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
    settle(&mut rt, "the drag settled", idle);
    assert!(published() > published_before, "the settled preview publishes its histogram");
    assert!(!Arc::ptr_eq(&api::photo_histogram(&rt.state).unwrap(), &before));
}

#[test]
#[should_panic(expected = "never on the UI thread")]
fn a_blocking_readback_is_refused_on_the_ui_thread() {
    let rt = opened();
    let _ = rt.state.preview.to_rgba(&crate::readback::OffTheUiThread::on_this_worker());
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
    rt.update(|s, _| api::select_tool(s, &api::cropping_tool_id(s).expect("a built-in crops")));
    let id = api::open_instance(&rt.state).expect("Geometry opens");
    assert!(api::geometry_panel(&rt.state, 330.0, 3.0).is_some());
    let panel = api::tool_panel(&rt.state, id, 330.0, 3.0).expect("its panel");
    assert!(panel.header.is_some(), "a tool panel has a header");
    rt.update(|s, _| api::close_panel(s));
    assert_eq!(api::open_instance(&rt.state), None);

    rt.update(|s, _| api::select_tool(s, &ToolId::new("builtin.tone")));
    let tone = api::open_instance(&rt.state).unwrap();
    rt.update(|s, _| set_param(s, tone, &exposure(), 0.5, Progress::Completed));
    settle(&mut rt, "Tone added", idle);
    assert_eq!(
        api::instance_name(&rt.state, tone).as_deref(),
        Some("Tone")
    );
    rt.update(|s, _| api::close_panel(s));
    rt.update(|s, _| api::select_instance(s, tone));
    assert_eq!(api::open_instance(&rt.state), Some(tone));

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

    assert!(!api::expanded(&rt.state, "tone.tone"));
    rt.update(|s, _| assert!(api::toggle_expanded(s, "tone.tone")));
    assert!(api::expanded(&rt.state, "tone.tone"));
    rt.update(|s, _| api::set_expanded(s, "tone.tone", false));
    assert!(!api::expanded(&rt.state, "tone.tone"));
}

#[test]
fn each_shell_starts_its_app_in_its_own_layout() {
    for _ in 0..2 {
        let rt =
            App::new(app_spec::<DesktopTest>()).headless_runtime((1200.0, 800.0), Env::new(true, 2.0));
        assert_eq!(api::layout(&rt.state), Layout::Desktop);
        let rt = App::new(app_spec::<PhoneTest>()).headless_runtime((390.0, 844.0), Env::new(true, 3.0));
        assert_eq!(api::layout(&rt.state), Layout::Phone);
    }
}
