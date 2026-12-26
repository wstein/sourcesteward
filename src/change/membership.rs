//! Which change a commit belongs to: the records say it, the `Stw-Id` trailer only when no record lists the commit
//! (D-20261223-156). The one place for readers.
//!
//! A record lists a commit through its `commits` facts (written when it lands: the numbers on the target) or because
//! the commit lies on a walk from its head, predecessors or kept commits down to a base. A commit of a default
//! branch counts on such a walk only when its message names the change, it is the head, or it lies between the head and
//! the last base of a landed change.
use std::collections::{BTreeSet, HashMap};
use std::path::Path;

use gix::ObjectId;
use serde_json::{json, Value};

use super::lookup::{self, WalkMemo};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{trailer, Result};
use crate::repo::{is_ancestor, range_commits};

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

/// Why the work of a change may not reach a target: a commit below or between its own work, and what keeps it.
pub(super) struct Blocker {
    pub commit: ObjectId,
    /// The commit would be left out by a replay; else it would reach the target with the work.
    pub dropped: bool,
    /// If this replay is missing a recorded lower head, move this Change first.
    pub move_first: Option<String>,
    pub why: Why,
}

pub(super) enum Why {
    /// An open change lists or names it: that one lands first.
    Open(String),
    /// Its change was closed without landing.
    Abandoned(String),
    /// Its change landed, but the last landing is not on the target.
    Elsewhere(String),
    /// Its change landed on the target, and this commit was no part of that: an earlier form, or taken out.
    Replaced(String),
    /// The record of its change, or one that may list it, cannot be read.
    Unreadable(String),
    /// A line names a change, but no record here says that the commit landed.
    Unconfirmed(String),
    /// Nothing says whose it is, so it may not be left out.
    Unknown,
}

/// What is to be said about work that passes.
#[derive(Default)]
pub(super) struct Passed {
    /// Commits that no change lists or names and that reach the target with the work.
    pub unowned: usize,
    /// Recorded earlier forms of lower Changes left out in favor of their new work.
    pub left_out: Vec<String>,
}

#[derive(Default)]
struct Stack {
    carried: BTreeSet<String>,
    /// (the first Change to rebase, the missing Change it follows).
    gap: Option<(String, String)>,
}

/// Only an open Change that the new target carries may replace its recorded
/// earlier work. A link to an unrelated head alone is not evidence. Stop at
/// the first closed Change: from there the proof of landing applies as usual.
fn stack_below(ctx: &Ctx, own: &str, first: Option<&str>, tip: ObjectId) -> Result<Stack> {
    let mut stack = Stack::default();
    let mut previous = own.to_owned();
    let mut next = first.map(str::to_string);
    while let Some(id) = next {
        if id == own || stack.carried.contains(&id) {
            return Err(super::Refusal::new(
                "follows-cycle",
                format!("the stack below {own} loops back to {id}"),
                format!("stw change show {id}"),
            ));
        }
        let below = ctx.load(&id)?;
        if below.closed {
            break;
        }
        if !is_ancestor(&ctx.repo, below.head, tip)? {
            // Stop the proof here. Only the diagnostic can use this missing link.
            stack.gap = Some((previous, id));
            break;
        }
        previous.clone_from(&id);
        stack.carried.insert(id);
        next = match super::follows::of(ctx, &below) {
            Some((super::follows::Target::Change(cid), _)) => Some(cid),
            _ => None,
        };
    }
    Ok(stack)
}

/// The one check of `land`, `prepare` and `rebase` before the work `base..head` of `cid` reaches the target tip
/// `onto`. Every commit that is not the change's own and would reach the target, or that a replay would leave out,
/// must belong to a change whose last landing is on `onto`. Such a commit of a landed change may only be left out: one
/// that would come along is not on the target, so it was no part of the landing. A commit of no change may only come
/// along. A rebase onto an open Change may also drop recorded predecessors of that
/// Change and of the open Changes it carries (see [`stack_below`]).
pub(super) fn check_below(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    head: ObjectId,
    onto: ObjectId,
    lower: Option<&str>,
) -> Result<std::result::Result<Passed, Blocker>> {
    let fast_forward = is_ancestor(&ctx.repo, onto, head)?;
    let named = |commit: ObjectId| -> Result<Vec<String>> {
        Ok(lookup::trailer_ids(
            ctx.repo.find_commit(commit)?.message_raw()?,
        ))
    };
    // newest first: the nearest change is the one to name
    let mut checked = Vec::new();
    for commit in range_commits(&ctx.repo, head, if fast_forward { onto } else { base })? {
        let ids = named(commit)?;
        let here = !fast_forward && is_ancestor(&ctx.repo, commit, onto)?;
        // a commit that names this change and no other is its own
        if !here && !(!ids.is_empty() && ids.iter().all(|id| id == cid)) {
            checked.push((commit, ids, false));
        }
    }
    // a replay leaves out what lies below the base; that is fine when the target has its content
    if !fast_forward
        && !is_ancestor(&ctx.repo, base, onto)?
        && super::proof::proof(ctx, base, onto)?.is_err()
    {
        for commit in range_commits(&ctx.repo, base, onto)? {
            checked.push((commit, named(commit)?, true));
        }
    }
    let mut passed = Passed::default();
    if checked.is_empty() {
        return Ok(Ok(passed));
    }
    let membership = Membership::read(ctx)?;
    let stack = stack_below(ctx, cid, lower, onto)?;
    let mut below = BTreeSet::new();
    for (commit, named, dropped) in checked {
        let mut replaced = BTreeSet::new();
        let listed: Vec<&str> = membership
            .listed
            .get(&commit)
            .into_iter()
            .flatten()
            .map(|(id, _)| id.as_str())
            .collect();
        let mut ids: Vec<&str> = listed.clone();
        ids.extend(named.iter().map(String::as_str));
        ids.sort_unstable();
        ids.dedup();
        let own = ids.contains(&cid);
        ids.retain(|id| *id != cid);
        let mut blocking: Option<(u8, Why)> = None;
        let mut landed = None;
        for id in ids {
            let found = if membership.unreadable.iter().any(|u| u == id) {
                (3, Why::Unreadable(id.into()))
            } else if !membership.readable.contains(id) {
                // a name without any record here names no change: the commit is nobody's
                continue;
            } else {
                let change = ctx.load(id)?;
                if !change.closed {
                    // When rebasing onto the Change below, its new head replaces its
                    // own earlier work. A trailer alone never authorizes a drop.
                    if dropped && stack.carried.contains(id) && listed.contains(&id) {
                        replaced.insert(id.to_string());
                        continue;
                    }
                    (0, Why::Open(id.into()))
                } else if change.status() != "landed" {
                    (1, Why::Abandoned(id.into()))
                } else if !landed_on(ctx, &change, onto)? {
                    (2, Why::Elsewhere(id.into()))
                } else if listed.contains(&id) && dropped {
                    landed = Some(change);
                    continue;
                } else if listed.contains(&id) {
                    (2, Why::Replaced(id.into()))
                } else {
                    // a message alone does not prove that a landed change had this commit
                    (4, Why::Unconfirmed(id.into()))
                }
            };
            if blocking.as_ref().is_none_or(|(rank, _)| found.0 < *rank) {
                blocking = Some(found);
            }
        }
        if let Some(change) = landed {
            below.insert(change.id);
            continue;
        }
        let why = match blocking {
            Some((_, why)) => why,
            // the own work of the change: only its record lists it
            None if !dropped && own => continue,
            None if !replaced.is_empty() => {
                below.extend(replaced);
                continue;
            }
            None => match membership.unreadable.first() {
                Some(id) => Why::Unreadable(id.clone()),
                None if dropped => Why::Unknown,
                None => {
                    passed.unowned += 1;
                    continue;
                }
            },
        };
        let move_first = match (&stack.gap, &why) {
            (Some((first, missing)), Why::Open(other))
                if dropped
                    && first != cid
                    && missing == other
                    && listed.contains(&other.as_str()) =>
            {
                Some(first.clone())
            }
            _ => None,
        };
        return Ok(Err(Blocker {
            commit,
            move_first,
            dropped,
            why,
        }));
    }
    passed.left_out = below.into_iter().collect();
    Ok(Ok(passed))
}

/// The last landing of a change: the tip that the target had with it, and the commits that it listed.
fn last_landing(facts: &[Value]) -> (Option<ObjectId>, Vec<ObjectId>) {
    let id = |v: &Value| ObjectId::from_hex(v.as_str()?.as_bytes()).ok();
    let (mut tip, mut commits) = (None, Vec::new());
    for fact in facts {
        if fact["k"] == "closed" {
            let proof = &fact["proof"];
            tip = id(&proof["against"]).or_else(|| id(&proof["target_tip"]));
            commits.clear();
        } else if fact["k"] == FACT {
            let listed = fact["v"].as_array().into_iter().flatten();
            commits = listed.filter_map(id).collect();
        }
    }
    (tip, commits)
}

/// The LAST landing of a closed change is part of `onto`: its tip, or every commit that it listed.
pub(super) fn landed_on(ctx: &Ctx, change: &Change, onto: ObjectId) -> Result<bool> {
    let facts = change.meta["facts"].as_array().map(Vec::as_slice);
    let (tip, commits) = last_landing(facts.unwrap_or_default());
    let there = |commit: ObjectId| -> Result<bool> {
        Ok(ctx.repo.has_object(commit) && is_ancestor(&ctx.repo, commit, onto)?)
    };
    if let Some(tip) = tip {
        if there(tip)? {
            return Ok(true);
        }
    }
    for commit in &commits {
        if !there(*commit)? {
            return Ok(false);
        }
    }
    Ok(!commits.is_empty())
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
    for commit in range_commits(&ctx.repo, target, change.base()?)? {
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
    let without = lineless_on(ctx, tips, change.base()?, target)?;
    if without.is_empty() {
        return Ok(Vec::new());
    }
    of_no_other(ctx, &Membership::read(ctx)?, &change.id, without)
}

/// The commits above `base` up to the `tips` that `target` has and that have no `Stw-Id` line, merges aside.
pub(super) fn lineless_on(
    ctx: &Ctx,
    tips: &[ObjectId],
    base: ObjectId,
    target: ObjectId,
) -> Result<BTreeSet<ObjectId>> {
    let mut without = BTreeSet::new();
    for tip in tips {
        for commit in range_commits(&ctx.repo, *tip, base)? {
            if ctx.repo.find_commit(commit)?.parent_ids().count() < 2
                && trailer::lacks_trailer(ctx, commit)?
                && is_ancestor(&ctx.repo, commit, target)?
            {
                without.insert(commit);
            }
        }
    }
    Ok(without)
}

/// Of `commits`, those that no record but the one of `cid` lists.
pub(super) fn of_no_other(
    ctx: &Ctx,
    membership: &Membership,
    cid: &str,
    commits: BTreeSet<ObjectId>,
) -> Result<Vec<ObjectId>> {
    let mut out = Vec::new();
    for commit in commits {
        if membership.of(ctx, commit)?.ids.iter().all(|id| id == cid) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "1111111111111111111111111111111111111111";
    const B: &str = "2222222222222222222222222222222222222222";

    fn id(hex: &str) -> ObjectId {
        ObjectId::from_hex(hex.as_bytes()).unwrap()
    }

    #[test]
    fn only_the_facts_of_the_last_landing_count() {
        let first = [
            json!({"k": "closed", "proof": {"against": A}}),
            json!({"k": "commits", "v": [A]}),
        ];
        assert_eq!(last_landing(&first), (Some(id(A)), vec![id(A)]));
        // a later landing that lists nothing does not keep the list of the earlier one
        let mut again = first.to_vec();
        again.push(json!({"k": "closed", "proof": {"against": B}}));
        assert_eq!(last_landing(&again), (Some(id(B)), Vec::new()));
        // a reconcile names the tip of its target
        again.push(json!({"k": "closed", "proof": {"kind": "reconcile", "target_tip": A}}));
        assert_eq!(last_landing(&again), (Some(id(A)), Vec::new()));
    }
}
