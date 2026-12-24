//! Worktree registrations: which branches are checked out in a directory that exists, and which
//! `.git/worktrees/<id>` registrations point to a directory that is gone.
//!
//! gix provides `Repository::worktrees()` with `Proxy::{base, is_locked, is_prunable, lock_reason}`.
//! HEAD files are read from the common directory and linked registrations; the local common-directory
//! config supplies the main checkout path for submodules.
use std::path::PathBuf;

use crate::error::{Error, Result};

#[derive(Clone, Debug)]
pub struct StaleRegistration {
    pub id: String,
    /// Where the registration says the checkout was (may not exist).
    pub path: PathBuf,
    pub locked: bool,
    pub lock_reason: Option<String>,
    /// Branch the registration's HEAD points at; git refuses to delete it while the registration exists.
    pub branch: Option<String>,
    /// The registration directory `<common dir>/worktrees/<id>`.
    pub git_dir: PathBuf,
}

/// A linked worktree whose directory exists.
#[derive(Clone, Debug)]
pub struct Linked {
    pub id: String,
    pub dir: PathBuf,
    /// The registration directory `<common dir>/worktrees/<id>`.
    pub git_dir: PathBuf,
    pub branch: Option<String>,
    pub locked: bool,
    pub lock_reason: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct Worktrees {
    /// (branch short name, checkout directory) for every checkout whose directory exists, main one included.
    pub in_use: Vec<(String, PathBuf)>,
    /// Registrations whose `.git` file target is gone (`git worktree prune` would remove the unlocked ones).
    pub stale: Vec<StaleRegistration>,
    /// The main checkout, when the repository has one.
    pub main_dir: Option<PathBuf>,
    /// Linked worktrees whose directory exists.
    pub linked: Vec<Linked>,
    /// Registrations whose checkout path contains `..` (relative links). They are not followed: neither `linked`
    /// nor `stale`, so each registration has exactly one status. `dir` is the path as written.
    pub relative: Vec<Linked>,
}

impl Worktrees {
    pub fn branch_dir(&self, branch: &str) -> Option<&PathBuf> {
        self.in_use
            .iter()
            .find(|(b, _)| b == branch)
            .map(|(_, p)| p)
    }
}

fn reject_symbolic_link_head(head_file: &std::path::Path) -> Result<()> {
    match std::fs::symlink_metadata(head_file) {
        Ok(metadata) if metadata.file_type().is_symlink() => Err(Error::repository(format!(
            "cannot identify the checked-out branch from a symbolic link HEAD at {}",
            head_file.display()
        ))),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

fn head_branch(head_file: &std::path::Path) -> Result<Option<String>> {
    reject_symbolic_link_head(head_file)?;
    Ok(std::fs::read_to_string(head_file)
        .ok()
        .and_then(|s| head_branch_text(&s)))
}

fn head_branch_text(s: &str) -> Option<String> {
    let r = s.trim().strip_prefix("ref:")?.trim();
    r.strip_prefix("refs/heads/").map(str::to_string)
}

/// A path for display: `.` and `a/..` pairs removed without touching the file system (relative worktree links
/// leave `<repo>/.git/worktrees/x/../../../wt` behind). Never use the result to read, test or remove anything:
/// `..` after a symbolic link names another directory than the lexical one.
pub fn show(p: &std::path::Path) -> String {
    crate::output::p2s(&normalize(p))
}

fn normalize(p: &std::path::Path) -> PathBuf {
    use std::path::Component;
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir
                if matches!(out.components().next_back(), Some(Component::Normal(_))) =>
            {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn local_config(path: PathBuf, source: gix::config::Source) -> Result<gix::config::File> {
    match std::fs::metadata(&path) {
        Ok(_) => gix::config::File::from_path_no_includes(path, source)
            .map_err(|e| Error::repository(e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(gix::config::File::default()),
        Err(e) => Err(e.into()),
    }
}

/// A bare repository has no main work tree. In a non-bare repository an unreadable or unknown main
/// checkout is an error, since assuming it is absent would leave its checked-out branch unprotected.
///
/// The path is spelled as the common dir is, like the paths of the linked worktrees: symbolic links of the
/// way there stay, so that both compare with each other and with paths of the caller.
fn checked_main_work_tree(repo: &gix::Repository) -> Result<Option<PathBuf>> {
    let common = repo.common_dir().canonicalize()?;
    let config = local_config(common.join("config"), gix::config::Source::Local)?;
    let private = if config
        .boolean("extensions.worktreeConfig")?
        .unwrap_or(false)
    {
        local_config(
            common.join("config.worktree"),
            gix::config::Source::Worktree,
        )?
    } else {
        gix::config::File::default()
    };
    if private
        .boolean("core.bare")?
        .or(config.boolean("core.bare")?)
        .unwrap_or_else(|| repo.is_bare())
    {
        return Ok(None);
    }

    // The main checkout of a submodule or separate git dir may be named explicitly. Read its own
    // config.worktree, never the linked checkout's private config, and interpret the path at the common dir.
    let named = private
        .string("core.worktree")
        .or_else(|| config.string("core.worktree"));
    let unknown =
        || Error::repository("could not locate the main worktree of a non-bare repository");
    let dir = if let Some(named) = named {
        let path = repo.common_dir().join(named.to_string());
        let real = path.canonicalize().map_err(|e| {
            Error::repository(format!(
                "could not locate the main worktree named by core.worktree ({}): {e}",
                path.display()
            ))
        })?;
        // without the `..` pairs, unless a symbolic link makes that another directory
        let spelled = normalize(&path);
        match spelled.canonicalize() {
            Ok(found) if found == real => spelled,
            _ => real,
        }
    } else {
        let main = repo.main_repo()?;
        main.workdir().ok_or_else(unknown)?.to_path_buf()
    };
    if !dir.is_dir() {
        return Err(unknown());
    }
    Ok(Some(dir))
}

/// The main work tree with symbolic links resolved.
pub(crate) fn main_work_tree(repo: &gix::Repository) -> Option<PathBuf> {
    spelled_main_work_tree(repo)?.canonicalize().ok()
}

/// The main work tree, spelled as `scan` reports it.
pub(crate) fn spelled_main_work_tree(repo: &gix::Repository) -> Option<PathBuf> {
    checked_main_work_tree(repo).ok().flatten()
}

pub fn scan(repo: &gix::Repository) -> Result<Worktrees> {
    let mut w = Worktrees::default();
    // main worktree: its own HEAD and directory, also when `repo` was opened at a linked worktree (there
    // `repo.workdir()` and `repo.head_name()` describe the linked checkout, which `worktrees()` lists)
    if let Some(dir) = checked_main_work_tree(repo)? {
        let head_file = repo.common_dir().join("HEAD");
        reject_symbolic_link_head(&head_file)?;
        let head = std::fs::read_to_string(head_file)?;
        if let Some(branch) = head_branch_text(&head) {
            w.in_use.push((branch, dir.clone()));
        }
        w.main_dir = Some(dir);
    }
    for p in repo.worktrees()? {
        let id = p.id().map(|i| i.to_string()).unwrap_or_default();
        let base = p.base().ok();
        let branch = head_branch(&p.git_dir().join("HEAD"))?;
        if let Some(b) = base.as_ref().filter(|b| {
            b.components()
                .any(|c| matches!(c, std::path::Component::ParentDir))
        }) {
            if let (true, Some(br)) = (b.is_dir(), branch.clone()) {
                w.in_use.push((br, b.clone()));
            }
            w.relative.push(Linked {
                id,
                dir: b.clone(),
                git_dir: p.git_dir().to_path_buf(),
                branch,
                locked: p.is_locked(),
                lock_reason: p.lock_reason().map(|r| r.to_string()),
            });
            continue;
        }
        let dir_exists = base.as_ref().map(|b| b.is_dir()).unwrap_or(false);
        if dir_exists {
            if let (Some(b), Some(base)) = (branch.clone(), base.clone()) {
                w.in_use.push((b, base));
            }
            if let Some(base) = base.clone() {
                w.linked.push(Linked {
                    id: id.clone(),
                    dir: base,
                    git_dir: p.git_dir().to_path_buf(),
                    branch: branch.clone(),
                    locked: p.is_locked(),
                    lock_reason: p.lock_reason().map(|r| r.to_string()),
                });
            }
        }
        // git's own definition: not locked, and the gitdir file's target is gone
        let locked = p.is_locked();
        let target_gone = p.is_prunable()
            || (locked
                && base
                    .as_ref()
                    .map(|b| !b.join(".git").exists())
                    .unwrap_or(true));
        if target_gone {
            w.stale.push(StaleRegistration {
                id,
                path: base.unwrap_or_default(),
                locked,
                lock_reason: p.lock_reason().map(|r| r.to_string()),
                branch,
                git_dir: p.git_dir().to_path_buf(),
            });
        }
    }
    Ok(w)
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn main_work_tree_resolves_an_absolute_symlink() {
        let temp = tempfile::tempdir().unwrap();
        let actual = temp.path().join("checkout");
        let alias = temp.path().join("alias");
        let repo = gix::init(&actual).unwrap();
        std::os::unix::fs::symlink(&actual, &alias).unwrap();
        let config = repo.common_dir().join("config");
        use std::io::Write;
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(config)
            .unwrap();
        writeln!(file, "\n[core]\n\tworktree = {}", alias.display()).unwrap();
        let repo = crate::repo::open(&actual).unwrap();
        assert_eq!(spelled_main_work_tree(&repo).as_ref(), Some(&alias));
        assert_eq!(main_work_tree(&repo), Some(actual.canonicalize().unwrap()));
    }
}
