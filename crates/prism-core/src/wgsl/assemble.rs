//! Builds complete shaders ("units") from tool definitions: fused pixel chains,
//! composed geometry chains and individual filter passes.
//!
//! Every tool unit is checked against the tool shader contract (`docs/formats/tool-shaders.md`)
//! as it is built ([`finish`], [`check_text`]): tool code declares no bindings, no `workgroup`
//! variables, no entry point of its own (except a raw pass's `main`) and no `core_*` names,
//! names neither `core_globals` nor `core_internal_*`, and uses no `enable`/`requires`
//! directive. The unit carries the loop budget its pipeline gets
//! ([`super::budget`]). Each part of the source starts with a [`line_marker`], so errors
//! name the author's file and line.

pub use super::WORKING;
use super::budget;
use super::{
    PRELUDE, ShaderError, check_tool_names, line_marker, mangle_names, tool_decls, validate,
    validate_module, without_comments,
};
use crate::tool::{FilterGraph, Pass, TexFormat, TexRef, ToolDef, ToolKind};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Bind {
    Uniform,
    Texture,
    StorageTex(wgpu::TextureFormat),
    StorageRead,
}

/// A complete shader plus the layout of its tool (group 1) and I/O (group 2) bindings.
#[derive(Clone, Debug)]
pub struct Unit {
    pub src: String,
    /// `src` parsed and validated, without the loop budget.
    pub module: Arc<naga::Module>,
    /// The loop budget of its pipeline (the sum of its tools'), or `None` for core shaders
    /// ([`crate::internal`]), which get none.
    pub budget: Option<u32>,
    pub g1: Vec<Bind>,
    pub g2: Vec<Bind>,
    pub entry: String,
    pub workgroup: [u32; 3],
}

impl Unit {
    /// A core shader: no tool code, so no contract checks and no loop budget.
    pub(crate) fn core(src: String, module: naga::Module, g1: Vec<Bind>, g2: Vec<Bind>) -> Unit {
        let workgroup = module.entry_points[0].workgroup_size;
        let entry = module.entry_points[0].name.clone();
        Unit {
            src,
            module: Arc::new(module),
            budget: None,
            g1,
            g2,
            entry,
            workgroup,
        }
    }

    /// The module to compile: [`Self::module`], with its loop budget unless `budget` is false
    /// (a test switch, `Engine::set_loop_budget`).
    pub fn shader(&self, budget: bool) -> naga::Module {
        let mut m = (*self.module).clone();
        if let (Some(n), true) = (self.budget, budget) {
            budget::apply(&mut m, n);
        }
        m
    }
}

pub fn wgsl_format(f: wgpu::TextureFormat) -> &'static str {
    match f {
        wgpu::TextureFormat::Rgba16Float => "rgba16float",
        wgpu::TextureFormat::Rgba32Float => "rgba32float",
        wgpu::TextureFormat::R32Float => "r32float",
        _ => panic!("unsupported storage format {f:?}"),
    }
}

pub fn tex_format(f: TexFormat) -> wgpu::TextureFormat {
    match f {
        TexFormat::Rgba16f => wgpu::TextureFormat::Rgba16Float,
        TexFormat::Rgba32f => wgpu::TextureFormat::Rgba32Float,
        TexFormat::R32f => wgpu::TextureFormat::R32Float,
    }
}

/// Group-0 bindings the prelude declares.
const CORE_BINDINGS: usize = 6;

/// The marker for generated code.
fn generated() -> String {
    line_marker(1, "<generated>")
}

/// Validates a tool unit, checks it against the contract and works out its budget.
fn finish(
    src: String,
    g1: Vec<Bind>,
    g2: Vec<Bind>,
    entry: &str,
    tools: &[&ToolDef],
) -> Result<Unit, ShaderError> {
    let module = validate(&src)?;
    // Every binding is generated: group 0 by the prelude, groups 1 and 2 by the assembler.
    let bound = module
        .global_variables
        .iter()
        .filter(|(_, g)| g.binding.is_some())
        .count();
    if bound != CORE_BINDINGS + g1.len() + g2.len() {
        return Err(ShaderError(
            "tool shaders may not declare bindings (`@group`/`@binding`): the app generates \
             them from tool.toml"
                .into(),
        ));
    }
    if let Some((_, g)) = (module.global_variables.iter())
        .find(|(_, g)| g.binding.is_none() && g.space != naga::AddressSpace::Private)
    {
        return Err(ShaderError(format!(
            "`{}`: tool shaders may only declare `var<private>` module variables",
            g.name.as_deref().unwrap_or("?")
        )));
    }
    let [ep] = module.entry_points.as_slice() else {
        return Err(ShaderError(
            "tool shaders may not declare entry points (`@compute`…) other than a raw pass's \
             `main`: the app generates them"
                .into(),
        ));
    };
    if ep.name != entry || ep.stage != naga::ShaderStage::Compute {
        return Err(ShaderError(format!(
            "missing entry point `{entry}` (a raw pass declares `@compute fn main`)"
        )));
    }
    let workgroup = ep.workgroup_size;
    let budget = tools.iter().map(|d| d.loop_budget).sum();
    let unit = Unit {
        src,
        module: Arc::new(module),
        budget: Some(budget),
        g1,
        g2,
        entry: entry.to_string(),
        workgroup,
    };
    // The budget pass must keep the module valid; a failure here is the app's bug, but it
    // refuses the tool rather than failing later at pipeline creation.
    validate_module(&unit.shader(true))
        .map_err(|e| ShaderError(format!("loop budget: {}", e.as_inner())))?;
    Ok(unit)
}

/// Textual checks of a tool's own WGSL (its package files; the `core/` modules it includes
/// are the app's): no `enable` or `requires` directive (the app's prelude comes first, so a
/// tool can't turn on language extensions), and no `core_globals` or `core_internal_*`,
/// whose layout and behaviour may change without a contract version (tools use the
/// `core_*` accessors).
fn check_text(wgsl: &str, label: &str) -> Result<(), ShaderError> {
    static INTERNAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let internal = INTERNAL
        .get_or_init(|| regex::Regex::new(r"\b(core_globals|core_internal_\w*)").unwrap());
    // The file and line of each line come from the source map (`label` before a marker).
    let (mut file, mut n) = (label.to_string(), 0);
    for (code, raw) in without_comments(wgsl).lines().zip(wgsl.lines()) {
        if let Some((f, l)) = super::marker(raw) {
            (file, n) = (f.to_string(), l - 1);
            continue;
        }
        n += 1;
        if file.starts_with("core/") {
            continue;
        }
        let at = |what: String| ShaderError(format!("{file}:{n}: {what}"));
        for word in ["enable", "requires"] {
            if code.trim_start().strip_prefix(word).is_some_and(|r| r.starts_with([' ', '\t'])) {
                return Err(at(format!("tool shaders may not use `{word}` directives")));
            }
        }
        if let Some(m) = internal.find(code) {
            return Err(at(format!(
                "`{}` is the app's; tool shaders use the `core_*` functions instead",
                m.as_str()
            )));
        }
    }
    Ok(())
}

/// One tool's mangled block (marker, generated decls, its WGSL) and its group-1 bindings.
/// The tool's id names its code in errors when it has no marker of its own (WGSL that didn't
/// come from a package file).
fn tool_block(
    def: &ToolDef,
    i: usize,
    base: u32,
    body: &str,
) -> Result<(String, Vec<Bind>), ShaderError> {
    check_text(body, &def.id.0)?;
    let (decls, n) = tool_decls(&def.params, base, "params");
    let src = format!(
        "{}\n{decls}\n{}\n{body}",
        generated(),
        line_marker(1, &def.id.0)
    );
    let (block, names) = mangle_names(&src, &format!("t{i}_"))?;
    check_tool_names(&names)?;
    let mut g1 = vec![Bind::Uniform];
    g1.extend((1..n).map(|_| Bind::Texture));
    Ok((block, g1))
}

/// Fused chain of Pixel tools. All image tools, or a single mask tool (`mask_out`).
pub fn pixel_unit(
    tools: &[&ToolDef],
    out: wgpu::TextureFormat,
    mask_out: bool,
) -> Result<Unit, ShaderError> {
    let mut src = format!("{}\n{PRELUDE}", line_marker(1, "<prelude>"));
    let mut g1 = Vec::new();
    let mut body = String::new();
    for (i, def) in tools.iter().enumerate() {
        let wgsl = match &def.kind {
            ToolKind::Pixel { wgsl, .. } => wgsl.as_str(),
            ToolKind::Filter(g) => g
                .pixel_wgsl
                .as_deref()
                .ok_or_else(|| ShaderError(format!("{} has no pixel fast path", def.id)))?,
            _ => return Err(ShaderError(format!("{} is not a Pixel tool", def.id))),
        };
        let (block, binds) = tool_block(def, i, g1.len() as u32, wgsl)?;
        src.push_str(&format!("\n// ── tool {i}: {} ──\n{block}\n", def.id));
        g1.extend(binds);
        let ctx = format!("core_internal_ctx(px, t{i}_params.core_frame)");
        if mask_out {
            body.push_str(&format!(
                "    let m = t{i}_apply(c, {ctx}, t{i}_params);\n    textureStore(core_out, px, vec4f(m, 0.0, 0.0, 1.0));\n    return;\n"
            ));
        } else {
            body.push_str(&format!(
                "    c = core_internal_blend(c, t{i}_apply(c, {ctx}, t{i}_params), t{i}_params.core_opacity, t{i}_params.core_blend);\n"
            ));
        }
    }
    src.push_str(&format!(
        "{}\n@group(2) @binding(0) var core_out: texture_storage_2d<{}, write>;\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   var c = textureLoad(core_input, px, 0);\n{body}\
         \x20   textureStore(core_out, px, c);\n}}\n",
        generated(),
        wgsl_format(out)
    ));
    finish(src, g1, vec![Bind::StorageTex(out)], "core_main", tools)
}

/// One chunk of dabs of a mask tool that folds them (`ToolDef::dab_param`): starts from the
/// mask so far (`core_prior`, the whole tile) and writes the `core_out` rectangle of the
/// tile that begins at `input_origin` (absolute px).
pub(crate) fn dab_unit(def: &ToolDef) -> Result<Unit, ShaderError> {
    let ToolKind::Pixel { wgsl, .. } = &def.kind else {
        return Err(ShaderError(format!("{} is not a Pixel tool", def.id)));
    };
    let (block, g1) = tool_block(def, 0, 0, wgsl)?;
    let src = format!(
        "{}\n{PRELUDE}\n// ── {} ──\n{block}\n{}\n\
         @group(2) @binding(0) var core_prior: texture_2d<f32>;\n\
         @group(2) @binding(1) var core_out: texture_storage_2d<r32float, write>;\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy) + core_globals.input_origin - core_globals.origin;\n\
         \x20   core_internal_dab_base_value = textureLoad(core_prior, px, 0).r;\n\
         \x20   let m = t0_apply(vec4f(0.0), core_internal_ctx(px, t0_params.core_frame), t0_params);\n\
         \x20   textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));\n}}\n",
        line_marker(1, "<prelude>"),
        def.id,
        generated(),
    );
    let r32 = Bind::StorageTex(wgpu::TextureFormat::R32Float);
    finish(src, g1, vec![Bind::Texture, r32], "core_main", &[def])
}

/// Composed geometry chain: one resample for all tools. Output → input mapping runs
/// from the last tool to the first, then the source is sampled once (Catmull-Rom).
/// A position that leaves any tool's input frame on the way back has no source pixel and
/// is filled opaque white.
pub fn geometry_unit(tools: &[&ToolDef]) -> Result<Unit, ShaderError> {
    let mut src = format!("{}\n{PRELUDE}", line_marker(1, "<prelude>"));
    let mut g1 = Vec::new();
    for (i, def) in tools.iter().enumerate() {
        let ToolKind::Geometry(g) = &def.kind else {
            return Err(ShaderError(format!("{} is not a Geometry tool", def.id)));
        };
        let (block, binds) = tool_block(def, i, g1.len() as u32, &g.inverse_wgsl)?;
        src.push_str(&format!("\n// ── tool {i}: {} ──\n{block}\n", def.id));
        g1.extend(binds);
    }
    let mut chain = String::new();
    for i in (0..tools.len()).rev() {
        chain.push_str(&format!(
            "    q = t{i}_inverse(q, PixelCtx(q, px, core_globals.scale, t{i}_params.core_frame), t{i}_params);\n\
             \x20   inside = inside && all(q >= vec2f(0.0)) && all(q <= t{i}_params.core_frame);\n"
        ));
    }
    src.push_str(&format!(
        "{}\n@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   // Padding px beyond the output frame replicate its edge (like a clamped load).\n\
         \x20   var q = min(core_px_to_pos(vec2f(px) + 0.5), core_globals.frame - vec2f(1e-6));\n\
         \x20   var inside = true;\n{chain}\
         \x20   // Output no input covers (a tilt without auto-zoom) is opaque white.\n\
         \x20   var c = vec4f(1.0);\n\
         \x20   if (inside) {{\n\
         \x20       let t = q * core_globals.scale * core_globals.long_edge - vec2f(core_globals.input_origin) - 0.5;\n\
         \x20       c = core_internal_sample_bicubic_texel(core_input, t);\n\
         \x20   }}\n\
         \x20   textureStore(core_out, px, c);\n}}\n",
        generated(),
    ));
    finish(src, g1, vec![Bind::StorageTex(WORKING)], "core_main", tools)
}

fn decl_of<'a>(graph: &'a FilterGraph, name: &str) -> Option<&'a crate::tool::TexDecl> {
    graph
        .passes
        .iter()
        .map(|p| &p.writes)
        .find(|w| w.name == name)
}

/// The two ways to write a filter or demosaic pass (`docs/formats/tool-shaders.md`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassForm {
    /// `fn run(ctx: PassCtx, p: Params, <one texture per read>) -> vec4f` (or `-> f32`): the
    /// app generates the entry point, the bounds check and the store.
    Run,
    /// `@compute @workgroup_size(…) fn main(@builtin(global_invocation_id) id: vec3u)`, with
    /// the generated `params`, `core_out`, `core_mask` and `tex_<name>`.
    Raw,
}

impl PassForm {
    /// The form of pass WGSL `wgsl`: raw when it declares a `@compute` entry point.
    pub fn of(wgsl: &str) -> PassForm {
        static COMPUTE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        let re = COMPUTE.get_or_init(|| regex::Regex::new(r"@\s*compute\b").unwrap());
        if re.is_match(&without_comments(wgsl)) {
            PassForm::Raw
        } else {
            PassForm::Run
        }
    }
}

/// One pass of a Filter or Demosaic tool. Group 2 = reads (in order), then the write.
pub fn pass_unit(def: &ToolDef, graph: &FilterGraph, pass: &Pass) -> Result<Unit, ShaderError> {
    check_text(&pass.wgsl, &format!("{} pass {}", def.id, pass.name))?;
    let form = PassForm::of(&pass.wgsl);
    let uniform = match form {
        PassForm::Raw => "params",
        PassForm::Run => "core_internal_params",
    };
    let mut src = format!("{}\n{PRELUDE}\n{}\n", line_marker(1, "<prelude>"), generated());
    let (decls, n) = tool_decls(&def.params, 0, uniform);
    src.push_str(&format!("{decls}\n"));
    let g1: Vec<Bind> = std::iter::once(Bind::Uniform)
        .chain((1..n).map(|_| Bind::Texture))
        .collect();
    let mut g2 = Vec::new();
    // The texture names `run` gets, in `reads` order.
    let mut args = Vec::new();
    for r in &pass.reads {
        let b = g2.len();
        let name = match r {
            // Always bound in group 0 (the registry refuses it in `reads`).
            TexRef::Input => continue,
            TexRef::Mask => "core_mask".to_string(),
            TexRef::Intermediate(name) => {
                decl_of(graph, name).ok_or_else(|| {
                    ShaderError(format!(
                        "pass `{}` reads unknown intermediate `{name}`",
                        pass.name
                    ))
                })?;
                match form {
                    PassForm::Raw => format!("tex_{name}"),
                    PassForm::Run => format!("core_internal_read_{b}"),
                }
            }
        };
        src.push_str(&format!(
            "@group(2) @binding({b}) var {name}: texture_2d<f32>;\n"
        ));
        args.push(name);
        g2.push(Bind::Texture);
    }
    let b = g2.len();
    let fmt = tex_format(pass.writes.format);
    src.push_str(&format!(
        "@group(2) @binding({b}) var core_out: texture_storage_2d<{}, write>;\n",
        wgsl_format(fmt)
    ));
    g2.push(Bind::StorageTex(fmt));
    let label = format!("{} pass {}", def.id, pass.name);
    src.push_str(&format!(
        "\n// ── {} / pass {} ──\n{}\n{}\n",
        def.id,
        pass.name,
        line_marker(1, &label),
        pass.wgsl
    ));
    let entry = match form {
        PassForm::Raw => "main",
        PassForm::Run => {
            let scalar = run_returns_scalar(&src, pass, args.len())?;
            let mut call = String::from("run(PassCtx(px, dims), core_internal_params");
            for a in &args {
                call.push_str(&format!(", {a}"));
            }
            call.push(')');
            if scalar {
                call = format!("vec4f({call}, 0.0, 0.0, 1.0)");
            }
            src.push_str(&format!(
                "{}\n@compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
                 \x20   let dims = textureDimensions(core_out);\n\
                 \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
                 \x20   let px = vec2i(id.xy);\n\
                 \x20   textureStore(core_out, px, {call});\n}}\n",
                generated(),
            ));
            "core_main"
        }
    };
    let unit = finish(src, g1, g2, entry, &[def])?;
    // Names the tool declared: everything but the prelude's, the core modules' and the
    // generated ones (which `check_tool_names` doesn't count as the tool's).
    let generated_names = ["core_out", "core_mask", "core_internal_params", "core_main"];
    let names = super::declared_names(&unit.module);
    check_tool_names(names.iter().filter(|n| {
        !generated_names.contains(&n.as_str()) && !n.starts_with("core_internal_read_")
    }))?;
    Ok(unit)
}

/// Checks the signature of a `run` pass's `run` in `src` (everything but the entry point):
/// `(ctx: PassCtx, p: Params, <reads textures>) -> vec4f | f32`. True for `-> f32`.
fn run_returns_scalar(src: &str, pass: &Pass, reads: usize) -> Result<bool, ShaderError> {
    use naga::{ImageClass, ImageDimension, ScalarKind, TypeInner, VectorSize};
    let module = super::parse(src)?;
    let want = format!(
        "pass `{}` must define `fn run(ctx: PassCtx, p: Params{}) -> vec4f` (or `-> f32`), \
         with one `texture_2d<f32>` per entry in `reads`",
        pass.name,
        (0..reads)
            .map(|i| format!(", t{i}: texture_2d<f32>"))
            .collect::<String>()
    );
    let Some((_, f)) = module
        .functions
        .iter()
        .find(|(_, f)| f.name.as_deref() == Some("run"))
    else {
        return Err(ShaderError(want));
    };
    let ty = |h: naga::Handle<naga::Type>| &module.types[h];
    let named = |h, name: &str| ty(h).name.as_deref() == Some(name);
    let texture = |h| {
        matches!(
            ty(h).inner,
            TypeInner::Image {
                dim: ImageDimension::D2,
                arrayed: false,
                class: ImageClass::Sampled {
                    kind: ScalarKind::Float,
                    multi: false
                },
            }
        )
    };
    let args_ok = f.arguments.len() == 2 + reads
        && named(f.arguments[0].ty, "PassCtx")
        && named(f.arguments[1].ty, "Params")
        && f.arguments[2..].iter().all(|a| texture(a.ty));
    let scalar = match f.result.as_ref().map(|r| &ty(r.ty).inner) {
        Some(TypeInner::Scalar(s)) if *s == naga::Scalar::F32 => Some(true),
        Some(TypeInner::Vector {
            size: VectorSize::Quad,
            scalar,
        }) if *scalar == naga::Scalar::F32 => Some(false),
        _ => None,
    };
    match (args_ok, scalar) {
        (true, Some(s)) => Ok(s),
        _ => Err(ShaderError(want)),
    }
}
