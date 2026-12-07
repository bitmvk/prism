//! A model's manifest: what the generic runner needs to feed it and read its mask.

use crate::litert::Accelerator;
use crate::{MlError, Result};
use serde::{Deserialize, Serialize};

/// Describes one model. Saved as `manifest.json` next to the model file, and the body of a
/// catalog entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    /// Stable id saved in edit records (`isnet-general`).
    pub id: String,
    /// Shown in Settings and in a mask's settings.
    pub name: String,
    pub kind: Kind,
    /// The model file's format. The same model may have a catalog entry per format (same
    /// id); each device keeps the entries in the format it runs ([`Format::runs_here`]).
    #[serde(default, skip_serializing_if = "Format::is_onnx")]
    pub format: Format,
    /// Where a `.tflite` runs. Each file has its own: a 16-bit file suits the GPU, an
    /// 8-bit one only the NPU.
    #[serde(default, skip_serializing_if = "RunsOn::is_gpu")]
    pub runs_on: RunsOn,
    /// One line for Settings (speed, quality, size).
    #[serde(default)]
    pub description: String,
    /// SPDX id or a short name, shown in Settings.
    #[serde(default)]
    pub license: String,
    pub input: InputSpec,
    pub output: OutputSpec,
}

/// What a model makes; which add-layer entries offer it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// The salient subject (Subject, and Background inverted).
    Subject,
    /// Alpha matting (FBA): refines a mask's edge, offered only as edge refinement, never
    /// as a mask's model. A `.tflite` taking fixed-size tiles: `input.sizes` holds the one
    /// tile size T; it has two inputs, `image` (the input spec's, `[1, 3, T, T]`, RGB 0..1
    /// then `mean` / `std`) and [`MATTING_DIST`] (`[1, 2, T, T]`, distances to the nearest
    /// sure background and foreground), and alpha is `output.channel` of its output.
    Matting,
}

/// A matting model's distance-map input ([`Kind::Matting`]).
pub const MATTING_DIST: &str = "dist";
/// A matting model's photo input when its manifest names none.
pub const MATTING_IMAGE: &str = "image";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpec {
    /// The input tensor's name; the first input when absent.
    #[serde(default)]
    pub name: Option<String>,
    /// Input sizes the model runs at, in px (the long edge with [`Aspect::Keep`]). A
    /// fixed-size model lists one; quality picks among several.
    pub sizes: Vec<u32>,
    #[serde(default)]
    pub aspect: Aspect,
    #[serde(default)]
    pub layout: Layout,
    /// Per-channel `(x - mean) / std`, applied to sRGB values in 0..1 (or 0..255 with
    /// `scale = 255`).
    #[serde(default = "zeros")]
    pub mean: [f32; 3],
    #[serde(default = "ones")]
    pub std: [f32; 3],
    /// What 1.0 (white) is before `mean` / `std`: 1 or 255.
    #[serde(default = "one")]
    pub scale: f32,
}

/// A model file's format, and the runtime that runs it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    /// ONNX, run by ONNX Runtime (desktop).
    #[default]
    Onnx,
    /// LiteRT's `.tflite`, run on the CPU, GPU or NPU (Android).
    Tflite,
}

impl Format {
    /// The format this build runs its models in.
    pub const NATIVE: Format = if cfg!(target_os = "android") {
        Format::Tflite
    } else {
        Format::Onnx
    };

    pub fn runs_here(self) -> bool {
        self == Self::NATIVE
    }

    /// The model file's name in an installed model's folder.
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Onnx => "model.onnx",
            Self::Tflite => "model.tflite",
        }
    }

    fn is_onnx(&self) -> bool {
        *self == Self::Onnx
    }
}

/// Where a `.tflite` model runs ([`Manifest::runs_on`]); ONNX models run on the CPU.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunsOn {
    /// The GPU, or the CPU where the GPU can't load it (an NPU too, if the user turns it
    /// on: [`Manifest::targets_on`]).
    #[default]
    Gpu,
    /// The NPU only, and only one that runs 16-bit activations
    /// ([`crate::litert::npu_runs_a16w8`]): an 8-bit file takes minutes on the CPU, and
    /// other NPUs got its mask wrong.
    Npu,
}

impl RunsOn {
    fn is_gpu(&self) -> bool {
        *self == Self::Gpu
    }
}

/// How the photo is fitted to the input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Aspect {
    /// Squeezed into `size × size` (most segmentation models).
    #[default]
    Stretch,
    /// Long edge `size`, short edge rounded to a multiple of `multiple` (dynamic-shape
    /// models).
    Keep { multiple: u32 },
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Nchw,
    Nhwc,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OutputSpec {
    /// The output tensor's name; `index` when absent.
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub index: usize,
    /// Channel holding the mask, for outputs with more than one.
    #[serde(default)]
    pub channel: usize,
    #[serde(default)]
    pub activation: Activation,
    #[serde(default)]
    pub normalize: Normalize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Activation {
    /// The output is already 0..1.
    #[default]
    None,
    /// The output is logits.
    Sigmoid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Normalize {
    #[default]
    None,
    /// Stretched so the lowest value is 0 and the highest 1 (IS-Net's reference code).
    MinMax,
}

fn zeros() -> [f32; 3] {
    [0.0; 3]
}
fn ones() -> [f32; 3] {
    [1.0; 3]
}
fn one() -> f32 {
    1.0
}

/// What a device offers to run models on ([`Manifest::targets_on`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    /// The model format this build runs ([`Format::NATIVE`]).
    pub format: Format,
    /// It has an NPU this app can dispatch to ([`crate::litert::npu_available`]).
    pub npu: bool,
    /// That NPU runs 8-bit files right ([`crate::litert::npu_runs_a16w8`]).
    pub npu_a16w8: bool,
}

impl Device {
    /// This device.
    pub fn here() -> Self {
        Self {
            format: Format::NATIVE,
            npu: crate::litert::npu_available(),
            npu_a16w8: crate::litert::npu_runs_a16w8(),
        }
    }
}

impl Manifest {
    /// Whether this device can run the model: it has a target for it ([`Self::targets`]).
    pub fn can_run(&self) -> bool {
        !self.targets().is_empty()
    }

    /// [`Self::targets_on`] this device.
    pub fn targets(&self) -> Vec<(Accelerator, bool)> {
        self.targets_on(Device::here())
    }

    /// Where the model file can run on `d`, in the order tried by default, each with whether
    /// it is on by default; empty when it can't run there. An ONNX file runs on the CPU; a
    /// GPU `.tflite` on the GPU, then the CPU, and (off) on an NPU; an NPU `.tflite` only on
    /// an NPU that runs 8-bit files.
    pub fn targets_on(&self, d: Device) -> Vec<(Accelerator, bool)> {
        use Accelerator::*;
        if self.format != d.format {
            return Vec::new();
        }
        match (self.format, self.runs_on) {
            (_, RunsOn::Npu) if d.npu_a16w8 => vec![(Npu, true)],
            (_, RunsOn::Npu) => Vec::new(),
            (Format::Onnx, RunsOn::Gpu) => vec![(Cpu, true)],
            (Format::Tflite, RunsOn::Gpu) => {
                let mut t = vec![(Gpu, true), (Cpu, true)];
                if d.npu {
                    t.push((Npu, false));
                }
                t
            }
        }
    }

    /// Names the model file (not just the model): its id, format and where it runs. The
    /// app keeps per-file preferences under it.
    pub fn file_key(&self) -> String {
        let format = match self.format {
            Format::Onnx => "onnx",
            Format::Tflite => "tflite",
        };
        let runs_on = match self.runs_on {
            RunsOn::Gpu => "gpu",
            RunsOn::Npu => "npu",
        };
        format!("{}:{format}:{runs_on}", self.id)
    }

    /// Rejects manifests the runner cannot follow.
    pub fn validate(&self) -> Result<()> {
        let bad = |m: &str| Err(MlError::Manifest(format!("`{}`: {m}", self.id)));
        let id_ok = !self.id.is_empty()
            && self
                .id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        if !id_ok {
            return bad("ids use letters, digits, `.`, `-` and `_`");
        }
        if self.input.sizes.is_empty() || self.input.sizes.iter().any(|s| !(32..=4096).contains(s))
        {
            return bad("input sizes must be 32..=4096 px");
        }
        if let Aspect::Keep { multiple } = self.input.aspect
            && !(1..=256).contains(&multiple)
        {
            return bad("`multiple` must be 1..=256");
        }
        if self.input.std.iter().any(|s| *s == 0.0 || !s.is_finite()) || self.input.scale <= 0.0 {
            return bad("`std` and `scale` must be non-zero");
        }
        if self.kind == Kind::Matting
            && (self.input.sizes.len() != 1
                || self.format != Format::Tflite
                || self.input.layout != Layout::Nchw)
        {
            return bad("a matting model is an NCHW `.tflite` with one tile size");
        }
        Ok(())
    }

    /// The input size for `quality`: the smallest, middle or largest of `sizes`.
    pub fn size_for(&self, quality: prism_tools::ai_mask::Quality) -> u32 {
        use prism_tools::ai_mask::Quality as Q;
        let mut s = self.input.sizes.clone();
        s.sort_unstable();
        match quality {
            Q::Fast => s[0],
            Q::Balanced => s[(s.len() - 1) / 2],
            Q::Best => s[s.len() - 1],
        }
    }

    /// Whether quality changes anything (the model takes more than one size).
    pub fn has_quality(&self) -> bool {
        self.input.sizes.len() > 1
    }
}
