//! Which change a commit belongs to: the records say it, the `Stw-Id` trailer only when no record lists the commit
//! (D-20261223-156). The one place for readers.
//!
//! A record lists a commit through its `commits` facts (written when it lands: the numbers on the target) or because
//! the commit lies on a walk from its head, predecessors or kept commits down to a base.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use gix::ObjectId;
use serde_json::{json, Value};

use super::lookup::{self, WalkMemo};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{trailer, Result};
use crate::repo::is_ancestor;

/// The fact of a record that lists commits: `{"k":"commits","v":[sha],"target":ref,"why":..}`.
const FACT: &str = "commits";

/// Where an answer comes from, strongest first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Source {
    /// A record lists the commit among those it landed.
    Landed,
    /// The same, filled in afterwards from evidence (`why` is `derived`).
    Derived,
    /// A record lists the commit as saved work.
    Saved,
    /// Only the message names a change.
    Trailer,
    Unknown,
}

pub(crate) struct Owner {
    pub source: Source,
    /// More than one: the records disagree.
    pub ids: Vec<String>,
    /// Ids of the trailer that the record does not confirm.
    pub conflict: Vec<String>,
}

pub(crate) struct Membership {
    listed: HashMap<ObjectId, Vec<(String, Source)>>,
    readable: BTreeSet<String>,
    unreadable: Vec<String>,
}

/// The commits that the `commits` facts of a record list, each with its source.
pub(super) fn landed_facts(change: &Change) -> impl Iterator<Item = (ObjectId, Source)> + '_ {
    change.facts(FACT).flat_map(|fact| {
        let source = if fact["why"] == "derived" {
            Source::Derived
        } else {
            Source::Landed
        };
        fact["v"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| ObjectId::from_hex(v.as_str()?.as_bytes()).ok())
            .map(move |commit| (commit, source))
    })
}

impl Membership {
    /// Read every record once; no git process runs.
    pub(crate) fn read(ctx: &Ctx) -> Result<Membership> {
        let mut known = ctx.ids(LIVE)?;
        known.extend(ctx.ids(CLOSED)?);
        let mut out = Membership {
            listed: HashMap::new(),
            readable: BTreeSet::new(),
            unreadable: Vec::new(),
        };
        let mut memo = WalkMemo::default();
        for cid in known {
            let read = ctx.load(&cid).and_then(|change| {
                let walked = lookup::walked(ctx, &change, &mut memo)?;
                Ok((change, walked))
            });
            let Ok((change, walked)) = read else {
                out.unreadable.push(cid);
                continue;
            };
            for (commit, source) in landed_facts(&change) {
                out.add(commit, &cid, source);
            }
            for commit in walked {
                out.add(commit, &cid, Source::Saved);
            }
            out.readable.insert(cid);
        }
        Ok(out)
    }

    fn add(&mut self, commit: ObjectId, cid: &str, source: Source) {
        let entry = self.listed.entry(commit).or_default();
        match entry.iter_mut().find(|(id, _)| id == cid) {
            Some(found) => found.1 = found.1.min(source),
            None => entry.push((cid.to_string(), source)),
        }
    }

    pub(crate) fn readable(&self) -> &BTreeSet<String> {
        &self.readable
    }

    /// Records that could not be read: one of them may list any commit.
    pub(crate) fn unreadable(&self) -> &[String] {
        &self.unreadable
    }

    /// The change of `commit`. What a record lists as landed counts before saved work of another record.
    pub(crate) fn of(&self, ctx: &Ctx, commit: ObjectId) -> Result<Owner> {
        let named = lookup::trailer_ids(ctx.repo.find_commit(commit)?.message_raw()?);
        if let Some(entry) = self.listed.get(&commit) {
            let landed = entry.iter().any(|(_, s)| *s < Source::Saved);
            let chosen: Vec<&(String, Source)> = entry
                .iter()
                .filter(|(_, s)| !landed || *s < Source::Saved)
                .collect();
            let source = chosen
                .iter()
                .map(|(_, s)| *s)
                .min()
                .unwrap_or(Source::Saved);
            let mut ids: Vec<String> = chosen.into_iter().map(|(id, _)| id.clone()).collect();
            ids.sort();
            let conflict = named.into_iter().filter(|id| !ids.contains(id)).collect();
            return Ok(Owner {
                source,
                ids,
                conflict,
            });
        }
        let ids: Vec<String> = named
            .into_iter()
            .filter(|id| !self.unreadable.contains(id))
            .collect();
        Ok(Owner {
            source: if ids.is_empty() {
                Source::Unknown
            } else {
                Source::Trailer
            },
            ids,
            conflict: Vec::new(),
        })
    }
}

/// Where the base of a change stands, seen from a target: what lies below the base is not replayed.
pub(super) enum Below {
    /// On the target, or a change that lists it has landed there.
    There,
    /// An open change lists it: that one lands first.
    Open(String),
    /// A change that lists it landed, but not on this target.
    Elsewhere(String),
    /// Nothing says that it may be left out.
    Unknown,
}

/// The base of `cid` against the target tip `onto`. A record also lists the heads it had before, so the base still
/// belongs to the change below after that one was corrected.
pub(super) fn below(ctx: &Ctx, cid: &str, base: ObjectId, onto: ObjectId) -> Result<Below> {
    if is_ancestor(&ctx.repo, base, onto)? || super::proof::proof(ctx, base, onto)?.is_ok() {
        return Ok(Below::There);
    }
    let membership = Membership::read(ctx)?;
    let owner = membership.of(ctx, base)?;
    let mut found = Below::Unknown;
    for id in owner.ids.into_iter().filter(|id| id != cid) {
        // a message may name a change that has no record here
        if !membership.readable().contains(&id) {
            continue;
        }
        let change = ctx.load(&id)?;
        if !change.closed {
            found = Below::Open(id);
        } else if owner.source != Source::Trailer && change.status() == "landed" {
            // a message alone does not prove that a landed change had this commit
            if landed_on(ctx, &change, onto)? {
                return Ok(Below::There);
            }
            if matches!(found, Below::Unknown) {
                found = Below::Elsewhere(id);
            }
        }
    }
    Ok(found)
}

/// The landing of a closed change is part of `onto`.
fn landed_on(ctx: &Ctx, change: &Change, onto: ObjectId) -> Result<bool> {
    let proved = change
        .facts("closed")
        .last()
        .and_then(|fact| ObjectId::from_hex(fact["proof"]["against"].as_str()?.as_bytes()).ok());
    for commit in proved
        .into_iter()
        .chain(landed_facts(change).map(|(commit, _)| commit))
    {
        if ctx.repo.has_object(commit) && is_ancestor(&ctx.repo, commit, onto)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// The `commits` fact of a change that lands in `target_ref`: the numbers its commits have there, which are the
/// commits of the target above the base that name this change and no other. A commit without a `Stw-Id` line is never
/// listed: that the change has it on its walk does not say that it is the change's own (a commit of the target under a
/// base that stayed), and a listed number is permanent. [`unlisted`] names those that may be own.
pub(super) fn landed_fact(
    ctx: &Ctx,
    change: &Change,
    target_ref: &str,
    why: &str,
) -> Result<Option<Value>> {
    let Some(target) = ctx.reference(target_ref)? else {
        return Ok(None);
    };
    let mut shas = Vec::new();
    for commit in crate::repo::range_commits(&ctx.repo, target, change.base()?)? {
        if trailer::names_only(ctx, &change.id, commit)? {
            shas.push(commit.to_string());
        }
    }
    Ok((!shas.is_empty()).then(|| json!({"v": shas, "target": target_ref, "why": why})))
}

/// The commits of the work of a landing change that the target has, that have no `Stw-Id` line and that no other
/// record lists: the landed list leaves them out, so the landing names them.
pub(super) fn unlisted(
    ctx: &Ctx,
    change: &Change,
    tips: &[ObjectId],
    target_ref: &str,
) -> Result<Vec<ObjectId>> {
    let Some(target) = ctx.reference(target_ref)? else {
        return Ok(Vec::new());
    };
    let base = change.base()?;
    let mut without = BTreeSet::new();
    for tip in tips {
        for commit in crate::repo::range_commits(&ctx.repo, *tip, base)? {
            if ctx.repo.find_commit(commit)?.parent_ids().count() < 2
                && trailer::lacks_trailer(ctx, commit)?
                && is_ancestor(&ctx.repo, commit, target)?
            {
                without.insert(commit);
            }
        }
    }
    if without.is_empty() {
        return Ok(Vec::new());
    }
    let membership = Membership::read(ctx)?;
    let mut out = Vec::new();
    for commit in without {
        if membership
            .of(ctx, commit)?
            .ids
            .iter()
            .all(|id| *id == change.id)
        {
            out.push(commit);
        }
    }
    Ok(out)
}

/// For the commits of a topic report: the change that the record decides, else `None` and the line of the message
/// stays. A record decides when it names one change and, for work that did not land, no line says otherwise.
pub(super) fn decided(dir: &Path, commits: &[ObjectId]) -> Result<Vec<Option<String>>> {
    let ctx = Ctx::open(dir)?;
    let membership = Membership::read(&ctx)?;
    if !membership.unreadable().is_empty() {
        eprintln!(
            "note: the record of {} cannot be read; where only it lists a commit, the Stw-Id line decides",
            membership.unreadable().join(", ")
        );
    }
    commits
        .iter()
        .map(|commit| {
            let owner = membership.of(&ctx, *commit)?;
            let record = match owner.source {
                Source::Landed | Source::Derived => true,
                Source::Saved => owner.conflict.is_empty(),
                Source::Trailer | Source::Unknown => false,
            };
            let single = owner.ids.len() == 1;
            Ok(owner.ids.into_iter().next().filter(|_| record && single))
        })
        .collect()
}
