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
        Self::read_as(path, |bytes| serde_json::from_slice(bytes))
    }
}

impl<T> KeptFile<T> {
    pub(crate) fn read_as(
        path: &Path,
        from_json: impl FnOnce(&[u8]) -> serde_json::Result<T>,
    ) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == ErrorKind::NotFound => return Self::Missing,
            Err(e) => {
                eprintln!("prism: {} can't be read: {e}", path.display());
                return Self::Unread(Unread::StillInPlace);
            }
        };
        from_json(&bytes).map_or_else(
            |e| {
                eprintln!("prism: {} is damaged: {e}", path.display());
                Self::Unread(set_aside(path))
            },
            Self::Read,
        )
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
    let beside_it = path.parent().unwrap_or(Path::new(""));
    entries_of(beside_it).map_or(true, |entries| {
        (entries.iter()).any(|e| e.file_name().to_string_lossy().starts_with(&set_aside))
    })
}

fn set_aside(path: &Path) -> Unread {
    let moved = reserve_a_name_to_set_aside(path).and_then(|name| {
        let aside = path.with_file_name(&name);
        std::fs::rename(path, &aside)
            .inspect_err(|_| drop(std::fs::remove_file(&aside)))
            .map(|()| name)
    });
    match moved {
        Ok(name) => Unread::SetAsideAs(name),
        Err(e) => {
            eprintln!("prism: {} can't be set aside: {e}", path.display());
            Unread::StillInPlace
        }
    }
}

fn reserve_a_name_to_set_aside(path: &Path) -> std::io::Result<String> {
    let first = name_set_aside(path) + &crate::test_seam::wall_clock_secs().to_string();
    let mut name = first.clone();
    let mut taken = 0;
    loop {
        match std::fs::File::create_new(path.with_file_name(&name)) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {
                taken += 1;
                name = format!("{first}-{}", taken + 1);
            }
            created => return created.map(|_| name),
        }
    }
}

pub(crate) fn entries_of(dir: &Path) -> std::io::Result<Vec<std::fs::DirEntry>> {
    match std::fs::read_dir(dir) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(Vec::new()),
        entries => entries?.collect(),
    }
}

pub(crate) fn files_in(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let files = entries_of(dir)?
        .into_iter()
        .filter(|e| !e.file_type().is_ok_and(|t| t.is_dir()));
    Ok(files.map(|f| f.path()).collect())
}

pub(crate) fn files_oldest_first(dir: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut files = files_in(dir)?;
    files.sort_by_cached_key(|f| f.symlink_metadata().and_then(|m| m.modified()).ok());
    Ok(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use prism_core::testing::temp_dir;

    fn names_in(dir: &Path) -> Vec<String> {
        let files = files_oldest_first(dir).unwrap();
        let names = files
            .iter()
            .map(|f| f.file_name().unwrap().to_string_lossy().into_owned());
        let mut names: Vec<String> = names.collect();
        names.sort();
        names
    }

    #[test]
    fn a_file_set_aside_never_takes_the_place_of_an_earlier_one() {
        let dir = temp_dir("set-aside-twice");
        let file = dir.join("list.json");
        crate::test_seam::set_wall_clock_secs(7);
        for text in ["first", "second", "third"] {
            std::fs::write(&file, text).unwrap();
            let KeptFile::Unread(Unread::SetAsideAs(name)) = KeptFile::<()>::read(&file) else {
                panic!("{text} is set aside");
            };
            assert_eq!(std::fs::read_to_string(dir.join(name)).unwrap(), text);
        }
        assert_eq!(
            names_in(&dir),
            [
                "list.json.corrupt-7",
                "list.json.corrupt-7-2",
                "list.json.corrupt-7-3"
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_can_not_be_read_stays_where_it_is() {
        use std::os::unix::fs::PermissionsExt;
        let dir = temp_dir("kept-unreadable");
        let file = dir.join("list.json");
        std::fs::write(&file, "null").unwrap();
        let allow = |mode| std::fs::set_permissions(&file, PermissionsExt::from_mode(mode));
        allow(0o000).unwrap();
        assert!(matches!(
            KeptFile::<()>::read(&file),
            KeptFile::Unread(Unread::StillInPlace)
        ));
        assert_eq!(names_in(&dir), ["list.json"]);
        allow(0o600).unwrap();
        assert!(matches!(KeptFile::<()>::read(&file), KeptFile::Read(())));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
