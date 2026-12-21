//! `stw change repair`: the edges that `save` stored as "does not replace the old head" are judged again
//! with the rules of today. A rewrite that `save` did not recognise then (a rebase with conflicts, a commit
//! after it) left the old head as a second work head for good; no earlier edge is looked at again by `save`.
//! The command takes no claim of a person: only an edge that the record, the commits and the reflog of the
//! worktree prove to be a replacement turns to `supersedes: true`.
use std::fmt::Write as _;

use gix::ObjectId;
use serde_json::{Value, json};

use super::edges::{self, Healed};
use super::proof::work_heads;
use super::store::{Change, Ctx, LIVE, Worktree};
use super::{Refusal, Report, Result, current_id, describe};
use crate::output::short;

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
    let (next, healed) = edges::repair(ctx, &change, &edges::reflog(&admin))?;
    let before = heads_text(ctx, &change);
    let after = heads_text(ctx, &next);
    let mut report = Report::new(match (healed.is_empty(), dry_run) {
        (true, _) => "unchanged",
        (false, true) => "planned",
        (false, false) => "done",
    });
    let mut stored = change.clone();
    if !healed.is_empty() && !dry_run {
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

fn edge_json(h: &Healed) -> Value {
    json!({"old": h.old.to_string(), "new": h.new.to_string(), "kind": h.kind,
           "supersedes_before": false, "supersedes_after": true, "evidence": h.evidence})
}
