use crate::cache::{DevelopInputs, Key, LayoutKey, UniformsKey};
use crate::edit::{BlobContent, EditRecord, Instance, InstanceId, Node, StackEntry, walk_entries};
use crate::error::Result;
use crate::exec::{FrameExtent, sees_captured_frame, source_frame};
use crate::geom::Size;
use crate::gpu::{AlignedBlocks, BufferRange, GpuContext, uniform_blocks};
use crate::host::HostData;
use crate::io::{GainMap, LensInfo, LensWarp, SourceImage};
use crate::lock::TurnClass;
use crate::params::BlobRef;
use crate::render::RenderCtx;
use crate::resolve::{PlanFailure, Resolved};
use crate::scale::ReadScale;
use crate::tool::{Blob, Caller, Ctx, HookOutcome, PlannedPasses, PointMap, ToolDef};
use crate::wgsl::{BlobLookup, BlobTexels, Resources, SerializeCtx, serialize_params};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::{Arc, OnceLock};

const SMALLEST_FRAME_SIDE: f32 = 1e-4;

impl FrameExtent {
    fn bounded_by(r: crate::geom::Rect) -> Self {
        FrameExtent {
            pt: [
                r.width().max(SMALLEST_FRAME_SIDE),
                r.height().max(SMALLEST_FRAME_SIDE),
            ],
        }
    }
}

struct SourceView {
    size: Size,
    bin_factor: u32,
    lens: Option<Arc<LensInfo>>,
    shading: Option<Arc<GainMap>>,
    as_shot: Option<crate::color::Cct>,
    camera: Option<Arc<crate::calibration::CameraCalibration>>,
}

#[derive(Clone, Copy)]
pub(crate) struct LayoutAt {
    pub scale: ReadScale,
    pub raw_tools: usize,
}

pub(crate) struct Layout {
    key: Key<LayoutKey>,
    pub scale: ReadScale,
    pub frames: HashMap<InstanceId, FrameExtent>,
    pub frames_out: HashMap<InstanceId, FrameExtent>,
    pub final_frame: FrameExtent,
    pub warp: Option<Arc<LensWarp>>,
    pub host_data: HostData,
    source: SourceView,
    failed: Vec<PlanFailure>,
    planned: PlannedHooks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum PlannedAt {
    LayoutScale,
    SourceScale,
}

#[derive(Default)]
pub(crate) struct PlannedHooks {
    passes: HashMap<(InstanceId, PlannedAt), PlannedPasses>,
    inverse: HashMap<InstanceId, PointMap>,
}

impl PlannedHooks {
    pub(crate) fn passes(&self, id: InstanceId, at: PlannedAt) -> &PlannedPasses {
        self.passes.get(&(id, at)).unwrap_or_else(|| {
            panic!("the plan decides the passes of every instance that runs, {id:?} at {at:?}")
        })
    }

    pub(crate) fn inverse(&self, id: InstanceId) -> &PointMap {
        self.inverse.get(&id).unwrap_or_else(|| {
            panic!("the plan builds the inverse map of every geometry instance that runs, {id:?}")
        })
    }
}

impl Layout {
    pub(crate) fn key_for(
        res: &Resolved,
        src: &SourceImage,
        at: LayoutAt,
        host_data: &HostData,
    ) -> Key<LayoutKey> {
        DevelopInputs::of(src, res.run_view(), host_data.generation()).key((
            res.layout_stack_key(),
            res.left_out(),
            at.scale.bits(),
            at.raw_tools,
        ))
    }

    pub(crate) fn build(
        caller: Caller,
        res: &Resolved,
        src: &SourceImage,
        at: LayoutAt,
        host_data: HostData,
    ) -> Result<Self> {
        let start = source_frame(src.size);
        let scale = at.scale;
        let key = Self::key_for(res, src, at, &host_data);
        let mut failed = Vec::new();
        let warp = lens_warp_of(caller, res, src, at.raw_tools, &mut failed)?;
        let mut layout = Layout {
            key,
            scale,
            frames: HashMap::new(),
            frames_out: HashMap::new(),
            final_frame: start,
            warp,
            host_data,
            source: SourceView {
                size: src.size,
                bin_factor: src.bin_factor(),
                lens: src.lens.clone(),
                shading: src.shading.clone(),
                as_shot: src.as_shot,
                camera: src.camera.clone(),
            },
            failed,
            planned: PlannedHooks::default(),
        };
        if let Some(raw) = &res.record().raw() {
            for t in raw.tools.iter().chain([&raw.demosaic]) {
                layout.frames.insert(t.id(), start);
            }
        }
        layout.final_frame = layout.propagate(caller, res, res.record().stack(), start)?;
        layout.plan_hooks(caller, res);
        layout.refuse_a_failed_demosaic(res)?;
        Ok(layout)
    }

    fn propagate(
        &mut self,
        caller: Caller,
        res: &Resolved,
        entries: &[StackEntry],
        mut frame: FrameExtent,
    ) -> Result<FrameExtent> {
        for e in entries {
            match e {
                StackEntry::Tool(inst) => {
                    self.frames.insert(inst.id(), frame);
                    if !res.noop(inst) {
                        let def = res.def(inst)?;
                        let ctx = self.ctx(def, frame, self.scale);
                        match def.frame_bounds(caller, inst.params(), &ctx, frame.rect()) {
                            Ok(Some(r)) => frame = FrameExtent::bounded_by(r),
                            Ok(None) => {}
                            Err(failure) => self.failed.push(res.fail_in_plan(inst, failure)),
                        }
                    }
                    self.frames_out.insert(inst.id(), frame);
                }
                StackEntry::Masked(ms) => {
                    self.frames.insert(ms.id(), frame);
                    for l in &ms.mask.layers {
                        self.frames.insert(l.source.id(), frame);
                    }
                    for m in &ms.mask.modifiers {
                        self.frames.insert(m.id(), frame);
                    }
                    self.propagate(caller, res, ms.entries(), frame)?;
                }
            }
        }
        Ok(frame)
    }

    fn plan_hooks(&mut self, caller: Caller, res: &Resolved) {
        let raw_ids: Vec<InstanceId> = (res.record().raw().iter())
            .flat_map(|raw| raw.tools.iter().chain([&raw.demosaic]))
            .map(|t| t.id())
            .collect();
        res.record().walk(|n, _| {
            if let Node::Instance(inst, _) = n
                && !res.noop(inst)
                && let Ok(def) = res.def(inst)
                && let Err(failure) =
                    self.plan_hooks_of(caller, def, inst, raw_ids.contains(&inst.id()))
            {
                self.failed.push(res.fail_in_plan(inst, failure));
            }
            ControlFlow::<()>::Continue(())
        });
    }

    fn plan_hooks_of(
        &mut self,
        caller: Caller,
        def: &ToolDef,
        inst: &crate::edit::Instance,
        read_at_source_scale: bool,
    ) -> std::result::Result<(), crate::tool::HookFailure> {
        let id = inst.id();
        let mut scales = vec![(PlannedAt::LayoutScale, self.scale)];
        if read_at_source_scale {
            scales.push((PlannedAt::SourceScale, ReadScale::SOURCE));
        }
        for (at, scale) in scales {
            let passes = def.plan_passes(caller, inst.params(), &self.ctx_of(def, id, scale))?;
            self.planned.passes.insert((id, at), passes);
        }
        if def.is_geometry() {
            match def.callbacks.inverse_map(
                caller,
                inst.params(),
                &self.ctx_of(def, id, self.scale),
            ) {
                HookOutcome::Value(map) => drop(self.planned.inverse.insert(id, map)),
                HookOutcome::Failed(failure) => return Err(failure),
                HookOutcome::NotDefined => {
                    unreachable!("registration refuses a geometry tool without an inverse hook")
                }
            }
        }
        Ok(())
    }

    fn refuse_a_failed_demosaic(&self, res: &Resolved) -> Result<()> {
        let Some(raw) = &res.record().raw() else {
            return Ok(());
        };
        match self.failed.iter().find(|f| f.at == raw.demosaic.id()) {
            Some(f) => Err(crate::error::EngineError::DemosaicFailed {
                at: f.at,
                tool: f.tool.clone(),
                label: res
                    .def(&raw.demosaic)
                    .map_or_else(|_| f.tool.to_string(), |def| def.name.clone()),
                failure: f.failure.clone(),
            }),
            None => Ok(()),
        }
    }

    pub(crate) fn planned(&self) -> &PlannedHooks {
        &self.planned
    }

    pub(crate) fn failures_explained_by_their_inputs(&self) -> bool {
        self.failed
            .iter()
            .all(|f| f.failure.explained_by_its_inputs())
    }

    pub(crate) fn failed_instances(&self) -> impl Iterator<Item = InstanceId> + '_ {
        self.failed.iter().map(|f| f.at)
    }

    pub(crate) fn mark_failures(&self, res: &Resolved) {
        for f in &self.failed {
            res.fail_in_plan(
                res.record()
                    .find(f.at)
                    .expect("a layout's failures are instances of the record it was built for"),
                f.failure.clone(),
            );
        }
    }

    pub(crate) fn frame_of(&self, id: InstanceId) -> FrameExtent {
        *self
            .frames
            .get(&id)
            .expect("a layout places every instance and mask stack of the record it was built for")
    }

    pub(crate) fn ctx(&self, def: &ToolDef, frame: FrameExtent, scale: ReadScale) -> Ctx {
        self.ctx_seeing_lens_warp(!sees_captured_frame(def), frame, scale)
    }

    pub(crate) fn ctx_of(&self, def: &ToolDef, id: InstanceId, scale: ReadScale) -> Ctx {
        self.ctx(def, self.frame_of(id), scale)
    }

    pub(crate) fn mask_stack_ctx(&self, id: InstanceId, scale: ReadScale) -> Ctx {
        self.ctx_seeing_lens_warp(true, self.frame_of(id), scale)
    }

    fn ctx_seeing_lens_warp(
        &self,
        sees_lens_warp: bool,
        frame: FrameExtent,
        scale: ReadScale,
    ) -> Ctx {
        let at_source_frame = frame == source_frame(self.source.size);
        let full_source_size = Size::new(
            self.source.size.w * self.source.bin_factor,
            self.source.size.h * self.source.bin_factor,
        );
        Ctx {
            scale: scale.per_full_res_source_px(self.source.bin_factor),
            source_size: full_source_size,
            frame: frame.rect(),
            lens: self.source.lens.clone(),
            shading: self.source.shading.clone(),
            lens_warp: self
                .warp
                .clone()
                .filter(|_| sees_lens_warp && at_source_frame),
            as_shot: self.source.as_shot,
            camera: self.source.camera.clone(),
            host: self.host_data.clone(),
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        const BYTES_PER_PLACED_ID: u64 = 32;
        BYTES_PER_PLACED_ID * (self.frames.len() + self.frames_out.len()) as u64
    }

    pub(crate) fn uniforms_key(&self, res: &Resolved) -> Key<UniformsKey> {
        self.key.derive((res.stack_key(), res.left_out()))
    }
}

fn lens_warp_of(
    caller: Caller,
    res: &Resolved,
    src: &SourceImage,
    raw_tools: usize,
    failed: &mut Vec<PlanFailure>,
) -> Result<Option<Arc<LensWarp>>> {
    let (Some(w), Some(raw)) = (src.lens_warp.as_ref(), res.record().raw()) else {
        return Ok(None);
    };
    for t in raw.tools.iter().take(raw_tools).filter(|t| res.runs(t)) {
        let def = res.def(t)?;
        match def.callbacks.lens_warp(caller, t.params()) {
            HookOutcome::NotDefined => continue,
            HookOutcome::Value(parts) => return Ok(crate::warp::select(w, parts)),
            HookOutcome::Failed(failure) => failed.push(res.fail_in_plan(t, failure)),
        }
    }
    Ok(None)
}

pub(crate) struct Uniforms {
    by_instance: HashMap<InstanceId, Vec<u8>>,
    pub res: Arc<Resources>,
    on_gpu: OnceLock<UniformsOnGpu>,
}

struct UniformsOnGpu {
    buffer: wgpu::Buffer,
    at: HashMap<InstanceId, BufferRange>,
}

impl Uniforms {
    pub(crate) fn build(
        res: &Resolved,
        layout: &Layout,
        earlier: Option<Arc<Resources>>,
    ) -> Result<Self> {
        let rec = res.record();
        let mut out = SerializedInstances {
            by_instance: HashMap::new(),
            shared: Resources::reusing_dabs_of(earlier),
        };
        let lookup = Lookup(rec);
        const RAW_TOOLS_RUN_AT_SOURCE_SCALE: ReadScale = ReadScale::SOURCE;
        if let Some(raw) = &rec.raw() {
            for t in raw.tools.iter().chain([&raw.demosaic]) {
                out.add(res, layout, &lookup, t, RAW_TOOLS_RUN_AT_SOURCE_SCALE)?;
            }
        }
        let failed = walk_entries(rec.stack(), |n, _| match n {
            Node::Instance(inst, _) => match out.add(res, layout, &lookup, inst, layout.scale) {
                Ok(()) => ControlFlow::Continue(()),
                Err(e) => ControlFlow::Break(e),
            },
            Node::Mask(_) => ControlFlow::Continue(()),
        });
        match failed {
            Some(e) => Err(e),
            None => Ok(Uniforms {
                by_instance: out.by_instance,
                res: out.shared.finished(),
                on_gpu: OnceLock::new(),
            }),
        }
    }

    pub(crate) fn bound(&self, gpu: &GpuContext, inst: &Instance) -> (wgpu::Buffer, BufferRange) {
        let on_gpu = self.on_gpu.get_or_init(|| {
            let mut blocks = AlignedBlocks::for_uniforms_on(gpu);
            let at = (self.by_instance.iter())
                .map(|(id, block)| (*id, blocks.push(block)))
                .collect();
            UniformsOnGpu {
                buffer: uniform_blocks(gpu, &blocks),
                at,
            }
        });
        let range = on_gpu
            .at
            .get(&inst.id())
            .expect("uniforms are serialized for every instance that runs");
        (on_gpu.buffer.clone(), *range)
    }

    pub(crate) fn of(&self, inst: &Instance) -> &[u8] {
        self.by_instance
            .get(&inst.id())
            .expect("uniforms are serialized for every instance that runs")
    }

    #[cfg(test)]
    pub(crate) fn holding_data_of(bytes: usize) -> Self {
        let mut res = Resources::default();
        res.data = vec![0.0; bytes / std::mem::size_of::<f32>()];
        Self {
            by_instance: HashMap::new(),
            res: Arc::new(res),
            on_gpu: OnceLock::new(),
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        let blocks = self.by_instance.values().map(Vec::len).sum::<usize>();
        (blocks + std::mem::size_of_val(self.res.data.as_slice())) as u64
    }
}

struct SerializedInstances {
    by_instance: HashMap<InstanceId, Vec<u8>>,
    shared: Resources,
}

impl SerializedInstances {
    fn add(
        &mut self,
        res: &Resolved,
        layout: &Layout,
        lookup: &Lookup,
        inst: &Instance,
        scale: ReadScale,
    ) -> Result<()> {
        if res.noop(inst) {
            return Ok(());
        }
        let def = res.def(inst)?;
        let working = res.record().working();
        let mut cx = SerializeCtx {
            working: &working,
            scale: scale.per_full_res_source_px(layout.source.bin_factor),
            res: &mut self.shared,
            blobs: lookup,
        };
        let bytes = serialize_params(
            &def.params,
            inst.params(),
            inst.opacity(),
            inst.blend().code(),
            layout.frame_of(inst.id()).pt,
            &mut cx,
        );
        self.by_instance.insert(inst.id(), bytes);
        Ok(())
    }
}

struct Lookup<'a>(&'a EditRecord);

impl BlobLookup for Lookup<'_> {
    fn texels(&self, r: &BlobRef) -> BlobTexels {
        const A_MISSING_BLOB_READS_AS_ZERO_VALUES: BlobTexels = BlobTexels::Values;
        self.0
            .blobs()
            .get(r)
            .map_or(A_MISSING_BLOB_READS_AS_ZERO_VALUES, |b| {
                BlobTexels::of(&b.data)
            })
    }

    fn lut(&self, r: &BlobRef) -> Option<(BlobContent, Arc<Blob>)> {
        self.0.blobs().shared(r)
    }
}

impl RenderCtx<'_> {
    pub(crate) fn layout(
        &self,
        caller: Caller,
        res: &Resolved,
        src: &SourceImage,
        scale: ReadScale,
    ) -> Result<Arc<Layout>> {
        self.layout_at(
            caller,
            res,
            src,
            LayoutAt {
                scale,
                raw_tools: res.raw_tool_count(),
            },
        )
    }

    pub(crate) fn layout_at(
        &self,
        caller: Caller,
        res: &Resolved,
        src: &SourceImage,
        at: LayoutAt,
    ) -> Result<Arc<Layout>> {
        self.eng.check_valid_src(res, Some(src))?;
        let key = Layout::key_for(res, src, at, &self.host_data);
        if let Some(layout) = self.eng.caches.get(&key, &self.hold) {
            layout.mark_failures(res);
            return Ok(layout);
        }
        let layout = Layout::build(caller, res, src, at, self.host_data.clone())?;
        match layout.failures_explained_by_their_inputs() {
            true => {
                let bytes = layout.bytes();
                Ok(self.eng.caches.put(key, layout, bytes, &self.hold))
            }
            false => Ok(Arc::new(layout)),
        }
    }

    pub(crate) fn uniforms(&self, res: &Resolved, layout: &Layout) -> Result<Arc<Uniforms>> {
        self.eng
            .caches
            .get_or_build(layout.uniforms_key(res), &self.hold, || {
                let earlier = self.eng.caches.newest_uniform_resources();
                let uniforms = Uniforms::build(res, layout, earlier)?;
                if self.class == TurnClass::Interactive {
                    self.eng.caches.note_newest_uniforms(&uniforms);
                }
                let bytes = uniforms.bytes();
                Ok((uniforms, bytes))
            })
    }
}
