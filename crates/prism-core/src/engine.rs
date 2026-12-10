use crate::util::LockExt;
use crate::color::{BitDepth, OutputTarget, SDR_WHITE_NITS, TransferFn, WorkingSpace, rgb_matrix};
use crate::export::{ExportDepth, ExportImage, ExportPixels, ExportSize, Sharpening};
use crate::edit::{
    Combine, EditRecord, Instance, InstanceId, Mask, MaskLayer, RawBlock, SourceId, SourceRef,
    StackEntry,
};
use crate::exec::{
    CoreRes, Exec, Flow, Frame, Frm, LayerRaster, Plan, PlannedProbe, RangeInput, Region, Stop,
    asks_mask_in, mask_index, sees_captured_frame, source_frame, through_mask,
};
use crate::geom::{Pt, Rect, Size, solve_inverse};
use crate::gpu::{
    GpuContext, GpuError, GpuSuspect, Img, InFlight, PipelineCache, Res, bind_group,
    read_texture, read_texture_raw, storage, uniform,
};
use crate::io::{Cfa, EditStore, IoError, LensWarp, SourceImage, SourceIo, SourcePixels};
use crate::params::{BlobRef, ParamValue, Params};
use crate::raw::Original;
use crate::registry::{BITMAP_MASK, Registry};
use crate::tool::{
    Advisory, BakeCtx, Blob, BlobData, CpuImage, Ctx, FrameProbe, HandleShape, InputKind, ProbeCtx,
    ProbeValue, ToolData, ToolDef, ToolId, ToolKind, ToolOutput,
};
use crate::util::{Lru, hash_of, mix};
use crate::wgsl::assemble::Unit;
use crate::wgsl::{
    ATLAS_WIDTH, BlobLookup, LUT_SIZE, Resources, SerializeCtx, ShaderError, serialize_params,
};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
#[derive(Debug, thiserror::Error)]
pub enum EngineError {
    #[error(transparent)]
    Io(#[from] IoError),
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

/// Why the engine leaves an instance out of every render ([`Engine::skipped`]). The instance
/// stays in the record untouched, so saving keeps it, and it runs again once its tool is
/// back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// No tool with its id is loaded (never installed, or its source was removed).
    Missing,
    /// It was saved with a newer version of its tool (`saved`) than the one loaded
    /// (`loaded`), whose params it may not read (e.g. after a Revert).
    Newer { saved: u32, loaded: u32 },
    /// The GPU was lost while it ran ([`Engine::gpu_loss_suspects`]), and the app skips it
    /// until the user retries it ([`Engine::set_gpu_skips`]).
    GpuLost,
    /// Its tool's `migrate` failed when the record was upgraded ([`Engine::upgrade`]), so its
    /// params are still the older version's, which the tool can't read.
    MigrateFailed,
}

/// An instance the engine skips, and why ([`Engine::skipped`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub at: InstanceId,
    pub tool: ToolId,
    pub why: Skip,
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

    fn develop_scale(&self) -> f32 {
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
    pub proxy_bytes: u64,
    pub proxy_builds: u64,
    pub probe_inputs: u64,
    pub range_inputs: u64,
    pub range_masks: u64,
    pub range_guided: u64,
    pub units: usize,
    pub pipelines: usize,
    pub uploaded_bytes: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ProbePoint {
    Before(InstanceId),
    After(InstanceId),
    Final,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sample {
    pub rgba: [f32; 4],
}

#[derive(Clone, Debug, PartialEq)]
pub struct Histogram {
    pub r: Vec<u32>,
    pub g: Vec<u32>,
    pub b: Vec<u32>,
    pub luma: Vec<u32>,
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

#[derive(Clone, Debug)]
pub struct Pixels {
    pub size: Size,
    pub data: Vec<[f32; 4]>,
}

#[derive(Clone, Debug)]
pub enum RenderedPixels {
    Rgba8(Vec<u8>),
    Rgb10a2(Vec<u8>),
    Rgba16(Vec<u8>),
    Rgba16Float(Vec<u8>),
}

impl RenderedPixels {
    pub fn bytes_per_pixel(&self) -> usize {
        match self {
            RenderedPixels::Rgba8(_) | RenderedPixels::Rgb10a2(_) => 4,
            RenderedPixels::Rgba16(_) | RenderedPixels::Rgba16Float(_) => 8,
        }
    }
}

pub(crate) const DEFAULT_UPLOAD_BUDGET: u64 = 128 << 20;
pub(crate) const DEFAULT_CACHE_BUDGET: u64 = 256 << 20;
const MASK_LAYER_BUDGET: u64 = 64 << 20;

const DEFAULT_PROBE_BUDGET: u64 = 8 << 20;
const DEFAULT_PROBE_STAT_BUDGET: u64 = 8 << 20;
const PROBE_LONG_EDGE: f32 = 128.0;
pub(crate) const RANGE_ANALYSIS_LONG_EDGE: f32 = 2048.0;
pub(crate) const RANGE_GUIDE_RADIUS: f32 = 6.0;
pub(crate) const RANGE_GUIDE_EPS: f32 = 1e-3;
const RANGE_INPUT_BUDGET: u64 = 64 << 20;
const RANGE_MASK_BUDGET: u64 = 128 << 20;

type CachedFrame = (Img, [f32; 2], [i32; 2]);

#[derive(Clone, Copy)]
struct Probe {
    key: u64,
    stat_key: u64,
    needed: bool,
}

#[derive(Clone, Copy)]
enum ProbeMode {
    Compute,
    Lookup(InstanceId),
}

struct ProbeWalk<'a> {
    mode: ProbeMode,
    frames: &'a HashMap<InstanceId, Frame>,
    probes: &'a mut HashMap<InstanceId, PlannedProbe>,
    probe_scale: f32,
    tool_data: ToolData,
}
type Encoder = (wgpu::RenderPipeline, [wgpu::BindGroupLayout; 2]);
type CheckFn<'a> = dyn Fn(&Instance, &mut Vec<Issue>) -> Option<Arc<ToolDef>> + 'a;

pub(crate) struct ProxyEntry {
    pub(crate) key: u64,
    pub(crate) content_key: u64,
    pub(crate) scale: f32,
    pub(crate) img: Img,
}

pub struct Engine {
    gpu: GpuContext,
    registry: Registry,
    pub(crate) pipelines: PipelineCache,
    units: Mutex<HashMap<String, Arc<Unit>>>,
    sources: Mutex<HashMap<String, Arc<SourceImage>>>,
    binned_sources: Mutex<HashMap<String, Option<Arc<SourceImage>>>>,
    pub(crate) uploads: Mutex<Lru<(String, u64), Img>>,
    blob_tex: Mutex<HashMap<BlobRef, Img>>,
    pub(crate) cache: Mutex<Lru<u64, CachedFrame>>,
    pub(crate) mask_layers: Mutex<Lru<u64, LayerRaster>>,
    pub(crate) range_input_cache: Mutex<Lru<u64, RangeInput>>,
    pub(crate) range_mask_cache: Mutex<Lru<u64, Img>>,
    pub(crate) analysis_bases: Mutex<HashMap<String, ProxyEntry>>,
    probe_cache: Mutex<Lru<u64, Arc<CpuImage>>>,
    probe_stats: Mutex<Lru<u64, Arc<ProbeValue>>>,
    pub(crate) proxy: Mutex<HashMap<(String, bool), ProxyEntry>>,
    pub(crate) proxy_builds: AtomicU64,
    probe_inputs: AtomicU64,
    pub(crate) range_inputs: AtomicU64,
    pub(crate) range_masks: AtomicU64,
    pub(crate) range_guided: AtomicU64,
    proxy_enabled: AtomicBool,
    max_tile: AtomicU32,
    max_megapixels: AtomicU32,
    encoders: Mutex<HashMap<wgpu::TextureFormat, Arc<Encoder>>>,
    zero_tex: Img,
    pub(crate) tool_data: Mutex<ToolData>,
    /// The dispatches the GPU hasn't finished, for [`Self::gpu_loss_suspects`].
    pub(crate) in_flight: Arc<InFlight>,
    /// Instances render skips because the GPU was lost while they ran ([`Skip::GpuLost`]),
    /// by photo.
    gpu_skips: Mutex<HashSet<(SourceId, InstanceId)>>,
    /// Instances whose `migrate` failed ([`Skip::MigrateFailed`]), by photo.
    migrate_skips: Mutex<HashSet<(SourceId, InstanceId)>>,
}

struct Lookup<'a>(&'a EditRecord);

impl BlobLookup for Lookup<'_> {
    fn lut(&self, r: &BlobRef) -> Option<Vec<[f32; 3]>> {
        let b = self.0.blobs.get(r)?;
        let n = b.width as usize;
        if b.channels < 3 || b.height as usize != n * n {
            return None;
        }
        let at = |i: usize| -> [f32; 3] {
            std::array::from_fn(|c| b.data.get(i * b.channels as usize + c))
        };
        let m = LUT_SIZE;
        let mut out = Vec::with_capacity(m * m * m);
        for bz in 0..m {
            for gy in 0..m {
                for rx in 0..m {
                    let p = [rx, gy, bz].map(|v| v as f32 / (m - 1) as f32 * (n - 1) as f32);
                    let i0 = p.map(|v| (v.floor() as usize).min(n - 1));
                    let f = [
                        p[0] - i0[0] as f32,
                        p[1] - i0[1] as f32,
                        p[2] - i0[2] as f32,
                    ];
                    let mut acc = [0.0f32; 3];
                    for k in 0..8 {
                        let o = [k & 1, (k >> 1) & 1, (k >> 2) & 1];
                        let q: [usize; 3] = std::array::from_fn(|a| (i0[a] + o[a]).min(n - 1));
                        let w: f32 = (0..3)
                            .map(|a| if o[a] == 1 { f[a] } else { 1.0 - f[a] })
                            .product();
                        let v = at(q[0] + q[1] * n + q[2] * n * n);
                        (0..3).for_each(|c| acc[c] += v[c] * w);
                    }
                    out.push(acc);
                }
            }
        }
        Some(out)
    }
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
            binned_sources: Mutex::default(),
            uploads: Mutex::new(Lru::new(DEFAULT_UPLOAD_BUDGET)),
            blob_tex: Mutex::default(),
            cache: Mutex::new(Lru::new(DEFAULT_CACHE_BUDGET)),
            mask_layers: Mutex::new(Lru::new(MASK_LAYER_BUDGET)),
            range_input_cache: Mutex::new(Lru::new(RANGE_INPUT_BUDGET)),
            range_mask_cache: Mutex::new(Lru::new(RANGE_MASK_BUDGET)),
            analysis_bases: Mutex::default(),
            probe_cache: Mutex::new(Lru::new(DEFAULT_PROBE_BUDGET)),
            probe_stats: Mutex::new(Lru::new(DEFAULT_PROBE_STAT_BUDGET)),
            proxy: Mutex::default(),
            proxy_builds: AtomicU64::new(0),
            probe_inputs: AtomicU64::new(0),
            range_inputs: AtomicU64::new(0),
            range_masks: AtomicU64::new(0),
            range_guided: AtomicU64::new(0),
            proxy_enabled: AtomicBool::new(true),
            encoders: Mutex::default(),
            max_tile: AtomicU32::new(max_tile),
            max_megapixels: AtomicU32::new(SourceImage::DEFAULT_MAX_MEGAPIXELS),
            zero_tex,
            tool_data: Mutex::default(),
            in_flight: Arc::default(),
            gpu_skips: Mutex::default(),
            migrate_skips: Mutex::default(),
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
        *eng.binned_sources.lock_ok() = self.binned_sources.lock_ok().clone();
        eng.set_max_tile(self.max_tile());
        eng.set_max_megapixels(self.max_megapixels());
        eng.set_cache_budget(self.cache_budget());
        eng.set_upload_budget(self.upload_budget());
        eng.proxy_enabled
            .store(self.proxy_enabled(), Ordering::Relaxed);
        *eng.tool_data.lock_ok() = self.tool_data();
        *eng.migrate_skips.lock_ok() = self.migrate_skips.lock_ok().clone();
        eng
    }

    pub fn skip_of(&self, rec: &EditRecord, inst: &Instance) -> Option<Skip> {
        self.tool_skip(inst).or_else(|| {
            let key = (rec.source.id.clone(), inst.id);
            if self.gpu_skips.lock_ok().contains(&key) {
                Some(Skip::GpuLost)
            } else {
                self.migrate_failed(rec, inst).then_some(Skip::MigrateFailed)
            }
        })
    }

    fn migrate_failed(&self, rec: &EditRecord, inst: &Instance) -> bool {
        (self.migrate_skips.lock_ok()).contains(&(rec.source.id.clone(), inst.id))
    }

    fn tool_skip(&self, inst: &Instance) -> Option<Skip> {
        match self.registry.tool(&inst.tool) {
            None => Some(Skip::Missing),
            Some(d) if inst.tool_version > d.version => Some(Skip::Newer {
                saved: inst.tool_version,
                loaded: d.version,
            }),
            Some(_) => None,
        }
    }

    pub fn skipped(&self, rec: &EditRecord) -> Vec<Skipped> {
        let demosaic = rec.raw.as_ref().map(|r| r.demosaic.id);
        (rec.instances().into_iter())
            .filter(|i| Some(i.id) != demosaic)
            .filter_map(|i| {
                Some(Skipped {
                    at: i.id,
                    tool: i.tool.clone(),
                    why: self.skip_of(rec, i)?,
                })
            })
            .collect()
    }

    fn runnable<'a>(&self, rec: &'a EditRecord) -> std::borrow::Cow<'a, EditRecord> {
        if self.skipped(rec).is_empty() {
            return std::borrow::Cow::Borrowed(rec);
        }
        fn keep(entries: &mut Vec<StackEntry>, runs: &dyn Fn(&Instance) -> bool) {
            entries.retain(|e| match e {
                StackEntry::Tool(i) => runs(i),
                StackEntry::Masked(_) => true,
            });
            for e in entries {
                if let StackEntry::Masked(m) = e {
                    m.mask.layers.retain(|l| runs(&l.source));
                    m.mask.modifiers.retain(|i| runs(i));
                    keep(&mut m.entries, runs);
                }
            }
        }
        let runs = |i: &Instance| self.skip_of(rec, i).is_none();
        let mut out = rec.clone();
        if let Some(raw) = &mut out.raw {
            raw.tools.retain(|i| runs(i));
        }
        keep(&mut out.stack, &runs);
        std::borrow::Cow::Owned(out)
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
        let mut rec = match store.load(&img.id)? {
            Some(r) => r,
            None => {
                let mut r = EditRecord::new(SourceRef {
                    id: img.id.clone(),
                    content_hash: img.content_hash,
                });
                self.init_raw(&img, &mut r)?;
                r
            }
        };
        self.upgrade(&mut rec);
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
            self.binned_sources.lock_ok().remove(&id);
            self.uploads
                .lock()
                .unwrap()
                .retain(|(source, _)| source != &id);
            self.cache.lock_ok().clear();
            self.mask_layers.lock_ok().clear();
            self.range_input_cache.lock_ok().clear();
            self.range_mask_cache.lock_ok().clear();
            self.probe_cache.lock_ok().clear();
            self.probe_stats.lock_ok().clear();
            self.blob_tex.lock_ok().clear();
            self.analysis_bases.lock_ok().remove(&id);
            let mut proxy = self.proxy.lock_ok();
            proxy.remove(&(id.clone(), false));
            proxy.remove(&(id, true));
        }
    }

    pub fn remove_source(&self, id: &str) {
        if self.sources.lock_ok().remove(id).is_none() {
            return;
        }
        self.binned_sources.lock_ok().remove(id);
        self.uploads
            .lock()
            .unwrap()
            .retain(|(source, _)| source != id);
        self.cache.lock_ok().clear();
        self.mask_layers.lock_ok().clear();
        self.range_input_cache.lock_ok().clear();
        self.range_mask_cache.lock_ok().clear();
        self.probe_cache.lock_ok().clear();
        self.probe_stats.lock_ok().clear();
        self.blob_tex.lock_ok().clear();
        self.analysis_bases.lock_ok().remove(id);
        let mut proxy = self.proxy.lock_ok();
        proxy.remove(&(id.to_string(), false));
        proxy.remove(&(id.to_string(), true));
    }

    pub fn clear_sources(&self) {
        self.sources.lock_ok().clear();
        self.binned_sources.lock_ok().clear();
        self.uploads.lock_ok().clear();
        self.cache.lock_ok().clear();
        self.mask_layers.lock_ok().clear();
        self.range_input_cache.lock_ok().clear();
        self.range_mask_cache.lock_ok().clear();
        self.probe_cache.lock_ok().clear();
        self.probe_stats.lock_ok().clear();
        self.blob_tex.lock_ok().clear();
        self.analysis_bases.lock_ok().clear();
        self.proxy.lock_ok().clear();
    }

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

    pub fn upgrade(&self, rec: &mut EditRecord) {
        rec.format_version = rec.format_version.max(crate::edit::FORMAT_VERSION);
        let mut failed = Vec::new();
        for inst in rec.instances_mut() {
            if let Some(def) = self.registry.tool(&inst.tool)
                && inst.tool_version < def.version
            {
                if let Some(m) = &def.callbacks.migrate {
                    match m(inst.tool_version, inst.params.clone()) {
                        Ok(p) => inst.params = p,
                        Err(_) => {
                            failed.push(inst.id);
                            continue;
                        }
                    }
                }
                inst.tool_version = def.version;
            }
        }
        let mut skips = self.migrate_skips.lock_ok();
        skips.retain(|(src, _)| *src != rec.source.id);
        skips.extend(failed.into_iter().map(|id| (rec.source.id.clone(), id)));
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
        self.validate_with(rec, src.as_deref())
    }

    fn validate_with(&self, rec: &EditRecord, src: Option<&SourceImage>) -> Vec<Issue> {
        let mut issues = Vec::new();
        let err = |at: Option<InstanceId>, msg: String| Issue::Error { at, msg };
        // An instance render skips ([`Skip`]) is not checked: it stays as it was saved.
        let check = |inst: &Instance, issues: &mut Vec<Issue>| -> Option<Arc<ToolDef>> {
            let def = self.registry.tool_arc(&inst.tool)?;
            if inst.tool_version > def.version || self.migrate_failed(rec, inst) {
                return None;
            }
            for (k, v) in &inst.params.0 {
                match def.params.iter().find(|p| &p.key == k) {
                    None => issues.push(err(Some(inst.id), format!("unknown param `{k}`"))),
                    Some(p) if !p.kind.accepts(v) => issues.push(err(
                        Some(inst.id),
                        format!("param `{k}` has the wrong type"),
                    )),
                    _ => {}
                }
            }
            Some(def)
        };
        if let Some(raw) = &rec.raw {
            // Nothing develops without the demosaic, so it can't be skipped.
            match self.tool_skip(&raw.demosaic) {
                Some(Skip::Missing) => issues.push(err(
                    Some(raw.demosaic.id),
                    format!("unknown tool `{}`", raw.demosaic.tool),
                )),
                Some(Skip::Newer { saved, .. }) => issues.push(err(
                    Some(raw.demosaic.id),
                    format!("saved with newer `{}` v{saved}", raw.demosaic.tool),
                )),
                Some(Skip::GpuLost | Skip::MigrateFailed) | None => {}
            }
            if self.migrate_failed(rec, &raw.demosaic) {
                issues.push(err(
                    Some(raw.demosaic.id),
                    format!("`{}` can't read this edit's settings", raw.demosaic.tool),
                ));
            }
            if let Some(d) = check(&raw.demosaic, &mut issues) {
                let cfa = src.and_then(|s| match &s.pixels {
                    SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
                    _ => None,
                });
                match (&d.kind, cfa) {
                    (ToolKind::Demosaic(dm), Some(cfa)) if !dm.supports(&cfa) => issues.push(err(
                        Some(raw.demosaic.id),
                        format!(
                            "`{}` does not support the {}×{} CFA of this source",
                            d.id, cfa.width, cfa.height
                        ),
                    )),
                    (ToolKind::Demosaic(_), _) => {}
                    _ => issues.push(err(
                        Some(raw.demosaic.id),
                        format!("`{}` is not a demosaic tool", d.id),
                    )),
                }
            }
            for t in &raw.tools {
                if let Some(d) = check(t, &mut issues)
                    && (d.input != InputKind::Mosaic || matches!(d.kind, ToolKind::Demosaic(_)))
                {
                    issues.push(err(
                        Some(t.id),
                        format!(
                            "`{}` is not a Mosaic tool; it can't be in the raw block",
                            d.id
                        ),
                    ));
                }
            }
        }
        fn walk(entries: &[StackEntry], in_mask: bool, issues: &mut Vec<Issue>, check: &CheckFn) {
            let err = |at, msg| Issue::Error { at: Some(at), msg };
            let ids: Vec<Option<crate::tool::ToolId>> = entries
                .iter()
                .map(|e| match e {
                    StackEntry::Tool(i) if i.enabled => Some(i.tool.clone()),
                    _ => None,
                })
                .collect();
            for (idx, e) in entries.iter().enumerate() {
                match e {
                    StackEntry::Tool(inst) => {
                        let Some(d) = check(inst, issues) else {
                            continue;
                        };
                        if d.input == InputKind::Mosaic {
                            issues.push(err(
                                inst.id,
                                format!("`{}` needs mosaic input; put it in the raw block", d.id),
                            ));
                        }
                        if d.output == ToolOutput::Mask {
                            issues.push(err(
                                inst.id,
                                format!("`{}` is a mask tool; use it inside a mask", d.id),
                            ));
                        }
                        if in_mask && d.changes_frame() {
                            issues.push(err(
                                inst.id,
                                format!("`{}` changes the frame; not allowed inside a mask", d.id),
                            ));
                        }
                        if inst.enabled {
                            for a in &d.advisories {
                                let (other, before) = match a {
                                    Advisory::Before(t) => (t, true),
                                    Advisory::After(t) => (t, false),
                                };
                                let pos = ids.iter().position(|i| i.as_ref() == Some(other));
                                let bad = match pos {
                                    Some(p) if before => p < idx,
                                    Some(p) => p > idx,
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
                        }
                    }
                    StackEntry::Masked(ms) => {
                        for l in &ms.mask.layers {
                            if let Some(d) = check(&l.source, issues)
                                && (d.output != ToolOutput::Mask || d.input == InputKind::Mask)
                            {
                                issues.push(err(
                                    l.source.id,
                                    format!("`{}` is not a mask source", d.id),
                                ));
                            }
                        }
                        for m in &ms.mask.modifiers {
                            if let Some(d) = check(m, issues)
                                && d.input != InputKind::Mask
                            {
                                issues
                                    .push(err(m.id, format!("`{}` is not a mask modifier", d.id)));
                            }
                        }
                        walk(&ms.entries, true, issues, check);
                    }
                }
            }
        }
        walk(&rec.stack, false, &mut issues, &check);
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        for (r, b) in &rec.blobs {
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
        if let Some(entry) = self.binned_sources.lock_ok().get(id) {
            return entry.clone();
        }
        let built = crate::raw::quick_bin_factor(full.size, full.cfa_period())
            .map(|bin| Arc::new(crate::raw::bin_source_image(full, bin)));
        let still_present = self
            .sources
            .lock()
            .unwrap()
            .get(id)
            .is_some_and(|s| s.content_hash == full.content_hash && s.size == full.size);
        if still_present {
            self.binned_sources
                .lock()
                .unwrap()
                .insert(id.clone(), built.clone());
        }
        built
    }

    fn resolve_render_source(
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

    fn check_valid_src(&self, rec: &EditRecord, src: Option<&SourceImage>) -> Result<()> {
        let errors: Vec<Issue> = self
            .validate_with(rec, src)
            .into_iter()
            .filter(|i| matches!(i, Issue::Error { .. }))
            .collect();
        if errors.is_empty() {
            Ok(())
        } else {
            Err(EngineError::Invalid(errors))
        }
    }

    pub(crate) fn def(&self, inst: &Instance) -> Result<Arc<ToolDef>> {
        self.registry
            .tool_arc(&inst.tool)
            .ok_or_else(|| EngineError::UnknownTool(inst.tool.0.clone()))
    }

    fn ctx_for_src(
        src: &SourceImage,
        scale: f32,
        frame: Frame,
        data: ToolData,
        warp: Option<&Arc<LensWarp>>,
    ) -> Ctx {
        Ctx {
            scale: src.scale_for_full_res_source_px(scale),
            source_size: src.size,
            frame: frame.rect(),
            lens: src.lens.clone(),
            shading: src.shading.clone(),
            lens_warp: warp.filter(|_| frame == source_frame(src.size)).cloned(),
            as_shot: src.as_shot,
            data,
        }
    }

    pub(crate) fn lens_warp(&self, rec: &EditRecord, src: &SourceImage) -> Option<Arc<LensWarp>> {
        let w = src.lens_warp.as_ref()?;
        let parts = rec
            .raw
            .as_ref()?
            .tools
            .iter()
            .filter(|t| t.enabled)
            .find_map(|t| {
                let def = self.registry.tool(&t.tool)?;
                def.callbacks.lens_warp.as_ref().map(|f| f(&t.params))
            })?;
        crate::warp::select(w, parts)
    }

    pub fn set_tool_data<T: std::any::Any + Send + Sync>(&self, value: T) {
        let mut data = self.tool_data.lock_ok();
        *data = data.with(value);
        self.clear_caches();
        self.analysis_bases.lock_ok().clear();
        self.proxy.lock_ok().clear();
    }

    pub(crate) fn tool_data(&self) -> ToolData {
        self.tool_data.lock_ok().clone()
    }

    fn plan_for(
        &self,
        rec: &EditRecord,
        src: &SourceImage,
        scale: f32,
        tool_data: ToolData,
    ) -> Result<Plan> {
        self.check_valid_src(rec, Some(src))?;
        let mut plan = Plan {
            uniforms: HashMap::new(),
            frames: HashMap::new(),
            frames_out: HashMap::new(),
            probes: HashMap::new(),
            final_frame: source_frame(src.size),
            res: Resources::default(),
            tool_data,
            warp: self.lens_warp(rec, src),
        };
        let lookup = Lookup(rec);
        let start = source_frame(src.size);
        let mut ser = |plan: &mut Plan, inst: &Instance, frame: Frame, scale: f32| -> Result<()> {
            let def = self.def(inst)?;
            if !(inst.enabled && inst.is_identity(&def)) {
                let mut cx = SerializeCtx {
                    scale: src.scale_for_full_res_source_px(scale),
                    res: &mut plan.res,
                    blobs: &lookup,
                };
                let bytes = serialize_params(
                    &def.params,
                    &inst.params,
                    inst.opacity,
                    inst.blend.code(),
                    frame.pt,
                    &mut cx,
                );
                plan.uniforms.insert(inst.id, bytes);
            }
            plan.frames.insert(inst.id, frame);
            Ok(())
        };
        if let Some(raw) = &rec.raw {
            for t in raw.tools.iter().chain([&raw.demosaic]) {
                ser(&mut plan, t, start, 1.0)?;
            }
        }
        #[allow(clippy::too_many_arguments)]
        fn walk(
            eng: &Engine,
            src: &SourceImage,
            entries: &[StackEntry],
            mut frame: Frame,
            scale: f32,
            plan: &mut Plan,
            ser: &mut dyn FnMut(&mut Plan, &Instance, Frame, f32) -> Result<()>,
        ) -> Result<Frame> {
            for e in entries {
                match e {
                    StackEntry::Tool(inst) => {
                        ser(plan, inst, frame, scale)?;
                        let def = eng.def(inst)?;
                        if inst.enabled && def.changes_frame() && !inst.is_identity(&def) {
                            let bounds = def.callbacks.bounds.as_ref().ok_or_else(|| {
                                EngineError::Other(format!(
                                    "`{}` changes the frame but has no bounds callback",
                                    def.id
                                ))
                            })?;
                            let ctx = Engine::ctx_for_src(
                                src,
                                scale,
                                frame,
                                plan.tool_data.clone(),
                                plan.warp.as_ref(),
                            );
                            let r = bounds(&inst.params, &ctx, frame.rect());
                            frame = Frame {
                                pt: [r.width().max(1e-4), r.height().max(1e-4)],
                            };
                        }
                        plan.frames_out.insert(inst.id, frame);
                    }
                    StackEntry::Masked(ms) => {
                        plan.frames.insert(ms.id, frame);
                        for l in &ms.mask.layers {
                            ser(plan, &l.source, frame, scale)?;
                        }
                        for m in &ms.mask.modifiers {
                            ser(plan, m, frame, scale)?;
                        }
                        walk(eng, src, &ms.entries, frame, scale, plan, ser)?;
                    }
                }
            }
            Ok(frame)
        }
        plan.final_frame = walk(self, src, &rec.stack, start, scale, &mut plan, &mut ser)?;
        Ok(plan)
    }

    fn upload_core(&self, res: &Resources) -> CoreRes {
        let rows = res.atlas_rows.len().max(1);
        let mut atlas = vec![[0.0f32; 4]; ATLAS_WIDTH * rows];
        for (r, row) in res.atlas_rows.iter().enumerate() {
            atlas[r * ATLAS_WIDTH..(r + 1) * ATLAS_WIDTH].copy_from_slice(row);
        }
        let atlas = Img::upload(
            &self.gpu,
            Size::new(ATLAS_WIDTH as u32, rows as u32),
            wgpu::TextureFormat::Rgba32Float,
            &atlas,
            "atlas",
        );
        let n = res.luts.len().max(1);
        let depth = (LUT_SIZE * n) as u32;
        let lut_tex = self.gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("luts"),
            size: wgpu::Extent3d {
                width: LUT_SIZE as u32,
                height: LUT_SIZE as u32,
                depth_or_array_layers: depth,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba32Float,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        if !res.luts.is_empty() {
            let flat: Vec<f32> = res
                .luts
                .iter()
                .flatten()
                .flat_map(|c| [c[0], c[1], c[2], 1.0])
                .collect();
            self.gpu.queue.write_texture(
                lut_tex.as_image_copy(),
                bytemuck::cast_slice(&flat),
                wgpu::TexelCopyBufferLayout {
                    offset: 0,
                    bytes_per_row: Some(LUT_SIZE as u32 * 16),
                    rows_per_image: Some(LUT_SIZE as u32),
                },
                wgpu::Extent3d {
                    width: LUT_SIZE as u32,
                    height: LUT_SIZE as u32,
                    depth_or_array_layers: depth,
                },
            );
        }
        let mut data = res.data.clone();
        if data.is_empty() {
            data.push(0.0);
        }
        CoreRes {
            atlas,
            lut: lut_tex.create_view(&Default::default()),
            data: storage(&self.gpu, bytemuck::cast_slice(&data)),
            no_probe_data: Img::upload(
                &self.gpu,
                Size::new(1, 1),
                wgpu::TextureFormat::R32Float,
                &[[0.0; 4]],
                "no probe data",
            ),
        }
    }

    pub(crate) fn unit(
        &self,
        key: String,
        build: impl FnOnce() -> std::result::Result<Unit, ShaderError>,
    ) -> Result<Arc<Unit>> {
        if let Some(u) = self.units.lock_ok().get(&key) {
            return Ok(u.clone());
        }
        let u = Arc::new(build()?);
        self.units.lock_ok().insert(key, u.clone());
        Ok(u)
    }

    pub(crate) fn blob_view(&self, rec: &EditRecord, r: Option<&BlobRef>) -> Img {
        let Some(r) = r else {
            return self.zero_tex.clone();
        };
        if let Some(t) = self.blob_tex.lock_ok().get(r) {
            return t.clone();
        }
        let Some(b) = rec.blobs.get(r) else {
            return self.zero_tex.clone();
        };
        let ch = b.channels.max(1) as usize;
        let px: Vec<[f32; 4]> = b
            .data
            .to_f32()
            .chunks(ch)
            .map(|c| {
                std::array::from_fn(|i| {
                    if i < ch {
                        c[i]
                    } else if i == 3 {
                        1.0
                    } else {
                        0.0
                    }
                })
            })
            .collect();
        let img = Img::upload(
            &self.gpu,
            Size::new(b.width, b.height),
            wgpu::TextureFormat::Rgba32Float,
            &px,
            "blob",
        );
        self.blob_tex.lock_ok().insert(r.clone(), img.clone());
        img
    }

    fn executor_with<'a>(
        &'a self,
        rec: &'a EditRecord,
        src: Arc<SourceImage>,
        req: RenderRequest,
        stop: Option<Stop>,
        caching: bool,
    ) -> Result<Exec<'a>> {
        self.executor_with_data(rec, src, req, stop, caching, self.tool_data())
    }

    pub(crate) fn executor_with_data<'a>(
        &'a self,
        rec: &'a EditRecord,
        src: Arc<SourceImage>,
        req: RenderRequest,
        stop: Option<Stop>,
        caching: bool,
        tool_data: ToolData,
    ) -> Result<Exec<'a>> {
        let mut plan = self.plan_for(rec, &src, req.scale, tool_data)?;
        self.compute_probes(rec, &src, &mut plan, stop)?;
        let core = self.upload_core(&plan.res);
        let proxy_scale = req.develop_scale();
        let mut ex = Exec::new(self, rec, src, req.scale, proxy_scale, plan, core, stop);
        ex.caching = caching;
        Ok(ex)
    }

    fn compute_probes(
        &self,
        rec: &EditRecord,
        src: &Arc<SourceImage>,
        plan: &mut Plan,
        stop: Option<Stop>,
    ) -> Result<()> {
        let mut walk = ProbeWalk {
            mode: ProbeMode::Compute,
            frames: &plan.frames,
            probes: &mut plan.probes,
            probe_scale: (PROBE_LONG_EDGE / src.size.long_edge().max(1) as f32).min(1.0),
            tool_data: plan.tool_data.clone(),
        };
        self.collect_raw_probes(rec, src, &mut walk)?;
        let mut prefix: Vec<StackEntry> = Vec::new();
        self.collect_probes(rec, src, &rec.stack, &mut prefix, stop, &mut walk)
            .map(|_| ())
    }

    fn collect_raw_probes(
        &self,
        rec: &EditRecord,
        src: &Arc<SourceImage>,
        walk: &mut ProbeWalk,
    ) -> Result<()> {
        let Some(raw) = &rec.raw else {
            return Ok(());
        };
        for (i, inst) in raw.tools.iter().enumerate() {
            let def = self.def(inst)?;
            if !inst.enabled || inst.is_identity(&def) {
                continue;
            }
            let Some(fp) = &def.callbacks.frame_probe else {
                continue;
            };
            let mut before = EditRecord::new(rec.source.clone());
            before.working = rec.working;
            before.raw = Some(RawBlock {
                demosaic: raw.demosaic.clone(),
                tools: raw.tools[..i].to_vec(),
            });
            before.output = rec.output.clone();
            before.blobs = rec.blobs.clone();
            before.next_id = rec.next_id;
            self.walk_probe(
                walk,
                fp,
                inst,
                &def,
                &before,
                src,
                &[],
                source_frame(src.size),
            )?;
        }
        Ok(())
    }

    fn collect_probes(
        &self,
        rec: &EditRecord,
        src: &Arc<SourceImage>,
        entries: &[StackEntry],
        prefix: &mut Vec<StackEntry>,
        stop: Option<Stop>,
        walk: &mut ProbeWalk,
    ) -> Result<bool> {
        for e in entries {
            match e {
                StackEntry::Tool(inst) => {
                    if inst.enabled {
                        if stop == Some(Stop::Before(inst.id)) {
                            return Ok(true);
                        }
                        let def = self.def(inst)?;
                        if !inst.is_identity(&def)
                            && let Some(fp) = &def.callbacks.frame_probe
                        {
                            let frame = walk
                                .frames
                                .get(&inst.id)
                                .copied()
                                .unwrap_or_else(|| source_frame(src.size));
                            self.walk_probe(walk, fp, inst, &def, rec, src, prefix, frame)?;
                        }
                        if stop == Some(Stop::After(inst.id)) {
                            return Ok(true);
                        }
                    }
                    prefix.push(e.clone());
                }
                StackEntry::Masked(ms) => {
                    if ms.enabled || asks_mask_in(stop, ms) {
                        if stop == Some(Stop::Before(ms.id)) || stop == Some(Stop::MaskOf(ms.id)) {
                            return Ok(true);
                        }
                        let mut inner_prefix = prefix.clone();
                        if self.collect_probes(rec, src, &ms.entries, &mut inner_prefix, stop, walk)? {
                            return Ok(true);
                        }
                        if stop == Some(Stop::After(ms.id)) {
                            return Ok(true);
                        }
                    }
                    prefix.push(e.clone());
                }
            }
        }
        Ok(false)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk_probe(
        &self,
        walk: &mut ProbeWalk,
        fp: &FrameProbe,
        inst: &Instance,
        def: &ToolDef,
        input_rec: &EditRecord,
        src: &Arc<SourceImage>,
        prefix: &[StackEntry],
        frame: Frame,
    ) -> Result<()> {
        if matches!(walk.mode, ProbeMode::Lookup(id) if id != inst.id) {
            return Ok(());
        }
        let warp = (!sees_captured_frame(def))
            .then(|| self.lens_warp(input_rec, src))
            .flatten();
        let ctx = Self::ctx_for_src(src, walk.probe_scale, frame, walk.tool_data.clone(), warp.as_ref());
        let key = Self::probe_input_key(src, input_rec, prefix, walk.tool_data.generation());
        let needed = (fp.needed)(&inst.params, &ctx);
        let stat_key = Self::probe_stat_key(key, def, &inst.params, needed);
        let value = match walk.mode {
            ProbeMode::Lookup(_) => match self.probe_stats.lock_ok().get(&stat_key) {
                Some(v) => v,
                None => return Ok(()),
            },
            ProbeMode::Compute => {
                let probe = Probe { key, stat_key, needed };
                self.run_probe(fp, inst, def, input_rec, src, prefix, walk.probe_scale, ctx, probe)?
            }
        };
        walk.probes.insert(inst.id, PlannedProbe::new(value));
        Ok(())
    }

    fn probe_stat_key(key: u64, def: &ToolDef, params: &Params, needed: bool) -> u64 {
        mix(key, mix(def.probe_key(params), needed as u64))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_probe(
        &self,
        fp: &FrameProbe,
        inst: &Instance,
        def: &ToolDef,
        input_rec: &EditRecord,
        src: &Arc<SourceImage>,
        prefix: &[StackEntry],
        probe_scale: f32,
        ctx: Ctx,
        probe: Probe,
    ) -> Result<Arc<ProbeValue>> {
        let Probe { key, stat_key, needed } = probe;
        if let Some(v) = self.probe_stats.lock_ok().get(&stat_key) {
            return Ok(v);
        }
        let input = if needed {
            (*self.probe_input(input_rec, src, prefix, probe_scale, key, &ctx.data)?).clone()
        } else {
            CpuImage {
                size: Size::new(0, 0),
                data: Vec::new(),
            }
        };
        let value = (fp.compute)(
            &inst.params,
            &ProbeCtx {
                input,
                working: input_rec.working,
                ctx,
            },
        );
        if value.data.len() > ProbeValue::MAX_DATA {
            return Err(EngineError::Other(format!(
                "`{}` frame probe returned {} values; the limit is {}",
                def.id,
                value.data.len(),
                ProbeValue::MAX_DATA
            )));
        }
        let value = Arc::new(value);
        let bytes = 64 + 4 * value.data.len() as u64;
        self.probe_stats
            .lock()
            .unwrap()
            .put(stat_key, value.clone(), bytes);
        Ok(value)
    }

    pub(crate) fn probe_input_key(
        src: &SourceImage,
        rec: &EditRecord,
        prefix: &[StackEntry],
        data_gen: u64,
    ) -> u64 {
        let raw = rec.raw.as_ref().map_or(0, |r| r.render_key());
        mix(
            mix(src.content_hash, hash_of(&(src.size, data_gen))),
            mix(
                mix(hash_of(&rec.working), raw),
                crate::edit::entries_render_key(prefix),
            ),
        )
    }

    pub(crate) fn record_with_stack(rec: &EditRecord, stack: Vec<StackEntry>) -> EditRecord {
        let mut r = EditRecord::new(rec.source.clone());
        r.working = rec.working;
        r.raw = rec.raw.clone();
        r.stack = stack;
        r.output = rec.output.clone();
        r.blobs = rec.blobs.clone();
        r.next_id = rec.next_id;
        r
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "private plumbing: source, stack, scale, sink"
    )]
    pub(crate) fn render_prefix(
        &self,
        rec: &EditRecord,
        src: Arc<SourceImage>,
        prefix: &[StackEntry],
        scale: f32,
        tool_data: ToolData,
        base: Option<(Img, f32)>,
        mut sink: impl FnMut(&mut Exec, Region, Region, Region) -> Result<()>,
    ) -> Result<()> {
        let prefix_rec = Self::record_with_stack(rec, prefix.to_vec());
        let req = RenderRequest::full(scale);
        let mut ex = self.executor_with_data(&prefix_rec, src, req, None, false, tool_data)?;
        ex.set_direct();
        if let Some((img, scale)) = base {
            ex.set_base(img, scale);
        }
        let out = self.out_region(&ex.plan, ex.long_edge, req);
        for tile in self.tiles(&ex, out)? {
            let rect = tile.intersect(out);
            if rect.is_empty() {
                continue;
            }
            sink(&mut ex, tile, rect, out)?;
        }
        self.gpu.wait()?;
        Ok(())
    }

    fn probe_input(
        &self,
        rec: &EditRecord,
        src: &Arc<SourceImage>,
        prefix: &[StackEntry],
        probe_scale: f32,
        key: u64,
        tool_data: &ToolData,
    ) -> Result<Arc<CpuImage>> {
        if let Some(hit) = self.probe_cache.lock_ok().get(&key) {
            return Ok(hit);
        }
        self.probe_inputs.fetch_add(1, Ordering::Relaxed);
        let mut size = Size::new(0, 0);
        let mut data: Vec<[f32; 4]> = Vec::new();
        self.render_prefix(
            rec,
            src.clone(),
            prefix,
            probe_scale,
            tool_data.clone(),
            None,
            |ex, tile, rect, frame_out| {
                let frm = ex.run_tile(tile)?;
                let px = frm.img.read(&self.gpu)?;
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
        let img = Arc::new(CpuImage { size, data });
        let bytes = (size.w as u64) * (size.h as u64) * 16;
        self.probe_cache
            .lock()
            .unwrap()
            .put(key, img.clone(), bytes);
        Ok(img)
    }

    fn run_full<'a>(
        &'a self,
        rec: &'a EditRecord,
        scale: f32,
        stop: Option<Stop>,
    ) -> Result<(Frm, Exec<'a>, bool)> {
        self.gpu.with_error_scopes(|| {
            let src = self.source(rec)?;
            let mut ex = self.executor_with(rec, src, RenderRequest::full(scale), stop, false)?;
            let (frm, stopped) = match ex.run(Region::new(0, 0, 0, 0), true)? {
                Flow::Done(f) => (f, false),
                Flow::Stopped(f) => (f, true),
            };
            self.gpu.wait()?;
            Ok((frm, ex, stopped))
        })
    }

    fn read_frame(&self, frm: &Frm, long_edge: f32, scale: f32) -> Result<(Size, Vec<[f32; 4]>)> {
        self.gpu.with_error_scopes(|| {
            let px = frm.frame.px(long_edge, scale);
            let full = frm.img.read(&self.gpu)?;
            let w = frm.img.size.w as usize;
            let data = (0..px.h as usize)
                .flat_map(|y| full[y * w..y * w + px.w as usize].iter().copied())
                .collect();
            Ok((px, data))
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

    pub fn set_cache_budget(&self, bytes: u64) {
        self.cache.lock_ok().set_budget(bytes);
        let mask_layers_up_to_half = (bytes / 2).min(MASK_LAYER_BUDGET);
        self.mask_layers.lock_ok().set_budget(mask_layers_up_to_half);
    }

    pub fn cache_budget(&self) -> u64 {
        self.cache.lock_ok().budget()
    }

    pub fn set_upload_budget(&self, bytes: u64) {
        self.uploads.lock_ok().set_budget(bytes);
    }

    pub fn upload_budget(&self) -> u64 {
        self.uploads.lock_ok().budget()
    }

    pub fn cache_bytes(&self) -> u64 {
        self.cache.lock_ok().bytes()
    }

    pub fn upload_bytes(&self) -> u64 {
        self.uploads.lock_ok().bytes()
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
        let proxy_bytes = self
            .proxy
            .lock()
            .unwrap()
            .values()
            .map(|e| crate::exec::img_bytes(&e.img))
            .sum();
        let cache = self.cache.lock_ok();
        let uploads = self.uploads.lock_ok();
        DebugStats {
            cache_entries: cache.len(),
            cache_bytes: cache.bytes(),
            upload_entries: uploads.len(),
            upload_bytes: uploads.bytes(),
            proxy_bytes,
            proxy_builds: self.proxy_builds.load(Ordering::Relaxed),
            probe_inputs: self.probe_inputs.load(Ordering::Relaxed),
            range_inputs: self.range_inputs.load(Ordering::Relaxed),
            range_masks: self.range_masks.load(Ordering::Relaxed),
            range_guided: self.range_guided.load(Ordering::Relaxed),
            units: self.units.lock_ok().len(),
            pipelines: self.pipelines.len(),
            uploaded_bytes: crate::gpu::uploaded_bytes(),
        }
    }

    pub fn clear_caches(&self) {
        self.cache.lock_ok().clear();
        self.mask_layers.lock_ok().clear();
        self.range_input_cache.lock_ok().clear();
        self.range_mask_cache.lock_ok().clear();
        self.probe_cache.lock_ok().clear();
        self.probe_stats.lock_ok().clear();
    }

    pub fn clear_uploads(&self) {
        self.uploads.lock_ok().clear();
    }

    pub fn is_gpu_lost(&self) -> bool {
        self.gpu.is_lost()
    }

    pub fn gpu_loss_suspects(&self) -> Vec<GpuSuspect> {
        self.in_flight.suspects()
    }

    pub fn set_gpu_skips(&self, skips: impl IntoIterator<Item = (SourceId, InstanceId)>) {
        *self.gpu_skips.lock_ok() = skips.into_iter().collect();
    }

    #[cfg(feature = "test-util")]
    pub fn debug_hang(&self, suspects: Vec<GpuSuspect>) {
        self.in_flight.hang(suspects);
    }

    #[cfg(feature = "test-util")]
    pub fn set_loop_budget(&self, on: bool) {
        self.pipelines.set_budget(on);
    }

    fn out_region(&self, plan: &Plan, long: f32, req: RenderRequest) -> Region {
        match req.roi {
            None => {
                let px = plan.final_frame.px(long, req.scale);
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
        let rec = self.runnable(rec);
        let rec = &*rec;
        let (src, req) = self.resolve_render_source(rec, req)?;
        let plan = self.plan_for(rec, &src, req.scale, self.tool_data())?;
        let long = src.size.long_edge() as f32;
        Ok(self.out_region(&plan, long, req).size())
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

    fn render_tiles(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        caching: bool,
        sink: impl FnMut(&Frm, Region, Region, &CoreRes) -> Result<()>,
    ) -> Result<RenderStats> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let (src, req) = self.resolve_render_source(rec, req)?;
        self.gpu.with_error_scopes(|| {
            let mut ex = self.executor_with(rec, src, req, None, caching)?;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            self.render_tiles_from(&mut ex, out, sink)
        })
    }

    fn render_tiles_from(
        &self,
        ex: &mut Exec,
        out: Region,
        mut sink: impl FnMut(&Frm, Region, Region, &CoreRes) -> Result<()>,
    ) -> Result<RenderStats> {
        for tile in self.tiles(ex, out)? {
            let rect = tile.intersect(out);
            if rect.is_empty() {
                continue;
            }
            let frm = ex.run_tile(tile)?;
            ex.stats.tiles += 1;
            sink(&frm, rect, out, &ex.core)?;
        }
        self.gpu.wait()?;
        Ok(ex.stats)
    }

    fn tile_texture(&self, size: Size, format: wgpu::TextureFormat) -> wgpu::Texture {
        self.gpu.device.create_texture(&wgpu::TextureDescriptor {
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

    pub fn render(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        into: &wgpu::Texture,
    ) -> Result<RenderStats> {
        let view = into.create_view(&Default::default());
        self.render_tiles(rec, req, true, |frm, rect, out, core| {
            let scissor = Region::new(rect.x - out.x, rect.y - out.y, rect.w, rect.h);
            let texel = [out.x - frm.origin[0], out.y - frm.origin[1]];
            self.encode(
                &frm.img,
                &rec.working,
                &rec.output,
                texel,
                out.origin(),
                core,
                &view,
                into.format(),
                Some(scissor),
            );
            Ok(())
        })
    }

    pub fn render_texture(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(wgpu::Texture, RenderStats)> {
        self.render_texture_unless(rec, req, &|| false)
    }

    pub fn render_texture_unless(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        stale: &(dyn Fn() -> bool + Sync),
    ) -> Result<(wgpu::Texture, RenderStats)> {
        self.render_texture_live(rec, req, stale, None)
    }

    pub fn render_texture_live(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        stale: &(dyn Fn() -> bool + Sync),
        live: Option<InstanceId>,
    ) -> Result<(wgpu::Texture, RenderStats)> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let (src, req) = self.resolve_render_source(rec, req)?;
        self.gpu.with_error_scopes(|| {
            let mut ex = self.executor_with(rec, src, req, None, true)?;
            ex.stale = Some(stale);
            ex.live = live;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            if out.size().w == 0 || out.size().h == 0 {
                return Err(EngineError::Other("render: empty output".into()));
            }
            let tex = display_texture(&self.gpu.device, out.size());
            let view = tex.create_view(&Default::default());
            let stats = self.render_tiles_from(&mut ex, out, |frm, rect, out, core| {
                let scissor = Region::new(rect.x - out.x, rect.y - out.y, rect.w, rect.h);
                let texel = [out.x - frm.origin[0], out.y - frm.origin[1]];
                self.encode(
                    &frm.img,
                    &rec.working,
                    &rec.output,
                    texel,
                    out.origin(),
                    core,
                    &view,
                    tex.format(),
                    Some(scissor),
                );
                Ok(())
            })?;
            Ok((tex, stats))
        })
    }

    pub fn render_pixels(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(Pixels, RenderStats)> {
        self.render_pixels_with(rec, req, true)
    }

    fn render_pixels_with(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        caching: bool,
    ) -> Result<(Pixels, RenderStats)> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let (src, req) = self.resolve_render_source(rec, req)?;
        self.gpu.with_error_scopes(|| {
            let mut ex = self.executor_with(rec, src, req, None, caching)?;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            let size = out.size();
            let mut data = vec![[0.0f32; 4]; (size.w * size.h) as usize];
            let stats = self.render_tiles_from(&mut ex, out, |frm, rect, out, core| {
                let tex = self.tile_texture(rect.size(), wgpu::TextureFormat::Rgba32Float);
                let view = tex.create_view(&Default::default());
                let texel = [rect.x - frm.origin[0], rect.y - frm.origin[1]];
                self.encode(
                    &frm.img,
                    &rec.working,
                    &rec.output,
                    texel,
                    rect.origin(),
                    core,
                    &view,
                    tex.format(),
                    None,
                );
                let px = read_texture(&self.gpu, &tex)?;
                let (w, ox, oy) = (
                    rect.w as usize,
                    (rect.x - out.x) as usize,
                    (rect.y - out.y) as usize,
                );
                for y in 0..rect.h as usize {
                    let dst = (oy + y) * size.w as usize + ox;
                    data[dst..dst + w].copy_from_slice(&px[y * w..(y + 1) * w]);
                }
                Ok(())
            })?;
            Ok((Pixels { size, data }, stats))
        })
    }

    pub fn render_pixels_native(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(Size, RenderedPixels, RenderStats)> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let depth = rec.output.bit_depth;
        let format = encode_format(depth);
        let (src, req) = self.resolve_render_source(rec, req)?;
        self.gpu.with_error_scopes(|| {
            let mut ex = self.executor_with(rec, src, req, None, true)?;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            let size = out.size();
            let bpp = match depth {
                BitDepth::U8 | BitDepth::U10 => 4,
                BitDepth::U16 | BitDepth::F16 => 8,
            };
            let mut data = vec![0u8; (size.w as usize) * (size.h as usize) * bpp];
            let stats = self.render_tiles_from(&mut ex, out, |frm, rect, out, core| {
                let tex = self.tile_texture(rect.size(), format);
                let view = tex.create_view(&Default::default());
                let texel = [rect.x - frm.origin[0], rect.y - frm.origin[1]];
                self.encode(
                    &frm.img,
                    &rec.working,
                    &rec.output,
                    texel,
                    rect.origin(),
                    core,
                    &view,
                    format,
                    None,
                );
                let raw = match depth {
                    BitDepth::U16 => read_texture(&self.gpu, &tex)?
                        .iter()
                        .flatten()
                        .flat_map(|&v| to_u16(v).to_ne_bytes())
                        .collect(),
                    _ => read_texture_raw(&self.gpu, &tex)?,
                };
                let (w, ox, oy) = (
                    rect.w as usize,
                    (rect.x - out.x) as usize,
                    (rect.y - out.y) as usize,
                );
                for y in 0..rect.h as usize {
                    let src_row = &raw[y * w * bpp..(y + 1) * w * bpp];
                    let dst = ((oy + y) * size.w as usize + ox) * bpp;
                    data[dst..dst + w * bpp].copy_from_slice(src_row);
                }
                Ok(())
            })?;
            let pixels = match depth {
                BitDepth::U8 => RenderedPixels::Rgba8(data),
                BitDepth::U10 => RenderedPixels::Rgb10a2(data),
                BitDepth::U16 => RenderedPixels::Rgba16(data),
                BitDepth::F16 => RenderedPixels::Rgba16Float(data),
            };
            Ok((size, pixels, stats))
        })
    }

    fn render_cpu_bytes<const N: usize>(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
        caching: bool,
        convert: impl Fn([f32; 4]) -> [u8; N],
    ) -> Result<(Size, Vec<u8>, RenderStats)> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let (src, req) = self.resolve_render_source(rec, req)?;
        self.render_cpu_bytes_from(rec, src, req, caching, convert)
    }

    fn render_cpu_bytes_from<T: Copy + Default, const N: usize>(
        &self,
        rec: &EditRecord,
        src: Arc<SourceImage>,
        req: RenderRequest,
        caching: bool,
        convert: impl Fn([f32; 4]) -> [T; N],
    ) -> Result<(Size, Vec<T>, RenderStats)> {
        self.gpu.with_error_scopes(|| {
            let mut ex = self.executor_with(rec, src, req, None, caching)?;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            let size = out.size();
            let stride = size.w as usize;
            let mut data = vec![T::default(); stride * size.h as usize * N];
            let stats = self.render_tiles_from(&mut ex, out, |frm, rect, out, core| {
                let tex = self.tile_texture(rect.size(), wgpu::TextureFormat::Rgba32Float);
                let view = tex.create_view(&Default::default());
                let texel = [rect.x - frm.origin[0], rect.y - frm.origin[1]];
                self.encode(
                    &frm.img,
                    &rec.working,
                    &rec.output,
                    texel,
                    rect.origin(),
                    core,
                    &view,
                    tex.format(),
                    None,
                );
                let px = read_texture(&self.gpu, &tex)?;
                let (w, ox, oy) = (
                    rect.w as usize,
                    (rect.x - out.x) as usize,
                    (rect.y - out.y) as usize,
                );
                for y in 0..rect.h as usize {
                    let dst = ((oy + y) * stride + ox) * N;
                    for (i, p) in px[y * w..(y + 1) * w].iter().enumerate() {
                        let at = dst + i * N;
                        data[at..at + N].copy_from_slice(&convert(*p));
                    }
                }
                Ok(())
            })?;
            Ok((size, data, stats))
        })
    }

    pub fn render_mask(
        &self,
        rec: &EditRecord,
        stack_id: InstanceId,
        request: RenderRequest,
    ) -> Result<(Size, Vec<f32>, RenderStats)> {
        self.render_mask_with(rec, stack_id, request, true)
    }

    fn render_mask_with(
        &self,
        rec: &EditRecord,
        stack_id: InstanceId,
        request: RenderRequest,
        caching: bool,
    ) -> Result<(Size, Vec<f32>, RenderStats)> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        if mask_index(&rec.stack, stack_id).is_none() {
            return Err(EngineError::UnknownInstance(stack_id));
        }
        let (src, req) = self.resolve_render_source(rec, request)?;
        self.gpu.with_error_scopes(|| {
            let stop = Some(Stop::MaskOf(stack_id));
            let mut ex = self.executor_with(rec, src, req, stop, caching)?;
            let out = self.out_region(&ex.plan, ex.long_edge, req);
            let size = out.size();
            let stride = size.w as usize;
            let mut data = vec![0.0f32; stride * size.h as usize];
            let stats = self.render_tiles_from(&mut ex, out, |frm, rect, out, _| {
                let px = frm.img.read(&self.gpu)?;
                let (w, tw) = (rect.w as usize, frm.img.size.w as usize);
                let (ox, oy) = ((rect.x - out.x) as usize, (rect.y - out.y) as usize);
                let (sx, sy) = (
                    (rect.x - frm.origin[0]) as usize,
                    (rect.y - frm.origin[1]) as usize,
                );
                for y in 0..rect.h as usize {
                    let row = &px[(sy + y) * tw + sx..][..w];
                    let dst = &mut data[(oy + y) * stride + ox..][..w];
                    dst.iter_mut().zip(row).for_each(|(d, p)| *d = p[0]);
                }
                Ok(())
            })?;
            Ok((size, data, stats))
        })
    }

    fn export_source(&self, rec: &EditRecord) -> Result<Arc<SourceImage>> {
        let src = self.source(rec)?;
        match &src.original {
            Some(Original::Proxy(o)) => {
                let full = crate::raw::decode_full(src.id.clone(), src.content_hash, &o.bytes)?;
                Ok(Arc::new(full))
            }
            _ => Ok(src),
        }
    }

    pub fn render_rgb8(
        &self,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<(Size, Vec<u8>, RenderStats)> {
        let (size, data, stats) = self
            .render_cpu_bytes::<3>(rec, req, false, |p| [to_u8(p[0]), to_u8(p[1]), to_u8(p[2])])?;
        Ok((size, data, stats))
    }

    pub fn export(&self, rec: &EditRecord, path: &Path, fmt: ExportFormat) -> Result<()> {
        let file = std::fs::File::create(path).map_err(IoError::from)?;
        let mut out = std::io::BufWriter::new(file);
        self.export_to(rec, &mut out, fmt)?;
        use std::io::Write;
        out.flush().map_err(IoError::from)?;
        Ok(())
    }

    pub fn export_to(
        &self,
        rec: &EditRecord,
        out: &mut dyn std::io::Write,
        fmt: ExportFormat,
    ) -> Result<()> {
        let result = self.export_to_impl(rec, out, fmt);
        self.clear_uploads();
        result
    }

    fn export_to_impl(
        &self,
        rec: &EditRecord,
        out: &mut dyn std::io::Write,
        fmt: ExportFormat,
    ) -> Result<()> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        use image::ImageEncoder;
        let icc = (!matches!(rec.output.space.transfer, TransferFn::Pq | TransferFn::Hlg))
            .then(|| crate::icc::write(&rec.output.space));
        let fail = |e: image::ImageError| EngineError::Other(format!("export: {e}"));
        let src = self.export_source(rec)?;
        match fmt {
            ExportFormat::Png8 => {
                let (size, data, _) = self.render_cpu_bytes_from::<_, 4>(
                    rec,
                    src,
                    RenderRequest::full(1.0),
                    false,
                    |p| [to_u8(p[0]), to_u8(p[1]), to_u8(p[2]), to_u8(p[3])],
                )?;
                let mut enc = image::codecs::png::PngEncoder::new(out);
                if let Some(icc) = icc {
                    let _ = enc.set_icc_profile(icc);
                }
                enc.write_image(&data, size.w, size.h, image::ExtendedColorType::Rgba8)
                    .map_err(fail)?;
            }
            ExportFormat::Png16 => {
                let (size, data, _) = self.render_cpu_bytes_from::<_, 8>(
                    rec,
                    src,
                    RenderRequest::full(1.0),
                    false,
                    |p| {
                        let mut b = [0u8; 8];
                        for (c, v) in p.iter().enumerate() {
                            b[c * 2..c * 2 + 2].copy_from_slice(&to_u16(*v).to_ne_bytes());
                        }
                        b
                    },
                )?;
                let mut enc = image::codecs::png::PngEncoder::new(out);
                if let Some(icc) = icc {
                    let _ = enc.set_icc_profile(icc);
                }
                enc.write_image(&data, size.w, size.h, image::ExtendedColorType::Rgba16)
                    .map_err(fail)?;
            }
            ExportFormat::Jpeg { quality } => {
                let (size, data, _) = self.render_cpu_bytes_from::<_, 3>(
                    rec,
                    src,
                    RenderRequest::full(1.0),
                    false,
                    |p| [to_u8(p[0]), to_u8(p[1]), to_u8(p[2])],
                )?;
                let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(out, quality);
                if let Some(icc) = icc {
                    let _ = enc.set_icc_profile(icc);
                }
                enc.write_image(&data, size.w, size.h, image::ExtendedColorType::Rgb8)
                    .map_err(fail)?;
            }
            _ => {
                let img = self.export_image_from(rec, src, fmt.depth(), ExportSize::Original, None)?;
                let file = crate::export::encode(&img, fmt, None)?;
                std::io::Write::write_all(out, &file).map_err(IoError::from)?;
            }
        }
        Ok(())
    }

    pub fn export_image(
        &self,
        rec: &EditRecord,
        depth: ExportDepth,
        size: ExportSize,
        sharpening: Option<Sharpening>,
    ) -> Result<ExportImage> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let result = self
            .export_source(rec)
            .and_then(|src| self.export_image_from(rec, src, depth, size, sharpening));
        self.clear_uploads();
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
        let mut rec = rec.clone();
        rec.output.bit_depth = match depth {
            ExportDepth::Eight => BitDepth::U8,
            ExportDepth::Sixteen => BitDepth::U16,
        };
        let size_at = |scale: f32| -> Result<Size> {
            let plan = self.plan_for(&rec, &src, scale, self.tool_data())?;
            let long = src.size.long_edge() as f32;
            Ok(self.out_region(&plan, long, RenderRequest::full(scale)).size())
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
        let req = RenderRequest::full(scale);
        let (size, pixels) = match depth {
            ExportDepth::Eight => {
                let (size, data, _) = self.render_cpu_bytes_from(&rec, src, req, false, |p| {
                    [to_u8(p[0]), to_u8(p[1]), to_u8(p[2])]
                })?;
                (size, ExportPixels::Rgb8(data))
            }
            ExportDepth::Sixteen => {
                let (size, data, _) = self.render_cpu_bytes_from(&rec, src, req, false, |p| {
                    [to_u16(p[0]), to_u16(p[1]), to_u16(p[2])]
                })?;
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

    pub fn export_jpeg_bytes(&self, rec: &EditRecord, quality: u8) -> Result<Vec<u8>> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let result = (|| {
            use image::ImageEncoder;
            let src = self.export_source(rec)?;
            let (size, data, _) =
                self.render_cpu_bytes_from::<_, 3>(rec, src, RenderRequest::full(1.0), false, |p| {
                    [to_u8(p[0]), to_u8(p[1]), to_u8(p[2])]
                })?;
            let mut out = Vec::new();
            let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, quality);
            if !matches!(rec.output.space.transfer, TransferFn::Pq | TransferFn::Hlg) {
                let _ = enc.set_icc_profile(crate::icc::write(&rec.output.space));
            }
            enc.write_image(&data, size.w, size.h, image::ExtendedColorType::Rgb8)
                .map_err(|e| EngineError::Other(format!("export: {e}")))?;
            Ok(out)
        })();
        self.clear_uploads();
        result
    }

    fn read_working(
        &self,
        rec: &EditRecord,
        scale: f32,
        stop: Option<Stop>,
    ) -> Result<(Size, Vec<[f32; 4]>)> {
        let (frm, ex, _) = self.run_full(rec, scale, stop)?;
        self.read_frame(&frm, ex.long_edge, scale)
    }

    pub fn probe(&self, rec: &EditRecord, at: ProbePoint, pos: Pt) -> Result<Sample> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let long = self.source(rec)?.size.long_edge() as f32;
        let (size, data, origin) = match at {
            ProbePoint::Final => {
                let px1 = 1.0 / long;
                let roi = Rect::new(pos, Pt::new(pos.x + px1, pos.y + px1));
                let (px, _) = self.render_pixels(
                    rec,
                    RenderRequest {
                        roi: Some(roi),
                        ..RenderRequest::full(1.0)
                    },
                )?;
                (
                    px.size,
                    px.data,
                    [(pos.x * long).round() as u32, (pos.y * long).round() as u32],
                )
            }
            ProbePoint::Before(id) => {
                let (s, d) = self.read_working(rec, 1.0, Some(Stop::Before(id)))?;
                (s, d, [0, 0])
            }
            ProbePoint::After(id) => {
                let (s, d) = self.read_working(rec, 1.0, Some(Stop::After(id)))?;
                (s, d, [0, 0])
            }
        };
        let x = ((pos.x * long) as u32)
            .saturating_sub(origin[0])
            .min(size.w - 1);
        let y = ((pos.y * long) as u32)
            .saturating_sub(origin[1])
            .min(size.h - 1);
        Ok(Sample {
            rgba: data[(y * size.w + x) as usize],
        })
    }

    pub fn histogram(&self, rec: &EditRecord, at: ProbePoint, scale: f32) -> Result<Histogram> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let data = match at {
            ProbePoint::Final => self.render_pixels(rec, RenderRequest::full(scale))?.0.data,
            ProbePoint::Before(id) => self.read_working(rec, scale, Some(Stop::Before(id)))?.1,
            ProbePoint::After(id) => self.read_working(rec, scale, Some(Stop::After(id)))?.1,
        };
        let y = rec.working.to_xyz().0[1];
        let mut h = Histogram {
            r: vec![0; 256],
            g: vec![0; 256],
            b: vec![0; 256],
            luma: vec![0; 256],
        };
        let bin = |v: f32| (v.clamp(0.0, 1.0) * 255.0).round() as usize;
        for p in &data {
            h.r[bin(p[0])] += 1;
            h.g[bin(p[1])] += 1;
            h.b[bin(p[2])] += 1;
            h.luma[bin((y[0] * p[0] as f64 + y[1] * p[1] as f64 + y[2] * p[2] as f64) as f32)] += 1;
        }
        Ok(h)
    }

    pub fn rebake(&self, rec: &mut EditRecord, inst: InstanceId) -> Result<()> {
        let blobs = self.bake(rec, inst, Arc::default())?;
        rec.set_baked(inst, blobs);
        Ok(())
    }

    pub fn bake(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
        cancel: Arc<AtomicBool>,
    ) -> Result<Vec<(String, Blob)>> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let target = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = self.def(target)?;
        let Some(bake) = def.callbacks.bake.clone() else {
            return Err(EngineError::Other(format!(
                "`{}` has no bake callback",
                def.id
            )));
        };
        let stop = match container_mask(&rec.stack, inst) {
            Some(ms) => Stop::Before(ms),
            None => Stop::Before(inst),
        };
        let src = self.source(rec)?;
        let whole_source_at_scale_1 =
            Self::ctx_for_src(&src, 1.0, source_frame(src.size), self.tool_data(), None);
        let want = (def.callbacks.bake_size.as_ref())
            .map(|f| f(&target.params, &whole_source_at_scale_1).max(1));
        let long = src.size.long_edge() as f32;
        drop(src);
        const MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE: f32 = 0.9;
        let mut scale = want.map_or(1.0, |w| (w as f32 / long).min(1.0));
        let (frm, ex) = loop {
            let (frm, ex, _) = self.run_full(rec, scale, Some(stop))?;
            let got = frm.frame.px(ex.long_edge, scale).long_edge() as f32;
            match want {
                Some(w) if scale < 1.0 && got < MIN_RENDERED_FRACTION_OF_WANTED_LONG_EDGE * w as f32 => {
                    let next = (scale * w as f32 / got).min(1.0);
                    if next <= scale {
                        break (frm, ex);
                    }
                    scale = next;
                }
                _ => break (frm, ex),
            }
        };
        let (size, data) = self.read_frame(&frm, ex.long_edge, scale)?;
        let input = CpuImage { size, data };
        let ctx = Self::ctx_for_src(
            &ex.src,
            scale,
            frm.frame,
            ex.plan.tool_data.clone(),
            ex.plan.warp.as_ref(),
        );
        drop(ex);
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
        if mask_index(&rec.stack, stack).is_none() {
            return Err(EngineError::UnknownInstance(stack));
        }
        let def = self
            .registry
            .tool(&crate::tool::ToolId::new(BITMAP_MASK))
            .ok_or_else(|| EngineError::UnknownTool(BITMAP_MASK.into()))?
            .clone();
        let mut upto = rec.clone();
        upto.stack = through_mask(&rec.stack, stack);
        let (size, data, _) =
            self.render_mask_with(&upto, stack, RenderRequest::full(1.0), false)?;
        let r = rec.put_blob(Blob {
            width: size.w,
            height: size.h,
            channels: 1,
            data: BlobData::u8_from(&data),
        });
        let mut source = rec.instance(&def);
        source.params.set("bitmap", ParamValue::Blob(Some(r)));
        let ms = rec.find_mask_stack_mut(stack).unwrap();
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
    }

    fn geometry_after(
        &self,
        rec: &EditRecord,
        src: &SourceImage,
        inst: InstanceId,
        plan: &Plan,
    ) -> Result<Vec<(Instance, Ctx)>> {
        let top = rec
            .stack
            .iter()
            .position(|e| e.id() == inst || contains(e, inst))
            .ok_or(EngineError::UnknownInstance(inst))?;
        let mut out = Vec::new();
        for e in &rec.stack[top + 1..] {
            if let StackEntry::Tool(i) = e
                && i.enabled
            {
                let def = self.def(i)?;
                if def.is_geometry() && !i.is_identity(&def) {
                    let ctx = Self::ctx_for_src(
                        src,
                        1.0,
                        plan.frames[&i.id],
                        plan.tool_data.clone(),
                        plan.warp.as_ref(),
                    );
                    out.push((i.clone(), ctx));
                }
            }
        }
        Ok(out)
    }

    fn forward(&self, i: &Instance, ctx: &Ctx, p: Pt) -> Result<Pt> {
        let cb = &self.def(i)?.callbacks;
        Ok(match (&cb.forward, &cb.inverse) {
            (Some(f), _) => f(&i.params, ctx, p),
            (None, Some(inv)) => solve_inverse(&|q| inv(&i.params, ctx, q), p),
            _ => p,
        })
    }

    pub fn handles(&self, rec: &EditRecord, inst: InstanceId) -> Result<Vec<ScreenHandle>> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let i = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = self.def(i)?;
        let Some(hf) = &def.callbacks.handles else {
            return Ok(vec![]);
        };
        let src = self.source(rec)?;
        let plan = self.plan_for(rec, &src, 1.0, self.tool_data())?;
        let frame = plan.frames.get(&inst).copied().unwrap_or(plan.final_frame);
        let after = self.geometry_after(rec, &src, inst, &plan)?;
        let mut out = Vec::new();
        let warp = plan.warp.as_ref().filter(|_| !sees_captured_frame(&def));
        for h in hf(
            &i.params,
            &Self::ctx_for_src(&src, 1.0, frame, plan.tool_data.clone(), warp),
        ) {
            let mut at = h.at;
            for (g, ctx) in &after {
                at = self.forward(g, ctx, at)?;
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
        let rec = self.runnable(rec);
        let rec = &*rec;
        let src = self.source(rec)?;
        let plan = self.plan_for(rec, &src, 1.0, self.tool_data())?;
        let after = self.geometry_after(rec, &src, inst, &plan)?;
        let mut p = pos;
        for (g, ctx) in after.iter().rev() {
            if let Some(inv) = &self.def(g)?.callbacks.inverse {
                p = inv(&g.params, ctx, p);
            }
        }
        Ok(p)
    }

    pub fn output_map(&self, from: &EditRecord, to: &EditRecord) -> Result<Option<OutputMap>> {
        let (from, to) = (self.runnable(from), self.runnable(to));
        let (from, to) = (&*from, &*to);
        if from.source != to.source {
            return Ok(None);
        }
        let src = self.source(to)?;
        if self.lens_warp(from, &src) != self.lens_warp(to, &src) {
            return Ok(None);
        }
        let (from_chain, from_frame) = self.geometry_chain(from, &src)?;
        let (to_chain, to_frame) = self.geometry_chain(to, &src)?;
        let shared_prefix_len = from_chain
            .iter()
            .zip(&to_chain)
            .take_while(|((a, ac), (b, bc))| {
                a.id == b.id && a.params == b.params && ac.frame == bc.frame
            })
            .count();
        let steps_above_shared_prefix = |chain: Vec<(Instance, Ctx)>| {
            chain
                .into_iter()
                .skip(shared_prefix_len)
                .map(|(i, ctx)| {
                    let cb = &self.def(&i)?.callbacks;
                    let Some(inverse) = cb.inverse.clone() else {
                        return Ok(None);
                    };
                    Ok(Some(MapStep {
                        inverse,
                        forward: cb.forward.clone(),
                        params: i.params,
                        ctx,
                    }))
                })
                .collect::<Result<Option<Vec<_>>>>()
        };
        let (Some(undo), Some(redo)) = (steps_above_shared_prefix(to_chain)?, steps_above_shared_prefix(from_chain)?) else {
            return Ok(None);
        };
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

    fn geometry_chain(
        &self,
        rec: &EditRecord,
        src: &SourceImage,
    ) -> Result<(Vec<(Instance, Ctx)>, Frame)> {
        let data = self.tool_data();
        let warp = self.lens_warp(rec, src);
        let mut frame = source_frame(src.size);
        let mut chain = Vec::new();
        for e in &rec.stack {
            let StackEntry::Tool(i) = e else { continue };
            let def = self.def(i)?;
            if !i.enabled || !def.is_geometry() || i.is_identity(&def) {
                continue;
            }
            let ctx = Self::ctx_for_src(src, 1.0, frame, data.clone(), warp.as_ref());
            if def.changes_frame() {
                let bounds = def.callbacks.bounds.as_ref().ok_or_else(|| {
                    EngineError::Other(format!(
                        "`{}` changes the frame but has no bounds callback",
                        def.id
                    ))
                })?;
                let r = bounds(&i.params, &ctx, frame.rect());
                frame = Frame {
                    pt: [r.width().max(1e-4), r.height().max(1e-4)],
                };
            }
            chain.push((i.clone(), ctx));
        }
        Ok((chain, frame))
    }

    pub fn frame_probe_value(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
    ) -> Result<Option<Arc<ProbeValue>>> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let full = self.source(rec)?;
        let binned = self
            .binned_sources
            .lock()
            .unwrap()
            .get(&full.id.0)
            .cloned()
            .flatten();
        let tool_data = self.tool_data();
        let no_frames = HashMap::new();
        for src in [Some(full), binned].into_iter().flatten() {
            let mut probes = HashMap::new();
            let mut walk = ProbeWalk {
                mode: ProbeMode::Lookup(inst),
                frames: &no_frames,
                probes: &mut probes,
                probe_scale: 1.0,
                tool_data: tool_data.clone(),
            };
            self.collect_raw_probes(rec, &src, &mut walk)?;
            let mut prefix = Vec::new();
            self.collect_probes(
                rec,
                &src,
                &rec.stack,
                &mut prefix,
                Some(Stop::After(inst)),
                &mut walk,
            )?;
            if let Some(p) = probes.remove(&inst) {
                return Ok(Some(p.value));
            }
        }
        Ok(None)
    }

    pub fn tool_ctx(&self, rec: &EditRecord, inst: InstanceId) -> Result<Ctx> {
        let rec = self.runnable(rec);
        let rec = &*rec;
        let src = self.source(rec)?;
        let data = self.tool_data();
        let frame = self
            .frame_at(rec, &src, inst, 1.0, &data)?
            .ok_or(EngineError::UnknownInstance(inst))?;
        let captured = rec
            .find(inst)
            .and_then(|i| self.def(i).ok())
            .is_some_and(|d| sees_captured_frame(&d));
        let warp = (!captured).then(|| self.lens_warp(rec, &src)).flatten();
        Ok(Self::ctx_for_src(&src, 1.0, frame, data, warp.as_ref()))
    }

    fn frame_at(
        &self,
        rec: &EditRecord,
        src: &SourceImage,
        inst: InstanceId,
        scale: f32,
        tool_data: &ToolData,
    ) -> Result<Option<Frame>> {
        #[allow(clippy::too_many_arguments)]
        fn walk(
            eng: &Engine,
            src: &SourceImage,
            entries: &[StackEntry],
            mut frame: Frame,
            scale: f32,
            tool_data: &ToolData,
            warp: Option<&Arc<LensWarp>>,
            inst: InstanceId,
            found: &mut Option<Frame>,
        ) -> Result<Frame> {
            for e in entries {
                match e {
                    StackEntry::Tool(i) => {
                        if i.id == inst {
                            *found = Some(frame);
                        }
                        let def = eng.def(i)?;
                        if i.enabled && def.changes_frame() && !i.is_identity(&def) {
                            let bounds = def.callbacks.bounds.as_ref().ok_or_else(|| {
                                EngineError::Other(format!(
                                    "`{}` changes the frame but has no bounds callback",
                                    def.id
                                ))
                            })?;
                            let ctx =
                                Engine::ctx_for_src(src, scale, frame, tool_data.clone(), warp);
                            let r = bounds(&i.params, &ctx, frame.rect());
                            frame = Frame {
                                pt: [r.width().max(1e-4), r.height().max(1e-4)],
                            };
                        }
                    }
                    StackEntry::Masked(ms) => {
                        if ms.id == inst {
                            *found = Some(frame);
                        }
                        for l in &ms.mask.layers {
                            if l.source.id == inst {
                                *found = Some(frame);
                            }
                        }
                        for m in &ms.mask.modifiers {
                            if m.id == inst {
                                *found = Some(frame);
                            }
                        }
                        walk(
                            eng,
                            src,
                            &ms.entries,
                            frame,
                            scale,
                            tool_data,
                            warp,
                            inst,
                            found,
                        )?;
                    }
                }
            }
            Ok(frame)
        }

        let start = source_frame(src.size);
        if let Some(raw) = &rec.raw
            && (raw.demosaic.id == inst || raw.tools.iter().any(|t| t.id == inst))
        {
            return Ok(Some(start));
        }
        let mut found = None;
        let warp = self.lens_warp(rec, src);
        walk(
            self,
            src,
            &rec.stack,
            start,
            scale,
            tool_data,
            warp.as_ref(),
            inst,
            &mut found,
        )?;
        Ok(found)
    }

    pub fn set_param(
        &self,
        rec: &mut EditRecord,
        id: InstanceId,
        path: &crate::params::ParamPath,
        value: ParamValue,
    ) -> Result<()> {
        let inst = rec.find(id).ok_or(EngineError::UnknownInstance(id))?;
        let def = self.def(inst)?;
        let mut params = inst.params.clone();
        let mut ctx_err = None;
        def.apply_param_with(&mut params, path, value, || {
            self.tool_ctx(rec, id).map_err(|e| ctx_err = Some(e)).ok()
        })?;
        if let Some(e) = ctx_err {
            return Err(e);
        }
        if let Some(inst) = rec.find_mut(id) {
            inst.params = params;
        }
        Ok(())
    }

    fn encoder(&self, format: wgpu::TextureFormat) -> Arc<Encoder> {
        if let Some(e) = self.encoders.lock_ok().get(&format) {
            return e.clone();
        }
        let d = &self.gpu.device;
        let tex = |binding, dim| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: false },
                view_dimension: dim,
                multisampled: false,
            },
            count: None,
        };
        let buf = |binding, ty| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Buffer {
                ty,
                has_dynamic_offset: false,
                min_binding_size: None,
            },
            count: None,
        };
        let g0 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[
                buf(0, wgpu::BufferBindingType::Uniform),
                tex(1, wgpu::TextureViewDimension::D2),
                tex(2, wgpu::TextureViewDimension::D2),
                tex(3, wgpu::TextureViewDimension::D3),
                buf(4, wgpu::BufferBindingType::Storage { read_only: true }),
            ],
        });
        let g1 = d.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: None,
            entries: &[buf(0, wgpu::BufferBindingType::Uniform)],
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

    #[allow(clippy::too_many_arguments)]
    fn encode(
        &self,
        img: &Img,
        working: &WorkingSpace,
        out: &OutputTarget,
        texel: [i32; 2],
        abs_origin: [i32; 2],
        core: &CoreRes,
        view: &wgpu::TextureView,
        format: wgpu::TextureFormat,
        scissor: Option<Region>,
    ) {
        let m = rgb_matrix(&working.primaries, &out.space.primaries);
        let mut table_res = Resources::default();
        use crate::internal::EncodeTransfer as T;
        let (tf, gamma) = match &out.space.transfer {
            TransferFn::Linear => (T::Linear, 1.0f32),
            TransferFn::Gamma(g) => (T::Gamma, *g as f32),
            TransferFn::Srgb => (T::Srgb, 1.0),
            TransferFn::Pq => (T::Pq, 1.0),
            TransferFn::Hlg => (T::Hlg, 1.0),
            other => {
                let other = other.clone();
                table_res.push_row(move |x| [other.encode(x as f64) as f32, 0.0, 0.0, 0.0]);
                (T::AtlasTable, 1.0)
            }
        };
        let atlas = if tf == T::AtlasTable {
            Some(self.upload_core(&table_res))
        } else {
            None
        };
        let mut u = vec![0u8; 96];
        u[0..48].copy_from_slice(bytemuck::cast_slice(&m.to_wgsl()));
        u[48..56].copy_from_slice(bytemuck::cast_slice(&texel));
        u[88..96].copy_from_slice(bytemuck::cast_slice(&abs_origin));
        let levels = out.bit_depth.max_code().map(|n| n as f32).unwrap_or(0.0);
        let peak = out.peak_nits.unwrap_or(10000.0) / 10000.0;
        u[56..60].copy_from_slice(&tf.code().to_le_bytes());
        u[60..64].copy_from_slice(&gamma.to_le_bytes());
        u[64..68].copy_from_slice(&levels.to_le_bytes());
        u[68..72].copy_from_slice(&(out.dither as u32).to_le_bytes());
        u[72..76].copy_from_slice(&0u32.to_le_bytes());
        u[76..80].copy_from_slice(&((SDR_WHITE_NITS / 10000.0) as f32).to_le_bytes());
        u[80..84].copy_from_slice(&peak.to_le_bytes());
        let e = self.encoder(format);
        let globals = uniform(&self.gpu, &[0u8; 448]);
        let atlas_view = atlas
            .as_ref()
            .map(|a| &a.atlas.view)
            .unwrap_or(&core.atlas.view);
        let g0 = bind_group(
            &self.gpu,
            &e.1[0],
            &[
                Res::Buffer(&globals),
                Res::Tex(&img.view),
                Res::Tex(atlas_view),
                Res::Tex(&core.lut),
                Res::Buffer(&core.data),
            ],
        );
        let ub = uniform(&self.gpu, &u);
        let g1 = bind_group(&self.gpu, &e.1[1], &[Res::Buffer(&ub)]);
        let mut enc = self.gpu.device.create_command_encoder(&Default::default());
        {
            let mut pass = enc.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("encode"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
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
            if let Some(r) = scissor {
                pass.set_scissor_rect(r.x as u32, r.y as u32, r.w as u32, r.h as u32);
            }
            pass.set_bind_group(0, &g0, &[]);
            pass.set_bind_group(1, &g1, &[]);
            pass.draw(0..3, 0..1);
        }
        self.gpu.queue.submit([enc.finish()]);
    }
}

fn to_u8(v: f32) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0).round() as u8
}

fn to_u16(v: f32) -> u16 {
    (v.clamp(0.0, 1.0) * 65535.0).round() as u16
}

pub fn display_texture(device: &wgpu::Device, size: Size) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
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

fn encode_format(bit_depth: BitDepth) -> wgpu::TextureFormat {
    match bit_depth {
        BitDepth::U8 => wgpu::TextureFormat::Rgba8Unorm,
        BitDepth::U10 => wgpu::TextureFormat::Rgb10a2Unorm,
        BitDepth::U16 => wgpu::TextureFormat::Rgba32Float,
        BitDepth::F16 => wgpu::TextureFormat::Rgba16Float,
    }
}

fn contains(e: &StackEntry, id: InstanceId) -> bool {
    match e {
        StackEntry::Tool(i) => i.id == id,
        StackEntry::Masked(ms) => {
            ms.id == id
                || ms.mask.layers.iter().any(|l| l.source.id == id)
                || ms.mask.modifiers.iter().any(|m| m.id == id)
                || ms.entries.iter().any(|e| contains(e, id))
        }
    }
}

fn container_mask(entries: &[StackEntry], id: InstanceId) -> Option<InstanceId> {
    for e in entries {
        if let StackEntry::Masked(ms) = e {
            if ms.mask.layers.iter().any(|l| l.source.id == id)
                || ms.mask.modifiers.iter().any(|m| m.id == id)
            {
                return Some(ms.id);
            }
            if let Some(f) = container_mask(&ms.entries, id) {
                return Some(f);
            }
        }
    }
    None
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
            params: vec![],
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

        eng.set_tool_data(0.25f32);
        let mut stale_proxy = eng
            .executor_with(&rec, src.clone(), RenderRequest::full(0.5), None, true)
            .unwrap();
        let mut stale_direct = eng
            .executor_with(&rec, src.clone(), RenderRequest::full(1.0), None, true)
            .unwrap();
        let g1 = stale_direct.plan.tool_data.generation();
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
            eng.proxy.lock_ok().is_empty(),
            "stale render must not insert into engine proxy cache"
        );
        assert!(
            eng.frame_probe_value(&rec, inst_id).unwrap().is_none(),
            "G2 lookup must not hit G1 probe_stats entry"
        );

        let fresh_direct = eng
            .executor_with(&rec, src.clone(), RenderRequest::full(1.0), None, true)
            .unwrap();
        let fresh_proxy = eng
            .executor_with(&rec, src.clone(), RenderRequest::full(0.5), None, true)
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
            Engine::probe_input_key(&src, &rec, &[], g1),
            Engine::probe_input_key(&src, &rec, &[], g2),
            "probe_input_key must include tool_data generation"
        );
        drop(fresh_direct);
        drop(fresh_proxy);

        let (out_direct, _) = eng.render_pixels(&rec, RenderRequest::full(1.0)).unwrap();
        let (out_proxy, _) = eng.render_pixels(&rec, RenderRequest::full(0.5)).unwrap();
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
