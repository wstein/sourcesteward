//! Local Task worktrees. Only this clone knows the checkout path.
use crate::error::{Error, Result};
use crate::git_runner::{self, Hex40, Op, WorktreeOp};
use std::path::{Path, PathBuf};

const MARKER: &str = "stw-task-binding";

pub(crate) fn local(repo: &gix::Repository, id: &str, generation: &str) -> Option<PathBuf> {
    let expected = format!("{id} {generation}");
    repo.worktrees().ok()?.into_iter().find_map(|wt| {
        let binding = std::fs::read_to_string(wt.git_dir().join(MARKER)).ok()?;
        if binding != expected {
            return None;
        }
        let path = wt.base().ok()?;
        let actual = crate::repo::open_isolated(&path).ok()?;
        (actual.git_dir().canonicalize().ok()? == wt.git_dir().canonicalize().ok()?).then_some(path)
    })
}

pub(crate) struct Checkout {
    root: PathBuf,
    git_dir: PathBuf,
    pub path: String,
}

fn worktree_lock(git_dir: &Path) -> Result<std::fs::File> {
    worktree_lock_for(git_dir, std::time::Duration::from_secs(60))
}

fn worktree_lock_for(git_dir: &Path, wait: std::time::Duration) -> Result<std::fs::File> {
    let path = git_dir.join("stw-task-worktree.flock");
    // Keep this file: removing it after unlocking would allow waiters to lock different inodes.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)?;
    let started = std::time::Instant::now();
    let mut announced = false;
    loop {
        match lock.try_lock() {
            Ok(()) => return Ok(lock),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < wait => {
                if !announced && started.elapsed() >= std::time::Duration::from_secs(2) {
                    eprintln!(
                        "stw: another start is adding or removing a worktree; waiting for {}",
                        path.display()
                    );
                    announced = true;
                }
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(Error::preflight(format!(
                    "another start is adding or removing a worktree; timed out waiting for {}; retry the start, and if it stays blocked, stop the hung process holding the lock",
                    path.display()
                )));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_worktree_lock_times_out_with_its_path_and_can_be_reacquired() {
        let dir = tempfile::tempdir().unwrap();
        let held = worktree_lock_for(dir.path(), std::time::Duration::from_millis(100)).unwrap();
        let error =
            worktree_lock_for(dir.path(), std::time::Duration::from_millis(100)).unwrap_err();
        let text = error.to_string();
        assert!(
            text.contains("timed out")
                && text.contains("stw-task-worktree.flock")
                && text.contains("retry the start")
                && text.contains("stop the hung process"),
            "{text}"
        );
        drop(held);
        worktree_lock_for(dir.path(), std::time::Duration::from_millis(100)).unwrap();
    }

    #[test]
    fn a_cleanup_lock_timeout_names_the_worktree_and_removal_command() {
        let dir = tempfile::tempdir().unwrap();
        let held = worktree_lock_for(dir.path(), std::time::Duration::from_millis(100)).unwrap();
        let checkout = Checkout {
            root: dir.path().to_path_buf(),
            git_dir: dir.path().to_path_buf(),
            path: "-owner's checkout".into(),
        };
        let text = checkout
            .remove_with_wait(std::time::Duration::from_millis(100))
            .unwrap_err()
            .to_string();
        assert!(
            text.contains("-owner's checkout")
                && text.contains("git worktree remove -- '-owner'\\''s checkout'"),
            "{text}"
        );
        drop(held);
    }
}

fn directory_error(path: &Path) -> impl FnOnce(std::io::Error) -> Error + '_ {
    move |e| Error::repository(format!("worktree directory {}: {e}", path.display()))
}

fn reject_link(path: &Path) -> Result<()> {
    if path.is_symlink() {
        return Err(Error::preflight(format!(
            "refusing a symlink at {}",
            path.display()
        )));
    }
    Ok(())
}

/// Keep the ordinary repository name. Two submodules can have the same
/// leaf name, even when both were cloned from the same origin.
fn default_parent(root: &Path, outer: &Path) -> Result<PathBuf> {
    let name = root
        .file_name()
        .ok_or_else(|| Error::preflight("cannot name the repository; set STW_TASK_WORKTREES"))?;
    let mut folder = name.to_owned();
    if root != outer
        && crate::repo::list_repos_checked(outer)?
            .iter()
            .any(|other| other.path != root && other.path.file_name() == Some(name))
    {
        let relative = root
            .strip_prefix(outer)
            .map_err(|_| Error::preflight("expected a repository below the workspace"))?;
        let hash = gix::objs::compute_hash(
            gix::hash::Kind::Sha1,
            gix::object::Kind::Blob,
            relative.as_os_str().as_encoded_bytes(),
        )
        .map_err(|e| Error::repository(e.to_string()))?;
        folder.push(format!("-{:.12}", hash.to_string()));
    }
    Ok(outer.join(crate::tidy_apply::WORKTREES_DIR).join(folder))
}

fn exclude_local(outer: &Path) -> Result<()> {
    let owner = crate::repo::open_isolated(outer)?;
    let info = owner.common_dir().join("info");
    reject_link(&info)?;
    reject_link(&info.join("exclude"))?;
    if let Some(item) = crate::tidy_apply::ensure_worktrees_excluded(&owner) {
        if item.action == "failed" {
            return Err(Error::repository(format!("{}: {}", item.path, item.reason)));
        }
    }
    // A tracked negation in .gitignore outranks info/exclude. Never
    // create a checkout that a plain git add -A could pick up.
    let index = owner.index_or_empty()?;
    let mut excludes = owner.excludes(
        &index,
        None,
        gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
    )?;
    if !excludes
        .at_path(
            crate::tidy_apply::WORKTREES_DIR,
            Some(gix::index::entry::Mode::DIR),
        )?
        .is_excluded()
    {
        return Err(Error::preflight(format!(
            "Git does not ignore {}. Inspect git check-ignore -v .worktrees/ or set STW_TASK_WORKTREES outside the repository",
            outer.join(crate::tidy_apply::WORKTREES_DIR).display()
        )));
    }
    Ok(())
}

impl Checkout {
    pub fn add(repo: &gix::Repository, id: &str, generation: &str, base: &str) -> Result<Self> {
        let git_dir = repo
            .common_dir()
            .canonicalize()
            .map_err(directory_error(repo.common_dir()))?;
        let root = match crate::repo::worktrees::main_work_tree(repo) {
            Some(path) => path,
            None if repo.is_bare() => git_dir.clone(),
            None => return Err(Error::preflight("cannot locate the main checkout")),
        };
        let outer = if repo.is_bare() {
            root.clone()
        } else {
            crate::repo::topmost_superproject(&root)
        };
        let dir = match std::env::var_os("STW_TASK_WORKTREES") {
            Some(path) => PathBuf::from(path),
            None if repo.is_bare() => root.parent().unwrap_or(&root).to_owned(),
            None => default_parent(&root, &outer)?,
        };
        if !dir.is_absolute() {
            return Err(Error::preflight(
                "STW_TASK_WORKTREES needs an absolute directory",
            ));
        }
        let shared = outer.join(crate::tidy_apply::WORKTREES_DIR);
        if !repo.is_bare() && dir.starts_with(&shared) {
            reject_link(&shared)?;
            reject_link(&dir)?;
            exclude_local(&outer)?;
        } else {
            reject_link(&dir)?;
            if !repo.is_bare() && dir == root.join(crate::tidy_apply::WORKTREES_DIR) {
                exclude_local(&root)?;
            }
        }
        if dir.starts_with(&git_dir) {
            return Err(Error::preflight(
                "keep Task checkouts outside the Git directory",
            ));
        }
        std::fs::create_dir_all(&dir).map_err(directory_error(&dir))?;
        let dir = dir.canonicalize().map_err(directory_error(&dir))?;
        if dir.starts_with(&git_dir) {
            return Err(Error::preflight(
                "keep Task checkouts outside the Git directory",
            ));
        }
        let target = dir.join(format!("{id}-{generation}"));
        let path = target
            .to_str()
            .ok_or_else(|| Error::preflight("expected a UTF-8 worktree path"))?
            .to_owned();
        let base = Hex40::parse(base).ok_or_else(|| Error::preflight("expected SHA-1"))?;
        // Git inspects every worktree while adding one, including directories another add is still creating.
        let lock = worktree_lock(&git_dir)?;
        std::fs::create_dir(&target).map_err(directory_error(&target))?;
        let add = git_runner::shared().run(
            &root,
            Op::Worktree(WorktreeOp::AddWorktree {
                path: path.clone(),
                base,
                checkout: true,
            }),
        );
        drop(lock);
        if let Err(e) = add {
            let _ = std::fs::remove_dir(&target);
            return Err(Error::repository(format!(
                "git worktree add at {path}: {e}"
            )));
        }
        let checkout = Self {
            root,
            git_dir,
            path,
        };
        if let Err(e) = checkout.bind(id, generation) {
            checkout.remove()?;
            return Err(e);
        }
        Ok(checkout)
    }

    fn bind(&self, id: &str, generation: &str) -> Result<()> {
        let linked = crate::repo::open_isolated(Path::new(&self.path))?;
        std::fs::write(linked.git_dir().join(MARKER), format!("{id} {generation}"))?;
        Ok(())
    }

    pub fn remove(&self) -> Result<()> {
        self.remove_with_wait(std::time::Duration::from_secs(60))
    }

    fn remove_with_wait(&self, wait: std::time::Duration) -> Result<()> {
        let _lock = worktree_lock_for(&self.git_dir, wait).map_err(|e| {
            Error::repository(format!(
                "start failed; worktree remains at {}; after the lock is free, run git worktree remove -- {}: {e}",
                self.path,
                crate::oplog::undo_plan::shell_word(&self.path)
            ))
        })?;
        git_runner::shared()
            .run(
                &self.root,
                Op::Worktree(WorktreeOp::RemoveWorktree {
                    path: self.path.clone(),
                    force: false,
                }),
            )
            .map_err(|e| Error::repository(format!("start failed; inspect {}: {e}", self.path)))?;
        Ok(())
    }
}
