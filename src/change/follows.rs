//! What a Change sits on: a branch, or the Change below it. The fact is `{"k":"follows","v":VALUE}` with a full
//! branch ref or `change:<ID>`; the last one counts and an empty value removes. An older stw ignores it.
//! A record without one is read from its base, and nothing is written for that.
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};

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
    let holds = |tip: ObjectId| crate::repo::is_ancestor(&ctx.repo, base, tip).unwrap_or(false);
    if let Some((name, _)) = tips(ctx).iter().find(|(_, tip)| holds(*tip)) {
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

/// The branch or Change that a typed value of `set --follows` names for `own`; a Change that leads back to `own`
/// is refused.
pub(super) fn resolve(ctx: &Ctx, own: &str, typed: &str) -> Result<Target> {
    let next = "stw change set ID --follows BRANCH|ID";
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
    let cid = ctx.resolve(typed).map_err(|_| {
        Refusal::new(
            "unknown-follows",
            format!(
                "{:?} names no branch and no change",
                typed.chars().take(80).collect::<String>()
            ),
            next,
        )
    })?;
    let mut seen = BTreeSet::new();
    let mut at = cid.clone();
    loop {
        if at == own {
            return Err(Refusal::new(
                "follows-cycle",
                format!("change {own} would follow itself"),
                next,
            ));
        }
        if !seen.insert(at.clone()) {
            break;
        }
        let below = ctx.load(&at).ok().and_then(|change| of(ctx, &change));
        let Some((Target::Change(deeper), _)) = below else {
            break;
        };
        at = deeper;
    }
    Ok(Target::Change(cid))
}
