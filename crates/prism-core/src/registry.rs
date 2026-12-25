use crate::io::Cfa;
use crate::package::PackageError;
use crate::params::{ParamKind, ParamPath, ParamSpec, PathSeg};
use crate::tool::{
    CropControls, FrameEffect, Hook, HookOutcome, InputKind, Pass, PassForm, PassWrites, TexDecl,
    TexFormat, TexRef, ToolDef, ToolId, ToolKind, ToolOutput, When, WhenSkipped,
};
use crate::wgsl::assemble::{
    LOOKS_UNDER_A_DAB, ShaderUnit, WHAT_A_DAB_FOUND, dab_unit, geometry_unit,
    image_under_dabs_unit, looks_under_its_dabs, pass_unit, pixel_unit,
};
use crate::wgsl::{BlobAccessor, ToolFunctions, blob_texture_named_in_a_tool, list_item_ok};
use std::collections::BTreeMap;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("tool `{0}` is already registered")]
    Duplicate(ToolId),
    #[error("tool `{tool}`: {msg}")]
    Invalid { tool: ToolId, msg: String },
    #[error("tool `{tool}`{}: shader error\n{msg}", pass.as_ref().map(|p| format!(" pass `{p}`")).unwrap_or_default())]
    Shader {
        tool: ToolId,
        pass: Option<String>,
        msg: String,
        unresolved_name: Option<String>,
    },
    #[error("tool `{tool}` exceeds device limits: {msg}")]
    Limits { tool: ToolId, msg: String },
    #[error(transparent)]
    Package(#[from] PackageError),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceLimits {
    pub max_workgroup_invocations: u32,
}

impl DeviceLimits {
    pub fn of(gpu: &crate::gpu::GpuContext) -> Self {
        Self {
            max_workgroup_invocations: gpu.device.limits().max_compute_invocations_per_workgroup,
        }
    }

    pub const DESKTOP: DeviceLimits = DeviceLimits {
        max_workgroup_invocations: 256,
    };
    pub const MOBILE: DeviceLimits = DeviceLimits {
        max_workgroup_invocations: 128,
    };
}

pub trait Extension {
    fn register(&self, reg: &mut Registry) -> Result<(), RegisterError>;
}

#[derive(Clone)]
pub struct Registry {
    tools: BTreeMap<ToolId, ValidatedTool>,
    limits: DeviceLimits,
    failed_migrations: Arc<crate::lock::Leaf<std::collections::HashSet<FailedMigration>>>,
}

const MIGRATION_FAILURES_REMEMBERED: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct FailedMigration {
    instance_content: u64,
    definition_content: u64,
}

#[derive(Clone)]
pub struct ValidatedTool {
    def: Arc<ToolDef>,
    widest_workgroup_invocations: u32,
    reads_frame_placement: bool,
    may_read_what_other_tools_share: bool,
    shaders: crate::wgsl::assemble::ToolShaders,
}

impl ValidatedTool {
    pub fn new(mut def: ToolDef) -> Result<Self, RegisterError> {
        zero_the_outputs_of_raw_passes(&mut def);
        Self::trusting_raw_pass_declarations(def)
    }

    pub fn from_the_checked_catalogue(def: ToolDef) -> Result<Self, RegisterError> {
        Self::trusting_raw_pass_declarations(def)
    }

    fn trusting_raw_pass_declarations(def: ToolDef) -> Result<Self, RegisterError> {
        let invalid = |msg: String| RegisterError::Invalid {
            tool: def.id.clone(),
            msg,
        };
        check_schema(&def).map_err(invalid)?;
        check_hooks_against_the_manifest(&def).map_err(invalid)?;
        check_kind(&def).map_err(invalid)?;
        check_migration_steps(&def).map_err(invalid)?;
        let units = build_units(&def).map_err(|e| match blob_named_directly(&def, &e) {
            Some(why) => invalid(why),
            None => e,
        })?;
        check_declarations_against_shaders(&def, &units).map_err(invalid)?;
        let widest_workgroup_invocations = units
            .iter()
            .map(|u| u.workgroup.iter().product::<u32>())
            .max()
            .unwrap_or(0);
        let reads_frame_placement = reads_frame_placement(&def, &units);
        let may_read_what_other_tools_share = may_read_what_other_tools_share(&def, &units);
        Ok(Self {
            def: Arc::new(def),
            widest_workgroup_invocations,
            reads_frame_placement,
            may_read_what_other_tools_share,
            shaders: crate::wgsl::assemble::ToolShaders::of(&units),
        })
    }

    pub fn def(&self) -> &Arc<ToolDef> {
        &self.def
    }

    pub fn output_depends_on_frame(&self) -> bool {
        self.def.changes_frame()
            || self.def.callbacks.defines(crate::tool::Hook::Probe)
            || self.reads_frame_placement
    }

    pub fn fits(&self, limits: DeviceLimits) -> Result<(), RegisterError> {
        let n = self.widest_workgroup_invocations;
        match n > limits.max_workgroup_invocations {
            true => Err(RegisterError::Limits {
                tool: self.def.id.clone(),
                msg: format!(
                    "workgroup of {n} invocations (limit {})",
                    limits.max_workgroup_invocations
                ),
            }),
            false => Ok(()),
        }
    }
}

thread_local! {
    static SHADER_UNITS_ASSEMBLED: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

pub fn shader_units_assembled_on_this_thread() -> u64 {
    SHADER_UNITS_ASSEMBLED.with(|n| n.get())
}

pub const BITMAP_MASK: &str = "core.bitmap_mask";
const CORE_TOOL_ID_PREFIX: &str = "core.";

fn bitmap_mask() -> ValidatedTool {
    static DEF: std::sync::OnceLock<ValidatedTool> = std::sync::OnceLock::new();
    DEF.get_or_init(|| {
        let def = ToolDef::from_files(&|name| {
            Some(match name {
                "tool.toml" => include_bytes!("../tools/bitmap_mask/tool.toml").to_vec(),
                "shader.wgsl" => include_bytes!("../tools/bitmap_mask/shader.wgsl").to_vec(),
                "icon.svg" => include_bytes!("../tools/bitmap_mask/icon.svg").to_vec(),
                _ => return None,
            })
        })
        .expect("the core bitmap mask loads");
        assert_eq!(
            def.id.0, BITMAP_MASK,
            "the core bitmap mask's manifest names it"
        );
        let mask =
            ValidatedTool::from_the_checked_catalogue(def).expect("the core bitmap mask validates");
        mask.fits(DeviceLimits::MOBILE)
            .expect("the core bitmap mask fits every device");
        mask
    })
    .clone()
}

fn check_migration_steps(def: &ToolDef) -> Result<(), String> {
    if def.version == 0 {
        return Err("`version` starts at 1".into());
    }
    let declared = def.callbacks.migration_steps_from();
    let wanted: std::collections::BTreeSet<u32> = (1..def.version).collect();
    if let Some(missing) = wanted.difference(&declared).next() {
        return Err(format!(
            "`version = {}` needs a `migrate` step from every earlier version; none starts from {missing}",
            def.version
        ));
    }
    if let Some(extra) = declared.difference(&wanted).next() {
        return Err(format!(
            "`migrate` has a step from version {extra}, which is not earlier than `version = {}`",
            def.version
        ));
    }
    Ok(())
}

fn refuse_core_id(def: &ToolDef) -> Result<(), RegisterError> {
    match def.id.0.starts_with(CORE_TOOL_ID_PREFIX) {
        true => Err(RegisterError::Invalid {
            tool: def.id.clone(),
            msg: format!(
                "ids starting `{CORE_TOOL_ID_PREFIX}` belong to the tools the app defines itself"
            ),
        }),
        false => Ok(()),
    }
}

impl Registry {
    pub fn upgrade_instance(&self, inst: &mut crate::edit::Instance) {
        let Some(def) = self.tool(inst.tool()) else {
            return;
        };
        if inst.tool_version() < def.version {
            use crate::util::ContentHash;
            let attempt = FailedMigration {
                instance_content: (*inst).content_hash(),
                definition_content: def.content_key(),
            };
            if self.failed_migrations.lock().contains(&attempt) {
                return;
            }
            let params = match def
                .callbacks
                .migrate(inst.tool_version(), inst.params().clone())
            {
                HookOutcome::NotDefined => inst.params().clone(),
                HookOutcome::Value(params) => params,
                HookOutcome::Failed(failure) => {
                    if failure.fault.explained_by_its_inputs() {
                        self.remember_failed_migration(attempt);
                    }
                    return;
                }
            };
            inst.adopt_migration_to(def, params);
        }
        if inst.tool_version() == def.version {
            inst.admit_params(def);
        }
    }

    fn remember_failed_migration(&self, attempt: FailedMigration) {
        let mut remembered = self.failed_migrations.lock();
        if remembered.len() >= MIGRATION_FAILURES_REMEMBERED {
            remembered.clear();
        }
        remembered.insert(attempt);
    }

    pub fn new(limits: DeviceLimits) -> Self {
        let mut reg = Self::empty(limits);
        let mask = bitmap_mask();
        reg.tools.insert(mask.def.id.clone(), mask);
        reg
    }

    fn empty(limits: DeviceLimits) -> Self {
        Self {
            tools: BTreeMap::new(),
            limits,
            failed_migrations: Default::default(),
        }
    }

    pub fn limits(&self) -> DeviceLimits {
        self.limits
    }

    pub fn install(&mut self, ext: &dyn Extension) -> Result<(), RegisterError> {
        ext.register(self)
    }

    #[cfg(feature = "test-util")]
    pub fn load_dir(&mut self, dir: &std::path::Path) -> Result<ToolId, RegisterError> {
        let def = ToolDef::from_dir(dir)?;
        let id = def.id.clone();
        self.add_tool(def)?;
        Ok(id)
    }

    pub fn tool(&self, id: &ToolId) -> Option<&ToolDef> {
        self.tools.get(id).map(|t| t.def.as_ref())
    }

    pub(crate) fn may_read_what_other_tools_share(&self, id: &ToolId) -> bool {
        (self.tools.get(id)).is_some_and(|tool| tool.may_read_what_other_tools_share)
    }

    pub fn bitmap_mask(&self) -> &ToolDef {
        self.tool(&ToolId::new(BITMAP_MASK))
            .expect("every registry holds the core bitmap mask")
    }

    pub fn output_depends_on_frame(&self, id: &ToolId) -> Option<bool> {
        self.tools
            .get(id)
            .map(ValidatedTool::output_depends_on_frame)
    }

    pub fn tool_arc(&self, id: &ToolId) -> Option<Arc<ToolDef>> {
        self.tools.get(id).map(|t| t.def.clone())
    }

    pub(crate) fn shaders_of(&self, id: &ToolId) -> Option<crate::wgsl::assemble::ToolShaders> {
        self.tools.get(id).map(|t| t.shaders)
    }

    pub(crate) fn every_tools_shaders(
        &self,
    ) -> std::collections::HashSet<crate::wgsl::assemble::ToolShaders> {
        self.tools.values().map(|t| t.shaders).collect()
    }

    pub fn tools(&self) -> impl Iterator<Item = &ToolDef> {
        self.tools.values().map(|t| t.def.as_ref())
    }

    pub fn add_tool(&mut self, def: ToolDef) -> Result<(), RegisterError> {
        refuse_core_id(&def)?;
        if self.tools.contains_key(&def.id) {
            return Err(RegisterError::Duplicate(def.tool.id));
        }
        self.add(ValidatedTool::new(def)?)
    }

    pub fn replace_tool(&mut self, def: ToolDef) -> Result<(), RegisterError> {
        refuse_core_id(&def)?;
        self.replace(ValidatedTool::new(def)?)
    }

    pub fn add(&mut self, tool: ValidatedTool) -> Result<(), RegisterError> {
        if self.tools.contains_key(&tool.def.id) {
            return Err(RegisterError::Duplicate(tool.def.id.clone()));
        }
        self.replace(tool)
    }

    pub fn replace(&mut self, tool: ValidatedTool) -> Result<(), RegisterError> {
        refuse_core_id(&tool.def)?;
        tool.fits(self.limits)?;
        self.tools.insert(tool.def.id.clone(), tool);
        Ok(())
    }
}

fn build_units(def: &ToolDef) -> Result<Vec<ShaderUnit>, RegisterError> {
    let units = assemble_units(def)?;
    SHADER_UNITS_ASSEMBLED.with(|n| n.set(n.get() + units.len() as u64));
    Ok(units)
}

fn assemble_units(def: &ToolDef) -> Result<Vec<ShaderUnit>, RegisterError> {
    let shader = |pass: Option<&str>, e: crate::wgsl::ShaderError| RegisterError::Shader {
        tool: def.id.clone(),
        pass: pass.map(str::to_string),
        msg: e.message,
        unresolved_name: e.unresolved_name,
    };
    let checked = |unit: Result<ShaderUnit, crate::wgsl::ShaderError>| {
        unit.map(ShaderUnit::without_its_validated_module)
    };
    match &def.kind {
        ToolKind::Brush(_) => {
            let mut units = vec![checked(dab_unit(def)).map_err(|e| shader(None, e))?];
            if looks_under_its_dabs(&units[0]) {
                units.push(checked(image_under_dabs_unit(def)).map_err(|e| shader(None, e))?);
            }
            Ok(units)
        }
        ToolKind::Pixel { .. } | ToolKind::RangeMask { .. } => {
            let (fmt, mask) = match (def.input, def.output) {
                (InputKind::Mosaic, _) => (wgpu::TextureFormat::R32Float, false),
                (_, ToolOutput::Mask) => (wgpu::TextureFormat::R32Float, true),
                _ => (crate::wgsl::WORKING, false),
            };
            Ok(vec![
                checked(pixel_unit(&[def], fmt, mask)).map_err(|e| shader(None, e))?,
            ])
        }
        ToolKind::Geometry(_) => Ok(vec![
            checked(geometry_unit(&[def])).map_err(|e| shader(None, e))?,
        ]),
        ToolKind::Filter(_) | ToolKind::Demosaic(_) => {
            let g = def.kind.graph().unwrap();
            let mut units = Vec::with_capacity(g.passes.len() + 1);
            if g.pixel.is_some() {
                let fmt = if def.output == ToolOutput::Mask {
                    wgpu::TextureFormat::R32Float
                } else {
                    crate::wgsl::WORKING
                };
                units.push(
                    checked(pixel_unit(&[def], fmt, def.output == ToolOutput::Mask))
                        .map_err(|e| shader(Some("pixel"), e))?,
                );
            }
            for p in &g.passes {
                units.push(checked(pass_unit(def, g, p)).map_err(|e| shader(Some(&p.name), e))?);
            }
            Ok(units)
        }
    }
}

fn check_schema(def: &ToolDef) -> Result<(), String> {
    let mut keys = std::collections::HashSet::new();
    for p in &def.params {
        if !keys.insert(&p.key) {
            return Err(format!("duplicate param key `{}`", p.key));
        }
        if !p.key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
            || p.key.starts_with("core_")
        {
            return Err(format!(
                "param key `{}` must be [A-Za-z0-9_] and not start with `core_`",
                p.key
            ));
        }
        fn nested(k: &ParamKind, key: &str, top: bool) -> Result<(), String> {
            match k {
                ParamKind::Blob if !top => Err("Blob params can't be nested in Struct/List".into()),
                ParamKind::List { item, .. } if !list_item_ok(item) => {
                    Err("List items may only contain plain numeric kinds".into())
                }
                ParamKind::List { item, .. } => nested(item, key, false),
                ParamKind::Struct { fields } => fields.iter().try_for_each(|f| {
                    if !a_path_string_can_name_field(&f.key) {
                        return Err(format!(
                            "struct `{key}`: field `{}` can't be named in a param path (a number, empty or dotted)",
                            f.key
                        ));
                    }
                    nested(&f.kind, &f.key, false)
                }),
                ParamKind::Enum { default, options, .. } => {
                    let mut seen = std::collections::HashSet::new();
                    for o in options {
                        let ok = !o.key.as_str().is_empty()
                            && (o.key.as_str().chars())
                                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_');
                        if !ok {
                            return Err(format!(
                                "enum `{key}`: option `{}` needs a key of [a-z0-9_] (got `{}`)",
                                o.label, o.key
                            ));
                        }
                        if !seen.insert(&o.key) {
                            return Err(format!("enum `{key}`: two options have the key `{}`", o.key));
                        }
                    }
                    if crate::params::option_index(options, default).is_none() {
                        return Err(format!("enum `{key}`: the default `{default}` is not one of its options"));
                    }
                    Ok(())
                }
                _ => Ok(()),
            }
        }
        nested(&p.kind, &p.key, true)?;
    }
    check_one_wheel_options(&def.params)
}

fn check_one_wheel_options(siblings: &[ParamSpec]) -> Result<(), String> {
    let is_a_wheel = |key: &String| {
        (siblings.iter()).any(|p| p.key == *key && matches!(p.kind, ParamKind::Wheel { .. }))
    };
    for p in siblings {
        match &p.kind {
            ParamKind::Struct { fields } => check_one_wheel_options(fields)?,
            ParamKind::Enum { options, .. } => {
                for o in options {
                    if let Some(other) = o.one_wheel.iter().find(|key| !is_a_wheel(key)) {
                        return Err(format!(
                            "enum `{}`: option `{}` puts `{other}` on one wheel, but no wheel beside the enum has that key",
                            p.key, o.key
                        ));
                    }
                }
            }
            _ => {}
        }
    }
    Ok(())
}

fn a_path_string_can_name_field(field: &str) -> bool {
    const ANY_STRUCT: &str = "s";
    ParamPath::parse(&format!("{ANY_STRUCT}.{field}")).is_ok_and(|path| {
        path.segments() == [PathSeg::Key(ANY_STRUCT.into()), PathSeg::Key(field.into())]
    })
}

const PIXEL_EXACT_SCALES_ON_8PX_ALIGNED_TILES: [f32; 4] = [1.0, 0.5, 0.25, 0.125];

fn params_that_may_leave_the_reader_without_its_texture<'p>(
    writer: &'p Pass,
    reader: &Pass,
) -> Option<&'p [ParamPath]> {
    let (When::AnyChanged(writer_needs), WhenSkipped::MakesNothing) =
        (&writer.when, writer.when_skipped())
    else {
        return None;
    };
    let reader_gated_within_writer = matches!(&reader.when, When::AnyChanged(reader_needs)
        if reader_needs.iter().all(|path| writer_needs.contains(path)));
    (!reader_gated_within_writer).then_some(writer_needs)
}

fn blob_named_directly(def: &ToolDef, e: &RegisterError) -> Option<String> {
    let RegisterError::Shader {
        unresolved_name: Some(named),
        ..
    } = e
    else {
        return None;
    };
    let blob = (def.params.iter())
        .filter(|p| matches!(p.kind, ParamKind::Blob))
        .find(|p| blob_texture_named_in_a_tool(&p.key) == *named)?;
    let accessors: Vec<String> = BlobAccessor::ALL
        .iter()
        .map(|a| format!("`{}`", a.name(&blob.key)))
        .collect();
    Some(format!(
        "`{named}` names the texture of blob param `{}`, which a tool shader cannot name; read the blob through {}",
        blob.key,
        accessors.join(", ")
    ))
}

const BRUSH_BASE: &str = "core_dab_base";
const THE_IMAGE: &str = "core_input";

fn zero_the_outputs_of_raw_passes(def: &mut ToolDef) {
    let graph = match &mut def.kind {
        ToolKind::Filter(g) => g,
        ToolKind::Demosaic(d) => &mut d.graph,
        _ => return,
    };
    for pass in &mut graph.passes {
        if pass.form == PassForm::Raw(PassWrites::EveryTexel) {
            pass.form = PassForm::Raw(PassWrites::SomeTexels);
        }
    }
}

fn may_read_what_other_tools_share(def: &ToolDef, units: &[ShaderUnit]) -> bool {
    (units.iter()).any(|unit| {
        ToolFunctions::of_unit(&unit.module).may_read_what_other_tools_share(&def.params)
    })
}

fn reads_frame_placement(def: &ToolDef, units: &[ShaderUnit]) -> bool {
    matches!(def.kind, ToolKind::Geometry(_))
        || units.iter().any(|u| {
            ToolFunctions::of_unit(&u.module)
            .read_frame_placement()
            .unwrap_or_else(|e| {
                panic!(
                    "{}: an assembled unit validated before it was kept, so its types resolve: {e}",
                    def.id
                )
            })
        })
}

fn check_declarations_against_shaders(def: &ToolDef, units: &[ShaderUnit]) -> Result<(), String> {
    if let ToolKind::Brush(brush) = &def.kind {
        let tool = ToolFunctions::of_unit(&units[0].module);
        if !tool.call(BRUSH_BASE) {
            return Err(format!(
                "a brush's shader builds on what earlier dabs left: it calls `{BRUSH_BASE}()`"
            ));
        }
        if brush.image_when.is_empty() && tool.read_global(THE_IMAGE) {
            return Err(format!(
                "a brush's dabs are cached without the image under them unless `image_when` in tool.toml names the params that make it read `{THE_IMAGE}`"
            ));
        }
        match (looks_under_its_dabs(&units[0]), tool.call(WHAT_A_DAB_FOUND)) {
            (false, true) => {
                return Err(format!(
                    "a brush that calls `{WHAT_A_DAB_FOUND}` defines `fn {LOOKS_UNDER_A_DAB}(dab: CoreDab, p: Params) -> vec4f`, which runs once for each dab"
                ));
            }
            (true, false) => {
                return Err(format!(
                    "`{LOOKS_UNDER_A_DAB}` runs once for each dab, but the shader never calls `{WHAT_A_DAB_FOUND}` to read what it found"
                ));
            }
            (true, true) if brush.image_when.is_empty() => {
                return Err(format!(
                    "`{LOOKS_UNDER_A_DAB}` runs only while the brush reads the image: `image_when` in tool.toml names the params that make it"
                ));
            }
            _ => {}
        }
    }
    Ok(())
}

fn check_hooks_against_the_manifest(def: &ToolDef) -> Result<(), String> {
    let needs = |key: &str, hook: &str| format!("`{key}` in tool.toml needs `{hook}` in tool.luau");
    if !def.callbacks.defines(Hook::Bake) && def.bake.is_some() {
        return Err(needs("bake", "bake"));
    }
    match (&def.pick, def.callbacks.defines(Hook::Pick)) {
        (Some(_), false) => return Err(needs("pick", "pick")),
        (None, true) => {
            return Err("`pick` in tool.luau needs `pick = \"<param path>\"` in tool.toml".into());
        }
        _ => {}
    }
    let crop_hooks_defined = CropControls::HOOKS
        .iter()
        .filter(|h| def.callbacks.defines(**h))
        .count();
    match (def.crop_controls(), crop_hooks_defined) {
        (Some(_), n) if n < CropControls::HOOKS.len() => {
            return Err("`[kind.crop]` in tool.toml needs `uncropped`, `cropping` and `framings` in tool.luau".into());
        }
        (None, n) if n > 0 || def.callbacks.defines(Hook::Cropped) => {
            return Err("`uncropped`, `cropping`, `cropped` and `framings` in tool.luau need `[kind.crop]` in tool.toml".into());
        }
        _ => {}
    }
    let fill_declared = def.crop_controls().is_some_and(|c| c.fill.is_some());
    match (fill_declared, def.callbacks.defines(Hook::FillBlocked)) {
        (true, false) => return Err(needs("kind.crop.fill", "fill_blocked")),
        (false, true) => {
            return Err(
                "`fill_blocked` in tool.luau needs `fill = \"<bool param>\"` in `[kind.crop]`"
                    .into(),
            );
        }
        _ => {}
    }
    Ok(())
}

fn check_kind(def: &ToolDef) -> Result<(), String> {
    let cb = &def.callbacks;
    match (def.identity, cb.defines(crate::tool::Hook::Identity)) {
        (crate::tool::Identity::ByHook, false) => {
            return Err("`identity = \"hook\"` in tool.toml needs `identity` in tool.luau".into());
        }
        (crate::tool::Identity::Never | crate::tool::Identity::AtDefaults, true) => {
            return Err("`identity` in tool.luau needs `identity = \"hook\"` in tool.toml".into());
        }
        _ => {}
    }
    if def.identity != crate::tool::Identity::Never && matches!(def.kind, ToolKind::Demosaic(_)) {
        return Err(
            "a demosaic tool's `identity` is never: skipping one would leave mosaic data".into(),
        );
    }
    if matches!(def.kind, ToolKind::RangeMask { .. } | ToolKind::Brush(_))
        && (def.output != ToolOutput::Mask || def.input != InputKind::Rgb)
    {
        return Err(
            "range masks and brushes read RGB and output a mask (`output = \"mask\"`)".into(),
        );
    }
    if def.matte && (def.output, def.input) != (ToolOutput::Mask, InputKind::Rgb) {
        return Err(
            "`matte = true` is for mask sources: tools that read RGB and output a mask".into(),
        );
    }
    match (&def.kind, def.input, def.output) {
        (ToolKind::Pixel { .. } | ToolKind::Filter(_), InputKind::Mosaic, ToolOutput::Image) => {}
        (ToolKind::Demosaic(d), InputKind::Mosaic, ToolOutput::Image) => {
            if d.patterns
                .iter()
                .any(|p| p[0] == 0 || p[1] == 0 || p[0] > Cfa::MAX || p[1] > Cfa::MAX)
            {
                return Err(format!(
                    "demosaic patterns must be between 1×1 and {0}×{0}",
                    Cfa::MAX
                ));
            }
        }
        (ToolKind::Demosaic(_), _, _) => {
            return Err("Demosaic tools take Mosaic input and output an Image".into());
        }
        (_, InputKind::Mosaic, _) => {
            return Err(
                "Mosaic tools must be Pixel or Filter tools with Image output, or Demosaic tools"
                    .into(),
            );
        }
        (ToolKind::Filter(_), InputKind::Mask, ToolOutput::Mask) => {}
        (_, InputKind::Mask, _) => {
            return Err(
                "`input = \"mask\"` tools (mask modifiers) must be Filter tools with Mask output"
                    .into(),
            );
        }
        (ToolKind::Geometry(g), InputKind::Rgb, ToolOutput::Image) => {
            if !cb.defines(Hook::Inverse) {
                return Err("Geometry needs `callbacks.inverse`".into());
            }
            if g.frame == FrameEffect::Changes && !cb.defines(Hook::Bounds) {
                return Err("frame-changing geometry needs `callbacks.bounds`".into());
            }
        }
        (ToolKind::Geometry(_), _, ToolOutput::Mask) => {
            return Err("Geometry tools output images".into());
        }
        _ => {}
    }
    for asked in PASS_HOOKS {
        let defined = cb.defines(asked.hook);
        match def.kind.graph() {
            Some(g) => asked.check(g, defined)?,
            None if defined => {
                return Err(format!(
                    "`{}` in tool.luau is for filter and demosaic passes; this kind has none",
                    asked.hook
                ));
            }
            None => {}
        }
    }
    if let Some(g) = def.kind.graph() {
        let mut last_writer_pass_of: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        for (i, p) in g.passes.iter().enumerate() {
            if !PIXEL_EXACT_SCALES_ON_8PX_ALIGNED_TILES.contains(&p.writes.scale) {
                return Err(format!(
                    "pass `{}`: scale must be 1, 1/2, 1/4 or 1/8",
                    p.name
                ));
            }
            let paths = match &p.when {
                When::AnyChanged(paths) => paths.as_slice(),
                When::Always | When::Hook => &[],
            };
            for path in paths {
                if crate::params::kind_at(&def.params, path).is_none() {
                    return Err(format!(
                        "pass `{}`: `when` refers to unknown param `{path}`",
                        p.name
                    ));
                }
            }
            if let Some(fb) = &p.fallback {
                let fb_decl = match fb {
                    TexRef::Input => TexDecl {
                        name: "input".into(),
                        scale: 1.0,
                        format: TexFormat::Rgba32f,
                    },
                    TexRef::Mask => {
                        if def.input != InputKind::Mask {
                            return Err(format!(
                                "pass `{}` fallback reads `mask`, only `input = \"mask\"` tools can",
                                p.name
                            ));
                        }
                        TexDecl {
                            name: "mask".into(),
                            scale: 1.0,
                            format: TexFormat::R32f,
                        }
                    }
                    TexRef::Coverage => {
                        return Err(format!(
                            "pass `{}` fallback is `coverage`, which a pass can only read",
                            p.name
                        ));
                    }
                    TexRef::Intermediate(n) => {
                        let w = *last_writer_pass_of.get(n).ok_or_else(|| {
                            format!(
                                "pass `{}` fallback reads `{n}` before any pass writes it",
                                p.name
                            )
                        })?;
                        g.passes[w].writes.clone()
                    }
                };
                if fb_decl.format != p.writes.format || fb_decl.scale != p.writes.scale {
                    return Err(format!(
                        "pass `{}` fallback `{fb:?}` is {:?} at scale {}, but the pass writes {:?} at scale {}",
                        p.name, fb_decl.format, fb_decl.scale, p.writes.format, p.writes.scale
                    ));
                }
            }
            for r in &p.reads {
                if *r == TexRef::Input {
                    return Err(format!(
                        "pass `{}` lists `input` in `reads`: `core_input` is always bound, drop it",
                        p.name
                    ));
                }
                if let TexRef::Intermediate(n) = r {
                    let w = *last_writer_pass_of.get(n).ok_or_else(|| {
                        format!("pass `{}` reads `{n}` before any pass writes it", p.name)
                    })?;
                    let writer = &g.passes[w];
                    if let Some(when) =
                        params_that_may_leave_the_reader_without_its_texture(writer, p)
                    {
                        return Err(format!(
                            "pass `{}` reads `{n}` from pass `{}`, which `when = {when:?}` may skip without a fallback; add a fallback to `{}` or gate `{}` with a subset of that `when`",
                            p.name, writer.name, writer.name, p.name
                        ));
                    }
                }
                if *r == TexRef::Mask && def.input != InputKind::Mask {
                    return Err(format!(
                        "pass `{}` reads `mask`, only `input = \"mask\"` tools can",
                        p.name
                    ));
                }
                if *r == TexRef::Coverage && !edits_the_image(def) {
                    return Err(format!(
                        "pass `{}` reads `coverage`, only filters from an RGB input to an image can",
                        p.name
                    ));
                }
            }
            last_writer_pass_of.insert(p.writes.name.clone(), i);
        }
        let out = (g.passes.iter())
            .find(|p| p.writes.name == g.output)
            .ok_or_else(|| format!("no pass writes `{}`, the kind's `output`", g.output))?;
        let want_mask = def.output == ToolOutput::Mask;
        let demosaic = matches!(def.kind, ToolKind::Demosaic(_));
        let develops_the_mosaic = def.input == InputKind::Mosaic && !demosaic;
        let ok = match out.writes.format {
            TexFormat::R32f => want_mask || develops_the_mosaic,
            TexFormat::Rgba32f => !want_mask && !develops_the_mosaic,
            TexFormat::Rgba16f => !want_mask && !demosaic && !develops_the_mosaic,
        };
        if !ok || out.writes.scale != 1.0 {
            return Err(format!(
                "`{}` (the output) must be full scale: r32f for masks and mosaics, rgba32f for demosaic, rgba16f/rgba32f for images",
                g.output
            ));
        }
        if develops_the_mosaic && g.pixel.is_some() {
            return Err(
                "a filter of the mosaic has no pixel shortcut: a shortcut writes RGB".into(),
            );
        }
        if let Some(pixel) = &g.pixel {
            check_pixel_shortcut(g, pixel)?;
        }
    }
    Ok(())
}

fn edits_the_image(def: &ToolDef) -> bool {
    matches!(def.kind, ToolKind::Filter(_))
        && (def.input, def.output) == (InputKind::Rgb, ToolOutput::Image)
}

struct PassHook {
    hook: Hook,
    manifest_key: &'static str,
    is_asked_by: fn(&Pass) -> bool,
}

const PASS_HOOKS: [PassHook; 2] = [
    PassHook {
        hook: Hook::Reach,
        manifest_key: "reach",
        is_asked_by: |p| {
            (p.reach.as_ref()).is_some_and(|r| r.length == crate::tool::ReachLength::Hook)
        },
    },
    PassHook {
        hook: Hook::Runs,
        manifest_key: "when",
        is_asked_by: |p| p.when == When::Hook,
    },
];

impl PassHook {
    fn check(&self, g: &crate::tool::FilterGraph, hook_defined: bool) -> Result<(), String> {
        let Self {
            hook, manifest_key, ..
        } = self;
        match (
            g.passes.iter().find(|p| (self.is_asked_by)(p)),
            hook_defined,
        ) {
            (Some(p), false) => Err(format!(
                "pass `{}` takes its `{manifest_key}` from the hook, so tool.luau needs `{hook}`",
                p.name
            )),
            (None, true) => Err(format!(
                "`{hook}` in tool.luau needs a pass with `{manifest_key} = {{ hook = true }}` in tool.toml"
            )),
            _ => Ok(()),
        }
    }
}

static TEXTURES_NO_PASS_MAKES: [TexRef; 3] = [TexRef::Input, TexRef::Mask, TexRef::Coverage];

fn check_pixel_shortcut(
    g: &crate::tool::FilterGraph,
    pixel: &crate::tool::PixelShortcut,
) -> Result<(), String> {
    if let Some(name) = pixel
        .covers
        .iter()
        .find(|n| !g.passes.iter().any(|p| &&p.name == n))
    {
        return Err(format!(
            "the pixel shader covers `{name}`, which is not a pass"
        ));
    }
    let mut available: std::collections::HashSet<&str> =
        TEXTURES_NO_PASS_MAKES.iter().map(tex_name).collect();
    for p in &g.passes {
        if g.pixel_covers(p) {
            if p.reach.is_some() {
                return Err(format!(
                    "pass `{}` is covered by the pixel shader, which reads no neighbours: it can have no `reach`",
                    p.name
                ));
            }
            if let Some(TexRef::Intermediate(n)) =
                p.reads.iter().find(|r| !available.contains(tex_name(r)))
            {
                return Err(format!(
                    "pass `{}` is covered by the pixel shader but reads `{n}`, which an uncovered pass makes",
                    p.name
                ));
            }
            available.insert(&p.writes.name);
            continue;
        }
        if p.when == When::Always {
            return Err(format!(
                "pass `{}` always runs and the pixel shader does not cover it, so the pixel shader would never be used",
                p.name
            ));
        }
        let made_when_skipped = match p.when_skipped() {
            WhenSkipped::Reads(fallback) => available.contains(tex_name(fallback)),
            WhenSkipped::LeavesZeros => true,
            WhenSkipped::MakesNothing => false,
        };
        match made_when_skipped {
            true => available.insert(&p.writes.name),
            false => available.remove(p.writes.name.as_str()),
        };
    }
    if !available.contains(g.output.as_str()) {
        return Err(format!(
            "with every uncovered pass skipped, nothing the pixel shader covers makes `{}`",
            g.output
        ));
    }
    Ok(())
}

fn tex_name(r: &TexRef) -> &str {
    match r {
        TexRef::Input => "input",
        TexRef::Mask => "mask",
        TexRef::Coverage => "coverage",
        TexRef::Intermediate(n) => n,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tool::{Callbacks, Icon, Placement};

    fn pixel(id: &str, output: ToolOutput, range_mask: bool) -> ToolDef {
        let wgsl =
            "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 { return px.r; }".to_string();
        ToolDef {
            tool: crate::tool::Tool {
                id: ToolId::new(id),
                version: 1,
                name: id.into(),
                icon: Icon::Svg("<svg/>".into()),
                input: InputKind::Rgb,
                output,
                matte: false,
                placement: Placement::Middle,
                category: None,
                gesture: true,
                advisories: vec![],
                params: vec![].into(),
                identity: crate::tool::Identity::Never,
                option_icons: Default::default(),
                icon_from: None,
                loop_budget: crate::wgsl::budget::DEFAULT_LOOP_BUDGET,
                luau: None,
                bake: None,
                pick: None,
                kind: match range_mask {
                    true => ToolKind::RangeMask { wgsl },
                    false => ToolKind::Pixel { wgsl },
                },
            },
            callbacks: Callbacks::default(),
        }
    }

    fn filter(id: &str, input: InputKind, output: ToolOutput, reads: Vec<TexRef>) -> ToolDef {
        let (src, format) = match (reads.first(), output) {
            (Some(TexRef::Mask), _) => ("textureLoad(core_mask, p, 0)", TexFormat::R32f),
            (_, ToolOutput::Mask) => ("textureLoad(core_input, p, 0)", TexFormat::R32f),
            _ => ("textureLoad(core_input, p, 0)", TexFormat::Rgba32f),
        };
        let mut def = pixel(id, output, false);
        def.input = input;
        def.kind = ToolKind::Filter(crate::tool::FilterGraph {
            output: "out".into(),
            passes: vec![crate::tool::Pass {
                name: "out".into(),
                form: crate::tool::PassForm::Raw(crate::tool::PassWrites::EveryTexel),
                wgsl: format!(
                    "@compute @workgroup_size(8, 8)\nfn main(@builtin(global_invocation_id) id: vec3u) {{\n\
                     \x20   let p = vec2i(id.xy);\n    textureStore(core_out, p, {src});\n}}\n"
                ),
                reads,
                writes: TexDecl {
                    name: "out".into(),
                    scale: 1.0,
                    format,
                },
                when: crate::tool::When::Always,
                fallback: None,
                reach: None,
            }],
            pixel: None,
        });
        def
    }

    #[test]
    fn a_failed_migration_runs_again_only_once_the_instance_or_the_definition_changes() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reg, mut rec, id) = migrating(runs.clone(), crate::tool::HookFault::Errored);
        let ran = || runs.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..3 {
            rec.edit(&reg, |_| ());
        }
        assert_eq!(ran(), 1, "a failure is remembered across edits");
        rec.edit(&reg, |rec| rec.find_mut(id).unwrap().set_enabled(false));
        assert_eq!(ran(), 2, "a changed instance runs its migration again");
        rec.edit(&reg, |_| ());
        assert_eq!(ran(), 2);
        let mut reg = reg;
        reg.replace_tool(failing_migration_tool(
            runs.clone(),
            crate::tool::HookFault::Errored,
            "return { changed = true }",
        ))
        .unwrap();
        rec.edit(&reg, |_| ());
        assert_eq!(ran(), 3, "a changed definition runs it again");
    }

    #[test]
    fn two_records_whose_instances_share_an_id_each_keep_their_failed_migration() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reg, mut first, id) = migrating(runs.clone(), crate::tool::HookFault::Errored);
        let mut second = first.clone();
        second.edit(&reg, |rec| rec.find_mut(id).unwrap().set_enabled(false));
        let ran = || runs.load(std::sync::atomic::Ordering::SeqCst);
        assert_eq!(ran(), 2, "each record's instance failed once");
        for _ in 0..3 {
            first.edit(&reg, |_| ());
            second.edit(&reg, |_| ());
        }
        assert_eq!(ran(), 2, "neither record's failure clears the other's");
    }

    #[test]
    fn the_migration_memo_forgets_everything_once_it_holds_its_limit() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reg, mut rec, id) = migrating(runs.clone(), crate::tool::HookFault::Errored);
        let others = (0..MIGRATION_FAILURES_REMEMBERED as u64 - 1).map(|n| FailedMigration {
            instance_content: n,
            definition_content: u64::MAX,
        });
        reg.failed_migrations.lock().extend(others);
        rec.edit(&reg, |rec| rec.find_mut(id).unwrap().set_enabled(false));
        assert_eq!(
            reg.failed_migrations.lock().len(),
            1,
            "full, so it was cleared before the new failure was kept"
        );
    }

    #[test]
    fn a_migration_that_timed_out_runs_again_on_the_next_edit() {
        let runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (reg, mut rec, _) = migrating(runs.clone(), crate::tool::HookFault::TimedOut);
        rec.edit(&reg, |_| ());
        assert_eq!(
            runs.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "a timeout says nothing about the inputs"
        );
        assert!(reg.failed_migrations.lock().is_empty());
    }

    fn failing_migration_tool(
        runs: Arc<std::sync::atomic::AtomicUsize>,
        fault: crate::tool::HookFault,
        script: &str,
    ) -> ToolDef {
        let mut def = pixel("t.migrates", ToolOutput::Mask, false);
        def.version = 2;
        def.luau = Some(crate::tool::LuauScript {
            source: script.into(),
            needs: Vec::new(),
        });
        def.callbacks.set_migrate(crate::tool::Migrations {
            steps_from: [1].into(),
            run: Arc::new(move |_, _| {
                runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                Err(crate::tool::HookError {
                    reason: "this migration always fails".into(),
                    fault,
                })
            }),
        });
        def
    }

    fn migrating(
        runs: Arc<std::sync::atomic::AtomicUsize>,
        fault: crate::tool::HookFault,
    ) -> (Registry, crate::edit::EditRecord, crate::edit::InstanceId) {
        let mut reg = Registry::new(DeviceLimits::MOBILE);
        reg.add_tool(failing_migration_tool(runs, fault, "return {}"))
            .unwrap();
        let mut rec = crate::edit::EditRecord::new(crate::edit::SourceRef {
            id: crate::edit::SourceId("migrations".into()),
            content_hash: 0,
        });
        let def = reg.tool(&ToolId::new("t.migrates")).unwrap().clone();
        let inst = rec.instance(&def).as_saved_at_version(1, |_| ());
        let id = inst.id();
        rec.edit_as_an_older_app_saved_it(|rec| {
            rec.push(
                crate::edit::Place::Stack,
                crate::edit::StackEntry::Tool(inst),
            )
        });
        rec.edit(&reg, |_| ());
        (reg, rec, id)
    }

    fn add_err(def: ToolDef) -> String {
        Registry::new(DeviceLimits::MOBILE)
            .add_tool(def)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn only_filters_that_edit_the_image_read_the_coverage_of_their_mask() {
        let reading =
            |input, output| filter("test.coverage", input, output, vec![TexRef::Coverage]);
        Registry::new(DeviceLimits::MOBILE)
            .add_tool(reading(InputKind::Rgb, ToolOutput::Image))
            .unwrap();
        for (input, output) in [
            (InputKind::Rgb, ToolOutput::Mask),
            (InputKind::Mask, ToolOutput::Mask),
        ] {
            let err = add_err(reading(input, output));
            assert!(err.contains("reads `coverage`"), "{err}");
        }
    }

    #[test]
    fn mask_modifiers_are_mask_input_filters_and_only_they_read_the_mask() {
        Registry::new(DeviceLimits::MOBILE)
            .add_tool(filter(
                "test.modifier",
                InputKind::Mask,
                ToolOutput::Mask,
                vec![TexRef::Mask],
            ))
            .unwrap();
        let rgb = filter(
            "test.rgb",
            InputKind::Rgb,
            ToolOutput::Mask,
            vec![TexRef::Mask],
        );
        let err = add_err(rgb);
        assert!(err.contains("input = \"mask\""), "{err}");
        let image = filter("test.image", InputKind::Mask, ToolOutput::Image, vec![]);
        let err = add_err(image);
        assert!(err.contains("mask modifiers"), "{err}");
        let mut pixel_modifier = pixel("test.pixel", ToolOutput::Mask, false);
        pixel_modifier.input = InputKind::Mask;
        let err = add_err(pixel_modifier);
        assert!(err.contains("mask modifiers"), "{err}");
    }

    #[test]
    fn input_is_always_bound_and_refused_in_reads() {
        let def = filter(
            "test.input",
            InputKind::Rgb,
            ToolOutput::Image,
            vec![TexRef::Input],
        );
        let err = add_err(def);
        assert!(err.contains("always bound"), "{err}");
        Registry::new(DeviceLimits::MOBILE)
            .add_tool(filter(
                "test.none",
                InputKind::Rgb,
                ToolOutput::Image,
                vec![],
            ))
            .unwrap();
    }

    #[test]
    fn enum_option_keys_must_be_snake_case_and_unique() {
        use crate::params::EnumOption;
        let with = |options: Vec<EnumOption>| {
            let mut def = pixel("test.enum", ToolOutput::Mask, false);
            def.params = vec![ParamSpec {
                key: "mode".into(),
                label: "Mode".into(),
                kind: ParamKind::Enum {
                    default: options.first().map(|o| o.key.clone()).unwrap_or_default(),
                    options,
                    icons: vec![],
                },
                hidden: false,
                gesture: true,
            }]
            .into();
            Registry::new(DeviceLimits::MOBILE)
                .add_tool(def)
                .map_err(|e| e.to_string())
        };
        with(vec![
            EnumOption::new("as_shot", "As Shot"),
            EnumOption::new("custom", "Custom"),
        ])
        .unwrap();
        let err = with(vec![EnumOption::new("°", "°")]).unwrap_err();
        assert!(err.contains("needs a key"), "{err}");
        let err = with(vec![
            EnumOption::new("a_b", "A b"),
            EnumOption::new("a_b", "a-b"),
        ])
        .unwrap_err();
        assert!(err.contains("two options"), "{err}");
        assert!(with(vec![EnumOption::new("Shot", "Shot")]).is_err());
    }

    #[test]
    fn an_option_puts_only_wheels_beside_its_enum_on_one_wheel() {
        use crate::params::EnumOption;
        let spec = |key: &str, kind: ParamKind| ParamSpec {
            key: key.into(),
            label: key.into(),
            kind,
            hidden: false,
            gesture: true,
        };
        let with = |one_wheel: &[&str]| {
            let tied = EnumOption {
                one_wheel: one_wheel.iter().map(|k| k.to_string()).collect(),
                ..EnumOption::new("tied", "Tied")
            };
            let mut def = pixel("test.one_wheel", ToolOutput::Mask, false);
            let wheel = |key| {
                spec(
                    key,
                    ParamKind::Wheel {
                        default: Default::default(),
                    },
                )
            };
            let harmony = ParamKind::Enum {
                default: "tied".into(),
                options: vec![tied],
                icons: vec![],
            };
            def.params = vec![
                wheel("low"),
                wheel("high"),
                spec("on", ParamKind::Bool { default: false }),
                spec("harmony", harmony),
            ]
            .into();
            Registry::new(DeviceLimits::MOBILE)
                .add_tool(def)
                .map_err(|e| e.to_string())
        };
        with(&[]).unwrap();
        with(&["low", "high"]).unwrap();
        for not_a_wheel in ["on", "missing"] {
            let err = with(&["low", not_a_wheel]).unwrap_err();
            assert!(
                err.contains(&format!("puts `{not_a_wheel}` on one wheel")),
                "{err}"
            );
        }
    }

    #[test]
    fn a_struct_field_no_path_string_can_name_is_refused() {
        use crate::params::ParamSpec;
        let with_field = |field: &str| {
            let mut def = pixel("test.struct", ToolOutput::Mask, false);
            def.params = vec![ParamSpec {
                key: "group".into(),
                label: "Group".into(),
                kind: ParamKind::Struct {
                    fields: vec![ParamSpec {
                        key: field.into(),
                        label: field.into(),
                        kind: ParamKind::Bool { default: false },
                        hidden: false,
                        gesture: true,
                    }],
                },
                hidden: false,
                gesture: true,
            }]
            .into();
            Registry::new(DeviceLimits::MOBILE)
                .add_tool(def)
                .map_err(|e| e.to_string())
        };
        with_field("on").unwrap();
        with_field("a2").unwrap();
        for unnameable in ["3", "", "a.b"] {
            let err = with_field(unnameable).unwrap_err();
            assert!(
                err.contains("can't be named in a param path"),
                "{unnameable:?}: {err}"
            );
        }
    }

    #[test]
    fn an_enum_default_names_one_of_its_options() {
        let mut def = pixel("test.enum_default", ToolOutput::Mask, false);
        def.params = vec![crate::params::ParamSpec {
            key: "mode".into(),
            label: "Mode".into(),
            kind: ParamKind::Enum {
                default: "missing".into(),
                options: vec![crate::params::EnumOption::new("one", "One")],
                icons: vec![],
            },
            hidden: false,
            gesture: true,
        }]
        .into();
        let err = Registry::new(DeviceLimits::MOBILE)
            .add_tool(def)
            .unwrap_err()
            .to_string();
        assert!(err.contains("default `missing`"), "{err}");
    }

    #[test]
    fn a_range_mask_reads_rgb_and_outputs_a_mask() {
        let mut reg = Registry::new(DeviceLimits::MOBILE);
        let err = reg
            .add_tool(pixel("test.image", ToolOutput::Image, true))
            .unwrap_err();
        assert!(
            err.to_string()
                .contains("range masks and brushes read RGB and output a mask"),
            "{err}"
        );
        reg.add_tool(pixel("test.mask", ToolOutput::Mask, true))
            .unwrap();
        reg.add_tool(pixel("test.geometry", ToolOutput::Mask, false))
            .unwrap();
    }
}
