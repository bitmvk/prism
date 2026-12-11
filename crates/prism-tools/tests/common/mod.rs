#![allow(dead_code)]

use prism_core::RenderScale;
use prism_core::render::{Encoded, Render};
use prism_core::edit::{
    EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, SourceId, StackEntry,
};
use prism_core::io::{SourceImage, SourcePixels};
use prism_core::{
    BitDepth, ColorSpace, DeviceLimits, Engine, GpuContext, OutputTarget, Params, Primaries,
    Registry, RenderRequest, ToolId,
};
use std::sync::OnceLock;

pub const DRIVER_TOL: f32 = 0.01;

pub const FLOAT_TOL: f32 = 1e-3;

pub const DEHAZE_TOL: f32 = 0.03;

pub const W: u32 = 64;
pub const H: u32 = 48;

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

#[derive(Clone, Debug)]
#[must_use = "the photo's source closes when it drops"]
pub struct Photo {
    pub handle: prism_core::Source,
    pub rec: EditRecord,
}

impl std::ops::Deref for Photo {
    type Target = EditRecord;
    fn deref(&self) -> &EditRecord {
        &self.rec
    }
}

impl std::ops::DerefMut for Photo {
    fn deref_mut(&mut self) -> &mut EditRecord {
        &mut self.rec
    }
}

pub fn add_photo(eng: &Engine, img: SourceImage) -> Photo {
    let (handle, rec) = eng.add_source(img).unwrap();
    Photo { handle, rec }
}

pub fn reopen(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let saved = serde_json::to_value(rec).expect("a record serializes");
    eng.admit(prism_core::edit::SavedRecord::from_value(saved))
        .expect("a saved record opens")
}

pub fn srgb_decode(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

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

pub fn pattern_record(eng: &Engine, name: &str) -> Photo {
    pattern_record_with_lens(eng, name, None)
}

pub fn pattern_record_with_lens(
    eng: &Engine,
    name: &str,
    lens: Option<prism_core::io::LensInfo>,
) -> Photo {
    let data = pattern_u8()
        .iter()
        .map(|p| [0, 1, 2].map(|c| srgb_decode(p[c] as f32 / 255.0)))
        .map(|c| [c[0], c[1], c[2], 1.0])
        .collect();
    let mut img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(name.as_bytes()),
        prism_core::Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(data),
    );
    img.lens = lens.map(std::sync::Arc::new);
    let mut rec = add_photo(eng, img);
    rec.output = OutputTarget {
        space: ColorSpace::builtin("srgb").unwrap(),
        bit_depth: BitDepth::U8,
        dither: false,
        peak_nits: None,
    };
    rec
}

pub fn flat_record(eng: &Engine, name: &str, v: f32) -> Photo {
    let img = SourceImage::new(
        SourceId(name.into()),
        prism_core::util::hash_bytes(format!("{name}{v}").as_bytes()),
        prism_core::Size::new(W, H),
        Primaries::REC709,
        SourcePixels::Rgb(vec![[v, v, v, 1.0]; (W * H) as usize]),
    );
    add_photo(eng, img)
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
    let id = i.id();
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
        invert: false,
    }
}

pub fn render(eng: &Engine, rec: &EditRecord) -> prism_core::render::Pixels<prism_core::render::EncodedIn> {
    eng.render(rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE)), Encoded)
        .unwrap_or_else(|e| panic!("{e}"))
        .0
}

pub fn px(p: &prism_core::render::Pixels<prism_core::render::EncodedIn>, x: u32, y: u32) -> [f32; 4] {
    p.data[(y * p.size.w + x) as usize]
}

pub fn max_diff(a: &prism_core::render::Pixels<prism_core::render::EncodedIn>, b: &prism_core::render::Pixels<prism_core::render::EncodedIn>) -> f32 {
    assert_eq!(a.size, b.size);
    a.data
        .iter()
        .zip(&b.data)
        .flat_map(|(p, q)| (0..3).map(move |c| (p[c] - q[c]).abs()))
        .fold(0.0, f32::max)
}

pub fn set_field(p: &mut Params, group: &str, key: &str, v: impl Into<prism_core::ParamValue>) {
    let Some(prism_core::ParamValue::Struct(m)) = p.value_mut(group) else {
        panic!("missing struct param `{group}`");
    };
    m.insert(key.to_string(), v.into());
}

pub fn oklab(rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let l = (0.412_221_46 * r + 0.536_332_55 * g + 0.051_445_995 * b).cbrt();
    let m = (0.211_903_5 * r + 0.680_699_5 * g + 0.107_396_96 * b).cbrt();
    let s = (0.088_302_46 * r + 0.281_718_85 * g + 0.629_978_7 * b).cbrt();
    [
        0.210_454_26 * l + 0.793_617_8 * m - 0.004_072_047 * s,
        1.977_998_5 * l - 2.428_592_2 * m + 0.450_593_7 * s,
        0.025_904_037 * l + 0.782_771_77 * m - 0.808_675_77 * s,
    ]
}

pub fn oklch(rgb: [f32; 3]) -> [f32; 3] {
    let lab = oklab(rgb);
    let h = lab[2].atan2(lab[1]).to_degrees().rem_euclid(360.0);
    [lab[0], lab[1].hypot(lab[2]), h]
}

pub fn from_oklch([l, c, h]: [f32; 3]) -> [f32; 3] {
    let (s, co) = h.to_radians().sin_cos();
    from_oklab([l, c * co, c * s])
}

pub fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
    let lp = l + 0.396_337_78 * a + 0.215_803_76 * b;
    let mp = l - 0.105_561_346 * a - 0.063_854_17 * b;
    let sp = l - 0.089_484_18 * a - 1.291_485_5 * b;
    let (l3, m3, s3) = (lp * lp * lp, mp * mp * mp, sp * sp * sp);
    [
        4.076_741_7 * l3 - 3.307_711_6 * m3 + 0.230_969_94 * s3,
        -1.268_438 * l3 + 2.609_757_4 * m3 - 0.341_319_38 * s3,
        -0.004_196_086_3 * l3 - 0.703_418_6 * m3 + 1.707_614_7 * s3,
    ]
}

pub const MODEL_INPUT: u32 = 64;

pub struct Threshold(pub std::sync::Mutex<Vec<(String, prism_tools::ai_mask::Quality, prism_core::Size)>>);

impl prism_tools::ai_mask::MaskRunner for Threshold {
    fn input_size(&self, model: &str, _: prism_tools::ai_mask::Quality) -> Option<u32> {
        (model == "test.threshold").then_some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<String> {
        vec!["test.threshold".into()]
    }

    fn run(
        &self,
        model: &str,
        quality: prism_tools::ai_mask::Quality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::ModelMask, String> {
        self.0
            .lock()
            .unwrap()
            .push((model.into(), quality, image.size));
        Ok(prism_tools::ai_mask::ModelMask {
            size: image.size,
            values: image
                .data
                .iter()
                .map(|p| if p[1] > 0.2 { 1.0 } else { 0.0 })
                .collect(),
        })
    }
}

pub use prism_core::render::Stage;

fn pixel_at(px: &[[f32; 4]], size: prism_core::Size, origin: [u32; 2], long: f32, pos: prism_core::Pt) -> [f32; 4] {
    let x = ((pos.x * long) as u32).saturating_sub(origin[0]).min(size.w - 1);
    let y = ((pos.y * long) as u32).saturating_sub(origin[1]).min(size.h - 1);
    px[(y * size.w + x) as usize]
}

pub fn probe_encoded(eng: &Engine, rec: &EditRecord, pos: prism_core::Pt) -> prism_core::Result<[f32; 4]> {
    let long = eng.source_size(rec)?.long_edge() as f32;
    let px1 = 1.0 / long;
    let square = prism_core::Rect::new(pos, prism_core::Pt::new(pos.x + px1, pos.y + px1));
    let one_pixel = RenderRequest::full(RenderScale::SOURCE).region(eng.region_of(rec, square, RenderScale::SOURCE)?);
    let (px, _) = eng.render(rec, &Render::preview(one_pixel), Encoded)?;
    let origin = [(pos.x * long).round() as u32, (pos.y * long).round() as u32];
    Ok(pixel_at(&px.data, px.size, origin, long, pos))
}

pub fn probe_working(
    eng: &Engine,
    rec: &EditRecord,
    at: Stage,
    pos: prism_core::Pt,
) -> prism_core::Result<[f32; 4]> {
    let long = eng.source_size(rec)?.long_edge() as f32;
    let (px, _) = eng.render(rec, &Render::preview(RenderRequest::full(RenderScale::SOURCE)), prism_core::render::WorkingAt(at))?;
    Ok(pixel_at(&px.data, px.size, [0, 0], long, pos))
}

pub fn export_bytes(eng: &Engine, rec: &EditRecord, fmt: prism_core::ExportFormat) -> Vec<u8> {
    let img = eng
        .export_image(rec, prism_core::ExportEncoder::Format(fmt), prism_core::ExportSize::Original, None)
        .unwrap();
    prism_core::export::encode(&img, fmt, None).unwrap()
}

pub fn export_file(eng: &Engine, rec: &EditRecord, path: &std::path::Path, fmt: prism_core::ExportFormat) {
    std::fs::write(path, export_bytes(eng, rec, fmt)).unwrap();
}
