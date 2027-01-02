//! A checkout is private until the metadata CAS publishes its binding and Task together.
use super::*;
use crate::task::{checkout, domain};
use crate::task_storage::{Lifecycle, Oid};
use serde::{Deserialize, Serialize};

pub(crate) struct Started {
    pub id: String,
    pub worktree: String,
    pub base: String,
    /// What the linked work items lack.
    pub warnings: Vec<String>,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Claim {
    pub(super) task: String,
    pub(super) actor: String,
    pub(super) generation: String,
    pub(super) base: String,
    pub(super) started_at: i64,
}

impl Claim {
    fn blocker(&self, repo: &gix::Repository, caller: &str) -> Error {
        let location = match checkout::local(repo, &self.task, &self.generation) {
            Some(path) if caller == self.actor => format!("continue in {}", path.display()),
            Some(path) => format!("worktree {}", path.display()),
            None => "started elsewhere or interrupted".to_owned(),
        };
        let take = if caller == self.actor || caller == "unknown" {
            String::new()
        } else {
            format!("; to take it over run stw task take {}", self.task)
        };
        Error::preflight(format!(
            "Task {} claimed by {} since {} (Unix seconds); {location}{take}",
            self.task, self.actor, self.started_at
        ))
    }
}

struct Plan<'a> {
    old: gix::ObjectId,
    tree: gix::Tree<'a>,
    base: String,
    task: Vec<u8>,
    items: Option<(String, Vec<u8>)>,
    warnings: Vec<String>,
}

pub(super) struct TaskSnapshot<'a> {
    pub(super) old: gix::ObjectId,
    pub(super) tree: gix::Tree<'a>,
    pub(super) state: Registration,
    pub(super) task: crate::task_storage::Task,
}

pub(super) fn task_snapshot<'a>(
    repo: &'a gix::Repository,
    id: &str,
    path: &str,
) -> Result<TaskSnapshot<'a>> {
    let old = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo
        .find_commit(old)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    let state = registered(&tree).map_err(refusal)?;
    if tree.lookup_entry_by_path(path).map_err(refusal)?.is_none() {
        return Err(Error::preflight(format!("no Task {id}")));
    }
    let raw = blob(&tree, path).map_err(refusal)?;
    let Document::Known(Entry::Task(task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    if key(task.id) != id {
        return Err(Error::preflight("Task identity mismatch"));
    }
    Ok(TaskSnapshot {
        old,
        tree,
        state,
        task,
    })
}

fn read<'a>(
    repo: &'a gix::Repository,
    id: &str,
    actor: &str,
    path: &str,
    claim: &str,
) -> Result<Plan<'a>> {
    let TaskSnapshot {
        old,
        tree,
        state,
        mut task,
    } = task_snapshot(repo, id, path)?;
    super::land::require_no_open_landing(&tree, id)?;
    if task.lifecycle == Lifecycle::Abandoned {
        return Err(Error::preflight(format!(
            "Task {id} is abandoned; run stw task reopen {id} first"
        )));
    }
    let claimed = tree.lookup_entry_by_path(claim).map_err(refusal)?.is_some();
    let streams = state.streams.iter().map(|s| (s.id, s)).collect::<Vec<_>>();
    let stream = match domain::start(
        task.lifecycle == Lifecycle::Open,
        task.base.is_some(),
        claimed,
        task.target,
        &streams,
    ) {
        Ok(stream) => stream,
        Err(_) if claimed => {
            let bytes = blob(&tree, claim).map_err(refusal)?;
            let binding: Claim = serde_json::from_slice(&bytes).map_err(refusal)?;
            if binding.task != id {
                return Err(refusal("invalid Task claim"));
            }
            return Err(binding.blocker(repo, actor));
        }
        Err(why) => return Err(refusal(why)),
    };
    let empty = || Error::preflight(format!("Stream {} has no commit here", stream.name));
    let base = repo
        .find_reference(stream.branch.as_str())
        .map_err(|_| empty())?
        .peel_to_commit()
        .map_err(|_| empty())?
        .id;
    let oid = Oid::Sha1(base.as_slice().try_into().map_err(refusal)?);
    task.base = Some(oid);
    task.records = Some(vec![]);
    let (items, warnings) = super::links::at_start(repo, old, &tree, id, &task)?;
    let task = Entry::Task(task).bytes().map_err(refusal)?;
    Ok(Plan {
        old,
        tree,
        base: oid.hex(),
        task,
        items,
        warnings,
    })
}

pub(super) fn task_path(id: &str) -> Result<String> {
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a full Task ID"));
    }
    Ok(format!("tasks/{}/{id}.cbor", &id[..2]))
}

/// Check identity without requiring a claim, a checkout or an open Task.
pub(crate) fn require_task(repo: &gix::Repository, id: &str) -> Result<()> {
    task_snapshot(repo, id, &task_path(id)?).map(|_| ())
}

pub(crate) fn start(id: &str) -> Result<Started> {
    let repo = open()?;
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to start a Task"));
    }
    let path = task_path(id)?;
    let claim = format!("claims/{id}.json");
    let initial = read(&repo, id, &actor, &path, &claim)?;
    let generation = key(random_id().map_err(refusal)?);
    let checkout = checkout::Checkout::add(&repo, id, &generation, &initial.base)?;
    let binding = Claim {
        task: id.into(),
        actor,
        generation,
        base: initial.base,
        started_at: gix::date::Time::now_local_or_utc().seconds,
    };
    let result = (|| {
        let data = serde_json::to_vec(&binding).map_err(failure)?;
        for attempt in 0..32 {
            // Worktree creation may outlive concurrent writes. Recheck the claim and
            // Stream even on the first attempt, keeping this checkout on unrelated updates.
            if attempt > 0 {
                std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
            }
            let plan = read(&repo, id, &binding.actor, &path, &claim)?;
            if plan.base != binding.base {
                return Err(Error::preflight("Stream moved while starting; retry"));
            }
            if publish(
                &repo,
                Some(plan.old),
                &plan.tree,
                [(path.clone(), plan.task), (claim.clone(), data.clone())]
                    .into_iter()
                    .chain(plan.items),
                &format!("Start Task {id}"),
            )? {
                return Ok(plan.warnings);
            }
        }
        Err(contention(&repo))
    })();
    let warnings = match result {
        Ok(warnings) => warnings,
        Err(e) => {
            checkout.remove()?;
            return Err(e);
        }
    };
    Ok(Started {
        id: id.into(),
        worktree: checkout.path,
        base: binding.base,
        warnings,
    })
}
