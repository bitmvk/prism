//! AI masks: `builtin.mask.subject` (Subject, and Background as the same layer inverted).
//!
//! A segmentation model runs once, in the tool's `bake`, over the image at the layer's
//! position, rendered near the model's input size ([`prism_core::tool::Callbacks::bake_size`]).
//! Its mask is frozen in the `bitmap` param as a u8 blob and is only recomputed when the
//! frontend calls [`prism_core::Engine::bake`] again (Redo mask). The tool's passes lift it
//! to render resolution guided by the photo (see `tools/mask/subject/common.wgsl`).
//!
//! The models themselves are the frontend's: it hands the engine a [`MaskModels`] through
//! [`prism_core::Engine::set_tool_data`], so this crate stays free of any inference runtime.

use prism_core::Params;
use prism_core::color::WorkingSpace;
use prism_core::geom::Size;
use prism_core::tool::{BakeCtx, Blob, BlobData, CpuImage, Ctx, ToolData};
use std::sync::Arc;

/// The subject mask tool.
pub const SUBJECT: &str = "builtin.mask.subject";

/// Input size asked for when no runner knows the model (the bake then fails anyway).
const FALLBACK_INPUT: u32 = 1024;

/// Furthest the upsampling reads from a pixel, in render px: `MAX_REACH` in `common.wgsl`
/// plus the quarter-texel spread of its guide samples (a texel is at most `MAX_REACH`).
const UPSAMPLE_REACH: u32 = 48 + 12 + 1;

/// The tool's `quality` param: which of a model's input sizes to run at.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Quality {
    Fast,
    Balanced,
    Best,
}

impl Quality {
    pub const ALL: [Quality; 3] = [Quality::Fast, Quality::Balanced, Quality::Best];

    /// The value of the tool's `quality` enum param.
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

/// A model's mask: `values` in 0..=1, row-major, `size` px, covering the whole input.
#[derive(Clone, Debug, PartialEq)]
pub struct ModelMask {
    pub size: Size,
    pub values: Vec<f32>,
}

/// Runs segmentation models for [`SUBJECT`] bakes.
pub trait MaskRunner: Send + Sync {
    /// Long edge, in px, of the input `model` takes at `quality`; `None` when the model is
    /// not installed.
    fn input_size(&self, model: &str, quality: Quality) -> Option<u32>;

    /// Runs `model` on `image` (linear RGBA in `working`). Blocks; called on the thread
    /// running [`prism_core::Engine::bake`].
    fn run(
        &self,
        model: &str,
        quality: Quality,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<ModelMask, String>;
}

/// The runner the engine's tool data holds for AI masks.
#[derive(Clone)]
pub struct MaskModels(pub Arc<dyn MaskRunner>);

/// The model id in a subject layer's params (empty: none chosen yet).
pub fn model_of(p: &Params) -> String {
    match p.0.get("model") {
        Some(prism_core::ParamValue::Text(t)) => t.clone(),
        _ => String::new(),
    }
}

pub(crate) fn bake_size(p: &Params, data: &ToolData) -> u32 {
    data.get::<MaskModels>()
        .and_then(|m| m.0.input_size(&model_of(p), Quality::of(p)))
        .unwrap_or(FALLBACK_INPUT)
}

pub(crate) fn bake(
    cx: BakeCtx,
) -> prism_core::tool::BoxFuture<Result<Vec<(String, Blob)>, String>> {
    Box::pin(async move {
        let model = model_of(&cx.params);
        if model.is_empty() {
            return Err("no model is chosen for this mask".into());
        }
        let runner = cx
            .ctx
            .tool_data::<MaskModels>()
            .ok_or("AI masks are not available here")?
            .clone();
        let mask = runner
            .0
            .run(&model, Quality::of(&cx.params), &cx.input, &cx.working)?;
        let n = mask.size.w as usize * mask.size.h as usize;
        if mask.values.len() != n || n == 0 {
            return Err(format!(
                "model `{model}` returned {} values for a {}×{} mask",
                mask.values.len(),
                mask.size.w,
                mask.size.h
            ));
        }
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

/// Px the passes read around each output px: the upsampling's reach, then the feather's
/// 3 sigma (1.5 radius).
pub(crate) fn halo(p: &Params, ctx: &Ctx) -> u32 {
    let feather = p.get::<f32>("feather").unwrap_or(0.0).max(0.0) * ctx.scale * 1.5;
    UPSAMPLE_REACH + feather.ceil() as u32 + 2
}
