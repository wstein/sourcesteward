//! `stw change resolve`: the oldest open conflict of a Change is opened in its worktree, the edited files are taken
//! back, and the commits that follow are computed again from the commits that the rebase replayed. A view is read once,
//! here, to check it against the sides it was made from; it is never an input of a merge.
//!
//! While it is open the worktree stands at the conflict commit and the local record of the Change holds a note; nothing
//! that moves or records the head runs. The note of a `--done` holds its outcome before the worktree is touched, so
//! that the next call finishes a run that was stopped.
mod rerere;

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use gix::bstr::{BStr, ByteSlice};
use gix::object::tree::EntryKind;
use gix::objs::Write as _;
use gix::ObjectId;
use serde_json::{json, Value};

use super::close::{self, Place};
use super::conflict_gate::{self, copies, Pending};
use super::land;
use super::proof::changed_paths;
use super::store::{Change, Ctx};
use super::trash;
use super::view::display_text;
use super::{conflict_records, edges, stamp, stand, write_update, Refusal, Report, Result};
use crate::conflicts::record::{decode_path, OriginKind, PathRecord, Record, State};
use crate::conflicts::replay::{former_names, records, replay_keeping, suggested_name, view};
use crate::conflicts::text::{Document, Refused};
use crate::conflicts::Merge;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::journal;
use crate::oplog::undo::RETAINED_RUNS;
use crate::oplog::undo_plan::shell_word;
use crate::output::{p2s, short};
use crate::replay::{chain, ReplayError};

/// The key of the note in the local record of a Change.
pub(super) const NOTE: &str = "resolve";
const BACKUPS: &str = "refs/stw/resolve-backup/";

/// Refuse what moves or records the head while a resolve is open.
pub(super) fn require_closed(ctx: &Ctx, change: &Change) -> Result<()> {
    if !change.local.contains_key(NOTE) {
        return Ok(());
    }
    let cid = &change.id;
    if ctx.worktree_of(change).is_some_and(|path| !path.is_dir()) {
        return Err(folder_gone(cid));
    }
    Err(Refusal::new(
        "resolve-open",
        format!(
            "{cid} has a resolve open: finish it with `stw change resolve {cid} --done` or leave it with \
             `stw change resolve {cid} --abort`"
        ),
        format!("stw change resolve {cid} --done"),
    ))
}

fn folder_gone(cid: &str) -> Refusal {
    let abort = format!("stw change resolve {cid} --abort");
    Refusal::new(
        "no-worktree",
        format!(
            "{cid} has a resolve open and its worktree folder is gone: `{abort}` leaves it, the saved head stays"
        ),
        abort,
    )
}

/// Keep what the git dir of a worktree without its folder holds beyond the conflict commit, and put its HEAD on `to`.
/// Returns the commit that keeps it.
fn leave_admin(
    ctx: &Ctx,
    change: &Change,
    note: &Value,
    admin: &Path,
    to: ObjectId,
) -> Result<Option<ObjectId>> {
    let (Some(head), None) = ctx.head_of(admin)? else {
        return Ok(None);
    };
    let Some(at) = oid(&note["commit"]) else {
        return Err(unread_note());
    };
    let index = git_runner::shared()
        .run(
            &ctx.main,
            Op::Worktree(WorktreeOp::WriteTree(admin.join("index"))),
        )
        .ok()
        .and_then(|out| output_id(&out.stdout).ok());
    let mut kept = None;
    let own = ![at, change.head, to].contains(&head);
    let staged = index.filter(|index| {
        [at, change.head, to, head]
            .iter()
            .all(|c| tree_of(&ctx.repo, *c).ok() != Some(*index))
    });
    if own || staged.is_some() {
        let tree = match staged {
            Some(index) => index,
            None => tree_of(&ctx.repo, head)?,
        };
        let commit = backup_commit(ctx, tree, vec![head], "stw: index of an open resolve\n")?;
        keep_ref(ctx, &change.id, commit)?;
        kept = Some(commit);
    }
    if head != to {
        let new = admin.join("HEAD.stw-new");
        std::fs::write(&new, format!("{to}\n"))?;
        std::fs::rename(new, admin.join("HEAD"))?;
    }
    Ok(kept)
}

/// Close the resolve of a Change whose worktree folder is gone: a stopped `--done` is finished, an open one is left.
/// Returns what was kept.
pub(super) fn close_gone(ctx: &Ctx, mut change: Change) -> Result<Option<ObjectId>> {
    let Some(note) = change.local.get(NOTE).cloned() else {
        return Ok(None);
    };
    let to = oid(&note["done"]["head"]).unwrap_or(change.head);
    if note["done"].is_object() {
        let line = super::restack::line(ctx, &change);
        if line
            .iter()
            .position(|id| id == &change.id)
            .is_some_and(|index| index + 1 < line.len())
        {
            return Err(folder_gone(&change.id));
        }
    }
    let kept = match close::place(ctx, &change)? {
        Place::Gone { admin: Some(admin) } => leave_admin(ctx, &change, &note, &admin, to)?,
        _ => None,
    };
    if note["done"].is_object() {
        finish(ctx, change, &note, None)?;
    } else {
        set_note(ctx, &mut change, None)?;
    }
    Ok(kept)
}

fn unread_note() -> Refusal {
    Refusal::failed("the note of the open resolve cannot be read")
}

/// A refusal of an open resolve that ends at `stw undo`, which needs the resolve left first.
fn leave_first(cid: &str, mut refusal: Refusal) -> Refusal {
    if matches!(
        refusal.code,
        "resolve-later-commit" | "resolve-unsupported" | "resolve-rewritten"
    ) {
        let abort = format!("stw change resolve {cid} --abort");
        refusal.message = refusal
            .message
            .replace("`stw undo`", &format!("`{abort}`, then `stw undo`"));
        refusal.next = abort;
    }
    refusal
}

/// The paths of `paths` that the commit `at` holds: the files that stw wrote there.
fn written(
    repo: &gix::Repository,
    at: ObjectId,
    paths: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let tree = tree_of(repo, at)?;
    let mut found = BTreeSet::new();
    for path in paths {
        if entry(repo, tree, path)?.is_some() {
            found.insert(path.clone());
        }
    }
    Ok(found)
}

fn is_at_or_below(path: &str, top: &str) -> bool {
    path.strip_prefix(top)
        .is_some_and(|below| below.is_empty() || below.starts_with('/'))
}

/// The paths that a move from `from` to `to` writes. Names that are not UTF-8 cannot be judged here: refused.
fn written_by(ctx: &Ctx, cid: &str, from: ObjectId, to: ObjectId) -> Result<BTreeSet<String>> {
    let (mut found, mut odd) = (BTreeSet::new(), Vec::new());
    for path in changed_paths(ctx, from, to)? {
        match String::from_utf8(path) {
            Ok(path) => {
                found.insert(path);
            }
            Err(e) => odd.push(format!("{:?}", e.as_bytes().as_bstr())),
        }
    }
    if odd.is_empty() {
        return Ok(found);
    }
    Err(Refusal::new(
        "resolve-unsupported",
        format!(
            "{cid}: a move between {} and {} writes names that are not UTF-8: {}; nothing was changed. \
             A commit of your own that adds one is taken back with `git reset --keep`; for one of the Change \
             `stw undo` takes the rebase back",
            short(&from.to_string()),
            short(&to.to_string()),
            odd.join(", ")
        ),
        format!("stw change show {cid}"),
    ))
}

/// The refusal for what a move would take away.
fn in_the_way<'a>(files: impl Iterator<Item = &'a String>, next: String) -> Refusal {
    let files: Vec<String> = files.map(|p| display_text(p)).collect();
    Refusal::new(
        "resolve-in-the-way",
        format!(
            "files beside the conflict would be overwritten: {}; move them away first",
            files.join(", ")
        ),
        next,
    )
}

/// Move what stands in the way as a whole to a new folder of the trash, after the note has its place.
fn set_aside(
    ctx: &Ctx,
    change: &mut Change,
    note: &mut Value,
    worktree: &Worktree,
    risk: &BTreeMap<String, String>,
) -> Result<()> {
    if risk.is_empty() {
        return Ok(());
    }
    let all: BTreeSet<&String> = risk.values().collect();
    let tops: Vec<&String> = all
        .iter()
        .filter(|top| !all.iter().any(|up| up != *top && is_at_or_below(top, up)))
        .copied()
        .collect();
    let to = trash::fresh_path(ctx, &change.id)?;
    let mut places = note["moved"].as_array().cloned().unwrap_or_default();
    places.push(json!({"to": p2s(&to), "names": tops}));
    note["moved"] = json!(places);
    set_note(ctx, change, Some(note.clone()))?;
    for top in tops {
        // a folder that is moved already took what was below it
        if worktree.path.join(top).symlink_metadata().is_err() {
            continue;
        }
        let new = to.join(top);
        std::fs::create_dir_all(new.parent().unwrap_or(&to))?;
        std::fs::rename(worktree.path.join(top), new)?;
        journal::kill_point("resolve-abort-between-moves");
    }
    Ok(())
}

/// Refuse `--abort` before it changes anything when something in the way cannot be moved.
fn require_movable(cid: &str, worktree: &Worktree, risk: &BTreeMap<String, String>) -> Result<()> {
    let refusal = |top: &str, why: String| {
        Refusal::new(
            "resolve-unsupported",
            format!("{cid}: {} is in the way and {why}", display_text(top)),
            format!("stw change show {cid}"),
        )
    };
    for top in risk.values().collect::<BTreeSet<_>>() {
        let full = worktree.path.join(top);
        if full.symlink_metadata().is_err() {
            continue;
        }
        // the move takes the name out of its folder
        if let Some(folder) = full.parent() {
            use rustix::fs::Access;
            if rustix::fs::access(folder, Access::WRITE_OK | Access::EXEC_OK).is_err() {
                // the root of the worktree has no name below itself
                let named = match folder.strip_prefix(&worktree.path) {
                    Ok(below) if !below.as_os_str().is_empty() => {
                        format!("the folder {}", display_text(&p2s(below)))
                    }
                    _ => format!("the worktree {}", display_text(&p2s(&worktree.path))),
                };
                return Err(refusal(
                    top,
                    format!("cannot be moved: {named} is not writable; make it writable"),
                ));
            }
        }
        match holds_link_to_data(&full) {
            Ok(false) => {}
            Ok(true) => {
                return Err(refusal(
                    top,
                    format!(
                        "holds a repository that cannot be moved safely; save what is yours in it, then remove it: \
                         a submodule with `git -C {} submodule deinit -- {}`",
                        shell_word(&p2s(&worktree.path)),
                        shell_word(top)
                    ),
                ))
            }
            Err((path, e)) => {
                let path = path.strip_prefix(&worktree.path).unwrap_or(&path);
                return Err(refusal(
                    top,
                    format!(
                        "cannot be moved: {}: {e}; make it readable and writable",
                        display_text(&p2s(path))
                    ),
                ));
            }
        }
    }
    Ok(())
}

/// Refuse a move of HEAD that would write over files of one's own.
fn require_free(cid: &str, mut files: Vec<String>, next: &str) -> Result<()> {
    if files.is_empty() {
        return Ok(());
    }
    files.sort();
    files.dedup();
    Err(Refusal::new(
        "resolve-in-the-way",
        format!(
            "files of your own would be overwritten: {}; move them away first",
            files
                .iter()
                .map(|p| display_text(p))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        format!("{next} {cid}"),
    ))
}

/// Staged content that is not what its file holds is lost by a move of HEAD: refuse, whatever file beside the
/// conflict it is.
fn require_staged_fits(worktree: &Worktree, known: &BTreeSet<String>) -> Result<()> {
    let status = worktree.git(WorktreeOp::StatusAll)?;
    let mut rows = status.split(|b| *b == 0);
    let mut lost = Vec::new();
    while let Some(row) = rows.next() {
        let (Some([staged, unstaged]), Some(path)) = (row.get(..2), row.get(3..)) else {
            continue;
        };
        if matches!(staged, b'R' | b'C') {
            rows.next();
        }
        let path = String::from_utf8_lossy(path).into_owned();
        if !matches!(staged, b' ' | b'?' | b'!') && *unstaged != b' ' && !known.contains(&path) {
            lost.push(path);
        }
    }
    if lost.is_empty() {
        return Ok(());
    }
    let words: Vec<String> = lost.iter().map(|p| shell_word(p)).collect();
    let command = format!(
        "git -C {} add -A -- {}",
        shell_word(&p2s(&worktree.path)),
        words.join(" ")
    );
    Err(Refusal::new(
        "resolve-staged",
        format!(
            "what is staged differs from the file and would be lost: {}; commit it or stage the file again",
            lost.iter().map(|p| display_text(p)).collect::<Vec<_>>().join(", ")
        ),
        command,
    ))
}

fn oid(value: &Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
}

/// A file or folder that a write of a move meets, with the topmost path that is in the way. Only what `compare` marks
/// can still turn out to be saved; everything else is in the way as it stands.
struct Met {
    file: String,
    top: String,
    compare: bool,
}

fn is_repository(folder: &Path) -> bool {
    folder.join(".git").symlink_metadata().is_ok()
}

fn holds_repository(folder: &Path) -> Result<bool> {
    if is_repository(folder) {
        return Ok(true);
    }
    for one in std::fs::read_dir(folder)? {
        let one = one?;
        if one.file_type()?.is_dir() && holds_repository(&one.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `top` or a folder in it has a `.git` that only points to its data: moving it breaks that repository. A
/// folder that cannot be read or written is returned with the reason: it could not be moved to another folder.
fn holds_link_to_data(top: &Path) -> std::result::Result<bool, (PathBuf, std::io::Error)> {
    let fail = |e| (top.to_path_buf(), e);
    let found = top.symlink_metadata().map_err(fail)?;
    if !found.is_dir() {
        return Ok(false);
    }
    if found.permissions().readonly() {
        return Err(fail(std::io::ErrorKind::PermissionDenied.into()));
    }
    if top
        .join(".git")
        .symlink_metadata()
        .is_ok_and(|m| !m.is_dir())
    {
        return Ok(true);
    }
    for one in std::fs::read_dir(top).map_err(fail)? {
        let one = one.map_err(fail)?;
        if one.file_name() != ".git" && holds_link_to_data(&one.path())? {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether git can read what is at `path`: a link, or a file that opens.
fn readable(path: &Path, kind: std::fs::FileType) -> bool {
    kind.is_symlink() || (kind.is_file() && std::fs::File::open(path).is_ok())
}

const FOLDER: u16 = 0o040000;
const SUBMODULE: u16 = 0o160000;

fn mode(repo: &gix::Repository, tree: ObjectId, path: &str) -> Result<Option<u16>> {
    Ok(entry(repo, tree, path)?.map(|(mode, _)| mode))
}

/// The worktree of the Change and what a command needs of it.
struct Worktree {
    path: PathBuf,
    admin: PathBuf,
}

impl Worktree {
    fn of(ctx: &Ctx, change: &Change) -> Result<Self> {
        let place: Place = close::place(ctx, change)?;
        let (path, admin) = place.here().ok_or_else(|| {
            Refusal::new(
                "no-worktree",
                "resolve requires the Change worktree",
                format!("stw change show {}", change.id),
            )
        })?;
        Ok(Self {
            path: path.to_path_buf(),
            admin: admin.to_path_buf(),
        })
    }

    fn git(&self, op: WorktreeOp) -> Result<Vec<u8>> {
        Ok(git_runner::shared()
            .run(&self.path, Op::Worktree(op))
            .map_err(|e| Refusal::failed(format!("git in {}: {e}", self.path.display())))?
            .stdout)
    }

    fn move_to(&self, to: ObjectId) -> Result<()> {
        self.git(WorktreeOp::MoveHead { target: hex(to)? })?;
        Ok(())
    }

    /// Move although other files hold uncommitted work: git keeps it, or refuses the move.
    fn move_beside(&self, to: ObjectId) -> Result<()> {
        // exit 1 here only says that some file is modified
        let _ = self.git(WorktreeOp::RefreshIndex {
            ignore_submodules: true,
        });
        self.git(WorktreeOp::ResetBeside { target: hex(to)? })?;
        Ok(())
    }

    /// HEAD, which has to be detached and no Git operation in progress.
    fn head(&self, ctx: &Ctx, cid: &str) -> Result<ObjectId> {
        if close::OPERATION_MARKERS
            .iter()
            .any(|marker| self.admin.join(marker).exists())
        {
            return Err(Refusal::new(
                "worktree-busy",
                "a Git operation is in progress in the worktree of the Change: finish it first",
                format!("git -C {} status", shell_word(&p2s(&self.path))),
            ));
        }
        match ctx.head_of(&self.admin)? {
            (Some(head), None) => Ok(head),
            _ => Err(Refusal::new(
                "worktree-on-branch",
                format!("the worktree of {cid} is on a branch; `git checkout --detach` there keeps everything"),
                format!("git -C {} checkout --detach", shell_word(&p2s(&self.path))),
            )),
        }
    }

    /// The tree of the index of this worktree.
    fn index_tree(&self) -> Result<ObjectId> {
        output_id(&self.git(WorktreeOp::WriteTree(self.admin.join("index")))?)
    }

    /// `base` with the files of `paths` as they are in the worktree now, filtered as `git add` does it. An ignored file
    /// is taken only when it is `named` or staged, so that no other one gets into a commit; a folder brings what is not
    /// ignored in it.
    fn tree_with(
        &self,
        ctx: &Ctx,
        base: ObjectId,
        paths: &BTreeSet<String>,
        named: &BTreeSet<String>,
    ) -> Result<ObjectId> {
        let staged = self.index_tree()?;
        let ignored = self.git(WorktreeOp::Untracked { ignored: true })?;
        let ignored: BTreeSet<&[u8]> = ignored.split(|b| *b == 0).collect();
        let temp = tempfile::tempdir()?;
        let index = temp.path().join("index");
        self.git(WorktreeOp::LoadIndex {
            tree: hex(base)?,
            index: Some(index.clone()),
        })?;
        // `git add` refuses a folder that holds nothing but ignored files
        let untracked = self.git(WorktreeOp::Untracked { ignored: false })?;
        let (mut files, mut folders) = (Vec::new(), Vec::new());
        for path in paths {
            // what is left out here is never taken for unchanged: `at_risk` asks only for what `meet` reaches
            if self.closed_to_git(path) {
                continue;
            }
            let tracked = entry(&ctx.repo, base, path)?.is_some();
            match self.path.join(path).symlink_metadata() {
                Ok(found) if found.is_dir() => {
                    let below = format!("{path}/");
                    if (tracked
                        || untracked
                            .split(|b| *b == 0)
                            .any(|one| one.starts_with(below.as_bytes())))
                        && !holds_repository(&self.path.join(path))?
                    {
                        folders.push(path.clone());
                    }
                }
                Ok(_)
                    if tracked
                        || named.contains(path)
                        || !ignored.contains(path.as_bytes())
                        || entry(&ctx.repo, staged, path)?.is_some() =>
                {
                    files.push(path.clone())
                }
                Ok(_) => {}
                Err(_) if tracked => files.push(path.clone()),
                Err(_) => {}
            }
        }
        for (paths, ignored_too) in [(files, true), (folders, false)] {
            if !paths.is_empty() {
                self.git(WorktreeOp::Capture {
                    index: index.clone(),
                    paths,
                    ignored_too,
                })?;
            }
        }
        output_id(&self.git(WorktreeOp::WriteTree(index))?)
    }

    /// The first path Git cannot cross and its type.
    fn obstruction<'a>(&self, path: &'a str) -> Option<(&'a str, std::fs::FileType)> {
        let ends = path
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([path.len()]);
        for end in ends {
            let prefix = &path[..end];
            let one = self.path.join(prefix);
            let found = one.symlink_metadata().ok()?;
            if !found.is_dir() {
                return (end < path.len()).then_some((prefix, found.file_type()));
            }
            if is_repository(&one) {
                return Some((prefix, found.file_type()));
            }
        }
        None
    }

    fn closed_to_git(&self, path: &str) -> bool {
        self.obstruction(path).is_some()
    }

    /// The files of `paths` that stand in the folder and that neither `head` nor, with the same content, `result`
    /// holds: they are one's own, and nothing removes or overwrites them.
    fn own_files(
        &self,
        ctx: &Ctx,
        head: ObjectId,
        result: Option<ObjectId>,
        paths: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        let tree = tree_of(&ctx.repo, head)?;
        let disk = self.tree_with(ctx, tree, paths, &BTreeSet::new())?;
        let mut own = BTreeSet::new();
        for path in paths {
            let there = self
                .path
                .join(path)
                .symlink_metadata()
                .is_ok_and(|m| !m.is_dir());
            if !there || entry(&ctx.repo, tree, path)?.is_some() {
                continue;
            }
            if let Some(result) = result {
                let written = entry(&ctx.repo, tree_of(&ctx.repo, result)?, path)?;
                if written.is_some() && written == entry(&ctx.repo, disk, path)? {
                    continue;
                }
            }
            own.insert(path.clone());
        }
        Ok(own)
    }

    /// The paths of `paths` that are folders here and in `tree`.
    fn kept_folders(
        &self,
        repo: &gix::Repository,
        tree: ObjectId,
        paths: &BTreeSet<String>,
    ) -> Result<BTreeSet<String>> {
        let mut found = BTreeSet::new();
        for path in paths {
            if self
                .path
                .join(path)
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
                && entry(repo, tree, path)?.is_some_and(|(mode, _)| mode == 0o040000)
            {
                found.insert(path.clone());
            }
        }
        Ok(found)
    }

    /// The one rule of what a step may remove or overwrite. Where a write of `writes` goes, and in each folder above,
    /// the kind on disk is compared with the kind at HEAD: a file or link is free with the content of HEAD, or when it
    /// is `held` elsewhere with the content it has now. Everything else is in the way, unchecked. Returns it with the
    /// topmost path that stands in the way. With `folders_stay`, a folder where `result` has one keeps what is in it.
    #[allow(clippy::too_many_arguments)]
    fn at_risk(
        &self,
        ctx: &Ctx,
        head: ObjectId,
        result: (&gix::Repository, ObjectId),
        writes: &BTreeSet<String>,
        folders_stay: bool,
        named: &BTreeSet<String>,
        held: impl Fn(&str, (u16, ObjectId)) -> Result<bool>,
    ) -> Result<BTreeMap<String, String>> {
        let tree = tree_of(&ctx.repo, head)?;
        let after = (result.0, tree_of(result.0, result.1)?);
        let mut met = Vec::new();
        for write in writes {
            self.meet(&ctx.repo, tree, after, write, folders_stay, &mut met)?;
        }
        let compare: BTreeSet<String> = met
            .iter()
            .filter(|one| one.compare)
            .map(|one| one.file.clone())
            .collect();
        let disk = self.tree_with(ctx, tree, &compare, named)?;
        let mut found = BTreeMap::new();
        for Met { file, top, compare } in met {
            let now = match compare {
                true => entry(&ctx.repo, disk, &file)?,
                false => None,
            };
            let safe = match now {
                Some(now) => entry(&ctx.repo, tree, &file)? == Some(now) || held(&file, now)?,
                None => false,
            };
            if !safe {
                found.insert(file, top);
            }
        }
        Ok(found)
    }

    /// What a write of `path` meets on disk, going down from the root of the worktree and then through a folder that
    /// is at `path`. A submodule that stays one is not touched; an empty folder holds nothing of anyone.
    fn meet(
        &self,
        repo: &gix::Repository,
        head: ObjectId,
        result: (&gix::Repository, ObjectId),
        path: &str,
        folders_stay: bool,
        met: &mut Vec<Met>,
    ) -> Result<()> {
        let mut add = |file: &str, top: &str, compare: bool| {
            met.push(Met {
                file: file.to_string(),
                top: top.to_string(),
                compare,
            })
        };
        // a submodule is never looked into: unless it is empty, it is in the way as a whole
        let closed = |folder: &str| -> Result<bool> {
            let full = self.path.join(folder);
            Ok(is_repository(&full)
                || (mode(repo, head, folder)? == Some(SUBMODULE)
                    && !std::fs::read_dir(&full).is_ok_and(|mut found| found.next().is_none())))
        };
        let ends = path
            .match_indices('/')
            .map(|(at, _)| at)
            .chain([path.len()]);
        for end in ends {
            let one = &path[..end];
            let full = self.path.join(one);
            let kind = match full.symlink_metadata() {
                Ok(found) => found.file_type(),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
                // the folder above cannot be searched: it is in the way as a whole
                Err(_) => {
                    let up = one.rsplit_once('/').map_or(one, |(up, _)| up);
                    add(up, up, false);
                    return Ok(());
                }
            };
            if !kind.is_dir() {
                add(one, one, readable(&full, kind));
                return Ok(());
            }
            if mode(repo, head, one)? == Some(SUBMODULE)
                && mode(result.0, result.1, one)? == Some(SUBMODULE)
            {
                return Ok(());
            }
            if closed(one)? {
                add(one, one, false);
                return Ok(());
            }
        }
        if folders_stay && mode(result.0, result.1, path)? == Some(FOLDER) {
            return Ok(());
        }
        let mut folders = vec![path.to_string()];
        while let Some(folder) = folders.pop() {
            let Ok(inside) = std::fs::read_dir(self.path.join(&folder)) else {
                add(&folder, path, false);
                continue;
            };
            for one in inside {
                let one = one?;
                let name = one.file_name();
                let utf8 = name.to_str().is_some();
                let name = format!("{folder}/{}", name.to_string_lossy());
                let kind = one.file_type()?;
                if !kind.is_dir() {
                    add(&name, path, utf8 && readable(&one.path(), kind));
                } else if !utf8 || closed(&name)? {
                    add(&name, path, false);
                } else {
                    folders.push(name);
                }
            }
        }
        Ok(())
    }

    /// Put `paths` back to HEAD, in the index and in the files. Their content has to be kept before this. A file of
    /// one's own stays; one that HEAD lacks goes only when `result` writes the same again.
    fn restore(
        &self,
        ctx: &Ctx,
        head: ObjectId,
        result: Option<ObjectId>,
        paths: &BTreeSet<String>,
    ) -> Result<()> {
        // a folder that the result has too stays as it is: only the index is told, so that the move leaves it
        let mut index_only = BTreeSet::new();
        if let Some(result) = result {
            let kept = self.kept_folders(&ctx.repo, tree_of(&ctx.repo, result)?, paths)?;
            for path in paths {
                if kept.iter().any(|top| is_at_or_below(path, top)) {
                    index_only.insert(path.clone());
                }
            }
            if !kept.is_empty() {
                self.git(WorktreeOp::RestoreIndex {
                    source: hex(result)?,
                    paths: kept.into_iter().collect(),
                })?;
            }
        }
        let paths: BTreeSet<String> = paths.difference(&index_only).cloned().collect();
        let own = self.own_files(ctx, head, result, &paths)?;
        let tree = tree_of(&ctx.repo, head)?;
        let index = self.index_tree()?;
        let mut known = Vec::new();
        for path in paths.difference(&own) {
            if entry(&ctx.repo, tree, path)?.is_some() || entry(&ctx.repo, index, path)?.is_some() {
                known.push(path.clone());
            } else if self
                .path
                .join(path)
                .symlink_metadata()
                .is_ok_and(|m| !m.is_dir())
            {
                std::fs::remove_file(self.path.join(path))?;
            }
        }
        if !known.is_empty() {
            self.git(WorktreeOp::RestorePaths { paths: known })?;
        }
        Ok(())
    }
}

fn hex(id: ObjectId) -> Result<Hex40> {
    Hex40::parse(&id.to_string())
        .ok_or_else(|| Refusal::failed("only SHA-1 repositories are supported"))
}

fn output_id(out: &[u8]) -> Result<ObjectId> {
    ObjectId::from_hex(out.trim_ascii())
        .map_err(|e| Refusal::failed(format!("git write-tree: {e}")))
}

fn tree_of(repo: &gix::Repository, commit: ObjectId) -> Result<ObjectId> {
    Ok(repo
        .find_commit(commit)?
        .tree_id()
        .map_err(|e| Refusal::failed(e.to_string()))?
        .detach())
}

fn parents(repo: &gix::Repository, commit: ObjectId) -> Result<Vec<ObjectId>> {
    Ok(repo
        .find_commit(commit)?
        .parent_ids()
        .map(|id| id.detach())
        .collect())
}

/// The mode and id at `path`, a folder too.
fn entry(repo: &gix::Repository, tree: ObjectId, path: &str) -> Result<Option<(u16, ObjectId)>> {
    let tree = repo.find_tree(tree)?;
    let lookup = |path: &str| {
        tree.clone()
            .lookup_entry(path.split('/'))
            .map(|found| found.map(|e| (e.mode().value(), e.object_id())))
            .map_err(|e| Refusal::failed(e.to_string()))
    };
    // nothing lies below what is not a folder, and a submodule's commit is not to be looked for
    for (at, _) in path.match_indices('/') {
        if lookup(&path[..at])?.map(|(mode, _)| mode) != Some(FOLDER) {
            return Ok(None);
        }
    }
    lookup(path)
}

/// One file of a record.
struct File {
    path: String,
    /// The other names that the file has on a side of the record.
    also: Vec<String>,
    /// The view that the file holds; `None`: the file holds no marker blocks and has to be named to `--done`.
    view: Option<Document>,
    record: PathRecord,
}

impl File {
    fn labels(&self) -> Vec<(String, Option<ObjectId>)> {
        self.record
            .terms
            .terms()
            .iter()
            .map(|term| {
                let text = term
                    .label
                    .split(['\u{1e}', '\u{1f}'])
                    .next()
                    .unwrap_or_default();
                (display_text(text), term.side.map(|side| side.oid))
            })
            .collect()
    }

    fn shown(&self) -> String {
        let mut shown = display_text(&self.path);
        let was: Vec<String> = former_names(&self.record.terms)
            .iter()
            .map(|name| display_text(&name.to_string()))
            .collect();
        if !was.is_empty() {
            shown = format!("{shown} (was {})", was.join(", "));
        }
        shown
    }
}

fn text_path(raw: &[u8], cid: &str) -> Result<String> {
    String::from_utf8(raw.to_vec()).map_err(|_| {
        Refusal::new(
            "resolve-unsupported",
            "a file name of the conflict is not UTF-8: `stw undo` takes the rebase back",
            format!("stw change show {cid}"),
        )
    })
}

/// The files of a record, with the view that the conflict commit `at` holds of each.
fn files(ctx: &Ctx, cid: &str, record: &Record, at: ObjectId) -> Result<Vec<File>> {
    let tree = tree_of(&ctx.repo, at)?;
    let mem = crate::replay::sandbox(&ctx.repo)?;
    let mut found = Vec::new();
    for one in &record.paths {
        let raw = decode_path(&one.path)
            .ok_or_else(|| Refusal::failed("a conflict record names no valid path"))?;
        let path = text_path(&raw, cid)?;
        let mut also = Vec::new();
        for name in former_names(&one.terms)
            .into_iter()
            .chain(suggested_name(&one.terms))
        {
            also.push(text_path(&name, cid)?);
        }
        let there = entry(&mem, tree, &path)?;
        let view = match view(&mem, &one.terms)? {
            Some(document) if document.blocks().next().is_some() => {
                let text = mem.write_blob(document.render())?.detach();
                there
                    .is_some_and(|(_, oid)| oid == text)
                    .then_some(document)
            }
            _ => None,
        };
        found.push(File {
            path,
            also,
            view,
            record: one.clone(),
        });
    }
    Ok(found)
}

fn require_no_submodule(files: &[File]) -> Result<()> {
    let link = |file: &&File| {
        file.record
            .terms
            .terms()
            .iter()
            .any(|t| t.side.is_some_and(|s| s.mode == 0o160000))
    };
    match files.iter().find(link) {
        None => Ok(()),
        Some(file) => Err(Refusal::new(
            "resolve-unsupported",
            format!(
                "{}: a submodule conflict is not resolved by stw; `stw undo` takes the rebase back",
                file.shown()
            ),
            "stw undo",
        )),
    }
}

/// Every name that a file of `files` has.
fn names(files: &[File]) -> BTreeSet<String> {
    files
        .iter()
        .flat_map(|file| std::iter::once(&file.path).chain(&file.also))
        .cloned()
        .collect()
}

/// The last commit that a rebase of stw computed, in the stand of the saved head. Above it are commits of one's own.
fn derived_tip(change: &Change) -> Option<ObjectId> {
    let mut found: BTreeMap<ObjectId, ObjectId> = BTreeMap::new();
    for edge in change.facts("edge") {
        let (Some(old), Some(new)) = (oid(&edge["old"]), oid(&edge["new"])) else {
            continue;
        };
        let derived = if edge["replayed"].is_array() {
            Some(oid(&edge["derived"]).unwrap_or(new))
        } else {
            found.get(&oid(&edge["restores"]).unwrap_or(old)).copied()
        };
        match derived {
            Some(derived) => found.insert(new, derived),
            None => found.remove(&new),
        };
    }
    found.get(&change.head).copied()
}

fn rewritten(cid: &str) -> Refusal {
    Refusal::new(
        "resolve-rewritten",
        format!(
            "{cid}: the conflict commit or a commit of the rebase was rewritten since (amend, squash, absorb or a \
             rebase by hand); `stw undo` goes back to the stand of the rebase"
        ),
        "stw undo",
    )
}

/// The oldest open conflict commit of the Change, with its record.
fn oldest(ctx: &Ctx, change: &Change) -> Result<Option<(ObjectId, Pending, Vec<Pending>)>> {
    let cid = &change.id;
    let mut pending = conflict_gate::pending(ctx, change)?;
    if pending.is_empty() {
        return Ok(None);
    }
    for commit in chain(&ctx.repo, change.base()?, change.head)? {
        if let Some(at) = pending.iter().position(|one| one.commits.contains(&commit)) {
            let target = pending.remove(at);
            return Ok(Some((commit, target, pending)));
        }
    }
    Err(rewritten(cid))
}

/// The other side of what is open: what to do about each file.
fn describe(
    report: &mut Report,
    ctx: &Ctx,
    cid: &str,
    at: ObjectId,
    files: &[File],
    worktree: &Worktree,
) -> Result<()> {
    let message = ctx.repo.find_commit(at)?.message_raw_sloppy().to_owned();
    let subject = message.lines().next().unwrap_or_default().to_str_lossy();
    let _ = writeln!(
        report.text,
        "{cid}: resolve open at {} {}",
        short(&at.to_string()),
        display_text(&subject)
    );
    let mut named = Vec::new();
    let mut rows = Vec::new();
    for file in files {
        // A partial replay may have solved every block in just this file.
        // Solved text files still need no explicit path after --done.
        let mut row = json!({"path": file.path, "markers": false});
        let state = file.view.as_ref().and_then(|document| {
            let path = worktree.path.join(&file.path);
            if let Some((parent, kind)) = worktree.obstruction(&file.path) {
                if parent == file.path {
                    row["non_regular"] = json!(true);
                } else {
                    row["blocked_parent"] = json!(parent);
                    if !kind.is_dir() && !kind.is_symlink() {
                        row["missing"] = json!(true);
                    }
                }
                return None;
            }
            match path.symlink_metadata() {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => {
                    row["non_regular"] = json!(true);
                    return None;
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    row["missing"] = json!(true);
                    return None;
                }
                Err(_) => return None,
            }
            let bytes = std::fs::read(path).ok()?;
            Some(document.read_back(&bytes).map(|_| ()))
        });
        let blocked;
        let action = match state {
            Some(Ok(())) => "check the solution",
            Some(Err(Refused::Open(_))) => {
                row["markers"] = json!(true);
                "replace every marker block by the wanted text"
            }
            Some(Err(Refused::Mismatch)) => {
                row["damaged"] = json!(true);
                "damaged marker block or changed context; restore the context and change only the blocks"
            }
            None => {
                named.push(shell_word(&file.path));
                if let Some(parent) = row["blocked_parent"].as_str() {
                    blocked = format!(
                        "blocked by {}; restore access to the folder and check the file before --done",
                        display_text(parent)
                    );
                    &blocked
                } else if row["missing"] == true {
                    "missing; name it after --done"
                } else if row["non_regular"] == true {
                    "no longer a regular file; name it after --done"
                } else if file.view.is_some() {
                    row["unreadable"] = json!(true);
                    "make the file readable and check it before --done"
                } else {
                    "no marker blocks; make the file what it should be (or delete it) and name it after --done"
                }
            }
        };
        let _ = writeln!(report.text, "  {}: {action}", file.shown());
        for (label, side) in file.labels() {
            match side {
                Some(side) => {
                    let _ = writeln!(report.text, "    {label}: git show {side}");
                }
                None => {
                    let _ = writeln!(report.text, "    {label}: no file");
                }
            }
        }
        rows.push(row);
    }
    let done = match named.is_empty() {
        true => format!("stw change resolve {cid} --done"),
        false => format!("stw change resolve {cid} --done {}", named.join(" ")),
    };
    let _ = writeln!(report.text, "then: {done}");
    report.field("id", json!(cid));
    report.field("commit", json!(at.to_string()));
    report.field("files", json!(rows));
    report.next(done, "take the solved files");
    report.next(
        format!("stw change resolve {cid} --abort"),
        "leave the conflict open",
    );
    Ok(())
}

fn set_note(ctx: &Ctx, change: &mut Change, note: Option<Value>) -> Result<()> {
    match note {
        Some(note) => change.local.insert(NOTE.into(), note),
        None => change.local.remove(NOTE),
    };
    ctx.save_local(&change.id, &change.local)
}

fn report_reuse(report: &mut Report, paths: &[String]) {
    report.field("resolved_by_rerere", json!(paths.len()));
    report.field("rerere_files", json!(paths));
    let _ = writeln!(report.text, "resolved by rerere: {}", paths.len());
    for path in paths {
        let _ = writeln!(report.text, "  wrote: {}", display_text(path));
    }
}

fn open(ctx: &Ctx, mut change: Change, note: Option<Value>) -> Result<Report> {
    let cid = change.id.clone();
    let worktree = Worktree::of(ctx, &change)?;
    let mut report = Report::new("opened");
    report.field("resolved_by_rerere", json!(0));
    report.field("rerere_files", json!([]));
    if let Some(note) = note {
        let (Some(at), Some(record)) = (oid(&note["commit"]), oid(&note["record"])) else {
            return Err(Refusal::failed(
                "the note of the open resolve cannot be read",
            ));
        };
        // stopped before the worktree moved
        if at != change.head && worktree.head(ctx, &cid)? == change.head {
            land::require_prepare_worktree(
                ctx,
                &worktree.path,
                &worktree.admin,
                change.head,
                "git status",
            )?;
            written_by(ctx, &cid, change.head, at)?;
            let ignored = land::ignored_in_the_way(ctx, &worktree.path, change.head, at)?;
            require_free(&cid, ignored, "stw change resolve")?;
            worktree.move_to(at)?;
            report.writes.push("worktree");
        }
        let record = conflict_records::current(ctx, &cid)?
            .into_iter()
            .find(|one| one.commit == record)
            .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
        if let Some(paths) = note["rerere_files"].as_array() {
            let paths = paths
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect::<Vec<_>>();
            report_reuse(&mut report, &paths);
        } else if let Some(count) = note["reused"].as_u64() {
            report.field("resolved_by_rerere", json!(count));
            let _ = writeln!(report.text, "resolved by rerere: {count}");
        }
        let files = files(ctx, &cid, &record, at)?;
        describe(&mut report, ctx, &cid, at, &files, &worktree)?;
        return Ok(report);
    }
    let Some((at, target, _)) = oldest(ctx, &change)? else {
        let others = conflict_gate::open_paths(ctx, &change)?;
        return Err(if others.is_empty() {
            Refusal::new(
                "no-conflict",
                format!("{cid} has no open conflict"),
                format!("stw change show {cid}"),
            )
        } else {
            Refusal::new(
                "resolve-elsewhere",
                format!(
                    "{cid} has its conflict from its base: {}",
                    others.join(", ")
                ),
                format!("stw change show {cid}"),
            )
        });
    };
    if derived_tip(&change).is_none() {
        return Err(rewritten(&cid));
    }
    land::require_prepare_worktree(
        ctx,
        &worktree.path,
        &worktree.admin,
        change.head,
        &format!("stw change show {cid}"),
    )?;
    let files = files(ctx, &cid, &target.record, at)?;
    require_no_submodule(&files)?;
    written_by(ctx, &cid, change.head, at)?;
    let ignored = land::ignored_in_the_way(ctx, &worktree.path, change.head, at)?;
    require_free(&cid, ignored, "stw change resolve")?;
    let mut note = json!({"record": target.record.commit.to_string(), "commit": at.to_string(),
                      "head": change.head.to_string()});
    set_note(ctx, &mut change, Some(note.clone()))?;
    journal::kill_point("resolve-open-after-note");
    if let Err(refusal) = worktree.move_to(at) {
        set_note(ctx, &mut change, None)?;
        return Err(refusal);
    }
    report.writes = vec!["worktree", "file"];
    if let Some(reused) = rerere::replay(ctx, &target.record, &files) {
        let written: Vec<String> = reused.changed.keys().cloned().collect();
        if !reused.complete {
            // The session owns the marker view. Recheck that it still
            // has no edits before replacing just the matching gaps.
            land::require_prepare_worktree(
                ctx,
                &worktree.path,
                &worktree.admin,
                at,
                &format!("stw change resolve {cid}"),
            )?;
            let paths = reused.changed.keys().cloned().collect();
            let tree = replay_tree(ctx, tree_of(&ctx.repo, at)?, reused.changed)?;
            worktree.git(WorktreeOp::ApplyAnswers {
                source: hex(tree)?,
                paths,
            })?;
            note["reused"] = json!(written.len());
            note["rerere_files"] = json!(written);
            set_note(ctx, &mut change, Some(note))?;
            report_reuse(&mut report, &written);
            describe(&mut report, ctx, &cid, at, &files, &worktree)?;
            return Ok(report);
        }
        match done(ctx, change, &note, &[], Some(reused.changed)) {
            Ok(mut solved) => {
                report_reuse(&mut solved, &written);
                return Ok(solved);
            }
            Err(reason) => {
                // A failed attempt may already be publishing a solution.
                // Only an unchanged opening note can still be edited.
                let current = ctx.load(&cid)?;
                if current.local.get(NOTE) != Some(&note) || worktree.head(ctx, &cid)? != at {
                    return Err(reason);
                }
                report.field(
                    "rerere_refusal",
                    json!({"code": reason.code, "message": reason.message}),
                );
                let _ = writeln!(
                    report.text,
                    "rerere left the resolve open: {}",
                    reason.message
                );
            }
        }
    }
    describe(&mut report, ctx, &cid, at, &files, &worktree)?;
    Ok(report)
}

fn backup_commit(
    ctx: &Ctx,
    tree: ObjectId,
    parents: Vec<ObjectId>,
    message: &str,
) -> Result<ObjectId> {
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change --help"))?;
    Ok(ctx
        .repo
        .write_object(&gix::objs::Commit {
            tree,
            parents: parents.into(),
            author: committer.clone(),
            committer,
            encoding: None,
            message: message.into(),
            extra_headers: Vec::new(),
        })?
        .detach())
}

/// The next free backup number of the Change; as many stay as of the other backups.
fn keep_ref(ctx: &Ctx, cid: &str, commit: ObjectId) -> Result<()> {
    let prefix = format!("{BACKUPS}{cid}/");
    let mut old: Vec<(u64, String, ObjectId)> = ctx
        .refs_below(&prefix)?
        .into_iter()
        .filter_map(|(name, id)| Some((name.strip_prefix(&prefix)?.parse().ok()?, name, id)))
        .collect();
    old.sort();
    let number = old.last().map_or(0, |last| last.0) + 1;
    let gone = (old.len() + 1).saturating_sub(RETAINED_RUNS);
    let mut updates = vec![(format!("{prefix}{number}"), None, Some(commit))];
    updates.extend(
        old.into_iter()
            .take(gone)
            .map(|(_, name, id)| (name, Some(id), None)),
    );
    ctx.update_refs(&updates)
}

/// Keep what the worktree and its index hold of the files of the conflict, and the head, when any of them is not the
/// conflict commit `at`. Returns the commit that keeps it, its first parent that head and its second one the index,
/// and whether it holds more than the files and the conflict commit show.
/// It gets no ref yet: `keep_ref` makes it a backup once nothing is refused any more.
fn keep(
    ctx: &Ctx,
    worktree: &Worktree,
    head: ObjectId,
    at: ObjectId,
    paths: &BTreeSet<String>,
) -> Result<Option<(ObjectId, bool)>> {
    let clean = tree_of(&ctx.repo, at)?;
    let index = worktree.index_tree()?;
    let files = worktree.tree_with(ctx, index, paths, &BTreeSet::new())?;
    if head == at && index == clean && files == clean {
        return Ok(None);
    }
    let staged = backup_commit(ctx, index, vec![head], "stw: index of an open resolve\n")?;
    let kept = backup_commit(
        ctx,
        files,
        vec![head, staged],
        "stw: files of an open resolve\n",
    )?;
    Ok(Some((
        kept,
        head != at || (index != clean && index != files),
    )))
}

fn abort(ctx: &Ctx, mut change: Change, note: &Value) -> Result<Report> {
    let cid = change.id.clone();
    let (Some(at), Some(record)) = (oid(&note["commit"]), oid(&note["record"])) else {
        return Err(unread_note());
    };
    let mut report = Report::new("aborted");
    report.writes.push("file");
    report.field("id", json!(cid));
    if matches!(close::place(ctx, &change)?, Place::Gone { .. }) {
        let saved = change.head;
        let kept = close_gone(ctx, change)?;
        left(&mut report, &cid, saved, kept, &[]);
        return Ok(report);
    }
    let worktree = Worktree::of(ctx, &change)?;
    if oid(&note["done"]["head"]) == Some(change.head) {
        return Err(Refusal::new(
            "resolve-done",
            format!("{cid}: the last --done has saved its result already; this finishes it"),
            format!("stw change resolve {cid}"),
        ));
    }
    let head = worktree.head(ctx, &cid)?;
    let mut note = note.clone();
    let mut kept = None;
    let mut stays = Vec::new();
    if head != change.head || at == change.head {
        let record = conflict_records::current(ctx, &cid)?
            .into_iter()
            .find(|one| one.commit == record)
            .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
        let paths = names(&files(ctx, &cid, &record, at)?);
        kept = keep(ctx, &worktree, head, at, &paths)?.map(|(kept, _)| kept);
        // what HEAD's files and the move write; nothing of it goes that is not at HEAD or in the backup
        let here = tree_of(&ctx.repo, head)?;
        let mut writes = written(&ctx.repo, head, &paths)?;
        if head != change.head {
            writes.extend(
                written_by(ctx, &cid, head, change.head).map_err(|mut refusal| {
                    if head != at {
                        let back = format!(
                            "git -C {} reset --keep {at}",
                            shell_word(&p2s(&worktree.path))
                        );
                        let _ = write!(
                            refusal.message,
                            "; `{back}` goes back to the conflict commit"
                        );
                        refusal.next = back;
                    }
                    refusal
                })?,
            );
        }
        let backup = tree_of(&ctx.repo, kept.unwrap_or(at))?;
        let risk = worktree.at_risk(
            ctx,
            head,
            (&ctx.repo, change.head),
            &writes,
            false,
            &BTreeSet::new(),
            |file, now| {
                Ok(paths.contains(file)
                    && entry(&ctx.repo, here, file)?.is_some()
                    && entry(&ctx.repo, backup, file)? == Some(now))
            },
        )?;
        require_movable(&cid, &worktree, &risk)?;
        if let Some(kept) = kept {
            keep_ref(ctx, &cid, kept)?;
            report.writes.push("local-ref");
        }
        report.writes.push("worktree");
        set_aside(ctx, &mut change, &mut note, &worktree, &risk)?;
        let back: BTreeSet<String> = paths.iter().chain(risk.keys()).cloned().collect();
        worktree.restore(ctx, head, None, &back)?;
        journal::kill_point("resolve-abort-after-restore");
        if head != change.head {
            worktree.move_beside(change.head).map_err(|refusal| {
                Refusal::failed(format!(
                    "{}; what was edited is kept{}",
                    refusal.message,
                    kept.map_or_else(String::new, |kept| format!(" in {kept}"))
                ))
            })?;
        }
        let saved = tree_of(&ctx.repo, change.head)?;
        for name in &paths {
            let file = worktree.path.join(name);
            if file.symlink_metadata().is_ok() && entry(&ctx.repo, saved, name)?.is_none() {
                stays.push(name.clone());
            }
        }
    }
    set_note(ctx, &mut change, None)?;
    // a stopped `--done` has its backup in the note
    left(
        &mut report,
        &cid,
        change.head,
        kept.or(oid(&note["kept"])),
        &stays,
    );
    let moved = lying(&note["moved"]);
    for (to, names) in &moved {
        let names: Vec<String> = names.iter().map(|name| display_text(name)).collect();
        let _ = writeln!(
            report.text,
            "moved out of the way to {to}: {}",
            names.join(", ")
        );
    }
    if !moved.is_empty() {
        let moved: Vec<Value> = moved
            .iter()
            .map(|(to, names)| json!({"to": to, "names": names}))
            .collect();
        report.field("moved", json!(moved));
    }
    Ok(report)
}

/// The places of `moved` with the names that lie there: after a stop not every name noted for a place got that far.
fn lying(moved: &Value) -> BTreeMap<String, BTreeSet<String>> {
    let mut found: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for place in moved.as_array().into_iter().flatten() {
        let to = place["to"].as_str().unwrap_or_default();
        for name in place["names"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            if Path::new(to).join(name).symlink_metadata().is_ok() {
                found
                    .entry(to.to_string())
                    .or_default()
                    .insert(name.to_string());
            }
        }
    }
    found
}

fn left(report: &mut Report, cid: &str, head: ObjectId, kept: Option<ObjectId>, stays: &[String]) {
    let _ = writeln!(
        report.text,
        "{cid}: resolve left; the conflict is open as before"
    );
    if let Some(kept) = kept {
        let _ = writeln!(
            report.text,
            "what was edited is kept in {kept}: git show {kept}"
        );
    }
    for name in stays {
        let _ = writeln!(report.text, "your file stays: {}", display_text(name));
    }
    report.field("head", json!(head.to_string()));
    report.field("kept", json!(kept.map(|id| id.to_string())));
    report.field("left", json!(stays));
}

/// The paths that `--done` names, as names of the conflict. A path is read from the current directory when that lies in
/// the worktree, and from the root of the worktree otherwise.
fn named_paths(
    worktree: &Worktree,
    cid: &str,
    given: &[String],
    known: &BTreeSet<String>,
) -> Result<BTreeSet<String>> {
    let root = worktree.path.canonicalize()?;
    let below = std::env::current_dir()
        .ok()
        .and_then(|dir| dir.canonicalize().ok())
        .and_then(|dir| dir.strip_prefix(&root).map(Path::to_path_buf).ok());
    let clean = |path: &Path| {
        let mut out = PathBuf::new();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    out.pop();
                }
                other => out.push(other),
            }
        }
        p2s(&out)
    };
    let mut found = BTreeSet::new();
    for one in given {
        let path = Path::new(one);
        let path = path.strip_prefix(&root).unwrap_or(path);
        let name = below
            .iter()
            .map(|below| clean(&below.join(path)))
            .chain([clean(path)])
            .find(|name| known.contains(name));
        let Some(name) = name else {
            return Err(Refusal::new(
                "not-in-conflict",
                format!(
                    "{} is no file of the open conflict of {cid}: {}",
                    display_text(one),
                    known
                        .iter()
                        .map(|p| display_text(p))
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                format!("stw change resolve {cid}"),
            ));
        };
        found.insert(name);
    }
    Ok(found)
}

/// What the files become: for every taken path its new entry, `None` for no file.
fn take(
    ctx: &Ctx,
    cid: &str,
    files: &[File],
    named: &BTreeSet<String>,
    tree: ObjectId,
) -> Result<BTreeMap<String, Option<(u16, ObjectId)>>> {
    let mut taken = BTreeMap::new();
    let mut missing = Vec::new();
    let mut open = Vec::new();
    require_no_submodule(files)?;
    for file in files {
        let now = entry(&ctx.repo, tree, &file.path)?;
        for also in file.also.iter().filter(|name| named.contains(*name)) {
            taken.insert(also.clone(), entry(&ctx.repo, tree, also)?);
        }
        let chosen =
            named.contains(&file.path) || file.also.iter().any(|name| named.contains(name));
        match (&file.view, now) {
            (Some(document), Some((mode, blob))) if mode & 0o170000 == 0o100000 => {
                let edited = ctx.repo.find_blob(blob)?;
                match document.read_back(&edited.data) {
                    Ok(_) => {}
                    Err(Refused::Open(blocks)) => {
                        let blocks: Vec<String> = blocks.iter().map(|b| (b + 1).to_string()).collect();
                        open.push(format!("{} (block {})", file.shown(), blocks.join(", ")));
                    }
                    Err(Refused::Mismatch) => {
                        return Err(Refusal::new(
                            "resolve-parse-mismatch",
                            format!(
                                "{}: the text around the marker blocks changed, or a marker line is damaged, moved \
                                 or new. Change only the blocks; nothing was written",
                                file.shown()
                            ),
                            format!("stw change resolve {cid} --abort"),
                        ))
                    }
                }
            }
            _ if !chosen => missing.push(file.path.clone()),
            _ => {}
        }
        taken.insert(file.path.clone(), now);
    }
    // a file without a view is taken as it is: it must not bring a marker line that no side has
    let mut sides = BTreeSet::new();
    for file in files {
        for side in file.record.terms.terms().iter().filter_map(|t| t.side) {
            if matches!(side.mode & 0o170000, 0o100000 | 0o120000) {
                sides.extend(conflict_gate::marker_lines(ctx, side.oid)?);
            }
        }
    }
    let viewed: BTreeSet<&String> = files
        .iter()
        .filter(|f| f.view.is_some())
        .map(|f| &f.path)
        .collect();
    for (path, now) in &taken {
        let Some((mode, blob)) = now else { continue };
        if !viewed.contains(path)
            && matches!(u32::from(*mode) & 0o170000, 0o100000 | 0o120000)
            && conflict_gate::marker_lines(ctx, *blob)?
                .iter()
                .any(|line| !sides.contains(line))
        {
            open.push(format!("{} (marker lines of stw)", display_text(path)));
        }
    }
    if !open.is_empty() {
        return Err(Refusal::new(
            "resolve-open-blocks",
            format!(
                "marker blocks are left in {}; nothing was written",
                open.join("; ")
            ),
            format!("stw change resolve {cid} --done"),
        ));
    }
    if !missing.is_empty() {
        let mut all: Vec<&String> = named.iter().chain(&missing).collect();
        all.sort();
        all.dedup();
        let words: Vec<String> = all.iter().map(|p| shell_word(p)).collect();
        let command = format!("stw change resolve {cid} --done {}", words.join(" "));
        return Err(Refusal::new(
            "resolve-confirm",
            format!(
                "name what is to be taken as it is now, a missing file as deleted: {}. `{command}`",
                missing
                    .iter()
                    .map(|p| display_text(p))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            command,
        ));
    }
    Ok(taken)
}

/// `at` with the taken entries: a new commit that is none of `not`.
fn solved_commit(
    repo: &gix::Repository,
    at: ObjectId,
    taken: &BTreeMap<String, Option<(u16, ObjectId)>>,
    not: &[ObjectId],
    signer: &crate::commit_write::Signer,
) -> Result<ObjectId> {
    let failed = |e: String| Refusal::failed(e);
    let commit = repo.find_commit(at)?;
    let tree = commit.tree()?;
    let mut editor = repo.edit_tree(tree.id).map_err(|e| failed(e.to_string()))?;
    for (path, now) in taken {
        let path: &BStr = path.as_bytes().as_bstr();
        match now {
            None => {
                editor.remove(path).map_err(|e| failed(e.to_string()))?;
            }
            Some((mode, id)) => {
                let kind = match mode {
                    0o100755 => EntryKind::BlobExecutable,
                    0o120000 => EntryKind::Link,
                    0o040000 => EntryKind::Tree,
                    _ => EntryKind::Blob,
                };
                editor
                    .upsert(path, kind, *id)
                    .map_err(|e| failed(e.to_string()))?;
            }
        }
    }
    let tree = editor.write().map_err(|e| failed(e.to_string()))?.detach();
    let decoded = commit.decode().map_err(|e| failed(e.to_string()))?;
    let author = decoded.author().map_err(|e| failed(e.to_string()))?;
    let mut committer =
        crate::replay::configured_committer(repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change --help"))?;
    loop {
        // signed here, so that a deterministic signature cannot give a recorded commit again
        let new = signer.write(
            repo,
            gix::objs::Commit {
                tree,
                parents: decoded.parents().collect::<Vec<_>>().into(),
                author: author.into(),
                committer: committer.clone(),
                encoding: decoded.encoding.map(ToOwned::to_owned),
                message: decoded.message.to_owned(),
                extra_headers: Vec::new(),
            },
        )?;
        if !not.contains(&new) {
            return Ok(new);
        }
        committer.time.seconds += 1;
    }
}

/// A suffix saved after a stack replay may include an edit to the
/// marker view itself. Reject it before replaying any lower solution,
/// exactly as --done refuses later work in its own conflicted file.
pub(super) fn check_saved_tail(ctx: &Ctx, change: &Change, from: ObjectId) -> Result<()> {
    let markers = conflict_gate::open_paths(ctx, change)?;
    if markers.is_empty() {
        return Ok(());
    }
    for commit in chain(&ctx.repo, from, change.head)? {
        let parent = parents(&ctx.repo, commit)?[0];
        let files = written_by(ctx, &change.id, parent, commit)?;
        if let Some(marker) = markers.iter().find(|name| files.contains(*name)) {
            return Err(Refusal::new(
                "resolve-later-commit",
                format!(
                    "{}: the saved commit {commit} edits the marker file {file}. After --abort, replace that commit \
                     in its worktree with one that leaves {file} alone. For a last commit use `git restore \
                     --source=HEAD^ --staged --worktree -- {file}` and `git commit --amend --no-edit --allow-empty`. \
                     Run `stw change save {}`, solve the lower Change, then restore the edit with \
                     `git restore --source={commit} -- {file}` in the upper resolve",
                    change.id, change.id, file = shell_word(marker)
                ),
                format!("git show {commit}"),
            ));
        }
    }
    Ok(())
}

fn later_commit(cid: &str, commit: ObjectId) -> Refusal {
    Refusal::new(
        "resolve-later-commit",
        format!(
            "{cid}: the commit {} of your own changes a file that is in conflict below it; `stw undo` goes back to \
             the stand before it",
            short(&commit.to_string())
        ),
        "stw undo",
    )
}

/// A replay that cannot keep its conflicts changes nothing.
fn replayed<T>(cid: &str, result: std::result::Result<T, ReplayError>) -> Result<T> {
    match result {
        Err(ReplayError::Unsupported(path, why)) => Err(Refusal::new(
            "conflict-not-kept",
            format!("{}: {why}; nothing was changed", display_text(&path)),
            format!("stw change resolve {cid} --abort"),
        )),
        other => Ok(other?),
    }
}

/// The head that the session stands on must still be the conflict commit, or commits on it that touch only its files.
fn require_own_commits_fit(
    ctx: &Ctx,
    cid: &str,
    head: ObjectId,
    at: ObjectId,
    paths: &BTreeSet<String>,
) -> Result<()> {
    if head == at {
        return Ok(());
    }
    let amended = parents(&ctx.repo, head)? == parents(&ctx.repo, at)?;
    if !amended && !crate::repo::is_ancestor(&ctx.repo, at, head)? {
        return Err(Refusal::new(
            "resolve-left",
            format!("{cid}: the worktree left the conflict commit; `--abort` keeps what is there"),
            format!("stw change resolve {cid} --abort"),
        ));
    }
    let foreign: Vec<String> = changed_paths(ctx, at, head)?
        .iter()
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .filter(|path| !paths.contains(path))
        .collect();
    if foreign.is_empty() {
        return Ok(());
    }
    Err(Refusal::new(
        "resolve-foreign-files",
        format!(
            "{cid}: your commit also changes files that are not in conflict: {}. `git reset --soft {at}` in the \
             worktree keeps every change staged; then run --done again",
            foreign.iter().map(|p| display_text(p)).collect::<Vec<_>>().join(", ")
        ),
        format!("git reset --soft {at}"),
    ))
}

fn replay_tree(
    ctx: &Ctx,
    tree: ObjectId,
    reused: BTreeMap<String, (u16, ObjectId)>,
) -> Result<ObjectId> {
    let mut editor = ctx
        .repo
        .edit_tree(tree)
        .map_err(|e| Refusal::failed(e.to_string()))?;
    for (path, (_, blob)) in reused {
        let path: &BStr = path.as_bytes().as_bstr();
        editor
            .upsert(path, EntryKind::Blob, blob)
            .map_err(|e| Refusal::failed(e.to_string()))?;
    }
    Ok(editor
        .write()
        .map_err(|e| Refusal::failed(e.to_string()))?
        .detach())
}

fn done(
    ctx: &Ctx,
    mut change: Change,
    note: &Value,
    given: &[String],
    reused: Option<BTreeMap<String, (u16, ObjectId)>>,
) -> Result<Report> {
    let cid = change.id.clone();
    let worktree = Worktree::of(ctx, &change)?;
    let (Some(at), Some(record), Some(saved)) = (
        oid(&note["commit"]),
        oid(&note["record"]),
        oid(&note["head"]),
    ) else {
        return Err(Refusal::failed(
            "the note of the open resolve cannot be read",
        ));
    };
    if change.head != saved || change.moved_outside() {
        return Err(Refusal::new(
            "moved-since",
            format!(
                "{cid}: the saved head moved since the resolve was opened; leave it with --abort"
            ),
            format!("stw change resolve {cid} --abort"),
        ));
    }
    let head = worktree.head(ctx, &cid)?;
    if head == saved && at != saved {
        return Err(Refusal::new(
            "resolve-left",
            format!("{cid}: the worktree is not at the conflict commit; this opens it again"),
            format!("stw change resolve {cid}"),
        ));
    }
    let mut pending = conflict_gate::pending(ctx, &change)?;
    let found = pending
        .iter()
        .position(|one| one.record.commit == record)
        .ok_or_else(|| rewritten(&cid))?;
    let target = pending.remove(found);
    let files = files(ctx, &cid, &target.record, at)?;
    let known = names(&files);
    require_own_commits_fit(ctx, &cid, head, at, &known)?;
    let named = named_paths(&worktree, &cid, given, &known)?;
    // a file of the conflict can take the place of a folder; anything else there hides the files below it
    let above: BTreeSet<String> = known
        .iter()
        .filter_map(|path| {
            let ends = path.match_indices('/').map(|(at, _)| &path[..at]);
            ends.take_while(|up| !known.contains(*up)).find(|up| {
                let full = worktree.path.join(up);
                full.symlink_metadata().is_ok_and(|m| !m.is_dir())
            })
        })
        .map(str::to_string)
        .collect();
    if !above.is_empty() {
        let next = format!("stw change resolve {cid} --done");
        return Err(in_the_way(above.iter(), next));
    }
    // refused before anything is built
    let signer = stamp::signer(&worktree.path)?;
    let tree = worktree.tree_with(ctx, tree_of(&ctx.repo, at)?, &known, &named)?;
    let tree = if let Some(reused) = reused {
        if tree != tree_of(&ctx.repo, at)? {
            return Err(Refusal::failed("the conflict changed before rerere replay"));
        }
        replay_tree(ctx, tree, reused)?
    } else {
        tree
    };
    let taken = take(ctx, &cid, &files, &named, tree)?;

    // the commits of the rebase, computed again from the originals on top of the solved one
    let derived = derived_tip(&change).ok_or_else(|| rewritten(&cid))?;
    let range = chain(&ctx.repo, change.base()?, change.head)?;
    let restores: Vec<_> = super::conflict_gate::restored_pairs(&change);
    let stands = copies(&restores, derived);
    let from = range
        .iter()
        .position(|c| *c == at)
        .ok_or_else(|| rewritten(&cid))?;
    let to = range
        .iter()
        .rposition(|c| stands.contains(c))
        .filter(|to| *to >= from)
        .ok_or_else(|| rewritten(&cid))?;
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change --help"))?;
    let mem = crate::replay::sandbox(&ctx.repo)?;
    let known_stands: Vec<ObjectId> = std::iter::once(at)
        .chain(target.record.resolved_by)
        .collect();
    let solved = solved_commit(&mem, at, &taken, &known_stands, &signer)?;
    let origin = &target.record.origin;
    // A replayed save can have a conflict of its own. Its original
    // parent is the earlier marker view, not the tip of the first range.
    let inputs = change
        .facts("edge")
        .filter(|edge| oid(&edge["derived"]) == Some(derived))
        .filter_map(|edge| edge["replay_inputs"].as_array())
        .last();
    let (mut kept, computed) = if let Some(inputs) = inputs {
        let start = inputs
            .iter()
            .position(|id| oid(id) == Some(target.record.source))
            .ok_or_else(|| rewritten(&cid))?;
        let remaining = inputs[start + 1..]
            .iter()
            .map(|value| oid(value).ok_or_else(|| rewritten(&cid)))
            .collect::<Result<Vec<_>>>()?;
        replayed(
            &cid,
            crate::conflicts::replay::replay_inputs(&mem, solved, &remaining, &committer),
        )?
    } else {
        replayed(
            &cid,
            replay_keeping(
                &mem,
                solved,
                target.record.source,
                origin.old_head,
                &committer,
            ),
        )?
    };
    let mut open_paths = known.clone();
    for one in &pending {
        for path in &one.record.paths {
            if let Some(path) = decode_path(&path.path) {
                open_paths.insert(String::from_utf8_lossy(&path).into_owned());
            }
        }
    }
    for commit in &range[to + 1..] {
        let parent = parents(&ctx.repo, *commit)?[0];
        let touched = changed_paths(ctx, parent, *commit)?;
        if touched
            .iter()
            .any(|p| open_paths.contains(String::from_utf8_lossy(p).as_ref()))
        {
            return Err(later_commit(&cid, *commit));
        }
    }
    let (own, new_head) = replayed(
        &cid,
        replay_keeping(&mem, computed, range[to], change.head, &committer),
    )?;
    if let Some(one) = own.iter().find(|one| !one.open.is_empty()) {
        return Err(later_commit(&cid, one.old));
    }

    // sign the replayed commits, still in memory; from here on every name is the one of a signed commit
    let new_commits: Vec<ObjectId> = kept.iter().chain(&own).filter_map(|one| one.new).collect();
    let sealed = signer.seal(&mem, &new_commits)?;
    let signed = |id: ObjectId| sealed.get(&id).copied().unwrap_or(id);
    for one in &mut kept {
        one.new = one.new.map(signed);
        one.parent = signed(one.parent);
    }
    let (computed, new_head) = (signed(computed), signed(new_head));

    // what is beside the files of the conflict stays; nothing of it may be overwritten
    let reading = Ctx {
        repo: mem.clone(),
        common: ctx.common.clone(),
        top: ctx.top.clone(),
        main: ctx.main.clone(),
        status_reads: false,
        conflicts: Default::default(),
        follows: Default::default(),
    };
    let mut writes = written_by(&reading, &cid, head, new_head)?;
    writes.extend(known.iter().cloned());
    // what is taken from the folder is in the solved commit
    let risk = worktree.at_risk(
        ctx,
        head,
        (&reading.repo, new_head),
        &writes,
        true,
        &named,
        |file, now| {
            let taken = taken.keys().any(|top| is_at_or_below(file, top));
            Ok(taken && entry(&ctx.repo, tree, file)? == Some(now))
        },
    )?;
    if !risk.is_empty() {
        let next = format!("stw change resolve {cid} --done");
        return Err(in_the_way(risk.keys(), next));
    }
    // after the check: `git status` fails on a link where a submodule is, which the check names
    require_staged_fits(&worktree, &written(&ctx.repo, at, &known)?)?;
    stamp::head_still(ctx, &worktree.admin, head)
        .map_err(|error| error.after_start_if(signer.on() && !new_commits.is_empty()))?;

    let mut continuation = super::restack::continue_above(ctx, &change, new_head)?;
    if let Some(upper) = &mut continuation {
        upper.plan(ctx, &mem, new_head)?;
    }
    let _repository = ctx.repo_lock()?;
    let now = u64::try_from(gix::date::Time::now_utc().seconds).unwrap_or_default();
    let mut events = vec![resolution(&target.record, &taken, solved, now)?];
    let mut fresh = records(
        &kept,
        &cid,
        "change resolve",
        origin.onto,
        origin.old_head,
        now,
    );
    for record in &mut fresh {
        record.origin.kind = OriginKind::ResolvePropagate;
    }
    events.extend(fresh);
    let mut objects = mem;
    if let Some(mut memory) = objects.objects.take_object_memory() {
        for (_, (kind, data)) in memory.drain() {
            ctx.repo
                .objects
                .write_buf(kind, &data)
                .map_err(|e| Refusal::failed(e.to_string()))?;
        }
    }
    ctx.update_refs(&conflict_records::stage(ctx, &events)?)?;
    journal::kill_point("resolve-after-records");
    let replaced: Vec<String> = range[from..].iter().map(ToString::to_string).collect();
    let mut note = note.clone();
    note["done"] = json!({
        "head": new_head.to_string(),
        "tree": tree.to_string(),
        "derived": computed.to_string(),
        "replaced": replaced,
        "resolves": pending.iter().map(|one| one.record.commit).chain([record])
            .map(|id| id.to_string()).collect::<Vec<_>>(),
    });
    if inputs.is_some() {
        note["done"]["replay_inputs"] = json!(kept
            .iter()
            .map(|one| one.old.to_string())
            .collect::<Vec<_>>());
    }
    set_note(ctx, &mut change, Some(note.clone()))?;
    journal::kill_point("resolve-after-note");
    finish(ctx, change, &note, continuation)
}

/// The event that closes the record: its files as they are taken.
fn resolution(
    record: &Record,
    taken: &BTreeMap<String, Option<(u16, ObjectId)>>,
    solved: ObjectId,
    at: u64,
) -> Result<Record> {
    let mut event = record.clone();
    for path in &mut event.paths {
        let name = decode_path(&path.path).unwrap_or_default();
        let side = taken
            .get(String::from_utf8_lossy(&name).as_ref())
            .copied()
            .flatten()
            .map(|(mode, oid)| crate::conflicts::record::Side {
                oid,
                mode: u32::from(mode),
            });
        path.terms = Merge::new(vec![crate::conflicts::record::LabeledSide {
            side,
            label: "resolved".into(),
        }])
        .map_err(|e| Refusal::failed(e.to_string()))?;
        path.blocks = None;
    }
    event.state = State::Resolved;
    event.resolved_by = Some(solved);
    event.resolved_at = Some(at);
    Ok(event)
}

/// Move the owner's HEAD beside unrelated edits, preserving their content.
pub(super) fn move_solution(ctx: &Ctx, change: &Change, to: ObjectId) -> Result<()> {
    Worktree::of(ctx, change)?.move_beside(to)
}

/// Recheck the index and protect edits made after the last attempt.
/// Use the same checks before publication and when a worktree still
/// needs to follow the already published refs.
fn prepare_solution(
    ctx: &Ctx,
    change: &mut Change,
    worktree: &Worktree,
    head: ObjectId,
    new: ObjectId,
    note: &Value,
) -> Result<(Option<ObjectId>, bool)> {
    let cid = change.id.clone();
    let at = oid(&note["commit"]).ok_or_else(unread_note)?;
    let record = oid(&note["record"]).ok_or_else(unread_note)?;
    let record = conflict_records::current(ctx, &cid)?
        .into_iter()
        .find(|one| one.commit == record)
        .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
    let paths = names(&files(ctx, &cid, &record, at)?);
    let mut writes = written_by(ctx, &cid, head, new)?;
    writes.extend(paths.iter().cloned());
    let (here, solved) = (tree_of(&ctx.repo, head)?, tree_of(&ctx.repo, new)?);
    let backup = keep(ctx, worktree, head, at, &paths)?;
    let saved = tree_of(&ctx.repo, backup.map_or(at, |(id, _)| id))?;
    // what `--done` took is in the solved commit; anything since has to be in the backup made now
    let risk = worktree.at_risk(
        ctx,
        head,
        (&ctx.repo, new),
        &writes,
        true,
        &written(&ctx.repo, new, &paths)?,
        |file, now| {
            Ok(entry(&ctx.repo, solved, file)? == Some(now)
                || (paths.contains(file)
                    && entry(&ctx.repo, here, file)?.is_some()
                    && entry(&ctx.repo, saved, file)? == Some(now)))
        },
    )?;
    if !risk.is_empty() {
        let next = format!("stw change resolve {cid}");
        return Err(in_the_way(risk.keys(), next));
    }
    require_staged_fits(worktree, &written(&ctx.repo, at, &paths)?)?;
    // edited after a stopped `--done`: the backup alone has that
    let mut edited = false;
    if let Some(taken) = oid(&note["done"]["tree"]) {
        for name in &paths {
            let now = entry(&ctx.repo, saved, name)?;
            edited |= now.is_some() && now != entry(&ctx.repo, taken, name)?;
        }
    }
    let own_commit = head != at;
    let kept = backup
        .filter(|(_, more)| *more || edited)
        .map(|(kept, _)| kept);
    if let Some((all, _)) = backup {
        keep_ref(ctx, &cid, all)?;
        let mut note = note.clone();
        note["kept"] = json!(all.to_string());
        set_note(ctx, change, Some(note))?;
    }
    worktree.restore(ctx, head, Some(new), &paths)?;
    Ok((kept, own_commit))
}

pub(super) fn prepare_resume(ctx: &Ctx, owner: &Change) -> Result<(Option<ObjectId>, bool)> {
    let note = owner.local.get(NOTE).ok_or_else(unread_note)?;
    let worktree = Worktree::of(ctx, owner)?;
    let head = worktree.head(ctx, &owner.id)?;
    prepare_solution(ctx, &mut owner.clone(), &worktree, head, owner.head, note)
}

/// Move the worktree and the saved head to the result that the note holds. Every step that is done already is left.
fn finish(
    ctx: &Ctx,
    mut change: Change,
    note: &Value,
    continuation: Option<super::restack::Continuation>,
) -> Result<Report> {
    let previous_head = change.head;
    let mut above_heads = Vec::new();
    let mut operation = None;
    let left_behind = continuation
        .as_ref()
        .map(|above| above.left_behind.clone())
        .unwrap_or_default();
    let cid = change.id.clone();
    let new = oid(&note["done"]["head"]).ok_or_else(unread_note)?;
    let mut kept = None;
    let mut own_commit = true;
    let place = close::place(ctx, &change)?;
    if let (Place::Gone { admin }, true) = (&place, change.head != new) {
        let mut log = Vec::new();
        if let Some(admin) = admin {
            kept = leave_admin(ctx, &change, note, admin, new)?;
            log = edges::reflog(admin);
        }
        let mut update = edges::update(ctx, &change, new, &log)?;
        update.mark_resolved(&change, &note["done"])?;
        update.change.local.remove(NOTE);
        write_update(ctx, &change, &update)?;
    } else if change.head != new {
        let worktree = Worktree::of(ctx, &change)?;
        let head = worktree.head(ctx, &cid)?;
        if head != new {
            (kept, own_commit) = prepare_solution(ctx, &mut change, &worktree, head, new, note)?;
            journal::kill_point("resolve-after-restore");
        }
        if let Some(above) = continuation {
            above_heads.extend(above.moved_heads().map(|(id,old,new)| json!({"id":id,"previous_head":old.to_string(),"new_head":new.to_string()})));
            operation = Some(above.finish(ctx, &change, new, &note["done"])?);
        } else {
            let (_, saved) = stand::journaled(ctx, &change, new, &worktree.path, || {
                if head != new {
                    worktree.move_beside(new)?;
                }
                journal::kill_point("resolve-after-reset");
                let mut update = edges::update(ctx, &change, new, &edges::reflog(&worktree.admin))?;
                update.mark_resolved(&change, &note["done"])?;
                update.change.local.remove(NOTE);
                write_update(ctx, &change, &update)
            })?;
            operation = saved;
        }
    } else {
        if let Some((id, backup, has_commit)) = super::restack::resume_checkouts(ctx, &change)? {
            operation = Some(id);
            kept = backup;
            own_commit = has_commit;
            // The checkout also updated saved_head on disk. Never write
            // the older local cache back when clearing this session.
            change = ctx.load(&cid)?;
        }
        set_note(ctx, &mut change, None)?;
    }
    let mut report = Report::new("done");
    report.writes = vec!["local-ref", "worktree", "file"];
    if !left_behind.is_empty() {
        let _ = writeln!(
            report.text,
            "{} stay on the earlier base",
            left_behind.join(", ")
        );
        report.field("left_behind", json!(left_behind));
    }
    if let Some(operation) = &operation {
        report.field("operation", json!(operation));
        report.field("undo", json!(format!("stw undo {operation}")));
        // A single saved stand belongs to the Change worktree. A stack
        // belongs to the checkout where the run began, even after a resume.
        if let Ok(Some(record)) = journal::load(&ctx.repo, operation) {
            report.field("undo_worktree", json!(record.worktree));
            let _ = writeln!(
                report.text,
                "undo: stw undo {operation} in {}",
                display_text(&record.worktree)
            );
        } else {
            let _ = writeln!(report.text, "undo: stw undo {operation}");
        }
    }
    let fresh = Ctx::open(&ctx.top)?;
    let change = fresh.load(&cid)?;
    let _ = writeln!(report.text, "{cid}: resolved; head: {}", change.head);
    if let Some(kept) = kept {
        let what = match own_commit {
            true => "your commit is replaced by the solved one and",
            false => "what was edited since is",
        };
        let _ = writeln!(report.text, "{what} kept in {kept}: git show {kept}");
    }
    report.field("id", json!(cid));
    report.field("previous_head", json!(previous_head.to_string()));
    report.field("new_head", json!(new.to_string()));
    report.field("above", json!(above_heads));
    report.field("head", json!(change.head.to_string()));
    report.field("kept", json!(kept.map(|id| id.to_string())));
    let mut pending = oldest(&fresh, &change)?;
    let mut next_id = cid.clone();
    if pending.is_none() && operation.is_some() {
        for upper in super::restack::line(&fresh, &change)
            .into_iter()
            .skip_while(|id| id != &cid)
            .skip(1)
        {
            pending = oldest(&fresh, &fresh.load(&upper)?)?;
            if pending.is_some() {
                next_id = upper;
                break;
            }
        }
    }
    let next = match pending {
        Some((at, target, _)) => {
            let files: Vec<String> = target
                .record
                .paths
                .iter()
                .filter_map(|p| decode_path(&p.path))
                .map(|p| String::from_utf8_lossy(&p).into_owned())
                .collect();
            let _ = writeln!(
                report.text,
                "next conflict: {} in commit {}",
                files
                    .iter()
                    .map(|p| display_text(p))
                    .collect::<Vec<_>>()
                    .join(", "),
                short(&at.to_string())
            );
            report.next(
                format!("stw change resolve {next_id}"),
                "open the next conflict",
            );
            json!({"commit": at.to_string(), "files": files, "change":next_id})
        }
        None => {
            let _ = writeln!(
                report.text,
                "no open conflict; a review is needed: an older CLEAR does not carry"
            );
            report.next(format!("stw change show {cid}"), "look at the result");
            Value::Null
        }
    };
    report.field("next_conflict", next);
    Ok(report)
}

pub(super) fn run(ctx: &Ctx, cid: &str, given: Option<Vec<String>>, leave: bool) -> Result<Report> {
    let change = ctx.load(cid)?;
    super::require_open(&change)?;
    let Some(note) = change.local.get(NOTE).cloned() else {
        if leave || given.is_some() {
            return Err(Refusal::new(
                "resolve-not-open",
                format!("{cid} has no resolve open"),
                format!("stw change resolve {cid}"),
            ));
        }
        return open(ctx, change, None);
    };
    let gone = matches!(close::place(ctx, &change)?, Place::Gone { .. });
    let out = if note["done"].is_object() && !leave {
        let new = oid(&note["done"]["head"]).ok_or_else(unread_note)?;
        let mut continuation = super::restack::continue_above(ctx, &change, new)?;
        if let Some(upper) = &mut continuation {
            let mut mem = crate::replay::sandbox(&ctx.repo)?;
            upper.plan(ctx, &mem, new)?;
            if let Some(mut objects) = mem.objects.take_object_memory() {
                for (_, (kind, data)) in objects.drain() {
                    ctx.repo
                        .objects
                        .write_buf(kind, &data)
                        .map_err(|e| Refusal::failed(format!("writing replayed objects: {e}")))?;
                }
            }
        }
        let _repo = ctx.repo_lock()?;
        finish(ctx, change, &note, continuation)
    } else if leave {
        abort(ctx, change, &note)
    } else if gone {
        Err(folder_gone(cid))
    } else {
        match given {
            Some(given) => done(ctx, change, &note, &given, None),
            None => open(ctx, change, Some(note)),
        }
    };
    out.map_err(|refusal| match leave {
        // what `--abort` refuses names its own way out
        true => refusal,
        false => leave_first(cid, refusal),
    })
}

#[cfg(test)]
mod recovery_hint_tests {
    #[test]
    fn blocked_files_hint_is_a_complete_command() {
        let refusal = super::require_free("CHANGE", vec!["blocked".into()], "stw change resolve")
            .unwrap_err();
        assert!(
            crate::cli::next_command_tests::next_command_parses(&refusal.next),
            "{}",
            refusal.next
        );
    }
}
