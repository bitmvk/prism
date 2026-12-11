use crate::color::WorkingSpace;
use crate::geom::Size;
use crate::io::LensInfo;
use crate::tool::CpuImage;
use std::sync::Arc;

pub trait Ml: Send + Sync {
    fn models(&self, kind: MlKind) -> Vec<String>;

    fn subject(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: MlQuality,
        model: Option<&str>,
    ) -> Result<Vec<f32>, String>;

    fn matting(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        coarse_size: Size,
        coarse: &[f32],
        model: Option<&str>,
    ) -> Result<Vec<f32>, String>;

    fn refined(
        &self,
        image: &CpuImage,
        working: &WorkingSpace,
        quality: MlQuality,
        model: Option<&str>,
    ) -> Result<(Size, Vec<f32>), String>;

    fn input_size(&self, quality: MlQuality, model: Option<&str>, refine: bool) -> Option<u32>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MlKind {
    Subject,
    Matting,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MlQuality {
    Fast,
    Balanced,
    Best,
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensProfile {
    pub lens: String,
    pub k: [f32; 3],
    pub imported: bool,
}

pub trait LensProfiles: Send + Sync {
    fn profile(&self, lens: &LensInfo) -> Option<LensProfile>;
}

#[derive(Clone, Default)]
pub struct HostData {
    ml: Option<Arc<dyn Ml>>,
    lens_profiles: Option<Arc<dyn LensProfiles>>,
    generation: u64,
}

impl HostData {
    pub fn ml(&self) -> Option<&Arc<dyn Ml>> {
        self.ml.as_ref()
    }

    pub fn lens_profiles(&self) -> Option<&dyn LensProfiles> {
        self.lens_profiles.as_deref()
    }

    pub fn with_ml(&self, ml: Option<Arc<dyn Ml>>) -> Self {
        Self { ml, lens_profiles: self.lens_profiles.clone(), generation: self.generation + 1 }
    }

    pub fn with_lens_profiles(&self, lens_profiles: Option<Arc<dyn LensProfiles>>) -> Self {
        Self { ml: self.ml.clone(), lens_profiles, generation: self.generation + 1 }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn is_empty(&self) -> bool {
        self.ml.is_none() && self.lens_profiles.is_none()
    }
}

impl PartialEq for HostData {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation || self.is_empty() && other.is_empty()
    }
}

impl std::fmt::Debug for HostData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HostData(ml: {}, lens profiles: {}, generation {})",
            self.ml.is_some(),
            self.lens_profiles.is_some(),
            self.generation
        )
    }
}
