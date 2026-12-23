//! The stale entry of a loose ref on a shared volume: `lstat` finds a file, `open` says "no such file", the
//! directory does not list the name. It stays until the name is removed or renamed, and either call fails with
//! "no such file" and drops the entry; Git then reads `packed-refs`. stw renames, under the lock of the ref, to a
//! free name outside `refs/`: a file that turns out to be real is moved, not deleted, and is put back without
//! writing over anything. No ref value is written and `packed-refs` is not changed.
use std::ffi::OsStr;
use std::fs::OpenOptions;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use gix::bstr::ByteSlice;
use gix::ObjectId;

use super::{escape, packed, read_start, reflog, Source, PACKED};
use crate::git_runner::{self, GitError, Op, WorktreeOp};

/// The bounds of one call: refs of `packed-refs` looked at, stale entries handled, names on the stderr line.
const MAX_LOOKED: usize = 20_000;
const MAX_STALE: usize = 4096;
const MAX_NAMED: usize = 8;

/// What a name is, by `lstat`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    File,
    Dir,
    Link,
    Other,
}

/// The calls on a loose ref. A normal file system cannot hold a stale entry, so tests put their own in place.
pub(super) trait RefFs {
    fn lstat(&self, path: &Path) -> io::Result<Kind>;
    /// The start of the file.
    fn read(&self, path: &Path) -> io::Result<Vec<u8>>;
    /// Whether the directory of `path` lists its name.
    fn listed(&self, path: &Path) -> io::Result<bool>;
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
}

pub(super) struct RealFs;

impl RefFs for RealFs {
    fn lstat(&self, path: &Path) -> io::Result<Kind> {
        let kind = std::fs::symlink_metadata(path)?.file_type();
        Ok(if kind.is_file() {
            Kind::File
        } else if kind.is_dir() {
            Kind::Dir
        } else if kind.is_symlink() {
            Kind::Link
        } else {
            Kind::Other
        })
    }

    fn read(&self, path: &Path) -> io::Result<Vec<u8>> {
        read_start(path, 1024)
    }

    fn listed(&self, path: &Path) -> io::Result<bool> {
        let (Some(dir), Some(name)) = (path.parent(), path.file_name()) else {
            return Ok(false);
        };
        for entry in std::fs::read_dir(dir)? {
            if entry?.file_name() == OsStr::new(name) {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        std::fs::rename(from, to)
    }
}

/// What one call did.
#[derive(Debug, Default)]
pub(super) struct Cleared {
    pub cleared: Vec<String>,
    /// Stale or moved entries that stay for the person, each with the reason.
    pub left: Vec<(String, String)>,
}

impl Cleared {
    /// The one line for stderr.
    pub fn line(&self) -> Option<String> {
        let mut parts = Vec::new();
        if !self.cleared.is_empty() {
            parts.push(format!(
                "cleared {} stale ref {}, packed-refs answers again: {}",
                self.cleared.len(),
                entries(self.cleared.len()),
                named(self.cleared.iter().map(|n| escape(n)))
            ));
        }
        if !self.left.is_empty() {
            parts.push(format!(
                "did not clear {} stale ref {}: {}",
                self.left.len(),
                entries(self.left.len()),
                named(
                    self.left
                        .iter()
                        .map(|(n, why)| format!("{} ({})", escape(n), escape(why)))
                )
            ));
        }
        (!parts.is_empty()).then(|| format!("stw: {}", parts.join("; ")))
    }
}

fn entries(n: usize) -> &'static str {
    if n == 1 {
        "entry"
    } else {
        "entries"
    }
}

fn named(items: impl ExactSizeIterator<Item = String>) -> String {
    let more = items.len().saturating_sub(MAX_NAMED);
    let mut out = items.take(MAX_NAMED).collect::<Vec<_>>().join(", ");
    if more > 0 {
        out += &format!(" and {more} more");
    }
    out
}

/// The refs `packed-refs` names, `wanted` first, then those of stw.
fn candidates(common: &Path, wanted: &[&str]) -> Vec<String> {
    let Ok(content) = read_start(&common.join(PACKED), 64 << 20) else {
        return Vec::new();
    };
    let mut names: Vec<String> = content
        .lines()
        .filter_map(|line| {
            let (id, name) = line.split_once_str(" ")?;
            ObjectId::from_hex(id).ok()?;
            // a full, well-formed name: it becomes a path
            let name = gix::refs::FullName::try_from(name.as_bstr()).ok()?;
            let name = name.as_bstr().to_str().ok()?;
            name.starts_with("refs/").then(|| name.to_string())
        })
        .collect();
    names.sort_by_key(|n| {
        if wanted.contains(&n.as_str()) {
            0
        } else if n.starts_with("refs/stw/") {
            1
        } else {
            2
        }
    });
    names.truncate(MAX_LOOKED);
    names
}

fn stale(fs: &dyn RefFs, path: &Path) -> bool {
    // the file is opened right after `lstat`: a file that is there is read, which also keeps its entry fresh
    matches!(fs.lstat(path), Ok(Kind::File))
        && matches!(fs.read(path), Err(e) if e.kind() == ErrorKind::NotFound)
        && match fs.listed(path) {
            Ok(listed) => !listed,
            Err(e) => e.kind() == ErrorKind::NotFound,
        }
}

/// The value Git will read once the entry is gone, or why the entry has to stay.
fn packed_value(repo: &gix::Repository, name: &str) -> Result<ObjectId, &'static str> {
    let common = repo.common_dir();
    let id = match packed(common, name) {
        Source::Value(id) if !id.is_null() => id,
        _ => return Err("packed-refs has no value for it"),
    };
    if !repo.has_object(id) {
        return Err("the object of the packed value is missing");
    }
    match reflog(common, name) {
        Source::Value(last) if last == id => Ok(id),
        Source::Value(_) => Err("the reflog ends at another value than packed-refs"),
        Source::Unreadable => Err("its reflog cannot be read"),
        // no entry at all is fine; a last entry without a value is a deletion
        Source::Nothing => match std::fs::read(common.join("logs").join(name)) {
            Ok(log) if !log.trim().is_empty() => {
                Err("the reflog ends at another value than packed-refs")
            }
            _ => Ok(id),
        },
    }
}

/// The lock of Git on one ref; removed when dropped.
struct RefLock(PathBuf);

impl RefLock {
    fn take(path: &Path) -> io::Result<RefLock> {
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        let lock = PathBuf::from(lock);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&lock)?;
        Ok(RefLock(lock))
    }
}

impl Drop for RefLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Where a name is moved to, below the common directory.
fn aside(common: &Path) -> PathBuf {
    common.join("stw").join("stale-refs")
}

/// A file that a rename moved and that was not put back: the run was interrupted, or a newer file took its place.
pub(super) struct Moved {
    pub refname: String,
    pub file: PathBuf,
}

/// The files below `stale-refs/`, each with the ref its name stands for.
pub(super) fn moved(common: &Path) -> Vec<Moved> {
    let Ok(entries) = std::fs::read_dir(aside(common)) else {
        return Vec::new();
    };
    let mut out: Vec<Moved> = entries
        .filter_map(|entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            // `<leaf>.<pid>.<i>`, see `free_name`
            let leaf = name.to_str()?.rsplitn(3, '.').nth(2)?;
            let refname = decode_leaf(leaf);
            gix::refs::FullName::try_from(refname.as_str()).ok()?;
            refname.starts_with("refs/").then(|| Moved {
                refname,
                file: entry.path(),
            })
        })
        .take(MAX_STALE)
        .collect();
    out.sort_by(|a, b| a.file.cmp(&b.file));
    out
}

fn decode_leaf(leaf: &str) -> String {
    leaf.replace("%2F", "/").replace("%25", "%")
}

/// A name in `dir` that nothing has.
fn free_name(dir: &Path, refname: &str) -> io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let leaf = refname.replace('%', "%25").replace('/', "%2F");
    for i in 0..100 {
        let path = dir.join(format!("{leaf}.{}.{i}", std::process::id()));
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(path),
            Err(e) => return Err(e),
            Ok(_) => {}
        }
    }
    Err(io::Error::other("no free name"))
}

/// The rename worked, so there was a file: back to its name, never over another one.
fn put_back(moved: &Path, path: &Path) -> String {
    let back = match std::fs::hard_link(moved, path) {
        Ok(()) => {
            let _ = std::fs::remove_file(moved);
            true
        }
        Err(e) if e.kind() == ErrorKind::AlreadyExists => false,
        // a file system without hard links
        Err(_) => rename_noreplace(moved, path).is_ok(),
    };
    if back {
        "its file was there after all and was put back".to_string()
    } else {
        format!(
            "its file was there after all and could not be put back; it is kept as {}",
            moved.display()
        )
    }
}

#[cfg(any(target_os = "linux", target_vendor = "apple"))]
fn rename_noreplace(from: &Path, to: &Path) -> io::Result<()> {
    use rustix::fs::{renameat_with, RenameFlags, CWD};
    Ok(renameat_with(CWD, from, CWD, to, RenameFlags::NOREPLACE)?)
}

#[cfg(not(any(target_os = "linux", target_vendor = "apple")))]
fn rename_noreplace(_: &Path, _: &Path) -> io::Result<()> {
    Err(ErrorKind::Unsupported.into())
}

/// Whether Git now gets `id` for `name`. Git is not asked for a ref on a blob or tree, nor where the runner does
/// not start it (a `filter.*` key in the repository, no usable `git`): there the loose name has to be gone, which
/// is what Git needs to read `packed-refs`.
fn confirmed(fs: &dyn RefFs, repo: &gix::Repository, name: &str, id: ObjectId) -> bool {
    let gone = || matches!(fs.lstat(&repo.common_dir().join(name)), Err(e) if e.kind() == ErrorKind::NotFound);
    let commit = repo
        .find_object(id)
        .ok()
        .and_then(|o| o.peel_to_kind(gix::object::Kind::Commit).ok())
        .map(|c| c.id);
    let Some(commit) = commit else {
        return gone();
    };
    let dir = repo.workdir().unwrap_or_else(|| repo.git_dir());
    let ask = Op::Worktree(WorktreeOp::ResolveCommit(name.to_string()));
    match git_runner::shared().run(dir, ask) {
        Ok(out) => out.stdout.trim() == commit.to_string().as_bytes(),
        Err(GitError::Exit { .. }) => false,
        Err(_) => gone(),
    }
}

/// After a failure: whether there is nothing left to report, because the entry is gone and Git reads the ref (or
/// the ref was deleted). A `git pack-refs` on the other side can change both values while stw looks.
fn settled(fs: &dyn RefFs, repo: &gix::Repository, name: &str) -> bool {
    let path = repo.common_dir().join(name);
    if stale(fs, &path) {
        return false;
    }
    let gone = || matches!(fs.lstat(&path), Err(e) if e.kind() == ErrorKind::NotFound);
    let dir = repo.workdir().unwrap_or_else(|| repo.git_dir());
    let ask = Op::Worktree(WorktreeOp::ResolveCommit(name.to_string()));
    match git_runner::shared().run(dir, ask) {
        Ok(_) => true,
        // no commit for Git: a ref on a blob or tree, or a deleted one; either way no loose name is in the way
        Err(GitError::Exit { .. }) => {
            gone()
                && match packed(repo.common_dir(), name) {
                    Source::Value(id) => repo
                        .find_object(id)
                        .ok()
                        .is_some_and(|o| o.peel_to_kind(gix::object::Kind::Commit).is_err()),
                    Source::Nothing => true,
                    Source::Unreadable => false,
                }
        }
        Err(_) => gone(),
    }
}

enum Outcome {
    /// Not stale (any more).
    Nothing,
    Cleared,
    /// Not cleared; not reported when the ref can be read by now.
    Left(String),
    /// The rename moved a file: always reported.
    Moved(String),
}

fn clear_one(fs: &dyn RefFs, repo: &gix::Repository, name: &str) -> Outcome {
    let path = repo.common_dir().join(name);
    if !stale(fs, &path) {
        return Outcome::Nothing;
    }
    if let Err(why) = packed_value(repo, name) {
        return Outcome::Left(why.into());
    }
    let lock = match RefLock::take(&path) {
        Ok(lock) => lock,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {
            return Outcome::Left("a lock file is there".into())
        }
        Err(e) => return Outcome::Left(format!("it cannot be locked ({e})")),
    };
    // again, under the lock
    if !stale(fs, &path) {
        return Outcome::Nothing;
    }
    let id = match packed_value(repo, name) {
        Ok(id) => id,
        Err(why) => return Outcome::Left(why.into()),
    };
    let aside = aside(repo.common_dir());
    let to = match free_name(&aside, name) {
        Ok(to) => to,
        Err(e) => return Outcome::Left(format!("there is no place to move it to ({e})")),
    };
    let outcome = match fs.rename(&path, &to) {
        Err(e) if e.kind() == ErrorKind::NotFound => None,
        Err(e) => Some(Outcome::Left(format!("renaming it fails ({e})"))),
        Ok(()) => Some(Outcome::Moved(put_back(&to, &path))),
    };
    // only when empty
    let _ = std::fs::remove_dir(&aside);
    drop(lock);
    match outcome {
        Some(outcome) => outcome,
        None if confirmed(fs, repo, name, id) => Outcome::Cleared,
        None => Outcome::Left("Git still does not read the packed value".into()),
    }
}

/// Clear every stale entry of a ref that `packed-refs` names.
pub(super) fn clear(fs: &dyn RefFs, repo: &gix::Repository, wanted: &[&str]) -> Cleared {
    let mut out = Cleared::default();
    for name in candidates(repo.common_dir(), wanted) {
        if out.cleared.len() + out.left.len() >= MAX_STALE {
            break;
        }
        match clear_one(fs, repo, &name) {
            Outcome::Nothing => {}
            Outcome::Cleared => out.cleared.push(name),
            Outcome::Left(why) if !settled(fs, repo, &name) => out.left.push((name, why)),
            Outcome::Left(_) => {}
            Outcome::Moved(why) => out.left.push((name, why)),
        }
    }
    out
}

#[cfg(test)]
mod tests;
