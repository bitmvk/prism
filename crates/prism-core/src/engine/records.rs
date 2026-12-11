use super::*;
use crate::render::IdentityTools;

fn stack_tool_issues(res: &Resolved, inst: &Instance, d: &ToolDef, slot: &Slot) -> Vec<Issue> {
    let err = |problem| Issue::Error {
        at: Some(inst.id),
        problem,
    };
    let mut issues = Vec::new();
    if d.input == InputKind::Mosaic {
        issues.push(err(Problem::NeedsMosaic(d.id.clone())));
    }
    if d.input == InputKind::Mask {
        issues.push(err(Problem::MaskModifierInStack(d.id.clone())));
    }
    if d.output == ToolOutput::Mask {
        issues.push(err(Problem::MaskToolInStack(d.id.clone())));
    }
    if slot.group().is_some() && d.changes_frame() {
        issues.push(err(Problem::ChangesFrameInMask(d.id.clone())));
    }
    if !res.runs(inst) {
        return issues;
    }
    let position_of = |tool: &ToolId| {
        slot.entries()
            .iter()
            .position(|e| matches!(e, StackEntry::Tool(i) if res.runs(i) && &i.tool == tool))
    };
    for a in &d.advisories {
        let (tool, other) = (d.id.clone(), a.other().clone());
        let advice = match (a, position_of(&other)) {
            (Advisory::Before(_), Some(p)) if p < slot.index() => Advice::UsuallyBefore { tool, other },
            (Advisory::After(_), Some(p)) if p > slot.index() => Advice::UsuallyAfter { tool, other },
            _ => continue,
        };
        issues.push(Issue::Advisory { at: inst.id, advice });
    }
    issues
}

impl Engine {
    pub(crate) fn resolve<'r>(&self, rec: &'r EditRecord) -> Resolved<'r> {
        self.resolve_skipping(rec, &HashSet::new(), IdentityTools::Skipped)
    }

    fn resolve_skipping<'r>(
        &self,
        rec: &'r EditRecord,
        hook_failed_this_render: &HashSet<InstanceId>,
        identity_tools: IdentityTools,
    ) -> Resolved<'r> {
        let gpu_lost = self.gpu_skips_of(&rec.source.id);
        let rule = SkipRule { identity_tools, ..self.skip_rule(&gpu_lost, hook_failed_this_render) };
        Resolved::new(rec, &rule)
    }

    fn skip_rule<'e>(&'e self, gpu_lost: &'e HashSet<InstanceId>, hook_failed_this_render: &'e HashSet<InstanceId>) -> SkipRule<'e> {
        SkipRule { registry: &self.registry, gpu_lost, hook_failed_this_render, identity_tools: IdentityTools::Skipped }
    }

    pub(crate) fn without_tools_whose_hooks_fail<T>(
        &self,
        rec: &EditRecord,
        attempt: impl FnMut(&Resolved) -> Result<T>,
    ) -> Result<T> {
        self.without_tools_whose_hooks_fail_skipping(rec, IdentityTools::Skipped, attempt)
    }

    pub(crate) fn without_tools_whose_hooks_fail_skipping<T>(
        &self,
        rec: &EditRecord,
        identity_tools: IdentityTools,
        mut attempt: impl FnMut(&Resolved) -> Result<T>,
    ) -> Result<T> {
        let mut failed = HashSet::new();
        loop {
            let res = self.resolve_skipping(rec, &failed, identity_tools);
            match attempt(&res) {
                Err(EngineError::InstanceFailed { at, tool, failure }) if !failed.contains(&at) => {
                    self.caches.tool_failures.remember((rec.source.id.clone(), at), tool, failure);
                    failed.insert(at);
                }
                done => {
                    if done.is_ok() {
                        self.forget_failures_of_tools_that_ran(&res);
                    }
                    return done;
                }
            }
        }
    }

    fn forget_failures_of_tools_that_ran(&self, res: &Resolved) {
        let rec = res.record();
        rec.walk(|n, _| {
            if let Node::Instance(inst, _) = n
                && res.runs(inst)
            {
                self.caches.tool_failures.forget(&(rec.source.id.clone(), inst.id()));
            }
            ControlFlow::<()>::Continue(())
        });
    }

    fn gpu_skips_of(&self, source: &SourceId) -> Arc<HashSet<InstanceId>> {
        self.gpu_skips.lock().get(source).cloned().unwrap_or_default()
    }

    pub fn skip_of(&self, rec: &EditRecord, inst: &Instance) -> Option<Skip> {
        let role = rec.role_of(inst.id()).unwrap_or(Role::Tool);
        let gpu_lost = self.gpu_skips_of(&rec.source.id);
        self.skip_rule(&gpu_lost, &HashSet::new()).skip_of(inst, role)
    }

    pub fn skipped(&self, rec: &EditRecord) -> Vec<Skipped> {
        let gpu_lost = self.gpu_skips_of(&rec.source.id);
        self.skip_rule(&gpu_lost, &HashSet::new()).skipped(rec)
    }

    pub fn admit(&self, saved: crate::edit::SavedRecord) -> Result<EditRecord> {
        let mut rec = saved.into_current(&self.registry)?;
        self.registry.upgrade(&mut rec);
        Ok(rec)
    }

    pub fn insert_index(&self, rec: &EditRecord, tool: &crate::tool::ToolId) -> usize {
        let Some(def) = self.registry.tool(tool) else {
            return rec.stack.len();
        };
        let rank = |e: &StackEntry| match e {
            StackEntry::Tool(i) => self.registry.tool(&i.tool).map(|d| d.placement),
            StackEntry::Masked(_) => Some(crate::tool::Placement::Middle),
        };
        let idx = rec
            .stack
            .iter()
            .rposition(|e| rank(e).is_some_and(|p| p <= def.placement))
            .map(|i| i + 1)
            .unwrap_or(0);
        let (mut lo, mut hi) = (0usize, rec.stack.len());
        for (i, e) in rec.stack.iter().enumerate() {
            let StackEntry::Tool(inst) = e else {
                continue;
            };
            let must_before = def
                .advisories
                .contains(&Advisory::Before(inst.tool.clone()))
                || self
                    .registry
                    .tool(&inst.tool)
                    .is_some_and(|d| d.advisories.contains(&Advisory::After(def.id.clone())));
            let must_after = def.advisories.contains(&Advisory::After(inst.tool.clone()))
                || self
                    .registry
                    .tool(&inst.tool)
                    .is_some_and(|d| d.advisories.contains(&Advisory::Before(def.id.clone())));
            if must_before {
                hi = hi.min(i);
            }
            if must_after {
                lo = lo.max(i + 1);
            }
        }
        if lo <= hi { idx.clamp(lo, hi) } else { idx }
    }

    pub fn validate(&self, rec: &EditRecord) -> Vec<Issue> {
        let src = self.source(rec).ok();
        let mut issues = self.validate_with(&self.resolve(rec), src.as_deref());
        issues.extend(self.caches.tool_failures.of(&rec.source.id, |at| rec.find(at).is_some()));
        issues
    }

    pub fn remembered_failure(&self, rec: &EditRecord, inst: InstanceId) -> Option<ToolFailure> {
        self.caches.tool_failures.at(&(rec.source.id.clone(), inst))
    }

    pub(super) fn validate_with(&self, res: &Resolved, src: Option<&SourceImage>) -> Vec<Issue> {
        let rec = res.record();
        let mut issues = Vec::new();
        let err = |at: Option<InstanceId>, problem: Problem| Issue::Error { at, problem };
        let cfa = src.and_then(|s| match &s.pixels {
            SourcePixels::Mosaic(m) => Some(m.cfa.clone()),
            _ => None,
        });
        rec.walk(|node, slot| {
            let Node::Instance(inst, role) = node else {
                return ControlFlow::<()>::Continue(());
            };
            if role == Role::Demosaic
                && let Some(why) = res.cannot_run(inst)
            {
                let tool = inst.tool.clone();
                let problem = match why {
                    Skip::Missing => Problem::UnknownTool(tool),
                    Skip::Newer { saved, .. } => Problem::SavedByNewerTool { tool, saved },
                    Skip::Unmigrated { .. } => Problem::Unmigrated(tool),
                    Skip::GpuLost => unreachable!("a demosaic reruns after a GPU loss"),
                };
                issues.push(err(Some(inst.id()), problem));
            }
            if res.cannot_run(inst).is_some() {
                return ControlFlow::Continue(());
            }
            if let Some(failure) = res.identity_failed(inst) {
                let advice = Advice::Failed { tool: inst.tool.clone(), failure: ToolFailure::Hook(failure.clone()) };
                issues.push(Issue::Advisory { at: inst.id(), advice });
            }
            let d = res.def(inst).expect("an instance that can run has a definition");
            for (k, v) in inst.params.iter() {
                match d.params.iter().find(|p| p.key == k) {
                    None => issues.push(err(Some(inst.id), Problem::UnknownParam(k.to_string()))),
                    Some(p) if !p.kind.accepts(v) => {
                        issues.push(err(Some(inst.id), Problem::WrongParamType(k.to_string())))
                    }
                    _ => {}
                }
            }
            let tool = || d.id.clone();
            match role {
                Role::Demosaic => match (&d.kind, &cfa) {
                    (ToolKind::Demosaic(dm), Some(cfa)) if !dm.supports(cfa) => {
                        let cfa = CfaSize::of(cfa);
                        issues.push(err(Some(inst.id), Problem::CfaUnsupported { tool: tool(), cfa }))
                    }
                    (ToolKind::Demosaic(_), _) => {}
                    _ => issues.push(err(Some(inst.id), Problem::NotDemosaic(tool()))),
                },
                Role::RawTool
                    if d.input != InputKind::Mosaic || matches!(d.kind, ToolKind::Demosaic(_)) =>
                {
                    issues.push(err(Some(inst.id), Problem::NotRawTool(tool())))
                }
                Role::RawTool => {}
                Role::MaskSource if d.output != ToolOutput::Mask || d.input == InputKind::Mask => {
                    issues.push(err(Some(inst.id), Problem::NotMaskSource(tool())));
                }
                Role::MaskModifier if d.input != InputKind::Mask => {
                    issues.push(err(Some(inst.id), Problem::NotMaskModifier(tool())));
                }
                Role::MaskSource | Role::MaskModifier => {}
                Role::Tool => {
                    let slot = slot.expect("a stack tool lies in a stack slot");
                    issues.extend(stack_tool_issues(res, inst, d, slot));
                }
            }
            ControlFlow::Continue(())
        });
        let max = self.gpu.device.limits().max_texture_dimension_2d;
        for (r, b) in rec.blobs().iter() {
            let len = b.width as u64 * b.height as u64 * b.channels as u64;
            let fits = (1..=max).contains(&b.width) && (1..=max).contains(&b.height);
            if !(1..=4).contains(&b.channels) || !fits || b.data.len() as u64 != len {
                issues.push(err(
                    None,
                    Problem::MalformedBlob {
                        blob: r.0.clone(),
                        width: b.width,
                        height: b.height,
                        channels: b.channels,
                        values: b.data.len(),
                    },
                ));
            }
        }
        let mosaic = src
            .map(|s| matches!(s.pixels, SourcePixels::Mosaic(_)))
            .unwrap_or(false);
        if rec.raw.is_some() != mosaic && src.is_some() {
            issues.push(err(None, Problem::RawBlockMismatch));
        }
        issues
    }
}
