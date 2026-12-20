//! Where a change lives, in the layout of the accepted spike (`spikes/stw/change`), so that a change the
//! spike made stays readable:
//!
//! - `refs/stw/changes/<id>/head` (commit), `meta` (blob: an append-only list of facts), `pred/<n>`;
//! - `refs/stw/recovery/<id>/...` for a closed change;
//! - `<repo>/.worktrees/.trash/<id>-<UTC date>`: the worktree that a close moved there (see `trash.rs`);
//!   older closings left `<common>/stw/changes/<id>.ignored/`, copies of the ignored files they removed.
//! - `<common>/stw/changes/<id>.json`: worktree path and the head stw wrote last (local, not portable);
//! - `<worktree git dir>/stw-change-marker`: `stw-change`, id, common dir, and for a slot its name.
//!
//! Refs and objects are written with gix; only the worktree itself is created by `git`.
use std::collections::BTreeSet;
use std::fs;
use std::io::{Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gix::refs::transaction::{Change as RefChange, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::{FullName, Target};
use gix::ObjectId;
use serde_json::{json, Map, Value};

use super::{id, Refusal, Result};

pub const LIVE: &str = "refs/stw/changes/";
pub const CLOSED: &str = "refs/stw/recovery/";
const MARKER: &str = "stw-change-marker";

/// The key that local records written before the rename carry for the checkout. It is data: read as `worktree`,
/// and every write of the record puts `worktree` only.
const LEGACY_WORKTREE_KEY: &str = "workspace";

fn read_local(bytes: &[u8]) -> serde_json::Result<Map<String, Value>> {
    let mut doc: Map<String, Value> = serde_json::from_slice(bytes)?;
    if let Some(path) = doc.remove(LEGACY_WORKTREE_KEY) {
        doc.entry("worktree").or_insert(path);
    }
    Ok(doc)
}

/// One repository: `repo` is opened at the current worktree, `main` is the main work tree.
pub struct Ctx {
    pub repo: gix::Repository,
    pub common: PathBuf,
    pub top: PathBuf,
    pub main: PathBuf,
    pub(super) status_reads: bool,
}

/// The main work tree of the repository. The git dir of a submodule (`.git/modules/<path>`) names it in
/// `core.worktree` of its own config; from a linked worktree `main_repo()` does not follow that, so it is read here.
fn main_work_tree(repo: &gix::Repository, common: &Path) -> Option<PathBuf> {
    let named =
        gix::config::File::from_path_no_includes(common.join("config"), gix::config::Source::Local)
            .ok()
            .and_then(|cfg| cfg.string("core.worktree").map(|v| v.to_string()));
    if let Some(named) = named {
        let path = common.join(named);
        if let Ok(path) = path.canonicalize() {
            if path.is_dir() {
                return Some(path);
            }
        }
    }
    repo.main_repo().ok()?.workdir()?.canonicalize().ok()
}

impl Ctx {
    pub fn open(dir: &Path) -> Result<Ctx> {
        let not_a_repository = || {
            Refusal::usage(
                "not-a-repository",
                format!("no repository with a work tree at {}", dir.display()),
                "stw change -C PATH",
            )
        };
        let found = crate::repo::discover::discover(dir).ok_or_else(not_a_repository)?;
        let top = found
            .workdir()
            .ok_or_else(not_a_repository)?
            .canonicalize()?;
        let repo = crate::repo::open(&top)?;
        let common = repo.common_dir().canonicalize()?;
        let main = main_work_tree(&repo, &common).ok_or_else(not_a_repository)?;
        Ok(Ctx {
            repo,
            common,
            top,
            main,
            status_reads: false,
        })
    }

    pub(super) fn open_for_status(dir: &Path) -> Result<Self> {
        let mut ctx = Self::open(dir)?;
        ctx.status_reads = true;
        Ok(ctx)
    }

    fn read_text(&self, path: &Path) -> std::io::Result<String> {
        if self.status_reads {
            String::from_utf8(read_status_file(path)?).map_err(std::io::Error::other)
        } else {
            fs::read_to_string(path)
        }
    }

    /// `<common>/stw/changes`; a symbolic link as `stw` or `changes` is refused.
    pub fn local_dir(&self) -> Result<PathBuf> {
        let stw = self.common.join("stw");
        let dir = stw.join("changes");
        for path in [&stw, &dir] {
            if path.symlink_metadata().is_ok_and(|m| m.is_symlink()) {
                return Err(Refusal::new(
                    "unsafe-path",
                    format!("{} is a symbolic link", path.display()),
                    "stw change",
                ));
            }
        }
        Ok(dir)
    }

    pub fn worktrees(&self) -> PathBuf {
        self.main.join(".worktrees")
    }

    pub fn reference(&self, name: &str) -> Result<Option<ObjectId>> {
        match self.repo.try_find_reference(name)? {
            None => Ok(None),
            Some(found) => found.try_id().map(|i| Some(i.detach())).ok_or_else(|| {
                Refusal::new("unsafe-ref", format!("{name} is symbolic"), "stw change")
            }),
        }
    }

    /// The ids that have a record below `namespace`.
    pub fn ids(&self, namespace: &str) -> Result<BTreeSet<String>> {
        let mut out = BTreeSet::new();
        for found in self.repo.references()?.prefixed(namespace)? {
            let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
            let name = found.name().as_bstr().to_string();
            let cid = name
                .strip_prefix(namespace)
                .and_then(|rest| rest.strip_suffix("/meta"));
            // an old record under its 12-character name is the id plus `0` (D-20261220-12)
            if let Some(cid) = cid.and_then(id::read) {
                out.insert(cid);
            }
        }
        Ok(out)
    }

    /// The full id that typed text (a full id or a unique prefix) names, live or closed.
    pub fn resolve(&self, typed: &str) -> Result<String> {
        let wanted = id::normalize(typed).ok_or_else(|| {
            Refusal::usage(
                "bad-id",
                format!(
                    "{typed:?} is no change id: it looks like K7M39QW2X4TB0, a prefix needs {} characters",
                    id::PREFIX_MIN
                ),
                "stw change --all",
            )
        })?;
        let mut known = self.ids(LIVE)?;
        known.extend(self.ids(CLOSED)?);
        let matches: Vec<&String> = known.iter().filter(|c| c.starts_with(&wanted)).collect();
        match matches.as_slice() {
            [one] => Ok((*one).clone()),
            [] => Err(Refusal::new(
                "not-found",
                format!("no change {wanted}"),
                "stw change --all",
            )),
            many => Err(Refusal::new(
                "ambiguous-id",
                format!(
                    "{wanted} matches {}",
                    many.iter()
                        .map(|s| s.as_str())
                        .collect::<Vec<_>>()
                        .join(", ")
                ),
                "stw change --all",
            )),
        }
    }

    pub fn load(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, false)
    }

    /// Automatic status reads must never open an unbounded or special local file.
    pub(super) fn load_for_status(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, true)
    }

    fn load_record(&self, cid: &str, bounded: bool) -> Result<Change> {
        // the id's own name first; an old record is stored under its 12-character name (D-20261220-12)
        let names = std::iter::once(cid).chain(id::legacy_name(cid));
        for (stored, (namespace, closed)) in names
            .flat_map(|name| [(name, (LIVE, false)), (name, (CLOSED, true))])
            .collect::<Vec<_>>()
        {
            let Some(meta_oid) = self.reference(&format!("{namespace}{stored}/meta"))? else {
                continue;
            };
            let unreadable = |why: String| {
                Refusal::new(
                    "unreadable-record",
                    format!("record of {cid}: {why}"),
                    "stw change",
                )
            };
            let head = self
                .reference(&format!("{namespace}{stored}/head"))?
                .ok_or_else(|| unreadable("it has no head ref".into()))?;
            if bounded {
                let header = self.repo.find_header(meta_oid)?;
                if header.kind() != gix::objs::Kind::Blob || header.size() > 1 << 20 {
                    return Err(unreadable("metadata is not a bounded blob".into()));
                }
            }
            let blob = self
                .repo
                .find_blob(meta_oid)
                .map_err(|error| unreadable(error.to_string()))?;
            let meta: Value =
                serde_json::from_slice(&blob.data).map_err(|e| unreadable(e.to_string()))?;
            if meta["schema"] != 1 || meta["id"] != stored || !meta["facts"].is_array() {
                return Err(unreadable("unknown schema or another id".into()));
            }
            return Ok(Change {
                id: cid.to_string(),
                stored: stored.to_string(),
                meta,
                meta_oid: Some(meta_oid),
                head,
                closed,
                local: if bounded {
                    self.local_for_status(stored)?
                } else {
                    self.local(stored)?
                },
            });
        }
        Err(Refusal::new(
            "not-found",
            format!("no change {cid}"),
            "stw change --all",
        ))
    }

    fn local(&self, cid: &str) -> Result<Map<String, Value>> {
        match fs::read(self.local_dir()?.join(format!("{cid}.json"))) {
            Ok(bytes) => Ok(read_local(&bytes).unwrap_or_default()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Map::new()),
            Err(e) => Err(e.into()),
        }
    }

    fn local_for_status(&self, cid: &str) -> Result<Map<String, Value>> {
        let path = self.local_dir()?.join(format!("{cid}.json"));
        let bytes = match read_status_file(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
            Err(error) => return Err(error.into()),
        };
        Ok(read_local(&bytes)?)
    }

    /// Replace the local record atomically.
    pub fn save_local(&self, cid: &str, doc: &Map<String, Value>) -> Result<()> {
        let dir = self.local_dir()?;
        fs::create_dir_all(&dir)?;
        let mut file = tempfile::NamedTempFile::new_in(&dir)?;
        serde_json::to_writer_pretty(&mut file, doc)?;
        file.write_all(b"\n")?;
        file.persist(dir.join(format!("{cid}.json")))
            .map_err(|e| Refusal::failed(e.to_string()))?;
        Ok(())
    }

    /// Hold the writing lock of one change; the system releases it when the process ends.
    pub fn lock(&self, cid: &str) -> Result<Lock> {
        Lock::try_new(&self.local_dir()?.join(format!("{cid}.flock")))?.ok_or_else(|| {
            Refusal::new(
                "change-busy",
                format!("another stw command is changing {cid}; try again"),
                format!("stw change show {cid}"),
            )
        })
    }

    /// The one lock of the repository: `git worktree add` and the move of a target run under it.
    /// Waits, because the holder is quick.
    pub fn repo_lock(&self) -> Result<Lock> {
        let path = self.local_dir()?.join("repository.flock");
        let seconds = std::env::var("STW_CHANGE_MOVE_WAIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(60);
        let deadline = Instant::now() + Duration::from_secs(seconds);
        loop {
            if let Some(lock) = Lock::try_new(&path)? {
                return Ok(lock);
            }
            if Instant::now() >= deadline {
                return Err(Refusal::new(
                    "repository-busy",
                    format!("another stw command did not finish within {seconds} s; try again"),
                    "stw change",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    pub fn write_record(&self, meta: &Value) -> Result<ObjectId> {
        let mut body = serde_json::to_vec_pretty(meta)?;
        body.push(b'\n');
        Ok(self.repo.write_blob(body)?.detach())
    }

    /// Every ref below `prefix` with its value.
    pub fn refs_below(&self, prefix: &str) -> Result<Vec<(String, ObjectId)>> {
        let mut out = Vec::new();
        for found in self.repo.references()?.prefixed(prefix)? {
            let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
            let name = found.name().as_bstr().to_string();
            let id = self
                .reference(&name)?
                .ok_or_else(|| Refusal::failed(format!("{name} vanished")))?;
            out.push((name, id));
        }
        Ok(out)
    }

    /// One ref transaction: every `(ref, old, new)` changes only while the ref is at `old` (`None`: absent);
    /// without a new value the ref is deleted.
    pub fn update_refs(&self, updates: &[RefUpdate]) -> Result<()> {
        self.update_refs_for(updates, "change")
    }

    pub(super) fn update_refs_for(&self, updates: &[RefUpdate], operation: &str) -> Result<()> {
        let mut edits = Vec::with_capacity(updates.len());
        for (name, old, new) in updates {
            let name: FullName = name
                .as_str()
                .try_into()
                .map_err(|_| Refusal::failed(format!("bad ref name {name}")))?;
            let expected = match old {
                Some(old) => PreviousValue::MustExistAndMatch(Target::Object(*old)),
                None => PreviousValue::MustNotExist,
            };
            edits.push(RefEdit {
                change: match new {
                    Some(new) => RefChange::Update {
                        log: LogChange {
                            mode: RefLog::AndReference,
                            force_create_reflog: false,
                            message: format!("stw: {operation}").into(),
                        },
                        expected,
                        new: Target::Object(*new),
                    },
                    None => RefChange::Delete {
                        expected,
                        log: RefLog::AndReference,
                    },
                },
                name,
                deref: false,
            });
        }
        let wait = gix::lock::acquire::Fail::AfterDurationWithBackoff(Duration::from_millis(500));
        let committer = self.repo.committer().transpose()?;
        let store = self.repo.refs.clone();
        let moved = |why: String| {
            Refusal::new(
                "moved-since",
                format!("the refs of the {operation} were not written: {why}"),
                format!("stw {operation}"),
            )
        };
        let done = store
            .transaction()
            .prepare(edits, wait, wait)
            .map_err(|e| moved(e.to_string()))
            .and_then(|t| {
                t.commit(committer)
                    .map(|_| ())
                    .map_err(|e| moved(e.to_string()))
            });
        done
    }

    /// The git dir of a worktree at `ws`, only when it lies directly below `<common>/worktrees`: a folder
    /// whose `.git` file is gone must never be taken for the surrounding repository.
    pub fn admin_dir(&self, ws: &Path) -> Option<PathBuf> {
        let text = self.read_text(&ws.join(".git")).ok()?;
        let target = Path::new(text.strip_prefix("gitdir:")?.trim());
        let admin = ws.join(target).canonicalize().ok()?;
        (admin.parent() == Some(&self.common.join("worktrees"))).then_some(admin)
    }

    /// The admin dir registered for a worktree path, also after its folder is gone.
    pub fn registered_admin(&self, ws: &Path) -> Option<PathBuf> {
        let wanted = ws.join(".git");
        fs::read_dir(self.common.join("worktrees"))
            .ok()?
            .filter_map(|e| Some(e.ok()?.path()))
            .find(|admin| {
                self.read_text(&admin.join("gitdir"))
                    .is_ok_and(|t| Path::new(t.trim()) == wanted)
            })
    }

    pub fn marker(admin: &Path) -> Vec<String> {
        fs::read_to_string(admin.join(MARKER))
            .map(|t| t.lines().map(str::to_string).collect())
            .unwrap_or_default()
    }

    pub fn write_marker(&self, admin: &Path, cid: &str) -> Result<()> {
        fs::write(
            admin.join(MARKER),
            format!("stw-change\n{cid}\n{}\n", self.common.display()),
        )?;
        Ok(())
    }

    /// The marker names this change (and, for a slot, this slot).
    pub fn marker_names(&self, admin: &Path, change: &Change) -> bool {
        let lines = if self.status_reads {
            self.read_text(&admin.join(MARKER))
                .map(|text| text.lines().map(str::to_string).collect())
                .unwrap_or_default()
        } else {
            Self::marker(admin)
        };
        let common = self.common.to_string_lossy().into_owned();
        lines.len() >= 3
            && lines[..3] == ["stw-change", change.id.as_str(), common.as_str()]
            && change
                .slot()
                .is_none_or(|slot| lines.get(3).map(String::as_str) == Some(slot))
    }

    pub fn worktree_of(&self, change: &Change) -> Option<PathBuf> {
        if let Some(path) = change.local.get("worktree").and_then(Value::as_str) {
            return Some(PathBuf::from(path));
        }
        let default = self.worktrees().join(&change.id);
        default.is_dir().then_some(default)
    }

    pub fn worktree_state(&self, change: &Change) -> Worktree {
        let Some(path) = self.worktree_of(change) else {
            return Worktree::None;
        };
        if !path.is_dir() {
            return Worktree::None;
        }
        let Some(admin) = self.admin_dir(&path) else {
            return Worktree::Foreign;
        };
        if !admin.join(MARKER).is_file() {
            return Worktree::Unmarked;
        }
        if !self.marker_names(&admin, change) {
            return Worktree::Foreign;
        }
        Worktree::Ok { path, admin }
    }

    /// The commit at `HEAD` of a worktree and, when it is on a branch, the branch.
    pub fn head_of(&self, admin: &Path) -> Result<(Option<ObjectId>, Option<String>)> {
        let text = self.read_text(&admin.join("HEAD"))?;
        let text = text.trim();
        match text.strip_prefix("ref: ") {
            Some(branch) => Ok((self.reference(branch)?, Some(branch.to_string()))),
            None => Ok((ObjectId::from_hex(text.as_bytes()).ok(), None)),
        }
    }
}

/// Read only bounded ordinary files when status automatically inspects Change state.
fn read_status_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let file = crate::git_runner::open_owner_marker(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.len() > 64 * 1024 {
        return Err(std::io::Error::other(
            "Change state is not a bounded regular file",
        ));
    }
    let mut bytes = Vec::new();
    file.take(64 * 1024 + 1).read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 {
        return Err(std::io::Error::other("Change state exceeds its limit"));
    }
    Ok(bytes)
}

/// `(ref, old, new)` of one ref transaction.
pub type RefUpdate = (String, Option<ObjectId>, Option<ObjectId>);

/// An exclusive file lock that leaves no file behind: the holder removes it, and a later caller
/// that opened the removed file sees that and opens the new one.
pub struct Lock {
    path: PathBuf,
    _file: fs::File,
}

impl Lock {
    fn try_new(path: &Path) -> Result<Option<Lock>> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        loop {
            let file = fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)?;
            match file.try_lock() {
                Ok(()) => {}
                Err(fs::TryLockError::WouldBlock) => return Ok(None),
                Err(fs::TryLockError::Error(e)) => return Err(e.into()),
            }
            let held = file.metadata()?.ino();
            if fs::metadata(path).is_ok_and(|m| m.ino() == held) {
                return Ok(Some(Lock {
                    path: path.to_path_buf(),
                    _file: file,
                }));
            }
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// What the worktree of a change looks like.
pub enum Worktree {
    Ok {
        path: PathBuf,
        admin: PathBuf,
    },
    /// No folder.
    None,
    /// A worktree without a marker.
    Unmarked,
    /// Not a worktree of this repository, or one with another marker.
    Foreign,
}

impl Worktree {
    pub fn label(&self) -> &'static str {
        match self {
            Worktree::Ok { .. } => "ok",
            Worktree::None => "no-worktree",
            Worktree::Unmarked => "missing",
            Worktree::Foreign => "foreign",
        }
    }
}

#[derive(Clone)]
pub struct Change {
    pub id: String,
    /// The id that names its refs and local files: `id`, or the 12-character name of a record that an older
    /// version wrote (D-20261220-12). Such a record is read, never written.
    pub stored: String,
    pub meta: Value,
    /// `None` for a record that was not written yet.
    pub meta_oid: Option<ObjectId>,
    pub head: ObjectId,
    pub closed: bool,
    pub local: Map<String, Value>,
}

impl Change {
    /// A record under its old 12-character name stays as it is: a write would split it over two names.
    pub fn require_current_name(&self) -> Result<()> {
        if self.stored == self.id {
            return Ok(());
        }
        Err(Refusal::new(
            "legacy-id",
            format!(
                "change {} is stored under its old 12-character id {}; stw reads it and writes nothing to it",
                self.id, self.stored
            ),
            "scratch/tools/stw-id13-migrate --help",
        ))
    }

    pub fn facts<'a>(&'a self, kind: &'a str) -> impl Iterator<Item = &'a Value> {
        self.meta["facts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(move |f| f["k"] == kind)
    }

    fn last(&self, kind: &str) -> Option<&Value> {
        self.meta["facts"]
            .as_array()?
            .iter()
            .rev()
            .find(|f| f["k"] == kind)
    }

    /// The value of the last fact of a kind.
    pub fn value(&self, kind: &str) -> Option<&str> {
        self.last(kind)?["v"].as_str()
    }

    pub fn published(&self) -> Option<Value> {
        let fact = self.last("published")?;
        Some(json!({"remote": fact["remote"], "branch": fact["branch"], "sha": fact["sha"], "at": fact["at"]}))
    }

    pub(super) fn labels(&self) -> super::label::State {
        super::label::derive(
            self.meta["facts"]
                .as_array()
                .expect("validated Change facts"),
        )
    }

    pub fn name(&self) -> &str {
        self.value("name").unwrap_or("")
    }

    pub fn status(&self) -> &str {
        self.value("status").unwrap_or("open")
    }

    pub fn base(&self) -> Result<ObjectId> {
        self.value("base")
            .and_then(|b| ObjectId::from_hex(b.as_bytes()).ok())
            .ok_or_else(|| {
                Refusal::new(
                    "unreadable-record",
                    format!("record of {}: no base", self.id),
                    "stw change",
                )
            })
    }

    pub fn slot(&self) -> Option<&str> {
        self.local.get("slot").and_then(Value::as_str)
    }

    /// The head ref that stw wrote last differs from the head ref.
    pub fn moved_outside(&self) -> bool {
        self.local
            .get("saved_head")
            .and_then(Value::as_str)
            .is_some_and(|saved| ObjectId::from_hex(saved.as_bytes()).ok() != Some(self.head))
    }

    pub fn add_fact(&mut self, kind: &str, mut fields: Value) {
        fields["k"] = json!(kind);
        fields["at"] = json!(now());
        if let Some(facts) = self.meta["facts"].as_array_mut() {
            facts.push(fields);
        }
    }
}

pub fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
