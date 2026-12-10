//! Headless tests of bakes in the editor: a Rust bake fixture in each mode, and the Luau
//! example `docs/examples/subject-vignette` (auto, and a manual variant) on a stand-in mask
//! model.

use super::*;
use crate::history::Dir;
use crate::masks::tests::{Rt, settled};
use crate::tests::{engine_with, idle, open_via, opened, photo_png2, settle, tap, test_tool};
use prism_core::ToolId;
use prism_core::edit::StackEntry;
use prism_core::params::{ParamSpec, Unit};
use prism_core::tool::{BakeCtx, BlobData};
use prism_tools::ai_mask::{MaskModels, MaskRunner, ModelMask, Quality as ModelQuality};
use std::sync::Mutex;

/// What the Rust bake fixture saw, and how it behaves.
#[derive(Default)]
struct Fixture {
    /// The `amount` of each bake that finished.
    calls: Mutex<Vec<f32>>,
    /// While set, a bake waits. A cancelled bake stops without finishing.
    hold: AtomicBool,
}

impl Fixture {
    fn calls(&self) -> Vec<f32> {
        self.calls.lock().unwrap().clone()
    }
}

/// An `amount` this high fails the fixture's bake.
const FAILS_AT: f32 = 0.9;

/// A tool `id` whose Rust bake writes its `amount` into its `mask` blob (1 × 1), declared
/// `mode` in its manifest (`None`: not declared, auto). An amount of [`FAILS_AT`] or more
/// fails the bake. Its `gain` param doesn't reach the bake.
fn rust_tool(id: &str, mode: Option<BakeMode>) -> (ToolDef, Arc<Fixture>) {
    let amount = ParamSpec {
        key: "amount".into(),
        label: "Amount".into(),
        kind: ParamKind::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: Unit::None,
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
    def.callbacks.bake = Some(Arc::new(move |cx: BakeCtx| {
        let f = f.clone();
        Box::pin(async move {
            let a = cx.params.get::<f32>("amount").unwrap_or(0.0);
            while f.hold.load(Ordering::SeqCst) && !cx.cancel.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            if cx.cancel.load(Ordering::SeqCst) {
                return Err("cancelled".to_string());
            }
            f.calls.lock().unwrap().push(a);
            if a >= FAILS_AT {
                return Err(format!("amount {a} is too much"));
            }
            let blob = Blob {
                width: 1,
                height: 1,
                channels: 1,
                data: BlobData::F32(vec![a]),
            };
            Ok(vec![("mask".to_string(), blob)])
        })
    }));
    def.check_hooks().unwrap();
    (def, fx)
}

const AUTO: &str = "test.bake_auto";
const MANUAL: &str = "test.bake_manual";

/// The editor with `defs` registered, and a photo opened through the engine that has them.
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

/// Adds an instance of `tool` at its defaults to the record, as one undo step.
fn add(rt: &mut Rt, tool: &str) -> InstanceId {
    let eng = rt.state.engine.clone().unwrap();
    let def = eng.registry().tool(&ToolId::new(tool)).unwrap().clone();
    let mut id = None;
    rt.state.edit(Quality::Final, |rec| {
        let inst = rec.instance(&def);
        id = Some(inst.id);
        rec.stack.push(StackEntry::Tool(inst));
    });
    id.unwrap()
}

fn set_amount(rt: &mut Rt, id: InstanceId, a: f32, q: Quality) {
    rt.state.edit(q, |rec| rec.find_mut(id).unwrap().params.set("amount", a));
}

fn amount(rt: &Rt, id: InstanceId) -> f32 {
    rt.state.find_instance(id).unwrap().params.get::<f32>("amount").unwrap()
}

/// The blob behind instance `id`'s param `key`.
fn blob(rt: &Rt, id: InstanceId, key: &str) -> Option<Blob> {
    let rec = rt.state.rec.as_ref()?;
    match rec.find(id)?.params.value(key)? {
        ParamValue::Blob(Some(r)) => rec.blobs.get(r).cloned(),
        _ => None,
    }
}

/// The amount the fixture baked into instance `id`'s mask, if it has one.
fn baked(rt: &Rt, id: InstanceId) -> Option<f32> {
    match blob(rt, id, "mask")?.data {
        BlobData::F32(v) => Some(v[0]),
        BlobData::U8(_) => None,
    }
}

/// Runs a frame (auto bakes start in `poll`), then waits for every bake to land.
fn bakes_land(rt: &mut Rt) {
    rt.frame(1.0 / 60.0);
    settle(rt, "bakes", |s| s.bakes.running.is_empty());
    settled(rt);
}

/// Frames worth `secs` of clock, a sixtieth at a time.
fn frames(rt: &mut Rt, secs: f64) {
    for _ in 0..(secs * 60.0).ceil() as usize {
        rt.frame(1.0 / 60.0);
    }
}

fn steps(rt: &Rt) -> usize {
    rt.state.history.len(Dir::Undo)
}

/// Element `key`, while it shows.
fn element(rt: &Rt, key: &str) -> Option<rune::ElementInfo> {
    (rt.elements().into_iter()).find(|e| e.key.as_deref() == Some(key) && !e.exiting)
}

/// The text of element `key`, while it shows.
fn text_of(rt: &Rt, key: &str) -> Option<String> {
    element(rt, key).and_then(|e| e.text)
}

fn shows(rt: &Rt, key: &str) -> bool {
    element(rt, key).is_some()
}

/// Opens the panel of `tool`'s instance.
fn open_panel(rt: &mut Rt, tool: &str) {
    crate::open_tool(&mut rt.state, &ToolId::new(tool));
    settled(rt);
}

/// An auto tool (here a Rust bake, the mode left to its default) bakes once it is added,
/// and again after its params change; neither bake takes an undo step of its own, and undo
/// returns the params with the bake they had, without baking again.
#[test]
fn an_auto_tool_bakes_when_added_and_after_a_change() {
    let (def, fx) = rust_tool(AUTO, None);
    assert_eq!(def.bake_mode(), Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let before = steps(&rt);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "baked once added");
    assert_eq!(fx.calls(), [0.0]);
    assert_eq!(steps(&rt), before + 1, "the bake joined no step");

    set_amount(&mut rt, id, 0.5, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5), "baked again for the new params");
    assert_eq!(fx.calls(), [0.0, 0.5]);
    assert_eq!(steps(&rt), before + 2);

    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    bakes_land(&mut rt);
    assert_eq!((amount(&rt, id), baked(&rt, id)), (0.0, Some(0.0)), "undo brings its bake back");
    frames(&mut rt, 2.0 * PAUSE);
    assert_eq!(fx.calls(), [0.0, 0.5], "and doesn't bake again");
}

/// Mid-drag an auto bake waits for the slider to hold still for [`PAUSE`], then bakes the
/// value it rests on; a release bakes at once.
#[test]
fn slider_drags_bake_after_a_pause_or_on_release() {
    let (def, fx) = rust_tool(AUTO, Some(BakeMode::Auto));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);

    // A finger on a slider: values change every frame.
    rt.state.drag_moved.insert("test-drag".into());
    for a in [0.1, 0.2, 0.3] {
        set_amount(&mut rt, id, a, Quality::Interactive);
        frames(&mut rt, PAUSE / 4.0);
        assert!(rt.state.bakes.running.is_empty(), "no bake while it moves");
    }
    // Kept running, so it can be seen running.
    fx.hold.store(true, Ordering::SeqCst);
    frames(&mut rt, PAUSE * 1.5);
    assert!(rt.state.drag_moved.contains("test-drag"), "still held");
    assert!(rt.state.bakes.running.contains_key(&id), "held still: it bakes");
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.3));
    assert_eq!(fx.calls(), [0.0, 0.3], "only the value it rested on");

    set_amount(&mut rt, id, 0.4, Quality::Interactive);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.is_empty());
    // The release.
    rt.state.drag_moved.clear();
    set_amount(&mut rt, id, 0.4, Quality::Final);
    fx.hold.store(true, Ordering::SeqCst);
    rt.frame(1.0 / 60.0);
    assert!(rt.state.bakes.running.contains_key(&id), "the release bakes at once");
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.4));
}

/// A change while a bake runs cancels it: only the newer params' bake lands.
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
    assert_eq!(fx.calls(), [0.5], "the first stopped before finishing");
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(rt.state.bakes.errors.is_empty(), "a superseded bake is no failure");
}

/// A failed bake keeps the last good one, and the panel says why with Bake again; an auto
/// tool doesn't retry the params it failed on.
#[test]
fn a_failed_bake_keeps_the_last_good_one_and_says_why() {
    let (def, fx) = rust_tool(AUTO, None);
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    set_amount(&mut rt, id, 0.95, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "the last good bake stays");
    assert!(rt.state.bakes.failed(id).unwrap().contains("too much"));
    open_panel(&mut rt, AUTO);
    assert_eq!(text_of(&rt, &format!("bake-note-{}", id.0)).as_deref(), Some("Couldn't bake"));
    let e = text_of(&rt, &format!("bake-error-{}", id.0)).unwrap();
    assert!(e.contains("amount 0.95 is too much"), "{e}");
    assert_eq!(element(&rt, &format!("bake-{}", id.0)).unwrap().label.as_deref(), Some("Bake again"));
    frames(&mut rt, 2.0 * PAUSE);
    assert_eq!(fx.calls().len(), 2, "not retried");

    // Bake again tries the same params; new params try at once.
    tap(&mut rt, &format!("bake-{}", id.0));
    bakes_land(&mut rt);
    assert_eq!(fx.calls().len(), 3);
    set_amount(&mut rt, id, 0.25, Quality::Final);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.25));
    assert!(rt.state.bakes.failed(id).is_none());
    assert!(!shows(&rt, &format!("bake-status-{}", id.0)), "nothing to show");
}

/// A manual tool (a Rust bake) bakes only on its Bake button: not baked yet until then,
/// progress and Cancel while it runs, its answer one undo step, and "settings changed"
/// once its params move on.
#[test]
fn a_manual_tool_bakes_on_its_button() {
    let (def, fx) = rust_tool(MANUAL, Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    let id = add(&mut rt, MANUAL);
    frames(&mut rt, 2.0 * PAUSE);
    assert!(rt.state.bakes.running.is_empty() && fx.calls().is_empty(), "nothing bakes by itself");
    assert_eq!(baked(&rt, id), None, "rendered with the blob empty");
    open_panel(&mut rt, MANUAL);
    let note = format!("bake-note-{}", id.0);
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Not baked yet"));

    let before = steps(&rt);
    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &format!("bake-{}", id.0));
    settled(&mut rt);
    let progress = text_of(&rt, &format!("bake-progress-text-{}", id.0)).unwrap();
    assert_eq!(progress, "Baking · timing this device", "the first run has no estimate");
    assert!(shows(&rt, &format!("bake-cancel-{}", id.0)));
    fx.hold.store(false, Ordering::SeqCst);
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(steps(&rt), before + 1, "the bake is its own step");
    assert!(!shows(&rt, &note), "baked for these params");

    set_amount(&mut rt, id, 0.5, Quality::Final);
    frames(&mut rt, 2.0 * PAUSE);
    settled(&mut rt);
    assert_eq!(fx.calls(), [0.0], "a change doesn't bake");
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));

    // The second run shows progress against the first; Cancel drops it.
    fx.hold.store(true, Ordering::SeqCst);
    tap(&mut rt, &format!("bake-{}", id.0));
    settled(&mut rt);
    assert!(rt.state.bakes.running[&id].expected.is_some());
    tap(&mut rt, &format!("bake-cancel-{}", id.0));
    fx.hold.store(false, Ordering::SeqCst);
    frames(&mut rt, 0.3);
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0), "nothing landed");
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));

    // Undoing the bake's step makes it needed again.
    tap(&mut rt, &format!("bake-{}", id.0));
    bakes_land(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.5));
    assert!(!shows(&rt, &note));
    rt.update(|s, tx| crate::history::step(s, Dir::Undo, tx));
    settled(&mut rt);
    assert_eq!(baked(&rt, id), Some(0.0));
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));
}

/// With `bake_params`, only the listed params make a bake stale: an auto tool doesn't bake
/// again, nor a manual one say its settings changed, when another param changes.
#[test]
fn only_listed_bake_params_make_a_bake_stale() {
    let set = |rt: &mut Rt, id: InstanceId, key: &str, v: f32| {
        rt.state.edit(Quality::Final, |rec| rec.find_mut(id).unwrap().params.set(key, v));
    };
    let (mut auto, fx) = rust_tool(AUTO, None);
    auto.bake_params = Some(vec!["amount".into()]);
    let (mut manual, _) = rust_tool(MANUAL, Some(BakeMode::Manual));
    manual.bake_params = Some(vec!["amount".into()]);
    let mut rt = with_tools(vec![auto, manual]);
    let id = add(&mut rt, AUTO);
    bakes_land(&mut rt);
    assert_eq!(fx.calls(), [0.0]);
    set(&mut rt, id, "gain", 0.5);
    frames(&mut rt, 2.0 * PAUSE);
    bakes_land(&mut rt);
    assert_eq!(fx.calls(), [0.0], "gain isn't a bake input");
    set(&mut rt, id, "amount", 0.25);
    bakes_land(&mut rt);
    assert_eq!(fx.calls(), [0.0, 0.25], "amount is");

    let m = add(&mut rt, MANUAL);
    open_panel(&mut rt, MANUAL);
    tap(&mut rt, &format!("bake-{}", m.0));
    bakes_land(&mut rt);
    let note = format!("bake-note-{}", m.0);
    assert!(!shows(&rt, &note));
    set(&mut rt, m, "gain", 0.5);
    settled(&mut rt);
    assert!(!shows(&rt, &note), "gain changed nothing the bake reads");
    set(&mut rt, m, "amount", 0.5);
    settled(&mut rt);
    assert_eq!(text_of(&rt, &note).as_deref(), Some("Settings changed since the last bake"));
}

// ── the Luau example ────────────────────────────────────────────────

/// Stand-in subject model `test.threshold`: 1 where the photo's green is over 0.2.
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

/// No model installed.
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

/// `docs/examples/subject-vignette`, with its hooks; `manual` makes it a manual variant
/// under another id.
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
    eng.set_tool_data(MaskModels::new(runner));
}

/// The example bakes by itself once added, running `prism.ml.subject` on the app's models.
/// Its bake reads none of its params (`bake_params = []`), so changing Amount doesn't run
/// the model again. When a bake fails (no model: `nil, err` from `prism.ml` turned into
/// `error`) the panel says so, and Bake again keeps the last good subject when it fails.
#[test]
fn the_luau_example_bakes_as_an_auto_tool() {
    let def = vignette(false);
    assert_eq!(def.bake_mode(), Some(BakeMode::Auto));
    assert_eq!(def.bake_params, Some(Vec::new()));
    let mut rt = with_tools(vec![def]);
    set_models(&rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let subject = blob(&rt, id, "subject").expect("the subject was baked");
    assert!(subject.width > 0 && subject.channels == 1, "a mask");

    // A bake now would fail: none runs for an Amount change.
    set_models(&rt, Arc::new(NoModels));
    set_amount(&mut rt, id, 50.0, Quality::Final);
    frames(&mut rt, 2.0 * PAUSE);
    bakes_land(&mut rt);
    assert!(rt.state.bakes.failed(id).is_none(), "no bake ran");
    assert_eq!(blob(&rt, id, "subject"), Some(subject.clone()));

    // A second instance bakes when added, and fails.
    let other = add(&mut rt, VIGNETTE);
    bakes_land(&mut rt);
    let e = rt.state.bakes.failed(other).expect("the bake failed").to_string();
    assert!(e.contains("no subject model installed"), "{e}");
    assert_eq!(blob(&rt, id, "subject"), Some(subject), "the first keeps its bake");
}

/// The example declared manual waits for Bake.
#[test]
fn the_luau_example_bakes_on_its_button_when_manual() {
    let def = vignette(true);
    assert_eq!(def.bake_mode(), Some(BakeMode::Manual));
    let mut rt = with_tools(vec![def]);
    set_models(&rt, Arc::new(Threshold));
    let id = add(&mut rt, VIGNETTE_MANUAL);
    frames(&mut rt, 2.0 * PAUSE);
    assert!(blob(&rt, id, "subject").is_none());
    open_panel(&mut rt, VIGNETTE_MANUAL);
    tap(&mut rt, &format!("bake-{}", id.0));
    bakes_land(&mut rt);
    assert!(blob(&rt, id, "subject").is_some());
}
