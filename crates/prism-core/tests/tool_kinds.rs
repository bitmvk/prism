use prism_core::tool::ToolDef;
use prism_core::{DeviceLimits, RegisterError, Registry};

fn package(kind: &str, extra_params: &str, files: &[(&str, &str)]) -> ToolDef {
    let toml = format!(
        "id = \"user.kind\"\nversion = 1\nname = \"Kind\"\nicon = \"icon.svg\"\noutput = \"mask\"\n\n\
         [[params]]\nkey = \"strokes\"\nlabel = \"Strokes\"\nkind = \"strokes\"\n{extra_params}\n[kind]\n{kind}"
    );
    let mut all: Vec<(&str, &str)> = vec![("tool.toml", &toml), ("icon.svg", "<svg/>")];
    all.extend_from_slice(files);
    ToolDef::from_files(&|n| all.iter().find(|(f, _)| *f == n).map(|(_, b)| b.as_bytes().to_vec())).unwrap()
}

fn refusal(def: ToolDef) -> String {
    match Registry::new(DeviceLimits::MOBILE).add_tool(def) {
        Err(e @ RegisterError::Invalid { .. }) => e.to_string(),
        other => panic!("expected an invalid-tool error, got {:?}", other.err()),
    }
}

const BRUSH: &str = "type = \"brush\"\nwgsl = \"shader.wgsl\"\nstrokes = \"strokes\"\n";

#[test]
fn a_brush_builds_on_the_dabs_before_it() {
    let paints_over = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return 1.0; }";
    let msg = refusal(package(BRUSH, "", &[("shader.wgsl", paints_over)]));
    assert!(msg.contains("calls `core_dab_base()`"), "{msg}");
    let builds_on = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return core_dab_base(); }";
    Registry::new(DeviceLimits::MOBILE).add_tool(package(BRUSH, "", &[("shader.wgsl", builds_on)])).unwrap();
}

#[test]
fn a_brush_may_not_read_the_image_under_its_dabs() {
    let reads = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { \
                 return core_dab_base() * textureLoad(core_input, vec2i(0), 0).r; }";
    let msg = refusal(package(BRUSH, "", &[("shader.wgsl", reads)]));
    assert!(msg.contains("may not read `core_input`"), "{msg}");
}

#[test]
fn a_brush_names_its_strokes_param_and_a_second_one_is_fine() {
    let second = "[[params]]\nkey = \"more\"\nlabel = \"More\"\nkind = \"strokes\"\n";
    let builds_on = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return core_dab_base(); }";
    let def = package(BRUSH, second, &[("shader.wgsl", builds_on)]);
    Registry::new(DeviceLimits::MOBILE).add_tool(def).unwrap();
    let toml_err = std::panic::catch_unwind(|| {
        package("type = \"brush\"\nwgsl = \"shader.wgsl\"\nstrokes = \"missing\"\n", "", &[("shader.wgsl", builds_on)])
    });
    assert!(toml_err.is_err(), "a brush naming no strokes param does not load");
}

const ONE_PASS: &str = "fn run(ctx: PassCtx, p: Params) -> f32 { return textureLoad(core_input, ctx.px, 0).r; }";

#[test]
fn a_filter_names_its_output_texture() {
    let kind = "type = \"filter\"\noutput = \"result\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n\
                writes = { name = \"elsewhere\", format = \"r32f\" }\n";
    let msg = refusal(package(kind, "", &[("p.wgsl", ONE_PASS)]));
    assert!(msg.contains("no pass writes `result`"), "{msg}");
    let named = kind.replace("elsewhere", "result");
    Registry::new(DeviceLimits::MOBILE).add_tool(package(&named, "", &[("p.wgsl", ONE_PASS)])).unwrap();
}

#[test]
fn a_pass_is_raw_only_when_its_manifest_says_so() {
    let kind = |raw: &str| {
        format!(
            "type = \"filter\"\noutput = \"out\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n{raw}\
             writes = {{ name = \"out\", format = \"r32f\" }}\n"
        )
    };
    let raw_text = "@compute @workgroup_size(8, 8)\nfn main(@builtin(global_invocation_id) id: vec3u) {\n\
                    textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0));\n}";
    let undeclared = Registry::new(DeviceLimits::MOBILE).add_tool(package(&kind(""), "", &[("p.wgsl", raw_text)]));
    assert!(matches!(undeclared, Err(RegisterError::Shader { .. })), "a run pass may not declare an entry point");
    let declared = package(&kind("raw = \"every_texel\"\n"), "", &[("p.wgsl", raw_text)]);
    Registry::new(DeviceLimits::MOBILE).add_tool(declared).unwrap();
    let run_declared_raw = Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(&kind("raw = \"every_texel\"\n"), "", &[("p.wgsl", ONE_PASS)]));
    assert!(matches!(run_declared_raw, Err(RegisterError::Shader { .. })), "a raw pass declares `main`");
}
