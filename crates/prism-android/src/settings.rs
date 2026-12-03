//! App preferences: how the app behaves, kept across launches in the app's private storage
//! ([`crate::app_data`]) and never part of a photo's edit. A plain struct with defaults: a
//! field missing from the stored file (an older app, or a file that can't be read) takes its
//! default. Changed on the Settings screen ([`crate::library_ui::settings_view`]).

use crate::{State, ToastKind};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Settings {
    /// What a one-finger drag on the photo does while a tool with sliders is open.
    pub(crate) photo_drag: PhotoDrag,
    /// JPEG quality of exports.
    pub(crate) export_quality: ExportQuality,
    /// A raw photo opened for the first time (no saved edits) starts with Vignette Correction
    /// on.
    pub(crate) raw_vignette_correction: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            photo_drag: PhotoDrag::default(),
            export_quality: ExportQuality::default(),
            raw_vignette_correction: true,
        }
    }
}

/// What a one-finger drag on the photo does while a tool with sliders is open.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PhotoDrag {
    /// Always adjusts (vertical picks a slider, horizontal changes it); two fingers pan.
    #[default]
    Adjust,
    /// Adjusts only at fit; once zoomed in, one finger pans.
    AdjustWhenNotZoomed,
}

impl PhotoDrag {
    pub(crate) const ALL: [PhotoDrag; 2] = [Self::Adjust, Self::AdjustWhenNotZoomed];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Adjust => "Always adjust",
            Self::AdjustWhenNotZoomed => "Only when not zoomed",
        }
    }
}

/// JPEG quality of exports.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ExportQuality {
    /// Quality 80: smaller files.
    Smaller,
    /// Quality 92 (what exports used before this setting).
    #[default]
    High,
    /// Quality 100.
    Maximum,
}

impl ExportQuality {
    pub(crate) const ALL: [ExportQuality; 3] = [Self::Smaller, Self::High, Self::Maximum];

    /// The JPEG encoder's quality, 1–100.
    pub(crate) fn jpeg_quality(self) -> u8 {
        match self {
            Self::Smaller => 80,
            Self::High => 92,
            Self::Maximum => 100,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Smaller => "Smaller",
            Self::High => "High",
            Self::Maximum => "Maximum",
        }
    }
}

/// Stores `s.settings`. A failure is shown; the settings still apply until the app closes.
pub(crate) fn save(s: &mut State) {
    if let Err(e) = s.app_data.save_settings(&s.settings) {
        s.show_toast(format!("Couldn't save settings: {e}"), ToastKind::Error);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_fields_take_their_defaults() {
        let s: Settings = serde_json::from_str(r#"{"export_quality":"maximum"}"#).unwrap();
        assert_eq!(s.export_quality, ExportQuality::Maximum);
        assert_eq!(s.photo_drag, PhotoDrag::Adjust);
        assert!(s.raw_vignette_correction);
    }
}
