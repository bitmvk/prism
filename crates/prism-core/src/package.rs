//! Tool packages: a folder with `tool.toml` (manifest + param schema), an icon and WGSL.
//! Callbacks are attached afterwards by Rust code (and later by `tool.luau`).
//!
//! `#include "path"` in WGSL resolves from the package root, never relative to the including
//! file, so a shared helper is written the same way from every package file.

use crate::params::{ParamKind, ParamSpec, Params, Unit};
use crate::tool::{
    Advisory, Callbacks, Category, Ctx, DemosaicDef, FilterGraph, GeometryDef, GeometryMap, HaloFn,
    Icon, InputKind, Pass, Placement, TexDecl, TexFormat, TexRef, ToolDef, ToolId, ToolKind,
    ToolOutput,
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
/// older one: a new manifest key, tool kind or param kind, or a new prelude function or
/// binding. Changes that only add checks, or touch nothing a package can name, don't need it.
pub const PACKAGE_VERSION: u32 = 1;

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
    #[serde(default)]
    when: Vec<String>,
    #[serde(default)]
    fallback: Option<String>,
}

#[derive(Deserialize)]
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

/// Expands `#include "path"` lines in a WGSL source using `text`. Paths resolve from the
/// package root, and each file is emitted at most once per shader (preventing duplicate
/// declarations when two helpers include the same file). A trailing `// comment` after the
/// closing quote is allowed. Cyclic includes return `PackageError::Invalid`.
fn expand_wgsl(
    name: &str,
    text: &dyn Fn(&str) -> Result<String, PackageError>,
) -> Result<String, PackageError> {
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
        let src = text(name)?;
        stack.push(name.to_string());
        for line in src.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("#include") {
                let rest = rest.trim_start();
                let (inc, tail) = rest
                    .strip_prefix('"')
                    .and_then(|s| s.split_once('"'))
                    .ok_or_else(|| {
                        PackageError::Invalid(format!(
                            "malformed #include in `{name}`: `{trimmed}`"
                        ))
                    })?;
                let tail = tail.trim_start();
                if !(tail.is_empty() || tail.starts_with("//")) {
                    return Err(PackageError::Invalid(format!(
                        "malformed #include in `{name}`: `{trimmed}`"
                    )));
                }
                let inc = normalize_include(inc)?;
                if included.insert(inc.clone()) {
                    walk(&inc, text, stack, included, out)?;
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
            KindManifest::MaskModifier { passes } => {
                ToolKind::MaskModifier(graph(passes, None, Vec::new())?)
            }
            KindManifest::Demosaic { passes, patterns } => ToolKind::Demosaic(DemosaicDef {
                graph: graph(passes, None, Vec::new())?,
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
                        inverse_wgsl: wgsl(&inverse_wgsl.ok_or_else(|| {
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
            category: m.category,
            gesture: m.gesture,
            advisories: m.advisories,
            params: m.params,
            identity_at_default: m.identity_at_default,
            option_icons,
            icon_from: m.icon_from,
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
reads = ["input"]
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
            Err(PackageError::MissingFile(name)) => assert_eq!(name, "secret.wgsl"),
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
