use super::*;
use prism_core::edit::{Place, SourceId, SourceRef};

fn record_with(eng: &Engine, tools: &[&str]) -> (EditRecord, Vec<InstanceId>) {
    let mut rec = EditRecord::new(SourceRef { id: SourceId("follow".into()), content_hash: 0 });
    let mut ids = Vec::new();
    rec.edit(eng.registry(), |rec| {
        for tool in tools {
            let def = eng.registry().tool(&ToolId::new(tool)).expect("a built-in tool").clone();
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
    let slid = edited(&eng, &rec, |rec| rec.find_mut(tone).unwrap().params.set("tone.exposure", 0.5f32));
    assert!(!context_inputs_may_differ(&rec, &slid, geometry), "a slider on a tool after geometry");
    let own = edited(&eng, &rec, |rec| rec.find_mut(geometry).unwrap().enabled = true);
    assert!(!context_inputs_may_differ(&rec, &own, geometry), "geometry's own instance");
}

#[test]
fn a_change_before_a_following_tool_may_reach_its_context() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (rec, ids) = record_with(&eng, &["builtin.tone", "builtin.geometry"]);
    let (tone, geometry) = (ids[0], ids[1]);
    let slid = edited(&eng, &rec, |rec| rec.find_mut(tone).unwrap().params.set("tone.exposure", 0.5f32));
    assert!(context_inputs_may_differ(&rec, &slid, geometry));
}

fn follower_that_gives_up_on_a_small_frame() -> prism_core::tool::ToolDef {
    use prism_core::params::{ParamKind, ParamSpec, ParamUnit, ParamWrites};
    let constrain = ParamSpec {
        key: "constrain".into(),
        label: "Constrain".into(),
        kind: ParamKind::Float { default: 1.0, min: 0.0, max: 1.0, unit: ParamUnit::Plain },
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
    use crate::app_tests::{engine_with, idle, open_via, opened, photo_png2, settle};
    use prism_core::geom::{Pt, Rect};
    let mut rt = opened();
    rt.state.engine = Some(engine_with(vec![follower_that_gives_up_on_a_small_frame()]));
    let was = rt.state.open_gen.load(std::sync::atomic::Ordering::SeqCst);
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| s.open_gen.load(std::sync::atomic::Ordering::SeqCst) != was && s.doc.rec().is_some() && idle(s));
    let eng = rt.state.engine.clone().unwrap();
    let geometry_def = eng.registry().tool(&ToolId::new("builtin.geometry")).unwrap().clone();
    let follower_def = eng.registry().tool(&ToolId::new("t.follows")).unwrap().clone();
    let mut ids = (None, None);
    rt.state.apply(crate::Change::COMPLETED, |rec| {
        let (g, f) = (rec.instance(&geometry_def), rec.instance(&follower_def));
        ids = (Some(g.id()), Some(f.id()));
        rec.push(Place::Stack, StackEntry::Tool(g));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let (geometry, follower) = (ids.0.unwrap(), ids.1.unwrap());
    let constrain = |rt: &crate::masks::tests::Rt| rt.state.find_instance(follower).unwrap().params.at_as::<f32>(prism_core::param_path!("constrain"));
    assert_eq!(constrain(&rt), Some(1.0));
    let crop = |rt: &mut crate::masks::tests::Rt, to: f32, progress| {
        let rect = prism_core::params::ParamValue::Rect(Rect::new(Pt::new(0.0, 0.0), Pt::new(to, to)));
        rt.state.apply(crate::Change::recorded(progress), |rec| {
            let params = &mut rec.find_mut(geometry).unwrap().params;
            geometry_def.params.write_computed_value(params, prism_core::param_path!("crop.rect"), rect).unwrap()
        });
    };
    crop(&mut rt, 0.3, crate::Progress::GestureStep);
    assert_eq!(constrain(&rt), Some(0.0), "a frame it gives up on");
    crop(&mut rt, 1.0, crate::Progress::GestureStep);
    assert_eq!(constrain(&rt), Some(1.0), "each step follows from the gesture's first params");
    crop(&mut rt, 1.0, crate::Progress::Completed);
    assert_eq!(constrain(&rt), Some(1.0));
}
