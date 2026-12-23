use super::*;
use crate::app_tests::{
    a_pointer_is_held, close_panel, element_rect, hold_a_pointer_down, idle, land_a_tool_reload,
    open_via, opened, photo_png2, settle, tap,
};
use crate::geometry::StagePt;
use crate::masks::tests::{
    Rt, add, add_layer_of, adjust, done, drag, layer_ids, on_photo, rotate_photo, settled,
};
use crate::{Change, Progress};
use crate::{Field, PanelView, panel_view, set_param};
use prism_core::ParamPath;
use prism_core::edit::InstanceId;
use prism_core::params::ParamValue;
use prism_core::tool::ToolId;

fn exposure() -> ParamPath {
    param_path!("tone.exposure").clone()
}

fn stack(rt: &Rt) -> Vec<StackEntry> {
    rt.state.session.doc.rec().unwrap().stack().to_vec()
}

fn undo(rt: &mut Rt) {
    tap(rt, "undo");
    settled(rt);
}

fn redo(rt: &mut Rt) {
    tap(rt, "redo");
    settled(rt);
}

fn counts(rt: &Rt) -> (usize, usize) {
    (
        rt.state.session.doc.history().len(Dir::Undo),
        rt.state.session.doc.history().len(Dir::Redo),
    )
}

fn pixels(rt: &Rt) -> Vec<u8> {
    rt.state.preview.with_rgba(|_, _, px| px.to_vec()).unwrap()
}

fn tone(rt: &mut Rt, ev: f32) -> InstanceId {
    if rt.state.session.doc.pending().is_none() && rt.state.open_committed_tool().is_none() {
        tap(rt, "tool-bitmvk.tone");
    }
    let open = rt
        .state
        .session
        .doc
        .pending()
        .map(|p| p.id())
        .or(rt.state.open_committed_tool());
    let id = open.expect("Tone is open");
    rt.update(|s, _| set_param(s, id, &exposure(), ev, Progress::Completed));
    settled(rt);
    id
}

#[test]
fn each_kind_of_edit_is_one_step_that_undoes_and_redoes() {
    let mut rt = opened();
    let mut states = vec![(stack(&rt), pixels(&rt))];
    let note = |rt: &mut Rt, states: &mut Vec<_>| {
        settled(rt);
        states.push((stack(rt), pixels(rt)));
        assert_eq!(counts(rt), (states.len() - 1, 0));
    };
    let id = tone(&mut rt, 1.0);
    note(&mut rt, &mut states);
    tap(&mut rt, &crate::tool_panel::keys::toggle_tool(id));
    note(&mut rt, &mut states);
    tap(&mut rt, &crate::tool_panel::keys::add_instance(id));
    let second = rt.state.open_committed_tool().unwrap();
    note(&mut rt, &mut states);
    rt.update(|s, _| set_param(s, second, &exposure(), -0.5, Progress::Completed));
    note(&mut rt, &mut states);
    tap(&mut rt, &crate::tool_panel::keys::reset(second));
    note(&mut rt, &mut states);
    rt.update(|s, _| {
        crate::reorder_entry(s, crate::Place::Stack, second, 0);
    });
    note(&mut rt, &mut states);
    rt.update(|s, _| crate::remove_entry(s, second));
    note(&mut rt, &mut states);
    add(&mut rt, "bitmvk.mask.brush");
    note(&mut rt, &mut states);
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.6, 0.5]));
    drag(&mut rt, a, b);
    note(&mut rt, &mut states);
    add_layer_of(&mut rt, "bitmvk.mask.linear");
    note(&mut rt, &mut states);
    adjust(&mut rt);
    tap(&mut rt, "tool-bitmvk.tone");
    let inner = rt.state.session.doc.pending().unwrap().id();
    rt.update(|s, _| set_param(s, inner, &exposure(), 1.5, Progress::Completed));
    note(&mut rt, &mut states);

    let next_unused = rt.state.session.doc.rec().cloned().unwrap().alloc_id();
    let last = states.len() - 1;
    for i in (0..last).rev() {
        undo(&mut rt);
        assert_eq!(stack(&rt), states[i].0, "undo to {i}");
        assert_eq!(pixels(&rt), states[i].1, "the preview of {i}");
        let next = rt.state.session.doc.rec().cloned().unwrap().alloc_id();
        assert!(
            next.number() >= next_unused.number(),
            "undo never hands out an id twice"
        );
        assert_eq!(counts(&rt), (i, last - i));
    }
    assert!(
        rt.state.masks.open(),
        "the mask that was selected is gone: Mask mode stays, with no mask and no panel"
    );
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    undo(&mut rt);
    assert_eq!(counts(&rt), (0, last), "nothing left");
    for (i, state) in states.iter().enumerate().skip(1) {
        redo(&mut rt);
        assert_eq!(stack(&rt), state.0, "redo to {i}");
        assert_eq!(pixels(&rt), state.1, "the preview of {i}");
    }
    redo(&mut rt);
    assert_eq!(counts(&rt), (last, 0));
}

#[test]
fn a_gesture_is_one_step_and_changing_nothing_is_none() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.5);
    assert_eq!(counts(&rt), (1, 0));
    rt.update(|s, _| {
        for x in [0.6, 0.8, 1.0] {
            set_param(s, id, &exposure(), x, Progress::GestureStep);
        }
        set_param(s, id, &exposure(), 1.1, Progress::Completed);
    });
    assert_eq!(counts(&rt), (2, 0));
    undo(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(0.5));
    rt.update(|s, _| {
        set_param(s, id, &exposure(), 3.0, Progress::GestureStep);
        set_param(s, id, &exposure(), 0.5, Progress::Completed);
    });
    settled(&mut rt);
    assert_eq!(counts(&rt), (1, 1));
    tap(&mut rt, "tool-bitmvk.vignette");
    tap(&mut rt, "tool-bitmvk.vignette");
    assert_eq!(counts(&rt), (1, 1));
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
    settled(&mut rt);
    assert_eq!(counts(&rt), (2, 0));
    rt.update(|s, _| set_param(s, id, &exposure(), 2.5, Progress::GestureStep));
    settle(&mut rt, "the settle", |s| {
        !s.session.doc.history().in_gesture() && idle(s)
    });
    assert_eq!(counts(&rt), (3, 0));
    rt.update(|s, _| set_param(s, id, &exposure(), 2.8, Progress::GestureStep));
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(2.5));
    assert_eq!(counts(&rt), (3, 1));
}

#[test]
fn undo_is_bounded_in_steps_and_stroke_memory() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.0 + 0.5);
    rt.update(|s, _| {
        for i in 0..UNDO_STEPS_PER_PHOTO + 5 {
            set_param(s, id, &exposure(), i as f32 * 0.01, Progress::Completed);
        }
    });
    assert_eq!(counts(&rt).0, UNDO_STEPS_PER_PHOTO);
    let brush = add(&mut rt, "bitmvk.mask.brush");
    rt.update(|s, _| {
        let points = vec![
            prism_core::params::StrokePoint {
                at: prism_core::geom::Pt::new(0.5, 0.5),
                pressure: 1.0,
            };
            UNDO_STROKE_BYTES_MAX / 4 / size_of::<prism_core::params::StrokePoint>()
        ];
        let stroke = prism_core::params::Stroke {
            points,
            radius: 0.1,
            hardness: 0.5,
            flow: 1.0,
            erase: false,
        };
        let eng = s.engine.cloned().expect("an engine");
        let mut session = crate::session::Session::none(&crate::jobs::AppWake::default());
        session
            .doc
            .open(s.session.doc.rec().expect("an open photo").clone());
        for i in 0..6 {
            let strokes = ParamValue::from(vec![stroke.clone()]);
            session.apply_rendering_nothing(&eng, Change::COMPLETED, |rec| {
                let params = &mut rec
                    .find_mut(brush)
                    .unwrap()
                    .params_checked_on_drop(eng.registry());
                params.set("strokes", strokes);
                params.set("feather", i as f32 * 0.1);
            });
        }
        let kept: usize = session
            .doc
            .history()
            .undo
            .iter()
            .map(|u| stroke_bytes(u.before.stack()))
            .sum();
        assert!(kept <= UNDO_STROKE_BYTES_MAX, "{kept}");
        assert!(session.doc.history().undo.len() >= 3);
    });
}

#[test]
fn an_undo_and_its_redo_render_the_record_they_restore() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.0);
    settled(&mut rt);
    let pixels = |rt: &Rt| rt.state.preview.with_rgba(|_, _, px| px.to_vec()).unwrap();
    let unedited = pixels(&rt);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.5, Progress::Completed));
    settled(&mut rt);
    let edited = pixels(&rt);
    assert_ne!(edited, unedited, "the edit drew");
    undo(&mut rt);
    assert_eq!(
        pixels(&rt),
        unedited,
        "the undo drew the record it restored"
    );
    redo(&mut rt);
    assert_eq!(pixels(&rt), edited, "the redo drew the record it restored");
}

#[test]
fn undo_during_a_live_drag_cancels_it_first() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.5);
    rt.update(|s, _| set_param(s, id, &exposure(), 0.8, Progress::Completed));
    settled(&mut rt);
    let key = crate::param_key(id, &exposure());
    let k = element_rect(&rt, &key);
    let y = k[1] + k[3] * 0.5;
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
    assert!(crate::current_scalar(&rt.state, id, &exposure()).unwrap() > 1.0);
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.9, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_up(k[0] + k[2] * 0.9, y);
    settled(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(0.5));
    assert_eq!(counts(&rt), (1, 1));
    redo(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(0.8));

    add(&mut rt, "bitmvk.mask.radial");
    let layer = add_layer_of(&mut rt, "bitmvk.mask.brush");
    let (a, b) = (on_photo(&rt, [0.3, 0.5]), on_photo(&rt, [0.6, 0.5]));
    rt.pointer_down(a.0, a.1);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(b.0, b.1);
    rt.frame(1.0 / 60.0);
    rt.frame(1.0 / 60.0);
    assert!(gesture_live(&rt.state));
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    rt.frame(1.0 / 60.0);
    rt.pointer_up(b.0, b.1);
    settled(&mut rt);
    assert!(
        rt.state.session.doc.rec().unwrap().find(layer).is_none(),
        "the layer went"
    );
    assert_eq!(layer_ids(&rt.state).len(), 1, "its mask stays");
    redo(&mut rt);
    let strokes: Vec<prism_core::shared::Shared<prism_core::params::Stroke>> = rt
        .state
        .find_instance(layer)
        .unwrap()
        .params()
        .at_as(param_path!("strokes"))
        .unwrap();
    assert!(strokes.is_empty(), "the stroke is nowhere");
}

#[test]
fn undo_keeps_a_pending_geometry_tools_guided_panel_open() {
    let mut rt = opened();
    tone(&mut rt, 1.0);
    tap(&mut rt, "tool-bitmvk.geometry");
    settled(&mut rt);
    let geometry = rt
        .state
        .session
        .doc
        .pending()
        .expect("a pending Geometry")
        .id();
    tap(&mut rt, &crate::tool_panel::keys::tab(geometry, "geometry"));
    settled(&mut rt);
    tap(&mut rt, &crate::tool_panel::keys::guides_open(geometry));
    settled(&mut rt);
    assert_eq!(
        rt.state.session.guides.open_instance(),
        Some(geometry),
        "the Guided panel opened"
    );
    undo(&mut rt);
    assert_eq!(
        rt.state.session.doc.pending().map(|p| p.id()),
        Some(geometry),
        "the pending Geometry keeps its id"
    );
    assert_eq!(
        rt.state.session.guides.open_instance(),
        Some(geometry),
        "the Guided panel stays open"
    );
    assert!(
        rt.find(crate::guided::keys::GUIDED_TITLE).is_some(),
        "the Guided panel is shown"
    );
}

#[test]
fn what_is_open_follows_what_is_there() {
    let mut rt = opened();
    let id = tone(&mut rt, 1.0);
    undo(&mut rt);
    assert!(stack(&rt).is_empty());
    let pending = rt.state.session.doc.pending().expect("still open");
    assert_eq!(pending.tool().0, "bitmvk.tone");
    assert!(pending.id().number() > id.number(), "its id was used");
    redo(&mut rt);
    assert_eq!(panel_view(&rt.state), PanelView::Tool(id));
    assert!(rt.state.session.doc.pending().is_none());

    rt.update(|s, _| {
        s.instance_menu = true;
        let now = s.clock;
        let field = value_entry::ValueField {
            id,
            path: Field::from(&exposure()),
            label: "Exposure".into(),
            range: (-5.0, 5.0),
            format: crate::value_format::ValueFormat::WHOLE_PERCENT_OF_ONE,
            whole: false,
        };
        value_entry::open(s, field, now);
        assert!(s.value_entry.is_open());
    });
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    rt.frame(1.0 / 60.0);
    assert!(!rt.state.value_entry.is_open() && !rt.state.instance_menu);
    redo(&mut rt);

    close_panel(&mut rt);
    add(&mut rt, "bitmvk.mask.radial");
    let mask = rt.state.masks.open_mask().unwrap();
    let added = add_layer_of(&mut rt, "bitmvk.mask.linear");
    assert_eq!(panel_view(&rt.state), PanelView::Layer(added));
    undo(&mut rt);
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    assert_eq!(panel_view(&rt.state), PanelView::MaskLayers(mask));
    undo(&mut rt);
    assert!(rt.state.masks.open());
    assert_eq!(rt.state.masks.open_mask(), None);
    assert_eq!(panel_view(&rt.state), PanelView::Hidden);
    redo(&mut rt);
    redo(&mut rt);
    assert_eq!(stack(&rt).len(), 2);
    assert_eq!(rt.state.masks.adjusted(), Some(mask));
    done(&mut rt);
    element_rect(&rt, "library");
}

#[test]
fn undo_refreshes_the_crop_the_zoomed_tiles_and_the_histogram() {
    let mut rt = opened();
    rotate_photo(&mut rt);
    let id = match stack(&rt).last() {
        Some(StackEntry::Tool(i)) => i.id(),
        _ => unreachable!(),
    };
    rt.update(|s, _| {
        let path = param_path!("crop.rect").clone();
        let half = prism_core::geom::Rect::from_size(0.5, 0.3);
        crate::set_param_value(s, id, &path, ParamValue::Rect(half), Progress::Completed);
    });
    settled(&mut rt);
    let frame = rt.state.session.shown.frame_px;
    undo(&mut rt);
    assert_ne!(
        rt.state.session.shown.frame_px, frame,
        "back to the whole frame"
    );
    redo(&mut rt);
    assert_eq!(rt.state.session.shown.frame_px, frame);
    for _ in 0..3 {
        undo(&mut rt);
    }
    assert!(stack(&rt).is_empty());

    let id = tone(&mut rt, 1.0);
    rt.update(|s, _| {
        let aspect = s.preview_aspect();
        {
            let mut by_hand = s.zoom();
            by_hand.zoom_at(
                3.0,
                StagePt::new(180.0, 180.0),
                aspect,
                s.session.shown.frame_px,
            );
            s.set_view(
                by_hand.transform(),
                crate::session::view::How::ComesToRestAndRenders,
            );
        }
    });
    settled(&mut rt);
    undo(&mut rt);
    assert!(rt.state.zoom().is_zoomed());
    assert!(
        rt.state
            .visible_tiles_fresh(crate::tiles::TileNamespace::Edited)
    );
    redo(&mut rt);

    rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.tone_curve")));
    let curve = rt.state.open_committed_tool().unwrap();
    settle(&mut rt, "histogram", |s| {
        s.curve_histogram_for(curve).is_some() && idle(s)
    });
    rt.update(|s, _| set_param(s, id, &exposure(), 3.0, Progress::Completed));
    let renders = crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered);
    settle(&mut rt, "newer", |s| {
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered) > renders && idle(s)
    });
    let renders = crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered);
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    settle(&mut rt, "restored", |s| {
        crate::test_seam::count(crate::test_seam::Seen::CurveHistogramRendered) > renders && idle(s)
    });
}

#[test]
fn another_photo_has_a_history_of_its_own() {
    let mut rt = opened();
    tone(&mut rt, 1.0);
    undo(&mut rt);
    tone(&mut rt, 0.7);
    undo(&mut rt);
    assert_eq!(counts(&rt), (0, 1));
    open_via(&mut rt, "other.png", photo_png2());
    settle(&mut rt, "second photo", |s| {
        s.has_preview && idle(s) && s.session.photo.name == "other.png"
    });
    assert_eq!(counts(&rt), (0, 0));
    redo(&mut rt);
    assert!(stack(&rt).is_empty());
}

#[test]
fn the_headers_fit_a_phone() {
    let mut rt = opened();
    let fits = |rt: &Rt, keys: &[&str]| {
        for key in keys {
            let r = element_rect(rt, key);
            assert!(r[2] >= 48.0 && r[3] >= 48.0, "{key} {r:?}");
            assert!(r[0] >= 0.0 && r[0] + r[2] <= 390.0, "{key} {r:?}");
        }
    };
    fits(&rt, &["library", "undo", "redo", "export", "stack"]);
    add(&mut rt, "bitmvk.mask.radial");
    fits(&rt, &["undo", "redo", "mask-overlay-toggle", "mask-done"]);
    adjust(&mut rt);
    fits(
        &rt,
        &["undo", "redo", "mask-overlay-toggle", "stack", "mask-done"],
    );
}

#[test]
fn a_control_without_a_gesture_end_steps_after_a_pause() {
    let mut rt = opened();
    let id = tone(&mut rt, 1.0);
    let before = counts(&rt).0;
    let drag = |rt: &mut Rt, x: f32| {
        rt.update(|s, _| set_param(s, id, &exposure(), x, Progress::GestureStep));
    };
    drag(&mut rt, 1.1);
    rt.frame(0.1);
    drag(&mut rt, 1.2);
    assert_eq!(counts(&rt).0, before + 1);
    rt.frame(0.1);
    rt.frame(UNENDED_GESTURE_QUIET_SECS + 0.1);
    assert!(!rt.state.session.doc.history().in_gesture());
    drag(&mut rt, 1.3);
    assert_eq!(counts(&rt).0, before + 2, "the next drag is its own step");
    settled(&mut rt);
}

#[test]
fn an_undo_a_pause_or_a_tool_reload_in_mid_drag_leaves_nothing_live() {
    type Ending = (&'static str, fn(&mut Rt));
    let endings: [Ending; 3] = [
        ("an undo", undo),
        ("a pause", |rt| {
            rt.frame(0.0);
            assert!(rt.state.session.doc.history().quiet_since.is_some());
            rt.frame(UNENDED_GESTURE_QUIET_SECS + 0.1);
        }),
        ("a tool reload", |rt| {
            land_a_tool_reload(rt, tone_one_version_newer().0)
        }),
    ];
    for (ending, end) in endings {
        let mut rt = opened();
        let id = tone(&mut rt, 0.5);
        rt.update(|s, _| set_param(s, id, &exposure(), 0.8, Progress::GestureStep));
        assert_eq!(rt.state.session.doc.live_edit(), Some(id));
        end(&mut rt);
        assert_eq!(rt.state.session.doc.live_edit(), None, "after {ending}");
        settled(&mut rt);
    }
}

fn tone_one_version_newer() -> (prism_core::engine::KeyedEngine, u32) {
    let newer = tone_def_one_version_newer();
    let version = newer.version;
    (crate::app_tests::keyed_engine_with(vec![newer]), version)
}

fn tone_def_one_version_newer() -> prism_core::ToolDef {
    let mut newer = crate::app_tests::builtin_variant("bitmvk.tone");
    newer.version += 1;
    newer.callbacks.set_migrate(prism_core::tool::Migrations {
        steps_from: (1..newer.version).collect(),
        run: Arc::new(|_, params| Ok(params)),
    });
    newer
}

fn tone_version(rt: &Rt, id: InstanceId) -> u32 {
    rt.state
        .find_instance(id)
        .expect("the tone instance")
        .tool_version()
}

#[test]
fn undo_after_a_tool_update_brings_its_instances_back_at_the_new_version() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.5);
    tone(&mut rt, 1.0);
    let (updated, version) = tone_one_version_newer();
    land_a_tool_reload(&mut rt, updated);
    assert_eq!(
        tone_version(&rt, id),
        version,
        "the reload upgrades the open record"
    );
    undo(&mut rt);
    assert_eq!(
        tone_version(&rt, id),
        version,
        "the step undone to was saved before the update"
    );
    assert!(
        rt.state
            .engine
            .get()
            .unwrap()
            .skipped(rt.state.session.doc.rec().unwrap())
            .is_empty()
    );
}

#[test]
fn a_tool_reload_renders_the_open_photo_with_the_reloaded_engine() {
    let mut rt = opened();
    tone(&mut rt, 0.5);
    let current = rt.state.engine.cloned().expect("an engine");
    let reloaded = current.with_registry(crate::app_tests::registry_with(vec![
        tone_def_one_version_newer(),
    ]));
    land_a_tool_reload(&mut rt, reloaded);
    assert!(
        rt.state.toasts.shown().is_none(),
        "the render with the reloaded engine succeeds: {:?}",
        rt.state.toasts.shown()
    );
    let asked = rt
        .state
        .preview_asks
        .asked()
        .expect("the reload asked for a render");
    assert_eq!(
        (asked.engine_epoch, asked.quality),
        (rt.state.engine.epoch(), crate::Quality::Final)
    );
}

#[test]
fn a_tool_reload_while_a_tool_is_pending_upgrades_the_pending_tool() {
    let mut rt = opened();
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone is pending")
        .id();
    let (updated, version) = tone_one_version_newer();
    land_a_tool_reload(&mut rt, updated);
    let pending = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone is still pending");
    assert_eq!((pending.id(), pending.tool_version()), (id, version));
}

#[test]
fn a_tool_reload_mid_drag_ends_the_drag_as_one_undo_step_at_the_new_version() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.5);
    let before = counts(&rt).0;
    hold_a_pointer_down(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 0.8, Progress::GestureStep));
    let (updated, version) = tone_one_version_newer();
    land_a_tool_reload(&mut rt, updated);
    assert!(!a_pointer_is_held(&rt.state), "the reload ended the drag");
    assert!(
        !rt.state.session.doc.gesture_running(),
        "a reload ends the drag"
    );
    assert_eq!(tone_version(&rt, id), version);
    assert_eq!(
        crate::current_scalar(&rt.state, id, &exposure()),
        Some(0.8),
        "the drag ends where it was"
    );
    settled(&mut rt);
    assert_eq!(counts(&rt).0, before + 1, "the drag is one step");
    undo(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(0.5));
}

fn slider_of(rt: &Rt, id: InstanceId) -> ([f32; 4], f32) {
    let k = element_rect(rt, &crate::param_key(id, &exposure()));
    (k, k[1] + k[3] * 0.5)
}

#[test]
fn pointer_cancel_mid_drag_leaves_no_step_and_does_not_merge_into_the_next_edit() {
    let mut rt = opened();
    let id = tone(&mut rt, 0.5);
    let before = counts(&rt).0;
    let (k, y) = slider_of(&rt, id);
    rt.pointer_down(k[0] + k[2] * 0.5, y);
    rt.frame(1.0 / 60.0);
    rt.pointer_move(k[0] + k[2] * 0.8, y);
    rt.frame(1.0 / 60.0);
    assert!(crate::current_scalar(&rt.state, id, &exposure()).unwrap() > 1.0);
    rt.cancel_pointer();
    rt.frame(1.0 / 60.0);
    settled(&mut rt);
    assert_eq!(crate::current_scalar(&rt.state, id, &exposure()), Some(0.5));
    assert_eq!(counts(&rt).0, before, "a cancelled drag leaves no step");
    assert!(!rt.state.session.doc.history().in_gesture());
    tone(&mut rt, 1.0);
    assert_eq!(counts(&rt).0, before + 1);
    undo(&mut rt);
    assert_eq!(
        crate::current_scalar(&rt.state, id, &exposure()),
        Some(0.5),
        "the next edit is its own step"
    );
}

#[test]
fn opening_and_closing_pending_tools_does_not_queue_a_save() {
    let mut rt = opened();
    let version = rt.state.session.doc.content_version();
    for tool in ["tool-bitmvk.tone", "tool-bitmvk.grain"] {
        tap(&mut rt, tool);
        assert!(
            rt.state.session.doc.pending().is_some(),
            "{tool} is pending"
        );
        close_panel(&mut rt);
        assert!(rt.state.session.doc.pending().is_none());
    }
    settled(&mut rt);
    assert_eq!(
        rt.state.session.doc.content_version(),
        version,
        "nothing new to save"
    );
}

#[test]
fn an_id_minted_for_a_pending_tool_is_never_reused_after_undo() {
    let mut rt = opened();
    let committed = tone(&mut rt, 1.0);
    close_panel(&mut rt);
    undo(&mut rt);
    assert!(
        rt.state
            .session
            .doc
            .rec()
            .unwrap()
            .find(committed)
            .is_none(),
        "the commit is undone"
    );
    tap(&mut rt, "tool-bitmvk.tone");
    let again = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone is pending")
        .id();
    assert_ne!(again, committed);
    close_panel(&mut rt);
    tap(&mut rt, "tool-bitmvk.tone");
    let third = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone is pending")
        .id();
    assert!(
        third != again && third != committed,
        "a pending tool dropped without a commit keeps its id spent"
    );
}

#[test]
fn undo_during_a_drag_that_committed_a_pending_tool_leaves_no_half_step() {
    let mut rt = opened();
    let before = counts(&rt);
    tap(&mut rt, "tool-bitmvk.tone");
    let id = rt
        .state
        .session
        .doc
        .pending()
        .expect("Tone is pending")
        .id();
    hold_a_pointer_down(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 0.8, Progress::GestureStep));
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.session.doc.rec().unwrap().find(id).is_some(),
        "the drag committed the tool"
    );
    rt.update(|s, tx| step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert!(
        !crate::app_tests::a_pointer_is_held(&rt.state),
        "undo ends the drag it cancels"
    );
    assert!(
        rt.state.session.doc.rec().unwrap().find(id).is_none(),
        "undo takes the tool back out"
    );
    assert!(!rt.state.session.doc.history().in_gesture());
    assert_eq!(counts(&rt), before, "no step holds half the drag");
}

#[test]
fn two_undos_then_two_redos_with_a_stand_in_show_the_restored_tool() {
    let mut rt = opened();
    rt.update(|s, _| crate::add_tool(s, &ToolId::new("bitmvk.grain")));
    settled(&mut rt);
    close_panel(&mut rt);
    let id = tone(&mut rt, 1.0);
    undo(&mut rt);
    let stand_in = rt
        .state
        .session
        .doc
        .pending()
        .expect("a stand-in opens for the undone tool")
        .id();
    undo(&mut rt);
    assert_eq!(
        rt.state.session.doc.pending().map(|p| p.id()),
        Some(stand_in),
        "the stand-in stays open"
    );
    redo(&mut rt);
    redo(&mut rt);
    assert_eq!(
        panel_view(&rt.state),
        PanelView::Tool(id),
        "the restored tool replaces its stand-in"
    );
    assert!(rt.state.session.doc.pending().is_none());
}

#[test]
fn closing_the_tool_mid_drag_then_tapping_makes_two_steps() {
    let mut rt = opened();
    let id = tone(&mut rt, 1.0);
    let before = counts(&rt).0;
    crate::app_tests::hold_a_pointer_down(&mut rt.state);
    rt.update(|s, _| set_param(s, id, &exposure(), 1.5, Progress::GestureStep));
    close_panel(&mut rt);
    assert!(
        !rt.state.session.doc.history().in_gesture(),
        "closing the tool ends its drag"
    );
    rt.update(|s, _| set_param(s, id, &exposure(), 2.0, Progress::Completed));
    settled(&mut rt);
    assert_eq!(counts(&rt).0, before + 2);
}
