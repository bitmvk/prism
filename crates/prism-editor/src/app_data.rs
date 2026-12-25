use crate::jobs::AppWake;
use crate::kept_file::KeptFile;
use crate::settings::Settings;
use crate::settings_writer::{SettingsFile, SettingsWriter};
use prism_core::Engine;
use prism_core::files::{Durability, write_atomic};
use prism_core::poison;
use prism_tools::lensfun::{self, IndexedDb};
use rune::prefs::{Prefs, PrefsError};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

const SETTINGS_FILE: &str = "settings.json";
const ANDROID_MANIFEST_PACKAGE: &str = "app.prism.editor";
const LENS_DIR: &str = "lens-profiles";
const SAVED_WITHOUT_STALLING_THE_UI: Durability = Durability::LeftToTheSystem;
pub(crate) const MAX_PROFILE_BYTES: usize = 16 << 20;

const HIDE_FIRST_LAYER_WARNING_KEY: &str = "hide_first_layer_warning";
const AI_MODEL_SECS_KEY: &str = "ai_model_secs";
const LINKED_FOLDERS_KEY: &str = "linked_folders";

pub(crate) fn default_dir(media: &dyn crate::media::Media) -> Option<PathBuf> {
    if let Some(dir) = media.files_dir() {
        return Some(dir);
    }
    if cfg!(target_os = "android") {
        return None;
    }
    Some(
        rune::dirs::AppDirs::new(ANDROID_MANIFEST_PACKAGE)?
            .data()
            .to_path_buf(),
    )
}

pub(crate) struct LensProfileFile {
    pub(crate) name: String,
    pub(crate) profiles: Result<Arc<IndexedDb>, String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct KeptSettings {
    settings: Settings,
    hide_first_layer_warning: bool,
    model_secs: HashMap<String, f32>,
    linked_folders: Vec<String>,
}

impl KeptSettings {
    fn load(p: &Prefs) -> Self {
        Self {
            settings: Settings::load(p),
            hide_first_layer_warning: p.get(HIDE_FIRST_LAYER_WARNING_KEY).unwrap_or(false),
            model_secs: p.get(AI_MODEL_SECS_KEY).unwrap_or_default(),
            linked_folders: p.get(LINKED_FOLDERS_KEY).unwrap_or_default(),
        }
    }

    fn store_changed_fields(&self, stored: &Self, p: &mut Prefs) -> Result<(), PrefsError> {
        let settings = self.settings.store_changed_fields(&stored.settings, p);
        let mut w = crate::settings::EveryChangeTried::on(p);
        w.note(settings);
        if self.hide_first_layer_warning != stored.hide_first_layer_warning {
            w.set(HIDE_FIRST_LAYER_WARNING_KEY, &self.hide_first_layer_warning);
        }
        if self.model_secs != stored.model_secs {
            w.set(AI_MODEL_SECS_KEY, &self.model_secs);
        }
        if self.linked_folders != stored.linked_folders {
            w.set(LINKED_FOLDERS_KEY, &self.linked_folders);
        }
        w.first_failure()
    }
}

type SettingsByKey = serde_json::Map<String, serde_json::Value>;

struct SettingsOnDisk {
    prefs: Prefs,
}

impl SettingsOnDisk {
    fn write(&mut self, wanted: &KeptSettings) -> Result<(), String> {
        let in_memory = KeptSettings::load(&self.prefs);
        let stored = wanted.store_changed_fields(&in_memory, &mut self.prefs);
        if stored.is_err() {
            self.forget_the_values_that_did_not_reach_the_disk(wanted, &in_memory);
        }
        stored.map_err(|e| e.to_string())
    }

    fn forget_the_values_that_did_not_reach_the_disk(
        &mut self,
        tried: &KeptSettings,
        believed_on_disk: &KeptSettings,
    ) {
        let path = self.prefs.path().map(Path::to_path_buf);
        let path = path
            .expect("the settings prefs are backed by a file, the only kind whose save can fail");
        if the_file_reads_back_whole(&path) {
            self.prefs = Prefs::at(path);
        } else {
            let _ = believed_on_disk.store_changed_fields(tried, &mut self.prefs);
        }
    }
}

fn the_file_reads_back_whole(path: &Path) -> bool {
    match std::fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<SettingsByKey>(&bytes).is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

pub(crate) struct AppData {
    dir: Option<PathBuf>,
    kept: KeptSettings,
    on_disk: Option<Arc<Mutex<SettingsOnDisk>>>,
    pub(crate) writer: SettingsWriter,
    lens_profiles: Vec<LensProfileFile>,
    pub(crate) warning: Option<String>,
}

impl AppData {
    pub(crate) fn load(dir: Option<&Path>, wake: &AppWake) -> Self {
        let Some(dir) = dir else {
            return Self {
                dir: None,
                kept: KeptSettings::default(),
                on_disk: None,
                writer: SettingsWriter::new(wake),
                lens_profiles: Vec::new(),
                warning: None,
            };
        };
        let mut lens_profiles: Vec<LensProfileFile> = std::fs::read_dir(dir.join(LENS_DIR))
            .into_iter()
            .flatten()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|t| t.is_file()))
            .filter(|e| e.path().extension().is_some_and(|x| x == "xml"))
            .map(|e| LensProfileFile {
                name: e.file_name().to_string_lossy().into_owned(),
                profiles: std::fs::File::open(e.path())
                    .and_then(read_capped)
                    .map_err(|e| e.to_string())
                    .and_then(|bytes| parse(&bytes)),
            })
            .collect();
        lens_profiles.sort_by(|a, b| a.name.cmp(&b.name));
        let file = dir.join(SETTINGS_FILE);
        let (may_be_written, warning) = match KeptFile::<SettingsByKey>::read(&file) {
            KeptFile::Unread(unread) => (
                unread.a_new_one_may_take_its_place(),
                Some(unread.warning("settings file")),
            ),
            KeptFile::Missing | KeptFile::Read(_) => (true, None),
        };
        let prefs = may_be_written.then(|| Prefs::at(file));
        Self {
            dir: Some(dir.to_path_buf()),
            kept: prefs.as_ref().map(KeptSettings::load).unwrap_or_default(),
            on_disk: prefs.map(|prefs| Arc::new(Mutex::new(SettingsOnDisk { prefs }))),
            writer: SettingsWriter::new(wake),
            lens_profiles,
            warning,
        }
    }

    fn write_the_kept_settings(&mut self) {
        let Some(on_disk) = self.on_disk.clone() else {
            return;
        };
        let wanted = self.kept.clone();
        self.writer.write(SettingsFile::Settings, move || {
            poison::lock(&on_disk).write(&wanted)
        });
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub(crate) fn hide_first_layer_warning(&self) -> bool {
        self.kept.hide_first_layer_warning
    }

    pub(crate) fn set_hide_first_layer_warning(&mut self) {
        self.kept.hide_first_layer_warning = true;
        self.write_the_kept_settings();
    }

    pub(crate) fn model_secs(&self, timing: &crate::bakes::BakeTiming) -> Option<f32> {
        self.kept.model_secs.get(&timing.prefs_key()).copied()
    }

    pub(crate) fn set_model_secs(&mut self, timing: &crate::bakes::BakeTiming, secs: f32) {
        self.kept.model_secs.insert(timing.prefs_key(), secs);
        self.write_the_kept_settings();
    }

    pub(crate) fn linked_folders(&self) -> &[String] {
        &self.kept.linked_folders
    }

    pub(crate) fn set_linked_folders(&mut self, folders: &[String]) {
        self.kept.linked_folders = folders.to_vec();
        self.write_the_kept_settings();
    }

    pub(crate) fn settings(&self) -> Settings {
        self.kept.settings.clone()
    }

    pub(crate) fn save_settings(&mut self, settings: &Settings) {
        if self.kept.settings == *settings {
            return;
        }
        self.kept.settings = settings.clone();
        self.write_the_kept_settings();
    }

    pub(crate) fn lens_profiles(&self) -> &[LensProfileFile] {
        &self.lens_profiles
    }

    pub(crate) fn add_lens_profile(&mut self, name: &str, bytes: &[u8]) -> Result<String, String> {
        let profiles = parse(bytes)?;
        let name = file_name(name);
        if let Some(dir) = &self.dir {
            let file = dir.join(LENS_DIR).join(&name);
            write_atomic(&file, bytes, SAVED_WITHOUT_STALLING_THE_UI)
                .map_err(|e| format!("can't save it: {e}"))?;
        }
        self.lens_profiles.retain(|f| f.name != name);
        let at = self.lens_profiles.partition_point(|f| f.name < name);
        self.lens_profiles.insert(
            at,
            LensProfileFile {
                name: name.clone(),
                profiles: Ok(profiles),
            },
        );
        Ok(name)
    }

    pub(crate) fn remove_lens_profile(&mut self, name: &str) -> Result<(), String> {
        if !self.lens_profiles.iter().any(|f| f.name == name) {
            return Ok(());
        }
        let mut comps = Path::new(name).components();
        let single_normal = matches!(
            (comps.next(), comps.next()),
            (Some(std::path::Component::Normal(_)), None)
        );
        if !single_normal {
            return Err("invalid file name".into());
        }
        if let Some(dir) = &self.dir {
            match std::fs::remove_file(dir.join(LENS_DIR).join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("can't delete it: {e}"));
                }
                _ => {}
            }
        }
        self.lens_profiles.retain(|f| f.name != name);
        Ok(())
    }

    pub(crate) fn apply_lens_profiles(&self, eng: &Engine, key: &prism_core::engine::HostDataKey) {
        let all = (self.lens_profiles.iter())
            .filter_map(|f| f.profiles.clone().ok())
            .collect();
        lensfun::set_lens_profiles(eng, key, all);
    }
}

pub(crate) fn read_capped(r: impl std::io::Read) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    r.take(MAX_PROFILE_BYTES as u64 + 1)
        .read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn parse(bytes: &[u8]) -> Result<Arc<IndexedDb>, String> {
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err("the file is too large for a lens profile".into());
    }
    let xml = std::str::from_utf8(bytes).map_err(|_| "not a text (XML) file".to_string())?;
    IndexedDb::from_xml(xml).map(Arc::new)
}

fn file_name(picked: &str) -> String {
    let base = picked.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = base.chars().filter(|c| !c.is_control()).collect();
    let base = clean
        .trim()
        .trim_start_matches(|c: char| c == '.' || c.is_whitespace())
        .trim_end();
    let stem = match base.len().checked_sub(4) {
        Some(at) if base.is_char_boundary(at) && base[at..].eq_ignore_ascii_case(".xml") => {
            base[..at].trim_end()
        }
        _ => base,
    };
    let stem = if stem.is_empty() {
        "lens profile"
    } else {
        stem
    };
    format!("{stem}.xml")
}

#[cfg(test)]
impl crate::State {
    pub(crate) fn data_on_disk(&mut self) -> AppData {
        let failed = self.app_data.writer.flush(self.clock);
        assert!(failed.is_empty(), "the settings were written: {failed:?}");
        AppData::load(self.app_data.dir(), &AppWake::default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::export::{BitDepthChoice, ExportLocation, ExportQuality, FileFormat, SharpenChoice};
    use prism_core::{ExportSize, ExportSpace};

    const SAMPLE_XML: &str = r#"<lensdatabase><camera><maker>A</maker><model>B</model>
        <mount>X</mount><cropfactor>1</cropfactor></camera></lensdatabase>"#;

    #[test]
    fn settings_survive_a_reload_and_default_when_missing() {
        use crate::settings::PhotoDrag;
        let dir = std::env::temp_dir().join(format!(
            "prism-appdata-settings-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let wake = AppWake::default();
        let mut data = AppData::load(Some(&dir), &wake);
        assert_eq!(data.settings(), Settings::default());
        let set = Settings {
            photo_drag: PhotoDrag::AdjustWhenNotZoomed,
            pinned_tools: Some(vec!["bitmvk.hsl".into(), "masks".into()]),
            ..Settings::default()
        };
        data.save_settings(&set);
        assert!(data.writer.flush(0.0).is_empty());
        assert_eq!(AppData::load(Some(&dir), &wake).settings(), set);

        let mut raw = Prefs::at(dir.join(SETTINGS_FILE));
        raw.set(crate::settings::PHOTO_DRAG, &"sideways").unwrap();
        let back = AppData::load(Some(&dir), &wake).settings();
        assert_eq!(back.photo_drag, PhotoDrag::default());
        assert_eq!(back.pinned_tools, set.pinned_tools);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_damaged_settings_file_is_set_aside_and_the_person_is_told() {
        let dir =
            std::env::temp_dir().join(format!("prism-appdata-damaged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(SETTINGS_FILE), b"{\"photo_drag").unwrap();
        let load = || crate::State::with_media(Some(&dir), crate::media::for_tests());
        assert!(crate::app_tests::toast_text(&load()).starts_with("Your settings file"));
        assert!(load().toasts.shown().is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_settings_file_that_can_not_be_read_is_never_written() {
        use std::os::unix::fs::PermissionsExt;
        let dir = crate::library::tests::temp_dir("settings-unreadable");
        let file = dir.join(SETTINGS_FILE);
        let saved = br#"{"linked_folders": ["content://linked"]}"#;
        std::fs::write(&file, saved).unwrap();
        let allow = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode));
        allow(0o000).unwrap();
        let mut data = AppData::load(Some(&dir), &AppWake::default());
        assert!(data.warning.is_some());
        allow(0o600).unwrap();
        a_change_to_each_kept_field()[0](&mut data.kept);
        data.write_the_kept_settings();
        assert!(data.writer.flush(0.0).is_empty());
        assert_eq!(std::fs::read(&file).unwrap(), saved);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn a_change_to_each_kept_field() -> Vec<fn(&mut KeptSettings)> {
        use crate::settings::{PhotoDrag, PresetTools, Refine, UnappliedGuides};
        use prism_core::{SharpenAmount, SharpenMedium};
        vec![
            |k| k.settings.photo_drag = PhotoDrag::AdjustWhenNotZoomed,
            |k| k.settings.pinned_tools = Some(vec!["masks".into()]),
            |k| k.settings.export_format = FileFormat::Png,
            |k| k.settings.export_quality = ExportQuality::Maximum,
            |k| k.settings.export_bit_depth = BitDepthChoice::High,
            |k| k.settings.export_size = ExportSize::LongEdge(2048),
            |k| k.settings.export_color_space = ExportSpace::DisplayP3,
            |k| k.settings.export_hdr_format = FileFormat::Jxl,
            |k| k.settings.export_hdr_space = ExportSpace::Rec2100Hlg,
            |k| {
                k.settings.export_sharpening =
                    SharpenChoice::On(SharpenMedium::Screen, SharpenAmount::High)
            },
            |k| {
                k.settings.export_location = ExportLocation::Folder {
                    uri: "content://f".into(),
                    name: "f".into(),
                }
            },
            |k| k.settings.raw_vignette_correction = !k.settings.raw_vignette_correction,
            |k| k.settings.keep_location = !k.settings.keep_location,
            |k| k.settings.unapplied_guides = UnappliedGuides::Discard,
            |k| k.settings.preset_tools = PresetTools::ANewOneOnTop,
            |k| k.settings.built_in_hidden = [crate::shelf::ShelfKind::Luts].into(),
            |k| k.settings.framing_lines_shown = true,
            |k| k.settings.library_tile_size = crate::settings::TileSize::Large,
            |k| k.settings.framing_lines = [crate::framing::FramingLine::Grid].into(),
            |k| k.settings.default_model = Some("isnet".into()),
            |k| k.settings.ai_refine = Refine::TwoPass,
            |k| k.settings.ai_matting = Some("modnet".into()),
            |k| {
                k.settings.ai_targets = [(
                    prism_ml::ModelFile {
                        id: "isnet".into(),
                        format: prism_ml::Format::Tflite,
                        runs_on: prism_ml::RunsOn::Gpu,
                    },
                    vec![prism_ml::Target::on(prism_ml::Accelerator::Gpu)],
                )]
                .into()
            },
            |k| k.hide_first_layer_warning = true,
            |k| k.model_secs = [("isnet".to_string(), 1.5)].into(),
            |k| k.linked_folders = vec!["content://linked".into()],
        ]
    }

    #[test]
    fn the_kept_field_changes_cover_every_field() {
        let unchanged = KeptSettings::default();
        let mut all = KeptSettings::default();
        for change in a_change_to_each_kept_field() {
            change(&mut all);
        }
        let KeptSettings {
            settings:
                Settings {
                    photo_drag,
                    library_tile_size,
                    pinned_tools,
                    export_format,
                    export_quality,
                    export_bit_depth,
                    export_size,
                    export_color_space,
                    export_hdr_format,
                    export_hdr_space,
                    export_sharpening,
                    export_location,
                    raw_vignette_correction,
                    keep_location,
                    unapplied_guides,
                    preset_tools,
                    built_in_hidden,
                    framing_lines_shown,
                    framing_lines,
                    default_model,
                    ai_refine,
                    ai_matting,
                    ai_targets,
                },
            hide_first_layer_warning,
            model_secs,
            linked_folders,
        } = all;
        let s = &unchanged.settings;
        assert_ne!(photo_drag, s.photo_drag);
        assert_ne!(library_tile_size, s.library_tile_size);
        assert_ne!(pinned_tools, s.pinned_tools);
        assert_ne!(export_format, s.export_format);
        assert_ne!(export_quality, s.export_quality);
        assert_ne!(export_bit_depth, s.export_bit_depth);
        assert_ne!(export_size, s.export_size);
        assert_ne!(export_color_space, s.export_color_space);
        assert_ne!(export_hdr_format, s.export_hdr_format);
        assert_ne!(export_hdr_space, s.export_hdr_space);
        assert_ne!(export_sharpening, s.export_sharpening);
        assert_ne!(export_location, s.export_location);
        assert_ne!(raw_vignette_correction, s.raw_vignette_correction);
        assert_ne!(keep_location, s.keep_location);
        assert_ne!(unapplied_guides, s.unapplied_guides);
        assert_ne!(preset_tools, s.preset_tools);
        assert_ne!(built_in_hidden, s.built_in_hidden);
        assert_ne!(framing_lines_shown, s.framing_lines_shown);
        assert_ne!(framing_lines, s.framing_lines);
        assert_ne!(default_model, s.default_model);
        assert_ne!(ai_refine, s.ai_refine);
        assert_ne!(ai_matting, s.ai_matting);
        assert_ne!(ai_targets, s.ai_targets);
        assert_ne!(hide_first_layer_warning, unchanged.hide_first_layer_warning);
        assert_ne!(model_secs, unchanged.model_secs);
        assert_ne!(linked_folders, unchanged.linked_folders);
    }

    #[test]
    fn a_value_whose_save_failed_is_not_written_later_once_the_user_changed_it_back() {
        let changes = a_change_to_each_kept_field();
        for (at, change) in changes.iter().enumerate() {
            let dir = std::env::temp_dir().join(format!(
                "prism-appdata-changed-back-{}-{at}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut data = AppData::load(Some(&dir), &AppWake::default());
            let failing_disk = dir.join(SETTINGS_FILE);
            std::fs::create_dir_all(&failing_disk).unwrap();

            change(&mut data.kept);
            data.write_the_kept_settings();
            assert_eq!(
                data.writer.flush(0.0).len(),
                1,
                "field {at}: the save onto a failing disk failed"
            );
            std::fs::remove_dir(&failing_disk).unwrap();

            data.kept = KeptSettings::default();
            data.write_the_kept_settings();
            let another = changes[(at + 1) % changes.len()];
            another(&mut data.kept);
            data.write_the_kept_settings();
            assert!(
                data.writer.flush(0.0).is_empty(),
                "field {at}: the disk works again"
            );

            let mut wanted = KeptSettings::default();
            another(&mut wanted);
            assert_eq!(
                KeptSettings::load(&Prefs::at(&failing_disk)),
                wanted,
                "field {at}: the file"
            );
            assert_eq!(
                AppData::load(Some(&dir), &AppWake::default()).kept,
                wanted,
                "field {at}: a fresh load"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn the_save_after_one_that_failed_on_an_unreadable_file_writes_both_changes() {
        let dir =
            std::env::temp_dir().join(format!("prism-appdata-unreadable-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(SETTINGS_FILE);
        let mut data = AppData::load(Some(&dir), &AppWake::default());
        std::fs::create_dir_all(&file).unwrap();
        let changes = a_change_to_each_kept_field();
        changes[0](&mut data.kept);
        data.write_the_kept_settings();
        assert_eq!(
            data.writer.flush(0.0).len(),
            1,
            "the save onto an unreadable file failed"
        );
        std::fs::remove_dir(&file).unwrap();
        changes[1](&mut data.kept);
        data.write_the_kept_settings();
        assert!(data.writer.flush(0.0).is_empty(), "the disk works again");
        let mut wanted = KeptSettings::default();
        changes[0](&mut wanted);
        changes[1](&mut wanted);
        assert_eq!(KeptSettings::load(&Prefs::at(&file)), wanted);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_save_keeps_the_keys_this_build_does_not_know() {
        let dir =
            std::env::temp_dir().join(format!("prism-appdata-later-build-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join(SETTINGS_FILE);
        std::fs::write(&file, br#"{"a.later.build": 7}"#).unwrap();
        let mut data = AppData::load(Some(&dir), &AppWake::default());
        a_change_to_each_kept_field()[0](&mut data.kept);
        data.write_the_kept_settings();
        assert!(data.writer.flush(0.0).is_empty());
        let on_disk: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(on_disk["a.later.build"], 7, "{on_disk}");
        assert_eq!(KeptSettings::load(&Prefs::at(&file)), data.kept);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_revert_after_a_failed_save_onto_an_unreadable_file_undoes_every_field_it_tried() {
        let dir = std::env::temp_dir().join(format!(
            "prism-appdata-revert-every-field-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let file = dir.join(SETTINGS_FILE);
        std::fs::create_dir_all(&file).unwrap();
        let mut on_disk = SettingsOnDisk {
            prefs: Prefs::at(&file),
        };
        let believed_on_disk = KeptSettings::load(&on_disk.prefs);
        let changes = a_change_to_each_kept_field();
        let mut tried = believed_on_disk.clone();
        changes[0](&mut tried);
        changes[1](&mut tried);
        let one_at_a_time = |field: &dyn Fn(&mut KeptSettings)| {
            let mut one = believed_on_disk.clone();
            field(&mut one);
            one
        };
        let (first, second) = (one_at_a_time(&changes[0]), one_at_a_time(&changes[1]));
        assert!(
            first
                .store_changed_fields(&believed_on_disk, &mut on_disk.prefs)
                .is_err(),
            "the file is a folder"
        );
        assert!(
            second
                .store_changed_fields(&believed_on_disk, &mut on_disk.prefs)
                .is_err()
        );
        assert_eq!(
            KeptSettings::load(&on_disk.prefs),
            tried,
            "both tried values are in memory, as when the disk fails between them"
        );
        on_disk.forget_the_values_that_did_not_reach_the_disk(&tried, &believed_on_disk);
        assert_eq!(
            KeptSettings::load(&on_disk.prefs),
            believed_on_disk,
            "memory keeps no value the disk did not get"
        );
        std::fs::remove_dir(&file).unwrap();
        on_disk.write(&tried).unwrap();
        assert_eq!(
            KeptSettings::load(&Prefs::at(&file)),
            tried,
            "after recovery both fields reach the file"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn file_name_sanitises_whitespace_and_leading_dots() {
        assert_eq!(file_name(" .foo.xml"), "foo.xml");
        assert_eq!(file_name(" . . .bar.XML "), "bar.xml");
        assert_eq!(file_name(" . . "), "lens profile.xml");
        assert_eq!(file_name("dir/sub\\..hidden.xml"), "hidden.xml");
        assert_eq!(file_name("my lens"), "my lens.xml");
    }

    #[test]
    fn remove_lens_profile_ignores_unlisted_and_traversal_names() {
        let dir = std::env::temp_dir().join(format!(
            "prism-appdata-rm-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let sentinel = dir.join("settings.json");
        std::fs::write(&sentinel, b"{}").unwrap();
        let mut data = AppData::load(Some(&dir), &AppWake::default());
        data.add_lens_profile("ok.xml", SAMPLE_XML.as_bytes())
            .unwrap();
        assert!(data.remove_lens_profile("../settings.json").is_ok());
        assert!(sentinel.exists());
        assert_eq!(data.lens_profiles().len(), 1);
        assert!(data.remove_lens_profile("ok.xml").is_ok());
        assert!(data.lens_profiles().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn load_skips_non_regular_entries_and_caps_reads() {
        let dir = std::env::temp_dir().join(format!(
            "prism-appdata-load-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let lens_dir = dir.join(LENS_DIR);
        std::fs::create_dir_all(lens_dir.join("subdir.xml")).unwrap();
        let regular = lens_dir.join("real.xml");
        std::fs::write(&regular, SAMPLE_XML.as_bytes()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&regular, lens_dir.join("link.xml")).unwrap();

        let data = AppData::load(Some(&dir), &AppWake::default());
        let names: Vec<&str> = data
            .lens_profiles()
            .iter()
            .map(|f| f.name.as_str())
            .collect();
        assert_eq!(names, ["real.xml"]);

        let capped = read_capped(std::io::repeat(b'a')).unwrap();
        assert_eq!(capped.len(), MAX_PROFILE_BYTES + 1);
        assert!(parse(&capped).is_err());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
