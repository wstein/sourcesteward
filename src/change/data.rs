//! The data store under `refs/stw/data/<category>/<id>` (D-20261219-11, P0 spike `spikes/stw/data-store`).
//!
//! A record is a chain of commits without a branch. Every commit holds the events so far as `000001.json`,
//! `000002.json`, ... (one canonical JSON object each: sorted keys, two-space indentation, final line feed) and
//! names the previous commit as its parent. A change of a record is a new event; an event is never replaced.
//! The ref update is a compare and swap on the previous tip, so two writers cannot both append at the same place.
//! There is no ref `refs/stw/data` itself: Git cannot hold a ref and refs below it.
use std::collections::BTreeSet;

use gix::objs::{
    tree::{Entry, EntryKind},
    Tree,
};
use gix::ObjectId;
use serde_json::Value;

use super::{store::RefUpdate, Ctx, Refusal, Result};
use crate::git_runner::{self, DataRef, GitError, Hex40, Op, RemoteName};

#[cfg(test)]
mod tests;

pub(super) const PREFIX: &str = "refs/stw/data/";
/// Categories that `stw push --data` sends and `stw sync` fetches.
pub(crate) const PUBLIC: [&str; 5] = ["changes", "backlog", "decisions", "debt-ledger", "logbook"];
/// Categories that stay in this repository: the dayboard (day state), conflict records and their object pins, and
/// the messages between agents (`stw message`).
pub(super) const LOCAL: [&str; 4] = ["dayboard", "conflicts", "conflict-pins", "messages"];
const ID_LIMIT: usize = 120;
const EVENT_LIMIT: usize = 999_999;
const RECORD_LIMIT: u64 = 1 << 20;

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new("invalid-data-record", message, "stw data --help")
}

pub(super) fn is_public(category: &str) -> bool {
    PUBLIC.contains(&category)
}

fn known(category: &str) -> bool {
    is_public(category) || LOCAL.contains(&category)
}

/// `refs/stw/data/<category>/<id>`; the category is one of the known ones and the id one path component of at
/// most 120 characters (`A-Z a-z 0-9 _ -`, not starting with `_` or `-`).
pub(super) fn record_ref(category: &str, id: &str) -> Result<String> {
    if !known(category) {
        return Err(invalid(format!(
            "unknown category {category:?}; known: {}",
            PUBLIC
                .iter()
                .chain(&LOCAL)
                .copied()
                .collect::<Vec<_>>()
                .join(", ")
        )));
    }
    let bytes = id.as_bytes();
    let shape = !bytes.is_empty()
        && bytes.len() <= ID_LIMIT
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'));
    if !shape {
        return Err(invalid(format!("invalid record id {id:?}")));
    }
    Ok(format!("{PREFIX}{category}/{id}"))
}

/// The bytes of one event: a JSON object with recursively sorted keys, two-space indentation and a final line
/// feed, even when serde_json keeps the order of insertion.
pub(super) fn canonical(value: &Value) -> Result<Vec<u8>> {
    let mut value = value.clone();
    canonical_numbers(&mut value);
    value.sort_all_objects();
    let mut out = serde_json::to_vec_pretty(&value)?;
    out.push(b'\n');
    Ok(out)
}

/// Give integral floating-point values the same spelling as integers when the value fits exactly.
/// Preserve integer values already represented by serde_json, including the full 64-bit ranges.
fn canonical_numbers(value: &mut Value) {
    match value {
        Value::Array(values) => values.iter_mut().for_each(canonical_numbers),
        Value::Object(values) => values.values_mut().for_each(canonical_numbers),
        Value::Number(number) if number.is_f64() => {
            let Some(float) = number.as_f64() else { return };
            if float.fract() == 0.0 {
                // The upper u64 bound rounds up as f64, so it must be exclusive.
                if float >= 0.0 && float < u64::MAX as f64 {
                    *number = serde_json::Number::from(float as u64);
                } else if float >= i64::MIN as f64 && float < 0.0 {
                    *number = serde_json::Number::from(float as i64);
                }
            }
        }
        _ => {}
    }
}

/// The configured Git user as the signature of a commit of the store; other identity settings are refused.
fn signature(repo: &gix::Repository) -> Result<gix::actor::Signature> {
    let config = repo.config_snapshot();
    for key in [
        "author.name",
        "author.email",
        "committer.name",
        "committer.email",
    ] {
        if config.string(key).is_some() {
            return Err(invalid(
                "Git author or committer settings override the configured user identity",
            ));
        }
    }
    let (name, email) = crate::replay::configured_user(repo)
        .ok_or_else(|| invalid("Git needs configured user.name and user.email"))?;
    Ok(gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    })
}

/// A commit of the store, authored and committed by the configured Git user.
pub(super) fn commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    message: &str,
) -> Result<ObjectId> {
    let signature = signature(repo)?;
    Ok(repo
        .write_object(&gix::objs::Commit {
            tree,
            parents: parents.into(),
            author: signature.clone(),
            committer: signature,
            encoding: None,
            message: message.into(),
            extra_headers: Vec::new(),
        })?
        .detach())
}

/// The events of the commit `tip` as tree entries, in order. The tree holds `000001.json` and on, each a blob,
/// without a gap; anything else is refused and nothing is repaired.
pub(super) fn entries(repo: &gix::Repository, tip: Option<ObjectId>) -> Result<Vec<Entry>> {
    let Some(tip) = tip else {
        return Ok(Vec::new());
    };
    if repo.find_header(tip)?.kind() != gix::objs::Kind::Commit {
        return Err(invalid("a record ref does not name a commit"));
    }
    let tree = repo.find_commit(tip)?.tree()?;
    tree_entries(&tree)
}

/// The event-tree format, shared with the bounded reader in `doctor records`.
pub(super) fn tree_entries(tree: &gix::Tree<'_>) -> Result<Vec<Entry>> {
    let mut out = Vec::new();
    for (index, entry) in tree.iter().enumerate() {
        let entry = entry?;
        let expected = format!("{:06}.json", index + 1);
        if index >= EVENT_LIMIT
            || entry.filename() != expected.as_bytes()
            || entry.mode().kind() != EntryKind::Blob
        {
            return Err(invalid("noncontiguous event tree"));
        }
        out.push(Entry {
            mode: EntryKind::Blob.into(),
            filename: expected.into(),
            oid: entry.id().detach(),
        });
    }
    Ok(out)
}

/// Refuse a record that `events` would make too large.
fn within_limit(repo: &gix::Repository, have: &[Entry], events: &[Vec<u8>]) -> Result<()> {
    let size = record_size(repo, have)?;
    let total = events
        .iter()
        .try_fold(size, |size, event| size.checked_add(event.len() as u64))
        .ok_or_else(|| invalid("record event size overflow"))?;
    if total > RECORD_LIMIT {
        return Err(invalid(format!(
            "record event bytes {total} exceed limit {RECORD_LIMIT}"
        )));
    }
    Ok(())
}

/// Append `events` (canonical bytes) to the record whose tip is `tip` and return the new tip. Every event gets
/// its own commit. Nothing moves a ref.
pub(super) fn stage(
    repo: &gix::Repository,
    tip: Option<ObjectId>,
    mut have: Vec<Entry>,
    events: &[Vec<u8>],
    message: &str,
) -> Result<ObjectId> {
    within_limit(repo, &have, events)?;
    let mut previous = tip;
    for event in events {
        if have.len() >= EVENT_LIMIT {
            return Err(invalid("event sequence exhausted"));
        }
        have.push(Entry {
            mode: EntryKind::Blob.into(),
            filename: format!("{:06}.json", have.len() + 1).into(),
            oid: repo.write_blob(event)?.detach(),
        });
        let tree = repo
            .write_object(&Tree {
                entries: have.clone(),
            })?
            .detach();
        previous = Some(commit(repo, tree, previous.into_iter().collect(), message)?);
    }
    previous.ok_or_else(|| invalid("no event to append"))
}

/// The ref update that appends one event to `<category>/<id>`; the caller moves it with `Ctx::update_refs`.
pub(super) fn stage_append(
    ctx: &Ctx,
    category: &str,
    id: &str,
    event: &Value,
) -> Result<RefUpdate> {
    if !event.is_object() {
        return Err(invalid("an event is one JSON object"));
    }
    let name = record_ref(category, id)?;
    let old = ctx.reference(&name)?;
    let have = entries(&ctx.repo, old)?;
    let new = stage(
        &ctx.repo,
        old,
        have,
        &[canonical(event)?],
        &format!("append {name}\n"),
    )?;
    Ok((name, old, Some(new)))
}

/// What [`stage_append`] would refuse, found without writing an object.
pub(super) fn check_append(ctx: &Ctx, category: &str, id: &str, event: &Value) -> Result<()> {
    if !event.is_object() {
        return Err(invalid("an event is one JSON object"));
    }
    let old = ctx.reference(&record_ref(category, id)?)?;
    let have = entries(&ctx.repo, old)?;
    if have.len() >= EVENT_LIMIT {
        return Err(invalid("event sequence exhausted"));
    }
    within_limit(&ctx.repo, &have, &[canonical(event)?])?;
    signature(&ctx.repo)?;
    Ok(())
}

/// Add the path of any ref lock still present after a failed record transaction.
fn update_refs(ctx: &Ctx, updates: &[RefUpdate]) -> Result<()> {
    ctx.update_refs_for(updates, "data").map_err(|mut refusal| {
        if refusal.code == "moved-since" {
            for name in updates.iter().map(|(name, ..)| name.as_str()).chain(["packed-refs"]) {
                let path = ctx.common.join(format!("{name}.lock"));
                if path.exists() {
                    refusal.message.push_str(&format!(
                        "; the lock file {} exists, check that no stw or git is running before removing it",
                        path.display()
                    ));
                }
            }
        }
        refusal
    })
}

/// Append one event; the number of the new event.
pub(super) fn append(ctx: &Ctx, category: &str, id: &str, event: &Value) -> Result<usize> {
    let update = stage_append(ctx, category, id, event)?;
    update_refs(ctx, std::slice::from_ref(&update))?;
    Ok(entries(&ctx.repo, update.2)?.len())
}

/// The events of `<category>/<id>` in order; none for an unknown record.
pub(super) fn events(ctx: &Ctx, category: &str, id: &str) -> Result<Vec<Value>> {
    let tip = ctx.reference(&record_ref(category, id)?)?;
    let mut out = Vec::new();
    for entry in entries(&ctx.repo, tip)? {
        let blob = ctx.repo.find_blob(entry.oid)?;
        out.push(serde_json::from_slice(&blob.data)?);
    }
    Ok(out)
}

/// `(category, id)` of every record, sorted; `category` limits the list.
pub(super) fn list(ctx: &Ctx, category: Option<&str>) -> Result<Vec<(String, String)>> {
    let mut out = BTreeSet::new();
    for found in ctx.repo.references()?.prefixed(PREFIX)? {
        let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = found.name().as_bstr().to_string();
        let Some((kind, id)) = name[PREFIX.len()..].split_once('/') else {
            continue;
        };
        if known(kind) && category.is_none_or(|c| c == kind) && record_ref(kind, id).is_ok() {
            out.insert((kind.to_string(), id.to_string()));
        }
    }
    Ok(out.into_iter().collect())
}

const INCOMING: &str = "refs/stw/data-incoming/";

/// True for `refs/stw/data/<public category>/<id>` with a plain id: the refs that `push` may name.
pub(crate) fn is_public_ref(name: &str) -> bool {
    name.strip_prefix(PREFIX)
        .and_then(|rest| rest.split_once('/'))
        .is_some_and(|(category, id)| is_public(category) && record_ref(category, id).is_ok())
}

fn remote_name(remote: &str) -> Result<RemoteName> {
    RemoteName::parse(remote).ok_or_else(|| {
        Refusal::usage(
            "bad-remote",
            // The value is not printed: it can be an address with parameters.
            "the value given is no remote name",
            "stw data --help",
        )
    })
}

/// Send the public records of this repository to `remote`, fast-forward only. A record that the remote holds
/// at a place that is not an ancestor of the local one is refused and nothing is sent (`divergent-record`).
/// Returns the records that were sent (a record that is already there is not named).
pub(super) fn push(
    ctx: &Ctx,
    remote: &str,
    records: &[(String, gix::ObjectId)],
    settings: Option<&std::path::Path>,
) -> Result<Vec<String>> {
    let remote = remote_name(remote)?;
    let mut refs = Vec::new();
    for (name, tip) in records {
        let sent = DataRef::parse(name).zip(Hex40::parse(&tip.to_string()));
        refs.push(sent.ok_or_else(|| invalid(format!("cannot send {name}")))?);
    }
    if refs.is_empty() {
        return Ok(Vec::new());
    }
    match git_runner::shared().run_with_settings(&ctx.top, Op::DataPush { remote, refs }, settings) {
        Ok(out) => {
            // `--porcelain`: "<flag>\t<from>:<to>\t<summary>"; a new ref is `*`, a fast-forward is a blank
            let mut sent: Vec<String> = String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|line| line.starts_with(['*', ' ']))
                .filter_map(|line| line.split('\t').nth(1)?.split_once(':'))
                .filter_map(|(_, to)| to.strip_prefix(PREFIX).map(str::to_string))
                .collect();
            sent.sort();
            Ok(sent)
        }
        // A server-side refusal (quota, hook or policy) is not evidence of
        // divergence. Only Git's local porcelain rejection says to fetch first.
        Err(GitError::Exit { stderr, .. }) if stderr.lines().any(push_diverged) => Err(Refusal::new(
            "divergent-record",
            format!("the remote holds a record that is not an ancestor of yours; nothing was sent: {stderr}"),
            "stw data fetch",
        )),
        Err(GitError::PrivateReview) => Err(Refusal::new("refused", "private review data would be transmitted", "stw review --help")),
        Err(error) => Err(Refusal::failed(format!("push of the data store: {error}"))),
    }
}

fn push_diverged(line: &str) -> bool {
    let mut fields = line.split('\t');
    fields.next() == Some("!")
        && fields
            .nth(1)
            .is_some_and(|summary| summary.starts_with("[rejected]"))
}

/// What a fetch did to the local records.
#[derive(Debug, Default)]
pub(crate) struct Fetched {
    /// Records that were created or moved forward.
    pub updated: Vec<String>,
    /// Records skipped because their cumulative event size exceeds the limit.
    pub oversized: Vec<String>,
}

impl Fetched {
    pub(super) fn oversized_note(&self) -> Option<String> {
        (!self.oversized.is_empty()).then(|| {
            format!(
                "Skipped records larger than 1 MiB: {}",
                self.oversized.join(", ")
            )
        })
    }
}

/// Count event bytes from object headers without decoding the event bodies.
fn record_size(repo: &gix::Repository, events: &[Entry]) -> Result<u64> {
    events.iter().try_fold(0_u64, |total, event| {
        total
            .checked_add(repo.find_header(event.oid)?.size())
            .ok_or_else(|| invalid("record event size overflow"))
    })
}

/// Is `ancestor` the commit `tip` or one of its ancestors?
fn descends(repo: &gix::Repository, tip: ObjectId, ancestor: ObjectId) -> Result<bool> {
    let walk = repo
        .rev_walk([tip])
        .all()
        .map_err(|e| Refusal::failed(e.to_string()))?;
    for info in walk {
        if info.map_err(|e| Refusal::failed(e.to_string()))?.id == ancestor {
            return Ok(true);
        }
    }
    Ok(false)
}

fn incoming_run(ctx: &Ctx) -> Result<(u64, String)> {
    for _ in 0..16 {
        let run = super::id::random();
        let incoming = format!("{INCOMING}{run:016x}/");
        if ctx.refs_below(&incoming)?.is_empty() {
            return Ok((run, incoming));
        }
    }
    Err(Refusal::failed(
        "could not allocate a fetch staging namespace",
    ))
}

fn apply_fetch_edits(ctx: &Ctx, edits: &[RefUpdate]) -> Result<()> {
    let mut pending = edits.to_vec();
    while !pending.is_empty() {
        let Err(refusal) = update_refs(ctx, &pending) else {
            return Ok(());
        };
        if refusal.code != "moved-since" {
            return Err(refusal);
        }
        let mut remaining = Vec::new();
        for (name, old, intended) in &pending {
            let current = ctx.reference(name)?;
            if let (Some(current), Some(intended)) = (current, *intended) {
                if current == intended || descends(&ctx.repo, current, intended)? {
                    continue;
                }
            }
            if current != *old {
                return Err(refusal);
            }
            remaining.push((name.clone(), *old, *intended));
        }
        // Retry only when a peer completed at least one of the intended writes.
        if remaining.len() == pending.len() {
            return Err(refusal);
        }
        pending = remaining;
    }
    Ok(())
}

/// Bring the public records of `remote` in: fast-forward only. A record that is equal or ahead locally stays
/// as it is. A record that both sides moved on differently is refused for all (`divergent-record`) and nothing
/// moves. Records whose event bodies total more than 1 MiB are skipped and named. Each fetch uses its own
/// staging refs and cleans those refs even on a transport or application error. A stopped process can leave
/// its own namespace behind; later fetches ignore it.
pub(super) fn fetch(ctx: &Ctx, remote: &str) -> Result<Fetched> {
    let remote = remote_name(remote)?;
    let (run, incoming) = incoming_run(ctx)?;
    let transport = git_runner::shared()
        .run(&ctx.top, Op::DataFetch { remote, run })
        .map_err(|error| Refusal::failed(format!("fetch of the data store: {error}")));
    let staged = ctx.refs_below(&incoming)?;
    let applied = transport
        .and_then(|_| apply_incoming(ctx, &incoming, &staged).map_err(Refusal::after_start));
    let cleanup: Vec<RefUpdate> = staged
        .iter()
        .map(|(name, oid)| (name.clone(), Some(*oid), None))
        .collect();
    let cleaned = if cleanup.is_empty() {
        Ok(())
    } else {
        update_refs(ctx, &cleanup)
    };
    let fetched = applied?;
    cleaned?;
    Ok(fetched)
}

fn apply_incoming(ctx: &Ctx, prefix: &str, staged: &[(String, ObjectId)]) -> Result<Fetched> {
    let mut edits: Vec<RefUpdate> = Vec::new();
    let mut fetched = Fetched::default();
    let mut divergent = Vec::new();
    for (name, incoming) in staged {
        let Some(rest) = name.strip_prefix(prefix) else {
            continue;
        };
        let local = format!("{PREFIX}{rest}");
        if !is_public_ref(&local) {
            continue;
        }
        // the remote's record must be well formed before it is taken
        let events = entries(&ctx.repo, Some(*incoming))?;
        let old = ctx.reference(&local)?;
        if old == Some(*incoming) {
            continue;
        }
        if record_size(&ctx.repo, &events)? > RECORD_LIMIT {
            if let Some(old) = old {
                if descends(&ctx.repo, old, *incoming)? {
                    continue;
                }
            }
            fetched.oversized.push(rest.to_string());
            continue;
        }
        match old {
            None => edits.push((local, None, Some(*incoming))),
            Some(old) if descends(&ctx.repo, *incoming, old)? => {
                edits.push((local, Some(old), Some(*incoming)))
            }
            Some(old) if descends(&ctx.repo, old, *incoming)? => continue,
            Some(_) => {
                divergent.push(rest.to_string());
                continue;
            }
        }
        fetched.updated.push(rest.to_string());
    }
    if !divergent.is_empty() {
        return Err(Refusal::new(
            "divergent-record",
            format!(
                "{} moved on both sides; nothing was moved: {}",
                divergent.len(),
                divergent.join(", ")
            ),
            "stw data list",
        ));
    }
    if !edits.is_empty() {
        apply_fetch_edits(ctx, &edits)?;
    }
    fetched.updated.sort();
    fetched.oversized.sort();
    Ok(fetched)
}

/// What `stw sync` says about the data records of `origin`: the records it brought in, or the reason it could
/// not; None when nothing changed. Never an error: the branches of the run do not depend on it.
pub(crate) fn fetch_note(dir: &std::path::Path) -> Option<String> {
    let ctx = Ctx::open(dir).ok()?;
    match fetch(&ctx, "origin") {
        Ok(fetched) => {
            let mut notes = Vec::new();
            if !fetched.updated.is_empty() {
                notes.push(format!(
                    "data records from origin: {}",
                    fetched.updated.join(", ")
                ));
            }
            notes.extend(fetched.oversized_note());
            (!notes.is_empty()).then(|| notes.join("; "))
        }
        // a record that both sides moved on is named; any other failure (no access, no such refs) is silent, as the
        // fetch of the branches has said it already
        Err(refusal) if refusal.code == "divergent-record" => Some(format!(
            "data records of origin not fetched ({}): {}",
            refusal.code, refusal.message
        )),
        Err(_) => None,
    }
}
