//! Keep Git's candidate index separate until HEAD moves. The marker doubles as the real index
//! lock, so it remains attributable across SIGKILL even if someone unlinks the lock.
use std::fs;
use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;

use super::*;

const MARKER: &str = "stw-commit-pending";
const PRIVATE: &str = "stw-commit-index";

pub(super) struct CommitIndex {
    index: PathBuf,
    lock: PathBuf,
    pub(super) pending: PathBuf,
    marker: PathBuf,
    pub(super) keep: bool,
    original: String,
    _lease: fs::File,
}

fn interrupted(admin: &Path) -> Refusal {
    Refusal::new(
        "commit-interrupted",
        format!(
            "A Git process is still committing or recovery cannot verify HEAD and the index. Wait for Git and retry. If still blocked, inspect the history and both indexes in {}. Only after reconciling and backing up the changes, remove {PRIVATE} and {MARKER} there. See docs/cleanup-and-recovery.md.",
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

fn staged(top: &Path, head: ObjectId, index: Option<PathBuf>) -> Result<Vec<u8>> {
    let head = git_runner::Hex40::parse(&head.to_string())
        .ok_or_else(|| Refusal::failed("expected SHA-1"))?;
    Ok(git_runner::shared()
        .run(
            top,
            Op::Worktree(WorktreeOp::StagedForCommit { head, index }),
        )?
        .stdout)
}

/// A commit left something that `recover` has to settle.
pub(in crate::change) fn waiting(admin: &Path) -> bool {
    admin.join(MARKER).exists()
}

pub(in crate::change) fn recover(ctx: &Ctx, top: &Path, admin: &Path) -> Result<()> {
    let marker = admin.join(MARKER);
    if !marker.try_exists()? {
        return Ok(());
    }
    let lease = git_runner::open_owner_marker(&marker)?;
    lease.try_lock().map_err(|_| interrupted(admin))?;
    let text = fs::read_to_string(&marker)?;
    let [base, original, remaining] = *text.split_whitespace().collect::<Vec<_>>().as_slice()
    else {
        return Err(interrupted(admin));
    };
    let (Some(head), None) = ctx.head_of(admin)? else {
        return Err(interrupted(admin));
    };
    let mut state = CommitIndex {
        index: admin.join("index"),
        lock: admin.join("index.lock"),
        pending: admin.join(PRIVATE),
        marker,
        keep: true,
        original: original.into(),
        _lease: lease,
    };
    let locked = same_file(&state.marker, &state.lock);
    if state.lock.try_exists()? && !locked {
        return Err(interrupted(admin));
    }
    if same_file(&state.index, &state.pending) {
        if crate::sha256::hex(&staged(top, head, Some(state.pending.clone()))?) != remaining {
            return Err(interrupted(admin));
        }
    } else {
        state.check_index().map_err(|_| interrupted(admin))?;
        if head.to_string() != base {
            if !state.pending.is_file()
                || crate::sha256::hex(&staged(top, head, Some(state.pending.clone()))?) != remaining
            {
                return Err(interrupted(admin));
            }
            if !locked {
                // Somebody followed Git's lock-removal advice. Reacquire without replacing an
                // intervening writer, then recheck HEAD and the original index under the lock.
                fs::hard_link(&state.marker, &state.lock).map_err(|_| interrupted(admin))?;
                if ctx.head_of(admin)? != (Some(head), None) {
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
    pub(super) fn capture(
        ctx: &Ctx,
        admin: &Path,
        before: ObjectId,
        tracked: bool,
        paths: &[String],
    ) -> Result<Self> {
        let marker = admin.join(MARKER);
        let index = admin.join("index");
        let lock = admin.join("index.lock");
        for name in paths {
            let path = Path::new(name);
            let directory = ctx
                .top
                .join(path)
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir());
            // A tracked submodule is exactly one index entry even though its checkout is a directory.
            let gitlink = directory
                && git_runner::shared()
                    .run(&ctx.top, Op::Worktree(WorktreeOp::IndexEntries))?
                    .stdout
                    .split(|b| *b == 0)
                    .any(|entry| {
                        entry.starts_with(b"160000 ")
                            && entry.splitn(2, |b| *b == b'\t').nth(1) == Some(name.as_bytes())
                    });
            if path.is_absolute()
                || path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                || (directory && !gitlink)
            {
                return Err(Refusal::new(
                    "file-required",
                    format!("Name a file relative to the worktree root: {name:?}"),
                    "stw change commit --help",
                ));
            }
        }
        let original = fs::read(&index)?;
        let git = git_runner::shared();
        let delta = staged(&ctx.top, before, None)?;
        let selected: std::collections::BTreeSet<_> =
            paths.iter().map(|name| name.as_bytes()).collect();
        let omitted = |operation| -> Result<Vec<String>> {
            let out = git.run(&ctx.top, Op::Worktree(operation))?;
            Ok(out
                .stdout
                .split(|byte| *byte == 0)
                .filter(|name| !name.is_empty() && !selected.contains(name))
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect())
        };
        let command = |files: &[String]| {
            let quoted = files
                .iter()
                .map(|name| super::super::absorb::quoted(name))
                .collect::<Vec<_>>();
            quoted.join(" ")
        };
        if !tracked {
            let unknown = omitted(WorktreeOp::Untracked { ignored: false })?;
            if !unknown.is_empty() {
                return Err(Refusal::new(
                    "untracked-files",
                    format!("Untracked files: {}. Paths after -- limit the commit to those files. To include new files alongside tracked edits, run git add -N. Use --tracked to leave them out this time.", unknown.join(", ")),
                    format!("git add -N -- {}", command(&unknown)),
                ));
            }
        }
        let missing = omitted(WorktreeOp::MissingForCommit)?;
        if !missing.is_empty() {
            return Err(Refusal::new(
                "missing-paths",
                format!(
                    "Missing files: {}. Name each removal explicitly after --.",
                    missing.join(", ")
                ),
                format!("stw change commit -m '<message>' -- {}", command(&missing)),
            ));
        }
        let mut preserved = Vec::new();
        if !delta.is_empty() {
            // Git diff can persist refreshed stat data despite GIT_OPTIONAL_LOCKS=0. Keep
            // content comparison enabled, but let Git refresh only a private copy.
            let mut probe = tempfile::NamedTempFile::new_in(admin)?;
            probe.write_all(&original)?;
            let dirty = git.run(
                &ctx.top,
                Op::Worktree(WorktreeOp::DirtyForCommit(probe.path().to_owned())),
            )?;
            let changed: std::collections::BTreeSet<_> =
                dirty.stdout.split(|byte| *byte == 0).collect();
            let mut rows = delta.split(|b| *b == 0);
            let mut conflicts = vec![];
            while let Some(header) = rows.next().filter(|row| !row.is_empty()) {
                let name = rows.next().ok_or_else(|| interrupted(admin))?;
                if changed.contains(name)
                    || header.ends_with(b" U")
                    || (header.ends_with(b" D")
                        && ctx
                            .top
                            .join(std::ffi::OsStr::from_bytes(name))
                            .symlink_metadata()
                            .is_ok_and(|meta| !meta.is_dir()))
                {
                    conflicts.push(String::from_utf8_lossy(name));
                }
                if !paths.is_empty() && !selected.contains(name) {
                    preserved.extend_from_slice(header);
                    preserved.push(0);
                    preserved.extend_from_slice(name);
                    preserved.push(0);
                }
            }
            if !conflicts.is_empty() {
                return Err(Refusal::new("staged-changes",
                    format!("Staged changes differ from the worktree in {}. Save separate staged edits before unstaging.", conflicts.join(", ")),
                    "git restore --staged -- :/"));
            }
        }
        let digest = crate::sha256::hex(&original);
        let pending = admin.join(PRIVATE);
        if pending.try_exists()?
            || pending.with_extension("lock").try_exists()?
            || pending.with_extension("ready").try_exists()?
        {
            return Err(interrupted(admin));
        }
        let mut temp = tempfile::NamedTempFile::new_in(admin)?;
        temp.as_file().try_lock_shared()?;
        writeln!(temp, "{before} {digest} {}", crate::sha256::hex(&preserved))?;
        let lease = temp
            .persist_noclobber(&marker)
            .map_err(|e| Refusal::failed(e.to_string()))?;
        let guard = Self {
            index,
            lock,
            marker,
            pending,
            keep: false,
            original: digest,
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
        let mut file = fs::File::create_new(&guard.pending)?;
        file.write_all(&original)?;
        file.set_permissions(fs::metadata(&guard.index)?.permissions())?;
        drop(file);
        git.run_sync_pin(
            &ctx.top,
            WorktreeOp::Capture {
                index: guard.pending.clone(),
                paths: paths.to_vec(),
                ignored_too: false,
            },
        )?;
        guard.check_index()?;
        Ok(guard)
    }

    fn check_index(&self) -> Result<()> {
        if crate::sha256::hex(&fs::read(&self.index)?) != self.original {
            return Err(Refusal::new(
                "index-changed",
                "The index changed during the commit. Inspect the worktree and staged paths.",
                "git diff --cached --name-status HEAD",
            ));
        }
        Ok(())
    }

    pub(super) fn publish(&mut self) -> Result<()> {
        self.keep = true;
        self.check_index()?;
        if !same_file(&self.lock, &self.marker) {
            return Err(interrupted(
                self.index.parent().expect("worktree index has a parent"),
            ));
        }
        // Keep the candidate linked until publication is observable after a crash.
        let ready = self.pending.with_extension("ready");
        if !same_file(&self.pending, &ready) {
            fs::hard_link(&self.pending, &ready)?;
        }
        fs::rename(&ready, &self.index)?;
        self.keep = false;
        Ok(())
    }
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
            self.pending.with_extension("lock"),
            self.pending.with_extension("ready"),
            self.pending.clone(),
            self.marker.clone(),
        ] {
            let _ = fs::remove_file(file);
        }
    }
}
