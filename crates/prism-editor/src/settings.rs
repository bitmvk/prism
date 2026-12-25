use crate::State;
use crate::export::{
    BitDepthChoice, ColorSpaceChoice, ExportChoice, ExportLocation, ExportQuality, FileFormat,
    SharpenChoice, SizeChoice,
};
use crate::framing::FramingLine;
use crate::shelf::ShelfKind;
use prism_core::DynamicRange;
use prism_core::host::ModelId;
use prism_core::tool::ToolId;
use prism_ml::{Format, ModelFile, RunsOn};
use rune::prefs::{Prefs, PrefsError};
use rune::rune_json;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct EveryChangeTried<'p> {
    prefs: &'p mut Prefs,
    first_failure: Result<(), PrefsError>,
}

impl<'p> EveryChangeTried<'p> {
    pub(crate) fn on(prefs: &'p mut Prefs) -> Self {
        Self {
            prefs,
            first_failure: Ok(()),
        }
    }

    pub(crate) fn set<T: Serialize + ?Sized>(&mut self, key: &str, value: &T) {
        let json = serde_json::to_string(value).expect("a setting has a JSON form");
        let tried = self.prefs.set(
            key,
            &rune_json::parse_owned(&json).expect("serde writes JSON"),
        );
        self.note(tried);
    }

    pub(crate) fn remove(&mut self, key: &str) {
        let tried = self.prefs.remove(key);
        self.note(tried);
    }

    pub(crate) fn note(&mut self, tried: Result<(), PrefsError>) {
        if self.first_failure.is_ok() {
            self.first_failure = tried;
        }
    }

    pub(crate) fn first_failure(self) -> Result<(), PrefsError> {
        self.first_failure
    }
}

pub(crate) fn stored<T: serde::de::DeserializeOwned>(prefs: &Prefs, key: &str) -> Option<T> {
    let value: rune_json::Value = prefs.get(key)?;
    serde_json::from_str(&value.to_string()).ok()
}

const LIBRARY_TILE_SIZE: &str = "settings.library_tile_size";
pub(crate) const PHOTO_DRAG: &str = "settings.photo_drag";
const PINNED_TOOLS: &str = "settings.pinned_tools";
const EXPORT_QUALITY: &str = "settings.export_quality";
const RAW_VIGNETTE_CORRECTION: &str = "settings.raw_vignette_correction";
const KEEP_LOCATION: &str = "settings.keep_location";
const EXPORT_FORMAT: &str = "settings.export_format";
const EXPORT_BIT_DEPTH: &str = "settings.export_bit_depth";
const EXPORT_SIZE: &str = "settings.export_size";
const EXPORT_COLOR_SPACE: &str = "settings.export_color_space";
const EXPORT_HDR_FORMAT: &str = "settings.export_hdr_format";
const EXPORT_HDR_SPACE: &str = "settings.export_hdr_space";
const EXPORT_SHARPENING: &str = "settings.export_sharpening";
const EXPORT_LOCATION: &str = "settings.export_location";
const UNAPPLIED_GUIDES: &str = "settings.unapplied_guides";
const PRESET_TOOLS: &str = "settings.preset_tools";
const BUILT_IN_HIDDEN: &str = "settings.built_in_hidden";
const FRAMING_LINES_SHOWN: &str = "settings.framing_lines_shown";
const FRAMING_LINES: &str = "settings.framing_lines";
const DEFAULT_MODEL: &str = "settings.subject_model";
const AI_REFINE: &str = "settings.ai_refine";
const AI_TARGETS: &str = "settings.ai_targets";
const AI_MATTING: &str = "settings.ai_matting";

pub(crate) type Targets = Vec<prism_ml::Target>;

fn prefs_key(file: &ModelFile) -> String {
    let format = match file.format {
        Format::Onnx => "onnx",
        Format::Tflite => "tflite",
    };
    let runs_on = match file.runs_on {
        RunsOn::Gpu => "gpu",
        RunsOn::Npu => "npu",
    };
    format!("{}:{format}:{runs_on}", file.id)
}

fn file_of_prefs_key(key: &str) -> Option<ModelFile> {
    let mut parts = key.rsplitn(3, ':');
    let runs_on = match parts.next()? {
        "gpu" => RunsOn::Gpu,
        "npu" => RunsOn::Npu,
        _ => return None,
    };
    let format = match parts.next()? {
        "onnx" => Format::Onnx,
        "tflite" => Format::Tflite,
        _ => return None,
    };
    Some(ModelFile {
        id: ModelId::new(parts.next()?),
        format,
        runs_on,
    })
}

fn targets_of_prefs_keys(stored: BTreeMap<String, Targets>) -> BTreeMap<ModelFile, Targets> {
    (stored.into_iter())
        .filter_map(|(key, targets)| Some((file_of_prefs_key(&key)?, targets)))
        .collect()
}

fn targets_by_prefs_key(targets: &BTreeMap<ModelFile, Targets>) -> BTreeMap<String, Targets> {
    (targets.iter())
        .map(|(file, targets)| (prefs_key(file), targets.clone()))
        .collect()
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Settings {
    pub(crate) photo_drag: PhotoDrag,
    pub(crate) library_tile_size: TileSize,
    pub(crate) pinned_tools: Option<Vec<String>>,
    pub(crate) export_format: FileFormat,
    pub(crate) export_quality: ExportQuality,
    pub(crate) export_bit_depth: BitDepthChoice,
    pub(crate) export_size: SizeChoice,
    pub(crate) export_color_space: ColorSpaceChoice,
    pub(crate) export_hdr_format: FileFormat,
    pub(crate) export_hdr_space: ColorSpaceChoice,
    pub(crate) export_sharpening: SharpenChoice,
    pub(crate) export_location: ExportLocation,
    pub(crate) raw_vignette_correction: bool,
    pub(crate) keep_location: bool,
    pub(crate) unapplied_guides: UnappliedGuides,
    pub(crate) preset_tools: PresetTools,
    pub(crate) built_in_hidden: BTreeSet<ShelfKind>,
    pub(crate) framing_lines_shown: bool,
    pub(crate) framing_lines: BTreeSet<FramingLine>,
    pub(crate) default_model: Option<ModelId>,
    pub(crate) ai_refine: Refine,
    pub(crate) ai_matting: Option<ModelId>,
    pub(crate) ai_targets: BTreeMap<ModelFile, Targets>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            photo_drag: PhotoDrag::default(),
            library_tile_size: TileSize::default(),
            pinned_tools: None,
            export_format: FileFormat::default(),
            export_quality: ExportQuality::default(),
            export_bit_depth: BitDepthChoice::default(),
            export_size: SizeChoice::default(),
            export_color_space: ColorSpaceChoice::default(),
            export_hdr_format: FileFormat::Avif,
            export_hdr_space: ColorSpaceChoice::Rec2100Pq,
            export_sharpening: SharpenChoice::default(),
            export_location: ExportLocation::default(),
            raw_vignette_correction: true,
            keep_location: false,
            unapplied_guides: UnappliedGuides::default(),
            preset_tools: PresetTools::default(),
            built_in_hidden: BTreeSet::new(),
            framing_lines_shown: false,
            framing_lines: BTreeSet::from([FramingLine::Thirds]),
            default_model: None,
            ai_refine: Refine::Off,
            ai_matting: None,
            ai_targets: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub(crate) fn load(p: &Prefs) -> Self {
        let d = Self::default();
        Self {
            photo_drag: stored(p, PHOTO_DRAG).unwrap_or(d.photo_drag),
            library_tile_size: stored(p, LIBRARY_TILE_SIZE).unwrap_or(d.library_tile_size),
            pinned_tools: stored(p, PINNED_TOOLS)
                .map(|pins: Vec<String>| pins.iter().map(|id| ToolId::from_saved(id).0).collect()),
            export_format: stored(p, EXPORT_FORMAT).unwrap_or(d.export_format),
            export_quality: stored(p, EXPORT_QUALITY).unwrap_or(d.export_quality),
            export_bit_depth: stored(p, EXPORT_BIT_DEPTH).unwrap_or(d.export_bit_depth),
            export_size: stored(p, EXPORT_SIZE).unwrap_or(d.export_size),
            export_color_space: stored(p, EXPORT_COLOR_SPACE).unwrap_or(d.export_color_space),
            export_hdr_format: stored(p, EXPORT_HDR_FORMAT).unwrap_or(d.export_hdr_format),
            export_hdr_space: stored(p, EXPORT_HDR_SPACE).unwrap_or(d.export_hdr_space),
            export_sharpening: stored(p, EXPORT_SHARPENING).unwrap_or(d.export_sharpening),
            export_location: stored(p, EXPORT_LOCATION).unwrap_or(d.export_location),
            raw_vignette_correction: stored(p, RAW_VIGNETTE_CORRECTION)
                .unwrap_or(d.raw_vignette_correction),
            keep_location: stored(p, KEEP_LOCATION).unwrap_or(d.keep_location),
            unapplied_guides: stored(p, UNAPPLIED_GUIDES).unwrap_or(d.unapplied_guides),
            preset_tools: stored(p, PRESET_TOOLS).unwrap_or(d.preset_tools),
            built_in_hidden: stored(p, BUILT_IN_HIDDEN).unwrap_or(d.built_in_hidden),
            framing_lines_shown: stored(p, FRAMING_LINES_SHOWN).unwrap_or(d.framing_lines_shown),
            framing_lines: stored(p, FRAMING_LINES).unwrap_or(d.framing_lines),
            default_model: stored(p, DEFAULT_MODEL),
            ai_refine: (stored::<String>(p, AI_REFINE))
                .and_then(|v| Refine::ALL.into_iter().find(|r| refine_key(*r) == v))
                .unwrap_or(d.ai_refine),
            ai_matting: stored(p, AI_MATTING),
            ai_targets: stored::<BTreeMap<String, Targets>>(p, AI_TARGETS)
                .map(targets_of_prefs_keys)
                .unwrap_or(d.ai_targets),
        }
    }

    pub(crate) fn store_changed_fields(
        &self,
        stored: &Self,
        p: &mut Prefs,
    ) -> Result<(), PrefsError> {
        let mut w = EveryChangeTried::on(p);
        if self.photo_drag != stored.photo_drag {
            w.set(PHOTO_DRAG, &self.photo_drag);
        }
        if self.library_tile_size != stored.library_tile_size {
            w.set(LIBRARY_TILE_SIZE, &self.library_tile_size);
        }
        if self.export_format != stored.export_format {
            w.set(EXPORT_FORMAT, &self.export_format);
        }
        if self.export_quality != stored.export_quality {
            w.set(EXPORT_QUALITY, &self.export_quality);
        }
        if self.export_bit_depth != stored.export_bit_depth {
            w.set(EXPORT_BIT_DEPTH, &self.export_bit_depth);
        }
        if self.export_size != stored.export_size {
            w.set(EXPORT_SIZE, &self.export_size);
        }
        if self.export_color_space != stored.export_color_space {
            w.set(EXPORT_COLOR_SPACE, &self.export_color_space);
        }
        if self.export_hdr_format != stored.export_hdr_format {
            w.set(EXPORT_HDR_FORMAT, &self.export_hdr_format);
        }
        if self.export_hdr_space != stored.export_hdr_space {
            w.set(EXPORT_HDR_SPACE, &self.export_hdr_space);
        }
        if self.export_sharpening != stored.export_sharpening {
            w.set(EXPORT_SHARPENING, &self.export_sharpening);
        }
        if self.export_location != stored.export_location {
            w.set(EXPORT_LOCATION, &self.export_location);
        }
        if self.raw_vignette_correction != stored.raw_vignette_correction {
            w.set(RAW_VIGNETTE_CORRECTION, &self.raw_vignette_correction);
        }
        if self.keep_location != stored.keep_location {
            w.set(KEEP_LOCATION, &self.keep_location);
        }
        if self.unapplied_guides != stored.unapplied_guides {
            w.set(UNAPPLIED_GUIDES, &self.unapplied_guides);
        }
        if self.preset_tools != stored.preset_tools {
            w.set(PRESET_TOOLS, &self.preset_tools);
        }
        if self.built_in_hidden != stored.built_in_hidden {
            w.set(BUILT_IN_HIDDEN, &self.built_in_hidden);
        }
        if self.framing_lines_shown != stored.framing_lines_shown {
            w.set(FRAMING_LINES_SHOWN, &self.framing_lines_shown);
        }
        if self.framing_lines != stored.framing_lines {
            w.set(FRAMING_LINES, &self.framing_lines);
        }
        if self.pinned_tools != stored.pinned_tools {
            match &self.pinned_tools {
                Some(pins) => w.set(PINNED_TOOLS, pins),
                None => w.remove(PINNED_TOOLS),
            }
        }
        if self.ai_refine != stored.ai_refine {
            w.set(AI_REFINE, &refine_key(self.ai_refine).to_string());
        }
        if self.ai_targets != stored.ai_targets {
            w.set(AI_TARGETS, &targets_by_prefs_key(&self.ai_targets));
        }
        if self.ai_matting != stored.ai_matting {
            match &self.ai_matting {
                Some(id) => w.set(AI_MATTING, id),
                None => w.remove(AI_MATTING),
            }
        }
        if self.default_model != stored.default_model {
            match &self.default_model {
                Some(id) => w.set(DEFAULT_MODEL, id),
                None => w.remove(DEFAULT_MODEL),
            }
        }
        w.first_failure()
    }

    pub(crate) fn export_choice(&self, range: DynamicRange) -> ExportChoice {
        let (format, space) = match range {
            DynamicRange::Sdr => (self.export_format, self.export_color_space),
            DynamicRange::Hdr => (self.export_hdr_format, self.export_hdr_space),
        };
        ExportChoice {
            format,
            quality: self.export_quality,
            depth: self.export_bit_depth,
            size: self.export_size,
            space,
            sharpen: self.export_sharpening,
            keep_location: self.keep_location,
        }
    }

    pub(crate) fn set_export_choice(&mut self, c: ExportChoice) {
        match c.dynamic_range() {
            DynamicRange::Sdr => {
                self.export_format = c.format;
                self.export_color_space = c.space;
            }
            DynamicRange::Hdr => {
                self.export_hdr_format = c.format;
                self.export_hdr_space = c.space;
            }
        }
        self.export_quality = c.quality;
        self.export_bit_depth = c.depth;
        self.export_size = c.size;
        self.export_sharpening = c.sharpen;
        self.keep_location = c.keep_location;
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PhotoDrag {
    #[default]
    Adjust,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum TileSize {
    Smallest,
    Small,
    #[default]
    Medium,
    Large,
    Largest,
}

impl TileSize {
    pub(crate) fn larger(self) -> Self {
        match self {
            Self::Smallest => Self::Small,
            Self::Small => Self::Medium,
            Self::Medium => Self::Large,
            Self::Large | Self::Largest => Self::Largest,
        }
    }

    pub(crate) fn smaller(self) -> Self {
        match self {
            Self::Largest => Self::Large,
            Self::Large => Self::Medium,
            Self::Medium => Self::Small,
            Self::Small | Self::Smallest => Self::Smallest,
        }
    }

    pub(crate) fn row_target_height(self) -> f32 {
        match self {
            Self::Smallest => 80.0,
            Self::Small => 120.0,
            Self::Medium => 170.0,
            Self::Large => 240.0,
            Self::Largest => 340.0,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum UnappliedGuides {
    #[default]
    Ask,
    Apply,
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

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum PresetTools {
    #[default]
    ThePresetsOwn,
    ANewOneOnTop,
}

impl PresetTools {
    pub(crate) const ALL: [PresetTools; 2] = [Self::ThePresetsOwn, Self::ANewOneOnTop];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::ThePresetsOwn => "The preset's own adjustment",
            Self::ANewOneOnTop => "A new adjustment on top",
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Refine {
    #[default]
    Off,
    TwoPass,
    Matting,
    TwoPassMatting,
}

impl Refine {
    pub(crate) const ALL: [Refine; 4] = [
        Refine::Off,
        Refine::TwoPass,
        Refine::Matting,
        Refine::TwoPassMatting,
    ];

    pub(crate) fn two_pass(self) -> bool {
        matches!(self, Self::TwoPass | Self::TwoPassMatting)
    }

    pub(crate) fn matting(self) -> bool {
        matches!(self, Self::Matting | Self::TwoPassMatting)
    }
}

fn refine_key(r: Refine) -> &'static str {
    match r {
        Refine::Off => "off",
        Refine::TwoPass => "two_pass",
        Refine::Matting => "matting",
        Refine::TwoPassMatting => "two_pass_matting",
    }
}

pub(crate) fn save(s: &mut State) {
    s.app_data.save_settings(&s.settings);
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_ml::{Accelerator, Target};

    #[test]
    fn pins_saved_under_the_retired_builtin_namespace_load_as_todays_tools() {
        let mut p = Prefs::memory();
        p.set(PINNED_TOOLS, &["builtin.hsl", "masks", "ann.glow"])
            .unwrap();
        assert_eq!(
            Settings::load(&p).pinned_tools.unwrap(),
            ["bitmvk.hsl", "masks", "ann.glow"]
        );
    }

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
        changed.framing_lines_shown = true;
        changed.library_tile_size = TileSize::Large;
        changed.framing_lines = BTreeSet::from([FramingLine::GoldenSpiral, FramingLine::Grid]);
        changed
            .store_changed_fields(&Settings::load(&p), &mut p)
            .unwrap();
        assert_eq!(
            p.get::<String>(UNAPPLIED_GUIDES).as_deref(),
            Some("discard")
        );
        assert_eq!(Settings::load(&p), changed);

        let mut p = Prefs::memory();
        p.set(EXPORT_QUALITY, &"newer").unwrap();
        let mut s = Settings::load(&p);
        s.photo_drag = PhotoDrag::AdjustWhenNotZoomed;
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(
            p.get::<String>(EXPORT_QUALITY).as_deref(),
            Some("newer"),
            "a value this app can't read and the user didn't change here is kept as it was"
        );
    }

    #[test]
    fn stored_keys_are_pinned_since_older_and_newer_apps_share_them() {
        assert_eq!(
            [
                PHOTO_DRAG,
                PINNED_TOOLS,
                EXPORT_QUALITY,
                RAW_VIGNETTE_CORRECTION,
                KEEP_LOCATION,
                EXPORT_FORMAT,
                EXPORT_BIT_DEPTH,
                EXPORT_SIZE,
                EXPORT_COLOR_SPACE,
                EXPORT_HDR_FORMAT,
                EXPORT_HDR_SPACE,
                EXPORT_SHARPENING,
                EXPORT_LOCATION,
                UNAPPLIED_GUIDES,
                PRESET_TOOLS,
                BUILT_IN_HIDDEN,
                FRAMING_LINES_SHOWN,
                LIBRARY_TILE_SIZE,
                FRAMING_LINES,
                DEFAULT_MODEL,
                AI_REFINE,
                AI_TARGETS,
                AI_MATTING,
            ],
            [
                "settings.photo_drag",
                "settings.pinned_tools",
                "settings.export_quality",
                "settings.raw_vignette_correction",
                "settings.keep_location",
                "settings.export_format",
                "settings.export_bit_depth",
                "settings.export_size",
                "settings.export_color_space",
                "settings.export_hdr_format",
                "settings.export_hdr_space",
                "settings.export_sharpening",
                "settings.export_location",
                "settings.unapplied_guides",
                "settings.preset_tools",
                "settings.built_in_hidden",
                "settings.framing_lines_shown",
                "settings.library_tile_size",
                "settings.framing_lines",
                "settings.subject_model",
                "settings.ai_refine",
                "settings.ai_targets",
                "settings.ai_matting",
            ]
        );
    }

    #[test]
    fn ai_targets_round_trip_per_file() {
        use Accelerator::*;
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert!(s.ai_targets.is_empty());
        let file = |runs_on| ModelFile {
            id: ModelId::new("m"),
            format: Format::Tflite,
            runs_on,
        };
        s.ai_targets.insert(
            file(RunsOn::Gpu),
            vec![Target::on(Cpu), Target::off(Gpu), Target::on(Npu)],
        );
        s.ai_targets
            .insert(file(RunsOn::Npu), vec![Target::on(Npu)]);
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(
            Settings::load(&p).ai_targets[&file(RunsOn::Gpu)],
            [Target::on(Cpu), Target::off(Gpu), Target::on(Npu)]
        );
    }

    #[test]
    fn a_prefs_file_an_older_build_wrote_loads_and_is_written_back_byte_for_byte() {
        let dir =
            std::env::temp_dir().join(format!("prism-settings-models-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old = serde_json::to_vec_pretty(&serde_json::json!({
            "settings.ai_matting": "modnet-512",
            "settings.ai_targets": {
                "isnet-general:onnx:gpu": [["cpu", true]],
                "isnet-general-8bit:tflite:npu": [["npu", true]],
                "isnet-general:tflite:gpu": [["gpu", false], ["cpu", true]],
            },
            "settings.subject_model": "isnet-general",
        }))
        .unwrap();
        std::fs::write(dir.join("old.json"), &old).unwrap();
        let loaded = Settings::load(&Prefs::at(dir.join("old.json")));
        assert_eq!(loaded.default_model, Some(ModelId::new("isnet-general")));
        assert_eq!(
            loaded.ai_targets[&ModelFile {
                id: ModelId::new("isnet-general-8bit"),
                format: Format::Tflite,
                runs_on: RunsOn::Npu
            }],
            [Target::on(Accelerator::Npu)]
        );
        let mut rewritten = Prefs::at(dir.join("rewritten.json"));
        loaded
            .store_changed_fields(&Settings::default(), &mut rewritten)
            .unwrap();
        assert_eq!(
            String::from_utf8(std::fs::read(dir.join("rewritten.json")).unwrap()).unwrap(),
            String::from_utf8(old).unwrap()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_matting_file_round_trips_and_clears() {
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert_eq!(s.ai_matting, None);
        s.ai_matting = Some("modnet-512".into());
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(
            Settings::load(&p).ai_matting,
            Some(ModelId::new("modnet-512"))
        );
        s.ai_matting = None;
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(Settings::load(&p).ai_matting, None);
    }

    #[test]
    fn edge_refinement_round_trips_under_its_key() {
        for r in Refine::ALL {
            let mut p = Prefs::memory();
            let mut s = Settings::load(&p);
            s.ai_refine = r;
            s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
            assert_eq!(Settings::load(&p).ai_refine, r);
        }
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        s.ai_refine = Refine::TwoPassMatting;
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(
            p.get::<String>(AI_REFINE).as_deref(),
            Some("two_pass_matting")
        );
    }

    #[test]
    fn a_settings_file_written_with_the_retired_reeditable_export_key_still_loads() {
        let dir =
            std::env::temp_dir().join(format!("prism-settings-retired-key-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("prefs.json");
        std::fs::write(
            &path,
            r#"{"settings.reeditable_export": true, "settings.keep_location": true, "settings.export_format": "png"}"#,
        )
        .unwrap();
        let mut p = Prefs::at(&path);
        let mut s = Settings::load(&p);
        assert!(s.keep_location);
        assert_eq!(s.export_format, FileFormat::Png);
        s.photo_drag = PhotoDrag::AdjustWhenNotZoomed;
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(Settings::load(&Prefs::at(&path)), s);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_defaults_round_trip_under_their_own_keys() {
        let mut p = Prefs::memory();
        let mut s = Settings::load(&p);
        assert_eq!(s.export_choice(DynamicRange::Sdr), ExportChoice::default());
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
        s.store_changed_fields(&Settings::load(&p), &mut p).unwrap();
        assert_eq!(Settings::load(&p), s);
        assert_eq!(p.get::<String>(EXPORT_FORMAT).as_deref(), Some("jxl"));
        assert_eq!(p.get::<String>(EXPORT_QUALITY).as_deref(), Some("lossless"));
    }
}
