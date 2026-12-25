use crate::test_seam::{At, reached};
use prism_core::poison;
use std::fs::{File, OpenOptions, TryLockError};
use std::path::{Path, PathBuf};
use std::sync::{RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::{Duration, Instant};

const TRIES_THE_LOCK_AGAIN_AFTER: Duration = Duration::from_millis(2);

pub(super) struct MasksInUse {
    lock_file: PathBuf,
    by_this_process: RwLock<()>,
}

pub(super) struct Held<InThisProcess> {
    _in_this_process: InThisProcess,
    _in_every_process: Option<File>,
}

#[derive(Debug)]
pub(super) struct AnotherWindowIsBusy;

impl From<AnotherWindowIsBusy> for std::io::Error {
    fn from(_: AnotherWindowIsBusy) -> Self {
        Self::new(
            std::io::ErrorKind::WouldBlock,
            "another Prism window is busy with the masks",
        )
    }
}

impl MasksInUse {
    pub(super) fn locked_by(lock_file: PathBuf) -> Self {
        Self {
            lock_file,
            by_this_process: RwLock::default(),
        }
    }

    pub(super) fn keep_every_mask(
        &self,
        at_most: Duration,
    ) -> Result<Held<RwLockReadGuard<'_, ()>>, AnotherWindowIsBusy> {
        let every_process = lock_if_possible(&self.lock_file, File::try_lock_shared, at_most)?;
        Ok(self.keep_every_mask_from_this_process(every_process))
    }

    pub(super) fn keep_every_mask_unless_it_takes_longer_than(
        &self,
        at_most: Duration,
    ) -> Held<RwLockReadGuard<'_, ()>> {
        self.keep_every_mask(at_most)
            .unwrap_or_else(|AnotherWindowIsBusy| self.keep_every_mask_from_this_process(None))
    }

    fn keep_every_mask_from_this_process(
        &self,
        every_process: Option<File>,
    ) -> Held<RwLockReadGuard<'_, ()>> {
        Held {
            _in_this_process: poison::read(&self.by_this_process),
            _in_every_process: every_process,
        }
    }

    pub(super) fn delete_masks_nobody_uses(
        &self,
        at_most: Duration,
    ) -> Result<Held<RwLockWriteGuard<'_, ()>>, AnotherWindowIsBusy> {
        let every_process = lock_if_possible(&self.lock_file, File::try_lock, at_most)?;
        Ok(Held {
            _in_this_process: poison::write(&self.by_this_process),
            _in_every_process: every_process,
        })
    }
}

fn lock_if_possible(
    lock_file: &Path,
    try_lock: fn(&File) -> Result<(), TryLockError>,
    at_most: Duration,
) -> Result<Option<File>, AnotherWindowIsBusy> {
    let opened = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(lock_file);
    let Ok(file) = opened else {
        return Ok(None);
    };
    let deadline = Instant::now() + at_most;
    loop {
        match try_lock(&file) {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::Error(_)) => return Ok(None),
            Err(TryLockError::WouldBlock) if Instant::now() >= deadline => {
                return Err(AnotherWindowIsBusy);
            }
            Err(TryLockError::WouldBlock) => {
                reached(At::AnotherWindowUsesTheMasks);
                std::thread::sleep(TRIES_THE_LOCK_AGAIN_AFTER);
            }
        }
    }
}
