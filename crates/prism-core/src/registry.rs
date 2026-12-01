//! Tool registration and validation. Every tool's WGSL is assembled exactly as the
//! executor will use it and validated with naga before it is accepted.

use crate::io::Cfa;
use crate::package::PackageError;
use crate::params::ParamKind;
use crate::tool::{
    GeometryMap, InputKind, TexFormat, TexRef, ToolDef, ToolId, ToolKind, ToolOutput,
};
use crate::wgsl::assemble::{Unit, geometry_unit, pass_unit, pixel_unit};
use crate::wgsl::list_item_ok;
use std::collections::BTreeMap;
use std::path::Path;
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
    },
    #[error("tool `{tool}` exceeds device limits: {msg}")]
    Limits { tool: ToolId, msg: String },
    #[error(transparent)]
    Package(#[from] PackageError),
}

/// GPU limits tools are validated against. Mobile is the stricter profile.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceLimits {
    pub max_workgroup_invocations: u32,
}

impl DeviceLimits {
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

pub struct Registry {
    tools: BTreeMap<ToolId, Arc<ToolDef>>,
    limits: DeviceLimits,
}

/// Core-provided mask source used by `Engine::freeze_mask`.
pub const BITMAP_MASK: &str = "core.bitmap_mask";

impl Registry {
    pub fn new(limits: DeviceLimits) -> Self {
        let mut r = Self {
            tools: BTreeMap::new(),
            limits,
        };
        r.add_tool(bitmap_mask_tool())
            .expect("core tools are valid");
        r
    }

    pub fn limits(&self) -> DeviceLimits {
        self.limits
    }

    pub fn install(&mut self, ext: &dyn Extension) -> Result<(), RegisterError> {
        ext.register(self)
    }

    pub fn load_dir(&mut self, dir: &Path) -> Result<ToolId, RegisterError> {
        let def = ToolDef::from_dir(dir)?;
        let id = def.id.clone();
        self.add_tool(def)?;
        Ok(id)
    }

    pub fn tool(&self, id: &ToolId) -> Option<&ToolDef> {
        self.tools.get(id).map(|a| a.as_ref())
    }

    pub(crate) fn tool_arc(&self, id: &ToolId) -> Option<Arc<ToolDef>> {
        self.tools.get(id).cloned()
    }

    pub fn tools(&self) -> impl Iterator<Item = &ToolDef> {
        self.tools.values().map(|a| a.as_ref())
    }

    pub fn add_tool(&mut self, def: ToolDef) -> Result<(), RegisterError> {
        if self.tools.contains_key(&def.id) {
            return Err(RegisterError::Duplicate(def.id));
        }
        let invalid = |msg: String| RegisterError::Invalid {
            tool: def.id.clone(),
            msg,
        };
        check_schema(&def).map_err(invalid)?;
        check_kind(&def).map_err(invalid)?;
        for unit in self.units(&def)? {
            let n: u32 = unit.workgroup.iter().product();
            if n > self.limits.max_workgroup_invocations {
                return Err(RegisterError::Limits {
                    tool: def.id.clone(),
                    msg: format!(
                        "workgroup of {n} invocations (limit {})",
                        self.limits.max_workgroup_invocations
                    ),
                });
            }
        }
        self.tools.insert(def.id.clone(), Arc::new(def));
        Ok(())
    }

    /// Assembles every shader the tool can produce, as the executor will build it.
    fn units(&self, def: &ToolDef) -> Result<Vec<Unit>, RegisterError> {
        let shader = |pass: Option<&str>, e: crate::wgsl::ShaderError| RegisterError::Shader {
            tool: def.id.clone(),
            pass: pass.map(str::to_string),
            msg: e.0,
        };
        match &def.kind {
            ToolKind::Pixel { .. } => {
                let (fmt, mask) = match (def.input, def.output) {
                    (InputKind::Mosaic, _) => (wgpu::TextureFormat::R32Float, false),
                    (_, ToolOutput::Mask) => (wgpu::TextureFormat::R32Float, true),
                    _ => (crate::wgsl::WORKING, false),
                };
                Ok(vec![
                    pixel_unit(&[def], fmt, mask).map_err(|e| shader(None, e))?,
                ])
            }
            ToolKind::Geometry(_) => Ok(vec![geometry_unit(&[def]).map_err(|e| shader(None, e))?]),
            ToolKind::Filter(_) | ToolKind::MaskModifier(_) | ToolKind::Demosaic(_) => {
                let g = def.kind.graph().unwrap();
                g.passes
                    .iter()
                    .map(|p| pass_unit(def, g, p).map_err(|e| shader(Some(&p.name), e)))
                    .collect()
            }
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
        fn nested(k: &ParamKind, top: bool) -> Result<(), String> {
            match k {
                ParamKind::Blob if !top => Err("Blob params can't be nested in Struct/List".into()),
                ParamKind::List { item, .. } if !list_item_ok(item) => {
                    Err("List items may only contain plain numeric kinds".into())
                }
                ParamKind::Struct { fields } => {
                    fields.iter().try_for_each(|f| nested(&f.kind, false))
                }
                _ => Ok(()),
            }
        }
        nested(&p.kind, true)?;
    }
    Ok(())
}

fn check_kind(def: &ToolDef) -> Result<(), String> {
    let cb = &def.callbacks;
    // The raw block must always run its demosaic; skipping it would leave mosaic data.
    if def.identity_at_default && matches!(def.kind, ToolKind::Demosaic(_)) {
        return Err("demosaic tools can't be `identity_at_default`".into());
    }
    match (&def.kind, def.input, def.output) {
        (ToolKind::Pixel { .. }, InputKind::Mosaic, ToolOutput::Image) => {}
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
                "Mosaic tools must be Pixel tools with Image output, or Demosaic tools".into(),
            );
        }
        (ToolKind::Geometry(g), _, ToolOutput::Image) => {
            if let GeometryMap::Analytic { .. } = g.map
                && cb.inverse.is_none()
            {
                return Err("Analytic geometry needs `callbacks.inverse`".into());
            }
            if let GeometryMap::Displacement { field_param } = &g.map
                && !def
                    .params
                    .iter()
                    .any(|p| &p.key == field_param && p.kind == ParamKind::Blob)
            {
                return Err(format!(
                    "displacement field `{field_param}` must be a Blob param"
                ));
            }
            if g.changes_frame && cb.bounds.is_none() {
                return Err("frame-changing geometry needs `callbacks.bounds`".into());
            }
        }
        (ToolKind::Geometry(_), _, ToolOutput::Mask) => {
            return Err("Geometry tools output images".into());
        }
        (ToolKind::MaskModifier(_), _, ToolOutput::Image) => {
            return Err("MaskModifier tools output masks".into());
        }
        _ => {}
    }
    if let Some(g) = def.kind.graph() {
        let mut written = std::collections::HashSet::new();
        for p in &g.passes {
            // Tiles are aligned to 8 px, so these scales keep intermediates pixel-exact.
            if ![1.0, 0.5, 0.25, 0.125].contains(&p.writes.scale) {
                return Err(format!(
                    "pass `{}`: scale must be 1, 1/2, 1/4 or 1/8",
                    p.name
                ));
            }
            for r in &p.reads {
                if let TexRef::Intermediate(n) = r
                    && !written.contains(n)
                {
                    return Err(format!(
                        "pass `{}` reads `{n}` before any pass writes it",
                        p.name
                    ));
                }
                if *r == TexRef::Mask && !matches!(def.kind, ToolKind::MaskModifier(_)) {
                    return Err(format!(
                        "pass `{}` reads `mask`, only MaskModifier tools can",
                        p.name
                    ));
                }
            }
            written.insert(p.writes.name.clone());
        }
        let out = g
            .passes
            .iter()
            .find(|p| p.writes.name == "out")
            .ok_or("no pass writes `out`")?;
        let want_mask = def.output == ToolOutput::Mask;
        let demosaic = matches!(def.kind, ToolKind::Demosaic(_));
        let ok = match out.writes.format {
            TexFormat::R32f => want_mask,
            TexFormat::Rgba32f => !want_mask,
            TexFormat::Rgba16f => !want_mask && !demosaic,
            TexFormat::Reduction { .. } => false,
        };
        if !ok || out.writes.scale != 1.0 {
            return Err(
                "`out` must be full scale: r32f for masks, rgba32f for demosaic, rgba16f/rgba32f for images".into(),
            );
        }
    }
    Ok(())
}

fn bitmap_mask_tool() -> ToolDef {
    use crate::params::ParamSpec;
    use crate::tool::*;
    ToolDef {
        id: ToolId::new(BITMAP_MASK),
        version: 1,
        name: "Bitmap mask".into(),
        icon: Icon::Svg(r#"<svg viewBox="0 0 24 24"><rect x="4" y="4" width="16" height="16" fill="currentColor"/></svg>"#.into()),
        input: InputKind::Rgb,
        output: ToolOutput::Mask,
        placement: Placement::Middle,
        advisories: vec![],
        params: vec![ParamSpec { key: "bitmap".into(), label: "Bitmap".into(), kind: ParamKind::Blob, group: None }],
        identity_at_default: false,
        kind: ToolKind::Pixel {
            wgsl: "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> f32 {\n\
                   \x20   if (p.bitmap == 0u) { return 0.0; }\n\
                   \x20   return core_sample_frame(blob_bitmap, ctx.pos, ctx.frame).r;\n}\n"
                .into(),
        },
        callbacks: Callbacks::default(),
    }
}
