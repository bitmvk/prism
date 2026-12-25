use serde::de::DeserializeOwned;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

pub(crate) enum KeptFile<T> {
    Missing,
    Read(T),
    Unread(Unread),
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Unread {
    SetAsideAs(String),
    StillInPlace,
}

impl<T: DeserializeOwned> KeptFile<T> {
    pub(crate) fn read(path: &Path) -> Self {
        let read = match std::fs::read(path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::Missing,
            Err(e) => Err(e.to_string()),
            Ok(bytes) => serde_json::from_slice(&bytes).map_err(|e| e.to_string()),
        };
        match read {
            Ok(kept) => Self::Read(kept),
            Err(why) => {
                eprintln!("prism: {} can't be read: {why}", path.display());
                Self::Unread(set_aside(path))
            }
        }
    }
}

impl Unread {
    pub(crate) fn a_new_one_may_take_its_place(&self) -> bool {
        matches!(self, Self::SetAsideAs(_))
    }

    pub(crate) fn warning(&self, called: &str) -> String {
        match self {
            Self::SetAsideAs(name) => format!(
                "Your {called} couldn't be read, so a new one was started (the old one is kept as {name})"
            ),
            Self::StillInPlace => format!(
                "Your {called} couldn't be read. The file is left alone, so nothing new is kept"
            ),
        }
    }
}

fn set_aside(path: &Path) -> Unread {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let aside = format!("{name}.corrupt-{}", crate::test_seam::wall_clock_secs());
    match std::fs::rename(path, path.with_file_name(&aside)) {
        Ok(()) => Unread::SetAsideAs(aside),
        Err(e) => {
            eprintln!("prism: {} can't be set aside: {e}", path.display());
            Unread::StillInPlace
        }
    }
}

pub(crate) fn files_oldest_first(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        files => files?.collect::<std::io::Result<Vec<_>>>()?,
    };
    files.sort_by_cached_key(|f| f.metadata().and_then(|m| m.modified()).ok());
    Ok(files.iter().map(|f| f.path()).collect())
}
