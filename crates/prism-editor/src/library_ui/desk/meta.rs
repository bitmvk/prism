use super::*;
use crate::library::{FileStamp, MetaToRead};

pub(super) const HEAD_BYTES: u64 = 64 << 10;
pub(super) const HEAD_BYTES_WHEN_EXIF_IS_FURTHER_IN: u64 = 512 << 10;

fn stamp_of(md: Option<&std::fs::Metadata>) -> FileStamp {
    let modified = md
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    FileStamp {
        modified,
        bytes: md.map_or(0, |m| m.len()),
    }
}

fn read_shot(path: &Path) -> Option<crate::exif::Shot> {
    use std::io::Read;
    let mut f = std::fs::File::open(path).ok()?;
    let mut head = Vec::new();
    let _ = (&mut f).take(HEAD_BYTES).read_to_end(&mut head);
    let shot_in = |head: &[u8]| crate::exif::extract(head).and_then(|t| crate::exif::shot(&t));
    if let Some(shot) = shot_in(&head) {
        return Some(shot);
    }
    if (head.len() as u64) < HEAD_BYTES {
        return None;
    }
    let _ = f
        .take(HEAD_BYTES_WHEN_EXIF_IS_FURTHER_IN - HEAD_BYTES)
        .read_to_end(&mut head);
    shot_in(&head)
}

pub(super) fn read_meta(job: &MetaToRead, media: &dyn Media, originals: Option<&Path>) -> Meta {
    let path = match (Library::copy_name(&job.uri), originals) {
        (Some(name), Some(dir)) => dir.join(name),
        _ => PathBuf::from(&job.uri),
    };
    let stamp = stamp_of(std::fs::metadata(&path).ok().as_ref());
    if let Some(cached) = job.cached.as_ref().filter(|m| m.stamp() == stamp) {
        return cached.clone();
    }
    let shot = read_shot(&path);
    Meta {
        taken: shot
            .as_ref()
            .and_then(|s| s.taken.as_deref())
            .and_then(exif_secs)
            .or_else(|| media.taken(&job.uri)),
        modified: stamp.modified,
        bytes: stamp.bytes,
        shot,
    }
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
        let read = |job: &MetaToRead| read_meta(job, &crate::media::NoMedia, None);
        let on_disk = read(&MetaToRead {
            id: PhotoId::numbered(1),
            uri: uri.clone(),
            cached: None,
        });
        let cached = Meta {
            taken: Some(99),
            ..on_disk.clone()
        };
        let job = |cached| MetaToRead {
            id: PhotoId::numbered(1),
            uri: uri.clone(),
            cached: Some(cached),
        };
        assert_eq!(read(&job(cached.clone())), cached);
        let stale = Meta {
            bytes: on_disk.bytes + 1,
            ..cached
        };
        assert_eq!(read(&job(stale)), on_disk);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn a_copied_photo_is_read_from_the_originals_and_one_without_exif_takes_the_media_date() {
        struct Dated;
        impl Media for Dated {
            fn access(&self) -> crate::media::Access {
                crate::media::Access::Full
            }
            fn items(&self) -> Result<Vec<MediaItem>, String> {
                Ok(Vec::new())
            }
            fn open(&self, _: &str, _: &str) -> Result<FileHandle, String> {
                panic!("reading the date never opens the original")
            }
            fn exists(&self, uris: &[String]) -> Vec<crate::media::Exists> {
                vec![crate::media::Exists::Present; uris.len()]
            }
            fn taken(&self, _: &str) -> Option<i64> {
                Some(1234)
            }
        }
        let path = temp_file("kept.jpg", b"twelve bytes");
        let job = |uri: String| MetaToRead {
            id: PhotoId::numbered(1),
            uri,
            cached: None,
        };
        let copied = read_meta(
            &job(format!("{}kept.jpg", crate::library::COPY_SCHEME)),
            &Dated,
            path.parent(),
        );
        assert_eq!(copied.bytes, 12);
        let in_the_photo_library = read_meta(&job("ph://1".into()), &Dated, path.parent());
        assert_eq!(in_the_photo_library.taken, Some(1234));
        assert_eq!(in_the_photo_library.bytes, 0);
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
            read_shot(&path).and_then(|s| s.model),
            Some("Cam".to_string())
        );
        let _ = std::fs::remove_file(&path);
    }
}
