//! The tool shader contract (`docs/formats/tool-shaders.md`): `run`-form passes render like
//! the raw passes they replaced, the loop budget leaves every built-in alone and stops a
//! runaway loop, tools outside the contract are refused, and shader errors name the
//! author's file and line.

mod common;

use common::*;
use prism_core::edit::{Combine, EditRecord, InstanceId, SourceId, StackEntry};
use prism_core::io::{Cfa, Mosaic, SourceImage, SourcePixels};
use prism_core::tool::{Blob, BlobData, ToolDef, ToolKind};
use prism_core::wgsl::assemble::PassForm;
use prism_core::{DeviceLimits, Engine, Primaries, Registry, RenderRequest, Size, ToolId};

const TOOLS: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tools");
const RAW: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/raw_passes");

/// `tool`'s built-in definition under id `id`, with each pass in `passes` (file name in the
/// package → raw-form fixture under `tests/fixtures/raw_passes/<dir>/`) replaced by its
/// raw-form original.
fn with_raw_passes(tool: &str, dir: &str, id: &str, passes: &[&str]) -> ToolDef {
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
        // The fixtures' only include is a shared file.
        let raw = raw.replace(
            "#include \"shared/clarity.wgsl\"",
            &std::fs::read_to_string(format!("{TOOLS}/shared/clarity.wgsl")).unwrap(),
        );
        assert_eq!(PassForm::of(&raw), PassForm::Raw);
        let pass = (graph.passes.iter_mut())
            .find(|p| p.name == file.trim_end_matches(".wgsl"))
            .unwrap_or_else(|| panic!("{tool} has no pass for {file}"));
        assert_eq!(PassForm::of(&pass.wgsl), PassForm::Run, "{file} is converted");
        pass.wgsl = raw;
    }
    def
}

/// An engine with the built-ins and `extra`.
fn engine_with(extra: Vec<ToolDef>) -> Engine {
    let mut reg = registry();
    for d in extra {
        reg.add_tool(d).unwrap_or_else(|e| panic!("{e}"));
    }
    Engine::new(gpu(), reg)
}

#[test]
fn run_form_passes_render_like_their_raw_originals() {
    let eng = engine_with(vec![
        with_raw_passes(
            "builtin.sharpen",
            "sharpen",
            "test.raw_sharpen",
            &["blur_h.wgsl", "blur_v.wgsl", "combine.wgsl"],
        ),
        with_raw_passes(
            "builtin.presence",
            "presence",
            "test.raw_presence",
            &[
                "clarity_down.wgsl",
                "clarity_blur_h.wgsl",
                "clarity_blur_v.wgsl",
                "clarity_combine.wgsl",
            ],
        ),
        with_raw_passes(
            "builtin.mask.subject",
            "mask/subject",
            "test.raw_subject",
            &["out.wgsl"],
        ),
        with_raw_passes(
            "builtin.demosaic.bilinear",
            "demosaic/bilinear",
            "test.raw_bilinear",
            &["main.wgsl"],
        ),
    ]);
    let both = |name: &str, build: &dyn Fn(&mut EditRecord, &str)| {
        let mut a = pattern_record(&eng, &format!("{name}-new"));
        build(&mut a, "builtin");
        let mut b = pattern_record(&eng, &format!("{name}-raw"));
        build(&mut b, "test");
        let d = max_diff(&render(&eng, &a), &render(&eng, &b));
        assert!(d <= FLOAT_TOL, "{name}: {d}");
    };
    both("sharpen", &|rec, ns| {
        let tool = if ns == "builtin" { "builtin.sharpen" } else { "test.raw_sharpen" };
        push(&eng, rec, tool, |p| {
            p.set("amount", 200.0f32);
            p.set("radius", 2.5f32);
            p.set("threshold", 5.0f32);
        });
    });
    both("presence", &|rec, ns| {
        let tool = if ns == "builtin" { "builtin.presence" } else { "test.raw_presence" };
        push(&eng, rec, tool, |p| set_field(p, "presence", "clarity", 70.0f32));
    });
    both("subject", &|rec, ns| {
        let tool = if ns == "builtin" { "builtin.mask.subject" } else { "test.raw_subject" };
        subject_mask(&eng, rec, tool, |p| {
            p.set("shift", 40.0f32);
            p.set("contrast", 60.0f32);
        });
    });
    // The demosaic, on a Bayer mosaic of the pattern.
    let mosaic = |name: &str, tool: &str| {
        let cfa = Cfa::bayer("RGGB");
        let data = (0..H)
            .flat_map(|y| (0..W).map(move |x| (x, y)))
            .map(|(x, y)| [x as f32 / W as f32, y as f32 / H as f32, 0.3][cfa.color_at(x, y) as usize])
            .collect();
        let mut rec = eng
            .add_source(SourceImage::new(
                SourceId(name.into()),
                prism_core::util::hash_bytes(name.as_bytes()),
                Size::new(W, H),
                Primaries::REC709,
                SourcePixels::Mosaic(Mosaic {
                    cfa,
                    data,
                    wb: [1.0; 3],
                    cam_to_xyz: Primaries::REC709.to_xyz(),
                }),
            ))
            .unwrap();
        eng.set_demosaic(&mut rec, &ToolId::new(tool)).unwrap();
        render(&eng, &rec)
    };
    let d = max_diff(
        &mosaic("bayer-new", "builtin.demosaic.bilinear"),
        &mosaic("bayer-raw", "test.raw_bilinear"),
    );
    assert!(d <= FLOAT_TOL, "bilinear: {d}");
}

/// A Subject mask (tool `tool`) with a baked disk bitmap, over an exposure boost so the mask
/// shows in the render.
fn subject_mask(eng: &Engine, rec: &mut EditRecord, tool: &str, f: impl FnOnce(&mut prism_core::Params)) {
    let src = inst(eng, rec, tool, f);
    let src_id = src.id;
    let boost = inst(eng, rec, "builtin.tone", |p| set_field(p, "tone", "exposure", 1.0f32));
    let ms = masked(rec, "subject", vec![layer(src, Combine::Add)], vec![StackEntry::Tool(boost)]);
    rec.stack.push(StackEntry::Masked(ms));
    let (bw, bh) = (32, 24);
    let disk: Vec<f32> = (0..bh)
        .flat_map(|y| (0..bw).map(move |x| (x, y)))
        .map(|(x, y)| {
            let (dx, dy) = (x as f32 - 16.0, y as f32 - 12.0);
            ((dx * dx + dy * dy).sqrt() < 8.0) as u32 as f32
        })
        .collect();
    rec.set_baked(
        src_id,
        vec![(
            "bitmap".into(),
            Blob {
                width: bw,
                height: bh,
                channels: 1,
                data: BlobData::u8_from(&disk),
            },
        )],
    );
}

/// Renders with every built-in at settings that run its loops longest, on an engine with the
/// loop budget `on` or off.
fn stress(on: bool) -> (prism_core::engine::Pixels, Vec<f32>) {
    let eng = engine();
    eng.set_loop_budget(on);
    let mut rec = pattern_record(&eng, "stress");
    push(&eng, &mut rec, "builtin.tone", |p| set_field(p, "tone", "exposure", 0.3f32));
    push(&eng, &mut rec, "builtin.presence", |p| {
        set_field(p, "presence", "texture", 100.0f32);
        set_field(p, "presence", "clarity", 100.0f32);
        set_field(p, "presence", "dehaze", 100.0f32);
    });
    push(&eng, &mut rec, "builtin.grain", |p| p.set("amount", 50.0f32));
    push(&eng, &mut rec, "builtin.sharpen", |p| {
        p.set("amount", 300.0f32);
        p.set("radius", 3.0f32);
    });
    push(&eng, &mut rec, "builtin.geometry", |p| {
        set_field(p, "geometry", "rotate", 7.0f32)
    });
    // Subject at its widest feather, then the mask feather at its widest.
    subject_mask(&eng, &mut rec, "builtin.mask.subject", |p| p.set("feather", 50.0f32));
    let feather = inst(&eng, &mut rec, "builtin.mask.feather", |p| p.set("radius", 200.0f32));
    let Some(StackEntry::Masked(ms)) = rec.stack.last_mut() else {
        unreachable!()
    };
    ms.mask.modifiers.push(feather);
    let ms_id: InstanceId = ms.id;
    let img = render(&eng, &rec);
    let (_, mask, _) = eng
        .render_mask(&rec, ms_id, RenderRequest::full(1.0))
        .unwrap();
    (img, mask)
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

/// A pixel tool whose shader loops forever, counting: with the budget it stops after its
/// `loop_budget` iterations and writes that count / 1000 as a gray (gray stays gray through
/// the working → output conversion).
fn runaway(budget: Option<u32>) -> ToolDef {
    let toml = format!(
        "id = \"test.runaway\"\nversion = 1\nname = \"Runaway\"\nicon = \"icon.svg\"\n{}\
         [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n",
        budget.map(|b| format!("loop_budget = {b}\n")).unwrap_or_default()
    );
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {\n\
                  \x20   var n = 0.0;\n\
                  \x20   loop { n += 1.0; }\n\
                  \x20   return vec4f(vec3f(n / 1000.0), 1.0);\n}\n";
    let files = [
        ("tool.toml", toml),
        ("icon.svg", "<svg/>".to_string()),
        ("shader.wgsl", shader.to_string()),
    ];
    ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, t)| t.clone().into_bytes()))
        .unwrap()
}

#[test]
fn budget_stops_a_runaway_loop_at_the_declared_count() {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.add_tool(runaway(Some(250))).unwrap();
    let eng = Engine::new(gpu(), reg);
    let mut rec = flat_record(&eng, "runaway", 0.5);
    // Linear output, so the count reads back as is.
    rec.output.space = prism_core::ColorSpace::builtin("linear-srgb").unwrap();
    rec.output.bit_depth = prism_core::BitDepth::F16;
    push(&eng, &mut rec, "test.runaway", |_| {});
    let v = px(&render(&eng, &rec), 3, 3);
    assert!(v[..3].iter().all(|c| (c - 0.25).abs() < 1e-3), "{v:?}");
}

#[test]
fn loop_budget_is_capped() {
    let toml = "id = \"t.x\"\nversion = 1\nname = \"X\"\nicon = \"i.svg\"\nloop_budget = 70000\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"s.wgsl\"\n";
    let files = [("tool.toml", toml), ("i.svg", "<svg/>"), ("s.wgsl", "")];
    let e = ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, t)| t.as_bytes().to_vec()))
        .unwrap_err();
    assert!(e.to_string().contains("65536"), "{e}");
    assert_eq!(runaway(None).loop_budget, prism_core::wgsl::budget::DEFAULT_LOOP_BUDGET);
}

/// Registers a pixel tool with `shader.wgsl` = `shader` (and `extra` files); its error text.
fn refusal(shader: &str, extra: &[(&str, &str)]) -> String {
    let toml = "id = \"test.bad\"\nversion = 1\nname = \"Bad\"\nicon = \"icon.svg\"\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n";
    let mut files = vec![("tool.toml", toml), ("icon.svg", "<svg/>"), ("shader.wgsl", shader)];
    files.extend_from_slice(extra);
    let def = match ToolDef::from_files(&|n| {
        files.iter().find(|(f, _)| *f == n).map(|(_, t)| t.as_bytes().to_vec())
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
        (format!("enable f16;\n{APPLY}"), "shader.wgsl:1: tool shaders may not use `enable`"),
        (
            "// fine: core_globals\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {\n\
             \x20   return px * core_globals.scale;\n}\n"
                .to_string(),
            "shader.wgsl:3: `core_globals` is the app's",
        ),
        (
            format!("fn f() -> PixelCtx {{ return core_internal_ctx(vec2i(0), vec2f(1.0)); }}\n{APPLY}"),
            "`core_internal_ctx` is the app's",
        ),
    ];
    for (shader, want) in cases {
        let e = refusal(&shader, &[]);
        assert!(e.contains(want), "{shader}\n→ {e}");
    }
    // A core module's names are fine to include.
    let ok = format!("#include \"core/oklab.wgsl\"\n{APPLY}");
    let toml = "id = \"test.ok\"\nversion = 1\nname = \"Ok\"\nicon = \"icon.svg\"\n\
                [kind]\ntype = \"pixel\"\nwgsl = \"shader.wgsl\"\n";
    let files = [("tool.toml", toml), ("icon.svg", "<svg/>"), ("shader.wgsl", ok.as_str())];
    let def = ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, t)| t.as_bytes().to_vec()))
        .unwrap();
    Registry::new(DeviceLimits::MOBILE).add_tool(def).unwrap();
}

#[test]
fn errors_point_at_the_authors_file_and_line() {
    // Line 3 of the included helper, after the includer's two lines.
    let e = refusal(
        "#include \"lib/helper.wgsl\"\n// two\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return helper(px); }\n",
        &[("lib/helper.wgsl", "// one\n// two\nfn helper(c: vec4f) -> vec4f { return c * missing; }\n")],
    );
    assert!(e.contains("lib/helper.wgsl:3: "), "{e}");
    // Back in the including file, line numbers continue after the include.
    let e = refusal(
        "#include \"lib/helper.wgsl\"\n// two\nfn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return nope; }\n",
        &[("lib/helper.wgsl", "fn helper() {}\n")],
    );
    assert!(e.contains("shader.wgsl:3: "), "{e}");
    // A broken #include names its file and line.
    let e = refusal("// one\n#include lib.wgsl\n", &[]);
    assert!(e.contains("shader.wgsl:2: malformed #include"), "{e}");
}

/// A filter tool whose one pass is `pass` (reading `reads`, writing r32f when `mask`).
fn filter(pass: &str, reads: &str, mask: bool) -> Result<(), String> {
    let (input, fmt) = if mask { ("input = \"mask\"\noutput = \"mask\"\n", "r32f") } else { ("", "rgba32f") };
    let toml = format!(
        "id = \"test.f\"\nversion = 1\nname = \"F\"\nicon = \"icon.svg\"\n{input}\
         [[params]]\nkey = \"gain\"\nlabel = \"Gain\"\nkind = {{ float = {{ default = 1.0, min = 0.0, max = 2.0 }} }}\n\
         [kind]\ntype = \"filter\"\n\
         [[kind.passes]]\nname = \"out\"\nwgsl = \"out.wgsl\"\nreads = [{reads}]\n\
         writes = {{ name = \"out\", format = \"{fmt}\" }}\n"
    );
    let files = [("tool.toml", toml.as_str()), ("icon.svg", "<svg/>"), ("out.wgsl", pass)];
    let def = ToolDef::from_files(&|n| files.iter().find(|(f, _)| *f == n).map(|(_, t)| t.as_bytes().to_vec()))
        .map_err(|e| e.to_string())?;
    Registry::new(DeviceLimits::MOBILE)
        .add_tool(def)
        .map_err(|e| e.to_string())
}

#[test]
fn run_passes_declare_what_they_use() {
    // Params come in as `p` and inputs as arguments; `-> f32` writes a mask.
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
    // The raw form's generated names aren't there in the `run` form.
    let e = filter(
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(params.gain); }",
        "",
        false,
    )
    .unwrap_err();
    assert!(e.contains("out.wgsl:1: ") && e.contains("params"), "{e}");
    // A signature that doesn't match `reads` says what it should be.
    let e = filter("fn run(ctx: PassCtx, p: Params) -> f32 { return 1.0; }", "\"mask\"", true)
        .unwrap_err();
    assert!(e.contains("fn run(ctx: PassCtx, p: Params, t0: texture_2d<f32>)"), "{e}");
    // The raw form still works.
    filter(
        "@compute @workgroup_size(8, 8)\nfn main(@builtin(global_invocation_id) id: vec3u) {\n\
         \x20   textureStore(core_out, vec2i(id.xy), textureLoad(core_input, vec2i(id.xy), 0) * params.gain);\n}",
        "",
        false,
    )
    .unwrap();
}
