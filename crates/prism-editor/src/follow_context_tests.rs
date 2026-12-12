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
