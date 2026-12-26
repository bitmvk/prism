use crate::blob_files::BlobFileKind;
use crate::kept_file::{files_in, files_oldest_first};
use crate::test_seam::{At, reached};
use masks_in_use::MasksInUse;
use prism_core::edit::{
    EditRecord, FIRST_FORMAT_VERSION, FORMAT_VERSION, RawBlock, SavedRecord, Snapshot, SourceId,
    SourceRef,
};
use prism_core::files::{Durability, remove_file_if_there, sync_dir, write_atomic};
use prism_core::io::{CatalogStore, EditStore, IoError};
use prism_core::params::BlobRef;
use prism_core::tool::Blob;
use prism_core::{DynamicRange, Engine, InstanceId, OutputTarget, StackEntry, WorkingSpace};
use serde::de::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod masks_in_use;
#[cfg(test)]
mod tests;

const ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES: u32 = 1000;
const RECORD_EXTENSION: &str = "json";
const MASKS_DIR_EXTENSION: &str = "masks";
const MASK_FILE: BlobFileKind = BlobFileKind {
    extension: "mask",
    called: "mask",
};
const LOCK_FILE: &str = "masks-in-use.lock";
const A_LOAD_WAITS_FOR_ANOTHER_WINDOW_AT_MOST: Duration = Duration::from_millis(100);
const THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST: Duration = Duration::from_secs(2);

#[derive(Debug)]
pub(crate) struct SavedEdit {
    record: SavedRecord,
    masks: Vec<Blob>,
}

impl SavedEdit {
    pub(super) fn whole(record: SavedRecord) -> Self {
        Self {
            record,
            masks: Vec::new(),
        }
    }

    pub(crate) fn admit(self, eng: &Engine) -> prism_core::Result<EditRecord> {
        let mut rec = eng.admit(self.record)?;
        if !self.masks.is_empty() {
            rec.edit(eng.registry(), |rec| {
                for mask in self.masks {
                    rec.put_blob(mask);
                }
            });
        }
        Ok(rec)
    }
}

pub(crate) trait SavedEditStore: Send + Sync {
    fn load(&self, id: &SourceId) -> Result<Option<SavedEdit>, IoError>;
    fn load_without_masks(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError>;
}

impl<S: EditStore> SavedEditStore for S {
    fn load(&self, id: &SourceId) -> Result<Option<SavedEdit>, IoError> {
        Ok(EditStore::load(self, id)?.map(SavedEdit::whole))
    }

    fn load_without_masks(&self, id: &SourceId) -> Result<Option<SavedRecord>, IoError> {
        EditStore::load(self, id)
    }
}

enum MasksOfARecord {
    Inside,
    InFiles {
        format_with_masks_inside: u32,
        names: Vec<BlobRef>,
    },
    OfAFormatNotKnownHere,
}

impl MasksOfARecord {
    fn are_put_back_inside_before_a_migration(&self) -> bool {
        matches!(
            self,
            Self::InFiles { format_with_masks_inside, .. }
                if *format_with_masks_inside < FORMAT_VERSION
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(crate) struct RecordFileName(String);

impl From<&SourceId> for RecordFileName {
    fn from(id: &SourceId) -> Self {
        Self(CatalogStore::file_name_for(id))
    }
}

impl RecordFileName {
    pub(crate) fn of_a_file_called(name: &str) -> Option<Self> {
        let (stem, extension) = name.rsplit_once('.')?;
        (extension == RECORD_EXTENSION && is_a_hash(stem)).then(|| Self(name.to_string()))
    }

    fn of_the_file(path: &Path) -> Option<Self> {
        Self::of_a_file_called(path.file_name()?.to_str()?)
    }

    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

pub(crate) struct EditFiles {
    dir: PathBuf,
    masks_in_use: MasksInUse,
}

impl EditFiles {
    pub(crate) fn in_dir(dir: PathBuf) -> Self {
        Self {
            masks_in_use: MasksInUse::locked_by(dir.join(LOCK_FILE)),
            dir,
        }
    }

    fn path_of(&self, name: impl Into<RecordFileName>) -> PathBuf {
        self.dir.join(name.into().0)
    }

    pub(crate) fn read(
        &self,
        name: impl Into<RecordFileName>,
    ) -> Result<Option<SavedEdit>, IoError> {
        let _none_is_deleted_meanwhile = self
            .masks_in_use
            .keep_every_mask_unless_it_takes_longer_than(A_LOAD_WAITS_FOR_ANOTHER_WINDOW_AT_MOST);
        let record = self.path_of(name);
        let Some(mut json) = read_json(&record)? else {
            return Ok(None);
        };
        let kept = masks_of(&json)?;
        let mut masks = Vec::new();
        if let MasksOfARecord::InFiles { names, .. } = &kept {
            for name in names {
                masks.push(
                    MASK_FILE
                        .read(&masks_dir_of(&record), name)
                        .map_err(refused)?,
                );
            }
        }
        if kept.are_put_back_inside_before_a_migration() {
            json[MASKS_INSIDE_FIELD] = inside_a_record(std::mem::take(&mut masks))?;
        }
        Ok(Some(SavedEdit {
            record: SavedRecord::from_value(as_if_its_masks_were_inside(json, &kept)),
            masks,
        }))
    }

    pub(super) fn holds_tools(&self, name: impl Into<RecordFileName>) -> bool {
        match read_json(&self.path_of(name)) {
            Ok(Some(json)) => json[STACK_FIELD]
                .as_array()
                .is_none_or(|tools| !tools.is_empty()),
            Ok(None) => false,
            Err(_a_damaged_edit_is_reported_where_it_is_opened) => true,
        }
    }

    pub(super) fn read_without_masks(
        &self,
        name: impl Into<RecordFileName>,
    ) -> Result<Option<SavedRecord>, IoError> {
        let name = name.into();
        let Some(json) = read_json(&self.path_of(name.clone()))? else {
            return Ok(None);
        };
        let kept = masks_of(&json)?;
        if kept.are_put_back_inside_before_a_migration() {
            return Ok(self.read(name)?.map(|saved| saved.record));
        }
        let record = as_if_its_masks_were_inside(json, &kept);
        Ok(Some(SavedRecord::from_value(record)))
    }

    pub(crate) fn write(
        &self,
        name: impl Into<RecordFileName>,
        rec: &EditRecord,
    ) -> std::io::Result<()> {
        let record = self.path_of(name);
        let masks = masks_to_keep_in_files(rec);
        let names: Vec<BlobRef> = masks.iter().map(|(name, _)| (*name).clone()).collect();
        let bytes = record_bytes(rec, &names)?;
        if masks.is_empty() {
            write_atomic(&record, &bytes, Durability::SyncedToDisk)?;
        } else {
            self.write_with_masks_in_files(&record, &bytes, &masks)?;
        }
        reached(At::AnEditFileChanged);
        if let Err(e) = self.delete_masks_no_longer_needed(&record, &names) {
            eprintln!(
                "prism: can't delete the old masks of {}: {e}",
                record.display()
            );
        }
        Ok(())
    }

    fn write_with_masks_in_files(
        &self,
        record: &Path,
        bytes: &[u8],
        masks: &[(&BlobRef, &Blob)],
    ) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let _none_is_deleted_before_the_record_names_it = self
            .masks_in_use
            .keep_every_mask(THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST)?;
        let masks_dir = masks_dir_of(record);
        for (name, mask) in masks {
            if MASK_FILE.read(&masks_dir, name).is_err() {
                MASK_FILE.write(&masks_dir, name, mask)?;
                reached(At::AnEditFileChanged);
            }
        }
        sync_dir(&masks_dir)?;
        sync_dir(&self.dir)?;
        write_atomic(record, bytes, Durability::SyncedToDisk)
    }

    pub(super) fn remove(&self, name: impl Into<RecordFileName>) -> std::io::Result<()> {
        let record = self.path_of(name);
        remove_file_if_there(&record)?;
        reached(At::AnEditFileChanged);
        self.delete_masks_no_longer_needed(&record, &[])
    }

    pub(crate) fn records_oldest_first(&self) -> std::io::Result<Vec<RecordFileName>> {
        let files = files_oldest_first(&self.dir)?;
        Ok(files
            .iter()
            .filter_map(|f| RecordFileName::of_the_file(f))
            .collect())
    }

    pub(crate) fn remove_all_but(&self, kept: &HashSet<RecordFileName>) -> std::io::Result<()> {
        for file in files_in(&self.dir)? {
            if RecordFileName::of_the_file(&file).is_some_and(|name| !kept.contains(&name)) {
                remove_file_if_there(&file)?;
                self.delete_masks_no_longer_needed(&file, &[])?;
            }
        }
        Ok(())
    }

    pub(super) fn delete_masks_left_without_a_record(&self, path: &Path) -> std::io::Result<()> {
        let holds_masks = path.extension().is_some_and(|e| e == MASKS_DIR_EXTENSION);
        let record = path.with_extension(RECORD_EXTENSION);
        if holds_masks && !record.try_exists()? {
            self.delete_masks_no_longer_needed(&record, &[])?;
        }
        Ok(())
    }

    fn delete_masks_no_longer_needed(
        &self,
        record: &Path,
        needed_when_last_written: &[BlobRef],
    ) -> std::io::Result<()> {
        let masks_dir = masks_dir_of(record);
        if nothing_to_delete(&masks_dir, needed_when_last_written)? {
            return Ok(());
        }
        let _no_window_reads_or_adds_one = self
            .masks_in_use
            .delete_masks_nobody_uses(THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST)?;
        let Some(needed_now) = masks_the_record_on_disk_needs(record) else {
            return Ok(());
        };
        if nothing_to_delete(&masks_dir, &needed_now)? {
            return Ok(());
        }
        sync_dir(&self.dir)?;
        for path in files_other_than(&needed_now, &masks_dir)?.unwrap_or_default() {
            remove_file_if_there(&path)?;
            reached(At::AnEditFileChanged);
        }
        if needed_now.is_empty() {
            std::fs::remove_dir(&masks_dir)?;
        }
        Ok(())
    }
}

fn nothing_to_delete(masks_dir: &Path, needed: &[BlobRef]) -> std::io::Result<bool> {
    Ok(match files_other_than(needed, masks_dir)? {
        Some(unneeded) => unneeded.is_empty() && !needed.is_empty(),
        None => true,
    })
}

fn files_other_than(needed: &[BlobRef], masks_dir: &Path) -> std::io::Result<Option<Vec<PathBuf>>> {
    let files = match std::fs::read_dir(masks_dir) {
        Ok(files) => files,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let kept: Vec<PathBuf> = needed
        .iter()
        .map(|n| MASK_FILE.file(masks_dir, n))
        .collect();
    let mut others = Vec::new();
    for file in files {
        let path = file?.path();
        if !kept.contains(&path) {
            others.push(path);
        }
    }
    Ok(Some(others))
}

fn masks_the_record_on_disk_needs(record: &Path) -> Option<Vec<BlobRef>> {
    let Some(json) = read_json(record).ok()? else {
        return Some(Vec::new());
    };
    match masks_of(&json).ok()? {
        MasksOfARecord::Inside => Some(Vec::new()),
        MasksOfARecord::InFiles { names, .. } => Some(names),
        MasksOfARecord::OfAFormatNotKnownHere => None,
    }
}

fn read_json(record: &Path) -> Result<Option<Value>, IoError> {
    match std::fs::read(record) {
        Ok(bytes) => Ok(Some(serde_json::from_slice(&bytes)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn refused(why: String) -> serde_json::Error {
    serde_json::Error::custom(why)
}

fn masks_dir_of(record: &Path) -> PathBuf {
    record.with_extension(MASKS_DIR_EXTENSION)
}

fn masks_to_keep_in_files(rec: &EditRecord) -> Vec<(&BlobRef, &Blob)> {
    let every_mask_is_named_by_its_content = rec
        .blobs()
        .iter()
        .all(|(name, mask)| mask.content_ref() == *name);
    match every_mask_is_named_by_its_content {
        true => rec.blobs().iter().collect(),
        false => Vec::new(),
    }
}

#[derive(Serialize)]
struct RecordWithMasksInFiles<'a> {
    format_version: u32,
    source: &'a SourceRef,
    working: WorkingSpace,
    raw: Option<&'a RawBlock>,
    stack: &'a [StackEntry],
    output: &'a OutputTarget,
    dynamic_range: DynamicRange,
    #[serde(skip_serializing_if = "<[Snapshot]>::is_empty")]
    snapshots: &'a [Snapshot],
    next_id: InstanceId,
    masks_in_files: &'a [BlobRef],
}

fn record_bytes(rec: &EditRecord, masks_in_files: &[BlobRef]) -> std::io::Result<Vec<u8>> {
    if masks_in_files.is_empty() {
        return Ok(serde_json::to_vec(rec)?);
    }
    rec.check_ids().map_err(std::io::Error::other)?;
    Ok(serde_json::to_vec(&RecordWithMasksInFiles {
        format_version: FORMAT_VERSION
            + ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES,
        source: rec.source(),
        working: rec.working(),
        raw: rec.raw(),
        stack: rec.stack(),
        output: rec.output(),
        dynamic_range: rec.dynamic_range(),
        snapshots: rec.snapshots(),
        next_id: rec.clone().alloc_id(),
        masks_in_files,
    })?)
}

const VERSION_FIELD: &str = "format_version";
const STACK_FIELD: &str = "stack";
const MASKS_IN_FILES_FIELD: &str = "masks_in_files";
const MASKS_INSIDE_FIELD: &str = "blobs";

fn masks_of(json: &Value) -> Result<MasksOfARecord, serde_json::Error> {
    let known = FIRST_FORMAT_VERSION..=FORMAT_VERSION;
    let saved = json
        .get(VERSION_FIELD)
        .and_then(Value::as_u64)
        .and_then(|saved| u32::try_from(saved).ok());
    let Some(saved) = saved else {
        return Ok(MasksOfARecord::OfAFormatNotKnownHere);
    };
    if known.contains(&saved) {
        return Ok(MasksOfARecord::Inside);
    }
    let format_with_masks_inside = saved
        .checked_sub(ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES)
        .filter(|format| known.contains(format));
    let Some(format_with_masks_inside) = format_with_masks_inside else {
        return Ok(MasksOfARecord::OfAFormatNotKnownHere);
    };
    let names = Vec::<BlobRef>::deserialize(&json[MASKS_IN_FILES_FIELD])?;
    if names.is_empty() {
        return Err(refused("it names none of its mask files".into()));
    }
    if let Some(name) = names.iter().find(|name| !is_a_content_hash(name)) {
        return Err(refused(format!("{:?} is not a mask file's name", name.0)));
    }
    Ok(MasksOfARecord::InFiles {
        format_with_masks_inside,
        names,
    })
}

const HASH_DIGITS: usize = 16;

fn is_a_content_hash(name: &BlobRef) -> bool {
    is_a_hash(&name.0)
}

fn is_a_hash(name: &str) -> bool {
    name.len() == HASH_DIGITS && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn as_if_its_masks_were_inside(mut json: Value, kept: &MasksOfARecord) -> Value {
    if let MasksOfARecord::InFiles {
        format_with_masks_inside,
        ..
    } = kept
        && let Some(fields) = json.as_object_mut()
    {
        fields.insert(VERSION_FIELD.into(), (*format_with_masks_inside).into());
        fields.remove(MASKS_IN_FILES_FIELD);
        fields
            .entry(MASKS_INSIDE_FIELD)
            .or_insert_with(|| Value::Object(Default::default()));
    }
    json
}

fn inside_a_record(masks: Vec<Blob>) -> Result<Value, serde_json::Error> {
    let mut inside = serde_json::Map::new();
    for mask in masks {
        let name = mask.content_ref().0;
        let Blob {
            width,
            height,
            channels,
            data,
        } = mask;
        let mask = serde_json::json!({
            "width": width,
            "height": height,
            "channels": channels,
            "data": serde_json::to_value(data)?,
        });
        inside.insert(name, mask);
    }
    Ok(Value::Object(inside))
}
