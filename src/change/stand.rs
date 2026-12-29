//! Saved stands of a change in the journal, and their return by `stw undo` and `stw redo`.
//!
//! `save` (and the restack of `prepare` and `land`) records the move of `refs/stw/changes/<ID>/head`. Taking it back
//! writes the earlier stand as a NEW commit (same tree, author and message, a new committer time) and saves it
//! as the next patch set: the review store holds a head at one position only, and a vote stays with the exact head it
//! was given for.
use super::retarget;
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

/// Include descendants that still use the tree being restored. Resume
/// takes membership from its prepared record, never from new children.
pub(crate) fn stack_returns(
    top: &Path,
    target: &mut journal::Record,
    resume: Option<&journal::Record>,
) -> std::result::Result<BTreeMap<String, String>, Failure> {
    expand_stack(top, target, resume).map_err(failure)
}

/// The saved base can name an earlier commit within the parent's linear
/// suffix. Walk both copies in lockstep to find its corresponding commit.
/// Only an exact ancestor qualifies below the tip: an unrelated commit
/// with matching files could belong to another version of the parent.
fn parent_copy(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    mut old: ObjectId,
    mut new: ObjectId,
) -> Result<Option<ObjectId>> {
    let repo = &ctx.repo;
    if !super::trailer::names_only(ctx, cid, base)? {
        return Ok(None);
    }
    let matching_tip =
        (repo.find_commit(base)?.tree_id()? == repo.find_commit(old)?.tree_id()?).then_some(new);
    while old != base && super::trailer::names_only(ctx, cid, old)? {
        let single = |at| -> Result<Option<ObjectId>> {
            let commit = repo.find_commit(at)?;
            let mut ids = commit.parent_ids();
            Ok(ids
                .next()
                .filter(|_| ids.next().is_none())
                .map(|id| id.detach()))
        };
        let (Some(before), Some(after)) = (single(old)?, single(new)?) else {
            return Ok(None);
        };
        if repo.find_commit(before)?.tree_id()? != repo.find_commit(after)?.tree_id()? {
            return Ok(matching_tip);
        }
        old = before;
        new = after;
    }
    Ok((old == base).then_some(new).or(matching_tip))
}

fn expand_stack(
    top: &Path,
    target: &mut journal::Record,
    resume: Option<&journal::Record>,
) -> Result<BTreeMap<String, String>> {
    let ctx = Ctx::open(top)?;
    let mut links = BTreeMap::new();
    let mut heads = BTreeMap::new();
    for entry in &target.refs {
        if let (Some(cid), Some(before)) = (stand_change(&entry.name), entry.before.as_deref()) {
            heads.insert(
                cid.to_owned(),
                journal::parse_oid(before).map_err(Refusal::failed)?,
            );
        }
    }
    let mut children = BTreeMap::<String, Vec<String>>::new();
    for id in ctx.ids(LIVE)? {
        let change = ctx.load(&id)?;
        if let Some((super::follows::Target::Change(parent), _)) = super::follows::of(&ctx, &change)
        {
            children.entry(parent).or_default().push(id);
        }
    }
    // Existing entries retain their original order. Additional children
    // follow their parent. Their own content to restore is the current
    // saved stand, so both sides of the synthetic input entry agree. Only
    // the real move (including its fresh id) goes into the undo journal.
    // A fresh tip alone leaves all earlier commits intact. Only when
    // reconnecting the change to a fresh base do we also rebuild its suffix.
    let mut rebuilt = BTreeSet::new();
    let mut i = 0;
    while i < target.refs.len() {
        let entry = &target.refs[i];
        i += 1;
        let Some(cid) = stand_change(&entry.name).map(str::to_owned) else {
            continue;
        };
        let Some(old) = heads.get(&cid).copied() else {
            continue;
        };
        for child in children.remove(&cid).unwrap_or_default() {
            let recorded = heads.get(&child).copied();
            if recorded.is_some() {
                links.insert(child.clone(), cid.clone());
            }
            let name = stand_ref(&child);
            let saved = resume.and_then(|r| r.refs.iter().find(|e| e.name == name));
            if recorded.is_none() && resume.is_some() && saved.is_none() {
                continue;
            }
            let change = ctx.load(&child)?;
            let wanted = match (recorded, saved) {
                (Some(id), _) => id,
                (_, Some(e)) => journal::parse_oid(e.before.as_deref().unwrap_or_default())
                    .map_err(Refusal::failed)?,
                (_, None) => change.head,
            };
            let Some(base) = base_of(&change, wanted) else {
                continue;
            };
            let Some(source) = parent_copy(&ctx, &cid, base, old, old)? else {
                continue;
            };
            if source != old && !rebuilt.contains(&cid) {
                continue;
            }
            rebuilt.insert(child.clone());
            if recorded.is_some() {
                continue;
            }
            let place = close::place(&ctx, &change)?;
            let (ws, _) = place.here().ok_or_else(|| {
                Refusal::new(
                    "no-worktree",
                    format!("{child}: restore its worktree before undo"),
                    format!("stw change show {child}"),
                )
            })?;
            target.refs.push(journal::RefChange {
                n: target.refs.len() as u32 + 1,
                name,
                before: Some(wanted.to_string()),
                after: Some(wanted.to_string()),
                state: journal::STATE_COMPLETED.into(),
                moved: true,
                worktree: crate::output::p2s(ws),
                kind: Some(journal::RefKind::Stand),
            });
            heads.insert(child.clone(), wanted);
            links.insert(child, cid.clone());
        }
    }
    Ok(links)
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
    let written = SAVE_OPERATION.with(|active| {
        let prior = active.replace(Some(operation.clone()));
        let written = write();
        active.replace(prior);
        written
    });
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
    let written = written.map_err(|error| {
        if error.exit == crate::error::exit::USAGE {
            error.after_start()
        } else {
            error
        }
    })?;
    Ok((written, Some(operation)))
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
pub(super) fn stands_for(change: &Change, mut head: ObjectId, stand: ObjectId) -> bool {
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

pub(super) fn failure(r: Refusal) -> Failure {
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
    own: bool,
) -> std::result::Result<StandReturn, Failure> {
    check(top, name, was, wanted, chosen, own).map_err(failure)
}

fn check(
    top: &Path,
    name: &str,
    was: ObjectId,
    wanted: ObjectId,
    chosen: Option<ObjectId>,
    own: bool,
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
    super::resolve::require_closed(&ctx, &change)?;
    // a run moves the changes of others too, and so does its way back
    if own {
        super::repair::require_owner(&ctx, &cid, "takes back a saved stand")?;
    }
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
    // Restack publishes all saved heads before the first checkout. Until
    // checkout, HEAD and the local cache can still be at the old end of
    // this specific edge. An interrupted undo may already have appended
    // its chosen copy of that old end. Never waive the clean-tree check.
    let waiting = !own
        && head == wanted
        && (change.head == was || Some(change.head) == chosen)
        && change.facts("edge").any(|edge| {
            edge["stack"].is_string()
                && oid(&edge["old"]) == Some(wanted)
                && oid(&edge["new"]) == Some(was)
        });
    let requested = || -> Result<()> {
        if !local_review::pending_request(&ctx, &cid, waiting)? {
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
    if waiting {
        super::land::require_prepare_worktree(&ctx, &ctx.top, &admin, head, &look)?;
    }
    if let Some(chosen) = chosen {
        // an interrupted run goes on only from where it was or where it went
        if [change.head, head]
            .iter()
            .any(|c| *c != was && *c != chosen && !(waiting && *c == wanted))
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
        let earlier_cache = waiting && change.local.get("saved_head").and_then(oid) == Some(wanted);
        if change.moved_outside() && !earlier_cache {
            let cached = change
                .local
                .get("saved_head")
                .and_then(oid)
                .map(|id| short(id))
                .unwrap_or_else(|| "invalid".into());
            return Err(moved(format!(
                "the local saved head of {cid} is {cached}, but its ref is {}",
                short(change.head)
            )));
        }
        if !stands_for(&change, change.head, was) {
            return Err(moved(format!(
                "the saved head of {cid} is {}, not the stand {} of this operation",
                short(change.head),
                short(was)
            )));
        }
        if head != change.head && !waiting {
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

/// What to say when the head is not the published commit. `local` is the head as it is; `None` while only a plan: every
/// rewrite gives new commit ids. Nothing is asked of the remote.
pub(super) fn published_note(change: &Change, local: Option<ObjectId>) -> Option<String> {
    let fact = change.published()?;
    let sha = oid(&fact["sha"])?;
    if local == Some(sha) {
        return None;
    }
    let text = |key: &str| super::view::printable(fact[key].as_str().unwrap_or_default());
    Some(format!(
        "published as {}/{} at {}: the local head {} from it; `stw change publish {} --branch {}` updates it",
        text("remote"),
        text("branch"),
        &sha.to_string()[..8],
        if local.is_some() { "differs" } else { "will differ" },
        change.id,
        text("branch"),
    ))
}

impl StandReturn {
    /// The note about the published branch: after the return (`done`) or for its plan.
    pub(crate) fn published_note(&self, done: bool) -> Option<String> {
        let change = self.ctx.load(&self.cid).ok()?;
        published_note(&change, done.then_some(change.head))
    }

    /// Do both stands hold the same files (a reword)? Then only HEAD moves: index and files stay, changed or not.
    pub(crate) fn same_files(&self) -> bool {
        let tree = |id| Some(self.ctx.repo.find_commit(id).ok()?.tree_id().ok()?.detach());
        tree(self.head).is_some_and(|now| tree(self.wanted) == Some(now))
    }

    /// The new commit that holds the content of `wanted`: one that was never a head of the change.
    pub(crate) fn copy(
        &self,
        parent: Option<(&str, ObjectId, ObjectId)>,
        wrote_objects: &mut bool,
    ) -> Result<ObjectId> {
        self.write_copy(parent, wrote_objects)
    }

    /// Reconnect only a linear suffix whose base is a stand of the preceding
    /// Change with identical files. Keep the journal's original stand intact.
    fn aligned_parents(
        &self,
        change: &Change,
        parent: Option<(&str, ObjectId, ObjectId)>,
        parents: Vec<ObjectId>,
        signer: &crate::commit_write::Signer,
        wrote_objects: &mut bool,
    ) -> Result<Vec<ObjectId>> {
        let (Some((cid, old, new)), Some(base), [tip]) =
            (parent, base_of(change, self.wanted), parents.as_slice())
        else {
            return Ok(parents);
        };
        let repo = &self.ctx.repo;
        let Some(new) = parent_copy(&self.ctx, cid, base, old, new)? else {
            return Ok(parents);
        };
        let mut at = *tip;
        let mut suffix = Vec::new();
        while at != base {
            if !super::trailer::names_only(&self.ctx, &self.cid, at)? {
                return Ok(parents);
            }
            let commit = repo.find_commit(at)?;
            let Some(next) = commit.parent_ids().next() else {
                return Ok(parents);
            };
            if commit.parent_ids().count() != 1 {
                return Ok(parents);
            }
            at = next.detach();
            suffix.push(commit);
        }
        let mut onto = new;
        for commit in suffix.into_iter().rev() {
            let mut copy = commit
                .decode()
                .map_err(|e| Refusal::failed(e.to_string()))?
                .to_owned()?;
            copy.parents = vec![onto].into();
            copy.extra_headers
                .retain(|(key, _)| key != "gpgsig" && key != "gpgsig-sha256");
            onto = signer.write(repo, copy)?;
            *wrote_objects = true;
        }
        Ok(vec![onto])
    }

    fn write_copy(
        &self,
        parent: Option<(&str, ObjectId, ObjectId)>,
        wrote_objects: &mut bool,
    ) -> Result<ObjectId> {
        let repo = &self.ctx.repo;
        let change = self.ctx.load(&self.cid)?;
        // An empty child has no commit of its own to copy.
        if let Some((cid, old, new)) = parent {
            if base_of(&change, self.wanted) == Some(self.wanted) {
                if let Some(copy) = parent_copy(&self.ctx, cid, self.wanted, old, new)? {
                    return Ok(copy);
                }
            }
        }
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
        let signer = crate::repo::open_for_commit(&self.worktree)
            .map_err(|e| Refusal::failed(format!("opening the worktree: {e}")))
            .and_then(|worktree| Ok(crate::commit_write::Signer::load(&worktree)?))?;
        let parents = self.aligned_parents(&change, parent, parents, &signer, wrote_objects)?;
        // every round writes another commit, so one of the first `known.len() + 1` is new
        for _ in 0..=known.len() {
            let copy = gix::objs::Commit {
                tree,
                parents: parents.clone().into(),
                author: author.into(),
                committer: committer.clone(),
                encoding: decoded.encoding.map(ToOwned::to_owned),
                message: decoded.message.to_owned(),
                // the signature of the old commit would not match the copy, which is signed anew where Git signs
                extra_headers: vec![],
            };
            let written = signer.write(repo, copy)?;
            *wrote_objects = true;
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
        self.refresh(to)?;
        let updates = super::run::stand_updates(&self.ctx, &[(self, to)])?;
        if !updates.is_empty() {
            journal::kill_point("stand-before-refs");
            self.ctx
                .update_refs(&updates)
                .map_err(|e| self.left_lock(&updates).unwrap_or(e))?;
        }
        journal::kill_point("stand-after-refs");
        self.follow_refs(to)?;
        journal::kill_point("stand-after-reset");
        Ok(())
    }

    /// Before anything is written: `reset --keep` takes a new time stamp for a change.
    pub(super) fn refresh(&self, to: ObjectId) -> Result<()> {
        if self.head != to && !self.same_files() {
            self.refresh_index()?;
        }
        Ok(())
    }

    /// The targets that a move of this stand takes back: its own and those of the records that moved along.
    pub(super) fn targets(
        &self,
        to: ObjectId,
        targets: &mut BTreeMap<String, String>,
    ) -> Result<()> {
        let change = self.ctx.load(&self.cid)?;
        if change.head == to {
            return Ok(());
        }
        if let Some(back) = retarget::returned(&self.ctx, &change, self.wanted) {
            for cid in back.moved {
                targets.insert(cid, back.previous.clone());
            }
            targets.insert(self.cid.clone(), back.previous);
        }
        Ok(())
    }

    /// The refs that move the saved head to `to`, for one transaction; none when it is there. It takes its target
    /// out of `targets`.
    pub(super) fn updates(
        &self,
        to: ObjectId,
        targets: &mut BTreeMap<String, String>,
    ) -> Result<Vec<super::store::RefUpdate>> {
        let ctx = &self.ctx;
        let cid = &self.cid;
        let change = ctx.load(cid)?;
        if change.head == to {
            return Ok(Vec::new());
        }
        let mut next = change.clone();
        let mut copies = Vec::new();
        let mut new_base = None;
        if let Some(mut base) = base_of(&change, self.wanted) {
            // Recover the base from the prepared copy even after a crash.
            let mut original = self.wanted;
            let mut restored = to;
            while original != base && original != restored {
                let single = |id| -> Result<Option<ObjectId>> {
                    let commit = ctx.repo.find_commit(id)?;
                    let mut parents = commit.parent_ids();
                    Ok(parents
                        .next()
                        .filter(|_| parents.next().is_none())
                        .map(|p| p.detach()))
                };
                let (Some(old), Some(new)) = (single(original)?, single(restored)?) else {
                    break;
                };
                // The head has its own restores link. A conflict can also
                // belong to an earlier commit below the head.
                if original != self.wanted {
                    copies.push([restored.to_string(), original.to_string()]);
                }
                original = old;
                restored = new;
            }
            if original == base {
                base = restored;
            }
            if base != change.base()? {
                new_base = Some(base);
            }
        }
        let mut edge = json!({"old": change.head.to_string(), "new": to.to_string(), "kind": "undo",
                   "detected": false, "origin": "work", "supersedes": true,
                   "restores": self.wanted.to_string(), "copies": copies});
        // Undo and redo alternate the recorded link with the saved stand.
        if let Some(previous) = change
            .facts("edge")
            .filter_map(|fact| {
                let prior = fact["prior_link"].as_str()?;
                let from = oid(&fact["new"])?;
                let to = oid(&fact["old"])?;
                (stands_for(&change, change.head, from) && stands_for(&change, self.wanted, to))
                    .then_some(prior)
            })
            .last()
        {
            edge["prior_link"] = json!(change.value(super::follows::KIND).unwrap_or(""));
            next.add_fact(super::follows::KIND, json!({"v":previous}));
        }
        // kept for the way back again
        if let Some(back) = retarget::returned(&self.ctx, &change, self.wanted) {
            edge["prior_target"] = json!(super::defaults::recorded(ctx, &change)?);
            edge["moved"] = json!(back.moved);
        }
        if let Some(name) = targets.remove(cid) {
            retarget::restore(ctx, &mut next, &name)?;
        }
        next.add_fact("edge", edge);
        // The base belongs to the new head, so record it after its edge.
        if let Some(base) = new_base {
            next.add_fact("base", json!({"v": base.to_string(), "why": "undo"}));
        }
        let pred = super::edges::next_pred(&change);
        let (command, operation) = crate::journal::return_operation()
            .ok_or_else(|| Refusal::failed("missing undo or redo operation".to_owned()))?;
        next.head = to;
        next.number_edges(&change, &command, Some(&operation))?;
        let meta = ctx.write_record(&next.meta)?;
        Ok(vec![
            (stand_ref(cid), Some(change.head), Some(to)),
            (format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta)),
            (format!("{LIVE}{cid}/pred/{pred}"), None, Some(change.head)),
        ])
    }

    /// What follows the saved head once it is at `to`: the local note, then HEAD and files of the worktree.
    pub(crate) fn follow(&self, to: ObjectId) -> std::result::Result<(), Failure> {
        self.follow_refs(to).map_err(failure)
    }

    fn follow_refs(&self, to: ObjectId) -> Result<()> {
        let ctx = &self.ctx;
        let cid = &self.cid;
        let change = ctx.load(cid)?;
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
    pub(super) fn left_lock(&self, updates: &[super::store::RefUpdate]) -> Option<Refusal> {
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

thread_local! {
    static SAVE_OPERATION: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
}

pub(super) fn save_operation() -> Option<String> {
    SAVE_OPERATION.with(|active| active.borrow().clone())
}
