//! Local append-only conflict events and object pins. The caller stages the
//! events together with its Change head/metadata transaction. No ref is moved
//! by preparing a record, so a failed lease leaves the previous history live.
use std::collections::{BTreeMap, BTreeSet};

use gix::{
    objs::{
        tree::{Entry, EntryKind},
        Kind, Tree,
    },
    ObjectId,
};

use super::data::commit;
use super::{data, id, store::RefUpdate, Ctx, Refusal, Result};
use crate::conflicts::record::{decode_path, Record, State};

const RECORDS: &str = "refs/stw/data/conflicts/";
const PINS: &str = "refs/stw/data/conflict-pins/";

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new("invalid-conflict-record", message, "stw change")
}

/// Canonical P0 event bytes: see `data::canonical`.
fn canonical(record: &Record) -> Result<Vec<u8>> {
    data::canonical(&serde_json::to_value(record)?)
}

pub(super) fn validate(record: &Record) -> Result<()> {
    if record.schema != 1 || !id::is_canonical(&record.change) {
        return Err(invalid("unknown schema or noncanonical Change ID"));
    }
    // An authoritative formula cannot omit a path. A later presentation
    // layer may show a bounded subset, but the writer retains every term.
    if record.total_paths != record.paths.len() || record.truncated {
        return Err(invalid("incomplete authoritative conflict path record"));
    }
    match record.state {
        State::Resolved if record.resolved_by.is_none() || record.resolved_at.is_none() => {
            return Err(invalid("resolved record needs exact resolution evidence"))
        }
        State::Open | State::Dropped
            if record.resolved_by.is_some() || record.resolved_at.is_some() =>
        {
            return Err(invalid("open or dropped record cannot claim a resolution"))
        }
        _ => {}
    }
    let mut paths = BTreeSet::new();
    let mut open = false;
    for path in &record.paths {
        if decode_path(&path.path).is_none() || !paths.insert(&path.path) {
            return Err(invalid("invalid or duplicate conflict path"));
        }
        let mut path_open = !path.terms.is_resolved();
        if let Some(blocks) = &path.blocks {
            if blocks.marker_width < 7
                || blocks.open.windows(2).any(|p| p[0] >= p[1])
                || blocks.open.iter().any(|i| *i >= blocks.total)
            {
                return Err(invalid("invalid open block list"));
            }
            let mut ids = BTreeSet::new();
            for block in &blocks.terms {
                if block.index >= blocks.total
                    || !ids.insert(block.index)
                    || blocks.open.contains(&block.index) == block.terms.is_resolved()
                {
                    return Err(invalid("inconsistent block formula"));
                }
                if !block.terms.is_resolved()
                    && (block.source_indices.len() != block.terms.terms().len()
                        || block
                            .source_indices
                            .iter()
                            .copied()
                            .collect::<BTreeSet<_>>()
                            .len()
                            != block.source_indices.len()
                        || block.source_indices.iter().enumerate().any(|(i, &source)| {
                            source >= path.terms.terms().len() || i % 2 != source % 2
                        }))
                {
                    return Err(invalid("invalid block source mapping"));
                }
            }
            if blocks.open.iter().any(|i| !ids.contains(i)) {
                return Err(invalid("missing open block formula"));
            }
            path_open |= !blocks.open.is_empty();
        }
        open |= path_open;
    }
    if (record.state == State::Open && !open) || (record.state == State::Resolved && open) {
        return Err(invalid("record state disagrees with unresolved terms"));
    }
    Ok(())
}

fn existing_entries(
    repo: &gix::Repository,
    previous: Option<ObjectId>,
    change: &str,
) -> Result<Vec<Entry>> {
    let entries = data::entries(repo, previous).map_err(Refusal::after_start)?;
    for entry in &entries {
        // Validate that an old event still points at readable JSON. Do not
        // replace it, reinterpret an old schema, or silently repair its shape.
        let blob = repo.find_blob(entry.oid)?;
        let value: Record = serde_json::from_slice(&blob.data)?;
        if value.schema != 1 || value.change != change || canonical(&value)? != blob.data {
            return Err(invalid("invalid or noncanonical prior conflict event").after_start());
        }
        validate(&value).map_err(Refusal::after_start)?;
    }
    Ok(entries)
}

fn collect_pins(
    repo: &gix::Repository,
    record: &Record,
    objects: &mut BTreeMap<ObjectId, EntryKind>,
    parents: &mut BTreeSet<ObjectId>,
) -> Result<()> {
    for id in [
        Some(record.commit),
        Some(record.source),
        Some(record.parent),
        Some(record.origin.onto),
        Some(record.origin.old_head),
        record.resolved_by,
    ]
    .into_iter()
    .flatten()
    {
        if repo.find_header(id)?.kind() != Kind::Commit {
            return Err(invalid("conflict ancestry pin is not a commit"));
        }
        parents.insert(id);
    }
    for path in &record.paths {
        let terms = path.terms.terms().iter().chain(
            path.blocks
                .iter()
                .flat_map(|b| b.terms.iter())
                .flat_map(|b| b.terms.terms()),
        );
        for side in terms.filter_map(|term| term.side) {
            let kind = match side.mode {
                0o100644 | 0o100755 | 0o120000 => EntryKind::Blob,
                0o040000 => EntryKind::Tree,
                0o160000 => EntryKind::Commit,
                _ => return Err(invalid("unsupported conflict side mode")),
            };
            if kind == EntryKind::Commit {
                // A gitlink's object may exist exclusively in its submodule.
                if let Some(header) = repo.try_find_header(side.oid)? {
                    if header.kind() != Kind::Commit {
                        return Err(invalid("gitlink side is not a commit"));
                    }
                    parents.insert(side.oid);
                }
                continue;
            }
            let expected = if kind == EntryKind::Tree {
                Kind::Tree
            } else {
                Kind::Blob
            };
            if repo.find_header(side.oid)?.kind() != expected {
                return Err(invalid("conflict side object kind disagrees with mode"));
            }
            objects.insert(side.oid, kind);
        }
    }
    Ok(())
}

/// The current records of every Change that has any. A record that cannot be read refuses, with the name of its ref.
pub(super) fn all(ctx: &Ctx) -> Result<Vec<Record>> {
    let mut records = Vec::new();
    for reference in ctx.repo.references()?.prefixed(RECORDS)? {
        let reference = reference.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = reference.name().as_bstr().to_string();
        let change = name.strip_prefix(RECORDS).unwrap_or_default();
        records
            .extend(current(ctx, change).map_err(|refusal| {
                invalid(format!("{name}: {}", refusal.message)).after_start()
            })?);
    }
    Ok(records)
}

/// The last event of every conflict commit of a Change; none when nothing was ever recorded. The event of a
/// resolution holds what the files became; its record keeps the sides of the conflict, so that a return to a stand
/// from before it can be resolved again.
pub(super) fn current(ctx: &Ctx, change: &str) -> Result<Vec<Record>> {
    let previous = ctx.reference(&format!("{RECORDS}{change}"))?;
    let mut latest = BTreeMap::new();
    for entry in existing_entries(&ctx.repo, previous, change)? {
        let blob = ctx.repo.find_blob(entry.oid)?;
        let mut record: Record = serde_json::from_slice(&blob.data)?;
        if record.state == State::Resolved {
            if let Some(before) = latest.get(&record.commit) {
                let before: &Record = before;
                record.paths = before.paths.clone();
                record.total_paths = before.total_paths;
            }
        }
        latest.insert(record.commit, record);
    }
    Ok(latest.into_values().collect())
}

/// Stage one or more events for a single Change, in order. Returned exact
/// ref leases must be committed with the Change's head/metadata updates in
/// `Ctx::update_refs`; do not commit this batch separately in a replay.
/// Each event gets its own append-only commit and a numbered P0 JSON entry.
pub(super) fn stage(ctx: &Ctx, records: &[Record]) -> Result<Vec<RefUpdate>> {
    let first = records
        .first()
        .ok_or_else(|| invalid("empty conflict event batch"))?;
    if records.iter().any(|record| record.change != first.change) {
        return Err(invalid("mixed Change IDs in conflict event batch"));
    }
    for record in records {
        validate(record)?;
    }
    let name = format!("{RECORDS}{}", first.change);
    let pin_name = format!("{PINS}{}", first.change);
    let old = ctx.reference(&name)?;
    let old_pins = ctx.reference(&pin_name)?;
    if old_pins.is_some() && old.is_none() {
        return Err(invalid("orphan conflict pin ref"));
    }
    let mut entries = existing_entries(&ctx.repo, old, &first.change)?;
    if !entries.is_empty() && old_pins.is_none() {
        return Err(invalid("existing conflict history has no object pins"));
    }
    let mut previous = old;
    let mut parents = BTreeSet::new();
    let mut objects = BTreeMap::new();
    if let Some(pins) = old_pins {
        if ctx.repo.find_header(pins)?.kind() != Kind::Commit {
            return Err(invalid("invalid previous conflict pin commit"));
        }
        parents.insert(pins);
    }
    // Validate all objects before preparing the event commits.
    for record in records {
        collect_pins(&ctx.repo, record, &mut objects, &mut parents)?;
    }
    for record in records {
        if entries.len() >= 999999 {
            return Err(invalid("conflict event sequence exhausted"));
        }
        let blob = ctx.repo.write_blob(canonical(record)?)?.detach();
        entries.push(Entry {
            mode: EntryKind::Blob.into(),
            filename: format!("{:06}.json", entries.len() + 1).into(),
            oid: blob,
        });
        let tree = ctx
            .repo
            .write_object(&Tree {
                entries: entries.clone(),
            })?
            .detach();
        previous = Some(commit(
            &ctx.repo,
            tree,
            previous.into_iter().collect(),
            "stw conflict event\n",
        )?);
    }
    let tree = ctx
        .repo
        .write_object(&Tree {
            entries: objects
                .into_iter()
                .map(|(oid, kind)| Entry {
                    mode: kind.into(),
                    filename: format!("pin-{oid}").into(),
                    oid,
                })
                .collect(),
        })?
        .detach();
    let pin = commit(
        &ctx.repo,
        tree,
        parents.into_iter().collect(),
        "stw conflict pins\n",
    )?;
    Ok(vec![(name, old, previous), (pin_name, old_pins, Some(pin))])
}

#[cfg(test)]
mod tests;
