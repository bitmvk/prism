use crate::edit::{EditRecord, Instance, InstanceId, Node, StackEntry, walk_entries};
use crate::engine::Result;
use crate::exec::{Frame, sees_captured_frame, source_frame};
use crate::geom::Size;
use crate::io::{GainMap, LensInfo, LensWarp, SourceImage};
use crate::params::BlobRef;
use crate::resolve::Resolved;
use crate::tool::{Ctx, ToolData, ToolDef};
use crate::util::ContentHash;
use crate::wgsl::{BlobLookup, LUT_SIZE, Resources, SerializeCtx, serialize_params};
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::sync::Arc;

const SMALLEST_FRAME_SIDE: f32 = 1e-4;

impl Frame {
    fn bounded_by(r: crate::geom::Rect) -> Self {
        Frame {
            pt: [r.width().max(SMALLEST_FRAME_SIDE), r.height().max(SMALLEST_FRAME_SIDE)],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct LayoutKey(u64);

impl LayoutKey {
    fn of(res: &Resolved, src: &SourceImage, scale: f32, tool_data: &ToolData) -> Self {
        LayoutKey(
            (
                (res.stack_key(), res.raw_key(), res.working_key()),
                (src.content_hash, src.size, src.proxy_bin_factor()),
                (scale.to_bits(), tool_data.generation()),
            )
                .content_hash(),
        )
    }
}

struct SourceView {
    size: Size,
    bin_factor: u32,
    lens: Option<Arc<LensInfo>>,
    shading: Option<Arc<GainMap>>,
    as_shot: Option<crate::color::Cct>,
}

pub(crate) struct Layout {
    key: LayoutKey,
    pub scale: f32,
    pub frames: HashMap<InstanceId, Frame>,
    pub frames_out: HashMap<InstanceId, Frame>,
    pub final_frame: Frame,
    pub warp: Option<Arc<LensWarp>>,
    pub tool_data: ToolData,
    source: SourceView,
}

impl Layout {
    pub(crate) fn key_for(res: &Resolved, src: &SourceImage, scale: f32, tool_data: &ToolData) -> LayoutKey {
        LayoutKey::of(res, src, scale, tool_data)
    }

    pub(crate) fn build(res: &Resolved, src: &SourceImage, scale: f32, tool_data: ToolData) -> Result<Self> {
        let start = source_frame(src.size);
        let mut layout = Layout {
            key: LayoutKey::of(res, src, scale, &tool_data),
            scale,
            frames: HashMap::new(),
            frames_out: HashMap::new(),
            final_frame: start,
            warp: lens_warp_of(res, src),
            tool_data,
            source: SourceView {
                size: src.size,
                bin_factor: src.proxy_bin_factor(),
                lens: src.lens.clone(),
                shading: src.shading.clone(),
                as_shot: src.as_shot,
            },
        };
        if let Some(raw) = &res.record().raw {
            for t in raw.tools.iter().chain([&raw.demosaic]) {
                layout.frames.insert(t.id(), start);
            }
        }
        layout.final_frame = layout.propagate(res, &res.record().stack, start)?;
        Ok(layout)
    }

    fn propagate(&mut self, res: &Resolved, entries: &[StackEntry], mut frame: Frame) -> Result<Frame> {
        for e in entries {
            match e {
                StackEntry::Tool(inst) => {
                    self.frames.insert(inst.id(), frame);
                    if !res.noop(inst) {
                        let def = res.def(inst)?;
                        if let Some(bounds) = def.frame_bounds() {
                            let r = bounds(&inst.params, &self.ctx(def, frame, self.scale), frame.rect());
                            frame = Frame::bounded_by(r);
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
                    self.propagate(res, &ms.entries, frame)?;
                }
            }
        }
        Ok(frame)
    }

    pub(crate) fn frame_of(&self, id: InstanceId) -> Frame {
        *self
            .frames
            .get(&id)
            .expect("a layout places every instance and mask stack of the record it was built for")
    }

    pub(crate) fn ctx(&self, def: &ToolDef, frame: Frame, scale: f32) -> Ctx {
        self.ctx_seeing_lens_warp(!sees_captured_frame(def), frame, scale)
    }

    pub(crate) fn ctx_of(&self, def: &ToolDef, id: InstanceId, scale: f32) -> Ctx {
        self.ctx(def, self.frame_of(id), scale)
    }

    pub(crate) fn mask_stack_ctx(&self, id: InstanceId, scale: f32) -> Ctx {
        self.ctx_seeing_lens_warp(true, self.frame_of(id), scale)
    }

    fn ctx_seeing_lens_warp(&self, sees_lens_warp: bool, frame: Frame, scale: f32) -> Ctx {
        let at_source_frame = frame == source_frame(self.source.size);
        Ctx {
            scale: scale / self.source.bin_factor as f32,
            source_size: self.source.size,
            frame: frame.rect(),
            lens: self.source.lens.clone(),
            shading: self.source.shading.clone(),
            lens_warp: self.warp.clone().filter(|_| sees_lens_warp && at_source_frame),
            as_shot: self.source.as_shot,
            data: self.tool_data.clone(),
        }
    }

    pub(crate) fn bytes(&self) -> u64 {
        const BYTES_PER_PLACED_ID: u64 = 32;
        BYTES_PER_PLACED_ID * (self.frames.len() + self.frames_out.len()) as u64
    }

    pub(crate) fn uniforms_key(&self) -> UniformsKey {
        UniformsKey(self.key)
    }
}

fn lens_warp_of(res: &Resolved, src: &SourceImage) -> Option<Arc<LensWarp>> {
    let w = src.lens_warp.as_ref()?;
    let raw = res.record().raw.as_ref()?;
    let parts = raw.tools.iter().filter(|t| res.runs(t)).find_map(|t| {
        let def = res.def(t).ok()?;
        def.callbacks.lens_warp.as_ref().map(|f| f(&t.params))
    })?;
    crate::warp::select(w, parts)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) struct UniformsKey(LayoutKey);

pub(crate) struct Uniforms {
    by_instance: HashMap<InstanceId, Vec<u8>>,
    pub res: Resources,
}

impl Uniforms {
    pub(crate) fn build(res: &Resolved, layout: &Layout) -> Result<Self> {
        let rec = res.record();
        let lookup = Lookup(rec);
        let mut out = Uniforms {
            by_instance: HashMap::new(),
            res: Resources::default(),
        };
        const RAW_TOOLS_RUN_AT_SOURCE_SCALE: f32 = 1.0;
        if let Some(raw) = &rec.raw {
            for t in raw.tools.iter().chain([&raw.demosaic]) {
                out.add(res, layout, &lookup, t, RAW_TOOLS_RUN_AT_SOURCE_SCALE)?;
            }
        }
        let failed = walk_entries(&rec.stack, |n, _| match n {
            Node::Instance(inst, _) => match out.add(res, layout, &lookup, inst, layout.scale) {
                Ok(()) => ControlFlow::Continue(()),
                Err(e) => ControlFlow::Break(e),
            },
            Node::Mask(_) => ControlFlow::Continue(()),
        });
        failed.map_or(Ok(out), Err)
    }

    fn add(&mut self, res: &Resolved, layout: &Layout, lookup: &Lookup, inst: &Instance, scale: f32) -> Result<()> {
        if res.noop(inst) {
            return Ok(());
        }
        let def = res.def(inst)?;
        let mut cx = SerializeCtx {
            scale: scale / layout.source.bin_factor as f32,
            res: &mut self.res,
            blobs: lookup,
        };
        let bytes = serialize_params(
            &def.params,
            &inst.params,
            inst.opacity,
            inst.blend.code(),
            layout.frame_of(inst.id()).pt,
            &mut cx,
        );
        self.by_instance.insert(inst.id(), bytes);
        Ok(())
    }

    pub(crate) fn of(&self, inst: &Instance) -> &[u8] {
        self.by_instance
            .get(&inst.id())
            .expect("uniforms are serialized for every instance that runs")
    }

    pub(crate) fn bytes(&self) -> u64 {
        let rows = self.res.atlas_rows.iter().map(|r| r.len() * 16).sum::<usize>();
        let luts = self.res.luts.iter().map(|l| l.len() * 12).sum::<usize>();
        let blocks = self.by_instance.values().map(Vec::len).sum::<usize>();
        (rows + luts + blocks + self.res.data.len() * 4) as u64
    }
}

struct Lookup<'a>(&'a EditRecord);

impl BlobLookup for Lookup<'_> {
    fn lut(&self, r: &BlobRef) -> Option<Vec<[f32; 3]>> {
        let b = self.0.blobs().get(r)?;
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
