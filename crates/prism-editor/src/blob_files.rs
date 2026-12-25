use crate::kept_file::files_oldest_first;
use prism_core::files::{Durability, write_atomic};
use prism_core::params::BlobRef;
use prism_core::tool::{Blob, BlobData};
use std::io::Read;
use std::path::{Path, PathBuf};

const F32_SAMPLES: u8 = 0;
const U8_SAMPLES: u8 = 1;
pub(crate) const HEADER_BYTES: usize = 10;

#[derive(Clone, Copy, Debug)]
pub(crate) struct BlobFileKind {
    pub(crate) extension: &'static str,
    pub(crate) called: &'static str,
}

impl BlobFileKind {
    pub(crate) fn names_in(self, dir: &Path) -> std::io::Result<Vec<BlobRef>> {
        Ok(files_oldest_first(dir)?
            .into_iter()
            .filter(|path| path.extension().is_some_and(|e| e == self.extension))
            .filter_map(|path| Some(BlobRef(path.file_stem()?.to_str()?.to_string())))
            .collect())
    }

    pub(crate) fn width_of(self, dir: &Path, name: &BlobRef) -> std::io::Result<Option<u32>> {
        let mut width = [0; size_of::<u32>()];
        match std::fs::File::open(self.file(dir, name))?.read_exact(&mut width) {
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(None),
            read => read.map(|()| Some(u32::from_le_bytes(width))),
        }
    }

    pub(crate) fn file(self, dir: &Path, name: &BlobRef) -> PathBuf {
        dir.join(format!("{}.{}", name.0, self.extension))
    }

    pub(crate) fn write(self, dir: &Path, name: &BlobRef, blob: &Blob) -> std::io::Result<()> {
        write_atomic(
            &self.file(dir, name),
            &bytes_of(blob),
            Durability::SyncedToDisk,
        )
    }

    pub(crate) fn read(self, dir: &Path, name: &BlobRef) -> Result<Blob, String> {
        let path = self.file(dir, name);
        let called = self.called;
        let damaged = || format!("the {called} file {} is damaged", path.display());
        let failed = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("the {called} file {} is missing", path.display())
            }
            _ => format!("can't read the {called} file {}: {e}", path.display()),
        };
        let bytes = std::fs::read(&path).map_err(failed)?;
        let blob = blob_in(&bytes).ok_or_else(damaged)?;
        match blob.content_ref() == *name {
            true => Ok(blob),
            false => Err(damaged()),
        }
    }
}

pub(crate) fn blob_in(file: &[u8]) -> Option<Blob> {
    let (header, data) = file.split_first_chunk::<HEADER_BYTES>()?;
    let [w0, w1, w2, w3, h0, h1, h2, h3, channels, samples] = *header;
    Some(Blob {
        width: u32::from_le_bytes([w0, w1, w2, w3]),
        height: u32::from_le_bytes([h0, h1, h2, h3]),
        channels,
        data: match samples {
            U8_SAMPLES => BlobData::U8(data.to_vec()),
            F32_SAMPLES => {
                let (values, []) = data.as_chunks() else {
                    return None;
                };
                BlobData::F32(values.iter().map(|v| f32::from_le_bytes(*v)).collect())
            }
            _ => return None,
        },
    })
}

fn bytes_of(blob: &Blob) -> Vec<u8> {
    let (samples, data): (u8, &[u8]) = match &blob.data {
        BlobData::F32(values) => (F32_SAMPLES, bytemuck::cast_slice(values)),
        BlobData::U8(values) => (U8_SAMPLES, values),
    };
    let mut bytes = Vec::with_capacity(HEADER_BYTES + data.len());
    bytes.extend(blob.width.to_le_bytes());
    bytes.extend(blob.height.to_le_bytes());
    bytes.extend([blob.channels, samples]);
    bytes.extend(data);
    bytes
}
