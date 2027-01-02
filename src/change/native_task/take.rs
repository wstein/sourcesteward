//! Take over a Task explicitly. The checkout is not touched.
use super::refusal;
use crate::change::store::Ctx;
use crate::error::{Error, Result};
use crate::task_storage::store::take as store;
use std::path::{Path, PathBuf};

pub(crate) struct Taken {
    /// Who held it before; `None` when it is the caller's already.
    pub from: Option<String>,
    pub holder: String,
    pub running: bool,
    /// The checkout, when it is in this clone.
    pub worktree: Option<PathBuf>,
    pub notes: Vec<String>,
}

pub(crate) fn take(cwd: &Path, id: &str) -> Result<Taken> {
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to take over a Task"));
    }
    let ctx = Ctx::open(cwd).map_err(|e| Error::preflight(e.message))?;
    // Refuse a Task that cannot be taken before its lock file is made.
    store::look(&ctx.repo, id)?;
    // A finish, commit or reopen of the Task ends first.
    let _lock = super::lock_task(cwd, id)?;
    let found = store::publish_take(&ctx.repo, id, &actor)?;
    // Git knows the checkout also where no binding says so: after a finish, and after an interrupted reopen.
    let name = format!("{id}-{}", found.generation);
    let worktree = super::reopen::checkout(&ctx.repo, &name);
    let bound = crate::task::checkout::local(&ctx.repo, id, &found.generation).is_some();
    let running = found.running();
    let from = (found.holder != actor).then_some(found.holder);
    let mut notes = Vec::new();
    if from.is_some() {
        match &worktree {
            _ if !running => notes.push(format!("open it again with stw task reopen {id}")),
            None => notes.push("its checkout is not in this clone".to_owned()),
            Some(top) => {
                if !bound {
                    notes.push(format!(
                        "its checkout is not bound; run stw task reopen {id} to complete that"
                    ));
                }
                let linked = crate::repo::open_isolated(top).map_err(refusal)?;
                if crate::status::changes(&linked, true)
                    .is_ok_and(|c| c.staged + c.unstaged + c.untracked + c.conflicts != 0)
                {
                    notes.push("the checkout has uncommitted changes; they stay".to_owned());
                }
            }
        }
    }
    Ok(Taken {
        from,
        holder: actor,
        running,
        worktree,
        notes,
    })
}
