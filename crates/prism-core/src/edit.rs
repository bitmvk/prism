use crate::color::{OutputTarget, WorkingSpace};
use crate::params::{BlobRef, Params};
use crate::tool::{Blob, ToolDef, ToolId};
use crate::util::{hash_of, mix};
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
        let r = BlobRef(format!("{:016x}", crate::util::hash_of(&blob)));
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

impl Instance {
    pub(crate) fn render_key(&self) -> u64 {
        hash_of(&(
            self.id,
            &self.tool,
            self.tool_version,
            self.enabled,
            &self.params,
            self.opacity,
            self.blend,
        ))
    }
}

impl Mask {
    fn render_key(&self) -> u64 {
        let layers = self.layers.iter().fold(0, |h, l| {
            mix(
                h,
                mix(
                    l.source.render_key(),
                    hash_of(&(l.combine, l.density, l.invert)),
                ),
            )
        });
        let modifiers = self.modifiers.iter().fold(1, |h, m| mix(h, m.render_key()));
        mix(mix(layers, modifiers), self.invert as u64)
    }
}

impl MaskStack {
    pub(crate) fn render_key(&self) -> u64 {
        mix(
            mix(
                hash_of(&(self.id, self.enabled, self.opacity)),
                self.mask.render_key(),
            ),
            entries_render_key(&self.entries),
        )
    }
}

impl StackEntry {
    pub(crate) fn render_key(&self) -> u64 {
        match self {
            StackEntry::Tool(i) => mix(0, i.render_key()),
            StackEntry::Masked(m) => mix(1, m.render_key()),
        }
    }
}

impl RawBlock {
    pub(crate) fn render_key(&self) -> u64 {
        self.tools
            .iter()
            .fold(self.demosaic.render_key(), |h, t| mix(h, t.render_key()))
    }
}

pub(crate) fn entries_render_key(entries: &[StackEntry]) -> u64 {
    entries
        .iter()
        .fold(entries.len() as u64, |h, e| mix(h, e.render_key()))
}
