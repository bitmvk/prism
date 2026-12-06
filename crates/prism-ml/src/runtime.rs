//! Loading ONNX Runtime. Desktop links it; Android loads `libonnxruntime.so` from the APK.

use crate::{MlError, Result};
use std::sync::OnceLock;

/// The process's ONNX Runtime environment, set up on first use.
pub(crate) fn env() -> Result<&'static ort::environment::Environment> {
    static ENV: OnceLock<std::result::Result<ort::environment::Environment, String>> =
        OnceLock::new();
    ENV.get_or_init(|| {
        #[cfg(target_os = "android")]
        let b = ort::init_from("libonnxruntime.so").map_err(|e| e.to_string())?;
        #[cfg(not(target_os = "android"))]
        let b = ort::init();
        b.with_name("prism").build().map_err(|e| e.to_string())
    })
    .as_ref()
    .map_err(|e| MlError::Runtime(e.clone()))
}
