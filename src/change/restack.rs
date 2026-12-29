//! Replay an entire line of open Changes in memory. Publish its stands together.
use super::retarget;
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
    link: Option<String>,
    tip: ObjectId,
    /// The target that `--onto` gives the stack.
    retarget: Option<String>,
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
fn discover(ctx: &Ctx, cid: &str, onto: Option<&str>) -> Result<Stack> {
    let selected = onto
        .map(|typed| follows::resolve(ctx, cid, typed))
        .transpose()?;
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
    let branch = if let Some(target) = &selected {
        match target {
            Target::Branch(name) => name.clone(),
            Target::Change(id) => {
                let below = ctx.load(id)?;
                super::require_open(&below)?;
                format!("{LIVE}{id}/head")
            }
        }
    } else {
        loop {
            if !seen.insert(cursor.clone()) {
                return Err(problem(
                    &cursor,
                    "follows-cycle",
                    "break the follows cycle with stw change restack ID --onto BRANCH",
                ));
            }
            match targets.get(&cursor) {
                Some(Target::Branch(name)) => {
                    let change = ctx.load(&cursor)?;
                    break super::defaults::below(ctx, &change, Some(name))?
                        .unwrap_or_else(|| name.clone());
                }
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
                        &format!("check the closed Change {parent} and restack ID --onto BRANCH"),
                    ));
                }
                None => {
                    if let Some(name) = super::defaults::recorded(ctx, &ctx.load(&cursor)?)? {
                        break name;
                    }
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
                            "restack ID --onto BRANCH to name the branch below the stack",
                        ));
                    }
                    break choices.remove(0);
                }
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
                if onto.is_some() {
                    return Err(problem(
                        &cursor,
                        "branched-stack",
                        &format!(
                            "{} follow it. A fork cannot move together. Move each child first with stw change restack ID --onto BRANCH",
                            many.join(", ")
                        ),
                    ));
                }
                return Err(problem(
                    &cursor,
                    "branched-stack",
                    &format!(
                        "{} follow it. Name the leaf to move, for example stw change restack {}",
                        many.join(", "),
                        many[0]
                    ),
                ));
            }
        }
    }
    let target = if let Some(Target::Change(id)) = &selected {
        land::Target {
            refname: branch.clone(),
            name: id.clone(),
            local: false,
        }
    } else {
        land::target(ctx, Some(&branch))?
    };
    let tip = ctx.reference(&target.refname)?.ok_or_else(|| {
        problem(
            cid,
            "missing-branch",
            &format!("restore the branch {}", target.refname),
        )
    })?;
    // another durable branch below the stack is its new target
    let retarget = match &selected {
        Some(Target::Branch(name)) if super::defaults::durable(ctx, name)? => Some(name.clone()),
        Some(Target::Branch(name)) => super::defaults::copied(ctx, name)?,
        Some(Target::Change(id)) => super::defaults::recorded(ctx, &ctx.load(id)?)?,
        None => None,
    };
    Ok(Stack {
        retarget,
        ids,
        left_behind,
        branch: target.refname,
        link: selected.map(|t| t.value()),
        tip,
    })
}

struct Member {
    link: Option<String>,
    retarget: Option<String>,
    change: Change,
    ws: PathBuf,
    admin: PathBuf,
    onto: ObjectId,
    // The original replay and any later saves through the last new
    // conflict are derived. Clean saves above it remain separate.
    derived: Option<ObjectId>,
    head: ObjectId,
    kept: Vec<Kept>,
    // Replaying the marker view would turn its markers into ordinary
    // additions. The original source range produces fresh records instead.
    source: (ObjectId, ObjectId),
    later: Vec<(ObjectId, ObjectId)>,
}

/// Check every worktree before saving or replaying the bottom one.
fn inspect(ctx: &Ctx, stack: &Stack, enabled: bool) -> Result<Vec<Member>> {
    let mut members: Vec<Member> = Vec::new();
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
        super::autostash::check(ctx, ws, admin, update.change.head, &look, enabled).map_err(
            |mut failure| {
                failure.message = format!("{cid}: {}", failure.message);
                failure
            },
        )?;
        if let Some(owner) = conflict_gate::replay_blocker(ctx, &update.change)? {
            return Err(Refusal::new(
                "conflicted",
                format!("{cid}: resolve {owner} before replaying open markers"),
                format!("stw change resolve {owner}"),
            ));
        }
        // Verify the saved base against the actual earlier stand below it.
        // The freshly computed replay tip alone cannot prove membership.
        let (target, tip) = if let Some(lower) = members.last() {
            let name = lower.change.id.clone();
            (
                land::Target {
                    refname: format!("{LIVE}{name}/head"),
                    name,
                    local: false,
                },
                lower.head,
            )
        } else {
            (
                land::Target {
                    name: stack.branch.clone(),
                    refname: stack.branch.clone(),
                    local: stack.branch.starts_with("refs/heads/"),
                },
                stack.tip,
            )
        };
        let explicit = members.is_empty() && stack.link.is_some();
        // A new link can leave the recorded lower Changes behind. It
        // cannot silently drop unrelated commits between them and the base.
        if explicit {
            let base = update.change.base()?;
            if !is_ancestor(&ctx.repo, base, tip)? && super::proof::proof(ctx, base, tip)?.is_err()
            {
                let known = super::membership::Membership::read(ctx)?;
                for commit in range_commits(&ctx.repo, base, tip)? {
                    if known.of(ctx, commit)?.source > super::membership::Source::Saved {
                        return Err(Refusal::new(
                            "base-not-landed",
                            format!("{cid}: no Change lists {commit} below the base. Save that work before moving the stack"),
                            format!("git show {commit}"),
                        ));
                    }
                }
            }
        }
        if !explicit {
            super::rebase::require_clear(ctx, &update.change, &target, tip)?;
        }
        let base = update.change.base()?;
        // A fast-forward would retain the commits between tip and base.
        // Restack always replays just base..head when the parent moves.
        if !explicit
            && base != tip
            && is_ancestor(&ctx.repo, tip, base)?
            && super::proof::proof(ctx, base, tip)?.is_err()
        {
            return Err(Refusal::new(
                "base-not-landed",
                format!(
                    "{cid}: its base {base} has work above {} that replay would discard. Save it on a branch and land it on the target first",
                    target.name
                ),
                format!("git show {base}"),
            ));
        }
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
            retarget: stack.retarget.clone(),
            link: stack
                .link
                .clone()
                .filter(|v| members.is_empty() && change.value(follows::KIND) != Some(v.as_str())),
            later: Vec::new(),
            source: (base, update.change.head),
            change: update.change,
            ws: ws.to_path_buf(),
            admin: admin.to_path_buf(),
            derived: None,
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
    replay_above(ctx, &mem, stack.tip, members, preview)?;
    Ok(mem)
}

fn replay_above(
    ctx: &Ctx,
    mem: &gix::Repository,
    mut onto: ObjectId,
    members: &mut [Member],
    preview: bool,
) -> Result<()> {
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change"))?;

    for member in members {
        let cid = &member.change.id;
        let (base, old) = member.source;
        member.onto = onto;
        if base == onto || is_ancestor(&ctx.repo, base, old)? && old == onto {
            member.head = old;
            onto = old;
            continue;
        }
        let known: BTreeSet<ObjectId> = member
            .change
            .facts("edge")
            .flat_map(|edge| [&edge["old"], &edge["new"]])
            .filter_map(|value| ObjectId::from_hex(value.as_str()?.as_bytes()).ok())
            .chain([member.change.head])
            .collect();
        let mut writer = committer.clone();
        // Returning to the same parent in one second can reproduce an earlier
        // patch set. Retry the whole chain so later commits keep their parents.
        let mut retries = known.len();
        let (kept, derived, head) = loop {
            let (mut kept, mut head) =
                replay_keeping(mem, onto, base, old, &writer).map_err(|e| {
                    problem(
                        cid,
                        "conflict-not-kept",
                        &format!("{e}. Rebase this Change by hand first"),
                    )
                })?;
            let mut derived = head;
            for &(from, tip) in &member.later {
                let (mut tail, next) =
                    replay_keeping(mem, head, from, tip, &writer).map_err(|error| {
                        problem(
                            cid,
                            "stack-later-commit",
                            &format!("cannot replay the saved work: {error}"),
                        )
                    })?;
                // The replay carries the same open paths through later saves.
                // A save which only carries them is still the owner's work:
                // keep it above the boundary and do not give it a marker record.
                let boundary = tail.iter().enumerate().rposition(|(i, one)| {
                    !one.open.is_empty() && (i == 0 || one.open != tail[i - 1].open)
                });
                if let Some(i) = boundary {
                    derived = tail[i]
                        .new
                        .ok_or_else(|| Refusal::failed("a conflict has no commit"))?;
                    for clean in &mut tail[i + 1..] {
                        clean.open.clear();
                    }
                }
                kept.extend(tail);
                head = next;
            }
            let signed = if preview {
                BTreeMap::new()
            } else {
                let ids: Vec<_> = kept.iter().filter_map(|one| one.new).collect();
                stamp::signer(&member.ws)?.seal(mem, &ids)?
            };
            let final_id = |id| signed.get(&id).copied().unwrap_or(id);
            for one in &mut kept {
                one.new = one.new.map(final_id);
                one.parent = final_id(one.parent);
            }
            if !known.contains(&final_id(head)) {
                break (kept, final_id(derived), final_id(head));
            }
            if retries == 0 {
                return Err(Refusal::failed("restack could not write a new head"));
            }
            retries -= 1;
            writer.time.seconds += 1;
        };
        member.kept = kept;
        member.derived = Some(derived);
        member.head = head;
        onto = member.head;
    }
    Ok(())
}

fn access(ctx: &Ctx, stack: &Stack) -> Result<Vec<super::store::Lock>> {
    super::run::room_for_locks();
    let mut keys = stack.ids.clone();
    if let Some(id) = super::stand::stand_change(&stack.branch) {
        keys.push(id.to_owned());
    }
    keys.sort();
    keys.iter().map(|cid| ctx.lock(cid)).collect()
}

fn stable(ctx: &Ctx, stack: &Stack, members: &[Member], enabled: bool) -> Result<()> {
    let now = Ctx::open(&ctx.top)?;
    if now.reference(&stack.branch)? != Some(stack.tip) {
        return Err(problem(
            &stack.ids[0],
            "target-moved",
            "the branch moved. Preview the stack again",
        ));
    }
    verify_members(&now, members, enabled)
}

fn verify_members(now: &Ctx, members: &[Member], enabled: bool) -> Result<()> {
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
        stamp::head_still(now, &one.admin, fresh.head)?;
        super::autostash::check(
            now,
            &one.ws,
            &one.admin,
            fresh.head,
            &format!("stw change show {cid}"),
            enabled,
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
        if one.head != one.change.head && one.change.published().is_some() {
            return Err(problem(
                cid,
                "published",
                "the published Change would prevent undo. land the published Change first",
            ));
        }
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

fn stage(
    ctx: &Ctx,
    member: &Member,
    ids: &[String],
    operation: &str,
    done: Option<&serde_json::Value>,
    edits: &mut Vec<RefUpdate>,
) -> Result<()> {
    let change = &member.change;
    let cid = &change.id;
    let now = u64::try_from(gix::date::Time::now_utc().seconds).unwrap_or_default();
    let facts = records(
        &member.kept,
        cid,
        "change restack",
        member.onto,
        member.source.1,
        now,
    );
    if !facts.is_empty() {
        edits.extend(conflict_records::stage(ctx, &facts)?);
    }
    let old: Vec<_> = member.kept.iter().map(|one| one.old).collect();
    let mut update = edges::Update::none(change);
    let mut edge = json!({
        "old":change.head.to_string(), "new":member.head.to_string(), "detected":false, "stack":operation, "line":ids, "input":[member.source.0.to_string(), member.source.1.to_string()]
    });
    if !member.later.is_empty() {
        let derived = member
            .derived
            .ok_or_else(|| Refusal::failed("the replay boundary is missing"))?;
        edge["derived"] = json!(derived.to_string());
        // A later source descends from the previous marker view. It need
        // not descend from the original input. Never walk across this gap.
        if derived != member.onto {
            let inputs = member
                .kept
                .iter()
                .take_while(|one| one.parent != derived)
                .map(|one| one.old.to_string())
                .collect::<Vec<_>>();
            edge["replay_inputs"] = json!(inputs);
        }
        edge["later"] = json!(member
            .later
            .iter()
            .map(|(from, to)| [from.to_string(), to.to_string()])
            .collect::<Vec<_>>());
    }
    if done.is_none() && operation.starts_with("resolve-") {
        // The conflict commits of the higher member remain readable on
        // undo. Only the replayed stand replaces their marker records.
        edge["resolves"] = json!(conflict_gate::pending(ctx, change)?
            .iter()
            .map(|one| one.record.commit.to_string())
            .collect::<Vec<_>>());
    }
    if let Some(link) = &member.link {
        edge["prior_link"] = json!(change.value(follows::KIND).unwrap_or(""));
        update.change.add_fact(follows::KIND, json!({"v":link}));
    }
    let target = retarget::needed(ctx, change, member.retarget.as_deref())?;
    if let Some(name) = target {
        retarget::note(ctx, change, &mut edge, name, &[])?;
        update.change.add_fact("target", retarget::fact(name));
    }
    update.change.add_fact("edge", edge);
    if let Some(done) = done {
        update.mark_resolved(change, done)?;
    } else {
        update.mark_rebased(member.onto, &old);
    }
    update.change.head = member.head;
    update.change.number_edges(
        change,
        operation.split('-').next().unwrap_or("restack"),
        Some(operation),
    )?;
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

fn move_worktree(ctx: &Ctx, member: &Member, solving: bool) -> Result<()> {
    let cid = &member.change.id;
    if solving {
        super::resolve::move_solution(ctx, &member.change, member.head)?;
        journal::kill_point("resolve-after-owner-checkout");
    }
    let mut saved = member.change.local.clone();
    saved.insert("saved_head".to_string(), json!(member.head.to_string()));
    ctx.save_local(cid, &saved)?;
    if solving {
        return Ok(());
    }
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
    enabled: bool,
    report: &mut Report,
) -> Result<Option<String>> {
    let _repo = ctx.repo_lock()?;
    stable(ctx, stack, members, enabled)?;
    if let Some(link) = &stack.link {
        let fresh = Ctx::open(&ctx.top)?;
        let current = discover(
            &fresh,
            &stack.ids[0],
            Some(link.trim_start_matches("change:")),
        )?;
        if current.branch != stack.branch || current.tip != stack.tip || current.ids != stack.ids {
            return Err(problem(
                &stack.ids[0],
                "stack-moved",
                "preview the new stack again",
            ));
        }
    }
    if let Some(mut objects) = mem.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            ctx.repo
                .objects
                .write_buf(kind, &data)
                .map_err(|e| Refusal::failed(format!("writing stack objects: {e}")))?;
        }
    }
    super::autostash::around(
        ctx,
        &ctx.repo,
        enabled,
        members.iter().map(local_move),
        report,
        || publish_members(ctx, &stack.ids, members, None),
    )
}

fn publish_members(
    ctx: &Ctx,
    ids: &[String],
    members: &[Member],
    done: Option<&serde_json::Value>,
) -> Result<Option<String>> {
    let mut moves: Vec<_> = members
        .iter()
        .filter(|one| one.head != one.change.head)
        .collect();
    let mut edits = Vec::new();
    let mut planned: Vec<_> = moves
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
    // A different name can identify the same commit. In that case the
    // journal needs only the record, with its exact old and new values.
    for one in members.iter().filter(|m| m.head == m.change.head) {
        let target = retarget::needed(ctx, &one.change, one.retarget.as_deref())?;
        if one.link.is_some() || target.is_some() {
            let mut updated = one.change.clone();
            if let Some(link) = &one.link {
                updated.add_fact(follows::KIND, json!({"v":link}));
            }
            if let Some(name) = target {
                retarget::wait(ctx, &updated.id)?;
                updated.add_fact("target", retarget::fact(name));
            }
            let meta = ctx.write_record(&updated.meta)?;
            let name = format!("{LIVE}{}/meta", updated.id);
            edits.push((name.clone(), updated.meta_oid, Some(meta)));
            planned.push(journal::Planned {
                name,
                before: updated.meta_oid,
                after: Some(meta),
                moved: false,
                worktree: String::new(),
                kind: Some(journal::RefKind::Meta),
            });
        }
    }
    if planned.is_empty() {
        return Ok(None);
    }
    if !journal::run_fits(&planned) {
        return Err(problem(
            &ids[0],
            "too-many-refs",
            "split the stack, which is too large for one undo",
        ));
    }
    let action = if done.is_some() { "resolve" } else { "restack" };
    let operation = journal::new_id(action);
    for one in &moves {
        let solved = done.filter(|_| one.change.id == members[0].change.id);
        stage(ctx, one, ids, &operation, solved, &mut edits)?;
    }
    let _hold = crate::signals::hold();
    let mut record = journal::Journal::begin(&ctx.repo, operation.clone(), action, &ctx.top, "");
    record
        .prepare_refs(&ctx.repo, &planned)
        .map_err(|e| Refusal::failed(format!("journal: {e}")))?;
    journal::pause_point("before-meta-ref");
    journal::kill_point("run-after-journal");
    let result = ctx.update_refs_for(&edits, action);
    let finish = match &result {
        Ok(()) => record.complete(&ctx.repo),
        Err(_) => record.fail(),
    };
    if let Err(e) = finish {
        eprintln!("warning: journal {operation} could not close: {e}");
    }
    result?;
    journal::kill_point("run-after-refs");
    // Publish the resolving worktree last. Its note is the recovery
    // point for all outstanding checkouts if the process is stopped.
    let owner = done.map(|_| &members[0].change.id);
    if owner.is_some() {
        moves.rotate_left(1);
    }
    for one in moves {
        move_worktree(ctx, one, owner == Some(&one.change.id)).map_err(|e| {
            Refusal::new(
                "restack-checkout",
                e.message,
                owner.map_or_else(
                    || format!("stw undo {operation}"),
                    |id| format!("stw change resolve {id}"),
                ),
            )
            .after_start()
        })?;
    }
    journal::retain(&ctx.repo, journal::now_secs());
    Ok(Some(operation))
}

fn local_move(one: &Member) -> super::autostash::Move<'_> {
    super::autostash::Move {
        id: &one.change.id,
        ws: &one.ws,
        old: one.change.head,
        new: one.head,
    }
}

pub(super) fn run(
    ctx: &Ctx,
    typed: &str,
    onto: Option<&str>,
    dry_run: bool,
    enabled: bool,
) -> Result<Report> {
    let cid = ctx.resolve_for_write(typed)?;
    let stack = discover(ctx, &cid, onto)?;
    let mut members = inspect(ctx, &stack, enabled)?;
    let preview = replay(ctx, &stack, &mut members, true)?;
    preflight(ctx, &preview, &members)?;
    if enabled {
        for one in &members {
            local_move(one).preview(&preview)?;
        }
    }
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    report.field("stack", json!(stack.ids));
    if let Some(link) = &stack.link {
        let mut planned = members[0].change.clone();
        planned.add_fact(follows::KIND, json!({"v":link}));
        let edge = follows::json(ctx, &planned);
        report.text.push_str(&format!(
            "{cid} follows {}\n",
            edge["value"].as_str().unwrap_or_default()
        ));
        report.field("follows", edge);
    }
    report.field("left_behind", json!(stack.left_behind));
    if !stack.left_behind.is_empty() {
        let warning = format!("{} stay on the earlier base", stack.left_behind.join(", "));
        report.text.push_str(&format!("{warning}\n"));
        if !dry_run {
            eprintln!("warning: {warning}");
        }
    }
    let mut saves = Vec::new();
    let mut notices = String::new();
    let result = (|| {
        if !dry_run {
            for item in &members {
                if let Some((mut row, line)) =
                    super::autostash::save_for_move(ctx, &item.change.id, enabled)?
                {
                    row["id"] = json!(item.change.id);
                    saves.push(row);
                    notices.push_str(&line);
                }
            }
        }
        let _locks = access(ctx, &stack)?;
        let again = Ctx::open(&ctx.top)?;
        let current = discover(&again, &cid, onto)?;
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
            members = inspect(&again, &stack, enabled)?;
            let mem = replay(&again, &stack, &mut members, false)?;
            preflight(&again, &mem, &members)?;
            mem
        };
        report.field("target", json!(stack.branch));
        report.field(
            "moves",
            json!(members.iter().map(|one| json!({
        "id": one.change.id, "old":one.change.head.to_string(), "new":one.head.to_string()
    })).collect::<Vec<_>>()),
        );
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
            report.text.push_str("nothing was written\n");
            report.next(apply_recovery_hint(&cid, onto), "apply this stack");
            return Ok(report);
        }
        if let Some(operation) = publish(&again, &stack, &members, mem, enabled, &mut report)? {
            report.writes = if members.iter().all(|m| m.head == m.change.head) {
                vec!["local-ref"]
            } else {
                vec!["local-ref", "file", "worktree"]
            };
            let fresh = Ctx::open(&ctx.top)?;
            let mut carries = BTreeMap::new();
            for one in members.iter().filter(|one| one.head != one.change.head) {
                let id = &one.change.id;
                if let Some(row) = super::local_review::carry_after_rewrite(&fresh, id) {
                    report
                        .text
                        .push_str(&format!("{id}: {}", super::carry_line(&row)));
                    carries.insert(id, row);
                }
            }
            report.field("carry", json!(carries));
            report.field("operation", json!(operation));
            report.field("undo", json!(format!("stw undo {operation}")));
            report
                .text
                .push_str(&format!("undo: stw undo {operation}\n"));
        }
        Ok(report)
    })();
    let saved = (!saves.is_empty()).then(|| (json!(saves), notices));
    super::save::with_autosave(result, saved)
}

/// A restack records the exact selected line. Never infer the next owner
/// from today's children: a sibling may deliberately have stayed behind.
fn stack_edge<'a>(ctx: &Ctx, change: &'a Change) -> Option<&'a serde_json::Value> {
    // A normal save may have extended the stand since its restack.
    // Undo can also restore it with a different object id. Both require
    // recorded or historical evidence, never just an equal tree.
    change
        .facts("edge")
        .filter(|edge| {
            edge["line"].is_array()
                && edge["new"]
                    .as_str()
                    .and_then(|id| id.parse().ok())
                    .is_some_and(|id| {
                        super::stand::stands_for(change, change.head, id)
                            || is_ancestor(&ctx.repo, id, change.head).unwrap_or(false)
                    })
        })
        .last()
}

pub(super) fn line(ctx: &Ctx, change: &Change) -> Vec<String> {
    let Some(edge) = stack_edge(ctx, change) else {
        return Vec::new();
    };
    let Ok(ids) = serde_json::from_value::<Vec<String>>(edge["line"].clone()) else {
        return Vec::new();
    };
    let unique: BTreeSet<_> = ids.iter().collect();
    if unique.len() == ids.len()
        && ids.contains(&change.id)
        && ids.iter().all(|id| super::id::is_canonical(id))
    {
        ids
    } else {
        Vec::new()
    }
}

/// A stopped --done has already published the ref transaction. The
/// owner's local note remains until all checkouts have followed. Check
/// every participant before resuming the first outstanding checkout.
pub(super) fn resume_checkouts(
    ctx: &Ctx,
    owner: &Change,
) -> Result<Option<(String, Option<ObjectId>, bool)>> {
    let Some(edge) = stack_edge(ctx, owner) else {
        return Ok(None);
    };
    let Some(operation) = edge["stack"].as_str().filter(|s| s.starts_with("resolve-")) else {
        return Ok(None);
    };
    let path = line(ctx, owner);
    let Some(position) = path.iter().position(|id| id == &owner.id) else {
        return Ok(None);
    };
    let upper = &path[position + 1..];
    if upper.is_empty() {
        return Ok(None);
    }
    let _locks = upper
        .iter()
        .collect::<BTreeSet<_>>()
        .into_iter()
        .map(|id| ctx.lock(id))
        .collect::<Result<Vec<_>>>()?;
    let resume = format!("stw change resolve {}", owner.id);
    let mut waiting = Vec::new();
    for id in &path[position..] {
        // Inspect the journaled edge before validating its selected head: a
        // ref moved back after the transaction must be reported as stack-moved.
        let saved = ctx.load_for_recovery(id)?;
        let moved = || {
            Refusal::new(
                "stack-moved",
                format!("{id}: the stand changed after the interrupted resolve"),
                resume.clone(),
            )
        };
        let Some(fact) = saved.facts("edge").last() else {
            return Err(moved());
        };
        if fact["stack"] != operation || fact["new"] != saved.head.to_string() {
            return Err(moved());
        }
        saved.check_current()?;
        let place = close::place(ctx, &saved)?;
        let (ws, admin) = place.here().ok_or_else(moved)?;
        let (Some(head), None) = ctx.head_of(admin)? else {
            return Err(moved());
        };
        if head == saved.head {
            // The process may have stopped between moving HEAD and
            // recording that stw made the move. Keep the resolve note
            // until every other checkout has followed too.
            let mut local = saved.local.clone();
            local.insert("saved_head".to_string(), json!(saved.head.to_string()));
            ctx.save_local(id, &local)?;
            continue;
        }
        let old: ObjectId = fact["old"]
            .as_str()
            .and_then(|id| id.parse().ok())
            .ok_or_else(moved)?;
        let solving = id == &owner.id;
        let at = saved
            .local
            .get(super::resolve::NOTE)
            .and_then(|note| note["commit"].as_str());
        if !(head == old || solving && at == Some(&head.to_string())) {
            return Err(moved());
        }
        if !solving {
            land::require_prepare_worktree(ctx, ws, admin, head, &resume)?;
        }
        let mut original = saved.clone();
        original.head = old;
        if solving {
            original.local.remove(super::resolve::NOTE);
        }
        waiting.push(Member {
            link: None,
            retarget: None,
            change: original,
            ws: ws.to_path_buf(),
            admin: admin.to_path_buf(),
            onto: old,
            derived: None,
            head: saved.head,
            kept: Vec::new(),
            source: (old, old),
            later: Vec::new(),
        });
    }
    let mut backup = (None, false);
    if waiting.first().is_some_and(|one| one.change.id == owner.id) {
        // Check the owner before moving even the first upper checkout.
        backup = super::resolve::prepare_resume(ctx, owner)?;
        waiting.rotate_left(1);
    }
    for member in waiting {
        move_worktree(ctx, &member, member.change.id == owner.id).map_err(|e| {
            Refusal::new("restack-checkout", e.message, resume.clone()).after_start()
        })?;
    }
    Ok(Some((operation.to_string(), backup.0, backup.1)))
}
pub(super) fn resolve(
    ctx: &Ctx,
    typed: &str,
    paths: Option<Vec<String>>,
    leave: bool,
) -> Result<Report> {
    let requested = ctx.resolve_for_write(typed)?;
    let saved = ctx.load_for_recovery(&requested)?;
    if let Some(note) = saved.local.get(super::resolve::NOTE) {
        if let Some(done) = note["done"]["head"].as_str() {
            let published = saved.facts("edge").last().is_some_and(|edge| {
                edge["new"] == done
                    && edge["stack"]
                        .as_str()
                        .is_some_and(|s| s.starts_with("resolve-"))
            });
            if published && saved.head.to_string() != done {
                return Err(Refusal::new(
                    "stack-moved",
                    format!("{requested}: the stand changed after the interrupted resolve"),
                    format!("stw change resolve {requested}"),
                ));
            }
        }
    }
    saved.check_current()?;
    if saved.local.contains_key(super::resolve::NOTE) {
        let (_, _guard) = super::open_change(ctx, &requested)?;
        return super::resolve::run(ctx, &requested, paths, leave);
    }
    let mut previous: Option<Change> = None;
    for id in line(ctx, &saved) {
        let member = ctx.load(&id)?;
        if let Some(lower) = previous.as_ref() {
            if !linked(ctx, lower, &member)? {
                break;
            }
        }
        if member.closed {
            break;
        }
        if member.local.contains_key(super::resolve::NOTE)
            || !conflict_gate::pending(ctx, &member)?.is_empty()
        {
            let (_, _guard) = super::open_change(ctx, &id)?;
            return super::resolve::run(ctx, &id, paths, leave);
        }
        previous = Some(member);
    }
    let (_, _guard) = super::open_change(ctx, &requested)?;
    super::resolve::run(ctx, &requested, paths, leave)
}

/// A saved child may still use the earlier head of a parent with new
/// commits. A deliberate relink, even with an unchanged base, ends the run.
fn linked(ctx: &Ctx, lower: &Change, child: &Change) -> Result<bool> {
    let base = child.base()?;
    if !matches!(follows::of(ctx,child),Some((Target::Change(id),_)) if id == lower.id) {
        return Ok(false);
    }
    Ok(super::stand::stands_for(lower, lower.head, base)
        || stack_edge(ctx, lower).is_some_and(|edge| edge["new"] == base.to_string()))
}

pub(super) struct Continuation {
    members: Vec<Member>,
    pub(super) left_behind: Vec<String>,
    _locks: Vec<super::store::Lock>,
}

/// The lower Change belongs to the existing resolve session. Lock only
/// the suffix that actually followed its saved head in this operation.
/// Lower conflict records are already on disk, so the upper sandbox can
/// replay the original commits against the solved tree.
pub(super) fn continue_above(
    ctx: &Ctx,
    owner: &Change,
    new: ObjectId,
) -> Result<Option<Continuation>> {
    let path = line(ctx, owner);
    let Some(pos) = path.iter().position(|id| id == &owner.id) else {
        return Ok(None);
    };
    let ids = &path[pos + 1..];
    if ids.is_empty() || owner.head == new {
        return Ok(None);
    }
    let mut keys = ids.to_vec();
    keys.sort();
    keys.dedup();
    let locks = keys
        .iter()
        .map(|id| ctx.lock(id))
        .collect::<Result<Vec<_>>>()?;
    let mut members = Vec::new();
    let mut previous = owner.clone();
    let mut left_behind = Vec::new();
    for (n, id) in ids.iter().enumerate() {
        let change = ctx.load(id)?;
        if change.closed || !linked(ctx, &previous, &change)? || line(ctx, &change) != path {
            left_behind.extend_from_slice(&ids[n..]);
            break;
        }
        super::resolve::require_closed(ctx, &change)?;
        let base = change.base()?;
        let place = close::place(ctx, &change)?;
        let (ws, admin) = place
            .here()
            .ok_or_else(|| problem(id, "no-worktree", "restore the upper worktree first"))?;
        land::require_prepare_worktree(
            ctx,
            ws,
            admin,
            change.head,
            &format!("stw change show {id}"),
        )?;

        let edge = stack_edge(ctx, &change);
        let source = edge
            .and_then(|edge| {
                Some((
                    edge["input"][0].as_str()?.parse().ok()?,
                    edge["input"][1].as_str()?.parse().ok()?,
                ))
            })
            .ok_or_else(|| {
                problem(
                    id,
                    "stack-moved",
                    "the original input of the stack is missing",
                )
            })?;
        let saved = edge
            .and_then(|e| e["new"].as_str()?.parse().ok())
            .ok_or_else(|| problem(id, "stack-moved", "the original stand is missing"))?;
        let mut later = Vec::new();
        if let Some(value) = edge.and_then(|e| e.get("later")) {
            let ranges =
                serde_json::from_value::<Vec<(String, String)>>(value.clone()).map_err(|_| {
                    problem(id, "stack-moved", "the saved replay ranges are unreadable")
                })?;
            for (from, to) in ranges {
                later.push((
                    from.parse()
                        .map_err(|_| Refusal::failed("invalid replay base"))?,
                    to.parse()
                        .map_err(|_| Refusal::failed("invalid replay head"))?,
                ));
            }
        }
        if saved != change.head && !super::stand::stands_for(&change, change.head, saved) {
            for commit in range_commits(&ctx.repo, change.head, saved)? {
                if ctx.repo.find_commit(commit)?.parent_ids().count() > 1 {
                    return Err(problem(
                        id,
                        "merge-commits",
                        "split the newer merge into linear commits first",
                    ));
                }
            }
            super::resolve::check_saved_tail(ctx, &change, saved)?;
            later.push((saved, change.head));
        }
        members.push(Member {
            link: None,
            retarget: None,
            source,
            later,
            derived: None,
            head: change.head,
            change: change.clone(),
            ws: ws.to_path_buf(),
            admin: admin.to_path_buf(),
            onto: base,
            kept: Vec::new(),
        });
        previous = change;
    }
    Ok(Some(Continuation {
        members,
        left_behind,
        _locks: locks,
    }))
}

impl Continuation {
    pub(super) fn moved_heads(&self) -> impl Iterator<Item = (&str, ObjectId, ObjectId)> {
        self.members
            .iter()
            .filter(|m| m.change.head != m.head)
            .map(|m| (m.change.id.as_str(), m.change.head, m.head))
    }

    pub(super) fn plan(&mut self, ctx: &Ctx, mem: &gix::Repository, new: ObjectId) -> Result<()> {
        replay_above(ctx, mem, new, &mut self.members, false)?;
        preflight(ctx, mem, &self.members)?;
        Ok(())
    }

    /// The caller finished the safety checks for the resolving worktree,
    /// holds the repository lock and has backed up the edited paths.
    pub(super) fn finish(
        mut self,
        ctx: &Ctx,
        owner: &Change,
        new: ObjectId,
        done: &serde_json::Value,
    ) -> Result<String> {
        let place = close::place(ctx, owner)?;
        let (ws, admin) = place
            .here()
            .ok_or_else(|| problem(&owner.id, "no-worktree", "restore the worktree first"))?;
        let mut ids = line(ctx, owner);
        ids.truncate(ids.len() - self.left_behind.len());
        verify_members(ctx, &self.members, false)?;
        let mut first = owner.clone();
        first.local.remove(super::resolve::NOTE);
        self.members.insert(
            0,
            Member {
                link: None,
                retarget: None,
                later: Vec::new(),
                source: (owner.base()?, owner.head),
                change: first,
                ws: ws.to_path_buf(),
                admin: admin.to_path_buf(),
                derived: None,
                head: new,
                onto: owner.base()?,
                kept: Vec::new(),
            },
        );
        let op = publish_members(ctx, &ids, &self.members, Some(done))?
            .ok_or_else(|| Refusal::failed("no Change moved during resolve"))?;
        Ok(op)
    }
}

fn apply_recovery_hint(cid: &str, onto: Option<&str>) -> String {
    let suffix = onto
        .map(|v| format!(" --onto {}", crate::oplog::undo_plan::shell_word(v)))
        .unwrap_or_default();
    format!("stw change restack {cid}{suffix}")
}

#[cfg(test)]
mod recovery_hint_tests {
    #[test]
    fn apply_hint_preserves_onto_branch_through_shell() {
        for branch in ["release", "owner's", "branch'xy'z"] {
            let command = super::apply_recovery_hint("CHANGE", Some(branch));
            let words = crate::cli::next_command_tests::next_command_words(&command).unwrap();
            assert_eq!(words[5], branch, "{command}");
        }
    }

    #[test]
    fn apply_hint_parses_with_and_without_onto() {
        for onto in [None, Some("release")] {
            let command = super::apply_recovery_hint("CHANGE", onto);
            assert!(
                crate::cli::next_command_tests::next_command_parses(&command),
                "{command}"
            );
        }
    }
}
