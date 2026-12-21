use crate::common;

use common::*;
use prism_core::ParamValue;
use prism_core::tool::{FrameProbe, ToolDef};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

const MANIFEST_BODY: &str = r#"
id = "test.reads_a_when_b"
version = 1
name = "Reads a when b"
icon = "icon.svg"


[[params]]
key = "a"
label = "A"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "b"
label = "B"
kind = { bool = { default = false } }

[kind]
type = "pixel"
wgsl = "shader.wgsl"
"#;

fn manifest() -> &'static str {
    static STATED: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| prism_core::package::in_this_package_format(MANIFEST_BODY));
    &STATED
}

const KEEPS_THE_IMAGE: &str =
    "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";

const READS_A_ONLY_WHEN_B: &str = r#"
return {
  probe = function(p, ctx, img)
    if p.b then
      return { p.a, 0, 0, 0 }
    end
    return { 0, 0, 0, 0 }
  end,
}
"#;

fn counted(calls: &Arc<AtomicU32>) -> ToolDef {
    counted_as("test.reads_a_when_b", READS_A_ONLY_WHEN_B, calls)
}

fn counted_as(id: &str, script: &str, calls: &Arc<AtomicU32>) -> ToolDef {
    let manifest = manifest().replace("test.reads_a_when_b", id);
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", manifest.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("shader.wgsl", KEEPS_THE_IMAGE.as_bytes()),
        ("tool.luau", script.as_bytes()),
    ];
    let mut def =
        ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec()))
            .unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    counting_probes(def, calls)
}

fn counting_probes(mut def: ToolDef, calls: &Arc<AtomicU32>) -> ToolDef {
    let probe = def.callbacks.frame_probe().unwrap().clone();
    let real = probe.compute.clone();
    let calls = calls.clone();
    def.callbacks.set_frame_probe(FrameProbe {
        needed: probe.needed,
        compute: Arc::new(move |p, pc| {
            calls.fetch_add(1, Ordering::SeqCst);
            real(p, pc)
        }),
    });
    def
}

#[test]
fn a_probe_reruns_for_exactly_the_params_it_read_last_time() {
    let calls = Arc::new(AtomicU32::new(0));
    let def = counted(&calls);
    let mut reg = registry();
    reg.add_tool(def.clone()).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "recorded-reads");
    push(&eng, &mut rec, "test.reads_a_when_b", |_| {});
    let mut probes_after = |set: &[(&str, ParamValue)]| {
        let last = rec.stack().last().expect("the tool is the last entry").id();
        rec.edit(eng.registry(), |rec| {
            let i = rec.find_mut(last).unwrap();
            for (key, value) in set {
                i.params_checked_on_drop(eng.registry())
                    .set(key, value.clone());
            }
        });
        render(&eng, &rec);
        calls.load(Ordering::SeqCst)
    };
    assert_eq!(probes_after(&[]), 1);
    assert_eq!(
        probes_after(&[("a", ParamValue::Float(0.5))]),
        1,
        "with `b` off the probe never read `a`"
    );
    assert_eq!(
        probes_after(&[("b", ParamValue::Bool(true))]),
        2,
        "`b` was read"
    );
    assert_eq!(
        probes_after(&[("a", ParamValue::Float(0.75))]),
        3,
        "with `b` on it starts reading `a`, so `a` counts"
    );
    assert_eq!(
        probes_after(&[("b", ParamValue::Bool(false))]),
        3,
        "the first result, which read only `b`, still holds"
    );
}

#[test]
fn dragging_dehaze_reuses_the_haze_probe() {
    let calls = Arc::new(AtomicU32::new(0));
    let mut def = builtin_variant("bitmvk.presence");
    def.id = prism_core::ToolId::new("test.counted_presence");
    let def = counting_probes(def, &calls);
    let mut reg = registry();
    reg.add_tool(def).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "dehaze-drag");
    let id = push(&eng, &mut rec, "test.counted_presence", |p| {
        set_field(p, "presence", "dehaze", 10.0f32)
    });
    render(&eng, &rec);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    for dehaze in [30.0f32, 80.0, -40.0] {
        rec.edit(eng.registry(), |rec| {
            let inst = rec.find_mut(id).unwrap();
            let mut params = inst.params_checked_on_drop(eng.registry());
            set_field(&mut params, "presence", "dehaze", dehaze);
        });
        render(&eng, &rec);
        assert_eq!(calls.load(Ordering::SeqCst), 1, "dehaze {dehaze}");
    }
}

const READS_NOTHING: &str = "return { probe = function(p, ctx, img) return { 1, 0, 0, 0 } end }";
const READS_NOTHING_EITHER: &str =
    "return { probe = function(p, ctx, img) return { 2, 0, 0, 0 } end }";

#[test]
fn a_probing_tool_put_where_another_was_runs_its_own_probe() {
    let (first_calls, second_calls) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let mut reg = registry();
    reg.add_tool(counted_as("test.first", READS_NOTHING, &first_calls))
        .unwrap();
    reg.add_tool(counted_as(
        "test.second",
        READS_NOTHING_EITHER,
        &second_calls,
    ))
    .unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "probe-site-owner");
    push(&eng, &mut rec, "test.first", |_| {});
    render(&eng, &rec);
    rec.edit(eng.registry(), |rec| {
        rec.remove(prism_core::Place::Stack, rec.stack().len() - 1)
    });
    push(&eng, &mut rec, "test.second", |_| {});
    render(&eng, &rec);
    assert_eq!(first_calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        second_calls.load(Ordering::SeqCst),
        1,
        "the probe that read no params is not served to another tool"
    );
}

#[test]
fn a_new_revision_of_a_tool_runs_its_own_probe() {
    let (old_calls, new_calls) = (Arc::new(AtomicU32::new(0)), Arc::new(AtomicU32::new(0)));
    let mut reg = registry();
    reg.add_tool(counted_as("test.revised", READS_NOTHING, &old_calls))
        .unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = pattern_record(&eng, "probe-revision");
    push(&eng, &mut rec, "test.revised", |_| {});
    render(&eng, &rec);
    let mut revised = registry();
    revised
        .add_tool(counted_as("test.revised", READS_NOTHING_EITHER, &new_calls))
        .unwrap();
    let eng = eng.with_registry(revised).engine;
    render(&eng, &rec);
    assert_eq!(
        new_calls.load(Ordering::SeqCst),
        1,
        "the old script's outcome is not served to the new one"
    );
}
