//! What a conflict blocks. Every way of work to a target asks [`require_none`] about all commits that would arrive
//! there, whatever Change they belong to: none may be a conflict commit, and none may bring a left-over conflict
//! marker. And no CLEAR moves over a conflict.
use std::collections::BTreeMap;

use gix::ObjectId;

use super::{conflict_records, store::Ctx, Refusal, Result};
use crate::conflicts::record::{decode_path, Record, State};
use crate::repo::is_ancestor;

/// The branches that work is integrated into, seen from `remote`: its main, master and HEAD branch, else the local
/// main and master.
pub(super) fn integration_tips(ctx: &Ctx, remote: &str) -> Result<Vec<ObjectId>> {
    let tips = |names: &[String]| -> Result<Vec<ObjectId>> {
        let mut found = Vec::new();
        for name in names {
            // a symbolic HEAD of a remote names one of the other two, or nothing that is here
            if let Ok(Some(tip)) = ctx.reference(name) {
                found.push(tip);
            }
        }
        Ok(found)
    };
    let remote = ["HEAD", "main", "master"].map(|name| format!("refs/remotes/{remote}/{name}"));
    let found = tips(&remote)?;
    if !found.is_empty() {
        return Ok(found);
    }
    tips(&[
        "refs/heads/main".to_string(),
        "refs/heads/master".to_string(),
    ])
}

/// Whether the target has none of it yet.
fn arrives(ctx: &Ctx, commit: ObjectId, targets: &[ObjectId], tip: ObjectId) -> Result<bool> {
    // a record may name a commit that is gone
    if ctx.repo.try_find_header(commit)?.is_none() || !is_ancestor(&ctx.repo, commit, tip)? {
        return Ok(false);
    }
    for target in targets {
        if is_ancestor(&ctx.repo, commit, *target)? {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Unresolved as long as `tip` does not hold the resolution.
fn open_at(ctx: &Ctx, record: &Record, tip: ObjectId) -> Result<bool> {
    Ok(match (record.state, record.resolved_by) {
        (State::Dropped, _) => false,
        (State::Resolved, Some(by)) => !is_ancestor(&ctx.repo, by, tip)?,
        _ => true,
    })
}

/// Refuse the way of `tip` to a branch that has `targets`, while a conflict commit or a new marker line would arrive
/// there. `cid` names the Change in the message.
pub(super) fn require_none(
    ctx: &Ctx,
    cid: &str,
    targets: &[ObjectId],
    tip: ObjectId,
) -> Result<()> {
    let mut open = Vec::new();
    let mut first = None;
    for record in conflict_records::all(ctx)? {
        if open_at(ctx, &record, tip)? && arrives(ctx, record.commit, targets, tip)? {
            let paths: Vec<String> = record
                .paths
                .iter()
                .filter_map(|p| decode_path(&p.path))
                .map(|p| String::from_utf8_lossy(&p).into_owned())
                .collect();
            let commit = record.commit.to_string()[..12].to_string();
            open.push(format!("{} in commit {commit}", paths.join(", ")));
            first.get_or_insert(commit);
        }
    }
    if let Some(commit) = first {
        return Err(Refusal::new(
            "conflicted",
            format!("{cid} has an open conflict: {}", open.join("; ")),
            format!("git show {commit}"),
        ));
    }
    // what the target lacks, against the closest commit it shares with the work
    let mut base: Option<ObjectId> = None;
    for target in targets {
        let Some(shared) = ctx.repo.merge_base(*target, tip)?.map(|id| id.detach()) else {
            continue;
        };
        base = Some(match base {
            Some(best) if !is_ancestor(&ctx.repo, best, shared)? => best,
            _ => shared,
        });
    }
    let files = new_markers(ctx, base, tip)?;
    if !files.is_empty() {
        let from = base.map_or_else(String::new, |base| format!("{} ", &base.to_string()[..12]));
        return Err(Refusal::new(
            "conflict-markers",
            format!(
                "{cid} brings conflict marker lines of stw in {}; resolve them. An example of such a line passes when \
                 it is indented, or when anything else stands on the line",
                files.join(", ")
            ),
            format!("git diff {from}{}", &tip.to_string()[..12]),
        ));
    }
    Ok(())
}

/// Whether a conflict arose or was resolved between the reviewed head `from` and `to`. A record of an undone rebase
/// counts too: the price is one more review.
pub(super) fn between(ctx: &Ctx, from: ObjectId, to: ObjectId) -> Result<bool> {
    for record in conflict_records::all(ctx)? {
        if record.state == State::Dropped {
            continue;
        }
        if ctx.repo.try_find_header(record.source)?.is_none() {
            continue;
        }
        let resolved_since = match record.resolved_by {
            Some(by) => is_ancestor(&ctx.repo, by, to)? && !is_ancestor(&ctx.repo, by, from)?,
            None => false,
        };
        let replayed = is_ancestor(&ctx.repo, record.source, from)?
            && !is_ancestor(&ctx.repo, record.source, to)?;
        if resolved_since || replayed {
            return Ok(true);
        }
    }
    Ok(false)
}

/// A whole marker line: the first or last line of a block, with nothing after the numbers.
fn is_marker(line: &[u8]) -> bool {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    let Some(&first) = line.first() else {
        return false;
    };
    let label: &[u8] = match first {
        b'<' => b" STW conflict ",
        b'>' => b" STW end ",
        _ => return false,
    };
    let run = line.iter().take_while(|byte| **byte == first).count();
    let Some(numbers) = line[run..].strip_prefix(label) else {
        return false;
    };
    let words: Vec<&[u8]> = numbers.split(|byte| *byte == b' ').collect();
    let number = |word: &[u8]| !word.is_empty() && word.iter().all(u8::is_ascii_digit);
    run >= 7
        && match words[..] {
            [n] => first == b'>' && number(n),
            [n, b"of", total] => number(n) && number(total),
            _ => false,
        }
}

/// The files that `tip` has and `base` lacks a marker line in; a moved line is not new, nor one whose line end changed.
fn new_markers(ctx: &Ctx, base: Option<ObjectId>, tip: ObjectId) -> Result<Vec<String>> {
    use gix::diff::tree_with_rewrites::Change;
    let old = match base {
        Some(base) => ctx.repo.find_commit(base)?.tree()?,
        None => ctx.repo.empty_tree(),
    };
    let new = ctx.repo.find_commit(tip)?.tree()?;
    let options = gix::diff::Options::default().with_rewrites(None);
    let mut seen: BTreeMap<Vec<u8>, i64> = BTreeMap::new();
    let mut found: Vec<(String, Vec<u8>)> = Vec::new();
    for change in ctx.repo.diff_tree_to_tree(&old, &new, options)? {
        // the blobs come with the difference: no tree is read again per file
        let (path, before, after) = match change {
            Change::Addition {
                location,
                entry_mode,
                id,
                ..
            } => (location, None, entry_mode.is_blob().then_some(id)),
            Change::Deletion {
                location,
                entry_mode,
                id,
                ..
            } => (location, entry_mode.is_blob().then_some(id), None),
            Change::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
            } => (
                location,
                previous_entry_mode.is_blob().then_some(previous_id),
                entry_mode.is_blob().then_some(id),
            ),
            Change::Rewrite { .. } => continue,
        };
        for (id, step) in [(before, -1), (after, 1)] {
            let Some(id) = id else { continue };
            let blob = ctx.repo.find_blob(id)?;
            if crate::patch_id::is_binary(&blob.data) {
                continue;
            }
            for line in blob.data.split_inclusive(|b| *b == b'\n') {
                if !is_marker(line) {
                    continue;
                }
                let line = line.strip_suffix(b"\n").unwrap_or(line);
                let line = line.strip_suffix(b"\r").unwrap_or(line);
                *seen.entry(line.to_vec()).or_default() += step;
                if step > 0 {
                    found.push((String::from_utf8_lossy(&path).into_owned(), line.to_vec()));
                }
            }
        }
    }
    let mut files: Vec<String> = found
        .into_iter()
        .filter(|(_, line)| seen.get(line).is_some_and(|count| *count > 0))
        .map(|(path, _)| path)
        .collect();
    files.dedup();
    files.truncate(20);
    Ok(files)
}
