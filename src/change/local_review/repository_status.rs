//! Bounded repository-level projection of the current local Change records.
use std::collections::BTreeMap;
use std::path::Path;
use std::time::{Duration, Instant};

use gix::ObjectId;
use serde_json::{json, Value};

use super::{commands, versions::Subject};
use crate::change::{
    lookup, proof,
    store::{Change, Ctx, CLOSED, LIVE},
    trailer,
};
use crate::git_runner::{self, Hex40, Op};

const MAX_ITEMS: usize = 100;
const MAX_RANGE: usize = 200;
const BUDGET: Duration = Duration::from_secs(3);

/// The exact saved linear owned range, or unknown. A canonical trailer and
/// exclusive record ownership on every commit prevent a stale base from
/// accidentally counting inherited or competing work.
fn owned_count(
    ctx: &Ctx,
    change: &Change,
    records: Option<&[&Change]>,
    deadline: Instant,
) -> Option<usize> {
    let base = change.base().ok()?;
    let mut current = change.head;
    let tips = proof::work_heads(ctx, change).ok()?;
    if current == base && tips.is_empty() {
        return Some(0);
    }
    if tips != [current] {
        return None;
    }
    let mut count = 0;
    while current != base {
        if count == MAX_RANGE || Instant::now() >= deadline {
            return None;
        }
        let records = records?;
        let mut owner = None;
        for record in records {
            if Instant::now() >= deadline {
                return None;
            }
            if lookup::lists_before(ctx, record, current, Some(deadline)).ok()? {
                if owner.is_some() {
                    return None;
                }
                owner = Some(record.id.as_str());
            }
        }
        if owner != Some(change.id.as_str()) {
            return None;
        }
        let commit = ctx.repo.find_commit(current).ok()?;
        let message = commit.message_raw().ok()?;
        if !trailer::has_single_canonical_line(message, &change.id)
            || lookup::trailer_ids(message) != [change.id.as_str()]
        {
            return None;
        }
        let mut parents = commit.parent_ids();
        current = parents.next()?.detach();
        if parents.next().is_some() {
            return None;
        }
        count += 1;
    }
    Some(count)
}

/// NUL-delimited numstat. A rename has an empty path followed by its two
/// names; binary paths count as files but have no line counts.
fn numstat(data: &[u8]) -> Option<Value> {
    if !data.is_empty() && data.last() != Some(&0) {
        return None;
    }
    if data.is_empty() {
        return Some(json!({"additions":0,"deletions":0,"files":0}));
    }
    let mut records = data.strip_suffix(&[0])?.split(|byte| *byte == 0);
    let (mut additions, mut deletions, mut files) = (0u64, 0u64, 0u64);
    while let Some(record) = records.next() {
        let mut fields = record.splitn(3, |byte| *byte == b'\t');
        let added = fields.next()?;
        let removed = fields.next()?;
        let path = fields.next()?;
        if path.is_empty() && (records.next()?.is_empty() || records.next()?.is_empty()) {
            return None;
        }
        if added != b"-" || removed != b"-" {
            additions = additions.checked_add(std::str::from_utf8(added).ok()?.parse().ok()?)?;
            deletions = deletions.checked_add(std::str::from_utf8(removed).ok()?.parse().ok()?)?;
        }
        files += 1;
    }
    Some(json!({"additions": additions, "deletions": deletions, "files": files}))
}

fn net_diff(ctx: &Ctx, change: &Change, count: usize) -> Option<Value> {
    if count == 0 {
        return numstat(b"");
    }
    let base = Hex40::parse(&change.base().ok()?.to_string())?;
    let head = Hex40::parse(&change.head.to_string())?;
    let output = git_runner::shared()
        .run(&ctx.top, Op::DiffNumstat { base, head })
        .ok()?;
    numstat(&output.stdout)
}

fn unknown_row(id: &str) -> Value {
    json!({"id":id,"phase":"unknown","title":null,"votes_summary":null,"blocking_count":null,"nit_count":null,"commit_count":null,"net_diff":null,"activity_epoch":null,"workflow":null})
}

fn action_rank(row: &Value) -> u8 {
    match row["workflow"]["next_action"].as_str() {
        Some("save") => 0,
        Some("fix-findings") => 1,
        _ => match row["phase"].as_str() {
            Some("changes-requested") => 1,
            Some("ready-to-land" | "ready-to-publish") => 2,
            Some("draft" | "not-requested") => 3,
            Some("awaiting-re-review" | "awaiting-review") => 4,
            Some("waiting-for-base") => 5,
            _ => 6,
        },
    }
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
) -> (Option<usize>, bool) {
    let (Some(head), Some(upstream)) = (head, upstream) else {
        return (None, false);
    };
    let mut count = 0;
    let mut complete = records_complete;
    for change in records {
        if Instant::now() >= deadline {
            return (Some(count), false);
        }
        if change.status() != "landed" {
            continue;
        }
        if proof::work_heads(ctx, change)
            .ok()
            .is_none_or(|tips| tips != [change.head])
        {
            complete = false;
            continue;
        }
        let proof = change.facts("closed").last().map(|fact| &fact["proof"]);
        let Some(proof) = proof.filter(|proof| proof["kind"] == "ancestor") else {
            complete = false;
            continue;
        };
        let Some(against) = proof["against"]
            .as_str()
            .and_then(|sha| ObjectId::from_hex(sha.as_bytes()).ok())
        else {
            complete = false;
            continue;
        };
        match (
            crate::repo::is_ancestor(&ctx.repo, change.head, against),
            crate::repo::is_ancestor(&ctx.repo, against, head),
            crate::repo::is_ancestor(&ctx.repo, change.head, upstream),
        ) {
            (Ok(true), Ok(true), Ok(false)) => count += 1,
            (Ok(true), Ok(_), Ok(_)) => (),
            _ => complete = false,
        }
    }
    (Some(count), complete)
}

fn unknown_projection(truncated: bool) -> Value {
    json!({"state":"unknown","count":null,"phases":{},"items":[],"truncated":truncated,"landed_unpushed":null,"landed_unpushed_complete":false})
}

pub(crate) fn open_changes(
    path: &Path,
    head: Option<ObjectId>,
    upstream: Option<ObjectId>,
    shared_deadline: Option<Instant>,
) -> Value {
    let deadline =
        (Instant::now() + BUDGET).min(shared_deadline.unwrap_or_else(|| Instant::now() + BUDGET));
    if Instant::now() >= deadline {
        return unknown_projection(true);
    }
    let Ok(ctx) = Ctx::open_for_status(path) else {
        return unknown_projection(false);
    };
    let Ok(ids) = ctx.ids(LIVE) else {
        return unknown_projection(false);
    };
    let count = ids.len();
    let mut items = Vec::new();
    let mut phases = BTreeMap::<String, usize>::new();
    let mut subjects = Vec::new();
    let mut unavailable = Vec::new();
    for id in ids.into_iter().take(MAX_ITEMS) {
        if Instant::now() >= deadline {
            break;
        }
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
    let mut closed = Vec::new();
    let mut closed_complete = false;
    if let Ok(ids) = ctx.ids(CLOSED) {
        let total = ids.len();
        for id in ids.into_iter().take(MAX_ITEMS) {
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
        (complete_subjects.is_some() && closed_complete && all_records.len() <= MAX_ITEMS)
            .then_some(all_records.as_slice());
    for subject in &subjects {
        if Instant::now() >= deadline {
            break;
        }
        let mut row = commands::status_row(&ctx, subject, complete_subjects)
            .unwrap_or_else(|_| unknown_row(&subject.change.id));
        let owned = owned_count(&ctx, &subject.change, records, deadline);
        row["commit_count"] = json!(owned);
        row["net_diff"] = owned
            .filter(|_| Instant::now() < deadline)
            .and_then(|count| net_diff(&ctx, &subject.change, count))
            .unwrap_or(Value::Null);
        *phases
            .entry(row["phase"].as_str().unwrap_or("unknown").to_owned())
            .or_default() += 1;
        items.push(row);
    }
    if !unavailable.is_empty() {
        *phases.entry("unknown".to_owned()).or_default() += unavailable.len();
        items.extend(unavailable.iter().map(|id| unknown_row(id)));
    }
    items.sort_by(|a, b| {
        action_rank(a)
            .cmp(&action_rank(b))
            .then_with(|| {
                b["activity_epoch"]
                    .as_i64()
                    .cmp(&a["activity_epoch"].as_i64())
            })
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    let truncated = items.len() < count;
    let partial = truncated
        || phases.contains_key("unknown")
        || items.iter().any(|row| row["net_diff"].is_null());
    let (landed, complete) =
        landed_unpushed(&ctx, &closed, closed_complete, head, upstream, deadline);
    json!({"state":if partial {"partial"} else {"ok"}, "count":count,"phases":phases,"truncated":truncated,"items":items,"landed_unpushed":landed,"landed_unpushed_complete":complete})
}
