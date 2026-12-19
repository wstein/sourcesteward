//! Is the work of a head already in a target? Ancestor, patch ids, or the changed paths are the same,
//! as the spike proves it. A proof never accepts different content.
use std::collections::{BTreeMap, BTreeSet};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{Change, Ctx};
use super::{Refusal, Result};
use crate::patch_id::commit_patch_id;
use crate::repo::{is_ancestor, range_commits};

/// The tips of the work made in this change. A head that only moved HEAD there does not count.
pub fn work_heads(ctx: &Ctx, change: &Change) -> Result<Vec<ObjectId>> {
    let oid = |v: &Value| {
        v.as_str()
            .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
    };
    let mut live: Vec<ObjectId> = Vec::new();
    for fact in change.meta["facts"].as_array().into_iter().flatten() {
        if fact["k"] == "edge" {
            match fact["origin"].as_str().unwrap_or("work") {
                "unknown" => {
                    return Err(Refusal::new(
                        "origin-unknown",
                        "the workspace has no HEAD reflog: its own commits cannot be told from a moved HEAD",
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
        } else if fact["k"] == "kept" {
            live.extend(oid(&fact["v"]));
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
    Ok(tips)
}

/// The tips of a landing that names the reviewed head: when that head is the saved head of the change,
/// an older tip that the record keeps as a saved predecessor (an edge that was left, a kept commit) is
/// no second work. Any other tip stays one.
pub fn without_saved_predecessors(
    stored: &Change,
    tips: Vec<ObjectId>,
    reviewed: ObjectId,
) -> Vec<ObjectId> {
    if reviewed != stored.head || !tips.contains(&reviewed) {
        return tips;
    }
    let oid = |v: &Value| {
        v.as_str()
            .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
    };
    let mut saved: BTreeSet<ObjectId> = stored
        .facts("edge")
        .filter(|e| e["kind"] != "commit")
        .filter_map(|e| oid(&e["old"]))
        .collect();
    saved.extend(stored.facts("kept").filter_map(|f| oid(&f["v"])));
    tips.into_iter()
        .filter(|tip| *tip == reviewed || !saved.contains(tip))
        .collect()
}

/// What a path holds: mode and object.
pub type Entry = Option<(u16, ObjectId)>;

pub fn entry(ctx: &Ctx, commit: ObjectId, path: &[u8]) -> Result<Entry> {
    let tree = ctx.repo.find_commit(commit)?.tree()?;
    let found = tree.lookup_entry(path.split(|b| *b == b'/'))?;
    Ok(found.map(|e| (e.mode().value(), e.object_id())))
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
    for path in &paths {
        let mode = |c| -> Result<Option<u16>> { Ok(entry(ctx, c, path)?.map(|e| e.0)) };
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
    if let Some(commits) = by_patch_id(ctx, base, head, against)? {
        return Ok(Ok(
            json!({"kind": "patch-id", "against": target, "commits": commits}),
        ));
    }
    let paths = changed_paths(ctx, base, head)?;
    let mut differing = BTreeMap::new();
    for path in &paths {
        if entry(ctx, head, path)? != entry(ctx, against, path)? {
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
