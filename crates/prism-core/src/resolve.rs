use crate::edit::{EditRecord, Instance, InstanceId, Mask, MaskLayer, MaskStack, Node, Role, SourceId, StackEntry, walk_entries};
use crate::registry::Registry;
use crate::tool::{ToolDef, ToolId};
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
    pub gpu_skips: &'e HashSet<(SourceId, InstanceId)>,
}

impl SkipRule<'_> {
    pub(crate) fn skip_of(&self, rec: &EditRecord, inst: &Instance, role: Role) -> Option<Skip> {
        match role {
            Role::Demosaic => None,
            _ => self.cannot_run(rec, inst, role),
        }
    }

    fn cannot_run(&self, rec: &EditRecord, inst: &Instance, role: Role) -> Option<Skip> {
        let Some(def) = self.registry.tool(&inst.tool) else {
            return Some(Skip::Missing);
        };
        let (saved, loaded) = (inst.tool_version, def.version);
        if saved > loaded {
            return Some(Skip::Newer { saved, loaded });
        }
        if saved < loaded {
            return Some(Skip::Unmigrated { saved, loaded });
        }
        let a_demosaic_reruns_after_a_gpu_loss = role == Role::Demosaic;
        let lost = self.gpu_skips.contains(&(rec.source.id.clone(), inst.id()));
        (lost && !a_demosaic_reruns_after_a_gpu_loss).then_some(Skip::GpuLost)
    }

    pub(crate) fn skipped(&self, rec: &EditRecord) -> Vec<Skipped> {
        let mut out = Vec::new();
        rec.walk(|n, _| {
            if let Node::Instance(inst, role) = n
                && let Some(why) = self.skip_of(rec, inst, role)
            {
                out.push(Skipped {
                    at: inst.id(),
                    tool: inst.tool.clone(),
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

pub struct Resolved<'r> {
    rec: &'r EditRecord,
    tools: HashMap<InstanceId, ResolvedTool>,
    keys: HashMap<InstanceId, u64>,
    raw_key: u64,
    stack_key: u64,
}

impl<'r> Resolved<'r> {
    pub(crate) fn new(rec: &'r EditRecord, rule: &SkipRule) -> Self {
        let mut tools = HashMap::new();
        rec.walk(|n, _| {
            if let Node::Instance(inst, role) = n {
                let def = rule.registry.tool_arc(&inst.tool);
                let cannot_run = rule.cannot_run(rec, inst, role);
                let runs = cannot_run.is_none() && (inst.enabled || role == Role::Demosaic);
                let noop = !runs || def.as_ref().is_some_and(|d| inst.is_identity(d));
                tools.insert(inst.id(), ResolvedTool { def, cannot_run, runs, noop });
            }
            ControlFlow::<()>::Continue(())
        });
        let mut resolved = Self {
            rec,
            tools,
            keys: HashMap::new(),
            raw_key: 0,
            stack_key: 0,
        };
        resolved.raw_key = rec.raw.as_ref().map_or(0, |raw| {
            let demosaic = resolved.add_instance(&raw.demosaic);
            (raw.tools.iter()).fold(demosaic, |h, t| mix(h, resolved.add_instance(t)))
        });
        resolved.stack_key = resolved.add_entries(&rec.stack);
        resolved
    }

    pub fn record(&self) -> &'r EditRecord {
        self.rec
    }

    pub(crate) fn def(&self, inst: &Instance) -> crate::engine::Result<&Arc<ToolDef>> {
        self.tool(inst.id())
            .def
            .as_ref()
            .ok_or_else(|| crate::engine::EngineError::UnknownTool(inst.tool.0.clone()))
    }

    pub(crate) fn runs(&self, inst: &Instance) -> bool {
        self.tool(inst.id()).runs
    }

    pub(crate) fn cannot_run(&self, inst: &Instance) -> Option<Skip> {
        self.tool(inst.id()).cannot_run
    }

    pub(crate) fn noop(&self, inst: &Instance) -> bool {
        self.tool(inst.id()).noop
    }

    pub(crate) fn entry_noop(&self, e: &StackEntry) -> bool {
        match e {
            StackEntry::Tool(i) => self.noop(i),
            StackEntry::Masked(m) => !m.enabled || self.entries_noop(&m.entries),
        }
    }

    pub(crate) fn entries_noop(&self, entries: &[StackEntry]) -> bool {
        entries.iter().all(|e| self.entry_noop(e))
    }

    pub(crate) fn changes_geometry(&self, inst: &Instance) -> crate::engine::Result<bool> {
        Ok(!self.noop(inst) && self.def(inst)?.is_geometry())
    }

    fn tool(&self, id: InstanceId) -> &ResolvedTool {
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

    pub(crate) fn raw_key(&self) -> u64 {
        self.raw_key
    }

    pub(crate) fn raw_key_of_first(&self, tools: usize) -> u64 {
        self.rec.raw.as_ref().map_or(0, |raw| {
            let demosaic = self.instance_key(&raw.demosaic);
            (raw.tools[..tools].iter()).fold(demosaic, |h, t| mix(h, self.instance_key(t)))
        })
    }

    pub(crate) fn stack_key(&self) -> u64 {
        self.stack_key
    }

    pub(crate) fn working_key(&self) -> u64 {
        self.rec.working.content_hash()
    }

    pub(crate) fn key_of_entries<'e>(&self, entries: impl ExactSizeIterator<Item = &'e StackEntry>) -> u64 {
        let len = entries.len() as u64;
        entries.fold(len, |h, e| mix(h, self.entry_key(e)))
    }

    pub(crate) fn key_of_entries_rendered_before(&self, id: InstanceId) -> Option<u64> {
        walk_entries(&self.rec.stack, |n, slot| match n {
            Node::Mask(m) if m.id() == id => {
                ControlFlow::Break(self.key_of_entries(slot.entries_rendered_before().into_iter()))
            }
            _ => ControlFlow::Continue(()),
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

    fn add_instance(&mut self, i: &Instance) -> u64 {
        let Instance {
            id: _,
            tool,
            tool_version,
            enabled: _,
            params,
            opacity,
            blend,
            name: _,
        } = i;
        let key = (i.id(), tool, tool_version, self.tool(i.id()).runs, params, opacity, blend).content_hash();
        self.insert(i.id(), key)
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
            name: _,
            enabled,
            mask,
            opacity,
            entries,
        } = ms;
        let Mask {
            layers,
            modifiers,
            invert,
        } = mask;
        let layers = layers.iter().fold(0, |h, l| {
            let MaskLayer {
                source,
                combine,
                density,
                invert,
            } = l;
            mix(h, mix(self.add_instance(source), (combine, density, invert).content_hash()))
        });
        let modifiers = modifiers.iter().fold(1, |h, m| mix(h, self.add_instance(m)));
        let mask = mix(mix(layers, modifiers), *invert as u64);
        let key = mix(
            mix((ms.id(), enabled, opacity).content_hash(), mask),
            self.add_entries(entries),
        );
        self.insert(ms.id(), key)
    }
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
    use crate::edit::SourceRef;

    fn tool(id: u64) -> StackEntry {
        StackEntry::Tool(Instance::for_test(InstanceId(id), ToolId::new("t")))
    }

    fn masked(id: u64, entries: Vec<StackEntry>) -> StackEntry {
        StackEntry::Masked(MaskStack::for_test(InstanceId(id), Mask::default(), entries))
    }

    fn record(stack: Vec<StackEntry>) -> EditRecord {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("resolve".into()),
            content_hash: 0,
        });
        rec.stack = stack;
        rec
    }

    fn registry() -> Registry {
        let manifest = "id = \"t\"\nversion = 1\nname = \"T\"\nicon = \"icon.svg\"\n\n[kind]\ntype = \"pixel\"\nwgsl = \"main.wgsl\"\n";
        let def = ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "main.wgsl" => Some(b"fn apply(px: vec4f, ctx: PixelCtx, p: Params) -> vec4f { return px; }\n".to_vec()),
            _ => None,
        })
        .expect("a minimal pixel tool");
        let mut registry = Registry::new(crate::registry::DeviceLimits::DESKTOP);
        registry.add_tool(def).expect("the minimal tool registers");
        registry
    }

    fn resolved_keys(rec: &EditRecord, gpu_skips: &HashSet<(SourceId, InstanceId)>) -> u64 {
        let registry = registry();
        let rule = SkipRule { registry: &registry, gpu_skips };
        Resolved::new(rec, &rule).stack_key()
    }

    #[test]
    #[should_panic(expected = "instance id 1 appears twice in one resolved record")]
    fn resolving_refuses_an_instance_id_used_twice() {
        resolved_keys(&record(vec![tool(1), masked(2, vec![tool(1)])]), &HashSet::new());
    }

    #[test]
    fn a_prefix_key_matches_keying_the_entries_rendered_before_a_mask() {
        let rec = record(vec![
            tool(1),
            masked(2, vec![tool(3), masked(4, vec![tool(5)]), tool(6)]),
            tool(7),
        ]);
        let registry = registry();
        let no_skips = HashSet::new();
        let rule = SkipRule { registry: &registry, gpu_skips: &no_skips };
        let resolved = Resolved::new(&rec, &rule);
        let StackEntry::Masked(outer) = &rec.stack[1] else {
            unreachable!("entry 1 is the outer mask stack")
        };
        let prefix_of_4 = [&rec.stack[0], &outer.entries[0]];
        assert_eq!(
            resolved.key_of_entries_rendered_before(InstanceId(4)),
            Some(resolved.key_of_entries(prefix_of_4.into_iter()))
        );
        assert_eq!(
            resolved.key_of_entries_rendered_before(InstanceId(2)),
            Some(resolved.key_of_entries([&rec.stack[0]].into_iter()))
        );
    }

    #[test]
    fn an_instance_that_stops_running_changes_the_record_key() {
        let rec = record(vec![tool(1)]);
        let gpu_lost: HashSet<_> = [(rec.source.id.clone(), InstanceId(1))].into();
        assert_ne!(resolved_keys(&rec, &HashSet::new()), resolved_keys(&rec, &gpu_lost));
    }
}
