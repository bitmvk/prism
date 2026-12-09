//! What an extension registers: a `ToolDef` is plain data (manifest, schema, WGSL)
//! plus optional CPU callbacks. Rust code and Luau scripts (`prism-luau`) fill the same
//! [`Callbacks`].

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
    /// Preferred: scales and can be tinted with `currentColor`.
    Svg(String),
    /// Encoded PNG bytes.
    Raster(Vec<u8>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InputKind {
    /// Raw sensor mosaic. Only allowed inside the raw block.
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

/// Where a newly added tool is inserted. The user can move it anywhere afterwards.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Placement {
    Early,
    Middle,
    Late,
}

/// The section of an app's tools browser a tool is listed under (`category` in `tool.toml`).
/// A fixed set, named after Lightroom's panels; how they are ordered and labelled is the app's.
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

/// Ordering advice. Violations produce a UI warning, never an error.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Advisory {
    Before(ToolId),
    After(ToolId),
}

#[derive(Clone, Debug)]
pub enum ToolKind {
    /// Per-pixel op. Contract: `fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f`
    /// (or `-> f32` when the tool outputs a mask). Consecutive Pixel tools are fused.
    Pixel {
        wgsl: String,
        /// Mask-only: the response depends on the image (`px`), not just geometry. Such a
        /// range source is evaluated once at a fixed analysis resolution and lifted at
        /// larger render scales, so preview and export select the same regions.
        reads_image: bool,
    },
    /// One or more compute passes with intermediates; the pass writing `out` is the result.
    /// With [`InputKind::Mask`] the tool is a mask modifier and its passes may read `mask`.
    Filter(FilterGraph),
    Geometry(GeometryDef),
    /// Raw mosaic → camera RGB. Same pass model as `Filter`; `core_input` is the
    /// white-balanced mosaic (r channel) and `core_cfa(px)` gives each photosite's color.
    /// `out` must be rgba32f. The core applies the camera matrix afterwards.
    Demosaic(DemosaicDef),
}

#[derive(Clone, Debug)]
pub struct DemosaicDef {
    pub graph: FilterGraph,
    /// CFA pattern sizes this algorithm handles, e.g. `[2, 2]` for Bayer, `[6, 6]` for
    /// X-Trans. Empty = any pattern. A tool listing the exact size is preferred as default.
    pub patterns: Vec<[u32; 2]>,
}

impl ToolKind {
    /// The pass graph of Filter and Demosaic tools.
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
    /// Optional per-pixel fast path (`fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f`).
    /// Used (and fused with adjacent `Pixel` tools) when every parameter path listed in
    /// `pixel_when_default` equals its schema default. The fast path cannot read the frame
    /// probe: list every parameter that makes the graph use it.
    pub pixel_wgsl: Option<String>,
    /// Parameter paths that must all be at their schema defaults to take `pixel_wgsl`.
    pub pixel_when_default: Vec<String>,
}

/// One compute pass: `@compute fn main(@builtin(global_invocation_id) id: vec3u)`.
/// `core_input` (the tool's input) and every Blob param (`blob_<key>`) are always bound;
/// `reads` adds `core_mask` and intermediates (`tex_<name>`). The write is `core_out`.
#[derive(Clone, Debug)]
pub struct Pass {
    pub name: String,
    pub wgsl: String,
    /// `TexRef::Mask` or intermediates. `TexRef::Input` is refused: `core_input` is
    /// always bound.
    pub reads: Vec<TexRef>,
    pub writes: TexDecl,
    /// When non-empty, the pass runs only if at least one listed parameter path differs
    /// from its schema default. Empty means the pass always runs.
    pub when: Vec<String>,
    /// When the pass is skipped by `when`, its `writes.name` aliases this texture instead
    /// of dispatching a pass.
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
    /// Size relative to the frame (0.25 = quarter resolution, for pyramids).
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
    /// `fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f` (output → input).
    /// Must agree with `Callbacks::inverse` on the CPU.
    pub inverse_wgsl: String,
    /// Crop / canvas-changing rotate. Not allowed inside a MaskStack.
    pub changes_frame: bool,
}

/// Where a callback runs.
#[derive(Clone, Debug, PartialEq)]
pub struct Ctx {
    /// Render px per source px (1.0 = full resolution).
    pub scale: f32,
    pub source_size: Size,
    /// The tool's input frame in Pt units (min is always 0,0).
    pub frame: Rect,
    /// The source's camera and lens ([`crate::io::SourceImage::lens`]).
    pub lens: Option<Arc<crate::io::LensInfo>>,
    /// The source's embedded lens shading gains ([`crate::io::SourceImage::shading`]).
    pub shading: Option<Arc<crate::io::GainMap>>,
    /// The lens warp the develop applied for this record: the parts of the source's
    /// [`crate::io::SourceImage::lens_warp`] its raw block turns on
    /// ([`Callbacks::lens_warp`]). Frames from the develop on are the corrected image, so
    /// this only matters where captured pixels end ([`crate::io::LensWarp::covers`]).
    /// `None` when nothing is applied, for raw block tools and demosaic (they run on the
    /// captured photo, before the warp), and for contexts whose frame an earlier tool
    /// changed (positions there are no longer the developed frame's).
    pub lens_warp: Option<Arc<crate::io::LensWarp>>,
    /// The source's as-shot white ([`crate::io::SourceImage::as_shot`]); `None` for files
    /// without one, whose pixels are already white balanced.
    pub as_shot: Option<crate::color::Cct>,
    /// Engine-wide data for tools ([`crate::Engine::set_tool_data`]).
    pub data: ToolData,
}

impl Ctx {
    /// A context without source metadata (tests, frontends placing handles).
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

    /// The engine's tool data of type `T` ([`crate::Engine::set_tool_data`]), if set.
    pub fn tool_data<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.data.get()
    }
}

/// Data a frontend hands to tools through the engine (e.g. user lens profiles), one value per
/// type: callbacks read it from [`Ctx::tool_data`]. An immutable snapshot, cheap to clone.
#[derive(Clone, Default)]
pub struct ToolData {
    values: Arc<HashMap<TypeId, Arc<dyn Any + Send + Sync>>>,
    /// Bumped by every change, so cache keys can tell snapshots apart.
    generation: u64,
}

impl ToolData {
    pub fn get<T: Any + Send + Sync>(&self) -> Option<&T> {
        self.values.get(&TypeId::of::<T>())?.downcast_ref()
    }

    /// A copy with `value` as its `T`.
    pub fn with<T: Any + Send + Sync>(&self, value: T) -> Self {
        let mut values = (*self.values).clone();
        values.insert(TypeId::of::<T>(), Arc::new(value));
        Self {
            values: Arc::new(values),
            generation: self.generation + 1,
        }
    }

    /// How many changes led to this snapshot.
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

/// CPU image handed to bake callbacks: working-space linear RGBA.
#[derive(Clone, Debug)]
pub struct CpuImage {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
}

pub struct BakeCtx {
    pub input: CpuImage,
    /// The working space `input` is in.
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

/// Low-resolution whole-frame input handed to a [`FrameProbe`] callback (working-space
/// linear RGBA right before the tool runs).
#[derive(Clone, Debug)]
pub struct ProbeCtx {
    pub input: CpuImage,
    pub working: crate::color::WorkingSpace,
    pub ctx: Ctx,
}

pub type ProbeNeededFn = Arc<dyn Fn(&Params, &Ctx) -> bool + Send + Sync>;
pub type ProbeComputeFn = Arc<dyn Fn(&Params, &ProbeCtx) -> ProbeValue + Send + Sync>;

/// What a [`FrameProbe`] computes. `stat` reaches the tool's shaders as `core_probe()`;
/// `data` (at most [`ProbeValue::MAX_DATA`] floats, e.g. a gain grid) as
/// `core_probe_data(i)` with `core_probe_len()` values. A longer `data` fails the render.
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

/// Tile-consistent whole-frame statistic computed once per render from a low-resolution
/// whole-frame input (up to 128 px long edge) and delivered to shaders via `core_probe()`
/// and `core_probe_data(i)` (see [`ProbeValue`]).
/// Runs for every enabled instance not at an identity default; results are cached by the
/// probe input and the params. Filter tools and raw block (Mosaic) tools receive it; a
/// Mosaic tool's input is the photo developed without it and the raw tools after it.
#[derive(Clone)]
pub struct FrameProbe {
    /// Whether `compute` needs the developed probe input for these params and this source
    /// ([`Ctx::lens`] and [`Ctx::shading`] are set). When `false` the input is not developed
    /// and `compute` gets an empty (0×0) image, e.g. when a value comes from metadata alone
    /// or the statistic is unused at these params.
    pub needed: ProbeNeededFn,
    pub compute: ProbeComputeFn,
}

/// Parts of a lens warp ([`crate::io::LensWarp`]) to apply; see [`Callbacks::lens_warp`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LensWarpParts {
    /// Geometric distortion (every plane follows green).
    pub distortion: bool,
    /// Lateral chromatic aberration (red and blue moved onto green).
    pub chromatic_aberration: bool,
}

/// Single-channel or multi-channel image stored in the edit record, row-major with
/// channels interleaved.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Blob {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: BlobData,
}

/// A blob's sample storage. `F32` holds arbitrary values (LUTs, masks).
/// `U8` holds values in 0..=1 quantised to 1/255 (masks), a quarter of the size.
///
/// Saved untagged: `F32` as a JSON number array (the format before record version 3),
/// `U8` as a base64 string.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum BlobData {
    F32(Vec<f32>),
    U8(#[serde(with = "base64_bytes")] Vec<u8>),
}

impl BlobData {
    /// Quantises 0..=1 values (clamped) to `U8`.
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

    /// Sample `i` as a float (`U8` maps to 0..=1).
    pub fn get(&self, i: usize) -> f32 {
        match self {
            Self::F32(v) => v[i],
            Self::U8(v) => v[i] as f32 / 255.0,
        }
    }

    /// Every sample as a float.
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
/// Slow precompute (ML masks). Returns blobs keyed by Blob param; stored and frozen.
pub type BakeFn =
    Arc<dyn Fn(BakeCtx) -> BoxFuture<Result<Vec<(String, Blob)>, String>> + Send + Sync>;
/// Long edge, in pixels, a bake wants its input at for these params; see
/// [`Callbacks::bake_size`].
pub type BakeSizeFn = Arc<dyn Fn(&Params, &Ctx) -> u32 + Send + Sync>;
pub type HaloFn = Arc<dyn Fn(&Params, &Ctx) -> u32 + Send + Sync>;
pub type MapFn = Arc<dyn Fn(&Params, &Ctx, Pt) -> Pt + Send + Sync>;
pub type BoundsFn = Arc<dyn Fn(&Params, &Ctx, Rect) -> Rect + Send + Sync>;
pub type HandlesFn = Arc<dyn Fn(&Params, &Ctx) -> Vec<Handle> + Send + Sync>;
pub type DragFn = Arc<dyn Fn(&mut Params, &Ctx, &str, Pt) + Send + Sync>;
pub type StrokeFn = Arc<dyn Fn(&mut Params, &Ctx, StrokeEvent) + Send + Sync>;
/// Which parts of the source's lens warp a raw block tool turns on for its params.
pub type LensWarpFn = Arc<dyn Fn(&Params) -> LensWarpParts + Send + Sync>;
/// Whether a tool's params are an identity; see [`Callbacks::identity`].
pub type IdentityFn = Arc<dyn Fn(&Params) -> bool + Send + Sync>;
/// Brings params saved with tool version `from` to the current version. An error leaves the
/// instance as it was saved and render skips it ([`crate::engine::Skip::MigrateFailed`]).
pub type MigrateFn = Arc<dyn Fn(u32, Params) -> Result<Params, String> + Send + Sync>;
/// Runs after one value at `changed` was written through [`ToolDef::apply_param`]; may
/// update other, linked values (see [`Callbacks::on_change`]).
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

/// Optional CPU-side behaviour: the engine's seam to a tool's hooks. Only `prism-luau`
/// builds these for tools, from their `tool.luau` (built-ins included), so most fields
/// mirror a Luau hook of the same name; `frame_probe` is `probe` and `probe_needed`, and
/// `stroke` appends what the Luau `stroke` returns to the tool's `strokes` param. Tests
/// set them directly.
#[derive(Clone, Default)]
pub struct Callbacks {
    /// Pixels of context needed around the output (neighbourhood filters).
    pub halo: Option<HaloFn>,
    /// Geometry: output → input position. Required for Analytic geometry.
    pub inverse: Option<MapFn>,
    /// Geometry: input → output. Solved numerically from `inverse` if absent.
    pub forward: Option<MapFn>,
    /// Geometry: input frame → output frame (in input coordinates). Required if `changes_frame`.
    pub bounds: Option<BoundsFn>,
    pub handles: Option<HandlesFn>,
    pub drag: Option<DragFn>,
    pub stroke: Option<StrokeFn>,
    pub migrate: Option<MigrateFn>,
    pub bake: Option<BakeFn>,
    /// The input size `bake` wants (a model's input resolution). The input is rendered
    /// with its long edge near this size, never above full resolution. Unset: full
    /// resolution. Runs before that render, so its `ctx` describes the whole source rendered
    /// at scale 1 (`frame` the source's), not the tool's place in the stack.
    pub bake_size: Option<BakeSizeFn>,
    /// Keeps linked values consistent when one value changes (a Straighten slider that
    /// also sets the rotation, a toggle that recomputes a zoom). Runs exactly once per
    /// [`ToolDef::apply_param`] / [`crate::Engine::set_param`] call, after the new value
    /// is written: writes it makes do not run it again (no cascades), and its write to
    /// `changed` itself is discarded. Packages get it from `tool.luau`.
    pub on_change: Option<OnChangeFn>,
    /// Optional whole-frame statistic computed from a low-res probe image before tiling,
    /// delivered to the tool's shaders as `core_probe()`.
    pub frame_probe: Option<FrameProbe>,
    /// Raw block tools only: which parts of the source's embedded lens warp
    /// ([`crate::io::SourceImage::lens_warp`]) the develop applies for these params. The
    /// core resamples the demosaiced image through it before any other tool runs, so every
    /// frame after the raw block is the corrected image. Only the first enabled raw tool
    /// with this callback counts.
    pub lens_warp: Option<LensWarpFn>,
    /// Whether these params leave the tool's pixels unchanged even though they are not its
    /// defaults (a switch that turns its pixel work off while it still drives something
    /// else, e.g. a lens-corrections tool with only its lens warp on). With opacity 1 and
    /// Normal blending such an instance is skipped like an untouched one
    /// ([`crate::edit::Instance::is_identity`]).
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
    /// Where the tools browser lists the tool besides All; `None` lists it only under All.
    pub category: Option<Category>,
    /// Whether dragging on the photo may adjust the tool's float sliders while its panel is
    /// open (each slider can still opt out with [`ParamSpec::gesture`]).
    pub gesture: bool,
    pub advisories: Vec<Advisory>,
    pub params: Vec<ParamSpec>,
    /// True when an instance at exactly `default_params()` is a no-op. The engine then
    /// skips the instance entirely: no dispatch, no `halo` contribution, no
    /// geometry step, and it does not break pixel/geometry fusion. Skipping must be
    /// invisible — a stack with the tool at its defaults renders exactly like the same
    /// stack without it. Cache keys are unchanged, so resetting a tool reuses everything
    /// cached below it. A skipped mask source contributes no mask; a skipped mask modifier
    /// passes the mask through. Demosaic tools cannot be flagged (the raw block always
    /// needs one to run).
    pub identity_at_default: bool,
    /// The icon files enum params name in `icons` ([`ParamKind::Enum`]), by file name.
    pub option_icons: HashMap<String, Icon>,
    /// A top-level enum param with icons whose selected option's icon stands for the tool
    /// where an instance is shown (`icon_from = "mode"`): Brush shows the eraser while
    /// erasing. `None` keeps [`Self::icon`].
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

    /// The option icon file ([`Self::option_icons`]) that stands for an instance with
    /// `params`: the selected option of [`Self::icon_from`]. `None` means [`Self::icon`].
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

    /// True if `path` in `params` equals its declared schema default (or is absent).
    pub(crate) fn param_is_default(&self, params: &Params, path: &str) -> bool {
        let p = ParamPath::parse(path);
        let Some(kind) = kind_at(&self.params, &p) else {
            return true;
        };
        let default = kind.default_value();
        params.at(&p).is_none_or(|v| *v == default)
    }

    /// True if a `Filter` tool can take its fused per-pixel fast path for `params`.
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

    /// Key of the Strokes param whose dabs the core may rasterize in parts: the only one of
    /// a Pixel mask tool whose shader folds them from `core_dab_base()` (see the prelude).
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

    /// True if this is an image-dependent Pixel mask source (e.g. color range, luminance
    /// range): a `ToolOutput::Mask` `Pixel` tool whose manifest sets `reads_image = true`.
    /// Range masks are evaluated once at a fixed analysis resolution and guided-upsampled
    /// when rendering larger, so preview and export select the same regions.
    pub(crate) fn is_range_mask(&self) -> bool {
        matches!(
            self.kind,
            ToolKind::Pixel {
                reads_image: true,
                ..
            }
        )
    }

    /// True if `pass` should execute for `params` (empty `when` always runs; otherwise at
    /// least one listed parameter path must differ from its schema default).
    pub(crate) fn pass_enabled(&self, pass: &Pass, params: &Params) -> bool {
        pass.when.is_empty()
            || pass
                .when
                .iter()
                .any(|path| !self.param_is_default(params, path))
    }

    /// Checks `value` against the schema at `path`: the path exists, the value has its
    /// kind, and Float / Int values are finite and inside the declared range.
    pub fn check_param(&self, path: &ParamPath, value: &ParamValue) -> Result<(), ParamError> {
        let kind =
            kind_at(&self.params, path).ok_or_else(|| ParamError::UnknownPath(path.to_string()))?;
        check_value(kind, value, &path.to_string())
    }

    /// Writes one value: validates it ([`ToolDef::check_param`]), sets it in `params`, then
    /// runs `on_change` once. This is the single write path for an instance's values;
    /// [`crate::Engine::set_param`] calls it for instances in a record, and callers holding an
    /// instance that is not in a record yet (a tool still being added) call it directly
    /// with that instance's `ctx`.
    ///
    /// `on_change` cannot change the value at `path` (it is restored afterwards) and must
    /// leave every other value valid; if it does not, `params` is left unchanged and the
    /// call fails.
    pub fn apply_param(
        &self,
        params: &mut Params,
        ctx: &Ctx,
        path: &ParamPath,
        value: ParamValue,
    ) -> Result<(), ParamError> {
        self.apply_param_with(params, path, value, || Some(ctx.clone()))
    }

    /// [`ToolDef::apply_param`] with a lazily computed `ctx`, so tools without `on_change`
    /// never pay for it. `None` from `ctx` skips `on_change`.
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
            // `on_change` may delete the changed path (e.g. clear the list holding a list
            // item). Do not silently drop the caller's write: fail and roll back.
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

    /// f32 blobs keep the version 2 number-array form; u8 blobs are a base64 string.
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
