//! File tracking in the index of a plain Git worktree.
use std::fs;
use std::path::{Component, Path, PathBuf};

use super::domain::{Disk, File, FileStore, Step, Tracked};
use crate::error::{Error, Result};
use crate::git_runner::{self, WorktreeOp};

pub(crate) struct GitFiles {
    top: PathBuf,
}

/// The path of `arg`, typed in `cwd`, from the root of the worktree. `None`: not a file inside it.
pub(crate) fn inside(top: &Path, cwd: &Path, arg: &str) -> Option<String> {
    if arg.is_empty() || arg.ends_with('/') {
        return None;
    }
    let mut path = PathBuf::new();
    for part in cwd.join(arg).components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                path.pop();
            }
            other => path.push(other),
        }
    }
    let path = path.strip_prefix(top).ok()?;
    let mut at = top.to_path_buf();
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        if part.as_os_str().eq_ignore_ascii_case(".git") {
            return None;
        }
        at.push(part);
        // neither a link nor another repository between the root and the file
        if parts.peek().is_some() && (at.is_symlink() || at.join(".git").exists()) {
            return None;
        }
    }
    path.to_str().filter(|p| !p.is_empty()).map(str::to_owned)
}

impl GitFiles {
    pub(crate) fn new(top: PathBuf) -> Self {
        Self { top }
    }

    fn git(&self, op: WorktreeOp) -> Result<Vec<u8>> {
        Ok(git_runner::shared()
            .run_sync_pin(&self.top, op)
            .map_err(|e| Error::repository(e.to_string()))?
            .stdout)
    }

    /// Tracked paths whose worktree differs. `git diff` refreshes the index it reads, so it gets a
    /// copy that keeps the file time: the real index stays as it is.
    fn edited(&self, index: &Path) -> Result<Vec<Vec<u8>>> {
        if !index.exists() {
            return Ok(Vec::new());
        }
        let dir = tempfile::tempdir()?;
        let copy = dir.path().join("index");
        fs::copy(index, &copy)?;
        let time = fs::metadata(index)?.modified()?;
        fs::File::options()
            .write(true)
            .open(&copy)?
            .set_modified(time)?;
        Ok(names(&self.git(WorktreeOp::WorktreeChanges(copy))?))
    }
}

fn names(listed: &[u8]) -> Vec<Vec<u8>> {
    listed
        .split(|b| *b == 0)
        .filter(|name| !name.is_empty())
        .map(<[u8]>::to_vec)
        .collect()
}

impl FileStore for GitFiles {
    type Error = Error;

    fn inspect(&mut self, paths: &[String]) -> Result<Vec<File>> {
        use gix::index::entry::{Flags, Stage};
        let repo = crate::repo::open(&self.top)?;
        let index = repo
            .index_or_empty()
            .map_err(|e| Error::repository(e.to_string()))?;
        let head = match repo.head()?.is_unborn() {
            true => None,
            false => Some(repo.head_tree()?),
        };
        let untracked = names(&self.git(WorktreeOp::Untracked { ignored: false })?);
        let edited = self.edited(&repo.index_path())?;
        paths
            .iter()
            .map(|path| {
                let name = path.as_bytes();
                let record = match &head {
                    Some(tree) => tree.clone().peel_to_entry_by_path(path)?,
                    None => None,
                }
                .filter(|entry| !entry.mode().is_tree());
                let entry = index.entry_by_path_and_stage(name.into(), Stage::Unconflicted);
                let conflicted = [Stage::Base, Stage::Ours, Stage::Theirs]
                    .into_iter()
                    .any(|stage| index.entry_by_path_and_stage(name.into(), stage).is_some());
                let tracked = match entry {
                    _ if conflicted => Tracked::Unresolved,
                    None => Tracked::No,
                    Some(e) if e.flags.contains(Flags::INTENT_TO_ADD) => Tracked::Intent,
                    Some(e) => match &record {
                        Some(r)
                            if r.object_id() == e.id
                                && u32::from(r.mode().value()) == e.mode.bits() =>
                        {
                            Tracked::Clean
                        }
                        _ => Tracked::Staged,
                    },
                };
                let disk = match self.top.join(path).symlink_metadata() {
                    Ok(meta) if meta.is_dir() => Disk::Folder,
                    Ok(_) => Disk::File,
                    Err(_) => Disk::Missing,
                };
                Ok(File {
                    path: path.clone(),
                    recorded: record.is_some(),
                    tracked,
                    disk,
                    ignored: tracked == Tracked::No
                        && disk == Disk::File
                        && !untracked.iter().any(|u| u == name),
                    edited: edited.iter().any(|e| e == name),
                })
            })
            .collect()
    }

    fn apply(&mut self, step: Step, paths: &[String]) -> Result<()> {
        self.git(WorktreeOp::Files {
            step,
            paths: paths.to_vec(),
        })?;
        Ok(())
    }
}
