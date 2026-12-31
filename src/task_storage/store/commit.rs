//! Reconstruct running Task work from the detached checkout under its owner's lock.
use super::*;
use crate::task_storage::{Lifecycle, Oid, Task};
use gix::ObjectId;
use std::path::Path;

pub(crate) struct Active {
    id: String,
    generation: String,
    old: ObjectId,
    task: Task,
    claim: serde_json::Value,
    path: String,
}

fn oid(id: ObjectId) -> Result<Oid> {
    Ok(Oid::Sha1(id.as_slice().try_into().map_err(refusal)?))
}

pub(crate) fn binding(repo: &gix::Repository) -> Result<String> {
    let marker = std::fs::read_to_string(repo.git_dir().join("stw-task-binding"))
        .map_err(|_| Error::preflight("commit in the active Task worktree"))?;
    let (id, _) = marker
        .split_once(' ')
        .ok_or_else(|| Error::preflight("invalid Task binding"))?;
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("invalid Task binding"));
    }
    Ok(id.into())
}

pub(crate) fn active(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    head: ObjectId,
) -> Result<Active> {
    let old = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("missing Task state"))?;
    let tree = repo.find_commit(old)?.tree()?;
    let registration = registered(&tree).map_err(refusal)?;
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let raw = blob(&tree, &path).map_err(refusal)?;
    let Document::Known(Entry::Task(mut task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    let claim = blob(&tree, &format!("claims/{id}.json")).map_err(refusal)?;
    let claim: serde_json::Value = serde_json::from_slice(&claim).map_err(refusal)?;
    let generation = claim["generation"]
        .as_str()
        .ok_or_else(|| Error::preflight("missing generation"))?;
    let actor = crate::change::claim::claim_agent(None)?;
    let base = task
        .base
        .ok_or_else(|| Error::preflight("missing Task base"))?;
    if key(task.id) != id
        || task.lifecycle != Lifecycle::Open
        || claim["task"] != id
        || actor == "unknown"
        || claim["actor"] != actor
        || claim["base"] != base.hex()
        || crate::task::checkout::local(repo, id, generation).as_deref() != Some(top)
    {
        return Err(Error::preflight(
            "expected your active Task in its bound worktree",
        ));
    }
    let stream = registration
        .streams
        .iter()
        .find(|s| s.id == task.target)
        .ok_or_else(|| Error::preflight("unknown target Stream"))?;
    let tip = repo
        .find_reference(stream.branch.as_str())?
        .peel_to_commit()?
        .id;
    let previous = task
        .records
        .as_ref()
        .ok_or_else(|| Error::preflight("missing Task records"))?;
    // Before the first Record, moving onto this Stream or its configured
    // tracking ref advances the Task base rather than claiming Stream work.
    let advance_empty = if previous.is_empty()
        && oid(head)? != base
        && crate::repo::is_ancestor(repo, object(base)?, head)?
    {
        if crate::repo::is_ancestor(repo, head, tip)? {
            true
        } else {
            let tracking = crate::repo::upstream_of(repo, &stream.name);
            match (tracking.full, tracking.tip) {
                (Some(_), Some(remote)) => crate::repo::is_ancestor(repo, head, remote)?,
                _ => false,
            }
        }
    } else {
        false
    };
    let (new_base, records) = if advance_empty {
        (oid(head)?, Vec::new())
    } else {
        let recorded = previous.last().copied().unwrap_or(base);
        let anchor = replay_anchor(repo, head, recorded, tip, &stream.name)?;
        let (new_base, records) = sequence(repo, &tree, &path, head, base, anchor)?;
        reconcile(repo, top, id, previous, &records, base, new_base)?;
        (new_base, records)
    };
    task.base = Some(new_base);
    task.records = Some(records);
    Ok(Active {
        id: id.into(),
        generation: generation.into(),
        old,
        claim,
        task,
        path,
    })
}

fn object(id: Oid) -> Result<ObjectId> {
    ObjectId::from_hex(id.hex().as_bytes()).map_err(refusal)
}

/// Git records the invocation, including options, before the pull step.
fn replay_step(message: &[u8]) -> Option<&[u8]> {
    if let Some(action) = message.strip_prefix(b"rebase (") {
        return Some(action);
    }
    if !message.starts_with(b"pull ") {
        return None;
    }
    let at = message.windows(2).rposition(|window| window == b" (")?;
    let step = &message[at + 2..];
    [b"start):".as_slice(), b"pick):", b"continue):", b"finish):"]
        .iter()
        .any(|prefix| step.starts_with(prefix))
        .then_some(step)
}

/// A replay starts by checking out its target. The target and all its ancestors
/// belong below the Task even when the local Stream branch is still behind.
fn replay_anchor(
    repo: &gix::Repository,
    head: ObjectId,
    recorded: Oid,
    tip: ObjectId,
    stream: &str,
) -> Result<ObjectId> {
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let mut cursor = head;
    if let Some(lines) = log.rev()? {
        for line in lines {
            if oid(cursor)? == recorded {
                break;
            }
            let line = line.map_err(refusal)?;
            if line.new_oid != cursor {
                break;
            }
            if replay_step(&line.message).is_some_and(|step| step.starts_with(b"start): checkout "))
            {
                if crate::repo::is_ancestor(repo, cursor, tip)? {
                    return Ok(tip);
                }
                let tracking = crate::repo::upstream_of(repo, stream);
                let remote = match tracking.full {
                    Some(_) => tracking.tip,
                    None => crate::repo::resolve(repo, &format!("refs/remotes/origin/{stream}")),
                };
                if let Some(remote) = remote {
                    if crate::repo::is_ancestor(repo, cursor, remote)? {
                        return Ok(remote);
                    }
                }
                return Err(Error::preflight(format!("rebase target {cursor} is outside the Stream and its tracking branch. Inspect git reflog show HEAD and restore the Task tip {}",recorded.hex())));
            }
            cursor = line.previous_oid;
        }
    }
    Ok(tip)
}

/// Walk only the linear work above the point shared with the target Stream.
fn sequence(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    path: &str,
    head: ObjectId,
    base: Oid,
    tip: ObjectId,
) -> Result<(Oid, Vec<Oid>)> {
    let mut foreign = std::collections::BTreeSet::new();
    for file in tree.traverse().breadthfirst.files()? {
        if file.mode.is_tree()
            || !file.filepath.starts_with(b"tasks/")
            || file.filepath.as_slice() == path.as_bytes()
        {
            continue;
        }
        let bytes = repo.find_blob(file.oid)?;
        let Document::Known(Entry::Task(other)) = Document::read(&bytes.data).map_err(refusal)?
        else {
            return Err(Error::preflight(
                "cannot prove ownership against unsupported Task",
            ));
        };
        foreign.extend(other.records.into_iter().flatten());
    }
    let mut records = Vec::new();
    let mut cursor = head;
    loop {
        let current = oid(cursor)?;
        if current == base {
            records.reverse();
            return Ok((base, records));
        }
        if crate::repo::is_ancestor(repo, cursor, tip)? {
            if records.is_empty() || !crate::repo::is_ancestor(repo, object(base)?, cursor)? {
                return Err(Error::preflight(
                    "Stream checkout or fast-forward: restore the Task HEAD before committing",
                ));
            }
            records.reverse();
            return Ok((current, records));
        }
        if foreign.contains(&current) {
            return Err(Error::preflight(format!(
                "commit {cursor} belongs to another Task"
            )));
        }
        let commit = repo.find_commit(cursor)?;
        let mut parents = commit.parent_ids();
        let parent = parents
            .next()
            .filter(|_| parents.next().is_none())
            .ok_or_else(|| {
                Error::preflight(
                    "ambiguous Git history: expected a linear sequence above the Task base",
                )
            })?;
        records.push(current);
        cursor = parent.detach();
    }
}

/// A journaled undo is already effective when Git adds replacement commits.
fn after_undo<'a>(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    mut previous: &'a [Oid],
    base: Oid,
) -> Result<&'a [Oid]> {
    let history = crate::journal::list(repo).map_err(refusal)?;
    while let Some((last, rest)) = previous.split_last() {
        let from = last.hex();
        let to = rest.last().copied().unwrap_or(base).hex();
        if !history.iter().any(|op| {
            op.change == id
                && op.is_head()
                && !op.undone_by.is_empty()
                && op.worktree == crate::output::p2s(top)
                && op
                    .completed()
                    .any(|e| e.before.as_ref() == Some(&to) && e.after.as_ref() == Some(&from))
        }) {
            break;
        }
        previous = rest;
    }
    Ok(previous)
}

/// A replacement may add unrelated files, but every change made by the
/// collapsed range must survive, including deletions, modes and symlinks.
fn kept_work(repo: &gix::Repository, parent: Oid, old: Oid, new: Oid) -> Result<bool> {
    let files = |id| crate::record::git::files_of(&repo.find_commit(object(id)?)?.tree()?);
    let before = files(parent)?;
    let previous = files(old)?;
    let replacement = files(new)?;
    Ok(before.keys().chain(previous.keys()).all(|path| {
        before.get(path) == previous.get(path) || previous.get(path) == replacement.get(path)
    }))
}

fn reconcile(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    previous: &[Oid],
    records: &[Oid],
    base: Oid,
    new_base: Oid,
) -> Result<()> {
    let head = records.last().copied().unwrap_or(new_base);
    if head == previous.last().copied().unwrap_or(base) {
        return Ok(());
    }
    let previous = after_undo(repo, top, id, previous, base)?;
    let old_head = previous.last().copied().unwrap_or(base);
    if head == old_head {
        return Ok(());
    }
    let shortened = records.len() < previous.len();
    let equivalent_squash = shortened
        && !records.is_empty()
        && repo.find_commit(object(old_head)?)?.tree_id()?
            == repo.find_commit(object(head)?)?.tree_id()?;
    // Read HEAD in this linked worktree. A linear history alone does not prove that
    // this checkout made the commits: a plain checkout of a foreign tip is linear too.
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    let mut cursor = head;
    if let Some(lines) = log.rev()? {
        for line in lines {
            let line = line.map_err(refusal)?;
            if oid(line.new_oid)? != cursor {
                break;
            }
            let prior = oid(line.previous_oid)?;
            if line.message.starts_with(b"cherry-pick: fast-forward") {
                return Err(Error::preflight("a cherry-pick fast-forward does not establish Task ownership; check git reflog show HEAD"));
            }
            let produced = line.message.starts_with(b"commit:")
                || line.message.starts_with(b"commit (amend):")
                || replay_step(&line.message).is_some()
                || line.message.starts_with(b"cherry-pick:")
                || line.message.starts_with(b"revert:");
            // A reset alone proves nothing. Its immediate replacement must
            // be a local commit retaining all work above the reset target.
            let squash_reset = line.message.starts_with(b"reset:")
                && prior == old_head
                && (cursor == base || previous.contains(&cursor))
                && (cursor == new_base || records.contains(&cursor))
                && cursor != head
                && kept_work(repo, cursor, old_head, head)?;
            if !produced && !squash_reset {
                break;
            }
            if prior == old_head && (!shortened || equivalent_squash || squash_reset) {
                return Ok(());
            }
            cursor = prior;
        }
    }
    let recorded = old_head.hex();
    let why = if shortened {
        "Git history shortened this Task"
    } else {
        "the worktree HEAD reflog cannot confirm this Git history"
    };
    Err(Error::preflight(format!(
        "{why}. Inspect git reflog show HEAD. Preserve the current sequence with git branch backup-task HEAD and back up local edits. To restore the Task, run git reset --hard {recorded}. To keep working on the saved sequence, run git worktree add ../backup-task backup-task."
    )))
}

impl Active {
    fn latest(&self, repo: &gix::Repository, top: &Path) -> Result<ObjectId> {
        let current = snapshot(repo)
            .map_err(refusal)?
            .ok_or_else(|| Error::preflight("missing Task state"))?;
        if crate::task::checkout::local(repo, &self.id, &self.generation).as_deref() != Some(top) {
            return Err(Error::preflight("Task binding changed during commit"));
        }
        if current != self.old {
            let old = repo.find_commit(self.old)?.tree()?;
            let tree = repo.find_commit(current)?.tree()?;
            for path in [&self.path, &format!("claims/{}.json", self.id)] {
                if blob(&old, path).map_err(refusal)? != blob(&tree, path).map_err(refusal)? {
                    return Err(Error::preflight("Task or claim changed during commit"));
                }
            }
        }
        Ok(current)
    }

    pub(crate) fn check(&self, repo: &gix::Repository, top: &Path) -> Result<()> {
        self.latest(repo, top).map(|_| ())
    }

    pub(crate) fn advance(
        mut self,
        repo: &gix::Repository,
        top: &Path,
        before: ObjectId,
        head: ObjectId,
    ) -> Result<()> {
        self.check(repo, top)?;
        if !repo
            .find_commit(head)?
            .parent_ids()
            .map(gix::Id::detach)
            .eq([before])
        {
            return Err(Error::preflight("unexpected commit parent"));
        }
        self.task
            .records
            .as_mut()
            .expect("active task")
            .push(oid(head)?);
        let data = Entry::Task(self.task.clone()).bytes().map_err(refusal)?;
        self.claim["base"] = self.task.base.expect("active base").hex().into();
        let binding = serde_json::to_vec(&self.claim).map_err(refusal)?;
        for attempt in 0..32 {
            let current = self.latest(repo, top)?;
            let tree = repo.find_commit(current)?.tree()?;
            if publish(
                repo,
                Some(current),
                &tree,
                [
                    (self.path.clone(), data.clone()),
                    (format!("claims/{}.json", self.id), binding.clone()),
                ],
                "record Task work",
            )? {
                return Ok(());
            }
            std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
        }
        Err(contention(repo))
    }
}
