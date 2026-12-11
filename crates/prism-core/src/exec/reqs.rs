use super::*;

pub(crate) struct Reqs {
    pub(super) need_out: Vec<Region>,
    pub(super) base: Region,
    pub(super) source: Region,
    pub max_dim: i32,
}

pub(super) fn mapped_bounds(
    inverse_each: impl Fn(&[Pt]) -> std::result::Result<Vec<Pt>, HookFailure>,
    r: Region,
    fout: FrameExtent,
    k: f32,
    limit: f32,
) -> std::result::Result<Option<[f32; 4]>, HookFailure> {
    let mapped = inverse_each(&region_edge_samples(r, fout, k))?;
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for q in mapped {
        let (qx, qy) = (q.x * k, q.y * k);
        if !qx.is_finite() || !qy.is_finite() || qx.abs() > limit || qy.abs() > limit {
            return Ok(None);
        }
        x0 = x0.min(qx);
        y0 = y0.min(qy);
        x1 = x1.max(qx);
        y1 = y1.max(qy);
    }
    Ok(Some([x0, y0, x1, y1]))
}

const EDGE_SEGMENTS_PER_REGION_SIDE: i32 = 8;

fn region_edge_samples(r: Region, fout: FrameExtent, k: f32) -> Vec<Pt> {
    let n = EDGE_SEGMENTS_PER_REGION_SIDE;
    let mut samples = Vec::with_capacity(4 * (n as usize + 1));
    for i in 0..=n {
        let t = i as f32 / n as f32;
        let (xs, ys) = (r.x as f32 + t * r.w as f32, r.y as f32 + t * r.h as f32);
        for (px, py) in [(xs, r.y as f32), (xs, r.y1() as f32), (r.x as f32, ys), (r.x1() as f32, ys)] {
            samples.push(Pt::new((px / k).min(fout.pt[0] - 1e-6), (py / k).min(fout.pt[1] - 1e-6)));
        }
    }
    samples
}

pub(crate) fn tool_failed(def: &ToolDef, failure: HookFailure) -> EngineError {
    EngineError::Tool { tool: def.id.clone(), failure: ToolFailure::Hook(failure) }
}

pub(crate) fn instance_failed(inst: &Instance, failure: impl Into<ToolFailure>) -> EngineError {
    EngineError::InstanceFailed { at: inst.id(), tool: inst.tool.clone(), failure: failure.into() }
}

impl<'a> Exec<'a> {
    pub(super) fn padded_px(&self, f: FrameExtent, scale: ReadScale) -> Region {
        padded(f.px(self.pass.long_edge, scale))
    }

    fn reach(&self, inst: &Instance, frame: FrameExtent, scale: ReadScale) -> Result<ReachPx> {
        if self.res.noop(inst) {
            return Ok(ReachPx::NONE);
        }
        let def = self.res.def(inst)?;
        let ctx = self.pass.plan.layout.ctx(def, frame, scale);
        def.reach(&inst.params, &ctx).map_err(|failure| instance_failed(inst, failure))
    }

    fn geometry_back(&self, inst: &Instance, r: Region) -> Result<Region> {
        if self.res.noop(inst) {
            return Ok(r);
        }
        let def = self.res.def(inst)?;
        let fin = self.pass.plan.layout.frame_of(inst.id);
        let fout = self.pass.plan.layout.frames_out[&inst.id];
        let bound = self.padded_px(fin, self.pass.scale);
        if !def.is_geometry() {
            return Ok(bound);
        }
        let ctx = self.pass.plan.layout.ctx(def, fin, self.pass.scale);
        let k = self.pass.scale.render_px_per_pt(self.pass.long_edge);
        let limit = 64.0 * (bound.w.max(bound.h) as f32).max(1.0);
        let inverse_each = |points: &[Pt]| match def.callbacks.inverse_each(&inst.params, &ctx, points) {
            HookOutcome::Value(mapped) => Ok(mapped),
            HookOutcome::Failed(failure) => Err(failure),
            HookOutcome::NotDefined => unreachable!("registration refuses a geometry tool without an inverse hook"),
        };
        let mapped = mapped_bounds(inverse_each, r, fout, k, limit).map_err(|failure| instance_failed(inst, failure))?;
        let Some([x0, y0, x1, y1]) = mapped else {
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

    pub(super) fn canonical(&self) -> Arc<SourceImage> {
        self.canonical
            .get_or_init(|| {
                self.eng
                    .source(self.rec())
                    .unwrap_or_else(|_| self.pass.src.clone())
            })
            .clone()
    }

    pub(super) fn analysis_scale_for(&self, canon: &SourceImage) -> ReadScale {
        ReadScale::fitting(RANGE_ANALYSIS_LONG_EDGE, canon.size)
    }

    pub(super) fn render_per_canonical(&self, canon: &SourceImage) -> ReadScale {
        self.pass.scale.on_other_read(self.pass.src.size, canon.size)
    }

    fn mask_back(&self, mask: &Mask, frame: FrameExtent, r: Region) -> Result<Region> {
        let mut need = r;
        let guided = self.range_guided();
        let radius = self.range_radius(self.range_ratio());
        for l in mask.layers.iter().filter(|l| self.res.runs(&l.source)) {
            let def = self.res.def(&l.source)?;
            if guided && matches!(def.kind, ToolKind::RangeMask { .. }) {
                need = need.union(r.expand(2 * radius));
            } else {
                need = need.union(r.reaching(self.reach(&l.source, frame, self.pass.scale)?));
            }
        }
        let mut m = need;
        for md in mask.modifiers.iter().filter(|m| self.res.runs(m)) {
            m = m.reaching(self.reach(md, frame, self.pass.scale)?);
        }
        Ok(need.union(m))
    }

    fn back_entry(&self, e: &StackEntry, r: Region, whole: bool, max: &mut i32) -> Result<Region> {
        let (id, enabled) = match e {
            StackEntry::Tool(i) => (i.id(), self.res.runs(i)),
            StackEntry::Masked(m) => (m.id, m.enabled),
        };
        let frame = self.pass.plan.layout.frame_of(id);
        let bound = self.padded_px(frame, self.pass.scale);
        let reached = reaches_into(self.pass.stop, e);
        let enabled = enabled || reached;
        let passes_through = enabled
            && match e {
                StackEntry::Tool(i) => self.res.noop(i),
                StackEntry::Masked(m) => !reached && self.res.entries_noop(&m.entries),
            };
        let need = if !enabled || passes_through {
            r
        } else {
            match e {
                StackEntry::Tool(inst) => {
                    let def = self.res.def(inst)?;
                    let whole_fits_one_tile = whole && bound.w.max(bound.h) <= self.eng.max_tile() as i32;
                    match &def.kind {
                        ToolKind::Geometry(_) if whole_fits_one_tile => bound,
                        ToolKind::Geometry(_) => self.geometry_back(inst, r)?,
                        ToolKind::Filter(_) => r.reaching(self.reach(inst, frame, self.pass.scale)?),
                        _ => r,
                    }
                }
                StackEntry::Masked(ms) => {
                    let inner = self.back_entries(&ms.entries, r, max)?;
                    r.union(inner).union(self.mask_back(&ms.mask, frame, r)?)
                }
            }
        };
        let out = need.fit(bound);
        *max = (*max).max(out.w).max(out.h);
        Ok(out)
    }

    fn back_entries(&self, entries: &[StackEntry], mut r: Region, max: &mut i32) -> Result<Region> {
        for e in entries.iter().rev() {
            r = self.back_entry(e, r, false, max)?;
        }
        Ok(r)
    }

    fn back_into(&self, e: &StackEntry, reach: Reach, r: Region, max: &mut i32) -> Result<Region> {
        match reach {
            Reach::Excluded => Ok(r),
            Reach::Through => self.back_entry(e, r, false, max),
            Reach::Inside(ms) => {
                let (at, reach) = self.stop_within(&ms.entries);
                let mut r = self.back_into(&ms.entries[at], reach, r, max)?;
                r = self.back_entries(&ms.entries[..at], r, max)?;
                let bound = self.padded_px(self.pass.plan.layout.frame_of(ms.id), self.pass.scale);
                Ok(r.fit(bound))
            }
        }
    }

    fn stop_within<'e>(&self, entries: &'e [StackEntry]) -> (usize, Reach<'e>) {
        let stop = self.pass.stop.expect("only a stopped render walks back from its stop");
        entries
            .iter()
            .enumerate()
            .find_map(|(i, e)| reach_of(stop, e).map(|reach| (i, reach)))
            .expect("a stopped render's stop is in the entries it walks back through")
    }

    pub fn requirements(&self, out: Region) -> Result<Reqs> {
        let stop = self.pass.stop;
        let final_bound = self.padded_px(self.pass.out_frame(), self.pass.scale);
        let mut r = out.fit(final_bound);
        let whole = self.pass.switches.caching && self.proxy_mode() && r == final_bound;
        let mut max = r.w.max(r.h);
        let entries = &self.rec().stack;
        let mut need_out = vec![r; entries.len()];
        let walked = match stop {
            _ if Stop::renders_final_frame(stop) => entries.len(),
            Some(Stop::BeforeStack { .. }) => 0,
            _ => {
                let (at, reach) = self.stop_within(entries);
                r = self.back_into(&entries[at], reach, r, &mut max)?;
                at
            }
        };
        for i in (0..walked).rev() {
            need_out[i] = r;
            r = self.back_entry(&entries[i], r, whole, &mut max)?;
        }
        let base = r;
        let source = self.source_region_at(base, self.pass.scale)?;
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

    pub(super) fn source_region_at(&self, base: Region, scale: ReadScale) -> Result<Region> {
        let sf = source_frame(self.pass.src.size);
        let fpx = sf.px(self.pass.long_edge, scale);
        let inv = [
            self.pass.src.size.w as f32 / fpx.w as f32,
            self.pass.src.size.h as f32 / fpx.h as f32,
        ];
        const SAMPLING_MARGIN_PX: u32 = 1;
        let mut halo = ReachPx { x: SAMPLING_MARGIN_PX, y: SAMPLING_MARGIN_PX };
        let mut pad = |r: ReachPx| {
            halo.x += r.x;
            halo.y += r.y;
        };
        if let Some(raw) = &self.rec().raw {
            pad(self.reach(&raw.demosaic, sf, ReadScale::SOURCE)?);
            for t in raw.tools.iter().take(self.pass.raw_tools).filter(|t| self.res.runs(t)) {
                pad(self.reach(t, sf, ReadScale::SOURCE)?);
            }
        }
        let mut b = [
            base.x as f32 * inv[0],
            base.y as f32 * inv[1],
            base.x1() as f32 * inv[0],
            base.y1() as f32 * inv[1],
        ];
        if let Some(w) = &self.pass.plan.layout.warp {
            let size = [self.pass.src.size.w as f32, self.pass.src.size.h as f32];
            let q = crate::warp::warped_bounds(w, size, b);
            let clamp = |v: f32, hi: f32| v.clamp(0.0, (hi - 1.0).max(0.0));
            let (x0, y0) = (clamp(q[0], size[0]), clamp(q[1], size[1]));
            b = [
                x0,
                y0,
                q[2].clamp(x0 + 1.0, size[0]),
                q[3].clamp(y0 + 1.0, size[1]),
            ];
            let max_footprint_half_extent = crate::warp::max_footprint_half_extent(w);
            const CATMULL_ROM_REACH_PX: u32 = 2;
            let warp_px = CATMULL_ROM_REACH_PX + (max_footprint_half_extent * inv[0].max(inv[1])).ceil() as u32;
            pad(ReachPx { x: warp_px, y: warp_px });
        }
        Ok(Region::from_bounds(
            b[0].floor() as i32,
            b[1].floor() as i32,
            b[2].ceil() as i32,
            b[3].ceil() as i32,
        )
        .reaching(halo)
        .intersect(Region::new(
            0,
            0,
            self.pass.src.size.w as i32,
            self.pass.src.size.h as i32,
        )))
    }

    pub(super) fn geometry_above(&self, id: InstanceId) -> Result<(bool, Vec<&'a Instance>)> {
        let found = walk_entries(&self.rec().stack, |n, slot| match n {
            Node::Mask(m) if m.id == id => {
                let after = slot.levels().flat_map(|level| level.siblings_after());
                ControlFlow::Break((m.mask.invert, after.collect::<Vec<_>>()))
            }
            _ => ControlFlow::Continue(()),
        });
        let Some((invert, after)) = found else {
            return Ok((false, Vec::new()));
        };
        let mut out = Vec::new();
        for e in after {
            if let StackEntry::Tool(t) = e
                && self.res.changes_geometry(t)?
            {
                out.push(t);
            }
        }
        Ok((invert, out))
    }
}
