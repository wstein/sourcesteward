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
    registered(&tree).map_err(refusal)?;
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
    let mut records = vec![];
    let mut cursor = head;
    while oid(cursor)? != base {
        let commit = repo.find_commit(cursor).map_err(refusal)?;
        let mut parents = commit.parent_ids();
        let parent = parents
            .next()
            .filter(|_| parents.next().is_none())
            .ok_or_else(|| {
                Error::preflight(
                    "ambiguous Git history: expected a linear sequence above the Task base",
                )
            })?;
        records.push(oid(cursor)?);
        cursor = parent.detach();
    }
    records.reverse();
    let previous = task
        .records
        .as_ref()
        .ok_or_else(|| Error::preflight("missing Task records"))?;
    reconcile(repo, top, id, previous, &records, base)?;
    task.records = Some(records);
    Ok(Active {
        id: id.into(),
        generation: generation.into(),
        old,
        task,
        path,
    })
}

/// Only a recorded undo of this Task can shorten the sequence without a reset warning.
fn reconcile(
    repo: &gix::Repository,
    top: &Path,
    id: &str,
    previous: &[Oid],
    records: &[Oid],
    base: Oid,
) -> Result<()> {
    if records.starts_with(previous) {
        return Ok(());
    }
    if records.len() < previous.len() {
        let mut current = previous;
        let history = crate::journal::list(repo).map_err(refusal)?;
        while current.len() > records.len() {
            let from = current.last().unwrap().hex();
            current = &current[..current.len() - 1];
            let to = current.last().copied().unwrap_or(base).hex();
            if !history.iter().any(|op| {
                op.change == id
                    && op.is_head()
                    && !op.undone_by.is_empty()
                    && op.worktree == crate::output::p2s(top)
                    && op
                        .completed()
                        .any(|e| e.before.as_ref() == Some(&to) && e.after.as_ref() == Some(&from))
            }) {
                return Err(Error::preflight(
                    "Git reset shortened this Task; restore its previous HEAD before committing",
                ));
            }
        }
        if current == records {
            return Ok(());
        }
    }
    // A replacement line rooted at the same base could belong to another checkout.
    // Require a continuous local amend/rebase trace from the recorded tip.
    let mut cursor = previous.last().copied().unwrap_or(base);
    let reference = repo.find_reference("HEAD")?;
    let mut log = reference.log_iter();
    if let Some(lines) = log.all()? {
        for line in lines {
            let line = line.map_err(refusal)?;
            if oid(line.previous_oid())? != cursor {
                continue;
            }
            if line.message.starts_with(b"commit (amend):")
                || line.message.starts_with(b"rebase (")
                || line.message.starts_with(b"commit:")
            {
                cursor = oid(line.new_oid())?;
            }
        }
    }
    if Some(&cursor) != records.last() {
        return Err(Error::preflight(
            "ambiguous Git rewrite: restore the Task history",
        ));
    }
    Ok(())
}

impl Active {
    pub(crate) fn check(&self, repo: &gix::Repository, top: &Path) -> Result<()> {
        if snapshot(repo).map_err(refusal)? != Some(self.old)
            || crate::task::checkout::local(repo, &self.id, &self.generation).as_deref()
                != Some(top)
        {
            return Err(Error::preflight("Task changed during commit"));
        }
        Ok(())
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
        let tree = repo.find_commit(self.old)?.tree()?;
        let data = Entry::Task(self.task).bytes().map_err(refusal)?;
        if !publish(
            repo,
            Some(self.old),
            &tree,
            [(self.path, data)],
            "record Task work",
        )? {
            return Err(contention(repo));
        }
        Ok(())
    }
}
