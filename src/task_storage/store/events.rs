//! Compare consecutive committed metadata trees, including steps that cancel out between polls.
//! A Finish has the protected head as a second parent. Only the first parent is a previous State.
use super::*;
use crate::task_storage::Lifecycle;
use std::collections::BTreeSet;

#[derive(Debug)]
pub(crate) enum Action {
    Created,
    Started,
    HolderChanged,
    Finished,
    Abandoned,
    Reopened,
    Saved(u64),
    Landed,
}

#[derive(Debug)]
pub(crate) struct Transition {
    pub task: String,
    pub title: String,
    pub action: Action,
    pub before: Option<String>,
    pub holder: Option<String>,
}

/// A first-parent step, including steps without selected events.
pub(crate) struct Step {
    pub state: String,
    pub transitions: Vec<Transition>,
}

pub(crate) struct History {
    pub repository: String,
    pub tip: String,
    pub steps: Vec<Step>,
}

fn open_history(dir: &std::path::Path) -> StoreResult<gix::Repository> {
    let found = crate::repo::discover::discover(dir).ok_or("no current Git repository")?;
    crate::repo::open_isolated(found.git_dir()).map_err(|e| e.to_string().into())
}

/// Inspect the exact State used by the poll, even if a writer has moved its ref in the meantime.
pub(crate) fn task_at(dir: &std::path::Path, state: &str, id: &str) -> StoreResult<Facts> {
    let repo = open_history(dir)?;
    let commit = gix::ObjectId::from_hex(state.as_bytes())?;
    let tree = repo.find_commit(commit)?.tree()?;
    facts(&repo, &tree, commit, id)
}

/// An absent cursor establishes a baseline. A saved cursor must still be on this history.
/// Include the cursor commit itself to resume after a partial journal append.
pub(crate) fn history(
    dir: &std::path::Path,
    cursor: Option<(&str, usize)>,
    only: &[String],
    agent: Option<&str>,
) -> StoreResult<History> {
    let repo = open_history(dir)?;
    let tip = snapshot(&repo)?.ok_or("run stw init first")?;
    let state = registered(&repo.find_commit(tip)?.tree()?)?;
    let mut steps = Vec::new();
    if let Some((cursor, offset)) = cursor {
        let stop = gix::ObjectId::from_hex(cursor.as_bytes())?;
        // The first parent is the previous State. Include it only for an
        // incomplete commit, so idle polls never read its parent or diff.
        let mut next = tip;
        while next != stop || offset != 0 {
            let commit = repo.find_commit(next)?;
            let previous = commit.parent_ids().next().map(|id| id.detach());
            let mut transitions = Vec::new();
            if let Some(previous) = previous {
                let old = repo.find_commit(previous)?.tree()?;
                let new = commit.tree()?;
                if registered(&new)?.repository != state.repository
                    || registered(&old)?.repository != state.repository
                {
                    return Err("repository identity changed in the State history".into());
                }
                transitions = compare(&repo, previous, next, &old, &new, only, agent)?;
            }
            steps.push(Step {
                state: next.to_string(),
                transitions,
            });
            if next == stop {
                break;
            }
            next = previous
                .ok_or("saved Task cursor is outside this State history; use --baseline")?;
        }
        steps.reverse();
    }
    Ok(History {
        repository: key(state.repository),
        tip: tip.to_string(),
        steps,
    })
}

fn differing_ids(
    repo: &gix::Repository,
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
) -> StoreResult<BTreeSet<String>> {
    let mut ids: BTreeSet<_> = walk::changed(repo, old, new)?.into_iter().collect();
    for dir in ["abandoned", "claims", "finished", "holders", "revisions"] {
        let folder = |tree: &gix::Tree<'_>| tree.find_entry(dir).map(|entry| entry.object_id());
        if folder(old) != folder(new) {
            for (file, _, _) in walk::differing(repo, folder(old), folder(new))? {
                let id = if dir != "finished" && dir != "revisions" {
                    file.strip_suffix(".json")
                        .ok_or("unexpected file in the State")?
                } else {
                    &file
                };
                ids.insert(id.to_owned());
            }
        }
    }
    Ok(ids)
}

#[derive(Default)]
pub(crate) struct Facts {
    pub exists: bool,
    title: String,
    pub started: bool,
    holder: Option<String>,
    finished_by: Option<String>,
    /// Who took the Task over, if anyone did.
    taken_by: Option<String>,
    abandoned_by: Option<String>,
    pub finished: bool,
    pub revision: Option<u64>,
    pub landed: bool,
}

impl Facts {
    pub(crate) fn belongs_to(&self, agent: &str) -> bool {
        [
            &self.holder,
            &self.finished_by,
            &self.taken_by,
            &self.abandoned_by,
        ]
        .iter()
        .any(|who| who.as_deref() == Some(agent))
    }
}

fn facts(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    state: gix::ObjectId,
    id: &str,
) -> StoreResult<Facts> {
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    if tree.lookup_entry_by_path(path.as_str())?.is_none() {
        return Ok(Facts::default());
    }
    let bytes = blob(tree, &path)?;
    let document = Document::read(&bytes)?;
    let Entry::Task(task) = document.entry()? else {
        return Err("invalid Task object".into());
    };
    if key(task.id) != id {
        return Err("Task identity mismatch".into());
    }
    let claim = tree
        .lookup_entry_by_path(format!("claims/{id}.json").as_str())?
        .map(|entry| (entry.mode().kind() == EntryKind::Blob).then(|| entry.object_id()));
    let holder = read::claim_of(repo, id, claim)?.map(|claim| claim.actor);
    let revision = save::last_saved(tree, id, task.id)
        .map_err(|e| e.to_string())?
        .map(|saved| saved.number);
    let finished = task.lifecycle == Lifecycle::Open
        && task.base.is_some()
        && holder.is_none()
        && tree
            .lookup_entry_by_path(format!("finished/{id}/current.json").as_str())?
            .is_some();
    let finished_by = if finished {
        // A missing Record or broken proof must not silently consume a Finish.
        Some(
            save::read_finished(repo, tree, state, id, None)
                .map_err(|e| e.to_string())?
                .finish
                .actor,
        )
    } else {
        None
    };
    Ok(Facts {
        exists: true,
        title: task.title.clone(),
        started: task.base.is_some(),
        finished_by,
        abandoned_by: super::abandon::abandonment_of(tree, id)
            .map_err(|e| e.to_string())?
            .map(|record| record.actor),
        taken_by: super::take::holders_of(tree, id)
            .map_err(|e| e.to_string())?
            .map(|holders| holders.holder),
        holder,
        finished,
        revision,
        landed: task.lifecycle == Lifecycle::Landed,
    })
}

pub(super) fn compare(
    repo: &gix::Repository,
    previous: gix::ObjectId,
    state: gix::ObjectId,
    old: &gix::Tree<'_>,
    new: &gix::Tree<'_>,
    only: &[String],
    agent: Option<&str>,
) -> StoreResult<Vec<Transition>> {
    let mut result = Vec::new();
    for id in differing_ids(repo, old, new)? {
        if id.len() != 21 || crate::change::meta::normalize_id(&id).as_deref() != Some(id.as_str())
        {
            return Err("invalid Task key".into());
        }
        if !only.is_empty() && !only.contains(&id) {
            continue;
        }
        let before = facts(repo, old, previous, &id)?;
        let after = facts(repo, new, state, &id)?;
        if !after.exists {
            return Err(format!("Task {id} disappeared from the State").into());
        }
        // Keep the release as well as the acquisition, even when the
        // claim has already disappeared by the time the watcher polls.
        if agent.is_some_and(|who| !before.belongs_to(who) && !after.belongs_to(who)) {
            continue;
        }
        // A finished Task has no claim: a take changes only who may reopen it.
        let retaken =
            before.holder == after.holder && before.exists && before.taken_by != after.taken_by;
        let (from, to) = if retaken {
            let from = before
                .taken_by
                .clone()
                .or_else(|| before.finished_by.clone());
            (from, after.taken_by.clone())
        } else {
            (before.holder.clone(), after.holder.clone())
        };
        let mut emit = |action| {
            result.push(Transition {
                task: id.clone(),
                title: after.title.clone(),
                action,
                before: from.clone(),
                holder: to.clone(),
            })
        };
        if !before.exists {
            emit(Action::Created);
        }
        // A claim on a Task that was finished takes it up again; it is not started a second time.
        if before.abandoned_by.is_none() && after.abandoned_by.is_some() {
            emit(Action::Abandoned);
        }
        let revived = before.abandoned_by.is_some() && after.abandoned_by.is_none();
        if revived || (before.finished && after.holder.is_some()) {
            emit(Action::Reopened);
        } else if before.holder.is_none() && after.holder.is_some() {
            emit(Action::Started);
        }
        if !before.finished && after.finished {
            emit(Action::Finished);
        }
        if before.holder != after.holder || retaken {
            emit(Action::HolderChanged);
        }
        if let Some(number) = after
            .revision
            .filter(|number| Some(*number) != before.revision)
        {
            emit(Action::Saved(number));
        }
        if !before.landed && after.landed {
            emit(Action::Landed);
        }
    }
    Ok(result)
}
