//! Saved stands of a change in the journal, and their return by `stw undo` and `stw redo`.
//!
//! `save` (and the restack of `prepare` and `land`) records the move of `refs/stw/changes/<ID>/head`. Taking it back
//! writes the earlier stand as a NEW commit (same tree, parents, author and message, a new committer time) and saves it
//! as the next patch set: the review store holds a head at one position only, and a vote stays with the exact head it
//! was given for.
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{Change, Ctx, Lock, Worktree, LIVE};
use super::{close, current_id, id, local_review, Refusal, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::journal;

/// The ref that a stand entry of the journal names.
fn stand_ref(cid: &str) -> String {
    format!("{LIVE}{cid}/head")
}

/// The change id of a journal entry that names a saved stand.
pub(crate) fn stand_change(name: &str) -> Option<&str> {
    name.strip_prefix(LIVE)?
        .strip_suffix("/head")
        .filter(|cid| id::is_canonical(cid))
}

fn oid(value: &Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
}

/// Runs `write`, which moves the saved head of `before` to `after`, inside a journal record. The first saved stand has
/// none before it and gets no record. Returns the operation id.
pub(super) fn journaled(
    ctx: &Ctx,
    before: &Change,
    after: ObjectId,
    worktree: &Path,
    write: impl FnOnce() -> Result<Change>,
) -> Result<(Change, Option<String>)> {
    let saved_before = before
        .facts("edge")
        .any(|edge| oid(&edge["new"]) == Some(before.head));
    if after == before.head || !saved_before {
        return Ok((write()?, None));
    }
    let worktree = crate::output::p2s(&worktree.canonicalize()?);
    let operation = journal::new_id("save");
    let mut record = journal::Journal::begin(
        &ctx.repo,
        operation.clone(),
        "save",
        Path::new(&worktree),
        "",
    );
    record.rec.change = before.id.clone();
    let entry = record
        .prepare_ref(
            &ctx.repo,
            &stand_ref(&before.id),
            Some(before.head),
            Some(after),
            true,
            &worktree,
        )
        .map_err(|e| Refusal::failed(format!("journal: {e}; nothing was saved")))?;
    journal::kill_point("save-after-journal");
    let written = write();
    journal::kill_point("save-after-write");
    let (state, now) = match &written {
        Ok(_) => (journal::STATE_COMPLETED, Some(after)),
        Err(_) => (journal::STATE_FAILED, None),
    };
    if let Err(e) = record
        .finish_ref(&ctx.repo, entry, state, now)
        .and_then(|()| record.finish())
    {
        eprintln!("warning: the journal record of this save stays unfinished: {e}");
    }
    journal::retain(&ctx.repo, journal::now_secs());
    Ok((written?, Some(operation)))
}

/// What `stw undo` or `stw redo` does to a saved stand, checked and with the change locked.
pub(crate) struct StandReturn {
    ctx: Ctx,
    pub(crate) cid: String,
    pub(crate) worktree: PathBuf,
    /// HEAD of the worktree now.
    pub(crate) head: ObjectId,
    /// The saved head now.
    pub(crate) from: ObjectId,
    /// The stand whose content comes back.
    pub(crate) wanted: ObjectId,
    index: PathBuf,
    _lock: Lock,
}

/// Is `head` the stand `stand`, or a commit that brought it back?
fn stands_for(change: &Change, mut head: ObjectId, stand: ObjectId) -> bool {
    let restored: BTreeMap<ObjectId, ObjectId> = change
        .facts("edge")
        .filter_map(|e| Some((oid(&e["new"])?, oid(&e["restores"])?)))
        .collect();
    let mut seen = BTreeSet::new();
    while seen.insert(head) {
        if head == stand {
            return true;
        }
        match restored.get(&head) {
            Some(next) => head = *next,
            None => return false,
        }
    }
    false
}

/// The base that the change had while `stand` was its saved head.
fn base_of(change: &Change, stand: ObjectId) -> Option<ObjectId> {
    let (mut base, mut found, mut at) = (None, None, false);
    for fact in change.meta["facts"].as_array().into_iter().flatten() {
        match fact["k"].as_str() {
            Some("base") => base = oid(&fact["v"]),
            Some("edge") => {
                // the first stand is named only as the old head of the second
                if !at && found.is_none() && oid(&fact["old"]) == Some(stand) {
                    found = base;
                }
                at = oid(&fact["new"]) == Some(stand);
            }
            _ => {}
        }
        if at {
            found = base;
        }
    }
    found
}

/// A refusal for `stw undo`: `(code, message, next command)`.
pub(crate) type Failure = (&'static str, String, String);

fn failure(r: Refusal) -> Failure {
    (r.code, r.message, r.next)
}

/// Only the owner of a claimed change closes an interrupted return of one of its stands.
pub(crate) fn stand_owner(top: &Path, cid: &str) -> std::result::Result<(), Failure> {
    Ctx::open(top)
        .and_then(|ctx| {
            super::repair::require_owner(&ctx, cid, "closes an interrupted undo of a saved stand")
        })
        .map_err(failure)
}

/// Checks everything that a return of `wanted` needs. `was` is the saved head that the journal left; `chosen` is the
/// commit that an interrupted run had chosen. Writes nothing.
pub(crate) fn stand_return(
    top: &Path,
    name: &str,
    was: ObjectId,
    wanted: ObjectId,
    chosen: Option<ObjectId>,
) -> std::result::Result<StandReturn, Failure> {
    check(top, name, was, wanted, chosen).map_err(failure)
}

fn check(
    top: &Path,
    name: &str,
    was: ObjectId,
    wanted: ObjectId,
    chosen: Option<ObjectId>,
) -> Result<StandReturn> {
    let ctx = Ctx::open(top)?;
    let cid = stand_change(name)
        .ok_or_else(|| Refusal::failed(format!("{name} is no saved stand")))?
        .to_string();
    let look = format!("stw change show {cid}");
    let refuse = |code, message: String| Refusal::new(code, message, look.clone());
    if current_id(&ctx).ok().as_deref() != Some(cid.as_str()) {
        return Err(refuse(
            "change-worktree-required",
            format!("this is not the worktree of change {cid}"),
        ));
    }
    let lock = ctx.lock(&cid)?;
    let change = ctx.load(&cid)?;
    super::require_open(&change)?;
    super::repair::require_owner(&ctx, &cid, "takes back a saved stand")?;
    // a published stand comes back only when the files stay: a reword, never other content
    let tree = |id| {
        ctx.repo
            .find_commit(id)
            .ok()?
            .tree_id()
            .ok()
            .map(|t| t.detach())
    };
    if change.published().is_some() && !tree(was).is_some_and(|t| tree(wanted) == Some(t)) {
        return Err(refuse(
            "published",
            format!("change {cid} is published: its saved stands are not taken back"),
        ));
    }
    let admin = match ctx.worktree_state(&change) {
        Worktree::Ok { path, admin } if path.canonicalize()? == ctx.top => admin,
        _ => {
            return Err(refuse(
                "change-worktree-required",
                format!("this is not the recorded worktree of change {cid}"),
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
    let head = match ctx.head_of(&admin)? {
        (Some(head), None) => head,
        _ => {
            return Err(refuse(
                "worktree-on-branch",
                "the worktree must have a detached HEAD".into(),
            ))
        }
    };
    let moved = |what: String| refuse("moved-since", format!("{what}; nothing was written"));
    let short = |c: ObjectId| c.to_string()[..8].to_string();
    // what is landed never gets a new id: neither the saved head nor a commit of this change that only one of the two
    // stands holds (a published branch that was merged into `origin/main` while the record is still open)
    let landed = || -> Result<()> {
        let mut own = Vec::new();
        // a saved head without the trailer is no work of this change (the base, once every commit was dropped)
        if super::trailer::names_only(&ctx, &cid, change.head)? {
            own.push(change.head);
        }
        for (tip, other) in [(change.head, wanted), (wanted, change.head)] {
            for info in ctx.repo.rev_walk([tip]).with_hidden([other]).all()? {
                let id = info?.id;
                if super::trailer::names_only(&ctx, &cid, id)? {
                    own.push(id);
                }
            }
        }
        for commit in own {
            if super::trailer::landed(&ctx, commit)? {
                return Err(refuse(
                    "commit-landed",
                    format!(
                        "{} is on a default branch or landed: a landed commit is never rewritten",
                        short(commit)
                    ),
                ));
            }
        }
        Ok(())
    };
    let requested = || -> Result<()> {
        if !local_review::pending_request(&ctx, &cid)? {
            return Ok(());
        }
        Err(Refusal::new(
            "review-running",
            format!(
                "a review of {} is requested and not answered: finish that review first",
                short(change.head)
            ),
            format!("stw review status {cid}"),
        ))
    };
    if let Some(chosen) = chosen {
        // an interrupted run goes on only from where it was or where it went
        if [change.head, head]
            .iter()
            .any(|c| *c != was && *c != chosen)
        {
            return Err(moved(format!(
                "{cid} is at {} and its worktree at {}, neither the stand before nor the one chosen \
                 (note your commit, `git reset --keep {}` there, run this again, then `git cherry-pick` it)",
                short(change.head),
                short(head),
                short(was)
            )));
        }
        // the saved head did not move yet: a review may have been requested since
        if change.head == was {
            landed()?;
            requested()?;
        }
    } else {
        if change.moved_outside() || !stands_for(&change, change.head, was) {
            return Err(moved(format!(
                "the saved head of {cid} is {}, not the stand {} of this operation",
                short(change.head),
                short(was)
            )));
        }
        if head != change.head {
            return Err(moved(format!(
                "the worktree is at {}, not at the saved head {}",
                short(head),
                short(change.head)
            )));
        }
        landed()?;
        requested()?;
    }
    let worktree = ctx.top.clone();
    Ok(StandReturn {
        cid,
        worktree,
        head,
        from: change.head,
        wanted,
        index: admin.join("index"),
        _lock: lock,
        ctx,
    })
}

/// What to say when the work at `local` is not the published one. Work is the same when tree, author and message agree
/// commit by commit down to a shared one: an undo writes a new commit for the same work. `replaced` is a message that a
/// commit of `local` is about to get. Nothing is asked of the remote.
pub(super) fn published_note(
    ctx: &Ctx,
    change: &Change,
    local: ObjectId,
    replaced: Option<(ObjectId, &[u8])>,
) -> Option<String> {
    let fact = change.published()?;
    let sha = oid(&fact["sha"])?;
    if same_work(ctx, local, sha, replaced).unwrap_or(false) {
        return None;
    }
    let text = |key: &str| super::view::printable(fact[key].as_str().unwrap_or_default());
    Some(format!(
        "published as {}/{} at {}: the local head differs from it; `stw change publish {} --branch {}` updates it",
        text("remote"),
        text("branch"),
        &sha.to_string()[..8],
        change.id,
        text("branch"),
    ))
}

fn same_work(
    ctx: &Ctx,
    mut local: ObjectId,
    mut published: ObjectId,
    mut replaced: Option<(ObjectId, &[u8])>,
) -> Option<bool> {
    for _ in 0..1000 {
        if local == published {
            return Some(replaced.is_none());
        }
        let (a, b) = (
            ctx.repo.find_commit(local).ok()?,
            ctx.repo.find_commit(published).ok()?,
        );
        let mut message = a.message_raw().ok()?;
        if let Some((target, new)) = replaced {
            if target == local {
                message = new.into();
                replaced = None;
            }
        }
        let author = |c: &gix::Commit<'_>| {
            c.author()
                .ok()
                .map(|a| (a.name.to_owned(), a.email.to_owned(), a.time.to_owned()))
        };
        if a.tree_id().ok()? != b.tree_id().ok()?
            || author(&a)? != author(&b)?
            || message != b.message_raw().ok()?
        {
            return Some(false);
        }
        let (mut p, mut q) = (a.parent_ids(), b.parent_ids());
        match (p.next(), p.next(), q.next(), q.next()) {
            (Some(x), None, Some(y), None) => (local, published) = (x.detach(), y.detach()),
            _ => return Some(false),
        }
    }
    Some(false)
}

impl StandReturn {
    /// The note about the published branch once the stand is back.
    pub(crate) fn published_note(&self) -> Option<String> {
        let change = self.ctx.load(&self.cid).ok()?;
        published_note(&self.ctx, &change, self.wanted, None)
    }

    /// Do both stands hold the same files (a reword)? Then only HEAD moves: index and files stay, changed or not.
    pub(crate) fn same_files(&self) -> bool {
        let tree = |id| Some(self.ctx.repo.find_commit(id).ok()?.tree_id().ok()?.detach());
        tree(self.head).is_some_and(|now| tree(self.wanted) == Some(now))
    }

    /// The new commit that holds the content of `wanted`: one that was never a head of the change.
    pub(crate) fn copy(&self) -> std::result::Result<ObjectId, Failure> {
        self.write_copy().map_err(failure)
    }

    fn write_copy(&self) -> Result<ObjectId> {
        let repo = &self.ctx.repo;
        let change = self.ctx.load(&self.cid)?;
        let known: BTreeSet<ObjectId> = change
            .facts("edge")
            .flat_map(|e| [oid(&e["old"]), oid(&e["new"])])
            .flatten()
            .chain([change.head, self.wanted])
            .collect();
        let commit = repo.find_commit(self.wanted)?;
        let decoded = commit
            .decode()
            .map_err(|e| Refusal::failed(e.to_string()))?;
        let mut committer =
            crate::replay::configured_committer(repo, gix::date::Time::now_local_or_utc())
                .map_err(|e| {
                    Refusal::new("missing-identity", e.to_string(), "stw change --help")
                })?;
        let author = decoded
            .author()
            .map_err(|e| Refusal::failed(e.to_string()))?;
        let tree = decoded.tree();
        let parents: Vec<ObjectId> = decoded.parents().collect();
        // every round writes another commit, so one of the first `known.len() + 1` is new
        for _ in 0..=known.len() {
            let copy = gix::objs::Commit {
                tree,
                parents: parents.clone().into(),
                author: author.into(),
                committer: committer.clone(),
                encoding: decoded.encoding.map(ToOwned::to_owned),
                message: decoded.message.to_owned(),
                // a signature would not match the new commit
                extra_headers: vec![],
            };
            let written = repo
                .write_object(&copy)
                .map_err(|e| Refusal::failed(e.to_string()))?
                .detach();
            if !known.contains(&written) {
                return Ok(written);
            }
            committer.time.seconds += 1;
        }
        Err(Refusal::failed(
            "no new commit for the stand could be written",
        ))
    }

    /// Move the saved head to `to` (one ref transaction with exact old values), then HEAD and files of the worktree.
    /// Done steps of an interrupted run are skipped.
    pub(crate) fn apply(&self, to: ObjectId) -> std::result::Result<(), Failure> {
        self.move_to(to).map_err(failure)
    }

    fn move_to(&self, to: ObjectId) -> Result<()> {
        let ctx = &self.ctx;
        let cid = &self.cid;
        let change = ctx.load(cid)?;
        // before anything is written: `reset --keep` takes a new time stamp for a change
        if self.head != to && !self.same_files() {
            self.refresh_index()?;
        }
        if change.head != to {
            let mut next = change.clone();
            next.add_fact(
                "edge",
                json!({"old": change.head.to_string(), "new": to.to_string(), "kind": "undo",
                       "detected": false, "origin": "work", "supersedes": true,
                       "restores": self.wanted.to_string()}),
            );
            if let Some(base) = base_of(&change, self.wanted) {
                if base != change.base()? {
                    next.add_fact("base", json!({"v": base.to_string(), "why": "undo"}));
                }
            }
            let pred = super::edges::next_pred(&change);
            let meta = ctx.write_record(&next.meta)?;
            journal::kill_point("stand-before-refs");
            let updates = [
                (stand_ref(cid), Some(change.head), Some(to)),
                (format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta)),
                (format!("{LIVE}{cid}/pred/{pred}"), None, Some(change.head)),
            ];
            ctx.update_refs(&updates)
                .map_err(|e| self.left_lock(&updates).unwrap_or(e))?;
        }
        journal::kill_point("stand-after-refs");
        // an interrupted run can have moved the ref without this write
        let mut local = change.local.clone();
        if local.insert("saved_head".into(), json!(to.to_string())) != Some(json!(to.to_string())) {
            ctx.save_local(cid, &local)?;
        }
        journal::kill_point("stand-between");
        if self.head != to && self.same_files() {
            let repo = crate::repo::open_for_commit(&self.worktree)
                .map_err(|e| Refusal::failed(format!("opening the worktree: {e}")))?;
            // the reflog text of `git reset`, which readers of the reflog know
            super::stamp::move_head(&repo, self.head, to, &format!("reset: moving to {to}"))
                .map_err(|e| Refusal::failed(format!("the worktree did not move: {e}")))?;
            crate::oplog::write::log_ref_update(
                &repo,
                &crate::oplog::write::RefUpdate {
                    refname: "HEAD",
                    old: Some(self.head),
                    new: Some(to),
                },
            );
        } else if self.head != to {
            let target = Hex40::parse(&to.to_string())
                .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
            // not `MoveHead`: its refresh refuses a submodule that moved, after the saved head moved
            git_runner::shared()
                .run(&self.worktree, Op::ResetKeep { target })
                .map_err(|e| Refusal::failed(format!("the worktree did not move: {e}")))?;
        }
        journal::kill_point("stand-after-reset");
        Ok(())
    }

    /// Bring the cached file data of the index up to date: `reset --keep` takes a new time stamp for a change, and
    /// `update-index` stages no content. A submodule that moved is left alone.
    fn refresh_index(&self) -> Result<()> {
        // `update-index` fails on a held index only when it has to write, `reset --keep` always
        let lock = self.index.with_extension("lock");
        if lock.exists() {
            return Err(Refusal::failed(format!(
                "the index lock {} exists, nothing was moved; remove it if no other git command runs",
                lock.display()
            )));
        }
        let refresh = WorktreeOp::RefreshIndex {
            ignore_submodules: true,
        };
        git_runner::shared()
            .run(&self.worktree, Op::Worktree(refresh))
            .map_err(|e| {
                Refusal::failed(format!(
                    "the index could not be refreshed, nothing was moved: {e}"
                ))
            })?;
        Ok(())
    }

    /// The refusal that names the lock file a stopped run left in the way of `updates`.
    fn left_lock(&self, updates: &[super::store::RefUpdate]) -> Option<Refusal> {
        let lock = updates
            .iter()
            .map(|(name, ..)| name.as_str())
            .chain(["packed-refs"])
            .map(|name| self.ctx.common.join(format!("{name}.lock")))
            .find(|path| path.exists())?;
        Some(Refusal::new(
            "moved-since",
            format!(
                "the ref lock {} exists and nothing was written; remove it if no other stw or git command runs",
                lock.display()
            ),
            format!("stw change show {}", self.cid),
        ))
    }
}
