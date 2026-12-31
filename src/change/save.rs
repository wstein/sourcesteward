//! Saving a Change and proving its current work-head base.
use super::*;

/// The id in the marker of the current worktree.
pub(super) fn current_id(ctx: &Ctx) -> Result<String> {
    let lines = ctx
        .admin_dir(&ctx.top)
        .map(|admin| Ctx::marker(&admin))
        .unwrap_or_default();
    match lines.as_slice() {
        [kind, cid, ..] if kind == "stw-change" && id::is_canonical(cid) => Ok(cid.clone()),
        _ => Err(Refusal::usage(
            "usage",
            "give a change id or run inside the worktree of a change",
            "stw change",
        )),
    }
}

/// Does the commit carry exactly this change's `Stw-Id`? Only a wrong trailer says no; other errors pass.
pub(super) fn carries_id(ctx: &Ctx, cid: &str, commit: ObjectId) -> Result<bool> {
    match trailer::verify(ctx, cid, commit) {
        Ok(()) => Ok(true),
        Err(refusal) if refusal.code == "invalid-change-trailer" => Ok(false),
        Err(other) => Err(other),
    }
}

/// The commit that `--base REV` names, checked against the head that is about to be saved: an ancestor
/// of it, with only the change's own commits (merges aside) between the two.
pub(super) fn explicit_base(ctx: &Ctx, cid: &str, rev: &str, head: ObjectId) -> Result<ObjectId> {
    let look = format!("stw change show {cid}");
    let base = ctx
        .repo
        .rev_parse_single(rev)
        .ok()
        .and_then(|id| id.object().ok()?.peel_to_commit().ok())
        .map(|commit| commit.id)
        .ok_or_else(|| {
            Refusal::new(
                "missing-rev",
                format!("base revision {rev} names no commit"),
                "stw change save --base REV",
            )
        })?;
    if !crate::repo::is_ancestor(&ctx.repo, base, head)? {
        return Err(Refusal::new(
            "base-not-ancestor",
            format!("{base} is not an ancestor of the worktree head {head}"),
            look,
        ));
    }
    // the record stops listing a change's commits at any base it ever had: its own commit is no base
    if base == head || carries_id(ctx, cid, base)? {
        return Err(Refusal::new(
            "base-own-commit",
            format!("{base} is the head or a commit of change {cid}; name the commit below the first one"),
            look,
        ));
    }
    for commit in crate::repo::range_commits(&ctx.repo, head, base)? {
        if ctx.repo.find_commit(commit)?.parent_ids().count() > 1 {
            continue;
        }
        if !carries_id(ctx, cid, commit)? {
            return Err(Refusal::new(
                "base-foreign-commit",
                format!(
                    "commit {commit} between {base} and the head has no Stw-Id: {cid}; \
                     `stw change save` adds it to the commits of the change (name a higher base if the commit is not yours)"
                ),
                format!("stw change save {cid}"),
            ));
        }
    }
    Ok(base)
}

/// The text line for the carry of a review over a rewrite (`local_review::carry_after_rewrite`).
pub(super) fn carry_line(row: &Value) -> String {
    let short_head = |key: &str| short(row[key].as_str().unwrap_or_default());
    if row["carried"] == true {
        format!(
            "review: CLEAR of {} carried over the pure rebase to {} (reviewer {}, patch-id {})\n",
            short_head("from"),
            short_head("head"),
            printable(row["reviewer"].as_str().unwrap_or_default()),
            short(row["patch_id"].as_str().unwrap_or_default()),
        )
    } else {
        format!(
            "review: not carried ({})\n",
            printable(row["reason"].as_str().unwrap_or_default())
        )
    }
}

pub(super) fn save(
    ctx: &Ctx,
    typed: Option<&str>,
    expect: Option<&str>,
    base: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    Ok(save_reporting(ctx, typed, expect, base, dry_run)?.0)
}

/// `save`, and the operation that `stw undo` takes it back with (none for a first save or when nothing moved).
pub(super) fn save_reporting(
    ctx: &Ctx,
    typed: Option<&str>,
    expect: Option<&str>,
    base: Option<&str>,
    dry_run: bool,
) -> Result<(Report, Option<String>)> {
    // the own commits are bounded by the main line: without it, save would stamp commits of others
    require_readable_refs(ctx, &crate::ref_health::MAIN_LINES)?;
    let cid = match typed {
        Some(typed) => ctx.resolve_for_write(typed)?,
        None => current_id(ctx)?,
    };
    let _lock = (!dry_run).then(|| ctx.lock(&cid)).transpose()?;
    let mut change = ctx.load(&cid)?;
    let observed = change.clone();
    super::resolve::require_closed(ctx, &change)?;
    let look = format!("stw change show {cid}");
    if change.closed {
        return Err(Refusal::new(
            "change-closed",
            format!("change {cid} is {}", change.status()),
            look,
        ));
    }
    let (path, admin) = match ctx.worktree_state(&change) {
        Worktree::Ok { path, admin } => (path, admin),
        state => {
            let code = match state {
                Worktree::Foreign => "worktree-foreign",
                _ => "worktree-missing",
            };
            return Err(Refusal::new(
                code,
                format!("worktree of {cid}: {}", state.label()),
                look,
            ));
        }
    };
    for marker in close::OPERATION_MARKERS {
        if admin.join(marker).exists() {
            return Err(Refusal::new(
                "operation-in-progress",
                format!(
                    "{marker} is present in {}; finish or abort it",
                    path.display()
                ),
                look,
            ));
        }
    }
    super::trailer::index::recover(ctx, &path, &admin)?;
    let (head, branch) = ctx.head_of(&admin)?;
    if let Some(branch) = branch {
        return Err(Refusal::new(
            "worktree-on-branch",
            format!("{} is on {branch}; worktrees stay detached", path.display()),
            look,
        ));
    }
    let mut head = head.ok_or_else(|| Refusal::failed("the worktree has no HEAD commit"))?;
    if let Some(expect) = expect {
        if full_id(expect)? != change.head {
            return Err(Refusal::new(
                "moved-since",
                format!("the head of {cid} is {}, not {expect}", change.head),
                look,
            ));
        }
    } else if change.moved_outside() {
        return Err(Refusal::new(
            "moved-since",
            format!(
                "the head ref of {cid} moved outside stw; check it, then save with --expect-head {}",
                change.head
            ),
            look,
        ));
    }

    if observed.moved_outside() {
        // Reconcile from the last recorded head while leasing the ref we observed above.
        change.head = observed
            .local
            .get("saved_head")
            .and_then(Value::as_str)
            .and_then(|id| ObjectId::from_hex(id.as_bytes()).ok())
            .ok_or_else(|| Refusal::failed("invalid saved head"))?;
    }

    // new commits or a new base are work: a postponed change says so instead of taking them
    if head != change.head || base.is_some() {
        super::meta::require_not_postponed(&change)?;
    }

    let explicit = base
        .map(|rev| explicit_base(ctx, &cid, rev, head))
        .transpose()?;
    // the commits of the change without a `Stw-Id` get it; the worktree moves to the rewritten head
    // (the base the owner names with `--base` limits it, as it limits `base-foreign-commit`)
    // a recorded base that is no ancestor of the head bounds no range: the own commits are found from the head
    let stamp_base = match explicit {
        Some(base) => base,
        None => {
            let recorded = change.base()?;
            if crate::repo::is_ancestor(&ctx.repo, recorded, head)? {
                recorded
            } else {
                trailer::own_base(ctx, &cid, head)?.unwrap_or(recorded)
            }
        }
    };
    let lacking = stamp::missing(ctx, &cid, stamp_base, head)?;
    if !lacking.is_empty() || head != change.head {
        local_review::protect_clear(ctx, &change, "save")?;
    }
    let mut stamped = None;
    if !lacking.is_empty() && !dry_run {
        let done = stamp::apply(ctx, &cid, stamp_base, head, &path)?;
        head = done.new_head;
        stamped = Some(done);
    }
    let finish = || -> Result<(Report, Option<String>)> {
        edges::refuse_repeat(&change, head)?;
        let mut update = edges::update(ctx, &change, head, &edges::reflog(&admin))?;
        if observed.moved_outside() {
            // Even when the worktree is already at the saved head, restore the leased ref.
            update.changed = true;
        }
        // with --dry-run the commits that lack the trailer are not stamped yet
        if dry_run {
            update.confirm_base(ctx, &lacking)?;
        }
        if let Some(base) = explicit {
            update.set_base(base)?;
        }
        let now_base = update.change.base()?;
        // a base fact of this save that repeats the recorded base
        let repeated = now_base == change.base()?
            && update.change.facts("base").count() > change.facts("base").count();
        let mut report = Report::new(match (update.changed || !lacking.is_empty(), dry_run) {
            (false, _) => "unchanged",
            (true, true) => "planned",
            (true, false) => "done",
        });
        report.field("previous_head", json!(observed.head.to_string()));
        report.field("new_head", json!(head.to_string()));
        report.field("kind", json!(update.kind));
        match &stamped {
            Some(done) => {
                report.field("stamped", stamp::field(&done.rewritten));
                report.field("backup_ref", json!(done.backup_ref));
            }
            None => report.field(
                "stamped",
                json!(lacking.iter().map(ToString::to_string).collect::<Vec<_>>()),
            ),
        }
        if base.is_some() {
            report.field("base", json!(now_base.to_string()));
        } else if repeated {
            report.field("recorded_base", json!(now_base.to_string()));
        }
        let mut warnings: Vec<(Value, String)> = Vec::new();
        if explicit.is_none() {
            warnings.extend(stale_base_warning(ctx, &change, &update, &cid, head));
        }
        warnings.extend(base_off_head_warning(ctx, &update, head));
        warnings.extend(second_head_warning(ctx, &change, &update, &cid));
        // a warning about the base already names what was left out
        if warnings.is_empty() {
            warnings.extend(held_apart_warning(ctx, &change, &update, &cid, head));
        }
        let gone = edges::dropped(ctx, &change, head, &admin)?;
        if !gone.is_empty() {
            let rows = gone
                .iter()
                .map(|id| dropped_row(ctx, *id))
                .collect::<Result<Vec<_>>>()?;
            let text = format!(
                "{} commit(s) of the saved head are left out: {}",
                gone.len(),
                named(ctx, &gone)?.join("; ")
            );
            warnings.push((
                json!({"code": "commits-dropped", "commits": rows, "message": text}),
                text,
            ));
        }
        report.field(
            "warnings",
            json!(warnings
                .iter()
                .map(|(doc, _)| doc.clone())
                .collect::<Vec<_>>()),
        );
        let mut after = change.clone();
        let mut carry = None;
        let mut operation = None;
        if update.changed && !dry_run {
            (after, operation) =
                stand::journaled(ctx, &observed, update.change.head, &path, || {
                    super::shared::write_update_with_head_lease(
                        ctx,
                        &change,
                        &update,
                        observed.head,
                    )
                })?;
            report.writes = if stamped.is_some() {
                vec!["local-ref", "worktree-head", "file"]
            } else {
                vec!["local-ref", "file"]
            };
            if stamped.is_some() {
                // the messages changed by the added `Stw-Id` line only: `compare_msg_only` in stamp mode decides
                carry = local_review::carry_after_stamp(ctx, &cid);
            } else if matches!(update.kind, Some("rebase" | "rewrite")) {
                carry = local_review::carry_after_rewrite(ctx, &cid);
            }
        }
        let moved = match update.kind {
            Some(kind) => format!(
                "{} -> {} ({kind})\n",
                short(&change.head.to_string()),
                short(&head.to_string())
            ),
            None if observed.moved_outside() => format!(
                "ref {} -> {}\n",
                short(&observed.head.to_string()),
                short(&head.to_string())
            ),
            None => "head unchanged\n".to_string(),
        };
        let rebased = if now_base == change.base()? {
            if repeated {
                format!("base {} recorded again\n", short(&now_base.to_string()))
            } else {
                String::new()
            }
        } else {
            format!(
                "base {} -> {}\n",
                short(&change.base()?.to_string()),
                short(&now_base.to_string())
            )
        };
        let kept = update.preds.len();
        report.text = match report.outcome {
            "unchanged" => format!("{cid} is up to date at {}\n", short(&head.to_string())),
            outcome => format!(
                "{} {cid}: {moved}{rebased}{}{}",
                if outcome == "planned" {
                    "would save"
                } else {
                    "saved"
                },
                if kept > 0 {
                    format!("kept {kept} earlier head(s) as predecessors\n")
                } else {
                    String::new()
                },
                match (outcome, &operation) {
                    ("planned", _) => "nothing was written\n".to_string(),
                    (_, Some(op)) => {
                        format!("undo: stw undo {op} (earlier heads are kept as predecessors)\n")
                    }
                    _ => "undo: none (earlier heads are kept as predecessors)\n".to_string(),
                },
            ),
        };
        match (&stamped, lacking.len()) {
            (Some(done), _) => report.text.push_str(&format!(
                "added Stw-Id: {cid} to {} commit(s); backup {} holds the head before\n",
                done.rewritten.len(),
                done.backup_ref
            )),
            (None, n) if n > 0 => report
                .text
                .push_str(&format!("would add Stw-Id: {cid} to {n} commit(s)\n")),
            _ => {}
        }
        if let Some(row) = carry {
            report.text.push_str(&carry_line(&row));
            report.field("carry", row);
        }
        for (_, text) in &warnings {
            report.text.push_str(&format!("warning: {text}\n"));
        }
        report.next(look, "the change and its history");
        report.field("change", describe(ctx, &after)?);
        if let Some(id) = &operation {
            report.field("operation", json!(id));
            report.field("undo", json!(format!("stw undo {id}")));
        }
        Ok((report, operation))
    };
    finish().map_err(|mut refusal: Refusal| {
        if let Some(done) = &stamped {
            // The worktree was already rewritten even if the following record transaction failed.
            refusal.writes = vec!["local-ref", "worktree-head"];
            refusal.message = format!(
                "{}; the worktree HEAD moved to {} while adding Stw-Id; backup {} holds the previous head",
                refusal.message, done.new_head, done.backup_ref
            );
        }
        refusal
    })
}

/// A save writes the new base itself when the head shows it (`edges::update`). Where it does not, the recorded base
/// stays; when the chain of own commits is clear, the base that fits is named. The save is not refused.
pub(super) fn stale_base_warning(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    cid: &str,
    head: ObjectId,
) -> Option<(Value, String)> {
    if !matches!(update.kind, Some("rewrite" | "amend")) {
        return None;
    }
    let base = before.base().ok()?;
    // the save wrote a base itself: nothing is left to name
    if update.change.base().ok()? != base {
        return None;
    }
    if let Some(own) = update.held {
        return Some(older_base_warning(cid, base, own, true));
    }
    let suggested = edges::stale_base(ctx, base, before.head, head).ok()??;
    // a base that is a commit of this change is no base
    if carries_id(ctx, cid, suggested).ok()? {
        return None;
    }
    Some(older_base_warning(cid, base, suggested, false))
}

/// A branch keeps commits out of the change that look like its own: name them instead of leaving them out silently.
fn held_apart_warning(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    cid: &str,
    head: ObjectId,
) -> Option<(Value, String)> {
    let floor = before.base().ok()?;
    let base = update.change.base().ok()?;
    let apart = trailer::held_apart(ctx, cid, floor, base, head).ok()?;
    let first = apart.first()?.to_string();
    let text = format!(
        "{} commit(s) from {} down are on a branch and were not made in this worktree: they count as not part of \
         {cid} and are not rewritten",
        apart.len(),
        short(&first)
    );
    let commits: Vec<String> = apart.iter().map(ToString::to_string).collect();
    let doc = json!({"code": "commits-held-by-a-branch", "commits": commits, "message": text});
    Some((doc, text))
}

/// The recorded base stays although `suggested` fits the own commits better; `held`: moving it there would take commits
/// out of the change. Also the warning of `repair --discard-head`.
pub(super) fn older_base_warning(
    cid: &str,
    base: ObjectId,
    suggested: ObjectId,
    held: bool,
) -> (Value, String) {
    let (from, to) = (base.to_string(), suggested.to_string());
    let text = if held {
        format!(
            "the recorded base {} stays: moving it to {} would take commits out of the change that are not on main; \
             if they are not part of it: stw change save {cid} --base {suggested}",
            short(&from),
            short(&to)
        )
    } else {
        format!(
            "the recorded base {} is older than the parent {} of your first commit; name it with: \
             stw change save {cid} --base {suggested}",
            short(&from),
            short(&to)
        )
    };
    let doc = json!({"code": "base-older-than-first-parent", "base": from,
        "suggested_base": to, "message": text});
    (doc, text)
}

/// The recorded base is no ancestor of the saved head and the save found no base to write (no own commit, a merge or a
/// root commit on the line): the net diff and the carry-over have no range. Never silent; name the base with `--base`.
pub(super) fn base_off_head_warning(
    ctx: &Ctx,
    update: &edges::Update,
    head: ObjectId,
) -> Option<(Value, String)> {
    if !matches!(update.kind, Some("rewrite" | "amend")) {
        return None;
    }
    let base = update.change.base().ok()?;
    if crate::repo::is_ancestor(&ctx.repo, base, head).ok()? {
        return None;
    }
    let text = format!(
        "the recorded base {} is no ancestor of the head {}; name the base with: stw change save {} --base REV",
        short(&base.to_string()),
        short(&head.to_string()),
        update.change.id
    );
    let doc = json!({"code": "base-off-the-head", "base": base.to_string(),
        "head": head.to_string(), "message": text});
    Some((doc, text))
}

/// The save leaves the previous head as a second work head: `land` will refuse it. The same
/// `work_heads` that `land` and `repair` use decides; the save itself is not refused.
pub(super) fn second_head_warning(
    ctx: &Ctx,
    before: &Change,
    update: &edges::Update,
    cid: &str,
) -> Option<(Value, String)> {
    update.kind?;
    let old = before.head;
    let tips = proof::work_heads(ctx, &update.change).ok()?;
    if !(tips.contains(&old) && tips.contains(&update.change.head)) {
        return None;
    }
    let old = short(&old.to_string()).to_string();
    let text = format!(
        "this save does not replace the previous head {old}; land will refuse (several work heads). \
         If this was a rewrite of the same work, run `stw change repair {cid}` or start a fresh change"
    );
    let doc = json!({"code": "previous-head-not-replaced", "previous_head": before.head.to_string(),
        "message": text});
    Some((doc, text))
}

/// The save that `review start`, `prepare`, `land` and `publish` run first (S1): a rewrite made outside
/// stw (rebase, amend, cherry-pick) is recorded before the head is used, so no second work head stays
/// and a review binds to a saved head. It saves only a closed-off, clean, detached worktree that is in
/// no Git operation and whose head moved; in every other state it does nothing and the command goes
/// on as before. The save is `stw change save` itself (stamps, backup ref, oplog, carry of a CLEAR).
/// Returns the report fields and the one line for the text; callers skip it for `--dry-run`.
pub(crate) fn autosave(ctx: &Ctx, typed: &str) -> Result<Option<(Value, String)>> {
    autosave_with(ctx, typed, false)
}

/// `autosave` for `review start`: every refusal of the save is its refusal, a review is never opened on a head that is
/// known to be old.
pub(crate) fn autosave_for_review(ctx: &Ctx, typed: &str) -> Result<Option<(Value, String)>> {
    autosave_with(ctx, typed, true)
}

/// The head of the worktree when it holds work of the change that the saved head lacks: what no auto-save took, because
/// the worktree has changes or is in a Git operation (or locked). `None` for a checkout of other work, as for the save.
/// With it the command that goes back to the saved head, when saving that head would leave commits out.
pub(crate) fn left_unsaved(ctx: &Ctx, typed: &str) -> Option<(ObjectId, Option<String>)> {
    let change = ctx.load(&ctx.resolve_for_write(typed).ok()?).ok()?;
    let Worktree::Ok { path, admin } = ctx.worktree_state(&change) else {
        return None;
    };
    let head = match ctx.head_of(&admin) {
        Ok((Some(head), None)) if head != change.head => head,
        _ => return None,
    };
    if !is_work(ctx, &change, head, &admin) {
        return None;
    }
    // unknown counts as leaving out: then the advice is the one that loses nothing
    let back = edges::dropped(ctx, &change, head, &admin)
        .map_or(true, |gone| !gone.is_empty())
        .then(|| {
            format!(
                "git -C {} checkout --detach {}",
                path.display(),
                change.head
            )
        });
    Some((head, back))
}

/// Is `head` a commit of the change's own line below the saved head, or its base?
fn inside(ctx: &Ctx, change: &Change, head: ObjectId) -> Result<bool> {
    Ok(crate::repo::is_ancestor(&ctx.repo, change.base()?, head)?
        && crate::repo::is_ancestor(&ctx.repo, head, change.head)?)
}

/// An auto-save never leaves commits of the saved head out: that is a choice, and `save` says it.
fn require_none_dropped(
    ctx: &Ctx,
    change: &Change,
    head: ObjectId,
    path: &std::path::Path,
    admin: &std::path::Path,
) -> Result<()> {
    let gone = edges::dropped(ctx, change, head, admin)?;
    if gone.is_empty() {
        return Ok(());
    }
    let cid = &change.id;
    // with commits of its own in the worktree a checkout of the saved head would leave them in the reflog only
    let made = edges::made_here(&ctx.repo, admin);
    let mut own = false;
    for commit in crate::repo::range_commits(&ctx.repo, head, change.base()?)? {
        own |= made.contains(&commit) && !crate::repo::is_ancestor(&ctx.repo, commit, change.head)?;
    }
    let save = format!("stw change save {cid}");
    let (advice, next) = if own {
        let advice = format!(
            "The listed commits were not found again in the worktree: when they are meant to be left out or are \
             rewritten, record the worktree with `{save}`; else bring them back first"
        );
        (advice, save)
    } else {
        let checkout = format!(
            "git -C {} checkout --detach {}",
            path.display(),
            change.head
        );
        let advice =
            format!("Check out the saved head, or leave them out on purpose with `{save}`");
        (advice, checkout)
    };
    Err(Refusal::new(
        "commits-would-drop",
        format!(
            "the worktree of {cid} is at {head}, which lacks commits of the saved head {}: {}. Nothing is saved. \
             {advice}",
            change.head,
            named(ctx, &gone)?.join("; ")
        ),
        next,
    ))
}

/// Commits for a message: `ID "title" by author`, at most ten.
fn named(ctx: &Ctx, commits: &[ObjectId]) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for commit in commits.iter().take(10) {
        let row = dropped_row(ctx, *commit)?;
        out.push(format!(
            "{} \"{}\" by {}",
            short(&commit.to_string()),
            row["title"].as_str().unwrap_or_default(),
            row["author"].as_str().unwrap_or_default()
        ));
    }
    if commits.len() > 10 {
        out.push(format!("and {} more", commits.len() - 10));
    }
    Ok(out)
}

fn dropped_row(ctx: &Ctx, id: ObjectId) -> Result<Value> {
    let commit = ctx.repo.find_commit(id)?;
    let title = String::from_utf8_lossy(commit.message_raw()?);
    let title = title.lines().next().unwrap_or_default();
    let author = commit.author()?.name.to_string();
    Ok(json!({"id": id.to_string(), "title": display_text(title), "author": display_text(&author)}))
}

/// Only the work of the change: a commit, amend, rebase or rewrite; a checkout elsewhere is no work.
fn is_work(ctx: &Ctx, change: &Change, head: ObjectId, admin: &std::path::Path) -> bool {
    let kind = edges::update(ctx, change, head, &edges::reflog(admin))
        .ok()
        .and_then(|update| update.kind);
    matches!(kind, Some("commit" | "amend" | "rebase" | "rewrite"))
}

/// The refusal of `save` that guards commits of others, asked without writing. Also for a head that no command saves by
/// itself (a fast-forward) and for `--dry-run`: `require_all` sees only the work, and would send to a save that refuses.
pub(crate) fn require_no_held(ctx: &Ctx, typed: &str) -> Result<()> {
    match save(ctx, Some(typed), None, None, true) {
        Err(refusal) if refusal.code == trailer::HELD_CODE => Err(refusal),
        _ => Ok(()),
    }
}

/// What `--dry-run` asks in place of the auto-save: the refusals that the run would give before it saves.
pub(crate) fn require_savable(ctx: &Ctx, typed: &str) -> Result<()> {
    savable(ctx, typed).map(|_| ())
}

/// The change and its saved head, when the auto-save has work to record.
fn savable(ctx: &Ctx, typed: &str) -> Result<Option<(String, ObjectId)>> {
    require_no_held(ctx, typed)?;
    let Ok(cid) = ctx.resolve_for_write(typed) else {
        return Ok(None);
    };
    let Ok(change) = ctx.load(&cid) else {
        return Ok(None);
    };
    if change.closed || change.moved_outside() || change.local.contains_key(super::resolve::NOTE) {
        return Ok(None);
    }
    let Worktree::Ok { path, admin } = ctx.worktree_state(&change) else {
        return Ok(None);
    };
    if admin.join("locked").exists()
        || close::OPERATION_MARKERS
            .iter()
            .any(|marker| admin.join(marker).exists())
    {
        return Ok(None);
    }
    let head = match ctx.head_of(&admin) {
        Ok((Some(head), None)) if head != change.head => head,
        _ => return Ok(None),
    };
    let work = is_work(ctx, &change, head, &admin);
    // a checkout elsewhere is no work and is left alone; one below the saved head, inside the change, gets the same
    // answer as work that leaves commits out, since `save` would take it
    if !work && !inside(ctx, &change, head)? {
        return Ok(None);
    }
    let clean = git_runner::shared()
        .run(&path, Op::Worktree(WorktreeOp::StatusAll))
        .is_ok_and(|status| status.stdout.is_empty());
    if !clean {
        return Ok(None);
    }
    require_none_dropped(ctx, &change, head, &path, &admin)?;
    Ok(work.then_some((cid, change.head)))
}

/// Always propagate writes, an absent actor or held commits. Review also needs every other refusal.
fn autosave_with(ctx: &Ctx, typed: &str, every: bool) -> Result<Option<(Value, String)>> {
    let Some((cid, saved)) = savable(ctx, typed)? else {
        return Ok(None);
    };
    // another refusal of the save (a foreign `Stw-Id` line, a busy change) is, without `every`, no refusal of the
    // command: it goes on and gives its own answer, so the code a command refused with before S1 stays the same
    let report = match save(ctx, Some(&cid), None, None, false) {
        Ok(report) => report,
        Err(refusal)
            if every
                || refusal.code == trailer::HELD_CODE
                || !refusal.writes.is_empty()
                || refusal.code == "actor-required" =>
        {
            return Err(refusal)
        }
        Err(_) => return Ok(None),
    };
    if report.outcome != "done" {
        return Ok(None);
    }
    let old = short(&saved.to_string()).to_string();
    let new = short(report.fields["new_head"].as_str().unwrap_or_default()).to_string();
    let kind = report.fields["kind"].as_str().unwrap_or("save").to_string();
    let line = format!("auto-save: {cid} {old} -> {new} ({kind})\n");
    let row = json!({
        "line": line.trim_end(),
        "previous_head": report.fields["previous_head"],
        "new_head": report.fields["new_head"],
        "kind": report.fields["kind"],
        "carry": report.fields.get("carry").cloned().unwrap_or(Value::Null),
    });
    Ok(Some((row, line)))
}

/// Puts the auto-save of the command in front of its report, or on its refusal: the save stays when the
/// command refuses afterwards, so the refusal reports its writes and the `auto_save` too.
pub(super) fn with_autosave(
    result: Result<Report>,
    saved: Option<(Value, String)>,
) -> Result<Report> {
    let Some(saved) = saved else {
        return result;
    };
    match result {
        Ok(report) => Ok(with_autosave_report(report, Some(saved))),
        Err(mut refusal) => {
            for write in ["local-ref", "file"] {
                if !refusal.writes.contains(&write) {
                    refusal.writes.push(write);
                }
            }
            refusal.auto_save = Some(saved);
            Err(refusal)
        }
    }
}

fn with_autosave_report(mut report: Report, saved: Option<(Value, String)>) -> Report {
    if let Some((row, line)) = saved {
        report.text.insert_str(0, &line);
        report.field("auto_save", row);
        if !report.writes.contains(&"local-ref") {
            report.writes.push("local-ref");
        }
    }
    report
}
