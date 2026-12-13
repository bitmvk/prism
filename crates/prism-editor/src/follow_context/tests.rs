use super::*;
use prism_core::edit::{Place, SourceId, SourceRef};

fn record_with(eng: &Engine, tools: &[&str]) -> (EditRecord, Vec<InstanceId>) {
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("follow".into()),
        content_hash: 0,
    });
    let mut ids = Vec::new();
    rec.edit(eng.registry(), |rec| {
        for tool in tools {
            let def = eng
                .registry()
                .tool(&ToolId::new(tool))
                .expect("a built-in tool")
                .clone();
            let inst = rec.instance(&def);
            ids.push(inst.id());
            rec.push(Place::Stack, StackEntry::Tool(inst));
        }
    });
    (rec, ids)
}

fn edited(eng: &Engine, rec: &EditRecord, f: impl FnOnce(&mut RecordEdit<'_>)) -> EditRecord {
    let mut after = rec.clone();
    after.edit(eng.registry(), f);
    after
}

#[test]
fn a_change_after_a_following_tool_does_not_reach_its_context() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (rec, ids) = record_with(&eng, &["builtin.geometry", "builtin.tone"]);
    let (geometry, tone) = (ids[0], ids[1]);
    let slid = edited(&eng, &rec, |rec| {
        let inst = rec.find_mut(tone).unwrap();
        let def = eng.registry().tool(inst.tool()).unwrap();
        inst.write_param(def, prism_core::param_path!("tone.exposure"), 0.5f32)
            .unwrap()
    });
    assert!(
        !context_inputs_may_differ(&eng, &rec, &slid, geometry),
        "a slider on a tool after geometry"
    );
    let own = edited(&eng, &rec, |rec| {
        rec.find_mut(geometry).unwrap().set_enabled(true)
    });
    assert!(
        !context_inputs_may_differ(&eng, &rec, &own, geometry),
        "geometry's own instance"
    );
}

#[test]
fn a_slider_on_a_tool_before_a_following_tool_does_not_reach_its_context() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (rec, ids) = record_with(&eng, &["builtin.tone", "builtin.geometry"]);
    let (tone, geometry) = (ids[0], ids[1]);
    let slid = edited(&eng, &rec, |rec| {
        let inst = rec.find_mut(tone).unwrap();
        let def = eng.registry().tool(inst.tool()).unwrap();
        inst.write_param(def, prism_core::param_path!("tone.exposure"), 0.5f32)
            .unwrap()
    });
    assert!(
        !context_inputs_may_differ(&eng, &rec, &slid, geometry),
        "tone leaves the frame as it was"
    );
}

#[test]
fn a_change_to_a_frame_changing_tool_before_a_following_tool_may_reach_its_context() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (rec, ids) = record_with(&eng, &["builtin.geometry", "builtin.geometry"]);
    let (upstream, following) = (ids[0], ids[1]);
    let rotated = edited(&eng, &rec, |rec| {
        let inst = rec.find_mut(upstream).unwrap();
        let def = eng.registry().tool(inst.tool()).unwrap();
        inst.write_param(def, prism_core::param_path!("geometry.rotate"), 5.0f32)
            .unwrap()
    });
    assert!(context_inputs_may_differ(&eng, &rec, &rotated, following));
}

#[test]
fn a_stroke_on_a_mask_before_geometry_changes_no_context_input() {
    use prism_core::edit::{Combine, Mask, MaskLayer};
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut rec, ids) = record_with(&eng, &["builtin.geometry"]);
    let geometry = ids[0];
    let brush = eng
        .registry()
        .tool(&ToolId::new("builtin.mask.brush"))
        .expect("a built-in brush")
        .clone();
    rec.edit(eng.registry(), |rec| {
        let layer = MaskLayer {
            source: rec.instance(&brush),
            combine: Combine::Add,
            density: 1.0,
            invert: false,
        };
        let masked = rec.mask_stack(
            "brushed",
            Mask {
                layers: vec![layer],
                ..Mask::default()
            },
        );
        rec.insert(Place::Stack, 0, StackEntry::Masked(masked));
    });
    let brushed = rec.stack()[0].id();
    let stroked = edited(&eng, &rec, |rec| {
        rec.find_mask_stack_mut(brushed).unwrap().mask.layers[0].density = 0.5
    });
    assert_ne!(rec, stroked);
    assert!(
        !context_inputs_may_differ(&eng, &rec, &stroked, geometry),
        "a mask's strokes never move the frame"
    );
}

fn follower_that_gives_up_on_a_small_frame() -> prism_core::tool::ToolDef {
    use prism_core::params::{ParamKind, ParamSpec, ParamUnit, ParamWrites};
    let constrain = ParamSpec {
        key: "constrain".into(),
        label: "Constrain".into(),
        kind: ParamKind::Float {
            default: 1.0,
            min: 0.0,
            max: 1.0,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let mut def = crate::app_tests::test_tool("t.follows", vec![constrain]);
    def.callbacks.set_on_ctx_change(Arc::new(|_, _, ctx: &Ctx| {
        let small = ctx.frame.width() < ctx.source_size.w as f32 / 2.0;
        Ok(match small {
            true => ParamWrites::new().with(prism_core::ParamPath::key("constrain"), 0.0f32),
            false => ParamWrites::new(),
        })
    }));
    def.check_hooks().unwrap();
    def
}

#[test]
fn a_drag_through_a_frame_the_follower_gives_up_on_leaves_it_as_it_started() {
    use crate::app_tests::{idle, keyed_engine_with, open_via, opened, photo_png2, settle};
    use prism_core::geom::{Pt, Rect};
    let mut rt = opened();
    rt.state.engine.put(keyed_engine_with(vec![
        follower_that_gives_up_on_a_small_frame(),
    ]));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    let eng = rt.state.engine.cloned().unwrap();
    let geometry_def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let follower_def = eng
        .registry()
        .tool(&ToolId::new("t.follows"))
        .unwrap()
        .clone();
    let mut ids = (None, None);
    rt.state.apply(crate::Change::COMPLETED, |rec| {
        let (g, f) = (rec.instance(&geometry_def), rec.instance(&follower_def));
        ids = (Some(g.id()), Some(f.id()));
        rec.push(Place::Stack, StackEntry::Tool(g));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let (geometry, follower) = (ids.0.unwrap(), ids.1.unwrap());
    let constrain = |rt: &crate::masks::tests::Rt| {
        rt.state
            .find_instance(follower)
            .unwrap()
            .params()
            .at_as::<f32>(prism_core::param_path!("constrain"))
    };
    assert_eq!(constrain(&rt), Some(1.0));
    let crop = |rt: &mut crate::masks::tests::Rt, to: f32, progress| {
        let rect =
            prism_core::params::ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(to, to)));
        rt.state.apply(crate::Change::recorded(progress), |rec| {
            let params = &mut rec
                .find_mut(geometry)
                .unwrap()
                .params_checked_on_drop(eng.registry());
            geometry_def
                .params
                .write_computed_value(params, prism_core::param_path!("crop.rect"), rect)
                .unwrap()
        });
    };
    crop(&mut rt, 0.3, crate::Progress::GestureStep);
    assert_eq!(constrain(&rt), Some(0.0), "a frame it gives up on");
    crop(&mut rt, 1.0, crate::Progress::GestureStep);
    assert_eq!(
        constrain(&rt),
        Some(1.0),
        "each step follows from the gesture's first params"
    );
    crop(&mut rt, 1.0, crate::Progress::Completed);
    assert_eq!(constrain(&rt), Some(1.0));
}

#[test]
fn a_tool_the_user_edits_during_a_drag_upstream_is_not_followed_for_the_rest_of_it() {
    use crate::app_tests::{idle, keyed_engine_with, open_via, opened, photo_png2, settle};
    use prism_core::geom::{Pt, Rect};
    let mut rt = opened();
    rt.state.engine.put(keyed_engine_with(vec![
        follower_that_gives_up_on_a_small_frame(),
    ]));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    let eng = rt.state.engine.cloned().unwrap();
    let geometry_def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let follower_def = eng
        .registry()
        .tool(&ToolId::new("t.follows"))
        .unwrap()
        .clone();
    let mut ids = (None, None);
    rt.state.apply(crate::Change::COMPLETED, |rec| {
        let (g, f) = (rec.instance(&geometry_def), rec.instance(&follower_def));
        ids = (Some(g.id()), Some(f.id()));
        rec.push(Place::Stack, StackEntry::Tool(g));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let (geometry, follower) = (ids.0.unwrap(), ids.1.unwrap());
    let constrain = |rt: &crate::masks::tests::Rt| {
        rt.state
            .find_instance(follower)
            .unwrap()
            .params()
            .at_as::<f32>(prism_core::param_path!("constrain"))
    };
    let crop = |rt: &mut crate::masks::tests::Rt, to: f32| {
        let rect =
            prism_core::params::ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(to, to)));
        rt.state.apply(
            crate::Change::recorded(crate::Progress::GestureStep),
            |rec| {
                let params = &mut rec
                    .find_mut(geometry)
                    .unwrap()
                    .params_checked_on_drop(eng.registry());
                geometry_def
                    .params
                    .write_computed_value(params, prism_core::param_path!("crop.rect"), rect)
                    .unwrap()
            },
        );
    };
    crop(&mut rt, 0.3);
    assert_eq!(
        constrain(&rt),
        Some(0.0),
        "followed to a frame it gives up on"
    );
    rt.state.apply(
        crate::Change::recorded(crate::Progress::GestureStep),
        |rec| {
            rec.find_mut(follower)
                .unwrap()
                .params_checked_on_drop(eng.registry())
                .set("constrain", 0.5f32)
        },
    );
    crop(&mut rt, 0.25);
    assert_eq!(
        constrain(&rt),
        Some(0.5),
        "the user's value stays on the next step upstream"
    );
    crop(&mut rt, 1.0);
    assert_eq!(constrain(&rt), Some(0.5), "and for the rest of the gesture");
}

#[test]
fn a_following_tool_whose_context_cannot_be_worked_out_is_reported_as_not_followed() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut rec, _) = record_with(&eng, &["builtin.geometry"]);
    let not_followed = rec.edit(eng.registry(), |rec| {
        follow_a_changed_context(&eng, Caller::Gesture, rec, &ContextsSeen::Unknown)
    });
    assert_eq!(
        not_followed.len(),
        1,
        "a source the engine never opened has no context"
    );
    assert_eq!(not_followed[0].tool, ToolId::new("builtin.geometry"));
    assert!(matches!(
        not_followed[0].why,
        WhyNotFollowed::ContextNotWorkedOut { .. }
    ));
}

#[test]
fn a_context_unknown_when_seen_is_followed_once_it_is_known() {
    use crate::app_tests::{idle, keyed_engine_with, open_via, opened, photo_png2, settle};
    use prism_core::geom::{Pt, Rect};
    let mut rt = opened();
    rt.state.engine.put(keyed_engine_with(vec![
        follower_that_gives_up_on_a_small_frame(),
    ]));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    let eng = rt.state.engine.cloned().unwrap();
    let geometry_def = eng
        .registry()
        .tool(&ToolId::new("builtin.geometry"))
        .unwrap()
        .clone();
    let follower_def = eng
        .registry()
        .tool(&ToolId::new("t.follows"))
        .unwrap()
        .clone();
    let mut small = rt.state.session.doc.rec().unwrap().clone();
    let mut follower = None;
    small.edit(eng.registry(), |rec| {
        let (mut g, f) = (rec.instance(&geometry_def), rec.instance(&follower_def));
        let rect =
            prism_core::params::ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(0.3, 0.3)));
        geometry_def
            .params
            .write_computed_value(
                &mut g.params_checked_on_drop(eng.registry()),
                prism_core::param_path!("crop.rect"),
                rect,
            )
            .unwrap();
        follower = Some(f.id());
        rec.push(Place::Stack, StackEntry::Tool(g));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let follower = follower.unwrap();
    let mut unopened = small.clone();
    unopened.edit(eng.registry(), |rec| {
        rec.set_source(SourceRef {
            id: SourceId("never opened".into()),
            content_hash: 0,
        })
    });
    let unknown = ContextsAt::computed_now(&eng, Caller::Gesture, &unopened);
    assert!(
        unknown.is_unknown_for(follower),
        "a context that could not be worked out is recorded as unknown, not dropped"
    );
    let known = ContextsAt::computed_now(&eng, Caller::Gesture, &small);
    let constrain_after = |seen: ContextsAt| {
        let mut rec = small.clone();
        let not_followed = rec.edit(eng.registry(), |rec| {
            follow_a_changed_context(&eng, Caller::Gesture, rec, &ContextsSeen::Computed(seen))
        });
        assert!(not_followed.is_empty());
        rec.find(follower)
            .unwrap()
            .params()
            .at_as::<f32>(prism_core::param_path!("constrain"))
    };
    assert_eq!(
        constrain_after(known),
        Some(1.0),
        "a context seen as it is now is not followed again"
    );
    assert_eq!(
        constrain_after(unknown),
        Some(0.0),
        "a context that was unknown is followed into the known one"
    );
}
