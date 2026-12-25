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

fn name_set_aside(path: &Path) -> String {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    format!("{name}.corrupt-")
}

pub(crate) fn an_earlier_one_was_set_aside(path: &Path) -> bool {
    let set_aside = name_set_aside(path);
    let is_one = |file: &PathBuf| {
        (file.file_name()).is_some_and(|n| n.to_string_lossy().starts_with(&set_aside))
    };
    let beside_it = path.parent().unwrap_or(Path::new(""));
    files_oldest_first(beside_it).map_or(true, |files| files.iter().any(is_one))
}

fn set_aside(path: &Path) -> Unread {
    let aside = name_set_aside(path) + &crate::test_seam::wall_clock_secs().to_string();
    match std::fs::rename(path, path.with_file_name(&aside)) {
        Ok(()) => Unread::SetAsideAs(aside),
        Err(e) => {
            eprintln!("prism: {} can't be set aside: {e}", path.display());
            Unread::StillInPlace
        }
    }
}

pub(crate) fn entries_of(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        entries => entries?.collect(),
    }
}

pub(crate) fn files_oldest_first(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = entries_of(dir)?;
    files.sort_by_cached_key(|f| f.metadata().and_then(|m| m.modified()).ok());
    Ok(files.iter().map(|f| f.path()).collect())
}
