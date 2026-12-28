//! Fixture repositories built with gix only (no git binary).
#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use gix::objs::tree::EntryKind;
use gix::ObjectId;

pub mod isolate;

/// Keep coverage writes in the runner's profile directory when clearing a fixture's environment.
pub trait FixtureCommand {
    fn fixture_env_clear(&mut self) -> &mut Self;
}

impl FixtureCommand for std::process::Command {
    fn fixture_env_clear(&mut self) -> &mut Self {
        self.env_clear();
        // journal writes skip the fsync in the fixtures (a full fsync is slow on macOS runners)
        self.env("STW_TEST_JOURNAL_NO_FSYNC", "1");
        hermetic_env();
        // not GIT_CONFIG_GLOBAL: the isolated HOME holds the config, and a test that sets a HOME of its own means
        // the one there
        for name in isolate::VARS
            .into_iter()
            .filter(|name| *name != "GIT_CONFIG_GLOBAL")
        {
            if let Some(value) = std::env::var_os(name) {
                self.env(name, value);
            }
        }
        if let Some(ceiling) = std::env::var_os("GIT_CEILING_DIRECTORIES") {
            self.env("GIT_CEILING_DIRECTORIES", ceiling);
        }
        if let Some(profile) =
            std::env::var_os("LLVM_PROFILE_FILE").filter(|p| Path::new(p).is_absolute())
        {
            self.env("LLVM_PROFILE_FILE", profile);
        }
        self
    }
}

/// Variables of the calling shell that change what `stw` does (claim identity). Tests that need one set it
/// on their own command.
const AMBIENT_ENV: [&str; 3] = ["STW_AGENT", "STW_ACTOR", "STW_MODEL"];

/// The `GIT_CEILING_DIRECTORIES` value that keeps a repository search from leaving the test temp areas upwards: each
/// base (the directory the tests create their temp dirs in), as given and canonical (a symlinked `TMPDIR`), then the
/// entries `existing` already holds. A temp dir without its own `.git` then never finds a repository around `base`.
pub fn ceiling_value(
    bases: &[PathBuf],
    existing: Option<std::ffi::OsString>,
) -> std::ffi::OsString {
    let mut entries: Vec<PathBuf> = Vec::new();
    for base in bases.iter().filter(|b| b.is_absolute()) {
        for entry in [Some(base.clone()), std::fs::canonicalize(base).ok()]
            .into_iter()
            .flatten()
        {
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    }
    if let Some(existing) = existing {
        for entry in std::env::split_paths(&existing) {
            if !entries.contains(&entry) {
                entries.push(entry);
            }
        }
    }
    std::env::join_paths(entries).expect("no ':' in a temp path")
}

/// The bases of the temp dirs of the fixtures: `$CLAUDE_JOB_DIR/tmp` and the system temp dir.
fn temp_bases() -> Vec<PathBuf> {
    let mut bases = vec![std::env::temp_dir()];
    if let Some(job) = std::env::var_os("CLAUDE_JOB_DIR") {
        bases.push(PathBuf::from(job).join("tmp"));
    }
    bases
}

/// Make this process, and so every child, hermetic once: no ambient claim identity, and a repository search that
/// starts in a temp dir stops at the temp base instead of finding a repository around it.
///
/// Safety of `remove_var` and `set_var`: they change the environment of the whole test process. `std` serializes them
/// with its own reads and child starts, not with a `getenv` that C code of another thread calls directly. So call this
/// before anything in the test that may do that.
pub fn hermetic_env() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        for name in AMBIENT_ENV {
            std::env::remove_var(name);
        }
        let ceiling = ceiling_value(&temp_bases(), std::env::var_os("GIT_CEILING_DIRECTORIES"));
        std::env::set_var("GIT_CEILING_DIRECTORIES", ceiling);
    });
}

/// A temp dir in the system temp dir, under the ceiling of `hermetic_env`.
pub fn tempdir() -> tempfile::TempDir {
    hermetic_env();
    tempfile::tempdir().unwrap()
}

pub struct Fx {
    pub path: PathBuf,
    _tmp: tempfile::TempDir,
    clock: std::cell::Cell<i64>,
}

impl Fx {
    /// Fresh repository with a GitHub-looking origin and `origin/*` tracking refspec.
    pub fn new() -> Fx {
        hermetic_env();
        let base = std::env::var_os("CLAUDE_JOB_DIR")
            .map(|d| PathBuf::from(d).join("tmp"))
            .filter(|p| p.is_dir())
            .unwrap_or_else(std::env::temp_dir);
        let tmp = tempfile::Builder::new()
            .prefix("stw-fx-")
            .tempdir_in(base)
            .unwrap();
        let path = tmp.path().join("repo");
        gix::init(&path).unwrap();
        let mut cfg = std::fs::OpenOptions::new()
            .append(true)
            .open(path.join(".git/config"))
            .unwrap();
        use std::io::Write;
        write!(
            cfg,
            "[remote \"origin\"]\n\turl = https://github.com/test/fixture\n\tfetch = +refs/heads/*:refs/remotes/origin/*\n[user]\n\tname = T\n\temail = t@example.com\n"
        )
        .unwrap();
        Fx {
            path,
            _tmp: tmp,
            clock: std::cell::Cell::new(1_700_000_000),
        }
    }

    /// Remove the `[user]` section the fixture writes, so that no committer identity is configured.
    pub fn strip_identity(&self) {
        let cfg_path = self.path.join(".git/config");
        let cfg = std::fs::read_to_string(&cfg_path).unwrap();
        let stripped = cfg.replace("[user]\n\tname = T\n\temail = t@example.com\n", "");
        assert_ne!(stripped, cfg, "fixture has a [user] section");
        std::fs::write(cfg_path, stripped).unwrap();
    }

    /// Set `user.name` and `user.email` in the repository config.
    pub fn set_identity(&self, name: &str, email: &str) {
        use std::io::Write;
        let mut cfg = std::fs::OpenOptions::new()
            .append(true)
            .open(self.path.join(".git/config"))
            .unwrap();
        write!(cfg, "[user]\n\tname = {name}\n\temail = {email}\n").unwrap();
    }

    /// The identity (`Name <email>`) of the newest entry in `.git/logs/<name>`.
    pub fn last_reflog_identity(&self, name: &str) -> String {
        let log = std::fs::read_to_string(self.path.join(".git/logs").join(name)).unwrap();
        let line = log.lines().last().expect("reflog has an entry");
        let who = line.split('\t').next().unwrap();
        let (_, rest) = who.split_once(' ').unwrap();
        let (_, rest) = rest.split_once(' ').unwrap();
        let end = rest.rfind('>').unwrap();
        rest[..=end].to_string()
    }

    /// Point `origin` somewhere else.
    pub fn set_origin_url(&self, url: &str) {
        let cfg_path = self.path.join(".git/config");
        let cfg = std::fs::read_to_string(&cfg_path).unwrap();
        let out: Vec<String> = cfg
            .lines()
            .map(|l| {
                if l.trim_start().starts_with("url = ") {
                    format!("\turl = {url}")
                } else {
                    l.to_string()
                }
            })
            .collect();
        std::fs::write(cfg_path, out.join("\n") + "\n").unwrap();
    }

    pub fn repo(&self) -> gix::Repository {
        gix::open(&self.path).unwrap()
    }

    /// Commit on top of `parent` (or a root commit) applying `edits` (`None` content deletes the file).
    /// Writes objects only; no ref is touched.
    pub fn commit(
        &self,
        parent: Option<ObjectId>,
        edits: &[(&str, Option<&str>)],
        msg: &str,
    ) -> ObjectId {
        self.commit_with_parents(parent.into_iter().collect(), parent, edits, msg)
    }

    pub fn commit_with_parents(
        &self,
        parents: Vec<ObjectId>,
        tree_from: Option<ObjectId>,
        edits: &[(&str, Option<&str>)],
        msg: &str,
    ) -> ObjectId {
        let repo = self.repo();
        let base_tree = match tree_from {
            Some(p) => repo.find_commit(p).unwrap().tree_id().unwrap().detach(),
            None => repo.empty_tree().id,
        };
        let mut ed = repo.edit_tree(base_tree).unwrap();
        for (path, content) in edits {
            match content {
                Some(c) => {
                    let blob = repo.write_blob(c.as_bytes()).unwrap().detach();
                    ed.upsert(*path, EntryKind::Blob, blob).unwrap();
                }
                None => {
                    ed.remove(*path).unwrap();
                }
            }
        }
        let tree = ed.write().unwrap().detach();
        let t = self.clock.get() + 60;
        self.clock.set(t);
        let sig = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(t, 0),
        };
        let commit = gix::objs::Commit {
            tree,
            parents: parents.into(),
            author: sig.clone(),
            committer: sig,
            encoding: None,
            message: msg.into(),
            extra_headers: vec![],
        };
        repo.write_object(&commit).unwrap().detach()
    }

    /// Commit on top of `parent` that adds the blob `content` at the raw byte path `name` (which need not
    /// be UTF-8). Writes objects only; no ref is touched.
    pub fn commit_bytes_path(&self, parent: ObjectId, name: &[u8], content: &[u8]) -> ObjectId {
        let repo = self.repo();
        let tree = repo
            .find_commit(parent)
            .unwrap()
            .tree_id()
            .unwrap()
            .detach();
        let mut ed = repo.edit_tree(tree).unwrap();
        let blob = repo.write_blob(content).unwrap().detach();
        ed.upsert(gix::bstr::BStr::new(name), EntryKind::Blob, blob)
            .unwrap();
        let tr = ed.write().unwrap().detach();
        let t = self.clock.get() + 60;
        self.clock.set(t);
        let sig = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(t, 0),
        };
        let commit = gix::objs::Commit {
            tree: tr,
            parents: vec![parent].into(),
            author: sig.clone(),
            committer: sig,
            encoding: None,
            message: "change".into(),
            extra_headers: vec![],
        };
        repo.write_object(&commit).unwrap().detach()
    }

    /// Commit on top of `parent` that adds a submodule entry (gitlink) `path` pointing at `target`.
    pub fn commit_gitlink(
        &self,
        parent: ObjectId,
        path: &str,
        target: ObjectId,
        msg: &str,
    ) -> ObjectId {
        let repo = self.repo();
        let base_tree = repo
            .find_commit(parent)
            .unwrap()
            .tree_id()
            .unwrap()
            .detach();
        let mut ed = repo.edit_tree(base_tree).unwrap();
        ed.upsert(path, EntryKind::Commit, target).unwrap();
        let tree = ed.write().unwrap().detach();
        let sig = gix::actor::Signature {
            name: "T".into(),
            email: "t@example.com".into(),
            time: gix::date::Time::new(1_800_000_000, 0),
        };
        let commit = gix::objs::Commit {
            tree,
            parents: vec![parent].into(),
            author: sig.clone(),
            committer: sig,
            encoding: None,
            message: msg.into(),
            extra_headers: vec![],
        };
        repo.write_object(&commit).unwrap().detach()
    }

    pub fn set_ref(&self, name: &str, id: ObjectId) {
        self.repo()
            .reference(
                name,
                id,
                gix::refs::transaction::PreviousValue::Any,
                "fixture",
            )
            .unwrap();
    }

    pub fn branch(&self, name: &str, id: ObjectId) {
        self.set_ref(&format!("refs/heads/{name}"), id);
    }

    /// Remote-tracking ref `origin/<name>`.
    pub fn remote(&self, name: &str, id: ObjectId) {
        self.set_ref(&format!("refs/remotes/origin/{name}"), id);
    }

    /// `refs/remotes/origin/HEAD` -> `origin/<name>`.
    pub fn origin_head(&self, name: &str) {
        let p = self.path.join(".git/refs/remotes/origin");
        std::fs::create_dir_all(&p).unwrap();
        std::fs::write(p.join("HEAD"), format!("ref: refs/remotes/origin/{name}\n")).unwrap();
    }

    pub fn set_head(&self, branch: &str) {
        std::fs::write(
            self.path.join(".git/HEAD"),
            format!("ref: refs/heads/{branch}\n"),
        )
        .unwrap();
    }

    /// `branch.<b>.remote/merge` so that `origin/<b>` is the upstream.
    pub fn track(&self, branch: &str) {
        use std::io::Write;
        let mut cfg = std::fs::OpenOptions::new()
            .append(true)
            .open(self.path.join(".git/config"))
            .unwrap();
        write!(
            cfg,
            "[branch \"{branch}\"]\n\tremote = origin\n\tmerge = refs/heads/{branch}\n"
        )
        .unwrap();
    }

    /// Materialize HEAD into the working tree and write the index (like a fresh clone checkout).
    pub fn checkout_head(&self) {
        let repo = self.repo();
        let tree = repo.head_commit().unwrap().tree_id().unwrap().detach();
        let mut index = repo.index_from_tree(&tree).unwrap();
        let mut opts = repo
            .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)
            .unwrap();
        opts.destination_is_initially_empty = false;
        opts.overwrite_existing = true;
        let objects = repo.objects.clone().into_arc().unwrap();
        gix::worktree::state::checkout(
            &mut index,
            repo.workdir().unwrap(),
            objects,
            &gix::progress::Discard,
            &gix::progress::Discard,
            &AtomicBool::new(false),
            opts,
        )
        .unwrap();
        index.write(Default::default(), Default::default()).unwrap();
    }

    /// Write a file. Writing `.gitmodules` also stages a gitlink for each `path =` it names (a fixture's
    /// submodules are the gitlinks of its index); `write_plain` skips that.
    pub fn write(&self, rel: &str, content: &str) {
        self.write_plain(rel, content);
        if rel == ".gitmodules" {
            for line in content.lines() {
                let Some(v) = line.trim().strip_prefix("path = ") else {
                    continue;
                };
                let v = match v.strip_prefix('"').and_then(|v| v.strip_suffix('"')) {
                    Some(q) => q
                        .replace("\\n", "\n")
                        .replace("\\\"", "\"")
                        .replace("\\\\", "\\"),
                    None => v.to_string(),
                };
                self.stage_gitlink(&v);
            }
        }
    }

    pub fn write_plain(&self, rel: &str, content: &str) {
        let p = self.path.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, content).unwrap();
    }

    pub fn read(&self, rel: &str) -> Option<String> {
        std::fs::read_to_string(self.path.join(rel)).ok()
    }

    pub fn exists(&self, rel: &str) -> bool {
        self.path.join(rel).symlink_metadata().is_ok()
    }

    pub fn tip(&self, branch: &str) -> ObjectId {
        stw::repo::resolve(&self.repo(), &format!("refs/heads/{branch}")).unwrap()
    }

    /// Stage a gitlink at `rel` (see `stage_gitlink_in`).
    pub fn stage_gitlink(&self, rel: &str) {
        stage_gitlink_in(&self.path, rel);
    }

    /// Stage a file the way `git add` would: blob into the object store, entry into the index.
    pub fn stage(&self, rel: &str) {
        let repo = self.repo();
        let data = std::fs::read(self.path.join(rel)).unwrap();
        let id = repo.write_blob(&data).unwrap().detach();
        let mut index = gix::index::File::at(
            repo.index_path(),
            repo.object_hash(),
            true,
            Default::default(),
        )
        .unwrap();
        let meta = gix::index::fs::Metadata::from_path_no_follow(&self.path.join(rel)).unwrap();
        let stat = gix::index::entry::Stat::from_fs(&meta).unwrap();
        index.remove_entries(|_, p, _| p == rel.as_bytes() as &[u8]);
        index.dangerously_push_entry(
            stat,
            id,
            gix::index::entry::Flags::empty(),
            gix::index::entry::Mode::FILE,
            rel.into(),
        );
        index.sort_entries();
        index.remove_tree();
        index.write(Default::default(), Default::default()).unwrap();
    }
}

/// A scratch directory next to the fixtures (under `$CLAUDE_JOB_DIR/tmp` when set).
pub fn scratch() -> tempfile::TempDir {
    hermetic_env();
    let base = std::env::var_os("CLAUDE_JOB_DIR")
        .map(|d| PathBuf::from(d).join("tmp"))
        .filter(|p| p.is_dir())
        .unwrap_or_else(std::env::temp_dir);
    tempfile::Builder::new()
        .prefix("stw-scratch-")
        .tempdir_in(base)
        .unwrap()
}

/// A real linked worktree: registration, directory, files of `branch` checked out and the index written.
pub fn real_worktree(fx: &Fx, id: &str, branch: &str) -> PathBuf {
    let wt = fx.path.parent().unwrap().join(format!("wt-{id}"));
    real_worktree_at(fx, id, branch, &wt)
}

/// Like `real_worktree`, in the directory `wt` (for example `<repo>/.worktrees/<id>`).
pub fn real_worktree_at(fx: &Fx, id: &str, branch: &str, wt: &Path) -> PathBuf {
    let wt = add_worktree_at(fx, id, branch, wt, true, false);
    let repo = gix::open(&wt).unwrap();
    let tree = repo.head_commit().unwrap().tree_id().unwrap().detach();
    let mut index = repo.index_from_tree(&tree).unwrap();
    let mut opts = repo
        .checkout_options(gix::worktree::stack::state::attributes::Source::IdMapping)
        .unwrap();
    opts.destination_is_initially_empty = false;
    opts.overwrite_existing = true;
    let objects = repo.objects.clone().into_arc().unwrap();
    gix::worktree::state::checkout(
        &mut index,
        &wt,
        objects,
        &gix::progress::Discard,
        &gix::progress::Discard,
        &AtomicBool::new(false),
        opts,
    )
    .unwrap();
    index.write(Default::default(), Default::default()).unwrap();
    wt
}

pub fn lines(n: usize, tag: &str) -> String {
    (1..=n).map(|i| format!("{tag}{i}\n")).collect()
}

pub fn path_str(p: &Path) -> String {
    p.to_string_lossy().into_owned()
}

/// Register a linked worktree by hand (`.git/worktrees/<id>`), the way `git worktree add` leaves it.
/// `dir_exists == false` leaves the registration without its directory (what a deleted checkout looks like).
pub fn add_worktree(fx: &Fx, id: &str, branch: &str, dir_exists: bool, locked: bool) -> PathBuf {
    let wt = fx.path.parent().unwrap().join(format!("wt-{id}"));
    add_worktree_at(fx, id, branch, &wt, dir_exists, locked)
}

/// Like `add_worktree`, with the checkout in the directory `wt`.
pub fn add_worktree_at(
    fx: &Fx,
    id: &str,
    branch: &str,
    wt: &Path,
    dir_exists: bool,
    locked: bool,
) -> PathBuf {
    let wt = wt.to_path_buf();
    let reg = fx.path.join(".git/worktrees").join(id);
    std::fs::create_dir_all(&reg).unwrap();
    std::fs::write(
        reg.join("gitdir"),
        format!("{}\n", wt.join(".git").display()),
    )
    .unwrap();
    std::fs::write(reg.join("HEAD"), format!("ref: refs/heads/{branch}\n")).unwrap();
    std::fs::write(reg.join("commondir"), "../..\n").unwrap();
    if locked {
        std::fs::write(reg.join("locked"), "test lock\n").unwrap();
    }
    if dir_exists {
        std::fs::create_dir_all(&wt).unwrap();
        std::fs::write(wt.join(".git"), format!("gitdir: {}\n", reg.display())).unwrap();
    }
    wt
}

/// A fake GitHub REST API on 127.0.0.1: answers every request with `status` and `body`, and records the
/// request line and Authorization header of each request.
pub struct FakeApi {
    pub url: String,
    hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeApi {
    pub fn start(status: u16, body: &'static str) -> FakeApi {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                let auth = text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .unwrap_or("");
                seen.lock()
                    .unwrap()
                    .push(format!("{} | {auth}", text.lines().next().unwrap_or("")));
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        FakeApi { url, hits }
    }

    pub fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

impl Fx {
    /// Like `commit`, with explicit author and committer (`(name, email)`).
    pub fn commit_by(
        &self,
        parent: Option<ObjectId>,
        edits: &[(&str, Option<&str>)],
        msg: &str,
        author: (&str, &str),
        committer: (&str, &str),
    ) -> ObjectId {
        let plain = self.commit(parent, edits, msg);
        let repo = self.repo();
        let mut c = repo
            .find_commit(plain)
            .unwrap()
            .decode()
            .unwrap()
            .to_owned()
            .unwrap();
        let time = c.author.time;
        let sig = |(n, e): (&str, &str)| gix::actor::Signature {
            name: n.into(),
            email: e.into(),
            time,
        };
        c.author = sig(author);
        c.committer = sig(committer);
        repo.write_object(&c).unwrap().detach()
    }
}

/// A signature with explicit identity, time (seconds since the epoch) and zone offset (seconds east of UTC).
#[derive(Clone, Copy, Debug)]
pub struct Stamp<'a> {
    pub name: &'a str,
    pub email: &'a str,
    pub secs: i64,
    pub offset: i32,
}

impl<'a> Stamp<'a> {
    pub fn new(name: &'a str, email: &'a str, secs: i64) -> Stamp<'a> {
        Stamp {
            name,
            email,
            secs,
            offset: 0,
        }
    }
    pub fn tz(self, offset: i32) -> Stamp<'a> {
        Stamp { offset, ..self }
    }
}

impl Fx {
    /// Like `commit`, with author and committer given in full (identity, seconds, zone) and the message as raw bytes.
    /// The fixture clock is not used. Writes objects only; no ref is touched.
    pub fn commit_at(
        &self,
        parent: Option<ObjectId>,
        edits: &[(&str, Option<&str>)],
        msg: impl AsRef<[u8]>,
        author: Stamp,
        committer: Stamp,
    ) -> ObjectId {
        self.commit_at_parents(
            parent.into_iter().collect(),
            parent,
            edits,
            msg,
            author,
            committer,
        )
    }

    /// `commit_at` with any parents (a merge commit) and the tree taken from `tree_from`.
    pub fn commit_at_parents(
        &self,
        parents: Vec<ObjectId>,
        tree_from: Option<ObjectId>,
        edits: &[(&str, Option<&str>)],
        msg: impl AsRef<[u8]>,
        author: Stamp,
        committer: Stamp,
    ) -> ObjectId {
        let plain = self.commit_with_parents(parents, tree_from, edits, "x");
        let repo = self.repo();
        let mut c = repo
            .find_commit(plain)
            .unwrap()
            .decode()
            .unwrap()
            .to_owned()
            .unwrap();
        let sig = |s: Stamp| gix::actor::Signature {
            name: s.name.into(),
            email: s.email.into(),
            time: gix::date::Time::new(s.secs, s.offset),
        };
        c.author = sig(author);
        c.committer = sig(committer);
        c.message = msg.as_ref().into();
        repo.write_object(&c).unwrap().detach()
    }
}

/// Stdout of a successful `stw` run, independent of the developer's token and workspace.
pub fn stw_stdout(args: &[&str]) -> String {
    hermetic_env();
    let o = std::process::Command::new(env!("CARGO_BIN_EXE_stw"))
        .env_remove("GH_TOKEN")
        .env_remove("GITHUB_TOKEN")
        .env_remove("STW_ROOT")
        .env("HOME", "/nonexistent")
        .env("STW_KEYCHAIN_SERVICE", "stw-test-no-such-service")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(o.status.code(), Some(0), "{args:?}");
    String::from_utf8(o.stdout).unwrap()
}

pub fn status_fixture() -> Fx {
    let fx = Fx::new();
    let c0 = fx.commit(None, &[("a.txt", Some("a\n"))], "c0");
    fx.branch("main", c0);
    fx.remote("main", c0);
    fx.origin_head("main");
    fx.track("main");
    fx.set_head("main");
    fx.checkout_head();
    fx
}

/// Pretty JSON of `stw status` for `root_arg`; the fixture root is redacted.
pub fn status_json(fx: &Fx, root_arg: &str) -> String {
    let out = stw_stdout(&["status", "--root", root_arg, "--offline", "--json"]);
    let mut doc = serde_json::from_str::<serde_json::Value>(&out).unwrap();
    // Filesystem mtimes vary between runs. Keep the UTC shape under test.
    for repo in doc["data"]["repos"].as_array_mut().unwrap() {
        for tree in repo["worktrees"].as_array_mut().unwrap() {
            if let Some(at) = tree["last_used"].as_str() {
                assert!(at.ends_with('Z') && at.contains('T'), "{at}");
                tree["last_used"] = serde_json::json!("[TIME]");
            }
        }
    }
    let pretty = serde_json::to_string_pretty(&doc).unwrap();
    // stw prints the canonical root; the fixture path may run through a symlink
    let canon = std::fs::canonicalize(&fx.path).unwrap();
    pretty.replace(&path_str(&canon), "[ROOT]")
}

/// A fake GitHub API with a handler per request: `(path, query) -> (status, extra headers, body)`.
/// Records `"<request line> | <authorization header>"` of every request.
pub struct FakeRoutes {
    pub url: String,
    hits: std::sync::Arc<std::sync::Mutex<Vec<String>>>,
}

impl FakeRoutes {
    pub fn start(
        handler: impl Fn(&str, &str) -> (u16, Vec<(String, String)>, String) + Send + 'static,
    ) -> FakeRoutes {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let hits = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = hits.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut s) = stream else { continue };
                let mut buf = Vec::new();
                let mut chunk = [0u8; 1024];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&chunk[..n]),
                    }
                }
                let text = String::from_utf8_lossy(&buf).into_owned();
                let line = text.lines().next().unwrap_or("").to_string();
                let auth = text
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("authorization:"))
                    .unwrap_or("");
                seen.lock().unwrap().push(format!("{line} | {auth}"));
                let target = line.split_whitespace().nth(1).unwrap_or("/");
                let (path, query) = target.split_once('?').unwrap_or((target, ""));
                let (status, headers, body) = handler(path, query);
                let extra: String = headers
                    .iter()
                    .map(|(k, v)| format!("{k}: {v}\r\n"))
                    .collect();
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(resp.as_bytes());
            }
        });
        FakeRoutes { url, hits }
    }

    pub fn hits(&self) -> Vec<String> {
        self.hits.lock().unwrap().clone()
    }
}

/// `page` and `per_page` of a query string (defaults 1 and 30), for paginating fixtures.
pub fn page_of(query: &str) -> (usize, usize) {
    let get = |k: &str, d: usize| {
        query
            .split('&')
            .find_map(|kv| kv.strip_prefix(&format!("{k}=")))
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    (get("page", 1), get("per_page", 30))
}

/// Every file under `dir` (the `.git` directory included) with its bytes, and every directory, to compare before and
/// after a read-only command. Keys are paths relative to `dir`; a directory has `None`.
pub fn tree_snapshot(dir: &Path) -> std::collections::BTreeMap<PathBuf, Option<Vec<u8>>> {
    fn walk(
        root: &Path,
        dir: &Path,
        out: &mut std::collections::BTreeMap<PathBuf, Option<Vec<u8>>>,
    ) {
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            let rel = p.strip_prefix(root).unwrap().to_path_buf();
            if p.is_dir() {
                out.insert(rel, None);
                walk(root, &p, out);
            } else {
                out.insert(rel, Some(std::fs::read(&p).unwrap()));
            }
        }
    }
    let mut out = std::collections::BTreeMap::new();
    walk(dir, dir, &mut out);
    out
}

/// Stage a gitlink at `rel` in the index of the repository at `dir`, the way `git add` does for a checked-out
/// submodule: a mode 160000 entry (the repositories of a workspace are the gitlinks of its index). Unlike
/// `git update-index` it accepts any path, also the hostile ones a test needs. The id is a fixed placeholder;
/// the HEAD tree and the checkout are not touched.
pub fn stage_gitlink_in(dir: &Path, rel: &str) {
    stage_gitlinks_in(dir, &[rel], true);
}

/// `stage_gitlink_in` for several paths in the given order; `sort` false writes the entries as they are (an
/// index git would never write, to see how a reader copes).
pub fn stage_gitlinks_in(dir: &Path, rels: &[&str], sort: bool) {
    let repo = gix::open(dir).unwrap();
    let mut index = gix::index::File::at(
        repo.index_path(),
        repo.object_hash(),
        true,
        Default::default(),
    )
    .unwrap_or_else(|_| {
        gix::index::File::from_state(
            gix::index::State::new(repo.object_hash()),
            repo.index_path(),
        )
    });
    for rel in rels {
        index.remove_entries(|_, p, _| p == rel.as_bytes() as &[u8]);
        index.dangerously_push_entry(
            gix::index::entry::Stat::default(),
            gix::ObjectId::from_hex(&b"1".repeat(40)).unwrap(),
            gix::index::entry::Flags::empty(),
            gix::index::entry::Mode::COMMIT,
            (*rel).into(),
        );
    }
    if sort {
        index.sort_entries();
    }
    index.remove_tree();
    index.write(Default::default(), Default::default()).unwrap();
}

/// The head of the default branch in the fixtures of `stw status` that serve the CI documents.
pub const CI_SHA: &str = "163ada5851030a900b58162e5b47fe15c4c4aac8";

/// The documents the CI of the default branch of a repository `test/NAME` needs: the repository (default branch `main`),
/// the branch, one successful check run, no commit status and no Actions run. `None` for any other path. A fixture of `stw status` that
/// does not test the CI answers with these, so that the source `ci-main` reads green and adds no notice.
pub fn ci_docs(path: &str) -> Option<String> {
    let rest = path.strip_prefix("/repos/test/")?;
    let (name, tail) = rest.split_once('/').unwrap_or((rest, ""));
    if name.is_empty() {
        return None;
    }
    let body = match tail {
        "" => serde_json::json!({"default_branch": "main"}),
        "branches/main" => serde_json::json!({"commit": {"sha": CI_SHA}}),
        t if t == format!("commits/{CI_SHA}/check-runs") => serde_json::json!({"total_count": 1,
            "check_runs": [{"id": 1, "name": "ci", "status": "completed", "conclusion": "success", "head_sha": CI_SHA}]}),
        t if t == format!("commits/{CI_SHA}/statuses") => serde_json::json!([]),
        "actions/runs" => serde_json::json!({"total_count": 0, "workflow_runs": []}),
        _ => return None,
    };
    Some(body.to_string())
}
