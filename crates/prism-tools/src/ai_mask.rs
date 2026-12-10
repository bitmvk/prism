use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::{BakeCtx, Blob, BlobData, CpuImage, Ctx, ToolData};
use std::sync::Arc;

pub const SUBJECT: &str = "builtin.mask.subject";

const FALLBACK_INPUT_WHEN_NO_RUNNER_KNOWS_THE_MODEL_SO_THE_BAKE_FAILS: u32 = 1024;

const COMMON_WGSL_MAX_REACH_PX: u32 = 48;
const QUARTER_TEXEL_SPREAD_OF_GUIDE_SAMPLES_AS_A_TEXEL_IS_AT_MOST_MAX_REACH: u32 =
    COMMON_WGSL_MAX_REACH_PX / 4;
const UPSAMPLE_REACH: u32 =
    COMMON_WGSL_MAX_REACH_PX + QUARTER_TEXEL_SPREAD_OF_GUIDE_SAMPLES_AS_A_TEXEL_IS_AT_MOST_MAX_REACH + 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Fast,
    Balanced,
    Best,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Fast, Quality::Balanced, Quality::Best];

    pub fn of(p: &Params) -> Self {
        match p.get::<usize>("quality").unwrap_or(1) {
            0 => Self::Fast,
            2 => Self::Best,
            _ => Self::Balanced,
        }
    }

    pub fn index(self) -> usize {
        self as usize
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelMask {
    pub size: Size,
    pub values: Vec<f32>,
}

pub trait MaskRunner: Send + Sync {
    fn input_size(&self, model: &str, quality: Quality) -> Option<u32>;

    fn run(
        &self,
        model: &str,
        quality: Quality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<ModelMask, String>;

    fn matting_models(&self) -> Vec<MattingModel> {
        Vec::new()
    }

    fn run_matting(
        &self,
        model: &str,
        image: &CpuImage,
        working: &WorkingSpace,
        dist: &[f32],
    ) -> Result<MattedTile, String> {
        let _ = (image, working, dist);
        Err(format!("matting model `{model}` is not installed"))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MattingModel {
    pub id: String,
    pub tile: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MattedTile {
    pub alpha: Vec<f32>,
    pub trimap: bool,
}

pub fn matting_for<'a>(
    models: &'a [MattingModel],
    preferred: Option<&str>,
    size: Size,
) -> Option<&'a MattingModel> {
    let tiles: Vec<u32> = models.iter().map(|m| m.tile).collect();
    let fits = |m: &&MattingModel| crate::matting::tile_for(size, &[m.tile]).is_some();
    (models.iter().filter(fits))
        .find(|m| Some(m.id.as_str()) == preferred)
        .or_else(|| {
            let tile = crate::matting::tile_for(size, &tiles)?;
            models.iter().find(|m| m.tile == tile)
        })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Refine {
    #[default]
    Off,
    TwoPass,
    Matting,
    TwoPassMatting,
}

impl Refine {
    pub const ALL: [Refine; 4] = [
        Refine::Off,
        Refine::TwoPass,
        Refine::Matting,
        Refine::TwoPassMatting,
    ];

    pub fn two_pass(self) -> bool {
        matches!(self, Self::TwoPass | Self::TwoPassMatting)
    }

    pub fn matting(self) -> bool {
        matches!(self, Self::Matting | Self::TwoPassMatting)
    }
}

#[derive(Clone)]
pub struct MaskModels {
    pub runner: Arc<dyn MaskRunner>,
    pub refine: Refine,
    pub matting: Option<String>,
}

impl MaskModels {
    pub fn new(runner: Arc<dyn MaskRunner>) -> Self {
        Self {
            runner,
            refine: Refine::Off,
            matting: None,
        }
    }
}

const TWO_PASS_INPUT_SIZES_SO_A_THIRD_WIDE_CROP_GETS_FULL_MODEL_RES: u32 = 3;
const SUBJECT_AT_MASK_VALUE: f32 = 0.5;
const PAD_PER_SIDE_AS_SHARE_OF_SUBJECT_SPAN: f32 = 0.1;
const PAD_TEXELS_AS_FIRST_PASS_EXTREMES_ARE_ONLY_THAT_PRECISE: f32 = 2.0;
const MIN_RESOLUTION_GAIN_FOR_A_SECOND_PASS: f32 = 1.2;
const MATTING_INPUT_SIZES_AS_TUNED_AT_2000PX_AND_FULL_RES_TAKES_4X_THE_TILES: u32 = 2;

pub fn model_of(p: &Params) -> String {
    match p.0.get("model") {
        Some(prism_core::ParamValue::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

pub(crate) fn unbaked_so_the_engine_skips_it_and_background_selects_nothing_yet(p: &Params) -> bool {
    !matches!(p.0.get("bitmap"), Some(prism_core::ParamValue::Blob(Some(_))))
}

pub(crate) fn bake_size(p: &Params, data: &ToolData) -> u32 {
    let Some(m) = data.get::<MaskModels>() else {
        return FALLBACK_INPUT_WHEN_NO_RUNNER_KNOWS_THE_MODEL_SO_THE_BAKE_FAILS;
    };
    let size = (m.runner)
        .input_size(&model_of(p), Quality::of(p))
        .unwrap_or(FALLBACK_INPUT_WHEN_NO_RUNNER_KNOWS_THE_MODEL_SO_THE_BAKE_FAILS);
    let coarse = if m.refine.two_pass() {
        size * TWO_PASS_INPUT_SIZES_SO_A_THIRD_WIDE_CROP_GETS_FULL_MODEL_RES
    } else {
        size
    };
    let bake_skips_matting_without_a_matting_model = m.runner.matting_models().is_empty();
    if m.refine.matting() && !bake_skips_matting_without_a_matting_model {
        let two_pass_keeps_its_larger_input_so_matting_keeps_its_detail = coarse;
        two_pass_keeps_its_larger_input_so_matting_keeps_its_detail
            .max(size * MATTING_INPUT_SIZES_AS_TUNED_AT_2000PX_AND_FULL_RES_TAKES_4X_THE_TILES)
    } else {
        coarse
    }
}

pub(crate) fn bake(
    cx: BakeCtx,
) -> prism_core::tool::BoxFuture<Result<Vec<(String, Blob)>, String>> {
    Box::pin(async move {
        let model = model_of(&cx.params);
        if model.is_empty() {
            return Err("no model is chosen for this mask".into());
        }
        let models = cx
            .ctx
            .tool_data::<MaskModels>()
            .ok_or("AI masks are not available here")?
            .clone();
        let run = |image: &CpuImage| -> Result<ModelMask, String> {
            let mask = (models.runner).run(&model, Quality::of(&cx.params), image, &cx.working)?;
            let n = mask.size.w as usize * mask.size.h as usize;
            if mask.values.len() != n || n == 0 {
                return Err(format!(
                    "model `{model}` returned {} values for a {}×{} mask",
                    mask.values.len(),
                    mask.size.w,
                    mask.size.h
                ));
            }
            Ok(mask)
        };
        let mask = if models.refine.two_pass() {
            two_pass(&cx.input, run)?
        } else {
            run(&cx.input)?
        };
        let mask = if models.refine.matting() {
            let preferred = models.matting.as_deref();
            refine_edges(&cx.input, &cx.working, mask, &*models.runner, preferred)?
        } else {
            mask
        };
        Ok(vec![(
            "bitmap".to_string(),
            Blob {
                width: mask.size.w,
                height: mask.size.h,
                channels: 1,
                data: BlobData::u8_from(&mask.values),
            },
        )])
    })
}

pub(crate) fn two_pass(
    input: &CpuImage,
    run: impl Fn(&CpuImage) -> Result<ModelMask, String>,
) -> Result<ModelMask, String> {
    let first = run(input)?;
    let m = first.size.w.max(first.size.h);
    let Some(bbox) = subject_box(&first, input.size) else {
        return Ok(first);
    };
    let (iw, ih) = (input.size.w as f32, input.size.h as f32);
 let long = (bbox[2] - bbox[0]).max(bbox[3] - bbox[1]);
    let out_texel_input_px_crop_long_side_over_m_never_finer_than_the_input = (long / m as f32).max(iw.max(ih) / (TWO_PASS_INPUT_SIZES_SO_A_THIRD_WIDE_CROP_GETS_FULL_MODEL_RES * m) as f32);
    let t = out_texel_input_px_crop_long_side_over_m_never_finer_than_the_input;
    if iw.max(ih) / m as f32 / t < MIN_RESOLUTION_GAIN_FOR_A_SECOND_PASS {
        return Ok(first);
    }
    let out = Size::new(((iw / t).round() as u32).max(1), ((ih / t).round() as u32).max(1));
    let (tx, ty) = (iw / out.w as f32, ih / out.h as f32);
    let span = |a: f32, b: f32, t: f32| ((b - a) / t).ceil() as u32;
    let (mut nx, mut ny) = (span(bbox[0], bbox[2], tx), span(bbox[1], bbox[3], ty));
    if nx >= ny {
        (nx, ny) = (m, ny.min(m));
    } else {
        (nx, ny) = (nx.min(m), m);
    }
    if nx > out.w || ny > out.h {
        return Ok(first);
    }
    let place_centered_on_the_box_snapped_to_the_output_grid_so_masks_line_up = |a: f32, b: f32, t: f32, n: u32, total: u32| {
        let center = (a + b) / 2.0 / t;
        ((center - n as f32 / 2.0).round().max(0.0) as u32).min(total - n)
    };
    let place = place_centered_on_the_box_snapped_to_the_output_grid_so_masks_line_up;
    let x0 = place(bbox[0], bbox[2], tx, nx, out.w);
    let y0 = place(bbox[1], bbox[3], ty, ny, out.h);
    let crop = CpuImage {
        size: Size::new(nx, ny),
        data: (y0..y0 + ny)
            .flat_map(|j| (x0..x0 + nx).map(move |i| (i, j)))
            .map(|(i, j)| {
                let (x, y) = (i as f32 * tx, j as f32 * ty);
                box_mean(&input.data, input.size, x, x + tx, y, y + ty)
            })
            .collect(),
    };
    let second = run(&crop)?;
    if second.size != crop.size {
        return Err(format!(
            "the second pass returned a {}×{} mask for a {nx}×{ny} crop",
            second.size.w, second.size.h
        ));
    }
    let (fx, fy) = (
        first.size.w as f32 / out.w as f32,
        first.size.h as f32 / out.h as f32,
    );
    let ramp_from_crop_sides_inside_the_frame_none_on_frame_edges = |k: u32, n: u32, start: u32, total: u32| {
        let lo = if start == 0 { 1.0 } else { (k as f32 + 0.5) / BLEND_TEXELS_FROM_SECOND_PASS_INTO_FIRST };
        let hi = if start + n == total {
            1.0
        } else {
            ((n - k) as f32 - 0.5) / BLEND_TEXELS_FROM_SECOND_PASS_INTO_FIRST
        };
        lo.min(hi).clamp(0.0, 1.0)
    };
    let ramp = ramp_from_crop_sides_inside_the_frame_none_on_frame_edges;
    let mut values = Vec::with_capacity(out.w as usize * out.h as usize);
    for j in 0..out.h {
        for i in 0..out.w {
            let a = sample(&first, (i as f32 + 0.5) * fx, (j as f32 + 0.5) * fy);
            let inside = (x0..x0 + nx).contains(&i) && (y0..y0 + ny).contains(&j);
            if !inside {
                values.push(a);
                continue;
            }
            let (ci, cj) = (i - x0, j - y0);
            let w = ramp(ci, nx, x0, out.w) * ramp(cj, ny, y0, out.h);
            let b = second.values[(cj * nx + ci) as usize];
            values.push(a + (b - a) * w);
        }
    }
    Ok(ModelMask { size: out, values })
}

pub fn refine_edges(
    input: &CpuImage,
    working: &WorkingSpace,
    coarse: ModelMask,
    runner: &dyn MaskRunner,
    preferred: Option<&str>,
) -> Result<ModelMask, String> {
    let models = runner.matting_models();
    let Some(model) = matting_for(&models, preferred, input.size) else {
        return Ok(coarse);
    };
    let tile = model.tile;
    let size = input.size;
    let (fx, fy) = (
        coarse.size.w as f32 / size.w as f32,
        coarse.size.h as f32 / size.h as f32,
    );
    let up: Vec<f32> = (0..size.h)
        .flat_map(|j| (0..size.w).map(move |i| (i, j)))
        .map(|(i, j)| sample(&coarse, (i as f32 + 0.5) * fx, (j as f32 + 0.5) * fy))
        .collect();
    let values = crate::matting::matte(&up, size, tile, |t| {
        let w = size.w as usize;
        let crop = CpuImage {
            size: Size::new(t.size, t.size),
            data: (t.y..t.y + t.size)
                .flat_map(|y| {
                    let row = y as usize * w + t.x as usize;
                    input.data[row..row + t.size as usize].iter().copied()
                })
                .collect(),
        };
        let mut out = runner.run_matting(&model.id, &crop, working, t.dist)?;
        if !out.trimap {
            let n = t.size as usize;
            let tile_coarse: Vec<f32> = (0..n)
                .flat_map(|j| {
                    let row = (t.y as usize + j) * w + t.x as usize;
                    up[row..row + n].iter().copied()
                })
                .collect();
            crate::matting::guard(&mut out.alpha, &tile_coarse);
        }
        Ok(out.alpha)
    })?;
    Ok(ModelMask { size, values })
}

const BLEND_TEXELS_FROM_SECOND_PASS_INTO_FIRST: f32 = 4.0;

fn subject_box(mask: &ModelMask, input: Size) -> Option<[f32; 4]> {
    let w = mask.size.w as usize;
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    for (i, v) in mask.values.iter().enumerate() {
        if *v >= SUBJECT_AT_MASK_VALUE {
            let (x, y) = (i % w, i / w);
            x0 = x0.min(x);
            y0 = y0.min(y);
            x1 = x1.max(x + 1);
            y1 = y1.max(y + 1);
        }
    }
    if x0 == usize::MAX {
        return None;
    }
    let (tx, ty) = (
        input.w as f32 / mask.size.w as f32,
        input.h as f32 / mask.size.h as f32,
    );
    let (ax, bx) = (x0 as f32 * tx, x1 as f32 * tx);
    let (ay, by) = (y0 as f32 * ty, y1 as f32 * ty);
    let (pad, pad_texels) = (
        PAD_PER_SIDE_AS_SHARE_OF_SUBJECT_SPAN,
        PAD_TEXELS_AS_FIRST_PASS_EXTREMES_ARE_ONLY_THAT_PRECISE,
    );
    let px = (bx - ax) * pad + pad_texels * tx;
    let py = (by - ay) * pad + pad_texels * ty;
    Some([
        (ax - px).max(0.0),
        (ay - py).max(0.0),
        (bx + px).min(input.w as f32),
        (by + py).min(input.h as f32),
    ])
}

fn box_mean<const C: usize>(
    src: &[[f32; C]],
    size: Size,
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
) -> [f32; C] {
    let overlap = |a: f32, b: f32, i: u32| (b.min(i as f32 + 1.0) - a.max(i as f32)).max(0.0);
    let mut sum = [0.0; C];
    let mut total = 0.0;
    for y in y0 as u32..(y1.ceil() as u32).min(size.h) {
        let wy = overlap(y0, y1, y);
        for x in x0 as u32..(x1.ceil() as u32).min(size.w) {
            let k = wy * overlap(x0, x1, x);
            let p = &src[(y * size.w + x) as usize];
            for c in 0..C {
                sum[c] += k * p[c];
            }
            total += k;
        }
    }
    if total > 0.0 {
        sum.map(|v| v / total)
    } else {
        sum
    }
}

fn sample(mask: &ModelMask, x: f32, y: f32) -> f32 {
    let (w, h) = (mask.size.w as i64, mask.size.h as i64);
    let (x, y) = (x - 0.5, y - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = (x - x0, y - y0);
    let at = |i: i64, j: i64| mask.values[(j.clamp(0, h - 1) * w + i.clamp(0, w - 1)) as usize];
    let (i, j) = (x0 as i64, y0 as i64);
    let top = at(i, j) + (at(i + 1, j) - at(i, j)) * fx;
    let bottom = at(i, j + 1) + (at(i + 1, j + 1) - at(i, j + 1)) * fx;
    top + (bottom - top) * fy
}

pub(crate) fn halo(p: &Params, ctx: &Ctx) -> u32 {
    const FEATHER_THREE_SIGMA_IN_RADII: f32 = 1.5;
    let feather =
        p.get::<f32>("feather").unwrap_or(0.0).max(0.0) * ctx.scale * FEATHER_THREE_SIGMA_IN_RADII;
    UPSAMPLE_REACH + feather.ceil() as u32 + 2
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(size: Size, f: impl Fn(u32, u32) -> f32) -> ModelMask {
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect();
        ModelMask { size, values }
    }

    fn flat(size: Size) -> CpuImage {
        CpuImage {
            size,
            data: vec![[0.5; 4]; (size.w * size.h) as usize],
        }
    }

    #[test]
    fn upsample_reach_uses_common_wgsl_max_reach() {
        let wgsl = include_str!("../tools/mask/subject/common.wgsl");
        let decl = format!("const MAX_REACH = {:.1};", COMMON_WGSL_MAX_REACH_PX as f32);
        assert!(wgsl.contains(&decl), "common.wgsl declares `{decl}`");
    }

    #[test]
    fn a_layer_is_identity_until_its_mask_is_made() {
        let mut p = Params::default();
        assert!(unbaked_so_the_engine_skips_it_and_background_selects_nothing_yet(&p));
        p.set("bitmap", prism_core::ParamValue::Blob(None));
        assert!(unbaked_so_the_engine_skips_it_and_background_selects_nothing_yet(&p));
        let r = prism_core::params::BlobRef("00".into());
        p.set("bitmap", prism_core::ParamValue::Blob(Some(r)));
        assert!(!unbaked_so_the_engine_skips_it_and_background_selects_nothing_yet(&p));
    }

    #[test]
    fn subject_box_is_the_extremes_plus_padding_clamped_to_the_frame() {
        let m = mask(Size::new(16, 8), |x, y| {
            ((4..8).contains(&x) && (2..4).contains(&y)) as u32 as f32
        });
        assert_eq!(
            subject_box(&m, Size::new(160, 80)),
            Some([16.0, 0.0, 104.0, 62.0]),
            "subject texels x 4..8, y 2..4 at 10 px span 40×20 px; 10 % plus 2 texels pads 24 \
             and 22 px per side"
        );
        let none = mask(Size::new(4, 4), |_, _| 0.2);
        assert_eq!(subject_box(&none, Size::new(40, 40)), None);
    }

    #[test]
    fn two_pass_keeps_the_first_mask_when_the_crop_is_most_of_the_frame() {
        let runs = std::cell::Cell::new(0);
        let out = two_pass(&flat(Size::new(40, 40)), |_| {
            runs.set(runs.get() + 1);
            Ok(mask(Size::new(10, 10), |_, _| 1.0))
        })
        .unwrap();
        assert_eq!(runs.get(), 1);
        assert_eq!(out.size, Size::new(10, 10));
    }

    #[test]
    fn two_pass_sets_the_second_mask_into_the_first_texel_for_texel() {
        let input = flat(Size::new(300, 300));
        let calls = std::sync::Mutex::new(Vec::new());
        let out = two_pass(&input, |img| {
            calls.lock().unwrap().push(img.size);
            Ok(if img.size == input.size {
                mask(Size::new(10, 10), |x, y| {
                    ((4..6).contains(&x) && (4..6).contains(&y)) as u32 as f32
                })
            } else {
                let second_pass_values_are_their_own_texel_index = |x: u32, y: u32| (y * img.size.w + x) as f32;
                mask(img.size, second_pass_values_are_their_own_texel_index)
            })
        })
        .unwrap();
        let calls = calls.into_inner().unwrap();
        assert_eq!(calls[1], Size::new(10, 10));
        assert_eq!(
            out.size,
            Size::new(16, 16),
            "box 60 px ± (6 + 2 × 30) is 192 px over M = 10 texels: 300 / 19.2 → 16 texels"
        );
        let at = |i: u32, j: u32| out.values[(j * 16 + i) as usize];
        assert_eq!(
            at(8, 8),
            (5 * 10 + 5) as f32,
            "the crop is centered on texels 3..13 and inside the blend texels are the second's"
        );
        assert_eq!(
            at(8, 4),
            (10 + 5) as f32 * 0.375,
            "crop row 1 is 1.5 of the 4 blend texels in, over a first mask of 0"
        );
        assert_eq!(at(0, 0), 0.0, "outside is the first");
    }
}
