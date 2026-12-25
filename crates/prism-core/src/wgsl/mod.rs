use crate::color::WorkingSpace;
use crate::edit::BlobContent;
use crate::geom::Mat3;
use crate::lut::{LogCurve, Lut3d, LutCurve, size_of_lut};
use crate::oklab::{oklab_radians_of_wheel_hue, oklab_tint_of_wheel};
use crate::params::{
    HueZones, HueZonesShape, ParamKind, ParamSpec, ParamUnit, ParamValue, Params, StraightCurve,
    Stroke,
};
use crate::shared::Shared;
use crate::tool::Blob;
use crate::util::ContentHash;
use regex::Regex;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock};

pub mod assemble;
pub(crate) mod block;
pub mod budget;
pub(crate) mod globals;
pub(crate) mod pass_reads;
pub(crate) mod repeatable;

use globals::PARAMS_GROUP;
pub use globals::prelude;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum IncludableBy {
    AnyTool,
    MosaicTools,
}

struct CoreModule {
    path: &'static str,
    wgsl: &'static str,
    includable_by: IncludableBy,
}

const CORE_MODULES: [CoreModule; 5] = [
    CoreModule {
        path: "core/oklab.wgsl",
        wgsl: include_str!("core/oklab.wgsl"),
        includable_by: IncludableBy::AnyTool,
    },
    CoreModule {
        path: "core/srgb.wgsl",
        wgsl: include_str!("core/srgb.wgsl"),
        includable_by: IncludableBy::AnyTool,
    },
    CoreModule {
        path: "core/cct.wgsl",
        wgsl: include_str!("core/cct.wgsl"),
        includable_by: IncludableBy::AnyTool,
    },
    CoreModule {
        path: "core/falloff.wgsl",
        wgsl: include_str!("core/falloff.wgsl"),
        includable_by: IncludableBy::AnyTool,
    },
    CoreModule {
        path: "core/raw_noise.wgsl",
        wgsl: include_str!("core/raw_noise.wgsl"),
        includable_by: IncludableBy::MosaicTools,
    },
];

fn core_module_at(path: &str) -> Option<&'static CoreModule> {
    CORE_MODULES.iter().find(|m| m.path == path)
}

pub fn core_module(path: &str) -> Option<&'static str> {
    core_module_at(path).map(|m| m.wgsl)
}

pub(crate) fn core_module_includable_by(path: &str) -> Option<IncludableBy> {
    core_module_at(path).map(|m| m.includable_by)
}

fn core_names() -> &'static HashSet<String> {
    static N: OnceLock<HashSet<String>> = OnceLock::new();
    N.get_or_init(|| {
        let mut src = String::from(prelude());
        for m in CORE_MODULES {
            src.push_str(m.wgsl);
        }
        names_declared_by_the_app(&src)
    })
}

pub(crate) const GENERATED_PREFIX: &str = "core_internal_";

fn generated_by_the_app(name: &str) -> bool {
    name.starts_with(GENERATED_PREFIX)
}

pub(crate) fn check_tool_names<'a>(
    names: impl IntoIterator<Item = &'a String>,
) -> Result<(), ShaderError> {
    let mut bad: Vec<&str> = (names.into_iter())
        .filter(|n| {
            n.starts_with("core_") && !generated_by_the_app(n) && !core_names().contains(*n)
        })
        .map(String::as_str)
        .collect();
    bad.sort();
    match bad.first() {
        None => Ok(()),
        Some(n) => Err(ShaderError::from(format!(
            "`{n}`: names starting with `core_` are reserved for the app"
        ))),
    }
}

pub const WORKING: wgpu::TextureFormat = wgpu::TextureFormat::Rgba32Float;

const UNIFORM_STRUCT_MEMBER_ALIGN: usize = 16;

#[derive(Clone, Debug)]
pub(crate) enum WTy {
    F32,
    U32,
    I32,
    Vec2,
    Vec2i,
    Vec2u,
    Vec3,
    Vec4,
    Vec4u,
    Mat3,
    Array(Box<WTy>, usize),
    Struct(String, Vec<(String, WTy)>),
}

impl WTy {
    pub(crate) fn align(&self) -> usize {
        match self {
            WTy::F32 | WTy::U32 | WTy::I32 => 4,
            WTy::Vec2 | WTy::Vec2i | WTy::Vec2u => 8,
            WTy::Vec3 | WTy::Vec4 | WTy::Vec4u | WTy::Mat3 => 16,
            WTy::Array(item, _) => item.align().max(UNIFORM_STRUCT_MEMBER_ALIGN),
            WTy::Struct(_, f) => f
                .iter()
                .map(|(_, t)| t.align())
                .max()
                .unwrap_or(4)
                .max(UNIFORM_STRUCT_MEMBER_ALIGN),
        }
    }
    pub(crate) fn size(&self) -> usize {
        match self {
            WTy::F32 | WTy::U32 | WTy::I32 => 4,
            WTy::Vec2 | WTy::Vec2i | WTy::Vec2u => 8,
            WTy::Vec3 => 12,
            WTy::Vec4 | WTy::Vec4u => 16,
            WTy::Mat3 => 48,
            WTy::Array(_, n) => n * self.array_stride(),
            WTy::Struct(_, f) => round_up(struct_end(f), self.align()),
        }
    }
    pub(crate) fn top_level_size(&self) -> usize {
        match self {
            WTy::Struct(_, f) => {
                let natural_align = f.iter().map(|(_, t)| t.align()).max().unwrap_or(4);
                round_up(struct_end(f), natural_align)
            }
            _ => self.size(),
        }
    }

    pub(crate) fn array_stride(&self) -> usize {
        match self {
            WTy::Array(item, _) => round_up(item.size(), self.align()),
            _ => self.size(),
        }
    }

    pub(crate) fn name(&self) -> String {
        match self {
            WTy::F32 => "f32".into(),
            WTy::U32 => "u32".into(),
            WTy::I32 => "i32".into(),
            WTy::Vec2 => "vec2f".into(),
            WTy::Vec2i => "vec2i".into(),
            WTy::Vec2u => "vec2u".into(),
            WTy::Vec3 => "vec3f".into(),
            WTy::Vec4 => "vec4f".into(),
            WTy::Vec4u => "vec4u".into(),
            WTy::Mat3 => "mat3x3f".into(),
            WTy::Array(item, n) => format!("array<{}, {n}>", item.name()),
            WTy::Struct(n, _) => n.clone(),
        }
    }
}

pub(crate) fn round_up(v: usize, a: usize) -> usize {
    v.div_ceil(a) * a
}

fn struct_end(fields: &[(String, WTy)]) -> usize {
    fields
        .iter()
        .fold(0, |off, (_, t)| round_up(off, t.align()) + t.size())
}

block::gpu_block! {
    pub(crate) struct CoreDataRef as "CoreDataRef" {
        offset: u32,
        count: u32,
        stride: u32,
    }
}

block::gpu_block! {
    struct CoreCurve as "CoreCurve" {
        row: u32,
        periodic: u32,
        straight: u32,
        offset: f32,
        slope: f32,
    }
}

block::gpu_block! {
    struct CoreWheel as "CoreWheel" {
        hue: f32,
        sat: f32,
        lum: f32,
        tint: [f32; 2],
    }
}

block::gpu_block! {
    struct CoreHueZones as "CoreHueZones" {
        count: u32,
        centers: [f32; 2],
        half_widths: [f32; 2],
    }
}

impl CoreHueZones {
    fn in_oklab(zones: HueZones) -> Self {
        let mut centers = [0.0; HueZonesShape::MOST_ZONES];
        let mut half_widths = [0.0; HueZonesShape::MOST_ZONES];
        let mut count = 0;
        for (i, zone) in zones.zones().enumerate() {
            let half_width = zone.width_degrees * 0.5;
            let from = oklab_radians_of_wheel_hue(zone.center_degrees - half_width);
            let to = oklab_radians_of_wheel_hue(zone.center_degrees + half_width);
            half_widths[i] = (to - from).rem_euclid(std::f32::consts::TAU) * 0.5;
            centers[i] = (from + half_widths[i]).rem_euclid(std::f32::consts::TAU);
            count += 1;
        }
        Self {
            count,
            centers,
            half_widths,
        }
    }
}

block::gpu_block! {
    struct CoreRange as "CoreRange" {
        lo: f32,
        hi: f32,
        feather: f32,
    }
}

block::gpu_block! {
    struct CoreGradient as "CoreGradient" {
        row: u32,
    }
}

block::gpu_block! {
    struct CoreLutCurve as "CoreLutCurve" {
        shape: u32,
        toe_below_light: f32,
        toe_below_code: f32,
        gamma: f32,
        light_gain: f32,
        light_lift: f32,
        per_stop: f32,
        code_lift: f32,
        toe_slope: f32,
        toe_lift: f32,
    }
}

block::gpu_block! {
    struct CoreLut3d as "CoreLut3d" {
        present: u32,
        size: u32,
        first_slice: u32,
        input: CoreLutCurve,
        output: CoreLutCurve,
        working_to_input: Mat3,
        output_to_working: Mat3,
        domain_min: [f32; 3],
        domain_max: [f32; 3],
        light_of_domain_min: [f32; 3],
        light_of_domain_max: [f32; 3],
    }
}

#[derive(Clone, Copy)]
enum LutCurveShape {
    Linear,
    Gamma,
    Srgb,
    Log,
    LogWithCubeRootToe,
}

impl block::WgslEnum for LutCurveShape {
    const ALL: &'static [Self] = &[
        Self::Linear,
        Self::Gamma,
        Self::Srgb,
        Self::Log,
        Self::LogWithCubeRootToe,
    ];

    fn wgsl_name(self) -> &'static str {
        match self {
            Self::Linear => "core_internal_lut_linear",
            Self::Gamma => "core_internal_lut_gamma",
            Self::Srgb => "core_internal_lut_srgb",
            Self::Log => "core_internal_lut_log",
            Self::LogWithCubeRootToe => "core_internal_lut_log_with_cube_root_toe",
        }
    }

    fn code(self) -> u32 {
        self as u32
    }
}

impl CoreLutCurve {
    const LINEAR: Self = Self {
        shape: LutCurveShape::Linear as u32,
        toe_below_light: 0.0,
        toe_below_code: 0.0,
        gamma: 1.0,
        light_gain: 1.0,
        light_lift: 0.0,
        per_stop: 1.0,
        code_lift: 0.0,
        toe_slope: 1.0,
        toe_lift: 0.0,
    };

    fn of(curve: LutCurve) -> Self {
        let logarithmic = |shape: LutCurveShape, log: LogCurve| Self {
            shape: shape as u32,
            toe_below_light: log.toe_below as f32,
            toe_below_code: curve.encode(log.toe_below) as f32,
            gamma: 1.0,
            light_gain: log.light_gain as f32,
            light_lift: log.light_lift as f32,
            per_stop: log.per_stop as f32,
            code_lift: log.code_lift as f32,
            toe_slope: log.toe_slope as f32,
            toe_lift: log.toe_lift as f32,
        };
        match curve {
            LutCurve::Linear => Self::LINEAR,
            LutCurve::Srgb => Self {
                shape: LutCurveShape::Srgb as u32,
                ..Self::LINEAR
            },
            LutCurve::Gamma(gamma) => Self {
                shape: LutCurveShape::Gamma as u32,
                gamma: gamma as f32,
                ..Self::LINEAR
            },
            LutCurve::Log(log) => logarithmic(LutCurveShape::Log, log),
            LutCurve::LogWithCubeRootToe { log } => {
                logarithmic(LutCurveShape::LogWithCubeRootToe, log)
            }
        }
    }
}

impl CoreLut3d {
    const ABSENT: Self = Self {
        present: 0,
        size: 0,
        first_slice: 0,
        input: CoreLutCurve::LINEAR,
        output: CoreLutCurve::LINEAR,
        working_to_input: Mat3::IDENTITY,
        output_to_working: Mat3::IDENTITY,
        domain_min: [0.0; 3],
        domain_max: [1.0; 3],
        light_of_domain_min: [0.0; 3],
        light_of_domain_max: [1.0; 3],
    };

    fn of(lut: &Lut3d, size: usize, first_slice: u32, working: &WorkingSpace) -> Self {
        let matrices = lut.matrices(working);
        let [light_of_domain_min, light_of_domain_max] = lut.light_of_the_domain();
        Self {
            present: 1,
            size: size as u32,
            first_slice,
            input: CoreLutCurve::of(lut.input.curve()),
            output: CoreLutCurve::of(lut.output.curve()),
            working_to_input: matrices.working_to_input,
            output_to_working: matrices.output_to_working,
            domain_min: lut.domain.min,
            domain_max: lut.domain.max,
            light_of_domain_min,
            light_of_domain_max,
        }
    }
}

impl CoreDataRef {
    pub(crate) fn read_at(uniform: &[u8], at: usize) -> Self {
        let offsets = <Self as block::GpuBlock>::offsets();
        let word = |field: usize| {
            let from = at + offsets[field];
            u32::from_le_bytes(std::array::from_fn(|b| uniform[from + b]))
        };
        Self {
            offset: word(0),
            count: word(1),
            stride: word(2),
        }
    }
}

pub(crate) fn put_block<B: block::GpuBlock>(buf: &mut Vec<u8>, at: usize, block: &B) {
    put(buf, at, &block.bytes()[..B::size()]);
}

fn core_block<B: block::GpuBlock>() -> WTy {
    B::ty()
}

pub(crate) fn core_param_structs() -> [WTy; 8] {
    [
        core_block::<CoreRange>(),
        core_block::<CoreWheel>(),
        core_block::<CoreHueZones>(),
        core_block::<CoreCurve>(),
        core_block::<CoreGradient>(),
        core_block::<CoreLutCurve>(),
        core_block::<CoreLut3d>(),
        core_block::<CoreDataRef>(),
    ]
}

fn kind_ty(kind: &ParamKind, struct_name: &str) -> WTy {
    use ParamKind as K;
    match kind {
        K::Float { .. } => WTy::F32,
        K::Int { .. } => WTy::I32,
        K::Bool { .. } | K::Enum { .. } | K::Blob | K::Text { .. } => WTy::U32,
        K::Range { .. } => core_block::<CoreRange>(),
        K::Wheel { .. } => core_block::<CoreWheel>(),
        K::HueZones { .. } => core_block::<CoreHueZones>(),
        K::Color { .. } => WTy::Vec3,
        K::Curve { .. } => core_block::<CoreCurve>(),
        K::Gradient { .. } => core_block::<CoreGradient>(),
        K::Matrix3 { .. } => WTy::Mat3,
        K::Point { .. } => WTy::Vec2,
        K::Rect { .. } => WTy::Vec4,
        K::Strokes | K::List { .. } => core_block::<CoreDataRef>(),
        K::Lut3d => core_block::<CoreLut3d>(),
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

fn core_param_fields() -> Vec<(String, WTy)> {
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
    fields.extend(core_param_fields());
    WTy::Struct("Params".into(), fields)
}

fn struct_decls(t: &WTy, out: &mut Vec<String>) {
    if let WTy::Struct(name, fields) = t {
        for (_, ft) in fields {
            struct_decls(ft, out);
        }
        if !name.starts_with("Core") {
            let decl = struct_decl(t);
            if !out.contains(&decl) {
                out.push(decl);
            }
        }
    }
}

pub(crate) fn struct_decl(t: &WTy) -> String {
    let WTy::Struct(name, fields) = t else {
        panic!("only a struct type has a declaration, not `{}`", t.name());
    };
    let members: Vec<String> = fields
        .iter()
        .map(|(n, t)| match t {
            WTy::Struct(..) => {
                format!("    @align(16) @size({}) {n}: {},", t.size(), t.name())
            }
            _ => format!("    {n}: {},", t.name()),
        })
        .collect();
    format!("struct {name} {{\n{}\n}}", members.join("\n"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobTexels {
    Absent,
    Values,
    Codes,
}

impl BlobTexels {
    pub(crate) const CODE_COUNT: usize = 1 << u8::BITS;

    pub(crate) fn of(data: &crate::tool::BlobData) -> BlobTexels {
        match data {
            crate::tool::BlobData::F32(_) => BlobTexels::Values,
            crate::tool::BlobData::U8(_) => BlobTexels::Codes,
        }
    }

    pub(crate) fn value_of_each_code() -> Vec<f32> {
        (0..Self::CODE_COUNT)
            .map(|code| code as f32 / u8::MAX as f32)
            .collect()
    }
}

impl block::WgslEnum for BlobTexels {
    const ALL: &'static [Self] = &[BlobTexels::Absent, BlobTexels::Values, BlobTexels::Codes];

    fn wgsl_name(self) -> &'static str {
        match self {
            BlobTexels::Absent => "core_internal_blob_absent",
            BlobTexels::Values => "core_internal_blob_values",
            BlobTexels::Codes => "core_internal_blob_codes",
        }
    }

    fn code(self) -> u32 {
        const _: () = assert!(
            BlobTexels::Absent as u32 == 0,
            "a shader tests an absent blob as `== 0u`"
        );
        self as u32
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ToolTexture {
    Blob(String),
    ValueOfEachCode,
}

pub(crate) fn tool_textures(specs: &[ParamSpec]) -> Vec<ToolTexture> {
    let mut textures: Vec<ToolTexture> = (specs.iter())
        .filter(|s| matches!(s.kind, ParamKind::Blob))
        .map(|s| ToolTexture::Blob(s.key.clone()))
        .collect();
    if !textures.is_empty() {
        textures.push(ToolTexture::ValueOfEachCode);
    }
    textures
}

const VALUE_OF_EACH_CODE: &str = "core_internal_value_of_each_code";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlobAccessor {
    Load,
    Sample,
    Size,
}

impl BlobAccessor {
    pub(crate) const ALL: [BlobAccessor; 3] =
        [BlobAccessor::Load, BlobAccessor::Sample, BlobAccessor::Size];

    pub(crate) fn name(self, key: &str) -> String {
        let accessor = match self {
            BlobAccessor::Load => "load",
            BlobAccessor::Sample => "sample",
            BlobAccessor::Size => "size",
        };
        format!("blob_{key}_{accessor}")
    }
}

pub(crate) fn blob_texture_named_in_a_tool(key: &str) -> String {
    format!("blob_{key}")
}

fn blob_accessors(key: &str, uniform: &str) -> String {
    let [load, sample, size] = BlobAccessor::ALL.map(|a| a.name(key));
    format!(
        "fn {size}() -> vec2u {{ return textureDimensions(core_internal_blob_{key}); }}\n\
         fn {load}(px: vec2i) -> vec4f {{\n\
         \x20   return core_internal_blob_texel(core_internal_blob_{key}, {VALUE_OF_EACH_CODE}, px, {uniform}.{key});\n\
         }}\n\
         fn {sample}(pos: vec2f, frame: vec2f) -> vec4f {{\n\
         \x20   let p = pos / frame * vec2f({size}()) - 0.5;\n\
         \x20   let i = vec2i(floor(p));\n\
         \x20   let f = p - floor(p);\n\
         \x20   let a = mix({load}(i), {load}(i + vec2i(1, 0)), f.x);\n\
         \x20   let b = mix({load}(i + vec2i(0, 1)), {load}(i + vec2i(1, 1)), f.x);\n\
         \x20   return mix(a, b, f.y);\n\
         }}\n"
    )
}

fn item_of_each_list(name: &str, kind: &ParamKind, out: &mut Vec<(String, WTy)>) {
    match kind {
        ParamKind::List { item, .. } => {
            let reader = format!("{name}_item");
            let ty = kind_ty(item, &format!("Params_{reader}"));
            out.push((reader, ty));
        }
        ParamKind::Struct { fields } => {
            for field in fields {
                item_of_each_list(&format!("{name}_{}", field.key), &field.kind, out);
            }
        }
        _ => {}
    }
}

fn read_from_the_data_buffer(ty: &WTy, next: &mut usize) -> String {
    let parts: Vec<String> = match ty {
        WTy::Struct(_, fields) => (fields.iter())
            .map(|(_, field)| read_from_the_data_buffer(field, next))
            .collect(),
        WTy::Array(item, n) => (0..*n)
            .map(|_| read_from_the_data_buffer(item, next))
            .collect(),
        WTy::Mat3 => (0..3)
            .map(|_| read_from_the_data_buffer(&WTy::Vec3, next))
            .collect(),
        _ => (0..ty.size() / size_of::<f32>())
            .map(|_| {
                let at = *next;
                *next += 1;
                format!("{GENERATED_PREFIX}data_at(at + {at}u)")
            })
            .collect(),
    };
    format!("{}({})", ty.name(), parts.join(", "))
}

fn list_item_reader(name: &str, item: &WTy) -> String {
    let ty = item.name();
    let read = read_from_the_data_buffer(item, &mut 0);
    format!(
        "fn {name}(list: CoreDataRef, i: u32) -> {ty} {{\n\
         \x20   if (i >= list.count) {{ return {ty}(); }}\n\
         \x20   let at = list.offset + i * list.stride;\n\
         \x20   return {read};\n\
         }}\n"
    )
}

pub fn tool_decls(specs: &[ParamSpec], binding: u32, uniform: &str) -> (String, u32) {
    let ty = params_ty(specs);
    let mut decls = Vec::new();
    struct_decls(&ty, &mut decls);
    let mut items = Vec::new();
    for spec in specs {
        item_of_each_list(&spec.key, &spec.kind, &mut items);
    }
    for (_, item) in &items {
        struct_decls(item, &mut decls);
    }
    let mut src = decls.join("\n");
    src.push_str(&format!(
        "\n@group({PARAMS_GROUP}) @binding({binding}) var<uniform> {uniform}: Params;\n"
    ));
    let textures = tool_textures(specs);
    for (n, t) in (binding + 1..).zip(&textures) {
        let name = match t {
            ToolTexture::Blob(key) => format!("core_internal_blob_{key}"),
            ToolTexture::ValueOfEachCode => VALUE_OF_EACH_CODE.to_string(),
        };
        src.push_str(&format!(
            "@group({PARAMS_GROUP}) @binding({n}) var {name}: texture_2d<f32>;\n"
        ));
    }
    for t in &textures {
        if let ToolTexture::Blob(key) = t {
            src.push_str(&blob_accessors(key, uniform));
        }
    }
    for (reader, item) in &items {
        src.push_str(&list_item_reader(reader, item));
    }
    (src, 1 + textures.len() as u32)
}

pub(crate) type AtlasRowFn = Arc<dyn Fn(f32) -> [f32; 4] + Send + Sync>;

struct Lazy<F> {
    content: u64,
    build: F,
}

fn content_of<F>(items: &[Lazy<F>]) -> Option<u64> {
    let contents: Vec<u64> = items.iter().map(|i| i.content).collect();
    (!contents.is_empty()).then(|| contents.content_hash())
}

#[cfg(test)]
thread_local! {
    static STROKES_LAID: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

#[cfg(test)]
pub(crate) fn strokes_laid_by_this_thread() -> usize {
    STROKES_LAID.with(|n| n.get())
}

pub(crate) struct PlacedLut {
    content: u64,
    pub(crate) samples: Arc<Blob>,
    pub(crate) size: usize,
    pub(crate) first_slice: usize,
}

#[derive(Default)]
pub struct Resources {
    atlas_rows: Vec<Lazy<AtlasRowFn>>,
    luts: Vec<PlacedLut>,
    pub(crate) data: Vec<f32>,
    data_content: std::sync::OnceLock<Option<u64>>,
    dabs_by_stroke: HashMap<u64, std::ops::Range<usize>>,
    dabs_to_reuse: Option<Arc<Resources>>,
}

pub const ATLAS_WIDTH: usize = 4096;

impl Resources {
    pub(crate) fn reusing_dabs_of(earlier: Option<Arc<Resources>>) -> Self {
        Self {
            dabs_to_reuse: earlier,
            ..Self::default()
        }
    }

    pub(crate) fn finished(mut self) -> Arc<Self> {
        self.dabs_to_reuse = None;
        Arc::new(self)
    }

    fn push_dabs_of(&mut self, stroke: &Shared<Stroke>) {
        let content = stroke.memoized_content_hash();
        let from = self.data.len();
        let earlier = self.dabs_to_reuse.as_deref();
        match earlier.and_then(|r| Some(&r.data[r.dabs_by_stroke.get(&content)?.clone()])) {
            Some(dabs) => self.data.extend_from_slice(dabs),
            None => {
                self.data.extend(stroke_dabs([&**stroke]));
                #[cfg(test)]
                STROKES_LAID.with(|n| n.set(n.get() + 1));
            }
        }
        self.dabs_by_stroke.insert(content, from..self.data.len());
    }

    pub(crate) fn push_row(
        &mut self,
        content: impl ContentHash,
        f: impl Fn(f32) -> [f32; 4] + Send + Sync + 'static,
    ) -> u32 {
        self.atlas_rows.push(Lazy {
            content: content.content_hash(),
            build: Arc::new(f),
        });
        (self.atlas_rows.len() - 1) as u32
    }

    fn push_lut(&mut self, content: &BlobContent, samples: Arc<Blob>, size: usize) -> u32 {
        let first_slice = self.luts.last().map_or(0, |l| l.first_slice + l.size);
        self.luts.push(PlacedLut {
            content: content.content_hash(),
            samples,
            size,
            first_slice,
        });
        first_slice as u32
    }

    pub(crate) fn atlas_content(&self) -> Option<u64> {
        content_of(&self.atlas_rows)
    }

    pub(crate) fn atlas_rows(&self) -> usize {
        self.atlas_rows.len()
    }

    pub(crate) fn atlas_texels(&self) -> Vec<[f32; 4]> {
        let last = (ATLAS_WIDTH - 1) as f32;
        (self.atlas_rows.iter())
            .flat_map(|row| (0..ATLAS_WIDTH).map(move |i| (row.build)(i as f32 / last)))
            .collect()
    }

    pub(crate) fn lut_content(&self) -> Option<u64> {
        let contents: Vec<u64> = self.luts.iter().map(|l| l.content).collect();
        (!contents.is_empty()).then(|| contents.content_hash())
    }

    pub(crate) fn luts(&self) -> &[PlacedLut] {
        &self.luts
    }

    pub(crate) fn content(&self) -> u64 {
        (
            self.atlas_content(),
            self.lut_content(),
            self.data_content(),
        )
            .content_hash()
    }

    pub(crate) fn data_content(&self) -> Option<u64> {
        *self.data_content.get_or_init(|| {
            (!self.data.is_empty())
                .then(|| crate::util::content_hash_of_bytes(bytemuck::cast_slice(&self.data)))
        })
    }
}

pub trait BlobLookup {
    fn lut(&self, r: &crate::params::BlobRef) -> Option<(BlobContent, Arc<Blob>)>;
    fn texels(&self, r: &crate::params::BlobRef) -> BlobTexels;
}

pub struct SerializeCtx<'a> {
    pub scale: f32,
    pub working: &'a WorkingSpace,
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

fn field_of<'v>(values: &'v BTreeMap<String, ParamValue>, field: &ParamSpec) -> &'v ParamValue {
    (values.get(&field.key)).expect("a struct its kind accepts holds every field")
}

fn flatten_value(kind: &ParamKind, v: &ParamValue, out: &mut Vec<f32>) {
    use ParamValue as V;
    match (kind, v) {
        (_, V::Float(x)) => out.push(*x),
        (_, V::Int(x)) => out.push(*x as f32),
        (_, V::Bool(b)) => out.push(*b as u32 as f32),
        (ParamKind::Enum { options, .. }, V::Enum(key)) => {
            out.push(uniform_index(options, key) as f32)
        }
        (_, V::Range(r)) => out.extend([r.lo, r.hi, r.feather]),
        (_, V::Wheel(w)) => {
            let [a, b] = oklab_tint_of_wheel(w.hue, w.sat);
            out.extend([w.hue, w.sat, w.lum, a, b]);
        }
        (_, V::Color(c)) => out.extend(c),
        (_, V::Point(p)) => out.extend([p.x, p.y]),
        (_, V::Rect(r)) => out.extend([r.min.x, r.min.y, r.max.x, r.max.y]),
        (_, V::Matrix3(m)) => {
            out.extend((0..3).flat_map(|column| m.0.map(|row| row[column] as f32)));
        }
        (ParamKind::Struct { fields }, V::Struct(m)) => {
            for f in fields {
                flatten_value(&f.kind, field_of(m, f), out);
            }
        }
        _ => {}
    }
}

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

pub const DAB_LEN: usize = 8;
pub(crate) const DAB_CHUNK: usize = 64;
const DAB_SPACING_PER_RADIUS: f32 = 0.25;
const DAB_SEED_AND_ANTIALIASING_PX: f32 = 3.0;

pub(crate) fn dab_reach_px(radius_px: f32) -> f32 {
    radius_px * (1.0 + DAB_SPACING_PER_RADIUS) + DAB_SEED_AND_ANTIALIASING_PX
}

pub fn stroke_dabs<'a>(strokes: impl IntoIterator<Item = &'a Stroke>) -> Vec<f32> {
    let mut out = Vec::new();
    for s in strokes {
        let spacing = (s.radius * DAB_SPACING_PER_RADIUS).max(1e-5);
        let mut previous_dab: Option<crate::geom::Pt> = None;
        let mut emit = |p: crate::geom::Pt, pressure: f32| {
            let grown_from = previous_dab.replace(p).unwrap_or(p);
            let dab: [f32; DAB_LEN] = [
                p.x,
                p.y,
                s.radius,
                s.hardness,
                s.flow * pressure,
                if s.erase { 1.0 } else { 0.0 },
                grown_from.x,
                grown_from.y,
            ];
            out.extend(dab);
        };
        let Some(first) = s.points.first() else {
            continue;
        };
        emit(first.at, first.pressure);
        let mut carried_len = 0.0f32;
        for w in s.points.windows(2) {
            let d = w[0].at.dist(w[1].at);
            if d <= 0.0 {
                continue;
            }
            let n = ((carried_len + d) / spacing).floor() as usize;
            for k in 1..=n {
                let t = ((k as f32 * spacing - carried_len) / d).clamp(0.0, 1.0);
                let p = crate::geom::Pt::new(
                    w[0].at.x + (w[1].at.x - w[0].at.x) * t,
                    w[0].at.y + (w[1].at.y - w[0].at.y) * t,
                );
                emit(p, w[0].pressure + (w[1].pressure - w[0].pressure) * t);
            }
            carried_len = (carried_len + d - n as f32 * spacing).max(0.0);
        }
    }
    out
}

fn uniform_index(options: &[crate::params::EnumOption], key: &crate::params::OptionKey) -> u32 {
    crate::params::option_index(options, key).expect(
        "only a value its kind accepts reaches a uniform, and that names one of the options",
    ) as u32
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
            let x = if *unit == ParamUnit::SourcePixels {
                x * cx.scale
            } else {
                *x
            };
            put_f32s(buf, off, &[x]);
        }
        (_, V::Float(x)) => put_f32s(buf, off, &[*x]),
        (_, V::Int(x)) => put(buf, off, &x.to_le_bytes()),
        (_, V::Bool(b)) => put_u32s(buf, off, &[*b as u32]),
        (K::Enum { options, .. }, V::Enum(key)) => {
            put_u32s(buf, off, &[uniform_index(options, key)])
        }
        (_, V::Range(r)) => {
            let range = CoreRange {
                lo: r.lo,
                hi: r.hi,
                feather: r.feather,
            };
            put_block(buf, off, &range);
        }
        (_, V::Wheel(w)) => {
            let wheel = CoreWheel {
                hue: w.hue,
                sat: w.sat,
                lum: w.lum,
                tint: oklab_tint_of_wheel(w.hue, w.sat),
            };
            put_block(buf, off, &wheel);
        }
        (_, V::HueZones(zones)) => put_block(buf, off, &CoreHueZones::in_oklab(*zones)),
        (_, V::Color(c)) => put_f32s(buf, off, c),
        (K::Curve { periodic, .. }, V::Curve(c)) => {
            let p = *periodic;
            let curve = c.evaluator(p);
            let uniform = match curve.straight() {
                Some(StraightCurve { offset, slope }) => CoreCurve {
                    row: 0,
                    periodic: p as u32,
                    straight: 1,
                    offset,
                    slope,
                },
                None => CoreCurve {
                    row: cx
                        .res
                        .push_row(("curve", c, p), move |x| [curve.eval(x), 0.0, 0.0, 0.0]),
                    periodic: p as u32,
                    straight: 0,
                    offset: 0.0,
                    slope: 0.0,
                },
            };
            put_block(buf, off, &uniform);
        }
        (K::Gradient { interpolation, .. }, V::Gradient(g)) => {
            let ramp = g.evaluator(*interpolation, cx.working);
            let content = ("gradient", g, interpolation, cx.working);
            let row = cx.res.push_row(content, move |t| {
                let [r, g, b] = ramp.eval(t);
                [r, g, b, 1.0]
            });
            put_block(buf, off, &CoreGradient { row });
        }
        (_, V::Matrix3(m)) => put_f32s(buf, off, &m.to_wgsl()),
        (_, V::Point(p)) => put_f32s(buf, off, &[p.x, p.y]),
        (_, V::Rect(r)) => put_f32s(buf, off, &[r.min.x, r.min.y, r.max.x, r.max.y]),
        (_, V::Strokes(s)) => {
            let from = cx.res.data.len();
            s.iter().for_each(|stroke| cx.res.push_dabs_of(stroke));
            let dabs = CoreDataRef {
                offset: from as u32,
                count: ((cx.res.data.len() - from) / DAB_LEN) as u32,
                stride: DAB_LEN as u32,
            };
            put_block(buf, off, &dabs);
        }
        (K::List { item, .. }, V::List(items)) => {
            let mut stride_probe = Vec::new();
            flatten_value(item, &item.default_value(), &mut stride_probe);
            let offset = cx.res.data.len() as u32;
            for it in items {
                flatten_value(item, it, &mut cx.res.data);
            }
            let list = CoreDataRef {
                offset,
                count: items.len() as u32,
                stride: stride_probe.len() as u32,
            };
            put_block(buf, off, &list);
        }
        (_, V::Lut3d(lut)) => {
            let placed = lut.as_ref().and_then(|lut| {
                let (content, samples) = cx.blobs.lut(&lut.samples)?;
                let size = size_of_lut(&samples)?;
                let first_slice = cx.res.push_lut(&content, samples, size);
                Some(CoreLut3d::of(lut, size, first_slice, cx.working))
            });
            put_block(buf, off, &placed.unwrap_or(CoreLut3d::ABSENT));
        }
        (_, V::Blob(r)) => {
            let texels = r
                .as_ref()
                .map_or(BlobTexels::Absent, |r| cx.blobs.texels(r));
            put_u32s(buf, off, &[block::WgslEnum::code(texels)])
        }
        (_, V::Text(t)) => put_u32s(buf, off, &[!t.is_empty() as u32]),
        (K::Struct { fields }, V::Struct(m)) => {
            let ty = kind_ty(kind, "S");
            let WTy::Struct(_, tys) = ty else {
                unreachable!()
            };
            let mut o = 0;
            for (f, (_, t)) in fields.iter().zip(tys.iter()) {
                o = round_up(o, t.align());
                write_value(&f.kind, field_of(m, f), off + o, buf, cx);
                o += t.size();
            }
        }
        _ => {}
    }
}

pub(crate) fn param_bytes(specs: &[ParamSpec], key: &str) -> Option<std::ops::Range<usize>> {
    let WTy::Struct(_, fields) = params_ty(specs) else {
        unreachable!()
    };
    let i = specs.iter().position(|s| s.key == key)?;
    let ty = &fields[i].1;
    let start = round_up(struct_end(&fields[..i]), ty.align());
    Some(start..start + ty.size())
}

pub(crate) fn param_offset(specs: &[ParamSpec], key: &str) -> Option<usize> {
    param_bytes(specs, key).map(|bytes| bytes.start)
}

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
                .at(&crate::params::ParamPath::key(&spec.key))
                .expect("a tool instance holds a value for every param its tool declares");
            write_value(&spec.kind, v, off, &mut buf, cx);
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

fn declared_names(m: &naga::Module, words: &[Word]) -> HashSet<String> {
    let names_naga_drops_from_some = module_constants_and_aliases(words);
    let mut s: HashSet<String> = (names_naga_drops_from_some.into_iter())
        .map(str::to_string)
        .collect();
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
    N.get_or_init(|| names_declared_by_the_app(prelude()))
}

fn names_declared_by_the_app(wgsl: &str) -> HashSet<String> {
    let module = naga::front::wgsl::parse_str(wgsl).expect("the app's own shaders parse");
    declared_names(&module, &words(&without_comments(wgsl)))
}

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
pub struct ShaderError {
    pub message: String,
    pub unresolved_name: Option<String>,
}

impl From<String> for ShaderError {
    fn from(message: String) -> Self {
        Self {
            message,
            unresolved_name: None,
        }
    }
}

pub(crate) struct ToolFunctions<'m> {
    module: &'m naga::Module,
    written_by_tool: fn(&str) -> bool,
}

const CORE_PREFIX: &str = "core_";

const FRAME_PLACEMENT_FUNCTIONS: [&str; 7] = [
    "core_px_to_pos",
    "core_pos_to_px",
    "core_frame_size",
    "core_origin",
    "core_probe",
    "core_probe_len",
    "core_probe_data",
];

const CONTENT_SHARED_BY_ALL_TOOLS: [&str; 3] = ["core_atlas", "core_luts", "core_data"];

type IsStoredForItsReader = fn(&ParamKind) -> bool;

const READERS_OF_STORED_PARAMS: [(&str, IsStoredForItsReader); 4] = [
    ("core_curve", |kind| matches!(kind, ParamKind::Curve { .. })),
    ("core_gradient", |kind| {
        matches!(kind, ParamKind::Gradient { .. })
    }),
    ("core_lut3d", |kind| matches!(kind, ParamKind::Lut3d)),
    ("core_dab", |kind| matches!(kind, ParamKind::Strokes)),
];

fn is_or_contains(kind: &ParamKind, wanted: IsStoredForItsReader) -> bool {
    match kind {
        ParamKind::Struct { fields } => (fields.iter()).any(|f| is_or_contains(&f.kind, wanted)),
        kind => wanted(kind),
    }
}

const PIXEL_CTX: &str = "PixelCtx";
const FRAME_PLACEMENT_CTX_FIELDS: [&str; 2] = ["pos", "frame"];

impl<'m> ToolFunctions<'m> {
    pub(crate) fn of_unit(module: &'m naga::Module) -> Self {
        Self {
            module,
            written_by_tool: |name| !name.starts_with(CORE_PREFIX),
        }
    }

    fn functions(&self) -> impl Iterator<Item = &'m naga::Function> + '_ {
        let functions = self.module.functions.iter().map(|(_, f)| f);
        let entry_points = self.module.entry_points.iter().map(|e| &e.function);
        functions
            .chain(entry_points)
            .filter(|f| f.name.as_deref().is_some_and(self.written_by_tool))
    }

    pub(crate) fn read_frame_placement(&self) -> Result<bool, naga::proc::ResolveError> {
        if FRAME_PLACEMENT_FUNCTIONS.iter().any(|f| self.call(f)) {
            return Ok(true);
        }
        for f in self.functions() {
            let types = self.expression_types(f)?;
            let reads = f.expressions.iter().any(|(_, e)| match e {
                naga::Expression::AccessIndex { base, index } => self
                    .pixel_ctx_field(&types[*base], *index)
                    .is_some_and(|field| FRAME_PLACEMENT_CTX_FIELDS.contains(&field)),
                _ => false,
            });
            if reads {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn expression_types(
        &self,
        f: &naga::Function,
    ) -> Result<naga::front::Typifier, naga::proc::ResolveError> {
        let ctx =
            naga::proc::ResolveContext::with_locals(self.module, &f.local_variables, &f.arguments);
        let mut types = naga::front::Typifier::new();
        for (h, _) in f.expressions.iter() {
            types.grow(h, &f.expressions, &ctx)?;
        }
        Ok(types)
    }

    fn pixel_ctx_field(&self, ty: &naga::proc::TypeResolution, index: u32) -> Option<&'m str> {
        let types = &self.module.types;
        let handle = match ty {
            naga::proc::TypeResolution::Handle(h) => match types[*h].inner {
                naga::TypeInner::Pointer { base, .. } => base,
                _ => *h,
            },
            naga::proc::TypeResolution::Value(naga::TypeInner::Pointer { base, .. }) => *base,
            naga::proc::TypeResolution::Value(_) => return None,
        };
        let ty = &types[handle];
        match (&ty.inner, ty.name.as_deref()) {
            (naga::TypeInner::Struct { members, .. }, Some(PIXEL_CTX)) => {
                members.get(index as usize)?.name.as_deref()
            }
            _ => None,
        }
    }

    pub(crate) fn may_read_what_other_tools_share(&self, params: &[ParamSpec]) -> bool {
        let stores_none = |wanted| !(params.iter()).any(|p| is_or_contains(&p.kind, wanted));
        (CONTENT_SHARED_BY_ALL_TOOLS.iter()).any(|global| self.read_global(global))
            || (READERS_OF_STORED_PARAMS.iter())
                .any(|(reader, stored_for_it)| stores_none(*stored_for_it) && self.call(reader))
    }

    pub(crate) fn read_global(&self, global: &str) -> bool {
        let named = |h: naga::Handle<naga::GlobalVariable>| {
            self.module.global_variables[h].name.as_deref() == Some(global)
        };
        self.functions().any(|f| {
            f.expressions
                .iter()
                .any(|(_, e)| matches!(e, naga::Expression::GlobalVariable(h) if named(*h)))
        })
    }

    pub(crate) fn call(&self, callee: &str) -> bool {
        let named = |h: naga::Handle<naga::Function>| {
            self.module.functions[h].name.as_deref() == Some(callee)
        };
        self.functions().any(|f| {
            f.expressions
                .iter()
                .any(|(_, e)| matches!(e, naga::Expression::CallResult(h) if named(*h)))
        })
    }
}

pub fn line_marker(line: usize, file: &str) -> String {
    format!("{MARKER}{line} \"{file}\"")
}

const MARKER: &str = "// #line ";

pub(crate) fn marker(line: &str) -> Option<(&str, usize)> {
    let (n, f) = line.strip_prefix(MARKER)?.split_once(' ')?;
    Some((f.trim_matches('"'), n.parse().ok()?))
}

fn locate(src: &str, offset: usize) -> (String, usize, &str) {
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

fn report(
    src: &str,
    message: &str,
    spans: &[(std::ops::Range<usize>, String)],
    notes: &[String],
) -> String {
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

const NAGA_UNRESOLVED_NAME: &str = "no definition in scope for identifier";

fn parse_error(src: &str, e: &naga::front::wgsl::ParseError) -> ShaderError {
    let spans: Vec<_> = (e.labels())
        .filter_map(|(s, l)| Some((s.to_range()?, l.to_string())))
        .collect();
    let notes: Vec<String> = e.notes().map(str::to_string).collect();
    let unresolved_name = (e.message().starts_with(NAGA_UNRESOLVED_NAME))
        .then(|| {
            spans
                .first()
                .and_then(|(at, _)| src.get(at.clone()))
                .map(str::to_string)
        })
        .flatten();
    ShaderError {
        message: report(src, e.message(), &spans, &notes),
        unresolved_name,
    }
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
    ShaderError::from(report(src, &e.as_inner().to_string(), &spans, &notes))
}

pub fn parse(src: &str) -> Result<naga::Module, ShaderError> {
    naga::front::wgsl::parse_str(src).map_err(|e| parse_error(src, &e))
}

pub fn validate(src: &str) -> Result<naga::Module, ShaderError> {
    let module = parse(src)?;
    validate_source(src, &module)?;
    Ok(module)
}

fn validate_source(
    src: &str,
    module: &naga::Module,
) -> Result<naga::valid::ModuleInfo, ShaderError> {
    validate_module(module).map_err(|e| validation_error(src, &e))
}

#[derive(Debug)]
pub(crate) struct ValidatedModule {
    pub(crate) module: std::sync::Arc<naga::Module>,
    pub(crate) info: naga::valid::ModuleInfo,
}

impl ValidatedModule {
    pub(crate) fn of_source(src: &str) -> Result<Self, ShaderError> {
        let module = parse(src)?;
        let info = validate_source(src, &module)?;
        Ok(Self {
            module: std::sync::Arc::new(module),
            info,
        })
    }
}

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

#[cfg(feature = "test-util")]
pub fn mangle(block: &str, prefix: &str) -> Result<String, ShaderError> {
    Ok(mangle_names(block, prefix)?.0)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Scope {
    Module,
    StructMembers,
    Function,
}

struct Word<'s> {
    text: &'s str,
    range: std::ops::Range<usize>,
    scope: Scope,
    char_before: Option<char>,
    char_after: Option<char>,
}

impl Word<'_> {
    fn names_a_struct_member(&self) -> bool {
        self.char_before == Some('.')
            || (self.scope == Scope::StructMembers && self.char_after == Some(':'))
    }

    fn names_an_attribute(&self) -> bool {
        self.char_before == Some('@')
    }
}

fn words(code_without_comments: &str) -> Vec<Word<'_>> {
    static TOKEN: OnceLock<Regex> = OnceLock::new();
    let token = TOKEN.get_or_init(|| {
        Regex::new(
            r"(?<attribute_that_takes_names_of_wgsl>@\s*(?:builtin|interpolate|diagnostic)\s*\([^)]*\))|(?<word>[\p{XID_Start}_]\p{XID_Continue}*)|(?<number>[0-9][0-9A-Za-z_.]*)|[{}]",
        )
        .unwrap()
    });
    let visible = |c: &char| !c.is_whitespace();
    let mut words: Vec<Word> = Vec::new();
    let (mut scope, mut depth) = (Scope::Module, 0usize);
    for found in token.captures_iter(code_without_comments) {
        let whole = found.get(0).expect("a match has a whole");
        if found.name("word").is_some() {
            words.push(Word {
                text: whole.as_str(),
                range: whole.range(),
                scope,
                char_before: (code_without_comments[..whole.start()].chars())
                    .rev()
                    .find(visible),
                char_after: code_without_comments[whole.end()..].chars().find(visible),
            });
        } else if whole.as_str() == "{" {
            if depth == 0 {
                let opens_a_struct = matches!(words.as_slice(), [.., before_its_name, _] if before_its_name.text == "struct");
                scope = match opens_a_struct {
                    true => Scope::StructMembers,
                    false => Scope::Function,
                };
            }
            depth += 1;
        } else if whole.as_str() == "}" {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                scope = Scope::Module;
            }
        }
    }
    words
}

fn module_constants_and_aliases<'s>(words: &[Word<'s>]) -> HashSet<&'s str> {
    (words.windows(2))
        .filter(|pair| {
            matches!(pair[0].text, "const" | "alias")
                && pair[0].scope == Scope::Module
                && !pair[0].names_an_attribute()
        })
        .map(|pair| pair[1].text)
        .collect()
}

pub(crate) fn mangle_names(
    block: &str,
    prefix: &str,
) -> Result<(String, HashSet<String>), ShaderError> {
    let module = parse(&format!("{}\n{block}", prelude()))?;
    let code = without_comments(block);
    let words = words(&code);
    let names: HashSet<String> = declared_names(&module, &words)
        .difference(prelude_names())
        .cloned()
        .collect();
    let mut out = String::with_capacity(block.len() + 64);
    let mut last = 0;
    for word in &words {
        if names.contains(word.text) && !word.names_a_struct_member() && !word.names_an_attribute()
        {
            out.push_str(&block[last..word.range.start]);
            out.push_str(prefix);
            last = word.range.start;
        }
    }
    out.push_str(&block[last..]);
    Ok((out, names))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_data_ref_reads_back_what_was_written_beside_other_fields() {
        const AT: usize = 16;
        let mut uniform = vec![0xAB; AT];
        let written = CoreDataRef {
            offset: 7,
            count: 3,
            stride: 12,
        };
        put_block(&mut uniform, AT, &written);
        uniform.extend([0xCD; 4]);
        let read = CoreDataRef::read_at(&uniform, AT);
        assert_eq!((read.offset, read.count, read.stride), (7, 3, 12));
        assert!(
            uniform[..AT].iter().all(|&b| b == 0xAB),
            "the bytes before the block stay"
        );
        assert_eq!(
            uniform.len(),
            AT + 12 + 4,
            "the block writes only its own twelve bytes"
        );
    }
    use crate::params::ParamKind as K;

    fn spec(key: &str, kind: ParamKind) -> ParamSpec {
        ParamSpec {
            key: key.into(),
            label: key.into(),
            kind,
            hidden: false,
            gesture: true,
        }
    }

    fn float() -> ParamKind {
        K::Float {
            default: 0.0,
            min: 0.0,
            max: 1.0,
            unit: ParamUnit::Plain,
        }
    }

    fn colour() -> ParamKind {
        K::Color {
            default: [0.0; 3],
            picker: false,
        }
    }

    fn point() -> ParamKind {
        K::Point {
            default: crate::geom::Pt::new(0.0, 0.0),
            unit: ParamUnit::Plain,
        }
    }

    fn one_of_every_uniform_kind() -> Vec<ParamSpec> {
        vec![
            spec("amount", float()),
            spec(
                "steps",
                K::Int {
                    default: 0,
                    min: 0,
                    max: 1,
                },
            ),
            spec("on", K::Bool { default: false }),
            spec("tint", colour()),
            spec(
                "band",
                K::Range {
                    default: crate::params::RangeVal {
                        lo: 0.0,
                        hi: 1.0,
                        feather: 0.0,
                    },
                    picker: false,
                    max: crate::params::RANGE_TOP_AT_DIFFUSE_WHITE,
                },
            ),
            spec(
                "wheel",
                K::Wheel {
                    default: Default::default(),
                },
            ),
            spec("after_wheel", float()),
            spec(
                "zones",
                K::HueZones {
                    default: Default::default(),
                },
            ),
            spec("after_zones", float()),
            spec(
                "curve",
                K::Curve {
                    default: Default::default(),
                    periodic: true,
                },
            ),
            spec(
                "ramp",
                K::Gradient {
                    default: Default::default(),
                    interpolation: Default::default(),
                },
            ),
            spec(
                "matrix",
                K::Matrix3 {
                    default: Default::default(),
                },
            ),
            spec("at", point()),
            spec(
                "area",
                K::Rect {
                    default: Default::default(),
                    unit: ParamUnit::LongEdgeFraction,
                },
            ),
            spec("strokes", K::Strokes),
            spec("lut", K::Lut3d),
            spec("image", K::Blob),
            spec(
                "label",
                K::Text {
                    default: String::new(),
                },
            ),
            spec(
                "nested",
                K::Struct {
                    fields: vec![spec("x", float()), spec("c", colour()), spec("p", point())],
                },
            ),
            spec("after_nested", float()),
            spec(
                "points",
                K::List {
                    item: Box::new(point()),
                    default_len: 0,
                    max_len: None,
                },
            ),
        ]
    }

    fn offsets_of(ty: &WTy) -> Vec<usize> {
        let WTy::Struct(_, fields) = ty else {
            panic!("offsets belong to a struct");
        };
        (0..fields.len())
            .map(|i| round_up(struct_end(&fields[..i]), fields[i].1.align()))
            .collect()
    }

    #[test]
    fn generated_tool_params_lay_out_as_naga_reads_them() {
        let specs = one_of_every_uniform_kind();
        let (decls, _) = tool_decls(&specs, 0, "params");
        let src = format!("{}\n{decls}", prelude());
        let ty = params_ty(&specs);
        let (size, offsets) = block::naga_layout(&src, "Params");
        assert_eq!(offsets_of(&ty), offsets, "field offsets of `Params`");
        assert_eq!(ty.top_level_size(), size, "size of `Params`");
        let WTy::Struct(_, fields) = &ty else {
            unreachable!()
        };
        let (_, nested) = fields
            .iter()
            .find(|(n, _)| n == "nested")
            .expect("the nested struct is a field");
        let (nested_size, nested_offsets) = block::naga_layout(&src, &nested.name());
        assert_eq!(
            offsets_of(nested),
            nested_offsets,
            "field offsets of `{}`",
            nested.name()
        );
        assert_eq!(
            nested.top_level_size(),
            nested_size,
            "size of `{}`",
            nested.name()
        );
    }

    #[test]
    fn every_core_param_struct_lays_out_as_naga_reads_it() {
        for ty in core_param_structs() {
            let (size, offsets) = block::naga_layout(prelude(), &ty.name());
            assert_eq!(offsets_of(&ty), offsets, "field offsets of `{}`", ty.name());
            assert_eq!(ty.top_level_size(), size, "size of `{}`", ty.name());
        }
    }

    struct NoBlobs;

    impl BlobLookup for NoBlobs {
        fn lut(&self, _: &crate::params::BlobRef) -> Option<(BlobContent, Arc<Blob>)> {
            None
        }
        fn texels(&self, _: &crate::params::BlobRef) -> BlobTexels {
            BlobTexels::Absent
        }
    }

    fn straight_stroke(to: f32) -> Shared<Stroke> {
        let points = [0.0, to].map(|x| crate::params::StrokePoint {
            at: crate::geom::Pt::new(x, 0.5),
            pressure: 1.0,
        });
        Shared::new(Stroke {
            points: points.to_vec(),
            radius: 0.05,
            hardness: 0.5,
            flow: 1.0,
            erase: false,
        })
    }

    fn painted_with(strokes: &[Shared<Stroke>], earlier: Option<Arc<Resources>>) -> Arc<Resources> {
        let mut res = Resources::reusing_dabs_of(earlier);
        let mut cx = SerializeCtx {
            scale: 1.0,
            working: &WorkingSpace {
                primaries: crate::color::Primaries::REC709,
            },
            res: &mut res,
            blobs: &NoBlobs,
        };
        let mut params = Params::default();
        params.set("strokes", strokes.to_vec());
        let specs = [spec("strokes", K::Strokes)];
        serialize_params(&specs, &params, 1.0, 0, [1.0; 2], &mut cx);
        res.finished()
    }

    #[test]
    fn dabs_reused_from_earlier_resources_equal_the_ones_laid_afresh() {
        let [a, b, c] = [0.3, 0.6, 0.9].map(straight_stroke);
        let earlier = painted_with(&[a.clone(), b.clone()], None);
        let now = [b.clone(), c, a, b];
        let reused = painted_with(&now, Some(earlier));
        assert_eq!(reused.data, painted_with(&now, None).data);
        assert!(reused.dabs_to_reuse.is_none());
    }

    #[test]
    fn only_a_stroke_the_earlier_resources_lack_is_laid_again() {
        const MARK: f32 = 123.0;
        let [kept, new] = [0.3, 0.6].map(straight_stroke);
        let mut earlier = Arc::into_inner(painted_with(std::slice::from_ref(&kept), None)).unwrap();
        earlier.data.fill(MARK);
        let dabs_kept = earlier.data.len();
        let res = painted_with(&[kept, new], Some(Arc::new(earlier)));
        assert!(res.data[..dabs_kept].iter().all(|&v| v == MARK));
        assert!(res.data[dabs_kept..].iter().all(|&v| v != MARK));
    }

    fn baked_row_of_a_ramp(
        interpolation: crate::params::RampInterpolation,
        primaries: crate::color::Primaries,
    ) -> Option<u64> {
        let ramp = K::Gradient {
            default: Default::default(),
            interpolation,
        };
        let mut res = Resources::default();
        let mut cx = SerializeCtx {
            scale: 1.0,
            working: &WorkingSpace { primaries },
            res: &mut res,
            blobs: &NoBlobs,
        };
        let schema = crate::params::ParamSchema::new(vec![spec("ramp", ramp)]);
        serialize_params(&schema, schema.defaults(), 1.0, 0, [1.0; 2], &mut cx);
        res.atlas_content()
    }

    #[test]
    fn the_same_ramp_bakes_another_row_per_working_space_and_interpolation() {
        use crate::color::Primaries;
        use crate::params::RampInterpolation::{Linear, Perceptual};
        let rows = [
            baked_row_of_a_ramp(Perceptual, Primaries::REC2020),
            baked_row_of_a_ramp(Perceptual, Primaries::PROPHOTO),
            baked_row_of_a_ramp(Linear, Primaries::REC2020),
        ];
        assert_eq!(rows.iter().collect::<HashSet<_>>().len(), rows.len());
        assert_eq!(
            rows[0],
            baked_row_of_a_ramp(Perceptual, Primaries::REC2020),
            "an unchanged ramp keeps its row"
        );
    }

    #[test]
    fn errors_name_the_file_and_line_of_the_last_marker() {
        let src = format!(
            "fn a() {{}}\n{}\nfn b() {{}}\n\nfn c() -> f32 {{ return nope; }}\n",
            line_marker(10, "grain/shader.wgsl")
        );
        let e = validate(&src).unwrap_err().message;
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

    #[test]
    fn mangling_prefixes_the_constants_of_a_module_whether_or_not_they_have_a_type() {
        let block = "const TYPED: f32 = 1.0;\nconst UNTYPED = 2.0;\nconst\n  SUM=TYPED+UNTYPED;\n\
                     fn f() -> f32 { return SUM * UNTYPED; }";
        assert_eq!(
            mangle(block, "t0_").unwrap(),
            "const t0_TYPED: f32 = 1.0;\nconst t0_UNTYPED = 2.0;\nconst\n  t0_SUM=t0_TYPED+t0_UNTYPED;\n\
             fn t0_f() -> f32 { return t0_SUM * t0_UNTYPED; }"
        );
    }

    #[test]
    fn mangling_is_not_fooled_by_what_only_looks_like_a_constant_of_the_module() {
        let block = "// const commented = 1.0;\n/* const blocked = 1.0; /* const nested = 1.0; */ */\n\
                     struct S { commented: f32, blocked: f32, nested: f32 }\n\
                     fn f(s: S) -> f32 {\n    const local = 3.0;\n    { const deeper = 4.0; }\n    \
                     let blocked = local;\n    return s.commented + s.nested + blocked;\n}\n\
                     fn g(local: f32, deeper: f32) -> f32 { return local + deeper; }";
        assert_eq!(
            mangle(block, "t0_").unwrap(),
            (block.replace("struct S", "struct t0_S"))
                .replace("s: S", "s: t0_S")
                .replace("fn f", "fn t0_f")
                .replace("fn g", "fn t0_g")
        );
    }

    #[test]
    fn mangling_a_constant_leaves_members_and_literals_that_spell_the_same_alone() {
        let block = "const radius = 3.0;\nconst f = 2.0;\nconst größe = 5.0;\nconst gr = 6.0;\n\
                     struct S { @align(16) radius: f32, f : vec2f }\n\
                     fn g(s: S) -> f32 { return s.radius * radius + s.f.x * f + 1.0f + 0x0f + größe + gr; }";
        let mangled = mangle(block, "t0_").unwrap();
        assert_eq!(
            mangled,
            "const t0_radius = 3.0;\nconst t0_f = 2.0;\nconst t0_größe = 5.0;\nconst t0_gr = 6.0;\n\
             struct t0_S { @align(16) radius: f32, f : vec2f }\n\
             fn t0_g(s: t0_S) -> f32 { return s.radius * t0_radius + s.f.x * t0_f + 1.0f + 0x0f + t0_größe + t0_gr; }"
        );
        parse(&mangled).unwrap();
    }

    #[test]
    fn mangling_prefixes_aliases_of_builtin_types_of_structs_and_of_other_aliases() {
        let block = "struct S { a: f32 }\nalias Weight = f32;\nalias Pixel = PixelCtx;\nalias Same = S;\nalias Again = Weight;\n\
                     fn f(at: Pixel, s: Same) -> Again { return s.a; }";
        let mangled = mangle(block, "t0_").unwrap();
        assert_eq!(
            mangled,
            "struct t0_S { a: f32 }\nalias t0_Weight = f32;\nalias t0_Pixel = PixelCtx;\nalias t0_Same = t0_S;\nalias t0_Again = t0_Weight;\n\
             fn t0_f(at: t0_Pixel, s: t0_Same) -> t0_Again { return s.a; }"
        );
    }

    #[test]
    fn mangling_leaves_the_names_attributes_take_from_wgsl_to_wgsl() {
        let block = "const local_invocation_id = 2.0;\nconst linear = 3.0;\nconst center = 4.0;\nconst size = 8;\n\
                     struct I { @location(0) @interpolate(linear, center) x: f32 }\n\
                     @fragment fn shown(i: I) -> @location(0) vec4f { return vec4f(i.x * linear * center); }\n\
                     @compute @workgroup_size(size) fn run(@ builtin( local_invocation_id ) id: vec3u) { let x = f32(id.x) * local_invocation_id; }";
        let mangled = mangle(block, "t0_").unwrap();
        assert_eq!(
            mangled,
            "const t0_local_invocation_id = 2.0;\nconst t0_linear = 3.0;\nconst t0_center = 4.0;\nconst t0_size = 8;\n\
             struct t0_I { @location(0) @interpolate(linear, center) x: f32 }\n\
             @fragment fn shown(i: t0_I) -> @location(0) vec4f { return vec4f(i.x * t0_linear * t0_center); }\n\
             @compute @workgroup_size(t0_size) fn run(@ builtin( local_invocation_id ) id: vec3u) { let x = f32(id.x) * t0_local_invocation_id; }"
        );
        parse(&mangled).unwrap();
    }

    #[test]
    fn wgsl_itself_refuses_a_constant_named_like_an_address_space_an_access_mode_or_a_format() {
        for (name, use_of_the_name) in [
            ("uniform", "@group(1) @binding(0) var<uniform> u: vec4f;"),
            ("private", "var<private> u: vec4f;"),
            (
                "read",
                "@group(1) @binding(0) var<storage, read> u: array<f32>;",
            ),
            (
                "write",
                "@group(1) @binding(0) var u: texture_storage_2d<rgba32float, write>;",
            ),
            (
                "rgba32float",
                "@group(1) @binding(0) var u: texture_storage_2d<rgba32float, write>;",
            ),
            (
                "function",
                "fn g(p: ptr<function, f32>) -> f32 { return *p; }",
            ),
        ] {
            let block = format!("{use_of_the_name}\nconst {name} = 1.0;");
            let refused = mangle(&block, "t0_").expect_err(name).message;
            assert!(
                refused.contains(&format!("`{name}` resolves to a declaration")),
                "{refused}"
            );
        }
    }
}
