//! The V1 side of the record core: the Change worktree, its lock, its trailer, its base and its
//! journal. Delete this file when the native store holds these.
use std::path::{Path, PathBuf};

use gix::ObjectId;
use serde_json::json;

use super::report::{render_report, Refusal, Report, Result};
use super::shortid;
use super::store::Ctx;
use super::trailer::{self, AdviceAt, REVIEW_LIMIT};
use crate::record::commit::{self, GitRecord, Ledger};
use crate::record::domain::{self, NoRecord, Recorded, Request};
use crate::record::{publish, refusals};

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
        Err(refusal) => refuse(true, refusal),
    }
}

/// A refusal of `stw record commit` in the form of its report.
pub(crate) fn refuse(json: bool, refusal: Refusal) -> u8 {
    render_report("record commit", json, Err(refusal))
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
    let ledger = V1Ledger {
        ctx,
        cid: &cid,
        admin: &admin,
        before,
        journal: None,
    };
    let (mut store, hunks) = GitRecord::new(
        &ctx.top, &admin, before, ask.amend, ask.hunks, prepared, ledger,
    )?;
    let request = Request {
        named: ask.named,
        hunks,
        tracked: ask.tracked,
        empty: ask.amend,
        dry_run: ask.dry_run,
        expected: ask.plan_sum,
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
        Err(NoRecord::Unready(why, paths)) => Err(refusals::unready(why, &paths)),
        Err(NoRecord::Store(refusal)) => Err(refusal),
    }
}

struct V1Ledger<'a> {
    ctx: &'a Ctx,
    cid: &'a str,
    admin: &'a Path,
    before: ObjectId,
    journal: Option<CommitRecord>,
}

impl Ledger for V1Ledger<'_> {
    type Receipt = Report;

    fn require_same_head(&self) -> Result<()> {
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
        if let Some(record) = &self.journal {
            let undo = format!("stw undo {}", record.journal.id());
            report.field("operation", json!(record.journal.id()));
            report.field("undo", json!(undo));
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
