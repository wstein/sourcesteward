//! Replay an entire line of open Changes in memory. Publish its stands together.
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use gix::objs::Write as _;
use gix::ObjectId;
use serde_json::json;

use super::follows::Target;
use super::store::{Change, Ctx, RefUpdate, LIVE};
use super::{
    close, conflict_gate, conflict_records, edges, follows, land, stamp, Refusal, Report, Result,
};
use crate::conflicts::replay::{records, replay_keeping, Kept};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::journal;
use crate::repo::{is_ancestor, range_commits};

struct Stack {
    ids: Vec<String>,
    left_behind: Vec<String>,
    branch: String,
    tip: ObjectId,
}

fn problem(cid: &str, code: &'static str, cause: &str) -> Refusal {
    Refusal::new(
        code,
        format!("{cid}: {cause}"),
        format!("stw change show {cid}"),
    )
}

/// Discover both sides of the requested Change. Only follow recorded or
/// unambiguous links. Two children cannot be replayed as one sequence.
fn discover(ctx: &Ctx, cid: &str) -> Result<Stack> {
    let mut above: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut targets = BTreeMap::new();
    for id in ctx.ids(LIVE)? {
        let change = ctx.load(&id)?;
        if let Some((target, _)) = follows::of(ctx, &change) {
            if let Target::Change(lower) = &target {
                above.entry(lower.clone()).or_default().push(id.clone());
            }
            targets.insert(id, target);
        }
    }
    let mut cursor = cid.to_owned();
    let mut seen = BTreeSet::new();
    let branch = loop {
        if !seen.insert(cursor.clone()) {
            return Err(problem(
                &cursor,
                "follows-cycle",
                "break the follows cycle with stw change set",
            ));
        }
        match targets.get(&cursor) {
            Some(Target::Branch(name)) => break name.clone(),
            Some(Target::Change(parent)) => {
                let below = ctx.load(parent)?;
                if !below.closed {
                    cursor = parent.clone();
                    continue;
                }
                if below.status() == "landed" {
                    if let Some(name) = below
                        .facts("closed")
                        .last()
                        .and_then(|f| f["proof"]["target_ref"].as_str())
                    {
                        break name.to_string();
                    }
                }
                return Err(problem(
                    &cursor,
                    "base-not-landed",
                    &format!("check the closed Change {parent} and set --follows BRANCH"),
                ));
            }
            None => {
                let mut choices = Vec::new();
                for name in super::defaults::default_names(ctx)? {
                    if ctx.reference(&format!("refs/heads/{name}"))?.is_some()
                        && !choices.contains(&name)
                    {
                        choices.push(name);
                    }
                }
                if choices.len() != 1 {
                    return Err(problem(
                        &cursor,
                        "unknown-base",
                        "set --follows BRANCH to name the branch below the stack",
                    ));
                }
                break choices.remove(0);
            }
        }
    };
    // The requested id chooses the path through any fork below it.
    // Above it there is no such evidence: never choose a child by its name.
    let mut path = vec![cid.to_string()];
    while path.last() != Some(&cursor) {
        let Some(Target::Change(parent)) = targets.get(path.last().unwrap()) else {
            return Err(problem(
                cid,
                "follows-changed",
                "check the next Change below it",
            ));
        };
        path.push(parent.clone());
    }
    path.reverse();
    let mut left_behind = Vec::new();
    for pair in path.windows(2) {
        if let Some(children) = above.get(&pair[0]) {
            left_behind.extend(children.iter().filter(|id| **id != pair[1]).cloned());
        }
    }
    let mut ids = path;
    cursor = cid.to_string();
    loop {
        match above.remove(&cursor).unwrap_or_default().as_slice() {
            [] => break,
            [only] => {
                cursor = only.clone();
                ids.push(cursor.clone());
            }
            many => {
                return Err(problem(
                    &cursor,
                    "branched-stack",
                    &format!(
                        "{} follow it. Name the leaf to move, for example stw change restack {}",
                        many.join(", "),
                        many[0]
                    ),
                ))
            }
        }
    }
    let target = land::target(ctx, Some(&branch))?;
    let tip = ctx.reference(&target.refname)?.ok_or_else(|| {
        problem(
            cid,
            "missing-branch",
            &format!("restore the branch {}", target.refname),
        )
    })?;
    Ok(Stack {
        ids,
        left_behind,
        branch: target.refname,
        tip,
    })
}

struct Member {
    change: Change,
    ws: PathBuf,
    admin: PathBuf,
    onto: ObjectId,
    head: ObjectId,
    kept: Vec<Kept>,
}

/// Check every worktree before saving or replaying the bottom one.
fn inspect(ctx: &Ctx, stack: &Stack) -> Result<Vec<Member>> {
    let mut members = Vec::new();
    for cid in &stack.ids {
        let change = ctx.load(cid)?;
        super::require_open(&change)?;
        super::resolve::require_closed(ctx, &change)?;
        super::save::require_savable(ctx, cid)?;
        let place = close::place(ctx, &change)?;
        let (ws, admin) = place.here().ok_or_else(|| {
            problem(
                cid,
                "no-worktree",
                "restore this worktree before restacking",
            )
        })?;
        let look = format!("stw change show {cid}");
        let update = close::unsaved(ctx, &change, &place)?;
        land::require_prepare_worktree(ctx, ws, admin, update.change.head, &look).map_err(
            |mut failure| {
                failure.message = format!("{cid}: {}", failure.message);
                failure
            },
        )?;
        if let Some(owner) = conflict_gate::replay_blocker(ctx, &change)? {
            return Err(problem(
                cid,
                "conflicted",
                &format!("resolve {owner} before replaying open markers"),
            ));
        }
        if cid == &stack.ids[0] {
            let branch = land::target(ctx, Some(&stack.branch))?;
            super::rebase::require_clear(ctx, &update.change, &branch, stack.tip)?;
        }
        let base = update.change.base()?;
        for oid in range_commits(&ctx.repo, update.change.head, base)? {
            if ctx.repo.find_commit(oid)?.parent_ids().count() > 1 {
                return Err(problem(
                    cid,
                    "merge-commits",
                    "split the merge into linear commits first",
                ));
            }
        }
        members.push(Member {
            change: update.change,
            ws: ws.to_path_buf(),
            admin: admin.to_path_buf(),
            head: change.head,
            onto: base,
            kept: Vec::new(),
        });
    }
    Ok(members)
}

fn replay(
    ctx: &Ctx,
    stack: &Stack,
    members: &mut [Member],
    preview: bool,
) -> Result<gix::Repository> {
    let mem = crate::replay::sandbox(&ctx.repo)?;
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change"))?;
    let mut onto = stack.tip;
    for member in members {
        let cid = &member.change.id;
        let old = member.change.head;
        let base = member.change.base()?;
        member.onto = onto;
        if base == onto || is_ancestor(&ctx.repo, base, old)? && old == onto {
            member.head = old;
            continue;
        }
        let (mut kept, head) = replay_keeping(&mem, onto, base, old, &committer).map_err(|e| {
            problem(
                cid,
                "conflict-not-kept",
                &format!("{e}. Rebase this Change by hand first"),
            )
        })?;
        let signed = if preview {
            BTreeMap::new()
        } else {
            let ids: Vec<_> = kept.iter().filter_map(|one| one.new).collect();
            stamp::signer(&member.ws)?.seal(&mem, &ids)?
        };
        let final_id = |id| signed.get(&id).copied().unwrap_or(id);
        for one in &mut kept {
            one.new = one.new.map(final_id);
            one.parent = final_id(one.parent);
        }
        member.kept = kept;
        member.head = final_id(head);
        onto = member.head;
    }
    Ok(mem)
}

fn access(ctx: &Ctx, stack: &Stack) -> Result<Vec<super::store::Lock>> {
    super::run::room_for_locks();
    let mut keys = stack.ids.clone();
    keys.sort();
    keys.iter().map(|cid| ctx.lock(cid)).collect()
}

fn stable(ctx: &Ctx, stack: &Stack, members: &[Member]) -> Result<()> {
    let now = Ctx::open(&ctx.top)?;
    if now.reference(&stack.branch)? != Some(stack.tip) {
        return Err(problem(
            &stack.ids[0],
            "target-moved",
            "the branch moved. Preview the stack again",
        ));
    }
    for one in members {
        let cid = &one.change.id;
        let fresh = now.load(cid)?;
        if fresh.head != one.change.head || fresh.meta_oid != one.change.meta_oid {
            return Err(problem(
                cid,
                "moved-since",
                "the saved work moved. Preview the stack again",
            ));
        }
        stamp::head_still(&now, &one.admin, fresh.head)?;
        land::require_prepare_worktree(
            &now,
            &one.ws,
            &one.admin,
            fresh.head,
            &format!("stw change show {cid}"),
        )?;
    }
    Ok(())
}

fn preflight(ctx: &Ctx, mem: &gix::Repository, members: &[Member]) -> Result<()> {
    let reading = Ctx {
        repo: mem.clone(),
        common: ctx.common.clone(),
        top: ctx.top.clone(),
        main: ctx.main.clone(),
        status_reads: false,
        conflicts: Default::default(),
        follows: Default::default(),
    };
    for one in members {
        let cid = &one.change.id;
        let paths = land::ignored_in_the_way(&reading, &one.ws, one.change.head, one.head)?;
        if !paths.is_empty() {
            return Err(problem(
                cid,
                "ignored-in-the-way",
                &format!("move ignored files aside: {}", paths.join(", ")),
            ));
        }
    }
    Ok(())
}

fn stage(ctx: &Ctx, member: &Member, operation: &str, edits: &mut Vec<RefUpdate>) -> Result<()> {
    let change = &member.change;
    let cid = &change.id;
    let now = u64::try_from(gix::date::Time::now_utc().seconds).unwrap_or_default();
    let facts = records(
        &member.kept,
        cid,
        "change restack",
        member.onto,
        change.head,
        now,
    );
    if !facts.is_empty() {
        edits.extend(conflict_records::stage(ctx, &facts)?);
    }
    let old: Vec<_> = member.kept.iter().map(|one| one.old).collect();
    let mut update = edges::Update::none(change);
    update.change.add_fact(
        "edge",
        json!({
            "old":change.head.to_string(), "new":member.head.to_string(), "detected":false, "stack":operation
        }),
    );
    update.mark_rebased(member.onto, &old);
    let meta = ctx.write_record(&update.change.meta)?;
    let pred = edges::next_pred(change);
    edits.push((
        format!("{LIVE}{cid}/head"),
        Some(change.head),
        Some(member.head),
    ));
    edits.push((format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta)));
    edits.push((format!("{LIVE}{cid}/pred/{pred}"), None, Some(change.head)));
    Ok(())
}

fn move_worktree(ctx: &Ctx, member: &Member) -> Result<()> {
    let cid = &member.change.id;
    let mut saved = member.change.local.clone();
    saved.insert("saved_head".to_string(), json!(member.head.to_string()));
    ctx.save_local(cid, &saved)?;
    let target = Hex40::parse(&member.head.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    git_runner::shared()
        .run(&member.ws, Op::Worktree(WorktreeOp::MoveHead { target }))
        .map_err(|error| {
            problem(
                cid,
                "restack-failed",
                &format!("worktree did not move: {error}"),
            )
        })?;
    Ok(())
}

/// All saved stands and conflict pins move in one compare-and-swap. Only
/// the stand refs go in the journal: undo restores these as fresh stands
/// while the conflict history stays append-only and readable on redo.
fn publish(
    ctx: &Ctx,
    stack: &Stack,
    members: &[Member],
    mut mem: gix::Repository,
) -> Result<Option<String>> {
    let moves: Vec<_> = members
        .iter()
        .filter(|one| one.head != one.change.head)
        .collect();
    if moves.is_empty() {
        return Ok(None);
    }
    let planned: Vec<_> = moves
        .iter()
        .map(|one| journal::Planned {
            name: format!("{LIVE}{}/head", one.change.id),
            before: Some(one.change.head),
            after: Some(one.head),
            moved: true,
            worktree: crate::output::p2s(&one.ws),
            kind: Some(journal::RefKind::Stand),
        })
        .collect();
    if !journal::run_fits(&planned) {
        return Err(problem(
            &stack.ids[0],
            "too-many-refs",
            "split the stack, which is too large for one undo",
        ));
    }
    let _repo = ctx.repo_lock()?;
    stable(ctx, stack, members)?;
    if let Some(mut objects) = mem.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            ctx.repo
                .objects
                .write_buf(kind, &data)
                .map_err(|e| Refusal::failed(format!("writing stack objects: {e}")))?;
        }
    }
    let operation = journal::new_id("restack");
    let mut edits = Vec::new();
    for one in &moves {
        stage(ctx, one, &operation, &mut edits)?;
    }
    let _hold = crate::signals::hold();
    let mut record = journal::Journal::begin(&ctx.repo, operation.clone(), "restack", &ctx.top, "");
    record
        .prepare_refs(&ctx.repo, &planned)
        .map_err(|e| Refusal::failed(format!("journal: {e}")))?;
    journal::kill_point("run-after-journal");
    let result = ctx.update_refs_for(&edits, "restack");
    let finish = match &result {
        Ok(()) => record.complete(&ctx.repo),
        Err(_) => record.fail(),
    };
    if let Err(e) = finish {
        eprintln!("warning: journal {operation} could not close: {e}");
    }
    result?;
    journal::kill_point("run-after-refs");
    for one in moves {
        move_worktree(ctx, one).map_err(|e| {
            Refusal::new(
                "restack-checkout",
                e.message,
                format!("stw undo {operation}"),
            )
        })?;
    }
    journal::retain(&ctx.repo, journal::now_secs());
    Ok(Some(operation))
}

pub(super) fn run(ctx: &Ctx, typed: &str, dry_run: bool) -> Result<Report> {
    let cid = ctx.resolve_for_write(typed)?;
    let stack = discover(ctx, &cid)?;
    let mut members = inspect(ctx, &stack)?;
    let preview = replay(ctx, &stack, &mut members, true)?;
    preflight(ctx, &preview, &members)?;
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    report.field("stack", json!(stack.ids));
    report.field("left_behind", json!(stack.left_behind));
    if !stack.left_behind.is_empty() {
        let warning = format!("{} stay on the earlier base", stack.left_behind.join(", "));
        report.text.push_str(&format!("{warning}\n"));
        if !dry_run {
            eprintln!("warning: {warning}");
        }
    }
    if !dry_run {
        for item in &members {
            super::save::autosave_for_review(ctx, &item.change.id)?;
        }
    }
    let _locks = access(ctx, &stack)?;
    let again = Ctx::open(&ctx.top)?;
    let current = discover(&again, &cid)?;
    if current.ids != stack.ids
        || current.left_behind != stack.left_behind
        || current.tip != stack.tip
        || current.branch != stack.branch
    {
        return Err(problem(
            &cid,
            "stack-moved",
            "the graph changed. Preview the stack again",
        ));
    }
    let mem = if dry_run {
        preview
    } else {
        members = inspect(&again, &stack)?;
        let mem = replay(&again, &stack, &mut members, false)?;
        preflight(&again, &mem, &members)?;
        mem
    };
    report.field("target", json!(stack.branch));
    let mut conflicts = Vec::new();
    let mut oldest = None;
    for one in &members {
        let id = &one.change.id;
        report
            .text
            .push_str(&format!("{id}: {} -> {}\n", one.change.head, one.head));
        let mut paths = BTreeMap::new();
        for commit in &one.kept {
            for open in &commit.open {
                paths.insert(open.path.clone(), open);
            }
        }
        for (path, open) in paths {
            oldest.get_or_insert(id);
            let path = path.to_string();
            let own = open
                .terms
                .terms()
                .last()
                .and_then(|term| term.side)
                .map(|side| side.oid.to_string());
            report.text.push_str(&format!("  conflict: {path}\n"));
            if !open.view {
                if let Some(oid) = &own {
                    report
                        .text
                        .push_str(&format!("    your version: git show {oid}\n"));
                } else {
                    report.text.push_str("    deleted on your side\n");
                }
            }
            conflicts.push(json!({"change":id,"path":path,"own":own, "markers":open.view}));
        }
    }
    if let Some(owner) = oldest {
        if !dry_run {
            report.next(
                format!("stw change resolve {owner}"),
                "open the oldest conflict",
            );
        }
    }
    report.field("conflicted", json!(!conflicts.is_empty()));
    report.field("conflicts", json!(conflicts));
    if dry_run {
        return Ok(report);
    }
    if let Some(operation) = publish(&again, &stack, &members, mem)? {
        report.writes = vec!["local-ref", "file", "worktree"];
        report.field("operation", json!(operation));
        report.field("undo", json!(format!("stw undo {operation}")));
        report
            .text
            .push_str(&format!("undo: stw undo {operation}\n"));
    }
    Ok(report)
}
