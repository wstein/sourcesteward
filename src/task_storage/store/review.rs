//! Private review subjects are resolved only from an immutable saved occurrence.
use super::*;
use crate::task_storage::{Actor, Manifest, Number, Occurrence, Oid, RevisionRef, Task};
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

pub(crate) struct Subject {
    pub(crate) repository: Id,
    pub(crate) task: Id,
    pub(crate) task_name: String,
    pub(crate) number: u64,
    pub(crate) occurrence: Id,
    previous: Option<Id>,
    pub(crate) revision: RevisionRef,
    pub(crate) manifest: Manifest,
    target_branch: String,
    newer_work: bool,
    newer_saved: bool,
}

/// Determine whether the address names a native Task, without interpreting a
/// damaged Task or Revision as an old-style Change.
pub(crate) fn matches_task(repo: &gix::Repository, reference: &str) -> Result<bool> {
    let Some((prefix, _)) = reference.split_once('/') else {
        return Ok(false);
    };
    if prefix.len() < 4
        || !prefix
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Ok(false);
    }
    let Some(state) = snapshot(repo).map_err(failure)? else {
        return Ok(false);
    };
    let tree = repo
        .find_commit(state)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let Some(tasks) = tree.lookup_entry_by_path("tasks").map_err(failure)? else {
        return Ok(false);
    };
    let tasks = tasks
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    for shard in tasks.iter() {
        let shard = shard
            .map_err(failure)?
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in shard.iter() {
            let entry = entry.map_err(failure)?;
            let name = entry.filename().to_string();
            if name
                .strip_suffix(".cbor")
                .is_some_and(|id| id.starts_with(prefix))
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// What to say when a Task is named without one of its saved Revisions.
pub(crate) fn needs_revision(repo: &gix::Repository, reference: &str) -> Result<Option<String>> {
    if reference.contains('/') || !matches_task(repo, &format!("{reference}/1"))? {
        return Ok(None);
    }
    let Some(state) = snapshot(repo).map_err(failure)? else {
        return Ok(None);
    };
    let tree = repo
        .find_commit(state)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let mut numbered = task_names(repo)?
        .into_iter()
        .chain(state_tasks(&tree)?)
        .filter(|task| task.starts_with(reference))
        .collect::<BTreeSet<_>>();
    let Some(task) = numbered.pop_first() else {
        return Ok(None);
    };
    if !numbered.is_empty() {
        return Ok(None);
    }
    let mut latest = None;
    let path = format!("revisions/{task}/numbers");
    if let Some(numbers) = tree.lookup_entry_by_path(path.as_str()).map_err(failure)? {
        let numbers = numbers
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in numbers.iter() {
            let name = entry.map_err(failure)?.filename().to_string();
            let number = name
                .strip_suffix(".cbor")
                .and_then(|n| n.parse::<u64>().ok());
            latest = latest.max(number);
        }
    }
    Ok(Some(match latest {
        Some(number) => {
            format!("a Task review needs a saved Revision; use {task}/{number}")
        }
        None => format!(
            "a Task review needs a saved Revision and Task {task} has none; save one with stw task finish --save"
        ),
    }))
}

fn state_tasks(tree: &gix::Tree<'_>) -> Result<Vec<String>> {
    let mut names = Vec::new();
    let Some(tasks) = tree.lookup_entry_by_path("tasks").map_err(failure)? else {
        return Ok(names);
    };
    let tasks = tasks
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    for shard in tasks.iter() {
        let shard = shard
            .map_err(failure)?
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in shard.iter() {
            let name = entry.map_err(failure)?.filename().to_string();
            if let Some(id) = name.strip_suffix(".cbor") {
                names.push(id.to_owned());
            }
        }
    }
    Ok(names)
}

/// Pin one state tree and verify all links and Record parents before starting a review.
pub(crate) fn subject(repo: &gix::Repository, reference: &str) -> Result<Subject> {
    subject_at(repo, reference, None)
}

fn subject_at(
    repo: &gix::Repository,
    reference: &str,
    pinned: Option<gix::ObjectId>,
) -> Result<Subject> {
    let (prefix, number) = reference
        .split_once('/')
        .ok_or_else(|| Error::preflight("name a saved Task Revision as TASK/NUMBER"))?;
    if !(4..=21).contains(&prefix.len())
        || !prefix
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        || number.is_empty()
        || (number.len() > 1 && number.starts_with('0'))
    {
        return Err(Error::preflight(
            "expected a Task ID and a positive Revision number",
        ));
    }
    let number: u64 = number
        .parse()
        .map_err(|_| Error::preflight("expected a positive Revision number"))?;
    if number == 0 {
        return Err(Error::preflight("expected a positive Revision number"));
    }
    let state = match pinned {
        Some(state) => state,
        None => snapshot(repo)
            .map_err(failure)?
            .ok_or_else(|| Error::preflight("run stw init first"))?,
    };
    let tree = repo
        .find_commit(state)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let registration = registered(&tree).map_err(failure)?;
    let tasks = tree
        .lookup_entry_by_path("tasks")
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("no matching Task"))?
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    let mut ids = Vec::new();
    for shard in tasks.iter() {
        let shard = shard.map_err(failure)?;
        let directory = shard
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in directory.iter() {
            let entry = entry.map_err(failure)?;
            let filename = entry.filename().to_string();
            if let Some(id) = filename.strip_suffix(".cbor") {
                if id.starts_with(prefix) {
                    ids.push(id.to_owned());
                }
            }
        }
    }
    let task_name = match ids.as_slice() {
        [one] => one.clone(),
        [] => return Err(Error::preflight(format!("no Task matches {prefix}"))),
        _ => {
            return Err(Error::preflight(format!(
                "Task prefix {prefix} is ambiguous; name the full Task ID"
            )))
        }
    };
    let task_data = blob(
        &tree,
        &format!("tasks/{}/{task_name}.cbor", &task_name[..2]),
    )
    .map_err(failure)?;
    let task_doc = Document::read(&task_data).map_err(failure)?;
    let Entry::Task(Task {
        id,
        target,
        base,
        records,
        ..
    }) = task_doc.entry().map_err(failure)?
    else {
        return Err(Error::repository("invalid Task record"));
    };
    if key(*id) != task_name || !registration.streams.iter().any(|s| s.id == *target) {
        return Err(Error::repository("Task identity or Stream does not match"));
    }
    let prefix = format!("revisions/{task_name}");
    let number_path = format!("{prefix}/numbers/{number}.cbor");
    if tree
        .lookup_entry_by_path(number_path.as_str())
        .map_err(failure)?
        .is_none()
    {
        return Err(Error::preflight(format!("no saved Revision {task_name}/{number}; if the Task is finished, run stw task save {task_name}")));
    }
    let number_data = blob(&tree, &number_path).map_err(failure)?;
    let number_doc = Document::read(&number_data).map_err(failure)?;
    let Entry::Number(Number {
        task,
        number: stored_number,
        occurrence,
    }) = number_doc.entry().map_err(failure)?
    else {
        return Err(Error::repository("invalid Revision number"));
    };
    if *task != *id || *stored_number != number {
        return Err(Error::repository("Revision number does not match Task"));
    }
    let occurrence_data = blob(
        &tree,
        &format!("{prefix}/occurrences/{}.cbor", key(*occurrence)),
    )
    .map_err(failure)?;
    let occurrence_doc = Document::read(&occurrence_data).map_err(failure)?;
    let Entry::Occurrence(Occurrence {
        id: occurrence_id,
        task,
        revision,
        ..
    }) = occurrence_doc.entry().map_err(failure)?
    else {
        return Err(Error::repository("invalid Revision occurrence"));
    };
    if *occurrence_id != *occurrence || *task != *id || revision.task != *id {
        return Err(Error::repository("Revision occurrence does not match Task"));
    }
    let digest: String = revision.digest.iter().map(|b| format!("{b:02x}")).collect();
    let manifest_data =
        blob(&tree, &format!("{prefix}/manifests/{digest}.cbor")).map_err(failure)?;
    let Entry::Occurrence(occ) = occurrence_doc.entry().map_err(failure)? else {
        unreachable!()
    };
    occ.check_manifest(&manifest_data).map_err(failure)?;
    let manifest_doc = Document::read(&manifest_data).map_err(failure)?;
    let Entry::Manifest(manifest) = manifest_doc.entry().map_err(failure)? else {
        return Err(Error::repository("invalid Revision manifest"));
    };
    let target_branch = registration
        .streams
        .iter()
        .find(|stream| stream.id == *target)
        .ok_or_else(|| Error::repository("Revision Stream is not registered"))?
        .branch
        .clone();
    if manifest.repository != registration.repository
        || manifest.task != *id
        || manifest.target != *target
    {
        return Err(Error::repository(
            "Revision manifest does not match repository, Task or Stream",
        ));
    }
    let saved = |number: Option<u64>| -> Result<bool> {
        let Some(number) = number else {
            return Ok(false);
        };
        Ok(tree
            .lookup_entry_by_path(format!("{prefix}/numbers/{number}.cbor"))
            .map_err(failure)?
            .is_some())
    };
    let newer_saved = saved(number.checked_add(1))?;
    // what may be unsaved is told against the newest saved Revision
    let newer_work = if newer_saved {
        let mut newest = number + 1;
        while saved(newest.checked_add(1))? {
            newest += 1;
        }
        subject_at(repo, &format!("{task_name}/{newest}"), Some(state))?.newer_work
    } else {
        *base != Some(manifest.base) || records.as_deref() != Some(manifest.records.as_slice())
    };
    manifest
        .check_parents(|record| {
            let oid = gix::ObjectId::from_hex(record.hex().as_bytes()).ok()?;
            let commit = repo.find_commit(oid).ok()?;
            let mut parents = commit.parent_ids();
            let parent = parents.next()?.detach();
            if parents.next().is_some() {
                return None;
            }
            Some(Oid::Sha1(parent.as_slice().try_into().ok()?))
        })
        .map_err(failure)?;
    repo.find_commit(gix::ObjectId::from_hex(manifest.head.hex().as_bytes()).map_err(failure)?)
        .map_err(failure)?;
    Ok(Subject {
        repository: registration.repository,
        task: *id,
        task_name,
        number,
        occurrence: *occurrence,
        previous: occ.previous,
        revision: revision.clone(),
        manifest: manifest.clone(),
        target_branch,
        newer_work,
        newer_saved,
    })
}

/// Review events are never stored in the shared State tree.
const PRIVATE_REVIEW: &str = "refs/stw/v2/private-review";
const MAX_TREE_BYTES: u64 = 512 * 1024 * 1024;
const MAX_HISTORY_BYTES: u64 = 512 * 1024 * 1024;
const MAX_EVENT_BYTES: u64 = 16 * 1024;

pub(crate) fn private_tip(repo: &gix::Repository) -> Result<Option<gix::ObjectId>> {
    Ok(task_tips(repo)?.into_iter().next().map(|(_, id)| id))
}

fn review_ref(task: &str) -> String {
    format!("{PRIVATE_REVIEW}/{task}")
}

fn task_names(repo: &gix::Repository) -> Result<Vec<String>> {
    if repo
        .try_find_reference(PRIVATE_REVIEW)
        .map_err(failure)?
        .is_some()
    {
        return Err(Error::repository(
            "legacy private review history requires separate handling",
        ));
    }
    let prefix = format!("{PRIVATE_REVIEW}/");
    let refs = repo.references().map_err(failure)?;
    let mut names = Vec::new();
    for reference in refs.prefixed(prefix.as_str()).map_err(failure)? {
        let name = match reference {
            Ok(reference) => reference.name().as_bstr().to_string(),
            Err(error) => {
                let Some(decoded) =
                    error.downcast_any_ref::<gix::refs::file::find::ReferenceDecode>()
                else {
                    return Err(failure(error));
                };
                let mut root = std::path::PathBuf::new();
                if let Some(namespace) = &repo.refs.namespace {
                    root.push(namespace.to_path().map_err(failure)?);
                }
                root.push(PRIVATE_REVIEW);
                let task = decoded
                    .relative_path
                    .strip_prefix(root)
                    .map_err(|_| Error::repository("invalid private review ref"))?;
                let task = (task.components().count() == 1)
                    .then(|| task.to_str())
                    .flatten()
                    .ok_or_else(|| Error::repository("invalid private review ref"))?;
                format!("{prefix}{task}")
            }
        };
        let task = name
            .strip_prefix(&prefix)
            .ok_or_else(|| Error::repository("invalid private review ref"))?;
        if task.len() != 21
            || crate::change::meta::normalize_id(task).as_deref() != Some(task)
            || !task
                .as_bytes()
                .first()
                .is_some_and(|c| b"GHJKMNPQRSTVWXYZ".contains(c))
        {
            return Err(Error::repository("invalid private review ref"));
        }
        names.push(task.to_owned());
    }
    Ok(names)
}

fn task_tips(repo: &gix::Repository) -> Result<Vec<(String, gix::ObjectId)>> {
    task_names(repo)?
        .into_iter()
        .map(|task| {
            let tip = task_tip(repo, &task)?
                .ok_or_else(|| Error::repository("private review ref disappeared"))?;
            Ok((task, tip))
        })
        .collect()
}

fn task_tip(repo: &gix::Repository, task: &str) -> Result<Option<gix::ObjectId>> {
    if repo
        .try_find_reference(PRIVATE_REVIEW)
        .map_err(failure)?
        .is_some()
    {
        return Err(Error::repository(
            "legacy private review history requires separate handling",
        ));
    }
    match repo
        .try_find_reference(review_ref(task).as_str())
        .map_err(failure)?
    {
        None => Ok(None),
        Some(reference) => reference
            .try_id()
            .map(|id| Some(id.detach()))
            .ok_or_else(|| Error::repository("private review reference is symbolic")),
    }
}

/// Bound the exact Git object graph; gitlinks refer to other repositories and are not sent here.
fn object_graph(
    repo: &gix::Repository,
    roots: &[gix::ObjectId],
) -> Result<std::collections::BTreeSet<gix::ObjectId>> {
    let mut pending = roots.to_vec();
    let mut seen = std::collections::BTreeSet::new();
    let mut metadata_bytes = 0u64;
    let mut warned_size = false;
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        if seen.len() == 1_000_001 {
            eprintln!("warning: large Git object graph; verifying every object");
        }
        let header = repo
            .find_header(id)
            .map_err(|_| Error::repository("cannot verify private review isolation"))?;
        if header.kind() == gix::object::Kind::Blob {
            continue;
        }
        metadata_bytes = metadata_bytes.checked_add(header.size()).ok_or_else(|| {
            Error::repository("cannot verify private review isolation: size limit")
        })?;
        if metadata_bytes > 512 * 1024 * 1024 && !warned_size {
            eprintln!("warning: large Git metadata graph; verifying every object");
            warned_size = true;
        }
        let object = repo
            .find_object(id)
            .map_err(|_| Error::repository("cannot verify private review isolation"))?;
        match object.kind {
            gix::object::Kind::Blob => unreachable!(),
            gix::object::Kind::Commit => {
                let commit = object
                    .try_into_commit()
                    .map_err(|_| Error::repository("cannot verify private review isolation"))?;
                pending.push(
                    commit
                        .tree_id()
                        .map_err(|_| Error::repository("cannot verify private review isolation"))?
                        .detach(),
                );
                pending.extend(commit.parent_ids().map(|id| id.detach()));
            }
            gix::object::Kind::Tree => {
                let tree = object
                    .try_into_tree()
                    .map_err(|_| Error::repository("cannot verify private review isolation"))?;
                for entry in tree.iter() {
                    let entry = entry
                        .map_err(|_| Error::repository("cannot verify private review isolation"))?;
                    if !entry.mode().is_commit() {
                        pending.push(entry.oid().to_owned());
                    }
                }
            }
            gix::object::Kind::Tag => {
                let tag = object
                    .try_into_tag()
                    .map_err(|_| Error::repository("cannot verify private review isolation"))?;
                pending.push(
                    tag.target_id()
                        .map_err(|_| Error::repository("cannot verify private review isolation"))?
                        .detach(),
                );
            }
        }
    }
    Ok(seen)
}

/// State and Review metadata trees are private; Record parents are not.
pub(crate) fn has_private(repo: &gix::Repository) -> Result<bool> {
    Ok(snapshot(repo).map_err(failure)?.is_some() || private_tip(repo)?.is_some())
}

fn private_graph(repo: &gix::Repository) -> Result<std::collections::BTreeSet<gix::ObjectId>> {
    let mut commits = std::collections::BTreeSet::new();
    let mut reviews = std::collections::BTreeSet::new();
    let mut states_seen = std::collections::BTreeSet::new();
    let mut trees = Vec::new();
    let mut states = Vec::new();
    if let Some(state) = snapshot(repo).map_err(failure)? {
        states.push(state);
    }
    for (_, tip) in task_tips(repo)? {
        let mut next = Some(tip);
        while let Some(id) = next {
            if !reviews.insert(id) {
                break;
            }
            if reviews.len() == 1_000_001 {
                eprintln!("warning: large private Review history; verifying every commit");
            }
            commits.insert(id);
            let commit = repo.find_commit(id).map_err(failure)?;
            trees.push(commit.tree_id().map_err(failure)?.detach());
            let mut parents = commit.parent_ids();
            next = parents.next().map(|id| id.detach());
            if let Some(state) = parents.next() {
                states.push(state.detach());
            }
            if parents.next().is_some() {
                return Err(Error::repository("cannot verify private review isolation"));
            }
        }
    }
    while let Some(id) = states.pop() {
        if !states_seen.insert(id) {
            continue;
        }
        if states_seen.len() == 1_000_001 {
            eprintln!("warning: large private State history; verifying every commit");
        }
        if reviews.contains(&id) {
            return Err(Error::repository("cannot verify private review isolation"));
        }
        commits.insert(id);
        let commit = repo.find_commit(id).map_err(failure)?;
        trees.push(commit.tree_id().map_err(failure)?.detach());
        if let Some(parent) = commit.parent_ids().next() {
            states.push(parent.detach());
        };
    }
    commits.extend(object_graph(repo, &trees)?);
    Ok(commits)
}

/// True if an outgoing graph needs any private metadata object.
pub(crate) fn private_outgoing(repo: &gix::Repository, outgoing: &[gix::ObjectId]) -> Result<bool> {
    if outgoing.is_empty() {
        return Ok(false);
    }
    let private = private_graph(repo)?;
    if private.is_empty() {
        return Ok(false);
    }
    let sent = object_graph(repo, outgoing)?;
    Ok(private.intersection(&sent).next().is_some())
}

/// Verify that the comparison occurrence is on this Task's earlier saved chain.
fn verify_delta(repo: &gix::Repository, saved: &Subject, delta: Id) -> Result<()> {
    let mut number = saved.number;
    let mut previous = saved.previous;
    while number > 1 {
        let Some(expected) = previous else { break };
        number -= 1;
        let reference = format!("{}/{}", saved.task_name, number);
        let earlier = subject(repo, &reference)
            .map_err(|_| Error::repository("cannot verify delta Revision history"))?;
        if earlier.repository != saved.repository
            || earlier.task != saved.task
            || earlier.occurrence != expected
        {
            return Err(Error::repository("invalid delta Revision history"));
        }
        if expected == delta {
            return Ok(());
        }
        previous = earlier.previous;
    }
    Err(Error::repository(
        "delta does not identify an earlier saved occurrence",
    ))
}

/// A malformed or incomplete private history is never treated as an empty one.
#[cfg(test)]
fn history(
    repo: &gix::Repository,
    tip: Option<gix::ObjectId>,
) -> Result<Vec<crate::task_storage::ReviewEvent>> {
    history_with_state(repo, tip, None)
}

#[cfg(test)]
fn history_at(
    repo: &gix::Repository,
    tip: Option<gix::ObjectId>,
    state: gix::ObjectId,
) -> Result<Vec<crate::task_storage::ReviewEvent>> {
    history_with_state(repo, tip, Some(state))
}

fn task_history_at(
    repo: &gix::Repository,
    task: &str,
    tip: Option<gix::ObjectId>,
    state: Option<gix::ObjectId>,
) -> Result<Vec<crate::task_storage::ReviewEvent>> {
    let rows = history_with_state(repo, tip, state)?;
    if rows.iter().any(|row| key(row.task) != task) {
        return Err(Error::repository(
            "private review event belongs to another Task",
        ));
    }
    Ok(rows)
}

fn task_history(
    repo: &gix::Repository,
    task: &str,
    state: Option<gix::ObjectId>,
) -> Result<(Option<gix::ObjectId>, Vec<crate::task_storage::ReviewEvent>)> {
    let tip = task_tip(repo, task)?;
    Ok((tip, task_history_at(repo, task, tip, state)?))
}

/// Capture ref names and exact tips before and after unqualified selection.
/// An unreadable or symbolic ref stays unknown rather than becoming an empty history.
fn task_snapshot(repo: &gix::Repository) -> Result<Vec<(String, Option<gix::ObjectId>)>> {
    let mut names = task_names(repo)?;
    names.sort();
    Ok(names
        .into_iter()
        .map(|task| {
            let tip = task_tip(repo, &task).ok().flatten();
            (task, tip)
        })
        .collect())
}

/// Bind a reply or disposition to its original review event.
fn followup_event(
    id: Id,
    parent: &crate::task_storage::ReviewEvent,
    actor: Actor,
    payload: crate::task_storage::ReviewPayload,
) -> crate::task_storage::ReviewEvent {
    crate::task_storage::ReviewEvent {
        id,
        session: parent.session,
        repository: parent.repository,
        task: parent.task,
        occurrence: parent.occurrence,
        revision: parent.revision.clone(),
        actor,
        recorded_at: gix::date::Time::now_local_or_utc().seconds,
        number: parent.number,
        payload,
    }
}

/// Recheck the selected event against the latest Task history after a CAS retry.
fn selected_event<'a>(
    rows: &'a [crate::task_storage::ReviewEvent],
    target: &str,
    kind: &str,
    matches: impl Fn(&crate::task_storage::ReviewEvent) -> bool,
) -> Result<&'a crate::task_storage::ReviewEvent> {
    let mut found = rows
        .iter()
        .filter(|row| matches(row) && key(row.id).starts_with(target));
    match (found.next(), found.next()) {
        (None, _) => Err(Error::preflight(format!("no {kind} matches that ID"))),
        (Some(one), None) => Ok(one),
        (Some(_), Some(_)) => Err(Error::preflight(format!("{kind} ID is ambiguous"))),
    }
}

/// Full random IDs can be found despite an unreadable unrelated Task. A prefix
/// cannot prove uniqueness until every Task history was read successfully.
fn find_event_task(
    repo: &gix::Repository,
    target: &str,
    state: Option<gix::ObjectId>,
    scope: Option<&str>,
    missing: &'static str,
    matches: impl Fn(&crate::task_storage::ReviewEvent) -> bool,
) -> Result<String> {
    if let Some(scope) = scope {
        let revision = if scope.contains('/') {
            scope.to_owned()
        } else {
            format!("{scope}/1")
        };
        let task = key(subject_at(repo, &revision, state)?.task);
        let (_, rows) = task_history(repo, &task, state)?;
        let count = rows
            .iter()
            .filter(|row| matches(row) && key(row.id).starts_with(target))
            .count();
        return match count {
            0 => Err(Error::preflight(missing)),
            1 => Ok(task),
            _ => Err(Error::preflight(format!(
                "ambiguous review ID in Task {task}"
            ))),
        };
    }
    for _ in 0..32 {
        let before = task_snapshot(repo)?;
        let mut found = Vec::new();
        let mut unreadable = Vec::new();
        for (task, tip) in &before {
            let result = if tip.is_some() {
                task_history_at(repo, task, *tip, state)
            } else {
                Err(Error::repository("unreadable Task review ref"))
            };
            match result {
                Ok(rows) => {
                    for event in rows
                        .iter()
                        .filter(|row| matches(row) && key(row.id).starts_with(target))
                    {
                        found.push((task.clone(), key(event.id)));
                    }
                }
                Err(_) => unreadable.push(task.clone()),
            }
        }
        if task_snapshot(repo)? != before {
            continue;
        }
        if found.len() > 1 {
            return Err(Error::preflight(format!(
                "ambiguous review ID in Tasks {}",
                found
                    .iter()
                    .map(|(task, _)| task.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )));
        }
        if !unreadable.is_empty() {
            let tasks = unreadable.join(", ");
            if target.len() != 21 || found.is_empty() {
                return Err(Error::repository(format!("cannot search unreadable Task review histories: {tasks}; use a full ID or select a Task")));
            }
            eprintln!("warning: unreadable Task review histories: {tasks}");
        }
        return found
            .into_iter()
            .next()
            .map(|(task, _)| task)
            .ok_or_else(|| Error::preflight(missing));
    }
    Err(Error::repository(
        "Task review refs changed while selecting; retry",
    ))
}

fn find_session_task(
    repo: &gix::Repository,
    actor: &str,
    revision: Option<&str>,
    session: Option<&str>,
    pending_vote: Option<(i64, &str)>,
    allow_unreadable: bool,
) -> Result<String> {
    use crate::task_storage::ReviewPayload;
    if let Some(session) = session {
        if !(4..=21).contains(&session.len())
            || !session
                .bytes()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Err(Error::preflight("expected a session ID or unique prefix"));
        }
        return find_event_task(
            repo,
            session,
            None,
            revision,
            "no review session matches that ID",
            |row| matches!(row.payload, ReviewPayload::Start { .. }),
        );
    }
    if let Some(revision) = revision {
        return Ok(key(subject(repo, revision)?.task));
    }
    for _ in 0..32 {
        let before = task_snapshot(repo)?;
        let mut tasks = Vec::new();
        let mut unreadable = Vec::new();
        let mut cause = None;
        for (task, tip) in &before {
            let result = if tip.is_some() {
                task_history_at(repo, task, *tip, None)
            } else {
                Err(Error::repository("unreadable Task review ref"))
            };
            let rows = match result {
                Ok(rows) => rows,
                Err(error) => {
                    cause = Some(error);
                    unreadable.push(task.clone());
                    continue;
                }
            };
            let mut found = false;
            for start in rows
                .iter()
                .filter(|row| row.actor == Actor::Declared(actor.into()))
            {
                let ReviewPayload::Start { checkout, .. } = start.payload else {
                    continue;
                };
                let finished = rows.iter().any(|row| {
                    row.session == start.session
                        && matches!(row.payload, ReviewPayload::Vote { .. })
                });
                let matching_vote = pending_vote.is_some_and(|(value, reason)| rows.iter().any(|row| {
                    row.session == start.session && matches!(&row.payload, ReviewPayload::Vote { value: saved, reason: saved_reason, .. } if *saved == value && saved_reason == reason)
                }));
                let pending = if matching_vote && finished {
                    match checkout {
                        Some(generation) => crate::task::checkout::review_binding_pending(
                            repo,
                            task,
                            &key(generation),
                        )?,
                        None => false,
                    }
                } else {
                    false
                };
                found |= !finished || pending;
            }
            if found {
                tasks.push(task.clone());
            }
        }
        if task_snapshot(repo)? != before {
            continue;
        }
        if !unreadable.is_empty() {
            let tasks_unreadable = unreadable.join(", ");
            if let (1, Some(error)) = (before.len(), cause) {
                // nothing else could be meant, so say why it cannot be read
                return Err(error);
            }
            if allow_unreadable && tasks.len() == 1 {
                eprintln!("warning: unreadable Task review histories: {tasks_unreadable}");
            } else {
                return Err(Error::repository(format!(
                    "cannot inspect Task review histories: {tasks_unreadable}; select a Revision"
                )));
            }
        }
        return match tasks.as_slice() {
            [task] => Ok(task.clone()),
            [] => Err(Error::preflight("start a review session first")),
            _ => Err(Error::preflight(
                "multiple review sessions match; select one with --revision",
            )),
        };
    }
    Err(Error::repository(
        "Task review refs changed while selecting; retry",
    ))
}

fn history_with_state(
    repo: &gix::Repository,
    tip: Option<gix::ObjectId>,
    pinned: Option<gix::ObjectId>,
) -> Result<Vec<crate::task_storage::ReviewEvent>> {
    use gix::objs::Kind;
    use std::collections::BTreeSet;
    let Some(tip) = tip else {
        return Ok(Vec::new());
    };
    let header = repo.find_header(tip).map_err(failure)?;
    if header.kind() != Kind::Commit || header.size() > MAX_EVENT_BYTES {
        return Err(Error::repository("invalid private review history"));
    }
    let tree = repo
        .find_commit(tip)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let mut roots = tree.iter();
    let Some(root) = roots.next() else {
        return Err(Error::repository("empty private review history"));
    };
    let root = root.map_err(failure)?;
    if root.filename() != "events"
        || root.mode().kind() != EntryKind::Tree
        || roots.next().is_some()
    {
        return Err(Error::repository("invalid private review history tree"));
    }
    let header = repo.find_header(root.oid()).map_err(failure)?;
    if header.kind() != Kind::Tree || header.size() > MAX_TREE_BYTES {
        return Err(Error::repository(
            "private review history exceeds its read limit",
        ));
    }
    let directory = root
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    let mut total_bytes = 0u64;
    for entry in directory.iter() {
        let entry = entry.map_err(failure)?;
        let sequence = rows.len() + 1;
        if entry.filename().to_string() != format!("{sequence:020}.cbor")
            || entry.mode().kind() != EntryKind::Blob
        {
            return Err(Error::repository(
                "invalid or oversized private review history",
            ));
        }
        let header = repo.find_header(entry.oid()).map_err(failure)?;
        if header.kind() != Kind::Blob || header.size() > MAX_EVENT_BYTES {
            return Err(Error::repository(
                "invalid or oversized private review event",
            ));
        }
        total_bytes = total_bytes.checked_add(header.size()).ok_or_else(|| {
            Error::repository("private review history exceeds its data-size limit")
        })?;
        if total_bytes > MAX_HISTORY_BYTES {
            return Err(Error::repository(
                "private review history exceeds its data-size limit",
            ));
        }
        let data = &entry
            .object()
            .map_err(failure)?
            .try_into_blob()
            .map_err(failure)?
            .data;
        let Document::Known(Entry::ReviewEvent(event)) = Document::read(data).map_err(failure)?
        else {
            return Err(Error::repository("unsupported private review event"));
        };
        if !ids.insert(event.id) {
            return Err(Error::repository("duplicate private review event"));
        }
        rows.push(event);
    }
    if rows.is_empty() {
        return Err(Error::repository("empty private review history"));
    }
    let state = match pinned {
        Some(state) => state,
        None => snapshot(repo)
            .map_err(failure)?
            .ok_or_else(|| Error::repository("private review history has no repository state"))?,
    };
    let tree = repo
        .find_commit(state)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let repository = registered(&tree).map_err(failure)?.repository;
    if rows.iter().any(|event| event.repository != repository) {
        return Err(Error::repository(
            "private review event has a different repository",
        ));
    }
    let mut subjects = std::collections::BTreeMap::new();
    for event in &rows {
        let address = (event.task, event.number);
        if !subjects.contains_key(&address) {
            let reference = format!("{}/{}", key(event.task), event.number);
            let saved = subject_at(repo, &reference, Some(state)).map_err(|_| {
                Error::repository("cannot verify saved Revision for private review event")
            })?;
            subjects.insert(address, saved);
        }
        let saved = subjects.get(&address).expect("subject was inserted");
        if saved.repository != event.repository
            || saved.occurrence != event.occurrence
            || saved.revision != event.revision
        {
            return Err(Error::repository(
                "private review event does not match its saved Revision",
            ));
        }
        if let crate::task_storage::ReviewPayload::Start { head, delta, .. } = &event.payload {
            if *head != saved.manifest.head {
                return Err(Error::repository(
                    "private review start does not match its saved Revision",
                ));
            }
            if let Some(delta) = delta {
                verify_delta(repo, saved, *delta)?;
            }
        }
    }
    let mut sessions = std::collections::BTreeMap::new();
    let mut findings = std::collections::BTreeMap::new();
    let mut addresses = std::collections::BTreeMap::new();
    let mut withdrawn = BTreeSet::new();
    let mut confirmed = BTreeSet::new();
    let mut votes = std::collections::BTreeMap::new();
    let mut withdrawn_votes = BTreeSet::new();
    let mut finished = BTreeSet::new();
    for event in &rows {
        match &event.payload {
            crate::task_storage::ReviewPayload::Start { .. } => {
                if sessions.insert(event.session, event).is_some() {
                    return Err(Error::repository("duplicate review session"));
                }
            }
            crate::task_storage::ReviewPayload::Finding { .. } => {
                let start: &&crate::task_storage::ReviewEvent = sessions
                    .get(&event.session)
                    .ok_or_else(|| Error::repository("finding has no review session"))?;
                if finished.contains(&event.session)
                    || event.repository != start.repository
                    || event.task != start.task
                    || event.occurrence != start.occurrence
                    || event.revision != start.revision
                    || event.number != start.number
                    || event.actor != start.actor
                {
                    return Err(Error::repository(
                        "finding does not match its review session",
                    ));
                }
                findings.insert(event.id, event);
            }
            crate::task_storage::ReviewPayload::Reply { finding, .. } => {
                let parent: &&crate::task_storage::ReviewEvent = findings
                    .get(finding)
                    .ok_or_else(|| Error::repository("reply has no original finding"))?;
                if event.session != parent.session
                    || event.repository != parent.repository
                    || event.task != parent.task
                    || event.occurrence != parent.occurrence
                    || event.revision != parent.revision
                    || event.number != parent.number
                {
                    return Err(Error::repository("reply does not match its finding"));
                }
            }
            crate::task_storage::ReviewPayload::WithdrawFinding { finding, .. } => {
                let parent: &&crate::task_storage::ReviewEvent = findings
                    .get(finding)
                    .ok_or_else(|| Error::repository("withdrawal has no original finding"))?;
                if event.session != parent.session
                    || event.repository != parent.repository
                    || event.task != parent.task
                    || event.occurrence != parent.occurrence
                    || event.revision != parent.revision
                    || event.number != parent.number
                    || event.actor != parent.actor
                    || confirmed.contains(finding)
                    || !withdrawn.insert(*finding)
                {
                    return Err(Error::repository("invalid finding withdrawal"));
                }
            }
            crate::task_storage::ReviewPayload::Vote { .. } => {
                let start: &&crate::task_storage::ReviewEvent = sessions
                    .get(&event.session)
                    .ok_or_else(|| Error::repository("vote has no review session"))?;
                if event.repository != start.repository
                    || event.task != start.task
                    || event.occurrence != start.occurrence
                    || event.revision != start.revision
                    || event.number != start.number
                    || event.actor != start.actor
                    || !finished.insert(event.session)
                {
                    return Err(Error::repository("invalid review vote session"));
                }
                votes.insert(event.id, event);
            }
            crate::task_storage::ReviewPayload::WithdrawVote { vote, .. } => {
                let parent: &&crate::task_storage::ReviewEvent = votes
                    .get(vote)
                    .ok_or_else(|| Error::repository("withdrawal has no original vote"))?;
                if event.session != parent.session
                    || event.repository != parent.repository
                    || event.task != parent.task
                    || event.occurrence != parent.occurrence
                    || event.revision != parent.revision
                    || event.number != parent.number
                    || event.actor != parent.actor
                    || !withdrawn_votes.insert(*vote)
                {
                    return Err(Error::repository("invalid vote withdrawal"));
                }
            }
            crate::task_storage::ReviewPayload::Address { finding, .. } => {
                let parent: &&crate::task_storage::ReviewEvent = findings
                    .get(finding)
                    .ok_or_else(|| Error::repository("address has no original finding"))?;
                if event.session != parent.session
                    || event.repository != parent.repository
                    || event.task != parent.task
                    || event.occurrence != parent.occurrence
                    || event.revision != parent.revision
                    || event.number != parent.number
                    || withdrawn.contains(finding)
                {
                    return Err(Error::repository("address does not match an open finding"));
                }
                addresses.insert(event.id, event);
            }
            crate::task_storage::ReviewPayload::Confirmation {
                finding,
                address,
                record,
                foreign_origins,
                reason,
            } => {
                let original: &&crate::task_storage::ReviewEvent = findings
                    .get(finding)
                    .ok_or_else(|| Error::repository("confirmation has no finding"))?;
                let fix: &&crate::task_storage::ReviewEvent = addresses
                    .get(address)
                    .ok_or_else(|| Error::repository("confirmation has no address"))?;
                let start: &&crate::task_storage::ReviewEvent = sessions
                    .get(&event.session)
                    .ok_or_else(|| Error::repository("confirmation has no review session"))?;
                if foreign_origins.is_empty() != reason.is_none()
                    || reason
                        .as_ref()
                        .is_some_and(|text| text.trim().is_empty() || text.chars().count() > 2000)
                    || finished.contains(&event.session)
                    || withdrawn.contains(finding)
                    || event.actor != start.actor
                    || event.repository != start.repository
                    || event.task != start.task
                    || event.occurrence != start.occurrence
                    || event.revision != start.revision
                    || event.number != start.number
                    || event.task != original.task
                    || event.repository != original.repository
                    || event.number <= original.number
                    || !matches!(fix.payload, crate::task_storage::ReviewPayload::Address { finding: linked, record: fixed, .. } if linked == *finding && fixed == *record)
                {
                    return Err(Error::repository("cannot verify finding confirmation"));
                }
                // Current authorship belongs to the read-side proof. New source evidence
                // can invalidate a confirmation without corrupting its recorded event.
                confirmed.insert(*finding);
            }
        }
    }
    Ok(rows)
}

fn append<T>(mut attempt: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    for number in 0..32 {
        if let Some(result) = attempt()? {
            return Ok(result);
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + number));
    }
    Err(Error::repository(
        "another writer updated the private review history; retry",
    ))
}

fn append_once(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    sequence: usize,
    event: &crate::task_storage::ReviewEvent,
) -> Result<bool> {
    append_with_limit(repo, old, sequence, event, MAX_HISTORY_BYTES)
}

fn append_with_limit(
    repo: &gix::Repository,
    old: Option<gix::ObjectId>,
    sequence: usize,
    event: &crate::task_storage::ReviewEvent,
    limit: u64,
) -> Result<bool> {
    let task = key(event.task);
    let refname = review_ref(&task);
    if task_tip(repo, &task)? != old {
        return Ok(false);
    }
    if let crate::task_storage::ReviewPayload::Address { state, .. } = &event.payload {
        if old.is_none() {
            return Err(Error::preflight("an address needs an existing finding"));
        }
        if state.is_none() {
            return Err(Error::preflight("an address needs a verified Task state"));
        }
    }
    let data = Entry::ReviewEvent(event.clone()).bytes().map_err(failure)?;
    if data.len() as u64 > MAX_EVENT_BYTES {
        return Err(Error::repository(
            "private review history exceeds its write limit",
        ));
    }
    let tree = match old {
        Some(tip) => repo
            .find_commit(tip)
            .map_err(failure)?
            .tree()
            .map_err(failure)?,
        None => repo.empty_tree(),
    };
    let mut total_bytes = data.len() as u64;
    if total_bytes > limit {
        return Err(Error::repository(
            "private review history exceeds its data-size limit; existing history remains readable",
        ));
    }
    if let Some(directory) = tree.find_entry("events") {
        let directory = directory
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in directory.iter() {
            let entry = entry.map_err(failure)?;
            let header = repo.find_header(entry.oid()).map_err(failure)?;
            total_bytes = total_bytes.checked_add(header.size()).ok_or_else(|| {
                Error::repository("private review history exceeds its data-size limit")
            })?;
            if total_bytes > limit {
                return Err(Error::repository("private review history exceeds its data-size limit; existing history remains readable"));
            }
        }
    }
    let path = format!("events/{sequence:020}.cbor");
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(failure)?
        .is_some()
    {
        return Err(Error::repository("private review sequence already exists"));
    }
    let (name, email) = crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    let signature = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
    let mut time = Default::default();
    let actor = signature.to_ref(&mut time);
    let mut edit = tree.edit().map_err(failure)?;
    edit.upsert(
        path.as_str(),
        EntryKind::Blob,
        repo.write_blob(data).map_err(failure)?,
    )
    .map_err(failure)?;
    let commit = repo
        .new_commit_as(
            actor,
            actor,
            "Record private review event",
            edit.write().map_err(failure)?,
            old,
        )
        .map_err(failure)?;
    let expected = old.map_or(PreviousValue::MustNotExist, |id| {
        PreviousValue::MustExistAndMatch(id.into())
    });
    match publish_event(repo, &refname, commit.id, expected) {
        Ok(()) => Ok(true),
        Err(_) if task_tip(repo, &task)? != old => Ok(false),
        Err(error) => Err(error),
    }
}

/// How long to wait for another writer of the same review history.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Move the history ref, waiting for another writer to release its lock.
fn publish_event(
    repo: &gix::Repository,
    refname: &str,
    new: gix::ObjectId,
    expected: PreviousValue,
) -> Result<()> {
    use gix::refs::transaction::{Change, LogChange, RefEdit, RefLog};
    let edit = RefEdit {
        name: refname.try_into().map_err(failure)?,
        deref: false,
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: false,
                message: "Record private review event".into(),
            },
            expected,
            new: gix::refs::Target::Object(new),
        },
    };
    let lock = gix::lock::acquire::Fail::AfterDurationWithBackoff(LOCK_WAIT);
    let committer = repo.committer().transpose().map_err(failure)?;
    repo.refs
        .transaction()
        .prepare([edit], lock, lock)
        .map_err(|error| {
            let common = repo.common_dir();
            let common = common.canonicalize().unwrap_or_else(|_| common.to_owned());
            let lock = common.join(format!("{refname}.lock"));
            if !lock.exists() {
                return failure(error);
            }
            let task = refname.rsplit('/').next().unwrap_or_default();
            let mark = super::land::lock_mark(task);
            let release = if std::fs::read_to_string(&lock).is_ok_and(|text| text == mark) {
                format!("run stw task land {task}; only if the lock stays and ")
            } else {
                "and if ".into()
            };
            Error::repository(format!(
                "the private review history is locked; retry, {release}no writer is running remove {}",
                lock.display()
            ))
        })?
        .commit(committer)
        .map_err(failure)?;
    Ok(())
}

/// Read the Task's private history only after verifying every referenced saved subject.
pub(crate) fn read_history(repo: &gix::Repository, reference: &str) -> Result<serde_json::Value> {
    use crate::task_storage::ReviewPayload;
    use serde_json::json;
    let state = snapshot(repo)
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let selected = subject_at(repo, reference, Some(state))?;
    let (_, rows) = task_history(repo, &key(selected.task), Some(state))?;
    let findings = open_findings(repo, &rows, &selected, state);
    let withdrawn: BTreeSet<Id> = rows
        .iter()
        .filter_map(|row| match row.payload {
            ReviewPayload::WithdrawVote { vote, .. } => Some(vote),
            _ => None,
        })
        .collect();
    let mut subjects = std::collections::BTreeMap::new();
    let mut author_cache = std::collections::BTreeMap::new();
    let mut events = Vec::new();
    for event in rows
        .iter()
        .filter(|row| row.task == selected.task && row.repository == selected.repository)
    {
        if !subjects.contains_key(&event.number) {
            let reference = format!("{}/{}", selected.task_name, event.number);
            subjects.insert(event.number, subject_at(repo, &reference, Some(state))?);
        }
        let saved = subjects.get(&event.number).expect("subject was inserted");
        if saved.occurrence != event.occurrence || saved.revision != event.revision {
            return Err(Error::repository(
                "review event does not match its saved Revision",
            ));
        }
        let actor = match &event.actor {
            Actor::Declared(actor) => actor,
            Actor::Unknown => return Err(Error::repository("review event has no actor")),
        };
        let payload = match &event.payload {
            ReviewPayload::Start {
                head,
                checkout,
                delta,
            } => {
                if *head != saved.manifest.head {
                    return Err(Error::repository(
                        "review start does not match its saved head",
                    ));
                }
                json!({"kind":"start", "head":head.hex(), "checkout":checkout.map(key), "delta":delta.map(key)})
            }
            ReviewPayload::Finding {
                classification,
                text,
                file,
                line,
            } => {
                let classification = match classification {
                    1 => "info",
                    2 => "nit",
                    3 => "blocking",
                    _ => return Err(Error::repository("invalid finding classification")),
                };
                let open = (event.number <= selected.number)
                    .then(|| findings.iter().any(|(finding, _)| finding.id == event.id));
                let missing_fix = findings
                    .iter()
                    .find(|(finding, _)| finding.id == event.id)
                    .map(|(_, missing)| *missing);
                json!({"kind":"finding", "classification":classification, "text":text, "file":file, "line":line, "open":open, "fix_missing":missing_fix})
            }
            ReviewPayload::Reply { finding, text } => {
                json!({"kind":"reply", "finding":key(*finding), "text":text})
            }
            ReviewPayload::WithdrawFinding { finding, reason } => {
                json!({"kind":"finding-withdrawal", "finding":key(*finding), "reason":reason})
            }
            ReviewPayload::Vote {
                value,
                reason,
                independent: told,
                foreign_origins,
            } => {
                let (authors, independence_reason) = author_cache
                    .entry((event.number, foreign_origins.clone()))
                    .or_insert_with(|| match vote_authors(repo, saved, state, foreign_origins) {
                        Ok(authors) => (Some(authors), None),
                        Err(error) => (None, Some(error.to_string())),
                    });
                // Combine the stored answer with today's evidence; neither alone upgrades an unknown vote.
                let current = authors
                    .as_ref()
                    .map(|authors| !authors.actors.contains(actor));
                let independent = retained_independence(*told, current);
                let independence_reason = if independent.is_none() && told.is_none() {
                    Some(match independence_reason.as_deref() {
                        Some(reason) => format!("independence was not established when this vote was recorded; {reason}"),
                        None => "independence was not established when this vote was recorded".to_owned(),
                    })
                } else {
                    independence_reason.clone()
                };
                let origins: Vec<_> = foreign_origins
                    .iter()
                    .map(|source| json!({"source":source.hex(), "reason":reason}))
                    .collect();
                json!({"kind":"vote", "value":value, "reason":reason, "independent":independent, "independence_reason":independence_reason.as_deref(), "withdrawn":withdrawn.contains(&event.id), "foreign_origins":origins})
            }
            ReviewPayload::WithdrawVote { vote, reason } => {
                json!({"kind":"vote-withdrawal", "vote":key(*vote), "reason":reason})
            }
            ReviewPayload::Address {
                finding,
                fix_task,
                record,
                state,
            } => {
                json!({"kind":"address", "finding":key(*finding), "fix_task":key(*fix_task), "record":record.hex(), "state":state.map(|oid| oid.hex()), "provenance":"unknown"})
            }
            ReviewPayload::Confirmation {
                finding,
                address,
                record,
                foreign_origins,
                reason,
            } => {
                let origins: Vec<_> = foreign_origins
                    .iter()
                    .map(|source| json!({"source":source.hex(), "reason":reason}))
                    .collect();
                let (independent, independence_reason) =
                    confirmation_check(repo, saved, state, event, &rows);
                json!({"kind":"confirmation", "finding":key(*finding), "address":key(*address), "record":record.hex(), "foreign_origins":origins, "independent":independent, "independence_reason":independence_reason})
            }
        };
        let mut row = payload.as_object().expect("payload is an object").clone();
        let manifest: String = event
            .revision
            .digest
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        row.insert("id".into(), json!(key(event.id)));
        row.insert("session".into(), json!(key(event.session)));
        row.insert("repository".into(), json!(key(event.repository)));
        row.insert("task".into(), json!(key(event.task)));
        row.insert("occurrence".into(), json!(key(event.occurrence)));
        row.insert(
            "revision".into(),
            json!(format!("{}/{}", key(event.task), event.number)),
        );
        row.insert("number".into(), json!(event.number));
        row.insert("manifest".into(), json!(manifest));
        row.insert("actor".into(), json!(actor));
        row.insert("time".into(), json!(event.recorded_at));
        events.push(serde_json::Value::Object(row));
    }
    let manifest: String = selected
        .revision
        .digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(
        json!({"revision":format!("{}/{}", selected.task_name, selected.number), "manifest":manifest, "events":events}),
    )
}

pub(crate) struct Started {
    pub(crate) revision: String,
    pub(crate) session: String,
    pub(crate) worktree: Option<String>,
    pub(crate) warnings: Vec<String>,
}

pub(crate) struct Finding {
    pub(crate) id: String,
    pub(crate) revision: String,
    pub(crate) classification: &'static str,
    pub(crate) file: Option<String>,
    pub(crate) line: Option<u64>,
}

pub(crate) struct Reply {
    pub(crate) id: String,
    pub(crate) finding: String,
    pub(crate) revision: String,
}

pub(crate) struct Vote {
    pub(crate) id: String,
    pub(crate) revision: String,
    pub(crate) value: i64,
    pub(crate) independent: Option<bool>,
    pub(crate) warnings: Vec<String>,
}

/// Re-establish the fix Task and reviewer independence from the Address's pinned State.
fn confirmation_proof(
    repo: &gix::Repository,
    selected: &Subject,
    state: gix::ObjectId,
    finding: &crate::task_storage::ReviewEvent,
    address: &crate::task_storage::ReviewEvent,
    actor: &str,
    confirmed: &[Oid],
) -> Result<Option<bool>> {
    use crate::task_storage::ReviewPayload;
    let ReviewPayload::Address {
        finding: linked,
        fix_task,
        record,
        state: Some(pinned),
    } = address.payload
    else {
        return Err(Error::repository("Address has no Task State proof"));
    };
    if linked != finding.id {
        return Err(Error::repository("Address does not match finding"));
    }
    let pinned = gix::ObjectId::from_hex(pinned.hex().as_bytes()).map_err(failure)?;
    // the Address's State must be on the current first-parent State history
    if !index_at(repo, finding.repository, state)?
        .states
        .contains(&pinned)
    {
        return Err(Error::repository(
            "Address State is not in this State history",
        ));
    }
    let tree = repo
        .find_commit(pinned)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let registration = registered(&tree).map_err(failure)?;
    if registration.repository != finding.repository {
        return Err(Error::repository("Address repository changed"));
    }
    let name = key(fix_task);
    let data = blob(&tree, &format!("tasks/{}/{name}.cbor", &name[..2])).map_err(failure)?;
    let doc = Document::read(&data).map_err(failure)?;
    let Entry::Task(task) = doc.entry().map_err(failure)? else {
        return Err(Error::repository("invalid fix Task"));
    };
    if task.id != fix_task
        || !task
            .records
            .as_ref()
            .is_some_and(|records| records.contains(&record))
    {
        return Err(Error::repository("fix Record is not evidenced by Task"));
    }
    if task.id != finding.task
        && !task.predecessor.as_ref().is_some_and(|parent| {
            parent.repository == finding.repository && parent.task == finding.task
        })
    {
        return Err(Error::repository("fix Task is not a recorded successor"));
    }
    let mut authors = recorded_sources(repo, selected, state)?;
    let fix_holders = task_authors_at(
        repo,
        TaskIdentity {
            repository: finding.repository,
            task: task.id,
            target: task.target,
            name: &name,
        },
        pinned,
        state,
    )?;
    let Actor::Declared(ref address_actor) = address.actor else {
        return Err(Error::repository("Address has no declared actor"));
    };
    if !fix_holders.actors.contains(address_actor) {
        return Err(Error::repository(
            "Address actor is not evidenced by the fix Task",
        ));
    }
    authors.actors.extend(fix_holders.actors);
    authors.foreign_origins.extend(fix_holders.foreign_origins);
    let authors = confirmed_sources(authors, confirmed)?;
    Ok(Some(!authors.actors.contains(actor)))
}

/// Re-evaluate one structurally verified stored confirmation without rewriting it.
fn confirmation_check(
    repo: &gix::Repository,
    selected: &Subject,
    state: gix::ObjectId,
    event: &crate::task_storage::ReviewEvent,
    rows: &[crate::task_storage::ReviewEvent],
) -> (Option<bool>, Option<String>) {
    use crate::task_storage::ReviewPayload;
    let checked = (|| -> Result<Option<bool>> {
        let ReviewPayload::Confirmation {
            finding,
            address,
            record,
            foreign_origins,
            ..
        } = &event.payload
        else {
            return Err(Error::repository("not a finding confirmation"));
        };
        let at = rows
            .iter()
            .position(|row| row.id == event.id)
            .ok_or_else(|| Error::repository("confirmation is not in this history"))?;
        let earlier = &rows[..at];
        let original = earlier
            .iter()
            .find(|row| row.id == *finding)
            .ok_or_else(|| Error::repository("confirmation has no finding"))?;
        let fixed = earlier
            .iter()
            .find(|row| row.id == *address)
            .ok_or_else(|| Error::repository("confirmation has no Address"))?;
        let Actor::Declared(actor) = &event.actor else {
            return Err(Error::repository("confirmation has no declared actor"));
        };
        let record = gix::ObjectId::from_hex(record.hex().as_bytes()).map_err(failure)?;
        let head =
            gix::ObjectId::from_hex(selected.manifest.head.hex().as_bytes()).map_err(failure)?;
        if !crate::repo::is_ancestor(repo, record, head).map_err(failure)? {
            return Err(Error::repository(
                "the addressed fix is not in this Revision",
            ));
        }
        confirmation_proof(
            repo,
            selected,
            state,
            original,
            fixed,
            actor,
            foreign_origins,
        )
    })();
    match checked {
        Ok(Some(true)) => (Some(true), None),
        Ok(Some(false)) => (
            Some(false),
            Some("reviewer is not independent of this Task and its addressed fix".into()),
        ),
        Ok(None) => (
            None,
            Some("authorship history is incomplete for this confirmation".into()),
        ),
        Err(error) => (None, Some(error.to_string())),
    }
}

/// Evaluate findings for one immutable occurrence. Only a proven independent confirmation closes one.
fn open_findings<'a>(
    repo: &gix::Repository,
    rows: &'a [crate::task_storage::ReviewEvent],
    selected: &Subject,
    state: gix::ObjectId,
) -> Vec<(&'a crate::task_storage::ReviewEvent, bool)> {
    use crate::task_storage::ReviewPayload;
    let contained = |record: Oid| {
        gix::ObjectId::from_hex(record.hex().as_bytes())
            .ok()
            .zip(gix::ObjectId::from_hex(selected.manifest.head.hex().as_bytes()).ok())
            .and_then(|(record, head)| crate::repo::is_ancestor(repo, record, head).ok())
    };
    let mut open = Vec::new();
    for finding in rows.iter().filter(|row| {
        row.repository == selected.repository
            && row.task == selected.task
            && row.number <= selected.number
            && matches!(row.payload, ReviewPayload::Finding { .. })
    }) {
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawFinding { finding: id, .. } if id == finding.id)) {
            continue;
        }
        let latest = rows.iter().rev().find(|row| matches!(row.payload, ReviewPayload::Address { finding: id, .. } if id == finding.id));
        let missing_fix = latest.is_some_and(|row| match row.payload {
            ReviewPayload::Address { record, .. } => contained(record) == Some(false),
            _ => false,
        });
        let mut closed = false;
        for row in rows {
            if row.occurrence != selected.occurrence {
                continue;
            }
            let ReviewPayload::Confirmation {
                finding: id,
                record,
                ..
            } = row.payload
            else {
                continue;
            };
            if id != finding.id || contained(record) != Some(true) {
                continue;
            }
            if confirmation_check(repo, selected, state, row, rows).0 == Some(true) {
                closed = true;
                break;
            }
        }
        if !closed {
            open.push((finding, missing_fix));
        }
    }
    open
}

fn blocks_clear(classifications: impl IntoIterator<Item = u64>) -> bool {
    classifications
        .into_iter()
        .any(|classification| classification == 3)
}

fn release_review_checkout(
    repo: &gix::Repository,
    start: &crate::task_storage::ReviewEvent,
) -> Option<String> {
    use crate::task_storage::ReviewPayload;
    let ReviewPayload::Start {
        checkout: Some(generation),
        ..
    } = start.payload
    else {
        return None;
    };
    let task = key(start.task);
    let generation = key(generation);
    let location = crate::task::checkout::review_location(repo, &task, &generation);
    match crate::task::checkout::release_review(repo, &task, &generation) {
        Ok(Some(path)) => Some(format!(
            "review worktree remains at {}; inspect and preserve its files, including ignored files, before running git worktree remove -- {}",
            path.display(), crate::oplog::undo_plan::shell_word(&path.to_string_lossy())
        )),
        Ok(None) => Some("review worktree registration was not found; inspect git worktree list".into()),
        Err(error) => {
            let location = location.map(|path| path.display().to_string()).unwrap_or_else(|| "unknown location".into());
            Some(format!("could not release review binding at {location}: {error}; inspect git worktree list and retry finish"))
        },
    }
}

/// Read one Task and its declared claim from a particular State tree.
fn authored_task_at(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    repository: Id,
    task_id: Id,
    target: Id,
    id: &str,
) -> Result<Option<(Task, Option<super::start::Claim>)>> {
    if registered(tree).map_err(failure)?.repository != repository {
        return Err(Error::repository("repository identity changed"));
    }
    let path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let claim_path = format!("claims/{id}.json");
    let Some(entry) = tree.lookup_entry_by_path(path.as_str()).map_err(failure)? else {
        if tree
            .lookup_entry_by_path(claim_path.as_str())
            .map_err(failure)?
            .is_some()
        {
            return Err(Error::repository("claim has no Task"));
        }
        return Ok(None);
    };
    if entry.mode().kind() != EntryKind::Blob {
        return Err(Error::repository("invalid Task record"));
    }
    let raw = blob(tree, &path).map_err(failure)?;
    let document = Document::read(&raw).map_err(failure)?;
    let Entry::Task(task) = document.entry().map_err(failure)? else {
        return Err(Error::repository("invalid Task record"));
    };
    if task.id != task_id || task.target != target {
        return Err(Error::repository("Task identity changed"));
    }
    let entry = tree
        .lookup_entry_by_path(claim_path.as_str())
        .map_err(failure)?;
    let claim = read::claim_of(
        repo,
        id,
        entry.map(|entry| (entry.mode().kind() == EntryKind::Blob).then(|| entry.object_id())),
    )
    .map_err(failure)?;
    if let Some(claim) = &claim {
        if claim.actor == "unknown"
            || !crate::change::claim::valid_agent(&claim.actor)
            || claim.generation.len() != 21
        {
            return Err(Error::repository("incomplete Task claim"));
        }
        let data: serde_json::Value =
            serde_json::from_slice(&blob(tree, &claim_path).map_err(failure)?).map_err(failure)?;
        if task.base.is_none_or(|base| data["base"] != base.hex()) {
            return Err(Error::repository("Task claim does not match its base"));
        }
    }
    Ok(Some((task.clone(), claim)))
}

/// All native copy edges for a Task in this State tree, keyed by result OID.
fn task_origins(
    tree: &gix::Tree<'_>,
    name: &str,
) -> Result<std::collections::BTreeMap<Oid, gix::ObjectId>> {
    let mut origins = std::collections::BTreeMap::new();
    let path = format!("origins/{name}");
    let Some(directory) = tree.lookup_entry_by_path(path.as_str()).map_err(failure)? else {
        return Ok(origins);
    };
    if directory.mode().kind() != EntryKind::Tree {
        return Err(Error::repository("invalid Task origins"));
    }
    let directory = directory
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    for entry in directory.iter() {
        let entry = entry.map_err(failure)?;
        let filename = entry.filename().to_string();
        let hex = filename
            .strip_suffix(".json")
            .ok_or_else(|| Error::repository("invalid copy origin name"))?;
        let object = gix::ObjectId::from_hex(hex.as_bytes()).map_err(failure)?;
        if object.to_string() != hex || entry.mode().kind() != EntryKind::Blob {
            return Err(Error::repository("invalid copy origin name"));
        }
        let id = match object.as_slice().len() {
            20 => Oid::Sha1(object.as_slice().try_into().map_err(failure)?),
            32 => Oid::Sha256(object.as_slice().try_into().map_err(failure)?),
            _ => return Err(Error::repository("invalid copy origin OID")),
        };
        origins.insert(id, entry.object_id());
    }
    Ok(origins)
}

#[derive(Clone, Default)]
struct Authorship {
    actors: BTreeSet<String>,
    git_reconciled: bool,
    matched: Vec<Match>,
    foreign_origins: BTreeSet<Oid>,
}

/// A Record that repeats one of another Task, and who counts because of it.
#[derive(Clone)]
struct Match {
    record: String,
    other: String,
    task: String,
    actors: BTreeSet<String>,
}

/// What has already been read of State histories. Everything here follows from
/// the object IDs in its key, so it stays valid; it is dropped for another
/// repository, and when it has grown over several State tips.
#[derive(Default)]
struct Memo {
    repository: std::path::PathBuf,
    indexes: BTreeMap<gix::ObjectId, Rc<Index>>,
    holders: BTreeMap<(String, gix::ObjectId), Authorship>,
    authors: BTreeMap<(String, gix::ObjectId, gix::ObjectId), Kept>,
    recorded: BTreeMap<(Id, gix::ObjectId), Kept>,
}

type Kept = std::result::Result<Authorship, String>;

thread_local! {
    static MEMO: RefCell<Memo> = RefCell::default();
}

fn memo<T>(repo: &gix::Repository, read: impl FnOnce(&mut Memo) -> T) -> T {
    MEMO.with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.repository != repo.git_dir() || memo.indexes.len() > 4 {
            *memo = Memo {
                repository: repo.git_dir().to_owned(),
                ..Memo::default()
            };
        }
        read(&mut memo)
    })
}

fn index_at(repo: &gix::Repository, repository: Id, tip: gix::ObjectId) -> Result<Rc<Index>> {
    if let Some(index) = memo(repo, |memo| memo.indexes.get(&tip).cloned()) {
        if index.repository != repository {
            return Err(Error::repository("repository identity changed"));
        }
        return Ok(index);
    }
    let index = Rc::new(Index::read(repo, repository, tip)?);
    memo(repo, |memo| memo.indexes.insert(tip, index.clone()));
    Ok(index)
}

/// The entries of a State tree that say anything about the Task `name`.
fn task_entries(tree: &gix::Tree<'_>, name: &str) -> Result<[Option<gix::ObjectId>; 5]> {
    let mut entries = [None; 5];
    for (entry, path) in entries.iter_mut().zip([
        format!("tasks/{}/{name}.cbor", &name[..2]),
        format!("claims/{name}.json"),
        format!("finished/{name}"),
        format!("revisions/{name}"),
        format!("origins/{name}"),
    ]) {
        *entry = tree
            .lookup_entry_by_path(path.as_str())
            .map_err(failure)?
            .map(|found| found.object_id());
    }
    Ok(entries)
}

/// Read all holders and Finish actors from the first-parent State history.

fn task_holders(
    repo: &gix::Repository,
    repository: Id,
    task_id: Id,
    target: Id,
    name: &str,
    tip: gix::ObjectId,
) -> Result<Authorship> {
    use super::events::Action;
    let known = (name.to_owned(), tip);
    if let Some(found) = memo(repo, |memo| memo.holders.get(&known).cloned()) {
        return Ok(found);
    }
    let boundary = crate::repo::shallow_boundary(repo).map_err(failure)?;
    let mut authors = Authorship::default();
    // a Task that was taken over lists everyone who has held it
    authors.actors.extend(taken_over_by(repo, name, tip)?);
    let mut current = tip;
    let mut created = false;
    loop {
        if boundary.contains(&current) {
            return Err(Error::repository("incomplete Task history"));
        }
        let commit = repo.find_commit(current).map_err(failure)?;
        let newer = commit.tree().map_err(failure)?;
        let Some(previous) = commit.parent_ids().next().map(|id| id.detach()) else {
            if !created
                || authored_task_at(repo, &newer, repository, task_id, target, name)?.is_some()
            {
                return Err(Error::repository("incomplete Task history"));
            }
            memo(repo, |memo| memo.holders.insert(known, authors.clone()));
            return Ok(authors);
        };
        let older = repo
            .find_commit(previous)
            .map_err(failure)?
            .tree()
            .map_err(failure)?;
        if task_entries(&older, name)? == task_entries(&newer, name)? {
            current = previous;
            continue;
        }
        let old_origins = task_origins(&older, name)?;
        let new_origins = task_origins(&newer, name)?;
        if old_origins
            .iter()
            .any(|(record, oid)| new_origins.get(record) != Some(oid))
        {
            return Err(Error::repository(
                "Task copy origin changed in State history",
            ));
        }
        let transitions = super::events::compare(
            repo,
            previous,
            current,
            &older,
            &newer,
            &[name.to_owned()],
            None,
        )
        .map_err(failure)?;
        let before = authored_task_at(repo, &older, repository, task_id, target, name)?;
        let after = authored_task_at(repo, &newer, repository, task_id, target, name)?;
        if created {
            if before.is_some() || after.is_some() {
                return Err(Error::repository("Task history is discontinuous"));
            }
        } else {
            let Some((after_task, after_claim)) = after else {
                return Err(Error::repository("Task history is incomplete"));
            };
            if let Some(claim) = &after_claim {
                authors.actors.insert(claim.actor.clone());
            }
            if let Some((before_task, before_claim)) = &before {
                if let Some(claim) = before_claim {
                    authors.actors.insert(claim.actor.clone());
                }
                if before_task.records != after_task.records
                    && before_claim.is_none()
                    && after_claim.is_none()
                {
                    return Err(Error::repository(
                        "Task Record update has no claim evidence",
                    ));
                }
            } else if transitions
                .iter()
                .any(|entry| matches!(&entry.action, Action::Created))
            {
                created = true;
            } else {
                return Err(Error::repository("Task creation is not recorded"));
            }
            if transitions
                .iter()
                .any(|entry| matches!(&entry.action, Action::Finished))
            {
                if let Some((before_task, _)) = &before {
                    let old = before_task.records.as_deref().unwrap_or_default();
                    let new = after_task.records.as_deref().unwrap_or_default();
                    if new.len() > old.len() && new.starts_with(old) {
                        authors.git_reconciled = true;
                    }
                }
                let protected =
                    |head| crate::repo::is_ancestor(repo, head, current).map_err(failure);
                let finish = save::verified_finished(repo, &newer, &protected, name)
                    .ok_or_else(|| Error::repository("incomplete Finish evidence"))?;
                let claim = before
                    .as_ref()
                    .and_then(|(_, claim)| claim.as_ref())
                    .ok_or_else(|| Error::repository("Finish has no prior claim"))?;
                if finish.actor != claim.actor || finish.generation != claim.generation {
                    return Err(Error::repository("Finish does not match its claim"));
                }
                authors.actors.insert(finish.actor);
            }
        }
        current = previous;
    }
}

#[derive(Clone, Copy)]
struct TaskIdentity<'a> {
    repository: Id,
    task: Id,
    target: Id,
    name: &'a str,
}

/// One pass over the State history up to one tip: where each Record, copy origin and
/// applied source first appears.
struct Index {
    repository: Id,
    /// Patch ID to the Records that have it; read on the first comparison.
    patches: OnceCell<BTreeMap<gix::ObjectId, Vec<Oid>>>,
    /// Oldest first.
    states: Vec<gix::ObjectId>,
    tasks: BTreeMap<String, (Id, Id)>,
    /// Record to the Tasks that held it, with the first State that did.
    records: BTreeMap<Oid, BTreeMap<String, usize>>,
    origins: BTreeMap<(String, Oid), usize>,
    applied: BTreeMap<(String, gix::ObjectId), usize>,
}

impl Index {
    fn read(repo: &gix::Repository, repository: Id, tip: gix::ObjectId) -> Result<Self> {
        let boundary = crate::repo::shallow_boundary(repo).map_err(failure)?;
        let mut states = vec![tip];
        let mut current = tip;
        loop {
            if boundary.contains(&current) {
                return Err(Error::repository("incomplete State history for source"));
            }
            let commit = repo.find_commit(current).map_err(failure)?;
            let Some(parent) = commit.parent_ids().next() else {
                break;
            };
            current = parent.detach();
            states.push(current);
        }
        states.reverse();
        let mut index = Self {
            repository,
            patches: OnceCell::new(),
            states,
            tasks: BTreeMap::new(),
            records: BTreeMap::new(),
            origins: BTreeMap::new(),
            applied: BTreeMap::new(),
        };
        // an entry that an older State had is not read again
        let mut seen = BTreeSet::new();
        for position in 0..index.states.len() {
            let commit = repo.find_commit(index.states[position]).map_err(failure)?;
            let tree = commit.tree().map_err(failure)?;
            // the first State of a repository is not registered yet
            if position > 0 && registered(&tree).map_err(failure)?.repository != repository {
                return Err(Error::repository("repository identity changed"));
            }
            for (folder, path, id) in changed_files(repo, &tree, &mut seen)? {
                let (name, file) = path.split_once('/').unwrap_or(("", &path));
                if folder == "tasks" {
                    let data = repo.find_blob(id).map_err(failure)?;
                    let document = Document::read(&data.data).map_err(failure)?;
                    let Entry::Task(task) = document.entry().map_err(failure)? else {
                        return Err(Error::repository("invalid source Task"));
                    };
                    let own = key(task.id);
                    if path != format!("{}/{own}.cbor", &own[..2]) {
                        return Err(Error::repository("invalid source Task identity"));
                    }
                    let identity = (task.id, task.target);
                    if index
                        .tasks
                        .insert(own.clone(), identity)
                        .is_some_and(|old| old != identity)
                    {
                        return Err(Error::repository("source Task identity changed"));
                    }
                    for record in task.records.iter().flatten() {
                        index
                            .records
                            .entry(*record)
                            .or_default()
                            .entry(own.clone())
                            .or_insert(position);
                    }
                    continue;
                }
                let object = file
                    .strip_suffix(".json")
                    .and_then(|hex| gix::ObjectId::from_hex(hex.as_bytes()).ok())
                    .ok_or_else(|| Error::repository("invalid copy origin name"))?;
                if folder == "origins" {
                    index
                        .origins
                        .entry((name.to_owned(), record_id(object)?))
                        .or_insert(position);
                } else {
                    index
                        .applied
                        .entry((name.to_owned(), object))
                        .or_insert(position);
                }
            }
        }
        Ok(index)
    }

    fn position(&self, state: gix::ObjectId) -> Result<usize> {
        self.states
            .iter()
            .position(|id| *id == state)
            .ok_or_else(|| Error::repository("copy State is not in current history"))
    }
}

fn record_id(object: gix::ObjectId) -> Result<Oid> {
    Ok(match object.as_slice().len() {
        20 => Oid::Sha1(object.as_slice().try_into().map_err(failure)?),
        _ => Oid::Sha256(object.as_slice().try_into().map_err(failure)?),
    })
}

fn object_id(record: Oid) -> Result<gix::ObjectId> {
    gix::ObjectId::from_hex(record.hex().as_bytes()).map_err(failure)
}

/// The files of `tasks`, `origins` and `applied` that no older State had, as
/// (folder, path below it, blob).
fn changed_files(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    seen: &mut BTreeSet<(String, gix::ObjectId)>,
) -> Result<Vec<(&'static str, String, gix::ObjectId)>> {
    let mut files = Vec::new();
    for folder in ["tasks", "origins", "applied"] {
        let Some(root) = tree.lookup_entry_by_path(folder).map_err(failure)? else {
            continue;
        };
        let mut open = vec![(String::new(), root.object_id())];
        while let Some((prefix, id)) = open.pop() {
            if !seen.insert((format!("{folder}/{prefix}"), id)) {
                continue;
            }
            let tree = repo.find_tree(id).map_err(failure)?;
            for entry in tree.iter() {
                let entry = entry.map_err(failure)?;
                let path = format!("{prefix}{}", entry.filename());
                let id = entry.oid().to_owned();
                if entry.mode().kind() == EntryKind::Tree {
                    open.push((format!("{path}/"), id));
                } else if entry.mode().kind() != EntryKind::Blob {
                    return Err(Error::repository("invalid Task State entry"));
                } else if seen.insert((format!("{folder}/{path}"), id)) {
                    files.push((folder, path, id));
                }
            }
        }
    }
    Ok(files)
}

/// Who contributed to the Records of Tasks, read from one pinned State history.
struct Sources<'a> {
    repo: &'a gix::Repository,
    repository: Id,
    index: Rc<Index>,
    observed: gix::ObjectId,
    seen: BTreeSet<(String, Oid)>,
    found: Authorship,
}

impl Sources<'_> {
    fn identity<'n>(&self, name: &'n str) -> Result<TaskIdentity<'n>> {
        let (task, target) = *self
            .index
            .tasks
            .get(name)
            .ok_or_else(|| Error::repository("source Task is not evidenced"))?;
        Ok(TaskIdentity {
            repository: self.repository,
            task,
            target,
            name,
        })
    }

    fn task_at(
        &self,
        name: &str,
        at: usize,
    ) -> Result<Option<(Task, Option<super::start::Claim>)>> {
        let owner = self.identity(name)?;
        let commit = self
            .repo
            .find_commit(self.index.states[at])
            .map_err(failure)?;
        let tree = commit.tree().map_err(failure)?;
        authored_task_at(
            self.repo,
            &tree,
            owner.repository,
            owner.task,
            owner.target,
            name,
        )
    }

    fn task_holders_at(&self, name: &str, at: usize) -> Result<Authorship> {
        let owner = self.identity(name)?;
        task_holders(
            self.repo,
            owner.repository,
            owner.task,
            owner.target,
            name,
            self.index.states[at],
        )
    }

    fn holders(&mut self, name: &str, at: usize) -> Result<()> {
        let holders = self.task_holders_at(name, at)?;
        self.found.actors.extend(holders.actors);
        self.found.git_reconciled |= holders.git_reconciled;
        Ok(())
    }

    /// Everything that went into the Task `name` up to State `at`: its holders
    /// and the contributors of each of its Records.
    fn task(&mut self, name: &str, at: usize) -> Result<()> {
        self.holders(name, at)?;
        let records: Vec<Oid> = self
            .index
            .records
            .iter()
            .filter(|(_, tasks)| tasks.get(name).is_some_and(|first| *first <= at))
            .map(|(record, _)| *record)
            .collect();
        for record in records {
            self.taken_from(name, record, at)?;
        }
        Ok(())
    }

    /// The State in which the Task `name` first held `record`.
    fn first_held(&self, name: &str, record: Oid) -> Option<usize> {
        self.index.records.get(&record)?.get(name).copied()
    }

    /// What was applied in the Task `name` up to State `position`. What was
    /// applied later cannot be part of a Record that existed then.
    fn applied_before(&self, name: &str, position: usize) -> Vec<(gix::ObjectId, usize)> {
        self.index
            .applied
            .iter()
            .filter(|((task, _), at)| task == name && **at <= position)
            .map(|((_, source), at)| (*source, *at))
            .collect()
    }

    /// The one rule for who contributed to `record` of the Task `name`, besides
    /// its holders: the contributors of everything applied in that Task before
    /// the Record first appears, and of what the Record was taken from, followed
    /// through every Task behind those.
    fn taken_from(&mut self, name: &str, record: Oid, at: usize) -> Result<()> {
        if !self.seen.insert((name.to_owned(), record)) {
            return Ok(());
        }
        let first = self
            .first_held(name, record)
            .ok_or_else(|| Error::repository("source Task did not hold the Record"))?;
        for (source, position) in self.applied_before(name, first) {
            self.source(name, record_id(source)?, position, at)
                .map_err(|error| Error::repository(format!("applied {source}: {error}")))?;
        }
        if let Some(&position) = self.index.origins.get(&(name.to_owned(), record)) {
            let source = self
                .origin(name, record, position)
                .map_err(|error| Error::repository(format!("copy {}: {error}", record.hex())))?;
            return self
                .source(name, record_id(source)?, position, at)
                .map_err(|error| Error::repository(format!("copy from {source}: {error}")));
        }
        // a Record that replaced others holds what they held
        for replaced in self.replaced_by(name, record)? {
            self.taken_from(name, replaced, at)?;
        }
        self.matching(name, record)
    }

    /// The Records that left the Task `name` with the write that brought `record`
    /// in: an amendment, a new message, a rebase or a squash. One with the same
    /// change stands for it alone. Otherwise each may be part of it that no other
    /// Record of that write repeats.
    fn replaced_by(&self, name: &str, record: Oid) -> Result<Vec<Oid>> {
        let Some(first) = self.first_held(name, record) else {
            return Ok(Vec::new());
        };
        let records = |at: usize| -> Result<Vec<Oid>> {
            Ok(self
                .task_at(name, at)?
                .and_then(|(task, _)| task.records)
                .unwrap_or_default())
        };
        let Some(before) = first.checked_sub(1) else {
            return Ok(Vec::new());
        };
        let (before, after) = (records(before)?, records(first)?);
        let gone: Vec<Oid> = before
            .iter()
            .copied()
            .filter(|old| !after.contains(old))
            .collect();
        if gone.is_empty() {
            return Ok(gone);
        }
        let patch = patch_of(self.repo, record)?;
        // how many of the gone Records with each change no other new Record stands for
        let mut left = BTreeMap::<_, usize>::new();
        let mut held = Vec::new();
        for old in gone {
            let change = patch_of(self.repo, old)?;
            *left.entry(change).or_default() += 1;
            held.push((old, change));
        }
        // several with the same change cannot be told apart
        let same: Vec<Oid> = held
            .iter()
            .filter(|(_, change)| *change == patch)
            .map(|(old, _)| *old)
            .collect();
        if !same.is_empty() {
            return Ok(same);
        }
        for new in after.iter().filter(|new| !before.contains(new)) {
            if *new != record {
                if let Some(left) = left.get_mut(&patch_of(self.repo, *new)?) {
                    *left = left.saturating_sub(1);
                }
            }
        }
        let parts: Vec<Oid> = held
            .into_iter()
            .filter(|(_, change)| left[change] > 0)
            .map(|(old, _)| old)
            .collect();
        // with several changed at once, one that shares no file with the Record is not part of it
        let files = self.files_of(record)?;
        let mut near = Vec::new();
        for old in &parts {
            if !self.files_of(*old)?.is_disjoint(&files) {
                near.push(*old);
            }
        }
        Ok(if near.is_empty() { parts } else { near })
    }

    fn files_of(&self, record: Oid) -> Result<BTreeSet<Vec<u8>>> {
        let commit = self.repo.find_commit(object_id(record)?).map_err(failure)?;
        let new = commit.tree().map_err(failure)?;
        let old = match commit.parent_ids().next() {
            Some(parent) => self
                .repo
                .find_commit(parent.detach())
                .map_err(failure)?
                .tree()
                .map_err(failure)?,
            None => self.repo.empty_tree(),
        };
        Ok(crate::patch_id::changed_files(self.repo, &old, &new)?
            .into_iter()
            .map(|file| file.path.to_vec())
            .collect())
    }

    /// The source of a recorded copy, with the proof that the Claim of its Task
    /// made the copy.
    fn origin(&self, name: &str, record: Oid, position: usize) -> Result<gix::ObjectId> {
        let path = format!("origins/{name}/{}.json", record.hex());
        let read = |state: gix::ObjectId| -> Result<Vec<u8>> {
            let commit = self.repo.find_commit(state).map_err(failure)?;
            let tree = commit.tree().map_err(failure)?;
            blob(&tree, &path).map_err(failure)
        };
        let bytes = read(self.index.states[position])?;
        if read(self.observed).ok().as_ref() != Some(&bytes) {
            return Err(Error::repository("copy origin changed in State"));
        }
        let edge: serde_json::Value = serde_json::from_slice(&bytes).map_err(failure)?;
        if edge["kind"] != "copied from" {
            return Err(Error::repository("invalid copy origin"));
        }
        let source = edge["source"]
            .as_str()
            .ok_or_else(|| Error::repository("invalid copy source"))?;
        let parsed = gix::ObjectId::from_hex(source.as_bytes()).map_err(failure)?;
        self.repo.find_commit(parsed).map_err(failure)?;
        if parsed.to_string() != source {
            return Err(Error::repository("invalid copy source"));
        }
        let before = match position.checked_sub(1) {
            Some(older) => self.task_at(name, older)?,
            None => None,
        }
        .ok_or_else(|| Error::repository("copy has no prior Task"))?;
        let after = self
            .task_at(name, position)?
            .ok_or_else(|| Error::repository("copy has no Task"))?;
        let has = |task: &Task| {
            task.records
                .as_ref()
                .is_some_and(|records| records.contains(&record))
        };
        if before
            .1
            .as_ref()
            .zip(after.1.as_ref())
            .is_none_or(|(a, b)| a.actor != b.actor || a.generation != b.generation)
            || has(&before.0)
            || !has(&after.0)
        {
            return Err(Error::repository("copy is not bound to a claimed Task"));
        }
        Ok(parsed)
    }

    /// The contributors of `source`, which Task `into` took over in State `position`.
    fn source(&mut self, into: &str, source: Oid, position: usize, at: usize) -> Result<()> {
        let held: Vec<(String, usize)> = self
            .index
            .records
            .get(&source)
            .into_iter()
            .flatten()
            .filter(|(name, _)| *name != into)
            .map(|(name, first)| (name.clone(), *first))
            .collect();
        // an own earlier Record put back: its contributors are already those of this Task
        let own = self
            .first_held(into, source)
            .is_some_and(|first| first <= position);
        if own {
            self.holders(into, position)?;
            self.taken_from(into, source, at)?;
            if held.is_empty() {
                return Ok(());
            }
        }
        if held.is_empty() {
            // This is a separate, explicitly confirmable cause. Every other
            // missing piece of evidence still makes the traversal fail.
            self.repo.find_commit(object_id(source)?).map_err(failure)?;
            if !self.found.foreign_origins.insert(source) {
                return Ok(());
            }
            return self.matching(into, source);
        }
        let mut originals = Vec::new();
        let mut copies = Vec::new();
        for (name, first) in held {
            // a Task that registered it later counts only if it was claimed then
            if first > position
                && self
                    .task_at(&name, position)?
                    .is_none_or(|(_, claim)| claim.is_none())
            {
                continue;
            }
            if self.index.origins.contains_key(&(name.clone(), source)) {
                copies.push(name);
            } else {
                originals.push(name);
            }
        }
        // a copy of a copy is followed along its recorded origins
        let found = if originals.is_empty() {
            copies
        } else {
            originals
        };
        let [name] = found.as_slice() else {
            return Err(Error::repository(if found.is_empty() {
                "source Task had no Claim at copy time"
            } else {
                "copy source belongs to multiple Tasks"
            }));
        };
        self.holders(name, position)?;
        self.taken_from(name, source, at)
    }

    /// A Record without a recorded origin that repeats a Record of another Task
    /// counts that Task's holders as contributors, whichever Task had it first.
    /// A `cherry picked from` line counts the holders of the named commit.
    fn matching(&mut self, name: &str, record: Oid) -> Result<()> {
        let index = self.index.clone();
        if index.patches.get().is_none() {
            let mut patches: BTreeMap<gix::ObjectId, Vec<Oid>> = BTreeMap::new();
            for known in index.records.keys() {
                if let Some(patch) = patch_of(self.repo, *known)? {
                    patches.entry(patch).or_default().push(*known);
                }
            }
            let _ = index.patches.set(patches);
        }
        let patch = patch_of(self.repo, record)?;
        let mut same: Vec<(Oid, bool)> = patch
            .and_then(|patch| index.patches.get()?.get(&patch))
            .into_iter()
            .flatten()
            .map(|other| (*other, false))
            .collect();
        let commit = self.repo.find_commit(object_id(record)?).map_err(failure)?;
        let message = commit.message_raw().map_err(failure)?.to_string();
        for line in message.lines() {
            let named = line
                .trim()
                .strip_prefix("(cherry picked from commit ")
                .and_then(|rest| rest.strip_suffix(')'))
                .and_then(|hex| gix::ObjectId::from_hex(hex.as_bytes()).ok());
            if let Some(named) = named {
                same.push((record_id(named)?, true));
            }
        }
        for (other, named) in same {
            let holding: Vec<String> = index
                .records
                .get(&other)
                .into_iter()
                .flatten()
                .map(|(task, _)| task.clone())
                .filter(|task| task != name)
                .collect();
            for task in holding {
                let now = index.states.len() - 1;
                // a Task that provably took the change over did not write it, but what
                // it took the change from still counts. Only that: what else it applied
                // is no part of a change that it repeats.
                let links = if named {
                    Vec::new()
                } else {
                    self.took_from(&task, other, patch)?
                };
                if !links.is_empty() {
                    // one that took it from this very Record only passed it on
                    if self.derives_from(&task, other, record, &mut BTreeSet::new())? {
                        continue;
                    }
                    for (source, position) in links {
                        self.source(&task, record_id(source)?, position, now)
                            .map_err(|error| {
                                Error::repository(format!("taken from {source}: {error}"))
                            })?;
                    }
                    continue;
                }
                let holders = self.task_holders_at(&task, now)?;
                self.found.matched.push(Match {
                    record: record.hex(),
                    other: other.hex(),
                    task: task.clone(),
                    actors: holders.actors.clone(),
                });
                self.found.actors.extend(holders.actors);
                self.found.git_reconciled |= holders.git_reconciled;
                self.taken_from(&task, other, now)?;
            }
        }
        Ok(())
    }

    /// What the Task `task` provably took `record` from: the recorded origin of the
    /// copy, or what it applied with the same change. Empty when the Task wrote it.
    fn took_from(
        &self,
        task: &str,
        record: Oid,
        patch: Option<gix::ObjectId>,
    ) -> Result<Vec<(gix::ObjectId, usize)>> {
        let Some(first) = self.first_held(task, record) else {
            return Ok(Vec::new());
        };
        if let Some(&position) = self.index.origins.get(&(task.to_owned(), record)) {
            if position <= first {
                return Ok(vec![(self.origin(task, record, position)?, position)]);
            }
        }
        let mut links = Vec::new();
        for (source, position) in self.applied_before(task, first) {
            if patch_of(self.repo, record_id(source)?)? == patch {
                links.push((source, position));
            }
        }
        // a new message or base leaves the change, and with it where it came from
        if links.is_empty() {
            for replaced in self.replaced_by(task, record)? {
                if patch_of(self.repo, replaced)? == patch {
                    return self.took_from(task, replaced, patch);
                }
            }
        }
        Ok(links)
    }

    /// Whether what `task` holds as `held` was taken from `record`, directly or
    /// through the Tasks in between.
    fn derives_from(
        &self,
        task: &str,
        held: Oid,
        record: Oid,
        seen: &mut BTreeSet<(String, Oid)>,
    ) -> Result<bool> {
        if !seen.insert((task.to_owned(), held)) {
            return Ok(false);
        }
        let patch = patch_of(self.repo, held)?;
        for (source, _) in self.took_from(task, held, patch)? {
            let source = record_id(source)?;
            if source == record {
                return Ok(true);
            }
            let holding = self.index.records.get(&source);
            for other in holding.into_iter().flat_map(BTreeMap::keys) {
                if other != task && self.derives_from(other, source, record, seen)? {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }
}

fn patch_of(repo: &gix::Repository, record: Oid) -> Result<Option<gix::ObjectId>> {
    crate::patch_id::commit_patch_id(repo, object_id(record)?).map_err(|error| {
        Error::repository(format!("cannot compare Record {}: {error}", record.hex()))
    })
}

/// Everyone a take of the Task `name` has recorded up to the State `tip`.
fn taken_over_by(repo: &gix::Repository, name: &str, tip: gix::ObjectId) -> Result<Vec<String>> {
    let tree = repo
        .find_commit(tip)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    super::take::contributors(&tree, name, None)
}

/// Derive Task holders and the contributors of what it took over from one pinned State.
fn task_authors_at(
    repo: &gix::Repository,
    owner: TaskIdentity<'_>,
    cutoff: gix::ObjectId,
    observed: gix::ObjectId,
) -> Result<Authorship> {
    let known = (owner.name.to_owned(), cutoff, observed);
    if let Some(found) = memo(repo, |memo| memo.authors.get(&known).cloned()) {
        return found.map_err(Error::repository);
    }
    let found = read_authors(repo, owner, cutoff, observed);
    let kept = match &found {
        Ok(authors) => Ok(authors.clone()),
        Err(error) => Err(error.to_string()),
    };
    memo(repo, |memo| memo.authors.insert(known, kept));
    found
}

fn read_authors(
    repo: &gix::Repository,
    owner: TaskIdentity<'_>,
    cutoff: gix::ObjectId,
    observed: gix::ObjectId,
) -> Result<Authorship> {
    let index = index_at(repo, owner.repository, observed)?;
    let at = index.position(cutoff)?;
    let mut sources = Sources {
        repo,
        repository: owner.repository,
        index,
        observed,
        seen: BTreeSet::new(),
        found: Authorship::default(),
    };
    let identity = sources.identity(owner.name)?;
    if identity.task != owner.task || identity.target != owner.target {
        return Err(Error::repository("Task identity changed"));
    }
    sources.task(owner.name, at)?;
    Ok(sources.found)
}

/// Determine Task holders and copied-Record sources at the exact saved occurrence.
fn recorded_authors(
    repo: &gix::Repository,
    saved: &Subject,
    tip: gix::ObjectId,
) -> Result<Authorship> {
    vote_authors(repo, saved, tip, &[])
}

/// A declaration belongs to one vote, never to the Task or another reviewer.
fn vote_authors(
    repo: &gix::Repository,
    saved: &Subject,
    tip: gix::ObjectId,
    confirmed: &[Oid],
) -> Result<Authorship> {
    let authors = recorded_sources(repo, saved, tip)?;
    confirmed_sources(authors, confirmed)
}

fn confirmed_sources(authors: Authorship, confirmed: &[Oid]) -> Result<Authorship> {
    if confirmed.iter().collect::<BTreeSet<_>>().len() != confirmed.len() {
        return Err(Error::preflight("confirm each foreign origin only once"));
    }
    let confirmed: BTreeSet<_> = confirmed.iter().copied().collect();
    if !confirmed.is_subset(&authors.foreign_origins) {
        return Err(Error::preflight(
            "a confirmed commit is not a foreign origin of this saved Revision",
        ));
    }
    if confirmed != authors.foreign_origins {
        let missing: Vec<_> = authors
            .foreign_origins
            .difference(&confirmed)
            .map(|id| id.hex())
            .collect();
        return Err(Error::repository(format!(
            "the copied commit was never a Record of another Task, so who wrote it cannot be checked; explicitly confirm each foreign origin with --confirm-foreign-origin COMMIT: {}", missing.join(", ")
        )));
    }
    Ok(authors)
}

fn recorded_sources(
    repo: &gix::Repository,
    saved: &Subject,
    tip: gix::ObjectId,
) -> Result<Authorship> {
    let known = (saved.occurrence, tip);
    if let Some(found) = memo(repo, |memo| memo.recorded.get(&known).cloned()) {
        return found.map_err(Error::repository);
    }
    let found = authors_at_save(repo, saved, tip);
    let kept = match &found {
        Ok(authors) => Ok(authors.clone()),
        Err(error) => Err(error.to_string()),
    };
    memo(repo, |memo| memo.recorded.insert(known, kept));
    found
}

fn authors_at_save(
    repo: &gix::Repository,
    saved: &Subject,
    tip: gix::ObjectId,
) -> Result<Authorship> {
    use super::events::Action;
    let index = index_at(repo, saved.repository, tip)?;
    let path = format!("revisions/{}", saved.task_name);
    let tree_of = |state: gix::ObjectId| -> Result<gix::Tree<'_>> {
        repo.find_commit(state)
            .map_err(failure)?
            .tree()
            .map_err(failure)
    };
    let revisions = |tree: &gix::Tree<'_>| -> Result<Option<gix::ObjectId>> {
        Ok(tree
            .lookup_entry_by_path(path.as_str())
            .map_err(failure)?
            .map(|entry| entry.object_id()))
    };
    for position in (1..index.states.len()).rev() {
        let (previous, current) = (index.states[position - 1], index.states[position]);
        let (older, newer) = (tree_of(previous)?, tree_of(current)?);
        if revisions(&older)? == revisions(&newer)? {
            continue;
        }
        let changes = super::events::compare(
            repo,
            previous,
            current,
            &older,
            &newer,
            &[saved.task_name.clone()],
            None,
        )
        .map_err(failure)?;
        if changes
            .iter()
            .any(|entry| matches!(&entry.action, Action::Saved(number) if *number == saved.number))
        {
            let reference = format!("{}/{}", saved.task_name, saved.number);
            let original = subject_at(repo, &reference, Some(current))?;
            if original.revision != saved.revision || original.occurrence != saved.occurrence {
                return Err(Error::repository("saved Revision changed in State history"));
            }
            let owner = TaskIdentity {
                repository: saved.repository,
                task: saved.task,
                target: saved.manifest.target,
                name: &saved.task_name,
            };
            return task_authors_at(repo, owner, current, tip);
        }
    }
    Err(Error::repository("saved Revision has no State history"))
}

fn reviewer_independence(
    repo: &gix::Repository,
    saved: &Subject,
    state: gix::ObjectId,
    actor: &str,
    foreign_origins: &[Oid],
) -> (Option<bool>, Option<String>, Vec<String>) {
    // one who holds the Task by now is no outsider, even if that came after the save
    let found = vote_authors(repo, saved, state, foreign_origins).and_then(|mut authors| {
        authors
            .actors
            .extend(taken_over_by(repo, &saved.task_name, state)?);
        Ok(authors)
    });
    match found {
        Ok(authors) => {
            let mut notes = Vec::new();
            if authors.git_reconciled {
                notes.push(git_reconciled_notice());
            }
            notes.extend(
                authors
                    .matched
                    .iter()
                    .filter(|found| found.actors.contains(actor))
                    .map(|found| {
                        format!(
                            "Record {} repeats Record {} of Task {}, so its holders count as contributors",
                            found.record, found.other, found.task
                        )
                    }),
            );
            (Some(!authors.actors.contains(actor)), None, notes)
        }
        Err(error) => (None, Some(error.to_string()), Vec::new()),
    }
}

/// The latest non-withdrawn vote of each reviewer on this exact saved occurrence.
fn effective_votes<'a>(
    rows: &'a [crate::task_storage::ReviewEvent],
    saved: &Subject,
) -> BTreeMap<&'a str, &'a crate::task_storage::ReviewEvent> {
    use crate::task_storage::ReviewPayload;
    let withdrawn: BTreeSet<_> = rows
        .iter()
        .filter_map(|row| match row.payload {
            ReviewPayload::WithdrawVote { vote, .. } => Some(vote),
            _ => None,
        })
        .collect();
    let mut latest = BTreeMap::new();
    for row in rows {
        if row.occurrence == saved.occurrence
            && matches!(row.payload, ReviewPayload::Vote { .. })
            && !withdrawn.contains(&row.id)
        {
            if let Actor::Declared(voter) = &row.actor {
                latest.insert(voter.as_str(), row);
            }
        }
    }
    latest
}

fn retained_independence(stored: Option<bool>, current: Option<bool>) -> Option<bool> {
    match (stored, current) {
        (Some(false), _) | (_, Some(false)) => Some(false),
        (Some(true), Some(true)) => Some(true),
        _ => None,
    }
}

/// Missing review requirements, separate from command-line advice and other landing conditions.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ReviewRequirement {
    NoSavedRevision,
    NoClear,
    Contributor {
        actor: String,
        vote: String,
    },
    UnknownIndependence {
        actor: Option<String>,
        vote: Option<String>,
        reason: String,
        at_recording: bool,
    },
    Objection {
        actor: String,
        value: i64,
        vote: String,
    },
    OpenBlocker {
        finding: String,
        revision: u64,
    },
    NewerWork,
    Unreadable {
        reason: String,
    },
}

/// The shared read-only review decision for a Task or one saved Revision.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ReviewCheck {
    pub task: String,
    pub revision: Option<u64>,
    pub occurrence: Option<String>,
    pub head: Option<String>,
    pub approved: bool,
    pub votes: Vec<String>,
    pub missing: Vec<ReviewRequirement>,
    #[serde(skip)]
    review_tip: Option<(String, Option<String>)>,
}

/// Read one pinned State and review history. This does not inspect any other landing condition or write anything.
pub fn check_review(repo: &gix::Repository, reference: &str) -> ReviewCheck {
    let mut check = ReviewCheck {
        task: reference.split('/').next().unwrap_or(reference).into(),
        revision: None,
        occurrence: None,
        head: None,
        approved: false,
        votes: Vec::new(),
        missing: Vec::new(),
        review_tip: None,
    };
    if let Err(error) = review_requirements(repo, reference, &mut check) {
        check.missing.push(ReviewRequirement::Unreadable {
            reason: error.to_string(),
        });
    }
    check.approved = check.missing.is_empty();
    check
}

fn review_requirements(
    repo: &gix::Repository,
    reference: &str,
    check: &mut ReviewCheck,
) -> Result<()> {
    use crate::task_storage::ReviewPayload;
    let prefix = reference.split('/').next().unwrap_or(reference);
    if !(4..=21).contains(&prefix.len())
        || !prefix
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight(
            "expected a Task ID or saved Task Revision",
        ));
    }
    let state = snapshot(repo)
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let reference = if reference.contains('/') {
        reference.to_owned()
    } else {
        let tree = repo
            .find_commit(state)
            .map_err(failure)?
            .tree()
            .map_err(failure)?;
        let matching: Vec<_> = state_tasks(&tree)?
            .into_iter()
            .filter(|task| task.starts_with(reference))
            .collect();
        let task = match matching.as_slice() {
            [task] => task,
            [] => return Err(Error::preflight("no matching Task")),
            _ => return Err(Error::preflight("Task prefix is ambiguous")),
        };
        check.task = task.clone();
        let mut newest = None;
        if let Some(numbers) = tree
            .lookup_entry_by_path(format!("revisions/{task}/numbers"))
            .map_err(failure)?
        {
            let numbers = numbers
                .object()
                .map_err(failure)?
                .try_into_tree()
                .map_err(failure)?;
            for entry in numbers.iter() {
                let filename = entry.map_err(failure)?.filename().to_string();
                let number = filename
                    .strip_suffix(".cbor")
                    .and_then(|n| n.parse::<u64>().ok())
                    .filter(|number| *number > 0)
                    .ok_or_else(|| Error::repository("invalid saved Revision number"))?;
                newest = newest.max(Some(number));
            }
        }
        let Some(number) = newest else {
            check.missing.push(ReviewRequirement::NoSavedRevision);
            return Ok(());
        };
        format!("{task}/{number}")
    };
    let saved = subject_at(repo, &reference, Some(state))?;
    check.task = saved.task_name.clone();
    check.revision = Some(saved.number);
    check.occurrence = Some(key(saved.occurrence));
    check.head = Some(saved.manifest.head.hex());
    if saved.newer_work || saved.newer_saved {
        check.missing.push(ReviewRequirement::NewerWork);
    }
    // Pin first and validate exactly this history; approval holds this same tip while the Stream moves.
    let tip = task_tip(repo, &saved.task_name)?;
    let rows = task_history_at(repo, &saved.task_name, tip, Some(state))?;
    check.review_tip = Some((review_ref(&saved.task_name), tip.map(|tip| tip.to_string())));
    let mut rejected = Vec::new();
    let mut objections = Vec::new();
    for (actor, row) in effective_votes(&rows, &saved) {
        let ReviewPayload::Vote {
            value,
            independent,
            ref foreign_origins,
            ..
        } = row.payload
        else {
            continue;
        };
        let authors = vote_authors(repo, &saved, state, foreign_origins);
        let current = authors
            .as_ref()
            .map(|authors| !authors.actors.contains(actor));
        if value < 0
            && independent != Some(false)
            && (independent.is_none() || current.as_ref().map_or(true, |v| *v))
        {
            objections.push(ReviewRequirement::Objection {
                actor: actor.into(),
                value,
                vote: key(row.id),
            });
        }
        if value != 2 {
            continue;
        }
        if retained_independence(independent, current.as_ref().ok().copied()) == Some(true) {
            check.votes.push(key(row.id));
        } else if independent == Some(false) || matches!(current, Ok(false)) {
            rejected.push(ReviewRequirement::Contributor {
                actor: actor.into(),
                vote: key(row.id),
            });
        } else {
            let at_recording = independent != Some(true);
            let reason = if at_recording {
                match authors.as_ref().err() {
                    Some(error) => format!(
                        "independence was not established when this vote was recorded; {error}"
                    ),
                    None => {
                        "independence was not established when this vote was recorded".to_owned()
                    }
                }
            } else {
                authors
                    .as_ref()
                    .err()
                    .map(ToString::to_string)
                    .unwrap_or_else(|| "independence is unknown".into())
            };
            rejected.push(ReviewRequirement::UnknownIndependence {
                actor: Some(actor.into()),
                vote: Some(key(row.id)),
                reason,
                at_recording,
            });
        }
    }
    if check.votes.is_empty() {
        check.missing.push(ReviewRequirement::NoClear);
        if rejected.is_empty() {
            if let Err(error) = recorded_authors(repo, &saved, state) {
                rejected.push(ReviewRequirement::UnknownIndependence {
                    actor: None,
                    vote: None,
                    reason: error.to_string(),
                    at_recording: false,
                });
            }
        }
        check.missing.extend(rejected);
    }
    check.missing.extend(objections);
    for (finding, _) in open_findings(repo, &rows, &saved, state) {
        if matches!(
            finding.payload,
            ReviewPayload::Finding {
                classification: 3,
                ..
            }
        ) {
            check.missing.push(ReviewRequirement::OpenBlocker {
                finding: key(finding.id),
                revision: finding.number,
            });
        }
    }
    Ok(())
}

/// Command-line advice for the shared data decision, used by check and land.
pub(crate) fn requirement_advice(check: &ReviewCheck, missing: &ReviewRequirement) -> String {
    let task = &check.task;
    let reference = check
        .revision
        .map_or_else(|| task.clone(), |n| format!("{task}/{n}"));
    match missing {
        ReviewRequirement::NoSavedRevision => format!("Task {task} has no saved Revision; finish and save it with stw task finish --save"),
        ReviewRequirement::NoClear => format!("no CLEAR on {reference}; an independent reviewer runs stw review start {reference}, then stw review finish --revision {reference} --clear -m REASON"),
        ReviewRequirement::Contributor { actor, .. } => format!("{actor} contributed to the Task; another independent reviewer runs stw review start {reference}, then stw review finish --revision {reference} --clear -m REASON"),
        ReviewRequirement::UnknownIndependence { reason, .. } => format!("independence cannot be established: {reason}; establish the origin explicitly and cast a new vote with stw review start {reference}, then stw review finish --revision {reference} --clear -m REASON; for foreign origins inspect stw review status {reference}, then repeat each required --confirm-foreign-origin COMMIT on the new stw review finish vote"),
        ReviewRequirement::Objection { actor, value, vote } => format!("{actor} holds {value} (vote {vote}); resolve it in a new Revision, or {actor} can run stw review withdraw {vote} -m REASON; to save a new Revision without a code fix, run stw task reopen {task}, stw reword -m MESSAGE, then stw task finish --save"),
        ReviewRequirement::OpenBlocker { finding, .. } => format!("finding {finding} is open; its finder can run stw review resolve {finding} --withdrawn --note REASON; for an older finding whose fix is in this Revision run stw review start {reference}, then stw review resolve {finding} in that session; otherwise run stw task reopen {task} (someone else first runs stw task take {task}), fix it, stw task finish --save, stw review address {finding} --commit RECORD, then review the new Revision and run stw review resolve {finding} in that session"),
        ReviewRequirement::NewerWork => format!("Task {task} has newer work or a newer saved Revision; finish and save the current work with stw task finish --save and review that Revision"),
        ReviewRequirement::Unreadable { reason } => format!("cannot read the reviews: {reason}; inspect them with stw review status {reference}"),
    }
}

/// Approve only the exact saved subject checked by the shared read-only decision.
pub(crate) fn approval(
    repo: &gix::Repository,
    request: &super::land::Request,
) -> std::result::Result<super::land::Approval, String> {
    let reference = format!("{}/{}", request.task, request.revision);
    let check = check_review(repo, &reference);
    if check
        .occurrence
        .as_ref()
        .is_some_and(|id| id != &request.occurrence)
        || check
            .head
            .as_ref()
            .is_some_and(|head| head != &request.head)
    {
        return Err(format!("Revision {reference} has no effective approval: the saved Revision changed while landing; retry stw task land {}", request.task));
    }
    if !check.approved {
        let advice: Vec<_> = check
            .missing
            .iter()
            .map(|missing| requirement_advice(&check, missing))
            .collect();
        return Err(format!(
            "Revision {reference} has no effective approval: {}",
            advice.join("; ")
        ));
    }
    Ok(super::land::Approval {
        votes: check.votes,
        review: check.review_tip,
    })
}

/// Votes below zero that other reviewers, not known to have contributed, still
/// hold on this Revision.
fn standing_objections(
    repo: &gix::Repository,
    rows: &[crate::task_storage::ReviewEvent],
    saved: &Subject,
    state: gix::ObjectId,
    actor: &str,
) -> Vec<String> {
    use crate::task_storage::ReviewPayload;
    effective_votes(rows, saved)
        .into_iter()
        .filter_map(|(voter, row)| {
            let ReviewPayload::Vote {
                value,
                independent,
                ref foreign_origins,
                ..
            } = row.payload
            else {
                return None;
            };
            (value < 0
                && independent != Some(false)
                && voter != actor
                // An objection from before a take stays one.
                && (independent.is_none() || vote_authors(repo, saved, state, foreign_origins)
                    .map_or(true, |authors| !authors.actors.contains(voter))))
            .then_some((voter, (value, row.id)))
        })
        .map(|(voter, (value, id))| {
            format!(
                "{voter} still holds vote {value} on this Revision (vote {})",
                key(id)
            )
        })
        .collect()
}

fn git_reconciled_notice() -> String {
    "Git Records reconciled at Finish retain their Git authors; Task holders are responsible for integration".into()
}

fn independence_warning(
    value: i64,
    independent: Option<bool>,
    reason: Option<&str>,
) -> Option<String> {
    match (value, independent) {
        (_, None) => Some(format!("authorship history is incomplete; independence is unknown ({}); this vote is informational and cannot independently grant CLEAR", reason.unwrap_or("missing evidence"))),
        (2, Some(false)) => Some("reviewer is not independent of this Task; this vote is informational and does not grant CLEAR".into()),
        _ => None,
    }
}

/// Whether the ID names a finding of a native Task review.
pub(crate) fn is_task_finding(
    repo: &gix::Repository,
    target: &str,
    scope: Option<&str>,
) -> Result<bool> {
    use crate::task_storage::ReviewPayload;
    let state = snapshot(repo).map_err(failure)?;
    Ok(
        find_event_task(repo, target, state, scope, "unknown finding", |row| {
            matches!(row.payload, ReviewPayload::Finding { .. })
        })
        .is_ok(),
    )
}

fn foreign_origin_ids(repo: &gix::Repository, confirmed: &[String]) -> Result<Vec<Oid>> {
    let foreign_origins: Vec<Oid> = confirmed
        .iter()
        .map(|name| {
            let id = repo
                .rev_parse_single(name.as_str())
                .map_err(failure)?
                .detach();
            repo.find_commit(id).map_err(failure)?;
            record_id(id)
        })
        .collect::<Result<_>>()?;
    if foreign_origins.iter().collect::<BTreeSet<_>>().len() != foreign_origins.len() {
        return Err(Error::preflight("confirm each foreign origin only once"));
    }
    Ok(foreign_origins)
}

/// Append a vote with unknown independence until authorship can be established.
pub(crate) fn finish(
    repo: &gix::Repository,
    actor: &str,
    value: i64,
    reason: &str,
    revision: Option<&str>,
    session: Option<&str>,
    confirmed: &[String],
) -> Result<Vote> {
    use crate::task_storage::{ReviewEvent, ReviewPayload};
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to finish a review"));
    }
    if !(-2..=2).contains(&value) || reason.trim().is_empty() || reason.chars().count() > 2000 {
        return Err(Error::preflight(
            "provide a vote from -2 to +2 and a reason",
        ));
    }
    if !confirmed.is_empty() && value <= 0 {
        return Err(Error::preflight("foreign origins require a positive vote"));
    }
    let foreign_origins = foreign_origin_ids(repo, confirmed)?;
    let id = random_id().map_err(failure)?;
    let mut pinned_session = None;
    let mut pinned_task: Option<String> = None;
    append(|| {
        let task = match &pinned_task {
            Some(task) => task.clone(),
            None => {
                find_session_task(repo, actor, revision, session, Some((value, reason)), false)?
            }
        };
        let (old, rows) = task_history(repo, &task, None)?;
        if pinned_session.is_some_and(|session| {
            rows.iter().any(|row| {
                row.session == session && matches!(row.payload, ReviewPayload::Vote { .. })
            })
        }) {
            return Err(Error::preflight(
                "the selected review session was already finished",
            ));
        }
        let selected = revision
            .map(|reference| subject(repo, reference))
            .transpose()?;
        // Retry only a still-bound checkout for an already durable identical vote.
        let mut pending = Vec::new();
        for vote in &rows {
            let ReviewPayload::Vote {
                value: saved_value,
                reason: ref saved_reason,
                independent: _,
                foreign_origins: ref saved_origins,
            } = vote.payload
            else {
                continue;
            };
            if vote.actor != Actor::Declared(actor.into())
                || saved_value != value
                || saved_reason != reason
                || saved_origins != &foreign_origins
            {
                continue;
            }
            let Some(start) = rows.iter().find(|row| {
                row.session == vote.session && matches!(row.payload, ReviewPayload::Start { .. })
            }) else {
                return Err(Error::repository("review vote has no session"));
            };
            if session.is_some_and(|target| !key(start.session).starts_with(target)) {
                continue;
            }
            if selected.as_ref().is_some_and(|saved| {
                start.repository != saved.repository
                    || start.task != saved.task
                    || start.occurrence != saved.occurrence
                    || start.revision != saved.revision
                    || start.number != saved.number
            }) {
                continue;
            }
            let ReviewPayload::Start {
                checkout: Some(generation),
                ..
            } = start.payload
            else {
                continue;
            };
            if crate::task::checkout::review_binding_pending(
                repo,
                &key(start.task),
                &key(generation),
            )? {
                pending.push((vote, start));
            }
        }
        match pending.as_slice() {
            [(vote, start)] => {
                let reference = format!("{}/{}", key(start.task), start.number);
                let state = snapshot(repo)
                    .map_err(failure)?
                    .ok_or_else(|| Error::preflight("run stw init first"))?;
                let saved = subject_at(repo, &reference, Some(state))?;
                let (current, reason, notes) =
                    reviewer_independence(repo, &saved, state, actor, &foreign_origins);
                let ReviewPayload::Vote {
                    independent: stored,
                    ..
                } = vote.payload
                else {
                    unreachable!()
                };
                let independent = retained_independence(stored, current);
                let reason = if independent.is_none() && stored.is_none() {
                    Some("independence was not established when this vote was recorded".to_owned())
                } else {
                    reason
                };
                let mut warnings = target_warnings(repo, &saved)?;
                warnings.extend(notes);
                if value == 2 {
                    warnings.extend(standing_objections(repo, &rows, &saved, state, actor));
                }
                if let Some(warning) = independence_warning(value, independent, reason.as_deref()) {
                    warnings.push(warning);
                }
                if let Some(warning) = release_review_checkout(repo, start) {
                    warnings.push(warning);
                }
                return Ok(Some(Vote {
                    id: key(vote.id),
                    revision: reference,
                    value,
                    independent,
                    warnings,
                }));
            }
            [] => {}
            _ => {
                return Err(Error::preflight(
                    "multiple review bindings match; select a Revision",
                ))
            }
        }
        let finished: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.payload, ReviewPayload::Vote { .. }).then_some(row.session)
            })
            .collect();
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Start { .. })
                    && pinned_session.is_none_or(|session| row.session == session)
                    && session.is_none_or(|target| key(row.session).starts_with(target))
                    && row.actor == Actor::Declared(actor.into())
                    && selected.as_ref().map_or(true, |saved| {
                        row.repository == saved.repository
                            && row.task == saved.task
                            && row.occurrence == saved.occurrence
                            && row.revision == saved.revision
                            && row.number == saved.number
                    })
                    && !finished.contains(&row.session)
            })
            .collect();
        let start = match matches.as_slice() {
            [start] => *start,
            [] => return Err(Error::preflight("start a review session before voting")),
            _ => {
                return Err(Error::preflight(
                    "multiple review sessions match; select one with --revision",
                ))
            }
        };
        pinned_session = Some(start.session);
        pinned_task = Some(task);
        let revision = format!("{}/{}", key(start.task), start.number);
        let state = snapshot(repo)
            .map_err(failure)?
            .ok_or_else(|| Error::preflight("run stw init first"))?;
        let subject = subject_at(repo, &revision, Some(state))?;
        let ReviewPayload::Start { head, .. } = start.payload else {
            unreachable!()
        };
        if subject.repository != start.repository
            || subject.occurrence != start.occurrence
            || subject.revision != start.revision
            || subject.manifest.head != head
        {
            return Err(Error::repository(
                "review session no longer matches its saved Revision",
            ));
        }
        let mut warnings = target_warnings(repo, &subject)?;
        if value == 2 {
            let open = open_findings(repo, &rows, &subject, state);
            let classifications = open.iter().filter_map(|(row, _)| match row.payload {
                ReviewPayload::Finding { classification, .. } => Some(classification),
                _ => None,
            });
            if blocks_clear(classifications) {
                if let Some((finding, true)) = open.iter().find(|(row, missing)| {
                    *missing
                        && matches!(
                            row.payload,
                            ReviewPayload::Finding {
                                classification: 3,
                                ..
                            }
                        )
                }) {
                    return Err(Error::preflight(format!(
                        "an open blocking finding has no fix in this Revision; inspect head {} and, if it is the fix, run stw review address {} --commit {}",
                        subject.manifest.head.hex(), key(finding.id), subject.manifest.head.hex()
                    )));
                }
                let blocking: Vec<String> = open
                    .iter()
                    .filter(|(row, _)| {
                        matches!(
                            row.payload,
                            ReviewPayload::Finding {
                                classification: 3,
                                ..
                            }
                        )
                    })
                    .map(|(row, _)| key(row.id))
                    .collect();
                return Err(Error::preflight(format!(
                    "an open blocking finding prevents CLEAR: {}; when its fix is in this Revision run stw review resolve ID in this session, otherwise the author records it with stw review address ID --commit RECORD",
                    blocking.join(", ")
                )));
            }
        }
        let (independent, independence_reason, notes) =
            reviewer_independence(repo, &subject, state, actor, &foreign_origins);
        if !foreign_origins.is_empty() {
            // A declaration cannot cover missing State history, a Task holder,
            // or a source that is not actually foreign to this occurrence.
            vote_authors(repo, &subject, state, &foreign_origins)?;
            if independent != Some(true) {
                return Err(Error::preflight(
                    "only an independent reviewer may confirm a foreign origin",
                ));
            }
        }
        warnings.extend(notes);
        if value == 2 {
            warnings.extend(standing_objections(repo, &rows, &subject, state, actor));
        }
        if let Some(warning) =
            independence_warning(value, independent, independence_reason.as_deref())
        {
            warnings.push(warning);
        }
        let event = ReviewEvent {
            id,
            session: start.session,
            repository: start.repository,
            task: start.task,
            occurrence: start.occurrence,
            revision: start.revision.clone(),
            actor: start.actor.clone(),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: start.number,
            payload: ReviewPayload::Vote {
                value,
                reason: reason.into(),
                // Preserve what was established when voting; later knowledge never upgrades an unknown vote.
                independent,
                foreign_origins: foreign_origins.clone(),
            },
        };
        if append_once(repo, old, rows.len() + 1, &event)? {
            if let Some(warning) = release_review_checkout(repo, start) {
                warnings.push(warning);
            }
            return Ok(Some(Vote {
                id: key(id),
                revision,
                value,
                independent,
                warnings,
            }));
        }
        Ok(None)
    })
}

pub(crate) fn withdraw_vote(
    repo: &gix::Repository,
    actor: &str,
    target: &str,
    reason: &str,
    scope: Option<&str>,
) -> Result<Reply> {
    use crate::task_storage::ReviewPayload;
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to withdraw a vote"));
    }
    if reason.trim().is_empty() || reason.chars().count() > 2000 {
        return Err(Error::preflight(
            "provide a withdrawal reason of at most 2000 characters",
        ));
    }
    if target.len() < 4
        || !target
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a vote ID or unique prefix"));
    }
    let id = random_id().map_err(failure)?;
    append(|| {
        let task = find_event_task(
            repo,
            target,
            None,
            scope,
            "no vote matches that ID",
            |row| matches!(row.payload, ReviewPayload::Vote { .. }),
        )?;
        let (old, rows) = task_history(repo, &task, None)?;
        let parent = selected_event(&rows, target, "vote", |row| {
            matches!(row.payload, ReviewPayload::Vote { .. })
        })?;
        if parent.actor != Actor::Declared(actor.into()) {
            return Err(Error::preflight("only the reviewer may withdraw this vote"));
        }
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawVote { vote, .. } if vote == parent.id)) {
            return Err(Error::preflight("vote is already withdrawn"));
        }
        let revision = format!("{}/{}", key(parent.task), parent.number);
        let subject = subject(repo, &revision)?;
        if subject.repository != parent.repository
            || subject.occurrence != parent.occurrence
            || subject.revision != parent.revision
        {
            return Err(Error::repository(
                "vote no longer matches its saved Revision",
            ));
        }
        let event = followup_event(
            id,
            parent,
            parent.actor.clone(),
            ReviewPayload::WithdrawVote {
                vote: parent.id,
                reason: reason.into(),
            },
        );
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Reply {
                id: key(id),
                finding: key(parent.id),
                revision,
            }));
        }
        Ok(None)
    })
}

/// An independent reviewer confirms a named Address on a newer saved Revision.
pub(crate) fn confirm(
    repo: &gix::Repository,
    actor: &str,
    target: &str,
    scope: Option<&str>,
    confirmed: &[String],
    reason: &str,
) -> Result<Reply> {
    use crate::task_storage::{ReviewEvent, ReviewPayload};
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to confirm a finding"));
    }
    if !confirmed.is_empty() && (reason.trim().is_empty() || reason.chars().count() > 2000) {
        return Err(Error::preflight(
            "explain the foreign origin confirmation with --note (1 to 2000 characters)",
        ));
    }
    let foreign_origins = foreign_origin_ids(repo, confirmed)?;
    if target.len() < 4
        || !target
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a finding ID or unique prefix"));
    }
    let id = random_id().map_err(failure)?;
    append(|| {
        let state = snapshot(repo)
            .map_err(failure)?
            .ok_or_else(|| Error::preflight("run stw init first"))?;
        let task = find_event_task(
            repo,
            target,
            Some(state),
            scope,
            "no finding matches that ID",
            |row| matches!(row.payload, ReviewPayload::Finding { .. }),
        )?;
        let (old, rows) = task_history(repo, &task, Some(state))?;
        let found: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Finding { .. })
                    && key(row.id).starts_with(target)
            })
            .collect();
        let finding = match found.as_slice() {
            [one] => *one,
            [] => return Err(Error::preflight("no finding matches that ID")),
            _ => return Err(Error::preflight("finding ID is ambiguous")),
        };
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawFinding { finding: linked, .. } if linked == finding.id)) {
            return Err(Error::preflight("finding is withdrawn"));
        }
        let selected_scope = scope
            .filter(|value| value.contains('/'))
            .map(|reference| subject_at(repo, reference, Some(state)))
            .transpose()?;
        let finished: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.payload, ReviewPayload::Vote { .. }).then_some(row.session)
            })
            .collect();
        let sessions: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Start { .. })
                    && row.task == finding.task
                    && row.repository == finding.repository
                    && row.number > finding.number
                    && row.actor == Actor::Declared(actor.into())
                    && !finished.contains(&row.session)
                    && selected_scope.as_ref().is_none_or(|selected| {
                        row.occurrence == selected.occurrence && row.revision == selected.revision
                    })
            })
            .collect();
        let start = match sessions.as_slice() {
            [one] => *one,
            [] => {
                return Err(Error::preflight(
                    "start an open review session on a newer Revision",
                ))
            }
            _ => {
                return Err(Error::preflight(
                    "multiple review sessions match; select a Revision",
                ))
            }
        };
        let reference = format!("{}/{}", key(start.task), start.number);
        let selected = subject_at(repo, &reference, Some(state))?;
        if selected.occurrence != start.occurrence || selected.revision != start.revision {
            return Err(Error::repository(
                "review session no longer matches its saved Revision",
            ));
        }
        let address = rows.iter().rev().find(|row| matches!(row.payload, ReviewPayload::Address { finding: linked, .. } if linked == finding.id))
            .ok_or_else(|| Error::preflight("the finding has no addressed fix"))?;
        let ReviewPayload::Address { record, .. } = address.payload else {
            unreachable!()
        };
        let record_id = gix::ObjectId::from_hex(record.hex().as_bytes()).map_err(failure)?;
        let head_id =
            gix::ObjectId::from_hex(selected.manifest.head.hex().as_bytes()).map_err(failure)?;
        if !crate::repo::is_ancestor(repo, record_id, head_id).map_err(failure)? {
            return Err(Error::preflight(format!("the addressed fix is not in this Revision; inspect head {} and, if it is the fix, run stw review address {} --commit {}", selected.manifest.head.hex(), key(finding.id), selected.manifest.head.hex())));
        }
        // one who has taken the Task over by now cannot confirm; earlier confirmations stay
        if taken_over_by(repo, &selected.task_name, state)?
            .iter()
            .any(|holder| holder == actor)
        {
            return Err(Error::preflight(
                "an independent reviewer is required to confirm this fix",
            ));
        }
        match confirmation_proof(
            repo,
            &selected,
            state,
            finding,
            address,
            actor,
            &foreign_origins,
        )? {
            Some(true) => {}
            Some(false) => {
                return Err(Error::preflight(
                    "an independent reviewer is required to confirm this fix",
                ))
            }
            None => {
                return Err(Error::preflight(
                    "reviewer independence is unknown for this fix",
                ))
            }
        }
        if rows.iter().any(|row| row.occurrence == selected.occurrence
            && matches!(row.payload, ReviewPayload::Confirmation { finding: linked, address: applied, .. } if linked == finding.id && applied == address.id)
            && confirmation_check(repo, &selected, state, row, &rows).0 == Some(true)) {
            return Err(Error::preflight("this fix is already confirmed on the Revision"));
        }
        let event = ReviewEvent {
            id,
            session: start.session,
            repository: start.repository,
            task: start.task,
            occurrence: start.occurrence,
            revision: start.revision.clone(),
            actor: start.actor.clone(),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: start.number,
            payload: ReviewPayload::Confirmation {
                finding: finding.id,
                address: address.id,
                record,
                foreign_origins: foreign_origins.clone(),
                reason: (!foreign_origins.is_empty()).then(|| reason.to_owned()),
            },
        };
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Reply {
                id: key(id),
                finding: key(finding.id),
                revision: reference,
            }));
        }
        Ok(None)
    })
}

pub(crate) fn withdraw_finding(
    repo: &gix::Repository,
    actor: &str,
    target: &str,
    reason: &str,
    scope: Option<&str>,
) -> Result<Reply> {
    use crate::task_storage::ReviewPayload;
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to withdraw a finding"));
    }
    if reason.trim().is_empty() || reason.chars().count() > 2000 {
        return Err(Error::preflight(
            "provide a withdrawal reason of at most 2000 characters",
        ));
    }
    if target.len() < 4
        || !target
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a finding ID or unique prefix"));
    }
    let id = random_id().map_err(failure)?;
    append(|| {
        let task = find_event_task(
            repo,
            target,
            None,
            scope,
            "no finding matches that ID",
            |row| matches!(row.payload, ReviewPayload::Finding { .. }),
        )?;
        let (old, rows) = task_history(repo, &task, None)?;
        let parent = selected_event(&rows, target, "finding", |row| {
            matches!(row.payload, ReviewPayload::Finding { .. })
        })?;
        if parent.actor != Actor::Declared(actor.into()) {
            return Err(Error::preflight(
                "only the finder may withdraw this finding",
            ));
        }
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawFinding { finding, .. } if finding == parent.id)) {
            return Err(Error::preflight("finding is already withdrawn"));
        }
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::Confirmation { finding, .. } if finding == parent.id)) {
            return Err(Error::preflight("finding is already confirmed and cannot be withdrawn; if the problem persists, add a new finding; if it no longer applies after reopening, address the current fix and ask an independent reviewer to confirm it on the new Revision"));
        }
        let revision = format!("{}/{}", key(parent.task), parent.number);
        let subject = subject(repo, &revision)?;
        if subject.repository != parent.repository
            || subject.occurrence != parent.occurrence
            || subject.revision != parent.revision
        {
            return Err(Error::repository(
                "finding no longer matches its saved Revision",
            ));
        }
        let event = followup_event(
            id,
            parent,
            parent.actor.clone(),
            ReviewPayload::WithdrawFinding {
                finding: parent.id,
                reason: reason.into(),
            },
        );
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Reply {
                id: key(id),
                finding: key(parent.id),
                revision,
            }));
        }
        Ok(None)
    })
}

/// A revision can name more than one ref, or both a ref and an object.
/// Do not silently choose one when associating a fix with a finding.
fn resolve_fix_commit(repo: &gix::Repository, revision: &str) -> Result<gix::ObjectId> {
    use gix::revision::spec::parse::{Error as RevisionError, Options, RefsHint};

    let base = revision.split(['^', '~', ':']).next().unwrap_or_default();
    let base = base.split_once("@{").map_or(base, |(name, _)| name);
    if !base.is_empty() && !base.starts_with("refs/") {
        let base = if base == "@" { "HEAD" } else { base };
        let mut matches = usize::from(
            base == "HEAD" && repo.try_find_reference("HEAD").map_err(failure)?.is_some(),
        );
        for candidate in [
            format!("refs/{base}"),
            format!("refs/tags/{base}"),
            format!("refs/heads/{base}"),
            format!("refs/remotes/{base}"),
            format!("refs/remotes/{base}/HEAD"),
        ] {
            if gix::refs::FullName::try_from(candidate.as_str()).is_ok()
                && repo
                    .try_find_reference(candidate.as_str())
                    .map_err(failure)?
                    .is_some()
            {
                matches += 1;
                if matches > 1 {
                    return Err(Error::preflight(
                        "ambiguous Record revision; use a full ref or OID",
                    ));
                }
            }
        }
    }
    let spec = format!("{revision}^{{commit}}");
    let parsed = gix::revision::Spec::from_bstr(
        spec.as_str(),
        repo,
        Options {
            refs_hint: RefsHint::Fail,
            ..Options::default()
        },
    )
    .map_err(|error| {
        if matches!(
            error.downcast_any_ref::<RevisionError>(),
            Some(
                RevisionError::AmbiguousPrefix { .. } | RevisionError::AmbiguousRefAndObject { .. }
            )
        ) {
            Error::preflight("ambiguous Record revision; use a full ref or OID")
        } else {
            Error::preflight("expected a readable Record")
        }
    })?;
    parsed
        .single()
        .map(|id| id.detach())
        .ok_or_else(|| Error::preflight("expected a single Record"))
}

struct AddressEvidence {
    state: gix::ObjectId,
    task: Id,
    predecessor: Option<crate::task_storage::TaskRef>,
    record: Oid,
}

fn address_evidence(
    repo: &gix::Repository,
    top: &std::path::Path,
    actor: &str,
    revision: &str,
) -> Result<AddressEvidence> {
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to address a finding"));
    }
    let binding = repo.git_dir().join("stw-task-binding");
    match std::fs::symlink_metadata(binding) {
        Ok(_) => {
            let task = crate::task_storage::store::commit::binding(repo)?;
            let head = repo.head_id()?.detach();
            let active =
                crate::task_storage::store::commit::inspect(repo, top, &task, head, actor)?;
            let record = resolve_fix_commit(repo, revision)?;
            let record = Oid::Sha1(record.as_slice().try_into().map_err(failure)?);
            let (state, task, predecessor) = active.review_record(repo, record)?;
            Ok(AddressEvidence {
                state,
                task,
                predecessor,
                record,
            })
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            finished_address_evidence(repo, actor, revision)
        }
        Err(error) => Err(failure(error)),
    }
}

/// Resolve an address from a uniquely matching finished Task in one pinned State.
fn finished_address_evidence(
    repo: &gix::Repository,
    actor: &str,
    revision: &str,
) -> Result<AddressEvidence> {
    let record = resolve_fix_commit(repo, revision)?;
    let record = Oid::Sha1(record.as_slice().try_into().map_err(failure)?);
    let state = snapshot(repo)
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("run stw init first"))?;
    let tree = repo
        .find_commit(state)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let registration = registered(&tree).map_err(failure)?;
    let tasks = tree
        .lookup_entry_by_path("tasks")
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("no finished Task contains that Record"))?
        .object()
        .map_err(failure)?
        .try_into_tree()
        .map_err(failure)?;
    let mut matching = Vec::new();
    for shard in tasks.iter() {
        let shard = shard
            .map_err(failure)?
            .object()
            .map_err(failure)?
            .try_into_tree()
            .map_err(failure)?;
        for entry in shard.iter() {
            let entry = entry.map_err(failure)?;
            let name = entry.filename().to_string();
            let id = name
                .strip_suffix(".cbor")
                .ok_or_else(|| Error::repository("invalid Task record name"))?;
            let object = entry
                .object()
                .map_err(failure)?
                .try_into_blob()
                .map_err(failure)?;
            let doc = Document::read(&object.data).map_err(failure)?;
            let Entry::Task(task) = doc.entry().map_err(failure)? else {
                return Err(Error::repository("invalid Task record"));
            };
            if key(task.id) != id
                || !registration
                    .streams
                    .iter()
                    .any(|stream| stream.id == task.target)
            {
                return Err(Error::repository("Task identity or Stream does not match"));
            }
            if task
                .records
                .as_ref()
                .is_some_and(|records| records.contains(&record))
            {
                matching.push((
                    id.to_owned(),
                    task.id,
                    task.predecessor.clone(),
                    task.target,
                ));
            }
        }
    }
    let (name, task, predecessor, target) = match matching.as_slice() {
        [entry] => entry.clone(),
        [] => return Err(Error::preflight("no finished Task contains that Record")),
        _ => {
            return Err(Error::preflight(
                "Record belongs to multiple Tasks; cannot select an address",
            ))
        }
    };
    save::read_finished(repo, &tree, state, &name, None)?;
    let holders = task_holders(repo, registration.repository, task, target, &name, state)?;
    if !holders.actors.contains(actor) {
        return Err(Error::preflight(
            "actor is not a recorded holder of the finished Task",
        ));
    }
    Ok(AddressEvidence {
        state,
        task,
        predecessor,
        record,
    })
}

pub(crate) fn address(
    repo: &gix::Repository,
    top: &std::path::Path,
    actor: &str,
    target: &str,
    revision: &str,
    scope: Option<&str>,
) -> Result<Reply> {
    address_with_evidence(repo, top, actor, target, revision, scope, address_evidence)
}

fn address_with_evidence(
    repo: &gix::Repository,
    top: &std::path::Path,
    actor: &str,
    target: &str,
    revision: &str,
    scope: Option<&str>,
    mut inspect: impl FnMut(&gix::Repository, &std::path::Path, &str, &str) -> Result<AddressEvidence>,
) -> Result<Reply> {
    use crate::task_storage::ReviewPayload;
    if target.len() < 4
        || !target
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a finding ID or unique prefix"));
    }
    let id = random_id().map_err(failure)?;
    append(|| {
        let pinned = snapshot(repo)
            .map_err(failure)?
            .ok_or_else(|| Error::preflight("run stw init first"))?;
        let task = find_event_task(
            repo,
            target,
            Some(pinned),
            scope,
            "no finding matches that ID",
            |row| matches!(row.payload, ReviewPayload::Finding { .. }),
        )?;
        let (old, rows) = task_history(repo, &task, Some(pinned))?;
        let parent = selected_event(&rows, target, "finding", |row| {
            matches!(row.payload, ReviewPayload::Finding { .. })
        })?;
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawFinding { finding, .. } if finding == parent.id)) {
            return Err(Error::preflight("finding is withdrawn"));
        }
        let AddressEvidence {
            state,
            task: fix_task,
            predecessor,
            record: oid,
        } = inspect(repo, top, actor, revision)?;
        if state != pinned {
            return Err(Error::preflight("Task state moved before the review event"));
        }
        let follows_finding = predecessor.as_ref().is_some_and(|before| {
            before.repository == parent.repository && before.task == parent.task
        });
        if fix_task != parent.task && !follows_finding {
            return Err(Error::preflight(
                "Record does not belong to the finding Task",
            ));
        }
        let state_oid =
            crate::task_storage::Oid::Sha1(state.as_slice().try_into().map_err(failure)?);
        let event = followup_event(
            id,
            parent,
            Actor::Declared(actor.into()),
            ReviewPayload::Address {
                finding: parent.id,
                fix_task,
                record: oid,
                state: Some(state_oid),
            },
        );
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Reply {
                id: key(id),
                finding: key(parent.id),
                revision: format!("{}/{}", key(parent.task), parent.number),
            }));
        }
        Ok(None)
    })
}

pub(crate) fn reply(
    repo: &gix::Repository,
    actor: &str,
    target: &str,
    text: &str,
    scope: Option<&str>,
) -> Result<Reply> {
    use crate::task_storage::ReviewPayload;
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to reply"));
    }
    if text.trim().is_empty() || text.chars().count() > 2000 {
        return Err(Error::preflight(
            "provide a reply of at most 2000 characters",
        ));
    }
    if target.len() < 4
        || !target
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a finding ID or unique prefix"));
    }
    let id = random_id().map_err(failure)?;
    append(|| {
        let task = find_event_task(
            repo,
            target,
            None,
            scope,
            "no finding matches that ID",
            |row| matches!(row.payload, ReviewPayload::Finding { .. }),
        )?;
        let (old, rows) = task_history(repo, &task, None)?;
        let parent = selected_event(&rows, target, "finding", |row| {
            matches!(row.payload, ReviewPayload::Finding { .. })
        })?;
        let revision = format!("{}/{}", key(parent.task), parent.number);
        let subject = subject(repo, &revision)?;
        if subject.repository != parent.repository
            || subject.occurrence != parent.occurrence
            || subject.revision != parent.revision
        {
            return Err(Error::repository(
                "finding no longer matches its saved Revision",
            ));
        }
        let event = followup_event(
            id,
            parent,
            Actor::Declared(actor.into()),
            ReviewPayload::Reply {
                finding: parent.id,
                text: text.into(),
            },
        );
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Reply {
                id: key(id),
                finding: key(parent.id),
                revision,
            }));
        }
        Ok(None)
    })
}

fn check_location(repo: &gix::Repository, head: Oid, file: &str, line: u64) -> Result<()> {
    use std::path::{Component, Path};
    let path = Path::new(file);
    if file.is_empty()
        || file.len() > 4096
        || line == 0
        || !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
    {
        return Err(Error::preflight(
            "expected a relative file and positive line",
        ));
    }
    let oid = gix::ObjectId::from_hex(head.hex().as_bytes()).map_err(failure)?;
    let tree = repo
        .find_commit(oid)
        .map_err(failure)?
        .tree()
        .map_err(failure)?;
    let entry = tree
        .lookup_entry_by_path(path)
        .map_err(failure)?
        .ok_or_else(|| Error::preflight("file is absent from the reviewed Revision"))?;
    if entry.mode().kind() != EntryKind::Blob {
        return Err(Error::preflight("review location must name a regular file"));
    }
    let header = repo.find_header(entry.oid()).map_err(failure)?;
    if header.size() > 8 * 1024 * 1024 {
        return Err(Error::preflight(
            "review file exceeds the location read limit",
        ));
    }
    let object = entry
        .object()
        .map_err(failure)?
        .try_into_blob()
        .map_err(failure)?;
    let content = &object.data;
    let lines = if content.is_empty() {
        0
    } else {
        content.iter().filter(|&&b| b == b'\n').count() + usize::from(!content.ends_with(b"\n"))
    };
    if line > lines as u64 {
        return Err(Error::preflight("line is absent from the reviewed file"));
    }
    Ok(())
}

/// Append one finding only after checking the selected pinned session again.
pub(crate) fn comment(
    repo: &gix::Repository,
    actor: &str,
    text: &str,
    classification: u64,
    location: Option<(&str, u64)>,
    revision: Option<&str>,
    session: Option<&str>,
) -> Result<Finding> {
    use crate::task_storage::{ReviewEvent, ReviewPayload};
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to comment"));
    }
    if text.trim().is_empty() || text.chars().count() > 2000 || !(1..=3).contains(&classification) {
        return Err(Error::preflight(
            "provide a finding of at most 2000 characters",
        ));
    }
    if text.lines().any(|line| {
        let line = line.trim_start();
        line.starts_with("Review:") || line.starts_with("Carried-over:")
    }) {
        return Err(Error::preflight(
            "finding must not contain review protocol lines",
        ));
    }
    let id = random_id().map_err(failure)?;
    let mut pinned_task: Option<String> = None;
    let mut pinned_session = None;
    append(|| {
        let task = match &pinned_task {
            Some(task) => task.clone(),
            None => find_session_task(repo, actor, revision, session, None, true)?,
        };
        let (old, rows) = task_history(repo, &task, None)?;
        let selected = revision
            .map(|reference| subject(repo, reference))
            .transpose()?;
        let finished: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.payload, ReviewPayload::Vote { .. }).then_some(row.session)
            })
            .collect();
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Start { .. })
                    && pinned_session.is_none_or(|session| row.session == session)
                    && row.actor == Actor::Declared(actor.into())
                    && session.is_none_or(|target| key(row.session).starts_with(target))
                    && selected.as_ref().map_or(true, |saved| {
                        row.repository == saved.repository
                            && row.task == saved.task
                            && row.occurrence == saved.occurrence
                            && row.revision == saved.revision
                            && row.number == saved.number
                    })
                    && !finished.contains(&row.session)
            })
            .collect();
        let start = match matches.as_slice() {
            [start] => *start,
            [] => return Err(Error::preflight("start a review session before commenting")),
            _ => {
                return Err(Error::preflight(
                    "multiple review sessions match; select one with --revision",
                ))
            }
        };
        pinned_task = Some(task);
        pinned_session = Some(start.session);
        let revision = format!("{}/{}", key(start.task), start.number);
        let subject = subject(repo, &revision)?;
        let ReviewPayload::Start { head, .. } = start.payload else {
            unreachable!()
        };
        if subject.repository != start.repository
            || subject.occurrence != start.occurrence
            || subject.revision != start.revision
            || subject.manifest.head != head
        {
            return Err(Error::repository(
                "review session no longer matches its saved Revision",
            ));
        }
        if let Some((file, line)) = location {
            check_location(repo, head, file, line)?;
        }
        let event = ReviewEvent {
            id,
            session: start.session,
            repository: start.repository,
            task: start.task,
            occurrence: start.occurrence,
            revision: start.revision.clone(),
            actor: start.actor.clone(),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: start.number,
            payload: ReviewPayload::Finding {
                classification,
                text: text.into(),
                file: location.map(|(file, _)| file.into()),
                line: location.map(|(_, line)| line),
            },
        };
        if append_once(repo, old, rows.len() + 1, &event)? {
            return Ok(Some(Finding {
                id: key(id),
                revision,
                classification: match classification {
                    1 => "info",
                    2 => "nit",
                    _ => "blocking",
                },
                file: location.map(|(file, _)| file.into()),
                line: location.map(|(_, line)| line),
            }));
        }
        Ok(None)
    })
}

fn target_warnings(repo: &gix::Repository, subject: &Subject) -> Result<Vec<String>> {
    let target = repo
        .try_find_reference(subject.target_branch.as_str())
        .map_err(failure)?;
    let mut warnings = match target.and_then(|reference| reference.try_id().map(|id| id.detach())) {
        Some(oid) if oid.to_string() == subject.manifest.base.hex() => Vec::new(),
        Some(_) => vec![format!(
            "{} moved since this Revision was saved",
            subject.target_branch
        )],
        None => vec![format!(
            "{} cannot be verified against this Revision's base",
            subject.target_branch
        )],
    };
    if subject.newer_saved {
        warnings.push("Task has a newer saved Revision".into());
    }
    if subject.newer_work {
        warnings.push("Task has newer work that may be unsaved".into());
    }
    Ok(warnings)
}

/// Start or resume exactly one session without changing the author Task or its claim.
pub(crate) fn start(
    repo: &gix::Repository,
    reference: &str,
    actor: &str,
    no_worktree: bool,
    base: Option<&str>,
) -> Result<Started> {
    use crate::task_storage::{ReviewEvent, ReviewPayload};
    if actor == "unknown" || !crate::change::claim::valid_agent(actor) {
        return Err(Error::preflight("set STW_ACTOR to start a review"));
    }
    let session_id = random_id().map_err(failure)?;
    let session_name = key(session_id);
    let mut provisional: Option<crate::task::checkout::Checkout> = None;
    let result = append(|| {
        let subject = subject(repo, reference)?;
        let delta = if let Some(reference) = base {
            let earlier = self::subject(repo, reference)?;
            if earlier.repository != subject.repository || earlier.task != subject.task {
                return Err(Error::preflight("delta base must belong to the same Task"));
            }
            if earlier.number >= subject.number {
                return Err(Error::preflight(
                    "delta base must be an earlier saved Revision",
                ));
            }
            verify_delta(repo, &subject, earlier.occurrence)?;
            Some(earlier.occurrence)
        } else {
            None
        };
        let mut warnings = target_warnings(repo, &subject)?;
        let (old, rows) = task_history(repo, &key(subject.task), None)?;
        let finished: std::collections::BTreeSet<_> = rows
            .iter()
            .filter_map(|row| {
                matches!(row.payload, ReviewPayload::Vote { .. }).then_some(row.session)
            })
            .collect();
        let matching: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Start { .. })
                    && row.repository == subject.repository
                    && row.task == subject.task
                    && row.occurrence == subject.occurrence
                    && row.revision == subject.revision
                    && row.actor == Actor::Declared(actor.into())
                    && !finished.contains(&row.session)
            })
            .collect();
        if matching.len() > 1 {
            return Err(Error::repository("ambiguous open review sessions"));
        }
        if let Some(existing) = matching.first() {
            let ReviewPayload::Start {
                checkout,
                delta: existing_delta,
                ..
            } = existing.payload
            else {
                return Err(Error::repository("invalid review session"));
            };
            if existing_delta != delta {
                return Err(Error::preflight(
                    "an open review has a different comparison base",
                ));
            }
            let worktree = match checkout {
                None => None,
                Some(generation) => Some(
                    crate::task::checkout::local(
                        repo,
                        &format!("review-{}", subject.task_name),
                        &key(generation),
                    )
                    .ok_or_else(|| {
                        Error::preflight("review checkout is missing; inspect git worktree list")
                    })?
                    .to_string_lossy()
                    .into_owned(),
                ),
            };
            return Ok(Some(Started {
                revision: format!("{}/{}", subject.task_name, subject.number),
                session: key(existing.session),
                worktree,
                warnings,
            }));
        }
        let recorded: BTreeSet<String> = rows
            .iter()
            .filter_map(|row| match row.payload {
                ReviewPayload::Start { checkout, .. } => checkout.map(key),
                _ => None,
            })
            .chain([session_name.clone()])
            .collect();
        for path in crate::task::checkout::unrecorded_reviews(repo, &subject.task_name, &recorded)?
        {
            warnings.push(format!(
                "a review worktree without a session is at {}; inspect its files before running git worktree remove -- {}",
                path.display(),
                crate::oplog::undo_plan::shell_word(&path.to_string_lossy())
            ));
        }
        if !no_worktree && provisional.is_none() {
            provisional = Some(crate::task::checkout::Checkout::add(
                repo,
                &format!("review-{}", subject.task_name),
                &session_name,
                &subject.manifest.head.hex(),
            )?);
        }
        let event = ReviewEvent {
            id: session_id,
            session: session_id,
            repository: subject.repository,
            task: subject.task,
            occurrence: subject.occurrence,
            revision: subject.revision.clone(),
            actor: Actor::Declared(actor.into()),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: subject.number,
            payload: ReviewPayload::Start {
                head: subject.manifest.head,
                checkout: provisional.as_ref().map(|_| session_id),
                delta,
            },
        };
        if append_once(repo, old, rows.len() + 1, &event)? {
            let worktree = provisional.take().map(|checkout| checkout.path);
            return Ok(Some(Started {
                revision: format!("{}/{}", subject.task_name, subject.number),
                session: session_name.clone(),
                worktree,
                warnings,
            }));
        }
        Ok(None)
    });
    if let Some(checkout) = provisional {
        checkout.remove()?;
    }
    result
}

#[cfg(test)]
mod clear_tests {
    use super::blocks_clear;

    #[test]
    fn nits_and_information_do_not_remove_a_blocking_finding() {
        assert!(!blocks_clear([1, 2, 2, 2]));
        assert!(blocks_clear([1, 2, 3]));
    }
}
#[cfg(test)]
mod state_verify_tests {
    use super::*;

    fn repo() -> (
        tempfile::TempDir,
        gix::Repository,
        gix::ObjectId,
        gix::ObjectId,
        gix::ObjectId,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let repo = gix::init(dir.path()).unwrap();
        let config = repo.path().join("config");
        let mut contents = std::fs::read_to_string(&config).unwrap();
        contents.push_str("\n[user]\n\tname = Test\n\temail = test@example.invalid\n");
        std::fs::write(&config, contents).unwrap();
        drop(repo);
        let repo = crate::repo::open(dir.path()).unwrap();
        let old = gix::ObjectId::from_hex(b"1111111111111111111111111111111111111111").unwrap();
        let moved = gix::ObjectId::from_hex(b"2222222222222222222222222222222222222222").unwrap();
        let review = gix::ObjectId::from_hex(b"3333333333333333333333333333333333333333").unwrap();
        repo.reference(STATE, old, PreviousValue::MustNotExist, "fixture")
            .unwrap();
        (dir, repo, old, moved, review)
    }

    fn commit(repo: &gix::Repository, message: &str) -> gix::ObjectId {
        let signature = gix::actor::Signature {
            name: "Test".into(),
            email: "test@example.invalid".into(),
            time: gix::date::Time::now_utc(),
        };
        let mut time = Default::default();
        let actor = signature.to_ref(&mut time);
        repo.new_commit_as(
            actor,
            actor,
            message,
            repo.empty_tree().id,
            None::<gix::ObjectId>,
        )
        .unwrap()
        .id
    }

    fn address_event(state: Option<gix::ObjectId>) -> crate::task_storage::ReviewEvent {
        use crate::task_storage::{Actor, Id, Oid, ReviewEvent, ReviewPayload, RevisionRef};
        let id = Id([4; 13]);
        let to_oid = |oid: gix::ObjectId| Oid::Sha1(oid.as_slice().try_into().unwrap());
        ReviewEvent {
            id: Id([1; 13]),
            session: Id([2; 13]),
            repository: Id([3; 13]),
            task: id,
            occurrence: Id([5; 13]),
            revision: RevisionRef {
                task: id,
                digest: [6; 32],
            },
            actor: Actor::Declared("author".into()),
            recorded_at: 42,
            number: 1,
            payload: ReviewPayload::Address {
                finding: Id([7; 13]),
                fix_task: id,
                record: Oid::Sha1([8; 20]),
                state: state.map(to_oid),
            },
        }
    }

    #[test]
    fn reselected_event_refuses_an_ambiguous_prefix_and_keeps_parent_binding() {
        use crate::task_storage::{Actor, Id, ReviewPayload};
        let first = address_event(None);
        let mut second = first.clone();
        second.id.0[12] ^= 1;
        let first_id = key(first.id);
        assert_eq!(&first_id[..4], &key(second.id)[..4]);
        let rows = [first.clone(), second];
        let err = selected_event(&rows, &first_id[..4], "finding", |_| true).unwrap_err();
        assert!(err.to_string().contains("ambiguous"));
        let parent = selected_event(&rows, &first_id, "finding", |_| true).unwrap();
        assert_eq!(parent.id, first.id);
        let actor = Actor::Declared("reviewer".into());
        let event = followup_event(
            Id([9; 13]),
            parent,
            actor.clone(),
            ReviewPayload::Reply {
                finding: parent.id,
                text: "reply".into(),
            },
        );
        assert_eq!(event.actor, actor);
        assert_eq!(event.session, parent.session);
        assert_eq!(event.repository, parent.repository);
        assert_eq!(event.task, parent.task);
        assert_eq!(event.occurrence, parent.occurrence);
        assert_eq!(event.revision, parent.revision);
        assert_eq!(event.number, parent.number);
        assert!(
            matches!(event.payload, ReviewPayload::Reply { finding, .. } if finding == parent.id)
        );
    }

    fn loose_object_count(repo: &gix::Repository) -> usize {
        std::fs::read_dir(repo.common_dir().join("objects"))
            .unwrap()
            .filter_map(std::result::Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                name.len() == 2 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
            })
            .map(|entry| std::fs::read_dir(entry.path()).unwrap().count())
            .sum()
    }

    #[test]
    fn data_size_limit_refuses_append_without_losing_existing_history() {
        use crate::task_storage::{Id, Oid, ReviewPayload};
        let (_dir, repo, _, _, _) = repo();
        let mut first = address_event(None);
        first.session = first.id;
        first.payload = ReviewPayload::Start {
            head: Oid::Sha1([8; 20]),
            checkout: None,
            delta: None,
        };
        assert!(append_once(&repo, None, 1, &first).unwrap());
        let old = task_tip(&repo, &key(first.task)).unwrap().unwrap();
        let mut second = first.clone();
        second.id = Id([9; 13]);
        second.payload = ReviewPayload::Finding {
            classification: 1,
            text: "note".into(),
            file: None,
            line: None,
        };
        let limit = (Entry::ReviewEvent(first.clone()).bytes().unwrap().len()
            + Entry::ReviewEvent(second.clone()).bytes().unwrap().len()
            - 1) as u64;
        let objects = loose_object_count(&repo);
        let error = append_with_limit(&repo, Some(old), 2, &second, limit).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("existing history remains readable"),
            "{error}"
        );
        assert_eq!(task_tip(&repo, &key(first.task)).unwrap(), Some(old));
        assert_eq!(loose_object_count(&repo), objects);
        let tree = repo.find_commit(old).unwrap().tree().unwrap();
        let saved = blob(&tree, "events/00000000000000000001.cbor").unwrap();
        assert_eq!(
            Document::read(&saved).unwrap().entry().unwrap(),
            &Entry::ReviewEvent(first)
        );
    }

    #[test]
    fn publishing_an_address_without_state_evidence_is_refused() {
        let (_dir, repo, old, _, _) = repo();
        let state = commit(&repo, "state evidence");
        repo.reference(
            STATE,
            state,
            PreviousValue::MustExistAndMatch(old.into()),
            "fixture",
        )
        .unwrap();
        let review = commit(&repo, "prior review");
        repo.reference(
            review_ref(&key(Id([4; 13]))).as_str(),
            review,
            PreviousValue::MustNotExist,
            "fixture",
        )
        .unwrap();
        let objects = loose_object_count(&repo);
        assert!(append_once(&repo, Some(review), 2, &address_event(None)).is_err());
        assert_eq!(private_tip(&repo).unwrap(), Some(review));
        assert_eq!(loose_object_count(&repo), objects);
    }
    #[test]
    fn history_pins_subjects_and_approval_rejects_changed_subjects() {
        use crate::task_storage::{
            Actor, Id, Lifecycle, Manifest, Number, Occurrence, Oid, Origin, Provenance,
            Repository, ReviewEvent, ReviewPayload, Stream, Task,
        };
        let (_dir, repo, old, _, _) = repo();
        let base = commit(&repo, "base");
        let base_oid = Oid::Sha1(base.as_slice().try_into().unwrap());
        let repository = Id([11; 13]);
        let stream = Id([12; 13]);
        let task = Id([13; 13]);
        let occurrence = Id([14; 13]);
        let session = Id([15; 13]);
        let manifest = Manifest {
            repository,
            task,
            base: base_oid,
            head: base_oid,
            records: vec![],
            dependencies: vec![],
            target: stream,
            authorship: vec![],
            origin: Origin::Native,
        };
        let revision = manifest.revision().unwrap();
        let digest: String = revision.digest.iter().map(|b| format!("{b:02x}")).collect();
        let occurrence_record = Occurrence {
            id: occurrence,
            task,
            revision: revision.clone(),
            previous: None,
            provenance: Provenance {
                kind: 1,
                evidence: Id([16; 13]),
            },
            saved_at: Some(1),
            saved_by: Some(Actor::Declared("author".into())),
        };
        let task_name = key(task);
        let mut edit = repo.empty_tree().edit().unwrap();
        let mut put = |path: &str, data: &[u8]| {
            edit.upsert(path, EntryKind::Blob, repo.write_blob(data).unwrap())
                .unwrap();
        };
        put("layout.cbor", LAYOUT);
        put(
            "repository.cbor",
            &Entry::Repository(Repository {
                id: repository,
                default_stream: Some(stream),
            })
            .bytes()
            .unwrap(),
        );
        put(
            &format!("streams/{}/{}.cbor", &key(stream)[..2], key(stream)),
            &Entry::Stream(Stream {
                id: stream,
                name: "main".into(),
                branch: "refs/heads/main".into(),
            })
            .bytes()
            .unwrap(),
        );
        put(
            &format!("tasks/{}/{}.cbor", &task_name[..2], task_name),
            &Entry::Task(Task {
                id: task,
                title: "test".into(),
                lifecycle: Lifecycle::Open,
                target: stream,
                items: vec![],
                base: Some(base_oid),
                records: Some(vec![]),
                predecessor: None,
            })
            .bytes()
            .unwrap(),
        );
        put(
            &format!("revisions/{task_name}/numbers/1.cbor"),
            &Entry::Number(Number {
                task,
                number: 1,
                occurrence,
            })
            .bytes()
            .unwrap(),
        );
        put(
            &format!("revisions/{task_name}/occurrences/{}.cbor", key(occurrence)),
            &Entry::Occurrence(occurrence_record).bytes().unwrap(),
        );
        put(
            &format!("revisions/{task_name}/manifests/{digest}.cbor"),
            &Entry::Manifest(manifest).bytes().unwrap(),
        );
        let tree = edit.write().unwrap();
        let state = repo
            .new_commit("fixture State", tree, None::<gix::ObjectId>)
            .unwrap()
            .id;
        repo.reference(
            STATE,
            state,
            PreviousValue::MustExistAndMatch(old.into()),
            "fixture",
        )
        .unwrap();
        for (requested_occurrence, requested_head) in [
            (key(Id([19; 13])), base.to_string()),
            (
                key(occurrence),
                "1111111111111111111111111111111111111111".into(),
            ),
        ] {
            let request = super::super::land::Request {
                task: task_name.clone(),
                revision: 1,
                occurrence: requested_occurrence,
                head: requested_head,
            };
            let error = approval(&repo, &request).unwrap_err();
            assert!(
                error.contains("the saved Revision changed while landing"),
                "{error}"
            );
        }
        let event = ReviewEvent {
            id: session,
            session,
            repository,
            task,
            occurrence,
            revision,
            actor: Actor::Declared("reviewer".into()),
            recorded_at: 1,
            number: 1,
            payload: ReviewPayload::Start {
                head: base_oid,
                checkout: None,
                delta: None,
            },
        };
        assert!(append_once(&repo, None, 1, &event).unwrap());
        let tip = private_tip(&repo).unwrap();
        assert_eq!(history(&repo, tip).unwrap().len(), 1);
        let unrelated = commit(&repo, "different State");
        repo.reference(
            STATE,
            unrelated,
            PreviousValue::MustExistAndMatch(state.into()),
            "moved",
        )
        .unwrap();
        let objects = loose_object_count(&repo);
        assert!(history(&repo, tip).is_err());
        let pinned = history_at(&repo, tip, state).unwrap();
        assert_eq!(pinned, vec![event.clone()]);
        assert_eq!(snapshot(&repo).unwrap(), Some(unrelated));
        assert_eq!(loose_object_count(&repo), objects);

        repo.reference(
            STATE,
            state,
            PreviousValue::MustExistAndMatch(unrelated.into()),
            "restore fixture",
        )
        .unwrap();
        let mut finding = event;
        finding.id = Id([17; 13]);
        finding.payload = ReviewPayload::Finding {
            classification: 3,
            text: "Fix this".into(),
            file: None,
            line: None,
        };
        assert!(append_once(&repo, tip, 2, &finding).unwrap());
        let review_before = private_tip(&repo).unwrap();
        let state_tree = repo.find_commit(state).unwrap().tree_id().unwrap().detach();
        let moved = repo
            .new_commit("concurrent State", state_tree, Some(state))
            .unwrap()
            .id;
        let objects = loose_object_count(&repo);
        let result = address_with_evidence(
            &repo,
            _dir.path(),
            "author",
            &key(finding.id),
            "HEAD",
            None,
            |repo, _, _, _| {
                repo.reference(
                    STATE,
                    moved,
                    PreviousValue::MustExistAndMatch(state.into()),
                    "other writer",
                )
                .map_err(failure)?;
                Ok(AddressEvidence {
                    state: moved,
                    task,
                    predecessor: None,
                    record: base_oid,
                })
            },
        );
        let error = match result {
            Ok(_) => panic!("a moved State was accepted"),
            Err(error) => error,
        };
        assert!(error.to_string().contains("state moved"), "{error}");
        assert_eq!(snapshot(&repo).unwrap(), Some(moved));
        assert_eq!(private_tip(&repo).unwrap(), review_before);
        assert_eq!(loose_object_count(&repo), objects);
    }
}
