//! `stw change reconcile`: an open change whose work reached its target without `stw change land` (a
//! fast-forward merge in another work tree, a rebase merge on GitHub) is closed as landed. The proof is one of
//! two, each checked on its own: the saved head is an ancestor of the target tip, or every commit of the change
//! has a commit of the same `Stw-Id` and the same patch on the target. A change with only some commits there is
//! not landed. The record is written by the code of `land` (`close::close`); nothing is pushed or moved.
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use gix::ObjectId;
use serde_json::{json, Value};

use super::close::{self, Ending, DEFAULT_EXPIRY_DAYS};
use super::land::{self, Target};
use super::proof::{head_blocker, work_heads};
use super::store::{Change, Ctx, LIVE};
use super::trailer::has_single_canonical_line;
use super::{Refusal, Report, Result};
use crate::output::short;
use crate::patch_id::{commit_patch_key, PatchKey};
use crate::repo::{is_ancestor, range_commits};

pub struct Options {
    pub into: Option<String>,
    pub dry_run: bool,
}

/// What a run did to one change.
struct Row {
    id: String,
    /// `reconciled`, `would-reconcile`, `open` (the target lacks the work), `skipped` (a warning) or `ignored`.
    state: &'static str,
    code: Option<&'static str>,
    message: String,
    target_ref: Option<String>,
    target_tip: Option<ObjectId>,
    evidence: Vec<&'static str>,
    commits: Option<usize>,
}

impl Row {
    fn new(id: &str, state: &'static str) -> Row {
        Row {
            id: id.to_string(),
            state,
            code: None,
            message: String::new(),
            target_ref: None,
            target_tip: None,
            evidence: Vec::new(),
            commits: None,
        }
    }

    fn because(
        id: &str,
        state: &'static str,
        code: &'static str,
        message: impl Into<String>,
    ) -> Row {
        Row {
            code: Some(code),
            message: message.into(),
            ..Row::new(id, state)
        }
    }

    fn json(&self) -> Value {
        json!({
            "id": self.id,
            "state": self.state,
            "code": self.code,
            "message": self.message,
            "target_ref": self.target_ref,
            "target_tip": self.target_tip.map(|tip| tip.to_string()),
            "evidence": self.evidence,
            "commits": self.commits,
        })
    }

    fn line(&self) -> String {
        let mut line = format!("{}  {}", self.id, self.state);
        if let Some(target) = &self.target_ref {
            let _ = write!(line, "  {target}");
        }
        if !self.evidence.is_empty() {
            let _ = write!(line, "  ({})", self.evidence.join(", "));
        }
        if let Some(code) = self.code {
            let _ = write!(line, "  {code}: {}", self.message);
        }
        line.push('\n');
        line
    }
}

/// What the target has of a change.
#[derive(Default)]
struct Evidence {
    /// The saved head is an ancestor of the target tip.
    ancestor: bool,
    /// Commits of the change with a commit of the same `Stw-Id` and patch on the target.
    matched: usize,
    total: usize,
}

impl Evidence {
    fn by_patch(&self) -> bool {
        self.total > 0 && self.matched == self.total
    }

    fn kinds(&self) -> Vec<&'static str> {
        let mut out = Vec::new();
        if self.ancestor {
            out.push("ancestor");
        }
        if self.by_patch() {
            out.push("stw-id+patch-id");
        }
        out
    }
}

type Targets = std::result::Result<Vec<Target>, (&'static str, String)>;

/// The refs to look at: the named one, or the default branch that `origin/HEAD` names (the local branch of that
/// name first, then the remote-tracking one). Nothing is guessed.
fn targets(ctx: &Ctx, into: Option<&str>) -> Targets {
    if let Some(into) = into {
        return land::target(ctx, Some(into))
            .map(|found| vec![found])
            .map_err(|refusal| (refusal.code, refusal.message));
    }
    let named = match ctx.repo.try_find_reference("refs/remotes/origin/HEAD") {
        Ok(Some(head)) => match head.target() {
            gix::refs::TargetRef::Symbolic(name) => Some(name.as_bstr().to_string()),
            gix::refs::TargetRef::Object(_) => None,
        },
        _ => None,
    };
    let Some(full) = named else {
        return Err((
            "no-default-branch",
            "origin/HEAD is not set, so there is no default branch; name the target with --into"
                .into(),
        ));
    };
    let Some(name) = full.strip_prefix("refs/remotes/origin/") else {
        return Err((
            "no-default-branch",
            format!("origin/HEAD points to {full}; name the target with --into"),
        ));
    };
    let found: Vec<Target> = [format!("refs/heads/{name}"), full.clone()]
        .iter()
        .filter_map(|refname| land::target(ctx, Some(refname)).ok())
        .collect();
    if found.is_empty() {
        return Err((
            "missing-branch",
            format!("neither refs/heads/{name} nor {full} exists"),
        ));
    }
    Ok(found)
}

fn carries_id(ctx: &Ctx, commit: ObjectId, cid: &str) -> Result<bool> {
    let commit = ctx.repo.find_commit(commit)?;
    Ok(has_single_canonical_line(commit.message_raw()?, cid))
}

/// A commit of the change itself needs no line: its record lists it. One that names another change never counts.
fn own_of_record(ctx: &Ctx, commit: ObjectId, cid: &str) -> Result<bool> {
    Ok(!super::trailer::has_foreign(ctx, cid, commit)?)
}

/// Both proofs, each on its own.
fn evidence(ctx: &Ctx, change: &Change, base: ObjectId, tip: ObjectId) -> Result<Evidence> {
    let (cid, head) = (change.id.as_str(), change.head);
    // numbers that the record already lists as landed, for a change that was reopened
    let listed: BTreeSet<ObjectId> = super::membership::landed_facts(change)
        .map(|(commit, _)| commit)
        .collect();
    let ancestor = is_ancestor(&ctx.repo, head, tip)?;
    let own = range_commits(&ctx.repo, head, base)?;
    let mut keys: Vec<Option<PatchKey>> = Vec::new();
    for commit in &own {
        keys.push(if own_of_record(ctx, *commit, cid)? {
            commit_patch_key(&ctx.repo, *commit)?
        } else {
            None
        });
    }
    let mut theirs: BTreeSet<PatchKey> = BTreeSet::new();
    if keys.iter().any(Option::is_some) {
        for commit in range_commits(&ctx.repo, tip, base)? {
            if listed.contains(&commit) || carries_id(ctx, commit, cid)? {
                theirs.extend(commit_patch_key(&ctx.repo, commit)?);
            }
        }
    }
    let matched = keys
        .iter()
        .filter(|key| key.is_some_and(|key| theirs.contains(&key)))
        .count();
    Ok(Evidence {
        ancestor,
        matched,
        total: own.len(),
    })
}

/// One change. A refusal that is no `interrupted` becomes a warning of the row (the caller).
fn examine(ctx: &Ctx, cid: &str, targets: &Targets, dry_run: bool) -> Result<Row> {
    let _lock = if dry_run { None } else { Some(ctx.lock(cid)?) };
    let change = ctx.load(cid)?;
    if change.closed {
        let status = change.status().to_string();
        let code = if status == "abandoned" {
            "abandoned"
        } else {
            "closed"
        };
        return Ok(Row::because(
            cid,
            "ignored",
            code,
            format!("the change is {status}"),
        ));
    }
    let place = close::place(ctx, &change)?;
    // the record must hold what the worktree holds: else the work that is on the target may be only part of it
    if close::unsaved(ctx, &change, &place)?.changed {
        return Ok(Row::because(
            cid,
            "skipped",
            "unsaved-work",
            format!("the worktree has commits that the record lacks; run stw change save {cid}"),
        ));
    }
    let tips = work_heads(ctx, &change)?;
    if let Some(code) = head_blocker(&tips, change.head) {
        return Ok(Row::because(
            cid,
            "skipped",
            code,
            "the saved head is not the one work head of the change",
        ));
    }
    let targets = match targets {
        Ok(found) => found,
        Err((code, message)) => return Ok(Row::because(cid, "skipped", code, message.clone())),
    };
    let base = change.base()?;
    let mut chosen = None;
    let mut best: Option<(String, Evidence)> = None;
    for target in targets {
        let Some(tip) = ctx.reference(&target.refname)? else {
            continue;
        };
        let found = evidence(ctx, &change, base, tip)?;
        if found.ancestor || found.by_patch() {
            chosen = Some((target, tip, found));
            break;
        }
        if best.is_none() {
            best = Some((target.refname.clone(), found));
        }
    }
    let Some((target, tip, found)) = chosen else {
        let (refname, found) = best.unwrap_or_default();
        let mut row = if found.matched > 0 {
            Row::because(
                cid,
                "open",
                "partial",
                format!(
                    "{} of {} commits are on {refname}; a change with only some commits there is not landed",
                    found.matched, found.total
                ),
            )
        } else {
            Row::because(
                cid,
                "open",
                "not-on-target",
                format!("the work is not on {refname}"),
            )
        };
        row.target_ref = Some(refname).filter(|name| !name.is_empty());
        return Ok(row);
    };
    if let Err(refusal) = super::conflict_gate::require_no_open(ctx, cid, &change, tip) {
        let mut row = Row::because(cid, "open", "conflicted", refusal.message);
        row.target_ref = Some(target.refname.clone());
        return Ok(row);
    }
    // what closing would refuse (uncommitted files, a process in the worktree) is known before anything moves
    let removal = close::preflight(ctx, &change, &place, false, false)?;
    let record = super::local_review::public_result(ctx, &change, None)?;
    let publish = record.get("changelog").is_some() || record.get("review").is_some();
    if publish {
        close::check_public(ctx, cid, &record)?;
    }
    let mut row = Row::new(
        cid,
        if dry_run {
            "would-reconcile"
        } else {
            "reconciled"
        },
    );
    row.target_ref = Some(target.refname.clone());
    row.target_tip = Some(tip);
    row.evidence = found.kinds();
    row.commits = Some(found.total);
    if dry_run {
        return Ok(row);
    }
    let proof = json!({
        "kind": "reconcile",
        "via": "reconcile",
        "target_ref": target.refname,
        "target_tip": tip.to_string(),
        "evidence": row.evidence,
        "commits": found.total,
    });
    let closed = close::close(
        ctx,
        change,
        &place,
        removal,
        Ending {
            public_record: publish.then_some(record),
            status: "landed",
            proof: Some(proof),
            reason: None,
            expires_days: DEFAULT_EXPIRY_DAYS,
        },
    )?;
    let mut released = Report::new("done");
    super::claim::forget(ctx, cid, &mut released);
    row.message = closed.text().trim_end().to_string();
    Ok(row)
}

/// The changes of `ids` (every open change without) and what became of each.
fn reconcile(ctx: &Ctx, ids: &[String], options: &Options) -> Result<(Vec<Row>, usize)> {
    // closing may remove the worktree this was started in: work from the main work tree
    let ctx = Ctx::open(&ctx.main)?;
    let mut cids: Vec<String> = Vec::new();
    if ids.is_empty() {
        cids.extend(ctx.ids(LIVE)?);
    } else {
        for typed in ids {
            let cid = ctx.resolve_for_write(typed)?;
            if !cids.contains(&cid) {
                cids.push(cid);
            }
        }
    }
    let wanted = if cids.is_empty() {
        Ok(Vec::new())
    } else {
        targets(&ctx, options.into.as_deref())
    };
    let mut rows = Vec::new();
    let mut reconciled = 0;
    for cid in &cids {
        let row = match examine(&ctx, cid, &wanted, options.dry_run) {
            Ok(row) => row,
            Err(refusal) if refusal.code == "interrupted" => return Err(refusal),
            Err(refusal) => Row::because(cid, "skipped", refusal.code, refusal.message),
        };
        reconciled += usize::from(row.state == "reconciled");
        rows.push(row);
    }
    Ok((rows, reconciled))
}

pub fn run(ctx: &Ctx, ids: &[String], options: Options) -> Result<Report> {
    if !options.dry_run {
        crate::signals::arm_stop().map_err(Refusal::failed)?;
    }
    let (rows, reconciled) = reconcile(ctx, ids, &options)?;
    let mut report = Report::new(if options.dry_run { "planned" } else { "done" });
    if reconciled > 0 {
        report.writes = vec!["local-ref", "worktree", "file"];
    }
    for row in &rows {
        report.text.push_str(&row.line());
        if row.state == "reconciled" && !row.message.is_empty() {
            for line in row.message.lines() {
                let _ = writeln!(report.text, "    {line}");
            }
        }
        if let (Some(tip), true) = (row.target_tip, row.state == "reconciled") {
            let _ = writeln!(
                report.text,
                "    way back: stw change reopen {}  (target tip {})",
                row.id,
                short(&tip.to_string())
            );
        }
    }
    if options.dry_run {
        let would = rows.iter().filter(|r| r.state == "would-reconcile").count();
        let _ = writeln!(
            report.text,
            "would reconcile {would} changes; nothing was written"
        );
    } else {
        let _ = writeln!(report.text, "reconciled {reconciled} changes");
    }
    report.field(
        "changes",
        Value::Array(rows.iter().map(Row::json).collect()),
    );
    report.field("reconciled", json!(reconciled));
    report.field("dry_run", json!(options.dry_run));
    Ok(report)
}

/// The run of `stw sync`: every open change of the repository at `dir`. A failure only means that nothing
/// was reconciled; sync never stops for it.
pub(crate) fn sync_run(dir: &Path) -> usize {
    let Ok(ctx) = Ctx::open(dir) else {
        return 0;
    };
    let options = Options {
        into: None,
        dry_run: false,
    };
    reconcile(&ctx, &[], &options).map_or(0, |(_, reconciled)| reconciled)
}
