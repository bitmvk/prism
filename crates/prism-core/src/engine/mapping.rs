use super::*;

impl Engine {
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

    pub fn render_size(
        &self,
        caller: Caller,
        rec: &EditRecord,
        req: RenderRequest,
    ) -> Result<Size> {
        self.render_size_of(caller, rec, req, crate::render::Working)
    }

    pub fn render_size_of<T: crate::render::Target>(
        &self,
        caller: Caller,
        rec: &EditRecord,
        req: RenderRequest,
        into: T,
    ) -> Result<Size> {
        let stop = into.stop().0.map(|s| s.in_record(rec));
        let (src, view) = self.resolve_render_source(rec, req)?;
        self.planned(rec, |res| {
            let layout = RenderCtx::final_render(self).layout(caller, res, &src, view.scale)?;
            let long = src.size.long_edge() as f32;
            Ok(Self::out_region(crate::exec::frame_at(&layout, stop, src.size), long, view).size())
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
        let stack = res.record().stack();
        let top = index_holding(stack, inst).ok_or(EngineError::UnknownInstance(inst))?;
        Self::geometry_steps(res, layout, &stack[top + 1..])
    }

    fn forward(caller: Caller, res: &Resolved, i: &Instance, ctx: &Ctx, p: Pt) -> Result<Pt> {
        res.def(i)?
            .map_to_output(caller, i.params(), ctx, p)
            .map_err(|failure| instance_failed(i, failure))
    }

    pub(super) fn source_layout(&self, caller: Caller, res: &Resolved) -> Result<Arc<Layout>> {
        let src = self.source(res.record())?;
        RenderCtx::final_render(self).layout(caller, res, &src, ReadScale::SOURCE)
    }

    pub fn handles(
        &self,
        caller: Caller,
        rec: &EditRecord,
        inst: InstanceId,
    ) -> Result<Vec<ScreenHandle>> {
        self.planned(rec, |res| self.handles_in(caller, res, inst))
    }

    fn handles_in(
        &self,
        caller: Caller,
        res: &Resolved,
        inst: InstanceId,
    ) -> Result<Vec<ScreenHandle>> {
        let rec = res.record();
        let i = rec.find(inst).ok_or(EngineError::UnknownInstance(inst))?;
        let def = res.def(i)?;
        if !def.callbacks.defines(Hook::Handles) {
            return Ok(vec![]);
        }
        let layout = self.source_layout(caller, res)?;
        let after = Self::geometry_after(res, &layout, inst)?;
        let handles = match def.callbacks.handles(
            caller,
            i.params(),
            &layout.ctx_of(def, inst, ReadScale::SOURCE),
        ) {
            HookOutcome::Value(h) => h,
            HookOutcome::NotDefined => Vec::new(),
            HookOutcome::Failed(failure) => return Err(tool_failed(def, failure)),
        };
        let mut out = Vec::new();
        for h in handles {
            let mut at = h.at;
            for (g, ctx) in &after {
                at = Self::forward(caller, res, g, ctx, at)?;
            }
            out.push(ScreenHandle {
                id: h.id,
                shape: h.shape,
                at,
            });
        }
        Ok(out)
    }

    pub fn screen_to_tool(
        &self,
        caller: Caller,
        rec: &EditRecord,
        inst: InstanceId,
        pos: Pt,
    ) -> Result<Pt> {
        self.planned(rec, |res| {
            let layout = self.source_layout(caller, res)?;
            let after = Self::geometry_after(res, &layout, inst)?;
            let mut p = pos;
            for (g, ctx) in after.iter().rev() {
                p = res
                    .def(g)?
                    .map_to_input(caller, g.params(), ctx, p)
                    .map_err(|failure| instance_failed(g, failure))?;
            }
            Ok(p)
        })
    }

    pub fn output_map(
        &self,
        caller: Caller,
        from: &EditRecord,
        to: &EditRecord,
    ) -> Result<Option<OutputMap>> {
        if from.source() != to.source() {
            return Ok(None);
        }
        let (from, to) = (self.resolve(from), self.resolve(to));
        let (from_layout, to_layout) = (
            self.source_layout(caller, &from)?,
            self.source_layout(caller, &to)?,
        );
        if from_layout.warp != to_layout.warp {
            return Ok(None);
        }
        let from_chain = Self::geometry_steps(&from, &from_layout, from.record().stack())?;
        let to_chain = Self::geometry_steps(&to, &to_layout, to.record().stack())?;
        let shared_prefix_len = from_chain
            .iter()
            .zip(&to_chain)
            .take_while(|((a, ac), (b, bc))| {
                a.id() == b.id() && a.params() == b.params() && ac.frame == bc.frame
            })
            .count();
        let steps_above_shared_prefix = |res: &Resolved, chain: Vec<(&Instance, Ctx)>| {
            chain
                .into_iter()
                .skip(shared_prefix_len)
                .map(|(i, ctx)| {
                    let def = res.def(i)?;
                    if !def.callbacks.defines(Hook::Inverse) {
                        return Ok(None);
                    }
                    Ok(Some(MapStep {
                        def: def.clone(),
                        params: i.params().clone(),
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
}
