//! What a Task changed, from its base to its checkout: files and lines, saved, unsaved and untracked. Reads only,
//! starts no program, and stops at its limits with "unknown" rather than a part of the answer.
use crate::error::{Error, Result};
use crate::task::changes::{self, Disk, Sides};
use gix::ObjectId;
use std::path::Path;
use std::time::Instant;

/// `None` is unknown. `files` are those the commits change, `unsaved` those in which the checkout differs from its
/// last commit: a file can be both, as the present viewer counts. Lines are the net change from the base to the
/// checkout.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Work {
    pub files: Option<u64>,
    pub unsaved: Option<u64>,
    pub added: Option<u64>,
    pub removed: Option<u64>,
    /// Commits of the checkout that stw has not recorded yet.
    pub unrecorded: Option<u64>,
}

/// `dir` is the checkout, or without one the served repository. `base` is absent for a planned Task, which has
/// changed nothing; `recorded` is the last Record, else the base. Without a checkout only what the Records hold is
/// counted: unsaved files and unrecorded commits are unknown.
pub fn work(
    dir: &Path,
    checkout: bool,
    base: Option<ObjectId>,
    recorded: Option<ObjectId>,
    deadline: Instant,
) -> Work {
    let (Some(base), Some(recorded)) = (base, recorded) else {
        return Work {
            files: Some(0),
            unsaved: Some(0),
            added: Some(0),
            removed: Some(0),
            unrecorded: Some(0),
        };
    };
    read(dir, checkout, base, recorded, deadline).unwrap_or_default()
}

fn read(
    dir: &Path,
    checkout: bool,
    base: ObjectId,
    recorded: ObjectId,
    deadline: Instant,
) -> Result<Work> {
    let repo = crate::repo::open(dir)?;
    let head = if checkout {
        repo.head_id()?.detach()
    } else {
        recorded
    };
    let mut found = Work::default();
    if checkout {
        found.unrecorded = Some(crate::repo::count_range(&repo, head, recorded)? as u64);
    }
    let top = match checkout {
        true => Some(
            repo.workdir()
                .ok_or_else(|| Error::preflight("no checkout"))?,
        ),
        false => None,
    };
    let old = repo.find_commit(base)?.tree()?;
    let new = repo.find_commit(head)?.tree()?;
    let entries = changes::between(&repo, &old, &new, top, deadline)?;
    if entries.len() > changes::PATHS {
        return Ok(found);
    }
    let unsaved = entries.iter().filter(|entry| entry.unsaved).count();
    found.files = Some(entries.iter().filter(|entry| entry.committed).count() as u64);
    found.unsaved = checkout.then_some(unsaved as u64);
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
