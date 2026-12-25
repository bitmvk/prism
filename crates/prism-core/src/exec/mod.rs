mod base;
mod dispatch;
mod flow;
mod masks;
mod output_sharpening;
mod plate;
mod probes;
mod range;
mod region;
mod reqs;
mod tiles;

pub(crate) use base::*;
use dispatch::*;
pub(crate) use flow::*;
pub(crate) use masks::*;
pub(crate) use probes::*;
pub(crate) use range::*;
pub use region::*;
pub(crate) use reqs::*;
pub(crate) use tiles::*;

use crate::cache::{
    AnalysedTile, AnalysisBase, AnalysisBaseKey, AnalysisDevelop, AnalysisPrefix, AnalysisReader,
    DevelopInputs, FrameKey, Key, MaskLayerKey, ProbeOutcome, ProxyContentKey, ProxyEntry,
    ProxyKey, ProxySlot, RangeInputKey, RangeMaskKey, Store, UploadKey, WorkingInputs,
};
use crate::calibration::CameraCalibration;
use crate::color::{Cct, WorkingSpace};
use crate::edit::{
    Combine, EditRecord, Instance, InstanceId, Mask, MaskStack, Node, Role, StackEntry,
    index_holding, index_holding_mask, walk_entries,
};
use crate::engine::{
    Engine, EngineUnit, ProbeSite, RANGE_ANALYSIS_LONG_EDGE, RANGE_PREFILTER_EPS,
    RANGE_PREFILTER_RADIUS_ANALYSIS_PX, ReadView, RenderStats, StoppedFrame, probe_scale_for,
};
use crate::error::{EngineError, Result, TileBound, TooLargeToTile, ToolFailure};
use crate::export::Sharpening;
use crate::geom::{Pt, Rect, Size};
use crate::gpu::{BufferRange, GpuContext, Img, LutVolume, Recording, Res, Stitcher, rgba_f32};
use crate::internal::{
    FilterBlendParams, Internal, InternalParams, LinearizeCodesParams, MaskCombineParams,
    MaskFinishParams, MaskMixParams, MaskMixPlateParams, OutputSharpenBaseHParams,
    OutputSharpenBaseVParams, OutputSharpenFinishParams, ProxyDownsampleParams,
    RangePrefilterApplyParams, RangePrefilterCoefficientsHParams,
    RangePrefilterCoefficientsVParams, RangePrefilterMomentsHParams, RangePrefilterSolveVParams,
    RangeSampleParams, ResampleInChunksParams, ResampleParams, ResampleWarpParams,
    StampFromProxyParams, StampIntoParams, TWO_CHANNEL_FORMAT, WARP_TABLE, WbScaleParams,
    code_value_rows,
};
use crate::io::{SourceImage, SourcePixels};
use crate::params::{BlobRef, ParamPath};
use crate::plan::{Layout, LayoutAt, PlannedAt, Uniforms};
use crate::raw::Original;
use crate::render::{Purpose, RenderCtx, SourceInputs};
use crate::resolve::{Resolved, RunView};
use crate::scale::ReadScale;
use crate::tool::{
    Caller, CpuImage, HookFailure, PlannedPasses, ProbeCtx, ProbeValue, ReachPx, TexRef, Tool,
    ToolId, ToolKind, WhenSkipped,
};
use crate::util::{ContentHash, mix};
use crate::wgsl::assemble::{
    dab_unit, geometry_unit, image_under_dabs_unit, pass_inside_the_resample_unit, pass_unit,
    pixel_unit, writes_what_a_resample_reads,
};
use crate::wgsl::block::{GpuBlock, UniformArray, WgslEnum};
use crate::wgsl::globals::{
    CORE_GLOBALS_BYTES_AT_MOST, CoreGlobals, LARGEST_FOOTPRINT_PX, WorkingMatrices,
};
use crate::wgsl::pass_reads::PassReads;
use crate::wgsl::{CoreDataRef, DAB_CHUNK, DAB_LEN, param_offset};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

pub(crate) const ALIGN: i32 = 8;
const MASK_ONLY_INSIDE_A_MASK: &str =
    "validation keeps tools that read the mask inside mask stacks";
const WIDENED_FILTER_RADII: i32 = 2;
const GEOMETRY_MARGIN: i32 = WIDENED_FILTER_RADII * LARGEST_FOOTPRINT_PX + 1;

pub(crate) struct Plan {
    pub layout: Arc<Layout>,
    pub uniforms: Arc<Uniforms>,
    pub probes: HashMap<InstanceId, Arc<PlannedProbe>>,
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
    pub no_image_under_dabs: Img,
    pub value_of_each_code: Img,
    pub full_coverage: Img,
    pub zeros_of_a_pass_that_does_not_run: Img,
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
    pub(crate) const EVERY_RAW_TOOL: usize = usize::MAX;

    pub(crate) fn at(self) -> Option<InstanceId> {
        match self {
            Stop::BeforeStack { .. } => None,
            Stop::Before(id) | Stop::After(id) | Stop::MaskOf(id) | Stop::MaskInItsFrame(id) => {
                Some(id)
            }
        }
    }

    pub(crate) fn mask(self) -> Option<InstanceId> {
        match self {
            Stop::MaskOf(id) | Stop::MaskInItsFrame(id) => Some(id),
            _ => None,
        }
    }

    pub(crate) fn is_before(self, id: InstanceId) -> bool {
        matches!(
            self,
            Stop::Before(_) | Stop::MaskOf(_) | Stop::MaskInItsFrame(_)
        ) && self.at() == Some(id)
    }

    pub(crate) fn in_record(self, rec: &EditRecord) -> Self {
        match self {
            Stop::BeforeStack { raw_tools } => Stop::BeforeStack {
                raw_tools: raw_tools.min(rec.raw().map_or(0, |raw| raw.tools.len())),
            },
            Stop::Before(id) => match rec.mask_holding(id) {
                Some(ms) => Stop::Before(ms.id),
                None => self,
            },
            other => other,
        }
    }

    pub(crate) fn is_after(self, id: InstanceId) -> bool {
        self == Stop::After(id)
    }

    fn renders_final_frame(stop: Option<Self>) -> bool {
        matches!(stop, None | Some(Stop::MaskOf(_)))
    }

    fn needs_the_whole_developed_base(stop: Option<Self>, rec: &EditRecord) -> bool {
        match stop {
            Some(Stop::BeforeStack { raw_tools }) => {
                raw_tools >= rec.raw().map_or(0, |raw| raw.tools.len())
            }
            stop => Stop::renders_final_frame(stop),
        }
    }
}

pub(crate) fn reaches_into(stop: Option<Stop>, e: &StackEntry) -> bool {
    stop.and_then(Stop::at).is_some_and(|id| e.holds(id))
}

fn stops_inside(stop: Option<Stop>, ms: &MaskStack) -> bool {
    stop.and_then(Stop::at)
        .is_some_and(|id| id != ms.id && index_holding(ms.entries(), id).is_some())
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

#[derive(Clone, Copy)]
struct KeptAnalysis {
    dragged: InstanceId,
    read_by: InstanceId,
}

pub(crate) struct Switches {
    caching: bool,
    develops_through_proxy: bool,
    live: Option<InstanceId>,
    cancellable: bool,
    base: Option<(Img, ReadScale)>,
    keeps_the_analysis: Option<KeptAnalysis>,
    output_sharpening: Option<Sharpening>,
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
            keeps_the_analysis: None,
            output_sharpening: None,
        }
    }

    pub(crate) fn sharpening_the_output(self, output_sharpening: Option<Sharpening>) -> Self {
        Self {
            output_sharpening,
            ..self
        }
    }

    fn live_tool_develops_the_raw(&self, rec: &EditRecord) -> bool {
        let (Some(live), Some(raw)) = (self.live, rec.raw()) else {
            return false;
        };
        std::iter::once(&raw.demosaic)
            .chain(&raw.tools)
            .any(|t| t.id() == live)
    }

    pub(crate) fn direct_from(base: Option<(Img, ReadScale)>) -> Self {
        Self {
            develops_through_proxy: false,
            cancellable: false,
            base,
            ..Self::of(Purpose::Final)
        }
    }

    fn keeping_the_analysis_before(self, dragged: Option<InstanceId>, read_by: InstanceId) -> Self {
        Self {
            keeps_the_analysis: dragged.map(|dragged| KeptAnalysis { dragged, read_by }),
            ..self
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
    coverage: Option<Img>,
    pixels_read_by_this_render: u64,
    globals_of_the_photo: CoreGlobals,
    shared_content_tools_may_read: Option<u64>,
    shared_content_raw_tools_may_read: Option<u64>,
}

const RENDER_CALLER: Caller = Caller::Plan;

pub(crate) struct Exec<'a> {
    pub ctx: &'a RenderCtx<'a>,
    pub eng: &'a Engine,
    pub res: RunView<'a>,
    pub pass: Pass,
    range_inputs: HashMap<InstanceId, RangeInput>,
    range_masks: HashMap<InstanceId, Img>,
    range_prefiltered: HashMap<InstanceId, ((Region, u32), Img)>,
    canonical: OnceLock<Arc<SourceImage>>,
    pub work: Recording<'a>,
}

impl Drop for Exec<'_> {
    fn drop(&mut self) {
        self.range_inputs.clear();
        self.range_masks.clear();
        self.range_prefiltered.clear();
        self.work.submit();
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct ToolVersion {
    id: ToolId,
    version: u32,
}

impl ToolVersion {
    pub(crate) fn of(def: &Tool) -> Self {
        Self {
            id: def.id.clone(),
            version: def.version,
        }
    }

    fn all(defs: &[(&Tool, &Instance)]) -> Vec<Self> {
        defs.iter().map(|(d, _)| Self::of(d)).collect()
    }
}

impl ShaderUnitKey {
    pub(crate) fn tools(&self) -> Vec<&ToolId> {
        match self {
            Self::Internal(_) => Vec::new(),
            Self::Pixel { tools, .. } | Self::Geometry(tools) => {
                tools.iter().map(|t| &t.id).collect()
            }
            Self::Dabs(tool)
            | Self::ImageUnderDabs(tool)
            | Self::Pass { tool, .. }
            | Self::PassInsideTheResample { tool, .. } => {
                vec![&tool.id]
            }
        }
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
    ImageUnderDabs(ToolVersion),
    Pass {
        tool: ToolVersion,
        pass: String,
    },
    PassInsideTheResample {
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
        let layout = ctx.layout_at(
            RENDER_CALLER,
            res,
            &src,
            LayoutAt {
                scale: view.scale,
                raw_tools,
            },
        )?;
        let uniforms = ctx.uniforms(res, &layout)?;
        let plan = Plan {
            layout,
            uniforms,
            probes: HashMap::new(),
        };
        let scale = view.scale.get();
        let mut proxy_scale = view.develop.get();
        let core = eng.core_resources(&plan.uniforms.res, &ctx.hold);
        let shared_content_read_by = |tools: Vec<&Instance>| {
            (eng.any_may_read_what_other_tools_share(tools)).then(|| plan.uniforms.res.content())
        };
        let raw_tools_and_demosaic = (res.record().raw().iter())
            .flat_map(|raw| raw.tools.iter().chain([&raw.demosaic]))
            .collect();
        let shared_content_tools_may_read = shared_content_read_by(res.record().instances());
        let shared_content_raw_tools_may_read = shared_content_read_by(raw_tools_and_demosaic);
        let is_binned = matches!(src.original, Some(Original::QuickBinned { .. }));
        let data_gen = plan.layout.host_data.generation();
        assert_eq!(
            data_gen,
            ctx.host_data.generation(),
            "a pass plans with the host data of its render"
        );
        let inputs = ctx.inputs_of(&src, res);
        let develop_inputs = inputs.working.developed_by(res.raw_key_of_first(raw_tools));
        let mut use_proxy = false;
        if switches.develops_through_proxy
            && proxy_scale < 1.0
            && Stop::needs_the_whole_developed_base(stop, res.record())
            && eng.proxy_enabled()
        {
            let max_side = eng.gpu().device.limits().max_texture_dimension_2d;
            let cap = eng.caches.share(Store::Proxies);
            let slot = (inputs.working.source().id(), is_binned);
            let proxy_content =
                inputs.proxy_content(res.run_view(), shared_content_raw_tools_may_read);
            let cached = eng
                .caches
                .proxy(&slot, &ctx.hold)
                .filter(|e| e.content_key == proxy_content)
                .map(|e| e.scale.get())
                .filter(|&c| proxy_reusable(c, scale, proxy_scale));
            let stepped_scale =
                largest_proxy_scale(src.size, proxy_step(proxy_scale), max_side, cap);
            let a_proxy_built_now_is_stale_by_the_next_frame =
                switches.live_tool_develops_the_raw(res.record());
            match cached {
                Some(c) if !(proxy_too_dense(c, proxy_scale) && stepped_scale >= scale) => {
                    proxy_scale = c;
                    use_proxy = true;
                }
                _ if stepped_scale >= scale && !a_proxy_built_now_is_stale_by_the_next_frame => {
                    proxy_scale = stepped_scale;
                    use_proxy = true;
                }
                _ => {}
            }
        }
        let long_edge = src.size.long_edge() as f32;
        let globals_of_the_photo = globals_of_the_photo(&src, &res.record().working());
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
            coverage: None,
            pixels_read_by_this_render: 0,
            globals_of_the_photo,
            shared_content_tools_may_read,
            shared_content_raw_tools_may_read,
        })
    }

    pub(crate) fn out_frame(&self) -> FrameExtent {
        frame_at(&self.plan.layout, self.stop, self.src.size)
    }
}

pub(crate) fn frame_at(layout: &Layout, stop: Option<Stop>, source: Size) -> FrameExtent {
    match stop {
        None | Some(Stop::MaskOf(_)) => layout.final_frame,
        Some(Stop::BeforeStack { .. }) => source_frame(source),
        Some(Stop::After(id)) => layout
            .frames_out
            .get(&id)
            .copied()
            .unwrap_or_else(|| layout.frame_of(id)),
        Some(Stop::Before(id) | Stop::MaskInItsFrame(id)) => layout.frame_of(id),
    }
}

impl RenderCtx<'_> {
    pub(crate) fn run<'r, T>(
        &'r self,
        res: &'r Resolved<'r>,
        src: Arc<SourceImage>,
        view: ReadView,
        stop: Option<Stop>,
        switches: Switches,
        work: impl FnOnce(&mut Exec<'r>) -> Result<T>,
    ) -> Result<T> {
        self.run_planned(res, src, view, stop, switches, work)
            .result
    }

    pub(crate) fn run_planned<'r, T>(
        &'r self,
        res: &'r Resolved<'r>,
        src: Arc<SourceImage>,
        view: ReadView,
        stop: Option<Stop>,
        switches: Switches,
        work: impl FnOnce(&mut Exec<'r>) -> Result<T>,
    ) -> Planned<T> {
        let mut plan = None;
        let result = (|| {
            self.take_the_render_turn()?;
            self.hold.keep(self.eng.opened(res.record())?);
            self.eng.gpu().with_error_scopes(|| {
                #[cfg(feature = "test-util")]
                self.eng.raise_injected_gpu_error();
                let pass = Pass::new(self, res, src, view, stop, switches)?;
                plan = Some(pass.plan.layout.clone());
                let mut ex = Exec::new(self, res, pass);
                ex.plan_probes()?;
                work(&mut ex)
            })
        })();
        self.eng.gpu().staging().keep_one_upload_buffer();
        let every_key_names_what_was_left_out =
            (res.plan_failures().iter()).all(|failed| failed.failure.explained_by_its_inputs());
        if !every_key_names_what_was_left_out {
            (self.eng.caches).forget_renders_of_source(&res.record().source().id.0);
        }
        Planned { plan, result }
    }
}

pub(crate) struct Planned<T> {
    pub plan: Option<Arc<Layout>>,
    pub result: Result<T>,
}

impl<'a> Exec<'a> {
    fn new(ctx: &'a RenderCtx<'a>, res: &'a Resolved<'a>, pass: Pass) -> Self {
        let eng = ctx.eng;
        Self {
            ctx,
            eng,
            res: res.run_view(),
            pass,
            range_inputs: HashMap::new(),
            range_masks: HashMap::new(),
            range_prefiltered: HashMap::new(),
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

    fn in_sub_pass<T>(
        &mut self,
        pass: Pass,
        step: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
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

    fn sub_pass(
        &self,
        src: Arc<SourceImage>,
        scale: ReadScale,
        stop: Stop,
        switches: Switches,
    ) -> Result<Pass> {
        self.res
            .plan_pass(self.ctx, src, ReadView::whole(scale), Some(stop), switches)
    }

    fn planned_passes(&self, inst: &Instance, at: PlannedAt) -> &PlannedPasses {
        self.pass.plan.layout.planned().passes(inst.id(), at)
    }

    fn read_scale(&self, at: PlannedAt) -> ReadScale {
        match at {
            PlannedAt::LayoutScale => self.pass.scale,
            PlannedAt::SourceScale => ReadScale::SOURCE,
        }
    }

    fn is_pixel_run(&self, inst: &Instance) -> Result<bool> {
        let def = self.res.tool(inst)?;
        Ok(def.kind.is_pixel_shader()
            || def.uses_pixel_fast_path(self.planned_passes(inst, PlannedAt::LayoutScale)))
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_bound_sampling_rejects_a_single_nan_sample() {
        let r = Region::new(0, 0, 100, 100);
        let fout = FrameExtent { pt: [1.0, 1.0] };
        let nan_at_one_sample = |points: &[Pt]| {
            Ok(points
                .iter()
                .map(|&p| {
                    if (p.x - 0.125).abs() < 1e-4 && p.y.abs() < 1e-6 {
                        Pt::new(f32::NAN, 0.0)
                    } else {
                        p
                    }
                })
                .collect())
        };
        assert_eq!(
            mapped_bounds(nan_at_one_sample, r, fout, 100.0, 1e6),
            None,
            "one NaN sample makes the whole input be read"
        );
        let failing = |_: &[Pt]| {
            Err(crate::tool::HookError::from(
                "a point the map cannot answer",
            ))
        };
        assert_eq!(
            mapped_bounds(failing, r, fout, 100.0, 1e6),
            None,
            "a point the map cannot answer makes the whole input be read"
        );
        let b = mapped_bounds(|points: &[Pt]| Ok(points.to_vec()), r, fout, 100.0, 1e6)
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
        assert!(
            proxy_reusable(0.5, 0.3, 0.3),
            "final frame (scale == develop): any proxy at least as fine"
        );
        assert!(!proxy_reusable(0.25, 0.3, 0.3));
        assert!(
            proxy_reusable(0.25, 0.4, 0.8),
            "interactive frame: a proxy down to half the frame's own density"
        );
        assert!(!proxy_reusable(0.19, 0.4, 0.8));
    }

    #[test]
    fn a_proxy_more_than_a_step_denser_is_replaced() {
        assert!(
            !proxy_too_dense(0.25, 0.2),
            "one step (√2) above the 0.25 step is kept; two steps are not"
        );
        assert!(!proxy_too_dense(0.5f32.powf(1.5), 0.2));
        assert!(proxy_too_dense(0.5, 0.2));
        assert!(proxy_too_dense(1.0, 0.3));
    }
}
