//! Explicit authoring and review checks for the Stw-Id commit trailer.
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::json;

use super::{
    close, current_id, id, lookup::TRAILER, require_open, Ctx, Refusal, Report, Result, Worktree,
};
use crate::git_runner::{self, Op, WorktreeOp};

const REVIEW_LIMIT: usize = 200;

fn selected_id(ctx: &Ctx, typed: Option<&str>) -> Result<String> {
    typed.map_or_else(|| current_id(ctx), |typed| ctx.resolve(typed))
}

pub(super) fn worktree(ctx: &Ctx, cid: &str) -> Result<PathBuf> {
    let change = ctx.load(cid)?;
    require_open(&change)?;
    if let Worktree::Ok { path, admin } = ctx.worktree_state(&change) {
        if path.canonicalize()? == ctx.top {
            return Ok(admin);
        }
    }
    Err(Refusal::new(
        "change-worktree-required",
        format!("run inside the recorded worktree of change {cid}"),
        format!("stw change show {cid}"),
    ))
}

pub(super) fn detached_head(ctx: &Ctx, admin: &Path) -> Result<ObjectId> {
    if let Some(marker) = close::OPERATION_MARKERS
        .iter()
        .find(|m| admin.join(m).exists())
    {
        return Err(Refusal::new(
            "operation-in-progress",
            format!("finish the Git operation ({marker}) first"),
            "git status",
        ));
    }
    match ctx.head_of(admin)? {
        (Some(head), None) => Ok(head),
        _ => Err(Refusal::new(
            "change-worktree-required",
            "the Change worktree must have a detached commit at HEAD",
            "git status",
        )),
    }
}

fn canonical_line(cid: &str) -> Vec<u8> {
    [TRAILER, cid.as_bytes()].concat()
}

/// The lines that count as the trailer of `cid`: its own, and for an id that ends in `0` the 12-character
/// line that older commits carry (D-20261220-12; the history is not rewritten). New lines are always the long form.
fn accepted_lines(cid: &str) -> Vec<Vec<u8>> {
    std::iter::once(canonical_line(cid))
        .chain(id::legacy_name(cid).map(canonical_line))
        .collect()
}

fn candidates(message: &[u8]) -> impl Iterator<Item = &[u8]> {
    message.split(|b| *b == b'\n').filter(|line| {
        line.trim_ascii_start()
            .get(..TRAILER.len() - 1)
            .is_some_and(|key| key.eq_ignore_ascii_case(&TRAILER[..TRAILER.len() - 1]))
    })
}

fn parse(ctx: &Ctx, message: &[u8]) -> Result<Vec<u8>> {
    Ok(git_runner::shared()
        .run_with_stdin(
            &ctx.top,
            Op::Worktree(WorktreeOp::InterpretChangeTrailers),
            Some(message),
        )?
        .stdout)
}

fn unit_trailer(message: &[u8], lines: &[Vec<u8>]) -> bool {
    let mut found = candidates(message);
    found
        .next()
        .is_some_and(|one| found.next().is_none() && lines.iter().any(|line| line == one))
}

pub(super) fn has_single_canonical_line(message: &[u8], cid: &str) -> bool {
    unit_trailer(message, &accepted_lines(cid))
}

fn trailer_error(cid: &str, description: &str) -> Refusal {
    Refusal::new(
        "invalid-change-trailer",
        format!("{description} must have exactly one canonical Stw-Id: {cid} in its trailer block"),
        "git log -1 --format=%B",
    )
}

pub(super) fn verify(ctx: &Ctx, cid: &str, oid: ObjectId) -> Result<()> {
    let commit = ctx.repo.find_commit(oid)?;
    let raw = commit.message_raw()?;
    let lines = accepted_lines(cid);
    if !unit_trailer(raw, &lines) || !unit_trailer(&parse(ctx, raw)?, &lines) {
        return Err(trailer_error(cid, &format!("commit {oid}")));
    }
    Ok(())
}

/// The message with its one canonical `Stw-Id: <cid>` trailer line, without the final newline. A message that has no
/// trailer line of that key gets one appended; one that has any is accepted only if it is exactly the canonical one.
pub(super) fn prepared_message(ctx: &Ctx, cid: &str, raw: &[u8]) -> Result<Vec<u8>> {
    let line = canonical_line(cid);
    let lines = accepted_lines(cid);
    let parsed = parse(ctx, raw)?;
    let mut prepared = raw.to_vec();
    if candidates(raw).next().is_none() {
        prepared.push(b'\n');
        if parsed.is_empty() {
            prepared.push(b'\n');
        }
        prepared.extend_from_slice(&line);
        if !unit_trailer(&parse(ctx, &prepared)?, &lines) {
            return Err(trailer_error(cid, "commit message"));
        }
    } else if !unit_trailer(raw, &lines) || !unit_trailer(&parsed, &lines) {
        return Err(trailer_error(cid, "commit message"));
    }
    Ok(prepared)
}

/// Has the commit no line of the `Stw-Id` key at all (the only case `save` repairs)?
pub(super) fn lacks_trailer(ctx: &Ctx, oid: ObjectId) -> Result<bool> {
    let commit = ctx.repo.find_commit(oid)?;
    let none = candidates(commit.message_raw()?).next().is_none();
    Ok(none)
}

/// Every line of the `Stw-Id` key is exactly one of this Change's accepted lines (once or repeated, as a squash leaves it) and there is
/// at least one. `false`: none (`lacks_trailer`), or one that names another Change or is malformed.
fn names_only(ctx: &Ctx, cid: &str, oid: ObjectId) -> Result<bool> {
    let commit = ctx.repo.find_commit(oid)?;
    let accepted = accepted_lines(cid);
    let mut lines = candidates(commit.message_raw()?).peekable();
    let any = lines.peek().is_some();
    Ok(any && lines.all(|l| accepted.iter().any(|line| line == l)))
}

/// The commit has `Stw-Id` lines and one of them names another Change or is malformed.
pub(super) fn has_foreign(ctx: &Ctx, cid: &str, oid: ObjectId) -> Result<bool> {
    Ok(!lacks_trailer(ctx, oid)? && !names_only(ctx, cid, oid)?)
}

/// The commits of the Change above `base` up to `head`, oldest first, merges aside. Left out are the commits that are not
/// the Change's: those the main line (`main` or `master`, local or remote-tracking) or the landing target already has, and
/// those of the work of another open Change below `head` (a stacked parent). A branch or a remote-tracking ref that
/// points at a commit of the Change, as `publish` leaves one, does not take the commit out: it still needs its trailer.
/// A base that is older than the work after a rebase would otherwise list the commits of the target as the Change's own.
pub(super) fn own_commits(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    head: ObjectId,
    target: Option<ObjectId>,
) -> Result<Vec<ObjectId>> {
    if !crate::repo::is_ancestor(&ctx.repo, base, head)? {
        return Ok(Vec::new());
    }
    let mut hidden = vec![base];
    hidden.extend(target);
    for name in ["main", "master"] {
        let mut names = vec![format!("refs/heads/{name}")];
        for remote in ctx.repo.remote_names() {
            names.push(format!("refs/remotes/{remote}/{name}"));
        }
        for refname in names {
            hidden.extend(ctx.reference(&refname)?);
        }
    }
    for other in ctx.ids(super::store::LIVE)? {
        if other == cid {
            continue;
        }
        if let Some(tip) = ctx.reference(&format!("{}{other}/head", super::store::LIVE))? {
            if crate::repo::is_ancestor(&ctx.repo, tip, head)? {
                hidden.push(tip);
            }
        }
    }
    let mut out = Vec::new();
    for info in ctx.repo.rev_walk([head]).with_hidden(hidden).all()? {
        let id = info?.id;
        if ctx.repo.find_commit(id)?.parent_ids().count() < 2 {
            out.push(id);
        }
    }
    out.reverse();
    Ok(out)
}

/// `prepare` and `land`: every own commit of the Change up to `tip` has `Stw-Id` lines, and each names this Change.
pub(super) fn require_all(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    tip: ObjectId,
    target: Option<ObjectId>,
) -> Result<()> {
    for oid in own_commits(ctx, cid, base, tip, target)? {
        if lacks_trailer(ctx, oid)? {
            return Err(Refusal::new(
                "missing-change-trailer",
                format!("commit {oid} of change {cid} has no Stw-Id: {cid} trailer; save adds it"),
                format!("stw change save {cid}"),
            ));
        }
        if has_foreign(ctx, cid, oid)? {
            return Err(Refusal::new(
                "foreign-change-trailer",
                format!(
                    "commit {oid} of change {cid} has a Stw-Id line that is not `Stw-Id: {cid}`; \
                     reword the commit with `stw change commit --amend` (the head) or an interactive rebase, then save"
                ),
                "stw change commit --help",
            ));
        }
    }
    Ok(())
}

pub(super) fn commit(ctx: &Ctx, typed: Option<&str>, message: &str, amend: bool) -> Result<Report> {
    let cid = selected_id(ctx, typed)?;
    let _lock = ctx.lock(&cid)?;
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    let admin = worktree(ctx, &cid)?;
    let before = detached_head(ctx, &admin)?;
    if amend {
        require_amendable(ctx, &cid, before)?;
    }
    if amend
        && candidates(ctx.repo.find_commit(before)?.message_raw()?)
            .next()
            .is_some()
    {
        // A head without any Stw-Id line is repaired by the amend; a foreign or malformed one is refused.
        verify(ctx, &cid, before)?;
    }

    let message = message.trim_end_matches('\n');
    if message.trim().is_empty() {
        return Err(Refusal::usage(
            "empty-message",
            "provide a commit subject",
            "stw change commit --help",
        ));
    }
    let mut prepared = prepared_message(ctx, &cid, message.as_bytes())?;
    prepared.push(b'\n');

    require_same_head(ctx, &admin, before)?;
    let result = git_runner::shared().run_with_stdin(
        &ctx.top,
        Op::Worktree(WorktreeOp::CommitChange { amend }),
        Some(&prepared),
    );
    let (after, branch) = ctx.head_of(&admin)?;
    let writes = vec!["worktree-head", "index"];
    if let Err(error) = result {
        let mut failure = Refusal::failed(error.to_string());
        if let Some(after) = after.filter(|after| *after != before) {
            failure.message = format!("HEAD moved to {after}: {}", failure.message);
            failure.writes = writes;
        }
        return Err(failure);
    }
    let head = after.filter(|_| branch.is_none()).ok_or_else(|| {
        let mut failure =
            Refusal::failed("git commit finished but the worktree HEAD is no longer detached");
        failure.writes = writes.clone();
        failure
    })?;
    if let Err(mut failure) = verify(ctx, &cid, head) {
        failure.message = format!("git commit wrote {head}: {}", failure.message);
        failure.writes = writes;
        return Err(failure);
    }
    let mut report = Report::new("done");
    report.writes = writes;
    report.field("id", json!(cid));
    report.field("head", json!(head.to_string()));
    report.text = format!("{head}\n");
    report.next.push((
        format!("stw change save {cid}"),
        "record the new worktree head".into(),
    ));
    Ok(report)
}

/// `--amend` replaces a commit of this Change: above its base, never the base itself or a commit
/// that does not descend from it.
fn require_amendable(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<()> {
    let base = ctx.load(cid)?.base()?;
    let outside = || {
        Refusal::new(
            "amend-outside-change",
            format!("commit {head} is not a commit of change {cid} above its base {base}; amend only your own commits"),
            "stw change commit --help",
        )
    };
    let mut cursor = head;
    for _ in 0..=REVIEW_LIMIT {
        if cursor == base {
            return if cursor == head {
                Err(outside())
            } else {
                Ok(())
            };
        }
        let commit = ctx.repo.find_commit(cursor)?;
        let parent = commit.parent_ids().next().map(gix::Id::detach);
        match parent {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    Err(outside())
}

fn require_same_head(ctx: &Ctx, admin: &Path, expected: ObjectId) -> Result<()> {
    if detached_head(ctx, admin)? != expected {
        return Err(Refusal::new(
            "worktree-head-moved",
            "the worktree HEAD changed during the command",
            "git status",
        ));
    }
    Ok(())
}

pub(super) fn check(ctx: &Ctx, typed: Option<&str>, base: &str) -> Result<Report> {
    let cid = selected_id(ctx, typed)?;
    let admin = worktree(ctx, &cid)?;
    let head = detached_head(ctx, &admin)?;
    let invalid_range =
        || {
            Refusal::new(
        "invalid-review-range",
        format!("the review base must precede HEAD in a linear range of 1–{REVIEW_LIMIT} commits"),
        "stw change check --help",
    )
        };
    let base_oid = ObjectId::from_hex(base.as_bytes())
        .ok()
        .filter(|oid| *oid == base)
        .ok_or_else(invalid_range)?;
    ctx.repo
        .find_commit(base_oid)
        .map_err(|_| invalid_range())?;

    let mut cursor = head;
    let mut commits = Vec::new();
    while cursor != base_oid {
        if commits.len() == REVIEW_LIMIT {
            return Err(invalid_range());
        }
        let commit = ctx.repo.find_commit(cursor).map_err(|_| invalid_range())?;
        let mut parents = commit.parent_ids();
        let parent = parents.next().ok_or_else(invalid_range)?;
        if parents.next().is_some() {
            return Err(invalid_range());
        }
        commits.push(cursor);
        cursor = parent.detach();
    }
    if commits.is_empty() {
        return Err(invalid_range());
    }
    for oid in &commits {
        verify(ctx, &cid, *oid)?;
    }
    require_same_head(ctx, &admin, head)?;

    let mut report = Report::new("shown");
    report.field("id", json!(cid));
    report.field("base", json!(base));
    report.field("head", json!(head.to_string()));
    report.field("commits", json!(commits.len()));
    report.text = format!("{head}\n");
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_commit_of_an_old_change_keeps_its_12_character_trailer() {
        let old = b"s\n\nStw-Id: K7M39QW2X4TB\n";
        let new = b"s\n\nStw-Id: K7M39QW2X4TB0\n";
        assert!(has_single_canonical_line(old, "K7M39QW2X4TB0"));
        assert!(has_single_canonical_line(new, "K7M39QW2X4TB0"));
        // the old form belongs to the id that ends in `0` only, and two lines are never one trailer
        assert!(!has_single_canonical_line(old, "K7M39QW2X4TB1"));
        assert!(!has_single_canonical_line(
            b"s\n\nStw-Id: K7M39QW2X4TB\nStw-Id: K7M39QW2X4TB0\n",
            "K7M39QW2X4TB0"
        ));
        // new lines are written in the long form only
        assert_eq!(canonical_line("K7M39QW2X4TB0"), b"Stw-Id: K7M39QW2X4TB0");
    }
}
