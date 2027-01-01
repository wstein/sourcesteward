//! What a Task changed, from its base to its checkout: files and lines, saved, unsaved and untracked. Reads only,
//! starts no program, and stops at its limits with "unknown" rather than a part of the answer.
use crate::error::{Error, Result};
use crate::patch_id;
use crate::task::changes::{self, Disk, Sides};
use crate::task::domain::State;
use crate::task_storage::store::commit;
pub(crate) use crate::task_storage::store::commit::Own;
use crate::task_storage::store::read::Task;
use gix::ObjectId;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Instant;

/// `None` is unknown. `files` are those the commits change, `unsaved` those in which the checkout differs from its
/// last commit: a file can be both, as the present viewer counts. Lines are the net change from where the Task's own
/// work starts to the checkout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub files: Option<u64>,
    pub unsaved: Option<u64>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Commits of the checkout that stw has not recorded yet.
    pub unassigned: Option<u64>,
    /// Git lists a file of the checkout as changed, though its count may be unknown.
    pub dirty: bool,
    /// The work of the Records is on the Stream under commits that are not recorded.
    pub on_stream: bool,
    /// Of a finished Task: every Record is on the Stream only as a copy with the same patch ID.
    pub copied: bool,
}

/// `dir` is the checkout, or without one the served repository. A planned Task has no base and has changed nothing.
/// `others` are the Records of all Tasks. Without a checkout only what the Records hold is counted: unsaved files
/// and unassigned commits are unknown.
pub fn work(
    dir: &Path,
    checkout: bool,
    task: &Task,
    others: &HashSet<ObjectId>,
    deadline: Instant,
) -> Work {
    let (Some(base), Some(recorded)) = (task.base, task.recorded) else {
        return Work {
            files: Some(0),
            unsaved: Some(0),
            added: Some(0),
            removed: Some(0),
            unassigned: Some(0),
            ..Work::default()
        };
    };
    read(dir, checkout, task, base, recorded, others, deadline).unwrap_or_default()
}

/// What to show after a count: one that ran out of time does not take back what an earlier one saw on the Stream.
pub(crate) fn settle(before: Option<Work>, found: Work, late: bool) -> Work {
    match before {
        Some(before) if late && before.on_stream && !found.on_stream => before,
        _ => found,
    }
}

/// The commits of a checkout that are the Task's own work, by the rule of `stw task commit`.
pub(crate) fn own(
    repo: &gix::Repository,
    task: &Task,
    head: ObjectId,
    base: ObjectId,
    others: &HashSet<ObjectId>,
) -> Own {
    match (&task.stream, &task.branch) {
        (Some(stream), Some(branch)) => {
            commit::own(repo, stream, branch, head, base, &task.history, others)
        }
        _ => Own {
            base: None,
            unassigned: None,
            rewritten: None,
            on_stream: false,
        },
    }
}

/// Name, email and author date: a copy keeps them, as cherry-pick, rebase and `stw record copy` do.
pub(crate) type Author = (Vec<u8>, Vec<u8>, i64);

pub(crate) fn written(repo: &gix::Repository, id: ObjectId) -> Option<Author> {
    let commit = repo.find_commit(id).ok()?;
    let author = commit.author().ok()?;
    let (name, email) = (author.name.to_vec(), author.email.to_vec());
    Some((name, email, author.seconds()))
}

/// The patch ID of a commit, which never changes and is kept: the page asks again and again. A merge has none.
pub(crate) fn patch(repo: &gix::Repository, id: ObjectId) -> Option<ObjectId> {
    static KNOWN: Mutex<BTreeMap<ObjectId, Option<ObjectId>>> = Mutex::new(BTreeMap::new());
    if let Some(found) = KNOWN.lock().ok()?.get(&id) {
        return *found;
    }
    let found = patch_id::commit_patch_id(repo, id).ok()?;
    let mut known = KNOWN.lock().ok()?;
    if known.len() >= 20_000 {
        known.clear();
    }
    known.insert(id, found);
    found
}

/// Whether the Stream holds, above the base of the Task, a commit with the patch ID of each Record. A copy keeps
/// the author and the author date, as cherry-pick, rebase and `stw record copy` do: only such a commit is compared,
/// so the whole way to the base is read at little cost. A merge has no patch ID, and what cannot be read counts as
/// not there.
fn copies(repo: &gix::Repository, task: &Task, base: ObjectId, deadline: Instant) -> bool {
    let Some(tip) = (task.branch.as_deref()).and_then(|branch| crate::repo::resolve(repo, branch))
    else {
        return false;
    };
    let patch = |id: ObjectId| patch(repo, id);
    let written = |id: ObjectId| written(repo, id);
    let mut authors = HashSet::new();
    let mut wanted = HashSet::new();
    for record in &task.history {
        let (Some(author), Some(found)) = (written(*record), patch(*record)) else {
            return false;
        };
        authors.insert(author);
        wanted.insert(found);
    }
    let Some(last) = task.history.last().copied() else {
        return false;
    };
    // Per repository and youngest Record: the tip of the Stream up to which it was read and the Records still missing
    // there. The same tip is not read again, and of a Stream that only grew only the new commits: a copy that was
    // found stays. A Stream that was set back is read anew.
    type Read = BTreeMap<(PathBuf, ObjectId, ObjectId), (ObjectId, HashSet<ObjectId>)>;
    static READ: Mutex<Read> = Mutex::new(BTreeMap::new());
    let key = (repo.common_dir().to_owned(), base, last);
    let mut hidden = vec![base];
    let before = (READ.lock().ok()).and_then(|read| read.get(&key).cloned());
    if let Some((seen, missing)) = before {
        if seen == tip {
            return missing.is_empty();
        }
        if crate::repo::is_ancestor(repo, seen, tip).unwrap_or(false) {
            hidden.push(seen);
            wanted = missing;
        }
    }
    let Ok(walk) = repo.rev_walk([tip]).with_hidden(hidden).all() else {
        return false;
    };
    for info in walk {
        if wanted.is_empty() {
            break;
        }
        let Ok(info) = info else { return false };
        if Instant::now() >= deadline {
            return false;
        }
        if written(info.id).is_some_and(|author| authors.contains(&author)) {
            if let Some(found) = patch(info.id) {
                wanted.remove(&found);
            }
        }
    }
    let found = wanted.is_empty();
    if let Ok(mut read) = READ.lock() {
        if read.len() >= 1000 {
            read.clear();
        }
        read.insert(key, (tip, wanted));
    }
    found
}

fn read(
    dir: &Path,
    checkout: bool,
    task: &Task,
    base: ObjectId,
    recorded: ObjectId,
    others: &HashSet<ObjectId>,
    deadline: Instant,
) -> Result<Work> {
    let repo = crate::repo::open(dir)?;
    let head = if checkout {
        repo.head_id()?.detach()
    } else {
        recorded
    };
    let mut found = Work::default();
    if !checkout && task.state == State::Finished && !task.on_stream {
        found.copied = copies(&repo, task, base, deadline);
        found.on_stream = found.copied;
    }
    let mut from = Some(base);
    if checkout {
        let own = own(&repo, task, head, base, others);
        found.unassigned = own.unassigned.map(|ids| ids.len() as u64);
        found.on_stream = own.on_stream;
        from = own.base;
    }
    let top = match checkout {
        true => Some(
            repo.workdir()
                .ok_or_else(|| Error::preflight("no checkout"))?,
        ),
        false => None,
    };
    // Without a start of its own only what is not saved can be said.
    let old = repo.find_commit(from.unwrap_or(head))?.tree()?;
    let new = repo.find_commit(head)?.tree()?;
    let entries = changes::between(&repo, &old, &new, top, deadline)?;
    if entries.len() > changes::PATHS {
        return Ok(found);
    }
    let unsaved = entries.iter().filter(|entry| entry.unsaved).count();
    found.files = from.map(|_| entries.iter().filter(|entry| entry.committed).count() as u64);
    found.unsaved = checkout.then_some(unsaved as u64);
    found.dirty = unsaved > 0;
    let mut disk = top.map(|top| Disk::new(&repo, top)).transpose()?;
    // Whether a file behind a filter program differs from its commit is not known.
    if let Some(disk) = &mut disk {
        for entry in entries.iter().filter(|entry| entry.unsaved) {
            if disk.filtered(&entry.path)? {
                found.unsaved = None;
                return Ok(found);
            }
        }
    }
    if from.is_none() {
        return Ok(found);
    }
    let (mut added, mut removed) = (0u64, 0u64);
    for entry in &entries {
        // A secret name leaves the lines unknown, here also without a checkout; a binary file has none.
        if Instant::now() >= deadline || changes::is_sensitive(&entry.path) {
            return Ok(found);
        }
        match changes::sides(&repo, entry, disk.as_mut())? {
            Sides::Text(old, new) => {
                let count = changes::count(&old, &new);
                added += count.0;
                removed += count.1;
            }
            Sides::Binary => {}
            Sides::Large | Sides::Secret | Sides::Filtered | Sides::Submodule(..) => {
                return Ok(found)
            }
        }
    }
    found.added = Some(added);
    found.removed = Some(removed);
    Ok(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_count_out_of_time_keeps_what_was_seen_on_the_stream() {
        let seen = Work {
            on_stream: true,
            copied: true,
            ..Work::default()
        };
        let none = Work::default();
        assert_eq!(settle(Some(seen), none, true), seen);
        assert_eq!(settle(Some(seen), none, false), none);
        assert_eq!(settle(Some(none), seen, true), seen);
        assert_eq!(settle(None, none, true), none);
    }
}
