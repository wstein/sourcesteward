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
use std::io::{self, Read, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use gix::refs::transaction::{Change as RefChange, LogChange, PreviousValue, RefEdit, RefLog};
use gix::refs::{FullName, Target};
use gix::ObjectId;
use serde_json::{json, Map, Value};

use super::{id, shortid, Refusal, Result};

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

pub(super) fn ids_in(repo: &gix::Repository, namespace: &str) -> Result<BTreeSet<String>> {
    let mut out = BTreeSet::new();
    for found in repo.references()?.prefixed(namespace)? {
        let found = found.map_err(|e| Refusal::failed(e.to_string()))?;
        let name = found.name().as_bstr().to_string();
        let cid = name
            .strip_prefix(namespace)
            .and_then(|rest| rest.strip_suffix("/meta"));
        if let Some(cid) = cid.filter(|c| id::is_canonical(c)) {
            out.insert(cid.to_string());
        }
    }
    Ok(out)
}

/// One repository: `repo` is opened at the current worktree, `main` is the main work tree.
pub struct Ctx {
    pub repo: gix::Repository,
    pub common: PathBuf,
    pub top: PathBuf,
    pub main: PathBuf,
    pub(super) status_reads: bool,
    pub(super) conflicts: super::conflict_gate::Cache,
    pub(super) follows: super::follows::Cache,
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
        let main = crate::repo::worktrees::main_work_tree(&repo)
            .or_else(|| {
                // A linked checkout of a bare repository has no main worktree.
                // Use this verified checkout as the local command root.
                (repo.is_bare() && repo.git_dir() != repo.common_dir()).then(|| top.clone())
            })
            .ok_or_else(not_a_repository)?;
        Ok(Ctx {
            repo,
            common,
            top,
            main,
            status_reads: false,
            conflicts: Default::default(),
            follows: Default::default(),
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

    /// The ref `<prefix><typed><suffix>` when `typed` is a whole id and the ref is there, with that id. A listing of the
    /// folder can miss a ref while it is replaced by a rename, so a whole id is read by its own name before anything is
    /// listed.
    pub fn whole_id(
        &self,
        prefix: &str,
        typed: &str,
        suffix: &str,
    ) -> Result<Option<(String, ObjectId)>> {
        let Some(wanted) = id::normalize(typed).filter(|wanted| id::is_canonical(wanted)) else {
            return Ok(None);
        };
        let found = self.reference(&format!("{prefix}{wanted}{suffix}"))?;
        Ok(found.map(|value| (wanted, value)))
    }

    /// The ids that have a record below `namespace`.
    pub fn ids(&self, namespace: &str) -> Result<BTreeSet<String>> {
        ids_in(&self.repo, namespace)
    }

    /// The full id that typed text (a full id or a unique prefix) names, live or closed, for a command that reads.
    pub fn resolve(&self, typed: &str) -> Result<String> {
        self.resolve_for(typed, shortid::Access::Read)
    }

    /// The same for a command that changes a change or its record: a prefix that names an open change only
    /// because the open one comes before closed ones is refused (D-31b).
    pub fn resolve_for_write(&self, typed: &str) -> Result<String> {
        self.resolve_for(typed, shortid::Access::Write)
    }

    pub(super) fn resolve_for(&self, typed: &str, access: shortid::Access) -> Result<String> {
        let wanted = id::normalize(typed).ok_or_else(|| {
            Refusal::usage(
                "bad-id",
                format!(
                    "{typed:?} is no change id: it looks like K7M39QW2X4TB, a prefix needs {} characters",
                    id::PREFIX_MIN
                ),
                "stw change --all",
            )
        })?;
        for namespace in [LIVE, CLOSED] {
            if let Some((cid, _)) = self.whole_id(namespace, &wanted, "/meta")? {
                return Ok(cid);
            }
        }
        let index = shortid::Index::load(self)?;
        match index.find(&wanted) {
            shortid::Found::One(cid) => Ok(cid),
            shortid::Found::OpenFirst { open, closed } => {
                if access == shortid::Access::Write {
                    let longer = index.clear_of_closed(&open, wanted.len());
                    return Err(shortid::needs_full_id(&wanted, &open, &closed, longer));
                }
                shortid::note(shortid::open_first_note(&wanted, &open, &closed));
                Ok(open)
            }
            shortid::Found::None => Err(Refusal::new(
                "not-found",
                format!("no change {wanted}"),
                "stw change --all",
            )),
            shortid::Found::Ambiguous(many) => Err(Refusal::new(
                "ambiguous-id",
                format!("{wanted} matches {}", many.join(", ")),
                "stw change --all",
            )),
        }
    }

    pub fn load(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, false, true)
    }

    /// Automatic status reads must never open an unbounded or special local file.
    pub(super) fn load_for_status(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, true, true)
    }

    /// Read bounded raw metadata only to find possible heads of an unreadable record.
    pub(super) fn load_for_evidence(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, true, false)
    }

    /// Read a record for journal recovery before checking its selected head.
    pub(super) fn load_for_recovery(&self, cid: &str) -> Result<Change> {
        self.load_record(cid, false, false)
    }

    fn load_record(&self, cid: &str, bounded: bool, validate: bool) -> Result<Change> {
        for (namespace, closed) in [(LIVE, false), (CLOSED, true)] {
            let Some(meta_oid) = self.reference(&format!("{namespace}{cid}/meta"))? else {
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
                .reference(&format!("{namespace}{cid}/head"))?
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
            if meta["schema"] != 1 || meta["id"] != cid || !meta["facts"].is_array() {
                return Err(unreadable("unknown schema or another id".into()));
            }
            let change = Change {
                id: cid.to_string(),
                meta,
                meta_oid: Some(meta_oid),
                head,
                closed,
                local: if bounded {
                    self.local_for_status(cid)?
                } else {
                    self.local(cid)?
                },
            };
            if validate {
                change.check_current()?;
            }
            return Ok(change);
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
        let mut upgraded;
        let meta = if meta["schema"] == 1
            && meta["facts"].as_array().is_some_and(|facts| {
                facts.iter().any(|fact| fact["k"] == "base")
                    && !facts.iter().any(|fact| fact["k"] == "target")
            }) {
            upgraded = meta.clone();
            // a repository that shows no target leaves the record without one
            if let Some(target) = super::defaults::assumed(self, meta)? {
                upgraded["facts"]
                    .as_array_mut()
                    .expect("checked facts")
                    .push(json!({"k":"target","v":target,"why":"assumed","at":now()}));
            }
            &upgraded
        } else {
            meta
        };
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
        self.update_refs_with(updates, operation, None, || Ok(()))
    }

    /// The callback runs after Git has locked and compared every ref, before publication.
    pub(super) fn update_refs_with(
        &self,
        updates: &[RefUpdate],
        operation: &str,
        checked_out_branch: Option<&str>,
        before_commit: impl FnOnce() -> Result<()>,
    ) -> Result<()> {
        let publish = self.prepare_updates(updates, operation, checked_out_branch)?;
        before_commit()?;
        publish()
    }

    /// Keep the locks on the compared tips until the caller publishes them.
    /// Dropping the returned function rolls back the prepared transaction.
    pub(super) fn prepare_updates<'a>(
        &'a self,
        updates: &[RefUpdate],
        operation: &'a str,
        checked_out_branch: Option<&str>,
    ) -> Result<impl FnOnce() -> Result<()> + 'a> {
        let mut edits = Vec::with_capacity(updates.len());
        for (name, old, new) in updates {
            // gix splits a dereferenced HEAD edit into a log-only HEAD edit
            // and the leased branch update. Both are locked before the callback.
            let deref = checked_out_branch == Some(name.as_str());
            let name: FullName = if deref { "HEAD" } else { name.as_str() }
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
                deref,
            });
        }
        let loose_wait = if operation == "claim" { 1500 } else { 500 };
        let loose =
            gix::lock::acquire::Fail::AfterDurationWithBackoff(Duration::from_millis(loose_wait));
        let packed = gix::lock::acquire::Fail::AfterDurationWithBackoff(Duration::from_millis(500));
        let committer = self.repo.committer().transpose()?;
        let failure = move |detail: String| {
            let mut error = Refusal::new(
                "moved-since",
                format!("the refs of the {operation} were not written: {detail}"),
                match operation {
                    "undo" => "stw undo",
                    "redo" => "stw redo",
                    "change repair" => "stw change repair --help",
                    "claim" => "stw claim --help",
                    "message" => "stw message --help",
                    "data" => "stw data --help",
                    "resolve" => "stw change resolve --help",
                    "restack" => "stw change restack --help",
                    "change recover" => "stw change recover --help",
                    "change" => "stw change --help",
                    _ => "stw --help",
                },
            );
            error.failed = true;
            error.exit = crate::error::exit::FAILED;
            error
        };
        let deletes = updates.iter().any(|(_, _, new)| new.is_none());
        let started = Instant::now();
        let locked = loop {
            let prepared = self
                .repo
                .refs
                .transaction()
                .prepare(edits.clone(), loose, packed)
                .map_err(|e| failure(e.to_string()))?;
            // With a concurrent packed-refs.lock but no pack, gix prepares a
            // deletion that will try to unlink a missing pack at commit.
            // Release every lock and compare the original leases again before
            // the caller can run its callback or publish any ref.
            if !deletes
                || !self.common.join("packed-refs.lock").try_exists()?
                || self.common.join("packed-refs").try_exists()?
            {
                break prepared;
            }
            drop(prepared);
            if started.elapsed() >= Duration::from_secs(3) {
                return Err(failure("packed-refs remained locked".into()));
            }
            std::thread::sleep(Duration::from_millis(20));
        };
        Ok(move || {
            locked
                .commit(committer)
                .map(|_| ())
                .map_err(|e| failure(e.to_string()))
        })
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

/// How often `Lock` tries again when the file vanishes or is replaced under it, and the pause between two tries:
/// about 100 ms, far longer than the unlink of another holder takes.
const LOCK_ATTEMPTS: u32 = 50;
const LOCK_PAUSE: Duration = Duration::from_millis(2);

impl Lock {
    /// `None`: another process holds the lock, or others kept taking it during every try. An error: the file
    /// cannot be opened or read, also after the retries.
    fn try_new(path: &Path) -> Result<Option<Lock>> {
        Lock::try_with(path, |path| {
            fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .open(path)
        })
    }

    /// `try_new` with the opening of the file passed in, for the tests.
    fn try_with(
        path: &Path,
        mut open: impl FnMut(&Path) -> io::Result<fs::File>,
    ) -> Result<Option<Lock>> {
        // A shared mount (virtiofs) answers `open(O_CREAT)` with "not found" while another process removes the
        // file, so that error, and a stale handle, are tried again.
        let vanished = |e: &io::Error| {
            matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::StaleNetworkFileHandle
            )
        };
        let mut gone = None;
        for attempt in 0..LOCK_ATTEMPTS {
            if attempt > 0 {
                std::thread::sleep(LOCK_PAUSE);
            }
            let mut step = || -> io::Result<Try> {
                if let Some(dir) = path.parent() {
                    fs::create_dir_all(dir)?;
                }
                let file = open(path)?;
                match file.try_lock() {
                    Ok(()) => {}
                    Err(fs::TryLockError::WouldBlock) => return Ok(Try::Busy),
                    Err(fs::TryLockError::Error(e)) => return Err(e),
                }
                let held = file.metadata()?.ino();
                // Removed and created again since the open: the lock is on the old file.
                if fs::metadata(path)?.ino() != held {
                    return Ok(Try::Replaced);
                }
                Ok(Try::Held(file))
            };
            match step() {
                Ok(Try::Held(file)) => {
                    return Ok(Some(Lock {
                        path: path.to_path_buf(),
                        _file: file,
                    }))
                }
                Ok(Try::Busy) => return Ok(None),
                Ok(Try::Replaced) => gone = None,
                Err(e) if vanished(&e) => gone = Some(e),
                Err(e) => return Err(lock_failed(path, &e)),
            }
        }
        match gone {
            Some(e) => Err(lock_failed(path, &e)),
            None => Ok(None),
        }
    }
}

/// What one try of `Lock::try_with` found.
enum Try {
    Held(fs::File),
    Busy,
    Replaced,
}

fn lock_failed(path: &Path, error: &io::Error) -> Refusal {
    Refusal::failed(format!(
        "cannot open the lock file {}: {error}",
        path.display()
    ))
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
    pub meta: Value,
    /// `None` for a record that was not written yet.
    pub meta_oid: Option<ObjectId>,
    pub head: ObjectId,
    pub closed: bool,
    pub local: Map<String, Value>,
}

/// A history entry names only a caller who supplied an identity. A claim, a terminal
/// default and the author of the Git commit say nothing about who made this write.
fn note_caller(fact: &mut Value) {
    let named = crate::cli::CHANGE_COMMAND
        .get()
        .and_then(|(_, as_actor)| as_actor.clone())
        .or_else(|| super::claim::actor_env().and_then(|v| v.into_string().ok()));
    let Some(name) = named else {
        return;
    };
    if name != "unknown" && super::claim::valid_agent(&name) {
        fact["by"] = json!(name);
    }
}

impl Change {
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
        Some(
            json!({"remote": fact["remote"], "branch": fact["branch"], "sha": fact["sha"], "at": fact["at"]}),
        )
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
        let selected = self.head.to_string();
        // A numbered edge carries its line's bounding base even when a
        // rewrite still needs an explicit base confirmation for review.
        let base = if self.meta["current"].is_number() {
            let mut range = self.meta["facts"].as_array().into_iter().flatten().rev();
            let mut explicit = None;
            let mut boundary = None;
            while let Some(fact) = range.next() {
                match fact["k"].as_str() {
                    Some("base") if explicit.is_none() => explicit = fact["v"].as_str(),
                    Some("discarded") if fact["to"] == selected && explicit.is_some() => {
                        // A discard can establish a new base for the retained head.
                        boundary = explicit;
                        break;
                    }
                    Some("edge") if fact["new"] == selected => {
                        boundary = explicit.or_else(|| fact["base"].as_str()).or_else(|| {
                            // A legacy edge inherited the preceding base.
                            range.find(|f| f["k"] == "base")?["v"].as_str()
                        });
                        break;
                    }
                    Some("edge") => explicit = None,
                    _ => {}
                }
            }
            boundary.or(explicit)
        } else {
            self.value("base")
        };
        base.and_then(|b| ObjectId::from_hex(b.as_bytes()).ok())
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
        if matches!(
            kind,
            "name"
                | "status"
                | "wi"
                | "topic"
                | "target"
                | "follows"
                | "published"
                | "closed"
                | "restored"
        ) {
            note_caller(&mut fields);
        }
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

#[cfg(test)]
mod lock_tests {
    use super::*;

    fn real(path: &Path) -> io::Result<fs::File> {
        fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(path)
    }

    fn scripted(
        path: &Path,
        mut open: impl FnMut(u32, &Path) -> io::Result<fs::File>,
    ) -> (u32, Result<Option<Lock>>) {
        let mut calls = 0;
        let result = Lock::try_with(path, |path| {
            calls += 1;
            open(calls, path)
        });
        (calls, result)
    }

    fn taken(result: Result<Option<Lock>>) -> Option<Lock> {
        result.unwrap_or_else(|refusal| panic!("{}", refusal.message))
    }

    fn message(result: Result<Option<Lock>>) -> String {
        match result {
            Err(refusal) => refusal.message,
            Ok(lock) => panic!("expected an error, got held={}", lock.is_some()),
        }
    }

    #[test]
    fn a_file_that_vanished_at_open_is_opened_again() {
        for kind in [
            io::ErrorKind::NotFound,
            io::ErrorKind::StaleNetworkFileHandle,
        ] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("x.flock");
            let (calls, result) = scripted(&path, |call, path| match call {
                1 => Err(kind.into()),
                _ => real(path),
            });
            assert!(taken(result).is_some(), "{kind:?}");
            assert_eq!(calls, 2, "{kind:?}");
        }
    }

    #[test]
    fn a_file_that_cannot_be_found_ends_in_an_error_after_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let (calls, result) = scripted(&path, |_, _| Err(io::ErrorKind::NotFound.into()));
        let text = message(result);
        assert!(text.contains("x.flock"), "{text}");
        assert_eq!(calls, LOCK_ATTEMPTS);
    }

    #[test]
    fn a_file_that_is_removed_after_each_open_ends_in_an_error_after_the_limit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let (calls, result) = scripted(&path, |_, path| {
            let file = real(path)?;
            fs::remove_file(path)?;
            Ok(file)
        });
        message(result);
        assert_eq!(calls, LOCK_ATTEMPTS);
    }

    #[test]
    fn a_file_that_is_replaced_after_each_open_counts_as_held() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let other = dir.path().join("other");
        let (calls, result) = scripted(&path, |_, path| {
            let file = real(path)?;
            real(&other)?;
            fs::rename(&other, path)?;
            Ok(file)
        });
        assert!(taken(result).is_none());
        assert_eq!(calls, LOCK_ATTEMPTS);
    }

    #[test]
    fn a_replaced_lock_clears_an_earlier_vanished_file_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let other = dir.path().join("other");
        let (calls, result) = scripted(&path, |call, path| {
            if call == 1 {
                return Err(io::ErrorKind::NotFound.into());
            }
            let file = real(path)?;
            real(&other)?;
            fs::rename(&other, path)?;
            Ok(file)
        });
        assert!(taken(result).is_none());
        assert_eq!(calls, LOCK_ATTEMPTS);
    }

    #[test]
    fn a_held_lock_is_reported_after_a_vanished_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let _holder = taken(Lock::try_new(&path)).unwrap();
        let (calls, result) = scripted(&path, |call, path| match call {
            1 => Err(io::ErrorKind::NotFound.into()),
            _ => real(path),
        });
        assert!(taken(result).is_none());
        assert_eq!(calls, 2);
    }

    #[test]
    fn a_removed_parent_folder_is_created_again() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("local");
        let path = parent.join("x.flock");
        let (calls, result) = scripted(&path, |call, path| {
            if call == 1 {
                fs::remove_dir(&parent)?;
            }
            real(path)
        });
        assert!(taken(result).is_some());
        assert_eq!(calls, 2);
    }

    #[test]
    fn another_open_error_is_not_tried_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let (calls, result) = scripted(&path, |_, _| Err(io::ErrorKind::PermissionDenied.into()));
        message(result);
        assert_eq!(calls, 1);
    }

    #[test]
    fn a_path_that_cannot_be_read_after_the_lock_is_an_error_at_once() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.flock");
        let (calls, result) = scripted(&path, |_, path| {
            let file = real(path)?;
            fs::remove_file(path)?;
            std::os::unix::fs::symlink(path, path)?;
            Ok(file)
        });
        message(result);
        assert_eq!(calls, 1);
    }
}

/// Compute patch-set numbers, including edges being prepared for a write.
#[derive(Default)]
pub(super) struct PatchNumbers<'a> {
    pub numbers: std::collections::BTreeMap<&'a str, u64>,
    pub frozen: bool,
    pub high: u64,
    pub current: Option<&'a str>,
}

impl<'a> PatchNumbers<'a> {
    pub fn read(change: &'a Change) -> Self {
        let mut result = Self::default();
        let reserved: std::collections::BTreeSet<_> = change
            .facts("edge")
            .filter_map(|edge| edge["number"].as_u64())
            .collect();
        let mut order = Vec::new();
        let mut base = None;
        for fact in change.meta["facts"].as_array().into_iter().flatten() {
            if let Some(legacy) = fact["legacy_numbers"].as_object() {
                for (head, number) in legacy {
                    result
                        .numbers
                        .insert(head, number.as_u64().unwrap_or_default());
                }
                result.frozen = true;
            }
            match fact["k"].as_str() {
                Some("base") => base = fact["v"].as_str(),
                Some("edge") => {
                    let head = fact["new"].as_str().unwrap_or_default();
                    if matches!(fact["kind"].as_str(), Some("move" | "rewrite" | "rebase")) {
                        base = None;
                    }
                    if Some(head) == base {
                        continue;
                    }
                    order.push(head);
                    let number = fact
                        .get("number")
                        .map(|value| {
                            result.frozen = true;
                            value.as_u64().unwrap_or_default()
                        })
                        .unwrap_or_else(|| {
                            let mut next = result.high.saturating_add(1);
                            while next < u64::MAX && reserved.contains(&next) {
                                next += 1;
                            }
                            next
                        });
                    result.high = result.high.max(number);
                    result.numbers.insert(head, number);
                    result.current = Some(head);
                }
                Some("discarded") => {
                    if let Some(to) = fact["to"].as_str() {
                        result.current = Some(to);
                        if !result.frozen {
                            order.retain(|head| *head != to);
                            order.push(to);
                            for (index, head) in order.iter().enumerate() {
                                result.numbers.insert(*head, index as u64 + 1);
                            }
                            result.high = order.len() as u64;
                        }
                    }
                }
                _ => {}
            }
        }
        // The high-water mark and history do not move on selection. A bare
        // ID and the predecessor of the next save refer to the selected set.
        if let Some(marker) = change.meta.get("current") {
            let marked = marker.as_u64().and_then(|n| {
                result
                    .numbers
                    .iter()
                    .find_map(|(&head, &number)| (number == n).then_some(head))
            });
            result.current = marked;
        }
        result
    }
}

impl Change {
    /// The head ref retains the selected commit. Its lease and the marker are
    /// written together; never silently redirect a write to an unrelated ref.
    pub(super) fn check_current(&self) -> Result<()> {
        let migration = || {
            Refusal::new(
            "record-migration-required",
            format!("record of {} has an older or inconsistent form; WI-0341 describes the one-off migration after the 0.8 record formats are fixed", self.id),
            "Follow WI-0341 for the one-off migration after the 0.8 formats are fixed",
        )
        };
        let mut base = None;
        for fact in self.meta["facts"].as_array().into_iter().flatten() {
            match fact["k"].as_str() {
                Some("base") => base = fact["v"].as_str(),
                Some("edge") => {
                    let returns_to_base = fact["new"].as_str() == base
                        && !matches!(fact["kind"].as_str(), Some("move" | "rewrite" | "rebase"));
                    if fact.get("number").is_none() && !returns_to_base {
                        return Err(migration());
                    }
                }
                _ => {}
            }
        }
        let Some(marker) = self.meta.get("current") else {
            return if self.facts("edge").any(|edge| edge["number"].is_number()) {
                Err(migration())
            } else {
                Ok(())
            };
        };
        let invalid = || {
            Refusal::new(
                "unreadable-record",
                format!("record of {}: invalid current patch set {marker}; inspect the metadata and restore the head or record from a verified backup", self.id),
                format!("git show {}{}/meta", if self.closed { CLOSED } else { LIVE }, self.id),
            )
        };
        let head = self.head.to_string();
        let sets = PatchNumbers::read(self);
        if marker.is_null() && !sets.numbers.contains_key(head.as_str()) {
            return Ok(());
        }
        let number = marker.as_u64().filter(|n| *n != 0).ok_or_else(invalid)?;
        if self.moved_outside()
            && sets.current == self.local.get("saved_head").and_then(Value::as_str)
            && sets.numbers.values().filter(|&&n| n == number).count() == 1
            && !self
                .facts("discarded")
                .any(|f| f["v"] == sets.current.unwrap())
        {
            // A moved ref is readable; write commands still enforce their leases.
            return Ok(());
        }
        if sets.current != Some(head.as_str())
            || sets.numbers.values().filter(|&&n| n == number).count() != 1
            || self.facts("discarded").any(|f| f["v"] == head)
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(super) fn number_edges(
        &mut self,
        before: &Change,
        command: &str,
        operation: Option<&str>,
    ) -> Result<()> {
        let mut remaining = before.facts("edge").count();
        let mut discards = before.facts("discarded").count();
        let mut base = before.base()?.to_string();
        let stored = PatchNumbers::read(before);
        let mut migrate = !stored.frozen && !stored.numbers.is_empty();
        let mut high = stored.high;
        let mut previous = stored
            .current
            .and_then(|head| stored.numbers.get(head).copied());
        let Some(facts) = self.meta["facts"].as_array_mut() else {
            return Ok(());
        };
        let prior_len = before.meta["facts"].as_array().map_or(0, Vec::len);
        for index in 0..facts.len() {
            match facts[index]["k"].as_str() {
                Some("base") => {
                    if index >= prior_len {
                        base = facts[index]["v"].as_str().unwrap_or_default().to_owned();
                    }
                    continue;
                }
                Some("discarded") => {
                    if discards > 0 {
                        discards -= 1;
                    } else if migrate {
                        facts[index]["legacy_numbers"] = json!(stored.numbers);
                        migrate = false;
                    }
                    continue;
                }
                Some("edge") if remaining > 0 => {
                    remaining -= 1;
                    continue;
                }
                Some("edge") => {}
                _ => continue,
            }
            if facts[index]["new"] == base
                && !matches!(
                    facts[index]["kind"].as_str(),
                    Some("move" | "rewrite" | "rebase")
                )
            {
                continue;
            }
            let own = facts[index + 1..]
                .iter()
                .take_while(|f| f["k"] != "edge" && f["k"] != "discarded")
                .filter(|f| f["k"] == "base")
                .last()
                .and_then(|f| f["v"].as_str())
                .unwrap_or(&base)
                .to_owned();
            let edge = &mut facts[index];
            if migrate {
                migrate = false;
                edge["legacy_numbers"] = json!(stored.numbers);
            }
            high = high
                .checked_add(1)
                .ok_or_else(|| Refusal::failed("patch set number exhausted".to_owned()))?;
            edge["number"] = json!(high);
            edge["base"] = json!(own);
            edge["predecessor"] = json!(previous.map(|n| format!("{}/{n}", self.id)));
            edge["command"] = json!(command);
            note_caller(edge);
            if let Some(id) = operation {
                edge["operation"] = json!(id);
            }
            previous = Some(high);
        }
        let numbers = PatchNumbers::read(self);
        let head = self.head.to_string();
        let current = numbers.numbers.get(head.as_str()).copied();
        self.meta["current"] = json!(current);
        self.check_current()
    }
}
