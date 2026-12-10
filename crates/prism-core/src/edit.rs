use crate::color::{OutputTarget, WorkingSpace};
use crate::params::{BlobRef, Params};
use crate::tool::{Blob, ToolDef, ToolId};
use crate::util::{ContentHash, mix};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::ops::ControlFlow;

mod walk;
pub use walk::{Node, Role, Slot, index_holding, index_holding_mask, walk_entries};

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
    pub id: InstanceId,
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
    pub fn is_identity(&self, def: &ToolDef) -> bool {
        let full_opacity_normal_blend = self.opacity == 1.0 && self.blend == Blend::Normal;
        full_opacity_normal_blend && def.reports_identity(&self.params)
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
    pub id: InstanceId,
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

impl StackEntry {
    pub fn id(&self) -> InstanceId {
        match self {
            StackEntry::Tool(i) => i.id,
            StackEntry::Masked(m) => m.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct EditRecord {
    pub format_version: u32,
    pub source: SourceRef,
    pub working: WorkingSpace,
    pub raw: Option<RawBlock>,
    pub stack: Vec<StackEntry>,
    pub output: OutputTarget,
    pub blobs: BTreeMap<BlobRef, Blob>,
    pub(crate) next_id: u64,
}

pub const FORMAT_VERSION: u32 = 3;

impl EditRecord {
    pub fn new(source: SourceRef) -> Self {
        Self {
            format_version: FORMAT_VERSION,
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
            format_version: self.format_version,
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

    pub fn admit_loaded(&mut self) -> Result<(), IdError> {
        self.check_ids()?;
        self.rekey_blobs();
        Ok(())
    }

    pub fn referenced_blobs(&self) -> std::collections::BTreeSet<&BlobRef> {
        let mut used = std::collections::BTreeSet::new();
        self.walk(|n, _| {
            for v in n.instance().into_iter().flat_map(|i| i.params.0.values()) {
                v.for_each_blob_ref(&mut |r| {
                    used.insert(r);
                });
            }
            ControlFlow::<()>::Continue(())
        });
        used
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
            for v in i.params.0.values_mut() {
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
        self.blobs.insert(r.clone(), blob);
        r
    }

    pub fn set_baked(&mut self, inst: InstanceId, blobs: Vec<(String, Blob)>) -> bool {
        if self.find(inst).is_none() {
            return false;
        }
        for (key, blob) in blobs {
            let r = self.put_blob(blob);
            let target = self.find_mut(inst).expect("checked above");
            target
                .params
                .set(&key, crate::params::ParamValue::Blob(Some(r)));
        }
        true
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
        self.0.insert(i.id, key);
        key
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
        self.0.insert(ms.id, key);
        key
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
