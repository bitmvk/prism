pub use super::WORKING;
use super::budget;
use super::globals::OUTPUT_GROUP;
use super::pass_reads::PassReads;
use super::repeatable::can_run_many_times_in_one_invocation;
use super::{
    IncludableBy, ShaderError, ValidatedModule, check_tool_names, declared_names, line_marker,
    mangle_names, parse, prelude, tool_decls, validate_module, validate_source, without_comments,
    words,
};
use crate::tool::{
    FilterGraph, InputKind, Pass, PassForm, TexFormat, TexRef, Tool, ToolKind, ToolOutput,
};
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Bind {
    Uniform,
    RingUniform,
    Texture,
    StorageTex(wgpu::TextureFormat),
    StorageTexReadWrite(wgpu::TextureFormat),
}

#[derive(Hash)]
struct ShaderContent<'a> {
    src: &'a str,
    g1: &'a [Bind],
    g2: &'a [Bind],
    entry: &'a str,
    budget: Option<u32>,
}

const DIGEST_WORDS: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ShaderUnitId {
    content_hash: u64,
    digest_under_secret_keys: [u64; DIGEST_WORDS],
}

impl ShaderUnitId {
    fn of(content: ShaderContent) -> Self {
        use std::hash::{BuildHasher, BuildHasherDefault, RandomState};
        static KEYS_NO_SHADER_AUTHOR_KNOWS: std::sync::LazyLock<RandomState> =
            std::sync::LazyLock::new(RandomState::new);
        ShaderUnitId {
            content_hash: BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default(
            )
            .hash_one(&content),
            digest_under_secret_keys: std::array::from_fn(|word| {
                KEYS_NO_SHADER_AUTHOR_KNOWS.hash_one((word, &content))
            }),
        }
    }

    pub(crate) fn content_hash(&self) -> u64 {
        self.content_hash
    }

    fn of_unit(src: &str, g1: &[Bind], g2: &[Bind], entry: &str, budget: Option<u32>) -> Self {
        Self::of(ShaderContent {
            src,
            g1,
            g2,
            entry,
            budget,
        })
    }
}

impl Eq for ShaderUnitId {}

impl std::hash::Hash for ShaderUnitId {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        state.write_u64(self.content_hash);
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
    pub(crate) made_from: Vec<ToolShaders>,
    pub(crate) reads: PassReads,
    pub(crate) run_can_repeat: bool,
    validated_as_dispatched: Option<Arc<ValidatedModule>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ToolShaders(pub u64);

impl ToolShaders {
    pub(crate) fn of(units: &[ShaderUnit]) -> Self {
        use std::hash::{BuildHasher, BuildHasherDefault};
        let hashes: Vec<u64> = units.iter().map(|u| u.id.content_hash()).collect();
        Self(
            BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default()
                .hash_one(hashes),
        )
    }
}

impl ShaderUnit {
    pub(crate) fn core(
        src: String,
        validated: ValidatedModule,
        g1: Vec<Bind>,
        g2: Vec<Bind>,
    ) -> ShaderUnit {
        let module = validated.module.clone();
        let workgroup = module.entry_points[0].workgroup_size;
        let entry = module.entry_points[0].name.clone();
        ShaderUnit {
            id: ShaderUnitId::of_unit(&src, &g1, &g2, &entry, None),
            src,
            module,
            budget: None,
            g1,
            g2,
            entry,
            workgroup,
            made_from: Vec::new(),
            reads: PassReads::everything(),
            run_can_repeat: false,
            validated_as_dispatched: Some(Arc::new(validated)),
        }
    }

    pub(crate) fn without_its_validated_module(self) -> ShaderUnit {
        ShaderUnit {
            validated_as_dispatched: None,
            ..self
        }
    }

    fn without_a_loop_budget(self) -> ShaderUnit {
        ShaderUnit {
            id: ShaderUnitId::of_unit(&self.src, &self.g1, &self.g2, &self.entry, None),
            budget: None,
            ..self.without_its_validated_module()
        }
    }

    pub(crate) fn validated(&self, with_loop_budget: bool) -> Option<&ValidatedModule> {
        (self.validated_as_dispatched.as_deref())
            .filter(|_| with_loop_budget || self.budget.is_none())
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
            Bind::StorageTexReadWrite(f) => {
                format!("texture_storage_2d<{}, read_write>", wgsl_format(*f))
            }
            Bind::Uniform | Bind::RingUniform => {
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
        wgpu::TextureFormat::Rg32Float => "rg32float",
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

const WORKGROUP_STORAGE_BYTES: u32 = 16384;

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkgroupMemory {
    Refused,
    UpToTheWebGpuMinimum,
}

fn workgroup_bytes(module: &naga::Module) -> u32 {
    (module.global_variables.iter())
        .filter(|(_, g)| g.space == naga::AddressSpace::WorkGroup)
        .map(|(_, g)| module.types[g.ty].inner.size(module.to_ctx()))
        .sum()
}

fn with_overrides_at_their_defaults(module: naga::Module) -> Result<naga::Module, ShaderError> {
    if module.overrides.is_empty() {
        return Ok(module);
    }
    let refused = |cause: String| ShaderError::from(format!("`override` constants: {cause}"));
    let info = validate_module(&module).map_err(|e| refused(e.as_inner().to_string()))?;
    let (resolved, _) = naga::back::pipeline_constants::process_overrides(
        &module,
        &info,
        None,
        &naga::back::PipelineConstants::default(),
    )
    .map_err(|e| refused(e.to_string()))?;
    Ok(resolved.into_owned())
}

type ValidatedWithItsBudget =
    Result<ValidatedModule, Box<naga::WithSpan<naga::valid::ValidationError>>>;

fn parse_and_validate_with_a_loop_budget(
    src: &str,
    budget: u32,
) -> Result<(naga::Module, ValidatedWithItsBudget), ShaderError> {
    let parsed = parse(src)?;
    let validated_as_written = !parsed.overrides.is_empty();
    if validated_as_written {
        validate_source(src, &parsed)?;
    }
    let module = with_overrides_at_their_defaults(parsed)?;
    let mut budgeted = module.clone();
    budget::apply(&mut budgeted, budget);
    let budgeted = validate_module(&budgeted).map(|info| ValidatedModule {
        module: Arc::new(budgeted),
        info,
    });
    if budgeted.is_err() && !validated_as_written {
        validate_source(src, &module)?;
    }
    Ok((module, budgeted))
}

fn validate_tool_unit(
    src: String,
    g1: Vec<Bind>,
    g2: Vec<Bind>,
    entry: &str,
    tools: &[&Tool],
    workgroup_memory: WorkgroupMemory,
) -> Result<ShaderUnit, ShaderError> {
    let budget = tools.iter().map(|d| d.loop_budget).sum();
    let (module, budgeted) = parse_and_validate_with_a_loop_budget(&src, budget)?;
    let bound = module
        .global_variables
        .iter()
        .filter(|(_, g)| g.binding.is_some())
        .count();
    if bound != CORE_BINDINGS + g1.len() + g2.len() {
        return Err(ShaderError::from(
            "tool shaders may not declare bindings (`@group`/`@binding`): the app generates \
             them from tool.toml"
                .to_string(),
        ));
    }
    let declarable = |space: naga::AddressSpace| match space {
        naga::AddressSpace::Private => true,
        naga::AddressSpace::WorkGroup => workgroup_memory == WorkgroupMemory::UpToTheWebGpuMinimum,
        _ => false,
    };
    if let Some((_, g)) =
        (module.global_variables.iter()).find(|(_, g)| g.binding.is_none() && !declarable(g.space))
    {
        return Err(ShaderError::from(format!(
            "`{}`: tool shaders may only declare `var<private>` module variables, and a raw \
             pass `var<workgroup>` ones too",
            g.name.as_deref().unwrap_or("?")
        )));
    }
    let shared = workgroup_bytes(&module);
    if shared > WORKGROUP_STORAGE_BYTES {
        return Err(ShaderError::from(format!(
            "`var<workgroup>` variables take {shared} bytes, over the {WORKGROUP_STORAGE_BYTES} \
             every WebGPU device has"
        )));
    }
    let [ep] = module.entry_points.as_slice() else {
        return Err(ShaderError::from(
            "tool shaders may not declare entry points (`@compute`…) other than a raw pass's \
             `main`: the app generates them"
                .to_string(),
        ));
    };
    if ep.name != entry || ep.stage != naga::ShaderStage::Compute {
        return Err(ShaderError::from(format!(
            "missing entry point `{entry}` (a raw pass declares `@compute fn main`)"
        )));
    }
    let workgroup = ep.workgroup_size;
    let budgeted =
        budgeted.map_err(|e| ShaderError::from(format!("loop budget: {}", e.as_inner())))?;
    Ok(ShaderUnit {
        id: ShaderUnitId::of_unit(&src, &g1, &g2, entry, Some(budget)),
        src,
        module: Arc::new(module),
        budget: Some(budget),
        g1,
        g2,
        entry: entry.to_string(),
        workgroup,
        made_from: Vec::new(),
        reads: PassReads::everything(),
        run_can_repeat: false,
        validated_as_dispatched: Some(Arc::new(budgeted)),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Probe {
    Given,
    NotGiven,
}

impl Probe {
    fn to_a_pass_of(def: &Tool) -> Self {
        match (&def.kind, def.output) {
            (ToolKind::Filter(_), ToolOutput::Image) => Self::Given,
            _ => Self::NotGiven,
        }
    }
}

fn check_tool_text(
    wgsl: &str,
    label: &str,
    input: InputKind,
    probe: Probe,
) -> Result<(), ShaderError> {
    static INTERNAL: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static READS_THE_PROBE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let internal = INTERNAL.get_or_init(|| {
        regex::Regex::new(&format!(r"\b(core_globals|{}\w*)", super::GENERATED_PREFIX)).unwrap()
    });
    let reads_the_probe =
        READS_THE_PROBE.get_or_init(|| regex::Regex::new(r"\bcore_probe\w*").unwrap());
    let (mut file, mut n) = (label.to_string(), 0);
    for (code, raw) in without_comments(wgsl).lines().zip(wgsl.lines()) {
        if let Some((f, l)) = super::marker(raw) {
            check_the_tool_may_include(f, input)
                .map_err(|why| ShaderError::from(format!("{file}:{}: {why}", n + 1)))?;
            (file, n) = (f.to_string(), l - 1);
            continue;
        }
        n += 1;
        if file.starts_with("core/") {
            continue;
        }
        let at = |what: String| ShaderError::from(format!("{file}:{n}: {what}"));
        for word in ["enable", "requires"] {
            if code
                .trim_start()
                .strip_prefix(word)
                .is_some_and(|r| r.starts_with([' ', '\t']))
            {
                return Err(at(format!("tool shaders may not use `{word}` directives")));
            }
        }
        if let Some(m) = internal.find(code) {
            return Err(at(format!(
                "`{}` is the app's; tool shaders use the `core_*` functions instead",
                m.as_str()
            )));
        }
        if probe == Probe::NotGiven
            && let Some(m) = reads_the_probe.find(code)
        {
            return Err(at(format!(
                "`{}` has no probe to read here: only the passes of a filter that writes an image and the shader of an `input = \"mosaic\"` pixel tool are given it",
                m.as_str()
            )));
        }
    }
    Ok(())
}

fn check_the_tool_may_include(module: &str, input: InputKind) -> Result<(), String> {
    match super::core_module_includable_by(module) {
        Some(IncludableBy::MosaicTools) if input != InputKind::Mosaic => Err(format!(
            "`{module}` reads the noise of the raw mosaic: only `input = \"mosaic\"` tools may include it"
        )),
        _ => Ok(()),
    }
}

fn tool_block(
    def: &Tool,
    i: usize,
    base: u32,
    body: &str,
    probe: Probe,
) -> Result<(String, Vec<Bind>), ShaderError> {
    check_tool_text(body, &def.id.0, def.input, probe)?;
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PixelResult {
    Mosaic,
    Mask,
    Image,
}

impl PixelResult {
    pub(crate) fn of(def: &Tool) -> Self {
        match (def.input, def.output) {
            (InputKind::Mosaic, _) => Self::Mosaic,
            (_, ToolOutput::Mask) => Self::Mask,
            _ => Self::Image,
        }
    }

    pub(crate) fn of_a_run<'t>(tools: impl IntoIterator<Item = &'t Tool>) -> Self {
        (tools.into_iter().map(Self::of))
            .reduce(|first, next| {
                assert_eq!(first, next, "the tools of one pixel run write one result");
                first
            })
            .expect("a pixel run has a tool")
    }

    pub(crate) fn probe(self) -> Probe {
        match self {
            Self::Mosaic => Probe::Given,
            Self::Mask | Self::Image => Probe::NotGiven,
        }
    }

    pub(crate) fn format(self) -> wgpu::TextureFormat {
        match self {
            Self::Mosaic | Self::Mask => wgpu::TextureFormat::R32Float,
            Self::Image => super::WORKING,
        }
    }
}

pub(crate) fn pixel_unit(tools: &[&Tool]) -> Result<ShaderUnit, ShaderError> {
    let result = PixelResult::of_a_run(tools.iter().copied());
    let mut src = format!("{}\n{}", line_marker(1, "<prelude>"), prelude());
    let mut g1 = Vec::new();
    let mut body = String::new();
    for (i, def) in tools.iter().enumerate() {
        let wgsl = (def.kind.pixel_wgsl())
            .ok_or_else(|| ShaderError::from(format!("{} has no pixel shader", def.id)))?;
        let (block, binds) = tool_block(def, i, g1.len() as u32, wgsl, result.probe())?;
        src.push_str(&format!("\n{block}\n"));
        g1.extend(binds);
        let ctx = format!("core_internal_ctx(px, t{i}_params.core_frame)");
        if result == PixelResult::Mask {
            body.push_str(&format!(
                "    let m = t{i}_apply(c, {ctx}, t{i}_params);\n    textureStore(core_out, px, vec4f(m, 0.0, 0.0, 1.0));\n    return;\n"
            ));
        } else {
            body.push_str(&format!(
                "    c = core_internal_blend(c, t{i}_apply(c, {ctx}, t{i}_params), t{i}_params.core_opacity, t{i}_params.core_blend);\n"
            ));
        }
    }
    let outputs = [("core_out", Bind::StorageTex(result.format()))];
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
    validate_tool_unit(
        src,
        g1,
        outputs.map(|(_, b)| b).to_vec(),
        "core_main",
        tools,
        WorkgroupMemory::Refused,
    )
}

fn with_its_reads(unit: ShaderUnit) -> ShaderUnit {
    let validated = (unit.validated(true)).expect("a tool unit is validated as it is assembled");
    ShaderUnit {
        reads: PassReads::of(&validated.module, &validated.info),
        ..unit
    }
}

pub(crate) fn dab_unit(def: &Tool) -> Result<ShaderUnit, ShaderError> {
    let Some(brush) = def.brush() else {
        return Err(ShaderError::from(format!("{} is not a brush", def.id)));
    };
    let (block, mut g1) = tool_block(def, 0, 0, &brush.wgsl, Probe::NotGiven)?;
    g1[0] = Bind::RingUniform;
    let outputs = [(
        "core_coverage",
        Bind::StorageTexReadWrite(wgpu::TextureFormat::R32Float),
    )];
    let src = format!(
        "{}\n{}\n{block}\n{}\n{}\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   if (id.x >= core_globals.render_size.x || id.y >= core_globals.render_size.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy) + core_globals.input_origin - core_globals.origin;\n\
         \x20   core_internal_dab_base_value = textureLoad(core_coverage, px).r;\n\
         \x20   let m = t0_apply(vec4f(0.0), core_internal_ctx(px, t0_params.core_frame), t0_params);\n\
         \x20   textureStore(core_coverage, px, vec4f(m, 0.0, 0.0, 1.0));\n}}\n",
        line_marker(1, "<prelude>"),
        prelude(),
        generated_code_marker(),
        output_decls(&outputs),
    );
    Ok(with_its_reads(validate_tool_unit(
        src,
        g1,
        outputs.map(|(_, b)| b).to_vec(),
        "core_main",
        &[def],
        WorkgroupMemory::Refused,
    )?))
}

pub(crate) const LOOKS_UNDER_A_DAB: &str = "image_under_dab";
pub(crate) const WHAT_A_DAB_FOUND: &str = "core_image_under_dab";
const THE_TOOL_IN_ITS_UNIT: &str = "t0_";

pub(crate) fn looks_under_its_dabs(dab_unit: &ShaderUnit) -> bool {
    let looks_under_a_dab = format!("{THE_TOOL_IN_ITS_UNIT}{LOOKS_UNDER_A_DAB}");
    (dab_unit.module.functions.iter())
        .any(|(_, f)| f.name.as_deref() == Some(looks_under_a_dab.as_str()))
}

pub(crate) fn image_under_dabs_unit(def: &Tool) -> Result<ShaderUnit, ShaderError> {
    let Some(brush) = def.brush() else {
        return Err(ShaderError::from(format!("{} is not a brush", def.id)));
    };
    let (block, mut g1) = tool_block(def, 0, 0, &brush.wgsl, Probe::NotGiven)?;
    g1[0] = Bind::RingUniform;
    let outputs = [("core_out", Bind::StorageTex(WORKING))];
    let dabs = format!("{THE_TOOL_IN_ITS_UNIT}params.{}", brush.strokes);
    let src = format!(
        "{}\n{}\n{block}\n{}\n{}\
         @compute @workgroup_size({}, 1)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   if (id.x >= {dabs}.count || id.y != 0u) {{ return; }}\n\
         \x20   let found = {THE_TOOL_IN_ITS_UNIT}{LOOKS_UNDER_A_DAB}(core_dab({dabs}, id.x), {THE_TOOL_IN_ITS_UNIT}params);\n\
         \x20   textureStore(core_out, vec2i(id.xy), found);\n}}\n",
        line_marker(1, "<prelude>"),
        prelude(),
        generated_code_marker(),
        output_decls(&outputs),
        super::DAB_CHUNK,
    );
    Ok(with_its_reads(validate_tool_unit(
        src,
        g1,
        outputs.map(|(_, b)| b).to_vec(),
        "core_main",
        &[def],
        WorkgroupMemory::Refused,
    )?))
}

pub fn geometry_unit(tools: &[&Tool]) -> Result<ShaderUnit, ShaderError> {
    let mut src = format!("{}\n{}", line_marker(1, "<prelude>"), prelude());
    let mut g1 = Vec::new();
    for (i, def) in tools.iter().enumerate() {
        let ToolKind::Geometry(g) = &def.kind else {
            return Err(ShaderError::from(format!(
                "{} is not a Geometry tool",
                def.id
            )));
        };
        let (block, binds) = tool_block(def, i, g1.len() as u32, &g.inverse_wgsl, Probe::NotGiven)?;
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
         struct CoreInternalMapped {{ at_px: vec2f, inside: bool }}\n\
         fn core_internal_input_under(out_pos: vec2f, px: vec2i) -> CoreInternalMapped {{\n\
         \x20   var q = out_pos;\n\
         \x20   var inside = true;\n{inverse_maps}\
         \x20   return CoreInternalMapped(q * core_px_per_pt(), inside);\n}}\n\
         @compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
         \x20   let dims = textureDimensions(core_out);\n\
         \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
         \x20   let px = vec2i(id.xy);\n\
         \x20   let centre = vec2f(px) + 0.5;\n\
         \x20   let here = core_internal_input_under(min(core_px_to_pos(centre), core_globals.frame - vec2f(1e-6)), px);\n\
         \x20   var c = core_internal_outside_frame();\n\
         \x20   if (here.inside) {{\n\
         \x20       let right = core_internal_input_under(core_px_to_pos(centre + vec2f(1.0, 0.0)), px);\n\
         \x20       let left = core_internal_input_under(core_px_to_pos(centre - vec2f(1.0, 0.0)), px);\n\
         \x20       let below = core_internal_input_under(core_px_to_pos(centre + vec2f(0.0, 1.0)), px);\n\
         \x20       let above = core_internal_input_under(core_px_to_pos(centre - vec2f(0.0, 1.0)), px);\n\
         \x20       let dx_back = select(vec2f(1.0, 0.0), here.at_px - left.at_px, left.inside);\n\
         \x20       let dy_back = select(vec2f(0.0, 1.0), here.at_px - above.at_px, above.inside);\n\
         \x20       let dx = select(dx_back, right.at_px - here.at_px, right.inside);\n\
         \x20       let dy = select(dy_back, below.at_px - here.at_px, below.inside);\n\
         \x20       c = core_internal_sample_input(here.at_px, dx, dy);\n\
         \x20   }}\n\
         \x20   textureStore(core_out, px, c);\n}}\n",
        generated_code_marker(),
        output_decls(&outputs),
    ));
    validate_tool_unit(
        src,
        g1,
        outputs.map(|(_, b)| b).to_vec(),
        "core_main",
        tools,
        WorkgroupMemory::Refused,
    )
}

fn decl_of<'a>(graph: &'a FilterGraph, name: &str) -> Option<&'a crate::tool::TexDecl> {
    graph
        .passes
        .iter()
        .map(|p| &p.writes)
        .find(|w| w.name == name)
}

fn images_read_by(graph: &FilterGraph, pass: &Pass) -> Result<Vec<(String, Bind)>, ShaderError> {
    let mut images: Vec<(String, Bind)> = Vec::new();
    for r in &pass.reads {
        let b = images.len();
        let name = match r {
            TexRef::Input => continue,
            TexRef::Mask => "core_mask".to_string(),
            TexRef::Coverage => "core_coverage".to_string(),
            TexRef::Intermediate(name) => {
                decl_of(graph, name).ok_or_else(|| {
                    ShaderError::from(format!(
                        "pass `{}` reads unknown intermediate `{name}`",
                        pass.name
                    ))
                })?;
                match pass.form {
                    PassForm::Raw(_) => format!("tex_{name}"),
                    PassForm::Run => format!("core_internal_read_{b}"),
                }
            }
        };
        images.push((name, Bind::Texture));
    }
    Ok(images)
}

const RUN: &str = "run";

pub(crate) fn writes_what_a_resample_reads(pass: &Pass) -> bool {
    pass.form == PassForm::Run
        && pass.writes.format == TexFormat::Rgba32f
        && pass.writes.scale == 1.0
}

pub(crate) fn pass_inside_the_resample_unit(
    def: &Tool,
    graph: &FilterGraph,
    pass: &Pass,
) -> Result<ShaderUnit, ShaderError> {
    assert!(
        writes_what_a_resample_reads(pass),
        "a resample averages one rgba texel of the pass per source texel"
    );
    const RESAMPLE_BINDINGS: u32 = 1;
    const ENTRY: &str = "main";
    let resample = crate::internal::resample_in_chunks_of_a_pass();
    let (block, tool_binds) = tool_block(
        def,
        0,
        RESAMPLE_BINDINGS,
        &pass.wgsl,
        Probe::to_a_pass_of(def),
    )?;
    let g1: Vec<Bind> = std::iter::once(Bind::RingUniform)
        .chain(tool_binds)
        .collect();
    let mut outputs = images_read_by(graph, pass)?;
    let images: Vec<String> = outputs.iter().map(|(name, _)| name.clone()).collect();
    outputs.push(("core_out".into(), Bind::StorageTex(WORKING)));
    let named: Vec<(&str, Bind)> = (outputs.iter())
        .map(|(n, b)| (n.as_str(), b.clone()))
        .collect();
    let src = format!(
        "{}\n{}\n{}\n{}{block}\n{}\n{}",
        line_marker(1, "<prelude>"),
        prelude(),
        generated_code_marker(),
        resample.uniform,
        generated_code_marker(),
        output_decls(&named),
    );
    let g2: Vec<Bind> = outputs.into_iter().map(|(_, b)| b).collect();
    let call = RunCall {
        pass,
        prefix: THE_TOOL_IN_ITS_UNIT,
        params: &format!("{THE_TOOL_IN_ITS_UNIT}params"),
        images: &images,
    };
    let unit = unit_calling_run(&call, &src, |run| {
        let src = format!(
            "{src}fn source_texel(at: vec2i) -> vec4f {{\n\
             \x20   let dims = textureDimensions(core_input);\n\
             \x20   let px = clamp(at, vec2i(0), vec2i(dims) - 1);\n\
             \x20   return {run};\n}}\n{}",
            resample.wgsl
        );
        validate_tool_unit(
            src,
            g1.clone(),
            g2.clone(),
            ENTRY,
            &[def],
            WorkgroupMemory::UpToTheWebGpuMinimum,
        )
    })?;
    let run = format!("{THE_TOOL_IN_ITS_UNIT}{RUN}");
    match can_run_many_times_in_one_invocation(&unit.module, &run) {
        true => Ok(unit.without_a_loop_budget()),
        false => Err(ShaderError::from(format!(
            "pass `{}` cannot run once for every source texel one invocation loads",
            pass.name
        ))),
    }
}

struct RunCall<'a> {
    pass: &'a Pass,
    prefix: &'a str,
    params: &'a str,
    images: &'a [String],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RunReturns {
    Scalar,
    Rgba,
}

impl RunCall<'_> {
    fn expression(&self, returns: RunReturns) -> String {
        let arguments: String = (self.images.iter())
            .map(|image| format!(", {image}"))
            .collect();
        let call = format!(
            "{}{RUN}(PassCtx(px, dims), {}{arguments})",
            self.prefix, self.params
        );
        match returns {
            RunReturns::Scalar => format!("vec4f({call}, 0.0, 0.0, 1.0)"),
            RunReturns::Rgba => call,
        }
    }
}

fn run_returns_by_its_text(wgsl: &str) -> RunReturns {
    let code = without_comments(wgsl);
    let declares_a_scalar = (code.split_once(&format!("fn {RUN}(")))
        .and_then(|(_, parameters_on)| parameters_on.split_once(')'))
        .and_then(|(_, after_parameters)| after_parameters.trim_start().strip_prefix("->"))
        .is_some_and(|returned| returned.trim_start().starts_with("f32"));
    match declares_a_scalar {
        true => RunReturns::Scalar,
        false => RunReturns::Rgba,
    }
}

fn unit_calling_run(
    call: &RunCall,
    source_without_the_call: &str,
    unit_around: impl Fn(&str) -> Result<ShaderUnit, ShaderError>,
) -> Result<ShaderUnit, ShaderError> {
    let guessed = run_returns_by_its_text(&call.pass.wgsl);
    if let Ok(unit) = unit_around(&call.expression(guessed))
        && run_returns(&unit.module, call).is_ok_and(|declared| declared == guessed)
    {
        return Ok(unit);
    }
    let declared = run_returns(&parse(source_without_the_call)?, call)?;
    unit_around(&call.expression(declared))
}

pub fn pass_unit(def: &Tool, graph: &FilterGraph, pass: &Pass) -> Result<ShaderUnit, ShaderError> {
    check_tool_text(
        &pass.wgsl,
        &format!("{} pass {}", def.id, pass.name),
        def.input,
        Probe::to_a_pass_of(def),
    )?;
    let form = pass.form;
    let uniform = match form {
        PassForm::Raw(_) => "params",
        PassForm::Run => "core_internal_params",
    };
    let mut src = format!(
        "{}\n{}\n{}\n",
        line_marker(1, "<prelude>"),
        prelude(),
        generated_code_marker()
    );
    let (decls, n) = tool_decls(&def.params, 0, uniform);
    src.push_str(&format!("{decls}\n"));
    let g1: Vec<Bind> = std::iter::once(Bind::Uniform)
        .chain((1..n).map(|_| Bind::Texture))
        .collect();
    let mut outputs = images_read_by(graph, pass)?;
    let run_texture_args: Vec<String> = outputs.iter().map(|(name, _)| name.clone()).collect();
    outputs.push((
        "core_out".into(),
        Bind::StorageTex(tex_format(pass.writes.format)),
    ));
    let named: Vec<(&str, Bind)> = (outputs.iter())
        .map(|(n, b)| (n.as_str(), b.clone()))
        .collect();
    src.push_str(&output_decls(&named));
    let (mut generated_names, g2): (Vec<String>, Vec<Bind>) = outputs.into_iter().unzip();
    if form == PassForm::Run {
        generated_names.push("core_main".into());
    }
    let label = format!("{} pass {}", def.id, pass.name);
    src.push_str(&format!(
        "\n// ── {} / pass {} ──\n{}\n{}\n",
        def.id,
        pass.name,
        line_marker(1, &label),
        pass.wgsl
    ));
    let assembled = match form {
        PassForm::Raw(_) => validate_tool_unit(
            src,
            g1,
            g2,
            "main",
            &[def],
            WorkgroupMemory::UpToTheWebGpuMinimum,
        ),
        PassForm::Run => {
            let call = RunCall {
                pass,
                prefix: "",
                params: "core_internal_params",
                images: &run_texture_args,
            };
            unit_calling_run(&call, &src, |run| {
                let src = format!(
                    "{src}{}\n@compute @workgroup_size(8, 8)\nfn core_main(@builtin(global_invocation_id) id: vec3u) {{\n\
                     \x20   let dims = textureDimensions(core_out);\n\
                     \x20   if (id.x >= dims.x || id.y >= dims.y) {{ return; }}\n\
                     \x20   let px = vec2i(id.xy);\n\
                     \x20   textureStore(core_out, px, {run});\n}}\n",
                    generated_code_marker(),
                );
                validate_tool_unit(
                    src,
                    g1.clone(),
                    g2.clone(),
                    "core_main",
                    &[def],
                    WorkgroupMemory::Refused,
                )
            })
        }
    };
    let mut unit = with_its_reads(assembled?);
    unit.run_can_repeat = can_run_many_times_in_one_invocation(&unit.module, RUN);
    let code = without_comments(&pass.wgsl);
    let names = declared_names(&unit.module, &words(&code));
    check_tool_names(names.iter().filter(|n| !generated_names.contains(n)))?;
    Ok(unit)
}

fn run_returns(module: &naga::Module, call: &RunCall) -> Result<RunReturns, ShaderError> {
    use naga::{ImageClass, ImageDimension, ScalarKind, TypeInner, VectorSize};
    let &RunCall { pass, prefix, .. } = call;
    let reads = call.images.len();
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
        .find(|(_, f)| f.name.as_deref() == Some(format!("{prefix}{RUN}").as_str()))
    else {
        return Err(ShaderError::from(want));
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
        && named(f.arguments[1].ty, &format!("{prefix}Params"))
        && f.arguments[2..].iter().all(|a| texture(a.ty));
    let scalar = match f.result.as_ref().map(|r| &ty(r.ty).inner) {
        Some(TypeInner::Scalar(s)) if *s == naga::Scalar::F32 => Some(RunReturns::Scalar),
        Some(TypeInner::Vector {
            size: VectorSize::Quad,
            scalar,
        }) if *scalar == naga::Scalar::F32 => Some(RunReturns::Rgba),
        _ => None,
    };
    match (args_ok, scalar) {
        (true, Some(returns)) => Ok(returns),
        _ => Err(ShaderError::from(want)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn shader_returning(declaration: &str) -> naga::Module {
        super::super::validate(&format!(
            "{declaration}\n@group(0) @binding(0) var<storage, read_write> out: f32;\n\
             @compute @workgroup_size(1)\nfn main() {{ out = gain * 2.0; }}"
        ))
        .unwrap()
    }

    #[test]
    fn a_unit_key_tells_apart_sources_and_budgets_by_more_than_the_lookup_hash() {
        let key = |src, budget| ShaderUnitId::of_unit(src, &[], &[], "main", budget);
        assert_eq!(key("a", None), key("a", None));
        assert_ne!(key("a", None), key("b", None));
        assert_ne!(key("a", None), key("a", Some(1)));
        let with_a_colliding_lookup_hash = ShaderUnitId {
            content_hash: key("a", None).content_hash,
            ..key("b", None)
        };
        assert_ne!(key("a", None), with_a_colliding_lookup_hash);
    }

    #[test]
    fn an_override_takes_its_default_so_the_shader_has_a_spirv_form() {
        let resolved =
            with_overrides_at_their_defaults(shader_returning("override gain: f32 = 1.5;"))
                .unwrap();
        let info = validate_module(&resolved).unwrap();
        naga::back::spv::write_vec(&resolved, &info, &Default::default(), None).unwrap();
    }

    #[test]
    fn an_override_without_a_default_is_refused_and_named() {
        let refused = with_overrides_at_their_defaults(shader_returning("override gain: f32;"))
            .unwrap_err()
            .message;
        assert!(refused.contains("gain"), "{refused}");
    }
}
