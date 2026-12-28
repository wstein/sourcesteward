//! Is the work of a head already in a target? Ancestor, patch ids, or the changed paths are the same,
//! as the spike proves it. A proof never accepts different content.
use std::collections::{BTreeMap, BTreeSet};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{Change, Ctx};
use super::{Refusal, Result};
use crate::patch_id::commit_patch_id;
use crate::repo::{is_ancestor, range_commits};

/// The refusal code of `land` and `publish` when the work heads of a change are not exactly its saved head.
pub const SEVERAL_WORK_HEADS: &str = "several-work-heads";

/// Why the saved head of a change cannot be the one work head, with the codes that `land` uses. `None`: it is.
pub fn head_blocker(tips: &[ObjectId], head: ObjectId) -> Option<&'static str> {
    match tips {
        [] => Some("no-commits"),
        [tip] if *tip == head => None,
        [_] => Some("work-head-mismatch"),
        _ => Some(SEVERAL_WORK_HEADS),
    }
}

/// The tips of the work made in this change. A head that only moved HEAD there does not count.
pub fn work_heads(ctx: &Ctx, change: &Change) -> Result<Vec<ObjectId>> {
    let oid = |v: &Value| {
        v.as_str()
            .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
    };
    let mut live: Vec<ObjectId> = Vec::new();
    let mut kept: BTreeSet<ObjectId> = BTreeSet::new();
    // Follow the selected line backwards, including a save made after
    // checkout of an earlier patch set. Replay its edges in record order
    // so parallel work and explicit keep/discard decisions still apply.
    let facts = change.meta["facts"].as_array().into_iter().flatten();
    let mut previous = Some(change.head);
    let mut active = Vec::new();
    for fact in facts.rev() {
        if fact["k"] == "edge" && change.meta["current"].is_number() {
            if oid(&fact["new"]) != previous {
                continue;
            }
            previous = oid(&fact["old"]);
        }
        active.push(fact);
    }
    for fact in active.into_iter().rev() {
        if fact["k"] == "edge" {
            match fact["origin"].as_str().unwrap_or("work") {
                "unknown" => {
                    return Err(Refusal::new(
                        "origin-unknown",
                        "the worktree has no HEAD reflog: its own commits cannot be told from a moved HEAD",
                        format!("stw change show {}", change.id),
                    ))
                }
                "work" => {
                    if fact["supersedes"].as_bool().unwrap_or(true) {
                        live.retain(|c| Some(*c) != oid(&fact["old"]));
                    }
                    live.extend(oid(&fact["new"]));
                }
                _ => {}
            }
        } else if fact["k"] == "discarded" {
            // `repair --discard-head`: that head and what lies below it is no work any more
            if let Some(gone) = oid(&fact["v"]) {
                let mut left = Vec::new();
                for c in live {
                    if c != gone && !is_ancestor(&ctx.repo, c, gone)? {
                        left.push(c);
                    }
                }
                live = left;
            }
        } else if fact["k"] == "kept" {
            live.extend(oid(&fact["v"]));
            kept.extend(oid(&fact["v"]));
        }
    }
    let mut seen = BTreeSet::new();
    live.retain(|c| seen.insert(*c));
    let mut tips = Vec::new();
    for c in &live {
        let mut covered = false;
        for other in &live {
            covered |= other != c && is_ancestor(&ctx.repo, *c, *other)?;
        }
        if !covered {
            tips.push(*c);
        }
    }
    // A commit that was only kept (a rewrite of it was not seen) is no work of its own when a tip that is not kept takes over
    // every commit of it: the same patch, the same author and message, or the same content of every path.
    let mut work = Vec::new();
    for tip in &tips {
        let mut taken = false;
        if kept.contains(tip) {
            for other in tips.iter().filter(|other| !kept.contains(*other)) {
                taken |=
                    super::edges::all_taken_over(ctx, *tip, *other, super::edges::Taken::Kept)?;
            }
        }
        if !taken {
            work.push(*tip);
        }
    }
    Ok(work)
}

/// What a path holds: mode and object.
pub type Entry = Option<(u16, ObjectId)>;

pub fn entry(ctx: &Ctx, commit: ObjectId, path: &[u8]) -> Result<Entry> {
    let tree = ctx.repo.find_commit(commit)?.tree()?;
    let found = tree.lookup_entry(path.split(|b| *b == b'/'))?;
    Ok(found.map(|e| (e.mode().value(), e.object_id())))
}

/// The entries in one directory, by their raw Git names.
type Directory = BTreeMap<Vec<u8>, (gix::objs::tree::EntryMode, ObjectId)>;

/// Index the immediate children of each visited directory once per proof.
/// A missing file and a directory at that same path are different entries.
#[derive(Default)]
struct ProofTrees {
    directories: BTreeMap<ObjectId, Directory>,
}

impl ProofTrees {
    fn lookup(&mut self, ctx: &Ctx, mut tree: ObjectId, path: &[u8]) -> Result<Entry> {
        let mut parts = path.split(|byte| *byte == b'/').peekable();
        while let Some(name) = parts.next() {
            let directory = match self.directories.entry(tree) {
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    let mut children = BTreeMap::new();
                    for item in ctx.repo.find_tree(tree)?.iter() {
                        let item = item?;
                        children
                            .insert(item.filename().to_vec(), (item.mode(), item.id().detach()));
                    }
                    slot.insert(children)
                }
            };
            let Some(&(mode, object)) = directory.get(name) else {
                return Ok(None);
            };
            if parts.peek().is_none() {
                return Ok(Some((mode.value(), object)));
            }
            if !mode.is_tree() {
                return Ok(None);
            }
            tree = object;
        }
        Ok(None)
    }
}

/// The paths of the files that differ between two commits, without rename detection.
pub fn changed_paths(ctx: &Ctx, old: ObjectId, new: ObjectId) -> Result<BTreeSet<Vec<u8>>> {
    use gix::diff::tree_with_rewrites::Change as Diff;
    let old = ctx.repo.find_commit(old)?.tree()?;
    let new = ctx.repo.find_commit(new)?.tree()?;
    let options = gix::diff::Options::default().with_rewrites(None);
    let mut out = BTreeSet::new();
    for change in ctx.repo.diff_tree_to_tree(&old, &new, options)? {
        let (location, mode) = match &change {
            Diff::Addition {
                location,
                entry_mode,
                ..
            }
            | Diff::Deletion {
                location,
                entry_mode,
                ..
            }
            | Diff::Modification {
                location,
                entry_mode,
                ..
            }
            | Diff::Rewrite {
                location,
                entry_mode,
                ..
            } => (location, entry_mode),
        };
        if !mode.is_tree() {
            out.insert(location.to_vec());
        }
    }
    Ok(out)
}

fn patch_ids(ctx: &Ctx, commits: &[ObjectId]) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for commit in commits {
        if ctx.repo.find_commit(*commit)?.parent_ids().count() < 2 {
            out.extend(commit_patch_id(&ctx.repo, *commit)?);
        }
    }
    Ok(out)
}

/// Every commit has the same patch in `merge base..against`, and the same names and modes changed there.
fn by_patch_id(
    ctx: &Ctx,
    trees: &mut ProofTrees,
    base: ObjectId,
    head: ObjectId,
    against: ObjectId,
) -> Result<Option<usize>> {
    let own_commits = range_commits(&ctx.repo, head, base)?;
    for commit in &own_commits {
        // a merge may hold content that no patch id sees
        if ctx.repo.find_commit(*commit)?.parent_ids().count() > 1 {
            return Ok(None);
        }
    }
    let own = patch_ids(ctx, &own_commits)?;
    let theirs: BTreeSet<ObjectId> = patch_ids(ctx, &range_commits(&ctx.repo, against, base)?)?
        .into_iter()
        .collect();
    if own.is_empty() || !own.iter().all(|p| theirs.contains(p)) {
        return Ok(None);
    }
    let paths = changed_paths(ctx, base, head)?;
    if !paths.is_subset(&changed_paths(ctx, base, against)?) {
        return Ok(None);
    }
    // a patch id does not carry a mode
    let root = |id| -> Result<ObjectId> { Ok(ctx.repo.find_commit(id)?.tree_id()?.detach()) };
    let (base, head, against) = (root(base)?, root(head)?, root(against)?);
    for path in &paths {
        let mut mode = |c| -> Result<Option<u16>> { Ok(trees.lookup(ctx, c, path)?.map(|e| e.0)) };
        let after = mode(head)?;
        if mode(base)? != after && mode(against)? != after {
            return Ok(None);
        }
    }
    Ok(Some(own.len()))
}

/// The proof that `head` is in `against`, or why there is none.
pub fn proof(
    ctx: &Ctx,
    head: ObjectId,
    against: ObjectId,
) -> Result<std::result::Result<Value, String>> {
    let target = against.to_string();
    if is_ancestor(&ctx.repo, head, against)? {
        return Ok(Ok(json!({"kind": "ancestor", "against": target})));
    }
    let Ok(Some(base)) = ctx.repo.merge_base(head, against) else {
        return Ok(Err("there is no merge base".to_string()));
    };
    let base = base.detach();
    let mut trees = ProofTrees::default();
    if let Some(commits) = by_patch_id(ctx, &mut trees, base, head, against)? {
        return Ok(Ok(
            json!({"kind": "patch-id", "against": target, "commits": commits}),
        ));
    }
    let paths = changed_paths(ctx, base, head)?;
    let head = ctx.repo.find_commit(head)?.tree_id()?.detach();
    let target_tree = ctx.repo.find_commit(against)?.tree_id()?.detach();
    let mut differing = BTreeMap::new();
    for path in &paths {
        if trees.lookup(ctx, head, path)? != trees.lookup(ctx, target_tree, path)? {
            differing.insert(path.clone(), ());
        }
    }
    let lossy = |p: &Vec<u8>| String::from_utf8_lossy(p).into_owned();
    if !paths.is_empty() && differing.is_empty() {
        return Ok(Ok(json!({"kind": "tree", "against": target,
            "paths": paths.iter().map(lossy).collect::<Vec<_>>()})));
    }
    let shown: Vec<String> = differing.keys().take(10).map(lossy).collect();
    Ok(Err(if shown.is_empty() {
        "the work changes no file".to_string()
    } else {
        format!("these paths differ: {}", shown.join(", "))
    }))
}
