//! Give up a Task and keep all of it.
//!
//! The Task is marked abandoned and loses its claim. Its Records are parents of the State commit that says so, which
//! keeps them from being pruned. The checkout, its binding, the finish events and the Revisions stay, so that
//! `stw task reopen` can take the work up again.
use super::reopen::{claim_of, view, View};
use super::*;
use crate::task_storage::Lifecycle;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Eq, Debug)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Was {
    Planned,
    Running,
    Finished,
}

impl Was {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Was::Planned => "planned",
            Was::Running => "running",
            Was::Finished => "finished",
        }
    }
}

/// What the State keeps about an abandoned Task, until it is reopened.
#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
pub(crate) struct Abandonment {
    version: u8,
    task: String,
    pub actor: String,
    pub reason: Option<String>,
    pub at: i64,
    /// The generation of the claim or finish; it names the checkout.
    pub generation: Option<String>,
    pub was: Was,
    /// The kept checkout HEAD, including commits not assigned to a Record. Absent in older records.
    #[serde(default)]
    pub head: Option<String>,
}

pub(super) fn path(id: &str) -> String {
    format!("abandoned/{id}.json")
}

pub(super) fn abandonment_of(tree: &gix::Tree<'_>, id: &str) -> Result<Option<Abandonment>> {
    let path = path(id);
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        return Ok(None);
    }
    let record: Abandonment =
        serde_json::from_slice(&blob(tree, &path).map_err(refusal)?).map_err(refusal)?;
    if record.version != 1 || record.task != id || record.actor.is_empty() {
        return Err(Error::preflight("unsupported record of an abandoned Task"));
    }
    Ok(Some(record))
}

pub(crate) struct Found {
    pub was: Was,
    pub generation: Option<String>,
    /// The last Record, or the base of a Task without one.
    pub head: Option<gix::ObjectId>,
    /// The caller abandoned it before; there is nothing to do.
    pub already: bool,
}

/// Read only: what `abandon` would end for `actor`, or why not.
pub(crate) fn look(repo: &gix::Repository, id: &str, actor: &str) -> Result<Found> {
    let View { old, tree, task } = view(repo, id)?;
    let object = |oid: &crate::task_storage::Oid| {
        gix::ObjectId::from_hex(oid.hex().as_bytes()).map_err(refusal)
    };
    let head = task
        .records
        .as_ref()
        .and_then(|records| records.last())
        .or(task.base.as_ref())
        .map(object)
        .transpose()?;
    match task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => {
            return Err(Error::preflight(format!(
                "Task {id} has landed and stays as it is"
            )))
        }
        Lifecycle::Abandoned => {
            let record = abandonment_of(&tree, id)?
                .ok_or_else(|| Error::preflight(format!("Task {id} is abandoned")))?;
            if record.actor != actor {
                return Err(Error::preflight(format!(
                    "Task {id} was already abandoned by {}",
                    record.actor
                )));
            }
            return Ok(Found {
                was: record.was,
                generation: record.generation,
                head: record
                    .head
                    .as_deref()
                    .map(|head| gix::ObjectId::from_hex(head.as_bytes()).map_err(refusal))
                    .transpose()?
                    .or(head),
                already: true,
            });
        }
    }
    let refused = |holder: &str| {
        Error::preflight(format!(
            "Task {id} is held by {holder}; only the holder can abandon it; to take it over run stw task take {id}"
        ))
    };
    let (was, generation) = if task.base.is_none() {
        (Was::Planned, None)
    } else if let Some(claim) = claim_of(&tree, id)? {
        if claim.actor != actor {
            return Err(refused(&claim.actor));
        }
        (Was::Running, Some(claim.generation))
    } else {
        let finish = super::save::read_finished(repo, &tree, old, id, None)?.finish;
        let holder = super::take::holders_of(&tree, id)?.map_or(finish.actor, |h| h.holder);
        if holder != actor {
            return Err(refused(&holder));
        }
        (Was::Finished, Some(finish.generation))
    };
    Ok(Found {
        was,
        generation,
        head,
        already: false,
    })
}

/// One State transition. `checked_out` is the HEAD of the checkout: it is kept too, also when it holds commits that
/// no command of `stw` has taken into the Task.
pub(crate) fn publish_abandon(
    repo: &gix::Repository,
    id: &str,
    actor: &str,
    reason: Option<&str>,
    checked_out: Option<gix::ObjectId>,
) -> Result<Found> {
    for attempt in 0..32 {
        // Decide again on the State that is replaced: anything may have happened to the Task.
        let found = look(repo, id, actor)?;
        if found.already {
            return Ok(found);
        }
        let View {
            old,
            tree,
            mut task,
        } = view(repo, id)?;
        super::land::require_no_open_landing(&tree, id)?;
        task.lifecycle = Lifecycle::Abandoned;
        let record = Abandonment {
            version: 1,
            task: id.into(),
            actor: actor.into(),
            reason: reason.map(str::to_owned),
            at: gix::date::Time::now_local_or_utc().seconds,
            generation: found.generation.clone(),
            was: found.was,
            head: checked_out.or(found.head).map(|id| id.to_string()),
        };
        let mut keep: Vec<_> = found
            .head
            .into_iter()
            .filter(|_| found.was != Was::Planned)
            .collect();
        keep.extend(checked_out.filter(|id| !keep.contains(id)));
        let writes = [
            (
                format!("tasks/{}/{id}.cbor", &id[..2]),
                Some(Entry::Task(task).bytes().map_err(refusal)?),
            ),
            (
                path(id),
                Some(serde_json::to_vec(&record).map_err(failure)?),
            ),
            (format!("claims/{id}.json"), None),
        ];
        let message = format!("Abandon Task {id}");
        if super::publish_change(repo, old, &tree, &writes, &keep, &message)? {
            return Ok(Found {
                head: checked_out.or(found.head),
                ..found
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(repo))
}
