use crate::edit::{
    BlobContent, EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, Node, Role,
    StackEntry,
};
use crate::registry::Registry;
use crate::render::IdentityTools;
use crate::tool::{Tool, ToolDef, ToolId};
use crate::util::{ContentHash, mix};
use std::collections::{HashMap, HashSet};
use std::ops::ControlFlow;
use std::sync::Arc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    Missing,
    Newer { saved: u32, loaded: u32 },
    Unmigrated { saved: u32, loaded: u32 },
    GpuLost,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Skipped {
    pub at: InstanceId,
    pub tool: ToolId,
    pub why: Skip,
}

pub(crate) struct SkipRule<'e> {
    pub registry: &'e Registry,
    pub gpu_lost: &'e HashSet<InstanceId>,
    pub identity_tools: IdentityTools,
}

impl SkipRule<'_> {
    pub(crate) fn skip_of(&self, inst: &Instance, role: Role) -> Option<Skip> {
        match role {
            Role::Demosaic => None,
            _ => self.cannot_run(inst, role),
        }
    }

    fn cannot_run(&self, inst: &Instance, role: Role) -> Option<Skip> {
        let Some(def) = self.registry.tool(inst.tool()) else {
            return Some(Skip::Missing);
        };
        let (saved, loaded) = (inst.tool_version(), def.version);
        if saved > loaded {
            return Some(Skip::Newer { saved, loaded });
        }
        if saved < loaded {
            return Some(Skip::Unmigrated { saved, loaded });
        }
        let a_demosaic_reruns_after_a_gpu_loss = role == Role::Demosaic;
        let lost = self.gpu_lost.contains(&inst.id());
        (lost && !a_demosaic_reruns_after_a_gpu_loss).then_some(Skip::GpuLost)
    }

    pub(crate) fn skipped(&self, rec: &EditRecord) -> Vec<Skipped> {
        let mut out = Vec::new();
        rec.walk(|n, _| {
            if let Node::Instance(inst, role) = n
                && let Some(why) = self.skip_of(inst, role)
            {
                out.push(Skipped {
                    at: inst.id(),
                    tool: inst.tool().clone(),
                    why,
                });
            }
            ControlFlow::<()>::Continue(())
        });
        out
    }
}

struct ResolvedTool {
    def: Option<Arc<ToolDef>>,
    cannot_run: Option<Skip>,
    runs: bool,
    noop: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct PlanFailure {
    pub at: InstanceId,
    pub tool: ToolId,
    pub failure: crate::error::ToolFailure,
}

pub(crate) struct Resolved<'r> {
    rec: &'r EditRecord,
    tools: HashMap<InstanceId, ResolvedTool>,
    failed_in_plan: crate::lock::Leaf<HashMap<InstanceId, PlanFailure>>,
    keys: HashMap<InstanceId, u64>,
    rendered_before: HashMap<InstanceId, u64>,
    raw_key: u64,
    stack_key: u64,
    layout_stack_key: u64,
}

impl<'r> Resolved<'r> {
    pub(crate) fn new(rec: &'r EditRecord, rule: &SkipRule) -> Self {
        let mut tools = HashMap::new();
        let mut identity_failures = HashMap::new();
        rec.walk(|n, _| {
            if let Node::Instance(inst, role) = n {
                let def = rule.registry.tool_arc(inst.tool());
                let cannot_run = rule.cannot_run(inst, role);
                let enabled = cannot_run.is_none() && (inst.enabled() || role == Role::Demosaic);
                let identity = match (&def, enabled, rule.identity_tools) {
                    (Some(d), true, IdentityTools::Skipped) => inst.is_identity(d),
                    _ => Ok(false),
                };
                let noop = match identity {
                    Ok(identity) => !enabled || identity,
                    Err(failure) => {
                        let failed = PlanFailure {
                            at: inst.id(),
                            tool: inst.tool().clone(),
                            failure: failure.into(),
                        };
                        identity_failures.insert(inst.id(), failed);
                        true
                    }
                };
                tools.insert(
                    inst.id(),
                    ResolvedTool {
                        def,
                        cannot_run,
                        runs: enabled,
                        noop,
                    },
                );
            }
            ControlFlow::<()>::Continue(())
        });
        let mut resolved = Self {
            rec,
            tools,
            failed_in_plan: crate::lock::Leaf::new(identity_failures),
            keys: HashMap::new(),
            rendered_before: HashMap::new(),
            raw_key: 0,
            stack_key: 0,
            layout_stack_key: 0,
        };
        resolved.raw_key = rec.raw().map_or(0, |raw| {
            let demosaic = resolved.add_instance(&raw.demosaic);
            (raw.tools.iter()).fold(demosaic, |h, t| mix(h, resolved.add_instance(t)))
        });
        resolved.stack_key = resolved.add_entries(rec.stack());
        resolved.layout_stack_key = resolved.layout_key_of(rec.stack());
        resolved.chain_prefixes(rec.stack(), NOTHING_RENDERED);
        resolved
    }

    pub(crate) fn record(&self) -> &'r EditRecord {
        self.rec
    }

    pub(crate) fn run_view(&'r self) -> RunView<'r> {
        RunView(self)
    }

    pub(crate) fn def(&self, inst: &Instance) -> crate::error::Result<&Arc<ToolDef>> {
        self.resolved(inst.id())
            .def
            .as_ref()
            .ok_or_else(|| crate::error::EngineError::UnknownTool(inst.tool().clone()))
    }

    pub(crate) fn runs(&self, inst: &Instance) -> bool {
        self.resolved(inst.id()).runs && !self.failed_in_plan(inst.id())
    }

    fn failed_in_plan(&self, id: InstanceId) -> bool {
        self.failed_in_plan.lock().contains_key(&id)
    }

    pub(crate) fn fail_in_plan(
        &self,
        inst: &Instance,
        failure: impl Into<crate::error::ToolFailure>,
    ) -> PlanFailure {
        let failed = PlanFailure {
            at: inst.id(),
            tool: inst.tool().clone(),
            failure: failure.into(),
        };
        self.failed_in_plan
            .lock()
            .entry(inst.id())
            .or_insert_with(|| failed.clone());
        failed
    }

    pub(crate) fn plan_failures(&self) -> Vec<PlanFailure> {
        let mut failures: Vec<PlanFailure> = self.failed_in_plan.lock().values().cloned().collect();
        failures.sort_by_key(|f| f.at);
        failures
    }

    pub(crate) fn cannot_run(&self, inst: &Instance) -> Option<Skip> {
        self.resolved(inst.id()).cannot_run
    }

    pub(crate) fn noop(&self, inst: &Instance) -> bool {
        self.resolved(inst.id()).noop || self.failed_in_plan(inst.id())
    }

    pub(crate) fn left_out(&self) -> Vec<InstanceId> {
        let failed = self.failed_in_plan.lock();
        let mut left_out: Vec<InstanceId> = (self.tools.iter())
            .filter(|(id, tool)| tool.noop || failed.contains_key(id))
            .map(|(id, _)| *id)
            .collect();
        left_out.sort();
        left_out
    }

    pub(crate) fn entry_noop(&self, e: &StackEntry) -> bool {
        match e {
            StackEntry::Tool(i) => self.noop(i),
            StackEntry::Masked(m) => !m.enabled || self.entries_noop(m.entries()),
        }
    }

    pub(crate) fn entries_noop(&self, entries: &[StackEntry]) -> bool {
        entries.iter().all(|e| self.entry_noop(e))
    }

    pub(crate) fn changes_geometry(&self, inst: &Instance) -> crate::error::Result<bool> {
        Ok(!self.noop(inst) && self.def(inst)?.is_geometry())
    }

    fn resolved(&self, id: InstanceId) -> &ResolvedTool {
        self.tools
            .get(&id)
            .expect("a resolved record knows every instance of the record it resolved")
    }

    pub(crate) fn instance_key(&self, i: &Instance) -> u64 {
        *self
            .keys
            .get(&i.id())
            .expect("a resolved record keys every instance of the record it resolved")
    }

    pub(crate) fn entry_key(&self, e: &StackEntry) -> u64 {
        let own = *self
            .keys
            .get(&e.id())
            .expect("a resolved record keys every entry of the record it resolved");
        entry_kind_key(e, own)
    }

    pub(crate) fn layers_key(&self, mask: &Mask) -> u64 {
        let layers: Vec<_> = (mask.layers.iter())
            .map(|layer| {
                let MaskLayer {
                    source,
                    combine,
                    density,
                    invert,
                } = layer;
                (self.instance_key(source), combine, density, invert)
            })
            .collect();
        ("the combined layers", layers).content_hash()
    }

    pub(crate) fn mask_key(&self, mask: &Mask) -> u64 {
        let Mask {
            layers: _,
            modifiers,
            invert,
        } = mask;
        let modifiers: Vec<u64> = modifiers.iter().map(|m| self.instance_key(m)).collect();
        (
            "the finished mask",
            self.layers_key(mask),
            modifiers,
            invert,
        )
            .content_hash()
    }

    pub(crate) fn raw_key(&self) -> u64 {
        self.raw_key
    }

    pub(crate) fn raw_key_of_first(&self, tools: usize) -> u64 {
        self.rec.raw().map_or(0, |raw| {
            let demosaic = self.instance_key(&raw.demosaic);
            (raw.tools[..tools].iter()).fold(demosaic, |h, t| mix(h, self.instance_key(t)))
        })
    }

    pub(crate) fn stack_key(&self) -> u64 {
        self.stack_key
    }

    pub(crate) fn layout_stack_key(&self) -> u64 {
        self.layout_stack_key
    }

    pub(crate) fn working_key(&self) -> u64 {
        self.rec.working().content_hash()
    }

    pub(crate) fn raw_tool_count(&self) -> usize {
        self.rec.raw().map_or(0, |raw| raw.tools.len())
    }

    pub(crate) fn key_rendered_before(&self, id: InstanceId) -> u64 {
        *self
            .rendered_before
            .get(&id)
            .expect("a resolved record keys what is rendered before every entry it holds")
    }

    fn chain_prefixes(&mut self, entries: &[StackEntry], mut prefix: u64) {
        for e in entries {
            self.rendered_before.insert(e.id(), prefix);
            if let StackEntry::Masked(ms) = e {
                let under_the_mask = (self.key_of_what_entries_see_of_their_mask(ms))
                    .map_or(prefix, |seen| mix(prefix, seen));
                self.chain_prefixes(ms.entries(), under_the_mask);
            }
            prefix = then_rendered(prefix, self.entry_key(e));
        }
    }

    fn key_of_what_entries_see_of_their_mask(&self, ms: &MaskStack) -> Option<u64> {
        match self.entries_read_coverage(ms.entries()) {
            true => Some(self.mask_key(&ms.mask)),
            false => (self.matte_layer(&ms.mask)).map(|_| self.plate_key(&ms.mask)),
        }
    }

    pub(crate) fn matte_layer(&self, mask: &Mask) -> Option<usize> {
        mask.layers.iter().position(|MaskLayer { source, .. }| {
            let def = self.resolved(source.id()).def.as_ref();
            !self.noop(source) && def.is_some_and(|def| def.matte)
        })
    }

    pub(crate) fn plate_key(&self, mask: &Mask) -> u64 {
        ("the plate under", self.layers_key(mask), mask.invert).content_hash()
    }

    pub(crate) fn entries_read_coverage(&self, entries: &[StackEntry]) -> bool {
        entries.iter().any(|e| match e {
            StackEntry::Tool(t) => {
                let def = self.resolved(t.id()).def.as_ref();
                self.runs(t)
                    && !self.noop(t)
                    && def
                        .and_then(|def| def.kind.graph())
                        .is_some_and(|graph| graph.reads_coverage())
            }
            StackEntry::Masked(ms) => ms.enabled && self.entries_read_coverage(ms.entries()),
        })
    }

    fn add_entries(&mut self, entries: &[StackEntry]) -> u64 {
        entries.iter().fold(entries.len() as u64, |h, e| {
            let own = match e {
                StackEntry::Tool(i) => self.add_instance(i),
                StackEntry::Masked(m) => self.add_mask_stack(m),
            };
            mix(h, entry_kind_key(e, own))
        })
    }

    fn layout_key_of(&self, entries: &[StackEntry]) -> u64 {
        entries.iter().fold(entries.len() as u64, |h, e| {
            let own = match e {
                StackEntry::Tool(i) => self.layout_key_of_instance(i),
                StackEntry::Masked(ms) => {
                    let sources = ms.mask.layers.iter().map(|l| &l.source);
                    let the_mask = (sources.chain(&ms.mask.modifiers))
                        .fold((ms.id(), ms.mask.layers.len()).content_hash(), |h, i| {
                            mix(h, self.layout_key_of_instance(i))
                        });
                    mix(the_mask, self.layout_key_of(ms.entries()))
                }
            };
            mix(h, entry_kind_key(e, own))
        })
    }

    fn layout_key_of_instance(&self, i: &Instance) -> u64 {
        let read = (self.resolved(i.id()).def.as_ref())
            .map(|def| def.key_of_what_the_layout_reads(i.params()));
        (i.id(), i.tool(), i.tool_version(), read).content_hash()
    }

    fn add_instance(&mut self, i: &Instance) -> u64 {
        let key = (i.id(), self.key_without_its_id(i)).content_hash();
        self.insert(i.id(), key)
    }

    pub(crate) fn key_without_its_id(&self, i: &Instance) -> u64 {
        let (tool, tool_version, params, opacity, blend) = i.parts_that_render();
        let blobs = self.contents_of_the_blobs_of(i);
        (
            tool,
            tool_version,
            self.runs(i),
            params,
            opacity,
            blend,
            blobs,
        )
            .content_hash()
    }

    pub(crate) fn contents_of_the_blobs_of(&self, i: &Instance) -> Vec<Option<&'r BlobContent>> {
        let mut contents = Vec::new();
        for value in i.params().values() {
            value.for_each_blob_ref(&mut |r| contents.push(self.rec.blobs().content_of(r)));
        }
        contents
    }

    fn insert(&mut self, id: InstanceId, key: u64) -> u64 {
        assert!(
            self.keys.insert(id, key).is_none(),
            "instance id {} appears twice in one resolved record",
            id.number()
        );
        key
    }

    fn add_mask_stack(&mut self, ms: &MaskStack) -> u64 {
        let MaskStack {
            id: _,
            kind: _,
            name: _,
            enabled,
            mask,
            opacity,
            entries,
        } = ms;
        for inst in mask.layers.iter().map(|l| &l.source).chain(&mask.modifiers) {
            self.add_instance(inst);
        }
        let key = mix(
            (ms.id(), enabled, opacity, self.mask_key(mask)).content_hash(),
            self.add_entries(entries),
        );
        self.insert(ms.id(), key)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct RunView<'r>(&'r Resolved<'r>);

impl<'r> RunView<'r> {
    pub(crate) fn record(self) -> &'r EditRecord {
        self.0.rec
    }

    pub(crate) fn tool(self, inst: &Instance) -> crate::error::Result<&'r Tool> {
        self.0.def(inst).map(|def| &def.tool)
    }

    pub(crate) fn runs(self, inst: &Instance) -> bool {
        self.0.runs(inst)
    }

    pub(crate) fn noop(self, inst: &Instance) -> bool {
        self.0.noop(inst)
    }

    pub(crate) fn entries_noop(self, entries: &[StackEntry]) -> bool {
        self.0.entries_noop(entries)
    }

    pub(crate) fn changes_geometry(self, inst: &Instance) -> crate::error::Result<bool> {
        self.0.changes_geometry(inst)
    }

    pub(crate) fn fail_in_plan(
        self,
        inst: &Instance,
        failure: impl Into<crate::error::ToolFailure>,
    ) -> PlanFailure {
        self.0.fail_in_plan(inst, failure)
    }

    pub(crate) fn instance_key(self, i: &Instance) -> u64 {
        self.0.instance_key(i)
    }

    pub(crate) fn key_without_its_id(self, i: &Instance) -> u64 {
        self.0.key_without_its_id(i)
    }

    pub(crate) fn contents_of_the_blobs_of(self, i: &Instance) -> Vec<Option<&'r BlobContent>> {
        self.0.contents_of_the_blobs_of(i)
    }

    pub(crate) fn entry_key(self, e: &StackEntry) -> u64 {
        self.0.entry_key(e)
    }

    pub(crate) fn layers_key(self, mask: &Mask) -> u64 {
        self.0.layers_key(mask)
    }

    pub(crate) fn mask_key(self, mask: &Mask) -> u64 {
        self.0.mask_key(mask)
    }

    pub(crate) fn matte_layer(self, mask: &Mask) -> Option<usize> {
        self.0.matte_layer(mask)
    }

    pub(crate) fn plate_key(self, mask: &Mask) -> u64 {
        self.0.plate_key(mask)
    }

    pub(crate) fn entries_read_coverage(self, entries: &[StackEntry]) -> bool {
        self.0.entries_read_coverage(entries)
    }

    pub(crate) fn raw_key(self) -> u64 {
        self.0.raw_key
    }

    pub(crate) fn working_key(self) -> u64 {
        self.0.working_key()
    }

    pub(crate) fn raw_tool_count(self) -> usize {
        self.0.raw_tool_count()
    }

    pub(crate) fn key_rendered_before(self, id: InstanceId) -> u64 {
        self.0.key_rendered_before(id)
    }

    pub(crate) fn plan_pass(
        self,
        ctx: &crate::render::RenderCtx,
        src: Arc<crate::io::SourceImage>,
        view: crate::engine::ReadView,
        stop: Option<crate::exec::Stop>,
        switches: crate::exec::Switches,
    ) -> crate::error::Result<crate::exec::Pass> {
        crate::exec::Pass::new(ctx, self.0, src, view, stop, switches)
    }

    pub(crate) fn probe_sites(
        self,
        src: &crate::io::SourceImage,
        layout: &crate::plan::Layout,
        stop: Option<crate::exec::Stop>,
        analysis_develop: crate::cache::AnalysisDevelop,
        shared_content_tools_may_read: Option<u64>,
    ) -> crate::error::Result<Vec<crate::engine::ProbeSite<'r>>> {
        crate::engine::probe_sites(
            self.0,
            src,
            layout,
            stop,
            None,
            analysis_develop,
            shared_content_tools_may_read,
        )
    }
}

pub(crate) const NOTHING_RENDERED: u64 = 0;

fn then_rendered(prefix: u64, entry_key: u64) -> u64 {
    mix(prefix, entry_key)
}

fn entry_kind_key(e: &StackEntry, own: u64) -> u64 {
    match e {
        StackEntry::Tool(_) => mix(0, own),
        StackEntry::Masked(_) => mix(1, own),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{SourceId, SourceRef};

    fn tool(id: u64) -> StackEntry {
        StackEntry::Tool(Instance::for_test(InstanceId(id), ToolId::new("t")))
    }

    fn masked(id: u64, entries: Vec<StackEntry>) -> StackEntry {
        StackEntry::Masked(MaskStack::for_test(
            InstanceId(id),
            Mask::default(),
            entries,
        ))
    }

    fn record(stack: Vec<StackEntry>) -> EditRecord {
        EditRecord::assembled_for_test(
            SourceRef {
                id: SourceId("resolve".into()),
                content_hash: 0,
            },
            None,
            stack,
        )
    }

    fn registry() -> Registry {
        let manifest = crate::package::in_this_package_format(
            "id = \"t\"\nversion = 1\nname = \"T\"\nicon = \"icon.svg\"\n\n[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"\n",
        );
        let def = ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "main.wgsl" => Some(
                b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }\n".to_vec(),
            ),
            _ => None,
        })
        .expect("a minimal pixel tool");
        let mut registry = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        registry.add_tool(def).expect("the minimal tool registers");
        registry
    }

    fn resolved_keys(rec: &EditRecord, gpu_lost: &HashSet<InstanceId>) -> u64 {
        let registry = registry();
        let rule = SkipRule {
            registry: &registry,
            gpu_lost,
            identity_tools: IdentityTools::Skipped,
        };
        Resolved::new(rec, &rule).stack_key()
    }

    #[test]
    fn an_instance_key_covers_the_content_of_the_blobs_its_params_name() {
        let hand_named = crate::params::BlobRef("hand-named".into());
        let holding = |value: f32| {
            let inst = Instance::for_test(InstanceId(1), ToolId::new("t")).with_saved_params(|p| {
                p.set(
                    "image",
                    crate::params::ParamValue::Blob(Some(hand_named.clone())),
                )
            });
            let mut rec = record(vec![StackEntry::Tool(inst)]);
            let blob = crate::tool::Blob {
                width: 1,
                height: 1,
                channels: 1,
                data: crate::tool::BlobData::F32(vec![value]),
            };
            rec.edit(&registry(), |rec| {
                rec.merge_blobs(&crate::edit::Blobs::from_saved(
                    [(hand_named.clone(), blob)].into(),
                ))
            });
            rec
        };
        let no_skips = HashSet::new();
        assert_ne!(
            resolved_keys(&holding(0.25), &no_skips),
            resolved_keys(&holding(0.75), &no_skips),
            "two records with different pixels under one blob name key apart"
        );
    }

    #[test]
    #[should_panic(expected = "instance id 1 appears twice in one resolved record")]
    fn resolving_refuses_an_instance_id_used_twice() {
        resolved_keys(
            &record(vec![tool(1), masked(2, vec![tool(1)])]),
            &HashSet::new(),
        );
    }

    #[test]
    fn a_prefix_key_runs_through_the_mask_stacks_an_entry_is_inside() {
        let rec = record(vec![
            tool(1),
            masked(2, vec![tool(3), masked(4, vec![tool(5)]), tool(6)]),
            tool(7),
        ]);
        let registry = registry();
        let no_skips = HashSet::new();
        let rule = SkipRule {
            registry: &registry,
            gpu_lost: &no_skips,
            identity_tools: IdentityTools::Skipped,
        };
        let resolved = Resolved::new(&rec, &rule);
        let before = |id| resolved.key_rendered_before(InstanceId(id));
        let entry = |at: &StackEntry| resolved.entry_key(at);
        let StackEntry::Masked(outer) = &rec.stack()[1] else {
            unreachable!("entry 1 is the outer mask stack")
        };
        assert_eq!(before(1), NOTHING_RENDERED);
        assert_eq!(
            before(2),
            then_rendered(NOTHING_RENDERED, entry(&rec.stack()[0]))
        );
        assert_eq!(
            before(3),
            before(2),
            "the first entry inside a mask stack sees what the stack sees"
        );
        assert_eq!(
            before(4),
            then_rendered(before(3), entry(&outer.entries[0]))
        );
        assert_eq!(before(5), before(4));
        assert_eq!(
            before(6),
            then_rendered(before(4), entry(&outer.entries[1]))
        );
        assert_eq!(
            before(7),
            then_rendered(before(2), entry(&rec.stack()[1])),
            "after a mask stack the chain continues from its own prefix"
        );
    }

    #[test]
    fn an_instance_that_stops_running_changes_the_record_key() {
        let rec = record(vec![tool(1)]);
        let gpu_lost: HashSet<_> = [InstanceId(1)].into();
        assert_ne!(
            resolved_keys(&rec, &HashSet::new()),
            resolved_keys(&rec, &gpu_lost)
        );
    }
}
