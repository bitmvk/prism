use super::*;
use crate::lock::TurnClass;

const PROBE_LONG_EDGE: f32 = 128.0;

pub(crate) struct ProbeSite<'r> {
    pub(crate) probe: ProbeRunAtExecution<'r>,
    pub(crate) inst: &'r Instance,
    pub(crate) input: Stop,
    pub(crate) key: Key<ProbeInputKey>,
    pub(crate) site_key: Key<ProbeSiteKey>,
    pub(crate) needed: bool,
    pub(crate) ctx: Ctx,
}

struct ProbeWalk<'w, 'r> {
    res: &'r Resolved<'r>,
    src: &'w SourceImage,
    layout: &'w Layout,
    only: Option<InstanceId>,
    analysis_develop: AnalysisDevelop,
    shared_content_tools_may_read: Option<u64>,
    probe_scale: ReadScale,
    found: Vec<ProbeSite<'r>>,
}

impl<'r> ProbeWalk<'_, 'r> {
    fn collect_raw(&mut self) -> Result<()> {
        let res = self.res;
        let Some(raw) = &res.record().raw() else {
            return Ok(());
        };
        for (i, inst) in raw.tools.iter().enumerate() {
            if res.noop(inst) {
                continue;
            }
            let def = res.def(inst)?;
            let Some(probe) = def.callbacks.frame_probe() else {
                continue;
            };
            let input = Stop::BeforeStack { raw_tools: i };
            self.visit(
                probe,
                inst,
                def,
                input,
                res.raw_key_of_first(i),
                NOTHING_RENDERED,
            )?;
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
                            && let Some(probe) = def.callbacks.frame_probe()
                        {
                            let before = res.key_rendered_before(inst.id());
                            self.visit(
                                probe,
                                inst,
                                def,
                                Stop::Before(inst.id()),
                                res.raw_key(),
                                before,
                            )?;
                        }
                    }
                }
                StackEntry::Masked(ms) => {
                    if (ms.enabled || reaches_into(stop, e)) && self.collect(ms.entries(), stop)? {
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

    fn visit(
        &mut self,
        probe: &'r FrameProbe,
        inst: &'r Instance,
        def: &'r ToolDef,
        input: Stop,
        raw_key: u64,
        entries_key: u64,
    ) -> Result<()> {
        if self.only.is_some_and(|id| id != inst.id()) {
            return Ok(());
        }
        let analysis_develop = match input {
            Stop::BeforeStack { .. } => AnalysisDevelop::AlwaysDirect,
            _ => self.analysis_develop,
        };
        let ctx = self.layout.ctx_of(def, inst.id(), self.probe_scale);
        let key = Engine::probe_input_key_for_entries(
            self.src,
            self.res.run_view(),
            raw_key,
            entries_key,
            analysis_develop,
            self.layout.host_data.generation(),
            self.shared_content_tools_may_read,
        );
        let needed = match probe.needed(inst.params(), &ctx) {
            HookOutcome::Value(needed) => needed,
            HookOutcome::NotDefined => true,
            HookOutcome::Failed(failure) => {
                self.res.fail_in_plan(inst, failure);
                return Ok(());
            }
        };
        let site_key = key.derive((inst.id(), &def.id, def.content_key(), needed));
        self.found.push(ProbeSite {
            probe: ProbeRunAtExecution::of(probe),
            inst,
            input,
            key,
            site_key,
            needed,
            ctx,
        });
        Ok(())
    }
}

pub(crate) fn probe_sites<'r>(
    res: &'r Resolved<'r>,
    src: &SourceImage,
    layout: &Layout,
    stop: Option<Stop>,
    only: Option<InstanceId>,
    analysis_develop: AnalysisDevelop,
    shared_content_tools_may_read: Option<u64>,
) -> Result<Vec<ProbeSite<'r>>> {
    let mut walk = ProbeWalk {
        res,
        src,
        layout,
        only,
        analysis_develop,
        shared_content_tools_may_read,
        probe_scale: probe_scale_for(src),
        found: Vec::new(),
    };
    walk.collect_raw()?;
    if !matches!(stop, Some(Stop::BeforeStack { .. })) {
        walk.collect(res.record().stack(), stop)?;
    }
    if let Some(Stop::BeforeStack { raw_tools }) = stop {
        walk.found.retain(|site| matches!(site.input, Stop::BeforeStack { raw_tools: before } if before < raw_tools));
    }
    Ok(walk.found)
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

pub(crate) fn probe_scale_for(src: &SourceImage) -> ReadScale {
    ReadScale::fitting(PROBE_LONG_EDGE, src.size)
}

impl Engine {
    pub(crate) fn probe_input_key_for_entries(
        src: &SourceImage,
        res: RunView,
        raw_key: u64,
        entries_key: u64,
        analysis_develop: AnalysisDevelop,
        data_gen: u64,
        shared_content_tools_may_read: Option<u64>,
    ) -> Key<ProbeInputKey> {
        DevelopInputs::with_raw_key(src, res, raw_key, data_gen).key((
            entries_key,
            analysis_develop,
            shared_content_tools_may_read,
        ))
    }

    pub(crate) fn any_may_read_what_other_tools_share<'i>(
        &self,
        tools: impl IntoIterator<Item = &'i Instance>,
    ) -> bool {
        (tools.into_iter())
            .any(|inst| (self.registry()).may_read_what_other_tools_share(inst.tool()))
    }

    pub fn frame_probe_value(
        &self,
        rec: &EditRecord,
        inst: InstanceId,
    ) -> Result<Option<Arc<ProbeValue>>> {
        let res = self.resolve(rec);
        let opened = self.opened(rec)?;
        let full = opened.image().clone();
        let binned = opened.binned_if_built();
        let ctx = RenderCtx::final_render(self);
        for src in [Some(full), binned].into_iter().flatten() {
            let layout = ctx.layout(Caller::Plan, &res, &src, ReadScale::SOURCE)?;
            let shared_content = match self.any_may_read_what_other_tools_share(rec.instances()) {
                true => Some(ctx.uniforms(&res, &layout)?.res.content()),
                false => None,
            };
            let computed = |site: &ProbeSite| match self.caches.probe_outcome(
                &site.site_key,
                site.inst.params(),
                &ctx.hold,
            ) {
                Some(ProbeOutcome::Computed(value)) => Some(value),
                _ => None,
            };
            for develop in AnalysisDevelop::ALL {
                let stop = Some(Stop::After(inst));
                let sites = probe_sites(
                    &res,
                    &src,
                    &layout,
                    stop,
                    Some(inst),
                    develop,
                    shared_content,
                )?;
                if let Some(v) = sites.iter().find_map(computed) {
                    return Ok(Some(v));
                }
            }
        }
        Ok(None)
    }
}
