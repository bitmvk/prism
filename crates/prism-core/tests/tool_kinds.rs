use prism_core::geom::{Rect, Size};
use prism_core::package::PackageError;
use prism_core::tool::{Caller, Ctx, ReachPx, ToolDef};
use prism_core::{DeviceLimits, RegisterError, Registry};
use std::sync::Arc;

fn package(kind: &str, extra_params: &str, files: &[(&str, &str)]) -> ToolDef {
    try_package("mask", kind, extra_params, files).unwrap()
}

fn try_package(
    output: &str,
    kind: &str,
    extra_params: &str,
    files: &[(&str, &str)],
) -> Result<ToolDef, PackageError> {
    let toml = prism_core::package::in_this_package_format(&format!(
        "id = \"user.kind\"\nversion = 1\nname = \"Kind\"\nicon = \"icon.svg\"\noutput = \"{output}\"\n\n\
         [[params]]\nkey = \"strokes\"\nlabel = \"Strokes\"\nkind = \"strokes\"\n{extra_params}\n[kind]\n{kind}"
    ));
    let mut all: Vec<(&str, &str)> = vec![("tool.toml", &toml), ("icon.svg", "<svg/>")];
    all.extend_from_slice(files);
    ToolDef::from_files(&|n| {
        all.iter()
            .find(|(f, _)| *f == n)
            .map(|(_, b)| b.as_bytes().to_vec())
    })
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
    let builds_on =
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return core_dab_base(); }";
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(BRUSH, "", &[("shader.wgsl", builds_on)]))
        .unwrap();
}

#[test]
fn a_brush_reads_the_image_under_its_dabs_only_when_image_when_names_what_turns_that_on() {
    let reads = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { \
                 return core_dab_base() * textureLoad(core_input, vec2i(0), 0).r; }";
    let msg = refusal(package(BRUSH, "", &[("shader.wgsl", reads)]));
    assert!(msg.contains("unless `image_when`"), "{msg}");
    let follow =
        "[[params]]\nkey = \"follow\"\nlabel = \"Follow\"\nkind = { bool = { default = false } }\n";
    let reads_when_following = format!("{BRUSH}image_when = [\"follow\"]\n");
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(
            &reads_when_following,
            follow,
            &[("shader.wgsl", reads)],
        ))
        .unwrap();
}

#[test]
fn a_brush_that_looks_under_each_dab_once_reads_what_it_found_while_image_when_holds() {
    let reads_what_nothing_found = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { \
                                    return core_dab_base() * core_image_under_dab(0u).r; }";
    let msg = refusal(package(
        BRUSH,
        "",
        &[("shader.wgsl", reads_what_nothing_found)],
    ));
    assert!(msg.contains("defines `fn image_under_dab"), "{msg}");

    let looks =
        "fn image_under_dab(dab: CoreDab, p: Params) -> vec4f { return vec4f(dab.radius); }";
    let never_reads = format!(
        "{looks}\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {{ return core_dab_base(); }}"
    );
    let msg = refusal(package(BRUSH, "", &[("shader.wgsl", &never_reads)]));
    assert!(msg.contains("never calls `core_image_under_dab`"), "{msg}");

    let looks_and_reads = format!("{looks}\n{reads_what_nothing_found}");
    let msg = refusal(package(BRUSH, "", &[("shader.wgsl", &looks_and_reads)]));
    assert!(
        msg.contains("runs only while the brush reads the image"),
        "{msg}"
    );

    let follow =
        "[[params]]\nkey = \"follow\"\nlabel = \"Follow\"\nkind = { bool = { default = false } }\n";
    let looks_when_following = format!("{BRUSH}image_when = [\"follow\"]\n");
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(
            &looks_when_following,
            follow,
            &[("shader.wgsl", &looks_and_reads)],
        ))
        .unwrap();
}

#[test]
fn a_brush_names_its_strokes_param_and_a_second_one_is_fine() {
    let second = "[[params]]\nkey = \"more\"\nlabel = \"More\"\nkind = \"strokes\"\n";
    let builds_on =
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return core_dab_base(); }";
    let def = package(BRUSH, second, &[("shader.wgsl", builds_on)]);
    Registry::new(DeviceLimits::MOBILE).add_tool(def).unwrap();
    let toml_err = std::panic::catch_unwind(|| {
        package(
            "type = \"brush\"\nwgsl = \"shader.wgsl\"\nstrokes = \"missing\"\n",
            "",
            &[("shader.wgsl", builds_on)],
        )
    });
    assert!(
        toml_err.is_err(),
        "a brush naming no strokes param does not load"
    );
}

const ONE_PASS: &str =
    "fn run(ctx: PassCtx, p: Params) -> f32 { return textureLoad(core_input, ctx.px, 0).r; }";

#[test]
fn a_filter_names_its_output_texture() {
    let kind = "type = \"filter\"\noutput = \"result\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n\
                writes = { name = \"elsewhere\", format = \"r32f\" }\n";
    let msg = refusal(package(kind, "", &[("p.wgsl", ONE_PASS)]));
    assert!(msg.contains("no pass writes `result`"), "{msg}");
    let named = kind.replace("elsewhere", "result");
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(&named, "", &[("p.wgsl", ONE_PASS)]))
        .unwrap();
}

#[test]
fn a_run_that_returns_a_scalar_behind_an_alias_still_assembles() {
    let kind = "type = \"filter\"\noutput = \"result\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n\
                writes = { name = \"result\", format = \"r32f\" }\n";
    let aliased = format!(
        "alias Coverage = f32;\n{}",
        ONE_PASS.replace(
            "fn run(ctx: PassCtx, p: Params) -> f32",
            "fn run (ctx: PassCtx, p: Params) -> Coverage"
        )
    );
    assert!(aliased.contains("-> Coverage"));
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(kind, "", &[("p.wgsl", &aliased)]))
        .unwrap();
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
    let undeclared = Registry::new(DeviceLimits::MOBILE).add_tool(package(
        &kind(""),
        "",
        &[("p.wgsl", raw_text)],
    ));
    assert!(
        matches!(undeclared, Err(RegisterError::Shader { .. })),
        "a run pass may not declare an entry point"
    );
    let declared = package(
        &kind("raw = \"every_texel\"\n"),
        "",
        &[("p.wgsl", raw_text)],
    );
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(declared)
        .unwrap();
    let run_declared_raw = Registry::new(DeviceLimits::MOBILE).add_tool(package(
        &kind("raw = \"every_texel\"\n"),
        "",
        &[("p.wgsl", ONE_PASS)],
    ));
    assert!(
        matches!(run_declared_raw, Err(RegisterError::Shader { .. })),
        "a raw pass declares `main`"
    );
}

const LENGTH_PARAMS: &str = "[[params]]\nkey = \"radius\"\nlabel = \"Radius\"\n\
     kind = { float = { default = 0.0, min = 0.0, max = 10.0, unit = \"source_pixels\" } }\n\
     [[params]]\nkey = \"amount\"\nlabel = \"Amount\"\nkind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } }\n";

fn two_reaching_passes(first_reach: &str) -> String {
    format!(
        "type = \"filter\"\noutput = \"out\"\n\n\
         [[kind.passes]]\nname = \"wide\"\nwgsl = \"p.wgsl\"\nwhen = [\"radius\"]\nreach = {first_reach}\n\
         writes = {{ name = \"unused\", format = \"r32f\" }}\n\n\
         [[kind.passes]]\nname = \"out\"\nwgsl = \"p.wgsl\"\nreach = {{ source_px = 4 }}\n\
         writes = {{ name = \"out\", format = \"r32f\" }}\n"
    )
}

fn reaching_pass(name: &str, reach: &str, extra: &str, writes: &str) -> String {
    format!(
        "[[kind.passes]]\nname = \"{name}\"\nwgsl = \"p.wgsl\"\nreach = {reach}\n{extra}\
         writes = {{ name = \"{writes}\", format = \"r32f\" }}\n\n"
    )
}

fn filter_of(passes: &[String]) -> ToolDef {
    package(
        &format!("type = \"filter\"\noutput = \"out\"\n\n{}", passes.concat()),
        LENGTH_PARAMS,
        &[("p.wgsl", ONE_PASS)],
    )
}

#[test]
fn a_tools_reach_is_its_farthest_chain_of_reads_per_axis_in_render_px() {
    let def = filter_of(&[
        reaching_pass(
            "across",
            "{ param = \"radius\", times = 2.0, render_px = 1, along = \"x\" }",
            "when = [\"radius\"]\n",
            "across",
        ),
        reaching_pass("unread", "{ render_px = 10 }", "", "unread"),
        reaching_pass("down", "{ render_px = 3, along = \"y\" }", "", "down"),
        reaching_pass(
            "out",
            "{ source_px = 4 }",
            "reads = [\"across\", \"down\"]\n",
            "out",
        ),
    ]);
    let half = Ctx::new(0.5, Size::new(100, 100), Rect::default());
    let p = def.default_params();
    assert_eq!(
        def.reach(Caller::Plan, &p, &half).unwrap(),
        ReachPx { x: 2, y: 3 + 2 },
        "4 source px at half size on top of the 3 px `down` reaches; the skipped and unread passes add nothing"
    );
    let wide = p.with("radius", 3.0f32);
    assert_eq!(
        def.reach(Caller::Plan, &wide, &half).unwrap(),
        ReachPx {
            x: 1 + 3 + 2,
            y: 3 + 2
        },
        "parallel reads reach as far as the farther one along each axis, not their sum"
    );
}

#[test]
fn a_skipped_pass_reaches_as_far_as_its_fallback() {
    let def = filter_of(&[
        reaching_pass("down", "{ render_px = 3, along = \"y\" }", "", "down"),
        reaching_pass(
            "across",
            "{ render_px = 5, along = \"x\" }",
            "when = [\"radius\"]\nfallback = \"down\"\nreads = [\"down\"]\n",
            "across",
        ),
        reaching_pass("out", "{ render_px = 0 }", "reads = [\"across\"]\n", "out"),
    ]);
    let full = Ctx::new(1.0, Size::new(100, 100), Rect::default());
    let p = def.default_params();
    assert_eq!(
        def.reach(Caller::Plan, &p, &full).unwrap(),
        ReachPx { x: 0, y: 3 }
    );
    assert_eq!(
        def.reach(Caller::Plan, &p.with("radius", 1.0f32), &full)
            .unwrap(),
        ReachPx { x: 5, y: 3 }
    );
}

#[test]
fn a_reach_param_is_a_length_in_source_pixels() {
    let e = try_package(
        "mask",
        &two_reaching_passes("{ param = \"amount\" }"),
        LENGTH_PARAMS,
        &[("p.wgsl", ONE_PASS)],
    )
    .expect_err("a unitless param is not a reach");
    assert!(
        e.to_string().contains("not a float in `source_pixels`"),
        "{e}"
    );
    let e = try_package(
        "mask",
        &two_reaching_passes("{ hook = true, render_px = 1 }"),
        LENGTH_PARAMS,
        &[("p.wgsl", ONE_PASS)],
    )
    .expect_err("a reach is from the hook or from terms");
    assert!(e.to_string().contains("takes no"), "{e}");
}

#[test]
fn a_reach_from_the_hook_needs_the_hook() {
    let def = package(
        &two_reaching_passes("{ hook = true }"),
        LENGTH_PARAMS,
        &[("p.wgsl", ONE_PASS)],
    );
    let msg = refusal(def);
    assert!(
        msg.contains("pass `wide` takes its `reach` from the hook"),
        "{msg}"
    );
}

const IMAGE_PASS: &str =
    "fn run(ctx: PassCtx, p: Params) -> vec4f { return textureLoad(core_input, ctx.px, 0); }";
const IMAGE_POST: &str = "fn run(ctx: PassCtx, p: Params, t0: texture_2d<f32>) -> vec4f { return textureLoad(t0, ctx.px, 0); }";
const IMAGE_PIXEL: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }";

fn shortcut(stage: &str, post: &str) -> Result<ToolDef, PackageError> {
    let kind = format!(
        "type = \"filter\"\noutput = \"out\"\npixel = {{ wgsl = \"pixel.wgsl\", covers = [\"post\"] }}\n\n\
         [[kind.passes]]\nname = \"stage\"\nwgsl = \"stage.wgsl\"\n{stage}\
         writes = {{ name = \"s1\", format = \"rgba32f\" }}\n\n\
         [[kind.passes]]\nname = \"post\"\nwgsl = \"post.wgsl\"\nreads = [\"s1\"]\n{post}\
         writes = {{ name = \"out\", format = \"rgba32f\" }}\n"
    );
    try_package(
        "image",
        &kind,
        LENGTH_PARAMS,
        &[
            ("stage.wgsl", IMAGE_PASS),
            ("post.wgsl", IMAGE_POST),
            ("pixel.wgsl", IMAGE_PIXEL),
        ],
    )
}

#[test]
fn the_pixel_shader_runs_exactly_when_no_pass_it_does_not_cover_would() {
    let def = shortcut(
        "when = [\"radius\"]\nfallback = \"input\"\n",
        "when = [\"amount\"]\nfallback = \"s1\"\n",
    )
    .unwrap();
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(def.clone())
        .unwrap();
    let p = def.default_params();
    let ctx = Ctx::new(1.0, Size::new(100, 100), Rect::default());
    let takes_the_shortcut = |p: &prism_core::Params| {
        def.uses_pixel_fast_path(&def.plan_passes(Caller::Plan, p, &ctx).unwrap())
    };
    assert!(takes_the_shortcut(&p));
    assert!(
        takes_the_shortcut(&p.clone().with("amount", 0.5f32)),
        "the pixel shader covers `post`"
    );
    assert!(
        !takes_the_shortcut(&p.with("radius", 1.0f32)),
        "`stage` runs, and the pixel shader does not cover it"
    );
}

#[test]
fn registration_refuses_a_pixel_shader_the_passes_cannot_be_related_to() {
    let refused = |stage: &str, post: &str| refusal(shortcut(stage, post).unwrap());
    let always = refused("fallback = \"input\"\n", "");
    assert!(always.contains("pass `stage` always runs"), "{always}");
    let unmade = refused("when = [\"radius\"]\n", "when = [\"radius\"]\n");
    assert!(
        unmade.contains("reads `s1`, which an uncovered pass makes"),
        "{unmade}"
    );
    let reaching = refused(
        "when = [\"radius\"]\nfallback = \"input\"\n",
        "reach = { render_px = 1 }\n",
    );
    assert!(reaching.contains("can have no `reach`"), "{reaching}");
}

const PIXEL: &str = "type = \"pixel\"\nwgsl = \"shader.wgsl\"\n";
const PASS_THROUGH: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return 1.0; }";

fn with_steps(version: u32, steps_from: &[u32]) -> ToolDef {
    let mut def = package(PIXEL, "", &[("shader.wgsl", PASS_THROUGH)]);
    def.version = version;
    if !steps_from.is_empty() {
        def.callbacks.set_migrate(prism_core::tool::Migrations {
            steps_from: steps_from.iter().copied().collect(),
            run: std::sync::Arc::new(|_, p| Ok(p)),
        });
    }
    def
}

#[test]
fn a_version_above_one_needs_a_migration_step_from_each_earlier_version() {
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(with_steps(1, &[]))
        .unwrap();
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(with_steps(3, &[1, 2]))
        .unwrap();
    let msg = refusal(with_steps(3, &[2]));
    assert!(msg.contains("none starts from 1"), "{msg}");
    let msg = refusal(with_steps(2, &[]));
    assert!(msg.contains("none starts from 1"), "{msg}");
    let msg = refusal(with_steps(2, &[1, 2]));
    assert!(msg.contains("step from version 2"), "{msg}");
    let msg = refusal(with_steps(0, &[]));
    assert!(msg.contains("starts at 1"), "{msg}");
}

#[test]
fn every_registry_holds_the_core_bitmap_mask_and_no_package_takes_a_core_id() {
    let reg = Registry::new(DeviceLimits::MOBILE);
    assert_eq!(reg.bitmap_mask().id.0, prism_core::registry::BITMAP_MASK);
    let mut impostor = package(PIXEL, "", &[("shader.wgsl", PASS_THROUGH)]);
    impostor.id = prism_core::ToolId::new(prism_core::registry::BITMAP_MASK);
    let msg = refusal(impostor.clone());
    assert!(
        msg.contains("belong to the tools the app defines itself"),
        "{msg}"
    );
    let mut reg = reg;
    assert!(reg.replace_tool(impostor).is_err());
}

#[test]
fn only_a_tool_reading_the_mosaic_may_include_its_raw_noise() {
    let one_pass = "type = \"filter\"\noutput = \"out\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n\
                    writes = { name = \"out\", format = \"r32f\" }\n";
    let calls_the_noise =
        "fn run(ctx: PassCtx, p: Params) -> f32 { return core_raw_noise(0u).shot_gain; }";
    let included = format!("#include \"core/raw_noise.wgsl\"\n{calls_the_noise}");
    let refused = Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(one_pass, "", &[("p.wgsl", &included)]))
        .expect_err("a mask tool may not include the raw noise");
    assert!(
        refused
            .to_string()
            .contains("only `input = \"mosaic\"` tools may include it"),
        "{refused}"
    );
    let unresolved = Registry::new(DeviceLimits::MOBILE)
        .add_tool(package(one_pass, "", &[("p.wgsl", calls_the_noise)]))
        .expect_err("the prelude holds no raw noise");
    assert!(
        matches!(&unresolved, RegisterError::Shader { unresolved_name: Some(n), .. } if n == "core_raw_noise"),
        "{unresolved}"
    );
}

#[test]
fn only_a_shader_that_is_given_the_probe_may_read_it() {
    const READS_IT_ON_LINE_2: &str = "\n    let probed = core_probe();\n    ";
    const READS_A_LENGTH_ON_LINE_2: &str = "\n    let probed = core_probe_len();\n    ";
    const READS_DATA_ON_LINE_2: &str = "\n    let probed = core_probe_data(0u);\n    ";
    let added = |output: &str, input: &str, kind: &str, files: &[(&str, &str)]| {
        let toml = prism_core::package::in_this_package_format(&format!(
            "id = \"user.kind\"\nversion = 1\nname = \"Kind\"\nicon = \"icon.svg\"\n\
             output = \"{output}\"\ninput = \"{input}\"\n\n\
             [[params]]\nkey = \"strokes\"\nlabel = \"Strokes\"\nkind = \"strokes\"\n\n[kind]\n{kind}"
        ));
        let mut all: Vec<(&str, &str)> = vec![("tool.toml", &toml), ("icon.svg", "<svg/>")];
        all.extend_from_slice(files);
        let mut def = ToolDef::from_files(&|name| {
            (all.iter().find(|(file, _)| *file == name)).map(|(_, text)| text.as_bytes().to_vec())
        })
        .unwrap();
        if kind.contains("geometry") {
            (def.callbacks).set_inverse(Arc::new(|_, _, _| Ok(Arc::new(|_, at| Ok(at.to_vec())))));
        }
        Registry::new(DeviceLimits::MOBILE).add_tool(def)
    };
    let pixel_file = "type = \"pixel\"\nwgsl = \"s.wgsl\"\n";
    let geometry = "type = \"geometry\"\nwgsl = \"s.wgsl\"\n";
    let brush = "type = \"brush\"\nwgsl = \"s.wgsl\"\nstrokes = \"strokes\"\n";
    let passes = |head: &str, wgsl: &str, format: &str| {
        format!(
            "{head}output = \"out\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"{wgsl}\"\n\
             writes = {{ name = \"out\", format = \"{format}\" }}\n"
        )
    };
    let filter = "type = \"filter\"\n";
    let demosaic = "type = \"demosaic\"\npatterns = [[2, 2]]\n";
    let with_a_pixel_shortcut =
        "type = \"filter\"\npixel = { wgsl = \"s.wgsl\", covers = [\"p\"] }\n";
    let image_pass = "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(0.0); }";
    let apply = |reads: &str, value: &str| {
        format!(
            "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> {value} {{{reads}return {value}(px.x); }}"
        )
    };
    let run = |reads: &str, value: &str| {
        format!("fn run(ctx: PassCtx, p: Params) -> {value} {{{reads}return {value}(0.0); }}")
    };
    let inverse = format!(
        "fn inverse(at: vec2f, ctx: PixelCtx, p: Params) -> vec2f {{{READS_IT_ON_LINE_2}return at; }}"
    );
    let paint = format!(
        "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {{{READS_IT_ON_LINE_2}return core_dab_base(); }}"
    );

    let refused = [
        (
            "image",
            "rgb",
            pixel_file.to_string(),
            apply(READS_IT_ON_LINE_2, "vec4f"),
        ),
        (
            "mask",
            "rgb",
            pixel_file.to_string(),
            apply(READS_A_LENGTH_ON_LINE_2, "f32"),
        ),
        ("image", "rgb", geometry.to_string(), inverse),
        ("mask", "rgb", brush.to_string(), paint),
        (
            "mask",
            "rgb",
            passes(filter, "s.wgsl", "r32f"),
            run(READS_DATA_ON_LINE_2, "f32"),
        ),
        (
            "image",
            "mosaic",
            passes(demosaic, "s.wgsl", "rgba32f"),
            run(READS_IT_ON_LINE_2, "vec4f"),
        ),
        (
            "image",
            "rgb",
            passes(with_a_pixel_shortcut, "p.wgsl", "rgba32f"),
            apply(READS_IT_ON_LINE_2, "vec4f"),
        ),
    ];
    for (output, input, kind, shader) in &refused {
        let files = [("s.wgsl", shader.as_str()), ("p.wgsl", image_pass)];
        let msg = match added(output, input, kind, &files) {
            Err(e @ RegisterError::Shader { .. }) => e.to_string(),
            other => panic!("{kind} was given no probe to read: {other:?}"),
        };
        assert!(msg.contains("s.wgsl:2: `core_probe"), "{kind}: {msg}");
        assert!(
            msg.contains("the passes of a filter that writes an image"),
            "{msg}"
        );
    }

    let reads_all =
        "\n    let probed = core_probe().x + f32(core_probe_len()) + core_probe_data(0u);\n    ";
    let given = [
        (
            "rgb",
            passes(filter, "s.wgsl", "rgba32f"),
            run(reads_all, "vec4f"),
        ),
        ("mosaic", pixel_file.to_string(), apply(reads_all, "vec4f")),
    ];
    for (input, kind, shader) in &given {
        added("image", input, kind, &[("s.wgsl", shader)]).unwrap();
    }
}

#[test]
fn only_a_mask_source_may_say_its_mask_is_a_matte() {
    let one_pass = |output: &str| {
        let format = if output == "mask" { "r32f" } else { "rgba32f" };
        format!(
            "type = \"filter\"\noutput = \"out\"\n\n[[kind.passes]]\nname = \"p\"\nwgsl = \"p.wgsl\"\n\
             writes = {{ name = \"out\", format = \"{format}\" }}\n"
        )
    };
    let matte = |output: &str| {
        let toml = prism_core::package::in_this_package_format(&format!(
            "id = \"user.matte\"\nversion = 1\nname = \"Matte\"\nicon = \"icon.svg\"\n\
             output = \"{output}\"\nmatte = true\n\n[kind]\n{}",
            one_pass(output)
        ));
        let files: Vec<(&str, &str)> = vec![
            ("tool.toml", &toml),
            ("icon.svg", "<svg/>"),
            ("p.wgsl", ONE_PASS),
        ];
        let def = ToolDef::from_files(&|n| {
            (files.iter().find(|(f, _)| *f == n)).map(|(_, b)| b.as_bytes().to_vec())
        })
        .unwrap();
        assert!(def.matte, "`matte = true` reaches the definition");
        Registry::new(DeviceLimits::MOBILE).add_tool(def)
    };
    matte("mask").expect("a mask source may be a matte");
    let image = matte("image").expect_err("an image is no matte");
    assert!(
        image
            .to_string()
            .contains("`matte = true` is for mask sources"),
        "{image}"
    );
}
