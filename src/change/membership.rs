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
    /// Ids of the trailer that the record does not confirm (for `stw doctor records`).
    #[allow(dead_code)]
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

/// Commits from a tip down to a base that the walk for the landed list looks at.
const LANDED_LIMIT: usize = 10_000;

/// The `commits` fact of a change that lands in `target_ref`: the numbers its commits have there. A commit of the
/// own line that the target lacks was rebased or squashed; then the commits above the base on the target that name
/// only this change stand for it. A commit without a `Stw-Id` counts when it is above the oldest one that has the
/// line, so a base that is older than the work does not take commits of the target along.
pub(super) fn landed_fact(
    ctx: &Ctx,
    change: &Change,
    tips: &[ObjectId],
    target_ref: &str,
    why: &str,
) -> Result<Option<Value>> {
    let Some(target) = ctx.reference(target_ref)? else {
        return Ok(None);
    };
    let bases: BTreeSet<ObjectId> = change
        .facts("base")
        .filter_map(|f| ObjectId::from_hex(f["v"].as_str()?.as_bytes()).ok())
        .collect();
    let base = change.base()?;
    let mut listed = Vec::new();
    for tip in tips {
        let mut line = Vec::new();
        let mut at = *tip;
        while !bases.contains(&at) && line.len() < LANDED_LIMIT {
            let commit = ctx.repo.find_commit(at)?;
            let mut parents = commit.parent_ids();
            let parent = parents.next();
            line.push((at, parents.next().is_some()));
            match parent {
                Some(parent) => at = parent.detach(),
                None => break,
            }
        }
        let mut oldest = 0;
        for (index, (commit, _)) in line.iter().enumerate() {
            if trailer::names_only(ctx, &change.id, *commit)? {
                oldest = index + 1;
            }
        }
        for (commit, merge) in line.into_iter().take(oldest) {
            if !merge
                && !trailer::has_foreign(ctx, &change.id, commit)?
                && crate::repo::is_ancestor(&ctx.repo, commit, target)?
            {
                listed.push(commit);
            }
        }
    }
    for commit in crate::repo::range_commits(&ctx.repo, target, base)? {
        if trailer::names_only(ctx, &change.id, commit)? {
            listed.push(commit);
        }
    }
    let mut seen = BTreeSet::new();
    listed.retain(|commit| seen.insert(*commit));
    let shas: Vec<String> = listed.iter().map(ToString::to_string).collect();
    Ok((!shas.is_empty()).then(|| json!({"v": shas, "target": target_ref, "why": why})))
}

/// For the commits of a topic report: the change that the record decides, else `None` and the line of the message
/// stays. A record decides when it names one change and, for work that did not land, no line says otherwise.
pub(super) fn decided(dir: &Path, commits: &[ObjectId]) -> Result<Vec<Option<String>>> {
    let ctx = Ctx::open(dir)?;
    let membership = Membership::read(&ctx)?;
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
