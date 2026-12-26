use super::{COPY_SCHEME, EditFiles, Library, Photo, PhotoId, remove_file};
use crate::kept_file::files_in;
use crate::open::content_key;
use prism_core::edit::SourceId;
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const NANOS_PER_SEC: u128 = 1_000_000_000;

#[derive(Clone, Debug, PartialEq, Eq)]
struct CopyFileName {
    copied_at_nanos: u128,
    batch: u64,
    place_in_the_batch: usize,
    photo: String,
}

impl std::fmt::Display for CopyFileName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{:x}-{}-{}-{}",
            self.copied_at_nanos, self.batch, self.place_in_the_batch, self.photo
        )
    }
}

impl CopyFileName {
    fn parse(file: &str) -> Option<Self> {
        let mut parts = file.splitn(4, '-');
        Some(Self {
            copied_at_nanos: u128::from_str_radix(parts.next()?, 16).ok()?,
            batch: parts.next()?.parse().ok()?,
            place_in_the_batch: parts.next()?.parse().ok()?,
            photo: parts.next()?.to_string(),
        })
    }

    fn of_the_file(file: &str, modified: SystemTime) -> Self {
        Self::parse(file).unwrap_or_else(|| Self {
            copied_at_nanos: nanos_since_the_epoch(modified),
            batch: 0,
            place_in_the_batch: 0,
            photo: file.to_string(),
        })
    }

    fn copied_at_secs(&self) -> i64 {
        i64::try_from(self.copied_at_nanos / NANOS_PER_SEC).unwrap_or(i64::MAX)
    }
}

fn nanos_since_the_epoch(at: SystemTime) -> u128 {
    at.duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

pub(crate) fn copy_originals(
    dir: &Path,
    files: &[rune::FileHandle],
) -> Result<Vec<(String, String)>, String> {
    static BATCH: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(dir).map_err(|e| format!("can't copy: {e}"))?;
    let copied_at_nanos = nanos_since_the_epoch(SystemTime::now());
    let batch = BATCH.fetch_add(1, Ordering::SeqCst);
    let mut out: Vec<(String, String)> = Vec::new();
    for (place_in_the_batch, f) in files.iter().enumerate() {
        let name = f.name().to_string();
        let clean: String = name
            .rsplit(['/', '\\'])
            .next()
            .unwrap_or_default()
            .chars()
            .map(|c| if c.is_control() || c == ':' { '_' } else { c })
            .collect();
        let file = CopyFileName {
            copied_at_nanos,
            batch,
            place_in_the_batch,
            photo: clean.trim_start_matches('.').to_string(),
        }
        .to_string();
        let path = dir.join(&file);
        let r = (|| {
            let mut reader = f.reader().map_err(|e| format!("can't read {name}: {e}"))?;
            let mut out =
                std::fs::File::create(&path).map_err(|e| format!("can't copy {name}: {e}"))?;
            let n = std::io::copy(&mut reader, &mut out)
                .map_err(|e| format!("can't copy {name}: {e}"))?;
            if n == 0 {
                return Err(format!("{name} is empty"));
            }
            out.sync_all()
                .map_err(|e| format!("can't copy {name}: {e}"))
        })();
        if let Err(e) = r {
            for (uri, _) in &out {
                if let Some(n) = Library::copy_name(uri) {
                    remove_file(&dir.join(n));
                }
            }
            remove_file(&path);
            return Err(e);
        }
        out.push((format!("{COPY_SCHEME}{file}"), name));
    }
    Ok(out)
}

pub(super) fn listed_again(dir: &Path, first_id: PhotoId) -> std::io::Result<Vec<Photo>> {
    let mut copies: Vec<(CopyFileName, String)> = Vec::new();
    for path in files_in(dir)? {
        let meta = path.metadata()?;
        let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        let uri = format!("{COPY_SCHEME}{file}");
        if meta.len() == 0 || Library::copy_name(&uri).is_none() {
            continue;
        }
        copies.push((CopyFileName::of_the_file(file, meta.modified()?), uri));
    }
    copies.sort_by_cached_key(|(copy, uri)| {
        let newest_batch_first = Reverse((copy.copied_at_nanos, copy.batch));
        (newest_batch_first, copy.place_in_the_batch, uri.clone())
    });
    let ids = std::iter::successors(Some(first_id), |id| Some(id.next()));
    let photos = ids.zip(copies).map(|(id, (copy, uri))| Photo {
        id,
        uri,
        added: copy.copied_at_secs(),
        name: copy.photo,
        source: None,
        edited: false,
        key: None,
        aspect: None,
        meta: None,
        tags: BTreeSet::new(),
    });
    Ok(photos.collect())
}

#[derive(Debug, PartialEq)]
pub(super) struct EditOfACopy {
    key: SourceId,
    edited: bool,
}

impl Library {
    pub(super) fn look_up_the_edits_of_copies_never_opened(&self) {
        let Some((originals, edits)) = self.originals_dir().zip(self.edits_dir()) else {
            return;
        };
        for photo in self.photos.iter().filter(|p| p.key.is_none()) {
            let Some(copy) = Self::copy_name(&photo.uri).map(|name| originals.join(name)) else {
                continue;
            };
            let edits = EditFiles::in_dir(edits.clone());
            self.edits_of_copies.push_back(
                photo.id,
                Box::new(move || {
                    let bytes = std::fs::read(&copy)
                        .map_err(|e| format!("can't read {}: {e}", copy.display()))?;
                    let key = content_key(&bytes);
                    let edited = edits.holds_tools(&key);
                    Ok(EditOfACopy { key, edited })
                }),
            );
        }
    }

    pub(crate) fn looks_up_the_edits_of_copies(&self) -> bool {
        self.edits_of_copies.busy()
    }

    #[must_use = "the thumbnails of these photos don't show their edits yet"]
    pub(crate) fn take_the_edits_of_copies_found(&mut self) -> Vec<PhotoId> {
        let mut found = Vec::new();
        for (id, looked_up) in self.edits_of_copies.take_done() {
            let EditOfACopy { key, edited } = match looked_up {
                Ok(of_a_copy) => of_a_copy,
                Err(why) => {
                    eprintln!("prism: can't look for the edits of a copied original: {why}");
                    continue;
                }
            };
            let opened_meanwhile = self.get(id).is_none_or(|p| p.key.is_some());
            if opened_meanwhile {
                continue;
            }
            self.note_opened(id, &key, edited);
            if edited {
                found.push(id);
            }
        }
        found
    }
}

#[cfg(test)]
mod tests;
