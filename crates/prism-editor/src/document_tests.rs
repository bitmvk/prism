use super::*;
use crate::{Change, Progress};
use prism_core::ToolId;
use prism_core::edit::{Place, SourceId, SourceRef, StackEntry};

fn opened_with(eng: &Engine, tools: &[&str]) -> (Document, Vec<InstanceId>) {
    let mut rec = EditRecord::new(SourceRef { id: SourceId("document".into()), content_hash: 0 });
    let mut ids = Vec::new();
    rec.edit(eng.registry(), |rec| {
        for tool in tools {
            let def = eng.registry().tool(&ToolId::new(tool)).expect("a built-in tool").clone();
            let inst = rec.instance(&def);
            ids.push(inst.id());
            rec.push(Place::Stack, StackEntry::Tool(inst));
        }
    });
    let mut doc = Document::default();
    doc.open(rec);
    (doc, ids)
}

#[test]
fn a_second_and_later_gesture_step_edits_the_record_without_copying_it() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut doc, ids) = opened_with(&eng, &["builtin.tone", "builtin.geometry"]);
    let tone = ids[0];
    let step = |doc: &mut Document, exposure: f32| {
        doc.apply(&eng, Change::recorded(Progress::GestureStep), |rec| rec.find_mut(tone).unwrap().params.set("tone.exposure", exposure))
            .expect("an open photo")
    };
    step(&mut doc, 0.1);
    for exposure in [0.2, 0.3, 0.4] {
        let before: *const EditRecord = doc.rec().unwrap();
        step(&mut doc, exposure);
        assert!(std::ptr::eq(before, doc.rec().unwrap()), "the step to {exposure} edited the record in place");
    }
}
