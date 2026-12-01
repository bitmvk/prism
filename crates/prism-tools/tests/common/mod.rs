#![allow(dead_code)]

use prism_core::edit::{
    EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, SourceId, StackEntry,
};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::{
    BitDepth, ColorSpace, DeviceLimits, Engine, GpuContext, OutputTarget, Params, Primaries,
    Registry, RenderRequest, ToolId,
};
use std::sync::OnceLock;

pub const W: u32 = 64;
pub const H: u32 = 48;

/// One shared GPU device for all tests in a binary (lavapipe in CI).
pub fn gpu() -> GpuContext {
    static G: OnceLock<GpuContext> = OnceLock::new();
    G.get_or_init(|| GpuContext::headless().expect("a GPU adapter (lavapipe is fine)"))
        .clone()
}

pub fn registry() -> Registry {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    reg
}

pub fn engine() -> Engine {
    Engine::new(gpu(), registry())
}

pub fn srgb_decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

/// 8-bit sRGB test pattern: horizontal red ramp, vertical green ramp, blue = 128.
pub fn pattern_u8() -> Vec<[u8; 4]> {
    (0..H)
        .flat_map(|y| {
            (0..W).map(move |x| {
                [
                    (x * 255 / (W - 1)) as u8,
                    (y * 255 / (H - 1)) as u8,
                    128,
                    255,
                ]
            })
        })
        .collect()
}

/// The pattern as a linear Rec.709 source, registered with the engine.
pub fn pattern_record(eng: &Engine, name: &str) -> EditRecord {
    let data = pattern_u8()
        .iter()
        .map(|p| [0, 1, 2].map(|c| srgb_decode(p[c] as f32 / 255.0)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    let img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        prism_core::Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(data),
    );
    let mut rec = eng.add_source(img).unwrap();
    rec.output = OutputTarget {
        space: ColorSpace::builtin("srgb").unwrap(),
        bit_depth: BitDepth::U8,
        dither: false,
        peak_nits: None,
    };
    rec
}

/// Uniform linear-gray source.
pub fn flat_record(eng: &Engine, name: &str, v: f32) -> EditRecord {
    let img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(format!("{name}{v}").as_bytes()),
        prism_core::Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(vec![[v, v, v, 1.0]; (W * H) as usize]),
    );
    eng.add_source(img).unwrap()
}

pub fn inst(
    eng: &Engine,
    rec: &mut EditRecord,
    tool: &str,
    f: impl FnOnce(&mut Params),
) -> Instance {
    let def = eng
        .registry()
        .tool(&ToolId::new(tool))
        .unwrap_or_else(|| panic!("no tool {tool}"))
        .clone();
    let mut i = rec.instance(&def);
    f(&mut i.params);
    i
}

pub fn push(
    eng: &Engine,
    rec: &mut EditRecord,
    tool: &str,
    f: impl FnOnce(&mut Params),
) -> InstanceId {
    let i = inst(eng, rec, tool, f);
    let id = i.id;
    rec.stack.push(StackEntry::Tool(i));
    id
}

pub fn masked(
    rec: &mut EditRecord,
    name: &str,
    layers: Vec<MaskLayer>,
    entries: Vec<StackEntry>,
) -> MaskStack {
    let mut ms = rec.mask_stack(
        name,
        Mask {
            layers,
            modifiers: vec![],
            invert: false,
        },
    );
    ms.entries = entries;
    ms
}

pub fn layer(source: Instance, combine: prism_core::Combine) -> MaskLayer {
    MaskLayer {
        source,
        combine,
        density: 1.0,
    }
}

pub fn render(eng: &Engine, rec: &EditRecord) -> prism_core::engine::Pixels {
    eng.render_pixels(rec, RenderRequest::full(1.0))
        .unwrap_or_else(|e| panic!("{e}"))
        .0
}

pub fn px(p: &prism_core::engine::Pixels, x: u32, y: u32) -> [f32; 4] {
    p.data[(y * p.size.w + x) as usize]
}

pub fn max_diff(a: &prism_core::engine::Pixels, b: &prism_core::engine::Pixels) -> f32 {
    assert_eq!(a.size, b.size);
    a.data
        .iter()
        .zip(&b.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs()))
        .fold(0.0, f32::max)
}

/// Sets a field inside a Struct parameter (e.g. `set_field(p, "crop", "rect", rect)`).
pub fn set_field(p: &mut Params, group: &str, key: &str, v: impl Into<prism_core::ParamValue>) {
    let Some(prism_core::ParamValue::Struct(m)) = p.0.get_mut(group) else {
        panic!("missing struct param `{group}`");
    };
    m.insert(key.to_string(), v.into());
}
