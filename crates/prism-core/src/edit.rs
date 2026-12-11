use crate::color::{OutputTarget, WorkingSpace};
use crate::params::{BlobBinding, BlobRef, ParamPath, ParamValue, Params};
use crate::registry::Registry;
use crate::tool::{Blob, LoadedBlob, Recorded, SavedBlob, ToolDef, ToolId};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::ControlFlow;

mod blobs;
mod format;
mod walk;
pub use blobs::{BlobContent, Blobs};
pub use format::{FIRST_FORMAT_VERSION, FORMAT_VERSION, RecordError, SavedRecord};
pub use walk::{
    Node, Role, Slot, index_holding, index_holding_mask, index_of_entry, level_holding_mut, retain_entries,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bake_read: Option<crate::tool::ValuesABakeRead>,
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
            bake_read: None,
        }
    }

    pub fn is_identity(&self, def: &ToolDef) -> Result<bool, crate::tool::HookFailure> {
        let full_opacity_normal_blend = self.opacity == 1.0 && self.blend == Blend::Normal;
        Ok(full_opacity_normal_blend && def.reports_identity(&self.params)?)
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
    blobs: Blobs,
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
            blobs: BTreeMap<&'a BlobRef, SavedBlob<'a>>,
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
                .map(|(r, blob)| (r, SavedBlob(blob)))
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
            blobs: BTreeMap<BlobRef, LoadedBlob>,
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
            blobs: Blobs::from_saved(blobs.into_iter().map(|(r, LoadedBlob(blob))| (r, blob)).collect()),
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
            blobs: Blobs::default(),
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

    pub fn adopt(&mut self, registry: &Registry, mut entry: StackEntry) -> StackEntry {
        walk::for_each_id_mut(&mut entry, &mut |id| *id = self.alloc_id());
        walk::for_each_instance_mut(&mut entry, &mut |inst| registry.upgrade_instance(inst));
        entry
    }

    pub fn blobs(&self) -> &Blobs {
        &self.blobs
    }

    pub fn restore_blobs(&mut self, blobs: Blobs) {
        self.blobs = blobs;
    }

    pub fn edit<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> T {
        let changed = change(self);
        self.drop_unreferenced_blobs();
        changed
    }

    pub fn paste_stack(&mut self, registry: &Registry, stack: &[StackEntry], blobs: &Blobs) {
        self.edit(|rec| {
            rec.stack = stack.iter().map(|e| rec.adopt(registry, e.clone())).collect();
            rec.blobs.merge(blobs);
        });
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
        self.check_ids()
    }

    fn referenced_blobs(&self) -> BTreeSet<&BlobRef> {
        let mut used = BTreeSet::new();
        self.walk(|n, _| {
            collect_blob_refs(n, &mut used);
            ControlFlow::<()>::Continue(())
        });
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
            bake_read: None,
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
        self.blobs.put(blob)
    }

    pub fn set_baked(
        &mut self,
        def: &ToolDef,
        inst: InstanceId,
        asked: Vec<(ParamPath, ParamValue)>,
        baked: Recorded<Vec<(String, Blob)>>,
    ) -> Result<bool, crate::params::ParamError> {
        self.edit(|rec| rec.write_baked(def, inst, asked, baked))
    }

    fn write_baked(
        &mut self,
        def: &ToolDef,
        inst: InstanceId,
        asked: Vec<(ParamPath, ParamValue)>,
        baked: Recorded<Vec<(String, Blob)>>,
    ) -> Result<bool, crate::params::ParamError> {
        let Recorded { value: blobs, reads, host } = baked;
        let reads = Recorded::new((), reads, host);
        if self.find(inst).is_none() {
            return Ok(false);
        }
        for (path, value) in &asked {
            def.check_param(path, value)?;
        }
        let written: Vec<(ParamPath, ParamValue, Blob)> = blobs
            .into_iter()
            .map(|(key, blob)| {
                let path = ParamPath::key(&key);
                let value = ParamValue::Blob(Some(blob.content_ref()));
                def.check_param(&path, &value).map(|()| (path, value, blob))
            })
            .collect::<Result<_, _>>()?;
        let target = self.find_mut(inst).expect("checked above");
        for (path, value) in asked {
            def.params
                .write_computed_value(&mut target.params, &path, value)
                .expect("each asked value was checked above");
        }
        target.bake_read = Some(crate::tool::ValuesABakeRead::of(&reads, &target.params));
        for (path, value, blob) in written {
            self.put_blob(blob);
            let target = self.find_mut(inst).expect("checked above");
            def.params
                .write_computed_value(&mut target.params, &path, value)
                .expect("each baked value was checked above");
        }
        Ok(true)
    }
}

fn collect_blob_refs<'a>(node: Node<'a>, used: &mut BTreeSet<&'a BlobRef>) {
    for v in node.instance().into_iter().flat_map(|i| i.params.values()) {
        v.for_each_blob_ref(&mut |r| {
            used.insert(r);
        });
    }
}

#[cfg(test)]
mod blob_tests {
    use super::*;
    use crate::params::ParamValue;
    use crate::host::{HostData, Ml, MlMask, MlRequest, MlSetting, MlSettingValue, MlSettings};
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
        let manifest = r#"
package = 7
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
        rec.stack.push(StackEntry::Tool(Instance::for_test(id, ToolId::new("t"))));
        (rec, id)
    }

    #[test]
    fn a_rebake_drops_the_blob_the_previous_bake_left() {
        let (mut rec, id) = record_with_a_tool();
        rec.set_baked(&baking_tool(), id, Vec::new(), Recorded::reading_everything(vec![("bitmap".into(), mask(0.25))])).unwrap();
        rec.set_baked(&baking_tool(), id, Vec::new(), Recorded::reading_everything(vec![("bitmap".into(), mask(0.75))])).unwrap();
        let now = mask(0.75).content_ref();
        assert_eq!(rec.blobs().iter().map(|(r, _)| r).collect::<Vec<_>>(), [&now]);
        assert_eq!(
            rec.find(id).unwrap().params.at(param_path!("bitmap")),
            Some(&ParamValue::Blob(Some(now)))
        );
    }

    #[test]
    fn a_bake_the_record_refuses_writes_none_of_the_values_it_asked_for() {
        let (mut rec, id) = record_with_a_tool();
        let before = rec.clone();
        let asked = vec![(param_path!("bitmap").clone(), ParamValue::Blob(None))];
        let refused = rec.set_baked(&baking_tool(), id, asked, Recorded::reading_everything(vec![("no_such_param".into(), mask(0.5))]));
        assert!(refused.is_err());
        assert_eq!(rec, before, "neither the asked value nor any blob was written");
    }

    fn amount_of(rec: &mut EditRecord, id: InstanceId, amount: f32) {
        rec.find_mut(id).unwrap().params.set("amount", amount);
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
        let baked = Recorded::new(vec![("bitmap".into(), mask(0.5))], reads, HostValuesRead::default());
        rec.set_baked(&baking_tool(), id, Vec::new(), baked).unwrap();
        let mut rec = reopened(&rec);
        let inst = rec.find(id).unwrap();
        let read = inst.bake_read.clone().expect("the bake's reads were saved");
        let host = HostData::default();
        assert!(read.still_hold_for(&inst.params, &host));
        amount_of(&mut rec, id, 0.75);
        assert!(!read.still_hold_for(&rec.find(id).unwrap().params, &host), "the bake read the amount that changed");
    }

    struct SettingsOnly(MlSettings);

    impl Ml for SettingsOnly {
        fn models(&self, _: crate::host::MlKind) -> Vec<String> {
            Vec::new()
        }

        fn settings(&self) -> &MlSettings {
            &self.0
        }

        fn run(&self, _: &MlRequest, _: &crate::tool::CpuImage, _: &crate::color::WorkingSpace) -> Result<MlMask, String> {
            Err("this host only has settings".into())
        }

        fn input_size(&self, _: &MlRequest) -> Option<u32> {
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
        let baked = Recorded::new(vec![("bitmap".into(), mask(0.5))], ParamReads::Paths(Vec::new()), host);
        rec.set_baked(&baking_tool(), id, Vec::new(), baked).unwrap();
        let rec = reopened(&rec);
        let inst = rec.find(id).unwrap();
        let read = inst.bake_read.clone().expect("the bake's reads were saved");
        let as_baked = MlSettings { second_pass: true, ..MlSettings::default() };
        assert!(read.still_hold_for(&inst.params, &host_with(as_baked.clone())));
        let other_setting = MlSettings { matting_model: Some("modnet".into()), ..as_baked };
        assert!(read.still_hold_for(&inst.params, &host_with(other_setting)), "the bake never read the matting model");
        assert!(
            !read.still_hold_for(&inst.params, &host_with(MlSettings::default())),
            "the bake read the second pass setting that changed"
        );
    }

    #[test]
    fn a_rebake_replaces_the_values_the_previous_bake_read() {
        let (mut rec, id) = record_with_a_tool();
        amount_of(&mut rec, id, 0.25);
        rec.set_baked(&baking_tool(), id, Vec::new(), Recorded::reading_everything(vec![("bitmap".into(), mask(0.25))])).unwrap();
        amount_of(&mut rec, id, 0.75);
        rec.set_baked(&baking_tool(), id, Vec::new(), Recorded::reading_everything(vec![("bitmap".into(), mask(0.75))])).unwrap();
        let inst = rec.find(id).unwrap();
        let expected = crate::tool::ValuesABakeRead::of(&Recorded::reading_everything(()), &inst.params);
        assert_eq!(inst.bake_read.as_ref(), Some(&expected), "one entry per bake, from the latest one");
    }

    #[test]
    fn cloning_a_record_shares_its_blob_pixels() {
        let (mut rec, id) = record_with_a_tool();
        rec.set_baked(&baking_tool(), id, Vec::new(), Recorded::reading_everything(vec![("bitmap".into(), mask(0.5))])).unwrap();
        let copy = rec.clone();
        let (r, _) = rec.blobs().iter().next().unwrap();
        assert!(rec.blobs().shares_pixels_with(copy.blobs(), r));
    }
}
