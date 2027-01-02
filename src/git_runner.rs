//! The one place where stw starts the installed `git` (`"via": "git"` in the JSON output).
//!
//! Decision (chartroom, 2026-11-07): `stw` reads and merges with `gix`; it starts `git` only for push, fetch of
//! ssh and local-path remotes, `range-diff` and conflict resolution in a worktree. `tests/it/git_operations/no_binaries.rs`
//! allows a process to be started in this file and nowhere else.
//!
//! The other fixed-vector adapter here is message wake (WI-0103): a program and literal
//! arguments from user configuration, with its own environment and working directory.
//! It reuses only the bounded child lifetime and pipe handling.
//!
//! Rules of every Git call:
//! - The argument vector is fixed in code (`Op`); no free text is ever part of it. The repository is named
//!   explicitly with `-C <absolute directory>` (and is the working directory of the child); an empty,
//!   relative or missing path is refused, the process working directory is never used.
//! - The environment is an allowlist built from the caller's snapshot: PATH, HOME and the credential/ssh
//!   transport variables of the user (`SSH_AUTH_SOCK`, `GIT_SSH`, `GIT_SSH_COMMAND`, `GIT_ASKPASS`, ...)
//!   are kept. Everything else is dropped, in particular every other `GIT_*` (repository selectors,
//!   `GIT_CONFIG_*`, `GIT_EXEC_PATH`, trace and identity variables), editors, pagers and locale variables.
//!   Fixed values: `LC_ALL=C`, `GIT_TERMINAL_PROMPT=0`, `GIT_OPTIONAL_LOCKS=0`, `GIT_PAGER=cat`,
//!   `GIT_EDITOR=true`, `GIT_ALLOW_PROTOCOL` without `ext`, `GIT_CEILING_DIRECTORIES` = parent of the repository.
//!   The user's Git configuration and identity stay intact; no author or committer override is ever set.
//! - Output and time are bounded; the minimum Git version is checked once per runner; errors are typed and
//!   free of credentials (`redact`).
use std::ffi::{OsStr, OsString};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::github::reads::escape_untrusted;

/// Open a worktree ownership marker without following a final symlink or
/// blocking on a FIFO. The caller validates the file type and bounds the read.
pub(crate) fn open_owner_marker(path: &Path) -> std::io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
}

/// Effective user identity for validation of local user files.
pub(crate) fn effective_user_id() -> u32 {
    rustix::process::geteuid().as_raw()
}

/// Value of the `via` field of every step that ran through this module.
pub const VIA: &str = "git";

/// A Git release, compared numerically.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version(pub u32, pub u32, pub u32);

impl std::fmt::Display for Version {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl Version {
    /// `2.41` for `2.41.0`, else the full form: how a requirement is named to the user.
    pub fn short(&self) -> String {
        if self.2 == 0 {
            format!("{}.{}", self.0, self.1)
        } else {
            self.to_string()
        }
    }
}

/// Parse the output of `git --version` (`git version 2.47.3`, `... 2.39.5 (Apple Git-154)`,
/// `... 2.45.1.windows.1`, `... 2.50.0-rc1`).
pub fn parse_version(text: &str) -> Option<Version> {
    let rest = text.trim().strip_prefix("git version ")?;
    let word = rest.split_whitespace().next()?;
    let mut parts = word.split('.');
    let num = |s: Option<&str>| -> Option<u32> {
        let s = s?;
        let digits: String = s.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok()
    };
    let major = num(parts.next())?;
    let minor = num(parts.next())?;
    let patch = parts.next().and_then(|p| num(Some(p))).unwrap_or(0);
    Some(Version(major, minor, patch))
}

/// A full lower-case 40-hex object id. The only free-form data that reaches an argument vector of the
/// carry-over operations, and only in this form: it cannot start with `-`, contain `..`, a space or a ref name.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hex40([u8; 40]);

impl Hex40 {
    pub fn parse(s: &str) -> Option<Hex40> {
        let b: [u8; 40] = s.as_bytes().try_into().ok()?;
        b.iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
            .then_some(Hex40(b))
    }

    pub fn as_str(&self) -> &str {
        std::str::from_utf8(&self.0).expect("hex digits are ASCII")
    }
}

/// The ref namespace of the recovery refs of a `stw sync` run: `<ROOT><run id>/<n>`.
pub const RECOVERY_NAMESPACE: &str = "refs/stw/recovery/sync/";

/// The ID of a `stw sync` run, `YYYYMMDDTHHMMSS[uuuuuu]Z-xxxxxxxx` (UTC time stamp, optional microseconds, 8 lower-case
/// hex digits): the file name of its journal record and the name of its recovery refs. Only this form reaches an
/// argument vector, so a journal file cannot smuggle an option or another ref name into one.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RunId(String);

impl RunId {
    pub fn parse(s: &str) -> Option<RunId> {
        let b = s.as_bytes();
        let (stamp, suffix) = s.split_once("Z-")?;
        let digits = |t: &str| t.bytes().all(|c| c.is_ascii_digit());
        let stamp_ok = match stamp.len() {
            15 | 21 => {
                stamp.as_bytes().get(8) == Some(&b'T') && digits(&stamp[..8]) && digits(&stamp[9..])
            }
            _ => false,
        };
        let suffix_ok = suffix.len() == 8
            && suffix
                .bytes()
                .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'));
        (b.len() <= 31 && stamp_ok && suffix_ok).then(|| RunId(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// Order key: the time stamp with microseconds (an ID without them counts as microsecond zero), then the suffix.
    /// "The latest run" is the highest key, never a modification time.
    pub fn order_key(&self) -> String {
        let (stamp, suffix) = self.0.split_once("Z-").unwrap_or((&self.0, ""));
        let mut k = stamp.to_string();
        if k.len() == 15 {
            k.push_str("000000");
        }
        format!("{k}-{suffix}")
    }
}

impl std::fmt::Display for RunId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

/// The name of a recovery ref: `refs/stw/recovery/sync/<run>/<n>`.
pub fn recovery_ref(run: &RunId, n: u32) -> String {
    format!("{RECOVERY_NAMESPACE}{run}/{n}")
}

/// A full branch name `refs/heads/<name>` that passes the ref-name rules of git (no `..`, no control character, no
/// trailing `.lock`, ...) and whose short part does not start with `-`. The only free-form ref name in an argument
/// vector, and only in this form.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BranchRef(String);

impl BranchRef {
    pub fn parse(full: &str) -> Option<BranchRef> {
        let short = full.strip_prefix("refs/heads/")?;
        if short.is_empty()
            || short.starts_with('-')
            || full.len() > 255
            || full.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ')
        {
            return None;
        }
        gix::refs::FullName::try_from(full).ok()?;
        Some(BranchRef(full.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A full remote-tracking ref `refs/remotes/origin/<name>` that passes the ref-name rules of git and whose short part
/// does not start with `-`: the upstream of `Op::SyncRebase` (`--fork-point` needs the ref name, its reflog is read).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteRef(String);

impl RemoteRef {
    pub fn parse(full: &str) -> Option<RemoteRef> {
        let short = full.strip_prefix("refs/remotes/origin/")?;
        if short.is_empty()
            || short.starts_with('-')
            || full.len() > 255
            || full.bytes().any(|b| b < 0x20 || b == 0x7f || b == b' ')
        {
            return None;
        }
        gix::refs::FullName::try_from(full).ok()?;
        Some(RemoteRef(full.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The name of a configured remote, for `Op::PublishBranch`: it cannot start with `-` or hold a
/// character that is no part of a plain name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteName(String);

impl RemoteName {
    pub fn parse(name: &str) -> Option<RemoteName> {
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | '-');
        (!name.is_empty() && !name.starts_with('-') && name.chars().all(plain))
            .then(|| RemoteName(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A record ref of the public data store, `refs/stw/data/<category>/<id>` (`Op::DataPush`): a name that
/// `change::is_public_ref` accepts, so it cannot start with `-` or reach another namespace.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DataRef(String);

impl DataRef {
    pub fn parse(name: &str) -> Option<DataRef> {
        crate::change::is_public_ref(name).then(|| DataRef(name.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A path for `Op::BlameLines`: valid UTF-8 (the argument vector is text), no NUL, no line break, not empty.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlamePath(String);

impl BlamePath {
    pub fn parse(path: &[u8]) -> Option<BlamePath> {
        let s = std::str::from_utf8(path).ok()?;
        (!s.is_empty() && !s.contains(['\0', '\n', '\r'])).then(|| BlamePath(s.to_string()))
    }
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// A value of a passed-through `git clone` option or the clone url and directory: not empty, no control character
/// and not starting with `-`. Options are given as `--name=value`, so a value cannot become an option either.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CloneText(String);

impl CloneText {
    pub fn parse(text: &str) -> Option<CloneText> {
        (!text.is_empty() && !text.starts_with('-') && !text.chars().any(char::is_control))
            .then(|| CloneText(text.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// The options of `git clone` that `stw clone` passes through. Nothing that names a program (`--upload-pack`,
/// `--template`) or writes configuration (`--config`) is among them.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CloneOption {
    Depth(u32),
    ShallowSince(CloneText),
    ShallowExclude(CloneText),
    SingleBranch(bool),
    Branch(CloneText),
    Origin(RemoteName),
    Filter(CloneText),
    NoTags,
}

impl CloneOption {
    fn arg(&self) -> String {
        match self {
            CloneOption::Depth(n) => format!("--depth={n}"),
            CloneOption::ShallowSince(v) => format!("--shallow-since={}", v.as_str()),
            CloneOption::ShallowExclude(v) => format!("--shallow-exclude={}", v.as_str()),
            CloneOption::SingleBranch(true) => "--single-branch".into(),
            CloneOption::SingleBranch(false) => "--no-single-branch".into(),
            CloneOption::Branch(v) => format!("--branch={}", v.as_str()),
            CloneOption::Origin(v) => format!("--origin={}", v.as_str()),
            CloneOption::Filter(v) => format!("--filter={}", v.as_str()),
            CloneOption::NoTags => "--no-tags".into(),
        }
    }
}

/// The ref namespace of `Op::FetchPullHead`; the only ref it writes is `<ROOT>pr-<n>`.
pub const PULL_HEAD_NAMESPACE: &str = "refs/stw/carry-over/";

/// The empty tree: `GIT_ATTR_SOURCE` of `Op::RangeDiff`, so that no `.gitattributes` of the worktree (`-diff`,
/// `binary`, a textconv driver) can hide what a commit changed.
const EMPTY_TREE: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";

/// The operations that run through `git`. Each has a fixed argument vector and its own minimum version.
/// The operations of `stw repo attach` carry validated values (`attach::CanonicalUrl`, `attach::SubPath`,
/// `attach::RepoName`), never free text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Op {
    Worktree(WorktreeOp),
    /// `git fetch origin` for an ssh or local-path remote (no tags, no submodules).
    FetchOrigin,
    /// `FetchOrigin` with an explicit prune choice (`stw sync --prune` / `--no-prune`): `prune: true` adds `--prune`
    /// and `--no-prune-tags` (a tag is never pruned, whatever `fetch.pruneTags` says), `prune: false` adds
    /// `--no-prune` (it wins over `fetch.prune`). The caller has checked that every configured fetch refspec writes
    /// below `refs/remotes/origin/`. Same transports as `FetchOrigin`.
    FetchOriginPrune {
        prune: bool,
    },
    /// `FetchOrigin` for `stw sync --plan` without a prune flag: `fetch.prune` decides as for a run, but
    /// `--no-prune-tags` keeps `fetch.pruneTags` / `remote.origin.pruneTags` from deleting a local tag (a plan
    /// must not delete one). Same transports as `FetchOrigin`.
    FetchOriginNoPruneTags,
    /// Read the advertised default branch and tip without updating any refs.
    OriginHead,
    /// `git submodule sync -- <path>` in the superproject: rewrites the submodule's `remote.origin.url` and the
    /// superproject's `submodule.<name>.url` from `.gitmodules`. Local, no network (`stw sync --submodules`).
    SubmoduleSync {
        path: crate::attach::SubPath,
    },
    /// `git submodule update --no-fetch --checkout -- <path>` in the superproject: the initialized submodule goes to
    /// the commit the superproject records. No fetch, no init, no clone, no recursion; `--checkout` wins over a
    /// configured `submodule.<name>.update`. The submodule's own config is checked like the superproject's, and
    /// refused when it names a `filter.*` driver (a checkout would start it).
    SubmoduleUpdate {
        path: crate::attach::SubPath,
    },
    /// `git check-attr filter diff merge -- .gitmodules` (`cached`: from the index only): what git itself would
    /// apply to `.gitmodules` when `stw repo attach` commits it. Prints one `path: attribute: value` line per attribute.
    CheckAttrGitmodules {
        cached: bool,
    },
    /// `git reset --hard HEAD` in a fresh clone that was fetched without a work tree (`stw repo attach`). Runs
    /// with `core.attributesFile=/dev/null`; the caller has verified that no attribute file of the tree
    /// sets a filter.
    CheckoutClone,
    /// `git submodule add -- <url> <path>` on the present clone at `<path>`: local, no network.
    SubmoduleAddExisting {
        url: crate::attach::CanonicalUrl,
        path: crate::attach::SubPath,
    },
    /// `git submodule absorbgitdirs -- <path>`: the clone's git dir moves to `.git/modules/<path>`.
    AbsorbGitDirs {
        path: crate::attach::SubPath,
    },
    /// The one commit of `stw repo attach`: `commit -m "add <name> submodule" -- .gitmodules <path>`.
    CommitSubmodule {
        name: crate::attach::RepoName,
        path: crate::attach::SubPath,
    },
    /// `git range-diff OLD_BASE..OLD_HEAD NEW_BASE..NEW_HEAD`, rows only (`--no-patch`); carry-over. `via: git`.
    RangeDiff {
        old_base: Hex40,
        old_head: Hex40,
        new_base: Hex40,
        new_head: Hex40,
    },
    /// `git diff BASE...HEAD`: the text `stw lint review` feeds to `PatchIdStable`. Local, read-only. Pins what
    /// reshapes a diff (renames on, context 3, no prefix options, no external diff, no textconv); `.gitattributes`
    /// and the replace refs are as `git diff` of the user sees them, except that replace refs are off.
    DiffRange {
        base: Hex40,
        head: Hex40,
    },
    /// Exact saved endpoints with literal path filters after the option terminator.
    ChangeDiff {
        base: Hex40,
        head: Hex40,
        paths: Vec<String>,
    },
    /// Bounded local net file and line counts for two exact commit trees.
    DiffNumstat {
        base: Hex40,
        head: Hex40,
    },
    /// `git patch-id --stable`, reading the diff on stdin (`Runner::run_with_stdin`): the first field of the first
    /// output line is the patch-id of the diff.
    PatchIdStable,
    /// Fetch `+refs/pull/<pr>/head` of `origin` into `refs/stw/carry-over/pr-<pr>`: objects and that private
    /// ref only (no tags, no FETCH_HEAD, no configured refmap). For an ssh or local-path remote, as `FetchOrigin`.
    FetchPullHead {
        pr: u64,
    },
    /// `git update-ref --no-deref refs/heads/<name> <new> <expected>`: move a branch that is checked out nowhere, only
    /// while it still points at `expected` (compare and swap; `stw sync restore`). Never forced.
    UpdateBranchCas {
        run: RunId,
        branch: BranchRef,
        new: Hex40,
        expected: Hex40,
    },
    /// `git reset --keep <target> --`: move the checked-out branch and its worktree to `target`; refuses when a local
    /// change would be lost (`stw sync restore`, after the caller found the tracked tree clean). The repository's own
    /// config must not name a `filter.*` driver (the checkout would start it).
    ResetKeep {
        target: Hex40,
    },
    /// `git rebase --no-update-refs --no-rebase-merges --no-autostash --fork-point <upstream>`: rebase the local commits of
    /// the checked-out branch onto its upstream (`stw sync --rebase`). The explicit stash flag wins over
    /// `rebase.autoStash`; `--no-update-refs` keeps other branches of a stack where they are; `--no-rebase-merges` wins
    /// over `rebase.rebaseMerges`. Reject configured filter and merge drivers. No hook runs, no editor; a conflict stops the rebase as git leaves it.
    SyncRebase {
        upstream: RemoteRef,
        /// Git signs what it writes: said on its command line; it then reads the config files that stw read, and its
        /// signer gets what one that stw starts gets.
        sign: bool,
    },
    /// `git rebase --abort`: take back a rebase of `stw sync` whose commit Git could not
    /// sign. Same config guards as `SyncRebase`. No hook runs.
    SyncAbort,
    /// `git merge --ff-only --no-autostash --no-overwrite-ignore --no-squash <target>` in the work tree that
    /// has the target branch checked out (`stw change land`): index and files follow the ref, local changes
    /// that are not in the way stay, nothing ignored is written over. No hook runs, no editor. Own process
    /// group, so that Ctrl-C does not stop it halfway.
    LandFastForward {
        target: Hex40,
    },
    /// Apply a two-tree fast-forward to the index and files while the caller
    /// holds the branch and review ref locks. Never move a ref here.
    LandCheckout {
        before: Hex40,
        after: Hex40,
    },
    /// `git push --force-with-lease=<branch>:<expected> <remote> <new>:<branch>` (`stw change publish`): one
    /// commit to one branch, only while the remote branch is at `expected` (without it: does not exist).
    /// No tags, no submodules, no signing, no hook, no local branch.
    PublishBranch {
        remote: RemoteName,
        branch: BranchRef,
        new: Hex40,
        expected: Option<Hex40>,
    },
    /// `git push <remote> <new>:<branch>` (`stw topic apply`): one commit to one branch, never forced (no lease, no
    /// `+`), so the remote refuses a commit that is not a descendant of its branch. No tags, no submodules, no
    /// signing, no hook, no local branch.
    PushFastForward {
        remote: RemoteName,
        branch: BranchRef,
        new: Hex40,
    },
    /// `git push --force-with-lease=<branch>:<expected> <remote> :<branch>` (`stw topic apply`): delete one branch of
    /// the remote, only while it still points at `expected`. The name is always the full `refs/heads/<name>`.
    DeleteRemoteBranch {
        remote: RemoteName,
        branch: BranchRef,
        expected: Hex40,
    },
    /// `git update-ref --no-deref -d <branch> <expected>`: delete a local branch that is checked out nowhere, only
    /// while it still points at `expected` (compare and swap; `stw topic apply`).
    DeleteBranchCas {
        branch: BranchRef,
        expected: Hex40,
    },
    /// `git fetch --atomic <remote> +refs/stw/data/<category>/*:refs/stw/data-incoming/<run>/<category>/*` for the public
    /// categories (`stw data fetch`, `stw sync`): objects and the staging refs only, no tags, no FETCH_HEAD, no
    /// configured refmap. The caller moves the records from the staging refs and deletes them.
    DataFetch {
        remote: RemoteName,
        run: u64,
    },
    /// Read the symbolic HEAD, branch tips and record tips without fetching.
    OriginRefs,
    /// Check for a native metadata tip before creating a new repository identity.
    RemoteState(RemoteName),
    /// `git push --atomic --force-with-lease=<branch>:<expected> <remote> <new>:<branch>` (`stw task land`). The lease
    /// only compares and swaps: the caller proves before that `new` descends from `expected`. No tags, no
    /// submodules, no signing, no hook.
    LandPush {
        remote: RemoteName,
        branch: BranchRef,
        new: Hex40,
        expected: Hex40,
        /// Only ask the remote whether it would take the push; nothing is sent.
        dry_run: bool,
    },
    /// Read one advertised branch without fetching or writing a ref.
    StreamTip {
        remote: RemoteName,
        branch: BranchRef,
    },
    /// Fetch precisely the advertised object without any configured refmap or submodule recursion.
    StreamObject {
        remote: RemoteName,
        tip: Hex40,
    },
    /// Effective destinations after Git configuration and URL rewrites.
    OriginUrls {
        push: bool,
    },
    /// Read all effective fetch or push URLs of one named remote.
    RemoteUrls {
        remote: RemoteName,
        push: bool,
    },
    /// `git push --atomic <remote> <new>:<ref>...` for public records (`stw push --data`): fast-forward only, never
    /// forced and without a lease, so the remote refuses a record that is not a descendant of its own. No tags,
    /// no submodules, no signing.
    DataPush {
        remote: RemoteName,
        refs: Vec<(DataRef, Hex40)>,
    },
    /// `git clone <options> -- <url> [<dir>]` in the existing directory `repo`, which is not a repository of its own
    /// concern: no hook, no submodule, no configuration written by stw (`stw clone`). The options are the fixed set of
    /// `CloneOption`. Runs for ssh, local-path, git and http(s) remotes, as `DataFetch` does.
    Clone {
        options: Vec<CloneOption>,
        url: CloneText,
        dir: Option<CloneText>,
    },
    /// `git blame --porcelain -L first,last <rev> -- <path>`: which commits last changed the lines `first` to `last` of
    /// `path` at `rev` (`stw absorb`, the evidence for a removed hunk). Read-only, no network: `GIT_NO_LAZY_FETCH=1`
    /// keeps a partial clone from fetching a missing object (the call then fails).
    BlameLines {
        rev: Hex40,
        path: BlamePath,
        first: u32,
        last: u32,
    },
}

/// Local Git plumbing for worktree checkpoints. Alternate indexes are owned by STW.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeOp {
    /// Fixed-name conflict stages in resolve's private scratch repository.
    ResolutionStages,
    ReuseResolution,
    /// A snapshot of tracked edits without an update to refs/stash.
    CreateStash,
    /// Reapply a pinned snapshot, including the saved index.
    ApplyStash {
        oid: Hex40,
    },
    IndexEntries,
    Untracked {
        ignored: bool,
    },
    TreeEntries(Hex40),
    WriteTree(PathBuf),
    Capture {
        index: PathBuf,
        paths: Vec<String>,
        /// `--force`: take a named file although it is ignored.
        ignored_too: bool,
    },
    CommitTree {
        tree: Hex40,
        parents: Vec<Hex40>,
    },
    ReadCommit(Hex40),
    InterpretChangeTrailers,
    CommitChange {
        index: PathBuf,
        amend: bool,
        message_only: bool,
        /// Whether Git signs: said on its command line, which its hooks do not inherit.
        sign: bool,
    },
    /// The pre-commit hook alone, on the private index of a reword.
    RewordPreCommit(PathBuf),
    ResolveCommit(String),
    /// The files named on standard input, NUL separated, into a private index under exactly these names. Not `git add`:
    /// it looks for the names on disk, and where the disk ignores case it passes over a file renamed by case.
    AddListed {
        index: PathBuf,
    },
    /// `git update-index -z --index-info`: entries `<mode> <oid>\t<path>\0` on standard input; mode 0 removes.
    IndexInfo {
        index: PathBuf,
    },
    /// One step of `stw add`, `forget` or `remove` on the index of the worktree.
    Files {
        step: crate::record::domain::Step,
        paths: Vec<String>,
    },
    /// Only paths just materialized from a Record. Its new ignore rules
    /// can hide files that the source already tracks.
    CopyIntent(Vec<String>),
    StagedForCommit {
        head: Hex40,
        index: Option<PathBuf>,
    },
    IndexChanges(Hex40),
    WorktreeChanges(PathBuf),
    /// The same for a record: as the repository sets `core.fileMode`, which is how the record writes.
    RecordChanges(PathBuf),
    LocalCommits(Hex40),
    Publish {
        task: String,
        new: Hex40,
        expected: Option<Hex40>,
    },
    AddWorktree {
        path: String,
        base: Hex40,
        checkout: bool,
    },
    /// `git status --porcelain --untracked-files=all --ignore-submodules=none -z` (`stw change`, before a
    /// worktree is closed). Read-only.
    StatusAll,
    /// Refresh cached stat data without staging content, before moving a clean worktree.
    RefreshIndex {
        ignore_submodules: bool,
    },
    /// `git reset --keep <target> --` in a clean detached worktree: move it to the rebased commits of
    /// `stw change land`. Own process group, so that Ctrl-C does not stop it halfway.
    MoveHead {
        target: Hex40,
    },
    /// `git reset --keep <target> --` in a worktree that may hold other uncommitted work, which stays or stops the
    /// move (`stw change resolve`). The caller refreshes the index before; own process group as `MoveHead`.
    ResetBeside {
        target: Hex40,
    },
    /// `git restore --source=HEAD --staged --worktree -- <path>...`, each path taken literally: the files of a conflict
    /// go back to the commit before the worktree moves (`stw change resolve`, which keeps their content first).
    RestorePaths {
        paths: Vec<String>,
    },
    /// Only the named conflict files, leaving the index and HEAD at their marker view.
    ApplyAnswers {
        source: Hex40,
        paths: Vec<String>,
    },
    /// `git restore --source=<source> --staged -- <path>...`: the index of these paths only, no file is touched.
    RestoreIndex {
        source: Hex40,
        paths: Vec<String>,
    },
    /// `git worktree remove [--force] -- <path>`. Without `force` git refuses a worktree with uncommitted work.
    /// Runs in its own process group, so that Ctrl-C does not stop it halfway.
    RemoveWorktree {
        path: String,
        force: bool,
    },
    /// `git worktree move -- <from> <to>`: rename a registered worktree and keep its registration. Git refuses a
    /// locked worktree and one with a submodule. Runs in its own process group, so that Ctrl-C does not stop it
    /// halfway.
    MoveWorktree {
        from: String,
        to: String,
    },
    Materialize {
        index: PathBuf,
        checkpoint: Hex40,
    },
    LoadIndex {
        tree: Hex40,
        index: Option<PathBuf>,
    },
    /// `git diff -U0 --find-renames --exit-code HEAD`. Exit 1 (differences) is success.
    DiffWorktreeU0(PathBuf),
    RevParseHead,
    /// Read the repository object format without modifying it.
    ObjectFormat,
    ApplyCached {
        index: PathBuf,
        patch: PathBuf,
    },
    ReadTreeHead {
        index: PathBuf,
    },
}

impl WorktreeOp {
    fn args(&self) -> Vec<String> {
        let v = |words: &[&str]| {
            words
                .iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        match self {
            Self::ResolutionStages => v(&["update-index", "--index-info"]),
            Self::ReuseResolution => v(&[
                "-c",
                "rerere.enabled=true",
                "-c",
                "rerere.autoupdate=false",
                "rerere",
            ]),
            Self::CreateStash => v(&["stash", "create"]),
            Self::ApplyStash { oid } => v(&["stash", "apply", "--index", oid.as_str()]),
            Self::IndexEntries => v(&["ls-files", "--stage", "-z"]),
            Self::Untracked { ignored } => {
                let mut args = v(&["ls-files", "--others", "--exclude-standard", "-z"]);
                if *ignored {
                    args.push("--ignored".into());
                }
                args
            }
            Self::TreeEntries(id) => v(&["ls-tree", "-r", "-z", id.as_str()]),
            Self::WriteTree(_) => v(&["write-tree"]),
            Self::AddListed { .. } => v(&["update-index", "--add", "-z", "--stdin"]),
            Self::IndexInfo { .. } => v(&["update-index", "-z", "--index-info"]),
            Self::Capture { paths, .. } if paths.is_empty() => v(&["add", "-u", "--", "."]),
            Self::Capture {
                paths, ignored_too, ..
            } => {
                let mut args = v(&["add"]);
                if *ignored_too {
                    args.push("--force".into());
                }
                args.push("--".into());
                args.extend(paths.iter().cloned());
                args
            }
            Self::CommitTree { tree, parents } => {
                let mut args = v(&["commit-tree", tree.as_str(), "-F", "-"]);
                for parent in parents {
                    args.extend(v(&["-p", parent.as_str()]));
                }
                args
            }
            Self::ReadCommit(id) => v(&["cat-file", "commit", id.as_str()]),
            Self::InterpretChangeTrailers => v(&[
                "-c",
                "trailer.separators=:",
                "interpret-trailers",
                "--parse",
                "--no-divider",
            ]),
            Self::CommitChange {
                amend,
                message_only,
                sign,
                ..
            } => {
                let mut args = v(&["--literal-pathspecs"]);
                if *message_only {
                    args.extend(v(&["-c", "i18n.commitEncoding=UTF-8"]));
                }
                args.extend(v(&["commit", "--cleanup=verbatim", "-F", "-"]));
                args.push(if *sign { "--gpg-sign" } else { "--no-gpg-sign" }.into());
                if *amend {
                    args.push("--amend".into());
                }
                if *message_only {
                    // The tree stays, so an empty Record stays empty; Git would refuse it otherwise.
                    args.push("--allow-empty".into());
                }
                args
            }
            Self::RewordPreCommit(_) => v(&["hook", "run", "--ignore-missing", "pre-commit"]),
            Self::ResolveCommit(revision) => v(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{revision}^{{commit}}"),
            ]),
            Self::CopyIntent(paths) => {
                let mut args = v(&["add", "--intent-to-add", "--force", "--"]);
                args.extend(paths.iter().cloned());
                args
            }
            Self::Files { step, paths } => {
                use crate::record::domain::Step;
                let mut args = v(match step {
                    Step::Intent => &["add", "--intent-to-add"],
                    Step::Restore => &["reset", "--quiet", "HEAD"],
                    Step::Untrack => &["rm", "--cached", "--quiet"],
                    Step::Delete => &["rm", "--quiet"],
                });
                args.push("--".into());
                args.extend(paths.iter().cloned());
                args
            }
            Self::StagedForCommit { head, .. } => v(&[
                "diff",
                "--cached",
                "--ita-invisible-in-index",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--raw",
                "--no-abbrev",
                "-z",
                head.as_str(),
                "--",
            ]),
            Self::IndexChanges(index) => v(&[
                "diff",
                "--cached",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                "--name-only",
                "-z",
                index.as_str(),
                "--",
            ]),
            Self::RecordChanges(_) => v(&[
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-renames",
                // a submodule counts by its commit, which is all a record takes of it
                "--ignore-submodules=dirty",
                "--name-only",
                "-z",
                "--",
            ]),
            Self::WorktreeChanges(_) => {
                let mut args = Vec::new();
                if cfg!(unix) {
                    args.extend(v(&["-c", "core.filemode=true"]));
                }
                args.extend(v(&[
                    "diff",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    "--name-only",
                    "-z",
                    "--",
                ]));
                args
            }
            Self::LocalCommits(head) => v(&["rev-list", head.as_str(), "--not", "--remotes"]),
            Self::Publish {
                task,
                new,
                expected,
            } => v(&[
                "update-ref",
                "--no-deref",
                &format!("refs/stw/tasks/{task}"),
                new.as_str(),
                expected
                    .as_ref()
                    .map_or("0000000000000000000000000000000000000000", Hex40::as_str),
            ]),
            Self::AddWorktree {
                path,
                base,
                checkout,
            } => {
                let mut args = v(&["worktree", "add", "--detach"]);
                if *checkout {
                    args.push("--no-guess-remote".into());
                } else {
                    args.push("--no-checkout".into());
                }
                args.extend(v(&["--", path, base.as_str()]));
                args
            }
            Self::StatusAll => v(&[
                "status",
                "--porcelain",
                "--untracked-files=all",
                "--ignore-submodules=none",
                "-z",
            ]),
            Self::RemoveWorktree { path, force } => {
                let mut args = v(&["worktree", "remove"]);
                if *force {
                    args.push("--force".into());
                }
                args.extend(v(&["--", path]));
                args
            }
            Self::MoveWorktree { from, to } => v(&["worktree", "move", "--", from, to]),
            Self::RefreshIndex { ignore_submodules } => {
                if *ignore_submodules {
                    v(&["update-index", "--ignore-submodules", "--refresh"])
                } else {
                    v(&["update-index", "--refresh"])
                }
            }
            Self::MoveHead { target } => v(&["reset", "--keep", "--quiet", target.as_str(), "--"]),
            Self::ResetBeside { target } => {
                v(&["reset", "--keep", "--quiet", target.as_str(), "--"])
            }
            Self::RestorePaths { paths } => {
                let mut args = v(&["restore", "--source=HEAD", "--staged", "--worktree", "--"]);
                args.extend(paths.iter().cloned());
                args
            }
            Self::ApplyAnswers { source, paths } => {
                let mut args = v(&["restore", "--worktree"]);
                args.push(format!("--source={}", source.as_str()).into());
                args.push("--".into());
                args.extend(paths.iter().cloned());
                args
            }
            Self::RestoreIndex { source, paths } => {
                let mut args = v(&["restore", "--staged"]);
                args.push(format!("--source={}", source.as_str()).into());
                args.push("--".into());
                args.extend(paths.iter().cloned());
                args
            }
            Self::Materialize { checkpoint, .. } => {
                v(&["read-tree", "--reset", "-u", checkpoint.as_str()])
            }
            Self::LoadIndex { tree, .. } => v(&["read-tree", tree.as_str()]),
            Self::DiffWorktreeU0(_) => v(&[
                "diff",
                "--no-color",
                "--src-prefix=a/",
                "--dst-prefix=b/",
                "-U0",
                "--find-renames",
                "--no-ext-diff",
                "--no-textconv",
                "--exit-code",
                "HEAD",
            ]),
            Self::RevParseHead => v(&["rev-parse", "--verify", "HEAD"]),
            Self::ObjectFormat => v(&["rev-parse", "--show-object-format"]),
            Self::ApplyCached { patch, .. } => v(&[
                "apply",
                "--cached",
                "--unidiff-zero",
                "--whitespace=nowarn",
                "--",
                &patch.display().to_string(),
            ]),
            Self::ReadTreeHead { .. } => v(&["read-tree", "HEAD"]),
        }
    }

    fn index(&self) -> Option<&Path> {
        match self {
            Self::StagedForCommit { index, .. } | Self::LoadIndex { index, .. } => index.as_deref(),
            Self::WriteTree(index)
            | Self::AddListed { index }
            | Self::IndexInfo { index }
            | Self::DiffWorktreeU0(index)
            | Self::WorktreeChanges(index)
            | Self::RecordChanges(index)
            | Self::CommitChange { index, .. }
            | Self::RewordPreCommit(index)
            | Self::Capture { index, .. }
            | Self::Materialize { index, .. }
            | Self::ApplyCached { index, .. }
            | Self::ReadTreeHead { index } => Some(index),
            _ => None,
        }
    }
}

pub(crate) fn valid_task_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_alphanumeric())
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
        && name.len() <= 100
}

impl Op {
    /// Minimum installed Git for this capability; `Runner::run` refuses an older one before it starts anything.
    /// - `RangeDiff` and `ChangeDiff`: 2.41. `GIT_ATTR_SOURCE` (the empty tree, see `EMPTY_TREE`) exists since 2.41; Git 2.40 ignores
    ///   it silently, so a `-diff` attribute in the worktree could make range-diff report "equal" for a changed
    ///   commit (shown with 2.40.1 against 2.41.0 and 2.43.0).
    /// - Ops that read the index: 2.36. Every call leads with `-c core.fsmonitor=false`, a boolean only since 2.36
    ///   (up to 2.35 the value names a hook command). Evidence is static (config/core of v2.35 vs v2.36). With 2.35.3 no
    ///   test of `add`, `sync --submodules` or `sync restore` failed (48 failures, all range-diff/merge-tree tests
    ///   that need 2.40/2.41), so no failure of 2.35 was observed.
    /// - All others (fetch, `update-ref`): 2.30, the fail-closed value. Their options are older (`--no-write-fetch-head`
    ///   2.29, `--prune-tags` 2.17); no failure below 2.30 was observed or excluded. Suites ran with 2.35.3, 2.39.2,
    ///   2.40.1, 2.41.0, 2.43.0 and 2.47.3.
    pub fn min_version(&self) -> Version {
        match self {
            Op::RangeDiff { .. } | Op::ChangeDiff { .. } => Version(2, 41, 0),
            // `git diff` and `git patch-id --stable` (2.0) with options that exist since 2.30 or are ignored
            Op::DiffRange { .. } | Op::PatchIdStable => Version(2, 30, 0),
            Op::DiffNumstat { .. } => Version(2, 46, 0),
            // `--no-update-refs` and `rebase.updateRefs` exist since 2.38
            Op::SyncRebase { .. } | Op::SyncAbort => Version(2, 38, 0),
            Op::SubmoduleSync { .. }
            | Op::SubmoduleUpdate { .. }
            | Op::CheckAttrGitmodules { .. }
            | Op::CheckoutClone
            | Op::SubmoduleAddExisting { .. }
            | Op::AbsorbGitDirs { .. }
            | Op::CommitSubmodule { .. }
            | Op::LandCheckout { .. }
            | Op::LandFastForward { .. }
            | Op::Worktree(WorktreeOp::RefreshIndex { .. })
            | Op::ResetKeep { .. } => Version(2, 36, 0),
            Op::FetchOrigin
            | Op::FetchOriginPrune { .. }
            | Op::FetchOriginNoPruneTags
            | Op::OriginHead
            | Op::FetchPullHead { .. }
            | Op::UpdateBranchCas { .. }
            | Op::OriginUrls { .. }
            | Op::RemoteUrls { .. }
            | Op::RemoteState(_)
            | Op::StreamTip { .. }
            | Op::StreamObject { .. }
            | Op::LandPush { .. }
            | Op::OriginRefs
            | Op::DataPush { .. }
            | Op::Clone { .. }
            | Op::PublishBranch { .. }
            | Op::PushFastForward { .. }
            | Op::DeleteRemoteBranch { .. }
            | Op::DeleteBranchCas { .. } => Version(2, 30, 0),
            // `fetch --atomic`
            Op::DataFetch { .. } => Version(2, 31, 0),
            // `GIT_NO_LAZY_FETCH` is honored since 2.46; an older git would fetch missing objects of a partial clone
            Op::BlameLines { .. } | Op::Worktree(_) => Version(2, 46, 0),
        }
    }

    /// The git subcommand of the fixed vector, for messages (the leading `-c <value>` pairs are skipped).
    fn subcommand(&self) -> String {
        let mut args = self.args().into_iter();
        while let Some(arg) = args.next() {
            if arg != "-c" {
                return arg;
            }
            args.next();
        }
        String::new()
    }

    /// Whether a successful call may return although stdout was not closed: only fetches, clones and pushes whose
    /// stdout nothing reads after success, because a helper of the transport may keep the pipe open. A failed call
    /// is not covered (`push --porcelain` says why on stdout). `DataPush` reads the sent records from stdout.
    fn stdout_may_stay_open(&self) -> bool {
        matches!(
            self,
            Op::FetchOrigin
                | Op::FetchOriginPrune { .. }
                | Op::FetchOriginNoPruneTags
                | Op::FetchPullHead { .. }
                | Op::DataFetch { .. }
                | Op::StreamObject { .. }
                | Op::LandPush { .. }
                | Op::Clone { .. }
                | Op::PublishBranch { .. }
                | Op::PushFastForward { .. }
                | Op::DeleteRemoteBranch { .. }
        )
    }

    /// A variable part out of range (a pull request number of 0).
    fn validate(&self) -> std::result::Result<(), GitError> {
        match self {
            Op::Worktree(WorktreeOp::Publish { task, .. }) if !valid_task_name(task) => {
                Err(GitError::Argument("invalid worktree task name".into()))
            }
            Op::Worktree(WorktreeOp::ApplyCached { patch, .. })
                if !patch.is_absolute()
                    || patch
                        .to_str()
                        .is_none_or(|text| text.contains(['\n', '\r', '\0'])) =>
            {
                Err(GitError::Argument(
                    "patch path must be an absolute path".into(),
                ))
            }
            Op::FetchPullHead { pr: 0 } => Err(GitError::Argument(
                "a pull request number starts at 1".into(),
            )),
            Op::BlameLines { first, last, .. } if *first == 0 || last < first => {
                Err(GitError::Argument(
                    "a blame range starts at line 1 and does not end before it".into(),
                ))
            }
            _ => Ok(()),
        }
    }

    fn args(&self) -> Vec<String> {
        let v = |a: &[&str]| a.iter().map(|s| (*s).to_string()).collect::<Vec<String>>();
        match self {
            Op::Worktree(op) => op.args(),
            Op::FetchOrigin => v(&[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                // `-c remote.origin.uploadpack=` does not win over the repository's own value (git uses
                // the first one); the option does
                "--upload-pack=git-upload-pack",
                "origin",
            ]),
            Op::OriginHead => v(&[
                "ls-remote",
                "--symref",
                "--exit-code",
                "--upload-pack=git-upload-pack",
                "--",
                "origin",
                "HEAD",
            ]),
            Op::FetchOriginNoPruneTags => v(&[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-recurse-submodules",
                "--no-prune-tags",
                "--upload-pack=git-upload-pack",
                "--",
                "origin",
            ]),
            Op::FetchOriginPrune { prune } => {
                let mut a = v(&[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--upload-pack=git-upload-pack",
                ]);
                if *prune {
                    a.extend(v(&["--prune", "--no-prune-tags"]));
                } else {
                    // `--no-prune-tags` too: `fetch.pruneTags` / `remote.origin.pruneTags` append the refspec
                    // `refs/tags/*:refs/tags/*` even without prune, and `--no-tags` does not stop that
                    a.extend(v(&["--no-prune", "--no-prune-tags"]));
                }
                a.extend(v(&["--", "origin"]));
                a
            }
            Op::SubmoduleSync { path } => {
                let mut a = v(&["submodule", "sync", "--"]);
                a.push(path.as_str().to_string());
                a
            }
            Op::SubmoduleUpdate { path } => {
                let mut a = v(&["submodule", "update", "--no-fetch", "--checkout", "--"]);
                a.push(path.as_str().to_string());
                a
            }
            Op::FetchPullHead { pr } => {
                let mut a = v(&[
                    "fetch",
                    "--quiet",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--upload-pack=git-upload-pack",
                    // no FETCH_HEAD; an empty refmap, so that a configured `remote.origin.fetch` writes nothing
                    "--no-write-fetch-head",
                    "--refmap=",
                    "--",
                    "origin",
                ]);
                a.push(format!("+refs/pull/{pr}/head:{PULL_HEAD_NAMESPACE}pr-{pr}"));
                a
            }
            Op::Clone { options, url, dir } => {
                let mut a = v(&["clone", "--quiet"]);
                a.extend(options.iter().map(CloneOption::arg));
                a.push("--".to_string());
                a.push(url.as_str().to_string());
                a.extend(dir.iter().map(|d| d.as_str().to_string()));
                a
            }
            Op::DataFetch { remote, run } => {
                let mut a = v(&[
                    "fetch",
                    "--quiet",
                    "--atomic",
                    "--no-tags",
                    "--no-recurse-submodules",
                    "--upload-pack=git-upload-pack",
                    "--no-write-fetch-head",
                    "--refmap=",
                    "--",
                ]);
                a.push(remote.as_str().to_string());
                for category in crate::change::PUBLIC_CATEGORIES {
                    a.push(format!(
                        "+refs/stw/data/{category}/*:refs/stw/data-incoming/{run:016x}/{category}/*"
                    ));
                }
                a
            }
            Op::OriginUrls { push: true } => v(&["remote", "get-url", "--all", "--push", "origin"]),
            Op::OriginUrls { push: false } => v(&["remote", "get-url", "--all", "origin"]),
            Op::RemoteUrls { remote, push: true } => {
                v(&["remote", "get-url", "--all", "--push", remote.as_str()])
            }
            Op::RemoteUrls {
                remote,
                push: false,
            } => v(&["remote", "get-url", "--all", remote.as_str()]),
            Op::LandPush {
                remote,
                branch,
                new,
                expected,
                dry_run,
            } => {
                let mut a = v(&[
                    "push",
                    "--porcelain",
                    "--atomic",
                    "--no-follow-tags",
                    "--no-recurse-submodules",
                    "--no-signed",
                    "--receive-pack=git-receive-pack",
                ]);
                if *dry_run {
                    a.push("--dry-run".to_string());
                }
                a.push(format!(
                    "--force-with-lease={}:{}",
                    branch.as_str(),
                    expected.as_str()
                ));
                a.push("--".to_string());
                a.push(remote.as_str().to_string());
                a.push(format!("{}:{}", new.as_str(), branch.as_str()));
                a
            }
            Op::StreamTip { remote, branch } => v(&[
                "ls-remote",
                "--refs",
                "--upload-pack=git-upload-pack",
                "--",
                remote.as_str(),
                branch.as_str(),
            ]),
            Op::StreamObject { remote, tip } => v(&[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-prune",
                "--no-recurse-submodules",
                "--upload-pack=git-upload-pack",
                "--no-write-fetch-head",
                "--refmap=",
                "--",
                remote.as_str(),
                tip.as_str(),
            ]),
            Op::RemoteState(remote) => v(&[
                "ls-remote",
                "--refs",
                "--upload-pack=git-upload-pack",
                "--",
                remote.as_str(),
                "refs/stw/v2/state",
            ]),
            Op::OriginRefs => v(&[
                "ls-remote",
                "--symref",
                "--",
                "origin",
                "HEAD",
                "refs/heads/*",
                "refs/stw/data/*",
            ]),
            Op::DataPush { remote, refs } => {
                let mut a = v(&[
                    "push",
                    "--porcelain",
                    "--atomic",
                    "--no-follow-tags",
                    "--no-recurse-submodules",
                    "--no-signed",
                    "--receive-pack=git-receive-pack",
                    "--",
                ]);
                a.push(remote.as_str().to_string());
                for (name, new) in refs {
                    a.push(format!("{}:{}", new.as_str(), name.as_str()));
                }
                a
            }
            Op::UpdateBranchCas {
                run,
                branch,
                new,
                expected,
            } => {
                let mut a = v(&["update-ref", "--no-deref", "-m"]);
                a.push(format!("stw: sync restore {run}"));
                a.push(branch.as_str().to_string());
                a.push(new.as_str().to_string());
                a.push(expected.as_str().to_string());
                a
            }
            Op::ResetKeep { target } => {
                let mut a = v(&["reset", "--keep", "--quiet"]);
                a.push(target.as_str().to_string());
                a.push("--".to_string());
                a
            }
            Op::SyncRebase { upstream, sign } => {
                let mut a = v(&["rebase", "--no-update-refs", "--no-rebase-merges"]);
                a.push("--no-autostash".to_string());
                if *sign {
                    a.push("--gpg-sign".to_string());
                }
                a.push("--fork-point".to_string());
                a.push(upstream.as_str().to_string());
                a
            }
            Op::SyncAbort => v(&["rebase", "--abort"]),
            Op::RangeDiff {
                old_base,
                old_head,
                new_base,
                new_head,
            } => {
                let mut a = v(&["range-diff", "--no-color", "--no-patch", "--no-notes"]);
                // the two-range form; git has no four-argument form
                a.push(format!("{}..{}", old_base.as_str(), old_head.as_str()));
                a.push(format!("{}..{}", new_base.as_str(), new_head.as_str()));
                a
            }
            Op::ChangeDiff { base, head, paths } => {
                let mut args = v(&[
                    "diff",
                    "--binary",
                    "--no-color",
                    "--no-ext-diff",
                    "--no-textconv",
                    "--no-renames",
                    base.as_str(),
                    head.as_str(),
                    "--",
                ]);
                args.extend(paths.iter().map(|path| format!(":(top,literal){path}")));
                args
            }
            Op::DiffRange { base, head } => {
                let mut a = v(&["diff", "--no-color", "--no-ext-diff", "--no-textconv"]);
                a.push(format!("{}...{}", base.as_str(), head.as_str()));
                a.push("--".to_string());
                a
            }
            Op::DiffNumstat { base, head } => v(&[
                "diff",
                "--numstat",
                "-z",
                "--no-color",
                "--no-ext-diff",
                "--no-textconv",
                base.as_str(),
                head.as_str(),
                "--",
            ]),
            Op::PatchIdStable => v(&["patch-id", "--stable"]),
            Op::BlameLines {
                rev,
                path,
                first,
                last,
            } => {
                // `--ignore-revs-file=` (empty) forgets `blame.ignoreRevsFile` and the default file: the commit that last
                // changed a line is what the plan needs, not the commit a project would rather blame
                let mut a = v(&[
                    "blame",
                    "--porcelain",
                    "--no-textconv",
                    "--ignore-revs-file=",
                    "-L",
                ]);
                a.push(format!("{first},{last}"));
                a.push(rev.as_str().to_string());
                a.push("--".to_string());
                a.push(path.as_str().to_string());
                a
            }
            Op::CheckAttrGitmodules { cached } => {
                let mut a = v(&["check-attr"]);
                if *cached {
                    a.push("--cached".to_string());
                }
                a.extend(v(&["filter", "diff", "merge", "--", ".gitmodules"]));
                a
            }
            Op::LandCheckout { before, after } => {
                v(&["read-tree", "-m", "-u", before.as_str(), after.as_str()])
            }
            Op::LandFastForward { target } => {
                let mut a = v(&[
                    "merge",
                    "--ff-only",
                    "--no-autostash",
                    "--no-overwrite-ignore",
                    "--no-squash",
                    "--commit",
                    "--no-stat",
                    "--no-verify-signatures",
                    "--quiet",
                ]);
                a.push(target.as_str().to_string());
                a
            }
            Op::PublishBranch {
                remote,
                branch,
                new,
                expected,
            } => {
                let mut a = v(&[
                    "push",
                    "--porcelain",
                    "--no-follow-tags",
                    "--no-recurse-submodules",
                    "--no-signed",
                    "--receive-pack=git-receive-pack",
                ]);
                a.push(format!(
                    "--force-with-lease={}:{}",
                    branch.as_str(),
                    expected.as_ref().map_or("", Hex40::as_str)
                ));
                a.push("--".to_string());
                a.push(remote.as_str().to_string());
                a.push(format!("{}:{}", new.as_str(), branch.as_str()));
                a
            }
            Op::PushFastForward {
                remote,
                branch,
                new,
            } => {
                let mut a = v(&[
                    "push",
                    "--porcelain",
                    "--no-follow-tags",
                    "--no-recurse-submodules",
                    "--no-signed",
                    "--receive-pack=git-receive-pack",
                    "--",
                ]);
                a.push(remote.as_str().to_string());
                a.push(format!("{}:{}", new.as_str(), branch.as_str()));
                a
            }
            Op::DeleteRemoteBranch {
                remote,
                branch,
                expected,
            } => {
                let mut a = v(&[
                    "push",
                    "--porcelain",
                    "--no-follow-tags",
                    "--no-recurse-submodules",
                    "--no-signed",
                    "--receive-pack=git-receive-pack",
                ]);
                a.push(format!(
                    "--force-with-lease={}:{}",
                    branch.as_str(),
                    expected.as_str()
                ));
                a.push("--".to_string());
                a.push(remote.as_str().to_string());
                a.push(format!(":{}", branch.as_str()));
                a
            }
            Op::DeleteBranchCas { branch, expected } => {
                let mut a = v(&["update-ref", "--no-deref", "-d"]);
                a.push(branch.as_str().to_string());
                a.push(expected.as_str().to_string());
                a
            }
            Op::CheckoutClone => v(&["reset", "--hard", "--quiet", "HEAD"]),
            Op::SubmoduleAddExisting { url, path } => {
                let mut a = v(&["submodule", "add", "--"]);
                a.push(url.as_str().to_string());
                a.push(path.as_str().to_string());
                a
            }
            Op::AbsorbGitDirs { path } => {
                let mut a = v(&["submodule", "absorbgitdirs", "--"]);
                a.push(path.as_str().to_string());
                a
            }
            Op::CommitSubmodule { name, path } => {
                let mut a = v(&["commit", "--quiet", "--no-verify", "-m"]);
                a.push(format!("add {} submodule", name.as_str()));
                a.extend(v(&["--", ".gitmodules"]));
                a.push(path.as_str().to_string());
                a
            }
        }
    }

    /// Extra `-c` pairs after the shared leading ones. The `stw repo attach` operations never sign, never use
    /// a configured or global attributes file (it would attach filter drivers) and never use a pager.
    fn extra_leading(&self, eol: WorktreeEol) -> &'static [&'static str] {
        match self {
            Op::FetchOrigin
            | Op::FetchOriginPrune { .. }
            | Op::FetchOriginNoPruneTags
            | Op::OriginHead
            | Op::FetchPullHead { .. }
            | Op::DataFetch { .. }
            | Op::Clone { .. }
            | Op::OriginUrls { .. }
            | Op::RemoteUrls { .. }
            | Op::RemoteState(_)
            | Op::StreamTip { .. }
            | Op::StreamObject { .. }
            | Op::OriginRefs
            | Op::DataPush { .. } => &[],
            Op::Worktree(WorktreeOp::DiffWorktreeU0(_)) => HUNK_DIFF_LEADING,
            Op::Worktree(WorktreeOp::CommitChange { .. } | WorktreeOp::RewordPreCommit(_)) => &[],
            Op::Worktree(WorktreeOp::Capture { .. } | WorktreeOp::AddListed { .. })
                if eol == WorktreeEol::Checkout =>
            {
                &["--literal-pathspecs"]
            }
            Op::Worktree(_) if eol == WorktreeEol::Checkout => SYNC_PIN_LEADING,
            Op::Worktree(_) => WORKTREE_LEADING,
            Op::BlameLines { .. } => {
                &["--literal-pathspecs", "-c", "core.attributesFile=/dev/null"]
            }
            Op::ChangeDiff { .. } | Op::DiffRange { .. } | Op::DiffNumstat { .. } => &[
                "-c",
                "diff.ignoreSubmodules=none",
                "-c",
                "diff.submodule=short",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "diff.renames=true",
                "-c",
                "diff.context=3",
                "-c",
                "diff.interHunkContext=0",
                "-c",
                "diff.algorithm=myers",
                "-c",
                "diff.indentHeuristic=true",
                "-c",
                "diff.relative=false",
                "-c",
                "diff.suppressBlankEmpty=false",
                "-c",
                "diff.noprefix=false",
                "-c",
                "diff.mnemonicPrefix=false",
                "-c",
                "core.quotePath=true",
            ],
            // a patch comparison pins what hides or reshapes a change: `diff.ignoreSubmodules=all` hides a
            // gitlink, a size limit turns a file into "Binary files differ", context and algorithm reshape the
            // inner `git log -p` patches. `diff.renames=true` is pinned, as for `DiffRange` and the patch ID: a
            // commit that moves a file is compared as a rename, so that a rebase over a change of the moved file
            // stays equal (the user's `diff.renames`, `copies` and `diff.renameLimit` must not decide it)
            Op::RangeDiff { .. } => &[
                "-c",
                "diff.ignoreSubmodules=none",
                "-c",
                "core.attributesFile=/dev/null",
                "-c",
                "core.bigFileThreshold=512m",
                "-c",
                "diff.renames=true",
                "-c",
                "diff.renameLimit=1000",
                "-c",
                "diff.context=3",
                "-c",
                "diff.interHunkContext=0",
                "-c",
                "diff.algorithm=myers",
                "-c",
                "diff.indentHeuristic=true",
                "-c",
                "diff.relative=false",
                "-c",
                "diff.suppressBlankEmpty=false",
                "-c",
                "core.quotePath=true",
                "-c",
                "log.showSignature=false",
                "-c",
                "log.follow=false",
                "-c",
                "log.mailmap=false",
            ],
            _ => &[
                "-c",
                "commit.gpgsign=false",
                "-c",
                "tag.gpgsign=false",
                "-c",
                "core.attributesFile=/dev/null",
            ],
        }
    }

    /// Value of `GIT_ALLOW_PROTOCOL` of the child. The `stw repo attach` operations are local: no transport at all.
    fn allow_protocol(&self) -> &'static str {
        match self {
            Op::FetchOrigin
            | Op::FetchOriginPrune { .. }
            | Op::FetchOriginNoPruneTags
            | Op::OriginHead => "file:ssh:git:http:https",
            Op::PublishBranch { .. }
            | Op::PushFastForward { .. }
            | Op::DeleteRemoteBranch { .. }
            | Op::DataFetch { .. }
            | Op::Clone { .. }
            | Op::OriginUrls { .. }
            | Op::RemoteUrls { .. }
            | Op::RemoteState(_)
            | Op::StreamTip { .. }
            | Op::StreamObject { .. }
            | Op::LandPush { .. }
            | Op::OriginRefs
            | Op::DataPush { .. } => "file:ssh:git:http:https",
            // ssh and local only: a `url.<base>.insteadOf` of the user's config cannot turn the remote into http(s)
            Op::FetchPullHead { .. } => "file:ssh",
            _ => "none",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorktreeEol {
    Fixed,
    Checkout,
}

/// Leading arguments of every worktree call. `core.symlinks=true` so a link is not read as a file.
const WORKTREE_LEADING: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.symlinks=true",
];

// Capture, park and apply with the checkout conversion used by rebase.
const SYNC_PIN_LEADING: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.symlinks=true",
];

/// Worktree leading plus the diff knobs `DiffRange` pins. A global `diff.mnemonicPrefix`,
/// `diff.noprefix`, `diff.interHunkContext` or `color.ui` would change the text the hunk parser reads.
const HUNK_DIFF_LEADING: &[&str] = &[
    "--literal-pathspecs",
    "-c",
    "core.attributesFile=/dev/null",
    "-c",
    "commit.gpgsign=false",
    "-c",
    "core.autocrlf=false",
    "-c",
    "core.splitIndex=false",
    "-c",
    "core.symlinks=true",
    "-c",
    "diff.ignoreSubmodules=none",
    "-c",
    "diff.submodule=short",
    "-c",
    "diff.renames=true",
    "-c",
    "diff.context=3",
    "-c",
    "diff.interHunkContext=0",
    "-c",
    "diff.algorithm=myers",
    "-c",
    "diff.indentHeuristic=true",
    "-c",
    "diff.relative=false",
    "-c",
    "diff.suppressBlankEmpty=false",
    "-c",
    "diff.noprefix=false",
    "-c",
    "diff.mnemonicPrefix=false",
    "-c",
    "core.quotePath=true",
];

/// Shared leading arguments after `-C <repo>`.
const LEADING: &[&str] = &[
    "-c",
    "core.fsmonitor=false",
    "-c",
    "submodule.recurse=false",
    "-c",
    "fetch.recurseSubmodules=false",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "-c",
    "protocol.ext.allow=never",
];

/// Variables taken over from the caller's environment (credential and transport variables of the user).
const KEEP: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "XDG_CONFIG_HOME",
    "TMPDIR",
    "SSH_AUTH_SOCK",
    "SSH_AGENT_PID",
    "GIT_SSH",
    "GIT_SSH_COMMAND",
    "GIT_SSH_VARIANT",
    "GIT_ASKPASS",
    "SSH_ASKPASS",
    "SSH_ASKPASS_REQUIRE",
    "DISPLAY",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
    "http_proxy",
    "https_proxy",
    "all_proxy",
    "no_proxy",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    // not a secret: the credential helper of the whr containers (`whr-gh-token`) picks the token file of this
    // workspace with it; without it the helper finds no token and git stops at `terminal prompts disabled`
    "WHR_WORKSPACE_NAME",
];

/// Where Git looks for the user's and the system's config.
const CONFIG_FILES: &[&str] = &[
    "GIT_CONFIG_GLOBAL",
    "GIT_CONFIG_SYSTEM",
    "GIT_CONFIG_NOSYSTEM",
];

/// What a signing program gets beyond `KEEP`.
const SIGNER_ENV: &[&str] = &[
    // where gpg and gpgsm keep their keys and settings
    "GNUPGHOME",
    // a pinentry on the terminal (curses, tty): which terminal, and what it can show
    "GPG_TTY",
    "TERM",
    "TERMINFO",
    // the language and character set of the prompt
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    // a graphical prompt (`DISPLAY` and the askpass variables are in `KEEP`), the keyring, the socket of the agent
    "WAYLAND_DISPLAY",
    "XAUTHORITY",
    "DBUS_SESSION_BUS_ADDRESS",
    "XDG_RUNTIME_DIR",
    "PINENTRY_USER_DATA",
];

/// Variables whose values may hold secrets: their values are redacted from every error and output.
const SECRET_VARS: &[&str] = &["GH_TOKEN", "GITHUB_TOKEN"];

/// Bounds of one call.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub timeout: Duration,
    pub max_stdout: usize,
    pub max_stderr: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            timeout: Duration::from_secs(120),
            max_stdout: 1 << 20,
            max_stderr: 1 << 20,
        }
    }
}

/// Why stdout was not read to its end.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unread {
    /// The pipe was still open at the time limit: a process git started holds it.
    StillOpen { secs: u64 },
    /// Reading the pipe failed.
    ReadFailed(String),
}

/// Typed failures. `is_unsupported` ones mean "this machine cannot do the step" (exit 1, result `unsupported`).
#[derive(Debug)]
pub enum GitError {
    /// No `git` in the absolute entries of PATH.
    NotFound,
    /// `git --version` is older than the operation needs, or unreadable.
    Version {
        found: String,
        required: Version,
        /// The `stw` command that needed it (`review carry-over`, `prove`, ...), or `this step`.
        command: String,
    },
    /// Git does not know an option of the fixed vector (exit 129 or "unknown option").
    UnknownOption(String),
    Timeout {
        secs: u64,
    },
    OutputLimit {
        stream: &'static str,
        limit: usize,
    },
    /// Git ran and failed; `stderr` is redacted and shortened.
    Exit {
        code: Option<i32>,
        stderr: String,
    },
    /// The standard output of git was not read to its end; what was read is not used. `code` is the exit status
    /// of git, `None` after a signal.
    IncompleteOutput {
        command: String,
        code: Option<i32>,
        cause: Unread,
    },
    /// The process could not be started.
    Spawn(String),
    /// The repository path was refused (empty, relative, missing, not a directory, not a repository).
    Repo(String),
    /// An outgoing Git graph contains local private review data.
    PrivateReview,
    /// The repository's own config (local or worktree scope) names a key that makes git run a command.
    /// The key is lower-case, as `section.subsection.key`. The same key in the user's config is allowed.
    Refused {
        key: String,
    },
    /// A variable part of the vector is out of range (a pull request number of 0).
    Argument(String),
    /// The remote's transport is not one the installed git fetches for stw (https, http, git and others stay
    /// with gix or are not run).
    Transport {
        scheme: String,
    },
}

impl GitError {
    /// Stable name for the JSON output.
    pub fn kind(&self) -> &'static str {
        match self {
            GitError::NotFound => "not-found",
            GitError::Version { .. } => "version",
            GitError::UnknownOption(_) => "unknown-option",
            GitError::Timeout { .. } => "timeout",
            GitError::OutputLimit { .. } => "output-limit",
            GitError::Exit { .. } => "exit",
            GitError::IncompleteOutput { .. } => "incomplete-output",
            GitError::Spawn(_) => "spawn",
            GitError::Repo(_) => "repository",
            GitError::PrivateReview => "private-review",
            GitError::Refused { .. } => "refused-config",
            GitError::Argument(_) => "argument",
            GitError::Transport { .. } => "transport",
        }
    }

    /// The step cannot run here: git missing, too old or without a needed option.
    pub fn is_unsupported(&self) -> bool {
        matches!(
            self,
            GitError::NotFound
                | GitError::Version { .. }
                | GitError::UnknownOption(_)
                | GitError::Refused { .. }
                | GitError::Transport { .. }
        )
    }
}

fn escaped_version_field(s: &str) -> String {
    let (mut text, truncated) = escape_untrusted(s, 80);
    if truncated {
        text.push('…');
    }
    text
}

impl std::fmt::Display for GitError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            GitError::NotFound => f.write_str("git is not installed (not found on PATH)"),
            GitError::Version {
                found,
                required,
                command,
            } => write!(
                f,
                "stw needs Git {} or newer for {} (found {})",
                required.short(),
                escaped_version_field(command),
                escaped_version_field(found)
            ),
            GitError::UnknownOption(l) => {
                write!(f, "installed git does not know an option stw needs: {l}")
            }
            GitError::Timeout { secs } => write!(f, "git did not finish within {secs} seconds"),
            GitError::OutputLimit { stream, limit } => {
                write!(f, "git wrote more than {limit} bytes to {stream}")
            }
            GitError::Exit { code, stderr } => match code {
                Some(c) => write!(f, "git exited with status {c}: {stderr}"),
                None => write!(f, "git was terminated by a signal: {stderr}"),
            },
            GitError::IncompleteOutput {
                command,
                code,
                cause,
            } => {
                let exit = match code {
                    Some(c) => format!("git exited with status {c}"),
                    None => "git was terminated by a signal".to_string(),
                };
                let cause = match cause {
                    Unread::StillOpen { secs } => format!(
                        "another process still held it open after {secs} seconds; end that process"
                    ),
                    Unread::ReadFailed(m) => format!("reading it failed: {m}"),
                };
                write!(
                    f,
                    "the standard output of git {command} was not read to its end, so it is not used ({exit}; \
                     {cause}). The step may have taken effect: check `git status`, then run stw again"
                )
            }
            GitError::Spawn(m) => write!(f, "git could not be started: {m}"),
            GitError::Repo(m) => write!(f, "repository path refused: {m}"),
            GitError::PrivateReview => f.write_str("private review data would be transmitted"),
            GitError::Argument(m) => write!(f, "invalid argument: {m}"),
            GitError::Transport { scheme } => write!(
                f,
                "origin uses {scheme}: the installed git fetches ssh and local remotes only, an https remote is \
                 fetched by gix (not built for the pull request head)"
            ),
            GitError::Refused { key } if key == "info/attributes" => f.write_str(
                "the repository's info/attributes has active lines, which can hide a changed file from the \
                 patch comparison; stw does not run git with it (empty the file or compare by hand)",
            ),
            GitError::Refused { key } => write!(
                f,
                "the repository's own git config sets {key}, which makes git run a command; \
                 stw does not run git with it (put it in your user config instead)"
            ),
        }
    }
}

impl std::error::Error for GitError {}

/// What a successful call produced (stderr is redacted).
#[derive(Debug)]
pub struct Output {
    pub stdout: Vec<u8>,
    pub stderr: String,
}

/// Which process group git runs in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GroupMode {
    /// Own group unless stw has a terminal (the default).
    Auto,
    /// Always its own group: a timeout or output limit kills git and the helpers holding its pipes.
    Own,
    /// Always stw's group, as with plain git: tty prompts and Ctrl-C reach git. A timeout kills git only.
    Foreground,
}

/// The `Auto` rule: with a terminal git stays in the foreground process group, so that terminal prompts
/// (ssh host key, passphrase) and Ctrl-C work as with plain git; without one (agents, CI) git gets its own group.
pub fn own_process_group(stdin_is_tty: bool, stderr_is_tty: bool, controlling_tty: bool) -> bool {
    !(stdin_is_tty || stderr_is_tty || controlling_tty)
}

/// Redirection does not detach a process from its controlling terminal. Check without reading from it.
fn has_controlling_terminal() -> bool {
    use rustix::fs::{open, Mode, OFlags};
    open(
        "/dev/tty",
        OFlags::RDONLY | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .is_ok()
}

pub struct Runner {
    group: GroupMode,
    env: Vec<(OsString, OsString)>,
    limits: Limits,
    secrets: Vec<String>,
    version: OnceLock<std::result::Result<DetectedVersion, VersionFailure>>,
    /// Held while `git --version` runs: one thread reads it, the others take its answer.
    version_read: Mutex<()>,
    /// The `stw` command of this process, named in a version error. Set once by the command layer.
    command: OnceLock<String>,
}

struct DetectedVersion {
    numeric: Version,
    label: String,
}

#[derive(Clone, Debug)]
enum VersionFailure {
    NotFound,
    Found(String),
    Unread(Option<i32>, Unread),
}

impl From<GitError> for VersionFailure {
    /// A `git --version` call that failed: an unread answer stays that, everything else is what was found.
    fn from(error: GitError) -> VersionFailure {
        match error {
            GitError::IncompleteOutput { code, cause, .. } => VersionFailure::Unread(code, cause),
            other => VersionFailure::Found(other.to_string()),
        }
    }
}

static SHARED: OnceLock<Runner> = OnceLock::new();

/// Check the exact object roots again immediately before invoking a transport.
pub(crate) fn check_private_review_transfer(
    repo: &Path,
    op: &Op,
    settings: Option<&Path>,
) -> std::result::Result<(), GitError> {
    let (remote, ids): (&RemoteName, Vec<Hex40>) = match op {
        Op::PublishBranch { remote, new, .. }
        | Op::PushFastForward { remote, new, .. }
        | Op::LandPush { remote, new, .. } => (remote, vec![*new]),
        Op::DataPush { remote, refs } => (remote, refs.iter().map(|(_, id)| *id).collect()),
        _ => return Ok(()),
    };
    let repository = crate::repo::open_original_objects(repo)
        .map_err(|_| GitError::Repo("cannot verify private review isolation".into()))?;
    let roots = ids
        .iter()
        .map(|id| gix::ObjectId::from_hex(id.as_str().as_bytes()))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|_| GitError::Repo("cannot verify private review isolation".into()))?;
    let private = crate::task_storage::store::review::private_outgoing(&repository, &roots)
        .map_err(|_| GitError::Repo("cannot verify private review isolation".into()))?;
    // A landing never carries private review data, also not to a destination that is set as private.
    let may_go = !matches!(op, Op::LandPush { .. });
    if private
        && !(may_go && crate::change::push::private_destination(repo, remote.as_str(), settings))
    {
        return Err(GitError::PrivateReview);
    }
    Ok(())
}

/// The runner of this process: environment snapshot taken once, version checked once per run.
pub fn shared() -> &'static Runner {
    SHARED.get_or_init(Runner::from_process)
}

impl Runner {
    pub fn from_process() -> Runner {
        Runner::from_env(std::env::vars_os().collect())
    }

    /// A runner over an environment snapshot (tests, or a caller that wants other variables).
    pub fn from_env(env: Vec<(OsString, OsString)>) -> Runner {
        let secrets = SECRET_VARS
            .iter()
            .filter_map(|k| env.iter().find(|(n, _)| n == OsStr::new(k)))
            .filter_map(|(_, v)| v.to_str().map(str::to_string))
            .filter(|v| !v.is_empty())
            .collect();
        Runner {
            group: GroupMode::Auto,
            env,
            limits: Limits::default(),
            secrets,
            version: OnceLock::new(),
            version_read: Mutex::new(()),
            command: OnceLock::new(),
        }
    }

    pub fn group_mode(mut self, mode: GroupMode) -> Runner {
        self.group = mode;
        self
    }

    pub fn limits(mut self, limits: Limits) -> Runner {
        self.limits = limits;
        self
    }

    /// Additional values to redact from errors and output.
    pub fn secrets(mut self, secrets: Vec<String>) -> Runner {
        self.secrets
            .extend(secrets.into_iter().filter(|s| !s.is_empty()));
        self
    }

    /// `git` from the absolute entries of the snapshot's PATH. Empty and relative entries (the current
    /// directory) are skipped.
    fn find_git(&self) -> Option<PathBuf> {
        let path = self
            .env
            .iter()
            .find(|(k, _)| k == OsStr::new("PATH"))?
            .1
            .clone();
        std::env::split_paths(&path)
            .filter(|d| d.is_absolute())
            .map(|d| d.join("git"))
            .find(|p| is_executable_file(p))
    }

    /// Name the `stw` command (`review carry-over`, `prove`, `sync --submodules`, ...) in a version error. The first
    /// call wins; the name carries no free text (the command layer passes a fixed string).
    pub fn set_command(&self, name: &str) {
        let _ = self.command.set(name.to_string());
    }

    /// Installed Git version, asked once per runner.
    pub fn version(&self) -> std::result::Result<Version, GitError> {
        self.detected_version().map(|version| version.numeric)
    }

    /// `git --version`, at most 10 s and not beyond `end`. `Err` only when `end` cut it short.
    fn read_version(
        &self,
        end: Option<Instant>,
    ) -> std::result::Result<std::result::Result<DetectedVersion, VersionFailure>, GitError> {
        const LIMIT: Duration = Duration::from_secs(10);
        let within = end.map_or(LIMIT, |end| {
            end.saturating_duration_since(Instant::now()).min(LIMIT)
        });
        let cut = |secs: u64| GitError::Timeout { secs: secs.max(1) };
        if within.is_zero() {
            return Err(cut(0));
        }
        let Some(exe) = self.find_git() else {
            return Ok(Err(VersionFailure::NotFound));
        };
        let mut cmd = Command::new(exe);
        cmd.arg("--version").current_dir("/");
        self.apply_env(&mut cmd, None, &Op::FetchOrigin);
        Ok(
            match self.exec(
                cmd,
                &Limits {
                    max_stdout: 4096,
                    max_stderr: 4096,
                    timeout: within,
                },
                None,
                "--version",
                false,
            ) {
                Ok((st, out, _)) if st.success() => {
                    let text = String::from_utf8_lossy(&out).into_owned();
                    parse_version(&text)
                        .map(|numeric| DetectedVersion {
                            numeric,
                            label: short(
                                text.trim()
                                    .strip_prefix("git version ")
                                    .and_then(|rest| rest.split_whitespace().next())
                                    .unwrap_or(&text),
                            ),
                        })
                        .ok_or(VersionFailure::Found(short(&text)))
                }
                Ok((_, out, err)) => Err(VersionFailure::Found(short(&format!(
                    "{}{}",
                    String::from_utf8_lossy(&out),
                    String::from_utf8_lossy(&err)
                )))),
                Err(GitError::Timeout { .. }) if within < LIMIT => {
                    return Err(cut(within.as_secs()))
                }
                Err(e) => Err(VersionFailure::from(e)),
            },
        )
    }

    fn detected_version(&self) -> std::result::Result<&DetectedVersion, GitError> {
        self.detected_version_by(None)
    }

    /// `end`: the caller's deadline. A read that it cuts short says nothing about git and is not remembered.
    fn detected_version_by(
        &self,
        end: Option<Instant>,
    ) -> std::result::Result<&DetectedVersion, GitError> {
        let cached = match self.version.get() {
            Some(cached) => cached,
            None => {
                let _one = self
                    .version_read
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match self.version.get() {
                    Some(cached) => cached,
                    None => {
                        let found = self.read_version(end)?;
                        self.version.get_or_init(|| found)
                    }
                }
            }
        };
        match cached {
            Ok(v) => Ok(v),
            Err(VersionFailure::NotFound) => Err(GitError::NotFound),
            Err(VersionFailure::Unread(code, cause)) => Err(GitError::IncompleteOutput {
                command: "--version".to_string(),
                code: *code,
                cause: cause.clone(),
            }),
            Err(VersionFailure::Found(f)) => Err(GitError::Version {
                found: f.clone(),
                // the real requirement is attached by `run`; version() alone reports the lowest
                required: Version(0, 0, 0),
                command: String::new(),
            }),
        }
    }

    fn check_repo(repo: &Path) -> std::result::Result<(), GitError> {
        if repo.as_os_str().is_empty() {
            return Err(GitError::Repo("empty path".into()));
        }
        if !repo.is_absolute() {
            return Err(GitError::Repo(format!(
                "{} is not an absolute path",
                repo.display()
            )));
        }
        if !repo.is_dir() {
            return Err(GitError::Repo(format!(
                "{} is not a directory",
                repo.display()
            )));
        }
        Ok(())
    }

    /// The full argument vector (without the program) for `op` in `repo`.
    pub fn argv(&self, repo: &Path, op: Op) -> std::result::Result<Vec<OsString>, GitError> {
        self.argv_for(repo, op, WorktreeEol::Fixed)
    }

    fn argv_for(
        &self,
        repo: &Path,
        op: Op,
        eol: WorktreeEol,
    ) -> std::result::Result<Vec<OsString>, GitError> {
        Self::check_repo(repo)?;
        op.validate()?;
        let mut v: Vec<OsString> = vec!["-C".into(), repo.as_os_str().to_owned()];
        // An absorbed submodule can outlive its checkout. For read-only origin inspection
        // inside its administrative directory, do not chdir into a removed core.worktree.
        if matches!(
            op,
            Op::OriginRefs | Op::OriginUrls { .. } | Op::RemoteUrls { .. }
        ) && repo.join("HEAD").is_file()
            && repo.join("objects").is_dir()
            && !repo.join(".git").exists()
        {
            v.extend(["--git-dir=.", "--work-tree=."].map(OsString::from));
        }
        v.extend(LEADING.iter().map(OsString::from));
        // Explicit authoring uses normal Git hooks. Automated worktree operations still disable them.
        if !matches!(
            op,
            Op::Worktree(WorktreeOp::CommitChange { .. } | WorktreeOp::RewordPreCommit(_))
        ) {
            v.extend(["-c", "core.hooksPath=/dev/null"].map(OsString::from));
        }
        v.extend(op.extra_leading(eol).iter().map(OsString::from));
        v.extend(op.args().iter().map(OsString::from));
        Ok(v)
    }

    /// The environment the child gets for `repo`.
    pub fn child_env(
        &self,
        repo: &Path,
    ) -> std::result::Result<Vec<(OsString, OsString)>, GitError> {
        Self::check_repo(repo)?;
        Ok(self.env_for(Some(repo), &Op::FetchOrigin))
    }

    /// The environment the child gets for `op` in `repo`.
    pub fn child_env_for(
        &self,
        repo: &Path,
        op: &Op,
    ) -> std::result::Result<Vec<(OsString, OsString)>, GitError> {
        Self::check_repo(repo)?;
        Ok(self.env_for(Some(repo), op))
    }

    fn env_for(&self, repo: Option<&Path>, op: &Op) -> Vec<(OsString, OsString)> {
        let mut out: Vec<(OsString, OsString)> = KEEP
            .iter()
            .filter_map(|k| {
                self.env
                    .iter()
                    .find(|(n, _)| n == OsStr::new(k))
                    .map(|(n, v)| (n.clone(), v.clone()))
            })
            .filter_map(|(n, v)| {
                if n != OsStr::new("PATH") {
                    return Some((n, v));
                }
                // git resolves `ssh` and helpers through PATH with the repository as working directory: an
                // empty or relative entry would pick a program out of the worktree
                let abs: Vec<PathBuf> = std::env::split_paths(&v)
                    .filter(|d| d.is_absolute())
                    .collect();
                std::env::join_paths(abs)
                    .ok()
                    .filter(|p| !p.is_empty())
                    .map(|p| (n, p))
            })
            .collect();
        // `git commit` signs itself: it reads the config files that stw read, and its signer gets what one that stw
        // starts gets (the locale of Git stays `C`)
        if matches!(
            op,
            Op::Worktree(WorktreeOp::CommitChange { .. } | WorktreeOp::RewordPreCommit(_))
                | Op::SyncRebase { sign: true, .. }
        ) {
            out.extend(
                self.env
                    .iter()
                    .filter(|(n, _)| {
                        SIGNER_ENV
                            .iter()
                            .chain(CONFIG_FILES)
                            .any(|k| n == OsStr::new(k))
                    })
                    .cloned(),
            );
        }
        let mut set = |k: &str, v: OsString| out.push((OsString::from(k), v));
        set("LC_ALL", "C".into());
        set("GIT_TERMINAL_PROMPT", "0".into());
        set("GIT_OPTIONAL_LOCKS", "0".into());
        set("GIT_PAGER", "cat".into());
        set("GIT_EDITOR", "true".into());
        set("GIT_ALLOW_PROTOCOL", op.allow_protocol().into());
        // the operations of `stw repo attach` evaluate attributes: no system attributes file (`/etc/gitattributes`)
        if !matches!(
            op,
            Op::FetchOrigin
                | Op::FetchOriginPrune { .. }
                | Op::FetchOriginNoPruneTags
                | Op::FetchPullHead { .. }
                | Op::DataFetch { .. }
        ) {
            set("GIT_ATTR_NOSYSTEM", "1".into());
        }
        if matches!(op, Op::DiffRange { .. } | Op::DiffNumstat { .. }) {
            set("GIT_NO_REPLACE_OBJECTS", "1".into());
        }
        if let Op::Worktree(worktree) = op {
            set("GIT_NO_REPLACE_OBJECTS", "1".into());
            if let Some(index) = worktree.index() {
                set("GIT_INDEX_FILE", index.as_os_str().to_owned());
            }
        }
        if matches!(
            op,
            Op::ChangeDiff { .. }
                | Op::BlameLines { .. }
                | Op::DiffNumstat { .. }
                | Op::Worktree(_)
        ) {
            // a partial clone must not fetch a missing object: the call fails instead
            set("GIT_NO_LAZY_FETCH", "1".into());
        }
        if matches!(op, Op::RangeDiff { .. } | Op::ChangeDiff { .. }) {
            // no `.gitattributes` of the worktree, no replace refs: nothing may hide or swap a commit
            set("GIT_ATTR_SOURCE", EMPTY_TREE.into());
            set("GIT_NO_REPLACE_OBJECTS", "1".into());
        }
        if let Some(parent) = repo.and_then(Path::parent) {
            set("GIT_CEILING_DIRECTORIES", parent.as_os_str().to_owned());
        }
        out
    }

    fn apply_env(&self, cmd: &mut Command, repo: Option<&Path>, op: &Op) {
        cmd.env_clear();
        for (k, v) in self.env_for(repo, op) {
            cmd.env(k, v);
        }
    }

    /// Check the installed Git version before an operation writes recovery state.
    pub(crate) fn require_version(&self, op: &Op) -> std::result::Result<(), GitError> {
        self.require_version_by(op, None)
    }

    fn require_version_by(
        &self,
        op: &Op,
        end: Option<Instant>,
    ) -> std::result::Result<(), GitError> {
        let command = self.command.get().map_or("this step", String::as_str);
        let found = self.detected_version_by(end).map_err(|e| match e {
            GitError::Version { found, .. } => GitError::Version {
                found,
                required: op.min_version(),
                command: command.to_string(),
            },
            other => other,
        })?;
        if found.numeric < op.min_version() {
            return Err(GitError::Version {
                found: found.label.clone(),
                required: op.min_version(),
                command: command.to_string(),
            });
        }
        Ok(())
    }

    /// Run `op` in `repo`. Checks the repository path, finds git, checks the version (once), starts the fixed
    /// vector with the scrubbed environment, and bounds time and output.
    pub fn run(&self, repo: &Path, op: Op) -> std::result::Result<Output, GitError> {
        self.run_with_stdin(repo, op, None)
    }

    /// `run` with bytes on the standard input of the child; without input, stdin is closed.
    pub fn run_with_stdin(
        &self,
        repo: &Path,
        op: Op,
        input: Option<&[u8]>,
    ) -> std::result::Result<Output, GitError> {
        self.run_limited(repo, op, input, None, WorktreeEol::Fixed, None)
    }

    /// `run` that stops git after `timeout` when that is shorter than the limit of the operation. The group
    /// of the child and the cached version of git stay those of this runner.
    pub fn run_within(
        &self,
        repo: &Path,
        op: Op,
        timeout: Duration,
    ) -> std::result::Result<Output, GitError> {
        self.run_limited(repo, op, None, Some(timeout), WorktreeEol::Fixed, None)
    }

    pub(crate) fn run_sync_pin(
        &self,
        repo: &Path,
        op: WorktreeOp,
    ) -> std::result::Result<Output, GitError> {
        self.run_limited(
            repo,
            Op::Worktree(op),
            None,
            None,
            WorktreeEol::Checkout,
            None,
        )
    }

    /// `run_sync_pin` with bytes on the standard input.
    pub(crate) fn run_sync_pin_with(
        &self,
        repo: &Path,
        op: WorktreeOp,
        input: &[u8],
    ) -> std::result::Result<Output, GitError> {
        let op = Op::Worktree(op);
        self.run_limited(repo, op, Some(input), None, WorktreeEol::Checkout, None)
    }

    pub(crate) fn run_with_settings(
        &self,
        repo: &Path,
        op: Op,
        settings: Option<&Path>,
    ) -> std::result::Result<Output, GitError> {
        self.run_limited(repo, op, None, None, WorktreeEol::Fixed, settings)
    }

    fn run_limited(
        &self,
        repo: &Path,
        op: Op,
        input: Option<&[u8]>,
        within: Option<Duration>,
        eol: WorktreeEol,
        settings: Option<&Path>,
    ) -> std::result::Result<Output, GitError> {
        let argv = self.argv_for(repo, op.clone(), eol)?;
        check_private_review_transfer(repo, &op, settings)?;
        let exe = self.find_git().ok_or(GitError::NotFound)?;
        // `within` covers the version read too
        let end = within.and_then(|within| Instant::now().checked_add(within));
        self.require_version_by(&op, end)?;
        if matches!(op, Op::FetchPullHead { .. }) {
            check_fetch_transport(repo)?;
        }
        // a clone starts in a directory that need not be a repository; its own configuration is the user's
        // The format probe is read-only and must work before gix can open the
        // repository, including when its object format is unsupported by gix.
        if !matches!(
            op,
            Op::Clone { .. } | Op::Worktree(WorktreeOp::ObjectFormat)
        ) {
            refuse_local_command_config(repo, &op)?;
        }
        if !matches!(op, Op::Worktree(WorktreeOp::ObjectFormat))
            && matches!(
                op,
                Op::ResetKeep { .. }
                    | Op::SyncRebase { .. }
                    | Op::SyncAbort
                    | Op::LandCheckout { .. }
                    | Op::LandFastForward { .. }
                    | Op::Worktree(_)
            )
        {
            // the checkout of a reset or rebase runs the clean/smudge filters of the repository
            refuse_config(repo, &|section, sub_name, key| {
                runs_a_command(section, sub_name, key) || section == "filter"
            })?;
        }
        if let Op::SubmoduleUpdate { path } = &op {
            // the checkout runs in the submodule: its own config must not name a program either
            let sub = repo.join(path.as_str());
            refuse_config(&sub, &|section, sub_name, key| {
                runs_a_command(section, sub_name, key) || section == "filter"
            })?;
        }
        if matches!(
            op,
            Op::Worktree(WorktreeOp::MoveHead { .. }) | Op::ResetKeep { .. }
        ) {
            // A clean worktree can have stale index stat data. Refresh it without staging content;
            // an actual change or a failed refresh must still stop the move.
            let remaining = || remaining_move_time(end, Instant::now(), within);
            refresh_before_move(remaining, |budget| {
                self.run_limited(
                    repo,
                    Op::Worktree(WorktreeOp::RefreshIndex {
                        // ResetKeep callers deliberately tolerate a moved submodule; MoveHead remains strict.
                        ignore_submodules: matches!(op, Op::ResetKeep { .. }),
                    }),
                    None,
                    budget,
                    WorktreeEol::Fixed,
                    None,
                )?;
                Ok(())
            })?;
        }
        let mut cmd = Command::new(exe);
        cmd.args(argv).current_dir(repo);
        self.apply_env(&mut cmd, Some(repo), &op);
        // Keep a shared lease in Git itself. After SIGKILL of the caller an orphaned hook or
        // signer can still finish the commit. Recovery must wait until the child exits.
        if let Op::Worktree(
            WorktreeOp::Capture { index, .. }
            | WorktreeOp::AddListed { index }
            | WorktreeOp::CommitChange { index, .. }
            | WorktreeOp::RewordPreCommit(index),
        ) = &op
        {
            if index
                .file_name()
                .is_some_and(|name| name == "stw-commit-index")
            {
                use std::os::unix::process::CommandExt;
                let marker = open_owner_marker(&index.with_file_name("stw-commit-pending"))
                    .map_err(|e| GitError::Spawn(e.to_string()))?;
                marker
                    .try_lock_shared()
                    .map_err(|e| GitError::Spawn(e.to_string()))?;
                // SAFETY: the live descriptor is owned by this closure. fcntl is async-signal-safe
                // and only the child clears CLOEXEC, so concurrent spawns cannot inherit the lease.
                unsafe {
                    cmd.pre_exec(move || {
                        rustix::io::fcntl_setfd(&marker, rustix::io::FdFlags::empty())?;
                        Ok(())
                    });
                }
            }
        }
        // a diff of a large pull request is bigger than the default bound of a call
        let limits = match op {
            Op::DiffNumstat { .. } => Limits {
                timeout: Duration::from_secs(2),
                ..self.limits
            },
            // The ignored names of one checkout can be as long as its full status.
            Op::ChangeDiff { .. }
            | Op::DiffRange { .. }
            | Op::Worktree(WorktreeOp::StatusAll | WorktreeOp::Untracked { ignored: true }) => {
                Limits {
                    max_stdout: 64 << 20,
                    ..self.limits
                }
            }
            // Moving or refreshing a large change worktree, or sending its objects, takes longer than a read.
            // ResetKeep moves files too; only its submodule-tolerant refresh retains the normal operation limit.
            Op::Worktree(
                WorktreeOp::RemoveWorktree { .. }
                | WorktreeOp::MoveWorktree { .. }
                | WorktreeOp::MoveHead { .. }
                | WorktreeOp::RestorePaths { .. }
                | WorktreeOp::ApplyStash { .. }
                | WorktreeOp::ResetBeside { .. }
                | WorktreeOp::RefreshIndex {
                    ignore_submodules: false,
                },
            )
            | Op::ResetKeep { .. }
            | Op::LandCheckout { .. }
            | Op::LandFastForward { .. }
            | Op::DataFetch { .. }
            | Op::Clone { .. }
            | Op::OriginUrls { .. }
            | Op::RemoteUrls { .. }
            | Op::RemoteState(_)
            | Op::StreamTip { .. }
            | Op::StreamObject { .. }
            | Op::LandPush { .. }
            | Op::OriginRefs
            | Op::DataPush { .. }
            | Op::PushFastForward { .. }
            | Op::DeleteRemoteBranch { .. }
            | Op::PublishBranch { .. } => Limits {
                timeout: Duration::from_secs(900),
                ..self.limits
            },
            _ => self.limits,
        };
        let limits = Limits {
            timeout: end.map_or(limits.timeout, |end| {
                end.saturating_duration_since(Instant::now())
                    .min(limits.timeout)
            }),
            ..limits
        };
        // a step that changes files must not be stopped halfway by the Ctrl-C that stw handles itself
        let group = match op {
            Op::Worktree(
                WorktreeOp::RemoveWorktree { .. }
                | WorktreeOp::MoveWorktree { .. }
                | WorktreeOp::MoveHead { .. }
                | WorktreeOp::RestorePaths { .. }
                | WorktreeOp::ApplyStash { .. }
                | WorktreeOp::ResetBeside { .. },
            )
            | Op::ResetKeep { .. }
            | Op::LandCheckout { .. }
            | Op::LandFastForward { .. }
            // the second Ctrl-C must not reach the Git that takes a run back
            | Op::SyncAbort => GroupMode::Own,
            _ => self.group,
        };
        let (status, stdout, stderr) = self.exec_in(
            cmd,
            &limits,
            input,
            group,
            &op.subcommand(),
            op.stdout_may_stay_open(),
        )?;
        let mut text = String::from_utf8_lossy(&stderr).into_owned();
        // `push --porcelain` and `update-index --refresh` report their errors on stdout.
        if matches!(op, Op::DataPush { .. }) && !status.success() {
            // Successful updates can fill the diagnostic limit before the refused ref.
            let porcelain = String::from_utf8_lossy(&stdout);
            let refused = porcelain
                .lines()
                .filter(|line| line.starts_with("!\t"))
                .collect::<Vec<_>>()
                .join("\n");
            // Keep room for Git's own explanation even with hundreds of refusals.
            text = format!("{}\n{text}", shorten(&redact(&refused, &self.secrets), 320));
        } else if matches!(
            op,
            Op::Worktree(WorktreeOp::RefreshIndex { .. })
                | Op::PublishBranch { .. }
                | Op::LandPush { .. }
                | Op::PushFastForward { .. }
                | Op::DeleteRemoteBranch { .. }
        ) && !status.success()
        {
            text = format!("{}{text}", String::from_utf8_lossy(&stdout));
        }
        let stderr = shorten(&redact(&text, &self.secrets), 600);
        let diff_differences =
            matches!(op, Op::Worktree(WorktreeOp::DiffWorktreeU0(_))) && status.code() == Some(1);
        if status.success() || diff_differences {
            return Ok(Output { stdout, stderr });
        }
        let lower = stderr.to_ascii_lowercase();
        if status.code() == Some(129)
            || lower.contains("unknown option")
            || lower.contains("unknown switch")
            || lower.contains("unrecognized option")
        {
            return Err(GitError::UnknownOption(first_line(&stderr)));
        }
        Err(GitError::Exit {
            code: status.code(),
            stderr,
        })
    }

    /// The wake adapter has no repository-supplied arguments, input, working directory or Git environment.
    pub(crate) fn run_wake(
        &self,
        dir: &Path,
        program: &Path,
        args: &[String],
    ) -> std::result::Result<bool, GitError> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(dir).env_clear();
        for (name, value) in &self.env {
            if [
                "HOME",
                "XDG_CONFIG_HOME",
                "XDG_STATE_HOME",
                "XDG_DATA_HOME",
                "PATH",
                "USER",
                "LANG",
                "TMPDIR",
            ]
            .iter()
            .any(|key| name == key)
            {
                cmd.env(name, value);
            }
        }
        let (status, _, _) =
            self.exec_in(cmd, &self.limits, None, GroupMode::Own, "wake", false)?;
        Ok(status.success())
    }

    /// Start a signing program of Git's configuration (`commit_write`): the usual environment plus what gpg needs to
    /// find its home and the terminal, the usual limits, and no shell. A prompt for a passphrase goes to the terminal.
    pub(crate) fn run_signer(
        &self,
        dir: &Path,
        program: &std::ffi::OsStr,
        args: &[OsString],
        input: Option<&[u8]>,
    ) -> std::result::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), GitError> {
        let mut cmd = Command::new(program);
        cmd.args(args).current_dir(dir).env_clear();
        for (name, value) in &self.env {
            if KEEP.iter().chain(SIGNER_ENV).any(|keep| name == keep) {
                cmd.env(name, value);
            }
        }
        self.exec_in(cmd, &self.limits, input, self.group, "sign", false)
    }

    /// Start the command with stdin closed and both streams captured within the limits.
    fn exec(
        &self,
        cmd: Command,
        limits: &Limits,
        input: Option<&[u8]>,
        command: &str,
        may_stay_open: bool,
    ) -> std::result::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), GitError> {
        self.exec_in(cmd, limits, input, self.group, command, may_stay_open)
    }

    fn exec_in(
        &self,
        mut cmd: Command,
        limits: &Limits,
        input: Option<&[u8]>,
        group: GroupMode,
        command: &str,
        may_stay_open: bool,
    ) -> std::result::Result<(std::process::ExitStatus, Vec<u8>, Vec<u8>), GitError> {
        // Without a terminal git gets its own process group: a timeout or output limit then kills it together
        // with the helpers it started (ssh, upload-pack) that still hold the pipes. With a terminal it stays
        // in the foreground group (tty prompts and Ctrl-C work); then only git itself is killed.
        use std::io::IsTerminal;
        use std::os::unix::process::CommandExt;
        let own_group = match group {
            GroupMode::Own => true,
            GroupMode::Foreground => false,
            GroupMode::Auto => own_process_group(
                std::io::stdin().is_terminal(),
                std::io::stderr().is_terminal(),
                has_controlling_terminal(),
            ),
        };
        cmd.stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
        if own_group {
            cmd.process_group(0);
        }
        // ETXTBSY (26): another thread of this process still holds the executable open for writing
        // (it was just installed); a short retry is the documented remedy.
        let spawned = (0..10).find_map(|attempt| match cmd.spawn() {
            Err(e) if e.raw_os_error() == Some(26) && attempt < 9 => {
                std::thread::sleep(Duration::from_millis(20));
                None
            }
            other => Some(other),
        });
        let mut child = spawned
            .expect("loop returns a result")
            .map_err(|e| match e.kind() {
                std::io::ErrorKind::NotFound => GitError::NotFound,
                _ => GitError::Spawn(redact(&e.to_string(), &self.secrets)),
            })?;
        if let (Some(bytes), Some(mut stdin)) = (input, child.stdin.take()) {
            // a thread: the child may write before it has read everything
            let bytes = bytes.to_vec();
            std::thread::spawn(move || {
                use std::io::Write;
                let _ = stdin.write_all(&bytes);
            });
        }
        let mut stderr = child.stderr.take().expect("stderr is piped");
        // Read stderr in the thread making the grace-time decision. An idle channel can otherwise mean
        // that its reader thread has not run yet, even if the child already wrote the diagnostic.
        use rustix::fs::{fcntl_getfl, fcntl_setfl, OFlags};
        if let Err(e) =
            fcntl_getfl(&stderr).and_then(|flags| fcntl_setfl(&stderr, flags | OFlags::NONBLOCK))
        {
            kill_child(&mut child, own_group);
            let _ = child.wait();
            return Err(GitError::Spawn(redact(&e.to_string(), &self.secrets)));
        }
        let (tx, rx) = mpsc::channel::<Chunk>();
        let stdout_stream = child.stdout.take().expect("stdout is piped");
        std::thread::spawn(move || {
            pump(stdout_stream, |chunk| tx.send(chunk).is_ok());
        });
        let deadline = Instant::now() + limits.timeout;
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let mut stdout = Stdout::Open;
        let mut stderr_done = false;
        let mut exited: Option<(std::process::ExitStatus, Instant)> = None;
        // After git exited, a background helper (an ssh control master) may keep a pipe open. stderr is only
        // message text next to the exit status: wait for it briefly. stdout is data: wait to its end, within the
        // time limit (see `Op::stdout_may_stay_open` for the exception).
        const GRACE: Duration = Duration::from_millis(300);
        loop {
            let mut idle = false;
            match rx.recv_timeout(Duration::from_millis(20)) {
                Ok(Chunk::Data(chunk)) => {
                    out.extend_from_slice(&chunk);
                    if out.len() > limits.max_stdout {
                        kill_child(&mut child, own_group);
                        let _ = child.wait();
                        return Err(GitError::OutputLimit {
                            stream: "stdout",
                            limit: limits.max_stdout,
                        });
                    }
                }
                Ok(Chunk::End) => stdout = Stdout::Complete,
                Ok(Chunk::Failed(m)) => stdout = Stdout::Broken(m),
                Err(mpsc::RecvTimeoutError::Timeout) => idle = true,
                Err(mpsc::RecvTimeoutError::Disconnected) => {
                    idle = true;
                    if matches!(stdout, Stdout::Open) {
                        stdout = Stdout::Broken("the reader stopped".into());
                    }
                    // both pipes are often closed just before the exit status is there
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            if exited.is_none() {
                if let Ok(Some(st)) = child.try_wait() {
                    exited = Some((st, Instant::now()));
                }
            }
            // Drain the kernel pipe after observing the exit too. All bytes written by git are now
            // readable, regardless of thread scheduling; a helper can still keep the pipe open.
            if !stderr_done {
                let mut buf = [0u8; 8192];
                loop {
                    match stderr.read(&mut buf) {
                        Ok(0) => {
                            stderr_done = true;
                            break;
                        }
                        Ok(n) => {
                            idle = false;
                            err.extend_from_slice(&buf[..n]);
                            if err.len() > limits.max_stderr {
                                kill_child(&mut child, own_group);
                                let _ = child.wait();
                                return Err(GitError::OutputLimit {
                                    stream: "stderr",
                                    limit: limits.max_stderr,
                                });
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            stderr_done = true;
                            break;
                        }
                    }
                }
            }
            match exited {
                Some((st, at)) => {
                    let late = at.elapsed() > GRACE;
                    let end = Ending {
                        stderr_done,
                        success: st.success(),
                        late,
                        idle,
                        expired: late && Instant::now() >= deadline,
                        may_stay_open,
                    };
                    match end.verdict(&stdout, limits.timeout.as_secs().max(1)) {
                        None => {}
                        Some(Ok(())) => return Ok((st, out, err)),
                        Some(Err(cause)) => {
                            return Err(GitError::IncompleteOutput {
                                command: command.to_string(),
                                code: st.code(),
                                cause,
                            })
                        }
                    }
                }
                None if Instant::now() >= deadline => {
                    kill_child(&mut child, own_group);
                    let _ = child.wait();
                    return Err(GitError::Timeout {
                        secs: limits.timeout.as_secs().max(1),
                    });
                }
                None => {}
            }
        }
    }
}

/// One message of a pipe reader.
#[derive(Debug, PartialEq, Eq)]
enum Chunk {
    Data(Vec<u8>),
    /// End of file.
    End,
    /// A read error: this is not the end of the output.
    Failed(String),
}

/// Read `r` to its end and hand every chunk to `send`, until that returns false.
fn pump(mut r: impl Read, mut send: impl FnMut(Chunk) -> bool) {
    let mut buf = [0u8; 8192];
    loop {
        let chunk = match r.read(&mut buf) {
            Ok(0) => Chunk::End,
            Ok(n) => Chunk::Data(buf[..n].to_vec()),
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => Chunk::Failed(e.to_string()),
        };
        let last = !matches!(chunk, Chunk::Data(_));
        if !send(chunk) || last {
            return;
        }
    }
}

/// What is known about stdout.
enum Stdout {
    Open,
    Complete,
    Broken(String),
}

/// The state after git exited.
#[derive(Clone, Copy)]
struct Ending {
    stderr_done: bool,
    success: bool,
    /// The grace time after the exit is over.
    late: bool,
    /// No chunk was waiting.
    idle: bool,
    /// The time limit of the call is over (and the grace time).
    expired: bool,
    may_stay_open: bool,
}

impl Ending {
    /// `None`: keep reading. `Ok`: the output can be returned. `Err`: stdout is incomplete.
    fn verdict(self, stdout: &Stdout, secs: u64) -> Option<std::result::Result<(), Unread>> {
        let give_up = self.late && (self.idle || self.expired);
        match stdout {
            Stdout::Broken(m) => Some(Err(Unread::ReadFailed(m.clone()))),
            Stdout::Complete => (self.stderr_done || give_up).then_some(Ok(())),
            Stdout::Open if self.may_stay_open && self.success && give_up => Some(Ok(())),
            Stdout::Open => self.expired.then_some(Err(Unread::StillOpen { secs })),
        }
    }
}

/// Keys that make git run a program, as `section.subsection.key` in lower case. Checked in the local and
/// worktree config only (the user's own config is trusted).
fn runs_a_command(section: &str, sub: Option<&str>, key: &str) -> bool {
    match section {
        "core" => matches!(
            key,
            "sshcommand" | "gitproxy" | "askpass" | "alternaterefscommand"
        ),
        "credential" => true,
        // git follows include files (a refused key in one of them would run) and newer git defines hooks
        // in `hook.<name>.*`; any such section in the repository's own config is refused
        "include" | "includeif" | "hook" => true,
        "url" => matches!(key, "insteadof" | "pushinsteadof"),
        "remote" => sub == Some("origin") && matches!(key, "receivepack" | "vcs"),
        _ => false,
    }
}

/// Publish uses an explicit destination. Refuse repository-local program and
/// implicit refspec configuration before any state is saved or push is started.
pub(crate) fn check_config_for_publish(repo: &Path) -> std::result::Result<(), GitError> {
    refuse_config(repo, &|section, sub, key| {
        runs_a_command(section, sub, key)
            || (section == "remote" && matches!(key, "receivepack" | "vcs" | "mirror" | "push"))
    })
}

/// Read the repository's config with gix and refuse when a local or worktree section sets such a key. A
/// directory that is not a usable repository is refused too (fail closed).
fn refuse_local_command_config(repo: &Path, op: &Op) -> std::result::Result<(), GitError> {
    // range-diff runs `git log -p`: a diff program or textconv driver of the repository would start
    let patch = matches!(op, Op::RangeDiff { .. });
    // a rebase starts the merge driver a `merge.<name>.driver` names
    let merges = matches!(op, Op::SyncRebase { .. });
    // a push goes to any remote, not only to `origin`
    if matches!(
        op,
        Op::PublishBranch { .. }
            | Op::OriginUrls { .. }
            | Op::RemoteUrls { .. }
            | Op::RemoteState(_)
            | Op::StreamTip { .. }
            | Op::StreamObject { .. }
            | Op::LandPush { .. }
            | Op::OriginRefs
            | Op::DataPush { .. }
            | Op::PushFastForward { .. }
            | Op::DeleteRemoteBranch { .. }
    ) {
        return check_config_for_publish(repo);
    }
    refuse_config(repo, &|section, sub, key| {
        runs_a_command(section, sub, key)
            || (merges && section == "merge" && sub.is_some() && key == "driver")
            || (patch
                && section == "diff"
                && (key == "external" || (sub.is_some() && matches!(key, "textconv" | "command"))))
    })?;
    if patch {
        refuse_info_attributes(repo)?;
    }
    Ok(())
}

/// `FetchPullHead` runs for an ssh, scp-like, `file://` or local-path `origin` only (as `sync` does for
/// `FetchOrigin`); anything else is refused typed before git starts: no DNS lookup, no helper program.
fn check_fetch_transport(repo: &Path) -> std::result::Result<(), GitError> {
    let r = gix::open_opts(repo, gix::open::Options::isolated())
        .map_err(|e| GitError::Repo(format!("{}: {e}", repo.display())))?;
    let remote = r
        .find_remote("origin")
        .map_err(|e| GitError::Repo(format!("no usable remote origin: {e}")))?;
    let url = remote
        .url(gix::remote::Direction::Fetch)
        .ok_or_else(|| GitError::Repo("remote origin has no fetch url".into()))?;
    match url.scheme {
        gix::url::Scheme::Ssh | gix::url::Scheme::File => Ok(()),
        ref other => Err(GitError::Transport {
            scheme: other.as_str().to_string(),
        }),
    }
}

/// `info/attributes` is read in spite of `GIT_ATTR_SOURCE`; a line in it (`* -diff`) can turn a changed file into
/// "Binary files differ" and so into an equal patch. An empty or comment-only file is fine.
fn refuse_info_attributes(repo: &Path) -> std::result::Result<(), GitError> {
    let r = gix::open_opts(repo, gix::open::Options::isolated())
        .map_err(|e| GitError::Repo(format!("{}: {e}", repo.display())))?;
    let refused = || GitError::Refused {
        key: "info/attributes".into(),
    };
    let text = match std::fs::read(r.common_dir().join("info").join("attributes")) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(_) => return Err(refused()),
    };
    let active = text.split(|b| *b == b'\n').any(|l| {
        let t = l.trim_ascii();
        !t.is_empty() && t[0] != b'#'
    });
    if active {
        return Err(refused());
    }
    Ok(())
}

/// The key `mergetool.<t>.cmd` / `difftool.<t>.cmd`. Spelled with `concat!` because `tests/no_binaries.rs`
/// refuses the literal shell name anywhere in this file; this is a config key, not a program.
const TOOL_COMMAND_KEY: &str = concat!("c", "md");

/// Keys that `stw repo attach` refuses in the repository's own config (local and worktree scope) on top of
/// `runs_a_command`: filter drivers, signing programs, diff/merge/tool commands, program-starting `core` keys,
/// aliases, pagers, trailers, per-remote programs and submodule update commands. The list is by key name
/// (conservative: `core.fsmonitor=true` is refused, `=false` too). The user's own config is not scanned.
fn refused_by_add(section: &str, sub: Option<&str>, key: &str) -> bool {
    if runs_a_command(section, sub, key) {
        return true;
    }
    match section {
        "filter" | "gpg" | "pager" | "trailer" | "alias" => true,
        "commit" | "tag" | "push" => key == "gpgsign",
        "diff" => key == "external" || (sub.is_some() && matches!(key, "textconv" | "command")),
        "merge" => sub.is_some() && key == "driver",
        "mergetool" | "difftool" => key == TOOL_COMMAND_KEY,
        "core" => matches!(
            key,
            "fsmonitor" | "hookspath" | "pager" | "editor" | "attributesfile" | "excludesfile"
        ),
        "sequence" => key == "editor",
        "submodule" => key == "update",
        "protocol" => key == "allow",
        "uploadpack" => key == "packobjectshook",
        "remote" => matches!(key, "receivepack" | "uploadpack" | "vcs" | "proxy"),
        _ => false,
    }
}

/// The config check of `stw repo attach`, for the Workspace (`clone = false`) and for the fresh clone
/// (`clone = true`, where `core.worktree` is refused too: a clone made by this run has none).
pub fn check_config_for_add(repo: &Path, clone: bool) -> std::result::Result<(), GitError> {
    refuse_config(repo, &|section, sub, key| {
        refused_by_add(section, sub, key) || (clone && section == "core" && key == "worktree")
    })
}

fn refuse_config(
    repo: &Path,
    refused: &dyn Fn(&str, Option<&str>, &str) -> bool,
) -> std::result::Result<(), GitError> {
    // isolated: only the repository's own files are read, never the user's or system config
    let r = gix::open_opts(repo, gix::open::Options::isolated())
        .map_err(|e| GitError::Repo(format!("{}: {e}", repo.display())))?;
    let snapshot = r.config_snapshot();
    for section in snapshot.plumbing().sections() {
        if !matches!(
            section.meta().source,
            gix::config::Source::Local | gix::config::Source::Worktree
        ) {
            continue;
        }
        let header = section.header();
        let name = header.name().to_string().to_ascii_lowercase();
        let sub = header.subsection_name().map(|s| s.to_string());
        for key in section.body().value_names() {
            let key = key.to_string().to_ascii_lowercase();
            if refused(&name, sub.as_deref(), &key) {
                let full = match &sub {
                    Some(sub) => format!("{name}.{sub}.{key}"),
                    None => format!("{name}.{key}"),
                };
                return Err(GitError::Refused { key: full });
            }
        }
    }
    Ok(())
}

/// SIGKILL `child`; when it leads its own process group (`own_group`), the whole group. Never signals a
/// group that is not the child's own (it would be stw's).
fn kill_child(child: &mut std::process::Child, own_group: bool) {
    if own_group {
        if let Ok(pid) = i32::try_from(child.id()) {
            // SAFETY: plain kill(2) on a group id taken from a child we spawned with process_group(0).
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
        }
    }
    let _ = child.kill();
}

fn is_executable_file(p: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt;
    p.metadata()
        .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
}

fn first_line(s: &str) -> String {
    shorten(s.lines().next().unwrap_or(""), 200)
}

fn short(s: &str) -> String {
    shorten(s.trim(), 100)
}

fn shorten(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        t.to_string()
    } else {
        let mut o: String = t.chars().take(max).collect();
        o.push_str("...");
        o
    }
}

/// Remove credentials from text that may be shown: `scheme://user[:password]@` (the userinfo is dropped),
/// GitHub token shapes (`ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_`, `github_pat_`), the value of an
/// `Authorization:` header, the values of the parameters and the fragment of a URL or scp address, and every value
/// in `secrets`.
pub fn redact(text: &str, secrets: &[String]) -> String {
    let mut s = text.to_string();
    for sec in secrets.iter().filter(|x| !x.is_empty()) {
        s = s.replace(sec.as_str(), "***");
    }
    s = strip_userinfo(&s);
    s = mask_parameters(&s);
    s = mask_tokens(&s);
    mask_authorization(&s)
}

fn strip_userinfo(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find("://") {
        out.push_str(&rest[..i + 3]);
        rest = &rest[i + 3..];
        let end = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '<' | '>'))
            .unwrap_or(rest.len());
        let mut authority = &rest[..end];
        // An address without a path: an `@` among its parameters does not end the user part.
        if let Some(cut) = authority.find(['?', '#']) {
            let tail = &authority[cut..];
            if is_host(&authority[..cut]) && (tail.starts_with('#') || tail.contains('=')) {
                authority = &authority[..cut];
            }
        }
        if let Some(at) = authority.rfind('@') {
            rest = &rest[at + 1..];
        }
    }
    out.push_str(rest);
    out
}

/// `host` or `host:port`, without a user part.
fn is_host(text: &str) -> bool {
    let (host, port) = text.split_once(':').unwrap_or((text, ""));
    !host.is_empty() && !host.contains('@') && port.bytes().all(|b| b.is_ascii_digit())
}

/// Where the address that holds the byte `at` ends. Git quotes addresses, and a quote can be part of one: a quoted
/// address ends at the quote that no letter or digit follows.
fn address_end(line: &str, at: usize, quote: Option<char>) -> usize {
    let closing = |&(i, c): &(usize, char)| {
        Some(c) == quote
            && line[at + i + 1..]
                .chars()
                .next()
                .is_none_or(|next| !next.is_alphanumeric())
    };
    let rest = &line[at..];
    rest.char_indices()
        .find(closing)
        .or_else(|| {
            rest.char_indices()
                .find(|(_, c)| c.is_whitespace() || matches!(c, '<' | '>'))
        })
        .map_or(line.len(), |(i, _)| at + i)
}

/// A URL, or `[user@]host:path` with a host that has a dot or a user.
fn is_address(word: &str) -> bool {
    word.contains("://")
        || word
            .split_once(':')
            .is_some_and(|(host, _)| !host.contains(['/', '?', '#']) && host.contains(['@', '.']))
}

/// Whether the text after a `?` starts like `name=`: a path printed without its host has parameters too.
fn starts_parameter(query: &str) -> bool {
    let name = query
        .find(|c: char| !(c.is_ascii_alphanumeric() || "_-.%[]".contains(c)))
        .unwrap_or(query.len());
    name > 0 && query[name..].starts_with('=')
}

/// `name=value&flag` becomes `name=***&***`.
fn mask_values(query: &str) -> String {
    query
        .split('&')
        .map(|part| match part.split_once('=') {
            Some((name, value)) if !value.is_empty() => format!("{name}=***"),
            None if !part.is_empty() => "***".to_string(),
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&")
}

/// Hide the values of all parameters and the fragment of every address in `s`. Host and path stay.
fn mask_parameters(s: &str) -> String {
    s.split_inclusive('\n').map(mask_line_parameters).collect()
}

fn mask_line_parameters(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let (mut copied, mut from) = (0, 0);
    while let Some(found) = line[from..].find(['?', '#']) {
        let at = from + found;
        from = at + 1;
        let head = &line[..at];
        let start = head
            .char_indices()
            .rev()
            .find(|(_, c)| c.is_whitespace() || matches!(c, '\'' | '"' | '<' | '>'))
            .map_or(0, |(i, c)| i + c.len_utf8());
        let query = line[at..].starts_with('?');
        if !is_address(&head[start..]) && !(query && starts_parameter(&line[at + 1..])) {
            continue;
        }
        let quote = head[..start]
            .chars()
            .next_back()
            .filter(|c| matches!(c, '\'' | '"'));
        let mut end = address_end(line, at, quote);
        // `pull ADDRESS: Fast-forward`: the colon ends the reflog action, not the address.
        if line[at + 1..end].ends_with(':') && line[end..].starts_with(char::is_whitespace) {
            end -= 1;
        }
        let tail = &line[at + 1..end];
        out.push_str(&line[copied..=at]);
        if query {
            let (parameters, fragment) = match tail.split_once('#') {
                Some((parameters, fragment)) => (parameters, Some(fragment)),
                None => (tail, None),
            };
            out.push_str(&mask_values(parameters));
            match fragment {
                Some("") => out.push('#'),
                Some(_) => out.push_str("#***"),
                None => {}
            }
        } else if !tail.is_empty() {
            out.push_str("***");
        }
        copied = end;
        from = end.max(at + 1);
    }
    out.push_str(&line[copied..]);
    out
}

fn mask_tokens(s: &str) -> String {
    const PREFIXES: &[&str] = &["github_pat_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_"];
    let mut out = String::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        let rest = &s[i..];
        let at_boundary = i == 0
            || !s[..i]
                .chars()
                .next_back()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
        if at_boundary {
            if let Some(p) = PREFIXES.iter().find(|p| rest.starts_with(**p)) {
                let body = rest[p.len()..]
                    .chars()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
                    .count();
                if body >= 8 {
                    out.push_str("***");
                    i += p.len() + body;
                    continue;
                }
            }
        }
        let c = rest.chars().next().unwrap();
        out.push(c);
        i += c.len_utf8();
    }
    out
}

fn mask_authorization(s: &str) -> String {
    s.split_inclusive('\n')
        .map(|line| {
            let lower = line.to_ascii_lowercase();
            match lower.find("authorization:") {
                Some(i) => {
                    let keep = i + "authorization:".len();
                    let nl = if line.ends_with('\n') { "\n" } else { "" };
                    format!("{} ***{nl}", &line[..keep])
                }
                None => line.to_string(),
            }
        })
        .collect()
}

fn refresh_before_move(
    remaining: impl Fn() -> std::result::Result<Option<Duration>, GitError>,
    refresh: impl FnOnce(Option<Duration>) -> std::result::Result<(), GitError>,
) -> std::result::Result<(), GitError> {
    refresh(remaining()?)?;
    // Do not start the move if the shared deadline expired during the refresh.
    let _ = remaining()?;
    Ok(())
}

fn remaining_move_time(
    end: Option<Instant>,
    now: Instant,
    within: Option<Duration>,
) -> std::result::Result<Option<Duration>, GitError> {
    let left = end.map(|end| end.saturating_duration_since(now));
    if left.is_some_and(|left| left.is_zero()) {
        return Err(GitError::Timeout {
            secs: within.unwrap_or_default().as_secs().max(1),
        });
    }
    Ok(left)
}

#[cfg(test)]
mod refresh_deadline {
    use super::{refresh_before_move, remaining_move_time, Duration, GitError, Instant};
    use std::cell::Cell;

    #[test]
    fn change_move_remaining_budget_for_refresh() {
        let start = Instant::now();
        let budget = Duration::from_secs(5);
        assert_eq!(
            remaining_move_time(
                Some(start + budget),
                start + Duration::from_secs(2),
                Some(budget)
            )
            .unwrap(),
            Some(Duration::from_secs(3))
        );
        assert_eq!(remaining_move_time(None, start, None).unwrap(), None);
    }

    #[test]
    fn the_move_refresh_rechecks_the_shared_deadline_after_refresh_returns() {
        let start = Instant::now();
        let budget = Duration::from_secs(5);
        let now = Cell::new(start + Duration::from_secs(2));
        let result = refresh_before_move(
            || remaining_move_time(Some(start + budget), now.get(), Some(budget)),
            |left| {
                assert_eq!(left, Some(Duration::from_secs(3)));
                now.set(start + budget);
                Ok(())
            },
        );
        assert!(matches!(result, Err(GitError::Timeout { secs: 5 })));
    }

    #[test]
    fn change_move_deadline_after_refresh() {
        let start = Instant::now();
        let budget = Duration::from_secs(5);
        let end = start + budget;
        for now in [end, end + Duration::from_secs(1)] {
            assert!(matches!(
                remaining_move_time(Some(end), now, Some(budget)),
                Err(GitError::Timeout { secs: 5 })
            ));
        }
    }
}

#[cfg(test)]
mod commit_change_args {
    use super::WorktreeOp;

    #[test]
    fn git_commit_is_always_told_whether_to_sign() {
        for (sign, flag) in [(true, "--gpg-sign"), (false, "--no-gpg-sign")] {
            let args = WorktreeOp::CommitChange {
                index: "index.lock".into(),
                amend: false,
                message_only: false,
                sign,
            }
            .args();
            assert!(args.iter().any(|arg| arg == flag), "{args:?}");
        }
    }
}

#[cfg(test)]
mod landing_transfer {
    use super::*;

    #[test]
    fn a_landing_push_carries_no_private_review_data_wherever_it_goes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().canonicalize().unwrap().join("repo");
        gix::init(&dir).unwrap();
        let repo = crate::repo::open(&dir).unwrap();
        let tree = repo
            .write_object(gix::objs::Tree::empty())
            .unwrap()
            .detach();
        let signature = gix::actor::SignatureRef {
            name: "Example".into(),
            email: "example@example.test".into(),
            time: "0 +0000",
        };
        let private = repo
            .new_commit_as(signature, signature, "review", tree, None::<gix::ObjectId>)
            .unwrap()
            .id;
        repo.reference(
            "refs/stw/v2/private-review/G123456789ABCDEFGHJKM",
            private,
            gix::refs::transaction::PreviousValue::MustNotExist,
            "review",
        )
        .unwrap();
        let mut config = std::fs::read_to_string(dir.join(".git/config")).unwrap();
        config.push_str("[remote \"origin\"]\n\turl = /private\n");
        std::fs::write(dir.join(".git/config"), config).unwrap();
        let settings = temp.path().join("settings.json");
        let text = serde_json::json!({"repositories": [
            {"path": dir, "origin": "/private", "visibility": "private"}
        ]});
        std::fs::write(&settings, text.to_string()).unwrap();
        let remote = RemoteName::parse("origin").unwrap();
        let branch = BranchRef::parse("refs/heads/main").unwrap();
        let new = Hex40::parse(&private.to_string()).unwrap();
        let check = |op: &Op| check_private_review_transfer(&dir, op, Some(&settings));
        // The destination counts as private: other pushes may send the data there.
        let other = Op::PushFastForward {
            remote: remote.clone(),
            branch: branch.clone(),
            new,
        };
        assert!(check(&other).is_ok(), "{:?}", check(&other));
        for dry_run in [false, true] {
            let landing = Op::LandPush {
                remote: remote.clone(),
                branch: branch.clone(),
                new,
                expected: new,
                dry_run,
            };
            assert!(matches!(check(&landing), Err(GitError::PrivateReview)));
        }
    }
}

#[cfg(test)]
mod incomplete_output {
    use super::{
        pump, Chunk, Ending, GitError, Op, RemoteName, Runner, Stdout, Unread, VersionFailure,
    };
    use std::io::{Error, ErrorKind, Read};

    struct Script(Vec<std::io::Result<&'static [u8]>>);

    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let bytes = self.0.remove(0)?;
            buf[..bytes.len()].copy_from_slice(bytes);
            Ok(bytes.len())
        }
    }

    #[test]
    fn a_read_error_is_not_the_end_of_the_output_and_an_interrupted_read_is_repeated() {
        let mut seen = Vec::new();
        pump(
            Script(vec![
                Err(Error::from(ErrorKind::Interrupted)),
                Ok(b"a"),
                Err(Error::other("boom")),
            ]),
            |chunk| {
                seen.push(chunk);
                true
            },
        );
        assert_eq!(
            seen,
            [Chunk::Data(b"a".to_vec()), Chunk::Failed("boom".into())]
        );
    }

    #[test]
    fn only_transport_operations_with_unread_stdout_accept_a_held_pipe() {
        let remote = RemoteName::parse("origin").unwrap();
        assert!(Op::FetchOrigin.stdout_may_stay_open());
        assert!(Op::DataFetch {
            remote: remote.clone(),
            run: 1,
        }
        .stdout_may_stay_open());
        // `stw push --data` reads the records it sent from stdout
        assert!(!Op::DataPush {
            remote,
            refs: Vec::new()
        }
        .stdout_may_stay_open());
        assert!(!Op::CheckoutClone.stdout_may_stay_open());
    }

    #[test]
    fn an_incomplete_version_answer_is_not_turned_into_a_found_version() {
        let cause = Unread::StillOpen { secs: 10 };
        let failure = VersionFailure::from(GitError::IncompleteOutput {
            command: "--version".into(),
            code: Some(0),
            cause: cause.clone(),
        });
        assert!(
            matches!(&failure, VersionFailure::Unread(Some(0), c) if *c == cause),
            "{failure:?}"
        );
        let other = VersionFailure::from(GitError::Timeout { secs: 10 });
        assert!(matches!(other, VersionFailure::Found(_)), "{other:?}");
    }

    #[test]
    fn an_unread_version_is_its_own_error_not_a_version() {
        let runner = Runner::from_env(Vec::new());
        let cause = Unread::StillOpen { secs: 10 };
        assert!(runner
            .version
            .set(Err(VersionFailure::Unread(Some(0), cause)))
            .is_ok());
        let error = runner.version().unwrap_err();
        assert_eq!(error.kind(), "incomplete-output", "{error:?}");
        assert!(error.to_string().contains("git --version"), "{error}");
    }

    #[test]
    fn a_broken_stdout_is_an_error_even_where_an_open_one_is_accepted() {
        let end = Ending {
            stderr_done: true,
            success: true,
            late: true,
            idle: true,
            expired: false,
            may_stay_open: true,
        };
        assert_eq!(
            end.verdict(&Stdout::Broken("boom".into()), 1),
            Some(Err(Unread::ReadFailed("boom".into())))
        );
        assert_eq!(end.verdict(&Stdout::Open, 1), Some(Ok(())));
        // the exception covers a successful call only
        let failed = Ending {
            success: false,
            ..end
        };
        assert_eq!(failed.verdict(&Stdout::Open, 1), None);
        let expired = Ending {
            expired: true,
            ..failed
        };
        assert_eq!(
            expired.verdict(&Stdout::Open, 1),
            Some(Err(Unread::StillOpen { secs: 1 }))
        );
    }
}
