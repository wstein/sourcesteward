//! Git runs hooks and signs against a private index. The real index remains locked from the staged
//! check through publication. A separate marker survives even if someone removes index.lock.
use std::fs;
use std::io::Write;

use super::*;

pub(super) struct CommitIndex {
    index: PathBuf,
    pub(super) lock: PathBuf,
    marker: PathBuf,
    pub(super) keep: bool,
    owns_marker: bool,
    original: String,
}

impl CommitIndex {
    pub(super) fn capture(
        ctx: &Ctx,
        admin: &Path,
        before: ObjectId,
        tracked: bool,
        paths: Vec<String>,
    ) -> Result<Self> {
        let marker = admin.join("stw-commit-pending");
        let index = admin.join("index");
        let lock = admin.join("index.lock");
        if marker.try_exists()? {
            return Err(Refusal::new(
                "commit-interrupted",
                format!("An interrupted commit left {}. Check HEAD and the index before another commit. The previous HEAD and index checksum are in this file.", marker.display()),
                "git diff --cached --name-status HEAD",
            ));
        }
        for name in &paths {
            let path = Path::new(name);
            if path.is_absolute()
                || path
                    .components()
                    .any(|part| part == std::path::Component::ParentDir)
                || ctx
                    .top
                    .join(path)
                    .symlink_metadata()
                    .is_ok_and(|m| m.is_dir())
            {
                return Err(Refusal::new(
                    "file-required",
                    format!("Name a file relative to the worktree root: {name:?}"),
                    "stw change commit --help",
                ));
            }
        }
        let original = fs::read(&index)?;
        let head = git_runner::Hex40::parse(&before.to_string())
            .ok_or_else(|| Refusal::failed("expected SHA-1"))?;
        let git = git_runner::shared();
        let staged = git.run(&ctx.top, Op::Worktree(WorktreeOp::StagedForCommit(head)))?;
        if !staged.stdout.is_empty() {
            return Err(Refusal::new(
                "staged-changes",
                format!("Staged changes in {}. To keep the worktree and clear staging, unstage the listed paths.", names(&staged.stdout).join(", ")),
                "git restore --staged -- :/",
            ));
        }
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
            format!("stw change commit -m '<message>' -- {}", quoted.join(" "))
        };
        if !tracked {
            let unknown = omitted(WorktreeOp::Untracked { ignored: false })?;
            if !unknown.is_empty() {
                return Err(Refusal::new(
                    "untracked-files",
                    format!("Untracked files: {}. Include them by path after -- or mark intent-to-add with git add -N. Use --tracked to leave them out this time.", unknown.join(", ")),
                    command(&unknown),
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
                command(&missing),
            ));
        }
        let mut file = fs::File::create_new(&lock).map_err(|e| {
            Refusal::new(
                "index-locked",
                format!("cannot lock {}: {e}", index.display()),
                "git status",
            )
        })?;
        let mut guard = Self {
            index,
            lock,
            marker,
            keep: false,
            owns_marker: false,
            original: crate::sha256::hex(&original),
        };
        guard.check_index()?;
        file.write_all(&original)?;
        file.set_permissions(fs::metadata(&guard.index)?.permissions())?;
        drop(file);
        let mut pending = fs::File::create_new(&guard.marker)?;
        guard.owns_marker = true;
        writeln!(pending, "{before} {}", guard.original)?;
        drop(pending);
        git.run_sync_pin(
            &ctx.top,
            WorktreeOp::Capture {
                index: guard.lock.clone(),
                paths,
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
        fs::rename(&self.lock, &self.index).map_err(|error| {
            let mut failure = Refusal::failed(format!(
                "HEAD moved but index publication failed: {error}. Inspect {}",
                self.marker.display()
            ));
            failure.writes = vec!["worktree-head"];
            failure
        })?;
        fs::remove_file(&self.marker)?;
        Ok(())
    }
}

impl Drop for CommitIndex {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_file(&self.lock);
            if self.owns_marker {
                let _ = fs::remove_file(&self.marker);
            }
        }
    }
}

fn names(bytes: &[u8]) -> Vec<String> {
    bytes
        .split(|b| *b == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect()
}
