use crate::util::LockExt;
use crate::color::{OutputTarget, PQ_SIGNAL_ONE_NITS, SDR_WHITE_NITS, TransferFn, WorkingSpace, rgb_matrix};
use crate::export::{ExportDepth, ExportImage, ExportPixels, ExportSize, Sharpening};
use crate::edit::{
    Combine, EditRecord, Instance, InstanceId, Mask, MaskLayer, Node, RawBlock, Role, Slot,
    SourceId, SourceRef, StackEntry, index_holding, index_holding_mask,
};
use crate::exec::{
    CoreRes, EngineConstants, Exec, Flow, LutVolume, Switches, UnitKey, Frame, Frm, Plan, PlannedProbe, Region, Stop,
    asks_mask_in, source_frame, through_mask,
};
use crate::geom::{Pt, Rect, Size, solve_inverse};
use crate::gpu::{
    GpuContext, GpuCounts, GpuError, GpuSuspect, Img, InFlight, PipelineCache, Res, bind_group,
    read_texture, storage, uniform,
};
use crate::io::{Cfa, EditStore, IoError, SourceImage, SourceIo, SourcePixels};
use crate::params::{BlobRef, ParamValue, Params};
use crate::raw::Original;
use crate::registry::{BITMAP_MASK, Registry};
use crate::tool::{
    Advisory, BakeCtx, Blob, BlobData, CpuImage, Ctx, FrameProbe, HandleShape, InputKind, ProbeCtx,
    ProbeValue, ToolData, ToolDef, ToolId, ToolKind, ToolOutput,
};
use crate::resolve::{Resolved, Skip, SkipRule, Skipped};
use crate::cache::{AtlasKey, Caches, DataKey, DevelopInputs, Hold, Key, LutKey, ProbeInputKey, ProbeStatKey};
pub use crate::cache::{DESKTOP_CACHE_TOTAL, PHONE_CACHE_TOTAL};
use crate::plan::{Layout, Uniforms};
use crate::render::{Purpose, Render, RenderCtx, Rgb8, Rgb16};
use crate::internal::EncodeParams;
use crate::wgsl::assemble::Unit;
use crate::wgsl::block::{GpuBlock, WgslEnum};
use crate::wgsl::globals::CoreGlobals;
use crate::wgsl::{
    ATLAS_WIDTH, LUT_SIZE, LUT_TEXELS, Resources, ShaderError,
};
use crate::util::ContentHash;
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Io(#[from] IoError),
    #[error(transparent)]
    Record(#[from] crate::edit::RecordError),
    #[error(transparent)]
    Gpu(#[from] GpuError),
    #[error("shader: {0}")]
    Shader(#[from] ShaderError),
    #[error("edit record is invalid:\n{}", .0.iter().map(|i| format!("  {i:?}")).collect::<Vec<_>>().join("\n"))]
    Invalid(Vec<Issue>),
    #[error("unknown source `{0}`; open it first")]
    UnknownSource(String),
    #[error("unknown tool `{0}`")]
    UnknownTool(String),
    #[error("unknown instance {0:?}")]
    UnknownInstance(InstanceId),
    #[error(transparent)]
    Param(#[from] crate::params::ParamError),
    #[error("{0}")]
    Other(String),
    #[error("render abandoned: no longer wanted")]
    Abandoned,
}

pub type Result<T> = std::result::Result<T, EngineError>;

#[derive(Clone, Debug, PartialEq)]
pub enum Issue {
    Error { at: Option<InstanceId>, msg: String },
    Advisory { at: InstanceId, msg: String },
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderRequest {
    pub roi: Option<Rect>,
    pub scale: f32,
    pub proxy_scale: Option<f32>,
    pub binned: bool,
}

impl RenderRequest {
    pub fn full(scale: f32) -> Self {
        Self {
            roi: None,
            scale,
            proxy_scale: None,
            binned: false,
        }
    }

    pub fn develop_at(mut self, proxy_scale: f32) -> Self {
        self.proxy_scale = Some(proxy_scale);
        self
    }

    pub fn binned(mut self) -> Self {
        self.binned = true;
        self
    }

    pub(crate) fn develop_scale(&self) -> f32 {
        self.proxy_scale.map_or(self.scale, |p| p.max(self.scale))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RenderStats {
    pub dispatches: u32,
    pub cache_hits: u32,
    pub resamples: u32,
    pub pixel_units: u32,
    pub tiles: u32,
    pub base_micros: u64,
    pub cache_queries: u32,
    pub cache_entry_hits: u32,
}

#[cfg(feature = "test-util")]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DebugStats {
    pub cache_entries: usize,
    pub cache_bytes: u64,
    pub upload_entries: usize,
    pub upload_bytes: u64,
    pub upload_share: u64,
    pub proxy_bytes: u64,
    pub proxy_builds: u64,
    pub probe_inputs: u64,
    pub range_inputs: u64,
    pub range_masks: u64,
    pub range_guided: u64,
    pub blob_uploads: u64,
    pub source_bins: u64,
    pub units: usize,
    pub pipelines: usize,
    pub gpu: GpuCounts,
}

pub struct OutputMap {
    from_frame: [f32; 2],
    to_frame: [f32; 2],
    undo: Vec<MapStep>,
    redo: Vec<MapStep>,
}

struct MapStep {
    inverse: crate::tool::MapFn,
    forward: Option<crate::tool::MapFn>,
    params: Params,
    ctx: Ctx,
}

impl OutputMap {
    pub fn is_identity(&self) -> bool {
        self.undo.is_empty() && self.redo.is_empty()
    }

    pub fn to_aspect(&self) -> f32 {
        self.to_frame[0] / self.to_frame[1]
    }

    pub fn to_from(&self, uv: [f32; 2]) -> [f32; 2] {
        let mut p = Pt::new(uv[0] * self.to_frame[0], uv[1] * self.to_frame[1]);
        for s in self.undo.iter().rev() {
            p = (s.inverse)(&s.params, &s.ctx, p);
        }
        for s in &self.redo {
            p = match &s.forward {
                Some(f) => f(&s.params, &s.ctx, p),
                None => solve_inverse(&|q| (s.inverse)(&s.params, &s.ctx, q), p),
            };
        }
        [p.x / self.from_frame[0], p.y / self.from_frame[1]]
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenHandle {
    pub id: String,
    pub shape: HandleShape,
    pub at: Pt,
}

pub use crate::export::ExportFormat;

pub(crate) struct EncodeTarget<'t> {
    pub(crate) view: &'t wgpu::TextureView,
    pub(crate) format: wgpu::TextureFormat,
    pub(crate) region: Region,
}

#[derive(Clone, Copy)]
pub(crate) struct Spaces<'s> {
    pub(crate) working: &'s WorkingSpace,
    pub(crate) output: &'s OutputTarget,
}

pub(crate) struct StoppedFrame {
    pub(crate) frame: Frame,
    pub(crate) size: Size,
    pub(crate) data: Vec<[f32; 4]>,
}

const PROBE_LONG_EDGE: f32 = 128.0;
pub(crate) const RANGE_ANALYSIS_LONG_EDGE: f32 = 2048.0;
pub(crate) const RANGE_GUIDE_RADIUS: f32 = 6.0;
pub(crate) const RANGE_GUIDE_EPS: f32 = 1e-3;


#[derive(Clone)]
struct Probe {
    key: Key<ProbeInputKey>,
    stat_key: Key<ProbeStatKey>,
    needed: bool,
}

#[derive(Clone, Copy)]
enum ProbeMode {
    Compute,
    Lookup(InstanceId),
}

#[derive(Clone, Copy)]
enum ProbeSite<'p> {
    RawTools { before: usize },
    Stack { prefix: &'p [&'p StackEntry] },
}

impl ProbeSite<'_> {
    fn raw_key(self, res: &Resolved) -> u64 {
        match self {
            ProbeSite::RawTools { before } => res.raw_key_of_first(before),
            ProbeSite::Stack { .. } => res.raw_key(),
        }
    }

    fn entries_key(self, res: &Resolved) -> u64 {
        match self {
            ProbeSite::RawTools { .. } => res.key_of_entries(std::iter::empty()),
            ProbeSite::Stack { prefix } => res.key_of_entries(prefix.iter().copied()),
        }
    }

    fn record(self, rec: &EditRecord) -> EditRecord {
        match self {
            ProbeSite::RawTools { before } => {
                let mut input = rec.with_stack(Vec::new());
                if let Some(raw) = &mut input.raw {
                    raw.tools.truncate(before);
                }
                input
            }
            ProbeSite::Stack { prefix } => rec.with_stack(prefix.iter().map(|&e| e.clone()).collect()),
        }
    }
}


struct ProbeWalk<'w, 'a, 'r> {
    ctx: &'w RenderCtx<'a>,
    res: &'w Resolved<'r>,
    src: &'w Arc<SourceImage>,
    mode: ProbeMode,
    layout: &'w Layout,
    probes: &'w mut HashMap<InstanceId, PlannedProbe>,
    probe_scale: f32,
}

struct ProbeAt<'p> {
    probe: &'p FrameProbe,
    inst: &'p Instance,
    def: &'p ToolDef,
    site: ProbeSite<'p>,
}

impl<'r> ProbeWalk<'_, '_, 'r> {
    fn collect_raw(&mut self) -> Result<()> {
        let res = self.res;
        let Some(raw) = &res.record().raw else {
            return Ok(());
        };
        for (i, inst) in raw.tools.iter().enumerate() {
            if res.noop(inst) {
                continue;
            }
            let def = res.def(inst)?;
            let Some(probe) = &def.callbacks.frame_probe else {
                continue;
            };
            let site = ProbeSite::RawTools { before: i };
            self.visit(ProbeAt { probe, inst, def, site })?;
        }
        Ok(())
    }

    fn collect(
        &mut self,
        entries: &'r [StackEntry],
        prefix: &mut Vec<&'r StackEntry>,
        stop: Option<Stop>,
    ) -> Result<bool> {
        let res = self.res;
        for e in entries {
            match e {
                StackEntry::Tool(inst) => {
                    if res.runs(inst) {
                        if stop == Some(Stop::Before(inst.id())) {
                            return Ok(true);
                        }
                        let def = res.def(inst)?;
                        if !res.noop(inst)
                            && let Some(probe) = &def.callbacks.frame_probe
                        {
                            let site = ProbeSite::Stack { prefix };
                            self.visit(ProbeAt { probe, inst, def, site })?;
                        }
                        if stop == Some(Stop::After(inst.id())) {
                            return Ok(true);
                        }
                    }
                    prefix.push(e);
                }
                StackEntry::Masked(ms) => {
                    if ms.enabled || asks_mask_in(stop, ms) {
                        if stop == Some(Stop::Before(ms.id())) || stop == Some(Stop::MaskOf(ms.id())) {
                            return Ok(true);
                        }
                        let mut inner_prefix = prefix.clone();
                        if self.collect(&ms.entries, &mut inner_prefix, stop)? {
                            return Ok(true);
                        }
                        if stop == Some(Stop::After(ms.id())) {
                            return Ok(true);
                        }
                    }
                    prefix.push(e);
                }
            }
        }
        Ok(false)
    }

    fn visit(&mut self, at: ProbeAt) -> Result<()> {
        if matches!(self.mode, ProbeMode::Lookup(id) if id != at.inst.id()) {
            return Ok(());
        }
        let ctx = self.layout.ctx_of(at.def, at.inst.id(), self.probe_scale);
        let key = Engine::probe_input_key_for_entries(
            self.src,
            self.res,
            at.site.raw_key(self.res),
            at.site.entries_key(self.res),
            self.layout.tool_data.generation(),
        );
        let needed = (at.probe.needed)(&at.inst.params, &ctx);
        let stat_key = key.derive((at.def.probe_key(&at.inst.params), needed));
        let value = match self.mode {
            ProbeMode::Lookup(_) => match self.ctx.eng.caches.get(&stat_key, &self.ctx.hold) {
                Some(v) => v,
                None => return Ok(()),
            },
            ProbeMode::Compute => self.run(&at, ctx, Probe { key, stat_key, needed })?,
        };
        self.probes.insert(at.inst.id(), PlannedProbe::new(value));
        Ok(())
    }

    fn run(&self, at: &ProbeAt, ctx: Ctx, probe: Probe) -> Result<Arc<ProbeValue>> {
        let Probe { key, stat_key, needed } = probe;
        let caches = &self.ctx.eng.caches;
        if let Some(v) = caches.get(&stat_key, &self.ctx.hold) {
            return Ok(v);
        }
        let input = if needed {
            let input_rec = at.site.record(self.res.record());
            (*self.ctx.probe_input(&input_rec, self.src, self.probe_scale, key)?).clone()
        } else {
            CpuImage {
                size: Size::new(0, 0),
                data: Vec::new(),
            }
        };
        let value = (at.probe.compute)(
            &at.inst.params,
            &ProbeCtx {
                input,
                working: self.res.record().working,
                ctx,
            },
        );
        if value.data.len() > ProbeValue::MAX_DATA {
            return Err(EngineError::Other(format!(
                "`{}` frame probe returned {} values; the limit is {}",
                at.def.id,
                value.data.len(),
                ProbeValue::MAX_DATA
            )));
        }
        let bytes = 64 + 4 * value.data.len() as u64;
        Ok(caches.put(stat_key, value, bytes, &self.ctx.hold))
    }
}

impl RenderCtx<'_> {
    pub(crate) fn layout(&self, res: &Resolved, src: &SourceImage, scale: f32) -> Result<Arc<Layout>> {
        let key = Layout::key_for(res, src, scale, &self.tool_data);
        self.eng.caches.get_or_build(key, &self.hold, || {
            self.eng.check_valid_src(res, Some(src))?;
            let layout = Layout::build(res, src, scale, self.tool_data.clone())?;
            let bytes = layout.bytes();
            Ok((layout, bytes))
        })
    }

    fn uniforms(&self, res: &Resolved, layout: &Layout) -> Result<Arc<Uniforms>> {
        self.eng.caches.get_or_build(layout.uniforms_key(), &self.hold, || {
            let uniforms = Uniforms::build(res, layout)?;
            let bytes = uniforms.bytes();
            Ok((uniforms, bytes))
        })
    }

    pub(crate) fn executor<'r>(
        &'r self,
        res: &'r Resolved<'r>,
        src: Arc<SourceImage>,
        req: RenderRequest,
        stop: Option<Stop>,
        switches: Switches,
    ) -> Result<Exec<'r>> {
        let layout = self.layout(res, &src, req.scale)?;
        let uniforms = self.uniforms(res, &layout)?;
        let mut probes = HashMap::new();
        self.collect_probes(ProbeMode::Compute, res, &src, &layout, &mut probes, stop)?;
        let plan = Plan {
            layout,
            uniforms,
            probes,
        };
        Ok(Exec::new(self, res, src, req, plan, stop, switches))
    }

    fn collect_probes(
        &self,
        mode: ProbeMode,
        res: &Resolved,
        src: &Arc<SourceImage>,
        layout: &Layout,
        probes: &mut HashMap<InstanceId, PlannedProbe>,
        stop: Option<Stop>,
    ) -> Result<()> {
        let mut walk = ProbeWalk {
            ctx: self,
            res,
            src,
            mode,
            layout,
            probes,
            probe_scale: probe_scale_for(src),
        };
        walk.collect_raw()?;
        walk.collect(&res.record().stack, &mut Vec::new(), stop).map(|_| ())
    }

    pub(crate) fn render_prefix(
        &self,
        prefix_rec: &EditRecord,
        src: Arc<SourceImage>,
        scale: f32,
        base: Option<(Img, f32)>,
        mut sink: impl FnMut(&mut Exec, Region, Region, Region) -> Result<()>,
    ) -> Result<()> {
        let res = self.eng.resolve(prefix_rec);
        let req = RenderRequest::full(scale);
        let mut ex = self.executor(&res, src, req, None, Switches::direct_from(base))?;
        let out = self.eng.out_region(&ex.plan.layout, ex.long_edge, req);
        for tile in self.eng.tiles(&ex, out)? {
            let rect = tile.intersect(out);
            if rect.is_empty() {
                continue;
            }
            sink(&mut ex, tile, rect, out)?;
            ex.submit();
        }
        self.eng.gpu.wait()?;
        Ok(())
    }

    fn probe_input(
        &self,
        input_rec: &EditRecord,
        src: &Arc<SourceImage>,
        probe_scale: f32,
        key: Key<ProbeInputKey>,
    ) -> Result<Arc<CpuImage>> {
        self.eng.caches.get_or_build(key, &self.hold, || self.render_probe_input(input_rec, src, probe_scale))
    }

    fn render_probe_input(
        &self,
        input_rec: &EditRecord,
        src: &Arc<SourceImage>,
        probe_scale: f32,
    ) -> Result<(CpuImage, u64)> {
        self.eng.probe_inputs.fetch_add(1, Ordering::Relaxed);
        let gpu = self.eng.gpu();
        let mut size = Size::new(0, 0);
        let mut data: Vec<[f32; 4]> = Vec::new();
        self.render_prefix(
            input_rec,
            src.clone(),
            probe_scale,
            None,
            |ex, tile, rect, frame_out| {
                let frm = ex.run_tile(tile)?;
                let px = frm.img.read(gpu)?;
                size = frame_out.size();
                if data.is_empty() {
                    data = vec![[0.0f32; 4]; (size.w * size.h) as usize];
                }
                let fw = frm.img.size.w as usize;
                let (ox, oy) = (
                    (rect.x - frame_out.x) as usize,
                    (rect.y - frame_out.y) as usize,
                );
                let (sx, sy) = (
                    (rect.x - frm.origin[0]) as usize,
                    (rect.y - frm.origin[1]) as usize,
                );
                let rw = rect.w as usize;
                for y in 0..rect.h as usize {
                    let src_off = (sy + y) * fw + sx;
                    let dst_off = (oy + y) * size.w as usize + ox;
                    data[dst_off..dst_off + rw].copy_from_slice(&px[src_off..src_off + rw]);
                }
                Ok(())
            },
        )?;
        let bytes = (size.w as u64) * (size.h as u64) * 16;
        Ok((CpuImage { size, data }, bytes))
    }
}

fn probe_scale_for(src: &SourceImage) -> f32 {
    (PROBE_LONG_EDGE / src.size.long_edge().max(1) as f32).min(1.0)
}
type Encoder = (wgpu::RenderPipeline, [wgpu::BindGroupLayout; 2]);

pub struct Engine {
    gpu: GpuContext,
    registry: Registry,
    pub(crate) pipelines: PipelineCache,
    units: Mutex<HashMap<UnitKey, Arc<Unit>>>,
    sources: Mutex<HashMap<String, Arc<SourceImage>>>,
    pub(crate) caches: Caches,
    pub(crate) proxy_builds: AtomicU64,
    probe_inputs: AtomicU64,
    pub(crate) range_inputs: AtomicU64,
    pub(crate) range_masks: AtomicU64,
    pub(crate) range_guided: AtomicU64,
    blob_uploads: AtomicU64,
    source_bins: AtomicU64,
    proxy_enabled: AtomicBool,
    max_tile: AtomicU32,
    max_megapixels: AtomicU32,
    encoders: Mutex<HashMap<wgpu::TextureFormat, Arc<Encoder>>>,
    zero_tex: Img,
    pub(crate) constants: EngineConstants,
    pub(crate) tool_data: Mutex<ToolData>,
    pub(crate) in_flight: Arc<InFlight>,
    gpu_skips: Mutex<HashMap<SourceId, Arc<HashSet<InstanceId>>>>,
}

pub fn parse_cube(text: &str) -> std::result::Result<Blob, String> {
    let mut size = 0usize;
    let mut data = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(s) = line.strip_prefix("LUT_3D_SIZE") {
            size = s.trim().parse().map_err(|_| "bad LUT_3D_SIZE")?;
        } else if line
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_digit() || c == '-' || c == '.')
        {
            let v: Vec<f32> = line
                .split_whitespace()
                .filter_map(|t| t.parse().ok())
                .collect();
            if v.len() == 3 {
                data.extend(v);
            }
        }
    }
    if size < 2 || data.len() != size * size * size * 3 {
        return Err(format!(
            "cube: expected {size}³ entries, got {}",
            data.len() / 3
        ));
    }
    Ok(Blob {
        width: size as u32,
        height: (size * size) as u32,
        channels: 3,
        data: data.into(),
    })
}

impl Engine {
    pub fn new(gpu: GpuContext, registry: Registry) -> Self {
        let gpu = gpu.counted_separately();
        let constants = engine_constants(&gpu);
        let max_tile = gpu.device.limits().max_texture_dimension_2d;
        let zero_tex = Img::upload(
            &gpu,
            Size::new(1, 1),
            wgpu::TextureFormat::Rgba32Float,
            &[[0.0; 4]],
            "zero",
        );
        Self {
            gpu,
            registry,
            pipelines: PipelineCache::default(),
            units: Mutex::default(),
            sources: Mutex::default(),
            caches: Caches::new(PHONE_CACHE_TOTAL),
            proxy_builds: AtomicU64::new(0),
            probe_inputs: AtomicU64::new(0),
            range_inputs: AtomicU64::new(0),
            range_masks: AtomicU64::new(0),
            range_guided: AtomicU64::new(0),
            blob_uploads: AtomicU64::new(0),
            source_bins: AtomicU64::new(0),
            proxy_enabled: AtomicBool::new(true),
            encoders: Mutex::default(),
            max_tile: AtomicU32::new(max_tile),
            max_megapixels: AtomicU32::new(SourceImage::DEFAULT_MAX_MEGAPIXELS),
            constants,
            zero_tex,
            tool_data: Mutex::default(),
            in_flight: Arc::default(),
            gpu_skips: Mutex::default(),
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn gpu(&self) -> &GpuContext {
        &self.gpu
    }

    pub fn with_registry(&self, registry: Registry) -> Engine {
        let eng = Engine::new(self.gpu.clone(), registry);
        *eng.sources.lock_ok() = self.sources.lock_ok().clone();
        eng.set_max_tile(self.max_tile());
        eng.set_max_megapixels(self.max_megapixels());
        eng.set_cache_budget(self.caches.total());
        eng.proxy_enabled
            .store(self.proxy_enabled(), Ordering::Relaxed);
        *eng.tool_data.lock_ok() = self.tool_data();
        *eng.gpu_skips.lock_ok() = self.gpu_skips.lock_ok().clone();
        eng
    }

    pub(crate) fn resolve<'r>(&self, rec: &'r EditRecord) -> Resolved<'r> {
        Resolved::new(rec, &self.skip_rule(&self.gpu_skips_of(&rec.source.id)))
    }

    fn gpu_skips_of(&self, source: &SourceId) -> Arc<HashSet<InstanceId>> {
        self.gpu_skips.lock_ok().get(source).cloned().unwrap_or_default()
    }

    fn skip_rule<'e>(&'e self, gpu_lost: &'e HashSet<InstanceId>) -> SkipRule<'e> {
        SkipRule {
            registry: &self.registry,
            gpu_lost,
        }
    }

    pub fn skip_of(&self, rec: &EditRecord, inst: &Instance) -> Option<Skip> {
        let role = rec.role_of(inst.id()).unwrap_or(Role::Tool);
        self.skip_rule(&self.gpu_skips_of(&rec.source.id)).skip_of(inst, role)
    }

    pub fn skipped(&self, rec: &EditRecord) -> Vec<Skipped> {
        self.skip_rule(&self.gpu_skips_of(&rec.source.id)).skipped(rec)
    }

    pub fn embedded_preview(src: &dyn SourceIo) -> Result<Option<(Size, Vec<u8>)>> {
        Ok(crate::raw::embedded_preview(Self::source_bytes(src)?)?)
    }

    pub fn embedded_preview_at_least(
        src: &dyn SourceIo,
        min_px: u32,
    ) -> Result<Option<(Size, Vec<u8>)>> {
        Ok(crate::raw::embedded_preview_at_least(
            Self::source_bytes(src)?,
            min_px,
        )?)
    }

    fn source_bytes(src: &dyn SourceIo) -> Result<Arc<Vec<u8>>> {
        Ok(match src.bytes() {
            Some(b) => b,
            None => {
                let mut v = Vec::new();
                src.read()?.read_to_end(&mut v).map_err(IoError::from)?;
                Arc::new(v)
            }
        })
    }

    pub fn open(
        &self,
        src: &dyn SourceIo,
        store: &dyn EditStore,
    ) -> Result<(Arc<SourceImage>, EditRecord)> {
        let img = SourceImage::decode_with_limit(src, self.max_megapixels())?;
        let saved = match store.load(&img.id)? {
            Some(saved) => saved,
            None => {
                let mut r = EditRecord::new(SourceRef {
                    id: img.id.clone(),
                    content_hash: img.content_hash,
                });
                self.init_raw(&img, &mut r)?;
                crate::edit::SavedRecord::current(r)
            }
        };
        let rec = self.admit(saved)?;
        let img = Arc::new(img);
        self.insert_source(img.clone());
        Ok((img, rec))
    }

    pub fn add_source(&self, img: SourceImage) -> Result<EditRecord> {
        let limit = self.max_megapixels();
        crate::io::check_megapixels(img.size.w, img.size.h, limit)?;
        let mut rec = EditRecord::new(SourceRef {
            id: img.id.clone(),
            content_hash: img.content_hash,
        });
        self.init_raw(&img, &mut rec)?;
        self.insert_source(Arc::new(img));
        Ok(rec)
    }

    fn insert_source(&self, img: Arc<SourceImage>) {
        let id = img.id.0.clone();
        let replaced = self
            .sources
            .lock()
            .unwrap()
            .insert(id.clone(), img)
            .is_some();
        if replaced {
            self.caches.forget_source(&id);
        }
    }

    #[cfg(feature = "test-util")]
    pub fn remove_source(&self, id: &str) {
        if self.sources.lock_ok().remove(id).is_none() {
            return;
        }
        self.caches.forget_source(id);
    }

    pub fn clear_sources(&self) {
        self.sources.lock_ok().clear();
        self.caches.clear();
    }

    #[cfg(feature = "test-util")]
    pub fn source_count(&self) -> usize {
        self.sources.lock_ok().len()
    }

    fn init_raw(&self, img: &SourceImage, rec: &mut EditRecord) -> Result<()> {
        if let SourcePixels::Mosaic(m) = &img.pixels {
            let cfa = &m.cfa;
            let def = self
                .demosaic_tools(cfa)
                .into_iter()
                .next()
                .cloned()
                .ok_or_else(|| {
                    EngineError::Other(format!(
                        "no demosaic tool supports the {}×{} CFA",
                        cfa.width, cfa.height
                    ))
                })?;
            let demosaic = rec.instance(&def);
            rec.raw = Some(RawBlock {
                demosaic,
                tools: vec![],
            });
        }
        Ok(())
    }

    pub fn source_cfa(&self, rec: &EditRecord) -> Option<Cfa> {
        match &self.source(rec).ok()?.pixels {
            SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
            _ => None,
        }
    }

    pub fn demosaic_tools(&self, cfa: &Cfa) -> Vec<&ToolDef> {
        let mut tools: Vec<&ToolDef> = self
            .registry
            .tools()
            .filter(|d| matches!(&d.kind, ToolKind::Demosaic(dm) if dm.supports(cfa)))
            .collect();
        tools.sort_by_key(|d| match &d.kind {
            ToolKind::Demosaic(dm) if !dm.patterns.is_empty() => 0,
            _ => 1,
        });
        tools
    }

    pub fn set_demosaic(&self, rec: &mut EditRecord, tool: &ToolId) -> Result<()> {
        let def = self
            .registry
            .tool(tool)
            .cloned()
            .ok_or_else(|| EngineError::Other(format!("unknown tool `{tool}`")))?;
        let src = self.source(rec)?;
        let SourcePixels::Mosaic(m) = &src.pixels else {
            return Err(EngineError::Other("source is not a raw mosaic".into()));
        };
        match &def.kind {
            ToolKind::Demosaic(d) if d.supports(&m.cfa) => {}
            ToolKind::Demosaic(_) => {
                return Err(EngineError::Other(format!(
                    "`{tool}` does not support the {}×{} CFA",
                    m.cfa.width, m.cfa.height
                )));
            }
            _ => {
                return Err(EngineError::Other(format!(
                    "`{tool}` is not a demosaic tool"
                )));
            }
        }
        let inst = rec.instance(&def);
        let raw = rec
            .raw
            .as_mut()
            .ok_or_else(|| EngineError::Other("record has no raw block".into()))?;
        raw.demosaic = inst;
        Ok(())
    }

    pub fn admit(&self, saved: crate::edit::SavedRecord) -> Result<EditRecord> {
        let mut rec = saved.into_current(&self.registry)?;
        self.upgrade(&mut rec);
        Ok(rec)
    }

    pub fn upgrade(&self, rec: &mut EditRecord) {
        rec.walk_mut(|inst, _| {
            let Some(def) = self.registry.tool(&inst.tool) else {
                return ControlFlow::<()>::Continue(());
            };
            if inst.tool_version < def.version {
                let migrated = match &def.callbacks.migrate {
                    Some(migrate) => migrate(inst.tool_version, inst.params.clone()),
                    None => Ok(inst.params.clone()),
                };
                let Ok(params) = migrated else {
                    return ControlFlow::Continue(());
                };
                inst.params = params;
                inst.tool_version = def.version;
            }
            if inst.tool_version == def.version {
                def.params.resolve_enum_indices(&mut inst.params);
            }
            ControlFlow::<()>::Continue(())
        });
    }

    pub fn insert_index(&self, rec: &EditRecord, tool: &crate::tool::ToolId) -> usize {
        let Some(def) = self.registry.tool(tool) else {
            return rec.stack.len();
        };
        let rank = |e: &StackEntry| match e {
            StackEntry::Tool(i) => self.registry.tool(&i.tool).map(|d| d.placement),
            StackEntry::Masked(_) => Some(crate::tool::Placement::Middle),
        };
        let idx = rec
            .stack
            .iter()
            .rposition(|e| rank(e).is_some_and(|p| p <= def.placement))
            .map(|i| i + 1)
            .unwrap_or(0);
        let (mut lo, mut hi) = (0usize, rec.stack.len());
        for (i, e) in rec.stack.iter().enumerate() {
            let StackEntry::Tool(inst) = e else {
                continue;
            };
            let must_before = def
                .advisories
                .contains(&Advisory::Before(inst.tool.clone()))
                || self
                    .registry
                    .tool(&inst.tool)
                    .is_some_and(|d| d.advisories.contains(&Advisory::After(def.id.clone())));
            let must_after = def.advisories.contains(&Advisory::After(inst.tool.clone()))
                || self
                    .registry
                    .tool(&inst.tool)
                    .is_some_and(|d| d.advisories.contains(&Advisory::Before(def.id.clone())));
            if must_before {
                hi = hi.min(i);
            }
            if must_after {
                lo = lo.max(i + 1);
            }
        }
        if lo <= hi { idx.clamp(lo, hi) } else { idx }
    }

    pub fn validate(&self, rec: &EditRecord) -> Vec<Issue> {
        let src = self.source(rec).ok();
        self.validate_with(&self.resolve(rec), src.as_deref())
    }

    fn validate_with(&self, res: &Resolved, src: Option<&SourceImage>) -> Vec<Issue> {
        let rec = res.record();
        let mut issues = Vec::new();
        let err = |at: Option<InstanceId>, msg: String| Issue::Error { at, msg };
        let cfa = src.and_then(|s| match &s.pixels {
            SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
            _ => None,
        });
        rec.walk(|node, slot| {
            let Node::Instance(inst, role) = node else {
                return ControlFlow::<()>::Continue(());
            };
            if role == Role::Demosaic
                && let Some(why) = res.cannot_run(inst)
            {
                let msg = match why {
                    Skip::Missing => format!("unknown tool `{}`", inst.tool),
                    Skip::Newer { saved, .. } => format!("saved with newer `{}` v{saved}", inst.tool),
                    Skip::Unmigrated { .. } => format!("`{}` can't read this edit's settings", inst.tool),
                    Skip::GpuLost => unreachable!("a demosaic reruns after a GPU loss"),
                };
                issues.push(err(Some(inst.id()), msg));
            }
            if res.cannot_run(inst).is_some() {
                return ControlFlow::Continue(());
            }
            let d = res.def(inst).expect("an instance that can run has a definition");
            for (k, v) in inst.params.iter() {
                match d.params.iter().find(|p| p.key == k) {
                    None => issues.push(err(Some(inst.id), format!("unknown param `{k}`"))),
                    Some(p) if !p.kind.accepts(v) => issues.push(err(
                        Some(inst.id),
                        format!("param `{k}` has the wrong type"),
                    )),
                    _ => {}
                }
            }
            match role {
                Role::Demosaic => match (&d.kind, &cfa) {
                    (ToolKind::Demosaic(dm), Some(cfa)) if !dm.supports(cfa) => issues.push(err(
                        Some(inst.id),
                        format!(
                            "`{}` does not support the {}×{} CFA of this source",
                            d.id, cfa.width, cfa.height
                        ),
                    )),
                    (ToolKind::Demosaic(_), _) => {}
                    _ => issues.push(err(
                        Some(inst.id),
                        format!("`{}` is not a demosaic tool", d.id),
                    )),
                },
                Role::RawTool
                    if d.input != InputKind::Mosaic || matches!(d.kind, ToolKind::Demosaic(_)) =>
                {
                    issues.push(err(
                        Some(inst.id),
                        format!(
                            "`{}` is not a Mosaic tool; it can't be in the raw block",
                            d.id
                        ),
                    ))
                }
                Role::RawTool => {}
                Role::MaskSource if d.output != ToolOutput::Mask || d.input == InputKind::Mask => {
                    issues.push(err(
                        Some(inst.id),
                        format!("`{}` is not a mask source", d.id),
                    ));
                }
                Role::MaskModifier if d.input != InputKind::Mask => {
                    issues.push(err(
                        Some(inst.id),
                        format!("`{}` is not a mask modifier", d.id),
                    ));
                }
                Role::MaskSource | Role::MaskModifier => {}
                Role::Tool => {
                    let slot = slot.expect("a stack tool lies in a stack slot");
                    issues.extend(stack_tool_issues(res, inst, d, slot));
                }
            }
            ControlFlow::Continue(())
        });
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        for (r, b) in rec.blobs().iter() {
            let len = b.width as u64 * b.height as u64 * b.channels as u64;
            let fits = (1..=max).contains(&b.width) && (1..=max).contains(&b.height);
            if !(1..=4).contains(&b.channels) || !fits || b.data.len() as u64 != len {
                issues.push(err(
                    None,
                    format!(
                        "blob `{}` is malformed ({}×{}×{}, {} values)",
                        r.0,
                        b.width,
                        b.height,
                        b.channels,
                        b.data.len()
                    ),
                ));
            }
        }
        let mosaic = src
            .map(|s| matches!(s.pixels, SourcePixels::Mosaic(_)))
            .unwrap_or(false);
        if rec.raw.is_some() != mosaic && src.is_some() {
            issues.push(err(
                None,
                "raw block present iff the source is a raw mosaic".into(),
            ));
        }
        issues
    }

    pub(crate) fn source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        self.sources
            .lock()
            .unwrap()
            .get(&rec.source.id.0)
            .cloned()
            .ok_or_else(|| EngineError::UnknownSource(rec.source.id.0.clone()))
    }

    fn binned_source(&self, full: &SourceImage) -> Option<Arc<SourceImage>> {
        let id = &full.id.0;
        if let Some(binned) = self.caches.binned_source(id) {
            return Some(binned);
        }
        let bin = crate::raw::quick_bin_factor(full.size, full.cfa_period())?;
        self.source_bins.fetch_add(1, Ordering::Relaxed);
        let built = Arc::new(crate::raw::bin_source_image(full, bin));
        let still_present = self
            .sources
            .lock_ok()
            .get(id)
            .is_some_and(|s| s.content_hash == full.content_hash && s.size == full.size);
        if still_present {
            self.caches.keep_binned_source(built.clone());
        }
        Some(built)
    }

    pub(crate) fn resolve_render_source(
        &self,
        rec: &EditRecord,
        mut req: RenderRequest,
    ) -> Result<(Arc<SourceImage>, RenderRequest)> {
        let full = self.source(rec)?;
        if !req.binned {
            return Ok((full, req));
        }
        let Some(binned) = self.binned_source(&full) else {
            req.binned = false;
            return Ok((full, req));
        };
        let ratio = full.size.long_edge() as f32 / binned.size.long_edge().max(1) as f32;
        req.scale *= ratio;
        req.proxy_scale = req.proxy_scale.map(|p| p * ratio);
        Ok((binned, req))
    }

    pub(crate) fn check_valid_src(&self, res: &Resolved, src: Option<&SourceImage>) -> Result<()> {
        let errors: Vec<Issue> = self
            .validate_with(res, src)
            .into_iter()
            .filter(|i| matches!(i, Issue::Error { .. }))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(EngineError::Invalid(errors))
        }
    }

    pub fn set_tool_data<T: std::any::Any + Send + Sync>(&self, value: T) {
        let mut data = self.tool_data.lock_ok();
        *data = data.with(value);
    }

    pub(crate) fn tool_data(&self) -> ToolData {
        self.tool_data.lock_ok().clone()
    }

    pub(crate) fn core_resources(&self, res: &Resources, hold: &Hold) -> CoreRes {
        let k = &self.constants;
        let atlas = match res.atlas_content() {
            None => k.no_rows.clone(),
            Some(content) => self.caches.get_or_make(Key::<AtlasKey>::of_content(content), hold, || {
                let img = upload_atlas(&self.gpu, res.atlas_rows(), &res.atlas_texels());
                let bytes = crate::exec::img_bytes(&img);
                (img, bytes)
            }),
        };
        let luts = match res.lut_content() {
            None => k.no_luts.clone(),
            Some(content) => self.caches.get_or_make(Key::<LutKey>::of_content(content), hold, || {
                let volume = lut_volume(&self.gpu, res.luts(), Some(&res.lut_texels()));
                let bytes = (res.luts() * LUT_TEXELS * RGBA32F_TEXEL_BYTES) as u64;
                (volume, bytes)
            }),
        };
        let data = match res.data_content() {
            None => k.no_data.clone(),
            Some(content) => self.caches.get_or_make(Key::<DataKey>::of_content(content), hold, || {
                let bytes = bytemuck::cast_slice::<f32, u8>(&res.data);
                (storage(&self.gpu, bytes), bytes.len() as u64)
            }),
        };
        CoreRes { atlas, luts, data }
    }

    fn transfer_table(&self, transfer: &TransferFn, hold: &Hold) -> Arc<Img> {
        let content = ("transfer table", transfer).content_hash();
        self.caches.get_or_make(Key::<AtlasKey>::of_content(content), hold, || {
            let mut table = Resources::default();
            let tf = transfer.clone();
            table.push_row(content, move |x| [tf.encode(x as f64) as f32, 0.0, 0.0, 0.0]);
            let img = upload_atlas(&self.gpu, table.atlas_rows(), &table.atlas_texels());
            let bytes = crate::exec::img_bytes(&img);
            (img, bytes)
        })
    }

    pub(crate) fn unit(
        &self,
        key: UnitKey,
        build: impl FnOnce() -> std::result::Result<Unit, ShaderError>,
    ) -> Result<Arc<Unit>> {
        if let Some(u) = self.units.lock_ok().get(&key) {
            return Ok(u.clone());
        }
        let u = Arc::new(build()?);
        self.units.lock_ok().insert(key, u.clone());
        Ok(u)
    }

    pub(crate) fn blob_view(&self, rec: &EditRecord, r: Option<&BlobRef>, hold: &Hold) -> Img {
        let Some(r) = r else {
            return self.zero_tex.clone();
        };
        self.caches
            .blob_texture(r, hold, || self.upload_blob(rec, r))
            .map_or_else(|| self.zero_tex.clone(), |img| (*img).clone())
    }

    fn upload_blob(&self, rec: &EditRecord, r: &BlobRef) -> Option<Img> {
        let b = rec.blobs().get(r)?;
        let (format, texels) = blob_texels(b);
        self.blob_uploads.fetch_add(1, Ordering::Relaxed);
        Some(Img::upload_read_only(&self.gpu, Size::new(b.width, b.height), format, &texels, "blob"))
    }

    pub(crate) fn probe_input_key_for_entries(
        src: &SourceImage,
        res: &Resolved,
        raw_key: u64,
        entries_key: u64,
        data_gen: u64,
    ) -> Key<ProbeInputKey> {
        DevelopInputs::with_raw_key(src, res, raw_key, data_gen).key(entries_key)
    }

    pub(crate) fn read_stopped_frame(&self, ex: &mut Exec) -> Result<StoppedFrame> {
        self.gpu.with_error_scopes(|| {
            const WHOLE_FRAME: Region = Region::new(0, 0, 0, 0);
            let frm = match ex.run(WHOLE_FRAME, true)? {
                Flow::Done(f) | Flow::Stopped(f) => f,
            };
            self.gpu.wait()?;
            assert_eq!(frm.origin, [0, 0], "a whole-frame run starts at the frame's corner");
            let size = frm.frame.px(ex.long_edge, ex.scale);
            let texels = frm.img.read(&self.gpu)?;
            let stride = frm.img.size.w as usize;
            let data = (0..size.h as usize)
                .flat_map(|y| texels[y * stride..][..size.w as usize].iter().copied())
                .collect();
            Ok(StoppedFrame {
                frame: frm.frame,
                size,
                data,
            })
        })
    }

    pub fn set_max_tile(&self, px: u32) {
        self.max_tile
            .store(px.max(2 * crate::exec::ALIGN as u32), Ordering::Relaxed);
    }

    pub fn max_tile(&self) -> u32 {
        self.max_tile.load(Ordering::Relaxed)
    }

    pub fn set_max_megapixels(&self, mp: u32) {
        self.max_megapixels.store(mp, Ordering::Relaxed);
    }

    pub fn max_megapixels(&self) -> u32 {
        self.max_megapixels.load(Ordering::Relaxed)
    }

    pub fn set_cache_budget(&self, total: u64) {
        self.caches.set_total(total);
    }

    pub fn cache_bytes(&self) -> u64 {
        self.caches.frame_stats().1
    }

    #[cfg(feature = "test-util")]
    pub fn upload_bytes(&self) -> u64 {
        self.caches.upload_stats().1
    }

    #[cfg(feature = "test-util")]
    pub fn set_proxy_enabled(&self, enabled: bool) {
        self.proxy_enabled.store(enabled, Ordering::Relaxed);
    }

    pub(crate) fn proxy_enabled(&self) -> bool {
        self.proxy_enabled.load(Ordering::Relaxed)
    }

    #[cfg(feature = "test-util")]
    pub fn debug_stats(&self) -> DebugStats {
        let (cache_entries, cache_bytes) = self.caches.frame_stats();
        let (upload_entries, upload_bytes) = self.caches.upload_stats();
        DebugStats {
            cache_entries,
            cache_bytes,
            upload_entries,
            upload_bytes,
            upload_share: self.caches.share(crate::cache::Store::Uploads),
            proxy_bytes: self.caches.bytes(crate::cache::Store::Proxies),
            proxy_builds: self.proxy_builds.load(Ordering::Relaxed),
            probe_inputs: self.probe_inputs.load(Ordering::Relaxed),
            range_inputs: self.range_inputs.load(Ordering::Relaxed),
            range_masks: self.range_masks.load(Ordering::Relaxed),
            range_guided: self.range_guided.load(Ordering::Relaxed),
            blob_uploads: self.blob_uploads.load(Ordering::Relaxed),
            source_bins: self.source_bins.load(Ordering::Relaxed),
            units: self.units.lock_ok().len(),
            pipelines: self.pipelines.len(),
            gpu: self.gpu.counts(),
        }
    }

    #[cfg(feature = "test-util")]
    pub fn clear_caches(&self) {
        self.caches.clear();
    }

    pub fn is_gpu_lost(&self) -> bool {
        self.gpu.is_lost()
    }

    pub fn gpu_loss_suspects(&self) -> Vec<GpuSuspect> {
        self.in_flight.suspects()
    }

    pub fn set_gpu_skips(&self, skips: impl IntoIterator<Item = (SourceId, InstanceId)>) {
        let mut by_source: HashMap<SourceId, HashSet<InstanceId>> = HashMap::new();
        for (source, at) in skips {
            by_source.entry(source).or_default().insert(at);
        }
        *self.gpu_skips.lock_ok() = by_source.into_iter().map(|(source, ids)| (source, Arc::new(ids))).collect();
    }

    #[cfg(feature = "test-util")]
    pub fn debug_hang(&self, suspects: Vec<GpuSuspect>) {
        self.in_flight.hang(suspects);
    }

    #[cfg(feature = "test-util")]
    pub fn set_loop_budget(&self, on: bool) {
        self.pipelines.set_loop_budget(on);
    }

    pub(crate) fn out_region(&self, layout: &Layout, long: f32, req: RenderRequest) -> Region {
        match req.roi {
            None => {
                let px = layout.final_frame.px(long, req.scale);
                Region::new(0, 0, px.w as i32, px.h as i32)
            }
            Some(r) => {
                let px = Frame {
                    pt: [r.width(), r.height()],
                }
                .px(long, req.scale);
                let o = [r.min.x, r.min.y].map(|v| (v * long * req.scale).round() as i32);
                Region::new(o[0], o[1], px.w as i32, px.h as i32)
            }
        }
    }

    fn tiles(&self, ex: &Exec, out: Region) -> Result<Vec<Region>> {
        let limit = self.max_tile() as i32;
        let a = crate::exec::ALIGN;
        let x0 = out.x.div_euclid(a) * a;
        let y0 = out.y.div_euclid(a) * a;
        let (x1, y1) = (out.x + out.w, out.y + out.h);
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
                need = need.max(ex.requirements(*r, false)?.max_dim);
            }
            if need <= limit {
                return Ok(tiles);
            }
            if t <= 2 * a {
                return Err(EngineError::Other(format!(
                    "cannot tile within {limit} px: even {t} px tiles need {need} px textures (tool halos)"
                )));
            }
            t = ((t / 2 + a - 1) / a * a).max(2 * a);
        }
    }

    pub fn render_size(&self, rec: &EditRecord, req: RenderRequest) -> Result<Size> {
        let res = self.resolve(rec);
        let (src, req) = self.resolve_render_source(rec, req)?;
        let layout = RenderCtx::final_render(self).layout(&res, &src, req.scale)?;
        let long = src.size.long_edge() as f32;
        Ok(self.out_region(&layout, long, req).size())
    }

    pub fn source_size(&self, rec: &EditRecord) -> Result<Size> {
        Ok(self.source(rec)?.size)
    }

    pub fn source_original_size(&self, rec: &EditRecord) -> Result<Size> {
        let src = self.source(rec)?;
        Ok(match &src.original {
            Some(Original::Proxy(o)) => o.size,
            _ => src.size,
        })
    }

    pub(crate) fn render_tiles_from(
        &self,
        ex: &mut Exec,
        out: Region,
        mut sink: impl FnMut(&Frm, Region, Region, &Hold) -> Result<()>,
    ) -> Result<RenderStats> {
        for tile in self.tiles(ex, out)? {
            let rect = tile.intersect(out);
            if rect.is_empty() {
                continue;
            }
            let frm = ex.run_tile(tile)?;
            ex.stats.tiles += 1;
            sink(&frm, rect, out, &ex.ctx.hold)?;
        }
        self.gpu.wait()?;
        Ok(ex.stats)
    }

    fn tile_texture(&self, size: Size, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.gpu.create_texture(&wgpu::TextureDescriptor {
            label: Some("tile"),
            size: wgpu::Extent3d {
                width: size.w.max(1),
                height: size.h.max(1),
                depth_or_array_layers: 1,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format,
            usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
            view_formats: &[],
        })
    }

    pub(crate) fn encode_to_cpu(
        &self,
        working: &WorkingSpace,
        target: &OutputTarget,
        frm: &Frm,
        rect: Region,
        hold: &Hold,
    ) -> Result<Vec<[f32; 4]>> {
        let tex = self.tile_texture(rect.size(), wgpu::TextureFormat::Rgba32Float);
        let view = tex.create_view(&Default::default());
        let into = EncodeTarget {
            view: &view,
            format: tex.format(),
            region: rect,
        };
        self.encode(frm, rect, &into, Spaces { working, output: target }, hold);
        Ok(read_texture(&self.gpu, &tex)?)
    }

    pub(crate) fn export_source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        let src = self.source(rec)?;
        match &src.original {
            Some(Original::Proxy(o)) => {
                let full = crate::raw::decode_full(src.id.clone(), src.content_hash, &o.bytes)?;
                Ok(Arc::new(full))
            }
            _ => Ok(src),
        }
    }

    pub fn export_image(
        &self,
        rec: &EditRecord,
        depth: impl Into<ExportDepth>,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let depth = depth.into();
        let result = self
            .export_source(rec)
            .and_then(|src| self.export_image_from(rec, src, depth, size, sharpening));
        self.caches.forget_uploads();
        result
    }

    fn export_image_from(
        &self,
        rec: &EditRecord,
        src: Arc<SourceImage>,
        depth: ExportDepth,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let res = self.resolve(rec);
        let ctx = RenderCtx::final_render(self);
        let size_at = |scale: f32| -> Result<Size> {
            let layout = ctx.layout(&res, &src, scale)?;
            let long = src.size.long_edge() as f32;
            Ok(self.out_region(&layout, long, RenderRequest::full(scale)).size())
        };
        let scale = match size {
            ExportSize::LongEdge(target) if target > 0 => {
                let full = size_at(1.0)?.long_edge();
                let mut s = 1.0;
                if target < full {
                    s = target as f32 / full as f32;
                    const MAX_SCALE_CORRECTIONS: usize = 4;
                    for _ in 0..MAX_SCALE_CORRECTIONS {
                        let got = size_at(s)?.long_edge();
                        if got == target {
                            break;
                        }
                        s *= (target as f32 + 0.25) / got as f32;
                    }
                }
                s
            }
            _ => 1.0,
        };
        let export = Render::export(RenderRequest::full(scale));
        let (size, pixels) = match depth {
            ExportDepth::Eight => {
                let ((size, data), _) = self.render_from(rec, &export, src, Rgb8)?;
                (size, ExportPixels::Rgb8(data))
            }
            ExportDepth::Sixteen => {
                let ((size, data), _) = self.render_from(rec, &export, src, Rgb16)?;
                (size, ExportPixels::Rgb16(data))
            }
        };
        let mut img = ExportImage {
            size,
            pixels,
            space: rec.output.space.clone(),
        };
        if let Some(s) = sharpening {
            img.sharpen(s);
        }
        Ok(img)
    }

    pub fn rebake(&self, rec: &mut EditRecord, inst: InstanceId) -> Result<()> {
        let blobs = self.bake(rec, inst, Arc::default())?;
        let def = self.resolve(rec).def(rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?)?.clone();
        rec.set_baked(&def, inst, Vec::new(), blobs)?;
        Ok(())
    }

    pub fn bake(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<(String, Blob)>> {
        let res = self.resolve(rec);
        let target = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = res.def(target)?;
        let Some(bake) = def.callbacks.bake.clone() else {
            return Err(EngineError::Other(format!(
                "`{}` has no bake callback",
                def.id
            )));
        };
        let stop = match rec.mask_holding(inst) {
            Some(ms) => Stop::Before(ms.id),
            None => Stop::Before(inst),
        };
        let src = self.source(rec)?;
        let whole_source_at_scale_1 = RenderCtx::final_render(self)
            .layout(&res, &src, 1.0)?
            .ctx(def, source_frame(src.size), 1.0);
        let want = (def.callbacks.bake_size.as_ref())
            .map(|f| f(&target.params, &whole_source_at_scale_1).max(1));
        let long = src.size.long_edge() as f32;
        drop(src);
        const MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE: f32 = 0.9;
        let mut scale = want.map_or(1.0, |w| (w as f32 / long).min(1.0));
        let (stopped, ctx) = loop {
            let src = self.source(rec)?;
            let render = RenderCtx::final_render(self);
            let mut ex = render.executor(&res, src, RenderRequest::full(scale), Some(stop), Switches::of(Purpose::Final))?;
            let stopped = self.read_stopped_frame(&mut ex)?;
            let got = stopped.size.long_edge() as f32;
            match want {
                Some(w) if scale < 1.0 && got < MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE * w as f32 => {
                    let next = (scale * w as f32 / got).min(1.0);
                    if next <= scale {
                        let ctx = ex.plan.layout.ctx(def, stopped.frame, scale);
                        break (stopped, ctx);
                    }
                    scale = next;
                }
                _ => {
                    let ctx = ex.plan.layout.ctx(def, stopped.frame, scale);
                    break (stopped, ctx);
                }
            }
        };
        let input = CpuImage {
            size: stopped.size,
            data: stopped.data,
        };
        pollster::block_on(bake(BakeCtx {
            input,
            working: rec.working,
            ctx,
            params: target.params.clone(),
            cancel,
        }))
        .map_err(EngineError::Other)
    }

    pub fn freeze_mask(&self, rec: &mut EditRecord, stack: InstanceId) -> Result<()> {
        if index_holding_mask(&rec.stack, stack).is_none() {
            return Err(EngineError::UnknownInstance(stack));
        }
        let def = self
            .registry
            .tool(&crate::tool::ToolId::new(BITMAP_MASK))
            .ok_or_else(|| EngineError::UnknownTool(BITMAP_MASK.into()))?
            .clone();
        let mut upto = rec.clone();
        upto.stack = through_mask(&rec.stack, stack);
        let full = crate::render::Render::final_render(RenderRequest::full(1.0));
        let ((size, data), _) = self.render(&upto, &full, crate::render::Coverage(stack))?;
        rec.edit(|rec| {
            let r = rec.put_blob(Blob {
                width: size.w,
                height: size.h,
                channels: 1,
                data: BlobData::u8_from(&data),
            });
            let mut source = rec.instance(&def);
            def.params.write_computed_value(&mut source.params, param_path!("bitmap"), ParamValue::Blob(Some(r)))?;
            let ms = rec.find_mask_stack_mut(stack).expect("checked above: the mask stack is in the record");
            ms.mask = Mask {
                layers: vec![MaskLayer {
                    source,
                    combine: Combine::Add,
                    density: 1.0,
                    invert: false,
                }],
                modifiers: vec![],
                invert: false,
            };
            Ok(())
        })
    }

    fn geometry_steps<'r>(
        res: &Resolved,
        layout: &Layout,
        entries: &'r [StackEntry],
    ) -> Result<Vec<(&'r Instance, Ctx)>> {
        let mut out = Vec::new();
        for e in entries {
            if let StackEntry::Tool(i) = e
                && res.changes_geometry(i)?
            {
                out.push((i, layout.ctx_of(res.def(i)?, i.id(), 1.0)));
            }
        }
        Ok(out)
    }

    fn geometry_after<'r>(
        res: &Resolved<'r>,
        layout: &Layout,
        inst: InstanceId,
    ) -> Result<Vec<(&'r Instance, Ctx)>> {
        let stack = &res.record().stack;
        let top = index_holding(stack, inst).ok_or(EngineError::UnknownInstance(inst))?;
        Self::geometry_steps(res, layout, &stack[top + 1..])
    }

    fn forward(res: &Resolved, i: &Instance, ctx: &Ctx, p: Pt) -> Result<Pt> {
        let cb = &res.def(i)?.callbacks;
        Ok(match (&cb.forward, &cb.inverse) {
            (Some(f), _) => f(&i.params, ctx, p),
            (None, Some(inv)) => solve_inverse(&|q| inv(&i.params, ctx, q), p),
            _ => p,
        })
    }

    fn source_layout(&self, res: &Resolved) -> Result<Arc<Layout>> {
        let src = self.source(res.record())?;
        RenderCtx::final_render(self).layout(res, &src, 1.0)
    }

    pub fn handles(&self, rec: &EditRecord, inst: InstanceId) -> Result<Vec<ScreenHandle>> {
        let res = self.resolve(rec);
        let i = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = res.def(i)?;
        let Some(hf) = &def.callbacks.handles else {
            return Ok(vec![]);
        };
        let layout = self.source_layout(&res)?;
        let after = Self::geometry_after(&res, &layout, inst)?;
        let mut out = Vec::new();
        for h in hf(&i.params, &layout.ctx_of(def, inst, 1.0)) {
            let mut at = h.at;
            for (g, ctx) in &after {
                at = Self::forward(&res, g, ctx, at)?;
            }
            out.push(ScreenHandle {
                id: h.id,
                shape: h.shape,
                at,
            });
        }
        Ok(out)
    }

    pub fn screen_to_tool(&self, rec: &EditRecord, inst: InstanceId, pos: Pt) -> Result<Pt> {
        let res = self.resolve(rec);
        let layout = self.source_layout(&res)?;
        let after = Self::geometry_after(&res, &layout, inst)?;
        let mut p = pos;
        for (g, ctx) in after.iter().rev() {
            if let Some(inv) = &res.def(g)?.callbacks.inverse {
                p = inv(&g.params, ctx, p);
            }
        }
        Ok(p)
    }

    pub fn output_map(&self, from: &EditRecord, to: &EditRecord) -> Result<Option<OutputMap>> {
        if from.source != to.source {
            return Ok(None);
        }
        let (from, to) = (self.resolve(from), self.resolve(to));
        let (from_layout, to_layout) = (self.source_layout(&from)?, self.source_layout(&to)?);
        if from_layout.warp != to_layout.warp {
            return Ok(None);
        }
        let from_chain = Self::geometry_steps(&from, &from_layout, &from.record().stack)?;
        let to_chain = Self::geometry_steps(&to, &to_layout, &to.record().stack)?;
        let shared_prefix_len = from_chain
            .iter()
            .zip(&to_chain)
            .take_while(|((a, ac), (b, bc))| {
                a.id() == b.id() && a.params == b.params && ac.frame == bc.frame
            })
            .count();
        let steps_above_shared_prefix = |res: &Resolved, chain: Vec<(&Instance, Ctx)>| {
            chain
                .into_iter()
                .skip(shared_prefix_len)
                .map(|(i, ctx)| {
                    let cb = &res.def(i)?.callbacks;
                    let Some(inverse) = cb.inverse.clone() else {
                        return Ok(None);
                    };
                    Ok(Some(MapStep {
                        inverse,
                        forward: cb.forward.clone(),
                        params: i.params.clone(),
                        ctx,
                    }))
                })
                .collect::<Result<Option<Vec<_>>>>()
        };
        let (Some(undo), Some(redo)) = (
            steps_above_shared_prefix(&to, to_chain)?,
            steps_above_shared_prefix(&from, from_chain)?,
        ) else {
            return Ok(None);
        };
        let (from_frame, to_frame) = (from_layout.final_frame, to_layout.final_frame);
        if undo.is_empty() && redo.is_empty() && from_frame.pt != to_frame.pt {
            return Ok(None);
        }
        Ok(Some(OutputMap {
            from_frame: from_frame.pt,
            to_frame: to_frame.pt,
            undo,
            redo,
        }))
    }

    pub fn frame_probe_value(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
    ) -> Result<Option<Arc<ProbeValue>>> {
        let res = self.resolve(rec);
        let full = self.source(rec)?;
        let binned = self.caches.binned_source(&full.id.0);
        let ctx = RenderCtx::final_render(self);
        for src in [Some(full), binned].into_iter().flatten() {
            let layout = ctx.layout(&res, &src, 1.0)?;
            let mut probes = HashMap::new();
            ctx.collect_probes(ProbeMode::Lookup(inst), &res, &src, &layout, &mut probes, Some(Stop::After(inst)))?;
            if let Some(p) = probes.remove(&inst) {
                return Ok(Some(p.value));
            }
        }
        Ok(None)
    }

    pub fn tool_ctx(&self, rec: &EditRecord, inst: InstanceId) -> Result<Ctx> {
        let res = self.resolve(rec);
        let layout = self.source_layout(&res)?;
        if let Some(i) = rec.find(inst) {
            return Ok(layout.ctx_of(res.def(i)?, inst, 1.0));
        }
        if rec.find_mask_stack(inst).is_some() {
            return Ok(layout.mask_stack_ctx(inst, 1.0));
        }
        Err(EngineError::UnknownInstance(inst))
    }

    pub fn set_param(
        &self,
        rec: &mut EditRecord,
        id: InstanceId,
        path: &crate::params::ParamPath,
        value: ParamValue,
    ) -> Result<()> {
        let inst = rec.find(id).ok_or(EngineError::UnknownInstance(id))?;
        let def = self.resolve(rec).def(inst)?.clone();
        let ctx = match def.callbacks.on_change {
            Some(_) => Some(self.tool_ctx(rec, id)?),
            None => None,
        };
        rec.edit(|rec| {
            let inst = rec.find_mut(id).expect("found above");
            def.apply_param_with(&mut inst.params, path, value, || {
                ctx.expect("set_param builds the context whenever the tool has on_change")
            })
        })?;
        Ok(())
    }

    fn encoder(&self, format: wgpu::TextureFormat) -> Arc<Encoder> {
        if let Some(e) = self.encoders.lock_ok().get(&format) {
            return e.clone();
        }
        let d = &self.gpu.device;
        let g0 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &crate::gpu::core_group0_layout_entries(),
        });
        let g1 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[wgpu::BindGroupLayoutEntry {
                binding: 0,
                visibility: wgpu::ShaderStages::FRAGMENT,
                ty: wgpu::BindingType::Buffer {
                    ty: wgpu::BufferBindingType::Uniform,
                    has_dynamic_offset: false,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("encode"),
            source: wgpu::ShaderSource::Wgsl(crate::internal::encode_src().into()),
        });
        let layout = d.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: None,
            bind_group_layouts: &[Some(&g0), Some(&g1)],
            immediate_size: 0,
        });
        let pipeline = d.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("encode"),
            layout: Some(&layout),
            vertex: wgpu::VertexState {
                module: &module,
                entry_point: Some("vs"),
                compilation_options: Default::default(),
                buffers: &[],
            },
            primitive: Default::default(),
            depth_stencil: None,
            multisample: Default::default(),
            fragment: Some(wgpu::FragmentState {
                module: &module,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState {
                    format,
                    blend: None,
                    write_mask: wgpu::ColorWrites::ALL,
                })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let e = Arc::new((pipeline, [g0, g1]));
        self.encoders.lock_ok().insert(format, e.clone());
        e
    }

    pub(crate) fn encode(&self, frm: &Frm, rect: Region, into: &EncodeTarget, spaces: Spaces, hold: &Hold) {
        let Spaces { working, output: out } = spaces;
        let texel = [into.region.x - frm.origin[0], into.region.y - frm.origin[1]];
        let abs_origin = into.region.origin();
        let scissor = Region::new(rect.x - into.region.x, rect.y - into.region.y, rect.w, rect.h);
        let m = rgb_matrix(&working.primaries, &out.space.primaries);
        use crate::internal::EncodeTransfer as T;
        const ONLY_ROW: u32 = 0;
        let (tf, gamma, table) = match &out.space.transfer {
            TransferFn::Linear => (T::Linear, 1.0f32, None),
            TransferFn::Gamma(g) => (T::Gamma, *g as f32, None),
            TransferFn::Srgb => (T::Srgb, 1.0, None),
            TransferFn::Pq => (T::Pq, 1.0, None),
            TransferFn::Hlg => (T::Hlg, 1.0, None),
            other => (T::AtlasTable, 1.0, Some(self.transfer_table(other, hold))),
        };
        let levels = out.bit_depth.max_code().map(|n| n as f32).unwrap_or(0.0);
        let params = EncodeParams {
            m,
            origin: texel,
            tf: tf.code(),
            gamma,
            levels_0_for_float_output: levels,
            dither: out.dither as u32,
            row: ONLY_ROW,
            pq_linear_per_working_one: (SDR_WHITE_NITS / PQ_SIGNAL_ONE_NITS) as f32,
            pq_peak_linear: out.peak_nits.unwrap_or(PQ_SIGNAL_ONE_NITS as f32) / PQ_SIGNAL_ONE_NITS as f32,
            framebuffer_origin_px: abs_origin,
        };
        let e = self.encoder(into.format);
        let k = &self.constants;
        let atlas_view = &table.as_ref().unwrap_or(&k.no_rows).view;
        let g0 = bind_group(
            &self.gpu,
            &e.1[0],
            &[
                Res::Buffer(&k.no_globals),
                Res::Tex(&frm.img.view),
                Res::Tex(atlas_view),
                Res::Tex(&k.no_luts.view),
                Res::Buffer(&k.no_data),
                Res::Tex(&k.no_probe_data.view),
            ],
        );
        let ub = uniform(&self.gpu, &params.bytes());
        let g1 = bind_group(&self.gpu, &e.1[1], &[Res::Buffer(&ub)]);
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("encode"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: into.view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations {
                        load: wgpu::LoadOp::Load,
                        store: wgpu::StoreOp::Store,
                    },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&e.0);
            pass.set_scissor_rect(scissor.x as u32, scissor.y as u32, scissor.w as u32, scissor.h as u32);
            pass.set_bind_group(0, &g0, &[]);
            pass.set_bind_group(1, &g1, &[]);
            pass.draw(0..3, 0..1);
        }
        self.gpu.submit([enc.finish()]);
    }
}

fn blob_texels(b: &Blob) -> (wgpu::TextureFormat, Vec<u8>) {
    const OPAQUE: f32 = 1.0;
    assert!(
        (1..=4).contains(&b.channels),
        "validation rejects blobs with {} channels before they are uploaded",
        b.channels
    );
    let values = b.data.to_f32();
    let (format, texels) = match b.channels {
        1 => (wgpu::TextureFormat::R32Float, values),
        2 => (wgpu::TextureFormat::Rg32Float, values),
        3 => (
            wgpu::TextureFormat::Rgba32Float,
            values.chunks(3).flat_map(|c| [c[0], c[1], c[2], OPAQUE]).collect(),
        ),
        _ => (wgpu::TextureFormat::Rgba32Float, values),
    };
    (format, bytemuck::cast_slice(&texels).to_vec())
}

pub fn display_texture(gpu: &GpuContext, size: Size) -> wgpu::Texture {
    gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("display"),
        size: wgpu::Extent3d {
            width: size.w.max(1),
            height: size.h.max(1),
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::Rgba8Unorm,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT
            | wgpu::TextureUsages::TEXTURE_BINDING
            | wgpu::TextureUsages::COPY_SRC
            | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    })
}

fn stack_tool_issues(res: &Resolved, inst: &Instance, d: &ToolDef, slot: &Slot) -> Vec<Issue> {
    let err = |msg| Issue::Error {
        at: Some(inst.id),
        msg,
    };
    let mut issues = Vec::new();
    if d.input == InputKind::Mosaic {
        issues.push(err(format!(
            "`{}` needs mosaic input; put it in the raw block",
            d.id
        )));
    }
    if d.output == ToolOutput::Mask {
        issues.push(err(format!(
            "`{}` is a mask tool; use it inside a mask",
            d.id
        )));
    }
    if slot.group().is_some() && d.changes_frame() {
        issues.push(err(format!(
            "`{}` changes the frame; not allowed inside a mask",
            d.id
        )));
    }
    if !res.runs(inst) {
        return issues;
    }
    let position_of = |tool: &ToolId| {
        slot.entries()
            .iter()
            .position(|e| matches!(e, StackEntry::Tool(i) if res.runs(i) && &i.tool == tool))
    };
    for a in &d.advisories {
        let (other, before) = match a {
            Advisory::Before(t) => (t, true),
            Advisory::After(t) => (t, false),
        };
        let bad = match position_of(other) {
            Some(p) if before => p < slot.index(),
            Some(p) => p > slot.index(),
            None => false,
        };
        if bad {
            let rel = if before { "before" } else { "after" };
            issues.push(Issue::Advisory {
                at: inst.id,
                msg: format!("`{}` usually goes {rel} `{other}`", d.id),
            });
        }
    }
    issues
}

const RGBA32F_TEXEL_BYTES: usize = 16;

fn upload_atlas(gpu: &GpuContext, rows: usize, texels: &[[f32; 4]]) -> Img {
    Img::upload(
        gpu,
        Size::new(ATLAS_WIDTH as u32, rows as u32),
        wgpu::TextureFormat::Rgba32Float,
        texels,
        "atlas",
    )
}

fn lut_volume(gpu: &GpuContext, luts: usize, texels: Option<&[[f32; 4]]>) -> LutVolume {
    let extent = wgpu::Extent3d {
        width: LUT_SIZE as u32,
        height: LUT_SIZE as u32,
        depth_or_array_layers: (LUT_SIZE * luts.max(1)) as u32,
    };
    let texture = gpu.create_texture(&wgpu::TextureDescriptor {
        label: Some("luts"),
        size: extent,
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D3,
        format: wgpu::TextureFormat::Rgba32Float,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    });
    if let Some(texels) = texels {
        gpu.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(texels),
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some((LUT_SIZE * RGBA32F_TEXEL_BYTES) as u32),
                rows_per_image: Some(LUT_SIZE as u32),
            },
            extent,
        );
    }
    LutVolume {
        view: texture.create_view(&Default::default()),
    }
}

fn engine_constants(gpu: &GpuContext) -> EngineConstants {
    const NOTHING: f32 = 0.0;
    const ONE_TEXEL: Size = Size::new(1, 1);
    const NO_LUTS: usize = 0;
    EngineConstants {
        no_globals: uniform(gpu, &vec![0u8; CoreGlobals::size()]),
        no_rows: Arc::new(upload_atlas(gpu, 1, &vec![[NOTHING; 4]; ATLAS_WIDTH])),
        no_luts: Arc::new(lut_volume(gpu, NO_LUTS, None)),
        no_data: Arc::new(storage(gpu, bytemuck::cast_slice(&[NOTHING]))),
        no_probe_data: Img::upload(gpu, ONE_TEXEL, wgpu::TextureFormat::R32Float, &[[NOTHING; 4]], "no probe data"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Primaries;
    use crate::edit::SourceId;
    use crate::io::SourcePixels;
    use crate::tool::{Callbacks, FilterGraph, Icon, Pass, Placement, TexDecl, TexFormat};

    fn probe_tool() -> ToolDef {
        ToolDef {
            id: ToolId::new("test.tool_data_probe"),
            version: 1,
            name: "Tool Data Probe".into(),
            icon: Icon::Svg("<svg/>".into()),
            input: InputKind::Rgb,
            output: ToolOutput::Image,
            placement: Placement::Middle,
            category: None,
            gesture: true,
            advisories: vec![],
            identity_at_default: false,
            option_icons: Default::default(),
            icon_from: None,
            loop_budget: crate::wgsl::budget::DEFAULT_LOOP_BUDGET,
            luau: None,
            bake: None,
            bake_params: None,
            probe_params: None,
            pick: None,
            params: vec![].into(),
            kind: ToolKind::Filter(FilterGraph {
                passes: vec![Pass {
                    name: "add_probe".into(),
                    wgsl: "@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) { let dims = textureDimensions(core_out); if (id.x >= dims.x || id.y >= dims.y) { return; } let px = textureLoad(core_input, vec2i(id.xy), 0); textureStore(core_out, vec2i(id.xy), vec4f(px.rgb + vec3f(core_probe().x), px.a)); }".into(),
                    reads: vec![],
                    writes: TexDecl {
                        name: "out".into(),
                        scale: 1.0,
                        format: TexFormat::Rgba32f,
                    },
                    when: vec![],
                    fallback: None,
                }],
                pixel_wgsl: None,
                pixel_when_default: vec![],
            }),
            callbacks: Callbacks {
                frame_probe: Some(FrameProbe {
                    needed: Arc::new(|_, _| false),
                    compute: Arc::new(|_, pctx| {
                        let v = pctx.ctx.tool_data::<f32>().copied().unwrap_or(0.0);
                        ProbeValue {
                            stat: [v, 0.0, 0.0, 0.0],
                            data: vec![],
                        }
                    }),
                }),
                ..Default::default()
            },
        }
    }

    #[test]
    fn stale_render_after_set_tool_data_does_not_poison_caches_or_proxy() {
        let Ok(gpu) = GpuContext::headless() else {
            return;
        };
        let mut reg = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        let def = probe_tool();
        reg.add_tool(def.clone()).unwrap();
        let eng = Engine::new(gpu, reg);

        let size = Size::new(64, 64);
        let src_img = SourceImage::new(
            SourceId("race".into()),
            crate::util::hash_bytes(b"race"),
            size,
            Primaries::REC709,
            SourcePixels::Rgb(vec![[0.1, 0.1, 0.1, 1.0]; (size.w * size.h) as usize]),
        );
        let mut rec = eng.add_source(src_img).unwrap();
        let inst = rec.instance(&def);
        let inst_id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        let src = eng.source(&rec).unwrap();
        let res = eng.resolve(&rec);

        eng.set_tool_data(0.25f32);
        let preview = || RenderCtx::new(&eng, None);
        let switches = || Switches::of(Purpose::Preview { live: None });
        let (stale_proxy_ctx, stale_direct_ctx) = (preview(), preview());
        let mut stale_proxy = stale_proxy_ctx
            .executor(&res, src.clone(), RenderRequest::full(0.5), None, switches())
            .unwrap();
        let mut stale_direct = stale_direct_ctx
            .executor(&res, src.clone(), RenderRequest::full(1.0), None, switches())
            .unwrap();
        let g1 = stale_direct.plan.layout.tool_data.generation();
        let reqs_g1 = stale_direct
            .requirements(Region::new(0, 0, 64, 64), false)
            .unwrap();
        let base_key_g1 = stale_direct.base_key(&reqs_g1);
        let proxy_key_g1 = stale_proxy.proxy_key();

        eng.set_tool_data(0.75f32);
        let g2 = eng.tool_data().generation();
        assert_ne!(
            g1, g2,
            "the UI thread advances tool data without render_lock, starting a new generation"
        );

        stale_proxy.run(Region::new(0, 0, 32, 32), false).unwrap();
        stale_direct.run(Region::new(0, 0, 64, 64), false).unwrap();

        assert!(
            eng.caches.bytes(crate::cache::Store::Proxies) == 0,
            "stale render must not insert into engine proxy cache"
        );
        assert!(
            eng.frame_probe_value(&rec, inst_id).unwrap().is_none(),
            "G2 lookup must not hit G1 probe_stats entry"
        );

        drop((stale_proxy, stale_direct));
        drop((stale_proxy_ctx, stale_direct_ctx));
        let (fresh_direct_ctx, fresh_proxy_ctx) = (preview(), preview());
        let fresh_direct = fresh_direct_ctx
            .executor(&res, src.clone(), RenderRequest::full(1.0), None, switches())
            .unwrap();
        let fresh_proxy = fresh_proxy_ctx
            .executor(&res, src.clone(), RenderRequest::full(0.5), None, switches())
            .unwrap();
        assert_ne!(
            base_key_g1,
            fresh_direct.base_key(&reqs_g1),
            "base_key must include tool_data generation"
        );
        assert_ne!(
            proxy_key_g1,
            fresh_proxy.proxy_key(),
            "proxy_key must include tool_data generation"
        );
        assert_ne!(
            Engine::probe_input_key_for_entries(&src, &res, res.raw_key(), 0, g1),
            Engine::probe_input_key_for_entries(&src, &res, res.raw_key(), 0, g2),
            "probe_input_key must include tool_data generation"
        );
        drop((fresh_direct, fresh_proxy));
        drop((fresh_direct_ctx, fresh_proxy_ctx));

        let (out_direct, _) = eng.render(&rec, &crate::render::Render::preview(RenderRequest::full(1.0)), crate::render::Encoded).unwrap();
        let (out_proxy, _) = eng.render(&rec, &crate::render::Render::preview(RenderRequest::full(0.5)), crate::render::Encoded).unwrap();
        let probe = eng.frame_probe_value(&rec, inst_id).unwrap().unwrap();
        assert_eq!(probe.stat[0], 0.75, "a fresh render sees the new generation's probe");
        assert!(
            out_direct.data[0][0] > 0.85,
            "direct render got stale G1 pixels (0.1 + 0.25 linear, not 0.1 + 0.75): {:?}",
            out_direct.data[0]
        );
        assert!(
            out_proxy.data[0][0] > 0.85,
            "proxy render got stale G1 pixels: {:?}",
            out_proxy.data[0]
        );
    }
}

