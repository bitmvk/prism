use crate::library::write_atomic;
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
    pub(crate) fn file(self, dir: &Path, name: &BlobRef) -> PathBuf {
        dir.join(format!("{}.{}", name.0, self.extension))
    }

    pub(crate) fn write(self, dir: &Path, name: &BlobRef, blob: &Blob) -> std::io::Result<()> {
        write_atomic(&self.file(dir, name), &bytes_of(blob))
    }

    pub(crate) fn read(self, dir: &Path, name: &BlobRef) -> Result<Blob, String> {
        let path = self.file(dir, name);
        let called = self.called;
        let damaged = || format!("the {called} file {} is damaged", path.display());
        let failed = |e: std::io::Error| match e.kind() {
            std::io::ErrorKind::NotFound => {
                format!("the {called} file {} is missing", path.display())
            }
            std::io::ErrorKind::UnexpectedEof => damaged(),
            _ => format!("can't read the {called} file {}: {e}", path.display()),
        };
        let mut file = std::fs::File::open(&path).map_err(failed)?;
        let mut header = [0; HEADER_BYTES];
        file.read_exact(&mut header).map_err(failed)?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(failed)?;
        let [w0, w1, w2, w3, h0, h1, h2, h3, channels, samples] = header;
        let blob = Blob {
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
        match blob.content_ref() == *name {
            true => Ok(blob),
            false => Err(damaged()),
        }
    }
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
