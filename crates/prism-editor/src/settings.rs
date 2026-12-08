//! App preferences: how the app behaves, kept across launches in the app's private storage
//! ([`crate::app_data`]) and never part of a photo's edit. A plain struct with defaults, each
//! field stored under its own key: a field missing or unreadable (an older or newer app) takes
//! its default without touching the others. A new field needs its key in [`Settings::load`]
//! and [`Settings::store`]. Changed on the Settings screen
//! ([`crate::library_ui::settings_view`]) and, for the pins, the tool row.

use crate::export::{
    BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportLocation, ExportQuality, FileFormat,
    SharpenChoice, SizeChoice,
};
use crate::{State, ToastKind};
use prism_ml::Accelerator;
use prism_tools::ai_mask::Refine;
use rune::prefs::{Prefs, PrefsError};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Stored keys, one per field.
pub(crate) const PHOTO_DRAG: &str = "settings.photo_drag";
const PINNED_TOOLS: &str = "settings.pinned_tools";
const EXPORT_QUALITY: &str = "settings.export_quality";
const RAW_VIGNETTE_CORRECTION: &str = "settings.raw_vignette_correction";
const REEDITABLE_EXPORT: &str = "settings.reeditable_export";
const KEEP_LOCATION: &str = "settings.keep_location";
const EXPORT_FORMAT: &str = "settings.export_format";
const EXPORT_BIT_DEPTH: &str = "settings.export_bit_depth";
const EXPORT_SIZE: &str = "settings.export_size";
const EXPORT_COLOR_SPACE: &str = "settings.export_color_space";
const EXPORT_SHARPENING: &str = "settings.export_sharpening";
const EXPORT_LOCATION: &str = "settings.export_location";
const UNAPPLIED_GUIDES: &str = "settings.unapplied_guides";
/// Kept under its first name (it was the model last chosen in a layer).
const DEFAULT_MODEL: &str = "settings.subject_model";
const AI_REFINE: &str = "settings.ai_refine";
const AI_TARGETS: &str = "settings.ai_targets";
const AI_MATTING: &str = "settings.ai_matting";

/// Where one model file runs: its targets in the order tried, each on or off.
pub(crate) type Targets = Vec<(Accelerator, bool)>;

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    /// What a one-finger drag on the photo does while a tool with sliders is open.
    pub(crate) photo_drag: PhotoDrag,
    /// The tool row's pinned cells, in order: tool ids, or the Masks cell's id. `None` until
    /// the user changes them: the row then shows [`crate::tool_row::DEFAULT_PINS`].
    pub(crate) pinned_tools: Option<Vec<String>>,
    /// Export defaults (the export panel starts from these; see [`Settings::export_choice`]).
    pub(crate) export_format: FileFormat,
    /// Quality of lossy exports (per format, [`ExportQuality::for_format`]).
    pub(crate) export_quality: ExportQuality,
    pub(crate) export_bit_depth: BitDepthChoice,
    pub(crate) export_size: SizeChoice,
    pub(crate) export_color_space: ColorSpaceChoice,
    pub(crate) export_sharpening: SharpenChoice,
    /// Where exports are written.
    pub(crate) export_location: ExportLocation,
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
    /// The AI mask model Subject / Background layers use unless they have their own
    /// ([`crate::ai_masks::default_model`]).
    pub(crate) default_model: Option<String>,
    /// How an AI mask's bake refines the mask: passes of its model, and matting
    /// ([`prism_tools::ai_mask::Refine`]).
    pub(crate) ai_refine: Refine,
    /// The matting file edge refinement runs when it fits the photo; `None` (or a file no
    /// longer installed) for the default ([`crate::ai_masks::matting_choice`]).
    pub(crate) ai_matting: Option<String>,
    /// Where each AI mask model file runs, by [`prism_ml::Manifest::file_key`], as the user
    /// set it; a file missing here runs on its defaults ([`crate::ai_masks::targets`]).
    pub(crate) ai_targets: BTreeMap<String, Targets>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            photo_drag: PhotoDrag::default(),
            pinned_tools: None,
            export_format: FileFormat::default(),
            export_quality: ExportQuality::default(),
            export_bit_depth: BitDepthChoice::default(),
            export_size: SizeChoice::default(),
            export_color_space: ColorSpaceChoice::default(),
            export_sharpening: SharpenChoice::default(),
            export_location: ExportLocation::default(),
            raw_vignette_correction: true,
            reeditable_export: false,
            keep_location: false,
            unapplied_guides: UnappliedGuides::default(),
            default_model: None,
            ai_refine: Refine::Off,
            ai_matting: None,
            ai_targets: BTreeMap::new(),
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
            export_format: p.get(EXPORT_FORMAT).unwrap_or(d.export_format),
            export_quality: p.get(EXPORT_QUALITY).unwrap_or(d.export_quality),
            export_bit_depth: p.get(EXPORT_BIT_DEPTH).unwrap_or(d.export_bit_depth),
            export_size: p.get(EXPORT_SIZE).unwrap_or(d.export_size),
            export_color_space: p.get(EXPORT_COLOR_SPACE).unwrap_or(d.export_color_space),
            export_sharpening: p.get(EXPORT_SHARPENING).unwrap_or(d.export_sharpening),
            export_location: p.get(EXPORT_LOCATION).unwrap_or(d.export_location),
            raw_vignette_correction: p
                .get(RAW_VIGNETTE_CORRECTION)
                .unwrap_or(d.raw_vignette_correction),
            reeditable_export: p.get(REEDITABLE_EXPORT).unwrap_or(d.reeditable_export),
            keep_location: p.get(KEEP_LOCATION).unwrap_or(d.keep_location),
            unapplied_guides: p.get(UNAPPLIED_GUIDES).unwrap_or(d.unapplied_guides),
            default_model: p.get(DEFAULT_MODEL),
            ai_refine: (p.get::<String>(AI_REFINE))
                .and_then(|v| Refine::ALL.into_iter().find(|r| refine_key(*r) == v))
                .unwrap_or(d.ai_refine),
            ai_matting: p.get(AI_MATTING),
            ai_targets: p.get(AI_TARGETS).unwrap_or(d.ai_targets),
        }
    }

    /// Stores the fields that differ from the stored ones, so a value this app can't read (it
    /// loaded as the default) is kept until that setting is changed here.
    pub(crate) fn store(&self, p: &mut Prefs) -> Result<(), PrefsError> {
        let stored = Self::load(p);
        if self.photo_drag != stored.photo_drag {
            p.set(PHOTO_DRAG, &self.photo_drag)?;
        }
        if self.export_format != stored.export_format {
            p.set(EXPORT_FORMAT, &self.export_format)?;
        }
        if self.export_quality != stored.export_quality {
            p.set(EXPORT_QUALITY, &self.export_quality)?;
        }
        if self.export_bit_depth != stored.export_bit_depth {
            p.set(EXPORT_BIT_DEPTH, &self.export_bit_depth)?;
        }
        if self.export_size != stored.export_size {
            p.set(EXPORT_SIZE, &self.export_size)?;
        }
        if self.export_color_space != stored.export_color_space {
            p.set(EXPORT_COLOR_SPACE, &self.export_color_space)?;
        }
        if self.export_sharpening != stored.export_sharpening {
            p.set(EXPORT_SHARPENING, &self.export_sharpening)?;
        }
        if self.export_location != stored.export_location {
            p.set(EXPORT_LOCATION, &self.export_location)?;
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
        if self.ai_refine != stored.ai_refine {
            p.set(AI_REFINE, &refine_key(self.ai_refine).to_string())?;
        }
        if self.ai_targets != stored.ai_targets {
            p.set(AI_TARGETS, &self.ai_targets)?;
        }
        if self.ai_matting != stored.ai_matting {
            match &self.ai_matting {
                Some(id) => p.set(AI_MATTING, id)?,
                None => p.remove(AI_MATTING)?,
            }
        }
        if self.default_model != stored.default_model {
            match &self.default_model {
                Some(id) => p.set(DEFAULT_MODEL, id)?,
                None => p.remove(DEFAULT_MODEL)?,
            }
        }
        Ok(())
    }

    /// The export defaults as one export's choice.
    pub(crate) fn export_choice(&self) -> ExportChoice {
        ExportChoice {
            format: self.export_format,
            quality: self.export_quality,
            depth: self.export_bit_depth,
            size: self.export_size,
            space: self.export_color_space,
            sharpen: self.export_sharpening,
            keep_location: self.keep_location,
            reeditable: self.reeditable_export,
        }
    }

    /// Makes `c` the export defaults.
    pub(crate) fn set_export_choice(&mut self, c: ExportChoice) {
        self.export_format = c.format;
        self.export_quality = c.quality;
        self.export_bit_depth = c.depth;
        self.export_size = c.size;
        self.export_color_space = c.space;
        self.export_sharpening = c.sharpen;
        self.keep_location = c.keep_location;
        self.reeditable_export = c.reeditable;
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

/// The stored value of an edge refinement setting.
fn refine_key(r: Refine) -> &'static str {
    match r {
        Refine::Off => "off",
        Refine::TwoPass => "two_pass",
        Refine::Matting => "matting",
        Refine::TwoPassMatting => "two_pass_matting",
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
        assert_eq!(
            p.get::<String>(UNAPPLIED_GUIDES).as_deref(),
            Some("discard")
        );
        assert_eq!(Settings::load(&p), changed);

        // A value this app can't read and the user didn't change here is kept as it was.
        let mut p = Prefs::memory();
        p.set(EXPORT_QUALITY, &"newer").unwrap();
        let mut s = Settings::load(&p);
        s.photo_drag = PhotoDrag::AdjustWhenNotZoomed;
        s.store(&mut p).unwrap();
        assert_eq!(p.get::<String>(EXPORT_QUALITY).as_deref(), Some("newer"));
    }

    /// The targets of each model file are kept, in their order with their switches.
    #[test]
    fn ai_targets_round_trip_per_file() {
        use Accelerator::*;
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert!(s.ai_targets.is_empty());
        s.ai_targets.insert(
            "m:tflite:gpu".into(),
            vec![(Cpu, true), (Gpu, false), (Npu, true)],
        );
        s.ai_targets
            .insert("m:tflite:npu".into(), vec![(Npu, true)]);
        s.store(&mut p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(
            Settings::load(&p).ai_targets["m:tflite:gpu"],
            [(Cpu, true), (Gpu, false), (Npu, true)]
        );
    }

    #[test]
    fn the_matting_file_round_trips_and_clears() {
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert_eq!(s.ai_matting, None);
        s.ai_matting = Some("modnet-512".into());
        s.store(&mut p).unwrap();
        assert_eq!(Settings::load(&p).ai_matting.as_deref(), Some("modnet-512"));
        s.ai_matting = None;
        s.store(&mut p).unwrap();
        assert_eq!(Settings::load(&p).ai_matting, None);
    }

    #[test]
    fn edge_refinement_round_trips_under_its_key() {
        for r in Refine::ALL {
            let mut p = Prefs::memory();
            let mut s = Settings::load(&p);
            s.ai_refine = r;
            s.store(&mut p).unwrap();
            assert_eq!(Settings::load(&p).ai_refine, r);
        }
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        s.ai_refine = Refine::TwoPassMatting;
        s.store(&mut p).unwrap();
        assert_eq!(
            p.get::<String>(AI_REFINE).as_deref(),
            Some("two_pass_matting")
        );
    }

    #[test]
    fn export_defaults_round_trip_under_their_own_keys() {
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert_eq!(s.export_choice(), ExportChoice::default());
        s.export_format = FileFormat::Jxl;
        s.export_quality = ExportQuality::Lossless;
        s.export_bit_depth = BitDepthChoice::High;
        s.export_size = SizeChoice::LongEdge(3000);
        s.export_color_space = ColorSpaceChoice::DisplayP3;
        s.export_sharpening =
            SharpenChoice::On(crate::export::Medium::Screen, crate::export::Amount::Low);
        s.export_location = ExportLocation::Folder {
            uri: "content://tree/x".into(),
            name: "Exports".into(),
        };
        s.store(&mut p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(p.get::<String>(EXPORT_FORMAT).as_deref(), Some("jxl"));
        assert_eq!(p.get::<String>(EXPORT_QUALITY).as_deref(), Some("lossless"));
    }
}
