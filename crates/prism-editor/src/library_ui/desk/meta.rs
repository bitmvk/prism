use super::*;
use crate::library::{FileStamp, MetaToRead};

pub(super) const HEAD_BYTES: u64 = 64 << 10;
pub(super) const HEAD_BYTES_WHEN_EXIF_IS_FURTHER_IN: u64 = 512 << 10;

fn stamp_of(md: &std::fs::Metadata) -> FileStamp {
    let modified = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    FileStamp {
        modified,
        bytes: md.len(),
    }
}

fn read_shot(path: &Path) -> std::io::Result<Option<crate::exif::Shot>> {
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    let mut head = Vec::new();
    (&mut f).take(HEAD_BYTES).read_to_end(&mut head)?;
    let shot_in = |head: &[u8]| crate::exif::extract(head).and_then(|t| crate::exif::shot(&t));
    if let Some(shot) = shot_in(&head) {
        return Ok(Some(shot));
    }
    if (head.len() as u64) < HEAD_BYTES {
        return Ok(None);
    }
    f.take(HEAD_BYTES_WHEN_EXIF_IS_FURTHER_IN - HEAD_BYTES)
        .read_to_end(&mut head)?;
    Ok(shot_in(&head))
}

pub(super) fn read_meta(job: &MetaToRead) -> std::io::Result<Meta> {
    let path = Path::new(&job.uri);
    let stamp = stamp_of(&std::fs::metadata(path)?);
    if let Some(cached) = job.cached.as_ref().filter(|m| m.stamp() == stamp) {
        return Ok(cached.clone());
    }
    let shot = read_shot(path)?;
    Ok(Meta {
        taken: shot
            .as_ref()
            .and_then(|s| s.taken.as_deref())
            .and_then(exif_secs),
        modified: stamp.modified,
        bytes: stamp.bytes,
        shot,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("prism-desk-meta-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }

    #[test]
    fn a_cached_meta_is_kept_while_the_file_is_unchanged_and_read_again_once_it_changes() {
        let path = temp_file("cached.jpg", b"not a photo");
        let uri = path.to_string_lossy().into_owned();
        let on_disk = read_meta(&MetaToRead {
            id: PhotoId::for_test(1),
            uri: uri.clone(),
            cached: None,
        })
        .unwrap();
        let cached = Meta {
            taken: Some(99),
            ..on_disk.clone()
        };
        let job = |cached| MetaToRead {
            id: PhotoId::for_test(1),
            uri: uri.clone(),
            cached: Some(cached),
        };
        assert_eq!(read_meta(&job(cached.clone())).unwrap(), cached);
        let stale = Meta {
            bytes: on_disk.bytes + 1,
            ..cached
        };
        assert_eq!(read_meta(&job(stale)).unwrap(), on_disk);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn exif_past_the_short_head_is_found_in_the_longer_one() {
        let mut file = vec![0u8; HEAD_BYTES as usize + 100];
        let tiff: &[u8] = b"MM\0\x2a\0\0\0\x08\0\x01\x01\x10\0\x02\0\0\0\x04Cam\0\0\0\0\0";
        let at = HEAD_BYTES as usize + 10;
        file.splice(at..at, b"Exif\0\0".iter().chain(tiff).copied());
        let path = temp_file("late-exif.bin", &file);
        assert_eq!(
            read_shot(&path).unwrap().and_then(|s| s.model),
            Some("Cam".to_string())
        );
        let _ = std::fs::remove_file(&path);
    }
}
