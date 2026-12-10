use crate::litert::Accelerator;
use crate::{MlError, Result};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default, skip_serializing_if = "Format::is_onnx")]
    pub format: Format,
    #[serde(default, skip_serializing_if = "RunsOn::is_gpu")]
    pub runs_on: RunsOn,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub license: String,
    pub input: InputSpec,
    pub output: OutputSpec,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Subject,
    Matting,
}

pub const MATTING_DIST: &str = "dist";
pub const MATTING_IMAGE: &str = "image";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct InputSpec {
    #[serde(default)]
    pub name: Option<String>,
    pub sizes: Vec<u32>,
    #[serde(default)]
    pub aspect: Aspect,
    #[serde(default)]
    pub layout: Layout,
    #[serde(default = "zeros")]
    pub mean: [f32; 3],
    #[serde(default = "ones")]
    pub std: [f32; 3],
    #[serde(default = "one")]
    pub scale: f32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Format {
    #[default]
    Onnx,
    Tflite,
}

impl Format {
    pub const NATIVE: Format = if cfg!(target_os = "android") {
        Format::Tflite
    } else {
        Format::Onnx
    };

    pub fn runs_here(self) -> bool {
        self == Self::NATIVE
    }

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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunsOn {
    #[default]
    Gpu,
    Npu,
}

impl RunsOn {
    fn is_gpu(&self) -> bool {
        *self == Self::Gpu
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", tag = "type")]
pub enum Aspect {
    #[default]
    Stretch,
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
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub index: usize,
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
    #[default]
    None,
    Sigmoid,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Normalize {
    #[default]
    None,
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

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Device {
    pub format: Format,
    pub npu: bool,
    pub npu_a16w8: bool,
}

impl Device {
    pub fn here() -> Self {
        Self {
            format: Format::NATIVE,
            npu: crate::litert::npu_available(),
            npu_a16w8: crate::litert::npu_runs_a16w8(),
        }
    }
}

fn eight_bit_file_targets(d: Device) -> Vec<(Accelerator, bool)> {
    let cpu_takes_minutes_and_other_npus_get_the_mask_wrong = !d.npu_a16w8;
    if cpu_takes_minutes_and_other_npus_get_the_mask_wrong {
        Vec::new()
    } else {
        vec![(Accelerator::Npu, true)]
    }
}

impl Manifest {
    pub fn can_run(&self) -> bool {
        !self.targets().is_empty()
    }

    pub fn targets(&self) -> Vec<(Accelerator, bool)> {
        self.targets_on(Device::here())
    }

    pub fn targets_on(&self, d: Device) -> Vec<(Accelerator, bool)> {
        use Accelerator::*;
        if self.format != d.format {
            return Vec::new();
        }
        match (self.format, self.runs_on) {
            (_, RunsOn::Npu) => eight_bit_file_targets(d),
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

    pub fn has_quality(&self) -> bool {
        self.input.sizes.len() > 1
    }
}
