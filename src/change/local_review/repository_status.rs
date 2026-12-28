//! Bounded repository-level projection of the current local Change records.
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::{Duration, Instant};

use gix::ObjectId;
use serde_json::{json, Value};

use super::{commands, versions::Subject, worktrees};
use crate::change::{
    lookup, proof,
    store::{Change, Ctx, CLOSED, LIVE},
    trailer,
};
use crate::git_runner::{self, Hex40, Op};

const MAX_ITEMS: usize = 100;
const _: () = assert!(MAX_ITEMS <= u128::BITS as usize);
const MAX_RANGE: usize = 200;
const BUDGET: Duration = Duration::from_secs(3);

/// Why a walk that ended in an error left the count unknown.
fn walk_error(deadline: Instant) -> &'static str {
    walk_reason(deadline, "unreadable")
}

/// `time-budget` once the time is over, else `other`.
fn walk_reason(deadline: Instant, other: &'static str) -> &'static str {
    if Instant::now() >= deadline {
        "time-budget"
    } else {
        other
    }
}

/// The exact saved linear owned range, or unknown. A canonical trailer and
/// exclusive record ownership on every commit prevent a stale base from
/// accidentally counting inherited or competing work. The error is the reason
/// that the count is unknown (`stats_reason`).
fn owned_count(
    ctx: &Ctx,
    change: &Change,
    records: Option<&[&Change]>,
    deadline: Instant,
    memo: &mut lookup::WalkMemo,
) -> std::result::Result<usize, &'static str> {
    let base = change.base().map_err(|_| "unreadable")?;
    let mut current = change.head;
    let tips = proof::work_heads(ctx, change).map_err(|_| "work-heads-unknown")?;
    if current == base && tips.is_empty() {
        return Ok(0);
    }
    if let Some(code) = proof::head_blocker(&tips, current) {
        return Err(code);
    }
    let mut count = 0;
    while current != base {
        if count == MAX_RANGE {
            return Err("limit");
        }
        if Instant::now() >= deadline {
            return Err("time-budget");
        }
        let records = records.ok_or("records-incomplete")?;
        let mut owner = None;
        for record in records {
            if Instant::now() >= deadline {
                return Err("time-budget");
            }
            if lookup::lists_before(ctx, record, current, Some(deadline), memo)
                .map_err(|_| walk_error(deadline))?
            {
                if owner.is_some() {
                    return Err("foreign-commit");
                }
                owner = Some(record.id.as_str());
            }
        }
        if owner != Some(change.id.as_str()) {
            return Err("foreign-commit");
        }
        let commit = ctx.repo.find_commit(current).map_err(|_| "unreadable")?;
        let message = commit.message_raw().map_err(|_| "unreadable")?;
        if !trailer::has_single_canonical_line(message, &change.id)
            || lookup::trailer_ids(message) != [change.id.as_str()]
        {
            return Err("foreign-commit");
        }
        let mut parents = commit.parent_ids();
        current = parents.next().ok_or("unreadable")?.detach();
        if parents.next().is_some() {
            return Err("merge-commit");
        }
        count += 1;
    }
    Ok(count)
}

/// NUL-delimited numstat. A rename has an empty path followed by its two
/// names; binary paths count as files but have no line counts.
struct NetDiff {
    stats: Value,
    paths: BTreeSet<Vec<u8>>,
}

fn numstat(data: &[u8]) -> Option<NetDiff> {
    if !data.is_empty() && data.last() != Some(&0) {
        return None;
    }
    if data.is_empty() {
        return Some(NetDiff {
            stats: json!({"additions":0,"deletions":0,"files":0}),
            paths: BTreeSet::new(),
        });
    }
    let mut records = data.strip_suffix(&[0])?.split(|byte| *byte == 0);
    let (mut additions, mut deletions, mut files) = (0u64, 0u64, 0u64);
    let mut paths = BTreeSet::new();
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |byte| *byte == b'\t');
        let added = fields.next()?;
        let removed = fields.next()?;
        let path = fields.next()?;
        if path.is_empty() {
            for name in [records.next()?, records.next()?] {
                if name.is_empty() {
                    return None;
                }
                paths.insert(name.to_vec());
            }
        } else {
            paths.insert(path.to_vec());
        }
        if added != b"-" || removed != b"-" {
            additions = additions.checked_add(std::str::from_utf8(added).ok()?.parse().ok()?)?;
            deletions = deletions.checked_add(std::str::from_utf8(removed).ok()?.parse().ok()?)?;
        }
        files += 1;
    }
    Some(NetDiff {
        stats: json!({"additions": additions, "deletions": deletions, "files": files}),
        paths,
    })
}

fn net_diff(ctx: &Ctx, change: &Change, count: usize, deadline: Instant) -> Option<NetDiff> {
    if count == 0 {
        return numstat(b"");
    }
    let base = Hex40::parse(&change.base().ok()?.to_string())?;
    let head = Hex40::parse(&change.head.to_string())?;
    let output = git_runner::shared()
        .run_within(
            &ctx.top,
            Op::DiffNumstat { base, head },
            deadline.saturating_duration_since(Instant::now()),
        )
        .ok()?;
    numstat(&output.stdout)
}

/// The same counted commit range and byte-preserving diff as repository status.
pub(super) fn size(ctx: &Ctx, change: &Change) -> stw_model::Known<stw_model::change::Size> {
    use stw_model::{change::Size, Known, Reason};
    let Ok(base) = change.base() else {
        return Known::Unknown {
            reason: Reason::Unreadable,
        };
    };
    let Ok(ids) = crate::repo::range_commits(&ctx.repo, change.head, base) else {
        return Known::Unknown {
            reason: Reason::GitFailed,
        };
    };
    let deadline = Instant::now() + std::time::Duration::from_secs(3);
    let Some(diff) = net_diff(ctx, change, ids.len(), deadline) else {
        return Known::Unknown {
            reason: if Instant::now() >= deadline {
                Reason::TimeBudget
            } else {
                Reason::GitFailed
            },
        };
    };
    let count = |key: &str| diff.stats[key].as_u64().unwrap_or_default() as usize;
    Known::Ok {
        value: Size {
            commits: ids.len(),
            files: count("files"),
            added: count("additions"),
            removed: count("deletions"),
        },
    }
}

pub(super) fn display_hotspot_path(path: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(path) {
        return crate::github::reads::escape_untrusted(text, usize::MAX).0;
    }
    let mut escaped = String::new();
    for &byte in path {
        match byte {
            b'\\' => escaped.push_str("\\\\"),
            b' '..=b'~' => escaped.push(char::from(byte)),
            _ => escaped.push_str(&format!("\\x{byte:02x}")),
        }
    }
    escaped
}

/// Up to MAX_ITEMS verified ranges contribute one bit each. Directory counts
/// are unions of the touching Changes, never sums of the child file counts.
fn predictions(files: BTreeMap<Vec<u8>, u128>, partial: bool) -> Vec<Value> {
    let mut candidates = Vec::new();
    let mut directories = BTreeMap::<Vec<u8>, (usize, u128)>::new();
    for (path, changes) in files {
        let count = changes.count_ones();
        if count < 2 {
            continue;
        }
        if let Some(separator) = path.iter().rposition(|byte| *byte == b'/') {
            let (files, members) = directories.entry(path[..=separator].to_vec()).or_default();
            *files += 1;
            *members |= changes;
        }
        candidates.push((count, false, path));
    }
    for (path, (files, changes)) in directories {
        if files >= 2 {
            candidates.push((changes.count_ones(), true, path));
        }
    }
    candidates.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| a.1.cmp(&b.1))
            .then_with(|| a.2.cmp(&b.2))
    });
    candidates
        .into_iter()
        .take(crate::status::MAX_PREDICTIONS)
        .map(|(count, _, path)| {
            let mut prediction = json!({
                "path": display_hotspot_path(&path),
                "count": count,
                "kind": "predicted"
            });
            if partial {
                prediction["partial"] = json!(true);
            }
            prediction
        })
        .collect()
}

fn unknown_row(ctx: &Ctx, id: &str) -> Value {
    json!({"id":id,"claim":crate::change::claim::claim_json(ctx, id),"author":null,"phase":"unknown","title":null,"votes_summary":null,"blocking_count":null,"nit_count":null,"commit_count":null,"net_diff":null,"stats_reason":"unreadable","activity_epoch":null,"work_item":null,"topic":null,"postponed":null,"workflow":null})
}

fn action_rank(row: &Value) -> u8 {
    // it asks for no action: last, as in `change list`
    if crate::change::meta::rests(&row["postponed"]) {
        return u8::MAX;
    }
    match row["workflow"]["next_action"].as_str() {
        Some("save") => 0,
        Some("fix-findings" | "re-vote") => 1,
        _ => match row["phase"].as_str() {
            Some("changes-requested") => 1,
            Some("ready-to-land" | "ready-to-publish") => 2,
            Some("blocked") => 2,
            Some("draft" | "not-requested") => 3,
            Some("awaiting-clear") => 4,
            Some("awaiting-re-review" | "awaiting-review") => 5,
            Some("waiting-for-base") => 6,
            _ => 7,
        },
    }
}

fn row_order(a: &Value, b: &Value) -> std::cmp::Ordering {
    action_rank(a)
        .cmp(&action_rank(b))
        .then_with(|| {
            b["activity_epoch"]
                .as_i64()
                .cmp(&a["activity_epoch"].as_i64())
        })
        .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
}

/// Only report landed work whose retained proof is an exact ancestor and
/// whose saved head is reachable from the checked-out branch but not its
/// local tracking tip. Patch-equivalent landings cannot determine this count.
fn landed_unpushed(
    ctx: &Ctx,
    records: &[Change],
    records_complete: bool,
    head: Option<ObjectId>,
    upstream: Option<ObjectId>,
    deadline: Instant,
) -> (Option<usize>, Option<&'static str>) {
    let (Some(head), Some(upstream)) = (head, upstream) else {
        return (None, Some("not-read"));
    };
    let mut count = 0;
    let mut reason = (!records_complete).then_some("records-incomplete");
    // Reading the closed records can itself run out of time, before the
    // first proof is available to check.
    if !records_complete && Instant::now() >= deadline {
        return (Some(count), Some("time-budget"));
    }
    for change in records {
        if Instant::now() >= deadline {
            return (Some(count), Some("time-budget"));
        }
        if change.status() != "landed" {
            continue;
        }
        if proof::work_heads(ctx, change)
            .ok()
            .is_none_or(|tips| tips != [change.head])
        {
            reason = Some("work-heads-unknown");
            continue;
        }
        let proof = change.facts("closed").last().map(|fact| &fact["proof"]);
        let Some(proof) = proof.filter(|proof| proof["kind"] == "ancestor") else {
            reason = Some("records-incomplete");
            continue;
        };
        let Some(against) = proof["against"]
            .as_str()
            .and_then(|sha| ObjectId::from_hex(sha.as_bytes()).ok())
        else {
            reason = Some("records-incomplete");
            continue;
        };
        match (
            crate::repo::is_ancestor(&ctx.repo, change.head, against),
            crate::repo::is_ancestor(&ctx.repo, against, head),
            crate::repo::is_ancestor(&ctx.repo, change.head, upstream),
        ) {
            (Ok(true), Ok(true), Ok(false)) => count += 1,
            (Ok(true), Ok(_), Ok(_)) => (),
            (Err(_), _, _) | (_, Err(_), _) | (_, _, Err(_)) => reason = Some("git-failed"),
            _ => reason = Some("records-incomplete"),
        }
    }
    (Some(count), reason)
}

fn unknown_projection() -> Value {
    json!({"state":"unknown","count":null,"phases":{},"items":[],"truncated":false,"landed_unpushed":null,"landed_unpushed_complete":false,"landed_unpushed_reason":"records-incomplete"})
}

pub(crate) fn open_changes(
    path: &Path,
    head: Option<ObjectId>,
    upstream: Option<ObjectId>,
    shared_deadline: Option<Instant>,
) -> (Value, Vec<Value>) {
    let deadline =
        (Instant::now() + BUDGET).min(shared_deadline.unwrap_or_else(|| Instant::now() + BUDGET));
    let Ok(ctx) = Ctx::open_for_status(path) else {
        return (unknown_projection(), Vec::new());
    };
    let Ok(ids) = ctx.ids(LIVE) else {
        return (unknown_projection(), Vec::new());
    };
    let count = ids.len();
    let mut items = Vec::new();
    let mut phases = BTreeMap::<String, usize>::new();
    let mut subjects = Vec::new();
    let mut unavailable = Vec::new();
    // Claim and basic facts of every open Change come first and do not depend on the time budget: they are
    // bounded by MAX_ITEMS and the record sizes, and a row without its claim would read as nobody's work.
    for id in ids.into_iter().take(MAX_ITEMS) {
        match ctx
            .load_for_status(&id)
            .ok()
            .filter(|change| {
                change.meta["facts"]
                    .as_array()
                    .is_some_and(|facts| facts.len() <= 2000)
            })
            .and_then(|change| Subject::load(&ctx, change).ok())
        {
            Some(subject) => subjects.push(subject),
            None => unavailable.push(id),
        }
    }
    let complete_subjects = (subjects.len() == count).then_some(subjects.as_slice());
    // A damaged record can affect the parent check only at a base it holds.
    // Missing heads, incomplete inventories and failed reads remain indeterminate.
    let mut uncertain = BTreeSet::new();
    let known = subjects.len() + unavailable.len() == count
        && unavailable.iter().all(|id| {
            let Ok(Some(head)) = ctx.reference(&format!("{LIVE}{id}/head")) else {
                return false;
            };
            let Ok(previous) = ctx.refs_below(&format!("{LIVE}{id}/pred/")) else {
                return false;
            };
            uncertain.insert(head);
            uncertain.extend(previous.into_iter().map(|(_, oid)| oid));
            // A readable record may still have an invalid patch sequence.
            if let Ok(change) = ctx.load_for_status(id) {
                if change.meta["facts"]
                    .as_array()
                    .is_none_or(|facts| facts.len() > 2000)
                {
                    return false;
                }
                for edge in change.facts("edge") {
                    let Some(tip) = edge["new"]
                        .as_str()
                        .and_then(|s| ObjectId::from_hex(s.as_bytes()).ok())
                    else {
                        return false;
                    };
                    uncertain.insert(tip);
                }
            }
            true
        });
    let mut rows = subjects
        .iter()
        .enumerate()
        .map(|(index, subject)| {
            let peers = complete_subjects.or_else(|| {
                let base = subject.change.base().ok()?;
                (known && !uncertain.contains(&base)).then_some(subjects.as_slice())
            });
            let mut row = commands::status_row(&ctx, subject, peers)
                .unwrap_or_else(|_| unknown_row(&ctx, &subject.change.id));
            row["base"] = json!(subject.change.base().ok().map(|base| base.to_string()));
            row["worktree"] = json!(ctx
                .worktree_of(&subject.change)
                .map(|path| path.display().to_string()));
            (index, row)
        })
        .collect::<Vec<_>>();
    // The statistics follow in the order of the list, so the rows at the top get them first. `git status` of the
    // worktrees takes the longest: it runs beside the counts, so that neither uses up the time of the other.
    rows.sort_by(|a, b| row_order(&a.1, &b.1));
    let dirs = rows
        .iter()
        .map(|(index, _)| worktrees::dir_of(&ctx, &subjects[*index].change))
        .collect::<Vec<_>>();
    let dirty = std::thread::spawn(move || worktrees::dirty_files_in(&dirs, deadline));
    let mut closed = Vec::new();
    let mut closed_complete = false;
    if let Ok(ids) = ctx.ids(CLOSED) {
        let total = ids.len();
        for id in ids {
            if Instant::now() >= deadline {
                break;
            }
            if let Ok(change) = ctx.load_for_status(&id) {
                closed.push(change);
            }
        }
        closed_complete = closed.len() == total;
    }
    let all_records = subjects
        .iter()
        .map(|subject| &subject.change)
        .chain(closed.iter())
        .collect::<Vec<_>>();
    let records =
        (complete_subjects.is_some() && closed_complete).then_some(all_records.as_slice());
    let mut memo = lookup::WalkMemo::default();
    let mut touched = BTreeMap::<Vec<u8>, u128>::new();
    for (index, row) in &mut rows {
        let index = *index;
        let subject = &subjects[index];
        let owned = owned_count(&ctx, &subject.change, records, deadline, &mut memo);
        row["commit_count"] = json!(owned.as_ref().ok());
        // No commit means no diff to run: that costs nothing, also after the deadline.
        let (diff, no_diff) = match owned {
            Ok(count) if count > 0 && Instant::now() >= deadline => (None, "time-budget"),
            Ok(count) => match net_diff(&ctx, &subject.change, count, deadline) {
                // a diff that ran out of time was stopped
                None => (None, walk_reason(deadline, "diff-unavailable")),
                diff => (diff, ""),
            },
            Err(reason) => (None, reason),
        };
        if diff.is_none() {
            row["stats_reason"] = json!(no_diff);
        }
        row["net_diff"] = match diff {
            Some(diff) => {
                if subject.change.status() == "open" {
                    for path in diff.paths {
                        *touched.entry(path).or_default() |= 1u128 << index;
                    }
                }
                diff.stats
            }
            None => Value::Null,
        };
    }
    // only a panic of the reader leaves the join without a value
    let dirty = dirty
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic));
    for ((_, row), files) in rows.iter_mut().zip(dirty) {
        row["dirty_files"] = files;
        row["dirty_action"] = worktrees::dirty_action(&row["dirty_files"]);
    }
    // Last: the landed work is only a number, the changed files are a reason for attention.
    let (landed, reason) =
        landed_unpushed(&ctx, &closed, closed_complete, head, upstream, deadline);
    for (_, row) in rows {
        *phases
            .entry(row["phase"].as_str().unwrap_or("unknown").to_owned())
            .or_default() += 1;
        items.push(row);
    }
    if !unavailable.is_empty() {
        *phases.entry("unknown".to_owned()).or_default() += unavailable.len();
        items.extend(unavailable.iter().map(|id| unknown_row(&ctx, id)));
    }
    items.sort_by(row_order);
    let truncated = items.len() < count;
    // The predictions come from the net diffs alone; unread changed files do not make them incomplete.
    let diffs_partial = truncated
        || phases.contains_key("unknown")
        || items.iter().any(|row| row["net_diff"].is_null());
    let partial = diffs_partial
        || items.iter().any(|row| {
            row["dirty_files"]["state"]
                .as_str()
                .is_some_and(|state| state != "ok")
        });
    (
        json!({"state":if partial {"partial"} else {"ok"}, "count":count,"phases":phases,"truncated":truncated,"items":items,"landed_unpushed":landed,"landed_unpushed_complete":reason.is_none(),"landed_unpushed_reason":reason}),
        predictions(touched, diffs_partial),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_walk_that_ran_out_of_time_is_not_reported_as_unreadable() {
        assert_eq!(walk_error(Instant::now()), "time-budget");
        assert_eq!(walk_error(Instant::now() + BUDGET * 100), "unreadable");
    }
}
