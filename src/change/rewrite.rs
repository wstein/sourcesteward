//! `stw change rewrite reword`: a new message for one commit of an open Change.
//!
//! Only the message of that commit changes; it and the commits above it are written again with their trees and
//! authors, so nothing can conflict and neither index nor files are touched. The detached HEAD moves after a backup ref,
//! inside a journal record, and `change save` records the new head (`stw undo` takes both back with the save). A CLEAR is
//! carried by the message-only proof of `review carry --msg-only`.
use std::collections::BTreeSet;

use gix::ObjectId;
use serde_json::{json, Value};

use super::view::printable;
use super::{
    absorb, local_review, require_open, require_readable_refs, save, stamp, stand, trailer, Ctx,
    Refusal, Report, Result,
};
use crate::journal::{self, kill_point};
use crate::oplog::write::{log_ref_update, RefUpdate};
use crate::output::short;

/// The reflog text of the move; `absorb:` as in `stamp`, so that the old head is replaced and is no work of its own.
const MESSAGE: &str = "absorb: reword a commit of the change";

pub(super) struct Request {
    pub commit: String,
    pub message: String,
    pub apply: bool,
    pub plan_sum: Option<String>,
}

struct Plan {
    cid: String,
    path: std::path::PathBuf,
    head: ObjectId,
    target: ObjectId,
    /// The target and the commits above it, oldest first.
    chain: Vec<ObjectId>,
    old_message: Vec<u8>,
    new_message: Vec<u8>,
    dropped: Vec<String>,
    published: Option<String>,
    /// Signed commits of the chain whose new ones will not be, because Git is not set to sign.
    signed: usize,
    sum: String,
}

/// `Token: value`, the form of a trailer line.
fn is_trailer(line: &str) -> bool {
    line.split_once(": ").is_some_and(|(token, _)| {
        !token.is_empty() && token.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
    })
}

/// The trailers of the last paragraph of `old` that `new` has nowhere; `Stw-Id` is added again, never dropped.
fn dropped_trailers(old: &str, new: &str) -> Vec<String> {
    let old = old.trim_end();
    let Some((_, last)) = old.rsplit_once("\n\n") else {
        return Vec::new();
    };
    let kept: BTreeSet<&str> = new.lines().collect();
    last.lines()
        .filter(|line| is_trailer(line) && !line.starts_with("Stw-Id:") && !kept.contains(line))
        .map(str::to_string)
        .collect()
}

fn says_nothing(message: &str) -> bool {
    message
        .lines()
        .all(|line| line.trim().is_empty() || line.starts_with("Stw-Id:"))
}

/// The text as `git stripspace` leaves it: no blank lines at its start or end, none twice in a row and no white space
/// at the end of a line. Blank lines above the subject would hide the trailer from Git.
fn stripspace(text: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for line in text.split('\n').map(str::trim_ascii_end) {
        if !line.is_empty() || out.last().is_some_and(|last| !last.is_empty()) {
            out.push(line);
        }
    }
    out.join("\n").trim_end_matches('\n').to_string()
}

/// The Change of the commit: the one its `Stw-Id` names, else the one of this worktree.
fn change_of(ctx: &Ctx, message: &[u8]) -> Result<String> {
    let named = String::from_utf8_lossy(message)
        .lines()
        .rev()
        .find_map(|line| line.strip_prefix("Stw-Id: ").map(str::to_string));
    if let Some(cid) = named {
        // A closed Change is found too, to be refused as closed. A listing can miss a
        // record during a ref replacement, so read the whole id by its own name.
        for namespace in [super::store::LIVE, super::store::CLOSED] {
            if let Some((id, _)) = ctx.whole_id(namespace, &cid, "/meta")? {
                return Ok(id);
            }
        }
    }
    save::current_id(ctx)
}

/// The commits from `target` up to `head` along single parents, oldest first.
fn chain(
    ctx: &Ctx,
    base: ObjectId,
    head: ObjectId,
    target: ObjectId,
) -> Result<Option<Vec<ObjectId>>> {
    let mut out = Vec::new();
    let mut at = head;
    while at != base {
        let commit = ctx.repo.find_commit(at)?;
        let mut parents = commit.parent_ids();
        let (Some(parent), None) = (parents.next(), parents.next()) else {
            return Err(Refusal::new(
                "change-has-merge",
                format!("commit {at} is a merge or has no parent; reword rewrites a line of commits only"),
                "git log --graph",
            ));
        };
        out.push(at);
        if at == target {
            out.reverse();
            return Ok(Some(out));
        }
        at = parent.detach();
    }
    Ok(None)
}

fn make(ctx: &Ctx, request: &Request, cid: String, target: ObjectId) -> Result<Plan> {
    let change = ctx.load(&cid)?;
    require_open(&change)?;
    super::meta::require_not_postponed(&change)?;
    let look = format!("stw change show {cid}");
    // only the holder moves the HEAD, and only in the worktree of the Change, as `undo` and `repair` have it
    let admin = trailer::worktree(ctx, &cid)?;
    super::repair::require_owner(ctx, &cid, "rewords its commits")?;
    // `change resolve` finds a conflict by its commit: a new id would leave only `stw undo`
    if !super::conflict_gate::pending(ctx, &change)?.is_empty() {
        return Err(Refusal::new(
            "conflicted",
            format!("{cid} has an open conflict: resolve it with `stw change resolve {cid}`, then reword"),
            format!("stw change resolve {cid}"),
        ));
    }
    let path = ctx.top.clone();
    let head = trailer::detached_head(ctx, &admin)?;
    if change.moved_outside() || head != change.head {
        return Err(Refusal::new(
            "unsaved-commits",
            format!(
                "the worktree of {cid} is at {}, its saved head is {}; save first, so that one undo takes the reword back",
                short(&head.to_string()),
                short(&change.head.to_string())
            ),
            format!("stw change save {cid}"),
        ));
    }
    let base = change.base()?;
    if trailer::landed(ctx, target)? {
        return Err(Refusal::new(
            "commit-landed",
            format!(
                "{target} is on a default branch or landed: a landed commit is never rewritten"
            ),
            look,
        ));
    }
    let outside = || {
        Refusal::new(
            "commit-not-in-change",
            format!(
                "{target} is no commit of change {cid} between its base {base} and its head {head}"
            ),
            look.clone(),
        )
    };
    let chain = chain(ctx, base, head, target)?.ok_or_else(outside)?;
    // `save` gave every commit of the Change its Stw-Id line; a commit without it is other work that the line holds.
    // The reflog does not know the commits that stw wrote itself, so it says nothing here.
    if !trailer::names_only(ctx, &cid, target)? {
        return Err(outside());
    }
    // every commit above it gets a new id too
    for &above in &chain {
        if !trailer::names_only(ctx, &cid, above)? {
            return Err(Refusal::new(
                "commit-not-in-change",
                format!(
                    "commit {above} above {target} has no Stw-Id: {cid} of its own: it is other work and is not rewritten"
                ),
                look,
            ));
        }
    }
    let old_message = ctx.repo.find_commit(target)?.message_raw()?.to_vec();
    let given = stripspace(&request.message);
    if says_nothing(&given) {
        return Err(Refusal::new(
            "empty-message",
            "the new message says nothing; nothing was written",
            "stw change rewrite reword --help",
        ));
    }
    let mut new_message = trailer::prepared_message(ctx, &cid, given.as_bytes())?;
    new_message.push(b'\n');
    if new_message == old_message {
        return Err(Refusal::new(
            "nothing-to-reword",
            format!("{target} has this message already"),
            look,
        ));
    }
    let new_text = String::from_utf8_lossy(&new_message);
    let dropped = dropped_trailers(&String::from_utf8_lossy(&old_message), &new_text);
    let sum = crate::sha256::hex(
        json!({"change": cid, "base": base.to_string(), "head": head.to_string(),
               "commit": target.to_string(), "message": new_text})
        .to_string()
        .as_bytes(),
    );
    let published = stand::published_note(&change, None);
    let mut signed = 0;
    // with signing on, `apply` signs every commit it writes again and no signature is lost
    let signs = crate::commit_write::Signer::load(&ctx.repo)?.on();
    for &oid in chain.iter().filter(|_| !signs) {
        let commit = ctx.repo.find_commit(oid)?;
        if commit
            .decode()?
            .extra_headers
            .iter()
            .any(|h| h.0.starts_with(b"gpgsig"))
        {
            signed += 1;
        }
    }
    Ok(Plan {
        published,
        signed,
        cid,
        path,
        head,
        target,
        chain,
        old_message,
        new_message,
        dropped,
        sum,
    })
}

pub(super) fn run(ctx: &Ctx, request: Request) -> Result<Report> {
    require_readable_refs(ctx, &crate::ref_health::MAIN_LINES)?;
    let target = ctx
        .repo
        .rev_parse_single(request.commit.as_str())
        .ok()
        .and_then(|id| id.object().ok()?.peel_to_commit().ok())
        .map(|commit| commit.id)
        .ok_or_else(|| {
            Refusal::new(
                "missing-rev",
                format!("{} names no commit", printable(&request.commit)),
                "git log --oneline",
            )
        })?;
    let cid = change_of(ctx, ctx.repo.find_commit(target)?.message_raw()?)?;
    local_review::protect_clear(ctx, &ctx.load(&cid)?, "rewrite reword")?;
    let lock = request.apply.then(|| ctx.lock(&cid)).transpose()?;
    let plan = make(ctx, &request, cid, target)?;
    if !request.apply {
        return Ok(planned(&plan, request.message.trim_end_matches('\n')));
    }
    let Some(sum) = request.plan_sum.as_deref() else {
        return Err(Refusal::new(
            "plan-sum-required",
            "--apply requires --plan-sum of the plan just printed; nothing was written",
            "stw change rewrite reword --help",
        ));
    };
    if sum != plan.sum {
        return Err(Refusal::new(
            "plan-sum-mismatch",
            "the plan is not the one of --plan-sum (the head, the commit or the message differs); nothing was written",
            "stw change rewrite reword --help",
        ));
    }
    // from here to the carry nothing stops half way: an interrupt is ignored, by git children too
    let _held = crate::signals::hold();
    let (new_head, rewritten, backup_ref) = move_to_new(ctx, &plan)?;
    drop(lock);
    let cid = &plan.cid;
    let (_, operation) = save::save_reporting(ctx, Some(cid), Some(&plan.head.to_string()), None, false)
        .map_err(|mut refusal| {
            refusal.message = format!(
                "HEAD is at the reworded {new_head}, but it is not saved ({}); `stw change save {cid}` saves it, \
                 `stw undo` in the worktree takes it back (backup {backup_ref})",
                refusal.message
            );
            refusal
        })?;
    let carry = local_review::carry_after_reword(ctx, cid);
    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree-head", "file"];
    report.field("change", json!(cid));
    report.field("commit", json!(plan.target.to_string()));
    report.field("previous_head", json!(plan.head.to_string()));
    report.field("new_head", json!(new_head.to_string()));
    report.field("rewritten", stamp::field(&rewritten));
    report.field("backup_ref", json!(backup_ref));
    report.field("operation", json!(operation));
    report.text = format!(
        "reworded {} of {cid}: {} -> {} (saved)\nbackup {backup_ref} holds the head before\n",
        short(&plan.target.to_string()),
        short(&plan.head.to_string()),
        short(&new_head.to_string())
    );
    if let Some(op) = &operation {
        report.text.push_str(&format!(
            "undo: stw undo {op} (in {})\n",
            plan.path.display()
        ));
    }
    if let Some(row) = carry {
        report.text.push_str(&if row["carried"] == true {
            format!(
                "review: CLEAR carried over the new message (reviewer {})\n",
                printable(row["reviewer"].as_str().unwrap_or_default())
            )
        } else {
            format!(
                "review: not carried ({})\n",
                printable(row["reason"].as_str().unwrap_or_default())
            )
        });
        report.field("carry", row);
    }
    if let Some(note) = stand::published_note(&ctx.load(cid)?, Some(new_head)) {
        report.text.push_str(&format!("note: {note}\n"));
        report.field("published_differs", json!(note));
    }
    report.next(
        format!("stw change show {cid}"),
        "the change and its history",
    );
    Ok(report)
}

fn quoted_message(text: &[u8]) -> String {
    String::from_utf8_lossy(text)
        .trim_end()
        .split('\n')
        .map(|line| format!("  | {}\n", printable(line)))
        .collect()
}

/// `given` is the message as typed: the command to apply passes it on.
fn planned(plan: &Plan, given: &str) -> Report {
    let mut report = Report::new("planned");
    let new = String::from_utf8_lossy(&plan.new_message);
    report.field("change", json!(plan.cid));
    report.field("commit", json!(plan.target.to_string()));
    report.field(
        "old_message",
        json!(String::from_utf8_lossy(&plan.old_message)),
    );
    report.field("new_message", json!(new));
    report.field(
        "rewrites",
        Value::from(
            plan.chain
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        ),
    );
    report.field("dropped_trailers", json!(plan.dropped));
    report.field("dropped_signatures", json!(plan.signed));
    report.field("plan_sum", json!(plan.sum));
    let ids: Vec<String> = plan
        .chain
        .iter()
        .map(|c| short(&c.to_string()).to_string())
        .collect();
    report.text = format!(
        "would reword commit {} of {}\nold message:\n{}new message:\n{}new commit ids for: {}\n",
        short(&plan.target.to_string()),
        plan.cid,
        quoted_message(&plan.old_message),
        quoted_message(&plan.new_message),
        ids.join(" ")
    );
    for trailer in &plan.dropped {
        report.text.push_str(&format!(
            "warning: removes the trailer {}\n",
            printable(trailer)
        ));
    }
    if plan.signed > 0 {
        report.text.push_str(&format!(
            "warning: {} signed commit(s) are written again without a signature (commit.gpgsign is off)\n",
            plan.signed
        ));
    }
    if let Some(note) = &plan.published {
        report.text.push_str(&format!("note: {note}\n"));
        report.field("published_differs", json!(note));
    }
    report.text.push_str("nothing was written\n");
    report.next(
        format!(
            "stw change rewrite reword {} -m {} --apply --plan-sum {}",
            plan.target,
            absorb::quoted(given),
            plan.sum
        ),
        "reword the commit",
    );
    report
}

/// The new head, (old, new) of every commit written again (oldest first) and the backup ref.
type Moved = (ObjectId, Vec<(ObjectId, ObjectId)>, String);

fn move_to_new(ctx: &Ctx, plan: &Plan) -> Result<Moved> {
    let fail = |message: String| Refusal::failed(message);
    let repo = crate::repo::open_for_commit(&plan.path)
        .map_err(|e| fail(format!("opening the worktree: {e}")))?;
    let mut committer =
        crate::replay::configured_committer(&repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change --help"))?;
    // a head the change had before would be refused by save: a later second makes another commit
    let known: BTreeSet<String> = ctx
        .load(&plan.cid)?
        .facts("edge")
        .flat_map(|e| [e["old"].as_str(), e["new"].as_str()])
        .flatten()
        .map(str::to_string)
        .collect();
    let signer = crate::commit_write::Signer::load(&repo)?;
    // signed before the check: the heads the change had are signed ones
    let (new_head, rewritten) = unused_head(&known, &mut committer, |who| {
        let (head, mut rewritten) = write_chain(ctx, plan, who)?;
        let written: Vec<ObjectId> = rewritten.iter().map(|&(_, new)| new).collect();
        let sealed = signer.seal(&ctx.repo, &written)?;
        let signed = |id: ObjectId| sealed.get(&id).copied().unwrap_or(id);
        for (_, new) in &mut rewritten {
            *new = signed(*new);
        }
        Ok((signed(head), rewritten))
    })?;
    kill_point("rewrite-after-objects");
    // the trees are the same, so index and files stay as they are; the index lock keeps a Git command out meanwhile
    let index = repo.index_path();
    let _index_lock = gix::lock::Marker::acquire_to_hold_resource(
        &index,
        gix::lock::acquire::Fail::Immediately,
        None,
        Default::default(),
    )
    .map_err(|e| fail(format!("could not lock the index: {e}")))?;
    let backup_ref = crate::absorb_apply::snapshot(&repo, plan.head)
        .map_err(|f| fail(format!("{}; nothing was moved", f.message)))?;
    kill_point("rewrite-after-backup");
    let workdir = repo.workdir().unwrap_or(&plan.path).to_path_buf();
    let mut record =
        journal::Journal::begin(&repo, journal::new_id("rewrite"), "rewrite", &workdir, "");
    record.rec.change = plan.cid.clone();
    let entry = record
        .prepare_ref(
            &repo,
            "HEAD",
            Some(plan.head),
            Some(new_head),
            false,
            &crate::output::p2s(&workdir),
        )
        .map_err(|e| fail(format!("journal: {e}; nothing was moved")))?;
    kill_point("rewrite-after-journal");
    if let Err(error) = stamp::move_head(&repo, plan.head, new_head, MESSAGE) {
        let _ = record.finish_ref(&repo, entry, journal::STATE_FAILED, None);
        let _ = record.finish();
        return Err(Refusal::new(
            "worktree-head-moved",
            format!("the worktree HEAD is no longer {} ({error}); nothing was moved, backup {backup_ref} stays", plan.head),
            "git status",
        ));
    }
    kill_point("rewrite-after-head");
    log_ref_update(
        &repo,
        &RefUpdate {
            refname: "HEAD",
            old: Some(plan.head),
            new: Some(new_head),
        },
    );
    if let Err(e) = record
        .finish_ref(&repo, entry, journal::STATE_COMPLETED, Some(new_head))
        .and_then(|()| record.finish())
    {
        eprintln!("warning: the journal record of this reword stays unfinished: {e}");
    }
    kill_point("rewrite-after-record");
    journal::retain(&repo, journal::now_secs());
    Ok((new_head, rewritten, backup_ref))
}

/// The first of the chains that `write` makes whose head is not in `known`: the committer time goes on by a second.
fn unused_head<T>(
    known: &BTreeSet<String>,
    committer: &mut gix::actor::Signature,
    mut write: impl FnMut(&gix::actor::Signature) -> Result<(ObjectId, T)>,
) -> Result<(ObjectId, T)> {
    loop {
        let written = write(committer)?;
        if !known.contains(&written.0.to_string()) {
            return Ok(written);
        }
        committer.time.seconds += 1;
    }
}

/// Writes the target with the new message and the commits above it on top of one another.
fn write_chain(
    ctx: &Ctx,
    plan: &Plan,
    committer: &gix::actor::Signature,
) -> Result<(ObjectId, Vec<(ObjectId, ObjectId)>)> {
    let mut parent = ctx
        .repo
        .find_commit(plan.target)?
        .parent_ids()
        .next()
        .map(gix::Id::detach)
        .ok_or_else(|| Refusal::failed("the commit has no parent"))?;
    let mut rewritten = Vec::new();
    for &old in &plan.chain {
        let commit = ctx.repo.find_commit(old)?;
        let decoded = commit.decode()?;
        let target = old == plan.target;
        let written = gix::objs::Commit {
            tree: decoded.tree(),
            parents: vec![parent].into(),
            author: decoded.author()?.into(),
            committer: committer.clone(),
            // the new text is UTF-8; a signature would not match the rewritten commit
            encoding: (!target)
                .then(|| decoded.encoding.map(ToOwned::to_owned))
                .flatten(),
            message: if target {
                plan.new_message.clone().into()
            } else {
                decoded.message.to_owned()
            },
            extra_headers: vec![],
        };
        parent = ctx
            .repo
            .write_object(&written)
            .map_err(|e| Refusal::failed(format!("writing the rewritten commit: {e}")))?
            .detach();
        rewritten.push((old, parent));
    }
    Ok((parent, rewritten))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_head_the_change_had_before_is_written_a_second_later() {
        let id = |seconds: i64| ObjectId::from_hex(format!("{seconds:040x}").as_bytes()).unwrap();
        let known = BTreeSet::from([id(5).to_string(), id(6).to_string()]);
        let mut committer = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time {
                seconds: 5,
                offset: 0,
            },
        };
        let written = unused_head(&known, &mut committer, |who| Ok((id(who.time.seconds), ())));
        assert_eq!(
            (written.ok().map(|w| w.0), committer.time.seconds),
            (Some(id(7)), 7)
        );
    }

    #[test]
    fn blank_lines_and_white_space_go_as_with_stripspace() {
        assert_eq!(
            stripspace("\n \nsubject \n\n\n\n  indented\n# kept\n\n"),
            "subject\n\n  indented\n# kept"
        );
        assert_eq!(stripspace(" \n\t\n"), "");
    }

    #[test]
    fn only_lines_of_the_last_paragraph_that_are_gone_are_named() {
        let old = "s: not: a trailer\n\nbody: text\n\nRefs-Nit: 1\nStw-Id: X\nsee https: //x\n";
        assert_eq!(dropped_trailers(old, "s\n\nStw-Id: X\n"), ["Refs-Nit: 1"]);
        assert!(dropped_trailers(old, "s\n\nRefs-Nit: 1\n").is_empty());
        assert!(dropped_trailers("subject: only", "x").is_empty());
    }
}
