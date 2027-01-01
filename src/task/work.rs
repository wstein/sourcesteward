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
use std::path::Path;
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
            on_stream: false,
        },
    }
}

/// The most commits of a Stream in which copies are looked for.
const ABOVE: usize = 1000;

/// Whether the Stream holds, above the base of the Task, a commit with the patch ID of each Record. A merge has
/// none, and what cannot be read or lies too far back counts as not there.
fn copies(repo: &gix::Repository, task: &Task, base: ObjectId, deadline: Instant) -> bool {
    let Some(tip) = (task.branch.as_deref()).and_then(|branch| crate::repo::resolve(repo, branch))
    else {
        return false;
    };
    // The patch ID of a commit never changes, and the page asks again and again.
    static KNOWN: Mutex<BTreeMap<ObjectId, Option<ObjectId>>> = Mutex::new(BTreeMap::new());
    let patch = |id: ObjectId| {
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
    };
    let Some(mut wanted) = (task.history.iter())
        .map(|record| patch(*record))
        .collect::<Option<HashSet<_>>>()
        .filter(|wanted| !wanted.is_empty())
    else {
        return false;
    };
    let Ok(walk) = repo.rev_walk([tip]).with_hidden([base]).all() else {
        return false;
    };
    for info in walk.take(ABOVE) {
        let Ok(info) = info else { return false };
        if Instant::now() >= deadline {
            return false;
        }
        if let Some(found) = patch(info.id) {
            wanted.remove(&found);
            if wanted.is_empty() {
                return true;
            }
        }
    }
    false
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
