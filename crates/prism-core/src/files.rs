use std::fs::File;
use std::io::{Error, ErrorKind, Result, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Durability {
    SyncedToDisk,
    LeftToTheSystem,
}

pub fn write_atomic(path: &Path, bytes: &[u8], durability: Durability) -> Result<()> {
    StagedWrite::beside(path, bytes, durability)?.put_in_place()
}

pub struct StagedWrite {
    tmp: PathBuf,
    path: PathBuf,
    durability: Durability,
}

impl StagedWrite {
    pub fn beside(path: &Path, bytes: &[u8], durability: Durability) -> Result<Self> {
        static STAGED_BY_THIS_PROCESS: AtomicU64 = AtomicU64::new(0);
        let dir = folder_of(path);
        std::fs::create_dir_all(dir)?;
        let tmp = dir.join(format!(
            ".{}.{}-{}.tmp",
            path.file_name().unwrap_or_default().to_string_lossy(),
            std::process::id(),
            STAGED_BY_THIS_PROCESS.fetch_add(1, Ordering::SeqCst)
        ));
        write_whole_file_or_none(&tmp, durability, |file| file.write_all(bytes))?;
        Ok(Self {
            tmp,
            path: path.to_path_buf(),
            durability,
        })
    }

    pub fn put_in_place(self) -> Result<()> {
        let moved = move_into_place(&self.tmp, &self.path, self.durability);
        if moved.is_err() {
            self.discard();
        }
        moved
    }

    pub fn discard(self) {
        let _ = std::fs::remove_file(&self.tmp);
    }
}

pub fn write_whole_file_or_none<E: From<Error>>(
    path: &Path,
    durability: Durability,
    write: impl FnOnce(&mut File) -> std::result::Result<(), E>,
) -> std::result::Result<(), E> {
    let written = (|| {
        let mut file = File::create(path)?;
        write(&mut file)?;
        if durability == Durability::SyncedToDisk {
            file.sync_all()?;
        }
        Ok(())
    })();
    if written.is_err() {
        let _ = std::fs::remove_file(path);
    }
    written
}

pub fn move_into_place(from: &Path, to: &Path, durability: Durability) -> Result<()> {
    std::fs::rename(from, to)?;
    if durability == Durability::SyncedToDisk {
        let _ = sync_dir(folder_of(to));
    }
    Ok(())
}

pub fn remove_dir_if_there(dir: &Path) -> Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn remove_file_if_there(path: &Path) -> Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

pub fn sync_dir(dir: &Path) -> Result<()> {
    match File::open(dir)?.sync_all() {
        Err(e) if this_storage_syncs_no_folders(&e) => Ok(()),
        synced => synced,
    }
}

fn folder_of(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

fn this_storage_syncs_no_folders(e: &Error) -> bool {
    matches!(e.kind(), ErrorKind::InvalidInput | ErrorKind::Unsupported)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn an_atomic_write_makes_its_folder_and_leaves_only_the_new_file() {
        for durability in [Durability::SyncedToDisk, Durability::LeftToTheSystem] {
            let dir = crate::testing::temp_dir(&format!("atomic-{durability:?}"));
            let file = dir.join("made/for/it/record.json");
            write_atomic(&file, b"first", durability).unwrap();
            write_atomic(&file, b"second", durability).unwrap();
            assert_eq!(std::fs::read(&file).unwrap(), b"second");
            assert_eq!(names_in(file.parent().unwrap()), ["record.json"]);
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn a_write_that_cannot_take_its_place_leaves_what_was_there_and_no_other_file() {
        let dir = crate::testing::temp_dir("atomic-refused");
        let taken = dir.join("record.json");
        std::fs::create_dir_all(taken.join("a folder that is not empty")).unwrap();
        write_atomic(&taken, b"new", Durability::SyncedToDisk).unwrap_err();
        assert_eq!(names_in(&dir), ["record.json"]);
        assert!(taken.is_dir());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn two_writes_of_one_file_are_staged_apart() {
        let dir = crate::testing::temp_dir("atomic-two");
        let file = dir.join("record.json");
        let [first, second] = [&b"first"[..], b"second"]
            .map(|bytes| StagedWrite::beside(&file, bytes, Durability::LeftToTheSystem).unwrap());
        second.put_in_place().unwrap();
        first.discard();
        assert_eq!(std::fs::read(&file).unwrap(), b"second");
        assert_eq!(names_in(&dir), ["record.json"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_file_whose_writer_fails_is_removed_and_the_failure_is_reported() {
        let dir = crate::testing::temp_dir("whole-file-or-none");
        let file = dir.join("download.part");
        let refused = write_whole_file_or_none(&file, Durability::SyncedToDisk, |f| {
            f.write_all(b"half")?;
            Err(Error::other("cut off"))
        });
        assert_eq!(refused.unwrap_err().to_string(), "cut off");
        assert!(names_in(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
