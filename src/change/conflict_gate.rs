//! What a conflict blocks. Every way of work to a target asks [`require_none`] about all commits that would arrive
//! there, whatever Change they belong to: none may be a conflict commit, and none may bring a left-over conflict
//! marker. And no CLEAR moves over a conflict.
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

use gix::bstr::ByteSlice;
use gix::ObjectId;

use super::defaults::{default_names, default_tips, named, Landed};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{conflict_records, Refusal, Result};
use crate::conflicts::record::{decode_path, Record, State};
use crate::conflicts::replay::former_names;
use crate::repo::is_ancestor;

/// What one command has already read and answered; `status` asks about the same heads more than once.
#[derive(Default)]
pub(super) struct Cache {
    records: OnceCell<Vec<Known>>,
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
        // the targets and their tips are in there, only of commits that exist
        found = Landed::read(ctx)?.tips;
    }
    let mut seen = BTreeSet::new();
    found.retain(|tip| seen.insert(*tip));
    Ok(ctx.conflicts.known.get_or_init(|| found).clone())
}

/// A record with the commits that hold its conflict: its own one, and every saved head that came from such a head.
/// The conflict belongs to the Change, not to a SHA: an amend, a squash, an absorb or a `git rebase` moves it along,
/// and only a resolution or a return to a stand from before it (`stw undo`) leaves it behind.
struct Known {
    record: Record,
    commits: Vec<ObjectId>,
    sources: Vec<ObjectId>,
    resolutions: Vec<ObjectId>,
}

/// Heads and intermediate commits restored by undo. Older edges only name the head.
pub(super) fn restored_pairs(change: &Change) -> Vec<(ObjectId, ObjectId)> {
    let mut pairs = Vec::new();
    for edge in change.facts("edge") {
        if let (Some(new), Some(old)) = (oid(&edge["new"]), oid(&edge["restores"])) {
            pairs.push((new, old));
            for pair in edge["copies"].as_array().into_iter().flatten() {
                if let (Some(copy), Some(original)) = (oid(&pair[0]), oid(&pair[1])) {
                    pairs.push((copy, original));
                }
            }
        }
    }
    pairs
}

/// `commit` and every copy of it, or commit that it is a copy of.
pub(super) fn copies(pairs: &[(ObjectId, ObjectId)], commit: ObjectId) -> Vec<ObjectId> {
    let mut found = vec![commit];
    let mut next = 0;
    while next < found.len() {
        let at = found[next];
        for (copy, original) in pairs {
            for (one, other) in [(copy, original), (original, copy)] {
                if *one == at && !found.contains(other) {
                    found.push(*other);
                }
            }
        }
        next += 1;
    }
    found
}

fn oid(value: &serde_json::Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
}

/// A rebase observed in Git has no replay plan. It can be a rewrite
/// of a squash that kept the unresolved content. Only a recorded replay
/// by stw proves that we replaced the base and replayed the own work.
fn replaces_base(fact: &serde_json::Value) -> bool {
    fact["kind"] == "rebase"
        && fact["replayed"].is_array()
        && (fact["resolves"].is_null()
            || fact["line"].is_array() && (fact["derived"].is_null() || fact["later"].is_array()))
}

/// The saved heads of one Change in order, each with the records (indexes into `records`) whose conflict it holds.
/// `start` is what its base brought.
fn walk(
    ctx: &Ctx,
    change: &Change,
    records: &[Record],
    holders: &[BTreeSet<ObjectId>],
    start: &BTreeSet<usize>,
) -> Result<BTreeMap<ObjectId, BTreeSet<usize>>> {
    // the records that a head has by its history
    let by_history = |head: ObjectId| -> Result<BTreeSet<usize>> {
        let mut found = BTreeSet::new();
        if ctx.repo.try_find_header(head)?.is_none() {
            return Ok(found);
        }
        for (index, record) in records.iter().enumerate() {
            if record.change == change.id
                && ctx.repo.try_find_header(record.commit)?.is_some()
                && is_ancestor(&ctx.repo, record.commit, head)?
            {
                found.insert(index);
            }
        }
        Ok(found)
    };
    let mut heads: BTreeMap<ObjectId, BTreeSet<usize>> = BTreeMap::new();
    let mut now = start.clone();
    for fact in change.meta["facts"].as_array().into_iter().flatten() {
        match fact["k"].as_str() {
            // a rebase that was stopped after it moved the worktree, and more was done before the next save
            Some("conflicted-head") => {
                if let Some(seen) = oid(&fact["v"]) {
                    now.extend(by_history(seen)?);
                    for (index, commits) in holders.iter().enumerate() {
                        if commits.contains(&seen) {
                            now.insert(index);
                        }
                    }
                }
            }
            Some("edge") => {
                let (Some(old), Some(new)) = (oid(&fact["old"]), oid(&fact["new"])) else {
                    continue;
                };
                heads.entry(old).or_insert_with(|| now.clone());
                // a head that the Change had before, or the copy that `undo` or `redo` made of one, is that stand
                let stand = oid(&fact["restores"]).unwrap_or(new);
                if let Some(known) = heads.get(&stand) {
                    now = known.clone();
                }
                // Recompute the inherited side in both directions. The new
                // base can bring in a lower conflict for the first time, or
                // it can replace it with an amended form of its resolution.
                if replaces_base(fact) {
                    for (index, record) in records.iter().enumerate() {
                        if record.change == change.id {
                            continue;
                        }
                        if held(ctx, &holders[index], new)?.is_some() {
                            now.insert(index);
                        } else {
                            now.remove(&index);
                        }
                    }
                }
                now.extend(by_history(new)?);
                // `change resolve` computed these commits again: their conflicts stay behind with the old stand
                for done in fact["resolves"].as_array().into_iter().flatten() {
                    let done = oid(done);
                    now.retain(|index| {
                        records[*index].change != change.id || Some(records[*index].commit) != done
                    });
                }
                heads.insert(new, now.clone());
            }
            _ => {}
        }
    }
    heads.entry(change.head).or_default().extend(now);
    Ok(heads)
}

/// Every Change that has a record, live or closed.
fn recorded(ctx: &Ctx, cid: &str) -> Result<bool> {
    let mut found = false;
    for namespace in [LIVE, CLOSED] {
        found |= ctx.reference(&format!("{namespace}{cid}/meta"))?.is_some();
    }
    Ok(found)
}

fn records(ctx: &Ctx) -> Result<&[Known]> {
    if let Some(records) = ctx.conflicts.records.get() {
        return Ok(records);
    }
    let records = conflict_records::all(ctx)?;
    let mut holders: Vec<BTreeSet<ObjectId>> = records.iter().map(|r| [r.commit].into()).collect();
    let mut pairs: BTreeMap<String, Vec<(ObjectId, ObjectId)>> = BTreeMap::new();
    // a commit that a target has is no conflict that could still arrive
    let targets = if records.is_empty() {
        Vec::new()
    } else {
        known_targets(ctx)?
    };
    let arrived = |commit: ObjectId| -> Result<bool> {
        for target in &targets {
            if ctx.repo.try_find_header(*target)?.is_some()
                && ctx.repo.try_find_header(commit)?.is_some()
                && is_ancestor(&ctx.repo, commit, *target)?
            {
                return Ok(true);
            }
        }
        Ok(false)
    };
    let add = |holders: &mut Vec<BTreeSet<ObjectId>>,
               heads: BTreeMap<ObjectId, BTreeSet<usize>>|
     -> Result<()> {
        for (head, found) in heads {
            if !found.is_empty() && !arrived(head)? {
                for index in found {
                    holders[index].insert(head);
                }
            }
        }
        Ok(())
    };
    let mut own = BTreeSet::new();
    for record in &records {
        if !own.insert(record.change.clone()) || !recorded(ctx, &record.change)? {
            continue;
        }
        let change = ctx.load(&record.change)?;
        let restores = restored_pairs(&change);
        pairs.insert(record.change.clone(), restores);
        let heads = walk(ctx, &change, &records, &holders, &BTreeSet::new())?;
        add(&mut holders, heads)?;
    }
    // The first pass found the heads of each conflict owner. An open Change
    // can inherit a conflict at start or on a later recorded rebase, even if
    // it also made a conflict of its own. A subsequent squash keeps it.
    if !records.is_empty() {
        for cid in ctx.ids(LIVE)? {
            let change = ctx.load(&cid)?;
            let mut start = BTreeSet::new();
            if let Some(base) = change.facts("base").next().and_then(|f| oid(&f["v"])) {
                if ctx.repo.try_find_header(base)?.is_some() && !arrived(base)? {
                    for (index, commits) in holders.iter().enumerate() {
                        if records[index].change != cid && held(ctx, commits, base)?.is_some() {
                            start.insert(index);
                        }
                    }
                }
            }
            if !start.is_empty() || change.facts("edge").any(replaces_base) {
                let heads = walk(ctx, &change, &records, &holders, &start)?;
                add(&mut holders, heads)?;
            }
        }
    }
    let none = Vec::new();
    let known = records
        .into_iter()
        .zip(holders)
        .map(|(record, commits)| {
            let pairs = pairs.get(&record.change).unwrap_or(&none);
            Known {
                commits: commits.into_iter().collect(),
                sources: copies(pairs, record.source),
                resolutions: record
                    .resolved_by
                    .map_or_else(Vec::new, |by| copies(pairs, by)),
                record,
            }
        })
        .collect();
    Ok(ctx.conflicts.records.get_or_init(|| known))
}

/// Whether one of `commits` is in the history of `tip`; a record may name a commit that is gone.
fn held<'a>(
    ctx: &Ctx,
    commits: impl IntoIterator<Item = &'a ObjectId>,
    tip: ObjectId,
) -> Result<Option<ObjectId>> {
    for commit in commits {
        if ctx.repo.try_find_header(*commit)?.is_some() && is_ancestor(&ctx.repo, *commit, tip)? {
            return Ok(Some(*commit));
        }
    }
    Ok(None)
}

/// The conflict commit that `tip` would bring to the targets: none when the target has it, or a copy of it.
fn arrives(
    ctx: &Ctx,
    known: &Known,
    targets: &[ObjectId],
    tip: ObjectId,
) -> Result<Option<ObjectId>> {
    let Some(commit) = held(ctx, &known.commits, tip)? else {
        return Ok(None);
    };
    for target in targets {
        if ctx.repo.try_find_header(*target)?.is_some()
            && held(ctx, &known.commits, *target)?.is_some()
        {
            return Ok(None);
        }
    }
    Ok(Some(commit))
}

/// Unresolved as long as `tip` does not hold the resolution.
fn open_at(ctx: &Ctx, known: &Known, tip: ObjectId) -> Result<bool> {
    Ok(match (known.record.state, known.record.resolved_by) {
        (State::Dropped, _) => false,
        (State::Resolved, Some(_)) => held(ctx, &known.resolutions, tip)?.is_none(),
        _ => true,
    })
}

/// A record of `change` that its saved head holds open, and the commits of the history that are its conflict commit.
pub(super) struct Pending {
    pub record: Record,
    pub commits: Vec<ObjectId>,
}

pub(super) fn pending(ctx: &Ctx, change: &Change) -> Result<Vec<Pending>> {
    let restores: Vec<_> = restored_pairs(&change);
    let mut found = Vec::new();
    for known in records(ctx)? {
        if known.record.change == change.id
            && open_at(ctx, known, change.head)?
            && arrives(ctx, known, &[], change.head)?.is_some()
        {
            found.push(Pending {
                record: known.record.clone(),
                commits: copies(&restores, known.record.commit),
            });
        }
    }
    Ok(found)
}

/// A rebase replaces the saved base. It must not replay a view, even
/// when another Change made the conflict and a squash took its marker
/// blocks into this Change. Only conflicts confined to the base stay behind.
pub(super) fn replay_blocker(ctx: &Ctx, change: &Change) -> Result<Option<String>> {
    let base = change.base()?;
    for known in records(ctx)? {
        if !open_at(ctx, known, change.head)? {
            continue;
        }
        let inherited = known.record.change != change.id;
        let targets = if inherited {
            std::slice::from_ref(&base)
        } else {
            &[]
        };
        if arrives(ctx, known, targets, change.head)?.is_some() {
            return Ok(Some(known.record.change.clone()));
        }
    }
    Ok(None)
}

/// The files of `change` that are in conflict at its saved head, sorted. A conflict that the target already has is
/// still one of the Change that made it. One that came with the base of the Change names the Change that made it.
pub(super) fn open_paths(ctx: &Ctx, change: &Change) -> Result<Vec<String>> {
    paths_at(ctx, change, &[])
}

/// [`open_paths`] without the own conflicts whose commit `has` holds.
fn paths_at(ctx: &Ctx, change: &Change, has: &[ObjectId]) -> Result<Vec<String>> {
    // each row with its path, the former names of its file and the commit of its record
    let mut found: Vec<(String, Vec<String>, ObjectId, String)> = Vec::new();
    for known in records(ctx)? {
        let record = &known.record;
        if !open_at(ctx, known, change.head)? {
            continue;
        }
        let own = record.change == change.id;
        // what a target has is no conflict that another Change could still bring
        let targets = if own {
            has.to_vec()
        } else {
            known_targets(ctx)?
        };
        if arrives(ctx, known, &targets, change.head)?.is_none() {
            continue;
        }
        for one in &record.paths {
            let Some(path) = decode_path(&one.path) else {
                continue;
            };
            let path = String::from_utf8_lossy(&path).into_owned();
            let mut row = path.clone();
            let was: Vec<String> = former_names(&one.terms)
                .iter()
                .map(ToString::to_string)
                .collect();
            if !was.is_empty() {
                row = format!("{row} (was {})", was.join(", "));
            }
            if !own {
                row = format!("{row} (from {})", record.change);
            }
            if change.local.contains_key(super::resolve::NOTE) {
                row = format!("{row} (resolve open)");
            }
            found.push((path, was, record.commit, row));
        }
    }
    // a file that a later commit renamed has one row, under its last name
    let mut rows = BTreeSet::new();
    for (path, _, commit, row) in &found {
        let mut renamed = false;
        for (_, was, later, _) in &found {
            renamed |= later != commit
                && was.contains(path)
                && !found.iter().any(|(at, _, of, _)| of == later && at == path)
                && ctx.repo.try_find_header(*commit)?.is_some()
                && ctx.repo.try_find_header(*later)?.is_some()
                && is_ancestor(&ctx.repo, *commit, *later)?;
        }
        if !renamed {
            rows.insert(row.clone());
        }
    }
    Ok(rows.into_iter().collect())
}

/// Refuse to close a Change that holds an open conflict, also when `target` has all its work: the version of the Change
/// that the conflict kept out of the commits is then on no branch. A conflict commit that the target itself holds is
/// behind the Change and blocks nothing.
pub(super) fn require_no_open(
    ctx: &Ctx,
    cid: &str,
    change: &Change,
    target: ObjectId,
) -> Result<()> {
    let paths = paths_at(ctx, change, &[target])?;
    if paths.is_empty() {
        return Ok(());
    }
    Err(Refusal::new(
        "conflicted",
        format!(
            "{cid} has an open conflict: {}. Resolve it with `stw change resolve {cid}`",
            paths.join(", ")
        ),
        format!("stw change resolve {cid}"),
    ))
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
    for known in records(ctx)? {
        let record = &known.record;
        let arriving = if open_at(ctx, known, tip)? {
            arrives(ctx, known, targets, tip)?
        } else {
            None
        };
        if let Some(arriving) = arriving {
            let paths: Vec<String> = record
                .paths
                .iter()
                .filter_map(|p| decode_path(&p.path))
                .map(|p| String::from_utf8_lossy(&p).into_owned())
                .collect();
            let commit = arriving.to_string()[..12].to_string();
            open.push(format!("{} in commit {commit}", paths.join(", ")));
            first.get_or_insert((commit, record.change.clone()));
        }
    }
    if let Some((_, owner)) = first {
        return Ok(Some((
            "conflicted",
            format!(
                "has an open conflict: {}. Resolve it with `stw change resolve {owner}`",
                open.join("; ")
            ),
            format!("stw change resolve {owner}"),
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
        // without a default branch more commits count as new than the work of the Change
        let unknown = if default_tips(ctx, &default_names(ctx)?)?.is_empty() {
            ". No default branch is known: if the Change never touched such a file, name it with `git remote \
             set-head origin <branch>`"
        } else {
            ""
        };
        return Ok(Some((
            "conflict-markers",
            format!(
                "brings conflict marker lines of stw in {}; resolve them. An example of such a line passes when \
                 it is indented, or when anything else stands on the line{unknown}",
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
    for known in records(ctx)? {
        if known.record.state == State::Dropped {
            continue;
        }
        let resolved_since = held(ctx, &known.resolutions, to)?.is_some()
            && held(ctx, &known.resolutions, from)?.is_none();
        let replayed =
            held(ctx, &known.sources, from)?.is_some() && held(ctx, &known.sources, to)?.is_none();
        let taken_on =
            held(ctx, &known.commits, to)?.is_some() && held(ctx, &known.commits, from)?.is_none();
        if resolved_since || replayed || taken_on {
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
pub(super) fn marker_lines(ctx: &Ctx, blob: ObjectId) -> Result<Vec<Vec<u8>>> {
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
