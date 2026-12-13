use super::*;
use crate::{Change, Progress};
use prism_core::ToolId;
use prism_core::edit::{Place, SourceId, SourceRef, StackEntry};
use prism_core::tool::Caller;

fn opened_with(eng: &Engine, tools: &[&str]) -> (Document, Vec<InstanceId>) {
    let mut rec = EditRecord::new(SourceRef {
        id: SourceId("document".into()),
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
    let mut doc = Document::default();
    doc.open(rec);
    (doc, ids)
}

#[test]
fn a_second_and_later_gesture_step_edits_the_record_without_copying_it() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut doc, ids) = opened_with(&eng, &["builtin.tone", "builtin.geometry"]);
    let tone = ids[0];
    let step = |doc: &mut Document, opacity: f32| {
        with_no_pending_tool_to_follow(doc.apply(
            &eng,
            Change::recorded(Progress::GestureStep),
            |rec| rec.find_mut(tone).unwrap().set_opacity(opacity),
        ))
        .expect("an open photo");
    };
    step(&mut doc, 0.1);
    for opacity in [0.2, 0.3, 0.4] {
        let before: *const EditRecord = doc.rec().unwrap();
        step(&mut doc, opacity);
        assert!(
            std::ptr::eq(before, doc.rec().unwrap()),
            "the step to {opacity} edited the record in place"
        );
    }
}

struct NoModels;

impl prism_tools::ai_mask::MaskRunner for NoModels {
    fn input_size(
        &self,
        _: &prism_core::host::ModelId,
        _: prism_tools::ai_mask::Quality,
    ) -> Option<u32> {
        None
    }

    fn run(
        &self,
        model: &prism_core::host::ModelId,
        _: prism_tools::ai_mask::Quality,
        _: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::MlMask, String> {
        Err(format!("no model {model}"))
    }
}

const FOLLOWS_THE_HOST: &str = "t.follows_the_host";

fn follower_of_the_host() -> prism_core::tool::ToolDef {
    use prism_core::params::{ParamKind, ParamSpec, ParamUnit, ParamWrites};
    let seen = ParamSpec {
        key: "seen".into(),
        label: "Seen".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1e9,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let mut def = crate::app_tests::test_tool(FOLLOWS_THE_HOST, vec![seen]);
    def.callbacks
        .set_on_ctx_change(Arc::new(|_, _, ctx: &prism_core::tool::Ctx| {
            Ok(ParamWrites::new().with(
                prism_core::ParamPath::key("seen"),
                ctx.host.generation() as f32,
            ))
        }));
    def.check_hooks().unwrap();
    def
}

fn an_engine_whose_host_data_this_test_changes(
    rt: &rune::Runtime<crate::State>,
) -> prism_core::engine::KeyedEngine {
    let slot = rt.state.engine.get().unwrap();
    slot.with_registry(slot.registry().clone())
}

#[test]
fn an_undo_follows_the_context_it_is_restored_into_and_its_redo_returns_the_record_undo_left() {
    use crate::app_tests::{idle, keyed_engine_with, open_via, opened, photo_png2, settle};
    let mut rt = opened();
    rt.state
        .engine
        .put(keyed_engine_with(vec![follower_of_the_host()]));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = an_engine_whose_host_data_this_test_changes(&rt);
    let (tone_def, follower_def) = (
        eng.registry()
            .tool(&ToolId::new("builtin.tone"))
            .unwrap()
            .clone(),
        eng.registry()
            .tool(&ToolId::new(FOLLOWS_THE_HOST))
            .unwrap()
            .clone(),
    );
    let mut ids = (None, None);
    rt.state.apply(Change::COMPLETED, |rec| {
        let (t, f) = (rec.instance(&tone_def), rec.instance(&follower_def));
        ids = (Some(t.id()), Some(f.id()));
        rec.push(Place::Stack, StackEntry::Tool(t));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let (tone, follower) = (ids.0.unwrap(), ids.1.unwrap());
    let doc = &mut rt.state.session.doc;
    let the_host_changes = |doc: &mut Document| {
        let seen = ContextsSeen::before_the_host_changes(&eng, Caller::Gesture, doc.rec().unwrap());
        let models = prism_tools::ai_mask::MaskModels::new(Arc::new(NoModels));
        eng.set_ml(Some(Arc::new(models)), &key);
        with_no_pending_tool_to_follow(doc.apply_since(&eng, Change::OUTSIDE_UNDO, &seen, |_| {}));
    };
    let seen_by_the_follower = |doc: &Document| {
        doc.rec()
            .unwrap()
            .find(follower)
            .unwrap()
            .params()
            .at_as::<f32>(prism_core::param_path!("seen"))
    };
    the_host_changes(doc);
    let followed_first = seen_by_the_follower(doc);
    with_no_pending_tool_to_follow(doc.apply(&eng, Change::COMPLETED, |rec| {
        rec.find_mut(tone).unwrap().set_opacity(0.5)
    }));
    the_host_changes(doc);
    let followed_now = seen_by_the_follower(doc);
    assert_ne!(
        followed_now, followed_first,
        "the follower followed the second host change"
    );
    let before_undo = doc.rec().unwrap().clone();
    assert!(with_no_pending_tool_to_follow(doc.take_history_steps(Dir::Undo, 1, &eng)).is_some());
    assert_eq!(
        seen_by_the_follower(doc),
        followed_now,
        "the restored record follows the host it is restored into"
    );
    assert!(with_no_pending_tool_to_follow(doc.take_history_steps(Dir::Redo, 1, &eng)).is_some());
    assert_eq!(
        doc.rec().unwrap(),
        &before_undo,
        "redo returns the record undo left"
    );
}

#[test]
fn an_undo_of_many_steps_follows_once_into_the_record_it_ends_on() {
    use crate::app_tests::{idle, keyed_engine_with, open_via, opened, photo_png2, settle};
    use std::sync::atomic::{AtomicU32, Ordering};
    const STEPS: usize = 3;
    let follows = Arc::new(AtomicU32::new(0));
    let mut def = follower_of_the_host();
    let counted = follows.clone();
    def.callbacks
        .set_on_ctx_change(Arc::new(move |_, _, ctx: &prism_core::tool::Ctx| {
            counted.fetch_add(1, Ordering::SeqCst);
            Ok(prism_core::params::ParamWrites::new().with(
                prism_core::ParamPath::key("seen"),
                ctx.host.generation() as f32,
            ))
        }));
    let mut rt = opened();
    rt.state.engine.put(keyed_engine_with(vec![def]));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    let prism_core::engine::KeyedEngine {
        engine: eng,
        host_data: key,
    } = an_engine_whose_host_data_this_test_changes(&rt);
    let (tone_def, follower_def) = (
        eng.registry()
            .tool(&ToolId::new("builtin.tone"))
            .unwrap()
            .clone(),
        eng.registry()
            .tool(&ToolId::new(FOLLOWS_THE_HOST))
            .unwrap()
            .clone(),
    );
    let mut ids = (None, None);
    rt.state.apply(Change::COMPLETED, |rec| {
        let (t, f) = (rec.instance(&tone_def), rec.instance(&follower_def));
        ids = (Some(t.id()), Some(f.id()));
        rec.push(Place::Stack, StackEntry::Tool(t));
        rec.push(Place::Stack, StackEntry::Tool(f));
    });
    let (tone, follower) = (ids.0.unwrap(), ids.1.unwrap());
    let doc = &mut rt.state.session.doc;
    for step in 0..STEPS {
        let seen = ContextsSeen::before_the_host_changes(&eng, Caller::Gesture, doc.rec().unwrap());
        eng.set_ml(
            Some(Arc::new(prism_tools::ai_mask::MaskModels::new(Arc::new(
                NoModels,
            )))),
            &key,
        );
        with_no_pending_tool_to_follow(doc.apply_since(&eng, Change::OUTSIDE_UNDO, &seen, |_| {}));
        with_no_pending_tool_to_follow(doc.apply(&eng, Change::COMPLETED, |rec| {
            rec.find_mut(tone)
                .unwrap()
                .set_opacity(0.1 * (step + 1) as f32)
        }));
    }
    let now_seen = doc
        .rec()
        .unwrap()
        .find(follower)
        .unwrap()
        .params()
        .at_as::<f32>(prism_core::param_path!("seen"));
    follows.store(0, Ordering::SeqCst);
    assert!(
        with_no_pending_tool_to_follow(doc.take_history_steps(Dir::Undo, STEPS, &eng)).is_some()
    );
    assert_eq!(
        follows.load(Ordering::SeqCst),
        1,
        "one follow for the whole jump, not one per step"
    );
    assert_eq!(
        doc.rec().unwrap().find(tone).unwrap().opacity(),
        1.0,
        "the jump lands where it started"
    );
    assert_eq!(
        doc.rec()
            .unwrap()
            .find(follower)
            .unwrap()
            .params()
            .at_as::<f32>(prism_core::param_path!("seen")),
        now_seen,
        "into the host it is restored into"
    );
    assert_eq!(
        doc.history().len(Dir::Redo),
        STEPS,
        "every step it passed can be redone"
    );
}

#[test]
fn a_reload_says_whether_the_pending_tool_lost_its_definition() {
    const GONE: &str = "t.removed_by_the_reload";
    let with_it =
        crate::app_tests::engine_with(vec![crate::app_tests::test_tool(GONE, Vec::new())]);
    let (mut doc, _) = opened_with(&with_it, &["builtin.tone"]);
    let def = with_it.registry().tool(&ToolId::new(GONE)).unwrap().clone();
    doc.mint_pending(&def, Place::Stack).expect("an open photo");
    let without_it = crate::app_tests::engine_with(Vec::new());
    assert_eq!(
        doc.follow_a_tool_reload(&without_it),
        PendingAfterChange::ItsToolIsGone
    );
    doc.drop_pending();
    let tone = with_it
        .registry()
        .tool(&ToolId::new("builtin.tone"))
        .unwrap()
        .clone();
    doc.mint_pending(&tone, Place::Stack)
        .expect("an open photo");
    assert_eq!(
        doc.follow_a_tool_reload(&without_it),
        PendingAfterChange::Kept,
        "a pending tool the reload still defines stays"
    );
    assert!(doc.pending().is_some());
}

fn with_no_pending_tool_to_follow<T>(applied: Applied<T>) -> Option<T> {
    assert_eq!(
        applied.pending,
        PendingAfterChange::Kept,
        "these tests mint no pending tool for a change to drop"
    );
    applied.out
}

#[test]
fn a_drawn_version_watch_sees_the_document_draw_anew_from_another_thread() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut doc, _) = opened_with(&eng, &["builtin.tone"]);
    let asked = doc.drawn_version();
    let watch = doc.drawn_version_watch();
    let seen_on_a_worker = |watch: DrawnVersionWatch| {
        std::thread::spawn(move || watch.moved_past(asked))
            .join()
            .unwrap()
    };
    assert!(
        !seen_on_a_worker(watch.clone()),
        "the version asked for is still the drawn one"
    );
    doc.redraw();
    assert!(
        seen_on_a_worker(watch),
        "a redraw moves the drawn version past the one asked for"
    );
}

#[test]
fn a_step_drawn_by_an_overlay_advances_the_overlay_version_and_not_the_drawn_one() {
    let eng = crate::app_tests::engine_with(Vec::new());
    let (mut doc, ids) = opened_with(&eng, &["builtin.tone"]);
    let tone = ids[0];
    let step = |doc: &mut Document, progress: Progress, opacity: f32| {
        with_no_pending_tool_to_follow(doc.apply(&eng, Change::recorded(progress), |rec| {
            rec.find_mut(tone).unwrap().set_opacity(opacity)
        }))
        .expect("an open photo");
    };
    let (drawn, overlay) = (doc.drawn_version(), doc.overlay_drawn_version());
    step(&mut doc, Progress::GestureStepDrawnByAnOverlay, 0.2);
    assert_eq!(
        doc.drawn_version(),
        drawn,
        "the overlay drew it, so nothing else redraws"
    );
    assert_ne!(
        doc.overlay_drawn_version(),
        overlay,
        "what the overlay draws moved on"
    );
    let overlay = doc.overlay_drawn_version();
    step(&mut doc, Progress::GestureStep, 0.3);
    assert_ne!(doc.drawn_version(), drawn);
    assert_eq!(
        doc.overlay_drawn_version(),
        overlay,
        "only overlay steps advance it"
    );
}
