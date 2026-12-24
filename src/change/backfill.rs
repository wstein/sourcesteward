//! `stw change backfill-records`: the `commits` facts that records of changes landed by an older `stw` lack
//! (D-20261223-157). This version only shows the plan and writes nothing.
//!
//! The rule is that of a landing ([`super::membership`]): the commits of the target above a base of the record that
//! name the change and no other. The bases are tried from the newest to the oldest, for a base that was moved onto the
//! landed work leaves nothing above it; the first base that has such a commit counts.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::{json, Value};

use super::membership::{self, Membership};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{close, land, lookup, proof, trailer, Refusal, Report, Result};
use crate::output::short;

/// What the plan says of one record.
struct Row {
    id: String,
    /// Why the record is left as it is; `None`: it would get the list.
    skip: Option<&'static str>,
    meta: Option<ObjectId>,
    target_ref: Option<String>,
    base: Option<ObjectId>,
    /// `base` is not the newest base of the record.
    earlier_base: bool,
    commits: Vec<String>,
    /// Commits of the work without a `Stw-Id` line that are on the target and that no other record lists.
    unlisted: Vec<String>,
}

impl Row {
    fn skipped(id: &str, why: &'static str) -> Row {
        Row {
            id: id.to_string(),
            skip: Some(why),
            meta: None,
            target_ref: None,
            base: None,
            earlier_base: false,
            commits: Vec::new(),
            unlisted: Vec::new(),
        }
    }

    fn json(&self) -> Value {
        let mut out = json!({
            "id": self.id,
            "action": if self.skip.is_some() { "skip" } else { "fill" },
            "reason": self.skip,
            "target_ref": self.target_ref,
            "base": self.base.map(|b| b.to_string()),
            "earlier_base": self.earlier_base,
            "commits": self.commits,
        });
        if !self.unlisted.is_empty() {
            out["unlisted"] = json!(self.unlisted);
        }
        out
    }

    fn text(&self, out: &mut String) {
        let target = self.target_ref.as_deref().unwrap_or("");
        match self.skip {
            Some(why) => {
                let _ = writeln!(out, "{}  skip  {why}  {target}", self.id);
            }
            None => {
                let base = self.base.map(|b| short(&b.to_string()).to_string());
                let _ = writeln!(
                    out,
                    "{}  fill  {} commits  {target}  base {}{}",
                    self.id,
                    self.commits.len(),
                    base.unwrap_or_default(),
                    if self.earlier_base {
                        " (an earlier one)"
                    } else {
                        ""
                    }
                );
            }
        }
        if !self.unlisted.is_empty() {
            let _ = writeln!(
                out,
                "    possibly work of this change, without a Stw-Id line: {}",
                close::first_few(&self.unlisted)
            );
        }
    }
}

/// The commits of one target whose message names a change, by the id named.
type Named = HashMap<String, Vec<ObjectId>>;

fn named_on(ctx: &Ctx, target: ObjectId) -> Result<Named> {
    let mut out = Named::new();
    for commit in crate::repo::range_commits_excluding(&ctx.repo, target, &[])? {
        let found = ctx.repo.find_commit(commit)?;
        for cid in lookup::trailer_ids(found.message_raw()?) {
            out.entry(cid).or_default().push(commit);
        }
    }
    Ok(out)
}

struct Planner<'a> {
    ctx: &'a Ctx,
    into: Option<String>,
    membership: Membership,
    /// One walk per target, however many records landed there.
    targets: BTreeMap<String, (ObjectId, Named)>,
}

impl Planner<'_> {
    fn row(&mut self, cid: &str) -> Result<Row> {
        let change = self.ctx.load(cid)?;
        if change.status() != "landed" {
            return Ok(Row::skipped(cid, "not-landed"));
        }
        if change.facts("commits").next().is_some() {
            return Ok(Row::skipped(cid, "has-list"));
        }
        let recorded = change
            .facts("closed")
            .last()
            .and_then(|f| f["proof"]["target_ref"].as_str());
        let Some(target_ref) = recorded.map(str::to_string).or_else(|| self.into.clone()) else {
            return Ok(Row::skipped(cid, "no-target"));
        };
        let mut row = self.on_target(&change, &target_ref)?;
        row.target_ref = Some(target_ref);
        row.meta = change.meta_oid;
        Ok(row)
    }

    fn on_target(&mut self, change: &Change, target_ref: &str) -> Result<Row> {
        let cid = change.id.as_str();
        if !self.targets.contains_key(target_ref) {
            let Some(tip) = self.ctx.reference(target_ref)? else {
                return Ok(Row::skipped(cid, "target-gone"));
            };
            let named = named_on(self.ctx, tip)?;
            self.targets.insert(target_ref.to_string(), (tip, named));
        }
        let (tip, named) = &self.targets[target_ref];
        let mut own = Vec::new();
        for commit in named.get(cid).into_iter().flatten() {
            if trailer::names_only(self.ctx, cid, *commit)? {
                own.push(*commit);
            }
        }
        let mut bases: Vec<ObjectId> = change
            .facts("base")
            .filter_map(|f| ObjectId::from_hex(f["v"].as_str()?.as_bytes()).ok())
            .collect();
        bases.reverse();
        let mut tried = BTreeSet::new();
        let mut row = Row::skipped(cid, "no-commit-names-it");
        let newest = bases.first().copied();
        for base in bases {
            if !tried.insert(base) || own.is_empty() || !self.ctx.repo.has_object(base) {
                continue;
            }
            let mut above = Vec::new();
            for commit in &own {
                if !crate::repo::is_ancestor(&self.ctx.repo, *commit, base)? {
                    above.push(commit.to_string());
                }
            }
            if !above.is_empty() {
                row.skip = None;
                row.base = Some(base);
                row.earlier_base = Some(base) != newest;
                row.commits = above;
                break;
            }
        }
        if let Some(base) = row.base.or(newest) {
            let tips = proof::work_heads(self.ctx, change)?;
            let without = membership::lineless_on(self.ctx, &tips, base, *tip)?;
            row.unlisted = membership::of_no_other(self.ctx, &self.membership, cid, without)?
                .iter()
                .map(ToString::to_string)
                .collect();
        }
        Ok(row)
    }
}

/// The sum names the lists of the plan: a record, a target or a base that changed gives another one.
fn plan_sum(rows: &[Row]) -> String {
    let fill: Vec<Value> = rows
        .iter()
        .filter(|row| row.skip.is_none())
        .map(|row| {
            json!([
                row.id,
                row.meta.map(|m| m.to_string()),
                row.target_ref,
                row.base.map(|b| b.to_string()),
                row.commits
            ])
        })
        .collect();
    crate::sha256::hex(Value::Array(fill).to_string().as_bytes())
}

pub(super) fn run(ctx: &Ctx, into: Option<&str>) -> Result<Report> {
    let into = match into {
        Some(name) => Some(land::target(ctx, Some(name))?.refname),
        None => None,
    };
    let mut ids = ctx.ids(LIVE)?;
    ids.extend(ctx.ids(CLOSED)?);
    let mut planner = Planner {
        ctx,
        into,
        membership: Membership::read(ctx)?,
        targets: BTreeMap::new(),
    };
    let mut rows = Vec::new();
    for cid in &ids {
        rows.push(match planner.row(cid) {
            Ok(row) => row,
            Err(refusal) if refusal.code == "interrupted" => return Err(refusal),
            Err(_) => Row::skipped(cid, "unreadable-record"),
        });
        if crate::signals::stopped() {
            return Err(Refusal::interrupted());
        }
    }
    let mut report = Report::new("planned");
    let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        row.text(&mut report.text);
        if let Some(why) = row.skip {
            *skipped.entry(why).or_default() += 1;
        }
    }
    let fill = rows.iter().filter(|row| row.skip.is_none()).count();
    let sum = plan_sum(&rows);
    let reasons: Vec<String> = skipped
        .iter()
        .map(|(why, n)| format!("{why} {n}"))
        .collect();
    let _ = writeln!(
        report.text,
        "would fill {fill} records; skipped {}: {}\nplan_sum {sum}\nnothing was written; this version only shows the plan",
        rows.len() - fill,
        reasons.join(", ")
    );
    report.field(
        "records",
        Value::Array(rows.iter().map(Row::json).collect()),
    );
    report.field("fill", json!(fill));
    report.field("skipped", json!(skipped));
    report.field("plan_sum", json!(sum));
    Ok(report)
}
