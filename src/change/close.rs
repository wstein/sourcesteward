//! Closing a change (`abandon`, and the end of `land`) and the way back (`reopen`). Abandoning moves the whole
//! worktree to the trash (`.worktrees/.trash/<id>-<date>`, see `trash.rs`) with `git worktree move`; nothing
//! is copied or deleted, and a run that fails or is interrupted moves it back. Every refusal that can be
//! known comes before the first change. Closings of older versions left copies of the ignored files in
//! `<common>/stw/changes/<id>.ignored/`; `reopen` still restores them.
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{now, Change, Ctx, RefUpdate, Worktree, CLOSED, LIVE};
use super::{edges, trash, Refusal, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::output::p2s;

pub const DEFAULT_EXPIRY_DAYS: u64 = 14;

/// Files of the git dir that say that an operation is open in a worktree.
pub const OPERATION_MARKERS: [&str; 7] = [
    "rebase-merge",
    "rebase-apply",
    "MERGE_HEAD",
    "CHERRY_PICK_HEAD",
    "REVERT_HEAD",
    "BISECT_LOG",
    "sequencer",
];

fn run(dir: &Path, op: WorktreeOp) -> std::result::Result<String, git_runner::GitError> {
    git_runner::shared()
        .run(dir, Op::Worktree(op))
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The NUL separated output of a git call, as bytes (a file name need not be UTF-8).
pub(super) fn names(dir: &Path, op: WorktreeOp) -> Result<Vec<PathBuf>> {
    let out = git_runner::shared()
        .run(dir, Op::Worktree(op))
        .map_err(|e| Refusal::failed(format!("git in {}: {e}", dir.display())))?;
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| PathBuf::from(OsStr::from_bytes(n)))
        .collect())
}

/// Where the worktree of a change is.
pub enum Place {
    Here {
        path: PathBuf,
        admin: PathBuf,
    },
    /// The folder is gone; `admin` is its git dir when git has not pruned it.
    Gone {
        admin: Option<PathBuf>,
    },
}

impl Place {
    pub fn here(&self) -> Option<(&Path, &Path)> {
        match self {
            Place::Here { path, admin } => Some((path, admin)),
            Place::Gone { .. } => None,
        }
    }

    fn admin(&self) -> Option<&Path> {
        match self {
            Place::Here { admin, .. } => Some(admin),
            Place::Gone { admin } => admin.as_deref(),
        }
    }
}

/// The worktree of an open change, or the refusal of a folder that must not be touched.
pub fn place(ctx: &Ctx, change: &Change) -> Result<Place> {
    let look = format!("stw change show {}", change.id);
    if change.slot().is_some() {
        return Err(Refusal::new(
            "slot-not-supported",
            format!(
                "{} is in a slot of the change spike; this version does not return slots",
                change.id
            ),
            look,
        ));
    }
    Ok(match ctx.worktree_state(change) {
        Worktree::Ok { path, admin } => Place::Here { path, admin },
        Worktree::None => {
            let admin = ctx
                .worktree_of(change)
                .and_then(|path| ctx.registered_admin(&path))
                .filter(|admin| ctx.marker_names(admin, change));
            Place::Gone { admin }
        }
        state => {
            return Err(Refusal::new(
                "worktree-foreign",
                format!(
                    "the worktree of {} is not the one stw made ({}); not touching it",
                    change.id,
                    state.label()
                ),
                look,
            ))
        }
    })
}

/// A change as its worktree holds it: the recorded one plus what was never saved.
pub fn unsaved(ctx: &Ctx, change: &Change, place: &Place) -> Result<edges::Update> {
    super::resolve::require_closed(ctx, change)?;
    if change.moved_outside() {
        return Err(Refusal::new(
            "moved-since",
            format!(
                "the head ref of {} moved outside stw; check it, then save with --expect-head {}",
                change.id, change.head
            ),
            format!("stw change show {}", change.id),
        ));
    }
    let Some(admin) = place.admin() else {
        return Ok(edges::Update::none(change));
    };
    let log = edges::reflog(admin);
    let head = ctx.head_of(admin)?.0.unwrap_or(change.head);
    let mut update = edges::update(ctx, change, head, &log)?;
    update.mark_detected();
    Ok(update)
}

const KEPT: &str = "worktree kept";

/// What `preflight` found out.
#[derive(Default)]
pub struct Removal {
    pub process_check: &'static str,
    /// What `git status` shows and goes to the trash with the worktree (only with `abandon --discard`).
    pub uncommitted: Vec<String>,
}

/// Every refusal of closing that can be known before anything changes.
pub fn preflight(
    ctx: &Ctx,
    change: &Change,
    place: &Place,
    discard: bool,
    moving: bool,
) -> Result<Removal> {
    let Some((ws, admin)) = place.here() else {
        return Ok(Removal {
            process_check: "no worktree",
            uncommitted: Vec::new(),
        });
    };
    let cid = &change.id;
    let look = format!("stw change show {cid}");
    let refuse = |code, message: String| Err(Refusal::new(code, message, look.clone()));
    if moving
        && std::env::current_dir()
            .and_then(|d| d.canonicalize())
            .is_ok_and(|d| d.starts_with(ws))
    {
        return Err(Refusal::new(
            "caller-in-worktree",
            format!("leave {} first; closing removes it", ws.display()),
            format!(
                "stw change show {cid} -C {}",
                crate::oplog::undo_plan::shell_word(&ctx.main.to_string_lossy())
            ),
        ));
    }
    if admin.join("locked").exists() {
        return refuse(
            "worktree-locked",
            format!("{} is locked (`git worktree lock`)", ws.display()),
        );
    }
    if let Some(marker) = OPERATION_MARKERS.iter().find(|m| admin.join(m).exists()) {
        return refuse(
            "operation-in-progress",
            format!(
                "{marker} is present in {}; finish or abort it",
                ws.display()
            ),
        );
    }
    if let (_, Some(branch)) = ctx.head_of(admin)? {
        return refuse(
            "worktree-on-branch",
            format!("{} is on {branch}; worktrees stay detached", ws.display()),
        );
    }
    // what `git status` does not show
    let repo = crate::repo::open(ws)?;
    let index = repo
        .index_or_empty()
        .map_err(|e| Refusal::failed(e.to_string()))?;
    for entry in index.entries() {
        let path = entry.path(&index);
        if entry.mode == gix::index::entry::Mode::COMMIT {
            let dir = ws.join(OsStr::from_bytes(path));
            if fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some()) {
                return refuse(
                    "submodule-initialized",
                    format!("the submodule folder {path} is not empty"),
                );
            }
        }
        use gix::index::entry::Flags;
        if entry
            .flags
            .intersects(Flags::SKIP_WORKTREE | Flags::ASSUME_VALID)
        {
            return refuse(
                "index-flags",
                format!(
                    "{path} is marked skip-worktree or assume-unchanged, which hides its changes"
                ),
            );
        }
    }
    if repo.config_snapshot().boolean("core.sparseCheckout") == Some(true) {
        return refuse(
            "sparse-checkout",
            format!("{} is a sparse checkout", ws.display()),
        );
    }
    let dirty = names(ws, WorktreeOp::StatusAll)?;
    if !dirty.is_empty() && !discard {
        let shown: Vec<String> = dirty.iter().take(10).map(|p| p2s(p)).collect();
        return refuse(
            "uncommitted-work",
            format!(
                "{} holds uncommitted or untracked work ({}); commit or remove it",
                ws.display(),
                shown.join(", ")
            ),
        );
    }
    if !moving {
        return Ok(Removal {
            process_check: KEPT,
            uncommitted: Vec::new(),
        });
    }
    let (running, process_check) = processes_in(ws);
    if !running.is_empty() {
        let pids: Vec<String> = running.iter().map(u32::to_string).collect();
        return refuse(
            "process-running",
            format!("processes work in {}: {}", ws.display(), pids.join(", ")),
        );
    }

    Ok(Removal {
        process_check,
        uncommitted: dirty.iter().map(|p| p2s(p)).collect(),
    })
}

/// A copy of an older version, read without following a link.
#[derive(Default)]
struct Walk {
    files: Vec<PathBuf>,
    nested: Vec<PathBuf>,
}

impl Walk {
    fn visit(&mut self, root: &Path, rel: &Path) {
        // a file that vanishes while it is looked at is not there to lose
        let Ok(meta) = fs::symlink_metadata(root.join(rel)) else {
            return;
        };
        if meta.is_dir() {
            for entry in fs::read_dir(root.join(rel)).into_iter().flatten().flatten() {
                if entry.file_name() == ".git" {
                    self.nested.push(rel.components().collect());
                } else {
                    self.visit(root, &rel.join(entry.file_name()));
                }
            }
        } else if meta.is_file() || meta.is_symlink() {
            self.files.push(rel.components().collect());
        }
    }
}

/// Processes whose working directory is below `ws`. Open files are not checked.
fn processes_in(ws: &Path) -> (Vec<u32>, &'static str) {
    let Ok(entries) = fs::read_dir("/proc") else {
        return (Vec::new(), "UNKNOWN");
    };
    let own = std::process::id();
    let found = entries
        .flatten()
        .filter_map(|e| e.file_name().to_str()?.parse::<u32>().ok())
        .filter(|pid| *pid != own)
        .filter(|pid| {
            fs::read_link(format!("/proc/{pid}/cwd")).is_ok_and(|cwd| cwd.starts_with(ws))
        })
        .collect();
    (found, "checked")
}

pub fn archive_path(ctx: &Ctx, cid: &str) -> Result<PathBuf> {
    Ok(ctx.local_dir()?.join(format!("{cid}.ignored")))
}

/// The parents of `rel` below `root`, made as needed: an entry that is no directory (a file, a link) is
/// refused, so that nothing is written through a link.
fn parents(root: &Path, rel: &Path) -> std::io::Result<bool> {
    let mut at = root.to_path_buf();
    for part in rel.parent().into_iter().flat_map(Path::components) {
        at.push(part);
        match fs::symlink_metadata(&at) {
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Ok(false),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => fs::create_dir(&at)?,
            Err(e) => return Err(e),
        }
    }
    Ok(true)
}

fn copy_entry(from: &Path, to: &Path) -> std::io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    if meta.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else {
        fs::copy(from, to).map(|_| ())
    }
}

/// Put the files of a copy into a worktree. Nothing that exists is overwritten and nothing is written
/// through a link; what stays out is returned. A file that holds what the copy holds counts as restored.
/// With `resume`, a file that a killed restore left half written is written again.
pub fn extract(copy: &Path, ws: &Path, resume: bool) -> Result<(usize, Vec<String>)> {
    let mut walk = Walk::default();
    walk.visit(copy, Path::new(""));
    let mut restored = 0;
    let mut skipped: Vec<String> = walk.nested.iter().map(|p| p2s(p)).collect();
    for rel in &walk.files {
        let inside = rel
            .components()
            .all(|c| matches!(c, Component::Normal(n) if n != ".git"));
        if !(inside && parents(ws, rel)?) {
            skipped.push(p2s(rel));
            continue;
        }
        let (from, to) = (copy.join(rel), ws.join(rel));
        match fs::symlink_metadata(&to) {
            Err(_) => copy_entry(&from, &to)?,
            Ok(there) if there.is_file() && fs::symlink_metadata(&from)?.is_file() => {
                let (kept, found) = (fs::read(&from)?, fs::read(&to)?);
                if found != kept {
                    if !(resume && kept.starts_with(&found)) {
                        skipped.push(p2s(rel));
                        continue;
                    }
                    fs::copy(&from, &to)?;
                }
            }
            Ok(_) => {
                skipped.push(p2s(rel));
                continue;
            }
        }
        restored += 1;
    }
    Ok((restored, skipped))
}

/// `git worktree add --detach` at `head` plus the marker of the change.
fn add_worktree(ctx: &Ctx, cid: &str, path: &Path, head: ObjectId) -> Result<()> {
    let _repository = ctx.repo_lock()?;
    let target = path
        .to_str()
        .ok_or_else(|| Refusal::failed("the repository path is not UTF-8"))?;
    let base = Hex40::parse(&head.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    fs::create_dir_all(ctx.worktrees())?;
    fs::create_dir(path)?;
    let made = run(
        &ctx.main,
        WorktreeOp::AddWorktree {
            path: target.to_string(),
            base,
            checkout: true,
        },
    )
    .map_err(|e| Refusal::failed(format!("git worktree add: {e}")))
    .and_then(|_| {
        let admin = ctx
            .admin_dir(path)
            .ok_or_else(|| Refusal::failed("the new worktree has no git dir of its own"))?;
        ctx.write_marker(&admin, cid)
    });
    if made.is_err() {
        super::discard_worktree(ctx, path);
    }
    made
}

/// Facts observed by land. A retry or a manual fast-forward may leave only the close to do.
pub struct Landing {
    /// Old and new target together, only if this invocation moved the ref.
    pub transition: Option<(ObjectId, ObjectId)>,
    pub checks: Vec<Value>,
    pub review: Option<Value>,
}

/// How a change ends.
pub struct Ending<'a> {
    pub public_record: Option<Value>,
    /// `landed` or `abandoned`.
    pub status: &'a str,
    pub proof: Option<Value>,
    pub landing: Option<Landing>,
    /// Why the change was given up (`abandon --reason`); `land` has none.
    pub reason: Option<String>,
    pub expires_days: u64,
}

/// What closing did.
pub struct Closed {
    pub process_check: &'static str,
    pub worktree_removed: bool,
    /// Where the worktree went.
    pub trash: Option<PathBuf>,
    pub expires_at: u64,
    pub recovery_ref: String,
    pub remote_branch: Option<Value>,
    /// Commits of a landed change that its landed list leaves out, for they have no `Stw-Id` line.
    pub unlisted: Vec<String>,
}

impl Closed {
    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "trash": self.trash.as_deref().map(p2s),
            "process_check": self.process_check,
            "worktree_removed": self.worktree_removed,
            "expires_at": self.expires_at,
            "recovery_ref": self.recovery_ref,
            "remote_branch": self.remote_branch,
        });
        if !self.unlisted.is_empty() {
            out["unlisted"] = json!(self.unlisted);
        }
        out
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        if let Some(trash) = &self.trash {
            out.push_str(&format!(
                "worktree moved to the trash: {}\n",
                trash.display()
            ));
        }
        if self.process_check == KEPT {
            out.push_str(
                "worktree stays in place; use stw tidy apply to move it to the trash later\n",
            );
        }
        if !self.unlisted.is_empty() {
            out.push_str(&format!(
                "possibly work of this change, not listed as landed (no Stw-Id line): {}\n",
                first_few(&self.unlisted)
            ));
        }
        if self.process_check == "UNKNOWN" {
            out.push_str("processes in the worktree: UNKNOWN (no /proc), not checked\n");
        }
        if let Some(remote) = &self.remote_branch {
            out.push_str(&format!(
                "left to you: the branch {} on {} stays; delete it there\n",
                remote["branch"].as_str().unwrap_or(""),
                remote["remote"].as_str().unwrap_or("")
            ));
        }
        out
    }
}

/// Commit ids for a line of text: the first five and how many more there are (JSON has them all).
pub(super) fn first_few(ids: &[String]) -> String {
    const SHOWN: usize = 5;
    let mut out = ids
        .iter()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(" ");
    if ids.len() > SHOWN {
        out.push_str(&format!(" and {} more", ids.len() - SHOWN));
    }
    out
}

fn stopped() -> Result<()> {
    if crate::signals::stopped() {
        return Err(Refusal::interrupted());
    }
    Ok(())
}

/// The ref edits of a change that moves from one namespace to the other.
fn moved_refs(
    ctx: &Ctx,
    change: &Change,
    from: &str,
    to: &str,
    meta: ObjectId,
) -> Result<Vec<RefUpdate>> {
    let cid = &change.id;
    let mut out = vec![
        (format!("{to}{cid}/head"), None, Some(change.head)),
        (format!("{to}{cid}/meta"), None, Some(meta)),
        (format!("{from}{cid}/head"), Some(change.head), None),
        (format!("{from}{cid}/meta"), change.meta_oid, None),
    ];
    for (name, id) in ctx.refs_below(&format!("{from}{cid}/pred/"))? {
        let new = format!("{to}{}", &name[from.len()..]);
        out.push((new, None, Some(id)));
        out.push((name, Some(id), None));
    }
    Ok(out)
}

/// Exercise the public chain and Git identity before moving a landing target.
/// Closing stages the final head and commits against the then current tip.
pub(super) fn check_public(ctx: &Ctx, id: &str, event: &Value) -> Result<()> {
    super::data::check_append(ctx, "changes", id, event)
}

/// Close an open change that passed [`preflight`] and whose unsaved commits are recorded. The caller
/// holds the lock of the change.
pub fn close(
    ctx: &Ctx,
    change: Change,
    place: &Place,
    removal: Removal,
    ending: Ending,
) -> Result<Closed> {
    let cid = change.id.clone();
    let expires_at = now() + ending.expires_days.saturating_mul(86_400);
    stopped()?;
    let mut trashed: Option<(PathBuf, PathBuf)> = None;
    if let Some((_, admin)) = place.here() {
        // a commit made since the checks must not go with the worktree
        if ctx.head_of(admin)?.0 != Some(change.head) {
            return Err(Refusal::new(
                "moved-since",
                format!("the worktree of {cid} moved while closing; nothing was moved"),
                format!("stw change show {cid}"),
            ));
        }
    }
    if let Some((ws, _)) = place.here().filter(|_| ending.status != "landed") {
        let to = trash::fresh_path(ctx, &cid)?;
        fs::create_dir_all(trash::dir(ctx))?;
        if let Err(why) = trash::relocate(ctx, ws, &to) {
            let mut message = format!("git worktree move: {why}");
            // git failed after the folder had moved: put it back
            if !ws.exists() && to.exists() && trash::relocate(ctx, &to, ws).is_err() {
                message.push_str(&format!(
                    "; the folder is at {}: run `git worktree repair` there",
                    to.display()
                ));
            }
            return Err(Refusal::new(
                "worktree-move-failed",
                message,
                format!("stw change show {cid}"),
            )
            .after_start());
        }
        trashed = Some((ws.to_path_buf(), to));
    }

    let mut unlisted = Vec::new();
    let recorded = stopped().and_then(|()| {
        let prior = change.status().to_string();
        let mut record = change.clone();
        super::label::clear_owner_request(&mut record)?;
        record.add_fact("status", json!({"v": ending.status, "prior": prior}));
        let mut closed = json!({
            "status": ending.status, "expires_at": expires_at, "prior_status": prior,
            "trash": trashed.as_ref().and_then(|(_, to)| to.file_name()).map(|n| n.to_string_lossy()),
        });
        if let Some(proof) = &ending.proof {
            closed["proof"] = proof.clone();
        }
        if let Some(landing) = ending.landing {
            if let Some((before, after)) = landing.transition {
                closed["before"] = json!(before.to_string());
                closed["after"] = json!(after.to_string());
                closed["checks"] = Value::Array(landing.checks);
                if let Some(review) = landing.review {
                    closed["review_evidence"] = review;
                }
            }
        }
        if let Some(reason) = &ending.reason {
            closed["reason"] = json!(reason);
        }
        let mut public = ending.public_record;
        if let Some(event) = &mut public {
            event["head"] = json!(record.head.to_string());
            if let Some(entry) = event.get("changelog") {
                closed["changelog"] = entry.clone();
            }
        }
        record.add_fact("closed", closed);
        if let (true, Some(proof)) = (ending.status == "landed", &ending.proof) {
            let why = if proof["kind"] == "reconcile" {
                "reconcile"
            } else {
                "land"
            };
            let target = proof["target_ref"].as_str().unwrap_or_default();
            // a list that cannot be formed does not keep the change open: the walk of the head still lists it
            if let Ok(tips) = super::proof::work_heads(ctx, &record) {
                unlisted = super::membership::unlisted(ctx, &record, &tips, target)
                    .unwrap_or_default()
                    .iter()
                    .map(ToString::to_string)
                    .collect();
            }
            if let Ok(Some(fact)) = super::membership::landed_fact(ctx, &record, target, why) {
                if let Some(event) = &mut public {
                    event["commits"] = fact["v"].clone();
                }
                record.add_fact("commits", fact);
            }
        }
        let meta = ctx.write_record(&record.meta)?;
        let mut updates = moved_refs(ctx, &change, LIVE, CLOSED, meta)?;
        if let Some(event) = public {
            updates.push(super::data::stage_append(ctx, "changes", &cid, &event)?);
        }
        ctx.update_refs(&updates)
    });
    if let Err(e) = recorded {
        return Err(match &trashed {
            Some((ws, to)) => undo_closing(ctx, &cid, ws, to, e),
            None => e,
        });
    }
    let mut change = change;
    change.local.insert("closed".into(), json!(true));
    change
        .local
        .insert("closed_status".into(), json!(ending.status));
    ctx.save_local(&cid, &change.local)?;
    Ok(Closed {
        process_check: removal.process_check,
        worktree_removed: trashed.is_some(),
        trash: trashed.map(|(_, to)| to),
        expires_at,
        recovery_ref: format!("{CLOSED}{cid}/head"),
        remote_branch: change
            .published()
            .map(|p| json!({"remote": p["remote"], "branch": p["branch"]})),
        unlisted,
    })
}

/// Move the worktree back after a close that did not finish.
fn undo_closing(ctx: &Ctx, cid: &str, ws: &Path, trash: &Path, mut why: Refusal) -> Refusal {
    match trash::relocate(ctx, trash, ws) {
        Ok(()) => why
            .message
            .push_str("; the change stays open with its worktree"),
        Err(e) => why.message.push_str(&format!(
            "; {} could not be moved back ({e}); the worktree is at {}, run `stw change abandon {cid}` to finish",
            ws.display(),
            trash.display()
        )),
    }
    why
}

/// A free name for a folder that is moved aside.
fn leftover(ctx: &Ctx, cid: &str) -> PathBuf {
    ctx.worktrees().join(format!("{cid}.leftover-{}", now()))
}

/// Is the folder that an unfinished `reopen` left a worktree that it can go on with? Its git dir names
/// this change and is complete. Work committed there since stays where it is.
fn resumable(ctx: &Ctx, change: &Change, path: &Path) -> Result<bool> {
    let Some(admin) = ctx
        .admin_dir(path)
        .filter(|admin| ctx.marker_names(admin, change) && !admin.join("locked").exists())
    else {
        return Ok(false);
    };
    let (head, branch) = ctx.head_of(&admin)?;
    if branch.is_some() {
        return Ok(false);
    }
    if head != Some(change.head) {
        return Ok(true);
    }
    let out = run(path, WorktreeOp::StatusAll)
        .map_err(|e| Refusal::failed(format!("git status: {e}")))?;
    Ok(!out
        .split('\0')
        .any(|l| l.starts_with(" D") || l.starts_with("D ")))
}

/// What `reopen` did.
pub struct Reopened {
    pub worktree: PathBuf,
    pub status: String,
    /// `trash`, `ignored-copy` (a closing of an older version), `fresh` or `unfinished-reopen`.
    pub from: &'static str,
    /// The folder of the trash that the worktree came from.
    pub trash: Option<PathBuf>,
    pub restored: usize,
    pub skipped: Vec<String>,
    /// A copy that stays because not everything of it went back.
    pub copy: Option<PathBuf>,
}

/// Bring a closed change back into a worktree of its own: out of the trash, else (closings of older
/// versions) from a copy of its ignored files, else, with `fresh`, a clean one. The caller holds the lock
/// of the change.
pub fn reopen(ctx: &Ctx, change: &Change, dry_run: bool, fresh: bool) -> Result<Reopened> {
    let cid = &change.id;
    let look = format!("stw change show {cid}");
    if !change.closed {
        return Err(Refusal::new(
            "not-closed",
            format!("change {cid} is not closed"),
            look,
        ));
    }
    let default = ctx.worktrees().join(cid);
    let path = change
        .local
        .get("worktree")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.clone());
    if path.parent() != Some(ctx.worktrees().as_path())
        || matches!(path.components().next_back(), Some(Component::ParentDir))
    {
        return Err(Refusal::new(
            "worktree-outside",
            format!(
                "the recorded worktree {} is not below {}",
                path.display(),
                ctx.worktrees().display()
            ),
            look,
        ));
    }
    // an earlier `reopen` that did not finish may have left the folder
    let found = path.symlink_metadata().ok();
    let retained = change.status() == "landed"
        && matches!(
            ctx.worktree_state(change),
            super::store::Worktree::Ok { .. }
        );
    if retained && fresh {
        return Err(Refusal::new(
            "worktree-exists",
            format!("{} already holds the landed change", path.display()),
            format!("stw change reopen {cid}"),
        ));
    }
    let mut resume = retained;
    if let Some(found) = found.as_ref().filter(|_| !retained) {
        let ours = change.local.contains_key("reopening")
            && found.is_dir()
            && !path.join(".git").is_dir()
            && ctx.admin_dir(&path).is_none_or(|admin| {
                Ctx::marker(&admin).is_empty() || ctx.marker_names(&admin, change)
            });
        if !ours {
            return Err(Refusal::new(
                "worktree-exists",
                format!("{} exists already", path.display()),
                look,
            ));
        }
        resume = resumable(ctx, change, &path)?;
    }
    let status = change
        .facts("closed")
        .last()
        .and_then(|f| f["prior_status"].as_str())
        .unwrap_or("open")
        .to_string();
    let closed_here = change
        .facts("closed")
        .last()
        .is_some_and(|f| f["trash"].is_string());
    let named = change
        .facts("closed")
        .last()
        .and_then(|f| f["trash"].as_str().map(str::to_string));
    let in_trash = if resume || fresh {
        None
    } else if let Some(name) =
        named.filter(|n| !n.is_empty() && !n.contains('/') && !n.starts_with('.'))
    {
        // the folder that the record names; when it is gone no other entry of the id stands in for it
        Some(trash::dir(ctx).join(name)).filter(|p| p.symlink_metadata().is_ok_and(|m| m.is_dir()))
    } else {
        // a record that names none (an older version, a close that was finished by a second run)
        trash::newest(ctx, cid).filter(|entry| {
            change.status() != "landed"
                || ctx.admin_dir(entry).is_some_and(|admin| {
                    ctx.head_of(&admin)
                        .is_ok_and(|(head, branch)| head == Some(change.head) && branch.is_none())
                })
        })
    };
    // closings of older versions copied the ignored files; a newer trash entry wins over the copy
    let copy = Some(archive_path(ctx, cid)?)
        .filter(|c| c.is_dir() && in_trash.is_none() && !fresh && !resume);
    if closed_here && !fresh && !resume && in_trash.is_none() && copy.is_none() {
        return Err(Refusal::new(
            "trash-missing",
            format!(
                "the worktree of {cid} is not in {}; a purge or a delete removed it, the commits are kept",
                trash::dir(ctx).display()
            ),
            format!("stw change reopen {cid} --fresh"),
        ));
    }
    if let Some(entry) = &in_trash {
        let marked = ctx.registered_admin(entry).is_some()
            && ctx
                .admin_dir(entry)
                .is_some_and(|admin| ctx.marker_names(&admin, change));
        if !marked {
            return Err(Refusal::new(
                "trash-foreign",
                format!(
                    "{} is not the worktree that stw moved for {cid}; not touching it. \
                     `stw change reopen {cid} --fresh` makes a new worktree and leaves that folder in the trash",
                    entry.display()
                ),
                look,
            ));
        }
    }
    let mut done = Reopened {
        worktree: path.clone(),
        status: status.clone(),
        from: match (&in_trash, &copy, resume) {
            (Some(_), ..) => "trash",
            (None, Some(_), _) => "ignored-copy",
            _ if retained => "in-place",
            (None, None, true) => "unfinished-reopen",
            _ => "fresh",
        },
        trash: in_trash.clone(),
        restored: 0,
        skipped: Vec::new(),
        copy: None,
    };
    if dry_run {
        return Ok(done);
    }
    let mut local = change.local.clone();
    local.insert("reopening".into(), json!(true));
    ctx.save_local(cid, &local)?;
    if !resume {
        let admin = ctx.registered_admin(&path);
        // a folder that cannot be gone on with is kept under another name
        if found.is_some() {
            fs::rename(&path, leftover(ctx, cid))?;
        }
        // a registration whose folder is gone would block `worktree add`; a lock of the user stays
        if let Some(admin) = admin.filter(|admin| found.is_some() || !admin.join("locked").exists())
        {
            fs::remove_dir_all(admin)?;
        }
        match &in_trash {
            Some(entry) => {
                if let Err(why) = trash::relocate(ctx, entry, &path) {
                    // git failed after the folder had moved: put it back
                    if path.exists() && !entry.exists() {
                        let _ = trash::relocate(ctx, &path, entry);
                    }
                    local.remove("reopening");
                    ctx.save_local(cid, &local)?;
                    return Err(Refusal::new(
                        "worktree-move-failed",
                        format!("git worktree move: {why}"),
                        look,
                    )
                    .after_start());
                }
            }
            None => add_worktree(ctx, cid, &path, change.head)?,
        }
    }
    let back = (|| -> Result<()> {
        if let Some(copy) = &copy {
            let (restored, skipped) = extract(copy, &path, resume)?;
            done.restored = restored;
            done.skipped = skipped;
        }
        stopped()?;
        let mut record = change.clone();
        record.add_fact("status", json!({"v": status, "why": "restore"}));
        record.add_fact("restored", json!({"v": change.status()}));
        let meta = ctx.write_record(&record.meta)?;
        ctx.update_refs(&moved_refs(ctx, change, CLOSED, LIVE, meta)?)
    })();
    if let Err(e) = back {
        // a folder that was found may hold work: it stays, and the next `reopen` goes on
        if !resume {
            match &in_trash {
                Some(entry) => {
                    let _ = trash::relocate(ctx, &path, entry);
                }
                None => super::discard_worktree(ctx, &path),
            }
        }
        return Err(e);
    }
    for key in [
        "closed",
        "closed_status",
        "last_slot",
        "slot",
        "closing",
        "reopening",
    ] {
        local.remove(key);
    }
    local.insert("saved_head".into(), json!(change.head.to_string()));
    local.insert("worktree".into(), json!(p2s(&path)));
    ctx.save_local(cid, &local)?;
    if let Some(copy) = copy {
        if done.skipped.is_empty() {
            fs::remove_dir_all(&copy)?;
        } else {
            // under another name, so that a later close does not bring deleted files back
            let kept = ctx.local_dir()?.join(format!("{cid}.kept-{}", now()));
            fs::rename(&copy, &kept)?;
            done.copy = Some(kept);
        }
    }
    Ok(done)
}
