//! Copy one Record to a detached Task. The replay stays in memory until all checks pass.
use super::domain::{FileStore, Step};
use super::git::{self, Checkout, GitFiles};
use crate::error::{Error, Result};
use crate::git_runner::{self, Hex40, Op};
use gix::{objs::Write as _, ObjectId};

fn failed(error: impl std::fmt::Display) -> Error {
    Error::repository(error.to_string())
}

pub(crate) fn apply(checkout: &Checkout, source: ObjectId) -> Result<ObjectId> {
    let repo = &checkout.repo;
    let top = &checkout.top;
    let head = repo.head_id()?.detach();
    let task = checkout
        .task
        .as_ref()
        .ok_or_else(|| Error::preflight("copy requires an active Task"))?;
    if !GitFiles::new(top.clone()).changes(&[])?.is_empty() {
        return Err(Error::preflight(
            "the worktree has local edits; keep them before copying",
        ));
    }
    let mut memory = crate::replay::sandbox(repo).map_err(failed)?;
    let author = repo.find_commit(source)?.author()?.to_owned()?;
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
    if let Some(mut objects) = memory.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            if kind != gix::objs::Kind::Commit {
                repo.objects.write_buf(kind, &data).map_err(failed)?;
            }
        }
    }
    task.check(repo, top)?;
    if !repo.head()?.is_detached() || repo.head_id()?.detach() != head {
        return Err(Error::preflight("Task HEAD moved during copy"));
    }
    let hex = |id: ObjectId| {
        Hex40::parse(&id.to_string()).ok_or_else(|| Error::preflight("expected a SHA-1 object"))
    };
    git_runner::shared()
        .run(
            top,
            Op::LandCheckout {
                before: hex(before)?,
                after: hex(tree)?,
            },
        )
        .map_err(failed)?;
    // Keep removals registered, but do not freeze editable contents in the index.
    let mut store = GitFiles::new(top.clone());
    if !changed.is_empty() {
        store.apply(Step::Restore, &changed)?;
    }
    if !added.is_empty() {
        store.apply(Step::Untrack, &added)?;
        store.apply(Step::Intent, &added)?;
    }
    Ok(tree)
}
