//! Tool packages: a folder with `tool.toml` (manifest + param schema), an icon and WGSL.
//! Callbacks are attached afterwards by Rust code (and later by `tool.luau`).

use crate::params::{ParamKind, ParamSpec, Params, Unit};
use crate::tool::{
    Advisory, Callbacks, Ctx, DemosaicDef, FilterGraph, GeometryDef, GeometryMap, HaloFn, Icon,
    InputKind, Pass, Placement, TexDecl, TexFormat, TexRef, ToolDef, ToolId, ToolKind, ToolOutput,
};
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("missing file `{0}` in tool package")]
    MissingFile(String),
    #[error("tool.toml: {0}")]
    Manifest(#[from] toml::de::Error),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Deserialize)]
struct Manifest {
    id: String,
    version: u32,
    name: String,
    icon: String,
    input: InputKind,
    output: ToolOutput,
    placement: Placement,
    /// Opt in when the tool's default params are a no-op (exposure 0, radius 0, an
    /// identity matrix…). The engine then skips an instance whose params still equal
    /// `ToolDef::default_params()` and its opacity/blend are default: no dispatch, no
    /// halo, no geometry step, and no fusion break. Only set it when a stack with the
    /// tool at its defaults must render the same image as the same stack without it
    /// (skipping makes that exact). Not allowed on demosaic tools.
    #[serde(default)]
    identity_at_default: bool,
    #[serde(default)]
    advisories: Vec<Advisory>,
    #[serde(default)]
    params: Vec<ParamSpec>,
    #[serde(default)]
    halo: Option<HaloManifest>,
    kind: KindManifest,
}

/// Pixels of context a tool needs around each output pixel (drives tiling):
/// `halo = 2`, or `halo = { param = "radius", factor = 3.0, add = 2 }` for
/// `ceil(radius_in_render_px * factor + add)`.
#[derive(Deserialize)]
#[serde(untagged)]
enum HaloManifest {
    Const(u32),
    Param {
        param: String,
        #[serde(default = "one")]
        factor: f32,
        #[serde(default)]
        add: f32,
    },
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum KindManifest {
    Pixel {
        wgsl: String,
    },
    Filter {
        passes: Vec<PassManifest>,
    },
    MaskModifier {
        passes: Vec<PassManifest>,
    },
    Demosaic {
        passes: Vec<PassManifest>,
        /// CFA pattern sizes handled, e.g. `[[2, 2]]`. Omit for any pattern.
        #[serde(default)]
        patterns: Vec<[u32; 2]>,
    },
    Geometry {
        map: MapManifest,
        #[serde(default)]
        inverse_wgsl: Option<String>,
        #[serde(default)]
        field_param: Option<String>,
        #[serde(default)]
        changes_frame: bool,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum MapManifest {
    Analytic,
    Displacement,
}

#[derive(Deserialize)]
struct PassManifest {
    name: String,
    wgsl: String,
    #[serde(default)]
    reads: Vec<String>,
    writes: WriteManifest,
}

#[derive(Deserialize)]
struct WriteManifest {
    name: String,
    #[serde(default = "one")]
    scale: f32,
    format: TexFormat,
}

fn one() -> f32 {
    1.0
}

fn tex_ref(s: &str) -> TexRef {
    match s {
        "input" => TexRef::Input,
        "mask" => TexRef::Mask,
        _ => match s.strip_prefix("param:") {
            Some(k) => TexRef::Param(k.to_string()),
            None => TexRef::Intermediate(s.to_string()),
        },
    }
}

impl ToolDef {
    /// Builds a tool from package files provided by `read` (relative names → bytes).
    pub fn from_files(read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<ToolDef, PackageError> {
        let text = |name: &str| -> Result<String, PackageError> {
            let b = read(name).ok_or_else(|| PackageError::MissingFile(name.to_string()))?;
            String::from_utf8(b)
                .map_err(|_| PackageError::Invalid(format!("`{name}` is not UTF-8")))
        };
        let m: Manifest = toml::from_str(&text("tool.toml")?)?;
        let icon = if m.icon.ends_with(".svg") {
            Icon::Svg(text(&m.icon)?)
        } else {
            Icon::Raster(read(&m.icon).ok_or_else(|| PackageError::MissingFile(m.icon.clone()))?)
        };
        let graph = |passes: Vec<PassManifest>| -> Result<FilterGraph, PackageError> {
            let passes = passes
                .into_iter()
                .map(|p| {
                    Ok(Pass {
                        wgsl: text(&p.wgsl)?,
                        name: p.name,
                        reads: p.reads.iter().map(|r| tex_ref(r)).collect(),
                        writes: TexDecl {
                            name: p.writes.name,
                            scale: p.writes.scale,
                            format: p.writes.format,
                        },
                    })
                })
                .collect::<Result<_, PackageError>>()?;
            Ok(FilterGraph { passes })
        };
        let kind = match m.kind {
            KindManifest::Pixel { wgsl } => ToolKind::Pixel { wgsl: text(&wgsl)? },
            KindManifest::Filter { passes } => ToolKind::Filter(graph(passes)?),
            KindManifest::MaskModifier { passes } => ToolKind::MaskModifier(graph(passes)?),
            KindManifest::Demosaic { passes, patterns } => ToolKind::Demosaic(DemosaicDef {
                graph: graph(passes)?,
                patterns,
            }),
            KindManifest::Geometry {
                map,
                inverse_wgsl,
                field_param,
                changes_frame,
            } => {
                let map = match map {
                    MapManifest::Analytic => GeometryMap::Analytic {
                        inverse_wgsl: text(&inverse_wgsl.ok_or_else(|| {
                            PackageError::Invalid("analytic geometry needs `inverse_wgsl`".into())
                        })?)?,
                    },
                    MapManifest::Displacement => GeometryMap::Displacement {
                        field_param: field_param.ok_or_else(|| {
                            PackageError::Invalid(
                                "displacement geometry needs `field_param`".into(),
                            )
                        })?,
                    },
                };
                ToolKind::Geometry(GeometryDef { map, changes_frame })
            }
        };
        let halo: Option<HaloFn> = match m.halo {
            None => None,
            Some(HaloManifest::Const(n)) => Some(Arc::new(move |_: &Params, _: &Ctx| n)),
            Some(HaloManifest::Param { param, factor, add }) => {
                let spec = m.params.iter().find(|p| p.key == param).ok_or_else(|| {
                    PackageError::Invalid(format!("halo refers to unknown param `{param}`"))
                })?;
                let source_px = matches!(
                    spec.kind,
                    ParamKind::Float {
                        unit: Unit::SourcePixels,
                        ..
                    }
                );
                Some(Arc::new(move |p: &Params, ctx: &Ctx| {
                    let v = p.get::<f32>(&param).unwrap_or(0.0)
                        * if source_px { ctx.scale } else { 1.0 };
                    (v * factor + add).max(0.0).ceil() as u32
                }))
            }
        };
        let callbacks = Callbacks {
            halo,
            ..Default::default()
        };
        Ok(ToolDef {
            id: ToolId(m.id),
            version: m.version,
            name: m.name,
            icon,
            input: m.input,
            output: m.output,
            placement: m.placement,
            advisories: m.advisories,
            params: m.params,
            identity_at_default: m.identity_at_default,
            kind,
            callbacks,
        })
    }

    pub fn from_dir(dir: &Path) -> Result<ToolDef, PackageError> {
        Self::from_files(&|name| std::fs::read(dir.join(name)).ok())
    }
}
