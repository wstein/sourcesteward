//! What the history of the metadata tells about each Task: when it was created, when its file last changed and what
//! happened in the last hour. The history only grows, so a long-running reader walks it once and then only what is
//! new; a tip that does not lead back to the one seen starts over.
use super::*;
use gix::bstr::ByteSlice;
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};

/// Over how many metadata commits at most activity is read in one walk.
const ACTIVITY_COMMITS: usize = 1000;

#[derive(Default, Clone)]
pub(super) struct Walked {
    tip: Option<gix::ObjectId>,
    /// The shallow border the history was walked under: moving it shows commits that were not there.
    border: Option<Vec<u8>>,
    /// From the metadata commit that says so.
    pub created: HashMap<String, i64>,
    /// The youngest step that changed the Task file.
    pub changed: HashMap<String, i64>,
    /// Oldest first, nothing before the time asked for.
    pub activity: HashMap<String, Vec<i64>>,
}

/// Per repository, keyed by its Git directory.
static KNOWN: LazyLock<Mutex<HashMap<PathBuf, Walked>>> = LazyLock::new(Mutex::default);

/// The facts about the Tasks `ids` at `tip`, with activity from `since` on, and how many commits were read for them.
pub(super) fn walk(
    repo: &gix::Repository,
    tip: gix::ObjectId,
    ids: &[&str],
    since: i64,
) -> StoreResult<(Walked, usize)> {
    let mut known = KNOWN.lock().unwrap_or_else(|broken| broken.into_inner());
    let known = known.entry(repo.common_dir().to_owned()).or_default();
    let border = std::fs::read(repo.common_dir().join("shallow")).ok();
    if known.border != border {
        *known = Walked::default();
    }
    let mut found = Walked::default();
    let mut uncreated: HashSet<&str> = ids.iter().copied().collect();
    let mut unchanged = uncreated.clone();
    let mut recent = ACTIVITY_COMMITS;
    let mut read = 0;
    let mut grown = false;
    // Set by a step that cannot be compared: an older change must not pass for the youngest.
    let mut lost = false;
    let mut next = Some(tip);
    let mut tree = None;
    while let Some(id) = next {
        if known.tip == Some(id) {
            grown = true;
            break;
        }
        if recent == 0 && uncreated.is_empty() && unchanged.is_empty() {
            break;
        }
        // A shallow fetch leaves the older commits out: their Tasks have no known creation time.
        let Ok(commit) = repo.find_commit(id) else {
            break;
        };
        read += 1;
        next = commit.parent_ids().next().map(|parent| parent.detach());
        let (Ok(time), Ok(message)) = (commit.time(), commit.message_raw()) else {
            break;
        };
        let time = time.seconds;
        if let Some(task) = message
            .to_str_lossy()
            .trim_end()
            .strip_prefix("Create Task ")
        {
            uncreated.remove(task);
            found.created.insert(task.to_owned(), time);
        }
        recent = if time < since {
            0
        } else {
            recent.saturating_sub(1)
        };
        // Without its parent a commit does not tell what it changed.
        let Some(Ok(parent)) = next.map(|id| repo.find_commit(id)) else {
            continue;
        };
        // A missing or damaged folder costs the times this step would tell, never the Tasks.
        let compared = (|| -> StoreResult<_> {
            let new = match tree.take() {
                Some(tree) => tree,
                None => commit.tree()?,
            };
            let old = parent.tree()?;
            Ok((changed(repo, &old, &new)?, old))
        })();
        let Ok((tasks, old)) = compared else {
            lost = true;
            unchanged.clear();
            continue;
        };
        for task in tasks {
            unchanged.remove(task.as_str());
            if recent > 0 {
                found.activity.entry(task.clone()).or_default().push(time);
            }
            // Walking back, the first change seen is the youngest.
            if !lost {
                found.changed.entry(task).or_insert(time);
            }
        }
        tree = Some(old);
    }
    if grown {
        // Which Tasks a new unreadable step changed is unknown.
        if lost {
            known.changed.clear();
        }
        known.created.extend(found.created);
        known.changed.extend(found.changed);
        for (task, times) in found.activity {
            known.activity.entry(task).or_default().extend(times);
        }
    } else {
        *known = found;
    }
    known.tip = Some(tip);
    known.border = border;
    known.activity.retain(|_, times| {
        times.retain(|time| *time >= since);
        times.sort_unstable();
        !times.is_empty()
    });
    Ok((known.clone(), read))
}

/// The IDs of the Task files that differ. Each folder is read once, an unchanged one not at all.
pub(super) fn changed(
    repo: &gix::Repository,
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
) -> StoreResult<Vec<String>> {
    let mut ids = Vec::new();
    let folder = |tree: &gix::Tree<'_>| tree.find_entry("tasks").map(|entry| entry.object_id());
    let (old_tasks, new_tasks) = (folder(old), folder(new));
    if old_tasks == new_tasks {
        return Ok(ids);
    }
    for (_, before, now) in differing(repo, old_tasks, new_tasks)? {
        for (name, _, _) in differing(repo, before, now)? {
            ids.extend(name.strip_suffix(".cbor").map(str::to_owned));
        }
    }
    Ok(ids)
}

fn load(repo: &gix::Repository, id: Option<gix::ObjectId>) -> StoreResult<Option<gix::Tree<'_>>> {
    id.map(|id| Ok(repo.find_object(id)?.try_into_tree()?))
        .transpose()
}

fn entries<'a>(tree: &'a Option<gix::Tree<'_>>) -> StoreResult<Vec<gix::objs::tree::EntryRef<'a>>> {
    let Some(tree) = tree else { return Ok(vec![]) };
    Ok(tree.decode()?.entries)
}

pub(super) type Difference = (String, Option<gix::ObjectId>, Option<gix::ObjectId>);

/// The entries of two folders that are not the same, by one pass over both in their stored order.
pub(super) fn differing(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    new: Option<gix::ObjectId>,
) -> StoreResult<Vec<Difference>> {
    let (old, new) = (load(repo, old)?, load(repo, new)?);
    let (old, new) = (entries(&old)?, entries(&new)?);
    let name = |entry: &gix::objs::tree::EntryRef<'_>| entry.filename.to_str_lossy().into_owned();
    let (mut a, mut b) = (0, 0);
    let mut found = vec![];
    while a < old.len() || b < new.len() {
        let order = match (old.get(a), new.get(b)) {
            (Some(x), Some(y)) => x.filename.cmp(y.filename),
            (Some(_), None) => Ordering::Less,
            _ => Ordering::Greater,
        };
        match order {
            Ordering::Less => {
                found.push((name(&old[a]), Some(old[a].oid.to_owned()), None));
                a += 1;
            }
            Ordering::Greater => {
                found.push((name(&new[b]), None, Some(new[b].oid.to_owned())));
                b += 1;
            }
            Ordering::Equal => {
                if old[a].oid != new[b].oid {
                    let ids = (Some(old[a].oid.to_owned()), Some(new[b].oid.to_owned()));
                    found.push((name(&old[a]), ids.0, ids.1));
                }
                a += 1;
                b += 1;
            }
        }
    }
    Ok(found)
}
