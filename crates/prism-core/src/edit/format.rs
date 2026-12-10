use super::{EditRecord, IdError};
use crate::registry::Registry;
use serde_json::Value;

type Migration = fn(&mut Value, &Registry) -> Result<(), String>;

pub const FIRST_FORMAT_VERSION: u32 = 1;

const MIGRATIONS: [Migration; 2] = [
    fields_added_with_serde_defaults,
    fields_added_with_serde_defaults,
];

pub const FORMAT_VERSION: u32 = FIRST_FORMAT_VERSION + MIGRATIONS.len() as u32;

const VERSION_FIELD: &str = "format_version";

fn fields_added_with_serde_defaults(_: &mut Value, _: &Registry) -> Result<(), String> {
    Ok(())
}

#[derive(Debug, thiserror::Error)]
pub enum RecordError {
    #[error("edit record: {0}")]
    Json(#[from] serde_json::Error),
    #[error("edit record: {0}")]
    Ids(#[from] IdError),
    #[error("edit record has no `{VERSION_FIELD}`")]
    NoVersion,
    #[error("edit record was saved in format {saved} by a newer app; this one reads up to {FORMAT_VERSION}")]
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
    Current(EditRecord),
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
        Self(Form::Current(rec))
    }

    pub(crate) fn into_current(self, registry: &Registry) -> Result<EditRecord, RecordError> {
        let mut json = match self.0 {
            Form::Current(rec) => return Ok(rec),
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
        for (from, migrate) in (saved..).zip(&MIGRATIONS[(saved - FIRST_FORMAT_VERSION) as usize..]) {
            migrate(&mut json, registry).map_err(|reason| RecordError::Migration { from, reason })?;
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
        assert!(matches!(err, RecordError::NewerFormat { saved } if saved == FORMAT_VERSION as u64 + 1), "{err}");
    }

    #[test]
    fn a_record_without_a_version_is_refused() {
        let mut json = serde_json::to_value(EditRecord::new(SourceRef {
            id: SourceId("format".into()),
            content_hash: 0,
        }))
        .unwrap();
        json.as_object_mut().unwrap().remove(VERSION_FIELD);
        assert!(matches!(open(SavedRecord::from_value(json)), Err(RecordError::NoVersion)));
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
}
