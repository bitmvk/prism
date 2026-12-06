//! The edit record: pure data, serialized as a sidecar or catalog entry.
//!
//! The stack runs bottom (index 0) to top. A `MaskStack` is a ministack:
//! `out = mix(input, entries(input), mask * opacity)`; its entries see the full image.

use crate::color::{OutputTarget, WorkingSpace};
use crate::params::{BlobRef, Params};
use crate::tool::{Blob, ToolDef, ToolId};
use crate::util::{hash_of, mix};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct InstanceId(pub u64);

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SourceId(pub String);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SourceRef {
    pub id: SourceId,
    pub content_hash: u64,
}

/// Fixed core block at the bottom of the stack: mosaic tools, white balance, demosaic.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct RawBlock {
    /// Instance of the user's chosen `ToolKind::Demosaic` tool (with its params).
    pub demosaic: Instance,
    /// Tools with `InputKind::Mosaic`, run before demosaic.
    pub tools: Vec<Instance>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Blend {
    #[default]
    Normal,
    /// Keep the input's color, take the tool's luminance.
    Luminosity,
    /// Keep the input's luminance, take the tool's color.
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
    /// The user's name for this instance (a stack tool or a mask layer's source); `None` shows
    /// the tool's name. Saved only when set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

impl Instance {
    /// True when this instance leaves pixels unchanged, at full opacity with
    /// `Blend::Normal`: an untouched `ToolDef::identity_at_default` tool (params exactly its
    /// defaults), or params its [`crate::tool::Callbacks::identity`] reports as an identity. Exact `ParamValue` equality is deliberate: defaults
    /// come from the same literals a reset writes back, so a reset matches, while any edit
    /// (even a tiny one) makes the instance run again.
    ///
    /// This is the engine's one "untouched tool" predicate: dispatch, halo/region,
    /// geometry, mask ministacks, plan serialization and probes consult it. Cache keys do
    /// not skip identity instances (they hash every entry); it only decides the region a
    /// geometry entry contributes to them. `enabled` is not part of it: callers already
    /// treat disabled instances as no-ops, and the raw block always runs its demosaic.
    pub fn is_identity(&self, def: &ToolDef) -> bool {
        self.opacity == 1.0
            && self.blend == Blend::Normal
            && ((def.identity_at_default && self.params == def.default_params())
                || def
                    .callbacks
                    .identity
                    .as_ref()
                    .is_some_and(|f| f(&self.params)))
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Combine {
    #[default]
    /// `max(a, b)`.
    Add,
    /// `a * (1 - b)`.
    Subtract,
    /// `a * b`.
    Intersect,
}

/// One layer of a mask: `b = clamp(source * density, 0, 1)`, combined with the layers before
/// it (`a`) by `combine`. The layers start from an empty mask (`a = 0`), so a first layer
/// that subtracts or intersects leaves the mask empty whatever its source, density or
/// invert; only Add (or [`Mask::invert`]) puts something in it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskLayer {
    /// Instance of a `ToolOutput::Mask` tool. A disabled or untouched identity source is
    /// skipped, as if the layer were not in the mask.
    pub source: Instance,
    pub combine: Combine,
    pub density: f32,
    /// Uses `1 - source` in place of `source`, before `density` and `combine`.
    #[serde(default)]
    pub invert: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Mask {
    pub layers: Vec<MaskLayer>,
    /// Instances of `MaskModifier` tools, applied in order after combining.
    pub modifiers: Vec<Instance>,
    pub invert: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskStack {
    pub id: InstanceId,
    /// The user's name for this mask; `None` (or empty) shows a default the app derives.
    /// Saved only when set. Records from before format 2 stored a string here, which reads
    /// as `Some`.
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
    /// Bottom (index 0) runs first. Order is user-controlled.
    pub stack: Vec<StackEntry>,
    pub output: OutputTarget,
    /// Baked and frozen data (ML masks, frozen masks, LUTs, displacement fields).
    pub blobs: BTreeMap<BlobRef, Blob>,
    pub next_id: u64,
}

/// The record format. 2 added [`Instance::name`] and made [`MaskStack::name`] optional. A
/// version 1 record reads unchanged (names absent, a mask's string name as `Some`), and
/// [`crate::Engine::upgrade`] raises its version. Older builds read a version 2 record too:
/// without `deny_unknown_fields` they drop instance names silently, which is acceptable for
/// display-only data. (A mask saved without a name does not read in a version 1 build.)
/// 3 added u8 blobs ([`crate::tool::BlobData::U8`], a base64 string); f32 blobs keep the
/// old number-array form, so older records read unchanged. A version 2 build fails to
/// read a record holding a u8 blob.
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

    /// A new instance of `def` with default params (not yet inserted).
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

    /// A new mask stack (not yet inserted); an empty `name` leaves it unnamed.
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

    /// Stores a blob under its content hash and returns the reference.
    pub fn put_blob(&mut self, blob: Blob) -> BlobRef {
        let r = BlobRef(format!("{:016x}", crate::util::hash_of(&blob)));
        self.blobs.insert(r.clone(), blob);
        r
    }

    /// Stores blobs from [`crate::Engine::bake`] and points instance `inst`'s Blob params
    /// at them. Returns `false` (and stores nothing) when `inst` is gone. The blobs they
    /// held before stay in [`Self::blobs`], so undo can return to them.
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

    /// Visits every instance (stack tools, raw tools, mask sources and modifiers).
    pub fn instances(&self) -> Vec<&Instance> {
        let mut out = Vec::new();
        if let Some(raw) = &self.raw {
            out.push(&raw.demosaic);
            out.extend(raw.tools.iter());
        }
        fn walk<'a>(entries: &'a [StackEntry], out: &mut Vec<&'a Instance>) {
            for e in entries {
                match e {
                    StackEntry::Tool(i) => out.push(i),
                    StackEntry::Masked(m) => {
                        out.extend(m.mask.layers.iter().map(|l| &l.source));
                        out.extend(m.mask.modifiers.iter());
                        walk(&m.entries, out);
                    }
                }
            }
        }
        walk(&self.stack, &mut out);
        out
    }

    pub fn instances_mut(&mut self) -> Vec<&mut Instance> {
        let mut out = Vec::new();
        if let Some(raw) = &mut self.raw {
            out.push(&mut raw.demosaic);
            out.extend(raw.tools.iter_mut());
        }
        fn walk<'a>(entries: &'a mut [StackEntry], out: &mut Vec<&'a mut Instance>) {
            for e in entries {
                match e {
                    StackEntry::Tool(i) => out.push(i),
                    StackEntry::Masked(m) => {
                        out.extend(m.mask.layers.iter_mut().map(|l| &mut l.source));
                        out.extend(m.mask.modifiers.iter_mut());
                        walk(&mut m.entries, out);
                    }
                }
            }
        }
        walk(&mut self.stack, &mut out);
        out
    }

    pub fn find(&self, id: InstanceId) -> Option<&Instance> {
        self.instances().into_iter().find(|i| i.id == id)
    }

    pub fn find_mut(&mut self, id: InstanceId) -> Option<&mut Instance> {
        self.instances_mut().into_iter().find(|i| i.id == id)
    }

    pub fn find_mask_stack_mut(&mut self, id: InstanceId) -> Option<&mut MaskStack> {
        fn walk(entries: &mut [StackEntry], id: InstanceId) -> Option<&mut MaskStack> {
            for e in entries {
                if let StackEntry::Masked(m) = e {
                    if m.id == id {
                        return Some(m);
                    }
                    if let Some(f) = walk(&mut m.entries, id) {
                        return Some(f);
                    }
                }
            }
            None
        }
        walk(&mut self.stack, id)
    }
}

// ── render keys ─────────────────────────────────────────────────────
//
// What a render depends on, for cache keys: every field but the display-only names, so
// renaming an instance or a mask re-renders nothing.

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

/// [`StackEntry::render_key`] of a list of entries, in order.
pub(crate) fn entries_render_key(entries: &[StackEntry]) -> u64 {
    entries
        .iter()
        .fold(entries.len() as u64, |h, e| mix(h, e.render_key()))
}
