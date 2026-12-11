mod common;

use common::*;
use prism_core::edit::StackEntry;
use prism_core::tool::{FrameProbe, ToolDef};
use prism_core::{Engine, ParamValue};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

const MANIFEST: &str = r#"
id = "test.reads_a_when_b"
version = 1
name = "Reads a when b"
icon = "icon.svg"

[luau]
api = 1

[[params]]
key = "a"
label = "A"
kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }

[[params]]
key = "b"
label = "B"
kind = { bool = { default = false } }

[kind]
type = "pixel"
wgsl = "shader.wgsl"
"#;

const KEEPS_THE_IMAGE: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";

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
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", MANIFEST.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("shader.wgsl", KEEPS_THE_IMAGE.as_bytes()),
        ("tool.luau", READS_A_ONLY_WHEN_B.as_bytes()),
    ];
    let mut def = ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec())).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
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
    let eng = Engine::new(gpu(), reg);
    let mut rec = pattern_record(&eng, "recorded-reads");
    push(&eng, &mut rec, "test.reads_a_when_b", |_| {});
    let mut probes_after = |set: &[(&str, ParamValue)]| {
        let StackEntry::Tool(i) = rec.stack.last_mut().unwrap() else { panic!("the tool is the last entry") };
        for (key, value) in set {
            i.params.set(key, value.clone());
        }
        render(&eng, &rec);
        calls.load(Ordering::SeqCst)
    };
    assert_eq!(probes_after(&[]), 1);
    assert_eq!(probes_after(&[("a", ParamValue::Float(0.5))]), 1, "with `b` off the probe never read `a`");
    assert_eq!(probes_after(&[("b", ParamValue::Bool(true))]), 2, "`b` was read");
    assert_eq!(probes_after(&[("a", ParamValue::Float(0.75))]), 3, "with `b` on it starts reading `a`, so `a` counts");
    assert_eq!(probes_after(&[("b", ParamValue::Bool(false))]), 3, "the first result, which read only `b`, still holds");
}
