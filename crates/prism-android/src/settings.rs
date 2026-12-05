//! App preferences: how the app behaves, kept across launches in the app's private storage
//! ([`crate::app_data`]) and never part of a photo's edit. A plain struct with defaults, each
//! field stored under its own key: a field missing or unreadable (an older or newer app) takes
//! its default without touching the others. A new field needs its key in [`Settings::load`]
//! and [`Settings::store`]. Changed on the Settings screen
//! ([`crate::library_ui::settings_view`]) and, for the pins, the tool row.

use crate::{State, ToastKind};
use rune::prefs::{Prefs, PrefsError};
use serde::{Deserialize, Serialize};

/// Stored keys, one per field.
pub(crate) const PHOTO_DRAG: &str = "settings.photo_drag";
const PINNED_TOOLS: &str = "settings.pinned_tools";
const EXPORT_QUALITY: &str = "settings.export_quality";
const RAW_VIGNETTE_CORRECTION: &str = "settings.raw_vignette_correction";
const REEDITABLE_EXPORT: &str = "settings.reeditable_export";
const KEEP_LOCATION: &str = "settings.keep_location";
const UNAPPLIED_GUIDES: &str = "settings.unapplied_guides";

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// What a one-finger drag on the photo does while a tool with sliders is open.
    pub(crate) photo_drag: PhotoDrag,
    /// The tool row's pinned cells, in order: tool ids, or the Masks cell's id. `None` until
    /// the user changes them: the row then shows [`crate::tool_row::DEFAULT_PINS`].
    pub(crate) pinned_tools: Option<Vec<String>>,
    /// JPEG quality of exports.
    pub(crate) export_quality: ExportQuality,
    /// A raw photo opened for the first time (no saved edits) starts with Vignette Correction
    /// on.
    pub(crate) raw_vignette_correction: bool,
    /// Non-destructive export: exported JPEGs carry their edits and original (or a link to a
    /// raw original), so Prism opens them again with the edits ([`crate::nd_export`]).
    pub(crate) reeditable_export: bool,
    /// Exports keep the original's GPS position in their own EXIF. It does not touch the
    /// original a self-contained re-editable export embeds: that stays byte for byte the
    /// user's file, GPS included.
    pub(crate) keep_location: bool,
    /// What leaving the Guided panel does with guides added or moved since its last Done
    /// ([`crate::pending_guides`]).
    pub(crate) unapplied_guides: UnappliedGuides,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            photo_drag: PhotoDrag::default(),
            pinned_tools: None,
            export_quality: ExportQuality::default(),
            raw_vignette_correction: true,
            reeditable_export: false,
            keep_location: false,
            unapplied_guides: UnappliedGuides::default(),
        }
    }
}

impl Settings {
    /// The stored settings; defaults for each field missing or unreadable.
    pub(crate) fn load(p: &Prefs) -> Self {
        let d = Self::default();
        Self {
            photo_drag: p.get(PHOTO_DRAG).unwrap_or(d.photo_drag),
            pinned_tools: p.get(PINNED_TOOLS),
            export_quality: p.get(EXPORT_QUALITY).unwrap_or(d.export_quality),
            raw_vignette_correction: p
                .get(RAW_VIGNETTE_CORRECTION)
                .unwrap_or(d.raw_vignette_correction),
            reeditable_export: p.get(REEDITABLE_EXPORT).unwrap_or(d.reeditable_export),
            keep_location: p.get(KEEP_LOCATION).unwrap_or(d.keep_location),
            unapplied_guides: p.get(UNAPPLIED_GUIDES).unwrap_or(d.unapplied_guides),
        }
    }

    /// Stores the fields that differ from the stored ones, so a value this app can't read (it
    /// loaded as the default) is kept until that setting is changed here.
    pub(crate) fn store(&self, p: &mut Prefs) -> Result<(), PrefsError> {
        let stored = Self::load(p);
        if self.photo_drag != stored.photo_drag {
            p.set(PHOTO_DRAG, &self.photo_drag)?;
        }
        if self.export_quality != stored.export_quality {
            p.set(EXPORT_QUALITY, &self.export_quality)?;
        }
        if self.raw_vignette_correction != stored.raw_vignette_correction {
            p.set(RAW_VIGNETTE_CORRECTION, &self.raw_vignette_correction)?;
        }
        if self.reeditable_export != stored.reeditable_export {
            p.set(REEDITABLE_EXPORT, &self.reeditable_export)?;
        }
        if self.keep_location != stored.keep_location {
            p.set(KEEP_LOCATION, &self.keep_location)?;
        }
        if self.unapplied_guides != stored.unapplied_guides {
            p.set(UNAPPLIED_GUIDES, &self.unapplied_guides)?;
        }
        if self.pinned_tools != stored.pinned_tools {
            match &self.pinned_tools {
                Some(pins) => p.set(PINNED_TOOLS, pins)?,
                None => p.remove(PINNED_TOOLS)?,
            }
        }
        Ok(())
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

/// What leaving the Guided panel does with guides not applied with Done yet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnappliedGuides {
    /// Asks: Apply, Discard or Cancel, with "Remember my choice".
    #[default]
    Ask,
    /// Applies them, as Done would.
    Apply,
    /// Discards them: the guides stay as they were at the last Done.
    Discard,
}

impl UnappliedGuides {
    pub(crate) const ALL: [UnappliedGuides; 3] = [Self::Ask, Self::Apply, Self::Discard];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask",
            Self::Apply => "Apply",
            Self::Discard => "Discard",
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
    fn each_field_has_its_own_key_and_a_bad_one_takes_its_default() {
        let mut p = Prefs::memory();
        p.set(EXPORT_QUALITY, &"maximum").unwrap();
        p.set(RAW_VIGNETTE_CORRECTION, &"not a bool").unwrap();
        let s = Settings::load(&p);
        assert_eq!(s.export_quality, ExportQuality::Maximum);
        assert_eq!(s.photo_drag, PhotoDrag::Adjust);
        assert!(s.raw_vignette_correction);
        let mut changed = s.clone();
        changed.raw_vignette_correction = false;
        changed.photo_drag = PhotoDrag::AdjustWhenNotZoomed;
        changed.unapplied_guides = UnappliedGuides::Discard;
        changed.store(&mut p).unwrap();
        assert_eq!(p.get::<String>(UNAPPLIED_GUIDES).as_deref(), Some("discard"));
        assert_eq!(Settings::load(&p), changed);

        // A value this app can't read and the user didn't change here is kept as it was.
        let mut p = Prefs::memory();
        p.set(EXPORT_QUALITY, &"newer").unwrap();
        let mut s = Settings::load(&p);
        s.photo_drag = PhotoDrag::AdjustWhenNotZoomed;
        s.store(&mut p).unwrap();
        assert_eq!(p.get::<String>(EXPORT_QUALITY).as_deref(), Some("newer"));
    }
}
