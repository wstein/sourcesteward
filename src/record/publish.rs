//! The commit of a record. Git commits a private index while the real one stays locked, and the
//! new real index is prepared beside it, to replace the old one once HEAD moved. The marker doubles
//! as the lock of the real index, so it remains attributable across SIGKILL even if someone unlinks
//! the lock.
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use gix::ObjectId;

use super::git::Listed;
use crate::git_runner::{self, Hex40, Op, WorktreeOp};

pub(crate) type Refusal = crate::error::Refusal<serde_json::Value, (serde_json::Value, String)>;
pub(crate) type Result<T> = std::result::Result<T, Refusal>;

const MARKER: &str = "stw-commit-pending";
const MODULE: u32 = 0o160000;
/// The index that `git commit` gets. The runner keeps the marker leased while Git holds this file.
const COMMITTED: &str = "stw-commit-index";
/// What becomes the real index.
const PENDING: &str = "stw-commit-publish";

/// Where the contents of the record come from.
pub(crate) enum Content<'a> {
    /// The files as they are in the worktree.
    Files,
    /// Chosen parts of files, one patch per part.
    Patches(&'a [Vec<u8>]),
}

pub(crate) struct CommitIndex {
    top: PathBuf,
    index: PathBuf,
    lock: PathBuf,
    /// The index for `git commit`.
    pub(crate) committed: PathBuf,
    pending: PathBuf,
    marker: PathBuf,
    /// Leave marker and lock in place: the outcome is unknown.
    pub(crate) keep: bool,
    original: String,
    /// What the last commit held, by path.
    recorded: BTreeMap<Vec<u8>, (u32, ObjectId)>,
    _lease: fs::File,
}

fn failed(error: impl std::fmt::Display) -> Refusal {
    Refusal::failed(error.to_string())
}

pub(super) fn path_failed(path: &Path, error: impl std::fmt::Display) -> Refusal {
    Refusal::failed(format!("{}: {error}", path.display()))
}

fn git(top: &Path, op: WorktreeOp) -> Result<Vec<u8>> {
    Ok(git_runner::shared().run_sync_pin(top, op)?.stdout)
}

/// An operation that reads paths on standard input; none with nothing to read.
fn feed(top: &Path, op: WorktreeOp, input: &[u8]) -> Result<()> {
    if !input.is_empty() {
        git_runner::shared().run_sync_pin_with(top, op, input)?;
    }
    Ok(())
}

/// The `--index-info` line that gives `path` this entry.
fn line(entry: &Listed, path: &[u8]) -> Vec<u8> {
    let head = format!("{:06o} {}\t", entry.mode, entry.id);
    [head.as_bytes(), path, b"\0"].concat()
}

/// The `--index-info` line that removes `path`.
fn removal(path: &[u8]) -> Vec<u8> {
    [b"0 0000000000000000000000000000000000000000\t", path, b"\0"].concat()
}

/// HEAD of the worktree when it is detached.
fn detached(admin: &Path) -> Option<ObjectId> {
    let text = fs::read_to_string(admin.join("HEAD")).ok()?;
    ObjectId::from_hex(text.trim().as_bytes()).ok()
}

fn entries(index: &Path) -> Result<gix::index::File> {
    gix::index::File::at(
        index,
        gix::hash::Kind::Sha1,
        false,
        gix::index::decode::Options::default(),
    )
    .map_err(|e| path_failed(index, e))
}

/// Whether the worktree has what `entry` tracks at `path`: a file or link, or the folder of a
/// submodule. Another folder is not taken: all below it would come along, ignored files too.
fn on_disk(top: &Path, path: &str, entry: &Listed) -> bool {
    !super::git::linked(top, path)
        && super::git::place(top, path)
            .symlink_metadata()
            .is_ok_and(|meta| !meta.is_dir() || entry.mode == MODULE)
}

/// The files of the index at `path`, without conflicts, by path.
fn files(top: &Path, path: &Path) -> Result<BTreeMap<Vec<u8>, Listed>> {
    let repo = crate::repo::open(top).map_err(failed)?;
    let listed = super::git::listed(&repo, &entries(path)?).map_err(failed)?;
    Ok(listed
        .into_iter()
        .filter(|((_, stage), _)| *stage == 0)
        .map(|((path, _), entry)| (path, entry))
        .collect())
}

fn interrupted(admin: &Path) -> Refusal {
    Refusal::new(
        "commit-interrupted",
        format!(
            "A Git process is still committing or recovery cannot verify HEAD and the index. Wait for Git and retry. If still blocked, inspect the history and both indexes in {}. Only after reconciling and backing up the changes, remove {COMMITTED}, {PENDING} and {MARKER} there. See docs/cleanup-and-recovery.md.",
            admin.display()
        ),
        "git diff --cached --name-status HEAD",
    )
}

fn same_file(a: &Path, b: &Path) -> bool {
    fs::symlink_metadata(a).is_ok_and(|left| {
        fs::symlink_metadata(b).is_ok_and(|right| {
            left.ino() == right.ino() && left.dev() == right.dev() && left.is_file()
        })
    })
}

/// The rows of the staged changes against `head`; intents do not count.
fn staged(top: &Path, head: ObjectId, index: Option<PathBuf>) -> Result<Vec<u8>> {
    let head = Hex40::parse(&head.to_string()).ok_or_else(|| Refusal::failed("expected SHA-1"))?;
    Ok(git_runner::shared()
        .run(
            top,
            Op::Worktree(WorktreeOp::StagedForCommit { head, index }),
        )?
        .stdout)
}

/// A commit left something that `recover` has to settle.
fn waiting(admin: &Path) -> bool {
    admin.join(MARKER).exists()
}

/// Refuse, where nothing may be written, while a commit waits to be repaired.
pub(crate) fn require_none_waiting(admin: &Path) -> Result<()> {
    if waiting(admin) || admin.join(super::copy::PENDING).exists() {
        return Err(Refusal::new(
            "commit-interrupted",
            "An interrupted commit waits to be repaired; run the command without --dry-run.",
            "stw status",
        ));
    }
    Ok(())
}

/// Finish or drop what a killed commit left, when HEAD and both indexes prove which.
pub(crate) fn recover(top: &Path, admin: &Path) -> Result<()> {
    recover_with_progress(top, admin, &mut Default::default())
}

pub(super) fn recover_with_progress(
    top: &Path,
    admin: &Path,
    progress: &mut super::copy::Progress,
) -> Result<()> {
    super::copy::recover(top, admin, progress)
        .map_err(|error| Refusal::failed(error.to_string()))?;
    let marker = admin.join(MARKER);
    if !marker.try_exists().map_err(|e| path_failed(&marker, e))? {
        return Ok(());
    }
    let lease = git_runner::open_owner_marker(&marker).map_err(|e| path_failed(&marker, e))?;
    lease.try_lock().map_err(|_| interrupted(admin))?;
    let text = fs::read_to_string(&marker).map_err(|e| path_failed(&marker, e))?;
    let [base, original, remaining] = *text.split_whitespace().collect::<Vec<_>>().as_slice()
    else {
        return Err(interrupted(admin));
    };
    let Some(head) = detached(admin) else {
        return Err(interrupted(admin));
    };
    let mut state = CommitIndex {
        top: top.to_owned(),
        index: admin.join("index"),
        lock: admin.join("index.lock"),
        committed: admin.join(COMMITTED),
        pending: admin.join(PENDING),
        marker,
        keep: true,
        original: original.into(),
        recorded: Default::default(),
        _lease: lease,
    };
    let locked = same_file(&state.marker, &state.lock);
    if state
        .lock
        .try_exists()
        .map_err(|e| path_failed(&state.lock, e))?
        && !locked
    {
        return Err(interrupted(admin));
    }
    let holds = |index: &Path| -> Result<bool> {
        Ok(crate::sha256::hex(&staged(top, head, Some(index.to_owned()))?) == remaining)
    };
    if same_file(&state.index, &state.pending) {
        if !holds(&state.pending)? {
            return Err(interrupted(admin));
        }
    } else {
        state.check_index().map_err(|_| interrupted(admin))?;
        if head.to_string() != base {
            if !state.pending.is_file() || !holds(&state.pending)? {
                return Err(interrupted(admin));
            }
            if !locked {
                // Somebody followed Git's lock-removal advice. Reacquire without replacing an
                // intervening writer, then recheck HEAD and the original index under the lock.
                fs::hard_link(&state.marker, &state.lock).map_err(|_| interrupted(admin))?;
                if detached(admin) != Some(head) {
                    return Err(interrupted(admin));
                }
            }
            state.publish()?;
            return Ok(());
        }
    }
    state.keep = false;
    Ok(())
}

impl CommitIndex {
    /// Lock the real index, which holds `original`, and prepare both private ones: the last commit
    /// plus `paths`, and the real index with these paths as committed.
    pub(crate) fn capture(
        top: &Path,
        admin: &Path,
        before: ObjectId,
        original: &[u8],
        paths: &[String],
        content: Content<'_>,
    ) -> Result<Self> {
        let marker = admin.join(MARKER);
        let index = admin.join("index");
        let lock = admin.join("index.lock");
        let committed = admin.join(COMMITTED);
        let pending = admin.join(PENDING);
        for file in [&committed, &pending] {
            if file.try_exists().map_err(|e| path_failed(file, e))?
                || file
                    .with_extension("lock")
                    .try_exists()
                    .map_err(|e| path_failed(&file.with_extension("lock"), e))?
                || file
                    .with_extension("ready")
                    .try_exists()
                    .map_err(|e| path_failed(&file.with_extension("ready"), e))?
            {
                return Err(interrupted(admin));
            }
        }
        // what is staged outside the record stays staged
        let delta = staged(top, before, None)?;
        let mut preserved = Vec::new();
        let mut rows = delta.split(|b| *b == 0);
        while let Some(header) = rows.next().filter(|row| !row.is_empty()) {
            let name = rows.next().ok_or_else(|| interrupted(admin))?;
            if !paths.iter().any(|path| super::git::name(path) == name) {
                preserved.extend_from_slice(header);
                preserved.push(0);
                preserved.extend_from_slice(name);
                preserved.push(0);
            }
        }
        let digest = crate::sha256::hex(original);
        let mut temp = tempfile::NamedTempFile::new_in(admin).map_err(|e| path_failed(admin, e))?;
        temp.as_file()
            .try_lock_shared()
            .map_err(|e| path_failed(temp.path(), e))?;
        writeln!(temp, "{before} {digest} {}", crate::sha256::hex(&preserved))
            .map_err(|e| path_failed(temp.path(), e))?;
        let lease = temp
            .persist_noclobber(&marker)
            .map_err(|e| path_failed(&marker, e))?;
        let mut guard = Self {
            top: top.to_owned(),
            index,
            lock,
            committed,
            pending,
            marker,
            keep: false,
            original: digest,
            recorded: Default::default(),
            _lease: lease,
        };
        fs::hard_link(&guard.marker, &guard.lock).map_err(|e| {
            Refusal::new(
                "index-locked",
                format!("cannot lock {}: {e}", guard.index.display()),
                "git status",
            )
        })?;
        guard.check_index()?;
        let repo = crate::repo::open(top).map_err(failed)?;
        guard.recorded = super::git::recorded(&repo).map_err(failed)?;
        guard.fill(paths, content)?;
        // keep the file time, so that Git still sees which entries are racy
        fs::copy(&guard.index, &guard.pending).map_err(|e| {
            Refusal::failed(format!(
                "{} -> {}: {e}",
                guard.index.display(),
                guard.pending.display()
            ))
        })?;
        let time = fs::metadata(&guard.index)
            .and_then(|m| m.modified())
            .map_err(|e| path_failed(&guard.index, e))?;
        fs::File::options()
            .write(true)
            .open(&guard.pending)
            .and_then(|f| f.set_modified(time))
            .map_err(|e| path_failed(&guard.pending, e))?;
        guard.take(paths.iter().map(|path| super::git::name(path)).collect())?;
        guard.check_index()?;
        Ok(guard)
    }

    /// The last commit plus the record, in the index that Git commits.
    fn fill(&self, paths: &[String], content: Content<'_>) -> Result<()> {
        let index = self.committed.clone();
        git(
            &self.top,
            WorktreeOp::ReadTreeHead {
                index: index.clone(),
            },
        )?;
        match content {
            Content::Patches(patches) => {
                let dir = tempfile::tempdir().map_err(|e| path_failed(&std::env::temp_dir(), e))?;
                for (number, patch) in patches.iter().enumerate() {
                    let file = dir.path().join(format!("{number}.patch"));
                    fs::write(&file, patch).map_err(|e| path_failed(&file, e))?;
                    git(
                        &self.top,
                        WorktreeOp::ApplyCached {
                            index: index.clone(),
                            patch: file,
                        },
                    )?;
                }
            }
            Content::Files => {
                // a path the real index lacks was removed on purpose, whether or not the file is there
                let tracked = files(&self.top, &self.index)?;
                let (mut present, mut lines) = (Vec::new(), Vec::new());
                for path in paths {
                    let name = super::git::name(path);
                    let place = super::git::place(&self.top, path);
                    match tracked.get(&name) {
                        Some(entry) if on_disk(&self.top, path, entry) => {
                            // `git update-index` cannot read a submodule that is not checked out
                            if entry.mode == MODULE
                                && place.is_dir()
                                && !place.join(".git").exists()
                            {
                                lines.extend(line(entry, &name));
                            } else {
                                present.extend(name);
                                present.push(0);
                            }
                        }
                        _ => lines.extend(removal(&name)),
                    }
                }
                // removals first: an added file can stand where a removed entry was
                let info = WorktreeOp::IndexInfo {
                    index: index.clone(),
                };
                feed(&self.top, info, &lines)?;
                feed(&self.top, WorktreeOp::AddListed { index }, &present)?;
            }
        }
        Ok(())
    }

    /// Give the pending index the entries that the committed one has for `paths`.
    fn take(&self, paths: Vec<Vec<u8>>) -> Result<()> {
        let committed = files(&self.top, &self.committed)?;
        // removals first, as in `fill`
        let (mut lines, mut added) = (Vec::new(), Vec::new());
        for path in paths {
            match committed.get(&path) {
                Some(entry) => added.extend(line(entry, &path)),
                None => lines.extend(removal(&path)),
            }
        }
        lines.extend(added);
        let index = self.pending.clone();
        feed(&self.top, WorktreeOp::IndexInfo { index }, &lines)
    }

    /// After the commit: a hook may have added to it.
    pub(crate) fn settle(&self) -> Result<()> {
        self.take(self.changed()?)
    }

    /// Whether `written` has the parents of `before` and another tree.
    pub(super) fn replaced_with_other_content(
        &self,
        before: ObjectId,
        written: ObjectId,
    ) -> Result<bool> {
        let repo = crate::repo::open(&self.top).map_err(failed)?;
        let parents = |id| -> Result<Vec<ObjectId>> {
            let commit = repo.find_commit(id).map_err(failed)?;
            Ok(commit.parent_ids().map(gix::Id::detach).collect())
        };
        Ok(parents(before)? == parents(written)?
            && tree_of(&self.top, before)? != tree_of(&self.top, written)?)
    }

    /// While the index for `git commit` holds the tree of `before`: nothing. Otherwise a copy of
    /// it is kept beside the real index, and the paths that differ and the copy are named.
    pub(super) fn keep_changed(&self, before: ObjectId) -> Result<Option<String>> {
        let kept = tree_of(&self.top, before)?;
        let found = git(&self.top, WorktreeOp::WriteTree(self.committed.clone()));
        if found.is_ok_and(|out| out.trim_ascii() == kept.to_string().as_bytes()) {
            return Ok(None);
        }
        let name = format!("stw-{}.index", crate::journal::new_id("hook"));
        let saved = self.index.with_file_name(name);
        fs::copy(&self.committed, &saved).map_err(|e| path_failed(&saved, e))?;
        let names: Vec<String> = self
            .changed()?
            .iter()
            .map(|name| name.escape_ascii().to_string())
            .collect();
        Ok(Some(format!(
            "Changed paths: {}. A copy of that index is kept at {}.",
            names.join(", "),
            saved.display()
        )))
    }

    /// Whether the index for `git commit` holds each of `paths` just when the real index tracks it
    /// and the worktree has it.
    pub(crate) fn complete(&self, paths: &[String]) -> Result<bool> {
        let tracked = files(&self.top, &self.index)?;
        let committed = files(&self.top, &self.committed)?;
        Ok(paths.iter().all(|path| {
            let name = super::git::name(path);
            let wanted = tracked
                .get(&name)
                .is_some_and(|entry| on_disk(&self.top, path, entry));
            committed.contains_key(&name) == wanted
        }))
    }

    /// Whether the index for `git commit` holds just what the parent of `head` holds.
    pub(crate) fn adds_nothing_to_parent_of(&self, head: ObjectId) -> Result<bool> {
        let repo = crate::repo::open(&self.top).map_err(failed)?;
        let commit = repo.find_commit(head).map_err(failed)?;
        let Some(parent) = commit.parent_ids().next() else {
            return Ok(false);
        };
        let tree = parent
            .object()
            .map_err(failed)?
            .peel_to_tree()
            .map_err(failed)?;
        let held: BTreeMap<_, _> = files(&self.top, &self.committed)?
            .into_iter()
            .map(|(path, entry)| (path, (entry.mode, entry.id)))
            .collect();
        Ok(held == super::git::files_of(&tree).map_err(failed)?)
    }

    /// The paths that the index for `git commit` holds otherwise than the last commit.
    pub(crate) fn changed(&self) -> Result<Vec<Vec<u8>>> {
        let mut before = self.recorded.clone();
        let mut changed = Vec::new();
        for (path, entry) in files(&self.top, &self.committed)? {
            if before.remove(&path) != Some((entry.mode, entry.id)) {
                changed.push(path);
            }
        }
        changed.extend(before.into_keys());
        Ok(changed)
    }

    fn check_index(&self) -> Result<()> {
        if crate::sha256::hex(&fs::read(&self.index).map_err(|e| path_failed(&self.index, e))?)
            != self.original
        {
            return Err(Refusal::new(
                "index-changed",
                "The index changed during the commit. Inspect the worktree and staged paths.",
                "git diff --cached --name-status HEAD",
            ));
        }
        Ok(())
    }

    pub(crate) fn publish(&mut self) -> Result<()> {
        self.keep = true;
        self.check_index()?;
        if !same_file(&self.lock, &self.marker) {
            return Err(interrupted(
                self.index.parent().expect("worktree index has a parent"),
            ));
        }
        // An index rewritten without a change gets a new timestamp, which would hide an unselected
        // edit of the same second.
        if said(&self.pending)? == said(&self.index)? {
            self.keep = false;
            return Ok(());
        }
        // Keep the candidate linked until publication is observable after a crash.
        let ready = self.pending.with_extension("ready");
        if !same_file(&self.pending, &ready) {
            fs::hard_link(&self.pending, &ready).map_err(|e| {
                Refusal::failed(format!(
                    "{} -> {}: {e}",
                    self.pending.display(),
                    ready.display()
                ))
            })?;
        }
        fs::rename(&ready, &self.index).map_err(|e| {
            Refusal::failed(format!(
                "{} -> {}: {e}",
                ready.display(),
                self.index.display()
            ))
        })?;
        let _ = fs::remove_file(&self.committed);
        self.keep = false;
        Ok(())
    }
}

/// Move the detached HEAD from `from` back to `to`, only while it is still at `from`.
pub(super) fn take_back(top: &Path, from: ObjectId, to: ObjectId) -> Result<()> {
    use gix::refs::transaction::{Change, LogChange, PreviousValue, RefEdit, RefLog};
    use gix::refs::Target;
    let repo = crate::repo::open(top).map_err(failed)?;
    repo.edit_reference(RefEdit {
        name: "HEAD".try_into().map_err(failed)?,
        deref: false,
        change: Change::Update {
            log: LogChange {
                mode: RefLog::AndReference,
                force_create_reflog: true,
                message: "reset: reword refused".into(),
            },
            expected: PreviousValue::MustExistAndMatch(Target::Object(from)),
            new: Target::Object(to),
        },
    })
    .map(|_| ())
    .map_err(|error| {
        let mut failure = Refusal::failed(format!(
            "A hook changed the content in {from}, and HEAD could not be moved back to {to}: {error}. The Task still lists {to}, and the next stw command that writes the Task takes over what HEAD holds. To return to the Record as it was instead, run git branch backup-task HEAD, then git reset --soft {to}."
        ));
        failure.writes = vec!["worktree-head"];
        failure
    })
}

pub(super) fn tree_of(top: &Path, commit: ObjectId) -> Result<ObjectId> {
    let repo = crate::repo::open(top).map_err(failed)?;
    let commit = repo.find_commit(commit).map_err(failed)?;
    Ok(commit.tree_id().map_err(failed)?.detach())
}

/// Path, mode, object and intent flag of one entry.
type Said = (Vec<u8>, u32, ObjectId, u32);

/// What an index says, without its stat data.
fn said(index: &Path) -> Result<Vec<Said>> {
    let file = entries(index)?;
    let intent = gix::index::entry::Flags::INTENT_TO_ADD;
    Ok(file
        .entries()
        .iter()
        .map(|e| {
            let path = e.path(&file).to_vec();
            (path, e.mode.bits(), e.id, (e.flags & intent).bits())
        })
        .collect())
}

impl Drop for CommitIndex {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        if same_file(&self.lock, &self.marker) {
            let _ = fs::remove_file(&self.lock);
        }
        for file in [
            self.committed.with_extension("lock"),
            self.committed.clone(),
            self.pending.with_extension("lock"),
            self.pending.with_extension("ready"),
            self.pending.clone(),
            self.marker.clone(),
        ] {
            let _ = fs::remove_file(file);
        }
    }
}

#[cfg(test)]
mod take_back_tests {
    use super::*;

    #[test]
    fn head_goes_back_only_from_the_expected_commit() {
        let dir = tempfile::tempdir().unwrap();
        gix::init(dir.path()).unwrap();
        let config = dir.path().join(".git/config");
        let mut text = fs::read_to_string(&config).unwrap();
        text.push_str("[user]\n\tname = T\n\temail = t@example.test\n");
        fs::write(&config, text).unwrap();
        let repo = crate::repo::open(dir.path()).unwrap();
        let tree = repo
            .write_object(gix::objs::Tree::empty())
            .unwrap()
            .detach();
        let commit = |message| {
            let parents: [ObjectId; 0] = [];
            repo.new_commit(message, tree, parents).unwrap().id
        };
        let (before, written, other) = (commit("before"), commit("written"), commit("other"));
        let head = dir.path().join(".git/HEAD");
        let at = || fs::read_to_string(&head).unwrap().trim().to_owned();

        fs::write(&head, format!("{other}\n")).unwrap();
        let refusal = take_back(dir.path(), written, before).unwrap_err();
        assert_eq!(at(), other.to_string());
        let way_back = format!("git reset --soft {before}");
        assert!(refusal.message.contains(&way_back), "{}", refusal.message);

        fs::write(&head, format!("{written}\n")).unwrap();
        assert!(take_back(dir.path(), written, before).is_ok());
        assert_eq!(at(), before.to_string());
    }
}
