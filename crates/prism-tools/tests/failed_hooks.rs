mod common;

use common::*;
use prism_core::edit::StackEntry;
use prism_core::tool::ToolDef;
use prism_core::{Engine, ParamValue};

const MANIFEST: &str = r#"
id = "test.halo_fails_above_half"
version = 1
name = "Halo fails above half"
icon = "icon.svg"

[luau]
api = 1

[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "out.wgsl"
reach = { hook = true }
writes = { name = "out", format = "rgba16f" }
"#;

const HALVES_THE_IMAGE: &str =
    "fn run(ctx: PassCtx, p: Params) -> vec4f { let c = textureLoad(core_input, ctx.px, 0); return vec4f(c.rgb * 0.5, c.a); }";

const HOOKS: &str = r#"
return {
  reach = function(p) if p.amount > 0.5 then error("no reach above half") end return { render_px = 2 } end,
  handles = function() error("no handles for this crop") end,
}
"#;

fn halo_fails_above_half() -> ToolDef {
    let files: Vec<(&str, &[u8])> = vec![
        ("tool.toml", MANIFEST.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("out.wgsl", HALVES_THE_IMAGE.as_bytes()),
        ("tool.luau", HOOKS.as_bytes()),
    ];
    let mut def = ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.to_vec())).unwrap();
    prism_tools::attach_hooks(&mut def).unwrap();
    def
}

fn engine_with(def: &ToolDef) -> Engine {
    let mut reg = registry();
    reg.add_tool(def.clone()).unwrap();
    Engine::new(gpu(), reg)
}

fn set_amount(rec: &mut prism_core::EditRecord, amount: f32) {
    let StackEntry::Tool(i) = rec.stack.last_mut().unwrap() else { panic!("the tool is the last entry") };
    i.params.set("amount", ParamValue::Float(amount));
}

#[test]
fn a_filter_whose_halo_fails_is_left_out_of_the_render_and_reported() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "halo-fails");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.stack.push(StackEntry::Tool(inst));
    set_amount(&mut rec, 0.25);
    assert!(max_diff(&render(&eng, &rec), &without) > 0.1, "below half the tool runs");
    assert_eq!(eng.remembered_failure(&rec, id), None);

    set_amount(&mut rec, 0.75);
    let failed = render(&eng, &rec);
    assert_eq!(max_diff(&failed, &without), 0.0, "the photo renders as if the tool were not there");
    let reason = eng.remembered_failure(&rec, id).expect("the failure is reported on the tool's row").to_string();
    assert!(reason.contains("no reach above half"), "{reason}");

    set_amount(&mut rec, 0.25);
    render(&eng, &rec);
    assert_eq!(eng.remembered_failure(&rec, id), None, "a render where the tool runs clears its failure");
}

#[test]
fn a_canvas_hook_that_keeps_failing_does_not_stop_the_tool_rendering() {
    let def = halo_fails_above_half();
    let eng = engine_with(&def);
    let mut rec = pattern_record(&eng, "handles-fail");
    let without = render(&eng, &rec);
    let inst = rec.instance(&def);
    let id = inst.id();
    rec.stack.push(StackEntry::Tool(inst));
    set_amount(&mut rec, 0.25);
    for _ in 0..10 {
        eng.handles(&rec, id).unwrap_err();
    }
    assert!(max_diff(&render(&eng, &rec), &without) > 0.1, "the tool still renders");
}
