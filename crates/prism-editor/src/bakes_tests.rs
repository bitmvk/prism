use super::*;
use crate::history::Dir;
use crate::masks::tests::{Rt, settled};
use crate::tests::{engine_with, idle, open_via, opened, photo_png2, settle, tap, test_tool};
use prism_core::ToolId;
use prism_core::edit::StackEntry;
use prism_core::params::{ParamKind, ParamSpec, ParamUnit};
use prism_core::tool::{BakeCtx, BlobData};
use prism_tools::ai_mask::{MaskModels, MaskRunner, ModelMask, Quality as ModelQuality};
use std::sync::Mutex;

#[derive(Default)]
struct Fixture {
    finished_amounts: Mutex<Vec<f32>>,
    hold: AtomicBool,
}

impl Fixture {
    fn finished_amounts(&self) -> Vec<f32> {
        self.finished_amounts.lock().unwrap().clone()
    }
}

const AMOUNT_THAT_FAILS_THE_BAKE: f32 = 0.9;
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
            unit: ParamUnit::None,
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
            let a = cx.params.at_as::<f32>(param_path!("amount")).unwrap_or(0.0);
            while f.hold.load(Ordering::SeqCst) && !cx.cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            if cx.cancel.load(Ordering::SeqCst) {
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
            let key = if a == AMOUNT_THAT_BAKES_A_KEY_THE_TOOL_LACKS { KEY_THE_TOOL_LACKS } else { "mask" };
            Ok(vec![(key.to_string(), blob)])
        })
    }));
    def.check_hooks().unwrap();
    (def, fx)
}

const AUTO: &str = "test.bake_auto";
const MANUAL: &str = "test.bake_manual";

fn with_tools(defs: Vec<ToolDef>) -> Rt {
    let mut rt = opened();
    rt.state.engine = Some(engine_with(defs));
    let was = rt.state.open_gen.load(Ordering::SeqCst);
    open_via(&mut rt, "second.png", photo_png2());
    settle(&mut rt, "the photo", |s| {
        s.open_gen.load(Ordering::SeqCst) != was && s.rec.is_some() && idle(s)
    });
    settled(&mut rt);
    rt
}

fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    let eng = rt.state.engine.clone().unwrap();
    let def = eng.registry().tool(&ToolId::new(tool)).unwrap().clone();
    let mut id = None;
    rt.state.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        id = Some(inst.id());
        rec.stack.push(StackEntry::Tool(inst));
    });
    id.unwrap()
}

fn set_amount(rt: &mut Rt, id: InstanceId, a: f32, q: Quality) {
    rt.state.edit(q, |rec| rec.find_mut(id).unwrap().params.set("amount", a));
}

fn amount(rt: &Rt, id: InstanceId) -> f32 {
    rt.state.find_instance(id).unwrap().params.at_as::<f32>(param_path!("amount")).unwrap()
}

fn blob(rt: &Rt, id: InstanceId, key: &str) -> Option<Blob> {
    let rec = rt.state.rec.as_ref()?;
    match rec.find(id)?.params.at(&prism_core::ParamPath::key(key))? {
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

fn frames(rt: &mut Rt, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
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

fn open_panel(rt: &mut Rt, tool: &str) {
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

    set_amount(&mut rt, id, 0.5, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5), "baked again for the new params");
    assert_eq!(fx.finished_amounts(), [0.0, 0.5]);
    assert_eq!(steps(&rt), before + 2);

    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    bakes_land(&mut rt);
    assert_eq!((amount(&rt, id), baked(&rt, id)), (0.0, Some(0.0)), "undo brings its bake back");
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert_eq!(fx.finished_amounts(), [0.0, 0.5], "and doesn't bake again");
}

#[test]
fn slider_drags_bake_after_a_pause_or_on_release() {
    let (def, fx) = rust_tool(AUTO, Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);

    rt.state.drag_moved.insert("test-drag".into());
    for a in [0.1, 0.2, 0.3] {
        set_amount(&mut rt, id, a, Quality::Interactive);
        frames(&mut rt, AUTO_BAKE_HOLD_STILL_SECS / 4.0);
        assert!(rt.state.bakes.running.is_empty(), "no bake while it moves");
    }
    fx.hold.store(true, Ordering::SeqCst);
    frames(&mut rt, AUTO_BAKE_HOLD_STILL_SECS * 1.5);
    assert!(rt.state.drag_moved.contains("test-drag"), "still held");
    assert!(rt.state.bakes.running.contains_key(&id), "held still: it bakes");
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.3));
    assert_eq!(fx.finished_amounts(), [0.0, 0.3], "only the value it rested on");

    set_amount(&mut rt, id, 0.4, Quality::Interactive);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.is_empty());
    rt.state.drag_moved.clear();
    set_amount(&mut rt, id, 0.4, Quality::Final);
    fx.hold.store(true, Ordering::SeqCst);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.contains_key(&id), "the release bakes at once");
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

    set_amount(&mut rt, id, 0.5, Quality::Final);
    rt.frame(1.0 / 60.0);
    assert!(token.load(Ordering::SeqCst), "the running bake is cancelled");
    assert!(rt.state.bakes.running[&id].seq > first, "a new one replaces it");
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.5], "the first stopped before finishing");
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(rt.state.bakes.errors.is_empty(), "a superseded bake is no failure");
}

#[test]
fn a_failed_bake_keeps_the_last_good_one_says_why_and_is_not_retried() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    set_amount(&mut rt, id, 0.95, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "the last good bake stays");
    assert!(rt.state.bakes.failed(id).unwrap().contains("too much"));
    open_panel(&mut rt, AUTO);
    assert_eq!(text_of(&rt, &format!("bake-note-{}", id.number())).as_deref(), Some("Couldn't bake"));
    let e = text_of(&rt, &format!("bake-error-{}", id.number())).unwrap();
    assert!(e.contains("amount 0.95 is too much"), "{e}");
    assert_eq!(element(&rt, &format!("bake-{}", id.number())).unwrap().label.as_deref(), Some("Bake again"));
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert_eq!(fx.finished_amounts().len(), 2, "not retried");

    tap(&mut rt, &format!("bake-{}", id.number()));
    bakes_land(&mut rt);
    assert_eq!(fx.finished_amounts().len(), 3);
    set_amount(&mut rt, id, 0.25, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.25));
    assert!(rt.state.bakes.failed(id).is_none());
    assert!(!shows(&rt, &format!("bake-status-{}", id.number())), "nothing to show");
}

#[test]
fn a_bake_the_record_refuses_to_store_is_a_failure_that_says_why() {
    let (def, _fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    set_amount(&mut rt, id, AMOUNT_THAT_BAKES_A_KEY_THE_TOOL_LACKS, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "the last good bake stays");
    let why = rt.state.bakes.failed(id).expect("the refused bake is a failure");
    assert!(why.contains(KEY_THE_TOOL_LACKS), "{why}");
}

#[test]
fn a_manual_tool_bakes_on_its_button() {
    let (def, fx) = rust_tool(MANUAL, Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, MANUAL);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert!(rt.state.bakes.running.is_empty() && fx.finished_amounts().is_empty(), "nothing bakes by itself");
    assert_eq!(baked(&rt, id), None, "rendered with the blob empty");
    open_panel(&mut rt, MANUAL);
    let note = format!("bake-note-{}", id.number());
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Not baked yet"));

    let before = steps(&rt);
    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &format!("bake-{}", id.number()));
    settled(&mut rt);
    let progress = text_of(&rt, &format!("bake-progress-text-{}", id.number())).unwrap();
    assert_eq!(progress, "Baking · timing this device", "the first run has no estimate");
    assert!(shows(&rt, &format!("bake-cancel-{}", id.number())));
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(steps(&rt), before + 1, "the bake is its own step");
    assert!(!shows(&rt, &note), "baked for these params");

    set_amount(&mut rt, id, 0.5, Quality::Final);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    settled(&mut rt);
    assert_eq!(fx.finished_amounts(), [0.0], "a change doesn't bake");
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));

    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &format!("bake-{}", id.number()));
    settled(&mut rt);
    assert!(rt.state.bakes.running[&id].expected_secs.is_some());
    tap(&mut rt, &format!("bake-cancel-{}", id.number()));
    fx.hold.store(false, Ordering::SeqCst);
    frames(&mut rt, 0.3);
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "nothing landed");
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));

    tap(&mut rt, &format!("bake-{}", id.number()));
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(!shows(&rt, &note));
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));
}

#[test]
fn only_listed_bake_params_make_a_bake_stale() {
    let set = |rt: &mut Rt, id: InstanceId, key: &str, v: f32| {
        rt.state.edit(Quality::Final, |rec| rec.find_mut(id).unwrap().params.set(key, v));
    };
    let (mut auto, fx) = rust_tool(AUTO, None);
    auto.bake_params = Some(vec![param_path!("amount").clone()]);
    let (mut manual, _) = rust_tool(MANUAL, Some(BakeMode::Manual));
    manual.bake_params = Some(vec![param_path!("amount").clone()]);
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
    tap(&mut rt, &format!("bake-{}", m.number()));
    bakes_land(&mut rt);
    let note = format!("bake-note-{}", m.number());
    assert!(!shows(&rt, &note));
    set(&mut rt, m, "gain", 0.5);
    settled(&mut rt);
    assert!(!shows(&rt, &note), "gain changed nothing the bake reads");
    set(&mut rt, m, "amount", 0.5);
    settled(&mut rt);
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));
}

struct Threshold;

impl MaskRunner for Threshold {
    fn input_size(&self, model: &str, _: ModelQuality) -> Option<u32> {
        (model == "test.threshold").then_some(64)
    }

    fn subject_models(&self) -> Vec<String> {
        vec!["test.threshold".into()]
    }

    fn run(
        &self,
        _: &str,
        _: ModelQuality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<ModelMask, String> {
        let values = (image.data.iter())
            .map(|p| if p[1] > 0.2 { 1.0 } else { 0.0 })
            .collect();
        Ok(ModelMask {
            size: image.size,
            values,
        })
    }
}

struct NoModels;

impl MaskRunner for NoModels {
    fn input_size(&self, _: &str, _: ModelQuality) -> Option<u32> {
        None
    }

    fn subject_models(&self) -> Vec<String> {
        Vec::new()
    }

    fn run(
        &self,
        model: &str,
        _: ModelQuality,
        _: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<ModelMask, String> {
        Err(format!("no model {model}"))
    }
}

const VIGNETTE: &str = "example.subject_vignette";
const VIGNETTE_MANUAL: &str = "example.subject_vignette_manual";

fn vignette(manual: bool) -> ToolDef {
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

fn set_models(rt: &Rt, runner: Arc<dyn MaskRunner>) {
    let eng = rt.state.engine.as_ref().unwrap();
    eng.set_ml(Some(std::sync::Arc::new(MaskModels::new(runner))));
}

#[test]
fn the_luau_example_bakes_as_an_auto_tool_and_not_again_for_params_it_does_not_read() {
    let def = vignette(false);
    assert_eq!(def.bake_mode(), Some(BakeMode::Auto));
    assert_eq!(def.bake_params, Some(Vec::new()));
    let mut rt = with_tools(vec![def]);
    set_models(&rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let subject = blob(&rt, id, "subject").expect("the subject was baked");
    assert!(subject.width > 0 && subject.channels == 1, "a mask");

    set_models(&rt, Arc::new(NoModels));
    set_amount(&mut rt, id, 50.0, Quality::Final);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    bakes_land(&mut rt);
    assert!(rt.state.bakes.failed(id).is_none(), "no bake ran");
    assert_eq!(blob(&rt, id, "subject"), Some(subject.clone()));

    let other = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let e = rt.state.bakes.failed(other).expect("the bake failed").to_string();
    assert!(e.contains("no subject model installed"), "{e}");
    assert_eq!(blob(&rt, id, "subject"), Some(subject), "the first keeps its bake");
}

#[test]
fn the_luau_example_bakes_on_its_button_when_manual() {
    let def = vignette(true);
    assert_eq!(def.bake_mode(), Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    set_models(&rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE_MANUAL);
    frames(&mut rt, 2.0 * AUTO_BAKE_HOLD_STILL_SECS);
    assert!(blob(&rt, id, "subject").is_none());
    open_panel(&mut rt, VIGNETTE_MANUAL);
    tap(&mut rt, &format!("bake-{}", id.number()));
    bakes_land(&mut rt);
    assert!(blob(&rt, id, "subject").is_some());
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
    let eng = rt.state.engine.clone().unwrap();
    let def = eng.registry().tool(&ToolId::new(VIGNETTE_MANUAL)).unwrap().clone();
    for v in [0.25, 0.75] {
        rt.state.edit(Quality::Final, |rec| {
            rec.set_baked(&def, id, Vec::new(), vec![("subject".into(), mask(v))]).unwrap();
        });
        settled(&mut rt);
    }
    assert_eq!(rt.state.rec.as_ref().unwrap().blobs().len(), 1, "the replaced bake is dropped");
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(blob(&rt, id, "subject").as_ref(), Some(&mask(0.25)));
    assert_eq!(rt.state.rec.as_ref().unwrap().blobs().len(), 1);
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
    let eng = rt.state.engine.clone().unwrap();
    let def = eng.registry().tool(&ToolId::new(VIGNETTE_MANUAL)).unwrap().clone();
    rt.state.edit(Quality::Final, |rec| {
        rec.set_baked(&def, id, Vec::new(), vec![("subject".into(), mask.clone())]).unwrap();
    });
    settled(&mut rt);
    rt.state.edit(Quality::Final, |rec| rec.stack.retain(|e| e.id() != id));
    settled(&mut rt);
    assert!(rt.state.rec.as_ref().unwrap().blobs().is_empty(), "no param references the bake any more");
    tap(&mut rt, "undo");
    settled(&mut rt);
    assert_eq!(blob(&rt, id, "subject"), Some(mask));
}

#[test]
fn bake_signatures_are_forgotten_once_neither_the_record_nor_history_holds_the_blob() {
    let (def, _fx) = rust_tool(MANUAL, Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, MANUAL);
    let mask_ref = |rt: &Rt| match rt.state.find_instance(id).unwrap().params.at(param_path!("mask")) {
        Some(ParamValue::Blob(Some(r))) => r.clone(),
        other => panic!("no baked mask: {other:?}"),
    };
    let remembered = |rt: &Rt, r: &BlobRef| rt.state.bakes.baked_for.contains_key(&(id, r.clone()));
    open_panel(&mut rt, MANUAL);
    tap(&mut rt, &format!("bake-{}", id.number()));
    bakes_land(&mut rt);
    let first = mask_ref(&rt);
    set_amount(&mut rt, id, 0.5, Quality::Final);
    tap(&mut rt, &format!("bake-{}", id.number()));
    bakes_land(&mut rt);
    let second = mask_ref(&rt);
    assert!(remembered(&rt, &first) && remembered(&rt, &second), "undo still holds the first bake");
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    set_amount(&mut rt, id, 0.25, Quality::Final);
    settled(&mut rt);
    assert!(remembered(&rt, &first));
    assert!(!remembered(&rt, &second), "the new edit dropped the redo step holding the second bake");
}
