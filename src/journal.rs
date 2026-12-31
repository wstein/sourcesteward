//! The common journal of the commands that change refs: one record per operation and repository, the base of
//! `stw undo` and `stw redo`. Design: `spikes/stw/cli/README.md`, section 6.4.
//!
//! - Place: `<git common dir>/stw/journal/<operation id>.json`, shared by all linked worktrees (directories `0700`,
//!   files `0600`, no symbolic link). An ID has the form `<command>-<YYYYMMDD>T<HHMMSS>Z-<hex>`. Readers accept
//!   four or twelve lowercase hex digits. Newly generated IDs use twelve digits; IDs derived from Sync runs use
//!   four. A workspace run writes one record per repository with the same ID.
//! - Order of a change, as in the journal of `sync`: the hold ref of the old value (`refs/stw/op/<id>/<n>`), the record
//!   with the ref entry in state `prepared`, the change, then the hold ref of the new value (`refs/stw/op/<id>/<n>-after`)
//!   and the record with the entry in state `completed` or `failed`. A crash leaves a `prepared` entry and the hold of
//!   the old value, never a changed ref without both. Holds keep both values reachable (`stw redo` needs the new one).
//! - A record is replaced atomically (temporary file, fsync, rename, fsync of the directory); the first write fails when
//!   the file exists.
//! - Per ref entry: `n`, `ref`, `before`, `after` (40 hex or null for "does not exist"), `state`, `files` (`untouched`:
//!   the operation changed neither index nor files; `moved`: index and files of `worktree` moved with the ref),
//!   `worktree` (where). Per record: `id`, `command`, `args`, `started`, `started_us`, `version`, `worktree` (where the
//!   command ran), `change` (the change id of that worktree, "" when none), `state`, `refs`, `notes` (what the operation
//!   did that no undo restores), `undo_of` (the operation an `undo` record reverts), `undone_by` (the `undo` record that
//!   reverted this one). `stw redo` needs `undo_of`, `undone_by`, `before`, `after` and both holds.
//! - Retention: records older than 30 days go, but never the newest 50 (`retain`); their holds go with them. A record
//!   that a kept `undo` or `redo` names (`undo_of`) stays too, with the chain behind it, so `stw redo` always finds the
//!   operation and the holds of the undo it redoes.
//!
//! - An entry may name `HEAD` instead of a branch: the detached `HEAD` of `worktree` (the worktree of a change). Such a
//!   record is `<operation id>.head.json` and holds below `refs/stw/op-head/`.
//!
//! - A run that moves several refs at once (a stack) is one record, `<operation id>.refs.json` with
//!   `schema_version` 2: every entry names its `kind` (`branch`, `head`, `stand`, `meta`), and all its holds are below
//!   `refs/stw/op/`. Older 0.7.0-dev builds do not read it: their `undo` may offer an older operation, and they drop
//!   the holds of a run after a day.
//!
//! Everything read from a record is data: the name and the `id` inside agree, ref names are checked, an OID must be 40
//! lower-case hex digits.
use std::io::Write;
use std::path::{Path, PathBuf};

use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::Target;
use gix::ObjectId;
use serde_json::{json, Value};

pub const HOLD_PREFIX: &str = "refs/stw/op/";
/// The holds and the record files of an operation on a worktree `HEAD` have their own names: a `stw` that knows
/// branches only reads neither (no `damaged-record`) and its sweep of orphan holds does not reach them.
pub const HEAD_HOLD_PREFIX: &str = "refs/stw/op-head/";
const HEAD_SUFFIX: &str = ".head.json";
/// A record of a saved stand of a change: a name that no older binary reads.
const STAND_SUFFIX: &str = ".stand.json";
/// A record of a run that moves several refs.
const REFS_SUFFIX: &str = ".refs.json";
pub const STATE_PREPARED: &str = "prepared";
pub const STATE_COMPLETED: &str = "completed";
pub const STATE_FAILED: &str = "failed";
/// Days a record is kept at least (beyond the newest `RETAIN_MIN`).
pub const RETAIN_DAYS: u64 = 30;
/// Records kept whatever their age.
pub const RETAIN_MIN: usize = 50;
const MAX_RECORD_BYTES: u64 = 4 << 20;
pub const MAX_REFS: usize = 4096;
/// A record of a run stays readable for the viewer.
const MAX_RUN_BYTES: usize = 512 << 10;

/// Is one record able to hold these entries of a run?
pub fn run_fits(entries: &[Planned]) -> bool {
    let bytes: usize = entries
        .iter()
        .map(|e| 220 + e.name.len() + e.worktree.len())
        .sum();
    entries.len() <= MAX_REFS && bytes <= MAX_RUN_BYTES
}

/// A SIGKILL of this process at a named step of an undo, for the tests of an interrupted undo
/// (`STW_UNDO_KILL_AT=<step>`). Nothing else reads the variable.
pub fn kill_point(step: &str) {
    if std::env::var("STW_UNDO_KILL_AT").is_ok_and(|v| v == step) {
        crate::signals::kill_self();
    }
    // the tests of a step that holds interrupts off (`signals::hold`)
    if std::env::var("STW_UNDO_INT_AT").is_ok_and(|v| v == step) {
        crate::signals::interrupt_self();
    }
}

/// `fsync` of a journal file or directory. `STW_TEST_JOURNAL_NO_FSYNC=1` is a TEST-ONLY switch that skips it: only the
/// test fixtures set it (a SIGKILL loses no page cache, and a full fsync costs tens of milliseconds per write on
/// macOS). Without the fsync a record can be lost on an operating system crash or a power loss; never set it outside
/// tests. Only the process environment is read, no git config and no file. Nothing else reads it.
pub(crate) fn sync_file(f: &std::fs::File) -> std::io::Result<()> {
    if std::env::var_os("STW_TEST_JOURNAL_NO_FSYNC").is_some_and(|v| v == "1") {
        return Ok(());
    }
    f.sync_all()
}

/// Wait at a named step until a marker file exists, for the tests of a race (`STW_UNDO_PAUSE_AT=<step>`,
/// `STW_UNDO_PAUSE_FILE=<path>`): the file `<path>.reached` is created first. Nothing else reads the variables.
pub fn pause_point(step: &str) {
    if std::env::var("STW_UNDO_PAUSE_AT").is_ok_and(|v| v == step) {
        if let Some(file) = std::env::var_os("STW_UNDO_PAUSE_FILE") {
            let file = PathBuf::from(file);
            let mut reached = file.clone().into_os_string();
            reached.push(".reached");
            let _ = std::fs::write(PathBuf::from(reached), "");
            let start = std::time::Instant::now();
            while !file.exists() {
                if start.elapsed() > std::time::Duration::from_secs(120) {
                    eprintln!("error: pause at {step} not released within 120 s");
                    std::process::exit(70);
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
    }
}

/// One entry to prepare: name, old value, planned new value, files moved with it, worktree.
pub struct Planned {
    pub name: String,
    pub before: Option<ObjectId>,
    pub after: Option<ObjectId>,
    pub moved: bool,
    pub worktree: String,
    /// `Some`: an entry of a run.
    pub kind: Option<RefKind>,
}

/// What an entry of a run names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RefKind {
    /// A local branch.
    Branch,
    /// The detached `HEAD` of a worktree, which moves with its files.
    Head,
    /// The saved head of a change: it comes back with HEAD and files of its worktree.
    Stand,
    /// The record blob of a change; only the ref moves.
    Meta,
}

impl RefKind {
    const ALL: [(RefKind, &'static str); 4] = [
        (RefKind::Branch, "branch"),
        (RefKind::Head, "head"),
        (RefKind::Stand, "stand"),
        (RefKind::Meta, "meta"),
    ];

    pub fn name(self) -> &'static str {
        RefKind::ALL[self as usize].1
    }

    /// Is the entry one that a run may hold?
    fn fits(self, name: &str, moved: bool, worktree: &str) -> bool {
        let there = !worktree.is_empty();
        match self {
            RefKind::Branch => {
                name.starts_with("refs/heads/")
                    && gix::refs::FullName::try_from(name).is_ok()
                    && (!moved || there)
            }
            RefKind::Head => name == "HEAD" && moved && there,
            RefKind::Stand => crate::change::stand_change(name).is_some() && there,
            RefKind::Meta => crate::change::meta_change(name).is_some(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RefChange {
    pub n: u32,
    pub name: String,
    pub before: Option<String>,
    pub after: Option<String>,
    pub state: String,
    /// `moved`: index and files of `worktree` moved with the ref; else `untouched`.
    pub moved: bool,
    pub worktree: String,
    /// `Some` in the record of a run.
    pub kind: Option<RefKind>,
}

impl RefChange {
    fn to_json(&self) -> Value {
        let mut out = json!({"n": self.n, "ref": self.name, "before": self.before, "after": self.after,
                             "state": self.state, "files": if self.moved {"moved"} else {"untouched"},
                             "worktree": self.worktree});
        if let Some(kind) = self.kind {
            out["kind"] = json!(kind.name());
        }
        out
    }

    fn from_json(v: &Value, run: bool) -> Result<RefChange, String> {
        let oid = |k: &str| -> Result<Option<String>, String> {
            match v.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(Value::String(s)) if is_oid(s) => Ok(Some(s.clone())),
                Some(_) => Err(format!("entry field {k} is not a 40 digit object id")),
            }
        };
        let text = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let name = text("ref");
        // the operations journaled so far move local branches and worktree HEADs only: a forged record must not name a
        // tag or a hold, and a HEAD needs its worktree
        let head = name == "HEAD" && !text("worktree").is_empty();
        // a saved stand of a change needs its worktree too
        let stand = crate::change::stand_change(&name).is_some() && !text("worktree").is_empty();
        let kind = if run {
            let named = text("kind");
            let found = RefKind::ALL.iter().find(|(_, n)| *n == named);
            let (kind, _) = found.ok_or("entry field kind is unknown")?;
            if !kind.fits(&name, text("files") == "moved", &text("worktree")) {
                return Err(format!("entry field ref does not fit the kind {named}"));
            }
            Some(*kind)
        } else {
            if !head
                && !stand
                && (!name.starts_with("refs/heads/")
                    || gix::refs::FullName::try_from(name.as_str()).is_err())
            {
                return Err("entry field ref is not a local branch or HEAD".into());
            }
            None
        };
        Ok(RefChange {
            n: v.get("n")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .filter(|n| *n >= 1)
                .ok_or("entry field n is not a positive number")?,
            name,
            before: oid("before")?,
            after: oid("after")?,
            state: text("state"),
            moved: text("files") == "moved",
            worktree: text("worktree"),
            kind,
        })
    }

    /// Is the entry of a run written by its one ref transaction? A `HEAD` and a branch with files move on their own,
    /// with their worktree.
    pub fn in_transaction(&self) -> bool {
        self.kind != Some(RefKind::Head) && !(self.kind == Some(RefKind::Branch) && self.moved)
    }

    /// The prefix of the holds of the entry: a run keeps all of them in one place.
    fn prefix(&self) -> &'static str {
        match self.kind {
            Some(_) => HOLD_PREFIX,
            None => hold_prefix(&self.name),
        }
    }

    fn hold_before(&self, id: &str) -> String {
        format!("{}{id}/{}", self.prefix(), self.n)
    }

    fn hold_after(&self, id: &str) -> String {
        format!("{}{id}/{}-after", self.prefix(), self.n)
    }
}

/// No two entries of a run move the same thing: a change has one entry (its saved head or its record), and the HEAD
/// of a worktree is not moved both on its own and with a saved head.
fn check_run(entries: &[RefChange]) -> Result<(), String> {
    let mut names = std::collections::HashSet::new();
    let mut changes = std::collections::HashSet::new();
    let mut worktrees = std::collections::HashSet::new();
    for e in entries {
        let change =
            crate::change::stand_change(&e.name).or_else(|| crate::change::meta_change(&e.name));
        let head = matches!(e.kind, Some(RefKind::Head | RefKind::Stand));
        if !names.insert((
            &e.name,
            (e.kind == Some(RefKind::Head)).then_some(&e.worktree),
        )) || change.is_some_and(|c| !changes.insert(c))
            || head && !worktrees.insert(&e.worktree)
        {
            return Err(format!("two entries move {}", e.name));
        }
    }
    Ok(())
}

pub fn is_oid(s: &str) -> bool {
    s.len() == 40 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    pub id: String,
    pub command: String,
    /// Original caller, absent from records written before 0.8. A resumption never takes ownership.
    pub by: Option<String>,
    pub args: Vec<String>,
    pub started: String,
    pub started_us: u64,
    pub version: String,
    pub worktree: String,
    pub change: String,
    pub state: String,
    pub refs: Vec<RefChange>,
    pub notes: Vec<String>,
    pub undo_of: String,
    pub undone_by: String,
}

impl Record {
    pub fn to_json(&self) -> Value {
        json!({"type": "operation", "schema_version": if self.is_run() {2} else {1}, "id": self.id, "command": self.command, "by": self.by,
               "args": self.args, "started": self.started, "started_us": self.started_us,
               "version": self.version, "worktree": self.worktree, "change": self.change,
               "state": self.state, "refs": self.refs.iter().map(RefChange::to_json).collect::<Vec<_>>(),
               "notes": self.notes, "undo_of": self.undo_of, "undone_by": self.undone_by})
    }

    pub fn parse(text: &str, id: &str) -> Result<Record, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("not JSON: {e}"))?;
        if v.get("type").and_then(Value::as_str) != Some("operation") {
            return Err("not an operation record".into());
        }
        if v.get("id").and_then(Value::as_str) != Some(id) {
            return Err("the id inside differs from the file name".into());
        }
        let text_of = |k: &str| v.get(k).and_then(Value::as_str).unwrap_or("").to_string();
        let list = |k: &str| -> Vec<String> {
            v.get(k)
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(|s| s.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default()
        };
        let refs = v
            .get("refs")
            .and_then(Value::as_array)
            .ok_or("no refs list")?;
        if refs.len() > MAX_REFS {
            return Err(format!("more than {MAX_REFS} refs"));
        }
        let run = match v.get("schema_version").and_then(Value::as_u64) {
            Some(2) if refs.is_empty() => return Err("a run without refs".into()),
            Some(2) => true,
            _ => false,
        };
        let refs: Vec<RefChange> = refs
            .iter()
            .map(|r| RefChange::from_json(r, run))
            .collect::<Result<_, _>>()?;
        if run {
            check_run(&refs)?;
        }
        Ok(Record {
            id: id.to_string(),
            command: text_of("command"),
            by: v
                .get("by")
                .and_then(Value::as_str)
                .filter(|name| crate::change::claim::valid_agent(name) && *name != "unknown")
                .map(str::to_owned),
            args: list("args"),
            started: text_of("started"),
            started_us: v.get("started_us").and_then(Value::as_u64).unwrap_or(0),
            version: text_of("version"),
            worktree: text_of("worktree"),
            change: text_of("change"),
            state: text_of("state"),
            refs,
            notes: list("notes"),
            undo_of: text_of("undo_of"),
            undone_by: text_of("undone_by"),
        })
    }

    /// The ref entries that changed something: completed ones.
    pub fn completed(&self) -> impl Iterator<Item = &RefChange> {
        self.refs.iter().filter(|r| r.state == STATE_COMPLETED)
    }

    /// The record moves a worktree `HEAD`, so its file and holds have their own names.
    pub fn is_head(&self) -> bool {
        !self.is_run() && self.refs.iter().any(|r| r.name == "HEAD")
    }

    /// The record moves the saved head of a change.
    pub fn is_stand(&self) -> bool {
        !self.is_run()
            && self
                .refs
                .iter()
                .any(|r| crate::change::stand_change(&r.name).is_some())
    }

    /// The record of a run that moves several refs.
    pub fn is_run(&self) -> bool {
        self.refs.iter().any(|r| r.kind.is_some())
    }

    pub fn is_undo(&self) -> bool {
        !self.undo_of.is_empty()
    }
}

/// A valid operation id: `<command>-<YYYYMMDD>T<HHMMSS>Z-<hex>` with four or twelve lowercase hex digits.
pub fn valid_id(id: &str) -> bool {
    let Some((head, hex)) = id.rsplit_once("Z-") else {
        return false;
    };
    let Some((cmd, stamp)) = head.rsplit_once('-') else {
        return false;
    };
    id.len() <= 64
        && !cmd.is_empty()
        && cmd.bytes().all(|b| b.is_ascii_lowercase() || b == b'-')
        && stamp.len() == 15
        && stamp.as_bytes()[8] == b'T'
        && stamp
            .bytes()
            .enumerate()
            .all(|(i, b)| i == 8 || b.is_ascii_digit())
        && matches!(hex.len(), 4 | 12)
        && hex.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Seconds since the epoch.
pub fn now_secs() -> u64 {
    now_parts().0
}

fn now_parts() -> (u64, u64) {
    let d = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    (d.as_secs(), d.as_micros() as u64)
}

fn random_hex12() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos(),
    );
    h.write_u32(std::process::id());
    format!("{:012x}", h.finish() & 0x0000_ffff_ffff_ffff)
}

fn stamp(secs: u64) -> String {
    crate::lint_pr_cmd::rfc3339_utc(secs as i64)
        .trim_end_matches('Z')
        .chars()
        .filter(|c| *c != '-' && *c != ':')
        .collect()
}

/// A new operation id for `command` (lower-case words and dashes only).
pub fn new_id(command: &str) -> String {
    let id = format!("{command}-{}Z-{}", stamp(now_parts().0), random_hex12());
    debug_assert!(valid_id(&id), "{id}");
    id
}

/// The operation id of a `sync` run: its time stamp and the first four digits of its suffix.
pub fn id_from_run(command: &str, run_id: &str) -> String {
    let (st, hex) = run_id.split_once("Z-").unwrap_or((run_id, ""));
    let st: String = st.chars().take(15).collect();
    let hex: String = hex.chars().take(4).collect();
    format!("{command}-{st}Z-{hex}")
}

pub fn dir_of(repo: &gix::Repository) -> PathBuf {
    repo.common_dir().join("stw").join("journal")
}

pub(crate) fn ensure_dir(dir: &Path, create: bool) -> std::io::Result<bool> {
    ensure_dir_with(dir, create, |d| {
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        std::os::unix::fs::DirBuilderExt::mode(&mut b, 0o700);
        b.create(d)
    })
}

fn ensure_dir_with(
    dir: &Path,
    create: bool,
    mut make: impl FnMut(&Path) -> std::io::Result<()>,
) -> std::io::Result<bool> {
    let parent = dir.parent().expect("the journal directory has a parent");
    for d in [parent, dir] {
        match std::fs::symlink_metadata(d) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => {
                return Err(std::io::Error::other(format!(
                    "{} is not a plain directory",
                    d.display()
                )))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && create => {
                match make(d) {
                    Ok(()) => {}
                    Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                    Err(e) => {
                        return Err(std::io::Error::new(
                            e.kind(),
                            format!("{}: {e}", d.display()),
                        ))
                    }
                }
                match std::fs::symlink_metadata(d) {
                    Ok(m) if m.is_dir() => {}
                    Ok(_) => {
                        return Err(std::io::Error::other(format!(
                            "{} is not a plain directory",
                            d.display()
                        )))
                    }
                    Err(e) => {
                        return Err(std::io::Error::new(
                            e.kind(),
                            format!("{}: {e}", d.display()),
                        ))
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(e) => {
                return Err(std::io::Error::new(
                    e.kind(),
                    format!("{}: {e}", d.display()),
                ))
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod directory_race_tests {
    use super::*;

    #[test]
    fn another_creator_of_each_directory_is_accepted() {
        for race_parent in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let stw = root.path().join("stw");
            let journal = stw.join("journal");
            if !race_parent {
                std::fs::create_dir(&stw).unwrap();
            }
            let mut raced = false;
            let result = ensure_dir_with(&journal, true, |path| {
                std::fs::create_dir(path)?;
                if !raced {
                    raced = true;
                    return Err(std::io::ErrorKind::AlreadyExists.into());
                }
                Ok(())
            });
            assert!(result.unwrap());
            assert!(raced);
            assert!(std::fs::symlink_metadata(&journal).unwrap().is_dir());
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_inserted_during_creation_is_refused() {
        for race_parent in [true, false] {
            let root = tempfile::tempdir().unwrap();
            let stw = root.path().join("stw");
            let journal = stw.join("journal");
            let outside = root.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            if !race_parent {
                std::fs::create_dir(&stw).unwrap();
            }
            let error = ensure_dir_with(&journal, true, |path| {
                std::os::unix::fs::symlink(&outside, path)?;
                Err(std::io::ErrorKind::AlreadyExists.into())
            })
            .unwrap_err();
            assert!(
                error.to_string().contains("not a plain directory"),
                "{error}"
            );
        }
    }
}

/// The ids that have a record file, sorted by the start time stored in the record (then by id).
pub fn list(repo: &gix::Repository) -> Result<Vec<Record>, String> {
    list_checked(repo).map(|(records, _)| records)
}

/// `list`, and the damaged records that were skipped (a message each: id and reason). One damaged record never
/// hides the others.
pub fn list_checked(repo: &gix::Repository) -> Result<(Vec<Record>, Vec<String>), String> {
    let dir = dir_of(repo);
    match ensure_dir(&dir, false) {
        Ok(true) => {}
        Ok(false) => return Ok((Vec::new(), Vec::new())),
        Err(e) => return Err(format!("{}: {e}", dir.display())),
    }
    let mut damaged = Vec::new();
    let mut out = Vec::new();
    for e in std::fs::read_dir(&dir).map_err(|e| format!("{}: {e}", dir.display()))? {
        let e = e.map_err(|e| format!("{}: {e}", dir.display()))?;
        let name = e.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|n| {
                n.strip_suffix(REFS_SUFFIX)
                    .or_else(|| n.strip_suffix(HEAD_SUFFIX))
                    .or_else(|| n.strip_suffix(STAND_SUFFIX))
                    .or_else(|| n.strip_suffix(".json"))
            })
            .filter(|i| valid_id(i))
        else {
            continue;
        };
        match load(repo, id) {
            Ok(Some(r)) => out.push(r),
            Ok(None) => {}
            Err(e) => damaged.push(e),
        }
    }
    out.sort_by(|a, b| (a.started_us, &a.id).cmp(&(b.started_us, &b.id)));
    Ok((out, damaged))
}

pub fn load(repo: &gix::Repository, id: &str) -> Result<Option<Record>, String> {
    use std::io::Read;
    if !valid_id(id) {
        return Err(format!("{id} is not an operation id"));
    }
    let mut path = dir_of(repo).join(format!("{id}.json"));
    for suffix in [HEAD_SUFFIX, STAND_SUFFIX, REFS_SUFFIX] {
        if std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound)
        {
            path = dir_of(repo).join(format!("{id}{suffix}"));
        }
    }
    match std::fs::symlink_metadata(&path) {
        Ok(m) if m.is_file() => {}
        Ok(_) => return Err(format!("{id}: the record is not a plain file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    }
    let mut text = String::new();
    std::fs::File::open(&path)
        .and_then(|f| f.take(MAX_RECORD_BYTES + 1).read_to_string(&mut text))
        .map_err(|e| format!("cannot read the record {id}: {e}"))?;
    if text.len() as u64 > MAX_RECORD_BYTES {
        return Err(format!("{id}: the record is larger than 4 MiB"));
    }
    Record::parse(&text, id)
        .and_then(|rec| {
            let named = path.to_string_lossy().ends_with(REFS_SUFFIX);
            if rec.is_run() == named {
                Ok(Some(rec))
            } else {
                Err("the file name does not fit the record".into())
            }
        })
        .map_err(|e| format!("{id}: {e}"))
}

/// The file name of a record.
fn record_file(rec: &Record) -> String {
    let suffix = if rec.is_run() {
        REFS_SUFFIX
    } else if rec.is_head() {
        HEAD_SUFFIX
    } else if rec.is_stand() {
        STAND_SUFFIX
    } else {
        ".json"
    };
    format!("{}{suffix}", rec.id)
}

/// The prefix of the holds of a record entry that names `name`.
pub fn hold_prefix(name: &str) -> &'static str {
    if name == "HEAD" {
        HEAD_HOLD_PREFIX
    } else {
        HOLD_PREFIX
    }
}

/// The hold ref of the old value of entry `n` of a record that is no run.
pub fn hold_before(id: &str, n: u32, name: &str) -> String {
    format!("{}{id}/{n}", hold_prefix(name))
}

/// The hold ref of the new value of entry `n` of a record that is no run.
pub fn hold_after(id: &str, n: u32, name: &str) -> String {
    format!("{}{id}/{n}-after", hold_prefix(name))
}

/// The objects of a run are what their kind says: a record blob for `meta`, a commit for every other one. An object
/// that is gone is for the command to report.
pub fn check_objects(repo: &gix::Repository, entries: &[RefChange]) -> Result<(), String> {
    for entry in entries {
        let Some(kind) = entry.kind else { continue };
        let wanted = match kind {
            RefKind::Meta => gix::objs::Kind::Blob,
            _ => gix::objs::Kind::Commit,
        };
        for value in [&entry.before, &entry.after].into_iter().flatten() {
            let found = repo.try_find_header(oid_of(value)?);
            if let Some(header) = found.map_err(|e| e.to_string())? {
                if header.kind() != wanted {
                    return Err(format!(
                        "{} does not name a {wanted} in {}",
                        entry.name, value
                    ));
                }
            }
        }
    }
    Ok(())
}

/// Create the ref `name` at `oid` if it does not exist; an existing ref at the same value is fine.
pub fn create_hold(repo: &gix::Repository, name: &str, oid: ObjectId) -> Result<(), String> {
    let full: gix::refs::FullName = name
        .try_into()
        .map_err(|e: gix::refs::name::Error| e.to_string())?;
    if let Some(r) = repo.try_find_reference(&full).map_err(|e| e.to_string())? {
        return match r.target() {
            gix::refs::TargetRef::Object(o) if o == oid => Ok(()),
            _ => Err(format!("{name} exists with another value")),
        };
    }
    // a reflog lists commits: the blob of a change record is held by the ref alone
    let commit =
        repo.find_header(oid).map_err(|e| e.to_string())?.kind() == gix::objs::Kind::Commit;
    repo.edit_reference(RefEdit {
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: commit,
                message: "stw journal hold".into(),
            },
            expected: PreviousValue::MustNotExist,
            new: Target::Object(oid),
        },
        name: full,
        deref: false,
    })
    .map(|_| ())
    .map_err(|e| e.to_string())
}

fn drop_hold(repo: &gix::Repository, name: &str) {
    let Ok(full) = gix::refs::FullName::try_from(name) else {
        return;
    };
    if let Ok(Some(r)) = repo.try_find_reference(&full) {
        if let gix::refs::TargetRef::Object(o) = r.target() {
            let _ = repo.edit_reference(RefEdit {
                change: Change::Delete {
                    expected: PreviousValue::MustExistAndMatch(Target::Object(o.to_owned())),
                    log: RefLog::AndReference,
                },
                name: full,
                deref: false,
            });
        }
    }
}

fn oid_of(s: &str) -> Result<ObjectId, String> {
    ObjectId::from_hex(s.as_bytes()).map_err(|e| e.to_string())
}

/// The journal of one operation in one repository.
pub struct Journal {
    dir: PathBuf,
    pub rec: Record,
    written: bool,
}

impl Journal {
    /// A journal for `command` that ran in `worktree`; nothing is written before the first entry.
    pub fn begin(
        repo: &gix::Repository,
        id: String,
        command: &str,
        worktree: &Path,
        undo_of: &str,
    ) -> Journal {
        remember_return(command, &id);
        let (secs, us) = now_parts();
        Journal {
            dir: dir_of(repo),
            rec: Record {
                id,
                command: command.to_string(),
                by: crate::change::claim::claim_agent(None)
                    .ok()
                    .filter(|name| name != "unknown"),
                args: std::env::args().skip(1).take(32).collect(),
                started: crate::lint_pr_cmd::rfc3339_utc(secs as i64),
                started_us: us,
                version: crate::version::full(),
                worktree: crate::output::p2s(worktree),
                change: String::new(),
                state: STATE_PREPARED.into(),
                refs: Vec::new(),
                notes: Vec::new(),
                undo_of: undo_of.to_string(),
                undone_by: String::new(),
            },
            written: false,
        }
    }

    /// Reopen a record that exists (an `undo` that finishes, the target that gets `undone_by`).
    pub fn from_record(repo: &gix::Repository, rec: Record) -> Journal {
        remember_return(&rec.command, &rec.id);
        Journal {
            dir: dir_of(repo),
            rec,
            written: true,
        }
    }

    pub fn id(&self) -> &str {
        &self.rec.id
    }

    /// Hold the old value, then record the planned change of `name` as `prepared`. Returns the entry index. When the
    /// record cannot be written the hold is removed again.
    pub fn prepare_ref(
        &mut self,
        repo: &gix::Repository,
        name: &str,
        before: Option<ObjectId>,
        planned_after: Option<ObjectId>,
        moved: bool,
        worktree: &str,
    ) -> Result<usize, String> {
        let n = self.rec.refs.len() as u32 + 1;
        let hold = hold_before(&self.rec.id, n, name);
        if let Some(b) = before {
            create_hold(repo, &hold, b)?;
        }
        self.rec.refs.push(RefChange {
            kind: None,
            n,
            name: name.to_string(),
            before: before.map(|o| o.to_string()),
            after: planned_after.map(|o| o.to_string()),
            state: STATE_PREPARED.into(),
            moved,
            worktree: worktree.to_string(),
        });
        if let Err(e) = self.write() {
            self.rec.refs.pop();
            drop_hold(repo, &hold);
            return Err(e);
        }
        Ok(self.rec.refs.len() - 1)
    }

    /// Hold the old values of all entries, then record them in ONE write: a record with only a part of the entries
    /// never exists (a kill in between leaves holds and no record). On an error the holds are removed again.
    pub fn prepare_refs(
        &mut self,
        repo: &gix::Repository,
        entries: &[Planned],
    ) -> Result<(), String> {
        let first = self.rec.refs.len();
        let mut made: Vec<String> = Vec::new();
        for (k, p) in entries.iter().enumerate() {
            let n = (first + k) as u32 + 1;
            let prefix = p.kind.map_or(hold_prefix(&p.name), |_| HOLD_PREFIX);
            if let Some(b) = p.before {
                let hold = format!("{prefix}{}/{n}", self.rec.id);
                if let Err(e) = create_hold(repo, &hold, b) {
                    for h in made {
                        drop_hold(repo, &h);
                    }
                    return Err(e);
                }
                made.push(hold);
            }
            kill_point("between-prepare");
            self.rec.refs.push(RefChange {
                kind: p.kind,
                n,
                name: p.name.clone(),
                before: p.before.map(|o| o.to_string()),
                after: p.after.map(|o| o.to_string()),
                state: STATE_PREPARED.into(),
                moved: p.moved,
                worktree: p.worktree.clone(),
            });
        }
        if let Err(e) = self.write() {
            self.rec.refs.truncate(first);
            for h in made {
                drop_hold(repo, &h);
            }
            return Err(e);
        }
        Ok(())
    }

    /// Record the outcome of entry `i`; a completed entry holds its new value.
    pub fn finish_ref(
        &mut self,
        repo: &gix::Repository,
        i: usize,
        state: &str,
        after: Option<ObjectId>,
    ) -> Result<(), String> {
        if state == STATE_COMPLETED {
            if let Some(a) = after {
                create_hold(repo, &self.rec.refs[i].hold_after(&self.rec.id), a)?;
            }
        }
        let e = &mut self.rec.refs[i];
        e.state = state.into();
        if state != STATE_FAILED || after.is_some() {
            e.after = after.map(|o| o.to_string());
        }
        self.write()
    }

    /// Record in ONE write that the `prepared` entries of the ref transaction are written, so a rerun knows it also
    /// when those refs move again.
    pub fn mark_written(&mut self, repo: &gix::Repository) -> Result<(), String> {
        for i in 0..self.rec.refs.len() {
            let entry = &self.rec.refs[i];
            if entry.state != STATE_PREPARED || !entry.in_transaction() {
                continue;
            }
            if let Some(after) = &entry.after {
                let after = oid_of(after)?;
                create_hold(repo, &entry.hold_after(&self.rec.id), after)?;
            }
            self.rec.refs[i].state = STATE_COMPLETED.into();
        }
        self.write()
    }

    /// Record that every `prepared` entry is done, with the holds of the new values, and the state of the whole
    /// operation, in ONE write.
    pub fn complete(&mut self, repo: &gix::Repository) -> Result<(), String> {
        for i in 0..self.rec.refs.len() {
            if self.rec.refs[i].state != STATE_PREPARED {
                continue;
            }
            if let Some(after) = &self.rec.refs[i].after {
                let after = oid_of(after)?;
                create_hold(repo, &self.rec.refs[i].hold_after(&self.rec.id), after)?;
            }
            self.rec.refs[i].state = STATE_COMPLETED.into();
        }
        self.finish()
    }

    /// Close the operation: nothing of it was written.
    pub fn fail(&mut self) -> Result<(), String> {
        for entry in &mut self.rec.refs {
            if entry.state == STATE_PREPARED {
                entry.state = STATE_FAILED.into();
            }
        }
        self.set_state(STATE_FAILED)
    }

    pub fn note(&mut self, text: impl Into<String>) -> Result<(), String> {
        self.rec.notes.push(text.into());
        self.write()
    }

    /// The state of the whole operation: completed when an entry completed, failed when none did.
    pub fn finish(&mut self) -> Result<(), String> {
        self.rec.state = if self.rec.refs.is_empty()
            || self.rec.refs.iter().any(|r| r.state == STATE_COMPLETED)
        {
            STATE_COMPLETED
        } else {
            STATE_FAILED
        }
        .into();
        self.write()
    }

    pub fn set_state(&mut self, state: &str) -> Result<(), String> {
        self.rec.state = state.into();
        self.write()
    }

    pub fn set_undone_by(&mut self, by: &str) -> Result<(), String> {
        self.rec.undone_by = by.into();
        self.write()
    }

    /// Replace the record file atomically; the first write refuses an existing file.
    pub fn write(&mut self) -> Result<(), String> {
        let id = &self.rec.id;
        let fail =
            |what: &str, e: std::io::Error| format!("journal {what} {}: {e}", self.dir.display());
        ensure_dir(&self.dir, true).map_err(|e| fail("directory", e))?;
        let path = self.dir.join(record_file(&self.rec));
        let tmp = self.dir.join(format!("{id}.json.tmp"));
        let mut text = serde_json::to_vec(&self.rec.to_json()).expect("JSON value serializes");
        text.push(b'\n');
        match std::fs::remove_file(&tmp) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(fail("temporary file", e)),
        }
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut opts, 0o600);
        let mut f = opts.open(&tmp).map_err(|e| fail("temporary file", e))?;
        let wrote = f.write_all(&text).and_then(|()| sync_file(&f));
        drop(f);
        if let Err(e) = wrote {
            let _ = std::fs::remove_file(&tmp);
            return Err(fail("write", e));
        }
        let placed = if self.written {
            std::fs::rename(&tmp, &path)
        } else {
            match std::fs::hard_link(&tmp, &path) {
                Ok(()) => std::fs::remove_file(&tmp),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(format!("operation id {id} is already used"));
                }
                Err(_) if !path.exists() => std::fs::rename(&tmp, &path),
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(fail("record", e));
                }
            }
        };
        if let Err(e) = placed {
            let _ = std::fs::remove_file(&tmp);
            return Err(fail("record", e));
        }
        self.written = true;
        #[cfg(unix)]
        std::fs::File::open(&self.dir)
            .and_then(|d| sync_file(&d))
            .map_err(|e| fail("directory fsync of", e))?;
        Ok(())
    }
}

/// Drop the records older than `RETAIN_DAYS` days that are not among the newest `RETAIN_MIN`, with their holds.
/// Best effort: a failure leaves the record in place. Returns the ids removed.
pub fn retain(repo: &gix::Repository, now_secs: u64) -> Vec<String> {
    let Ok(all) = list(repo) else {
        return Vec::new();
    };
    sweep_orphan_holds(repo, &all, now_secs);
    let limit = now_secs.saturating_sub(RETAIN_DAYS * 86_400) * 1_000_000;
    let mut gone = Vec::new();
    let keep_from = all.len().saturating_sub(RETAIN_MIN);
    let needed = needed_by_kept(&all, keep_from, limit);
    for rec in all.iter().take(keep_from) {
        if rec.started_us >= limit || needed.contains(rec.id.as_str()) {
            continue;
        }
        for r in &rec.refs {
            drop_hold(repo, &r.hold_before(&rec.id));
            drop_hold(repo, &r.hold_after(&rec.id));
        }
        if std::fs::remove_file(dir_of(repo).join(record_file(rec))).is_ok() {
            gone.push(rec.id.clone());
        }
    }
    gone
}

/// The ids of records that a kept `undo` or `redo` record names (`undo_of`), and the ones those name in turn: the
/// operation of a kept undo and the undo of a kept redo stay, so an interrupted run can be finished and a redo finds the
/// operation behind it. A record is kept when it is among the newest `RETAIN_MIN` or younger than the limit.
fn needed_by_kept(
    all: &[Record],
    keep_from: usize,
    limit_us: u64,
) -> std::collections::HashSet<&str> {
    let by_id: std::collections::HashMap<&str, &Record> =
        all.iter().map(|r| (r.id.as_str(), r)).collect();
    let mut needed = std::collections::HashSet::new();
    let mut work: Vec<&Record> = all
        .iter()
        .enumerate()
        .filter(|(i, r)| *i >= keep_from || r.started_us >= limit_us)
        .map(|(_, r)| r)
        .collect();
    while let Some(r) = work.pop() {
        if r.undo_of.is_empty() {
            continue;
        }
        if let Some(t) = by_id.get(r.undo_of.as_str()) {
            if needed.insert(t.id.as_str()) {
                work.push(t);
            }
        }
    }
    needed
}

/// A parsed object id of a record value.
pub fn parse_oid(s: &str) -> Result<ObjectId, String> {
    oid_of(s)
}

/// Hold refs of an operation that has no record (a kill between the holds and the record) and is more than a day old.
fn sweep_orphan_holds(repo: &gix::Repository, records: &[Record], now_secs: u64) {
    let Ok(platform) = repo.references() else {
        return;
    };
    let prefixed = |prefix: &str| {
        platform
            .prefixed(prefix)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
    };
    let iter = prefixed(HOLD_PREFIX).chain(prefixed(HEAD_HOLD_PREFIX));
    let cutoff = stamp(now_secs.saturating_sub(86_400));
    let mut orphans = Vec::new();
    for r in iter {
        let name = r.name().as_bstr().to_string();
        let Some(id) = name
            .strip_prefix(HOLD_PREFIX)
            .or_else(|| name.strip_prefix(HEAD_HOLD_PREFIX))
            .and_then(|rest| rest.split('/').next())
        else {
            continue;
        };
        if !valid_id(id) || records.iter().any(|rec| rec.id == id) {
            continue;
        }
        let dir = dir_of(repo);
        if dir.join(format!("{id}.json")).exists()
            || dir.join(format!("{id}{HEAD_SUFFIX}")).exists()
            || dir.join(format!("{id}{STAND_SUFFIX}")).exists()
            || dir.join(format!("{id}{REFS_SUFFIX}")).exists()
        {
            continue; // a damaged record still owns its holds
        }
        let id_stamp = id
            .rsplit_once('-')
            .and_then(|(h, _)| h.rsplit_once('-'))
            .map(|(_, s)| s);
        if id_stamp.is_some_and(|s| s < cutoff.as_str()) {
            orphans.push(name);
        }
    }
    for name in orphans {
        drop_hold(repo, &name);
    }
}

// A resumed undo uses the original journal ID, including across all stack members.
thread_local! {
    static RETURN_OPERATION: std::cell::RefCell<Option<(String, String)>> = const { std::cell::RefCell::new(None) };
}

fn remember_return(command: &str, operation: &str) {
    if matches!(command, "undo" | "redo") {
        RETURN_OPERATION
            .with(|active| active.replace(Some((command.to_owned(), operation.to_owned()))));
    }
}

pub(crate) fn return_operation() -> Option<(String, String)> {
    RETURN_OPERATION.with(|active| active.borrow().clone())
}
