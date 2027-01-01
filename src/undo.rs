//! `stw undo [ID]`: take back one operation of the common journal (`crate::journal`). Design: `spikes/stw/cli/README.md`,
//! section 6 (D-20261214-08). Covered: `sync`, `tidy`, `absorb`, `restack`, `commit`, `amend`, `change absorb`, `change save`
//! (the commands that write the journal; the two before the last move the HEAD of a change worktree, the last the saved
//! head of a change, see `crate::change::stand`).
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
//!   `moved-since`). Both values stay held under `refs/stw/op/` (the HEAD of a
//!   change worktree: `refs/stw/op-head/`), so nothing is lost.
//! - Not undone, and said so: the `notes` of the operation (a removed worktree and its ignored files, a push).
//! - `stw redo [ID]` is the undo of an `undo` record with the compare-and-swap reversed: every ref must still stand at
//!   the value the undo wrote, and it goes back to the value the operation wrote. It is a record of its own (`command`
//!   `redo`, `undo_of` = the undo) and is interrupted, finished and aborted like an undo. Without an ID it redoes the
//!   newest undo of this worktree that was not redone. A redone undo is marked (`undone_by` of the undo); the operation
//!   counts as undone only while the undo that marks it is not redone, so `stw undo` offers it again. Undo and redo
//!   share one lock; an interrupted undo or redo is finished by its own command first.
mod operations;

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
    self, kill_point, Journal, Record, RefChange, RefKind, STATE_COMPLETED, STATE_FAILED,
    STATE_PREPARED,
};
use crate::output::{p2s, print_json, short};
use crate::repo::worktrees;
use crate::status;

/// Which of the two commands runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Cmd {
    Undo,
    Redo,
}

impl Cmd {
    fn name(self) -> &'static str {
        match self {
            Cmd::Undo => "undo",
            Cmd::Redo => "redo",
        }
    }

    fn other(self) -> Cmd {
        match self {
            Cmd::Undo => Cmd::Redo,
            Cmd::Redo => Cmd::Undo,
        }
    }

    fn past(self) -> &'static str {
        match self {
            Cmd::Undo => "undone",
            Cmd::Redo => "redone",
        }
    }

    /// `stw undo` / `stw redo`, the start of a next command.
    fn line(self) -> String {
        format!("stw {}", self.name())
    }
}

pub(crate) const HELP: &str = "\
Changes the repository: takes back an operation of `sync`, `tidy` or `restack`, and a `commit`, `amend`,
`change absorb`, `change save`, `change rebase`, `change restack` or `change resolve --done` (the journal in <git dir>/stw/journal, 30 days and at least 50
operations are kept). Without an ID it undoes the newest operation of this
worktree that is not undone, and says which. With an ID it undoes that one, also an older one, as long as every
ref of it is still where the operation left it. `--dry-run` shows what would happen and writes nothing.

In the worktree of a change an unsaved commit or absorb moves only the detached HEAD back; index and files stay. A saved
stand comes back as a new commit, saved as the next patch set, and HEAD and files move with it: a vote stays with the old
head. It is refused when the change is landed or published (a reword is taken back also then), a review is open, or files are changed without autostash (a stand with the
same files, as a reword leaves it, keeps changed and staged files). Another worktree is refused with
`foreign-operation` also with `--force`.

A ref that moved since normally stops undo with `moved-since` before any write. When restack changed only the
parent link, undo keeps later facts such as labels if the record only grew and the link, base and saved head
did not change. Redo still requires the record the undo left behind. An
operation of another worktree is refused with `foreign-operation`; `--force` overrides only that. A branch that is
checked out in another worktree is refused with `checked-out-elsewhere`; `--force` does not override it. Only the ref
moves back, unless the operation moved index and files (`sync`): then `git reset --keep` runs in that worktree and a
changed tracked file stops the undo with `dirty-worktree` unless autostash is enabled. An untracked or ignored file that stands where the undo puts a
file refuses with `file-in-the-way`. A staged change that `change absorb` left over does not matter.

Use `--autostash` to carry staged and unstaged edits across each worktree move, or set rebase.autoStash.
`--no-autostash` requires clean tracked files. Move untracked files in the way aside. If edits conflict,
run the printed command from the repository to recover both layers in a new worktree at the original head.

Not undone, and named in the output: removed worktrees and their ignored files (`tidy`), anything on a remote. A kill
during an undo leaves a record that the next `stw undo` finishes; both values stay held below refs/stw/op/ (for the HEAD
of a change worktree: refs/stw/op-head/). An interrupted undo that can no longer be finished because a ref moved is
closed as failed when nothing of it was done; `--abort` closes it in any case and changes no ref; when every ref stands
at its value already, `--abort` completes the undo instead (then `stw redo` works). For a saved stand of a change,
`--abort` finishes the run once the saved head moved. A damaged journal record is named and skipped. `stw redo` puts an
undone operation back.

Exit codes:
  0  done, also when there was nothing to do; a --dry-run that would go through
  1  a started operation or required read failed; the output names a code and next command
  2  a usage error or precondition was refused before writing

--json prints one JSON object with \"schema_version\", \"command\", \"outcome\", \"writes\" and \"next\".";

#[derive(Args)]
pub(crate) struct UndoArgs {
    /// Operation id (a unique prefix of at least 4 characters is enough) [default: the newest of this worktree]
    pub id: Option<String>,
    #[command(flatten)]
    pub autostash: crate::change::autostash::Options,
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

pub(crate) const REDO_HELP: &str = "\
Changes the repository: puts an undone operation back (`stw redo`), the undo of an `stw undo`. Without an ID it redoes
the newest undo of this worktree that was not redone, and says which. With an ID it redoes that undo (the ID of the
undo, as printed by `stw undo` and listed by `stw oplog operations`). Afterwards `stw undo` offers the operation again.
`--dry-run` shows what would happen and writes nothing.

A ref that moved since the undo (a new commit, another operation) is refused with `moved-since` and nothing is
written; a redo never overwrites. An undo of another worktree is refused with `foreign-operation`; `--force` overrides
only that. A branch that is checked out in another worktree is refused with `checked-out-elsewhere`; `--force` does not
override it. A new operation of `stw` after the undo (`sync`, `tidy`, `restack` that moved a ref, or a `commit`,
`amend` or `change absorb` in the same worktree) is refused as
`moved-since`, with or without an ID. Other refusals: `nothing-to-redo` (no undo to redo), `already-redone`, `not-an-undo`
(the ID names an operation or a redo), `values-gone` (the commits of the operation are no longer in the repository),
`file-in-the-way` (an untracked or ignored file stands where `sync` put a file), `unfinished-undo` (an interrupted undo
is finished by `stw undo` first), `unfinished-redo` (an interrupted redo is finished by `stw redo` first). Only the ref moves, unless the operation moved index and files
(`sync`): then `git reset --keep` runs in that worktree and a changed tracked file refuses with `dirty-worktree`. The
operations are the ones `stw undo` covers: `sync`, `tidy`, `restack`, `commit`, `amend`, `change absorb`,
`change save`, `change rebase`, `change restack` and `change resolve` (including automatic rerere).

A kill during a redo leaves a record that the next `stw redo` finishes; both values stay held below refs/stw/op/ (for the
HEAD of a change worktree: refs/stw/op-head/). A redo that can no longer be finished because a ref moved is closed as
failed when nothing of it was done; `--abort` closes it in any case and changes no ref; when every ref stands at its
value already, `--abort` completes the redo instead (a saved stand: once the saved head moved). The journal keeps the
undo and its operation as long as the undo is kept (30 days and at least 50 operations).

Exit codes:
  0  done, also when there was nothing to do; a --dry-run that would go through
  1  a started operation or required read failed; the output names a code and next command
  2  a usage error or precondition was refused before writing

--json prints one JSON object with \"schema_version\", \"command\", \"outcome\", \"writes\" and \"next\".";

#[derive(Args)]
pub(crate) struct RedoArgs {
    /// Id of the undo to redo (a unique prefix of at least 4 characters is enough) [default: the newest undo of this worktree that was not redone]
    pub id: Option<String>,
    /// Show what would happen and write nothing
    #[arg(long)]
    pub dry_run: bool,
    /// Close an interrupted redo as failed: refs stay as they are, both values stay held, `stw redo` plans again
    #[arg(long, conflicts_with_all = ["id", "dry_run"])]
    pub abort: bool,
    /// Also redo an undo of another worktree (no other refusal is overridden)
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

impl From<RedoArgs> for UndoArgs {
    fn from(a: RedoArgs) -> UndoArgs {
        UndoArgs {
            id: a.id,
            autostash: Default::default(),
            dry_run: a.dry_run,
            abort: a.abort,
            force: a.force,
            json: a.json,
            directory: a.directory,
            repo: a.repo,
            root: a.root,
        }
    }
}

type Refusal = crate::error::Refusal<Report, ()>;

fn refuse(code: &'static str, message: impl Into<String>, next: impl Into<String>) -> Refusal {
    Refusal {
        partial: None,
        code,
        message: message.into(),
        next: next.into(),
        exit: if matches!(code, "signing-failed" | "damaged-record") {
            exit::FAILED
        } else {
            exit::USAGE
        },
        ..Default::default()
    }
}

impl From<crate::error::Error> for Refusal {
    fn from(e: crate::error::Error) -> Refusal {
        let mut r = refuse("failed", e.to_string(), "stw oplog operations");
        r.exit = e.exit_code();
        if e.kind() == crate::error::Kind::Usage {
            r.code = "usage";
        }
        r
    }
}

fn failed(what: impl std::fmt::Display) -> Refusal {
    Refusal {
        exit: exit::FAILED,
        ..refuse("failed", what.to_string(), "stw oplog operations")
    }
}

/// How one ref goes back.
#[derive(Clone)]
enum Kind {
    /// A saved stand of a change comes back, with HEAD and files of its worktree.
    Stand(std::rc::Rc<crate::change::StandReturn>),
    /// The ref only (index and files stay).
    RefOnly,
    /// `git reset --keep` in this worktree.
    Reset(PathBuf),
}

struct Step {
    /// The entry of the operation that is undone.
    entry: RefChange,
    merged_record: Option<Vec<u8>>,
    current: Option<String>,
    kind: Kind,
    /// Resume: the ref stands at the old value already.
    done: bool,
    /// The new commit of a saved stand, once the record of this run names it.
    made: Option<String>,
    /// Resume: why this ref is left where it is, although not at the old value.
    left: Option<&'static str>,
}

struct Plan {
    cmd: Cmd,
    target: Record,
    /// The operation that goes back or comes again: the target of an undo, the operation behind the undo of a redo.
    subject: Record,
    steps: Vec<Step>,
    parents: std::collections::BTreeMap<String, String>,
    carry: Vec<crate::change::autostash::UndoMove>,
    /// The `undo` record that was interrupted and is finished now.
    resume: Option<Record>,
    notes: Vec<String>,
    /// The locks of the changes whose worktree HEAD moves, held until the plan is done.
    stands: Vec<(String, crate::change::HeadStand)>,
    /// The locks of the changes whose record a run moves back.
    _metas: Vec<crate::change::ChangeLock>,
}

mod report;

pub(crate) struct Report {
    outcome: &'static str,
    writes: Vec<&'static str>,
    operation: Option<String>,
    text: String,
    fields: serde_json::Map<String, Value>,
    target: String,
    target_command: String,
    refs: Vec<stw_model::return_report::ReturnedRef>,
    changes: Vec<stw_model::WrittenChange>,
    not_undone: Vec<String>,
    published_differs: Option<String>,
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

/// The value of the ref of an entry: the `HEAD` of a run is the one of the worktree that the entry names.
fn value_of(repo: &gix::Repository, e: &RefChange) -> Result<Option<String>, Refusal> {
    if e.kind == Some(RefKind::Head) {
        let there = crate::repo::open(Path::new(&e.worktree)).map_err(failed)?;
        return direct_value(&there, &e.name);
    }
    direct_value(repo, &e.name)
}

/// Did the ref transaction of the run of `rec` happen?
fn run_written(repo: &gix::Repository, rec: &Record) -> bool {
    rec.refs.iter().filter(|e| e.in_transaction()).any(|e| {
        e.state == STATE_COMPLETED
            || e.state == STATE_PREPARED
                && e.after != e.before
                && value_of(repo, e).is_ok_and(|now| now == e.after)
    })
}

/// Is `path` the root of a worktree of this repository? A record is data: it must not make `stw` move the `HEAD` and
/// files of another repository.
fn own_worktree(repo: &gix::Repository, path: &Path) -> bool {
    let real = |p: &Path| p.canonicalize().ok();
    crate::repo::open(path).is_ok_and(|there| {
        real(there.common_dir()) == real(repo.common_dir())
            && there.workdir().and_then(real) == real(path)
    })
}

/// A run moves the worktrees that its records name, the interrupted one too: each of them must be one of this
/// repository. Returns those that are gone, which a rerun whose refs are written may pass over.
fn run_worktrees<'a>(
    repo: &gix::Repository,
    target: &'a Record,
    resume: Option<&'a Record>,
    written: bool,
) -> Result<Vec<&'a str>, Refusal> {
    let mut gone = Vec::new();
    for rec in std::iter::once(target).chain(resume) {
        for e in rec.refs.iter().filter(|e| !e.worktree.is_empty()) {
            let path = Path::new(&e.worktree);
            if own_worktree(repo, path) {
                continue;
            }
            if written && !path.exists() {
                gone.push(e.worktree.as_str());
                continue;
            }
            return Err(refuse(
                "foreign-worktree",
                format!(
                    "{} names {}, which is no worktree of this repository; nothing was written",
                    rec.id, e.worktree
                ),
                "git worktree list",
            ));
        }
    }
    Ok(gone)
}

/// The entries of an interrupted undo or redo of a run are entries of its target, the other way round.
fn answers(repo: &gix::Repository, target: &Record, resume: &Record) -> bool {
    // a saved stand comes back as a new commit each time: its content says which value it is
    let content = |v: &Option<String>| {
        let id = journal::parse_oid(v.as_deref()?).ok()?;
        Some(repo.find_commit(id).ok()?.tree_id().ok()?.detach())
    };
    resume.is_run() == target.is_run()
        && resume.refs.iter().all(|u| {
            target.refs.iter().any(|t| {
                let same = |a: &Option<String>, b: &Option<String>| {
                    if u.kind == Some(RefKind::Stand) {
                        content(a).is_some() && content(a) == content(b)
                    } else {
                        a == b
                    }
                };
                u.name == t.name
                    && u.kind == t.kind
                    && (!matches!(u.kind, Some(RefKind::Head | RefKind::Stand))
                        || u.worktree == t.worktree)
                    && ((same(&u.before, &t.after) || same(&u.before, &t.before))
                        && same(&u.after, &t.before)
                        || (target.command == "restack"
                            && u.kind == Some(RefKind::Meta)
                            && restored_link(repo, t, u).is_some()))
            })
        })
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
    // one transaction wrote the refs of a run: when one of them shows it, all were written, and one that moved
    // further since is not left out silently but refuses the whole run
    let written = rec.is_run() && run_written(repo, rec);
    for e in &rec.refs {
        match e.state.as_str() {
            STATE_COMPLETED => out.push(e.clone()),
            STATE_PREPARED if written && e.in_transaction() => out.push(e.clone()),
            STATE_PREPARED => {
                let now = value_of(repo, e)?;
                let moved = if rec.is_run() && !e.in_transaction() {
                    now != e.before
                } else {
                    now == e.after && now != e.before
                };
                if moved {
                    out.push(e.clone());
                }
            }
            _ => {}
        }
    }
    Ok(out)
}

pub(crate) struct Lock(#[allow(dead_code)] std::fs::File);

/// Outside a Change, only the journal lock protects parked edits until
/// undo has either restored them or handed their pin to the caller.
pub(crate) fn lock_for_pin_drop(repo: &gix::Repository) -> Result<Lock, (&'static str, String)> {
    lock(repo, Cmd::Undo).map_err(|e| (e.code, e.message))
}

fn lock(repo: &gix::Repository, cmd: Cmd) -> Result<Lock, Refusal> {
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
            "another stw undo or stw redo is running in this repository",
            cmd.line(),
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(failed(e)),
    }
}

fn mine(rec: &Record, my: &Path) -> bool {
    same_dir(&rec.worktree, my)
}

/// A move of the HEAD of another worktree than `at`: it touches no branch and no HEAD of `at`, so it stops neither an
/// undo nor a redo there.
fn other_head(rec: &Record, at: &Path) -> bool {
    (rec.is_head() || rec.is_stand()) && !mine(rec, at)
}

/// A move of HEAD that is older than a save of this worktree is part of that saved stand: it is taken back with the
/// save, not on its own.
fn sealed(records: &[Record], rec: &Record, at: &Path) -> bool {
    let saved_here = |s: &Record| {
        (s.is_stand() && mine(s, at))
            || s.refs.iter().any(|e| {
                matches!(e.kind, Some(RefKind::Head | RefKind::Stand)) && same_dir(&e.worktree, at)
            })
    };
    rec.is_head()
        && records.iter().any(|s| {
            !s.is_undo()
                && s.state == STATE_COMPLETED
                && saved_here(s)
                && (s.started_us, &s.id) > (rec.started_us, &rec.id)
        })
}

/// `rec` is undone: an undo marks it (`undone_by`) and that undo was not redone since (a redone undo leaves the
/// operation as it was, so it can be undone again). The mark `outside` and a mark whose undo is gone count as undone.
pub(crate) fn is_undone(records: &[Record], rec: &Record) -> bool {
    if rec.undone_by.is_empty() {
        return false;
    }
    match records.iter().find(|u| u.id == rec.undone_by) {
        Some(u) => u.undone_by.is_empty(),
        None => true,
    }
}

/// A single saved stand can grow into a run when undo reconnects its
/// children. The original owner check follows undo and redo records too.
fn original_stand<'a>(records: &'a [Record], mut op: &'a Record) -> Option<&'a str> {
    for _ in 0..=records.len() {
        if op.is_stand() {
            return op
                .refs
                .iter()
                .find_map(|e| crate::change::stand_change(&e.name));
        }
        if !op.is_undo() {
            return None;
        }
        op = records.iter().find(|r| r.id == op.undo_of)?;
    }
    None
}

/// The operation that `target` takes back (an undo: the target itself) or puts back (a redo: the operation of the undo).
fn subject_of<'a>(records: &'a [Record], cmd: Cmd, target: &'a Record) -> &'a Record {
    match cmd {
        Cmd::Undo => target,
        Cmd::Redo => records
            .iter()
            .find(|o| o.id == target.undo_of)
            .unwrap_or(target),
    }
}

/// The command of the operation behind `target`: the target itself for an undo, the operation of the undo for a redo.
fn base_command_of(records: &[Record], cmd: Cmd, target: &Record) -> Result<String, Refusal> {
    match cmd {
        Cmd::Undo => Ok(target.command.clone()),
        Cmd::Redo => records
            .iter()
            .find(|o| o.id == target.undo_of)
            .map(|o| o.command.clone())
            .ok_or_else(|| {
                failed(format!(
                    "the operation {} of the undo {} is gone from the journal",
                    target.undo_of, target.id
                ))
            }),
    }
}

/// Keep the reconstructed record only when it hashes to the exact destination of the interrupted undo.
fn restored_link(repo: &gix::Repository, target: &RefChange, undo: &RefChange) -> Option<Vec<u8>> {
    let bytes = restore_link(
        repo,
        target.before.as_deref()?,
        target.after.as_deref()?,
        undo.before.as_deref()?,
    )?;
    let oid = gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &bytes).ok()?;
    (oid.to_string() == *undo.after.as_ref()?).then_some(bytes)
}

/// A record-only restack appended one follows fact. Keep later facts when
/// undoing that edit, but refuse a different link or a rewritten history.
fn restore_link(
    repo: &gix::Repository,
    before: &str,
    after: &str,
    current: &str,
) -> Option<Vec<u8>> {
    let read = |hex: &str| -> Option<serde_json::Value> {
        let blob = repo.find_blob(journal::parse_oid(hex).ok()?).ok()?;
        serde_json::from_slice(&blob.data).ok()
    };
    let mut old = read(before)?;
    let mut new = read(after)?;
    let mut live = read(current)?;
    let old_facts = old["facts"].take();
    let new_facts = new["facts"].take();
    let live_facts = live["facts"].take();
    if old != new || new != live {
        return None;
    }
    let previous = old_facts.as_array()?;
    let changed = new_facts.as_array()?;
    let added = changed.strip_prefix(previous.as_slice())?;
    if added.len() != 1 || added[0]["k"] != "follows" {
        return None;
    }
    let later = live_facts.as_array()?.strip_prefix(changed.as_slice())?;
    if later
        .iter()
        .any(|fact| matches!(fact["k"].as_str(), Some("follows" | "base" | "edge")))
    {
        return None;
    }
    live["facts"] = old_facts;
    live["facts"].as_array_mut()?.extend_from_slice(later);
    let mut bytes = serde_json::to_vec_pretty(&live).ok()?;
    bytes.push(b'\n');
    Some(bytes)
}

/// What an undo of `target` would do; refusals come from here, before anything is written.
fn plan_for(
    repo: &gix::Repository,
    records: &[Record],
    cmd: Cmd,
    target: &Record,
    my: &Path,
    resume: Option<Record>,
    autostash: bool,
) -> Result<Plan, Refusal> {
    let mut carry = Vec::new();
    let base_command = base_command_of(records, cmd, target)?;
    let subject = subject_of(records, cmd, target);
    let owner = original_stand(records, target);
    let mut expanded = target.clone();
    let mut parents = std::collections::BTreeMap::new();
    if (target.is_run() || target.is_stand())
        && target
            .refs
            .iter()
            .any(|e| crate::change::stand_change(&e.name).is_some())
    {
        if target.is_stand() && !mine(target, my) {
            return Err(refuse(
                "foreign-operation",
                "undo in the change worktree",
                cmd.line(),
            ));
        }
        parents = crate::change::stack_returns(my, &mut expanded, resume.as_ref())
            .map_err(|(code, message, next)| refuse(code, message, next))?;
        if expanded.refs.len() > target.refs.len() {
            for entry in &mut expanded.refs {
                entry.kind.get_or_insert(RefKind::Stand);
            }
        }
    }
    let target = &expanded;
    // a run moves the worktrees that it names; whose run it is was checked with the record
    let run = target.is_run();
    // the refs of an interrupted rerun moved already: only the worktrees are left to follow
    let written = run && resume.as_ref().is_some_and(|u| run_written(repo, u));
    let mut gone: Vec<String> = Vec::new();
    if run || resume.as_ref().is_some_and(Record::is_run) {
        for rec in std::iter::once(target).chain(&resume) {
            journal::check_objects(repo, &rec.refs).map_err(|e| {
                refuse(
                    "damaged-record",
                    format!("{}: {e}; nothing was written", rec.id),
                    "stw oplog operations",
                )
            })?;
        }
        gone = run_worktrees(repo, target, resume.as_ref(), written)?
            .into_iter()
            .map(String::from)
            .collect();
        if let Some(u) = resume.as_ref().filter(|u| !answers(repo, target, u)) {
            return Err(refuse(
                "damaged-record",
                format!(
                    "{} does not answer {}; nothing was written",
                    u.id, target.id
                ),
                "stw oplog operations",
            ));
        }
    }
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
            if cmd == Cmd::Undo {
                "nothing-to-undo"
            } else {
                "nothing-to-redo"
            },
            format!("{} changed no ref", subject.id),
            "stw oplog operations",
        ));
    }
    // a HEAD belongs to one worktree: no `--force` moves another one's
    // A detached submodule has no Change lock. Keep the saved-stand
    // checks for linked Change worktrees and the ref comparison for both.
    let detached_pull = base_command == "pull" && repo.git_dir() == repo.common_dir();
    let stand = match entries.iter().find(|e| !run && e.name == "HEAD") {
        Some(e) if !same_dir(&e.worktree, my) => {
            return Err(refuse(
                "foreign-operation",
                format!(
                    "{} moved the HEAD of {}; run the {} there",
                    subject.id,
                    e.worktree,
                    cmd.name()
                ),
                format!("{} -C {} {}", cmd.line(), e.worktree, target.id),
            ))
        }
        Some(_) if detached_pull => None,
        Some(_) => Some(
            crate::change::head_stand(my)
                .map_err(|(code, message, next)| refuse(code, message, next))?,
        ),
        None => None,
    };
    let mut stands: Vec<(String, crate::change::HeadStand)> =
        stand.into_iter().map(|s| (String::new(), s)).collect();
    let mut metas = Vec::new();
    for e in &entries {
        match e.kind {
            Some(RefKind::Head) if detached_pull || gone.contains(&e.worktree) => {}
            Some(RefKind::Head) => {
                let held = crate::change::head_stand(Path::new(&e.worktree))
                    .map_err(|(code, message, next)| refuse(code, message, next))?;
                stands.push((e.worktree.clone(), held));
            }
            Some(RefKind::Meta) => {
                let cid = crate::change::meta_change(&e.name).unwrap_or_default();
                metas.push(
                    crate::change::lock_change(my, cid)
                        .map_err(|(code, message, next)| refuse(code, message, next))?,
                );
            }
            _ => {}
        }
    }
    // a saved stand belongs to the worktree of its change too
    if let Some(e) = entries.iter().find(|e| {
        !run && crate::change::stand_change(&e.name).is_some() && !same_dir(&e.worktree, my)
    }) {
        return Err(refuse(
            "foreign-operation",
            format!(
                "{} saved the change of {}; run the {} there",
                subject.id,
                e.worktree,
                cmd.name()
            ),
            format!("{} -C {} {}", cmd.line(), e.worktree, target.id),
        ));
    }
    let scan = worktrees::scan(repo).map_err(failed)?;
    let mut steps = Vec::new();
    let mut notes = Vec::new();
    for mut e in entries {
        // `e` is oriented as the operation: before -> after. In an interrupted undo it is oriented as the undo.
        let (was, now_wanted) = match &resume {
            Some(_) => (e.before.clone(), e.after.clone()),
            None => (e.after.clone(), e.before.clone()),
        };
        let lost = gone.contains(&e.worktree);
        let current = if lost && e.kind == Some(RefKind::Head) {
            None
        } else {
            value_of(repo, &e)?
        };
        let mut done = false;
        // What the rerun wrote already stays, also when it moved on since; so does what has no worktree left. A saved
        // stand whose head is where the rerun put it still has its worktree to follow.
        let is_stand = e.kind == Some(RefKind::Stand);
        let left = written
            && (e.in_transaction() && !(is_stand && !lost && current == now_wanted)
                || lost
                || current != was && current != now_wanted);
        if left {
            // without its worktree an entry is not done, also when its ref is where the rerun put it
            let why = if lost {
                Some("its worktree is gone")
            } else {
                (current != now_wanted).then_some("moved on")
            };
            if let Some(why) = why {
                notes.push(format!("{} is left as it is: {why}", shown(&e.name)));
            }
            steps.push(Step {
                left: why,
                entry: e,
                merged_record: None,
                current,
                kind: Kind::RefOnly,
                done: true,
                made: None,
            });
            continue;
        }
        if crate::change::stand_change(&e.name).is_some() {
            let parse = |v: &Option<String>| v.as_deref().and_then(|x| journal::parse_oid(x).ok());
            // the content that comes back: the old value of the operation behind this run, also when it is resumed
            let wanted = target
                .refs
                .iter()
                .find(|t| t.name == e.name)
                .and_then(|t| parse(&t.before));
            let chosen = resume.is_some().then(|| parse(&now_wanted)).flatten();
            let (Some(was), Some(wanted)) = (parse(&was), wanted) else {
                return Err(failed(format!("{} has an incomplete entry", subject.id)));
            };
            let there = if run { Path::new(&e.worktree) } else { my };
            let back = crate::change::stand_return(
                there,
                &e.name,
                was,
                wanted,
                chosen,
                !run || owner == crate::change::stand_change(&e.name),
            )
            .map_err(|(code, message, next)| refuse(code, message, next))?;
            // an interrupted run is done when both moved; else it goes on with the commit it chose
            done = chosen.is_some_and(|c| back.from == c && back.head == c);
            steps.push(Step {
                entry: e,
                merged_record: None,
                current,
                kind: Kind::Stand(std::rc::Rc::new(back)),
                done,
                made: None,
                left: None,
            });
            continue;
        }
        let mut merged_record = None;
        if current != was
            && current != now_wanted
            && resume.is_none()
            && target.command == "restack"
            && e.kind == Some(RefKind::Meta)
        {
            if let (Some(before), Some(after), Some(live)) = (&now_wanted, &was, &current) {
                if let Some(bytes) = restore_link(repo, before, after, live) {
                    let oid =
                        gix::objs::compute_hash(repo.object_hash(), gix::objs::Kind::Blob, &bytes)
                            .map_err(failed)?;
                    e.before = Some(oid.to_string());
                    e.after = current.clone();
                    merged_record = Some(bytes);
                }
            }
        }
        if current != was && merged_record.is_none() {
            if current == now_wanted {
                done = true;
            } else {
                return Err(refuse(
                    "moved-since",
                    format!(
                        "{} is at {} now; {} left it at {}; nothing was written",
                        shown(&e.name),
                        val(&current),
                        if cmd == Cmd::Redo {
                            format!("the undo of {} ({})", subject.id, subject.command)
                        } else {
                            subject.command.clone()
                        },
                        val(&was)
                    ),
                    "stw oplog operations",
                ));
            }
        }
        let held = stands
            .iter()
            .find(|(worktree, _)| !run || *worktree == e.worktree)
            .map(|(_, s)| s);
        if let (Some(stand), Cmd::Undo, false, Some(was)) = (held, cmd, done, &was) {
            if e.name == "HEAD" && stand.is_saved(was) {
                return Err(refuse(
                    "saved-since",
                    format!(
                        "{} is a saved stand of change {}: an undo would drop it; commit the correction on top, then save",
                        short(was),
                        stand.cid
                    ),
                    format!("stw change show {}", stand.cid),
                ));
            }
        }
        // A native Record that reached its Stream must not be removed from its Task by undo.
        if cmd == Cmd::Undo && !done && e.name == "HEAD" && target.command == "commit" {
            let top = Path::new(&e.worktree);
            let there = crate::repo::open(top).map_err(failed)?;
            if there.git_dir().join("stw-task-binding").exists() {
                let id = crate::task_storage::store::commit::binding(&there).map_err(failed)?;
                let head = was
                    .as_deref()
                    .ok_or_else(|| failed("missing Record HEAD"))?;
                let head = journal::parse_oid(head).map_err(failed)?;
                let active = crate::task_storage::store::commit::active(&there, top, &id, head)
                    .map_err(failed)?;
                active.require_replacement(&there, head).map_err(|error| {
                    refuse(
                        "task-required",
                        format!("cannot undo Record {head}: {error}; nothing was written"),
                        "stw status",
                    )
                })?;
            }
        }
        let mut kind = Kind::RefOnly;
        if !done {
            if e.kind == Some(RefKind::Head) {
                kind = Kind::Reset(PathBuf::from(&e.worktree));
            } else if let Some(branch) = e.name.strip_prefix("refs/heads/") {
                if let Some(dir) = scan.branch_dir(branch) {
                    let moved_here = e.moved && same_dir(&e.worktree, dir);
                    // `absorb` moves the ref only and leaves index and files as they are. Any other operation
                    // changed what the branch is: a worktree that has it checked out since then follows the ref
                    // (else the change stays staged there)
                    let follows_here = !e.moved && base_command != "absorb" && canon(dir) == my;
                    if (moved_here || follows_here) && now_wanted.is_some() {
                        kind = Kind::Reset(dir.clone());
                    } else if !e.moved && base_command == "absorb" && canon(dir) == my {
                        // index and files were not touched by the operation: the ref moves, they stay
                    } else {
                        return Err(refuse(
                            "checked-out-elsewhere",
                            format!(
                                "{} is checked out in {}; the {} does not move a branch under another worktree",
                                shown(&e.name),
                                worktrees::show(dir),
                                cmd.name()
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
                // The prepared journal pins only the old value. Git may have pruned the
                // merged destination before the interrupted undo could move its first ref.
                let missing = !repo.has_object(id);
                if missing
                    && resume.is_some()
                    && target.command == "restack"
                    && e.kind == Some(RefKind::Meta)
                {
                    merged_record = target
                        .refs
                        .iter()
                        .find(|t| t.name == e.name && t.kind == e.kind)
                        .and_then(|t| restored_link(repo, t, &e));
                }
                if missing && merged_record.is_none() {
                    return Err(refuse(
                        if cmd == Cmd::Undo {
                            "missing-object"
                        } else {
                            "values-gone"
                        },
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
            merged_record,
            current,
            kind,
            done,
            made: None,
            left: None,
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
                    subject.id
                ),
                "stw oplog operations",
            ));
        }
    }
    if resume.is_none() && all_at_old {
        // every ref stands at the old value: the operation was undone by hand or by another tool
        return Ok(Plan {
            cmd,
            target: target.clone(),
            subject: subject.clone(),
            steps,
            parents,
            carry,
            resume,
            notes,
            stands,
            _metas: metas,
        });
    }
    // Validate all moving worktrees before parking edits or writing the journal.
    for s in &steps {
        let moving = match &s.kind {
            Kind::Reset(dir) => {
                let to = match &resume {
                    Some(_) => &s.entry.after,
                    None => &s.entry.before,
                };
                Some((dir.clone(), s.current.clone(), to.clone()))
            }
            // also an interrupted run moves the worktree only when nothing is in the way
            Kind::Stand(back) => {
                let to = match &resume {
                    Some(_) => s.entry.after.clone(),
                    None => Some(back.wanted.to_string()),
                };
                let head = Some(back.head.to_string());
                (head != to && !back.same_files()).then(|| (back.worktree.clone(), head, to))
            }
            Kind::RefOnly => None,
        };
        if let (Some((dir, from, to)), false) = (&moving, s.done) {
            let r = crate::repo::open(dir).map_err(failed)?;
            if let Some(op) = status::operation(&r) {
                return Err(refuse(
                    "operation-in-progress",
                    format!("a {op} is in progress in {}", worktrees::show(dir)),
                    "stw status",
                ));
            }
            let ch = status::changes_opts(&r, false, true).map_err(failed)?;
            let carry_edits = autostash && from.is_some() && to.is_some() && from != to;
            if (ch.dirty_paths > 0 && !carry_edits) || ch.conflicts > 0 {
                // a run stopped while git moved the files leaves a part of them changed; no way out may discard
                let way = match &resume {
                    Some(_) => {
                        "the stopped run may have left them so: `git stash push -m <label>` there with a unique label; \
                         use `git stash list --format='%H %gs'` to find its ID, then \
                         `git stash apply <stash-id>` brings those changes back"
                    }
                    None => "commit or stash them",
                };
                return Err(refuse(
                    "dirty-worktree",
                    format!(
                        "{} tracked file(s) in {} are changed and the {} moves the branch and its files there; {way}, then run the same command again",
                        ch.dirty_paths + ch.conflicts,
                        worktrees::show(dir),
                        cmd.name(),
                    ),
                    "stw status",
                ));
            }
            let blocked =
                files_in_the_way(repo, dir, from.as_deref(), to.as_deref()).map_err(failed)?;
            if !blocked.is_empty() {
                // A staged addition can occupy a path absent from HEAD.
                // Moving that file alone would leave an incomplete stash.
                if carry_edits {
                    let index = r.index_or_empty().map_err(failed)?;
                    if let Some(path) = blocked.iter().find(|p| {
                        index
                            .entries()
                            .iter()
                            .any(|e| e.path(&index) == p.as_bytes())
                    }) {
                        return Err(refuse(
                            "file-in-the-way",
                            format!("{}: the undo would overwrite the staged file {path}; unstage it, move it aside, then run the same command again", worktrees::show(dir)),
                            "git status --short",
                        ));
                    }
                }
                let more = blocked.len().saturating_sub(3);
                let mut shown = blocked
                    .iter()
                    .take(3)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ");
                if more > 0 {
                    let _ = write!(shown, " and {more} more");
                }
                return Err(refuse(
                    "file-in-the-way",
                    format!(
                        "{shown} would be overwritten by the {} in {}: an untracked or ignored file or directory stands there; move it away, then run the same command again",
                        cmd.name(),
                        worktrees::show(dir)
                    ),
                    "stw status",
                ));
            }
            if let (true, Some(old), Some(new)) = (carry_edits, from, to) {
                let item = crate::change::autostash::UndoMove {
                    id: match &s.kind {
                        Kind::Stand(back) => back.cid.clone(),
                        _ => "undo".into(),
                    },
                    ws: dir.clone(),
                    old: journal::parse_oid(old).map_err(failed)?,
                    new: journal::parse_oid(new).map_err(failed)?,
                };
                item.preview(repo).map_err(|error| Refusal {
                    exit: error.exit_code(),
                    ..refuse(error.code, error.message, error.next)
                })?;
                carry.push(item);
            }
        }
    }
    Ok(Plan {
        cmd,
        target: target.clone(),
        subject: subject.clone(),
        steps,
        parents,
        carry,
        resume,
        notes,
        stands,
        _metas: metas,
    })
}

/// The paths that the commit `want` adds to the tree of `current` and that exist in the work tree `dir` (untracked or
/// ignored: its tracked files are clean), or stand where a directory of such a path is needed. `git reset --keep`
/// refuses the first and overwrites the second kind silently; the plan refuses both before anything is written.
fn files_in_the_way(
    repo: &gix::Repository,
    dir: &Path,
    current: Option<&str>,
    want: Option<&str>,
) -> Result<Vec<String>, String> {
    use gix::diff::tree_with_rewrites::Change;
    let (Some(cur), Some(want)) = (current, want) else {
        return Ok(Vec::new());
    };
    let tree_of = |hex: &str| -> Result<_, String> {
        let id = journal::parse_oid(hex)?;
        repo.find_commit(id)
            .map_err(|e| e.to_string())?
            .tree()
            .map_err(|e| e.to_string())
    };
    let (a, b) = (tree_of(cur)?, tree_of(want)?);
    let changes = repo
        .diff_tree_to_tree(&a, &b, gix::diff::Options::default().with_rewrites(None))
        .map_err(|e| format!("the trees of the two values cannot be compared: {e}"))?;
    let deleted: std::collections::BTreeSet<Vec<u8>> = changes
        .iter()
        .filter_map(|c| match c {
            Change::Deletion { location, .. } => Some(location.to_vec()),
            _ => None,
        })
        .collect();
    let mut out = Vec::new();
    for c in &changes {
        if let Change::Addition {
            location,
            entry_mode,
            ..
        } = c
        {
            if !entry_mode.is_tree()
                && crate::oplog::undo_plan::in_the_way(dir, location.as_ref(), &deleted)
            {
                out.push(location.to_string());
            }
        }
    }
    Ok(out)
}

impl Plan {
    fn nothing_left(&self) -> bool {
        self.steps.iter().all(|s| s.done)
    }

    /// A plan without steps, for the reports of a mark that was set or an interrupted run that was closed.
    fn bare(cmd: Cmd, target: &Record) -> Plan {
        Plan {
            cmd,
            target: target.clone(),
            subject: target.clone(),
            steps: Vec::new(),
            parents: Default::default(),
            carry: Vec::new(),
            resume: None,
            notes: Vec::new(),
            stands: Vec::new(),
            _metas: Vec::new(),
        }
    }
}

/// The values that a step takes its ref from and to. A saved stand goes to a new commit, which only the record of the
/// run names.
fn values(plan: &Plan, s: &Step) -> (Option<String>, Option<String>) {
    if plan.resume.is_some() {
        return (s.entry.before.clone(), s.entry.after.clone());
    }
    let from = match s.kind {
        Kind::Stand(_) => s.current.clone(),
        _ => s.entry.after.clone(),
    };
    (from, s.made.clone().or_else(|| s.entry.before.clone()))
}

/// A saved stand that leaves the published branch behind (or ahead).
fn published_note(plan: &Plan, done: bool) -> Option<String> {
    plan.steps.iter().find_map(|s| match &s.kind {
        Kind::Stand(back) => back.published_note(done),
        _ => None,
    })
}

fn describe(plan: &Plan, verb: &str) -> String {
    let t = &plan.subject;
    let mut out = format!("{verb} {} ({}, {})\n", t.id, t.command, t.started);
    for s in &plan.steps {
        let (from, to) = values(plan, s);
        let files = match (&s.kind, s.entry.moved) {
            (Kind::Stand(back), _) if back.same_files() => {
                "as a new commit; index and files stay".into()
            }
            (Kind::Stand(back), _) => format!(
                "as a new commit; index and files of {} move with it",
                worktrees::show(&back.worktree)
            ),
            (Kind::Reset(d), _) => {
                format!("index and files of {} move with it", worktrees::show(d))
            }
            (_, true) => "ref only".into(),
            _ => "index and files unchanged".into(),
        };
        if let Some(why) = s.left {
            let stays = val(&s.current);
            let _ = writeln!(out, "  {}  stays at {stays}  ({why})", shown(&s.entry.name));
            continue;
        }
        if let Kind::Stand(back) = &s.kind {
            if let Some(parent) = plan.parents.get(&back.cid).filter(|_| from == to) {
                let _ = writeln!(
                    out,
                    "  {}  {} -> onto the restored commit of {}  (index and files stay)",
                    shown(&s.entry.name),
                    val(&from),
                    parent
                );
                continue;
            }
        }
        let _ = writeln!(
            out,
            "  {}  {} -> {}  ({}{})",
            shown(&s.entry.name),
            val(&from),
            val(&to),
            files,
            if s.done { "; already there" } else { "" }
        );
    }
    if let Some(note) = published_note(plan, !verb.starts_with("would")) {
        let _ = writeln!(out, "note: {note}");
    }
    out
}

fn exists_edit(
    cmd: Cmd,
    name: &str,
    expected: PreviousValue,
    new: Option<ObjectId>,
) -> Result<RefEdit, Refusal> {
    let full = gix::refs::FullName::try_from(name).map_err(|e| failed(e.to_string()))?;
    // the HEAD reflog of a change worktree is read by `save`: its text says that a step was taken back
    let message = match (name, cmd) {
        ("HEAD", Cmd::Undo) => crate::change::UNDO_MESSAGE.to_string(),
        ("HEAD", Cmd::Redo) => crate::change::REDO_MESSAGE.to_string(),
        _ => format!("stw {}", cmd.name()),
    };
    let change = match new {
        Some(new) => Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: message.into(),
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
fn carry_and_execute(repo: &gix::Repository, mut plan: Plan, my: &Path) -> Result<Report, Refusal> {
    let moves = std::mem::take(&mut plan.carry);
    if moves.is_empty() {
        return execute_plan(repo, &mut plan, my, false);
    }
    let target = plan.target.id.clone();
    let mut partial = None;
    let (mut done, edits) = crate::change::autostash::around_undo(my, &moves, &target, || {
        execute_plan(repo, &mut plan, my, true).map_err(|r| {
            partial = r.partial;
            crate::error::Refusal {
                code: r.code,
                message: r.message,
                next: r.next,
                exit: r.exit,
                failed: r.exit == exit::FAILED,
                ..Default::default()
            }
        })
    })
    .map_err(|mut error| {
        if partial.is_none() && !error.writes.is_empty() {
            let mut report = report("failed", None, &plan, String::new());
            report.refs.clear();
            report.changes.clear();
            report.published_differs = None;
            partial = Some(Box::new(report));
        }
        if let Some(report) = partial.as_mut() {
            for write in &error.writes {
                if !report.writes.contains(write) {
                    report.writes.push(write);
                }
            }
            if !report.writes.is_empty() {
                error.message = error
                    .message
                    .replace("; nothing was changed", "; the operation did not complete");
            }
        }
        Refusal {
            object_writes_unknown: error.object_writes_unknown,
            exit: if error.exit == exit::USAGE
                && (error.failed || !error.writes.is_empty() || partial.is_some())
            {
                exit::FAILED
            } else {
                error.exit
            },
            partial,
            ..refuse(error.code, error.message, error.next)
        }
    })?;
    done.fields.extend(edits.fields);
    done.text.push_str(&edits.text);
    done.next.splice(..0, edits.next);
    Ok(done)
}

/// Account for objects written during preparation, before any planned ref or worktree move.
fn with_prepared_objects(plan: &Plan, mut error: Refusal, wrote_objects: bool) -> Refusal {
    if wrote_objects {
        if error.exit == exit::USAGE {
            error.exit = exit::FAILED;
        }
        error.message = format!(
            "{}; objects were written before the failure",
            error.message.trim_end_matches("; nothing was changed")
        );
        let mut partial = report("failed", None, plan, String::new());
        partial.refs.clear();
        partial.changes.clear();
        partial.published_differs = None;
        partial.writes.push("objects");
        error.partial = Some(Box::new(partial));
    }
    error
}

fn execute_plan(
    repo: &gix::Repository,
    plan: &mut Plan,
    my: &Path,
    carry: bool,
) -> Result<Report, Refusal> {
    kill_point("start");
    let cmd = plan.cmd;
    let target = &plan.target;
    let line = cmd.line();
    let retry = if carry {
        "stw undo --autostash"
    } else {
        line.as_str()
    };
    // A resumed operation may need the same unreferenced blob as a fresh one.
    let mut wrote_objects = false;
    for step in &plan.steps {
        if let Some(bytes) = &step.merged_record {
            repo.write_blob(bytes)
                .map_err(|e| with_prepared_objects(plan, failed(e), wrote_objects))?;
            wrote_objects = true;
        }
    }
    // the undo record: one entry per ref, in the direction of the undo
    let undo = match plan.resume.clone() {
        Some(rec) => Journal::from_record(repo, rec),
        None => {
            let mut j = Journal::begin(
                repo,
                journal::new_id(cmd.name()),
                cmd.name(),
                my,
                &target.id,
            );
            let mut entries = Vec::new();
            // Stack runs journal their members from the bottom up.
            let mut restored = std::collections::BTreeMap::new();
            for s in &plan.steps {
                let oid = |v: &Option<String>| v.as_deref().map(journal::parse_oid).transpose();
                entries.push(journal::Planned {
                    kind: s.entry.kind,
                    name: s.entry.name.clone(),
                    // the entry holds the value the undo replaces and goes to the old value; a saved stand goes to a
                    // new commit with the old content
                    before: oid(&s.current)
                        .map_err(|e| with_prepared_objects(plan, failed(e), wrote_objects))?,
                    after: match &s.kind {
                        Kind::Stand(back) => {
                            let parent = plan
                                .parents
                                .get(&back.cid)
                                .and_then(|id| restored.get(id))
                                .copied();
                            let made = back.copy(parent, &mut wrote_objects).map_err(|error| {
                                let exit = error.exit_code();
                                let failure = Refusal {
                                    exit,
                                    ..refuse(error.code, error.message, error.next)
                                };
                                with_prepared_objects(plan, failure, wrote_objects)
                            })?;
                            if target.is_run() {
                                restored.insert(
                                    back.cid.clone(),
                                    (back.cid.as_str(), back.wanted, made),
                                );
                            }
                            Some(made)
                        }
                        _ => oid(&s.entry.before)
                            .map_err(|e| with_prepared_objects(plan, failed(e), wrote_objects))?,
                    },
                    moved: !matches!(s.kind, Kind::RefOnly),
                    worktree: match &s.kind {
                        Kind::Reset(dir) => p2s(dir),
                        Kind::Stand(_) | Kind::RefOnly => s.entry.worktree.clone(),
                    },
                });
            }
            // all entries in one write: a record with a part of them never exists
            j.prepare_refs(repo, &entries).map_err(|e| {
                let failure = Refusal {
                    exit: exit::FAILED,
                    ..refuse("journal-failed", format!("{e}; nothing was changed"), retry)
                };
                with_prepared_objects(plan, failure, wrote_objects)
            })?;
            j
        }
    };
    let mut progress = report::Progress::new(plan, &undo.rec);
    apply_prepared(repo, plan, my, retry, undo, &mut progress).map_err(|mut err| {
        err.partial = progress.failure(plan);
        if wrote_objects {
            if let Some(partial) = &mut err.partial {
                if !partial.writes.contains(&"objects") {
                    partial.writes.push("objects");
                }
            } else {
                err = with_prepared_objects(plan, err, true);
            }
        }
        if err.exit <= exit::USAGE {
            err.exit = exit::FAILED;
        }
        err
    })
}

/// Keep the journal identity and committed steps even when a later write fails.
fn apply_prepared(
    repo: &gix::Repository,
    plan: &mut Plan,
    my: &Path,
    retry: &str,
    mut undo: Journal,
    progress: &mut report::Progress,
) -> Result<Report, Refusal> {
    let cmd = plan.cmd;
    let target = &plan.target;
    let undo_id = undo.id().to_string();
    for (s, e) in plan.steps.iter_mut().zip(&undo.rec.refs) {
        if matches!(s.kind, Kind::Stand(_)) {
            s.made = e.after.clone();
        }
    }
    kill_point("after-prepare");
    let write_failed = |e: String| {
        refuse(
            "journal-failed",
            format!("{e}; run {retry} again to finish {undo_id}"),
            retry,
        )
    };

    let run = target.is_run();
    // a run writes every ref in one transaction first: what is refused there leaves every worktree as it is
    if run {
        // no signal stops the transaction: half of it would leave lock files that no further undo gets past
        let _held = crate::signals::hold();
        run_refs(plan, &undo.rec, my).map_err(|(code, message, next)| {
            refuse(
                code,
                format!("{message}; run {retry} again to finish {undo_id}"),
                if next == cmd.line() {
                    retry.to_owned()
                } else {
                    next
                },
            )
        })?;
        for (i, entry) in undo.rec.refs.iter().enumerate() {
            if entry.in_transaction() {
                progress.moved[i] = true;
            }
        }
        undo.mark_written(repo).map_err(write_failed)?;
        progress.journal = true;
        kill_point("run-after-refs");
    }
    // 1. the branches and HEADs that move with their files
    for (i, s) in plan.steps.iter().enumerate().filter(|(_, s)| !s.done) {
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
                        format!(
                            "git reset --keep refused in {}: {e}; run {} again after fixing it",
                            worktrees::show(dir),
                            retry
                        ),
                        retry,
                    )
                })?;
            progress.moved[i] = true;
            kill_point("after-reset");
        }
    }
    // a saved stand: its refs in their own transaction, then its worktree
    for (i, s) in plan.steps.iter().enumerate().filter(|_| !run) {
        // `apply` skips what is done, and completes a run that wrote the ref only
        if let Kind::Stand(back) = &s.kind {
            let to = stand_target(&undo.rec, i)?;
            back.apply(to).map_err(|(code, message, _)| {
                // A stand transaction can succeed before its worktree fails.
                progress.moved[i] =
                    value_of(repo, &undo.rec.refs[i]).is_ok_and(|v| v == undo.rec.refs[i].after);
                refuse(
                    code,
                    format!("{message}; run {retry} again to finish {undo_id}"),
                    retry,
                )
            })?;
            progress.moved[i] = true;
            progress.files[i] = true;
        }
    }
    if run {
        for (i, s) in plan.steps.iter().enumerate() {
            if let Kind::Stand(back) = &s.kind {
                let to = stand_target(&undo.rec, i)?;
                back.follow(to).map_err(|(code, message, _)| {
                    refuse(
                        code,
                        format!("{message}; run {retry} again to finish {undo_id}"),
                        retry,
                    )
                })?;
                progress.files[i] = true;
                kill_point("run-between-worktrees");
            }
        }
    }
    // 2. every other ref, in one transaction with the expected values
    let mut edits = Vec::new();
    for s in plan
        .steps
        .iter()
        .filter(|s| !run && !s.done && matches!(s.kind, Kind::RefOnly))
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
        edits.push(exists_edit(plan.cmd, &s.entry.name, expected, new)?);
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
                    format!("a ref changed while the {} ran ({e}); nothing of this transaction was written", cmd.name()),
                    retry,
                )
            })?;
        for (i, s) in plan.steps.iter().enumerate() {
            if matches!(s.kind, Kind::RefOnly) {
                progress.moved[i] = true;
            }
        }
    }
    kill_point("after-refs");
    for s in plan.steps.iter().filter(|s| !s.done) {
        let parse = |v: &Option<String>| v.as_deref().and_then(|x| journal::parse_oid(x).ok());
        let (from, to) = values(plan, s);
        let (old, new) = (parse(&from), parse(&to));
        // the op log lists commits, and the HEAD of a run is the one of its worktree
        let there = match s.entry.kind {
            Some(RefKind::Meta) => continue,
            Some(RefKind::Head) => match crate::repo::open(Path::new(&s.entry.worktree)) {
                Ok(there) => Some(there),
                Err(_) => continue,
            },
            _ => None,
        };
        crate::oplog::write::log_ref_update(
            there.as_ref().unwrap_or(repo),
            &crate::oplog::write::RefUpdate {
                refname: &s.entry.name,
                old,
                new,
            },
        );
    }
    // 3. finish: the undo record, then the mark on the operation
    for i in (0..plan.steps.len()).filter(|_| !run) {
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
        progress.journal = true;
    }
    kill_point("before-finish");
    if run {
        undo.complete(repo).map_err(write_failed)?;
    } else {
        undo.finish().map_err(write_failed)?;
    }
    progress.journal = true;
    kill_point("after-finish");
    mark_undone(repo, target, &undo_id).map_err(write_failed)?;
    kill_point("after-undone-by");
    journal::retain(repo, journal::now_secs());

    let mut text = describe(plan, cmd.past());
    for n in plan.notes.iter().chain(plan.subject.notes.iter()) {
        let _ = writeln!(text, "not {}: {n}", cmd.past());
    }
    // the way back would refuse a ref that was left where it moved to
    let complete = plan.steps.iter().all(|s| s.left.is_none());
    let hint = match cmd {
        _ if !complete => "",
        Cmd::Undo => "`stw redo` puts it back, ",
        Cmd::Redo => "`stw undo` takes it back again, ",
    };
    let prefix = match plan.steps.first() {
        Some(s) if !run => journal::hold_prefix(&s.entry.name),
        _ => journal::HOLD_PREFIX,
    };
    let _ = writeln!(
        text,
        "{}: {undo_id}; {hint}the refs it replaced are held below {prefix}{undo_id}/",
        cmd.name()
    );
    let mut r = report("done", Some(undo_id), plan, text);
    r.writes = vec!["local-ref", "file"];
    match cmd {
        _ if !complete => {}
        Cmd::Undo => r.next.push(("stw redo".into(), "put it back".into())),
        Cmd::Redo => r.next.push((
            format!("stw undo {}", plan.target.undo_of),
            "take it back again".into(),
        )),
    }
    r.next
        .push(("stw oplog operations".into(), "list the operations".into()));
    Ok(r)
}

/// The commit that the record of this run gives the saved stand of step `i`.
fn stand_target(undo: &Record, i: usize) -> Result<ObjectId, Refusal> {
    undo.refs[i]
        .after
        .as_deref()
        .ok_or_else(|| failed("the record names no commit"))
        .and_then(|v| journal::parse_oid(v).map_err(failed))
}

/// The refs of a run in one transaction: the saved stands, and every ref that moves without files.
fn run_refs(plan: &Plan, undo: &Record, my: &Path) -> Result<(), (&'static str, String, String)> {
    let broken = |r: Refusal| (r.code, r.message, r.next);
    let mut stands = Vec::new();
    let mut refs = Vec::new();
    for (i, s) in plan.steps.iter().enumerate() {
        match &s.kind {
            Kind::Stand(back) => {
                stands.push((back.as_ref(), stand_target(undo, i).map_err(broken)?))
            }
            Kind::RefOnly if !s.done => {
                let (from, to) = values(plan, s);
                let parse = |v: Option<String>| {
                    v.as_deref()
                        .map(journal::parse_oid)
                        .transpose()
                        .map_err(|e| broken(failed(e)))
                };
                refs.push((s.entry.name.clone(), parse(from)?, parse(to)?));
            }
            _ => {}
        }
    }
    // a step of its own: `before-refs` is met again after the transaction, where signals are not held
    kill_point("run-before-refs");
    kill_point("before-refs");
    journal::pause_point("before-refs");
    crate::change::apply_refs(my, &stands, refs, plan.cmd.name())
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

/// Every ref of the interrupted undo that is not failed stands at the value the undo wanted (a kill after the refs
/// moved): `--abort` finishes such a record instead of closing it as failed.
fn all_at_wanted(repo: &gix::Repository, u: &Record) -> bool {
    let live: Vec<&RefChange> = u.refs.iter().filter(|e| e.state != STATE_FAILED).collect();
    !live.is_empty()
        && live
            .iter()
            .all(|e| value_of(repo, e).is_ok_and(|now| now == e.after))
}

/// Complete the interrupted record `u`: its entries, then the record, with the hold of the new values.
fn complete_record(repo: &gix::Repository, u: &Record) -> Result<(), String> {
    let mut j = Journal::from_record(repo, u.clone());
    for i in 0..j.rec.refs.len() {
        if j.rec.refs[i].state == STATE_PREPARED {
            let want = j.rec.refs[i]
                .after
                .as_deref()
                .map(journal::parse_oid)
                .transpose()?;
            j.finish_ref(repo, i, STATE_COMPLETED, want)?;
        }
    }
    j.finish()
}

/// No ref of the interrupted undo stands at the value the undo wanted.
fn nothing_done(repo: &gix::Repository, u: &Record) -> bool {
    u.refs
        .iter()
        .all(|e| value_of(repo, e).is_ok_and(|now| now != e.after))
}

fn mark_undone(repo: &gix::Repository, target: &Record, undo_id: &str) -> Result<(), String> {
    let current = journal::load(repo, &target.id)?.unwrap_or_else(|| target.clone());
    if current.undone_by == undo_id {
        return Ok(());
    }
    Journal::from_record(repo, current).set_undone_by(undo_id)
}

fn report(outcome: &'static str, operation: Option<String>, plan: &Plan, text: String) -> Report {
    let refs = report::refs(plan);
    Report {
        outcome,
        writes: Vec::new(),
        operation,
        text,
        fields: serde_json::Map::new(),
        target: plan.target.id.clone(),
        target_command: plan.target.command.clone(),
        changes: report::changes(plan, &refs),
        refs,
        not_undone: plan
            .notes
            .iter()
            .chain(&plan.target.notes)
            .cloned()
            .collect(),
        published_differs: published_note(plan, outcome != "planned"),
        next: Vec::new(),
    }
}

fn execute(
    args: &UndoArgs,
    cmd: Cmd,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
    key: &mut Option<stw_model::Repo>,
) -> Result<Report, Refusal> {
    if let Some(dir) = &args.directory {
        std::env::set_current_dir(dir).map_err(|e| {
            let mut r = refuse("usage", format!("-C {}: {e}", dir.display()), cmd.line());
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
            format!("{} -C PATH", cmd.line()),
        );
        r.exit = exit::USAGE;
        r
    };
    let found = crate::repo::discover::discover(&dir).ok_or_else(not_a_repo)?;
    let top = canon(found.workdir().ok_or_else(not_a_repo)?);
    let repo = crate::repo::open(&top)?;
    if args.json {
        *key = Some(stw_model::Repo(crate::oplog::repo_key(repo.common_dir())));
    }
    let _lock = lock(&repo, cmd)?;
    if cmd == Cmd::Undo {
        if let Some(cid) = crate::change::unfinished_rebase(&top) {
            return Err(refuse(
                "unfinished-rebase",
                format!("a rebase of {cid} was stopped after the worktree moved: record it first, then undo"),
                format!("stw change save {cid}"),
            ));
        }
    }
    let mut done = decide(&repo, &top, args, cmd)?;
    if cmd == Cmd::Undo && done.outcome == "done" {
        report_undo_pins(&top, &mut done);
    }
    Ok(done)
}

/// A retry may have no dirty worktrees left. Report earlier pins along with
/// any edits that this execution could not restore.
fn report_undo_pins(top: &Path, done: &mut Report) {
    use crate::change::autostash::{undo_pins, RECOVER};
    let pins = match undo_pins(top, &done.target) {
        Ok(pins) => pins,
        Err((_, message, _)) => {
            eprintln!(
                "warning: {message}; inspect the affected worktrees with stw change recover ID --list (use undo for a branch)"
            );
            return;
        }
    };
    for pin in pins {
        let rows = done.fields.entry("autostash").or_insert_with(|| json!([]));
        let Some(rows) = rows.as_array_mut() else {
            return;
        };
        if rows.iter().any(|row| row["kept"] == pin.name) {
            continue;
        }
        rows.push(json!({"id":pin.id, "restored":false, "kept":pin.name}));
        let _ = writeln!(done.text, "{}: local edits kept at {}.", pin.id, pin.name);
        done.next.insert(0, (pin.command, RECOVER.into()));
    }
}

/// The undo or redo to do, after the lock was taken; called again after an interrupted one was closed.
fn decide(
    repo: &gix::Repository,
    top: &Path,
    args: &UndoArgs,
    cmd: Cmd,
) -> Result<Report, Refusal> {
    let (repo, top) = (repo, top.to_path_buf());
    let autostash = cmd == Cmd::Undo && args.autostash.for_repo(repo);
    let (records, damaged) = journal::list_checked(repo).map_err(failed)?;
    for d in &damaged {
        eprintln!("warning: a damaged journal record is skipped: {d}");
    }

    // an undo or redo that was interrupted comes first; each command finishes its own
    let all_unfinished: Vec<&Record> = records
        .iter()
        .filter(|r| {
            r.is_undo()
                && !other_head(r, &top)
                && (r.state == STATE_PREPARED
                    || (r.state == STATE_COMPLETED
                        && r.undone_by.is_empty()
                        && records
                            .iter()
                            .any(|t| t.id == r.undo_of && t.undone_by != r.id)))
                && (args.force || mine(r, &top))
        })
        .collect();
    let unfinished: Vec<&Record> = all_unfinished
        .iter()
        .copied()
        .filter(|r| r.command == cmd.name())
        .collect();
    let other_unfinished = all_unfinished
        .iter()
        .copied()
        .find(|r| r.command == cmd.other().name());
    let named = match &args.id {
        Some(typed) => Some(resolve(&records, typed)?),
        None => None,
    };
    // a saved stand that moved already is not left halfway: `--abort` finishes it, with the checks of a rerun
    let mut finish_moved = false;
    if args.abort {
        for u in &unfinished {
            // a run of which a ref moved is not left halfway
            if u.is_run() {
                if let Some(cid) = original_stand(&records, u) {
                    crate::change::stand_owner(&top, cid)
                        .map_err(|(code, message, next)| refuse(code, message, next))?;
                }
                finish_moved |=
                    u.state == STATE_PREPARED && (run_written(repo, u) || !nothing_done(repo, u));
                continue;
            }
            for e in &u.refs {
                if let Some(cid) = crate::change::stand_change(&e.name) {
                    crate::change::stand_owner(&top, cid)
                        .map_err(|(code, message, next)| refuse(code, message, next))?;
                    finish_moved |= u.state == STATE_PREPARED && all_at_wanted(repo, u);
                }
            }
        }
    }
    if args.abort && !finish_moved {
        if unfinished.is_empty() {
            let mut r = refuse(
                "nothing-to-abort",
                format!("no interrupted {} of this worktree", cmd.name()),
                "stw oplog operations",
            );
            if let Some(o) = other_unfinished {
                r.message = format!(
                    "no interrupted {} of this worktree; {} of {} was interrupted",
                    cmd.name(),
                    o.id,
                    o.undo_of
                );
                r.next = format!("{} --abort", cmd.other().line());
            }
            return Err(r);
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
                        "the {} {} of {} was finished; its mark was missing and is set",
                        cmd.name(),
                        u.id,
                        u.undo_of
                    );
                    continue;
                }
            }
            // every ref stands at its value already: the run is finished, not closed as failed
            if all_at_wanted(repo, u) {
                if let Some(t) = records.iter().find(|t| t.id == u.undo_of) {
                    complete_record(repo, u).map_err(failed)?;
                    mark_undone(repo, t, &u.id).map_err(failed)?;
                    let _ = writeln!(
                        text,
                        "completed the interrupted {} {} of {}: every ref stands at its value already",
                        cmd.name(),
                        u.id,
                        u.undo_of
                    );
                    continue;
                }
            }
            close_failed(repo, u).map_err(failed)?;
            closed_any = true;
            let _ = writeln!(
                text,
                "closed the interrupted {} {} of {}: the refs stay as they are, both values stay held",
                cmd.name(),
                u.id,
                u.undo_of
            );
        }
        let target = records.iter().find(|t| t.id == unfinished[0].undo_of);
        let plan = Plan::bare(cmd, target.unwrap_or(unfinished[0]));
        let mut r = report("done", Some(unfinished[0].id.clone()), &plan, text);
        r.writes = vec!["file"];
        // only a closed one leaves the operation to plan again; a completed mark leaves nothing to do
        if closed_any {
            r.outcome = "aborted";
            r.next.push((
                format!("{} {}", cmd.line(), unfinished[0].undo_of),
                format!("plan the {} again", cmd.name()),
            ));
        }
        return Ok(r);
    }
    if unfinished.is_empty() {
        if let Some(o) = other_unfinished {
            let other = cmd.other();
            return Err(refuse(
                if other == Cmd::Undo {
                    "unfinished-undo"
                } else {
                    "unfinished-redo"
                },
                format!(
                    "an {} of {} was interrupted; finish it first with `{}` (or close it with `{} --abort`)",
                    other.name(),
                    o.undo_of,
                    other.line(),
                    other.line()
                ),
                other.line(),
            ));
        }
    }
    if let Some(u) = unfinished.last() {
        let for_named = named.is_none_or(|n| n.id == u.undo_of || n.id == u.id);
        let unfinished_refusal = || {
            refuse(
                if cmd == Cmd::Undo {
                    "unfinished-undo"
                } else {
                    "unfinished-redo"
                },
                format!(
                    "an {} of {} was interrupted; finish it first (or close it with `{} --abort`)",
                    cmd.name(),
                    u.undo_of,
                    cmd.line()
                ),
                cmd.line(),
            )
        };
        let target = records.iter().find(|t| t.id == u.undo_of).ok_or_else(|| {
            failed(format!(
                "the operation {} of the interrupted {} is gone",
                u.undo_of,
                cmd.name()
            ))
        })?;
        // the record was finished, the mark on the operation is missing
        if u.state == STATE_COMPLETED {
            if !for_named {
                return Err(unfinished_refusal());
            }
            if args.dry_run {
                let plan = Plan::bare(cmd, target);
                let text = format!(
                    "would finish the {} {} of {} (only its mark is missing)\n",
                    cmd.name(),
                    u.id,
                    target.id
                );
                return Ok(report("planned", None, &plan, text));
            }
            mark_undone(repo, target, &u.id).map_err(failed)?;
            let plan = Plan::bare(cmd, target);
            let text = format!(
                "finished the {} {} of {}: it was complete, its mark was missing\n",
                cmd.name(),
                u.id,
                target.id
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
                format!("the interrupted {} is incomplete", cmd.name()),
                cmd.line(),
            ))
        } else {
            plan_for(
                repo,
                &records,
                cmd,
                target,
                &top,
                Some((*u).clone()),
                autostash,
            )
        };
        let plan = match plan {
            Ok(plan) => plan,
            Err(r)
                if !args.dry_run
                    && (cut_short
                        || (r.code == "moved-since"
                            && nothing_done(repo, u)
                            && !(u.is_run() && run_written(repo, u)))) =>
            {
                // nothing of it was done, or it cannot be done any more: it is closed, the others are free again
                close_failed(repo, u).map_err(failed)?;
                eprintln!(
                    "note: the interrupted {} {} of {} was closed as failed: {}",
                    cmd.name(),
                    u.id,
                    target.id,
                    if cut_short {
                        "its record was incomplete"
                    } else {
                        "a ref moved since and nothing of it was done"
                    }
                );
                return decide(repo, &top, args, cmd).map_err(|mut error| {
                    error.exit = exit::FAILED;
                    if error.partial.is_none() {
                        let mut partial = report(
                            "failed",
                            Some(u.id.clone()),
                            &Plan::bare(cmd, target),
                            String::new(),
                        );
                        partial.writes.push("file");
                        error.partial = Some(Box::new(partial));
                    }
                    error
                });
            }
            Err(r) => return Err(r),
        };
        if !for_named {
            return Err(unfinished_refusal());
        }

        let intro = format!(
            "an earlier {} of {} ({}) was interrupted; finishing it{}\n",
            cmd.name(),
            target.id,
            u.id,
            if args.abort {
                ": the saved stand moved already and is not left halfway"
            } else {
                ""
            }
        );
        if args.dry_run {
            let text = intro.replace("finishing it", "would finish it")
                + &describe(&plan, &format!("would finish the {} of", cmd.name()));
            return Ok(report("planned", None, &plan, text));
        }
        let mut r = carry_and_execute(repo, plan, &top)?;
        r.text = intro + &r.text;
        return Ok(r);
    }

    let target = match named {
        Some(t) => {
            match cmd {
                Cmd::Undo if t.is_undo() => return Err(undo_of_undo(&records, t)),
                Cmd::Redo if t.command != "undo" => return Err(not_an_undo(&records, t)),
                _ => {}
            }
            if !mine(t, &top) && !args.force {
                return Err(refuse(
                    "foreign-operation",
                    format!(
                        "{} was started in worktree {}; it is not yours to {}",
                        t.id,
                        if t.worktree.is_empty() {
                            "(unknown)"
                        } else {
                            &t.worktree
                        },
                        cmd.name()
                    ),
                    "stw oplog operations",
                ));
            }
            match cmd {
                Cmd::Undo if is_undone(&records, t) => {
                    // the undo that marks it can be redone: that is the way back to the operation
                    let redoable = records.iter().any(|u| {
                        u.id == t.undone_by
                            && u.command == "undo"
                            && u.state == STATE_COMPLETED
                            && u.undone_by.is_empty()
                    });
                    return Err(refuse(
                        "already-undone",
                        format!("{} was undone by {}", t.id, t.undone_by),
                        if redoable {
                            format!("stw redo {}", t.undone_by)
                        } else {
                            "stw oplog operations".to_string()
                        },
                    ));
                }
                Cmd::Redo if !t.undone_by.is_empty() => {
                    return Err(refuse(
                        "already-redone",
                        format!("{} was redone by {}", t.id, t.undone_by),
                        "stw oplog operations",
                    ));
                }
                Cmd::Redo if t.state != STATE_COMPLETED => {
                    return Err(refuse(
                        "nothing-to-redo",
                        format!("{} did not complete: it changed no ref", t.id),
                        "stw oplog operations",
                    ));
                }
                _ => {}
            }
            t
        }
        None => {
            let candidates: Vec<&Record> = records
                .iter()
                .filter(|r| !other_head(r, &top))
                .filter(|r| match cmd {
                    Cmd::Undo => {
                        !r.is_undo()
                            && !is_undone(&records, r)
                            && r.state != STATE_FAILED
                            && !sealed(&records, r, &top)
                    }
                    // an undo that completed and was not redone; a missing operation is refused later, not skipped
                    Cmd::Redo => {
                        r.command == "undo" && r.state == STATE_COMPLETED && r.undone_by.is_empty()
                    }
                })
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
                            "a journal record that is not older than {} cannot be read ({d}); it may be the {} to do",
                            t.id,
                            if cmd == Cmd::Undo { "operation to undo" } else { "undo to redo" }
                        ),
                        "stw oplog operations",
                    ));
                }
            }
            match own {
                Some(t) => t,
                None => {
                    let foreign = candidates.iter().any(|r| !mine(r, &top));
                    let (code, nothing, others) = match cmd {
                        Cmd::Undo => (
                            "nothing-to-undo",
                            "no operation to undo",
                            "no operation of this worktree to undo; the journal has operations of other worktrees",
                        ),
                        Cmd::Redo => (
                            "nothing-to-redo",
                            "no undo to redo",
                            "no undo of this worktree to redo; the journal has undos of other worktrees",
                        ),
                    };
                    return Err(refuse(
                        code,
                        if foreign { others } else { nothing },
                        "stw oplog operations",
                    ));
                }
            }
        }
    };
    if cmd == Cmd::Redo {
        if let Some(later) = later_operation(&records, target) {
            return Err(refuse(
                "moved-since",
                format!(
                    "{} ({}) changed refs after {}; putting back {} now would ignore it; nothing was written",
                    later.id,
                    later.command,
                    target.id,
                    subject_of(&records, cmd, target).id
                ),
                "stw oplog operations",
            ));
        }
    }
    let plan = plan_for(repo, &records, cmd, target, &top, None, autostash)?;
    if plan.nothing_left() {
        if !args.dry_run {
            // done outside the journal (`sync restore`, by hand): the record is not offered again
            mark_undone(repo, target, "outside").map_err(failed)?;
        }
        let text = format!(
            "{} ({}) needs no {}: every ref stands at its {} value already\n",
            target.id,
            target.command,
            cmd.name(),
            if cmd == Cmd::Undo { "old" } else { "new" }
        );
        return Ok(report("unchanged", None, &plan, text));
    }
    if args.dry_run {
        let text = describe(&plan, &format!("would {}", cmd.name()));
        let mut r = report("planned", None, &plan, text);
        let flag = if autostash { " --autostash" } else { "" };
        r.next.push((
            format!("{} {}{flag}", cmd.line(), target.id),
            "do it".into(),
        ));
        return Ok(r);
    }
    carry_and_execute(repo, plan, &top)
}

/// The first operation after the undo `u` that changed a ref of this repository (design 6.5: after a new operation
/// `redo` is no longer offered). Counted: records that are no undo and no redo, started after `u`, with an entry that is
/// completed or prepared (a kill leaves it unknown). Not counted: undos and redos (a stack of undos is redone one by
/// one), operations that moved nothing or failed, and everything read-only (it writes no record).
fn later_operation<'a>(records: &'a [Record], u: &Record) -> Option<&'a Record> {
    records.iter().find(|r| {
        !r.is_undo()
            && !other_head(r, Path::new(&u.worktree))
            && (r.started_us, &r.id) > (u.started_us, &u.id)
            && r.refs
                .iter()
                .any(|e| e.state == STATE_COMPLETED || e.state == STATE_PREPARED)
    })
}

/// `stw undo` of an undo or a redo: the operation to take back is named by the way to it.
fn undo_of_undo(records: &[Record], t: &Record) -> Refusal {
    if t.command == "undo" {
        return refuse(
            "undo-of-undo",
            format!(
                "{} is an undo; `stw redo {}` puts its operation back",
                t.id, t.id
            ),
            format!("stw redo {}", t.id),
        );
    }
    // a redo: its operation is the one of the undo it redid
    let op = records
        .iter()
        .find(|u| u.id == t.undo_of)
        .map(|u| u.undo_of.clone())
        .filter(|o| records.iter().any(|r| &r.id == o));
    match op {
        Some(op) => refuse(
            "undo-of-undo",
            format!(
                "{} is a redo; `stw undo {op}` takes its operation back again",
                t.id
            ),
            format!("stw undo {op}"),
        ),
        None => refuse(
            "undo-of-undo",
            format!(
                "{} is a redo; take its operation back with `stw undo` and its id",
                t.id
            ),
            "stw oplog operations",
        ),
    }
}

/// `stw redo` of something that is no undo.
fn not_an_undo(records: &[Record], t: &Record) -> Refusal {
    if t.is_undo() {
        // a redo
        return match records.iter().find(|u| u.id == t.undo_of) {
            Some(u) if records.iter().any(|r| r.id == u.undo_of) => refuse(
                "not-an-undo",
                format!(
                    "{} is a redo, not an undo; `stw undo {}` takes its operation back",
                    t.id, u.undo_of
                ),
                format!("stw undo {}", u.undo_of),
            ),
            _ => refuse(
                "not-an-undo",
                format!("{} is a redo, not an undo", t.id),
                "stw oplog operations",
            ),
        };
    }
    if is_undone(records, t) && records.iter().any(|u| u.id == t.undone_by) {
        return refuse(
            "not-an-undo",
            format!(
                "{} is an operation; it was undone by {}: `stw redo {}` puts it back",
                t.id, t.undone_by, t.undone_by
            ),
            format!("stw redo {}", t.undone_by),
        );
    }
    refuse(
        "not-an-undo",
        format!(
            "{} is an operation, not an undo; `stw undo {}` takes it back",
            t.id, t.id
        ),
        format!("stw undo {}", t.id),
    )
}

pub(crate) fn run(
    args: UndoArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    run_cmd(args, Cmd::Undo, repository)
}

pub(crate) fn run_redo(
    args: RedoArgs,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    run_cmd(args.into(), Cmd::Redo, repository)
}

fn run_cmd(
    args: UndoArgs,
    cmd: Cmd,
    repository: impl FnOnce(Option<&Path>, &str) -> crate::error::Result<PathBuf>,
) -> u8 {
    let mut repo = None;
    let result = execute(&args, cmd, repository, &mut repo);
    if args.json {
        return report::emit(cmd, &args, repo, result);
    }
    match result {
        Ok(rep) => {
            print!("{}", rep.text);
            if !rep.next.is_empty() {
                println!("\nnext");
                for (c, w) in &rep.next {
                    println!("{}", crate::output::next_line(c, w));
                }
            }
            exit::OK
        }
        Err(r) => {
            if r.object_writes_unknown {
                eprintln!(
                    "notice: {}: {}",
                    crate::error::OBJECT_WRITES_UNKNOWN,
                    crate::error::OBJECT_WRITES_UNKNOWN_MESSAGE
                );
            }
            eprintln!("error: {}: {}\nnext:  {}", r.code, r.message, r.next);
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
        let report = operations::report(&repo, &records, shown_records, &damaged);
        print_json(&serde_json::to_value(report).expect("operations report serializes"));
    } else if shown_records.is_empty() {
        println!("no operations in the journal");
    } else {
        for r in shown_records {
            let mark = if !r.undone_by.is_empty() {
                format!("undone by {}", r.undone_by)
            } else if r.is_undo() {
                format!("{} of {}", r.command, r.undo_of)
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

#[cfg(test)]
mod shared_refusal_tests {
    #[test]
    fn undo_uses_the_shared_refusal_type() {
        fn shared(_: &crate::error::Refusal<super::Report, ()>) {}
        let error = super::refuse("nothing-to-redo", "nothing to redo", "stw oplog operations");
        shared(&error);
        assert_eq!(error.next, "stw oplog operations");
    }
}
