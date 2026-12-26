//! What a Change sits on: a branch, or the Change below it. The fact is `{"k":"follows","v":VALUE}` with a full
//! branch ref or `change:<ID>`; the last one counts and an empty value removes. An older stw ignores it.
//! A record without one is read from its base, and nothing is written for that.
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{CLOSED, LIVE};
use super::view::display_text;
use super::{defaults, id, Change, Ctx, Refusal, Result};

pub(super) const KIND: &str = "follows";
const CHANGE: &str = "change:";

#[derive(Clone, PartialEq, Eq)]
pub(super) enum Target {
    Branch(String),
    Change(String),
}

impl Target {
    fn parse(value: &str) -> Option<Target> {
        if let Some(cid) = value.strip_prefix(CHANGE) {
            return (id::normalize(cid).as_deref() == Some(cid))
                .then(|| Target::Change(cid.to_string()));
        }
        (value.starts_with("refs/heads/") || value.starts_with("refs/remotes/"))
            .then(|| Target::Branch(value.to_string()))
    }

    pub(super) fn value(&self) -> String {
        match self {
            Target::Branch(name) => name.clone(),
            Target::Change(cid) => format!("{CHANGE}{cid}"),
        }
    }
}

/// What one command reads once for all the Changes that it shows.
#[derive(Default)]
pub(super) struct Cache {
    tips: OnceCell<Vec<(String, ObjectId)>>,
    heads: OnceCell<BTreeMap<ObjectId, BTreeSet<String>>>,
    walks: RefCell<BTreeMap<ObjectId, Walk>>,
    targets: RefCell<BTreeMap<String, Option<Current>>>,
    distances: RefCell<BTreeMap<(ObjectId, ObjectId, bool), Value>>,
}

/// The history of one tip, walked only as far as a question needed and never twice.
struct Walk {
    seen: HashSet<ObjectId>,
    next: VecDeque<ObjectId>,
}

/// Is `base` in the history of `tip`? Many records ask, so each commit is read once for all of them.
fn holds(ctx: &Ctx, tip: ObjectId, base: ObjectId) -> bool {
    let mut walks = ctx.follows.walks.borrow_mut();
    let walk = walks.entry(tip).or_insert_with(|| Walk {
        seen: HashSet::from([tip]),
        next: VecDeque::from([tip]),
    });
    while !walk.seen.contains(&base) {
        let Some(id) = walk.next.pop_front() else {
            return false;
        };
        // a commit that a shallow clone does not have ends that line
        let Ok(commit) = ctx.repo.find_commit(id) else {
            continue;
        };
        for parent in commit.parent_ids() {
            if walk.seen.insert(parent.detach()) {
                walk.next.push_back(parent.detach());
            }
        }
    }
    true
}

/// The default branches with their tips: local ones first, in the order of their names.
fn tips(ctx: &Ctx) -> &[(String, ObjectId)] {
    ctx.follows.tips.get_or_init(|| {
        let Ok(names) = defaults::default_names(ctx) else {
            return Vec::new();
        };
        let mut local = Vec::new();
        let mut remote = Vec::new();
        let found = ctx.repo.references().ok();
        let all = found.as_ref().and_then(|refs| refs.all().ok());
        for mut reference in all.into_iter().flatten().flatten() {
            let name = reference.name().as_bstr().to_string();
            let (short, list) = if let Some(short) = name.strip_prefix("refs/heads/") {
                (Some(short), &mut local)
            } else {
                let rest = name.strip_prefix("refs/remotes/");
                (
                    rest.and_then(|rest| rest.split_once('/')).map(|(_, b)| b),
                    &mut remote,
                )
            };
            let Some(at) = short.and_then(|short| {
                names
                    .iter()
                    .position(|name| name.eq_ignore_ascii_case(short))
            }) else {
                continue;
            };
            if let Ok(tip) = reference.peel_to_id() {
                list.push((at, name.clone(), tip.detach()));
            }
        }
        local.sort();
        remote.sort();
        local
            .into_iter()
            .chain(remote)
            .map(|(_, name, tip)| (name, tip))
            .collect()
    })
}

/// Which Changes had a commit as their own head, now or earlier. A record that cannot be read names none.
fn heads(ctx: &Ctx) -> &BTreeMap<ObjectId, BTreeSet<String>> {
    ctx.follows.heads.get_or_init(|| {
        let mut out: BTreeMap<ObjectId, BTreeSet<String>> = BTreeMap::new();
        let mut ids = ctx.ids(LIVE).unwrap_or_default();
        ids.extend(ctx.ids(CLOSED).unwrap_or_default());
        for cid in ids {
            let Ok(change) = ctx.load_for_status(&cid) else {
                continue;
            };
            let oid = |v: &Value| {
                v.as_str()
                    .and_then(|hex| ObjectId::from_hex(hex.as_bytes()).ok())
            };
            // a commit that was a base of the Change is not its work
            let bases: BTreeSet<ObjectId> =
                change.facts("base").filter_map(|f| oid(&f["v"])).collect();
            let earlier = change.facts("edge").filter_map(|f| oid(&f["old"]));
            for head in std::iter::once(change.head).chain(earlier) {
                if !bases.contains(&head) {
                    out.entry(head).or_default().insert(cid.clone());
                }
            }
        }
        out
    })
}

/// The default branch that holds `base`, else the one other Change that had it as a head.
fn derive(ctx: &Ctx, own: &str, base: ObjectId) -> Option<Target> {
    if let Some((name, _)) = tips(ctx).iter().find(|(_, tip)| holds(ctx, *tip, base)) {
        return Some(Target::Branch(name.clone()));
    }
    let mut others = heads(ctx).get(&base)?.iter().filter(|cid| *cid != own);
    let one = others.next()?;
    others.next().is_none().then(|| Target::Change(one.clone()))
}

/// What `start` records: never a closed Change, which the new one does not sit on for work.
pub(super) fn at_start(ctx: &Ctx, own: &str, base: ObjectId) -> Option<Target> {
    derive(ctx, own, base).filter(|target| match target {
        Target::Branch(_) => true,
        Target::Change(cid) => ctx.load(cid).is_ok_and(|change| !change.closed),
    })
}

fn recorded(change: &Change) -> Option<Target> {
    change.value(KIND).and_then(Target::parse)
}

/// What `change` follows and whether the record says so.
pub(super) fn of(ctx: &Ctx, change: &Change) -> Option<(Target, &'static str)> {
    if let Some(target) = recorded(change) {
        return Some((target, "recorded"));
    }
    let base = change.base().ok()?;
    derive(ctx, &change.id, base).map(|target| (target, "derived"))
}

/// `{kind, value, source}` or `null`, the same in every command.
pub(super) fn json(ctx: &Ctx, change: &Change) -> Value {
    match of(ctx, change) {
        Some((Target::Branch(name), source)) => {
            json!({"kind": "branch", "value": name, "source": source})
        }
        Some((Target::Change(cid), source)) => {
            json!({"kind": "change", "value": cid, "source": source})
        }
        None => Value::Null,
    }
}

/// `refs/heads/main` or `change <ID>`, with ` (derived)` when the record does not say it.
pub(super) fn line(follows: &Value) -> Option<String> {
    let value = display_text(follows["value"].as_str()?);
    let kind = if follows["kind"] == "change" {
        "change "
    } else {
        ""
    };
    let derived = if follows["source"] == "derived" {
        " (derived)"
    } else {
        ""
    };
    Some(format!("{kind}{value}{derived}"))
}

#[derive(Clone, Copy)]
enum Current {
    Tip(ObjectId),
    Closed(&'static str),
}

// A list reads each named target once. The lower Change's saved head is the shared record,
// even if somebody has made another commit in its worktree.
fn current(ctx: &Ctx, target: &Target) -> Option<Current> {
    let mut targets = ctx.follows.targets.borrow_mut();
    *targets
        .entry(target.value())
        .or_insert_with(|| match target {
            Target::Branch(name) => ctx.reference(name).ok().flatten().map(Current::Tip),
            Target::Change(id) => {
                let below = ctx.load_for_status(id).ok()?;
                match (below.closed, below.status()) {
                    (true, "landed") => Some(Current::Closed("landed")),
                    (true, "abandoned") => Some(Current::Closed("abandoned")),
                    (false, _) => Some(Current::Tip(below.head)),
                    _ => None,
                }
            }
        })
}

/// The distance starts at the saved base. A branch counts its side of the range; a lower
/// Change that no longer contains the base was rewritten, not merely extended.
pub(super) fn behind(ctx: &Ctx, change: &Change, follows: &Value) -> Value {
    // A closed Change has no base left to move. Do not look up a moving target or walk it for `list --all`.
    if change.closed {
        return Value::Null;
    }
    let Some(value) = follows["value"].as_str() else {
        return Value::Null;
    };
    let stopped = |state: &str| json!({"state": state, "commits": null});
    let target = if follows["kind"] == "change" {
        Target::Change(value.to_owned())
    } else {
        Target::Branch(value.to_owned())
    };
    let tip = match current(ctx, &target) {
        Some(Current::Tip(tip)) => tip,
        Some(Current::Closed(reason)) => return stopped(reason),
        None => return stopped("unknown"),
    };
    let Ok(base) = change.base() else {
        return stopped("unknown");
    };
    let lower = matches!(target, Target::Change(_));
    let mut distances = ctx.follows.distances.borrow_mut();
    distances
        .entry((base, tip, lower))
        .or_insert_with(|| {
            let repo = &ctx.repo;
            if repo.find_commit(tip).is_err() || repo.find_commit(base).is_err() {
                return stopped("unknown");
            }
            if base == tip {
                return json!({"state":"current", "commits":0});
            }
            if !matches!(repo.shallow_commits(), Ok(None)) {
                return stopped("unknown");
            }
            if lower {
                match crate::repo::is_ancestor(repo, base, tip) {
                    Ok(true) => {}
                    Ok(false) => return stopped("rewritten"),
                    Err(_) => return stopped("unknown"),
                }
            }
            match crate::repo::range_len(repo, tip, base) {
                Ok(0) => json!({"state":"current", "commits":0}),
                Ok(n) => json!({"state":"behind", "commits":n}),
                Err(_) => stopped("unknown"),
            }
        })
        .clone()
}

pub(super) fn distance_text(doc: &Value) -> String {
    match doc["behind"]["state"].as_str() {
        Some("behind") => format!("behind {}", doc["behind"]["commits"]),
        Some("current") => "current".into(),
        Some("rewritten") => "rewritten".into(),
        Some("abandoned") => "abandoned".into(),
        Some("landed") => "landed".into(),
        _ => "behind ?".into(),
    }
}

/// The branch or Change that a typed value of `restack --onto` names for `own`; a Change that leads back to `own`
/// is refused.
pub(super) fn resolve(ctx: &Ctx, own: &str, typed: &str) -> Result<Target> {
    let next = "stw change restack ID --onto ID|BRANCH";
    let full = typed.starts_with("refs/heads/") || typed.starts_with("refs/remotes/");
    let names = if full {
        vec![typed.to_string()]
    } else {
        vec![
            format!("refs/heads/{typed}"),
            format!("refs/remotes/{typed}"),
        ]
    };
    for name in names {
        if matches!(ctx.reference(&name), Ok(Some(_))) {
            return Ok(Target::Branch(name));
        }
    }
    let cid = ctx.resolve(typed).map_err(|refusal| {
        // several changes fit: say which, not that none does
        if refusal.code == "ambiguous-id" {
            return refusal;
        }
        Refusal::new(
            "unknown-follows",
            format!(
                "{:?} names no branch and no change",
                typed.chars().take(80).collect::<String>()
            ),
            next,
        )
    })?;
    refuse_cycle(ctx, own, &cid)?;
    Ok(Target::Change(cid))
}

/// A manual rebase can change the parent without changing the saved
/// link. A stale parent tip alone is not proof: the child can be behind.
pub(super) fn repair_link(ctx: &Ctx, change: &mut Change) -> Result<bool> {
    let Some(base) = super::trailer::own_base(ctx, &change.id, change.head)? else {
        return Ok(false);
    };
    let current = recorded(change);
    let valid = match &current {
        Some(Target::Branch(name)) => ctx
            .reference(name)?
            .is_some_and(|tip| holds(ctx, tip, base)),
        Some(Target::Change(id)) => heads(ctx).get(&base).is_some_and(|ids| ids.contains(id)),
        None => return Ok(false),
    };
    if valid {
        return Ok(false);
    }
    // Use the same ordered evidence as derive. A local default branch
    // wins over its tracking ref, even when the branch advanced after save.
    let mut candidates = Vec::new();
    if let Some((name, _)) = tips(ctx).iter().find(|(_, tip)| holds(ctx, *tip, base)) {
        candidates.push(Target::Branch(name.clone()));
    } else {
        if let Some(ids) = heads(ctx).get(&base) {
            for id in ids {
                if *id != change.id && !ctx.load(id)?.closed {
                    candidates.push(Target::Change(id.clone()));
                }
            }
        }
        for reference in ctx.repo.references()?.all()? {
            let mut reference = reference.map_err(|e| Refusal::failed(e.to_string()))?;
            let name = reference.name().as_bstr().to_string();
            if (name.starts_with("refs/heads/") || name.starts_with("refs/remotes/"))
                && !name.ends_with("/HEAD")
                && reference.peel_to_id()?.detach() == base
            {
                candidates.push(Target::Branch(name));
            }
        }
    }
    let target = match candidates.as_slice() {
        [] => return Err(Refusal::new(
            "unknown-base",
            format!("{}: the saved link does not match {base}, and no open Change or branch names that base", change.id),
            format!("stw change restack {} --onto ID|BRANCH", change.id),
        )),
        [only] => only,
        _ => {
            return Err(Refusal::new(
                "ambiguous-base",
                format!(
                    "{}: several targets name {base}: {}",
                    change.id,
                    candidates
                        .iter()
                        .map(Target::value)
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                format!("stw change restack {} --onto ID|BRANCH", change.id),
            ))
        }
    };
    if let Target::Change(id) = target {
        refuse_cycle(ctx, &change.id, id)?;
    }
    if change.base()? != base {
        change.add_fact(
            "base",
            serde_json::json!({"v":base.to_string(),"why":"repair"}),
        );
    }
    change.add_fact(KIND, serde_json::json!({"v":target.value()}));
    Ok(true)
}

/// Refuse when `first` is `own` or leads back to it.
fn refuse_cycle(ctx: &Ctx, own: &str, first: &str) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut at = first.to_string();
    loop {
        if at == own {
            return Err(Refusal::new(
                "follows-cycle",
                format!("change {own} would follow itself"),
                "stw change restack ID --onto ID|BRANCH",
            ));
        }
        if !seen.insert(at.clone()) {
            return Ok(());
        }
        let below = ctx.load(&at).ok().and_then(|change| of(ctx, &change));
        let Some((Target::Change(deeper), _)) = below else {
            return Ok(());
        };
        at = deeper;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_closed_change_does_not_even_look_up_the_distance_target() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let ctx = Ctx::open(dir.path()).ok().unwrap();
        let closed = Change {
            id: "G000000000001".into(),
            meta: json!({"facts":[]}),
            meta_oid: None,
            head: ctx.repo.empty_tree().id,
            closed: true,
            local: Default::default(),
        };
        let target = json!({"kind":"branch", "value":"refs/heads/main", "source":"recorded"});
        assert_eq!(behind(&ctx, &closed, &target), Value::Null);
        assert!(ctx.follows.targets.borrow().is_empty());
        assert!(ctx.follows.distances.borrow().is_empty());
    }
}
