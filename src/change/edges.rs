//! The edge from the recorded head of a change to the head of its worktree, as the spike decides it:
//! what kind of edit it was, whether the worktree made the commit, whether it replaces the old head,
//! and which commits that HEAD left behind are kept. The heuristic labels; it proves nothing.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use gix::merge::plumbing::tree::TreatAsUnresolved;
use gix::ObjectId;
use serde_json::json;

use super::proof::{changed_paths, entry};
use super::store::{Change, Ctx};
use super::Refusal;
use crate::patch_id::commit_patch_id;
use crate::repo::{is_ancestor, range_commits};

/// Keep the large command refusal out of each successful history result's stack slot.
/// The command boundary receives the same refusal, including its exit code and next command.
pub struct EdgeError(Box<Refusal>);

type Result<T> = std::result::Result<T, EdgeError>;

impl From<Refusal> for EdgeError {
    fn from(refusal: Refusal) -> Self {
        Self(Box::new(refusal))
    }
}

impl From<EdgeError> for Refusal {
    fn from(error: EdgeError) -> Self {
        *error.0
    }
}

impl<E: std::error::Error + Send + Sync + 'static> From<E> for EdgeError {
    fn from(error: E) -> Self {
        Refusal::from(error).into()
    }
}

impl From<crate::error::Error> for EdgeError {
    fn from(error: crate::error::Error) -> Self {
        Refusal::from(error).into()
    }
}

/// Entries of the HEAD reflog that are read, newest first.
const REFLOG_LIMIT: usize = 1000;
/// Commits that one call keeps at most.
const KEPT_LIMIT: usize = 20;
/// Commits below a new head that are tried as the one the saved commits were replayed onto.
const REPLAY_DEPTH: usize = 64;

pub struct Entry {
    pub old: ObjectId,
    pub new: ObjectId,
    pub subject: String,
}

/// The reflog texts that `stw undo` and `stw redo` write on the `HEAD` of a worktree.
pub const UNDO_MESSAGE: &str = "undo: stw undo";
pub const REDO_MESSAGE: &str = "redo: stw redo";

/// Drop the steps that `stw undo` took back, and its own entries: what was undone never happened for the work of the
/// change. A redo brings the step back. Oldest first in, oldest first out.
fn without_undone(entries: Vec<Entry>) -> Vec<Entry> {
    let mut kept: Vec<Entry> = Vec::new();
    let mut undone: Vec<Entry> = Vec::new();
    for entry in entries {
        let kind = action(&entry.subject);
        let found =
            |list: &[Entry], old, new| list.iter().rposition(|e| e.old == old && e.new == new);
        if kind == "undo" {
            if let Some(at) = found(&kept, entry.new, entry.old) {
                undone.push(kept.remove(at));
                continue;
            }
        } else if kind == "redo" {
            if let Some(at) = found(&undone, entry.old, entry.new) {
                kept.push(undone.remove(at));
                continue;
            }
        }
        kept.push(entry);
    }
    kept
}

/// The HEAD reflog of a worktree without the undone steps, newest first.
pub fn reflog(admin: &Path) -> Vec<Entry> {
    let bytes = fs::read(admin.join("logs/HEAD")).unwrap_or_default();
    let entries = String::from_utf8_lossy(&bytes)
        .lines()
        .filter_map(|line| {
            let (head, subject) = line.split_once('\t').unwrap_or((line, ""));
            let mut ids = head.split(' ');
            let old = ObjectId::from_hex(ids.next()?.as_bytes()).ok()?;
            let new = ObjectId::from_hex(ids.next()?.as_bytes()).ok()?;
            Some(Entry {
                old,
                new,
                subject: subject.to_string(),
            })
        })
        .collect();
    without_undone(entries)
        .into_iter()
        .rev()
        .take(REFLOG_LIMIT)
        .collect()
}

fn action(subject: &str) -> &str {
    subject.split(':').next().unwrap_or("")
}

/// The commits that this worktree made (commit, amend, cherry-pick, the picks of a rebase): its HEAD reflog names
/// them as the result of work, not of a checkout or the start of a run. A fold of stw (`absorb:`, also the text of
/// `rewrite reword` and of the `Stw-Id` stamp) writes several commits and logs only the head: all commits from that
/// head down to what the old head had are its work.
pub fn made_here(repo: &gix::Repository, admin: &Path) -> BTreeSet<ObjectId> {
    let mut made = BTreeSet::new();
    for entry in reflog(admin) {
        if moving(&entry.subject) {
            continue;
        }
        made.insert(entry.new);
        // a walk with an old head that is gone from the repository would hide nothing: only the new head counts
        if action(&entry.subject) != "absorb" || !repo.has_object(entry.old) {
            continue;
        }
        if let Ok(walk) = repo.rev_walk([entry.new]).with_hidden([entry.old]).all() {
            made.extend(
                walk.take(REFLOG_LIMIT)
                    .filter_map(|info| Some(info.ok()?.id)),
            );
        }
    }
    made
}

/// HEAD only moved: checkout, reset, fast-forward, and the `(start)`, `(finish)`, `(abort)` steps of a
/// run. Every other text, also an unknown one, counts as work: a wrong guess is a refusal later.
fn moving(subject: &str) -> bool {
    let kind = action(subject);
    kind.starts_with("checkout")
        || kind.starts_with("reset")
        || ["(start)", "(finish)", "(abort)"]
            .iter()
            .any(|step| kind.ends_with(step))
        || ((kind.starts_with("merge") || kind.starts_with("pull"))
            && subject.ends_with(": Fast-forward"))
}

/// `work`: this worktree created the commit; `foreign`: HEAD only moved there; `unknown`: no reflog entry for this head.
fn origin(sha: ObjectId, log: &[Entry]) -> &'static str {
    // Expiration can remove just the entries for this head. Only a recorded move
    // to the requested commit is evidence of a foreign checkout.
    let mut origin = "unknown";
    for entry in log.iter().filter(|e| e.new == sha) {
        if !moving(&entry.subject) {
            return "work";
        }
        origin = "foreign";
    }
    origin
}

/// Patch ids of the commits, oldest first; a commit without a patch (merge, empty) has none.
fn patch_ids(ctx: &Ctx, newest_first: &[ObjectId]) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for commit in newest_first.iter().rev() {
        out.extend(commit_patch_id(&ctx.repo, *commit)?);
    }
    Ok(out)
}

fn parent_of(ctx: &Ctx, commit: ObjectId) -> Result<Option<ObjectId>> {
    let first = ctx.repo.find_commit(commit)?.parent_ids().next();
    Ok(first.map(|p| p.detach()))
}

fn without_merges(ctx: &Ctx, commits: Vec<ObjectId>) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for commit in commits {
        if ctx.repo.find_commit(commit)?.parent_ids().count() < 2 {
            out.push(commit);
        }
    }
    Ok(out)
}

struct Class {
    kind: &'static str,
    base: Option<ObjectId>,
    /// The new head carries the same patches as the old one.
    same_patches: bool,
}

fn classify(ctx: &Ctx, base: ObjectId, old: ObjectId, new: ObjectId) -> Result<Class> {
    let class = |kind, base, same_patches| Class {
        kind,
        base,
        same_patches,
    };
    if is_ancestor(&ctx.repo, old, new)? {
        return Ok(class("commit", None, true));
    }
    if is_ancestor(&ctx.repo, base, old)? {
        let old_commits = without_merges(ctx, range_commits(&ctx.repo, old, base)?)?;
        if !old_commits.is_empty() {
            let mut tops = Vec::new();
            for info in ctx.repo.rev_walk([new]).all()? {
                let id = info?.id;
                if ctx.repo.find_commit(id)?.parent_ids().count() < 2 {
                    tops.push(id);
                    if tops.len() == old_commits.len() {
                        break;
                    }
                }
            }
            let new_base = match tops.last() {
                Some(oldest) => parent_of(ctx, *oldest)?,
                None => None,
            };
            if let Some(new_base) = new_base {
                if patch_ids(ctx, &old_commits)? == patch_ids(ctx, &tops)? {
                    return Ok(if new_base == base {
                        class("amend", None, true)
                    } else {
                        class("rebase", Some(new_base), true)
                    });
                }
            }
        }
    }
    let old_parent = parent_of(ctx, old)?;
    Ok(
        if old_parent.is_some() && old_parent == parent_of(ctx, new)? {
            class("amend", None, false)
        } else {
            class("rewrite", None, false)
        },
    )
}

/// The base that fits the work of `new` when it differs from `base`, and only when the chain is clear:
/// the own commits of `old` (the range above `base`, no merge) pair one to one, by patch id or subject,
/// with the commits at the top of `new` that form a line, and the parent of the lowest of them is not
/// `base`. Anything else (an added or dropped commit, a merge, a base that is no ancestor) is `None`.
pub fn stale_base(
    ctx: &Ctx,
    base: ObjectId,
    old: ObjectId,
    new: ObjectId,
) -> Result<Option<ObjectId>> {
    if !is_ancestor(&ctx.repo, base, old)? {
        return Ok(None);
    }
    let old_all = range_commits(&ctx.repo, old, base)?;
    let old_commits = without_merges(ctx, old_all.clone())?;
    if old_commits.is_empty() || old_commits.len() != old_all.len() {
        return Ok(None);
    }
    let mut tops = Vec::new();
    let mut at = new;
    while tops.len() < old_commits.len() {
        let commit = ctx.repo.find_commit(at)?;
        if commit.parent_ids().count() != 1 {
            return Ok(None);
        }
        tops.push(at);
        let Some(parent) = parent_of(ctx, at)? else {
            return Ok(None);
        };
        at = parent;
    }
    let identity = |commit: ObjectId| -> Result<(Option<ObjectId>, Vec<u8>)> {
        let found = ctx.repo.find_commit(commit)?;
        let title = found
            .message_raw_sloppy()
            .split(|b| *b == b'\n')
            .next()
            .unwrap_or_default()
            .to_vec();
        Ok((commit_patch_id(&ctx.repo, commit)?, title))
    };
    let mut old_ids = Vec::new();
    let mut new_ids = Vec::new();
    for (o, n) in old_commits.iter().zip(&tops) {
        old_ids.push(identity(*o)?);
        new_ids.push(identity(*n)?);
    }
    // the same title twice on one side makes the pairing a guess: no warning
    let repeated = |ids: &[(Option<ObjectId>, Vec<u8>)]| {
        ids.iter()
            .enumerate()
            .any(|(i, (_, t))| ids[..i].iter().any(|(_, u)| u == t))
    };
    if repeated(&old_ids) || repeated(&new_ids) {
        return Ok(None);
    }
    for ((old_patch, old_title), (new_patch, new_title)) in old_ids.iter().zip(&new_ids) {
        if !(old_title == new_title || (old_patch.is_some() && old_patch == new_patch)) {
            return Ok(None);
        }
    }
    Ok(Some(at).filter(|p| *p != base))
}

/// The reflog says that `new` replaced `old`: a chain of `commit --amend` that starts at `old`, or a
/// reset away from `old` right before the commit. An amend of another commit says nothing about `old`.
fn amend_evidence(log: &[Entry], new: ObjectId, old: ObjectId) -> bool {
    let amend = |e: &Entry| action(&e.subject) == "commit (amend)";
    let Some(mut at) = log.iter().position(|e| e.new == new && !moving(&e.subject)) else {
        return false;
    };
    let amended = amend(&log[at]);
    while let Some(before) = log.get(at + 1) {
        if amended {
            if before.new == old {
                return true;
            }
            if !amend(before) {
                return false;
            }
        } else {
            // only resets may stand between `old` and the new commit
            if !before.subject.starts_with("reset") {
                return false;
            }
            if log.get(at + 2).is_some_and(|e| e.new == old) {
                return true;
            }
        }
        at += 1;
    }
    false
}

/// The head before the rebase that ended at `new`, if the reflog shows one: the entry before its `(start)`. A rebase that
/// was aborted, or whose start is not in the log, shows none.
fn rebase_start(log: &[Entry], new: ObjectId) -> Option<ObjectId> {
    let at = log.iter().position(|e| {
        e.new == new && !moving(&e.subject) && action(&e.subject).contains("rebase")
    })?;
    for j in at + 1..log.len() {
        let kind = action(&log[j].subject);
        if kind.ends_with("(abort)") {
            return None;
        }
        if kind.contains("rebase") && kind.ends_with("(start)") {
            return log.get(j + 1).map(|before| before.new);
        }
    }
    None
}

/// Did the work in this worktree make `new` out of `old`, so that `new` replaces `old` and is no second tip? The HEAD
/// reflog is followed from `new` back, through commits (`commit`, `cherry-pick`), folds (`absorb`, `stw change absorb`) and rebases, in
/// any order and number, until it reaches `old` or a commit above it. At least one fold or rebase must stand on the way
/// (commits alone are a plain `commit` edge). Once a rebase was crossed every commit of `old` must be taken over by `new`
/// (same patch, same author and message, one commit of its own that touches the same paths, or the same paths). A reset
/// below commits that the worktree made is crossed (the commits were made after it, on other ground); any other entry
/// (checkout, reset without a commit above it, merge, unknown) ends it.
/// Each head value is visited once, which ends a cycle.
fn replaced_by_work(ctx: &Ctx, log: &[Entry], new: ObjectId, old: ObjectId) -> Result<bool> {
    let mut at = new;
    let mut changed = false;
    let mut rebased = false;
    let mut remade = false;
    let mut committed = false;
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        if changed && (at == old || is_ancestor(&ctx.repo, old, at)?) {
            let how = if remade {
                Taken::Remade
            } else {
                Taken::Rebased
            };
            return Ok((!rebased && !remade)
                || all_taken_over(ctx, old, new, how)?
                || replayed_onto(ctx, old, new));
        }
        // a reset or checkout right below commits of this worktree: they were made after it, on other ground. After a
        // checkout every commit of `old` must be in `new` again (the commits were made once more, for example with a
        // cherry-pick and another message); a reset says the old work was dropped on purpose.
        if committed {
            if let Some((away, checkout)) = log.iter().find(|e| e.new == at).and_then(|e| {
                let kind = action(&e.subject);
                (kind.starts_with("reset") || kind.starts_with("checkout"))
                    .then_some((e, kind.starts_with("checkout")))
            }) {
                changed = true;
                remade |= checkout;
                at = away.old;
                continue;
            }
        }
        let Some(entry) = log.iter().find(|e| e.new == at && !moving(&e.subject)) else {
            return Ok(false);
        };
        let kind = action(&entry.subject);
        if kind == "absorb" {
            changed = true;
            at = entry.old;
        } else if kind.starts_with("commit") || kind.starts_with("cherry-pick") {
            committed = true;
            at = entry.old;
        } else if kind.contains("rebase") {
            let Some(before) = rebase_start(log, at) else {
                return Ok(false);
            };
            changed = true;
            rebased = true;
            at = before;
        } else {
            return Ok(false);
        }
    }
    Ok(false)
}

/// Is `new` the whole of `old`, replayed onto a commit below it, as a squash onto a target that moved on makes it?
/// Then the three-way merge of the saved commits onto that commit gives exactly the tree of `new`. A squash that leaves
/// a change out, adds one or settles a conflict its own way gives another tree. This is one more proof only: a history
/// that cannot be read, as below the boundary of a shallow clone, proves nothing and is no failure.
fn replayed_onto(ctx: &Ctx, old: ObjectId, new: ObjectId) -> bool {
    search_replay(ctx, old, new).unwrap_or(false)
}

fn search_replay(ctx: &Ctx, old: ObjectId, new: ObjectId) -> Result<bool> {
    let Ok(Some(base)) = ctx.repo.merge_base(old, new) else {
        return Ok(false);
    };
    let base = base.detach();
    // the merged files are written to memory only
    let repo = crate::replay::sandbox(&ctx.repo).map_err(|e| Refusal::failed(e.to_string()))?;
    let tree = |id: ObjectId| -> Result<ObjectId> { Ok(repo.find_commit(id)?.tree_id()?.detach()) };
    let (base_tree, old_tree, new_tree) = (tree(base)?, tree(old)?, tree(new)?);
    if old_tree == base_tree {
        return Ok(false);
    }
    let mut onto = parent_of(ctx, new)?;
    for _ in 0..REPLAY_DEPTH {
        let Some(at) = onto else {
            break;
        };
        let options = repo.tree_merge_options()?;
        let mut merged =
            repo.merge_trees(base_tree, tree(at)?, old_tree, Default::default(), options)?;
        if !merged.has_unresolved_conflicts(TreatAsUnresolved::git())
            && merged.tree.write()?.detach() == new_tree
        {
            return Ok(true);
        }
        if at == base {
            break;
        }
        onto = parent_of(ctx, at)?;
    }
    Ok(false)
}

/// Who wrote a commit and what it says: a rebase keeps both, also through a conflict.
fn written(ctx: &Ctx, commit: ObjectId) -> Result<(String, Vec<u8>)> {
    let commit = ctx.repo.find_commit(commit)?;
    let author = commit.author()?;
    Ok((
        format!("{} {} {}", author.name, author.email, author.time),
        commit.message_raw()?.to_vec(),
    ))
}

/// What counts as taking a commit over, see [`all_taken_over`].
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Taken {
    /// A kept commit and a tip: patch, author and message, or the same content of its paths.
    Kept,
    /// After a rebase of the worktree; also an edit of the commit.
    Rebased,
    /// After a checkout of the base and commits made once more: the same patch only.
    Remade,
}

/// The paths a commit changes against its first parent.
fn touched(ctx: &Ctx, commit: ObjectId) -> Result<BTreeSet<Vec<u8>>> {
    let Some(parent) = parent_of(ctx, commit)? else {
        return Ok(BTreeSet::new());
    };
    Ok(changed_paths(ctx, parent, commit)?.into_iter().collect())
}

/// Has a rebase that ended at `new` taken over every commit of `old`? Each one is there with the same
/// patch or with the same author and message, or the same paths changed in a commit of its own (an edit), or the
/// paths it changed are now what `old` had there (`fixup`, `squash`); `how` says what counts: after a rebase of the
/// worktree an edited commit (same author and time, same paths) does too, and for commits made once more after a
/// checkout only the same patch counts. A new commit stands for one old commit only. A commit that was dropped, or not
/// reached, is none of these.
pub(super) fn all_taken_over(ctx: &Ctx, old: ObjectId, new: ObjectId, how: Taken) -> Result<bool> {
    Ok(not_taken_over(ctx, old, new, how, None)?.is_some_and(|left| left.is_empty()))
}

/// The commits of `old` that [`all_taken_over`] does not find in `new`; `None` without a common commit.
fn not_taken_over(
    ctx: &Ctx,
    old: ObjectId,
    new: ObjectId,
    how: Taken,
    edits: Option<&BTreeSet<ObjectId>>,
) -> Result<Option<Vec<ObjectId>>> {
    let Ok(Some(base)) = ctx.repo.merge_base(old, new) else {
        return Ok(None);
    };
    let base = base.detach();
    let mut theirs = Vec::new();
    for commit in without_merges(ctx, range_commits(&ctx.repo, new, base)?)? {
        // `edits`: the commits that may stand for an edited one; `None` lets every new commit do it
        let may_edit = edits.is_none_or(|made| made.contains(&commit));
        theirs.push((
            commit_patch_id(&ctx.repo, commit)?,
            written(ctx, commit)?,
            touched(ctx, commit)?,
            may_edit,
        ));
    }
    // the same patch claims its commit before anyone claims one by author and message
    let mut left = Vec::new();
    for commit in without_merges(ctx, range_commits(&ctx.repo, old, base)?)? {
        let patch = commit_patch_id(&ctx.repo, commit)?;
        match theirs.iter().position(|t| patch.is_some() && t.0 == patch) {
            Some(at) => drop(theirs.remove(at)),
            None => left.push(commit),
        }
    }
    if how == Taken::Remade {
        return Ok(Some(left));
    }
    let mut gone = Vec::new();
    for commit in left {
        let text = written(ctx, commit)?;
        if let Some(at) = theirs.iter().position(|t| t.1 == text) {
            theirs.remove(at);
            continue;
        }
        // an edit of the commit (other content, maybe other words): the new commit of the same author and time that
        // touches the same paths
        let paths = touched(ctx, commit)?;
        if how == Taken::Rebased && !paths.is_empty() {
            if let Some(at) = theirs
                .iter()
                .position(|t| t.3 && t.1 .0 == text.0 && t.2 == paths)
            {
                theirs.remove(at);
                continue;
            }
        }
        let Some(parent) = parent_of(ctx, commit)? else {
            gone.push(commit);
            continue;
        };
        for path in changed_paths(ctx, parent, commit)? {
            if entry(ctx, old, &path)? != entry(ctx, new, &path)? {
                gone.push(commit);
                break;
            }
        }
    }
    Ok(Some(gone))
}

/// The name and address of the author, without the time.
fn author_of(ctx: &Ctx, commit: ObjectId) -> Result<String> {
    let commit = ctx.repo.find_commit(commit)?;
    let author = commit.author()?;
    Ok(format!("{} <{}>", author.name, author.email))
}

/// Do commits and amends alone lead from `old` to `new`? Then nothing of `old` was left out. A reset or checkout on
/// the way ends it.
fn built_on(log: &[Entry], new: ObjectId, old: ObjectId) -> bool {
    let mut at = new;
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        let Some(entry) = log.iter().find(|e| e.new == at && !moving(&e.subject)) else {
            return false;
        };
        let kind = action(&entry.subject);
        if !(kind.starts_with("commit") || kind.starts_with("cherry-pick")) {
            return false;
        }
        if entry.old == old {
            return true;
        }
        at = entry.old;
    }
    false
}

/// The commits that this worktree made since `old`, when it folded or redid work by hand: the reflog leads from `new`
/// back to `old` through commits, resets and rebases, with a reset, a `squash` or a `fixup` among them. Else none.
fn redone_since(ctx: &Ctx, log: &[Entry], new: ObjectId, old: ObjectId) -> BTreeSet<ObjectId> {
    let mut made = BTreeSet::new();
    let Some(from) = log.iter().position(|e| e.new == new && !moving(&e.subject)) else {
        return made;
    };
    let mut at = new;
    let mut by_hand = false;
    for entry in &log[from..] {
        let kind = action(&entry.subject);
        let rebase = kind.contains("rebase") && !kind.ends_with("(abort)");
        let work = kind.starts_with("commit") || kind.starts_with("cherry-pick");
        if entry.new != at || !(rebase || work || kind.starts_with("reset")) {
            break;
        }
        if !moving(&entry.subject) {
            made.insert(entry.new);
        }
        // a fold that stopped at a conflict is logged as `(continue)`: then the new commit took the place of the old
        // head instead of standing on it, as a picked one does
        let folded = kind.ends_with("(continue)")
            && parent_of(ctx, entry.new).is_ok_and(|parent| parent != Some(entry.old));
        by_hand |= folded
            || kind.starts_with("reset")
            || kind.ends_with("(squash)")
            || kind.ends_with("(fixup)");
        if entry.old == old {
            if by_hand {
                return made;
            }
            break;
        }
        at = entry.old;
    }
    BTreeSet::new()
}

/// The commits of the saved head that would fall out of the change when `new` became its head, newest first: those
/// above the base that `new` neither contains nor has in a rewritten form ([`all_taken_over`] after a rebase). Only a
/// commit that the worktree made stands for an edit: a commit of a moved main is none.
pub(super) fn dropped(
    ctx: &Ctx,
    change: &Change,
    new: ObjectId,
    admin: &Path,
) -> Result<Vec<ObjectId>> {
    let (old, base) = (change.head, change.base()?);
    let log = &reflog(admin)[..];
    if new == old
        || is_ancestor(&ctx.repo, old, new)?
        || built_on(log, new, old)
        || (made_here(&ctx.repo, admin).contains(&new) && replayed_onto(ctx, old, new))
    {
        return Ok(Vec::new());
    }
    let own =
        || -> Result<Vec<ObjectId>> { without_merges(ctx, range_commits(&ctx.repo, old, base)?) };
    let shared = ctx
        .repo
        .merge_base(old, new)
        .ok()
        .flatten()
        .map(|id| id.detach());
    // with no commit of its own `new` can have taken nothing over, whatever its files hold
    let mut gone = match shared {
        Some(shared) if shared != new => match not_taken_over(
            ctx,
            old,
            new,
            Taken::Rebased,
            Some(&made_here(&ctx.repo, admin)),
        )? {
            Some(left) => left,
            None => own()?,
        },
        _ => own()?,
    };
    // `reset; commit`, `squash` and `fixup` redo commits by hand: one counts as taken over as long as new commits of its
    // author change its paths again. The commit of another author is not redone by this, and a commit that the
    // worktree did not make (a moved main) redoes nothing
    let made = redone_since(ctx, log, new, old);
    if let (false, false, Some(shared)) = (gone.is_empty(), made.is_empty(), shared) {
        let mut redone = BTreeSet::new();
        for commit in without_merges(ctx, range_commits(&ctx.repo, new, shared)?)? {
            if made.contains(&commit) {
                let by = author_of(ctx, commit)?;
                redone.extend(
                    touched(ctx, commit)?
                        .into_iter()
                        .map(|path| (by.clone(), path)),
                );
            }
        }
        let mut left = Vec::new();
        for commit in gone {
            let by = author_of(ctx, commit)?;
            let paths = touched(ctx, commit)?;
            let again = |path| redone.contains(&(by.clone(), path));
            if paths.is_empty() || !paths.into_iter().all(again) {
                left.push(commit);
            }
        }
        gone = left;
    }
    // what a default branch has is not lost
    let names = super::defaults::default_names(ctx)?;
    let mut landed = super::defaults::default_tips(ctx, &names)?;
    landed.extend(super::defaults::remote_default_tips(ctx, &names)?);
    let mut out = Vec::new();
    'commits: for commit in gone {
        for tip in landed.iter().chain([&base, &new]) {
            if is_ancestor(&ctx.repo, commit, *tip)? {
                continue 'commits;
            }
        }
        out.push(commit);
    }
    Ok(out)
}

fn oid(value: &serde_json::Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
}

/// Commits created in the worktree that neither head contains and no later edit replaced.
fn kept_commits(ctx: &Ctx, change: &Change, log: &[Entry], new: ObjectId) -> Result<Vec<ObjectId>> {
    let mut candidates: Vec<ObjectId> = Vec::new();
    let mut seen = BTreeSet::new();
    let mut previous = None;
    // commits made by one rebase run, and the head it started from; only its last commit is a result. A detached rebase
    // logs no end, so a run that was quit halfway looks like a finished one: the commits up to the head the run started from
    // are dropped as candidates only when the head the run ended at has taken over their content (fixup, squash, reword).
    // A commit that the run did not replay (a quit, or a `drop`) stays a candidate.
    let mut run: Option<(Vec<ObjectId>, Option<ObjectId>)> = None;
    fn close(
        ctx: &Ctx,
        run: &mut Option<(Vec<ObjectId>, Option<ObjectId>)>,
        candidates: &mut Vec<ObjectId>,
        aborted: bool,
        end: Option<ObjectId>,
    ) -> Result<()> {
        if let Some((made, from)) = run.take() {
            let dropped = if aborted {
                made.len()
            } else {
                made.len().saturating_sub(1)
            };
            let dropped: BTreeSet<_> = made[..dropped].iter().copied().collect();
            candidates.retain(|c| !dropped.contains(c));
            if let (Some(from), Some(end), false) = (from, end, aborted) {
                // `from` is the top of everything the run could have replayed: when the end of the run has taken
                // over all of it, every commit below it was rewritten too
                if all_taken_over(ctx, from, end, Taken::Kept)? {
                    let mut left = Vec::new();
                    for c in candidates.drain(..) {
                        if c != from && !is_ancestor(&ctx.repo, c, from)? {
                            left.push(c);
                        }
                    }
                    *candidates = left;
                }
            }
        }
        Ok(())
    }
    for entry in log.iter().rev() {
        let kind = action(&entry.subject);
        let in_rebase = kind.contains("rebase");
        let count = candidates.len();
        if in_rebase && kind.ends_with("(start)") {
            close(ctx, &mut run, &mut candidates, false, previous)?;
            run = Some((Vec::new(), previous));
        } else if in_rebase && kind.ends_with("(abort)") {
            close(ctx, &mut run, &mut candidates, true, previous)?;
        } else if (in_rebase && kind.ends_with("(finish)")) || (!in_rebase && run.is_some()) {
            close(ctx, &mut run, &mut candidates, false, previous)?;
        }
        if kind == "commit (amend)" {
            candidates.retain(|c| Some(*c) != previous);
        }
        if kind == "absorb" {
            // the fold rewrote the HEAD it started on and every commit below it that it read
            let mut left = Vec::new();
            for c in candidates {
                if c != entry.old && !is_ancestor(&ctx.repo, c, entry.old).unwrap_or(false) {
                    left.push(c);
                }
            }
            candidates = left;
        }
        if candidates.len() != count {
            seen = candidates.iter().copied().collect();
        }
        if !moving(&entry.subject) && seen.insert(entry.new) {
            candidates.push(entry.new);
            if let (Some((made, _)), true) = (run.as_mut(), in_rebase) {
                made.push(entry.new);
            }
        }
        previous = Some(entry.new);
    }
    close(ctx, &mut run, &mut candidates, false, previous)?;

    let mut known: BTreeSet<ObjectId> = change.facts("kept").filter_map(|f| oid(&f["v"])).collect();
    for edge in change.facts("edge") {
        known.extend(oid(&edge["old"]));
        known.extend(oid(&edge["new"]));
        // a rebase of stw names what it replayed
        known.extend(
            edge["replayed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(oid),
        );
    }
    candidates.retain(|c| {
        !known.contains(c) && *c != change.head && *c != new && ctx.repo.find_commit(*c).is_ok()
    });
    // A commit below a head that the record already names (a kept commit, an old or new head of an edge) is part of that
    // head: the reflog lists the commits of a rewritten chain one by one, the record keeps only its tip.
    // A head that only moved HEAD says nothing about earlier commits.
    let new_is_work = origin(new, log) == "work";
    let head_is_work = change.facts("edge").any(|e| {
        oid(&e["new"]) == Some(change.head) && e["origin"].as_str().unwrap_or("work") == "work"
    });
    // A shared walk amortizes ancestry checks on a long replay. Stop at a
    // fixed budget per candidate: a single abandoned commit must not force a
    // walk through the entire history. Check the leftovers individually.
    if new_is_work {
        known.insert(new);
    }
    if head_is_work {
        known.insert(change.head);
    }
    let mut left: BTreeSet<_> = candidates.iter().copied().collect();
    if !left.is_empty() {
        let tips: Vec<_> = known
            .into_iter()
            .filter(|tip| ctx.repo.find_commit(*tip).is_ok())
            .collect();
        if !tips.is_empty() {
            let budget = left.len().saturating_mul(2);
            for entry in ctx.repo.rev_walk(tips.iter().copied()).all()?.take(budget) {
                left.remove(&entry?.id);
                if left.is_empty() {
                    break;
                }
            }
            for candidate in left.clone() {
                for tip in &tips {
                    if is_ancestor(&ctx.repo, candidate, *tip)? {
                        left.remove(&candidate);
                        break;
                    }
                }
            }
        }
    }
    let left: Vec<_> = candidates
        .into_iter()
        .filter(|c| left.contains(c))
        .collect();
    // nor does a commit below a head that a later edit replaced: the next command sees the same reflog
    let replaced: Vec<ObjectId> = change
        .facts("edge")
        .filter(|e| e["supersedes"].as_bool() == Some(true))
        .filter_map(|e| oid(&e["old"]))
        .collect();
    let mut still = Vec::new();
    for c in left {
        let mut gone = false;
        for old in &replaced {
            gone |= ctx.repo.find_commit(*old).is_ok() && is_ancestor(&ctx.repo, c, *old)?;
        }
        if !gone {
            still.push(c);
        }
    }
    let mut left = still;
    let base = change.base()?;
    if !left.is_empty() && new_is_work && is_ancestor(&ctx.repo, base, new)? {
        let here = without_merges(ctx, range_commits(&ctx.repo, new, base)?)?;
        let here: BTreeSet<ObjectId> = patch_ids(ctx, &here)?.into_iter().collect();
        let mut other = Vec::new();
        for c in left {
            if !commit_patch_id(&ctx.repo, c)?.is_some_and(|p| here.contains(&p)) {
                other.push(c);
            }
        }
        left = other;
    }
    let mut tips = Vec::new();
    for c in &left {
        let mut covered = false;
        for other in &left {
            covered |= other != c && is_ancestor(&ctx.repo, *c, *other)?;
        }
        if !covered {
            tips.push(*c);
        }
    }
    tips.truncate(KEPT_LIMIT);
    Ok(tips)
}

/// The key of the local record that holds the rebase in progress.
pub(super) const REBASE_NOTE: &str = "rebase_note";

/// The record of a change after its worktree was looked at, not yet written.
pub struct Update {
    pub change: Change,
    /// The kind of the new edge; `None` when HEAD is the recorded head.
    pub kind: Option<&'static str>,
    /// New `pred/<n>` refs.
    pub preds: Vec<(usize, ObjectId)>,
    pub changed: bool,
    /// A base that the head shows and that was not recorded: commits below it could be work of the change.
    pub held: Option<ObjectId>,
}

impl Update {
    /// Nothing to add.
    pub fn none(change: &Change) -> Update {
        Update {
            change: change.clone(),
            kind: None,
            preds: Vec::new(),
            changed: false,
            held: None,
        }
    }

    /// `change rebase` notes what it is about to do before it moves the worktree. When it was stopped after the move,
    /// the command that records the new head finds the note and records the rebase as the finished one would have.
    fn finish_rebase(&mut self, head: ObjectId, log: &[Entry]) {
        let oid = |v: &serde_json::Value| ObjectId::from_hex(v.as_str()?.as_bytes()).ok();
        let Some(note) = self.change.local.get(REBASE_NOTE).cloned() else {
            return;
        };
        if self.kind.is_none() {
            return;
        }
        if oid(&note["head"]) != Some(head) {
            // the worktree was at the rebased head and went on from there: the conflicts of that head go along
            if let Some(seen) = oid(&note["head"]).filter(|seen| log.iter().any(|e| e.new == *seen))
            {
                self.change.add_fact(
                    "conflicted-head",
                    serde_json::json!({"v": seen.to_string()}),
                );
                self.change.local.remove(REBASE_NOTE);
            }
            return;
        }
        let replaced: Vec<ObjectId> = note["replaced"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(oid)
            .collect();
        if let Some(onto) = oid(&note["onto"]) {
            self.mark_rebased(onto, &replaced);
            self.change.local.remove(REBASE_NOTE);
        }
    }

    /// The edge is a rebase that stw made itself onto `onto`: it replaces the old head.
    pub fn mark_rebased(&mut self, onto: ObjectId, replayed: &[ObjectId]) {
        let Some(facts) = self.change.meta["facts"].as_array_mut() else {
            return;
        };
        if let Some(edge) = facts.iter_mut().rev().find(|f| f["k"] == "edge") {
            edge["kind"] = json!("rebase");
            edge["origin"] = json!("work");
            edge["supersedes"] = json!(true);
            edge["replayed"] = json!(replayed.iter().map(ToString::to_string).collect::<Vec<_>>());
        }
        facts.retain(|f| !(f["k"] == "base" && f["v"] == onto.to_string()));
        self.change
            .add_fact("base", json!({"v": onto.to_string(), "why": "rebase"}));
        self.kind = Some("rebase");
        // the old head is kept: it was not an ancestor of the new one
        self.changed = true;
    }

    /// The edge is the result of `change resolve`: it replaces the old head. It reads like a rebase of stw, and names the
    /// conflict commits that it leaves behind and the last commit that was computed, above which are one's own.
    pub fn mark_resolved(&mut self, before: &Change, done: &serde_json::Value) -> Result<()> {
        let Some(facts) = self.change.meta["facts"].as_array_mut() else {
            return Ok(());
        };
        if let Some(edge) = facts.iter_mut().rev().find(|f| f["k"] == "edge") {
            edge["kind"] = json!("rebase");
            edge["origin"] = json!("work");
            edge["supersedes"] = json!(true);
            if let Some(inputs) = done.get("replay_inputs") {
                edge["replay_inputs"] = inputs.clone();
            }
            for key in ["replayed", "resolves", "derived"] {
                let from = if key == "replayed" { "replaced" } else { key };
                edge[key] = done[from].clone();
            }
        }
        // Resolving replays the conflict series on its existing base. A rebase
        // edge clears the patch-set base until a following fact confirms it.
        if !base_unbound(before) && base_unbound(&self.change) {
            self.change.add_fact(
                "base",
                json!({"v": before.base()?.to_string(), "why": "rebase"}),
            );
        }
        self.kind = Some("rebase");
        self.changed = true;
        Ok(())
    }

    /// A rewrite edge leaves readers without a base until a base fact follows it: where the recorded one still
    /// bounds the work (`trailer::bounds_work`), it is written again with the edge.
    pub fn confirm_base(&mut self, ctx: &Ctx, pending: &[ObjectId]) -> Result<()> {
        if self.kind == Some("rewrite")
            && base_unbound(&self.change)
            && super::trailer::bounds_work(
                ctx,
                &self.change.id,
                self.change.base()?,
                self.change.head,
                pending,
            )?
        {
            let base = self.change.base()?.to_string();
            self.change
                .add_fact("base", json!({"v": base, "why": "rewrite"}));
        }
        Ok(())
    }

    /// The owner named the base (`save --base`): a new base fact, unless readers know it as the base already.
    pub fn set_base(&mut self, base: ObjectId) -> Result<()> {
        if self.change.base()? != base || base_unbound(&self.change) {
            self.change
                .add_fact("base", json!({"v": base.to_string(), "why": "explicit"}));
            self.changed = true;
        }
        Ok(())
    }

    /// The edge was found by a command that was not `save`.
    pub fn mark_detected(&mut self) {
        if self.kind.is_none() {
            return;
        }
        if let Some(facts) = self.change.meta["facts"].as_array_mut() {
            if let Some(edge) = facts.iter_mut().rev().find(|f| f["k"] == "edge") {
                edge["detected"] = json!(true);
            }
        }
    }
}

/// Why an edit replaces the old head, or `None` when the old head stays work of its own. An edit replaces
/// the old head only if it is recognisably the same work: commit on top, amend, rebase, or a rewrite that
/// keeps the tree; a reflog that shows an amend, or folds and rebases from the old head (`replaced_by_work`), counts too.
/// `save` and `repair` both ask here.
fn replaces(
    ctx: &Ctx,
    log: &[Entry],
    old: ObjectId,
    head: ObjectId,
    origin: &str,
    class: &Class,
) -> Result<Option<&'static str>> {
    if class.kind == "commit" {
        return Ok(Some("commit on top"));
    }
    if matches!(class.kind, "amend" | "rebase") && class.same_patches {
        return Ok(Some("same patches"));
    }
    if class.kind == "rewrite"
        && ctx.repo.find_commit(head)?.tree_id()? == ctx.repo.find_commit(old)?.tree_id()?
    {
        return Ok(Some("same tree"));
    }
    if origin == "work" {
        if class.kind == "amend" && amend_evidence(log, head, old) {
            return Ok(Some("amend in the reflog"));
        }
        // the reflog from the new head back through commits, folds and rebases reaches the old head
        if replaced_by_work(ctx, log, head, old)? {
            return Ok(Some("folds and rebases in the reflog"));
        }
    }
    Ok(None)
}

/// An edge that was stored as no replacement and is one by today's rules.
pub struct Healed {
    pub old: ObjectId,
    pub new: ObjectId,
    pub kind: &'static str,
    pub evidence: &'static str,
}

/// Every edge of the record that says `supersedes: false` is judged again with the rules of `save`, the
/// base it had then and the reflog of the worktree. An edge that is proved a replacement turns to `true`;
/// no edge turns the other way, and no head, fact or commit is added. Writes nothing.
pub fn repair(ctx: &Ctx, change: &Change, log: &[Entry]) -> Result<(Change, Vec<Healed>)> {
    let mut next = change.clone();
    let mut healed = Vec::new();
    let mut base = None;
    let facts = next.meta["facts"].as_array_mut().into_iter().flatten();
    for fact in facts {
        if fact["k"] == "base" {
            base = oid(&fact["v"]).or(base);
        }
        if fact["k"] != "edge"
            || fact["supersedes"].as_bool() != Some(false)
            || fact["origin"].as_str() != Some("work")
        {
            continue;
        }
        let (Some(old), Some(new), Some(base)) = (oid(&fact["old"]), oid(&fact["new"]), base)
        else {
            continue;
        };
        // objects that are gone cannot be judged
        if [old, new, base]
            .iter()
            .any(|c| ctx.repo.find_commit(*c).is_err())
        {
            continue;
        }
        let class = classify(ctx, base, old, new)?;
        if let Some(evidence) = replaces(ctx, log, old, new, "work", &class)? {
            fact["supersedes"] = json!(true);
            fact["repaired"] = json!({"evidence": evidence, "at": super::store::now()});
            healed.push(Healed {
                old,
                new,
                kind: class.kind,
                evidence,
            });
        }
    }
    Ok((next, healed))
}

/// A worktree head that an edge of the change already named would be a second edge to that head, and the sequence of
/// patch sets would repeat it (the base too: the first move to it is saved, the second is not). `save` and `abandon`
/// call this; `land` reads the worktree as it is (a checkout back to the work head is normal there) and refuses a
/// worktree that is not at the work head by itself.
pub fn refuse_repeat(change: &Change, head: ObjectId) -> Result<()> {
    if head != change.head
        && change
            .facts("edge")
            .any(|edge| oid(&edge["new"]) == Some(head))
    {
        return Err(Refusal::new(
            "head-seen-before",
            format!(
                "the worktree head {head} is an earlier head of {}; saving would record it twice. \
                 Reset the worktree to the recorded head {} and commit the new work on top",
                change.id, change.head
            ),
            format!("stw change show {}", change.id),
        )
        .into());
    }
    Ok(())
}

/// An edge that moves or rewrites the work follows the last base fact: readers do not assume the old base then.
fn base_unbound(change: &Change) -> bool {
    change.meta["facts"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
        .take_while(|fact| fact["k"] != "base")
        .any(|fact| {
            fact["k"] == "edge"
                && matches!(fact["kind"].as_str(), Some("move" | "rewrite" | "rebase"))
        })
}

/// Where a rewrite or an amend leaves the base.
enum Base {
    Stays,
    /// The work stands on this commit now.
    Moved(ObjectId),
    /// The head shows this base, but commits below it could be work of the change (`trailer::drops_work`).
    Held(ObjectId),
}

/// The base after a rewrite or an amend from `old` to `head`. It stays when the head shows no single base
/// (`own_base`) or one that carries the `Stw-Id` of this Change. While `base` is on the head, only a move onto new
/// ground counts: a commit that `old` had is none (a plain amend, or a base that `--base` set deeper).
fn moved_base(ctx: &Ctx, cid: &str, base: ObjectId, old: ObjectId, head: ObjectId) -> Result<Base> {
    let Some(own) = super::trailer::own_base(ctx, cid, head)? else {
        return Ok(Base::Stays);
    };
    let on_head = is_ancestor(&ctx.repo, base, head)?;
    if own == base
        || (on_head && is_ancestor(&ctx.repo, own, old)?)
        || super::save::carries_id(ctx, cid, own)?
    {
        return Ok(Base::Stays);
    }
    Ok(
        if super::trailer::drops_work(ctx, cid, base, own, on_head)? {
            Base::Held(own)
        } else {
            Base::Moved(own)
        },
    )
}

/// The first free number of `pred/<n>`: every ref so far came with a fact of one of these kinds.
pub fn next_pred(change: &Change) -> usize {
    ["edge", "kept", "discarded"]
        .iter()
        .map(|kind| change.facts(kind).count())
        .sum()
}

/// The facts that `head` adds to the change. Writes nothing.
pub fn update(ctx: &Ctx, change: &Change, head: ObjectId, log: &[Entry]) -> Result<Update> {
    let mut next = change.clone();
    let mut number = next_pred(change);
    let mut preds = Vec::new();
    let kept = kept_commits(ctx, change, log, head)?;
    let old = change.head;
    let mut kind = None;
    let mut held = None;
    if head != old {
        let base = change.base()?;
        let origin = origin(head, log);
        let mut class = classify(ctx, base, old, head)?;
        if origin == "foreign" {
            class.kind = "move";
            class.base = None;
        }
        let supersedes = replaces(ctx, log, old, head, origin, &class)?.is_some();
        next.add_fact(
            "edge",
            json!({"old": old.to_string(), "new": head.to_string(), "kind": class.kind,
                   "detected": false, "origin": origin, "supersedes": supersedes}),
        );
        if class.kind != "commit" {
            preds.push((number, old));
            number += 1;
        }
        if change.value("first").is_none()
            && head != base
            && origin != "foreign"
            && is_ancestor(&ctx.repo, base, head)?
        {
            if let Some(first) = range_commits(&ctx.repo, head, base)?.last() {
                next.add_fact("first", json!({"v": first.to_string()}));
            }
        }
        if let Some(base) = class.base {
            next.add_fact("base", json!({"v": base.to_string(), "why": "rebase"}));
        } else if matches!(class.kind, "rewrite" | "amend") {
            // the base the work stands on now is written with the head, in this one update
            match moved_base(ctx, &change.id, base, old, head)? {
                Base::Stays => {}
                Base::Held(own) => held = Some(own),
                Base::Moved(own) => {
                    next.add_fact("base", json!({"v": own.to_string(), "why": "rewrite"}));
                    // the first commit of the record is the lowest commit above the new base
                    if let Some(first) = range_commits(&ctx.repo, head, own)?.last() {
                        next.add_fact("first", json!({"v": first.to_string()}));
                    }
                }
            }
        }
        // Selecting an older patch set can also select a different base.
        // Persist it alongside the new edge unless a rewrite set its own.
        if next.value("base") == change.value("base")
            && next.value("base") != Some(base.to_string().as_str())
        {
            next.add_fact("base", json!({"v": base.to_string(), "why": "selection"}));
        }
        next.head = head;
        kind = Some(class.kind);
    }
    for c in &kept {
        next.add_fact("kept", json!({"v": c.to_string()}));
        preds.push((number, *c));
        number += 1;
    }
    let mut update = Update {
        changed: kind.is_some() || !kept.is_empty(),
        change: next,
        kind,
        preds,
        held,
    };
    update.finish_rebase(head, log);
    update.confirm_base(ctx, &[])?;
    Ok(update)
}
