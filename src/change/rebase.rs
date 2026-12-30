//! `stw change rebase`: replay the saved commits of a Change onto a branch or the Change below it. A conflict does not stop it: the commit
//! holds a view or the file of the new base, and a record holds the sides. The plan is computed in memory; nothing is
//! written with `--dry-run`, and the worktree never moves while it holds unsaved work.
use super::retarget;
use std::fmt::Write as _;
use std::path::Path;

use gix::bstr::BString;
use gix::objs::Write as _;
use gix::ObjectId;
use serde_json::{json, Value};

use super::close::{self, Place};
use super::defaults::default_names;
use super::land::{self, Target};
use super::membership::{self, Blocker, Passed, Why};
use super::proof::{proof, work_heads};
use super::store::{Change, Ctx};
use super::view::display_text;
use super::{conflict_gate, conflict_records, edges, stand, write_update, Refusal, Report, Result};
use crate::conflicts::record::Kind;
use crate::conflicts::replay::{former_names, records, replay_keeping, suggested_name, Kept, Open};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::journal;
use crate::oplog::undo_plan::shell_word;
use crate::output::{p2s, short};
use crate::replay::ReplayError;
use crate::repo::{is_ancestor, range_commits};

/// A named branch wins. Otherwise follow the branch or the saved head below the Change.
/// Only a Change without either needs the old default-branch lookup.
fn onto_target(ctx: &Ctx, change: &Change, onto: Option<&str>) -> Result<Target> {
    if let Some(name) = onto {
        return land::target(ctx, Some(name));
    }
    use super::follows::{self, Target as Follow};
    match follows::of(ctx, change).map(|(target, _)| target) {
        Some(Follow::Branch(name)) => {
            let name = super::defaults::below(ctx, change, Some(&name))?.unwrap_or(name);
            return land::target(ctx, Some(&name));
        }
        Some(Follow::Change(cid)) => {
            let below = ctx.load(&cid)?;
            if cid == change.id {
                return Err(Refusal::new(
                    "follows-cycle",
                    format!("{cid} cannot follow itself"),
                    format!("stw change restack {cid} --onto BRANCH"),
                ));
            }
            if !below.closed {
                return Ok(Target {
                    name: cid.clone(),
                    refname: format!("{}{cid}/head", super::store::LIVE),
                    local: false,
                });
            }
            if below.status() == "landed" {
                let landing = below.facts("closed").last();
                if let Some(branch) = landing.and_then(|f| f["proof"]["target_ref"].as_str()) {
                    return land::target(ctx, Some(branch));
                }
            } else {
                return Err(Refusal::new(
                    "base-not-landed",
                    format!("{cid} was abandoned. Reopen it or name a branch with --onto"),
                    format!("stw change reopen {cid}"),
                ));
            }
        }
        None => {}
    }
    if let Some(name) = super::defaults::recorded(ctx, change)? {
        return land::target(ctx, Some(&name));
    }
    let mut found: Vec<String> = Vec::new();
    for name in default_names(ctx)? {
        if ctx.reference(&format!("refs/heads/{name}"))?.is_some() && !found.contains(&name) {
            found.push(name);
        }
    }
    match &found[..] {
        [name] => land::target(ctx, Some(name)),
        _ => Err(Refusal::usage(
            "onto-required",
            if found.is_empty() {
                "no local default branch is known: name the branch to rebase onto".to_string()
            } else {
                format!(
                    "more than one local default branch ({}): name the one to rebase onto",
                    found.join(", ")
                )
            },
            "stw change rebase <ID> --onto <branch>",
        )),
    }
}

/// Refuse what `membership::check_below` finds, for `rebase`, `prepare` and `land` alike.
pub(super) fn require_clear(
    ctx: &Ctx,
    change: &Change,
    onto: &Target,
    tip: ObjectId,
) -> Result<Passed> {
    let cid = &change.id;
    let lower = onto
        .refname
        .starts_with(super::store::LIVE)
        .then_some(onto.name.as_str());
    match membership::check_below(ctx, cid, change.base()?, change.head, tip, lower)? {
        Ok(passed) => Ok(passed),
        Err(blocker) => {
            if let (Some(below), Why::Open(other)) = (&blocker.move_first, &blocker.why) {
                return Err(Refusal::new(
                    "base-not-landed",
                    format!("{below} does not carry the latest head of {other}. Rebase {below} before moving {cid}"),
                    format!("stw change rebase {below}"),
                ));
            }
            if let Why::Elsewhere(other) = &blocker.why {
                if onto.local && landed_ahead(ctx, other, &onto.name, tip).unwrap_or(false) {
                    return Err(Refusal::new(
                        "base-not-landed",
                        format!(
                            "{other} landed on origin/{0}. Sync {0} before moving {cid}",
                            onto.name
                        ),
                        "stw sync",
                    ));
                }
            }
            Err(refusal(cid, onto, blocker))
        }
    }
}

/// Recommend sync only for a fast-forward to a tracking branch with the last landing.
fn landed_ahead(ctx: &Ctx, cid: &str, name: &str, tip: ObjectId) -> Result<bool> {
    let Some(upstream) = ctx.reference(&format!("refs/remotes/origin/{name}"))? else {
        return Ok(false);
    };
    let lower = ctx.load(cid)?;
    Ok(is_ancestor(&ctx.repo, tip, upstream)? && membership::landed_on(ctx, &lower, upstream)?)
}

fn refusal(cid: &str, onto: &Target, blocker: Blocker) -> Refusal {
    let name = &onto.name;
    let unreadable = matches!(&blocker.why, Why::Unreadable(_));
    let commit = short(&blocker.commit.to_string()).to_string();
    let holds = if blocker.dropped {
        format!("{cid} is built on commit {commit}")
    } else {
        format!("{cid} brings commit {commit}")
    };
    if onto.refname.starts_with(super::store::LIVE) {
        // A Change id is not a branch or a Git revision. No land or git
        // rebase command can use it in place of a branch name.
        let (reason, next) = match &blocker.why {
            Why::Unreadable(other) => (
                format!("the record of {other} cannot be read"),
                "stw doctor records".to_string(),
            ),
            Why::Abandoned(other) => (
                format!("{other} was abandoned"),
                format!("stw change reopen {other}"),
            ),
            Why::Unknown => (
                "no Change lists it".to_string(),
                format!("stw change show {cid}"),
            ),
            Why::Open(other)
            | Why::Elsewhere(other)
            | Why::Replaced(other)
            | Why::Unconfirmed(other) => (
                format!("the work of {other} is not accounted for on {name}"),
                format!("stw change show {cid}"),
            ),
        };
        let refusal = Refusal::new(
            "base-not-landed",
            format!(
                "{holds}: {reason}. Check the saved base and what {cid} follows before moving it"
            ),
            next,
        );
        return if unreadable {
            refusal.after_start()
        } else {
            refusal
        };
    }
    let full = blocker.commit;
    let word = shell_word(name);
    let (message, next) = match blocker.why {
        Why::Open(other) => (
            format!("{holds} of {other}, which is not on {name}. Land {other} first"),
            format!("stw change land {other} --into {}", shell_word(name)),
        ),
        Why::Abandoned(other) => (
            format!(
                "{holds} of {other}, which was abandoned: it is not on {name}. Reopen {other} and land it on \
                 {name}, or take the commit out of {cid} with `git rebase`"
            ),
            format!("stw change reopen {other}"),
        ),
        Why::Elsewhere(other) => (
            format!(
                "{holds} of {other}, which landed, but not on {name}. Bring that landing to {name}, or reopen \
                 {other} and land it there with `stw change land {other} --into {word}`"
            ),
            format!("stw change reopen {other}"),
        ),
        Why::Replaced(other) => (
            format!(
                "{holds} of {other}, which landed on {name} without it (an earlier form, or taken out). Take it out of \
                 {cid} with `git rebase -i {word}` in its worktree"
            ),
            format!("stw change show {other}"),
        ),
        Why::Unreadable(other) => (
            format!("{holds}, and the record of {other} cannot be read: it may not be on {name}"),
            "stw doctor records".to_string(),
        ),
        Why::Unconfirmed(other) => (
            format!(
                "{holds}, whose message names {other}, and no record says that it landed on {name}. Take it out of \
                 {cid} with `git rebase -i {word}` in its worktree"
            ),
            format!("stw change show {other}"),
        ),
        Why::Unknown => (
            format!(
                "the base of {cid} is not on {name}: rebasing only the saved commits would drop what is below \
                 them, from {commit} on. To leave that out, run `git rebase --onto {word} {full}` in its worktree"
            ),
            format!("git rebase --onto {word} {full}"),
        ),
    };
    let refusal = Refusal::new("base-not-landed", message, next);
    if unreadable {
        refusal.after_start()
    } else {
        refusal
    }
}

#[cfg(test)]
mod branch_refusal_tests {
    use super::*;

    #[test]
    fn generated_commands_keep_the_branch_word() {
        for branch in ["release/owner's", "release/branch'xy'z", "release/cost$USD"] {
            let target = Target {
                name: branch.into(),
                refname: format!("refs/heads/{branch}"),
                local: true,
            };
            for why in [
                Why::Open("OTHER".into()),
                Why::Elsewhere("OTHER".into()),
                Why::Replaced("OTHER".into()),
                Why::Unconfirmed("OTHER".into()),
                Why::Unknown,
            ] {
                let blocker = Blocker {
                    commit: ObjectId::from_hex(b"1111111111111111111111111111111111111111")
                        .unwrap(),
                    dropped: true,
                    move_first: None,
                    why,
                };
                let result = refusal("CHANGE", &target, blocker);
                let command = if result.message.contains('`') {
                    result.message.split('`').nth(1).unwrap()
                } else {
                    result.next.as_str()
                };
                let words = crate::cli::next_command_tests::next_command_words(command).unwrap();
                assert!(words.iter().any(|word| word == branch), "{command}");
            }
        }
    }
}

/// What a check that passed has to say.
pub(super) fn note_passed(report: &mut Report, passed: &Passed) {
    if passed.unowned > 0 {
        let _ = writeln!(
            report.text,
            "note: {} commit(s) that no Change lists or names come along",
            passed.unowned
        );
        report.field("unowned_commits", json!(passed.unowned));
    }
    for lower in &passed.left_out {
        let _ = writeln!(
            report.text,
            "note: this change is built on an earlier form of {lower}; the target supplies its current content"
        );
    }
    if !passed.left_out.is_empty() {
        report.field("left_out", json!(passed.left_out));
    }
}

/// What one file in conflict means for the person: where each version is.
fn note(open: &Open, onto: &str, elsewhere: Option<&str>) -> (String, Value) {
    let raw = open.path.to_string();
    let was: Vec<String> = former_names(&open.terms)
        .iter()
        .map(ToString::to_string)
        .collect();
    let mut path = display_text(&raw);
    if !was.is_empty() {
        let names: Vec<String> = was.iter().map(|name| display_text(name)).collect();
        path = format!("{path} (was {})", names.join(", "));
    }
    // the last added side is the newest version that the Change had
    let terms = open.terms.terms();
    let own = terms.last().and_then(|term| term.side);
    let base_deleted = terms.first().is_some_and(|term| term.side.is_none());
    // Replay kept a folder and with it an unchanged file the Change deleted.
    // A later commit adds another pair of terms, so this reason no longer applies.
    let blocked = open.kind == Kind::ModifyDelete
        && matches!(terms, [onto_side, base, mine]
            if onto_side.side.is_some() && onto_side.side == base.side && mine.side.is_none());
    // the commit of a submodule is in the repository of the submodule
    let see = own.map(|side| match side.mode {
        0o160000 => format!("git -C {} show {}", shell_word(&raw), side.oid),
        _ => format!("git show {}", side.oid),
    });
    let kind = match open.kind {
        Kind::Binary => "binary",
        Kind::ModifyDelete if blocked => "keeping the folder would undo the deletion",
        Kind::ModifyDelete => "changed on one side, deleted on the other",
        Kind::AddAdd => "added on both sides",
        Kind::Rename => "renamed",
        Kind::SubmoduleConflict => "submodule",
        Kind::Mode => "file mode",
        Kind::FileDirectory => "file and folder of one name",
        Kind::Text | Kind::Unknown => "conflict",
    };
    let modes: Vec<Option<bool>> = [open.terms.terms().first(), open.terms.terms().last()]
        .into_iter()
        .map(|term| term.and_then(|t| t.side).map(|side| side.mode == 0o120000))
        .collect();
    let kind = match modes[..] {
        [Some(there), Some(mine)] if there != mine => {
            "a symbolic link on one side, a file on the other"
        }
        _ => kind,
    };
    let suggested = suggested_name(&open.terms);
    let text = if open.view {
        format!("  {path}: both versions are in marker blocks in the file")
    } else if let Some(suggested) = &suggested {
        let suggested = display_text(&suggested.to_string());
        format!("  {path}: the folder was renamed; the file stays at its own path, its place there is {suggested}")
    } else if open.in_tree {
        format!("  {path}: {kind}. Both files are in the worktree: yours here, the one of {onto} under its name")
    } else {
        let there = if let Some(name) = elsewhere {
            format!("The file of {onto} is at {}", display_text(name))
        } else if base_deleted {
            format!("{onto} has no such file")
        } else {
            format!("The file is the version of {onto}")
        };
        match &see {
            Some(see) => {
                format!("  {path}: {kind}. {there}; YOUR version is NOT in the worktree: {see}")
            }
            None if open
                .terms
                .terms()
                .iter()
                .skip(1)
                .all(|term| term.side.is_none()) =>
            {
                format!("  {path}: {kind}. {there}; your side does not have it")
            }
            None => format!("  {path}: {kind}. {there}; your side deleted it"),
        }
    };
    let row = json!({
        "path": raw,
        "was": was,
        "suggested": suggested.map(|s| s.to_string()),
        "kind": if blocked { json!("blocked-deletion") } else { json!(open.kind) },
        "in_worktree": open.view || open.in_tree,
        "own_version": own.map(|s| s.oid.to_string()),
    });
    (text, row)
}

/// The computed rebase: nothing of it is written yet.
struct Plan {
    mem: gix::Repository,
    kept: Vec<Kept>,
    head: ObjectId,
    onto: ObjectId,
    passed: Passed,
}

fn plan(
    ctx: &Ctx,
    change: &Change,
    ws: Option<&Path>,
    target: &Target,
    onto: ObjectId,
    requested: Option<&str>,
) -> Result<Plan> {
    let cid = &change.id;
    let look = format!("stw change show {cid}");
    let (base, head) = (change.base()?, change.head);
    let passed = require_clear(ctx, change, target, onto)?;
    let replaced = range_commits(&ctx.repo, head, base)?;
    for commit in &replaced {
        if ctx.repo.find_commit(*commit)?.parent_ids().count() > 1 {
            return Err(Refusal::new(
                "merge-commits",
                format!("{cid} holds merge commits, which a rebase would flatten"),
                look,
            ));
        }
    }
    if let Some(owner) = conflict_gate::replay_blocker(ctx, change)? {
        // A squash can keep the markers even after the Change below has saved its resolution.
        if owner != *cid
            && ctx.load_for_status(&owner).is_ok_and(|below| {
                conflict_gate::pending(ctx, &below).is_ok_and(|pending| pending.is_empty())
            })
        {
            return Err(Refusal::new(
                "conflicted",
                format!(
                    "{cid} would replay a conflict of {owner}, but {owner} has no open conflict left. \
                     In the worktree of {cid}, undo the squash with `stw undo`, then run `stw change rebase {cid}`"
                ),
                "stw undo",
            ));
        }
        return Err(Refusal::new(
            "conflicted",
            format!("{cid} would replay an open conflict of {owner}. Resolve it before rebasing"),
            format!("stw change resolve {owner}"),
        ));
    }
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), look.clone()))?;
    let mem = crate::replay::sandbox(&ctx.repo)?;
    let (kept, tip) = match replay_keeping(&mem, onto, base, head, &committer) {
        Err(ReplayError::Unsupported(path, why)) => {
            return Err(Refusal::new(
                "conflict-not-kept",
                format!(
                    "{}: {why}; nothing was changed. Rebase {cid} by hand with `git rebase`",
                    display_text(&path)
                ),
                look,
            ))
        }
        other => other?,
    };
    refuse_repeated_head(change, tip, onto, requested)?;
    if let Some(ws) = ws {
        let reading = Ctx {
            repo: mem.clone(),
            common: ctx.common.clone(),
            top: ctx.top.clone(),
            main: ctx.main.clone(),
            status_reads: false,
            conflicts: Default::default(),
            follows: Default::default(),
        };
        let blocked = land::ignored_in_the_way(&reading, ws, head, tip)?;
        if !blocked.is_empty() {
            return Err(Refusal::new(
                "ignored-in-the-way",
                format!(
                    "the rebase would overwrite ignored files of the worktree: {}",
                    blocked.join(", ")
                ),
                look,
            ));
        }
    }
    Ok(Plan {
        mem,
        kept,
        head: tip,
        onto,
        passed,
    })
}

/// The other name that the new head has the file of the new base under, when it is not at the path of the row.
fn place_of_the_base(plan: &Plan, open: &Open) -> Option<String> {
    let side = open.terms.terms().first()?.side?;
    let tree = plan.mem.find_commit(plan.head).ok()?.tree().ok()?;
    let holds = |name: &BString| {
        let found = tree.lookup_entry(name.split(|b| *b == b'/')).ok().flatten();
        found.is_some_and(|entry| entry.object_id() == side.oid)
    };
    if holds(&open.path) {
        return None;
    }
    let names = former_names(&open.terms);
    names
        .iter()
        .find(|name| holds(name))
        .map(ToString::to_string)
}

/// The report of a plan, or of the rebase that was made from it.
fn describe(report: &mut Report, cid: &str, target: &Target, plan: &Plan, done: bool) {
    // the newest commit says what is open at the end; the earlier ones are named where they differ
    let mut seen = std::collections::BTreeMap::new();
    for one in &plan.kept {
        // a file that a later commit renamed has one row, under its last name
        for open in &one.open {
            for name in former_names(&open.terms) {
                if !one.open.iter().any(|other| other.path == name) {
                    seen.remove(&name);
                }
            }
        }
        for open in &one.open {
            seen.insert(open.path.clone(), open);
        }
    }
    let verb = if done { "rebased" } else { "would rebase" };
    let onto = short(&plan.onto.to_string()).to_string();
    let conflicts = match seen.len() {
        0 => String::new(),
        1 => ", 1 conflict".to_string(),
        n => format!(", {n} conflicts"),
    };
    let _ = writeln!(
        report.text,
        "{cid}: {verb}{conflicts} onto {} at {onto}",
        target.name
    );
    let _ = writeln!(report.text, "head: {}", plan.head);
    note_passed(report, &plan.passed);
    let mut rows = Vec::new();
    for open in seen.values() {
        let elsewhere = place_of_the_base(plan, open);
        let (text, row) = note(open, &target.name, elsewhere.as_deref());
        let _ = writeln!(report.text, "{text}");
        rows.push(row);
    }
    let commits: Vec<Value> = plan
        .kept
        .iter()
        .map(|one| {
            json!({
                "old": one.old.to_string(),
                "new": one.new.map(|id| id.to_string()),
                "conflicts": one.open.iter().map(|o| o.path.to_string()).collect::<Vec<_>>(),
            })
        })
        .collect();
    report.field("id", json!(cid));
    let destination = if target.refname.starts_with(super::store::LIVE) {
        format!("change:{}", target.name)
    } else {
        target.refname.clone()
    };
    report.field("onto", json!(destination));
    report.field("onto_tip", json!(plan.onto.to_string()));
    report.field("head", json!(plan.head.to_string()));
    report.field("conflicted", json!(!rows.is_empty()));
    report.field("conflicts", json!(rows));
    report.field("commits", json!(commits));
}

/// Sign the replayed commits where Git signs, still in memory: a signature that fails leaves nothing behind. From here
/// on the plan names the signed commits.
fn sign(ws: &Path, plan: &mut Plan) -> Result<bool> {
    let written: Vec<ObjectId> = plan.kept.iter().filter_map(|one| one.new).collect();
    let signer = super::stamp::signer(ws)?;
    let started = signer.on() && !written.is_empty();
    let sealed = signer.seal(&plan.mem, &written)?;
    let signed = |id: ObjectId| sealed.get(&id).copied().unwrap_or(id);
    for one in &mut plan.kept {
        one.new = one.new.map(signed);
        one.parent = signed(one.parent);
    }
    plan.head = signed(plan.head);
    Ok(started)
}

fn refuse_repeated_head(
    change: &Change,
    head: ObjectId,
    onto: ObjectId,
    requested: Option<&str>,
) -> Result<()> {
    if change.facts("edge").any(|edge| {
        edge["new"]
            .as_str()
            .and_then(|value| ObjectId::from_hex(value.as_bytes()).ok())
            == Some(head)
    }) {
        if head == onto {
            return Err(Refusal::new(
                "head-seen-before",
                format!("the rebase would repeat an earlier head of {}; all replayed work is already on the target. Nothing changed", change.id),
                format!("stw change show {}", change.id),
            ));
        }
        let suffix = requested
            .map(|target| format!(" --onto {}", shell_word(target)))
            .unwrap_or_default();
        return Err(Refusal::new(
            "head-seen-before",
            format!(
                "the rebase would repeat an earlier head of {}; nothing changed. Retry the rebase",
                change.id
            ),
            format!("stw change rebase {}{suffix}", change.id),
        ));
    }
    Ok(())
}

/// Write the objects, then the records, move the worktree, and last the Change: a record of a commit that nothing
/// reaches has no effect, a conflict commit without its record would.
fn apply(
    ctx: &Ctx,
    change: &Change,
    ws: &Path,
    admin: &Path,
    plan: &mut Plan,
    requested: Option<&str>,
    moved: Option<&(&str, Vec<String>)>,
) -> Result<Option<String>> {
    let cid = &change.id;
    let started = sign(ws, plan)?;
    refuse_repeated_head(change, plan.head, plan.onto, requested)
        .map_err(|error| error.after_start_if(started))?;
    super::stamp::head_still(ctx, admin, change.head)
        .map_err(|error| error.after_start_if(started))?;
    if let Some(mut objects) = plan.mem.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            ctx.repo
                .objects
                .write_buf(kind, &data)
                .map_err(|e| Refusal::failed(format!("writing rebased objects: {e}")))?;
        }
    }
    let at = u64::try_from(gix::date::Time::now_utc().seconds).unwrap_or_default();
    let records = records(&plan.kept, cid, "change rebase", plan.onto, change.head, at);
    if !records.is_empty() {
        ctx.update_refs(&conflict_records::stage(ctx, &records)?)?;
    }
    let new = Hex40::parse(&plan.head.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    let replaced: Vec<ObjectId> = plan.kept.iter().map(|one| one.old).collect();
    // for a stop between the move of the worktree and the record: the next save reads this
    let mut local = change.local.clone();
    local.insert(
        edges::REBASE_NOTE.into(),
        json!({"head": plan.head.to_string(), "onto": plan.onto.to_string(),
               "replaced": replaced.iter().map(ToString::to_string).collect::<Vec<_>>()}),
    );
    ctx.save_local(cid, &local)?;
    // the journal knows the move before the worktree does, so that `stw undo` can take back the saved stand
    let (_, operation) = stand::journaled(ctx, change, plan.head, ws, || {
        journal::kill_point("rebase-before-reset");
        // `reset --keep` refuses to lose a local change
        git_runner::shared()
            .run(ws, Op::Worktree(WorktreeOp::MoveHead { target: new }))
            .map_err(|e| {
                Refusal::new(
                    "rebase-failed",
                    format!("the worktree did not move to the rebased commits: {e}"),
                    format!("stw change show {cid}"),
                )
            })?;
        journal::kill_point("rebase-after-reset");
        let mut update = edges::update(ctx, change, plan.head, &edges::reflog(admin))?;
        update.mark_rebased(plan.onto, &replaced);
        // in the same write as the edge, so that `stw undo` takes the target back with the commits
        if let Some((name, above)) = moved {
            retarget::journal(ctx, change, &mut update.change, name, above)?;
        }
        write_update(ctx, change, &update)
    })?;
    Ok(operation)
}

pub(super) fn run(
    ctx: &Ctx,
    cid: &str,
    onto: Option<&str>,
    dry_run: bool,
    enabled: bool,
) -> Result<Report> {
    let look = format!("stw change show {cid}");
    let change = ctx.load(cid)?;
    super::require_open(&change)?;
    let destination = onto
        .map(|name| super::defaults::chosen(ctx, &change, name))
        .transpose()?
        .flatten();
    let retarget = destination.as_deref().filter(|name| {
        change.value("target") != Some(*name)
            || change
                .facts("target")
                .last()
                .is_some_and(|fact| fact["why"] == "assumed")
    });
    let moves_target = retarget::needed(ctx, &change, retarget)?.is_some()
        && super::defaults::recorded(ctx, &change)?.as_deref() != retarget;
    let target = onto_target(ctx, &change, onto)?;
    let tip = ctx.reference(&target.refname)?.ok_or_else(|| {
        Refusal::new(
            "missing-branch",
            format!("no branch {}", target.refname),
            &look,
        )
    })?;
    let place: Place = close::place(ctx, &change)?;
    let (ws, admin) = place
        .here()
        .ok_or_else(|| Refusal::new("no-worktree", "rebase requires the Change worktree", &look))?;
    if !dry_run {
        super::autostash::check(ctx, ws, admin, change.head, &look, enabled)?;
        if close::unsaved(ctx, &change, &place)?.changed {
            return Err(Refusal::new(
                "unsaved-head",
                "save the worktree before rebasing it",
                &look,
            ));
        }
    }
    let mut report = Report::new("done");
    report.field("previous_head", json!(change.head.to_string()));
    let tips = work_heads(ctx, &change)?;
    let integrated = !tips.is_empty()
        && tips
            .iter()
            .all(|t| matches!(proof(ctx, *t, tip), Ok(Ok(_))));
    if integrated || is_ancestor(&ctx.repo, tip, change.head)? {
        let disposition = if integrated {
            "already-integrated"
        } else {
            "unchanged"
        };
        report.text = format!("{cid}: {disposition}; {} at {tip}\n", target.name);
        report.field("id", json!(cid));
        report.field("disposition", json!(disposition));
        if let Some(name) = retarget {
            // nothing moves, so a Change above an open one stays on it, and on its target
            let parent = retarget::open_parent(ctx, &change)?;
            if let Some(parent) = &parent {
                if super::defaults::recorded(ctx, parent)?.as_deref() != Some(name) {
                    return Err(Refusal::new(
                        "target-differs",
                        format!("{cid} lies on {}, which has another target", parent.id),
                        format!(
                            "stw change rebase {} --onto {}",
                            parent.id,
                            shell_word(name)
                        ),
                    ));
                }
            }
            if !dry_run {
                let _repository = ctx.repo_lock()?;
                let mut ids = retarget::above(ctx, cid);
                ids.insert(0, cid.to_owned());
                retarget::write(ctx, &change, &ids, name, parent.is_none(), &mut report)?;
            } else {
                report.outcome = "planned";
                report.field("target", json!(name));
            }
        }
        report.field("head", json!(change.head.to_string()));
        return Ok(report);
    }
    let requested = onto.map(|_| target.refname.as_str());
    let mut plan = plan(ctx, &change, Some(ws), &target, tip, requested)?;
    let item = super::autostash::Move {
        id: cid,
        ws,
        old: change.head,
        new: plan.head,
    };
    if enabled {
        item.preview(&plan.mem)?;
    }
    if dry_run {
        report.outcome = "planned";
        describe(&mut report, cid, &target, &plan, false);
        report.text.push_str("nothing was written\n");
        report.next(
            if onto.is_some() {
                format!(
                    "stw change rebase {cid} --onto {}",
                    shell_word(&target.refname)
                )
            } else {
                format!("stw change rebase {cid}")
            },
            "make this rebase",
        );
        return Ok(report);
    }
    let _repository = ctx.repo_lock()?;
    super::autostash::check(ctx, ws, admin, change.head, &look, enabled)?;
    // the plan holds for the target it was computed against
    let fresh = Ctx::open(&ctx.top)?;
    let saved = fresh.load(cid)?;
    let current = onto_target(&fresh, &saved, onto)?;
    if current.refname != target.refname || fresh.reference(&target.refname)? != Some(tip) {
        return Err(Refusal::new(
            "target-moved",
            format!(
                "{} moved while the rebase was computed; nothing changed",
                target.name
            ),
            format!("stw change rebase {cid}"),
        ));
    }
    if crate::signals::stopped() {
        return Err(Refusal::interrupted());
    }
    // found before anything moves: afterwards the Changes above can no longer all be told
    let moved = retarget.map(|name| (name, retarget::above(ctx, cid)));
    if moves_target {
        retarget::wait(ctx, cid)?;
    }
    let planned = plan.mem.clone();
    let operation = super::autostash::around(ctx, &planned, enabled, [item], &mut report, || {
        apply(
            ctx,
            &change,
            ws,
            admin,
            &mut plan,
            requested,
            moved.as_ref(),
        )
    })?;
    report.writes = vec!["local-ref", "worktree", "file"];
    describe(&mut report, cid, &target, &plan, true);
    if let Some((name, above)) = &moved {
        report.field("target", json!(name));
        let _ = writeln!(report.text, "target: {name} ({})", above.len() + 1);
        retarget::write(ctx, &ctx.load(cid)?, above, name, false, &mut report)?;
        report.writes = vec!["local-ref", "worktree", "file"];
    }
    // a fresh handle: it reads the records that were just written
    let fresh = Ctx::open(&ctx.top)?;
    if let Some(row) = (!moves_target)
        .then(|| super::local_review::carry_after_rewrite(&fresh, cid))
        .flatten()
    {
        report.text.push_str(&super::carry_line(&row));
        report.field("carry", row);
    }
    let _ = writeln!(report.text, "worktree: {}", p2s(ws));
    if let Some(operation) = operation {
        let _ = writeln!(
            report.text,
            "undo: stw undo {operation} (earlier heads are kept as predecessors)"
        );
    }
    if plan.kept.iter().any(|one| !one.open.is_empty()) {
        report.next(
            format!("stw change resolve {cid}"),
            "open the oldest conflict",
        );
    }
    report.next(look, "the new commits and what is open");
    Ok(report)
}

#[cfg(test)]
mod repeated_head_tests {
    use super::*;

    #[test]
    fn rebase_refuses_a_previously_recorded_head_before_moving_the_worktree() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let old = ObjectId::from_hex(b"1111111111111111111111111111111111111111").unwrap();
        let current = ObjectId::from_hex(b"2222222222222222222222222222222222222222").unwrap();
        std::fs::write(dir.path().join(".git/HEAD"), format!("{current}\n")).unwrap();
        let ctx = Ctx::open(dir.path()).unwrap();
        let change = Change {
            id: "HETXPWYERZN1B".into(),
            meta: json!({"facts":[{"k":"edge","new":old.to_string()}]}),
            meta_oid: None,
            head: current,
            closed: false,
            local: Default::default(),
        };
        let mut plan = Plan {
            mem: ctx.repo.clone(),
            kept: vec![],
            head: old,
            onto: current,
            passed: Default::default(),
        };
        let error = apply(
            &ctx,
            &change,
            dir.path(),
            &dir.path().join(".git"),
            &mut plan,
            None,
            None,
        )
        .err()
        .expect("an earlier patch set must be refused");
        assert_eq!(error.code, "head-seen-before", "{}", error.message);
        assert_eq!(
            ctx.head_of(&dir.path().join(".git")).unwrap().0,
            Some(current)
        );
    }
}
