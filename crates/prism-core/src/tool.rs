use crate::geom::{Pt, Rect, Size};
use crate::host::{HostData, MlRun, MlSetting, MlSettingValue};
use crate::params::{
    OptionKey, ParamError, ParamKind, ParamPath, ParamSchema, ParamValue, ParamWrites, Params,
};
use crate::util::ContentHash;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::hash::{Hash, Hasher};
use std::pin::Pin;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ToolId(pub String);

pub const RETIRED_BUILTIN_NAMESPACE: &str = "builtin";
const NAMESPACE_THE_BUILTINS_MOVED_TO: &str = "bitmvk";

impl ToolId {
    pub fn new(s: &str) -> Self {
        Self(s.to_string())
    }

    pub fn from_saved(saved: &str) -> Self {
        match saved.split_once('.') {
            Some((RETIRED_BUILTIN_NAMESPACE, name)) => {
                Self(format!("{NAMESPACE_THE_BUILTINS_MOVED_TO}.{name}"))
            }
            _ => Self::new(saved),
        }
    }
}

impl std::fmt::Display for ToolId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Icon {
    Svg(String),
    Raster(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    Mosaic,
    Rgb,
    Mask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolOutput {
    Image,
    Mask,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Early,
    Middle,
    Late,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Category {
    Light,
    Color,
    Effects,
    Detail,
    Optics,
    Geometry,
    Masking,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Advisory {
    Before(ToolId),
    After(ToolId),
}

impl Advisory {
    pub fn other(&self) -> &ToolId {
        match self {
            Advisory::Before(t) | Advisory::After(t) => t,
        }
    }
}

#[derive(Clone, Debug)]
pub enum ToolKind {
    Pixel { wgsl: String },
    RangeMask { wgsl: String },
    Brush(BrushDef),
    Filter(FilterGraph),
    Geometry(GeometryDef),
    Demosaic(DemosaicDef),
}

#[derive(Clone, Debug)]
pub struct BrushDef {
    pub wgsl: String,
    pub strokes: String,
    pub image_when: Vec<ParamPath>,
}

#[derive(Clone, Debug)]
pub struct DemosaicDef {
    pub graph: FilterGraph,
    pub patterns: Vec<[u32; 2]>,
}

impl ToolKind {
    pub fn pixel_wgsl(&self) -> Option<&str> {
        match self {
            ToolKind::Pixel { wgsl }
            | ToolKind::RangeMask { wgsl }
            | ToolKind::Brush(BrushDef { wgsl, .. }) => Some(wgsl),
            ToolKind::Filter(g) => g.pixel.as_ref().map(|p| p.wgsl.as_str()),
            ToolKind::Geometry(_) | ToolKind::Demosaic(_) => None,
        }
    }

    pub fn is_pixel_shader(&self) -> bool {
        matches!(
            self,
            ToolKind::Pixel { .. } | ToolKind::RangeMask { .. } | ToolKind::Brush(_)
        )
    }

    pub fn graph(&self) -> Option<&FilterGraph> {
        match self {
            ToolKind::Filter(g) => Some(g),
            ToolKind::Demosaic(d) => Some(&d.graph),
            _ => None,
        }
    }
}

impl DemosaicDef {
    pub fn supports(&self, cfa: &crate::io::Cfa) -> bool {
        self.patterns.is_empty() || self.patterns.contains(&[cfa.width, cfa.height])
    }
}

#[derive(Clone, Debug)]
pub struct FilterGraph {
    pub passes: Vec<Pass>,
    pub output: String,
    pub pixel: Option<PixelShortcut>,
}

#[derive(Clone, Debug)]
pub struct PixelShortcut {
    pub wgsl: String,
    pub covers: Vec<String>,
}

impl FilterGraph {
    pub fn pixel_covers(&self, pass: &Pass) -> bool {
        self.pixel
            .as_ref()
            .is_some_and(|p| p.covers.contains(&pass.name))
    }

    pub(crate) fn reads_coverage(&self) -> bool {
        (self.passes.iter()).any(|p| p.reads.contains(&TexRef::Coverage))
    }

    pub(crate) fn still_needs(&self, texture: &str, passes_to_run: &[Pass]) -> bool {
        let is_the_texture = |t: &TexRef| matches!(t, TexRef::Intermediate(n) if n == texture);
        self.output == texture
            || passes_to_run
                .iter()
                .any(|p| p.reads.iter().chain(&p.fallback).any(is_the_texture))
    }
}

#[derive(Clone, Debug)]
pub struct Pass {
    pub name: String,
    pub wgsl: String,
    pub form: PassForm,
    pub reads: Vec<TexRef>,
    pub writes: TexDecl,
    pub when: When,
    pub fallback: Option<TexRef>,
    pub reach: Option<Reach>,
}

pub(crate) enum WhenSkipped<'p> {
    Reads(&'p TexRef),
    LeavesZeros,
    MakesNothing,
}

impl Pass {
    pub(crate) fn when_skipped(&self) -> WhenSkipped<'_> {
        match (&self.fallback, &self.when) {
            (Some(fallback), _) => WhenSkipped::Reads(fallback),
            (None, When::Hook) => WhenSkipped::LeavesZeros,
            (None, _) => WhenSkipped::MakesNothing,
        }
    }
}

enum RunsAsDeclared {
    Yes,
    No,
    TheHookDecides,
}

#[derive(Clone, Debug, PartialEq)]
pub enum When {
    Always,
    AnyChanged(Vec<ParamPath>),
    Hook,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Reach {
    pub length: ReachLength,
    pub along: Along,
}

impl Reach {
    fn key_of_its_reads(&self, params: &Params) -> u64 {
        match &self.length {
            ReachLength::Terms(terms) => {
                let read = terms.param.as_ref().and_then(|p| params.at(&p.path));
                read.content_hash()
            }
            ReachLength::Hook => params.content_hash(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ReachLength {
    Terms(ReachTerms),
    Hook,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ReachTerms {
    pub render_px: f32,
    pub source_px: f32,
    pub param: Option<ParamReach>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ParamReach {
    pub path: ParamPath,
    pub times: f32,
}

impl ReachTerms {
    fn in_render_px(&self, params: &Params, render_px_per_source_px: f32) -> f32 {
        let from_param = self.param.as_ref().map_or(0.0, |p| {
            params.at_as::<f32>(&p.path).unwrap_or(0.0) * render_px_per_source_px * p.times
        });
        self.render_px + self.source_px * render_px_per_source_px + from_param
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Along {
    #[default]
    Both,
    X,
    Y,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Length {
    RenderPx(f32),
    SourcePx(f32),
}

impl Length {
    pub fn in_render_px(self, render_px_per_source_px: f32) -> f32 {
        match self {
            Length::RenderPx(v) => v,
            Length::SourcePx(v) => v * render_px_per_source_px,
        }
    }
}

const FARTHEST_REACH_OF_A_PASS_PX: f32 = (1 << 20) as f32;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReachPx {
    pub x: u32,
    pub y: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlannedPasses {
    runs: Vec<bool>,
    reach: ReachPx,
}

#[derive(Clone, Copy)]
enum PlannedTexture {
    OneTexelOfZeros,
    ReachingIntoTheInput(ReachPx),
}

impl PlannedTexture {
    fn reach(self) -> ReachPx {
        match self {
            PlannedTexture::OneTexelOfZeros => ReachPx::NONE,
            PlannedTexture::ReachingIntoTheInput(reach) => reach,
        }
    }
}

impl PlannedPasses {
    fn of_a_kind_without_passes(reach: ReachPx) -> Self {
        Self {
            runs: Vec::new(),
            reach,
        }
    }

    pub fn runs(&self, pass: usize) -> bool {
        self.runs[pass]
    }

    pub fn reach(&self) -> ReachPx {
        self.reach
    }
}

impl ReachPx {
    pub const NONE: ReachPx = ReachPx { x: 0, y: 0 };

    pub fn farthest_of(self, other: ReachPx) -> ReachPx {
        ReachPx {
            x: self.x.max(other.x),
            y: self.y.max(other.y),
        }
    }

    pub fn then_reaching(self, px: u32, along: Along) -> ReachPx {
        match along {
            Along::Both => ReachPx {
                x: self.x + px,
                y: self.y + px,
            },
            Along::X => ReachPx {
                x: self.x + px,
                ..self
            },
            Along::Y => ReachPx {
                y: self.y + px,
                ..self
            },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassForm {
    Run,
    Raw(PassWrites),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PassWrites {
    EveryTexel,
    SomeTexels,
}

impl PassForm {
    pub fn writes_every_texel(self) -> bool {
        matches!(self, PassForm::Run | PassForm::Raw(PassWrites::EveryTexel))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TexRef {
    Input,
    Mask,
    Coverage,
    Intermediate(String),
}

#[derive(Clone, Debug)]
pub struct TexDecl {
    pub name: String,
    pub scale: f32,
    pub format: TexFormat,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TexFormat {
    Rgba16f,
    Rgba32f,
    R32f,
}

#[derive(Clone, Debug)]
pub struct GeometryDef {
    pub inverse_wgsl: String,
    pub frame: FrameEffect,
    pub crop: Option<CropControls>,
    pub guides: Option<LineGuides>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CropControls {
    pub rect: ParamPath,
    pub aspect: ParamPath,
    pub orientation: ParamPath,
    pub fill: Option<ParamPath>,
    pub perspective: Option<PerspectiveCrop>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PerspectiveCrop {
    pub aspect_option: OptionKey,
    pub corners: ParamPath,
}

impl PerspectiveCrop {
    pub const CORNER_FIELDS: [&str; 4] = ["top_left", "top_right", "bottom_right", "bottom_left"];
}

impl CropControls {
    pub const HOOKS: [Hook; 3] = [Hook::Uncropped, Hook::Cropping, Hook::Framings];
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LineGuides {
    pub lines: ParamPath,
    pub at_most: usize,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Framing {
    pub width_over_height: Option<f32>,
    pub landscape: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameEffect {
    #[default]
    Keeps,
    Changes,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Ctx {
    pub scale: f32,
    pub source_size: Size,
    pub frame: Rect,
    pub lens: Option<Arc<crate::io::LensInfo>>,
    pub shading: Option<Arc<crate::io::GainMap>>,
    pub lens_warp: Option<Arc<crate::io::LensWarp>>,
    pub as_shot: Option<crate::color::Cct>,
    pub camera: Option<Arc<crate::calibration::CameraCalibration>>,
    pub host: crate::host::HostData,
}

impl Ctx {
    pub fn new(scale: f32, source_size: Size, frame: Rect) -> Self {
        Self {
            scale,
            source_size,
            frame,
            lens: None,
            shading: None,
            lens_warp: None,
            as_shot: None,
            camera: None,
            host: crate::host::HostData::default(),
        }
    }
}

pub type HandleId = String;

#[derive(Clone, Debug, PartialEq)]
pub enum HandleShape {
    Point,
    Line(Pt),
    Ellipse { rx: f32, ry: f32, angle: f32 },
    Rect(Rect),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub id: HandleId,
    pub shape: HandleShape,
    pub at: Pt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Begin,
    Move,
    End,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeEvent {
    pub phase: Phase,
    pub at: Pt,
    pub pressure: f32,
}

#[derive(Clone, Debug)]
pub struct CpuImage {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
}

pub struct BakeCtx {
    pub input: CpuImage,
    pub working: crate::color::WorkingSpace,
    pub ctx: Ctx,
    pub params: Params,
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BakeMode {
    #[default]
    Auto,
    Manual,
}

#[derive(Clone, Debug)]
pub struct ProbeCtx {
    pub input: CpuImage,
    pub working: crate::color::WorkingSpace,
    pub ctx: Ctx,
}

pub type ProbeNeededFn = Arc<dyn Fn(&Params, &Ctx) -> HookResult<bool> + Send + Sync>;
pub type ProbeComputeFn =
    Arc<dyn Fn(&Params, &ProbeCtx) -> Recorded<HookResult<ProbeValue>> + Send + Sync>;

#[derive(Clone, Debug, PartialEq)]
pub enum ParamReads {
    Everything,
    Paths(Vec<ParamPath>),
}

impl ParamReads {
    pub fn of_paths(paths: impl IntoIterator<Item = ParamPath>) -> Self {
        let mut paths: Vec<ParamPath> = paths.into_iter().collect();
        paths.sort_by_cached_key(ParamPath::to_string);
        paths.dedup();
        Self::Paths(paths)
    }

    pub fn values_in(&self, params: &Params) -> u64 {
        self.values_in_where(params, |_| true)
    }

    pub fn values_in_where(
        &self,
        params: &Params,
        counts: impl Fn(&crate::params::ParamValue) -> bool,
    ) -> u64 {
        match self {
            ParamReads::Everything => {
                let all: Vec<(&str, &crate::params::ParamValue)> =
                    params.iter().filter(|(_, v)| counts(v)).collect();
                (0u8, all).content_hash()
            }
            ParamReads::Paths(paths) => {
                let read: Vec<(String, Option<&crate::params::ParamValue>)> = (paths.iter())
                    .map(|p| (p.to_string(), params.at(p).filter(|v| counts(v))))
                    .collect();
                (1u8, read).content_hash()
            }
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostValuesRead {
    #[serde(flatten)]
    settings: BTreeMap<MlSetting, MlSettingValue>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    ml_runs: Vec<MlRun>,
}

impl HostValuesRead {
    pub fn note(&mut self, setting: MlSetting, value: MlSettingValue) {
        self.settings.insert(setting, value);
    }

    pub fn note_ml_run(&mut self, run: MlRun) {
        if !self.ml_runs.contains(&run) {
            self.ml_runs.push(run);
        }
    }

    pub fn settings(&self) -> impl Iterator<Item = MlSetting> + '_ {
        self.settings.keys().copied()
    }

    pub fn ml_runs(&self) -> &[MlRun] {
        &self.ml_runs
    }

    pub fn is_empty(&self) -> bool {
        self.settings.is_empty() && self.ml_runs.is_empty()
    }

    pub fn still_hold_for(&self, host: &HostData) -> bool {
        let now = host.ml_settings();
        let settings_hold = self
            .settings
            .iter()
            .all(|(&setting, read)| now.value(setting) == *read);
        settings_hold && self.ml_runs.iter().all(|run| run.still_holds_for(host))
    }

    fn with(mut self, more: HostValuesRead) -> Self {
        self.settings.extend(more.settings);
        for run in more.ml_runs {
            self.note_ml_run(run);
        }
        self
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ValuesABakeRead {
    params: BTreeMap<String, Option<crate::params::ParamValue>>,
    #[serde(default, skip_serializing_if = "HostValuesRead::is_empty")]
    host: HostValuesRead,
}

impl ValuesABakeRead {
    pub fn of<T>(bake: &Recorded<T>, params: &Params) -> Self {
        let not_a_blob =
            |v: &&crate::params::ParamValue| !matches!(v, crate::params::ParamValue::Blob(_));
        let read = match &bake.reads {
            ParamReads::Everything => (params.iter())
                .filter(|(_, v)| not_a_blob(v))
                .map(|(k, v)| (k.to_string(), Some(v.clone())))
                .collect(),
            ParamReads::Paths(paths) => (paths.iter())
                .map(|p| (p, params.at(p)))
                .filter(|(_, v)| v.as_ref().is_none_or(not_a_blob))
                .map(|(p, v)| (p.to_string(), v.cloned()))
                .collect(),
        };
        Self {
            params: read,
            host: bake.host.clone(),
        }
    }

    pub(crate) fn follow_admitted_params(&mut self, saved: &Params, admitted: &Params) {
        for (path, read) in &mut self.params {
            let Ok(path) = ParamPath::parse(path) else {
                continue;
            };
            if read.as_ref() == saved.at(&path) {
                *read = admitted.at(&path).cloned();
            }
        }
    }

    pub fn still_hold_for(&self, params: &Params, host: &HostData) -> bool {
        let params_hold = self.params.iter().all(|(path, read)| {
            let now = ParamPath::parse(path).ok().and_then(|p| params.at(&p));
            now == read.as_ref()
        });
        params_hold && self.host.still_hold_for(host)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recorded<T> {
    pub value: T,
    pub reads: ParamReads,
    pub host: HostValuesRead,
}

impl<T> Recorded<T> {
    pub fn new(value: T, reads: ParamReads, host: HostValuesRead) -> Self {
        Self { value, reads, host }
    }

    pub fn reading_everything(value: T) -> Self {
        Self {
            value,
            reads: ParamReads::Everything,
            host: HostValuesRead::default(),
        }
    }

    pub fn also_reading<U>(self, more: &Recorded<U>) -> Self {
        let reads = match (self.reads, &more.reads) {
            (ParamReads::Paths(mut a), ParamReads::Paths(b)) => {
                a.extend(b.iter().cloned());
                a.sort_by_key(|p| p.to_string());
                a.dedup();
                ParamReads::Paths(a)
            }
            _ => ParamReads::Everything,
        };
        Self {
            value: self.value,
            reads,
            host: self.host.with(more.host.clone()),
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> Recorded<U> {
        Recorded {
            value: f(self.value),
            reads: self.reads,
            host: self.host,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProbeValue {
    pub stat: [f32; 4],
    pub data: Vec<f32>,
}

impl ProbeValue {
    pub const MAX_DATA: usize = 65_536;
}

impl From<[f32; 4]> for ProbeValue {
    fn from(stat: [f32; 4]) -> Self {
        Self {
            stat,
            data: Vec::new(),
        }
    }
}

#[derive(Clone)]
pub struct FrameProbe {
    pub needed: Option<ProbeNeededFn>,
    pub compute: ProbeComputeFn,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LensWarpParts {
    pub distortion: bool,
    pub chromatic_aberration: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Blob {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: BlobData,
}

#[derive(Serialize, Deserialize)]
#[serde(remote = "Blob")]
struct BlobFields {
    width: u32,
    height: u32,
    channels: u8,
    data: BlobData,
}

#[derive(Serialize)]
pub(crate) struct SavedBlob<'a>(#[serde(with = "BlobFields")] pub(crate) &'a Blob);

#[derive(Deserialize)]
pub(crate) struct LoadedBlob(#[serde(with = "BlobFields")] pub(crate) Blob);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BlobData {
    F32(Vec<f32>),
    U8(#[serde(with = "base64_bytes")] Vec<u8>),
}

const BLOB_KEY_XXH64_SEED: u64 = 0;
const BLOB_KEY_F32_TAG: u8 = 0;
const BLOB_KEY_U8_TAG: u8 = 1;

impl Blob {
    pub fn content_ref(&self) -> crate::params::BlobRef {
        let Blob {
            width,
            height,
            channels,
            data,
        } = self;
        const _: () = assert!(
            cfg!(target_endian = "little"),
            "a blob's saved key hashes its f32 values as little-endian bytes"
        );
        let mut h = twox_hash::XxHash64::with_seed(BLOB_KEY_XXH64_SEED);
        h.write(&width.to_le_bytes());
        h.write(&height.to_le_bytes());
        h.write(&[*channels]);
        match data {
            BlobData::F32(v) => {
                h.write(&[BLOB_KEY_F32_TAG]);
                h.write(bytemuck::cast_slice(v));
            }
            BlobData::U8(v) => {
                h.write(&[BLOB_KEY_U8_TAG]);
                h.write(v);
            }
        }
        crate::params::BlobRef(format!("{:016x}", h.finish()))
    }
}

impl BlobData {
    pub fn u8_from(values: &[f32]) -> Self {
        Self::U8(
            values
                .iter()
                .map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)
                .collect(),
        )
    }

    pub fn len(&self) -> usize {
        match self {
            Self::F32(v) => v.len(),
            Self::U8(v) => v.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn get(&self, i: usize) -> f32 {
        match self {
            Self::F32(v) => v[i],
            Self::U8(v) => v[i] as f32 / 255.0,
        }
    }
}

impl From<Vec<f32>> for BlobData {
    fn from(v: Vec<f32>) -> Self {
        Self::F32(v)
    }
}

mod base64_bytes {
    use base64::Engine as _;
    use base64::engine::general_purpose::STANDARD;
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&STANDARD.encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        let s = <std::borrow::Cow<'de, str>>::deserialize(d)?;
        STANDARD
            .decode(s.as_bytes())
            .map_err(serde::de::Error::custom)
    }
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum HookFault {
    Errored,
    OverBudget,
    TimedOut,
    OutOfMemory,
    DidNotLoad,
}

impl HookFault {
    pub fn explained_by_its_inputs(self) -> bool {
        matches!(self, HookFault::Errored | HookFault::OverBudget)
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("{reason}")]
pub struct HookError {
    pub reason: String,
    pub fault: HookFault,
}

impl From<String> for HookError {
    fn from(reason: String) -> Self {
        Self {
            reason,
            fault: HookFault::Errored,
        }
    }
}

impl From<&str> for HookError {
    fn from(reason: &str) -> Self {
        reason.to_string().into()
    }
}

pub type HookResult<T> = Result<T, HookError>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Caller {
    Gesture,
    Plan,
}
pub type Baked = Recorded<Result<Vec<(String, Blob)>, String>>;
pub type BakeFn = Arc<dyn Fn(BakeCtx) -> BoxFuture<Baked> + Send + Sync>;
pub type BakeSizeFn = Arc<dyn Fn(&Params, &Ctx) -> HookResult<Recorded<u32>> + Send + Sync>;
pub type RunsFn = Arc<dyn Fn(Caller, &Params, &Ctx, &str) -> HookResult<bool> + Send + Sync>;
pub type ReachFn = Arc<dyn Fn(Caller, &Params, &Ctx, &str) -> HookResult<Length> + Send + Sync>;
pub type PointMap = Arc<dyn Fn(Caller, &[Pt]) -> HookResult<Vec<Pt>> + Send + Sync>;
pub type MapFn = Arc<dyn Fn(Caller, &Params, &Ctx) -> HookResult<PointMap> + Send + Sync>;
pub type BoundsFn = Arc<dyn Fn(Caller, &Params, &Ctx, Rect) -> HookResult<Rect> + Send + Sync>;
pub type HandlesFn = Arc<dyn Fn(Caller, &Params, &Ctx) -> HookResult<Vec<Handle>> + Send + Sync>;
pub type DragFn =
    Arc<dyn Fn(Caller, &Params, &Ctx, &str, Pt) -> HookResult<ParamWrites> + Send + Sync>;
pub type StrokeFn =
    Arc<dyn Fn(Caller, &mut Params, &Ctx, StrokeEvent) -> HookResult<()> + Send + Sync>;
pub type LensWarpFn = Arc<dyn Fn(Caller, &Params) -> HookResult<LensWarpParts> + Send + Sync>;
pub type IdentityFn = Arc<dyn Fn(Caller, &Params) -> HookResult<bool> + Send + Sync>;
pub type MigrateFn = Arc<dyn Fn(u32, Params) -> HookResult<Params> + Send + Sync>;

#[derive(Clone)]
pub struct Migrations {
    pub steps_from: std::collections::BTreeSet<u32>,
    pub run: MigrateFn,
}
pub type OnChangeFn = Arc<
    dyn Fn(Caller, &Params, &Ctx, &ParamPath, Option<&ParamValue>) -> HookResult<ParamWrites>
        + Send
        + Sync,
>;
pub type StatusFn = Arc<
    dyn Fn(Caller, &Params, &Ctx, Option<&ProbeValue>) -> HookResult<Option<String>> + Send + Sync,
>;
pub type PickFn =
    Arc<dyn Fn(Caller, &Params, &Ctx, [f32; 3], bool) -> HookResult<Picked> + Send + Sync>;
pub type UncroppedFn = Arc<dyn Fn(Caller, &Params) -> HookResult<ParamWrites> + Send + Sync>;
pub type WritesFn = Arc<dyn Fn(Caller, &Params, &Ctx) -> HookResult<ParamWrites> + Send + Sync>;
pub type FillBlockedFn =
    Arc<dyn Fn(Caller, &Params, &Ctx) -> HookResult<Option<String>> + Send + Sync>;
pub type FramingsFn =
    Arc<dyn Fn(Caller, &Params, &Ctx) -> HookResult<HashMap<String, Framing>> + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picked {
    pub writes: ParamWrites,
    pub message: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Hook {
    Runs,
    Reach,
    Inverse,
    Forward,
    Bounds,
    Handles,
    Drag,
    Stroke,
    Migrate,
    OnChange,
    Identity,
    BakeSize,
    Bake,
    Probe,
    ProbeNeeded,
    LensWarp,
    Status,
    Pick,
    Uncropped,
    Cropping,
    Cropped,
    Framings,
    FillBlocked,
    OnCtxChange,
}

impl Hook {
    pub const ALL: [Hook; 24] = [
        Hook::Runs,
        Hook::Reach,
        Hook::Inverse,
        Hook::Forward,
        Hook::Bounds,
        Hook::Handles,
        Hook::Drag,
        Hook::Stroke,
        Hook::Migrate,
        Hook::OnChange,
        Hook::Identity,
        Hook::BakeSize,
        Hook::Bake,
        Hook::Probe,
        Hook::ProbeNeeded,
        Hook::LensWarp,
        Hook::Status,
        Hook::Pick,
        Hook::Uncropped,
        Hook::Cropping,
        Hook::Cropped,
        Hook::Framings,
        Hook::FillBlocked,
        Hook::OnCtxChange,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Hook::Runs => "runs",
            Hook::Reach => "reach",
            Hook::Inverse => "inverse",
            Hook::Forward => "forward",
            Hook::Bounds => "bounds",
            Hook::Handles => "handles",
            Hook::Drag => "drag",
            Hook::Stroke => "stroke",
            Hook::Migrate => "migrate",
            Hook::OnChange => "on_change",
            Hook::Identity => "identity",
            Hook::BakeSize => "bake_size",
            Hook::Bake => "bake",
            Hook::Probe => "probe",
            Hook::ProbeNeeded => "probe_needed",
            Hook::LensWarp => "lens_warp",
            Hook::Status => "status",
            Hook::Pick => "pick",
            Hook::Uncropped => "uncropped",
            Hook::Cropping => "cropping",
            Hook::Cropped => "cropped",
            Hook::Framings => "framings",
            Hook::FillBlocked => "fill_blocked",
            Hook::OnCtxChange => "on_ctx_change",
        }
    }

    pub fn named(name: &str) -> Option<Hook> {
        Hook::ALL.into_iter().find(|h| h.name() == name)
    }
}

impl std::fmt::Display for Hook {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

#[derive(Clone, Debug, PartialEq, thiserror::Error)]
#[error("hook `{hook}` failed: {reason}")]
pub struct HookFailure {
    pub hook: Hook,
    pub reason: String,
    pub fault: HookFault,
}

impl HookFailure {
    pub fn of(hook: Hook, error: HookError) -> Self {
        Self {
            hook,
            reason: error.reason,
            fault: error.fault,
        }
    }

    fn left_the_output_without_a_pass(output: &str) -> Self {
        Self {
            hook: Hook::Runs,
            reason: format!(
                "skipped every pass that makes `{output}`, the kind's `output`: one has to run, or have a `fallback` that is made"
            ),
            fault: HookFault::Errored,
        }
    }

    pub fn wrote(hook: Hook, bad_write: ParamError) -> Self {
        Self {
            hook,
            reason: format!("wrote a bad value: {bad_write}"),
            fault: HookFault::Errored,
        }
    }
}

#[must_use = "a hook that failed must be handled, never read as a neutral value"]
#[derive(Clone, Debug, PartialEq)]
pub enum HookOutcome<T> {
    NotDefined,
    Value(T),
    Failed(HookFailure),
}

impl<T> HookOutcome<T> {
    fn of<F: ?Sized>(
        hook: Hook,
        slot: &Option<Arc<F>>,
        call: impl FnOnce(&F) -> HookResult<T>,
    ) -> Self {
        match slot {
            None => HookOutcome::NotDefined,
            Some(f) => match call(f) {
                Ok(v) => HookOutcome::Value(v),
                Err(error) => HookOutcome::Failed(HookFailure::of(hook, error)),
            },
        }
    }

    pub fn map<U>(self, f: impl FnOnce(T) -> U) -> HookOutcome<U> {
        self.and_then(|v| Ok(f(v)))
    }

    pub fn and_then<U>(self, f: impl FnOnce(T) -> Result<U, HookFailure>) -> HookOutcome<U> {
        match self {
            HookOutcome::NotDefined => HookOutcome::NotDefined,
            HookOutcome::Value(v) => match f(v) {
                Ok(u) => HookOutcome::Value(u),
                Err(failure) => HookOutcome::Failed(failure),
            },
            HookOutcome::Failed(failure) => HookOutcome::Failed(failure),
        }
    }

    pub fn defined(self) -> Result<Option<T>, HookFailure> {
        match self {
            HookOutcome::NotDefined => Ok(None),
            HookOutcome::Value(v) => Ok(Some(v)),
            HookOutcome::Failed(f) => Err(f),
        }
    }
}

#[derive(Default)]
pub struct StalledHooks(std::sync::Mutex<HashMap<Hook, HookError>>);

impl StalledHooks {
    fn stalled(&self, hook: Hook) -> Option<HookError> {
        self.lock().get(&hook).cloned()
    }

    fn note(&self, hook: Hook, failure: &HookFailure) {
        if failure.fault == HookFault::TimedOut {
            self.lock().insert(
                hook,
                HookError {
                    reason: failure.reason.clone(),
                    fault: failure.fault,
                },
            );
        }
    }

    pub fn end_gesture(&self) {
        self.lock().clear();
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<Hook, HookError>> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

#[derive(Clone, Default)]
pub struct Callbacks {
    stalled: Arc<StalledHooks>,
    runs: Option<RunsFn>,
    reach: Option<ReachFn>,
    inverse: Option<MapFn>,
    forward: Option<MapFn>,
    bounds: Option<BoundsFn>,
    handles: Option<HandlesFn>,
    drag: Option<DragFn>,
    stroke: Option<StrokeFn>,
    migrate: Option<Migrations>,
    bake: Option<BakeFn>,
    bake_size: Option<BakeSizeFn>,
    on_change: Option<OnChangeFn>,
    frame_probe: Option<FrameProbe>,
    lens_warp: Option<LensWarpFn>,
    identity: Option<IdentityFn>,
    status: Option<StatusFn>,
    pick: Option<PickFn>,
    uncropped: Option<UncroppedFn>,
    cropping: Option<WritesFn>,
    cropped: Option<WritesFn>,
    framings: Option<FramingsFn>,
    fill_blocked: Option<FillBlockedFn>,
    on_ctx_change: Option<WritesFn>,
}

impl Callbacks {
    pub fn stalled(&self) -> &Arc<StalledHooks> {
        &self.stalled
    }

    pub fn defines(&self, hook: Hook) -> bool {
        match hook {
            Hook::Runs => self.runs.is_some(),
            Hook::Reach => self.reach.is_some(),
            Hook::Inverse => self.inverse.is_some(),
            Hook::Forward => self.forward.is_some(),
            Hook::Bounds => self.bounds.is_some(),
            Hook::Handles => self.handles.is_some(),
            Hook::Drag => self.drag.is_some(),
            Hook::Stroke => self.stroke.is_some(),
            Hook::Migrate => self.migrate.is_some(),
            Hook::OnChange => self.on_change.is_some(),
            Hook::Identity => self.identity.is_some(),
            Hook::BakeSize => self.bake_size.is_some(),
            Hook::Bake => self.bake.is_some(),
            Hook::Probe => self.frame_probe.is_some(),
            Hook::ProbeNeeded => self
                .frame_probe
                .as_ref()
                .is_some_and(|p| p.needed.is_some()),
            Hook::LensWarp => self.lens_warp.is_some(),
            Hook::Status => self.status.is_some(),
            Hook::Pick => self.pick.is_some(),
            Hook::Uncropped => self.uncropped.is_some(),
            Hook::Cropping => self.cropping.is_some(),
            Hook::Cropped => self.cropped.is_some(),
            Hook::Framings => self.framings.is_some(),
            Hook::FillBlocked => self.fill_blocked.is_some(),
            Hook::OnCtxChange => self.on_ctx_change.is_some(),
        }
    }

    pub fn set_runs(&mut self, f: RunsFn) {
        self.runs = Some(f);
    }

    pub fn set_reach(&mut self, f: ReachFn) {
        self.reach = Some(f);
    }

    pub fn set_inverse(&mut self, f: MapFn) {
        self.inverse = Some(f);
    }

    pub fn set_forward(&mut self, f: MapFn) {
        self.forward = Some(f);
    }

    pub fn set_bounds(&mut self, f: BoundsFn) {
        self.bounds = Some(f);
    }

    pub fn set_handles(&mut self, f: HandlesFn) {
        self.handles = Some(f);
    }

    pub fn set_drag(&mut self, f: DragFn) {
        self.drag = Some(f);
    }

    pub fn set_stroke(&mut self, f: StrokeFn) {
        self.stroke = Some(f);
    }

    pub fn set_migrate(&mut self, migrations: Migrations) {
        self.migrate = Some(migrations);
    }

    pub fn migration_steps_from(&self) -> std::collections::BTreeSet<u32> {
        self.migrate
            .as_ref()
            .map(|m| m.steps_from.clone())
            .unwrap_or_default()
    }

    pub fn set_bake(&mut self, f: BakeFn) {
        self.bake = Some(f);
    }

    pub fn set_bake_size(&mut self, f: BakeSizeFn) {
        self.bake_size = Some(f);
    }

    pub fn set_on_change(&mut self, f: OnChangeFn) {
        self.on_change = Some(f);
    }

    pub fn set_frame_probe(&mut self, probe: FrameProbe) {
        self.frame_probe = Some(probe);
    }

    pub fn set_lens_warp(&mut self, f: LensWarpFn) {
        self.lens_warp = Some(f);
    }

    pub fn set_identity(&mut self, f: IdentityFn) {
        self.identity = Some(f);
    }

    pub fn set_status(&mut self, f: StatusFn) {
        self.status = Some(f);
    }

    pub fn set_pick(&mut self, f: PickFn) {
        self.pick = Some(f);
    }

    pub fn set_uncropped(&mut self, f: UncroppedFn) {
        self.uncropped = Some(f);
    }

    pub fn set_cropping(&mut self, f: WritesFn) {
        self.cropping = Some(f);
    }

    pub fn set_cropped(&mut self, f: WritesFn) {
        self.cropped = Some(f);
    }

    pub fn set_framings(&mut self, f: FramingsFn) {
        self.framings = Some(f);
    }

    pub fn set_fill_blocked(&mut self, f: FillBlockedFn) {
        self.fill_blocked = Some(f);
    }

    pub fn fill_blocked(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
    ) -> HookOutcome<Option<String>> {
        self.called(caller, Hook::FillBlocked, &self.fill_blocked, |f| {
            f(caller, p, ctx)
        })
    }

    pub fn set_on_ctx_change(&mut self, f: WritesFn) {
        self.on_ctx_change = Some(f);
    }

    pub fn framings(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
    ) -> HookOutcome<HashMap<String, Framing>> {
        self.called(caller, Hook::Framings, &self.framings, |f| {
            f(caller, p, ctx)
        })
    }

    pub fn runs(&self, caller: Caller, p: &Params, ctx: &Ctx, pass: &str) -> HookOutcome<bool> {
        self.called(caller, Hook::Runs, &self.runs, |f| f(caller, p, ctx, pass))
    }

    pub fn reach(&self, caller: Caller, p: &Params, ctx: &Ctx, pass: &str) -> HookOutcome<Length> {
        self.called(caller, Hook::Reach, &self.reach, |f| {
            f(caller, p, ctx, pass)
        })
    }

    pub fn inverse(&self, caller: Caller, p: &Params, ctx: &Ctx, at: Pt) -> HookOutcome<Pt> {
        self.inverse_each(caller, p, ctx, &[at]).map(the_only_point)
    }

    pub fn inverse_each(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        points: &[Pt],
    ) -> HookOutcome<Vec<Pt>> {
        self.called(caller, Hook::Inverse, &self.inverse, |f| {
            f(caller, p, ctx)?(caller, points)
        })
    }

    pub fn inverse_map(&self, caller: Caller, p: &Params, ctx: &Ctx) -> HookOutcome<PointMap> {
        self.called(caller, Hook::Inverse, &self.inverse, |f| f(caller, p, ctx))
    }

    pub fn forward(&self, caller: Caller, p: &Params, ctx: &Ctx, at: Pt) -> HookOutcome<Pt> {
        self.called(caller, Hook::Forward, &self.forward, |f| {
            f(caller, p, ctx)?(caller, &[at])
        })
        .map(the_only_point)
    }

    pub fn bounds(&self, caller: Caller, p: &Params, ctx: &Ctx, frame: Rect) -> HookOutcome<Rect> {
        self.called(caller, Hook::Bounds, &self.bounds, |f| {
            f(caller, p, ctx, frame)
        })
    }

    pub fn handles(&self, caller: Caller, p: &Params, ctx: &Ctx) -> HookOutcome<Vec<Handle>> {
        self.called(caller, Hook::Handles, &self.handles, |f| f(caller, p, ctx))
    }

    pub(crate) fn drag(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        handle: &str,
        at: Pt,
    ) -> HookOutcome<ParamWrites> {
        self.called(caller, Hook::Drag, &self.drag, |f| {
            f(caller, p, ctx, handle, at)
        })
    }

    pub fn stroke(
        &self,
        caller: Caller,
        p: &mut Params,
        ctx: &Ctx,
        ev: StrokeEvent,
    ) -> HookOutcome<()> {
        self.called(caller, Hook::Stroke, &self.stroke, |f| {
            f(caller, p, ctx, ev)
        })
    }

    pub fn migrate(&self, from: u32, p: Params) -> HookOutcome<Params> {
        HookOutcome::of(
            Hook::Migrate,
            &self.migrate.as_ref().map(|m| m.run.clone()),
            |f| f(from, p),
        )
    }

    pub fn bake(&self) -> Option<&BakeFn> {
        self.bake.as_ref()
    }

    pub fn bake_size(&self, p: &Params, ctx: &Ctx) -> HookOutcome<Recorded<u32>> {
        HookOutcome::of(Hook::BakeSize, &self.bake_size, |f| f(p, ctx))
    }

    pub fn on_change(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        path: &ParamPath,
        was: Option<&ParamValue>,
    ) -> HookOutcome<ParamWrites> {
        self.called(caller, Hook::OnChange, &self.on_change, |f| {
            f(caller, p, ctx, path, was)
        })
    }

    pub fn frame_probe(&self) -> Option<&FrameProbe> {
        self.frame_probe.as_ref()
    }

    pub fn lens_warp(&self, caller: Caller, p: &Params) -> HookOutcome<LensWarpParts> {
        self.called(caller, Hook::LensWarp, &self.lens_warp, |f| f(caller, p))
    }

    pub fn identity(&self, caller: Caller, p: &Params) -> HookOutcome<bool> {
        self.called(caller, Hook::Identity, &self.identity, |f| f(caller, p))
    }

    pub fn status(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        probe: Option<&ProbeValue>,
    ) -> HookOutcome<Option<String>> {
        self.called(caller, Hook::Status, &self.status, |f| {
            f(caller, p, ctx, probe)
        })
    }

    pub(crate) fn pick(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        xyz: [f32; 3],
        raw: bool,
    ) -> HookOutcome<Picked> {
        self.called(caller, Hook::Pick, &self.pick, |f| {
            f(caller, p, ctx, xyz, raw)
        })
    }

    fn uncropped(&self, caller: Caller, p: &Params) -> HookOutcome<ParamWrites> {
        self.called(caller, Hook::Uncropped, &self.uncropped, |f| f(caller, p))
    }

    fn crop_writes(
        &self,
        caller: Caller,
        hook: Hook,
        p: &Params,
        ctx: &Ctx,
    ) -> HookOutcome<ParamWrites> {
        let slot = match hook {
            Hook::Cropping => &self.cropping,
            Hook::Cropped => &self.cropped,
            Hook::OnCtxChange => &self.on_ctx_change,
            other => unreachable!("`{other}` does not answer with writes from params and ctx"),
        };
        self.called(caller, hook, slot, |f| f(caller, p, ctx))
    }

    fn called<F: ?Sized, T>(
        &self,
        caller: Caller,
        hook: Hook,
        slot: &Option<Arc<F>>,
        call: impl FnOnce(&F) -> HookResult<T>,
    ) -> HookOutcome<T> {
        if caller == Caller::Gesture
            && slot.is_some()
            && let Some(stalled) = self.stalled.stalled(hook)
        {
            return HookOutcome::Failed(HookFailure::of(hook, stalled));
        }
        let outcome = HookOutcome::of(hook, slot, call);
        if caller == Caller::Gesture
            && let HookOutcome::Failed(failure) = &outcome
        {
            self.stalled.note(hook, failure);
        }
        outcome
    }
}

#[derive(Clone, Copy)]
pub(crate) struct ProbeRunAtExecution<'p>(&'p FrameProbe);

impl<'p> ProbeRunAtExecution<'p> {
    pub(crate) fn of(probe: &'p FrameProbe) -> Self {
        Self(probe)
    }

    pub(crate) fn compute(
        self,
        p: &Params,
        pc: &ProbeCtx,
    ) -> Recorded<Result<ProbeValue, HookFailure>> {
        self.0.compute(p, pc)
    }
}

impl FrameProbe {
    pub fn needed(&self, p: &Params, ctx: &Ctx) -> HookOutcome<bool> {
        match &self.needed {
            None => HookOutcome::Value(true),
            Some(needed) => match needed(p, ctx) {
                Ok(v) => HookOutcome::Value(v),
                Err(error) => HookOutcome::Failed(HookFailure::of(Hook::ProbeNeeded, error)),
            },
        }
    }

    pub fn compute(&self, p: &Params, pc: &ProbeCtx) -> Recorded<Result<ProbeValue, HookFailure>> {
        (self.compute)(p, pc).map(|r| r.map_err(|error| HookFailure::of(Hook::Probe, error)))
    }
}

fn the_only_point(mapped: Vec<Pt>) -> Pt {
    let [only]: [Pt; 1] = mapped
        .try_into()
        .expect("a map hook returns one point per point it was given");
    only
}

impl std::fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let defined: Vec<&str> = Hook::ALL
            .into_iter()
            .filter(|h| self.defines(*h))
            .map(Hook::name)
            .collect();
        f.debug_struct("Callbacks")
            .field("defined", &defined)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub tool: Tool,
    pub callbacks: Callbacks,
}

impl std::ops::Deref for ToolDef {
    type Target = Tool;

    fn deref(&self) -> &Tool {
        &self.tool
    }
}

impl std::ops::DerefMut for ToolDef {
    fn deref_mut(&mut self) -> &mut Tool {
        &mut self.tool
    }
}

#[derive(Clone, Debug)]
pub struct Tool {
    pub id: ToolId,
    pub version: u32,
    pub name: String,
    pub icon: Icon,
    pub input: InputKind,
    pub output: ToolOutput,
    pub matte: bool,
    pub placement: Placement,
    pub category: Option<Category>,
    pub gesture: bool,
    pub advisories: Vec<Advisory>,
    pub params: ParamSchema,
    pub identity: Identity,
    pub option_icons: HashMap<String, Icon>,
    pub icon_from: Option<ParamPath>,
    pub loop_budget: u32,
    pub luau: Option<LuauScript>,
    pub bake: Option<BakeMode>,
    pub pick: Option<ParamPath>,
    pub kind: ToolKind,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuauScript {
    pub needs: Vec<HostCapability>,
    pub source: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Identity {
    #[default]
    Never,
    AtDefaults,
    #[serde(rename = "hook")]
    ByHook,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HostCapability {
    Ml,
    LensProfiles,
}

impl HostCapability {
    pub fn name(self) -> &'static str {
        match self {
            Self::Ml => "ml",
            Self::LensProfiles => "lens_profiles",
        }
    }
}

impl Tool {
    pub fn default_params(&self) -> Params {
        self.params.defaults().clone()
    }

    pub fn is_geometry(&self) -> bool {
        matches!(self.kind, ToolKind::Geometry(_))
    }

    pub fn content_key(&self) -> u64 {
        let script = self.luau.as_ref().map(|l| l.source.as_str());
        (&self.id, self.version, script, self.params.defaults()).content_hash()
    }

    pub fn changes_frame(&self) -> bool {
        matches!(&self.kind, ToolKind::Geometry(g) if g.frame == FrameEffect::Changes)
    }

    pub fn icon_file(&self, params: &Params) -> Option<&str> {
        let path = self.icon_from.as_ref()?;
        let ParamKind::Enum {
            default,
            options,
            icons,
        } = self.params.kind_at(path)?
        else {
            return None;
        };
        let chosen = match params.at(path) {
            Some(ParamValue::Enum(k)) => k,
            _ => default,
        };
        icons
            .get(crate::params::option_index(options, chosen)?)
            .map(String::as_str)
    }

    pub fn uses_pixel_fast_path(&self, planned: &PlannedPasses) -> bool {
        let ToolKind::Filter(g) = &self.kind else {
            return false;
        };
        g.pixel.is_some()
            && (g.passes.iter().enumerate())
                .filter(|(_, p)| !g.pixel_covers(p))
                .all(|(i, _)| !planned.runs(i))
    }

    pub(crate) fn brush(&self) -> Option<&BrushDef> {
        match &self.kind {
            ToolKind::Brush(b) => Some(b),
            _ => None,
        }
    }

    fn runs_as_declared(&self, pass: &Pass, params: &Params) -> RunsAsDeclared {
        match &pass.when {
            When::Always => RunsAsDeclared::Yes,
            When::AnyChanged(paths) if self.any_changed(paths, params) => RunsAsDeclared::Yes,
            When::AnyChanged(_) => RunsAsDeclared::No,
            When::Hook => RunsAsDeclared::TheHookDecides,
        }
    }

    fn any_changed(&self, paths: &[ParamPath], params: &Params) -> bool {
        paths
            .iter()
            .any(|path| !self.params.is_default_at(params, path))
    }

    pub(crate) fn brush_reads_image(&self, params: &Params) -> bool {
        self.brush()
            .is_some_and(|b| self.any_changed(&b.image_when, params))
    }

    pub(crate) fn key_of_what_the_layout_reads(&self, params: &Params) -> u64 {
        const NOTHING: u64 = 0;
        match (&self.kind, self.kind.graph()) {
            (ToolKind::Geometry(_), _) => params.content_hash(),
            (ToolKind::Brush(_), _) if self.brush_reads_image(params) => {
                self.widest_stroke_radius_pt(params).content_hash()
            }
            (_, Some(graph)) => (graph.passes.iter())
                .map(|pass| match self.runs_as_declared(pass, params) {
                    RunsAsDeclared::No => None,
                    RunsAsDeclared::Yes => {
                        Some((pass.reach.as_ref()).map(|reach| reach.key_of_its_reads(params)))
                    }
                    RunsAsDeclared::TheHookDecides => Some(Some(params.content_hash())),
                })
                .collect::<Vec<Option<Option<u64>>>>()
                .content_hash(),
            _ => NOTHING,
        }
    }

    fn widest_stroke_radius_pt(&self, params: &Params) -> f32 {
        let Some(brush) = self.brush() else {
            return 0.0;
        };
        match params.at(&ParamPath::key(&brush.strokes)) {
            Some(ParamValue::Strokes(strokes)) => {
                strokes.iter().map(|s| s.radius).fold(0.0, f32::max)
            }
            _ => 0.0,
        }
    }

    pub fn check_param(&self, path: &ParamPath, value: &ParamValue) -> Result<(), ParamError> {
        self.params.check(path, value)
    }

    pub fn crop_controls(&self) -> Option<&CropControls> {
        match &self.kind {
            ToolKind::Geometry(g) => g.crop.as_ref(),
            _ => None,
        }
    }

    pub fn line_guides(&self) -> Option<&LineGuides> {
        match &self.kind {
            ToolKind::Geometry(g) => g.guides.as_ref(),
            _ => None,
        }
    }
}

impl ToolDef {
    pub fn reports_identity(&self, caller: Caller, params: &Params) -> Result<bool, HookFailure> {
        match self.identity {
            Identity::Never => Ok(false),
            Identity::AtDefaults => Ok(self.params.all_default(params)),
            Identity::ByHook => match self.callbacks.identity(caller, params) {
                HookOutcome::Value(identity) => Ok(identity),
                HookOutcome::Failed(failure) => Err(failure),
                HookOutcome::NotDefined => {
                    unreachable!("registration refuses `identity = \"hook\"` without the hook")
                }
            },
        }
    }

    pub fn bake_mode(&self) -> Option<BakeMode> {
        self.callbacks.bake()?;
        Some(self.bake.unwrap_or_default())
    }

    pub fn check_hooks(&self) -> Result<(), String> {
        let needs =
            |key: &str, hook: &str| format!("`{key}` in tool.toml needs `{hook}` in tool.luau");
        if !self.callbacks.defines(Hook::Bake) && self.bake.is_some() {
            return Err(needs("bake", "bake"));
        }
        match (&self.pick, self.callbacks.defines(Hook::Pick)) {
            (Some(_), false) => return Err(needs("pick", "pick")),
            (None, true) => {
                return Err(
                    "`pick` in tool.luau needs `pick = \"<param path>\"` in tool.toml".into(),
                );
            }
            _ => {}
        }
        let crop_hooks_defined = CropControls::HOOKS
            .iter()
            .filter(|h| self.callbacks.defines(**h))
            .count();
        match (self.crop_controls(), crop_hooks_defined) {
            (Some(_), n) if n < CropControls::HOOKS.len() => {
                return Err("`[kind.crop]` in tool.toml needs `uncropped`, `cropping` and `framings` in tool.luau".into());
            }
            (None, n) if n > 0 || self.callbacks.defines(Hook::Cropped) => {
                return Err("`uncropped`, `cropping`, `cropped` and `framings` in tool.luau need `[kind.crop]` in tool.toml".into());
            }
            _ => {}
        }
        let fill_declared = self.crop_controls().is_some_and(|c| c.fill.is_some());
        match (fill_declared, self.callbacks.defines(Hook::FillBlocked)) {
            (true, false) => return Err(needs("kind.crop.fill", "fill_blocked")),
            (false, true) => {
                return Err(
                    "`fill_blocked` in tool.luau needs `fill = \"<bool param>\"` in `[kind.crop]`"
                        .into(),
                );
            }
            _ => {}
        }
        Ok(())
    }

    pub fn map_to_output(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
        at: Pt,
    ) -> Result<Pt, HookFailure> {
        match self.callbacks.forward(caller, params, ctx, at) {
            HookOutcome::Value(p) => Ok(p),
            HookOutcome::Failed(failure) => Err(failure),
            HookOutcome::NotDefined => {
                crate::geom::solve_inverse(&|q| self.map_to_input(caller, params, ctx, q), at)
            }
        }
    }

    pub fn map_to_input(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
        at: Pt,
    ) -> Result<Pt, HookFailure> {
        match self.callbacks.inverse(caller, params, ctx, at) {
            HookOutcome::Value(p) => Ok(p),
            HookOutcome::Failed(failure) => Err(failure),
            HookOutcome::NotDefined => Ok(at),
        }
    }

    pub fn frame_bounds(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
        frame: Rect,
    ) -> Result<Option<Rect>, HookFailure> {
        if !self.changes_frame() {
            return Ok(None);
        }
        match self.callbacks.bounds(caller, params, ctx, frame) {
            HookOutcome::Value(r) => Ok(Some(r)),
            HookOutcome::Failed(f) => Err(f),
            HookOutcome::NotDefined => {
                unreachable!("registration refuses a frame-changing tool without a bounds callback")
            }
        }
    }

    pub fn reach(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
    ) -> Result<ReachPx, HookFailure> {
        self.plan_passes(caller, params, ctx)
            .map(|planned| planned.reach)
    }

    pub fn plan_passes(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
    ) -> Result<PlannedPasses, HookFailure> {
        if self.brush_reads_image(params) {
            let radius_px = self.widest_stroke_radius_pt(params)
                * ctx.source_size.long_edge() as f32
                * ctx.scale;
            let px = crate::wgsl::dab_reach_px(radius_px).ceil() as u32;
            return Ok(PlannedPasses::of_a_kind_without_passes(ReachPx {
                x: px,
                y: px,
            }));
        }
        let Some(g) = self.kind.graph() else {
            return Ok(PlannedPasses::of_a_kind_without_passes(ReachPx::NONE));
        };
        let mut runs = Vec::with_capacity(g.passes.len());
        let mut planned: HashMap<&str, PlannedTexture> = HashMap::new();
        let texture_of = |planned: &HashMap<&str, PlannedTexture>, read: &TexRef| {
            match read {
                TexRef::Input | TexRef::Mask | TexRef::Coverage => None,
                TexRef::Intermediate(name) => planned.get(name.as_str()).copied(),
            }
            .unwrap_or(PlannedTexture::ReachingIntoTheInput(ReachPx::NONE))
        };
        for pass in &g.passes {
            let pass_runs = self.pass_runs(caller, params, ctx, pass)?;
            runs.push(pass_runs);
            if !pass_runs {
                let stands_in = match pass.when_skipped() {
                    WhenSkipped::Reads(fallback) => texture_of(&planned, fallback),
                    WhenSkipped::LeavesZeros => PlannedTexture::OneTexelOfZeros,
                    WhenSkipped::MakesNothing => continue,
                };
                planned.insert(&pass.writes.name, stands_in);
                continue;
            }
            let farthest_read = (pass.reads.iter())
                .map(|read| texture_of(&planned, read).reach())
                .fold(ReachPx::NONE, ReachPx::farthest_of);
            let reached = match &pass.reach {
                Some(reach) => farthest_read.then_reaching(
                    self.whole_px_one_pass_reaches(caller, params, ctx, pass, reach)?,
                    reach.along,
                ),
                None => farthest_read,
            };
            planned.insert(
                &pass.writes.name,
                PlannedTexture::ReachingIntoTheInput(reached),
            );
        }
        let reach = match texture_of(&planned, &TexRef::Intermediate(g.output.clone())) {
            PlannedTexture::ReachingIntoTheInput(reach) => reach,
            PlannedTexture::OneTexelOfZeros => {
                return Err(HookFailure::left_the_output_without_a_pass(&g.output));
            }
        };
        Ok(PlannedPasses { runs, reach })
    }

    fn pass_runs(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
        pass: &Pass,
    ) -> Result<bool, HookFailure> {
        match self.runs_as_declared(pass, params) {
            RunsAsDeclared::Yes => Ok(true),
            RunsAsDeclared::No => Ok(false),
            RunsAsDeclared::TheHookDecides => {
                match self.callbacks.runs(caller, params, ctx, &pass.name) {
                    HookOutcome::Value(runs) => Ok(runs),
                    HookOutcome::Failed(failure) => Err(failure),
                    HookOutcome::NotDefined => unreachable!(
                        "registration refuses a pass that asks an undefined `runs` hook"
                    ),
                }
            }
        }
    }

    fn whole_px_one_pass_reaches(
        &self,
        caller: Caller,
        params: &Params,
        ctx: &Ctx,
        pass: &Pass,
        reach: &Reach,
    ) -> Result<u32, HookFailure> {
        let px = match &reach.length {
            ReachLength::Terms(terms) => terms.in_render_px(params, ctx.scale),
            ReachLength::Hook => match self.callbacks.reach(caller, params, ctx, &pass.name) {
                HookOutcome::Value(length) => length.in_render_px(ctx.scale),
                HookOutcome::Failed(failure) => return Err(failure),
                HookOutcome::NotDefined => {
                    unreachable!(
                        "registration refuses a pass reaching through an undefined `reach` hook"
                    )
                }
            },
        };
        Ok(px.clamp(0.0, FARTHEST_REACH_OF_A_PASS_PX).ceil() as u32)
    }

    pub fn apply_param(
        &self,
        caller: Caller,
        params: &mut Params,
        ctx: &Ctx,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        self.apply_param_with(caller, params, path, value, || ctx.clone())
    }

    pub fn apply_param_with(
        &self,
        caller: Caller,
        params: &mut Params,
        path: &ParamPath,
        value: ParamValue,
        ctx_for_on_change: impl FnOnce() -> Ctx,
    ) -> Result<(), ParamError> {
        if !self.callbacks.defines(Hook::OnChange) {
            return self.params.write_computed_value(params, path, value);
        }
        let mut chosen = params.clone();
        self.params.write_computed_value(&mut chosen, path, value)?;
        let follow_ups = match self.callbacks.on_change(
            caller,
            &chosen,
            &ctx_for_on_change(),
            path,
            params.at(path),
        ) {
            HookOutcome::Value(writes) => writes,
            HookOutcome::Failed(failure) => {
                return Err(ParamError::HookFailed {
                    path: path.to_string(),
                    reason: failure.reason,
                });
            }
            HookOutcome::NotDefined => unreachable!("checked above"),
        };
        self.params
            .apply_writes_to_scratch(&mut chosen, &follow_ups)
            .map_err(|write| ParamError::OnChangeWrote {
                path: path.to_string(),
                write: Box::new(write),
            })?;
        *params = chosen;
        Ok(())
    }

    pub fn drag(
        &self,
        caller: Caller,
        p: &mut Params,
        ctx: &Ctx,
        handle: &str,
        at: Pt,
    ) -> HookOutcome<()> {
        self.callbacks
            .drag(caller, p, ctx, handle, at)
            .and_then(|writes| {
                self.params
                    .apply_writes(p, &writes)
                    .map_err(|e| HookFailure::wrote(Hook::Drag, e))
            })
    }

    pub fn uncropped(&self, caller: Caller, p: &Params) -> HookOutcome<Params> {
        self.written(Hook::Uncropped, p, self.callbacks.uncropped(caller, p))
    }

    pub fn cropping(&self, caller: Caller, p: &Params, ctx: &Ctx) -> HookOutcome<Params> {
        self.written(
            Hook::Cropping,
            p,
            self.callbacks.crop_writes(caller, Hook::Cropping, p, ctx),
        )
    }

    pub fn cropped(&self, caller: Caller, p: &Params, ctx: &Ctx) -> HookOutcome<ParamWrites> {
        self.callbacks
            .crop_writes(caller, Hook::Cropped, p, ctx)
            .and_then(|writes| {
                let mut checked = p.clone();
                self.params
                    .apply_writes(&mut checked, &writes)
                    .map_err(|e| HookFailure::wrote(Hook::Cropped, e))?;
                Ok(writes)
            })
    }

    pub fn on_ctx_change(&self, caller: Caller, p: &Params, ctx: &Ctx) -> HookOutcome<Params> {
        self.written(
            Hook::OnCtxChange,
            p,
            self.callbacks
                .crop_writes(caller, Hook::OnCtxChange, p, ctx),
        )
    }

    fn written(
        &self,
        hook: Hook,
        p: &Params,
        writes: HookOutcome<ParamWrites>,
    ) -> HookOutcome<Params> {
        writes.and_then(|writes| {
            let mut out = p.clone();
            self.params
                .apply_writes(&mut out, &writes)
                .map_err(|e| HookFailure::wrote(hook, e))?;
            Ok(out)
        })
    }

    pub fn pick(
        &self,
        caller: Caller,
        p: &Params,
        ctx: &Ctx,
        xyz: [f32; 3],
        raw: bool,
    ) -> HookOutcome<Picked> {
        self.callbacks
            .pick(caller, p, ctx, xyz, raw)
            .and_then(|picked| {
                let mut checked = p.clone();
                match self.params.apply_writes(&mut checked, &picked.writes) {
                    Ok(()) => Ok(picked),
                    Err(e) => Err(HookFailure::wrote(Hook::Pick, e)),
                }
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn a_reach_that_times_out_on_its_first_call() -> Callbacks {
        let calls = std::sync::atomic::AtomicU32::new(0);
        let mut cb = Callbacks::default();
        cb.set_reach(Arc::new(move |_, _, _, _| {
            match calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed) {
                0 => Err(HookError {
                    reason: "ran longer than 2000 ms".into(),
                    fault: HookFault::TimedOut,
                }),
                _ => Ok(Length::RenderPx(1.0)),
            }
        }));
        cb
    }

    #[test]
    fn a_plan_time_reach_that_was_slow_once_does_not_fail_the_next_plan() {
        let cb = a_reach_that_times_out_on_its_first_call();
        let ctx = Ctx::new(1.0, crate::geom::Size::new(8, 8), Rect::default());
        let p = Params::default();
        assert!(
            matches!(cb.reach(Caller::Plan, &p, &ctx, "pass"), HookOutcome::Failed(f) if f.fault == HookFault::TimedOut)
        );
        assert!(
            matches!(
                cb.reach(Caller::Plan, &p, &ctx, "pass"),
                HookOutcome::Value(_)
            ),
            "a plan-time timeout stalls nothing"
        );
        assert!(
            matches!(
                cb.reach(Caller::Gesture, &p, &ctx, "pass"),
                HookOutcome::Value(_)
            ),
            "nor does it stall a gesture"
        );
    }

    #[test]
    fn a_gesture_time_call_that_timed_out_is_stalled_for_gestures_only_until_the_gesture_ends() {
        let cb = a_reach_that_times_out_on_its_first_call();
        let ctx = Ctx::new(1.0, crate::geom::Size::new(8, 8), Rect::default());
        let p = Params::default();
        let HookOutcome::Failed(slow) = cb.reach(Caller::Gesture, &p, &ctx, "pass") else {
            panic!("the first call times out")
        };
        assert_eq!(
            cb.reach(Caller::Gesture, &p, &ctx, "pass"),
            HookOutcome::Failed(slow),
            "stalled for the rest of the gesture"
        );
        assert!(
            matches!(
                cb.reach(Caller::Plan, &p, &ctx, "pass"),
                HookOutcome::Value(_)
            ),
            "a plan never reads the stalled set"
        );
        cb.stalled().end_gesture();
        assert!(matches!(
            cb.reach(Caller::Gesture, &p, &ctx, "pass"),
            HookOutcome::Value(_)
        ));
    }

    #[test]
    fn host_reads_save_the_settings_flat_beside_the_ml_runs_and_read_back_a_settings_only_save() {
        use crate::host::{MattingChoice, MlChoice, MlQuality, MlRequest};
        let mut read = HostValuesRead::default();
        read.note(MlSetting::Matting, MlSettingValue::Flag(true));
        let settings_only = serde_json::to_value(&read).unwrap();
        assert_eq!(settings_only, serde_json::json!({ "matting": true }));
        read.note_ml_run(MlRun {
            request: MlRequest {
                model: None,
                quality: MlQuality::Best,
                second_pass: false,
                matting: None,
            },
            input: crate::geom::Size::new(4, 3),
            chose: MlChoice {
                model: "m".into(),
                matting: MattingChoice::Skipped("none fits".into()),
            },
        });
        let saved = serde_json::to_value(&read).unwrap();
        assert_eq!(
            serde_json::from_value::<HostValuesRead>(saved).unwrap(),
            read
        );
        let mut only_the_setting = HostValuesRead::default();
        only_the_setting.note(MlSetting::Matting, MlSettingValue::Flag(true));
        assert_eq!(
            serde_json::from_value::<HostValuesRead>(settings_only).unwrap(),
            only_the_setting
        );
    }

    #[test]
    fn blob_data_saves_f32_as_numbers_and_u8_as_base64() {
        let f = BlobData::F32(vec![0.25, 1.5]);
        assert_eq!(serde_json::to_string(&f).unwrap(), "[0.25,1.5]");
        let u = BlobData::u8_from(&[0.0, 0.5, 1.0, 2.0]);
        assert_eq!(u, BlobData::U8(vec![0, 128, 255, 255]));
        let json = serde_json::to_string(&u).unwrap();
        assert_eq!(json, "\"AID//w==\"");
        for d in [f, u] {
            let back: BlobData = serde_json::from_str(&serde_json::to_string(&d).unwrap()).unwrap();
            assert_eq!(back, d);
        }
        assert!((BlobData::U8(vec![128]).get(0) - 128.0 / 255.0).abs() < 1e-7);
    }
}
