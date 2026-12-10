use crate::geom::{Pt, Rect, Size};
use crate::params::{
    ParamError, ParamKind, ParamPath, ParamSpec, ParamValue, Params, check_value, kind_at,
};
use serde::{Deserialize, Serialize};
use std::any::{Any, TypeId};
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
    /// A mask stack's mask so far: the tool is a mask modifier (feather, grow, refine). It
    /// outputs a mask, is a `Filter` tool and reads the mask as `mask` in its passes.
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
    pub pixel_when_default: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct Pass {
    pub name: String,
    pub wgsl: String,
    /// `TexRef::Mask` or intermediates. `TexRef::Input` is refused: `core_input` is
    /// always bound.
    pub reads: Vec<TexRef>,
    pub writes: TexDecl,
    pub when: Vec<String>,
    pub fallback: Option<TexRef>,
}

/// A texture a pass reads or falls back to: `"input"`, `"mask"` or an intermediate's name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TexRef {
    /// The tool's input. Only as a `fallback`.
    Input,
    /// The mask so far, for mask modifiers ([`InputKind::Mask`]).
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

/// What an on-canvas handle draws besides its grab point at [`Handle::at`].
#[derive(Clone, Debug, PartialEq)]
pub enum HandleShape {
    Point,
    /// A line from `at` to this point.
    Line(Pt),
    /// An ellipse centred on `at`, radii in Pt units, `angle` in degrees.
    Ellipse { rx: f32, ry: f32, angle: f32 },
    Rect(Rect),
}

/// An on-canvas handle ([`Callbacks::handles`]); `drag` gets its `id` back.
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

/// One step of a brush stroke ([`Callbacks::stroke`]). Pen tilt and pointer kind can join
/// once stylus input does.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StrokeEvent {
    pub phase: Phase,
    pub at: Pt,
    /// 0..=1; 1 for touch.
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
    /// Set when the caller no longer wants the answer (the bake was superseded or
    /// cancelled): a long bake may stop early and fail. Luau bakes stop at their next
    /// instruction.
    pub cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// When the app runs a tool's `bake` (`bake = "auto" | "manual"` in `tool.toml`). Only a
/// tool with a bake callback may declare it ([`ToolDef::check_bake`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BakeMode {
    /// When the tool is added, and again after its params change, once they settle.
    #[default]
    Auto,
    /// When the user asks (the tool's Bake button).
    Manual,
}

#[derive(Clone, Debug)]
pub struct ProbeCtx {
    pub input: CpuImage,
    pub working: crate::color::WorkingSpace,
    pub ctx: Ctx,
}

pub type ProbeNeededFn = Arc<dyn Fn(&Params, &Ctx) -> bool + Send + Sync>;
pub type ProbeComputeFn = Arc<dyn Fn(&Params, &ProbeCtx) -> ProbeValue + Send + Sync>;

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

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Blob {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: BlobData,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BlobData {
    F32(Vec<f32>),
    U8(#[serde(with = "base64_bytes")] Vec<u8>),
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
pub type OnChangeFn = Arc<dyn Fn(&mut Params, &Ctx, &ParamPath) + Send + Sync>;
/// A short status line for the tool's panel, given its probe result when known; see
/// [`Callbacks::status`].
pub type StatusFn = Arc<dyn Fn(&Params, &Ctx, Option<&ProbeValue>) -> Option<String> + Send + Sync>;
/// The eyedropper: what a pick of a colour (CIE XYZ, D65 white) makes of the params, on a
/// raw mosaic photo or not; see [`Callbacks::pick`].
pub type PickFn = Arc<dyn Fn(&Params, &Ctx, [f32; 3], bool) -> Picked + Send + Sync>;

/// What a [`PickFn`] answers: the new params, or none and why (shown to the user).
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
    /// A short status line for the tool's panel (where Lens Corrections' vignetting comes
    /// from). Its probe result is `None` while it isn't computed; `None` back means no
    /// status, or, while the probe is pending, that the panel keeps its last one.
    pub status: Option<StatusFn>,
    /// The eyedropper on the control [`ToolDef::pick`] names: the params a picked colour
    /// gives, or a message (White Balance's neutral pick).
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
    pub params: Vec<ParamSpec>,
    pub identity_at_default: bool,
    pub option_icons: HashMap<String, Icon>,
    pub icon_from: Option<String>,
    /// Loop iterations each invocation of the tool's shaders may run before its loops exit
    /// early ([`crate::wgsl::budget`]): [`crate::wgsl::budget::DEFAULT_LOOP_BUDGET`] unless
    /// the manifest declares `loop_budget`, up to [`crate::wgsl::budget::MAX_LOOP_BUDGET`].
    pub loop_budget: u32,
    /// The package's Luau hooks (`tool.luau`), unrun: the `prism-luau` crate turns them into
    /// [`Self::callbacks`]. `None` for tools without one.
    pub luau: Option<LuauScript>,
    /// `bake` in `tool.toml`, as declared: `None` when the manifest doesn't say.
    /// [`Self::bake_mode`] is what applies.
    pub bake: Option<BakeMode>,
    /// `bake_params` in `tool.toml`: the top-level params whose change makes a bake stale.
    /// `None` (absent) means every param ([`Self::bake_reads`]).
    pub bake_params: Option<Vec<String>>,
    /// `probe_params` in `tool.toml`: the top-level params the `probe` reads, so the
    /// engine keeps a probe's result while only other params change. `None` (absent) means
    /// every param ([`Self::probe_key`]).
    pub probe_params: Option<Vec<String>>,
    /// `pick` in `tool.toml`: the param path (`"temperature"`, `"band.hue"`) of the control
    /// the tool's eyedropper button sits on. Set exactly when the tool has a
    /// [`Callbacks::pick`] ([`Self::check_hooks`]).
    pub pick: Option<String>,
    pub kind: ToolKind,
    pub callbacks: Callbacks,
}

/// A package's `tool.luau` and the hook API version it is written against
/// ([`crate::package::LUAU_API`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LuauScript {
    pub api: u32,
    pub source: String,
}

impl ToolDef {
    pub fn default_params(&self) -> Params {
        Params::defaults(&self.params)
    }

    /// When the app bakes this tool: as declared ([`Self::bake`], [`BakeMode::Auto`] by
    /// default) when it has a bake callback, else never (`None`).
    pub fn bake_mode(&self) -> Option<BakeMode> {
        self.callbacks.bake.as_ref()?;
        Some(self.bake.unwrap_or_default())
    }

    /// Refuses a declared `bake` mode or `bake_params` on a tool without a bake callback,
    /// `probe_params` on one without a frame probe, and `pick` without a pick callback or
    /// the reverse. Run once the callbacks are attached.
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

    /// What a probe's cached result is keyed on besides its input: the params `probe`
    /// reads ([`Self::probe_params`]), or all of them. A param not set reads as `None`.
    pub fn probe_key(&self, params: &Params) -> u64 {
        match &self.probe_params {
            Some(keys) => {
                let read: Vec<(&str, Option<&crate::params::ParamValue>)> =
                    keys.iter().map(|k| (k.as_str(), params.0.get(k))).collect();
                crate::util::hash_of(&read)
            }
            None => crate::util::hash_of(params),
        }
    }

    /// Whether a change of top-level param `key` (anywhere under it) makes a bake stale: it
    /// is in [`Self::bake_params`], or the tool doesn't list them.
    pub fn bake_reads(&self, key: &str) -> bool {
        self.bake_params.as_ref().is_none_or(|keys| keys.iter().any(|k| k == key))
    }

    pub fn is_geometry(&self) -> bool {
        matches!(self.kind, ToolKind::Geometry(_))
    }

    pub fn changes_frame(&self) -> bool {
        matches!(&self.kind, ToolKind::Geometry(g) if g.changes_frame)
    }

    pub fn icon_file(&self, params: &Params) -> Option<&str> {
        let key = self.icon_from.as_deref()?;
        let spec = self.params.iter().find(|p| p.key == key)?;
        let ParamKind::Enum { default, icons, .. } = &spec.kind else {
            return None;
        };
        let i = match params.value(key) {
            Some(ParamValue::Enum(i)) => *i,
            _ => *default,
        };
        icons.get(i).map(String::as_str)
    }

    pub(crate) fn param_is_default(&self, params: &Params, path: &str) -> bool {
        let p = ParamPath::parse(path);
        let Some(kind) = kind_at(&self.params, &p) else {
            return true;
        };
        let default = kind.default_value();
        params.at(&p).is_none_or(|v| *v == default)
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
            .all(|path| self.param_is_default(params, path))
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
                .any(|path| !self.param_is_default(params, path))
    }

    pub fn check_param(&self, path: &ParamPath, value: &ParamValue) -> Result<(), ParamError> {
        let kind =
            kind_at(&self.params, path).ok_or_else(|| ParamError::UnknownPath(path.to_string()))?;
        check_value(kind, value, &path.to_string())
    }

    pub fn apply_param(
        &self,
        params: &mut Params,
        ctx: &Ctx,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        self.apply_param_with(params, path, value, || Some(ctx.clone()))
    }

    pub(crate) fn apply_param_with(
        &self,
        params: &mut Params,
        path: &ParamPath,
        value: ParamValue,
        ctx: impl FnOnce() -> Option<Ctx>,
    ) -> Result<(), ParamError> {
        self.check_param(path, &value)?;
        let mut next = params.clone();
        let slot = next
            .at_mut(path)
            .ok_or_else(|| ParamError::UnknownPath(path.to_string()))?;
        *slot = value.clone();
        if let Some(cb) = &self.callbacks.on_change
            && let Some(ctx) = ctx()
        {
            cb(&mut next, &ctx, path);
            let slot = next.at_mut(path).ok_or_else(|| ParamError::Callback {
                path: path.to_string(),
                at: path.to_string(),
            })?;
            *slot = value;
            for spec in &self.params {
                let v = next.0.get(&spec.key).ok_or_else(|| ParamError::Callback {
                    path: path.to_string(),
                    at: spec.key.clone(),
                })?;
                check_value(&spec.kind, v, &spec.key).map_err(|e| ParamError::Callback {
                    path: path.to_string(),
                    at: match e {
                        ParamError::WrongKind { path }
                        | ParamError::MissingField { path }
                        | ParamError::OutOfRange { path, .. }
                        | ParamError::NotFinite { path } => path,
                        other => other.to_string(),
                    },
                })?;
            }
        }
        *params = next;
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
