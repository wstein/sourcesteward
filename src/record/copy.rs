//! Copy one Record to a detached Task. The replay stays in memory until all checks pass.
use super::domain::{FileStore, Step};
use super::git::{self, Checkout, GitFiles};
use crate::error::{Error, Result};
use crate::git_runner::{self, Hex40, Op};
use gix::{objs::Write as _, ObjectId};

fn failed(error: impl std::fmt::Display) -> Error {
    Error::repository(error.to_string())
}

pub(crate) struct Applied {
    pub tree: ObjectId,
    pub head: Option<ObjectId>,
    pub operation: Option<String>,
}

pub(crate) fn apply(mut checkout: Checkout, source: ObjectId, no_commit: bool) -> Result<Applied> {
    let repo = &checkout.repo;
    let top = &checkout.top;
    let head = repo.head_id()?.detach();
    let task = checkout
        .task
        .take()
        .ok_or_else(|| Error::preflight("copy requires an active Task"))?;
    if !GitFiles::new(top.clone()).changes(&[])?.is_empty() {
        return Err(Error::preflight(
            "the worktree has local edits; keep them before copying",
        ));
    }
    let mut memory = crate::replay::sandbox(repo).map_err(failed)?;
    let author = if no_commit {
        repo.find_commit(source)?.author()?.to_owned()?
    } else {
        crate::replay::configured_committer(repo, gix::date::Time::now_local_or_utc())
            .map_err(failed)?
    };
    let step = crate::replay::replay_commit(&memory, source, head, &author).map_err(failed)?;
    let result = step.new.ok_or_else(|| {
        Error::preflight("the Record conflicts with the Task or adds no changes; run git status")
    })?;
    let tree = memory.find_commit(result)?.tree_id()?.detach();
    let before = repo.find_commit(head)?.tree_id()?.detach();
    if tree == before {
        return Err(Error::preflight("the Record adds no changes"));
    }
    // read-tree protects ordinary untracked files. Check ignored paths as well.
    let tracked = git::recorded(repo)?;
    let after = git::files_of(&memory.find_tree(tree)?)?;
    let mut added = Vec::new();
    let mut changed = Vec::new();
    for (name, (mode, _)) in &after {
        if tracked.get(name) == after.get(name) {
            continue;
        }
        let path = String::from_utf8(name.clone())
            .map_err(|_| Error::preflight("cannot track a non-UTF-8 copy path"))?;
        if tracked.contains_key(name) {
            changed.push(path);
        } else {
            added.push(path);
        }

        let path = git::key(name.clone());
        if *mode == 0o160000
            || git::linked(top, &path)
            || (!tracked.contains_key(name) && git::place(top, &path).symlink_metadata().is_ok())
        {
            return Err(Error::preflight(format!(
                "cannot safely replace {}",
                git::shown(&path)
            )));
        }
    }
    for (name, (mode, _)) in &tracked {
        if !after.contains_key(name) && *mode == 0o160000 {
            return Err(Error::preflight(
                "cannot remove a submodule by copying a Record",
            ));
        }
    }
    let replacement = if source != result && !no_commit {
        let signed = crate::commit_write::Signer::load(repo)?.seal(&memory, &[result])?;
        signed.get(&result).copied().unwrap_or(result)
    } else {
        result
    };
    if let Some(mut objects) = memory.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            if !no_commit || kind != gix::objs::Kind::Commit {
                repo.objects.write_buf(kind, &data).map_err(failed)?;
            }
        }
    }
    if no_commit {
        task.check(repo, top)?;
    } else {
        task.check_copy(repo, top, replacement, source)?;
    }
    if !repo.head()?.is_detached() || repo.head_id()?.detach() != head {
        return Err(Error::preflight("Task HEAD moved during copy"));
    }
    let hex = |id: ObjectId| {
        Hex40::parse(&id.to_string()).ok_or_else(|| Error::preflight("expected a SHA-1 object"))
    };
    let mut op = if no_commit {
        None
    } else {
        let id = crate::journal::new_id("commit");
        let mut log = crate::journal::Journal::begin(repo, id, "commit", top, "");
        log.rec.change = crate::task_storage::store::commit::binding(repo)?;
        log.rec
            .notes
            .push(format!("Record {replacement} copied from {source}"));
        let entry = log
            .prepare_ref(
                repo,
                "HEAD",
                Some(head),
                Some(replacement),
                false,
                &crate::output::p2s(top),
            )
            .map_err(failed)?;
        Some((log, entry))
    };
    let checkout_result = git_runner::shared()
        .run(
            top,
            Op::LandCheckout {
                before: hex(before)?,
                after: hex(tree)?,
            },
        )
        .map_err(failed);
    if let Some((mut journal, entry)) = op.take() {
        let result = checkout_result.and_then(|_| move_tip(repo, head, replacement, source));
        let (state, after) = if result.is_ok() {
            (crate::journal::STATE_COMPLETED, Some(replacement))
        } else {
            (crate::journal::STATE_FAILED, None)
        };
        journal
            .finish_ref(repo, entry, state, after)
            .and_then(|_| journal.finish())
            .map_err(failed)?;
        result?;
        task.advance_from(repo, top, head, replacement, Some(source))
            .map_err(|e| {
                Error::repository(format!(
                    "HEAD moved to {replacement}; keep it and check git status: {e}"
                ))
            })?;
        return Ok(Applied {
            tree,
            head: Some(replacement),
            operation: Some(journal.id().to_owned()),
        });
    }
    checkout_result?;
    // Keep removals registered, but do not freeze editable contents in the index.
    let mut store = GitFiles::new(top.clone());
    if !changed.is_empty() {
        store.apply(Step::Restore, &changed)?;
    }
    if !added.is_empty() {
        store.apply(Step::Untrack, &added)?;
        store.apply(Step::Intent, &added)?;
    }
    Ok(Applied {
        tree,
        head: None,
        operation: None,
    })
}

/// Match the detached tip itself, never a branch it may have switched to.
fn move_tip(repo: &gix::Repository, old: ObjectId, new: ObjectId, source: ObjectId) -> Result<()> {
    use gix::refs::{
        transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog},
        Target,
    };
    let update = RefEdit {
        name: "HEAD".try_into()?,
        deref: false,
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: format!("commit: copy {source}").into(),
            },
            expected: PreviousValue::MustExistAndMatch(Target::Object(old)),
            new: Target::Object(new),
        },
    };
    repo.edit_reference(update).map_err(|e| {
        Error::repository(format!(
            "files applied, but HEAD changed or is locked: {e}; inspect git status"
        ))
    })?;
    Ok(())
}
