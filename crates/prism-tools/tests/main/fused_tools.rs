use crate::common;
use common::*;
use prism_core::engine::RenderStats;
use prism_core::render::{Encoded, EncodedIn, NEVER_STALE, Pixels, Render};
use prism_core::tool::{InputKind, Tool, ToolKind, ToolOutput};
use prism_core::{Engine, RenderRequest, RenderScale, ToolId};

const PATCH_TOOL: &str = "test.patch";
const PATCH_WGSL: &str = "
const LIGHT_OF_MIDDLE_GREY = 0.5;
const radius = 0.25;
alias Place = PixelCtx;
fn apply(px: vec4f, ctx: Place, p: Params) -> vec4f {
    const HALF = 0.5;
    return vec4f(px.rgb * (LIGHT_OF_MIDDLE_GREY + radius + p.radius * HALF), px.a);
}
";
const SHARE_THE_PATCH_KEEPS: f32 = 0.5 + 0.25 + 0.5 * 0.5;

fn patch_tool() -> prism_core::ToolDef {
    let manifest = prism_core::package::in_this_package_format(&format!(
        r#"
id = "{PATCH_TOOL}"
version = 1
name = "Patch"
icon = "icon.svg"

[kind]
type = "pixel"
wgsl = "main.wgsl"

[[params]]
key = "radius"
label = "Radius"
kind = {{ float = {{ default = 0.5, min = 0.0, max = 1.0, unit = "plain" }} }}
"#
    ));
    prism_core::ToolDef::from_files(&|name| match name {
        "tool.toml" => Some(manifest.as_bytes().to_vec()),
        "icon.svg" => Some(b"<svg/>".to_vec()),
        "main.wgsl" => Some(PATCH_WGSL.as_bytes().to_vec()),
        _ => None,
    })
    .expect("the patch tool loads")
}

fn engine_with_the_patch_tool() -> Engine {
    let mut registry = registry();
    registry.add_tool(patch_tool()).unwrap();
    prism_core::engine::KeyedEngine::new(gpu(), registry).engine
}

fn fuses_with_its_neighbours(tool: &Tool) -> bool {
    let has_a_pixel_shader = match &tool.kind {
        ToolKind::Pixel { .. } => true,
        ToolKind::Filter(graph) => graph.pixel.is_some(),
        _ => false,
    };
    has_a_pixel_shader && tool.input == InputKind::Rgb && tool.output == ToolOutput::Image
}

fn rendered_side_by_side(
    eng: &Engine,
    tools: [&ToolId; 2],
) -> Result<(Pixels<EncodedIn>, RenderStats), prism_core::EngineError> {
    let mut rec = pattern_record(eng, "side-by-side");
    for tool in tools {
        push(eng, &mut rec, &tool.0, |_| {});
    }
    let view = RenderRequest::full(RenderScale::SOURCE);
    let render = Render::preview(view, NEVER_STALE).running_identity_tools();
    eng.render(&rec, &render, Encoded)
}

#[test]
fn any_two_pixel_tools_render_next_to_each_other_in_one_shader() {
    let eng = engine_with_the_patch_tool();
    let tools: Vec<&ToolId> = (eng.registry().tools())
        .filter(|def| fuses_with_its_neighbours(def))
        .map(|def| &def.id)
        .collect();
    for known in ["bitmvk.tone", "bitmvk.color_grading", PATCH_TOOL] {
        assert!(tools.iter().any(|id| id.0 == known), "{known} in {tools:?}");
    }
    let mut failures = Vec::new();
    for (i, &first) in tools.iter().enumerate() {
        for &second in &tools[i..] {
            match rendered_side_by_side(&eng, [first, second]) {
                Ok((_, stats)) => assert_eq!(stats.pixel_units, 1, "{first} and {second}"),
                Err(e) => failures.push(format!("{first} and {second}: {e}")),
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn two_tones_next_to_each_other_add_their_exposures() {
    let eng = engine();
    let with_exposures = |exposures: &[f32]| {
        let mut rec = pattern_record(&eng, "two-tones");
        for &exposure in exposures {
            push(&eng, &mut rec, "bitmvk.tone", |p| {
                set_field(p, "tone", "exposure", exposure)
            });
        }
        render(&eng, &rec)
    };
    let difference = max_diff(&with_exposures(&[-0.5, -0.25]), &with_exposures(&[-0.75]));
    assert!(difference < DRIVER_TOL, "{difference}");
}

#[test]
fn an_untyped_constant_keeps_its_value_beside_a_tool_and_a_param_that_share_its_name() {
    let eng = engine_with_the_patch_tool();
    let darkened_by = |stops: f32, tools: &[&str]| {
        let mut rec = pattern_record(&eng, "patched");
        for tool in tools {
            push(&eng, &mut rec, tool, |_| {});
        }
        push(&eng, &mut rec, "bitmvk.tone", |p| {
            set_field(p, "tone", "exposure", stops)
        });
        render(&eng, &rec)
    };
    assert_eq!(SHARE_THE_PATCH_KEEPS, 1.0);
    let difference = max_diff(
        &darkened_by(-1.0, &[PATCH_TOOL, PATCH_TOOL]),
        &darkened_by(-1.0, &[]),
    );
    assert!(difference < DRIVER_TOL, "{difference}");
}
