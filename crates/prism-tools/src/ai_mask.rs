use crate::matting::{MaskValues, Upsampled};
use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
pub use prism_core::host::MlMask;
use prism_core::host::{
    MattingChoice, Ml, MlChoice, MlKind, MlQuality, MlRequest, MlSettings, ModelId,
};
use prism_core::params::OptionKey;
use prism_core::tool::CpuImage;
use std::sync::Arc;

pub const SUBJECT: &str = "bitmvk.mask.subject";

pub trait MaskRunner: Send + Sync {
    fn input_size(&self, model: &ModelId, quality: MlQuality) -> Option<u32>;

    fn run(
        &self,
        model: &ModelId,
        quality: MlQuality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<MlMask, String>;

    fn subject_models(&self) -> Vec<ModelId> {
        Vec::new()
    }

    fn matting_models(&self) -> Vec<MattingModel> {
        Vec::new()
    }

    fn run_matting(
        &self,
        model: &ModelId,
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
    pub id: ModelId,
    pub tile: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct MattedTile {
    pub alpha: Vec<f32>,
    pub trimap: bool,
}

pub fn matting_for<'a>(
    models: &'a [MattingModel],
    preferred: Option<&ModelId>,
    size: Size,
) -> Option<&'a MattingModel> {
    let tiles: Vec<u32> = models.iter().map(|m| m.tile).collect();
    let fits = |m: &&MattingModel| crate::matting::tile_for(size, &[m.tile]).is_some();
    (models.iter().filter(fits))
        .find(|m| Some(&m.id) == preferred)
        .or_else(|| {
            let tile = crate::matting::tile_for(size, &tiles)?;
            models.iter().find(|m| m.tile == tile)
        })
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct InstalledModels {
    pub subject: Vec<ModelId>,
    pub matting: Vec<MattingModel>,
}

impl InstalledModels {
    fn listed_by(runner: &dyn MaskRunner) -> Self {
        Self {
            subject: runner.subject_models(),
            matting: runner.matting_models(),
        }
    }
}

#[derive(Clone)]
pub struct MaskModels {
    runner: Arc<dyn MaskRunner>,
    installed: InstalledModels,
    pub settings: MlSettings,
}

impl MaskModels {
    pub fn new(runner: Arc<dyn MaskRunner>) -> Self {
        let installed = InstalledModels::listed_by(&*runner);
        Self::listed(runner, installed)
    }

    pub fn listed(runner: Arc<dyn MaskRunner>, installed: InstalledModels) -> Self {
        Self {
            runner,
            installed,
            settings: MlSettings::default(),
        }
    }

    pub fn with_settings(self, settings: MlSettings) -> Self {
        Self { settings, ..self }
    }

    fn subject_model(&self, asked: Option<&ModelId>) -> Result<ModelId, String> {
        let installed = &self.installed.subject;
        if let Some(id) = asked {
            return match installed.contains(id) {
                true => Ok(id.clone()),
                false => Err(format!("subject model `{id}` is not installed")),
            };
        }
        let chosen = self
            .settings
            .subject_model
            .as_ref()
            .filter(|id| installed.contains(id));
        (chosen.or(installed.first()).cloned()).ok_or_else(|| "no subject model installed".into())
    }
}

impl Ml for MaskModels {
    fn models(&self, kind: MlKind) -> Vec<ModelId> {
        match kind {
            MlKind::Subject => self.installed.subject.clone(),
            MlKind::Matting => (self.installed.matting.iter())
                .map(|m| m.id.clone())
                .collect(),
        }
    }

    fn settings(&self) -> &MlSettings {
        &self.settings
    }

    fn choose(&self, request: &MlRequest, input: Size) -> Result<MlChoice, String> {
        let model = self.subject_model(request.model.as_ref())?;
        let matting = match &request.matting {
            None => MattingChoice::NotAsked,
            Some(stage) => {
                match matting_for(&self.installed.matting, stage.preferred.as_ref(), input) {
                    Some(fits) => MattingChoice::Runs(fits.id.clone()),
                    None => MattingChoice::Skipped(format!(
                        "no installed matting model fits a {}×{} input",
                        input.w, input.h
                    )),
                }
            }
        };
        Ok(MlChoice { model, matting })
    }

    fn run(
        &self,
        chosen: &MlChoice,
        request: &MlRequest,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<MlMask, String> {
        let model = &chosen.model;
        let run = |image: &CpuImage| -> Result<MlMask, String> {
            let mask = self.runner.run(model, request.quality, image, working)?;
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
        let mask = if request.second_pass {
            two_pass(image, run)?
        } else {
            run(image)?
        };
        match &chosen.matting {
            MattingChoice::Runs(id) => {
                let matting = (self.installed.matting.iter().find(|m| &m.id == id))
                    .ok_or_else(|| format!("matting model `{id}` is not installed"))?;
                refine_edges(image, working, mask, &*self.runner, matting)
            }
            MattingChoice::NotAsked | MattingChoice::Skipped(_) => Ok(mask),
        }
    }

    fn input_size(&self, request: &MlRequest, source: Size) -> Option<u32> {
        let model = self.subject_model(request.model.as_ref()).ok()?;
        let size = self.runner.input_size(&model, request.quality)?;
        let coarse = if request.second_pass {
            size * TWO_PASS_INPUT
        } else {
            size
        };
        let enough_for_matting = coarse.max(size * MATTING_INPUT);
        let matting_runs = request.matting.as_ref().is_some_and(|stage| {
            let input = shrunk_to_long_edge(source, enough_for_matting);
            matting_for(&self.installed.matting, stage.preferred.as_ref(), input).is_some()
        });
        Some(if matting_runs {
            enough_for_matting
        } else {
            coarse
        })
    }
}

fn shrunk_to_long_edge(size: Size, wanted: u32) -> Size {
    let long = size.long_edge();
    if long <= wanted {
        return size;
    }
    let shrunk = |edge: u32| (u64::from(edge) * u64::from(wanted) / u64::from(long)) as u32;
    Size::new(shrunk(size.w), shrunk(size.h))
}

const TWO_PASS_INPUT: u32 = 3;
const SUBJECT_AT_MASK_VALUE: f32 = 0.5;
const PAD: f32 = 0.1;
const PAD_TEXELS: f32 = 2.0;
const MIN_RESOLUTION_GAIN_FOR_A_SECOND_PASS: f32 = 1.2;
const MATTING_INPUT: u32 = 2;

pub fn model_param(model: Option<&ModelId>) -> prism_core::ParamValue {
    prism_core::ParamValue::Text(model.map(|m| m.as_str().to_string()).unwrap_or_default())
}

pub fn model_of(p: &Params) -> Option<ModelId> {
    match p.at(param_path!("model")) {
        Some(prism_core::ParamValue::Text(id)) => ModelId::try_from(id.clone()).ok(),
        _ => None,
    }
}

pub const DEFAULT_QUALITY: MlQuality = MlQuality::Balanced;

pub fn quality_of(p: &Params) -> MlQuality {
    p.at_as::<OptionKey>(param_path!("quality"))
        .and_then(|chosen| MlQuality::from_key(chosen.as_str()))
        .unwrap_or(DEFAULT_QUALITY)
}

fn two_pass(
    input: &CpuImage,
    run: impl Fn(&CpuImage) -> Result<MlMask, String>,
) -> Result<MlMask, String> {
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
    let out = Size::new(
        ((iw / out_texel_input_px).round() as u32).max(1),
        ((ih / out_texel_input_px).round() as u32).max(1),
    );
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
        let lo = if start == 0 {
            1.0
        } else {
            (k as f32 + 0.5) / BLEND
        };
        let hi = if start + n == total {
            1.0
        } else {
            ((n - k) as f32 - 0.5) / BLEND
        };
        lo.min(hi).clamp(0.0, 1.0)
    };
    let first_values = MaskValues {
        values: &first.values,
        size: first.size,
    };
    let mut values = Vec::with_capacity(out.w as usize * out.h as usize);
    for j in 0..out.h {
        for i in 0..out.w {
            let a = first_values.sample((i as f32 + 0.5) * fx, (j as f32 + 0.5) * fy);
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
    Ok(MlMask { size: out, values })
}

fn refine_edges(
    input: &CpuImage,
    working: &WorkingSpace,
    coarse: MlMask,
    runner: &dyn MaskRunner,
    model: &MattingModel,
) -> Result<MlMask, String> {
    let tile = model.tile;
    let size = input.size;
    let upsampled = Upsampled {
        coarse: MaskValues {
            values: &coarse.values,
            size: coarse.size,
        },
        size,
    };
    let side = tile as usize;
    let mut crop = CpuImage {
        size: Size::new(tile, tile),
        data: Vec::with_capacity(side * side),
    };
    let values = crate::matting::matte(&upsampled, tile, |t| {
        let w = size.w as usize;
        crop.data.clear();
        for y in t.y..t.y + t.size {
            let row = y as usize * w + t.x as usize;
            crop.data
                .extend_from_slice(&input.data[row..row + t.size as usize]);
        }
        let mut out = runner.run_matting(&model.id, &crop, working, t.dist)?;
        if !out.trimap {
            crate::matting::guard(&mut out.alpha, t.coarse);
        }
        Ok(out.alpha)
    })?;
    Ok(MlMask { size, values })
}

const BLEND: f32 = 4.0;

fn subject_box(mask: &MlMask, input: Size) -> Option<[f32; 4]> {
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
    let (pad, pad_texels) = (PAD, PAD_TEXELS);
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

#[cfg(test)]
mod tests {
    use super::*;

    fn mask(size: Size, f: impl Fn(u32, u32) -> f32) -> MlMask {
        let values = (0..size.h)
            .flat_map(|y| (0..size.w).map(move |x| (x, y)))
            .map(|(x, y)| f(x, y))
            .collect();
        MlMask { size, values }
    }

    fn flat(size: Size) -> CpuImage {
        CpuImage {
            size,
            data: vec![[0.5; 4]; (size.w * size.h) as usize],
        }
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
