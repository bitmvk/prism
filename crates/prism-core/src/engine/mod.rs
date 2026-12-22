mod bake;
mod display_mips;
mod encode;
mod export;
#[cfg(test)]
mod kept_between_edits;
mod mapping;
mod params;
mod probes;
mod records;
mod sample_every;
mod settings;
mod sources;
mod units;
mod uploads;
mod warm;

pub(crate) use display_mips::mip_zero_view;
pub use encode::display_texture;
pub(crate) use encode::{EncodeTarget, Spaces};
use encode::{Encoder, Encoding};
pub(crate) use probes::{ProbeSite, probe_scale_for, probe_sites};
pub(crate) use units::EngineUnit;
use uploads::engine_constants;
pub use uploads::{EngineId, HostDataKey, KeyedEngine};
pub use warm::{KeepWarming, PipelinesWarmed};

use crate::cache::{
    AnalysisDevelop, AtlasKey, Caches, DataKey, DevelopInputs, Hold, Key, LutKey, ProbeInputKey,
    ProbeOutcome, ProbeSiteKey,
};
pub use crate::cache::{DESKTOP_CACHE_TOTAL, PHONE_CACHE_TOTAL};
use crate::color::{OutputTarget, TransferFn, WorkingSpace, rgb_matrix};
use crate::display::{DisplayRange, SceneRendering};
use crate::edit::{
    EditRecord, Instance, InstanceId, Node, RawBlock, Role, Slot, SourceId, SourceRef, StackEntry,
    index_holding,
};
use crate::error::{Advice, CfaSize, Problem, ToolFailure};
use crate::error::{EngineError, Issue, Result};
use crate::exec::{
    CoreRes, EngineConstants, Exec, FrameExtent, FramePixels, Region, ShaderUnitKey, Stop,
    Switches, reaches_into, source_frame,
};
use crate::exec::{instance_failed, tool_failed};
use crate::export::{
    ExportDepth, ExportEncoder, ExportImage, ExportPixels, ExportSize, Sharpening,
};
use crate::geom::{Pt, Rect, Size};
use crate::gpu::{
    BufferRange, GpuContext, GpuSuspect, Img, InFlight, LutVolume, Recording, Res, storage, uniform,
};
use crate::internal::EncodeParams;
use crate::io::{Cfa, EditStore, IoError, LightReference, SourceImage, SourceIo, SourcePixels};
use crate::lock::Leaf;
use crate::oklab::OklabLms;
use crate::params::{BlobRef, ParamValue, Params};
use crate::plan::{Layout, LayoutAt, Uniforms};
use crate::raw::Original;
use crate::registry::Registry;
use crate::render::{MaskOverlay, Purpose, Render, RenderCtx, Rgb8, Rgb16};
use crate::resolve::{NOTHING_RENDERED, Resolved, RunView, Skip, SkipRule, Skipped};
use crate::scale::{ReadScale, RenderScale};
use crate::source::{Source, SourceTable};
use crate::tool::{
    Advisory, BakeCtx, Blob, BlobData, Caller, CpuImage, Ctx, FrameProbe, HandleShape, Hook,
    HookOutcome, InputKind, ProbeRunAtExecution, ProbeValue, Recorded, ToolDef, ToolId, ToolKind,
    ToolOutput,
};
use crate::util::ContentHash;
use crate::wgsl::assemble::ShaderUnit;
use crate::wgsl::block::{GpuBlock, WgslEnum};
use crate::wgsl::globals::CoreGlobals;
use crate::wgsl::{ATLAS_WIDTH, BlobTexels, LUT_SIZE, LUT_TEXELS, Resources, ShaderError};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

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
        let read_scale = |s: RenderScale| {
            if opened == read {
                s.reading_opened()
            } else {
                s.reading(opened, read)
            }
        };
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
    pub mask_layer_bytes: u64,
    pub upload_entries: usize,
    pub upload_bytes: u64,
    pub upload_share: u64,
    pub proxy_bytes: u64,
    pub proxy_builds: u64,
    pub direct_develops: u64,
    pub probe_inputs: u64,
    pub range_inputs: u64,
    pub tiles_run: u64,
    pub halos_dropped: u64,
    pub range_masks: u64,
    pub range_full_resolution_keys: u64,
    pub blob_uploads: u64,
    pub source_bins: u64,
    pub units: usize,
    pub pipelines: usize,
    pub gpu: crate::gpu::GpuCounts,
    pub textures: crate::gpu::TextureMemory,
}

pub struct OutputMap {
    from_frame: [f32; 2],
    to_frame: [f32; 2],
    undo: Vec<MapStep>,
    redo: Vec<MapStep>,
}

struct MapStep {
    def: Arc<ToolDef>,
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

    pub fn to_from(
        &self,
        caller: Caller,
        uv: [f32; 2],
    ) -> std::result::Result<[f32; 2], crate::tool::HookFailure> {
        let mut p = Pt::new(uv[0] * self.to_frame[0], uv[1] * self.to_frame[1]);
        for s in self.undo.iter().rev() {
            p = s.def.map_to_input(caller, &s.params, &s.ctx, p)?;
        }
        for s in &self.redo {
            p = s.def.map_to_output(caller, &s.params, &s.ctx, p)?;
        }
        Ok([p.x / self.from_frame[0], p.y / self.from_frame[1]])
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ScreenHandle {
    pub id: String,
    pub shape: HandleShape,
    pub at: Pt,
}

pub use crate::export::ExportFormat;

pub(crate) struct StoppedFrame {
    pub(crate) frame: FrameExtent,
    pub(crate) size: Size,
    pub(crate) data: Vec<[f32; 4]>,
}

pub(crate) const RANGE_ANALYSIS_LONG_EDGE: f32 = 2048.0;
pub(crate) const RANGE_PREFILTER_RADIUS_ANALYSIS_PX: i32 = 4;
pub(crate) const RANGE_PREFILTER_EPS: f32 = 2e-3;

pub struct Engine {
    gpu: GpuContext,
    registry: Registry,
    pub(crate) pipelines: crate::gpu::ServedPipelines,
    pub(crate) turn: Arc<crate::lock::RenderTurn>,
    units: Leaf<HashMap<ShaderUnitKey, Arc<EngineUnit>>>,
    sources: Arc<SourceTable>,
    pub(crate) caches: Arc<Caches>,
    pub(crate) proxy_builds: AtomicU64,
    pub(crate) direct_develops: AtomicU64,
    pub(crate) probe_inputs: AtomicU64,
    pub(crate) range_inputs: AtomicU64,
    pub(crate) tiles_run: AtomicU64,
    pub(crate) halos_dropped: AtomicU64,
    pub(crate) range_masks: AtomicU64,
    pub(crate) range_full_resolution_keys: AtomicU64,
    blob_uploads: AtomicU64,
    source_bins: AtomicU64,
    proxy_enabled: AtomicBool,
    max_tile: AtomicU32,
    preferred_tile: AtomicU32,
    max_megapixels: AtomicU32,
    encoders: Leaf<HashMap<(Encoding, wgpu::TextureFormat), Arc<Encoder>>>,
    sample_every: std::sync::OnceLock<sample_every::SampleEvery>,
    display_mips: std::sync::OnceLock<display_mips::DisplayMips>,
    zero_tex: Img,
    pub(crate) constants: EngineConstants,
    pub(crate) host_data: Leaf<crate::host::HostData>,
    id: EngineId,
    pub(crate) in_flight: Arc<InFlight>,
    gpu_skips: Leaf<HashMap<SourceId, Arc<HashSet<InstanceId>>>>,
    #[cfg(feature = "test-util")]
    inject_gpu_error: AtomicBool,
    #[cfg(feature = "test-util")]
    every_texel_output_marker: std::sync::Mutex<Option<f32>>,
}

#[cfg(feature = "test-util")]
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
    fn without_its_key(gpu: GpuContext, registry: Registry) -> Self {
        crate::raw::parse_the_camera_catalog_in_the_background();
        let gpu = gpu.counted_separately();
        let constants = engine_constants(&gpu);
        let max_tile = gpu.device.limits().max_texture_dimension_2d;
        let caches = Arc::new(Caches::new(PHONE_CACHE_TOTAL));
        let sources = Arc::new(SourceTable::default());
        sources.memory_follows(&caches, gpu.staging());
        let zero_tex = Img::upload_pod(
            &gpu,
            Size::new(1, 1),
            wgpu::TextureFormat::Rgba32Float,
            &[[0.0f32; 4]],
            "zero",
        );
        let pipelines = crate::gpu::ServedPipelines::new(Arc::default(), &registry);
        Self {
            id: EngineId::next(),
            gpu,
            registry,
            pipelines,
            units: Leaf::default(),
            sources,
            turn: Arc::default(),
            caches,
            proxy_builds: AtomicU64::new(0),
            direct_develops: AtomicU64::new(0),
            probe_inputs: AtomicU64::new(0),
            range_inputs: AtomicU64::new(0),
            tiles_run: AtomicU64::new(0),
            halos_dropped: AtomicU64::new(0),
            range_masks: AtomicU64::new(0),
            range_full_resolution_keys: AtomicU64::new(0),
            blob_uploads: AtomicU64::new(0),
            source_bins: AtomicU64::new(0),
            proxy_enabled: AtomicBool::new(true),
            encoders: Leaf::default(),
            sample_every: std::sync::OnceLock::new(),
            display_mips: std::sync::OnceLock::new(),
            max_tile: AtomicU32::new(max_tile),
            preferred_tile: AtomicU32::new(max_tile),
            max_megapixels: AtomicU32::new(SourceImage::DEFAULT_MAX_MEGAPIXELS),
            constants,
            zero_tex,
            host_data: Leaf::default(),
            in_flight: Arc::default(),
            gpu_skips: Leaf::default(),
            #[cfg(feature = "test-util")]
            inject_gpu_error: AtomicBool::new(false),
            #[cfg(feature = "test-util")]
            every_texel_output_marker: std::sync::Mutex::new(None),
        }
    }

    pub fn end_gesture(&self) {
        for def in self.registry().tools() {
            def.callbacks.stalled().end_gesture();
        }
        self.caches.end_the_drag();
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    pub fn gpu(&self) -> &GpuContext {
        &self.gpu
    }

    pub fn with_registry(&self, registry: Registry) -> KeyedEngine {
        let mut eng = Engine::without_its_key(self.gpu.clone(), registry);
        eng.sources = self.sources.clone();
        eng.sources.memory_follows(&eng.caches, eng.gpu.staging());
        eng.turn = self.turn.clone();
        eng.pipelines =
            crate::gpu::ServedPipelines::new(self.pipelines.cache().clone(), &eng.registry);
        eng.set_max_tile(self.max_tile());
        eng.set_preferred_tile(self.preferred_tile());
        eng.set_max_megapixels(self.max_megapixels());
        eng.set_cache_budget(self.caches.total());
        eng.proxy_enabled
            .store(self.proxy_enabled(), Ordering::Relaxed);
        *eng.host_data.lock() = self.host_data();
        let gpu_skips = self.gpu_skips.lock().clone();
        *eng.gpu_skips.lock() = gpu_skips;
        let host_data = HostDataKey::of(&eng);
        KeyedEngine {
            engine: eng,
            host_data,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::Primaries;
    use crate::edit::SourceId;
    use crate::io::SourcePixels;
    use crate::tool::{Callbacks, FilterGraph, Icon, Pass, Placement, TexDecl, TexFormat};

    struct EveryLensHasK1(f32);

    impl crate::host::LensProfiles for EveryLensHasK1 {
        fn profile(&self, _: &crate::io::LensInfo) -> Option<crate::host::LensProfile> {
            Some(crate::host::LensProfile {
                lens: "any".into(),
                k: [self.0, 0.0, 0.0],
                imported: true,
            })
        }
    }

    fn k1_for_every_lens(k1: f32) -> Option<Arc<dyn crate::host::LensProfiles>> {
        Some(Arc::new(EveryLensHasK1(k1)))
    }

    fn probe_tool() -> ToolDef {
        let mut callbacks = Callbacks::default();
        callbacks.set_frame_probe(FrameProbe {
            needed: Some(Arc::new(|_, _| Ok(false))),
            compute: Arc::new(|_, pctx| {
                let v = (pctx.ctx.host.lens_profiles())
                    .and_then(|p| p.profile(&crate::io::LensInfo::default()))
                    .map_or(0.0, |p| p.k[0]);
                Recorded::reading_everything(Ok(ProbeValue {
                    stat: [v, 0.0, 0.0, 0.0],
                    data: vec![],
                }))
            }),
        });
        ToolDef {
            tool: crate::tool::Tool {
                id: ToolId::new("test.host_data_probe"),
                version: 1,
                name: "Host Data Probe".into(),
                icon: Icon::Svg("<svg/>".into()),
                input: InputKind::Rgb,
                output: ToolOutput::Image,
                matte: false,
                placement: Placement::Middle,
                category: None,
                gesture: true,
                advisories: vec![],
                identity: crate::tool::Identity::Never,
                option_icons: Default::default(),
                icon_from: None,
                loop_budget: crate::wgsl::budget::DEFAULT_LOOP_BUDGET,
                luau: None,
                bake: None,
                pick: None,
                params: vec![].into(),
                kind: ToolKind::Filter(FilterGraph {
                    passes: vec![Pass {
                        name: "add_probe".into(),
                        form: crate::tool::PassForm::Raw(crate::tool::PassWrites::EveryTexel),
                        wgsl: "@compute @workgroup_size(8, 8) fn main(@builtin(global_invocation_id) id: vec3u) { let dims = textureDimensions(core_out); if (id.x >= dims.x || id.y >= dims.y) { return; } let px = textureLoad(core_input, vec2i(id.xy), 0); textureStore(core_out, vec2i(id.xy), vec4f(px.rgb + vec3f(core_probe().x), px.a)); }".into(),
                        reads: vec![],
                        writes: TexDecl {
                            name: "out".into(),
                            scale: 1.0,
                            format: TexFormat::Rgba32f,
                        },
                        when: vec![],
                        fallback: None,
                        reach: None,
                    }],
                    output: "out".into(),
                    pixel: None,
                }),
            },
            callbacks,
        }
    }

    #[test]
    #[should_panic(expected = "was used on engine")]
    fn a_host_data_key_of_one_engine_is_refused_by_another() {
        let gpu = crate::testing::gpu();
        let one = KeyedEngine::new(
            gpu.clone(),
            Registry::new(crate::registry::DeviceLimits::DESKTOP),
        );
        let copy = one
            .engine
            .with_registry(Registry::new(crate::registry::DeviceLimits::DESKTOP));
        copy.engine.set_ml(None, &copy.host_data);
        copy.engine.set_ml(None, &one.host_data);
    }

    #[test]
    fn a_param_the_layout_does_not_read_keeps_the_layout_and_is_still_checked() {
        let mut registry = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        let mut def = probe_tool();
        def.tool.params = vec![crate::params::ParamSpec {
            key: "strength".into(),
            label: "Strength".into(),
            kind: crate::params::ParamKind::Float {
                default: 0.0,
                min: 0.0,
                max: 1.0,
                unit: crate::params::ParamUnit::Plain,
            },
            hidden: false,
            gesture: true,
        }]
        .into();
        registry.add_tool(def.clone()).unwrap();
        let eng = KeyedEngine::new(crate::testing::gpu(), registry).engine;
        let photo = crate::testing::flat_source("kept-layout", Size::new(16, 16), [0.2; 3]);
        let mut rec = crate::testing::add_photo(&eng, photo);
        let id = rec.edit(eng.registry(), |rec| {
            let inst = rec.instance(&def);
            let id = inst.id();
            rec.push(crate::edit::Place::Stack, StackEntry::Tool(inst));
            id
        });
        let src = eng.source(&rec).unwrap();
        let ctx = RenderCtx::new(&eng, crate::lock::TurnClass::Interactive, None);
        let layout_of = |rec: &crate::edit::EditRecord| {
            let res = eng.resolve(rec);
            let layout = ctx.layout(Caller::Plan, &res, &src, ReadScale::SOURCE);
            layout.map(|layout| {
                let uniforms = ctx.uniforms(&res, &layout).unwrap();
                (layout, uniforms)
            })
        };
        let (layout, uniforms) = layout_of(&rec).unwrap();
        rec.edit(eng.registry(), |rec| {
            (rec.find_mut(id).unwrap())
                .params_checked_on_drop(eng.registry())
                .set("strength", 0.5f32)
        });
        let (layout_after, uniforms_after) = layout_of(&rec).unwrap();
        assert!(Arc::ptr_eq(&layout, &layout_after));
        assert!(!Arc::ptr_eq(&uniforms, &uniforms_after));

        rec.edit(eng.registry(), |rec| {
            let inst = rec.find_mut(id).unwrap();
            *inst = inst.with_saved_params(|p| p.set("strength", true));
        });
        let refused = layout_of(&rec).map(|_| ()).unwrap_err();
        assert!(
            matches!(refused, crate::error::EngineError::Invalid(_)),
            "{refused}"
        );
    }

    #[test]
    fn ending_a_gesture_takes_back_the_budget_its_drag_borrowed() {
        let reg = Registry::new(crate::registry::DeviceLimits::MOBILE);
        let eng = KeyedEngine::new(crate::testing::gpu(), reg).engine;
        let settled = eng.caches.frames_budget();
        eng.caches.follow_the_drag(Some(InstanceId(1)));
        assert!(eng.caches.frames_budget() > settled);
        eng.end_gesture();
        assert_eq!(eng.caches.frames_budget(), settled);
    }

    #[test]
    fn stale_render_after_the_host_data_changes_does_not_poison_caches_or_proxy() {
        let gpu = crate::testing::gpu();
        let mut reg = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        let def = probe_tool();
        reg.add_tool(def.clone()).unwrap();
        let KeyedEngine {
            engine: eng,
            host_data: key,
        } = KeyedEngine::new(gpu, reg);

        let size = Size::new(64, 64);
        let src_img = SourceImage::new(
            SourceId("race".into()),
            crate::util::hash_bytes(b"race"),
            size,
            Primaries::REC709,
            SourcePixels::Rgb(vec![[0.1, 0.1, 0.1, 1.0]; (size.w * size.h) as usize]),
        );
        let (_source, mut rec) = eng.add_source(src_img).unwrap();
        let inst_id = rec.edit(eng.registry(), |rec| {
            let inst = rec.instance(&def);
            let id = inst.id();
            rec.push(crate::edit::Place::Stack, StackEntry::Tool(inst));
            id
        });
        let src = eng.source(&rec).unwrap();
        let res = eng.resolve(&rec);

        eng.set_lens_profiles(k1_for_every_lens(0.25), &key);
        let preview = || RenderCtx::new(&eng, crate::lock::TurnClass::Interactive, None);
        let switches = || Switches::of(Purpose::Preview { live: None });
        let at = |scale: f32| ReadView::whole(ReadScale::from_policy(scale));
        let (stale_proxy_ctx, stale_direct_ctx) = (preview(), preview());
        let (g1, reqs_g1, base_key_g1, proxy_key_g1) = stale_proxy_ctx
            .run(
                &res,
                src.clone(),
                at(0.5),
                None,
                switches(),
                |stale_proxy| {
                    stale_direct_ctx.run(
                        &res,
                        src.clone(),
                        at(1.0),
                        None,
                        switches(),
                        |stale_direct| {
                            let g1 = stale_direct.pass.plan.layout.host_data.generation();
                            let reqs_g1 = stale_direct
                                .requirements(Region::new(0, 0, 64, 64))
                                .unwrap();
                            let base_key_g1 = stale_direct.base_key(&reqs_g1);
                            let proxy_key_g1 = stale_proxy.proxy_key();

                            eng.set_lens_profiles(k1_for_every_lens(0.75), &key);
                            stale_proxy.run(Region::new(0, 0, 32, 32)).unwrap();
                            stale_direct.run(Region::new(0, 0, 64, 64)).unwrap();
                            Ok((g1, reqs_g1, base_key_g1, proxy_key_g1))
                        },
                    )
                },
            )
            .unwrap();
        let g2 = eng.host_data().generation();
        assert_ne!(
            g1, g2,
            "the UI thread advances the host data while a render runs, starting a new generation"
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
            .run(&res, src.clone(), at(1.0), None, switches(), |ex| {
                Ok(ex.base_key(&reqs_g1))
            })
            .unwrap();
        let fresh_proxy_key = fresh_proxy_ctx
            .run(&res, src.clone(), at(0.5), None, switches(), |ex| {
                Ok(ex.proxy_key())
            })
            .unwrap();
        assert_ne!(
            base_key_g1, fresh_base_key,
            "base_key must include host_data generation"
        );
        assert_ne!(
            proxy_key_g1, fresh_proxy_key,
            "proxy_key must include host_data generation"
        );
        assert_ne!(
            Engine::probe_input_key_for_entries(
                &src,
                res.run_view(),
                res.raw_key(),
                NOTHING_RENDERED,
                AnalysisDevelop::DirectOrFromACachedProxy,
                g1,
                None
            ),
            Engine::probe_input_key_for_entries(
                &src,
                res.run_view(),
                res.raw_key(),
                NOTHING_RENDERED,
                AnalysisDevelop::DirectOrFromACachedProxy,
                g2,
                None
            ),
            "probe_input_key must include host_data generation"
        );
        drop((fresh_direct_ctx, fresh_proxy_ctx));

        let (out_direct, _) = eng
            .render(
                &rec,
                &crate::render::Render::preview(
                    RenderRequest::full(RenderScale::new(1.0)),
                    crate::render::NEVER_STALE,
                ),
                crate::render::Encoded,
            )
            .unwrap();
        let (out_proxy, _) = eng
            .render(
                &rec,
                &crate::render::Render::preview(
                    RenderRequest::full(RenderScale::new(0.5)),
                    crate::render::NEVER_STALE,
                ),
                crate::render::Encoded,
            )
            .unwrap();
        let probe = eng.frame_probe_value(&rec, inst_id).unwrap().unwrap();
        assert_eq!(
            probe.stat[0], 0.75,
            "a fresh render sees the new generation's probe"
        );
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
