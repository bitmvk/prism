use super::{remove_unless_gone, sync_dir, write_atomic};
use crate::test_seam::{At, reached};
use masks_in_use::MasksInUse;
use prism_core::edit::{
    EditRecord, FIRST_FORMAT_VERSION, FORMAT_VERSION, RawBlock, SavedRecord, SourceId, SourceRef,
};
use prism_core::io::{CatalogStore, EditStore, IoError};
use prism_core::params::BlobRef;
use prism_core::tool::{Blob, BlobData};
use prism_core::{Engine, InstanceId, OutputTarget, StackEntry, WorkingSpace};
use serde::de::Error;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::Duration;

mod masks_in_use;
#[cfg(test)]
mod tests;

const ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES: u32 = 1000;
const RECORD_EXTENSION: &str = "json";
const MASKS_DIR_EXTENSION: &str = "masks";
const MASK_EXTENSION: &str = "mask";
const F32_SAMPLES: u8 = 0;
const U8_SAMPLES: u8 = 1;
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

pub(super) struct EditFiles {
    records: CatalogStore,
    masks_in_use: MasksInUse,
}

impl EditFiles {
    pub(super) fn in_dir(dir: PathBuf) -> Self {
        Self {
            masks_in_use: MasksInUse::locked_by(dir.join(LOCK_FILE)),
            records: CatalogStore { dir },
        }
    }

    pub(super) fn read(&self, key: &SourceId) -> Result<Option<SavedEdit>, IoError> {
        let _none_is_deleted_meanwhile = self
            .masks_in_use
            .keep_every_mask_unless_it_takes_longer_than(A_LOAD_WAITS_FOR_ANOTHER_WINDOW_AT_MOST);
        let record = self.records.path_for(key);
        let Some(mut json) = read_json(&record)? else {
            return Ok(None);
        };
        let kept = masks_of(&json)?;
        let mut masks = Vec::new();
        if let MasksOfARecord::InFiles { names, .. } = &kept {
            for name in names {
                masks.push(read_mask(&masks_dir_of(&record), name).map_err(refused)?);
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

    pub(super) fn read_without_masks(
        &self,
        key: &SourceId,
    ) -> Result<Option<SavedRecord>, IoError> {
        let Some(json) = read_json(&self.records.path_for(key))? else {
            return Ok(None);
        };
        let kept = masks_of(&json)?;
        if kept.are_put_back_inside_before_a_migration() {
            return Ok(self.read(key)?.map(|saved| saved.record));
        }
        let record = as_if_its_masks_were_inside(json, &kept);
        Ok(Some(SavedRecord::from_value(record)))
    }

    pub(super) fn write(&self, key: &SourceId, rec: &EditRecord) -> std::io::Result<()> {
        let record = self.records.path_for(key);
        let masks = masks_to_keep_in_files(rec);
        let names: Vec<BlobRef> = masks.iter().map(|(name, _)| (*name).clone()).collect();
        let bytes = record_bytes(rec, &names)?;
        if masks.is_empty() {
            write_atomic(&record, &bytes)?;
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
        std::fs::create_dir_all(&self.records.dir)?;
        let _none_is_deleted_before_the_record_names_it = self
            .masks_in_use
            .keep_every_mask(THE_WRITER_WAITS_FOR_ANOTHER_WINDOW_AT_MOST)?;
        let masks_dir = masks_dir_of(record);
        for (name, mask) in masks {
            if read_mask(&masks_dir, name).is_err() {
                write_atomic(&mask_file(&masks_dir, name), &mask_bytes(mask))?;
                reached(At::AnEditFileChanged);
            }
        }
        sync_dir(&masks_dir)?;
        sync_dir(&self.records.dir)?;
        write_atomic(record, bytes)
    }

    pub(super) fn remove(&self, key: &SourceId) -> std::io::Result<()> {
        let record = self.records.path_for(key);
        remove_unless_gone(&record)?;
        reached(At::AnEditFileChanged);
        self.delete_masks_no_longer_needed(&record, &[])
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
        sync_dir(&self.records.dir)?;
        for path in files_other_than(&needed_now, &masks_dir)?.unwrap_or_default() {
            remove_unless_gone(&path)?;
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
    let kept: Vec<PathBuf> = needed.iter().map(|n| mask_file(masks_dir, n)).collect();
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

fn mask_file(masks_dir: &Path, name: &BlobRef) -> PathBuf {
    masks_dir.join(format!("{}.{MASK_EXTENSION}", name.0))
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
        next_id: rec.clone().alloc_id(),
        masks_in_files,
    })?)
}

const VERSION_FIELD: &str = "format_version";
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

const CONTENT_HASH_DIGITS: usize = 16;

fn is_a_content_hash(name: &BlobRef) -> bool {
    name.0.len() == CONTENT_HASH_DIGITS
        && name
            .0
            .bytes()
            .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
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

const MASK_HEADER_BYTES: usize = 10;

fn mask_bytes(mask: &Blob) -> Vec<u8> {
    let (samples, data): (u8, &[u8]) = match &mask.data {
        BlobData::F32(values) => (F32_SAMPLES, bytemuck::cast_slice(values)),
        BlobData::U8(values) => (U8_SAMPLES, values),
    };
    let mut bytes = Vec::with_capacity(MASK_HEADER_BYTES + data.len());
    bytes.extend(mask.width.to_le_bytes());
    bytes.extend(mask.height.to_le_bytes());
    bytes.extend([mask.channels, samples]);
    bytes.extend(data);
    bytes
}

fn read_mask(masks_dir: &Path, name: &BlobRef) -> Result<Blob, String> {
    let path = mask_file(masks_dir, name);
    let damaged = || format!("the mask file {} is damaged", path.display());
    let failed = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => format!("the mask file {} is missing", path.display()),
        std::io::ErrorKind::UnexpectedEof => damaged(),
        _ => format!("can't read the mask file {}: {e}", path.display()),
    };
    let mut file = std::fs::File::open(&path).map_err(failed)?;
    let mut header = [0; MASK_HEADER_BYTES];
    file.read_exact(&mut header).map_err(failed)?;
    let mut data = Vec::new();
    file.read_to_end(&mut data).map_err(failed)?;
    let [w0, w1, w2, w3, h0, h1, h2, h3, channels, samples] = header;
    let mask = Blob {
        width: u32::from_le_bytes([w0, w1, w2, w3]),
        height: u32::from_le_bytes([h0, h1, h2, h3]),
        channels,
        data: match samples {
            U8_SAMPLES => BlobData::U8(data),
            F32_SAMPLES => {
                let (values, []) = data.as_chunks() else {
                    return Err(damaged());
                };
                BlobData::F32(values.iter().map(|v| f32::from_le_bytes(*v)).collect())
            }
            _ => return Err(damaged()),
        },
    };
    match mask.content_ref() == *name {
        true => Ok(mask),
        false => Err(damaged()),
    }
}
