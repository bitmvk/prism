//! What an extension registers: a `ToolDef` is plain data (manifest, schema, WGSL)
//! plus optional CPU callbacks. Rust packages and (later) Luau scripts build the same struct.

use crate::geom::{Pt, PxRect, Rect, Size};
use crate::params::{ParamSpec, Params};
use serde::{Deserialize, Serialize};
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
    },
    /// One or more compute passes with intermediates; the pass writing `out` is the result.
    Filter(FilterGraph),
    Geometry(GeometryDef),
    /// Mask → mask (feather, grow, refine). Same pass model as `Filter`, reading `mask`.
    MaskModifier(FilterGraph),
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
    /// The pass graph of Filter, MaskModifier and Demosaic tools.
    pub fn graph(&self) -> Option<&FilterGraph> {
        match self {
            ToolKind::Filter(g) | ToolKind::MaskModifier(g) => Some(g),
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
}

/// One compute pass: `@compute fn main(@builtin(global_invocation_id) id: vec3u)`.
/// Reads are bound as `core_input`, `core_mask`, `tex_<name>`, `buf_<name>`, `blob_<key>`;
/// the write is bound as `core_out` (texture) or `core_out_buf` (reduction buffer).
#[derive(Clone, Debug)]
pub struct Pass {
    pub name: String,
    pub wgsl: String,
    pub reads: Vec<TexRef>,
    pub writes: TexDecl,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TexRef {
    Input,
    Mask,
    Intermediate(String),
    Param(String),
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
    /// Small storage buffer of `len` u32 atomics (statistics, histograms).
    Reduction {
        len: u32,
    },
}

#[derive(Clone, Debug)]
pub struct GeometryDef {
    pub map: GeometryMap,
    /// Crop / canvas-changing rotate. Not allowed inside a MaskStack.
    pub changes_frame: bool,
}

#[derive(Clone, Debug)]
pub enum GeometryMap {
    /// `fn inverse(out_pos: vec2f, ctx: PixelCtx, p: Params) -> vec2f` (output → input).
    /// Must agree with `Callbacks::inverse` on the CPU.
    Analytic { inverse_wgsl: String },
    /// Per-pixel offsets (Pt units) stored in a Blob param covering the input frame.
    Displacement { field_param: String },
}

/// Where a callback runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Ctx {
    /// Render px per source px (1.0 = full resolution).
    pub scale: f32,
    pub source_size: Size,
    /// The tool's input frame in Pt units (min is always 0,0).
    pub frame: Rect,
}

pub type HandleId = String;

#[derive(Clone, Debug, PartialEq)]
pub enum HandleShape {
    Point,
    Line(Pt),
    Circle(f32),
    Ellipse { rx: f32, ry: f32, angle: f32 },
    Rect(Rect),
    Path(Vec<Pt>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Handle {
    pub id: HandleId,
    pub shape: HandleShape,
    pub at: Pt,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerKind {
    Mouse,
    Touch,
    Stylus,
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
    pub tilt: Option<f32>,
    pub pointer: PointerKind,
}

/// CPU image handed to bake callbacks: working-space linear RGBA.
#[derive(Clone, Debug)]
pub struct CpuImage {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
}

pub struct BakeCtx {
    pub input: CpuImage,
    pub ctx: Ctx,
    pub params: Params,
}

/// Single-channel or multi-channel float image stored in the edit record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Blob {
    pub width: u32,
    pub height: u32,
    pub channels: u8,
    pub data: Vec<f32>,
}

pub type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;
/// Slow precompute (ML masks). Returns blobs keyed by Blob param; stored and frozen.
pub type BakeFn =
    Arc<dyn Fn(BakeCtx) -> BoxFuture<Result<Vec<(String, Blob)>, String>> + Send + Sync>;
pub type HaloFn = Arc<dyn Fn(&Params, &Ctx) -> u32 + Send + Sync>;
pub type RoiFn = Arc<dyn Fn(&Params, &Ctx, PxRect) -> PxRect + Send + Sync>;
pub type MapFn = Arc<dyn Fn(&Params, &Ctx, Pt) -> Pt + Send + Sync>;
pub type BoundsFn = Arc<dyn Fn(&Params, &Ctx, Rect) -> Rect + Send + Sync>;
pub type HandlesFn = Arc<dyn Fn(&Params, &Ctx) -> Vec<Handle> + Send + Sync>;
pub type DragFn = Arc<dyn Fn(&mut Params, &Ctx, &str, Pt) + Send + Sync>;
pub type StrokeFn = Arc<dyn Fn(&mut Params, &Ctx, StrokeEvent) + Send + Sync>;
pub type MigrateFn = Arc<dyn Fn(u32, Params) -> Params + Send + Sync>;

/// Optional CPU-side behaviour. Same signatures will be exposed to Luau.
#[derive(Clone, Default)]
pub struct Callbacks {
    /// Pixels of context needed around the output (neighbourhood filters).
    pub halo: Option<HaloFn>,
    /// Output region → input region (heal/clone read elsewhere).
    pub input_roi: Option<RoiFn>,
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
}

impl std::fmt::Debug for Callbacks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let set = |b: bool| if b { "set" } else { "-" };
        f.debug_struct("Callbacks")
            .field("halo", &set(self.halo.is_some()))
            .field("inverse", &set(self.inverse.is_some()))
            .field("bounds", &set(self.bounds.is_some()))
            .field("handles", &set(self.handles.is_some()))
            .field("bake", &set(self.bake.is_some()))
            .finish_non_exhaustive()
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
    pub advisories: Vec<Advisory>,
    pub params: Vec<ParamSpec>,
    /// True when an instance at exactly `default_params()` is a no-op. The engine then
    /// skips the instance entirely: no dispatch, no `halo`/`input_roi` contribution, no
    /// geometry step, and it does not break pixel/geometry fusion. Skipping must be
    /// invisible — a stack with the tool at its defaults renders exactly like the same
    /// stack without it. Cache keys are unchanged, so resetting a tool reuses everything
    /// cached below it. A skipped mask source contributes no mask; a skipped mask modifier
    /// passes the mask through. Demosaic tools cannot be flagged (the raw block always
    /// needs one to run).
    pub identity_at_default: bool,
    pub kind: ToolKind,
    pub callbacks: Callbacks,
}

impl ToolDef {
    pub fn default_params(&self) -> Params {
        Params::defaults(&self.params)
    }

    pub fn is_geometry(&self) -> bool {
        matches!(self.kind, ToolKind::Geometry(_))
    }

    pub fn changes_frame(&self) -> bool {
        matches!(&self.kind, ToolKind::Geometry(g) if g.changes_frame)
    }
}
