use crate::geom::Pt;
use crate::params::{
    OptionKey, ParamKind, ParamPath, ParamSchema, ParamSpec, ParamUnit, option_index,
};
use crate::shared_constants::{
    DeclaredBy, SharedConstants, WgslConstant, index_of_each_enum_option, wgsl_declaring_each_once,
};
use crate::tool::{
    Advisory, Along, BakeMode, BrushDef, Callbacks, Category, CropControls, DemosaicDef,
    FilterGraph, FrameEffect, GeometryDef, Icon, Identity, InputKind, LineGuides, LuauScript,
    ParamReach, Pass, PassForm, PassWrites, PerspectiveCrop, PixelShortcut, Placement, Reach,
    ReachLength, ReachTerms, TexDecl, TexFormat, TexRef, ToolDef, ToolId, ToolKind, ToolOutput,
    When,
};
use serde::Deserialize;
use std::path::Path;

pub const PACKAGE_FORMAT: u32 = 8;

const PACKAGE_FORMAT_KEY: &str = "package";

#[cfg(any(test, feature = "test-util"))]
pub fn in_this_package_format(manifest_body: &str) -> String {
    format!("{PACKAGE_FORMAT_KEY} = {PACKAGE_FORMAT}\n{manifest_body}")
}

pub const LUAU_FILE: &str = "tool.luau";

#[derive(Debug, thiserror::Error)]
pub enum PackageError {
    #[error("missing file `{0}` in tool package")]
    MissingFile(String),
    #[error("tool.toml: {0}")]
    Manifest(#[from] toml::de::Error),
    #[error("{0}")]
    Invalid(String),
    #[error("tool.toml: {age}: the package's format is {}, this app reads format {PACKAGE_FORMAT}", say_format(.found))]
    OtherFormat { found: Option<i64>, age: PackageAge },
    #[error(
        "tool.toml: `{PACKAGE_FORMAT_KEY}` must be an integer such as {PACKAGE_FORMAT}, not {found}"
    )]
    FormatNotAnInteger { found: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum PackageAge {
    #[error("Made for an older Prism")]
    MadeForOlderApp,
    #[error("Needs a newer Prism")]
    NeedsNewerApp,
}

pub fn age_of_package_format(format: Option<i64>) -> Option<PackageAge> {
    match format {
        Some(f) if f == PACKAGE_FORMAT as i64 => None,
        Some(f) if f > PACKAGE_FORMAT as i64 => Some(PackageAge::NeedsNewerApp),
        _ => Some(PackageAge::MadeForOlderApp),
    }
}

fn say_format(found: &Option<i64>) -> String {
    found.map_or_else(
        || format!("unstated (no `{PACKAGE_FORMAT_KEY}` key)"),
        |f| f.to_string(),
    )
}

fn refuse_other_package_formats(manifest: &str) -> Result<(), PackageError> {
    let table: toml::Table = toml::from_str(manifest)?;
    let stated = table.get(PACKAGE_FORMAT_KEY);
    if let Some(value) = stated.filter(|v| !v.is_integer()) {
        return Err(PackageError::FormatNotAnInteger {
            found: value.to_string(),
        });
    }
    let found = stated.and_then(toml::Value::as_integer);
    match age_of_package_format(found) {
        Some(age) => Err(PackageError::OtherFormat { found, age }),
        None => Ok(()),
    }
}

fn parsed_manifest(manifest: &str) -> Result<Manifest, PackageError> {
    match toml::from_str::<Manifest>(manifest) {
        Ok(m) => match age_of_package_format(Some(i64::from(m.package))) {
            Some(age) => Err(PackageError::OtherFormat {
                found: Some(i64::from(m.package)),
                age,
            }),
            None => Ok(m),
        },
        Err(unreadable) => {
            refuse_other_package_formats(manifest)?;
            Err(unreadable.into())
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    package: u32,
    id: String,
    version: u32,
    name: String,
    icon: String,
    #[serde(default = "rgb")]
    input: InputKind,
    #[serde(default = "image")]
    output: ToolOutput,
    #[serde(default)]
    matte: bool,
    #[serde(default = "middle")]
    placement: Placement,
    #[serde(default)]
    category: Option<Category>,
    #[serde(default = "yes")]
    gesture: bool,
    #[serde(default)]
    identity: Identity,
    #[serde(default)]
    advisories: Vec<Advisory>,
    #[serde(default)]
    params: Vec<ParamSpec>,
    #[serde(default)]
    icon_from: Option<ParamPath>,
    #[serde(default)]
    loop_budget: Option<u32>,
    #[serde(default)]
    luau: LuauManifest,
    #[serde(default)]
    bake: Option<BakeMode>,
    #[serde(default)]
    pick: Option<ParamPath>,
    #[serde(default)]
    constants: SharedConstants,
    kind: KindManifest,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct LuauManifest {
    #[serde(default)]
    needs: Vec<crate::tool::HostCapability>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum KindManifest {
    Pixel {
        wgsl: String,
    },
    RangeMask {
        wgsl: String,
    },
    Brush {
        wgsl: String,
        strokes: String,
        #[serde(default)]
        image_when: Vec<ParamPath>,
    },
    Filter {
        passes: Vec<PassManifest>,
        output: String,
        #[serde(default)]
        pixel: Option<PixelManifest>,
    },
    Demosaic {
        passes: Vec<PassManifest>,
        output: String,
        #[serde(default)]
        patterns: Vec<[u32; 2]>,
    },
    Geometry {
        wgsl: String,
        #[serde(default)]
        frame: FrameEffect,
        #[serde(default)]
        crop: Option<CropManifest>,
        #[serde(default)]
        guides: Option<GuidesManifest>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CropManifest {
    rect: ParamPath,
    aspect: ParamPath,
    orientation: ParamPath,
    #[serde(default)]
    fill: Option<ParamPath>,
    #[serde(default)]
    perspective: Option<PerspectiveManifest>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PerspectiveManifest {
    aspect_option: OptionKey,
    corners: ParamPath,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct GuidesManifest {
    lines: ParamPath,
}

type KindFits = fn(&ParamKind) -> bool;

const GUIDE_LINE_FIELDS: [(&str, KindFits); 3] = [
    ("start", |k| matches!(k, ParamKind::Point { .. })),
    ("end", |k| matches!(k, ParamKind::Point { .. })),
    ("enabled", |k| matches!(k, ParamKind::Bool { .. })),
];

fn crop_controls(schema: &ParamSchema, m: CropManifest) -> Result<CropControls, PackageError> {
    let invalid = |field: &str, path: &ParamPath, what: &str| {
        PackageError::Invalid(format!(
            "`kind.crop.{field}` names `{path}`, which is not {what}"
        ))
    };
    if !matches!(
        named_kind(schema, "kind.crop.rect", &m.rect)?,
        ParamKind::Rect { .. }
    ) {
        return Err(invalid("rect", &m.rect, "a rect param"));
    }
    for (field, path) in [("aspect", &m.aspect), ("orientation", &m.orientation)] {
        if !matches!(named_kind(schema, field, path)?, ParamKind::Enum { .. }) {
            return Err(invalid(field, path, "an enum param"));
        }
    }
    if let Some(fill) = &m.fill
        && !matches!(
            named_kind(schema, "kind.crop.fill", fill)?,
            ParamKind::Bool { .. }
        )
    {
        return Err(invalid("fill", fill, "a bool param"));
    }
    let perspective = m
        .perspective
        .map(|p| perspective_crop(schema, &m.aspect, p))
        .transpose()?;
    Ok(CropControls {
        rect: m.rect,
        aspect: m.aspect,
        orientation: m.orientation,
        fill: m.fill,
        perspective,
    })
}

fn perspective_crop(
    schema: &ParamSchema,
    aspect: &ParamPath,
    m: PerspectiveManifest,
) -> Result<PerspectiveCrop, PackageError> {
    let offered = matches!(
        schema.kind_at(aspect),
        Some(ParamKind::Enum { options, .. }) if option_index(options, &m.aspect_option).is_some()
    );
    if !offered {
        return Err(PackageError::Invalid(format!(
            "`kind.crop.perspective.aspect_option` names `{}`, which is not an option of `{aspect}`",
            m.aspect_option
        )));
    }
    let are_corners = matches!(
        named_kind(schema, "kind.crop.perspective.corners", &m.corners)?,
        ParamKind::Struct { fields }
            if fields.iter().map(|f| f.key.as_str()).eq(PerspectiveCrop::CORNER_FIELDS)
                && fields.iter().all(|f| matches!(f.kind, ParamKind::Point { .. }))
    );
    if !are_corners {
        return Err(PackageError::Invalid(format!(
            "`kind.crop.perspective.corners` names `{}`, which is not a struct of the points {}",
            m.corners,
            PerspectiveCrop::CORNER_FIELDS.join(", ")
        )));
    }
    Ok(PerspectiveCrop {
        aspect_option: m.aspect_option,
        corners: m.corners,
    })
}

fn line_guides(schema: &ParamSchema, m: GuidesManifest) -> Result<LineGuides, PackageError> {
    let not_lines = || {
        let fields: Vec<&str> = GUIDE_LINE_FIELDS.iter().map(|(k, _)| *k).collect();
        PackageError::Invalid(format!(
            "`kind.guides.lines` names `{}`, which is not a list with `max_len` of structs with the fields {fields:?}",
            m.lines
        ))
    };
    let ParamKind::List {
        item,
        max_len: Some(at_most),
        ..
    } = named_kind(schema, "kind.guides.lines", &m.lines)?
    else {
        return Err(not_lines());
    };
    let ParamKind::Struct { fields } = item.as_ref() else {
        return Err(not_lines());
    };
    let has = |key: &str, fits: fn(&ParamKind) -> bool| {
        fields.iter().any(|f| f.key == key && fits(&f.kind))
    };
    if !GUIDE_LINE_FIELDS.iter().all(|(key, fits)| has(key, *fits)) {
        return Err(not_lines());
    }
    Ok(LineGuides {
        lines: m.lines,
        at_most: *at_most,
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PassManifest {
    name: String,
    wgsl: String,
    #[serde(default)]
    raw: Option<PassWrites>,
    #[serde(default)]
    reads: Vec<String>,
    writes: WriteManifest,
    #[serde(default)]
    when: Option<WhenManifest>,
    #[serde(default)]
    fallback: Option<String>,
    #[serde(default)]
    reach: Option<ReachManifest>,
    #[serde(default)]
    constants: SharedConstants,
}

#[derive(Deserialize)]
#[serde(
    untagged,
    expecting = "`when` is a list of param paths or `{ hook = true }`"
)]
enum WhenManifest {
    AnyChanged(Vec<ParamPath>),
    Hook(FromTheHook),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromTheHook {
    hook: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PixelManifest {
    wgsl: String,
    covers: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReachManifest {
    #[serde(default)]
    render_px: f32,
    #[serde(default)]
    source_px: f32,
    #[serde(default)]
    param: Option<ParamPath>,
    #[serde(default)]
    times: Option<f32>,
    #[serde(default)]
    hook: bool,
    #[serde(default)]
    along: Along,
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
        "coverage" => TexRef::Coverage,
        _ => TexRef::Intermediate(s.to_string()),
    }
}

fn normalize_include_from_package_root(path: &str) -> Result<String, PackageError> {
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

pub const MAX_SHADER_BYTES: usize = 256 << 10;

pub(crate) fn expand_wgsl(
    name: &str,
    text: &dyn Fn(&str) -> Result<String, PackageError>,
) -> Result<String, PackageError> {
    use crate::wgsl::line_marker;
    fn walk(
        name: &str,
        text: &dyn Fn(&str) -> Result<String, PackageError>,
        stack: &mut Vec<String>,
        emitted_once_per_shader: &mut std::collections::HashSet<String>,
        out: &mut String,
    ) -> Result<(), PackageError> {
        if stack.iter().any(|s| s == name) {
            return Err(PackageError::Invalid(format!(
                "cyclic WGSL #include involving `{name}`"
            )));
        }
        let included_from = stack
            .last()
            .map(|f| format!(" (included from `{f}`)"))
            .unwrap_or_default();
        let src = match name.strip_prefix("core/") {
            Some(_) => crate::wgsl::core_module(name)
                .ok_or_else(|| {
                    PackageError::Invalid(format!("no core WGSL module `{name}`{included_from}"))
                })?
                .to_string(),
            None => text(name).map_err(|e| match e {
                PackageError::MissingFile(f) => {
                    PackageError::MissingFile(format!("{f}{included_from}"))
                }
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
                let inc = normalize_include_from_package_root(inc)
                    .map_err(|e| PackageError::Invalid(format!("{name}:{}: {e}", i + 1)))?;
                if emitted_once_per_shader.insert(inc.clone()) {
                    walk(&inc, text, stack, emitted_once_per_shader, out)?;
                    out.push_str(&line_marker(i + 2, name));
                    out.push('\n');
                } else {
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
    let mut emitted_once_per_shader = std::collections::HashSet::new();
    let name = normalize_include_from_package_root(name)?;
    walk(
        &name,
        text,
        &mut stack,
        &mut emitted_once_per_shader,
        &mut out,
    )?;
    if out.len() > MAX_SHADER_BYTES {
        return Err(PackageError::Invalid(format!(
            "`{name}` is over {} KB with its includes",
            MAX_SHADER_BYTES >> 10
        )));
    }
    Ok(out)
}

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

fn when(
    schema: &ParamSchema,
    pass: &str,
    when: Option<WhenManifest>,
) -> Result<When, PackageError> {
    match when {
        None => Ok(When::Always),
        Some(WhenManifest::AnyChanged(paths)) if paths.is_empty() => Ok(When::Always),
        Some(WhenManifest::AnyChanged(paths)) => {
            for path in &paths {
                named_kind(schema, "when", path)?;
            }
            Ok(When::AnyChanged(paths))
        }
        Some(WhenManifest::Hook(FromTheHook { hook: true })) => Ok(When::Hook),
        Some(WhenManifest::Hook(FromTheHook { hook: false })) => {
            Err(PackageError::Invalid(format!(
                "pass `{pass}`: `when = {{ hook = false }}` says nothing; leave `when` out of a pass that always runs"
            )))
        }
    }
}

fn reach(schema: &ParamSchema, pass: &str, m: ReachManifest) -> Result<Reach, PackageError> {
    let has_terms =
        m.render_px != 0.0 || m.source_px != 0.0 || m.param.is_some() || m.times.is_some();
    let length = if m.hook {
        if has_terms {
            return Err(PackageError::Invalid(format!(
                "pass `{pass}`: a `reach` from the hook takes no `render_px`, `source_px`, `param` or `times`"
            )));
        }
        ReachLength::Hook
    } else {
        let param = match (m.param, m.times) {
            (None, Some(_)) => {
                return Err(PackageError::Invalid(format!(
                    "pass `{pass}`: `reach.times` needs `reach.param`"
                )));
            }
            (None, None) => None,
            (Some(path), times) => {
                let in_source_px = matches!(
                    named_kind(schema, "reach.param", &path)?,
                    ParamKind::Float {
                        unit: ParamUnit::SourcePixels,
                        ..
                    }
                );
                if !in_source_px {
                    return Err(PackageError::Invalid(format!(
                        "pass `{pass}`: `reach.param` names `{path}`, which is not a float in `source_pixels`"
                    )));
                }
                Some(ParamReach {
                    path,
                    times: times.unwrap_or(1.0),
                })
            }
        };
        ReachLength::Terms(ReachTerms {
            render_px: m.render_px,
            source_px: m.source_px,
            param,
        })
    };
    Ok(Reach {
        length,
        along: m.along,
    })
}

const UNITS_OF_A_PLACE: [ParamUnit; 3] = [
    ParamUnit::Plain,
    ParamUnit::LongEdgeFraction,
    ParamUnit::FrameFraction,
];

fn units_fit_their_kinds(key: &str, kind: &ParamKind) -> Result<(), PackageError> {
    let fraction_within_one = |unit: ParamUnit, corners: [Pt; 2]| {
        let is_fraction = matches!(unit, ParamUnit::LongEdgeFraction | ParamUnit::FrameFraction);
        let within = corners
            .iter()
            .all(|c| (0.0..=1.0).contains(&c.x) && (0.0..=1.0).contains(&c.y));
        if is_fraction && !within {
            return Err(PackageError::Invalid(format!(
                "`{key}`: a default in {unit:?} lies within 0 to 1"
            )));
        }
        Ok(())
    };
    let a_place = |unit: ParamUnit| {
        if UNITS_OF_A_PLACE.contains(&unit) {
            Ok(())
        } else {
            Err(PackageError::Invalid(format!(
                "`{key}`: a point or rect is in one of {UNITS_OF_A_PLACE:?}, not {unit:?}"
            )))
        }
    };
    match kind {
        ParamKind::Point { default, unit } => {
            a_place(*unit)?;
            fraction_within_one(*unit, [*default, *default])
        }
        ParamKind::Rect { default, unit } => {
            a_place(*unit)?;
            fraction_within_one(*unit, [default.min, default.max])
        }
        ParamKind::Struct { fields } => fields
            .iter()
            .try_for_each(|f| units_fit_their_kinds(&format!("{key}.{}", f.key), &f.kind)),
        ParamKind::List { item, .. } => units_fit_their_kinds(key, item),
        ParamKind::Range { default, max, .. } => {
            let within = |v: f32| (0.0..=*max).contains(&v);
            if max.is_finite() && *max > 0.0 && within(default.lo) && within(default.hi) {
                Ok(())
            } else {
                Err(PackageError::Invalid(format!(
                    "`{key}`: a range's max is positive and holds its default lo and hi"
                )))
            }
        }
        _ => Ok(()),
    }
}

fn named_kind<'a>(
    schema: &'a ParamSchema,
    field: &str,
    path: &ParamPath,
) -> Result<&'a ParamKind, PackageError> {
    schema.kind_at(path).ok_or_else(|| {
        PackageError::Invalid(format!(
            "`{field}` names `{path}`, which is not a param of the tool"
        ))
    })
}

fn named_top_level<'a>(
    schema: &'a ParamSchema,
    field: &str,
    path: &ParamPath,
) -> Result<&'a ParamKind, PackageError> {
    let kind = named_kind(schema, field, path)?;
    if !path.is_top_level() {
        return Err(PackageError::Invalid(format!(
            "`{field}` names `{path}`, but it may only name a top-level param"
        )));
    }
    Ok(kind)
}

fn named_param_or_field<'a>(
    schema: &'a ParamSchema,
    field: &str,
    path: &ParamPath,
) -> Result<&'a ParamKind, PackageError> {
    let kind = named_kind(schema, field, path)?;
    if !path.names_a_field() {
        return Err(PackageError::Invalid(format!(
            "`{field}` names `{path}`, but it may only name a param or a field of a struct param"
        )));
    }
    Ok(kind)
}

impl ToolDef {
    pub fn from_files(read: &dyn Fn(&str) -> Option<Vec<u8>>) -> Result<ToolDef, PackageError> {
        let text = |name: &str| -> Result<String, PackageError> {
            let b = read(name).ok_or_else(|| PackageError::MissingFile(name.to_string()))?;
            String::from_utf8(b)
                .map_err(|_| PackageError::Invalid(format!("`{name}` is not UTF-8")))
        };
        let manifest = text("tool.toml")?;
        let mut m = parsed_manifest(&manifest)?;
        let constants = std::mem::take(&mut m.constants).checked()?;
        let mut constants_of_the_tool = constants.in_wgsl(DeclaredBy::TheToolsConstants);
        constants_of_the_tool.extend(index_of_each_enum_option(&m.params));
        let wgsl_with = |name: &str, of_the_pass: &[WgslConstant]| {
            let declared =
                wgsl_declaring_each_once(constants_of_the_tool.iter().chain(of_the_pass))?;
            Ok::<_, PackageError>(format!("{declared}{}", expand_wgsl(name, &text)?))
        };
        let wgsl = |name: &str| wgsl_with(name, &[]);
        for spec in &m.params {
            units_fit_their_kinds(&spec.key, &spec.kind)?;
        }
        let schema = ParamSchema::new(m.params.clone());
        let load_icon = |name: &str| -> Result<Icon, PackageError> {
            Ok(if name.ends_with(".svg") {
                Icon::Svg(text(name)?)
            } else {
                Icon::Raster(read(name).ok_or_else(|| PackageError::MissingFile(name.into()))?)
            })
        };
        let icon = load_icon(&m.icon)?;
        let option_icons = option_icons(&m.params, &load_icon)?;
        if let Some(path) = &m.icon_from
            && !matches!(named_top_level(&schema, "icon_from", path)?, ParamKind::Enum { icons, .. } if !icons.is_empty())
        {
            return Err(PackageError::Invalid(format!(
                "`icon_from` names `{path}`, which is not an enum param with `icons`"
            )));
        }
        let graph = |passes: Vec<PassManifest>,
                     output: String,
                     pixel: Option<PixelManifest>|
         -> Result<FilterGraph, PackageError> {
            let passes = passes
                .into_iter()
                .map(|p| {
                    let constants =
                        (p.constants.checked()?).in_wgsl(DeclaredBy::ThePassConstants {
                            pass: p.name.clone(),
                        });
                    let when = when(&schema, &p.name, p.when)?;
                    Ok(Pass {
                        reach: p.reach.map(|r| reach(&schema, &p.name, r)).transpose()?,
                        wgsl: wgsl_with(&p.wgsl, &constants)?,
                        form: p.raw.map_or(PassForm::Run, PassForm::Raw),
                        name: p.name,
                        reads: p.reads.iter().map(|r| tex_ref(r)).collect(),
                        writes: TexDecl {
                            name: p.writes.name,
                            scale: p.writes.scale,
                            format: p.writes.format,
                        },
                        when,
                        fallback: p.fallback.as_deref().map(tex_ref),
                    })
                })
                .collect::<Result<_, PackageError>>()?;
            let pixel = pixel
                .map(|p| {
                    Ok::<_, PackageError>(PixelShortcut {
                        wgsl: wgsl(&p.wgsl)?,
                        covers: p.covers,
                    })
                })
                .transpose()?;
            Ok(FilterGraph {
                passes,
                output,
                pixel,
            })
        };
        let kind = match m.kind {
            KindManifest::Pixel { wgsl: w } => ToolKind::Pixel { wgsl: wgsl(&w)? },
            KindManifest::RangeMask { wgsl: w } => ToolKind::RangeMask { wgsl: wgsl(&w)? },
            KindManifest::Brush {
                wgsl: w,
                strokes,
                image_when,
            } => {
                for path in &image_when {
                    named_kind(&schema, "image_when", path)?;
                }
                if !matches!(
                    named_top_level(&schema, "strokes", &ParamPath::key(&strokes))?,
                    ParamKind::Strokes
                ) {
                    return Err(PackageError::Invalid(format!(
                        "`strokes` names `{strokes}`, which is not a strokes param"
                    )));
                }
                ToolKind::Brush(BrushDef {
                    wgsl: wgsl(&w)?,
                    strokes,
                    image_when,
                })
            }
            KindManifest::Filter {
                passes,
                output,
                pixel,
            } => ToolKind::Filter(graph(passes, output, pixel)?),
            KindManifest::Demosaic {
                passes,
                output,
                patterns,
            } => ToolKind::Demosaic(DemosaicDef {
                graph: graph(passes, output, None)?,
                patterns,
            }),
            KindManifest::Geometry {
                wgsl: w,
                frame,
                crop,
                guides,
            } => ToolKind::Geometry(GeometryDef {
                inverse_wgsl: wgsl(&w)?,
                frame,
                crop: crop.map(|c| crop_controls(&schema, c)).transpose()?,
                guides: guides.map(|g| line_guides(&schema, g)).transpose()?,
            }),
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
        let LuauManifest { needs } = m.luau;
        let luau = match read(LUAU_FILE) {
            None if needs.is_empty() => None,
            None => return Err(PackageError::MissingFile(LUAU_FILE.into())),
            Some(bytes) => {
                let script = String::from_utf8(bytes)
                    .map_err(|_| PackageError::Invalid(format!("`{LUAU_FILE}` is not UTF-8")))?;
                constants.not_declared_again_in_luau(&script)?;
                Some(LuauScript {
                    needs,
                    source: format!("{}{}", constants.luau_declarations_on_one_line(), script),
                })
            }
        };
        if let Some(path) = &m.pick {
            named_param_or_field(&schema, "pick", path)?;
        }
        let callbacks = Callbacks::default();
        Ok(ToolDef {
            tool: crate::tool::Tool {
                id: ToolId(m.id),
                version: m.version,
                name: m.name,
                icon,
                input: m.input,
                output: m.output,
                matte: m.matte,
                placement: m.placement,
                category: m.category,
                gesture: m.gesture,
                advisories: m.advisories,
                params: schema,
                identity: m.identity,
                option_icons,
                icon_from: m.icon_from,
                loop_budget,
                luau,
                bake: m.bake,
                pick: m.pick,
                kind,
            },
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
            let resolved_through_symlinks = root.join(rel).canonicalize().ok()?;
            let stays_inside_the_package = resolved_through_symlinks.starts_with(&root);
            if !stays_inside_the_package {
                return None;
            }
            std::fs::read(resolved_through_symlinks).ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::ValidatedTool;

    const MANIFEST_BODY: &str = r#"
id = "test.includes"
version = 1
name = "Includes"
icon = "icon.svg"
input = "rgb"
output = "image"
placement = "middle"

[kind]
type = "filter"
output = "out"

[[kind.passes]]
name = "out"
wgsl = "main.wgsl"
writes = { name = "out", format = "rgba32f" }
"#;

    const A_PASS_THAT_DRAWS_BLACK: &str =
        "fn run(ctx: PassCtx, p: Params) -> vec4f { return vec4f(0.0); }\n";

    fn manifest() -> &'static str {
        static STATED: std::sync::LazyLock<String> =
            std::sync::LazyLock::new(|| crate::package::in_this_package_format(MANIFEST_BODY));
        &STATED
    }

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

    fn with_mode(icon_from: &str, icons: &str) -> String {
        manifest().replace(
            "placement = \"middle\"\n",
            &format!("placement = \"middle\"\nicon_from = \"{icon_from}\"\n"),
        ) + &format!(
            "\n[[params]]\nkey = \"mode\"\nlabel = \"Mode\"\n\
             kind = {{ enum = {{ default = \"a\", options = [{{ key = \"a\", label = \"A\" }}, \
             {{ key = \"b\", label = \"B\" }}], icons = {icons} }} }}\n"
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
        p.set("mode", crate::params::ParamValue::Enum("b".into()));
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
        assert!(
            load(unknown, &[("b.svg", "<svg/>")]).is_err(),
            "icon_from names no enum"
        );
    }

    #[test]
    fn a_package_of_any_other_format_is_refused_saying_which_app_it_was_made_for() {
        let with = |line: &str| {
            let manifest =
                manifest().replace(&format!("{PACKAGE_FORMAT_KEY} = {PACKAGE_FORMAT}\n"), line);
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        assert!(with(&format!("{PACKAGE_FORMAT_KEY} = {PACKAGE_FORMAT}\n")).is_ok());
        let age = |line: &str| match with(line) {
            Err(e @ PackageError::OtherFormat { age, .. }) => (age, e.to_string()),
            other => panic!("{line:?} was not refused for its format: {other:?}"),
        };
        let (older, said) = age("halo = 2\n");
        assert_eq!(
            older,
            PackageAge::MadeForOlderApp,
            "a package from before formats were stated, with a key long gone"
        );
        assert!(
            said.contains("Made for an older Prism") && said.contains("no `package` key"),
            "{said}"
        );
        assert_eq!(
            age(&format!("{PACKAGE_FORMAT_KEY} = {}\n", PACKAGE_FORMAT - 1)).0,
            PackageAge::MadeForOlderApp
        );
        let (newer, said) = age(&format!("{PACKAGE_FORMAT_KEY} = {}\n", PACKAGE_FORMAT + 1));
        assert_eq!(newer, PackageAge::NeedsNewerApp);
        assert!(said.contains("Needs a newer Prism"), "{said}");
        for not_an_integer in [
            format!("\"{PACKAGE_FORMAT}\""),
            format!("{PACKAGE_FORMAT}.0"),
        ] {
            let said = with(&format!("{PACKAGE_FORMAT_KEY} = {not_an_integer}\n"))
                .map(drop)
                .unwrap_err()
                .to_string();
            assert!(
                said.contains("must be an integer") && said.contains(&not_an_integer),
                "{said}"
            );
        }
    }

    #[test]
    fn the_luau_table_goes_with_tool_luau() {
        let with = |table: &str, script: bool| {
            let manifest = manifest().replace("[kind]", &format!("{table}\n[kind]"));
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
        let def = with("", true).unwrap();
        assert_eq!(
            def.luau,
            Some(LuauScript {
                needs: Vec::new(),
                source: "return {}".into()
            })
        );
        assert!(with("", false).unwrap().luau.is_none());
        let needs_ml = "[luau]\nneeds = [\"ml\"]\n";
        assert_eq!(
            with(needs_ml, true).unwrap().tool.luau.unwrap().needs,
            [crate::tool::HostCapability::Ml]
        );
        assert!(
            matches!(with(needs_ml, false), Err(PackageError::MissingFile(_))),
            "needs without a script"
        );
        let api = ["[luau]", "api = 1"].join("\n");
        assert!(
            with(&api, true).is_err(),
            "the Luau API number is gone with the package format"
        );
        assert!(
            with("[luau]\nentry = \"x\"\n", true).is_err(),
            "unknown keys"
        );
    }

    #[test]
    fn the_bake_key_names_a_mode() {
        let with = |line: &str| {
            let manifest = manifest().replace("[kind]", &format!("{line}\n[kind]"));
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", A_PASS_THAT_DRAWS_BLACK),
            ])
        };
        assert_eq!(with("").unwrap().bake, None);
        assert_eq!(with("bake = \"auto\"").unwrap().bake, Some(BakeMode::Auto));
        assert_eq!(
            with("bake = \"manual\"").unwrap().bake,
            Some(BakeMode::Manual)
        );
        assert!(with("bake = \"later\"").is_err(), "only auto or manual");
        let manual = with("bake = \"manual\"").unwrap();
        assert_eq!(
            manual.bake_mode(),
            None,
            "without a bake callback no mode applies"
        );
        assert!(
            ValidatedTool::new(manual).is_err(),
            "a declared mode needs a bake hook"
        );
        ValidatedTool::new(with("").unwrap()).unwrap();
    }

    #[test]
    fn a_field_that_may_only_name_a_top_level_param_refuses_a_struct_field() {
        let manifest = |line: &str| {
            manifest().replace("[kind]", &format!("{line}\n[kind]"))
                + "[[params]]\nkey = \"band\"\nlabel = \"Band\"\n\
                   kind = { struct = { fields = [{ key = \"hue\", label = \"Hue\", \
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } } }] } }\n"
        };
        let with = |line: &str| {
            let manifest = manifest(line);
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        let top_level = with("icon_from = \"band\"").unwrap_err().to_string();
        assert!(
            top_level.contains("not an enum param with `icons`"),
            "{top_level}"
        );
        let nested = with("icon_from = \"band.hue\"").unwrap_err().to_string();
        assert!(
            nested.contains("may only name a top-level param"),
            "{nested}"
        );
        let malformed = with("icon_from = \"band..hue\"").unwrap_err().to_string();
        assert!(malformed.contains("empty segment"), "{malformed}");
    }

    const CROPPING_MANIFEST_BODY: &str = r#"
id = "test.cropping"
version = 1
name = "Cropping"
icon = "icon.svg"

[kind]
type = "geometry"
wgsl = "main.wgsl"
frame = "changes"
CROP_AND_GUIDES

[[params]]
key = "rect"
label = "Rect"
kind = { rect = { default = { min = { x = 0.0, y = 0.0 }, max = { x = 1.0, y = 1.0 } }, unit = "long_edge_fraction" } }

[[params]]
key = "aspect"
label = "Aspect"
kind = { enum = { default = "a", options = [{ key = "a", label = "A" }] } }

[[params]]
key = "fill"
label = "Fill"
kind = { bool = { default = true } }

[[params]]
key = "corners"
label = "Corners"
kind = { struct = { fields = [
    { key = "top_left", label = "Top left", kind = { point = { default = { x = 0.0, y = 0.0 }, unit = "plain" } } },
    { key = "top_right", label = "Top right", kind = { point = { default = { x = 1.0, y = 0.0 }, unit = "plain" } } },
    { key = "bottom_right", label = "Bottom right", kind = { point = { default = { x = 1.0, y = 1.0 }, unit = "plain" } } },
    { key = "bottom_left", label = "Bottom left", kind = { point = { default = { x = 0.0, y = 1.0 }, unit = "plain" } } },
] } }

[[params]]
key = "lines"
label = "Lines"
kind = { list = { default_len = 0, LINES_MAX item = { struct = { fields = [
    { key = "start", label = "Start", kind = { point = { default = { x = 0.0, y = 0.0 }, unit = "long_edge_fraction" } } },
    { key = "end", label = "End", kind = { point = { default = { x = 0.0, y = 0.0 }, unit = "long_edge_fraction" } } },
    { key = "enabled", label = "Enabled", kind = { bool = { default = true } } },
] } } } }
"#;

    fn cropping_manifest() -> &'static str {
        static STATED: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
            crate::package::in_this_package_format(CROPPING_MANIFEST_BODY)
        });
        &STATED
    }

    fn cropping(crop_and_guides: &str, lines_max: &str) -> Result<ToolDef, PackageError> {
        let manifest = cropping_manifest()
            .replace("CROP_AND_GUIDES", crop_and_guides)
            .replace("LINES_MAX", lines_max);
        build(&[
            ("tool.toml", manifest.as_str()),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "fn main() {}\n"),
        ])
    }

    #[test]
    fn a_perspective_crop_names_an_aspect_option_and_a_struct_of_four_corners() {
        let crop = "[kind.crop]\nrect = \"rect\"\naspect = \"aspect\"\norientation = \"aspect\"";
        let with = |perspective: &str| {
            cropping(
                &format!("{crop}\n[kind.crop.perspective]\n{perspective}"),
                "",
            )
        };
        let def = with("aspect_option = \"a\"\ncorners = \"corners\"").unwrap();
        assert_eq!(
            def.crop_controls().expect("declared").perspective,
            Some(PerspectiveCrop {
                aspect_option: OptionKey::new("a"),
                corners: param_path!("corners").clone(),
            })
        );
        let refused = |perspective: &str| with(perspective).unwrap_err().to_string();
        let no_option = refused("aspect_option = \"b\"\ncorners = \"corners\"");
        assert!(
            no_option.contains("`b`, which is not an option of `aspect`"),
            "{no_option}"
        );
        let no_corners = refused("aspect_option = \"a\"\ncorners = \"rect\"");
        assert!(
            no_corners.contains("not a struct of the points top_left"),
            "{no_corners}"
        );
    }

    #[test]
    fn a_crop_view_and_line_guides_are_declared_by_the_params_they_edit() {
        let crop = "[kind.crop]\nrect = \"rect\"\naspect = \"aspect\"\norientation = \"aspect\"\nfill = \"fill\"";
        let guides = "[kind.guides]\nlines = \"lines\"";
        let def = cropping(&format!("{crop}\n{guides}"), "max_len = 4,").unwrap();
        let controls = def.crop_controls().expect("declared");
        assert_eq!(
            (&controls.rect, controls.fill.as_ref()),
            (param_path!("rect"), Some(param_path!("fill")))
        );
        assert_eq!(
            def.line_guides(),
            Some(&LineGuides {
                lines: param_path!("lines").clone(),
                at_most: 4
            })
        );

        let not_a_rect = crop.replace("rect = \"rect\"", "rect = \"fill\"");
        assert!(
            cropping(&not_a_rect, "")
                .unwrap_err()
                .to_string()
                .contains("`kind.crop.rect` names `fill`, which is not a rect param")
        );
        let not_a_bool = crop.replace("fill = \"fill\"", "fill = \"aspect\"");
        assert!(
            cropping(&not_a_bool, "")
                .unwrap_err()
                .to_string()
                .contains("which is not a bool param")
        );
        let unbounded = cropping(guides, "").unwrap_err().to_string();
        assert!(
            unbounded.contains("not a list with `max_len`"),
            "{unbounded}"
        );

        let refusal = |def: ToolDef| ValidatedTool::new(def).map(drop).unwrap_err().to_string();
        let needs = refusal(def);
        assert!(
            needs.contains("needs `uncropped`, `cropping` and `framings`"),
            "{needs}"
        );
        let mut undeclared = cropping("", "").unwrap();
        undeclared
            .callbacks
            .set_cropped(std::sync::Arc::new(|_, _, _| Ok(Default::default())));
        assert!(refusal(undeclared).contains("need `[kind.crop]`"));
    }

    #[test]
    fn a_list_longer_than_its_max_len_is_refused() {
        let def = cropping("", "max_len = 1,").unwrap();
        let kind = def.params.kind_at(param_path!("lines")).unwrap();
        let ParamKind::List { item, .. } = kind else {
            panic!("{kind:?}")
        };
        let line = item.default_value();
        assert!(kind.accepts(&crate::params::ParamValue::List(vec![line.clone()])));
        assert!(
            !kind.accepts(&crate::params::ParamValue::List(vec![line.clone(), line])),
            "two lines in a list of at most one"
        );
    }

    #[test]
    fn pick_names_a_param_or_struct_field_and_needs_the_hook() {
        let with = |line: &str| {
            let manifest = manifest().replace("[kind]", &format!("{line}\n[kind]"))
                + "[[params]]\nkey = \"amount\"\nlabel = \"Amount\"\n\
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } }\n\
                   [[params]]\nkey = \"band\"\nlabel = \"Band\"\n\
                   kind = { struct = { fields = [{ key = \"hue\", label = \"Hue\", \
                   kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" } } }] } }\n";
            build(&[
                ("tool.toml", manifest.as_str()),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", A_PASS_THAT_DRAWS_BLACK),
            ])
        };
        assert_eq!(with("").unwrap().pick, None);
        let refusal = |def: ToolDef| ValidatedTool::new(def).map(drop).unwrap_err().to_string();
        let top = with("pick = \"amount\"").unwrap();
        assert_eq!(top.pick, Some(param_path!("amount").clone()));
        assert!(with("pick = \"band.hue\"").is_ok());
        for bad in ["nope", "band.nope", "amount.x", "band"] {
            let r = with(&format!("pick = \"{bad}\""));
            if bad == "band" {
                assert!(r.is_ok(), "a whole struct param is a param");
                continue;
            }
            let e = r.unwrap_err().to_string();
            assert!(e.contains(&format!("`pick` names `{bad}`")), "{e}");
        }
        assert!(refusal(top).contains("`pick` in tool.toml"));
        let mut hook = with("").unwrap();
        hook.callbacks
            .set_pick(std::sync::Arc::new(|_, _, _, _, _| Ok(Default::default())));
        assert!(refusal(hook.clone()).contains("`pick` in tool.luau"));
        hook.pick = Some(param_path!("amount").clone());
        ValidatedTool::new(hook).unwrap();
    }

    #[test]
    fn includes_are_normalised_before_dedup_and_allow_trailing_comments() {
        let files = [
            ("tool.toml", manifest()),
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
            ("tool.toml", manifest()),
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
            ("tool.toml", manifest()),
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
        std::fs::write(pkg.join("tool.toml"), manifest()).unwrap();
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

        std::fs::write(pkg.join("real.wgsl"), "// inside\n").unwrap();
        symlink(pkg.join("real.wgsl"), pkg.join("inside.wgsl")).unwrap();
        std::fs::write(
            pkg.join("main.wgsl"),
            "#include \"inside.wgsl\"\nfn main() {}\n",
        )
        .unwrap();
        ToolDef::from_dir(&pkg).expect("a symlink that stays inside the package is fine");
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn input_output_and_placement_default_to_a_middle_rgb_image_tool() {
        let toml = manifest()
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
        let typo = manifest().replace("placement = ", "placment = ");
        assert!(
            matches!(load(typo), Err(PackageError::Manifest(_))),
            "top level"
        );
        let kind = manifest().replace("type = \"filter\"", "type = \"filter\"\npixel_wsgl = \"x\"");
        assert!(
            matches!(load(kind), Err(PackageError::Manifest(_))),
            "[kind]"
        );
        let pass = manifest().replace("wgsl = \"main.wgsl\"", "wgsl = \"main.wgsl\"\nwhen_ = []");
        assert!(
            matches!(load(pass), Err(PackageError::Manifest(_))),
            "a pass"
        );
        let param = format!(
            "{}\n[[params]]\nkey = \"a\"\nlabel = \"A\"\nhiden = true\n\
             kind = {{ float = {{ default = 0.0, min = 0.0, max = 1.0, unit = \"plain\" }} }}\n",
            manifest()
        );
        assert!(
            matches!(load(param), Err(PackageError::Manifest(_))),
            "a param"
        );
        let kind_field = format!(
            "{}\n[[params]]\nkey = \"a\"\nlabel = \"A\"\n\
             kind = {{ float = {{ default = 0.0, min = 0.0, max = 1.0, unit = \"plain\", unti = \"stops\" }} }}\n",
            manifest()
        );
        assert!(
            matches!(load(kind_field), Err(PackageError::Manifest(_))),
            "a param kind"
        );
        let geometry = manifest().replace(
            "type = \"filter\"",
            "type = \"geometry\"\nmap = \"analytic\"\ninverse_wgsl = \"main.wgsl\"",
        );
        assert!(
            matches!(load(geometry), Err(PackageError::Manifest(_))),
            "the old geometry `map` grammar is gone"
        );
        let modifier = manifest().replace("type = \"filter\"", "type = \"mask_modifier\"");
        assert!(
            matches!(load(modifier), Err(PackageError::Manifest(_))),
            "the old mask_modifier kind is gone"
        );
    }

    #[test]
    fn enum_options_need_a_key_and_saved_edits_keep_it() {
        let manifest = |options: &str| {
            format!(
                "{}\n[[params]]\nkey = \"mode\"\nlabel = \"Mode\"\n\
                 kind = {{ enum = {{ default = \"custom_light\", options = [{options}] }} }}\n",
                manifest()
            )
        };
        let build_with = |toml: &str| {
            build(&[
                ("tool.toml", toml),
                ("icon.svg", "<svg/>"),
                ("main.wgsl", "fn main() {}\n"),
            ])
        };
        let def = build_with(&manifest(
            "{ key = \"as_shot\", label = \"As Shot\" }, { key = \"custom_light\", label = \"Custom\" }",
        ))
        .unwrap();
        let ParamKind::Enum {
            options, default, ..
        } = &def.params[0].kind
        else {
            panic!("expected an enum")
        };
        let keys: Vec<_> = options.iter().map(|o| o.key.as_str()).collect();
        assert_eq!(keys, ["as_shot", "custom_light"]);
        assert_eq!(default.as_str(), "custom_light");
        let label_only = manifest("\"As Shot\", { key = \"custom_light\", label = \"Custom\" }");
        assert!(
            matches!(build_with(&label_only), Err(PackageError::Manifest(_))),
            "a label is not a key"
        );
        let v = crate::params::ParamValue::Enum("custom_light".into());
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"enum":"custom_light"}"#
        );
    }

    #[test]
    fn core_modules_are_included_from_the_app_not_the_package() {
        let files = [
            ("tool.toml", manifest()),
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
            ("tool.toml", manifest()),
            ("icon.svg", "<svg/>"),
            ("main.wgsl", "#include \"core/nope.wgsl\"\nfn main() {}\n"),
        ];
        assert!(
            matches!(build(&files), Err(PackageError::Invalid(m)) if m.contains("core/nope.wgsl"))
        );
    }

    #[test]
    fn param_hidden_parses_and_defaults_false() {
        let toml = crate::package::in_this_package_format(
            r#"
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
kind = { float = { default = 0.0, min = -1.0, max = 1.0, unit = "plain" } }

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
kind = { float = { default = 0.0, min = 0.0, max = 1.0, unit = "plain" } }
[[params.kind.struct.fields]]
key = "internal"
label = "Internal"
hidden = true
kind = { float = { default = 0.0, min = -10.0, max = 10.0, unit = "plain" } }
"#,
        );
        let files = [
            ("tool.toml", toml.as_str()),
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
        let defaults = def.default_params();
        assert_eq!(
            defaults.at_as::<bool>(param_path!("secret")),
            Some(false),
            "defaults still include hidden params"
        );
        assert_eq!(
            defaults.at_as::<f32>(param_path!("group.internal")),
            Some(0.0),
            "defaults still include hidden struct fields"
        );
    }
}
