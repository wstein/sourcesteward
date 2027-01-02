//! Give a finished Task its claim again. No Record, Revision or finish event changes.
//!
//! The claim keeps the generation of the finish, which is also the name of the checkout. A process from before the
//! finish cannot write with it: every writer of an active Task holds the lock of the Task from its first read of the
//! State to its publication, and so does the finish. What such a process could have written was written before the
//! Task was finished, and a process that was killed writes nothing.
use super::commit::{on_stream, tracking_tip, StreamTips};
use super::start::Claim;
use super::*;
use crate::task_storage::Lifecycle;
use std::time::{Duration, Instant};

/// A finished Task that the caller may open again.
pub(crate) struct Finished {
    pub generation: String,
    /// The last Record, or the base of a Task without one.
    pub head: gix::ObjectId,
    /// The checkout HEAD kept by abandonment, if it differs from the last Record.
    pub kept_head: Option<gix::ObjectId>,
    /// Records the Stream already holds, while others it does not.
    pub on_stream: OnStream,
    base: String,
    actor: String,
    evidence: (Vec<u8>, Vec<u8>, Vec<u8>),
    /// The Task was abandoned: it is open again with this.
    pub abandoned: bool,
}

/// The Records on the Stream: those it holds themselves, which no command rewrites any more, and those it holds
/// only as a copy.
#[derive(Default)]
pub(crate) struct OnStream {
    pub held: Vec<gix::ObjectId>,
    pub copied: Vec<gix::ObjectId>,
}

pub(crate) enum Found {
    Finished(Finished),
    /// A Task that was abandoned before it was started: it is planned again.
    Planned,
    /// The caller already holds the Task.
    Open {
        generation: String,
        head: gix::ObjectId,
    },
}

pub(super) struct View<'a> {
    pub old: gix::ObjectId,
    pub tree: gix::Tree<'a>,
    pub task: crate::task_storage::Task,
}

pub(super) fn view<'a>(repo: &'a gix::Repository, id: &str) -> Result<View<'a>> {
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a full Task ID"));
    }
    let old = snapshot(repo)
        .map_err(refusal)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo.find_commit(old)?.tree()?;
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        return Err(Error::preflight(format!("no Task {id}")));
    }
    let raw = blob(&tree, &path).map_err(refusal)?;
    let Document::Known(Entry::Task(task)) = Document::read(&raw).map_err(refusal)? else {
        return Err(Error::preflight("unsupported Task"));
    };
    if key(task.id) != id {
        return Err(Error::preflight("Task identity mismatch"));
    }
    Ok(View { old, tree, task })
}

pub(super) fn claim_of(tree: &gix::Tree<'_>, id: &str) -> Result<Option<Claim>> {
    let path = format!("claims/{id}.json");
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        return Ok(None);
    }
    let claim: Claim =
        serde_json::from_slice(&blob(tree, &path).map_err(refusal)?).map_err(refusal)?;
    if claim.task != id {
        return Err(Error::preflight("invalid Task claim"));
    }
    Ok(Some(claim))
}

/// Read only: what `reopen` would do for `actor`, or why not.
pub(crate) fn look(repo: &gix::Repository, id: &str, actor: &str) -> Result<Found> {
    let View { old, tree, task } = view(repo, id)?;
    match task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => {
            return Err(Error::preflight(format!(
                "Task {id} has landed; plan the rework as a new Task with stw task create"
            )))
        }
        Lifecycle::Abandoned => return look_abandoned(repo, &tree, &task, id, actor),
    }
    // Before the Records are looked at: after an interrupted landing the Stream may have them already.
    super::land::require_no_open_landing(&tree, id)?;
    let (Some(base), Some(records)) = (task.base, task.records.as_ref()) else {
        return Err(Error::preflight(format!(
            "Task {id} has not been started; run stw task start {id}"
        )));
    };
    let object = |oid: &crate::task_storage::Oid| {
        gix::ObjectId::from_hex(oid.hex().as_bytes()).map_err(refusal)
    };
    let head = object(records.last().unwrap_or(&base))?;
    if let Some(claim) = claim_of(&tree, id)? {
        if claim.actor != actor {
            return Err(Error::preflight(format!(
                "Task {id} is claimed by {}; only the holder works on it; to take it over run stw task take {id}",
                claim.actor
            )));
        }
        return Ok(Found::Open {
            generation: claim.generation,
            head,
        });
    }
    let evidence = super::save::read_finished(repo, &tree, old, id, None)?;
    match super::take::holders_of(&tree, id)? {
        Some(holders) if holders.holder != actor => {
            return Err(Error::preflight(format!(
                "Task {id} was taken over by {}; only the holder can reopen it; to take it over run stw task take {id}",
                holders.holder
            )))
        }
        Some(_) => {}
        None if evidence.finish.actor != actor => {
            return Err(Error::preflight(format!(
                "Task {id} was finished by {}; only the author can reopen it; to take it over run stw task take {id}",
                evidence.finish.actor
            )))
        }
        None => {}
    }
    let records = records.iter().map(object).collect::<Result<Vec<_>>>()?;
    let on_stream = on_the_stream(repo, &tree, &task, object(&base)?, &records)?;
    if !records.is_empty() && on_stream.held.len() + on_stream.copied.len() == records.len() {
        return Err(Error::preflight(format!(
            "every Record of Task {id} is already on the Stream; plan the rework as a new Task with stw task create"
        )));
    }
    Ok(Found::Finished(Finished {
        generation: evidence.finish.generation.clone(),
        head,
        kept_head: None,
        on_stream,
        base: base.hex(),
        actor: actor.to_owned(),
        evidence: evidence.original,
        abandoned: false,
    }))
}

/// A started abandoned Task comes back for its last holder; a planned one is open to any named caller.
fn look_abandoned(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    task: &crate::task_storage::Task,
    id: &str,
    actor: &str,
) -> Result<Found> {
    let record = super::abandon::abandonment_of(tree, id)?.ok_or_else(|| {
        Error::preflight(format!(
            "Task {id} is abandoned; plan a new Task with stw task create"
        ))
    })?;
    if task.base.is_none() {
        return Ok(Found::Planned);
    }
    let holder = super::take::holders_of(tree, id)?.map(|holders| holders.holder);
    let allowed = match (&holder, record.was) {
        (Some(holder), super::abandon::Was::Finished) => holder,
        _ => &record.actor,
    };
    if allowed != actor {
        return Err(Error::preflight(format!(
            "Task {id} was abandoned by {}; only {allowed} can reopen it; plan a new Task with stw task create and bring its Records with stw record copy",
            record.actor
        )));
    }
    let (Some(base), Some(records), Some(generation)) =
        (task.base, task.records.as_ref(), record.generation.clone())
    else {
        return Ok(Found::Planned);
    };
    let object = |oid: &crate::task_storage::Oid| {
        gix::ObjectId::from_hex(oid.hex().as_bytes()).map_err(refusal)
    };
    let records = records.iter().map(object).collect::<Result<Vec<_>>>()?;
    let base_id = object(&base)?;
    let head = records.last().copied().unwrap_or(base_id);
    let kept_head = record
        .head
        .as_deref()
        .map(|head| gix::ObjectId::from_hex(head.as_bytes()).map_err(refusal))
        .transpose()?
        .filter(|kept| *kept != head);
    let on_stream = on_the_stream(repo, tree, task, base_id, &records)?;
    if !records.is_empty() && on_stream.held.len() + on_stream.copied.len() == records.len() {
        return Err(Error::preflight(format!(
            "every Record of Task {id} is already on the Stream; plan the rework as a new Task with stw task create"
        )));
    }
    Ok(Found::Finished(Finished {
        generation,
        head,
        kept_head,
        on_stream,
        base: base.hex(),
        actor: actor.to_owned(),
        evidence: (
            serde_json::to_vec(&record).map_err(failure)?,
            Vec::new(),
            Vec::new(),
        ),
        abandoned: true,
    }))
}

/// The Records the Stream holds: by ancestry as `stw amend` sees it, and as copies by the reader that list, status
/// and the Monitor use. A Stream that cannot be read to the end says nothing, so it is a refusal.
fn on_the_stream(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    task: &crate::task_storage::Task,
    base: gix::ObjectId,
    records: &[gix::ObjectId],
) -> Result<OnStream> {
    let mut found = OnStream::default();
    if records.is_empty() {
        return Ok(found);
    }
    let stream = registered(tree)
        .map_err(refusal)?
        .streams
        .into_iter()
        .find(|stream| stream.id == task.target)
        .ok_or_else(|| Error::preflight("unknown target Stream"))?;
    let unreadable = |why: String| {
        Error::preflight(format!(
            "cannot tell whether Records are on the Stream {}: {why}",
            stream.name
        ))
    };
    let local = repo
        .find_reference(stream.branch.as_str())
        .map_err(|e| unreadable(e.to_string()))?
        .peel_to_commit()
        .map_err(|e| unreadable(e.to_string()))?
        .id;
    let tracking = tracking_tip(repo, &stream.name);
    if tracking.is_none() && crate::repo::upstream_of(repo, &stream.name).full.is_some() {
        return Err(unreadable(
            "its upstream branch is not here; fetch it".into(),
        ));
    }
    let tips = StreamTips { local, tracking };
    let mut others = Vec::new();
    for record in records {
        if on_stream(repo, *record, &tips).map_err(|e| unreadable(e.to_string()))? {
            found.held.push(*record);
        } else {
            others.push(*record);
        }
    }
    if others.is_empty() {
        return Ok(found);
    }
    let deadline = Instant::now() + Duration::from_secs(10);
    let missing = crate::task::work::missing_copies(repo, records, local, base, deadline)
        .ok_or_else(|| {
            unreadable(
                "its history cannot be read to the end; if the clone is shallow, run git fetch --unshallow"
                    .into(),
            )
        })?;
    if let Some(missing) = missing {
        found.copied = others
            .into_iter()
            .filter(|id| {
                crate::task::work::patch(repo, *id).is_some_and(|id| !missing.contains(&id))
            })
            .collect();
    }
    Ok(found)
}

/// The Task as it is open again, and without the record that it was abandoned.
fn revive(id: &str, mut task: crate::task_storage::Task) -> Result<[(String, Option<Vec<u8>>); 2]> {
    task.lifecycle = Lifecycle::Open;
    Ok([
        (
            format!("tasks/{}/{id}.cbor", &id[..2]),
            Some(Entry::Task(task).bytes().map_err(refusal)?),
        ),
        (super::abandon::path(id), None),
    ])
}

/// One State transition: a planned Task that was abandoned is planned again.
pub(crate) fn publish_replan(repo: &gix::Repository, id: &str, actor: &str) -> Result<()> {
    for attempt in 0..32 {
        let Found::Planned = look(repo, id, actor)? else {
            return Err(Error::preflight("Task changed while reopening"));
        };
        let View { old, tree, task } = view(repo, id)?;
        let message = format!("Reopen Task {id}");
        if super::publish_change(repo, old, &tree, &revive(id, task)?, &[], &message)? {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(repo))
}

/// One State transition: the claim comes back and the pointer to the current finish goes. The events stay.
pub(crate) fn publish_reopen(repo: &gix::Repository, id: &str, finished: &Finished) -> Result<()> {
    let claim = serde_json::to_vec(&Claim {
        task: id.into(),
        actor: finished.actor.clone(),
        generation: finished.generation.clone(),
        base: finished.base.clone(),
        started_at: gix::date::Time::now_local_or_utc().seconds,
    })
    .map_err(failure)?;
    for attempt in 0..32 {
        // Check again on the State that is replaced: anything may have happened to the Task.
        let Found::Finished(now) = look(repo, id, &finished.actor)? else {
            return Err(Error::preflight("Task changed while reopening"));
        };
        if now.evidence != finished.evidence {
            return Err(Error::preflight("Task changed while reopening"));
        }
        let View { old, tree, task } = view(repo, id)?;
        super::land::require_no_open_landing(&tree, id)?;
        let mut writes = vec![
            (format!("claims/{id}.json"), Some(claim.clone())),
            (format!("finished/{id}/current.json"), None),
        ];
        if finished.abandoned {
            writes.extend(revive(id, task)?);
        }
        let message = format!("Reopen Task {id}");
        if super::publish_change(repo, old, &tree, &writes, &[], &message)? {
            return Ok(());
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(repo))
}

/// The Task that was reopened for this checkout, when the checkout is not bound to it: a reopen was interrupted.
pub(crate) fn unbound(repo: &gix::Repository) -> Option<String> {
    let name = repo.worktree()?.id().ok()??.to_string();
    let (id, generation) = name.split_once('-')?;
    if repo.git_dir().join("stw-task-binding").exists() {
        return None;
    }
    let tree = repo.find_commit(snapshot(repo).ok()??).ok()?.tree().ok()?;
    let claim = claim_of(&tree, id).ok()??;
    (claim.generation == generation).then(|| id.to_owned())
}
