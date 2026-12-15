//! Closing a change (`abandon`, and the end of `land`) and the way back (`reopen`), as the accepted
//! spike does it. Every refusal that can be known comes before the first change. The ignored files that
//! closing removes are copied to `<common>/stw/changes/<id>.ignored/` first; no run deletes or shrinks
//! a copy that it did not create, and a run that fails or is interrupted puts the workspace back or
//! leaves the copy and says where it is.
use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
use std::path::{Component, Path, PathBuf};

use gix::ObjectId;
use serde_json::{json, Value};

use super::store::{now, Change, Ctx, RefUpdate, Workspace, CLOSED, LIVE};
use super::{edges, Refusal, Result};
use crate::git_runner::{self, Hex40, Op, WorkspaceOp};
use crate::output::p2s;

/// Ignored entries up to this size are copied; a larger one needs `--force` and is removed without a copy.
const ARCHIVE_LIMIT: u64 = 64 * 1024 * 1024;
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

fn archive_limit() -> u64 {
    std::env::var("STW_CHANGE_ARCHIVE_LIMIT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(ARCHIVE_LIMIT)
}

fn run(dir: &Path, op: WorkspaceOp) -> std::result::Result<String, git_runner::GitError> {
    git_runner::shared()
        .run(dir, Op::Workspace(op))
        .map(|out| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The NUL separated output of a git call, as bytes (a file name need not be UTF-8).
fn names(dir: &Path, op: WorkspaceOp) -> Result<Vec<PathBuf>> {
    let out = git_runner::shared()
        .run(dir, Op::Workspace(op))
        .map_err(|e| Refusal::failed(format!("git in {}: {e}", dir.display())))?;
    Ok(out
        .stdout
        .split(|b| *b == 0)
        .filter(|n| !n.is_empty())
        .map(|n| PathBuf::from(OsStr::from_bytes(n)))
        .collect())
}

/// Where the workspace of a change is.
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

/// The workspace of an open change, or the refusal of a folder that must not be touched.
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
    Ok(match ctx.workspace_state(change) {
        Workspace::Ok { path, admin } => Place::Here { path, admin },
        Workspace::None => {
            let admin = ctx
                .workspace_of(change)
                .and_then(|path| ctx.registered_admin(&path))
                .filter(|admin| ctx.marker_names(admin, change));
            Place::Gone { admin }
        }
        state => {
            return Err(Refusal::new(
                "workspace-foreign",
                format!(
                    "the workspace of {} is not the one stw made ({}); not touching it",
                    change.id,
                    state.label()
                ),
                look,
            ))
        }
    })
}

/// A change as its workspace holds it: the recorded one plus what was never saved.
pub fn unsaved(ctx: &Ctx, change: &Change, place: &Place) -> Result<edges::Update> {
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

/// What closing a workspace would remove.
#[derive(Default)]
pub struct Removal {
    /// Ignored files and folders, as git names them.
    pub removed: Vec<String>,
    /// The files that are copied, relative to the workspace.
    files: Vec<PathBuf>,
    /// Entries that get no copy.
    pub not_archived: Vec<String>,
    pub process_check: &'static str,
}

/// Every refusal of closing that can be known before anything changes.
pub fn preflight(ctx: &Ctx, change: &Change, place: &Place, force: bool) -> Result<Removal> {
    let Some((ws, admin)) = place.here() else {
        return Ok(Removal {
            process_check: "no workspace",
            ..Removal::default()
        });
    };
    let cid = &change.id;
    let look = format!("stw change show {cid}");
    let refuse = |code, message: String| Err(Refusal::new(code, message, look.clone()));
    if std::env::current_dir()
        .and_then(|d| d.canonicalize())
        .is_ok_and(|d| d.starts_with(ws))
    {
        return Err(Refusal::new(
            "caller-in-workspace",
            format!("leave {} first; closing removes it", ws.display()),
            format!("stw change show {cid} -C {}", ctx.main.display()),
        ));
    }
    if admin.join("locked").exists() {
        return refuse(
            "workspace-locked",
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
            "workspace-on-branch",
            format!("{} is on {branch}; workspaces stay detached", ws.display()),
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
    let dirty = names(ws, WorkspaceOp::StatusAll)?;
    if !dirty.is_empty() {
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
    let (running, process_check) = processes_in(ws);
    if !running.is_empty() {
        let pids: Vec<String> = running.iter().map(u32::to_string).collect();
        return refuse(
            "process-running",
            format!("processes work in {}: {}", ws.display(), pids.join(", ")),
        );
    }

    let limit = archive_limit();
    let mut removal = Removal {
        process_check,
        ..Removal::default()
    };
    let mut nested = Vec::new();
    for entry in names(ws, WorkspaceOp::IgnoredEntries)? {
        let mut walk = Walk::default();
        walk.visit(ws, &entry);
        nested.append(&mut walk.nested);
        let name = p2s(&entry);
        removal.removed.push(name.clone());
        if walk.size > limit {
            removal.not_archived.push(name);
        } else {
            removal.files.append(&mut walk.files);
            removal
                .not_archived
                .extend(walk.special.iter().map(|p| p2s(p)));
        }
    }
    if !nested.is_empty() {
        let shown: Vec<String> = nested.iter().take(10).map(|p| p2s(p)).collect();
        return refuse(
            "nested-repository",
            format!(
                "ignored folders contain git repositories that no copy would keep: {}",
                shown.join(", ")
            ),
        );
    }
    let large: Vec<&String> = removal
        .not_archived
        .iter()
        .filter(|n| removal.removed.contains(n))
        .collect();
    if !large.is_empty() && !force {
        return refuse(
            "large-ignored",
            format!(
                "ignored entries over {limit} bytes get no copy ({}); --force removes them anyway",
                large
                    .iter()
                    .map(|s| s.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        );
    }
    Ok(removal)
}

/// One ignored entry, read without following a link.
#[derive(Default)]
struct Walk {
    files: Vec<PathBuf>,
    /// Sockets, pipes and devices: they cannot be copied.
    special: Vec<PathBuf>,
    nested: Vec<PathBuf>,
    size: u64,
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
            self.size = self.size.saturating_add(meta.len());
            self.files.push(rel.components().collect());
        } else {
            self.special.push(rel.components().collect());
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

/// Copies of a run that was killed: its change is not locked, so nobody writes them any more.
pub fn stale_copies(ctx: &Ctx) -> Vec<(String, PathBuf)> {
    let Ok(dir) = ctx.local_dir() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some((cid, _)) = name
            .split_once(".ignored.")
            .filter(|_| name.ends_with(".tmp"))
        else {
            continue;
        };
        if ctx.lock(cid).is_ok() {
            out.push((cid.to_string(), entry.path()));
        }
    }
    out.sort();
    out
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

/// The copy that this run made or added to.
struct Copy {
    path: PathBuf,
    /// The inode, when this run created the copy: only then may it delete it.
    owned: Option<u64>,
}

impl Copy {
    /// Copy `files` of `ws`. The copy is built under a temporary name; a copy that exists already (a
    /// killed run saved it) is added to, and what it held under the same name is moved aside.
    fn make(ctx: &Ctx, cid: &str, ws: &Path, files: &[PathBuf]) -> Result<Option<Copy>> {
        let path = archive_path(ctx, cid)?;
        if files.is_empty() {
            return Ok(path.is_dir().then_some(Copy { path, owned: None }));
        }
        let dir = ctx.local_dir()?;
        fs::create_dir_all(&dir)?;
        let staging = dir.join(format!("{cid}.ignored.{}.tmp", std::process::id()));
        fs::DirBuilder::new().mode(0o700).create(&staging)?;
        let built = Copy::fill(&dir, cid, ws, files, &staging, &path);
        if built.is_err() {
            let _ = fs::remove_dir_all(&staging);
        }
        built.map(Some).map_err(|e| {
            Refusal::new(
                "archive-failed",
                format!("copying the ignored files failed, nothing was removed: {e}"),
                format!("stw change show {cid}"),
            )
        })
    }

    fn fill(
        dir: &Path,
        cid: &str,
        ws: &Path,
        files: &[PathBuf],
        staging: &Path,
        path: &Path,
    ) -> std::io::Result<Copy> {
        let mut copied = Vec::new();
        for rel in files {
            parents(staging, rel)?;
            match copy_entry(&ws.join(rel), &staging.join(rel)) {
                Ok(()) => copied.push(rel),
                // gone meanwhile: nothing to keep
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => {
                    return Err(std::io::Error::new(
                        e.kind(),
                        format!("{}: {e}", rel.display()),
                    ))
                }
            }
        }
        if !path.is_dir() {
            fs::rename(staging, path)?;
            let owned = Some(fs::metadata(path)?.ino());
            return Ok(Copy {
                path: path.to_path_buf(),
                owned,
            });
        }
        let aside = dir.join(format!("{cid}.replaced-{}-{}", now(), std::process::id()));
        for rel in copied {
            Copy::replace(staging, path, &aside, rel)
                .map_err(|e| std::io::Error::new(e.kind(), format!("{}: {e}", rel.display())))?;
        }
        fs::remove_dir_all(staging)?;
        Ok(Copy {
            path: path.to_path_buf(),
            owned: None,
        })
    }

    /// Move `rel` of `staging` into the copy at `path`. Whatever of the old copy stands in the way goes
    /// to `aside`, never away.
    fn replace(staging: &Path, path: &Path, aside: &Path, rel: &Path) -> std::io::Result<()> {
        let mut at = PathBuf::new();
        for part in rel.components() {
            at.push(part);
            let Ok(meta) = fs::symlink_metadata(path.join(&at)) else {
                break;
            };
            if !meta.is_dir() || at == *rel {
                // the root must be there before a folder below it can be made
                fs::create_dir_all(aside)?;
                parents(aside, &at)?;
                fs::rename(path.join(&at), aside.join(&at))?;
                break;
            }
        }
        parents(path, rel)?;
        fs::rename(staging.join(rel), path.join(rel))
    }

    /// Delete the copy, only when this run created it.
    fn drop_own(&self) {
        if self
            .owned
            .is_some_and(|ino| fs::metadata(&self.path).is_ok_and(|m| m.ino() == ino))
        {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

/// Put the files of a copy into a workspace. Nothing that exists is overwritten and nothing is written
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
fn add_workspace(ctx: &Ctx, cid: &str, path: &Path, head: ObjectId) -> Result<()> {
    let _repository = ctx.repo_lock()?;
    let target = path
        .to_str()
        .ok_or_else(|| Refusal::failed("the repository path is not UTF-8"))?;
    let base = Hex40::parse(&head.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))?;
    fs::create_dir_all(ctx.workspaces())?;
    fs::create_dir(path)?;
    let made = run(
        &ctx.main,
        WorkspaceOp::AddWorktree {
            path: target.to_string(),
            base,
            checkout: true,
        },
    )
    .map_err(|e| Refusal::failed(format!("git worktree add: {e}")))
    .and_then(|_| {
        let admin = ctx
            .admin_dir(path)
            .ok_or_else(|| Refusal::failed("the new workspace has no git dir of its own"))?;
        ctx.write_marker(&admin, cid)
    });
    if made.is_err() {
        super::discard_workspace(ctx, path);
    }
    made
}

/// How a change ends.
pub struct Ending<'a> {
    /// `landed` or `abandoned`.
    pub status: &'a str,
    pub proof: Option<Value>,
    pub expires_days: u64,
}

/// What closing did.
pub struct Closed {
    pub removed_ignored: Vec<String>,
    pub not_archived: Vec<String>,
    pub archive: Option<PathBuf>,
    pub process_check: &'static str,
    pub workspace_removed: bool,
    pub expires_at: u64,
    pub recovery_ref: String,
    pub remote_branch: Option<Value>,
}

impl Closed {
    pub fn to_json(&self) -> Value {
        json!({
            "removed_ignored": self.removed_ignored,
            "not_archived": self.not_archived,
            "archive": self.archive.as_deref().map(p2s),
            "process_check": self.process_check,
            "workspace_removed": self.workspace_removed,
            "expires_at": self.expires_at,
            "recovery_ref": self.recovery_ref,
            "remote_branch": self.remote_branch,
        })
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        if !self.removed_ignored.is_empty() {
            out.push_str(&format!(
                "removed ignored: {}\n",
                self.removed_ignored.join(", ")
            ));
        }
        if let Some(archive) = &self.archive {
            out.push_str(&format!("copy of them:    {}\n", archive.display()));
        }
        if !self.not_archived.is_empty() {
            out.push_str(&format!(
                "without a copy:  {}\n",
                self.not_archived.join(", ")
            ));
        }
        if self.process_check == "UNKNOWN" {
            out.push_str("processes in the workspace: UNKNOWN (no /proc), not checked\n");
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

/// Close an open change that passed [`preflight`] and whose unsaved commits are recorded. The caller
/// holds the lock of the change.
pub fn close(
    ctx: &Ctx,
    mut change: Change,
    place: &Place,
    removal: Removal,
    ending: Ending,
) -> Result<Closed> {
    let cid = change.id.clone();
    let expires_at = now() + ending.expires_days.saturating_mul(86_400);
    stopped()?;
    // without a workspace, a copy of a killed run may still be there: it is named
    let mut copy = Some(archive_path(ctx, &cid)?)
        .filter(|path| place.here().is_none() && path.is_dir())
        .map(|path| Copy { path, owned: None });
    if let Some((ws, admin)) = place.here() {
        change.local.remove("closing");
        copy = match Copy::make(ctx, &cid, ws, &removal.files) {
            Ok(copy) => copy,
            Err(e) => return Err(undo_closing(ctx, change, ws, None, e)),
        };
        // a commit made while the copy was written must not go with the workspace
        let ready = stopped().and_then(|()| {
            if ctx.head_of(admin)?.0 == Some(change.head) {
                Ok(())
            } else {
                Err(Refusal::new(
                    "moved-since",
                    format!("the workspace of {cid} moved while closing; nothing was removed"),
                    format!("stw change show {cid}"),
                ))
            }
        });
        if let Err(e) = ready {
            return Err(undo_closing(ctx, change, ws, copy, e));
        }
        let path = ws
            .to_str()
            .ok_or_else(|| Refusal::failed("the workspace path is not UTF-8"))?
            .to_string();
        // said right before the removal, so that a run killed in it is recognised and finished
        change
            .local
            .insert("closing".into(), json!(change.head.to_string()));
        if let Err(e) = ctx.save_local(&cid, &change.local) {
            return Err(undo_closing(ctx, change, ws, copy, e));
        }
        if let Err(e) = run(&ctx.main, WorkspaceOp::RemoveWorktree { path }) {
            let e = Refusal::new(
                "worktree-remove-failed",
                format!("git worktree remove: {e}"),
                format!("stw change show {cid}"),
            );
            return Err(undo_closing(ctx, change, ws, copy, e));
        }
    }

    let recorded = stopped().and_then(|()| {
        let prior = change.status().to_string();
        let mut record = change.clone();
        record.add_fact("status", json!({"v": ending.status, "prior": prior}));
        let mut closed = json!({
            "status": ending.status, "expires_at": expires_at, "prior_status": prior,
            "removed_ignored": removal.removed, "archived_ignored": copy.is_some(),
            "not_archived": removal.not_archived,
        });
        if let Some(proof) = &ending.proof {
            closed["proof"] = proof.clone();
        }
        record.add_fact("closed", closed);
        let meta = ctx.write_record(&record.meta)?;
        ctx.update_refs(&moved_refs(ctx, &change, LIVE, CLOSED, meta)?)
    });
    if let Err(e) = recorded {
        return Err(match place.here() {
            Some((ws, _)) => undo_closing(ctx, change, ws, copy, e),
            None => e,
        });
    }
    change.local.remove("closing");
    change.local.insert("closed".into(), json!(true));
    change
        .local
        .insert("closed_status".into(), json!(ending.status));
    ctx.save_local(&cid, &change.local)?;
    Ok(Closed {
        removed_ignored: removal.removed,
        not_archived: removal.not_archived,
        archive: copy.map(|c| c.path),
        process_check: removal.process_check,
        workspace_removed: place.here().is_some(),
        expires_at,
        recovery_ref: format!("{CLOSED}{cid}/head"),
        remote_branch: change
            .published()
            .map(|p| json!({"remote": p["remote"], "branch": p["branch"]})),
    })
}

/// Put the workspace back after a close that did not finish. The copy goes only when everything is
/// back; else it stays and the message names it.
fn undo_closing(
    ctx: &Ctx,
    mut change: Change,
    ws: &Path,
    copy: Option<Copy>,
    mut why: Refusal,
) -> Refusal {
    let cid = change.id.clone();
    let back = (|| -> Result<bool> {
        if !ws.exists() {
            add_workspace(ctx, &cid, ws, change.head)?;
        } else if ctx.admin_dir(ws).is_none() || !names(ws, WorkspaceOp::StatusAll)?.is_empty() {
            return Ok(false);
        }
        match &copy {
            // files that are still there are left alone
            Some(copy) => {
                let (_, skipped) = extract(&copy.path, ws, false)?;
                Ok(skipped
                    .iter()
                    .all(|rel| ws.join(rel).symlink_metadata().is_ok()))
            }
            None => Ok(true),
        }
    })()
    .unwrap_or(false);
    if back {
        if let Some(copy) = &copy {
            copy.drop_own();
        }
        change.local.remove("closing");
        let _ = ctx.save_local(&cid, &change.local);
        why.message
            .push_str("; the change stays open with its workspace");
    } else {
        why.message.push_str(&format!(
            "; {} could not be put back, run `stw change abandon {cid}` to finish",
            ws.display()
        ));
        if let Some(copy) = &copy {
            why.message.push_str(&format!(
                "; the copy of the ignored files stays at {}",
                copy.path.display()
            ));
        }
    }
    why
}

/// A close that was killed while it removed the workspace leaves a workspace that is only partly there.
/// It is moved aside, never deleted, so that the change can be closed. Only when the removal had started,
/// `HEAD` is still the head that was being closed and tracked files (or `.git`) are really gone. What the
/// workspace holds and the record does not is saved before its git dir goes. Returns the change as it is
/// now and where the folder went.
pub fn set_leftover_aside(ctx: &Ctx, change: Change) -> Result<(Change, Option<PathBuf>)> {
    // written right before the removal, never before: a run killed earlier removed nothing
    if change.local.get("closing").and_then(Value::as_str) != Some(&change.head.to_string()) {
        return Ok((change, None));
    }
    let Some(ws) = ctx.workspace_of(&change).filter(|ws| ws.is_dir()) else {
        return Ok((change, None));
    };
    let admin = ctx
        .registered_admin(&ws)
        .filter(|admin| ctx.marker_names(admin, &change));
    if let Some(admin) = &admin {
        if ctx.head_of(admin)? != (Some(change.head), None) {
            return Ok((change, None));
        }
    }
    let half = match ctx.workspace_state(&change) {
        Workspace::Ok { .. } => {
            let out = run(&ws, WorkspaceOp::StatusAll)
                .map_err(|e| Refusal::failed(format!("git status: {e}")))?;
            let lines: Vec<&str> = out.split('\0').filter(|l| !l.is_empty()).collect();
            // files that the removal had taken, next to files written since: nothing tracked was edited
            lines.iter().any(|l| l.starts_with(" D"))
                && lines
                    .iter()
                    .all(|l| l.starts_with(" D") || l.starts_with("??"))
        }
        // the removal took `.git`; a folder that has one is something else
        _ => ws.join(".git").symlink_metadata().is_err(),
    };
    if !half || !ws.starts_with(ctx.workspaces()) {
        return Ok((change, None));
    }
    let change = match &admin {
        Some(admin) => {
            let update = edges::update(ctx, &change, change.head, &edges::reflog(admin))?;
            super::write_update(ctx, &change, &update)?
        }
        None => change,
    };
    let aside = leftover(ctx, &change.id);
    fs::rename(&ws, &aside)?;
    if let Some(admin) = admin {
        fs::remove_dir_all(admin)?;
    }
    Ok((change, Some(aside)))
}

/// A free name for a folder that is moved aside.
fn leftover(ctx: &Ctx, cid: &str) -> PathBuf {
    ctx.workspaces().join(format!("{cid}.leftover-{}", now()))
}

/// Is the folder that an unfinished `reopen` left a workspace that it can go on with? Its git dir names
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
    let out = run(path, WorkspaceOp::StatusAll)
        .map_err(|e| Refusal::failed(format!("git status: {e}")))?;
    Ok(!out
        .split('\0')
        .any(|l| l.starts_with(" D") || l.starts_with("D ")))
}

/// What `reopen` did.
pub struct Reopened {
    pub workspace: PathBuf,
    pub status: String,
    pub restored: usize,
    pub skipped: Vec<String>,
    /// A copy that stays because not everything of it went back.
    pub copy: Option<PathBuf>,
}

/// Bring a closed change back into a workspace of its own. The caller holds the lock of the change.
pub fn reopen(ctx: &Ctx, change: &Change, dry_run: bool) -> Result<Reopened> {
    let cid = &change.id;
    let look = format!("stw change show {cid}");
    if !change.closed {
        return Err(Refusal::new(
            "not-closed",
            format!("change {cid} is not closed"),
            look,
        ));
    }
    let default = ctx.workspaces().join(cid);
    let path = change
        .local
        .get("workspace")
        .and_then(Value::as_str)
        .map(PathBuf::from)
        .unwrap_or_else(|| default.clone());
    if path.parent() != Some(ctx.workspaces().as_path())
        || matches!(path.components().next_back(), Some(Component::ParentDir))
    {
        return Err(Refusal::new(
            "workspace-outside",
            format!(
                "the recorded workspace {} is not below {}",
                path.display(),
                ctx.workspaces().display()
            ),
            look,
        ));
    }
    // an earlier `reopen` that did not finish may have left the folder
    let found = path.symlink_metadata().ok();
    let mut resume = false;
    if let Some(found) = &found {
        let ours = change.local.contains_key("reopening")
            && found.is_dir()
            && !path.join(".git").is_dir()
            && ctx.admin_dir(&path).is_none_or(|admin| {
                Ctx::marker(&admin).is_empty() || ctx.marker_names(&admin, change)
            });
        if !ours {
            return Err(Refusal::new(
                "workspace-exists",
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
    let copy = Some(archive_path(ctx, cid)?).filter(|c| c.is_dir());
    let tarball = ctx.local_dir()?.join(format!("{cid}.ignored.tar.gz"));
    let mut done = Reopened {
        workspace: path.clone(),
        status: status.clone(),
        restored: 0,
        skipped: Vec::new(),
        copy: tarball.is_file().then_some(tarball),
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
        add_workspace(ctx, cid, &path, change.head)?;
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
            super::discard_workspace(ctx, &path);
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
    local.insert("workspace".into(), json!(p2s(&path)));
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
