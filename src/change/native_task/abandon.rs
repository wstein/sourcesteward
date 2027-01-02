//! Give up a Task. The checkout and its files are not touched.
use super::refusal;
use crate::change::store::Ctx;
use crate::error::{Error, Result};
use crate::task_storage::store::abandon as store;
use std::path::{Path, PathBuf};

const REASON: usize = 500;

pub(crate) struct Abandoned {
    pub already: bool,
    pub was: store::Was,
    pub head: Option<gix::ObjectId>,
    /// The checkout, when it is in this clone.
    pub worktree: Option<PathBuf>,
    pub notes: Vec<String>,
}

pub(crate) fn abandon(cwd: &Path, id: &str, reason: Option<&str>) -> Result<Abandoned> {
    let actor = crate::change::claim::claim_agent(None)?;
    if actor == "unknown" {
        return Err(Error::preflight("set STW_ACTOR to abandon a Task"));
    }
    let reason = reason.map(str::trim);
    if reason.is_some_and(|text| text.is_empty() || text.chars().count() > REASON) {
        return Err(Error::preflight(format!(
            "give a reason of 1 to {REASON} characters, or none"
        )));
    }
    let ctx = Ctx::open(cwd).map_err(|e| Error::preflight(e.message))?;
    // Refuse before the lock file is made.
    store::look(&ctx.repo, id, &actor)?;
    let _lock = super::lock_task(cwd, id)?;
    let found = store::look(&ctx.repo, id, &actor)?;
    let worktree = found
        .generation
        .as_deref()
        .and_then(|generation| super::reopen::checkout(&ctx.repo, &format!("{id}-{generation}")));
    let mut notes = Vec::new();
    let mut checked_out = None;
    if let Some(top) = &worktree {
        let linked = crate::repo::open_isolated(top).map_err(refusal)?;
        checked_out = linked.head_id().ok().map(gix::Id::detach);
        if crate::status::changes(&linked, true)
            .is_ok_and(|c| c.staged + c.unstaged + c.untracked + c.conflicts != 0)
        {
            notes.push(
                "uncommitted changes stay in the checkout and nowhere else; do not remove it"
                    .to_owned(),
            );
        }
    } else if found.was == store::Was::Running {
        notes.push(
            "its checkout is not in this clone; what was not committed stays there".to_owned(),
        );
    }
    if !found.already && checked_out.is_some() && checked_out != found.head {
        notes.push(format!(
            "checkout HEAD {} is kept, including its plain Git commits",
            checked_out.unwrap()
        ));
    }
    let found = store::publish_abandon(&ctx.repo, id, &actor, reason, checked_out)?;
    if found.already && reason.is_some() {
        notes.push(
            "the earlier reason stays; reopen the Task before abandoning it with another reason"
                .to_owned(),
        );
    }
    if !found.already {
        notes.push(format!("take it up again with stw task reopen {id}"));
    }
    Ok(Abandoned {
        already: found.already,
        was: found.was,
        head: found.head,
        worktree,
        notes,
    })
}
