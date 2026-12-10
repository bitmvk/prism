//! GPU execution of an edit record, tile by tile.
//!
//! Every image is a *tile*: a texture covering a pixel `Region` of its frame (at render
//! scale). For each output tile, `requirements` walks the stack backwards on the CPU to
//! find the region every step must produce: pixel tools need the same region, filters
//! grow it by their halo, geometry maps it through its inverse, ministacks take the
//! union of their mask's and entries' needs. Execution then runs forwards: pixel,
//! filter and mask steps keep their input's region; geometry produces exactly the
//! required region. Regions are aligned to `ALIGN` px, so scaled intermediates line up
//! with a global grid and tiled renders equal untiled ones.

use crate::util::LockExt;
use crate::color::{Cct, Chromaticity, bradford, rgb_matrix};
use crate::edit::{Combine, EditRecord, Instance, InstanceId, Mask, MaskStack, StackEntry};
use crate::engine::{
    Engine, RANGE_ANALYSIS_LONG_EDGE, RANGE_GUIDE_EPS, RANGE_GUIDE_RADIUS, RenderStats, Result,
};
use crate::geom::{Pt, PxRect, Rect, Size};
use crate::gpu::{GpuContext, Img, Res, bind_group, storage, uniform};
use crate::io::{SourceImage, SourcePixels};
use crate::params::{BlobRef, Params};
use crate::raw::Original;
use crate::tool::{Ctx, GeometryMap, MapFn, ProbeValue, TexFormat, TexRef, ToolDef, ToolKind};
use crate::util::{hash_of, mix};
use crate::wgsl::assemble::{Unit, dab_unit, geometry_unit, pass_unit, pixel_unit};
use crate::wgsl::{DAB_LEN, Resources, param_offset};
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

/// Tile origins and sizes are multiples of this (render px).
pub(crate) const ALIGN: i32 = 8;
/// Extra px around geometry inverse-mapped regions (bicubic reach + rounding).
const GEOMETRY_MARGIN: i32 = 3;

// ── frames & regions ────────────────────────────────────────────────

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
    /// Size in Pt units.
    pub pt: [f32; 2],
}

impl Frame {
    pub fn px(&self, long_edge: f32, scale: f32) -> Size {
        let f = |v: f32| ((v * long_edge * scale).round() as u32).max(1);
        Size::new(f(self.pt[0]), f(self.pt[1]))
    }
    pub fn rect(&self) -> Rect {
        Rect::from_size(self.pt[0], self.pt[1])
    }
}

/// Whether `def` runs on the captured (unwarped) photo: raw block tools (mosaic input) and
/// demosaic run before the develop's lens warp, so their contexts carry no
/// [`Ctx::lens_warp`] even though their frame is the source frame.
pub(crate) fn sees_captured_frame(def: &crate::tool::ToolDef) -> bool {
    def.input == crate::tool::InputKind::Mosaic || matches!(def.kind, ToolKind::Demosaic(_))
}

pub(crate) fn source_frame(size: Size) -> Frame {
    let l = size.long_edge() as f32;
    Frame {
        pt: [size.w as f32 / l, size.h as f32 / l],
    }
}

/// Pixel rectangle in a frame, at render scale. May extend past the frame (padding).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize)]
pub(crate) struct Region {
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
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Self {
        Self { x, y, w, h }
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
    /// Aligned and clamped to `bound`; never empty.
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

/// The aligned (padded) region covering a whole frame of `px` size.
pub(crate) fn padded(px: Size) -> Region {
    Region::new(
        0,
        0,
        ceil_to(px.w as i32, ALIGN),
        ceil_to(px.h as i32, ALIGN),
    )
}

// ── plan ────────────────────────────────────────────────────────────

/// CPU-side preparation shared by all tiles of one render.
pub(crate) struct Plan {
    pub uniforms: HashMap<InstanceId, Vec<u8>>,
    /// Input frame of every instance (and every MaskStack id).
    pub frames: HashMap<InstanceId, Frame>,
    /// Output frame of every stack instance (differs only for frame-changing geometry).
    pub frames_out: HashMap<InstanceId, Frame>,
    /// Tile-consistent whole-frame probe values (delivered as `core_probe()` and
    /// `core_probe_data()`).
    pub probes: HashMap<InstanceId, PlannedProbe>,
    pub final_frame: Frame,
    pub res: Resources,
    /// Snapshot of `Engine::tool_data` taken once for this plan/render.
    pub tool_data: crate::tool::ToolData,
    /// The lens warp the develop applies ([`Engine::lens_warp`]).
    pub warp: Option<Arc<crate::io::LensWarp>>,
}

/// One instance's frame probe result for a render: the value, its content hash (part of
/// result cache keys) and its data texture, uploaded on first use.
pub(crate) struct PlannedProbe {
    pub value: Arc<ProbeValue>,
    pub hash: u64,
    tex: OnceLock<Img>,
}

/// Width of the `r32float` texture holding probe data (`core_probe_data` in the prelude).
pub(crate) const PROBE_DATA_WIDTH: usize = 4096;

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
            let w = data.len().min(PROBE_DATA_WIDTH);
            let h = data.len().div_ceil(PROBE_DATA_WIDTH);
            let mut texels = vec![[0.0f32; 4]; w * h];
            for (t, v) in texels.iter_mut().zip(data) {
                t[0] = *v;
            }
            Img::upload(
                gpu,
                Size::new(w as u32, h as u32),
                wgpu::TextureFormat::R32Float,
                &texels,
                "probe data",
            )
        }))
    }
}

pub(crate) struct CoreRes {
    pub atlas: Img,
    pub lut: wgpu::TextureView,
    pub data: wgpu::Buffer,
    /// Bound as probe data when the dispatch has none.
    pub no_probe_data: Img,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stop {
    Before(InstanceId),
    After(InstanceId),
    MaskOf(InstanceId),
}

/// A tile flowing through the stack.
#[derive(Clone)]
pub(crate) struct Frm {
    pub img: Img,
    pub frame: Frame,
    pub origin: [i32; 2],
}

impl Frm {
    pub fn region(&self) -> Region {
        Region::new(
            self.origin[0],
            self.origin[1],
            self.img.size.w as i32,
            self.img.size.h as i32,
        )
    }
}

/// A rasterized mask layer source, kept between renders (`Engine::mask_layers`).
#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    /// The dabs in it, for a source rasterized dab by dab; empty otherwise.
    dabs: Arc<[[f32; DAB_LEN]]>,
}

/// The stack-below image of a mask stack at the fixed range-analysis resolution, and the
/// key it is cached under (the key plus a layer's hash is the layer mask's key).
#[derive(Clone)]
pub(crate) struct RangeInput {
    pub img: Img,
    /// Input frame of the mask stack at `scale` (Pt units).
    pub frame: Frame,
    /// Analysis scale in canonical-source px, not the render's scale.
    pub scale: f32,
    pub key: u64,
}

/// Entries strictly before mask stack `id`, in execution order, as a stack of their own:
/// top-level entries before its container, then the container's entries before it. The
/// containers' own masks do not run before `id`, so they are not part of its input.
fn prefix_before(entries: &[StackEntry], id: InstanceId) -> Option<Vec<StackEntry>> {
    for (i, e) in entries.iter().enumerate() {
        if let StackEntry::Masked(ms) = e {
            if ms.id == id {
                return Some(entries[..i].to_vec());
            }
            if let Some(mut inner) = prefix_before(&ms.entries, id) {
                let mut out = entries[..i].to_vec();
                out.append(&mut inner);
                return Some(out);
            }
        }
    }
    None
}

/// `entries` up to and including the entry that holds mask stack `id`, and inside it
/// (recursively) up to `id` itself: nothing that runs after the mask stack, so the record's
/// final frame is the stack's input frame.
pub(crate) fn through_mask(entries: &[StackEntry], id: InstanceId) -> Vec<StackEntry> {
    let Some(i) = mask_index(entries, id) else {
        return entries.to_vec();
    };
    let mut out = entries[..=i].to_vec();
    if let Some(StackEntry::Masked(ms)) = out.last_mut()
        && ms.id != id
    {
        ms.entries = through_mask(&ms.entries, id);
    }
    out
}

pub(crate) enum Flow {
    Done(Frm),
    Stopped(Frm),
}

/// Whether `ms` is mask stack `id` or holds it at any depth.
pub(crate) fn holds_mask(ms: &MaskStack, id: InstanceId) -> bool {
    ms.id == id || mask_index(&ms.entries, id).is_some()
}

/// Index of the entry that is, or holds, mask stack `id`.
pub(crate) fn mask_index(entries: &[StackEntry], id: InstanceId) -> Option<usize> {
    entries
        .iter()
        .position(|e| matches!(e, StackEntry::Masked(m) if holds_mask(m, id)))
}

/// Whether `stop` asks for the mask of `ms` or of a stack nested in it: `ms` then runs up to
/// that mask even if it is disabled or a no-op.
pub(crate) fn asks_mask_in(stop: Option<Stop>, ms: &MaskStack) -> bool {
    matches!(stop, Some(Stop::MaskOf(id)) if holds_mask(ms, id))
}

/// Dabs rasterized by one dispatch: few enough that their bounds stay tight.
const DAB_CHUNK: usize = 64;

/// Chunk textures `run_dabs` may queue before it waits for the GPU.
const DAB_QUEUE_BYTES: u64 = 64 << 20;

/// The next run of dabs to rasterize together: at most `DAB_CHUNK`, ended where the brush
/// was lifted (a jump of more than the radius), so the run covers a small rectangle.
fn dab_chunk(dabs: &[[f32; DAB_LEN]]) -> usize {
    dabs.windows(2)
        .take(DAB_CHUNK - 1)
        .take_while(|w| {
            let at = |d: &[f32; DAB_LEN]| Pt::new(d[0], d[1]);
            // The floor keeps near-zero radii from making every dab its own run.
            at(&w[0]).dist(at(&w[1])) <= w[0][2].max(1e-4)
        })
        .count()
        + 1
}

/// Bounds of the px (`k` per Pt) `dabs` can change.
fn dab_bounds(dabs: &[[f32; DAB_LEN]], k: f32) -> Region {
    // Far off-frame dabs saturate instead of overflowing.
    let px = |v: f32| (v * k).clamp(-1e7, 1e7);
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

/// Where a dispatch runs: frame, scale, the full-scale tile it belongs to, and optional
/// tile-consistent whole-frame probe value (`core_probe()`), by the instance it belongs to.
#[derive(Clone, Copy)]
struct Site {
    frame: Frame,
    scale: f32,
    region: Region,
    probe: Option<InstanceId>,
}

/// Regions for one tile, from the backward pass.
pub(crate) struct Reqs {
    /// Region each top-level entry must produce.
    need_out: Vec<Region>,
    /// Region of the base image (stack input), at render scale.
    base: Region,
    /// Region of the full-resolution source needed (raw block runs here).
    source: Region,
    /// Largest width/height of any tile texture in this render.
    pub max_dim: i32,
}

/// GPU memory of an image, for cache budgets.
pub(crate) fn img_bytes(img: &Img) -> u64 {
    let bpp = match img.format() {
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    img.size.w as u64 * img.size.h as u64 * bpp
}

/// Bounds (in render px) of the input region an analytic map reads for output `r`, or `None`
/// when any boundary sample is non-finite or farther than `limit`. Every sample is checked
/// here: `f32::min`/`max` ignore a NaN, so checking only the accumulated bounds would drop a
/// bad point whenever another sample stayed finite.
fn mapped_bounds(
    inv: &MapFn,
    params: &Params,
    ctx: &Ctx,
    r: Region,
    fout: Frame,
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
            // Same edge clamp as the geometry shader.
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

/// Bounds of the captured positions (every plane) of the corrected rectangle `r`
/// (`[x0, y0, x1, y1]`, clamped to the frame first: padding repeats the frame's edge) under
/// lens warp `w`, in the same px as `size`, the frame size.
///
/// The warp is radial and one-to-one, so the rectangle's border bounds its image. Along an
/// edge, a captured coordinate is the edge's offset from the centre times the plane's ratio
/// (piecewise linear in the radius), or the other coordinate times it: its extremes lie at
/// the edge's ends, its nearest point to the centre, at the table's radii, or (for the
/// product) between samples. Every edge is sampled at all of those plus 64 even steps, and
/// the result widened by the largest move between neighbouring samples (what the curve can
/// do between them) plus one px.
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
        // Parameters along the edge: even steps, the nearest point to the centre, and where
        // the edge crosses each table radius.
        let mut ts: Vec<f32> = (0..=N).map(|i| i as f32 / N as f32).collect();
        if len2 > 0.0 {
            let t0 = ((c[0] - a[0]) * d[0] + (c[1] - a[1]) * d[1]) / len2;
            ts.push(t0.clamp(0.0, 1.0));
            let foot = [a[0] + t0 * d[0] - c[0], a[1] + t0 * d[1] - c[1]];
            let h2 = foot[0] * foot[0] + foot[1] * foot[1];
            for k in &knots {
                let along = k * k - h2;
                if along >= 0.0 {
                    let dt = along.sqrt() / len2.sqrt();
                    ts.extend(
                        [t0 - dt, t0 + dt]
                            .into_iter()
                            .filter(|t| (0.0..=1.0).contains(t)),
                    );
                }
            }
        }
        ts.sort_by(f32::total_cmp);
        for plane in 0..3 {
            let mut prev: Option<[f32; 2]> = None;
            for &t in &ts {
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

pub(crate) struct Exec<'a> {
    pub eng: &'a Engine,
    pub rec: &'a EditRecord,
    pub src: Arc<SourceImage>,
    /// Render px per source px of the output (the stack runs at this scale).
    pub scale: f32,
    /// Render px per source px of the preview proxy the stack samples its base from: the
    /// cached proxy's density when that serves the render (`proxy_reusable`), else the
    /// density step one is built at (`proxy_step`), lowered to fit (`largest_proxy_scale`).
    /// Usually at least `scale` (sampled down); an interactive frame may sample up a proxy
    /// down to `PROXY_UPSAMPLE_MIN` of `scale`. Ignored unless `use_proxy`.
    pub proxy_scale: f32,
    /// Whether the develop may go through the cached preview proxy: a plain (or mask)
    /// `scale < 1` render with a proxy at `proxy_scale` that serves it, cached or one that
    /// fits. Decided once, so tiling and execution agree even if the cached proxy changes
    /// meanwhile.
    use_proxy: bool,
    /// True when `src` is a Stage-2 quick-develop binned source variant (`Original::QuickProxy`),
    /// kept in a separate proxy slot from the full-quality source.
    is_binned: bool,
    pub plan: Plan,
    pub core: CoreRes,
    pub stop: Option<Stop>,
    pub stats: RenderStats,
    pub long_edge: f32,
    /// Off for one-off renders (exports) so they don't evict the interactive cache.
    pub caching: bool,
    /// Asked between top-level stack entries: true abandons the render
    /// ([`crate::engine::EngineError::Abandoned`]).
    pub stale: Option<&'a (dyn Fn() -> bool + Sync)>,
    /// The instance a live gesture is editing: results from its top-level entry up are not
    /// cached (each step of the gesture changes them), so they don't evict its cached input,
    /// which every step reuses.
    pub live: Option<InstanceId>,
    reqs: Option<Reqs>,
    /// Analysis inputs of mask stacks, memoized across this render's tiles.
    range_inputs: HashMap<InstanceId, RangeInput>,
    /// Analysis masks of range layers, memoized across this render's tiles.
    range_masks: HashMap<InstanceId, Img>,
    /// Two `rgba32float` scratch textures for the guided filter, reused across layers and
    /// tiles instead of allocating a pair per guided run.
    range_scratch: HashMap<(u32, u32), (Img, Img)>,
    /// A whole-frame developed base to start the stack from instead of developing the
    /// source again (range analysis prefix).
    base_override: Option<(Img, f32)>,
    /// The stored source range analysis always develops from (see `canonical`).
    canonical: OnceLock<Arc<SourceImage>>,
}

/// Whether a full-frame proxy of a `size` source at `scale` stays within `max_side` (the
/// device's texture limit) and, in bytes (`Rgba16Float`), `cap` (the engine's cache budget,
/// [`Engine::cache_budget`]).
fn proxy_fits(size: Size, scale: f32, max_side: u32, cap: u64) -> bool {
    let full = padded(source_frame(size).px(size.long_edge() as f32, scale));
    full.w.max(full.h) as u32 <= max_side && full.w as u64 * full.h as u64 * 8 <= cap
}

/// The scale to build a proxy of a `size` source at when `want` is asked for: `want` if it
/// fits (`proxy_fits`), else the largest smaller scale, in whole px of the long edge, that
/// does.
fn largest_proxy_scale(size: Size, want: f32, max_side: u32, cap: u64) -> f32 {
    if proxy_fits(size, want, max_side, cap) {
        return want;
    }
    let long = size.long_edge() as f32;
    // Start just above what the byte cap allows an unpadded frame, then step down.
    let area = size.w as f32 * size.h as f32;
    let by_bytes = ((cap / 8) as f32 / area).sqrt() * long;
    let top = (want * long).min(by_bytes + 1.0).min(max_side as f32) as u32;
    (1..=top)
        .rev()
        .map(|px| px as f32 / long)
        .find(|&s| proxy_fits(size, s, max_side, cap))
        // Nothing fits: a scale below every render's keeps the proxy unused.
        .unwrap_or(0.0)
}

/// How far below an interactive frame's own density a cached proxy may be and still serve
/// it (upsampled): half. The first frame after a crop or zoom-out can then show at once
/// from the existing proxy while the final frame builds a finer one.
const PROXY_UPSAMPLE_MIN: f32 = 0.5;

/// The develop density a proxy asked for at `scale` is built at: the next power of √2 at
/// or above it (at most 1), so crops and rotations that change the preview density a
/// little keep using one proxy.
pub(crate) fn proxy_step(scale: f32) -> f32 {
    if !(scale > 0.0 && scale.is_finite()) {
        return scale;
    }
    // The epsilon keeps an exact step (0.25) from rounding up to the next one.
    let k = (2.0 * scale.log2() - 1e-4).ceil();
    2f32.powf(k * 0.5).min(1.0)
}

/// Whether a cached proxy at density `cached` serves a render at `scale` that asks for a
/// develop density of `develop` (`develop >= scale`). A proxy at least as fine as asked is
/// always used, sampled down. A frame coarser than its develop density (an interactive or
/// progressive pass) may also sample up a proxy down to [`PROXY_UPSAMPLE_MIN`] of its own
/// density; a final frame never is upsampled.
fn proxy_reusable(cached: f32, scale: f32, develop: f32) -> bool {
    cached >= develop || (scale < develop && cached >= scale * PROXY_UPSAMPLE_MIN)
}

/// Whether a reusable cached proxy at density `cached` is more than one step denser than
/// the step a render asking for `develop` would build (`proxy_step`). It is then replaced
/// by that step, sampled down from it on the GPU (no develop), so one zoom-in or tight crop
/// does not keep the largest proxy for the rest of the session.
fn proxy_too_dense(cached: f32, develop: f32) -> bool {
    cached > proxy_step(develop) * std::f32::consts::SQRT_2 * 1.001
}

/// Hash of what a developed proxy shows, apart from its scale. `data_gen` is the engine's
/// tool data generation ([`Engine::set_tool_data`]): raw tools may read that data.
pub(crate) fn proxy_content_key(src: &SourceImage, rec: &EditRecord, data_gen: u64) -> u64 {
    // Instance ids are left out: a raw block rebuilt with the same tools and values (the
    // press-and-hold original, a demosaic picked again) develops the same pixels.
    let content = |i: &Instance| {
        hash_of(&(
            &i.tool,
            i.tool_version,
            i.enabled,
            &i.params,
            i.opacity,
            i.blend,
        ))
    };
    let raw = rec.raw.as_ref().map_or(0, |r| {
        r.tools
            .iter()
            .fold(content(&r.demosaic), |h, t| mix(h, content(t)))
    });
    mix(
        mix(src.content_hash, hash_of(&(src.size, src.proxy_bin_factor(), data_gen))),
        mix(hash_of(&rec.working), raw),
    )
}

/// Whether `inst` executes as a fusable per-pixel op right now: either a `Pixel` tool or a
/// `Filter` tool taking its `pixel_wgsl` fast path.
fn is_pixel_run(def: &ToolDef, inst: &Instance) -> bool {
    matches!(def.kind, ToolKind::Pixel { .. }) || def.uses_pixel_fast_path(&inst.params)
}

fn unit_key(prefix: &str, defs: &[(Arc<ToolDef>, &Instance)]) -> String {
    let ids: Vec<String> = defs
        .iter()
        .map(|(d, _)| format!("{}@{}", d.id, d.version))
        .collect();
    format!("{prefix}:{}", ids.join(","))
}

impl<'a> Exec<'a> {
    #[allow(clippy::too_many_arguments)] // private plumbing: source, scales, plan, stop
    pub fn new(
        eng: &'a Engine,
        rec: &'a EditRecord,
        src: Arc<SourceImage>,
        scale: f32,
        mut proxy_scale: f32,
        plan: Plan,
        core: CoreRes,
        stop: Option<Stop>,
    ) -> Self {
        let is_binned = matches!(src.original, Some(Original::QuickProxy { .. }));
        let mut use_proxy = false;
        let previews = matches!(stop, None | Some(Stop::MaskOf(_)));
        if proxy_scale < 1.0 && previews && eng.proxy_enabled() {
            let max_side = eng.gpu().device.limits().max_texture_dimension_2d;
            let cap = eng.cache_budget();
            // Reuse the cached proxy of the same developed content when it serves this
            // render (`proxy_reusable`), whatever density it was built at: a crop or rotate
            // changes the preview's density without changing what the proxy holds.
            let content = proxy_content_key(&src, rec, plan.tool_data.generation());
            let cached = eng
                .proxy
                .lock()
                .unwrap()
                .get(&(src.id.0.clone(), is_binned))
                .filter(|e| e.content_key == content)
                .map(|e| e.scale)
                .filter(|&c| proxy_reusable(c, scale, proxy_scale));
            // Build on a fixed density step, so nearby densities share one proxy. A cached
            // proxy more than a step denser is replaced by that step (`get_or_build_proxy`
            // samples it down).
            let built = largest_proxy_scale(src.size, proxy_step(proxy_scale), max_side, cap);
            match cached {
                Some(c) if !(proxy_too_dense(c, proxy_scale) && built >= scale) => {
                    proxy_scale = c;
                    use_proxy = true;
                }
                _ if built >= scale => {
                    proxy_scale = built;
                    use_proxy = true;
                }
                _ => {}
            }
        }
        let long_edge = src.size.long_edge() as f32;
        Self {
            eng,
            rec,
            src,
            scale,
            proxy_scale,
            use_proxy,
            is_binned,
            plan,
            core,
            stop,
            stats: RenderStats::default(),
            long_edge,
            caching: true,
            stale: None,
            live: None,
            reqs: None,
            range_inputs: HashMap::new(),
            range_masks: HashMap::new(),
            range_scratch: HashMap::new(),
            base_override: None,
            canonical: OnceLock::new(),
        }
    }

    /// Starts the stack from an already-developed whole-frame image at `scale` instead of
    /// developing the source (range analysis prefix).
    pub(crate) fn set_base(&mut self, img: Img, scale: f32) {
        self.base_override = Some((img, scale));
    }

    /// Develops directly at `scale`, never through an interactive preview proxy.
    pub(crate) fn set_direct(&mut self) {
        self.use_proxy = false;
    }

    fn gpu(&self) -> &GpuContext {
        self.eng.gpu()
    }

    fn padded_px(&self, f: Frame, scale: f32) -> Region {
        padded(f.px(self.long_edge, scale))
    }

    fn ctx(&self, frame: Frame, scale: f32) -> Ctx {
        Ctx {
            // Source-pixel quantities are in full-res pixels; scale to the proxy.
            scale: scale / self.src.proxy_bin_factor() as f32,
            source_size: self.src.size,
            frame: frame.rect(),
            lens: self.src.lens.clone(),
            shading: self.src.shading.clone(),
            lens_warp: self
                .plan
                .warp
                .clone()
                .filter(|_| frame == source_frame(self.src.size)),
            as_shot: self.src.as_shot,
            data: self.plan.tool_data.clone(),
        }
    }

    // ── backward pass ───────────────────────────────────────────────

    fn halo(&self, inst: &Instance, frame: Frame, scale: f32, r: Region) -> Result<Region> {
        let def = self.eng.def(inst)?;
        if inst.is_identity(&def) {
            return Ok(r);
        }
        let mut ctx = self.ctx(frame, scale);
        if sees_captured_frame(&def) {
            ctx.lens_warp = None;
        }
        if let Some(roi) = &def.callbacks.input_roi {
            let p = roi(
                &inst.params,
                &ctx,
                PxRect {
                    x: r.x,
                    y: r.y,
                    w: r.w.max(0) as u32,
                    h: r.h.max(0) as u32,
                },
            );
            return Ok(r.union(Region::new(p.x, p.y, p.w as i32, p.h as i32)));
        }
        Ok(match &def.callbacks.halo {
            Some(h) => r.expand(h(&inst.params, &ctx) as i32),
            None => r,
        })
    }

    /// Region of the input frame a geometry instance reads for output region `r`.
    fn geometry_back(&self, inst: &Instance, r: Region) -> Result<Region> {
        let def = self.eng.def(inst)?;
        if inst.is_identity(&def) {
            return Ok(r);
        }
        let fin = self.plan.frames[&inst.id];
        let fout = self.plan.frames_out[&inst.id];
        let bound = self.padded_px(fin, self.scale);
        let (Some(inv), ToolKind::Geometry(g)) = (&def.callbacks.inverse, &def.kind) else {
            return Ok(bound);
        };
        if matches!(g.map, GeometryMap::Displacement { .. }) {
            return Ok(bound);
        }
        let ctx = self.ctx(fin, self.scale);
        let k = self.scale * self.long_edge;
        // Extreme maps (a homography near its horizon, a "behind the camera" sentinel)
        // give non-finite or huge positions: read the whole input then.
        let limit = 64.0 * (bound.w.max(bound.h) as f32).max(1.0);
        let Some([x0, y0, x1, y1]) = mapped_bounds(inv, &inst.params, &ctx, r, fout, k, limit)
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

    /// The stored source (the over-cap proxy for a proxied raw, never a QuickProxy binned
    /// variant). Range analysis always develops from it, so previews and exports — and
    /// binned vs full develops of the same photo — analyze the same pixels.
    fn canonical(&self) -> Arc<SourceImage> {
        self.canonical
            .get_or_init(|| {
                self.eng
                    .source(self.rec)
                    .unwrap_or_else(|_| self.src.clone())
            })
            .clone()
    }

    /// Analysis scale in canonical-source px (`min(2048 / long edge, 1)`).
    fn analysis_scale_for(&self, canon: &SourceImage) -> f32 {
        (RANGE_ANALYSIS_LONG_EDGE / canon.size.long_edge().max(1) as f32).min(1.0)
    }

    /// Render px per canonical-source px, whatever source variant this render uses (full
    /// decode, over-cap proxy, or a binned QuickProxy).
    fn render_per_canonical(&self, canon: &SourceImage) -> f32 {
        self.scale * self.src.size.long_edge() as f32 / canon.size.long_edge().max(1) as f32
    }

    /// Whether a range layer is lifted from the analysis mask by the guided filter at this
    /// render scale (as opposed to sampled directly). Both scales are canonical-source
    /// relative, so a binned preview and a full export at the same requested scale decide
    /// the same way.
    fn range_guided(&self) -> bool {
        let canon = self.canonical();
        self.render_per_canonical(&canon) > self.analysis_scale_for(&canon)
    }

    /// Analysis texels per render px (>= 1 when the direct sample path is used).
    fn range_ratio(&self) -> f32 {
        let canon = self.canonical();
        self.analysis_scale_for(&canon) / self.render_per_canonical(&canon).max(1e-6)
    }

    /// Guided-filter radius in render px: 6 source px, widened when needed so it covers two
    /// analysis texels (`ceil(2 / ratio)`), where `ratio` is analysis px per render px.
    fn range_radius(&self, ratio: f32) -> i32 {
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let source = (RANGE_GUIDE_RADIUS * render).round().max(1.0) as i32;
        let analysis = (2.0 / ratio.max(1e-6)).ceil() as i32;
        source.max(analysis.max(1))
    }

    fn mask_back(&self, mask: &Mask, frame: Frame, r: Region) -> Result<Region> {
        let mut need = r;
        let guided = self.range_guided();
        let radius = self.range_radius(self.range_ratio());
        for l in mask.layers.iter().filter(|l| l.source.enabled) {
            let def = self.eng.def(&l.source)?;
            if guided && def.is_range_mask() {
                // q(x) is a radius-r box mean of (a, b), each itself a radius-r box mean
                // of the moments: two chained radius-r boxes reach 2r.
                need = need.union(r.expand(2 * radius));
            } else {
                need = need.union(self.halo(&l.source, frame, self.scale, r)?);
            }
        }
        let mut m = need;
        for md in mask.modifiers.iter().filter(|m| m.enabled) {
            m = self.halo(md, frame, self.scale, m)?;
        }
        Ok(need.union(m))
    }

    /// Whether steps run as in a plain render: a mask stop only ends the run early. The
    /// stops at an instance need every step before it to run on its own.
    fn plain_steps(&self) -> bool {
        matches!(self.stop, None | Some(Stop::MaskOf(_)))
    }

    /// Whether an entry has no effect: a disabled/identity tool, or a ministack whose
    /// entries are all no-ops (its mix of `inner == input` is exactly the input).
    fn entry_noop(&self, e: &StackEntry) -> Result<bool> {
        match e {
            StackEntry::Tool(i) if !i.enabled => Ok(true),
            StackEntry::Tool(i) => {
                let def = self.eng.def(i)?;
                Ok(i.is_identity(&def))
            }
            StackEntry::Masked(m) => Ok(!m.enabled || self.entries_noop(&m.entries)?),
        }
    }

    fn entries_noop(&self, entries: &[StackEntry]) -> Result<bool> {
        for e in entries {
            if !self.entry_noop(e)? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Input region of one entry for output region `r` (`full`: whole frames).
    ///
    /// `whole` marks a request whose output is the entire final frame. A top-level geometry
    /// tool then asks for its whole input frame instead of the inverse-mapped crop region:
    /// the upstream stack's region stays put while the geometry sliders move, so its cached
    /// prefixes survive a drag and only the resample reruns. Geometry samples the same
    /// absolute positions either way, so the extra border pixels do not change the output.
    fn back_entry(
        &self,
        e: &StackEntry,
        r: Region,
        full: bool,
        whole: bool,
        max: &mut i32,
    ) -> Result<Region> {
        let (id, enabled) = match e {
            StackEntry::Tool(i) => (i.id, i.enabled),
            StackEntry::Masked(m) => (m.id, m.enabled),
        };
        let frame = self.plan.frames[&id];
        let bound = self.padded_px(frame, self.scale);
        let asked = matches!(e, StackEntry::Masked(m) if asks_mask_in(self.stop, m));
        let enabled = enabled || asked;
        // Tools are skipped wherever they run; a no-op ministack is only skipped when no
        // stop point can ask for its mask (see `run_mask_stack`).
        let skip = !full
            && enabled
            && match e {
                StackEntry::Tool(i) => {
                    let def = self.eng.def(i)?;
                    i.is_identity(&def)
                }
                StackEntry::Masked(m) => {
                    self.plain_steps() && !asked && self.entries_noop(&m.entries)?
                }
            };
        let need = if full || !enabled || skip {
            if full { bound } else { r }
        } else {
            match e {
                StackEntry::Tool(inst) => {
                    let def = self.eng.def(inst)?;
                    // A whole input frame is only useful (and safe to request as one
                    // develop region) when it fits within the tile bound.
                    let whole = whole && bound.w.max(bound.h) <= self.eng.max_tile() as i32;
                    match &def.kind {
                        ToolKind::Geometry(_) if whole => bound,
                        ToolKind::Geometry(_) => self.geometry_back(inst, r)?,
                        ToolKind::Filter(_) if !def.uses_pixel_fast_path(&inst.params) => {
                            self.halo(inst, frame, self.scale, r)?
                        }
                        _ => r,
                    }
                }
                StackEntry::Masked(ms) => {
                    let inner = self.back_entries(&ms.entries, r, full, max)?;
                    r.union(inner).union(self.mask_back(&ms.mask, frame, r)?)
                }
            }
        };
        let out = need.fit(bound);
        *max = (*max).max(out.w).max(out.h);
        Ok(out)
    }

    fn back_entries(
        &self,
        entries: &[StackEntry],
        mut r: Region,
        full: bool,
        max: &mut i32,
    ) -> Result<Region> {
        for e in entries.iter().rev() {
            r = self.back_entry(e, r, full, false, max)?;
        }
        Ok(r)
    }

    /// Regions needed to produce `out` (aligned, in the final frame) — or whole frames.
    pub fn requirements(&self, out: Region, full: bool) -> Result<Reqs> {
        let final_bound = self.padded_px(self.plan.final_frame, self.scale);
        let mut r = if full {
            final_bound
        } else {
            out.fit(final_bound)
        };
        // The whole final frame is being rendered through a cached preview proxy: let
        // top-level geometry read the whole input frame so the stack below it is
        // crop-independent during a drag. Exports (`caching == false`) get no cache benefit
        // and must not pull a whole 50 MP frame for a tight crop; non-proxy renders develop
        // per tile, so the input frame must fit one instead.
        let whole = self.caching && self.proxy_mode() && r == final_bound;
        let mut max = r.w.max(r.h);
        let entries = &self.rec.stack;
        let mut need_out = vec![r; entries.len()];
        for i in (0..entries.len()).rev() {
            need_out[i] = r;
            r = self.back_entry(&entries[i], r, full, whole, &mut max)?;
        }
        let base = r;
        let source = self.source_region_at(base, self.scale)?;
        // In proxy mode the source develop runs once into the proxy, not per tile, so the
        // per-tile texture bound is set by stack halos only — a scale < 1 preview is one
        // tile instead of a grid sized by the full-res source.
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

    /// Whether this render develops through the cached preview proxy. Non-caching renders
    /// (exports and probe inputs), `run_full`, full-scale renders and renders whose scale no
    /// proxy within bounds reaches keep the per-tile develop path.
    fn proxy_mode(&self) -> bool {
        self.use_proxy && self.caching
    }

    /// Full-resolution source pixels behind a `base` region at `scale`, plus the raw halo.
    fn source_region_at(&self, base: Region, scale: f32) -> Result<Region> {
        let sf = source_frame(self.src.size);
        let fpx = sf.px(self.long_edge, scale);
        let inv = [
            self.src.size.w as f32 / fpx.w as f32,
            self.src.size.h as f32 / fpx.h as f32,
        ];
        let mut halo = 1;
        if let Some(raw) = &self.rec.raw {
            let probe = Region::new(0, 0, 0, 0);
            halo += self.halo(&raw.demosaic, sf, 1.0, probe)?.x1();
            for t in raw.tools.iter().filter(|t| t.enabled) {
                halo += self.halo(t, sf, 1.0, probe)?.x1();
            }
        }
        let mut b = [
            base.x as f32 * inv[0],
            base.y as f32 * inv[1],
            base.x1() as f32 * inv[0],
            base.y1() as f32 * inv[1],
        ];
        if let Some(w) = &self.plan.warp {
            // Every plane's captured positions, plus the resample's reach around them (a box
            // of the warped footprint, or Catmull-Rom's 2 px), kept inside the frame and never
            // empty: a tile whose pixels are all blank (outside the capture) still reads one.
            let size = [self.src.size.w as f32, self.src.size.h as f32];
            let q = warped_bounds(w, size, b);
            let clamp = |v: f32, hi: f32| v.clamp(0.0, (hi - 1.0).max(0.0));
            let (x0, y0) = (clamp(q[0], size[0]), clamp(q[1], size[1]));
            b = [
                x0,
                y0,
                q[2].clamp(x0 + 1.0, size[0]),
                q[3].clamp(y0 + 1.0, size[1]),
            ];
            // The box's half-extent is at most `inv · (k + |ρ k'|)` on each axis (the
            // shader's `footprint`); a whole one is plenty of margin.
            let n = crate::warp::SAMPLES;
            let stretch = (0..3)
                .flat_map(|p| (1..n).map(move |i| (p, i)))
                .map(|(p, i)| {
                    let (r0, r1) = ((i - 1) as f32 / (n - 1) as f32, i as f32 / (n - 1) as f32);
                    let (k0, k1) = (w.ratio(p, r0), w.ratio(p, r1));
                    k0.max(k1) + r1 * ((k1 - k0) / (r1 - r0)).abs()
                })
                .fold(1.0f32, f32::max);
            halo += 2 + (stretch * inv[0].max(inv[1])).ceil() as i32;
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
            self.src.size.w as i32,
            self.src.size.h as i32,
        )))
    }

    // ── dispatch ────────────────────────────────────────────────────

    fn globals(&self, site: Site, input_origin: [i32; 2], grid: Size) -> wgpu::Buffer {
        let to = self.rec.working.to_xyz();
        let from = to.inverse().unwrap();
        // 35 mm film diagonal / crop factor is the sensor diagonal; the shader turns this
        // fraction into the transform's long-edge units with its own frame aspect.
        let lens_focal = self
            .src
            .lens
            .as_ref()
            .and_then(|l| {
                let (f, crop) = (l.focal_length?, l.crop_factor?);
                (f > 0.0 && crop > 0.0).then_some(f / (43.266_615 / crop))
            })
            .unwrap_or(0.0)
            .clamp(0.0, 1000.0);
        let mut b = vec![0u8; 448];
        b[0..48].copy_from_slice(bytemuck::cast_slice(&to.to_wgsl()));
        b[48..96].copy_from_slice(bytemuck::cast_slice(&from.to_wgsl()));
        b[96..104].copy_from_slice(bytemuck::cast_slice(&site.frame.pt));
        b[104..108].copy_from_slice(&site.scale.to_le_bytes());
        b[108..112].copy_from_slice(&self.long_edge.to_le_bytes());
        b[112..120].copy_from_slice(bytemuck::cast_slice(&site.region.origin()));
        b[120..128].copy_from_slice(bytemuck::cast_slice(&input_origin));
        b[128..136].copy_from_slice(bytemuck::cast_slice(&[grid.w, grid.h]));
        let rs = site.region.size();
        b[136..144].copy_from_slice(bytemuck::cast_slice(&[rs.w, rs.h]));
        // Hard-coded source-pixel distances in shaders (`core_source_px`) are full-resolution
        // pixels, like `Unit::SourcePixels` params and CPU halo callbacks (`Ctx::scale`).
        let source_scale = site.scale / self.src.proxy_bin_factor() as f32;
        b[152..156].copy_from_slice(&source_scale.to_le_bytes());
        if let SourcePixels::Mosaic(m) = &self.src.pixels {
            b[144..152].copy_from_slice(bytemuck::cast_slice(&[m.cfa.width, m.cfa.height]));
            let colors: Vec<u32> = m.cfa.colors.iter().map(|&c| c as u32).collect();
            b[160..160 + 4 * colors.len()].copy_from_slice(bytemuck::cast_slice(&colors));
        }
        let probe = site.probe.and_then(|id| self.plan.probes.get(&id));
        let (stat, len) = probe.map_or(([0.0; 4], 0), |p| (p.value.stat, p.value.data.len()));
        b[156..160].copy_from_slice(&(len as u32).to_le_bytes());
        b[416..432].copy_from_slice(bytemuck::cast_slice(&stat));
        b[432..436].copy_from_slice(&lens_focal.to_le_bytes());
        // Without an as-shot white the source is already balanced: White Balance's neutral.
        let as_shot = self.src.as_shot.unwrap_or(Cct::NEUTRAL);
        b[440..448].copy_from_slice(bytemuck::cast_slice(&[
            as_shot.kelvin as f32,
            as_shot.tint as f32,
        ]));
        uniform(self.gpu(), &b)
    }

    /// Dispatches `unit` over `grid` with `input` as `core_input`.
    #[allow(clippy::too_many_arguments)] // private plumbing: bind groups + placement
    fn dispatch(
        &mut self,
        unit: &Unit,
        input: &Img,
        input_origin: [i32; 2],
        site: Site,
        g1: &[Res],
        g2: &[Res],
        grid: Size,
    ) {
        let c = self.eng.pipelines.get(self.gpu(), unit);
        let globals = self.globals(site, input_origin, grid);
        let probe_data = site
            .probe
            .and_then(|id| self.plan.probes.get(&id))
            .and_then(|p| p.texture(self.eng.gpu()))
            .unwrap_or(&self.core.no_probe_data);
        let g0 = bind_group(
            self.gpu(),
            &c.layouts[0],
            &[
                Res::Buffer(&globals),
                Res::Tex(&input.view),
                Res::Tex(&self.core.atlas.view),
                Res::Tex(&self.core.lut),
                Res::Buffer(&self.core.data),
                Res::Tex(&probe_data.view),
            ],
        );
        let b1 = bind_group(self.gpu(), &c.layouts[1], g1);
        let b2 = bind_group(self.gpu(), &c.layouts[2], g2);
        let mut enc = self
            .gpu()
            .device
            .create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_compute_pass(&Default::default());
            pass.set_pipeline(&c.pipeline);
            pass.set_bind_group(0, &g0, &[]);
            pass.set_bind_group(1, &b1, &[]);
            pass.set_bind_group(2, &b2, &[]);
            pass.dispatch_workgroups(
                grid.w.div_ceil(c.workgroup[0]),
                grid.h.div_ceil(c.workgroup[1]),
                1,
            );
        }
        self.gpu().queue.submit([enc.finish()]);
        self.stats.dispatches += 1;
    }

    fn tool_binds(&self, defs: &[(Arc<ToolDef>, &Instance)]) -> (Vec<wgpu::Buffer>, Vec<Img>) {
        let mut bufs = Vec::new();
        let mut blobs = Vec::new();
        for (def, inst) in defs {
            bufs.push(uniform(self.gpu(), &self.plan.uniforms[&inst.id]));
            for k in crate::wgsl::blob_keys(&def.params) {
                let r = inst.params.get::<Option<BlobRef>>(&k).flatten();
                blobs.push(self.eng.blob_view(self.rec, r.as_ref()));
            }
        }
        (bufs, blobs)
    }

    /// Group-1 resources in binding order: per tool, its uniform then its blobs.
    fn g1<'b>(
        defs: &[(Arc<ToolDef>, &Instance)],
        bufs: &'b [wgpu::Buffer],
        blobs: &'b [Img],
    ) -> Vec<Res<'b>> {
        let mut out = Vec::new();
        let mut bi = 0;
        for (i, (def, _)) in defs.iter().enumerate() {
            out.push(Res::Buffer(&bufs[i]));
            for _ in crate::wgsl::blob_keys(&def.params) {
                out.push(Res::Tex(&blobs[bi].view));
                bi += 1;
            }
        }
        out
    }

    fn site_of(&self, f: &Frm, scale: f32) -> Site {
        Site {
            frame: f.frame,
            scale,
            region: f.region(),
            probe: None,
        }
    }

    /// Hash of every probe value an entry's result depends on: its own instance's probe
    /// (for a Tool) plus, for a masked stack, all probes of its inner entries. A result
    /// cached under a key without this could pair pixels computed with one airlight with a
    /// probe value from another.
    fn probe_hash(&self, e: &StackEntry) -> u64 {
        fn walk(probes: &HashMap<InstanceId, PlannedProbe>, e: &StackEntry, h: u64) -> u64 {
            match e {
                StackEntry::Tool(i) => match probes.get(&i.id) {
                    Some(p) => mix(h, p.hash),
                    None => h,
                },
                StackEntry::Masked(m) => m.entries.iter().fold(h, |h, e| walk(probes, e, h)),
            }
        }
        walk(&self.plan.probes, e, 0)
    }

    fn run_pixel(
        &mut self,
        tools: &[&Instance],
        input: &Frm,
        mosaic: bool,
        mask_out: bool,
        scale: f32,
    ) -> Result<Img> {
        let defs: Vec<(Arc<ToolDef>, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.eng.def(i)?, *i)))
            .collect::<Result<Vec<_>>>()?;
        let fmt = if mosaic || mask_out {
            wgpu::TextureFormat::R32Float
        } else {
            crate::wgsl::WORKING
        };
        let key = unit_key(&format!("pixel:{fmt:?}:{mask_out}"), &defs);
        let unit = self.eng.unit(key, || {
            pixel_unit(
                &defs.iter().map(|(d, _)| d.as_ref()).collect::<Vec<_>>(),
                fmt,
                mask_out,
            )
        })?;
        let out = Img::new(self.gpu(), input.img.size, fmt, "pixel");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let mut site = self.site_of(input, scale);
        // Raw block tools run one at a time, so each can read its own frame probe.
        if mosaic && let [only] = tools {
            site.probe = Some(only.id);
        }
        self.dispatch(
            &unit,
            &input.img,
            input.origin,
            site,
            &g1,
            &[Res::Tex(&out.view)],
            out.size,
        );
        if !mask_out && !mosaic {
            self.stats.pixel_units += 1;
        }
        Ok(out)
    }

    fn run_geometry(
        &mut self,
        tools: &[&Instance],
        input: &Frm,
        out_frame: Frame,
        out_region: Region,
    ) -> Result<Frm> {
        let defs: Vec<(Arc<ToolDef>, &Instance)> = tools
            .iter()
            .map(|i| Ok((self.eng.def(i)?, *i)))
            .collect::<Result<Vec<_>>>()?;
        let unit = self.eng.unit(unit_key("geom", &defs), || {
            geometry_unit(&defs.iter().map(|(d, _)| d.as_ref()).collect::<Vec<_>>())
        })?;
        let size = out_region.size();
        let out = Img::new(self.gpu(), size, crate::wgsl::WORKING, "geometry");
        let (bufs, blobs) = self.tool_binds(&defs);
        let g1 = Self::g1(&defs, &bufs, &blobs);
        let site = Site {
            frame: out_frame,
            scale: self.scale,
            region: out_region,
            probe: None,
        };
        self.dispatch(
            &unit,
            &input.img,
            input.origin,
            site,
            &g1,
            &[Res::Tex(&out.view)],
            size,
        );
        self.stats.resamples += 1;
        Ok(Frm {
            img: out,
            frame: out_frame,
            origin: out_region.origin(),
        })
    }

    /// Runs a Filter / MaskModifier / Demosaic graph over `input`'s tile; returns `out`.
    fn run_graph(
        &mut self,
        inst: &Instance,
        input: &Frm,
        mask: Option<&Img>,
        scale: f32,
    ) -> Result<Img> {
        let def = self.eng.def(inst)?;
        let graph = def.kind.graph().ok_or_else(|| {
            crate::engine::EngineError::Other(format!("`{}` has no filter graph", def.id))
        })?;
        let defs = vec![(def.clone(), inst)];
        let (bufs, blobs) = self.tool_binds(&defs);
        #[derive(Clone)]
        enum Inter {
            Tex(Img),
            Buf(Arc<wgpu::Buffer>),
        }
        let mut inter: HashMap<String, Inter> = HashMap::new();
        let mut site = self.site_of(input, scale);
        site.probe = Some(inst.id);
        for pass in &graph.passes {
            if !def.pass_enabled(pass, &inst.params) {
                if let Some(fb) = &pass.fallback {
                    let alias = match fb {
                        TexRef::Input => Inter::Tex(input.img.clone()),
                        TexRef::Mask => Inter::Tex(
                            mask.ok_or_else(|| {
                                crate::engine::EngineError::Other(format!(
                                    "`{}` fallback reads a mask outside a mask stack",
                                    def.id
                                ))
                            })?
                            .clone(),
                        ),
                        TexRef::Intermediate(n) => {
                            inter.get(n).cloned().ok_or_else(|| {
                                crate::engine::EngineError::Other(format!(
                                    "`{}` pass `{}` falls back to `{n}`, which no pass left available (its writer was skipped)",
                                    def.id, pass.name
                                ))
                            })?
                        }
                        TexRef::Param(k) => {
                            return Err(crate::engine::EngineError::Other(format!(
                                "`{}` pass `{}` cannot fall back to param `{k}`",
                                def.id, pass.name
                            )));
                        }
                    };
                    inter.insert(pass.writes.name.clone(), alias);
                }
                continue;
            }
            let key = format!("pass:{}@{}:{}", def.id, def.version, pass.name);
            let unit = self.eng.unit(key, || pass_unit(&def, graph, pass))?;
            let size = {
                let s = input.img.size;
                let f = |v: u32| ((v as f32 * pass.writes.scale).ceil() as u32).max(1);
                Size::new(f(s.w), f(s.h))
            };
            let out = match pass.writes.format {
                TexFormat::Reduction { len } => Inter::Buf(Arc::new(storage(
                    self.gpu(),
                    &vec![0u8; len.max(1) as usize * 4],
                    true,
                ))),
                f => Inter::Tex(Img::new(
                    self.gpu(),
                    size,
                    crate::wgsl::assemble::tex_format(f),
                    &pass.name,
                )),
            };
            let grid = if matches!(out, Inter::Buf(_)) {
                input.img.size
            } else {
                size
            };
            {
                let mut g2: Vec<Res> = Vec::new();
                for r in &pass.reads {
                    match r {
                        TexRef::Input | TexRef::Param(_) => {}
                        TexRef::Mask => {
                            let m = mask.ok_or_else(|| {
                                crate::engine::EngineError::Other(format!(
                                    "`{}` reads a mask outside a mask stack",
                                    def.id
                                ))
                            })?;
                            g2.push(Res::Tex(&m.view));
                        }
                        TexRef::Intermediate(n) => {
                            match inter.get(n).ok_or_else(|| {
                                crate::engine::EngineError::Other(format!(
                                    "`{}` pass `{}` reads `{n}`, which no pass left available (its writer was skipped)",
                                    def.id, pass.name
                                ))
                            })? {
                                Inter::Tex(t) => g2.push(Res::Tex(&t.view)),
                                Inter::Buf(b) => g2.push(Res::Buffer(b.as_ref())),
                            }
                        }
                    }
                }
                match &out {
                    Inter::Tex(t) => g2.push(Res::Tex(&t.view)),
                    Inter::Buf(b) => g2.push(Res::Buffer(b.as_ref())),
                }
                let g1 = Self::g1(&defs, &bufs, &blobs);
                self.dispatch(&unit, &input.img, input.origin, site, &g1, &g2, grid);
            }
            inter.insert(pass.writes.name.clone(), out);
        }
        match inter.remove("out") {
            Some(Inter::Tex(t)) => Ok(t),
            _ => Err(crate::engine::EngineError::Other(format!(
                "`{}` did not produce its `out` texture",
                def.id
            ))),
        }
    }

    /// Runs a core-owned shader with one uniform `u` over `input`'s tile.
    #[allow(clippy::too_many_arguments)]
    fn internal(
        &mut self,
        key: &str,
        build: fn() -> Unit,
        input: &Frm,
        site: Site,
        u: &[u8],
        g2: &[Res],
        grid: Size,
    ) -> Result<()> {
        let unit = self.eng.unit(key.to_string(), || Ok(build()))?;
        let ub = uniform(self.gpu(), u);
        self.dispatch(
            &unit,
            &input.img,
            input.origin,
            site,
            &[Res::Buffer(&ub)],
            g2,
            grid,
        );
        Ok(())
    }

    fn run_filter_tool(&mut self, inst: &Instance, input: &Frm) -> Result<Frm> {
        let result = self.run_graph(inst, input, None, self.scale)?;
        if inst.opacity == 1.0
            && inst.blend == crate::edit::Blend::Normal
            && result.format() == crate::wgsl::WORKING
        {
            return Ok(Frm {
                img: result,
                ..input.clone()
            });
        }
        let out = Img::new(self.gpu(), input.img.size, crate::wgsl::WORKING, "blend");
        let mut u = [0u8; 16];
        u[0..4].copy_from_slice(&inst.opacity.to_le_bytes());
        u[4..8].copy_from_slice(&inst.blend.code().to_le_bytes());
        let site = self.site_of(input, self.scale);
        self.internal(
            "filter_blend",
            crate::internal::filter_blend,
            input,
            site,
            &u,
            &[Res::Tex(&result.view), Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(Frm {
            img: out,
            ..input.clone()
        })
    }

    /// The raster of one mask layer's source over `input`'s tile. With `input_key` (which
    /// identifies `input`) it is reused while neither the source nor its input changed.
    /// Range layers (`reads_image`) come from their analysis mask (see `range_mask`); the
    /// render-scale result is cached here like any other layer.
    fn mask_source(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        def: &Arc<ToolDef>,
        input: &Frm,
        input_key: Option<u64>,
    ) -> Result<Img> {
        if let Some(param) = def.dab_param() {
            return self.run_dabs(inst, def, param, input);
        }
        let key = input_key.map(|k| mix(k, inst.render_key()));
        if let Some(k) = key
            && let Some(hit) = self.eng.mask_layers.lock_ok().get(&k)
        {
            return Ok(hit.img);
        }
        let img = match def.kind {
            _ if def.is_range_mask() => self.range_mask(ms, inst, input)?,
            ToolKind::Pixel { .. } => self.run_pixel(&[inst], input, false, true, self.scale)?,
            _ => self.run_graph(inst, input, None, self.scale)?,
        };
        if let Some(k) = key {
            self.layer_put(k, &img, Arc::new([]));
        }
        Ok(img)
    }

    fn layer_put(&self, key: u64, img: &Img, dabs: Arc<[[f32; DAB_LEN]]>) {
        let bytes = img_bytes(img) + size_of_val(&*dabs) as u64;
        let raster = LayerRaster {
            img: img.clone(),
            dabs,
        };
        self.eng.mask_layers.lock_ok().put(key, raster, bytes);
    }

    /// Rasterizes the dabs of `param` (see `ToolDef::dab_param`), a chunk at a time over
    /// the pixels it can change, on top of the cached raster when that holds a prefix of
    /// them. Chunks are split anywhere, so this equals running all dabs at once.
    fn run_dabs(
        &mut self,
        inst: &Instance,
        def: &Arc<ToolDef>,
        param: &str,
        input: &Frm,
    ) -> Result<Img> {
        let region = input.region();
        let uniform_bytes = self.plan.uniforms[&inst.id].clone();
        let at = param_offset(&def.params, param).ok_or_else(|| {
            crate::engine::EngineError::Other(format!("`{}` has no param `{param}`", def.id))
        })?;
        let field = |i: usize| -> usize {
            u32::from_le_bytes(std::array::from_fn(|b| uniform_bytes[at + 4 * i + b])) as usize
        };
        let (first, count) = (field(0), field(1));
        let data = &self.plan.res.data[first..first + count * DAB_LEN];
        let dabs: Arc<[[f32; DAB_LEN]]> = bytemuck::cast_slice(data).into();

        // Everything the raster depends on except the dabs; the image is not part of it.
        let others: Vec<_> = inst.params.0.iter().filter(|(k, _)| *k != param).collect();
        let key = mix(
            hash_of(&(inst.id, &inst.tool, def.version, inst.opacity, inst.blend)),
            hash_of(&(
                others,
                &self.rec.working,
                (
                    self.src.size,
                    self.src.proxy_bin_factor(),
                    self.plan.tool_data.generation(),
                ),
                (input.frame.pt, self.scale.to_bits(), region),
            )),
        );
        let cached = self
            .caching
            .then(|| self.eng.mask_layers.lock_ok().get(&key))
            .flatten()
            .filter(|c| dabs.starts_with(&c.dabs));
        if let Some(c) = &cached
            && c.dabs.len() == dabs.len()
        {
            return Ok(c.img.clone());
        }
        let acc = Img::new(
            self.gpu(),
            region.size(),
            wgpu::TextureFormat::R32Float,
            "dabs",
        );
        let mut done = 0;
        // Chunk textures stay alive until the GPU is done with them.
        let mut queued = 0u64;
        if let Some(c) = cached {
            self.copy_into(&c.img, &acc, [0, 0]);
            done = c.dabs.len();
        }
        let defs = [(def.clone(), inst)];
        let unit = self.eng.unit(unit_key("dabs", &defs), || dab_unit(def))?;
        let (mut bufs, blobs) = self.tool_binds(&defs);
        while done < dabs.len() {
            let n = dab_chunk(&dabs[done..]);
            let chunk = &dabs[done..done + n];
            let r = dab_bounds(chunk, self.scale * self.long_edge).intersect(region);
            if !r.is_empty() {
                let mut u = uniform_bytes.clone();
                let part = [(first + done * DAB_LEN) as u32, n as u32];
                u[at..at + 8].copy_from_slice(bytemuck::cast_slice(&part));
                bufs[0] = uniform(self.gpu(), &u);
                let g1 = Self::g1(&defs, &bufs, &blobs);
                let out = Img::new(self.gpu(), r.size(), acc.format(), "dab chunk");
                let site = self.site_of(input, self.scale);
                self.dispatch(
                    &unit,
                    &input.img,
                    r.origin(),
                    site,
                    &g1,
                    &[Res::Tex(&acc.view), Res::Tex(&out.view)],
                    out.size,
                );
                self.copy_into(&out, &acc, [r.x - region.x, r.y - region.y]);
                queued += img_bytes(&out);
                if queued > DAB_QUEUE_BYTES {
                    self.gpu().wait()?;
                    queued = 0;
                }
            }
            done += n;
        }
        if self.caching {
            self.layer_put(key, &acc, dabs);
        }
        Ok(acc)
    }

    /// Copies all of `src` into `dst` at `at` (same format).
    fn copy_into(&self, src: &Img, dst: &Img, at: [i32; 2]) {
        let mut enc = self
            .gpu()
            .device
            .create_command_encoder(&Default::default());
        enc.copy_texture_to_texture(
            src.tex.as_image_copy(),
            wgpu::TexelCopyTextureInfo {
                origin: wgpu::Origin3d {
                    x: at[0] as u32,
                    y: at[1] as u32,
                    z: 0,
                },
                ..dst.tex.as_image_copy()
            },
            src.tex.size(),
        );
        self.gpu().queue.submit([enc.finish()]);
    }

    /// A whole-frame developed source at `scale`, shared by every range analysis render of
    /// the same source + raw block + working space (like the preview proxy, but at the
    /// fixed analysis scale). Prefix tools start from it instead of redeveloping the raw.
    fn analysis_base(&mut self, canon: &Arc<SourceImage>, scale: f32) -> Result<Img> {
        let rec = crate::engine::Engine::record_with_stack(self.rec, Vec::new());
        let mut ex = self.eng.executor_with_data(
            &rec,
            canon.clone(),
            crate::engine::RenderRequest::full(scale),
            None,
            false,
            self.plan.tool_data.clone(),
        )?;
        ex.set_direct();
        ex.get_or_build_analysis_base()
    }

    /// Cache key, frame and scale of `ms`'s analysis input: the stack-below image of the
    /// canonical source at the fixed analysis scale (see `range_input`).
    fn range_input_parts(&self, ms: &MaskStack) -> Result<(u64, Frame, f32)> {
        let canon = self.canonical();
        let scale = self.analysis_scale_for(&canon);
        let frame = self.plan.frames[&ms.id];
        let prefix = prefix_before(&self.rec.stack, ms.id)
            .ok_or(crate::engine::EngineError::UnknownInstance(ms.id))?;
        let key = mix(
            Engine::probe_input_key(&canon, self.rec, &prefix, self.plan.tool_data.generation()),
            hash_of(&(scale.to_bits(), canon.size)),
        );
        Ok((key, frame, scale))
    }

    /// The analysis input under `key`: from the engine cache, or the prefix tools run over
    /// the cached analysis base (tiled within `max_tile`). Memoized for this render's tiles.
    fn range_input(
        &mut self,
        ms: &MaskStack,
        key: u64,
        frame: Frame,
        scale: f32,
    ) -> Result<RangeInput> {
        if let Some(i) = self.range_inputs.get(&ms.id) {
            return Ok(i.clone());
        }
        let canon = self.canonical();
        let cached = { self.eng.range_input_cache.lock_ok().get(&key) };
        let input = if let Some(i) = cached {
            i
        } else {
            self.eng.range_inputs.fetch_add(1, Ordering::Relaxed);
            let prefix = prefix_before(&self.rec.stack, ms.id)
                .ok_or(crate::engine::EngineError::UnknownInstance(ms.id))?;
            let base = self.analysis_base(&canon, scale)?;
            let size = padded(frame.px(canon.size.long_edge() as f32, scale)).size();
            let dst = Img::new(
                self.gpu(),
                size,
                wgpu::TextureFormat::Rgba16Float,
                "range input",
            );
            self.eng.render_prefix(
                self.rec,
                canon.clone(),
                &prefix,
                scale,
                self.plan.tool_data.clone(),
                Some((base, scale)),
                |ex, tile, _rect, _out| {
                    let frm = ex.run_tile(tile)?;
                    ex.stamp_to_proxy(&frm, &dst, frm.origin)
                },
            )?;
            let input = RangeInput {
                img: dst,
                frame,
                scale,
                key,
            };
            if self.caching {
                let bytes = img_bytes(&input.img);
                self.eng
                    .range_input_cache
                    .lock()
                    .unwrap()
                    .put(key, input.clone(), bytes);
            }
            input
        };
        self.range_inputs.insert(ms.id, input.clone());
        Ok(input)
    }

    /// One range layer's mask at the analysis resolution: the layer's pixel shader run
    /// over the analysis input, cached under `key` (the input's key plus the layer's hash),
    /// so an edit above the mask or to another layer does not recompute it.
    fn range_layer_mask(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        input: &RangeInput,
    ) -> Result<Img> {
        let key = mix(input.key, inst.render_key());
        // An executor for this record at the analysis scale, so the layer's uniforms are
        // planned there (probes at and above the mask stack are skipped).
        let mut ex = self.eng.executor_with_data(
            self.rec,
            self.canonical(),
            crate::engine::RenderRequest::full(input.scale),
            Some(Stop::MaskOf(ms.id)),
            false,
            self.plan.tool_data.clone(),
        )?;
        let frm = Frm {
            img: input.img.clone(),
            frame: input.frame,
            origin: [0, 0],
        };
        let mask = ex.run_pixel(&[inst], &frm, false, true, input.scale)?;
        self.eng.range_masks.fetch_add(1, Ordering::Relaxed);
        if self.caching {
            let bytes = img_bytes(&mask);
            self.eng
                .range_mask_cache
                .lock()
                .unwrap()
                .put(key, mask.clone(), bytes);
        }
        Ok(mask)
    }

    /// The range layer's mask over this render's input tile (a smaller or equal scale
    /// samples the analysis mask directly; a larger one lifts it with a guided filter).
    fn range_mask(&mut self, ms: &MaskStack, inst: &Instance, guide: &Frm) -> Result<Img> {
        let (input_key, frame, scale) = self.range_input_parts(ms)?;
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let analysis_key = mix(input_key, inst.render_key());
        // Masks are keyed without the input image, so an evicted analysis input does not
        // force a redevelop when every layer mask is still cached.
        let mask = if let Some(m) = self.range_masks.get(&inst.id).cloned() {
            m
        } else if let Some(m) = { self.eng.range_mask_cache.lock_ok().get(&analysis_key) } {
            self.range_masks.insert(inst.id, m.clone());
            m
        } else {
            let input = self.range_input(ms, input_key, frame, scale)?;
            let m = self.range_layer_mask(ms, inst, &input)?;
            self.range_masks.insert(inst.id, m.clone());
            m
        };
        if render <= scale {
            return self.sample_range_mask(guide, &mask, scale / render.max(1e-6));
        }
        let ratio = scale / render.max(1e-6);
        let radius = self.range_radius(ratio);
        let response = Frm {
            img: self.run_pixel(&[inst], guide, false, true, self.scale)?,
            ..guide.clone()
        };
        self.eng.range_guided.fetch_add(1, Ordering::Relaxed);
        self.guided_range_mask(guide, &mask, &response, ratio, radius)
    }

    /// Box-samples the whole-frame analysis mask into `guide`'s tile.
    fn sample_range_mask(&mut self, guide: &Frm, mask: &Img, ratio: f32) -> Result<Img> {
        let out = Img::new(
            self.gpu(),
            guide.img.size,
            wgpu::TextureFormat::R32Float,
            "range mask",
        );
        let mut u = [0u8; 16];
        u[0..4].copy_from_slice(&ratio.to_le_bytes());
        let input = Frm {
            img: mask.clone(),
            frame: guide.frame,
            origin: [0, 0],
        };
        self.internal(
            "range_sample",
            crate::internal::range_sample,
            &input,
            self.site_of(guide, self.scale),
            &u,
            &[Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(out)
    }

    /// Reusable pair of `rgba32float` scratch textures for the guided passes.
    fn guided_scratch(&mut self, size: crate::geom::Size) -> (Img, Img) {
        let key = (size.w, size.h);
        if let Some((a, b)) = self.range_scratch.get(&key) {
            return (a.clone(), b.clone());
        }
        let a = Img::new(self.gpu(), size, crate::wgsl::WORKING, "range moments");
        let b = Img::new(self.gpu(), size, crate::wgsl::WORKING, "range moments");
        self.range_scratch.insert(key, (a.clone(), b.clone()));
        (a, b)
    }

    /// Guided-filter upsample of the analysis mask, guided by the layer's own continuous
    /// response at render scale. The `2r` halo declared in `mask_back` makes every output
    /// pixel in the tile interior equal to an untiled run.
    fn guided_range_mask(
        &mut self,
        guide: &Frm,
        mask: &Img,
        response: &Frm,
        ratio: f32,
        r: i32,
    ) -> Result<Img> {
        let site = self.site_of(guide, self.scale);
        let (moments, blurred) = self.guided_scratch(guide.img.size);
        let mut p = [0u8; 16];
        p[0..4].copy_from_slice(&ratio.to_le_bytes());
        self.internal(
            "guided_init",
            crate::internal::guided_init,
            response,
            site,
            &p,
            &[Res::Tex(&mask.view), Res::Tex(&moments.view)],
            moments.size,
        )?;
        let mut q = [0u8; 16];
        q[0..4].copy_from_slice(&r.to_le_bytes());
        let a = Frm {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            "guided_box_h",
            crate::internal::guided_box_h,
            &a,
            site,
            &q,
            &[Res::Tex(&blurred.view)],
            blurred.size,
        )?;
        let mut ab = [0u8; 16];
        ab[0..4].copy_from_slice(&r.to_le_bytes());
        ab[4..8].copy_from_slice(&RANGE_GUIDE_EPS.to_le_bytes());
        let b = Frm {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            "guided_moments_v",
            crate::internal::guided_moments_v,
            &b,
            site,
            &ab,
            &[Res::Tex(&moments.view)],
            moments.size,
        )?;
        let c = Frm {
            img: moments.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            "guided_box_h",
            crate::internal::guided_box_h,
            &c,
            site,
            &q,
            &[Res::Tex(&blurred.view)],
            blurred.size,
        )?;
        let out = Img::new(
            self.gpu(),
            guide.img.size,
            wgpu::TextureFormat::R32Float,
            "range mask",
        );
        let d = Frm {
            img: blurred.clone(),
            frame: guide.frame,
            origin: guide.origin,
        };
        self.internal(
            "guided_ab_v",
            crate::internal::guided_ab_v,
            &d,
            site,
            &q,
            &[Res::Tex(&response.img.view), Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(out)
    }

    fn eval_mask(
        &mut self,
        ms: &MaskStack,
        mask: &Mask,
        input: &Frm,
        input_key: Option<u64>,
    ) -> Result<Img> {
        let mut acc: Option<Img> = None;
        let site = self.site_of(input, self.scale);
        for layer in mask.layers.iter().filter(|l| l.source.enabled) {
            let def = self.eng.def(&layer.source)?;
            // A skipped layer contributes nothing, exactly as if it were not in the mask.
            if layer.source.is_identity(&def) {
                continue;
            }
            let m = self.mask_source(ms, &layer.source, &def, input, input_key)?;
            let out = Img::new(
                self.gpu(),
                input.img.size,
                wgpu::TextureFormat::R32Float,
                "mask",
            );
            let mode: u32 = match layer.combine {
                Combine::Add => 0,
                Combine::Subtract => 1,
                Combine::Intersect => 2,
            };
            let mut u = [0u8; 16];
            u[0..4].copy_from_slice(&mode.to_le_bytes());
            u[4..8].copy_from_slice(&layer.density.to_le_bytes());
            u[8..12].copy_from_slice(&(acc.is_some() as u32).to_le_bytes());
            u[12..16].copy_from_slice(&(layer.invert as u32).to_le_bytes());
            let a = acc.as_ref().unwrap_or(&m).view.clone();
            self.internal(
                "mask_combine",
                crate::internal::mask_combine,
                input,
                site,
                &u,
                &[Res::Tex(&a), Res::Tex(&m.view), Res::Tex(&out.view)],
                out.size,
            )?;
            acc = Some(out);
        }
        let mut acc = match acc {
            Some(a) => a,
            None => Img::new(
                self.gpu(),
                input.img.size,
                wgpu::TextureFormat::R32Float,
                "empty mask",
            ),
        };
        for m in mask.modifiers.iter().filter(|m| m.enabled) {
            let def = self.eng.def(m)?;
            if m.is_identity(&def) {
                continue;
            }
            acc = self.run_graph(m, input, Some(&acc), self.scale)?;
        }
        Ok(acc)
    }

    /// `input_key` identifies `input`, for the mask layer cache (`None` = don't cache).
    fn run_mask_stack(
        &mut self,
        ms: &MaskStack,
        input: &Frm,
        input_key: Option<u64>,
    ) -> Result<Flow> {
        if self.stop == Some(Stop::Before(ms.id)) {
            return Ok(Flow::Stopped(input.clone()));
        }
        // All entries are no-ops, so `mix(input, inner, mask)` is exactly the input: skip
        // the mask evaluation and the mix pass, unless a stop asks for the mask itself.
        let asked = asks_mask_in(self.stop, ms);
        if self.plain_steps() && !asked && self.entries_noop(&ms.entries)? {
            return Ok(Flow::Done(input.clone()));
        }
        if asked && self.stop != Some(Stop::MaskOf(ms.id)) {
            // The mask is in a nested stack, whose input does not depend on this mask.
            return self.stack(&ms.entries, input.clone(), input_key);
        }
        let mask = self.eval_mask(ms, &ms.mask, input, input_key)?;
        if asked {
            return Ok(Flow::Stopped(Frm {
                img: mask,
                ..input.clone()
            }));
        }
        let inner = match self.stack(&ms.entries, input.clone(), input_key)? {
            Flow::Done(f) => f,
            stopped => return Ok(stopped),
        };
        let out = Img::new(
            self.gpu(),
            input.img.size,
            crate::wgsl::WORKING,
            "ministack",
        );
        let mut u = [0u8; 16];
        u[0..4].copy_from_slice(&ms.opacity.to_le_bytes());
        u[4..8].copy_from_slice(&(ms.mask.invert as u32).to_le_bytes());
        let site = self.site_of(input, self.scale);
        self.internal(
            "mask_mix",
            crate::internal::mask_mix,
            input,
            site,
            &u,
            &[
                Res::Tex(&inner.img.view),
                Res::Tex(&mask.view),
                Res::Tex(&out.view),
            ],
            out.size,
        )?;
        let f = Frm {
            img: out,
            ..input.clone()
        };
        if self.stop == Some(Stop::After(ms.id)) {
            return Ok(Flow::Stopped(f));
        }
        Ok(Flow::Done(f))
    }

    /// Uploads the source pixels of `region` (full resolution), cached per region.
    fn upload_source(&self, region: Region) -> Img {
        let src = &self.src;
        // Include `src.size` so a proxied raw and its full-res export (same id and file
        // hash, different sizes) never collide on identical tile regions.
        let key = (
            src.id.0.clone(),
            mix(src.content_hash, hash_of(&(src.size, region))),
        );
        if let Some(i) = self.eng.uploads.lock_ok().get(&key) {
            return i;
        }
        let (w, sw) = (region.w as usize, src.size.w as usize);
        let rows = (region.y as usize..region.y1() as usize).map(|y| y * sw + region.x as usize);
        // The region's RGBA texels; a mosaic carries its value in R.
        let data: Vec<[f32; 4]> = match (&src.original, &src.pixels) {
            // Export of a proxied raw: develop each tile from the sensor samples on
            // upload, so no full-resolution f32 image is ever built.
            (Some(Original::FullRes(full)), _) => full.texels(
                region.x as usize..region.x1() as usize,
                region.y as usize..region.y1() as usize,
            ),
            (_, SourcePixels::Rgb(d)) => rows.flat_map(|i| d[i..i + w].iter().copied()).collect(),
            (_, SourcePixels::Mosaic(m)) => rows
                .flat_map(|i| m.data[i..i + w].iter().map(|&v| [v, 0.0, 0.0, 1.0]))
                .collect(),
        };
        let (format, label) = match &src.pixels {
            SourcePixels::Rgb(_) => (wgpu::TextureFormat::Rgba32Float, "source"),
            SourcePixels::Mosaic(_) => (wgpu::TextureFormat::R32Float, "mosaic"),
        };
        let img = Img::upload(self.gpu(), region.size(), format, &data, label);
        let bytes = img_bytes(&img);
        self.eng
            .uploads
            .lock()
            .unwrap()
            .put(key, img.clone(), bytes);
        img
    }

    /// Source → working space at `scale` over the base region
    /// (raw: mosaic tools, white balance, demosaic tool first, at full resolution).
    fn base(&mut self, reqs_base: Region, sreg: Region, scale: f32) -> Result<Frm> {
        let src = self.src.clone();
        let frame = source_frame(src.size);
        let full = self.upload_source(sreg);
        let src_site = Site {
            frame,
            scale: 1.0,
            region: sreg,
            probe: None,
        };
        let mut linear = Frm {
            img: full,
            frame,
            origin: sreg.origin(),
        };
        let matrix = match &src.pixels {
            SourcePixels::Rgb(_) => rgb_matrix(&src.primaries, &self.rec.working.primaries),
            SourcePixels::Mosaic(m) => {
                let raw = self.rec.raw.as_ref().ok_or_else(|| {
                    crate::engine::EngineError::Other("raw mosaic source has no raw block".into())
                })?;
                for t in raw.tools.iter().filter(|t| t.enabled) {
                    let def = self.eng.def(t)?;
                    if t.is_identity(&def) {
                        continue;
                    }
                    let img = self.run_pixel(&[t], &linear, true, false, 1.0)?;
                    linear = Frm { img, ..linear };
                }
                let wb = Img::new(
                    self.gpu(),
                    linear.img.size,
                    wgpu::TextureFormat::R32Float,
                    "wb",
                );
                let mut u = [0u8; 16];
                u[0..12].copy_from_slice(bytemuck::cast_slice(&m.wb));
                self.internal(
                    "wb_scale",
                    crate::internal::wb_scale,
                    &linear,
                    src_site,
                    &u,
                    &[Res::Tex(&wb.view)],
                    wb.size,
                )?;
                linear = Frm { img: wb, ..linear };
                let rgb = self.run_graph(&raw.demosaic, &linear, None, 1.0)?;
                linear = Frm { img: rgb, ..linear };
                let xyz_to_working = self.rec.working.to_xyz().inverse().unwrap();
                let adapt = bradford(Chromaticity::D65, self.rec.working.primaries.white);
                xyz_to_working.mul(&adapt).mul(&m.cam_to_xyz)
            }
        };
        let fpx = frame.px(self.long_edge, scale);
        let out = Img::new(self.gpu(), reqs_base.size(), crate::wgsl::WORKING, "base");
        let inv = [
            src.size.w as f32 / fpx.w as f32,
            src.size.h as f32 / fpx.h as f32,
        ];
        let mut u = vec![0u8; 64];
        u[0..48].copy_from_slice(bytemuck::cast_slice(&matrix.to_wgsl()));
        u[48..56].copy_from_slice(bytemuck::cast_slice(&inv));
        let size = [src.size.w as f32, src.size.h as f32];
        u[56..64].copy_from_slice(bytemuck::cast_slice(&size));
        let site = Site {
            frame,
            scale,
            region: reqs_base,
            probe: None,
        };
        let (key, build): (&str, fn() -> crate::wgsl::assemble::Unit) = match &self.plan.warp {
            // The lens warp rides on the same resample: one pass, one interpolation.
            Some(w) => {
                let c = [w.centre[0] * size[0], w.centre[1] * size[1]];
                u.extend(bytemuck::cast_slice(&c));
                u.extend(w.max_radius(size).to_le_bytes());
                u.extend([0u8; 4]);
                for k in crate::warp::table(w, crate::internal::WARP_TABLE) {
                    u.extend(bytemuck::cast_slice(&[k[0], k[1], k[2], 0.0]));
                }
                ("resample_warp", crate::internal::resample_warp)
            }
            None => ("resample", crate::internal::resample),
        };
        self.internal(
            key,
            build,
            &linear,
            site,
            &u,
            &[Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(Frm {
            img: out,
            frame,
            origin: reqs_base.origin(),
        })
    }

    pub(crate) fn base_key(&self, reqs: &Reqs) -> u64 {
        let raw = self.rec.raw.as_ref().map_or(0, |r| r.render_key());
        let a = mix(
            mix(
                self.src.content_hash,
                hash_of(&(
                    self.src.size,
                    self.src.proxy_bin_factor(),
                    self.plan.tool_data.generation(),
                )),
            ),
            self.scale.to_bits() as u64,
        );
        // A base sampled from the proxy (f16, at the proxy's density) differs from one
        // developed directly, so the develop path is part of its content (0 = direct).
        let proxy = if self.proxy_mode() {
            self.proxy_scale.to_bits()
        } else {
            0
        };
        let a = mix(a, proxy as u64);
        let b = mix(hash_of(&self.rec.working), raw);
        mix(mix(a, b), mix(hash_of(&reqs.base), hash_of(&reqs.source)))
    }

    /// Key of the developed preview proxy: source + raw block + working space + proxy scale
    /// (exactly what the develop depends on; independent of the stack).
    pub(crate) fn proxy_key(&self) -> u64 {
        mix(
            proxy_content_key(&self.src, self.rec, self.plan.tool_data.generation()),
            self.proxy_scale.to_bits() as u64,
        )
    }

    /// Splits the full frame into develop tiles whose full-res source region fits `max_tile`
    /// (so no develop intermediate exceeds the tile bound).
    fn develop_tiles(&self, full: Region, scale: f32) -> Result<Vec<Region>> {
        let limit = self.eng.max_tile() as i32;
        let a = ALIGN;
        let x0 = full.x.div_euclid(a) * a;
        let y0 = full.y.div_euclid(a) * a;
        let (x1, y1) = (full.x + full.w, full.y + full.h);
        let mut t = ((x1 - x0).max(y1 - y0) + a - 1) / a * a;
        loop {
            let mut tiles = Vec::new();
            let mut y = y0;
            while y < y1 {
                let mut x = x0;
                while x < x1 {
                    tiles.push(Region::new(x, y, t.min(x1 - x), t.min(y1 - y)));
                    x += t;
                }
                y += t;
            }
            let mut need = 0;
            for r in &tiles {
                let s = self.source_region_at(*r, scale)?;
                need = need.max(s.w).max(s.h);
            }
            if need <= limit {
                return Ok(tiles);
            }
            if t <= 2 * a {
                return Err(crate::engine::EngineError::Other(format!(
                    "cannot develop the preview within {limit} px: even {t} px tiles need {need} px source"
                )));
            }
            t = ((t / 2 + a - 1) / a * a).max(2 * a);
        }
    }

    /// Returns the cached developed preview proxy, building it on first use (or when its
    /// key changed). The proxy is a full-frame `Rgba16Float` texture at `proxy_scale`. When
    /// the cached one shows the same content at a higher density, the new one is sampled
    /// down from it (`proxy_downsample`) instead of developing the source, and replaces it.
    fn get_or_build_proxy(&mut self) -> Result<Img> {
        let id = self.src.id.0.clone();
        let slot = (id.clone(), self.is_binned);
        let key = self.proxy_key();
        let data_gen = self.plan.tool_data.generation();
        let content_key = proxy_content_key(&self.src, self.rec, data_gen);
        let denser = match self.eng.proxy.lock_ok().get(&slot) {
            Some(e) if e.key == key => return Ok(e.img.clone()),
            Some(e) if e.content_key == content_key && e.scale > self.proxy_scale => {
                Some((e.img.clone(), e.scale))
            }
            _ => None,
        };
        let frame = source_frame(self.src.size);
        let full = self.padded_px(frame, self.proxy_scale);
        let proxy = Img::new(
            self.gpu(),
            full.size(),
            wgpu::TextureFormat::Rgba16Float,
            "proxy",
        );
        let developed = denser.is_none();
        if let Some((img, scale)) = denser {
            self.downsample_proxy(&img, scale, &proxy, full)?;
        } else {
            for tile in self.develop_tiles(full, self.proxy_scale)? {
                let sreg = self.source_region_at(tile, self.proxy_scale)?;
                let b = self.base(tile, sreg, self.proxy_scale)?;
                self.stamp_to_proxy(&b, &proxy, tile.origin())?;
            }
        }
        // Lock `tool_data` before `proxy` (same order as `Engine::set_tool_data`) so an
        // interleaving `set_tool_data` cannot clear `proxy` before we insert a stale one.
        let current = self.eng.tool_data.lock_ok();
        if current.generation() == data_gen {
            let mut map = self.eng.proxy.lock_ok();
            map.insert(
                slot,
                crate::engine::ProxyEntry {
                    key,
                    content_key,
                    scale: self.proxy_scale,
                    img: proxy.clone(),
                },
            );
            // Once the full-quality proxy lands, free the Stage-2 binned proxy texture.
            if !self.is_binned {
                map.remove(&(id, true));
            }
        }
        drop(current);
        if developed {
            self.eng
                .proxy_builds
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
        Ok(proxy)
    }

    /// Fills `dst` (the whole proxy `full` at `proxy_scale`) by sampling down `src`, a
    /// proxy of the same content at the higher density `src_scale`.
    fn downsample_proxy(
        &mut self,
        src: &Img,
        src_scale: f32,
        dst: &Img,
        full: Region,
    ) -> Result<()> {
        let frame = source_frame(self.src.size);
        let site = Site {
            frame,
            scale: self.proxy_scale,
            region: full,
            probe: None,
        };
        let input = Frm {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let mut u = [0u8; 16];
        u[8..12].copy_from_slice(&(src_scale / self.proxy_scale).to_le_bytes());
        self.internal(
            "proxy_downsample",
            crate::internal::proxy_downsample,
            &input,
            site,
            &u,
            &[Res::Tex(&dst.view)],
            full.size(),
        )
    }

    /// The developed source at this Exec's scale, cached like the preview proxy but keyed
    /// by source + raw block + working space + scale. Range analysis starts its prefix from
    /// it, so moving a slider below a mask no longer redevelops the raw.
    fn get_or_build_analysis_base(&mut self) -> Result<Img> {
        let id = self.src.id.0.clone();
        let scale = self.scale;
        let content_key = proxy_content_key(&self.src, self.rec, self.plan.tool_data.generation());
        let key = mix(content_key, scale.to_bits() as u64);
        if let Some(e) = self.eng.analysis_bases.lock_ok().get(&id)
            && e.key == key
        {
            return Ok(e.img.clone());
        }
        let frame = source_frame(self.src.size);
        let full = self.padded_px(frame, scale);
        let base = Img::new(
            self.gpu(),
            full.size(),
            wgpu::TextureFormat::Rgba16Float,
            "analysis base",
        );
        for tile in self.develop_tiles(full, scale)? {
            let sreg = self.source_region_at(tile, scale)?;
            let b = self.base(tile, sreg, scale)?;
            self.stamp_to_proxy(&b, &base, tile.origin())?;
        }
        self.eng.analysis_bases.lock_ok().insert(
            id,
            crate::engine::ProxyEntry {
                key,
                content_key,
                scale,
                img: base.clone(),
            },
        );
        Ok(base)
    }

    /// Copies a developed working tile into the full-frame proxy at `offset` (absolute px).
    fn stamp_to_proxy(&mut self, src: &Frm, dst: &Img, offset: [i32; 2]) -> Result<()> {
        let site = self.site_of(src, self.proxy_scale);
        let mut u = [0u8; 8];
        u[..].copy_from_slice(bytemuck::cast_slice(&offset));
        self.internal(
            "stamp_to_proxy",
            crate::internal::stamp_to_proxy,
            src,
            site,
            &u,
            &[Res::Tex(&dst.view)],
            src.img.size,
        )
    }

    /// Builds the stack's base tile for `base_region` by sampling that region out of a
    /// whole-frame image at `src_scale` (preview proxy, analysis base or analysis input)
    /// into a fresh `Rgba32Float` working tile. When the source is finer than the render,
    /// the sample area-averages it down; when coarser (an interactive frame from a proxy
    /// down to `PROXY_UPSAMPLE_MIN` of its density), it samples up bilinearly.
    fn base_from_whole(&mut self, src: &Img, src_scale: f32, base_region: Region) -> Result<Frm> {
        let frame = source_frame(self.src.size);
        let out = Img::new(self.gpu(), base_region.size(), crate::wgsl::WORKING, "base");
        let site = Site {
            frame,
            scale: self.scale,
            region: base_region,
            probe: None,
        };
        let input = Frm {
            img: src.clone(),
            frame,
            origin: [0, 0],
        };
        let ratio = src_scale / self.scale;
        let mut u = [0u8; 16];
        u[0..8].copy_from_slice(bytemuck::cast_slice(&[
            base_region.x as f32 * ratio,
            base_region.y as f32 * ratio,
        ]));
        u[8..12].copy_from_slice(&ratio.to_le_bytes());
        self.internal(
            "stamp_from_proxy",
            crate::internal::stamp_from_proxy,
            &input,
            site,
            &u,
            &[Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(Frm {
            img: out,
            frame,
            origin: base_region.origin(),
        })
    }

    /// Runs the whole stack for one output region (or whole frames for probes).
    pub fn run(&mut self, out: Region, full: bool) -> Result<Flow> {
        let reqs = self.requirements(out, full)?;
        let entries = &self.rec.stack;
        // Cache keys: everything below + the region each entry produces (which depends
        // on the tile and on downstream halos).
        let base_key = self.base_key(&reqs);
        let mut keys = Vec::with_capacity(entries.len());
        let mut k = base_key;
        let mut produced = reqs.base;
        for (i, e) in entries.iter().enumerate() {
            if let StackEntry::Tool(t) = e
                && t.enabled
            {
                let def = self.eng.def(t)?;
                if def.is_geometry() && !t.is_identity(&def) {
                    produced = reqs.need_out[i];
                }
            }
            k = mix(self.entry_key(k, e), hash_of(&produced));
            keys.push(k);
        }
        let caching = self.plain_steps() && self.caching;
        // A result at or above the stack a mask stop asks for is past it.
        let usable = match self.stop {
            Some(Stop::MaskOf(id)) => mask_index(entries, id).unwrap_or(entries.len()),
            _ => entries.len(),
        };
        let use_proxy = self.proxy_mode();
        let mut start = 0;
        let mut img = None;
        if caching {
            let mut cache = self.eng.cache.lock_ok();
            let hit = (0..usable).rev().find_map(|i| {
                self.stats.cache_queries += 1;
                cache.get(&keys[i]).map(|(t, pt, o)| {
                    self.stats.cache_entry_hits += 1;
                    (
                        i,
                        Frm {
                            img: t,
                            frame: Frame { pt },
                            origin: o,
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
                    self.stats.cache_queries += 1;
                    img = cache.get(&base_key).map(|(t, pt, o)| Frm {
                        img: t,
                        frame: Frame { pt },
                        origin: o,
                    });
                }
            }
            if img.is_some() {
                self.stats.cache_hits += 1;
            }
        }
        let base_region = reqs.base;
        let source_region = reqs.source;
        self.reqs = Some(reqs);
        let img = match img {
            Some(i) => i,
            None => {
                let t = std::time::Instant::now();
                let b = if let Some((img, scale)) = self.base_override.clone() {
                    self.base_from_whole(&img, scale, base_region)?
                } else if use_proxy {
                    let proxy = self.get_or_build_proxy()?;
                    self.base_from_whole(&proxy, self.proxy_scale, base_region)?
                } else {
                    self.base(base_region, source_region, self.scale)?
                };
                self.stats.base_micros += t.elapsed().as_micros() as u64;
                // The proxy already holds the developed base, so a per-tile f32 copy adds
                // nothing but result-LRU pressure (a preview base + its prefixes would
                // exceed the phone budget); skip caching it in proxy mode.
                if caching && !use_proxy {
                    self.cache_put(base_key, &b);
                }
                b
            }
        };
        let keys = caching.then_some(keys);
        let input_key = caching.then_some(base_key);
        self.stack_indexed(entries, start, img, keys.as_deref(), input_key, true)
    }

    /// Runs one tile of the final frame: the finished image or, for a mask stop, the mask
    /// (one channel, inverted as its stack asks) warped through the geometry above it.
    pub fn run_tile(&mut self, tile: Region) -> Result<Frm> {
        match (self.run(tile, false)?, self.stop) {
            (Flow::Done(f), None) => Ok(f),
            (Flow::Stopped(mask), Some(Stop::MaskOf(id))) => self.finish_mask(mask, id, tile),
            _ => Err(crate::engine::EngineError::Other(
                "render did not reach its stop point".into(),
            )),
        }
    }

    fn finish_mask(&mut self, mut mask: Frm, id: InstanceId, tile: Region) -> Result<Frm> {
        let mut invert = false;
        let mut above = Vec::new();
        self.geometry_above(&self.rec.stack, id, &mut invert, &mut above)?;
        if let Some(last) = above.last() {
            // One resample for all of them, whatever runs between them.
            let top = self.rec.stack.iter().position(|e| e.id() == last.id);
            let region = match (top, &self.reqs) {
                (Some(i), Some(r)) => r.need_out[i],
                _ => mask.region(), // local warps inside ministacks keep the tile
            };
            mask = self.run_geometry(&above, &mask, self.plan.frames_out[&last.id], region)?;
        }
        let out = Img::new(
            self.gpu(),
            tile.size(),
            wgpu::TextureFormat::R32Float,
            "mask",
        );
        let mut u = [0u8; 16];
        u[0..4].copy_from_slice(&(invert as u32).to_le_bytes());
        let site = Site {
            region: tile,
            ..self.site_of(&mask, self.scale)
        };
        self.internal(
            "mask_finish",
            crate::internal::mask_finish,
            &mask,
            site,
            &u,
            &[Res::Tex(&out.view)],
            out.size,
        )?;
        Ok(Frm {
            img: out,
            frame: mask.frame,
            origin: tile.origin(),
        })
    }

    /// Collects the geometry that runs after mask stack `id`, in order (inside the stacks
    /// that hold it first), and whether its mask is inverted.
    fn geometry_above(
        &self,
        entries: &'a [StackEntry],
        id: InstanceId,
        invert: &mut bool,
        out: &mut Vec<&'a Instance>,
    ) -> Result<()> {
        let Some(i) = mask_index(entries, id) else {
            return Ok(());
        };
        if let StackEntry::Masked(m) = &entries[i] {
            if m.id == id {
                *invert = m.mask.invert;
            } else {
                self.geometry_above(&m.entries, id, invert, out)?;
            }
        }
        for e in &entries[i + 1..] {
            if let StackEntry::Tool(t) = e
                && t.enabled
            {
                let def = self.eng.def(t)?;
                if def.is_geometry() && !t.is_identity(&def) {
                    out.push(t);
                }
            }
        }
        Ok(())
    }

    /// Key of `e`'s result on an input with key `k`, apart from the region it produces.
    fn entry_key(&self, k: u64, e: &StackEntry) -> u64 {
        mix(mix(k, e.render_key()), self.probe_hash(e))
    }

    fn cache_put(&self, key: u64, f: &Frm) {
        let bytes = img_bytes(&f.img);
        self.eng
            .cache
            .lock()
            .unwrap()
            .put(key, (f.img.clone(), f.frame.pt, f.origin), bytes);
    }

    /// Runs a ministack's entries.
    fn stack(&mut self, entries: &[StackEntry], img: Frm, input_key: Option<u64>) -> Result<Flow> {
        self.stack_indexed(entries, 0, img, None, input_key, false)
    }

    /// Runs `entries[start..]` on `img`. At the top level, geometry produces the region
    /// the backward pass asked for and `keys[i]` caches the result after entry i.
    /// `input_key` identifies the image before `entries[0]`.
    fn stack_indexed(
        &mut self,
        entries: &[StackEntry],
        start: usize,
        mut img: Frm,
        keys: Option<&[u64]>,
        input_key: Option<u64>,
        top: bool,
    ) -> Result<Flow> {
        let n = entries.len();
        let mut i = start;
        let fuse = self.plain_steps();
        // From the live instance's top-level entry up, results change each gesture step.
        let live_at = match (top, self.live) {
            (true, Some(id)) => entries.iter().position(|e| entry_holds(e, id)),
            _ => None,
        };
        while i < n {
            if top && self.stale.is_some_and(|stale| stale()) {
                return Err(crate::engine::EngineError::Abandoned);
            }
            let first = i;
            let before = img.img.tex.clone();
            match &entries[i] {
                StackEntry::Tool(inst) if !inst.enabled => i += 1,
                StackEntry::Tool(inst) => {
                    if self.stop == Some(Stop::Before(inst.id)) {
                        return Ok(Flow::Stopped(img));
                    }
                    let def = self.eng.def(inst)?;
                    if inst.is_identity(&def) {
                        // Untouched: no dispatch.
                        i += 1;
                    } else {
                        if is_pixel_run(&def, inst) {
                            let mut group = vec![inst];
                            i += 1;
                            while fuse && i < n && group.len() < 8 {
                                match &entries[i] {
                                    StackEntry::Tool(t) if !t.enabled => i += 1,
                                    StackEntry::Tool(t) => {
                                        let d = self.eng.def(t)?;
                                        if t.is_identity(&d) {
                                            i += 1;
                                        } else if is_pixel_run(&d, t) {
                                            group.push(t);
                                            i += 1;
                                        } else {
                                            break;
                                        }
                                    }
                                    _ => break,
                                }
                            }
                            let out = self.run_pixel(&group, &img, false, false, self.scale)?;
                            img = Frm { img: out, ..img };
                        } else {
                            match &def.kind {
                                ToolKind::Geometry(_) => {
                                    let mut group = vec![inst];
                                    let mut last_idx = i;
                                    i += 1;
                                    while fuse && i < n {
                                        match &entries[i] {
                                            StackEntry::Tool(t) if !t.enabled => i += 1,
                                            StackEntry::Tool(t) => {
                                                let d = self.eng.def(t)?;
                                                if t.is_identity(&d) {
                                                    i += 1;
                                                } else if d.is_geometry() {
                                                    group.push(t);
                                                    last_idx = i;
                                                    i += 1;
                                                } else {
                                                    break;
                                                }
                                            }
                                            _ => break,
                                        }
                                    }
                                    let Some(last) = group.last() else {
                                        return Err(crate::engine::EngineError::Other(
                                            "empty geometry group".into(),
                                        ));
                                    };
                                    let out_frame = self.plan.frames_out[&last.id];
                                    let out_region = match (&self.reqs, top) {
                                        (Some(r), true) => r.need_out[last_idx],
                                        _ => img.region(), // local warps inside ministacks keep the tile
                                    };
                                    img = self.run_geometry(&group, &img, out_frame, out_region)?;
                                }
                                ToolKind::Filter(_) => {
                                    img = self.run_filter_tool(inst, &img)?;
                                    i += 1;
                                }
                                ToolKind::Pixel { .. } => unreachable!(),
                                ToolKind::MaskModifier(_) | ToolKind::Demosaic(_) => {
                                    return Err(crate::engine::EngineError::Other(format!(
                                        "`{}` cannot run in the normal stack",
                                        def.id
                                    )));
                                }
                            }
                        }
                    }
                    if self.stop == Some(Stop::After(inst.id)) {
                        return Ok(Flow::Stopped(img));
                    }
                }
                StackEntry::Masked(ms) if !ms.enabled && !asks_mask_in(self.stop, ms) => i += 1,
                StackEntry::Masked(ms) => {
                    let key = match keys {
                        Some(k) if i > 0 => Some(k[i - 1]),
                        _ => input_key.map(|k| {
                            let before = &entries[..i];
                            before.iter().fold(k, |k, e| self.entry_key(k, e))
                        }),
                    };
                    match self.run_mask_stack(ms, &img, key)? {
                        Flow::Done(f) => img = f,
                        stopped => return Ok(stopped),
                    }
                    i += 1;
                }
            }
            // Cache the prefix this step produced. A step that left the image alone
            // (disabled, identity or no-op entries) stores nothing: the same texture
            // would be counted against the budget twice, and `run`'s lookup already
            // falls back to the earlier key (or the base).
            if let Some(keys) = keys
                && i > first
                && img.img.tex != before
                && live_at.is_none_or(|at| i - 1 < at)
            {
                self.cache_put(keys[i - 1], &img);
            }
        }
        Ok(Flow::Done(img))
    }
}

/// Whether top-level entry `e` is instance `id` or holds it (a mask stack's entry or layer).
fn entry_holds(e: &StackEntry, id: InstanceId) -> bool {
    match e {
        StackEntry::Tool(i) => i.id == id,
        StackEntry::Masked(m) => {
            m.id == id
                || m.mask.layers.iter().any(|l| l.source.id == id)
                || m.entries.iter().any(|e| entry_holds(e, id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_bound_sampling_rejects_a_single_nan_sample() {
        let ctx = Ctx::new(1.0, Size::new(100, 100), Rect::from_size(1.0, 1.0));
        let r = Region::new(0, 0, 100, 100);
        let fout = Frame { pt: [1.0, 1.0] };
        // One boundary sample (i = 1, on the top edge) maps to NaN; every other sample is
        // finite. `f32::min`/`max` would ignore it, but the whole input must be read.
        let inv: MapFn = Arc::new(|_, _, p| {
            if (p.x - 0.125).abs() < 1e-4 && p.y.abs() < 1e-6 {
                Pt::new(f32::NAN, 0.0)
            } else {
                p
            }
        });
        assert_eq!(
            mapped_bounds(&inv, &Params::default(), &ctx, r, fout, 100.0, 1e6),
            None
        );
        // A finite map still returns its bounds (the far edges sit just inside the frame,
        // as the shader clamps them).
        let identity: MapFn = Arc::new(|_, _, p| p);
        let b = mapped_bounds(&identity, &Params::default(), &ctx, r, fout, 100.0, 1e6)
            .expect("finite bounds");
        let want = [0.0, 0.0, 100.0, 100.0];
        assert!(
            b.iter().zip(want).all(|(v, w)| (v - w).abs() < 1e-3),
            "{b:?}"
        );
    }

    #[test]
    fn proxy_scale_is_the_largest_within_both_limits() {
        let size = Size::new(8192, 6144);
        const CAP: u64 = 128 << 20;
        assert_eq!(largest_proxy_scale(size, 0.5, 16384, CAP), 0.5);
        // The texture limit, and then the byte cap, is the tighter one.
        for max_side in [4096, 16384] {
            let s = largest_proxy_scale(size, 0.9, max_side, CAP);
            assert!(s < 0.9 && proxy_fits(size, s, max_side, CAP));
            assert!(!proxy_fits(size, s + 1.0 / 8192.0, max_side, CAP), "{s}");
        }
        assert_eq!(largest_proxy_scale(size, 0.9, 4096, CAP), 0.5);
        // A smaller cap (Android's 64 MB cache budget) lowers it.
        let s = largest_proxy_scale(size, 0.5, 16384, 64 << 20);
        assert!(s < 0.5 && proxy_fits(size, s, 16384, 64 << 20), "{s}");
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
        // Final frame (scale == develop): any proxy at least as fine.
        assert!(proxy_reusable(0.5, 0.3, 0.3));
        assert!(!proxy_reusable(0.25, 0.3, 0.3));
        // Interactive frame: a proxy down to half the frame's own density.
        assert!(proxy_reusable(0.25, 0.4, 0.8));
        assert!(!proxy_reusable(0.19, 0.4, 0.8));
    }

    #[test]
    fn a_proxy_more_than_a_step_denser_is_replaced() {
        // One step (√2) above the 0.25 step is kept; two steps are not.
        assert!(!proxy_too_dense(0.25, 0.2));
        assert!(!proxy_too_dense(0.5f32.powf(1.5), 0.2));
        assert!(proxy_too_dense(0.5, 0.2));
        assert!(proxy_too_dense(1.0, 0.3));
    }
}
