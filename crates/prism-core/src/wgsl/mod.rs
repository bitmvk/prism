//! WGSL code generation: the `Params` struct for a schema, its uniform byte layout,
//! identifier mangling (so several tools can share one fused shader), shader assembly, the
//! loop budget and the source map that points shader errors at the author's files.
//!
//! The tool shader contract (what a tool's WGSL may use) is written up for authors in
//! `docs/formats/tool-shaders.md`, and versioned with the package format
//! ([`crate::package::PACKAGE_VERSION`]).

use crate::params::{ParamKind, ParamSpec, ParamValue, Params, Stroke, Unit};
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

pub mod assemble;
pub mod budget;

pub const PRELUDE: &str = include_str!("prelude.wgsl");

/// The opt-in WGSL modules a shader pulls in with `#include "core/<name>.wgsl"` (see the
/// prelude's header). The `core/` include prefix is reserved for them: a package's own files
/// there are never read.
const CORE_MODULES: [(&str, &str); 3] = [
    ("core/oklab.wgsl", include_str!("core/oklab.wgsl")),
    ("core/srgb.wgsl", include_str!("core/srgb.wgsl")),
    ("core/cct.wgsl", include_str!("core/cct.wgsl")),
];

/// The source of core module `path` (`"core/oklab.wgsl"`), if there is one.
pub fn core_module(path: &str) -> Option<&'static str> {
    CORE_MODULES.iter().find(|(p, _)| *p == path).map(|(_, src)| *src)
}

/// The names the prelude and the core modules declare: the `core_*` names a tool may use
/// without declaring them.
fn core_names() -> &'static HashSet<String> {
    static N: OnceLock<HashSet<String>> = OnceLock::new();
    N.get_or_init(|| {
        let mut src = String::from(PRELUDE);
        for (_, m) in CORE_MODULES {
            src.push_str(m);
        }
        declared_names(&naga::front::wgsl::parse_str(&src).expect("core modules parse"))
    })
}

/// Refuses a tool-declared name in the `core_` namespace, which belongs to the app (the
/// prelude, the core modules and generated code). `names` are the names a tool's WGSL
/// declares, its `#include`d core modules' included.
pub(crate) fn check_tool_names<'a>(
    names: impl IntoIterator<Item = &'a String>,
) -> Result<(), ShaderError> {
    let mut bad: Vec<&str> = (names.into_iter())
        .filter(|n| n.starts_with("core_") && !core_names().contains(*n))
        .map(String::as_str)
        .collect();
    bad.sort();
    match bad.first() {
        None => Ok(()),
        Some(n) => Err(ShaderError(format!(
            "`{n}`: names starting with `core_` are reserved for the app"
        ))),
    }
}

/// Format of working-space images between tools.
pub const WORKING: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

// ── uniform layout ──────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum WTy {
    F32,
    U32,
    I32,
    Vec2,
    Vec3,
    Vec4,
    Mat3,
    Struct(String, Vec<(String, WTy)>),
}

impl WTy {
    fn align(&self) -> usize {
        match self {
            WTy::F32 | WTy::U32 | WTy::I32 => 4,
            WTy::Vec2 => 8,
            WTy::Vec3 | WTy::Vec4 | WTy::Mat3 => 16,
            // Uniform address space: struct members are 16-byte aligned.
            WTy::Struct(_, f) => f.iter().map(|(_, t)| t.align()).max().unwrap_or(4).max(16),
        }
    }
    fn size(&self) -> usize {
        match self {
            WTy::F32 | WTy::U32 | WTy::I32 => 4,
            WTy::Vec2 => 8,
            WTy::Vec3 => 12,
            WTy::Vec4 => 16,
            WTy::Mat3 => 48,
            WTy::Struct(_, f) => round_up(struct_end(f), self.align()),
        }
    }
    fn name(&self) -> String {
        match self {
            WTy::F32 => "f32".into(),
            WTy::U32 => "u32".into(),
            WTy::I32 => "i32".into(),
            WTy::Vec2 => "vec2f".into(),
            WTy::Vec3 => "vec3f".into(),
            WTy::Vec4 => "vec4f".into(),
            WTy::Mat3 => "mat3x3f".into(),
            WTy::Struct(n, _) => n.clone(),
        }
    }
}

fn round_up(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

fn struct_end(fields: &[(String, WTy)]) -> usize {
    fields
        .iter()
        .fold(0, |off, (_, t)| round_up(off, t.align()) + t.size())
}

fn core_struct(name: &str, fields: &[(&str, WTy)]) -> WTy {
    WTy::Struct(
        name.into(),
        fields
            .iter()
            .map(|(n, t)| (n.to_string(), t.clone()))
            .collect(),
    )
}

fn data_ref() -> WTy {
    core_struct(
        "CoreDataRef",
        &[
            ("offset", WTy::U32),
            ("count", WTy::U32),
            ("stride", WTy::U32),
        ],
    )
}

/// WGSL type for a param kind. `None` = not a struct field (Blob textures are bindings,
/// but they still get a `u32` presence flag, see `field_ty`).
fn kind_ty(kind: &ParamKind, struct_name: &str) -> WTy {
    use ParamKind as K;
    match kind {
        K::Float { .. } => WTy::F32,
        K::Int { .. } => WTy::I32,
        K::Bool { .. } | K::Enum { .. } | K::Blob | K::Text { .. } => WTy::U32,
        K::Range { .. } => core_struct(
            "CoreRange",
            &[("lo", WTy::F32), ("hi", WTy::F32), ("feather", WTy::F32)],
        ),
        K::Wheel { .. } => core_struct(
            "CoreWheel",
            &[("hue", WTy::F32), ("sat", WTy::F32), ("lum", WTy::F32)],
        ),
        K::Color { .. } => WTy::Vec3,
        K::Curve { .. } => core_struct("CoreCurve", &[("row", WTy::U32), ("periodic", WTy::U32)]),
        K::Gradient { .. } => core_struct("CoreGradient", &[("row", WTy::U32)]),
        K::Matrix3 { .. } => WTy::Mat3,
        K::Point { .. } => WTy::Vec2,
        K::Rect { .. } => WTy::Vec4,
        K::Strokes | K::List { .. } => data_ref(),
        K::Lut3d => core_struct(
            "CoreLut3d",
            &[
                ("slot", WTy::U32),
                ("size", WTy::U32),
                ("present", WTy::U32),
            ],
        ),
        K::Struct { fields } => WTy::Struct(
            struct_name.to_string(),
            fields
                .iter()
                .map(|f| {
                    (
                        f.key.clone(),
                        kind_ty(&f.kind, &format!("{struct_name}_{}", f.key)),
                    )
                })
                .collect(),
        ),
    }
}

/// Hidden fields appended to every generated `Params` struct.
fn hidden_fields() -> Vec<(String, WTy)> {
    vec![
        ("core_opacity".into(), WTy::F32),
        ("core_blend".into(), WTy::U32),
        ("core_frame".into(), WTy::Vec2),
    ]
}

fn params_ty(specs: &[ParamSpec]) -> WTy {
    let mut fields: Vec<(String, WTy)> = specs
        .iter()
        .map(|s| {
            (
                s.key.clone(),
                kind_ty(&s.kind, &format!("Params_{}", s.key)),
            )
        })
        .collect();
    fields.extend(hidden_fields());
    WTy::Struct("Params".into(), fields)
}

/// WGSL declarations for the user-defined (non-core) structs, innermost first.
fn struct_decls(t: &WTy, out: &mut Vec<String>) {
    if let WTy::Struct(name, fields) = t {
        for (_, ft) in fields {
            struct_decls(ft, out);
        }
        if !name.starts_with("Core") {
            // Uniform layout: struct members are 16-aligned and padded to a multiple of 16.
            let body: Vec<String> = fields
                .iter()
                .map(|(n, t)| match t {
                    WTy::Struct(..) => {
                        format!("    @align(16) @size({}) {n}: {},", t.size(), t.name())
                    }
                    _ => format!("    {n}: {},", t.name()),
                })
                .collect();
            let decl = format!("struct {name} {{\n{}\n}}", body.join("\n"));
            if !out.contains(&decl) {
                out.push(decl);
            }
        }
    }
}

/// Generated block for one tool: struct decls, the params uniform (named `uniform`) and blob
/// bindings, starting at `binding` in group 1. Returns (source, number of bindings used).
pub fn tool_decls(specs: &[ParamSpec], binding: u32, uniform: &str) -> (String, u32) {
    let ty = params_ty(specs);
    let mut decls = Vec::new();
    struct_decls(&ty, &mut decls);
    let mut src = decls.join("\n");
    src.push_str(&format!(
        "\n@group(1) @binding({binding}) var<uniform> {uniform}: Params;\n"
    ));
    let mut n = 1;
    for s in specs.iter().filter(|s| matches!(s.kind, ParamKind::Blob)) {
        src.push_str(&format!(
            "@group(1) @binding({}) var blob_{}: texture_2d<f32>;\n",
            binding + n,
            s.key
        ));
        n += 1;
    }
    (src, n)
}

/// Keys of Blob params, in binding order.
pub fn blob_keys(specs: &[ParamSpec]) -> Vec<String> {
    specs
        .iter()
        .filter(|s| matches!(s.kind, ParamKind::Blob))
        .map(|s| s.key.clone())
        .collect()
}

// ── resources referenced from uniforms ──────────────────────────────

/// Collects per-render resources that uniforms point into: atlas rows (curves,
/// gradients, encode tables), the flat `core_data` buffer and 3D LUT slots.
#[derive(Default)]
pub struct Resources {
    pub atlas_rows: Vec<Vec<[f32; 4]>>,
    pub data: Vec<f32>,
    /// 33³ LUTs (RGB), each `33*33*33` entries, r fastest.
    pub luts: Vec<Vec<[f32; 3]>>,
}

pub const ATLAS_WIDTH: usize = 4096;
pub const LUT_SIZE: usize = 33;

impl Resources {
    pub fn push_row(&mut self, f: impl Fn(f32) -> [f32; 4]) -> u32 {
        let row = (0..ATLAS_WIDTH)
            .map(|i| f(i as f32 / (ATLAS_WIDTH - 1) as f32))
            .collect();
        self.atlas_rows.push(row);
        (self.atlas_rows.len() - 1) as u32
    }
}

/// Needed to resolve Blob / Lut3d references while serializing params.
pub trait BlobLookup {
    fn lut(&self, r: &crate::params::BlobRef) -> Option<Vec<[f32; 3]>>;
}

pub struct SerializeCtx<'a> {
    pub scale: f32,
    pub res: &'a mut Resources,
    pub blobs: &'a dyn BlobLookup,
}

fn put(buf: &mut Vec<u8>, off: usize, bytes: &[u8]) {
    if buf.len() < off + bytes.len() {
        buf.resize(off + bytes.len(), 0);
    }
    buf[off..off + bytes.len()].copy_from_slice(bytes);
}

fn put_f32s(buf: &mut Vec<u8>, off: usize, v: &[f32]) {
    put(buf, off, bytemuck::cast_slice(v));
}

fn put_u32s(buf: &mut Vec<u8>, off: usize, v: &[u32]) {
    put(buf, off, bytemuck::cast_slice(v));
}

/// Flattens a list item for `core_data`, fields in declaration order
/// (only plain numeric kinds are allowed in lists).
pub fn flatten_value(kind: &ParamKind, v: &ParamValue, out: &mut Vec<f32>) {
    use ParamValue as V;
    match (kind, v) {
        (_, V::Float(x)) => out.push(*x),
        (_, V::Int(x)) => out.push(*x as f32),
        (_, V::Bool(b)) => out.push(*b as u32 as f32),
        (_, V::Enum(i)) => out.push(*i as f32),
        (_, V::Range(r)) => out.extend([r.lo, r.hi, r.feather]),
        (_, V::Wheel(w)) => out.extend([w.hue, w.sat, w.lum]),
        (_, V::Color(c)) => out.extend(c),
        (_, V::Point(p)) => out.extend([p.x, p.y]),
        (_, V::Rect(r)) => out.extend([r.min.x, r.min.y, r.max.x, r.max.y]),
        (_, V::Matrix3(m)) => out.extend(m.0.iter().flatten().map(|&x| x as f32)),
        (ParamKind::Struct { fields }, V::Struct(m)) => {
            for f in fields {
                let fv = m
                    .get(&f.key)
                    .cloned()
                    .unwrap_or_else(|| f.kind.default_value());
                flatten_value(&f.kind, &fv, out);
            }
        }
        _ => {}
    }
}

/// Whether a kind may appear inside a `List` item.
pub fn list_item_ok(kind: &ParamKind) -> bool {
    use ParamKind as K;
    match kind {
        K::Float { .. }
        | K::Int { .. }
        | K::Bool { .. }
        | K::Enum { .. }
        | K::Range { .. }
        | K::Wheel { .. }
        | K::Color { .. }
        | K::Point { .. }
        | K::Rect { .. }
        | K::Matrix3 { .. } => true,
        K::Struct { fields } => fields.iter().all(|f| list_item_ok(&f.kind)),
        _ => false,
    }
}

/// Floats per dab in `core_data`.
pub(crate) const DAB_LEN: usize = 6;

/// Converts strokes to dabs (x, y, radius, hardness, flow, erase) at ¼-radius spacing.
pub fn stroke_dabs(strokes: &[Stroke]) -> Vec<f32> {
    let mut out = Vec::new();
    for s in strokes {
        let spacing = (s.radius * 0.25).max(1e-5);
        let mut emit = |p: crate::geom::Pt, pressure: f32| {
            out.extend([
                p.x,
                p.y,
                s.radius,
                s.hardness,
                s.flow * pressure,
                if s.erase { 1.0 } else { 0.0 },
            ]);
        };
        let Some(first) = s.points.first() else {
            continue;
        };
        emit(first.at, first.pressure);
        // Path length since the last dab, carried over points closer than the spacing.
        let mut since = 0.0f32;
        for w in s.points.windows(2) {
            let d = w[0].at.dist(w[1].at);
            if d <= 0.0 {
                continue;
            }
            let n = ((since + d) / spacing).floor() as usize;
            for k in 1..=n {
                let t = ((k as f32 * spacing - since) / d).clamp(0.0, 1.0);
                let p = crate::geom::Pt::new(
                    w[0].at.x + (w[1].at.x - w[0].at.x) * t,
                    w[0].at.y + (w[1].at.y - w[0].at.y) * t,
                );
                emit(p, w[0].pressure + (w[1].pressure - w[0].pressure) * t);
            }
            since = (since + d - n as f32 * spacing).max(0.0);
        }
    }
    out
}

fn write_value(
    kind: &ParamKind,
    v: &ParamValue,
    off: usize,
    buf: &mut Vec<u8>,
    cx: &mut SerializeCtx,
) {
    use ParamKind as K;
    use ParamValue as V;
    let default = kind.default_value();
    let v = if kind.accepts(v) { v } else { &default };
    match (kind, v) {
        (K::Float { unit, .. }, V::Float(x)) => {
            let x = if *unit == Unit::SourcePixels {
                x * cx.scale
            } else {
                *x
            };
            put_f32s(buf, off, &[x]);
        }
        (_, V::Float(x)) => put_f32s(buf, off, &[*x]),
        (_, V::Int(x)) => put(buf, off, &x.to_le_bytes()),
        (_, V::Bool(b)) => put_u32s(buf, off, &[*b as u32]),
        (_, V::Enum(i)) => put_u32s(buf, off, &[*i as u32]),
        (_, V::Range(r)) => put_f32s(buf, off, &[r.lo, r.hi, r.feather]),
        (_, V::Wheel(w)) => put_f32s(buf, off, &[w.hue, w.sat, w.lum]),
        (_, V::Color(c)) => put_f32s(buf, off, c),
        (K::Curve { periodic, .. }, V::Curve(c)) => {
            let (c, p) = (c.clone(), *periodic);
            let row = cx.res.push_row(move |x| [c.eval(x, p), 0.0, 0.0, 0.0]);
            put_u32s(buf, off, &[row, p as u32]);
        }
        (_, V::Gradient(g)) => {
            let g = g.clone();
            let row = cx.res.push_row(move |t| {
                let c = g.eval(t);
                [c[0], c[1], c[2], 1.0]
            });
            put_u32s(buf, off, &[row]);
        }
        (_, V::Matrix3(m)) => put_f32s(buf, off, &m.to_wgsl()),
        (_, V::Point(p)) => put_f32s(buf, off, &[p.x, p.y]),
        (_, V::Rect(r)) => put_f32s(buf, off, &[r.min.x, r.min.y, r.max.x, r.max.y]),
        (_, V::Strokes(s)) => {
            let dabs = stroke_dabs(s);
            let offset = cx.res.data.len() as u32;
            let count = (dabs.len() / DAB_LEN) as u32;
            cx.res.data.extend(dabs);
            put_u32s(buf, off, &[offset, count, DAB_LEN as u32]);
        }
        (K::List { item, .. }, V::List(items)) => {
            let mut stride_probe = Vec::new();
            flatten_value(item, &item.default_value(), &mut stride_probe);
            let offset = cx.res.data.len() as u32;
            for it in items {
                flatten_value(item, it, &mut cx.res.data);
            }
            put_u32s(
                buf,
                off,
                &[offset, items.len() as u32, stride_probe.len() as u32],
            );
        }
        (_, V::Lut3d(r)) => {
            let lut = r.as_ref().and_then(|r| cx.blobs.lut(r));
            match lut {
                Some(l) => {
                    cx.res.luts.push(l);
                    put_u32s(
                        buf,
                        off,
                        &[(cx.res.luts.len() - 1) as u32, LUT_SIZE as u32, 1],
                    );
                }
                None => put_u32s(buf, off, &[0, LUT_SIZE as u32, 0]),
            }
        }
        (_, V::Blob(r)) => put_u32s(buf, off, &[r.is_some() as u32]),
        (_, V::Text(t)) => put_u32s(buf, off, &[!t.is_empty() as u32]),
        (K::Struct { fields }, V::Struct(m)) => {
            let ty = kind_ty(kind, "S");
            let WTy::Struct(_, tys) = ty else {
                unreachable!()
            };
            let mut o = 0;
            for (f, (_, t)) in fields.iter().zip(tys.iter()) {
                o = round_up(o, t.align());
                let fv = m
                    .get(&f.key)
                    .cloned()
                    .unwrap_or_else(|| f.kind.default_value());
                write_value(&f.kind, &fv, off + o, buf, cx);
                o += t.size();
            }
        }
        _ => {}
    }
}

/// Byte offset of param `key` in the uniform `serialize_params` writes.
pub(crate) fn param_offset(specs: &[ParamSpec], key: &str) -> Option<usize> {
    let WTy::Struct(_, fields) = params_ty(specs) else {
        unreachable!()
    };
    let i = specs.iter().position(|s| s.key == key)?;
    let before = struct_end(&fields[..i]);
    Some(round_up(before, fields[i].1.align()))
}

/// Serializes `params` into the uniform layout of the generated `Params` struct.
pub fn serialize_params(
    specs: &[ParamSpec],
    params: &Params,
    opacity: f32,
    blend: u32,
    frame: [f32; 2],
    cx: &mut SerializeCtx,
) -> Vec<u8> {
    let ty = params_ty(specs);
    let WTy::Struct(_, fields) = &ty else {
        unreachable!()
    };
    let mut buf = vec![0u8; ty.size()];
    let mut off = 0;
    for (i, (_, t)) in fields.iter().enumerate() {
        off = round_up(off, t.align());
        if let Some(spec) = specs.get(i) {
            let v = params
                .value(&spec.key)
                .cloned()
                .unwrap_or_else(|| spec.kind.default_value());
            write_value(&spec.kind, &v, off, &mut buf, cx);
        } else {
            match i - specs.len() {
                0 => put_f32s(&mut buf, off, &[opacity]),
                1 => put_u32s(&mut buf, off, &[blend]),
                _ => put_f32s(&mut buf, off, &frame),
            }
        }
        off += t.size();
    }
    buf.resize(ty.size(), 0);
    buf
}

// ── declared names ──────────────────────────────────────────────────

fn declared_names(m: &naga::Module) -> HashSet<String> {
    let mut s = HashSet::new();
    s.extend(m.types.iter().filter_map(|(_, t)| t.name.clone()));
    s.extend(m.functions.iter().filter_map(|(_, f)| f.name.clone()));
    s.extend(
        m.global_variables
            .iter()
            .filter_map(|(_, g)| g.name.clone()),
    );
    s.extend(m.constants.iter().filter_map(|(_, c)| c.name.clone()));
    s.extend(m.overrides.iter().filter_map(|(_, o)| o.name.clone()));
    s
}

fn prelude_names() -> &'static HashSet<String> {
    static N: OnceLock<HashSet<String>> = OnceLock::new();
    N.get_or_init(|| {
        declared_names(&naga::front::wgsl::parse_str(PRELUDE).expect("prelude parses"))
    })
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ShaderError(pub String);

// ── source map ──────────────────────────────────────────────────────

/// A source-map marker: the line after it is line `line` of `file`. `#include` expansion
/// ([`crate::package`]) and the assemblers put one wherever the text switches files, so an
/// error in an assembled shader can name the author's file and line ([`locate`]). It is a
/// comment, so it changes nothing else, and [`mangle`] leaves comments alone.
pub fn line_marker(line: usize, file: &str) -> String {
    format!("{MARKER}{line} \"{file}\"")
}

const MARKER: &str = "// #line ";

/// The file and line a [`line_marker`] line names, if `line` is one.
pub(crate) fn marker(line: &str) -> Option<(&str, usize)> {
    let (n, f) = line.strip_prefix(MARKER)?.split_once(' ')?;
    Some((f.trim_matches('"'), n.parse().ok()?))
}

/// The file and line that byte `offset` of an assembled `src` came from, by the last
/// [`line_marker`] above it (`<shader>` and the plain line number without one), and the text
/// of that line.
pub fn locate(src: &str, offset: usize) -> (String, usize, &str) {
    let offset = offset.min(src.len());
    let at = src[..offset].matches('\n').count();
    let mut file = "<shader>".to_string();
    let mut base = (0, 1);
    for (i, line) in src.lines().enumerate().take(at) {
        if let Some((f, n)) = marker(line) {
            file = f.to_string();
            base = (i + 1, n);
        }
    }
    let text = src.lines().nth(at).unwrap_or("");
    (file, base.1 + at - base.0, text)
}

/// A naga error as text, with every location mapped to the author's file and line
/// ([`locate`]): `file:line: message`, the source line, then the error's notes.
fn report(src: &str, message: &str, spans: &[(std::ops::Range<usize>, String)], notes: &[String]) -> String {
    let mut out = String::new();
    match spans.first() {
        Some((r, _)) => {
            let (file, line, _) = locate(src, r.start);
            out.push_str(&format!("{file}:{line}: {message}"));
        }
        None => out.push_str(message),
    }
    for (r, label) in spans {
        let (file, line, text) = locate(src, r.start);
        out.push_str(&format!("\n  --> {file}:{line}"));
        if !label.is_empty() {
            out.push_str(&format!(": {label}"));
        }
        out.push_str(&format!("\n   | {}", text.trim()));
    }
    for n in notes {
        out.push_str(&format!("\n  = {n}"));
    }
    out
}

fn parse_error(src: &str, e: &naga::front::wgsl::ParseError) -> ShaderError {
    let spans: Vec<_> = (e.labels())
        .filter_map(|(s, l)| Some((s.to_range()?, l.to_string())))
        .collect();
    let notes: Vec<String> = e.notes().map(str::to_string).collect();
    ShaderError(report(src, e.message(), &spans, &notes))
}

fn validation_error(src: &str, e: &naga::WithSpan<naga::valid::ValidationError>) -> ShaderError {
    let spans: Vec<_> = (e.spans())
        .filter_map(|(s, l)| Some((s.to_range()?, l.clone())))
        .collect();
    let mut notes = Vec::new();
    let mut cause: &dyn std::error::Error = e.as_inner();
    while let Some(next) = cause.source() {
        notes.push(next.to_string());
        cause = next;
    }
    ShaderError(report(src, &e.as_inner().to_string(), &spans, &notes))
}

// ── mangling & validation ───────────────────────────────────────────

pub fn parse(src: &str) -> Result<naga::Module, ShaderError> {
    naga::front::wgsl::parse_str(src).map_err(|e| parse_error(src, &e))
}

pub fn validate(src: &str) -> Result<naga::Module, ShaderError> {
    let module = parse(src)?;
    validate_module(&module).map_err(|e| validation_error(src, &e))?;
    Ok(module)
}

/// Validates `module` with every check on (as wgpu will). The error is boxed: it is large.
pub(crate) fn validate_module(
    module: &naga::Module,
) -> Result<naga::valid::ModuleInfo, Box<naga::WithSpan<naga::valid::ValidationError>>> {
    naga::valid::Validator::new(
        naga::valid::ValidationFlags::all(),
        naga::valid::Capabilities::empty(),
    )
    .validate(module)
    .map_err(Box::new)
}

/// Byte ranges of the comments in WGSL `src` (`// …` and nested `/* … */`).
fn comments(src: &str) -> Vec<std::ops::Range<usize>> {
    let b = src.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < b.len() {
        match (b[i], b[i + 1]) {
            (b'/', b'/') => {
                let end = src[i..].find('\n').map_or(b.len(), |n| i + n);
                out.push(i..end);
                i = end;
            }
            (b'/', b'*') => {
                let (start, mut depth) = (i, 0);
                while i + 1 < b.len() {
                    match (b[i], b[i + 1]) {
                        (b'/', b'*') => (depth, i) = (depth + 1, i + 2),
                        (b'*', b'/') => (depth, i) = (depth - 1, i + 2),
                        _ => i += 1,
                    }
                    if depth == 0 {
                        break;
                    }
                }
                out.push(start..i.max(start + 2).min(b.len()));
            }
            _ => i += 1,
        }
    }
    out
}

/// `src` with its comments blanked out (replaced by spaces, newlines kept), for the
/// textual checks of a tool's WGSL.
pub(crate) fn without_comments(src: &str) -> String {
    let mut out = src.to_string().into_bytes();
    for r in comments(src) {
        for c in &mut out[r] {
            if *c != b'\n' {
                *c = b' ';
            }
        }
    }
    String::from_utf8(out).unwrap_or_default()
}

/// Prefixes every identifier `block` declares with `prefix`, so several tools can live in
/// one shader. Member accesses (`.name`), attributes (`@name`) and comments are left alone.
pub fn mangle(block: &str, prefix: &str) -> Result<String, ShaderError> {
    Ok(mangle_names(block, prefix)?.0)
}

/// [`mangle`], also returning the names `block` declares (before the prefix).
pub(crate) fn mangle_names(
    block: &str,
    prefix: &str,
) -> Result<(String, HashSet<String>), ShaderError> {
    let module = parse(&format!("{PRELUDE}\n{block}"))?;
    let names: HashSet<String> = declared_names(&module)
        .difference(prelude_names())
        .cloned()
        .collect();
    static IDENT: OnceLock<Regex> = OnceLock::new();
    let re = IDENT.get_or_init(|| Regex::new(r"[A-Za-z_][A-Za-z0-9_]*").unwrap());
    let skip = comments(block);
    let mut out = String::with_capacity(block.len() + 64);
    let mut last = 0;
    for m in re.find_iter(block) {
        if skip.iter().any(|r| r.contains(&m.start())) {
            continue;
        }
        let prev = block[..m.start()]
            .chars()
            .rev()
            .find(|c| !c.is_whitespace());
        out.push_str(&block[last..m.start()]);
        if names.contains(m.as_str()) && prev != Some('.') && prev != Some('@') {
            out.push_str(prefix);
        }
        out.push_str(m.as_str());
        last = m.end();
    }
    out.push_str(&block[last..]);
    Ok((out, names))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn errors_name_the_file_and_line_of_the_last_marker() {
        let src = format!(
            "fn a() {{}}\n{}\nfn b() {{}}\n\nfn c() -> f32 {{ return nope; }}\n",
            line_marker(10, "grain/shader.wgsl")
        );
        let e = validate(&src).unwrap_err().0;
        assert!(e.starts_with("grain/shader.wgsl:12: "), "{e}");
        assert!(e.contains("return nope;"), "{e}");
        let (file, line, _) = locate("x\ny\n", 2);
        assert_eq!((file.as_str(), line), ("<shader>", 2));
    }

    #[test]
    fn mangling_leaves_comments_alone() {
        let block = "// helper: see helper.wgsl\nfn helper() -> f32 { /* helper */ return 1.0; }";
        let m = mangle(block, "t0_").unwrap();
        assert_eq!(
            m,
            "// helper: see helper.wgsl\nfn t0_helper() -> f32 { /* helper */ return 1.0; }"
        );
    }
}
