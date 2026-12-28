//! Giving a Change another target: the facts, the Changes above it that move along, and the way back of `stw undo`.
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{Change, Ctx, RefUpdate, LIVE};
use super::{defaults, follows, Refusal, Report, Result};

pub(super) fn fact(name: &str) -> Value {
    json!({"v": name, "why": "rebase"})
}

/// `name` if the record does not say it already; a target that was only assumed is not yet said.
pub(super) fn needed<'a>(
    ctx: &Ctx,
    change: &Change,
    name: Option<&'a str>,
) -> Result<Option<&'a str>> {
    let Some(name) = name else { return Ok(None) };
    let assumed = change
        .facts("target")
        .last()
        .is_none_or(|fact| fact["why"] == "assumed");
    Ok((assumed || defaults::recorded(ctx, change)?.as_deref() != Some(name)).then_some(name))
}

/// The open Change that `change` lies on.
pub(super) fn open_parent(ctx: &Ctx, change: &Change) -> Result<Option<Change>> {
    let Some((follows::Target::Change(id), _)) = follows::of(ctx, change) else {
        return Ok(None);
    };
    let parent = ctx.load(&id)?;
    Ok((!parent.closed).then_some(parent))
}

/// The open Changes above `root`, sorted by ID. A record that cannot be read is left out with a warning: it must not stop the
/// others.
pub(super) fn above(ctx: &Ctx, root: &str) -> Vec<String> {
    let mut children = BTreeMap::new();
    for cid in ctx.ids(LIVE).unwrap_or_default() {
        match ctx.load(&cid) {
            Ok(change) => {
                if let Some((follows::Target::Change(parent), _)) = follows::of(ctx, &change) {
                    children.entry(parent).or_insert_with(Vec::new).push(cid);
                }
            }
            Err(refusal) => eprintln!(
                "warning: {cid} cannot be read and keeps its target: {}",
                refusal.message
            ),
        }
    }
    let mut found = BTreeSet::new();
    let mut pending = vec![root.to_owned()];
    while let Some(parent) = pending.pop() {
        for child in children.remove(&parent).unwrap_or_default() {
            if child != root && found.insert(child.clone()) {
                pending.push(child);
            }
        }
    }
    found.into_iter().collect()
}

/// Times have whole seconds: leave the second of the newest review action behind, so that a later target fact
/// is later than every vote there is.
pub(super) fn wait(ctx: &Ctx, cid: &str) -> Result<()> {
    let newest = super::local_review::last_created(ctx, cid)?;
    while super::store::now() == newest {
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

/// A record without a target first says what it was assumed to be: a mere confirmation is told apart.
fn confirm(ctx: &Ctx, change: &mut Change) -> Result<()> {
    if change.facts("target").next().is_none() {
        if let Some(assumed) = defaults::assumed(ctx, &change.meta)? {
            change.add_fact("target", json!({"v": assumed, "why": "assumed"}));
        }
    }
    Ok(())
}

/// What the edge of a move keeps for `stw undo`: the target before and after, and the other records that moved.
pub(super) fn note(
    ctx: &Ctx,
    before: &Change,
    edge: &mut Value,
    name: &str,
    moved: &[String],
) -> Result<()> {
    if let Some(previous) = defaults::recorded(ctx, before)?.filter(|previous| previous != name) {
        edge["prior_target"] = json!(previous);
        edge["moved"] = json!(moved);
    }
    Ok(())
}

/// The new target on the record of a rebase that is about to be written, noted on its last edge.
pub(super) fn journal(
    ctx: &Ctx,
    before: &Change,
    after: &mut Change,
    name: &str,
    moved: &[String],
) -> Result<()> {
    let mut noted = json!({});
    note(ctx, before, &mut noted, name, moved)?;
    let link = before.value(follows::KIND).unwrap_or("");
    if let Some(facts) = after.meta["facts"].as_array_mut() {
        if let Some(edge) = facts.iter_mut().rev().find(|fact| fact["k"] == "edge") {
            if let Some(fields) = noted.as_object() {
                for (key, value) in fields {
                    edge[key.as_str()] = value.clone();
                }
            }
            edge["prior_link"] = json!(link);
        }
    }
    confirm(ctx, after)?;
    after.add_fact("target", fact(name));
    after.add_fact(follows::KIND, json!({"v": name}));
    Ok(())
}

/// Record `name` on `ids`, all or none. `root` is the Change of the command; with `relink` it then lies on `name`.
pub(super) fn write(
    ctx: &Ctx,
    root: &Change,
    ids: &[String],
    name: &str,
    relink: bool,
    report: &mut Report,
) -> Result<()> {
    let mut updates: Vec<RefUpdate> = Vec::new();
    let mut locks = Vec::new();
    for cid in ids {
        if cid != &root.id {
            locks.push(ctx.lock(cid)?);
        }
        let mut change = ctx.load(cid)?;
        if cid == &root.id && change.meta_oid != root.meta_oid {
            return Err(Refusal::failed(format!(
                "{cid} moved during target selection"
            )));
        }
        if defaults::recorded(ctx, &change)?.as_deref() != Some(name) {
            wait(ctx, cid)?;
        }
        confirm(ctx, &mut change)?;
        change.add_fact("target", fact(name));
        if cid == &root.id && relink {
            change.add_fact(follows::KIND, json!({"v": name}));
        }
        let meta = ctx.write_record(&change.meta)?;
        updates.push((format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta)));
    }
    if updates.is_empty() {
        return Ok(());
    }
    ctx.update_refs(&updates)?;
    report.writes = vec!["local-ref"];
    report.field("target", json!(name));
    report.field("retargeted", json!(ids));
    if ids.first() == Some(&root.id) {
        let _ = writeln!(report.text, "target: {name} ({})", ids.len());
    }
    Ok(())
}

/// What a move of a saved stand back to `wanted` takes back of a target change.
pub(super) struct Return {
    /// The target of the wanted stand.
    pub previous: String,
    /// The records that moved along with this one.
    pub moved: Vec<String>,
}

pub(super) fn returned(ctx: &Ctx, change: &Change, wanted: ObjectId) -> Option<Return> {
    let oid = |value: &Value| {
        value
            .as_str()
            .and_then(|hex| ObjectId::from_hex(hex.as_bytes()).ok())
    };
    let taken = change
        .facts("edge")
        .filter(|fact| {
            fact["prior_target"].is_string()
                && oid(&fact["new"])
                    .is_some_and(|new| super::stand::stands_for(change, change.head, new))
                && oid(&fact["old"])
                    .is_some_and(|old| super::stand::stands_for(change, wanted, old))
        })
        .last()?;
    // The edge records who moved then. A restack can detach a Change
    // without changing the branch name. Undo and redo carry only the
    // original members still above this Change with its current target.
    let mut moved = taken["moved"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|cid| cid.as_str().map(str::to_owned))
        .collect::<Vec<_>>();
    if !moved.is_empty() {
        let stack = above(ctx, &change.id);
        let target = change.value("target");
        moved.retain(|cid| {
            stack.binary_search(cid).is_ok()
                && target.is_some()
                && ctx
                    .load(cid)
                    .is_ok_and(|upper| upper.value("target") == target)
        });
    }
    Some(Return {
        previous: taken["prior_target"].as_str()?.to_owned(),
        moved,
    })
}

/// Add the earlier target to a record that is about to be written.
pub(super) fn restore(ctx: &Ctx, change: &mut Change, name: &str) -> Result<()> {
    if defaults::recorded(ctx, change)?.as_deref() != Some(name) {
        wait(ctx, &change.id)?;
        change.add_fact("target", json!({"v": name, "why": "undo"}));
    }
    Ok(())
}

/// The records that moved along but whose head stays. A Change that was closed since keeps what it has.
pub(super) fn restore_others(
    ctx: &Ctx,
    targets: &BTreeMap<String, String>,
) -> Result<Vec<RefUpdate>> {
    let mut updates = Vec::new();
    for (cid, name) in targets {
        let Ok(mut change) = ctx.load(cid) else {
            continue;
        };
        if change.closed || defaults::recorded(ctx, &change)?.as_deref() == Some(name) {
            continue;
        }
        restore(ctx, &mut change, name)?;
        let meta = ctx.write_record(&change.meta)?;
        updates.push((format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta)));
    }
    Ok(updates)
}
