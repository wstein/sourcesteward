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

use super::{id, store::RefUpdate, Ctx, Refusal, Result};
use crate::conflicts::record::{decode_path, Record, State};

const RECORDS: &str = "refs/stw/data/conflicts/";
const PINS: &str = "refs/stw/data/conflict-pins/";

fn invalid(message: impl Into<String>) -> Refusal {
    Refusal::new("invalid-conflict-record", message, "stw change")
}

/// Canonical P0 event bytes: recursively sorted keys, two-space indentation,
/// and a final line feed, even when serde_json's preserve_order feature is on.
fn canonical(record: &Record) -> Result<Vec<u8>> {
    let mut value = serde_json::to_value(record)?;
    value.sort_all_objects();
    let mut out = serde_json::to_vec_pretty(&value)?;
    out.push(b'\n');
    Ok(out)
}

fn commit(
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

fn validate(record: &Record) -> Result<()> {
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
    let Some(previous) = previous else {
        return Ok(Vec::new());
    };
    let tree = repo.find_commit(previous)?.tree()?;
    let mut entries = Vec::new();
    for (index, entry) in tree.iter().enumerate() {
        let entry = entry?;
        let expected = format!("{:06}.json", index + 1);
        if index >= 999999
            || entry.filename() != expected.as_bytes()
            || entry.mode().kind() != EntryKind::Blob
        {
            return Err(invalid("noncontiguous conflict event tree"));
        }
        // Validate that an old event still points at readable JSON. Do not
        // replace it, reinterpret an old schema, or silently repair its shape.
        let blob = repo.find_blob(entry.id().detach())?;
        let value: Record = serde_json::from_slice(&blob.data)?;
        if value.schema != 1 || value.change != change || canonical(&value)? != blob.data {
            return Err(invalid("invalid or noncanonical prior conflict event"));
        }
        validate(&value)?;
        entries.push(Entry {
            mode: EntryKind::Blob.into(),
            filename: expected.into(),
            oid: entry.id().detach(),
        });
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

/// Stage one or more events for a single Change, in order. Returned exact
/// ref leases must be committed with the Change's head/metadata updates in
/// `Ctx::update_refs`; do not commit this batch separately in a replay.
/// Each event gets its own append-only commit and a numbered P0 JSON entry.
#[allow(dead_code)] // called by the subsequent replay/resolve packages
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
