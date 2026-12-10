use crate::manifest::Manifest;
use crate::{MlError, Result};
use serde::{Deserialize, Serialize};

pub const CATALOG_URL: &str =
    "https://raw.githubusercontent.com/bitmvk/prism/main/models/catalog.json";

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalog {
    pub version: u32,
    pub models: Vec<CatalogEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CatalogEntry {
    #[serde(flatten)]
    pub manifest: Manifest,
    pub url: String,
    pub sha256: String,
    pub bytes: u64,
}

impl Catalog {
    pub const VERSION: u32 = 1;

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
            .filter_map(runnable_entry)
            .collect();
        Ok(Self {
            version: raw.version,
            models,
        })
    }

    pub fn fetch(url: &str) -> Result<Self> {
        Self::parse(&fetch(url, MAX_CATALOG_BYTES)?)
    }
}

const MAX_CATALOG_BYTES: u64 = 4 << 20;

fn runnable_entry(
    raw: serde_json::Value,
) -> Option<CatalogEntry> {
    let entry = serde_json::from_value::<CatalogEntry>(raw).ok()?;
    let valid = entry.manifest.validate().is_ok() && is_sha256(&entry.sha256);
    (valid && entry.manifest.format.runs_here()).then_some(entry)
}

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
