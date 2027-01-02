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

/// A retained Task checkout, also after its claim and binding have gone.
pub(crate) fn retained(repo: &gix::Repository, name: &str) -> Option<PathBuf> {
    repo.worktrees().ok()?.into_iter().find_map(|wt| {
        if !wt.id().is_ok_and(|id| id == name) {
            return None;
        }
        let path = wt.base().ok()?;
        let actual = crate::repo::open_isolated(&path).ok()?;
        (actual.git_dir().canonicalize().ok()? == wt.git_dir().canonicalize().ok()?).then_some(path)
    })
}

/// Locate the registration for an error message without changing a checkout.
pub(crate) fn review_location(
    repo: &gix::Repository,
    task: &str,
    generation: &str,
) -> Option<PathBuf> {
    if let Some(path) = local(repo, &format!("review-{task}"), generation) {
        return Some(path);
    }
    let registration = format!("review-{task}-{generation}");
    repo.worktrees()
        .ok()?
        .into_iter()
        .find(|wt| wt.id().is_ok_and(|id| id.to_string() == registration))?
        .base()
        .ok()
}

/// Review worktrees of `task` that no recorded session names.
pub(crate) fn unrecorded_reviews(
    repo: &gix::Repository,
    task: &str,
    recorded: &std::collections::BTreeSet<String>,
) -> Result<Vec<PathBuf>> {
    let prefix = format!("review-{task}-");
    let mut found = Vec::new();
    for wt in repo.worktrees()? {
        let Some(generation) = wt
            .id()
            .ok()
            .and_then(|id| id.to_string().strip_prefix(&prefix).map(str::to_owned))
        else {
            continue;
        };
        if !recorded.contains(&generation) {
            if let Ok(path) = wt.base() {
                found.push(path);
            }
        }
    }
    Ok(found)
}

/// A damaged binding is still pending; it must not permit a second vote.
pub(crate) fn review_binding_pending(
    repo: &gix::Repository,
    task: &str,
    generation: &str,
) -> Result<bool> {
    let expected = format!("review-{task} {generation}");
    let registration = format!("review-{task}-{generation}");
    for wt in repo.worktrees()? {
        let marker = wt.git_dir().join(MARKER);
        if wt.id().is_ok_and(|id| id.to_string() == registration) {
            match std::fs::symlink_metadata(&marker) {
                Ok(_) => return Ok(true),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    return Err(Error::repository(format!(
                        "cannot inspect review binding: {error}"
                    )))
                }
            }
        }
        if std::fs::read_to_string(&marker).is_ok_and(|value| value == expected) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Release only the binding of this review, leaving the checkout and its files intact.
pub(crate) fn release_review(
    repo: &gix::Repository,
    task: &str,
    generation: &str,
) -> Result<Option<PathBuf>> {
    let common = repo.common_dir().canonicalize()?;
    let _lock = worktree_lock(&common)?;
    let expected = format!("review-{task} {generation}");
    let registration = format!("review-{task}-{generation}");
    let mut found = None;
    for wt in repo.worktrees()? {
        let marker = wt.git_dir().join(MARKER);
        let binding = std::fs::read_to_string(&marker);
        let named = wt.id().is_ok_and(|id| id.to_string() == registration);
        if !named && !binding.as_deref().is_ok_and(|value| value == expected) {
            continue;
        }
        let path = wt.base().map_err(|e| Error::repository(e.to_string()))?;
        let linked = crate::repo::open_isolated(&path)?;
        if linked.git_dir().canonicalize()? != wt.git_dir().canonicalize()? {
            return Err(Error::repository(format!(
                "review binding at {} has changed",
                path.display()
            )));
        }
        if found.is_some() {
            return Err(Error::repository(
                "multiple review checkout registrations match",
            ));
        }
        found = Some((path, marker));
    }
    let Some((path, marker)) = found else {
        return Ok(None);
    };
    let metadata = match std::fs::symlink_metadata(&marker) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Some(path)),
        Err(error) => {
            return Err(Error::repository(format!(
                "cannot inspect review binding at {}: {error}",
                path.display()
            )))
        }
    };
    if !metadata.file_type().is_file() {
        return Err(Error::repository(format!(
            "cannot release review binding at {}: not a regular file",
            path.display()
        )));
    }
    let value = std::fs::read_to_string(&marker).map_err(|error| {
        Error::repository(format!(
            "cannot read review binding at {}: {error}",
            path.display()
        ))
    })?;
    if value != expected {
        return Err(Error::repository(format!(
            "review binding at {} has changed",
            path.display()
        )));
    }
    std::fs::remove_file(&marker).map_err(|error| {
        Error::repository(format!(
            "cannot release review binding at {}: {error}",
            path.display()
        ))
    })?;
    Ok(Some(path))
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
fn repository_folder(root: &Path, outer: &Path, bare: bool) -> Result<std::ffi::OsString> {
    let naming_root = if bare && root.file_name().is_some_and(|name| name == ".git") {
        root.parent().unwrap_or(root)
    } else {
        root
    };
    let name = naming_root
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
    Ok(folder)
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
    require_ignored(&owner, Path::new(crate::tidy_apply::WORKTREES_DIR), outer)
}

/// The checkout that holds a configured parent folder, if one does.
struct Holder {
    owner: gix::Repository,
    top: PathBuf,
    /// The configured folder, relative to `top`.
    relative: PathBuf,
}

/// A configured parent may be in the superproject, a module or another checkout: there each repository gets a
/// folder of its own. Reads only.
fn custom_folder(
    dir: &Path,
    source: &Path,
    outer: &Path,
    bare: bool,
) -> Result<(PathBuf, Option<Holder>)> {
    let mut existing = dir;
    while !existing.try_exists().map_err(directory_error(dir))? {
        existing = existing
            .parent()
            .ok_or_else(|| Error::preflight("cannot find the worktree parent"))?;
    }
    let base = existing.canonicalize().map_err(directory_error(dir))?;
    let Some(owner) = crate::repo::discover::discover(&base) else {
        return Ok((dir.to_owned(), None));
    };
    let Some(root) = owner.workdir() else {
        return Ok((dir.to_owned(), None));
    };
    let top = root.canonicalize().map_err(directory_error(root))?;
    let relative = base
        .strip_prefix(&top)
        .map_err(|_| Error::preflight("cannot identify the parent worktree"))?
        .join(dir.strip_prefix(existing).expect("ancestor of directory"));
    let parent = dir.join(repository_folder(source, outer, bare)?);
    Ok((
        parent,
        Some(Holder {
            owner,
            top,
            relative,
        }),
    ))
}

/// Make Git ignore a parent inside a checkout. Never hide an existing directory of the user by ignoring it.
fn custom_parent(dir: &Path, source: &Path, outer: &Path, bare: bool) -> Result<PathBuf> {
    let (parent, holder) = custom_folder(dir, source, outer, bare)?;
    let Some(Holder {
        owner,
        top,
        relative,
    }) = holder
    else {
        return Ok(parent);
    };
    reject_link(&parent)?;
    if relative == Path::new(crate::tidy_apply::WORKTREES_DIR) {
        exclude_local(&top)?;
        return Ok(parent);
    }
    let path = relative.join(repository_folder(source, outer, bare)?);
    if require_ignored(&owner, &path, &top).is_ok() {
        return Ok(parent);
    }
    if parent.try_exists().map_err(directory_error(&parent))? {
        return Err(Error::preflight(format!(
            "choose an unused worktree directory outside {}",
            parent.display()
        )));
    }
    append_local_rule(&owner, &path)?;
    require_ignored(&owner, &path, &top)?;
    Ok(parent)
}

/// Anchor the rule at the checkout root and quote Git wildcards in user paths.
fn append_local_rule(owner: &gix::Repository, path: &Path) -> Result<()> {
    let literal = path
        .to_str()
        .filter(|s| !s.contains(['\n', '\r']))
        .ok_or_else(|| Error::preflight("cannot exclude the configured path"))?;
    let mut rule = String::from("/");
    for c in literal.chars() {
        if matches!(c, '*' | '?' | '[' | ']' | '\\') {
            rule.push('\\');
        }
        rule.push(c);
    }
    rule.push_str("/\n");
    let info = owner.common_dir().join("info");
    let file = info.join("exclude");
    reject_link(&info)?;
    reject_link(&file)?;
    std::fs::create_dir_all(&info).map_err(directory_error(&info))?;
    match std::fs::read(&file) {
        Ok(old) if !old.is_empty() && !old.ends_with(b"\n") => rule.insert(0, '\n'),
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            return Err(directory_error(&file)(e))
        }
        _ => {}
    }
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&file)
        .and_then(|mut f| f.write_all(rule.as_bytes()))
        .map_err(directory_error(&file))?;
    Ok(())
}

fn require_ignored(owner: &gix::Repository, relative: &Path, top: &Path) -> Result<()> {
    // A tracked negation in .gitignore takes precedence over info/exclude.
    let index = owner.index_or_empty()?;
    let mut excludes = owner.excludes(
        &index,
        None,
        gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped,
    )?;
    if relative.as_os_str().is_empty()
        || !excludes
            .at_path(relative, Some(gix::index::entry::Mode::DIR))?
            .is_excluded()
    {
        return Err(Error::preflight(format!(
            "Git can stage a Task worktree in {}. Set STW_TASK_WORKTREES outside the checkout or choose a directory ignored by Git",
            top.join(relative).display()
        )));
    }
    Ok(())
}

/// Where the checkouts of the Tasks of a repository go.
struct Folders {
    git_dir: PathBuf,
    /// The main checkout, or the Git directory of a bare repository.
    root: PathBuf,
    /// The outermost superproject, or the repository itself.
    outer: PathBuf,
    dir: PathBuf,
    custom: bool,
}

impl Folders {
    fn of(repo: &gix::Repository) -> Result<Self> {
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
        let custom = std::env::var_os("STW_TASK_WORKTREES");
        let dir = match &custom {
            Some(path) => PathBuf::from(path),
            None if repo.is_bare() => root.parent().unwrap_or(&root).to_owned(),
            None => outer
                .join(crate::tidy_apply::WORKTREES_DIR)
                .join(repository_folder(&root, &outer, false)?),
        };
        if !dir.is_absolute() {
            return Err(Error::preflight(
                "STW_TASK_WORKTREES needs an absolute directory",
            ));
        }
        Ok(Self {
            git_dir,
            root,
            outer,
            dir,
            custom: custom.is_some(),
        })
    }
}

/// The folder in which `stw task start` makes the checkout called `name`, for `STW_TASK_WORKTREES` inside a
/// checkout too. Reads only.
pub(crate) fn folder(repo: &gix::Repository, name: &str) -> Result<PathBuf> {
    let folders = Folders::of(repo)?;
    let parent = if folders.custom {
        custom_folder(&folders.dir, &folders.root, &folders.outer, repo.is_bare())?.0
    } else {
        folders.dir
    };
    Ok(parent.join(name))
}

impl Checkout {
    pub fn add(repo: &gix::Repository, id: &str, generation: &str, base: &str) -> Result<Self> {
        let Folders {
            git_dir,
            root,
            outer,
            dir,
            custom,
        } = Folders::of(repo)?;
        let shared = outer.join(crate::tidy_apply::WORKTREES_DIR);
        if !repo.is_bare() && dir.starts_with(&shared) {
            reject_link(&shared)?;
            reject_link(&dir)?;
            exclude_local(&outer)?;
        } else {
            reject_link(&dir)?;
        }
        if dir.starts_with(&git_dir) {
            return Err(Error::preflight(
                "keep Task checkouts outside the Git directory",
            ));
        }
        let dir = if custom {
            custom_parent(&dir, &root, &outer, repo.is_bare())?
        } else {
            dir
        };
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
