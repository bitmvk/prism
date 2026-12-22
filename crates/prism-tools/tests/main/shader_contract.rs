use crate::common;

use common::*;
use prism_core::RenderScale;
use prism_core::edit::{Combine, EditRecord, InstanceId, StackEntry};
use prism_core::io::Cfa;
use prism_core::render::{Coverage, Render};
use prism_core::tool::{Blob, BlobData, PassForm, PassWrites, ToolDef, ToolKind};
use prism_core::{DeviceLimits, Engine, Registry, RenderRequest, Size, ToolId};

const RAW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_passes");

fn with_raw_passes(
    tool: &str,
    dir: &str,
    id: &str,
    passes: &[&str],
    replaced_form: PassForm,
) -> ToolDef {
    let reg = registry();
    let mut def = reg.tool(&ToolId::new(tool)).unwrap().clone();
    def.id = ToolId::new(id);
    let graph = match &mut def.kind {
        ToolKind::Filter(g) => g,
        ToolKind::Demosaic(d) => &mut d.graph,
        _ => panic!("{tool} has no passes"),
    };
    for file in passes {
        let raw = std::fs::read_to_string(format!("{RAW}/{dir}/{file}")).unwrap();
        let pass = (graph.passes.iter_mut())
            .find(|p| p.name == file.trim_end_matches(".wgsl"))
            .unwrap_or_else(|| panic!("{tool} has no pass for {file}"));
        assert_eq!(
            pass.form, replaced_form,
            "{file} is replaced from the form it ships in"
        );
        pass.wgsl = raw;
        pass.form = PassForm::Raw(PassWrites::EveryTexel);
    }
    def
}

fn engine_with(extra: Vec<ToolDef>) -> Engine {
    let mut reg = registry();
    for d in extra {
        reg.add_tool(d).unwrap_or_else(|e| panic!("{e}"));
    }
    prism_core::engine::KeyedEngine::new(gpu(), reg).engine
}

fn renders_alike(eng: &Engine, name: &str, build: &dyn Fn(&mut EditRecord, &str)) {
    let mut a = pattern_record(eng, &format!("{name}-new"));
    build(&mut a, "builtin");
    let mut b = pattern_record(eng, &format!("{name}-raw"));
    build(&mut b, "test");
    let d = max_diff(&render(eng, &a), &render(eng, &b));
    assert!(d <= FLOAT_TOL, "{name}: {d}");
}

#[test]
fn tiled_sharpen_renders_like_its_per_tap_original() {
    let eng = engine_with(vec![with_raw_passes(
        "bitmvk.sharpen",
        "sharpen",
        "test.raw_sharpen",
        &["base_h.wgsl", "base_v.wgsl"],
        PassForm::Raw(PassWrites::EveryTexel),
    )]);
    renders_alike(&eng, "sharpen", &|rec, ns| {
        let tool = if ns == "builtin" {
            "bitmvk.sharpen"
        } else {
            "test.raw_sharpen"
        };
        push(&eng, rec, tool, |p| {
            p.set("amount", 200.0f32);
            p.set("radius", 2.5f32);
            p.set("noise", 5.0f32);
        });
    });
}

#[test]
fn run_form_passes_render_like_their_raw_originals() {
    let eng = engine_with(vec![
        with_raw_passes(
            "bitmvk.presence",
            "presence",
            "test.raw_presence",
            &["clarity_smooth_h.wgsl"],
            PassForm::Run,
        ),
        with_raw_passes(
            "bitmvk.demosaic.bilinear",
            "demosaic/bilinear",
            "test.raw_bilinear",
            &["main.wgsl"],
            PassForm::Run,
        ),
    ]);
    let both = |name: &str, build: &dyn Fn(&mut EditRecord, &str)| renders_alike(&eng, name, build);
    both("presence", &|rec, ns| {
        let tool = if ns == "builtin" {
            "bitmvk.presence"
        } else {
            "test.raw_presence"
        };
        push(&eng, rec, tool, |p| {
            set_field(p, "presence", "clarity", 70.0f32)
        });
    });
    let mosaic = |name: &str, tool: &str| {
        let cfa = Cfa::bayer("RGGB");
        let data = (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .map(|(x, y)| {
                [x as f32 / W as f32, y as f32 / H as f32, 0.3][cfa.color_at(x, y) as usize]
            })
            .collect();
        let mut rec = add_photo(&eng, mosaic_texels_source(name, Size::new(W, H), cfa, data));
        eng.set_demosaic(&mut rec, &ToolId::new(tool)).unwrap();
        render(&eng, &rec)
    };
    let d = max_diff(
        &mosaic("bayer-new", "bitmvk.demosaic.bilinear"),
        &mosaic("bayer-raw", "test.raw_bilinear"),
    );
    assert!(d <= FLOAT_TOL, "bilinear: {d}");
}

fn subject_mask(
    eng: &Engine,
    rec: &mut EditRecord,
    tool: &str,
    f: impl FnOnce(&mut prism_core::Params),
) {
    let src = inst(eng, rec, tool, f);
    let src_id = src.id();
    let boost = inst(eng, rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 1.0f32)
    });
    let ms = masked(
        rec,
        "subject",
        vec![layer(src, Combine::Add)],
        vec![StackEntry::Tool(boost)],
    );
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(ms))
    });
    let (bw, bh) = (32, 24);
    let disk: Vec<f32> = (0..bh)
        .flat_map(|y| (0..bw).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (dx, dy) = (x as f32 - 16.0, y as f32 - 12.0);
            ((dx * dx + dy * dy).sqrt() < 8.0) as u32 as f32
        })
        .collect();
    let def = eng.registry().tool(&ToolId::new(tool)).unwrap().clone();
    rec.edit(eng.registry(), |rec| {
        rec.set_baked(
            &def,
            src_id,
            Vec::new(),
            prism_core::tool::Recorded::reading_everything(vec![(
                "bitmap".into(),
                Blob {
                    width: bw,
                    height: bh,
                    channels: 1,
                    data: BlobData::u8_from(&disk),
                },
            )]),
        )
        .unwrap()
    });
}

fn stress(
    on: bool,
) -> (
    prism_core::render::Pixels<prism_core::render::EncodedIn>,
    Vec<f32>,
) {
    let eng = engine();
    eng.set_loop_budget(on);
    stressed(&eng)
}

fn stressed(
    eng: &Engine,
) -> (
    prism_core::render::Pixels<prism_core::render::EncodedIn>,
    Vec<f32>,
) {
    let mut rec = pattern_record(eng, "stress");
    push(eng, &mut rec, "bitmvk.tone", |p| {
        set_field(p, "tone", "exposure", 0.3f32)
    });
    push(eng, &mut rec, "bitmvk.presence", |p| {
        set_field(p, "presence", "texture", 100.0f32);
        set_field(p, "presence", "clarity", 100.0f32);
        set_field(p, "presence", "dehaze", 100.0f32);
    });
    push(eng, &mut rec, "bitmvk.grain", |p| p.set("amount", 50.0f32));
    push(eng, &mut rec, "bitmvk.sharpen", |p| {
        p.set("amount", 300.0f32);
        p.set("radius", 3.0f32);
    });
    push(eng, &mut rec, "bitmvk.geometry", |p| {
        set_field(p, "geometry", "rotate", 7.0f32)
    });
    subject_mask(eng, &mut rec, "bitmvk.mask.subject", |p| {
        p.set("feather", 50.0f32)
    });
    let feather = inst(eng, &mut rec, "bitmvk.mask.feather", |p| {
        p.set("radius", 200.0f32)
    });
    let ms_id: InstanceId = rec.stack().last().unwrap().id();
    rec.edit(eng.registry(), |rec| {
        rec.find_mask_stack_mut(ms_id)
            .unwrap()
            .mask
            .modifiers
            .push(feather)
    });
    let img = render(eng, &rec);
    let ((_, mask), _) = eng
        .render(
            &rec,
            &Render::preview(
                RenderRequest::full(RenderScale::SOURCE),
                prism_core::render::NEVER_STALE,
            ),
            Coverage(ms_id),
        )
        .unwrap();
    (img, mask)
}

fn claims_every_texel(def: &&ToolDef) -> bool {
    let passes = match &def.kind {
        ToolKind::Filter(g) => &g.passes,
        ToolKind::Demosaic(d) => &d.graph.passes,
        _ => return false,
    };
    passes
        .iter()
        .any(|p| p.form == PassForm::Raw(PassWrites::EveryTexel))
}

const EVERY_TEXEL_CLAIMANTS_RENDERED: [&str; 4] = [
    "bitmvk.mask.feather",
    "bitmvk.mask.subject",
    "bitmvk.presence",
    "bitmvk.sharpen",
];

#[test]
fn builtin_raw_passes_claiming_every_texel_leave_no_marker_behind() {
    let mut claimants: Vec<String> = registry()
        .tools()
        .filter(claims_every_texel)
        .map(|d| d.id.0.clone())
        .collect();
    claimants.sort();
    assert_eq!(
        claimants, EVERY_TEXEL_CLAIMANTS_RENDERED,
        "every claimant is rendered below"
    );
    let filled_with = |marker: f32| {
        let eng = engine();
        eng.fill_every_texel_raw_outputs_with(marker);
        stressed(&eng)
    };
    let (img, mask) = filled_with(0.0);
    for marker in [1000.0, -1000.0] {
        let (img_m, mask_m) = filled_with(marker);
        assert!(
            max_diff(&img, &img_m) <= FLOAT_TOL,
            "marker {marker} reached the image"
        );
        let mask_diff = mask
            .iter()
            .zip(&mask_m)
            .map(|(a, b)| (a - b).abs())
            .fold(0.0, f32::max);
        assert!(
            mask_diff <= FLOAT_TOL,
            "marker {marker} reached the mask: {mask_diff}"
        );
    }
}

#[test]
fn budget_keeps_builtins() {
    let (img_on, mask_on) = stress(true);
    let (img_off, mask_off) = stress(false);
    let d = max_diff(&img_on, &img_off);
    assert!(d <= FLOAT_TOL, "image: {d}");
    let m = (mask_on.iter().zip(&mask_off))
        .map(|(a, b)| (a - b).abs())
        .fold(0.0, f32::max);
    assert!(m <= FLOAT_TOL, "mask: {m}");
}

fn runaway(budget: Option<u32>) -> ToolDef {
    let toml = prism_core::package::in_this_package_format(&format!(
        "id = \"test.runaway\"\nversion = 1\nname = \"Runaway\"\nicon = \"icon.svg\"\n{}\
         [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n",
        budget
            .map(|b| format!("loop_budget = {b}\n"))
            .unwrap_or_default()
    ));
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {\n\
                  \x20   var n = 0.0;\n\
                  \x20   loop { n += 1.0; }\n\
                  \x20   return vec4f(vec3f(n / 1000.0), 1.0);\n}\n";
    let files = [
        ("tool.toml", toml),
        ("icon.svg", "<svg/>".to_string()),
        ("shader.wgsl", shader.to_string()),
    ];
    ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, t)| t.clone().into_bytes())
    })
    .unwrap()
}

#[test]
fn budget_stops_a_runaway_loop_at_the_declared_count() {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.add_tool(runaway(Some(250))).unwrap();
    let eng = prism_core::engine::KeyedEngine::new(gpu(), reg).engine;
    let mut rec = flat_record(&eng, "runaway", 0.5);
    let output = prism_core::OutputTarget {
        space: prism_core::ColorSpace::builtin("linear-srgb").unwrap(),
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    let output = prism_core::OutputTarget {
        bit_depth: prism_core::BitDepth::F16,
        ..rec.output().clone()
    };
    rec.edit(eng.registry(), |r| r.set_output(output));
    push(&eng, &mut rec, "test.runaway", |_| {});
    let v = px(&render(&eng, &rec), 3, 3);
    assert!(v[..3].iter().all(|c| (c - 0.25).abs() < 1e-3), "{v:?}");
}

#[test]
fn loop_budget_is_capped() {
    let toml = prism_core::package::in_this_package_format(
        "id = \"t.x\"\nversion = 1\nname = \"X\"\nicon = \"i.svg\"\nloop_budget = 70000\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n",
    );
    let files = [
        ("tool.toml", toml.as_str()),
        ("i.svg", "<svg/>"),
        ("s.wgsl", ""),
    ];
    let e = ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, t)| t.as_bytes().to_vec())
    })
    .unwrap_err();
    assert!(e.to_string().contains("65536"), "{e}");
    assert_eq!(
        runaway(None).loop_budget,
        prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET
    );
}

fn refusal(shader: &str, extra: &[(&str, &str)]) -> String {
    let toml = prism_core::package::in_this_package_format(
        "id = \"test.bad\"\nversion = 1\nname = \"Bad\"\nicon = \"icon.svg\"\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n",
    );
    let mut files = vec![
        ("tool.toml", toml.as_str()),
        ("icon.svg", "<svg/>"),
        ("shader.wgsl", shader),
    ];
    files.extend_from_slice(extra);
    let def = match ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, t)| t.as_bytes().to_vec())
    }) {
        Ok(d) => d,
        Err(e) => return e.to_string(),
    };
    match Registry::new(DeviceLimits::MOBILE).add_tool(def) {
        Ok(()) => panic!("accepted:\n{shader}"),
        Err(e) => e.to_string(),
    }
}

const APPLY: &str = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }\n";

#[test]
fn shaders_outside_the_contract_are_refused() {
    let cases = [
        (
            format!("@group(1) @binding(5) var extra: texture_2d<f32>;\n{APPLY}"),
            "may not declare bindings",
        ),
        (
            format!("var<workgroup> scratch: array<f32, 64>;\n{APPLY}"),
            "only declare `var<private>`",
        ),
        (
            format!("{APPLY}@compute @workgroup_size(1) fn mine() {{}}\n"),
            "may not declare entry points",
        ),
        (
            format!("fn core_mine() -> f32 {{ return 1.0; }}\n{APPLY}"),
            "`core_mine`: names starting with `core_` are reserved",
        ),
        (
            format!("enable f16;\n{APPLY}"),
            "shader.wgsl:1: tool shaders may not use `enable`",
        ),
        (
            "// fine: core_globals\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {\n\
             \x20   return px * core_globals.scale;\n}\n"
                .to_string(),
            "shader.wgsl:3: `core_globals` is the app's",
        ),
        (
            format!(
                "fn f() -> PixelCtx {{ return core_internal_ctx(vec2i(0), vec2f(1.0)); }}\n{APPLY}"
            ),
            "`core_internal_ctx` is the app's",
        ),
    ];
    for (shader, want) in cases {
        let e = refusal(&shader, &[]);
        assert!(e.contains(want), "{shader}\n→ {e}");
    }
    let ok = format!("#include \"core/oklab.wgsl\"\n{APPLY}");
    let toml = prism_core::package::in_this_package_format(
        "id = \"test.ok\"\nversion = 1\nname = \"Ok\"\nicon = \"icon.svg\"\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n",
    );
    let files = [
        ("tool.toml", toml.as_str()),
        ("icon.svg", "<svg/>"),
        ("shader.wgsl", ok.as_str()),
    ];
    let def = ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, t)| t.as_bytes().to_vec())
    })
    .unwrap();
    Registry::new(DeviceLimits::MOBILE).add_tool(def).unwrap();
}

const RUN: &str = "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(p.gain); }\n";
const RAW_MAIN: &str = "@compute @workgroup_size(1) fn main() {}\n";

fn assert_every_kind_of_shader_refuses(declaration: &str, name: &str) {
    let want = format!("`{name}`: names starting with `core_` are reserved for the app");
    let refusals = [
        ("pixel", refusal(&format!("{declaration}\n{APPLY}"), &[])),
        (
            "run pass",
            filter(&format!("{declaration}\n{RUN}"), "", false).expect_err(declaration),
        ),
        (
            "raw pass",
            raw_filter(&format!("{declaration}\n{RAW_MAIN}")).expect_err(declaration),
        ),
    ];
    for (kind, refused) in refusals {
        assert!(
            refused.contains(&want),
            "{kind}: {declaration}\n→ {refused}"
        );
    }
}

#[test]
fn a_constant_without_a_type_may_not_take_a_name_of_the_app() {
    assert_every_kind_of_shader_refuses("const core_mine = 2.0;", "core_mine");
    assert_every_kind_of_shader_refuses("const\n  core_mine=vec2(1, 2);", "core_mine");
}

#[test]
fn an_alias_of_a_struct_may_not_take_a_name_of_the_app() {
    assert_every_kind_of_shader_refuses(
        "struct Mine { a: f32 }\nalias core_mine = Mine;",
        "core_mine",
    );
}

#[test]
fn an_alias_of_another_alias_may_not_take_a_name_of_the_app() {
    assert_every_kind_of_shader_refuses(
        "alias Weight = f32;\nalias core_mine = Weight;",
        "core_mine",
    );
}

#[test]
fn a_shader_may_not_declare_an_image_of_the_app_it_does_not_read() {
    assert_every_kind_of_shader_refuses("const core_mask: f32 = 1.0;", "core_mask");
    assert_every_kind_of_shader_refuses("fn core_coverage() {}", "core_coverage");
}

#[test]
fn a_raw_pass_may_not_name_a_function_like_the_entry_point_of_a_run_pass() {
    let refused = raw_filter(&format!("fn core_main() {{}}\n{RAW_MAIN}")).unwrap_err();
    assert!(
        refused.contains("`core_main`: names starting with `core_` are reserved for the app"),
        "{refused}"
    );
}

#[test]
fn a_name_of_the_app_inside_a_function_or_a_comment_is_no_declaration() {
    let inside = "// const core_mine = 1.0;\nstruct Mine { core_mine: f32 }\n\
                  fn mine() -> f32 { const core_mine = 2.0; return core_mine; }\n";
    filter(&format!("{inside}{RUN}"), "", false).unwrap();
    raw_filter(&format!("{inside}{RAW_MAIN}")).unwrap();
}

#[test]
fn errors_point_at_the_authors_file_and_line() {
    let e = refusal(
        "#include \"lib/helper.wgsl\"\n// two\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return helper(px); }\n",
        &[(
            "lib/helper.wgsl",
            "// one\n// two\nfn helper(c: vec4f) -> vec4f { return c * missing; }\n",
        )],
    );
    assert!(
        e.contains("lib/helper.wgsl:3: "),
        "line 3 of the included helper: {e}"
    );
    let e = refusal(
        "#include \"lib/helper.wgsl\"\n// two\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return nope; }\n",
        &[("lib/helper.wgsl", "fn helper() {}\n")],
    );
    assert!(
        e.contains("shader.wgsl:3: "),
        "line numbers continue after the include: {e}"
    );
    let e = refusal("// one\n#include lib.wgsl\n", &[]);
    assert!(
        e.contains("shader.wgsl:2: malformed #include"),
        "a broken #include names its file and line: {e}"
    );
}

fn filter(pass: &str, reads: &str, mask: bool) -> Result<(), String> {
    filter_with_form(pass, reads, mask, "")
}

fn raw_filter(pass: &str) -> Result<(), String> {
    filter_with_form(pass, "", false, "raw = \"every_texel\"\n")
}

fn filter_with_form(pass: &str, reads: &str, mask: bool, form: &str) -> Result<(), String> {
    let (input, fmt) = if mask {
        ("input = \"mask\"\noutput = \"mask\"\n", "r32f")
    } else {
        ("", "rgba32f")
    };
    let toml = prism_core::package::in_this_package_format(&format!(
        "id = \"test.f\"\nversion = 1\nname = \"F\"\nicon = \"icon.svg\"\n{input}\
         [[params]]\nkey = \"gain\"\nlabel = \"Gain\"\nkind = {{ float = {{ default = 1.0, min = 0.0, max = 2.0, unit = \"plain\" }} }}\n\
         [kind]\ntype = \"filter\"\noutput = \"out\"\n\
         [[kind.passes]]\nname = \"out\"\nwgsl = \"out.wgsl\"\n{form}reads = [{reads}]\n\
         writes = {{ name = \"out\", format = \"{fmt}\" }}\n"
    ));
    let files = [
        ("tool.toml", toml.as_str()),
        ("icon.svg", "<svg/>"),
        ("out.wgsl", pass),
    ];
    let def = ToolDef::from_files(&|n| {
        files
            .iter()
            .find(|(f, _)| *f == n)
            .map(|(_, t)| t.as_bytes().to_vec())
    })
    .map_err(|e| e.to_string())?;
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(def)
        .map_err(|e| e.to_string())
}

#[test]
fn run_passes_declare_what_they_use() {
    filter(
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return core_load(core_input, ctx.px) * p.gain; }",
        "",
        false,
    )
    .unwrap();
    filter(
        "fn run(ctx: PassCtx, p: Params, m: texture_2d<f32>) -> f32 { return core_load(m, ctx.px).r * p.gain; }",
        "\"mask\"",
        true,
    )
    .unwrap();
    let e = filter(
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(params.gain); }",
        "",
        false,
    )
    .unwrap_err();
    assert!(
        e.contains("out.wgsl:1: ") && e.contains("params"),
        "the raw form's `params` is not there in the run form: {e}"
    );
    let e = filter(
        "fn run(ctx: PassCtx, p: Params) -> f32 { return 1.0; }",
        "\"mask\"",
        true,
    )
    .unwrap_err();
    assert!(
        e.contains("fn run(ctx: PassCtx, p: Params, t0: texture_2d<f32>)"),
        "a signature not matching `reads` says what it should be: {e}"
    );
    raw_filter(
        "@compute @workgroup_size(8, 8)\nfn main(@builtin(global_invocation_id) id: vec3u) {\n\
         \x20   textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0) * params.gain);\n}",
    )
    .unwrap();
}
