use prism_core::tool::ToolDef;
use prism_core::{DeviceLimits, Registry};

const MANIFEST_BODY: &str = r#"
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
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "b"
label = "B"
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }
"#;

fn manifest() -> &'static str {
    static STATED: std::sync::LazyLock<String> =
        std::sync::LazyLock::new(|| prism_core::package::in_this_package_format(MANIFEST_BODY));
    &STATED
}

const SHADER: &str = "@compute @workgroup_size(8, 8)\n\
fn main(@builtin(global_invocation_id) id: vec3u) {\n\
    let p = vec2i(id.xy);\n\
    textureStore(core_out, p, textureLoad(core_input, p, 0));\n\
}";

fn build(passes: &str) -> ToolDef {
    let passes = passes.replace(
        "wgsl = \"main.wgsl\"",
        "wgsl = \"main.wgsl\"\nraw = \"every_texel\"",
    );
    let toml = format!(
        "{}\n[kind]\ntype = \"filter\"\noutput = \"out\"\n{passes}",
        manifest()
    );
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
    let core_tools = Registry::new(DeviceLimits::MOBILE).tools().count();
    assert_eq!(
        reg.tools().count(),
        prism_tools::catalogue::PACKAGES.len() + core_tools
    );
    assert!(
        reg.tool(&prism_core::ToolId::new(prism_core::registry::BITMAP_MASK))
            .is_some()
    );
}

#[test]
fn registration_rejects_a_reader_of_a_conditional_pass() {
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

#[test]
fn every_module_level_constant_table_of_a_builtin_script_is_frozen() {
    let opens_an_unfrozen_constant_table = |line: &str| {
        let Some((name, value)) = line
            .strip_prefix("local ")
            .and_then(|rest| rest.split_once(" = "))
        else {
            return false;
        };
        let name = name.split(':').next().unwrap_or_default();
        name.starts_with(|c: char| c.is_ascii_uppercase()) && value.starts_with('{')
    };
    for def in prism_tools::builtins().iter().map(|t| t.def()) {
        let Some(luau) = &def.luau else { continue };
        let unfrozen = luau
            .source
            .lines()
            .find(|l| opens_an_unfrozen_constant_table(l));
        assert!(
            unfrozen.is_none(),
            "{}: a constant table a hook may return is frozen: {unfrozen:?}",
            def.id
        );
    }
}

#[test]
fn every_builtin_names_its_category() {
    for def in prism_tools::builtins().iter().map(|t| t.def()) {
        assert!(def.category.is_some(), "{} names no category", def.id);
    }
}

#[test]
fn a_tools_output_depends_on_the_frame_when_its_shader_reads_placement_or_it_probes_or_moves_pixels()
 {
    let mut depends: Vec<String> = prism_tools::builtins()
        .iter()
        .filter(|t| t.output_depends_on_frame())
        .map(|t| t.def().id.to_string())
        .collect();
    depends.sort();
    assert_eq!(
        depends,
        [
            "bitmvk.geometry",
            "bitmvk.grain",
            "bitmvk.mask.brush",
            "bitmvk.mask.feather",
            "bitmvk.mask.linear",
            "bitmvk.mask.radial",
            "bitmvk.mask.subject",
            "bitmvk.presence",
            "bitmvk.raw.vignette",
            "bitmvk.vignette",
        ]
    );
}

fn vignette_with(param: &str) -> Result<ToolDef, prism_core::package::PackageError> {
    let toml = include_str!("../../../../prism-tools/tools/vignette/tool.toml").replacen(
        "\n[kind]",
        &format!("\n{param}\n\n[kind]"),
        1,
    );
    ToolDef::from_files(&move |name| match name {
        "tool.toml" => Some(toml.clone().into_bytes()),
        "icon.svg" => {
            Some(include_bytes!("../../../../prism-tools/tools/vignette/icon.svg").to_vec())
        }
        "shader.wgsl" => {
            Some(include_bytes!("../../../../prism-tools/tools/vignette/shader.wgsl").to_vec())
        }
        _ => None,
    })
}

#[test]
fn every_float_point_and_rect_declares_a_unit_that_fits_its_kind() {
    let param = |kind: &str| {
        format!("[[params]]\nkey = \"extra\"\nlabel = \"Extra\"\nhidden = true\nkind = {kind}")
    };
    assert!(
        vignette_with(&param(
            r#"{ float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }"#
        ))
        .is_ok()
    );
    assert!(
        vignette_with(&param(
            r#"{ float = { default = 0.0, min = 0.0, max = 1.0 } }"#
        ))
        .is_err(),
        "a ranged float names its unit"
    );
    assert!(
        vignette_with(&param(r#"{ point = { default = { x = 0.5, y = 0.5 } } }"#)).is_err(),
        "a point names its unit"
    );
    let refused = |kind: &str| {
        matches!(
            vignette_with(&param(kind)),
            Err(prism_core::package::PackageError::Invalid(_))
        )
    };
    assert!(
        refused(r#"{ point = { default = { x = 0.5, y = 0.5 }, unit = "degrees" } }"#),
        "a place is not in degrees"
    );
    assert!(
        refused(
            r#"{ rect = { default = { min = { x = 0.0, y = 0.0 }, max = { x = 100.0, y = 100.0 } }, unit = "long_edge_fraction" } }"#
        ),
        "a fraction's default lies within 0 to 1"
    );
}

#[test]
fn the_core_bitmap_mask_equals_its_former_definition_so_saved_masks_load() {
    use prism_core::params::{ParamKind, ParamSpec};
    use prism_core::tool::*;
    let old = ToolDef {
        tool: prism_core::tool::Tool {
            id: ToolId::new(prism_core::registry::BITMAP_MASK),
            version: 1,
            name: "Bitmap mask".into(),
            icon: Icon::Svg(r#"<svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" fill="currentColor"/></svg>"#.into()),
            input: InputKind::Rgb,
            output: ToolOutput::Mask,
            matte: false,
            placement: Placement::Middle,
            category: None,
            gesture: true,
            advisories: vec![],
            params: vec![ParamSpec { key: "bitmap".into(), label: "Bitmap".into(), kind: ParamKind::Blob, hidden: false, gesture: true }].into(),
            identity: prism_core::tool::Identity::Never,
            option_icons: Default::default(),
            icon_from: None,
            loop_budget: prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET,
            luau: None,
            bake: None,
            pick: None,
            kind: ToolKind::Pixel {
                wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {\n\
                       \x20   if (p.bitmap == 0u) { return 0.0; }\n\
                       \x20   return blob_bitmap_sample(ctx.pos, ctx.frame).r;\n}\n"
                    .into(),
            },
        },
        callbacks: Callbacks::default(),
    };
    let mut new = prism_core::Registry::new(prism_core::DeviceLimits::MOBILE)
        .bitmap_mask()
        .clone();
    if let ToolKind::Pixel { wgsl, .. } = &mut new.kind {
        *wgsl = wgsl
            .strip_prefix("// #line 1 \"shader.wgsl\"\n")
            .expect("the package loader prepends a #line mark for shader errors")
            .into();
    }
    assert_eq!(format!("{new:?}"), format!("{old:?}"));
}
