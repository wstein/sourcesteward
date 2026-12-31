//! Explicit authoring and review checks for the Stw-Id commit trailer.
mod index;
use index::CommitIndex;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::json;

use super::{
    close, current_id, defaults,
    lookup::{self, TRAILER},
    printable, require_open, shortid, Ctx, Refusal, Report, Result, Worktree,
};
use crate::git_runner::{self, Op, WorktreeOp};

const REVIEW_LIMIT: usize = 200;

fn selected_id(ctx: &Ctx, typed: Option<&str>, access: shortid::Access) -> Result<String> {
    typed.map_or_else(|| current_id(ctx), |typed| ctx.resolve_for(typed, access))
}

pub(super) fn worktree(ctx: &Ctx, cid: &str) -> Result<PathBuf> {
    let change = ctx.load(cid)?;
    require_open(&change)?;
    super::resolve::require_closed(ctx, &change)?;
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

/// Refuse while the git dir `admin` of a worktree holds a merge, a rebase or another Git operation.
pub(super) fn no_git_operation(admin: &Path) -> Result<()> {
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
    Ok(())
}

pub(super) fn detached_head(ctx: &Ctx, admin: &Path) -> Result<ObjectId> {
    no_git_operation(admin)?;
    match ctx.head_of(admin)? {
        (Some(head), None) => Ok(head),
        _ => Err(Refusal::new(
            "change-worktree-required",
            "the Change worktree must have a detached commit at HEAD",
            "git status",
        )),
    }
}

pub(super) fn canonical_line(cid: &str) -> Vec<u8> {
    [TRAILER, cid.as_bytes()].concat()
}

fn candidates(message: &[u8]) -> impl Iterator<Item = &[u8]> {
    message.split(|b| *b == b'\n').filter(|line| {
        line.trim_ascii_start()
            .get(..TRAILER.len() - 1)
            .is_some_and(|key| key.eq_ignore_ascii_case(&TRAILER[..TRAILER.len() - 1]))
    })
}

/// The distinct lines of the `Stw-Id` key in a message.
pub(super) fn key_lines(message: &[u8]) -> BTreeSet<&[u8]> {
    candidates(message).collect()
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

fn unit_trailer(message: &[u8], line: &[u8]) -> bool {
    candidates(message).eq([line])
}

pub(super) fn has_single_canonical_line(message: &[u8], cid: &str) -> bool {
    unit_trailer(message, &canonical_line(cid))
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
    let line = canonical_line(cid);
    if !unit_trailer(raw, &line) || !unit_trailer(&parse(ctx, raw)?, &line) {
        return Err(trailer_error(cid, &format!("commit {oid}")));
    }
    Ok(())
}

/// The message with its one canonical `Stw-Id: <cid>` trailer line, without the final newline. A message that has no
/// trailer line of that key gets one appended; one that has any is accepted only if it is exactly the canonical one.
pub(super) fn prepared_message(ctx: &Ctx, cid: &str, raw: &[u8]) -> Result<Vec<u8>> {
    let line = canonical_line(cid);
    let parsed = parse(ctx, raw)?;
    let mut prepared = raw.to_vec();
    if candidates(raw).next().is_none() {
        prepared.push(b'\n');
        if parsed.is_empty() {
            prepared.push(b'\n');
        }
        prepared.extend_from_slice(&line);
        if !unit_trailer(&parse(ctx, &prepared)?, &line) {
            return Err(trailer_error(cid, "commit message"));
        }
    } else if !unit_trailer(raw, &line) || !unit_trailer(&parsed, &line) {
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

/// Every line of the `Stw-Id` key is exactly this Change's line (once or repeated, as a squash leaves it) and there is
/// at least one. `false`: none (`lacks_trailer`), or one that names another Change or is malformed.
pub(super) fn names_only(ctx: &Ctx, cid: &str, oid: ObjectId) -> Result<bool> {
    let commit = ctx.repo.find_commit(oid)?;
    let line = canonical_line(cid);
    let mut lines = candidates(commit.message_raw()?).peekable();
    let any = lines.peek().is_some();
    Ok(any && lines.all(|l| l == line))
}

/// The commit has `Stw-Id` lines and one of them names another Change or is malformed.
pub(super) fn has_foreign(ctx: &Ctx, cid: &str, oid: ObjectId) -> Result<bool> {
    Ok(!lacks_trailer(ctx, oid)? && !names_only(ctx, cid, oid)?)
}

/// The main line hides its commits. A local `master` is the fallback when `main` is missing.
/// Each remote-tracking main or master also protects its commits. A commit
/// below one of the other tips is outside too, unless this worktree made it (`edges::made_here`: a branch of the
/// owner or the one `publish` leaves points at the Change's own commit).
struct Held {
    main: Vec<ObjectId>,
    side: Vec<ObjectId>,
    made: BTreeSet<ObjectId>,
}

impl Held {
    fn read(ctx: &Ctx, cid: &str) -> Result<Held> {
        let mut main = Vec::new();
        let mut side = Vec::new();
        let has_main = ctx.reference("refs/heads/main")?.is_some();
        for prefix in ["refs/heads/", "refs/remotes/"] {
            for found in ctx.repo.references()?.prefixed(prefix)? {
                let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
                let name = found.name().as_bstr().to_string();
                let Ok(id) = found.peel_to_id() else {
                    continue;
                };
                let short = match name.strip_prefix("refs/remotes/") {
                    Some(rest) => rest.split_once('/').map_or("", |(_, branch)| branch),
                    None => name.strip_prefix("refs/heads/").unwrap_or(""),
                };
                // With a local main, a second local branch named master is a
                // side branch. Tracking refs still protect published work.
                if short == "main"
                    || (short == "master" && !(has_main && name == "refs/heads/master"))
                {
                    main.push(id.detach());
                } else {
                    side.push(id.detach());
                }
            }
        }
        let mut made = BTreeSet::new();
        if let Ok(change) = ctx.load(cid) {
            if let Worktree::Ok { admin, .. } = ctx.worktree_state(&change) {
                made = super::edges::made_here(&ctx.repo, &admin);
            }
            // what the record lists with this Change's line stays its own when the reflog has expired; an older
            // base can make the record list work of others, which has no such line
            let mut memo = lookup::WalkMemo::default();
            for commit in lookup::walked(ctx, &change, &mut memo).unwrap_or_default() {
                if names_only(ctx, cid, commit)? {
                    made.insert(commit);
                }
            }
        }
        Ok(Held { main, side, made })
    }

    /// A commit of a side branch that this worktree did not make.
    fn outside(&self, ctx: &Ctx, commit: ObjectId) -> Result<bool> {
        if self.made.contains(&commit) {
            return Ok(false);
        }
        for tip in &self.side {
            if crate::repo::is_ancestor(&ctx.repo, commit, *tip)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}

/// The commits of the Change above `base` up to `head`, oldest first, merges aside. Left out are the commits that are not
/// the Change's: those `main` or `master` (local or remote-tracking) or the landing target already has; those of a
/// side branch (`develop`, a colleague's topic) that this worktree did not make (`Held`); and those of the work of
/// another open Change below `head` (a stacked parent with work). A branch that points at a commit this worktree made, as
/// `publish` or the owner leaves one, does not take the commit out: it still needs its trailer.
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
    let held = Held::read(ctx, cid)?;
    hidden.extend(held.main.iter().copied());
    for other in ctx.ids(super::store::LIVE)? {
        if other == cid {
            continue;
        }
        if let Some(tip) = ctx.reference(&format!("{}{other}/head", super::store::LIVE))? {
            // Starting a child on our own tip records a base, not work of the
            // child. A damaged record or an imported commit stays protected.
            if held.made.contains(&tip)
                && ctx
                    .load(&other)
                    .is_ok_and(|change| change.base().ok() == Some(tip))
            {
                continue;
            }
            if crate::repo::is_ancestor(&ctx.repo, tip, head)? {
                hidden.push(tip);
            }
        }
    }
    let mut out = Vec::new();
    for info in ctx.repo.rev_walk([head]).with_hidden(hidden).all()? {
        let id = info?.id;
        if ctx.repo.find_commit(id)?.parent_ids().count() < 2 && !held.outside(ctx, id)? {
            out.push(id);
        }
    }
    out.reverse();
    Ok(out)
}

/// Is `base` proven to bound the work of `head`? It lies on the first-parent line of `head`, every commit above it is a
/// single-parent commit of the Change (`own_commits`) with its `Stw-Id` lines, and none of them is on a default branch
/// or landed (`defaults`). `pending` are commits that a save stamps and, with `--dry-run`, has not stamped yet. The
/// messages are read in this process: no git runs per commit.
pub(super) fn bounds_work(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    head: ObjectId,
    pending: &[ObjectId],
) -> Result<bool> {
    let own = own_commits(ctx, cid, base, head, None)?;
    let mut at = head;
    let mut lowest = None;
    let mut above = 0;
    loop {
        if at == base {
            return match lowest {
                Some(lowest) if above == own.len() => Ok(!landed(ctx, lowest)?),
                _ => Ok(false),
            };
        }
        if !pending.contains(&at) && !names_only(ctx, cid, at)? {
            return Ok(false);
        }
        let commit = ctx.repo.find_commit(at)?;
        let mut parents = commit.parent_ids();
        match (parents.next(), parents.next()) {
            (Some(parent), None) => (lowest, at) = (Some(at), parent.detach()),
            _ => return Ok(false),
        }
        above += 1;
    }
}

/// Is `commit` on a default branch, local or remote-tracking, or on what a Change was landed into? A record that cannot
/// be read proves nothing, so the operation stops with the read error.
pub(super) fn landed(ctx: &Ctx, commit: ObjectId) -> Result<bool> {
    let names = defaults::default_names(ctx)?;
    let mut tips = defaults::default_tips(ctx, &names)?;
    tips.extend(defaults::remote_default_tips(ctx, &names)?);
    let recorded = defaults::Landed::read(ctx)?;
    for tip in tips.into_iter().chain(recorded.tips) {
        if crate::repo::is_ancestor(&ctx.repo, commit, tip)? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Would moving the base from `base` up to `own` take a commit out of the range that may be work of this Change? Every
/// commit of `base..own` that `main`, `master` or `trunk` (local or remote-tracking) lacks must be provably other
/// work: no `Stw-Id` line of this Change and, while `base` is on the head (`on_head`), a `Stw-Id` of another open
/// Change whose saved head holds it (the lower Change of a stack). A commit without a `Stw-Id` may be own work.
pub(super) fn drops_work(
    ctx: &Ctx,
    cid: &str,
    base: ObjectId,
    own: ObjectId,
    on_head: bool,
) -> Result<bool> {
    let mut hidden = vec![base];
    for prefix in ["refs/heads/", "refs/remotes/"] {
        for found in ctx.repo.references()?.prefixed(prefix)? {
            let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
            let name = found.name().as_bstr().to_string();
            let short = match name.strip_prefix("refs/remotes/") {
                Some(rest) => rest.split_once('/').map_or("", |(_, branch)| branch),
                None => name.strip_prefix("refs/heads/").unwrap_or(""),
            };
            if matches!(short, "main" | "master" | "trunk") {
                if let Ok(id) = found.peel_to_id() {
                    hidden.push(id.detach());
                }
            }
        }
    }
    let mut saved = Vec::new();
    for other in ctx.ids(super::store::LIVE)? {
        if other != cid {
            saved.extend(ctx.reference(&format!("{}{other}/head", super::store::LIVE))?);
        }
    }
    let line = canonical_line(cid);
    let listed = listed_up_to(ctx, cid, own)?;
    for info in ctx.repo.rev_walk([own]).with_hidden(hidden).all()? {
        let id = info?.id;
        let commit = ctx.repo.find_commit(id)?;
        if candidates(commit.message_raw()?).any(|l| l == line) {
            return Ok(true);
        }
        if on_head {
            let mut held = false;
            for tip in &saved {
                held = held || crate::repo::is_ancestor(&ctx.repo, id, *tip)?;
            }
            let others =
                has_foreign(ctx, cid, id)? || (listed.contains(&id) && lacks_trailer(ctx, id)?);
            if !(held && others) {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// What the records of the other open changes list whose head is `head` or an ancestor of it.
fn listed_up_to(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<BTreeSet<ObjectId>> {
    let mut out = BTreeSet::new();
    let mut memo = lookup::WalkMemo::default();
    for other in ctx.ids(super::store::LIVE)? {
        if other == cid {
            continue;
        }
        let Some(tip) = ctx.reference(&format!("{}{other}/head", super::store::LIVE))? else {
            continue;
        };
        if crate::repo::is_ancestor(&ctx.repo, tip, head)? {
            if let Ok(change) = ctx.load(&other) {
                out.extend(lookup::walked(ctx, &change, &mut memo).unwrap_or_default());
            }
        }
    }
    Ok(out)
}

/// The commits on the first-parent line from `head` down to `floor` that only a branch keeps out of the change: not
/// made in its worktree, not listed by it, not on `main` or `master`. Listed are those that name the change, and
/// those without a `Stw-Id` line above `base`; `save` stamps neither.
pub(super) fn held_apart(
    ctx: &Ctx,
    cid: &str,
    floor: ObjectId,
    base: ObjectId,
    head: ObjectId,
) -> Result<Vec<ObjectId>> {
    let held = Held::read(ctx, cid)?;
    let lower = listed_up_to(ctx, cid, head)?;
    let mut out = Vec::new();
    let mut above_base = true;
    let mut at = head;
    for _ in 0..REVIEW_LIMIT {
        if at == floor {
            break;
        }
        above_base &= at != base;
        let mut on_main = false;
        for tip in &held.main {
            on_main = on_main || crate::repo::is_ancestor(&ctx.repo, at, *tip)?;
        }
        if on_main {
            break;
        }
        if !lower.contains(&at)
            && held.outside(ctx, at)?
            && (names_only(ctx, cid, at)? || (above_base && lacks_trailer(ctx, at)?))
        {
            out.push(at);
        }
        let Some(parent) = ctx.repo.find_commit(at)?.parent_ids().next() else {
            break;
        };
        at = parent.detach();
    }
    Ok(out)
}

/// The base that the head's own work stands on, found from the head alone: the parent of the lowest commit on the
/// first-parent line from `head` down that is the Change's. A commit is not, when a branch (see `Held`)
/// has it, or when it has a `Stw-Id` line of another Change (the saved work of another open Change has one). A commit without a `Stw-Id` line counts as own (`save` stamps it). `None`: no own commit, or a merge
/// or a root commit on the line (no single base).
pub(super) fn own_base(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<Option<ObjectId>> {
    let held = Held::read(ctx, cid)?;
    let lower = listed_up_to(ctx, cid, head)?;
    let mut at = head;
    let mut own = false;
    loop {
        let mut outside = has_foreign(ctx, cid, at)? || held.outside(ctx, at)?;
        // the record of a lower change of a stack says whose a commit without a line is
        outside = outside || (lower.contains(&at) && lacks_trailer(ctx, at)?);
        for tip in &held.main {
            outside = outside || crate::repo::is_ancestor(&ctx.repo, at, *tip)?;
        }
        if outside {
            return Ok(own.then_some(at));
        }
        own = true;
        let commit = ctx.repo.find_commit(at)?;
        let mut parents = commit.parent_ids();
        match (parents.next(), parents.next()) {
            (Some(parent), None) => at = parent.detach(),
            _ => return Ok(None),
        }
    }
}

/// The refusal of a rewrite that would leave out a commit which another branch holds.
pub(super) const HELD_CODE: &str = "commits-held-by-a-branch";

/// Adding a missing `Stw-Id` writes every commit from the lowest one without the line up to `head` anew, so all of them
/// must be the Change's: a commit that only a branch holds would drop out of the line, its content folded into the next
/// own commit or, at the head, lost from it. Below that lowest commit nothing is written and such a commit may stay.
pub(super) fn require_unbroken(ctx: &Ctx, cid: &str, base: ObjectId, head: ObjectId) -> Result<()> {
    let own = own_commits(ctx, cid, base, head, None)?;
    let mut lowest = None;
    for oid in &own {
        if lacks_trailer(ctx, *oid)? {
            lowest = Some(*oid);
            break;
        }
    }
    let Some(lowest) = lowest else {
        return Ok(());
    };
    let own: BTreeSet<ObjectId> = own.into_iter().collect();
    // the uppermost run of commits that are not the Change's, newest first
    let mut run = Vec::new();
    let (mut below, mut ended) = (0, false);
    let mut lowest_other = None;
    let mut at = head;
    while at != lowest {
        let commit = ctx.repo.find_commit(at)?;
        let mut parents = commit.parent_ids();
        // a merge has its own refusal (`change-has-merge`)
        let (Some(parent), None) = (parents.next(), parents.next()) else {
            return Ok(());
        };
        if !own.contains(&at) {
            lowest_other = Some(at);
        }
        if own.contains(&at) {
            ended = !run.is_empty();
        } else if ended {
            below += 1;
        } else {
            run.push(at);
        }
        at = parent.detach();
    }
    let (Some(top), Some(bottom), Some(lowest_other)) = (run.first(), run.last(), lowest_other)
    else {
        return Ok(());
    };
    let mut named = Vec::new();
    for oid in run.iter().take(5) {
        named.push(described(ctx, *oid)?);
    }
    let more = run.len().saturating_sub(named.len()) + below;
    let more = match more {
        0 => String::new(),
        n => format!("; {n} more such commit(s), a later save names them"),
    };
    // `replace`: a line that names another Change gives way
    let adopt = format!(
        "git rebase --no-update-refs --exec 'git -c trailer.Stw-Id.ifexists=replace commit --amend --allow-empty \
         --no-edit --trailer \"Stw-Id: {cid}\"' '{lowest_other}^'"
    );
    // quoted: zsh with `extendedglob` reads a bare `^` as a pattern
    let drop = format!("git rebase --no-update-refs --onto '{bottom}^' {top}");
    Err(Refusal::new(
        HELD_CODE,
        format!(
            "change {cid} has a commit that is not its own above a commit without Stw-Id: {cid}; adding the line \
             would drop it; nothing written. Not of the change: {}{more}. Run one of these in the worktree of the \
             change, then `stw change save {cid}`. If the work is the change's, give it the line (nothing is lost): \
             `{adopt}`. If it is another's that the change needs, land the branch that holds it first. If the change \
             does not need it, `{drop}` takes it out of the change; it stays on its branch",
            named.join("; ")
        ),
        adopt,
    ))
}

/// Short id, subject, author and the branches that hold a commit, for a refusal.
fn described(ctx: &Ctx, oid: ObjectId) -> Result<String> {
    let commit = ctx.repo.find_commit(oid)?;
    let author = commit.author()?;
    let mut branches = Vec::new();
    for prefix in ["refs/heads/", "refs/remotes/"] {
        for found in ctx.repo.references()?.prefixed(prefix)? {
            let mut found = found.map_err(|e| Refusal::failed(e.to_string()))?;
            let name = found.name().as_bstr().to_string();
            let Ok(tip) = found.peel_to_id() else {
                continue;
            };
            if crate::repo::is_ancestor(&ctx.repo, oid, tip.detach())? {
                let short = name.strip_prefix(prefix).unwrap_or(&name);
                branches.push(printable(short));
            }
        }
    }
    branches.truncate(3);
    Ok(format!(
        "{} \"{}\" by {} <{}> on {}",
        crate::output::short(&oid.to_string()),
        printable(&commit.message()?.summary().to_string()),
        printable(&author.name.to_string()),
        printable(&author.email.to_string()),
        branches.join(", ")
    ))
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
            let mut named = super::lookup::trailer_ids(ctx.repo.find_commit(oid)?.message_raw()?);
            named.retain(|id| id != cid);
            let named = match named.is_empty() {
                true => String::new(),
                false => format!(" (it names {})", named.join(", ")),
            };
            return Err(Refusal::new(
                "foreign-change-trailer",
                format!(
                    "commit {oid} of change {cid} has a Stw-Id line that is not `Stw-Id: {cid}`{named}; \
                     reword the commit with `stw change commit --amend` (the head) or an interactive rebase, then save"
                ),
                "stw change commit --help",
            ));
        }
    }
    Ok(())
}

pub(super) enum AdviceAt {
    Commit,
    Prepare,
}

/// Read the final message after hooks or replay. Advice must never undo a
/// successful write or turn it into a refusal, even if the read fails.
pub(super) fn advise(ctx: &Ctx, oid: ObjectId, at: AdviceAt) {
    let Ok(commit) = ctx.repo.find_commit(oid) else {
        return;
    };
    let Ok(message) = commit.message_raw() else {
        return;
    };
    let first = message.split(|b| *b == b'\n').next().unwrap_or_default();
    let subject = String::from_utf8_lossy(first);
    // Keep Git's autosquash prefixes during authoring. A remaining one
    // in the range about to land is still an unconventional subject.
    if matches!(at, AdviceAt::Commit)
        && ["fixup! ", "squash! ", "amend! "]
            .iter()
            .any(|prefix| subject.starts_with(prefix))
    {
        return;
    }
    if !crate::lint_pr::conventional(&subject) {
        shortid::note(format!(
            "warning: {oid}: use a Conventional Commits subject, for example fix(cli): show the target"
        ));
        return;
    }
    let kind = subject.split(['(', '!', ':']).next();
    if !matches!(kind, Some("feat" | "fix")) {
        return;
    }
    let Ok(trailers) = parse(ctx, message) else {
        shortid::note(format!(
            "warning: {oid}: could not check changelog trailers"
        ));
        return;
    };
    let covered = trailers.split(|b| *b == b'\n').any(|line| {
        line.strip_prefix(b"User-visible:")
            .is_some_and(|v| !v.trim_ascii().is_empty())
            || line
                .split_at_checked(b"Changelog:".len())
                .is_some_and(|(key, value)| {
                    key.eq_ignore_ascii_case(b"Changelog:")
                        && value.trim_ascii().eq_ignore_ascii_case(b"skip")
                })
    });
    if !covered {
        shortid::note(format!(
            "warning: {oid}: add User-visible: <one sentence> or Changelog: skip to the trailers"
        ));
    }
}

pub(super) fn commit(
    ctx: &Ctx,
    typed: Option<&str>,
    message: &str,
    amend: bool,
    paths: Vec<String>,
) -> Result<Report> {
    super::require_readable_refs(ctx, &[])?;
    let cid = selected_id(ctx, typed, shortid::Access::Write)?;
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
    // `git commit` signs here: the same refusals as for stw's own commits, before anything is written
    let signer = crate::repo::open_for_commit(&ctx.top)
        .map_err(|e| Refusal::failed(e.to_string()))
        .and_then(|repo| Ok(crate::commit_write::Signer::load(&repo)?))?;
    let mut index = CommitIndex::capture(ctx, &admin, before, paths)?;
    require_same_head(ctx, &admin, before)?;
    let mut record = CommitRecord::prepare(ctx, &cid, before)?;
    let result = git_runner::shared().run_with_stdin(
        &ctx.top,
        Op::Worktree(WorktreeOp::CommitChange {
            amend,
            index: index.lock.clone(),
            sign: signer.on(),
        }),
        Some(&prepared),
    );
    let (after, branch) = ctx.head_of(&admin).inspect_err(|_| index.keep = true)?;
    if after != Some(before) || result.is_ok() {
        index.publish()?;
    }
    record.finish(
        ctx,
        after.filter(|after| branch.is_none() && *after != before),
    );
    let writes = vec!["worktree-head", "index"];
    if let Err(error) = result {
        let mut failure = if after == Some(before) {
            commit_failure(&signer, &error)
        } else {
            Refusal::failed(error.to_string())
        };
        if let Some(after) = after.filter(|after| *after != before) {
            failure.message = format!("HEAD moved to {after}: {}", failure.message);
            failure.writes = writes;
        }
        if !index.others.is_empty() {
            failure.message.push_str(&format!(
                " Untracked files left out: {}",
                index.others.join(", ")
            ));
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
    advise(ctx, head, AdviceAt::Commit);
    let mut report = Report::new("done");
    report.writes = writes;
    report.field("id", json!(cid));
    report.field("head", json!(head.to_string()));
    report.text = format!("{head}\n");
    if !index.others.is_empty() {
        report.text.push_str(&format!(
            "Untracked files left out: {}\n",
            index.others.join(", ")
        ));
        report.field("untracked", json!(index.others));
    }
    let undo = format!("stw undo {}", record.journal.id());
    report.field("operation", json!(record.journal.id()));
    report.field("undo", json!(undo));
    report.next.push((
        format!("stw change save {cid}"),
        "record the new worktree head".into(),
    ));
    Ok(report)
}

/// Why a `git commit` that left HEAD where it was failed. The signer is not started a second time to find out (it may
/// ask for a passphrase or a touch of a key), so this reads Git's own words and stays with `failed` where in doubt.
fn commit_failure(signer: &crate::commit_write::Signer, error: &git_runner::GitError) -> Refusal {
    let mut failure = Refusal::failed(error.to_string());
    if !signer.on() {
        return failure;
    }
    if matches!(error, git_runner::GitError::Timeout { .. }) {
        // a hook can hang as well: the code stays
        failure.message = format!(
            "{}; Git signs this commit, and a signer that waits for a passphrase or a touch of a key holds it up",
            failure.message
        );
        failure.next = signer.next().to_string();
        return failure;
    }
    if matches!(
        error,
        git_runner::GitError::Exit {
            code: Some(128),
            ..
        }
    ) && crate::commit_write::git_could_not_sign(&failure.message)
    {
        failure.code = "signing-failed";
        failure.message = format!(
            "the commit could not be signed; nothing was changed: {}",
            failure.message
        );
        failure.next = signer.next().to_string();
    } else {
        failure.message = format!("{} (signing was on)", failure.message);
    }
    failure
}

/// The journal record of a `change commit`: `stw undo` moves the HEAD back. It is written before git runs, so a
/// killed command leaves a `prepared` record.
struct CommitRecord {
    journal: crate::journal::Journal,
    entry: usize,
}

impl CommitRecord {
    fn prepare(ctx: &Ctx, cid: &str, before: ObjectId) -> Result<CommitRecord> {
        let id = crate::journal::new_id("commit");
        let mut journal = crate::journal::Journal::begin(&ctx.repo, id, "commit", &ctx.top, "");
        journal.rec.change = cid.to_string();
        let worktree = crate::output::p2s(&ctx.top);
        let entry = journal
            .prepare_ref(&ctx.repo, "HEAD", Some(before), None, false, &worktree)
            .map_err(|e| Refusal::failed(format!("journal: {e}; nothing was committed")))?;
        Ok(CommitRecord { journal, entry })
    }

    /// `after` is the new HEAD, `None` when git did not move it. The commit stands also when the record cannot be
    /// finished, so that is only a note.
    fn finish(&mut self, ctx: &Ctx, after: Option<ObjectId>) {
        let state = match after {
            Some(_) => crate::journal::STATE_COMPLETED,
            None => crate::journal::STATE_FAILED,
        };
        let done = self
            .journal
            .finish_ref(&ctx.repo, self.entry, state, after)
            .and_then(|()| self.journal.finish());
        if let Err(e) = done {
            eprintln!("warning: the journal record of this commit stays unfinished: {e}");
        }
        crate::journal::retain(&ctx.repo, crate::journal::now_secs());
    }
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
    let cid = selected_id(ctx, typed, shortid::Access::Read)?;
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
    fn a_trailer_line_is_exactly_the_id_of_any_length_from_12_to_64() {
        for cid in [
            "K7M39QW2X4TB",
            "K7M39QW2X4TB0",
            &format!("K{}", "7".repeat(63)),
        ] {
            let message = format!("s\n\nStw-Id: {cid}\n");
            assert!(has_single_canonical_line(message.as_bytes(), cid), "{cid}");
            assert_eq!(canonical_line(cid), format!("Stw-Id: {cid}").into_bytes());
        }
        // a 12-character line is no line of the 13-character id that extends it, and two lines are never one trailer
        let twelve = b"s\n\nStw-Id: K7M39QW2X4TB\n";
        assert!(!has_single_canonical_line(twelve, "K7M39QW2X4TB0"));
        assert!(!has_single_canonical_line(
            b"s\n\nStw-Id: K7M39QW2X4TB\nStw-Id: K7M39QW2X4TB0\n",
            "K7M39QW2X4TB0"
        ));
    }
}

#[cfg(test)]
mod signing_tests {
    use super::*;

    #[test]
    fn a_commit_that_times_out_while_git_signs_names_the_signer() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let config = dir.path().join(".git/config");
        let mut text = std::fs::read_to_string(&config).unwrap();
        text.push_str("[commit]\n\tgpgsign = true\n[gpg]\n\tformat = ssh\n");
        std::fs::write(&config, text).unwrap();
        let repo = crate::repo::open(dir.path()).unwrap();
        let signer = crate::commit_write::Signer::load(&repo)
            .ok()
            .expect("the setting is read");
        let timeout = git_runner::GitError::Timeout { secs: 120 };
        let said = commit_failure(&signer, &timeout);
        assert!(said.message.contains("signer"), "{}", said.message);
        assert_eq!((said.code, said.next.as_str()), ("failed", "ssh-add"));
    }
}
