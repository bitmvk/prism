use super::*;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Attempt {
    First,
    Retry,
}

pub(crate) struct PlannedProbe {
    pub value: Arc<ProbeValue>,
    pub hash: u64,
    tex: OnceLock<Img>,
}

impl PlannedProbe {
    pub fn new(value: Arc<ProbeValue>) -> Self {
        let hash = value
            .stat
            .iter()
            .chain(&value.data)
            .fold(value.data.len() as u64, |h, v| mix(h, v.to_bits() as u64));
        Self {
            value,
            hash,
            tex: OnceLock::new(),
        }
    }

    pub(super) fn texture(&self, gpu: &GpuContext) -> Option<&Img> {
        let data = &self.value.data;
        if data.is_empty() {
            return None;
        }
        Some(self.tex.get_or_init(|| {
            let w = data.len().min(crate::wgsl::globals::PROBE_DATA_WIDTH);
            let h = data.len().div_ceil(crate::wgsl::globals::PROBE_DATA_WIDTH);
            let size = Size::new(w as u32, h as u32);
            let format = wgpu::TextureFormat::R32Float;
            if data.len() == w * h {
                Img::upload_pod(gpu, size, format, data, "probe data")
            } else {
                let mut padded = data.clone();
                padded.resize(w * h, 0.0);
                Img::upload_pod(gpu, size, format, &padded, "probe data")
            }
        }))
    }
}

pub(super) fn rows_of<T: Copy>(
    pixels: &[T],
    width: usize,
    x: std::ops::Range<usize>,
    y: std::ops::Range<usize>,
) -> std::borrow::Cow<'_, [T]> {
    if x.start == 0 && x.end == width {
        return std::borrow::Cow::Borrowed(&pixels[y.start * width..y.end * width]);
    }
    std::borrow::Cow::Owned(y.flat_map(|r| pixels[r * width + x.start..r * width + x.end].iter().copied()).collect())
}

impl<'a> Exec<'a> {
    pub(crate) fn plan_probes(&mut self) -> Result<()> {
        let pass = &self.pass;
        let layout = pass.plan.layout.clone();
        let src = pass.src.clone();
        for site in probe_sites(self.res, &src, &layout, pass.stop, None)? {
            let id = site.inst.id();
            let at = (self.rec().source.id.clone(), id);
            let failures = &self.eng.caches.tool_failures;
            let cached = self.eng.caches.get(&site.stat_key, &self.ctx.hold);
            let value = match cached.as_deref() {
                Some(ProbeOutcome::Computed(value)) => {
                    failures.forget(&at);
                    Some(value.clone())
                }
                Some(ProbeOutcome::TimedOutOnce { at: when, .. }) if when.elapsed() >= crate::cache::RETRY_A_TIMED_OUT_PROBE_AFTER => {
                    self.compute_probe(site, Attempt::Retry)?
                }
                Some(ProbeOutcome::Failed(failure) | ProbeOutcome::TimedOutOnce { failure, .. }) => {
                    failures.remember(at, site.def.id.clone(), failure.clone());
                    None
                }
                None => self.compute_probe(site, Attempt::First)?,
            };
            let a_failed_probe_renders_as_no_probe = || Arc::new(ProbeValue::default());
            let value = value.unwrap_or_else(a_failed_probe_renders_as_no_probe);
            self.pass.plan.probes.insert(id, Arc::new(PlannedProbe::new(value)));
        }
        Ok(())
    }

    fn compute_probe(&mut self, site: ProbeSite, attempt: Attempt) -> Result<Option<Arc<ProbeValue>>> {
        let input = if site.needed {
            let ctx = self.ctx;
            let render = || self.render_probe_input(site.input);
            (*ctx.eng.caches.get_or_build(site.key.clone(), &ctx.hold, render)?).clone()
        } else {
            CpuImage {
                size: Size::new(0, 0),
                data: Vec::new(),
            }
        };
        let computed = site.probe.compute(
            &site.inst.params,
            &ProbeCtx {
                input,
                working: self.rec().working,
                ctx: site.ctx,
            },
        );
        let checked = computed.map_err(ToolFailure::Hook).and_then(|value| match value.data.len() {
            got if got > ProbeValue::MAX_DATA => Err(ToolFailure::ProbeTooLarge {
                got,
                limit: ProbeValue::MAX_DATA,
            }),
            _ => Ok(value),
        });
        let caches = &self.eng.caches;
        let at = (self.rec().source.id.clone(), site.inst.id());
        match checked {
            Ok(value) => {
                caches.tool_failures.forget(&at);
                let bytes = 64 + 4 * value.data.len() as u64;
                let value = Arc::new(value);
                drop(caches.put(site.stat_key, ProbeOutcome::Computed(value.clone()), bytes, &self.ctx.hold));
                Ok(Some(value))
            }
            Err(failure) => {
                let first_timeout = matches!(&failure, ToolFailure::Hook(h) if h.timed_out()) && attempt == Attempt::First;
                let outcome = match first_timeout {
                    true => ProbeOutcome::TimedOutOnce { failure: failure.clone(), at: std::time::Instant::now() },
                    false => ProbeOutcome::Failed(failure.clone()),
                };
                caches.tool_failures.remember(at, site.def.id.clone(), failure);
                drop(caches.put(site.stat_key, outcome, ProbeOutcome::FAILURE_BYTES, &self.ctx.hold));
                Ok(None)
            }
        }
    }

    fn render_probe_input(&mut self, input: Stop) -> Result<(CpuImage, u64)> {
        self.eng.probe_inputs.fetch_add(1, Ordering::Relaxed);
        let src = self.pass.src.clone();
        let pass = self.sub_pass(src.clone(), probe_scale_for(&src), input, None)?;
        let stopped = self.in_sub_pass(pass, Self::read_whole)?;
        let bytes = stopped.size.w as u64 * stopped.size.h as u64 * std::mem::size_of::<[f32; 4]>() as u64;
        Ok((CpuImage { size: stopped.size, data: stopped.data }, bytes))
    }

    pub(super) fn probe_hash(&self, e: &StackEntry) -> u64 {
        let mut h = 0;
        walk_entries(std::slice::from_ref(e), |n, _| {
            if let Node::Instance(i, Role::Tool) = n
                && let Some(p) = self.pass.plan.probes.get(&i.id)
            {
                h = mix(h, p.hash);
            }
            ControlFlow::<()>::Continue(())
        });
        h
    }
}
