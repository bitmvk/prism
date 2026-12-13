use super::*;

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
    std::borrow::Cow::Owned(
        y.flat_map(|r| {
            pixels[r * width + x.start..r * width + x.end]
                .iter()
                .copied()
        })
        .collect(),
    )
}

impl<'a> Exec<'a> {
    pub(crate) fn plan_probes(&mut self) -> Result<()> {
        let pass = &self.pass;
        let layout = pass.plan.layout.clone();
        let src = pass.src.clone();
        for site in self.res.probe_sites(&src, &layout, pass.stop)? {
            let id = site.inst.id();
            let inst = site.inst;
            let outcome =
                match self
                    .eng
                    .caches
                    .probe_outcome(&site.site_key, inst.params(), &self.ctx.hold)
                {
                    Some(outcome) => outcome,
                    None => self.compute_probe(site)?,
                };
            match outcome {
                ProbeOutcome::Computed(value) => {
                    self.pass
                        .plan
                        .probes
                        .insert(id, Arc::new(PlannedProbe::new(value)));
                }
                ProbeOutcome::Failed(failure) => {
                    self.res.fail_in_plan(inst, failure);
                }
            }
        }
        Ok(())
    }

    fn compute_probe(&mut self, site: ProbeSite) -> Result<ProbeOutcome> {
        let input = if site.needed {
            let ctx = self.ctx;
            let render = || self.render_probe_input(site.input);
            (*ctx
                .eng
                .caches
                .get_or_build(site.key.clone(), &ctx.hold, render)?)
            .clone()
        } else {
            CpuImage {
                size: Size::new(0, 0),
                data: Vec::new(),
            }
        };
        let computed = site.probe.compute(
            site.inst.params(),
            &ProbeCtx {
                input,
                working: self.rec().working(),
                ctx: site.ctx,
            },
        );
        let outcome = computed.map(|computed| {
            match computed
                .map_err(ToolFailure::Hook)
                .and_then(|value| match value.data.len() {
                    got if got > ProbeValue::MAX_DATA => Err(ToolFailure::ProbeTooLarge {
                        got,
                        limit: ProbeValue::MAX_DATA,
                    }),
                    _ => Ok(value),
                }) {
                Ok(value) => ProbeOutcome::Computed(Arc::new(value)),
                Err(failure) => ProbeOutcome::Failed(failure),
            }
        });
        let result = outcome.value.clone();
        let explained = match &result {
            ProbeOutcome::Computed(_) => true,
            ProbeOutcome::Failed(failure) => failure.explained_by_its_inputs(),
        };
        if explained {
            self.eng.caches.remember_probe(
                site.site_key,
                site.inst.params(),
                outcome,
                &self.ctx.hold,
            );
        }
        Ok(result)
    }

    fn render_probe_input(&mut self, input: Stop) -> Result<(CpuImage, u64)> {
        self.eng.probe_inputs.fetch_add(1, Ordering::Relaxed);
        let src = self.pass.src.clone();
        let scale = probe_scale_for(&src);
        let developed = match input {
            Stop::BeforeStack { .. } => None,
            _ => Some((
                self.analysis_base(&src, scale, AnalysisReader::Probes)?,
                scale,
            )),
        };
        let pass = self.sub_pass(src.clone(), scale, input, developed)?;
        let stopped = self.in_sub_pass(pass, Self::read_whole)?;
        let bytes =
            stopped.size.w as u64 * stopped.size.h as u64 * std::mem::size_of::<[f32; 4]>() as u64;
        Ok((
            CpuImage {
                size: stopped.size,
                data: stopped.data,
            },
            bytes,
        ))
    }

    pub(super) fn probe_hash(&self, e: &StackEntry) -> u64 {
        let mut h = 0;
        walk_entries(std::slice::from_ref(e), |n, _| {
            if let Node::Instance(i, Role::Tool) = n
                && let Some(p) = self.pass.plan.probes.get(&i.id())
            {
                h = mix(h, p.hash);
            }
            ControlFlow::<()>::Continue(())
        });
        h
    }
}
