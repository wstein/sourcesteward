//! The V1 side of the record core: the Change worktree, its lock, its trailer, its base and its
//! journal. Delete this file when the native store holds these.
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::json;

use super::report::{render_report, Refusal, Report, Result};
use super::shortid;
use crate::task_storage::store::{commit as native, STATE};

use super::store::Ctx;
use super::trailer::{self, AdviceAt, REVIEW_LIMIT};
use crate::record::commit::{self, GitRecord, Ledger};
use crate::record::domain::{self, Mode, NoRecord, Recorded, Request};
use crate::record::{publish, refusals};

fn task_error(error: impl std::fmt::Display) -> Refusal {
    Refusal::new("task-required", error.to_string(), "git status")
}

/// What `record commit` and its aliases ask for. Paths are relative to the root of the worktree.
#[derive(Default)]
pub(crate) struct Ask {
    pub(crate) named: Vec<String>,
    pub(crate) hunks: Vec<String>,
    pub(crate) tracked: bool,
    pub(crate) amend: bool,
    /// Optional fixed target for a message-only replacement.
    pub(crate) reword: Option<String>,
    /// `None`: an amend keeps the message of the commit it replaces.
    pub(crate) message: Option<String>,
    pub(crate) dry_run: bool,
    pub(crate) plan_sum: Option<String>,
}

/// The root of the worktree at `cwd`; nothing is repaired here.
pub(crate) fn top(cwd: &Path) -> Result<PathBuf> {
    Ok(Ctx::open(cwd)?.top)
}

/// The root and the Git directory of the worktree at `cwd`. With `repair` an interrupted commit is
/// repaired; without, which must write nothing, one refuses.
pub(crate) fn open(cwd: &Path, repair: bool) -> Result<(PathBuf, PathBuf)> {
    let ctx = Ctx::open(cwd)?;
    let admin = ctx.repo.git_dir().to_path_buf();
    let admin = admin.canonicalize().unwrap_or(admin);
    if repair {
        publish::recover(&ctx.top, &admin)?;
    } else {
        publish::require_none_waiting(&admin)?;
    }
    Ok((ctx.top, admin))
}

/// The hunks of the tracked files in `cwd`, as one JSON document.
pub(crate) fn list_hunks(cwd: &Path, only: &[String]) -> u8 {
    let listed = (|| {
        let (top, admin) = open(cwd, false)?;
        commit::list_hunks(&top, &admin, only)
    })();
    match listed {
        Ok(doc) => {
            println!(
                "{}",
                serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".into())
            );
            crate::error::exit::OK
        }
        Err(refusal) => refuse(false, true, refusal),
    }
}

fn command(amend: bool) -> &'static str {
    if amend {
        "record amend"
    } else {
        "record commit"
    }
}

/// A refusal of `record commit` or `amend` in the form of its report.
pub(crate) fn refuse(amend: bool, json: bool, refusal: Refusal) -> u8 {
    let refusal = std::env::current_dir()
        .map(|cwd| task_next(&cwd, refusal.clone()))
        .unwrap_or(refusal);
    render_report(command(amend), json, Err(refusal))
}

pub(crate) fn refuse_reword(json: bool, refusal: Refusal) -> u8 {
    render_report("record reword", json, Err(refusal))
}

fn task_next(cwd: &Path, mut refusal: Refusal) -> Refusal {
    if refusal.next == "stw change"
        && Ctx::open(cwd)
            .ok()
            .is_some_and(|ctx| ctx.repo.try_find_reference(STATE).ok().flatten().is_some())
    {
        refusal.next = "git status".into();
    }
    refusal
}

/// `stw record commit` in the worktree at `cwd`.
pub(crate) fn record(cwd: &Path, ask: Ask, json: bool) -> u8 {
    let command = if ask.reword.is_some() {
        "record reword"
    } else {
        command(ask.amend)
    };
    let result = Ctx::open(cwd)
        .and_then(|ctx| commit(&ctx, ask))
        .map_err(|refusal| task_next(cwd, refusal));
    render_report(command, json, result)
}

fn commit(ctx: &Ctx, ask: Ask) -> Result<Report> {
    super::require_readable_refs(ctx, &[])?;
    if ctx
        .repo
        .try_find_reference(STATE)
        .map_err(task_error)?
        .is_some()
    {
        let cid = native::binding(&ctx.repo).map_err(|error| {
            use crate::task_storage::store::{reopen, save};
            if let Some(id) = reopen::unbound(&ctx.repo) {
                task_error(format!(
                    "Task {id} was reopened but this checkout is not bound yet; run stw task reopen {id} again"
                ))
            } else if let Some(id) = save::finished_checkout(&ctx.repo) {
                task_error(format!(
                    "Task {id} is finished; run stw task reopen {id} to work on it again"
                ))
            } else if ask.amend {
                task_error(format!("{error}; for a finished Task run stw task reopen ID"))
            } else {
                task_error(error)
            }
        })?;
        let _lock = ctx.lock(&cid)?;
        crate::signals::arm_stop().map_err(Refusal::failed)?;
        let admin = ctx.repo.git_dir().canonicalize().map_err(task_error)?;
        if super::native_task::finish_pending(&admin).map_err(task_error)? {
            return Err(task_error(format!(
                "an interrupted finish needs recovery; run stw task finish again or stw task save {cid}"
            )));
        }
        if ask.dry_run {
            publish::require_none_waiting(&admin)?;
        } else {
            publish::recover(&ctx.top, &admin)?;
        }
        let before = trailer::detached_head(ctx, &admin)?;
        let task = native::active(&ctx.repo, &ctx.top, &cid, before).map_err(task_error)?;
        if ask.amend {
            task.require_replacement(&ctx.repo, before)
                .map_err(task_error)?;
        }
        if let Some(target) = &ask.reword {
            let target = ctx
                .repo
                .rev_parse_single(target.as_str())
                .ok()
                .and_then(|id| id.object().ok()?.peel_to_commit().ok())
                .map(|commit| commit.id)
                .ok_or_else(|| task_error("the target does not name one Record"))?;
            if target != before {
                return Err(task_error(format!(
                    "{target} is not the last own Record at {before}"
                )));
            }
        }
        let prepared = if ask.dry_run && ask.reword.is_none() {
            Vec::new()
        } else {
            match ask.message.as_deref() {
                Some(message) if !message.trim().is_empty() => {
                    line_ended(message.trim_end_matches('\n').as_bytes().to_vec())
                }
                None if ask.amend && ask.reword.is_none() => {
                    ctx.repo.find_commit(before)?.message_raw()?.to_vec()
                }
                _ => {
                    return Err(Refusal::usage(
                        "empty-message",
                        "provide a Record message",
                        if ask.reword.is_some() {
                            "stw reword --help"
                        } else if ask.amend {
                            "stw amend --help"
                        } else {
                            "stw commit --help"
                        },
                    ))
                }
            }
        };
        return write(ctx, &cid, &admin, before, ask, prepared, Some(task));
    }
    if ask.reword.is_some() {
        return Err(Refusal::new(
            "task-required",
            "record reword needs a native Task",
            "stw change rewrite reword --help",
        ));
    }
    let cid = trailer::selected_id(ctx, None, shortid::Access::Write).map_err(|refusal| {
        if refusal.code != "usage" {
            return refusal;
        }
        Refusal::new(
            "change-worktree-required",
            "run inside the worktree of a change",
            "stw change list",
        )
    })?;
    let _lock = ctx.lock(&cid)?;
    crate::signals::arm_stop().map_err(Refusal::failed)?;
    let admin = trailer::worktree(ctx, &cid)?;
    if !ask.dry_run {
        publish::recover(&ctx.top, &admin)?;
    } else {
        publish::require_none_waiting(&admin)?;
    }
    let before = trailer::detached_head(ctx, &admin)?;
    if ask.amend {
        require_amendable(ctx, &cid, before)?;
        // A head without any Stw-Id line is repaired by the amend; a foreign or malformed one is refused.
        if !trailer::lacks_trailer(ctx, before)? {
            trailer::verify(ctx, &cid, before)?;
        }
    }
    let mut prepared = Vec::new();
    if !ask.dry_run {
        let given = ask.message.as_deref().map(|m| m.trim_end_matches('\n'));
        prepared = match given {
            Some(message) if !message.trim().is_empty() => {
                line_ended(trailer::prepared_message(ctx, &cid, message.as_bytes())?)
            }
            None if ask.amend => kept_message(ctx, &cid, before)?,
            _ => {
                let help = if ask.amend {
                    "stw amend --help"
                } else {
                    "stw commit --help"
                };
                return Err(Refusal::usage(
                    "empty-message",
                    "provide a commit subject",
                    help,
                ));
            }
        };
    }
    write(ctx, &cid, &admin, before, ask, prepared, None)
}

fn write(
    ctx: &Ctx,
    cid: &str,
    admin: &Path,
    before: ObjectId,
    ask: Ask,
    prepared: Vec<u8>,
    task: Option<native::Active>,
) -> Result<Report> {
    trailer::require_same_head(ctx, admin, before)?;
    let messages = if ask.dry_run && ask.reword.is_some() {
        Some((
            ctx.repo.find_commit(before)?.message_raw()?.to_vec(),
            prepared.clone(),
        ))
    } else {
        None
    };
    let ledger = RecordLedger {
        ctx,
        cid,
        admin,
        before,
        journal: None,
        task,
        replace: ask.amend,
    };
    let mode = if ask.reword.is_some() {
        Mode::Reword
    } else if ask.amend {
        Mode::Amend
    } else {
        Mode::Commit
    };
    let (mut store, hunks) =
        GitRecord::new(&ctx.top, admin, before, mode, ask.hunks, prepared, ledger)?;
    let request = Request {
        named: ask.named,
        hunks,
        tracked: ask.tracked,
        mode,
        dry_run: ask.dry_run,
        expected: ask.plan_sum,
    };
    match domain::commit(&mut store, &request) {
        Ok(Recorded::Unchanged) => {
            let mut report = Report::new("done");
            report.field("id", json!(cid));
            report.field("head", json!(before.to_string()));
            report.text = format!("{before}\n");
            Ok(report)
        }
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
            if let Some((old, new)) = messages {
                let old = String::from_utf8_lossy(&old);
                let new = String::from_utf8_lossy(&new);
                report.field("old_message", json!(old));
                report.field("new_message", json!(new));
                report
                    .text
                    .push_str(&format!("old message:\n{old}new message:\n{new}"));
            }
            Ok(report)
        }
        Err(NoRecord::Unready(why, paths)) => Err(refusals::unready(why, &paths, ask.amend)),
        Err(NoRecord::Store(refusal)) => Err(refusal),
    }
}

fn line_ended(mut message: Vec<u8>) -> Vec<u8> {
    message.push(b'\n');
    message
}

/// The message of `head` as it is, an empty one too; only a missing trailer is added.
fn kept_message(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<Vec<u8>> {
    let raw = ctx.repo.find_commit(head)?.message_raw()?.to_vec();
    if !trailer::lacks_trailer(ctx, head)? {
        return Ok(raw);
    }
    let body = raw.trim_ascii_end();
    Ok(line_ended(trailer::prepared_message(ctx, cid, body)?))
}

struct RecordLedger<'a> {
    ctx: &'a Ctx,
    cid: &'a str,
    admin: &'a Path,
    before: ObjectId,
    journal: Option<CommitRecord>,
    task: Option<native::Active>,
    replace: bool,
}

impl Ledger for RecordLedger<'_> {
    type Receipt = Report;

    fn require_same_head(&self) -> Result<()> {
        if let Some(task) = &self.task {
            task.check(&self.ctx.repo, &self.ctx.top)
                .map_err(task_error)?;
        }
        trailer::require_same_head(self.ctx, self.admin, self.before)
    }

    fn head(&self) -> Result<(Option<ObjectId>, bool)> {
        let (head, branch) = self.ctx.head_of(self.admin)?;
        Ok((head, branch.is_some()))
    }

    fn begin(&mut self) -> Result<()> {
        self.journal = Some(CommitRecord::prepare(self.ctx, self.cid, self.before)?);
        Ok(())
    }

    fn end(&mut self, after: Option<ObjectId>) {
        if let Some(record) = &mut self.journal {
            record.finish(self.ctx, after);
        }
    }

    fn receipt(&mut self, head: ObjectId) -> Result<Report> {
        let (ctx, cid) = (self.ctx, self.cid);
        let writes = vec!["worktree-head", "index"];
        let native = self.task.is_some();
        let result = if let Some(task) = self.task.take() {
            crate::journal::kill_point("before-task-record");
            trailer::require_same_head(ctx, self.admin, head).and_then(|_| {
                if self.replace {
                    task.replace(&ctx.repo, &ctx.top, self.before, head)
                        .map_err(task_error)
                } else {
                    task.advance(&ctx.repo, &ctx.top, self.before, head)
                        .map_err(task_error)
                }
            })
        } else {
            trailer::verify(ctx, cid, head)
        };
        if let Err(mut failure) = result {
            failure.message = format!("git commit wrote {head}: {}", failure.message);
            if native {
                failure = Refusal::failed(failure.message);
                failure.next = format!(
                    "Keep the commit. Inspect git status and the reported cause. HEAD is {head}, and the Task still lists what it listed before. Once the cause is gone, the next stw command that writes the Task takes this Record over. To go back instead, run git branch backup-task HEAD, then git reset --soft {}.",
                    self.before
                );
            }
            failure.writes = writes;
            return Err(failure);
        }
        if !native {
            trailer::advise(ctx, head, AdviceAt::Commit);
        }
        let mut report = Report::new("done");
        report.writes = writes;
        report.field("id", json!(cid));
        report.field("head", json!(head.to_string()));
        report.text = format!("{head}\n");
        if let Some(record) = &self.journal {
            let undo = format!("stw undo {}", record.journal.id());
            report.field("operation", json!(record.journal.id()));
            report.field("undo", json!(undo));
        }
        if native {
            report.writes.push("task");
            return Ok(report);
        }
        report.next.push((
            format!("stw change save {cid}"),
            "record the new worktree head".into(),
        ));
        Ok(report)
    }
}

/// The journal record of a commit of a Change: `stw undo` moves the HEAD back. It is written before git runs, so a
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

/// An amend replaces a commit of this Change: above its base, never the base itself, a commit
/// that does not descend from it or one that landed.
fn require_amendable(ctx: &Ctx, cid: &str, head: ObjectId) -> Result<()> {
    let base = ctx.load(cid)?.base()?;
    let outside = || {
        Refusal::new(
            "amend-outside-change",
            format!("commit {head} is not a commit of change {cid} above its base {base}; amend only your own commits"),
            "stw amend --help",
        )
    };
    let mut cursor = head;
    let mut above_base = false;
    for _ in 0..=REVIEW_LIMIT {
        if cursor == base {
            if cursor == head {
                return Err(outside());
            }
            above_base = true;
            break;
        }
        let commit = ctx.repo.find_commit(cursor)?;
        let parent = commit.parent_ids().next().map(gix::Id::detach);
        match parent {
            Some(parent) => cursor = parent,
            None => break,
        }
    }
    if !above_base {
        return Err(outside());
    }
    if trailer::landed(ctx, head)? {
        return Err(Refusal::new(
            "commit-landed",
            format!("{head} is on a default branch or landed: a landed commit is never rewritten"),
            "stw amend --help",
        ));
    }
    Ok(())
}
