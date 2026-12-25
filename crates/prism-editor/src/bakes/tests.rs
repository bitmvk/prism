use super::*;
use crate::app_tests::{
    idle, idle_but, keyed_engine_with, open_via, opened, photo_png2, settle, tap, test_tool,
};
use crate::history::Dir;
use crate::masks::tests::{Rt, settled};
use crate::{Change, InFlight, Progress};
use prism_core::ToolId;
use prism_core::edit::StackEntry;
use prism_core::params::{ParamKind, ParamSpec, ParamUnit};
use prism_core::tool::{BakeCtx, BlobData, Recorded};
use prism_tools::ai_mask::{MaskModels, MaskRunner, MlMask, Quality as ModelQuality};
use std::sync::Mutex;

#[derive(Default)]
struct Fixture {
    started_amounts: Mutex<Vec<f32>>,
    finished_amounts: Mutex<Vec<f32>>,
    hold: AtomicBool,
}

impl Fixture {
    fn finished_amounts(&self) -> Vec<f32> {
        self.finished_amounts.lock().unwrap().clone()
    }
}

const AMOUNT_THAT_FAILS_THE_BAKE: f32 = 0.9;
const AMOUNT_THAT_PANICS_WHEN_CANCELLED: f32 = 0.8;
const AMOUNT_THAT_BAKES_A_KEY_THE_TOOL_LACKS: f32 = 0.7;
const KEY_THE_TOOL_LACKS: &str = "not_a_param";

fn rust_tool(id: &str, mode: Option<BakeMode>) -> (ToolDef, Arc<Fixture>) {
    let amount = ParamSpec {
        key: "amount".into(),
        label: "Amount".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: ParamUnit::Plain,
        },
        hidden: false,
        gesture: true,
    };
    let mask = ParamSpec {
        key: "mask".into(),
        label: "Mask".into(),
        kind: ParamKind::Blob,
        hidden: true,
        gesture: false,
    };
    let gain = ParamSpec {
        key: "gain".into(),
        label: "Gain".into(),
        ..amount.clone()
    };
    let mut def = test_tool(id, vec![amount, gain, mask]);
    def.bake = mode;
    let fx = Arc::new(Fixture::default());
    let f = fx.clone();
    def.callbacks.set_bake(Arc::new(move |cx: BakeCtx| {
        let f = f.clone();
        Box::pin(async move {
            let reads = prism_core::tool::ParamReads::of_paths([param_path!("amount").clone()]);
            let blobs = bake_amount(&f, &cx);
            prism_core::tool::Recorded::new(blobs, reads, Default::default())
        })
    }));
    def.check_hooks().unwrap();
    (def, fx)
}

fn bake_amount(f: &Fixture, cx: &BakeCtx) -> Result<Vec<(String, Blob)>, String> {
    let a = cx.params.at_as::<f32>(param_path!("amount")).unwrap_or(0.0);
    f.started_amounts.lock().unwrap().push(a);
    while f.hold.load(Ordering::SeqCst) && !cx.cancel.load(Ordering::SeqCst) {
        std::thread::sleep(Duration::from_millis(5));
    }
    if cx.cancel.load(Ordering::SeqCst) {
        assert!(
            a != AMOUNT_THAT_PANICS_WHEN_CANCELLED,
            "a bake that panics when cancelled"
        );
        return Err("cancelled".to_string());
    }
    f.finished_amounts.lock().unwrap().push(a);
    if a >= AMOUNT_THAT_FAILS_THE_BAKE {
        return Err(format!("amount {a} is too much"));
    }
    let blob = Blob {
        width: 1,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![a]),
    };
    let key = if a == AMOUNT_THAT_BAKES_A_KEY_THE_TOOL_LACKS {
        KEY_THE_TOOL_LACKS
    } else {
        "mask"
    };
    Ok(vec![(key.to_string(), blob)])
}

const AUTO: &str = "test.bake_auto";
const MANUAL: &str = "test.bake_manual";

pub(crate) fn with_tools(defs: Vec<ToolDef>) -> Rt {
    let mut rt = opened();
    rt.state.engine.put(keyed_engine_with(defs));
    let was = rt.state.session.id();
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.session.id() != was && s.session.doc.rec().is_some() && idle(s)
    });
    settled(&mut rt);
    rt
}

pub(crate) fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng.registry().tool(&ToolId::new(tool)).unwrap().clone();
    let mut id = None;
    rt.state.apply(Change::COMPLETED, |rec| {
        let inst = rec.instance(&def);
        id = Some(inst.id());
        rec.push(prism_core::Place::Stack, StackEntry::Tool(inst));
    });
    id.unwrap()
}

fn set_amount(rt: &mut Rt, id: InstanceId, a: f32, progress: Progress) {
    let eng = rt.state.engine.cloned().unwrap();
    rt.state.apply(Change::recorded(progress), |rec| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("amount", a)
    });
}

fn amount(rt: &Rt, id: InstanceId) -> f32 {
    rt.state
        .find_instance(id)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("amount"))
        .unwrap()
}

pub(crate) fn blob(rt: &Rt, id: InstanceId, key: &str) -> Option<Blob> {
    let rec = rt.state.session.doc.rec()?;
    match rec
        .find(id)?
        .params()
        .at(&prism_core::ParamPath::key(key))?
    {
        ParamValue::Blob(Some(r)) => rec.blobs().get(r).cloned(),
        _ => None,
    }
}

fn baked(rt: &Rt, id: InstanceId) -> Option<f32> {
    match &blob(rt, id, "mask")?.data {
        BlobData::F32(v) => Some(v[0]),
        BlobData::U8(_) => None,
    }
}

fn bakes_land(rt: &mut Rt) {
    rt.frame(1.0 / 60.0);
    settle(rt, "bakes", |s| s.bakes.running.is_empty());
    settled(rt);
}

pub(crate) fn frames(rt: &mut Rt, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn steps(rt: &Rt) -> usize {
    rt.state.session.doc.history().len(Dir::Undo)
}

fn element(rt: &Rt, key: &str) -> Option<rune::ElementInfo> {
    (rt.elements().into_iter()).find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

fn text_of(rt: &Rt, key: &str) -> Option<String> {
    element(rt, key).and_then(|e| e.text)
}

fn shows(rt: &Rt, key: &str) -> bool {
    element(rt, key).is_some()
}

pub(crate) fn open_panel(rt: &mut Rt, tool: &str) {
    crate::open_tool(&mut rt.state, &ToolId::new(tool));
    settled(rt);
}

#[test]
fn an_auto_tool_bakes_when_added_and_after_a_change_without_undo_steps_of_its_own() {
    let (def, fx) = rust_tool(AUTO, None);
    assert_eq!(def.bake_mode(), Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let before = steps(&rt);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "baked once added");
    assert_eq!(fx.finished_amounts(), [0.0]);
    assert_eq!(steps(&rt), before + 1, "the bake joined no step");

    set_amount(&mut rt, id, 0.5, Progress::Completed);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5), "baked again for the new params");
    assert_eq!(fx.finished_amounts(), [0.0, 0.5]);
    assert_eq!(steps(&rt), before + 2);

    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    bakes_land(&mut rt);
    assert_eq!(
        (amount(&rt, id), baked(&rt, id)),
        (0.0, Some(0.0)),
        "undo brings its bake back"
    );
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert_eq!(fx.finished_amounts(), [0.0, 0.5], "and doesn't bake again");
}

#[test]
fn a_panic_of_a_superseded_bake_does_not_fail_the_bake_that_replaced_it() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);

    fx.hold.store(true, Ordering::SeqCst);
    set_amount(
        &mut rt,
        id,
        AMOUNT_THAT_PANICS_WHEN_CANCELLED,
        Progress::Completed,
    );
    settle(&mut rt, "the bake to supersede started", |_| {
        fx.started_amounts.lock().unwrap().last() == Some(&AMOUNT_THAT_PANICS_WHEN_CANCELLED)
    });
    set_amount(&mut rt, id, 0.5, Progress::Completed);
    rt.frame(1.0 / 60.0);
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);

    assert_eq!(rt.state.bakes.failed(id), None, "the panic was not its own");
    assert_eq!(baked(&rt, id), Some(0.5));
}

#[test]
fn slider_drags_bake_after_a_pause_or_on_release() {
    let (def, fx) = rust_tool(AUTO, Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);

    crate::app_tests::hold_a_pointer_down(&mut rt.state);
    for a in [0.1, 0.2, 0.3] {
        set_amount(&mut rt, id, a, Progress::GestureStep);
        frames(&mut rt, AUTO_BAKE_HOLD_STILL_SECS / 4.0);
        assert!(rt.state.bakes.running.is_empty(), "no bake while it moves");
    }
    fx.hold.store(true, Ordering::SeqCst);
    frames(&mut rt, AUTO_BAKE_HOLD_STILL_SECS * 1.5);
    assert!(crate::app_tests::a_pointer_is_held(&rt.state), "still held");
    assert!(
        rt.state.bakes.running.contains_key(&id),
        "held still: it bakes"
    );
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.3));
    assert_eq!(
        fx.finished_amounts(),
        [0.0, 0.3],
        "only the value it rested on"
    );

    set_amount(&mut rt, id, 0.4, Progress::GestureStep);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.is_empty());
    crate::app_tests::let_the_pointer_go(&mut rt.state);
    set_amount(&mut rt, id, 0.4, Progress::Completed);
    fx.hold.store(true, Ordering::SeqCst);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.bakes.running.contains_key(&id),
        "the release bakes at once"
    );
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.4));
}

#[test]
fn a_newer_change_supersedes_a_running_bake() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    fx.hold.store(true, Ordering::SeqCst);
    let id = add(&mut rt, AUTO);
    rt.frame(1.0 / 60.0);
    let first = rt.state.bakes.running[&id].seq;
    let token = rt.state.bakes.running[&id].token.clone();

    set_amount(&mut rt, id, 0.5, Progress::Completed);
    rt.frame(1.0 / 60.0);
    assert!(
        token.load(Ordering::SeqCst),
        "the running bake is cancelled"
    );
    assert!(
        rt.state.bakes.running[&id].seq > first,
        "a new one replaces it"
    );
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(
        fx.finished_amounts(),
        [0.5],
        "the first stopped before finishing"
    );
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(
        rt.state.bakes.errors.is_empty(),
        "a superseded bake is no failure"
    );
}

#[test]
fn a_failed_bake_keeps_the_last_good_one_says_why_and_is_not_retried() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    set_amount(&mut rt, id, 0.95, Progress::Completed);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "the last good bake stays");
    assert!(rt.state.bakes.failed(id).unwrap().contains("too much"));
    open_panel(&mut rt, AUTO);
    assert_eq!(
        text_of(&rt, &crate::bakes::keys::bake_note(id)).as_deref(),
        Some("Couldn't bake")
    );
    let e = text_of(&rt, &crate::bakes::keys::bake_error(id)).unwrap();
    assert!(e.contains("amount 0.95 is too much"), "{e}");
    assert_eq!(
        element(&rt, &crate::bakes::keys::bake(id))
            .unwrap()
            .label
            .as_deref(),
        Some("Bake again")
    );
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert_eq!(fx.finished_amounts().len(), 2, "not retried");

    tap(&mut rt, &crate::bakes::keys::bake(id));
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts().len(), 3);
    set_amount(&mut rt, id, 0.25, Progress::Completed);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.25));
    assert!(rt.state.bakes.failed(id).is_none());
    assert!(
        !shows(&rt, &crate::bakes::keys::bake_status(id)),
        "nothing to show"
    );
}

#[test]
fn a_bake_the_record_refuses_to_store_is_a_failure_that_says_why() {
    let (def, _fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    set_amount(
        &mut rt,
        id,
        AMOUNT_THAT_BAKES_A_KEY_THE_TOOL_LACKS,
        Progress::Completed,
    );
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "the last good bake stays");
    let why = rt
        .state
        .bakes
        .failed(id)
        .expect("the refused bake is a failure");
    assert!(why.contains(KEY_THE_TOOL_LACKS), "{why}");
}

#[test]
fn a_manual_tool_bakes_on_its_button() {
    let (def, fx) = rust_tool(MANUAL, Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, MANUAL);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert!(
        rt.state.bakes.running.is_empty() && fx.finished_amounts().is_empty(),
        "nothing bakes by itself"
    );
    assert_eq!(baked(&rt, id), None, "rendered with the blob empty");
    open_panel(&mut rt, MANUAL);
    let note = crate::bakes::keys::bake_note(id);
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Not baked yet"));

    let before = steps(&rt);
    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &crate::bakes::keys::bake(id));
    settle(&mut rt, "the held bake", idle_but(InFlight::Bakes));
    let progress = text_of(&rt, &crate::bakes::keys::bake_progress_text(id)).unwrap();
    assert_eq!(
        progress, "Baking · timing this device",
        "the first run has no estimate"
    );
    assert!(shows(&rt, &crate::bakes::keys::bake_cancel(id)));
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(steps(&rt), before + 1, "the bake is its own step");
    assert!(!shows(&rt, &note), "baked for these params");

    set_amount(&mut rt, id, 0.5, Progress::Completed);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    settled(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.0], "a change doesn't bake");
    assert_eq!(
        text_of(&rt, &note).as_deref(),
        Some("Settings changed since the last bake")
    );

    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &crate::bakes::keys::bake(id));
    settle(&mut rt, "the held bake", idle_but(InFlight::Bakes));
    assert!(rt.state.bakes.running[&id].expected_secs.is_some());
    tap(&mut rt, &crate::bakes::keys::bake_cancel(id));
    fx.hold.store(false, Ordering::SeqCst);
    frames(&mut rt, 0.3);
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "nothing landed");
    assert_eq!(
        text_of(&rt, &note).as_deref(),
        Some("Settings changed since the last bake")
    );

    tap(&mut rt, &crate::bakes::keys::bake(id));
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(!shows(&rt, &note));
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(
        text_of(&rt, &note).as_deref(),
        Some("Settings changed since the last bake")
    );
}

#[test]
fn only_params_the_bake_read_make_it_stale() {
    let set = |rt: &mut Rt, id: InstanceId, key: &str, v: f32| {
        let eng = rt.state.engine.cloned().unwrap();
        rt.state.apply(Change::COMPLETED, |rec| {
            rec.find_mut(id)
                .unwrap()
                .params_checked_on_drop(eng.registry())
                .set(key, v)
        });
    };
    let (auto, fx) = rust_tool(AUTO, None);
    let (manual, _) = rust_tool(MANUAL, Some(BakeMode::Manual));
    let mut rt = with_tools(vec![auto, manual]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.0]);
    set(&mut rt, id, "gain", 0.5);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.0], "gain isn't a bake input");
    set(&mut rt, id, "amount", 0.25);
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.0, 0.25], "amount is");

    let m = add(&mut rt, MANUAL);
    open_panel(&mut rt, MANUAL);
    tap(&mut rt, &crate::bakes::keys::bake(m));
    bakes_land(&mut rt);
    let note = crate::bakes::keys::bake_note(m);
    assert!(!shows(&rt, &note));
    set(&mut rt, m, "gain", 0.5);
    settled(&mut rt);
    assert!(!shows(&rt, &note), "gain changed nothing the bake reads");
    set(&mut rt, m, "amount", 0.5);
    settled(&mut rt);
    assert_eq!(
        text_of(&rt, &note).as_deref(),
        Some("Settings changed since the last bake")
    );
}

struct Threshold;

impl MaskRunner for Threshold {
    fn input_size(&self, model: &prism_core::host::ModelId, _: ModelQuality) -> Option<u32> {
        (model.as_str() == "test.threshold").then_some(64)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        vec!["test.threshold".into()]
    }

    fn run(
        &self,
        _: &prism_core::host::ModelId,
        _: ModelQuality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<MlMask, String> {
        let values = (image.data.iter())
            .map(|p| if p[1] > 0.2 { 1.0 } else { 0.0 })
            .collect();
        Ok(MlMask {
            size: image.size,
            values,
        })
    }
}

struct NoModels;

impl MaskRunner for NoModels {
    fn input_size(&self, _: &prism_core::host::ModelId, _: ModelQuality) -> Option<u32> {
        None
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        Vec::new()
    }

    fn run(
        &self,
        model: &prism_core::host::ModelId,
        _: ModelQuality,
        _: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<MlMask, String> {
        Err(format!("no model {model}"))
    }
}

pub(crate) const VIGNETTE: &str = "example.subject_vignette";
pub(crate) const VIGNETTE_MANUAL: &str = "example.subject_vignette_manual";

pub(crate) fn vignette(manual: bool) -> ToolDef {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../prism-tools/tests/fixtures/subject-vignette");
    let read = |n: &str| std::fs::read(dir.join(n)).ok();
    let mut def = if manual {
        ToolDef::from_files(&|n| {
            let b = read(n)?;
            if n != "tool.toml" {
                return Some(b);
            }
            let toml = String::from_utf8(b).unwrap();
            let toml = toml.replace(
                &format!("id = \"{VIGNETTE}\""),
                &format!("id = \"{VIGNETTE_MANUAL}\"\nbake = \"manual\""),
            );
            Some(toml.into_bytes())
        })
    } else {
        ToolDef::from_dir(&dir)
    }
    .unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    def
}

fn set_models(rt: &mut Rt, runner: Arc<dyn MaskRunner>) {
    let models = Arc::new(MaskModels::new(runner));
    rt.state
        .change_the_engines_host_data(|_, eng, key| eng.set_ml(Some(models), key), |_| {});
}

#[test]
fn the_luau_example_bakes_as_an_auto_tool_and_not_again_for_params_it_does_not_read() {
    let def = vignette(false);
    assert_eq!(def.bake_mode(), Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    set_models(&mut rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let subject = blob(&rt, id, "subject").expect("the subject was baked");
    assert!(subject.width > 0 && subject.channels == 1, "a mask");

    set_models(&mut rt, Arc::new(NoModels));
    set_amount(&mut rt, id, 50.0, Progress::Completed);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    bakes_land(&mut rt);
    assert!(rt.state.bakes.failed(id).is_none(), "no bake ran");
    assert_eq!(blob(&rt, id, "subject"), Some(subject.clone()));

    let other = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let e = rt
        .state
        .bakes
        .failed(other)
        .expect("the bake failed")
        .to_string();
    assert!(e.contains("no subject model installed"), "{e}");
    assert_eq!(
        blob(&rt, id, "subject"),
        Some(subject),
        "the first keeps its bake"
    );
}

#[test]
fn the_luau_example_bakes_on_its_button_when_manual() {
    let def = vignette(true);
    assert_eq!(def.bake_mode(), Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    set_models(&mut rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE_MANUAL);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert!(blob(&rt, id, "subject").is_none());
    open_panel(&mut rt, VIGNETTE_MANUAL);
    tap(&mut rt, &crate::bakes::keys::bake(id));
    bakes_land(&mut rt);
    assert!(blob(&rt, id, "subject").is_some());
}

#[test]
fn undoing_a_bake_made_as_its_own_step_returns_the_bake_that_landed_outside_undo_before_it() {
    let mut rt = with_tools(vec![vignette(true)]);
    let id = add(&mut rt, VIGNETTE_MANUAL);
    let mask = |v: f32| Blob {
        width: 1,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![v]),
    };
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_MANUAL))
        .unwrap()
        .clone();
    let bake = |rt: &mut Rt, change: Change, v: f32| {
        rt.state.apply(change, |rec| {
            rec.set_baked(
                &def,
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("subject".into(), mask(v))]),
            )
            .unwrap();
        });
        settled(rt);
    };
    bake(&mut rt, Change::OUTSIDE_UNDO, 0.25);
    bake(&mut rt, Change::COMPLETED, 0.75);
    assert_eq!(blob(&rt, id, "subject").as_ref(), Some(&mask(0.75)));
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(
        blob(&rt, id, "subject").as_ref(),
        Some(&mask(0.25)),
        "undoing Make mask returns the bake before it"
    );
}

#[test]
fn undo_restores_the_bake_that_a_rebake_dropped_from_the_record() {
    let mut rt = with_tools(vec![vignette(true)]);
    let id = add(&mut rt, VIGNETTE_MANUAL);
    let mask = |v: f32| Blob {
        width: 1,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![v]),
    };
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_MANUAL))
        .unwrap()
        .clone();
    for v in [0.25, 0.75] {
        rt.state.apply(Change::COMPLETED, |rec| {
            rec.set_baked(
                &def,
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("subject".into(), mask(v))]),
            )
            .unwrap();
        });
        settled(&mut rt);
    }
    assert_eq!(
        rt.state.session.doc.rec().unwrap().blobs().len(),
        1,
        "the replaced bake is dropped"
    );
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(blob(&rt, id, "subject").as_ref(), Some(&mask(0.25)));
    assert_eq!(rt.state.session.doc.rec().unwrap().blobs().len(), 1);
}

#[test]
fn deleting_a_baked_tool_drops_its_blob_and_undo_brings_it_back() {
    let mut rt = with_tools(vec![vignette(true)]);
    let id = add(&mut rt, VIGNETTE_MANUAL);
    let mask = Blob {
        width: 1,
        height: 1,
        channels: 1,
        data: BlobData::F32(vec![0.5]),
    };
    let eng = rt.state.engine.cloned().unwrap();
    let def = eng
        .registry()
        .tool(&ToolId::new(VIGNETTE_MANUAL))
        .unwrap()
        .clone();
    rt.state.apply(Change::COMPLETED, |rec| {
        rec.set_baked(
            &def,
            id,
            Vec::new(),
            Recorded::reading_everything(vec![("subject".into(), mask.clone())]),
        )
        .unwrap();
    });
    settled(&mut rt);
    rt.state
        .apply(Change::COMPLETED, |rec| rec.retain(|e| e.id() != id));
    settled(&mut rt);
    assert!(
        rt.state.session.doc.rec().unwrap().blobs().is_empty(),
        "no param references the bake any more"
    );
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(blob(&rt, id, "subject"), Some(mask));
}

fn set_gain(rt: &mut Rt, id: InstanceId, g: f32, progress: Progress) {
    let eng = rt.state.engine.cloned().unwrap();
    rt.state.apply(Change::recorded(progress), |rec| {
        rec.find_mut(id)
            .unwrap()
            .params_checked_on_drop(eng.registry())
            .set("gain", g)
    });
}

#[test]
fn a_bake_landing_mid_drag_survives_undoing_the_drag() {
    let (def, fx) = rust_tool(AUTO, Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let (baking, dragged) = (add(&mut rt, AUTO), add(&mut rt, AUTO));
    bakes_land(&mut rt);
    fx.hold.store(true, Ordering::SeqCst);
    set_amount(&mut rt, baking, 0.5, Progress::Completed);
    rt.frame(1.0 / 60.0);
    assert!(
        rt.state.bakes.running.contains_key(&baking),
        "the new amount bakes"
    );

    crate::app_tests::hold_a_pointer_down(&mut rt.state);
    set_gain(&mut rt, dragged, 0.2, Progress::GestureStep);
    fx.hold.store(false, Ordering::SeqCst);
    settle(&mut rt, "the bake lands mid-drag", |s| {
        !s.bakes.running.contains_key(&baking)
    });
    assert_eq!(baked(&rt, baking), Some(0.5));
    assert!(
        rt.state.session.doc.gesture_running(),
        "a bake landing does not end the drag"
    );
    set_gain(&mut rt, dragged, 0.3, Progress::GestureStep);
    crate::app_tests::let_the_pointer_go(&mut rt.state);
    set_gain(&mut rt, dragged, 0.3, Progress::Completed);

    undo(&mut rt);
    let gain = rt
        .state
        .find_instance(dragged)
        .unwrap()
        .params()
        .at_as::<f32>(param_path!("gain"));
    assert_eq!(gain, Some(0.0), "undo takes back the drag");
    assert_eq!(
        baked(&rt, baking),
        Some(0.5),
        "the bake still holds for the restored amount"
    );
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.is_empty(), "nothing bakes again");
}

fn undo(rt: &mut Rt) {
    tap(rt, "undo");
    settled(rt);
}

#[test]
fn a_bake_in_flight_lands_on_the_open_photo_when_another_photo_fails_to_open() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    fx.hold.store(true, Ordering::SeqCst);
    let id = add(&mut rt, AUTO);
    rt.frame(1.0 / 60.0);
    let token = rt.state.bakes.running[&id].token.clone();
    let kept = rt.state.session.id();
    open_via(&mut rt, "unreadable.png", b"not a photo".to_vec());
    settle(&mut rt, "the open fails", |s| !s.open_in_flight());
    assert_eq!(
        rt.state.session.id(),
        kept,
        "the open photo's session is untouched"
    );
    assert!(!token.load(Ordering::SeqCst), "its bake is not cancelled");
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(
        baked(&rt, id),
        Some(amount(&rt, id)),
        "the bake lands on the photo it was made for"
    );
    assert!(rt.state.bakes.errors.is_empty());
}

#[test]
fn a_bake_timing_keeps_the_prefs_key_older_builds_saved_its_seconds_under() {
    let mask = |two_pass, matting: Option<&str>| BakeTiming::Mask {
        model: "isnet-general".into(),
        two_pass,
        matting: matting.map(Into::into),
    };
    assert_eq!(mask(false, None).prefs_key(), "isnet-general");
    assert_eq!(
        mask(true, Some("modnet-512")).prefs_key(),
        "isnet-general+two_pass+matting:modnet-512"
    );
    assert_eq!(
        mask(false, Some("fba-512")).prefs_key(),
        "isnet-general+matting:fba-512"
    );
    assert_eq!(
        BakeTiming::Tool(prism_core::ToolId::new("bitmvk.mask.subject")).prefs_key(),
        "bake:bitmvk.mask.subject"
    );
}

fn a_model_store_with_a_session_kept(name: &str) -> Arc<prism_ml::ModelStore> {
    let dir = std::env::temp_dir().join(format!("prism-editor-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let store = Arc::new(prism_ml::ModelStore::new(&dir));
    let bytes = std::fs::read(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../prism-ml/tests/fixtures/brightness.onnx"),
    )
    .unwrap();
    let sha: String = <sha2::Sha256 as sha2::Digest>::digest(&bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    let manifest: prism_ml::Manifest = serde_json::from_str(
        r#"{"id":"test.subject","name":"Subject","kind":"subject","input":{"name":"input","sizes":[32]},"output":{"activation":"sigmoid"}}"#,
    )
    .unwrap();
    store
        .install_from(
            &manifest,
            &sha,
            &mut bytes.as_slice(),
            bytes.len() as u64,
            &|_, _| {},
            &AtomicBool::new(false),
        )
        .unwrap();
    let image = prism_core::tool::CpuImage {
        size: prism_core::geom::Size::new(32, 32),
        data: vec![[0.5, 0.5, 0.5, 1.0]; 32 * 32],
    };
    store
        .run_model(
            &manifest.id,
            ModelQuality::Balanced,
            &[prism_ml::Accelerator::Cpu],
            &image,
            &Default::default(),
        )
        .unwrap();
    assert_eq!(
        store.sessions_kept(),
        1,
        "running the model keeps its session"
    );
    store
}

#[cfg(not(target_os = "android"))]
#[test]
fn trimming_what_can_be_rebuilt_closes_the_model_sessions_unless_a_bake_runs() {
    let (def, fx) = rust_tool(AUTO, Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let baking = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    let models = a_model_store_with_a_session_kept("trim-sessions");
    rt.state.ai.store = Some(models.clone());
    fx.hold.store(true, Ordering::SeqCst);
    set_amount(&mut rt, baking, 0.5, Progress::Completed);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.contains_key(&baking), "a bake runs");
    rt.state.trim_what_can_be_rebuilt();
    assert_eq!(
        models.sessions_kept(),
        1,
        "a running bake keeps the sessions it may need"
    );
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    rt.state.trim_what_can_be_rebuilt();
    assert_eq!(
        models.sessions_kept(),
        0,
        "with no bake running the sessions close"
    );
    let _ = std::fs::remove_dir_all(models.dir());
}
