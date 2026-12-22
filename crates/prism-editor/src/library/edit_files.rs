use super::{remove_unless_gone, sync_dir, write_atomic};
use crate::test_seam::{At, reached};
use prism_core::edit::{
    EditRecord, FIRST_FORMAT_VERSION, FORMAT_VERSION, RawBlock, SavedRecord, SourceId, SourceRef,
};
use prism_core::io::{CatalogStore, EditStore, IoError};
use prism_core::params::BlobRef;
use prism_core::tool::{Blob, BlobData};
use prism_core::{Engine, InstanceId, OutputTarget, StackEntry, WorkingSpace};
use serde::Serialize;
use serde::de::Error;
use serde_json::Value;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{PoisonError, RwLock};

#[cfg(test)]
mod tests;

const ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES: u32 = 1000;
const RECORD_EXTENSION: &str = "json";
const MASKS_DIR_EXTENSION: &str = "masks";
const MASK_EXTENSION: &str = "mask";
const F32_SAMPLES: u8 = 0;
const U8_SAMPLES: u8 = 1;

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

struct RecordOnDisk {
    record: SavedRecord,
    masks_in_files: Vec<BlobRef>,
}

pub(super) struct EditFiles {
    records: CatalogStore,
    mask_files_in_use: RwLock<()>,
}

impl EditFiles {
    pub(super) fn in_dir(dir: PathBuf) -> Self {
        Self {
            records: CatalogStore { dir },
            mask_files_in_use: RwLock::default(),
        }
    }

    pub(super) fn read(&self, key: &SourceId) -> Result<Option<SavedEdit>, IoError> {
        let _none_is_deleted_meanwhile =
            (self.mask_files_in_use.read()).unwrap_or_else(PoisonError::into_inner);
        let Some(on_disk) = self.read_record(key)? else {
            return Ok(None);
        };
        let masks_dir = masks_dir_of(&self.records.path_for(key));
        let masks = on_disk
            .masks_in_files
            .iter()
            .map(|name| read_mask(&masks_dir, name).map_err(serde_json::Error::custom))
            .collect::<Result<_, _>>()?;
        Ok(Some(SavedEdit {
            record: on_disk.record,
            masks,
        }))
    }

    pub(super) fn read_without_masks(
        &self,
        key: &SourceId,
    ) -> Result<Option<SavedRecord>, IoError> {
        Ok(self.read_record(key)?.map(|on_disk| on_disk.record))
    }

    fn read_record(&self, key: &SourceId) -> Result<Option<RecordOnDisk>, IoError> {
        let mut json: Value = match std::fs::read(self.records.path_for(key)) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let masks_in_files = take_masks_in_files(&mut json)?;
        Ok(Some(RecordOnDisk {
            record: SavedRecord::from_value(json),
            masks_in_files,
        }))
    }

    pub(super) fn write(&self, key: &SourceId, rec: &EditRecord) -> std::io::Result<()> {
        let record = self.records.path_for(key);
        let masks_dir = masks_dir_of(&record);
        let masks = masks_to_keep_in_files(rec);
        for (name, mask) in &masks {
            if read_mask(&masks_dir, name).is_err() {
                write_atomic(&mask_file(&masks_dir, name), &mask_bytes(mask))?;
                reached(At::AnEditFileChanged);
            }
        }
        if !masks.is_empty() {
            sync_dir(&masks_dir)?;
            sync_dir(&self.records.dir)?;
        }
        let names: Vec<&BlobRef> = masks.iter().map(|(name, _)| *name).collect();
        write_atomic(&record, &record_bytes(rec, &names)?)?;
        reached(At::AnEditFileChanged);
        if let Err(e) = self.delete_masks_other_than(&names, &masks_dir) {
            eprintln!(
                "prism: can't delete the old masks in {}: {e}",
                masks_dir.display()
            );
        }
        Ok(())
    }

    pub(super) fn remove(&self, key: &SourceId) -> std::io::Result<()> {
        let record = self.records.path_for(key);
        remove_unless_gone(&record)?;
        reached(At::AnEditFileChanged);
        self.delete_masks_other_than(&[], &masks_dir_of(&record))
    }

    pub(super) fn delete_masks_left_without_a_record(&self, path: &Path) -> std::io::Result<()> {
        let holds_masks = path.extension().is_some_and(|e| e == MASKS_DIR_EXTENSION);
        if holds_masks && !path.with_extension(RECORD_EXTENSION).try_exists()? {
            self.delete_masks_other_than(&[], path)?;
        }
        Ok(())
    }

    fn delete_masks_other_than(
        &self,
        needed: &[&BlobRef],
        masks_dir: &Path,
    ) -> std::io::Result<()> {
        let kept: Vec<PathBuf> = needed.iter().map(|n| mask_file(masks_dir, n)).collect();
        let files = match std::fs::read_dir(masks_dir) {
            Ok(files) => files,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        let mut unneeded = Vec::new();
        for file in files {
            let path = file?.path();
            if !kept.contains(&path) {
                unneeded.push(path);
            }
        }
        if unneeded.is_empty() && !kept.is_empty() {
            return Ok(());
        }
        sync_dir(&self.records.dir)?;
        let _no_load_reads_them =
            (self.mask_files_in_use.write()).unwrap_or_else(PoisonError::into_inner);
        for path in unneeded {
            remove_unless_gone(&path)?;
            reached(At::AnEditFileChanged);
        }
        if kept.is_empty() {
            std::fs::remove_dir(masks_dir)?;
        }
        Ok(())
    }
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
    masks_in_files: &'a [&'a BlobRef],
}

fn record_bytes(rec: &EditRecord, masks_in_files: &[&BlobRef]) -> std::io::Result<Vec<u8>> {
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

fn take_masks_in_files(json: &mut Value) -> Result<Vec<BlobRef>, serde_json::Error> {
    let format_with_its_masks_inline = json
        .get("format_version")
        .and_then(Value::as_u64)
        .and_then(|saved| {
            saved.checked_sub(ADDED_TO_THE_FORMAT_VERSION_OF_A_RECORD_WITH_MASKS_IN_FILES.into())
        })
        .filter(|v| (FIRST_FORMAT_VERSION.into()..=FORMAT_VERSION.into()).contains(v));
    let Some(format) = format_with_its_masks_inline else {
        return Ok(Vec::new());
    };
    json["format_version"] = format.into();
    json["blobs"] = Value::Object(Default::default());
    serde_json::from_value(json["masks_in_files"].take())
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
            F32_SAMPLES => BlobData::F32(
                data.as_chunks()
                    .0
                    .iter()
                    .map(|value| f32::from_le_bytes(*value))
                    .collect(),
            ),
            _ => return Err(damaged()),
        },
    };
    match mask.content_ref() == *name {
        true => Ok(mask),
        false => Err(damaged()),
    }
}
