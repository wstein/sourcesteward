//! `stw change resolve`: the oldest open conflict of a Change is opened in its worktree, the edited files are taken
//! back, and the commits that follow are computed again from the commits that the rebase replayed. A view is read once,
//! here, to check it against the sides it was made from; it is never an input of a merge.
//!
//! While it is open the worktree stands at the conflict commit and the local record of the Change holds a note; nothing
//! that moves or records the head runs. The note of a `--done` holds its outcome before the worktree is touched, so
//! that the next call finishes a run that was stopped.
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
use super::view::display_text;
use super::{conflict_records, edges, stand, write_update, Refusal, Report, Result};
use crate::conflicts::record::{decode_path, OriginKind, PathRecord, Record, State};
use crate::conflicts::replay::{former_names, records, replay_keeping, suggested_name, view};
use crate::conflicts::text::{Document, Refused};
use crate::conflicts::Merge;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use crate::journal;
use crate::oplog::undo_plan::shell_word;
use crate::output::{p2s, short};
use crate::replay::{chain, ReplayError};

/// The key of the note in the local record of a Change.
pub(super) const NOTE: &str = "resolve";
const BACKUPS: &str = "refs/stw/resolve-backup/";

/// Refuse what moves or records the head while a resolve is open.
pub(super) fn require_closed(change: &Change) -> Result<()> {
    if !change.local.contains_key(NOTE) {
        return Ok(());
    }
    let cid = &change.id;
    Err(Refusal::new(
        "resolve-open",
        format!(
            "{cid} has a resolve open: finish it with `stw change resolve {cid} --done` or leave it with \
             `stw change resolve {cid} --abort`"
        ),
        format!("stw change resolve {cid} --done"),
    ))
}

fn oid(value: &Value) -> Option<ObjectId> {
    ObjectId::from_hex(value.as_str()?.as_bytes()).ok()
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

    /// `base` with the files of `paths` as they are in the worktree now, filtered as `git add` does it.
    fn tree_with(&self, ctx: &Ctx, base: ObjectId, paths: &BTreeSet<String>) -> Result<ObjectId> {
        let temp = tempfile::tempdir()?;
        let index = temp.path().join("index");
        self.git(WorktreeOp::LoadIndex {
            tree: hex(base)?,
            index: Some(index.clone()),
        })?;
        let mut there = Vec::new();
        for path in paths {
            if self.path.join(path).symlink_metadata().is_ok()
                || entry(&ctx.repo, base, path)?.is_some()
            {
                there.push(path.clone());
            }
        }
        if !there.is_empty() {
            self.git(WorktreeOp::Capture {
                index: index.clone(),
                paths: there,
            })?;
        }
        output_id(&self.git(WorktreeOp::WriteTree(index))?)
    }

    /// Put `paths` back to HEAD, in the index and in the files. Their content has to be kept before this.
    fn restore(&self, ctx: &Ctx, head: ObjectId, paths: &BTreeSet<String>) -> Result<()> {
        let tree = tree_of(&ctx.repo, head)?;
        let index = self.index_tree()?;
        let mut known = Vec::new();
        for path in paths {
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
    let found = repo
        .find_tree(tree)?
        .lookup_entry(path.split('/'))
        .map_err(|e| Refusal::failed(e.to_string()))?;
    Ok(found.map(|e| (e.mode().value(), e.object_id())))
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
fn describe(report: &mut Report, ctx: &Ctx, cid: &str, at: ObjectId, files: &[File]) -> Result<()> {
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
        if file.view.is_some() {
            let _ = writeln!(
                report.text,
                "  {}: replace every marker block by the wanted text",
                file.shown()
            );
        } else {
            named.push(shell_word(&file.path));
            let _ = writeln!(
                report.text,
                "  {}: no marker blocks; make the file what it should be (or delete it) and name it after --done",
                file.shown()
            );
        }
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
        rows.push(json!({"path": file.path, "markers": file.view.is_some()}));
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

fn open(ctx: &Ctx, mut change: Change, note: Option<Value>) -> Result<Report> {
    let cid = change.id.clone();
    let worktree = Worktree::of(ctx, &change)?;
    let mut report = Report::new("opened");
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
            worktree.move_to(at)?;
        }
        let record = conflict_records::current(ctx, &cid)?
            .into_iter()
            .find(|one| one.commit == record)
            .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
        let files = files(ctx, &cid, &record, at)?;
        describe(&mut report, ctx, &cid, at, &files)?;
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
    let note = json!({"record": target.record.commit.to_string(), "commit": at.to_string(),
                      "head": change.head.to_string()});
    set_note(ctx, &mut change, Some(note))?;
    journal::kill_point("resolve-open-after-note");
    if let Err(refusal) = worktree.move_to(at) {
        set_note(ctx, &mut change, None)?;
        return Err(refusal);
    }
    describe(&mut report, ctx, &cid, at, &files)?;
    Ok(report)
}

/// Keep what the worktree and its index hold of the files of the conflict, and the head, when any of them is not the
/// conflict commit `at`. Returns the commit that keeps it: its first parent is that head, its second one the index.
fn keep(
    ctx: &Ctx,
    cid: &str,
    worktree: &Worktree,
    head: ObjectId,
    at: ObjectId,
    paths: &BTreeSet<String>,
) -> Result<Option<ObjectId>> {
    let clean = tree_of(&ctx.repo, at)?;
    let index = worktree.index_tree()?;
    let files = worktree.tree_with(ctx, index, paths)?;
    if head == at && index == clean && files == clean {
        return Ok(None);
    }
    let committer =
        crate::replay::configured_committer(&ctx.repo, gix::date::Time::now_local_or_utc())
            .map_err(|e| Refusal::new("missing-identity", e.to_string(), "stw change --help"))?;
    let commit = |tree: ObjectId, parents: Vec<ObjectId>, message: &str| -> Result<ObjectId> {
        Ok(ctx
            .repo
            .write_object(&gix::objs::Commit {
                tree,
                parents: parents.into(),
                author: committer.clone(),
                committer: committer.clone(),
                encoding: None,
                message: message.into(),
                extra_headers: Vec::new(),
            })?
            .detach())
    };
    let staged = commit(index, vec![head], "stw: index of an open resolve\n")?;
    let kept = commit(files, vec![head, staged], "stw: files of an open resolve\n")?;
    let prefix = format!("{BACKUPS}{cid}/");
    let number = ctx.refs_below(&prefix)?.len() + 1;
    ctx.update_refs(&[(format!("{prefix}{number}"), None, Some(kept))])?;
    Ok(Some(kept))
}

fn abort(ctx: &Ctx, mut change: Change, note: &Value) -> Result<Report> {
    let cid = change.id.clone();
    let worktree = Worktree::of(ctx, &change)?;
    let (Some(at), Some(record)) = (oid(&note["commit"]), oid(&note["record"])) else {
        return Err(Refusal::failed(
            "the note of the open resolve cannot be read",
        ));
    };
    let mut report = Report::new("aborted");
    report.field("id", json!(cid));
    if oid(&note["done"]["head"]) == Some(change.head) {
        return Err(Refusal::new(
            "resolve-done",
            format!("{cid}: the last --done has saved its result already; this finishes it"),
            format!("stw change resolve {cid}"),
        ));
    }
    let head = worktree.head(ctx, &cid)?;
    let mut kept = None;
    if head != change.head || at == change.head {
        let record = conflict_records::current(ctx, &cid)?
            .into_iter()
            .find(|one| one.commit == record)
            .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
        let paths = names(&files(ctx, &cid, &record, at)?);
        kept = keep(ctx, &cid, &worktree, head, at, &paths)?;
        worktree.restore(ctx, head, &paths)?;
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
    }
    set_note(ctx, &mut change, None)?;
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
    report.field("head", json!(change.head.to_string()));
    report.field("kept", json!(kept.map(|id| id.to_string())));
    Ok(report)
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
    for file in files {
        if file
            .record
            .terms
            .terms()
            .iter()
            .any(|t| t.side.is_some_and(|s| s.mode == 0o160000))
        {
            return Err(Refusal::new(
                "resolve-unsupported",
                format!(
                    "{}: a submodule conflict is not resolved by stw",
                    file.shown()
                ),
                "stw undo",
            ));
        }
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
        let new = repo
            .write_object(&gix::objs::Commit {
                tree,
                parents: decoded.parents().collect::<Vec<_>>().into(),
                author: author.into(),
                committer: committer.clone(),
                encoding: decoded.encoding.map(ToOwned::to_owned),
                message: decoded.message.to_owned(),
                extra_headers: Vec::new(),
            })?
            .detach();
        if !not.contains(&new) {
            return Ok(new);
        }
        committer.time.seconds += 1;
    }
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

fn done(ctx: &Ctx, mut change: Change, note: &Value, given: &[String]) -> Result<Report> {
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
    let tree = worktree.tree_with(ctx, tree_of(&ctx.repo, at)?, &known)?;
    let taken = take(ctx, &cid, &files, &named, tree)?;

    // the commits of the rebase, computed again from the originals on top of the solved one
    let derived = derived_tip(&change).ok_or_else(|| rewritten(&cid))?;
    let range = chain(&ctx.repo, change.base()?, change.head)?;
    let restores: Vec<_> = change
        .facts("edge")
        .filter_map(|e| Some((oid(&e["new"])?, oid(&e["restores"])?)))
        .collect();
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
    let solved = solved_commit(&mem, at, &taken, &known_stands)?;
    let origin = &target.record.origin;
    let (kept, computed) = replayed(
        &cid,
        replay_keeping(
            &mem,
            solved,
            target.record.source,
            origin.old_head,
            &committer,
        ),
    )?;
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

    // what is beside the files of the conflict stays; nothing of it may be overwritten
    let reading = Ctx {
        repo: mem.clone(),
        common: ctx.common.clone(),
        top: ctx.top.clone(),
        main: ctx.main.clone(),
        status_reads: false,
        conflicts: Default::default(),
    };
    let written = changed_paths(&reading, head, new_head)?;
    let mut in_the_way: Vec<String> = worktree
        .git(WorktreeOp::StatusAll)?
        .split(|b| *b == 0)
        .filter_map(|row| row.get(3..))
        .filter(|path| written.contains(*path))
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .filter(|path| !known.contains(path))
        .collect();
    in_the_way.extend(land::ignored_in_the_way(
        &reading,
        &worktree.path,
        head,
        new_head,
    )?);
    if !in_the_way.is_empty() {
        return Err(Refusal::new(
            "resolve-in-the-way",
            format!(
                "files beside the conflict would be overwritten: {}; move them away first",
                in_the_way.join(", ")
            ),
            format!("stw change resolve {cid} --done"),
        ));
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
        "derived": computed.to_string(),
        "replaced": replaced,
        "resolves": pending.iter().map(|one| one.record.commit).chain([record])
            .map(|id| id.to_string()).collect::<Vec<_>>(),
    });
    set_note(ctx, &mut change, Some(note.clone()))?;
    journal::kill_point("resolve-after-note");
    finish(ctx, change, &note)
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

/// Move the worktree and the saved head to the result that the note holds. Every step that is done already is left.
fn finish(ctx: &Ctx, mut change: Change, note: &Value) -> Result<Report> {
    let cid = change.id.clone();
    let worktree = Worktree::of(ctx, &change)?;
    let (Some(at), Some(record), Some(new)) = (
        oid(&note["commit"]),
        oid(&note["record"]),
        oid(&note["done"]["head"]),
    ) else {
        return Err(Refusal::failed(
            "the note of the open resolve cannot be read",
        ));
    };
    let mut kept = None;
    if change.head != new {
        let head = worktree.head(ctx, &cid)?;
        if head != new {
            let record = conflict_records::current(ctx, &cid)?
                .into_iter()
                .find(|one| one.commit == record)
                .ok_or_else(|| Refusal::failed("the record of the open resolve is gone"))?;
            let paths = names(&files(ctx, &cid, &record, at)?);
            let backup = keep(ctx, &cid, &worktree, head, at, &paths)?;
            kept = backup.filter(|_| head != at);
            worktree.restore(ctx, head, &paths)?;
            journal::kill_point("resolve-after-restore");
        }
        let (_, _) = stand::journaled(ctx, &change, new, &worktree.path, || {
            if head != new {
                worktree.move_beside(new)?;
            }
            journal::kill_point("resolve-after-reset");
            let mut update = edges::update(ctx, &change, new, &edges::reflog(&worktree.admin))?;
            update.mark_resolved(&note["done"]);
            update.change.local.remove(NOTE);
            write_update(ctx, &change, &update)
        })?;
    } else {
        set_note(ctx, &mut change, None)?;
    }
    let mut report = Report::new("done");
    let fresh = Ctx::open(&ctx.top)?;
    let change = fresh.load(&cid)?;
    let _ = writeln!(report.text, "{cid}: resolved; head: {}", change.head);
    if let Some(kept) = kept {
        let _ = writeln!(
            report.text,
            "your commit is replaced by the solved one and kept in {kept}: git show {kept}"
        );
    }
    report.field("id", json!(cid));
    report.field("head", json!(change.head.to_string()));
    report.field("kept", json!(kept.map(|id| id.to_string())));
    let next = match oldest(&fresh, &change)? {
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
                format!("stw change resolve {cid}"),
                "open the next conflict",
            );
            json!({"commit": at.to_string(), "files": files})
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
    let note = change.local.get(NOTE).cloned();
    match note {
        Some(note) if leave => abort(ctx, change, &note),
        Some(note) if note["done"].is_object() => finish(ctx, change, &note),
        Some(note) => match given {
            Some(given) => done(ctx, change, &note, &given),
            None => open(ctx, change, Some(note)),
        },
        None if leave || given.is_some() => Err(Refusal::new(
            "resolve-not-open",
            format!("{cid} has no resolve open"),
            format!("stw change resolve {cid}"),
        )),
        None => open(ctx, change, None),
    }
}
