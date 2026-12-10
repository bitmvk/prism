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

pub(crate) const ALIGN: i32 = 8;
const GEOMETRY_MARGIN: i32 = 3;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Frame {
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

pub(crate) fn sees_captured_frame(def: &crate::tool::ToolDef) -> bool {
    def.input == crate::tool::InputKind::Mosaic || matches!(def.kind, ToolKind::Demosaic(_))
}

pub(crate) fn source_frame(size: Size) -> Frame {
    let l = size.long_edge() as f32;
    Frame {
        pt: [size.w as f32 / l, size.h as f32 / l],
    }
}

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
    pub uniforms: HashMap<InstanceId, Vec<u8>>,
    pub frames: HashMap<InstanceId, Frame>,
    pub frames_out: HashMap<InstanceId, Frame>,
    pub probes: HashMap<InstanceId, PlannedProbe>,
    pub final_frame: Frame,
    pub res: Resources,
    pub tool_data: crate::tool::ToolData,
    pub warp: Option<Arc<crate::io::LensWarp>>,
}

pub(crate) struct PlannedProbe {
    pub value: Arc<ProbeValue>,
    pub hash: u64,
    tex: OnceLock<Img>,
}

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
    pub no_probe_data: Img,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Stop {
    Before(InstanceId),
    After(InstanceId),
    MaskOf(InstanceId),
}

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

#[derive(Clone)]
pub(crate) struct LayerRaster {
    img: Img,
    dabs: Arc<[[f32; DAB_LEN]]>,
}

#[derive(Clone)]
pub(crate) struct RangeInput {
    pub img: Img,
    pub frame: Frame,
    pub scale: f32,
    pub key: u64,
}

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

pub(crate) fn holds_mask(ms: &MaskStack, id: InstanceId) -> bool {
    ms.id == id || mask_index(&ms.entries, id).is_some()
}

pub(crate) fn mask_index(entries: &[StackEntry], id: InstanceId) -> Option<usize> {
    entries
        .iter()
        .position(|e| matches!(e, StackEntry::Masked(m) if holds_mask(m, id)))
}

pub(crate) fn asks_mask_in(stop: Option<Stop>, ms: &MaskStack) -> bool {
    matches!(stop, Some(Stop::MaskOf(id)) if holds_mask(ms, id))
}

fn local_warps_inside_ministacks_keep_the_tile(tile: Region) -> Region {
    tile
}

const DAB_CHUNK: usize = 64;

const DAB_QUEUE_BYTES: u64 = 64 << 20;

fn dab_chunk(dabs: &[[f32; DAB_LEN]]) -> usize {
    dabs.windows(2)
        .take(DAB_CHUNK - 1)
        .take_while(|w| {
            let at = |d: &[f32; DAB_LEN]| Pt::new(d[0], d[1]);
            const RADIUS_FLOOR_SO_TINY_DABS_STILL_SHARE_A_RUN: f32 = 1e-4;
            at(&w[0]).dist(at(&w[1])) <= w[0][2].max(RADIUS_FLOOR_SO_TINY_DABS_STILL_SHARE_A_RUN)
        })
        .count()
        + 1
}

fn dab_bounds(dabs: &[[f32; DAB_LEN]], k: f32) -> Region {
    const SATURATE_FAR_OFF_FRAME_DABS_INSTEAD_OF_OVERFLOWING: f32 = 1e7;
    let px = |v: f32| {
        (v * k).clamp(
            -SATURATE_FAR_OFF_FRAME_DABS_INSTEAD_OF_OVERFLOWING,
            SATURATE_FAR_OFF_FRAME_DABS_INSTEAD_OF_OVERFLOWING,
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
struct Site {
    frame: Frame,
    scale: f32,
    region: Region,
    probe: Option<InstanceId>,
}

pub(crate) struct Reqs {
    need_out: Vec<Region>,
    base: Region,
    source: Region,
    pub max_dim: i32,
}

pub(crate) fn img_bytes(img: &Img) -> u64 {
    let bpp = match img.format() {
        wgpu::TextureFormat::Rgba32Float => 16,
        wgpu::TextureFormat::Rgba16Float => 8,
        _ => 4,
    };
    img.size.w as u64 * img.size.h as u64 * bpp
}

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
            let pos_with_the_geometry_shaders_edge_clamp = Pt::new(
                (px / k).min(fout.pt[0] - 1e-6),
                (py / k).min(fout.pt[1] - 1e-6),
            );
            let q = inv(params, ctx, pos_with_the_geometry_shaders_edge_clamp);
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
        let mut steps_nearest_and_radius_crossings: Vec<f32> = (0..=N).map(|i| i as f32 / N as f32).collect();
        if len2 > 0.0 {
            let t0 = ((c[0] - a[0]) * d[0] + (c[1] - a[1]) * d[1]) / len2;
            steps_nearest_and_radius_crossings.push(t0.clamp(0.0, 1.0));
            let foot = [a[0] + t0 * d[0] - c[0], a[1] + t0 * d[1] - c[1]];
            let h2 = foot[0] * foot[0] + foot[1] * foot[1];
            for k in &knots {
                let along = k * k - h2;
                if along >= 0.0 {
                    let dt = along.sqrt() / len2.sqrt();
                    steps_nearest_and_radius_crossings.extend(
                        [t0 - dt, t0 + dt]
                            .into_iter()
                            .filter(|t| (0.0..=1.0).contains(t)),
                    );
                }
            }
        }
        steps_nearest_and_radius_crossings.sort_by(f32::total_cmp);
        for plane in 0..3 {
            let mut prev: Option<[f32; 2]> = None;
            for &t in &steps_nearest_and_radius_crossings {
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
    pub scale: f32,
    pub proxy_scale: f32,
    use_proxy: bool,
    is_binned: bool,
    pub plan: Plan,
    pub core: CoreRes,
    pub stop: Option<Stop>,
    pub stats: RenderStats,
    pub long_edge: f32,
    pub caching: bool,
    pub stale: Option<&'a (dyn Fn() -> bool + Sync)>,
    pub live: Option<InstanceId>,
    reqs: Option<Reqs>,
    range_inputs: HashMap<InstanceId, RangeInput>,
    range_masks: HashMap<InstanceId, Img>,
    range_scratch: HashMap<(u32, u32), (Img, Img)>,
    base_override: Option<(Img, f32)>,
    canonical: OnceLock<Arc<SourceImage>>,
}

fn proxy_fits(size: Size, scale: f32, max_side: u32, cap: u64) -> bool {
    let full = padded(source_frame(size).px(size.long_edge() as f32, scale));
    full.w.max(full.h) as u32 <= max_side && full.w as u64 * full.h as u64 * 8 <= cap
}

fn largest_proxy_scale(size: Size, want: f32, max_side: u32, cap: u64) -> f32 {
    if proxy_fits(size, want, max_side, cap) {
        return want;
    }
    let long = size.long_edge() as f32;
    let area = size.w as f32 * size.h as f32;
    let by_bytes = ((cap / 8) as f32 / area).sqrt() * long;
    let just_above_what_the_byte_cap_allows_unpadded = (want * long).min(by_bytes + 1.0).min(max_side as f32) as u32;
    (1..=just_above_what_the_byte_cap_allows_unpadded)
        .rev()
        .map(|px| px as f32 / long)
        .find(|&s| proxy_fits(size, s, max_side, cap))
        .unwrap_or(SCALE_BELOW_EVERY_RENDER_SO_THE_PROXY_STAYS_UNUSED)
}

const PROXY_UPSAMPLE_MIN: f32 = 0.5;

const SCALE_BELOW_EVERY_RENDER_SO_THE_PROXY_STAYS_UNUSED: f32 = 0.0;

pub(crate) fn proxy_step(scale: f32) -> f32 {
    if !(scale > 0.0 && scale.is_finite()) {
        return scale;
    }
    const EXACT_STEPS_LIKE_0_25_DO_NOT_ROUND_UP: f32 = 1e-4;
    let k = (2.0 * scale.log2() - EXACT_STEPS_LIKE_0_25_DO_NOT_ROUND_UP).ceil();
    2f32.powf(k * 0.5).min(1.0)
}

fn proxy_reusable(cached: f32, scale: f32, develop: f32) -> bool {
    cached >= develop || (scale < develop && cached >= scale * PROXY_UPSAMPLE_MIN)
}

fn proxy_too_dense(cached: f32, develop: f32) -> bool {
    cached > proxy_step(develop) * std::f32::consts::SQRT_2 * 1.001
}

pub(crate) fn proxy_content_key(src: &SourceImage, rec: &EditRecord, data_gen: u64) -> u64 {
    let content_ignoring_instance_id = |i: &Instance| {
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
            .fold(content_ignoring_instance_id(&r.demosaic), |h, t| mix(h, content_ignoring_instance_id(t)))
    });
    mix(
        mix(src.content_hash, hash_of(&(src.size, src.proxy_bin_factor(), data_gen))),
        mix(hash_of(&rec.working), raw),
    )
}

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
    #[allow(
        clippy::too_many_arguments,
        reason = "private plumbing: source, scales, plan, stop"
    )]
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
            let content = proxy_content_key(&src, rec, plan.tool_data.generation());
            let cached = eng
                .proxy
                .lock()
                .unwrap()
                .get(&(src.id.0.clone(), is_binned))
                .filter(|e| e.content_key == content)
                .map(|e| e.scale)
                .filter(|&c| proxy_reusable(c, scale, proxy_scale));
            let built_on_a_shared_density_step = largest_proxy_scale(src.size, proxy_step(proxy_scale), max_side, cap);
            match cached {
                Some(c) if !(proxy_too_dense(c, proxy_scale) && built_on_a_shared_density_step >= scale) => {
                    proxy_scale = c;
                    use_proxy = true;
                }
                _ if built_on_a_shared_density_step >= scale => {
                    proxy_scale = built_on_a_shared_density_step;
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

    pub(crate) fn set_base(&mut self, img: Img, scale: f32) {
        self.base_override = Some((img, scale));
    }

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
            scale: self.src.scale_for_full_res_source_px(scale),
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
        let beyond_this_a_near_horizon_map_reads_the_whole_input = 64.0 * (bound.w.max(bound.h) as f32).max(1.0);
        let Some([x0, y0, x1, y1]) = mapped_bounds(
            inv,
            &inst.params,
            &ctx,
            r,
            fout,
            k,
            beyond_this_a_near_horizon_map_reads_the_whole_input,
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
                    .source(self.rec)
                    .unwrap_or_else(|_| self.src.clone())
            })
            .clone()
    }

    fn analysis_scale_for(&self, canon: &SourceImage) -> f32 {
        (RANGE_ANALYSIS_LONG_EDGE / canon.size.long_edge().max(1) as f32).min(1.0)
    }

    fn render_per_canonical(&self, canon: &SourceImage) -> f32 {
        self.scale * self.src.size.long_edge() as f32 / canon.size.long_edge().max(1) as f32
    }

    fn range_guided(&self) -> bool {
        let canon = self.canonical();
        self.render_per_canonical(&canon) > self.analysis_scale_for(&canon)
    }

    fn range_ratio(&self) -> f32 {
        let canon = self.canonical();
        self.analysis_scale_for(&canon) / self.render_per_canonical(&canon).max(1e-6)
    }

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
                let two_chained_box_means_of_the_moments_reach_2r = 2 * radius;
                need = need.union(r.expand(two_chained_box_means_of_the_moments_reach_2r));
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

    fn plain_steps(&self) -> bool {
        matches!(self.stop, None | Some(Stop::MaskOf(_)))
    }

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
        let skip_identity_tools_and_noop_ministacks_whose_mask_no_stop_asks = !full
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
        let need = if full || !enabled || skip_identity_tools_and_noop_ministacks_whose_mask_no_stop_asks {
            if full { bound } else { r }
        } else {
            match e {
                StackEntry::Tool(inst) => {
                    let def = self.eng.def(inst)?;
                    let whole_frame_fits_one_develop_region = whole && bound.w.max(bound.h) <= self.eng.max_tile() as i32;
                    match &def.kind {
                        ToolKind::Geometry(_) if whole_frame_fits_one_develop_region => bound,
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

    pub fn requirements(&self, out: Region, full: bool) -> Result<Reqs> {
        let final_bound = self.padded_px(self.plan.final_frame, self.scale);
        let mut r = if full {
            final_bound
        } else {
            out.fit(final_bound)
        };
        let geometry_reads_whole_input_so_a_cached_proxy_stack_is_crop_independent =
            self.caching && self.proxy_mode() && r == final_bound;
        let mut max = r.w.max(r.h);
        let entries = &self.rec.stack;
        let mut need_out = vec![r; entries.len()];
        for i in (0..entries.len()).rev() {
            need_out[i] = r;
            r = self.back_entry(
                &entries[i],
                r,
                full,
                geometry_reads_whole_input_so_a_cached_proxy_stack_is_crop_independent,
                &mut max,
            )?;
        }
        let base = r;
        let source = self.source_region_at(base, self.scale)?;
        let source_develops_per_tile_rather_than_once_into_the_proxy = !self.proxy_mode();
        if source_develops_per_tile_rather_than_once_into_the_proxy {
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
        self.use_proxy && self.caching
    }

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
            let size = [self.src.size.w as f32, self.src.size.h as f32];
            let q = warped_bounds(w, size, b);
            let clamp = |v: f32, hi: f32| v.clamp(0.0, (hi - 1.0).max(0.0));
            let (x0, y0) = (clamp(q[0], size[0]), clamp(q[1], size[1]));
            let never_empty_so_an_all_blank_tile_still_reads_one = [
                x0,
                y0,
                q[2].clamp(x0 + 1.0, size[0]),
                q[3].clamp(y0 + 1.0, size[1]),
            ];
            b = never_empty_so_an_all_blank_tile_still_reads_one;
            let n = crate::warp::SAMPLES;
            let max_footprint_half_extent_k_plus_r_dk_per_inv = (0..3)
                .flat_map(|p| (1..n).map(move |i| (p, i)))
                .map(|(p, i)| {
                    let (r0, r1) = ((i - 1) as f32 / (n - 1) as f32, i as f32 / (n - 1) as f32);
                    let (k0, k1) = (w.ratio(p, r0), w.ratio(p, r1));
                    k0.max(k1) + r1 * ((k1 - k0) / (r1 - r0)).abs()
                })
                .fold(1.0f32, f32::max);
            const CATMULL_ROM_REACH_PX: i32 = 2;
            halo += CATMULL_ROM_REACH_PX + (max_footprint_half_extent_k_plus_r_dk_per_inv * inv[0].max(inv[1])).ceil() as i32;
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

    fn globals(&self, site: Site, input_origin: [i32; 2], grid: Size) -> wgpu::Buffer {
        let to = self.rec.working.to_xyz();
        let from = to.inverse().unwrap();
        const FULL_FRAME_DIAGONAL_MM: f32 = 43.266_615;
        let focal_per_sensor_diagonal = self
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
        let full_res_source_px_to_proxy_px = self.src.scale_for_full_res_source_px(site.scale);
        b[152..156].copy_from_slice(&full_res_source_px_to_proxy_px.to_le_bytes());
        if let SourcePixels::Mosaic(m) = &self.src.pixels {
            b[144..152].copy_from_slice(bytemuck::cast_slice(&[m.cfa.width, m.cfa.height]));
            let colors: Vec<u32> = m.cfa.colors.iter().map(|&c| c as u32).collect();
            b[160..160 + 4 * colors.len()].copy_from_slice(bytemuck::cast_slice(&colors));
        }
        let probe = site.probe.and_then(|id| self.plan.probes.get(&id));
        let (stat, len) = probe.map_or(([0.0; 4], 0), |p| (p.value.stat, p.value.data.len()));
        b[156..160].copy_from_slice(&(len as u32).to_le_bytes());
        b[416..432].copy_from_slice(bytemuck::cast_slice(&stat));
        b[432..436].copy_from_slice(&focal_per_sensor_diagonal.to_le_bytes());
        let already_balanced_without_an_as_shot_white = Cct::NEUTRAL;
        let as_shot = self.src.as_shot.unwrap_or(already_balanced_without_an_as_shot_white);
        b[440..448].copy_from_slice(bytemuck::cast_slice(&[
            as_shot.kelvin as f32,
            as_shot.tint as f32,
        ]));
        uniform(self.gpu(), &b)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "private plumbing: bind groups + placement"
    )]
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
        if mosaic && let [raw_block_tools_run_alone_so_read_their_own_probe] = tools {
            site.probe = Some(raw_block_tools_run_alone_so_read_their_own_probe.id);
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

        let others: Vec<_> = inst.params.0.iter().filter(|(k, _)| *k != param).collect();
        let raster_key_without_dabs_or_image = mix(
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
            .then(|| self.eng.mask_layers.lock_ok().get(&raster_key_without_dabs_or_image))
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
        let mut queued_chunk_textures_alive_until_gpu_done = 0u64;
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
                queued_chunk_textures_alive_until_gpu_done += img_bytes(&out);
                if queued_chunk_textures_alive_until_gpu_done > DAB_QUEUE_BYTES {
                    self.gpu().wait()?;
                    queued_chunk_textures_alive_until_gpu_done = 0;
                }
            }
            done += n;
        }
        if self.caching {
            self.layer_put(raster_key_without_dabs_or_image, &acc, dabs);
        }
        Ok(acc)
    }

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

    fn range_layer_mask(
        &mut self,
        ms: &MaskStack,
        inst: &Instance,
        input: &RangeInput,
    ) -> Result<Img> {
        let key = mix(input.key, inst.render_key());
        let mut analysis_scale_executor_planning_the_layers_uniforms = self.eng.executor_with_data(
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
        let mask = analysis_scale_executor_planning_the_layers_uniforms.run_pixel(&[inst], &frm, false, true, input.scale)?;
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

    fn range_mask(&mut self, ms: &MaskStack, inst: &Instance, guide: &Frm) -> Result<Img> {
        let (input_key, frame, scale) = self.range_input_parts(ms)?;
        let canon = self.canonical();
        let render = self.render_per_canonical(&canon);
        let analysis_key = mix(input_key, inst.render_key());
        let mask_keyed_without_input_so_an_evicted_input_needs_no_redevelop = if let Some(m) =
            self.range_masks.get(&inst.id).cloned() {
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
        let mask = mask_keyed_without_input_so_an_evicted_input_needs_no_redevelop;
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
            let contributes_nothing_as_if_absent = layer.source.is_identity(&def);
            if contributes_nothing_as_if_absent {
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

    fn run_mask_stack(
        &mut self,
        ms: &MaskStack,
        input: &Frm,
        input_key: Option<u64>,
    ) -> Result<Flow> {
        if self.stop == Some(Stop::Before(ms.id)) {
            return Ok(Flow::Stopped(input.clone()));
        }
        let asked = asks_mask_in(self.stop, ms);
        let mix_of_noop_entries_is_exactly_the_input =
            self.plain_steps() && self.entries_noop(&ms.entries)?;
        if mix_of_noop_entries_is_exactly_the_input && !asked {
            return Ok(Flow::Done(input.clone()));
        }
        let asked_mask_is_nested_so_its_input_ignores_this_mask =
            asked && self.stop != Some(Stop::MaskOf(ms.id));
        if asked_mask_is_nested_so_its_input_ignores_this_mask {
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

    fn upload_source(&self, region: Region) -> Img {
        let src = &self.src;
        let size_keeps_proxied_raw_and_full_res_export_apart = src.size;
        let key = (
            src.id.0.clone(),
            mix(
                src.content_hash,
                hash_of(&(size_keeps_proxied_raw_and_full_res_export_apart, region)),
            ),
        );
        if let Some(i) = self.eng.uploads.lock_ok().get(&key) {
            return i;
        }
        let (w, sw) = (region.w as usize, src.size.w as usize);
        let rows = (region.y as usize..region.y1() as usize).map(|y| y * sw + region.x as usize);
        let rgba_texels_with_mosaic_in_r: Vec<[f32; 4]> = match (&src.original, &src.pixels) {
            (Some(Original::FullRes(proxied_raw_export_develops_per_tile)), _) => {
                proxied_raw_export_develops_per_tile.texels(
                region.x as usize..region.x1() as usize,
                region.y as usize..region.y1() as usize,
                )
            }
            (_, SourcePixels::Rgb(d)) => rows.flat_map(|i| d[i..i + w].iter().copied()).collect(),
            (_, SourcePixels::Mosaic(m)) => rows
                .flat_map(|i| m.data[i..i + w].iter().map(|&v| [v, 0.0, 0.0, 1.0]))
                .collect(),
        };
        let (format, label) = match &src.pixels {
            SourcePixels::Rgb(_) => (wgpu::TextureFormat::Rgba32Float, "source"),
            SourcePixels::Mosaic(_) => (wgpu::TextureFormat::R32Float, "mosaic"),
        };
        let img = Img::upload(self.gpu(), region.size(), format, &rgba_texels_with_mosaic_in_r, label);
        let bytes = img_bytes(&img);
        self.eng
            .uploads
            .lock()
            .unwrap()
            .put(key, img.clone(), bytes);
        img
    }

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
            Some(lens_warp_rides_on_the_same_resample) => {
                let w = lens_warp_rides_on_the_same_resample;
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
        const DEVELOPED_DIRECTLY: u32 = 0;
        let f16_proxy_base_differs_from_a_direct_develop = if self.proxy_mode() {
            self.proxy_scale.to_bits()
        } else {
            DEVELOPED_DIRECTLY
        };
        let a = mix(a, f16_proxy_base_differs_from_a_direct_develop as u64);
        let b = mix(hash_of(&self.rec.working), raw);
        mix(mix(a, b), mix(hash_of(&reqs.base), hash_of(&reqs.source)))
    }

    pub(crate) fn proxy_key(&self) -> u64 {
        mix(
            proxy_content_key(&self.src, self.rec, self.plan.tool_data.generation()),
            self.proxy_scale.to_bits() as u64,
        )
    }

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
        let current_locked_before_proxy_like_set_tool_data_so_no_stale_insert =
            self.eng.tool_data.lock_ok();
        let current = current_locked_before_proxy_like_set_tool_data_so_no_stale_insert;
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
            let full_quality_proxy_landed = !self.is_binned;
            if full_quality_proxy_landed {
                let stage_2_binned = true;
                map.remove(&(id, stage_2_binned));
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

    pub fn run(&mut self, out: Region, full: bool) -> Result<Flow> {
        let reqs = self.requirements(out, full)?;
        let entries = &self.rec.stack;
        let base_key = self.base_key(&reqs);
        let mut keys_of_everything_below_and_the_produced_region = Vec::with_capacity(entries.len());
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
            keys_of_everything_below_and_the_produced_region.push(k);
        }
        let caching = self.plain_steps() && self.caching;
        let results_below_the_asked_mask_stack = match self.stop {
            Some(Stop::MaskOf(id)) => mask_index(entries, id).unwrap_or(entries.len()),
            _ => entries.len(),
        };
        let use_proxy = self.proxy_mode();
        let mut start = 0;
        let mut img = None;
        if caching {
            let mut cache = self.eng.cache.lock_ok();
            let hit = (0..results_below_the_asked_mask_stack).rev().find_map(|i| {
                self.stats.cache_queries += 1;
                cache.get(&keys_of_everything_below_and_the_produced_region[i]).map(|(t, pt, o)| {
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
                let proxy_already_holds_the_base_so_a_copy_only_adds_lru_pressure = use_proxy;
                if caching && !proxy_already_holds_the_base_so_a_copy_only_adds_lru_pressure {
                    self.cache_put(base_key, &b);
                }
                b
            }
        };
        let keys = caching.then_some(keys_of_everything_below_and_the_produced_region);
        let input_key = caching.then_some(base_key);
        self.stack_indexed(entries, start, img, keys.as_deref(), input_key, true)
    }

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
            let top = self.rec.stack.iter().position(|e| e.id() == last.id);
            let region = match (top, &self.reqs) {
                (Some(i), Some(r)) => r.need_out[i],
                _ => local_warps_inside_ministacks_keep_the_tile(mask.region()),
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

    fn stack(&mut self, entries: &[StackEntry], img: Frm, input_key: Option<u64>) -> Result<Flow> {
        self.stack_indexed(entries, 0, img, None, input_key, false)
    }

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
        let live_at_and_above_results_change_each_gesture_step = match (top, self.live) {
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
                    let untouched_so_no_dispatch = inst.is_identity(&def);
                    if untouched_so_no_dispatch {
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
                                        _ => local_warps_inside_ministacks_keep_the_tile(img.region()),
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
            let changed_so_no_texture_is_counted_twice = img.img.tex != before;
            if let Some(keys) = keys
                && i > first
                && changed_so_no_texture_is_counted_twice
                && live_at_and_above_results_change_each_gesture_step.is_none_or(|at| i - 1 < at)
            {
                self.cache_put(keys[i - 1], &img);
            }
        }
        Ok(Flow::Done(img))
    }
}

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
        let nan_only_at_top_edge_sample_1_which_f32_min_max_would_ignore: MapFn = Arc::new(|_, _, p| {
            if (p.x - 0.125).abs() < 1e-4 && p.y.abs() < 1e-6 {
                Pt::new(f32::NAN, 0.0)
            } else {
                p
            }
        });
        assert_eq!(
            mapped_bounds(
                &nan_only_at_top_edge_sample_1_which_f32_min_max_would_ignore,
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
        for max_side_then_byte_cap_is_tighter in [4096, 16384] {
            let max_side = max_side_then_byte_cap_is_tighter;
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
