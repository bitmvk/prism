use super::{Editing, assert_same_pixels, package, source_px};
use prism_core::registry::ValidatedTool;
use prism_core::tool::ToolDef;

const ONE_COMPONENT: &str = "fn run(ctx: PassCtx, p: Params) -> f32 { return textureLoad(core_input, ctx.px, 0)[COMPONENT]; }";
const JOINED: &str = "fn run(ctx: PassCtx, p: Params, first: texture_2d<f32>, second: texture_2d<f32>) -> vec4f { \
     return vec4f(textureLoad(first, ctx.px, 0).r, textureLoad(second, ctx.px, 0).r, 0.0, 1.0) * (1.0 + p.amount); }";
const AMOUNT: &str = "[[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
     kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } }\n";

fn component_pass(name: &str, constants: &str) -> String {
    format!(
        "[[kind.passes]]\nname = \"{name}\"\nwgsl = \"component.wgsl\"\n{constants}\n\
         writes = {{ name = \"{name}\", format = \"r32f\" }}\n"
    )
}

fn two_components(first: &str, second: &str) -> String {
    format!(
        "[kind]\ntype = \"filter\"\noutput = \"out\"\n{}{}\
         [[kind.passes]]\nname = \"join\"\nwgsl = \"join.wgsl\"\nreads = [\"first\", \"second\"]\n\
         writes = {{ name = \"out\", format = \"rgba32f\" }}\n{AMOUNT}",
        component_pass("first", first),
        component_pass("second", second),
    )
}

fn loaded(id: &str, manifest: &str) -> Result<ToolDef, String> {
    let files = [("component.wgsl", ONE_COMPONENT), ("join.wgsl", JOINED)];
    package(id, manifest, &files).map_err(|e| e.to_string())
}

fn assert_refused_naming(loaded: Result<ToolDef, String>, named: &[&str]) {
    let refused = loaded.expect_err("the package is refused");
    for name in named {
        assert!(refused.contains(name), "`{name}` in: {refused}");
    }
}

#[test]
fn passes_on_one_shader_file_each_see_their_own_constants() {
    let manifest = two_components(
        "constants = { COMPONENT = 1 }",
        "constants = { COMPONENT = 0 }",
    );
    let def = loaded("test.components", &manifest).unwrap();
    let mut editing = Editing::with_each("pass-constants", &[def]);
    let swapped = |amount: f32| {
        let texel = move |x, y| {
            let [r, g, _] = source_px(x, y);
            [g * (1.0 + amount), r * (1.0 + amount), 0.0, 1.0 + amount]
        };
        (0..super::SIZE.h)
            .flat_map(|y| (0..super::SIZE.w).map(move |x| texel(x, y)))
            .collect::<Vec<_>>()
    };
    assert_same_pixels(&editing.exported().0, &swapped(0.0), "exported");
    for amount in [0.25, 0.5, 1.0] {
        editing.set(0, "amount", amount);
        assert_same_pixels(
            &editing.dragging(0).0,
            &swapped(amount),
            &format!("dragged to {amount}"),
        );
    }
}

#[test]
fn a_constant_of_one_pass_is_unknown_to_the_others_and_to_luau() {
    let manifest = two_components("constants = { COMPONENT = 1 }", "");
    let refused = ValidatedTool::new(loaded("test.one_pass", &manifest).unwrap());
    assert!(refused.is_err(), "the second pass declares no COMPONENT");

    let files = [
        ("component.wgsl", ONE_COMPONENT),
        ("join.wgsl", JOINED),
        ("tool.luau", "return {}"),
    ];
    let both = two_components(
        "constants = { COMPONENT = 1 }",
        "constants = { COMPONENT = 0 }",
    );
    let shared = format!("[constants]\nSHARED = 2\n{both}");
    let source = package("test.luau", &shared, &files)
        .unwrap()
        .luau
        .as_ref()
        .unwrap()
        .source
        .clone();
    assert!(source.contains("SHARED"), "{source}");
    assert!(!source.contains("COMPONENT"), "{source}");
}

#[test]
fn a_pass_constant_follows_the_rules_of_the_shared_ones_and_shares_no_name_with_them() {
    let one = "constants = { COMPONENT = 1 }";
    let clashing = |shared: &str| {
        let manifest = format!("[constants]\n{shared}\n{}", two_components(one, one));
        loaded("test.clash", &manifest)
    };
    assert_refused_naming(
        clashing("COMPONENT = 0"),
        &[
            "constant `COMPONENT` is declared twice in WGSL",
            "tool.toml's `[constants]`",
            "the `constants` of pass `first`",
        ],
    );
    let counted = two_components("constants = { STEPS_COUNT = 1 }", one);
    assert_refused_naming(
        loaded(
            "test.count",
            &format!("[constants]\nSTEPS = [1.0, 2.0]\n{counted}"),
        ),
        &["`STEPS_COUNT`", "`[constants]`", "pass `first`"],
    );
    assert_refused_naming(
        loaded(
            "test.lower",
            &two_components("constants = { component = 1 }", one),
        ),
        &["constant `component`", "SCREAMING_SNAKE_CASE"],
    );
}

fn enum_kind(options: &[&str]) -> String {
    let listed: Vec<String> = (options.iter())
        .map(|key| format!("{{ key = \"{key}\", label = \"{key}\" }}"))
        .collect();
    format!(
        "{{ enum = {{ default = \"{}\", options = [{}] }} }}",
        options[0],
        listed.join(", ")
    )
}

fn param(key: &str, kind: &str) -> String {
    format!("[[params]]\nkey = \"{key}\"\nlabel = \"{key}\"\nkind = {kind}\n")
}

fn struct_param(key: &str, field: &str, kind: &str) -> String {
    format!(
        "[[params]]\nkey = \"{key}\"\nlabel = \"{key}\"\n[params.kind.struct]\n\
         [[params.kind.struct.fields]]\nkey = \"{field}\"\nlabel = \"{field}\"\nkind = {kind}\n"
    )
}

fn pixel_tool(id: &str, constants: &str, params: &str, wgsl: &str) -> Result<ToolDef, String> {
    let manifest =
        format!("{constants}\n[kind]\ntype = \"pixel\"\nwgsl = \"pixel.wgsl\"\n{params}");
    package(id, &manifest, &[("pixel.wgsl", wgsl)]).map_err(|e| e.to_string())
}

const UNCHANGED: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";

fn brightening_when_film_like(id: &str, options: &[&str], times: f32) -> ToolDef {
    let wgsl = format!(
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {{ \
         return select(px, vec4f(px.rgb * {times:?}, px.a), p.color_mode == COLOR_MODE_FILM_LIKE); }}"
    );
    let params = param("color_mode", &enum_kind(options));
    pixel_tool(id, "", &params, &wgsl).unwrap()
}

#[test]
fn wgsl_knows_the_index_of_each_enum_option_at_the_top_level_and_in_a_struct() {
    let params = [
        param("color_mode", &enum_kind(&["neutral", "film_like"])),
        struct_param(
            "crop",
            "orientation",
            &enum_kind(&["portrait", "landscape"]),
        ),
    ]
    .concat();
    let wgsl = "const_assert COLOR_MODE_NEUTRAL == 0u && COLOR_MODE_FILM_LIKE == 1u;\n\
         const_assert CROP_ORIENTATION_PORTRAIT == 0u && CROP_ORIENTATION_LANDSCAPE == 1u;\n\
         fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { \
         return select(px, px.bgra, p.crop.orientation == CROP_ORIENTATION_LANDSCAPE); }";
    ValidatedTool::new(pixel_tool("test.enums", "", &params, wgsl).unwrap()).unwrap();
}

#[test]
fn an_enum_option_shares_its_name_with_no_other_constant() {
    let mode = param("mode", &enum_kind(&["soft", "hard"]));
    assert_refused_naming(
        pixel_tool("test.a", "[constants]\nMODE_HARD = 4", &mode, UNCHANGED),
        &[
            "constant `MODE_HARD` is declared twice in WGSL",
            "tool.toml's `[constants]`",
            "option `hard` of enum param `mode`",
        ],
    );
    let of_the_pass = "constants = { MODE_SOFT = 1, COMPONENT = 0 }";
    let manifest = format!("{}{mode}", two_components(of_the_pass, of_the_pass));
    assert_refused_naming(
        loaded("test.b", &manifest),
        &[
            "`MODE_SOFT`",
            "option `soft` of enum param `mode`",
            "the `constants` of pass `first`",
        ],
    );
    let two_params = [
        struct_param("grain", "size", &enum_kind(&["fine"])),
        param("grain_size", &enum_kind(&["fine"])),
    ]
    .concat();
    assert_refused_naming(
        pixel_tool("test.c", "", &two_params, UNCHANGED),
        &[
            "`GRAIN_SIZE_FINE`",
            "option `fine` of enum param `grain.size`",
            "option `fine` of enum param `grain_size`",
        ],
    );
}

#[test]
fn two_tools_with_an_enum_of_one_name_still_run_in_one_dispatch_with_their_own_indices() {
    let tools = [
        brightening_when_film_like("test.last", &["neutral", "film_like"], 2.0),
        brightening_when_film_like("test.first", &["film_like", "neutral"], 4.0),
    ];
    let dispatches_of_one = (Editing::with_each("one-enum", &tools[..1]).exported().1).dispatches;
    let mut both = Editing::with_each("two-enums", &tools);
    let assert_brightened = |editing: &Editing, times: f32| {
        let (pixels, stats) = editing.exported();
        assert_eq!(
            stats.dispatches, dispatches_of_one,
            "the two tools are fused"
        );
        let [r, g, b] = source_px(0, 0).map(|light| light * times);
        assert_same_pixels(&pixels[..1], &[[r, g, b, 1.0]], &format!("{times} times"));
    };
    let option = |key: &str| prism_core::params::ParamValue::Enum(key.into());
    assert_brightened(&both, 4.0);
    both.set(0, "color_mode", option("film_like"));
    assert_brightened(&both, 8.0);
    both.set(1, "color_mode", option("neutral"));
    assert_brightened(&both, 2.0);
}
