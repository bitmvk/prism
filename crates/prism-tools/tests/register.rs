use prism_core::tool::ToolDef;
use prism_core::{DeviceLimits, Registry};

const MANIFEST: &str = r#"
id = "test.conditional"
version = 1
name = "Conditional"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"

[[params]]
key = "a"
label = "A"
kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }

[[params]]
key = "b"
label = "B"
kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }
"#;

const SHADER: &str = "@compute @workgroup_size(8, 8)\n\
fn main(@builtin(global_invocation_id) id: vec3u) {\n\
    let p = vec2i(id.xy);\n\
    textureStore(core_out, p, textureLoad(core_input, p, 0));\n\
}";

/// A Filter tool with the shared params and `passes` appended to its manifest.
fn build(passes: &str) -> ToolDef {
    let toml = format!("{MANIFEST}\n[kind]\ntype = \"filter\"\n{passes}");
    let files: Vec<(&str, Vec<u8>)> = vec![
        ("tool.toml", toml.into_bytes()),
        ("icon.svg", b"<svg/>".to_vec()),
        ("main.wgsl", SHADER.as_bytes().to_vec()),
    ];
    ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, b)| b.clone())).unwrap()
}

fn register(passes: &str) -> Result<(), prism_core::RegisterError> {
    Registry::new(DeviceLimits::MOBILE).add_tool(build(passes))
}

#[test]
fn all_builtins_register_and_validate() {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    if let Err(e) = reg.install(&prism_tools::Builtins) {
        panic!("{e}");
    }
    // 25 built-in packages, the internal bitmap mask among them. Basic is split into Tone and
    // Presence; Vignette Correction joined the raw block; Subject is the AI mask.
    assert_eq!(reg.tools().count(), 25);
}

#[test]
fn registration_rejects_a_reader_of_a_conditional_pass() {
    // `a` is written only when param `a` differs from its default and has no fallback,
    // but `out` always reads it: with `a` at its default every render would panic.
    let passes = r#"
[[kind.passes]]
name = "a"
wgsl = "main.wgsl"
writes = { name = "a", format = "rgba32f" }
when = ["a"]

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
reads = ["a"]
writes = { name = "out", format = "rgba32f" }
"#;
    match register(passes) {
        Err(prism_core::RegisterError::Invalid { msg, .. }) => {
            assert!(msg.contains("may skip"), "{msg}");
            assert!(msg.contains("fallback"), "{msg}");
        }
        other => panic!("expected an invalid-tool error, got {other:?}"),
    }
}

#[test]
fn registration_accepts_a_reader_gated_like_its_writer() {
    // Same graph, but `out` only runs when `a` does, so `a` is always present when read.
    let passes = r#"
[[kind.passes]]
name = "a"
wgsl = "main.wgsl"
writes = { name = "a", format = "rgba32f" }
when = ["a"]

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
reads = ["a"]
writes = { name = "out", format = "rgba32f" }
when = ["a"]
"#;
    register(passes).unwrap();
}

#[test]
fn registration_rejects_a_fallback_with_a_mismatched_texture() {
    // `small` is quarter-scale, so aliasing it into a full-scale `out` would bind a
    // texture the pass did not declare (and sample it at the wrong density).
    let passes = r#"
[[kind.passes]]
name = "small"
wgsl = "main.wgsl"
writes = { name = "small", scale = 0.25, format = "rgba32f" }

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
writes = { name = "out", format = "rgba32f" }
fallback = "small"
"#;
    match register(passes) {
        Err(prism_core::RegisterError::Invalid { msg, .. }) => {
            assert!(msg.contains("fallback"), "{msg}");
            assert!(msg.contains("scale"), "{msg}");
        }
        other => panic!("expected an invalid-tool error, got {other:?}"),
    }
}

#[test]
fn registration_rejects_a_reduced_scale_fallback_to_input() {
    // `input` is the full-scale working image, so a half-scale pass cannot alias it.
    let passes = r#"
[[kind.passes]]
name = "half"
wgsl = "main.wgsl"
writes = { name = "half", scale = 0.5, format = "rgba32f" }
fallback = "input"

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
reads = ["half"]
writes = { name = "out", format = "rgba32f" }
"#;
    match register(passes) {
        Err(prism_core::RegisterError::Invalid { msg, .. }) => {
            assert!(msg.contains("fallback") && msg.contains("scale"), "{msg}");
        }
        other => panic!("expected an invalid-tool error, got {other:?}"),
    }
}

/// Every built-in sits in its tools browser category, but the internal bitmap mask, which
/// has none so that the app lists it nowhere.
#[test]
fn every_builtin_has_its_category() {
    use prism_core::tool::Category as C;
    let expected = |id: &str| match id {
        prism_core::registry::BITMAP_MASK => None,
        "builtin.tone" | "builtin.presence" | "builtin.tone_curve" | "builtin.raw.highlight_clip" => Some(C::Light),
        "builtin.white_balance"
        | "builtin.hsl"
        | "builtin.color_grading"
        | "builtin.channel_mixer"
        | "builtin.gradient_map"
        | "builtin.lut" => Some(C::Color),
        "builtin.grain" | "builtin.vignette" => Some(C::Effects),
        "builtin.sharpen" | "builtin.demosaic.bilinear" | "builtin.demosaic.mhc" => Some(C::Detail),
        "builtin.raw.vignette" => Some(C::Optics),
        "builtin.geometry" => Some(C::Geometry),
        id if id.starts_with("builtin.mask.") => Some(C::Masking),
        other => panic!("no expected category for {other}"),
    };
    for def in prism_tools::tools() {
        assert_eq!(def.category, expected(&def.id.0), "{}", def.id);
    }
}
