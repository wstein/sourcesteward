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

#[cfg(test)]
mod tests;

pub(super) const PREFIX: &str = "refs/stw/data/";
/// Categories that `stw data push` sends and `stw sync` fetches.
pub(super) const PUBLIC: [&str; 5] = ["changes", "backlog", "decisions", "debt-ledger", "logbook"];
/// Categories that stay in this repository: the dayboard (day state), conflict records and their object pins.
pub(super) const LOCAL: [&str; 3] = ["dayboard", "conflicts", "conflict-pins"];
const ID_LIMIT: usize = 120;
const EVENT_LIMIT: usize = 999_999;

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
    value.sort_all_objects();
    let mut out = serde_json::to_vec_pretty(&value)?;
    out.push(b'\n');
    Ok(out)
}

/// A commit of the store, authored and committed by the configured Git user.
pub(super) fn commit(
    repo: &gix::Repository,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    message: &str,
) -> Result<ObjectId> {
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
    let signature = gix::actor::Signature {
        name,
        email,
        time: gix::date::Time::now_local_or_utc(),
    };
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

/// Append `events` (canonical bytes) to the record whose tip is `tip` and return the new tip. Every event gets
/// its own commit. Nothing moves a ref.
pub(super) fn stage(
    repo: &gix::Repository,
    tip: Option<ObjectId>,
    mut have: Vec<Entry>,
    events: &[Vec<u8>],
    message: &str,
) -> Result<ObjectId> {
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

/// Append one event; the number of the new event.
pub(super) fn append(ctx: &Ctx, category: &str, id: &str, event: &Value) -> Result<usize> {
    let update = stage_append(ctx, category, id, event)?;
    ctx.update_refs_for(std::slice::from_ref(&update), "data")?;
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
