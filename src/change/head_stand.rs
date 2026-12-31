//! What `stw undo` and `stw redo` need before they move the detached HEAD of a change worktree: the change of the
//! worktree, locked, and the stands that `save` recorded. A recorded stand is never taken back.
use std::path::Path;

use gix::ObjectId;

use super::store::{Ctx, Lock, Worktree};
use super::{close, current_id, Refusal, Result};

pub(crate) struct HeadStand {
    pub(crate) cid: String,
    saved: Vec<ObjectId>,
    _lock: Lock,
}

impl HeadStand {
    /// Is `head` a stand that the change records?
    pub(crate) fn is_saved(&self, head: &str) -> bool {
        ObjectId::from_hex(head.as_bytes()).is_ok_and(|head| self.saved.contains(&head))
    }
}

/// The open change of the worktree `top`, with a detached HEAD and no Git operation. A refusal is `(code, message,
/// next command)`.
pub(crate) fn head_stand(
    top: &Path,
) -> std::result::Result<HeadStand, (&'static str, String, String)> {
    read(top).map_err(|r| (r.code, r.message, r.next))
}

fn read(top: &Path) -> Result<HeadStand> {
    let ctx = Ctx::open(top)?;
    use crate::task_storage::store::{commit, STATE};
    if ctx.repo.try_find_reference(STATE)?.is_some() {
        let refuse =
            |e: crate::error::Error| Refusal::new("task-required", e.to_string(), "git status");
        let cid = commit::binding(&ctx.repo).map_err(refuse)?;
        let lock = ctx.lock(&cid)?;
        let head = super::trailer::detached_head(&ctx, ctx.repo.git_dir())?;
        commit::active(&ctx.repo, &ctx.top, &cid, head).map_err(refuse)?;
        return Ok(HeadStand {
            cid,
            saved: Vec::new(),
            _lock: lock,
        });
    }
    let cid = current_id(&ctx)?;
    let lock = ctx.lock(&cid)?;
    let change = ctx.load(&cid)?;
    super::require_open(&change)?;
    let look = format!("stw change show {cid}");
    let admin = match ctx.worktree_state(&change) {
        Worktree::Ok { path, admin } if path.canonicalize()? == ctx.top => admin,
        _ => {
            return Err(Refusal::new(
                "change-worktree-required",
                format!("this is not the recorded worktree of change {cid}"),
                look,
            ))
        }
    };
    if let Some(marker) = close::OPERATION_MARKERS
        .iter()
        .find(|m| admin.join(m).exists())
    {
        return Err(Refusal::new(
            "operation-in-progress",
            format!("finish the Git operation ({marker}) first"),
            "git status",
        ));
    }
    if let (_, Some(branch)) = ctx.head_of(&admin)? {
        return Err(Refusal::new(
            "worktree-on-branch",
            format!("the worktree is on {branch}; worktrees stay detached"),
            look,
        ));
    }
    let oid = |v: &serde_json::Value| ObjectId::from_hex(v.as_str()?.as_bytes()).ok();
    let mut saved = vec![change.head];
    saved.extend(change.facts("edge").filter_map(|e| oid(&e["new"])));
    saved.extend(change.facts("kept").filter_map(|f| oid(&f["v"])));
    Ok(HeadStand {
        cid,
        saved,
        _lock: lock,
    })
}
