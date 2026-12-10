use crate::{MlError, Result};
use std::sync::OnceLock;

pub(crate) fn env() -> Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<std::result::Result<ort::environment::Environment, String>> =
        OnceLock::new();
    ENV.get_or_init(|| {
        ort::init()
            .with_name("prism")
            .build()
            .map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| MlError::Runtime(e.clone()))
}
