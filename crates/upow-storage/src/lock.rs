//! Cross-platform OS-level exclusive writer lock (`std::fs::File::try_lock`, Rust 1.89+).
//! Automatically released by the OS on process exit or crash (unlike PID files).

use std::fs::{File, OpenOptions};
use std::path::{Path, PathBuf};

use crate::error::StorageError;

pub struct DirWriterLock {
    file: File,
    lock_path: PathBuf,
}

impl DirWriterLock {
    pub fn acquire(data_dir: &Path) -> Result<Self, StorageError> {
        std::fs::create_dir_all(data_dir)?;
        let canon = std::fs::canonicalize(data_dir).unwrap_or_else(|_| data_dir.to_path_buf());
        let lock_path = canon.join("LOCK");
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { file, lock_path }),
            Err(std::fs::TryLockError::WouldBlock) => Err(StorageError::WriterLockBusy(
                lock_path.display().to_string(),
            )),
            Err(std::fs::TryLockError::Error(e)) => Err(StorageError::IoOrDb(e.to_string())),
        }
    }

    pub fn path(&self) -> &Path {
        &self.lock_path
    }
}

impl Drop for DirWriterLock {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}
