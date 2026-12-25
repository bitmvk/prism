use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) struct EncoderOutput {
    path: PathBuf,
}

impl EncoderOutput {
    pub(crate) fn of_its_own_in(dir: &Path) -> Self {
        static ENCODED_BY_THIS_PROCESS: AtomicU64 = AtomicU64::new(0);
        let nth = ENCODED_BY_THIS_PROCESS.fetch_add(1, Ordering::Relaxed);
        Self {
            path: dir.join(format!("export-{nth}.heic.tmp")),
        }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for EncoderOutput {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_photos_encoded_at_once_are_written_apart_and_neither_file_is_left() {
        let dir = std::env::temp_dir().join(format!("prism-heic-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let [first, second] = [(); 2].map(|()| EncoderOutput::of_its_own_in(&dir));
        std::fs::write(first.path(), b"first").unwrap();
        std::fs::write(second.path(), b"second").unwrap();
        drop(second);
        assert_eq!(std::fs::read(first.path()).unwrap(), b"first");
        drop(first);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        std::fs::remove_dir(&dir).unwrap();
    }
}
