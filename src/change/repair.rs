//! `stw change repair`: the edges that `save` stored as "does not replace the old head" are judged again
//! with the rules of today. A rewrite that `save` did not recognise then (a rebase with conflicts, a commit
//! after it) left the old head as a second work head for good; no earlier edge is looked at again by `save`.
//! The command takes no claim of a person: only an edge that the record, the commits and the reflog of the
//! worktree prove to be a replacement turns to `supersedes: true`.
//! `--discard-head` is the way out where nothing proves it: the owner names one stray work head to drop.
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::{json, Value};

use super::edges::{self, Healed};
use super::proof::work_heads;
use super::store::{Change, Ctx, Worktree, LIVE};
use super::{
    claim, close, current_id, describe, land, trailer, write_update, Refusal, Report, Result,
};
use crate::git_runner::{self, Hex40, Op};
use crate::output::short;
use crate::repo::{is_ancestor, range_commits};
use crate::tidy_similarity::mask_bytes;

fn heads_text(ctx: &Ctx, change: &Change) -> Vec<String> {
    work_heads(ctx, change)
        .map(|tips| tips.iter().map(ObjectId::to_string).collect())
        .unwrap_or_default()
}

pub fn run(ctx: &Ctx, typed: Option<&str>, dry_run: bool) -> Result<Report> {
    let cid = match typed {
        Some(typed) => ctx.resolve_for_write(typed)?,
        None => current_id(ctx)?,
    };
    let _lock = (!dry_run).then(|| ctx.lock(&cid)).transpose()?;
    let change = ctx.load(&cid)?;
    let look = format!("stw change show {cid}");
    super::require_open(&change)?;
    let admin = match ctx.worktree_state(&change) {
        Worktree::Ok { admin, .. } => admin,
        state => {
            let code = match state {
                Worktree::Foreign => "worktree-foreign",
                _ => "worktree-missing",
            };
            return Err(Refusal::new(
                code,
                format!(
                    "worktree of {cid}: {}; its reflog is the evidence",
                    state.label()
                ),
                look,
            ));
        }
    };
    let (mut next, healed) = edges::repair(ctx, &change, &edges::reflog(&admin))?;
    let _repo = (!dry_run).then(|| ctx.repo_lock()).transpose()?;
    // Independent rewrite evidence can still heal an edge when there is
    // no safe choice of parent. Leave the link alone and name the problem.
    let mut unlinked = None;
    let relinked = match super::follows::repair_link(ctx, &mut next) {
        Ok(done) => done,
        Err(e) if !healed.is_empty() && matches!(e.code, "ambiguous-base" | "unknown-base") => {
            unlinked = Some(e);
            false
        }
        Err(e) => return Err(e),
    };
    let unchanged = healed.is_empty() && !relinked;
    let before = heads_text(ctx, &change);
    let after = heads_text(ctx, &next);
    let mut report = Report::new(match (unchanged, dry_run) {
        (true, _) => "unchanged",
        (false, true) => "planned",
        (false, false) => "done",
    });
    let mut stored = change.clone();
    if !unchanged && !dry_run {
        let meta = ctx.write_record(&next.meta)?;
        ctx.update_refs_for(
            &[(format!("{LIVE}{cid}/meta"), change.meta_oid, Some(meta))],
            "change repair",
        )?;
        stored = next.clone();
        stored.meta_oid = Some(meta);
        report.writes = vec!["local-ref"];
    }
    report.field(
        "edges",
        json!(healed.iter().map(edge_json).collect::<Vec<_>>()),
    );
    report.field("work_heads_before", json!(before));
    report.field("work_heads_after", json!(after));
    report.text = if healed.is_empty() {
        format!("{cid}: no edge changes\n")
    } else {
        let mut text = format!(
            "{} {cid}: {} edge(s) replace their old head\n",
            if dry_run { "would repair" } else { "repaired" },
            healed.len()
        );
        for h in &healed {
            let _ = writeln!(
                text,
                "  {} -> {} ({}): supersedes false -> true, evidence: {}",
                short(&h.old.to_string()),
                short(&h.new.to_string()),
                h.kind,
                h.evidence
            );
        }
        let _ = writeln!(text, "work heads: {} -> {}", before.len(), after.len());
        text.push_str(if dry_run {
            "nothing was written\n"
        } else {
            "undo: none (the edges only say what they proved)\n"
        });
        text
    };
    if let Some(e) = unlinked {
        let _ = writeln!(report.text, "{}", e.message);
        report.field("link_refusal", json!({"code":e.code,"message":e.message}));
        report.next(e.next, "name the target explicitly");
    }
    if relinked {
        let link = super::follows::json(ctx, &next);
        if healed.is_empty() {
            report.text.clear();
        }
        let _ = writeln!(
            report.text,
            "{} {cid}: follows {}",
            if dry_run { "would repair" } else { "repaired" },
            link["value"].as_str().unwrap_or_default()
        );
        report.field("follows", link);
    }
    if after.len() > 1 {
        let _ = writeln!(
            report.text,
            "{} work heads stay: {}; discard a stray one with: stw change repair {cid} --discard-head SHA --dry-run",
            after.len(),
            after
                .iter()
                .map(|h| h[..h.len().min(12)].to_string())
                .collect::<Vec<_>>()
                .join(" and ")
        );
    }
    if !healed.is_empty() {
        report.next(
            format!("stw change land {cid} --dry-run"),
            "check the landing",
        );
    }
    report.next(look, "the change and its history");
    report.field("change", describe(ctx, &stored)?);
    Ok(report)
}

/// The owner of the work according to the claim is the one who may discard; a change nobody claims is free.
pub(super) fn require_owner(ctx: &Ctx, cid: &str, action: &str) -> Result<()> {
    let Some(owner) = claim::work_owner_of(ctx, cid) else {
        return Ok(());
    };
    let caller = claim::claim_agent(None).map_err(|e| Refusal::failed(e.to_string()))?;
    if caller == owner {
        return Ok(());
    }
    Err(Refusal::new(
        "claimed-by-other",
        format!("only the owner {owner} of {cid} {action}; you are {caller}"),
        format!("stw claim --steal {cid}"),
    ))
}

/// `repair --discard-head SHA`: one stray work head is no work of the change any more. The commits that only it holds
/// are named, stay below `pred/` of the change and in a backup ref, and can be picked again.
pub fn discard(ctx: &Ctx, typed: Option<&str>, typed_head: &str, dry_run: bool) -> Result<Report> {
    let cid = match typed {
        Some(typed) => ctx.resolve_for_write(typed)?,
        None => current_id(ctx)?,
    };
    let _lock = (!dry_run).then(|| ctx.lock(&cid)).transpose()?;
    let change = ctx.load(&cid)?;
    let look = format!("stw change show {cid}");
    super::require_open(&change)?;
    require_owner(ctx, &cid, "discards a work head")?;
    let refuse = |code, message: String| Refusal::new(code, message, look.clone());
    let place = close::place(ctx, &change)?;
    let Some((ws, admin)) = place.here() else {
        return Err(refuse("worktree-missing", format!("{cid} has no worktree")));
    };
    let update = close::unsaved(ctx, &change, &place)?;
    if update.change.head != change.head {
        return Err(Refusal::new(
            "unsaved",
            format!("the worktree of {cid} is not at the saved head"),
            format!("stw change save {cid}"),
        ));
    }
    let tips = work_heads(ctx, &update.change)?;
    let list = tips
        .iter()
        .map(|t| t.to_string()[..12].to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let wanted = typed_head.to_ascii_lowercase();
    let found: Vec<ObjectId> = tips
        .iter()
        .copied()
        .filter(|t| wanted.len() >= 4 && t.to_string().starts_with(&wanted))
        .collect();
    let [gone] = found[..] else {
        return Err(refuse(
            "not-a-work-head",
            format!("{typed_head:?} does not name one work head of {cid} (work heads: {list})"),
        ));
    };
    let others: Vec<ObjectId> = tips.iter().copied().filter(|t| *t != gone).collect();
    if others.is_empty() {
        return Err(refuse(
            "one-work-head",
            format!("{cid} has one work head; there is nothing stray to discard"),
        ));
    }
    // the saved head goes: the one that stays takes its place, in the record and in the worktree
    let moves = gone == change.head;
    let keep = match (moves, &others[..]) {
        (false, _) => change.head,
        (true, [only]) => *only,
        (true, _) => {
            return Err(refuse(
                "several-work-heads",
                format!(
                    "{cid} has more than two work heads; discard one that is not the saved head first"
                ),
            ));
        }
    };
    if moves {
        if let Some(marker) = close::OPERATION_MARKERS
            .iter()
            .find(|m| admin.join(m).exists())
        {
            return Err(refuse(
                "operation-in-progress",
                format!(
                    "{marker} is present in {}; finish or abort it",
                    ws.display()
                ),
            ));
        }
        let state = crate::status::changes(&crate::repo::open(ws)?, false)?;
        if state.staged + state.unstaged + state.conflicts > 0 {
            return Err(refuse(
                "uncommitted-work",
                format!(
                    "{} holds uncommitted work; commit or remove it first",
                    ws.display()
                ),
            ));
        }
        let blocked = land::ignored_in_the_way(ctx, ws, gone, keep)?;
        if !blocked.is_empty() {
            return Err(refuse(
                "ignored-in-the-way",
                format!(
                    "the move to the kept head would overwrite ignored files of the worktree: {}; move them away first",
                    blocked.join(", ")
                ),
            ));
        }
    }
    // `ctx.repo` is the worktree of the caller: the main line is that of the main work tree
    let head_of_main = crate::repo::open(&ctx.main)?
        .head_id()
        .ok()
        .map(|id| id.detach());
    let mut lost = Vec::new();
    'commits: for commit in range_commits(&ctx.repo, gone, change.base()?)? {
        for other in others.iter().chain([&keep]).chain(head_of_main.iter()) {
            if commit == *other || is_ancestor(&ctx.repo, commit, *other)? {
                continue 'commits;
            }
        }
        let subject = ctx
            .repo
            .find_commit(commit)?
            .message_raw_sloppy()
            .split(|b| *b == b'\n')
            .next()
            .map(|line| mask_bytes(line, 100))
            .unwrap_or_default();
        lost.push((commit, subject));
    }
    let mut report = Report::new(if dry_run { "planned" } else { "done" });
    let mut text = format!(
        "{} {} commit(s) of work head {} from {cid}:\n",
        if dry_run {
            "would discard"
        } else {
            "discarded"
        },
        lost.len(),
        short(&gone.to_string())
    );
    for (commit, subject) in &lost {
        let _ = writeln!(text, "  {}  {subject}", short(&commit.to_string()));
    }
    let _ = writeln!(text, "kept head: {}", short(&keep.to_string()));
    if moves {
        let _ = writeln!(
            text,
            "the worktree {} to the kept head",
            if dry_run { "would move" } else { "moved" }
        );
    }
    // the recorded base may be that of the discarded head: the head that stayed can stand on another one, also on a
    // later one. As after a save, it stays when moving it could take work out of the change, and a base that stays
    // below the parent of the first own commit is named.
    let base = update.change.base()?;
    let (mut moved_base, mut warning) = (None, None);
    if let Some(own) = trailer::own_base(ctx, &cid, keep)?.filter(|own| *own != base) {
        let on_head = is_ancestor(&ctx.repo, base, keep)?;
        let older = is_ancestor(&ctx.repo, base, own)?;
        let held = trailer::drops_work(ctx, &cid, base, own, on_head)?;
        if moves && (!on_head || older) && !held {
            moved_base = Some(own);
        } else if on_head && older {
            warning = Some(super::save::older_base_warning(&cid, base, own, held));
        }
    }
    let mut stored = change.clone();
    let mut backup = None;
    if dry_run {
        text.push_str("nothing was written\n");
    } else {
        let reference = crate::absorb_apply::snapshot(&ctx.repo, gone)
            .map_err(|f| Refusal::failed(format!("{}; nothing was discarded", f.message)))?;
        if moves {
            let target = Hex40::parse(&keep.to_string())
                .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
            git_runner::shared()
                // The status check above respects submodule ignore settings. Keep the
                // moved checkout in place while refreshing ordinary tracked files.
                .run(ws, Op::ResetKeep { target })
                .map_err(|e| {
                    Refusal::failed(format!(
                        "the worktree was not moved, nothing was discarded: {e}"
                    ))
                })?;
        }
        let mut next = update.change.clone();
        let mut preds = update.preds.clone();
        preds.push((edges::next_pred(&next), gone));
        if moves {
            // `to`: the saved sequence goes on from the head that stayed
            next.add_fact(
                "discarded",
                json!({"v": gone.to_string(), "to": keep.to_string()}),
            );
            if let Some(own) = moved_base {
                next.add_fact("base", json!({"v": own.to_string(), "why": "discard"}));
            }
        } else {
            next.add_fact("discarded", json!({"v": gone.to_string()}));
        }
        next.head = keep;
        stored = write_update(
            ctx,
            &change,
            &edges::Update {
                change: next,
                kind: None,
                preds,
                changed: true,
                held: None,
            },
        )
        .map_err(|mut refusal| {
            if moves {
                // the record still names the old head, and `save` would refuse the one the worktree is at
                refusal.message = format!(
                    "{}; the worktree is already at the kept head: run `git reset --keep {}` in it, then repeat",
                    refusal.message, change.head
                );
            }
            refusal
        })?;
        report.writes = if moves {
            vec!["local-ref", "worktree-head", "file"]
        } else {
            vec!["local-ref", "file"]
        };
        let _ = writeln!(text, "backup: {reference}");
        if let Some((oldest, _)) = lost.last() {
            let _ = writeln!(
                text,
                "way back: in the worktree: git cherry-pick {}^..{gone} && stw change save {cid}",
                short(&oldest.to_string())
            );
        }
        backup = Some(reference);
    }
    if let Some((_, warned)) = &warning {
        let _ = writeln!(text, "warning: {warned}");
    }
    report.field(
        "warnings",
        json!(warning
            .iter()
            .map(|(doc, _)| doc.clone())
            .collect::<Vec<_>>()),
    );
    report.text = text;
    report.field(
        "discarded",
        json!(lost
            .iter()
            .map(|(c, s)| json!({"commit": c.to_string(), "subject": s}))
            .collect::<Vec<_>>()),
    );
    report.field("previous_head", json!(change.head.to_string()));
    report.field("kept_head", json!(keep.to_string()));
    report.field("backup_ref", json!(backup));
    report.next(look, "the change and its history");
    report.field("change", describe(ctx, &stored)?);
    Ok(report)
}

fn edge_json(h: &Healed) -> Value {
    json!({"old": h.old.to_string(), "new": h.new.to_string(), "kind": h.kind,
           "supersedes_before": false, "supersedes_after": true, "evidence": h.evidence})
}
