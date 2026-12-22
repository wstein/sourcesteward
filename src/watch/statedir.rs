//! The state directory of a watcher: its id and default place, SHA-256 for the id, the freshness window of `--status`.
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::Serialize;

use super::event::format_utc;
use super::state::State;
use super::WatchError;

/// Prefix of the text the workspace id hashes. It differs from the Go watcher's `stw-watch-v1`, so a Go state directory
/// and a Rust one never share a path (D-20261119-05: new format, new baseline).
pub const ID_PREFIX: &str = "stw-watch-rs1\n";

pub use crate::sha256::{digest as sha256, hex as sha256_hex};

/// What the workspace id is made of: the canonical workspace root, or the list of repositories (`OWNER/NAME`).
pub enum IdSource<'a> {
    Workspace(&'a str),
    Repos(&'a [String]),
    /// `stw watch --changes`: the common Git directory and the selection (`--for`, `--change`, `--topic`, `--wi`), because
    /// the cursors belong to what one run reports.
    Changes(&'a str, &'a str),
}

/// The first 16 hex digits of SHA-256 over `ID_PREFIX`, the host and either `workspace:ROOT` or `repos:` followed by the
/// lower-cased, de-duplicated, sorted repositories joined with `\n`.
pub fn workspace_id(host: &str, source: IdSource<'_>) -> String {
    let mut text = format!("{ID_PREFIX}{host}\n");
    match source {
        IdSource::Workspace(root) => {
            text.push_str("workspace:");
            text.push_str(root);
        }
        IdSource::Repos(repos) => {
            let list: BTreeSet<String> = repos.iter().map(|r| r.to_lowercase()).collect();
            text.push_str("repos:");
            text.push_str(&list.into_iter().collect::<Vec<_>>().join("\n"));
        }
        IdSource::Changes(git_dir, selection) => {
            text.push_str("changes:");
            text.push_str(git_dir);
            text.push('\n');
            text.push_str(selection);
        }
    }
    sha256_hex(text.as_bytes())[..16].to_string()
}

/// `$XDG_STATE_HOME/stw/watch/<id>`, else `$HOME/.local/state/stw/watch/<id>`. An empty or missing value counts as unset.
pub fn default_state_dir(id: &str, xdg_state_home: Option<&str>, home: Option<&str>) -> PathBuf {
    let base = match xdg_state_home.filter(|x| !x.is_empty()) {
        Some(x) => PathBuf::from(x),
        None => PathBuf::from(home.unwrap_or(""))
            .join(".local")
            .join("state"),
    };
    base.join("stw").join("watch").join(id)
}

/// The age below which a heartbeat counts as alive: `max(3 x interval, 180)` seconds.
pub fn status_freshness_seconds(interval_seconds: u64) -> u64 {
    interval_seconds.saturating_mul(3).max(180)
}

// ---------------------------------------------------------------------------------------------------------------------
// The directory itself: creation and refusal, atomic files, heartbeat, state.json, the status report.

/// A path without `.` and `..` components, resolved lexically (like Go's `filepath.Clean`).
pub fn clean_path(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    // `..` above the root stays at the root
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

/// Creates `dir` (mode 0700, also the missing parents) or accepts an existing 0700 one. Refused (and nothing created) are:
/// a relative path, a directory inside a Git work tree (a `.git` entry in it or above it) or below a `.stw` directory, found
/// after the symbolic links of the deepest existing ancestor are resolved, and an existing directory with another mode.
pub fn ensure_state_dir(dir: &Path) -> Result<(), WatchError> {
    if !dir.is_absolute() {
        return Err(WatchError::StateDirUsage);
    }
    let dir = clean_path(dir);
    // Resolve the deepest existing ancestor so a symbolic link into a work tree is seen.
    let mut existing = dir.clone();
    let mut rest: Vec<std::ffi::OsString> = Vec::new();
    while std::fs::symlink_metadata(&existing).is_err() {
        match (
            existing.file_name().map(|n| n.to_os_string()),
            existing.parent(),
        ) {
            (Some(name), Some(parent)) => {
                rest.push(name);
                existing = parent.to_path_buf();
            }
            _ => break,
        }
    }
    let mut resolved = std::fs::canonicalize(&existing)
        .map_err(|e| WatchError::Io(format!("cannot resolve {}: {e}", existing.display())))?;
    for name in rest.iter().rev() {
        resolved.push(name);
    }
    let mut p = resolved.as_path();
    loop {
        if p.file_name().is_some_and(|n| n == ".stw")
            || std::fs::symlink_metadata(p.join(".git")).is_ok()
        {
            return Err(WatchError::InsideWorkTree(resolved.display().to_string()));
        }
        match p.parent() {
            Some(parent) => p = parent,
            None => break,
        }
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&resolved)
        .map_err(|e| WatchError::Io(format!("cannot create {}: {e}", resolved.display())))?;
    let meta = std::fs::metadata(&resolved)
        .map_err(|e| WatchError::Io(format!("cannot read {}: {e}", resolved.display())))?;
    if !meta.is_dir() {
        return Err(WatchError::Io(format!(
            "{} is not a directory",
            resolved.display()
        )));
    }
    let mode = meta.permissions().mode() & 0o777;
    if mode != 0o700 {
        return Err(WatchError::StateDirMode(format!(
            "{} has mode {mode:o}",
            resolved.display()
        )));
    }
    Ok(())
}

/// Flushes a directory entry (a created or renamed file) to disk.
pub fn sync_dir(dir: &Path) -> Result<(), WatchError> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| WatchError::Io(format!("cannot sync {}: {e}", dir.display())))
}

/// Writes `dir/name` with mode 0600 atomically: a temporary file, fsync, rename, fsync of the directory. A reader sees the old
/// or the new content, never a mix; a failure leaves no temporary file behind.
pub fn write_atomic(dir: &Path, name: &str, data: &[u8]) -> Result<(), WatchError> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let tmp = dir.join(format!(
        "{name}.tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let target = dir.join(name);
    let result = (|| -> std::io::Result<()> {
        let mut f = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(data)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, &target)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(WatchError::Io(format!(
            "cannot write {}: {e}",
            target.display()
        )));
    }
    sync_dir(dir)
}

/// File names inside the state directory.
pub const STATE_NAME: &str = "state.json";
pub const HEARTBEAT_NAME: &str = "heartbeat";

/// The line `RFC3339 pid mode` of the last completed cycle.
pub fn write_heartbeat(dir: &Path, now_secs: i64, pid: u32, mode: &str) -> Result<(), WatchError> {
    write_atomic(
        dir,
        HEARTBEAT_NAME,
        format!("{} {pid} {mode}\n", format_utc(now_secs)).as_bytes(),
    )
}

/// The last heartbeat as read from the file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heartbeat {
    pub time: String,
    pub age_seconds: u64,
    pub pid: u32,
    pub mode: String,
}

/// Reads the heartbeat. `Ok(None)`: no file, or a file that is not three fields with a valid time and pid.
pub fn read_heartbeat(dir: &Path, now_secs: i64) -> Result<Option<Heartbeat>, WatchError> {
    let path = dir.join(HEARTBEAT_NAME);
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => return Ok(None),
        Err(e) => {
            return Err(WatchError::Io(format!(
                "cannot read {}: {e}",
                path.display()
            )))
        }
    };
    let f: Vec<&str> = raw.split_whitespace().collect();
    let [time, pid, mode] = f[..] else {
        return Ok(None);
    };
    let (Some(t), Ok(pid)) = (crate::github::parse_utc(time), pid.parse::<u32>()) else {
        return Ok(None);
    };
    Ok(Some(Heartbeat {
        time: time.to_string(),
        age_seconds: u64::try_from(now_secs.saturating_sub(t)).unwrap_or(0),
        pid,
        mode: mode.to_string(),
    }))
}

/// Reads `state.json`: `Ok(None)` when the file is missing, `CorruptState` when it cannot be used.
pub fn load_state(dir: &Path) -> Result<Option<State>, WatchError> {
    let path = dir.join(STATE_NAME);
    let raw = match std::fs::read(&path) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => {
            return Err(WatchError::Io(format!(
                "cannot read {}: {e}",
                path.display()
            )))
        }
    };
    State::decode(&raw)
        .map(Some)
        .map_err(|e| WatchError::CorruptState(format!("{STATE_NAME}: {e}")))
}

/// Writes `state.json` atomically.
pub fn save_state(dir: &Path, state: &State) -> Result<(), WatchError> {
    write_atomic(dir, STATE_NAME, &state.encode())
}

/// One watched repository in the status report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusRepo {
    pub repo: String,
    pub last_ok: Option<String>,
    pub age_seconds: Option<u64>,
    pub failures: u64,
    pub open_error: Option<String>,
}

/// The heartbeat part of the status report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StatusHeartbeat {
    pub time: String,
    pub age_seconds: u64,
    pub pid: u32,
}

/// The `--status --json` object: liveness of the watcher that owns the directory, read from the directory only (no
/// network, no lock taken, nothing written).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Status {
    pub schema_version: u32,
    pub state_dir: String,
    pub heartbeat: Option<StatusHeartbeat>,
    pub fresh: bool,
    pub interval_seconds: u64,
    pub seq: u64,
    pub lock_held: bool,
    pub repos: Vec<StatusRepo>,
    /// The pid the lock holder recorded (not part of the JSON).
    #[serde(skip)]
    pub lock_pid: Option<u32>,
}

/// Reads the status of `dir` at `now_secs`. A missing directory, state or heartbeat is not an error: the result is simply not
/// fresh. A corrupt `state.json` or journal is `CorruptState`.
pub fn read_status(dir: &Path, now_secs: i64) -> Result<Status, WatchError> {
    if !dir.is_absolute() {
        return Err(WatchError::StateDirUsage);
    }
    let mut s = Status {
        schema_version: 1,
        state_dir: dir.display().to_string(),
        heartbeat: None,
        fresh: false,
        interval_seconds: 60,
        seq: 0,
        lock_held: false,
        repos: Vec::new(),
        lock_pid: None,
    };
    if let Some(st) = load_state(dir)? {
        if st.interval_seconds > 0 {
            s.interval_seconds = st.interval_seconds;
        }
        for r in st.repos.iter().flatten() {
            let mut sr = StatusRepo {
                repo: r.clone(),
                last_ok: None,
                age_seconds: None,
                failures: 0,
                open_error: None,
            };
            if let Some(rs) = st.repo.get(r).filter(|rs| !rs.last_ok.is_empty()) {
                if let Some(t) = crate::github::parse_utc(&rs.last_ok) {
                    sr.last_ok = Some(rs.last_ok.clone());
                    sr.age_seconds = Some(u64::try_from(now_secs.saturating_sub(t)).unwrap_or(0));
                }
            }
            if let Some(h) = st.health.get(r) {
                sr.failures = h.failures;
                if h.error_open && !h.last_code.is_empty() {
                    sr.open_error = Some(h.last_code.clone());
                }
            }
            s.repos.push(sr);
        }
    }
    let journal = dir.join(crate::watch::journal::JOURNAL_NAME);
    if journal.exists() {
        s.seq = crate::watch::journal::scan(&journal, &mut |_| {})?.tail;
    }
    if let Some(pid) = crate::watch::lock::holder(dir) {
        s.lock_held = true;
        s.lock_pid = pid;
    }
    if let Some(hb) = read_heartbeat(dir, now_secs)? {
        s.fresh = hb.age_seconds < status_freshness_seconds(s.interval_seconds);
        s.heartbeat = Some(StatusHeartbeat {
            time: hb.time,
            age_seconds: hb.age_seconds,
            pid: hb.pid,
        });
    }
    Ok(s)
}
