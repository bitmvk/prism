use crate::color::{OutputTarget, PQ_SIGNAL_ONE_NITS, SDR_WHITE_NITS, TransferFn, WorkingSpace, rgb_matrix};
use crate::export::{ExportDepth, ExportEncoder, ExportImage, ExportPixels, ExportSize, Sharpening};
use crate::edit::{
    Combine, EditRecord, Instance, InstanceId, Mask, MaskLayer, Node, RawBlock, Role, Slot,
    SourceId, SourceRef, StackEntry, index_holding, index_holding_mask,
};
use crate::exec::{
    CoreRes, EngineConstants, Exec, Switches, ShaderUnitKey, FrameExtent, FramePixels, Region, Stop,
    Pass, reaches_into, source_frame,
};
use crate::geom::{Pt, Rect, Size, solve_inverse};
use crate::gpu::{
    BufferRange, GpuContext, GpuCounts, GpuSuspect, Img, InFlight, LutVolume, PipelineCache, Recording, Res,
    storage, uniform,
};
use crate::io::{Cfa, EditStore, IoError, SourceImage, SourceIo, SourcePixels};
use crate::params::{BlobRef, ParamValue, Params};
use crate::raw::Original;
use crate::registry::{BITMAP_MASK, Registry};
use crate::tool::{
    Advisory, BakeCtx, Blob, BlobData, CpuImage, Ctx, FrameProbe, HandleShape, InputKind,
    ProbeValue, ToolData, ToolDef, ToolId, ToolKind, ToolOutput,
};
use crate::resolve::{NOTHING_RENDERED, Resolved, Skip, SkipRule, Skipped};
use crate::cache::{AtlasKey, Caches, DataKey, DevelopInputs, Hold, Key, LutKey, ProbeInputKey, ProbeStatKey};
pub use crate::cache::{DESKTOP_CACHE_TOTAL, PHONE_CACHE_TOTAL};
use crate::plan::{Layout, LayoutAt, Uniforms};
use crate::render::{MaskOverlay, Purpose, Render, RenderCtx, Rgb8, Rgb16};
use crate::internal::EncodeParams;
use crate::wgsl::assemble::ShaderUnit;
use crate::wgsl::block::{GpuBlock, WgslEnum};
use crate::wgsl::globals::CoreGlobals;
use crate::wgsl::{
    ATLAS_WIDTH, BlobTexels, LUT_SIZE, LUT_TEXELS, Resources, ShaderError,
};
use crate::util::ContentHash;
use crate::error::{EngineError, Issue, Result};
use crate::error::{Advice, CfaSize, Problem, ToolFailure, ToolFailures};
use crate::scale::{ReadScale, RenderScale};
use crate::source::{Source, SourceTable};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use crate::lock::Leaf;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RenderRequest {
    pub region: Option<Region>,
    pub scale: RenderScale,
    pub develop: Option<RenderScale>,
    pub binned: bool,
}

impl RenderRequest {
    pub const fn full(scale: RenderScale) -> Self {
        Self {
            region: None,
            scale,
            develop: None,
            binned: false,
        }
    }

    pub fn region(mut self, region: Region) -> Self {
        self.region = Some(region);
        self
    }

    pub fn develop_at(mut self, develop: RenderScale) -> Self {
        self.develop = Some(develop);
        self
    }

    pub fn binned(mut self) -> Self {
        self.binned = true;
        self
    }

    pub(crate) fn reading(self, opened: Size, read: Size) -> ReadView {
        let read_scale = |s: RenderScale| if opened == read { s.reading_opened() } else { s.reading(opened, read) };
        let scale = read_scale(self.scale);
        ReadView {
            region: self.region,
            scale,
            develop: self.develop.map_or(scale, |d| read_scale(d).max(scale)),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ReadView {
    pub(crate) region: Option<Region>,
    pub(crate) scale: ReadScale,
    pub(crate) develop: ReadScale,
}

impl ReadView {
    pub(crate) fn whole(scale: ReadScale) -> Self {
        Self {
            region: None,
            scale,
            develop: scale,
        }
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
    pub tiles_run: u64,
    pub range_masks: u64,
    pub range_guided: u64,
    pub blob_uploads: u64,
    pub source_bins: u64,
    pub units: usize,
    pub pipelines: usize,
    pub gpu: GpuCounts,
    pub textures: crate::gpu::TextureMemory,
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
    pub(crate) texture: &'t wgpu::Texture,
    pub(crate) view: &'t wgpu::TextureView,
    pub(crate) region: Region,
}

#[derive(Clone, Copy)]
pub(crate) struct Spaces<'s> {
    pub(crate) working: &'s WorkingSpace,
    pub(crate) output: &'s OutputTarget,
}

pub(crate) struct StoppedFrame {
    pub(crate) frame: FrameExtent,
    pub(crate) size: Size,
    pub(crate) data: Vec<[f32; 4]>,
}

const PROBE_LONG_EDGE: f32 = 128.0;
pub(crate) const RANGE_ANALYSIS_LONG_EDGE: f32 = 2048.0;
pub(crate) const RANGE_GUIDE_RADIUS: f32 = 6.0;
pub(crate) const RANGE_GUIDE_EPS: f32 = 1e-3;


pub(crate) struct ProbeSite<'r> {
    pub(crate) probe: &'r FrameProbe,
    pub(crate) inst: &'r Instance,
    pub(crate) def: &'r ToolDef,
    pub(crate) input: Stop,
    pub(crate) key: Key<ProbeInputKey>,
    pub(crate) stat_key: Key<ProbeStatKey>,
    pub(crate) needed: bool,
    pub(crate) ctx: Ctx,
}

struct ProbeWalk<'w, 'r> {
    res: &'r Resolved<'r>,
    src: &'w SourceImage,
    layout: &'w Layout,
    only: Option<InstanceId>,
    probe_scale: ReadScale,
    found: Vec<ProbeSite<'r>>,
}

impl<'r> ProbeWalk<'_, 'r> {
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
            let input = Stop::BeforeStack { raw_tools: i };
            self.visit(probe, inst, def, input, res.raw_key_of_first(i), NOTHING_RENDERED);
        }
        Ok(())
    }

    fn collect(&mut self, entries: &'r [StackEntry], stop: Option<Stop>) -> Result<bool> {
        let res = self.res;
        for e in entries {
            if stop.is_some_and(|s| s.is_before(e.id())) {
                return Ok(true);
            }
            match e {
                StackEntry::Tool(inst) => {
                    if res.runs(inst) {
                        let def = res.def(inst)?;
                        if !res.noop(inst)
                            && let Some(probe) = &def.callbacks.frame_probe
                        {
                            let before = res.key_rendered_before(inst.id());
                            self.visit(probe, inst, def, Stop::Before(inst.id()), res.raw_key(), before);
                        }
                    }
                }
                StackEntry::Masked(ms) => {
                    if (ms.enabled || reaches_into(stop, e)) && self.collect(&ms.entries, stop)? {
                        return Ok(true);
                    }
                }
            }
            if stop.is_some_and(|s| s.is_after(e.id())) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn visit(&mut self, probe: &'r FrameProbe, inst: &'r Instance, def: &'r ToolDef, input: Stop, raw_key: u64, entries_key: u64) {
        if self.only.is_some_and(|id| id != inst.id()) {
            return;
        }
        let ctx = self.layout.ctx_of(def, inst.id(), self.probe_scale);
        let key = Engine::probe_input_key_for_entries(self.src, self.res, raw_key, entries_key, self.layout.tool_data.generation());
        let needed = (probe.needed)(&inst.params, &ctx);
        let stat_key = key.derive((def.probe_key(&inst.params), needed));
        self.found.push(ProbeSite { probe, inst, def, input, key, stat_key, needed, ctx });
    }
}

pub(crate) fn probe_sites<'r>(
    res: &'r Resolved<'r>,
    src: &SourceImage,
    layout: &Layout,
    stop: Option<Stop>,
    only: Option<InstanceId>,
) -> Result<Vec<ProbeSite<'r>>> {
    let mut walk = ProbeWalk {
        res,
        src,
        layout,
        only,
        probe_scale: probe_scale_for(src),
        found: Vec::new(),
    };
    walk.collect_raw()?;
    if !matches!(stop, Some(Stop::BeforeStack { .. })) {
        walk.collect(&res.record().stack, stop)?;
    }
    if let Some(Stop::BeforeStack { raw_tools }) = stop {
        walk.found.retain(|site| matches!(site.input, Stop::BeforeStack { raw_tools: before } if before < raw_tools));
    }
    Ok(walk.found)
}

impl RenderCtx<'_> {
    pub(crate) fn layout(&self, res: &Resolved, src: &SourceImage, scale: ReadScale) -> Result<Arc<Layout>> {
        self.layout_at(res, src, LayoutAt { scale, raw_tools: res.raw_tool_count() })
    }

    pub(crate) fn layout_at(&self, res: &Resolved, src: &SourceImage, at: LayoutAt) -> Result<Arc<Layout>> {
        let key = Layout::key_for(res, src, at, &self.tool_data);
        self.eng.caches.get_or_build(key, &self.hold, || {
            self.eng.check_valid_src(res, Some(src))?;
            let layout = Layout::build(res, src, at, self.tool_data.clone())?;
            let bytes = layout.bytes();
            Ok((layout, bytes))
        })
    }

    pub(crate) fn uniforms(&self, res: &Resolved, layout: &Layout) -> Result<Arc<Uniforms>> {
        self.eng.caches.get_or_build(layout.uniforms_key(), &self.hold, || {
            let uniforms = Uniforms::build(res, layout)?;
            let bytes = uniforms.bytes();
            Ok((uniforms, bytes))
        })
    }

    pub(crate) fn run<'r, T>(
        &'r self,
        res: &'r Resolved<'r>,
        src: Arc<SourceImage>,
        view: ReadView,
        stop: Option<Stop>,
        switches: Switches,
        work: impl FnOnce(&mut Exec<'r>) -> Result<T>,
    ) -> Result<T> {
        self.take_the_render_turn();
        self.hold.keep(self.eng.opened(res.record())?);
        self.eng.gpu().with_error_scopes(|| {
            #[cfg(feature = "test-util")]
            self.eng.raise_injected_gpu_error();
            let pass = Pass::new(self, res, src, view, stop, switches)?;
            let mut ex = Exec::new(self, res, pass);
            ex.plan_probes()?;
            work(&mut ex)
        })
    }
}

pub(crate) fn probe_scale_for(src: &SourceImage) -> ReadScale {
    ReadScale::fitting(PROBE_LONG_EDGE, src.size)
}
pub(super) type Encoder = (wgpu::RenderPipeline, [wgpu::BindGroupLayout; 2]);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum Encoding {
    OutputSpace,
    MaskOverlay,
}

pub struct Engine {
    gpu: GpuContext,
    registry: Registry,
    pub(crate) pipelines: PipelineCache,
    pub(crate) turn: Arc<crate::lock::RenderTurn>,
    units: Leaf<HashMap<ShaderUnitKey, Arc<ShaderUnit>>>,
    sources: Arc<SourceTable>,
    pub(crate) caches: Arc<Caches>,
    pub(crate) proxy_builds: AtomicU64,
    pub(crate) probe_inputs: AtomicU64,
    pub(crate) range_inputs: AtomicU64,
    pub(crate) tiles_run: AtomicU64,
    pub(crate) range_masks: AtomicU64,
    pub(crate) range_guided: AtomicU64,
    blob_uploads: AtomicU64,
    source_bins: AtomicU64,
    proxy_enabled: AtomicBool,
    max_tile: AtomicU32,
    max_megapixels: AtomicU32,
    encoders: Leaf<HashMap<(Encoding, wgpu::TextureFormat), Arc<Encoder>>>,
    zero_tex: Img,
    pub(crate) constants: EngineConstants,
    pub(crate) tool_data: Leaf<ToolData>,
    pub(crate) in_flight: Arc<InFlight>,
    gpu_skips: Leaf<HashMap<SourceId, Arc<HashSet<InstanceId>>>>,
    pub(crate) tool_failures: ToolFailures,
    #[cfg(feature = "test-util")]
    inject_gpu_error: AtomicBool,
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
        let caches = Arc::new(Caches::new(PHONE_CACHE_TOTAL));
        let sources = Arc::new(SourceTable::default());
        sources.caches_follow(&caches);
        let zero_tex = Img::upload_pod(
            &gpu,
            Size::new(1, 1),
            wgpu::TextureFormat::Rgba32Float,
            &[[0.0f32; 4]],
            "zero",
        );
        Self {
            gpu,
            registry,
            pipelines: PipelineCache::default(),
            units: Leaf::default(),
            sources,
            turn: Arc::default(),
            caches,
            proxy_builds: AtomicU64::new(0),
            probe_inputs: AtomicU64::new(0),
            range_inputs: AtomicU64::new(0),
            tiles_run: AtomicU64::new(0),
            range_masks: AtomicU64::new(0),
            range_guided: AtomicU64::new(0),
            blob_uploads: AtomicU64::new(0),
            source_bins: AtomicU64::new(0),
            proxy_enabled: AtomicBool::new(true),
            encoders: Leaf::default(),
            max_tile: AtomicU32::new(max_tile),
            max_megapixels: AtomicU32::new(SourceImage::DEFAULT_MAX_MEGAPIXELS),
            constants,
            zero_tex,
            tool_data: Leaf::default(),
            in_flight: Arc::default(),
            gpu_skips: Leaf::default(),
            tool_failures: ToolFailures::default(),
            #[cfg(feature = "test-util")]
            inject_gpu_error: AtomicBool::new(false),
        }
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn gpu(&self) -> &GpuContext {
        &self.gpu
    }

    pub fn with_registry(&self, registry: Registry) -> Engine {
        let mut eng = Engine::new(self.gpu.clone(), registry);
        eng.sources = self.sources.clone();
        eng.sources.caches_follow(&eng.caches);
        eng.turn = self.turn.clone();
        eng.set_max_tile(self.max_tile());
        eng.set_max_megapixels(self.max_megapixels());
        eng.set_cache_budget(self.caches.total());
        eng.proxy_enabled
            .store(self.proxy_enabled(), Ordering::Relaxed);
        *eng.tool_data.lock() = self.tool_data();
        let gpu_skips = self.gpu_skips.lock().clone();
        *eng.gpu_skips.lock() = gpu_skips;
        eng
    }

    pub(crate) fn resolve<'r>(&self, rec: &'r EditRecord) -> Resolved<'r> {
        Resolved::new(rec, &self.skip_rule(&self.gpu_skips_of(&rec.source.id)))
    }

    fn gpu_skips_of(&self, source: &SourceId) -> Arc<HashSet<InstanceId>> {
        self.gpu_skips.lock().get(source).cloned().unwrap_or_default()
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

    pub fn open(&self, src: &dyn SourceIo, store: &dyn EditStore) -> Result<(Source, EditRecord)> {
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
        Ok((self.sources.insert(img), rec))
    }

    pub fn add_source(&self, img: SourceImage) -> Result<(Source, EditRecord)> {
        let limit = self.max_megapixels();
        crate::io::check_megapixels(img.size.w, img.size.h, limit)?;
        let mut rec = EditRecord::new(SourceRef {
            id: img.id.clone(),
            content_hash: img.content_hash,
        });
        self.init_raw(&img, &mut rec)?;
        Ok((self.sources.insert(img), rec))
    }

    #[cfg(feature = "test-util")]
    pub fn hold_renders(&self) -> crate::lock::TurnGuard {
        self.turn.take()
    }

    #[cfg(feature = "test-util")]
    pub fn source_count(&self) -> usize {
        self.sources.len()
    }

    fn init_raw(&self, img: &SourceImage, rec: &mut EditRecord) -> Result<()> {
        if let SourcePixels::Mosaic(m) = &img.pixels {
            let cfa = &m.cfa;
            let def = self
                .demosaic_tools(cfa)
                .into_iter()
                .next()
                .cloned()
                .ok_or_else(|| EngineError::NoDemosaicFor(CfaSize::of(cfa)))?;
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
        let def = self.registry.tool(tool).ok_or_else(|| EngineError::UnknownTool(tool.clone()))?;
        let src = self.source(rec)?;
        if !matches!(src.pixels, SourcePixels::Mosaic(_)) {
            return Err(EngineError::NotRawSource);
        }
        let mut candidate = rec.clone();
        let inst = candidate.instance(def);
        let at = inst.id;
        let Some(raw) = candidate.raw.as_mut() else {
            return Err(EngineError::Invalid(vec![Issue::Error { at: None, problem: Problem::RawBlockMismatch }]));
        };
        raw.demosaic = inst;
        let unfit: Vec<Issue> = self
            .validate_with(&self.resolve(&candidate), Some(&src))
            .into_iter()
            .filter(|i| matches!(i, Issue::Error { at: Some(id), .. } if *id == at))
            .collect();
        if !unfit.is_empty() {
            return Err(EngineError::Invalid(unfit));
        }
        *rec = candidate;
        Ok(())
    }

    pub fn admit(&self, saved: crate::edit::SavedRecord) -> Result<EditRecord> {
        let mut rec = saved.into_current(&self.registry)?;
        self.registry.upgrade(&mut rec);
        Ok(rec)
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
        let mut issues = self.validate_with(&self.resolve(rec), src.as_deref());
        issues.extend(self.tool_failures.of(&rec.source.id, |at| rec.find(at).is_some()));
        issues
    }

    pub(super) fn validate_with(&self, res: &Resolved, src: Option<&SourceImage>) -> Vec<Issue> {
        let rec = res.record();
        let mut issues = Vec::new();
        let err = |at: Option<InstanceId>, problem: Problem| Issue::Error { at, problem };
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
                let tool = inst.tool.clone();
                let problem = match why {
                    Skip::Missing => Problem::UnknownTool(tool),
                    Skip::Newer { saved, .. } => Problem::SavedByNewerTool { tool, saved },
                    Skip::Unmigrated { .. } => Problem::Unmigrated(tool),
                    Skip::GpuLost => unreachable!("a demosaic reruns after a GPU loss"),
                };
                issues.push(err(Some(inst.id()), problem));
            }
            if res.cannot_run(inst).is_some() {
                return ControlFlow::Continue(());
            }
            let d = res.def(inst).expect("an instance that can run has a definition");
            for (k, v) in inst.params.iter() {
                match d.params.iter().find(|p| p.key == k) {
                    None => issues.push(err(Some(inst.id), Problem::UnknownParam(k.to_string()))),
                    Some(p) if !p.kind.accepts(v) => {
                        issues.push(err(Some(inst.id), Problem::WrongParamType(k.to_string())))
                    }
                    _ => {}
                }
            }
            let tool = || d.id.clone();
            match role {
                Role::Demosaic => match (&d.kind, &cfa) {
                    (ToolKind::Demosaic(dm), Some(cfa)) if !dm.supports(cfa) => {
                        let cfa = CfaSize::of(cfa);
                        issues.push(err(Some(inst.id), Problem::CfaUnsupported { tool: tool(), cfa }))
                    }
                    (ToolKind::Demosaic(_), _) => {}
                    _ => issues.push(err(Some(inst.id), Problem::NotDemosaic(tool()))),
                },
                Role::RawTool
                    if d.input != InputKind::Mosaic || matches!(d.kind, ToolKind::Demosaic(_)) =>
                {
                    issues.push(err(Some(inst.id), Problem::NotRawTool(tool())))
                }
                Role::RawTool => {}
                Role::MaskSource if d.output != ToolOutput::Mask || d.input == InputKind::Mask => {
                    issues.push(err(Some(inst.id), Problem::NotMaskSource(tool())));
                }
                Role::MaskModifier if d.input != InputKind::Mask => {
                    issues.push(err(Some(inst.id), Problem::NotMaskModifier(tool())));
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
                    Problem::MalformedBlob {
                        blob: r.0.clone(),
                        width: b.width,
                        height: b.height,
                        channels: b.channels,
                        values: b.data.len(),
                    },
                ));
            }
        }
        let mosaic = src
            .map(|s| matches!(s.pixels, SourcePixels::Mosaic(_)))
            .unwrap_or(false);
        if rec.raw.is_some() != mosaic && src.is_some() {
            issues.push(err(None, Problem::RawBlockMismatch));
        }
        issues
    }

    pub(crate) fn source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        Ok(self.opened(rec)?.image().clone())
    }

    pub(crate) fn opened(&self, rec: &EditRecord) -> Result<Arc<crate::source::Opened>> {
        self.sources
            .get(&rec.source.id.0)
            .ok_or_else(|| EngineError::UnknownSource(rec.source.id.clone()))
    }

    fn binned_source(&self, full: &SourceImage) -> Option<Arc<SourceImage>> {
        let id = &full.id.0;
        if let Some(binned) = self.caches.binned_source(id) {
            return Some(binned);
        }
        let bin = crate::raw::quick_bin_factor(full.size, full.cfa_period())?;
        self.source_bins.fetch_add(1, Ordering::Relaxed);
        let built = Arc::new(crate::raw::bin_source_image(full, bin));
        let still_present = (self.sources.get(id))
            .is_some_and(|s| s.image().content_hash == full.content_hash && s.image().size == full.size);
        if still_present {
            self.caches.keep_binned_source(built.clone());
        }
        Some(built)
    }

    pub(crate) fn resolve_render_source(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(Arc<SourceImage>, ReadView)> {
        let opened = self.source(rec)?;
        let read = match req.binned {
            true => self.binned_source(&opened).unwrap_or_else(|| opened.clone()),
            false => opened.clone(),
        };
        let view = req.reading(opened.size, read.size);
        Ok((read, view))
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
        let mut data = self.tool_data.lock();
        *data = data.with(value);
    }

    pub(crate) fn tool_data(&self) -> ToolData {
        self.tool_data.lock().clone()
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

    pub(super) fn transfer_table(&self, transfer: &TransferFn, hold: &Hold) -> Arc<Img> {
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
        key: ShaderUnitKey,
        build: impl FnOnce() -> std::result::Result<ShaderUnit, ShaderError>,
    ) -> Result<Arc<ShaderUnit>> {
        if let Some(u) = self.units.lock().get(&key) {
            return Ok(u.clone());
        }
        let u = Arc::new(build()?);
        self.units.lock().insert(key, u.clone());
        Ok(u)
    }

    pub(crate) fn blob_view(&self, rec: &EditRecord, r: Option<&BlobRef>, hold: &Hold) -> Img {
        let Some(r) = r else {
            return self.zero_tex.clone();
        };
        let Some(content) = rec.blobs().content_of(r) else {
            return self.zero_tex.clone();
        };
        self.caches
            .blob_texture(content, hold, || self.upload_blob(rec, r))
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
        let units = self.units.lock().len();
        let pipelines = self.pipelines.len();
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
            tiles_run: self.tiles_run.load(Ordering::Relaxed),
            range_masks: self.range_masks.load(Ordering::Relaxed),
            range_guided: self.range_guided.load(Ordering::Relaxed),
            blob_uploads: self.blob_uploads.load(Ordering::Relaxed),
            source_bins: self.source_bins.load(Ordering::Relaxed),
            units,
            pipelines,
            gpu: self.gpu.counts(),
            textures: self.gpu.texture_memory(),
        }
    }

    #[cfg(feature = "test-util")]
    pub fn restart_texture_peak(&self) {
        self.gpu.restart_peak_texture_bytes();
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
        *self.gpu_skips.lock() = by_source.into_iter().map(|(source, ids)| (source, Arc::new(ids))).collect();
    }

    #[cfg(feature = "test-util")]
    pub fn debug_hang(&self, suspects: Vec<GpuSuspect>) {
        self.in_flight.hang(suspects);
    }

    #[cfg(feature = "test-util")]
    pub fn fail_next_run_with_a_gpu_error(&self) {
        self.inject_gpu_error.store(true, Ordering::Relaxed);
    }

    #[cfg(feature = "test-util")]
    pub(crate) fn raise_injected_gpu_error(&self) {
        if self.inject_gpu_error.swap(false, Ordering::Relaxed) {
            const READ_AND_WRITE_MAPPING_IS_INVALID: wgpu::BufferUsages =
                wgpu::BufferUsages::MAP_READ.union(wgpu::BufferUsages::MAP_WRITE);
            drop(self.gpu.device.create_buffer(&wgpu::BufferDescriptor {
                label: Some("injected gpu error"),
                size: 4,
                usage: READ_AND_WRITE_MAPPING_IS_INVALID,
                mapped_at_creation: false,
            }));
        }
    }

    #[cfg(feature = "test-util")]
    pub fn set_loop_budget(&self, on: bool) {
        self.pipelines.set_loop_budget(on);
    }

    pub(crate) fn out_region(frame: FrameExtent, long: f32, view: ReadView) -> Region {
        match view.region {
            None => {
                let px = frame.px(long, view.scale);
                Region::new(0, 0, px.w as i32, px.h as i32)
            }
            Some(region) => region,
        }
    }

    pub fn region_of(&self, rec: &EditRecord, view: Rect, scale: RenderScale) -> Result<Region> {
        let long = self.source(rec)?.size.long_edge() as f32;
        Ok(Region::covering(view, long, scale.reading_opened()))
    }

    pub fn render_size(&self, rec: &EditRecord, req: RenderRequest) -> Result<Size> {
        let res = self.resolve(rec);
        let (src, view) = self.resolve_render_source(rec, req)?;
        let layout = RenderCtx::final_render(self).layout(&res, &src, view.scale)?;
        let long = src.size.long_edge() as f32;
        Ok(Self::out_region(layout.final_frame, long, view).size())
    }

    pub fn source_size(&self, rec: &EditRecord) -> Result<Size> {
        Ok(self.source(rec)?.size)
    }

    pub fn source_original_size(&self, rec: &EditRecord) -> Result<Size> {
        let src = self.source(rec)?;
        Ok(match &src.original {
            Some(Original::BinnedRaw(o)) => o.size,
            _ => src.size,
        })
    }

    pub(crate) fn render_tiles_from(
        &self,
        ex: &mut Exec,
        out: Region,
        mut sink: impl FnMut(&mut Recording, &FramePixels, Region, &Hold) -> Result<()>,
    ) -> Result<RenderStats> {
        for tile in ex.tiles(out)? {
            let rect = tile.region.intersect(out);
            if rect.is_empty() {
                continue;
            }
            let frame_px = ex.run_tile(tile)?;
            ex.pass.stats.tiles += 1;
            let ctx = ex.ctx;
            sink(&mut ex.work, &frame_px, rect, &ctx.hold)?;
            drop(frame_px);
            ex.submit();
        }
        self.gpu.wait()?;
        Ok(ex.pass.stats)
    }

    pub(crate) fn encode_tile(
        &self,
        work: &mut Recording,
        spaces: Spaces,
        frame_px: &FramePixels,
        rect: Region,
        tile: &wgpu::Texture,
        hold: &Hold,
    ) {
        let view = tile.create_view(&Default::default());
        let into = EncodeTarget {
            texture: tile,
            view: &view,
            region: rect,
        };
        self.encode(work, frame_px, rect, &into, spaces, hold);
    }

    pub(crate) fn export_source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        let src = self.source(rec)?;
        match &src.original {
            Some(Original::BinnedRaw(o)) => {
                let full = crate::raw::decode_full(src.id.clone(), src.content_hash, &o.bytes)?;
                Ok(Arc::new(full))
            }
            _ => Ok(src),
        }
    }

    pub fn export_image(
        &self,
        rec: &EditRecord,
        encoder: ExportEncoder,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let depth = encoder.depth();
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
        let size_at = |scale: RenderScale| -> Result<Size> {
            let view = ReadView::whole(scale.reading_opened());
            let layout = ctx.layout(&res, &src, view.scale)?;
            let long = src.size.long_edge() as f32;
            Ok(Self::out_region(layout.final_frame, long, view).size())
        };
        let scale = match size {
            ExportSize::LongEdge(target) if target > 0 => {
                let full = size_at(RenderScale::SOURCE)?.long_edge();
                let mut s = 1.0;
                if target < full {
                    s = target as f32 / full as f32;
                    const MAX_SCALE_CORRECTIONS: usize = 4;
                    for _ in 0..MAX_SCALE_CORRECTIONS {
                        let got = size_at(RenderScale::new(s))?.long_edge();
                        if got == target {
                            break;
                        }
                        s *= (target as f32 + 0.25) / got as f32;
                    }
                }
                RenderScale::new(s)
            }
            _ => RenderScale::SOURCE,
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
            return Err(EngineError::NoBake(def.id.clone()));
        };
        let stop = match rec.mask_holding(inst) {
            Some(ms) => Stop::Before(ms.id),
            None => Stop::Before(inst),
        };
        let src = self.source(rec)?;
        let whole_source_at_source_scale = RenderCtx::final_render(self)
            .layout(&res, &src, ReadScale::SOURCE)?
            .ctx(def, source_frame(src.size), ReadScale::SOURCE);
        let want = (def.callbacks.bake_size.as_ref())
            .map(|f| f(&target.params, &whole_source_at_source_scale).max(1));
        let long = src.size.long_edge() as f32;
        drop(src);
        const MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE: f32 = 0.9;
        let mut scale = want.map_or(1.0, |w| (w as f32 / long).min(1.0));
        let (stopped, ctx) = loop {
            let src = self.source(rec)?;
            let render = RenderCtx::final_render(self);
            let view = ReadView::whole(RenderScale::new(scale).reading_opened());
            let (stopped, ctx) = render.run(&res, src, view, Some(stop), Switches::of(Purpose::Final), |ex| {
                let stopped = ex.read_whole()?;
                let ctx = ex.pass.plan.layout.ctx(def, stopped.frame, view.scale);
                Ok((stopped, ctx))
            })?;
            let got = stopped.size.long_edge() as f32;
            match want {
                Some(w) if scale < 1.0 && got < MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE * w as f32 => {
                    let next = (scale * w as f32 / got).min(1.0);
                    if next <= scale {
                        break (stopped, ctx);
                    }
                    scale = next;
                }
                _ => break (stopped, ctx),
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
        .map_err(|why| EngineError::Tool {
            tool: def.id.clone(),
            failure: ToolFailure::Bake(why),
        })
    }

    pub fn freeze_mask(&self, rec: &mut EditRecord, stack: InstanceId) -> Result<()> {
        if index_holding_mask(&rec.stack, stack).is_none() {
            return Err(EngineError::UnknownInstance(stack));
        }
        let def = self
            .registry
            .tool(&crate::tool::ToolId::new(BITMAP_MASK))
            .ok_or_else(|| EngineError::UnknownTool(crate::tool::ToolId::new(BITMAP_MASK)))?
            .clone();
        let full = crate::render::Render::final_render(RenderRequest::full(RenderScale::SOURCE));
        let ((size, data), _) = self.render(rec, &full, crate::render::CoverageInItsFrame(stack))?;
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
                out.push((i, layout.ctx_of(res.def(i)?, i.id(), ReadScale::SOURCE)));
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

    pub(super) fn source_layout(&self, res: &Resolved) -> Result<Arc<Layout>> {
        let src = self.source(res.record())?;
        RenderCtx::final_render(self).layout(res, &src, ReadScale::SOURCE)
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
        for h in hf(&i.params, &layout.ctx_of(def, inst, ReadScale::SOURCE)) {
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
            let layout = ctx.layout(&res, &src, ReadScale::SOURCE)?;
            let sites = probe_sites(&res, &src, &layout, Some(Stop::After(inst)), Some(inst))?;
            if let Some(v) = sites.iter().find_map(|site| self.caches.get(&site.stat_key, &ctx.hold)) {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }

    pub fn tool_ctx(&self, rec: &EditRecord, inst: InstanceId) -> Result<Ctx> {
        let res = self.resolve(rec);
        let layout = self.source_layout(&res)?;
        if let Some(i) = rec.find(inst) {
            return Ok(layout.ctx_of(res.def(i)?, inst, ReadScale::SOURCE));
        }
        if rec.find_mask_stack(inst).is_some() {
            return Ok(layout.mask_stack_ctx(inst, ReadScale::SOURCE));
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

    fn encoder(&self, encoding: Encoding, format: wgpu::TextureFormat) -> Arc<Encoder> {
        if let Some(e) = self.encoders.lock().get(&(encoding, format)) {
            return e.clone();
        }
        let (src, fragment) = match encoding {
            Encoding::OutputSpace => (
                crate::internal::encode_src(),
                if writes_codes(format) { "fs_codes" } else { "fs" },
            ),
            Encoding::MaskOverlay => {
                assert!(!writes_codes(format), "a mask overlay is drawn into a display texture, not {format:?}");
                (crate::internal::mask_overlay_src(), "fs")
            }
        };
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
                    has_dynamic_offset: true,
                    min_binding_size: None,
                },
                count: None,
            }],
        });
        let module = d.create_shader_module(wgpu::ShaderModuleDescriptor {
            label: Some("encode"),
            source: wgpu::ShaderSource::Wgsl(src.into()),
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
                entry_point: Some(fragment),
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
        self.encoders.lock().insert((encoding, format), e.clone());
        e
    }

    pub(crate) fn encode(&self, work: &mut Recording, frame_px: &FramePixels, rect: Region, into: &EncodeTarget, spaces: Spaces, hold: &Hold) {
        let Spaces { working, output: out } = spaces;
        let texel = [into.region.x - frame_px.origin[0], into.region.y - frame_px.origin[1]];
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
        assert!(
            levels > 0.0 || !writes_codes(into.texture.format()),
            "an integer target holds codes of a quantized depth, not {:?}",
            out.bit_depth
        );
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
        let atlas = table.as_ref().unwrap_or(&self.constants.no_rows);
        self.draw_encoded(work, Encoding::OutputSpace, frame_px, atlas, &params.bytes(), into, scissor);
    }

    pub(crate) fn encode_mask_overlay(&self, work: &mut Recording, frame_px: &FramePixels, rect: Region, into: &EncodeTarget, overlay: &MaskOverlay) {
        let scissor = Region::new(rect.x - into.region.x, rect.y - into.region.y, rect.w, rect.h);
        let params = crate::internal::MaskOverlayParams {
            origin: [into.region.x - frame_px.origin[0], into.region.y - frame_px.origin[1]],
            opacity: overlay.opacity,
            color: overlay.color.map(|c| c as f32 / u8::MAX as f32),
        };
        self.draw_encoded(work, Encoding::MaskOverlay, frame_px, &self.constants.no_rows, &params.bytes(), into, scissor);
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_encoded(
        &self,
        work: &mut Recording,
        encoding: Encoding,
        frame_px: &FramePixels,
        atlas: &Img,
        params: &[u8],
        into: &EncodeTarget,
        scissor: Region,
    ) {
        let e = self.encoder(encoding, into.texture.format());
        let k = &self.constants;
        let no_globals = BufferRange {
            offset: 0,
            size: CoreGlobals::size() as u64,
        };
        let g0 = [
            Res::Ring(&k.no_globals, no_globals),
            Res::Tex(&frame_px.img),
            Res::Tex(atlas),
            Res::Luts(&k.no_luts),
            Res::Buffer(&k.no_data),
            Res::Tex(&k.no_probe_data),
        ];
        work.reserve(&[params.len()]);
        let (ring, at) = work.stage(params);
        work.draw(&e.0, &e.1, [&g0, &[Res::Ring(&ring, at)]], (into.texture, into.view), scissor);
    }
}

fn blob_texels(b: &Blob) -> (wgpu::TextureFormat, Vec<u8>) {
    use wgpu::TextureFormat as F;
    assert!(
        (1..=4).contains(&b.channels),
        "validation rejects blobs with {} channels before they are uploaded",
        b.channels
    );
    fn opaque_alpha<T: Copy>(texels: &[T], opaque: T) -> Vec<T> {
        texels.chunks(3).flat_map(|c| [c[0], c[1], c[2], opaque]).collect()
    }
    match &b.data {
        BlobData::F32(values) => {
            let (format, texels) = match b.channels {
                1 => (F::R32Float, values.clone()),
                2 => (F::Rg32Float, values.clone()),
                3 => (F::Rgba32Float, opaque_alpha(values, 1.0)),
                _ => (F::Rgba32Float, values.clone()),
            };
            (format, bytemuck::cast_slice(&texels).to_vec())
        }
        BlobData::U8(codes) => match b.channels {
            1 => (F::R8Unorm, codes.clone()),
            2 => (F::Rg8Unorm, codes.clone()),
            3 => (F::Rgba8Unorm, opaque_alpha(codes, u8::MAX)),
            _ => (F::Rgba8Unorm, codes.clone()),
        },
    }
}

fn writes_codes(format: wgpu::TextureFormat) -> bool {
    format.sample_type(None, None) == Some(wgpu::TextureSampleType::Uint)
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
    .handed_to_the_caller()
}

fn stack_tool_issues(res: &Resolved, inst: &Instance, d: &ToolDef, slot: &Slot) -> Vec<Issue> {
    let err = |problem| Issue::Error {
        at: Some(inst.id),
        problem,
    };
    let mut issues = Vec::new();
    if d.input == InputKind::Mosaic {
        issues.push(err(Problem::NeedsMosaic(d.id.clone())));
    }
    if d.input == InputKind::Mask {
        issues.push(err(Problem::MaskModifierInStack(d.id.clone())));
    }
    if d.output == ToolOutput::Mask {
        issues.push(err(Problem::MaskToolInStack(d.id.clone())));
    }
    if slot.group().is_some() && d.changes_frame() {
        issues.push(err(Problem::ChangesFrameInMask(d.id.clone())));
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
        let (tool, other) = (d.id.clone(), a.other().clone());
        let advice = match (a, position_of(&other)) {
            (Advisory::Before(_), Some(p)) if p < slot.index() => Advice::UsuallyBefore { tool, other },
            (Advisory::After(_), Some(p)) if p > slot.index() => Advice::UsuallyAfter { tool, other },
            _ => continue,
        };
        issues.push(Issue::Advisory { at: inst.id, advice });
    }
    issues
}

const RGBA32F_TEXEL_BYTES: usize = 16;

fn upload_atlas(gpu: &GpuContext, rows: usize, texels: &[[f32; 4]]) -> Img {
    Img::upload_pod(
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
    LutVolume::new(texture)
}

pub(super) fn engine_constants(gpu: &GpuContext) -> EngineConstants {
    const NOTHING: f32 = 0.0;
    const ONE_TEXEL: Size = Size::new(1, 1);
    const NO_LUTS: usize = 0;
    EngineConstants {
        no_globals: uniform(gpu, &vec![0u8; CoreGlobals::size()]),
        no_rows: Arc::new(upload_atlas(gpu, 1, &vec![[NOTHING; 4]; ATLAS_WIDTH])),
        no_luts: Arc::new(lut_volume(gpu, NO_LUTS, None)),
        no_data: Arc::new(storage(gpu, bytemuck::cast_slice(&[NOTHING]))),
        no_probe_data: Img::upload_pod(gpu, ONE_TEXEL, wgpu::TextureFormat::R32Float, &[NOTHING], "no probe data"),
        value_of_each_code: Img::upload_pod(
            gpu,
            Size::new(BlobTexels::CODE_COUNT as u32, 1),
            wgpu::TextureFormat::R32Float,
            &BlobTexels::value_of_each_code(),
            "value of each code",
        ),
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
                        Ok(ProbeValue {
                            stat: [v, 0.0, 0.0, 0.0],
                            data: vec![],
                        })
                    }),
                }),
                ..Default::default()
            },
        }
    }

    #[test]
    fn stale_render_after_set_tool_data_does_not_poison_caches_or_proxy() {
        let gpu = crate::testing::gpu();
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
        let (_source, mut rec) = eng.add_source(src_img).unwrap();
        let inst = rec.instance(&def);
        let inst_id = inst.id;
        rec.stack.push(StackEntry::Tool(inst));
        let src = eng.source(&rec).unwrap();
        let res = eng.resolve(&rec);

        eng.set_tool_data(0.25f32);
        let preview = || RenderCtx::new(&eng, None);
        let switches = || Switches::of(Purpose::Preview { live: None });
        let at = |scale: f32| ReadView::whole(ReadScale::from_policy(scale));
        let (stale_proxy_ctx, stale_direct_ctx) = (preview(), preview());
        let (g1, reqs_g1, base_key_g1, proxy_key_g1) = stale_proxy_ctx
            .run(&res, src.clone(), at(0.5), None, switches(), |stale_proxy| {
                stale_direct_ctx.run(&res, src.clone(), at(1.0), None, switches(), |stale_direct| {
                    let g1 = stale_direct.pass.plan.layout.tool_data.generation();
                    let reqs_g1 = stale_direct.requirements(Region::new(0, 0, 64, 64)).unwrap();
                    let base_key_g1 = stale_direct.base_key(&reqs_g1);
                    let proxy_key_g1 = stale_proxy.proxy_key();

                    eng.set_tool_data(0.75f32);
                    stale_proxy.run(Region::new(0, 0, 32, 32)).unwrap();
                    stale_direct.run(Region::new(0, 0, 64, 64)).unwrap();
                    Ok((g1, reqs_g1, base_key_g1, proxy_key_g1))
                })
            })
            .unwrap();
        let g2 = eng.tool_data().generation();
        assert_ne!(
            g1, g2,
            "the UI thread advances tool data while a render runs, starting a new generation"
        );

        assert!(
            eng.caches.bytes(crate::cache::Store::Proxies) == 0,
            "stale render must not insert into engine proxy cache"
        );
        assert!(
            eng.frame_probe_value(&rec, inst_id).unwrap().is_none(),
            "G2 lookup must not hit G1 probe_stats entry"
        );

        drop((stale_proxy_ctx, stale_direct_ctx));
        let (fresh_direct_ctx, fresh_proxy_ctx) = (preview(), preview());
        let fresh_base_key = fresh_direct_ctx
            .run(&res, src.clone(), at(1.0), None, switches(), |ex| Ok(ex.base_key(&reqs_g1)))
            .unwrap();
        let fresh_proxy_key = fresh_proxy_ctx
            .run(&res, src.clone(), at(0.5), None, switches(), |ex| Ok(ex.proxy_key()))
            .unwrap();
        assert_ne!(base_key_g1, fresh_base_key, "base_key must include tool_data generation");
        assert_ne!(proxy_key_g1, fresh_proxy_key, "proxy_key must include tool_data generation");
        assert_ne!(
            Engine::probe_input_key_for_entries(&src, &res, res.raw_key(), NOTHING_RENDERED, g1),
            Engine::probe_input_key_for_entries(&src, &res, res.raw_key(), NOTHING_RENDERED, g2),
            "probe_input_key must include tool_data generation"
        );
        drop((fresh_direct_ctx, fresh_proxy_ctx));

        let (out_direct, _) = eng.render(&rec, &crate::render::Render::preview(RenderRequest::full(RenderScale::new(1.0))), crate::render::Encoded).unwrap();
        let (out_proxy, _) = eng.render(&rec, &crate::render::Render::preview(RenderRequest::full(RenderScale::new(0.5))), crate::render::Encoded).unwrap();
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

