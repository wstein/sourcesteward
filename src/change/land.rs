//! `stw change land`: work that the target already has only closes the change. Else the local target
//! moves fast-forward only, after a rebase when it moved on, with compare-and-swap, under the lock of the
//! repository, and then the change closes. Nothing is pushed. A remote-tracking ref only proves.
use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use gix::objs::Write as _;
use gix::ObjectId;
use serde_json::{json, Value};

use super::close::{self, Place, OPERATION_MARKERS};
use super::proof::{changed_paths, proof, work_heads};
use super::store::{Change, Ctx};
use super::{edges, write_update, Refusal, Report, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::oplog::undo_plan::shell_word;
use crate::output::{p2s, short};
use crate::repo::{is_ancestor, range_commits};

const ATTEMPTS: usize = 3;

pub struct Options {
    pub changelog: super::changelog::ChangelogOptions,
    pub into: Option<String>,
    pub checks: Vec<String>,
    pub expect_head: Option<String>,
    pub expect_target: Option<String>,
    pub reviewed: bool,
    pub stack: bool,
    pub expires_days: u64,
    pub dry_run: bool,
}

/// The branch that `land` works against.
pub(super) struct Target {
    pub(super) name: String,
    pub(super) refname: String,
    /// A local branch moves; a remote-tracking ref never does.
    pub(super) local: bool,
}

fn exists(ctx: &Ctx, refname: &str) -> Result<bool> {
    // the exact name: a file system without case would read `refs/heads/Main` as `main`
    for found in ctx.repo.references()?.prefixed(refname)? {
        let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        if found.name().as_bstr() == refname {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(super) fn target(ctx: &Ctx, into: Option<&str>) -> Result<Target> {
    if let Some(refname) =
        into.filter(|name| name.starts_with("refs/heads/") || name.starts_with("refs/remotes/"))
    {
        let local = refname.strip_prefix("refs/heads/");
        if let Some(name) = local.or_else(|| refname.strip_prefix("refs/remotes/")) {
            if exists(ctx, refname)? {
                return Ok(Target {
                    name: name.into(),
                    refname: refname.into(),
                    local: local.is_some(),
                });
            }
        }
        return Err(Refusal::new(
            "missing-branch",
            format!("no branch {refname}"),
            "stw change",
        ));
    }
    let names: Vec<&str> = match into {
        Some(name) => vec![name],
        None => vec!["main", "master"],
    };
    for name in &names {
        let refname = format!("refs/heads/{name}");
        if exists(ctx, &refname)? {
            return Ok(Target {
                name: name.to_string(),
                refname,
                local: true,
            });
        }
    }
    let Some(name) = into else {
        return Err(Refusal::new(
            "no-main-line",
            "there is no local branch main or master",
            "stw change land ID --into BRANCH",
        ));
    };
    let refname = format!("refs/remotes/{name}");
    if exists(ctx, &refname)? {
        return Ok(Target {
            name: name.to_string(),
            refname,
            local: false,
        });
    }
    Err(Refusal::new(
        "missing-branch",
        format!("no branch {name}"),
        "stw change land ID --into BRANCH",
    ))
}

/// `target` looks the branch up by name and would pass over one that cannot be read.
fn require_readable_target(ctx: &Ctx, into: Option<&str>) -> Result<()> {
    let named: Vec<String> = match into {
        None => crate::ref_health::MAIN_LINES.map(String::from).into(),
        Some(full) if full.starts_with("refs/") => vec![full.into()],
        Some(name) => vec![format!("refs/heads/{name}"), format!("refs/remotes/{name}")],
    };
    let named: Vec<&str> = named.iter().map(String::as_str).collect();
    super::require_readable_refs(ctx, &named)
}

/// The work trees that have `refname` checked out.
fn checkouts(ctx: &Ctx, refname: &str) -> Vec<PathBuf> {
    let wanted = format!("ref: {refname}");
    let on =
        |git_dir: &Path| fs::read_to_string(git_dir.join("HEAD")).is_ok_and(|t| t.trim() == wanted);
    let mut out = Vec::new();
    if on(&ctx.common) {
        out.push(ctx.main.clone());
    }
    for admin in fs::read_dir(ctx.common.join("worktrees"))
        .into_iter()
        .flatten()
        .flatten()
    {
        if on(&admin.path()) {
            let gitdir = fs::read_to_string(admin.path().join("gitdir")).unwrap_or_default();
            if let Some(dir) = Path::new(gitdir.trim()).parent() {
                out.push(dir.to_path_buf());
            }
        }
    }
    out
}

/// Where the target is checked out (`None`: nowhere). Refuses a state in which it must not move.
fn target_checkout(ctx: &Ctx, target: &Target) -> Result<Option<PathBuf>> {
    let found = checkouts(ctx, &target.refname);
    let name = &target.name;
    let look = "stw change";
    if found.len() > 1 {
        let places: Vec<String> = found.iter().map(|p| p2s(p)).collect();
        return Err(Refusal::new(
            "target-checked-out-twice",
            format!("{name} is checked out in {}", places.join(" and ")),
            look,
        ));
    }
    let checkout = found.into_iter().next();
    if checkout.as_ref().is_some_and(|w| !w.is_dir()) {
        return Err(Refusal::new(
            "target-worktree-missing",
            format!("{name} is checked out in a folder that is gone"),
            look,
        ));
    }
    let busy = |message: String| Err(Refusal::new("target-in-operation", message, look));
    // a rebase or bisect of the target anywhere, or any operation where it is checked out
    let mut git_dirs = vec![ctx.common.clone()];
    git_dirs.extend(
        fs::read_dir(ctx.common.join("worktrees"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path()),
    );
    for git_dir in &git_dirs {
        for (file, value) in [
            ("rebase-merge/head-name", target.refname.as_str()),
            ("rebase-apply/head-name", target.refname.as_str()),
            ("BISECT_START", name.as_str()),
        ] {
            if fs::read_to_string(git_dir.join(file)).is_ok_and(|t| t.trim() == value) {
                return busy(format!("a rebase or bisect of {name} is open"));
            }
        }
    }
    if let Some(checkout) = &checkout {
        let git_dir = crate::repo::open(checkout)?.git_dir().to_path_buf();
        if let Some(marker) = OPERATION_MARKERS.iter().find(|m| git_dir.join(m).exists()) {
            return busy(format!(
                "{marker} is present where {name} is checked out, {}",
                checkout.display()
            ));
        }
    }
    Ok(checkout)
}

/// A rebase that was computed in memory and written nowhere.
struct Rebase {
    replay: crate::replay::Replay,
    onto: ObjectId,
    /// The commits that are replayed.
    replaced: Vec<ObjectId>,
    /// The commit below the first of them.
    from: ObjectId,
}

/// Replay the work onto `onto`, with every refusal that is known before anything changes.
fn plan_rebase(
    ctx: &Ctx,
    change: &Change,
    place: &Place,
    head: ObjectId,
    onto: ObjectId,
    target: &Target,
    reviewed: bool,
) -> Result<Rebase> {
    let cid = &change.id;
    let name = &target.name;
    let look = format!("stw change show {cid}");
    let refuse = |code, message: String| Err(Refusal::new(code, message, look.clone()));
    if reviewed {
        return refuse(
            "review-outdated",
            format!(
                "{name} has moved past the reviewed head {}; a rebase would make a head nobody reviewed",
                short(&head.to_string())
            ),
        );
    }
    let Some((ws, _)) = place.here() else {
        return refuse(
            "no-worktree",
            format!("{cid} needs a rebase onto {name} and has no worktree"),
        );
    };
    // Only the own commits of the change are replayed. A base that the target does not have is what a landed
    // change left behind (`rebase::require_clear` ran before this).
    let base = change.base()?;
    // the target may have moved since the first check
    super::rebase::require_clear(ctx, change, target, onto)?;
    let from = if is_ancestor(&ctx.repo, base, onto)? {
        onto
    } else {
        base
    };
    let replaced = range_commits(&ctx.repo, head, from)?;
    for commit in &replaced {
        if ctx.repo.find_commit(*commit)?.parent_ids().count() > 1 {
            return refuse(
                "merge-commits",
                format!("{cid} needs a rebase onto {name}, which would flatten its merge commits"),
            );
        }
    }
    let now = gix::date::Time::now_local_or_utc();
    let committer = crate::replay::configured_committer(&ctx.repo, now)
        .map_err(|e| Refusal::new("missing-identity", e.to_string(), look.clone()))?;
    let replay = crate::replay::replay_range(&ctx.repo, onto, from, head, &committer)?;
    if let Some(step) = replay.steps.last().filter(|_| replay.conflicted()) {
        return refuse(
            "rebase-conflict",
            format!(
                "rebasing onto {name} conflicts in {}; nothing changed",
                crate::replay::conflict_paths(step).join(", ")
            ),
        );
    }
    // what the move of the worktree would write over
    let mem = Ctx {
        repo: replay.repo.clone(),
        common: ctx.common.clone(),
        top: ctx.top.clone(),
        main: ctx.main.clone(),
        status_reads: false,
        conflicts: Default::default(),
        follows: Default::default(),
    };
    let blocked = ignored_in_the_way(&mem, ws, head, replay.tip)?;
    if !blocked.is_empty() {
        return refuse(
            "ignored-in-the-way",
            format!(
                "the rebase onto {name} would overwrite ignored files of the worktree: {}",
                blocked.join(", ")
            ),
        );
    }
    Ok(Rebase {
        replay,
        onto,
        replaced,
        from,
    })
}

/// The ignored files of the worktree `ws` that a move from `from` to `to` would write over (at most 20): git does not
/// protect them.
pub(super) fn ignored_in_the_way(
    ctx: &Ctx,
    ws: &Path,
    from: ObjectId,
    to: ObjectId,
) -> Result<Vec<String>> {
    let written = changed_paths(ctx, from, to)?;
    Ok(ignored_paths(ws, &written)
        .map_err(Refusal::failed)?
        .into_iter()
        .take(20)
        .map(|path| String::from_utf8_lossy(&path).into_owned())
        .collect())
}

fn ignored_paths(
    ws: &Path,
    written: &BTreeSet<Vec<u8>>,
) -> std::result::Result<Vec<Vec<u8>>, String> {
    let folders: BTreeSet<&[u8]> = written.iter().flat_map(|p| parents(p)).collect();
    let ignored = git_runner::shared()
        .run(ws, Op::Worktree(WorktreeOp::Untracked { ignored: true }))
        .map_err(|e| format!("git ls-files: {e}"))?
        .stdout;
    Ok(ignored
        .split(|b| *b == 0)
        .filter(|f| !f.is_empty())
        .filter(|f| {
            written.contains(*f) || folders.contains(f) || parents(f).any(|p| written.contains(p))
        })
        .map(<[u8]>::to_vec)
        .collect())
}

/// The folders above a path.
fn parents(path: &[u8]) -> impl Iterator<Item = &[u8]> {
    path.iter()
        .enumerate()
        .filter(|(_, b)| **b == b'/')
        .map(|(i, _)| &path[..i])
}

/// Write the replayed commits, move the worktree to them and record the edge. Returns the change.
fn rebase(ctx: &Ctx, change: &Change, ws: &Path, admin: &Path, plan: Rebase) -> Result<Change> {
    let mut mem = plan.replay.repo;
    // signed in memory where Git signs: a signature that fails leaves nothing behind
    let written: Vec<ObjectId> = plan
        .replay
        .steps
        .iter()
        .filter_map(|step| step.new)
        .collect();
    let signer = super::stamp::signer(ws)?;
    let started = signer.on() && !written.is_empty();
    let sealed = signer.seal(&mem, &written)?;
    let new = sealed
        .get(&plan.replay.tip)
        .copied()
        .unwrap_or(plan.replay.tip);
    super::stamp::head_still(ctx, admin, change.head)
        .map_err(|error| error.after_start_if(started))?;
    if let Some(mut objects) = mem.objects.take_object_memory() {
        for (_, (kind, data)) in objects.drain() {
            ctx.repo
                .objects
                .write_buf(kind, &data)
                .map_err(|e| Refusal::failed(format!("writing rebased objects: {e}")))?;
        }
    }
    // `reset --keep` refuses to lose a local change
    let target = Hex40::parse(&new.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    git_runner::shared()
        .run(ws, Op::Worktree(WorktreeOp::MoveHead { target }))
        .map_err(|e| {
            Refusal::new(
                "rebase-failed",
                format!("the worktree did not move to the rebased commits: {e}"),
                format!("stw change show {}", change.id),
            )
            .after_start()
        })?;
    let mut update = edges::update(ctx, change, new, &edges::reflog(admin))?;
    update.mark_rebased(plan.onto, &plan.replaced);
    let (after, _) =
        super::stand::journaled(ctx, change, new, ws, || write_update(ctx, change, &update))?;
    Ok(after)
}

fn run_checks(
    ctx: &Ctx,
    cid: &str,
    ws: &Path,
    admin: &Path,
    head: ObjectId,
    commands: &[String],
) -> Result<Vec<Value>> {
    let look = format!("stw change show {cid}");
    let refuse = |code, message: String| {
        let mut error = Refusal::new(code, message, look.clone());
        error.failed = true;
        error.exit = crate::error::exit::FAILED;
        Err(error)
    };
    let mut done = Vec::new();
    for command in commands {
        eprintln!("stw: check: {command}");
        let code = crate::check_runner::run(ws, command)?;
        if crate::signals::stopped() {
            return Err(Refusal::interrupted());
        }
        if code != Some(0) {
            let how = code.map_or("a signal".to_string(), |c| format!("exit {c}"));
            return refuse(
                "check-failed",
                format!("the check ended with {how}: {command}; nothing moved"),
            );
        }
        let (at, branch) = ctx.head_of(admin)?;
        if at != Some(head)
            || branch.is_some()
            || OPERATION_MARKERS.iter().any(|m| admin.join(m).exists())
        {
            return refuse(
                "check-changed-head",
                format!("the check changed the head of the worktree: {command}; nothing moved"),
            );
        }
        let left = git_runner::shared()
            .run(ws, Op::Worktree(WorktreeOp::StatusAll))
            .map_err(|e| Refusal::failed(format!("git status: {e}")))?
            .stdout;
        if !left.is_empty() {
            return refuse(
                "check-left-files",
                format!("the check left uncommitted files: {command}; nothing moved"),
            );
        }
        done.push(json!({"command": command, "head": head.to_string(), "exit": 0}));
    }
    Ok(done)
}

/// Fast-forward the target from `old` to `new`. `false`: it moved meanwhile and this run moved nothing.
fn move_target(
    ctx: &Ctx,
    target: &Target,
    checkout: Option<&Path>,
    old: ObjectId,
    new: ObjectId,
) -> Result<bool> {
    let name = &target.name;
    let failed = match checkout {
        // index and files follow the ref
        Some(dir) => {
            let hex = Hex40::parse(&new.to_string())
                .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
            git_runner::shared()
                .run(dir, Op::LandFastForward { target: hex })
                .err()
                .map(|e| {
                    let started = !matches!(
                        e,
                        git_runner::GitError::NotFound
                            | git_runner::GitError::Version { .. }
                            | git_runner::GitError::Repo(_)
                            | git_runner::GitError::Refused { .. }
                            | git_runner::GitError::Argument(_)
                            | git_runner::GitError::Transport { .. }
                    );
                    (e.to_string(), started)
                })
        }
        None => ctx
            .update_refs(&[(target.refname.clone(), Some(old), Some(new))])
            .err()
            .map(|e| (e.message, true)),
    };
    let current = ctx.reference(&target.refname)?;
    if current == Some(new) {
        return Ok(true);
    }
    if current != Some(old) {
        return Ok(false);
    }
    Err(match failed {
        None => Refusal::new(
            "target-moved",
            format!("{name} did not move: its checkout changed branch while landing"),
            "stw change",
        ),
        Some((why, started)) => Refusal::new(
            "merge-refused",
            format!("git did not move {name}: {why}; nothing moved"),
            "stw change",
        )
        .after_start_if(started),
    })
}

/// What git would refuse to write over in the work tree that has the target: the paths of the
/// fast-forward `old..new` that are modified, staged or untracked there. Nothing is changed.
fn require_clean_for(
    ctx: &Ctx,
    target: &Target,
    dir: &Path,
    old: ObjectId,
    new: ObjectId,
) -> Result<()> {
    if !is_ancestor(&ctx.repo, old, new)? {
        return Ok(());
    }
    let status = git_runner::shared()
        .run(dir, Op::Worktree(WorktreeOp::StatusAll))
        .map_err(|e| Refusal::failed(format!("git status in {}: {e}", dir.display())))?
        .stdout;
    let mut dirty: Vec<Vec<u8>> = Vec::new();
    let mut entries = status.split(|b| *b == 0).filter(|e| !e.is_empty());
    while let Some(entry) = entries.next() {
        if entry.len() > 3 {
            dirty.push(entry[3..].to_vec());
            if matches!(entry[0], b'R' | b'C') || matches!(entry[1], b'R' | b'C') {
                dirty.extend(entries.next().map(<[u8]>::to_vec));
            }
        }
    }
    let touched = changed_paths(ctx, old, new)?;
    let inside = |outer: &[u8], inner: &[u8]| {
        inner.len() > outer.len() && inner.starts_with(outer) && inner[outer.len()] == b'/'
    };
    let mut blocked: BTreeSet<Vec<u8>> = dirty
        .into_iter()
        .filter(|d| {
            touched
                .iter()
                .any(|t| t == d || inside(t, d) || inside(d, t))
        })
        .collect();
    let ignored = ignored_paths(dir, &touched).map_err(Refusal::failed)?;
    let dir = blocked_path_word(dir.as_os_str().as_encoded_bytes());
    let mut next = if ignored.is_empty() {
        "commit, stash or remove those changes there, then retry".to_owned()
    } else {
        "move the listed paths aside, or in the target checkout use `git --literal-pathspecs stash push --all -- <paths>` with only the listed paths (use Bash for $'...' words), then retry".to_owned()
    };
    blocked.extend(ignored);
    if blocked.is_empty() {
        return Ok(());
    }

    let mut message = format!(
        "the fast-forward of {} would overwrite local changes in {dir}; nothing changed:",
        target.name
    );
    for path in blocked.iter().take(20) {
        let _ = write!(message, "\n  {}", blocked_path_word(path));
    }
    let omitted = blocked.len().saturating_sub(20);
    if omitted != 0 {
        let _ = write!(message, "\n  {omitted} more paths omitted");
        next = format!("inspect all local paths with `git --no-optional-locks -C {dir} status --short --ignored --untracked-files=all`; {next}");
    }
    Err(Refusal::new("target-worktree-dirty", message, next))
}

/// Keep one shell word on one display line, preserving bytes when ordinary quotes cannot do both.
fn blocked_path_word(path: &[u8]) -> String {
    if let Ok(word) = std::str::from_utf8(path) {
        if !word
            .chars()
            .any(|c| c.is_control() || crate::github::reads::is_invisible(c))
        {
            return shell_word(word);
        }
    }
    let mut word = String::from("$'");
    for byte in path {
        let _ = write!(word, "\\{byte:03o}");
    }
    word.push('\'');
    word
}

/// The target may only have gone forward since it was read.
fn require_forward(
    ctx: &Ctx,
    target: &Target,
    old: ObjectId,
    current: Option<ObjectId>,
) -> Result<ObjectId> {
    match current {
        Some(current) if is_ancestor(&ctx.repo, old, current)? => Ok(current),
        _ => Err(Refusal::new(
            "target-moved",
            format!(
                "{} was rewound or rewritten while landing; nothing moved",
                target.name
            ),
            "stw change",
        )),
    }
}

/// Every work head must be proved in `against`.
fn prove_all(
    ctx: &Ctx,
    tips: &[ObjectId],
    against: ObjectId,
) -> Result<std::result::Result<Value, (ObjectId, String)>> {
    let mut proofs = Vec::new();
    for tip in tips {
        match proof(ctx, *tip, against)? {
            Ok(found) => proofs.push(found),
            Err(why) => return Ok(Err((*tip, why))),
        }
    }
    Ok(Ok(match proofs.len() {
        1 => proofs.remove(0),
        _ => json!({"kind": "each", "proofs": proofs}),
    }))
}

/// The work is in the remote-tracking branch of the target: moving the local one to the work would make a
/// second copy of it. Returns the name of that branch and its tip.
fn landed_upstream(
    ctx: &Ctx,
    target: &Target,
    tips: &[ObjectId],
) -> Result<Option<(String, ObjectId)>> {
    for remote in ctx.repo.remote_names() {
        let name = format!("{remote}/{}", target.name);
        if let Some(there) = ctx.reference(&format!("refs/remotes/{name}"))? {
            if prove_all(ctx, tips, there)?.is_ok() {
                return Ok(Some((name, there)));
            }
        }
    }
    Ok(None)
}

fn commits(ctx: &Ctx, old: ObjectId, new: ObjectId) -> Result<Vec<Value>> {
    let mut out = Vec::new();
    for id in range_commits(&ctx.repo, new, old)?.into_iter().rev() {
        let commit = ctx.repo.find_commit(id)?;
        let subject = commit.message()?.summary().to_string();
        out.push(json!({"sha": id.to_string(), "subject": subject}));
    }
    Ok(out)
}

fn target_lease(target: &Target, expected: ObjectId, current: Option<ObjectId>) -> Result<()> {
    if current == Some(expected) {
        return Ok(());
    }
    let found = current.map_or_else(|| "missing".into(), |oid| oid.to_string());
    Err(Refusal::new(
        "target-outdated",
        format!(
            "{} was expected at {expected}, found {found}",
            target.refname
        ),
        "repeat the landing preview against the current target",
    ))
}

fn checked_out_lease(target: &Target) -> Refusal {
    Refusal::new(
        "target-checked-out",
        format!(
            "{} is checked out; an exact target lease can only move an unchecked-out branch",
            target.refname
        ),
        "in the clean target worktree, run git switch --detach, retry the same leased landing, then switch back to the branch",
    )
}

fn require_reviewed(tips: &[ObjectId], reviewed: Option<ObjectId>, cid: &str) -> Result<()> {
    if let Some(reviewed) = reviewed {
        if tips != [reviewed] {
            let heads: Vec<String> = tips.iter().map(ToString::to_string).collect();
            // several work heads: the way on is to drop the one that was not reviewed
            let next = if tips.len() > 1 {
                let stray = match tips {
                    [a, b] if *a == reviewed => b.to_string(),
                    [a, b] if *b == reviewed => a.to_string(),
                    _ => "SHA".to_string(),
                };
                format!("stw change repair {cid} --discard-head {stray} --dry-run")
            } else {
                format!("stw change show {cid}")
            };
            return Err(Refusal::new(
                "review-outdated",
                format!(
                    "the work of {cid} is {}, reviewed was {reviewed}",
                    heads.join(" and ")
                ),
                next,
            ));
        }
    }
    Ok(())
}

/// The target already has the reviewed saved head: landing moves nothing and only closes the change, so
/// older saved heads (a rewrite, kept commits) do not hold it back. They stay reachable through the
/// recovery refs of the closed change. Anything else, also unsaved work, keeps the tips as they are.
fn tips_of_a_closing(
    ctx: &Ctx,
    stored: &Change,
    looked_at: &Change,
    tips: Vec<ObjectId>,
    reviewed: Option<ObjectId>,
    target: ObjectId,
) -> Result<Vec<ObjectId>> {
    // work that the record does not hold yet: another head, or a tip that the saved record lacks
    let unsaved = looked_at.head != stored.head || {
        let saved = work_heads(ctx, stored).unwrap_or_default();
        tips.iter().any(|tip| !saved.contains(tip))
    };
    match reviewed {
        Some(head)
            if !unsaved
                && head == stored.head
                && tips.contains(&head)
                && is_ancestor(&ctx.repo, head, target)? =>
        {
            Ok(vec![head])
        }
        _ => Ok(tips),
    }
}

/// Land with a claim that shows the landing: the lander holds the Change while it runs. A landing that
/// ends puts the claim back; one that fails leaves it as it was. Every claim of the Change is
/// released once it is landed.
pub fn land(ctx: &Ctx, cid: &str, options: Options) -> Result<Report> {
    if options.dry_run {
        return land_checked(ctx, cid, &options, None);
    }
    let taken = ctx.load(cid).ok().and_then(|change| {
        let who = super::claim::Who::caller(super::claim::Role::Lander)?;
        super::claim::take(ctx, cid, &who, change.head).ok()
    });
    match land_checked(ctx, cid, &options, None) {
        Ok(mut report) => {
            super::claim::forget(ctx, cid, &mut report);
            Ok(report)
        }
        Err(refusal) => {
            if let Some(taken) = &taken {
                super::claim::restore(ctx, taken);
            }
            Err(refusal)
        }
    }
}

fn require_stack_checkout(
    ctx: &Ctx,
    target: &Target,
    dir: &Path,
    old: ObjectId,
    head: ObjectId,
) -> Result<()> {
    require_clean_for(ctx, target, dir, old, head).map_err(|mut refusal| {
        if refusal.code == "target-worktree-dirty" {
            let path = blocked_path_word(dir.as_os_str().as_encoded_bytes());
            refusal.next = format!("git -C {path} status --short --ignored; {}", refusal.next);
        }
        refusal
    })
}

/// Keep HEAD attached to the leased branch. Git applies the two trees only
/// after all four refs are locked and verified. A failed publication must
/// never reset files the user may have edited in the meantime.
fn advance_stack_checkout(
    ctx: &Ctx,
    target: &Target,
    dir: &Path,
    old: ObjectId,
    head: ObjectId,
    updates: &[super::store::RefUpdate],
) -> Result<()> {
    let checkout = Ctx::open(dir)?;
    if checkout.common != ctx.common {
        return Err(Refusal::new(
            "target-moved",
            "the target checkout changed repository",
            "stw change",
        ));
    }
    let mut started = false;
    checkout
        .update_refs_with(updates, "change", Some(&target.refname), || {
            if target_checkout(ctx, target)?.as_deref() != Some(dir) {
                return Err(Refusal::new(
                    "target-moved",
                    "the target checkout changed",
                    "stw change",
                ));
            }
            require_stack_checkout(ctx, target, dir, old, head)?;
            let hex = |id: ObjectId| {
                Hex40::parse(&id.to_string())
                    .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))
            };
            let op = Op::LandCheckout {
                before: hex(old)?,
                after: hex(head)?,
            };
            started = true;
            git_runner::shared()
                .run(dir, op)
                .map_err(|e| Refusal::failed(format!("git read-tree: {e}")))?;
            Ok(())
        })
        .map_err(|mut error| {
            if started {
                error.writes = vec!["worktree", "file", "local-ref"];
                error.message = format!(
                    "{}; inspect {} and its index against {old} and {head} before retrying",
                    error.message,
                    dir.display()
                );
                error.next = format!(
                    "git -C {} status",
                    blocked_path_word(dir.as_os_str().as_encoded_bytes())
                );
            }
            error
        })
}

/// Hold every Change lock through both passes. The preview uses the preceding
/// saved head as the virtual target, never writing a temporary branch.
pub(super) fn stack(ctx: &Ctx, typed: &str, options: Options) -> Result<Report> {
    use super::follows;
    let mut cid = ctx.resolve_for_write(typed)?;
    let mut locks = Vec::new();
    let mut seen = BTreeSet::new();
    let mut members = Vec::new();
    loop {
        if !seen.insert(cid.clone()) {
            return Err(Refusal::new(
                "follows-cycle",
                format!("stack loops back to {cid}"),
                format!("stw change show {cid}"),
            ));
        }
        super::save::require_savable(ctx, &cid)?;
        locks.push(ctx.lock(&cid)?);
        let change = ctx.load(&cid)?;
        if change.closed && !members.is_empty() {
            break;
        }
        super::require_open(&change)?;
        let below = follows::of(ctx, &change);
        members.push((cid, change.head));
        let Some((follows::Target::Change(parent), _)) = below else {
            break;
        };
        cid = parent;
    }
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    if let Some(expected) = &options.expect_head {
        require_reviewed(
            &[members[0].1],
            Some(super::full_id(expected)?),
            &members[0].0,
        )?;
    }
    members.reverse();
    require_readable_target(ctx, options.into.as_deref())?;
    let target = super::defaults::landing(ctx, &ctx.load(&members[0].0)?, options.into.as_deref())?;
    let mut base = ctx
        .reference(&target.refname)?
        .ok_or_else(|| Refusal::failed("target disappeared"))?;
    if let Some(expected) = &options.expect_target {
        target_lease(&target, super::full_id(expected)?, Some(base))?;
    }
    let ids: Vec<_> = members.iter().map(|(id, _)| id.as_str()).collect();
    let mut report = Report::new(if options.dry_run { "planned" } else { "done" });
    report.field("stack", json!(ids));
    let mut steps = Vec::new();
    let mut plan = Vec::new();
    for (cid, head) in &members {
        let step = Options {
            changelog: Default::default(),
            into: Some(target.refname.clone()),
            checks: Vec::new(),
            expect_head: Some(head.to_string()),
            expect_target: Some(base.to_string()),
            reviewed: true,
            stack: true,
            expires_days: options.expires_days,
            dry_run: true,
        };
        let preview = land_checked(ctx, cid, &step, Some(base)).map_err(|mut refusal| {
            refusal.message = format!("stack preflight for {cid}: {}", refusal.message);
            refusal
        })?;
        report.text.push_str(&format!("{cid}: {}", preview.text));
        if options.dry_run {
            steps.push(Value::Object(preview.fields));
        }
        plan.push((cid, step));
        base = *head;
    }
    if !options.dry_run {
        report.text.clear();
        for (index, (cid, mut step)) in plan.into_iter().enumerate() {
            step.dry_run = false;
            let done = land(ctx, cid, step).map_err(|mut error| {
                let landed = ids[..index].join(", ");
                let moved = usize::from(error.code == "close-failed"
                    || (error.code == "interrupted" && error.writes.contains(&"local-ref")));
                let unfinished = ids[index..index + moved].join(", ");
                let pending = ids[index + moved..].join(", ");
                error.message = format!(
                    "stack stopped at {cid}; landed: [{landed}]; moved but not closed: [{unfinished}]; pending: [{pending}]. {}",
                    error.message
                );
                error.writes.extend_from_slice(&report.writes);
                error
            })?;
            steps.push(Value::Object(done.fields));
            for write in done.writes {
                if !report.writes.contains(&write) {
                    report.writes.push(write);
                }
            }
            report.next.extend(done.next);
            report.text.push_str(&format!("{cid}: {}", done.text));
        }
    }
    report.field("steps", Value::Array(steps));
    Ok(report)
}

fn land_checked(
    ctx: &Ctx,
    cid: &str,
    options: &Options,
    planned_base: Option<ObjectId>,
) -> Result<Report> {
    let change = ctx.load(cid)?;
    super::require_open(&change)?;
    super::meta::require_not_postponed(&change)?;
    let look = format!("stw change show {cid}");
    let mut lease = options
        .expect_target
        .as_ref()
        .map(|value| {
            if !options.into.as_deref().is_some_and(|name| {
                name.starts_with("refs/heads/") || name.starts_with("refs/remotes/")
            }) {
                return Err(Refusal::usage(
                    "target-ref-required",
                    "--expect-target needs --into refs/heads/... or --into refs/remotes/...",
                    "stw change land ID --help",
                ));
            }
            ObjectId::from_hex(value.as_bytes()).map_err(|_| {
                Refusal::usage(
                    "short-target-sha",
                    "--expect-target needs the full commit id",
                    "stw change land ID --help",
                )
            })
        })
        .transpose()?;
    let place = close::place(ctx, &change)?;
    if let Some((ws, admin)) = place.here() {
        if let Some(marker) = OPERATION_MARKERS.iter().find(|m| admin.join(m).exists()) {
            return Err(Refusal::new(
                "operation-in-progress",
                format!(
                    "{marker} is present in {}; finish or abort it",
                    ws.display()
                ),
                look,
            ));
        }
        if let (_, Some(branch)) = ctx.head_of(admin)? {
            return Err(Refusal::new(
                "worktree-on-branch",
                format!("{} is on {branch}; worktrees stay detached", ws.display()),
                look,
            ));
        }
    }
    // in memory until the first step that writes
    let update = close::unsaved(ctx, &change, &place)?;
    let tips = work_heads(ctx, &update.change)?;
    if tips.is_empty() {
        return Err(Refusal::new(
            "no-commits",
            format!("change {cid} has no commits of its own"),
            format!("stw change abandon {cid}"),
        ));
    }
    require_readable_target(ctx, options.into.as_deref())?;
    let target = super::defaults::landing(ctx, &change, options.into.as_deref())?;
    let current = match planned_base {
        Some(base) => {
            debug_assert!(options.dry_run);
            Some(base)
        }
        None => ctx.reference(&target.refname)?,
    };
    if let Some(expected) = lease {
        // a run that was killed after the fast-forward and before the close finds the target past the
        // lease with the work in it: it only closes, whatever the target holds now
        let past = current.filter(|now| {
            *now != expected
                && is_ancestor(&ctx.repo, expected, *now).unwrap_or(false)
                && prove_all(ctx, &tips, *now).is_ok_and(|proved| proved.is_ok())
        });
        match past {
            Some(now) => lease = Some(now),
            None => target_lease(&target, expected, current)?,
        }
    }
    let mut old = current.ok_or_else(|| Refusal::failed(format!("{} is gone", target.refname)))?;
    let reviewed = options
        .expect_head
        .as_deref()
        .map(super::full_id)
        .transpose()?;
    let listed = tips.len();
    let tips = tips_of_a_closing(ctx, &change, &update.change, tips, reviewed, old)?;
    let older_heads_left = tips.len() < listed;
    require_reviewed(&tips, reviewed, cid)?;

    if options.reviewed {
        // Remote-tracking refs can prove integration, but only a local target can be moved by a reviewed landing.
        if target.local && !update.changed && tips[0] == old && reviewed == Some(change.head) {
            // `--reviewed` moves the target itself; the work is already there, so a plain landing closes
            return Err(Refusal::new(
                "reviewed-land-target-has-head",
                "the target already contains the Change's work; --reviewed fast-forwards the target itself",
                format!(
                    "stw change land {cid} --into {} --expect-head {}",
                    shell_word(&target.refname), tips[0]
                ),
            ));
        }
        if !target.local
            || update.changed
            || tips[0] == old
            || !is_ancestor(&ctx.repo, old, tips[0])?
            || reviewed != Some(change.head)
        {
            return Err(Refusal::new(
                "reviewed-land-needs-fast-forward",
                "reviewed land requires the current saved head to fast-forward a local target",
                look,
            ));
        }
        super::local_review::reviewed_landing(ctx, cid, old, tips[0])?;
    }
    let proved = prove_all(ctx, &tips, old)?;
    let contained = proved.is_ok();
    if !contained {
        for tip in &tips {
            super::conflict_gate::require_none(ctx, cid, &[old], *tip)?;
        }
        // every own commit carries `Stw-Id`; `stw change save` adds a missing one
        let base = update.change.base()?;
        for tip in &tips {
            super::trailer::require_all(ctx, cid, base, *tip, Some(old))?;
        }
    }
    // every way from here closes the Change, also the one for work that the target or its upstream already has
    for stand in [&change, &update.change] {
        super::conflict_gate::require_no_open(ctx, cid, stand, old)?;
    }
    if options.reviewed && contained {
        return Err(Refusal::new(
            "reviewed-land-needs-fast-forward",
            "the target already contains the Change's work",
            look,
        ));
    }
    let mut head = tips[0];
    let mut checkout = None;
    let mut plan = None;
    let mut upstream_ff: Option<(String, ObjectId)> = None;
    if let Err((tip, why)) = &proved {
        if !target.local {
            return Err(Refusal::new(
                "not-landed",
                format!(
                    "no proof that {} is in {}: {why}; stw never moves a remote-tracking branch",
                    short(&tip.to_string()),
                    target.name
                ),
                look,
            ));
        }
        if tips.len() > 1 {
            return Err(Refusal::new(
                super::proof::SEVERAL_WORK_HEADS,
                format!("change {cid} has {} unrelated work heads", tips.len()),
                look,
            ));
        }
        if let Some((upstream, there)) = landed_upstream(ctx, &target, &tips)? {
            // the local target is behind the branch that has the work: it takes that tip (a fast-forward,
            // with the same compare-and-swap as a landing) and the change closes; stw does not push
            let behind = is_ancestor(&ctx.repo, old, there)?;
            if !behind || lease.is_some() || options.reviewed {
                let why = if !behind {
                    format!(
                        "{} has commits that {upstream} lacks (it diverged)",
                        target.name
                    )
                } else {
                    "a landing with --expect-target or --reviewed does not move it".to_string()
                };
                return Err(Refusal::new(
                    "landed-upstream",
                    format!(
                        "the work is already in {upstream}, but not in {}: {why}; bring {} up to {upstream} first",
                        target.name, target.name
                    ),
                    "stw sync",
                ));
            }
            upstream_ff = Some((upstream, there));
            head = there;
        }
        // the worktree and the checks matter only for work that moves
        if upstream_ff.is_some() {
        } else if let Some((ws, admin)) = place.here() {
            if ctx.head_of(admin)?.0 != Some(head) {
                // also what a `land` that was killed between its rebase and the record leaves
                return Err(Refusal::new(
                    "worktree-not-at-work-head",
                    format!(
                        "{} is not at the work head; check it out first: git -C {} checkout --detach {head}",
                        ws.display(),
                        ws.display(),
                    ),
                    look,
                ));
            }
        } else if !options.checks.is_empty() {
            return Err(Refusal::new(
                "no-worktree",
                format!("{cid} has no worktree to run the checks in"),
                look,
            ));
        }
        checkout = target_checkout(ctx, &target)?;
        if let Some(dir) = &checkout {
            if options.reviewed && !options.stack && !options.dry_run {
                return Err(checked_out_lease(&target));
            }
            if options.stack {
                require_stack_checkout(ctx, &target, dir, old, head)?;
            } else if lease.is_some() {
                require_clean_for(ctx, &target, dir, old, head)?;
            }
        }
    }
    let passed = if !contained && upstream_ff.is_none() {
        super::rebase::require_clear(ctx, &update.change, &target, old)?
    } else {
        Default::default()
    };
    // what closing would refuse is refused before anything moves
    let removal = close::preflight(ctx, &update.change, &place, false, false)?;
    if !contained && !is_ancestor(&ctx.repo, old, head)? {
        plan = Some(plan_rebase(
            ctx,
            &update.change,
            &place,
            head,
            old,
            &target,
            reviewed.is_some(),
        )?);
    }

    let public_record =
        super::local_review::public_result(ctx, &change, options.changelog.entry())?;
    let changelog = public_record["changelog"].clone();
    // Without an entry or a verdict there is nothing to publish. The private
    // membership record of an ordinary landing must stay local.
    let publish = public_record.get("changelog").is_some() || public_record.get("review").is_some();
    if publish {
        close::check_public(ctx, cid, &public_record)?;
    }
    if options.dry_run {
        let mut report = Report::new("planned");
        // after a rebase only the own commits are on the target
        let list = commits(ctx, plan.as_ref().map_or(old, |p| p.from), head)?;
        report.text = if let Some((upstream, _)) = &upstream_ff {
            format!(
                "the work is in {upstream} already: would fast-forward {} from {} to {} and close {cid}\ncommits: {}\n",
                target.name,
                short(&old.to_string()),
                short(&head.to_string()),
                list.len()
            )
        } else if contained {
            format!(
                "{cid} is in {} already: land would only close it\n",
                target.name
            )
        } else {
            format!(
                "would move {} from {} to {}{}\ncommits: {}\n",
                target.name,
                short(&old.to_string()),
                short(&head.to_string()),
                if plan.is_some() {
                    " after a rebase"
                } else {
                    ""
                },
                list.len()
            )
        };
        if let Ok(proof) = &proved {
            let _ = writeln!(report.text, "proof: {proof}");
        }
        if let Some(dir) = checkout.as_ref().filter(|_| !contained) {
            if options.reviewed && !options.stack {
                report
                    .text
                    .push_str("the target is checked out; reviewed apply would be refused\n");
            } else {
                let _ = writeln!(
                    report.text,
                    "would fast-forward the checked-out branch in {}",
                    dir.display()
                );
            }
        }
        super::changelog::report(&mut report, changelog);
        report.text.push_str("nothing was written\n");
        report.field("id", json!(cid));
        report.field("target", json!(target.name));
        report.field("target_ref", json!(target.refname));
        report.field(
            "work_heads",
            json!(tips.iter().map(ToString::to_string).collect::<Vec<_>>()),
        );
        report.field(
            "proof",
            proved.as_ref().ok().cloned().unwrap_or(Value::Null),
        );
        report.field(
            "lease_apply_supported",
            json!((checkout.is_none() || !options.reviewed || options.stack) && plan.is_none()),
        );
        report.field("checkout", json!(checkout.as_deref().map(p2s)));
        report.field("head", json!(head.to_string()));
        report.field("moved_from", json!(old.to_string()));
        report.field("would_move", json!(!contained));
        report.field("rebase_needed", json!(plan.is_some()));
        report.field("commits", json!(list));
        let checks = if contained || upstream_ff.is_some() {
            &[][..]
        } else {
            &options.checks[..]
        };
        report.field("would_check", json!(checks));
        super::rebase::note_passed(&mut report, &passed);
        return Ok(report);
    }

    let mut change = write_update(ctx, &change, &update)?;
    let mut rebased: Vec<Value> = Vec::new();
    let mut ran = Vec::new();
    let mut checks_run = Vec::new();
    let mut review_evidence = None;
    let mut moved = false;
    let mut moved_via = None;
    let mut removal = Some(removal);
    let moving = (|| -> Result<()> {
        if contained {
            return Ok(());
        }
        let mut attempts = 0;
        loop {
            attempts += 1;
            if attempts > ATTEMPTS {
                return Err(Refusal::new(
                    "target-moved",
                    format!(
                        "{} kept moving: gave up after {ATTEMPTS} attempts; nothing moved",
                        target.name
                    ),
                    format!("stw change land {cid}"),
                ));
            }
            if is_ancestor(&ctx.repo, head, old)? {
                return Ok(());
            }
            if !is_ancestor(&ctx.repo, old, head)? {
                let plan = match plan.take() {
                    Some(plan) if plan.onto == old => plan,
                    _ => plan_rebase(ctx, &change, &place, head, old, &target, reviewed.is_some())?,
                };
                let (ws, admin) = place.here().ok_or_else(|| Refusal::failed("no worktree"))?;
                if crate::signals::stopped() {
                    return Err(Refusal::interrupted());
                }
                change = rebase(ctx, &change, ws, admin, plan)?;
                rebased.push(
                    json!({"old": head.to_string(), "new": change.head.to_string(),
                    "onto": old.to_string()}),
                );
                head = change.head;
            }
            if let Some((ws, admin)) = place.here() {
                let checks = if upstream_ff.is_some() {
                    &[][..]
                } else {
                    &options.checks[..]
                };
                ran = run_checks(ctx, cid, ws, admin, head, checks)?;
                // A moving target may require the checks again on a different commit.
                checks_run.extend(checks.iter().map(
                    |command| json!({"command":command, "commit":head.to_string(), "ok":true}),
                ));
            }
            removal = Some(close::preflight(ctx, &change, &place, false, false)?);
            let _repository = ctx.repo_lock()?;
            if crate::signals::stopped() {
                return Err(Refusal::interrupted());
            }
            if reviewed.is_some() {
                let latest = close::unsaved(ctx, &change, &place)?;
                require_reviewed(&work_heads(ctx, &latest.change)?, reviewed, cid)?;
            }
            let current = ctx.reference(&target.refname)?;
            if let Some(expected) = lease {
                target_lease(&target, expected, current)?;
                let checkout = target_checkout(ctx, &target)?;
                if let Some(dir) = checkout.as_ref().filter(|_| !options.stack) {
                    if options.reviewed {
                        return Err(checked_out_lease(&target));
                    }
                    // the ref and the files of the one work tree that has the branch move together
                    require_clean_for(ctx, &target, &dir, expected, head)?;
                    if !move_target(ctx, &target, Some(&dir), expected, head)? {
                        return target_lease(&target, expected, ctx.reference(&target.refname)?);
                    }
                    moved = true;
                    moved_via = Some(format!("merge --ff-only in {}", dir.display()));
                    return Ok(());
                }
                let mut updates = vec![(target.refname.clone(), Some(expected), Some(head))];
                if options.reviewed {
                    let (review_ref, review_meta, change_meta, evidence) =
                        super::local_review::reviewed_landing(ctx, cid, expected, head)?;
                    review_evidence = Some(evidence);
                    // Lease all three saved values in the same transaction as the target.
                    updates.push((review_ref, Some(review_meta), Some(review_meta)));
                    updates.push((
                        format!("{}{cid}/head", super::store::LIVE),
                        Some(head),
                        Some(head),
                    ));
                    updates.push((
                        format!("{}{cid}/meta", super::store::LIVE),
                        Some(change_meta),
                        Some(change_meta),
                    ));
                    crate::journal::pause_point("before-reviewed-land-refs");
                }
                if let Some(dir) = checkout.as_deref() {
                    advance_stack_checkout(ctx, &target, dir, expected, head, &updates)?;
                    moved_via = Some(format!("leased fast-forward in {}", dir.display()));
                } else {
                    ctx.update_refs(&updates)?;
                    moved_via = Some("ref compare-and-swap".into());
                }
                moved = true;
                return Ok(());
            }
            if current != Some(old) {
                old = require_forward(ctx, &target, old, current)?;
                continue;
            }
            let checkout = target_checkout(ctx, &target)?;
            // the rebase dropped every commit: the target has the content already
            if head == old {
                return Ok(());
            }
            if move_target(ctx, &target, checkout.as_deref(), old, head)? {
                moved = true;
                moved_via = Some(match &checkout {
                    Some(dir) => format!("merge --ff-only in {}", dir.display()),
                    None => "ref update".to_string(),
                });
                return Ok(());
            }
            old = require_forward(ctx, &target, old, ctx.reference(&target.refname)?)?;
        }
    })();
    if let Err(mut refusal) = moving {
        if !checks_run.is_empty() && refusal.exit == crate::error::exit::USAGE {
            refusal.failed = true;
            refusal.exit = crate::error::exit::FAILED;
        }
        if update.changed {
            refusal.writes = vec!["local-ref", "file"];
        }
        if let Some(first) = rebased.first() {
            let _ = write!(
                refusal.message,
                "; {cid} stays rebased, the old head {} is kept",
                first["old"].as_str().map_or("", short)
            );
            refusal.writes = vec!["local-ref", "worktree", "file"];
        }
        return Err(refusal);
    }

    // the landing is proved again against what the target holds now, then the change closes
    let finish = close_recovery_hint(&cid, &target.name, &changelog);
    let closed = (|| -> Result<(Value, close::Closed)> {
        if crate::signals::stopped() {
            return Err(Refusal::interrupted());
        }
        let _repository = if lease.is_some() {
            Some(ctx.repo_lock()?)
        } else {
            None
        };
        let current = ctx.reference(&target.refname)?;
        if let Some(expected) = lease {
            target_lease(&target, if moved { head } else { expected }, current)?;
        }
        let current = current.ok_or_else(|| Refusal::failed(format!("{} is gone", target.name)))?;
        let update = close::unsaved(ctx, &change, &place)?;
        let tips = work_heads(ctx, &update.change)?;
        let tips = tips_of_a_closing(ctx, &change, &update.change, tips, reviewed, current)?;
        require_reviewed(&tips, reviewed, cid)?;
        let change = write_update(ctx, &change, &update)?;
        let proof = prove_all(ctx, &tips, current)?.map_err(|(tip, why)| {
            Refusal::new(
                "no-landing-proof",
                format!("{} does not have {tip}: {why}", target.name),
                format!("stw change show {cid}"),
            )
        })?;
        let removal = match removal.take() {
            Some(removal) if !update.changed => removal,
            _ => close::preflight(ctx, &change, &place, false, false)?,
        };
        // the record keeps the target: `change absorb` never rewrites a branch that Changes land in
        let mut recorded = proof.clone();
        recorded["target_ref"] = json!(target.refname);
        let closed = close::close(
            ctx,
            change,
            &place,
            removal,
            close::Ending {
                public_record: publish.then_some(public_record),
                status: "landed",
                proof: Some(recorded),
                landing: Some(close::Landing {
                    transition: moved.then_some((old, head)),
                    checks: checks_run,
                    review: review_evidence,
                }),
                reason: None,
                expires_days: options.expires_days,
            },
        )?;
        Ok((proof, closed))
    })();
    let (proof, closed) = match closed {
        Ok(done) => done,
        Err(mut refusal) => {
            if moved {
                let (action, next) = if refusal.code == "review-outdated" || lease.is_some() {
                    ("inspect with", format!("stw change show {cid}"))
                } else {
                    ("finish with", finish)
                };
                refusal.message = format!(
                    "{} has moved to {head}, but closing {cid} did not finish: {}: {}; {action} `{next}`",
                    target.name, refusal.code, refusal.message
                );
                if refusal.code != "interrupted" {
                    refusal.code = "close-failed";
                }
                refusal.next = next;
                refusal.writes = vec!["local-ref"];
            }
            return Err(refusal);
        }
    };

    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    let way_back = format!("stw change reopen {cid}");
    if moved {
        let _ = writeln!(
            report.text,
            "landed {cid}: {} {} -> {}",
            target.name,
            short(&old.to_string()),
            short(&head.to_string())
        );
        if let Some((upstream, _)) = &upstream_ff {
            let _ = writeln!(
                report.text,
                "the work was in {upstream} already: {} took its tip, nothing was pushed",
                target.name
            );
        }
    } else {
        let _ = writeln!(
            report.text,
            "closed {cid}: its work is in {} already",
            target.name
        );
        if older_heads_left {
            report
                .text
                .push_str("other saved heads stay in refs/stw/recovery\n");
        }
    }
    for r in &rebased {
        let _ = writeln!(
            report.text,
            "rebased {} -> {}",
            r["old"].as_str().map_or("", short),
            r["new"].as_str().map_or("", short)
        );
    }
    if ran.is_empty() {
        report.text.push_str("no check ran\n");
    }
    if moved {
        report.text.push_str("no git hook ran\n");
    }
    super::changelog::report(&mut report, changelog);
    report.text.push_str(&closed.text());
    if moved {
        let _ = writeln!(
            report.text,
            "way back: {way_back} opens the change again; {} stays at {} (it was {old}); nothing was pushed",
            target.name,
            short(&head.to_string())
        );
    } else {
        let _ = writeln!(report.text, "way back: {way_back}");
    }
    report.next(way_back, "open the change again");
    let list = commits(ctx, old, head)?;
    report.field("id", json!(cid));
    report.field("target", json!(target.name));
    report.field("target_ref", json!(target.refname));
    report.field("expect_target", json!(options.expect_target));
    report.field("moved", json!(moved));
    report.field("other_heads_kept", json!(older_heads_left));
    report.field("moved_from", json!(old.to_string()));
    report.field(
        "moved_to",
        json!(if moved { head } else { old }.to_string()),
    );
    report.field("via", json!(moved_via));
    report.field(
        "upstream",
        json!(upstream_ff.as_ref().map(|(name, _)| name)),
    );
    report.field("commits", json!(list));
    report.field("rebased", json!(rebased));
    report.field("checks", json!(ran));
    report.field("expect_head", json!(options.expect_head));
    report.field("proof", proof);
    for (key, value) in closed.to_json().as_object().into_iter().flatten() {
        report.field(key, value.clone());
    }
    super::rebase::note_passed(&mut report, &passed);
    Ok(report)
}

pub(super) fn require_prepare_worktree(
    ctx: &Ctx,
    ws: &Path,
    admin: &Path,
    head: ObjectId,
    look: &str,
) -> Result<()> {
    if admin.join("locked").exists()
        || OPERATION_MARKERS
            .iter()
            .any(|marker| admin.join(marker).exists())
    {
        return Err(Refusal::new(
            "worktree-busy",
            "the worktree is locked or has a Git operation in progress",
            look,
        ));
    }
    if ctx.head_of(admin)? != (Some(head), None) {
        return Err(Refusal::new(
            "unsaved-head",
            "the worktree must be detached at the saved head",
            look,
        ));
    }
    let status = git_runner::shared()
        .run(ws, Op::Worktree(WorktreeOp::StatusAll))
        .map_err(|error| Refusal::failed(format!("git status: {error}")))?;
    if !status.stdout.is_empty() {
        return Err(Refusal::new(
            "uncommitted-work",
            "the worktree has tracked or untracked changes",
            look,
        ));
    }
    Ok(())
}

pub fn prepare(
    ctx: &Ctx,
    cid: &str,
    into: &str,
    expected_head: &str,
    expected_target: &str,
) -> Result<Report> {
    let look = format!("stw change show {cid}");
    if !into.starts_with("refs/heads/") && !into.starts_with("refs/remotes/") {
        return Err(Refusal::usage(
            "target-ref-required",
            "--into requires a full branch ref",
            &look,
        ));
    }
    let old = ObjectId::from_hex(expected_target.as_bytes()).map_err(|_| {
        Refusal::usage(
            "short-target-sha",
            "--expect-target needs the full commit id",
            &look,
        )
    })?;
    let expected_head = super::full_id(expected_head)?;
    let change = ctx.load(cid)?;
    super::require_open(&change)?;
    super::meta::require_not_postponed(&change)?;
    require_reviewed(&[change.head], Some(expected_head), cid)?;
    require_readable_target(ctx, Some(into))?;
    let target = target(ctx, Some(into))?;
    target_lease(&target, old, ctx.reference(&target.refname)?)?;
    super::trailer::require_all(ctx, cid, change.base()?, change.head, Some(old))?;
    let place = close::place(ctx, &change)?;
    let (ws, admin) = place.here().ok_or_else(|| {
        Refusal::new("no-worktree", "prepare requires the Change worktree", &look)
    })?;
    require_prepare_worktree(ctx, ws, admin, change.head, &look)?;
    if close::unsaved(ctx, &change, &place)?.changed {
        return Err(Refusal::new(
            "unsaved-head",
            "save the worktree before preparing it",
            &look,
        ));
    }
    let tips = work_heads(ctx, &change)?;
    let proof = prove_all(ctx, &tips, old)?
        .ok()
        .filter(|_| !tips.is_empty());
    let mut passed = Default::default();
    let mut report = Report::new("done");
    let mut head = change.head;
    let mut carry = None;
    let disposition = if tips.is_empty() {
        "no-work"
    } else if proof.is_some() {
        super::conflict_gate::require_no_open(ctx, cid, &change, old)?;
        "already-integrated"
    } else {
        require_reviewed(&tips, Some(change.head), cid)?;
        super::conflict_gate::require_none(ctx, cid, &[old], change.head)?;
        passed = super::rebase::require_clear(ctx, &change, &target, old)?;
        if !target.local {
            return Err(Refusal::new(
                "not-landed",
                "a remote-tracking ref can only prove integration",
                &look,
            ));
        }
        let plan = if is_ancestor(&ctx.repo, old, head)? {
            None
        } else {
            super::local_review::protect_clear(ctx, &change, "prepare")?;
            Some(plan_rebase(
                ctx, &change, &place, head, old, &target, false,
            )?)
        };
        let _repository = ctx.repo_lock()?;
        require_prepare_worktree(ctx, ws, admin, head, &look)?;
        target_lease(&target, old, ctx.reference(&target.refname)?)?;
        if let Some(plan) = plan {
            if crate::signals::stopped() {
                return Err(Refusal::interrupted());
            }
            head = rebase(ctx, &change, ws, admin, plan)?.head;
            report.writes = vec!["local-ref", "worktree", "file"];
            carry = super::local_review::carry_after_rewrite(ctx, cid);
            "rebased"
        } else {
            "unchanged"
        }
    };
    let target_unchanged = ctx.reference(&target.refname)? == Some(old);
    let ready = matches!(disposition, "rebased" | "unchanged") && head != old && target_unchanged;
    let list = if ready {
        commits(ctx, old, head)?
    } else {
        Vec::new()
    };
    let range = ready.then(|| format!("{old}..{head}"));
    report.text = format!(
        "{cid}: {disposition}\nhead: {head}\ntarget: {} at {old}\n",
        target.refname
    );
    if let Some(row) = &carry {
        report.text.push_str(&super::carry_line(row));
        report.field("carry", row.clone());
    }
    if let Some(range) = &range {
        let _ = writeln!(report.text, "landing range for review: {range}");
        let target_ref = target.refname.replace('\'', "'\\''");
        let command = format!(
            "stw review start {cid} --expect-head {head} --base {old} --into '{target_ref}'"
        );
        let _ = writeln!(report.text, "request review: {command}");
        report.next(
            command,
            "request review of the prepared exact head and target",
        );
        report.field(
            "review_start",
            json!([
                "stw",
                "review",
                "start",
                cid,
                "--expect-head",
                head.to_string(),
                "--base",
                old.to_string(),
                "--into",
                target.refname,
            ]),
        );
    }
    report.field("id", json!(cid));
    report.field("disposition", json!(disposition));
    report.field("previous_head", json!(change.head.to_string()));
    report.field("head", json!(head.to_string()));
    report.field("target", json!(old.to_string()));
    report.field("target_ref", json!(target.refname));
    report.field("target_unchanged", json!(target_unchanged));
    report.field("landing_range", json!(range));
    report.field("commits", json!(list));
    report.field("proof", json!(proof));
    super::rebase::note_passed(&mut report, &passed);
    Ok(report)
}

pub(super) fn saved_before_refusal(
    ctx: &Ctx,
    typed: &str,
    save: &Value,
) -> crate::error::Result<Value> {
    use stw_model::{change as wire, ChangeId};
    let change = ctx
        .resolve(typed)
        .map_err(|why| crate::error::Error::repository(why.message))?;
    let auto_save = serde_json::from_value(save.clone())
        .map_err(|why| crate::error::Error::repository(why.to_string()))?;
    let saved = wire::SavedBeforeRefusal {
        change: ChangeId(change),
        auto_save,
    };
    serde_json::to_value(wire::Land {
        items: vec![wire::LandResult {
            repo: crate::output::model_repo(&ctx.repo)?,
            dry_run: false,
            changes: vec![wire::LandingEntry::Saved(Box::new(saved))],
        }],
    })
    .map_err(|why| crate::error::Error::repository(why.to_string()))
}

/// Records are read after the operation as an automatic save can have made a new patch set.
pub(super) fn write_result(ctx: &Ctx, report: &Report) -> crate::error::Result<Value> {
    use crate::error::{Error, Result};
    use stw_model::{change as wire, ChangeId, CommitId, PatchSetId, RefName, Time, WrittenChange};
    let record_error = |why: Refusal| Error::repository(why.message);
    let dry_run = report.outcome == "planned";
    let mut changes = Vec::new();
    let single = Value::Object(report.fields.clone());
    let steps = single["steps"]
        .as_array()
        .map_or_else(|| std::slice::from_ref(&single), Vec::as_slice);
    for step in steps {
        let cid = step["id"]
            .as_str()
            .ok_or_else(|| Error::repository("missing landing id"))?;
        let change = ctx.load(cid).map_err(record_error)?;
        let numbers = super::store::PatchNumbers::read(&change);
        let patch_set = numbers
            .current
            .and_then(|head| numbers.numbers.get(head))
            .map(|n| PatchSetId(format!("{cid}/{n}")));
        let moves = step["moved"] == true || step["would_move"] == true;
        let (before, after) = if moves {
            (
                step["moved_from"].as_str().map(|s| CommitId(s.into())),
                step["moved_to"]
                    .as_str()
                    .or_else(|| step["head"].as_str())
                    .map(|s| CommitId(s.into())),
            )
        } else {
            (None, None)
        };
        let written = WrittenChange {
            change: ChangeId(cid.into()),
            before,
            after,
            base: Some(CommitId(change.base().map_err(record_error)?.to_string())),
            patch_set,
        };
        let commits = step["commits"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|row| -> Result<_> {
                let hash = row["sha"].as_str().unwrap_or_default();
                let object = ctx
                    .repo
                    .find_commit(super::full_id(hash).map_err(record_error)?)?;
                let author = object.author()?;
                let stamp = author
                    .time()
                    .map_err(|why| Error::repository(why.to_string()))?;
                Ok(wire::Commit {
                    hash: CommitId(hash.into()),
                    title: row["subject"].as_str().unwrap_or_default().into(),
                    author: author.name.to_string(),
                    at: Time::from_seconds(stamp.seconds)
                        .map_err(|why| Error::repository(why.to_string()))?,
                })
            })
            .collect::<Result<Vec<_>>>()?;
        let checks = step["checks"]
            .as_array()
            .or_else(|| step["would_check"].as_array())
            .into_iter()
            .flatten()
            .map(|check| wire::LandingCheck {
                command: check
                    .as_str()
                    .or_else(|| check["command"].as_str())
                    .unwrap_or_default()
                    .into(),
                commit: check["head"].as_str().map(|value| CommitId(value.into())),
                ok: check["exit"].as_i64().map(|code| code == 0),
            })
            .collect();
        let landing = wire::LandingStep {
            target: RefName(step["target_ref"].as_str().unwrap_or_default().into()),
            checks,
            work_heads: step["work_heads"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|id| CommitId(id.into()))
                .collect(),
            lease_apply_supported: step["lease_apply_supported"].as_bool(),
            worktree_removed: step["worktree_removed"].as_bool(),
        };
        let disposition = if let Some(kind) = step["proof"]["kind"].as_str() {
            kind
        } else if step["rebased"]
            .as_array()
            .is_some_and(|pairs| !pairs.is_empty())
        {
            "rebased"
        } else {
            "fast-forward"
        };
        changes.push(wire::LandingEntry::Landed(Box::new(wire::LandedChange {
            auto_save: serde_json::from_value(step["auto_save"].clone())
                .map_err(|why| Error::repository(why.to_string()))?,
            change: written.change,
            before: written.before,
            after: written.after,
            base: written.base,
            patch_set: written.patch_set,
            landing,
            commits,
            carry: step["proof"]
                .as_object()
                .map(|_| landing_proof(&step["proof"])),
            changelog: serde_json::from_value(step["changelog"].clone())
                .map_err(|why| Error::repository(why.to_string()))?,
            upstream: step["upstream"].as_str().map(|name| RefName(name.into())),
            unowned_commits: step["unowned_commits"].as_u64().unwrap_or_default() as usize,
            unlisted: serde_json::from_value(step["unlisted"].clone())
                .map_err(|why| Error::repository(why.to_string()))?,
            left_out: step["left_out"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|name| ChangeId(name.into()))
                .collect(),
            claim_released: step["claim_released"]
                .as_object()
                .map(|_| -> Result<_> {
                    let claim = &step["claim_released"];
                    let since = claim["since"]
                        .as_str()
                        .and_then(crate::github::parse_utc)
                        .or_else(|| claim["since"].as_i64())
                        .ok_or_else(|| Error::repository("claim lacks creation time"))?;
                    Ok(wire::Claim {
                        actor: claim["actor"]
                            .as_str()
                            .or(claim["agent"].as_str())
                            .unwrap_or_default()
                            .into(),
                        model: claim["model"]
                            .as_str()
                            .filter(|s| !s.is_empty())
                            .map(String::from),
                        role: claim["role"].as_str().unwrap_or_default().into(),
                        since: Time::from_seconds(since)
                            .map_err(|why| Error::repository(why.to_string()))?,
                    })
                })
                .transpose()?,
            disposition: disposition.into(),
            rebased: step["rebased"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|edge| wire::RebasePair {
                    before: CommitId(edge["old"].as_str().unwrap_or_default().into()),
                    after: CommitId(edge["new"].as_str().unwrap_or_default().into()),
                })
                .collect(),
            rebase_needed: step["rebase_needed"] == true,
            other_heads_kept: step["other_heads_kept"] == true,
        })));
    }
    let repo = crate::output::model_repo(&ctx.repo)?;
    serde_json::to_value(wire::Land {
        items: vec![wire::LandResult {
            repo,
            dry_run,
            changes,
        }],
    })
    .map_err(|why| Error::repository(why.to_string()))
}

fn landing_proof(proof: &Value) -> stw_model::change::LandingProof {
    stw_model::change::LandingProof {
        kind: proof["kind"].as_str().unwrap_or_default().into(),
        against: proof["against"]
            .as_str()
            .map(|value| stw_model::CommitId(value.into())),
        commits: proof["commits"].as_u64().map(|n| n as usize),
        paths: proof["paths"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        proofs: proof["proofs"]
            .as_array()
            .into_iter()
            .flatten()
            .map(landing_proof)
            .collect(),
    }
}

fn close_recovery_hint(cid: &str, target: &str, changelog: &Value) -> String {
    use std::fmt::Write as _;
    let mut finish = format!("stw change land {cid} --into {}", shell_word(target));
    if let Some(text) = changelog["text"].as_str() {
        let _ = write!(finish, " --changelog={}", shell_word(text));
    } else if changelog["skip"] == true {
        finish.push_str(" --changelog-skip");
    }
    finish
}

#[cfg(test)]
mod recovery_hint_tests {
    #[test]
    fn close_hint_preserves_target_branch() {
        for target in ["main", "owner's", "branch'xy'z"] {
            let command = super::close_recovery_hint("CHANGE", target, &serde_json::json!({}));
            let words = crate::cli::next_command_tests::next_command_words(&command).unwrap();
            assert_eq!(words[5], target, "{command}");
        }
    }

    #[test]
    fn close_hint_preserves_changelog_starting_with_dash() {
        for value in ["-documentation", "--help", "owner's notes"] {
            let command =
                super::close_recovery_hint("CHANGE", "main", &serde_json::json!({"text": value}));
            assert!(
                crate::cli::next_command_tests::next_command_parses(&command),
                "{command}"
            );
            let words = crate::cli::next_command_tests::next_command_words(&command).unwrap();
            assert_eq!(words[6], format!("--changelog={value}"));
        }
    }

    #[test]
    fn close_hint_parses_with_changelog_variants() {
        for value in [
            serde_json::json!({}),
            serde_json::json!({"skip": true}),
            serde_json::json!({"text": "two words and owner's quote"}),
        ] {
            let command = super::close_recovery_hint("CHANGE", "main", &value);
            assert!(
                crate::cli::next_command_tests::next_command_parses(&command),
                "{command}"
            );
        }
    }
}
