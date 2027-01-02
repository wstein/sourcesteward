//! Private review subjects are resolved only from an immutable saved occurrence.
use super::*;
use crate::task_storage::{Actor, Manifest, Number, Occurrence, Oid, RevisionRef, Task};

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
    let newer_work =
        *base != Some(manifest.base) || records.as_deref() != Some(manifest.records.as_slice());
    let newer_saved = if let Some(next) = number.checked_add(1) {
        tree.lookup_entry_by_path(format!("revisions/{task_name}/numbers/{next}.cbor"))
            .map_err(failure)?
            .is_some()
    } else {
        false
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
        let reference = reference.map_err(failure)?;
        let name = reference.name().as_bstr().to_string();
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
    while let Some(id) = pending.pop() {
        if !seen.insert(id) {
            continue;
        }
        if seen.len() > 1_000_000 {
            return Err(Error::repository(
                "cannot verify private review isolation: object limit",
            ));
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
        if metadata_bytes > 512 * 1024 * 1024 {
            return Err(Error::repository(
                "cannot verify private review isolation: size limit",
            ));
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
            if reviews.len() > 1_000_000 {
                return Err(Error::repository("cannot verify private review isolation"));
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
        if states_seen.len() > 1_000_000 || reviews.contains(&id) {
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
        let mut unreadable = None;
        for (task, tip) in &before {
            let result = if tip.is_some() {
                task_history_at(repo, task, *tip, None)
            } else {
                Err(Error::repository("unreadable Task review ref"))
            };
            let rows = match result {
                Ok(rows) => rows,
                Err(error) => {
                    unreadable = Some(format!(
                        "cannot inspect Task {task}: {error}; select a Revision"
                    ));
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
        if let Some(error) = unreadable {
            return Err(Error::repository(error));
        }
        return match tasks.as_slice() {
            [task] => Ok(task.clone()),
            [] => Err(Error::preflight("start a review session first")),
            _ => Err(Error::preflight(
                "multiple review sessions match; select a Revision",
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
    let mut withdrawn = BTreeSet::new();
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
            }
            crate::task_storage::ReviewPayload::Confirmation { .. } => {
                return Err(Error::repository("cannot verify finding confirmation"));
            }
        }
    }
    Ok(rows)
}

fn lock_review_state(
    repo: &gix::Repository,
    expected_state: gix::ObjectId,
) -> Result<gix::lock::Marker> {
    let common = repo.refs.common_dir_resolved();
    let mut state_path = common.to_owned();
    if let Some(namespace) = &repo.refs.namespace {
        state_path.push(namespace.to_path().map_err(failure)?);
    }
    state_path.push(STATE);
    let lock =
        gix::lock::acquire::Fail::AfterDurationWithBackoff(std::time::Duration::from_millis(500));
    // gix releases a no-op ref update's lock during prepare; hold the normal
    // State lock until the Review ref has been published instead.
    let state_lock = gix::lock::Marker::acquire_to_hold_resource(
        state_path,
        lock,
        Some(common.join("refs")),
        repo.refs.shared_repository_permissions,
    )
    .map_err(failure)?;
    if repo.refs.packed_refs_path().try_exists().map_err(failure)? {
        repo.refs.force_refresh_packed_buffer().map_err(failure)?;
    }
    if snapshot(repo).map_err(failure)? != Some(expected_state) {
        return Err(Error::preflight("Task state moved before the review event"));
    }
    Ok(state_lock)
}

fn prepare_review_refs<'a>(
    repo: &'a gix::Repository,
    state_lock: gix::lock::Marker,
    task: &str,
    old_review: Option<gix::ObjectId>,
    next_review: gix::ObjectId,
) -> Result<impl FnOnce() -> Result<()> + 'a> {
    use gix::refs::transaction::{Change, LogChange, RefEdit, RefLog};
    use gix::refs::Target;

    let lock =
        gix::lock::acquire::Fail::AfterDurationWithBackoff(std::time::Duration::from_millis(500));
    let expected = old_review.map_or(PreviousValue::MustNotExist, |id| {
        PreviousValue::MustExistAndMatch(Target::Object(id))
    });
    let update_review = RefEdit {
        name: review_ref(task).as_str().try_into().map_err(failure)?,
        deref: false,
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: false,
                message: "Record private review event".into(),
            },
            expected,
            new: Target::Object(next_review),
        },
    };
    let committer = repo.committer().transpose().map_err(failure)?;
    let transaction = repo
        .refs
        .transaction()
        .prepare(vec![update_review], lock, lock)
        .map_err(failure)?;
    Ok(move || {
        let result = transaction.commit(committer).map(|_| ()).map_err(failure);
        drop(state_lock);
        result
    })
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
    let state = match &event.payload {
        crate::task_storage::ReviewPayload::Address {
            state: Some(state), ..
        } => {
            if old.is_none() {
                return Err(Error::preflight("an address needs an existing finding"));
            }
            Some(gix::ObjectId::from_hex(state.hex().as_bytes()).map_err(failure)?)
        }
        crate::task_storage::ReviewPayload::Address { state: None, .. } => {
            return Err(Error::preflight("an address needs a verified Task state"));
        }
        _ => None,
    };
    let state_lock = state
        .map(|state| lock_review_state(repo, state))
        .transpose()?;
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
    let parents: Vec<_> = old.into_iter().chain(state).collect();
    let commit = repo
        .new_commit_as(
            actor,
            actor,
            "Record private review event",
            edit.write().map_err(failure)?,
            parents,
        )
        .map_err(failure)?;
    if let Some(state_lock) = state_lock {
        match prepare_review_refs(repo, state_lock, &task, old, commit.id) {
            Ok(commit) => {
                commit()?;
                Ok(true)
            }
            Err(_) if task_tip(repo, &task)? != old => Ok(false),
            Err(error) => Err(error),
        }
    } else {
        let expected = old.map_or(PreviousValue::MustNotExist, |id| {
            PreviousValue::MustExistAndMatch(id.into())
        });
        match repo.reference(
            refname.as_str(),
            commit.id,
            expected,
            "Record private review event",
        ) {
            Ok(_) => Ok(true),
            Err(_) if task_tip(repo, &task)? != old => Ok(false),
            Err(error) => Err(failure(error)),
        }
    }
}

/// Read the Task's private history only after verifying every referenced saved subject.
pub(crate) fn read_history(repo: &gix::Repository, reference: &str) -> Result<serde_json::Value> {
    use crate::task_storage::ReviewPayload;
    use serde_json::json;
    let selected = subject(repo, reference)?;
    let (_, rows) = task_history(repo, &key(selected.task), None)?;
    let mut subjects = std::collections::BTreeMap::new();
    let mut events = Vec::new();
    for event in rows
        .iter()
        .filter(|row| row.task == selected.task && row.repository == selected.repository)
    {
        if !subjects.contains_key(&event.number) {
            let reference = format!("{}/{}", selected.task_name, event.number);
            subjects.insert(event.number, subject(repo, &reference)?);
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
                json!({"kind":"finding", "classification":classification, "text":text, "file":file, "line":line})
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
                independent,
            } => json!({"kind":"vote", "value":value, "reason":reason, "independent":independent}),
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
            } => {
                json!({"kind":"confirmation", "finding":key(*finding), "address":key(*address), "record":record.hex()})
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

fn blocks_clear(classifications: impl IntoIterator<Item = u64>, nit_limit: Option<usize>) -> bool {
    let mut nits = 0usize;
    for classification in classifications {
        match classification {
            3 => return true,
            2 => {
                nits += 1;
                if nit_limit.is_some_and(|limit| nits > limit) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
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

fn independence_warning(value: i64, independent: Option<bool>) -> Option<&'static str> {
    (value == 2 && independent.is_none()).then_some(
        "authorship history is incomplete; independence is unknown, so this vote is informational and does not grant CLEAR",
    )
}

/// Append a vote with unknown independence until authorship can be established.
pub(crate) fn finish(
    repo: &gix::Repository,
    actor: &str,
    value: i64,
    reason: &str,
    revision: Option<&str>,
    session: Option<&str>,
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
    let id = random_id().map_err(failure)?;
    let mut pinned_session = None;
    let mut pinned_task: Option<String> = None;
    append(|| {
        let task = match &pinned_task {
            Some(task) => task.clone(),
            None => find_session_task(repo, actor, revision, session, Some((value, reason)))?,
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
                independent,
            } = vote.payload
            else {
                continue;
            };
            if vote.actor != Actor::Declared(actor.into())
                || saved_value != value
                || saved_reason != reason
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
                pending.push((vote, start, independent));
            }
        }
        match pending.as_slice() {
            [(vote, start, independent)] => {
                let reference = format!("{}/{}", key(start.task), start.number);
                let saved = subject(repo, &reference)?;
                let mut warnings = target_warnings(repo, &saved)?;
                if let Some(warning) = independence_warning(value, *independent) {
                    warnings.push(warning.into());
                }
                if let Some(warning) = release_review_checkout(repo, start) {
                    warnings.push(warning);
                }
                return Ok(Some(Vote {
                    id: key(vote.id),
                    revision: reference,
                    value,
                    independent: *independent,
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
                    "multiple review sessions match; select a Revision",
                ))
            }
        };
        pinned_session = Some(start.session);
        pinned_task = Some(task);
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
        let mut warnings = target_warnings(repo, &subject)?;
        if value == 2 {
            let withdrawn: std::collections::BTreeSet<_> = rows
                .iter()
                .filter_map(|row| match row.payload {
                    ReviewPayload::WithdrawFinding { finding, .. } => Some(finding),
                    _ => None,
                })
                .collect();
            let classifications = rows.iter().filter_map(|row| {
                if row.repository != start.repository
                    || row.task != start.task
                    || row.number > start.number
                    || withdrawn.contains(&row.id)
                {
                    return None;
                }
                match row.payload {
                    ReviewPayload::Finding { classification, .. } => Some(classification),
                    _ => None,
                }
            });
            if blocks_clear(classifications, None) {
                return Err(Error::preflight("an open blocking finding prevents CLEAR"));
            }
        }
        let independent = None;
        if let Some(warning) = independence_warning(value, independent) {
            warnings.push(warning.into());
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
                independent,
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
    use crate::task_storage::{ReviewEvent, ReviewPayload};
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
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Vote { .. }) && key(row.id).starts_with(target)
            })
            .collect();
        let parent = match matches.as_slice() {
            [parent] => *parent,
            [] => return Err(Error::preflight("no vote matches that ID")),
            _ => return Err(Error::preflight("vote ID is ambiguous")),
        };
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
        let event = ReviewEvent {
            id,
            session: parent.session,
            repository: parent.repository,
            task: parent.task,
            occurrence: parent.occurrence,
            revision: parent.revision.clone(),
            actor: parent.actor.clone(),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: parent.number,
            payload: ReviewPayload::WithdrawVote {
                vote: parent.id,
                reason: reason.into(),
            },
        };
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

pub(crate) fn withdraw_finding(
    repo: &gix::Repository,
    actor: &str,
    target: &str,
    reason: &str,
    scope: Option<&str>,
) -> Result<Reply> {
    use crate::task_storage::{ReviewEvent, ReviewPayload};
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
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Finding { .. })
                    && key(row.id).starts_with(target)
            })
            .collect();
        let parent = match matches.as_slice() {
            [parent] => *parent,
            [] => return Err(Error::preflight("no finding matches that ID")),
            _ => return Err(Error::preflight("finding ID is ambiguous")),
        };
        if parent.actor != Actor::Declared(actor.into()) {
            return Err(Error::preflight(
                "only the finder may withdraw this finding",
            ));
        }
        if rows.iter().any(|row| matches!(row.payload, ReviewPayload::WithdrawFinding { finding, .. } if finding == parent.id)) {
            return Err(Error::preflight("finding is already withdrawn"));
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
        let event = ReviewEvent {
            id,
            session: parent.session,
            repository: parent.repository,
            task: parent.task,
            occurrence: parent.occurrence,
            revision: parent.revision.clone(),
            actor: parent.actor.clone(),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: parent.number,
            payload: ReviewPayload::WithdrawFinding {
                finding: parent.id,
                reason: reason.into(),
            },
        };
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
                matching.push((id.to_owned(), task.id, task.predecessor.clone()));
            }
        }
    }
    let (name, task, predecessor) = match matching.as_slice() {
        [entry] => entry.clone(),
        [] => return Err(Error::preflight("no finished Task contains that Record")),
        _ => {
            return Err(Error::preflight(
                "Record belongs to multiple Tasks; cannot select an address",
            ))
        }
    };
    save::read_finished(repo, &tree, state, &name, Some(actor))?;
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
    use crate::task_storage::{ReviewEvent, ReviewPayload};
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
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Finding { .. })
                    && key(row.id).starts_with(target)
            })
            .collect();
        let parent = match matches.as_slice() {
            [parent] => *parent,
            [] => return Err(Error::preflight("no finding matches that ID")),
            _ => return Err(Error::preflight("finding ID is ambiguous")),
        };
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
        let event = ReviewEvent {
            id,
            session: parent.session,
            repository: parent.repository,
            task: parent.task,
            occurrence: parent.occurrence,
            revision: parent.revision.clone(),
            actor: Actor::Declared(actor.into()),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: parent.number,
            payload: ReviewPayload::Address {
                finding: parent.id,
                fix_task,
                record: oid,
                state: Some(state_oid),
            },
        };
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
    use crate::task_storage::{ReviewEvent, ReviewPayload};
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
        let matches: Vec<_> = rows
            .iter()
            .filter(|row| {
                matches!(row.payload, ReviewPayload::Finding { .. })
                    && key(row.id).starts_with(target)
            })
            .collect();
        let parent = match matches.as_slice() {
            [parent] => *parent,
            [] => return Err(Error::preflight("no finding matches that ID")),
            _ => return Err(Error::preflight("finding ID is ambiguous")),
        };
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
        let event = ReviewEvent {
            id,
            session: parent.session,
            repository: parent.repository,
            task: parent.task,
            occurrence: parent.occurrence,
            revision: parent.revision.clone(),
            actor: Actor::Declared(actor.into()),
            recorded_at: gix::date::Time::now_local_or_utc().seconds,
            number: parent.number,
            payload: ReviewPayload::Reply {
                finding: parent.id,
                text: text.into(),
            },
        };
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
            None => find_session_task(repo, actor, revision, session, None)?,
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
                    "multiple review sessions match; select a Revision",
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
        let warnings = target_warnings(repo, &subject)?;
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
mod clear_limit_tests {
    use super::blocks_clear;

    #[test]
    fn v06a_limit_is_inclusive() {
        assert!(!blocks_clear([2, 2], Some(2)));
    }

    #[test]
    fn v06b_info_is_not_a_nit() {
        assert!(!blocks_clear([1], Some(0)));
    }

    #[test]
    fn v06c_above_limit_refuses_clear() {
        assert!(blocks_clear([2, 2, 2], Some(2)));
    }

    #[test]
    fn absent_limit_does_not_remove_blocking_finding() {
        assert!(!blocks_clear([2, 2, 2], None));
        assert!(blocks_clear([3], None));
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

    #[test]
    fn guarded_review_ref_locks_state_until_publish_without_changing_it() {
        let (_dir, repo, old, moved, next) = repo();
        let log = repo.common_dir().join("logs/refs/stw/v2/state");
        let before = std::fs::read(&log).ok();
        let state_lock = lock_review_state(&repo, old).unwrap();
        let publish =
            prepare_review_refs(&repo, state_lock, &key(Id([4; 13])), None, next).unwrap();
        let competing = repo.reference(
            STATE,
            moved,
            PreviousValue::MustExistAndMatch(old.into()),
            "competing change",
        );
        assert!(
            competing.is_err(),
            "State writer unexpectedly passed the held lock"
        );
        publish().unwrap();
        assert_eq!(snapshot(&repo).unwrap(), Some(old));
        assert_eq!(private_tip(&repo).unwrap(), Some(next));
        assert_eq!(std::fs::read(&log).ok(), before);
        repo.reference(
            STATE,
            moved,
            PreviousValue::MustExistAndMatch(old.into()),
            "after publish",
        )
        .unwrap();
    }

    #[test]
    fn guarded_review_ref_refuses_an_already_moved_state_without_writes() {
        let (_dir, repo, old, moved, _next) = repo();
        repo.reference(
            STATE,
            moved,
            PreviousValue::MustExistAndMatch(old.into()),
            "competing change",
        )
        .unwrap();
        assert!(lock_review_state(&repo, old).is_err());
        assert_eq!(snapshot(&repo).unwrap(), Some(moved));
        assert_eq!(private_tip(&repo).unwrap(), None);
    }
    #[cfg(unix)]
    #[test]
    fn guarded_review_keeps_state_locked_until_review_ref_is_visible() {
        use std::sync::mpsc;
        use std::time::{Duration, Instant};
        let (dir, repo, old, moved, next) = repo();
        let log = repo
            .common_dir()
            .join(format!("logs/{}", review_ref(&key(Id([4; 13])))));
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        rustix::fs::mkfifoat(
            rustix::fs::CWD,
            &log,
            rustix::fs::Mode::RUSR | rustix::fs::Mode::WUSR,
        )
        .unwrap();
        let path = dir.path().to_owned();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (go_tx, go_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let worker = std::thread::spawn(move || {
            let mut repo = crate::repo::open(&path).unwrap();
            repo.refs.write_reflog = gix::refs::store::WriteReflog::Always;
            let state_lock = lock_review_state(&repo, old).unwrap();
            let publish =
                prepare_review_refs(&repo, state_lock, &key(Id([4; 13])), None, next).unwrap();
            ready_tx.send(()).unwrap();
            go_rx.recv().unwrap();
            let result = publish();
            let _ = done_tx.send(result.map_err(|error| error.to_string()));
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let state_lock = repo.common_dir().join("refs/stw/v2/state.lock");
        assert!(state_lock.exists());
        go_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut released_early = false;
        while Instant::now() < deadline {
            if !state_lock.exists() && private_tip(&repo).unwrap().is_none() {
                released_early = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        // Always open a nonblocking reader before asserting, so a failed assertion cannot strand the writer.
        let reader = rustix::fs::openat(
            rustix::fs::CWD,
            &log,
            rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK,
            rustix::fs::Mode::empty(),
        )
        .unwrap();
        let done = done_rx.recv_timeout(Duration::from_secs(5));
        drop(reader);
        assert!(
            !released_early,
            "State unlocked before the private Review ref was published"
        );
        done.unwrap().unwrap();
        worker.join().unwrap();
        assert_eq!(snapshot(&repo).unwrap(), Some(old));
        assert_eq!(private_tip(&repo).unwrap(), Some(next));
        repo.reference(
            STATE,
            moved,
            PreviousValue::MustExistAndMatch(old.into()),
            "after publish",
        )
        .unwrap();
    }
    #[test]
    fn guarded_review_ref_refreshes_an_atomically_replaced_packed_state() {
        let (_dir, repo, old, moved, _next) = repo();
        let packed = repo.refs.packed_refs_path();
        let state_path = repo.refs.common_dir_resolved().join(STATE);
        std::fs::write(
            &packed,
            format!("# pack-refs with: sorted\n{old} {STATE}\n"),
        )
        .unwrap();
        std::fs::remove_file(state_path).unwrap();
        assert_eq!(snapshot(&repo).unwrap(), Some(old));
        let modified = std::fs::metadata(&packed).unwrap().modified().unwrap();
        let replacement = packed.with_extension("replacement");
        std::fs::write(
            &replacement,
            format!("# pack-refs with: sorted\n{moved} {STATE}\n"),
        )
        .unwrap();
        std::fs::File::options()
            .write(true)
            .open(&replacement)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(modified))
            .unwrap();
        std::fs::rename(&replacement, &packed).unwrap();
        assert!(lock_review_state(&repo, old).is_err());
        assert_eq!(snapshot(&repo).unwrap(), Some(moved));
        assert_eq!(private_tip(&repo).unwrap(), None);
    }

    #[test]
    fn guarded_review_ref_locks_the_namespaced_state_without_touching_other_refs() {
        let (_dir, mut repo, old, moved, next) = repo();
        let namespace = gix::refs::namespace::expand("isolated").unwrap();
        repo.refs.namespace = Some(namespace.clone());
        repo.reference(STATE, old, PreviousValue::MustNotExist, "fixture")
            .unwrap();
        let state_lock = lock_review_state(&repo, old).unwrap();
        let publish =
            prepare_review_refs(&repo, state_lock, &key(Id([4; 13])), None, next).unwrap();
        assert!(repo
            .reference(
                STATE,
                moved,
                PreviousValue::MustExistAndMatch(old.into()),
                "competing change"
            )
            .is_err());
        publish().unwrap();
        assert_eq!(snapshot(&repo).unwrap(), Some(old));
        assert_eq!(private_tip(&repo).unwrap(), Some(next));
        repo.refs.namespace = None;
        assert_eq!(snapshot(&repo).unwrap(), Some(old));
        assert_eq!(private_tip(&repo).unwrap(), None);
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
    fn publishing_an_address_pins_its_exact_state_as_second_parent() {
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
        assert!(append_once(&repo, Some(review), 2, &address_event(Some(state))).unwrap());
        let tip = private_tip(&repo).unwrap().unwrap();
        let parents: Vec<_> = repo
            .find_commit(tip)
            .unwrap()
            .parent_ids()
            .map(|id| id.detach())
            .collect();
        assert_eq!(parents, [review, state]);
        assert_eq!(snapshot(&repo).unwrap(), Some(state));
    }

    #[test]
    fn publishing_an_address_never_replaces_its_stale_state_with_the_current_one() {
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
        let moved = commit(&repo, "new state");
        repo.reference(
            STATE,
            moved,
            PreviousValue::MustExistAndMatch(state.into()),
            "fixture",
        )
        .unwrap();
        let objects = loose_object_count(&repo);
        assert!(!matches!(
            append_once(&repo, Some(review), 2, &address_event(Some(state))),
            Ok(true)
        ));
        assert_eq!(private_tip(&repo).unwrap(), Some(review));
        assert_eq!(snapshot(&repo).unwrap(), Some(moved));
        assert_eq!(loose_object_count(&repo), objects);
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
    fn history_reads_all_subjects_from_its_pinned_state() {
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
