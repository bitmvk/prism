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
            .filter_map(entry_this_build_can_run_so_old_apps_survive_newer_catalogs)
            .collect();
        Ok(Self {
            version: raw.version,
            models,
        })
    }

    pub fn fetch(url: &str) -> Result<Self> {
        let mut resp = ureq::get(url)
            .call()
            .map_err(|e| MlError::Http(e.to_string()))?;
        let body = resp
            .body_mut()
            .with_config()
            .limit(MAX_CATALOG_BYTES)
            .read_to_vec()
            .map_err(|e| MlError::Http(e.to_string()))?;
        Self::parse(&body)
    }
}

const MAX_CATALOG_BYTES: u64 = 4 << 20;

fn entry_this_build_can_run_so_old_apps_survive_newer_catalogs(
    raw: serde_json::Value,
) -> Option<CatalogEntry> {
    let entry = serde_json::from_value::<CatalogEntry>(raw).ok()?;
    let valid = entry.manifest.validate().is_ok() && is_sha256(&entry.sha256);
    (valid && entry.manifest.format.runs_here()).then_some(entry)
}

fn is_sha256(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())
}
