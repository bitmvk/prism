use crate::settings::Settings;
use prism_core::Engine;
use prism_tools::lensfun::{self, Db};
use rune::prefs::Prefs;
use std::path::{Path, PathBuf};

const SETTINGS_FILE: &str = "settings.json";
const ANDROID_MANIFEST_PACKAGE: &str = "app.prism.editor";
const LENS_DIR: &str = "lens-profiles";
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
    pub(crate) profiles: Result<Db, String>,
}

pub(crate) struct AppData {
    dir: Option<PathBuf>,
    settings: Prefs,
    linked_folders: Vec<String>,
    lens_profiles: Vec<LensProfileFile>,
}

impl AppData {
    pub(crate) fn load(dir: Option<&Path>) -> Self {
        let Some(dir) = dir else {
            return Self::with(None, Prefs::memory(), Vec::new());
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
        Self::with(Some(dir.to_path_buf()), Prefs::at(dir.join(SETTINGS_FILE)), lens_profiles)
    }

    fn with(dir: Option<PathBuf>, settings: Prefs, lens_profiles: Vec<LensProfileFile>) -> Self {
        let linked_folders = settings.get(LINKED_FOLDERS_KEY).unwrap_or_default();
        Self { dir, settings, linked_folders, lens_profiles }
    }

    pub(crate) fn dir(&self) -> Option<&Path> {
        self.dir.as_deref()
    }

    pub(crate) fn hide_first_layer_warning(&self) -> bool {
        self.settings.get(HIDE_FIRST_LAYER_WARNING_KEY).unwrap_or(false)
    }

    pub(crate) fn set_hide_first_layer_warning(&mut self) -> Result<(), String> {
        self.settings
            .set(HIDE_FIRST_LAYER_WARNING_KEY, &true)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn model_secs(&self, id: &str) -> Option<f32> {
        let all: std::collections::HashMap<String, f32> = self.settings.get(AI_MODEL_SECS_KEY)?;
        all.get(id).copied()
    }

    pub(crate) fn set_model_secs(&mut self, id: &str, secs: f32) -> Result<(), String> {
        let mut all: std::collections::HashMap<String, f32> =
            self.settings.get(AI_MODEL_SECS_KEY).unwrap_or_default();
        all.insert(id.to_string(), secs);
        self.settings.set(AI_MODEL_SECS_KEY, &all).map_err(|e| e.to_string())
    }

    pub(crate) fn linked_folders(&self) -> &[String] {
        &self.linked_folders
    }

    pub(crate) fn set_linked_folders(&mut self, folders: &[String]) -> Result<(), String> {
        self.linked_folders = folders.to_vec();
        self.settings
            .set(LINKED_FOLDERS_KEY, &self.linked_folders)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn settings(&self) -> Settings {
        Settings::load(&self.settings)
    }

    pub(crate) fn save_settings(&mut self, settings: &Settings) -> Result<(), String> {
        settings
            .store_changed_fields(&mut self.settings)
            .map_err(|e| e.to_string())
    }

    pub(crate) fn lens_profiles(&self) -> &[LensProfileFile] {
        &self.lens_profiles
    }

    pub(crate) fn add_lens_profile(&mut self, name: &str, bytes: &[u8]) -> Result<String, String> {
        let profiles = parse(bytes)?;
        let name = file_name(name);
        if let Some(dir) = &self.dir {
            let lens_dir = dir.join(LENS_DIR);
            std::fs::create_dir_all(&lens_dir).map_err(|e| format!("can't save it: {e}"))?;
            let tmp = lens_dir.join(format!(".{name}.tmp"));
            std::fs::write(&tmp, bytes)
                .and_then(|()| std::fs::rename(&tmp, lens_dir.join(&name)))
                .map_err(|e| {
                    let _ = std::fs::remove_file(&tmp);
                    format!("can't save it: {e}")
                })?;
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
        let all: Vec<Db> = self
            .lens_profiles
            .iter()
            .filter_map(|f| f.profiles.as_ref().ok().cloned())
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

fn parse(bytes: &[u8]) -> Result<Db, String> {
    if bytes.len() > MAX_PROFILE_BYTES {
        return Err("the file is too large for a lens profile".into());
    }
    let xml = std::str::from_utf8(bytes).map_err(|_| "not a text (XML) file".to_string())?;
    Db::from_xml(xml)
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
mod tests {
    use super::*;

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
        let mut data = AppData::load(Some(&dir));
        assert_eq!(data.settings(), Settings::default());
        let set = Settings {
            photo_drag: PhotoDrag::AdjustWhenNotZoomed,
            pinned_tools: Some(vec!["builtin.hsl".into(), "masks".into()]),
            ..Settings::default()
        };
        data.save_settings(&set).unwrap();
        assert_eq!(AppData::load(Some(&dir)).settings(), set);

        data.settings
            .set(crate::settings::PHOTO_DRAG, &"sideways")
            .unwrap();
        let back = AppData::load(Some(&dir)).settings();
        assert_eq!(back.photo_drag, PhotoDrag::default());
        assert_eq!(back.pinned_tools, set.pinned_tools);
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
        let mut data = AppData::load(Some(&dir));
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

        let data = AppData::load(Some(&dir));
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
