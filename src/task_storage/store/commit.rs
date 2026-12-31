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
    let (new_base, records) = sequence(repo, &tree, &path, head, base, tip)?;
    let previous = task
        .records
        .as_ref()
        .ok_or_else(|| Error::preflight("missing Task records"))?;
    reconcile(repo, top, id, previous, &records, base, new_base)?;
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
    let squash = records.len() < previous.len()
        && !records.is_empty()
        && repo.find_commit(object(old_head)?)?.tree_id()?
            == repo.find_commit(object(head)?)?.tree_id()?;
    if records.len() < previous.len() && !squash {
        let lost = old_head.hex();
        return Err(Error::preflight(format!(
            "Git reset shortened this Task. Previous HEAD: {lost}. Restore it with git reset --soft {lost}. To finish a squash, recover the original tree with git restore --source={lost} --staged -- :/ and run git commit -m squash. Back up staged work first."
        )));
    }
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
            let produced = line.message.starts_with(b"commit:")
                || line.message.starts_with(b"commit (amend):")
                || line.message.starts_with(b"rebase (");
            let squash_reset = squash
                && line.message.starts_with(b"reset:")
                && (prior == old_head && (cursor == base || previous.contains(&cursor)));
            if !produced && !squash_reset {
                break;
            }
            if prior == old_head {
                return Ok(());
            }
            cursor = prior;
        }
    }
    Err(Error::preflight(format!("the worktree HEAD reflog cannot confirm this Git history. Check git reflog show HEAD and ask the Task owner before continuing. Last Task HEAD: {}",old_head.hex())))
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
