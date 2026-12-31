//! The V1 side of the record core: the Change worktree, its lock, its trailer, its journal and its
//! report. Delete this file when the native store holds these.
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::{json, Value};

use super::report::{render_report, Refusal, Report, Result};
use super::shortid;
use super::store::Ctx;
use super::trailer::{self, AdviceAt, REVIEW_LIMIT};
use crate::git_runner::{self, Op, WorktreeOp};
use crate::record::domain::{
    self, File, FileStore, NoRecord, RecordStore, Recorded, Request, Step, Unready,
};
use crate::record::git::GitFiles;
use crate::record::publish::{self, CommitIndex, Content};

/// What `record commit` and its aliases ask for. Paths are relative to the root of the worktree.
#[derive(Default)]
pub(crate) struct Ask {
    pub(crate) named: Vec<String>,
    pub(crate) hunks: Vec<String>,
    pub(crate) tracked: bool,
    pub(crate) amend: bool,
    pub(crate) message: String,
    pub(crate) dry_run: bool,
    pub(crate) plan_sum: Option<String>,
}

/// The root and the Git directory of the worktree at `cwd`. With `repair` an interrupted commit is
/// repaired; without, which must write nothing, one refuses.
pub(crate) fn worktree(
    cwd: &Path,
    repair: bool,
) -> std::result::Result<(PathBuf, PathBuf), [String; 3]> {
    let parts = |r: Refusal| [r.code.to_string(), r.message, r.next];
    let ctx = Ctx::open(cwd).map_err(parts)?;
    let admin = ctx.repo.git_dir().to_path_buf();
    let admin = admin.canonicalize().unwrap_or(admin);
    if repair {
        publish::recover(&ctx.top, &admin).map_err(parts)?;
    } else if publish::waiting(&admin) {
        return Err([
            "commit-interrupted".into(),
            "An interrupted commit waits to be repaired; run the command without --dry-run.".into(),
            "stw status".into(),
        ]);
    }
    Ok((ctx.top, admin))
}

/// A copy of the index for `git diff`, which rewrites the one it reads.
fn index_copy(admin: &Path, into: &Path) -> Result<PathBuf> {
    let copy = into.join("index");
    let index = admin.join("index");
    fs::copy(&index, &copy)?;
    let time = fs::metadata(&index)?.modified()?;
    fs::File::options()
        .write(true)
        .open(&copy)?
        .set_modified(time)?;
    Ok(copy)
}

/// The hunks of the tracked files in `cwd`, as one JSON document.
pub(crate) fn list_hunks(cwd: &Path, only: &[String]) -> u8 {
    let listed = (|| {
        let (top, admin) =
            worktree(cwd, false).map_err(|[_, message, _]| Refusal::failed(message))?;
        let dir = tempfile::tempdir()?;
        crate::hunk_select::list_hunks(&top, index_copy(&admin, dir.path())?, only)
            .map_err(hunk_refusal)
    })();
    match listed {
        Ok(doc) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into())
            );
            crate::error::exit::OK
        }
        Err(refusal) => render_report("record commit", true, Err(refusal)),
    }
}

fn hunk_refusal(fail: crate::hunk_select::Fail) -> Refusal {
    let mut refusal = Refusal::failed(fail.message);
    refusal.code = fail.code;
    refusal.next = "stw commit --list-hunks".into();
    refusal
}

/// `stw record commit` in the worktree at `cwd`.
pub(crate) fn record(cwd: &Path, ask: Ask, json: bool) -> u8 {
    let result = Ctx::open(cwd).and_then(|ctx| commit(&ctx, None, ask));
    render_report("record commit", json, result)
}

pub(super) fn commit(ctx: &Ctx, typed: Option<&str>, ask: Ask) -> Result<Report> {
    super::require_readable_refs(ctx, &[])?;
    let cid = trailer::selected_id(ctx, typed, shortid::Access::Write)?;
    let _lock = ctx.lock(&cid)?;
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    let admin = trailer::worktree(ctx, &cid)?;
    if !ask.dry_run {
        publish::recover(&ctx.top, &admin)?;
    } else if publish::waiting(&admin) {
        return Err(Refusal::new(
            "commit-interrupted",
            "An interrupted commit waits to be repaired; run the command without --dry-run.",
            "stw status",
        ));
    }
    let before = trailer::detached_head(ctx, &admin)?;
    if ask.amend {
        require_amendable(ctx, &cid, before)?;
        // A head without any Stw-Id line is repaired by the amend; a foreign or malformed one is refused.
        if !trailer::lacks_trailer(ctx, before)? {
            trailer::verify(ctx, &cid, before)?;
        }
    }
    let message = ask.message.trim_end_matches('\n');
    let mut prepared = Vec::new();
    if !ask.dry_run {
        if message.trim().is_empty() {
            return Err(Refusal::usage(
                "empty-message",
                "provide a commit subject",
                "stw commit --help",
            ));
        }
        prepared = trailer::prepared_message(ctx, &cid, message.as_bytes())?;
        prepared.push(b'\n');
    }
    trailer::require_same_head(ctx, &admin, before)?;
    let original = fs::read(admin.join("index"))?;
    let (mut hunks, mut patches) = (None, Vec::new());
    if !ask.hunks.is_empty() {
        if !ask.named.is_empty() {
            return Err(Refusal::usage(
                "usage",
                "--hunk chooses the files itself; leave out the paths",
                "stw commit --help",
            ));
        }
        let dir = tempfile::tempdir()?;
        let (paths, found) =
            crate::hunk_select::patches(&ctx.top, index_copy(&admin, dir.path())?, &ask.hunks)
                .map_err(hunk_refusal)?;
        hunks = Some(paths);
        patches = found;
    }
    let request = Request {
        named: ask.named,
        hunks,
        tracked: ask.tracked,
        empty: ask.amend,
        dry_run: ask.dry_run,
        expected: ask.plan_sum,
    };
    let mut store = V1Record {
        ctx,
        cid: &cid,
        admin: &admin,
        before,
        amend: ask.amend,
        files: GitFiles::new(ctx.top.clone()),
        original,
        chosen: ask.hunks,
        patches,
        message: prepared,
    };
    match domain::commit(&mut store, &request) {
        Ok(Recorded::Written(report)) => Ok(report),
        Ok(Recorded::Planned { paths, sum }) => {
            let mut report = Report::new("planned");
            report.field("id", json!(cid));
            report.field("head", json!(before.to_string()));
            let paths: Vec<String> = paths
                .iter()
                .map(|path| crate::record::git::shown(path))
                .collect();
            report.field("items", json!(paths));
            report.field("plan_sum", json!(sum));
            report.text = paths
                .iter()
                .map(|path| format!("{path}\n"))
                .chain([format!("plan_sum {sum}\n")])
                .collect();
            Ok(report)
        }
        Err(NoRecord::Unready(why, paths)) => Err(unready(why, &paths)),
        Err(NoRecord::Store(refusal)) => Err(refusal),
    }
}

fn unready(why: Unready, paths: &[String]) -> Refusal {
    let paths: Vec<String> = paths
        .iter()
        .map(|path| crate::record::git::shown(path))
        .collect();
    let files = paths.join(", ");
    let quoted = paths
        .iter()
        .map(|path| super::absorb::quoted(path))
        .collect::<Vec<_>>()
        .join(" ");
    match why {
        Unready::Unresolved => Refusal::new(
            "unresolved-path",
            format!("Unresolved conflicts: {files}."),
            "git status",
        ),
        Unready::Untracked => Refusal::new(
            "untracked-files",
            format!("Untracked files: {files}. Track them with stw add, name the files to commit, or leave them out with --tracked."),
            format!("stw add -- {quoted}"),
        ),
        Unready::Missing => Refusal::new(
            "missing-paths",
            format!("Missing files: {files}. Name each removal, or register it with stw rm --after."),
            format!("stw rm --after -- {quoted}"),
        ),
        Unready::Staged => Refusal::new(
            "staged-changes",
            format!("Staged changes differ from the worktree in {files}. Save separate staged edits before unstaging."),
            "git restore --staged -- :/",
        ),
        Unready::NotTracked => Refusal::new(
            "not-tracked",
            format!("{files} is not tracked"),
            format!("stw add -- {quoted}"),
        ),
        Unready::Folder => Refusal::new(
            "file-required",
            format!("{files} is a directory; name files"),
            "git status",
        ),
        Unready::Nothing => Refusal::new(
            "nothing-to-commit",
            "No tracked file differs from the last commit.",
            "git status",
        ),
        Unready::Changed => Refusal::new(
            "plan-changed",
            "The worktree, the index or HEAD changed since the plan. Make a new one.",
            "stw commit --dry-run --json",
        ),
    }
}

struct V1Record<'a> {
    ctx: &'a Ctx,
    cid: &'a str,
    admin: &'a Path,
    before: ObjectId,
    amend: bool,
    files: GitFiles,
    /// The index as it was when the paths were chosen.
    original: Vec<u8>,
    chosen: Vec<String>,
    patches: Vec<Vec<u8>>,
    message: Vec<u8>,
}

fn store_failed(error: crate::error::Error) -> Refusal {
    Refusal::failed(error.to_string())
}

impl FileStore for V1Record<'_> {
    type Error = Refusal;

    fn changes(&mut self, named: &[String]) -> Result<Vec<File>> {
        self.files.changes(named).map_err(store_failed)
    }

    fn inspect(&mut self, paths: &[String]) -> Result<Vec<File>> {
        self.files.inspect(paths).map_err(store_failed)
    }

    fn apply(&mut self, step: Step, paths: &[String]) -> Result<()> {
        self.files.apply(step, paths).map_err(store_failed)
    }
}

impl RecordStore for V1Record<'_> {
    type Receipt = Report;

    fn plan_sum(&mut self, paths: &[String]) -> Result<String> {
        // the index entries of these files, not the whole index: staging another file changes nothing here
        let index = gix::index::File::at(
            self.admin.join("index"),
            gix::hash::Kind::Sha1,
            false,
            Default::default(),
        )
        .map_err(|e| Refusal::failed(e.to_string()))?;
        let items: Vec<Value> = paths
            .iter()
            .map(|path| {
                let full = crate::record::git::place(&self.ctx.top, path);
                let content = match full.symlink_metadata() {
                    Ok(meta) if meta.is_symlink() => Some((
                        "link",
                        crate::sha256::hex(fs::read_link(&full)?.as_os_str().as_encoded_bytes()),
                    )),
                    Ok(meta) if meta.is_file() => Some((
                        if meta.permissions().mode() & 0o111 != 0 {
                            "executable"
                        } else {
                            "file"
                        },
                        crate::sha256::hex(&fs::read(&full)?),
                    )),
                    // a submodule: its checked out commit
                    Ok(_) => Some((
                        "module",
                        crate::repo::open(&full)
                            .ok()
                            .and_then(|repo| Some(repo.head_id().ok()?.to_string()))
                            .unwrap_or_default(),
                    )),
                    Err(_) => None,
                };
                let staged = index
                    .entry_by_path(crate::record::git::name(path).as_slice().into())
                    .map(|entry| (entry.mode.bits(), entry.id.to_string()));
                Ok(json!([path, content, staged]))
            })
            .collect::<Result<_>>()?;
        let plan = json!([self.before.to_string(), self.amend, self.chosen, items,]);
        Ok(crate::sha256::hex(plan.to_string().as_bytes()))
    }

    fn write(&mut self, paths: &[String]) -> Result<Report> {
        let (ctx, cid, admin, before) = (self.ctx, self.cid, self.admin, self.before);
        // `git commit` signs here: the same refusals as for stw's own commits, before anything is written
        let signer = crate::repo::open_for_commit(&ctx.top)
            .map_err(|e| Refusal::failed(e.to_string()))
            .and_then(|repo| Ok(crate::commit_write::Signer::load(&repo)?))?;
        let content = if self.chosen.is_empty() {
            Content::Files
        } else {
            Content::Patches(&self.patches)
        };
        let mut index =
            CommitIndex::capture(&ctx.top, admin, before, &self.original, paths, content)?;
        trailer::require_same_head(ctx, admin, before)?;
        let mut record = CommitRecord::prepare(ctx, cid, before)?;
        let result = git_runner::shared().run_with_stdin(
            &ctx.top,
            Op::Worktree(WorktreeOp::CommitChange {
                amend: self.amend,
                index: index.committed.clone(),
                sign: signer.on(),
            }),
            Some(&self.message),
        );
        let (after, branch) = ctx.head_of(admin).inspect_err(|_| index.keep = true)?;
        if after != Some(before) || result.is_ok() {
            // from here on a failure leaves both indexes for the recovery
            index.keep = true;
            index.settle()?;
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
            return Err(failure);
        }
        let head = after.filter(|_| branch.is_none()).ok_or_else(|| {
            let mut failure =
                Refusal::failed("git commit finished but the worktree HEAD is no longer detached");
            failure.writes = writes.clone();
            failure
        })?;
        if let Err(mut failure) = trailer::verify(ctx, cid, head) {
            failure.message = format!("git commit wrote {head}: {}", failure.message);
            failure.writes = writes;
            return Err(failure);
        }
        trailer::advise(ctx, head, AdviceAt::Commit);
        let mut report = Report::new("done");
        report.writes = writes;
        report.field("id", json!(cid));
        report.field("head", json!(head.to_string()));
        report.text = format!("{head}\n");
        let undo = format!("stw undo {}", record.journal.id());
        report.field("operation", json!(record.journal.id()));
        report.field("undo", json!(undo));
        report.next.push((
            format!("stw change save {cid}"),
            "record the new worktree head".into(),
        ));
        Ok(report)
    }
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
            "stw commit --help",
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
