use crate::color::{Cct, Chromaticity, bradford, rgb_matrix};
use crate::edit::{
    EditRecord, Instance, InstanceId, Mask, MaskStack, Node, Role, StackEntry,
    index_holding, index_holding_mask, walk_entries,
};
use crate::cache::{
    AnalysisBase, AnalysisBaseKey, DevelopInputs, FrameKey, Key, MaskLayerKey, ProxyContentKey, ProxyEntry,
    ProxyKey, ProxySlot, RangeInputKey, RangeMaskKey, Store, UploadKey, WorkingInputs,
};
use crate::resolve::Resolved;
use crate::plan::{Layout, LayoutAt, Uniforms};
use crate::render::{Purpose, RenderCtx, SourceInputs};
use crate::engine::{
    Engine, ProbeSite, RANGE_ANALYSIS_LONG_EDGE, RANGE_GUIDE_EPS, RANGE_GUIDE_RADIUS, ReadView, RenderStats,
    StoppedFrame, probe_scale_for, probe_sites,
};
use crate::geom::{Pt, Rect, Size};
use crate::gpu::{BufferRange, GpuContext, Img, LutVolume, Recording, Res, Stitcher, rgba_f32};
use crate::io::{SourceImage, SourcePixels};
use crate::scale::ReadScale;
use crate::params::{BlobRef, ParamPath, Params};
use crate::raw::Original;
use crate::tool::{CpuImage, Ctx, MapFn, ProbeCtx, ProbeValue, TexRef, ToolDef, ToolId, ToolKind};
use crate::util::{ContentHash, mix};
use crate::internal::{
    Internal,
    FilterBlendParams, GuidedAbVParams, GuidedBoxHParams, GuidedInitParams, GuidedMomentsVParams,
    InternalParams, MaskCombineParams, MaskFinishParams, MaskMixParams, ProxyDownsampleParams,
    RangeSampleParams, ResampleParams, ResampleWarpParams, StampFromProxyParams,
    StampToProxyParams, WARP_TABLE, WbScaleParams,
};
use crate::wgsl::assemble::{ShaderUnit, dab_unit, geometry_unit, pass_unit, pixel_unit};
use crate::wgsl::block::{GpuBlock, UniformArray, WgslEnum};
use crate::wgsl::globals::CoreGlobals;
use crate::wgsl::{CoreDataRef, DAB_LEN, param_offset};
use crate::error::{EngineError, Result, TileBound, ToolFailure, TooLargeToTile};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

pub(crate) const ALIGN: i32 = 8;
const MASK_ONLY_INSIDE_A_MASK: &str = "validation keeps tools that read the mask inside mask stacks";
const GEOMETRY_MARGIN: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FrameExtent {
    pub pt: [f32; 2],
}

impl FrameExtent {
    pub fn px(&self, long_edge: f32, scale: ReadScale) -> Size {
        let f = |v: f32| ((v * long_edge * scale.get()).round() as u32).max(1);
        Size::new(f(self.pt[0]), f(self.pt[1]))
    }
    pub fn rect(&self) -> Rect {
        Rect::from_size(self.pt[0], self.pt[1])
    }
}

pub(crate) fn sees_captured_frame(def: &crate::tool::ToolDef) -> bool {
    def.input == crate::tool::InputKind::Mosaic || matches!(def.kind, ToolKind::Demosaic(_))
}

pub(crate) fn source_frame(size: Size) -> FrameExtent {
    let l = size.long_edge() as f32;
    FrameExtent {
        pt: [size.w as f32 / l, size.h as f32 / l],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub struct Region {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

fn floor_to(v: i32, a: i32) -> i32 {
    v.div_euclid(a) * a
}
fn ceil_to(v: i32, a: i32) -> i32 {
    -(-v).div_euclid(a) * a
}

impl Region {
    pub const fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
    }
    pub(crate) fn covering(view: Rect, long_edge: f32, scale: ReadScale) -> Self {
        let size = FrameExtent { pt: [view.width(), view.height()] }.px(long_edge, scale);
        let origin = |v: f32| (v * long_edge * scale.get()).round() as i32;
        Self::new(origin(view.min.x), origin(view.min.y), size.w as i32, size.h as i32)
    }
    fn from_bounds(x0: i32, y0: i32, x1: i32, y1: i32) -> Self {
        Self::new(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
    fn x1(&self) -> i32 {
        self.x + self.w
    }
    fn y1(&self) -> i32 {
        self.y + self.h
    }
    pub fn size(&self) -> Size {
        Size::new(self.w.max(1) as u32, self.h.max(1) as u32)
    }
    pub fn origin(&self) -> [i32; 2] {
        [self.x, self.y]
    }
    fn expand(self, m: i32) -> Self {
        Self::from_bounds(self.x - m, self.y - m, self.x1() + m, self.y1() + m)
    }
    fn union(self, o: Self) -> Self {
        Self::from_bounds(
            self.x.min(o.x),
            self.y.min(o.y),
            self.x1().max(o.x1()),
            self.y1().max(o.y1()),
        )
    }
    pub fn intersect(self, o: Self) -> Self {
        Self::from_bounds(
            self.x.max(o.x),
            self.y.max(o.y),
            self.x1().min(o.x1()),
            self.y1().min(o.y1()),
        )
    }
    fn align(self) -> Self {
        Self::from_bounds(
            floor_to(self.x, ALIGN),
            floor_to(self.y, ALIGN),
            ceil_to(self.x1(), ALIGN),
            ceil_to(self.y1(), ALIGN),
        )
    }
    fn fit(self, bound: Self) -> Self {
        let r = self.align().intersect(bound);
        if r.w > 0 && r.h > 0 {
            r
        } else {
            Region::new(bound.x, bound.y, ALIGN, ALIGN)
        }
    }
    pub fn is_empty(&self) -> bool {
        self.w <= 0 || self.h <= 0
    }
}

pub(crate) fn padded(px: Size) -> Region {
    Region::new(
        0,
        0,
        ceil_to(px.w as i32, ALIGN),
        ceil_to(px.h as i32, ALIGN),
    )
}

pub(crate) struct Plan {
    pub layout: Arc<Layout>,
    pub uniforms: Arc<Uniforms>,
    pub probes: HashMap<InstanceId, Arc<PlannedProbe>>,
}

pub(crate) struct PlannedProbe {
    pub value: Arc<ProbeValue>,
    pub hash: u64,
    tex: OnceLock<Img>,
}

impl PlannedProbe {
    pub fn new(value: Arc<ProbeValue>) -> Self {
        let hash = value
            .stat
            .iter()
            .chain(&value.data)
            .fold(value.data.len() as u64, |h, v| mix(h, v.to_bits() as u64));
        Self {
            value,
            hash,
            tex: OnceLock::new(),
        }
    }

    fn texture(&self, gpu: &GpuContext) -> Option<&Img> {
        let data = &self.value.data;
        if data.is_empty() {
            return None;
        }
        Some(self.tex.get_or_init(|| {
            let w = data.len().min(crate::wgsl::globals::PROBE_DATA_WIDTH);
            let h = data.len().div_ceil(crate::wgsl::globals::PROBE_DATA_WIDTH);
            let size = Size::new(w as u32, h as u32);
            let format = wgpu::TextureFormat::R32Float;
            if data.len() == w * h {
                Img::upload_pod(gpu, size, format, data, "probe data")
            } else {
                let mut padded = data.clone();
                padded.resize(w * h, 0.0);
                Img::upload_pod(gpu, size, format, &padded, "probe data")
            }
        }))
    }
}

fn rows_of<T: Copy>(
    pixels: &[T],
    width: usize,
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
) -> std::borrow::Cow<'_, [T]> {
    if x.start == 0 && x.end == width {
        return std::borrow::Cow::Borrowed(&pixels[y.start * width..y.end * width]);
    }
    std::borrow::Cow::Owned(y.flat_map(|r| pixels[r * width + x.start..r * width + x.end].iter().copied()).collect())
}

pub(crate) struct CoreRes {
    pub atlas: Arc<Img>,
    pub luts: Arc<LutVolume>,
    pub data: Arc<wgpu::Buffer>,
}

pub(crate) struct EngineConstants {
    pub no_globals: wgpu::Buffer,
    pub no_rows: Arc<Img>,
    pub no_luts: Arc<LutVolume>,
    pub no_data: Arc<wgpu::Buffer>,
    pub no_probe_data: Img,
    pub value_of_each_code: Img,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stop {
    BeforeStack { raw_tools: usize },
    Before(InstanceId),
    After(InstanceId),
    MaskOf(InstanceId),
    MaskInItsFrame(InstanceId),
}

impl Stop {
    pub(crate) fn at(self) -> Option<InstanceId> {
        match self {
            Stop::BeforeStack { .. } => None,
            Stop::Before(id) | Stop::After(id) | Stop::MaskOf(id) | Stop::MaskInItsFrame(id) => Some(id),
        }
    }

    pub(crate) fn mask(self) -> Option<InstanceId> {
        match self {
            Stop::MaskOf(id) | Stop::MaskInItsFrame(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn is_before(self, id: InstanceId) -> bool {
        matches!(self, Stop::Before(_) | Stop::MaskOf(_) | Stop::MaskInItsFrame(_)) && self.at() == Some(id)
    }

    pub(crate) fn is_after(self, id: InstanceId) -> bool {
        self == Stop::After(id)
    }

    fn renders_final_frame(stop: Option<Self>) -> bool {
        matches!(stop, None | Some(Stop::MaskOf(_)))
    }
}

pub(crate) fn reaches_into(stop: Option<Stop>, e: &StackEntry) -> bool {
    stop.and_then(Stop::at).is_some_and(|id| e.holds(id))
}

fn stops_inside(stop: Option<Stop>, ms: &MaskStack) -> bool {
    stop.and_then(Stop::at).is_some_and(|id| id != ms.id && index_holding(&ms.entries, id).is_some())
}

enum Reach<'e> {
    Excluded,
    Through,
    Inside(&'e MaskStack),
}

fn reach_of(stop: Stop, e: &StackEntry) -> Option<Reach<'_>> {
    let id = stop.at()?;
    match e {
        _ if e.id() == id && matches!(stop, Stop::Before(_)) => Some(Reach::Excluded),
        _ if e.id() == id => Some(Reach::Through),
        StackEntry::Masked(ms) if e.holds(id) => Some(Reach::Inside(ms)),
        _ => None,
    }
}

#[derive(Clone)]
pub(crate) struct FramePixels {
    pub img: Img,
    pub frame: FrameExtent,
    pub origin: [i32; 2],
}

impl FramePixels {
    pub fn region(&self) -> Region {
        Region::new(
            self.origin[0],
            self.origin[1],
            self.img.size.w as i32,
            self.img.size.h as i32,
        )
    }
}

pub(crate) type CachedFramePixels = (Img, [f32; 2], [i32; 2]);

#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    dabs: Arc<[[f32; DAB_LEN]]>,
}

#[derive(Clone)]
pub(crate) struct RangeInput {
    pub img: Img,
    pub frame: FrameExtent,
    pub scale: ReadScale,
    pub key: Key<RangeInputKey>,
}

pub(crate) enum Flow {
    Done(FramePixels),
    Stopped(FramePixels),
}

const DAB_CHUNK: usize = 64;
const MAX_FUSED: usize = 8;

fn dab_chunk(dabs: &[[f32; DAB_LEN]]) -> usize {
    dabs.windows(2)
        .take(DAB_CHUNK - 1)
        .take_while(|w| {
            let at = |d: &[f32; DAB_LEN]| Pt::new(d[0], d[1]);
            const MIN_RUN_RADIUS: f32 = 1e-4;
            at(&w[0]).dist(at(&w[1])) <= w[0][2].max(MIN_RUN_RADIUS)
        })
        .count()
        + 1
}

fn dab_bounds(dabs: &[[f32; DAB_LEN]], k: f32) -> Region {
    const DAB_PX_LIMIT: f32 = 1e7;
    let px = |v: f32| {
        (v * k).clamp(
            -DAB_PX_LIMIT,
            DAB_PX_LIMIT,
        )
    };
    dabs.iter()
        .map(|&[x, y, r, ..]| {
            Region::from_bounds(
                px(x - r).floor() as i32 - 1,
                px(y - r).floor() as i32 - 1,
                px(x + r).ceil() as i32 + 1,
                px(y + r).ceil() as i32 + 1,
            )
        })
        .reduce(Region::union)
        .unwrap_or(Region::new(0, 0, 0, 0))
}

#[derive(Clone, Copy)]
struct Input<'i> {
    img: &'i Img,
    origin: [i32; 2],
}

impl<'i> Input<'i> {
    fn of(frame_px: &'i FramePixels) -> Self {
        Self {
            img: &frame_px.img,
            origin: frame_px.origin,
        }
    }
}

struct Binds<'b> {
    staged_params: Option<&'b [u8]>,
    g1: &'b [Res<'b>],
    g2: &'b [Res<'b>],
}

#[derive(Clone, Copy)]
struct Site {
    frame: FrameExtent,
    scale: ReadScale,
    region: Region,
    probe: Option<InstanceId>,
}

pub(crate) struct Reqs {
    need_out: Vec<Region>,
    base: Region,
    source: Region,
    pub max_dim: i32,
}

pub(crate) struct Tile {
    pub region: Region,
    reqs: Reqs,
}

impl Tile {
    pub(crate) fn new(region: Region, reqs: Reqs) -> Self {
        Self { region, reqs }
    }
}

pub(crate) fn plan_tiles<C>(
    area: Region,
    limit: i32,
    bound: TileBound,
    mut plan: impl FnMut(Region) -> Result<C>,
    need: impl Fn(&C) -> i32,
) -> Result<Vec<(Region, C)>> {
    let a = ALIGN;
    let (x0, y0) = (area.x.div_euclid(a) * a, area.y.div_euclid(a) * a);
    let (x1, y1) = (area.x + area.w, area.y + area.h);
    let mut side = ((x1 - x0).max(y1 - y0) + a - 1) / a * a;
    loop {
        let mut tiles = Vec::new();
        let mut most = 0;
        for y in (y0..y1).step_by(side.max(1) as usize) {
            for x in (x0..x1).step_by(side.max(1) as usize) {
                let tile = Region::new(x, y, side.min(x1 - x), side.min(y1 - y));
                let planned = plan(tile)?;
                most = most.max(need(&planned));
                tiles.push((tile, planned));
            }
        }
        if most <= limit {
            return Ok(tiles);
        }
        if side <= 2 * a {
            return Err(EngineError::TooLargeToTile(TooLargeToTile {
                bound,
                limit_px: limit,
                tile_px: side,
                need_px: most,
            }));
        }
        side = ((side / 2 + a - 1) / a * a).max(2 * a);
    }
}

pub(crate) fn img_bytes(img: &Img) -> u64 {
    let bpp = img
        .format()
        .block_copy_size(None)
        .expect("cached textures have one aspect and a fixed texel size");
    img.size.w as u64 * img.size.h as u64 * bpp as u64
}

fn mapped_bounds(
    inv: &MapFn,
    params: &Params,
    ctx: &Ctx,
    r: Region,
    fout: FrameExtent,
    k: f32,
    limit: f32,
) -> Option<[f32; 4]> {
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    const N: i32 = 8;
    for i in 0..=N {
        let t = i as f32 / N as f32;
        let (xs, ys) = (r.x as f32 + t * r.w as f32, r.y as f32 + t * r.h as f32);
        for (px, py) in [
            (xs, r.y as f32),
            (xs, r.y1() as f32),
            (r.x as f32, ys),
            (r.x1() as f32, ys),
        ] {
            let pos = Pt::new(
                (px / k).min(fout.pt[0] - 1e-6),
                (py / k).min(fout.pt[1] - 1e-6),
            );
            let q = inv(params, ctx, pos);
            let (qx, qy) = (q.x * k, q.y * k);
            if !qx.is_finite() || !qy.is_finite() || qx.abs() > limit || qy.abs() > limit {
                return None;
            }
            x0 = x0.min(qx);
            y0 = y0.min(qy);
            x1 = x1.max(qx);
            y1 = y1.max(qy);
        }
    }
    Some([x0, y0, x1, y1])
}

fn warped_bounds(w: &crate::io::LensWarp, size: [f32; 2], r: [f32; 4]) -> [f32; 4] {
    const N: usize = 64;
    let r = [
        r[0].clamp(0.0, size[0]),
        r[1].clamp(0.0, size[1]),
        r[2].clamp(0.0, size[0]),
        r[3].clamp(0.0, size[1]),
    ];
    let c = [w.centre[0] * size[0], w.centre[1] * size[1]];
    let radius = w.max_radius(size);
    let knots: Vec<f32> = (0..crate::warp::SAMPLES)
        .map(|j| j as f32 / (crate::warp::SAMPLES - 1) as f32 * radius)
        .collect();
    let corners = [[r[0], r[1]], [r[2], r[1]], [r[2], r[3]], [r[0], r[3]]];
    let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
    let mut slack = 0.0f32;
    for e in 0..4 {
        let (a, z) = (corners[e], corners[(e + 1) % 4]);
        let d = [z[0] - a[0], z[1] - a[1]];
        let len2 = d[0] * d[0] + d[1] * d[1];
        let mut edge_ts: Vec<f32> = (0..=N).map(|i| i as f32 / N as f32).collect();
        if len2 > 0.0 {
            let t0 = ((c[0] - a[0]) * d[0] + (c[1] - a[1]) * d[1]) / len2;
            edge_ts.push(t0.clamp(0.0, 1.0));
            let foot = [a[0] + t0 * d[0] - c[0], a[1] + t0 * d[1] - c[1]];
            let h2 = foot[0] * foot[0] + foot[1] * foot[1];
            for k in &knots {
                let along = k * k - h2;
                if along >= 0.0 {
                    let dt = along.sqrt() / len2.sqrt();
                    edge_ts.extend(
                        [t0 - dt, t0 + dt]
                            .into_iter()
                            .filter(|t| (0.0..=1.0).contains(t)),
                    );
                }
            }
        }
        edge_ts.sort_by(f32::total_cmp);
        for plane in 0..3 {
            let mut prev: Option<[f32; 2]> = None;
            for &t in &edge_ts {
                let q = w.source(plane, size, [a[0] + t * d[0], a[1] + t * d[1]]);
                b = [
                    b[0].min(q[0]),
                    b[1].min(q[1]),
                    b[2].max(q[0]),
                    b[3].max(q[1]),
                ];
                if let Some(p) = prev {
                    slack = slack.max((q[0] - p[0]).abs()).max((q[1] - p[1]).abs());
                }
                prev = Some(q);
            }
        }
    }
    let m = 1.0 + slack;
    [b[0] - m, b[1] - m, b[2] + m, b[3] + m]
}

pub(crate) struct Switches {
    caching: bool,
    develops_through_proxy: bool,
    live: Option<InstanceId>,
    cancellable: bool,
    base: Option<(Img, ReadScale)>,
}

impl Switches {
    pub(crate) fn of(purpose: Purpose) -> Self {
        let (caching, live) = match purpose {
            Purpose::Preview { live } => (true, live),
            Purpose::Final | Purpose::Export => (false, None),
        };
        Self {
            caching,
            develops_through_proxy: true,
            live,
            cancellable: true,
            base: None,
        }
    }

    pub(crate) fn direct_from(base: Option<(Img, ReadScale)>) -> Self {
        Self {
            develops_through_proxy: false,
            cancellable: false,
            base,
            ..Self::of(Purpose::Final)
        }
    }
}

pub(crate) struct Pass {
    pub src: Arc<SourceImage>,
    pub scale: ReadScale,
    pub proxy_scale: ReadScale,
    use_proxy: bool,
    is_binned: bool,
    raw_tools: usize,
    pub plan: Plan,
    pub core: CoreRes,
    pub stop: Option<Stop>,
    pub stats: RenderStats,
    pub long_edge: f32,
    switches: Switches,
    reqs: Option<Reqs>,
    inputs: Arc<SourceInputs>,
    develop_inputs: DevelopInputs,
}

pub(crate) struct Exec<'a> {
    pub ctx: &'a RenderCtx<'a>,
    pub eng: &'a Engine,
    pub res: &'a Resolved<'a>,
    pub pass: Pass,
    range_inputs: HashMap<InstanceId, RangeInput>,
    range_masks: HashMap<InstanceId, Img>,
    range_scratch: HashMap<(u32, u32), (Img, Img)>,
    canonical: OnceLock<Arc<SourceImage>>,
    pub work: Recording<'a>,
}

impl Drop for Exec<'_> {
    fn drop(&mut self) {
        self.range_inputs.clear();
        self.range_masks.clear();
        self.range_scratch.clear();
        self.work.submit();
    }
}

fn proxy_fits(size: Size, scale: f32, max_side: u32, cap: u64) -> bool {
    let full = padded(source_frame(size).px(size.long_edge() as f32, ReadScale::from_policy(scale)));
    full.w.max(full.h) as u32 <= max_side && full.w as u64 * full.h as u64 * 8 <= cap
}

fn largest_proxy_scale(size: Size, want: f32, max_side: u32, cap: u64) -> f32 {
    if proxy_fits(size, want, max_side, cap) {
        return want;
    }
    let long = size.long_edge() as f32;
    let area = size.w as f32 * size.h as f32;
    let by_bytes = ((cap / 8) as f32 / area).sqrt() * long;
    let max_long_px = (want * long).min(by_bytes + 1.0).min(max_side as f32) as u32;
    (1..=max_long_px)
        .rev()
        .map(|px| px as f32 / long)
        .find(|&s| proxy_fits(size, s, max_side, cap))
        .unwrap_or(NO_PROXY_SCALE)
}

const PROXY_UPSAMPLE_MIN: f32 = 0.5;

const NO_PROXY_SCALE: f32 = 0.0;

pub(crate) fn proxy_step(scale: f32) -> f32 {
    if !(scale > 0.0 && scale.is_finite()) {
        return scale;
    }
    const STEP_ROUNDING_EPS: f32 = 1e-4;
    let k = (2.0 * scale.log2() - STEP_ROUNDING_EPS).ceil();
    2f32.powf(k * 0.5).min(1.0)
}

fn proxy_reusable(cached: f32, scale: f32, develop: f32) -> bool {
    cached >= develop || (scale < develop && cached >= scale * PROXY_UPSAMPLE_MIN)
}

fn proxy_too_dense(cached: f32, develop: f32) -> bool {
    cached > proxy_step(develop) * std::f32::consts::SQRT_2 * 1.001
}

pub(crate) fn proxy_content_key(working_inputs: &WorkingInputs, res: &Resolved) -> Key<ProxyContentKey> {
    let hash_without_id = |i: &Instance| {
        (&i.tool, i.tool_version, res.runs(i), &i.params, i.opacity, i.blend).content_hash()
    };
    let raw_ignoring_ids = res.record().raw.as_ref().map_or(0, |r| {
        r.tools
            .iter()
            .fold(hash_without_id(&r.demosaic), |h, t| mix(h, hash_without_id(t)))
    });
    working_inputs.developed_by(raw_ignoring_ids).key(())
}

fn is_pixel_run(def: &ToolDef, inst: &Instance) -> bool {
    matches!(def.kind, ToolKind::Pixel { .. }) || def.uses_pixel_fast_path(&inst.params)
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ToolVersion {
    id: ToolId,
    version: u32,
}

impl ToolVersion {
    fn of(def: &ToolDef) -> Self {
        Self {
            id: def.id.clone(),
            version: def.version,
        }
    }

    fn all(defs: &[(Arc<ToolDef>, &Instance)]) -> Vec<Self> {
        defs.iter().map(|(d, _)| Self::of(d)).collect()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) enum ShaderUnitKey {
    Internal(Internal),
    Pixel {
        format: wgpu::TextureFormat,
        mask_out: bool,
        tools: Vec<ToolVersion>,
    },
    Geometry(Vec<ToolVersion>),
    Dabs(ToolVersion),
    Pass {
        tool: ToolVersion,
        pass: String,
    },
}

impl Pass {
    pub(crate) fn new(
        ctx: &RenderCtx,
        res: &Resolved,
        src: Arc<SourceImage>,
        view: ReadView,
        stop: Option<Stop>,
        switches: Switches,
    ) -> Result<Self> {
        let eng = ctx.eng;
        let raw_tools = match stop {
            Some(Stop::BeforeStack { raw_tools }) => raw_tools,
            _ => res.raw_tool_count(),
        };
        let layout = ctx.layout_at(res, &src, LayoutAt { scale: view.scale, raw_tools })?;
        let uniforms = ctx.uniforms(res, &layout)?;
        let plan = Plan {
            layout,
            uniforms,
            probes: HashMap::new(),
        };
        let scale = view.scale.get();
        let mut proxy_scale = view.develop.get();
        let core = eng.core_resources(&plan.uniforms.res, &ctx.hold);
        let is_binned = matches!(src.original, Some(Original::QuickBinned { .. }));
        let data_gen = plan.layout.tool_data.generation();
        assert_eq!(data_gen, ctx.tool_data.generation(), "a pass plans with the tool data of its render");
        let inputs = ctx.inputs_of(&src, res);
        let develop_inputs = inputs.working.developed_by(res.raw_key_of_first(raw_tools));
        let mut use_proxy = false;
        if switches.develops_through_proxy && proxy_scale < 1.0 && Stop::renders_final_frame(stop) && eng.proxy_enabled() {
            let max_side = eng.gpu().device.limits().max_texture_dimension_2d;
            let cap = eng.caches.share(Store::Proxies);
            let slot = (inputs.working.source().id(), is_binned);
            let proxy_content = inputs.proxy_content(res);
            let cached = eng
                .caches
                .proxy(&slot, &ctx.hold)
                .filter(|e| e.content_key == *proxy_content)
                .map(|e| e.scale.get())
                .filter(|&c| proxy_reusable(c, scale, proxy_scale));
            let stepped_scale = largest_proxy_scale(src.size, proxy_step(proxy_scale), max_side, cap);
            match cached {
                Some(c) if !(proxy_too_dense(c, proxy_scale) && stepped_scale >= scale) => {
                    proxy_scale = c;
                    use_proxy = true;
                }
                _ if stepped_scale >= scale => {
                    proxy_scale = stepped_scale;
                    use_proxy = true;
                }
                _ => {}
            }
        }
        let long_edge = src.size.long_edge() as f32;
        Ok(Self {
            src,
            scale: view.scale,
            proxy_scale: ReadScale::from_policy(proxy_scale),
            use_proxy,
            is_binned,
            raw_tools,
            plan,
            core,
            stop,
            stats: RenderStats::default(),
            long_edge,
            switches,
            reqs: None,
            inputs,
            develop_inputs,
        })
    }

    pub(crate) fn out_frame(&self) -> FrameExtent {
        let layout = &self.plan.layout;
        match self.stop {
            None | Some(Stop::MaskOf(_)) => layout.final_frame,
            Some(Stop::BeforeStack { .. }) => source_frame(self.src.size),
            Some(Stop::After(id)) => layout.frames_out.get(&id).copied().unwrap_or_else(|| layout.frame_of(id)),
            Some(Stop::Before(id) | Stop::MaskInItsFrame(id)) => layout.frame_of(id),
        }
    }
}

impl<'a> Exec<'a> {
    pub fn new(ctx: &'a RenderCtx<'a>, res: &'a Resolved<'a>, pass: Pass) -> Self {
        let eng = ctx.eng;
        Self {
            ctx,
            eng,
            res,
            pass,
            range_inputs: HashMap::new(),
            range_masks: HashMap::new(),
            range_scratch: HashMap::new(),
            canonical: OnceLock::new(),
            work: Recording::new(eng.gpu(), &eng.caches, &eng.in_flight, res.record()),
        }
    }

    fn in_pass<T>(&mut self, pass: Pass, step: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let outer = std::mem::replace(&mut self.pass, pass);
        let done = step(self);
        self.pass = outer;
        done
    }

    fn in_sub_pass<T>(&mut self, pass: Pass, step: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        let same_source = Arc::ptr_eq(&pass.src, &self.pass.src);
        let probes_so_far = same_source.then(|| self.pass.plan.probes.clone());
        self.in_pass(pass, |ex| {
            match probes_so_far {
                Some(probes) => ex.pass.plan.probes = probes,
                None => ex.plan_probes()?,
            }
            step(ex)
        })
    }

    fn sub_pass(&self, src: Arc<SourceImage>, scale: ReadScale, stop: Stop, base: Option<(Img, ReadScale)>) -> Result<Pass> {
        Pass::new(self.ctx, self.res, src, ReadView::whole(scale), Some(stop), Switches::direct_from(base))
    }

    pub(crate) fn plan_probes(&mut self) -> Result<()> {
        let pass = &self.pass;
        let layout = pass.plan.layout.clone();
        let src = pass.src.clone();
        for site in probe_sites(self.res, &src, &layout, pass.stop, None)? {
            let id = site.inst.id();
            let value = match self.eng.caches.get(&site.stat_key, &self.ctx.hold) {
                Some(v) => v,
                None => self.compute_probe(site)?,
            };
            self.pass.plan.probes.insert(id, Arc::new(PlannedProbe::new(value)));
        }
        Ok(())
    }

    fn compute_probe(&mut self, site: ProbeSite) -> Result<Arc<ProbeValue>> {
        let input = if site.needed {
            let ctx = self.ctx;
            let render = || self.render_probe_input(site.input);
            (*ctx.eng.caches.get_or_build(site.key.clone(), &ctx.hold, render)?).clone()
        } else {
            CpuImage {
                size: Size::new(0, 0),
                data: Vec::new(),
            }
        };
        let computed = (site.probe.compute)(
            &site.inst.params,
            &ProbeCtx {
                input,
                working: self.rec().working,
                ctx: site.ctx,
            },
        );
        let checked = computed.map_err(ToolFailure::Probe).and_then(|value| match value.data.len() {
            got if got > ProbeValue::MAX_DATA => Err(ToolFailure::ProbeTooLarge {
                got,
                limit: ProbeValue::MAX_DATA,
            }),
            _ => Ok(value),
        });
        let failures = &self.eng.tool_failures;
        let at = (self.rec().source.id.clone(), site.inst.id());
        match checked {
            Ok(value) => {
                failures.forget(&at);
                let bytes = 64 + 4 * value.data.len() as u64;
                Ok(self.eng.caches.put(site.stat_key, value, bytes, &self.ctx.hold))
            }
            Err(failure) => {
                failures.remember(at, site.def.id.clone(), failure);
                let a_failed_probe_renders_this_render_as_no_probe = ProbeValue::default();
                Ok(Arc::new(a_failed_probe_renders_this_render_as_no_probe))
            }
        }
    }

    fn render_probe_input(&mut self, input: Stop) -> Result<(CpuImage, u64)> {
        self.eng.probe_inputs.fetch_add(1, Ordering::Relaxed);
        let src = self.pass.src.clone();
        let pass = self.sub_pass(src.clone(), probe_scale_for(&src), input, None)?;
        let stopped = self.in_sub_pass(pass, Self::read_whole)?;
        let bytes = stopped.size.w as u64 * stopped.size.h as u64 * std::mem::size_of::<[f32; 4]>() as u64;
        Ok((CpuImage { size: stopped.size, data: stopped.data }, bytes))
    }

    pub(crate) fn tiles(&self, out: Region) -> Result<Vec<Tile>> {
        let limit = self.eng.max_tile() as i32;
        let planned = plan_tiles(out, limit, TileBound::TextureSize, |tile| self.requirements(tile), |r| r.max_dim)?;
        Ok(planned.into_iter().map(|(region, reqs)| Tile::new(region, reqs)).collect())
    }

    fn whole_out(&self) -> Region {
        Engine::out_region(self.pass.out_frame(), self.pass.long_edge, ReadView::whole(self.pass.scale))
    }

    fn each_tile(&mut self, out: Region, mut sink: impl FnMut(&mut Self, &FramePixels, Region) -> Result<()>) -> Result<()> {
        for tile in self.tiles(out)? {
            let rect = tile.region.intersect(out);
            if rect.is_empty() {
                continue;
            }
            let frame_px = self.run_tile(tile)?;
            sink(self, &frame_px, rect)?;
            drop(frame_px);
            self.submit();
        }
        Ok(())
    }

    pub(crate) fn read_whole(&mut self) -> Result<StoppedFrame> {
        let out = self.whole_out();
        let mut stitch = Stitcher::new(out);
        self.each_tile(out, |ex, frame_px, rect| {
            let rgba = rgba_f32(frame_px.img.format())?;
            Ok(stitch.place(&mut ex.work, frame_px.img.texture(), frame_px.origin, rect, rgba)?)
        })?;
        self.eng.gpu().wait()?;
        let (size, data) = stitch.finish();
        Ok(StoppedFrame {
            frame: self.pass.out_frame(),
            size,
            data,
        })
    }

    fn texture(&mut self, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        self.work.lend(size, format, label)
    }

    fn zeroed_texture(&mut self, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        self.work.lend_zeroed(size, format, label)
    }

    fn texture_a_cache_keeps(&self, size: Size, format: wgpu::TextureFormat, label: &str) -> Img {
        Img::new(self.gpu(), size, format, label)
    }

    pub(crate) fn submit(&mut self) {
        self.work.submit();
    }

    fn gpu(&self) -> &GpuContext {
        self.eng.gpu()
    }

    fn rec(&self) -> &'a EditRecord {
        self.res.record()
    }

    fn padded_px(&self, f: FrameExtent, scale: ReadScale) -> Region {
        padded(f.px(self.pass.long_edge, scale))
    }

    fn halo(&self, inst: &Instance, frame: FrameExtent, scale: ReadScale, r: Region) -> Result<Region> {
        if self.res.noop(inst) {
            return Ok(r);
        }
        let def = self.res.def(inst)?;
        let ctx = self.pass.plan.layout.ctx(def, frame, scale);
        Ok(match &def.callbacks.halo {
            Some(h) => r.expand(h(&inst.params, &ctx) as i32),
            None => r,
        })
    }

    fn geometry_back(&self, inst: &Instance, r: Region) -> Result<Region> {
        if self.res.noop(inst) {
            return Ok(r);
        }
        let def = self.res.def(inst)?;
        let fin = self.pass.plan.layout.frame_of(inst.id);
        let fout = self.pass.plan.layout.frames_out[&inst.id];
        let bound = self.padded_px(fin, self.pass.scale);
        let (Some(inv), ToolKind::Geometry(_)) = (&def.callbacks.inverse, &def.kind) else {
            return Ok(bound);
        };
        let ctx = self.pass.plan.layout.ctx(def, fin, self.pass.scale);
        let k = self.pass.scale.render_px_per_pt(self.pass.long_edge);
        let limit = 64.0 * (bound.w.max(bound.h) as f32).max(1.0);
        let Some([x0, y0, x1, y1]) = mapped_bounds(
            inv,
            &inst.params,
            &ctx,
            r,
            fout,
            k,
            limit,
        )
        else {
            return Ok(bound);
        };
        let cx = |v: f32| v.clamp(bound.x as f32, bound.x1() as f32);
        let cy = |v: f32| v.clamp(bound.y as f32, bound.y1() as f32);
        Ok(Region::from_bounds(
            cx(x0.floor()) as i32,
            cy(y0.floor()) as i32,
            cx(x1.ceil()) as i32,
            cy(y1.ceil()) as i32,
        )
        .expand(GEOMETRY_MARGIN))
    }

    fn canonical(&self) -> Arc<SourceImage> {
        self.canonical
            .get_or_init(|| {
                self.eng
                    .source(self.rec())
                    .unwrap_or_else(|_| self.pass.src.clone())
            })
            .clone()
    }

    fn analysis_scale_for(&self, canon: &SourceImage) -> ReadScale {
        ReadScale::fitting(RANGE_ANALYSIS_LONG_EDGE, canon.size)
    }

    fn render_per_canonical(&self, canon: &SourceImage) -> ReadScale {
        self.pass.scale.on_other_read(self.pass.src.size, canon.size)
    }

    fn range_guided(&self) -> bool {
        let canon = self.canonical();
        self.render_per_canonical(&canon) > self.analysis_scale_for(&canon)
    }

    fn range_ratio(&self) -> f32 {
        let canon = self.canonical();
        self.analysis_scale_for(&canon).per_nonzero(self.render_per_canonical(&canon))
    }

    fn range_radius(&self, ratio: f32) -> i32 {
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let source = (RANGE_GUIDE_RADIUS * render.get()).round().max(1.0) as i32;
        let analysis = (2.0 / ratio.max(1e-6)).ceil() as i32;
        source.max(analysis.max(1))
    }

    fn mask_back(&self, mask: &Mask, frame: FrameExtent, r: Region) -> Result<Region> {
        let mut need = r;
        let guided = self.range_guided();
        let radius = self.range_radius(self.range_ratio());
        for l in mask.layers.iter().filter(|l| self.res.runs(&l.source)) {
            let def = self.res.def(&l.source)?;
            if guided && def.is_range_mask() {
                need = need.union(r.expand(2 * radius));
            } else {
                need = need.union(self.halo(&l.source, frame, self.pass.scale, r)?);
            }
        }
        let mut m = need;
        for md in mask.modifiers.iter().filter(|m| self.res.runs(m)) {
            m = self.halo(md, frame, self.pass.scale, m)?;
        }
        Ok(need.union(m))
    }

    fn back_entry(&self, e: &StackEntry, r: Region, whole: bool, max: &mut i32) -> Result<Region> {
        let (id, enabled) = match e {
            StackEntry::Tool(i) => (i.id(), self.res.runs(i)),
            StackEntry::Masked(m) => (m.id, m.enabled),
        };
        let frame = self.pass.plan.layout.frame_of(id);
        let bound = self.padded_px(frame, self.pass.scale);
        let reached = reaches_into(self.pass.stop, e);
        let enabled = enabled || reached;
        let passes_through = enabled
            && match e {
                StackEntry::Tool(i) => self.res.noop(i),
                StackEntry::Masked(m) => !reached && self.res.entries_noop(&m.entries),
            };
        let need = if !enabled || passes_through {
            r
        } else {
            match e {
                StackEntry::Tool(inst) => {
                    let def = self.res.def(inst)?;
                    let whole_fits_one_tile = whole && bound.w.max(bound.h) <= self.eng.max_tile() as i32;
                    match &def.kind {
                        ToolKind::Geometry(_) if whole_fits_one_tile => bound,
                        ToolKind::Geometry(_) => self.geometry_back(inst, r)?,
                        ToolKind::Filter(_) if !def.uses_pixel_fast_path(&inst.params) => {
                            self.halo(inst, frame, self.pass.scale, r)?
                        }
                        _ => r,
                    }
                }
                StackEntry::Masked(ms) => {
                    let inner = self.back_entries(&ms.entries, r, max)?;
                    r.union(inner).union(self.mask_back(&ms.mask, frame, r)?)
                }
            }
        };
        let out = need.fit(bound);
        *max = (*max).max(out.w).max(out.h);
        Ok(out)
    }

    fn back_entries(&self, entries: &[StackEntry], mut r: Region, max: &mut i32) -> Result<Region> {
        for e in entries.iter().rev() {
            r = self.back_entry(e, r, false, max)?;
        }
        Ok(r)
    }

    fn back_into(&self, e: &StackEntry, reach: Reach, r: Region, max: &mut i32) -> Result<Region> {
        match reach {
            Reach::Excluded => Ok(r),
            Reach::Through => self.back_entry(e, r, false, max),
            Reach::Inside(ms) => {
                let (at, reach) = self.stop_within(&ms.entries);
                let mut r = self.back_into(&ms.entries[at], reach, r, max)?;
                r = self.back_entries(&ms.entries[..at], r, max)?;
                let bound = self.padded_px(self.pass.plan.layout.frame_of(ms.id), self.pass.scale);
                Ok(r.fit(bound))
            }
        }
    }

    fn stop_within<'e>(&self, entries: &'e [StackEntry]) -> (usize, Reach<'e>) {
        let stop = self.pass.stop.expect("only a stopped render walks back from its stop");
        entries
            .iter()
            .enumerate()
            .find_map(|(i, e)| reach_of(stop, e).map(|reach| (i, reach)))
            .expect("a stopped render's stop is in the entries it walks back through")
    }

    pub fn requirements(&self, out: Region) -> Result<Reqs> {
        let stop = self.pass.stop;
        let final_bound = self.padded_px(self.pass.out_frame(), self.pass.scale);
        let mut r = out.fit(final_bound);
        let whole = self.pass.switches.caching && self.proxy_mode() && r == final_bound;
        let mut max = r.w.max(r.h);
        let entries = &self.rec().stack;
        let mut need_out = vec![r; entries.len()];
        let walked = match stop {
            _ if Stop::renders_final_frame(stop) => entries.len(),
            Some(Stop::BeforeStack { .. }) => 0,
            _ => {
                let (at, reach) = self.stop_within(entries);
                r = self.back_into(&entries[at], reach, r, &mut max)?;
                at
            }
        };
        for i in (0..walked).rev() {
            need_out[i] = r;
            r = self.back_entry(&entries[i], r, whole, &mut max)?;
        }
        let base = r;
        let source = self.source_region_at(base, self.pass.scale)?;
        if !self.proxy_mode() {
            max = max.max(source.w).max(source.h);
        }
        Ok(Reqs {
            need_out,
            base,
            source,
            max_dim: max,
        })
    }

    fn proxy_mode(&self) -> bool {
        self.pass.use_proxy && self.pass.switches.caching
    }

    fn source_region_at(&self, base: Region, scale: ReadScale) -> Result<Region> {
        let sf = source_frame(self.pass.src.size);
        let fpx = sf.px(self.pass.long_edge, scale);
        let inv = [
            self.pass.src.size.w as f32 / fpx.w as f32,
            self.pass.src.size.h as f32 / fpx.h as f32,
        ];
        let mut halo = 1;
        if let Some(raw) = &self.rec().raw {
            let probe = Region::new(0, 0, 0, 0);
            halo += self.halo(&raw.demosaic, sf, ReadScale::SOURCE, probe)?.x1();
            for t in raw.tools.iter().take(self.pass.raw_tools).filter(|t| self.res.runs(t)) {
                halo += self.halo(t, sf, ReadScale::SOURCE, probe)?.x1();
            }
        }
        let mut b = [
            base.x as f32 * inv[0],
            base.y as f32 * inv[1],
            base.x1() as f32 * inv[0],
            base.y1() as f32 * inv[1],
        ];
        if let Some(w) = &self.pass.plan.layout.warp {
            let size = [self.pass.src.size.w as f32, self.pass.src.size.h as f32];
            let q = warped_bounds(w, size, b);
            let clamp = |v: f32, hi: f32| v.clamp(0.0, (hi - 1.0).max(0.0));
            let (x0, y0) = (clamp(q[0], size[0]), clamp(q[1], size[1]));
            b = [
                x0,
                y0,
                q[2].clamp(x0 + 1.0, size[0]),
                q[3].clamp(y0 + 1.0, size[1]),
            ];
            let n = crate::warp::SAMPLES;
            let max_footprint_half_extent = (0..3)
                .flat_map(|p| (1..n).map(move |i| (p, i)))
                .map(|(p, i)| {
                    let (r0, r1) = ((i - 1) as f32 / (n - 1) as f32, i as f32 / (n - 1) as f32);
                    let (k0, k1) = (w.ratio(p, r0), w.ratio(p, r1));
                    k0.max(k1) + r1 * ((k1 - k0) / (r1 - r0)).abs()
                })
                .fold(1.0f32, f32::max);
            const CATMULL_ROM_REACH_PX: i32 = 2;
            halo += CATMULL_ROM_REACH_PX + (max_footprint_half_extent * inv[0].max(inv[1])).ceil() as i32;
        }
        Ok(Region::from_bounds(
            b[0].floor() as i32,
            b[1].floor() as i32,
            b[2].ceil() as i32,
            b[3].ceil() as i32,
        )
        .expand(halo)
        .intersect(Region::new(
            0,
            0,
            self.pass.src.size.w as i32,
            self.pass.src.size.h as i32,
        )))
    }

    fn globals(&self, site: Site, input_origin: [i32; 2], grid: Size) -> Vec<u8> {
        let to = self.rec().working.to_xyz();
        let from = to.inverse().unwrap();
        const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
        let focal_per_sensor_diagonal = self
            .pass
            .src
            .lens
            .as_ref()
            .and_then(|l| {
                let (f, crop) = (l.focal_length?, l.crop_factor?);
                let sensor_diagonal_mm = FULL_FRAME_DIAGONAL_MM / crop;
                (f > 0.0 && crop > 0.0).then_some(f / sensor_diagonal_mm)
            })
            .unwrap_or(0.0)
            .clamp(0.0, 1000.0);
        let rs = site.region.size();
        let (cfa_size, cfa) = match &self.pass.src.pixels {
            SourcePixels::Mosaic(m) => ([m.cfa.width, m.cfa.height], CoreGlobals::cfa_colors(&m.cfa.colors)),
            _ => ([0, 0], CoreGlobals::cfa_colors(&[])),
        };
        let probe = site.probe.and_then(|id| self.pass.plan.probes.get(&id));
        let (stat, len) = probe.map_or(([0.0; 4], 0), |p| (p.value.stat, p.value.data.len()));
        let as_shot = self.pass.src.as_shot.unwrap_or(Cct::NEUTRAL);
        let globals = CoreGlobals {
            to_xyz: to,
            from_xyz: from,
            frame: site.frame.pt,
            scale: site.scale.get(),
            long_edge: self.pass.long_edge,
            origin: site.region.origin(),
            input_origin,
            render_size: [grid.w, grid.h],
            region_size: [rs.w, rs.h],
            cfa_size,
            source_scale: site.scale.per_full_res_source_px(self.pass.src.bin_factor()),
            probe_len: len as u32,
            cfa,
            probe: stat,
            lens_focal: focal_per_sensor_diagonal,
            as_shot: [as_shot.kelvin as f32, as_shot.tint as f32],
        };
        globals.bytes()
    }

    fn dispatch(
        &mut self,
        unit: &ShaderUnit,
        tools: &[&Instance],
        input: Input,
        site: Site,
        binds: Binds,
        grid: Size,
    ) {
        let c = self.eng.pipelines.get(self.gpu(), unit);
        let globals = self.globals(site, input.origin, grid);
        let params_len = binds.staged_params.map_or(0, <[u8]>::len);
        self.work.reserve(&[params_len, globals.len()]);
        let staged = binds.staged_params.map(|p| self.work.stage(p));
        let (ring, globals_at) = self.work.stage(&globals);
        let probe_data = site
            .probe
            .and_then(|id| self.pass.plan.probes.get(&id))
            .and_then(|p| p.texture(self.eng.gpu()))
            .unwrap_or(&self.eng.constants.no_probe_data);
        let g0 = [
            Res::Ring(&ring, globals_at),
            Res::Tex(input.img),
            Res::Tex(&self.pass.core.atlas),
            Res::Luts(&self.pass.core.luts),
            Res::Buffer(&self.pass.core.data),
            Res::Tex(probe_data),
        ];
        let g1: Vec<Res> = (staged.iter().map(|(buffer, at)| Res::Ring(buffer, *at)))
            .chain(binds.g1.iter().copied())
            .collect();
        let workgroups = [grid.w.div_ceil(c.workgroup[0]), grid.h.div_ceil(c.workgroup[1])];
        self.work.compute(&c, [&g0, &g1, binds.g2], workgroups, tools.iter().map(|i| i.id));
        self.pass.stats.dispatches += 1;
    }

    fn tool_binds(&self, defs: &[(Arc<ToolDef>, &Instance)]) -> (Vec<(wgpu::Buffer, BufferRange)>, Vec<Img>) {
        use crate::wgsl::ToolTexture;
        let mut bufs = Vec::new();
        let mut textures = Vec::new();
        for (def, inst) in defs {
            bufs.push(self.pass.plan.uniforms.bound(self.gpu(), inst));
            for t in crate::wgsl::tool_textures(&def.params) {
                textures.push(match t {
                    ToolTexture::Blob(key) => {
                        let r = inst.params.at_as::<Option<BlobRef>>(&ParamPath::key(&key)).flatten();
                        self.eng.blob_view(self.rec(), r.as_ref(), &self.ctx.hold)
                    }
                    ToolTexture::ValueOfEachCode => self.eng.constants.value_of_each_code.clone(),
                });
            }
        }
        (bufs, textures)
    }

    fn g1<'b>(
        defs: &[(Arc<ToolDef>, &Instance)],
        bufs: &'b [(wgpu::Buffer, BufferRange)],
        textures: &'b [Img],
    ) -> Vec<Res<'b>> {
        let mut out = Vec::new();
        let mut textures = textures.iter();
        for (i, (def, _)) in defs.iter().enumerate() {
            let (buffer, range) = &bufs[i];
            out.push(Res::BufferAt(buffer, *range));
            for _ in crate::wgsl::tool_textures(&def.params) {
                out.push(Res::Tex(textures.next().expect("tool_binds made one texture per tool texture")));
            }
        }
        out
    }

    fn site_of(&self, f: &FramePixels, scale: ReadScale) -> Site {
        Site {
            frame: f.frame,
            scale,
            region: f.region(),
            probe: None,
        }
    }

    fn probe_hash(&self, e: &StackEntry) -> u64 {
        let mut h = 0;
        walk_entries(std::slice::from_ref(e), |n, _| {
            if let Node::Instance(i, Role::Tool) = n
                && let Some(p) = self.pass.plan.probes.get(&i.id)
            {
                h = mix(h, p.hash);
            }
            ControlFlow::<()>::Continue(())
        });
        h
    }

    fn run_pixel(
        &mut self,
        tools: &[&Instance],
        input: &FramePixels,
        mosaic: bool,
        mask_out: bool,
        scale: ReadScale,
    ) -> Result<Img> {
        let defs: Vec<(Arc<ToolDef>, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.res.def(i)?.clone(), *i)))
            .collect::<Result<Vec<_>>>()?;
        let fmt = if mosaic || mask_out {
            wgpu::TextureFormat::R32Float
        } else {
            crate::wgsl::WORKING
        };
        let key = ShaderUnitKey::Pixel {
            format: fmt,
            mask_out,
            tools: ToolVersion::all(&defs),
        };
        let unit = self.eng.unit(key, || {
            pixel_unit(
                &defs.iter().map(|(d, _)| d.as_ref()).collect::<Vec<_>>(),
                fmt,
                mask_out,
            )
        })?;
        let out = self.texture(input.img.size, fmt, "pixel");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let mut site = self.site_of(input, scale);
        if mosaic && let [only_tool] = tools {
            site.probe = Some(only_tool.id);
        }
        self.dispatch(
            &unit,
            tools,
            Input::of(input),
            site,
            Binds {
                staged_params: None,
                g1: &g1,
                g2: &[Res::Tex(&out)],
            },
            out.size,
        );
        if !mask_out && !mosaic {
            self.pass.stats.pixel_units += 1;
        }
        Ok(out)
    }

    fn run_geometry(
        &mut self,
        tools: &[&Instance],
        input: &FramePixels,
        out_frame: FrameExtent,
        out_region: Region,
    ) -> Result<FramePixels> {
        let defs: Vec<(Arc<ToolDef>, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.res.def(i)?.clone(), *i)))
            .collect::<Result<Vec<_>>>()?;
        let unit = self.eng.unit(ShaderUnitKey::Geometry(ToolVersion::all(&defs)), || {
            geometry_unit(&defs.iter().map(|(d, _)| d.as_ref()).collect::<Vec<_>>())
        })?;
        let size = out_region.size();
        let out = self.texture(size, crate::wgsl::WORKING, "geometry");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let site = Site {
            frame: out_frame,
            scale: self.pass.scale,
            region: out_region,
            probe: None,
        };
        self.dispatch(
            &unit,
            tools,
            Input::of(input),
            site,
            Binds {
                staged_params: None,
                g1: &g1,
                g2: &[Res::Tex(&out)],
            },
            size,
        );
        self.pass.stats.resamples += 1;
        Ok(FramePixels {
            img: out,
            frame: out_frame,
            origin: out_region.origin(),
        })
    }

    fn run_graph(
        &mut self,
        inst: &Instance,
        input: &FramePixels,
        mask: Option<&Img>,
        scale: ReadScale,
    ) -> Result<Img> {
        let def = self.res.def(inst)?.clone();
        let graph = def.kind.graph().expect("validation admits only filter-graph tools where a graph runs");
        let defs = vec![(def.clone(), inst)];
        let (bufs, blobs) = self.tool_binds(&defs);
        let mut inter: HashMap<String, Img> = HashMap::new();
        let mut site = self.site_of(input, scale);
        site.probe = Some(inst.id);
        for pass in &graph.passes {
            if !def.pass_enabled(pass, &inst.params) {
                if let Some(fb) = &pass.fallback {
                    let alias = match fb {
                        TexRef::Input => input.img.clone(),
                        TexRef::Mask => mask.expect(MASK_ONLY_INSIDE_A_MASK).clone(),
                        TexRef::Intermediate(n) => inter.get(n).cloned().ok_or_else(|| EngineError::Tool {
                            tool: def.id.clone(),
                            failure: ToolFailure::FallbackSkipped {
                                pass: pass.name.clone(),
                                texture: n.clone(),
                            },
                        })?,
                    };
                    inter.insert(pass.writes.name.clone(), alias);
                }
                continue;
            }
            let key = ShaderUnitKey::Pass {
                tool: ToolVersion::of(&def),
                pass: pass.name.clone(),
            };
            let unit = self.eng.unit(key, || pass_unit(&def, graph, pass))?;
            let size = {
                let s = input.img.size;
                let f = |v: u32| ((v as f32 * pass.writes.scale).ceil() as u32).max(1);
                Size::new(f(s.w), f(s.h))
            };
            let out = self.texture(size,
                crate::wgsl::assemble::tex_format(pass.writes.format),
                &pass.name,
            );
            {
                let mut g2: Vec<Res> = Vec::new();
                for r in &pass.reads {
                    match r {
                        TexRef::Input => {}
                        TexRef::Mask => g2.push(Res::Tex(mask.expect(MASK_ONLY_INSIDE_A_MASK))),
                        TexRef::Intermediate(n) => {
                            let t = inter.get(n).ok_or_else(|| EngineError::Tool {
                                tool: def.id.clone(),
                                failure: ToolFailure::PassInputSkipped {
                                    pass: pass.name.clone(),
                                    texture: n.clone(),
                                },
                            })?;
                            g2.push(Res::Tex(t));
                        }
                    }
                }
                g2.push(Res::Tex(&out));
                let g1 = Self::g1(&defs, &bufs, &blobs);
                self.dispatch(&unit, &[inst], Input::of(input), site, Binds { staged_params: None, g1: &g1, g2: &g2 }, size);
            }
            inter.insert(pass.writes.name.clone(), out);
        }
        inter.remove("out").ok_or_else(|| EngineError::Tool {
            tool: def.id.clone(),
            failure: ToolFailure::NoOutput,
        })
    }

    fn internal<P: InternalParams>(
        &mut self,
        params: P,
        input: &FramePixels,
        site: Site,
        outputs: &[Res],
        grid: Size,
    ) -> Result<()> {
        let shader = P::SHADER;
        let unit = self.eng.unit(ShaderUnitKey::Internal(shader), || Ok(shader.unit()))?;
        let bytes = params.bytes();
        self.dispatch(
            &unit,
            &[],
            Input::of(input),
            site,
            Binds {
                staged_params: Some(&bytes),
                g1: &[],
                g2: outputs,
            },
            grid,
        );
        Ok(())
    }

    fn run_filter_tool(&mut self, inst: &Instance, input: &FramePixels) -> Result<FramePixels> {
        let result = self.run_graph(inst, input, None, self.pass.scale)?;
        if inst.opacity == 1.0
            && inst.blend == crate::edit::Blend::Normal
            && result.format() == crate::wgsl::WORKING
        {
            return Ok(FramePixels {
                img: result,
                ..input.clone()
            });
        }
        let out = self.texture(input.img.size, crate::wgsl::WORKING, "blend");
        let site = self.site_of(input, self.pass.scale);
        self.internal(
            FilterBlendParams {
                opacity: inst.opacity,
                blend: inst.blend.code(),
            },
            input,
            site,
            &[Res::Tex(&result), Res::Tex(&out)],
            out.size,
        )?;
        Ok(FramePixels {
            img: out,
            ..input.clone()
        })
    }

    fn mask_source(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        def: &Arc<ToolDef>,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        if let Some(param) = def.dab_param() {
            return self.run_dabs(inst, def, param, input);
        }
        let key = input_key.map(|k| k.derive::<MaskLayerKey>(self.res.instance_key(inst)));
        if let Some(k) = &key
            && let Some(hit) = self.eng.caches.get(k, &self.ctx.hold)
        {
            return Ok(hit.img.clone());
        }
        let img = match def.kind {
            _ if def.is_range_mask() => self.range_mask(ms, inst, input)?,
            ToolKind::Pixel { .. } => self.run_pixel(&[inst], input, false, true, self.pass.scale)?,
            _ => self.run_graph(inst, input, None, self.pass.scale)?,
        };
        if let Some(k) = key {
            self.layer_put(k, &img, Arc::new([]));
        }
        Ok(img)
    }

    fn layer_put(&self, key: Key<MaskLayerKey>, img: &Img, dabs: Arc<[[f32; DAB_LEN]]>) {
        let bytes = img_bytes(img) + size_of_val(&*dabs) as u64;
        let raster = LayerRaster {
            img: img.clone(),
            dabs,
        };
        self.eng.caches.put(key, raster, bytes, &self.ctx.hold);
    }

    fn run_dabs(
        &mut self,
        inst: &Instance,
        def: &Arc<ToolDef>,
        param: &str,
        input: &FramePixels,
    ) -> Result<Img> {
        let region = input.region();
        let uniform_bytes = self.pass.plan.uniforms.of(inst).to_vec();
        let at = param_offset(&def.params, param).expect("a tool's dab param is one of its params");
        let whole_stroke = CoreDataRef::read_at(&uniform_bytes, at);
        let (first, count) = (whole_stroke.offset as usize, whole_stroke.count as usize);
        let data = &self.pass.plan.uniforms.res.data[first..first + count * DAB_LEN];
        let dabs: Arc<[[f32; DAB_LEN]]> = bytemuck::cast_slice(data).into();

        let others: Vec<_> = inst.params.iter().filter(|(k, _)| *k != param).collect();
        let raster_key: Key<MaskLayerKey> = self.pass.inputs.working.key((
            (inst.id, &inst.tool, def.version, inst.opacity, inst.blend),
            others,
            (input.frame.pt, self.pass.scale.bits(), region),
        ));
        let cached = self
            .pass
            .switches
            .caching
            .then(|| self.eng.caches.get(&raster_key, &self.ctx.hold))
            .flatten()
            .filter(|c| dabs.starts_with(&c.dabs));
        if let Some(c) = &cached
            && c.dabs.len() == dabs.len()
        {
            return Ok(c.img.clone());
        }
        let acc = self.zeroed_texture(region.size(),
            wgpu::TextureFormat::R32Float,
            "dabs",
        );
        let mut done = 0;
        if let Some(c) = cached {
            self.work.copy(&c.img, &acc, [0, 0]);
            done = c.dabs.len();
        }
        let defs = [(def.clone(), inst)];
        let unit = self.eng.unit(ShaderUnitKey::Dabs(ToolVersion::of(def)), || dab_unit(def))?;
        let (bufs, blobs) = self.tool_binds(&defs);
        while done < dabs.len() {
            let n = dab_chunk(&dabs[done..]);
            let chunk = &dabs[done..done + n];
            let r = dab_bounds(chunk, self.pass.scale.render_px_per_pt(self.pass.long_edge)).intersect(region);
            if !r.is_empty() {
                let mut u = uniform_bytes.clone();
                let chunk_of_the_stroke = CoreDataRef {
                    offset: (first + done * DAB_LEN) as u32,
                    count: n as u32,
                    ..whole_stroke
                };
                chunk_of_the_stroke.write_at(&mut u, at);
                let g1 = Self::g1(&defs, &bufs, &blobs);
                let out = self.texture(r.size(), acc.format(), "dab chunk");
                let site = self.site_of(input, self.pass.scale);
                self.dispatch(
                    &unit,
                    &[inst],
                    Input {
                        img: &input.img,
                        origin: r.origin(),
                    },
                    site,
                    Binds {
                        staged_params: Some(&u),
                        g1: &g1[1..],
                        g2: &[Res::Tex(&acc), Res::Tex(&out)],
                    },
                    out.size,
                );
                self.work.copy(&out, &acc, [r.x - region.x, r.y - region.y]);
            }
            done += n;
        }
        if self.pass.switches.caching {
            self.layer_put(raster_key, &acc, dabs);
        }
        Ok(acc)
    }

    fn analysis_base(&mut self, canon: &Arc<SourceImage>, scale: ReadScale) -> Result<Img> {
        self.submit();
        let developed = Stop::BeforeStack { raw_tools: self.res.raw_tool_count() };
        let pass = self.sub_pass(canon.clone(), scale, developed, None)?;
        self.in_sub_pass(pass, |ex| ex.get_or_build_analysis_base())
    }

    fn range_input_parts(&self, ms: &MaskStack) -> (Key<RangeInputKey>, FrameExtent, ReadScale) {
        let canon = self.canonical();
        let scale = self.analysis_scale_for(&canon);
        let frame = self.pass.plan.layout.frame_of(ms.id);
        let key = Engine::probe_input_key_for_entries(
            &canon,
            self.res,
            self.res.raw_key(),
            self.res.key_rendered_before(ms.id),
            self.pass.plan.layout.tool_data.generation(),
        )
        .derive((scale.bits(), canon.size));
        (key, frame, scale)
    }

    fn range_input(
        &mut self,
        ms: &MaskStack,
        key: Key<RangeInputKey>,
        frame: FrameExtent,
        scale: ReadScale,
    ) -> Result<RangeInput> {
        if let Some(i) = self.range_inputs.get(&ms.id) {
            return Ok(i.clone());
        }
        let canon = self.canonical();
        let cached = self.eng.caches.get(&key, &self.ctx.hold);
        let input = if let Some(i) = cached {
            (*i).clone()
        } else {
            self.eng.range_inputs.fetch_add(1, Ordering::Relaxed);
            let base = self.analysis_base(&canon, scale)?;
            let size = padded(frame.px(canon.size.long_edge() as f32, scale)).size();
            let dst = self.texture_a_cache_keeps(size,
                wgpu::TextureFormat::Rgba16Float,
                "range input",
            );
            self.submit();
            let pass = self.sub_pass(canon.clone(), scale, Stop::Before(ms.id), Some((base, scale)))?;
            self.in_sub_pass(pass, |ex| {
                let out = ex.whole_out();
                ex.each_tile(out, |ex, frame_px, rect| ex.stamp_to_proxy(frame_px, &dst, rect))?;
                Ok(ex.eng.gpu().wait()?)
            })?;
            let input = RangeInput {
                img: dst,
                frame,
                scale,
                key: key.clone(),
            };
            if self.pass.switches.caching {
                let bytes = img_bytes(&input.img);
                self.eng.caches.put(key, input.clone(), bytes, &self.ctx.hold);
            }
            input
        };
        self.range_inputs.insert(ms.id, input.clone());
        Ok(input)
    }

    fn range_layer_mask(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        input: &RangeInput,
    ) -> Result<Img> {
        let key: Key<RangeMaskKey> = input.key.derive(self.res.instance_key(inst));
        self.submit();
        let pass = self.sub_pass(self.canonical(), input.scale, Stop::Before(ms.id), None)?;
        let frame_px = FramePixels {
            img: input.img.clone(),
            frame: input.frame,
            origin: [0, 0],
        };
        let mask = self.in_pass(pass, |ex| ex.run_pixel(&[inst], &frame_px, false, true, input.scale))?;
        self.eng.range_masks.fetch_add(1, Ordering::Relaxed);
        if self.pass.switches.caching {
            let bytes = img_bytes(&mask);
            self.eng.caches.put(key, mask.clone(), bytes, &self.ctx.hold);
        }
        Ok(mask)
    }

    fn range_mask(&mut self, ms: &MaskStack, inst: &Instance, guide: &FramePixels) -> Result<Img> {
        let (input_key, frame, scale) = self.range_input_parts(ms);
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let analysis_key: Key<RangeMaskKey> = input_key.derive(self.res.instance_key(inst));
        let mask = if let Some(m) =
            self.range_masks.get(&inst.id).cloned() {
            m
        } else if let Some(m) = self.eng.caches.get(&analysis_key, &self.ctx.hold) {
            self.range_masks.insert(inst.id, (*m).clone());
            (*m).clone()
        } else {
            let input = self.range_input(ms, input_key, frame, scale)?;
            let m = self.range_layer_mask(ms, inst, &input)?;
            self.range_masks.insert(inst.id, m.clone());
            m
        };
        if render <= scale {
            return self.sample_range_mask(guide, &mask, scale.per_nonzero(render));
        }
        let ratio = scale.per_nonzero(render);
        let radius = self.range_radius(ratio);
        let response = FramePixels {
            img: self.run_pixel(&[inst], guide, false, true, self.pass.scale)?,
            ..guide.clone()
        };
        self.eng.range_guided.fetch_add(1, Ordering::Relaxed);
        self.guided_range_mask(guide, &mask, &response, ratio, radius)
    }

    fn sample_range_mask(&mut self, guide: &FramePixels, mask: &Img, ratio: f32) -> Result<Img> {
        let out = self.texture(guide.img.size,
            wgpu::TextureFormat::R32Float,
            "range mask",
        );
        let input = FramePixels {
            img: mask.clone(),
            frame: guide.frame,
            origin: [0, 0],
        };
        self.internal(
            RangeSampleParams {
                analysis_px_per_render_px: ratio,
            },
            &input,
            self.site_of(guide, self.pass.scale),
            &[Res::Tex(&out)],
            out.size,
        )?;
        Ok(out)
    }

    fn guided_scratch(&mut self, size: crate::geom::Size) -> (Img, Img) {
        let key = (size.w, size.h);
        if let Some((a, b)) = self.range_scratch.get(&key) {
            return (a.clone(), b.clone());
        }
        let a = self.texture(size, crate::wgsl::WORKING, "range moments");
        let b = self.texture(size, crate::wgsl::WORKING, "range moments");
        self.range_scratch.insert(key, (a.clone(), b.clone()));
        (a, b)
    }

    fn guided_range_mask(
        &mut self,
        guide: &FramePixels,
        mask: &Img,
        response: &FramePixels,
        ratio: f32,
        r: i32,
    ) -> Result<Img> {
        let site = self.site_of(guide, self.pass.scale);
        let (moments, blurred) = self.guided_scratch(guide.img.size);
        self.internal(
            GuidedInitParams {
                analysis_px_per_render_px: ratio,
            },
            response,
            site,
            &[Res::Tex(mask), Res::Tex(&moments)],
            moments.size,
        )?;
        let a = FramePixels {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedBoxHParams { radius: r },
            &a,
            site,
            &[Res::Tex(&blurred)],
            blurred.size,
        )?;
        let b = FramePixels {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedMomentsVParams {
                radius: r,
                eps: RANGE_GUIDE_EPS,
            },
            &b,
            site,
            &[Res::Tex(&moments)],
            moments.size,
        )?;
        let c = FramePixels {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedBoxHParams { radius: r },
            &c,
            site,
            &[Res::Tex(&blurred)],
            blurred.size,
        )?;
        let out = self.texture(guide.img.size,
            wgpu::TextureFormat::R32Float,
            "range mask",
        );
        let d = FramePixels {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            GuidedAbVParams { radius: r },
            &d,
            site,
            &[Res::Tex(&response.img), Res::Tex(&out)],
            out.size,
        )?;
        Ok(out)
    }

    fn eval_mask(
        &mut self,
        ms: &MaskStack,
        mask: &Mask,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Img> {
        let mut acc: Option<Img> = None;
        let site = self.site_of(input, self.pass.scale);
        for layer in mask.layers.iter().filter(|l| !self.res.noop(&l.source)) {
            let def = self.res.def(&layer.source)?.clone();
            let m = self.mask_source(ms, &layer.source, &def, input, input_key)?;
            let out = self.texture(input.img.size,
                wgpu::TextureFormat::R32Float,
                "mask",
            );
            let params = MaskCombineParams {
                mode: layer.combine.code(),
                density: layer.density,
                has_layers_before: acc.is_some() as u32,
                invert: layer.invert as u32,
            };
            let a = acc.as_ref().unwrap_or(&m);
            self.internal(
                params,
                input,
                site,
                &[Res::Tex(a), Res::Tex(&m), Res::Tex(&out)],
                out.size,
            )?;
            acc = Some(out);
        }
        let mut acc = match acc {
            Some(a) => a,
            None => self.zeroed_texture(input.img.size,
                wgpu::TextureFormat::R32Float,
                "empty mask",
            ),
        };
        for m in mask.modifiers.iter().filter(|m| !self.res.noop(m)) {
            acc = self.run_graph(m, input, Some(&acc), self.pass.scale)?;
        }
        Ok(acc)
    }

    fn run_mask_stack(
        &mut self,
        ms: &MaskStack,
        input: &FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        let stop = self.pass.stop;
        if stop == Some(Stop::Before(ms.id)) {
            return Ok(Flow::Stopped(input.clone()));
        }
        if stops_inside(stop, ms) {
            return self.stack(&ms.entries, input.clone(), input_key);
        }
        let asked = stop.and_then(Stop::mask) == Some(ms.id);
        if self.res.entries_noop(&ms.entries) && !asked {
            return Ok(Flow::Done(input.clone()));
        }
        let mask = self.eval_mask(ms, &ms.mask, input, input_key)?;
        if asked {
            return Ok(Flow::Stopped(FramePixels {
                img: mask,
                ..input.clone()
            }));
        }
        let inner = match self.stack(&ms.entries, input.clone(), input_key)? {
            Flow::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let out = self.texture(input.img.size,
            crate::wgsl::WORKING,
            "ministack",
        );
        let site = self.site_of(input, self.pass.scale);
        self.internal(
            MaskMixParams {
                opacity: ms.opacity,
                invert: ms.mask.invert as u32,
            },
            input,
            site,
            &[
                Res::Tex(&inner.img),
                Res::Tex(&mask),
                Res::Tex(&out),
            ],
            out.size,
        )?;
        let f = FramePixels {
            img: out,
            ..input.clone()
        };
        if self.pass.stop == Some(Stop::After(ms.id)) {
            return Ok(Flow::Stopped(f));
        }
        Ok(Flow::Done(f))
    }

    fn upload_source(&self, region: Region) -> Img {
        let src = &self.pass.src;
        let key: Key<UploadKey> = self.pass.inputs.working.source().key(region);
        if let Some(i) = self.eng.caches.get(&key, &self.ctx.hold) {
            return (*i).clone();
        }
        let (x, y) = (region.x as usize..region.x1() as usize, region.y as usize..region.y1() as usize);
        let img = match (&src.original, &src.pixels) {
            (Some(Original::FullRes(full_res)), SourcePixels::Rgb(_)) => {
                let texels = full_res.texels(x, y);
                Img::upload_pod(self.gpu(), region.size(), wgpu::TextureFormat::Rgba32Float, &texels, "source")
            }
            (Some(Original::FullRes(full_res)), SourcePixels::Mosaic(_)) => {
                let texels: Vec<f32> = full_res.texels(x, y).iter().map(|t| t[0]).collect();
                Img::upload_pod(self.gpu(), region.size(), wgpu::TextureFormat::R32Float, &texels, "mosaic")
            }
            (_, SourcePixels::Rgb(d)) => {
                let texels = rows_of(d, src.size.w as usize, x, y);
                Img::upload_pod(self.gpu(), region.size(), wgpu::TextureFormat::Rgba32Float, &texels, "source")
            }
            (_, SourcePixels::Mosaic(m)) => {
                let texels = rows_of(&m.data, src.size.w as usize, x, y);
                Img::upload_pod(self.gpu(), region.size(), wgpu::TextureFormat::R32Float, &texels, "mosaic")
            }
        };
        if self.pass.switches.caching {
            let bytes = img_bytes(&img);
            self.eng.caches.put(key, img.clone(), bytes, &self.ctx.hold);
        }
        img
    }

    fn base(&mut self, reqs_base: Region, sreg: Region, scale: ReadScale) -> Result<FramePixels> {
        let src = self.pass.src.clone();
        let frame = source_frame(src.size);
        let full = self.upload_source(sreg);
        let src_site = Site {
            frame,
            scale: ReadScale::SOURCE,
            region: sreg,
            probe: None,
        };
        let mut linear = FramePixels {
            img: full,
            frame,
            origin: sreg.origin(),
        };
        let matrix = match &src.pixels {
            SourcePixels::Rgb(_) => rgb_matrix(&src.primaries, &self.rec().working.primaries),
            SourcePixels::Mosaic(m) => {
                let raw = self.rec().raw.as_ref().expect("validation pairs a mosaic source with a raw block");
                for t in raw.tools.iter().take(self.pass.raw_tools).filter(|t| !self.res.noop(t)) {
                    let img = self.run_pixel(&[t], &linear, true, false, ReadScale::SOURCE)?;
                    linear = FramePixels { img, ..linear };
                }
                let wb = self.texture(linear.img.size,
                    wgpu::TextureFormat::R32Float,
                    "wb",
                );
                self.internal(
                    WbScaleParams { wb: m.wb },
                    &linear,
                    src_site,
                    &[Res::Tex(&wb)],
                    wb.size,
                )?;
                linear = FramePixels { img: wb, ..linear };
                let rgb = self.run_graph(&raw.demosaic, &linear, None, ReadScale::SOURCE)?;
                linear = FramePixels { img: rgb, ..linear };
                let xyz_to_working = self.rec().working.to_xyz().inverse().unwrap();
                let adapt = bradford(Chromaticity::D65, self.rec().working.primaries.white());
                xyz_to_working.mul(&adapt).mul(&m.cam_to_xyz)
            }
        };
        let fpx = frame.px(self.pass.long_edge, scale);
        let out = self.texture(reqs_base.size(), crate::wgsl::WORKING, "base");
        let inv = [
            src.size.w as f32 / fpx.w as f32,
            src.size.h as f32 / fpx.h as f32,
        ];
        let size = [src.size.w as f32, src.size.h as f32];
        let site = Site {
            frame,
            scale,
            region: reqs_base,
            probe: None,
        };
        let outputs = [Res::Tex(&out)];
        match &self.pass.plan.layout.warp {
            Some(w) => {
                let mut t = [[0.0f32; 4]; WARP_TABLE];
                for (row, k) in t.iter_mut().zip(crate::warp::table(w, WARP_TABLE)) {
                    *row = [k[0], k[1], k[2], 0.0];
                }
                let params = ResampleWarpParams {
                    source_to_working: matrix,
                    src_px_per_render_px: inv,
                    src_size_full_res_px: size,
                    centre_src_px: [w.centre[0] * size[0], w.centre[1] * size[1]],
                    radius_normalisation_src_px: w.max_radius(size),
                    t: UniformArray(t),
                };
                self.internal(params, &linear, site, &outputs, out.size)?;
            }
            None => {
                let params = ResampleParams {
                    source_to_working: matrix,
                    src_px_per_render_px: inv,
                    src_size_full_res_px: size,
                };
                self.internal(params, &linear, site, &outputs, out.size)?;
            }
        }
        Ok(FramePixels {
            img: out,
            frame,
            origin: reqs_base.origin(),
        })
    }

    pub(crate) fn base_key(&self, reqs: &Reqs) -> Key<FrameKey> {
        const DEVELOPED_DIRECTLY: u32 = 0;
        let proxy_scale_bits = if self.proxy_mode() {
            self.pass.proxy_scale.bits()
        } else {
            DEVELOPED_DIRECTLY
        };
        self.pass.develop_inputs
            .key((self.pass.scale.bits(), proxy_scale_bits, reqs.base, reqs.source))
    }

    fn proxy_content(&self) -> &Key<ProxyContentKey> {
        self.pass.inputs.proxy_content(self.res)
    }

    pub(crate) fn proxy_key(&self) -> Key<ProxyKey> {
        self.proxy_content().derive(self.pass.proxy_scale.bits())
    }

    fn develop_into(&mut self, dst: &Img, full: Region, scale: ReadScale) -> Result<()> {
        let limit = self.eng.max_tile() as i32;
        let tiles = plan_tiles(full, limit, TileBound::SourceRead, |tile| self.source_region_at(tile, scale), |s| s.w.max(s.h))?;
        for (tile, sreg) in tiles {
            let b = self.base(tile, sreg, scale)?;
            self.stamp_to_proxy(&b, dst, tile)?;
            drop(b);
            self.submit();
        }
        Ok(())
    }

    fn get_or_build_proxy(&mut self) -> Result<Img> {
        let slot: ProxySlot = (self.pass.inputs.working.source().id(), self.pass.is_binned);
        let key = self.proxy_key();
        let data_gen = self.pass.plan.layout.tool_data.generation();
        let content_key = self.proxy_content().clone();
        enum Found {
            Same(Img),
            Denser(Img, ReadScale),
            Nothing,
        }
        let found = match self.eng.caches.proxy(&slot, &self.ctx.hold) {
            Some(e) if e.key == key => Found::Same(e.img.clone()),
            Some(e) if e.content_key == content_key && e.scale > self.pass.proxy_scale => {
                Found::Denser(e.img.clone(), e.scale)
            }
            _ => Found::Nothing,
        };
        let denser = match found {
            Found::Same(img) => return Ok(img),
            Found::Denser(img, scale) => Some((img, scale)),
            Found::Nothing => None,
        };
        let frame = source_frame(self.pass.src.size);
        let full = self.padded_px(frame, self.pass.proxy_scale);
        let proxy = self.texture_a_cache_keeps(full.size(),
            wgpu::TextureFormat::Rgba16Float,
            "proxy",
        );
        let developed = denser.is_none();
        if let Some((img, scale)) = denser {
            self.downsample_proxy(&img, scale, &proxy, full)?;
        } else {
            self.develop_into(&proxy, full, self.pass.proxy_scale)?;
        }
        let tool_data_unchanged = self.eng.tool_data().generation() == data_gen;
        if tool_data_unchanged {
            self.eng.caches.keep_proxy(
                slot,
                ProxyEntry {
                    key,
                    content_key,
                    scale: self.pass.proxy_scale,
                    img: proxy.clone(),
                },
                &self.ctx.hold,
            );
        }
        if developed {
            self.eng
                .proxy_builds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(proxy)
    }

    fn downsample_proxy(
        &mut self,
        src: &Img,
        src_scale: ReadScale,
        dst: &Img,
        full: Region,
    ) -> Result<()> {
        let frame = source_frame(self.pass.src.size);
        let site = Site {
            frame,
            scale: self.pass.proxy_scale,
            region: full,
            probe: None,
        };
        let input = FramePixels {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let params = ProxyDownsampleParams {
            proxy_texel_under_tile_top_left: [0.0, 0.0],
            proxy_px_per_output_px: src_scale.per(self.pass.proxy_scale),
        };
        self.internal(
            params,
            &input,
            site,
            &[Res::Tex(dst)],
            full.size(),
        )
    }

    fn get_or_build_analysis_base(&mut self) -> Result<Img> {
        let scale = self.pass.scale;
        let key: Key<AnalysisBaseKey> = self.proxy_content().derive(scale.bits());
        if let Some(img) = self.eng.caches.analysis_base(&key, &self.ctx.hold) {
            return Ok(img);
        }
        let frame = source_frame(self.pass.src.size);
        let full = self.padded_px(frame, scale);
        let base = self.texture_a_cache_keeps(full.size(),
            wgpu::TextureFormat::Rgba16Float,
            "analysis base",
        );
        self.develop_into(&base, full, scale)?;
        self.eng.caches.keep_analysis_base(
            AnalysisBase {
                key,
                img: base.clone(),
            },
            &self.ctx.hold,
        );
        Ok(base)
    }

    fn stamp_to_proxy(&mut self, src: &FramePixels, dst: &Img, rect: Region) -> Result<()> {
        assert_eq!(src.region().intersect(rect), rect, "a stamp copies only pixels its source frame holds");
        let site = self.site_of(src, self.pass.proxy_scale);
        let [x, y] = src.origin;
        self.internal(
            StampToProxyParams {
                read_from: [rect.x - x, rect.y - y],
                write_to: rect.origin(),
            },
            src,
            site,
            &[Res::Tex(dst)],
            rect.size(),
        )
    }

    fn base_from_whole(&mut self, src: &Img, src_scale: ReadScale, base_region: Region) -> Result<FramePixels> {
        let frame = source_frame(self.pass.src.size);
        let out = self.texture(base_region.size(), crate::wgsl::WORKING, "base");
        let site = Site {
            frame,
            scale: self.pass.scale,
            region: base_region,
            probe: None,
        };
        let input = FramePixels {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let ratio = src_scale.per(self.pass.scale);
        let params = StampFromProxyParams {
            proxy_texel_under_tile_top_left: [
                base_region.x as f32 * ratio,
                base_region.y as f32 * ratio,
            ],
            proxy_px_per_output_px: ratio,
        };
        self.internal(
            params,
            &input,
            site,
            &[Res::Tex(&out)],
            out.size,
        )?;
        Ok(FramePixels {
            img: out,
            frame,
            origin: base_region.origin(),
        })
    }

    #[cfg(test)]
    pub fn run(&mut self, out: Region) -> Result<Flow> {
        let reqs = self.requirements(out)?;
        let flow = self.flow_with(reqs);
        self.submit();
        flow
    }

    fn flow_with(&mut self, reqs: Reqs) -> Result<Flow> {
        let entries = &self.rec().stack;
        let base_key = self.base_key(&reqs);
        let mut entry_keys = Vec::with_capacity(entries.len());
        let mut k = base_key.clone();
        let mut produced = reqs.base;
        for (i, e) in entries.iter().enumerate() {
            if let StackEntry::Tool(t) = e
                && self.res.changes_geometry(t)?
            {
                produced = reqs.need_out[i];
            }
            k = self.entry_key(&k, e).then(produced);
            entry_keys.push(k.clone());
        }
        let caching = Stop::renders_final_frame(self.pass.stop) && self.pass.switches.caching;
        let cache_search_end = match self.pass.stop {
            Some(Stop::MaskOf(id)) => index_holding_mask(entries, id).unwrap_or(entries.len()),
            _ => entries.len(),
        };
        let use_proxy = self.proxy_mode();
        let mut start = 0;
        let mut img = None;
        if caching {
            let caches = &self.eng.caches;
            let hold = &self.ctx.hold;
            let hit = (0..cache_search_end).rev().find_map(|i| {
                self.pass.stats.cache_queries += 1;
                caches.get(&entry_keys[i], hold).map(|f| {
                    self.pass.stats.cache_entry_hits += 1;
                    let (t, pt, o) = &*f;
                    (
                        i,
                        FramePixels {
                            img: t.clone(),
                            frame: FrameExtent { pt: *pt },
                            origin: *o,
                        },
                    )
                })
            });
            match hit {
                Some((i, f)) => {
                    img = Some(f);
                    start = i + 1;
                }
                None => {
                    self.pass.stats.cache_queries += 1;
                    img = caches.get(&base_key, hold).map(|f| {
                        let (t, pt, o) = &*f;
                        FramePixels {
                            img: t.clone(),
                            frame: FrameExtent { pt: *pt },
                            origin: *o,
                        }
                    });
                }
            }
            if img.is_some() {
                self.pass.stats.cache_hits += 1;
            }
        }
        let base_region = reqs.base;
        let source_region = reqs.source;
        self.pass.reqs = Some(reqs);
        let img = match img {
            Some(i) => i,
            None => {
                let t = std::time::Instant::now();
                let b = if let Some((img, scale)) = self.pass.switches.base.clone() {
                    self.base_from_whole(&img, scale, base_region)?
                } else if use_proxy {
                    let proxy = self.get_or_build_proxy()?;
                    self.base_from_whole(&proxy, self.pass.proxy_scale, base_region)?
                } else {
                    self.base(base_region, source_region, self.pass.scale)?
                };
                self.pass.stats.base_micros += t.elapsed().as_micros() as u64;
                if caching && !use_proxy {
                    self.cache_put(base_key.clone(), &b);
                }
                b
            }
        };
        if matches!(self.pass.stop, Some(Stop::BeforeStack { .. })) {
            return Ok(Flow::Stopped(img));
        }
        let keys = caching.then_some(entry_keys);
        let input_key = caching.then_some(base_key);
        self.stack_indexed(entries, start, img, keys.as_deref(), input_key.as_ref(), true)
    }

    pub fn run_tile(&mut self, tile: Tile) -> Result<FramePixels> {
        let Tile { region: tile, reqs } = tile;
        self.eng.tiles_run.fetch_add(1, Ordering::Relaxed);
        match (self.flow_with(reqs)?, self.pass.stop) {
            (Flow::Done(f), None) => Ok(f),
            (Flow::Stopped(mask), Some(Stop::MaskOf(id))) => self.finish_mask(mask, id, tile, true),
            (Flow::Stopped(mask), Some(Stop::MaskInItsFrame(id))) => self.finish_mask(mask, id, tile, false),
            (Flow::Stopped(f), Some(_)) => Ok(f),
            (Flow::Done(_), Some(stop)) => unreachable!("a render reaches its stop {stop:?}: render checks the stop is in the stack"),
            (Flow::Stopped(_), None) => unreachable!("a render without a stop runs to the end"),
        }
    }

    fn finish_mask(&mut self, mut mask: FramePixels, id: InstanceId, tile: Region, into_final_frame: bool) -> Result<FramePixels> {
        let (invert, above) = self.geometry_above(id)?;
        if into_final_frame && let Some(last) = above.last() {
            let top = crate::edit::index_of_entry(&self.rec().stack, last.id());
            let region = match (top, &self.pass.reqs) {
                (Some(i), Some(r)) => r.need_out[i],
                _ => mask.region(),
            };
            mask = self.run_geometry(&above, &mask, self.pass.plan.layout.frames_out[&last.id], region)?;
        }
        let out = self.texture(tile.size(),
            wgpu::TextureFormat::R32Float,
            "mask",
        );
        let site = Site {
            region: tile,
            ..self.site_of(&mask, self.pass.scale)
        };
        self.internal(
            MaskFinishParams {
                invert: invert as u32,
            },
            &mask,
            site,
            &[Res::Tex(&out)],
            out.size,
        )?;
        Ok(FramePixels {
            img: out,
            frame: mask.frame,
            origin: tile.origin(),
        })
    }

    fn geometry_above(&self, id: InstanceId) -> Result<(bool, Vec<&'a Instance>)> {
        let found = walk_entries(&self.rec().stack, |n, slot| match n {
            Node::Mask(m) if m.id == id => {
                let after = slot.levels().flat_map(|level| level.siblings_after());
                ControlFlow::Break((m.mask.invert, after.collect::<Vec<_>>()))
            }
            _ => ControlFlow::Continue(()),
        });
        let Some((invert, after)) = found else {
            return Ok((false, Vec::new()));
        };
        let mut out = Vec::new();
        for e in after {
            if let StackEntry::Tool(t) = e
                && self.res.changes_geometry(t)?
            {
                out.push(t);
            }
        }
        Ok((invert, out))
    }

    fn entry_key(&self, k: &Key<FrameKey>, e: &StackEntry) -> Key<FrameKey> {
        k.then((self.res.entry_key(e), self.probe_hash(e)))
    }

    fn cache_put(&self, key: Key<FrameKey>, f: &FramePixels) {
        let bytes = img_bytes(&f.img);
        self.eng
            .caches
            .put(key, (f.img.clone(), f.frame.pt, f.origin), bytes, &self.ctx.hold);
    }

    fn stack(
        &mut self,
        entries: &[StackEntry],
        img: FramePixels,
        input_key: Option<&Key<FrameKey>>,
    ) -> Result<Flow> {
        self.stack_indexed(entries, 0, img, None, input_key, false)
    }

    fn stack_indexed(
        &mut self,
        entries: &[StackEntry],
        start: usize,
        mut img: FramePixels,
        keys: Option<&[Key<FrameKey>]>,
        input_key: Option<&Key<FrameKey>>,
        top: bool,
    ) -> Result<Flow> {
        let n = entries.len();
        let mut i = start;
        let stop = self.pass.stop;
        let live_at = match (top, self.pass.switches.live) {
            (true, Some(id)) => crate::edit::index_holding(entries, id),
            _ => None,
        };
        while i < n {
            if top && self.pass.switches.cancellable && self.ctx.is_stale() {
                return Err(EngineError::Abandoned);
            }
            let first = i;
            let before = img.img.clone();
            let stops_after = |e: &StackEntry| stop == Some(Stop::After(e.id()));
            let stops_before = |e: &StackEntry| stop == Some(Stop::Before(e.id()));
            match &entries[i] {
                StackEntry::Tool(inst) if stop == Some(Stop::Before(inst.id())) => return Ok(Flow::Stopped(img)),
                StackEntry::Tool(inst) if self.res.noop(inst) => i += 1,
                StackEntry::Tool(inst) => {
                    let def = self.res.def(inst)?;
                    let pixel = is_pixel_run(def, inst);
                    let joins = |t: &Instance| -> Result<bool> {
                        let d = self.res.def(t)?;
                        Ok(if pixel { is_pixel_run(d, t) } else { d.is_geometry() })
                    };
                    let has_room = |group: &[&Instance]| !pixel || group.len() < MAX_FUSED;
                    if pixel || def.is_geometry() {
                        let mut group = vec![inst];
                        let mut last_idx = i;
                        i += 1;
                        while i < n && has_room(&group) && !stops_after(&entries[i - 1]) && !stops_before(&entries[i]) {
                            match &entries[i] {
                                StackEntry::Tool(t) if self.res.noop(t) => i += 1,
                                StackEntry::Tool(t) if joins(t)? => {
                                    group.push(t);
                                    last_idx = i;
                                    i += 1;
                                }
                                _ => break,
                            }
                        }
                        if !pixel {
                            let last = group.last().expect("a geometry group starts with its first tool");
                            let out_frame = self.pass.plan.layout.frames_out[&last.id];
                            let out_region = match (&self.pass.reqs, top) {
                                (Some(r), true) => r.need_out[last_idx],
                                _ => img.region(),
                            };
                            img = self.run_geometry(&group, &img, out_frame, out_region)?;
                        } else {
                            let out = self.run_pixel(&group, &img, false, false, self.pass.scale)?;
                            img = FramePixels { img: out, ..img };
                        }
                    } else {
                        match &def.kind {
                            ToolKind::Filter(_) => {
                                img = self.run_filter_tool(inst, &img)?;
                                i += 1;
                            }
                            _ => unreachable!("validation keeps `{}` out of the stack", def.id),
                        }
                    }
                }
                StackEntry::Masked(ms) if !ms.enabled && !reaches_into(stop, &entries[i]) => i += 1,
                StackEntry::Masked(ms) => {
                    let key = match keys {
                        Some(k) if i > 0 => Some(k[i - 1].clone()),
                        _ => input_key.map(|k| {
                            let before = &entries[..i];
                            before.iter().fold(k.clone(), |k, e| self.entry_key(&k, e))
                        }),
                    };
                    match self.run_mask_stack(ms, &img, key.as_ref())? {
                        Flow::Done(f) => img = f,
                        stopped => return Ok(stopped),
                    }
                    i += 1;
                }
            }
            if stop.is_some_and(|s| entries[first..i].iter().any(|e| s.is_after(e.id()))) {
                return Ok(Flow::Stopped(img));
            }
            let changed = !img.img.same_texture(&before);
            if let Some(keys) = keys
                && i > first
                && changed
                && live_at.is_none_or(|at| i - 1 < at)
            {
                self.cache_put(keys[i - 1].clone(), &img);
            }
        }
        Ok(Flow::Done(img))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_bound_sampling_rejects_a_single_nan_sample() {
        let ctx = Ctx::new(1.0, Size::new(100, 100), Rect::from_size(1.0, 1.0));
        let r = Region::new(0, 0, 100, 100);
        let fout = FrameExtent { pt: [1.0, 1.0] };
        let nan_at_one_sample: MapFn = Arc::new(|_, _, p| {
            if (p.x - 0.125).abs() < 1e-4 && p.y.abs() < 1e-6 {
                Pt::new(f32::NAN, 0.0)
            } else {
                p
            }
        });
        assert_eq!(
            mapped_bounds(
                &nan_at_one_sample,
                &Params::default(),
                &ctx,
                r,
                fout,
                100.0,
                1e6
            ),
            None,
            "one NaN sample makes the whole input be read"
        );
        let identity: MapFn = Arc::new(|_, _, p| p);
        let b = mapped_bounds(&identity, &Params::default(), &ctx, r, fout, 100.0, 1e6)
            .expect("finite bounds");
        let want = [0.0, 0.0, 100.0, 100.0];
        assert!(
            b.iter().zip(want).all(|(v, w)| (v - w).abs() < 1e-3),
            "a finite map still returns its bounds, far edges just inside as the shader clamps: {b:?}"
        );
    }

    #[test]
    fn proxy_scale_is_the_largest_within_both_limits() {
        let size = Size::new(8192, 6144);
        const CAP: u64 = 128 << 20;
        assert_eq!(largest_proxy_scale(size, 0.5, 16384, CAP), 0.5);
        for max_side in [4096, 16384] {
            let s = largest_proxy_scale(size, 0.9, max_side, CAP);
            assert!(s < 0.9 && proxy_fits(size, s, max_side, CAP));
            assert!(!proxy_fits(size, s + 1.0 / 8192.0, max_side, CAP), "{s}");
        }
        assert_eq!(largest_proxy_scale(size, 0.9, 4096, CAP), 0.5);
        const ANDROID_CACHE_BUDGET: u64 = 64 << 20;
        let s = largest_proxy_scale(size, 0.5, 16384, ANDROID_CACHE_BUDGET);
        assert!(
            s < 0.5 && proxy_fits(size, s, 16384, ANDROID_CACHE_BUDGET),
            "a smaller cap lowers it: {s}"
        );
    }

    #[test]
    fn proxy_steps_are_powers_of_sqrt2() {
        assert_eq!(proxy_step(0.25), 0.25);
        assert_eq!(proxy_step(0.2), 0.25);
        assert_eq!(proxy_step(0.26), 0.5f32.powf(1.5));
        assert_eq!(proxy_step(0.4), 0.5);
        assert_eq!(proxy_step(0.8), 1.0);
        assert_eq!(proxy_step(1.5), 1.0);
        for s in [0.01f32, 0.1, 0.3, 0.6, 0.99] {
            let q = proxy_step(s);
            assert!(
                q >= s && q <= s * std::f32::consts::SQRT_2 * 1.0001,
                "{s} -> {q}"
            );
        }
    }

    #[test]
    fn proxy_reuse_samples_down_and_upsamples_only_interactive_frames() {
        assert!(proxy_reusable(0.5, 0.3, 0.3), "final frame (scale == develop): any proxy at least as fine");
        assert!(!proxy_reusable(0.25, 0.3, 0.3));
        assert!(proxy_reusable(0.25, 0.4, 0.8), "interactive frame: a proxy down to half the frame's own density");
        assert!(!proxy_reusable(0.19, 0.4, 0.8));
    }

    #[test]
    fn a_proxy_more_than_a_step_denser_is_replaced() {
        assert!(!proxy_too_dense(0.25, 0.2), "one step (√2) above the 0.25 step is kept; two steps are not");
        assert!(!proxy_too_dense(0.5f32.powf(1.5), 0.2));
        assert!(proxy_too_dense(0.5, 0.2));
        assert!(proxy_too_dense(1.0, 0.3));
    }
}
