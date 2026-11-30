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

use crate::color::{Chromaticity, bradford, rgb_matrix};
use crate::edit::{Combine, EditRecord, Instance, InstanceId, Mask, MaskStack, StackEntry};
use crate::engine::{Engine, RenderStats, Result};
use crate::geom::{Pt, PxRect, Rect, Size};
use crate::gpu::{GpuContext, Img, Res, bind_group, storage, uniform};
use crate::io::{SourceImage, SourcePixels};
use crate::params::BlobRef;
use crate::tool::{Ctx, GeometryMap, TexFormat, TexRef, ToolDef, ToolKind};
use crate::util::{hash_of, mix};
use crate::wgsl::Resources;
use crate::wgsl::assemble::{Unit, geometry_unit, pass_unit, pixel_unit};
use std::collections::HashMap;
use std::sync::Arc;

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
    pub final_frame: Frame,
    pub res: Resources,
}

pub(crate) struct CoreRes {
    pub atlas: Img,
    pub lut: wgpu::TextureView,
    pub data: wgpu::Buffer,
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

pub(crate) enum Flow {
    Done(Frm),
    Stopped(Frm),
}

/// Where a dispatch runs: frame, scale and the full-scale tile it belongs to.
#[derive(Clone, Copy)]
struct Site {
    frame: Frame,
    scale: f32,
    region: Region,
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

pub(crate) struct Exec<'a> {
    pub eng: &'a Engine,
    pub rec: &'a EditRecord,
    pub src: Arc<SourceImage>,
    pub scale: f32,
    pub plan: Plan,
    pub core: CoreRes,
    pub stop: Option<Stop>,
    pub stats: RenderStats,
    pub long_edge: f32,
    /// Off for one-off renders (exports) so they don't evict the interactive cache.
    pub caching: bool,
    reqs: Option<Reqs>,
}

fn unit_key(prefix: &str, defs: &[(Arc<ToolDef>, &Instance)]) -> String {
    let ids: Vec<String> = defs
        .iter()
        .map(|(d, _)| format!("{}@{}", d.id, d.version))
        .collect();
    format!("{prefix}:{}", ids.join(","))
}

impl<'a> Exec<'a> {
    pub fn new(
        eng: &'a Engine,
        rec: &'a EditRecord,
        src: Arc<SourceImage>,
        scale: f32,
        plan: Plan,
        core: CoreRes,
        stop: Option<Stop>,
    ) -> Self {
        let long_edge = src.size.long_edge() as f32;
        Self {
            eng,
            rec,
            src,
            scale,
            plan,
            core,
            stop,
            stats: RenderStats::default(),
            long_edge,
            caching: true,
            reqs: None,
        }
    }

    fn gpu(&self) -> &GpuContext {
        self.eng.gpu()
    }

    fn padded_px(&self, f: Frame, scale: f32) -> Region {
        padded(f.px(self.long_edge, scale))
    }

    fn ctx(&self, frame: Frame, scale: f32) -> Ctx {
        Ctx {
            scale,
            source_size: self.src.size,
            frame: frame.rect(),
        }
    }

    // ── backward pass ───────────────────────────────────────────────

    fn halo(&self, inst: &Instance, frame: Frame, scale: f32, r: Region) -> Result<Region> {
        let def = self.eng.def(inst)?;
        let ctx = self.ctx(frame, scale);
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
                let q = inv(&inst.params, &ctx, pos);
                x0 = x0.min(q.x * k);
                y0 = y0.min(q.y * k);
                x1 = x1.max(q.x * k);
                y1 = y1.max(q.y * k);
            }
        }
        Ok(Region::from_bounds(
            x0.floor() as i32,
            y0.floor() as i32,
            x1.ceil() as i32,
            y1.ceil() as i32,
        )
        .expand(GEOMETRY_MARGIN))
    }

    fn mask_back(&self, mask: &Mask, frame: Frame, r: Region) -> Result<Region> {
        let mut need = r;
        for l in mask.layers.iter().filter(|l| l.source.enabled) {
            need = need.union(self.halo(&l.source, frame, self.scale, r)?);
        }
        let mut m = need;
        for md in mask.modifiers.iter().filter(|m| m.enabled) {
            m = self.halo(md, frame, self.scale, m)?;
        }
        Ok(need.union(m))
    }

    /// Input region of one entry for output region `r` (`full`: whole frames).
    fn back_entry(&self, e: &StackEntry, r: Region, full: bool, max: &mut i32) -> Result<Region> {
        let (id, enabled) = match e {
            StackEntry::Tool(i) => (i.id, i.enabled),
            StackEntry::Masked(m) => (m.id, m.enabled),
        };
        let frame = self.plan.frames[&id];
        let bound = self.padded_px(frame, self.scale);
        let need = if full || !enabled {
            if full { bound } else { r }
        } else {
            match e {
                StackEntry::Tool(inst) => match &self.eng.def(inst)?.kind {
                    ToolKind::Geometry(_) => self.geometry_back(inst, r)?,
                    ToolKind::Filter(_) => self.halo(inst, frame, self.scale, r)?,
                    _ => r,
                },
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
            r = self.back_entry(e, r, full, max)?;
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
        let mut max = r.w.max(r.h);
        let entries = &self.rec.stack;
        let mut need_out = vec![r; entries.len()];
        for i in (0..entries.len()).rev() {
            need_out[i] = r;
            r = self.back_entry(&entries[i], r, full, &mut max)?;
        }
        let base = r;
        // Source pixels (full resolution) behind the base region, plus the raw halo.
        let sf = source_frame(self.src.size);
        let fpx = sf.px(self.long_edge, self.scale);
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
        let source = Region::from_bounds(
            (base.x as f32 * inv[0]).floor() as i32,
            (base.y as f32 * inv[1]).floor() as i32,
            (base.x1() as f32 * inv[0]).ceil() as i32,
            (base.y1() as f32 * inv[1]).ceil() as i32,
        )
        .expand(halo)
        .intersect(Region::new(
            0,
            0,
            self.src.size.w as i32,
            self.src.size.h as i32,
        ));
        max = max.max(source.w).max(source.h);
        Ok(Reqs {
            need_out,
            base,
            source,
            max_dim: max,
        })
    }

    // ── dispatch ────────────────────────────────────────────────────

    fn globals(&self, site: Site, input_origin: [i32; 2], grid: Size) -> wgpu::Buffer {
        let to = self.rec.working.to_xyz();
        let from = to.inverse().unwrap();
        let mut b = vec![0u8; 416];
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
        if let SourcePixels::Mosaic(m) = &self.src.pixels {
            b[144..152].copy_from_slice(bytemuck::cast_slice(&[m.cfa.width, m.cfa.height]));
            let colors: Vec<u32> = m.cfa.colors.iter().map(|&c| c as u32).collect();
            b[160..160 + 4 * colors.len()].copy_from_slice(bytemuck::cast_slice(&colors));
        }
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
        let g0 = bind_group(
            self.gpu(),
            &c.layouts[0],
            &[
                Res::Buffer(&globals),
                Res::Tex(&input.view),
                Res::Tex(&self.core.atlas.view),
                Res::Tex(&self.core.lut),
                Res::Buffer(&self.core.data),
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
        }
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
        let site = self.site_of(input, scale);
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
        enum Inter {
            Tex(Img),
            Buf(wgpu::Buffer),
        }
        let mut inter: HashMap<String, Inter> = HashMap::new();
        let site = self.site_of(input, scale);
        for pass in &graph.passes {
            let key = format!("pass:{}@{}:{}", def.id, def.version, pass.name);
            let unit = self.eng.unit(key, || pass_unit(&def, graph, pass))?;
            let size = {
                let s = input.img.size;
                let f = |v: u32| ((v as f32 * pass.writes.scale).ceil() as u32).max(1);
                Size::new(f(s.w), f(s.h))
            };
            let out = match pass.writes.format {
                TexFormat::Reduction { len } => Inter::Buf(storage(
                    self.gpu(),
                    &vec![0u8; len.max(1) as usize * 4],
                    true,
                )),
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
                        TexRef::Intermediate(n) => match &inter[n] {
                            Inter::Tex(t) => g2.push(Res::Tex(&t.view)),
                            Inter::Buf(b) => g2.push(Res::Buffer(b)),
                        },
                    }
                }
                match &out {
                    Inter::Tex(t) => g2.push(Res::Tex(&t.view)),
                    Inter::Buf(b) => g2.push(Res::Buffer(b)),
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

    fn eval_mask(&mut self, mask: &Mask, input: &Frm) -> Result<Img> {
        let mut acc: Option<Img> = None;
        let site = self.site_of(input, self.scale);
        for layer in mask.layers.iter().filter(|l| l.source.enabled) {
            let def = self.eng.def(&layer.source)?;
            let m = match def.kind {
                ToolKind::Pixel { .. } => {
                    self.run_pixel(&[&layer.source], input, false, true, self.scale)?
                }
                _ => self.run_graph(&layer.source, input, None, self.scale)?,
            };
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
            acc = self.run_graph(m, input, Some(&acc), self.scale)?;
        }
        Ok(acc)
    }

    fn run_mask_stack(&mut self, ms: &MaskStack, input: &Frm) -> Result<Flow> {
        if self.stop == Some(Stop::Before(ms.id)) {
            return Ok(Flow::Stopped(input.clone()));
        }
        let mask = self.eval_mask(&ms.mask, input)?;
        if self.stop == Some(Stop::MaskOf(ms.id)) {
            return Ok(Flow::Stopped(Frm {
                img: mask,
                ..input.clone()
            }));
        }
        let inner = match self.stack(&ms.entries, input.clone(), None, false)? {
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
        let key = (src.id.0.clone(), mix(src.content_hash, hash_of(&region)));
        if let Some(i) = self.eng.uploads.lock().unwrap().get(&key) {
            return i;
        }
        let (w, sw) = (region.w as usize, src.size.w as usize);
        let rows = (region.y as usize..region.y1() as usize).map(|y| y * sw + region.x as usize);
        let img = match &src.pixels {
            SourcePixels::Rgb(d) => {
                let data: Vec<[f32; 4]> = rows.flat_map(|i| d[i..i + w].iter().copied()).collect();
                Img::upload(
                    self.gpu(),
                    region.size(),
                    wgpu::TextureFormat::Rgba32Float,
                    &data,
                    "source",
                )
            }
            SourcePixels::Mosaic(m) => {
                let data: Vec<[f32; 4]> = rows
                    .flat_map(|i| m.data[i..i + w].iter().map(|&v| [v, 0.0, 0.0, 1.0]))
                    .collect();
                Img::upload(
                    self.gpu(),
                    region.size(),
                    wgpu::TextureFormat::R32Float,
                    &data,
                    "mosaic",
                )
            }
        };
        let bytes = img_bytes(&img);
        self.eng
            .uploads
            .lock()
            .unwrap()
            .put(key, img.clone(), bytes);
        img
    }

    /// Source → working space at render scale over the base region
    /// (raw: mosaic tools, white balance, demosaic tool first, at full resolution).
    fn base(&mut self, reqs_base: Region, sreg: Region) -> Result<Frm> {
        let src = self.src.clone();
        let frame = source_frame(src.size);
        let full = self.upload_source(sreg);
        let src_site = Site {
            frame,
            scale: 1.0,
            region: sreg,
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
        let fpx = frame.px(self.long_edge, self.scale);
        let out = Img::new(self.gpu(), reqs_base.size(), crate::wgsl::WORKING, "base");
        let inv = [
            src.size.w as f32 / fpx.w as f32,
            src.size.h as f32 / fpx.h as f32,
        ];
        let mut u = vec![0u8; 64];
        u[0..48].copy_from_slice(bytemuck::cast_slice(&matrix.to_wgsl()));
        u[48..56].copy_from_slice(bytemuck::cast_slice(&inv));
        u[56..64].copy_from_slice(bytemuck::cast_slice(&[
            src.size.w as f32,
            src.size.h as f32,
        ]));
        let site = Site {
            frame,
            scale: self.scale,
            region: reqs_base,
        };
        self.internal(
            "resample",
            crate::internal::resample,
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

    fn base_key(&self, reqs: &Reqs) -> u64 {
        let raw = self.rec.raw.as_ref().map(hash_of).unwrap_or(0);
        let a = mix(self.src.content_hash, self.scale.to_bits() as u64);
        let b = mix(hash_of(&self.rec.working), raw);
        mix(mix(a, b), mix(hash_of(&reqs.base), hash_of(&reqs.source)))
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
                && self.eng.def(t)?.is_geometry()
            {
                produced = reqs.need_out[i];
            }
            k = mix(mix(k, hash_of(e)), hash_of(&produced));
            keys.push(k);
        }
        let caching = self.stop.is_none() && self.caching;
        let mut start = 0;
        let mut img = None;
        if caching {
            let mut cache = self.eng.cache.lock().unwrap();
            let hit = (0..entries.len()).rev().find_map(|i| {
                cache.get(&keys[i]).map(|(t, pt, o)| {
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
        let (base_region, source_region) = (reqs.base, reqs.source);
        self.reqs = Some(reqs);
        let img = match img {
            Some(i) => i,
            None => {
                let b = self.base(base_region, source_region)?;
                if caching {
                    self.cache_put(base_key, &b);
                }
                b
            }
        };
        let keys = caching.then_some(keys);
        let flow = self.stack_from(start, img, keys.as_deref())?;
        Ok(flow)
    }

    fn stack_from(&mut self, start: usize, img: Frm, keys: Option<&[u64]>) -> Result<Flow> {
        let entries = &self.rec.stack;
        self.stack_indexed(entries, start, img, keys, true)
    }

    fn cache_put(&self, key: u64, f: &Frm) {
        let bytes = img_bytes(&f.img);
        self.eng
            .cache
            .lock()
            .unwrap()
            .put(key, (f.img.clone(), f.frame.pt, f.origin), bytes);
    }

    fn stack(
        &mut self,
        entries: &[StackEntry],
        img: Frm,
        keys: Option<&[u64]>,
        top: bool,
    ) -> Result<Flow> {
        self.stack_indexed(entries, 0, img, keys, top)
    }

    /// Runs `entries[start..]` on `img`. At the top level, geometry produces the region
    /// the backward pass asked for and `keys[i]` caches the result after entry i.
    fn stack_indexed(
        &mut self,
        entries: &[StackEntry],
        start: usize,
        mut img: Frm,
        keys: Option<&[u64]>,
        top: bool,
    ) -> Result<Flow> {
        let n = entries.len();
        let mut i = start;
        let fuse = self.stop.is_none();
        while i < n {
            let first = i;
            match &entries[i] {
                StackEntry::Tool(inst) if !inst.enabled => i += 1,
                StackEntry::Tool(inst) => {
                    if self.stop == Some(Stop::Before(inst.id)) {
                        return Ok(Flow::Stopped(img));
                    }
                    let def = self.eng.def(inst)?;
                    match &def.kind {
                        ToolKind::Pixel { .. } => {
                            let mut group = vec![inst];
                            i += 1;
                            while fuse && i < n && group.len() < 8 {
                                match &entries[i] {
                                    StackEntry::Tool(t) if !t.enabled => i += 1,
                                    StackEntry::Tool(t) => {
                                        if matches!(self.eng.def(t)?.kind, ToolKind::Pixel { .. }) {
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
                        }
                        ToolKind::Geometry(_) => {
                            let mut group = vec![inst];
                            let mut last_idx = i;
                            i += 1;
                            while fuse && i < n {
                                match &entries[i] {
                                    StackEntry::Tool(t) if !t.enabled => i += 1,
                                    StackEntry::Tool(t) => {
                                        if self.eng.def(t)?.is_geometry() {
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
                        ToolKind::MaskModifier(_) | ToolKind::Demosaic(_) => {
                            return Err(crate::engine::EngineError::Other(format!(
                                "`{}` cannot run in the normal stack",
                                def.id
                            )));
                        }
                    }
                    if self.stop == Some(Stop::After(inst.id)) {
                        return Ok(Flow::Stopped(img));
                    }
                }
                StackEntry::Masked(ms) if !ms.enabled => i += 1,
                StackEntry::Masked(ms) => {
                    match self.run_mask_stack(ms, &img)? {
                        Flow::Done(f) => img = f,
                        stopped => return Ok(stopped),
                    }
                    i += 1;
                }
            }
            if let Some(keys) = keys
                && i > first
            {
                self.cache_put(keys[i - 1], &img);
            }
        }
        Ok(Flow::Done(img))
    }
}
