//! Give a started Task to another author. Records, Revisions, the checkout and the finish events do not change.
//!
//! A running Task keeps its claim with the new actor; the generation stays, and with it the checkout and its binding.
//! Every writer of a Task holds its lock from the first read of the State to the publication and checks the actor of
//! the claim, so a process of the earlier author cannot write once the take is published. A finished Task has no claim:
//! the file of the holders says who may open it again.
use super::reopen::{claim_of, view, View};
use super::start::Claim;
use super::*;
use crate::task_storage::Lifecycle;
use serde::{Deserialize, Serialize};

/// Who holds or last held a Task, and who held it before. Written by the first take.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Holders {
    version: u8,
    task: String,
    pub holder: String,
    pub earlier: Vec<String>,
}

fn file(id: &str) -> String {
    format!("holders/{id}.json")
}

pub(super) fn holders_of(tree: &gix::Tree<'_>, id: &str) -> Result<Option<Holders>> {
    let path = file(id);
    if tree
        .lookup_entry_by_path(path.as_str())
        .map_err(refusal)?
        .is_none()
    {
        return Ok(None);
    }
    let holders: Holders =
        serde_json::from_slice(&blob(tree, &path).map_err(refusal)?).map_err(refusal)?;
    if holders.version != 1 || holders.task != id || holders.holder.is_empty() {
        return Err(Error::preflight("unsupported holders of a Task"));
    }
    Ok(Some(holders))
}

/// Everyone who has held the Task, oldest first. `only` is who a Task that was never taken over has had.
pub(super) fn contributors(
    tree: &gix::Tree<'_>,
    id: &str,
    only: Option<&String>,
) -> Result<Vec<String>> {
    Ok(match holders_of(tree, id)? {
        Some(mut holders) => {
            holders.earlier.push(holders.holder);
            holders.earlier
        }
        None => only.into_iter().cloned().collect(),
    })
}

pub(crate) struct Found {
    /// Who holds it now; the caller, when there is nothing to take.
    pub holder: String,
    pub generation: String,
    /// The claim of a running Task.
    claim: Option<Claim>,
}

impl Found {
    pub(crate) fn running(&self) -> bool {
        self.claim.is_some()
    }
}

/// Read only: who holds the Task that `actor` asks for, or why it cannot be taken.
pub(crate) fn look(repo: &gix::Repository, id: &str) -> Result<Found> {
    let View { old, tree, task } = view(repo, id)?;
    match task.lifecycle {
        Lifecycle::Open => {}
        Lifecycle::Landed => {
            return Err(Error::preflight(format!(
                "Task {id} has landed; there is nothing to take over"
            )))
        }
        Lifecycle::Abandoned => {
            return Err(Error::preflight(format!(
                "Task {id} is abandoned; there is nothing to take over"
            )))
        }
    }
    if task.base.is_none() {
        return Err(Error::preflight(format!(
            "Task {id} has not been started; run stw task start {id}"
        )));
    }
    if let Some(claim) = claim_of(&tree, id)? {
        return Ok(Found {
            holder: claim.actor.clone(),
            generation: claim.generation.clone(),
            claim: Some(claim),
        });
    }
    let finish = super::save::read_finished(repo, &tree, old, id, None)?.finish;
    Ok(Found {
        holder: holders_of(&tree, id)?.map_or(finish.actor, |holders| holders.holder),
        generation: finish.generation,
        claim: None,
    })
}

/// One State transition: the holders, and the claim of a running Task. Returns what was there before.
pub(crate) fn publish_take(repo: &gix::Repository, id: &str, actor: &str) -> Result<Found> {
    let (name, email) = crate::replay::configured_user(repo)
        .ok_or_else(|| Error::preflight("configure Git user.name and user.email"))?;
    for attempt in 0..32 {
        // Decide again on the State that is replaced: anything may have happened to the Task.
        let found = look(repo, id)?;
        if found.holder == actor {
            return Ok(found);
        }
        let View { old, tree, .. } = view(repo, id)?;
        let mut earlier = holders_of(&tree, id)?.map_or_else(Vec::new, |holders| holders.earlier);
        earlier.retain(|name| *name != found.holder && name != actor);
        earlier.push(found.holder.clone());
        let holders = Holders {
            version: 1,
            task: id.into(),
            holder: actor.into(),
            earlier,
        };
        let signature = gix::actor::Signature {
            name: name.clone(),
            email: email.clone(),
            time: gix::date::Time::now_local_or_utc(),
        };
        let mut time = Default::default();
        let author = signature.to_ref(&mut time);
        let mut edit = tree.edit().map_err(failure)?;
        let mut upsert = |path: String, data: Vec<u8>| -> Result<()> {
            let blob = repo.write_blob(&data).map_err(failure)?;
            edit.upsert(path.as_str(), EntryKind::Blob, blob)
                .map_err(failure)?;
            Ok(())
        };
        upsert(file(id), serde_json::to_vec(&holders).map_err(failure)?)?;
        if let Some(claim) = &found.claim {
            let claim = Claim {
                task: id.into(),
                actor: actor.into(),
                generation: claim.generation.clone(),
                base: claim.base.clone(),
                started_at: gix::date::Time::now_local_or_utc().seconds,
            };
            upsert(
                format!("claims/{id}.json"),
                serde_json::to_vec(&claim).map_err(failure)?,
            )?;
        }
        let message = format!("Take over Task {id}");
        let updated = repo
            .new_commit_as(
                author,
                author,
                &message,
                edit.write().map_err(failure)?,
                [old],
            )
            .map_err(failure)?;
        match repo.reference(
            STATE,
            updated.id,
            PreviousValue::MustExistAndMatch(old.into()),
            message.as_str(),
        ) {
            Ok(_) => return Ok(found),
            Err(_)
                if snapshot(repo).map_err(failure)? != Some(old)
                    || repo.common_dir().join(format!("{STATE}.lock")).exists() => {}
            Err(error) => return Err(failure(error)),
        }
        std::thread::sleep(std::time::Duration::from_millis(2 + attempt));
    }
    Err(contention(repo))
}
