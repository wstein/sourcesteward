//! `stw change save` adds the `Stw-Id` trailer to the commits of the open Change that lack one.
//!
//! Only the own commits of the Change are rewritten (`trailer::own_commits`: above the base, not on the main line and not
//! the work of another Change below), and only their messages: every tree, author and parent order stays. A commit with a
//! foreign or malformed trailer is refused, never repaired; repeated lines of this Change's own are accepted. The detached HEAD of the worktree moves with a
//! compare-and-swap on the head the save read, after a backup ref and an op log line for the old head.
use std::path::Path;
use std::time::Duration;

use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::Target;
use gix::ObjectId;
use serde_json::{json, Value};

use super::{trailer, Ctx, Refusal, Result};
use crate::oplog::write::{log_ref_update, RefUpdate};

/// The reflog text of the move. It begins with `absorb`: like a fold, the new head replaces the old one
/// (`edges::replaced_by_work`) and the commits it rewrote are no work of their own (`edges::kept_commits`).
const MESSAGE: &str = "absorb: add missing Stw-Id trailers to the change";

pub(super) struct Done {
    pub new_head: ObjectId,
    pub backup_ref: String,
    /// (old, new) of every commit that got its trailer, oldest first.
    pub rewritten: Vec<(ObjectId, ObjectId)>,
}

/// The own commits without a `Stw-Id` line, oldest first. A commit with a line that is not this Change's is refused and
/// never repaired; a repeated line of this Change (a squash) is accepted.
pub(super) fn missing(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    head: ObjectId,
) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for oid in trailer::own_commits(ctx, cid, base, head, None)? {
        if trailer::lacks_trailer(ctx, oid)? {
            out.push(oid);
        } else if trailer::has_foreign(ctx, cid, oid)? {
            return Err(Refusal::new(
                "invalid-change-trailer",
                format!(
                    "commit {oid} of change {cid} has a Stw-Id line that is not `Stw-Id: {cid}`; \
                     reword the commit with `stw change commit --amend` (the head) or an interactive rebase; \
                     a commit of a parent Change below yours is no error: name the base with `stw change save {cid} --base REV`"
                ),
                "git log -1 --format=%B",
            ));
        }
    }
    if !out.is_empty() && has_merge(ctx, base, head)? {
        return Err(Refusal::new(
            "change-has-merge",
            format!("change {cid} has a merge commit; add `Stw-Id: {cid}` to its commits by hand"),
            "stw change commit --help",
        ));
    }
    if !out.is_empty() {
        trailer::require_unbroken(ctx, cid, base, head)?;
    }
    Ok(out)
}

fn has_merge(ctx: &Ctx, base: ObjectId, head: ObjectId) -> Result<bool> {
    for info in ctx.repo.rev_walk([head]).with_hidden([base]).all()? {
        if ctx.repo.find_commit(info?.id)?.parent_ids().count() > 1 {
            return Ok(true);
        }
    }
    Ok(false)
}

fn fail(message: impl Into<String>) -> Refusal {
    Refusal::failed(message)
}

/// The signing setting of the worktree `ws`.
pub(super) fn signer(ws: &Path) -> Result<crate::commit_write::Signer> {
    let repo =
        crate::repo::open_for_commit(ws).map_err(|e| fail(format!("opening the worktree: {e}")))?;
    Ok(crate::commit_write::Signer::load(&repo)?)
}

/// A signer may wait long for a passphrase or a touch: a commit made in the worktree meanwhile must not be left behind
/// by the move that follows. Checked before anything is written.
pub(super) fn head_still(ctx: &Ctx, admin: &Path, head: ObjectId) -> Result<()> {
    if ctx.head_of(admin)? == (Some(head), None) {
        return Ok(());
    }
    Err(Refusal::new(
        "worktree-head-moved",
        format!("the worktree HEAD is no longer {head}; nothing was moved"),
        "git status",
    ))
}

/// Rewrite the commits of `missing` (and, for the parents, the commits above them) and move the worktree. Nothing below
/// the lowest commit of `missing` is written.
pub(super) fn apply(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    old: ObjectId,
    worktree: &Path,
) -> Result<Done> {
    let own = trailer::own_commits(ctx, cid, base, old, None)?;
    let mut from = None;
    for (index, oid) in own.iter().enumerate() {
        if trailer::lacks_trailer(ctx, *oid)? {
            from = Some(index);
            break;
        }
    }
    let line = &own[from.ok_or_else(|| fail("no commit of the change lacks the trailer"))?..];
    // the parent as it is (`was`) and as it is written (`parent`)
    let mut was = ctx
        .repo
        .find_commit(line[0])?
        .parent_ids()
        .next()
        .map(gix::Id::detach)
        .ok_or_else(|| fail("the first commit of the change has no parent"))?;
    let mut parent = was;
    let repo = crate::repo::open_for_commit(worktree)
        .map_err(|e| fail(format!("opening the worktree: {e}")))?;
    let committer = crate::replay::configured_committer(&repo, gix::date::Time::now_utc())
        .map_err(|e| fail(format!("the rewrite has no committer: {e}")))?;
    let signer = crate::commit_write::Signer::load(&repo)?;
    let mut rewritten = Vec::new();
    for &oid in line {
        let commit = ctx.repo.find_commit(oid)?;
        let decoded = commit.decode()?;
        // a commit that is left out of `line` would drop out of the history (`trailer::require_unbroken`)
        if commit.parent_ids().next().map(gix::Id::detach) != Some(was) {
            return Err(fail(
                "the commits to rewrite are not one line; nothing was moved",
            ));
        }
        was = oid;
        let lacks = trailer::lacks_trailer(ctx, oid)?;
        let message = if lacks {
            let raw: &[u8] = decoded.message.as_ref();
            let end = raw
                .iter()
                .rposition(|b| *b != b'\n')
                .map_or(0, |last| last + 1);
            let trimmed = &raw[..end];
            let mut text = trailer::prepared_message(ctx, cid, trimmed)?;
            text.push(b'\n');
            text
        } else {
            decoded.message.to_vec()
        };
        let written = gix::objs::Commit {
            tree: decoded.tree(),
            parents: vec![parent].into(),
            author: decoded.author()?.into(),
            committer: committer.clone(),
            encoding: decoded.encoding.map(ToOwned::to_owned),
            message: message.into(),
            extra_headers: vec![],
        };
        let new = signer.write(&ctx.repo, written)?;
        if lacks {
            rewritten.push((oid, new));
        }
        parent = new;
    }
    if was != old {
        return Err(fail(
            "the head is not a commit of the change; nothing was moved",
        ));
    }
    let new_head = parent;
    if new_head == old {
        return Err(fail("the rewrite changed no commit"));
    }
    // the trees are the same, so index and files stay as they are; the index lock keeps a Git command out meanwhile
    let index = repo.index_path();
    let _index_lock = gix::lock::Marker::acquire_to_hold_resource(
        &index,
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )
    .map_err(|e| fail(format!("could not lock the index: {e}")))?;
    let backup_ref = crate::absorb_apply::snapshot(&repo, old)
        .map_err(|f| fail(format!("{}; nothing was moved", f.message)))?;
    if let Err(error) = move_head(&repo, old, new_head, MESSAGE) {
        return Err(Refusal::new(
            "worktree-head-moved",
            format!("the worktree HEAD is no longer {old} ({error}); nothing was moved, backup {backup_ref} stays"),
            "git status",
        ));
    }
    log_ref_update(
        &repo,
        &RefUpdate {
            refname: "HEAD",
            old: Some(old),
            new: Some(new_head),
        },
    );
    Ok(Done {
        new_head,
        backup_ref,
        rewritten,
    })
}

/// The detached HEAD of `repo` from `old` to `new`; refused when it is not at `old` any more.
pub(super) fn move_head(
    repo: &gix::Repository,
    old: ObjectId,
    new: ObjectId,
    message: &str,
) -> std::result::Result<(), String> {
    let mut store = repo.refs.clone();
    store.write_reflog = gix::refs::store::WriteReflog::Always;
    let edit = RefEdit {
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: message.into(),
            },
            expected: PreviousValue::MustExistAndMatch(Target::Object(old)),
            new: Target::Object(new),
        },
        name: gix::refs::FullName::try_from("HEAD").map_err(|e| e.to_string())?,
        deref: false,
    };
    let lock = gix::lock::acquire::Fail::AfterDurationWithBackoff(Duration::from_millis(500));
    let committer = repo.committer().transpose().map_err(|e| e.to_string())?;
    store
        .transaction()
        .prepare(vec![edit], lock, lock)
        .map_err(|e| e.to_string())
        .and_then(|t| t.commit(committer).map(|_| ()).map_err(|e| e.to_string()))
}

/// The `stamped` field of the report: the commits that got a trailer.
pub(super) fn field(rewritten: &[(ObjectId, ObjectId)]) -> Value {
    json!(rewritten
        .iter()
        .map(|(old, new)| json!({"old": old.to_string(), "new": new.to_string()}))
        .collect::<Vec<_>>())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(repo: &gix::Repository, parent: Option<ObjectId>, message: &str) -> ObjectId {
        let who = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::now_utc(),
        };
        let tree = repo.empty_tree().id;
        let commit = gix::objs::Commit {
            tree,
            parents: parent.into_iter().collect(),
            author: who.clone(),
            committer: who,
            encoding: None,
            message: message.into(),
            extra_headers: vec![],
        };
        repo.write_object(&commit).unwrap().detach()
    }

    #[test]
    fn the_head_moves_only_from_the_head_that_was_read() {
        let dir = tempfile::tempdir().unwrap();
        let mut repo = gix::init(dir.path()).unwrap();
        repo.committer_or_set_fallback("T", "t@example.com")
            .unwrap();
        let (a, b) = (commit(&repo, None, "a"), commit(&repo, None, "b"));
        let c = commit(&repo, None, "c");
        std::fs::write(dir.path().join(".git/HEAD"), format!("{a}\n")).unwrap();
        // HEAD moved to `a` by someone else while the stamp read `b`: nothing moves
        assert!(move_head(&repo, b, c, MESSAGE).is_err());
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/HEAD"))
                .unwrap()
                .trim(),
            a.to_string()
        );
        move_head(&repo, a, c, MESSAGE).unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.path().join(".git/HEAD"))
                .unwrap()
                .trim(),
            c.to_string()
        );
    }
}
