//! `stw change backfill-records`: the `commits` facts that records of changes landed by an older `stw` lack
//! (D-20261223-157). The plan is shown, and `--apply` writes its lists as derived: all records in one journaled
//! operation, so `stw undo` takes back all or nothing.
//!
//! The first way is the rule of a landing ([`super::membership`]): the commits of the target above a base of the record
//! that name the change and no other. Only when no commit of the target names the change, the second way goes by content:
//! each commit of the record's own work is on the target itself or has one counterpart there with the same patch, author
//! and author time.
//! Either all of them are found and no other change has one, or the record is left as it is. Subjects are not compared.
//! The bases are tried from the newest to the oldest, for a base that was moved onto the landed work leaves nothing
//! above it.
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::{json, Value};

use super::membership::{self, Membership};
use super::run::{journaled_meta, room_for_locks, MetaMove};
use super::store::{Change, Ctx, CLOSED, LIVE};
use super::{close, land, lookup, proof, trailer, Refusal, Report, Result};
use crate::journal;
use crate::output::short;
use crate::patch_id::{commit_patch_key, PatchKey};

/// What the plan says of one record.
struct Row {
    id: String,
    /// Why the record is left as it is; `None`: it would get the list.
    skip: Option<&'static str>,
    /// How the commits were found: `trailer` or `content`.
    source: Option<&'static str>,
    meta: Option<ObjectId>,
    target_ref: Option<String>,
    base: Option<ObjectId>,
    /// `base` is not the newest base of the record.
    earlier_base: bool,
    commits: Vec<String>,
    /// Commits of the work without a `Stw-Id` line that are on the target and that no other record lists.
    unlisted: Vec<String>,
    /// The same, but other records have them too.
    shared: Vec<String>,
    /// By content: how many commits without a line were taken because the target has them themselves.
    from_target: usize,
    /// Records that cannot be read, which is why nothing is found by content.
    unreadable: Vec<String>,
}

impl Row {
    fn skipped(id: &str, why: &'static str) -> Row {
        Row {
            id: id.to_string(),
            skip: Some(why),
            source: None,
            meta: None,
            target_ref: None,
            base: None,
            earlier_base: false,
            commits: Vec::new(),
            unlisted: Vec::new(),
            shared: Vec::new(),
            from_target: 0,
            unreadable: Vec::new(),
        }
    }

    fn json(&self) -> Value {
        let mut out = json!({
            "id": self.id,
            "action": if self.skip.is_some() { "skip" } else { "fill" },
            "reason": self.skip,
            "source": self.source,
            "target_ref": self.target_ref,
            "base": self.base.map(|b| b.to_string()),
            "earlier_base": self.earlier_base,
            "commits": self.commits,
        });
        if !self.unlisted.is_empty() {
            out["unlisted"] = json!(self.unlisted);
        }
        if !self.shared.is_empty() {
            out["shared"] = json!(self.shared);
        }
        if self.source == Some("content") {
            out["lineless_from_target"] = json!(self.from_target);
        }
        if !self.unreadable.is_empty() {
            out["unreadable"] = json!(self.unreadable);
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
                    "{}  fill  {} commits  by {}  {target}  base {}{}",
                    self.id,
                    self.commits.len(),
                    self.source.unwrap_or_default(),
                    base.unwrap_or_default(),
                    if self.earlier_base {
                        " (an earlier one)"
                    } else {
                        ""
                    }
                );
            }
        }
        if self.from_target > 0 {
            let _ = writeln!(
                out,
                "    {} of them have no Stw-Id line and are on the target themselves: check that they are work of this change",
                self.from_target
            );
        }
        if !self.unreadable.is_empty() {
            let _ = writeln!(
                out,
                "    cannot be read, and may have any commit: {}",
                close::first_few(&self.unreadable)
            );
        }
        if !self.unlisted.is_empty() {
            let _ = writeln!(
                out,
                "    possibly work of this change, without a Stw-Id line: {}",
                close::first_few(&self.unlisted)
            );
        }
        if !self.shared.is_empty() {
            let _ = writeln!(
                out,
                "    without a Stw-Id line and other records have them too, so not named above: {}",
                close::first_few(&self.shared)
            );
        }
    }
}

/// The commits of one target.
struct Target {
    tip: ObjectId,
    commits: Vec<ObjectId>,
    /// Where each commit stands in the walk of the target: the order of a list.
    order: HashMap<ObjectId, usize>,
    /// The commits whose message names a change, by the id named.
    named: HashMap<String, Vec<ObjectId>>,
    /// The commits by their patch, read when the first record needs them.
    patches: Option<HashMap<PatchKey, Vec<ObjectId>>>,
}

fn read_target(ctx: &Ctx, tip: ObjectId) -> Result<Target> {
    let commits = crate::repo::range_commits_excluding(&ctx.repo, tip, &[])?;
    let mut named: HashMap<String, Vec<ObjectId>> = HashMap::new();
    for commit in &commits {
        let found = ctx.repo.find_commit(*commit)?;
        for cid in lookup::trailer_ids(found.message_raw()?) {
            named.entry(cid).or_default().push(*commit);
        }
    }
    let order = commits.iter().enumerate().map(|(n, c)| (*c, n)).collect();
    Ok(Target {
        tip,
        order,
        commits,
        named,
        patches: None,
    })
}

impl Target {
    fn patches(&mut self, ctx: &Ctx) -> Result<&HashMap<PatchKey, Vec<ObjectId>>> {
        if self.patches.is_none() {
            let mut patches: HashMap<PatchKey, Vec<ObjectId>> = HashMap::new();
            for commit in &self.commits {
                if crate::signals::stopped() {
                    return Err(Refusal::interrupted());
                }
                if let Some(key) = commit_patch_key(&ctx.repo, *commit)? {
                    patches.entry(key).or_default().push(*commit);
                }
            }
            self.patches = Some(patches);
        }
        Ok(self.patches.get_or_insert_with(HashMap::new))
    }
}

/// Author and author time, which a rebase keeps.
fn author(ctx: &Ctx, commit: ObjectId) -> Result<String> {
    let commit = ctx.repo.find_commit(commit)?;
    let author = commit.author()?;
    Ok(format!("{} {} {}", author.name, author.email, author.time))
}

/// The own work of a record: what lies between a base and its work heads, from the newest base that has something.
struct Own {
    base: ObjectId,
    tips: Vec<ObjectId>,
    commits: BTreeSet<ObjectId>,
    /// Commits that the record says HEAD only moved to (a fast-forward of the target in the worktree).
    foreign: BTreeSet<ObjectId>,
}

struct Planner<'a> {
    ctx: &'a Ctx,
    into: Option<String>,
    membership: Membership,
    /// One walk per target, however many records landed there.
    targets: BTreeMap<String, Target>,
}

/// What the edges of the record say came in by a move of HEAD alone; a head that work made is never among them.
fn moved_to(ctx: &Ctx, change: &Change, base: ObjectId) -> Result<BTreeSet<ObjectId>> {
    let oid = |v: &Value| ObjectId::from_hex(v.as_str()?.as_bytes()).ok();
    let mut moved = BTreeSet::new();
    let mut made = BTreeSet::new();
    let mut moves = Vec::new();
    for edge in change.facts("edge") {
        let (Some(old), Some(new)) = (oid(&edge["old"]), oid(&edge["new"])) else {
            continue;
        };
        if edge["origin"] != "foreign" {
            made.insert(new);
        } else if ctx.repo.has_object(old) && ctx.repo.has_object(new) {
            moves.push((old, new));
        }
    }
    let mut left_work = false;
    for (old, new) in moves {
        left_work |= made.contains(&old) && old != new;
        let brought = crate::repo::range_commits_excluding(&ctx.repo, new, &[old, base])?;
        // Returning below the recorded tip is ambiguous too. A separate
        // commit already known to have come from outside remains foreign.
        let mut returning = brought.iter().any(|id| made.contains(id));
        if left_work && !returning && !moved.contains(&new) {
            for tip in &made {
                if ctx.repo.has_object(*tip) && crate::repo::is_ancestor(&ctx.repo, new, *tip)? {
                    returning = true;
                    break;
                }
            }
        }
        if returning {
            if brought
                .iter()
                .any(|id| !made.contains(id) && !moved.contains(id))
            {
                return Err(Refusal::new(
                    "origin-unknown",
                    "a move returned to recorded work",
                    format!("stw change show {}", change.id),
                ));
            }
        } else {
            moved.extend(brought);
        }
    }
    Ok(moved)
}

/// The bases of a record, newest first, each once.
fn bases(ctx: &Ctx, change: &Change) -> Vec<ObjectId> {
    let mut seen = BTreeSet::new();
    let mut bases: Vec<ObjectId> = change
        .facts("base")
        .filter_map(|f| ObjectId::from_hex(f["v"].as_str()?.as_bytes()).ok())
        .collect();
    bases.reverse();
    bases.retain(|base| seen.insert(*base) && ctx.repo.has_object(*base));
    bases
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
        if !self.targets.contains_key(&target_ref) {
            let Some(tip) = self.ctx.reference(&target_ref)? else {
                let mut row = Row::skipped(cid, "target-gone");
                row.target_ref = Some(target_ref);
                return Ok(row);
            };
            let target = read_target(self.ctx, tip)?;
            self.targets.insert(target_ref.clone(), target);
        }
        let mut row = if self.targets[&target_ref].named.contains_key(cid) {
            self.by_line(&change, &target_ref)?
        } else {
            self.by_content(&change, &target_ref)?
        };
        row.target_ref = Some(target_ref);
        row.meta = change.meta_oid;
        Ok(row)
    }

    fn own(&self, change: &Change) -> Result<Option<Own>> {
        let tips = proof::work_heads(self.ctx, change)?;
        for base in bases(self.ctx, change) {
            let mut commits = BTreeSet::new();
            for tip in &tips {
                commits.extend(crate::repo::range_commits(&self.ctx.repo, *tip, base)?);
            }
            let foreign = moved_to(self.ctx, change, base)?;
            commits.retain(|commit| !foreign.contains(commit));
            if !commits.is_empty() {
                return Ok(Some(Own {
                    base,
                    tips,
                    commits,
                    foreign,
                }));
            }
        }
        Ok(None)
    }

    /// Say which commits of the work have no line and are on the target.
    fn lineless(&self, row: &mut Row, own: &Own, base: ObjectId, tip: ObjectId) -> Result<()> {
        let mut without = membership::lineless_on(self.ctx, &own.tips, base, tip)?;
        without.retain(|commit| !own.foreign.contains(commit));
        let alone = membership::of_no_other(self.ctx, &self.membership, &row.id, without.clone())?;
        row.shared = without
            .iter()
            .filter(|commit| !alone.contains(commit))
            .map(ToString::to_string)
            .collect();
        row.unlisted = alone.iter().map(ToString::to_string).collect();
        Ok(())
    }

    fn by_line(&mut self, change: &Change, target_ref: &str) -> Result<Row> {
        let cid = change.id.as_str();
        let target = &self.targets[target_ref];
        let tip = target.tip;
        let mut own = Vec::new();
        for commit in target.named.get(cid).into_iter().flatten() {
            if trailer::names_only(self.ctx, cid, *commit)? {
                own.push(*commit);
            }
        }
        let bases = bases(self.ctx, change);
        let mut row = Row::skipped(cid, "no-commit-names-it");
        for base in &bases {
            let mut above = Vec::new();
            for commit in &own {
                if !crate::repo::is_ancestor(&self.ctx.repo, *commit, *base)? {
                    above.push(commit.to_string());
                }
            }
            if !above.is_empty() {
                row.skip = None;
                row.source = Some("trailer");
                row.base = Some(*base);
                row.earlier_base = Some(base) != bases.first();
                row.commits = above;
                break;
            }
        }
        // the names of commits without a line are a hint: a record whose work cannot be told keeps its row
        match self.own(change) {
            Ok(Some(own)) => {
                let base = row.base.unwrap_or(own.base);
                self.lineless(&mut row, &own, base, tip)?;
            }
            Ok(None) => {}
            Err(refusal) if refusal.code == "origin-unknown" => {}
            Err(refusal) => return Err(refusal),
        }
        Ok(row)
    }

    fn by_content(&mut self, change: &Change, target_ref: &str) -> Result<Row> {
        let cid = change.id.as_str();
        let own = match self.own(change) {
            Ok(Some(own)) => own,
            Ok(None) => return Ok(Row::skipped(cid, "no-commits")),
            Err(refusal) if refusal.code == "origin-unknown" => {
                return Ok(Row::skipped(cid, "origin-unknown"))
            }
            Err(refusal) => return Err(refusal),
        };
        // a record that cannot be read may have any of them
        let unreadable = self.membership.unreadable();
        if !unreadable.is_empty() {
            let mut row = Row::skipped(cid, "other-record-unreadable");
            row.unreadable = unreadable.to_vec();
            return Ok(row);
        }
        let tip = self.targets[target_ref].tip;
        let mut found = Vec::new();
        let mut why = BTreeSet::new();
        for commit in &own.commits {
            match self.counterpart(target_ref, cid, *commit)? {
                Ok(there) if found.contains(&there) => {
                    why.insert("ambiguous-content");
                }
                Ok(there) => found.push(there),
                Err(reason) => {
                    why.insert(reason);
                }
            }
        }
        // the first of these that applies to any commit
        let reason = [
            "merge-or-empty",
            "claimed-by-other",
            "content-missing",
            "ambiguous-content",
        ]
        .into_iter()
        .find(|reason| why.contains(reason));
        let mut row = Row::skipped(cid, reason.unwrap_or_default());
        let newest = bases(self.ctx, change).first().copied();
        row.base = Some(own.base);
        row.earlier_base = Some(own.base) != newest;
        if reason.is_none() {
            row.skip = None;
            row.source = Some("content");
            row.from_target = found.iter().filter(|c| own.commits.contains(*c)).count();
            let order = &self.targets[target_ref].order;
            found.sort_by_key(|commit| order.get(commit));
            row.commits = found.iter().map(ToString::to_string).collect();
        } else {
            self.lineless(&mut row, &own, own.base, tip)?;
        }
        Ok(row)
    }

    /// Where one own commit is on the target: itself, or the one commit with its patch.
    fn counterpart(
        &mut self,
        target_ref: &str,
        cid: &str,
        commit: ObjectId,
    ) -> Result<std::result::Result<ObjectId, &'static str>> {
        let ctx = self.ctx;
        let found = ctx.repo.find_commit(commit)?;
        let parents = found.parent_ids().count();
        let empty = match found.parent_ids().next() {
            Some(parent) => ctx.repo.find_commit(parent)?.tree()?.id == found.tree()?.id,
            None => false,
        };
        if parents > 1 || empty {
            return Ok(Err("merge-or-empty"));
        }
        if self.of_another(cid, commit)? {
            return Ok(Err("claimed-by-other"));
        }
        let Some(target) = self.targets.get_mut(target_ref) else {
            return Ok(Err("content-missing"));
        };
        if crate::repo::is_ancestor(&ctx.repo, commit, target.tip)? {
            return Ok(Ok(commit));
        }
        let Some(key) = commit_patch_key(&ctx.repo, commit)? else {
            return Ok(Err("merge-or-empty"));
        };
        let mut same = target.patches(ctx)?.get(&key).cloned().unwrap_or_default();
        // the same patch may be another change's: a rebase and a cherry-pick keep author and author time
        let wanted = author(ctx, commit)?;
        let mut by_author = Vec::new();
        for other in std::mem::take(&mut same) {
            if author(ctx, other)? == wanted {
                by_author.push(other);
            }
        }
        let there = match by_author[..] {
            [] => return Ok(Err("content-missing")),
            [there] => there,
            _ => return Ok(Err("ambiguous-content")),
        };
        if self.of_another(cid, there)? {
            return Ok(Err("claimed-by-other"));
        }
        Ok(Ok(there))
    }

    /// A line or a record gives `commit` to another change.
    fn of_another(&self, cid: &str, commit: ObjectId) -> Result<bool> {
        let message = self.ctx.repo.find_commit(commit)?;
        let named = lookup::trailer_ids(message.message_raw()?);
        let owner = self.membership.of(self.ctx, commit)?;
        Ok(named.iter().chain(&owner.ids).any(|id| id != cid))
    }
}

/// Two records that content gives the same commit get none of it: which of them it is cannot be told.
fn drop_twice_found(rows: &mut [Row]) {
    let mut count: HashMap<String, usize> = HashMap::new();
    for commit in rows.iter().flat_map(|row| &row.commits) {
        *count.entry(commit.clone()).or_default() += 1;
    }
    for row in rows {
        if row.source == Some("content") && row.commits.iter().any(|c| count[c] > 1) {
            row.skip = Some("claimed-by-other");
            row.source = None;
            row.commits.clear();
        }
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
                row.source,
                row.commits
            ])
        })
        .collect();
    crate::sha256::hex(Value::Array(fill).to_string().as_bytes())
}

const AGAIN: &str = "stw change backfill-records";

fn moved(cid: &str) -> Refusal {
    Refusal::new(
        "moved-since",
        format!("the record of {cid} moved after the plan; nothing was written"),
        AGAIN,
    )
}

/// Append its list to each record that the plan fills, in one operation. Returns its id; `None`: nothing to fill.
fn write(ctx: &Ctx, rows: &[Row]) -> Result<Option<String>> {
    let mut fill: Vec<&Row> = rows.iter().filter(|row| row.skip.is_none()).collect();
    // the order in which every run takes the locks
    fill.sort_by(|a, b| a.id.cmp(&b.id));
    room_for_locks();
    let mut locks = Vec::with_capacity(fill.len());
    for row in &fill {
        locks.push(ctx.lock(&row.id)?);
    }
    let mut moves = Vec::with_capacity(fill.len());
    for row in fill {
        let mut change = ctx.load(&row.id)?;
        let Some(before) = change.meta_oid.filter(|meta| row.meta == Some(*meta)) else {
            return Err(moved(&row.id));
        };
        change.add_fact(
            "commits",
            json!({"v": row.commits, "target": row.target_ref, "why": "derived", "source": row.source}),
        );
        moves.push(MetaMove {
            cid: change.id.clone(),
            closed: change.closed,
            before,
            after: ctx.write_record(&change.meta)?,
        });
    }
    if crate::signals::stopped() {
        return Err(Refusal::interrupted());
    }
    journaled_meta(ctx, "backfill-records", &ctx.top, &moves).map_err(|mut refusal| {
        if refusal.code == "moved-since" {
            refusal.next = AGAIN.into();
        }
        refusal
    })
}

pub(super) fn run(
    ctx: &Ctx,
    into: Option<&str>,
    apply: bool,
    wanted_sum: Option<&str>,
) -> Result<Report> {
    if apply {
        // an interrupt stops before the records are written, never in between
        crate::signals::arm_stop().map_err(Refusal::failed)?;
    }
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
    drop_twice_found(&mut rows);
    let sum = plan_sum(&rows);
    let operation = if apply {
        if wanted_sum.is_some_and(|wanted| wanted != sum) {
            return Err(Refusal::new(
                "plan-changed",
                format!("the plan has the sum {sum} now; nothing was written"),
                AGAIN,
            ));
        }
        journal::pause_point("backfill-after-plan");
        write(ctx, &rows)?
    } else {
        None
    };
    let mut report = Report::new(if apply { "done" } else { "planned" });
    let mut skipped: BTreeMap<&str, usize> = BTreeMap::new();
    for row in &rows {
        row.text(&mut report.text);
        if let Some(why) = row.skip {
            *skipped.entry(why).or_default() += 1;
        }
    }
    let fill = rows.iter().filter(|row| row.skip.is_none()).count();
    let by_content = rows.iter().filter(|r| r.source == Some("content")).count();
    let reasons: Vec<String> = skipped
        .iter()
        .map(|(why, n)| format!("{why} {n}"))
        .collect();
    let _ = writeln!(
        report.text,
        "{} {fill} records ({} by trailer, {by_content} by content); skipped {}: {}\nplan_sum {sum}",
        if apply { "filled" } else { "would fill" },
        fill - by_content,
        rows.len() - fill,
        reasons.join(", ")
    );
    if !apply {
        report
            .text
            .push_str("nothing was written; --apply writes these lists\n");
    } else {
        report.field("filled", json!(fill));
        report.field("operation", json!(operation));
        match &operation {
            Some(id) => {
                let _ = writeln!(report.text, "operation {id}");
                report.writes = vec!["local-ref"];
                report.next("stw undo", "takes back every list of this run");
            }
            None => report.text.push_str("nothing was written\n"),
        }
    }
    report.field(
        "records",
        Value::Array(rows.iter().map(Row::json).collect()),
    );
    report.field("fill", json!(fill));
    report.field("by_content", json!(by_content));
    report.field("skipped", json!(skipped));
    report.field("plan_sum", json!(sum));
    Ok(report)
}
