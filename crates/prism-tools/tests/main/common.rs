use prism_core::RenderScale;
use prism_core::Size;
use prism_core::color::{Primaries, WorkingSpace, rgb_matrix};
pub use prism_core::color::{srgb_decode, srgb_encode};
use prism_core::edit::{EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, StackEntry};
use prism_core::geom::Mat3;
use prism_core::lut::{Lut3d, LutDomain, LutSpace};
use prism_core::render::{Encoded, Render};
pub use prism_core::testing::{
    Photo, add_photo, flat_source, gpu, gpu_whose_driver_never_swaps_a_running_shader,
    in_the_working_space, mosaic_of_rgb, mosaic_source, mosaic_texels_source, raw_samples,
    rgb_source, rgba_texels_source, temp_dir, with_camera_white_balance,
};
use prism_core::tool::{Blob, Caller, PerspectiveCrop, ToolDef};
use prism_core::{
    BitDepth, ColorSpace, DeviceLimits, Engine, OutputTarget, ParamValue, Params, Pt, Registry,
    RenderRequest, ToolId,
};
use std::sync::LazyLock;

pub const DRIVER_TOL: f32 = 0.01;

pub const FLOAT_TOL: f32 = 1e-3;

pub const DEHAZE_TOL: f32 = 0.03;

pub const W: u32 = 64;
pub const H: u32 = 48;

#[track_caller]
pub fn value<T: std::fmt::Debug>(outcome: prism_core::tool::HookOutcome<T>) -> T {
    match outcome {
        prism_core::tool::HookOutcome::Value(v) => v,
        other => panic!("expected the hook's value, got {other:?}"),
    }
}

pub fn registry() -> Registry {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    reg.install(&prism_tools::Builtins).unwrap();
    reg
}

pub fn engine() -> Engine {
    engine_on(gpu(), registry())
}

pub fn engine_whose_renders_repeat_bit_for_bit() -> Engine {
    engine_on(gpu_whose_driver_never_swaps_a_running_shader(), registry())
}

pub fn engine_on(gpu: prism_core::GpuContext, registry: Registry) -> Engine {
    prism_core::engine::KeyedEngine::new(gpu, registry).engine
}

pub fn keyed_engine() -> prism_core::engine::KeyedEngine {
    prism_core::engine::KeyedEngine::new(gpu(), registry())
}

pub fn engine_with(tools: impl IntoIterator<Item = ToolDef>) -> Engine {
    engine_on(gpu(), registry_with(tools))
}

pub fn registry_with(tools: impl IntoIterator<Item = ToolDef>) -> Registry {
    let mut reg = registry();
    for tool in tools {
        reg.add_tool(tool).unwrap_or_else(|e| panic!("{e}"));
    }
    reg
}

pub fn tool_of_files(
    files: &[(&str, &[u8])],
) -> Result<ToolDef, prism_core::package::PackageError> {
    ToolDef::from_files(&|name| {
        (files.iter())
            .find(|(file, _)| *file == name)
            .map(|(_, bytes)| bytes.to_vec())
    })
}

pub fn x_trans() -> prism_core::io::Cfa {
    prism_core::io::Cfa::new(
        6,
        6,
        vec![
            1, 1, 0, 1, 1, 2, 1, 1, 2, 1, 1, 0, 2, 0, 1, 0, 2, 1, 1, 1, 2, 1, 1, 0, 1, 1, 0, 1, 1,
            2, 0, 2, 1, 2, 0, 1,
        ],
    )
}

pub fn wait_until_an_interactive_render_waits(eng: &Engine) {
    const LONGEST_WAIT: std::time::Duration = std::time::Duration::from_secs(20);
    let since = std::time::Instant::now();
    while eng.interactive_renders_waiting() == 0 {
        assert!(
            since.elapsed() < LONGEST_WAIT,
            "the interactive render never asked for the turn"
        );
        std::thread::yield_now();
    }
}

pub fn reopen(eng: &Engine, rec: &EditRecord) -> EditRecord {
    let saved = serde_json::to_value(rec).expect("a record serializes");
    eng.admit(prism_core::edit::SavedRecord::from_value(saved))
        .expect("a saved record opens")
}

pub fn uv_ramp(size: Size) -> impl Fn(u32, u32) -> [f32; 3] {
    move |x, y| {
        let (u, v) = (x as f32 / size.w as f32, y as f32 / size.h as f32);
        [u, v, 0.5 * (u + v)]
    }
}

fn pattern_code(x: u32, y: u32) -> [u8; 4] {
    [
        (x * 255 / (W - 1)) as u8,
        (y * 255 / (H - 1)) as u8,
        128,
        255,
    ]
}

pub fn pattern_linear(x: u32, y: u32) -> [f32; 3] {
    let code = pattern_code(x, y);
    [0, 1, 2].map(|c| srgb_decode(code[c] as f32 / 255.0))
}

pub fn pattern_u8() -> Vec<[u8; 4]> {
    (0..H)
        .flat_map(|y| (0..W).map(move |x| pattern_code(x, y)))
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
    let mut img = rgb_source(name, Size::new(W, H), pattern_linear);
    img.lens = lens.map(std::sync::Arc::new);
    let mut rec = add_photo(eng, img);
    rec.edit(eng.registry(), |rec| {
        rec.set_output(OutputTarget {
            space: ColorSpace::builtin("srgb").unwrap(),
            bit_depth: BitDepth::U8,
            dither: false,
            peak_nits: None,
        })
    });
    rec
}

pub fn flat_record(eng: &Engine, name: &str, v: f32) -> Photo {
    add_photo(eng, flat_source(name, Size::new(W, H), [v; 3]))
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
    f(&mut i.params_checked_on_drop(eng.registry()));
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
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(i))
    });
    id
}

pub fn push_as_saved(
    eng: &Engine,
    rec: &mut EditRecord,
    tool: &str,
    saved: impl FnOnce(&mut Params),
) -> InstanceId {
    let i = inst(eng, rec, tool, |_| {}).with_saved_params(saved);
    let id = i.id();
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Tool(i))
    });
    id
}

pub fn masked(
    rec: &mut EditRecord,
    name: &str,
    layers: Vec<MaskLayer>,
    entries: Vec<StackEntry>,
) -> MaskStack {
    rec.mask_stack(
        name,
        Mask {
            layers,
            modifiers: vec![],
            invert: false,
        },
    )
    .with_entries(entries)
}

pub fn layer(source: Instance, combine: prism_core::Combine) -> MaskLayer {
    MaskLayer {
        source,
        combine,
        density: 1.0,
        invert: false,
    }
}

pub fn render(
    eng: &Engine,
    rec: &EditRecord,
) -> prism_core::render::Pixels<prism_core::render::EncodedIn> {
    eng.render(
        rec,
        &Render::preview(
            RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        Encoded,
    )
    .unwrap_or_else(|e| panic!("{e}"))
    .0
}

pub fn without_display_transform(
    eng: &Engine,
    rec: &EditRecord,
    request: RenderRequest,
) -> prism_core::render::Pixels<prism_core::render::EncodedIn> {
    let working = Render::preview(request, prism_core::render::NEVER_STALE);
    let (linear, _) = eng
        .render(rec, &working, prism_core::render::Working)
        .unwrap_or_else(|e| panic!("{e}"));
    let clipped = |[r, g, b, a]: [f32; 4]| {
        let rgb = [r, g, b].map(f64::from);
        let [r, g, b] = rec
            .output()
            .encode_clipping_each_channel(&rec.working(), rgb);
        [r as f32, g as f32, b as f32, a]
    };
    prism_core::render::Pixels {
        size: linear.size,
        data: linear.data.into_iter().map(clipped).collect(),
        space: prism_core::render::EncodedIn(rec.output().space.clone()),
    }
}

pub fn developed(
    eng: &Engine,
    rec: &EditRecord,
) -> prism_core::render::Pixels<prism_core::render::EncodedIn> {
    without_display_transform(eng, rec, RenderRequest::full(RenderScale::SOURCE))
}

pub fn px(
    p: &prism_core::render::Pixels<prism_core::render::EncodedIn>,
    x: u32,
    y: u32,
) -> [f32; 4] {
    p.data[(y * p.size.w + x) as usize]
}

pub fn max_diff(
    a: &prism_core::render::Pixels<prism_core::render::EncodedIn>,
    b: &prism_core::render::Pixels<prism_core::render::EncodedIn>,
) -> f32 {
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

pub fn corners_within_the_crop(corners: [Pt; 4]) -> ParamValue {
    ParamValue::Struct(
        PerspectiveCrop::CORNER_FIELDS
            .into_iter()
            .map(String::from)
            .zip(corners.map(ParamValue::Point))
            .collect(),
    )
}

pub const SKEWED_CORNERS: [Pt; 4] = [
    Pt { x: 0.2, y: 0.0 },
    Pt { x: 1.0, y: 0.15 },
    Pt { x: 0.85, y: 1.0 },
    Pt { x: 0.0, y: 0.7 },
];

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

fn from_oklab([l, a, b]: [f32; 3]) -> [f32; 3] {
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

pub struct Threshold(
    pub std::sync::Mutex<Vec<(String, prism_core::host::MlQuality, prism_core::Size)>>,
);

impl prism_tools::ai_mask::MaskRunner for Threshold {
    fn input_size(
        &self,
        model: &prism_core::host::ModelId,
        _: prism_core::host::MlQuality,
    ) -> Option<u32> {
        (model.as_str() == "test.threshold").then_some(MODEL_INPUT)
    }

    fn subject_models(&self) -> Vec<prism_core::host::ModelId> {
        vec!["test.threshold".into()]
    }

    fn run(
        &self,
        model: &prism_core::host::ModelId,
        quality: prism_core::host::MlQuality,
        image: &prism_core::tool::CpuImage,
        _: &prism_core::color::WorkingSpace,
    ) -> Result<prism_tools::ai_mask::MlMask, String> {
        self.0
            .lock()
            .unwrap()
            .push((model.to_string(), quality, image.size));
        Ok(prism_tools::ai_mask::MlMask {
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

fn pixel_at(
    px: &[[f32; 4]],
    size: prism_core::Size,
    origin: [u32; 2],
    long: f32,
    pos: prism_core::Pt,
) -> [f32; 4] {
    let x = ((pos.x * long) as u32)
        .saturating_sub(origin[0])
        .min(size.w - 1);
    let y = ((pos.y * long) as u32)
        .saturating_sub(origin[1])
        .min(size.h - 1);
    px[(y * size.w + x) as usize]
}

pub fn sample_encoded(
    eng: &Engine,
    rec: &EditRecord,
    pos: prism_core::Pt,
) -> prism_core::Result<[f32; 4]> {
    let long = eng.source_size(rec)?.long_edge() as f32;
    let px1 = 1.0 / long;
    let square = prism_core::Rect::new(pos, prism_core::Pt::new(pos.x + px1, pos.y + px1));
    let one_pixel = RenderRequest::full(RenderScale::SOURCE).region(eng.region_of(
        rec,
        square,
        RenderScale::SOURCE,
    )?);
    let (px, _) = eng.render(
        rec,
        &Render::preview(one_pixel, prism_core::render::NEVER_STALE),
        Encoded,
    )?;
    let origin = [(pos.x * long).round() as u32, (pos.y * long).round() as u32];
    Ok(pixel_at(&px.data, px.size, origin, long, pos))
}

pub fn sample_working(
    eng: &Engine,
    rec: &EditRecord,
    at: Stage,
    pos: prism_core::Pt,
) -> prism_core::Result<[f32; 4]> {
    let long = eng.source_size(rec)?.long_edge() as f32;
    let (px, _) = eng.render(
        rec,
        &Render::preview(
            RenderRequest::full(RenderScale::SOURCE),
            prism_core::render::NEVER_STALE,
        ),
        prism_core::render::WorkingAt(at),
    )?;
    Ok(pixel_at(&px.data, px.size, [0, 0], long, pos))
}

pub fn averaged_in_blocks(values: &[f32], size: Size, side: u32) -> Vec<f32> {
    let small = Size::new(size.w / side, size.h / side);
    (0..small.h)
        .flat_map(|y| (0..small.w).map(move |x| (x, y)))
        .map(|(x, y)| {
            let block = (0..side * side)
                .map(|at| (x * side + at % side, y * side + at / side))
                .map(|(x, y)| values[(y * size.w + x) as usize]);
            block.sum::<f32>() / (side * side) as f32
        })
        .collect()
}

pub fn working_pixels(
    eng: &Engine,
    rec: &EditRecord,
    scale: RenderScale,
) -> (Vec<[f32; 4]>, Size, u32) {
    let request = RenderRequest::full(scale);
    let (px, stats) = eng
        .render(
            rec,
            &Render::preview(request, prism_core::render::NEVER_STALE),
            prism_core::render::Working,
        )
        .unwrap_or_else(|e| panic!("{e}"));
    (px.data, px.size, stats.tiles)
}

pub fn rec2020_pixels(eng: &Engine, rec: &EditRecord, scale: RenderScale) -> Vec<[f32; 4]> {
    let (pixels, _, _) = working_pixels(eng, rec, scale);
    pixels
        .into_iter()
        .map(|[r, g, b, a]| {
            let [r, g, b] = wide_to_rec2020([r, g, b]);
            [r, g, b, a]
        })
        .collect()
}

pub fn wide_gamut_record(
    eng: &Engine,
    name: &str,
    size: Size,
    px: impl Fn(u32, u32) -> [f32; 3],
) -> Photo {
    add_photo(eng, in_the_working_space(rgb_source(name, size, px)))
}

pub fn wide_pixels_through(
    eng: &Engine,
    tool: &str,
    size: Size,
    scene: impl Fn(u32, u32) -> [f32; 3],
    set: impl FnOnce(&mut Params),
) -> Vec<[f32; 3]> {
    let mut rec = wide_gamut_record(eng, tool, size, scene);
    push(eng, &mut rec, tool, set);
    let (pixels, _, _) = working_pixels(eng, &rec, RenderScale::SOURCE);
    pixels.into_iter().map(|[r, g, b, _]| [r, g, b]).collect()
}

pub fn wide_colors_through(
    eng: &Engine,
    tool: &str,
    colors: &[[f32; 3]],
    set: impl FnOnce(&mut Params),
) -> Vec<[f32; 3]> {
    let size = Size::new(colors.len() as u32, 1);
    wide_pixels_through(eng, tool, size, |x, _| colors[x as usize], set)
}

pub fn rec2020_colors_through(
    eng: &Engine,
    tool: &str,
    colors: &[[f32; 3]],
    set: impl FnOnce(&mut Params),
) -> Vec<[f32; 3]> {
    let colors: Vec<_> = colors.iter().copied().map(rec2020_to_wide).collect();
    wide_colors_through(eng, tool, &colors, set)
        .into_iter()
        .map(wide_to_rec2020)
        .collect()
}

pub fn rec2020_luminance([r, g, b]: [f32; 3]) -> f32 {
    0.262_700_2 * r + 0.677_998_1 * g + 0.059_301_7 * b
}

pub fn wide_luminance(rgb: [f32; 3]) -> f32 {
    let weights = WorkingSpace::default().to_xyz().0[1];
    (0..3).map(|c| weights[c] as f32 * rgb[c]).sum()
}

pub fn wide_oklab(rgb: [f32; 3]) -> [f32; 3] {
    oklab(wide_to_srgb(rgb))
}

pub fn wide_oklch(rgb: [f32; 3]) -> [f32; 3] {
    oklch(wide_to_srgb(rgb))
}

pub fn wide_from_oklch(lch: [f32; 3]) -> [f32; 3] {
    srgb_to_wide(from_oklch(lch))
}

pub fn cube_blob(size: usize, color: impl Fn([f32; 3]) -> [f32; 3]) -> Blob {
    use std::fmt::Write;
    let last = (size - 1) as f32;
    let mut text = format!("LUT_3D_SIZE {size}\n");
    for at in 0..size.pow(3) {
        let [r, g, b] = color(
            [at % size, at / size % size, at / (size * size)].map(|index| index as f32 / last),
        );
        writeln!(text, "{r} {g} {b}").unwrap();
    }
    prism_core::lut::parse_cube(&text).unwrap().samples
}

pub fn srgb_lut(samples: &Blob) -> ParamValue {
    lut_between(samples, LutSpace::Srgb, LutSpace::Srgb)
}

pub fn lut_between(samples: &Blob, input: LutSpace, output: LutSpace) -> ParamValue {
    ParamValue::Lut3d(Some(Lut3d {
        samples: samples.content_ref(),
        domain: LutDomain::default(),
        input,
        output,
    }))
}

pub fn hue_difference(a: f32, b: f32) -> f32 {
    (a - b + 180.0).rem_euclid(360.0) - 180.0
}

pub fn lowest([r, g, b]: [f32; 3]) -> f32 {
    r.min(g).min(b)
}

pub fn random_wide_colors(seed: u64, count: usize) -> Vec<[f32; 3]> {
    let mut random = prism_core::testing::Gaussian::seeded(seed);
    (0..count)
        .map(|_| [(); 3].map(|_| random.draw().powi(2) * 0.3))
        .collect()
}

#[track_caller]
pub fn assert_near(got: [f32; 3], wanted: [f32; 3], tolerance: f32, what: &str) {
    for c in 0..3 {
        assert!(
            (got[c] - wanted[c]).abs() <= tolerance * wanted[c].abs().max(1e-3),
            "{what}: {got:?}, not {wanted:?}"
        );
    }
}

fn through(matrix: &Mat3, rgb: [f32; 3]) -> [f32; 3] {
    matrix.apply(rgb.map(f64::from)).map(|v| v as f32)
}

pub fn wide_to_srgb(rgb: [f32; 3]) -> [f32; 3] {
    static MATRIX: LazyLock<Mat3> =
        LazyLock::new(|| rgb_matrix(&WorkingSpace::default().primaries, &Primaries::REC709));
    through(&MATRIX, rgb)
}

pub fn srgb_to_wide(rgb: [f32; 3]) -> [f32; 3] {
    static MATRIX: LazyLock<Mat3> =
        LazyLock::new(|| rgb_matrix(&Primaries::REC709, &WorkingSpace::default().primaries));
    through(&MATRIX, rgb)
}

pub fn wide_to_rec2020(rgb: [f32; 3]) -> [f32; 3] {
    static MATRIX: LazyLock<Mat3> =
        LazyLock::new(|| rgb_matrix(&WorkingSpace::default().primaries, &Primaries::REC2020));
    through(&MATRIX, rgb)
}

pub fn rec2020_to_wide(rgb: [f32; 3]) -> [f32; 3] {
    static MATRIX: LazyLock<Mat3> =
        LazyLock::new(|| rgb_matrix(&Primaries::REC2020, &WorkingSpace::default().primaries));
    through(&MATRIX, rgb)
}

pub fn assert_tiles_render_like_the_whole(
    size: Size,
    tile: u32,
    scale: RenderScale,
    record: impl Fn(&Engine) -> Photo,
) {
    let render_in_tiles_up_to = |tile: Option<u32>| {
        let eng = engine();
        eng.set_proxy_enabled(false);
        if let Some(tile) = tile {
            eng.set_max_tile(tile);
        }
        working_pixels(&eng, &record(&eng), scale)
    };
    let (whole, _, one) = render_in_tiles_up_to(None);
    let (tiled, _, several) = render_in_tiles_up_to(Some(tile));
    assert_eq!(one, 1, "{size:?} fits one tile");
    assert!(several > 1, "{size:?} needs several tiles of {tile}");
    let first_difference = (whole.iter().zip(&tiled)).position(|(a, b)| a != b);
    if let Some(at) = first_difference {
        panic!("pixel {at}: whole {:?}, tiled {:?}", whole[at], tiled[at]);
    }
}

pub fn ev_of(rgb: [f32; 4]) -> f32 {
    (rgb[1] / 0.18).log2()
}

pub fn light_at_ev(ev: f32) -> f32 {
    0.18 * ev.exp2()
}

pub fn export_bytes(eng: &Engine, rec: &EditRecord, fmt: prism_core::ExportFormat) -> Vec<u8> {
    let img = eng
        .export_image(rec, fmt.depth(), prism_core::ExportSize::Original, None)
        .unwrap();
    prism_core::export::encode(&img, fmt, None).unwrap()
}

pub fn export_file(
    eng: &Engine,
    rec: &EditRecord,
    path: &std::path::Path,
    fmt: prism_core::ExportFormat,
) {
    std::fs::write(path, export_bytes(eng, rec, fmt)).unwrap();
}

pub fn raw_vignette_status(
    ctx: &prism_core::tool::Ctx,
    probe: Option<&prism_core::tool::ProbeValue>,
) -> Option<String> {
    let def = prism_tools::builtin("bitmvk.raw.vignette").def();
    def.callbacks
        .status(Caller::Plan, &def.default_params(), ctx, probe)
        .defined()
        .unwrap()
        .flatten()
}

pub fn upper_extension(path: &std::path::Path) -> Option<String> {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_uppercase())
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn uniform(&mut self, lo: f32, hi: f32) -> f32 {
        let u = (self.next() >> 40) as f32 / (1u64 << 24) as f32;
        lo + (hi - lo) * u
    }

    pub fn uniform_or_edge(&mut self, lo: f32, hi: f32, edges: &[f32]) -> f32 {
        if !edges.is_empty() && self.chance(4) {
            edges[self.below(edges.len())]
        } else {
            self.uniform(lo, hi)
        }
    }

    pub fn pt(&mut self, lo: f32, hi: f32) -> prism_core::Pt {
        prism_core::Pt::new(self.uniform(lo, hi), self.uniform(lo, hi))
    }
}

pub fn hook_ctx(scale: f32) -> prism_core::tool::Ctx {
    prism_core::tool::Ctx::new(
        scale,
        Size::new(6000, 4000),
        prism_core::Rect::from_size(1.0, 2.0 / 3.0),
    )
}

pub fn builtin_variant(id: &str) -> ToolDef {
    let mut def = (prism_tools::catalogue::PACKAGES.iter())
        .map(|package| {
            package
                .def()
                .unwrap_or_else(|e| panic!("built-in package {}: {e}", package.dir))
        })
        .find(|def| def.id.0 == id)
        .unwrap_or_else(|| panic!("{id} is not a built-in tool"));
    prism_tools::attach_hooks(&mut def).unwrap_or_else(|e| panic!("{id}: {e}"));
    def
}

pub fn engine_allowing_loop_iterations(tool: &str, iterations: u32) -> Engine {
    let mut reg = Registry::new(DeviceLimits::MOBILE);
    let mut def = builtin_variant(tool);
    def.loop_budget = iterations;
    reg.add_tool(def).unwrap();
    for other in (prism_tools::builtins().iter()).filter(|t| t.def().id.0 != tool) {
        reg.add(other.clone()).unwrap();
    }
    engine_on(gpu_whose_driver_never_swaps_a_running_shader(), reg)
}

pub fn everything_right_of(eng: &Engine, rec: &mut EditRecord, long_edges: f32) -> MaskLayer {
    const HALF_WIDTH_OF_A_HARD_EDGE: f32 = 1e-4;
    let edge = inst(eng, rec, "bitmvk.mask.linear", |p| {
        p.set(
            "start",
            Pt::new(long_edges + HALF_WIDTH_OF_A_HARD_EDGE, 0.0),
        );
        p.set("end", Pt::new(long_edges - HALF_WIDTH_OF_A_HARD_EDGE, 0.0));
    });
    layer(edge, prism_core::Combine::Add)
}

pub fn push_inside_a_mask(
    eng: &Engine,
    rec: &mut EditRecord,
    covering: MaskLayer,
    entries: Vec<StackEntry>,
) {
    let mask = masked(rec, "mask", vec![covering], entries);
    rec.edit(eng.registry(), |rec| {
        rec.push(prism_core::Place::Stack, StackEntry::Masked(mask))
    });
}

pub struct LightSpread {
    pub total: f32,
    pub centre: [f32; 2],
    pub variance: [f32; 2],
}

impl LightSpread {
    pub fn of(pixels: &[[f32; 4]], size: Size) -> LightSpread {
        let (mut total, mut first, mut second) = (0.0f64, [0.0f64; 2], [0.0f64; 2]);
        for (at, px) in pixels.iter().enumerate() {
            let light = f64::from(px[1]);
            let at = at as u32;
            let position = [at % size.w, at / size.w].map(|v| f64::from(v) + 0.5);
            total += light;
            for axis in 0..2 {
                first[axis] += light * position[axis];
                second[axis] += light * position[axis].powi(2);
            }
        }
        let centre = first.map(|sum| sum / total);
        LightSpread {
            total: total as f32,
            centre: centre.map(|v| v as f32),
            variance: [0, 1].map(|axis| (second[axis] / total - centre[axis].powi(2)) as f32),
        }
    }
}

pub const MOSAIC_CEILING: &str = "test.raw.ceiling";

pub fn mosaic_ceiling_tool() -> ToolDef {
    let manifest = prism_core::package::in_this_package_format(
        r#"
id = "test.raw.ceiling"
version = 1
name = "Ceiling"
icon = "icon.svg"
input = "mosaic"

[kind]
type = "pixel"
wgsl = "shader.wgsl"

[[params]]
key = "level"
label = "Level"
kind = { float = { default = 1.0, min = 0.2, max = 1.0, unit = "plain" } }
"#,
    );
    let shader = "fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f {\n\
                  \x20   return vec4f(min(px.r, p.level), 0.0, 0.0, 1.0);\n}\n";
    let files = [
        ("tool.toml", manifest.as_bytes()),
        ("icon.svg", b"<svg/>"),
        ("shader.wgsl", shader.as_bytes()),
    ];
    tool_of_files(&files).expect("the ceiling tool is a valid package")
}

pub fn engine_with_mosaic_ceiling() -> Engine {
    engine_with([mosaic_ceiling_tool()])
}

pub fn assert_option_enum_matches_manifest<T: Copy>(
    kind: &prism_core::params::ParamKind,
    all: &[T],
    key: impl Fn(T) -> &'static str,
    manifest_default: T,
    what: &str,
) {
    let keys: Vec<&str> = all.iter().map(|&option| key(option)).collect();
    let prism_core::params::ParamKind::Enum {
        options, default, ..
    } = kind
    else {
        panic!("{what} is an enum in the manifest");
    };
    let manifest_keys: Vec<&str> = options.iter().map(|o| o.key.as_str()).collect();
    assert_eq!(manifest_keys, keys, "{what} option keys");
    assert_eq!(default.as_str(), key(manifest_default), "{what} default");
}
