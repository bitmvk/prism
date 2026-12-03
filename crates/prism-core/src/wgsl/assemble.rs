//! Builds complete shaders ("units") from tool definitions: fused pixel chains,
//! composed geometry chains and individual filter passes.

pub use super::WORKING;
use super::{PRELUDE, ShaderError, blob_keys, mangle, tool_decls, validate};
use crate::tool::{FilterGraph, GeometryMap, Pass, TexFormat, TexRef, ToolDef, ToolKind};

#[derive(Clone, Debug, PartialEq)]
pub enum Bind {
    Uniform,
    Texture,
    StorageTex(wgpu::TextureFormat),
    StorageRead,
    StorageRw,
}

/// A complete shader plus the layout of its tool (group 1) and I/O (group 2) bindings.
#[derive(Clone, Debug)]
pub struct Unit {
    pub src: String,
    pub g1: Vec<Bind>,
    pub g2: Vec<Bind>,
    pub entry: String,
    pub workgroup: [u32; 3],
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
        TexFormat::R32f | TexFormat::Reduction { .. } => wgpu::TextureFormat::R32Float,
    }
}

fn finish(src: String, g1: Vec<Bind>, g2: Vec<Bind>, entry: &str) -> Result<Unit, ShaderError> {
    let module = validate(&src)?;
    let workgroup = module
        .entry_points
        .iter()
        .find(|e| e.name == entry)
        .map(|e| e.workgroup_size)
        .ok_or_else(|| ShaderError(format!("missing entry point `{entry}`")))?;
    Ok(Unit {
        src,
        g1,
        g2,
        entry: entry.to_string(),
        workgroup,
    })
}

/// One tool's mangled block (generated decls + its WGSL) and its group-1 bindings.
fn tool_block(
    def: &ToolDef,
    i: usize,
    base: u32,
    body: &str,
) -> Result<(String, Vec<Bind>), ShaderError> {
    let (decls, n) = tool_decls(&def.params, base);
    let block = mangle(&format!("{decls}\n{body}"), &format!("t{i}_"))?;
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
    let mut src = String::from(PRELUDE);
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
        let ctx = format!("core_ctx(px, t{i}_params.core_frame)");
        if mask_out {
            body.push_str(&format!(
                "    let m = t{i}_apply(c, {ctx}, t{i}_params);\n    textureStore(core_out, px, vec4f(m, 0.0, 0.0, 1.0));\n    return;\n"
            ));
        } else {
            body.push_str(&format!(
                "    c = core_blend(c, t{i}_apply(c, {ctx}, t{i}_params), t{i}_params.core_opacity, t{i}_params.core_blend);\n"
            ));
        }
    }
    src.push_str(&format!(
        "\n@group(2) @binding(0) var core_out: texture_storage_2d<{}, write>;\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   var c = textureLoad(core_input, px, 0);\n{body}\
         \x20   textureStore(core_out, px, c);\n}}\n",
        wgsl_format(out)
    ));
    finish(src, g1, vec![Bind::StorageTex(out)], "core_main")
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
        "{PRELUDE}\n// ── {} ──\n{block}\n\
         @group(2) @binding(0) var core_prior: texture_2d<f32>;\n\
         @group(2) @binding(1) var core_out: texture_storage_2d<r32float, write>;\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy) + core_globals.input_origin - core_globals.origin;\n\
         \x20   core_internal_dab_base_value = textureLoad(core_prior, px, 0).r;\n\
         \x20   let m = t0_apply(vec4f(0.0), core_ctx(px, t0_params.core_frame), t0_params);\n\
         \x20   textureStore(core_out, vec2i(id.xy), vec4f(m, 0.0, 0.0, 1.0));\n}}\n",
        def.id
    );
    let r32 = Bind::StorageTex(wgpu::TextureFormat::R32Float);
    finish(src, g1, vec![Bind::Texture, r32], "core_main")
}

/// Composed geometry chain: one resample for all tools. Output → input mapping runs
/// from the last tool to the first, then the source is sampled once (Catmull-Rom).
/// A position that leaves any tool's input frame on the way back has no source pixel and
/// is filled opaque white.
pub fn geometry_unit(tools: &[&ToolDef]) -> Result<Unit, ShaderError> {
    let mut src = String::from(PRELUDE);
    let mut g1 = Vec::new();
    for (i, def) in tools.iter().enumerate() {
        let ToolKind::Geometry(g) = &def.kind else {
            return Err(ShaderError(format!("{} is not a Geometry tool", def.id)));
        };
        let body = match &g.map {
            GeometryMap::Analytic { inverse_wgsl } => inverse_wgsl.clone(),
            GeometryMap::Displacement { field_param } => format!(
                "fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f {{\n\
                 \x20   if (p.{field_param} == 0u) {{ return out_pos; }}\n\
                 \x20   return out_pos + core_sample_frame(blob_{field_param}, out_pos, ctx.frame).xy;\n}}\n"
            ),
        };
        let (block, binds) = tool_block(def, i, g1.len() as u32, &body)?;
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
        "\n@group(2) @binding(0) var core_out: texture_storage_2d<rgba32float, write>;\n\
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
         \x20       c = core_sample_bicubic_texel(core_input, t);\n\
         \x20   }}\n\
         \x20   textureStore(core_out, px, c);\n}}\n"
    ));
    finish(src, g1, vec![Bind::StorageTex(WORKING)], "core_main")
}

fn decl_of<'a>(graph: &'a FilterGraph, name: &str) -> Option<&'a crate::tool::TexDecl> {
    graph
        .passes
        .iter()
        .map(|p| &p.writes)
        .find(|w| w.name == name)
}

/// One pass of a Filter / MaskModifier tool. Group 2 = reads (in order), then the write.
pub fn pass_unit(def: &ToolDef, graph: &FilterGraph, pass: &Pass) -> Result<Unit, ShaderError> {
    let mut src = String::from(PRELUDE);
    let (decls, n) = tool_decls(&def.params, 0);
    src.push_str(&format!("\n{decls}\n"));
    let g1: Vec<Bind> = std::iter::once(Bind::Uniform)
        .chain((1..n).map(|_| Bind::Texture))
        .collect();
    let mut g2 = Vec::new();
    for r in &pass.reads {
        let b = g2.len();
        match r {
            TexRef::Input => {}
            TexRef::Param(key) => {
                if !blob_keys(&def.params).contains(key) {
                    return Err(ShaderError(format!(
                        "pass `{}` reads unknown blob param `{key}`",
                        pass.name
                    )));
                }
            }
            TexRef::Mask => {
                src.push_str(&format!(
                    "@group(2) @binding({b}) var core_mask: texture_2d<f32>;\n"
                ));
                g2.push(Bind::Texture);
            }
            TexRef::Intermediate(name) => {
                let d = decl_of(graph, name).ok_or_else(|| {
                    ShaderError(format!(
                        "pass `{}` reads unknown intermediate `{name}`",
                        pass.name
                    ))
                })?;
                if matches!(d.format, TexFormat::Reduction { .. }) {
                    src.push_str(&format!(
                        "@group(2) @binding({b}) var<storage, read> buf_{name}: array<u32>;\n"
                    ));
                    g2.push(Bind::StorageRead);
                } else {
                    src.push_str(&format!(
                        "@group(2) @binding({b}) var tex_{name}: texture_2d<f32>;\n"
                    ));
                    g2.push(Bind::Texture);
                }
            }
        }
    }
    let b = g2.len();
    match pass.writes.format {
        TexFormat::Reduction { .. } => {
            src.push_str(&format!("@group(2) @binding({b}) var<storage, read_write> core_out_buf: array<atomic<u32>>;\n"));
            g2.push(Bind::StorageRw);
        }
        f => {
            let fmt = tex_format(f);
            src.push_str(&format!(
                "@group(2) @binding({b}) var core_out: texture_storage_2d<{}, write>;\n",
                wgsl_format(fmt)
            ));
            g2.push(Bind::StorageTex(fmt));
        }
    }
    src.push_str(&format!(
        "\n// ── {} / pass {} ──\n{}\n",
        def.id, pass.name, pass.wgsl
    ));
    finish(src, g1, g2, "main")
}
