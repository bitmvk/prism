use super::{EditRecord, IdError};
use crate::params::ParamKind;
use crate::registry::Registry;
use crate::tool::{LoadedBlob, ToolId};
use serde_json::Value;
use std::collections::BTreeMap;

type Migration = fn(&mut Value, &Registry) -> Result<(), String>;

pub const FIRST_FORMAT_VERSION: u32 = 1;

const MIGRATIONS: [Migration; 8] = [
    fields_added_with_serde_defaults,
    fields_added_with_serde_defaults,
    enums_saved_by_option_key,
    luts_saved_as_blobs,
    blobs_keyed_by_a_fixed_hash,
    bakes_saved_with_the_values_they_read,
    flat_bake_reads_from_dev_builds_nested_under_params,
    builtin_tools_renamed_with_their_namespace,
];

pub const FORMAT_VERSION: u32 = FIRST_FORMAT_VERSION + MIGRATIONS.len() as u32;

const VERSION_FIELD: &str = "format_version";

fn fields_added_with_serde_defaults(_: &mut Value, _: &Registry) -> Result<(), String> {
    Ok(())
}

fn enums_saved_by_option_key(json: &mut Value, registry: &Registry) -> Result<(), String> {
    for_each_saved_instance(json, &mut |inst| {
        let tool = inst
            .get("tool")
            .and_then(Value::as_str)
            .map(ToolId::from_saved);
        let def = tool.and_then(|t| registry.tool(&t));
        let Some(params) = inst.get_mut("params").and_then(Value::as_object_mut) else {
            return;
        };
        for (key, value) in params {
            let kind = def
                .and_then(|d| d.params.iter().find(|s| s.key == *key))
                .map(|s| &s.kind);
            enum_index_to_key(kind, value);
        }
    });
    Ok(())
}

fn enum_index_to_key(kind: Option<&ParamKind>, value: &mut Value) {
    let Some((tag, inner)) = value.as_object_mut().and_then(|o| o.iter_mut().next()) else {
        return;
    };
    match (tag.as_str(), kind) {
        ("enum", kind) => {
            let Some(index) = inner.as_u64() else {
                return;
            };
            let key = match kind {
                Some(ParamKind::Enum { options, .. }) => {
                    options.get(index as usize).map(|o| o.key.as_str())
                }
                _ => None,
            };
            *value = match key {
                Some(key) => serde_json::json!({ "enum": key }),
                None => index_the_schema_cannot_name(index),
            };
        }
        ("struct", Some(ParamKind::Struct { fields })) => {
            for (key, field) in inner.as_object_mut().into_iter().flatten() {
                enum_index_to_key(
                    fields.iter().find(|f| f.key == *key).map(|f| &f.kind),
                    field,
                );
            }
        }
        ("struct", _) => {
            for field in inner
                .as_object_mut()
                .into_iter()
                .flat_map(|o| o.values_mut())
            {
                enum_index_to_key(None, field);
            }
        }
        ("list", kind) => {
            let item = match kind {
                Some(ParamKind::List { item, .. }) => Some(&**item),
                _ => None,
            };
            for v in inner.as_array_mut().into_iter().flatten() {
                enum_index_to_key(item, v);
            }
        }
        _ => {}
    }
}

fn luts_saved_as_blobs(json: &mut Value, _: &Registry) -> Result<(), String> {
    for_each_saved_instance(json, &mut |inst| {
        for value in inst
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .into_iter()
            .flat_map(|p| p.values_mut())
        {
            lut_tag_to_blob(value);
        }
    });
    Ok(())
}

const SAVED_LUT_TAG: &str = "lut3d";

fn lut_tag_to_blob(value: &mut Value) {
    let Some(tagged) = value.as_object_mut().filter(|o| o.len() == 1) else {
        return;
    };
    if let Some(blob) = tagged.remove(SAVED_LUT_TAG) {
        tagged.insert("blob".into(), blob);
        return;
    }
    let Some((tag, inner)) = tagged.iter_mut().next() else {
        return;
    };
    match tag.as_str() {
        "struct" => inner
            .as_object_mut()
            .into_iter()
            .flat_map(|o| o.values_mut())
            .for_each(lut_tag_to_blob),
        "list" => inner
            .as_array_mut()
            .into_iter()
            .flatten()
            .for_each(lut_tag_to_blob),
        _ => {}
    }
}

fn blobs_keyed_by_a_fixed_hash(json: &mut Value, _: &Registry) -> Result<(), String> {
    let Some(saved) = json.get_mut("blobs").and_then(Value::as_object_mut) else {
        return Ok(());
    };
    let mut renamed = BTreeMap::new();
    for (old, blob) in std::mem::take(saved) {
        let LoadedBlob(parsed) =
            serde_json::from_value(blob.clone()).map_err(|e| format!("blob `{old}`: {e}"))?;
        let new = parsed.content_ref().0;
        saved.insert(new.clone(), blob);
        renamed.insert(old, new);
    }
    for_each_saved_instance(json, &mut |inst| {
        for value in inst
            .get_mut("params")
            .and_then(Value::as_object_mut)
            .into_iter()
            .flat_map(|p| p.values_mut())
        {
            rename_blob_refs(value, &renamed);
        }
    });
    Ok(())
}

fn bakes_saved_with_the_values_they_read(json: &mut Value, _: &Registry) -> Result<(), String> {
    for_each_saved_instance(json, &mut |inst| {
        let Some(params) = inst.get("params").and_then(Value::as_object) else {
            return;
        };
        let (blobs, values): (Vec<_>, Vec<_>) =
            params.iter().partition(|(_, v)| saved_blob(v).is_some());
        if blobs
            .iter()
            .any(|(_, v)| saved_blob(v).is_some_and(|r| !r.is_null()))
        {
            let read: serde_json::Map<String, Value> = values
                .into_iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            inst["bake_read"] = serde_json::json!({ "params": read });
        }
    });
    Ok(())
}

const BAKE_READ_SECTIONS: [&str; 2] = ["params", "host"];

fn flat_bake_reads_from_dev_builds_nested_under_params(
    json: &mut Value,
    _: &Registry,
) -> Result<(), String> {
    for_each_saved_instance(json, &mut |inst| {
        let Some(read) = inst.get_mut("bake_read").and_then(Value::as_object_mut) else {
            return;
        };
        let already_nested = read.contains_key(BAKE_READ_SECTIONS[0])
            && read
                .keys()
                .all(|k| BAKE_READ_SECTIONS.contains(&k.as_str()));
        if !already_nested {
            let flat = std::mem::take(read);
            read.insert(BAKE_READ_SECTIONS[0].into(), Value::Object(flat));
        }
    });
    Ok(())
}

fn builtin_tools_renamed_with_their_namespace(
    json: &mut Value,
    _: &Registry,
) -> Result<(), String> {
    for_each_saved_instance(json, &mut |inst| {
        let renamed = (inst.get("tool"))
            .and_then(Value::as_str)
            .map(ToolId::from_saved);
        if let Some(ToolId(id)) = renamed {
            inst["tool"] = Value::String(id);
        }
    });
    Ok(())
}

fn saved_blob(value: &Value) -> Option<&Value> {
    value
        .as_object()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.get("blob"))
}

fn rename_blob_refs(value: &mut Value, renamed: &BTreeMap<String, String>) {
    let Some((tag, inner)) = value
        .as_object_mut()
        .filter(|o| o.len() == 1)
        .and_then(|o| o.iter_mut().next())
    else {
        return;
    };
    match tag.as_str() {
        "blob" => {
            if let Some(new) = inner.as_str().and_then(|old| renamed.get(old)) {
                *inner = Value::String(new.clone());
            }
        }
        "struct" => inner
            .as_object_mut()
            .into_iter()
            .flat_map(|o| o.values_mut())
            .for_each(|v| rename_blob_refs(v, renamed)),
        "list" => inner
            .as_array_mut()
            .into_iter()
            .flatten()
            .for_each(|v| rename_blob_refs(v, renamed)),
        _ => {}
    }
}

fn index_the_schema_cannot_name(index: u64) -> Value {
    serde_json::json!({ "unresolved_enum_index": index })
}

fn for_each_saved_instance(json: &mut Value, f: &mut impl FnMut(&mut Value)) {
    if let Some(raw) = json.get_mut("raw").filter(|r| !r.is_null()) {
        if let Some(demosaic) = raw.get_mut("demosaic") {
            f(demosaic);
        }
        for t in raw
            .get_mut("tools")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
        {
            f(t);
        }
    }
    if let Some(stack) = json.get_mut("stack") {
        for_each_saved_entry_instance(stack, f);
    }
}

fn for_each_saved_entry_instance(entries: &mut Value, f: &mut impl FnMut(&mut Value)) {
    for entry in entries.as_array_mut().into_iter().flatten() {
        if let Some(inst) = entry.get_mut("Tool") {
            f(inst);
        } else if let Some(masked) = entry.get_mut("Masked") {
            if let Some(mask) = masked.get_mut("mask") {
                for layer in mask
                    .get_mut("layers")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    if let Some(source) = layer.get_mut("source") {
                        f(source);
                    }
                }
                for m in mask
                    .get_mut("modifiers")
                    .and_then(Value::as_array_mut)
                    .into_iter()
                    .flatten()
                {
                    f(m);
                }
            }
            if let Some(entries) = masked.get_mut("entries") {
                for_each_saved_entry_instance(entries, f);
            }
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("edit record: {0}")]
    Json(#[from] serde_json::Error),
    #[error("edit record: {0}")]
    Ids(#[from] IdError),
    #[error("edit record has no `{VERSION_FIELD}`")]
    NoVersion,
    #[error(
        "edit record was saved in format {saved} by a newer app; this one reads up to {FORMAT_VERSION}"
    )]
    NewerFormat { saved: u64 },
    #[error("edit record format {saved} predates format {FIRST_FORMAT_VERSION}")]
    UnknownFormat { saved: u64 },
    #[error("edit record: moving it from format {from} to {} failed: {reason}", from + 1)]
    Migration { from: u32, reason: String },
}

#[derive(Clone, Debug)]
pub struct SavedRecord(Form);

#[derive(Clone, Debug)]
enum Form {
    Current(Box<EditRecord>),
    Json(Value),
}

impl SavedRecord {
    pub fn from_json(bytes: &[u8]) -> Result<Self, serde_json::Error> {
        Ok(Self(Form::Json(serde_json::from_slice(bytes)?)))
    }

    pub fn from_value(json: Value) -> Self {
        Self(Form::Json(json))
    }

    pub fn current(rec: EditRecord) -> Self {
        Self(Form::Current(Box::new(rec)))
    }

    pub(crate) fn into_current(self, registry: &Registry) -> Result<EditRecord, RecordError> {
        let mut json = match self.0 {
            Form::Current(rec) => return Ok(*rec),
            Form::Json(json) => json,
        };
        let saved = json
            .get(VERSION_FIELD)
            .and_then(Value::as_u64)
            .ok_or(RecordError::NoVersion)?;
        if saved > FORMAT_VERSION as u64 {
            return Err(RecordError::NewerFormat { saved });
        }
        if saved < FIRST_FORMAT_VERSION as u64 {
            return Err(RecordError::UnknownFormat { saved });
        }
        let saved = saved as u32;
        for (from, migrate) in (saved..).zip(&MIGRATIONS[(saved - FIRST_FORMAT_VERSION) as usize..])
        {
            migrate(&mut json, registry)
                .map_err(|reason| RecordError::Migration { from, reason })?;
        }
        let mut rec = EditRecord::from_current_format(json)?;
        rec.admit_loaded()?;
        Ok(rec)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit::{SourceId, SourceRef};
    use crate::registry::DeviceLimits;

    fn saved_at(version: u64) -> SavedRecord {
        let rec = EditRecord::new(SourceRef {
            id: SourceId("format".into()),
            content_hash: 0,
        });
        let mut json = serde_json::to_value(&rec).unwrap();
        json[VERSION_FIELD] = version.into();
        SavedRecord::from_value(json)
    }

    fn open(saved: SavedRecord) -> Result<EditRecord, RecordError> {
        saved.into_current(&Registry::new(DeviceLimits::DESKTOP))
    }

    #[test]
    fn every_format_from_the_first_to_the_current_one_loads() {
        for version in FIRST_FORMAT_VERSION..=FORMAT_VERSION {
            assert!(open(saved_at(version as u64)).is_ok(), "format {version}");
        }
    }

    #[test]
    fn a_record_from_a_newer_app_is_refused() {
        let err = open(saved_at(FORMAT_VERSION as u64 + 1)).unwrap_err();
        assert!(
            matches!(err, RecordError::NewerFormat { saved } if saved == FORMAT_VERSION as u64 + 1),
            "{err}"
        );
    }

    #[test]
    fn a_record_without_a_version_is_refused() {
        let mut json = serde_json::to_value(EditRecord::new(SourceRef {
            id: SourceId("format".into()),
            content_hash: 0,
        }))
        .unwrap();
        json.as_object_mut().unwrap().remove(VERSION_FIELD);
        assert!(matches!(
            open(SavedRecord::from_value(json)),
            Err(RecordError::NoVersion)
        ));
    }

    #[test]
    fn a_saved_record_carries_the_current_format() {
        let json = serde_json::to_value(EditRecord::new(SourceRef {
            id: SourceId("format".into()),
            content_hash: 0,
        }))
        .unwrap();
        assert_eq!(json[VERSION_FIELD], FORMAT_VERSION);
    }

    #[test]
    fn a_format_6_bake_opens_as_having_read_every_value_beside_its_blobs() {
        let mut json = serde_json::json!({ "stack": [
            { "Tool": { "params": { "mask": { "blob": "abc" }, "amount": { "float": 0.5 } } } },
            { "Tool": { "params": { "mask": { "blob": null }, "amount": { "float": 0.5 } } } },
        ] });
        bakes_saved_with_the_values_they_read(&mut json, &Registry::new(DeviceLimits::DESKTOP))
            .unwrap();
        assert_eq!(
            json["stack"][0]["Tool"]["bake_read"],
            serde_json::json!({ "params": { "amount": { "float": 0.5 } } })
        );
        assert!(
            json["stack"][1]["Tool"].get("bake_read").is_none(),
            "an instance never baked read nothing"
        );
    }

    #[test]
    fn a_format_7_flat_bake_read_from_a_dev_build_opens_nested_under_params() {
        let nested = serde_json::json!({ "params": { "amount": { "float": 0.5 } }, "host": { "subject_model": "isnet" } });
        let mut json = serde_json::json!({ "stack": [
            { "Tool": { "params": {}, "bake_read": { "amount": { "float": 0.5 }, "gone": null } } },
            { "Tool": { "params": {}, "bake_read": nested.clone() } },
            { "Tool": { "params": {}, "bake_read": {} } },
            { "Tool": { "params": {} } },
        ] });
        flat_bake_reads_from_dev_builds_nested_under_params(
            &mut json,
            &Registry::new(DeviceLimits::DESKTOP),
        )
        .unwrap();
        assert_eq!(
            json["stack"][0]["Tool"]["bake_read"],
            serde_json::json!({ "params": { "amount": { "float": 0.5 }, "gone": null } })
        );
        assert_eq!(
            json["stack"][1]["Tool"]["bake_read"], nested,
            "a nested read is kept as it is"
        );
        assert_eq!(
            json["stack"][2]["Tool"]["bake_read"],
            serde_json::json!({ "params": {} }),
            "a bake that read nothing read no params"
        );
        assert!(json["stack"][3]["Tool"].get("bake_read").is_none());
    }

    #[test]
    fn a_format_4_lut_value_opens_as_a_blob_reference_wherever_it_sits() {
        let mut params = serde_json::json!({
            "lut": { "lut3d": "abc" },
            "group": { "struct": { "lut3d": { "lut3d": null }, "amount": { "float": 1.0 } } },
            "looks": { "list": [{ "lut3d": "def" }] },
        });
        for value in params.as_object_mut().unwrap().values_mut() {
            lut_tag_to_blob(value);
        }
        assert_eq!(
            params,
            serde_json::json!({
                "lut": { "blob": "abc" },
                "group": { "struct": { "lut3d": { "blob": null }, "amount": { "float": 1.0 } } },
                "looks": { "list": [{ "blob": "def" }] },
            }),
            "a struct field named like the old tag keeps its name"
        );
    }

    #[test]
    fn a_format_7_edit_opens_with_its_built_in_tools_under_their_new_namespace() {
        let named = |tool: &str| serde_json::json!({ "tool": tool, "params": {} });
        let edit = |ns: &str| {
            let built_in = |name: &str| named(&format!("{ns}.{name}"));
            serde_json::json!({
                "raw": { "demosaic": built_in("demosaic.mhc"), "tools": [built_in("raw.vignette")] },
                "stack": [
                    { "Tool": built_in("geometry") },
                    { "Tool": named("ann.builtin.glow") },
                    { "Masked": {
                        "mask": {
                            "layers": [{ "source": built_in("mask.brush") }, { "source": named("core.bitmap_mask") }],
                            "modifiers": [built_in("mask.feather")],
                        },
                        "entries": [{ "Tool": built_in("tone") }],
                    } },
                ],
            })
        };
        let mut json = edit("builtin");
        builtin_tools_renamed_with_their_namespace(
            &mut json,
            &Registry::new(DeviceLimits::DESKTOP),
        )
        .unwrap();
        assert_eq!(json, edit("bitmvk"));
    }
}
