//! What a conflict blocks. Every way of work to a target asks [`require_none`] about all commits that would arrive
//! there, whatever Change they belong to: none may be a conflict commit, and none may bring a left-over conflict
//! marker. And no CLEAR moves over a conflict.
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use gix::bstr::ByteSlice;
use gix::ObjectId;

use super::defaults::{default_names, default_tips, named, Landed};
use super::store::{Change, Ctx};
use super::{conflict_records, Refusal, Result};
use crate::conflicts::record::{decode_path, Record, State};
use crate::repo::is_ancestor;

/// What one command has already read and answered; `status` asks about the same heads more than once.
#[derive(Default)]
pub(super) struct Cache {
    records: OnceCell<Vec<Record>>,
    known: OnceCell<Vec<ObjectId>>,
    #[allow(clippy::type_complexity)]
    answers: RefCell<BTreeMap<(Vec<ObjectId>, ObjectId), Option<(&'static str, String, String)>>>,
}

/// Where work is known to have arrived: the default branches, local and of every remote. Without one, the heads and
/// targets of the landed Changes; with none of those either, nothing, and then every commit of the work is looked at.
pub(super) fn known_targets(ctx: &Ctx) -> Result<Vec<ObjectId>> {
    if let Some(known) = ctx.conflicts.known.get() {
        return Ok(known.clone());
    }
    let names = default_names(ctx)?;
    let mut found = default_tips(ctx, &names)?;
    for reference in ctx.repo.references()?.prefixed("refs/remotes/")? {
        let mut reference = reference.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = reference.name().as_bstr().to_string();
        let branch = name["refs/remotes/".len()..].split_once('/');
        if branch.is_some_and(|(_, branch)| named(&names, branch)) {
            if let Ok(tip) = reference.peel_to_id() {
                found.push(tip.detach());
            }
        }
    }
    if found.is_empty() {
        let landed = Landed::read(ctx)?;
        found = landed.tips;
        for target in &landed.targets {
            found.extend(ctx.reference(target)?);
        }
        let mut here = Vec::new();
        for tip in found {
            if ctx.repo.try_find_header(tip)?.is_some() {
                here.push(tip);
            }
        }
        found = here;
    }
    let mut seen = BTreeSet::new();
    found.retain(|tip| seen.insert(*tip));
    Ok(ctx.conflicts.known.get_or_init(|| found).clone())
}

fn records(ctx: &Ctx) -> Result<&[Record]> {
    if let Some(records) = ctx.conflicts.records.get() {
        return Ok(records);
    }
    let records = conflict_records::all(ctx)?;
    Ok(ctx.conflicts.records.get_or_init(|| records))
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

/// The files of `change` that are in conflict at its saved head, sorted. A conflict that the target already has is
/// still one of the Change that made it.
pub(super) fn open_paths(ctx: &Ctx, change: &Change) -> Result<Vec<String>> {
    let mut found = BTreeSet::new();
    for record in records(ctx)? {
        if record.change == change.id
            && open_at(ctx, record, change.head)?
            && arrives(ctx, record.commit, &[], change.head)?
        {
            let paths = record.paths.iter().filter_map(|p| decode_path(&p.path));
            found.extend(paths.map(|p| String::from_utf8_lossy(&p).into_owned()));
        }
    }
    Ok(found.into_iter().collect())
}

/// Refuse the way of `tip` to a branch that has `targets`, while a conflict commit or a new marker line would arrive
/// there. `cid` names the Change in the message.
pub(super) fn require_none(
    ctx: &Ctx,
    cid: &str,
    targets: &[ObjectId],
    tip: ObjectId,
) -> Result<()> {
    let key = (targets.to_vec(), tip);
    let known = ctx.conflicts.answers.borrow().get(&key).cloned();
    if let Some(answer) = known {
        return match answer {
            Some((code, message, next)) => {
                Err(Refusal::new(code, format!("{cid} {message}"), next))
            }
            None => Ok(()),
        };
    }
    let answer = look(ctx, targets, tip)?;
    ctx.conflicts
        .answers
        .borrow_mut()
        .insert(key, answer.clone());
    match answer {
        Some((code, message, next)) => Err(Refusal::new(code, format!("{cid} {message}"), next)),
        None => Ok(()),
    }
}

/// What stands in the way: the code, the message without its subject, and the next command.
fn look(
    ctx: &Ctx,
    targets: &[ObjectId],
    tip: ObjectId,
) -> Result<Option<(&'static str, String, String)>> {
    // a tip that a target holds brings nothing
    for target in targets {
        if ctx.repo.try_find_header(*target)?.is_some() && is_ancestor(&ctx.repo, tip, *target)? {
            return Ok(None);
        }
    }
    let mut open = Vec::new();
    let mut first = None;
    for record in records(ctx)? {
        if open_at(ctx, record, tip)? && arrives(ctx, record.commit, targets, tip)? {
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
        return Ok(Some((
            "conflicted",
            format!("has an open conflict: {}", open.join("; ")),
            format!("git show {commit}"),
        )));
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
        return Ok(Some((
            "conflict-markers",
            format!(
                "brings conflict marker lines of stw in {}; resolve them. An example of such a line passes when \
                 it is indented, or when anything else stands on the line",
                files.join(", ")
            ),
            format!("git diff {from}{}", &tip.to_string()[..12]),
        )));
    }
    Ok(None)
}

/// Whether a conflict arose or was resolved between the reviewed head `from` and `to`. A record of an undone rebase
/// counts too: the price is one more review.
pub(super) fn between(ctx: &Ctx, from: ObjectId, to: ObjectId) -> Result<bool> {
    for record in records(ctx)? {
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

/// The marker lines of a file, without their line ends.
fn marker_lines(ctx: &Ctx, blob: ObjectId) -> Result<Vec<Vec<u8>>> {
    let blob = ctx.repo.find_blob(blob)?;
    // most files have no line to look at: one search instead of a walk through the lines
    if blob.data.find(b" STW ").is_none() || crate::patch_id::is_binary(&blob.data) {
        return Ok(Vec::new());
    }
    let lines = blob.data.split_inclusive(|b| *b == b'\n');
    Ok(lines
        .filter(|line| is_marker(line))
        .map(|line| {
            let line = line.strip_suffix(b"\n").unwrap_or(line);
            line.strip_suffix(b"\r").unwrap_or(line).to_vec()
        })
        .collect())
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
    let mut before = Vec::new();
    let mut after = Vec::new();
    for change in ctx.repo.diff_tree_to_tree(&old, &new, options)? {
        // the blobs come with the difference: no tree is read again per file
        match change {
            Change::Addition {
                location,
                entry_mode,
                id,
                ..
            } => after.extend(entry_mode.is_blob().then_some((location, id))),
            Change::Deletion { entry_mode, id, .. } => {
                before.extend(entry_mode.is_blob().then_some(id));
            }
            Change::Modification {
                location,
                previous_entry_mode,
                previous_id,
                entry_mode,
                id,
            } => {
                before.extend(previous_entry_mode.is_blob().then_some(previous_id));
                after.extend(entry_mode.is_blob().then_some((location, id)));
            }
            Change::Rewrite { .. } => {}
        }
    }
    let mut found: Vec<(String, Vec<u8>)> = Vec::new();
    for (path, id) in after {
        for line in marker_lines(ctx, id)? {
            found.push((String::from_utf8_lossy(&path).into_owned(), line));
        }
    }
    // most of the time nothing is found, and then what was there before does not matter
    if found.is_empty() {
        return Ok(Vec::new());
    }
    let mut seen: BTreeMap<&[u8], i64> = BTreeMap::new();
    for (_, line) in &found {
        *seen.entry(line.as_slice()).or_default() += 1;
    }
    for id in before {
        for line in marker_lines(ctx, id)? {
            if let Some(count) = seen.get_mut(line.as_slice()) {
                *count -= 1;
            }
        }
    }
    let mut files: Vec<String> = found
        .iter()
        .filter(|(_, line)| seen.get(line.as_slice()).is_some_and(|count| *count > 0))
        .map(|(path, _)| path.clone())
        .collect();
    files.dedup();
    files.truncate(20);
    Ok(files)
}
