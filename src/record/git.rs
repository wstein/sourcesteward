//! File tracking in the index of a plain Git worktree.
use std::collections::BTreeSet;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::path::{Component, Path, PathBuf};

use super::domain::{Disk, File, FileStore, Step, Tracked};
use crate::error::{Error, Result};
use crate::git_runner::{self, WorktreeOp};

// The core takes a path as an opaque key. A name that is not UTF-8 is carried as NUL, which no
// path holds, and its bytes in hex.
pub(crate) fn key(name: Vec<u8>) -> String {
    String::from_utf8(name).unwrap_or_else(|name| {
        let hex = name.as_bytes().iter().map(|b| format!("{b:02x}"));
        std::iter::once("\0".to_owned()).chain(hex).collect()
    })
}

/// The name of a `key` as the file system and Git know it.
pub(crate) fn name(key: &str) -> Vec<u8> {
    let Some(hex) = key.strip_prefix('\0') else {
        return key.as_bytes().to_vec();
    };
    let byte = |at| {
        hex.get(at..at + 2)
            .and_then(|h| u8::from_str_radix(h, 16).ok())
    };
    (0..hex.len()).step_by(2).filter_map(byte).collect()
}

/// A `key` for messages.
pub(crate) fn shown(key: &str) -> String {
    String::from_utf8_lossy(&name(key)).into_owned()
}

/// Where the file of a `key` is.
pub(crate) fn place(top: &Path, key: &str) -> PathBuf {
    top.join(std::ffi::OsString::from_vec(name(key)))
}

/// Whether a folder above the file of `key` is a link.
pub(crate) fn linked(top: &Path, key: &str) -> bool {
    let at = place(top, key);
    let above = at.ancestors().skip(1);
    above.take_while(|at| *at != top).any(Path::is_symlink)
}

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
    pub(super) fn edited(&self, index: &Path) -> Result<Vec<Vec<u8>>> {
        if !index.exists() {
            return Ok(Vec::new());
        }
        let dir = tempfile::tempdir()
            .map_err(|e| Error::repository(format!("{}: {e}", std::env::temp_dir().display())))?;
        let copy = dir.path().join("index");
        fs::copy(index, &copy).map_err(|e| {
            Error::repository(format!("{} -> {}: {e}", index.display(), copy.display()))
        })?;
        let time = fs::metadata(index)
            .and_then(|m| m.modified())
            .map_err(|e| Error::repository(format!("{}: {e}", index.display())))?;
        fs::File::options()
            .write(true)
            .open(&copy)
            .and_then(|f| f.set_modified(time))
            .map_err(|e| Error::repository(format!("{}: {e}", copy.display())))?;
        Ok(names(&self.git(WorktreeOp::RecordChanges(copy))?))
    }
}

type Files = std::collections::BTreeMap<Vec<u8>, (u32, gix::ObjectId)>;

/// Every file of `tree`, its path after `prefix`.
fn tree_files(tree: &gix::Tree<'_>, prefix: &[u8], found: &mut Files) -> Result<()> {
    let files = tree
        .traverse()
        .breadthfirst
        .files()
        .map_err(|e| Error::repository(e.to_string()))?;
    for entry in files.into_iter().filter(|entry| !entry.mode.is_tree()) {
        found.insert(
            [prefix, &entry.filepath].concat(),
            (u32::from(entry.mode.value()), entry.oid),
        );
    }
    Ok(())
}

/// Mode and object of every file of `tree`.
pub(crate) fn files_of(tree: &gix::Tree<'_>) -> Result<Files> {
    let mut found = Files::new();
    tree_files(tree, b"", &mut found)?;
    Ok(found)
}

/// Mode and object of every file in the last commit; nothing before the first one.
pub(crate) fn recorded(repo: &gix::Repository) -> Result<Files> {
    let mut found = Files::new();
    if !repo.head()?.is_unborn() {
        tree_files(&repo.head_tree()?, b"", &mut found)?;
    }
    Ok(found)
}

/// One file of an index.
#[derive(Clone, Copy)]
pub(crate) struct Listed {
    pub(crate) mode: u32,
    pub(crate) id: gix::ObjectId,
    pub(crate) intent: bool,
}

/// The files of `index` by path and conflict stage. A sparse index names a whole folder outside
/// the checkout in one entry: its files are listed here one by one.
pub(crate) fn listed(
    repo: &gix::Repository,
    index: &gix::index::File,
) -> Result<std::collections::BTreeMap<(Vec<u8>, u32), Listed>> {
    use gix::index::entry::{Flags, Mode};
    let mut found = std::collections::BTreeMap::new();
    for entry in index.entries() {
        let path = entry.path(index).to_vec();
        if entry.mode != Mode::DIR {
            let intent = entry.flags.contains(Flags::INTENT_TO_ADD);
            let (mode, id) = (entry.mode.bits(), entry.id);
            found.insert((path, entry.stage_raw()), Listed { mode, id, intent });
            continue;
        }
        let tree = repo
            .find_tree(entry.id)
            .map_err(|e| Error::repository(e.to_string()))?;
        let mut files = Files::new();
        tree_files(&tree, &path, &mut files)?;
        found.extend(files.into_iter().map(|(path, (mode, id))| {
            let intent = false;
            ((path, 0), Listed { mode, id, intent })
        }));
    }
    Ok(found)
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

    fn changes(&mut self, named: &[String]) -> Result<Vec<File>> {
        let repo = crate::repo::open(&self.top)?;
        let recorded = recorded(&repo)?;
        let index = repo
            .index_or_empty()
            .map_err(|e| Error::repository(e.to_string()))?;
        let mut staged = recorded.clone();
        let mut paths: BTreeSet<Vec<u8>> = named.iter().map(|path| name(path)).collect();
        for ((path, _), entry) in listed(&repo, &index)? {
            if staged.remove(&path) != Some((entry.mode, entry.id)) {
                paths.insert(path);
            }
        }
        paths.extend(staged.into_keys());
        paths.extend(self.edited(&repo.index_path())?);
        paths.extend(names(&self.git(WorktreeOp::Untracked { ignored: false })?));
        let paths: Vec<String> = paths.into_iter().map(key).collect();
        self.inspect(&paths)
    }

    fn inspect(&mut self, paths: &[String]) -> Result<Vec<File>> {
        let repo = crate::repo::open(&self.top)?;
        let index = repo
            .index_or_empty()
            .map_err(|e| Error::repository(e.to_string()))?;
        let head = recorded(&repo)?;
        let index = listed(&repo, &index)?;
        let untracked: BTreeSet<_> = names(&self.git(WorktreeOp::Untracked { ignored: false })?)
            .into_iter()
            .collect();
        let edited: BTreeSet<_> = self.edited(&repo.index_path())?.into_iter().collect();
        paths
            .iter()
            .map(|path| {
                let bytes = name(path);
                let bytes = bytes.as_slice();
                let record = head.get(bytes);
                let entry = index.get(&(bytes.to_vec(), 0));
                let conflicted = (1..=3).any(|stage| index.contains_key(&(bytes.to_vec(), stage)));
                let tracked = match entry {
                    _ if conflicted => Tracked::Unresolved,
                    None => Tracked::No,
                    Some(e) if e.intent => Tracked::Intent,
                    Some(e) if record == Some(&(e.mode, e.id)) => Tracked::Clean,
                    Some(_) => Tracked::Staged,
                };
                let module = entry.map(|e| e.mode).or(record.map(|r| r.0)) == Some(0o160000);
                let held = entry.is_some() || record.is_some();
                let disk = match place(&self.top, path).symlink_metadata() {
                    _ if held && !module && linked(&self.top, path) => Disk::Replaced,
                    Ok(meta) if meta.is_dir() && module => Disk::Module,
                    Ok(meta) if meta.is_dir() && held => Disk::Replaced,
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
                        && !untracked.contains(bytes),
                    edited: edited.contains(bytes),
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
