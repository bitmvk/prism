use super::{COPY_SCHEME, EditFiles, Library, Photo, PhotoId, remove_file};
use crate::kept_file::files_in;
use crate::open::key_of;
use prism_core::edit::SourceId;
use prism_core::files::{Durability, move_into_place, write_whole_file_or_none};
use prism_core::util::{HashAndLength, content_hash_and_length_of};
use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

const NANOS_PER_SEC: u128 = 1_000_000_000;
const HIDDEN: char = '.';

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

    fn of_a_file_named_otherwise(file: &str, modified: SystemTime) -> Self {
        Self {
            copied_at_nanos: nanos_since_the_epoch(modified),
            batch: 0,
            place_in_the_batch: 0,
            photo: file.to_string(),
        }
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
            photo: clean.trim_start_matches(HIDDEN).to_string(),
        }
        .to_string();
        let path = dir.join(&file);
        if let Err(e) = copy_whole_or_not_at_all(f, &name, &path) {
            for (uri, _) in &out {
                if let Some(n) = Library::copy_name(uri) {
                    remove_file(&dir.join(n));
                }
            }
            return Err(e);
        }
        out.push((format!("{COPY_SCHEME}{file}"), name));
    }
    Ok(out)
}

fn copy_whole_or_not_at_all(from: &rune::FileHandle, name: &str, to: &Path) -> Result<(), String> {
    let mut reader = from
        .reader()
        .map_err(|e| format!("can't read {name}: {e}"))?;
    let file = to.file_name().unwrap_or_default().to_string_lossy();
    let unfinished = to.with_file_name(format!("{HIDDEN}{file}.part"));
    let mut length = 0;
    write_whole_file_or_none(&unfinished, Durability::SyncedToDisk, |out| {
        length = std::io::copy(&mut reader, out)?;
        Ok::<_, std::io::Error>(())
    })
    .map_err(|e| format!("can't copy {name}: {e}"))?;
    if length == 0 {
        remove_file(&unfinished);
        return Err(format!("{name} is empty"));
    }
    move_into_place(&unfinished, to, Durability::SyncedToDisk).map_err(|e| {
        remove_file(&unfinished);
        format!("can't copy {name}: {e}")
    })
}

fn the_copy_in(path: &Path) -> std::io::Result<Option<(CopyFileName, String)>> {
    let Some(file) = path.file_name().and_then(|n| n.to_str()) else {
        return Ok(None);
    };
    let uri = format!("{COPY_SCHEME}{file}");
    if file.starts_with(HIDDEN) || Library::copy_name(&uri).is_none() {
        return Ok(None);
    }
    let meta = path.metadata()?;
    if meta.len() == 0 {
        return Ok(None);
    }
    let name = match CopyFileName::parse(file) {
        Some(name) => name,
        None => CopyFileName::of_a_file_named_otherwise(file, meta.modified()?),
    };
    Ok(Some((name, uri)))
}

pub(super) fn listed_again(dir: &Path, first_id: PhotoId) -> std::io::Result<Vec<Photo>> {
    let mut copies: Vec<(CopyFileName, String)> = Vec::new();
    for path in files_in(dir)? {
        match the_copy_in(&path) {
            Ok(copy) => copies.extend(copy),
            Err(e) => eprintln!("prism: can't show the copy {}: {e}", path.display()),
        }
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
        let never_opened = self.photos.iter().filter(|p| p.key.is_none());
        self.look_up_the_edits_of_copies(never_opened, |_| false);
    }

    pub(super) fn look_up_the_edits_of_copies_just_added(&self, added: &[Photo]) {
        self.look_up_the_edits_of_copies(added, |_| true);
    }

    fn look_up_the_edits_of_copies<'a>(
        &self,
        photos: impl IntoIterator<Item = &'a Photo>,
        goes_before: fn(&PhotoId) -> bool,
    ) {
        let library_dir = self.originals_dir().zip(self.edits_dir());
        let Some((originals, edits)) =
            library_dir.filter(|_| self.other_copies_may_be_of_a_lost_library)
        else {
            return;
        };
        for photo in photos {
            let Some(copy) = Self::copy_name(&photo.uri).map(|name| originals.join(name)) else {
                continue;
            };
            let edits = EditFiles::in_dir(edits.clone());
            self.edits_of_copies.push_ahead_of(
                photo.id,
                Box::new(move || {
                    let HashAndLength { hash, length } = std::fs::File::open(&copy)
                        .and_then(content_hash_and_length_of)
                        .map_err(|e| format!("can't read {}: {e}", copy.display()))?;
                    let key = key_of(hash, length);
                    let edited = edits.holds_tools(&key);
                    Ok(EditOfACopy { key, edited })
                }),
                goes_before,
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
