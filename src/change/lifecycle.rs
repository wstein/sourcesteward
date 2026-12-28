//! Starting, abandoning and reopening Changes.
use super::*;
use std::fmt::Write as _;

pub(super) fn abandon(
    ctx: &Ctx,
    typed: &str,
    days: u64,
    reason: Option<&str>,
    discard: bool,
    dry_run: bool,
) -> Result<Report> {
    let reason = clean_reason(reason)?;
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    require_open(&change)?;
    if discard {
        repair::require_owner(ctx, &cid, "abandons it with --discard")?;
    }
    let mut change = change;
    let mut resolve_kept = None;
    let mut place = close::place(ctx, &change)?;
    // a resolve has no way on without its folder: it is left first, as `resolve --abort` does
    if matches!(place, close::Place::Gone { .. }) && change.local.contains_key(resolve::NOTE) {
        if dry_run {
            change.local.remove(resolve::NOTE);
            place = close::Place::Gone { admin: None };
        } else {
            resolve_kept = resolve::close_gone(ctx, change)?;
            change = ctx.load(&cid)?;
            place = close::place(ctx, &change)?;
        }
    }
    // the edge to the worktree head would repeat an earlier head in the record: the same refusal as `save`
    if let Some((_, admin)) = place.here() {
        // an open resolve stands on an earlier commit: say that, not that the head was seen before
        resolve::require_closed(ctx, &change)?;
        if !change.moved_outside() {
            if let Some(head) = ctx.head_of(admin)?.0 {
                super::edges::refuse_repeat(&change, head)?;
            }
        }
    }
    let update = close::unsaved(ctx, &change, &place)?;
    let removal = close::preflight(ctx, &update.change, &place, discard, true)?;
    let uncommitted = removal.uncommitted.clone();
    let way_back = format!("stw change reopen {cid}");
    let kept: Vec<String> = update
        .change
        .facts("kept")
        .filter_map(|f| f["v"].as_str().map(str::to_string))
        .collect();
    if dry_run {
        let mut report = Report::new("planned");
        let to = place
            .here()
            .map(|_| trash::fresh_path(ctx, &cid))
            .transpose()?;
        report.field("id", json!(cid));
        report.field("reason", json!(reason));
        report.field("trash", json!(to.as_deref().map(p2s)));
        report.field("uncommitted", json!(uncommitted));
        report.text = format!(
            "would abandon {cid} at {}\n{}{}nothing was written\n",
            short(&update.change.head.to_string()),
            to.map_or_else(String::new, |to| format!(
                "worktree would move to {}\n",
                to.display()
            )),
            uncommitted_text(&uncommitted, "would go"),
        );
        if let Some(reason) = &reason {
            let _ = writeln!(
                report.text,
                "reason: {}",
                crate::github::reads::escape_untrusted(reason, usize::MAX).0
            );
        }
        return Ok(report);
    }
    let change = write_update(ctx, &change, &update)?;
    let head = change.head;
    let conflicts = super::conflict_gate::open_paths(ctx, &change)?;
    let closed = close::close(
        ctx,
        change,
        &place,
        removal,
        close::Ending {
            public_record: None,
            status: "abandoned",
            proof: None,
            landing: None,
            reason: reason.clone(),
            expires_days: days,
        },
    )?;
    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    report.text = format!(
        "abandoned {cid} at {}
{}",
        short(&head.to_string()),
        closed.text()
    );
    report
        .text
        .push_str(&uncommitted_text(&uncommitted, "went"));
    if !conflicts.is_empty() {
        let _ = writeln!(
            report.text,
            "open conflict: {}. It stays with the change; `reopen` brings both back",
            conflicts.join(", ")
        );
        report.field("conflicts", json!(conflicts));
    }
    if let Some(kept) = resolve_kept {
        let _ = writeln!(
            report.text,
            "what the gone worktree held is kept in {kept}: git show {kept}"
        );
        report.field("resolve_kept", json!(kept.to_string()));
    }
    // over unsaved work the one period that counts is that of the trash, named above
    if uncommitted.is_empty() {
        let _ = writeln!(report.text, "way back: {way_back} (kept {days} days)");
    } else {
        let _ = writeln!(report.text, "way back: {way_back}");
    }
    report.next(way_back, "bring the change and its worktree back");
    claim::forget(ctx, &cid, &mut report);
    report.field("id", json!(cid));
    report.field("reason", json!(reason));
    report.field("kept_commits", json!(kept));
    report.field("uncommitted", json!(uncommitted));
    for (key, value) in closed.to_json().as_object().into_iter().flatten() {
        report.field(key, value.clone());
    }
    Ok(report)
}

/// What `--discard` takes along: the paths, and how to get them back.
fn uncommitted_text(paths: &[String], verb: &str) -> String {
    if paths.is_empty() {
        return String::new();
    }
    let shown: Vec<&str> = paths.iter().take(10).map(String::as_str).collect();
    let more = paths.len() - shown.len();
    format!(
        "uncommitted work {verb} to the trash with the worktree, staged state and ignored files included ({} path(s)): {}{}\n\
         `reopen` brings it back until `stw change purge --apply` deletes the trash entry ({} days after the closing, or earlier beyond the size limit)\n",
        paths.len(),
        shown.join(", "),
        if more > 0 {
            format!(" and {more} more")
        } else {
            String::new()
        },
        trash::KEEP_ABANDONED_DAYS
    )
}

pub(super) fn reopen(ctx: &Ctx, typed: &str, dry_run: bool, fresh: bool) -> Result<Report> {
    let (cid, _lock) = open_change(ctx, typed)?;
    let change = ctx.load(&cid)?;
    let done = close::reopen(ctx, &change, dry_run, fresh)?;
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    if !dry_run {
        report.writes = vec!["local-ref", "worktree", "file"];
    }
    report.text = format!(
        "{} {cid} at {}
worktree   {}
",
        if dry_run { "would reopen" } else { "reopened" },
        short(&change.head.to_string()),
        done.worktree.display()
    );
    if let Some(trash) = &done.trash {
        let _ = writeln!(report.text, "from       {}", trash.display());
    }
    if !done.skipped.is_empty() {
        let _ = writeln!(report.text, "not restored: {}", done.skipped.join(", "));
    }
    if let Some(copy) = &done.copy {
        let _ = writeln!(
            report.text,
            "a copy of ignored files stays at {}",
            copy.display()
        );
    }
    if dry_run {
        report.text.push_str(
            "nothing was written
",
        );
    } else {
        let _ = writeln!(report.text, "way back: stw change abandon {cid}");
        report.next(
            format!("stw change show {cid}"),
            "the change and its history",
        );
        report.next(format!("stw change abandon {cid}"), "close it again");
        // the one who brings it back works on it
        if let Some(who) = claim::Who::caller(claim::Role::Author) {
            let _ = claim::take(ctx, &cid, &who, change.head);
        }
    }
    report.field("id", json!(cid));
    report.field("status", json!(done.status));
    report.field("worktree", json!(p2s(&done.worktree)));
    report.field("from", json!(done.from));
    report.field("trash", json!(done.trash.as_deref().map(p2s)));
    report.field("ignored_restored", json!(done.restored));
    report.field("skipped", json!(done.skipped));
    report.field("copy", json!(done.copy.as_deref().map(p2s)));
    Ok(report)
}

pub(super) fn clean_name(name: Option<&str>) -> Result<String> {
    let name = name.unwrap_or("").trim();
    if name.chars().all(is_invisible) {
        return Err(Refusal::usage(
            "name-required",
            "a change needs a name that says what it does",
            "stw change start --name \"<what the change does>\"",
        ));
    }
    if name.chars().count() > NAME_LIMIT || name.chars().any(char::is_control) {
        return Err(Refusal::usage(
            "bad-name",
            format!("a name has at most {NAME_LIMIT} characters and no control character"),
            "stw change start --name TEXT",
        ));
    }
    Ok(name.to_string())
}

/// The reason of `abandon`: none when blank, else trimmed, at most `REASON_LIMIT` characters, no control character.
pub(super) fn clean_reason(reason: Option<&str>) -> Result<Option<String>> {
    let reason = reason.unwrap_or("").trim();
    if reason.chars().all(is_invisible) {
        return Ok(None);
    }
    if reason.chars().count() > REASON_LIMIT || reason.chars().any(char::is_control) {
        return Err(Refusal::usage(
            "bad-reason",
            format!("a reason has at most {REASON_LIMIT} characters and no control character"),
            "stw change abandon ID --reason TEXT",
        ));
    }
    Ok(Some(reason.to_string()))
}

/// Blanks and invisible format characters (zero-width, direction marks, BOM) say nothing.
pub(super) fn is_invisible(c: char) -> bool {
    c.is_whitespace()
        || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{00AD}' | '\u{FEFF}')
}

/// Remove a worktree that this run created: its folder below `.worktrees/` and its own admin entry.
pub(super) fn discard_worktree(ctx: &Ctx, path: &std::path::Path) {
    let admin = ctx.registered_admin(path);
    let _ = fs::remove_dir_all(path);
    if let Some(admin) = admin {
        let _ = fs::remove_dir_all(admin);
    }
}

pub(super) fn start(
    ctx: &Ctx,
    name: Option<&str>,
    rev: Option<&str>,
    wi: Option<&str>,
    topic: Option<&str>,
    dry_run: bool,
) -> Result<Report> {
    let name = clean_name(name)?;
    meta::validate(wi, topic)?;
    // before anything reads a branch to find the target
    if rev.is_none_or(|rev| rev == "HEAD") {
        require_readable_refs(ctx, &[])?;
    }
    let (destination, selected) = super::defaults::starting(ctx, rev)?;
    let rev = selected.as_deref().or(rev).unwrap_or("HEAD");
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
                "stw change start --name \"<what the change does>\" --base REV",
            )
        })?;
    let who = claim::Who::caller(claim::Role::Author).ok_or_else(|| {
        Refusal::usage(
            "actor-required",
            "set STW_ACTOR to a valid caller name (agent, person or script) or use a terminal",
            "STW_ACTOR=script stw change start --name \"<what the change does>\"",
        )
    })?;
    if dry_run {
        ctx.local_dir()?;
        let mut report = Report::new("planned");
        report.field("base", json!(base.to_string()));
        report.field("worktrees", json!(p2s(&ctx.worktrees())));
        report.field("target", json!(destination));
        report.text = format!(
            "would start a change at {}\nworktree   {}/<id>\nnothing was written\n",
            short(&base.to_string()),
            ctx.worktrees().display()
        );
        return Ok(report);
    }

    let mut known = ctx.ids(LIVE)?;
    known.extend(ctx.ids(CLOSED)?);
    let cid = std::iter::repeat_with(|| id::encode(id::random()))
        .take(20)
        .find(|cid| !known.contains(cid) && !ctx.worktrees().join(cid).exists())
        .ok_or_else(|| Refusal::failed("no free change id after 20 tries"))?;
    let _lock = ctx.lock(&cid)?;
    let path = ctx.worktrees().join(&cid);
    let target = path
        .to_str()
        .ok_or_else(|| Refusal::failed("the repository path is not UTF-8"))?
        .to_string();
    let hex = Hex40::parse(&base.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    // one `git worktree add` at a time (it races inside git), and nothing left of a refused one
    let _repository = ctx.repo_lock()?;
    let had_worktrees = ctx.worktrees().exists();
    fs::create_dir_all(ctx.worktrees())?;
    fs::create_dir(&path)?;
    let undo = || {
        discard_worktree(ctx, &path);
        if !had_worktrees {
            let _ = fs::remove_dir(ctx.worktrees());
        }
    };
    let added = git_runner::shared().run(
        &ctx.main,
        Op::Worktree(WorktreeOp::AddWorktree {
            path: target.clone(),
            base: hex,
            checkout: true,
        }),
    );
    if let Err(e) = added {
        undo();
        return Err(Refusal {
            code: "git-failed",
            ..Refusal::failed(format!("git worktree add: {e}"))
        });
    }
    let recorded = record_start(
        ctx,
        &cid,
        &name,
        base,
        rev,
        &destination,
        &path,
        (wi, topic),
        &who,
    );
    let change = match recorded {
        Ok(change) => change,
        Err(e) => {
            undo();
            return Err(e);
        }
    };

    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    let _ = writeln!(
        report.text,
        "started change {cid}  {}\nworktree   {target}\nbase       {}\nway back: stw change abandon {cid}",
        crate::github::reads::escape_untrusted(&name, usize::MAX).0,
        short(&base.to_string()),
    );
    let _ = writeln!(report.text, "target     {destination}");
    // the worktree stays out of `git status` of the main work tree; a failure costs only that
    let _ = crate::tidy_apply::ensure_worktrees_excluded(&ctx.repo);
    report.next(
        format!("stw change save {cid}"),
        "after committing in the worktree",
    );
    let _ = claim::take(ctx, &cid, &who, base);
    report.field("change", describe(ctx, &change)?);
    Ok(report)
}

/// Marker, record and refs of a worktree that exists.
#[allow(clippy::too_many_arguments)]
fn record_start(
    ctx: &Ctx,
    cid: &str,
    name: &str,
    base: ObjectId,
    rev: &str,
    destination: &str,
    path: &std::path::Path,
    (wi, topic): (Option<&str>, Option<&str>),
    who: &claim::Who,
) -> Result<Change> {
    let admin = ctx.admin_dir(path).ok_or_else(|| {
        Refusal::failed(format!(
            "new worktree {} has no git dir of its own; it was removed",
            path.display()
        ))
    })?;
    ctx.write_marker(&admin, cid)?;
    let mut change = Change {
        id: cid.to_string(),
        meta: json!({"schema": 1, "id": cid, "current":null, "facts": []}),
        meta_oid: None,
        head: base,
        closed: false,
        local: Map::new(),
    };
    change.add_fact("name", json!({"v": name}));
    change.add_fact("status", json!({"v": "open"}));
    change.add_fact(
        "base",
        json!({"v": base.to_string(), "why": "start", "rev": rev}),
    );
    change.add_fact("target", json!({"v": destination}));
    // the branch below is the target, not the first default branch that also has the base
    let held = ctx
        .reference(destination)?
        .is_some_and(|tip| crate::repo::is_ancestor(&ctx.repo, base, tip).unwrap_or(false));
    let link = match follows::at_start(ctx, cid, base) {
        Some(change @ follows::Target::Change(_)) => Some(change),
        _ if held => Some(follows::Target::Branch(destination.to_owned())),
        other => other,
    };
    if let Some(target) = link {
        change.add_fact(follows::KIND, json!({"v": target.value()}));
    }
    meta::record(&mut change, wi, topic);
    author::record(&mut change, who);
    change.local.insert("worktree".into(), json!(p2s(path)));
    change
        .local
        .insert("saved_head".into(), json!(base.to_string()));
    change.local.insert("created".into(), json!(store::now()));
    // the local record first: a change whose refs exist always knows its worktree
    ctx.save_local(cid, &change.local)?;
    let meta = ctx.write_record(&change.meta)?;
    let refs = [
        (format!("{LIVE}{cid}/head"), None, Some(base)),
        (format!("{LIVE}{cid}/meta"), None, Some(meta)),
    ];
    if let Err(e) = ctx.update_refs(&refs) {
        let _ = fs::remove_file(ctx.local_dir()?.join(format!("{cid}.json")));
        return Err(e);
    }
    Ok(change)
}
