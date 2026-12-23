//! What `stw undo` and `stw redo` need before they move the detached HEAD of a change worktree: the change of the
//! worktree, locked.
use std::path::Path;

use super::store::{Ctx, Lock, Worktree};
use super::{close, current_id, Refusal, Result};

pub(crate) struct HeadStand {
    _lock: Lock,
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
    Ok(HeadStand { _lock: lock })
}
