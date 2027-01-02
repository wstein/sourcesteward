//! Finish the Task bound to this worktree without moving its Git HEAD.
pub(crate) mod abandon;
mod locks;
pub(crate) mod reopen;
pub(crate) mod take;
use super::{store::Ctx, trailer};
use crate::error::{Error, Result};
use crate::task_storage::store::commit as native;
use std::path::Path;

fn refusal(error: impl std::fmt::Display) -> Error {
    Error::preflight(error.to_string())
}

pub(crate) fn finish_pending(admin: &Path) -> Result<bool> {
    locks::pending(admin)
}

fn head(ctx: &Ctx, admin: &Path) -> Result<gix::ObjectId> {
    trailer::detached_head(ctx, admin).map_err(|error| {
        if error.message == "the Change worktree must have a detached commit at HEAD" {
            Error::preflight("finish requires a detached Task worktree HEAD")
        } else {
            Error::preflight(error.message)
        }
    })
}

fn clean(repo: &gix::Repository, suggest_commit: bool) -> Result<()> {
    let changes = crate::status::changes(repo, true)?;
    if changes.staged + changes.unstaged + changes.untracked + changes.conflicts != 0 {
        return Err(Error::preflight(if suggest_commit {
            "local changes remain; use stw commit or leave the Task active"
        } else {
            "local changes remain; leave the Task active"
        }));
    }
    Ok(())
}

pub(crate) struct Readiness {
    pub finish: Result<bool>,
    pub commit: Result<bool>,
}

/// A snapshot of the two commands, never a permit. In particular, do not
/// acquire a lock, recover a journal or construct a commit index here.
pub(crate) fn readiness(top: &Path, files: &[crate::record::domain::File]) -> Result<Readiness> {
    use crate::record::{domain, refusals};
    let ctx = Ctx::open_for_status(top).map_err(|e| Error::preflight(e.message))?;
    let admin = ctx.repo.git_dir().canonicalize().map_err(refusal)?;
    let id = native::binding(&ctx.repo)?;
    let head = trailer::detached_head(&ctx, &admin).map_err(|e| Error::preflight(e.message))?;
    let actor = super::claim::claim_agent(None)?;
    let task = native::inspect(&ctx.repo, &ctx.top, &id, head, &actor);
    let commit = task.as_ref().map_err(refusal).and_then(|_| {
        match domain::selected(files, &domain::Request::default()) {
            Ok(_) => Ok(true),
            Err((domain::Unready::Nothing, _)) => Ok(false),
            Err((why, names)) => Err(Error::preflight(
                refusals::unready(why, &names, false).message,
            )),
        }
    });
    let finish = clean(&ctx.repo, matches!(commit, Ok(true))).and_then(|_| {
        task?
            .can_finish(&ctx.repo, head, false)
            .map(|plan| plan.is_some())
    });
    Ok(Readiness { finish, commit })
}

pub(crate) fn finish(cwd: &Path, no_change: bool) -> Result<String> {
    let ctx = Ctx::open(cwd).map_err(|e| Error::preflight(e.message))?;
    if !ctx
        .repo
        .git_dir()
        .join("stw-task-binding")
        .try_exists()
        .map_err(refusal)?
    {
        return Err(Error::preflight(
            "run stw task finish in the Task worktree; an already finished Task can be saved with stw task save ID",
        ));
    }
    let id = native::binding(&ctx.repo)?;
    let _task_lock = ctx.lock(&id).map_err(|e| Error::preflight(e.message))?;
    let admin = ctx.repo.git_dir().canonicalize().map_err(refusal)?;
    let binding = std::fs::read_to_string(admin.join("stw-task-binding")).map_err(refusal)?;
    if locks::pending(&admin)? {
        // Validate the caller and generation before removing this Task's abandoned locks.
        let (_, generation) = binding
            .split_once(' ')
            .ok_or_else(|| Error::preflight("invalid Task binding"))?;
        let current = head(&ctx, &admin)?;
        if let Err(active_error) = native::active(&ctx.repo, &ctx.top, &id, current) {
            let Some(finish) =
                crate::task_storage::store::save::finished_for(&ctx.repo, &id, generation)?
            else {
                return Err(active_error);
            };
            if finish.no_change != no_change {
                return Err(Error::preflight(format!(
                    "Task {id} already finished with different options; run stw task save {id}"
                )));
            }
            if finish.head != current.to_string() {
                return Err(Error::preflight("Task finished, but its worktree HEAD moved; inspect the worktree before retrying"));
            }
            locks::recover(&admin, &binding)?;
            native::clear_binding(&ctx.repo, &id, generation)?;
            return Ok(id);
        }
        locks::recover(&admin, &binding)?;
    }
    crate::record::publish::recover(&ctx.top, &admin).map_err(|e| Error::preflight(e.message))?;
    let locks = locks::Locks::acquire(&admin, &binding)?;
    let head = head(&ctx, &admin)?;
    // Another author's Task is refused as such, whatever state its checkout is in.
    native::require_owner(&ctx.repo, &ctx.top, &id)?;
    clean(&ctx.repo, true)?;
    let active = native::active(&ctx.repo, &ctx.top, &id, head)?;
    #[cfg(debug_assertions)]
    test_gate("STW_TEST_FINISH_GATE", &id)?;
    crate::journal::kill_point("before-task-finish");
    let generation = active.finish(&ctx.repo, &ctx.top, head, no_change)?;
    crate::journal::kill_point("after-task-finish");
    if let Err(error) = locks.release() {
        eprintln!("warning: Task {id} finished, but its locks need inspection: {error}; then run stw task save {id}");
        return Ok(id);
    }
    if let Err(error) = native::clear_binding(&ctx.repo, &id, &generation) {
        eprintln!("warning: Task {id} finished, but its local binding was not removed: {error}");
    }
    Ok(id)
}

#[cfg(debug_assertions)]
pub(crate) fn test_gate(variable: &str, id: &str) -> Result<()> {
    let Some(path) = std::env::var_os(variable) else {
        return Ok(());
    };
    let path = Path::new(&path);
    std::fs::write(path.join(format!("{id}.ready")), "").map_err(refusal)?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    while !path.join("release").exists() {
        if std::time::Instant::now() >= until {
            return Err(Error::preflight("finish test gate timed out"));
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    Ok(())
}

/// Hold the lock of one Task, which every command that writes an active or finished Task takes. Waits a while:
/// the commands that finish or save are quick.
pub(crate) fn lock_task(cwd: &Path, id: &str) -> Result<impl Sized> {
    let ctx = Ctx::open(cwd).map_err(|e| Error::preflight(e.message))?;
    let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match ctx.lock(id) {
            Ok(lock) => return Ok(lock),
            Err(refused) if std::time::Instant::now() >= until => {
                return Err(Error::preflight(refused.message))
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    }
}

/// Clear only a finished Task's verified stale local locks, if its checkout is present here.
pub(crate) fn recover_finished(repo: &gix::Repository, id: &str, generation: &str) -> Result<()> {
    let Some(top) = crate::task::checkout::local(repo, id, generation) else {
        return Ok(());
    };
    let linked = crate::repo::open_isolated(&top).map_err(refusal)?;
    let admin = linked.git_dir().canonicalize().map_err(refusal)?;
    locks::recover(&admin, &format!("{id} {generation}"))?;
    native::clear_binding(&linked, id, generation)
}
