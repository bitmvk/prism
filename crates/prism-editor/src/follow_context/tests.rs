use super::*;
use crate::State;
use crate::app_tests::{opened_with, push_tools, record_of_tools};
use prism_core::edit::{Instance, Place, SourceId, SourceRef};
use prism_core::geom::{Pt, Rect};
use rune::Runtime;

fn edited(eng: &Engine, rec: &EditRecord, f: impl FnOnce(&mut RecordEdit<'_>)) -> EditRecord {
    let mut after = rec.clone();
    after.edit(eng.registry(), f);
    after
}

#[test]
fn a_change_after_a_following_tool_does_not_reach_its_context() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (rec, [geometry, tone]) = record_of_tools(&eng, ["bitmvk.geometry", "bitmvk.tone"]);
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
    let (rec, [tone, geometry]) = record_of_tools(&eng, ["bitmvk.tone", "bitmvk.geometry"]);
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
    let (rec, [upstream, following]) =
        record_of_tools(&eng, ["bitmvk.geometry", "bitmvk.geometry"]);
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
    let (mut rec, [geometry]) = record_of_tools(&eng, ["bitmvk.geometry"]);
    let brush = eng
        .registry()
        .tool(&ToolId::new("bitmvk.mask.brush"))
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

const FOLLOWS: &str = "t.follows";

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
    let mut def = crate::app_tests::test_tool(FOLLOWS, vec![constrain]);
    def.callbacks.set_on_ctx_change(Arc::new(|_, _, ctx: &Ctx| {
        let small = ctx.frame.width() < ctx.source_size.w as f32 / 2.0;
        Ok(match small {
            true => ParamWrites::new().with(prism_core::ParamPath::key("constrain"), 0.0f32),
            false => ParamWrites::new(),
        })
    }));
    def
}

fn opened_with_a_follower_that_gives_up_on_a_small_frame() -> Runtime<State> {
    opened_with(
        (390.0, 844.0),
        vec![follower_that_gives_up_on_a_small_frame()],
    )
}

fn push_geometry_and_the_follower(rt: &mut Runtime<State>) -> [InstanceId; 2] {
    let eng = rt.state.engine.cloned().unwrap();
    rt.state
        .apply(crate::Change::COMPLETED, |rec| {
            push_tools(&eng, rec, ["bitmvk.geometry", FOLLOWS])
        })
        .expect("an open photo")
}

fn crop_to(eng: &Engine, geometry: &mut Instance, side: f32) {
    let def = eng.registry().tool(geometry.tool()).unwrap();
    let corner = Rect::new(Pt::new(0.0, 0.0), Pt::new(side, side));
    def.params
        .write_computed_value(
            &mut geometry.params_checked_on_drop(eng.registry()),
            prism_core::param_path!("crop.rect"),
            prism_core::params::ParamValue::Rect(corner),
        )
        .unwrap()
}

fn constrain_of(rec: &EditRecord, follower: InstanceId) -> Option<f32> {
    rec.find(follower)
        .unwrap()
        .params()
        .at_as(prism_core::param_path!("constrain"))
}

#[test]
fn a_drag_through_a_frame_the_follower_gives_up_on_leaves_it_as_it_started() {
    let mut rt = opened_with_a_follower_that_gives_up_on_a_small_frame();
    let eng = rt.state.engine.cloned().unwrap();
    let [geometry, follower] = push_geometry_and_the_follower(&mut rt);
    let constrain =
        |rt: &Runtime<State>| constrain_of(rt.state.session.doc.rec().unwrap(), follower);
    assert_eq!(constrain(&rt), Some(1.0));
    let crop = |rt: &mut Runtime<State>, to: f32, progress| {
        rt.state.apply(crate::Change::recorded(progress), |rec| {
            crop_to(&eng, rec.find_mut(geometry).unwrap(), to)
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
    let mut rt = opened_with_a_follower_that_gives_up_on_a_small_frame();
    let eng = rt.state.engine.cloned().unwrap();
    let [geometry, follower] = push_geometry_and_the_follower(&mut rt);
    let constrain =
        |rt: &Runtime<State>| constrain_of(rt.state.session.doc.rec().unwrap(), follower);
    let crop = |rt: &mut Runtime<State>, to: f32| {
        rt.state.apply(
            crate::Change::recorded(crate::Progress::GestureStep),
            |rec| crop_to(&eng, rec.find_mut(geometry).unwrap(), to),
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
    let (mut rec, _) = record_of_tools(&eng, ["bitmvk.geometry"]);
    let not_followed = rec.edit(eng.registry(), |rec| {
        follow_a_changed_context(&eng, Caller::Gesture, rec, &ContextsSeen::Unknown)
    });
    assert_eq!(
        not_followed.len(),
        1,
        "a source the engine never opened has no context"
    );
    assert_eq!(not_followed[0].tool, ToolId::new("bitmvk.geometry"));
    assert!(matches!(
        not_followed[0].why,
        WhyNotFollowed::ContextNotWorkedOut { .. }
    ));
}

#[test]
fn a_context_unknown_when_seen_is_followed_once_it_is_known() {
    let rt = opened_with_a_follower_that_gives_up_on_a_small_frame();
    let eng = rt.state.engine.cloned().unwrap();
    let mut small = rt.state.session.doc.rec().unwrap().clone();
    let follower = small.edit(eng.registry(), |rec| {
        let [geometry, follower] = push_tools(&eng, rec, ["bitmvk.geometry", FOLLOWS]);
        crop_to(&eng, rec.find_mut(geometry).unwrap(), 0.3);
        follower
    });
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
        constrain_of(&rec, follower)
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
