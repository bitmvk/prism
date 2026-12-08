//! Model-driven inference for AI masks.
//!
//! A model is a folder holding its model file and `manifest.json` (a [`Manifest`]): an ONNX
//! file run by ONNX Runtime on desktop, a LiteRT `.tflite` run on the CPU, GPU or NPU
//! ([`litert::Accelerator`]) on Android. The manifest says everything the generic runner
//! needs: which input to feed at what size, the colour normalisation, and how to turn the
//! output into a 0..1 mask. Adding a model is a catalog entry; code is only needed for a
//! model the manifest cannot describe.
//!
//! - [`Catalog`]: the remote list of downloadable models (manifest + URL + sha256).
//! - [`ModelStore`]: the installed models on disk; installs (downloads checked against the
//!   catalog's sha256), removes, and runs them. It is the
//!   [`prism_tools::ai_mask::MaskRunner`] the editor hands the engine.

pub mod bench;
mod catalog;
mod image;
pub mod litert;
mod manifest;
#[cfg(not(target_os = "android"))]
mod runtime;
mod store;

pub use catalog::{CATALOG_URL, Catalog, CatalogEntry, fetch};
pub use litert::Accelerator;
pub use manifest::{
    Activation, Aspect, Device, Format, InputSpec, Kind, Layout, MATTING_DIST, MATTING_IMAGE,
    Manifest, Normalize, OutputSpec, RunsOn,
};
pub use store::{Installed, ModelStore, Progress, free_bytes};

/// What can go wrong loading, installing or running a model.
#[derive(Debug, thiserror::Error)]
pub enum MlError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the download failed: {0}")]
    Http(String),
    #[error("the downloaded file is damaged (its checksum does not match)")]
    Checksum,
    #[error("not enough space on this device: it needs {need_mb} MB, {free_mb} MB is free")]
    NoSpace { need_mb: u64, free_mb: u64 },
    #[error("the download was cancelled")]
    Cancelled,
    #[error("model `{0}` is not installed")]
    NotInstalled(String),
    #[error("bad manifest: {0}")]
    Manifest(String),
    #[error("the model failed to run: {0}")]
    Runtime(String),
}

#[cfg(not(target_os = "android"))]
impl From<ort::Error> for MlError {
    fn from(e: ort::Error) -> Self {
        Self::Runtime(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MlError>;
