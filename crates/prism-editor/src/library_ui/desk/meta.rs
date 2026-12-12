use super::*;

pub(super) const HEAD_BYTES: u64 = 512 << 10;
pub(super) fn read_meta(uri: &str) -> Meta {
    use std::io::Read;
    let path = Path::new(uri);
    let md = std::fs::metadata(path).ok();
    let modified = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    let mut head = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.take(HEAD_BYTES).read_to_end(&mut head);
    }
    let shot = crate::exif::extract(&head).and_then(|t| crate::exif::shot(&t));
    Meta {
        taken: shot
            .as_ref()
            .and_then(|s| s.taken.as_deref())
            .and_then(exif_secs),
        modified,
        bytes: md.map_or(0, |m| m.len()),
        shot,
    }
}
