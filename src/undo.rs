//! `stw undo [ID]`: take back one operation of the common journal (`crate::journal`). Design: `spikes/stw/cli/README.md`,
//! section 6 (D-20261214-08). Covered: `sync`, `tidy`, `absorb`, `restack` (the commands that write the journal).
//!
//! - Without an ID: the newest operation of this worktree that is not undone and changed a ref. With an ID: that one,
//!   also an older one, when every ref of it still stands where the operation left it. An operation of another
//!   worktree is refused (`foreign-operation`); only `--force` overrides that, no other check.
//! - Compare and swap: every ref of the repository must still hold the value the operation wrote (`after`); the refs
//!   that need no work tree change are set back in one ref transaction with these expected values. A ref that moved
//!   since is `moved-since` and nothing is written.
//! - A branch is moved with its index and files only when the operation moved them (`files: moved`, `sync`): then
//!   `git reset --keep` runs in that worktree, refused as `dirty-worktree` when a tracked file is changed. Every other
//!   operation moved the ref only, so only the ref moves back, whatever the index holds (issue #69).
//!   A branch checked out in another worktree is `checked-out-elsewhere`; `--force` does not override it.
//! - The undo is a record of its own (`undo_of`): holds, record `prepared`, the changes, record `completed`, then
//!   `undone_by` on the target. A kill at any step leaves a `prepared` record; the next `stw undo` says so and finishes
//!   it (per ref: at the value of the operation is still to do, at the old value is done, anything else is
//!   `moved-since`). Both values stay held under `refs/stw/op/`, so nothing is lost.
//! - Not undone, and said so: the `notes` of the operation (a removed worktree and its ignored files, a push).
//!   `stw redo` does not exist yet; the record and the holds are written so that it can.
use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use clap::Args;
use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::Target;
use gix::ObjectId;
use serde_json::{json, Value};

use crate::error::exit;
use crate::git_runner::{self, Hex40, Op};
use crate::journal::{
    self, kill_point, Journal, Record, RefChange, STATE_COMPLETED, STATE_FAILED, STATE_PREPARED,
};
use crate::output::{p2s, print_json, short};
use crate::repo::worktrees;
use crate::status;

pub(crate) const HELP: &str = "\
Changes the repository: takes back an operation of `sync`, `tidy`, `absorb` or `restack` (the journal in
<git dir>/stw/journal, 30 days and at least 50 operations are kept). Without an ID it undoes the newest operation of
this worktree that is not undone, and says which. With an ID it undoes that one, also an older one, as long as every
ref of it is still where the operation left it. `--dry-run` shows what would happen and writes nothing.

A ref that moved since (new commit, another operation) is refused with `moved-since` and nothing is written. An
operation of another worktree is refused with `foreign-operation`; `--force` overrides only that. A branch that is
checked out in another worktree is refused with `checked-out-elsewhere`; `--force` does not override it. Only the ref
moves back, unless the operation moved index and files (`sync`): then `git reset --keep` runs in that worktree and a
changed tracked file refuses with `dirty-worktree`. A staged change that `absorb` left over does not matter.

Not undone, and named in the output: removed worktrees and their ignored files (`tidy`), anything on a remote. A kill
during an undo leaves a record that the next `stw undo` finishes; both values stay held below refs/stw/op/. An interrupted
undo that can no longer be finished because a ref moved is closed as failed when nothing of it was done; `--abort` closes
it in any case and changes no ref. A damaged journal record is named and skipped. `stw redo` does not exist yet.

Exit codes:
  0  done, also when there was nothing to do; a --dry-run that would go through
  1  refused or failed; the output names a code and the next command
  2  wrong call or no repository; nothing was done

--json prints one JSON object with \"schema_version\", \"command\", \"outcome\", \"writes\" and \"next\".";

#[derive(Args)]
pub(crate) struct UndoArgs {
    /// Operation id (a unique prefix of at least 4 characters is enough) [default: the newest of this worktree]
    pub id: Option<String>,
    /// Show what would happen and write nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Close an interrupted undo as failed: refs stay as they are, both values stay held, `stw undo` plans again
    #[arg(long, conflicts_with_all = ["id", "dry_run"])]
    pub abort: bool,
    /// Also undo an operation of another worktree (no other refusal is overridden)
    #[arg(long)]
    pub force: bool,
    /// Print one JSON object instead of text
    #[arg(long)]
    pub json: bool,
    /// Run as if stw had been started in PATH
    #[arg(short = 'C', value_name = "PATH")]
    pub directory: Option<PathBuf>,
    /// Repository of the workspace (name as printed by stw) [default: that of the current directory]
    #[arg(long, value_name = "NAME")]
    pub repo: Option<String>,
    /// Workspace root [default: repository or superproject of the current directory, else $STW_ROOT]
    #[arg(long, value_name = "PATH")]
    pub root: Option<PathBuf>,
}

struct Refusal {
    code: &'static str,
    message: String,
    next: String,
    exit: u8,
}

fn refuse(code: &'static str, message: impl Into<String>, next: impl Into<String>) -> Refusal {
    Refusal {
        code,
        message: message.into(),
        next: next.into(),
        exit: exit::FAILED,
    }
}

impl From<crate::error::Error> for Refusal {
    fn from(e: crate::error::Error) -> Refusal {
        let mut r = refuse("failed", e.to_string(), "stw oplog operations");
        if e.kind() == crate::error::Kind::Usage {
            r.code = "usage";
            r.exit = exit::USAGE;
        }
        r
    }
}

fn failed(what: impl std::fmt::Display) -> Refusal {
    refuse("failed", what.to_string(), "stw oplog operations")
}

/// How one ref goes back.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Kind {
    /// The ref only (index and files stay).
    RefOnly,
    /// `git reset --keep` in this worktree.
    Reset(PathBuf),
}

struct Step {
    /// The entry of the operation that is undone.
    entry: RefChange,
    current: Option<String>,
    kind: Kind,
    /// Resume: the ref stands at the old value already.
    done: bool,
}

struct Plan {
    target: Record,
    steps: Vec<Step>,
    /// The `undo` record that was interrupted and is finished now.
    resume: Option<Record>,
    notes: Vec<String>,
}

pub(crate) struct Report {
    outcome: &'static str,
    writes: Vec<&'static str>,
    operation: Option<String>,
    text: String,
    fields: serde_json::Map<String, Value>,
    next: Vec<(String, String)>,
}

fn canon(p: &Path) -> PathBuf {
    std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf())
}

fn same_dir(a: &str, b: &Path) -> bool {
    !a.is_empty() && canon(Path::new(a)) == canon(b)
}

fn direct_value(repo: &gix::Repository, name: &str) -> Result<Option<String>, Refusal> {
    match repo
        .try_find_reference(name)
        .map_err(|e| failed(format!("cannot read {name}: {e}")))?
    {
        None => Ok(None),
        Some(r) => match r.target() {
            gix::refs::TargetRef::Object(id) => Ok(Some(id.to_string())),
            gix::refs::TargetRef::Symbolic(_) => Err(refuse(
                "moved-since",
                format!("{name} is a symbolic ref now"),
                "stw oplog operations",
            )),
        },
    }
}

fn shown(name: &str) -> &str {
    name.strip_prefix("refs/heads/").unwrap_or(name)
}

fn val(v: &Option<String>) -> String {
    v.as_deref()
        .map(|s| short(s).to_string())
        .unwrap_or_else(|| "absent".into())
}

/// The record named by `typed`: the full id or a unique prefix of at least four characters.
fn resolve<'a>(records: &'a [Record], typed: &str) -> Result<&'a Record, Refusal> {
    if let Some(r) = records.iter().find(|r| r.id == typed) {
        return Ok(r);
    }
    let found: Vec<&Record> = records
        .iter()
        .filter(|r| typed.len() >= 4 && r.id.starts_with(typed))
        .collect();
    match found.as_slice() {
        [one] => Ok(one),
        [] => Err(refuse(
            "not-found",
            format!("no operation {typed} in the journal"),
            "stw oplog operations",
        )),
        many => Err(refuse(
            "ambiguous-id",
            format!(
                "{typed} names {} operations: {}",
                many.len(),
                many.iter()
                    .map(|r| r.id.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            "stw oplog operations",
        )),
    }
}

/// The entries of `rec` that changed a ref. An entry that stayed `prepared` (the process ended before it was
/// finished) counts when the ref stands at the planned value.
fn effective(repo: &gix::Repository, rec: &Record) -> Result<Vec<RefChange>, Refusal> {
    let mut out = Vec::new();
    for e in &rec.refs {
        match e.state.as_str() {
            STATE_COMPLETED => out.push(e.clone()),
            STATE_PREPARED => {
                let now = direct_value(repo, &e.name)?;
                if now == e.after && now != e.before {
                    out.push(e.clone());
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

struct Lock(#[allow(dead_code)] std::fs::File);

fn lock(repo: &gix::Repository) -> Result<Lock, Refusal> {
    let dir = journal::dir_of(repo);
    journal::ensure_dir(&dir, true).map_err(failed)?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("undo.lock"))
        .map_err(failed)?;
    match file.try_lock() {
        Ok(()) => Ok(Lock(file)),
        Err(std::fs::TryLockError::WouldBlock) => Err(refuse(
            "busy",
            "another stw undo is running in this repository",
            "stw undo",
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(failed(e)),
    }
}

fn mine(rec: &Record, my: &Path) -> bool {
    same_dir(&rec.worktree, my)
}

/// What an undo of `target` would do; refusals come from here, before anything is written.
fn plan_for(
    repo: &gix::Repository,
    target: &Record,
    my: &Path,
    resume: Option<Record>,
) -> Result<Plan, Refusal> {
    let entries: Vec<RefChange> = match &resume {
        // the interrupted undo has its own entries: `before` is the value of the operation, `after` the old one
        Some(u) => u
            .refs
            .iter()
            .filter(|e| e.state != STATE_FAILED)
            .cloned()
            .collect(),
        None => effective(repo, target)?,
    };
    if entries.is_empty() {
        return Err(refuse(
            "nothing-to-undo",
            format!("{} changed no ref", target.id),
            "stw oplog operations",
        ));
    }
    let scan = worktrees::scan(repo).map_err(failed)?;
    let mut steps = Vec::new();
    let mut notes = Vec::new();
    for e in entries {
        // `e` is oriented as the operation: before -> after. In an interrupted undo it is oriented as the undo.
        let (was, now_wanted) = match &resume {
            Some(_) => (e.before.clone(), e.after.clone()),
            None => (e.after.clone(), e.before.clone()),
        };
        let current = direct_value(repo, &e.name)?;
        let mut done = false;
        if current != was {
            if current == now_wanted {
                done = true;
            } else {
                return Err(refuse(
                    "moved-since",
                    format!(
                        "{} is at {} now; {} left it at {}; nothing was written",
                        shown(&e.name),
                        val(&current),
                        target.command,
                        val(&was)
                    ),
                    "stw oplog operations",
                ));
            }
        }
        let mut kind = Kind::RefOnly;
        if !done {
            if let Some(branch) = e.name.strip_prefix("refs/heads/") {
                if let Some(dir) = scan.branch_dir(branch) {
                    let moved_here = e.moved && same_dir(&e.worktree, dir);
                    // `absorb` moves the ref only and leaves index and files as they are. Any other operation
                    // changed what the branch is: a worktree that has it checked out since then follows the ref
                    // (else the change stays staged there)
                    let follows_here = !e.moved && target.command != "absorb" && canon(dir) == my;
                    if (moved_here || follows_here) && now_wanted.is_some() {
                        kind = Kind::Reset(dir.clone());
                    } else if !e.moved && target.command == "absorb" && canon(dir) == my {
                        // index and files were not touched by the operation: the ref moves, they stay
                    } else {
                        return Err(refuse(
                            "checked-out-elsewhere",
                            format!(
                                "{} is checked out in {}; the undo does not move a branch under another worktree",
                                shown(&e.name),
                                worktrees::show(dir)
                            ),
                            "stw oplog operations",
                        ));
                    }
                } else if e.moved {
                    notes.push(format!(
                        "{} is checked out nowhere now: only the ref moves back",
                        shown(&e.name)
                    ));
                }
            }
            if let Some(w) = &now_wanted {
                let id = journal::parse_oid(w).map_err(failed)?;
                if !repo.has_object(id) {
                    return Err(refuse(
                        "missing-object",
                        format!(
                            "{} is no longer in the repository (garbage collected?)",
                            short(w)
                        ),
                        "stw oplog operations",
                    ));
                }
            }
        }
        steps.push(Step {
            entry: e,
            current,
            kind,
            done,
        });
    }
    let all_at_old = steps.iter().all(|s| s.done);
    if resume.is_none() && !all_at_old {
        if let Some(s) = steps.iter().find(|s| s.done) {
            return Err(refuse(
                "moved-since",
                format!(
                    "{} is at {} already, but other refs of {} are not: nothing was written",
                    shown(&s.entry.name),
                    val(&s.current),
                    target.id
                ),
                "stw oplog operations",
            ));
        }
    }
    if resume.is_none() && all_at_old {
        // every ref stands at the old value: the operation was undone by hand or by another tool
        return Ok(Plan {
            target: target.clone(),
            steps,
            resume,
            notes,
        });
    }
    // a worktree that moves with `reset --keep` must be clean and free of an operation in progress
    if resume.is_none() {
        for s in &steps {
            if let (Kind::Reset(dir), false) = (&s.kind, s.done) {
                let r = crate::repo::open(dir).map_err(failed)?;
                if let Some(op) = status::operation(&r) {
                    return Err(refuse(
                        "operation-in-progress",
                        format!("a {op} is in progress in {}", worktrees::show(dir)),
                        "stw status",
                    ));
                }
                let ch = status::changes_opts(&r, false, true).map_err(failed)?;
                if ch.dirty_paths > 0 || ch.conflicts > 0 {
                    return Err(refuse(
                        "dirty-worktree",
                        format!(
                            "{} tracked file(s) in {} are changed and the undo moves the branch and its files there; commit or stash them, then run the same command again",
                            ch.dirty_paths + ch.conflicts,
                            worktrees::show(dir),
                        ),
                        "stw status",
                    ));
                }
            }
        }
    }
    Ok(Plan {
        target: target.clone(),
        steps,
        resume,
        notes,
    })
}

impl Plan {
    fn nothing_left(&self) -> bool {
        self.steps.iter().all(|s| s.done)
    }
}

fn describe(plan: &Plan, verb: &str) -> String {
    let t = &plan.target;
    let mut out = format!("{verb} {} ({}, {})\n", t.id, t.command, t.started);
    for s in &plan.steps {
        let (from, to) = match &plan.resume {
            Some(_) => (&s.entry.before, &s.entry.after),
            None => (&s.entry.after, &s.entry.before),
        };
        let files = match (&s.kind, s.entry.moved) {
            (Kind::Reset(d), _) => {
                format!("index and files of {} move with it", worktrees::show(d))
            }
            (_, true) => "ref only".into(),
            _ => "index and files unchanged".into(),
        };
        let _ = writeln!(
            out,
            "  {}  {} -> {}  ({}{})",
            shown(&s.entry.name),
            val(from),
            val(to),
            files,
            if s.done { "; already there" } else { "" }
        );
    }
    out
}

fn exists_edit(
    name: &str,
    expected: PreviousValue,
    new: Option<ObjectId>,
) -> Result<RefEdit, Refusal> {
    let full = gix::refs::FullName::try_from(name).map_err(|e| failed(e.to_string()))?;
    let change = match new {
        Some(new) => Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: "stw undo".into(),
            },
            expected,
            new: Target::Object(new),
        },
        None => Change::Delete {
            expected,
            log: RefLog::AndReference,
        },
    };
    Ok(RefEdit {
        change,
        name: full,
        deref: false,
    })
}

/// Do the plan. The caller holds the lock.
fn execute_plan(repo: &gix::Repository, plan: Plan, my: &Path) -> Result<Report, Refusal> {
    kill_point("start");
    let target = &plan.target;
    // the undo record: one entry per ref, in the direction of the undo
    let mut undo = match plan.resume.clone() {
        Some(rec) => Journal::from_record(repo, rec),
        None => {
            let mut j = Journal::begin(repo, journal::new_id("undo"), "undo", my, &target.id);
            let mut entries = Vec::new();
            for s in &plan.steps {
                let oid = |v: &Option<String>| v.as_deref().map(journal::parse_oid).transpose();
                entries.push(journal::Planned {
                    name: s.entry.name.clone(),
                    // the entry holds the value the undo replaces and goes to the old value
                    before: oid(&s.current).map_err(failed)?,
                    after: oid(&s.entry.before).map_err(failed)?,
                    moved: matches!(s.kind, Kind::Reset(_)),
                    worktree: match &s.kind {
                        Kind::Reset(dir) => p2s(dir),
                        Kind::RefOnly => s.entry.worktree.clone(),
                    },
                });
            }
            // all entries in one write: a record with a part of them never exists
            j.prepare_refs(repo, &entries).map_err(|e| {
                refuse(
                    "journal-failed",
                    format!("{e}; nothing was changed"),
                    "stw undo",
                )
            })?;
            j
        }
    };
    let undo_id = undo.id().to_string();
    kill_point("after-prepare");
    let write_failed = |e: String| {
        refuse(
            "journal-failed",
            format!("{e}; run stw undo again to finish {undo_id}"),
            "stw undo",
        )
    };

    // 1. the branch that moves with its files
    for s in plan.steps.iter().filter(|s| !s.done) {
        if let Kind::Reset(dir) = &s.kind {
            let wanted = if plan.resume.is_some() {
                &s.entry.after
            } else {
                &s.entry.before
            };
            let want = wanted.as_deref().and_then(Hex40::parse).ok_or_else(|| {
                refuse(
                    "failed",
                    "a branch that did not exist cannot be reset",
                    "stw oplog operations",
                )
            })?;
            kill_point("before-reset");
            git_runner::shared()
                .run(dir, Op::ResetKeep { target: want })
                .map_err(|e| {
                    refuse(
                        "git-failed",
                        format!("git reset --keep refused in {}: {e}; run stw undo again after fixing it", worktrees::show(dir)),
                        "stw undo",
                    )
                })?;
            kill_point("after-reset");
        }
    }
    // 2. every other ref, in one transaction with the expected values
    let mut edits = Vec::new();
    for s in plan
        .steps
        .iter()
        .filter(|s| !s.done && s.kind == Kind::RefOnly)
    {
        let (was, want) = if plan.resume.is_some() {
            (&s.entry.before, &s.entry.after)
        } else {
            (&s.entry.after, &s.entry.before)
        };
        let expected = match was {
            Some(w) => PreviousValue::MustExistAndMatch(Target::Object(
                journal::parse_oid(w).map_err(failed)?,
            )),
            None => PreviousValue::MustNotExist,
        };
        let new = want
            .as_deref()
            .map(journal::parse_oid)
            .transpose()
            .map_err(failed)?;
        edits.push(exists_edit(&s.entry.name, expected, new)?);
    }
    kill_point("before-refs");
    journal::pause_point("before-refs");
    if !edits.is_empty() {
        let mut store = repo.refs.clone();
        store.write_reflog = gix::refs::store::WriteReflog::Always;
        let lock = gix::lock::acquire::Fail::AfterDurationWithBackoff(
            std::time::Duration::from_millis(500),
        );
        let committer = repo.committer().transpose().map_err(failed)?;
        store
            .transaction()
            .prepare(edits, lock, lock)
            .map_err(|e| e.to_string())
            .and_then(|t| t.commit(committer).map(|_| ()).map_err(|e| e.to_string()))
            .map_err(|e| {
                refuse(
                    "moved-since",
                    format!("a ref changed while the undo ran ({e}); nothing of this transaction was written"),
                    "stw undo",
                )
            })?;
    }
    kill_point("after-refs");
    for s in plan.steps.iter().filter(|s| !s.done) {
        let parse = |v: &Option<String>| v.as_deref().and_then(|x| journal::parse_oid(x).ok());
        let (old, new) = if plan.resume.is_some() {
            (parse(&s.entry.before), parse(&s.entry.after))
        } else {
            (parse(&s.entry.after), parse(&s.entry.before))
        };
        crate::oplog::write::log_ref_update(
            repo,
            &crate::oplog::write::RefUpdate {
                refname: &s.entry.name,
                old,
                new,
            },
        );
    }
    // 3. finish: the undo record, then the mark on the operation
    for i in 0..plan.steps.len() {
        let want = {
            let e = &undo.rec.refs[i];
            e.after
                .as_deref()
                .map(journal::parse_oid)
                .transpose()
                .map_err(failed)?
        };
        undo.finish_ref(repo, i, STATE_COMPLETED, want)
            .map_err(write_failed)?;
    }
    kill_point("before-finish");
    undo.finish().map_err(write_failed)?;
    kill_point("after-finish");
    mark_undone(repo, target, &undo_id).map_err(write_failed)?;
    kill_point("after-undone-by");
    journal::retain(repo, journal::now_secs());

    let mut text = describe(&plan, "undone");
    for n in plan.notes.iter().chain(target.notes.iter()) {
        let _ = writeln!(text, "not undone: {n}");
    }
    let _ = writeln!(
        text,
        "undo: {undo_id}; `stw redo` does not exist yet, the refs it replaced are held below refs/stw/op/{undo_id}/"
    );
    let mut r = report("done", Some(undo_id), &plan, text);
    r.writes = vec!["local-ref", "file"];
    r.next
        .push(("stw oplog operations".into(), "list the operations".into()));
    Ok(r)
}

/// Close an undo record as failed: nothing is changed in the repository.
fn close_failed(repo: &gix::Repository, u: &Record) -> Result<(), String> {
    let mut j = Journal::from_record(repo, u.clone());
    for r in &mut j.rec.refs {
        if r.state == STATE_PREPARED {
            r.state = STATE_FAILED.into();
        }
    }
    j.set_state(STATE_FAILED)
}

/// No ref of the interrupted undo stands at the value the undo wanted.
fn nothing_done(repo: &gix::Repository, u: &Record) -> bool {
    u.refs
        .iter()
        .all(|e| direct_value(repo, &e.name).is_ok_and(|now| now != e.after))
}

fn mark_undone(repo: &gix::Repository, target: &Record, undo_id: &str) -> Result<(), String> {
    let current = journal::load(repo, &target.id)?.unwrap_or_else(|| target.clone());
    if current.undone_by == undo_id {
        return Ok(());
    }
    Journal::from_record(repo, current).set_undone_by(undo_id)
}

fn report(outcome: &'static str, operation: Option<String>, plan: &Plan, text: String) -> Report {
    let mut fields = serde_json::Map::new();
    fields.insert("target".into(), json!(plan.target.id));
    fields.insert("target_command".into(), json!(plan.target.command));
    fields.insert(
        "refs".into(),
        Value::Array(
            plan.steps
                .iter()
                .map(|s| {
                    let (from, to) = if plan.resume.is_some() {
                        (&s.entry.before, &s.entry.after)
                    } else {
                        (&s.entry.after, &s.entry.before)
                    };
                    json!({"ref": s.entry.name, "from": from, "to": to,
                           "files": if matches!(s.kind, Kind::Reset(_)) {"moved"} else {"unchanged"},
                           "already": s.done})
                })
                .collect(),
        ),
    );
    let not_undone: Vec<&String> = plan.notes.iter().chain(plan.target.notes.iter()).collect();
    fields.insert("not_undone".into(), json!(not_undone));
    Report {
        outcome,
        writes: Vec::new(),
        operation,
        text,
        fields,
        next: Vec::new(),
    }
}

fn execute(
    args: &UndoArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> Result<Report, Refusal> {
    if let Some(dir) = &args.directory {
        std::env::set_current_dir(dir).map_err(|e| {
            let mut r = refuse("usage", format!("-C {}: {e}", dir.display()), "stw undo");
            r.exit = exit::USAGE;
            r
        })?;
    }
    let dir = match &args.repo {
        Some(name) => repository(args.root.as_deref(), name)?,
        None => match &args.root {
            Some(root) => root.clone(),
            None => std::env::current_dir().map_err(failed)?,
        },
    };
    let not_a_repo = || {
        let mut r = refuse(
            "not-a-repository",
            format!("no repository with a work tree at {}", dir.display()),
            "stw undo -C PATH",
        );
        r.exit = exit::USAGE;
        r
    };
    let found = crate::repo::discover::discover(&dir).ok_or_else(not_a_repo)?;
    let top = canon(found.workdir().ok_or_else(not_a_repo)?);
    let repo = crate::repo::open(&top)?;
    let _lock = lock(&repo)?;
    decide(&repo, &top, args)
}

/// The undo to do, after the lock was taken; called again after an interrupted undo was closed.
fn decide(repo: &gix::Repository, top: &Path, args: &UndoArgs) -> Result<Report, Refusal> {
    let (repo, top) = (repo, top.to_path_buf());
    let (records, damaged) = journal::list_checked(repo).map_err(failed)?;
    for d in &damaged {
        eprintln!("warning: a damaged journal record is skipped: {d}");
    }

    // an undo that was interrupted comes first
    let unfinished: Vec<&Record> = records
        .iter()
        .filter(|r| {
            r.is_undo()
                && (r.state == STATE_PREPARED
                    || (r.state == STATE_COMPLETED
                        && records
                            .iter()
                            .any(|t| t.id == r.undo_of && t.undone_by != r.id)))
                && (args.force || mine(r, &top))
        })
        .collect();
    let named = match &args.id {
        Some(typed) => Some(resolve(&records, typed)?),
        None => None,
    };
    if args.abort {
        if unfinished.is_empty() {
            return Err(refuse(
                "nothing-to-abort",
                "no interrupted undo of this worktree",
                "stw oplog operations",
            ));
        }
        let mut text = String::new();
        let mut closed_any = false;
        for u in &unfinished {
            // a finished undo that only lacks the mark on its operation is completed, not closed
            if u.state == STATE_COMPLETED {
                if let Some(t) = records.iter().find(|t| t.id == u.undo_of) {
                    mark_undone(repo, t, &u.id).map_err(failed)?;
                    let _ = writeln!(
                        text,
                        "the undo {} of {} was finished; its mark was missing and is set",
                        u.id, u.undo_of
                    );
                    continue;
                }
            }
            close_failed(repo, u).map_err(failed)?;
            closed_any = true;
            let _ = writeln!(
                text,
                "closed the interrupted undo {} of {}: the refs stay as they are, both values stay held",
                u.id, u.undo_of
            );
        }
        let target = records.iter().find(|t| t.id == unfinished[0].undo_of);
        let plan = Plan {
            target: target.cloned().unwrap_or_else(|| unfinished[0].clone()),
            steps: Vec::new(),
            resume: None,
            notes: Vec::new(),
        };
        let mut r = report("done", Some(unfinished[0].id.clone()), &plan, text);
        r.writes = vec!["file"];
        // only a closed undo leaves the operation to plan again; a completed mark leaves nothing to do
        if closed_any {
            r.next.push((
                format!("stw undo {}", unfinished[0].undo_of),
                "plan the undo again".into(),
            ));
        }
        return Ok(r);
    }
    if let Some(u) = unfinished.last() {
        let for_named = named.is_none_or(|n| n.id == u.undo_of || n.id == u.id);
        let target = records.iter().find(|t| t.id == u.undo_of).ok_or_else(|| {
            failed(format!(
                "the operation {} of the interrupted undo is gone",
                u.undo_of
            ))
        })?;
        // the record was finished, the mark on the operation is missing
        if u.state == STATE_COMPLETED {
            if !for_named {
                return Err(refuse(
                "unfinished-undo",
                format!("an undo of {} was interrupted; finish it first (or close it with `stw undo --abort`)", u.undo_of),
                "stw undo",
            ));
            }
            if args.dry_run {
                let plan = Plan {
                    target: target.clone(),
                    steps: Vec::new(),
                    resume: None,
                    notes: Vec::new(),
                };
                let text = format!(
                    "would finish the undo {} of {} (only its mark is missing)\n",
                    u.id, target.id
                );
                return Ok(report("planned", None, &plan, text));
            }
            mark_undone(repo, target, &u.id).map_err(failed)?;
            let plan = Plan {
                target: target.clone(),
                steps: Vec::new(),
                resume: None,
                notes: Vec::new(),
            };
            let text = format!(
                "finished the undo {} of {}: it was complete, its mark was missing\n",
                u.id, target.id
            );
            let mut r = report("done", Some(u.id.clone()), &plan, text);
            r.writes = vec!["file"];
            return Ok(r);
        }
        // a record with fewer entries than the operation completed was cut short: it is no basis for a resume
        let wanted = target
            .refs
            .iter()
            .filter(|e| e.state == STATE_COMPLETED)
            .count();
        let cut_short = u.refs.len() < wanted;
        let plan = if cut_short {
            Err(refuse(
                "cut-short",
                "the interrupted undo is incomplete",
                "stw undo",
            ))
        } else {
            plan_for(repo, target, &top, Some((*u).clone()))
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(r)
                if !args.dry_run
                    && (cut_short || (r.code == "moved-since" && nothing_done(repo, u))) =>
            {
                // nothing of it was done, or it cannot be done any more: it is closed, the others are free again
                close_failed(repo, u).map_err(failed)?;
                eprintln!(
                    "note: the interrupted undo {} of {} was closed as failed: {}",
                    u.id,
                    target.id,
                    if cut_short {
                        "its record was incomplete"
                    } else {
                        "a ref moved since and nothing of it was done"
                    }
                );
                return decide(repo, &top, args);
            }
            Err(r) => return Err(r),
        };
        if !for_named {
            return Err(refuse(
                "unfinished-undo",
                format!("an undo of {} was interrupted; finish it first (or close it with `stw undo --abort`)", u.undo_of),
                "stw undo",
            ));
        }

        let intro = format!(
            "an earlier undo of {} ({}) was interrupted; finishing it\n",
            target.id, u.id
        );
        if args.dry_run {
            let text = intro.replace("finishing it", "would finish it")
                + &describe(&plan, "would finish the undo of");
            return Ok(report("planned", None, &plan, text));
        }
        let mut r = execute_plan(repo, plan, &top)?;
        r.text = intro + &r.text;
        return Ok(r);
    }

    let target = match named {
        Some(t) => {
            if t.is_undo() {
                return Err(refuse(
                    "undo-of-undo",
                    format!("{} is an undo; `stw redo` is not built yet", t.id),
                    "stw oplog operations",
                ));
            }
            if !mine(t, &top) && !args.force {
                return Err(refuse(
                    "foreign-operation",
                    format!(
                        "{} was started in worktree {}; it is not yours to undo",
                        t.id,
                        if t.worktree.is_empty() {
                            "(unknown)"
                        } else {
                            &t.worktree
                        }
                    ),
                    "stw oplog operations",
                ));
            }
            if !t.undone_by.is_empty() {
                return Err(refuse(
                    "already-undone",
                    format!("{} was undone by {}", t.id, t.undone_by),
                    "stw oplog operations",
                ));
            }
            t
        }
        None => {
            let candidates: Vec<&Record> = records
                .iter()
                .filter(|r| !r.is_undo() && r.undone_by.is_empty() && r.state != STATE_FAILED)
                .collect();
            let own = candidates.iter().rev().copied().find(|r| {
                mine(r, &top) && effective(repo, r).map(|e| !e.is_empty()).unwrap_or(false)
            });
            // a damaged record may be a newer operation than the one found: not silently an older one
            if let Some(t) = own {
                let stamp = |id: &str| -> String {
                    id.rsplit_once('-')
                        .and_then(|(h, _)| h.rsplit_once('-'))
                        .map(|(_, s)| s.to_string())
                        .unwrap_or_default()
                };
                if let Some(d) = damaged.iter().find(|d| {
                    let id = d.split(':').next().unwrap_or("");
                    stamp(id) >= stamp(&t.id)
                }) {
                    return Err(refuse(
                        "damaged-record",
                        format!(
                            "a journal record that is not older than {} cannot be read ({d}); it may be the operation to undo",
                            t.id
                        ),
                        "stw oplog operations",
                    ));
                }
            }
            match own {
                Some(t) => t,
                None => {
                    let foreign = candidates.iter().any(|r| !mine(r, &top));
                    return Err(refuse(
                        "nothing-to-undo",
                        if foreign {
                            "no operation of this worktree to undo; the journal has operations of other worktrees"
                        } else {
                            "no operation to undo"
                        },
                        "stw oplog operations",
                    ));
                }
            }
        }
    };
    let plan = plan_for(repo, target, &top, None)?;
    if plan.nothing_left() {
        if !args.dry_run {
            // undone outside the journal (`sync restore`, by hand): the operation is not offered again
            mark_undone(repo, target, "outside").map_err(failed)?;
        }
        let text = format!(
            "{} ({}) needs no undo: every ref stands at its old value already\n",
            target.id, target.command
        );
        return Ok(report("unchanged", None, &plan, text));
    }
    if args.dry_run {
        let text = describe(&plan, "would undo");
        let mut r = report("planned", None, &plan, text);
        r.next
            .push((format!("stw undo {}", target.id), "do it".into()));
        return Ok(r);
    }
    execute_plan(repo, plan, &top)
}

pub(crate) fn run(
    args: UndoArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let json = args.json;
    match execute(&args, repository) {
        Ok(rep) => {
            if json {
                let mut doc = json!({
                    "schema_version": 2, "command": "undo", "outcome": rep.outcome, "writes": rep.writes,
                    "operation": rep.operation, "undo": null,
                    "next": rep.next.iter().map(|(c, w)| json!({"command": c, "why": w})).collect::<Vec<_>>(),
                });
                for (k, v) in rep.fields {
                    doc[k] = v;
                }
                print_json(&doc);
            } else {
                print!("{}", rep.text);
                if !rep.next.is_empty() {
                    println!("\nnext");
                    for (c, w) in &rep.next {
                        println!("  {c:<34} {w}");
                    }
                }
            }
            exit::OK
        }
        Err(r) => {
            if json {
                print_json(&json!({
                    "schema_version": 2, "command": "undo",
                    "outcome": "refused",
                    "writes": [], "operation": null, "undo": null,
                    "next": [{"command": r.next, "why": "see the error"}],
                    "error": {"code": r.code, "message": r.message, "next": r.next},
                }));
            } else {
                eprintln!("error: {}: {}\nnext:  {}", r.code, r.message, r.next);
            }
            r.exit
        }
    }
}

/// `stw oplog operations`: the journal, newest last. Read-only.
pub(crate) fn operations(
    json_out: bool,
    dir: &Path,
    limit: usize,
) -> Result<u8, crate::error::Error> {
    let found = crate::repo::discover::discover(dir)
        .ok_or_else(|| crate::error::Error::usage(format!("no repository at {}", dir.display())))?;
    let top = canon(found.workdir().unwrap_or_else(|| found.git_dir()));
    let repo = crate::repo::open(&top)?;
    let (records, damaged) =
        journal::list_checked(&repo).map_err(crate::error::Error::repository)?;
    for d in &damaged {
        eprintln!("warning: a damaged journal record is skipped: {d}");
    }
    let skip = records.len().saturating_sub(limit);
    let shown_records = &records[skip..];
    if json_out {
        let list: Vec<Value> = shown_records
            .iter()
            .map(|r| {
                json!({"id": r.id, "command": r.command, "started": r.started, "state": r.state,
                       "worktree": r.worktree, "yours": mine(r, &top), "undo_of": r.undo_of,
                       "undone_by": r.undone_by,
                       "refs": r.refs.iter().map(|e| json!({"ref": e.name, "before": e.before, "after": e.after,
                                                              "state": e.state, "files": if e.moved {"moved"} else {"untouched"}})).collect::<Vec<_>>(),
                       "notes": r.notes})
            })
            .collect();
        print_json(
            &json!({"schema_version": 2, "command": "oplog operations", "outcome": "shown",
                           "writes": [], "operation": null, "undo": null, "next": [],
                           "operations": list, "total": records.len()}),
        );
    } else if shown_records.is_empty() {
        println!("no operations in the journal");
    } else {
        for r in shown_records {
            let mark = if !r.undone_by.is_empty() {
                format!("undone by {}", r.undone_by)
            } else if r.is_undo() {
                format!("undo of {}", r.undo_of)
            } else {
                r.state.clone()
            };
            println!(
                "{}  {}  {}  {}{}",
                r.id,
                r.started,
                mark,
                r.refs.len(),
                if mine(r, &top) {
                    ""
                } else {
                    "  (other worktree)"
                }
            );
        }
    }
    Ok(exit::OK)
}
