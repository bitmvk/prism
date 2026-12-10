use crate::color::{OutputTarget, WorkingSpace};
use crate::params::{BlobBinding, BlobRef, ParamPath, ParamValue, Params};
use crate::registry::Registry;
use crate::tool::{Blob, ToolDef, ToolId};
use crate::util::{ContentHash, mix};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::ops::ControlFlow;

mod format;
mod walk;
pub use format::{FIRST_FORMAT_VERSION, FORMAT_VERSION, RecordError, SavedRecord};
pub use walk::{
    Node, Role, Slot, index_holding, index_holding_mask, level_holding_mut, retain_entries,
    take_entry, walk_entries,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstanceId(pub(crate) u64);

impl InstanceId {
    pub fn number(self) -> u64 {
        self.0
    }

    #[cfg(feature = "test-util")]
    pub fn for_test(number: u64) -> Self {
        Self(number)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("instance id {} is used twice", .0.number())]
    Duplicate(InstanceId),
    #[error("instance id {} is not below the record's next id {next_id}", id.number())]
    NotBelowNext { id: InstanceId, next_id: u64 },
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceId(pub String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceRef {
    pub id: SourceId,
    pub content_hash: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawBlock {
    pub demosaic: Instance,
    pub tools: Vec<Instance>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    #[default]
    Normal,
    Luminosity,
    Color,
    Multiply,
}

impl Blend {
    pub fn code(self) -> u32 {
        self as u32
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Instance {
    pub(crate) id: InstanceId,
    pub tool: ToolId,
    pub tool_version: u32,
    pub enabled: bool,
    pub params: Params,
    pub opacity: f32,
    pub blend: Blend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Instance {
    pub fn id(&self) -> InstanceId {
        self.id
    }

    pub fn with_params(&self, params: Params) -> Self {
        Self {
            params,
            ..self.clone()
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(id: InstanceId, tool: ToolId) -> Self {
        Self {
            id,
            tool,
            tool_version: 1,
            enabled: true,
            params: Params::default(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
        }
    }

    pub fn is_identity(&self, def: &ToolDef) -> bool {
        let full_opacity_normal_blend = self.opacity == 1.0 && self.blend == Blend::Normal;
        full_opacity_normal_blend && def.reports_identity(&self.params)
    }

    pub fn for_each_blob<'a>(&'a self, registry: &Registry, f: &mut impl FnMut(&'a BlobRef, BlobBinding)) {
        match registry.tool(&self.tool) {
            Some(def) => def.params.for_each_blob(&self.params, f),
            None => (self.params.values())
                .for_each(|v| v.for_each_blob_ref(&mut |r| f(r, BlobBinding::UnregisteredTool))),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Combine {
    #[default]
    Add,
    Subtract,
    Intersect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskLayer {
    pub source: Instance,
    pub combine: Combine,
    pub density: f32,
    #[serde(default)]
    pub invert: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub layers: Vec<MaskLayer>,
    pub modifiers: Vec<Instance>,
    pub invert: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskStack {
    pub(crate) id: InstanceId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub enabled: bool,
    pub mask: Mask,
    pub opacity: f32,
    pub entries: Vec<StackEntry>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum StackEntry {
    Tool(Instance),
    Masked(MaskStack),
}

impl MaskStack {
    pub fn id(&self) -> InstanceId {
        self.id
    }

    pub fn with_entries(&self, entries: Vec<StackEntry>) -> Self {
        Self {
            id: self.id,
            name: self.name.clone(),
            enabled: self.enabled,
            mask: self.mask.clone(),
            opacity: self.opacity,
            entries,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(id: InstanceId, mask: Mask, entries: Vec<StackEntry>) -> Self {
        Self {
            id,
            name: None,
            enabled: true,
            mask,
            opacity: 1.0,
            entries,
        }
    }
}

impl StackEntry {
    pub fn id(&self) -> InstanceId {
        match self {
            StackEntry::Tool(i) => i.id,
            StackEntry::Masked(m) => m.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditRecord {
    pub source: SourceRef,
    pub working: WorkingSpace,
    pub raw: Option<RawBlock>,
    pub stack: Vec<StackEntry>,
    pub output: OutputTarget,
    pub blobs: BTreeMap<BlobRef, Arc<Blob>>,
    pub(crate) next_id: u64,
}

impl Serialize for EditRecord {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.check_ids().map_err(serde::ser::Error::custom)?;
        #[derive(Serialize)]
        struct Saved<'a> {
            format_version: u32,
            source: &'a SourceRef,
            working: WorkingSpace,
            raw: &'a Option<RawBlock>,
            stack: &'a [StackEntry],
            output: &'a OutputTarget,
            blobs: BTreeMap<&'a BlobRef, &'a Blob>,
            next_id: u64,
        }
        let EditRecord {
            source,
            working,
            raw,
            stack,
            output,
            blobs,
            next_id,
        } = self;
        let referenced = self.referenced_blobs();
        Saved {
            format_version: FORMAT_VERSION,
            source,
            working: *working,
            raw,
            stack,
            output,
            blobs: (blobs.iter())
                .filter(|(r, _)| referenced.contains(r))
                .map(|(r, blob)| (r, &**blob))
                .collect(),
            next_id: *next_id,
        }
        .serialize(serializer)
    }
}

impl EditRecord {
    fn from_current_format(json: serde_json::Value) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Current {
            source: SourceRef,
            working: WorkingSpace,
            raw: Option<RawBlock>,
            stack: Vec<StackEntry>,
            output: OutputTarget,
            blobs: BTreeMap<BlobRef, Blob>,
            next_id: u64,
        }
        let Current {
            source,
            working,
            raw,
            stack,
            output,
            blobs,
            next_id,
        } = serde_json::from_value(json)?;
        Ok(Self {
            source,
            working,
            raw,
            stack,
            output,
            blobs: blobs.into_iter().map(|(r, b)| (r, Arc::new(b))).collect(),
            next_id,
        })
    }

    pub fn new(source: SourceRef) -> Self {
        Self {
            source,
            working: WorkingSpace::default(),
            raw: None,
            stack: Vec::new(),
            output: OutputTarget::default(),
            blobs: BTreeMap::new(),
            next_id: 1,
        }
    }

    pub fn alloc_id(&mut self) -> InstanceId {
        let id = InstanceId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn with_stack(&self, stack: Vec<StackEntry>) -> Self {
        Self {
            source: self.source.clone(),
            working: self.working,
            raw: self.raw.clone(),
            stack,
            output: self.output.clone(),
            blobs: self.blobs.clone(),
            next_id: self.next_id,
        }
    }

    pub fn adopt(&mut self, mut entry: StackEntry) -> StackEntry {
        walk::for_each_id_mut(&mut entry, &mut |id| *id = self.alloc_id());
        entry
    }

    fn admit_loaded(&mut self) -> Result<(), IdError> {
        self.check_ids()?;
        self.rekey_blobs();
        Ok(())
    }

    fn referenced_blobs(&self) -> BTreeSet<&BlobRef> {
        let mut used = BTreeSet::new();
        self.walk(|n, _| {
            for v in n.instance().into_iter().flat_map(|i| i.params.values()) {
                v.for_each_blob_ref(&mut |r| {
                    used.insert(r);
                });
            }
            ControlFlow::<()>::Continue(())
        });
        used
    }

    pub fn drop_unreferenced_blobs(&mut self) {
        let referenced: BTreeSet<BlobRef> = self.referenced_blobs().into_iter().cloned().collect();
        self.blobs.retain(|r, _| referenced.contains(r));
    }

    fn rekey_blobs(&mut self) {
        let renamed: BTreeMap<BlobRef, BlobRef> = (self.blobs.iter())
            .map(|(old, blob)| (old.clone(), blob.content_ref()))
            .filter(|(old, new)| old != new)
            .collect();
        if renamed.is_empty() {
            return;
        }
        self.blobs = std::mem::take(&mut self.blobs)
            .into_iter()
            .map(|(old, blob)| (renamed.get(&old).cloned().unwrap_or(old), blob))
            .collect();
        self.walk_mut(|i, _| {
            for v in i.params.values_mut() {
                v.for_each_blob_ref_mut(&mut |r| {
                    if let Some(new) = renamed.get(r) {
                        *r = new.clone();
                    }
                });
            }
            ControlFlow::<()>::Continue(())
        });
    }

    pub fn check_ids(&self) -> Result<(), IdError> {
        let mut seen = std::collections::HashSet::new();
        let bad = self.walk(|n, _| {
            let id = n.id();
            if id.0 >= self.next_id {
                ControlFlow::Break(IdError::NotBelowNext {
                    id,
                    next_id: self.next_id,
                })
            } else if !seen.insert(id) {
                ControlFlow::Break(IdError::Duplicate(id))
            } else {
                ControlFlow::Continue(())
            }
        });
        bad.map_or(Ok(()), Err)
    }

    pub fn instance(&mut self, def: &ToolDef) -> Instance {
        Instance {
            id: self.alloc_id(),
            tool: def.id.clone(),
            tool_version: def.version,
            enabled: true,
            params: def.default_params(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
        }
    }

    pub fn mask_stack(&mut self, name: &str, mask: Mask) -> MaskStack {
        MaskStack {
            id: self.alloc_id(),
            name: (!name.is_empty()).then(|| name.to_string()),
            enabled: true,
            mask,
            opacity: 1.0,
            entries: Vec::new(),
        }
    }

    pub fn put_blob(&mut self, blob: Blob) -> BlobRef {
        let r = blob.content_ref();
        self.blobs.insert(r.clone(), Arc::new(blob));
        r
    }

    pub fn set_baked(
        &mut self,
        def: &ToolDef,
        inst: InstanceId,
        blobs: Vec<(String, Blob)>,
    ) -> Result<bool, crate::params::ParamError> {
        if self.find(inst).is_none() {
            return Ok(false);
        }
        let baked: Vec<(ParamPath, ParamValue, Blob)> = blobs
            .into_iter()
            .map(|(key, blob)| {
                let path = ParamPath::key(&key);
                let value = ParamValue::Blob(Some(blob.content_ref()));
                def.check_param(&path, &value).map(|()| (path, value, blob))
            })
            .collect::<Result<_, _>>()?;
        for (path, value, blob) in baked {
            self.put_blob(blob);
            let target = self.find_mut(inst).expect("checked above");
            def.params.write_result(&mut target.params, &path, value)?;
        }
        self.drop_unreferenced_blobs();
        Ok(true)
    }
}

#[derive(Default)]
pub(crate) struct RenderKeys(std::collections::HashMap<InstanceId, u64>);

impl RenderKeys {
    pub(crate) fn of_stack(entries: &[StackEntry]) -> Self {
        let mut keys = Self::default();
        keys.entries(entries);
        keys
    }

    pub(crate) fn instance(&self, i: &Instance) -> u64 {
        *self
            .0
            .get(&i.id)
            .expect("a render plan keys every instance of the record it was made for")
    }

    pub(crate) fn entry(&self, e: &StackEntry) -> u64 {
        let own = *self
            .0
            .get(&e.id())
            .expect("a render plan keys every entry of the record it was made for");
        self.entry_from(e, own)
    }

    fn entries(&mut self, entries: &[StackEntry]) -> u64 {
        entries.iter().fold(entries.len() as u64, |h, e| {
            let own = match e {
                StackEntry::Tool(i) => self.add_instance(i),
                StackEntry::Masked(m) => self.add_mask_stack(m),
            };
            mix(h, self.entry_from(e, own))
        })
    }

    fn entry_from(&self, e: &StackEntry, own: u64) -> u64 {
        match e {
            StackEntry::Tool(_) => mix(0, own),
            StackEntry::Masked(_) => mix(1, own),
        }
    }

    fn add_instance(&mut self, i: &Instance) -> u64 {
        let key = i.render_key();
        self.insert(i.id, key)
    }

    fn insert(&mut self, id: InstanceId, key: u64) -> u64 {
        assert!(
            self.0.insert(id, key).is_none(),
            "instance id {} appears twice in one render plan",
            id.number()
        );
        key
    }

    pub(crate) fn entries_before(&self, entries: &[StackEntry], id: InstanceId) -> Option<u64> {
        walk_entries(entries, |n, slot| match n {
            Node::Mask(m) if m.id == id => {
                let before = slot.entries_before();
                let len = before.len() as u64;
                ControlFlow::Break(
                    before
                        .into_iter()
                        .fold(len, |h, e| mix(h, self.entry(e))),
                )
            }
            _ => ControlFlow::Continue(()),
        })
    }

    fn add_mask_stack(&mut self, ms: &MaskStack) -> u64 {
        let MaskStack {
            id,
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
            mix((id, enabled, opacity).content_hash(), mask),
            self.entries(entries),
        );
        self.insert(ms.id, key)
    }
}

impl Instance {
    pub(crate) fn render_key(&self) -> u64 {
        let Instance {
            id,
            tool,
            tool_version,
            enabled,
            params,
            opacity,
            blend,
            name: _,
        } = self;
        (id, tool, tool_version, enabled, params, opacity, blend).content_hash()
    }
}

impl RawBlock {
    pub(crate) fn render_key(&self) -> u64 {
        let RawBlock { demosaic, tools } = self;
        (tools.iter()).fold(demosaic.render_key(), |h, t| mix(h, t.render_key()))
    }
}

pub(crate) fn entries_render_key(entries: &[StackEntry]) -> u64 {
    RenderKeys::default().entries(entries)
}

#[cfg(test)]
mod render_keys_tests {
    use super::*;

    fn tool(id: u64) -> StackEntry {
        StackEntry::Tool(Instance {
            id: InstanceId(id),
            tool: ToolId::new("t"),
            tool_version: 1,
            enabled: true,
            params: Params::default(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
        })
    }

    fn masked(id: u64, entries: Vec<StackEntry>) -> StackEntry {
        StackEntry::Masked(MaskStack {
            id: InstanceId(id),
            name: None,
            enabled: true,
            mask: crate::edit::Mask::default(),
            opacity: 1.0,
            entries,
        })
    }

    fn prefix(entries: &[StackEntry], id: InstanceId) -> Vec<StackEntry> {
        walk_entries(entries, |n, slot| match n {
            Node::Mask(m) if m.id == id => {
                ControlFlow::Break(slot.entries_before().into_iter().cloned().collect())
            }
            _ => ControlFlow::Continue(()),
        })
        .unwrap()
    }

    #[test]
    #[should_panic(expected = "instance id 1 appears twice in one render plan")]
    fn a_render_plan_refuses_an_instance_id_used_twice() {
        RenderKeys::of_stack(&[tool(1), masked(2, vec![tool(1)])]);
    }

    #[test]
    fn a_prefix_key_from_the_plan_matches_hashing_the_prefix_entries() {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("prefix".into()),
            content_hash: 0,
        });
        rec.stack = vec![
            tool(1),
            masked(2, vec![tool(3), masked(4, vec![tool(5)]), tool(6)]),
            tool(7),
        ];
        let keys = RenderKeys::of_stack(&rec.stack);
        for id in [2, 4] {
            assert_eq!(
                keys.entries_before(&rec.stack, InstanceId(id)),
                Some(entries_render_key(&prefix(&rec.stack, InstanceId(id)))),
                "prefix of mask {id}"
            );
        }
    }
}

#[cfg(test)]
mod blob_tests {
    use super::*;
    use crate::params::ParamValue;

    fn mask(v: f32) -> Blob {
        Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::F32(vec![v]),
        }
    }

    fn baking_tool() -> ToolDef {
        let manifest = r#"
id = "t"
version = 1
name = "Baked"
icon = "icon.svg"
output = "mask"

[[params]]
key = "bitmap"
label = "Bitmap"
kind = "blob"

[kind]
type = "pixel"
wgsl = "main.wgsl"
"#;
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "main.wgsl" => Some(b"fn main() {}\n".to_vec()),
            _ => None,
        })
        .expect("a minimal baking tool")
    }

    fn record_with_a_tool() -> (EditRecord, InstanceId) {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("blobs".into()),
            content_hash: 0,
        });
        let id = rec.alloc_id();
        rec.stack.push(StackEntry::Tool(Instance {
            id,
            tool: ToolId::new("t"),
            tool_version: 1,
            enabled: true,
            params: Default::default(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
        }));
        (rec, id)
    }

    #[test]
    fn a_rebake_drops_the_blob_the_previous_bake_left() {
        let (mut rec, id) = record_with_a_tool();
        rec.set_baked(&baking_tool(), id, vec![("bitmap".into(), mask(0.25))]).unwrap();
        rec.set_baked(&baking_tool(), id, vec![("bitmap".into(), mask(0.75))]).unwrap();
        let now = mask(0.75).content_ref();
        assert_eq!(rec.blobs.keys().collect::<Vec<_>>(), [&now]);
        assert_eq!(
            rec.find(id).unwrap().params.value("bitmap"),
            Some(&ParamValue::Blob(Some(now)))
        );
    }

    #[test]
    fn cloning_a_record_shares_its_blob_pixels() {
        let (mut rec, id) = record_with_a_tool();
        rec.set_baked(&baking_tool(), id, vec![("bitmap".into(), mask(0.5))]).unwrap();
        let copy = rec.clone();
        let (r, blob) = rec.blobs.iter().next().unwrap();
        assert!(Arc::ptr_eq(blob, &copy.blobs[r]));
    }
}
