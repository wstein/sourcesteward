//! Recover only locks created by this finish operation.
use crate::error::{Error, Result};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

const MARKER: &str = "stw-task-finish-pending";

fn failed(error: impl std::fmt::Display) -> Error {
    Error::preflight(error.to_string())
}

fn same_open(file: &File, path: &Path) -> bool {
    file.metadata().is_ok_and(|open| {
        fs::symlink_metadata(path).is_ok_and(|current| {
            current.is_file() && open.dev() == current.dev() && open.ino() == current.ino()
        })
    })
}

pub(super) fn pending(admin: &Path) -> Result<bool> {
    match fs::symlink_metadata(admin.join(MARKER)) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(failed(error)),
    }
}

/// Refuse unknown or live locks; remove only links to the verified dead owner's marker.
pub(super) fn recover(admin: &Path, expected: &str) -> Result<()> {
    if !pending(admin)? {
        return Ok(());
    }
    let marker = admin.join(MARKER);
    let mut lease = crate::git_runner::open_owner_marker(&marker).map_err(failed)?;
    let meta = lease.metadata().map_err(failed)?;
    if !meta.is_file() || meta.uid() != crate::git_runner::effective_user_id() || meta.len() > 128 {
        return Err(Error::preflight(
            "cannot verify the interrupted finish marker",
        ));
    }
    lease
        .try_lock()
        .map_err(|_| Error::preflight("another finish is still running"))?;
    let mut binding = String::new();
    (&mut lease)
        .take(129)
        .read_to_string(&mut binding)
        .map_err(failed)?;
    if binding != expected || !same_open(&lease, &marker) {
        return Err(Error::preflight(
            "interrupted finish binding does not match",
        ));
    }
    // Compare against the open file too, so replacing the pathname does not grant ownership.
    let current = fs::symlink_metadata(&marker).map_err(failed)?;
    if current.dev() != meta.dev() || current.ino() != meta.ino() || !current.is_file() {
        return Err(Error::preflight("interrupted finish marker changed"));
    }
    let locks = [admin.join("HEAD.lock"), admin.join("index.lock")];
    for lock in &locks {
        match fs::symlink_metadata(lock) {
            Ok(_) if !same_open(&lease, lock) => {
                return Err(Error::preflight(format!(
                    "another process owns {}; inspect it before retrying",
                    lock.display()
                )))
            }
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                return Err(failed(error))
            }
            _ => {}
        }
    }
    for lock in &locks {
        if !same_open(&lease, &marker) {
            return Err(Error::preflight("interrupted finish marker changed"));
        }
        if same_open(&lease, lock) {
            fs::remove_file(lock).map_err(failed)?;
        }
    }
    if same_open(&lease, &marker) {
        fs::remove_file(&marker).map_err(failed)?;
    }
    Ok(())
}

pub(super) struct Locks {
    marker: PathBuf,
    head: PathBuf,
    index: PathBuf,
    _lease: File,
}

impl Locks {
    pub(super) fn acquire(admin: &Path, binding: &str) -> Result<Self> {
        let marker = admin.join(MARKER);
        let mut temporary = tempfile::NamedTempFile::new_in(admin).map_err(failed)?;
        temporary.as_file().try_lock_shared().map_err(failed)?;
        temporary.write_all(binding.as_bytes()).map_err(failed)?;
        temporary.as_file().sync_all().map_err(failed)?;
        let lease = temporary.persist_noclobber(&marker).map_err(failed)?;
        let locks = Self {
            marker,
            head: admin.join("HEAD.lock"),
            index: admin.join("index.lock"),
            _lease: lease,
        };
        crate::journal::kill_point("after-finish-marker");
        for (index, path) in [&locks.head, &locks.index].into_iter().enumerate() {
            if !same_open(&locks._lease, &locks.marker) {
                return Err(Error::preflight("finish marker changed"));
            }
            fs::hard_link(&locks.marker, path).map_err(failed)?;
            if !same_open(&locks._lease, &locks.marker) || !same_open(&locks._lease, path) {
                return Err(Error::preflight("finish marker changed"));
            }
            if index == 0 {
                crate::journal::kill_point("after-finish-head-lock");
            }
        }
        Ok(locks)
    }

    pub(super) fn release(self) -> Result<()> {
        if !same_open(&self._lease, &self.marker) {
            return Err(Error::preflight("finish marker changed"));
        }
        for path in [&self.head, &self.index] {
            match fs::symlink_metadata(path) {
                Ok(_) if !same_open(&self._lease, path) => {
                    return Err(Error::preflight(format!(
                        "another process owns {}; inspect it before retrying",
                        path.display()
                    )))
                }
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                    return Err(failed(error))
                }
                _ => {}
            }
        }
        for path in [&self.head, &self.index] {
            if !same_open(&self._lease, &self.marker) {
                return Err(Error::preflight("finish marker changed"));
            }
            if same_open(&self._lease, path) {
                fs::remove_file(path).map_err(failed)?;
            }
        }
        if !same_open(&self._lease, &self.marker) {
            return Err(Error::preflight("finish marker changed"));
        }
        fs::remove_file(&self.marker).map_err(failed)
    }
}

impl Drop for Locks {
    fn drop(&mut self) {
        for path in [&self.head, &self.index] {
            if same_open(&self._lease, path) && fs::remove_file(path).is_err() {
                return;
            }
        }
        if same_open(&self._lease, &self.marker) {
            let _ = fs::remove_file(&self.marker);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_symlinked_marker_is_not_followed_or_removed() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("other");
        let marker = dir.path().join(MARKER);
        fs::write(&target, "TASK generation").unwrap();
        std::os::unix::fs::symlink(&target, &marker).unwrap();
        assert!(recover(dir.path(), "TASK generation").is_err());
        assert_eq!(fs::read_to_string(&target).unwrap(), "TASK generation");
        assert!(fs::symlink_metadata(marker)
            .unwrap()
            .file_type()
            .is_symlink());
    }

    #[test]
    fn releasing_a_replaced_marker_reports_the_failure() {
        let dir = tempfile::tempdir().unwrap();
        let locks = Locks::acquire(dir.path(), "TASK generation").unwrap();
        let marker = dir.path().join(MARKER);
        let head = dir.path().join("HEAD.lock");
        fs::remove_file(&marker).unwrap();
        fs::remove_file(&head).unwrap();
        fs::write(&marker, "another owner").unwrap();
        fs::hard_link(&marker, &head).unwrap();
        assert!(locks.release().is_err());
        assert_eq!(fs::read_to_string(&head).unwrap(), "another owner");
    }

    #[test]
    fn dropping_a_replaced_marker_never_removes_someone_elses_locks() {
        let dir = tempfile::tempdir().unwrap();
        let locks = Locks::acquire(dir.path(), "TASK generation").unwrap();
        let marker = dir.path().join(MARKER);
        let head = dir.path().join("HEAD.lock");
        fs::remove_file(&marker).unwrap();
        fs::remove_file(&head).unwrap();
        fs::write(&marker, "another owner").unwrap();
        fs::hard_link(&marker, &head).unwrap();
        drop(locks);
        assert_eq!(fs::read_to_string(&head).unwrap(), "another owner");
        assert_eq!(fs::read_to_string(&marker).unwrap(), "another owner");
        assert!(
            !dir.path().join("index.lock").exists(),
            "our own lock was left behind"
        );
    }
}
