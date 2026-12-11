pub use super::WORKING;
use super::budget;
use super::globals::OUTPUT_GROUP;
use super::{
    ShaderError, prelude, check_tool_names, line_marker, mangle_names, tool_decls, validate,
    validate_module, without_comments,
};
use crate::tool::{FilterGraph, Pass, TexFormat, TexRef, ToolDef, ToolKind};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq)]
pub enum Bind {
    Uniform,
    RingUniform,
    Texture,
    StorageTex(wgpu::TextureFormat),
    StorageRead,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ShaderUnitId(u64);

impl ShaderUnitId {
    fn next() -> Self {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        ShaderUnitId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed))
    }
}

#[derive(Clone, Debug)]
pub struct ShaderUnit {
    pub(crate) id: ShaderUnitId,
    pub src: String,
    pub module: Arc<naga::Module>,
    pub budget: Option<u32>,
    pub g1: Vec<Bind>,
    pub g2: Vec<Bind>,
    pub entry: String,
    pub workgroup: [u32; 3],
}

impl ShaderUnit {
    pub(crate) fn core(src: String, module: naga::Module, g1: Vec<Bind>, g2: Vec<Bind>) -> ShaderUnit {
        let workgroup = module.entry_points[0].workgroup_size;
        let entry = module.entry_points[0].name.clone();
        ShaderUnit {
            id: ShaderUnitId::next(),
            src,
            module: Arc::new(module),
            budget: None,
            g1,
            g2,
            entry,
            workgroup,
        }
    }

    pub fn shader(&self, with_loop_budget: bool) -> naga::Module {
        let mut m = (*self.module).clone();
        if let (Some(n), true) = (self.budget, with_loop_budget) {
            budget::apply(&mut m, n);
        }
        m
    }
}

impl Bind {
    fn output_wgsl_type(&self) -> String {
        match self {
            Bind::Texture => "texture_2d<f32>".into(),
            Bind::StorageTex(f) => format!("texture_storage_2d<{}, write>", wgsl_format(*f)),
            Bind::Uniform | Bind::RingUniform | Bind::StorageRead => {
                panic!("an output group binds textures only, not {self:?}")
            }
        }
    }
}

pub(crate) fn output_decls(outputs: &[(&str, Bind)]) -> String {
    (outputs.iter().enumerate())
        .map(|(i, (name, bind))| {
            format!(
                "@group({OUTPUT_GROUP}) @binding({i}) var {name}: {};\n",
                bind.output_wgsl_type()
            )
        })
        .collect()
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

const CORE_BINDINGS: usize = super::globals::CoreBinding::ALL.len();

fn generated_code_marker() -> String {
    line_marker(1, "<generated>")
}

fn validate_tool_unit(
    src: String,
    g1: Vec<Bind>,
    g2: Vec<Bind>,
    entry: &str,
    tools: &[&ToolDef],
) -> Result<ShaderUnit, ShaderError> {
    let module = validate(&src)?;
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
    let unit = ShaderUnit {
        id: ShaderUnitId::next(),
        src,
        module: Arc::new(module),
        budget: Some(budget),
        g1,
        g2,
        entry: entry.to_string(),
        workgroup,
    };
    validate_module(&unit.shader(true))
        .map_err(|e| ShaderError(format!("loop budget: {}", e.as_inner())))?;
    Ok(unit)
}

fn check_tool_text(wgsl: &str, label: &str) -> Result<(), ShaderError> {
    static INTERNAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let internal = INTERNAL
        .get_or_init(|| regex::Regex::new(&format!(r"\b(core_globals|{}\w*)", super::GENERATED_PREFIX)).unwrap());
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

fn tool_block(
    def: &ToolDef,
    i: usize,
    base: u32,
    body: &str,
) -> Result<(String, Vec<Bind>), ShaderError> {
    check_tool_text(body, &def.id.0)?;
    let (decls, n) = tool_decls(&def.params, base, "params");
    let src = format!(
        "{}\n{decls}\n{}\n{body}",
        generated_code_marker(),
        line_marker(1, &def.id.0)
    );
    let (block, names) = mangle_names(&src, &format!("t{i}_"))?;
    check_tool_names(&names)?;
    let mut g1 = vec![Bind::Uniform];
    g1.extend((1..n).map(|_| Bind::Texture));
    Ok((block, g1))
}

pub fn pixel_unit(
    tools: &[&ToolDef],
    out: wgpu::TextureFormat,
    mask_out: bool,
) -> Result<ShaderUnit, ShaderError> {
    let mut src = format!("{}\n{}", line_marker(1, "<prelude>"), prelude());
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
        src.push_str(&format!("\n{block}\n"));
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
    let outputs = [("core_out", Bind::StorageTex(out))];
    src.push_str(&format!(
        "{}\n{}\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   var c = textureLoad(core_input, px, 0);\n{body}\
         \x20   textureStore(core_out, px, c);\n}}\n",
        generated_code_marker(),
        output_decls(&outputs),
    ));
    validate_tool_unit(src, g1, outputs.map(|(_, b)| b).to_vec(), "core_main", tools)
}

pub(crate) fn dab_unit(def: &ToolDef) -> Result<ShaderUnit, ShaderError> {
    let ToolKind::Pixel { wgsl, .. } = &def.kind else {
        return Err(ShaderError(format!("{} is not a Pixel tool", def.id)));
    };
    let (block, mut g1) = tool_block(def, 0, 0, wgsl)?;
    g1[0] = Bind::RingUniform;
    let outputs = [
        ("core_prior", Bind::Texture),
        ("core_out", Bind::StorageTex(wgpu::TextureFormat::R32Float)),
    ];
    let src = format!(
        "{}\n{}\n{block}\n{}\n{}\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy) + core_globals.input_origin - core_globals.origin;\n\
         \x20   core_internal_dab_base_value = textureLoad(core_prior, px, 0).r;\n\
         \x20   let m = t0_apply(vec4f(0.0), core_internal_ctx(px, t0_params.core_frame), t0_params);\n\
         \x20   textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));\n}}\n",
        line_marker(1, "<prelude>"),
        prelude(),
        generated_code_marker(),
        output_decls(&outputs),
    );
    validate_tool_unit(src, g1, outputs.map(|(_, b)| b).to_vec(), "core_main", &[def])
}

pub fn geometry_unit(tools: &[&ToolDef]) -> Result<ShaderUnit, ShaderError> {
    let mut src = format!("{}\n{}", line_marker(1, "<prelude>"), prelude());
    let mut g1 = Vec::new();
    for (i, def) in tools.iter().enumerate() {
        let ToolKind::Geometry(g) = &def.kind else {
            return Err(ShaderError(format!("{} is not a Geometry tool", def.id)));
        };
        let (block, binds) = tool_block(def, i, g1.len() as u32, &g.inverse_wgsl)?;
        src.push_str(&format!("\n{block}\n"));
        g1.extend(binds);
    }
    let mut inverse_maps = String::new();
    for i in (0..tools.len()).rev() {
        inverse_maps.push_str(&format!(
            "    q = t{i}_inverse(q, PixelCtx(q, px, core_globals.scale, t{i}_params.core_frame), t{i}_params);\n\
             \x20   inside = inside && all(q >= vec2f(0.0)) && all(q <= t{i}_params.core_frame);\n"
        ));
    }
    let outputs = [("core_out", Bind::StorageTex(WORKING))];
    src.push_str(&format!(
        "{}\n{}\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   var q = min(core_px_to_pos(vec2f(px) + 0.5), core_globals.frame - vec2f(1e-6));\n\
         \x20   var inside = true;\n{inverse_maps}\
         \x20   var c = vec4f(1.0);\n\
         \x20   if (inside) {{\n\
         \x20       let t = q * core_globals.scale * core_globals.long_edge - vec2f(core_globals.input_origin) - 0.5;\n\
         \x20       c = core_internal_sample_bicubic_texel(core_input, t);\n\
         \x20   }}\n\
         \x20   textureStore(core_out, px, c);\n}}\n",
        generated_code_marker(),
        output_decls(&outputs),
    ));
    validate_tool_unit(src, g1, outputs.map(|(_, b)| b).to_vec(), "core_main", tools)
}

fn decl_of<'a>(graph: &'a FilterGraph, name: &str) -> Option<&'a crate::tool::TexDecl> {
    graph
        .passes
        .iter()
        .map(|p| &p.writes)
        .find(|w| w.name == name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassForm {
    Run,
    Raw,
}

impl PassForm {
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

pub fn pass_unit(def: &ToolDef, graph: &FilterGraph, pass: &Pass) -> Result<ShaderUnit, ShaderError> {
    check_tool_text(&pass.wgsl, &format!("{} pass {}", def.id, pass.name))?;
    let form = PassForm::of(&pass.wgsl);
    let uniform = match form {
        PassForm::Raw => "params",
        PassForm::Run => "core_internal_params",
    };
    let mut src = format!("{}\n{}\n{}\n", line_marker(1, "<prelude>"), prelude(), generated_code_marker());
    let (decls, n) = tool_decls(&def.params, 0, uniform);
    src.push_str(&format!("{decls}\n"));
    let g1: Vec<Bind> = std::iter::once(Bind::Uniform)
        .chain((1..n).map(|_| Bind::Texture))
        .collect();
    let mut outputs: Vec<(String, Bind)> = Vec::new();
    let mut run_texture_args = Vec::new();
    for r in &pass.reads {
        let b = outputs.len();
        let name = match r {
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
        run_texture_args.push(name.clone());
        outputs.push((name, Bind::Texture));
    }
    outputs.push(("core_out".into(), Bind::StorageTex(tex_format(pass.writes.format))));
    let named: Vec<(&str, Bind)> = (outputs.iter()).map(|(n, b)| (n.as_str(), b.clone())).collect();
    src.push_str(&output_decls(&named));
    let g2: Vec<Bind> = outputs.into_iter().map(|(_, b)| b).collect();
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
            let scalar = run_returns_scalar(&src, pass, run_texture_args.len())?;
            let mut call = String::from("run(PassCtx(px, dims), core_internal_params");
            for a in &run_texture_args {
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
                generated_code_marker(),
            ));
            "core_main"
        }
    };
    let unit = validate_tool_unit(src, g1, g2, entry, &[def])?;
    let generated_names = ["core_out", "core_mask", "core_main"];
    let names = super::declared_names(&unit.module);
    check_tool_names(names.iter().filter(|n| !generated_names.contains(&n.as_str())))?;
    Ok(unit)
}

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
