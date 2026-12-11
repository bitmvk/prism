use super::*;

const PROBE_LONG_EDGE: f32 = 128.0;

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
            let Some(probe) = def.callbacks.frame_probe() else {
                continue;
            };
            let input = Stop::BeforeStack { raw_tools: i };
            self.visit(probe, inst, def, input, res.raw_key_of_first(i), NOTHING_RENDERED)?;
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
                            self.visit(probe, inst, def, Stop::Before(inst.id()), res.raw_key(), before)?;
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

    fn visit(&mut self, probe: &'r FrameProbe, inst: &'r Instance, def: &'r ToolDef, input: Stop, raw_key: u64, entries_key: u64) -> Result<()> {
        if self.only.is_some_and(|id| id != inst.id()) {
            return Ok(());
        }
        let ctx = self.layout.ctx_of(def, inst.id(), self.probe_scale);
        let key = Engine::probe_input_key_for_entries(self.src, self.res, raw_key, entries_key, self.layout.tool_data.generation());
        let needed = match probe.needed(&inst.params, &ctx) {
            HookOutcome::Value(needed) => needed,
            HookOutcome::NotDefined => true,
            HookOutcome::Failed(failure) => return Err(tool_failed(def, failure)),
        };
        let stat_key = key.derive((def.probe_key(&inst.params), needed));
        self.found.push(ProbeSite { probe, inst, def, input, key, stat_key, needed, ctx });
        Ok(())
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
        self.take_the_render_turn()?;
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

impl Engine {
    pub(crate) fn probe_input_key_for_entries(
        src: &SourceImage,
        res: &Resolved,
        raw_key: u64,
        entries_key: u64,
        data_gen: u64,
    ) -> Key<ProbeInputKey> {
        DevelopInputs::with_raw_key(src, res, raw_key, data_gen).key(entries_key)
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
            let layout = ctx.layout(&res, &src, ReadScale::SOURCE)?;
            let sites = probe_sites(&res, &src, &layout, Some(Stop::After(inst)), Some(inst))?;
            let computed = |site: &ProbeSite| match self.caches.get(&site.stat_key, &ctx.hold).as_deref() {
                Some(ProbeOutcome::Computed(value)) => Some(value.clone()),
                _ => None,
            };
            if let Some(v) = sites.iter().find_map(computed) {
                return Ok(Some(v));
            }
        }
        Ok(None)
    }
}
