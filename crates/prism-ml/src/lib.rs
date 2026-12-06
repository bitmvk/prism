//! Model-driven inference for AI masks.
//!
//! A model is a folder holding `model.onnx` and `manifest.json` (a [`Manifest`]). The
//! manifest says everything the generic runner needs: which input to feed at what size,
//! the colour normalisation, and how to turn the output into a 0..1 mask. Adding a model
//! is a catalog entry; code is only needed for a model the manifest cannot describe.
//!
//! - [`Catalog`]: the remote list of downloadable models (manifest + URL + sha256).
//! - [`ModelStore`]: the installed models on disk; installs (downloads checked against the
//!   catalog's sha256), removes, and runs them. It is the
//!   [`prism_tools::ai_mask::MaskRunner`] the editor hands the engine.

mod catalog;
mod image;
mod manifest;
mod runtime;
mod store;

pub use catalog::{CATALOG_URL, Catalog, CatalogEntry};
pub use manifest::{Activation, Aspect, InputSpec, Kind, Layout, Manifest, Normalize, OutputSpec};
pub use store::{Installed, ModelStore, Progress};

/// What can go wrong loading, installing or running a model.
#[derive(Debug, thiserror::Error)]
pub enum MlError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the download failed: {0}")]
    Http(String),
    #[error("the downloaded file is damaged (its checksum does not match)")]
    Checksum,
    #[error("the download was cancelled")]
    Cancelled,
    #[error("model `{0}` is not installed")]
    NotInstalled(String),
    #[error("bad manifest: {0}")]
    Manifest(String),
    #[error("the model failed to run: {0}")]
    Runtime(String),
}

impl From<ort::Error> for MlError {
    fn from(e: ort::Error) -> Self {
        Self::Runtime(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, MlError>;
