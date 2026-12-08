//! The remote catalog of downloadable models.

use crate::manifest::Manifest;
use crate::{MlError, Result};
use serde::{Deserialize, Serialize};

/// Where the app reads the catalog.
pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/bitmvk/prism/main/models/catalog.json";

/// The catalog file: `{"version": 1, "models": [...]}`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub version: u32,
    pub models: Vec<CatalogEntry>,
}

/// A downloadable model: its manifest and where its model file is.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    #[serde(flatten)]
    pub manifest: Manifest,
    pub url: String,
    /// Hex sha256 of the file; a download that does not match is discarded.
    pub sha256: String,
    /// File size, shown before downloading.
    pub bytes: u64,
}

impl Catalog {
    /// Catalog versions this build reads.
    pub const VERSION: u32 = 1;

    /// Parses a catalog, keeping the entries this build can run: newer kinds, invalid
    /// manifests and other formats than this device's ([`crate::Format::runs_here`]) are left
    /// out, so an old app keeps working with a newer catalog.
    pub fn parse(json: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Raw {
            version: u32,
            models: Vec<serde_json::Value>,
        }
        let raw: Raw =
            serde_json::from_slice(json).map_err(|e| MlError::Manifest(e.to_string()))?;
        if raw.version != Self::VERSION {
            return Err(MlError::Manifest(format!(
                "catalog version {} (this app reads {})",
                raw.version,
                Self::VERSION
            )));
        }
        let models = raw
            .models
            .into_iter()
            .filter_map(|v| serde_json::from_value::<CatalogEntry>(v).ok())
            .filter(|e| e.manifest.validate().is_ok() && is_sha256(&e.sha256))
            .filter(|e| e.manifest.format.runs_here())
            .collect();
        Ok(Self {
            version: raw.version,
            models,
        })
    }

    /// Downloads and parses the catalog at `url`.
    pub fn fetch(url: &str) -> Result<Self> {
        Self::parse(&fetch(url, 4 << 20)?)
    }
}

/// Downloads `url` into memory, refusing a body over `limit` bytes. The app's one HTTP
/// client: the model catalog and the tool sources' indexes and packages come through here
/// (model files stream to disk, [`crate::ModelStore::install`]).
pub fn fetch(url: &str, limit: u64) -> Result<Vec<u8>> {
    let mut resp = ureq::get(url)
        .call()
        .map_err(|e| MlError::Http(e.to_string()))?;
    resp.body_mut()
        .with_config()
        .limit(limit)
        .read_to_vec()
        .map_err(|e| MlError::Http(e.to_string()))
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
