pub mod bench;
mod catalog;
mod http;
mod image;
pub mod litert;
mod manifest;
#[cfg(not(target_os = "android"))]
mod runtime;
mod store;

pub use catalog::{CATALOG_URL, Catalog, CatalogEntry, fetch};
pub use litert::{Accelerator, Target};
pub use manifest::{
    Activation, Aspect, Device, Format, InputSpec, Kind, Layout, MATTING_DIST, MATTING_IMAGE,
    Manifest, ModelFile, Normalize, OutputSpec, RunsOn,
};
use prism_core::host::ModelId;
pub use store::{
    Installed, ModelStore, Progress, cancel_now, free_bytes, is_cancelled, mask_models_in,
    matting_files_gpu_ones_first,
};

#[derive(Debug, thiserror::Error)]
pub enum MlError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the download failed: {0}")]
    Http(String),
    #[error("the downloaded file is damaged (its checksum does not match)")]
    Checksum,
    #[error("the downloaded file is damaged (it is larger than listed)")]
    LargerThanListed,
    #[error("not enough space on this device: it needs {need_mb} MB, {free_mb} MB is free")]
    NoSpace { need_mb: u64, free_mb: u64 },
    #[error("the download was cancelled")]
    Cancelled,
    #[error("model `{0}` is not installed")]
    NotInstalled(ModelId),
    #[error("bad manifest: {0}")]
    Manifest(String),
    #[error("the model failed to run: {0}")]
    Runtime(String),
}

#[derive(Debug, thiserror::Error)]
pub enum InstallError {
    #[error("{0}")]
    BeforeTheInstalledModelWasTouched(MlError),
    #[error("{0}")]
    AfterTheInstalledModelWasRemoved(MlError),
}

impl InstallError {
    pub fn cause(&self) -> &MlError {
        match self {
            Self::BeforeTheInstalledModelWasTouched(e)
            | Self::AfterTheInstalledModelWasRemoved(e) => e,
        }
    }

    pub fn removed_the_installed_model(&self) -> bool {
        matches!(self, Self::AfterTheInstalledModelWasRemoved(_))
    }
}

impl From<InstallError> for MlError {
    fn from(e: InstallError) -> Self {
        match e {
            InstallError::BeforeTheInstalledModelWasTouched(e)
            | InstallError::AfterTheInstalledModelWasRemoved(e) => e,
        }
    }
}

#[cfg(not(target_os = "android"))]
impl From<ort::Error> for MlError {
    fn from(e: ort::Error) -> Self {
        Self::Runtime(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MlError>;
