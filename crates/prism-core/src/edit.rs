use crate::color::{DynamicRange, OutputTarget, WorkingSpace};
use crate::params::{BlobBinding, BlobRef, ParamError, ParamPath, ParamValue, Params};
use crate::registry::Registry;
use crate::shared::Shared;
use crate::tool::{Blob, LoadedBlob, Recorded, SavedBlob, ToolDef, ToolId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

mod blobs;
mod format;
mod snapshots;
mod walk;
pub use blobs::{BlobContent, Blobs};
pub use format::{FIRST_FORMAT_VERSION, FORMAT_VERSION, RecordError, SavedRecord};
pub use snapshots::{Snapshot, SnapshotId, UnixSeconds};
use walk::walk_raw_then_stack;
pub use walk::{Node, Role, Slot, index_holding, index_holding_mask, index_of_entry, walk_entries};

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
    #[error("snapshot id {} is used twice", .0.number())]
    DuplicateSnapshot(SnapshotId),
    #[error("snapshot id {} is not below the record's next id {next_id}", id.number())]
    SnapshotNotBelowNext { id: SnapshotId, next_id: u64 },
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
#[serde(transparent)]
pub struct Instance(Shared<InstanceFields>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct InstanceFields {
    id: InstanceId,
    tool: ToolId,
    tool_version: u32,
    enabled: bool,
    params: Params,
    opacity: f32,
    blend: Blend,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bake_read: Option<crate::tool::ValuesABakeRead>,
}

impl Instance {
    pub fn id(&self) -> InstanceId {
        self.0.id
    }

    pub fn tool(&self) -> &ToolId {
        &self.0.tool
    }

    pub fn tool_version(&self) -> u32 {
        self.0.tool_version
    }

    pub fn enabled(&self) -> bool {
        self.0.enabled
    }

    pub fn params(&self) -> &Params {
        &self.0.params
    }

    pub fn opacity(&self) -> f32 {
        self.0.opacity
    }

    pub fn blend(&self) -> Blend {
        self.0.blend
    }

    pub fn name(&self) -> Option<&str> {
        self.0.name.as_deref()
    }

    pub fn bake_read(&self) -> Option<&crate::tool::ValuesABakeRead> {
        self.0.bake_read.as_ref()
    }

    pub fn set_enabled(&mut self, enabled: bool) {
        self.fields_mut().enabled = enabled;
    }

    #[cfg(feature = "test-util")]
    pub fn set_opacity(&mut self, opacity: f32) {
        assert!(
            opacity.is_finite(),
            "an instance's opacity is a finite fraction, not {opacity}"
        );
        self.fields_mut().opacity = opacity.clamp(0.0, 1.0);
    }

    #[cfg(feature = "test-util")]
    pub fn set_blend(&mut self, blend: Blend) {
        self.fields_mut().blend = blend;
    }

    pub fn set_name(&mut self, name: Option<String>) {
        self.fields_mut().name = name;
    }

    pub fn write_param(
        &mut self,
        def: &ToolDef,
        path: &ParamPath,
        value: impl Into<ParamValue>,
    ) -> Result<(), ParamError> {
        self.assert_is_an_instance_of(def);
        def.params
            .write_computed_value(&mut self.fields_mut().params, path, value.into())
    }

    pub fn change_params<T, E: From<ParamError>>(
        &mut self,
        def: &ToolDef,
        change: impl FnOnce(&mut Params) -> Result<T, E>,
    ) -> Result<T, E> {
        self.assert_is_an_instance_of(def);
        let mut changed = self.0.params.clone();
        let out = change(&mut changed)?;
        self.set_params(def, changed)?;
        Ok(out)
    }

    pub fn apply_param_with(
        &mut self,
        def: &ToolDef,
        caller: crate::tool::Caller,
        path: &ParamPath,
        value: ParamValue,
        ctx_for_on_change: impl FnOnce() -> crate::tool::Ctx,
    ) -> Result<(), ParamError> {
        self.assert_is_an_instance_of(def);
        let checked_by_every_write = &mut self.fields_mut().params;
        def.apply_param_with(
            caller,
            checked_by_every_write,
            path,
            value,
            ctx_for_on_change,
        )
    }

    pub fn set_params(&mut self, def: &ToolDef, params: Params) -> Result<(), ParamError> {
        self.assert_is_an_instance_of(def);
        def.params.check_changed(&self.0.params, &params)?;
        self.fields_mut().params = params;
        Ok(())
    }

    pub fn with_params(&self, def: &ToolDef, params: Params) -> Result<Self, ParamError> {
        let mut with = self.clone();
        with.set_params(def, params)?;
        Ok(with)
    }

    pub fn held_params(&self) -> HeldParams {
        HeldParams {
            id: self.0.id,
            tool: self.0.tool.clone(),
            tool_version: self.0.tool_version,
            params: self.0.params.clone(),
        }
    }

    pub fn put_back(&mut self, held: HeldParams) -> Result<(), PutBackRefused> {
        assert_eq!(
            (self.0.id, &self.0.tool),
            (held.id, &held.tool),
            "params are put back on the instance and tool that held them"
        );
        if held.tool_version != self.0.tool_version {
            return Err(PutBackRefused {
                tool: held.tool,
                held_at: held.tool_version,
                now_at: self.0.tool_version,
            });
        }
        if held.params != self.0.params {
            self.fields_mut().params = held.params;
        }
        Ok(())
    }

    pub(crate) fn adopt_migration_to(&mut self, def: &ToolDef, migrated: Params) {
        self.assert_is_an_instance_of(def);
        let fields = self.fields_mut();
        fields.params = migrated;
        fields.tool_version = def.version;
    }

    pub(crate) fn admit_params(&mut self, def: &ToolDef) {
        self.assert_is_an_instance_of(def);
        if def.params.are_admitted(&self.0.params) {
            return;
        }
        let saved = self.0.params.clone();
        let fields = self.fields_mut();
        def.params.admit(&mut fields.params);
        if let Some(read) = &mut fields.bake_read {
            read.follow_admitted_params(&saved, &fields.params);
        }
    }

    pub(crate) fn parts_that_render(&self) -> (&ToolId, u32, &Params, f32, Blend) {
        let InstanceFields {
            id: _,
            tool,
            tool_version,
            enabled: _,
            params,
            opacity,
            blend,
            name: _,
            bake_read: _,
        } = &*self.0;
        (tool, *tool_version, params, *opacity, *blend)
    }

    fn fields_mut(&mut self) -> &mut InstanceFields {
        self.0.make_mut(crate::cost::Cost::InstanceCopiedOnWrite)
    }

    pub(crate) fn id_mut(&mut self) -> &mut InstanceId {
        &mut self.fields_mut().id
    }

    fn assert_is_an_instance_of(&self, def: &ToolDef) {
        assert_eq!(
            self.0.tool, def.id,
            "an instance's params are checked against its own tool's schema"
        );
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn params_checked_on_drop<'a>(
        &'a mut self,
        registry: &'a Registry,
    ) -> ParamsCheckedOnDrop<'a> {
        let def = registry.tool(&self.0.tool).unwrap_or_else(|| {
            panic!(
                "a test edits the params of an installed tool, not `{}`",
                self.0.tool
            )
        });
        let params = self.0.params.clone();
        ParamsCheckedOnDrop {
            inst: self,
            def,
            params,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn as_saved_for_tool(&self, tool: ToolId) -> Self {
        Self(Shared::new(InstanceFields {
            tool,
            ..InstanceFields::clone(&self.0)
        }))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn with_saved_params(&self, saved: impl FnOnce(&mut Params)) -> Self {
        self.as_saved_at_version(self.0.tool_version, saved)
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn as_saved_at_version(&self, tool_version: u32, saved: impl FnOnce(&mut Params)) -> Self {
        let mut params = self.0.params.clone();
        saved(&mut params);
        Self(Shared::new(InstanceFields {
            tool_version,
            params,
            ..InstanceFields::clone(&self.0)
        }))
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(id: InstanceId, tool: ToolId) -> Self {
        Self(Shared::new(InstanceFields {
            id,
            tool,
            tool_version: 1,
            enabled: true,
            params: Params::default(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
            bake_read: None,
        }))
    }

    pub fn is_identity(&self, def: &ToolDef) -> Result<bool, crate::tool::HookFailure> {
        let full_opacity_normal_blend = self.0.opacity == 1.0 && self.0.blend == Blend::Normal;
        Ok(full_opacity_normal_blend
            && def.reports_identity(crate::tool::Caller::Plan, &self.0.params)?)
    }

    pub fn for_each_blob<'a>(
        &'a self,
        registry: &Registry,
        f: &mut impl FnMut(&'a BlobRef, BlobBinding),
    ) {
        match registry.tool(&self.0.tool) {
            Some(def) => def.params.for_each_blob(&self.0.params, f),
            None => (self.0.params.values())
                .for_each(|v| v.for_each_blob_ref(&mut |r| f(r, BlobBinding::UnregisteredTool))),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct HeldParams {
    id: InstanceId,
    tool: ToolId,
    tool_version: u32,
    params: Params,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("params held at version {held_at} of `{tool}` are not put back on version {now_at}")]
pub struct PutBackRefused {
    pub tool: ToolId,
    pub held_at: u32,
    pub now_at: u32,
}

impl HeldParams {
    pub fn params(&self) -> &Params {
        &self.params
    }
}

#[cfg(any(test, feature = "test-util"))]
pub struct ParamsCheckedOnDrop<'a> {
    inst: &'a mut Instance,
    def: &'a ToolDef,
    params: Params,
}

#[cfg(any(test, feature = "test-util"))]
impl std::ops::Deref for ParamsCheckedOnDrop<'_> {
    type Target = Params;

    fn deref(&self) -> &Params {
        &self.params
    }
}

#[cfg(any(test, feature = "test-util"))]
impl std::ops::DerefMut for ParamsCheckedOnDrop<'_> {
    fn deref_mut(&mut self) -> &mut Params {
        &mut self.params
    }
}

#[cfg(any(test, feature = "test-util"))]
impl Drop for ParamsCheckedOnDrop<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let edited = std::mem::take(&mut self.params);
        let checked = self.inst.change_params(self.def, |params| {
            *params = edited;
            Ok::<(), ParamError>(())
        });
        if let Err(refused) = checked {
            panic!("a test's params edit must pass the schema check: {refused}");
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

impl Mask {
    pub fn covering_everything() -> Self {
        Self {
            invert: true,
            ..Self::default()
        }
    }

    fn covers_everything(&self) -> bool {
        self.layers.is_empty() && self.modifiers.is_empty() && self.invert
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(transparent)]
pub struct PresetId(pub String);

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum GroupKind {
    #[default]
    Masked,
    Preset(PresetId),
}

impl GroupKind {
    fn is_masked(&self) -> bool {
        *self == Self::Masked
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MaskStack {
    pub(crate) id: InstanceId,
    #[serde(default, skip_serializing_if = "GroupKind::is_masked")]
    pub(crate) kind: GroupKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub enabled: bool,
    pub mask: Mask,
    pub opacity: f32,
    pub(crate) entries: Vec<StackEntry>,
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

    pub fn entries(&self) -> &[StackEntry] {
        &self.entries
    }

    pub fn preset(&self) -> Option<&PresetId> {
        match &self.kind {
            GroupKind::Preset(id) => Some(id),
            GroupKind::Masked => None,
        }
    }

    pub(crate) fn changes_the_whole_frame_fully(&self) -> bool {
        self.mask.covers_everything() && self.opacity == 1.0
    }

    #[cfg(feature = "test-util")]
    pub fn with_entries(self, entries: Vec<StackEntry>) -> Self {
        Self { entries, ..self }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn for_test(id: InstanceId, mask: Mask, entries: Vec<StackEntry>) -> Self {
        Self {
            id,
            kind: GroupKind::Masked,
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
            StackEntry::Tool(i) => i.id(),
            StackEntry::Masked(m) => m.id,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct EditRecord {
    source: SourceRef,
    working: WorkingSpace,
    raw: Option<RawBlock>,
    stack: Vec<StackEntry>,
    output: OutputTarget,
    dynamic_range: DynamicRange,
    blobs: Blobs,
    snapshots: Vec<Snapshot>,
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
            dynamic_range: DynamicRange,
            blobs: BTreeMap<&'a BlobRef, SavedBlob<'a>>,
            #[serde(skip_serializing_if = "<[Snapshot]>::is_empty")]
            snapshots: &'a [Snapshot],
            next_id: u64,
        }
        let EditRecord {
            source,
            working,
            raw,
            stack,
            output,
            dynamic_range,
            blobs,
            snapshots,
            next_id,
        } = self;
        let referenced = self.referenced_blobs();
        assert!(
            blobs.iter().all(|(r, _)| referenced.contains(r)),
            "an edit drops every blob no instance references, so a record never holds one to save"
        );
        Saved {
            format_version: FORMAT_VERSION,
            source,
            working: *working,
            raw,
            stack,
            output,
            dynamic_range: *dynamic_range,
            blobs: blobs.iter().map(|(r, blob)| (r, SavedBlob(blob))).collect(),
            snapshots,
            next_id: *next_id,
        }
        .serialize(serializer)
    }
}

impl EditRecord {
    pub fn source(&self) -> &SourceRef {
        &self.source
    }

    pub fn working(&self) -> WorkingSpace {
        self.working
    }

    pub fn output(&self) -> &OutputTarget {
        &self.output
    }

    pub fn dynamic_range(&self) -> DynamicRange {
        self.dynamic_range
    }

    fn from_current_format(json: serde_json::Value) -> Result<Self, serde_json::Error> {
        #[derive(Deserialize)]
        struct Current {
            source: SourceRef,
            working: WorkingSpace,
            raw: Option<RawBlock>,
            stack: Vec<StackEntry>,
            output: OutputTarget,
            #[serde(default)]
            dynamic_range: DynamicRange,
            blobs: BTreeMap<BlobRef, LoadedBlob>,
            #[serde(default)]
            snapshots: Vec<Snapshot>,
            next_id: u64,
        }
        let Current {
            source,
            working,
            raw,
            stack,
            output,
            dynamic_range,
            blobs,
            snapshots,
            next_id,
        } = serde_json::from_value(json)?;
        Ok(Self {
            source,
            working,
            raw,
            stack,
            output,
            dynamic_range,
            blobs: Blobs::from_saved(
                blobs
                    .into_iter()
                    .map(|(r, LoadedBlob(blob))| (r, blob))
                    .collect(),
            ),
            snapshots,
            next_id,
        })
    }

    pub fn copy_on_write(rec: &mut std::sync::Arc<EditRecord>) -> &mut EditRecord {
        if std::sync::Arc::strong_count(rec) > 1 {
            crate::cost::pay(crate::cost::Cost::RecordCopiedOnWrite);
        }
        std::sync::Arc::make_mut(rec)
    }

    pub fn new(source: SourceRef) -> Self {
        Self {
            source,
            working: WorkingSpace::default(),
            raw: None,
            stack: Vec::new(),
            output: OutputTarget::default(),
            dynamic_range: DynamicRange::default(),
            blobs: Blobs::default(),
            snapshots: Vec::new(),
            next_id: 1,
        }
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn assembled_for_test(
        source: SourceRef,
        raw: Option<RawBlock>,
        stack: Vec<StackEntry>,
    ) -> Self {
        let mut rec = Self {
            raw,
            stack,
            ..Self::new(source)
        };
        let mut highest = 0;
        rec.walk(|n, _| {
            highest = highest.max(n.id().0);
            ControlFlow::<()>::Continue(())
        });
        rec.next_id = highest + 1;
        rec
    }

    pub fn raw(&self) -> Option<&RawBlock> {
        self.raw.as_ref()
    }

    pub fn stack(&self) -> &[StackEntry] {
        &self.stack
    }

    pub fn entries_at(&self, place: Place) -> &[StackEntry] {
        match place {
            Place::Stack => &self.stack,
            Place::Mask(id) => self.find_mask_stack(id).map_or(&[], MaskStack::entries),
        }
    }

    pub fn has_place(&self, place: Place) -> bool {
        match place {
            Place::Stack => true,
            Place::Mask(id) => self.find_mask_stack(id).is_some(),
        }
    }

    pub fn blobs(&self) -> &Blobs {
        &self.blobs
    }

    pub fn edit<T>(
        &mut self,
        registry: &Registry,
        change: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> T {
        let changed = change(&mut RecordEdit { rec: self });
        self.establish_invariants(registry);
        changed
    }

    pub fn edit_instance<T>(
        &mut self,
        registry: &Registry,
        id: InstanceId,
        change: impl FnOnce(&mut Instance) -> T,
    ) -> Option<T> {
        let inst = self.find_mut(id)?;
        let changed = change(inst);
        self.establish_invariants_an_instance_edit_can_break(registry);
        Some(changed)
    }

    #[cfg(any(test, feature = "test-util"))]
    pub fn edit_as_an_older_app_saved_it<T>(
        &mut self,
        change: impl FnOnce(&mut RecordEdit<'_>) -> T,
    ) -> T {
        change(&mut RecordEdit { rec: self })
    }

    pub(crate) fn upgrade(&mut self, registry: &Registry) {
        for snapshot in &mut self.snapshots {
            snapshot.upgrade_instances(registry);
        }
        self.edit(registry, |_| ());
    }

    fn establish_invariants(&mut self, registry: &Registry) {
        self.upgrade_instances(registry);
        if let Err(broken) = self.check_ids() {
            panic!(
                "an edit must leave every instance id minted by the record and used once: {broken}"
            );
        }
        self.drop_unreferenced_blobs();
    }

    fn establish_invariants_an_instance_edit_can_break(&mut self, registry: &Registry) {
        self.upgrade_instances(registry);
        self.drop_unreferenced_blobs();
    }

    fn upgrade_instances(&mut self, registry: &Registry) {
        self.walk_mut(|inst, _| {
            registry.upgrade_instance(inst);
            ControlFlow::<()>::Continue(())
        });
    }

    pub fn alloc_id(&mut self) -> InstanceId {
        let id = InstanceId(self.next_id);
        self.next_id += 1;
        id
    }

    pub fn instance(&mut self, def: &ToolDef) -> Instance {
        Instance(Shared::new(InstanceFields {
            id: self.alloc_id(),
            tool: def.id.clone(),
            tool_version: def.version,
            enabled: true,
            params: def.default_params(),
            opacity: 1.0,
            blend: Blend::Normal,
            name: None,
            bake_read: None,
        }))
    }

    pub fn mask_stack(&mut self, name: &str, mask: Mask) -> MaskStack {
        MaskStack {
            id: self.alloc_id(),
            kind: GroupKind::Masked,
            name: (!name.is_empty()).then(|| name.to_string()),
            enabled: true,
            mask,
            opacity: 1.0,
            entries: Vec::new(),
        }
    }

    pub fn blobs_used_by(&self, entries: &[StackEntry]) -> Blobs {
        let mut used = BTreeSet::new();
        walk_entries(entries, |n, _| {
            collect_blob_refs(n, &mut used);
            ControlFlow::<()>::Continue(())
        });
        let mut blobs = self.blobs.clone();
        blobs.retain_referenced(&used.into_iter().cloned().collect());
        blobs
    }

    fn admit_loaded(&mut self) -> Result<(), IdError> {
        self.check_ids()?;
        self.check_snapshot_ids()
    }

    fn referenced_blobs(&self) -> BTreeSet<&BlobRef> {
        let mut used = BTreeSet::new();
        self.walk(|n, _| {
            collect_blob_refs(n, &mut used);
            ControlFlow::<()>::Continue(())
        });
        for snapshot in &self.snapshots {
            walk_raw_then_stack(snapshot.raw(), snapshot.stack(), |n, _| {
                collect_blob_refs(n, &mut used);
                ControlFlow::<()>::Continue(())
            });
        }
        used
    }

    fn drop_unreferenced_blobs(&mut self) {
        if self.blobs.is_empty() {
            return;
        }
        let referenced: BTreeSet<BlobRef> = self.referenced_blobs().into_iter().cloned().collect();
        self.blobs.retain_referenced(&referenced);
    }

    pub fn check_ids(&self) -> Result<(), IdError> {
        check_instance_ids(self.raw.as_ref(), &self.stack, self.next_id)
    }

    fn write_baked(
        &mut self,
        def: &ToolDef,
        inst: InstanceId,
        asked: Vec<(ParamPath, ParamValue)>,
        baked: Recorded<Vec<(String, Blob)>>,
    ) -> Result<bool, crate::params::ParamError> {
        let Recorded {
            value: blobs,
            reads,
            host,
        } = baked;
        let reads = Recorded::new((), reads, host);
        let Some(target) = self.find_mut(inst) else {
            return Ok(false);
        };
        let mut params = target.params().clone();
        for (path, value) in asked {
            def.params.write_computed_value(&mut params, &path, value)?;
        }
        let bake_read = crate::tool::ValuesABakeRead::of(&reads, &params);
        for (key, blob) in &blobs {
            let path = ParamPath::key(key);
            let value = ParamValue::Blob(Some(blob.content_ref()));
            def.params.write_computed_value(&mut params, &path, value)?;
        }
        let fields = target.fields_mut();
        fields.params = params;
        fields.bake_read = Some(bake_read);
        for (_, blob) in blobs {
            self.blobs.put(blob);
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Stack,
    Mask(InstanceId),
}

pub struct RecordEdit<'r> {
    rec: &'r mut EditRecord,
}

impl std::ops::Deref for RecordEdit<'_> {
    type Target = EditRecord;

    fn deref(&self) -> &EditRecord {
        self.rec
    }
}

impl RecordEdit<'_> {
    pub fn set_source(&mut self, source: SourceRef) {
        self.rec.source = source;
    }

    #[cfg(feature = "test-util")]
    pub fn set_working(&mut self, working: WorkingSpace) {
        self.rec.working = working;
    }

    pub fn set_output(&mut self, output: OutputTarget) {
        self.rec.output = output;
    }

    pub fn set_dynamic_range(&mut self, range: DynamicRange) {
        self.rec.dynamic_range = range;
    }

    pub fn alloc_id(&mut self) -> InstanceId {
        self.rec.alloc_id()
    }

    pub fn instance(&mut self, def: &ToolDef) -> Instance {
        self.rec.instance(def)
    }

    pub fn mask_stack(&mut self, name: &str, mask: Mask) -> MaskStack {
        self.rec.mask_stack(name, mask)
    }

    pub fn preset(
        &mut self,
        id: PresetId,
        name: &str,
        entries: &[StackEntry],
        blobs: &Blobs,
    ) -> StackEntry {
        let group = MaskStack {
            kind: GroupKind::Preset(id),
            entries: entries.iter().map(|e| self.adopt(e.clone())).collect(),
            ..self.rec.mask_stack(name, Mask::covering_everything())
        };
        self.rec.blobs.merge(blobs);
        StackEntry::Masked(group)
    }

    pub fn adopt(&mut self, mut entry: StackEntry) -> StackEntry {
        walk::for_each_id_mut(&mut entry, &mut |id| *id = self.rec.alloc_id());
        entry
    }

    pub fn put_blob(&mut self, blob: Blob) -> BlobRef {
        self.rec.blobs.put(blob)
    }

    pub fn paste_stack(&mut self, stack: &[StackEntry], blobs: &Blobs) {
        let adopted = stack.iter().map(|e| self.adopt(e.clone())).collect();
        self.rec.stack = adopted;
        self.rec.blobs.merge(blobs);
    }

    pub fn merge_blobs(&mut self, blobs: &Blobs) {
        self.rec.blobs.merge(blobs);
    }

    pub fn keep_bakes_that_still_hold(
        &mut self,
        baked_in: &EditRecord,
        host: &crate::host::HostData,
        kept_across_restores: impl Fn(&Instance) -> bool,
    ) {
        let mut kept = false;
        self.rec.walk_mut(|inst, _| {
            let Some(baked) = baked_in.find(inst.id()).filter(|b| kept_across_restores(b)) else {
                return ControlFlow::<()>::Continue(());
            };
            let holds = baked
                .bake_read()
                .is_some_and(|read| read.still_hold_for(inst.params(), host));
            if holds && baked.bake_read() != inst.bake_read() {
                let fields = inst.fields_mut();
                for (key, value) in baked
                    .params()
                    .iter()
                    .filter(|(_, v)| matches!(v, crate::params::ParamValue::Blob(_)))
                {
                    fields.params.insert(key, value.clone());
                }
                fields.bake_read = baked.bake_read().cloned();
                kept = true;
            }
            ControlFlow::Continue(())
        });
        if kept {
            self.rec.blobs.merge(&baked_in.blobs);
        }
    }

    pub fn find_mut(&mut self, id: InstanceId) -> Option<&mut Instance> {
        self.rec.find_mut(id)
    }

    pub fn find_mask_stack_mut(&mut self, id: InstanceId) -> Option<&mut MaskStack> {
        self.rec.find_mask_stack_mut(id)
    }

    pub fn walk_mut<'a, B>(
        &'a mut self,
        visit: impl FnMut(&'a mut Instance, Role) -> ControlFlow<B>,
    ) -> Option<B> {
        self.rec.walk_mut(visit)
    }

    pub fn raw_mut(&mut self) -> Option<&mut RawBlock> {
        self.rec.raw.as_mut()
    }

    pub fn set_raw(&mut self, raw: Option<RawBlock>) {
        self.rec.raw = raw;
    }

    pub fn commit(&mut self, candidate: EditRecord) {
        assert_eq!(
            candidate.source, self.rec.source,
            "a candidate is a copy of the record it is committed to"
        );
        assert!(
            candidate.next_id >= self.rec.next_id,
            "a candidate copied from this record minted no fewer ids than it"
        );
        *self.rec = candidate;
    }

    pub fn set_stack(&mut self, stack: Vec<StackEntry>) {
        self.rec.stack = stack;
    }

    #[cfg(feature = "test-util")]
    pub fn set_entries(&mut self, place: Place, entries: Vec<StackEntry>) -> bool {
        self.entries_mut(place)
            .map(|level| *level = entries)
            .is_some()
    }

    pub fn insert(&mut self, place: Place, at: usize, entry: StackEntry) -> bool {
        self.entries_mut(place)
            .map(|level| level.insert(at, entry))
            .is_some()
    }

    pub fn push(&mut self, place: Place, entry: StackEntry) -> bool {
        self.entries_mut(place)
            .map(|level| level.push(entry))
            .is_some()
    }

    pub fn remove(&mut self, place: Place, at: usize) -> Option<StackEntry> {
        let level = self.entries_mut(place)?;
        (at < level.len()).then(|| level.remove(at))
    }

    pub fn take(&mut self, id: InstanceId) -> Option<StackEntry> {
        walk::take_entry(&mut self.rec.stack, id)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&StackEntry) -> bool) {
        walk::retain_entries(&mut self.rec.stack, &mut |e| keep(e));
    }

    pub fn move_entry(&mut self, id: InstanceId, place: Place, at: usize) -> bool {
        let Some(entry) = self.take(id) else {
            return false;
        };
        let at = at.min(self.entries_at(place).len());
        self.insert(place, at, entry)
    }

    pub fn set_baked(
        &mut self,
        def: &ToolDef,
        inst: InstanceId,
        asked: Vec<(ParamPath, ParamValue)>,
        baked: Recorded<Vec<(String, Blob)>>,
    ) -> Result<bool, crate::params::ParamError> {
        self.rec.write_baked(def, inst, asked, baked)
    }

    fn entries_mut(&mut self, place: Place) -> Option<&mut Vec<StackEntry>> {
        match place {
            Place::Stack => Some(&mut self.rec.stack),
            Place::Mask(id) => self.rec.find_mask_stack_mut(id).map(|m| &mut m.entries),
        }
    }
}

fn check_instance_ids(
    raw: Option<&RawBlock>,
    stack: &[StackEntry],
    next_id: u64,
) -> Result<(), IdError> {
    let mut seen = std::collections::HashSet::new();
    let bad = walk_raw_then_stack(raw, stack, |n, _| {
        let id = n.id();
        if id.0 >= next_id {
            ControlFlow::Break(IdError::NotBelowNext { id, next_id })
        } else if !seen.insert(id) {
            ControlFlow::Break(IdError::Duplicate(id))
        } else {
            ControlFlow::Continue(())
        }
    });
    bad.map_or(Ok(()), Err)
}

fn collect_blob_refs<'a>(node: Node<'a>, used: &mut BTreeSet<&'a BlobRef>) {
    for v in node
        .instance()
        .into_iter()
        .flat_map(|i| i.params().values())
    {
        v.for_each_blob_ref(&mut |r| {
            used.insert(r);
        });
    }
}

#[cfg(test)]
mod blob_tests {
    use super::*;
    use crate::host::{HostData, Ml, MlMask, MlRequest, MlSetting, MlSettingValue, MlSettings};
    use crate::params::ParamValue;
    use crate::tool::{HostValuesRead, ParamReads};

    fn mask(v: f32) -> Blob {
        Blob {
            width: 1,
            height: 1,
            channels: 1,
            data: crate::tool::BlobData::F32(vec![v]),
        }
    }

    fn baking_tool() -> ToolDef {
        let manifest = crate::package::in_this_package_format(
            r#"
id = "t"
version = 1
name = "Baked"
icon = "icon.svg"
output = "mask"

[[params]]
key = "bitmap"
label = "Bitmap"
kind = "blob"

[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.5, min = 0.0, max = 1.0, unit = "plain" } }

[kind]
type = "pixel"
wgsl = "main.wgsl"
"#,
        );
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "main.wgsl" => Some(b"fn main() {}\n".to_vec()),
            _ => None,
        })
        .expect("a minimal baking tool")
    }

    fn no_tools() -> Registry {
        Registry::new(crate::registry::DeviceLimits::DESKTOP)
    }

    fn record_with_a_tool() -> (EditRecord, InstanceId) {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("blobs".into()),
            content_hash: 0,
        });
        let tool = rec.instance(&baking_tool());
        let id = tool.id();
        rec.stack.push(StackEntry::Tool(tool));
        (rec, id)
    }

    #[test]
    fn a_snapshot_keeps_the_edit_and_its_blobs_until_it_is_deleted() {
        let (mut rec, id) = record_with_a_tool();
        let baked = Recorded::new(
            vec![("bitmap".into(), mask(0.5))],
            ParamReads::Everything,
            HostValuesRead::default(),
        );
        let def = baking_tool();
        rec.write_baked(&def, id, Vec::new(), baked).unwrap();
        let before = rec.clone();
        let then = rec.edit(&no_tools(), |rec| {
            rec.take_snapshot("Snapshot 1".into(), UnixSeconds(1_700_000_000))
        });
        assert!(rec.draws_the_same_as(&before));
        assert_ne!(rec, before, "the photo has something new to save");

        rec.edit(&no_tools(), |rec| rec.retain(|_| false));
        assert!(rec.stack().is_empty());
        assert_eq!(rec.blobs(), before.blobs(), "the snapshot still needs them");
        let mut rec = reopened(&rec);
        let kept = rec.snapshot(then).expect("it is saved with the photo");
        assert_eq!(kept.name(), "Snapshot 1");
        assert_eq!(kept.taken_at(), UnixSeconds(1_700_000_000));
        assert!(!kept.is_what_the_photo_shows(&rec));

        assert!(rec.edit(&no_tools(), |rec| rec.go_back_to_snapshot(then)));
        assert!(rec.draws_the_same_as(&before));
        assert!(rec.snapshot(then).unwrap().is_what_the_photo_shows(&rec));

        rec.edit(&no_tools(), |rec| {
            rec.retain(|_| false);
            rec.delete_snapshot(then);
        });
        assert!(rec.blobs().is_empty());
    }

    #[test]
    fn a_saved_snapshot_with_an_id_the_record_never_gave_is_refused() {
        let (mut rec, _) = record_with_a_tool();
        rec.edit(&no_tools(), |rec| {
            rec.take_snapshot("Snapshot 1".into(), UnixSeconds(0))
        });
        let mut json = serde_json::to_value(&rec).unwrap();
        json["snapshots"][0]["stack"][0]["Tool"]["id"] = 900.into();
        let opened = SavedRecord::from_value(json).into_current(&no_tools());
        assert!(opened.is_err());
    }

    #[test]
    fn a_saved_snapshot_has_an_id_of_its_own_that_the_record_gave() {
        let (mut rec, _) = record_with_a_tool();
        let [first, second] = rec.edit(&no_tools(), |rec| {
            ["Snapshot 1", "Snapshot 2"].map(|name| rec.take_snapshot(name.into(), UnixSeconds(0)))
        });
        let saved = serde_json::to_value(&rec).unwrap();
        let opened_with_the_second_named = |id: u64| {
            let mut json = saved.clone();
            json["snapshots"][1]["id"] = id.into();
            SavedRecord::from_value(json).into_current(&no_tools())
        };
        assert!(opened_with_the_second_named(second.number()).is_ok());
        assert!(matches!(
            opened_with_the_second_named(first.number()),
            Err(RecordError::Ids(IdError::DuplicateSnapshot(id))) if id == first
        ));
        let next = rec.next_id;
        assert!(matches!(
            opened_with_the_second_named(next),
            Err(RecordError::Ids(IdError::SnapshotNotBelowNext { next_id, .. })) if next_id == next
        ));
    }

    #[test]
    fn a_rebake_drops_the_blob_the_previous_bake_left() {
        let (mut rec, id) = record_with_a_tool();
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("bitmap".into(), mask(0.25))]),
            )
            .unwrap()
        });
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("bitmap".into(), mask(0.75))]),
            )
            .unwrap()
        });
        let now = mask(0.75).content_ref();
        assert_eq!(
            rec.blobs().iter().map(|(r, _)| r).collect::<Vec<_>>(),
            [&now]
        );
        assert_eq!(
            rec.find(id).unwrap().params().at(param_path!("bitmap")),
            Some(&ParamValue::Blob(Some(now)))
        );
    }

    #[test]
    fn a_bake_the_record_refuses_writes_none_of_the_values_it_asked_for() {
        let (mut rec, id) = record_with_a_tool();
        let before = rec.clone();
        let asked = vec![(param_path!("bitmap").clone(), ParamValue::Blob(None))];
        let refused = rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                asked,
                Recorded::reading_everything(vec![("no_such_param".into(), mask(0.5))]),
            )
        });
        assert!(refused.is_err());
        assert_eq!(
            rec, before,
            "neither the asked value nor any blob was written"
        );
    }

    #[test]
    fn a_bake_that_lands_on_an_instance_its_new_tool_could_not_migrate_is_refused() {
        let mut rec = EditRecord::new(SourceRef {
            id: SourceId("unmigrated".into()),
            content_hash: 0,
        });
        let id = rec.alloc_id();
        let unmigrated = Instance::for_test(id, ToolId::new("t"));
        rec.stack.push(StackEntry::Tool(unmigrated));
        let before = rec.clone();
        let asked = vec![(param_path!("bitmap").clone(), ParamValue::Blob(None))];
        let baked = Recorded::reading_everything(vec![("bitmap".into(), mask(0.5))]);
        let refused = rec.write_baked(&baking_tool(), id, asked, baked);
        assert!(matches!(
            refused,
            Err(crate::params::ParamError::UnknownPath(path)) if path == "bitmap"
        ));
        assert_eq!(rec, before);
    }

    fn amount_of(rec: &mut EditRecord, id: InstanceId, amount: f32) {
        rec.edit(&no_tools(), |rec| {
            rec.find_mut(id)
                .unwrap()
                .fields_mut()
                .params
                .set("amount", amount)
        });
    }

    fn reopened(rec: &EditRecord) -> EditRecord {
        let json = serde_json::to_value(rec).unwrap();
        SavedRecord::from_value(json)
            .into_current(&Registry::new(crate::registry::DeviceLimits::DESKTOP))
            .unwrap()
    }

    #[test]
    fn a_bake_saves_the_values_it_read_and_reopens_stale_after_one_of_them_changes() {
        let (mut rec, id) = record_with_a_tool();
        amount_of(&mut rec, id, 0.25);
        let reads = ParamReads::Paths(vec![param_path!("amount").clone()]);
        let baked = Recorded::new(
            vec![("bitmap".into(), mask(0.5))],
            reads,
            HostValuesRead::default(),
        );
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(&baking_tool(), id, Vec::new(), baked)
                .unwrap()
        });
        let mut rec = reopened(&rec);
        let inst = rec.find(id).unwrap();
        let read = inst
            .bake_read()
            .cloned()
            .expect("the bake's reads were saved");
        let host = HostData::default();
        assert!(read.still_hold_for(inst.params(), &host));
        amount_of(&mut rec, id, 0.75);
        assert!(
            !read.still_hold_for(rec.find(id).unwrap().params(), &host),
            "the bake read the amount that changed"
        );
    }

    struct SettingsOnly(MlSettings);

    impl Ml for SettingsOnly {
        fn models(&self, _: crate::host::MlKind) -> Vec<crate::host::ModelId> {
            Vec::new()
        }

        fn settings(&self) -> &MlSettings {
            &self.0
        }

        fn choose(
            &self,
            _: &MlRequest,
            _: crate::geom::Size,
        ) -> Result<crate::host::MlChoice, String> {
            Err("this host only has settings".into())
        }

        fn run(
            &self,
            _: &crate::host::MlChoice,
            _: &MlRequest,
            _: &crate::tool::CpuImage,
            _: &crate::color::WorkingSpace,
        ) -> Result<MlMask, String> {
            Err("this host only has settings".into())
        }

        fn input_size(&self, _: &MlRequest, _: crate::geom::Size) -> Option<u32> {
            None
        }
    }

    fn host_with(settings: MlSettings) -> HostData {
        HostData::default().with_ml(Some(std::sync::Arc::new(SettingsOnly(settings))))
    }

    #[test]
    fn a_bake_that_read_a_host_setting_reopens_stale_after_that_setting_changes_and_no_other() {
        let (mut rec, id) = record_with_a_tool();
        let mut host = HostValuesRead::default();
        host.note(MlSetting::SecondPass, MlSettingValue::Flag(true));
        let baked = Recorded::new(
            vec![("bitmap".into(), mask(0.5))],
            ParamReads::Paths(Vec::new()),
            host,
        );
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(&baking_tool(), id, Vec::new(), baked)
                .unwrap()
        });
        let rec = reopened(&rec);
        let inst = rec.find(id).unwrap();
        let read = inst
            .bake_read()
            .cloned()
            .expect("the bake's reads were saved");
        let as_baked = MlSettings {
            second_pass: true,
            ..MlSettings::default()
        };
        assert!(read.still_hold_for(inst.params(), &host_with(as_baked.clone())));
        let other_setting = MlSettings {
            matting_model: Some("modnet".into()),
            ..as_baked
        };
        assert!(
            read.still_hold_for(inst.params(), &host_with(other_setting)),
            "the bake never read the matting model"
        );
        assert!(
            !read.still_hold_for(inst.params(), &host_with(MlSettings::default())),
            "the bake read the second pass setting that changed"
        );
    }

    #[test]
    fn a_rebake_replaces_the_values_the_previous_bake_read() {
        let (mut rec, id) = record_with_a_tool();
        amount_of(&mut rec, id, 0.25);
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("bitmap".into(), mask(0.25))]),
            )
            .unwrap()
        });
        amount_of(&mut rec, id, 0.75);
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("bitmap".into(), mask(0.75))]),
            )
            .unwrap()
        });
        let inst = rec.find(id).unwrap();
        let expected =
            crate::tool::ValuesABakeRead::of(&Recorded::reading_everything(()), inst.params());
        assert_eq!(
            inst.bake_read(),
            Some(&expected),
            "one entry per bake, from the latest one"
        );
    }

    #[test]
    fn cloning_a_record_shares_its_blob_pixels() {
        let (mut rec, id) = record_with_a_tool();
        rec.edit(&no_tools(), |rec| {
            rec.set_baked(
                &baking_tool(),
                id,
                Vec::new(),
                Recorded::reading_everything(vec![("bitmap".into(), mask(0.5))]),
            )
            .unwrap()
        });
        let copy = rec.clone();
        let (r, _) = rec.blobs().iter().next().unwrap();
        assert!(rec.blobs().shares_pixels_with(copy.blobs(), r));
    }
}

#[cfg(test)]
mod held_value_tests {
    use super::*;
    #[cfg(debug_assertions)]
    use crate::cost::{Cost, paid_by_this_thread};
    use crate::geom::Pt;
    #[cfg(debug_assertions)]
    use crate::params::StrokeEdit;
    use crate::params::{ParamValue, Stroke, StrokePoint};

    const HELD_STROKES: usize = 50;

    fn tool_with_two_amounts_and_strokes() -> ToolDef {
        let manifest = crate::package::in_this_package_format(
            r#"
id = "t"
version = 1
name = "Held"
icon = "icon.svg"
output = "mask"

[[params]]
key = "amount"
label = "Amount"
kind = { float = { default = 0.5, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "size"
label = "Size"
kind = { float = { default = 0.5, min = 0.0, max = 1.0, unit = "plain" } }

[[params]]
key = "strokes"
label = "Strokes"
kind = "strokes"

[kind]
type = "pixel"
wgsl = "main.wgsl"
"#,
        );
        ToolDef::from_files(&|name| match name {
            "tool.toml" => Some(manifest.as_bytes().to_vec()),
            "icon.svg" => Some(b"<svg/>".to_vec()),
            "main.wgsl" => Some(b"fn main() {}\n".to_vec()),
            _ => None,
        })
        .expect("a tool with two amounts and strokes")
    }

    fn stroke(x: f32) -> Stroke {
        Stroke {
            points: vec![StrokePoint {
                at: Pt::new(x, 0.0),
                pressure: 1.0,
            }],
            radius: 1.0,
            hardness: 1.0,
            flow: 1.0,
            erase: false,
        }
    }

    fn holding_an_out_of_range_amount(def: &ToolDef) -> Instance {
        let mut fresh = Instance::for_test(InstanceId(1), def.id.clone());
        fresh
            .set_params(def, def.default_params())
            .expect("defaults pass the schema");
        fresh.with_saved_params(|p| {
            p.set("amount", 7.0f32);
            p.set(
                "strokes",
                (0..HELD_STROKES)
                    .map(|i| stroke(i as f32))
                    .collect::<Vec<_>>(),
            );
        })
    }

    fn size_of(inst: &Instance) -> Option<f32> {
        inst.params().at_as(&ParamPath::key("size"))
    }

    #[test]
    fn a_held_out_of_range_value_does_not_refuse_a_change_to_another_param() {
        let def = tool_with_two_amounts_and_strokes();
        let mut inst = holding_an_out_of_range_amount(&def);
        inst.write_param(&def, &ParamPath::key("size"), 0.25f32)
            .unwrap();
        inst.change_params(&def, |p| {
            def.params
                .write_computed_value(p, &ParamPath::key("size"), ParamValue::Float(0.75))
        })
        .unwrap();
        assert_eq!(size_of(&inst), Some(0.75));
        let mut moved = inst.params().clone();
        def.params
            .write_computed_value(&mut moved, &ParamPath::key("size"), ParamValue::Float(0.5))
            .unwrap();
        inst.set_params(&def, moved.clone()).unwrap();
        assert_eq!(
            inst.with_params(&def, moved).map(|i| size_of(&i)),
            Ok(Some(0.5))
        );
        assert_eq!(
            inst.params().at_as::<f32>(&ParamPath::key("amount")),
            Some(7.0),
            "the held value stays as loaded"
        );
    }

    #[test]
    fn a_change_may_not_drop_a_declared_param() {
        let def = tool_with_two_amounts_and_strokes();
        let mut inst = holding_an_out_of_range_amount(&def);
        let mut without_size = inst.params().clone();
        without_size.remove(&ParamPath::key("size"));
        assert_eq!(
            inst.set_params(&def, without_size),
            Err(ParamError::MissingField {
                path: "size".into()
            })
        );
    }

    #[test]
    fn what_a_bake_read_still_holds_after_a_missing_param_took_its_default() {
        use crate::tool::ParamReads;
        let def = tool_with_two_amounts_and_strokes();
        let read = |inst: &Instance| {
            let paths = ["size", "amount"].map(ParamPath::key).to_vec();
            let reads = Recorded::new((), ParamReads::Paths(paths), Default::default());
            crate::tool::ValuesABakeRead::of(&reads, inst.params())
        };
        let without_size =
            Instance::for_test(InstanceId(1), def.id.clone()).with_saved_params(|p| {
                p.set("amount", 0.25f32);
                p.set("strokes", Vec::<Stroke>::new());
            });
        let mut baked = without_size.clone();
        baked.fields_mut().bake_read = Some(read(&without_size));
        baked.admit_params(&def);
        assert_eq!(size_of(&baked), Some(0.5));
        let holds = |inst: &Instance| {
            let host = crate::host::HostData::default();
            (inst.bake_read().unwrap()).still_hold_for(inst.params(), &host)
        };
        assert!(holds(&baked), "the bake saw the same default");
        baked
            .write_param(&def, &ParamPath::key("size"), 0.75f32)
            .unwrap();
        assert!(!holds(&baked), "the size changed since");
    }

    #[test]
    fn a_change_that_writes_an_out_of_range_value_is_still_refused() {
        let def = tool_with_two_amounts_and_strokes();
        let mut inst = holding_an_out_of_range_amount(&def);
        let mut out_of_range = inst.params().clone();
        out_of_range.set("size", 3.0f32);
        assert!(matches!(
            inst.set_params(&def, out_of_range),
            Err(ParamError::OutOfRange { .. })
        ));
        let mut another_held = inst.params().clone();
        another_held.set("amount", 8.0f32);
        assert!(
            matches!(
                inst.set_params(&def, another_held),
                Err(ParamError::OutOfRange { .. })
            ),
            "a new out-of-range value is a change"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn comparing_two_snapshots_of_a_layer_compares_only_the_strokes_they_do_not_share() {
        const STROKES: usize = 200;
        let def = tool_with_two_amounts_and_strokes();
        let mut fresh = Instance::for_test(InstanceId(1), def.id.clone());
        fresh
            .set_params(&def, def.default_params())
            .expect("defaults pass the schema");
        let before = fresh.with_saved_params(|p| {
            p.set(
                "strokes",
                (0..STROKES).map(|i| stroke(i as f32)).collect::<Vec<_>>(),
            )
        });
        let mut after = before.clone();
        let point = StrokePoint {
            at: Pt::new(0.6, 0.0),
            pressure: 1.0,
        };
        after
            .change_params(&def, |p| {
                def.params
                    .edit_strokes(p, "strokes", StrokeEdit::AddPoint(point))
            })
            .unwrap();
        let compared = paid_by_this_thread(Cost::StrokeContentCompared);
        assert_ne!(before, after);
        assert_eq!(
            paid_by_this_thread(Cost::StrokeContentCompared) - compared,
            1,
            "only the last stroke differs in pointer, so only it is compared"
        );
    }

    #[cfg(debug_assertions)]
    #[test]
    fn a_brush_flush_on_a_layer_with_many_strokes_checks_and_copies_only_the_live_stroke() {
        let def = tool_with_two_amounts_and_strokes();
        let mut inst = holding_an_out_of_range_amount(&def);
        inst.change_params(&def, |p| {
            def.params
                .edit_strokes(p, "strokes", StrokeEdit::Begin(stroke(0.5)))
        })
        .unwrap();
        let held_by_a_render = inst.clone();
        let (checked, copied) = (
            paid_by_this_thread(Cost::StrokeChecked),
            paid_by_this_thread(Cost::StrokeCopiedOnWrite),
        );
        let point = StrokePoint {
            at: Pt::new(0.6, 0.0),
            pressure: 1.0,
        };
        inst.change_params(&def, |p| {
            def.params
                .edit_strokes(p, "strokes", StrokeEdit::AddPoint(point))
        })
        .unwrap();
        assert_eq!(
            paid_by_this_thread(Cost::StrokeChecked) - checked,
            1,
            "only the live stroke is checked"
        );
        assert_eq!(
            paid_by_this_thread(Cost::StrokeCopiedOnWrite) - copied,
            1,
            "only the live stroke is copied"
        );
        drop(held_by_a_render);
    }
}
