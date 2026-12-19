//! The edge from the recorded head of a change to the head of its worktree, as the spike decides it:
//! what kind of edit it was, whether the worktree made the commit, whether it replaces the old head,
//! and which commits that HEAD left behind are kept. The heuristic labels; it proves nothing.
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use gix::ObjectId;
use serde_json::json;

use super::proof::{changed_paths, entry};
use super::store::{Change, Ctx};
use super::Result;
use crate::patch_id::commit_patch_id;
use crate::repo::{is_ancestor, range_commits};

/// Entries of the HEAD reflog that are read, newest first.
const REFLOG_LIMIT: usize = 1000;
/// Commits that one call keeps at most.
const KEPT_LIMIT: usize = 20;

pub struct Entry {
    pub old: ObjectId,
    pub new: ObjectId,
    pub subject: String,
}

/// The HEAD reflog of a worktree, newest first.
pub fn reflog(admin: &Path) -> Vec<Entry> {
    let bytes = fs::read(admin.join("logs/HEAD")).unwrap_or_default();
    String::from_utf8_lossy(&bytes)
        .lines()
        .rev()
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
        .take(REFLOG_LIMIT)
        .collect()
}

fn action(subject: &str) -> &str {
    subject.split(':').next().unwrap_or("")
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

/// `work`: this worktree created the commit; `foreign`: HEAD only moved there; `unknown`: no reflog.
fn origin(sha: ObjectId, log: &[Entry]) -> &'static str {
    if log.is_empty() {
        "unknown"
    } else if log.iter().any(|e| e.new == sha && !moving(&e.subject)) {
        "work"
    } else {
        "foreign"
    }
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

/// The head that the commits on top of `head` were made on: the reflog is followed down through `commit` entries, so a
/// commit made after a rebase does not hide the rebase. A head that is no commit entry is its own answer.
fn beneath_commits(log: &[Entry], head: ObjectId) -> ObjectId {
    let mut at = head;
    let mut seen = BTreeSet::new();
    while seen.insert(at) {
        match log.iter().find(|e| e.new == at && !moving(&e.subject)) {
            Some(e) if action(&e.subject).starts_with("commit") => at = e.old,
            _ => break,
        }
    }
    at
}

/// `stw change absorb` made `new` from `old`, perhaps in several steps: the reflog is followed from `new` back through
/// folds (`absorb`) and commits to `old` or to a commit above it. At least one fold must stand on the way; a fold
/// replaces every commit it read, so the old head is not a second tip.
fn absorb_evidence(ctx: &Ctx, log: &[Entry], new: ObjectId, old: ObjectId) -> Result<bool> {
    let mut at = new;
    let mut folded = false;
    let mut seen = BTreeSet::new();
    // a HEAD value can recur (reset): each is visited once, which also ends a cycle
    while seen.insert(at) {
        let Some(entry) = log.iter().find(|e| e.new == at && !moving(&e.subject)) else {
            return Ok(false);
        };
        let kind = action(&entry.subject);
        if kind != "absorb" && !kind.starts_with("commit") {
            return Ok(false);
        }
        folded |= kind == "absorb";
        at = entry.old;
        if folded && (at == old || is_ancestor(&ctx.repo, old, at)?) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// `new` is the result of a rebase that started on the old head (or on work containing it).
fn rebase_evidence(ctx: &Ctx, log: &[Entry], new: ObjectId, old: ObjectId) -> Result<bool> {
    let Some(at) = log
        .iter()
        .position(|e| e.new == new && !moving(&e.subject) && action(&e.subject).contains("rebase"))
    else {
        return Ok(false);
    };
    for j in at + 1..log.len() {
        let kind = action(&log[j].subject);
        if kind.ends_with("(abort)") {
            return Ok(false);
        }
        if kind.contains("rebase") && kind.ends_with("(start)") {
            return match log.get(j + 1) {
                Some(before) => Ok(before.new == old || is_ancestor(&ctx.repo, old, before.new)?),
                None => Ok(false),
            };
        }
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

/// Has a rebase that ended at `new` taken over every commit of `old`? Each one is there with the same
/// patch or with the same author and message, or the paths it changed are now what `old` had there
/// (`fixup`, `squash`). A new commit stands for one old commit only. A commit that was dropped, or not
/// reached, is none of these.
fn all_taken_over(ctx: &Ctx, old: ObjectId, new: ObjectId) -> Result<bool> {
    let Ok(Some(base)) = ctx.repo.merge_base(old, new) else {
        return Ok(false);
    };
    let base = base.detach();
    let mut theirs = Vec::new();
    for commit in without_merges(ctx, range_commits(&ctx.repo, new, base)?)? {
        theirs.push((commit_patch_id(&ctx.repo, commit)?, written(ctx, commit)?));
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
    for commit in left {
        let text = written(ctx, commit)?;
        if let Some(at) = theirs.iter().position(|t| t.1 == text) {
            theirs.remove(at);
            continue;
        }
        let Some(parent) = parent_of(ctx, commit)? else {
            return Ok(false);
        };
        for path in changed_paths(ctx, parent, commit)? {
            if entry(ctx, old, &path)? != entry(ctx, new, &path)? {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn oid(value: &serde_json::Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
}

/// Commits created in the worktree that neither head contains and no later edit replaced.
fn kept_commits(ctx: &Ctx, change: &Change, log: &[Entry], new: ObjectId) -> Result<Vec<ObjectId>> {
    let mut candidates: Vec<ObjectId> = Vec::new();
    let mut previous = None;
    // commits made by one rebase run; only its last one is a result
    let mut run: Option<Vec<ObjectId>> = None;
    fn close(run: &mut Option<Vec<ObjectId>>, candidates: &mut Vec<ObjectId>, aborted: bool) {
        if let Some(made) = run.take() {
            let dropped = if aborted {
                made.len()
            } else {
                made.len().saturating_sub(1)
            };
            candidates.retain(|c| !made[..dropped].contains(c));
        }
    }
    for entry in log.iter().rev() {
        let kind = action(&entry.subject);
        let in_rebase = kind.contains("rebase");
        if in_rebase && kind.ends_with("(start)") {
            close(&mut run, &mut candidates, false);
            run = Some(Vec::new());
        } else if in_rebase && kind.ends_with("(abort)") {
            close(&mut run, &mut candidates, true);
        } else if (in_rebase && kind.ends_with("(finish)")) || (!in_rebase && run.is_some()) {
            close(&mut run, &mut candidates, false);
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
        if !moving(&entry.subject) && !candidates.contains(&entry.new) {
            candidates.push(entry.new);
            if let (Some(made), true) = (run.as_mut(), in_rebase) {
                made.push(entry.new);
            }
        }
        previous = Some(entry.new);
    }
    close(&mut run, &mut candidates, false);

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
    // A head that only moved HEAD says nothing about earlier commits.
    let new_is_work = origin(new, log) == "work";
    let head_is_work = change.facts("edge").any(|e| {
        oid(&e["new"]) == Some(change.head) && e["origin"].as_str().unwrap_or("work") == "work"
    });
    let mut left = Vec::new();
    for c in candidates {
        let contained = (new_is_work && is_ancestor(&ctx.repo, c, new)?)
            || (head_is_work && is_ancestor(&ctx.repo, c, change.head)?);
        if !contained {
            left.push(c);
        }
    }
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

/// The record of a change after its worktree was looked at, not yet written.
pub struct Update {
    pub change: Change,
    /// The kind of the new edge; `None` when HEAD is the recorded head.
    pub kind: Option<&'static str>,
    /// New `pred/<n>` refs.
    pub preds: Vec<(usize, ObjectId)>,
    pub changed: bool,
}

impl Update {
    /// Nothing to add.
    pub fn none(change: &Change) -> Update {
        Update {
            change: change.clone(),
            kind: None,
            preds: Vec::new(),
            changed: false,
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

    /// The owner named the base (`save --base`): a new base fact, unless it is the base already.
    pub fn set_base(&mut self, base: ObjectId) -> Result<()> {
        if self.change.base()? != base {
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

/// The facts that `head` adds to the change. Writes nothing.
pub fn update(ctx: &Ctx, change: &Change, head: ObjectId, log: &[Entry]) -> Result<Update> {
    let mut next = change.clone();
    let mut number = change.facts("edge").count() + change.facts("kept").count();
    let mut preds = Vec::new();
    let kept = kept_commits(ctx, change, log, head)?;
    let old = change.head;
    let mut kind = None;
    if head != old {
        let base = change.base()?;
        let origin = origin(head, log);
        let mut class = classify(ctx, base, old, head)?;
        if origin == "foreign" {
            class.kind = "move";
            class.base = None;
        }
        // An edit replaces the old head only if it is recognisably the same work: commit on top,
        // amend, rebase, or a rewrite that keeps the tree. Anything else leaves the old head as work.
        let mut supersedes = class.kind == "commit"
            || (matches!(class.kind, "amend" | "rebase") && class.same_patches)
            || (class.kind == "rewrite"
                && ctx.repo.find_commit(head)?.tree_id()?
                    == ctx.repo.find_commit(old)?.tree_id()?);
        if !supersedes && origin == "work" {
            supersedes = (class.kind == "amend" && amend_evidence(log, head, old))
                // a detached rebase logs no end: `rebase --quit` halfway looks like a finished one
                || (rebase_evidence(ctx, log, beneath_commits(log, head), old)?
                    && all_taken_over(ctx, old, head)?)
                || (matches!(class.kind, "amend" | "rewrite") && absorb_evidence(ctx, log, head, old)?);
        }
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
        }
        next.head = head;
        kind = Some(class.kind);
    }
    for c in &kept {
        next.add_fact("kept", json!({"v": c.to_string()}));
        preds.push((number, *c));
        number += 1;
    }
    Ok(Update {
        changed: kind.is_some() || !kept.is_empty(),
        change: next,
        kind,
        preds,
    })
}
