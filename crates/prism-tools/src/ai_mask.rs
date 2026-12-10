use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::CpuImage;
#[cfg(test)]
use prism_core::tool::{BakeCtx, Blob, BlobData, Ctx};
use std::sync::Arc;

pub const SUBJECT: &str = "builtin.mask.subject";

#[cfg(test)]
const FALLBACK_INPUT: u32 = 1024;

#[cfg(test)]
const COMMON_WGSL_MAX_REACH_PX: u32 = 48;
#[cfg(test)]
const GUIDE_SPREAD_PX: u32 = COMMON_WGSL_MAX_REACH_PX / 4;
#[cfg(test)]
const UPSAMPLE_REACH: u32 = COMMON_WGSL_MAX_REACH_PX + GUIDE_SPREAD_PX + 1;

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

    fn subject_models(&self) -> Vec<String> {
        Vec::new()
    }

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
    /// The subject model chosen in settings, which Luau bakes run unless they name one
    /// (`prism.ml.subject`); while it isn't installed, the first installed. [`SUBJECT`]
    /// layers keep their own model in their params.
    pub subject: Option<String>,
}

impl MaskModels {
    pub fn new(runner: Arc<dyn MaskRunner>) -> Self {
        Self {
            runner,
            refine: Refine::Off,
            matting: None,
            subject: None,
        }
    }

    /// The subject model a Luau bake runs: `model`, else the chosen one while installed,
    /// else the first installed.
    fn subject_model(&self, model: Option<&str>) -> Result<String, String> {
        let installed = self.runner.subject_models();
        if let Some(id) = model {
            return match installed.iter().any(|m| m == id) {
                true => Ok(id.to_string()),
                false => Err(format!("subject model `{id}` is not installed")),
            };
        }
        let chosen = self.subject.as_ref().filter(|id| installed.contains(id));
        (chosen.or(installed.first()).cloned()).ok_or_else(|| "no subject model installed".into())
    }

    /// The mask an AI mask layer bakes: `model` at `quality` over `input`, then the
    /// refinement [`Self::refine`] asks for ([`two_pass`], [`refine_edges`]).
    pub fn mask(&self, input: &CpuImage, working: &WorkingSpace, model: &str, quality: Quality) -> Result<ModelMask, String> {
        let run = |image: &CpuImage| -> Result<ModelMask, String> {
            let mask = self.runner.run(model, quality, image, working)?;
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
        let mask = if self.refine.two_pass() { two_pass(input, run)? } else { run(input)? };
        if self.refine.matting() {
            refine_edges(input, working, mask, &*self.runner, self.matting.as_deref())
        } else {
            Ok(mask)
        }
    }

    /// The input long edge [`Self::mask`] wants for `model` at `quality`: the model's, made
    /// larger for the refinement ([`TWO_PASS_INPUT`], [`MATTING_INPUT`]) when `refine`.
    /// `None` when the model isn't installed.
    pub fn input_size(&self, model: &str, quality: Quality, refine: bool) -> Option<u32> {
        let size = self.runner.input_size(model, quality)?;
        if !refine {
            return Some(size);
        }
        let coarse = if self.refine.two_pass() { size * TWO_PASS_INPUT } else { size };
        // Without a matting model the bake skips matting: no need for the larger input.
        Some(if self.refine.matting() && !self.runner.matting_models().is_empty() {
            coarse.max(size * MATTING_INPUT)
        } else {
            coarse
        })
    }
}

impl From<prism_luau::MlQuality> for Quality {
    fn from(q: prism_luau::MlQuality) -> Self {
        match q {
            prism_luau::MlQuality::Fast => Quality::Fast,
            prism_luau::MlQuality::Balanced => Quality::Balanced,
            prism_luau::MlQuality::Best => Quality::Best,
        }
    }
}

/// `prism.ml` in Luau bakes, on the app's mask models (`docs/formats/tool-luau.md`).
impl prism_luau::Ml for MaskModels {
    fn models(&self, kind: prism_luau::MlKind) -> Vec<String> {
        match kind {
            prism_luau::MlKind::Subject => self.runner.subject_models(),
            prism_luau::MlKind::Matting => {
                (self.runner.matting_models().into_iter()).map(|m| m.id).collect()
            }
        }
    }

    /// One pass of the model (no two-pass refinement), lifted to the image's size.
    fn subject(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: prism_luau::MlQuality,
        model: Option<&str>,
    ) -> Result<Vec<f32>, String> {
        let model = self.subject_model(model)?;
        let mask = self.runner.run(&model, quality.into(), image, working)?;
        if mask.values.len() != mask.size.w as usize * mask.size.h as usize || mask.values.is_empty() {
            return Err(format!("model `{model}` returned a malformed mask"));
        }
        Ok(resize(&mask, image.size).values)
    }

    /// [`refine_edges`] with `model`, else the chosen matting file. An image smaller than
    /// every installed tile size gets `coarse` back, lifted to its size.
    fn matting(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        coarse_size: Size,
        coarse: &[f32],
        model: Option<&str>,
    ) -> Result<Vec<f32>, String> {
        let installed = self.runner.matting_models();
        if installed.is_empty() {
            return Err("no matting model installed".into());
        }
        if let Some(id) = model
            && !installed.iter().any(|m| m.id == id)
        {
            return Err(format!("matting model `{id}` is not installed"));
        }
        let coarse = ModelMask {
            size: coarse_size,
            values: coarse.to_vec(),
        };
        let preferred = model.or(self.matting.as_deref());
        let out = refine_edges(image, working, coarse, &*self.runner, preferred)?;
        Ok(resize(&out, image.size).values)
    }

    /// [`MaskModels::mask`]: `model` as given (the runner says when it isn't installed),
    /// else the chosen one.
    fn refined(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: prism_luau::MlQuality,
        model: Option<&str>,
    ) -> Result<(Size, Vec<f32>), String> {
        let model = match model {
            Some(m) => m.to_string(),
            None => self.subject_model(None)?,
        };
        let mask = self.mask(image, working, &model, quality.into())?;
        Ok((mask.size, mask.values))
    }

    fn input_size(&self, quality: prism_luau::MlQuality, model: Option<&str>, refine: bool) -> Option<u32> {
        let model = match model {
            Some(m) => m.to_string(),
            None => self.subject_model(None).ok()?,
        };
        MaskModels::input_size(self, &model, quality.into(), refine)
    }
}

/// `mask` resampled bilinearly to `size` ([`sample`]); unchanged when it is that size.
fn resize(mask: &ModelMask, size: Size) -> ModelMask {
    if mask.size == size {
        return mask.clone();
    }
    let (fx, fy) = (
        mask.size.w as f32 / size.w as f32,
        mask.size.h as f32 / size.h as f32,
    );
    let values = (0..size.h)
        .flat_map(|j| (0..size.w).map(move |i| (i, j)))
        .map(|(i, j)| sample(mask, (i as f32 + 0.5) * fx, (j as f32 + 0.5) * fy))
        .collect();
    ModelMask { size, values }
}

const TWO_PASS_INPUT: u32 = 3;
const SUBJECT_AT_MASK_VALUE: f32 = 0.5;
const PAD: f32 = 0.1;
const PAD_TEXELS: f32 = 2.0;
const MIN_RESOLUTION_GAIN_FOR_A_SECOND_PASS: f32 = 1.2;
const MATTING_INPUT: u32 = 2;

pub fn model_of(p: &Params) -> String {
    match p.0.get("model") {
        Some(prism_core::ParamValue::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

#[cfg(test)]
pub(crate) fn unbaked(p: &Params) -> bool {
    !matches!(p.0.get("bitmap"), Some(prism_core::ParamValue::Blob(Some(_))))
}

#[cfg(test)]
pub(crate) fn bake_size(p: &Params, ctx: &Ctx) -> u32 {
    let Some(m) = ctx.tool_data::<MaskModels>() else {
        return FALLBACK_INPUT;
    };
    let size = (m.runner)
        .input_size(&model_of(p), Quality::of(p))
        .unwrap_or(FALLBACK_INPUT);
    let coarse = if m.refine.two_pass() {
        size * TWO_PASS_INPUT
    } else {
        size
    };
    let no_matting_model = m.runner.matting_models().is_empty();
    if m.refine.matting() && !no_matting_model {
        coarse
            .max(size * MATTING_INPUT)
    } else {
        coarse
    }
}

#[cfg(test)]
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
    let out_texel_input_px = (long / m as f32).max(iw.max(ih) / (TWO_PASS_INPUT * m) as f32);
    if iw.max(ih) / m as f32 / out_texel_input_px < MIN_RESOLUTION_GAIN_FOR_A_SECOND_PASS {
        return Ok(first);
    }
    let out = Size::new(((iw / out_texel_input_px).round() as u32).max(1), ((ih / out_texel_input_px).round() as u32).max(1));
    let (tx, ty) = (iw / out.w as f32, ih / out.h as f32);
    let span = |a: f32, b: f32, texel_px: f32| ((b - a) / texel_px).ceil() as u32;
    let (mut nx, mut ny) = (span(bbox[0], bbox[2], tx), span(bbox[1], bbox[3], ty));
    if nx >= ny {
        (nx, ny) = (m, ny.min(m));
    } else {
        (nx, ny) = (nx.min(m), m);
    }
    if nx > out.w || ny > out.h {
        return Ok(first);
    }
    let place = |a: f32, b: f32, texel_px: f32, n: u32, total: u32| {
        let center = (a + b) / 2.0 / texel_px;
        ((center - n as f32 / 2.0).round().max(0.0) as u32).min(total - n)
    };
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
    let ramp = |k: u32, n: u32, start: u32, total: u32| {
        let lo = if start == 0 { 1.0 } else { (k as f32 + 0.5) / BLEND };
        let hi = if start + n == total {
            1.0
        } else {
            ((n - k) as f32 - 0.5) / BLEND
        };
        lo.min(hi).clamp(0.0, 1.0)
    };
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

const BLEND: f32 = 4.0;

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
        PAD,
        PAD_TEXELS,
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

#[cfg(test)]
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
        assert!(unbaked(&p));
        p.set("bitmap", prism_core::ParamValue::Blob(None));
        assert!(unbaked(&p));
        let r = prism_core::params::BlobRef("00".into());
        p.set("bitmap", prism_core::ParamValue::Blob(Some(r)));
        assert!(!unbaked(&p));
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
                let texel_index = |x: u32, y: u32| (y * img.size.w + x) as f32;
                mask(img.size, texel_index)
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
