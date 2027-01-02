//! Save a finished Task without changing the saved Git records.
use super::*;
use crate::task::revision::{self, Choice, Saved};
use crate::task_storage::{Actor, Manifest, Number, Occurrence, Origin, Provenance, Task};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Finish {
    pub version: u64,
    pub task: String,
    pub actor: String,
    pub generation: String,
    pub base: String,
    pub head: String,
    pub records: Vec<String>,
    pub evidence: [u8; 13],
    pub at: i64,
    pub no_change: bool,
}

#[derive(Serialize, Deserialize)]
struct Pointer {
    version: u64,
    evidence: [u8; 13],
}

pub(crate) fn finish_writes(finish: &Finish) -> Result<[(String, Vec<u8>); 2]> {
    let prefix = format!("finished/{}", finish.task);
    Ok([
        (
            format!("{prefix}/events/{}.json", key(Id(finish.evidence))),
            serde_json::to_vec(finish).map_err(failure)?,
        ),
        (
            format!("{prefix}/current.json"),
            serde_json::to_vec(&Pointer {
                version: 1,
                evidence: finish.evidence,
            })
            .map_err(failure)?,
        ),
    ])
}

/// Publish the finished Task, evidence, and claim removal as one State transition.
pub(super) fn publish_finish(
    repo: &gix::Repository,
    old: gix::ObjectId,
    tree: &gix::Tree<'_>,
    task_path: &str,
    task_bytes: Vec<u8>,
    finish: &Finish,
    head: gix::ObjectId,
) -> Result<bool> {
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
        task_path,
        EntryKind::Blob,
        repo.write_blob(task_bytes).map_err(failure)?,
    )
    .map_err(failure)?;
    let writes = finish_writes(finish)?;
    if tree
        .lookup_entry_by_path(writes[0].0.as_str())
        .map_err(refusal)?
        .is_some()
    {
        return Err(Error::preflight("finish evidence already exists"));
    }
    for (path, bytes) in writes {
        edit.upsert(
            path.as_str(),
            EntryKind::Blob,
            repo.write_blob(bytes).map_err(failure)?,
        )
        .map_err(failure)?;
    }
    edit.remove(format!("claims/{}.json", finish.task).as_str())
        .map_err(failure)?;
    let message = format!("Finish Task {}", finish.task);
    // The existing metadata tip remains first so history readers follow it.
    let updated = repo
        .new_commit_as(
            actor,
            actor,
            &message,
            edit.write().map_err(failure)?,
            [old, head],
        )
        .map_err(failure)?;
    match repo.reference(
        STATE,
        updated.id,
        PreviousValue::MustExistAndMatch(old.into()),
        message.as_str(),
    ) {
        Ok(_) => Ok(true),
        Err(_)
            if snapshot(repo).map_err(failure)? != Some(old)
                || repo.common_dir().join(format!("{STATE}.lock")).exists() =>
        {
            Ok(false)
        }
        Err(error) => Err(failure(error)),
    }
}

#[derive(Serialize, Deserialize)]
struct Latest {
    version: u64,
    number: u64,
}

pub(super) fn path_id(id: &str) -> Result<()> {
    if id.len() != 21
        || !id
            .bytes()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
    {
        return Err(Error::preflight("expected a full Task ID"));
    }
    Ok(())
}

pub(super) fn last_saved(tree: &gix::Tree<'_>, id: &str, task: Id) -> Result<Option<Saved>> {
    let prefix = format!("revisions/{id}");
    let latest_path = format!("{prefix}/latest.json");
    if tree
        .lookup_entry_by_path(latest_path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        if tree
            .lookup_entry_by_path(prefix.as_str())
            .map_err(refusal)?
            .is_some()
        {
            return Err(Error::preflight("incomplete revision index"));
        }
        return Ok(None);
    }
    let latest: Latest =
        serde_json::from_slice(&blob(tree, &latest_path).map_err(refusal)?).map_err(refusal)?;
    if latest.version != 1 || latest.number == 0 {
        return Err(Error::preflight("unsupported revision index"));
    }
    let number_data =
        blob(tree, &format!("{prefix}/numbers/{}.cbor", latest.number)).map_err(refusal)?;
    let number_doc = Document::read(&number_data).map_err(refusal)?;
    let Entry::Number(number) = number_doc.entry().map_err(refusal)? else {
        return Err(Error::preflight("invalid revision number"));
    };
    if number.task != task || number.number != latest.number {
        return Err(Error::preflight("revision number does not match Task"));
    }
    let occurrence_data = blob(
        tree,
        &format!("{prefix}/occurrences/{}.cbor", key(number.occurrence)),
    )
    .map_err(refusal)?;
    let occurrence_doc = Document::read(&occurrence_data).map_err(refusal)?;
    let Entry::Occurrence(occurrence) = occurrence_doc.entry().map_err(refusal)? else {
        return Err(Error::preflight("invalid revision occurrence"));
    };
    if occurrence.id != number.occurrence || occurrence.task != task {
        return Err(Error::preflight("occurrence does not match Task"));
    }
    let digest = occurrence.revision.digest;
    let digest_hex = digest
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect::<String>();
    let manifest = blob(tree, &format!("{prefix}/manifests/{digest_hex}.cbor")).map_err(refusal)?;
    occurrence.check_manifest(&manifest).map_err(refusal)?;
    Ok(Some(Saved {
        number: latest.number,
        occurrence: occurrence.id,
        digest,
    }))
}

/// A reopened Task can finish unchanged only if its current manifest is the saved one.
pub(super) fn unchanged(tree: &gix::Tree<'_>, id: &str, task: &Task) -> Result<bool> {
    let base = task
        .base
        .ok_or_else(|| Error::preflight("missing Task base"))?;
    let records = task
        .records
        .clone()
        .ok_or_else(|| Error::preflight("missing Task Records"))?;
    let saved = last_saved(tree, id, task.id)?;
    if records.is_empty() {
        return Ok(saved.is_none());
    }
    let Some(saved) = saved else {
        return Ok(false);
    };
    let head = records.last().copied().unwrap_or(base);
    let manifest = Manifest {
        repository: registered(tree).map_err(refusal)?.repository,
        task: task.id,
        base,
        head,
        records,
        dependencies: vec![],
        target: task.target,
        authorship: vec![],
        origin: Origin::Native,
    };
    Ok(manifest.revision().map_err(refusal)?.digest == saved.digest)
}

pub(super) struct FinishedEvidence {
    task: crate::task_storage::Task,
    pub(super) finish: Finish,
    pub(super) manifest: Option<Manifest>,
    pub(super) current: Option<Saved>,
    pub(super) original: (Vec<u8>, Vec<u8>, Vec<u8>),
}

/// The immutable finished state is authoritative for both save and retry.
pub(super) fn read_finished(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    state: gix::ObjectId,
    id: &str,
    actor: Option<&str>,
) -> Result<FinishedEvidence> {
    let protected = |head| crate::repo::is_ancestor(repo, head, state).map_err(refusal);
    check_finished(repo, tree, &protected, id, actor)
}

fn check_finished(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    protected: &dyn Fn(gix::ObjectId) -> Result<bool>,
    id: &str,
    actor: Option<&str>,
) -> Result<FinishedEvidence> {
    let task_path = format!("tasks/{}/{id}.cbor", &id[..2]);
    let task_data = blob(tree, &task_path).map_err(refusal)?;
    let document = Document::read(&task_data).map_err(refusal)?;
    let Entry::Task(task) = document.entry().map_err(refusal)? else {
        return Err(Error::preflight("invalid Task"));
    };
    if key(task.id) != id {
        return Err(Error::preflight("Task identity mismatch"));
    }
    if task.lifecycle == crate::task_storage::Lifecycle::Abandoned {
        return Err(Error::preflight(format!(
            "Task {id} is abandoned; to go on with it run stw task reopen {id}"
        )));
    }
    if task.lifecycle != crate::task_storage::Lifecycle::Open {
        return Err(Error::preflight("expected a finished, unlanded Task"));
    }
    if tree
        .lookup_entry_by_path(format!("claims/{id}.json").as_str())
        .map_err(refusal)?
        .is_some()
    {
        return Err(Error::preflight("finish the active Task before saving"));
    }
    let pointer_data = blob(tree, &format!("finished/{id}/current.json"))
        .map_err(|_| Error::preflight("finish the Task before saving"))?;
    let pointer: Pointer = serde_json::from_slice(&pointer_data).map_err(refusal)?;
    if pointer.version != 1 {
        return Err(Error::preflight("unsupported finish pointer"));
    }
    let finish_path = format!("finished/{id}/events/{}.json", key(Id(pointer.evidence)));
    let finish_data = blob(tree, &finish_path).map_err(refusal)?;
    let finish: Finish = serde_json::from_slice(&finish_data).map_err(refusal)?;
    let base = task
        .base
        .ok_or_else(|| Error::preflight("missing Task base"))?;
    let records = task
        .records
        .as_ref()
        .ok_or_else(|| Error::preflight("missing Task Records"))?;
    let head = records.last().copied().unwrap_or(base);
    if finish.version != 1
        || finish.task != id
        || finish.actor.is_empty()
        || actor.is_some_and(|actor| finish.actor != actor)
        || finish.generation.is_empty()
        || finish.evidence != pointer.evidence
        || finish.base != base.hex()
        || finish.head != head.hex()
        || finish.records != records.iter().map(|r| r.hex()).collect::<Vec<_>>()
    {
        return Err(Error::preflight(
            "finished Task evidence does not match the caller or Task",
        ));
    }
    for record in records {
        let name = record.hex();
        let object = gix::ObjectId::from_hex(name.as_bytes()).map_err(refusal)?;
        repo.find_commit(object).map_err(|error| {
            Error::preflight(format!("Record {name} is missing or unreadable: {error}"))
        })?;
    }
    let head_commit = gix::ObjectId::from_hex(head.hex().as_bytes()).map_err(refusal)?;
    if !protected(head_commit)? {
        return Err(Error::preflight(
            "finished Task head is not protected by metadata",
        ));
    }
    let current = last_saved(tree, id, task.id)?;
    let manifest = if records.is_empty() {
        if !finish.no_change || current.is_some() {
            return Err(Error::preflight(
                "no-change finish does not match the saved revision",
            ));
        }
        None
    } else {
        let registration = registered(tree).map_err(refusal)?;
        let manifest = Manifest {
            repository: registration.repository,
            task: task.id,
            base,
            head,
            records: records.clone(),
            dependencies: vec![],
            target: task.target,
            authorship: vec![],
            origin: Origin::Native,
        };
        manifest
            .check_parents(|record| {
                let object = gix::ObjectId::from_hex(record.hex().as_bytes()).ok()?;
                let commit = repo.find_commit(object).ok()?;
                let mut parents = commit.parent_ids();
                let parent = parents.next()?.detach();
                if parents.next().is_some() {
                    return None;
                }
                Some(crate::task_storage::Oid::Sha1(
                    parent.as_slice().try_into().ok()?,
                ))
            })
            .map_err(refusal)?;
        if finish.no_change
            && current.map(|saved| saved.digest)
                != Some(manifest.revision().map_err(refusal)?.digest)
        {
            return Err(Error::preflight(
                "no-change finish does not match the saved revision",
            ));
        }
        Some(manifest)
    };
    Ok(FinishedEvidence {
        task: task.clone(),
        finish,
        manifest,
        current,
        original: (task_data, pointer_data, finish_data),
    })
}

/// A state reader does not need to be the author, but it must verify the same Finish evidence.
/// The caller says whether the metadata reaches a commit, so that it can walk its history once for all Tasks.
pub(super) fn verified_finished(
    repo: &gix::Repository,
    tree: &gix::Tree<'_>,
    protected: &dyn Fn(gix::ObjectId) -> Result<bool>,
    id: &str,
) -> Option<Finish> {
    check_finished(repo, tree, protected, id, None)
        .ok()
        .map(|value| value.finish)
}

/// Finish drops the claim and binding, but Git retains the linked worktree ID
/// assigned at start. Match both parts against verified evidence for display.
pub(crate) fn finished_checkout(repo: &gix::Repository) -> Option<String> {
    let name = repo.worktree()?.id().ok()??.to_string();
    let (id, generation) = name.split_once('-')?;
    verified_checkout(repo, id, generation, None).ok()??;
    Some(id.to_owned())
}

pub(crate) fn finished_for(
    repo: &gix::Repository,
    id: &str,
    generation: &str,
) -> Result<Option<Finish>> {
    path_id(id)?;
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Ok(None);
    }
    verified_checkout(repo, id, generation, Some(&actor))
}

fn verified_checkout(
    repo: &gix::Repository,
    id: &str,
    generation: &str,
    actor: Option<&str>,
) -> Result<Option<Finish>> {
    path_id(id)?;
    let Some(state) = snapshot(repo).map_err(refusal)? else {
        return Ok(None);
    };
    let tree = repo
        .find_commit(state)
        .map_err(refusal)?
        .tree()
        .map_err(refusal)?;
    Ok(read_finished(repo, &tree, state, id, actor)
        .ok()
        .filter(|evidence| evidence.finish.generation == generation)
        .map(|evidence| evidence.finish))
}

pub(crate) fn save(id: &str) -> Result<String> {
    path_id(id)?;
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to save a Task"));
    }
    let repo = open()?;
    // A reopen binds the checkout again: this save, which removes the binding of the finish, must not cross it.
    let _lock = crate::change::native_task::lock_task(&std::env::current_dir()?, id)?;
    let mut original: Option<(Vec<u8>, Vec<u8>, Vec<u8>)> = None;
    for attempt in 0..32 {
        let old = snapshot(&repo)
            .map_err(refusal)?
            .ok_or_else(|| Error::preflight("run stw init first"))?;
        let tree = repo
            .find_commit(old)
            .map_err(refusal)?
            .tree()
            .map_err(refusal)?;
        super::land::require_no_open_landing(&tree, id)?;
        let evidence = read_finished(&repo, &tree, old, id, None)?;
        let task = &evidence.task;
        let finish = &evidence.finish;
        crate::change::native_task::recover_finished(&repo, id, &finish.generation)?;
        if let Some(previous) = &original {
            if previous != &evidence.original {
                return Err(Error::preflight("Task or finish changed while saving"));
            }
        } else {
            original = Some(evidence.original.clone());
        }
        let current = evidence.current;
        let Some(manifest) = evidence.manifest.as_ref() else {
            return Ok(format!("{id}: no change"));
        };
        let manifest_data = Entry::Manifest(manifest.clone()).bytes().map_err(refusal)?;
        let revision = manifest.revision().map_err(refusal)?;
        if finish.no_change {
            return match current {
                Some(last) if last.digest == revision.digest => Ok(format!("{id}/{}", last.number)),
                _ => Err(Error::preflight(
                    "no-change finish does not match the saved revision",
                )),
            };
        }
        #[cfg(debug_assertions)]
        crate::change::native_task::test_gate("STW_TEST_SAVE_GATE", id)?;
        match revision::choose(current, revision.digest).map_err(refusal)? {
            Choice::Existing(last) => return Ok(format!("{id}/{}", last.number)),
            Choice::New { number, previous } => {
                let occurrence_id = random_id().map_err(refusal)?;
                let occurrence = Occurrence {
                    id: occurrence_id,
                    task: task.id,
                    revision: revision.clone(),
                    previous,
                    provenance: Provenance {
                        kind: 1,
                        evidence: Id(finish.evidence),
                    },
                    saved_at: Some(gix::date::Time::now_local_or_utc().seconds),
                    saved_by: Some(Actor::Declared(actor.clone())),
                };
                let prefix = format!("revisions/{id}");
                let digest = revision
                    .digest
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>();
                let manifest_path = format!("{prefix}/manifests/{digest}.cbor");
                if tree
                    .lookup_entry_by_path(manifest_path.as_str())
                    .map_err(refusal)?
                    .is_some()
                    && blob(&tree, &manifest_path).map_err(refusal)? != manifest_data
                {
                    return Err(Error::preflight("manifest digest collision"));
                }
                let occurrence_path = format!("{prefix}/occurrences/{}.cbor", key(occurrence_id));
                let number_path = format!("{prefix}/numbers/{number}.cbor");
                if tree
                    .lookup_entry_by_path(occurrence_path.as_str())
                    .map_err(refusal)?
                    .is_some()
                    || tree
                        .lookup_entry_by_path(number_path.as_str())
                        .map_err(refusal)?
                        .is_some()
                {
                    return Err(Error::preflight("revision identity already exists"));
                }
                let writes = [
                    (manifest_path, manifest_data),
                    (
                        occurrence_path,
                        Entry::Occurrence(occurrence).bytes().map_err(refusal)?,
                    ),
                    (
                        number_path,
                        Entry::Number(Number {
                            task: task.id,
                            number,
                            occurrence: occurrence_id,
                        })
                        .bytes()
                        .map_err(refusal)?,
                    ),
                    (
                        format!("{prefix}/latest.json"),
                        serde_json::to_vec(&Latest { version: 1, number }).map_err(failure)?,
                    ),
                ];
                if publish(
                    &repo,
                    Some(old),
                    &tree,
                    writes,
                    &format!("Save Task {id}/{number}"),
                )? {
                    crate::journal::kill_point("after-task-save");
                    return Ok(format!("{id}/{number}"));
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(&repo))
}
