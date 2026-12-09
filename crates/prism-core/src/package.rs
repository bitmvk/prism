//! Tool packages: a folder with `tool.toml` (manifest + param schema), an icon, WGSL and
//! optionally `tool.luau` (CPU hooks, `docs/formats/tool-luau.md`). Callbacks are attached
//! afterwards: by Rust code for built-ins, by the `prism-luau` crate from [`ToolDef::luau`]
//! for the rest. This crate only reads the script; it never runs it. Packages ship
//! their shaders as readable WGSL source (a rule of the format; `docs/formats/tool-shaders.md`
//! is the shader contract).
//!
//! `#include "path"` in WGSL resolves from the package root, never relative to the including
//! file, so a shared helper is written the same way from every package file. Paths under
//! `core/` name the app's opt-in WGSL modules instead ([`crate::wgsl::core_module`]).

use crate::params::{ParamKind, ParamSpec, Params, Unit};
use crate::tool::{
    Advisory, BakeMode, Callbacks, Category, Ctx, DemosaicDef, FilterGraph, GeometryDef, HaloFn, Icon,
    InputKind, LuauScript, Pass, Placement, TexDecl, TexFormat, TexRef, ToolDef, ToolId, ToolKind, ToolOutput,
};
use serde::Deserialize;
use std::path::Path;
use std::sync::Arc;

/// The tool package format this build reads: the `tool.toml` grammar ([`ToolDef::from_files`])
/// and the WGSL prelude and bindings the core assembles a package's shaders with
/// ([`crate::wgsl`]). A tool source's index states the version each package needs
/// (`requires.package`), and the app lists a package that needs a newer one as "Needs a
/// newer Prism" instead of installing it.
///
/// Bump it when a package written for the new build could fail to load or compile on an
/// older one: a new manifest key, tool kind or param kind, or a new function or binding in
/// the prelude or a `core/` module. Changes that only add checks, or touch nothing a package
/// can name, don't need it.
///
/// It is also the version of the tool shader contract (`docs/formats/tool-shaders.md`): the
/// shader forms, the prelude and `core/` modules, the generated names and the checks. The
/// contract has no number of its own because shaders only ever ship inside packages: a second
/// number would need its own field in the index and would move with this one anyway, since a
/// contract change is a package change.
///
/// History:
/// - 1: the first published format (tool sources, step 1), after the tool API cleanup
///   (`docs/plans/tool-api-cleanup.md`) and the shader contract's `run` pass form, `PassCtx`
///   and `loop_budget`.
/// - 2: the `[luau]` table and `tool.luau` (Luau hooks, [`LUAU_API`]).
pub const PACKAGE_VERSION: u32 = 2;

/// The Luau hook API versions this build runs (`[luau] api` in `tool.toml`, `requires.luau`
/// in a source's index). A package naming another version doesn't load. The API is
/// described in `docs/formats/tool-luau.md`: adding a hook or a `ctx` field keeps the
/// version, changing or removing anything needs a new one.
pub const LUAU_API: std::ops::RangeInclusive<u32> = 1..=1;

/// The file holding a package's Luau hooks.
pub const LUAU_FILE: &str = "tool.luau";

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("missing file `{0}` in tool package")]
    MissingFile(String),
    #[error("tool.toml: {0}")]
    Manifest(#[from] toml::de::Error),
    /// `[luau] api` names a version outside [`LUAU_API`]: the package needs another app.
    #[error("`[luau] api = {0}`: this app runs Luau API {start}..={end}", start = LUAU_API.start(), end = LUAU_API.end())]
    LuauApi(u32),
    #[error("{0}")]
    Invalid(String),
}

/// `tool.toml`. Unknown keys are refused (here and in every table below), so a typo fails
/// the load instead of being ignored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    id: String,
    version: u32,
    name: String,
    icon: String,
    /// `"rgb"` (the default), `"mosaic"` (raw block tools) or `"mask"` (mask modifiers).
    #[serde(default = "rgb")]
    input: InputKind,
    /// `"image"` (the default) or `"mask"` (mask sources and modifiers).
    #[serde(default = "image")]
    output: ToolOutput,
    /// Where a new instance goes: `"early"`, `"middle"` (the default) or `"late"`.
    #[serde(default = "middle")]
    placement: Placement,
    /// The tools browser section: one of "light", "color", "effects", "detail", "optics",
    /// "geometry", "masking" (any other value is refused). Without it the tool is listed only
    /// under All.
    #[serde(default)]
    category: Option<Category>,
    /// `gesture = false` keeps every slider of the tool out of the app's drag-on-the-photo
    /// adjustment; a single slider opts out with its own `gesture = false`.
    #[serde(default = "yes")]
    gesture: bool,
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
    /// A top-level enum param with `icons` whose selected option's icon stands for the tool
    /// ([`ToolDef::icon_from`]).
    #[serde(default)]
    icon_from: Option<String>,
    #[serde(default)]
    halo: Option<HaloManifest>,
    /// Loop iterations each invocation of the tool's shaders may run
    /// ([`crate::wgsl::budget`]). Without it the tool gets
    /// [`crate::wgsl::budget::DEFAULT_LOOP_BUDGET`]; at most
    /// [`crate::wgsl::budget::MAX_LOOP_BUDGET`].
    #[serde(default)]
    loop_budget: Option<u32>,
    /// `[luau] api = 1`: the package has `tool.luau` hooks written against that API version.
    /// Required exactly when the package has a `tool.luau`.
    #[serde(default)]
    luau: Option<LuauManifest>,
    /// When the app runs the tool's `bake`: `"auto"` (the default) or `"manual"`
    /// ([`BakeMode`]). Allowed only on a tool with a bake hook, which this crate can't see:
    /// [`ToolDef::check_bake`] refuses it once the callbacks are attached.
    #[serde(default)]
    bake: Option<BakeMode>,
    /// The top-level params a bake reads (`bake_params = ["model"]`): only their changes
    /// make a bake stale ([`ToolDef::bake_params`]). Every param when absent. Each must be a
    /// param of the tool, listed once; like `bake`, it needs a bake hook.
    #[serde(default)]
    bake_params: Option<Vec<String>>,
    /// The top-level params `probe` reads (`probe_params = ["dehaze"]`): the engine keeps a
    /// probe's result while only other params change ([`ToolDef::probe_params`]). Every param
    /// when absent. Checked like `bake_params`; it needs a `probe` hook.
    #[serde(default)]
    probe_params: Option<Vec<String>>,
    /// The param path of the control the tool's eyedropper button sits on (`pick =
    /// "temperature"`): a top-level param, or a field of a `struct` param (`"band.hue"`),
    /// not a path through a `list`. A pick there runs the `pick` hook
    /// (`docs/formats/tool-luau.md`), which this key needs, and which needs this key
    /// ([`ToolDef::check_hooks`]).
    #[serde(default)]
    pick: Option<String>,
    kind: KindManifest,
}

/// `[luau]` in `tool.toml`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LuauManifest {
    /// The Luau hook API version ([`LUAU_API`]).
    api: u32,
}

/// Pixels of context a tool needs around each output pixel (drives tiling):
/// `halo = 2`, or `halo = { param = "radius", factor = 3.0, add = 2 }` for
/// `ceil(radius_in_render_px * factor + add)`.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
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

/// `[kind]`: `type` is `"pixel"`, `"filter"`, `"demosaic"` or `"geometry"`.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum KindManifest {
    Pixel {
        wgsl: String,
        /// Mask sources only: the response reads the image (`px`), not just geometry.
        /// The core evaluates these once at a fixed analysis resolution (see
        /// [`crate::tool::ToolKind::Pixel`]); `true` is rejected on image tools.
        #[serde(default)]
        reads_image: bool,
    },
    Filter {
        passes: Vec<PassManifest>,
        #[serde(default)]
        pixel_wgsl: Option<String>,
        #[serde(default)]
        pixel_when_default: Vec<String>,
    },
    Demosaic {
        passes: Vec<PassManifest>,
        /// CFA pattern sizes handled, e.g. `[[2, 2]]`. Omit for any pattern.
        #[serde(default)]
        patterns: Vec<[u32; 2]>,
    },
    Geometry {
        /// The inverse map, `fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f`.
        wgsl: String,
        #[serde(default)]
        changes_frame: bool,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PassManifest {
    name: String,
    wgsl: String,
    /// Textures besides `core_input` (always bound): `"mask"` and intermediates.
    #[serde(default)]
    reads: Vec<String>,
    writes: WriteManifest,
    #[serde(default)]
    when: Vec<String>,
    #[serde(default)]
    fallback: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WriteManifest {
    name: String,
    #[serde(default = "one")]
    scale: f32,
    format: TexFormat,
}

fn yes() -> bool {
    true
}

fn one() -> f32 {
    1.0
}

fn rgb() -> InputKind {
    InputKind::Rgb
}

fn image() -> ToolOutput {
    ToolOutput::Image
}

fn middle() -> Placement {
    Placement::Middle
}

fn tex_ref(s: &str) -> TexRef {
    match s {
        "input" => TexRef::Input,
        "mask" => TexRef::Mask,
        _ => TexRef::Intermediate(s.to_string()),
    }
}

/// Normalises an `#include` path for lookup, dedup and error messages. Includes always
/// resolve from the package root (never relative to the including file), so `.` segments and
/// repeated or leading slashes are dropped. `..` is refused: it could leave the package.
fn normalize_include(path: &str) -> Result<String, PackageError> {
    let mut parts: Vec<&str> = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                return Err(PackageError::Invalid(format!(
                    "#include path `{path}` may not contain `..` (includes resolve from the package root)"
                )));
            }
            p => parts.push(p),
        }
    }
    if parts.is_empty() {
        return Err(PackageError::Invalid(format!(
            "#include has an empty path: `{path}`"
        )));
    }
    Ok(parts.join("/"))
}

/// Largest a shader file may be with its includes expanded. The built-ins' largest is
/// under 8 KB; the limit only keeps a package from making the app parse megabytes.
pub const MAX_SHADER_BYTES: usize = 256 << 10;

/// Expands `#include "path"` lines in a WGSL source using `text`. Paths resolve from the
/// package root, except `core/…`, which are the core's opt-in modules. Each file is emitted
/// at most once per shader (preventing duplicate declarations when two helpers include the
/// same file). A trailing `// comment` after the closing quote is allowed. Cyclic includes
/// return `PackageError::Invalid`, and so does a result over [`MAX_SHADER_BYTES`].
///
/// The result keeps a source map: a [`crate::wgsl::line_marker`] wherever the text switches
/// files, so shader errors name the author's file and line, not the expanded text's.
fn expand_wgsl(
    name: &str,
    text: &dyn Fn(&str) -> Result<String, PackageError>,
) -> Result<String, PackageError> {
    use crate::wgsl::line_marker;
    fn walk(
        name: &str,
        text: &dyn Fn(&str) -> Result<String, PackageError>,
        stack: &mut Vec<String>,
        included: &mut std::collections::HashSet<String>,
        out: &mut String,
    ) -> Result<(), PackageError> {
        if stack.iter().any(|s| s == name) {
            return Err(PackageError::Invalid(format!(
                "cyclic WGSL #include involving `{name}`"
            )));
        }
        // Where the include of `name` is, for errors about it.
        let from = stack.last().map(|f| format!(" (included from `{f}`)")).unwrap_or_default();
        let src = match name.strip_prefix("core/") {
            Some(_) => crate::wgsl::core_module(name)
                .ok_or_else(|| PackageError::Invalid(format!("no core WGSL module `{name}`{from}")))?
                .to_string(),
            None => text(name).map_err(|e| match e {
                PackageError::MissingFile(f) => PackageError::MissingFile(format!("{f}{from}")),
                e => e,
            })?,
        };
        stack.push(name.to_string());
        out.push_str(&line_marker(1, name));
        out.push('\n');
        for (i, line) in src.lines().enumerate() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("#include") {
                let malformed = || {
                    PackageError::Invalid(format!(
                        "{name}:{}: malformed #include: `{trimmed}`",
                        i + 1
                    ))
                };
                let rest = rest.trim_start();
                let (inc, tail) = rest
                    .strip_prefix('"')
                    .and_then(|s| s.split_once('"'))
                    .ok_or_else(malformed)?;
                let tail = tail.trim_start();
                if !(tail.is_empty() || tail.starts_with("//")) {
                    return Err(malformed());
                }
                let inc = normalize_include(inc)
                    .map_err(|e| PackageError::Invalid(format!("{name}:{}: {e}", i + 1)))?;
                if included.insert(inc.clone()) {
                    walk(&inc, text, stack, included, out)?;
                    // Back in this file: the next line is line i + 2.
                    out.push_str(&line_marker(i + 2, name));
                    out.push('\n');
                } else {
                    // Keep the line count: the include line becomes empty.
                    out.push('\n');
                }
            } else {
                out.push_str(line);
                out.push('\n');
            }
        }
        stack.pop();
        Ok(())
    }
    let mut out = String::new();
    let mut stack = Vec::new();
    let mut included = std::collections::HashSet::new();
    let name = normalize_include(name)?;
    walk(&name, text, &mut stack, &mut included, &mut out)?;
    if out.len() > MAX_SHADER_BYTES {
        return Err(PackageError::Invalid(format!(
            "`{name}` is over {} KB with its includes",
            MAX_SHADER_BYTES >> 10
        )));
    }
    Ok(out)
}

/// Loads the icon files that enum params name in `icons`, anywhere in `params` (struct
/// fields and list items included). Each enum must name one icon per option.
fn option_icons(
    params: &[ParamSpec],
    load: &dyn Fn(&str) -> Result<Icon, PackageError>,
) -> Result<std::collections::HashMap<String, Icon>, PackageError> {
    fn walk(
        kind: &ParamKind,
        key: &str,
        load: &dyn Fn(&str) -> Result<Icon, PackageError>,
        out: &mut std::collections::HashMap<String, Icon>,
    ) -> Result<(), PackageError> {
        match kind {
            ParamKind::Enum { options, icons, .. } if !icons.is_empty() => {
                if icons.len() != options.len() {
                    return Err(PackageError::Invalid(format!(
                        "param `{key}` has {} icons for {} options",
                        icons.len(),
                        options.len()
                    )));
                }
                for name in icons {
                    if !out.contains_key(name) {
                        out.insert(name.clone(), load(name)?);
                    }
                }
            }
            ParamKind::Struct { fields } => {
                for f in fields {
                    walk(&f.kind, &f.key, load, out)?;
                }
            }
            ParamKind::List { item, .. } => walk(item, key, load, out)?,
            _ => {}
        }
        Ok(())
    }
    let mut out = std::collections::HashMap::new();
    for p in params {
        walk(&p.kind, &p.key, load, &mut out)?;
    }
    Ok(out)
}

/// Whether dotted `path` names a param of `specs`, or a field of one of their struct params.
fn names_field(specs: &[ParamSpec], path: &str) -> bool {
    let (key, rest) = path.split_once('.').map_or((path, None), |(k, r)| (k, Some(r)));
    let Some(spec) = specs.iter().find(|s| s.key == key) else {
        return false;
    };
    match (rest, &spec.kind) {
        (None, _) => true,
        (Some(rest), ParamKind::Struct { fields }) => names_field(fields, rest),
        _ => false,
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
        let wgsl = |name: &str| expand_wgsl(name, &text);
        let m: Manifest = toml::from_str(&text("tool.toml")?)?;
        let load_icon = |name: &str| -> Result<Icon, PackageError> {
            Ok(if name.ends_with(".svg") {
                Icon::Svg(text(name)?)
            } else {
                Icon::Raster(read(name).ok_or_else(|| PackageError::MissingFile(name.into()))?)
            })
        };
        let icon = load_icon(&m.icon)?;
        let option_icons = option_icons(&m.params, &load_icon)?;
        if let Some(key) = &m.icon_from {
            let ok = m.params.iter().any(|p| {
                p.key == *key && matches!(&p.kind, ParamKind::Enum { icons, .. } if !icons.is_empty())
            });
            if !ok {
                return Err(PackageError::Invalid(format!(
                    "`icon_from` names `{key}`, which is not a top-level enum param with `icons`"
                )));
            }
        }
        let graph = |passes: Vec<PassManifest>,
                     pixel_wgsl: Option<String>,
                     pixel_when_default: Vec<String>|
         -> Result<FilterGraph, PackageError> {
            let passes = passes
                .into_iter()
                .map(|p| {
                    Ok(Pass {
                        wgsl: wgsl(&p.wgsl)?,
                        name: p.name,
                        reads: p.reads.iter().map(|r| tex_ref(r)).collect(),
                        writes: TexDecl {
                            name: p.writes.name,
                            scale: p.writes.scale,
                            format: p.writes.format,
                        },
                        when: p.when,
                        fallback: p.fallback.as_deref().map(tex_ref),
                    })
                })
                .collect::<Result<_, PackageError>>()?;
            let pixel_wgsl = pixel_wgsl.as_deref().map(wgsl).transpose()?;
            Ok(FilterGraph {
                passes,
                pixel_wgsl,
                pixel_when_default,
            })
        };
        let kind = match m.kind {
            KindManifest::Pixel {
                wgsl: w,
                reads_image,
            } => ToolKind::Pixel {
                wgsl: wgsl(&w)?,
                reads_image,
            },
            KindManifest::Filter {
                passes,
                pixel_wgsl,
                pixel_when_default,
            } => ToolKind::Filter(graph(passes, pixel_wgsl, pixel_when_default)?),
            KindManifest::Demosaic { passes, patterns } => ToolKind::Demosaic(DemosaicDef {
                graph: graph(passes, None, Vec::new())?,
                patterns,
            }),
            KindManifest::Geometry {
                wgsl: w,
                changes_frame,
            } => ToolKind::Geometry(GeometryDef {
                inverse_wgsl: wgsl(&w)?,
                changes_frame,
            }),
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
        let loop_budget = match m.loop_budget {
            None => crate::wgsl::budget::DEFAULT_LOOP_BUDGET,
            Some(n @ 1..=crate::wgsl::budget::MAX_LOOP_BUDGET) => n,
            Some(n) => {
                return Err(PackageError::Invalid(format!(
                    "`loop_budget = {n}`: it must be between 1 and {}",
                    crate::wgsl::budget::MAX_LOOP_BUDGET
                )));
            }
        };
        let luau = match (m.luau, read(LUAU_FILE)) {
            (None, None) => None,
            (Some(_), None) => return Err(PackageError::MissingFile(LUAU_FILE.into())),
            (None, Some(_)) => {
                return Err(PackageError::Invalid(format!(
                    "`{LUAU_FILE}` needs `[luau] api = {}` in tool.toml",
                    LUAU_API.end()
                )));
            }
            (Some(LuauManifest { api }), Some(_)) if !LUAU_API.contains(&api) => {
                return Err(PackageError::LuauApi(api));
            }
            (Some(LuauManifest { api }), Some(_)) => Some(LuauScript {
                api,
                source: text(LUAU_FILE)?,
            }),
        };
        for (name, keys) in [("bake_params", &m.bake_params), ("probe_params", &m.probe_params)] {
            let Some(keys) = keys else { continue };
            for (i, key) in keys.iter().enumerate() {
                if !m.params.iter().any(|p| &p.key == key) {
                    return Err(PackageError::Invalid(format!("{name} names unknown param `{key}`")));
                }
                if keys[..i].contains(key) {
                    return Err(PackageError::Invalid(format!("{name} lists `{key}` twice")));
                }
            }
        }
        if let Some(path) = &m.pick
            && !names_field(&m.params, path)
        {
            return Err(PackageError::Invalid(format!(
                "pick names `{path}`, which is not a param or a field of a struct param"
            )));
        }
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
            category: m.category,
            gesture: m.gesture,
            advisories: m.advisories,
            params: m.params,
            identity_at_default: m.identity_at_default,
            option_icons,
            icon_from: m.icon_from,
            loop_budget,
            luau,
            bake: m.bake,
            bake_params: m.bake_params,
            probe_params: m.probe_params,
            pick: m.pick,
            kind,
            callbacks,
        })
    }

    pub fn from_dir(dir: &Path) -> Result<ToolDef, PackageError> {
        let root = dir
            .canonicalize()
            .map_err(|e| PackageError::Invalid(format!("tool package `{}`: {e}", dir.display())))?;
        Self::from_files(&|name| {
            let rel = Path::new(name);
            if rel.is_absolute()
                || rel
                    .components()
                    .any(|c| matches!(c, std::path::Component::ParentDir))
            {
                return None;
            }
            // Resolve symlinks and refuse any file that points outside the package: a
            // package may include its own files, never arbitrary ones on disk.
            let path = root.join(rel).canonicalize().ok()?;
            if !path.starts_with(&root) {
                return None;
            }
            std::fs::read(path).ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"
id = "test.includes"
version = 1
name = "Includes"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"

[kind]
type = "filter"

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
writes = { name = "out", format = "rgba32f" }
"#;

    fn build(files: &[(&str, &str)]) -> Result<ToolDef, PackageError> {
        ToolDef::from_files(&|name| {
            files
                .iter()
                .find(|(file, _)| *file == name)
                .map(|(_, text)| text.as_bytes().to_vec())
        })
    }

    fn count(haystack: &str, needle: &str) -> usize {
        haystack.matches(needle).count()
    }

    /// [`MANIFEST`] with `icon_from` and an enum param whose icons are `icons`.
    fn with_mode(icon_from: &str, icons: &str) -> String {
        MANIFEST.replace(
            "placement = \"middle\"\n",
            &format!("placement = \"middle\"\nicon_from = \"{icon_from}\"\n"),
        ) + &format!(
            "\n[[params]]\nkey = \"mode\"\nlabel = \"Mode\"\n\
             kind = {{ enum = {{ default = 0, options = [\"A\", \"B\"], icons = {icons} }} }}\n"
        )
    }

    #[test]
    fn enum_option_icons_load_and_name_the_tool_icon() {
        let manifest = with_mode("mode", r#"["icon.svg", "b.svg"]"#);
        let files = [
            ("tool.toml", manifest.as_str()),
            ("icon.svg", "<svg/>"),
            ("b.svg", "<svg>b</svg>"),
            ("main.wgsl", "fn main() {}\n"),
        ];
        let def = build(&files).unwrap();
        assert_eq!(def.option_icons.len(), 2);
        assert!(matches!(&def.option_icons["b.svg"], Icon::Svg(s) if s == "<svg>b</svg>"));
        let mut p = def.default_params();
        assert_eq!(def.icon_file(&p), Some("icon.svg"));
        p.set("mode", crate::params::ParamValue::Enum(1));
        assert_eq!(def.icon_file(&p), Some("b.svg"));
    }

    #[test]
    fn enum_option_icons_are_checked() {
        let load = |manifest: String, extra: &[(&str, &str)]| {
            let mut files = vec![
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ];
            files.extend_from_slice(extra);
            build(&files).map(|_| ())
        };
        let one_icon = with_mode("mode", r#"["icon.svg"]"#);
        assert!(load(one_icon, &[]).is_err(), "one icon per option");
        let missing = with_mode("mode", r#"["icon.svg", "b.svg"]"#);
        assert!(load(missing, &[]).is_err(), "a missing icon file");
        let unknown = with_mode("nope", r#"["icon.svg", "b.svg"]"#);
        assert!(load(unknown, &[("b.svg", "<svg/>")]).is_err(), "icon_from names no enum");
    }

    #[test]
    fn the_luau_table_goes_with_tool_luau() {
        let with = |table: &str, script: bool| {
            let manifest = MANIFEST.replace("[kind]", &format!("{table}\n[kind]"));
            let mut files = vec![
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ];
            if script {
                files.push((LUAU_FILE, "return {}"));
            }
            build(&files)
        };
        let def = with("[luau]\napi = 1\n", true).unwrap();
        assert_eq!(def.luau, Some(LuauScript { api: 1, source: "return {}".into() }));
        assert!(with("", false).unwrap().luau.is_none());
        assert!(matches!(with("[luau]\napi = 1\n", false), Err(PackageError::MissingFile(_))));
        assert!(matches!(with("", true), Err(PackageError::Invalid(m)) if m.contains("[luau]")));
        let next = LUAU_API.end() + 1;
        assert!(matches!(with(&format!("[luau]\napi = {next}\n"), true), Err(PackageError::LuauApi(n)) if n == next));
        assert!(with("[luau]\napi = 1\nentry = \"x\"\n", true).is_err(), "unknown keys");
    }

    #[test]
    fn the_bake_key_names_a_mode() {
        let with = |line: &str| {
            let manifest = MANIFEST.replace("[kind]", &format!("{line}\n[kind]"));
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        assert_eq!(with("").unwrap().bake, None);
        assert_eq!(with("bake = \"auto\"").unwrap().bake, Some(BakeMode::Auto));
        assert_eq!(with("bake = \"manual\"").unwrap().bake, Some(BakeMode::Manual));
        assert!(with("bake = \"later\"").is_err(), "only auto or manual");
        // Without a bake callback no mode applies, and a declared one is refused.
        let manual = with("bake = \"manual\"").unwrap();
        assert_eq!(manual.bake_mode(), None);
        assert!(manual.check_hooks().is_err());
        assert!(with("").unwrap().check_hooks().is_ok());
    }

    #[test]
    fn bake_params_name_params_once() {
        let with = |line: &str| {
            let manifest = MANIFEST.replace("[kind]", &format!("{line}\n[kind]"))
                + "[[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }\n";
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        let all = with("").unwrap();
        assert_eq!(all.bake_params, None);
        assert!(all.bake_reads("amount") && all.bake_reads("anything"), "every param by default");
        let one = with("bake_params = [\"amount\"]").unwrap();
        assert!(one.bake_reads("amount") && !one.bake_reads("other"));
        assert!(with("bake_params = []").unwrap().bake_params.is_some_and(|k| k.is_empty()));
        let unknown = with("bake_params = [\"nope\"]").unwrap_err().to_string();
        assert!(unknown.contains("unknown param `nope`"), "{unknown}");
        let twice = with("bake_params = [\"amount\", \"amount\"]").unwrap_err().to_string();
        assert!(twice.contains("`amount` twice"), "{twice}");
        // Like `bake`, it needs a bake hook.
        assert!(one.check_hooks().unwrap_err().contains("bake_params"));
    }

    #[test]
    fn probe_params_name_params_once_and_key_the_probe() {
        let with = |line: &str| {
            let manifest = MANIFEST.replace("[kind]", &format!("{line}\n[kind]"))
                + "[[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }\n\
                   [[params]]\nkey = \"other\"\nlabel = \"Other\"\n\
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }\n";
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        let p = |amount: f32, other: f32| Params::default().with("amount", amount).with("other", other);
        let all = with("").unwrap();
        assert_ne!(all.probe_key(&p(0.5, 0.0)), all.probe_key(&p(0.5, 1.0)), "every param by default");
        let one = with("probe_params = [\"amount\"]").unwrap();
        assert_eq!(one.probe_key(&p(0.5, 0.0)), one.probe_key(&p(0.5, 1.0)));
        assert_ne!(one.probe_key(&p(0.5, 0.0)), one.probe_key(&p(0.25, 0.0)));
        let unknown = with("probe_params = [\"nope\"]").unwrap_err().to_string();
        assert!(unknown.contains("probe_params names unknown param `nope`"), "{unknown}");
        let twice = with("probe_params = [\"amount\", \"amount\"]").unwrap_err().to_string();
        assert!(twice.contains("`amount` twice"), "{twice}");
        // It needs a probe hook.
        assert!(one.check_hooks().unwrap_err().contains("probe_params"));
    }

    #[test]
    fn pick_names_a_param_or_struct_field_and_needs_the_hook() {
        let with = |line: &str| {
            let manifest = MANIFEST.replace("[kind]", &format!("{line}\n[kind]"))
                + "[[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }\n\
                   [[params]]\nkey = \"band\"\nlabel = \"Band\"\n\
                   kind = { struct = { fields = [{ key = \"hue\", label = \"Hue\", \
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0 } } }] } }\n";
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        assert_eq!(with("").unwrap().pick, None);
        let top = with("pick = \"amount\"").unwrap();
        assert_eq!(top.pick.as_deref(), Some("amount"));
        assert!(with("pick = \"band.hue\"").is_ok());
        for bad in ["nope", "band.nope", "amount.x", "band"] {
            let r = with(&format!("pick = \"{bad}\""));
            if bad == "band" {
                assert!(r.is_ok(), "a whole struct param is a param");
                continue;
            }
            let e = r.unwrap_err().to_string();
            assert!(e.contains(&format!("pick names `{bad}`")), "{e}");
        }
        // The key needs the hook, and the hook the key.
        assert!(top.check_hooks().unwrap_err().contains("`pick` in tool.toml"));
        let mut hook = with("").unwrap();
        hook.callbacks.pick = Some(Arc::new(|_, _, _, _| Default::default()));
        assert!(hook.check_hooks().unwrap_err().contains("`pick` in tool.luau"));
        hook.pick = Some("amount".into());
        assert!(hook.check_hooks().is_ok());
    }

    #[test]
    fn includes_are_normalised_before_dedup_and_allow_trailing_comments() {
        let files = [
            ("tool.toml", MANIFEST),
            ("icon.svg", "<svg/>"),
            (
                "main.wgsl",
                "#include \"./shared/a.wgsl\"\n\
                 #include \"shared/a.wgsl\" // same file again\n\
                 #include \"shared//b.wgsl\"\n\
                 fn main() {}\n",
            ),
            ("shared/a.wgsl", "#include \"./shared/c.wgsl\"\n// A\n"),
            ("shared/b.wgsl", "#include \"shared/c.wgsl\"\n// B\n"),
            ("shared/c.wgsl", "// C\n"),
        ];
        let def = build(&files).unwrap();
        let ToolKind::Filter(graph) = &def.kind else {
            panic!("expected a filter")
        };
        let wgsl = &graph.passes[0].wgsl;
        assert_eq!(count(wgsl, "// A"), 1, "{wgsl}");
        assert_eq!(count(wgsl, "// B"), 1, "{wgsl}");
        assert_eq!(
            count(wgsl, "// C"),
            1,
            "the shared file is emitted once: {wgsl}"
        );
    }

    #[test]
    fn includes_resolve_from_the_package_root() {
        let files = [
            ("tool.toml", MANIFEST),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "#include \"sub/x.wgsl\"\nfn main() {}\n"),
            ("sub/x.wgsl", "#include \"shared/c.wgsl\"\n// X\n"),
            ("shared/c.wgsl", "// C\n"),
        ];
        let def = build(&files).unwrap();
        let ToolKind::Filter(graph) = &def.kind else {
            panic!("expected a filter")
        };
        let wgsl = &graph.passes[0].wgsl;
        assert!(wgsl.contains("// X") && wgsl.contains("// C"), "{wgsl}");
    }

    #[test]
    fn includes_may_not_escape_the_package_root() {
        let files = [
            ("tool.toml", MANIFEST),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "#include \"../escape.wgsl\"\nfn main() {}\n"),
        ];
        assert!(matches!(
            build(&files),
            Err(PackageError::Invalid(msg)) if msg.contains("..")
        ));
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_refuses_a_symlink_outside_the_package() {
        use std::os::unix::fs::symlink;
        let base = std::env::temp_dir().join(format!("prism-pkg-{}", std::process::id()));
        let pkg = base.join("pkg");
        std::fs::create_dir_all(&pkg).unwrap();
        let outside = base.join("outside.wgsl");
        std::fs::write(&outside, "// outside\n").unwrap();
        std::fs::write(pkg.join("tool.toml"), MANIFEST).unwrap();
        std::fs::write(pkg.join("icon.svg"), "<svg/>").unwrap();
        std::fs::write(
            pkg.join("main.wgsl"),
            "#include \"secret.wgsl\"\nfn main() {}\n",
        )
        .unwrap();
        symlink(&outside, pkg.join("secret.wgsl")).unwrap();

        match ToolDef::from_dir(&pkg) {
            Err(PackageError::MissingFile(name)) => {
                assert_eq!(name, "secret.wgsl (included from `main.wgsl`)")
            }
            other => panic!("expected the escaping include to be refused, got {other:?}"),
        }

        // A symlink that stays inside the package is fine.
        std::fs::write(pkg.join("real.wgsl"), "// inside\n").unwrap();
        symlink(pkg.join("real.wgsl"), pkg.join("inside.wgsl")).unwrap();
        std::fs::write(
            pkg.join("main.wgsl"),
            "#include \"inside.wgsl\"\nfn main() {}\n",
        )
        .unwrap();
        ToolDef::from_dir(&pkg).unwrap();
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn input_output_and_placement_default_to_a_middle_rgb_image_tool() {
        let toml = MANIFEST
            .replace("input = \"rgb\"\n", "")
            .replace("output = \"image\"\n", "")
            .replace("placement = \"middle\"\n", "");
        let files = [
            ("tool.toml", toml.as_str()),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "fn main() {}\n"),
        ];
        let def = build(&files).unwrap();
        assert_eq!(def.input, InputKind::Rgb);
        assert_eq!(def.output, ToolOutput::Image);
        assert_eq!(def.placement, Placement::Middle);
    }

    #[test]
    fn unknown_manifest_keys_are_refused() {
        let load = |toml: String| {
            let files = [
                ("tool.toml", toml.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ];
            build(&files).map(|_| ())
        };
        let typo = MANIFEST.replace("placement = ", "placment = ");
        assert!(matches!(load(typo), Err(PackageError::Manifest(_))), "top level");
        let kind = MANIFEST.replace("type = \"filter\"", "type = \"filter\"\npixel_wsgl = \"x\"");
        assert!(matches!(load(kind), Err(PackageError::Manifest(_))), "[kind]");
        let pass = MANIFEST.replace("wgsl = \"main.wgsl\"", "wgsl = \"main.wgsl\"\nwhen_ = []");
        assert!(matches!(load(pass), Err(PackageError::Manifest(_))), "a pass");
        let param = format!(
            "{MANIFEST}\n[[params]]\nkey = \"a\"\nlabel = \"A\"\nhiden = true\n\
             kind = {{ float = {{ default = 0.0, min = 0.0, max = 1.0 }} }}\n"
        );
        assert!(matches!(load(param), Err(PackageError::Manifest(_))), "a param");
        let kind_field = format!(
            "{MANIFEST}\n[[params]]\nkey = \"a\"\nlabel = \"A\"\n\
             kind = {{ float = {{ default = 0.0, min = 0.0, max = 1.0, unti = \"stops\" }} }}\n"
        );
        assert!(matches!(load(kind_field), Err(PackageError::Manifest(_))), "a param kind");
        // The old geometry and mask modifier grammar is gone.
        let geometry = MANIFEST.replace(
            "type = \"filter\"",
            "type = \"geometry\"\nmap = \"analytic\"\ninverse_wgsl = \"main.wgsl\"",
        );
        assert!(matches!(load(geometry), Err(PackageError::Manifest(_))), "map");
        let modifier = MANIFEST.replace("type = \"filter\"", "type = \"mask_modifier\"");
        assert!(matches!(load(modifier), Err(PackageError::Manifest(_))), "mask_modifier");
    }

    #[test]
    fn enum_options_take_a_label_or_a_key_and_label() {
        let toml = format!(
            "{MANIFEST}\n[[params]]\nkey = \"mode\"\nlabel = \"Mode\"\n\
             kind = {{ enum = {{ default = 0, options = [\"As Shot\", \"4:5\", \"90°\", \
             {{ key = \"custom_light\", label = \"Custom\" }}, {{ label = \"Fill Light\" }}] }} }}\n"
        );
        let files = [
            ("tool.toml", toml.as_str()),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "fn main() {}\n"),
        ];
        let def = build(&files).unwrap();
        let ParamKind::Enum { options, .. } = &def.params[0].kind else {
            panic!("expected an enum")
        };
        let keys: Vec<_> = options.iter().map(|o| o.key.as_str()).collect();
        let labels: Vec<_> = options.iter().map(|o| o.label.as_str()).collect();
        assert_eq!(keys, ["as_shot", "4_5", "90", "custom_light", "fill_light"]);
        assert_eq!(labels, ["As Shot", "4:5", "90°", "Custom", "Fill Light"]);
        // Saved edits keep the option's index.
        let v = crate::params::ParamValue::Enum(3);
        assert_eq!(serde_json::to_string(&v).unwrap(), r#"{"enum":3}"#);
    }

    #[test]
    fn core_modules_are_included_from_the_app_not_the_package() {
        let files = [
            ("tool.toml", MANIFEST),
            ("icon.svg", "<svg/>"),
            (
                "main.wgsl",
                "#include \"core/oklab.wgsl\"\n#include \"./core/oklab.wgsl\"\nfn main() {}\n",
            ),
            ("core/oklab.wgsl", "// the package's own copy\n"),
        ];
        let def = build(&files).unwrap();
        let ToolKind::Filter(graph) = &def.kind else {
            panic!("expected a filter")
        };
        let wgsl = &graph.passes[0].wgsl;
        assert_eq!(count(wgsl, "fn core_to_oklab("), 1, "{wgsl}");
        assert!(!wgsl.contains("the package's own copy"), "{wgsl}");
        let files = [
            ("tool.toml", MANIFEST),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "#include \"core/nope.wgsl\"\nfn main() {}\n"),
        ];
        assert!(
            matches!(build(&files), Err(PackageError::Invalid(m)) if m.contains("core/nope.wgsl"))
        );
    }

    #[test]
    fn param_hidden_parses_and_defaults_false() {
        let toml = r#"
id = "test.hidden"
version = 1
name = "Hidden"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"

[kind]
type = "pixel"
wgsl = "shader.wgsl"

[[params]]
key = "visible"
label = "Visible"
kind = { float = { default = 0.0, min = -1.0, max = 1.0 } }

[[params]]
key = "secret"
label = "Secret"
hidden = true
kind = { bool = { default = false } }

[[params]]
key = "group"
label = "Group"
[params.kind.struct]
[[params.kind.struct.fields]]
key = "shown"
label = "Shown"
kind = { float = { default = 0.0, min = 0.0, max = 1.0 } }
[[params.kind.struct.fields]]
key = "internal"
label = "Internal"
hidden = true
kind = { float = { default = 0.0, min = -10.0, max = 10.0 } }
"#;
        let files = [
            ("tool.toml", toml),
            ("icon.svg", "<svg/>"),
            (
                "shader.wgsl",
                "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }\n",
            ),
        ];
        let def = build(&files).unwrap();
        assert!(!def.params[0].hidden);
        assert!(def.params[1].hidden);
        assert!(!def.params[2].hidden);
        let ParamKind::Struct { fields } = &def.params[2].kind else {
            panic!("expected struct");
        };
        assert!(!fields[0].hidden);
        assert!(fields[1].hidden);
        // Defaults still include hidden params and struct fields.
        let defaults = def.default_params();
        assert_eq!(defaults.get::<bool>("secret"), Some(false));
        assert_eq!(defaults.get_at_as::<f32>("group.internal"), Some(0.0));
    }
}
