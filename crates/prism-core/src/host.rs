use crate::color::WorkingSpace;
use crate::geom::Size;
use crate::io::LensInfo;
use crate::tool::CpuImage;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(
    Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(try_from = "String", into = "String")]
pub struct ModelId(String);

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "`{0}` is not a model id: ids use letters, digits, `.`, `-` and `_`, and do not start with `.`"
)]
pub struct NotAModelId(String);

impl ModelId {
    pub fn new(written_in_code: &'static str) -> Self {
        Self::try_from(written_in_code.to_string()).unwrap_or_else(|e| panic!("{e}"))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl TryFrom<String> for ModelId {
    type Error = NotAModelId;

    fn try_from(id: String) -> Result<Self, NotAModelId> {
        let names_one_visible_folder = !id.is_empty()
            && !id.starts_with('.')
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'));
        match names_one_visible_folder {
            true => Ok(Self(id)),
            false => Err(NotAModelId(id)),
        }
    }
}

impl From<&'static str> for ModelId {
    fn from(written_in_code: &'static str) -> Self {
        Self::new(written_in_code)
    }
}

impl From<ModelId> for String {
    fn from(id: ModelId) -> Self {
        id.0
    }
}

impl std::fmt::Display for ModelId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub trait Ml: Send + Sync {
    fn models(&self, kind: MlKind) -> Vec<ModelId>;

    fn settings(&self) -> &MlSettings;

    fn choose(&self, request: &MlRequest, input: Size) -> Result<MlChoice, String>;

    fn run(
        &self,
        chosen: &MlChoice,
        request: &MlRequest,
        image: &CpuImage,
        working: &WorkingSpace,
    ) -> Result<MlMask, String>;

    fn input_size(&self, request: &MlRequest, source: Size) -> Option<u32>;
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MlRequest {
    pub model: Option<ModelId>,
    pub quality: MlQuality,
    pub second_pass: bool,
    pub matting: Option<MattingStage>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MattingStage {
    pub preferred: Option<ModelId>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MlChoice {
    pub model: ModelId,
    pub matting: MattingChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MattingChoice {
    NotAsked,
    Runs(ModelId),
    Skipped(String),
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct MlRun {
    pub request: MlRequest,
    pub input: Size,
    pub chose: MlChoice,
}

impl MlRun {
    const A_HOST_THAT_CAN_NO_LONGER_RUN_THE_REQUEST_KEEPS_THE_BAKE: bool = true;

    pub fn still_holds_for(&self, host: &HostData) -> bool {
        let Some(ml) = host.ml() else {
            return Self::A_HOST_THAT_CAN_NO_LONGER_RUN_THE_REQUEST_KEEPS_THE_BAKE;
        };
        let installed = ml.models(MlKind::Subject);
        let its_model_was_removed_while_others_remain =
            !installed.is_empty() && !installed.contains(&self.chose.model);
        if its_model_was_removed_while_others_remain {
            return false;
        }
        match ml.choose(&self.request, self.input) {
            Ok(now) => now == self.chose,
            Err(_) => Self::A_HOST_THAT_CAN_NO_LONGER_RUN_THE_REQUEST_KEEPS_THE_BAKE,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct MlMask {
    pub size: Size,
    pub values: Vec<f32>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MlSettings {
    pub subject_model: Option<ModelId>,
    pub second_pass: bool,
    pub matting: bool,
    pub matting_model: Option<ModelId>,
}

impl MlSettings {
    pub fn value(&self, setting: MlSetting) -> MlSettingValue {
        match setting {
            MlSetting::SubjectModel => MlSettingValue::Model(self.subject_model.clone()),
            MlSetting::SecondPass => MlSettingValue::Flag(self.second_pass),
            MlSetting::Matting => MlSettingValue::Flag(self.matting),
            MlSetting::MattingModel => MlSettingValue::Model(self.matting_model.clone()),
        }
    }
}

#[derive(
    Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, serde::Serialize, serde::Deserialize,
)]
#[serde(rename_all = "snake_case")]
pub enum MlSetting {
    SubjectModel,
    SecondPass,
    Matting,
    MattingModel,
}

impl MlSetting {
    pub const ALL: [MlSetting; 4] = [
        Self::SubjectModel,
        Self::SecondPass,
        Self::Matting,
        Self::MattingModel,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Self::SubjectModel => "subject_model",
            Self::SecondPass => "second_pass",
            Self::Matting => "matting",
            Self::MattingModel => "matting_model",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
pub enum MlSettingValue {
    Flag(bool),
    Model(Option<ModelId>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MlKind {
    Subject,
    Matting,
}

impl MlKind {
    pub const ALL: [MlKind; 2] = [Self::Subject, Self::Matting];
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MlQuality {
    Fast,
    Balanced,
    Best,
}

impl MlQuality {
    pub const ALL: [Self; 3] = [Self::Fast, Self::Balanced, Self::Best];

    pub fn key(self) -> &'static str {
        match self {
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::Best => "best",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|quality| quality.key() == key)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct LensProfile {
    pub lens: String,
    pub k: [f32; 3],
    pub imported: bool,
}

pub trait LensProfiles: Send + Sync {
    fn profile(&self, lens: &LensInfo) -> Option<LensProfile>;
}

#[derive(Clone, Default)]
pub struct HostData {
    ml: Option<Arc<dyn Ml>>,
    lens_profiles: Option<Arc<dyn LensProfiles>>,
    generation: u64,
}

fn next_generation() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

impl HostData {
    pub fn ml(&self) -> Option<&Arc<dyn Ml>> {
        self.ml.as_ref()
    }

    pub fn ml_settings(&self) -> MlSettings {
        self.ml
            .as_ref()
            .map(|ml| ml.settings().clone())
            .unwrap_or_default()
    }

    pub fn lens_profiles(&self) -> Option<&dyn LensProfiles> {
        self.lens_profiles.as_deref()
    }

    pub fn with_ml(&self, ml: Option<Arc<dyn Ml>>) -> Self {
        Self {
            ml,
            lens_profiles: self.lens_profiles.clone(),
            generation: next_generation(),
        }
    }

    pub fn with_lens_profiles(&self, lens_profiles: Option<Arc<dyn LensProfiles>>) -> Self {
        Self {
            ml: self.ml.clone(),
            lens_profiles,
            generation: next_generation(),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    fn is_empty(&self) -> bool {
        self.ml.is_none() && self.lens_profiles.is_none()
    }
}

impl PartialEq for HostData {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation || self.is_empty() && other.is_empty()
    }
}

impl std::fmt::Debug for HostData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "HostData(ml: {}, lens profiles: {}, generation {})",
            self.ml.is_some(),
            self.lens_profiles.is_some(),
            self.generation
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_id_names_one_visible_folder_however_it_is_made() {
        for bad in [
            "",
            ".",
            "..",
            ".hidden",
            ".isnet.new",
            "a/b",
            "../up",
            "a b",
            "é",
        ] {
            assert_eq!(
                ModelId::try_from(bad.to_string()),
                Err(NotAModelId(bad.to_string()))
            );
            assert!(
                serde_json::from_value::<ModelId>(bad.into()).is_err(),
                "{bad:?}"
            );
        }
        for good in ["isnet-general", "bench.isnet_8bit", "modnet-512", "a..b"] {
            let id = ModelId::try_from(good.to_string()).unwrap();
            assert_eq!(serde_json::to_value(&id).unwrap(), good);
            assert_eq!(serde_json::from_value::<ModelId>(good.into()).unwrap(), id);
        }
    }

    #[test]
    fn a_bake_record_an_older_build_wrote_reads_and_writes_back_byte_for_byte() {
        let old = r#"{"request":{"model":"isnet-general","quality":"best","second_pass":true,"matting":{"preferred":"modnet-512"}},"input":{"w":640,"h":480},"chose":{"model":"isnet-general","matting":{"runs":"modnet-512"}}}"#;
        let run: MlRun = serde_json::from_str(old).unwrap();
        assert_eq!(run.chose.model, ModelId::new("isnet-general"));
        assert_eq!(
            run.chose.matting,
            MattingChoice::Runs(ModelId::new("modnet-512"))
        );
        assert_eq!(serde_json::to_string(&run).unwrap(), old);
    }

    struct NoProfiles;

    impl LensProfiles for NoProfiles {
        fn profile(&self, _: &LensInfo) -> Option<LensProfile> {
            None
        }
    }

    #[test]
    fn host_data_made_apart_is_equal_only_when_both_are_empty() {
        let with_profiles =
            || HostData::default().with_lens_profiles(Some(Arc::new(NoProfiles) as Arc<_>));
        let one = with_profiles();
        assert_eq!(one, one.clone());
        assert_ne!(one, with_profiles());
        assert_ne!(one.generation(), with_profiles().generation());
        assert_eq!(HostData::default(), one.with_lens_profiles(None));
    }
}
