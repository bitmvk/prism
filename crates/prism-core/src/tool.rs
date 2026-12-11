use crate::geom::{Pt, Rect, Size};
use crate::params::{
    ParamError, ParamKind, ParamPath, ParamSchema, ParamValue, Params, check_value,
};
use serde::{Deserialize, Serialize};
use crate::util::ContentHash;
use std::any::{Any, TypeId};
use std::hash::{Hash, Hasher};
use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ToolId(pub String);

impl ToolId {
    pub fn new(s: &str) -> Self {
        Self(s.to_string())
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
    Pixel {
        wgsl: String,
        reads_image: bool,
    },
    Filter(FilterGraph),
    Geometry(GeometryDef),
    Demosaic(DemosaicDef),
}

#[derive(Clone, Debug)]
pub struct DemosaicDef {
    pub graph: FilterGraph,
    pub patterns: Vec<[u32; 2]>,
}

impl ToolKind {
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
    pub pixel_wgsl: Option<String>,
    pub pixel_when_default: Vec<ParamPath>,
}

#[derive(Clone, Debug)]
pub struct Pass {
    pub name: String,
    pub wgsl: String,
    pub reads: Vec<TexRef>,
    pub writes: TexDecl,
    pub when: Vec<ParamPath>,
    pub fallback: Option<TexRef>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TexRef {
    Input,
    Mask,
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
    pub changes_frame: bool,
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
    pub data: ToolData,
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
            data: ToolData::default(),
        }
    }

    pub fn tool_data<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.data.get()
    }
}

#[derive(Clone, Default)]
pub struct ToolData {
    values: Arc<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    generation: u64,
}

impl ToolData {
    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref()
    }

    pub fn with<T: Any + Send + Sync>(&self, value: T) -> Self {
        let mut values = (*self.values).clone();
        values.insert(TypeId::of::<T>(), Arc::new(value));
        Self {
            values: Arc::new(values),
            generation: self.generation + 1,
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

impl PartialEq for ToolData {
    fn eq(&self, other: &Self) -> bool {
        self.generation == other.generation && Arc::ptr_eq(&self.values, &other.values)
            || self.values.is_empty() && other.values.is_empty()
    }
}

impl std::fmt::Debug for ToolData {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "ToolData({} values, generation {})",
            self.values.len(),
            self.generation
        )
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

pub type ProbeNeededFn = Arc<dyn Fn(&Params, &Ctx) -> bool + Send + Sync>;
pub type ProbeComputeFn = Arc<dyn Fn(&Params, &ProbeCtx) -> Result<ProbeValue, String> + Send + Sync>;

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
    pub needed: ProbeNeededFn,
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

    pub fn to_f32(&self) -> Vec<f32> {
        (0..self.len()).map(|i| self.get(i)).collect()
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
pub type BakeFn =
    Arc<dyn Fn(BakeCtx) -> BoxFuture<Result<Vec<(String, Blob)>, String>> + Send + Sync>;
pub type BakeSizeFn = Arc<dyn Fn(&Params, &Ctx) -> u32 + Send + Sync>;
pub type HaloFn = Arc<dyn Fn(&Params, &Ctx) -> u32 + Send + Sync>;
pub type MapFn = Arc<dyn Fn(&Params, &Ctx, Pt) -> Pt + Send + Sync>;
pub type BoundsFn = Arc<dyn Fn(&Params, &Ctx, Rect) -> Rect + Send + Sync>;
pub type HandlesFn = Arc<dyn Fn(&Params, &Ctx) -> Vec<Handle> + Send + Sync>;
pub type DragFn = Arc<dyn Fn(&mut Params, &Ctx, &str, Pt) + Send + Sync>;
pub type StrokeFn = Arc<dyn Fn(&mut Params, &Ctx, StrokeEvent) + Send + Sync>;
pub type LensWarpFn = Arc<dyn Fn(&Params) -> LensWarpParts + Send + Sync>;
pub type IdentityFn = Arc<dyn Fn(&Params) -> bool + Send + Sync>;
pub type MigrateFn = Arc<dyn Fn(u32, Params) -> Result<Params, String> + Send + Sync>;
pub type OnChangeFn = Arc<dyn Fn(&Params, &Ctx, &ParamPath) -> Result<Params, String> + Send + Sync>;
pub type StatusFn = Arc<dyn Fn(&Params, &Ctx, Option<&ProbeValue>) -> Option<String> + Send + Sync>;
pub type PickFn = Arc<dyn Fn(&Params, &Ctx, [f32; 3], bool) -> Picked + Send + Sync>;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Picked {
    pub params: Option<Params>,
    pub message: Option<String>,
}

#[derive(Clone, Default)]
pub struct Callbacks {
    pub halo: Option<HaloFn>,
    pub inverse: Option<MapFn>,
    pub forward: Option<MapFn>,
    pub bounds: Option<BoundsFn>,
    pub handles: Option<HandlesFn>,
    pub drag: Option<DragFn>,
    pub stroke: Option<StrokeFn>,
    pub migrate: Option<MigrateFn>,
    pub bake: Option<BakeFn>,
    pub bake_size: Option<BakeSizeFn>,
    pub on_change: Option<OnChangeFn>,
    pub frame_probe: Option<FrameProbe>,
    pub lens_warp: Option<LensWarpFn>,
    pub identity: Option<IdentityFn>,
    pub status: Option<StatusFn>,
    pub pick: Option<PickFn>,
}

impl std::fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |b: bool| if b { "set" } else { "-" };
        f.debug_struct("Callbacks")
            .field("halo", &set(self.halo.is_some()))
            .field("inverse", &set(self.inverse.is_some()))
            .field("forward", &set(self.forward.is_some()))
            .field("bounds", &set(self.bounds.is_some()))
            .field("handles", &set(self.handles.is_some()))
            .field("drag", &set(self.drag.is_some()))
            .field("stroke", &set(self.stroke.is_some()))
            .field("migrate", &set(self.migrate.is_some()))
            .field("bake", &set(self.bake.is_some()))
            .field("bake_size", &set(self.bake_size.is_some()))
            .field("on_change", &set(self.on_change.is_some()))
            .field("frame_probe", &set(self.frame_probe.is_some()))
            .field("lens_warp", &set(self.lens_warp.is_some()))
            .field("identity", &set(self.identity.is_some()))
            .field("status", &set(self.status.is_some()))
            .field("pick", &set(self.pick.is_some()))
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct ToolDef {
    pub id: ToolId,
    pub version: u32,
    pub name: String,
    pub icon: Icon,
    pub input: InputKind,
    pub output: ToolOutput,
    pub placement: Placement,
    pub category: Option<Category>,
    pub gesture: bool,
    pub advisories: Vec<Advisory>,
    pub params: ParamSchema,
    pub identity_at_default: bool,
    pub option_icons: HashMap<String, Icon>,
    pub icon_from: Option<ParamPath>,
    pub loop_budget: u32,
    pub luau: Option<LuauScript>,
    pub bake: Option<BakeMode>,
    pub bake_params: Option<Vec<ParamPath>>,
    pub probe_params: Option<Vec<ParamPath>>,
    pub pick: Option<ParamPath>,
    pub kind: ToolKind,
    pub callbacks: Callbacks,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuauScript {
    pub api: u32,
    pub source: String,
}

impl ToolDef {
    pub fn default_params(&self) -> Params {
        self.params.defaults().clone()
    }

    pub fn reports_identity(&self, params: &Params) -> bool {
        let untouched = self.identity_at_default && self.params.all_default(params);
        untouched || self.callbacks.identity.as_ref().is_some_and(|f| f(params))
    }

    pub fn bake_mode(&self) -> Option<BakeMode> {
        self.callbacks.bake.as_ref()?;
        Some(self.bake.unwrap_or_default())
    }

    pub fn check_hooks(&self) -> Result<(), String> {
        let needs = |key: &str, hook: &str| format!("`{key}` in tool.toml needs `{hook}` in tool.luau");
        if self.callbacks.bake.is_none() {
            if self.bake.is_some() {
                return Err(needs("bake", "bake"));
            }
            if self.bake_params.is_some() {
                return Err(needs("bake_params", "bake"));
            }
        }
        if self.probe_params.is_some() && self.callbacks.frame_probe.is_none() {
            return Err(needs("probe_params", "probe"));
        }
        match (&self.pick, &self.callbacks.pick) {
            (Some(_), None) => return Err(needs("pick", "pick")),
            (None, Some(_)) => {
                return Err("`pick` in tool.luau needs `pick = \"<param path>\"` in tool.toml".into());
            }
            _ => {}
        }
        Ok(())
    }

    pub fn probe_key(&self, params: &Params) -> u64 {
        match &self.probe_params {
            Some(keys) => {
                let read: Vec<(&str, Option<&crate::params::ParamValue>)> =
                    keys.iter().map(|k| (k.top_key(), params.at(k))).collect();
                read.content_hash()
            }
            None => params.content_hash(),
        }
    }

    pub fn bake_reads(&self, key: &str) -> bool {
        self.bake_params.as_ref().is_none_or(|keys| keys.iter().any(|k| k.top_key() == key))
    }

    pub fn is_geometry(&self) -> bool {
        matches!(self.kind, ToolKind::Geometry(_))
    }

    pub fn changes_frame(&self) -> bool {
        matches!(&self.kind, ToolKind::Geometry(g) if g.changes_frame)
    }

    pub fn frame_bounds(&self) -> Option<&BoundsFn> {
        self.changes_frame().then(|| {
            self.callbacks
                .bounds
                .as_ref()
                .expect("registration refuses a frame-changing tool without a bounds callback")
        })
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
        icons.get(crate::params::option_index(options, chosen)?).map(String::as_str)
    }

    pub(crate) fn uses_pixel_fast_path(&self, params: &Params) -> bool {
        let ToolKind::Filter(g) = &self.kind else {
            return false;
        };
        if g.pixel_wgsl.is_none() {
            return false;
        }
        g.pixel_when_default
            .iter()
            .all(|path| self.params.is_default_at(params, path))
    }

    pub(crate) fn dab_param(&self) -> Option<&str> {
        let ToolKind::Pixel { wgsl, .. } = &self.kind else {
            return None;
        };
        if self.output != ToolOutput::Mask || !wgsl.contains("core_dab_base()") {
            return None;
        }
        let mut strokes = self
            .params
            .iter()
            .filter(|s| matches!(s.kind, ParamKind::Strokes));
        let only = strokes.next()?;
        strokes.next().is_none().then_some(only.key.as_str())
    }

    pub(crate) fn is_range_mask(&self) -> bool {
        matches!(
            self.kind,
            ToolKind::Pixel {
                reads_image: true,
                ..
            }
        )
    }

    pub(crate) fn pass_enabled(&self, pass: &Pass, params: &Params) -> bool {
        pass.when.is_empty()
            || pass
                .when
                .iter()
                .any(|path| !self.params.is_default_at(params, path))
    }

    pub fn check_param(&self, path: &ParamPath, value: &ParamValue) -> Result<(), ParamError> {
        self.params.check(path, value)
    }

    pub fn apply_param(
        &self,
        params: &mut Params,
        ctx: &Ctx,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        self.apply_param_with(params, path, value, || ctx.clone())
    }

    pub fn apply_param_with(
        &self,
        params: &mut Params,
        path: &ParamPath,
        value: ParamValue,
        ctx_for_on_change: impl FnOnce() -> Ctx,
    ) -> Result<(), ParamError> {
        self.check_param(path, &value)?;
        let Some(on_change) = &self.callbacks.on_change else {
            return self.params.replace_at(params, path, value).map(|_| ());
        };
        let written = value.clone();
        let replaced = self.params.replace_at(params, path, value)?;
        let settled = on_change(params, &ctx_for_on_change(), path)
            .map_err(|reason| ParamError::HookFailed {
                path: path.to_string(),
                reason,
            })
            .and_then(|mut proposed| self.settle_proposal(&mut proposed, path, written).map(|()| proposed));
        match settled {
            Ok(proposed) => {
                *params = proposed;
                Ok(())
            }
            Err(e) => {
                replaced.roll_back(params);
                Err(e)
            }
        }
    }

    fn settle_proposal(
        &self,
        proposed: &mut Params,
        path: &ParamPath,
        written: ParamValue,
    ) -> Result<(), ParamError> {
        let callback_error = |at: String| ParamError::Callback {
            path: path.to_string(),
            at,
        };
        let slot = proposed.at_mut(path).ok_or_else(|| callback_error(path.to_string()))?;
        *slot = written;
        for spec in &self.params {
            let v = proposed.at(&ParamPath::key(&spec.key)).ok_or_else(|| callback_error(spec.key.clone()))?;
            check_value(&spec.kind, v, &spec.key).map_err(|e| {
                callback_error(match e {
                    ParamError::WrongKind { path }
                    | ParamError::MissingField { path }
                    | ParamError::OutOfRange { path, .. }
                    | ParamError::NotFinite { path } => path,
                    other => other.to_string(),
                })
            })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
